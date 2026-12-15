// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The `ea-netguard` thread (SPEC 7.9): the backup IGMP querier and the
//! membership refresh for EtherAudio's own groups, on raw IGMP sockets,
//! and the network check ([`crate::netcheck`]).
//!
//! A utility-class thread, never real time. Every second it reads what
//! the engine does ([`crate::engine::Engine::netguard_inputs`]: one short
//! lock), advances the querier and the refresh schedule ([`crate::igmp`])
//! and publishes a status for the API. Between ticks it waits on the
//! receive socket (250 ms) for IGMP from other devices. Without the raw
//! sockets (not root, or refused) it only reports why.

use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use ea_core::hostclock;
use serde_json::{json, Value};

use crate::config::{unix_ms, NetworkSection};
use crate::engine::Engine;
use crate::igmp::{
    self, Heard, LinkCheck, Message, OffReason, OtherQuerier, OtherSeen, Querier, QuerierInputs,
    QuerierMode, QuerierStatus, RefreshState, Refresher,
};
use crate::igmp_sock::{self, RawIgmp};
use crate::netcheck::{
    self, CheckInput, Finding, PtpHistory, PtpSample, PtpSummary, RawView, RxSample, RxStop,
    RxStopTracker,
};
use crate::netinfo::{self, FirewallFacts, IfFacts, LinkFacts};
use crate::qos::QosProfile;

const S: u64 = 1_000_000_000;
/// Tick period.
const TICK_NS: u64 = S;
/// Wait on the receive socket at most this long.
const POLL_MS: libc::c_int = 250;
/// Adapter and link facts are read this often.
const LINK_NS: u64 = 30 * S;
/// The traffic counters are read this often (32-bit byte counters on
/// macOS wrap after 4 GB: 34 s at 1 Gbit/s).
const TRAFFIC_NS: u64 = 2 * S;
/// Traffic rates are averaged over this long.
const TRAFFIC_WINDOW_NS: u64 = 10 * S;
/// The firewall is asked this often, and when `GET /api/v1/network` asks
/// for it at most this often.
const FIREWALL_NS: u64 = 600 * S;
const FIREWALL_ASKED_NS: u64 = 60 * S;
/// Opening the raw sockets is retried this often after an error that is
/// not "not permitted".
const RETRY_OPEN_NS: u64 = 60 * S;
/// A remembered querier sighting is rewritten at most this often.
const PERSIST_NS: u64 = 3600 * S;
/// A remembered querier is checked against the known EtherAudio Macs
/// this often.
const PEER_CHECK_NS: u64 = 5 * S;
/// Datagrams read per wake-up at most.
const DRAIN_MAX: usize = 64;

/// What the engine hands the netguard thread each tick.
#[derive(Clone, Debug, PartialEq)]
pub struct NetGuardInputs {
    pub settings: NetworkSection,
    /// `settings.igmp_querier`, parsed.
    pub querier_mode: QuerierMode,
    /// EtherAudio sends or receives multicast audio.
    pub multicast_active: bool,
    /// EtherAudio receives multicast audio.
    pub multicast_rx: bool,
    /// Groups EtherAudio joined: receive groups, 224.0.1.129 (PTP),
    /// 239.255.255.255 (SAP).
    pub groups: Vec<Ipv4Addr>,
    /// The receive subscriptions, for the stop tracker.
    pub rx: Vec<RxSample>,
    /// Routed sources whose clock leader is not this Mac's.
    pub other_clock_sources: Vec<String>,
}

/// The raw sockets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RawState {
    #[default]
    Starting,
    Ok,
    /// Why not, in plain words.
    Unavailable(String),
}

/// Membership refresh, for the status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefreshStatus {
    pub state: RefreshState,
    /// `network.igmp_refresh`. While EtherAudio is the querier the
    /// reports run even when it is false (see [`igmp::refresh_state`]).
    pub setting: bool,
    pub groups: Vec<Ipv4Addr>,
    pub reports_sent: u64,
    pub last_ns: Option<u64>,
}

/// Published by the netguard thread, read by the API.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetGuardStatus {
    pub started: bool,
    pub raw: RawState,
    pub querier: Option<QuerierStatus>,
    pub refresh: Option<RefreshStatus>,
    /// No querier anywhere (EtherAudio is the querier, or none was heard
    /// for a full listen period).
    pub querierless: bool,
    /// The adapter and its link.
    pub iface: IfFacts,
    /// EtherAudio sends or receives multicast audio.
    pub multicast_active: bool,
    pub send_errors: u64,
    pub last_send_error: Option<String>,
    /// The application firewall, and when it was asked (host ns).
    pub firewall: Option<FirewallFacts>,
    pub firewall_checked_ns: Option<u64>,
    /// Receive and send rate of the interface, Mbit/s.
    pub rx_mbps: Option<f64>,
    pub tx_mbps: Option<f64>,
    pub ptp: PtpSummary,
    pub rx_stops: Vec<RxStop>,
    pub qos: QosProfile,
    /// The network check, worst first, and when it ran (host ns).
    pub findings: Vec<Finding>,
    pub checked_ns: u64,
}

impl NetGuardStatus {
    /// The link facts the querier uses.
    pub fn link(&self) -> &LinkFacts {
        &self.iface.link
    }
}

/// Shared with the engine.
#[derive(Default)]
pub struct NetGuardShared {
    pub status: Mutex<NetGuardStatus>,
    /// `GET /api/v1/network` asks for a fresh firewall check.
    firewall_wanted: AtomicBool,
}

impl NetGuardShared {
    /// Asks the netguard thread to check the firewall again soon (at most
    /// once a minute).
    pub fn want_firewall(&self) {
        self.firewall_wanted.store(true, Ordering::Relaxed);
    }

    pub fn get(&self) -> NetGuardStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set(&self, s: NetGuardStatus) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }
}

fn jitter(max: u64) -> u64 {
    let mut b = [0u8; 8];
    if getrandom::getrandom(&mut b).is_err() {
        return max / 2;
    }
    u64::from_le_bytes(b) % max.max(1)
}

/// Where a querier sighting is remembered across restarts (next to the
/// config file).
pub fn state_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("network-state.json")
}

/// The network this Mac is on, as "192.168.1.0/24" (a missing netmask
/// counts as /32: then only the same address matches).
pub fn subnet_text(own: Ipv4Addr, mask: Option<Ipv4Addr>) -> String {
    let m = u32::from(mask.unwrap_or(Ipv4Addr::BROADCAST));
    let len = m.leading_ones();
    let m = if len == 0 { 0 } else { u32::MAX << (32 - len) };
    format!("{}/{len}", Ipv4Addr::from(u32::from(own) & m))
}

/// The remembered sighting of a querier that is not an EtherAudio Mac,
/// with the interface and the network (`subnet`, from [`subnet_text`]) it
/// was heard on.
pub fn state_text(interface: &str, subnet: &str, ip: Ipv4Addr, seen_unix_ms: u64) -> String {
    json!({
        "version": 2,
        "interface": interface,
        "subnet": subnet,
        "other_querier": { "ip": ip.to_string(), "seen_unix_ms": seen_unix_ms },
    })
    .to_string()
}

/// Reads a remembered sighting: the querier and how much of the 24 h is
/// left, if it is for `interface` on the same network (`subnet`) and
/// still counts. A laptop moved to another network starts afresh: the
/// network without a querier is the one the backup querier is for.
pub fn restore_text(
    text: &str,
    interface: &str,
    subnet: &str,
    now_unix_ms: u64,
) -> Option<(Ipv4Addr, u64)> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v["interface"].as_str()? != interface || v["subnet"].as_str()? != subnet {
        return None;
    }
    let ip: Ipv4Addr = v["other_querier"]["ip"].as_str()?.parse().ok()?;
    let seen = v["other_querier"]["seen_unix_ms"].as_u64()?;
    let age_ns = now_unix_ms.checked_sub(seen)?.saturating_mul(1_000_000);
    let left = igmp::OTHER_SEEN_NS.checked_sub(age_ns)?;
    (left > 0).then_some((ip, left))
}

fn write_state(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// The querier's link view from the link facts.
fn link_of(f: &LinkFacts) -> LinkCheck {
    netinfo::link_check(f)
}

/// The netguard thread body. Returns when the engine shuts down.
pub fn run(engine: &Engine) {
    let iface = engine.info.iface.clone();
    let own = engine.info.ip;
    let start = hostclock::host_ns();
    let mut querier = Querier::new(own, start, jitter);
    let mut refresher = Refresher::new(jitter);
    let state_file = state_path(&engine.info.config_path);
    let subnet = subnet_text(own, crate::netif::netmask_of(&iface.name, own));
    // The sighting last written or read back: rewritten only when the
    // querier is heard again (its 24 h then start later) or another one is.
    let mut persisted: Option<OtherSeen> = None;
    if let Ok(text) = std::fs::read_to_string(&state_file) {
        if let Some((ip, left)) = restore_text(&text, &iface.name, &subnet, unix_ms()) {
            log::info!(
                "igmp: IGMP querier {} was heard on {} in the last 24 h; the backup querier \
                 stays off in auto mode",
                label(ip),
                iface.name
            );
            let seen = OtherSeen {
                ip,
                until_ns: start + left,
            };
            querier.restore_other_seen(seen);
            persisted = Some(seen);
        }
    }
    let mut next_peer_check = start;
    let mut raw: Option<RawIgmp> = None;
    let mut raw_state = RawState::Starting;
    let mut next_open = start;
    let mut warned = false;
    let facts =
        |i: &crate::netif::NetInterface| netinfo::interface_facts(&i.name, i.loopback, i.wireless);
    let mut ifacts = facts(&iface);
    log::info!(
        "network check: {} is {}{}",
        iface.name,
        ifacts.kind.text(),
        ifacts
            .usb
            .as_ref()
            .map(|u| format!(
                " ({} {})",
                u.vendor.as_deref().unwrap_or(""),
                u.product.as_deref().unwrap_or("")
            ))
            .unwrap_or_default()
    );
    let mut next_link = start + LINK_NS;
    let mut traffic = Traffic::default();
    let mut next_traffic = start;
    let exe = std::env::current_exe().ok();
    let mut firewall: Option<FirewallFacts> = None;
    let mut firewall_ns: Option<u64> = None;
    let mut ptp_hist = PtpHistory::new();
    let mut rx_tracker = RxStopTracker::default();
    let mut next_tick = start;
    let mut buf = [0u8; 2048];
    let mut send_errors = 0u64;
    let mut last_send_error: Option<String> = None;
    let mut last_state = "";
    let mut last_other: Option<Ipv4Addr> = None;
    let mut last_refresh: Option<RefreshState> = None;

    while !engine.shutdown.load(Ordering::Relaxed) {
        let mut now = hostclock::host_ns();
        if raw.is_none() && next_open != u64::MAX && now >= next_open {
            match igmp_sock::open(own, &iface.name) {
                Ok(s) => {
                    log::info!(
                        "igmp: raw IGMP sockets open on {} ({own}); listening for an IGMP querier",
                        iface.name
                    );
                    querier.sockets_opened(now);
                    raw = Some(s);
                    raw_state = RawState::Ok;
                }
                Err(e) => {
                    let reason = e.reason();
                    if !warned {
                        log::warn!("igmp: {reason} Backup querier and membership refresh are off.");
                        warned = true;
                    }
                    next_open = if e.retry() {
                        now + RETRY_OPEN_NS
                    } else {
                        u64::MAX
                    };
                    raw_state = RawState::Unavailable(reason);
                }
            }
        }

        // Wait for IGMP from other devices, or just sleep.
        match &raw {
            Some(s) => {
                let mut pfd = libc::pollfd {
                    fd: s.recv_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one valid pollfd.
                let rc = unsafe { libc::poll(&mut pfd, 1, POLL_MS) };
                now = hostclock::host_ns();
                if rc > 0 {
                    for _ in 0..DRAIN_MAX {
                        let n = match s.recv(&mut buf) {
                            Ok(Some(n)) => n,
                            Ok(None) => break,
                            Err(e) => {
                                log::debug!("igmp: receive: {e}");
                                break;
                            }
                        };
                        handle(engine, &mut querier, &mut refresher, now, &buf[..n]);
                    }
                }
                s.drain_send_socket();
            }
            None => std::thread::sleep(std::time::Duration::from_millis(POLL_MS as u64)),
        }

        // A sighting of a querier that has since shown up as an EtherAudio
        // Mac (its SAP announcement came after its first query, or the
        // sighting was restored from the file): forget it, on disk too.
        if now >= next_peer_check {
            next_peer_check = now + PEER_CHECK_NS;
            if let Some(seen) = querier.other_seen() {
                if !seen.ip.is_unspecified()
                    && engine.is_etheraudio_peer(seen.ip)
                    && querier.forget_peer(seen.ip)
                {
                    log::info!(
                        "igmp: IGMP querier {} is an EtherAudio Mac; it no longer keeps the \
                         backup querier off",
                        seen.ip
                    );
                }
            }
        }
        if persisted.is_some() && querier.other_seen().is_none() {
            persisted = None;
            match std::fs::remove_file(&state_file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    log::warn!("igmp: removing {}: {e}", state_file.display())
                }
                _ => {}
            }
        }

        // A querier that is not an EtherAudio Mac: remember it (24 h).
        if let Some(seen) = querier.other_seen() {
            let due = persisted
                .is_none_or(|p| p.ip != seen.ip || seen.until_ns >= p.until_ns + PERSIST_NS);
            if due {
                persisted = Some(seen);
                let left_ms =
                    seen.until_ns.saturating_sub(now).min(igmp::OTHER_SEEN_NS) / 1_000_000;
                let seen_unix = unix_ms().saturating_sub(igmp::OTHER_SEEN_NS / 1_000_000 - left_ms);
                let text = state_text(&iface.name, &subnet, seen.ip, seen_unix);
                if let Err(e) = write_state(&state_file, &text) {
                    log::warn!("igmp: saving {}: {e}", state_file.display());
                }
            }
        }

        if now < next_tick {
            continue;
        }
        next_tick = now + TICK_NS;
        if now >= next_link {
            next_link = now + LINK_NS;
            ifacts = facts(&iface);
        }
        if now >= next_traffic {
            next_traffic = now + TRAFFIC_NS;
            if let Some(d) = netinfo::if_data(&iface.name) {
                traffic.sample(now, d.ibytes, d.obytes);
            }
        }
        let asked = engine
            .netguard
            .firewall_wanted
            .swap(false, Ordering::Relaxed);
        let firewall_due = match firewall_ns {
            None => true,
            Some(t) => now >= t + FIREWALL_NS || (asked && now >= t + FIREWALL_ASKED_NS),
        };
        if firewall_due {
            if let Some(exe) = &exe {
                firewall = Some(netinfo::firewall_facts(exe));
            }
            firewall_ns = Some(now);
        }
        let link = ifacts.link;
        let inp = engine.netguard_inputs();
        let qi = QuerierInputs {
            mode: inp.querier_mode,
            loopback: iface.loopback,
            wireless: iface.wireless,
            raw_ok: raw.is_some(),
            multicast_active: inp.multicast_active,
            link: link_of(&link),
        };
        if querier.tick(now, &qi) {
            if let Some(s) = &raw {
                match s.send_query() {
                    Ok(()) => refresher.after_own_query(now),
                    Err(e) => {
                        send_errors += 1;
                        last_send_error = Some(format!("query: {e}"));
                    }
                }
            }
        }
        refresher.set_groups(now, &inp.groups);
        let st = querier.status(now);
        let rstate = igmp::refresh_state(
            inp.settings.igmp_refresh,
            querier.is_querier(),
            iface.loopback,
            raw.is_some(),
            !refresher.groups().is_empty(),
            querier.other_present(),
            querier.querierless(now),
        );
        let due = refresher.due(now, rstate == RefreshState::Active);
        if let Some(s) = &raw {
            for g in due {
                if let Err(e) = s.send_report(g) {
                    send_errors += 1;
                    last_send_error = Some(format!("report for {g}: {e}"));
                }
            }
        }

        // Log the transitions.
        if st.state != last_state {
            match st.state {
                "querier" => log::info!(
                    "igmp: no IGMP querier heard on {}; EtherAudio is now the backup querier \
                     (one general query every {} s)",
                    iface.name,
                    igmp::QUERY_INTERVAL_NS / S
                ),
                "off" if last_state == "querier" => log::info!(
                    "igmp: EtherAudio stopped querying ({})",
                    st.off_reason.map(OffReason::as_str).unwrap_or("off")
                ),
                _ => {}
            }
            last_state = st.state;
        }
        let other_ip = st.other.map(|o| o.ip);
        if other_ip != last_other {
            if let Some(o) = &st.other {
                log::info!(
                    "igmp: IGMP querier heard on {}: {} (IGMPv{}){}",
                    iface.name,
                    label(o.ip),
                    o.version,
                    if o.etheraudio {
                        ", an EtherAudio Mac"
                    } else {
                        ""
                    }
                );
            }
            last_other = other_ip;
        }
        if last_refresh != Some(rstate) {
            if rstate == RefreshState::Active || last_refresh == Some(RefreshState::Active) {
                log::info!(
                    "igmp: membership refresh {} ({} groups)",
                    rstate.as_str(),
                    refresher.groups().len()
                );
            }
            last_refresh = Some(rstate);
        }

        // The network check.
        let clock = engine.clock_status();
        let mut leaders: Vec<String> = clock
            .foreign_masters
            .iter()
            .filter(|f| f.qualified && f.current)
            .map(|f| f.gm_identity.to_dashed_hex())
            .collect();
        leaders.sort();
        leaders.dedup();
        let ps = PtpSample {
            enabled: clock.ptp_enabled,
            follower: clock.role == ea_core::ptp::PtpRole::Follower,
            locked: clock.locked,
            outliers: clock.stats.outliers_ignored,
            steps: clock.stats.steps,
            master_changes: clock.stats.master_changes,
            sync_lost: clock.sync_lost,
            delay_missing: clock.delay_missing,
            leader_conflict: clock.leader_conflict.is_some(),
            leaders,
        };
        ptp_hist.update(now, &ps);
        rx_tracker.update(now, &inp.rx);
        let ptp = ptp_hist.summary(now, &ps);
        let rx_stops = rx_tracker.stops();
        let qos = QosProfile::parse(&inp.settings.qos).unwrap_or_default();
        let (rx_mbps, tx_mbps) = traffic.mbps();
        let querierless = querier.querierless(now);
        let findings = netcheck::findings(&CheckInput {
            now_ns: now,
            iface: &ifacts,
            multicast_active: inp.multicast_active,
            multicast_rx: inp.multicast_rx,
            raw: match &raw_state {
                RawState::Starting => RawView::Starting,
                RawState::Ok => RawView::Ok,
                RawState::Unavailable(r) => RawView::Unavailable(r),
            },
            querier: Some(&st),
            querierless,
            refresh: Some(rstate),
            qos,
            firewall: firewall.as_ref(),
            ptp: &ptp,
            rx_stops: &rx_stops,
            other_clock_sources: &inp.other_clock_sources,
            rx_mbps,
            tx_mbps,
        });
        engine.netguard.set(NetGuardStatus {
            started: true,
            raw: raw_state.clone(),
            querier: Some(st),
            refresh: Some(RefreshStatus {
                state: rstate,
                setting: inp.settings.igmp_refresh,
                groups: refresher.groups(),
                reports_sent: refresher.reports_sent(),
                last_ns: refresher.last_ns(),
            }),
            querierless,
            iface: ifacts.clone(),
            multicast_active: inp.multicast_active,
            send_errors,
            last_send_error: last_send_error.clone(),
            firewall,
            firewall_checked_ns: firewall_ns,
            rx_mbps,
            tx_mbps,
            ptp,
            rx_stops,
            qos,
            findings,
            checked_ns: now,
        });
    }
}

/// Byte counters of the interface over the last [`TRAFFIC_WINDOW_NS`].
#[derive(Debug, Default)]
struct Traffic {
    last: Option<(u64, u64)>,
    /// (host ns, bytes in, bytes out) accumulated since the first sample.
    samples: VecDeque<(u64, u64, u64)>,
}

/// Counter difference; a counter below `u32::MAX` that went back wrapped
/// at 32 bits (macOS `if_data`).
fn counter_delta(new: u64, old: u64) -> u64 {
    if new >= old {
        new - old
    } else if old <= u64::from(u32::MAX) {
        new + (1 << 32) - old
    } else {
        0
    }
}

impl Traffic {
    fn sample(&mut self, now: u64, ibytes: u64, obytes: u64) {
        let (acc_in, acc_out) = match (self.last, self.samples.back()) {
            (Some((i, o)), Some(&(_, ai, ao))) => {
                (ai + counter_delta(ibytes, i), ao + counter_delta(obytes, o))
            }
            _ => (0, 0),
        };
        self.last = Some((ibytes, obytes));
        self.samples.push_back((now, acc_in, acc_out));
        while self
            .samples
            .front()
            .is_some_and(|(t, _, _)| *t + TRAFFIC_WINDOW_NS < now)
        {
            self.samples.pop_front();
        }
    }

    /// Receive and send rate in Mbit/s.
    fn mbps(&self) -> (Option<f64>, Option<f64>) {
        match (self.samples.front(), self.samples.back()) {
            (Some(&(t0, i0, o0)), Some(&(t1, i1, o1))) if t1 > t0 => {
                let secs = (t1 - t0) as f64 / 1e9;
                let rate = |a: u64, b: u64| Some((b - a) as f64 * 8.0 / secs / 1e6);
                (rate(i0, i1), rate(o0, o1))
            }
            _ => (None, None),
        }
    }
}

/// One received datagram.
fn handle(engine: &Engine, q: &mut Querier, r: &mut Refresher, now: u64, d: &[u8]) {
    let Ok(rx) = igmp::parse_datagram(d) else {
        return;
    };
    match rx.msg {
        Message::Query(query) => {
            r.note_query(now, query.max_resp_ns());
            if rx.src == engine.info.ip {
                return;
            }
            let peer = !rx.src.is_unspecified() && engine.is_etheraudio_peer(rx.src);
            match q.heard_query(now, rx.src, &query, peer) {
                Heard::Yielded => log::info!(
                    "igmp: IGMP querier {} has a lower address; EtherAudio stopped querying",
                    label(rx.src)
                ),
                Heard::ZeroSourceIgnored => log::debug!(
                    "igmp: single query from a switch (no address); not counted as a querier yet"
                ),
                _ => {}
            }
        }
        _ => q.heard_other_message(rx.src),
    }
}

/// A querier's address for people: switches that query without an
/// address show as such.
pub fn label(ip: Ipv4Addr) -> String {
    if ip.is_unspecified() {
        "switch (no address)".to_owned()
    } else {
        ip.to_string()
    }
}

fn s_ago(now: u64, t: u64) -> u64 {
    now.saturating_sub(t) / S
}

/// Plain words for the querier state.
pub fn querier_text(q: &QuerierStatus, now: u64) -> String {
    match q.state {
        "querier" => format!(
            "No other IGMP querier was heard. EtherAudio is the backup querier (one query every \
             {} s).",
            igmp::QUERY_INTERVAL_NS / S
        ),
        "other_querier" => match &q.other {
            Some(o) => other_text(o),
            None => "Another IGMP querier is active.".to_owned(),
        },
        "listening" => format!(
            "Listening for another IGMP querier ({} s left).",
            q.listen_left_ns.unwrap_or(0).div_ceil(S)
        ),
        _ => match q.off_reason {
            Some(r) => off_text(r, q.other_seen.as_ref(), now),
            None => "Off.".to_owned(),
        },
    }
}

fn other_text(o: &OtherQuerier) -> String {
    format!(
        "Another IGMP querier is active: {}{} (IGMPv{}).",
        label(o.ip),
        if o.etheraudio {
            ", an EtherAudio Mac"
        } else {
            ""
        },
        o.version
    )
}

/// Plain words for why the querier is off.
pub fn off_text(r: OffReason, seen: Option<&OtherSeen>, _now: u64) -> String {
    match r {
        OffReason::Setting => "The backup IGMP querier is turned off in the settings.".into(),
        OffReason::Loopback => "Not used on the loopback interface.".into(),
        OffReason::RawUnavailable => "EtherAudio cannot send IGMP messages here.".into(),
        OffReason::WiFi => "Not used on Wi-Fi. Set the querier to on to use it anyway.".into(),
        OffReason::LinkDown => "The network link is down.".into(),
        OffReason::LinkSlow(m) => format!(
            "The link runs at {m} Mbit/s. A querier receives all multicast audio on the \
             network, so EtherAudio only steps in on a 1 Gbit/s or faster link."
        ),
        OffReason::HalfDuplex => {
            "The link runs at half duplex, so EtherAudio does not step in as querier.".into()
        }
        OffReason::LinkUnknown => {
            "The link speed is not reported, so EtherAudio does not step in as querier.".into()
        }
        OffReason::NoMulticastAudio => {
            "Not needed: EtherAudio is not sending or receiving multicast audio.".into()
        }
        OffReason::OtherQuerierSeen => format!(
            "Another IGMP querier ({}) was heard on this network in the last 24 hours, so \
             EtherAudio does not step in.",
            seen.map(|s| label(s.ip))
                .unwrap_or_else(|| "a switch or router".into())
        ),
        OffReason::CannotHear => "EtherAudio queried for 5 minutes but heard no IGMP messages \
            from other devices, so it cannot confirm that it would hear another querier. It \
            stopped querying to be safe."
            .into(),
    }
}

/// Plain words for the refresh state.
pub fn refresh_text(r: &RefreshStatus) -> String {
    match r.state {
        RefreshState::Active if !r.setting => format!(
            "Turned off in the settings, but while EtherAudio is the IGMP querier it reports \
             this Mac's {} multicast subscriptions after each of its own queries (macOS does \
             not hear them).",
            r.groups.len()
        ),
        RefreshState::Active => format!(
            "Keeping {} multicast subscriptions alive (one report each every {} s).",
            r.groups.len(),
            igmp::REFRESH_INTERVAL_NS / S
        ),
        RefreshState::Listening => "Waiting to see whether the network has an IGMP querier.".into(),
        RefreshState::NotNeeded => {
            "Not needed: another IGMP querier is active and macOS answers it.".into()
        }
        RefreshState::Off => "Turned off in the settings.".into(),
        RefreshState::Unavailable => "EtherAudio cannot keep its multicast subscriptions alive \
            on a switch without an IGMP querier, because it is not running as the system \
            service."
            .into(),
        RefreshState::Loopback => "Not used on the loopback interface.".into(),
        RefreshState::Idle => "No multicast subscriptions to keep alive.".into(),
    }
}

/// The `igmp` object of `GET /api/v1/status` (SPEC 7.8, 7.9).
pub fn igmp_json(st: &NetGuardStatus, now: u64) -> Value {
    let (raw, raw_error) = match &st.raw {
        RawState::Starting => ("starting", None),
        RawState::Ok => ("ok", None),
        RawState::Unavailable(r) => ("unavailable", Some(r.clone())),
    };
    let querier = match &st.querier {
        None => json!({ "state": "starting" }),
        Some(q) => json!({
            "mode": q.mode.as_str(),
            "state": q.state,
            "off_reason": q.off_reason.map(OffReason::as_str),
            "text": querier_text(q, now),
            "other": q.other.map(|o| json!({
                "ip": o.ip.to_string(),
                "label": label(o.ip),
                "version": o.version,
                "last_heard_s_ago": s_ago(now, o.last_heard_ns),
                "interval_s": o.interval_ns.map(|i| i / S),
                "etheraudio": o.etheraudio,
            })),
            "other_querier_seen": q.other_seen.map(|s| json!({
                "ip": s.ip.to_string(),
                "label": label(s.ip),
            })),
            "queries_sent": q.queries_sent,
            "last_query_s_ago": q.last_query_ns.map(|t| s_ago(now, t)),
            "interval_s": igmp::QUERY_INTERVAL_NS / S,
            "listen_left_s": q.listen_left_ns.map(|l| l.div_ceil(S)),
            "querier_for_s": q.querier_since_ns.map(|t| s_ago(now, t)),
            "cannot_confirm": q.cannot_confirm,
        }),
    };
    let refresh = match &st.refresh {
        None => json!({ "state": "starting" }),
        Some(r) => json!({
            "state": r.state.as_str(),
            "text": refresh_text(r),
            "groups": r.groups.iter().map(|g| g.to_string()).collect::<Vec<_>>(),
            "reports_sent": r.reports_sent,
            "last_refresh_s_ago": r.last_ns.map(|t| s_ago(now, t)),
            "interval_s": igmp::REFRESH_INTERVAL_NS / S,
        }),
    };
    let q = st.querier.as_ref();
    json!({
        "raw_socket": raw,
        "raw_socket_error": raw_error,
        "router_alert": st.raw == RawState::Ok,
        "queries_heard": q.map(|q| q.queries_heard).unwrap_or(0),
        "reports_heard": q.map(|q| q.reports_heard).unwrap_or(0),
        "multicast_audio": st.multicast_active,
        "send_errors": st.send_errors,
        "last_send_error": st.last_send_error,
        "link": {
            "active": st.link().active,
            "speed_mbps": st.link().speed_mbps,
            "duplex": st.link().duplex.map(|d| d.as_str()),
            "mtu": st.link().mtu,
        },
        "querier": querier,
        "refresh": refresh,
    })
}

/// A host time `t` as Unix ms.
fn unix_at(now: u64, now_unix_ms: u64, t: u64) -> u64 {
    now_unix_ms.saturating_sub(now.saturating_sub(t) / 1_000_000)
}

fn finding_json(f: &Finding) -> Value {
    json!({
        "id": f.id,
        "severity": f.severity.as_str(),
        "title": f.title,
        "fix": f.fix,
        "surface": f.surface,
    })
}

/// The interface object of `GET /api/v1/network`.
fn interface_json(st: &NetGuardStatus, ip: Ipv4Addr) -> Value {
    let f = &st.iface;
    json!({
        "name": f.name,
        "ip": ip.to_string(),
        "kind": f.kind.as_str(),
        "kind_text": f.kind.text(),
        "usb": f.usb.as_ref().map(|u| json!({
            "vendor": u.vendor,
            "product": u.product,
            "vendor_id": u.vendor_id.map(|v| format!("{v:04x}")),
            "product_id": u.product_id.map(|p| format!("{p:04x}")),
            "speed_mbps": u.link_bps.map(|b| b / 1_000_000),
            "speed_text": u.link_bps.map(netinfo::usb_speed_text),
            "slowest_mbps": u.slowest_bps.map(|b| b / 1_000_000),
            "hubs": u.hubs,
        })),
        "driver": f.driver,
        "controller": f.controller,
        "link_active": f.link.active,
        "speed_mbps": f.link.speed_mbps,
        "speed_source": f.speed_source,
        "duplex": f.link.duplex.map(|d| d.as_str()),
        "flow_control": f.flow_control,
        "eee": f.eee,
        "mtu": f.link.mtu,
        "wireless": f.kind == netinfo::IfKind::WiFi,
    })
}

fn r1(x: Option<f64>) -> Option<f64> {
    x.map(|v| (v * 10.0).round() / 10.0)
}

/// The network check part of `GET /api/v1/network` (SPEC 7.8, 7.9):
/// `checked_s_ago`, `interface`, `traffic`, `firewall`, `ptp`, `receive`
/// and `findings`. Fields are null before the first check.
pub fn check_json(st: &NetGuardStatus, ip: Ipv4Addr, now: u64, now_unix_ms: u64) -> Value {
    if !st.started {
        return json!({
            "checked_s_ago": null,
            "interface": null,
            "traffic": null,
            "firewall": null,
            "ptp": null,
            "receive": null,
            "findings": [],
        });
    }
    let p = &st.ptp;
    let stops: Vec<Value> = st
        .rx_stops
        .iter()
        .rev()
        .map(|x| {
            json!({
                "subscription": x.id,
                "name": x.name,
                "group": x.group.map(|g| g.to_string()),
                "at_unix_ms": unix_at(now, now_unix_ms, x.at_ns),
                "s_ago": s_ago(now, x.at_ns),
                "after_start_s": x.after_start_ns.map(|a| a / S),
                "stopped_for_s": x.recovered_ns.map(|r| r.saturating_sub(x.at_ns) / S),
                "recovered": x.recovered_ns.is_some(),
                "source_gone": x.source_gone,
                "added_by_sdp": x.manual,
                "snooping_timed": x.snooping_timed(),
            })
        })
        .collect();
    json!({
        "checked_s_ago": s_ago(now, st.checked_ns),
        "interface": interface_json(st, ip),
        "traffic": { "rx_mbps": r1(st.rx_mbps), "tx_mbps": r1(st.tx_mbps) },
        "firewall": st.firewall.map(|f| json!({
            "state": f.state.as_str(),
            "engine_allowed": f.engine_allowed,
            "allow_signed": f.allow_signed,
            "engine_signed": f.engine_signed,
            "checked_s_ago": st.firewall_checked_ns.map(|t| s_ago(now, t)),
        })),
        "ptp": {
            "enabled": p.enabled,
            "outliers_ignored": p.outliers_last_hour,
            "steps": p.steps_last_hour,
            "window_min": p.window_min,
            "delay_missing": p.delay_missing,
            "sync_lost": p.sync_lost,
            "other_leader": p.leader_conflict,
            "leaders": p.leaders,
            "sync_stops": p.sync_stops.iter().map(|x| json!({
                "at_unix_ms": unix_at(now, now_unix_ms, x.at_ns),
                "after_follow_s": x.after_follow_ns / S,
                "recovered": x.recovered_ns.is_some(),
            })).collect::<Vec<_>>(),
        },
        "receive": { "stops": stops },
        "findings": st.findings.iter().map(finding_json).collect::<Vec<_>>(),
    })
}

/// `status.network_check` (SPEC 7.8): the worst findings as warnings (at
/// most 3, worst first), the worst severity, and the querier, refresh and
/// markings states. `state` is `starting` before the first check.
pub fn status_summary(st: &NetGuardStatus, now: u64) -> Value {
    if !st.started {
        return json!({ "state": "starting", "warnings": [], "worst": null,
            "qos": null, "querier": null, "refresh": null, "checked_s_ago": null });
    }
    json!({
        "state": "checked",
        "warnings": netcheck::surfaced(&st.findings),
        "worst": st.findings.first().map(|f| f.severity.as_str()),
        "qos": st.qos.as_str(),
        "querier": st.querier.as_ref().map(|q| q.state),
        "refresh": st.refresh.as_ref().map(|r| r.state.as_str()),
        "checked_s_ago": s_ago(now, st.checked_ns),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::igmp_sock::RawOpenError;

    #[test]
    fn sighting_round_trip() {
        let ip = Ipv4Addr::new(10, 10, 10, 1);
        let own = Ipv4Addr::new(10, 10, 10, 50);
        let net = subnet_text(own, Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(net, "10.10.10.0/24");
        assert_eq!(subnet_text(own, None), "10.10.10.50/32");
        assert_eq!(subnet_text(own, Some(Ipv4Addr::UNSPECIFIED)), "0.0.0.0/0");
        let t = state_text("en0", &net, ip, 1_000_000);
        let hour = 3_600_000;
        assert_eq!(
            restore_text(&t, "en0", &net, 1_000_000 + hour),
            Some((ip, igmp::OTHER_SEEN_NS - 3600 * S))
        );
        // Other interface, other network (a laptop moved from the office
        // to church), too old, from the future, garbage: nothing.
        assert_eq!(restore_text(&t, "en10", &net, 1_000_000), None);
        let church = subnet_text(
            Ipv4Addr::new(192, 168, 0, 20),
            Some(Ipv4Addr::new(255, 255, 255, 0)),
        );
        assert_eq!(restore_text(&t, "en0", &church, 1_000_000), None);
        assert_eq!(restore_text(&t, "en0", &net, 1_000_000 + 24 * hour), None);
        assert_eq!(restore_text(&t, "en0", &net, 999_999), None);
        assert_eq!(restore_text("{", "en0", &net, 0), None);
        // A file from before the network was saved: dropped.
        let v1 = r#"{"version":1,"interface":"en0","other_querier":{"ip":"10.10.10.1","seen_unix_ms":1000000}}"#;
        assert_eq!(restore_text(v1, "en0", &net, 1_000_000), None);
        assert_eq!(
            state_path(Path::new("/x/y/config.json")),
            Path::new("/x/y/network-state.json")
        );
    }

    #[test]
    fn texts_are_plain() {
        let seen = OtherSeen {
            ip: Ipv4Addr::UNSPECIFIED,
            until_ns: 1,
        };
        let reasons = [
            OffReason::Setting,
            OffReason::Loopback,
            OffReason::RawUnavailable,
            OffReason::WiFi,
            OffReason::LinkDown,
            OffReason::LinkSlow(100),
            OffReason::HalfDuplex,
            OffReason::LinkUnknown,
            OffReason::NoMulticastAudio,
            OffReason::OtherQuerierSeen,
            OffReason::CannotHear,
        ];
        let mut all: Vec<String> = reasons
            .iter()
            .map(|r| off_text(*r, Some(&seen), 0))
            .collect();
        assert!(all[9].contains("switch (no address)"), "{}", all[9]);
        for s in [
            RefreshState::Active,
            RefreshState::Listening,
            RefreshState::NotNeeded,
            RefreshState::Off,
            RefreshState::Unavailable,
            RefreshState::Loopback,
            RefreshState::Idle,
        ] {
            all.push(refresh_text(&RefreshStatus {
                state: s,
                setting: s != RefreshState::Active,
                groups: vec![],
                reports_sent: 0,
                last_ns: None,
            }));
        }
        for e in [
            RawOpenError::NotPermitted,
            RawOpenError::NoRouterAlert(std::io::Error::from_raw_os_error(libc::EINVAL)),
        ] {
            all.push(e.reason());
        }
        for t in &all {
            assert!(!t.contains('\u{2014}'), "em dash in {t:?}");
            assert!(t.ends_with('.'), "{t:?}");
        }
    }

    #[test]
    fn status_json_shape() {
        let mut q = Querier::new(Ipv4Addr::new(10, 0, 0, 5), 0, |_| 0);
        let i = QuerierInputs {
            mode: QuerierMode::Auto,
            loopback: false,
            wireless: false,
            raw_ok: true,
            multicast_active: true,
            link: LinkCheck::Ok,
        };
        for t in 0..140 {
            q.tick(t * S, &i);
        }
        let st = NetGuardStatus {
            started: true,
            raw: RawState::Ok,
            querier: Some(q.status(140 * S)),
            refresh: Some(RefreshStatus {
                state: RefreshState::Active,
                setting: true,
                groups: vec![Ipv4Addr::new(239, 69, 1, 2)],
                reports_sent: 3,
                last_ns: Some(139 * S),
            }),
            ..NetGuardStatus::default()
        };
        let v = igmp_json(&st, 140 * S);
        assert_eq!(v["raw_socket"], "ok");
        assert_eq!(v["querier"]["state"], "querier");
        assert_eq!(v["querier"]["queries_sent"], 1);
        assert_eq!(v["querier"]["last_query_s_ago"], 10);
        assert_eq!(v["refresh"]["groups"], json!(["239.69.1.2"]));
        assert_eq!(v["refresh"]["last_refresh_s_ago"], 1);
        assert!(v["querier"]["text"]
            .as_str()
            .unwrap()
            .contains("backup querier"));
        let v = igmp_json(&NetGuardStatus::default(), 0);
        assert_eq!(v["raw_socket"], "starting");
        assert_eq!(v["querier"]["state"], "starting");
    }

    #[test]
    fn traffic_rates_and_wrap() {
        let mut t = Traffic::default();
        assert_eq!(t.mbps(), (None, None));
        t.sample(0, 1000, 0);
        // 2.5 MB in, 1.25 MB out per 2 s: 10 and 5 Mbit/s.
        t.sample(2 * S, 1000 + 2_500_000, 1_250_000);
        assert_eq!(t.mbps(), (Some(10.0), Some(5.0)));
        // The 32-bit counter wraps.
        let mut t = Traffic::default();
        t.sample(0, u64::from(u32::MAX) - 499_999, 0);
        t.sample(2 * S, 2_000_000, 0);
        assert_eq!(t.mbps().0, Some(10.0));
        // Only the last 10 s count.
        let mut t = Traffic::default();
        t.sample(0, 0, 0);
        t.sample(2 * S, 100_000_000, 0);
        for k in 2..10 {
            t.sample(k * 2 * S, 100_000_000, 0);
        }
        assert_eq!(t.mbps().0, Some(0.0));
        assert_eq!(counter_delta(5, u64::from(u32::MAX) + 10), 0);
    }

    #[test]
    fn check_json_shape() {
        let v = check_json(&NetGuardStatus::default(), Ipv4Addr::LOCALHOST, 0, 0);
        assert!(v["interface"].is_null());
        assert_eq!(v["findings"], json!([]));
        let v = status_summary(&NetGuardStatus::default(), 0);
        assert_eq!(v["state"], "starting");
        let st = NetGuardStatus {
            started: true,
            iface: IfFacts {
                name: "en10".into(),
                kind: netinfo::IfKind::Usb,
                usb: Some(netinfo::UsbInfo {
                    vendor_id: Some(0x0bda),
                    product_id: Some(0x8153),
                    vendor: Some("Realtek".into()),
                    product: Some("USB 10/100/1000 LAN".into()),
                    link_bps: Some(5_000_000_000),
                    slowest_bps: Some(5_000_000_000),
                    hubs: 1,
                }),
                ..IfFacts::default()
            },
            rx_stops: vec![RxStop {
                id: "k#1".into(),
                name: "X32 : 1".into(),
                group: Some(Ipv4Addr::new(239, 69, 1, 2)),
                at_ns: 100 * S,
                after_start_ns: Some(262 * S),
                manual: false,
                recovered_ns: None,
                source_gone: false,
            }],
            findings: vec![Finding {
                id: "rx_stopped_snooping",
                severity: netcheck::Severity::Bad,
                title: "Audio stopped.".into(),
                fix: Some("Fix it.".into()),
                surface: true,
            }],
            checked_ns: 100 * S,
            ..NetGuardStatus::default()
        };
        let v = check_json(&st, Ipv4Addr::new(10, 10, 10, 90), 110 * S, 1_000_000);
        assert_eq!(v["checked_s_ago"], 10);
        assert_eq!(v["interface"]["kind"], "usb");
        assert_eq!(v["interface"]["kind_text"], "USB Ethernet adapter");
        assert_eq!(v["interface"]["ip"], "10.10.10.90");
        assert_eq!(v["interface"]["usb"]["vendor_id"], "0bda");
        assert_eq!(v["interface"]["usb"]["product_id"], "8153");
        assert_eq!(v["interface"]["usb"]["speed_text"], "USB 3 (5 Gbit/s)");
        assert_eq!(v["interface"]["usb"]["hubs"], 1);
        let stop = &v["receive"]["stops"][0];
        assert_eq!(stop["after_start_s"], 262);
        assert_eq!(stop["at_unix_ms"], 990_000);
        assert_eq!(stop["snooping_timed"], true);
        assert_eq!(v["findings"][0]["severity"], "bad");
        assert!(v["firewall"].is_null());
        let s = status_summary(&st, 110 * S);
        assert_eq!(s["warnings"], json!(["Audio stopped. Fix it."]));
        assert_eq!(s["worst"], "bad");
        assert_eq!(s["qos"], "aes67");
    }
}
