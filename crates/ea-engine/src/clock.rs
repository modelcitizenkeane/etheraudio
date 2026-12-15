// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The engine media clock (SPEC 3.1) and the PTP thread (SPEC 6, 7).
//!
//! [`MediaClock`] turns the PTP time map (host ns → PTP ns, from
//! `ea_core::ptp::PtpPort` or the free-run formula) into the shared memory
//! clock anchor. The PTP servo's instantaneous rate is noisy (it is
//! re-anchored at every Sync), so the published anchor is a smoothed
//! follower of the PTP map: each update low-pass filters the rate and adds
//! a phase correction that removes the remaining error over ~1 s. Each new
//! anchor agrees with the previous mapping at the current instant within
//! well under 1 µs. Errors above 1 ms step the anchor and increment
//! `clock_epoch`.
//!
//! The PTP thread opens the PTP sockets itself and, while they cannot be
//! opened (another program holds UDP 319/320 without sharing them), keeps
//! publishing the free-running clock and retries every 5 s. Clock settings
//! changed meanwhile apply as soon as the sockets open (SPEC 6, 7).

use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::AsRawFd;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use ea_core::clock::{ClockAnchor, NOMINAL_NS_PER_SAMPLE, SAMPLE_RATE, STEP_THRESHOLD_NS};
use ea_core::hostclock;
use ea_core::ptp::{
    ClockIdentity, Destination, ForeignMaster, MessageType, PtpConfig, PtpLockState, PtpMode,
    PtpPort, PtpRole, PtpStats, TimeMap, UdpPort, PTP_EVENT_PORT, PTP_GENERAL_PORT,
    PTP_MULTICAST_TTL, PTP_PRIMARY_MULTICAST, TAI_UTC_OFFSET_S,
};
use ea_core::shm::{ShmHeader, ENGINE_STATE_FREERUN, ENGINE_STATE_PTP_LOCKED};
use socket2::{SockAddr, Socket};

use crate::net;
use crate::qos::QosProfile;

/// Anchor publication period (SPEC 3.1 requires at least every 100 ms).
pub const PUBLISH_PERIOD_NS: u64 = 50_000_000;
/// Time constant over which phase errors are slewed out.
const PHASE_CORRECTION_NS: f64 = 1.0e9;
/// Low-pass weight for the PTP rate on each update.
const RATE_ALPHA: f64 = 0.2;
/// Total rate deviation clamp (servo ±500 ppm plus phase correction).
const MAX_RATE_DEV: f64 = 1.0e-3;

/// Free-run PTP time map: `host + realtime_offset + 37 s` (TAI), rate 1.
/// Matches what `PtpPort` reports while Listening, so enabling PTP later
/// does not step the clock.
pub fn freerun_map(now_host_ns: u64, realtime_offset_ns: i64, gm: ClockIdentity) -> TimeMap {
    let ptp =
        now_host_ns as i128 + realtime_offset_ns as i128 + TAI_UTC_OFFSET_S as i128 * 1_000_000_000;
    TimeMap {
        ref_host_ns: now_host_ns,
        ref_ptp_ns: ptp.clamp(0, u64::MAX as i128) as u64,
        freq_ratio: 1.0,
        epoch: 0,
        locked: false,
        role: PtpRole::Listening,
        gm_identity: gm,
        offset_ns: 0,
        mean_path_delay_ns: 0,
    }
}

/// Host ns per media sample for a PTP/host frequency ratio.
fn ns_per_sample_for_ratio(ratio: f64) -> f64 {
    NOMINAL_NS_PER_SAMPLE / ratio
}

/// The smoothed media clock published to shared memory.
#[derive(Clone, Debug)]
pub struct MediaClock {
    anchor: ClockAnchor,
    rate_ratio: f64,
}

/// Result of a [`MediaClock::update`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockUpdate {
    pub anchor: ClockAnchor,
    /// The anchor stepped (epoch incremented).
    pub stepped: bool,
    /// Error of the previous mapping against PTP at this instant, ns.
    pub error_ns: f64,
}

impl MediaClock {
    /// Starts at the PTP time of `map` at `now`, epoch `epoch`.
    pub fn new(now_host_ns: u64, map: &TimeMap, epoch: u32) -> MediaClock {
        let ratio = map.freq_ratio.clamp(1.0 - MAX_RATE_DEV, 1.0 + MAX_RATE_DEV);
        MediaClock {
            anchor: ClockAnchor::from_ptp_time(
                now_host_ns,
                map.host_to_ptp(now_host_ns),
                ns_per_sample_for_ratio(ratio),
                epoch,
            ),
            rate_ratio: ratio,
        }
    }

    /// The current anchor.
    pub fn anchor(&self) -> ClockAnchor {
        self.anchor
    }

    /// Media-time error (published − PTP) at `now`, in samples, computed
    /// relative to the anchor to keep f64 precision.
    pub fn error_samples(&self, now_host_ns: u64, map: &TimeMap) -> f64 {
        let ptp = map.host_to_ptp(now_host_ns) as u128 * SAMPLE_RATE as u128;
        let q = (ptp / 1_000_000_000) as i128;
        let r = (ptp % 1_000_000_000) as f64 / 1e9;
        (self.anchor.sample as i128 - q) as f64 + self.anchor.samples_since_anchor(now_host_ns) - r
    }

    /// Re-anchors at `now` to track `map`. Steps (epoch + 1) if the error
    /// exceeds 1 ms, otherwise slews continuously.
    pub fn update(&mut self, now_host_ns: u64, map: &TimeMap) -> ClockUpdate {
        let err = self.error_samples(now_host_ns, map);
        let err_ns = err * NOMINAL_NS_PER_SAMPLE;
        let ratio_in = map.freq_ratio.clamp(1.0 - MAX_RATE_DEV, 1.0 + MAX_RATE_DEV);
        if !err.is_finite() || err_ns.abs() > STEP_THRESHOLD_NS as f64 {
            self.rate_ratio = ratio_in;
            self.anchor = ClockAnchor::from_ptp_time(
                now_host_ns,
                map.host_to_ptp(now_host_ns),
                ns_per_sample_for_ratio(ratio_in),
                self.anchor.epoch.wrapping_add(1),
            );
            return ClockUpdate {
                anchor: self.anchor,
                stepped: true,
                error_ns: err_ns,
            };
        }
        self.rate_ratio += RATE_ALPHA * (ratio_in - self.rate_ratio);
        // Media samples per host ns: base rate minus the phase correction.
        let base = self.rate_ratio * SAMPLE_RATE as f64 / 1e9;
        let nominal = SAMPLE_RATE as f64 / 1e9;
        let rate = (base - err / PHASE_CORRECTION_NS).clamp(
            nominal * (1.0 - MAX_RATE_DEV),
            nominal * (1.0 + MAX_RATE_DEV),
        );
        self.anchor = self.anchor.rebased(now_host_ns, 1.0 / rate);
        ClockUpdate {
            anchor: self.anchor,
            stepped: false,
            error_ns: err_ns,
        }
    }
}

/// Where the PTP clock identity came from (SPEC 6, IEEE 1588-2008 7.5.2.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentitySource {
    /// EUI-64 from the selected interface's MAC (the normal case).
    InterfaceMac,
    /// EUI-64 from the MAC of another interface of this host (the selected
    /// one has none, as a VPN tunnel). Still a 7.5.2.2 identity, and unique
    /// to this host.
    OtherMac(String),
    /// The random identity saved in the config (`ptp.fallback_clock_identity`).
    Persisted,
    /// A new random identity; the caller saves it in the config.
    NewRandom,
}

/// The clock identity for the selected interface: its MAC; else (not on
/// loopback) another interface's MAC, first one that is up; else the
/// identity persisted in the config; else a new random one. On loopback
/// (test engines and the no-network fallback) no other MAC is borrowed:
/// PTP never leaves the host there, and several engines on one host
/// would share the identity and drop each other's messages as their own.
pub fn choose_clock_identity(
    selected: &crate::netif::NetInterface,
    all: &[crate::netif::NetInterface],
    persisted: Option<ClockIdentity>,
) -> Result<(ClockIdentity, IdentitySource), String> {
    if let Some(mac) = selected.usable_mac() {
        return Ok((ClockIdentity::from_mac(mac), IdentitySource::InterfaceMac));
    }
    if !selected.loopback {
        let other = all
            .iter()
            .filter(|i| !i.loopback && i.name != selected.name)
            .filter_map(|i| i.usable_mac().map(|m| (i, m)))
            .min_by_key(|(i, _)| !i.up);
        if let Some((i, mac)) = other {
            return Ok((
                ClockIdentity::from_mac(mac),
                IdentitySource::OtherMac(i.name.clone()),
            ));
        }
    }
    if let Some(id) = persisted {
        return Ok((id, IdentitySource::Persisted));
    }
    ClockIdentity::random()
        .map(|id| (id, IdentitySource::NewRandom))
        .map_err(|e| format!("random clock identity: {e}"))
}

/// How often the PTP thread retries opening the PTP sockets.
pub const PTP_RETRY_NS: u64 = 5_000_000_000;

/// A foreign master as reported in the status.
#[derive(Clone, Debug, PartialEq)]
pub struct ForeignMasterInfo {
    pub port_identity: String,
    pub gm_identity: ClockIdentity,
    pub priority1: u8,
    pub clock_class: u8,
    pub priority2: u8,
    pub ip: Option<Ipv4Addr>,
    pub qualified: bool,
    /// Its last Announce is within the announce receipt timeout (an entry
    /// can stay qualified for a while after it stopped announcing).
    pub current: bool,
}

impl ForeignMasterInfo {
    fn from_fm(fm: &ForeignMaster, now: u64) -> Self {
        ForeignMasterInfo {
            port_identity: fm.port_identity.to_string(),
            gm_identity: fm.announce.gm_identity,
            priority1: fm.announce.gm_priority1,
            clock_class: fm.announce.gm_clock_quality.clock_class,
            priority2: fm.announce.gm_priority2,
            ip: fm.src_ip,
            qualified: fm.is_qualified(now),
            current: !fm.is_timed_out(now),
        }
    }
}

/// Clock status for the API (`/api/v1/status` `clock`).
#[derive(Clone, Debug, PartialEq)]
pub struct ClockStatus {
    pub mode: PtpMode,
    pub ptp_enabled: bool,
    /// Why PTP is off (`ptp_enabled` false).
    pub ptp_error: Option<String>,
    pub role: PtpRole,
    pub locked: bool,
    /// Role and lock in more detail ([`PtpPort::lock_state`]): tells a
    /// follower locked without a path delay apart from a fully locked one.
    pub lock_state: PtpLockState,
    /// Where the latest PTP receive timestamp came from: `monotonic`
    /// (kernel, host clock), `realtime` (kernel, CLOCK_REALTIME converted)
    /// or `user` (read after `recvmsg`); `none` before the first packet.
    pub rx_timestamps: &'static str,
    pub gm_identity: ClockIdentity,
    pub offset_ns: i64,
    pub mean_path_delay_ns: i64,
    /// Shared memory clock epoch.
    pub epoch: u32,
    /// PTP clock rate against the host clock, ppm.
    pub freq_ppm: f64,
    /// PTP port counters.
    pub stats: PtpStats,
    /// Address of the master being followed.
    pub master_ip: Option<Ipv4Addr>,
    pub foreign_masters: Vec<ForeignMasterInfo>,
    /// Steps of the published media clock (shm epoch changes).
    pub media_steps: u64,
    /// Following without any delay measurement ([`PtpPort::delay_missing`]).
    pub delay_missing: bool,
    /// Following, but no Sync for the Sync timeout.
    pub sync_lost: bool,
    /// Leader mode with a better leader on the network.
    pub leader_conflict: Option<ForeignMasterInfo>,
    /// Configured priority1 (for the low-priority warning in auto mode).
    pub priority1: u8,
}

/// In auto mode, a priority1 below this beats a Dante device's default
/// (128), so this Mac could take over as clock leader (SPEC 6, 7.8).
pub const AUTO_PRIORITY1_WARN_BELOW: u8 = 128;

impl ClockStatus {
    /// Before the PTP thread publishes: free-running, nothing measured.
    pub fn initial(mode: PtpMode, identity: ClockIdentity, ptp_error: Option<String>) -> Self {
        ClockStatus {
            mode,
            ptp_enabled: ptp_error.is_none(),
            ptp_error,
            role: PtpRole::Listening,
            locked: false,
            lock_state: PtpLockState::FreeRun,
            rx_timestamps: "none",
            gm_identity: identity,
            offset_ns: 0,
            mean_path_delay_ns: 0,
            epoch: 0,
            freq_ppm: 0.0,
            stats: PtpStats::default(),
            master_ip: None,
            foreign_masters: Vec::new(),
            media_steps: 0,
            delay_missing: false,
            sync_lost: false,
            leader_conflict: None,
            priority1: 250,
        }
    }

    /// Plain-language clock warnings for the status and the UI (SPEC 7.8).
    pub fn warnings(&self) -> Vec<String> {
        let mut w = Vec::new();
        if !self.ptp_enabled {
            let reason = self
                .ptp_error
                .as_deref()
                .unwrap_or("the clock ports could not be opened.");
            w.push(format!("PTP is off: {reason}"));
            return w;
        }
        if self.leader_conflict.is_some() {
            w.push("Another clock leader is on the network. Set Clock role to Automatic.".into());
        }
        if self.mode == PtpMode::Auto && self.priority1 < AUTO_PRIORITY1_WARN_BELOW {
            w.push(format!(
                "Clock priority 1 is set to {}, below 128, so this Mac may take over as clock \
                 leader from Dante devices. Use 250 unless every device is EtherAudio.",
                self.priority1
            ));
        }
        if self.role == PtpRole::Follower {
            if self.sync_lost {
                w.push(
                    "The network clock leader stopped sending time messages. This Mac keeps \
                     the last measured rate until they come back."
                        .into(),
                );
            } else if self.delay_missing {
                w.push(
                    "Following the network clock leader, but no delay measurement yet. The \
                     leader does not answer this Mac's delay requests, so the clock follows its \
                     rate but may run behind it by the network delay."
                        .into(),
                );
            }
        }
        w
    }
}

/// PTP settings the api thread may change at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtpSettings {
    pub mode: PtpMode,
    pub domain: u8,
    pub priority1: u8,
    pub priority2: u8,
    /// Leader logAnnounceInterval, leader logMinDelayReqInterval and
    /// announceReceiptTimeout (config, range-checked there; SPEC 6).
    pub log_announce_interval: i8,
    pub log_min_delay_req_interval: i8,
    pub announce_receipt_timeout: u8,
    /// Open the interface-address socket pair ([`PtpSockets`]).
    pub unicast_replies: bool,
    /// Priority markings of the PTP sockets (config `network.qos`).
    pub qos: QosProfile,
}

/// The UDP port numbers PTP uses: 319 and 320, or other numbers for tests
/// (`etheraudiod --test-ptp-ports`) so test engines never share ports with
/// an installed engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtpPorts {
    pub event: u16,
    pub general: u16,
}

impl PtpPorts {
    /// The standard ports, 319 and 320.
    pub const STANDARD: PtpPorts = PtpPorts {
        event: PTP_EVENT_PORT,
        general: PTP_GENERAL_PORT,
    };

    /// The number for one of the two ports.
    pub fn number(self, p: UdpPort) -> u16 {
        match p {
            UdpPort::Event => self.event,
            UdpPort::General => self.general,
        }
    }
}

/// Why the PTP sockets could not be opened.
#[derive(Debug)]
pub struct PtpOpenError {
    pub port: u16,
    pub error: std::io::Error,
}

impl PtpOpenError {
    /// A plain sentence for the status (after "PTP is off: ").
    pub fn reason(&self) -> String {
        let p = self.port;
        match self.error.kind() {
            std::io::ErrorKind::AddrInUse => format!(
                "UDP port {p} is in use by another program (Dante Virtual Soundcard?). \
                 EtherAudio tries again every 5 seconds, and clock settings apply when it starts."
            ),
            std::io::ErrorKind::PermissionDenied => format!(
                "this system does not allow EtherAudio to use UDP port {p}. EtherAudio tries \
                 again every 5 seconds."
            ),
            _ => format!(
                "UDP port {p} cannot be opened ({}). EtherAudio tries again every 5 seconds.",
                self.error
            ),
        }
    }
}

impl std::fmt::Display for PtpOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "UDP {}: {}", self.port, self.error)
    }
}

/// The PTP sockets: the event and general ports bound to the wildcard
/// address (multicast, and sending), plus, only with config
/// `ptp.unicast_replies`, the same ports bound to the interface address.
///
/// The second pair is there for unicast replies (a leader answering a
/// Delay_Req by unicast). macOS hands a unicast datagram only to the oldest
/// wildcard-bound socket of a `SO_REUSEPORT` group, so when another program
/// (Dante Virtual Soundcard) bound 0.0.0.0:319/320 first it would get every
/// unicast reply. A socket bound to the interface address is the more
/// specific match and gets them whatever the bind order. Multicast is
/// never delivered to it (its address is not the group's), so nothing
/// arrives twice. The cost is the other way round: it also takes every
/// unicast PTP datagram meant for the other program (which EtherAudio
/// drops), so it is off by default (SPEC 6).
pub struct PtpSockets {
    pub event: Socket,
    pub general: Socket,
    pub event_unicast: Option<Socket>,
    pub general_unicast: Option<Socket>,
}

impl PtpSockets {
    /// Binds 0.0.0.0 on both ports, joins 224.0.1.129 on the interface,
    /// TTL 1, the markings of `qos` (DSCP EF by default), kernel receive
    /// timestamps (SPEC 6). The interface pair is opened separately
    /// ([`PtpSockets::set_interface_pair`]).
    pub fn open(
        iface_ip: Ipv4Addr,
        ports: PtpPorts,
        qos: QosProfile,
    ) -> Result<PtpSockets, PtpOpenError> {
        let tos = qos.tos();
        let mk = |port, tos| {
            let s = net::multicast_socket(
                port,
                PTP_PRIMARY_MULTICAST,
                iface_ip,
                PTP_MULTICAST_TTL,
                Some(tos),
            )
            .map_err(|error| PtpOpenError { port, error })?;
            match net::enable_rx_timestamps(&s) {
                Ok(kind) => log::info!(
                    "ptp: port {port}: kernel receive timestamps ({})",
                    kind.as_str()
                ),
                Err(e) => {
                    log::warn!("ptp: kernel receive timestamps unavailable on port {port}: {e}")
                }
            }
            Ok::<_, PtpOpenError>(s)
        };
        let event = mk(ports.event, tos.ptp_event)?;
        let general = mk(ports.general, tos.ptp_general)?;
        Ok(PtpSockets {
            event,
            general,
            event_unicast: None,
            general_unicast: None,
        })
    }

    /// True if the interface pair is open.
    pub fn has_interface_pair(&self) -> bool {
        self.event_unicast.is_some() || self.general_unicast.is_some()
    }

    /// Sets the markings of `qos` on every open socket, in place (SPEC 6,
    /// config `network.qos`). Failures are logged.
    pub fn set_qos(&self, qos: QosProfile) {
        let tos = qos.tos();
        let all = [
            (Some(&self.event), tos.ptp_event),
            (Some(&self.general), tos.ptp_general),
            (self.event_unicast.as_ref(), tos.ptp_event),
            (self.general_unicast.as_ref(), tos.ptp_general),
        ];
        for (s, t) in all {
            if let Some(s) = s {
                if let Err(e) = net::set_tos(s, t) {
                    log::warn!("ptp: IP_TOS {t:#04x}: {e}");
                }
            }
        }
    }

    /// `IP_TOS` of each open socket (getsockopt), for the API. The
    /// sockets' setting, not proof of what reaches the wire.
    pub fn socket_tos(&self) -> PtpSocketTos {
        let get = |s: Option<&Socket>| s.and_then(|s| net::tos(s).ok());
        PtpSocketTos {
            event: get(Some(&self.event)),
            general: get(Some(&self.general)),
            event_unicast: get(self.event_unicast.as_ref()),
            general_unicast: get(self.general_unicast.as_ref()),
        }
    }

    /// Opens (`on`) or closes the pair bound to `iface_ip` on both ports,
    /// marked per `qos`. A failure to bind only loses unicast-reply
    /// robustness, so it is logged, not fatal.
    pub fn set_interface_pair(
        &mut self,
        on: bool,
        iface_ip: Ipv4Addr,
        ports: PtpPorts,
        qos: QosProfile,
    ) {
        if !on {
            if self.has_interface_pair() {
                log::info!("ptp: closing the interface-address sockets {iface_ip}");
            }
            self.event_unicast = None;
            self.general_unicast = None;
            return;
        }
        if self.has_interface_pair() {
            return;
        }
        let tos = qos.tos();
        let mk_uc = |port, tos| match net::unicast_socket(iface_ip, port, tos) {
            Ok(s) => {
                if let Err(e) = net::enable_rx_timestamps(&s) {
                    log::warn!(
                        "ptp: kernel receive timestamps unavailable on {iface_ip}:{port}: {e}"
                    );
                }
                Some(s)
            }
            Err(e) => {
                log::warn!(
                    "ptp: cannot bind {iface_ip}:{port} ({e}); unicast replies may go to \
                     another program that shares the port"
                );
                None
            }
        };
        self.event_unicast = mk_uc(ports.event, tos.ptp_event);
        self.general_unicast = mk_uc(ports.general, tos.ptp_general);
        if self.has_interface_pair() {
            log::info!(
                "ptp: also listening on {iface_ip}:{}/{} for unicast replies (ptp.unicast_replies); \
                 unicast PTP for other programs on this Mac does not reach them meanwhile",
                ports.event,
                ports.general
            );
        }
    }
}

/// `IP_TOS` as set on each PTP socket (None: not open).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PtpSocketTos {
    pub event: Option<u8>,
    pub general: Option<u8>,
    pub event_unicast: Option<u8>,
    pub general_unicast: Option<u8>,
}

/// State shared between the PTP thread and the rest of the engine.
pub struct ClockShared {
    pub status: Mutex<ClockStatus>,
    /// New settings for the PTP thread to apply.
    pub pending: Mutex<Option<PtpSettings>>,
    /// The PTP sockets' markings, read back after every change (default:
    /// none open). Written by the PTP thread only.
    pub socket_tos: Mutex<PtpSocketTos>,
}

impl ClockShared {
    pub fn new(status: ClockStatus) -> ClockShared {
        ClockShared {
            status: Mutex::new(status),
            pending: Mutex::new(None),
            socket_tos: Mutex::new(PtpSocketTos::default()),
        }
    }

    /// The PTP sockets' markings as last read back.
    pub fn socket_tos(&self) -> PtpSocketTos {
        *self.socket_tos.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn publish_socket_tos(&self, t: PtpSocketTos) {
        *self.socket_tos.lock().unwrap_or_else(|e| e.into_inner()) = t;
    }
}

/// Everything the PTP thread needs.
pub struct PtpThreadCtx {
    pub shared: Arc<ClockShared>,
    /// Sockets already open, if any.
    pub sockets: Option<PtpSockets>,
    /// Where to (re)open the sockets: None with `--no-ptp` (never).
    pub open: Option<(Ipv4Addr, PtpPorts)>,
    /// Why PTP is off while `sockets` is None.
    pub ptp_error: Option<String>,
    pub base_config: PtpConfig,
    /// Config `ptp.unicast_replies` at start.
    pub unicast_replies: bool,
    /// Config `network.qos` at start (the open sockets are marked so).
    pub qos: QosProfile,
    pub realtime_offset_ns: i64,
    pub clock: MediaClock,
}

/// The poll set of the open sockets: (fd, port kind) and the pollfds.
/// Wildcard pair first, then the interface pair.
fn poll_set(sockets: &PtpSockets) -> (Vec<(libc::c_int, UdpPort)>, Vec<libc::pollfd>) {
    let mut fds_kind: Vec<(libc::c_int, UdpPort)> = vec![
        (sockets.event.as_raw_fd(), UdpPort::Event),
        (sockets.general.as_raw_fd(), UdpPort::General),
    ];
    if let Some(s) = &sockets.event_unicast {
        fds_kind.push((s.as_raw_fd(), UdpPort::Event));
    }
    if let Some(s) = &sockets.general_unicast {
        fds_kind.push((s.as_raw_fd(), UdpPort::General));
    }
    let fds = fds_kind
        .iter()
        .map(|&(fd, _)| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    (fds_kind, fds)
}

fn apply_settings(cfg: &mut PtpConfig, s: &PtpSettings) {
    cfg.mode = s.mode;
    cfg.domain = s.domain;
    cfg.priority1 = s.priority1;
    cfg.priority2 = s.priority2;
    cfg.log_announce_interval = s.log_announce_interval;
    cfg.log_min_delay_req_interval = s.log_min_delay_req_interval;
    cfg.announce_receipt_timeout = s.announce_receipt_timeout;
}

/// Publishes the anchor and engine state; stores the status.
fn publish(header: &ShmHeader, upd: &ClockUpdate, shared: &ClockShared, status: ClockStatus) {
    header.write_clock(&upd.anchor);
    let state = if status.locked {
        ENGINE_STATE_PTP_LOCKED
    } else {
        ENGINE_STATE_FREERUN
    };
    header.engine_state.store(state, Ordering::Release);
    let mut st = shared.status.lock().unwrap_or_else(|e| e.into_inner());
    *st = status;
}

/// The status of a running PTP port.
fn port_status(
    port: &PtpPort,
    map: &TimeMap,
    cfg: &PtpConfig,
    upd: &ClockUpdate,
    media_steps: u64,
    now: u64,
    rx_timestamps: &'static str,
) -> ClockStatus {
    ClockStatus {
        mode: cfg.mode,
        ptp_enabled: true,
        ptp_error: None,
        role: map.role,
        locked: map.locked,
        lock_state: port.lock_state(),
        rx_timestamps,
        gm_identity: map.gm_identity,
        offset_ns: map.offset_ns,
        mean_path_delay_ns: map.mean_path_delay_ns,
        epoch: upd.anchor.epoch,
        freq_ppm: port.freq_ppm(),
        stats: port.stats(),
        master_ip: if map.role == PtpRole::Follower {
            port.master_ip()
        } else {
            None
        },
        foreign_masters: port
            .foreign_masters()
            .iter()
            .map(|fm| ForeignMasterInfo::from_fm(fm, now))
            .collect(),
        media_steps,
        delay_missing: port.delay_missing(),
        sync_lost: port.sync_lost(),
        leader_conflict: port
            .leader_conflict()
            .map(|fm| ForeignMasterInfo::from_fm(fm, now)),
        priority1: cfg.priority1,
    }
}

fn take_pending(shared: &ClockShared) -> Option<PtpSettings> {
    shared
        .pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

/// The PTP thread (normal priority). While it has no sockets it publishes
/// the free-run clock and retries opening them every 5 s (never with
/// `--no-ptp`); with sockets it runs a `PtpPort`.
pub fn run(mut ctx: PtpThreadCtx, header: &ShmHeader, shutdown: &std::sync::atomic::AtomicBool) {
    let mut cfg = ctx.base_config.clone();
    let mut media_steps = 0u64;
    let sockets = match ctx.sockets.take() {
        Some(s) => s,
        None => match free_run(&mut ctx, &mut cfg, header, shutdown, &mut media_steps) {
            Some(s) => s,
            None => return,
        },
    };
    run_port(&mut ctx, cfg, sockets, header, shutdown, media_steps);
}

/// Free-runs until the sockets open (returned) or shutdown (None).
fn free_run(
    ctx: &mut PtpThreadCtx,
    cfg: &mut PtpConfig,
    header: &ShmHeader,
    shutdown: &std::sync::atomic::AtomicBool,
    media_steps: &mut u64,
) -> Option<PtpSockets> {
    let gm = cfg.clock_identity;
    let mut next_retry = hostclock::host_ns() + PTP_RETRY_NS;
    let mut tries = 0u64;
    while !shutdown.load(Ordering::Relaxed) {
        let now = hostclock::host_ns();
        if let Some(s) = take_pending(&ctx.shared) {
            apply_settings(cfg, &s);
            ctx.unicast_replies = s.unicast_replies;
            ctx.qos = s.qos;
            log::info!(
                "ptp: settings changed while PTP is off: mode {} domain {} priority {}/{}; \
                 they apply when the clock ports open",
                cfg.mode.as_str(),
                cfg.domain,
                cfg.priority1,
                cfg.priority2
            );
        }
        if let Some((ip, ports)) = ctx.open {
            if now >= next_retry {
                next_retry = now + PTP_RETRY_NS;
                tries += 1;
                match PtpSockets::open(ip, ports, ctx.qos) {
                    Ok(s) => {
                        log::info!(
                            "ptp: UDP {}/{} opened on {ip} after {tries} retries; PTP is on \
                             (mode {})",
                            ports.event,
                            ports.general,
                            cfg.mode.as_str()
                        );
                        return Some(s);
                    }
                    Err(e) => {
                        let reason = e.reason();
                        if ctx.ptp_error.as_deref() != Some(reason.as_str()) {
                            log::warn!("ptp: still off: {e}");
                            ctx.ptp_error = Some(reason);
                        } else {
                            log::debug!("ptp: retry {tries}: {e}");
                        }
                    }
                }
            }
        }
        let map = freerun_map(now, ctx.realtime_offset_ns, gm);
        let upd = ctx.clock.update(now, &map);
        if upd.stepped {
            *media_steps += 1;
        }
        let mut st = ClockStatus::initial(
            cfg.mode,
            gm,
            Some(
                ctx.ptp_error
                    .clone()
                    .unwrap_or_else(|| "the clock ports could not be opened.".into()),
            ),
        );
        st.epoch = upd.anchor.epoch;
        st.media_steps = *media_steps;
        st.priority1 = cfg.priority1;
        publish(header, &upd, &ctx.shared, st);
        std::thread::sleep(std::time::Duration::from_nanos(PUBLISH_PERIOD_NS));
    }
    None
}

fn run_port(
    ctx: &mut PtpThreadCtx,
    mut cfg: PtpConfig,
    mut sockets: PtpSockets,
    header: &ShmHeader,
    shutdown: &std::sync::atomic::AtomicBool,
    mut media_steps: u64,
) {
    let ports = ctx.open.map(|(_, p)| p).unwrap_or(PtpPorts::STANDARD);
    // Settings changed since the last free-run iteration (or since main
    // opened the sockets).
    if let Some(s) = take_pending(&ctx.shared) {
        apply_settings(&mut cfg, &s);
        ctx.unicast_replies = s.unicast_replies;
        if s.qos != ctx.qos {
            ctx.qos = s.qos;
            sockets.set_qos(s.qos);
        }
    }
    if let Some((ip, _)) = ctx.open {
        sockets.set_interface_pair(ctx.unicast_replies, ip, ports, ctx.qos);
    }
    ctx.shared.publish_socket_tos(sockets.socket_tos());
    let mut port = PtpPort::new(cfg.clone(), hostclock::host_ns());
    let mut buf = [0u8; 1536];
    let mut next_publish = 0u64;
    let mut last_role = port.role();
    let mut last_locked = false;
    let mut rx_ts: &'static str = "none";
    let mcast =
        |p: UdpPort| SockAddr::from(SocketAddrV4::new(PTP_PRIMARY_MULTICAST, ports.number(p)));
    let ev_dest = mcast(UdpPort::Event);
    let gen_dest = mcast(UdpPort::General);
    let (mut fds_kind, mut fds) = poll_set(&sockets);

    while !shutdown.load(Ordering::Relaxed) {
        let now = hostclock::host_ns();
        if let Some(s) = take_pending(&ctx.shared) {
            let before = cfg.clone();
            apply_settings(&mut cfg, &s);
            log::info!(
                "ptp: settings changed: mode {} domain {} priority {}/{} announce interval \
                 2^{} s, delay request interval 2^{} s, announce receipt timeout {} \
                 unicast_replies {} markings {}",
                cfg.mode.as_str(),
                cfg.domain,
                cfg.priority1,
                cfg.priority2,
                cfg.log_announce_interval,
                cfg.log_min_delay_req_interval,
                cfg.announce_receipt_timeout,
                s.unicast_replies,
                s.qos.as_str()
            );
            // A change of markings or unicast_replies alone leaves the
            // port (and its leader selection) alone.
            if before != cfg {
                port.set_config(cfg.clone(), now);
            }
            if s.qos != ctx.qos {
                ctx.qos = s.qos;
                sockets.set_qos(s.qos);
            }
            if s.unicast_replies != ctx.unicast_replies {
                ctx.unicast_replies = s.unicast_replies;
                if let Some((ip, _)) = ctx.open {
                    sockets.set_interface_pair(s.unicast_replies, ip, ports, ctx.qos);
                }
                (fds_kind, fds) = poll_set(&sockets);
            }
            ctx.shared.publish_socket_tos(sockets.socket_tos());
        }
        port.on_tick(now);

        // Transmit everything queued (including Follow_Ups queued by
        // on_tx_timestamp).
        while let Some(o) = port.pop_outgoing() {
            let sock = match o.port {
                UdpPort::Event => &sockets.event,
                UdpPort::General => &sockets.general,
            };
            let dest = match o.dest {
                Destination::Multicast => match o.port {
                    UdpPort::Event => ev_dest.clone(),
                    UdpPort::General => gen_dest.clone(),
                },
                Destination::Unicast(ip) => {
                    SockAddr::from(SocketAddrV4::new(ip, ports.number(o.port)))
                }
            };
            // Software transmit timestamp, bracketed: a send that took
            // unusually long gives an uncertain time; a Delay_Req's is not
            // used, a Sync's Follow_Up carries the middle (SPEC 6).
            let before = hostclock::host_ns();
            let res = sock.send_to(&o.bytes, &dest);
            let after = hostclock::host_ns();
            if let Err(e) = res {
                log::debug!("ptp: send {:?} failed: {e}", o.msg_type);
            }
            if o.want_tx_timestamp {
                let slow = |s: PtpStats| s.tx_timestamp_rejected + s.tx_sync_slow;
                let before_count = slow(port.stats());
                port.on_tx_timestamp_window(o.seq_id, o.msg_type, before, after);
                if slow(port.stats()) > before_count {
                    log::debug!(
                        "ptp: {:?} {} send took {} us; {}",
                        o.msg_type,
                        o.seq_id,
                        after.saturating_sub(before) / 1_000,
                        if o.msg_type == MessageType::Sync {
                            "its Follow_Up carries the middle of the send"
                        } else {
                            "its timestamp is not used"
                        }
                    );
                }
            }
        }

        // Publish the anchor.
        let now = hostclock::host_ns();
        let map = port.time_map();
        if now >= next_publish || map.role != last_role || map.locked != last_locked {
            let upd = ctx.clock.update(now, &map);
            if upd.stepped {
                media_steps += 1;
                log::warn!(
                    "clock: stepped by {:.3} ms (epoch {})",
                    upd.error_ns / 1e6,
                    upd.anchor.epoch
                );
            }
            if map.role != last_role || map.locked != last_locked {
                log::info!(
                    "ptp: role {} locked {} gm {}",
                    map.role.api_str(),
                    map.locked,
                    map.gm_identity
                );
            }
            let st = port_status(&port, &map, &cfg, &upd, media_steps, now, rx_ts);
            publish(header, &upd, &ctx.shared, st);
            last_role = map.role;
            last_locked = map.locked;
            next_publish = now + PUBLISH_PERIOD_NS;
        }

        // Wait for traffic.
        let deadline = port.next_deadline().min(next_publish);
        let timeout_ms = (deadline.saturating_sub(now) / 1_000_000).clamp(1, 10) as libc::c_int;
        for f in fds.iter_mut() {
            f.revents = 0;
        }
        // SAFETY: `fds` holds fds.len() initialised pollfds.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if n <= 0 {
            continue;
        }
        let offset = hostclock::realtime_ns() as i64 - hostclock::host_ns() as i64;
        for (pfd, &(_, kind)) in fds.iter().zip(fds_kind.iter()) {
            if pfd.revents & libc::POLLIN == 0 {
                continue;
            }
            for _ in 0..64 {
                let info = match net::recv_with_info(pfd.fd, &mut buf) {
                    Ok(info) => info,
                    Err(_) => break,
                };
                // Prefer the kernel's host-clock timestamp (macOS
                // SO_TIMESTAMP_MONOTONIC), then its CLOCK_REALTIME one.
                let rx_host = match (info.host_ns, info.realtime_ns) {
                    (Some(h), _) => {
                        rx_ts = "monotonic";
                        h
                    }
                    (None, Some(rt)) => {
                        rx_ts = "realtime";
                        net::realtime_to_host_ns(rt, offset)
                    }
                    (None, None) => {
                        rx_ts = "user";
                        hostclock::host_ns()
                    }
                };
                let data = &buf[..info.len];
                match kind {
                    UdpPort::Event => port.on_event_message(data, rx_host),
                    UdpPort::General => port.on_general_message(data, rx_host, *info.src.ip()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {

    fn iface(
        name: &str,
        mac: Option<[u8; 6]>,
        loopback: bool,
        up: bool,
    ) -> crate::netif::NetInterface {
        crate::netif::NetInterface {
            name: name.into(),
            ipv4: Some(Ipv4Addr::new(10, 0, 0, 1)),
            mac,
            up,
            running: up,
            loopback,
            multicast: true,
            wireless: false,
        }
    }

    /// 1588 audit F9: the identity falls back to another interface's MAC,
    /// then to the persisted random identity, so it stays the same across
    /// restarts.
    #[test]
    fn clock_identity_fallbacks() {
        let en0 = iface("en0", Some([0x00, 0x1D, 0xC1, 1, 2, 3]), false, true);
        let en5 = iface("en5", Some([0x00, 0x1D, 0xC1, 4, 5, 6]), false, false);
        let utun = iface("utun3", None, false, true);
        let lo = iface("lo0", None, true, true);
        let all = vec![en5.clone(), lo.clone(), en0.clone(), utun.clone()];
        let saved = ClockIdentity([0x02, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(
            choose_clock_identity(&en0, &all, Some(saved)).unwrap(),
            (
                ClockIdentity([0x00, 0x1D, 0xC1, 0xFF, 0xFE, 1, 2, 3]),
                IdentitySource::InterfaceMac
            )
        );
        // A tunnel without a MAC borrows an up interface's MAC.
        assert_eq!(
            choose_clock_identity(&utun, &all, Some(saved)).unwrap(),
            (
                ClockIdentity([0x00, 0x1D, 0xC1, 0xFF, 0xFE, 1, 2, 3]),
                IdentitySource::OtherMac("en0".into())
            )
        );
        // Loopback never borrows: the persisted identity, every start.
        assert_eq!(
            choose_clock_identity(&lo, &all, Some(saved)).unwrap(),
            (saved, IdentitySource::Persisted)
        );
        // No MAC anywhere: a new random one the first time, which the
        // engine saves; the next start gets it back.
        let (id, src) = choose_clock_identity(&utun, &[utun.clone(), lo.clone()], None).unwrap();
        assert_eq!(src, IdentitySource::NewRandom);
        assert!(id.is_local_random());
        assert_eq!(
            choose_clock_identity(&utun, &[utun.clone(), lo.clone()], Some(id)).unwrap(),
            (id, IdentitySource::Persisted)
        );
    }

    use super::*;

    fn map(ref_host: u64, ref_ptp: u64, ratio: f64) -> TimeMap {
        let mut m = freerun_map(0, 0, ClockIdentity([1; 8]));
        m.ref_host_ns = ref_host;
        m.ref_ptp_ns = ref_ptp;
        m.freq_ratio = ratio;
        m
    }

    const PTP0: u64 = 1_765_000_000_000_000_000; // ~2025 in TAI ns

    #[test]
    fn clock_warnings() {
        let id = ClockIdentity([1; 8]);
        let mut st = ClockStatus::initial(PtpMode::Auto, id, None);
        assert!(st.ptp_enabled);
        assert!(st.warnings().is_empty());
        st.role = PtpRole::Follower;
        st.delay_missing = true;
        let w = st.warnings();
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("no delay measurement yet"), "{w:?}");
        st.sync_lost = true;
        assert!(st.warnings()[0].contains("stopped sending time messages"));
        st.role = PtpRole::Leader;
        st.leader_conflict = Some(ForeignMasterInfo {
            port_identity: "x".into(),
            gm_identity: id,
            priority1: 128,
            clock_class: 248,
            priority2: 128,
            ip: None,
            qualified: true,
            current: true,
        });
        assert_eq!(
            st.warnings(),
            ["Another clock leader is on the network. Set Clock role to Automatic."]
        );
        // Auto mode with a priority1 that beats Dante's default.
        let mut low = ClockStatus::initial(PtpMode::Auto, id, None);
        low.priority1 = 100;
        assert_eq!(
            low.warnings(),
            [
                "Clock priority 1 is set to 100, below 128, so this Mac may take over as clock \
              leader from Dante devices. Use 250 unless every device is EtherAudio."
            ]
        );
        low.priority1 = 128;
        assert!(low.warnings().is_empty());
        low.priority1 = 1;
        low.mode = PtpMode::Follower;
        assert!(low.warnings().is_empty(), "a follower never leads");
        let off = ClockStatus::initial(PtpMode::Auto, id, Some("why.".into()));
        assert!(!off.ptp_enabled);
        assert_eq!(off.warnings(), ["PTP is off: why."]);
        for w in st.warnings().iter().chain(off.warnings().iter()) {
            assert!(!w.contains('\u{2014}'));
        }
    }

    #[test]
    fn open_error_reasons() {
        let e = PtpOpenError {
            port: 319,
            error: std::io::Error::from(std::io::ErrorKind::AddrInUse),
        };
        assert_eq!(
            e.reason(),
            "UDP port 319 is in use by another program (Dante Virtual Soundcard?). EtherAudio \
             tries again every 5 seconds, and clock settings apply when it starts."
        );
        let e = PtpOpenError {
            port: 320,
            error: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        };
        assert!(e.reason().contains("UDP port 320"));
    }

    /// An older wildcard `SO_REUSEPORT` socket on the event port (standing
    /// in for Dante Virtual Soundcard), and a free port for the general one.
    fn older_wildcard_socket() -> (Socket, PtpPorts) {
        let older = {
            let s =
                socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).unwrap();
            s.set_reuse_address(true).unwrap();
            s.set_reuse_port(true).unwrap();
            s.bind(&SockAddr::from(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)))
                .unwrap();
            s.set_nonblocking(true).unwrap();
            s
        };
        let event = older.local_addr().unwrap().as_socket().unwrap().port();
        let general = {
            // The other port of the pair is any free port.
            let p = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
            p.local_addr().unwrap().port()
        };
        (older, PtpPorts { event, general })
    }

    /// Sends `n` unicast datagrams to 127.0.0.1:`port`.
    fn send_unicast(port: u16, n: usize) {
        let tx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        for _ in 0..n {
            tx.send_to(b"unicast", ("127.0.0.1", port)).unwrap();
        }
    }

    /// Waits until `n` datagrams have arrived on `s` or 5 s have passed,
    /// and returns how many arrived (more than `n` if extra ones were
    /// already there). A fixed short wait was not always enough while the
    /// whole workspace's tests ran in parallel. Once the expected socket
    /// has all `n`, the others' counts are final: each datagram goes to
    /// one socket.
    fn wait_count(s: &Socket, n: usize) -> usize {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut got = 0;
        loop {
            got += count(s);
            if got >= n || std::time::Instant::now() >= deadline {
                return got;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn count(s: &Socket) -> usize {
        let mut buf = [0u8; 64];
        let mut n = 0;
        while net::recv_with_info(s.as_raw_fd(), &mut buf).is_ok() {
            n += 1;
        }
        n
    }

    /// By default (no `ptp.unicast_replies`) EtherAudio opens only the
    /// wildcard pair, so a program that bound the port first (Dante Virtual
    /// Soundcard) keeps getting the unicast PTP sent to this Mac.
    #[test]
    fn older_wildcard_socket_keeps_unicast_by_default() {
        let (older, ports) = older_wildcard_socket();
        let ptp = PtpSockets::open(Ipv4Addr::LOCALHOST, ports, QosProfile::Aes67).unwrap();
        assert!(!ptp.has_interface_pair());
        send_unicast(ports.event, 5);
        assert_eq!(wait_count(&older, 5), 5);
        assert_eq!(count(&ptp.event), 0);
    }

    /// Fix 2, with `ptp.unicast_replies`: the interface-address socket gets
    /// unicast datagrams even when another wildcard socket on the port is
    /// older (which then gets none: the cost SPEC 6 describes); multicast
    /// still arrives on the wildcard socket only. Closing the pair gives
    /// unicast back to the older socket.
    #[test]
    fn interface_socket_gets_unicast_whatever_the_bind_order() {
        let (older, ports) = older_wildcard_socket();
        let mut ptp = PtpSockets::open(Ipv4Addr::LOCALHOST, ports, QosProfile::Aes67).unwrap();
        ptp.set_interface_pair(true, Ipv4Addr::LOCALHOST, ports, QosProfile::Aes67);
        assert!(ptp.has_interface_pair());
        send_unicast(ports.event, 5);
        let uc = ptp.event_unicast.as_ref().expect("interface socket");
        assert_eq!(wait_count(uc, 5), 5);
        assert_eq!(count(&older), 0);
        assert_eq!(count(&ptp.event), 0);
        ptp.set_interface_pair(false, Ipv4Addr::LOCALHOST, ports, QosProfile::Aes67);
        assert!(!ptp.has_interface_pair());
        send_unicast(ports.event, 3);
        assert_eq!(wait_count(&older, 3), 3);
    }

    /// SPEC 6, 7.9: the PTP sockets are opened with the markings of the
    /// profile, the interface pair follows them, and a change applies to
    /// every open socket in place.
    #[test]
    fn ptp_markings_follow_the_profile() {
        let (_older, ports) = older_wildcard_socket();
        let mut ptp = PtpSockets::open(Ipv4Addr::LOCALHOST, ports, QosProfile::DanteCs7).unwrap();
        let t = ptp.socket_tos();
        assert_eq!((t.event, t.general), (Some(0xE0), Some(0xB8)));
        assert_eq!((t.event_unicast, t.general_unicast), (None, None));
        ptp.set_interface_pair(true, Ipv4Addr::LOCALHOST, ports, QosProfile::DanteCs7);
        let t = ptp.socket_tos();
        assert_eq!(
            (t.event_unicast, t.general_unicast),
            (Some(0xE0), Some(0xB8))
        );
        ptp.set_qos(QosProfile::Aes67);
        assert_eq!(
            ptp.socket_tos(),
            PtpSocketTos {
                event: Some(0xB8),
                general: Some(0xB8),
                event_unicast: Some(0xB8),
                general_unicast: Some(0xB8),
            }
        );
        ptp.set_qos(QosProfile::DanteCs7);
        assert_eq!(ptp.socket_tos().event_unicast, Some(0xE0));
        assert_eq!(QosProfile::Aes67.tos().ptp_event, ea_core::ptp::PTP_IP_TOS);
    }

    #[test]
    fn freerun_is_realtime_plus_tai() {
        let m = freerun_map(1_000, 5_000, ClockIdentity([0; 8]));
        assert_eq!(m.host_to_ptp(1_000), 6_000 + 37_000_000_000);
        assert_eq!(m.host_to_ptp(2_000), 7_000 + 37_000_000_000);
        assert!(!m.locked);
    }

    #[test]
    fn freerun_matches_ptp_port_free_run() {
        // SPEC 3.1 / 6: the engine's free-run clock and the PTP port's own
        // clock (what leader mode announces) are both REALTIME + 37 s TAI,
        // so starting to lead or follow causes no step.
        let id = ClockIdentity([2; 8]);
        let realtime_offset = 1_765_000_000_000_000_000i64;
        let now = 123_456_789u64;
        let engine = freerun_map(now, realtime_offset, id);
        let port =
            ea_core::ptp::PtpPort::new(ea_core::ptp::PtpConfig::new(id, realtime_offset), now);
        for t in [now, now + 1_000_000_000, now + 3_600_000_000_000] {
            assert_eq!(
                engine.host_to_ptp(t),
                port.time_map().host_to_ptp(t),
                "t={t}"
            );
        }
    }

    #[test]
    fn initial_anchor_matches_ptp() {
        let m = map(10_000_000, PTP0, 1.0);
        let c = MediaClock::new(10_000_000, &m, 3);
        assert_eq!(c.anchor().epoch, 3);
        assert!(c.error_samples(10_000_000, &m).abs() < 1e-3);
        assert!(c.error_samples(990_000_000, &m).abs() < 1e-3);
        let expect = ea_core::clock::media_from_ptp_ns(m.host_to_ptp(500_000_000));
        let got = c.anchor().media_at_u64(500_000_000);
        assert!(expect.abs_diff(got) <= 1);
    }

    #[test]
    fn noisy_rate_is_smoothed_and_continuous() {
        // PTP map with a true rate 1 + 80 ppm, re-anchored every 50 ms with
        // ±100 ppm of rate noise (as from a jittery servo) but continuous.
        let true_ratio = 1.0 + 80e-6;
        let mut m = map(0, PTP0, true_ratio);
        let mut c = MediaClock::new(0, &m, 0);
        let mut rng = 12345u64;
        let mut max_disc: f64 = 0.0;
        let mut max_err_late: f64 = 0.0;
        for i in 1..=400u64 {
            let now = i * PUBLISH_PERIOD_NS;
            // Continuous re-anchor of the PTP map with a noisy rate.
            let ptp_now = m.host_to_ptp(now);
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let noise = ((rng >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 2e-4;
            m.ref_host_ns = now;
            m.ref_ptp_ns = ptp_now;
            m.freq_ratio = true_ratio + noise;
            let prev = c.anchor();
            let upd = c.update(now, &m);
            assert!(!upd.stepped);
            assert_eq!(upd.anchor.epoch, 0);
            max_disc = max_disc.max(prev.continuity_error_ns(&upd.anchor, now).abs());
            if i > 200 {
                max_err_late = max_err_late.max(upd.error_ns.abs());
            }
        }
        assert!(max_disc < 1000.0, "discontinuity {max_disc} ns");
        // The phase error stays bounded by the PTP map noise integrated
        // over one period (±100 ppm × 50 ms = ±5 µs).
        assert!(max_err_late < 20_000.0, "late error {max_err_late} ns");
    }

    #[test]
    fn converges_after_small_offset() {
        let m = map(0, PTP0, 1.0);
        let mut c = MediaClock::new(0, &m, 0);
        // Shift PTP by +400 µs: below the step threshold, so it is slewed.
        let shifted = map(0, PTP0 + 400_000, 1.0);
        let first = c.update(PUBLISH_PERIOD_NS, &shifted);
        assert!(!first.stepped);
        assert!((first.error_ns + 400_000.0).abs() < 50.0);
        let mut last = first;
        for i in 2..=200 {
            last = c.update(i * PUBLISH_PERIOD_NS, &shifted);
        }
        assert!(last.error_ns.abs() < 1_000.0, "{}", last.error_ns);
    }

    #[test]
    fn steps_on_large_offset() {
        let m = map(0, PTP0, 1.0);
        let mut c = MediaClock::new(0, &m, 5);
        let jumped = map(0, PTP0 + 5_000_000, 1.0);
        let upd = c.update(PUBLISH_PERIOD_NS, &jumped);
        assert!(upd.stepped);
        assert_eq!(upd.anchor.epoch, 6);
        assert!(c.error_samples(PUBLISH_PERIOD_NS, &jumped).abs() < 1e-3);
    }
}
