// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The engine control plane: owns the configuration, the stream runtimes
//! and the RCU stream table, and builds API responses (SPEC 7).
//!
//! Configuration changes follow one path ([`Engine::apply_config`]):
//! fill in automatic destinations → validate → create any new sockets →
//! save the file atomically → publish the new immutable stream table to the
//! real-time threads → commit. A validation error, a socket error for a
//! stream the request added or changed, or a save error leaves the running
//! state and the file unchanged.
//!
//! The configuration held here is always the user's configuration. A stream
//! whose socket cannot be created (for example a port held by another
//! program) is left out of the real-time table and reported with an
//! `error` in the status; the other streams keep running, and failed
//! streams are retried periodically ([`Engine::retry_failed_streams`]).

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use ea_core::hostclock;
use ea_core::ptp::{ClockIdentity, PtpRole};
use ea_core::sdp::{session_id_for, SdpStream};
use ea_core::shm::{DRIVER_STATE_IO_RUNNING, EA_MAX_CHANNELS, EA_SAMPLE_RATE, ENGINE_STALE_NS};
use serde_json::{json, Value};

use crate::clock::{ClockShared, ClockStatus, PtpSettings};
use crate::config::{self, Config, RxStreamConfig};
use crate::engine_shm::EngineShm;
use crate::netif::NetInterface;
use crate::rcu::Rcu;
use crate::sap::{Discovery, LocalAnnouncement};
use crate::streams::{tx_dest, RxEntry, RxParams, RxRuntime, StreamTable, TxEntry, TxRuntime};

/// An error with an HTTP status, returned by control operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, message: impl Into<String>) -> ApiError {
        ApiError {
            status,
            message: message.into(),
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
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status, self.message)
    }
}

/// While PTP is enabled and no master has been followed or led yet, SAP
/// announcements are held this long after start (the auto-mode listen
/// period plus 1 s), so the first SDP does not name our own clock as
/// `ts-refclk` while we send no PTP.
pub const SAP_GM_GRACE_NS: u64 = ea_core::ptp::port::AUTO_MIN_LISTEN_NS + 1_000_000_000;

/// The grandmaster identity announced as `ts-refclk` in our SDPs (SPEC 5).
/// It follows the PTP role: the followed grandmaster, or our own identity
/// while leading. While listening (no master) the last known value is
/// kept (holdover), so a master hiccup does not change every SDP twice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnnouncedGm {
    gm: Option<ClockIdentity>,
}

impl AnnouncedGm {
    /// Updates from the clock status and returns the identity to announce,
    /// or None while announcements should be held (PTP enabled, nothing
    /// followed or led yet, and less than [`SAP_GM_GRACE_NS`] since start).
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

/// A receive stream is shown as "receiving" if a packet arrived this
/// recently.
const RECEIVING_WINDOW_NS: u64 = 1_000_000_000;
/// Meter floor in dBFS.
pub const METER_FLOOR_DB: f32 = -120.0;

/// Peak meters in dBFS, written by the heartbeat thread, read by the API.
pub struct Meters {
    pub play: Vec<AtomicU32>,
    pub rec: Vec<AtomicU32>,
}

impl Meters {
    fn new() -> Meters {
        let mk = || {
            (0..EA_MAX_CHANNELS)
                .map(|_| AtomicU32::new(METER_FLOOR_DB.to_bits()))
                .collect()
        };
        Meters {
            play: mk(),
            rec: mk(),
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

/// SDP session version bookkeeping for one transmit stream.
struct SdpVersion {
    /// SDP generated with version 0 (the "signature" of the content).
    signature: String,
    version: u64,
}

/// Mutable control state, guarded by one mutex.
struct Control {
    /// The user's configuration (never altered to work around failures).
    config: Config,
    tx: HashMap<String, Arc<TxRuntime>>,
    rx: HashMap<String, Arc<RxRuntime>>,
    /// Streams whose socket could not be created: id → error.
    stream_errors: HashMap<String, String>,
    sdp_versions: HashMap<String, SdpVersion>,
    announced_gm: AnnouncedGm,
}

/// Static facts fixed at engine start.
pub struct EngineInfo {
    pub hostname: String,
    pub iface: NetInterface,
    pub ip: Ipv4Addr,
    pub config_path: PathBuf,
    pub clock_identity: ClockIdentity,
    pub started_host_ns: u64,
    /// Whether automatic multicast destinations are resolved and saved
    /// (SPEC 7). False while running on a loopback interface that was only
    /// chosen as a fallback: its octet would be saved for good.
    pub persist_auto_dests: bool,
    /// A problem with the network interface selection, shown in the status
    /// (e.g. the configured interface is missing and auto selection was
    /// used instead).
    pub interface_warning: Option<String>,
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
    pub meters: Meters,
    control: Mutex<Control>,
}

/// RCU reader slots.
pub const READER_TX: usize = 0;
/// RCU reader slots.
pub const READER_RX: usize = 1;

impl Engine {
    /// Creates the engine with no streams; then call
    /// [`Engine::apply_initial`].
    pub fn new(info: EngineInfo, shm: EngineShm, clock: Arc<ClockShared>) -> Engine {
        Engine {
            info,
            shm,
            shutdown: AtomicBool::new(false),
            table: Rcu::new(StreamTable::default(), 2, crate::rcu::DEFAULT_GRACE_NS),
            clock,
            discovery: Discovery::default(),
            sap_dirty: AtomicBool::new(true),
            meters: Meters::new(),
            control: Mutex::new(Control {
                config: Config::default(),
                tx: HashMap::new(),
                rx: HashMap::new(),
                stream_errors: HashMap::new(),
                sdp_versions: HashMap::new(),
                announced_gm: AnnouncedGm::default(),
            }),
        }
    }

    /// Applies the configuration loaded at start-up. It is saved only if
    /// automatic destinations were filled in. Streams whose sockets fail
    /// are reported in the status, not fatal.
    pub fn apply_initial(&self, config: Config) -> Result<(), ApiError> {
        let mut ctl = self.lock();
        self.apply_locked(&mut ctl, config, false)
    }

    /// Retries streams whose sockets could not be created (call
    /// periodically from a normal thread).
    pub fn retry_failed_streams(&self) {
        let mut ctl = self.lock();
        if ctl.stream_errors.is_empty() {
            return;
        }
        let cfg = ctl.config.clone();
        if let Err(e) = self.apply_locked(&mut ctl, cfg, false) {
            log::warn!("retrying failed streams: {}", e.message);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The current configuration.
    pub fn config(&self) -> Config {
        self.lock().config.clone()
    }

    /// Validates, applies and saves a complete new configuration.
    pub fn apply_config(&self, new: Config) -> Result<Config, ApiError> {
        let mut ctl = self.lock();
        self.apply_locked(&mut ctl, new, true)?;
        Ok(ctl.config.clone())
    }

    /// Runs `f` on a copy of the configuration and applies the result
    /// atomically with respect to other changes.
    pub fn mutate_config<R>(
        &self,
        f: impl FnOnce(&mut Config) -> Result<R, ApiError>,
    ) -> Result<R, ApiError> {
        let mut ctl = self.lock();
        let mut cfg = ctl.config.clone();
        let r = f(&mut cfg)?;
        self.apply_locked(&mut ctl, cfg, true)?;
        Ok(r)
    }

    /// Applies `new`. `from_api` marks a change requested through the API:
    /// it is always saved, its extra checks apply ([`Config::validate_changes`],
    /// interface and api.bind), and a socket error for a stream it added or
    /// changed fails the request. Otherwise (start-up, retries) socket
    /// errors are only recorded.
    fn apply_locked(
        &self,
        ctl: &mut Control,
        mut new: Config,
        from_api: bool,
    ) -> Result<(), ApiError> {
        let ip = self.info.ip;
        let mut filled = false;
        if self.info.persist_auto_dests {
            filled = new
                .assign_auto_dests(ip)
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
        }
        new.validate()
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        if from_api {
            new.validate_changes(&ctl.config)
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
            check_api_only_fields(&ctl.config, &new)?;
        }

        // Runtimes: reuse by id where possible, create sockets otherwise.
        let mut errors: HashMap<String, String> = HashMap::new();
        let mut tx_rts = HashMap::new();
        for s in &new.tx_streams {
            let was_enabled = ctl
                .config
                .tx_streams
                .iter()
                .any(|o| o.id == s.id && o.enabled);
            match ctl.tx.get(&s.id) {
                Some(rt) => {
                    if s.enabled && !was_enabled {
                        // Re-enabled: the tx thread has not serviced it
                        // meanwhile, so restart its packet clock instead of
                        // counting the pause as skipped packets.
                        rt.next_sample.store(0, Ordering::Relaxed);
                    }
                    tx_rts.insert(s.id.clone(), Arc::clone(rt));
                }
                None => match TxRuntime::new(ip) {
                    Ok(rt) => {
                        tx_rts.insert(s.id.clone(), Arc::new(rt));
                    }
                    Err(e) => {
                        errors.insert(
                            s.id.clone(),
                            format!("{}: cannot create transmit socket: {e}", s.id),
                        );
                    }
                },
            }
        }
        let mut rx_rts = HashMap::new();
        for s in new.rx_streams.iter().filter(|s| s.enabled) {
            let sdp = config::parse_rx_sdp(&s.sdp)
                .map_err(|e| ApiError::bad_request(format!("{}: {e}", s.id)))?;
            let params = RxParams::from_sdp(&sdp);
            match ctl.rx.get(&s.id) {
                Some(rt) if rt.params == params => {
                    rx_rts.insert(s.id.clone(), Arc::clone(rt));
                }
                _ => match RxRuntime::new(params, ip) {
                    Ok(rt) => {
                        rx_rts.insert(s.id.clone(), Arc::new(rt));
                    }
                    Err(e) => {
                        errors.insert(
                            s.id.clone(),
                            format!(
                                "{}: cannot receive on {}:{}: {e}",
                                s.id, sdp.dest_ip, sdp.port
                            ),
                        );
                    }
                },
            }
        }
        if from_api {
            // The request fails only for a stream it added or changed; a
            // stream that was already failing (and is unchanged) does not
            // block unrelated edits.
            let mut ids: Vec<&String> = errors.keys().collect();
            ids.sort();
            for id in ids {
                if stream_changed(&ctl.config, &new, id) {
                    return Err(ApiError::internal(errors[id].clone()));
                }
            }
        }

        if from_api || filled {
            config::save_atomic(&self.info.config_path, &new)
                .map_err(|e| ApiError::internal(format!("saving config: {e}")))?;
        }

        // Publish the new real-time table (failed streams are left out).
        let mut table = StreamTable {
            tx: Vec::new(),
            rx: Vec::new(),
            rx_latency_samples: new.rx_latency_samples(),
        };
        let dests = new.resolved_tx_dests(ip);
        for (s, dest) in new.tx_streams.iter().zip(&dests) {
            let Some(rt) = tx_rts.get(&s.id).filter(|_| s.enabled) else {
                continue;
            };
            table.tx.push(TxEntry {
                rt: Arc::clone(rt),
                dest: tx_dest(*dest, s.port),
                first_ch: s.first_channel as usize - 1,
                channels: s.channels as usize,
            });
        }
        for s in new.rx_streams.iter().filter(|s| s.enabled) {
            let Some(rt) = rx_rts.get(&s.id) else {
                continue;
            };
            table.rx.push(RxEntry {
                rt: Arc::clone(rt),
                first_ch: s.first_channel as usize - 1,
            });
        }
        self.table.publish(table, hostclock::host_ns());

        for (id, msg) in &errors {
            if ctl.stream_errors.get(id) != Some(msg) {
                log::error!(
                    "{msg}; the stream stays off until this is fixed (retried every few seconds)"
                );
            }
        }
        for id in ctl.stream_errors.keys() {
            let exists = new.tx_streams.iter().any(|s| &s.id == id)
                || new.rx_streams.iter().any(|s| &s.id == id && s.enabled);
            if !errors.contains_key(id) && exists {
                log::info!("{id}: stream is running again");
            }
        }
        let old = std::mem::replace(&mut ctl.config, new);
        ctl.tx = tx_rts;
        ctl.rx = rx_rts;
        ctl.stream_errors = errors;
        let cfg = &ctl.config;
        ctl.sdp_versions
            .retain(|id, _| cfg.tx_streams.iter().any(|s| &s.id == id));
        if old.ptp != cfg.ptp {
            *self.clock.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(PtpSettings {
                mode: cfg.ptp_mode(),
                domain: cfg.ptp.domain,
                priority1: cfg.ptp.priority1,
                priority2: cfg.ptp.priority2,
            });
        }
        if from_api && old.interface != cfg.interface {
            log::warn!("interface changes take effect after an engine restart");
        }
        self.sap_dirty.store(true, Ordering::Release);
        Ok(())
    }

    /// Frees retired stream tables (call from a normal thread).
    pub fn reclaim(&self) {
        self.table.reclaim(hostclock::host_ns());
    }

    /// Current local announcements for SAP: one per enabled transmit
    /// stream. Session versions increase whenever the SDP content changes.
    /// Empty while announcements are held (see [`AnnouncedGm`]).
    pub fn local_announcements(&self) -> Vec<LocalAnnouncement> {
        let status = self.clock_status();
        let since_start = hostclock::host_ns().saturating_sub(self.info.started_host_ns);
        let mut ctl = self.lock();
        let ctl = &mut *ctl;
        let Some(gm) = ctl
            .announced_gm
            .update(&status, self.info.clock_identity, since_start)
        else {
            return Vec::new();
        };
        self.build_announcements(ctl, gm, true)
    }

    /// Builds the SDPs of the enabled transmit streams with `gm` as
    /// `ts-refclk`. With `commit`, the per-stream session versions are
    /// advanced when the content changed; without, the current (or next)
    /// version is used and nothing is recorded.
    fn build_announcements(
        &self,
        ctl: &mut Control,
        gm: ClockIdentity,
        commit: bool,
    ) -> Vec<LocalAnnouncement> {
        let ip = self.info.ip;
        let now_s = hostclock::realtime_ns() / 1_000_000_000;
        let dests = ctl.config.resolved_tx_dests(ip);
        let mut out = Vec::new();
        for (s, dest) in ctl.config.tx_streams.iter().zip(dests) {
            if !s.enabled {
                continue;
            }
            let name = if s.name.trim().is_empty() {
                // Dante ignores flows with an empty s= line (SPEC 5).
                let last = s.first_channel + s.channels - 1;
                format!("{} {}-{last}", self.info.hostname, s.first_channel)
            } else {
                s.name.clone()
            };
            let mut sdp = SdpStream::aes67_tx(
                &name,
                ip,
                session_id_for(&s.id),
                0,
                dest,
                s.port,
                s.channels as u16,
                gm.0,
                ctl.config.ptp.domain,
            );
            let signature = sdp.generate();
            let version = match ctl.sdp_versions.get_mut(&s.id) {
                Some(v) if v.signature == signature => v.version,
                Some(v) if commit => {
                    v.version = (v.version + 1).max(now_s);
                    v.signature = signature;
                    v.version
                }
                Some(v) => (v.version + 1).max(now_s),
                None if commit => {
                    let version = now_s.max(1);
                    ctl.sdp_versions
                        .insert(s.id.clone(), SdpVersion { signature, version });
                    version
                }
                None => now_s.max(1),
            };
            sdp.session_version = version;
            sdp.raw = sdp.generate();
            out.push(LocalAnnouncement {
                stream_id: s.id.clone(),
                sdp,
            });
        }
        out
    }

    /// The SDP we announce (or will announce) for a transmit stream, if
    /// enabled.
    pub fn tx_sdp(&self, id: &str) -> Option<String> {
        let mut ctl = self.lock();
        let ctl = &mut *ctl;
        let gm = ctl.announced_gm.gm.unwrap_or(self.info.clock_identity);
        self.build_announcements(ctl, gm, false)
            .into_iter()
            .find(|a| a.stream_id == id)
            .map(|a| a.sdp.raw)
    }

    /// A copy of the clock status.
    pub fn clock_status(&self) -> crate::clock::ClockStatus {
        self.clock
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// `/api/v1/status`.
    pub fn status_json(&self) -> Value {
        let now = hostclock::host_ns();
        let h = self.shm.header();
        let clock = self.clock_status();
        // The driver refreshes its heartbeat at least every 1 s while it has
        // the region mapped, IO or not (SPEC 3, offset 80): a fresh
        // heartbeat means "loaded and connected", io_running adds "in use".
        let driver_hb = h.driver_heartbeat_ns.load(Ordering::Acquire);
        let driver_fresh = driver_hb != 0 && now.saturating_sub(driver_hb) <= ENGINE_STALE_NS;
        let driver_running = h.driver_state.load(Ordering::Acquire) == DRIVER_STATE_IO_RUNNING;
        let ctl = self.lock();
        let ip = self.info.ip;
        let dests = ctl.config.resolved_tx_dests(ip);
        let tx: Vec<Value> = ctl
            .config
            .tx_streams
            .iter()
            .zip(dests)
            .map(|(s, dest)| {
                let st = ctl
                    .tx
                    .get(&s.id)
                    .map(|r| r.counters.snapshot())
                    .unwrap_or_default();
                json!({
                    "id": s.id,
                    "name": s.name,
                    "enabled": s.enabled,
                    "error": ctl.stream_errors.get(&s.id),
                    "dest": dest.to_string(),
                    "port": s.port,
                    "channels": s.channels,
                    "first_channel": s.first_channel,
                    "packets": st.packets,
                    "bytes": st.bytes,
                    "underruns": st.underruns,
                    "skipped": st.skipped,
                    "send_errors": st.send_errors,
                })
            })
            .collect();
        let rx: Vec<Value> = ctl
            .config
            .rx_streams
            .iter()
            .map(|s| {
                let mut v = rx_status(s, ctl.rx.get(&s.id).map(|r| &**r), now);
                v["error"] = json!(ctl.stream_errors.get(&s.id));
                v
            })
            .collect();
        drop(ctl);
        json!({
            "version": ea_core::VERSION,
            "hostname": self.info.hostname,
            "interface": self.info.iface.name,
            "interface_error": self.info.interface_warning,
            "ip": ip.to_string(),
            "engine_state": h.engine_state.load(Ordering::Acquire),
            "sample_rate": EA_SAMPLE_RATE,
            "channels_play": EA_MAX_CHANNELS,
            "channels_rec": EA_MAX_CHANNELS,
            "uptime_s": now.saturating_sub(self.info.started_host_ns) / 1_000_000_000,
            "clock": {
                "mode": clock.mode.as_str(),
                "role": clock.role.api_str(),
                "locked": clock.locked,
                "gm_identity": clock.gm_identity.to_dashed_hex(),
                "offset_ns": clock.offset_ns,
                "mean_path_delay_ns": clock.mean_path_delay_ns,
                "epoch": clock.epoch,
                "ptp_enabled": clock.ptp_enabled,
                "identity": self.info.clock_identity.to_dashed_hex(),
            },
            "driver": {
                "connected": driver_fresh || driver_running,
                "io_running": driver_running,
            },
            "tx": tx,
            "rx": rx,
            "discovered_dropped": self.discovery.dropped(),
        })
    }

    /// `/api/v1/meters`.
    pub fn meters_json(&self) -> Value {
        json!({
            "play": Meters::load(&self.meters.play),
            "rec": Meters::load(&self.meters.rec),
        })
    }
}

/// True if stream `id` is new in `new` or differs from `old`.
fn stream_changed(old: &Config, new: &Config, id: &str) -> bool {
    let tx = |c: &Config| c.tx_streams.iter().find(|s| s.id == id).cloned();
    let rx = |c: &Config| c.rx_streams.iter().find(|s| s.id == id).cloned();
    tx(old) != tx(new) || rx(old) != rx(new)
}

/// Checks for fields only the API path enforces: a changed `interface`
/// must exist with an IPv4 address (a typo would otherwise only show up as
/// a failed start after the next reboot), and `api.bind` may only be
/// changed back to the default (the menu bar app only knows that address).
fn check_api_only_fields(old: &Config, new: &Config) -> Result<(), ApiError> {
    if new.interface != old.interface && !new.interface.is_empty() {
        let list = crate::netif::list()
            .map_err(|e| ApiError::internal(format!("listing network interfaces: {e}")))?;
        crate::netif::select(&list, &new.interface).map_err(ApiError::bad_request)?;
    }
    if new.api.bind != old.api.bind && new.api.bind != config::DEFAULT_API_BIND {
        return Err(ApiError::bad_request(format!(
            "api.bind can only be {} in 0.0.1",
            config::DEFAULT_API_BIND
        )));
    }
    Ok(())
}

fn rx_status(s: &RxStreamConfig, rt: Option<&RxRuntime>, now: u64) -> Value {
    let sdp = SdpStream::parse(&s.sdp).ok();
    let channels = sdp.as_ref().map(|d| d.channels).unwrap_or(0);
    let source = sdp
        .as_ref()
        .map(|d| format!("{} -> {}:{}", d.origin_ip, d.dest_ip, d.port))
        .unwrap_or_default();
    let st = rt.map(|r| r.counters.snapshot()).unwrap_or_default();
    let receiving = s.enabled
        && st.last_rx_host_ns != 0
        && now.saturating_sub(st.last_rx_host_ns) < RECEIVING_WINDOW_NS;
    json!({
        "id": s.id,
        "name": s.name,
        "enabled": s.enabled,
        "first_channel": s.first_channel,
        "channels": channels,
        "source": source,
        "packets": st.packets,
        "bytes": st.bytes,
        "lost": st.lost,
        "late": st.late,
        "early": st.early,
        "malformed": st.malformed,
        "receiving": receiving,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(role: PtpRole, ptp_enabled: bool, gm: u8) -> ClockStatus {
        ClockStatus {
            mode: ea_core::ptp::PtpMode::Auto,
            ptp_enabled,
            role,
            locked: role == PtpRole::Follower,
            gm_identity: ClockIdentity([gm; 8]),
            offset_ns: 0,
            mean_path_delay_ns: 0,
            epoch: 0,
        }
    }

    #[test]
    fn announced_gm_holds_and_follows() {
        let own = ClockIdentity([1; 8]);
        let mut a = AnnouncedGm::default();
        // Listening at start: hold (no SDP naming our silent clock).
        assert_eq!(a.update(&status(PtpRole::Listening, true, 1), own, 0), None);
        assert_eq!(
            a.update(
                &status(PtpRole::Listening, true, 1),
                own,
                SAP_GM_GRACE_NS - 1
            ),
            None
        );
        // Following the real GM: announce it.
        let gm = ClockIdentity([9; 8]);
        assert_eq!(
            a.update(&status(PtpRole::Follower, true, 9), own, 2),
            Some(gm)
        );
        // Master lost (Listening again): holdover keeps the GM.
        assert_eq!(
            a.update(
                &status(PtpRole::Listening, true, 1),
                own,
                SAP_GM_GRACE_NS * 9
            ),
            Some(gm)
        );
        // Leading: our own identity.
        assert_eq!(
            a.update(&status(PtpRole::Leader, true, 1), own, 3),
            Some(own)
        );
        // No PTP at all: announce at once with our identity.
        let mut b = AnnouncedGm::default();
        assert_eq!(
            b.update(&status(PtpRole::Listening, false, 1), own, 0),
            Some(own)
        );
        // PTP on but no master ever (follower mode): after the grace period.
        let mut c = AnnouncedGm::default();
        assert_eq!(
            c.update(&status(PtpRole::Listening, true, 1), own, SAP_GM_GRACE_NS),
            Some(own)
        );
    }

    #[test]
    fn changed_streams() {
        let old = Config::initial("h");
        let mut new = old.clone();
        assert!(!stream_changed(&old, &new, "tx-1"));
        new.tx_streams[0].name = "x".into();
        assert!(stream_changed(&old, &new, "tx-1"));
        assert!(!stream_changed(&old, &new, "rx-1"));
        new.rx_streams.push(RxStreamConfig {
            id: "rx-1".into(),
            ..RxStreamConfig::default()
        });
        assert!(stream_changed(&old, &new, "rx-1"));
        let mut b = old.clone();
        b.api.bind = "127.0.0.1:47801".into();
        assert!(check_api_only_fields(&old, &b).is_err());
        assert!(check_api_only_fields(&b, &old).is_ok());
        let mut i = old.clone();
        i.interface = "no-such-if0".into();
        assert_eq!(check_api_only_fields(&old, &i).unwrap_err().status, 400);
        i.interface = "lo".into();
        if cfg!(target_os = "linux") {
            check_api_only_fields(&old, &i).unwrap();
        }
    }

    #[test]
    fn dbfs_conversion() {
        assert_eq!(peak_to_dbfs(0.0), -120.0);
        assert_eq!(peak_to_dbfs(f32::NAN), -120.0);
        assert_eq!(peak_to_dbfs(1e-9), -120.0);
        assert!((peak_to_dbfs(1.0)).abs() < 1e-6);
        assert!((peak_to_dbfs(0.5) + 6.0206).abs() < 1e-3);
    }
}
