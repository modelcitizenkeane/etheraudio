// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The engine control plane: owns the configuration, the stream runtimes,
//! the source catalog and receive plan, and the RCU stream table (SPEC 7).
//!
//! Configuration changes follow one path ([`Engine::mutate`] →
//! `apply_locked`): fill in automatic destinations → normalize and
//! validate → create any new transmit sockets → save the file atomically
//! → refresh the sources and the receive plan (creating or reusing
//! receive runtimes) → publish the new immutable stream table to the
//! real-time threads → commit. A validation error, a socket error for a
//! send stream the request added or changed, or a save error leaves the
//! running state and the file unchanged.
//!
//! The configuration held here is always the user's configuration. A
//! stream whose socket cannot be created is left out of the real-time
//! table and reported with an `error`; failed streams are retried
//! periodically ([`Engine::retry_failed_streams`]).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use ea_core::hostclock;
use ea_core::ptp::{ClockIdentity, PtpRole};
use serde_json::Value;

use crate::clock::{ClockShared, ClockStatus, PtpSettings};
use crate::config::{self, unix_ms, Channels, Config, RememberedSource};
use crate::engine_shm::EngineShm;
use crate::netcheck::RxSample;
use crate::netguard::{NetGuardInputs, NetGuardShared};
use crate::netif::{NetInterface, NetifCache};
use crate::rcu::Rcu;
use crate::routing::{self, Before, Placement, Plan, RouteState, Sample, SubStatus};
use crate::sap::{Discovered, Discovery, LocalAnnouncement};
use crate::sends;
use crate::sources::{self, Catalog, LocalPart};
use crate::streams::{
    tx_dest, ChannelMap, RxEntry, RxParams, RxRuntime, RxStats, StreamTable, TxEntry, TxRuntime,
    TxStats,
};

/// An error with an HTTP status, returned by control operations.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
    /// Extra fields merged into the error body (`confirm`, `conflicts`,
    /// `config_revision`).
    pub extra: Value,
}

impl ApiError {
    pub fn new(status: u16, message: impl Into<String>) -> ApiError {
        ApiError {
            status,
            message: message.into(),
            extra: Value::Null,
        }
    }
    pub fn bad_request(message: impl Into<String>) -> ApiError {
        Self::new(400, message)
    }
    pub fn not_found(message: impl Into<String>) -> ApiError {
        Self::new(404, message)
    }
    pub fn internal(message: impl Into<String>) -> ApiError {
        Self::new(500, message)
    }
    /// With extra body fields.
    pub fn with(mut self, extra: Value) -> ApiError {
        self.extra = extra;
        self
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status, self.message)
    }
}

/// The 423 message (SPEC 7.5).
pub const LOCKED_MESSAGE: &str =
    "Routing is locked. Unlock it in Settings or from the EtherAudio menu.";
/// The `if_revision` 409 message (SPEC 7.5).
pub const REVISION_MESSAGE: &str = "Routing was changed somewhere else (another window, the menu \
     bar or the command line). The screen has been refreshed; please check and try again.";

/// While PTP is enabled and no master has been followed or led yet, SAP
/// announcements are held this long after PTP starts (the auto-mode listen
/// period plus 1 s), so the first SDP does not name our own clock as
/// `ts-refclk` while we send no PTP.
pub const SAP_GM_GRACE_NS: u64 = ea_core::ptp::port::AUTO_MIN_LISTEN_NS + 1_000_000_000;

/// The grandmaster identity announced as `ts-refclk` in our SDPs (SPEC 5).
/// It follows the PTP role: the followed grandmaster, or our own identity
/// while leading. While listening (no master) the last known value is
/// kept (holdover).
///
/// With PTP off the SDP still uses the PTP form with our own identity
/// (`a=ts-refclk:ptp=IEEE1588-2008:<own id>:<domain>`), not RFC 7273's
/// `a=ts-refclk:local`, on purpose: AES67-2018 signals the reference clock
/// with the IEEE 1588-2008 form and requires receivers to support only
/// that, and Dante silently ignores SDP it does not consider well formed
/// (Audinate's SDP notes), so `local` would risk the stream not being
/// received at all. The PTP form stays true: our
/// RTP timestamps come from our own clock on the PTP epoch (TAI from
/// CLOCK_REALTIME), named by our own clock identity, exactly as when we
/// lead; a receiver comparing grandmasters sees a different one and
/// treats the stream as from another clock domain, which it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnnouncedGm {
    gm: Option<ClockIdentity>,
}

impl AnnouncedGm {
    /// Updates from the clock status and returns the identity to announce,
    /// or None while announcements should be held.
    pub fn update(
        &mut self,
        status: &ClockStatus,
        own: ClockIdentity,
        since_start_ns: u64,
    ) -> Option<ClockIdentity> {
        match status.role {
            PtpRole::Follower => self.gm = Some(status.gm_identity),
            PtpRole::Leader => self.gm = Some(own),
            PtpRole::Listening => {
                if self.gm.is_none() && (!status.ptp_enabled || since_start_ns >= SAP_GM_GRACE_NS) {
                    self.gm = Some(own);
                }
            }
        }
        self.gm
    }
}

/// Meter floor in dBFS.
pub const METER_FLOOR_DB: f32 = -120.0;

/// Peak meters in dBFS, written by the heartbeat thread, read by the API.
pub struct Meters {
    pub play: Vec<AtomicU32>,
    pub rec: Vec<AtomicU32>,
}

impl Meters {
    fn new(p: usize, r: usize) -> Meters {
        let mk = |n: usize| {
            (0..n)
                .map(|_| AtomicU32::new(METER_FLOOR_DB.to_bits()))
                .collect()
        };
        Meters {
            play: mk(p),
            rec: mk(r),
        }
    }

    /// Stores linear peaks as dBFS (floor −120).
    pub fn store(dst: &[AtomicU32], peaks: &[f32]) {
        for (d, &p) in dst.iter().zip(peaks) {
            d.store(peak_to_dbfs(p).to_bits(), Ordering::Relaxed);
        }
    }

    fn load(src: &[AtomicU32]) -> Vec<f64> {
        src.iter()
            .map(|v| {
                let db = f32::from_bits(v.load(Ordering::Relaxed)) as f64;
                (db * 10.0).round() / 10.0
            })
            .collect()
    }
}

/// Linear peak to dBFS with a −120 dB floor.
pub fn peak_to_dbfs(p: f32) -> f32 {
    if p.is_nan() || p <= 0.0 {
        return METER_FLOOR_DB;
    }
    (20.0 * p.log10()).max(METER_FLOOR_DB)
}

/// SDP session version bookkeeping for one send part.
struct SdpVersion {
    /// SDP generated with version 0 (the "signature" of the content).
    signature: String,
    version: u64,
}

/// How long a forgotten or pruned source stays restorable.
const TOMBSTONE_NS: u64 = 600 * 1_000_000_000;
/// Most tombstones kept.
const MAX_TOMBSTONES: usize = 32;
/// Background saves of remembered data happen at most this often.
const DATA_SAVE_NS: u64 = 10 * 1_000_000_000;
/// Pruning runs this often (and on every config apply).
const PRUNE_NS: u64 = 3600 * 1_000_000_000;
/// Counter samples kept per subscription (every 500 ms: 2 s).
const SAMPLES: usize = 5;

/// Mutable control state, guarded by one mutex.
struct Control {
    /// The user's configuration (never altered to work around failures).
    config: Config,
    /// Send part id → runtime.
    tx: HashMap<String, Arc<TxRuntime>>,
    /// Subscription id → runtime.
    rx: HashMap<String, Arc<RxRuntime>>,
    /// Send parts whose socket could not be created: id → error.
    stream_errors: HashMap<String, String>,
    /// Subscriptions whose socket could not be created: id → error.
    rx_errors: HashMap<String, String>,
    sdp_versions: HashMap<String, SdpVersion>,
    announced_gm: AnnouncedGm,
    /// `config_revision` counter.
    revision: u64,
    /// Stream table generation.
    generation: u64,
    catalog: Catalog,
    plan: Plan,
    /// Input → (subscription id, stream channel) of the published table.
    feeds: BTreeMap<u32, (String, u32)>,
    tombstones: Vec<(RememberedSource, u64)>,
    was_present: HashSet<String>,
    samples: HashMap<String, VecDeque<Sample>>,
    data_dirty: bool,
    last_data_save_ns: u64,
    last_prune_ns: u64,
    /// Prune at the next refresh (set by every applied change, SPEC 7.4).
    prune_now: bool,
}

/// Static facts fixed at engine start.
pub struct EngineInfo {
    pub hostname: String,
    pub iface: NetInterface,
    pub ip: Ipv4Addr,
    pub config_path: PathBuf,
    pub clock_identity: ClockIdentity,
    /// Process start (for `uptime_s`).
    pub started_host_ns: u64,
    /// When the network interface was selected and PTP and SAP started.
    pub ptp_started_host_ns: u64,
    /// True if `iface` was chosen automatically at start-up.
    pub auto_selected: bool,
    /// True if `iface` is loopback, taken only because no other interface
    /// was usable at start-up.
    pub loopback_fallback: bool,
    /// The `--interface` command line override.
    pub interface_override: Option<String>,
    /// Raise SIGTERM for a scheduled restart (false in tests, SPEC 3.3).
    pub exit_on_restart: bool,
}

impl EngineInfo {
    /// The configured interface name in effect (SPEC 7).
    pub fn wanted_interface(&self, config: &Config) -> String {
        match &self.interface_override {
            Some(name) => name.clone(),
            None => config.interface.clone(),
        }
    }

    /// Whether automatic multicast destinations are resolved and saved
    /// (SPEC 7.1) when `config` is applied: not while the engine runs on
    /// an interface that is only a fallback.
    pub fn persist_auto_dests(&self, config: &Config) -> bool {
        if self.loopback_fallback || (self.auto_selected && self.iface.loopback) {
            return false;
        }
        let wanted = self.wanted_interface(config);
        wanted.is_empty() || wanted == self.iface.name
    }

    /// Time since PTP and SAP started, for [`AnnouncedGm::update`].
    pub fn announce_hold_elapsed_ns(&self, now_host_ns: u64) -> u64 {
        now_host_ns.saturating_sub(self.ptp_started_host_ns)
    }
}

/// The engine.
pub struct Engine {
    pub info: EngineInfo,
    pub shm: EngineShm,
    pub shutdown: AtomicBool,
    pub table: Arc<Rcu<StreamTable>>,
    pub clock: Arc<ClockShared>,
    pub discovery: Discovery,
    pub sap_dirty: AtomicBool,
    /// The sources or the receive plan need a refresh (SPEC 7.6).
    pub routing_dirty: AtomicBool,
    pub meters: Meters,
    /// Network interfaces, refreshed by the netwatch thread; status and
    /// API requests read this instead of enumerating interfaces.
    pub netifs: NetifCache,
    /// IGMP querier and membership refresh state (ea-netguard, SPEC 7.9).
    pub netguard: NetGuardShared,
    /// The SAP socket is open (it joined 239.255.255.255).
    pub sap_open: AtomicBool,
    /// The running region's counts (fixed for the engine's life).
    pub running: Channels,
    restart: AtomicBool,
    restart_reason: Mutex<Option<String>>,
    control: Mutex<Control>,
}

/// RCU reader slots.
pub const READER_TX: usize = 0;
/// RCU reader slots.
pub const READER_RX: usize = 1;

/// Options of a mutation (SPEC 7.5).
#[derive(Clone, Debug, Default)]
pub struct MutOpts {
    /// Refuse with 409 unless this equals `config_revision`.
    pub if_revision: Option<String>,
    /// Refuse with 423 while routing is locked.
    pub lockable: bool,
}

/// Context handed to a mutation closure.
pub struct MutCtx<'a> {
    pub catalog: &'a Catalog,
    pub tombstones: Vec<RememberedSource>,
    pub now_ms: u64,
    pub wireless: bool,
    pub loopback: bool,
}

impl MutCtx<'_> {
    /// A resolver for route operations.
    pub fn resolver(&self) -> routing::Resolver<'_> {
        routing::Resolver {
            cat: self.catalog,
            tombstones: &self.tombstones,
            now_ms: self.now_ms,
        }
    }
}

/// What a mutation changed.
#[derive(Clone, Debug, Default)]
pub struct Applied {
    /// Routes changed, by input, as they were before.
    pub before: Vec<Before>,
    pub config_revision: String,
}

/// Everything the API views need, taken under the lock at one instant.
pub struct Snapshot {
    pub config: Config,
    pub catalog: Catalog,
    pub plan: Plan,
    /// Route state by input.
    pub states: BTreeMap<u32, RouteState>,
    /// Clock comparison by source key.
    pub clocks: HashMap<String, &'static str>,
    pub config_revision: String,
    pub running: Channels,
    pub restart_pending: bool,
    pub tx_stats: HashMap<String, TxStats>,
    pub tx_errors: HashMap<String, String>,
    pub tx_warnings: HashMap<String, String>,
    /// Generated SDP text per send part id (current session version).
    pub sdps: HashMap<String, String>,
    pub dests: HashMap<String, Ipv4Addr>,
    pub rx_stats: HashMap<String, RxStats>,
    pub rx_errors: HashMap<String, String>,
    pub now_host_ns: u64,
}

impl Engine {
    /// Creates the engine with no streams; then call
    /// [`Engine::apply_initial`].
    pub fn new(info: EngineInfo, shm: EngineShm, clock: Arc<ClockShared>) -> Engine {
        let (p, r) = shm.view().geometry();
        Engine {
            info,
            shutdown: AtomicBool::new(false),
            table: Rcu::new(StreamTable::default(), 2, crate::rcu::DEFAULT_GRACE_NS),
            clock,
            discovery: Discovery::default(),
            sap_dirty: AtomicBool::new(true),
            routing_dirty: AtomicBool::new(false),
            meters: Meters::new(p as usize, r as usize),
            netifs: NetifCache::default(),
            netguard: NetGuardShared::default(),
            sap_open: AtomicBool::new(false),
            running: Channels {
                outputs: p,
                inputs: r,
            },
            restart: AtomicBool::new(false),
            restart_reason: Mutex::new(None),
            shm,
            control: Mutex::new(Control {
                config: Config::default(),
                tx: HashMap::new(),
                rx: HashMap::new(),
                stream_errors: HashMap::new(),
                rx_errors: HashMap::new(),
                sdp_versions: HashMap::new(),
                announced_gm: AnnouncedGm::default(),
                revision: 0,
                generation: 0,
                catalog: Catalog::default(),
                plan: Plan::default(),
                feeds: BTreeMap::new(),
                tombstones: Vec::new(),
                was_present: HashSet::new(),
                samples: HashMap::new(),
                data_dirty: false,
                last_data_save_ns: 0,
                last_prune_ns: 0,
                prune_now: false,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Applies the configuration loaded at start-up. It is saved only if
    /// automatic destinations were filled in. Streams whose sockets fail
    /// are reported in the status, not fatal.
    pub fn apply_initial(&self, config: Config) -> Result<(), ApiError> {
        let mut ctl = self.lock();
        ctl.last_prune_ns = hostclock::host_ns();
        self.apply_locked(&mut ctl, config, false)
    }

    /// Retries send parts and subscriptions whose sockets could not be
    /// created (call periodically from a normal thread).
    pub fn retry_failed_streams(&self) {
        let mut ctl = self.lock();
        if !ctl.stream_errors.is_empty() {
            let cfg = ctl.config.clone();
            if let Err(e) = self.apply_locked(&mut ctl, cfg, false) {
                log::warn!("retrying failed streams: {}", e.message);
            }
        } else if !ctl.rx_errors.is_empty() {
            self.refresh_locked(&mut ctl);
        }
    }

    /// The current configuration.
    pub fn config(&self) -> Config {
        self.lock().config.clone()
    }

    /// The configured interface name in effect now.
    pub fn wanted_interface(&self) -> String {
        self.info.wanted_interface(&self.lock().config)
    }

    /// True once a restart (channel count change) was scheduled (SPEC 3.3).
    pub fn restart_requested(&self) -> bool {
        self.restart.load(Ordering::Acquire)
    }

    /// Records why the engine is about to exit for a restart.
    pub fn set_restart_reason(&self, reason: String) {
        *self
            .restart_reason
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(reason);
    }

    /// The recorded restart reason, if any.
    pub fn take_restart_reason(&self) -> Option<String> {
        self.restart_reason
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Schedules the engine restart of SPEC 3.3: SIGTERM to ourselves
    /// 500 ms from now (so the response is delivered), unless disabled
    /// for tests.
    fn schedule_restart(&self, c: Channels) {
        self.set_restart_reason(format!(
            "channel counts changed; exiting so the engine restarts with {} outputs and {} inputs",
            c.outputs, c.inputs
        ));
        if self.restart.swap(true, Ordering::AcqRel) {
            return;
        }
        log::warn!(
            "device channels changed to {} outputs and {} inputs; restarting the engine",
            c.outputs,
            c.inputs
        );
        if self.info.exit_on_restart {
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(500));
                // SAFETY: sends a signal to our own process.
                unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
            });
        }
    }

    fn revision_string(&self, ctl: &Control) -> String {
        format!("{:016x}-{}", self.shm.engine_instance(), ctl.revision)
    }

    /// The current `config_revision`.
    #[cfg(all(test, target_os = "linux"))]
    pub fn config_revision(&self) -> String {
        self.revision_string(&self.lock())
    }

    /// Runs `f` on a copy of the configuration and applies the result
    /// atomically with respect to other changes (SPEC 7.5 concurrency and
    /// lock rules). A change of the channel counts schedules the restart.
    pub fn mutate<R>(
        &self,
        opts: &MutOpts,
        f: impl FnOnce(&mut Config, &MutCtx<'_>) -> Result<R, ApiError>,
    ) -> Result<(R, Applied), ApiError> {
        let mut ctl = self.lock();
        if opts.lockable && ctl.config.routing_locked {
            return Err(ApiError::new(423, LOCKED_MESSAGE));
        }
        if let Some(r) = &opts.if_revision {
            let cur = self.revision_string(&ctl);
            if *r != cur {
                return Err(ApiError::new(409, REVISION_MESSAGE)
                    .with(serde_json::json!({ "config_revision": cur })));
            }
        }
        let now = hostclock::host_ns();
        ctl.tombstones
            .retain(|(_, t)| now.saturating_sub(*t) < TOMBSTONE_NS);
        let old = ctl.config.clone();
        let mut cfg = old.clone();
        let catalog = ctl.catalog.clone();
        let ctx = MutCtx {
            catalog: &catalog,
            tombstones: ctl.tombstones.iter().map(|(r, _)| r.clone()).collect(),
            now_ms: unix_ms(),
            wireless: self.info.iface.wireless,
            loopback: self.info.iface.loopback,
        };
        let r = f(&mut cfg, &ctx)?;
        if cfg != old {
            self.apply_locked(&mut ctl, cfg, true)?;
            ctl.revision += 1;
            // Sources removed by this change become tombstones; restored
            // ones leave the tombstone list.
            let now_keys: HashSet<String> =
                ctl.config.sources.iter().map(|s| s.key.clone()).collect();
            ctl.tombstones.retain(|(r, _)| !now_keys.contains(&r.key));
            for s in old.sources.iter().filter(|s| !now_keys.contains(&s.key)) {
                ctl.tombstones.push((s.clone(), now));
            }
            while ctl.tombstones.len() > MAX_TOMBSTONES {
                ctl.tombstones.remove(0);
            }
            if old.channels != ctl.config.channels {
                let c = ctl.config.channels;
                drop(ctl);
                if c != self.running || self.restart_requested() {
                    self.schedule_restart(c);
                }
                ctl = self.lock();
            }
        }
        let before = routing::before(&old.routes, &ctl.config.routes);
        Ok((
            r,
            Applied {
                before,
                config_revision: self.revision_string(&ctl),
            },
        ))
    }

    /// Validates, applies and saves a complete new configuration (PUT
    /// /api/v1/config); `node_id` may not change.
    pub fn apply_config(
        &self,
        new: Config,
        if_revision: Option<String>,
    ) -> Result<(Config, Applied), ApiError> {
        let opts = MutOpts {
            if_revision,
            lockable: true,
        };
        self.mutate(&opts, |cfg, _| {
            let mut new = new;
            if new.node_id.is_empty() {
                new.node_id = cfg.node_id.clone();
            } else if new.node_id != cfg.node_id {
                return Err(ApiError::bad_request(
                    "node_id cannot be changed here. Use Settings, Make a new identity.",
                ));
            }
            if new.device_name.trim().is_empty() {
                new.device_name = cfg.device_name.clone();
            }
            *cfg = new;
            Ok(())
        })
        .map(|(_, a)| (self.config(), a))
    }

    /// Applies `new`. `from_api` marks a change requested through the API:
    /// it is always saved, its extra checks apply (interface, api.bind),
    /// and a socket error for a send part it added or changed fails the
    /// request. Otherwise (start-up, retries) socket errors are only
    /// recorded.
    fn apply_locked(
        &self,
        ctl: &mut Control,
        mut new: Config,
        from_api: bool,
    ) -> Result<(), ApiError> {
        let ip = self.info.ip;
        let mut filled = false;
        if self.info.persist_auto_dests(&new) {
            if !self.info.persist_auto_dests(&ctl.config) {
                // This change ends the fallback exception (SPEC 7.1): save
                // the addresses the running streams use now.
                filled |= keep_in_memory_dests(&ctl.config, &mut new, ip);
            }
            let avoid: HashSet<Ipv4Addr> = self
                .discovery
                .list()
                .into_iter()
                .filter(|e| !e.local && e.stream.dest_ip.is_multicast())
                .map(|e| e.stream.dest_ip)
                .collect();
            filled |= new
                .assign_auto_dests_avoiding(ip, &avoid)
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
        }
        new.normalize();
        new.validate()
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        if from_api {
            check_api_only_fields(&self.netifs, &ctl.config, &new)?;
        }

        // Transmit runtimes: reuse by part id, create sockets otherwise.
        let audio_tos = new.qos_profile().tos().audio;
        let mut errors: HashMap<String, String> = HashMap::new();
        let mut tx_rts = HashMap::new();
        let old_enabled: HashSet<&str> = ctl
            .config
            .sends
            .iter()
            .filter(|s| s.enabled)
            .flat_map(|s| s.streams.iter().map(|p| p.id.as_str()))
            .collect();
        for send in &new.sends {
            for st in &send.streams {
                match ctl.tx.get(&st.id) {
                    Some(rt) => {
                        if send.enabled && !old_enabled.contains(st.id.as_str()) {
                            // Re-enabled: restart its packet clock instead
                            // of counting the pause as skipped packets.
                            rt.next_sample.store(0, Ordering::Relaxed);
                        }
                        tx_rts.insert(st.id.clone(), Arc::clone(rt));
                    }
                    None if send.enabled => match TxRuntime::new(ip, audio_tos) {
                        Ok(rt) => {
                            tx_rts.insert(st.id.clone(), Arc::new(rt));
                        }
                        Err(e) => {
                            errors.insert(
                                st.id.clone(),
                                format!("{}: cannot create transmit socket: {e}", st.id),
                            );
                        }
                    },
                    None => {}
                }
            }
        }
        if from_api {
            let mut ids: Vec<&String> = errors.keys().collect();
            ids.sort();
            for id in ids {
                if part_changed(&ctl.config, &new, id) {
                    return Err(ApiError::internal(errors[id].clone()));
                }
            }
        }
        if from_api || filled {
            config::save_atomic(&self.info.config_path, &new)
                .map_err(|e| ApiError::internal(format!("saving config: {e}")))?;
        }
        for (id, msg) in &errors {
            if ctl.stream_errors.get(id) != Some(msg) {
                log::error!(
                    "{msg}; the stream stays off until this is fixed (retried every few seconds)"
                );
            }
        }
        let old = std::mem::replace(&mut ctl.config, new);
        ctl.tx = tx_rts;
        ctl.stream_errors = errors;
        let parts: HashSet<String> = ctl
            .config
            .sends
            .iter()
            .flat_map(|s| s.streams.iter().map(|p| p.id.clone()))
            .collect();
        ctl.sdp_versions.retain(|id, _| parts.contains(id));
        let cfg = &ctl.config;
        let qos_changed = old.network.qos != cfg.network.qos;
        if qos_changed {
            // Live, no restart (SPEC 7.9): running streams' sockets in
            // place; TxRuntime keeps the marking for sockets made later.
            let qos = cfg.qos_profile();
            for rt in ctl.tx.values() {
                rt.set_tos(audio_tos);
            }
            log::info!(
                "network: priority markings now {} (audio DSCP {}, clock DSCP {}/{})",
                qos.as_str(),
                crate::qos::dscp(qos.tos().audio),
                crate::qos::dscp(qos.tos().ptp_event),
                crate::qos::dscp(qos.tos().ptp_general)
            );
        }
        if old.ptp != cfg.ptp || qos_changed {
            *self.clock.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(PtpSettings {
                mode: cfg.ptp_mode(),
                domain: cfg.ptp.domain,
                priority1: cfg.ptp.priority1,
                priority2: cfg.ptp.priority2,
                log_announce_interval: cfg.ptp.log_announce_interval,
                log_min_delay_req_interval: cfg.ptp.log_min_delay_req_interval,
                announce_receipt_timeout: cfg.ptp.announce_receipt_timeout,
                unicast_replies: cfg.ptp.unicast_replies,
                qos: cfg.qos_profile(),
            });
        }
        if from_api && old.interface != cfg.interface {
            log::warn!(
                "interface setting changed to {:?}; the engine restarts within a few seconds \
                 if that selects another interface (not while --interface is given)",
                cfg.interface
            );
        }
        self.discovery.set_own_node_id(&cfg.node_id);
        let rl = cfg.rec_latency_frames();
        let pl = cfg.play_latency_frames();
        ctl.prune_now = true;
        self.refresh_locked(ctl);
        // After the table with the new latency is published (SPEC 3).
        let h = self.shm.header();
        if h.rec_latency_frames() != rl {
            h.set_rec_latency_frames(rl);
        }
        if h.play_latency_frames() != pl {
            h.set_play_latency_frames(pl);
        }
        self.sap_dirty.store(true, Ordering::Release);
        Ok(())
    }

    /// The SDPs of every part of every send (local parts), with `gm` as
    /// `ts-refclk`. With `commit`, the per-part session versions are
    /// advanced when the content changed; without, the current (or next)
    /// version is used and nothing is recorded.
    fn part_sdps(&self, ctl: &mut Control, gm: ClockIdentity, commit: bool) -> Vec<LocalPart> {
        let ip = self.info.ip;
        let now_s = hostclock::realtime_ns() / 1_000_000_000;
        let dests = ctl.config.resolved_dests(ip);
        let mut out = Vec::new();
        for send in &ctl.config.sends {
            for (k, st) in send.streams.iter().enumerate() {
                let dest = dests.get(&st.id).copied().unwrap_or(Ipv4Addr::UNSPECIFIED);
                let mut sdp = sends::part_sdp(&ctl.config, send, k + 1, ip, dest, gm.0);
                let signature = sdp.raw.clone();
                let version = match ctl.sdp_versions.get_mut(&st.id) {
                    Some(v) if v.signature == signature => v.version,
                    Some(v) if commit && send.enabled => {
                        v.version = (v.version + 1).max(now_s);
                        v.signature = signature;
                        v.version
                    }
                    Some(v) => (v.version + 1).max(now_s),
                    None if commit && send.enabled => {
                        let version = now_s.max(1);
                        ctl.sdp_versions
                            .insert(st.id.clone(), SdpVersion { signature, version });
                        version
                    }
                    None => now_s.max(1),
                };
                sdp.session_version = version;
                sdp.raw = sdp.generate();
                out.push(LocalPart {
                    send_id: send.id.clone(),
                    part: (k + 1) as u32,
                    sdp,
                });
            }
        }
        out
    }

    fn gm_for_display(&self, ctl: &Control) -> ClockIdentity {
        ctl.announced_gm.gm.unwrap_or(self.info.clock_identity)
    }

    /// Current local announcements for SAP: one per part of every enabled
    /// send. Empty while announcements are held (see [`AnnouncedGm`]).
    pub fn local_announcements(&self) -> Vec<LocalAnnouncement> {
        let status = self.clock_status();
        let since_start = self.info.announce_hold_elapsed_ns(hostclock::host_ns());
        let mut ctl = self.lock();
        let ctl = &mut *ctl;
        let Some(gm) = ctl
            .announced_gm
            .update(&status, self.info.clock_identity, since_start)
        else {
            return Vec::new();
        };
        let enabled: HashMap<String, bool> = ctl
            .config
            .sends
            .iter()
            .map(|s| (s.id.clone(), s.enabled))
            .collect();
        let part_ids: HashMap<(String, u32), String> = ctl
            .config
            .sends
            .iter()
            .flat_map(|s| {
                s.streams
                    .iter()
                    .map(move |p| ((s.id.clone(), p.part), p.id.clone()))
            })
            .collect();
        self.part_sdps(ctl, gm, true)
            .into_iter()
            .filter(|p| enabled.get(&p.send_id).copied().unwrap_or(false))
            .map(|p| LocalAnnouncement {
                stream_id: part_ids[&(p.send_id.clone(), p.part)].clone(),
                sdp: p.sdp,
            })
            .collect()
    }

    /// Refreshes the sources and the receive plan if discovery changed or
    /// a refresh was requested (api thread, every 500 ms).
    pub fn refresh_if_dirty(&self) {
        let d = self.discovery.take_dirty();
        let r = self.routing_dirty.swap(false, Ordering::AcqRel);
        if d || r {
            let mut ctl = self.lock();
            self.refresh_locked(&mut ctl);
        }
    }

    /// Sources, plan, receive runtimes and table (SPEC 7.4, 7.6).
    fn refresh_locked(&self, ctl: &mut Control) {
        let ip = self.info.ip;
        let now_ms = unix_ms();
        let now = hostclock::host_ns();
        let remote: Vec<Discovered> = self
            .discovery
            .list()
            .into_iter()
            .filter(|e| !e.local)
            .collect();
        let deleted = self.discovery.take_deleted();
        let gm = self.gm_for_display(ctl);
        let local = self.part_sdps(ctl, gm, false);
        let mut cfg = ctl.config.clone();
        let mut was_present = std::mem::take(&mut ctl.was_present);
        let res = sources::reconcile(&mut cfg, &local, &remote, now_ms, &mut was_present);
        ctl.was_present = was_present;
        // Removing unrouted stored parts is remembered data only: it is
        // saved (data_dirty) but never bumps config_revision (SPEC 7.5).
        sources::apply_deletions(&mut cfg, &deleted, &remote);
        for l in &res.logs {
            log::info!("{l}");
        }
        let mut pruned = Vec::new();
        if ctl.prune_now || now.saturating_sub(ctl.last_prune_ns) >= PRUNE_NS {
            ctl.prune_now = false;
            ctl.last_prune_ns = now;
            pruned = sources::prune(&mut cfg, &ctl.was_present, now_ms);
            for r in &pruned {
                log::info!("forgot source {} (not seen for 24 h, not used)", r.name);
            }
        }
        if cfg != ctl.config {
            if res.revision || !pruned.is_empty() {
                ctl.revision += 1;
            }
            let pruned_any = !pruned.is_empty();
            for r in pruned {
                ctl.tombstones.push((r, now));
            }
            ctl.config = cfg;
            if res.revision || pruned_any {
                self.save_now(ctl);
            } else {
                ctl.data_dirty = true;
            }
        }
        let cat = sources::build(&ctl.config, &local, &remote);
        let plan = routing::plan(&ctl.config, &cat);
        let mut rx_rts = HashMap::new();
        let mut rx_errors = HashMap::new();
        let mut fresh = Vec::new();
        for sub in plan.subs.iter().filter(|s| s.error.is_none()) {
            let params = RxParams::from_sdp(&sub.sdp);
            let rt = match ctl.rx.get(&sub.id) {
                Some(rt) if rt.params == params => Arc::clone(rt),
                _ => match RxRuntime::new(params, ip) {
                    Ok(rt) => {
                        let rt = Arc::new(rt);
                        fresh.push(Arc::clone(&rt));
                        rt
                    }
                    Err(e) => {
                        let msg =
                            format!("Cannot receive {}:{}: {e}", sub.sdp.dest_ip, sub.sdp.port);
                        if ctl.rx_errors.get(&sub.id) != Some(&msg) {
                            log::error!("{}: {msg} (retried every few seconds)", sub.id);
                        }
                        rx_errors.insert(sub.id.clone(), msg);
                        continue;
                    }
                },
            };
            rt.set_origin_filter(sub.origin_filter);
            rx_rts.insert(sub.id.clone(), rt);
        }
        for rt in &fresh {
            rt.discard_backlog(4096);
        }
        ctl.samples.retain(|id, _| rx_rts.contains_key(id));
        ctl.rx = rx_rts;
        ctl.rx_errors = rx_errors;
        ctl.catalog = cat;
        ctl.plan = plan;
        self.publish_locked(ctl);
    }

    fn save_now(&self, ctl: &mut Control) {
        match config::save_atomic(&self.info.config_path, &ctl.config) {
            Ok(()) => {
                ctl.data_dirty = false;
                ctl.last_data_save_ns = hostclock::host_ns();
            }
            Err(e) => log::error!("saving config: {e}"),
        }
    }

    /// Builds and publishes the real-time table from the current state.
    fn publish_locked(&self, ctl: &mut Control) {
        let (p, r) = (self.running.outputs, self.running.inputs);
        let mut rx = Vec::new();
        let mut active = HashSet::new();
        // Multicast destinations this Mac receives itself (local routes).
        let mut received: HashSet<(Ipv4Addr, u16)> = HashSet::new();
        for sub in &ctl.plan.subs {
            let Some(rt) = ctl.rx.get(&sub.id) else {
                continue;
            };
            if rx.len() >= config::MAX_RX_STREAMS {
                break;
            }
            active.insert(sub.id.clone());
            if let Some(g) = rt.params.group {
                received.insert((g, rt.params.port));
            }
            rx.push(RxEntry {
                rt: Arc::clone(rt),
                map: ChannelMap::from_inputs(&sub.map, r),
            });
        }
        let dests = ctl.config.resolved_dests(self.info.ip);
        let mut tx = Vec::new();
        for send in ctl.config.sends.iter().filter(|s| s.enabled) {
            for (k, st) in send.streams.iter().enumerate() {
                let Some(rt) = ctl.tx.get(&st.id) else {
                    continue;
                };
                let Some(dest) = dests.get(&st.id) else {
                    continue;
                };
                // Multicast loopback only while this Mac receives this
                // stream itself, or when the user lets other apps on this
                // Mac listen; otherwise every packet would also be copied
                // into this host's receive path for nothing. (macOS delivers
                // multicast to other local processes only through loopback.)
                let mcast_loop =
                    ctl.config.allow_local_listeners || received.contains(&(*dest, st.port));
                let sock = match rt.prepare(SocketAddrV4::new(*dest, st.port), mcast_loop) {
                    Ok(sock) => sock,
                    Err(e) => {
                        let msg = format!("{}: cannot create transmit socket: {e}", st.id);
                        if ctl.stream_errors.get(&st.id) != Some(&msg) {
                            log::error!(
                                "{msg}; the stream stays off until this is fixed \
                                 (retried every few seconds)"
                            );
                        }
                        ctl.stream_errors.insert(st.id.clone(), msg);
                        continue;
                    }
                };
                // An error recorded for a part that has a runtime came from
                // an earlier prepare; this one worked.
                ctl.stream_errors.remove(&st.id);
                tx.push(TxEntry {
                    rt: Arc::clone(rt),
                    sock,
                    dest: tx_dest(*dest, st.port),
                    channels: sends::part_places(send, k + 1).len(),
                    slots: sends::part_slots(send, k + 1),
                });
            }
        }
        let feeds = routing::feeds(&ctl.plan, &active);
        let released: Vec<u16> = ctl
            .feeds
            .iter()
            .filter(|(i, f)| feeds.get(i) != Some(f) && **i >= 1 && **i <= r)
            .map(|(i, _)| (*i - 1) as u16)
            .collect();
        ctl.feeds = feeds;
        ctl.generation += 1;
        let table = StreamTable {
            generation: ctl.generation,
            tx,
            rx,
            rx_latency_samples: ctl.config.rec_latency_frames() as u64,
            channels_play: p as usize,
            channels_rec: r as usize,
            released_inputs: released.into_boxed_slice(),
        };
        self.table.publish(table, hostclock::host_ns());
    }

    /// Periodic housekeeping (api thread, every 500 ms): counter samples
    /// for route states, throttled saves of remembered data, hourly
    /// pruning, tombstone expiry.
    pub fn tick(&self) {
        let now = hostclock::host_ns();
        let mut ctl = self.lock();
        let ctl = &mut *ctl;
        for (id, rt) in &ctl.rx {
            let s = rt.counters.snapshot();
            let q = ctl.samples.entry(id.clone()).or_default();
            q.push_back(Sample {
                packets: s.packets,
                late: s.late,
                early: s.early,
                written: s.written,
                foreign: s.foreign,
            });
            while q.len() > SAMPLES {
                q.pop_front();
            }
        }
        if ctl.data_dirty && now.saturating_sub(ctl.last_data_save_ns) >= DATA_SAVE_NS {
            self.save_now(ctl);
        }
        if now.saturating_sub(ctl.last_prune_ns) >= PRUNE_NS {
            self.routing_dirty.store(true, Ordering::Release);
        }
        ctl.tombstones
            .retain(|(_, t)| now.saturating_sub(*t) < TOMBSTONE_NS);
    }

    /// Frees retired stream tables (call from a normal thread).
    pub fn reclaim(&self) {
        self.table.reclaim(hostclock::host_ns());
    }

    /// `IP_TOS` as set on each running send part's socket (getsockopt), by
    /// part id, for `GET /api/v1/network`: the sockets' setting, not proof
    /// of what reaches the wire. Control plane only.
    pub fn audio_socket_tos(&self) -> Vec<(String, Option<u8>)> {
        let ctl = self.lock();
        let mut v: Vec<(String, Option<u8>)> = ctl
            .tx
            .iter()
            .map(|(id, rt)| (id.clone(), rt.socket_tos()))
            .collect();
        drop(ctl);
        v.sort_by(|a, b| crate::natsort::cmp(&a.0, &b.0));
        v
    }

    /// What the netguard thread needs every second (SPEC 7.9), taken
    /// under one short lock without copying the configuration: the network
    /// settings, whether EtherAudio sends multicast audio, and the groups it
    /// joined (receive groups, PTP, SAP).
    pub fn netguard_inputs(&self) -> NetGuardInputs {
        let ptp = self
            .clock
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ptp_enabled;
        let ctl = self.lock();
        let reference = self.reference_clock(ctl.config.ptp.domain);
        let multicast_tx = ctl.config.sends.iter().filter(|s| s.enabled).any(|s| {
            s.streams.iter().any(|p| {
                // An empty dest is an automatic (multicast) address not
                // saved yet.
                ctl.tx.contains_key(&p.id)
                    && p.dest
                        .parse::<Ipv4Addr>()
                        .map_or(true, |d| d.is_multicast())
            })
        });
        let mut groups: Vec<Ipv4Addr> = ctl
            .rx
            .values()
            .filter_map(|rt| rt.params.group)
            .filter(|g| g.is_multicast())
            .collect();
        let multicast_rx = !groups.is_empty();
        if ptp {
            groups.push(ea_core::ptp::PTP_PRIMARY_MULTICAST);
        }
        if self.sap_open.load(Ordering::Relaxed) {
            groups.push(ea_core::sap::SAP_GROUP);
        }
        groups.sort();
        groups.dedup();
        // The receive subscriptions, for the network check's stop tracker.
        let rx = ctl
            .plan
            .subs
            .iter()
            .filter_map(|sub| {
                let rt = ctl.rx.get(&sub.id)?;
                let manual = ctl.catalog.get(&sub.key).is_some_and(|s| s.manual);
                Some(RxSample {
                    id: sub.id.clone(),
                    name: crate::config::name_from_sdp(&sub.sdp.name),
                    group: rt.params.group.filter(|g| g.is_multicast()),
                    // Announced now, or added by SDP (never announced).
                    announced: !sub.stale || manual,
                    manual,
                    created_ns: rt.created_host_ns,
                    last_rx_ns: rt.counters.last_rx_host_ns.load(Ordering::Relaxed),
                })
            })
            .collect();
        // Routed sources on another clock leader (SPEC 7.4).
        let mut other_clock_sources: Vec<String> = Vec::new();
        for r in &ctl.config.routes {
            let Some(src) = ctl.catalog.get(&r.source) else {
                continue;
            };
            let name = src.display_name().to_owned();
            if src.present
                && sources::clock_of(src, reference) == "different"
                && !other_clock_sources.contains(&name)
            {
                other_clock_sources.push(name);
            }
        }
        NetGuardInputs {
            settings: ctl.config.network.clone(),
            querier_mode: ctl.config.querier_mode(),
            multicast_active: multicast_tx || multicast_rx,
            multicast_rx,
            groups,
            rx,
            other_clock_sources,
        }
    }

    /// True if `ip` is another EtherAudio Mac (it announces streams with
    /// EtherAudio metadata, SPEC 5.1).
    pub fn is_etheraudio_peer(&self, ip: Ipv4Addr) -> bool {
        self.discovery.list().iter().any(|d| {
            !d.local && d.stream.ea.is_some() && (d.sap_origin == ip || d.stream.origin_ip == ip)
        })
    }

    /// A copy of the clock status.
    pub fn clock_status(&self) -> ClockStatus {
        self.clock
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The reference clock for source comparison (SPEC 7.4).
    pub fn reference_clock(&self, domain: u8) -> Option<([u8; 8], u8)> {
        let c = self.clock_status();
        if !c.ptp_enabled {
            return None;
        }
        match c.role {
            PtpRole::Follower if c.locked => Some((c.gm_identity.0, domain)),
            PtpRole::Leader => Some((self.info.clock_identity.0, domain)),
            _ => None,
        }
    }

    /// Everything the views need, consistent at one instant.
    pub fn snapshot(&self) -> Snapshot {
        let now = hostclock::host_ns();
        let remote: Vec<Discovered> = self
            .discovery
            .list()
            .into_iter()
            .filter(|e| !e.local)
            .collect();
        let mut ctl = self.lock();
        let ctl = &mut *ctl;
        let reference = self.reference_clock(ctl.config.ptp.domain);
        let clocks: HashMap<String, &'static str> = ctl
            .catalog
            .sources
            .iter()
            .map(|s| (s.key.clone(), sources::clock_of(s, reference)))
            .collect();
        let mut statuses: HashMap<String, SubStatus> = HashMap::new();
        let mut rx_stats = HashMap::new();
        for sub in &ctl.plan.subs {
            let mut st = SubStatus {
                socket_error: ctl.rx_errors.get(&sub.id).cloned(),
                ..SubStatus::default()
            };
            if let Some(rt) = ctl.rx.get(&sub.id) {
                let s = rt.counters.snapshot();
                st.created_host_ns = rt.created_host_ns;
                st.last_rx_host_ns = s.last_rx_host_ns;
                st.last_written_host_ns = s.last_written_host_ns;
                if let Some(q) = ctl.samples.get(&sub.id) {
                    if let (Some(a), Some(b)) = (q.front(), q.back()) {
                        st.window = Some((*a, *b));
                    }
                }
                rx_stats.insert(sub.id.clone(), s);
            }
            statuses.insert(sub.id.clone(), st);
        }
        let mut states = BTreeMap::new();
        for r in &ctl.config.routes {
            let placement = ctl.plan.routes.get(&r.input);
            let st = match placement {
                Some(Placement::Sub(i)) => statuses.get(&ctl.plan.subs[*i].id),
                _ => None,
            };
            let src = ctl.catalog.get(&r.source);
            let clock = clocks.get(&r.source).copied().unwrap_or("unknown");
            states.insert(
                r.input,
                routing::route_state(
                    placement,
                    &ctl.plan,
                    st,
                    src,
                    clock,
                    ctl.config.rx_latency_ms,
                    now,
                ),
            );
        }
        let gm = self.gm_for_display(ctl);
        let local = self.part_sdps(ctl, gm, false);
        let mut sdps = HashMap::new();
        for p in &local {
            if let Some(send) = ctl.config.sends.iter().find(|s| s.id == p.send_id) {
                if let Some(st) = send.streams.get(p.part as usize - 1) {
                    sdps.insert(st.id.clone(), p.sdp.raw.clone());
                }
            }
        }
        let dests = ctl.config.resolved_dests(self.info.ip);
        let mut tx_stats = HashMap::new();
        let mut tx_warnings = HashMap::new();
        for send in &ctl.config.sends {
            for st in &send.streams {
                if let Some(rt) = ctl.tx.get(&st.id) {
                    tx_stats.insert(st.id.clone(), rt.counters.snapshot());
                }
                if send.enabled {
                    if let Some(d) = dests.get(&st.id) {
                        let own = (
                            "-".to_owned(),
                            ea_core::sdp::session_id_for(&st.id).to_string(),
                            self.info.ip,
                        );
                        if let Some(w) = tx_dest_conflict(*d, st.port, &own, &remote) {
                            tx_warnings.insert(st.id.clone(), w);
                        }
                    }
                }
            }
        }
        let restart_pending = self.restart_requested() || ctl.config.channels != self.running;
        Snapshot {
            config: ctl.config.clone(),
            catalog: ctl.catalog.clone(),
            plan: ctl.plan.clone(),
            states,
            clocks,
            config_revision: self.revision_string(ctl),
            running: self.running,
            restart_pending,
            tx_stats,
            tx_errors: ctl.stream_errors.clone(),
            tx_warnings,
            sdps,
            dests,
            rx_stats,
            rx_errors: ctl.rx_errors.clone(),
            now_host_ns: now,
        }
    }

    /// `/api/v1/meters`.
    pub fn meters_json(&self) -> Value {
        serde_json::json!({
            "play": Meters::load(&self.meters.play),
            "rec": Meters::load(&self.meters.rec),
        })
    }
}

/// True if send part `id` is new in `new` or differs from `old` (or its
/// send's enabled flag changed).
fn part_changed(old: &Config, new: &Config, id: &str) -> bool {
    let find = |c: &Config| {
        c.sends.iter().find_map(|s| {
            s.streams
                .iter()
                .find(|p| p.id == id)
                .map(|p| (p.clone(), s.enabled))
        })
    };
    find(old) != find(new)
}

/// The status warning for a send stream sending to `dest:port` (SPEC 7.1):
/// another sender (a remote SAP entry that is not this stream's own
/// session `own`) announces the same destination and port.
pub fn tx_dest_conflict(
    dest: Ipv4Addr,
    port: u16,
    own: &crate::sap::SessionKey,
    remote: &[Discovered],
) -> Option<String> {
    let e = remote.iter().find(|e| {
        !e.local
            && e.stream.dest_ip == dest
            && e.stream.port == port
            && e.stream.session_identity() != *own
    })?;
    Some(format!(
        "{} also sends {:?} to {dest}:{port}; receivers may get both streams: set another address",
        e.stream.origin_ip,
        config::name_from_sdp(&e.stream.name)
    ))
}

/// For a change that ends the fallback exception of SPEC 7.1: a send
/// stream of `old` whose `dest` was empty runs on the address resolved in
/// memory; that address is copied into the stream with the same id in
/// `new` if its `dest` is still empty, unless another stream of `new`
/// already uses it. Returns whether anything was filled in.
fn keep_in_memory_dests(old: &Config, new: &mut Config, ip: Ipv4Addr) -> bool {
    let resolved = old.resolved_dests(ip);
    let empty_in_old: HashSet<&str> = old
        .sends
        .iter()
        .flat_map(|s| &s.streams)
        .filter(|s| s.dest.trim().is_empty())
        .map(|s| s.id.as_str())
        .collect();
    let mut taken: HashSet<Ipv4Addr> = new
        .sends
        .iter()
        .flat_map(|s| &s.streams)
        .filter_map(|s| config::parse_dest(&s.dest).ok())
        .collect();
    let mut filled = false;
    for st in new
        .sends
        .iter_mut()
        .flat_map(|s| s.streams.iter_mut())
        .filter(|s| s.dest.trim().is_empty())
    {
        if !empty_in_old.contains(st.id.as_str()) {
            continue;
        }
        if let Some(&d) = resolved.get(&st.id) {
            if taken.insert(d) {
                st.dest = d.to_string();
                filled = true;
            }
        }
    }
    filled
}

/// Checks for fields only the API path enforces: a changed `interface`
/// must exist with an IPv4 address, and `api.bind` may only be changed
/// back to the default.
fn check_api_only_fields(netifs: &NetifCache, old: &Config, new: &Config) -> Result<(), ApiError> {
    if new.interface != old.interface && !new.interface.is_empty() {
        let list = netifs
            .get()
            .map_err(|e| ApiError::internal(format!("listing network interfaces: {e}")))?;
        crate::netif::select(&list, &new.interface).map_err(ApiError::bad_request)?;
    }
    if new.api.bind != old.api.bind && new.api.bind != config::DEFAULT_API_BIND {
        return Err(ApiError::bad_request(format!(
            "api.bind can only be {}",
            config::DEFAULT_API_BIND
        )));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn status(role: PtpRole, ptp_enabled: bool, gm: u8) -> ClockStatus {
        let mut s = ClockStatus::initial(
            ea_core::ptp::PtpMode::Auto,
            ClockIdentity([gm; 8]),
            (!ptp_enabled).then(|| "test.".to_owned()),
        );
        s.role = role;
        s.locked = role == PtpRole::Follower;
        s
    }

    #[test]
    fn announced_gm_holds_and_follows() {
        let own = ClockIdentity([1; 8]);
        let mut a = AnnouncedGm::default();
        assert_eq!(a.update(&status(PtpRole::Listening, true, 1), own, 0), None);
        let gm = ClockIdentity([9; 8]);
        assert_eq!(
            a.update(&status(PtpRole::Follower, true, 9), own, 2),
            Some(gm)
        );
        assert_eq!(
            a.update(
                &status(PtpRole::Listening, true, 1),
                own,
                SAP_GM_GRACE_NS * 9
            ),
            Some(gm)
        );
        assert_eq!(
            a.update(&status(PtpRole::Leader, true, 1), own, 3),
            Some(own)
        );
        let mut b = AnnouncedGm::default();
        assert_eq!(
            b.update(&status(PtpRole::Listening, false, 1), own, 0),
            Some(own)
        );
        let mut c = AnnouncedGm::default();
        assert_eq!(
            c.update(&status(PtpRole::Listening, true, 1), own, SAP_GM_GRACE_NS),
            Some(own)
        );
    }

    #[test]
    fn dbfs_conversion() {
        assert_eq!(peak_to_dbfs(0.0), -120.0);
        assert_eq!(peak_to_dbfs(f32::NAN), -120.0);
        assert!((peak_to_dbfs(1.0)).abs() < 1e-6);
        assert!((peak_to_dbfs(0.5) + 6.0206).abs() < 1e-3);
    }

    pub fn info_on(name: &str, ip: [u8; 4], loopback: bool, auto: bool, lo_fb: bool) -> EngineInfo {
        EngineInfo {
            hostname: "h".into(),
            iface: NetInterface {
                name: name.into(),
                ipv4: Some(Ipv4Addr::from(ip)),
                mac: None,
                up: true,
                running: true,
                loopback,
                multicast: true,
                wireless: false,
            },
            ip: Ipv4Addr::from(ip),
            config_path: PathBuf::from("/nonexistent/config.json"),
            clock_identity: ClockIdentity([1; 8]),
            started_host_ns: 0,
            ptp_started_host_ns: 0,
            auto_selected: auto,
            loopback_fallback: lo_fb,
            interface_override: None,
            exit_on_restart: false,
        }
    }

    #[test]
    fn persist_auto_dests_follows_the_setting() {
        let cfg = |i: &str| Config {
            interface: i.into(),
            ..Config::default()
        };
        let fb = info_on("en0", [10, 0, 0, 50], false, true, false);
        assert!(!fb.persist_auto_dests(&cfg("en7")));
        assert!(fb.persist_auto_dests(&cfg("en0")));
        assert!(fb.persist_auto_dests(&cfg("")));
        let lo = info_on("lo0", [127, 0, 0, 1], true, true, true);
        for i in ["", "lo0", "en7"] {
            assert!(!lo.persist_auto_dests(&cfg(i)), "{i:?}");
        }
        let mut ov = info_on("en0", [10, 0, 0, 50], false, true, false);
        ov.interface_override = Some("en7".into());
        assert!(!ov.persist_auto_dests(&cfg("en0")));
    }

    /// An engine on the real loopback interface `lo` (Linux), presented as
    /// a non-loopback interface so the fallback rules apply as for en0.
    #[cfg(target_os = "linux")]
    pub fn lo_engine(tag: &str, auto: bool, p: u32, r: u32) -> (Engine, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ea-eng-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let mut info = info_on("lo", [127, 0, 0, 1], false, auto, false);
        info.config_path = path.clone();
        let shm = EngineShm::create(
            Some(&format!("/ea-ut-{tag}-{}", std::process::id())),
            p,
            r,
            240,
            240,
        )
        .unwrap();
        let clock = Arc::new(ClockShared::new(status(PtpRole::Listening, false, 1)));
        (Engine::new(info, shm, clock), dir)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pinning_the_fallback_interface_saves_auto_dests() {
        let (e, dir) = lo_engine("pin", true, 64, 64);
        let path = e.info.config_path.clone();
        let mut start = Config::initial("h");
        start.interface = "no-such-if0".into();
        e.apply_initial(start).unwrap();
        let o = MutOpts::default();
        e.mutate(&o, |c, _| {
            sends::create(c, "B", &[9, 10], 8, 5004, true, 1).map_err(ApiError::bad_request)
        })
        .unwrap();
        let saved = config::load_or_create(&path, "h").unwrap().0;
        assert!(saved
            .sends
            .iter()
            .flat_map(|s| &s.streams)
            .all(|s| s.dest.is_empty()));
        e.mutate(&o, |c, _| {
            c.interface = "lo".into();
            Ok(())
        })
        .unwrap();
        let saved = config::load_or_create(&path, "h").unwrap().0;
        let d: Vec<_> = saved
            .sends
            .iter()
            .map(|s| s.streams[0].dest.clone())
            .collect();
        assert_eq!(d, ["239.69.1.1", "239.69.1.2"]);
        e.mutate(&o, |c, _| {
            sends::delete(c, "send-1", 5).map_err(ApiError::bad_request)?;
            Ok(())
        })
        .unwrap();
        assert_eq!(e.config().sends[0].streams[0].dest, "239.69.1.2");
        e.shm.unlink();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn revision_lock_and_restart() {
        let (e, dir) = lo_engine("rev", false, 64, 64);
        e.apply_initial(Config::initial("h")).unwrap();
        let r0 = e.config_revision();
        assert!(r0.ends_with("-0"));
        assert!(r0.starts_with(&format!("{:016x}", e.shm.engine_instance())));
        let o = MutOpts {
            if_revision: Some(r0.clone()),
            lockable: true,
        };
        let (_, a) = e
            .mutate(&o, |c, _| {
                c.channel_names.inputs.insert("1".into(), "Pulpit".into());
                Ok(())
            })
            .unwrap();
        assert!(a.config_revision.ends_with("-1"));
        let err = e.mutate(&o, |_, _| Ok(())).unwrap_err();
        assert_eq!(err.status, 409);
        assert_eq!(err.extra["config_revision"], a.config_revision.as_str());
        e.mutate(&MutOpts::default(), |c, _| {
            c.routing_locked = true;
            Ok(())
        })
        .unwrap();
        let l = MutOpts {
            if_revision: None,
            lockable: true,
        };
        assert_eq!(e.mutate(&l, |_, _| Ok(())).unwrap_err().status, 423);
        // A channel count change schedules the restart (no signal in tests).
        assert!(!e.restart_requested());
        e.mutate(&MutOpts::default(), |c, _| {
            c.channels.inputs = 32;
            Ok(())
        })
        .unwrap();
        assert!(e.restart_requested());
        assert!(e.snapshot().restart_pending);
        assert!(e
            .take_restart_reason()
            .unwrap()
            .contains("restarts with 64 outputs and 32 inputs"));
        e.shm.unlink();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// SPEC 7.6: a route change on a subscribed stream reuses the same
    /// runtime (no new socket, counters keep counting); released inputs
    /// are listed in the new table.
    #[cfg(target_os = "linux")]
    #[test]
    fn route_changes_reuse_the_runtime() {
        let (e, dir) = lo_engine("reuse", false, 16, 16);
        let mut c = Config::initial("h");
        c.channels = Channels {
            outputs: 16,
            inputs: 16,
        };
        e.apply_initial(c).unwrap();
        let key = e.config().local_key("send-1");
        let set = |input: u32, ch: u32| {
            let key = key.clone();
            e.mutate(&MutOpts::default(), move |c, ctx| {
                routing::apply_ops(
                    c,
                    &[routing::Op::Set {
                        input,
                        source: key,
                        channel: ch,
                    }],
                    &ctx.resolver(),
                )
                .map_err(ApiError::bad_request)?;
                Ok(())
            })
            .unwrap()
        };
        set(1, 1);
        let id = format!("{key}#1");
        let rt1 = Arc::clone(&e.lock().rx[&id]);
        let (_, a) = set(2, 3);
        assert_eq!(a.before.len(), 1);
        let rt2 = Arc::clone(&e.lock().rx[&id]);
        assert!(Arc::ptr_eq(&rt1, &rt2), "same runtime");
        // Moving input 1 to another channel releases it.
        set(1, 2);
        {
            let ctl = e.lock();
            assert_eq!(ctl.feeds[&1], (id.clone(), 2));
        }
        let mut reader = e.table.reader(READER_RX).unwrap();
        assert_eq!(&*reader.read().released_inputs, &[0u16]);
        drop(reader);
        e.shm.unlink();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The tx sockets of the published table: (part dest, connected peer).
    #[cfg(target_os = "linux")]
    fn table_tx(e: &Engine) -> Vec<(SocketAddrV4, Option<SocketAddrV4>)> {
        let mut reader = e.table.reader(READER_TX).unwrap();
        let out = reader
            .read()
            .tx
            .iter()
            .map(|t| (t.dest.as_socket_ipv4().unwrap(), t.sock.connected))
            .collect();
        drop(reader);
        out
    }

    /// Owner's 32x32 notes: every tx socket is connected to its
    /// destination; IP_MULTICAST_LOOP is on only while a local route
    /// receives this Mac's own send, and follows route changes; a changed
    /// destination re-connects (new socket, same SSRC and counters).
    #[cfg(target_os = "linux")]
    #[test]
    fn tx_sockets_follow_routes_and_destinations() {
        let (e, dir) = lo_engine("txsock", false, 16, 16);
        let mut c = Config::initial("h");
        c.channels = Channels {
            outputs: 16,
            inputs: 16,
        };
        e.apply_initial(c).unwrap();
        let part = "send-1.1";
        let rt = Arc::clone(&e.lock().tx[part]);
        let tx = table_tx(&e);
        assert_eq!(tx.len(), 1);
        let (d0, peer0) = tx[0];
        assert!(d0.ip().is_multicast());
        assert_eq!(peer0, Some(d0), "connected to its destination");
        assert!(!rt.multicast_loop(), "nobody on this Mac receives it");

        let key = e.config().local_key("send-1");
        let route = |op: routing::Op| {
            e.mutate(&MutOpts::default(), move |c, ctx| {
                routing::apply_ops(c, &[op], &ctx.resolver()).map_err(ApiError::bad_request)?;
                Ok(())
            })
            .unwrap();
        };
        route(routing::Op::Set {
            input: 3,
            source: key.clone(),
            channel: 1,
        });
        assert!(rt.multicast_loop(), "local route: loopback on");
        route(routing::Op::Clear {
            input: 3,
            count: None,
        });
        assert!(!rt.multicast_loop(), "route gone: loopback off");

        // A new destination: a new connected socket, same runtime.
        e.mutate(&MutOpts::default(), |c, _| {
            c.sends[0].streams[0].dest = "239.69.33.4".into();
            Ok(())
        })
        .unwrap();
        let d1 = SocketAddrV4::new(Ipv4Addr::new(239, 69, 33, 4), d0.port());
        assert_eq!(table_tx(&e), vec![(d1, Some(d1))]);
        assert!(
            Arc::ptr_eq(&rt, &e.lock().tx[part]),
            "SSRC and counters kept"
        );
        // And a local route to the new destination turns loopback on.
        route(routing::Op::Set {
            input: 1,
            source: key,
            channel: 2,
        });
        assert!(rt.multicast_loop());
        e.shm.unlink();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Status polls read the netwatch thread's cached interface list: no
    /// enumeration (SystemConfiguration on macOS) per request.
    #[cfg(target_os = "linux")]
    #[test]
    fn status_reads_the_cached_interface_list() {
        use std::sync::atomic::AtomicUsize;
        static FULL: AtomicUsize = AtomicUsize::new(0);
        static QUICK: AtomicUsize = AtomicUsize::new(0);
        fn full() -> std::io::Result<Vec<NetInterface>> {
            FULL.fetch_add(1, Ordering::SeqCst);
            crate::netif::list()
        }
        fn quick() -> std::io::Result<Vec<NetInterface>> {
            QUICK.fetch_add(1, Ordering::SeqCst);
            crate::netif::list_quick()
        }
        let (mut e, dir) = lo_engine("netifcache", false, 8, 8);
        e.netifs = NetifCache::with_listers(full, quick);
        e.apply_initial(Config::initial("h")).unwrap();
        for _ in 0..50 {
            let st = crate::views::status_json(&e, &e.snapshot());
            assert_eq!(st["interface"], "lo");
        }
        assert_eq!(FULL.load(Ordering::SeqCst), 1);
        assert_eq!(QUICK.load(Ordering::SeqCst), 0);
        e.shm.unlink();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn latency_change_updates_the_header_and_table() {
        let (e, dir) = lo_engine("lat", false, 8, 4);
        e.apply_initial(Config::initial("h")).unwrap();
        let g0 = e.lock().generation;
        e.mutate(&MutOpts::default(), |c, _| {
            c.rx_latency_ms = 10.0;
            c.playout_latency_ms = 2.5;
            Ok(())
        })
        .unwrap();
        let h = e.shm.header();
        assert_eq!(h.rec_latency_frames(), 480);
        assert_eq!(h.play_latency_frames(), 120);
        assert!(e.lock().generation > g0);
        e.shm.unlink();
        let _ = std::fs::remove_dir_all(dir);
    }
}
