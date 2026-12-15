// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The network check (SPEC 7.9): findings with a severity and a fix in
//! plain words, from what the `ea-netguard` thread gathers. Pure: no
//! sockets, no OS calls, fake time.
//!
//! - [`PtpHistory`] turns the PTP counters into "in the last hour" numbers
//!   (late clock messages ignored, steps outside clock acquisition) and
//!   notes when the leader's time messages stopped.
//! - [`RxStopTracker`] notes receive streams that stopped while their
//!   source was still announced, and how long after they started.
//! - [`findings`] builds the list, worst first; [`surfaced`] picks the
//!   ones for the status warnings (at most 3).

use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;

use crate::igmp::{OffReason, QuerierStatus, RefreshState};
use crate::netinfo::{self, Duplex, FirewallFacts, FirewallState, IfFacts, IfKind, UsbInfo};
use crate::qos::{self, QosProfile};

const S: u64 = 1_000_000_000;
const MIN: u64 = 60 * S;
const HOUR: u64 = 3600 * S;

/// How bad a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Ok,
    Info,
    Warn,
    Bad,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Ok => "ok",
            Severity::Info => "info",
            Severity::Warn => "warn",
            Severity::Bad => "bad",
        }
    }
}

/// One result of the network check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub id: &'static str,
    pub severity: Severity,
    pub title: String,
    pub fix: Option<String>,
    /// Shown in the status warnings when it is a warning or worse.
    pub surface: bool,
}

fn finding(id: &'static str, severity: Severity, title: String, fix: Option<&str>) -> Finding {
    Finding {
        id,
        severity,
        title,
        fix: fix.map(str::to_owned),
        surface: false,
    }
}

impl Finding {
    fn surfaced(mut self) -> Finding {
        self.surface = true;
        self
    }
}

/// The status warnings: surfaced findings that are warnings or worse,
/// worst first, at most 3, each "title fix".
pub fn surfaced(f: &[Finding]) -> Vec<String> {
    f.iter()
        .filter(|f| f.surface && f.severity >= Severity::Warn)
        .take(3)
        .map(|f| match &f.fix {
            Some(x) => format!("{} {x}", f.title),
            None => f.title.clone(),
        })
        .collect()
}

// --------------------------------------------------------------- PTP

/// The clock state the netguard thread samples every second.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PtpSample {
    pub enabled: bool,
    pub follower: bool,
    pub locked: bool,
    /// `PtpStats::outliers_ignored`.
    pub outliers: u64,
    pub steps: u64,
    pub master_changes: u64,
    pub sync_lost: bool,
    pub delay_missing: bool,
    /// Leader mode with a better leader on the network.
    pub leader_conflict: bool,
    /// Distinct clock leaders (grandmaster identities) announcing,
    /// qualified ones that have not timed out only.
    pub leaders: Vec<String>,
}

/// The leader's time messages stopped while following.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncStop {
    pub at_ns: u64,
    /// Since following (or the last recovery) began.
    pub after_follow_ns: u64,
    pub recovered_ns: Option<u64>,
}

/// Steps within this time after the first lock (since start or a new
/// leader) are part of clock acquisition and not counted.
const ACQUIRE_GRACE_NS: u64 = 60 * S;
/// A stop this long after start is typical of a switch whose multicast
/// membership timed out (IGMP snooping without a querier, 125 to 260 s,
/// plus margin).
const SNOOP_MIN_NS: u64 = 90 * S;
const SNOOP_MAX_NS: u64 = 330 * S;

/// Two leaders must announce together this long before it is reported.
const TWO_LEADERS_NS: u64 = 10 * S;

fn snooping_timed(after_ns: u64) -> bool {
    (SNOOP_MIN_NS..=SNOOP_MAX_NS).contains(&after_ns)
}

/// Per-minute history of the PTP counters (the last hour).
#[derive(Debug, Default)]
pub struct PtpHistory {
    start_ns: Option<u64>,
    /// (minute number, outliers, steps).
    minutes: VecDeque<(u64, u64, u64)>,
    last: Option<(u64, u64, u64)>,
    acquiring: bool,
    grace_until_ns: u64,
    following_since_ns: Option<u64>,
    was_lost: bool,
    stops: VecDeque<SyncStop>,
    /// Since when more than one leader announces.
    two_leaders_since_ns: Option<u64>,
}

/// The PTP part of the check.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PtpSummary {
    pub enabled: bool,
    pub outliers_last_hour: u64,
    pub steps_last_hour: u64,
    /// Minutes of history behind the numbers (at most 60).
    pub window_min: u64,
    pub delay_missing: bool,
    pub sync_lost: bool,
    pub leader_conflict: bool,
    pub leaders: Vec<String>,
    /// More than one leader has announced for [`TWO_LEADERS_NS`]: a
    /// normal handover (the old leader stops, the new one starts) is not
    /// reported.
    pub two_leaders: bool,
    /// Stops in the last hour, and an ongoing one.
    pub sync_stops: Vec<SyncStop>,
}

impl PtpHistory {
    pub fn new() -> Self {
        PtpHistory {
            acquiring: true,
            ..PtpHistory::default()
        }
    }

    pub fn update(&mut self, now: u64, s: &PtpSample) {
        self.start_ns.get_or_insert(now);
        if s.leaders.len() > 1 {
            self.two_leaders_since_ns.get_or_insert(now);
        } else {
            self.two_leaders_since_ns = None;
        }
        let (d_out, d_steps) = match self.last {
            Some((o, st, mc)) => {
                if s.master_changes != mc {
                    self.acquiring = true;
                }
                // A counter that went back (PTP restarted) counts from 0.
                let d = |new: u64, old: u64| if new >= old { new - old } else { new };
                (d(s.outliers, o), d(s.steps, st))
            }
            None => (0, 0),
        };
        self.last = Some((s.outliers, s.steps, s.master_changes));
        if !s.enabled || !s.follower {
            self.acquiring = true;
        }
        let counted_steps = if self.acquiring || now < self.grace_until_ns {
            0
        } else {
            d_steps
        };
        if self.acquiring && s.follower && s.locked {
            self.acquiring = false;
            self.grace_until_ns = now + ACQUIRE_GRACE_NS;
        }
        let minute = now / MIN;
        match self.minutes.back_mut() {
            Some((m, o, st)) if *m == minute => {
                *o += d_out;
                *st += counted_steps;
            }
            _ => self.minutes.push_back((minute, d_out, counted_steps)),
        }
        while self
            .minutes
            .front()
            .is_some_and(|(m, _, _)| *m + 60 <= minute)
        {
            self.minutes.pop_front();
        }

        // The leader's time messages stopping while following.
        let following = s.enabled && s.follower;
        if !following {
            self.following_since_ns = None;
            self.was_lost = false;
        } else {
            if s.sync_lost && !self.was_lost {
                if let Some(f) = self.following_since_ns {
                    self.stops.push_back(SyncStop {
                        at_ns: now,
                        after_follow_ns: now - f,
                        recovered_ns: None,
                    });
                }
            }
            if !s.sync_lost {
                if self.was_lost {
                    if let Some(st) = self.stops.back_mut().filter(|st| st.recovered_ns.is_none()) {
                        st.recovered_ns = Some(now);
                    }
                    self.following_since_ns = Some(now);
                }
                self.following_since_ns.get_or_insert(now);
            }
            self.was_lost = s.sync_lost;
        }
        while self.stops.len() > 20
            || self
                .stops
                .front()
                .is_some_and(|st| st.recovered_ns.is_some() && now - st.at_ns > HOUR)
        {
            self.stops.pop_front();
        }
    }

    pub fn summary(&self, now: u64, s: &PtpSample) -> PtpSummary {
        let minute = now / MIN;
        let recent = self.minutes.iter().filter(|(m, _, _)| m + 60 > minute);
        let (o, st) = recent.fold((0, 0), |(a, b), (_, o, s)| (a + o, b + s));
        let window_min = self
            .start_ns
            .map(|t| (now - t).div_ceil(MIN).clamp(1, 60))
            .unwrap_or(0);
        PtpSummary {
            enabled: s.enabled,
            outliers_last_hour: o,
            steps_last_hour: st,
            window_min,
            delay_missing: s.delay_missing,
            sync_lost: s.sync_lost,
            leader_conflict: s.leader_conflict,
            leaders: s.leaders.clone(),
            two_leaders: s.leaders.len() > 1
                && self
                    .two_leaders_since_ns
                    .is_some_and(|t| now.saturating_sub(t) >= TWO_LEADERS_NS),
            sync_stops: self
                .stops
                .iter()
                .filter(|x| x.recovered_ns.is_none() || now - x.at_ns <= HOUR)
                .copied()
                .collect(),
        }
    }
}

// --------------------------------------------------------------- receive

/// One subscription as the netguard thread samples it every second.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RxSample {
    /// Subscription id (`"{source key}#{part}"`).
    pub id: String,
    pub name: String,
    /// The multicast group, None for unicast.
    pub group: Option<Ipv4Addr>,
    /// The source is announced (SAP), or was added by SDP (it is never
    /// announced, so it counts as announced while it is routed).
    pub announced: bool,
    /// The source was added by SDP (never announced).
    pub manual: bool,
    /// When its receive socket was made (host ns).
    pub created_ns: u64,
    /// Last accepted packet (host ns, 0 = never).
    pub last_rx_ns: u64,
}

/// A receive stream that stopped while its source was still announced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RxStop {
    pub id: String,
    pub name: String,
    pub group: Option<Ipv4Addr>,
    /// The last packet.
    pub at_ns: u64,
    /// Since the stream started (None when the start was not seen).
    pub after_start_ns: Option<u64>,
    /// The source was added by SDP: it is never announced.
    pub manual: bool,
    pub recovered_ns: Option<u64>,
    /// The source then went away (its device was probably turned off).
    pub source_gone: bool,
}

impl RxStop {
    /// The timing of a switch that forgets multicast after a few minutes.
    pub fn snooping_timed(&self) -> bool {
        self.group.is_some() && self.after_start_ns.is_some_and(snooping_timed)
    }
}

/// A stream counts as receiving while its last packet is this recent.
const RECEIVING_NS: u64 = 2 * S;
/// A stream seen receiving this soon after its socket was made started
/// while the tracker watched.
const FRESH_NS: u64 = 5 * S;
const MAX_STOPS: usize = 20;

#[derive(Debug, Default)]
struct SubTrack {
    receiving: bool,
    run_start_ns: Option<u64>,
    /// The receive socket the track is about (`RxSample::created_ns`).
    created_ns: u64,
}

/// Notes receive streams that stop (SPEC 7.9).
#[derive(Debug, Default)]
pub struct RxStopTracker {
    subs: HashMap<String, SubTrack>,
    stops: VecDeque<RxStop>,
}

impl RxStopTracker {
    pub fn update(&mut self, now: u64, samples: &[RxSample]) {
        for s in samples {
            let receiving = s.last_rx_ns != 0 && now.saturating_sub(s.last_rx_ns) < RECEIVING_NS;
            let first = !self.subs.contains_key(&s.id);
            let t = self.subs.entry(s.id.clone()).or_default();
            if !first && t.created_ns != s.created_ns {
                // A new receive socket for the same subscription (the
                // source's address, port or format changed): a new run,
                // not a stop.
                t.receiving = false;
                t.run_start_ns = None;
            }
            t.created_ns = s.created_ns;
            if receiving && !t.receiving {
                t.run_start_ns = if !first || now.saturating_sub(s.created_ns) <= FRESH_NS {
                    Some(now)
                } else {
                    None
                };
                if let Some(open) = self
                    .stops
                    .iter_mut()
                    .rev()
                    .find(|x| x.id == s.id && x.recovered_ns.is_none() && !x.source_gone)
                {
                    open.recovered_ns = Some(now);
                }
            } else if !receiving && t.receiving && s.announced && s.last_rx_ns != 0 {
                self.stops.push_back(RxStop {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    group: s.group,
                    at_ns: s.last_rx_ns,
                    after_start_ns: t.run_start_ns.map(|r| s.last_rx_ns.saturating_sub(r)),
                    manual: s.manual,
                    recovered_ns: None,
                    source_gone: false,
                });
            }
            t.receiving = receiving;
            if !s.announced {
                self.gone(&s.id);
            }
        }
        let ids: Vec<String> = self
            .subs
            .keys()
            .filter(|k| !samples.iter().any(|s| &s.id == *k))
            .cloned()
            .collect();
        for id in ids {
            self.subs.remove(&id);
            self.gone(&id);
        }
        while self.stops.len() > MAX_STOPS
            || self
                .stops
                .front()
                .is_some_and(|x| now.saturating_sub(x.at_ns) > 24 * HOUR)
        {
            self.stops.pop_front();
        }
    }

    fn gone(&mut self, id: &str) {
        for x in self.stops.iter_mut() {
            if x.id == id && x.recovered_ns.is_none() {
                x.source_gone = true;
            }
        }
    }

    /// The stops of the last 24 hours, oldest first.
    pub fn stops(&self) -> Vec<RxStop> {
        self.stops.iter().cloned().collect()
    }
}

// --------------------------------------------------------------- findings

/// The raw IGMP sockets as the check sees them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawView<'a> {
    Starting,
    Ok,
    Unavailable(&'a str),
}

/// Everything the check looks at.
pub struct CheckInput<'a> {
    pub now_ns: u64,
    pub iface: &'a IfFacts,
    /// EtherAudio sends or receives multicast audio.
    pub multicast_active: bool,
    /// EtherAudio receives multicast audio.
    pub multicast_rx: bool,
    pub raw: RawView<'a>,
    pub querier: Option<&'a QuerierStatus>,
    /// No querier anywhere (EtherAudio is the querier, or none was heard
    /// for a full listen period).
    pub querierless: bool,
    pub refresh: Option<RefreshState>,
    pub qos: QosProfile,
    /// None until the first check.
    pub firewall: Option<&'a FirewallFacts>,
    pub ptp: &'a PtpSummary,
    pub rx_stops: &'a [RxStop],
    /// Routed sources whose clock leader is not this Mac's.
    pub other_clock_sources: &'a [String],
    /// Measured traffic on the interface, Mbit/s.
    pub rx_mbps: Option<f64>,
    pub tx_mbps: Option<f64>,
}

/// A multicast load above this share of the link while EtherAudio is the
/// querier gets a warning (a querier's port gets every group).
const QUERIER_LOAD_SHARE: f64 = 0.3;

/// A link speed in plain words: "1 Gbit/s", "2.5 Gbit/s", "100 Mbit/s".
fn mbps_text(m: u64) -> String {
    if m >= 1000 && m % 1000 == 0 {
        format!("{} Gbit/s", m / 1000)
    } else if m >= 1000 {
        format!("{} Gbit/s", m as f64 / 1000.0)
    } else {
        format!("{m} Mbit/s")
    }
}
/// Traffic above this share of a slow link makes the slow link bad.
const SLOW_LINK_BUSY_SHARE: f64 = 0.5;
/// Late clock messages ignored in an hour: above this a warning, above
/// [`OUTLIERS_INFO`] a note.
const OUTLIERS_WARN: u64 = 60;
const OUTLIERS_INFO: u64 = 5;

/// How a USB Ethernet adapter talks to macOS (Audinate, "DVS: USB Ethernet
/// Adaptor Choice for macOS Systems"): CDC-ECM sends every packet through
/// kernel space twice and user space once, CDC-NCM through kernel space
/// once. Most 1 Gbit/s adapters (Realtek RTL8153) are ECM only; 2.5 Gbit/s
/// adapters with the RTL8156 use NCM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbModel {
    Ecm,
    Ncm,
    Unknown,
}

/// The model from the driver name (`AppleUserECM`, `AppleUserNCM`,
/// `com.apple.driver.usb.cdc.ncm`, ...), else from the Realtek chip id.
pub fn usb_model(driver: Option<&str>, u: &UsbInfo) -> UsbModel {
    let d = driver.unwrap_or("").to_ascii_lowercase();
    if d.contains("ncm") {
        return UsbModel::Ncm;
    }
    if d.contains("ecm") {
        return UsbModel::Ecm;
    }
    match (u.vendor_id, u.product_id) {
        (Some(0x0bda), Some(0x8153)) => UsbModel::Ecm,
        (Some(0x0bda), Some(0x8156)) => UsbModel::Ncm,
        _ => UsbModel::Unknown,
    }
}

/// "Realtek USB 10/100/1000 LAN (0bda:8153), USB 3 (5 Gbit/s)"; empty
/// when the adapter reports nothing.
fn usb_text(u: &UsbInfo) -> String {
    let mut name: Vec<String> = [u.vendor.clone(), u.product.clone()]
        .into_iter()
        .flatten()
        .collect();
    if let (Some(v), Some(p)) = (u.vendor_id, u.product_id) {
        name.push(format!("({v:04x}:{p:04x})"));
    }
    let mut parts = vec![name.join(" ")];
    if let Some(b) = u.link_bps {
        parts.push(netinfo::usb_speed_text(b));
    }
    parts.retain(|p| !p.is_empty());
    parts.join(", ")
}

/// "in the last hour" or "in the last 12 minutes".
fn window_text(min: u64) -> String {
    if min >= 60 {
        "in the last hour".into()
    } else if min == 1 {
        "in the last minute".into()
    } else {
        format!("in the last {min} minutes")
    }
}

fn minutes_seconds(ns: u64) -> String {
    let s = ns / S;
    match (s / 60, s % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

const SNOOPING_FIX: &str = "If it happens again a few minutes after audio starts, the switch \
    probably forgets multicast subscriptions: turn on the IGMP querier in one switch, or turn \
    IGMP snooping off. Also turn off filtering of unregistered multicast (Block Unknown \
    Multicast).";

/// The network check (SPEC 7.9), worst first.
pub fn findings(i: &CheckInput) -> Vec<Finding> {
    let mut out = Vec::new();
    interface_findings(i, &mut out);
    igmp_findings(i, &mut out);
    let t = i.qos.tos();
    out.push(finding(
        "qos_profile",
        Severity::Ok,
        format!(
            "Priority markings: {}, audio DSCP {}, {}.",
            i.qos.label(),
            qos::dscp(t.audio),
            if t.ptp_event == t.ptp_general {
                format!("clock DSCP {}", qos::dscp(t.ptp_event))
            } else {
                format!(
                    "clock DSCP {} (timing messages) and {} (others)",
                    qos::dscp(t.ptp_event),
                    qos::dscp(t.ptp_general)
                )
            }
        ),
        None,
    ));
    firewall_findings(i, &mut out);
    ptp_findings(i, &mut out);
    rx_findings(i, &mut out);
    if !i.other_clock_sources.is_empty() {
        out.push(finding(
            "sources_other_leader",
            Severity::Warn,
            format!(
                "Routed sources on a different clock leader: {}.",
                i.other_clock_sources.join(", ")
            ),
            Some("Their audio can click or drift. Put all devices on one clock leader."),
        ));
    }
    // Worst first; the catalogue order within a severity.
    out.sort_by_key(|f| std::cmp::Reverse(f.severity));
    out
}

fn interface_findings(i: &CheckInput, out: &mut Vec<Finding>) {
    let f = i.iface;
    match f.kind {
        IfKind::Loopback => {
            out.push(finding(
                "loopback",
                Severity::Info,
                "EtherAudio uses the loopback interface: audio stays on this Mac.".into(),
                None,
            ));
            return;
        }
        IfKind::WiFi => out.push(finding(
            "wifi",
            if i.multicast_active {
                Severity::Bad
            } else {
                Severity::Warn
            },
            format!("EtherAudio uses Wi-Fi ({}).", f.name),
            Some(
                "Wi-Fi delays and drops audio packets. Connect an Ethernet cable and choose \
                 that port.",
            ),
        )),
        IfKind::Bridge | IfKind::Virtual => out.push(
            finding(
                "virtual_iface",
                Severity::Warn,
                format!(
                    "EtherAudio uses {}, which is not a network adapter ({}).",
                    f.name,
                    f.kind.text().to_lowercase()
                ),
                Some("Choose the Ethernet port as the network interface."),
            )
            .surfaced(),
        ),
        _ => {}
    }
    if f.link.active == Some(false) {
        out.push(
            finding(
                "link_down",
                Severity::Bad,
                format!("The network link of {} is down.", f.name),
                Some("Check the cable and the switch port."),
            )
            .surfaced(),
        );
        return;
    }
    let wired = matches!(
        f.kind,
        IfKind::BuiltinEthernet | IfKind::Thunderbolt | IfKind::Usb | IfKind::Unknown
    );
    if wired {
        match f.link.speed_mbps {
            Some(m) if m < 1000 => {
                let busy = [i.rx_mbps, i.tx_mbps]
                    .into_iter()
                    .flatten()
                    .any(|t| t > m as f64 * SLOW_LINK_BUSY_SHARE);
                out.push(
                    finding(
                        "link_speed_low",
                        if busy { Severity::Bad } else { Severity::Warn },
                        format!("The network link runs at {m} Mbit/s, not 1 Gbit/s."),
                        Some(
                            "Use a cable, adapter and switch port that run at 1 Gbit/s. A slow \
                             link leaves little room for audio and clock messages.",
                        ),
                    )
                    .surfaced(),
                );
            }
            None if f.kind == IfKind::Usb => out.push(finding(
                "link_speed_unknown",
                Severity::Info,
                "The adapter does not report its link speed.".into(),
                Some("Check the switch port's light or settings for 1 Gbit/s."),
            )),
            _ => {}
        }
        if f.link.duplex == Some(Duplex::Half) {
            out.push(
                finding(
                    "half_duplex",
                    Severity::Bad,
                    "The network link runs at half duplex.".into(),
                    Some(
                        "Set the switch port to automatic speed and duplex, and replace the \
                         cable if it stays at half duplex.",
                    ),
                )
                .surfaced(),
            );
        }
        if f.eee == Some(true) {
            out.push(finding(
                "eee_on",
                Severity::Info,
                "Energy Efficient Ethernet (green Ethernet) is on for this link.".into(),
                Some("Turn it off on the switch port: it can delay clock messages."),
            ));
        }
    }
    if let Some(mtu) = f.link.mtu.filter(|m| *m < 1500) {
        out.push(
            finding(
                "mtu_small",
                Severity::Warn,
                format!("The interface MTU is {mtu}, below the standard 1500."),
                Some("Set the MTU of this interface back to 1500 (standard)."),
            )
            .surfaced(),
        );
    }
    if let Some(u) = &f.usb {
        out.push(finding(
            "usb_adapter",
            Severity::Info,
            match usb_text(u) {
                t if t.is_empty() => "USB Ethernet adapter.".to_owned(),
                t => format!("USB Ethernet adapter: {t}."),
            },
            Some(
                "USB adapters work, but some send packets in bursts. If audio drops out, try \
                 a built-in or Thunderbolt Ethernet port, or another adapter.",
            ),
        ));
        match usb_model(f.driver.as_deref(), u) {
            UsbModel::Ecm => {
                // Audinate: ignore it unless audio has problems. So it
                // reaches the banner only with late clock messages as
                // evidence.
                let f = finding(
                    "usb_ecm",
                    Severity::Warn,
                    "This USB adapter uses the slower ECM driver (most 1 Gbit/s adapters, \
                     Realtek RTL8153): packets take a longer path through macOS, which can \
                     delay clock messages and audio."
                        .into(),
                    Some(
                        "If audio drops out, use an adapter with the Realtek RTL8156 chip \
                         (2.5 Gbit/s, NCM driver), or a built-in or Thunderbolt Ethernet port. \
                         System Information > Ethernet shows the driver.",
                    ),
                );
                out.push(if i.ptp.outliers_last_hour > OUTLIERS_INFO {
                    f.surfaced()
                } else {
                    f
                });
            }
            UsbModel::Ncm => out.push(finding(
                "usb_ncm",
                Severity::Ok,
                "This USB adapter uses the NCM driver, the recommended kind for audio.".into(),
                None,
            )),
            UsbModel::Unknown => {}
        }
        if let Some(slow) = u.slowest_bps.filter(|b| *b <= 480_000_000) {
            const USB3: &str = "Plug it straight into a USB 3 or Thunderbolt port on the Mac, \
                not through a USB 2 port or hub.";
            match f.link.speed_mbps {
                Some(m) if m >= 1000 => out.push(
                    finding(
                        "usb2_port",
                        Severity::Warn,
                        format!(
                            "The USB Ethernet adapter runs at {}, slower than its {} network \
                             link.",
                            netinfo::usb_speed_text(slow),
                            mbps_text(m)
                        ),
                        Some(USB3),
                    )
                    .surfaced(),
                ),
                // The link speed is not reported (many USB adapters):
                // only a 1 Gbit/s link would be held back.
                None => out.push(finding(
                    "usb2_port",
                    Severity::Info,
                    format!(
                        "The USB Ethernet adapter runs at {}. That may be slower than its \
                         network link (the adapter does not report the link speed).",
                        netinfo::usb_speed_text(slow)
                    ),
                    Some(USB3),
                )),
                Some(_) => {}
            }
        }
        if u.hubs > 0 {
            out.push(finding(
                "usb_hub",
                Severity::Info,
                format!(
                    "The USB Ethernet adapter is connected through {} USB hub{} (a dock \
                     counts).",
                    u.hubs,
                    if u.hubs == 1 { "" } else { "s" }
                ),
                Some("If audio drops out, plug the adapter straight into the Mac."),
            ));
        }
    }
}

fn off_short(r: OffReason) -> &'static str {
    match r {
        OffReason::Setting => "the backup querier is turned off in the settings",
        OffReason::RawUnavailable => "it cannot send IGMP messages here",
        OffReason::LinkSlow(_) => "the link is slower than 1 Gbit/s",
        OffReason::HalfDuplex => "the link runs at half duplex",
        OffReason::LinkUnknown => "the link speed is not reported",
        OffReason::LinkDown => "the link is down",
        OffReason::OtherQuerierSeen => "another querier was heard here in the last 24 hours",
        OffReason::CannotHear => "it could not confirm that it hears other devices",
        OffReason::WiFi => "it does not act as querier on Wi-Fi",
        OffReason::Loopback | OffReason::NoMulticastAudio => "it is not needed",
    }
}

fn igmp_findings(i: &CheckInput, out: &mut Vec<Finding>) {
    if i.iface.kind == IfKind::Loopback {
        return;
    }
    let wired = i.iface.kind != IfKind::WiFi;
    if let RawView::Unavailable(reason) = i.raw {
        out.push(finding(
            "igmp_unavailable",
            if i.multicast_active && wired {
                Severity::Warn
            } else {
                Severity::Info
            },
            format!(
                "EtherAudio cannot act as IGMP querier or keep its multicast subscriptions \
                 alive here. {reason}"
            ),
            Some(
                "If audio stops a few minutes after it starts, turn on the IGMP querier in one \
                 switch.",
            ),
        ));
        return;
    }
    let Some(q) = i.querier else {
        return;
    };
    match q.state {
        "other_querier" => {
            let who = q
                .other
                .map(|o| {
                    format!(
                        "{} (IGMPv{}){}",
                        crate::netguard::label(o.ip),
                        o.version,
                        if o.etheraudio {
                            ", an EtherAudio Mac"
                        } else {
                            ""
                        }
                    )
                })
                .unwrap_or_else(|| "a switch or router".into());
            out.push(finding(
                "querier_present",
                Severity::Ok,
                format!("IGMP querier on this network: {who}."),
                None,
            ));
        }
        "querier" => {
            out.push(finding(
                "querier_backup",
                Severity::Info,
                "No IGMP querier was heard. EtherAudio is the backup querier.".into(),
                Some(
                    "For a permanent setup, turn on the IGMP querier in the main switch: a \
                     querier's port receives all multicast audio on the network.",
                ),
            ));
            if q.cannot_confirm {
                out.push(finding(
                    "querier_unconfirmed",
                    Severity::Info,
                    "EtherAudio has not heard any IGMP message from another device since it \
                     became querier, so it cannot confirm the querier works."
                        .into(),
                    None,
                ));
            }
            if let (Some(m), Some(rx)) = (i.iface.link.speed_mbps, i.rx_mbps) {
                if rx > m as f64 * QUERIER_LOAD_SHARE {
                    out.push(
                        finding(
                            "querier_load",
                            Severity::Warn,
                            // No live number in the title: it is surfaced in a
                            // banner that screen readers announce on change.
                            format!(
                                "This Mac receives over {} % of its link's capacity while it \
                                 is the IGMP querier. Part of it may be multicast audio, which \
                                 every querier receives.",
                                (QUERIER_LOAD_SHARE * 100.0).round()
                            ),
                            Some(
                                "If it is multicast, set EtherAudio's querier to off and turn on \
                                 the IGMP querier in the main switch (a switch querier with a \
                                 higher address than this Mac does not take over by itself).",
                            ),
                        )
                        .surfaced(),
                    );
                }
            }
        }
        "listening" => out.push(finding(
            "querier_listening",
            Severity::Info,
            "Listening for an IGMP querier on this network.".into(),
            None,
        )),
        _ => {
            if i.querierless && i.multicast_active && wired {
                let why = q.off_reason.map(off_short).unwrap_or("it is off");
                let refresh = if i.refresh == Some(RefreshState::Active) {
                    " EtherAudio keeps its own subscriptions alive, but other devices' can \
                     still time out."
                } else {
                    ""
                };
                out.push(
                    finding(
                        "querier_missing",
                        Severity::Warn,
                        format!(
                            "No IGMP querier was heard on this network, and EtherAudio does not \
                             act as one ({why}).{refresh}"
                        ),
                        Some(
                            "Turn on the IGMP querier in one switch, or turn IGMP snooping \
                             off. Without one, many switches stop multicast audio after a few \
                             minutes.",
                        ),
                    )
                    .surfaced(),
                );
            }
        }
    }
    match i.refresh {
        Some(RefreshState::Active) => out.push(finding(
            "refresh_active",
            Severity::Ok,
            "EtherAudio keeps its multicast subscriptions alive (no IGMP querier needed for \
             them)."
                .into(),
            None,
        )),
        Some(RefreshState::Off) if i.querierless && i.multicast_rx => out.push(finding(
            "refresh_off",
            Severity::Warn,
            "Membership refresh is off, and no IGMP querier was heard.".into(),
            Some("Turn membership refresh on: etheraudio network refresh on."),
        )),
        _ => {}
    }
}

fn firewall_findings(i: &CheckInput, out: &mut Vec<Finding>) {
    let Some(fw) = i.firewall else {
        return;
    };
    const ALLOW: &str = "In System Settings, Network, Firewall, Options, set etheraudiod to \
        Allow incoming connections.";
    match fw.state {
        FirewallState::Off => out.push(finding(
            "firewall_off",
            Severity::Ok,
            "The macOS firewall is off.".into(),
            None,
        )),
        FirewallState::BlockAll => out.push(
            finding(
                "firewall_blocks",
                Severity::Bad,
                "The macOS firewall blocks all incoming connections, so EtherAudio may not \
                 receive audio or clock messages."
                    .into(),
                Some(
                    "In System Settings, Network, Firewall, Options, turn off Block all \
                     incoming connections.",
                ),
            )
            .surfaced(),
        ),
        FirewallState::On => match fw.engine_allowed {
            Some(false) => out.push(
                finding(
                    "firewall_blocks",
                    Severity::Bad,
                    "The macOS firewall blocks incoming connections to EtherAudio.".into(),
                    Some(ALLOW),
                )
                .surfaced(),
            ),
            Some(true) => out.push(finding(
                "firewall_on",
                Severity::Info,
                "The macOS firewall is on and allows EtherAudio (etheraudiod is in its list \
                 with Allow incoming connections)."
                    .into(),
                None,
            )),
            // Not listed: the firewall lets it through on its own only when
            // it is signed with a certificate and signed software is
            // allowed automatically.
            None if fw.engine_signed == Some(true) && fw.allow_signed != Some(false) => {
                out.push(finding(
                    "firewall_on",
                    Severity::Info,
                    "The macOS firewall is on. It normally allows software signed with a \
                     developer certificate, like this EtherAudio."
                        .into(),
                    None,
                ))
            }
            None => out.push(
                finding(
                    "firewall_may_block",
                    Severity::Warn,
                    if fw.engine_signed == Some(true) {
                        "The macOS firewall is on and may block EtherAudio: it does not allow \
                         signed software by itself, and etheraudiod is not in its list."
                    } else {
                        "The macOS firewall is on and may block EtherAudio: this EtherAudio is \
                         not signed with a developer certificate, and etheraudiod is not in \
                         its list."
                    }
                    .into(),
                    Some(ALLOW),
                )
                .surfaced(),
            ),
        },
        FirewallState::Unknown => out.push(finding(
            "firewall_unknown",
            Severity::Info,
            "The macOS firewall state could not be read.".into(),
            None,
        )),
    }
}

fn ptp_findings(i: &CheckInput, out: &mut Vec<Finding>) {
    let p = i.ptp;
    if !p.enabled {
        return;
    }
    let when = window_text(p.window_min);
    if p.outliers_last_hour > OUTLIERS_INFO {
        let n = p.outliers_last_hour;
        let f = finding(
            "ptp_outliers",
            if n > OUTLIERS_WARN {
                Severity::Warn
            } else {
                Severity::Info
            },
            format!("{n} late clock messages were ignored {when}."),
            Some(
                "The network delays some packets. Turn off energy saving (EEE, green Ethernet) \
                 on the switch ports, and turn on QoS so clock messages go first.",
            ),
        );
        out.push(if n > OUTLIERS_WARN { f.surfaced() } else { f });
    }
    if p.steps_last_hour > 0 {
        let n = p.steps_last_hour;
        out.push(
            finding(
                "ptp_steps",
                Severity::Warn,
                format!(
                    "The clock jumped {n} time{} {when} (each jump is a short audio glitch).",
                    if n == 1 { "" } else { "s" }
                ),
                Some(
                    "Check that the clock leader is stable and that the switch does not delay \
                     clock messages (QoS on, energy saving off).",
                ),
            )
            .surfaced(),
        );
    }
    if p.delay_missing {
        out.push(finding(
            "ptp_delay_missing",
            Severity::Info,
            "The clock leader does not answer this Mac's delay measurements.".into(),
            Some(
                "Audio may run behind by the network delay. Check that the switch passes PTP \
                 to and from the leader.",
            ),
        ));
    }
    if p.leader_conflict {
        out.push(finding(
            "ptp_other_leader",
            Severity::Info,
            "Another clock leader is on the network.".into(),
            None,
        ));
    }
    if p.two_leaders {
        out.push(
            finding(
                "ptp_two_leaders",
                Severity::Warn,
                format!(
                    "{} clock leaders announce themselves on this network: {}.",
                    p.leaders.len(),
                    p.leaders.join(", ")
                ),
                Some(
                    "Devices may follow different clocks. Give one device the best clock \
                     priority, or check for two separate networks on one switch.",
                ),
            )
            .surfaced(),
        );
    }
    if let Some(st) = p
        .sync_stops
        .iter()
        .rev()
        .find(|s| snooping_timed(s.after_follow_ns))
    {
        out.push(
            finding(
                "ptp_sync_stops",
                Severity::Bad,
                format!(
                    "The clock leader's time messages stopped {} after this Mac started \
                     following it{}. That may be a switch that forgets multicast after a few \
                     minutes.",
                    minutes_seconds(st.after_follow_ns),
                    if st.recovered_ns.is_some() {
                        ""
                    } else {
                        ", and have not come back"
                    }
                ),
                Some(SNOOPING_FIX),
            )
            .surfaced(),
        );
    } else if let Some(st) = p.sync_stops.last() {
        out.push(finding(
            "ptp_sync_stops",
            Severity::Warn,
            format!(
                "The clock leader's time messages stopped {} after this Mac started following \
                 it.",
                minutes_seconds(st.after_follow_ns)
            ),
            None,
        ));
    }
}

fn rx_findings(i: &CheckInput, out: &mut Vec<Finding>) {
    // The latest relevant stop per stream: in the last hour or ongoing.
    let mut seen: Vec<&str> = Vec::new();
    let mut shown = 0;
    for s in i.rx_stops.iter().rev() {
        if s.source_gone || seen.contains(&s.id.as_str()) {
            continue;
        }
        let recent = i.now_ns.saturating_sub(s.at_ns) <= HOUR;
        if !(recent || s.recovered_ns.is_none()) {
            continue;
        }
        seen.push(&s.id);
        if shown == 3 {
            break;
        }
        shown += 1;
        let state = match s.recovered_ns {
            Some(r) => format!(
                " and came back after {}",
                minutes_seconds(r.saturating_sub(s.at_ns))
            ),
            None => String::new(),
        };
        let querier = match i.querier.map(|q| q.state) {
            Some("querier") => " EtherAudio is now the backup querier.",
            _ => "",
        };
        let still = if s.manual {
            "while it was still routed (its source was added by SDP)"
        } else {
            "while it was still announced"
        };
        let f = if s.snooping_timed() {
            finding(
                "rx_stopped_snooping",
                Severity::Bad,
                format!(
                    "Audio from \"{}\" stopped {} after it started{state}, {still}. That may \
                     be a switch that forgets multicast after a few minutes (IGMP snooping \
                     without a querier).{querier}",
                    s.name,
                    s.after_start_ns.map(minutes_seconds).unwrap_or_default()
                ),
                Some(SNOOPING_FIX),
            )
        } else {
            finding(
                "rx_stopped",
                Severity::Warn,
                format!(
                    "Audio from \"{}\" stopped{}{state}, {still}.",
                    s.name,
                    s.after_start_ns
                        .map(|a| format!(" {} after it started", minutes_seconds(a)))
                        .unwrap_or_default()
                ),
                Some("Check the sending device, its cable and the switch."),
            )
        };
        out.push(f.surfaced());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::igmp::{OtherQuerier, QuerierMode};
    use crate::netinfo::LinkFacts;

    fn en0() -> IfFacts {
        IfFacts {
            name: "en0".into(),
            kind: IfKind::BuiltinEthernet,
            link: LinkFacts {
                active: Some(true),
                speed_mbps: Some(1000),
                duplex: Some(Duplex::Full),
                mtu: Some(1500),
            },
            flow_control: Some(true),
            eee: Some(false),
            ..IfFacts::default()
        }
    }

    fn qstatus(state: &'static str) -> QuerierStatus {
        QuerierStatus {
            mode: QuerierMode::Auto,
            state,
            off_reason: None,
            other: None,
            other_seen: None,
            queries_sent: 0,
            last_query_ns: None,
            queries_heard: 0,
            reports_heard: 0,
            listen_left_ns: None,
            querier_since_ns: None,
            cannot_confirm: false,
        }
    }

    #[test]
    fn usb_model_from_driver_or_chip() {
        let u = |v, p| UsbInfo {
            vendor_id: Some(v),
            product_id: Some(p),
            vendor: None,
            product: None,
            link_bps: None,
            slowest_bps: None,
            hubs: 0,
        };
        let rtl8153 = u(0x0bda, 0x8153);
        let rtl8156 = u(0x0bda, 0x8156);
        let other = u(0x2001, 0x4a00);
        assert_eq!(usb_model(Some("AppleUserECM"), &other), UsbModel::Ecm);
        assert_eq!(
            usb_model(Some("com.apple.driver.usb.cdc.ncm"), &rtl8153),
            UsbModel::Ncm
        );
        assert_eq!(usb_model(Some("AppleUserNCM"), &other), UsbModel::Ncm);
        assert_eq!(usb_model(None, &rtl8153), UsbModel::Ecm);
        assert_eq!(usb_model(None, &rtl8156), UsbModel::Ncm);
        assert_eq!(usb_model(Some("AX88179"), &other), UsbModel::Unknown);
        assert_eq!(usb_model(None, &other), UsbModel::Unknown);
    }

    struct Fx {
        iface: IfFacts,
        querier: QuerierStatus,
        firewall: FirewallFacts,
        ptp: PtpSummary,
        stops: Vec<RxStop>,
        other: Vec<String>,
        raw: Option<String>,
        querierless: bool,
        refresh: RefreshState,
        rx_mbps: Option<f64>,
    }

    impl Fx {
        fn new() -> Fx {
            Fx {
                iface: en0(),
                querier: qstatus("other_querier"),
                firewall: FirewallFacts {
                    state: FirewallState::Off,
                    ..FirewallFacts::default()
                },
                ptp: PtpSummary {
                    enabled: true,
                    window_min: 60,
                    ..PtpSummary::default()
                },
                stops: Vec::new(),
                other: Vec::new(),
                raw: None,
                querierless: false,
                refresh: RefreshState::NotNeeded,
                rx_mbps: None,
            }
        }

        fn run(&self) -> Vec<Finding> {
            findings(&CheckInput {
                now_ns: 2 * HOUR,
                iface: &self.iface,
                multicast_active: true,
                multicast_rx: true,
                raw: match &self.raw {
                    Some(r) => RawView::Unavailable(r),
                    None => RawView::Ok,
                },
                querier: Some(&self.querier),
                querierless: self.querierless,
                refresh: Some(self.refresh),
                qos: QosProfile::Aes67,
                firewall: Some(&self.firewall),
                ptp: &self.ptp,
                rx_stops: &self.stops,
                other_clock_sources: &self.other,
                rx_mbps: self.rx_mbps,
                tx_mbps: None,
            })
        }
    }

    fn ids(f: &[Finding]) -> Vec<&'static str> {
        f.iter().map(|f| f.id).collect()
    }

    fn get<'a>(f: &'a [Finding], id: &str) -> &'a Finding {
        f.iter()
            .find(|f| f.id == id)
            .unwrap_or_else(|| panic!("no {id} in {:?}", ids(f)))
    }

    #[test]
    fn healthy_network_has_no_warnings() {
        let f = Fx::new().run();
        assert!(f.iter().all(|f| f.severity <= Severity::Info), "{f:?}");
        assert!(surfaced(&f).is_empty());
        assert_eq!(
            get(&f, "querier_present").severity,
            Severity::Ok,
            "{:?}",
            ids(&f)
        );
        assert!(get(&f, "qos_profile").title.contains("DSCP 34"));
        get(&f, "firewall_off");
    }

    /// Each finding id from a fixture, with its severity and surfacing.
    #[test]
    fn catalogue() {
        let check = |fx: &Fx, id: &str, sev: Severity, surface: bool| {
            let f = fx.run();
            let x = get(&f, id);
            assert_eq!((x.severity, x.surface), (sev, surface), "{x:?}");
        };
        let mut fx = Fx::new();
        fx.iface.kind = IfKind::WiFi;
        check(&fx, "wifi", Severity::Bad, false);
        let mut fx = Fx::new();
        fx.iface.kind = IfKind::Bridge;
        check(&fx, "virtual_iface", Severity::Warn, true);
        let mut fx = Fx::new();
        fx.iface.link.active = Some(false);
        check(&fx, "link_down", Severity::Bad, true);
        let mut fx = Fx::new();
        fx.iface.link.speed_mbps = Some(100);
        check(&fx, "link_speed_low", Severity::Warn, true);
        fx.rx_mbps = Some(60.0);
        check(&fx, "link_speed_low", Severity::Bad, true);
        let mut fx = Fx::new();
        fx.iface.link.duplex = Some(Duplex::Half);
        check(&fx, "half_duplex", Severity::Bad, true);
        let mut fx = Fx::new();
        fx.iface.eee = Some(true);
        check(&fx, "eee_on", Severity::Info, false);
        let mut fx = Fx::new();
        fx.iface.link.mtu = Some(1400);
        check(&fx, "mtu_small", Severity::Warn, true);
        let mut fx = Fx::new();
        fx.iface.kind = IfKind::Usb;
        fx.iface.link.speed_mbps = None;
        fx.iface.link.duplex = None;
        fx.iface.usb = Some(UsbInfo {
            vendor_id: Some(0x0bda),
            product_id: Some(0x8153),
            vendor: Some("Realtek".into()),
            product: Some("USB 10/100/1000 LAN".into()),
            link_bps: Some(480_000_000),
            slowest_bps: Some(480_000_000),
            hubs: 1,
        });
        let f = fx.run();
        assert_eq!(
            get(&f, "usb_adapter").title,
            "USB Ethernet adapter: Realtek USB 10/100/1000 LAN (0bda:8153), USB 2 (480 Mbit/s)."
        );
        // RTL8153 (chip id, no driver name): ECM, a warning kept off the
        // banner until clock messages arrive late.
        check(&fx, "usb_ecm", Severity::Warn, false);
        fx.iface.driver = Some("AppleUserECM".into());
        check(&fx, "usb_ecm", Severity::Warn, false);
        assert!(get(&fx.run(), "usb_ecm")
            .fix
            .as_deref()
            .unwrap()
            .contains("RTL8156"));
        fx.ptp.outliers_last_hour = OUTLIERS_INFO + 1;
        check(&fx, "usb_ecm", Severity::Warn, true);
        fx.ptp.outliers_last_hour = 0;
        // The driver name wins over the chip id.
        fx.iface.driver = Some("AppleUserNCM".into());
        check(&fx, "usb_ncm", Severity::Ok, false);
        assert!(!ids(&fx.run()).contains(&"usb_ecm"));
        fx.iface.driver = None;
        // Link speed not reported: a note that it may be slower.
        check(&fx, "usb2_port", Severity::Info, false);
        assert!(get(&fx.run(), "usb2_port").title.contains("may be slower"));
        check(&fx, "usb_hub", Severity::Info, false);
        check(&fx, "link_speed_unknown", Severity::Info, false);
        // A 1 Gbit/s link: a warning.
        fx.iface.link.speed_mbps = Some(1000);
        check(&fx, "usb2_port", Severity::Warn, true);
        assert!(get(&fx.run(), "usb2_port")
            .title
            .contains("slower than its 1 Gbit/s network link"));
        // A 100 Mbit adapter on USB 2 is not slowed by USB.
        fx.iface.link.speed_mbps = Some(100);
        assert!(!ids(&fx.run()).contains(&"usb2_port"));
        assert_eq!(mbps_text(2500), "2.5 Gbit/s");
        assert_eq!(mbps_text(10_000), "10 Gbit/s");

        let mut fx = Fx::new();
        fx.querier = qstatus("querier");
        fx.querier.cannot_confirm = true;
        fx.querierless = true;
        fx.refresh = RefreshState::Active;
        check(&fx, "querier_backup", Severity::Info, false);
        check(&fx, "querier_unconfirmed", Severity::Info, false);
        check(&fx, "refresh_active", Severity::Ok, false);
        fx.rx_mbps = Some(400.0);
        check(&fx, "querier_load", Severity::Warn, true);
        let mut fx = Fx::new();
        fx.querier = qstatus("off");
        fx.querier.off_reason = Some(OffReason::LinkSlow(100));
        fx.querierless = true;
        fx.refresh = RefreshState::Active;
        check(&fx, "querier_missing", Severity::Warn, true);
        assert!(get(&fx.run(), "querier_missing")
            .title
            .contains("slower than 1 Gbit/s"));
        fx.refresh = RefreshState::Off;
        check(&fx, "refresh_off", Severity::Warn, false);
        // Not missing while another querier was not ruled out yet.
        fx.querierless = false;
        assert!(!ids(&fx.run()).contains(&"querier_missing"));
        let mut fx = Fx::new();
        fx.querier = qstatus("listening");
        check(&fx, "querier_listening", Severity::Info, false);
        let mut fx = Fx::new();
        fx.raw = Some("Not root.".into());
        check(&fx, "igmp_unavailable", Severity::Warn, false);

        let mut fx = Fx::new();
        fx.firewall.state = FirewallState::BlockAll;
        check(&fx, "firewall_blocks", Severity::Bad, true);
        fx.firewall.state = FirewallState::On;
        fx.firewall.engine_allowed = Some(false);
        check(&fx, "firewall_blocks", Severity::Bad, true);
        fx.firewall.engine_allowed = Some(true);
        check(&fx, "firewall_on", Severity::Info, false);
        // Not listed: only a certificate signature (with signed software
        // allowed) lets it through on its own; an ad hoc signed build or an
        // unknown signature may be blocked.
        fx.firewall.engine_allowed = None;
        fx.firewall.engine_signed = Some(true);
        check(&fx, "firewall_on", Severity::Info, false);
        fx.firewall.allow_signed = Some(false);
        check(&fx, "firewall_may_block", Severity::Warn, true);
        assert!(get(&fx.run(), "firewall_may_block")
            .title
            .contains("does not allow signed"));
        fx.firewall.allow_signed = Some(true);
        for signed in [Some(false), None] {
            fx.firewall.engine_signed = signed;
            check(&fx, "firewall_may_block", Severity::Warn, true);
            assert!(get(&fx.run(), "firewall_may_block")
                .title
                .contains("not signed with a developer certificate"));
        }
        fx.firewall.state = FirewallState::Unknown;
        check(&fx, "firewall_unknown", Severity::Info, false);

        let mut fx = Fx::new();
        fx.ptp.outliers_last_hour = 61;
        fx.ptp.steps_last_hour = 2;
        fx.ptp.delay_missing = true;
        fx.ptp.leader_conflict = true;
        fx.ptp.leaders = vec![
            "00-1d-c1-ff-fe-00-00-01".into(),
            "00-1d-c1-ff-fe-00-00-02".into(),
        ];
        fx.ptp.two_leaders = true;
        fx.ptp.sync_stops = vec![SyncStop {
            at_ns: HOUR,
            after_follow_ns: 262 * S,
            recovered_ns: None,
        }];
        fx.other = vec!["X32 : 1".into()];
        check(&fx, "ptp_outliers", Severity::Warn, true);
        check(&fx, "ptp_steps", Severity::Warn, true);
        check(&fx, "ptp_delay_missing", Severity::Info, false);
        check(&fx, "ptp_other_leader", Severity::Info, false);
        check(&fx, "ptp_two_leaders", Severity::Warn, true);
        check(&fx, "ptp_sync_stops", Severity::Bad, true);
        check(&fx, "sources_other_leader", Severity::Warn, false);
        assert_eq!(
            get(&fx.run(), "ptp_outliers").title,
            "61 late clock messages were ignored in the last hour."
        );
        fx.ptp.outliers_last_hour = 6;
        fx.ptp.window_min = 12;
        check(&fx, "ptp_outliers", Severity::Info, false);
        assert!(get(&fx.run(), "ptp_outliers")
            .title
            .contains("last 12 minutes"));
        fx.ptp.outliers_last_hour = 5;
        assert!(!ids(&fx.run()).contains(&"ptp_outliers"));
        fx.ptp.sync_stops[0].after_follow_ns = 20 * S;
        check(&fx, "ptp_sync_stops", Severity::Warn, false);
        // PTP off: no clock findings.
        fx.ptp.enabled = false;
        assert!(!ids(&fx.run()).iter().any(|i| i.starts_with("ptp_")));

        let mut fx = Fx::new();
        let stop = |after: u64, group: bool| RxStop {
            id: "x#1".into(),
            name: "X32 : 1".into(),
            group: group.then(|| Ipv4Addr::new(239, 69, 1, 2)),
            at_ns: HOUR + after,
            after_start_ns: Some(after),
            manual: false,
            recovered_ns: None,
            source_gone: false,
        };
        fx.stops = vec![stop(262 * S, true)];
        check(&fx, "rx_stopped_snooping", Severity::Bad, true);
        assert_eq!(
            get(&fx.run(), "rx_stopped_snooping").title,
            "Audio from \"X32 : 1\" stopped 4 min 22 s after it started, while it was still \
             announced. That may be a switch that forgets multicast after a few minutes (IGMP \
             snooping without a querier)."
        );
        fx.stops = vec![stop(20 * S, true)];
        check(&fx, "rx_stopped", Severity::Warn, true);
        // Unicast at the snooping time is a plain stop.
        fx.stops = vec![stop(262 * S, false)];
        check(&fx, "rx_stopped", Severity::Warn, true);
        // The source went away afterwards: no finding.
        fx.stops[0].source_gone = true;
        assert!(!ids(&fx.run()).iter().any(|i| i.starts_with("rx_")));
        // Recovered more than an hour ago: gone from the findings.
        let mut old = stop(262 * S, true);
        old.at_ns = 10 * S;
        old.recovered_ns = Some(20 * S);
        fx.stops = vec![old];
        assert!(!ids(&fx.run()).iter().any(|i| i.starts_with("rx_")));
    }

    #[test]
    fn worst_first_and_three_surfaced() {
        let mut fx = Fx::new();
        fx.iface.link.mtu = Some(1400);
        fx.iface.link.duplex = Some(Duplex::Half);
        fx.iface.link.speed_mbps = Some(100);
        fx.firewall.state = FirewallState::BlockAll;
        fx.ptp.steps_last_hour = 1;
        let f = fx.run();
        let sev: Vec<Severity> = f.iter().map(|f| f.severity).collect();
        let mut sorted = sev.clone();
        sorted.sort_by(|a, b| b.cmp(a));
        assert_eq!(sev, sorted);
        // Within a severity, the catalogue order: interface before firewall.
        assert_eq!(&ids(&f)[..2], &["half_duplex", "firewall_blocks"]);
        let s = surfaced(&f);
        assert_eq!(s.len(), 3);
        assert!(s[0].starts_with("The network link runs at half duplex. Set the switch port"));
    }

    /// No em dash anywhere, and every text ends with a full stop.
    #[test]
    fn texts_are_plain() {
        let mut fx = Fx::new();
        fx.iface.kind = IfKind::Usb;
        fx.iface.link.speed_mbps = Some(100);
        fx.iface.link.duplex = Some(Duplex::Half);
        fx.iface.link.mtu = Some(1400);
        fx.iface.eee = Some(true);
        fx.iface.usb = Some(UsbInfo {
            slowest_bps: Some(480_000_000),
            hubs: 2,
            ..UsbInfo::default()
        });
        fx.querier = qstatus("querier");
        fx.querier.cannot_confirm = true;
        fx.rx_mbps = Some(90.0);
        fx.firewall.state = FirewallState::On;
        fx.firewall.allow_signed = Some(false);
        fx.ptp.outliers_last_hour = 100;
        fx.ptp.steps_last_hour = 3;
        fx.ptp.delay_missing = true;
        fx.ptp.leader_conflict = true;
        fx.ptp.leaders = vec!["a".into(), "b".into()];
        fx.ptp.two_leaders = true;
        fx.ptp.sync_stops = vec![SyncStop {
            at_ns: HOUR,
            after_follow_ns: 100 * S,
            recovered_ns: Some(HOUR + S),
        }];
        fx.other = vec!["X".into()];
        fx.stops = vec![RxStop {
            id: "a".into(),
            name: "A".into(),
            group: None,
            at_ns: HOUR,
            after_start_ns: None,
            manual: false,
            recovered_ns: Some(HOUR + 3 * S),
            source_gone: false,
        }];
        let mut all = fx.run();
        let mut fx2 = Fx::new();
        fx2.querier = qstatus("off");
        fx2.querier.off_reason = Some(OffReason::Setting);
        fx2.querierless = true;
        fx2.refresh = RefreshState::Off;
        fx2.raw = None;
        all.extend(fx2.run());
        fx2.raw = Some("EtherAudio cannot send IGMP messages here.".into());
        all.extend(fx2.run());
        fx2.iface.kind = IfKind::Virtual;
        all.extend(fx2.run());
        fx2.iface.kind = IfKind::Loopback;
        all.extend(fx2.run());
        fx2.iface.kind = IfKind::WiFi;
        all.extend(fx2.run());
        assert!(all.len() > 30, "{}", all.len());
        for f in &all {
            for t in std::iter::once(&f.title).chain(f.fix.as_ref()) {
                assert!(!t.contains('\u{2014}'), "em dash in {t:?}");
                assert!(t.ends_with('.'), "{t:?}");
                assert!(!t.contains("  "), "double space in {t:?}");
            }
        }
        let mut o = qstatus("other_querier");
        o.other = Some(OtherQuerier {
            ip: Ipv4Addr::UNSPECIFIED,
            version: 2,
            last_heard_ns: 0,
            last_general_ns: None,
            interval_ns: None,
            expires_ns: 0,
            etheraudio: false,
        });
        let mut fx = Fx::new();
        fx.querier = o;
        assert_eq!(
            get(&fx.run(), "querier_present").title,
            "IGMP querier on this network: switch (no address) (IGMPv2)."
        );
    }

    fn sample(enabled: bool, locked: bool) -> PtpSample {
        PtpSample {
            enabled,
            follower: enabled,
            locked,
            ..PtpSample::default()
        }
    }

    #[test]
    fn ptp_history_counts_the_last_hour() {
        let mut h = PtpHistory::new();
        let mut s = sample(true, false);
        // Acquisition: a step before lock and one within 60 s after it.
        h.update(0, &s);
        s.steps = 1;
        h.update(S, &s);
        s.locked = true;
        h.update(2 * S, &s);
        s.steps = 2;
        h.update(30 * S, &s);
        assert_eq!(h.summary(30 * S, &s).steps_last_hour, 0);
        // Later steps and outliers count.
        s.steps = 3;
        s.outliers = 4;
        h.update(10 * MIN, &s);
        let sum = h.summary(10 * MIN, &s);
        assert_eq!((sum.steps_last_hour, sum.outliers_last_hour), (1, 4));
        assert_eq!(sum.window_min, 10);
        // An hour later they dropped out.
        h.update(71 * MIN, &s);
        let sum = h.summary(71 * MIN, &s);
        assert_eq!((sum.steps_last_hour, sum.outliers_last_hour), (0, 0));
        assert_eq!(sum.window_min, 60);
        // A new leader: acquisition again.
        s.master_changes = 1;
        s.locked = false;
        s.steps = 4;
        h.update(72 * MIN, &s);
        s.locked = true;
        h.update(72 * MIN + S, &s);
        s.steps = 5;
        h.update(72 * MIN + 10 * S, &s);
        assert_eq!(h.summary(72 * MIN + 10 * S, &s).steps_last_hour, 0);
        // PTP restarted: counters from 0.
        s.outliers = 2;
        h.update(80 * MIN, &s);
        assert_eq!(h.summary(80 * MIN, &s).outliers_last_hour, 2);
    }

    /// Two leaders count only after 10 s together: a handover (the old
    /// leader still listed for a few seconds) is not reported.
    #[test]
    fn ptp_two_leaders_need_10_s() {
        let mut h = PtpHistory::new();
        let mut s = sample(true, true);
        let two = vec!["a".to_owned(), "b".to_owned()];
        h.update(0, &s);
        s.leaders = two.clone();
        for t in 1..=10 {
            h.update(t * S, &s);
            assert!(!h.summary(t * S, &s).two_leaders, "{t}");
        }
        h.update(11 * S, &s);
        assert!(h.summary(11 * S, &s).two_leaders);
        // One leader again: cleared at once, and the 10 s start again.
        s.leaders = vec!["b".into()];
        h.update(12 * S, &s);
        assert!(!h.summary(12 * S, &s).two_leaders);
        s.leaders = two;
        h.update(13 * S, &s);
        assert!(!h.summary(20 * S, &s).two_leaders);
    }

    #[test]
    fn ptp_history_notes_sync_stops() {
        let mut h = PtpHistory::new();
        let mut s = sample(true, true);
        h.update(0, &s);
        h.update(10 * S, &s);
        s.sync_lost = true;
        h.update(262 * S, &s);
        h.update(263 * S, &s);
        let sum = h.summary(263 * S, &s);
        assert_eq!(sum.sync_stops.len(), 1);
        assert_eq!(sum.sync_stops[0].after_follow_ns, 262 * S);
        assert_eq!(sum.sync_stops[0].recovered_ns, None);
        s.sync_lost = false;
        h.update(300 * S, &s);
        // A second stop is measured from the recovery.
        s.sync_lost = true;
        h.update(330 * S, &s);
        let sum = h.summary(330 * S, &s);
        assert_eq!(sum.sync_stops[0].recovered_ns, Some(300 * S));
        assert_eq!(sum.sync_stops[1].after_follow_ns, 30 * S);
        // Old recovered stops drop out after an hour.
        s.sync_lost = false;
        h.update(2 * HOUR, &s);
        assert!(h.summary(2 * HOUR, &s).sync_stops.is_empty());
        // Not following: nothing recorded.
        let mut h = PtpHistory::new();
        let mut s = sample(false, false);
        h.update(0, &s);
        s.sync_lost = true;
        h.update(200 * S, &s);
        assert!(h.summary(200 * S, &s).sync_stops.is_empty());
    }

    fn rx(id: &str, last: u64, announced: bool) -> RxSample {
        RxSample {
            id: id.into(),
            name: format!("Source {id}"),
            group: Some(Ipv4Addr::new(239, 69, 1, 2)),
            announced,
            manual: false,
            created_ns: 0,
            last_rx_ns: last,
        }
    }

    #[test]
    fn rx_stop_tracker() {
        let mut t = RxStopTracker::default();
        // Socket made, first packet after 1 s.
        t.update(S, &[rx("a", 0, true)]);
        t.update(2 * S, &[rx("a", 2 * S, true)]);
        // Receiving until 264 s, then nothing.
        t.update(200 * S, &[rx("a", 200 * S, true)]);
        t.update(264 * S, &[rx("a", 264 * S, true)]);
        t.update(267 * S, &[rx("a", 264 * S, true)]);
        let st = t.stops();
        assert_eq!(st.len(), 1);
        assert_eq!(st[0].after_start_ns, Some(262 * S));
        assert!(st[0].snooping_timed());
        assert_eq!(st[0].recovered_ns, None);
        // It comes back: closed with the time.
        t.update(300 * S, &[rx("a", 300 * S, true)]);
        assert_eq!(t.stops()[0].recovered_ns, Some(300 * S));
        // A short run then a stop: measured from the new start.
        t.update(320 * S, &[rx("a", 320 * S, true)]);
        t.update(325 * S, &[rx("a", 320 * S, true)]);
        let st = t.stops();
        assert_eq!(st[1].after_start_ns, Some(20 * S));
        assert!(!st[1].snooping_timed());
        // The source is no longer announced: the open stop is marked gone.
        t.update(330 * S, &[rx("a", 320 * S, false)]);
        assert!(t.stops()[1].source_gone);
        // A stream that stops while not announced makes no stop.
        let mut t = RxStopTracker::default();
        t.update(S, &[rx("b", S, false)]);
        t.update(10 * S, &[rx("b", S, false)]);
        assert!(t.stops().is_empty());
        // Already receiving long after its socket was made: start unknown.
        let mut t = RxStopTracker::default();
        t.update(100 * S, &[rx("c", 100 * S, true)]);
        t.update(200 * S, &[rx("c", 190 * S, true)]);
        assert_eq!(t.stops()[0].after_start_ns, None);
        // The subscription is removed: its open stop counts as gone.
        t.update(201 * S, &[]);
        assert!(t.stops()[0].source_gone);
        // At most 20 kept.
        let mut t = RxStopTracker::default();
        for k in 0..30u64 {
            let base = k * 10 * S + S;
            t.update(base, &[rx("d", base, true)]);
            t.update(base + 5 * S, &[rx("d", base, true)]);
        }
        assert_eq!(t.stops().len(), 20);
        // The source's SDP changed while receiving: a new receive socket
        // whose first packet has not come yet is a new run, not a stop at
        // time 0; when it then stops, that run is measured.
        let mut t = RxStopTracker::default();
        t.update(S, &[rx("e", S, true)]);
        t.update(50 * S, &[rx("e", 50 * S, true)]);
        let renewed = |last: u64| RxSample {
            created_ns: 51 * S,
            ..rx("e", last, true)
        };
        t.update(51 * S, &[renewed(0)]);
        t.update(53 * S, &[renewed(0)]);
        assert!(t.stops().is_empty(), "{:?}", t.stops());
        t.update(54 * S, &[renewed(54 * S)]);
        t.update(60 * S, &[renewed(57 * S)]);
        let st = t.stops();
        assert_eq!(
            (st.len(), st[0].at_ns, st[0].after_start_ns),
            (1, 57 * S, Some(3 * S))
        );
        // Even without a new socket, a stream that never had a packet
        // makes no stop.
        let mut t = RxStopTracker::default();
        t.update(S, &[rx("f", S, true)]);
        t.update(2 * S, &[rx("f", 0, true)]);
        assert!(t.stops().is_empty());
    }

    /// A source added by SDP is never announced: its stop says so.
    #[test]
    fn rx_stop_wording_for_sdp_sources() {
        let mut fx = Fx::new();
        let mut stop = RxStop {
            id: "x#1".into(),
            name: "Desk".into(),
            group: None,
            at_ns: HOUR,
            after_start_ns: Some(2 * S),
            manual: true,
            recovered_ns: None,
            source_gone: false,
        };
        fx.stops = vec![stop.clone()];
        let t = get(&fx.run(), "rx_stopped").title.clone();
        assert_eq!(
            t,
            "Audio from \"Desk\" stopped 2 s after it started, while it was still routed (its \
             source was added by SDP)."
        );
        stop.manual = false;
        fx.stops = vec![stop];
        assert!(get(&fx.run(), "rx_stopped")
            .title
            .ends_with("while it was still announced."));
    }
}
