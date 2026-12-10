// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `etheraudiod`: the EtherAudio engine daemon (SPEC 7).
//!
//! Start-up: parse arguments, load (or create) the config, pick the network
//! interface, create the shared memory region, publish a free-running clock
//! anchor, open the PTP and SAP sockets, bind the API, then start the
//! threads (ptp, tx, rx, sap, heartbeat, api; plus the Mach server on
//! macOS). SIGINT/SIGTERM trigger a clean shutdown: SAP deletions are sent,
//! `engine_state` is set to 0 and the POSIX shm name is removed.

mod api;
mod args;
mod clock;
mod config;
mod engine;
mod engine_shm;
mod heartbeat;
mod net;
mod netif;
mod rcu;
mod rx;
mod sap;
mod streams;
#[cfg(test)]
mod testutil;
mod tx;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use ea_core::hostclock;
use ea_core::ptp::{ClockIdentity, PtpConfig, PtpRole};
use ea_core::shm::{ENGINE_STATE_FREERUN, ENGINE_STATE_STOPPED};

use crate::clock::{ClockShared, ClockStatus, MediaClock, PtpSockets, PtpThreadCtx};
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
    let (cfg, created) = config::load_or_create(&config_path, &hostname)
        .map_err(|e| format!("config {}: {e}", config_path.display()))?;
    if created {
        log::info!("created default config {}", config_path.display());
    }

    // Network interface.
    let wanted = args
        .interface
        .clone()
        .unwrap_or_else(|| cfg.interface.clone());
    let list = netif::list().map_err(|e| format!("listing network interfaces: {e}"))?;
    let iface = netif::select(&list, &wanted)?;
    let ip = iface.ipv4.expect("select() guarantees an IPv4 address");
    if iface.loopback && wanted.is_empty() {
        log::warn!(
            "no usable network interface found; using loopback {}",
            iface.name
        );
    }
    let clock_identity = match iface.usable_mac() {
        Some(mac) => ClockIdentity::from_mac(mac),
        None => ClockIdentity::random().map_err(|e| format!("random clock identity: {e}"))?,
    };

    let api_addr = args
        .api_bind
        .or_else(|| cfg.api_bind_addr())
        .ok_or("invalid api.bind")?;

    // Shared memory and the initial (free-running) clock.
    let shm_name = args.shm_name.clone();
    #[cfg(not(target_os = "macos"))]
    let shm_name = Some(shm_name.unwrap_or_else(|| ea_core::shm::EA_SHM_DEFAULT_NAME.to_owned()));
    let shm = EngineShm::create(shm_name.as_deref())?;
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
    let ptp_sockets = if args.no_ptp {
        log::info!("PTP disabled (--no-ptp): free-running clock");
        None
    } else {
        match PtpSockets::open(ip) {
            Ok(s) => Some(s),
            Err(e) => {
                log::warn!(
                    "PTP disabled: cannot open UDP 319/320 on {ip}: {e} (binding ports below 1024 \
                     needs root on Linux); free-running clock"
                );
                None
            }
        }
    };
    let ptp_enabled = ptp_sockets.is_some();
    let clock_shared = Arc::new(ClockShared {
        status: Mutex::new(ClockStatus {
            mode: ptp_cfg.mode,
            ptp_enabled,
            role: PtpRole::Listening,
            locked: false,
            gm_identity: clock_identity,
            offset_ns: 0,
            mean_path_delay_ns: 0,
            epoch: 0,
        }),
        pending: Mutex::new(None),
    });

    let info = EngineInfo {
        hostname,
        iface: iface.clone(),
        ip,
        config_path: config_path.clone(),
        clock_identity,
        started_host_ns: started,
    };
    let engine = Arc::new(Engine::new(info, shm, Arc::clone(&clock_shared)));
    if let Err(e) = engine.apply_initial(cfg.clone()) {
        if e.status < 500 {
            return Err(format!("applying config: {}", e.message));
        }
        // A socket could not be created (e.g. a multicast join failed).
        // Keep running so the API/UI can fix it, with all streams disabled
        // in memory (the file is left untouched until the next change).
        log::error!(
            "applying config: {}; starting with all streams disabled",
            e.message
        );
        let mut off = cfg;
        off.tx_streams.iter_mut().for_each(|s| s.enabled = false);
        off.rx_streams.iter_mut().for_each(|s| s.enabled = false);
        engine
            .apply_initial(off)
            .map_err(|e| format!("applying config: {}", e.message))?;
    }

    let server = api::bind(api_addr)?;
    let api_port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .unwrap_or(api_addr.port());
    let sap_socket = match sap::open_socket(ip) {
        Ok(s) => Some(s),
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
        base_config: ptp_cfg,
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
    let sap_thread = spawn("ea-sap", move || {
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
    threads.push(spawn("ea-heartbeat", move || heartbeat::run(&e))?);

    let e = Arc::clone(&engine);
    threads.push(spawn("ea-api", move || api::run(server, api_port, e))?);

    log::info!(
        "etheraudiod {} running: interface {} ({ip}), API http://127.0.0.1:{api_port}/, {} \
         (instance {:016x}), clock identity {clock_identity}, PTP {}",
        ea_core::VERSION,
        iface.name,
        engine.shm.description(),
        engine.shm.engine_instance(),
        if ptp_enabled { "on" } else { "off" },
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
    log::info!("stopped");
    Ok(())
}
