// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The engine control plane: owns the configuration, the stream runtimes
//! and the RCU stream table, and builds API responses (SPEC 7).
//!
//! Configuration changes follow one path ([`Engine::apply_config`]):
//! validate → create any new sockets → save the file atomically → publish
//! the new immutable stream table to the real-time threads → commit. A
//! failure at any step leaves the running state and the file unchanged.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use ea_core::hostclock;
use ea_core::ptp::ClockIdentity;
use ea_core::sdp::{session_id_for, SdpStream};
use ea_core::shm::{DRIVER_STATE_IO_RUNNING, EA_MAX_CHANNELS, EA_SAMPLE_RATE, ENGINE_STALE_NS};
use serde_json::{json, Value};

use crate::clock::{ClockShared, PtpSettings};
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
    config: Config,
    tx: HashMap<String, Arc<TxRuntime>>,
    rx: HashMap<String, Arc<RxRuntime>>,
    sdp_versions: HashMap<String, SdpVersion>,
}

/// Static facts fixed at engine start.
pub struct EngineInfo {
    pub hostname: String,
    pub iface: NetInterface,
    pub ip: Ipv4Addr,
    pub config_path: PathBuf,
    pub clock_identity: ClockIdentity,
    pub started_host_ns: u64,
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
                sdp_versions: HashMap::new(),
            }),
        }
    }

    /// Applies the configuration loaded at start-up without saving it.
    pub fn apply_initial(&self, config: Config) -> Result<(), ApiError> {
        let mut ctl = self.lock();
        self.apply_locked(&mut ctl, config, false)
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

    fn apply_locked(&self, ctl: &mut Control, new: Config, save: bool) -> Result<(), ApiError> {
        new.validate()
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        let ip = self.info.ip;

        // Runtimes: reuse by id where possible, create sockets otherwise.
        let mut tx_rts = HashMap::new();
        for s in &new.tx_streams {
            let was_enabled = ctl
                .config
                .tx_streams
                .iter()
                .any(|o| o.id == s.id && o.enabled);
            let rt = match ctl.tx.get(&s.id) {
                Some(rt) => {
                    if s.enabled && !was_enabled {
                        // Re-enabled: the tx thread has not serviced it
                        // meanwhile, so restart its packet clock instead of
                        // counting the pause as skipped packets.
                        rt.next_sample.store(0, Ordering::Relaxed);
                    }
                    Arc::clone(rt)
                }
                None => Arc::new(TxRuntime::new(ip).map_err(|e| {
                    ApiError::internal(format!("{}: cannot create transmit socket: {e}", s.id))
                })?),
            };
            tx_rts.insert(s.id.clone(), rt);
        }
        let mut rx_rts = HashMap::new();
        for s in new.rx_streams.iter().filter(|s| s.enabled) {
            let sdp = config::parse_rx_sdp(&s.sdp)
                .map_err(|e| ApiError::bad_request(format!("{}: {e}", s.id)))?;
            let params = RxParams::from_sdp(&sdp);
            let rt = match ctl.rx.get(&s.id) {
                Some(rt) if rt.params == params => Arc::clone(rt),
                _ => Arc::new(RxRuntime::new(params.clone(), ip).map_err(|e| {
                    ApiError::internal(format!(
                        "{}: cannot receive on {}:{}: {e}",
                        s.id, sdp.dest_ip, sdp.port
                    ))
                })?),
            };
            rx_rts.insert(s.id.clone(), rt);
        }

        if save {
            config::save_atomic(&self.info.config_path, &new)
                .map_err(|e| ApiError::internal(format!("saving config: {e}")))?;
        }

        // Publish the new real-time table.
        let mut table = StreamTable {
            tx: Vec::new(),
            rx: Vec::new(),
            rx_latency_samples: new.rx_latency_samples(),
        };
        for (i, s) in new.tx_streams.iter().enumerate() {
            if !s.enabled {
                continue;
            }
            table.tx.push(TxEntry {
                rt: Arc::clone(&tx_rts[&s.id]),
                dest: tx_dest(config::resolve_dest(s, i, ip), s.port),
                first_ch: s.first_channel as usize - 1,
                channels: s.channels as usize,
            });
        }
        for s in new.rx_streams.iter().filter(|s| s.enabled) {
            table.rx.push(RxEntry {
                rt: Arc::clone(&rx_rts[&s.id]),
                first_ch: s.first_channel as usize - 1,
            });
        }
        self.table.publish(table, hostclock::host_ns());

        let old = std::mem::replace(&mut ctl.config, new);
        ctl.tx = tx_rts;
        ctl.rx = rx_rts;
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
        if save && (old.interface != cfg.interface || old.api.bind != cfg.api.bind) {
            log::warn!("interface / api.bind changes take effect after an engine restart");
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
    pub fn local_announcements(&self) -> Vec<LocalAnnouncement> {
        let gm = self.clock_status().gm_identity;
        let mut ctl = self.lock();
        let ctl = &mut *ctl;
        let ip = self.info.ip;
        let now_s = hostclock::realtime_ns() / 1_000_000_000;
        let mut out = Vec::new();
        for (i, s) in ctl.config.tx_streams.iter().enumerate() {
            if !s.enabled {
                continue;
            }
            let mut sdp = SdpStream::aes67_tx(
                &s.name,
                ip,
                session_id_for(&s.id),
                0,
                config::resolve_dest(s, i, ip),
                s.port,
                s.channels as u16,
                gm.0,
                ctl.config.ptp.domain,
            );
            let signature = sdp.generate();
            let v = ctl.sdp_versions.entry(s.id.clone()).or_insert(SdpVersion {
                signature: String::new(),
                version: 0,
            });
            if v.signature != signature {
                v.version = (v.version + 1).max(now_s);
                v.signature = signature;
            }
            sdp.session_version = v.version;
            sdp.raw = sdp.generate();
            out.push(LocalAnnouncement {
                stream_id: s.id.clone(),
                sdp,
            });
        }
        out
    }

    /// The SDP we announce for a transmit stream, if enabled.
    pub fn tx_sdp(&self, id: &str) -> Option<String> {
        self.local_announcements()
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
        let driver_hb = h.driver_heartbeat_ns.load(Ordering::Acquire);
        let driver_fresh = driver_hb != 0 && now.saturating_sub(driver_hb) <= ENGINE_STALE_NS;
        let driver_running = h.driver_state.load(Ordering::Acquire) == DRIVER_STATE_IO_RUNNING;
        let ctl = self.lock();
        let ip = self.info.ip;
        let tx: Vec<Value> = ctl
            .config
            .tx_streams
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let st = ctl
                    .tx
                    .get(&s.id)
                    .map(|r| r.counters.snapshot())
                    .unwrap_or_default();
                json!({
                    "id": s.id,
                    "name": s.name,
                    "enabled": s.enabled,
                    "dest": config::resolve_dest(s, i, ip).to_string(),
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
            .map(|s| rx_status(s, ctl.rx.get(&s.id).map(|r| &**r), now))
            .collect();
        drop(ctl);
        json!({
            "version": ea_core::VERSION,
            "hostname": self.info.hostname,
            "interface": self.info.iface.name,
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

    #[test]
    fn dbfs_conversion() {
        assert_eq!(peak_to_dbfs(0.0), -120.0);
        assert_eq!(peak_to_dbfs(f32::NAN), -120.0);
        assert_eq!(peak_to_dbfs(1e-9), -120.0);
        assert!((peak_to_dbfs(1.0)).abs() < 1e-6);
        assert!((peak_to_dbfs(0.5) + 6.0206).abs() < 1e-3);
    }
}
