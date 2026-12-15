// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `etheraudiod`: the EtherAudio engine daemon (SPEC 7).
//!
//! Start-up: parse arguments, load (or create) the config, pick the network
//! interface, create the shared memory region, publish a free-running clock
//! anchor, open the PTP and SAP sockets, bind the API, then start the
//! threads (ptp, tx, rx, sap, heartbeat, api, netwatch, netguard; plus the
//! Mach server on macOS). SIGINT/SIGTERM trigger a clean shutdown: SAP deletions are sent,
//! `engine_state` is set to 0 and the POSIX shm name is removed.

mod api;
mod args;
mod clock;
mod config;
mod engine;
mod engine_shm;
mod heartbeat;
mod igmp;
mod igmp_sock;
mod migrate;
mod natsort;
mod net;
mod netcheck;
mod netguard;
mod netif;
mod netinfo;
mod qos;
mod rcu;
mod routing;
mod rx;
mod sap;
mod sends;
mod sources;
mod streams;
#[cfg(test)]
mod testutil;
mod tx;
mod views;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;

use ea_core::hostclock;
use ea_core::ptp::PtpConfig;
use ea_core::shm::{ENGINE_STATE_FREERUN, ENGINE_STATE_STOPPED};

use crate::clock::{ClockShared, ClockStatus, MediaClock, PtpPorts, PtpSockets, PtpThreadCtx};
use crate::engine::{Engine, EngineInfo, READER_RX, READER_TX};
use crate::engine_shm::EngineShm;

fn main() {
    let args = match args::parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("etheraudiod: {e}\n\n{}", args::USAGE);
            std::process::exit(2);
        }
    };
    if args.version {
        println!("etheraudiod {}", ea_core::VERSION);
        return;
    }
    if args.help {
        print!("{}", args::USAGE);
        return;
    }
    init_logging(args.log_level.as_deref());
    if let Err(e) = run(args) {
        log::error!("{e}");
        std::process::exit(1);
    }
}

fn init_logging(level: Option<&str>) {
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Some(l) = level {
        b.parse_filters(l);
    }
    b.format_timestamp_millis();
    b.init();
}

/// Blocks SIGINT/SIGTERM/SIGHUP in the calling thread (and so in every
/// thread spawned later) and returns the set for `sigwait`.
fn block_signals() -> libc::sigset_t {
    // SAFETY: plain signal-mask manipulation with a valid sigset.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGHUP);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    }
}

fn wait_for_signal(set: &libc::sigset_t) -> libc::c_int {
    let mut sig: libc::c_int = 0;
    loop {
        // SAFETY: valid set and out pointer.
        let rc = unsafe { libc::sigwait(set, &mut sig) };
        if rc == 0 {
            return sig;
        }
    }
}

fn spawn<F: FnOnce() + Send + 'static>(name: &str, f: F) -> Result<JoinHandle<()>, String> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(f)
        .map_err(|e| format!("spawning thread {name}: {e}"))
}

/// Spawns a non-real-time thread at the utility QoS class on macOS, so it
/// runs on the efficiency cores and never competes with audio or with the
/// production apps (ea-sap, ea-heartbeat, ea-api, ea-netwatch). The tx and
/// rx threads promote themselves to the time-constraint policy instead,
/// and ea-ptp stays at the default class (its receive timestamps are
/// software timestamps, so its wake-up latency matters).
fn spawn_utility<F: FnOnce() + Send + 'static>(name: &str, f: F) -> Result<JoinHandle<()>, String> {
    spawn(name, move || {
        hostclock::lower_current_thread_to_utility_qos();
        f()
    })
}

fn run(args: args::Args) -> Result<(), String> {
    hostclock::init();
    let signals = block_signals();
    let started = hostclock::host_ns();

    // Configuration.
    let hostname = config::hostname();
    let config_path = args
        .config
        .clone()
        .unwrap_or_else(config::default_config_path);
    let (mut cfg, outcome) = config::load_or_create(&config_path, &hostname)
        .map_err(|e| format!("config {}: {e}", config_path.display()))?;
    match &outcome {
        config::LoadOutcome::Loaded { warnings } => {
            for w in warnings {
                log::warn!("config {}: {w}", config_path.display());
            }
        }
        config::LoadOutcome::Created => {
            log::info!("created default config {}", config_path.display())
        }
        config::LoadOutcome::Migrated { notes, backup } => {
            log::info!(
                "config {} was a 0.0.1 file; migrated it (original kept as {})",
                config_path.display(),
                backup.display()
            );
            for n in notes {
                log::info!("migration: {n}");
            }
        }
        config::LoadOutcome::Replaced { error, moved_to } => log::error!(
            "config {} is invalid ({error}); moved it to {} and started with defaults",
            config_path.display(),
            moved_to.display()
        ),
    }

    // Network interface. At boot launchd may start us before DHCP is done:
    // wait for a real interface instead of settling on loopback for good.
    let wanted = args
        .interface
        .clone()
        .unwrap_or_else(|| cfg.interface.clone());
    let Some(selected) = wait_for_interface(&wanted, &signals)? else {
        log::info!("signal received while waiting for a network interface; exiting");
        return Ok(());
    };
    let iface = selected.iface.clone();
    // For netwatch: a later change of the setting to automatic (SPEC 7).
    let started_wanted = wanted.clone();
    let ip = iface.ipv4.expect("selection guarantees an IPv4 address");
    if let Some(w) = &selected.warning {
        log::warn!("{w}");
    }
    let all_ifaces = netif::list_quick().unwrap_or_default();
    let (clock_identity, id_source) =
        clock::choose_clock_identity(&iface, &all_ifaces, cfg.ptp.fallback_identity())?;
    match id_source {
        clock::IdentitySource::InterfaceMac => {}
        clock::IdentitySource::OtherMac(name) => log::info!(
            "ptp: {} has no MAC address; clock identity {clock_identity} is from {name}'s",
            iface.name
        ),
        clock::IdentitySource::Persisted => log::warn!(
            "ptp: no usable MAC address; using the saved clock identity {clock_identity} \
             (non-standard: not from a MAC address, IEEE 1588-2008 7.5.2.2)"
        ),
        clock::IdentitySource::NewRandom => {
            cfg.ptp.fallback_clock_identity = clock_identity.to_dashed_hex();
            match config::save_atomic(&config_path, &cfg) {
                Ok(()) => log::warn!(
                    "ptp: no usable MAC address; made the clock identity {clock_identity} and \
                     saved it in the config so it stays the same (non-standard: not from a \
                     MAC address, IEEE 1588-2008 7.5.2.2)"
                ),
                Err(e) => log::warn!(
                    "ptp: no usable MAC address; using the random clock identity \
                     {clock_identity} (non-standard), but could not save it, so it changes \
                     on the next start: {e}"
                ),
            }
        }
    }

    let api_addr = args
        .api_bind
        .or_else(|| cfg.api_bind_addr())
        .ok_or("invalid api.bind")?;

    // Shared memory and the initial (free-running) clock.
    let shm_name = args.shm_name.clone();
    #[cfg(not(target_os = "macos"))]
    let shm_name = Some(shm_name.unwrap_or_else(|| ea_core::shm::EA_SHM_DEFAULT_NAME.to_owned()));
    let shm = EngineShm::create(
        shm_name.as_deref(),
        cfg.channels.outputs,
        cfg.channels.inputs,
        cfg.rec_latency_frames(),
        cfg.play_latency_frames(),
    )?;
    let realtime_offset = hostclock::realtime_ns() as i64 - hostclock::host_ns() as i64;
    let now = hostclock::host_ns();
    let media_clock = MediaClock::new(
        now,
        &clock::freerun_map(now, realtime_offset, clock_identity),
        0,
    );
    {
        let h = shm.header();
        h.write_clock(&media_clock.anchor());
        h.engine_heartbeat_ns.store(now, Ordering::Release);
        let m = media_clock.anchor().media_at_u64(now);
        h.rec_zeroed_until.store(m, Ordering::Release);
        h.rec_written_until.store(m, Ordering::Release);
        h.engine_state
            .store(ENGINE_STATE_FREERUN, Ordering::Release);
    }

    // PTP.
    let mut ptp_cfg = PtpConfig::new(clock_identity, realtime_offset);
    ptp_cfg.mode = cfg.ptp_mode();
    ptp_cfg.domain = cfg.ptp.domain;
    ptp_cfg.priority1 = cfg.ptp.priority1;
    ptp_cfg.priority2 = cfg.ptp.priority2;
    ptp_cfg.log_announce_interval = cfg.ptp.log_announce_interval;
    ptp_cfg.log_min_delay_req_interval = cfg.ptp.log_min_delay_req_interval;
    ptp_cfg.announce_receipt_timeout = cfg.ptp.announce_receipt_timeout;
    // For the management CLOCK_DESCRIPTION (answered read-only, SPEC 6.1).
    ptp_cfg.protocol_address = Some(ip);
    ptp_cfg.user_description = cfg.device_name.clone();
    let cfg_unicast_replies = cfg.ptp.unicast_replies;
    let cfg_qos = cfg.qos_profile();
    let ptp_ports = match args.test_ptp_ports {
        Some((event, general)) => {
            log::warn!(
                "PTP uses test ports UDP {event}/{general} (--test-ptp-ports, for testing only)"
            );
            PtpPorts { event, general }
        }
        None => PtpPorts::STANDARD,
    };
    let (ptp_sockets, ptp_error) = if args.no_ptp {
        log::info!("PTP disabled (--no-ptp): free-running clock");
        (
            None,
            Some("it was turned off when EtherAudio started (--no-ptp).".to_owned()),
        )
    } else {
        match PtpSockets::open(ip, ptp_ports, cfg_qos) {
            Ok(s) => (Some(s), None),
            Err(e) => {
                log::warn!(
                    "PTP off for now: cannot open {e} on {ip}; free-running clock, retrying \
                     every {} s",
                    clock::PTP_RETRY_NS / 1_000_000_000
                );
                (None, Some(e.reason()))
            }
        }
    };
    let ptp_enabled = ptp_sockets.is_some();
    let clock_shared = Arc::new(ClockShared::new(ClockStatus::initial(
        ptp_cfg.mode,
        clock_identity,
        ptp_error.clone(),
    )));

    let info = EngineInfo {
        hostname,
        iface: iface.clone(),
        ip,
        config_path: config_path.clone(),
        clock_identity,
        started_host_ns: started,
        // After the interface wait and the PTP socket setup; the PTP thread
        // and its listen period start right after this (SPEC 5 SAP hold).
        ptp_started_host_ns: hostclock::host_ns(),
        // Automatic destinations are saved for good (SPEC 7): never from
        // an interface that is only a fallback (EngineInfo::persist_auto_dests,
        // decided again on every config change).
        auto_selected: selected.auto,
        loopback_fallback: selected.loopback_fallback,
        interface_override: args.interface.clone(),
        exit_on_restart: true,
    };
    let engine = Arc::new(Engine::new(info, shm, Arc::clone(&clock_shared)));
    // Streams whose sockets cannot be created (port in use, failed join)
    // are reported per stream and retried; the others run. The config
    // itself is never altered to work around such failures.
    engine
        .apply_initial(cfg)
        .map_err(|e| format!("applying config: {}", e.message))?;

    let server = api::bind(api_addr)?;
    let api_bound = server.server_addr().to_ip().unwrap_or(api_addr);
    let api_port = api_bound.port();
    let sap_socket = match sap::open_socket(ip) {
        Ok(s) => {
            // It joined 239.255.255.255: kept alive by the membership
            // refresh (SPEC 7.9).
            engine.sap_open.store(true, Ordering::Relaxed);
            Some(s)
        }
        Err(e) => {
            log::warn!("SAP disabled: cannot open 239.255.255.255:9875 on {ip}: {e}");
            None
        }
    };

    // Threads.
    let mut threads = Vec::new();
    let ptp_ctx = PtpThreadCtx {
        shared: clock_shared,
        sockets: ptp_sockets,
        open: (!args.no_ptp).then_some((ip, ptp_ports)),
        ptp_error,
        base_config: ptp_cfg,
        unicast_replies: cfg_unicast_replies,
        qos: cfg_qos,
        realtime_offset_ns: realtime_offset,
        clock: media_clock,
    };
    let e = Arc::clone(&engine);
    threads.push(spawn("ea-ptp", move || {
        clock::run(ptp_ctx, e.shm.header(), &e.shutdown)
    })?);

    let e = Arc::clone(&engine);
    let reader = engine.table.reader(READER_TX).expect("tx reader slot");
    threads.push(spawn("ea-tx", move || {
        let v = e.shm.view();
        tx::run(reader, v.header(), v.play_ring(), &e.shutdown)
    })?);

    let e = Arc::clone(&engine);
    let reader = engine.table.reader(READER_RX).expect("rx reader slot");
    threads.push(spawn("ea-rx", move || {
        let v = e.shm.view();
        rx::run(reader, v.header(), v.rec_ring(), &e.shutdown)
    })?);

    let e = Arc::clone(&engine);
    let sap_thread = spawn_utility("ea-sap", move || {
        let wanted = || e.local_announcements();
        sap::run(
            sap_socket,
            e.info.ip,
            &e.discovery,
            &wanted,
            &e.sap_dirty,
            &e.shutdown,
        )
    })?;

    let e = Arc::clone(&engine);
    threads.push(spawn_utility("ea-heartbeat", move || heartbeat::run(&e))?);

    let e = Arc::clone(&engine);
    threads.push(spawn_utility("ea-api", move || {
        api::run(server, api_port, e)
    })?);

    let e = Arc::clone(&engine);
    let current = iface.clone();
    threads.push(spawn_utility("ea-netwatch", move || {
        watch_interface(&e, &current, started_wanted)
    })?);

    // Backup IGMP querier and membership refresh (SPEC 7.9).
    let e = Arc::clone(&engine);
    threads.push(spawn_utility("ea-netguard", move || netguard::run(&e))?);

    log::info!(
        "etheraudiod {} running: interface {} ({ip}), API http://{api_bound}/, {} \
         (instance {:016x}, {}), clock identity {clock_identity}, PTP {}",
        ea_core::VERSION,
        iface.name,
        engine.shm.description(),
        engine.shm.engine_instance(),
        if engine.shm.locked_in_ram() {
            "locked in RAM"
        } else {
            "not locked in RAM"
        },
        if ptp_enabled {
            "on"
        } else if args.no_ptp {
            "off"
        } else {
            "off (retrying)"
        },
    );

    let sig = wait_for_signal(&signals);
    log::info!("signal {sig} received, shutting down");
    engine.shutdown.store(true, Ordering::SeqCst);
    if sap_thread.join().is_err() {
        log::error!("sap thread panicked");
    }
    for t in threads {
        let name = t.thread().name().unwrap_or("?").to_owned();
        if t.join().is_err() {
            log::error!("thread {name} panicked");
        }
    }
    let h = engine.shm.header();
    h.engine_state
        .store(ENGINE_STATE_STOPPED, Ordering::Release);
    engine.shm.unlink();
    engine.reclaim();
    log::info!(
        "rt: tx max wake {} us, tx max wake lateness {} us, rx max wake {} us",
        tx::MAX_WAKE_NS.load(Ordering::Relaxed) / 1000,
        tx::MAX_WAKE_LATE_NS.load(Ordering::Relaxed) / 1000,
        rx::MAX_WAKE_NS.load(Ordering::Relaxed) / 1000
    );
    log::info!("stopped");
    match engine.take_restart_reason() {
        // A non-zero exit makes launchd (KeepAlive) start us again with a
        // fresh interface selection or the new channel counts (SPEC 3.3).
        Some(r) => Err(r),
        None => Ok(()),
    }
}

/// How long start-up waits for a non-loopback interface with IPv4 before
/// falling back to loopback.
const INTERFACE_WAIT_NS: u64 = 30_000_000_000;
/// Poll period while waiting for an interface.
const INTERFACE_POLL: std::time::Duration = std::time::Duration::from_millis(500);
/// How often the running engine re-checks its interface.
const NETWATCH_PERIOD_NS: u64 = 3_000_000_000;

/// True if SIGINT or SIGTERM is pending (they are blocked in all threads).
fn stop_signal_pending() -> bool {
    // SAFETY: sigpending fills a valid sigset.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        if libc::sigpending(&mut set) != 0 {
            return false;
        }
        libc::sigismember(&set, libc::SIGTERM) == 1 || libc::sigismember(&set, libc::SIGINT) == 1
    }
}

/// Selects the network interface, waiting up to [`INTERFACE_WAIT_NS`] for
/// the configured one (if a name is configured) or any usable one before
/// falling back to automatic selection or loopback. Returns None if a stop
/// signal arrived while waiting.
fn wait_for_interface(
    wanted: &str,
    _signals: &libc::sigset_t,
) -> Result<Option<netif::Selected>, String> {
    let deadline = hostclock::host_ns() + INTERFACE_WAIT_NS;
    let mut logged = false;
    loop {
        let list = netif::list().map_err(|e| format!("listing network interfaces: {e}"))?;
        let deadline_passed = hostclock::host_ns() >= deadline;
        if let Some(s) = netif::select_startup(&list, wanted, deadline_passed) {
            return Ok(Some(s));
        }
        if stop_signal_pending() {
            return Ok(None);
        }
        if deadline_passed {
            return netif::loopback_fallback(&list, wanted).map(Some);
        }
        if !logged {
            if wanted.is_empty() {
                log::warn!(
                    "waiting up to {} s for a network interface with an IPv4 address",
                    INTERFACE_WAIT_NS / 1_000_000_000
                );
            } else {
                log::warn!(
                    "waiting up to {} s for network interface {wanted:?} to have an IPv4 address",
                    INTERFACE_WAIT_NS / 1_000_000_000
                );
            }
            logged = true;
        }
        std::thread::sleep(INTERFACE_POLL);
    }
}

/// The netwatch thread. Keeps the engine's interface list current
/// ([`netif::NetifCache::poll`]: a cheap check every second, the full
/// enumeration when that sees a change and otherwise every few seconds),
/// so status and API requests never enumerate interfaces. Every few
/// seconds it checks whether the engine should select its interface again
/// (see [`netif::reselect_reason`]); if so it records why and raises
/// SIGTERM, so the engine shuts down cleanly and exits non-zero for
/// launchd to restart it.
/// `started_wanted` is the configured name the interface was selected
/// with, so a change of the setting since then is seen at the first check
/// ([`netif::reselect_reason_after`]).
fn watch_interface(engine: &Engine, current: &netif::NetInterface, started_wanted: String) {
    let mut last_wanted = started_wanted;
    let start = hostclock::host_ns();
    let mut next_poll = start;
    let mut next_check = start + NETWATCH_PERIOD_NS;
    while !engine.shutdown.load(Ordering::Relaxed) {
        let now = hostclock::host_ns();
        if now >= next_poll {
            next_poll = now + netif::NETIF_POLL_NS;
            if let Err(e) = engine.netifs.poll(now) {
                log::warn!("listing network interfaces: {e}");
            }
        }
        if now >= next_check {
            next_check = now + NETWATCH_PERIOD_NS;
            // On a listing error, check again next period (with the
            // previous setting still as the reference).
            let r = engine.netifs.get().ok().and_then(|list| {
                let wanted = engine.wanted_interface();
                let r = netif::reselect_reason_after(current, &last_wanted, &wanted, &list);
                last_wanted = wanted;
                r
            });
            if let Some(r) = r {
                log::warn!("{r}; restarting the engine to select the network interface again");
                engine.set_restart_reason(format!("{r}; exiting so the engine restarts"));
                // SAFETY: sends a signal to our own process.
                unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
