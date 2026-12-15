// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! IGMP for network protection (SPEC 7.9): packet building and parsing,
//! the backup querier and the membership refresh schedule.
//!
//! Everything here is pure: no sockets, time is passed in (host ns) and
//! random jitter is injected, so the tests drive it with fake time. The
//! raw sockets live in `igmp_sock`, the thread in `netguard`.
//!
//! Why these choices (SPEC 7.9 has the long form):
//! - Queries are IGMPv2 general queries. Every snooping switch parses v2,
//!   and IGMPv3 hosts that hear a v2 query answer with v2 reports sent to
//!   the group address, which cheap snooping switches understand.
//! - One query every 60 s (the RFC default is 125 s): snooping switches
//!   forget a group after about 260 s (the RFC Group Membership Interval),
//!   some small ones after 125 to 180 s. At 60 s with a 10 s response
//!   window a member's report lands within 70 s, and two lost queries in a
//!   row still fit under 180 s.
//! - Election is plain RFC 2236 6 / RFC 3376 6.6.2 once querying (the
//!   lowest address wins). Being polite is done before querying instead:
//!   EtherAudio first listens for 130 s, and in `auto` mode it never steps
//!   in on a network where another querier that is not an EtherAudio Mac
//!   was heard in the last 24 h (`other_querier_seen`). Yielding to a
//!   higher address would create gaps: that querier has already heard
//!   EtherAudio's lower address and stopped too.
//! - Membership reports are never sent inside a query's response window
//!   (report suppression could cancel another host's answer) and never
//!   before a full listen period without a querier (a v2 report would put
//!   an unheard IGMPv3 router into compatibility mode). Leaves are never
//!   sent: a leave can make a switch prune the port.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

/// All-systems group, destination of general queries.
pub const ALL_SYSTEMS: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 1);
/// IGMP message types.
pub const TYPE_QUERY: u8 = 0x11;
pub const TYPE_V1_REPORT: u8 = 0x12;
pub const TYPE_V2_REPORT: u8 = 0x16;
pub const TYPE_LEAVE: u8 = 0x17;
pub const TYPE_V3_REPORT: u8 = 0x22;

const S: u64 = 1_000_000_000;

/// Query interval while EtherAudio is the querier.
pub const QUERY_INTERVAL_NS: u64 = 60 * S;
/// Max response time of EtherAudio's queries, in tenths of a second.
pub const MAX_RESP_DS: u8 = 100;
/// [`MAX_RESP_DS`] in ns.
pub const MAX_RESP_NS: u64 = 10 * S;
/// Startup queries: this many, [`STARTUP_INTERVAL_NS`] apart (RFC:
/// robustness count, query interval / 4).
pub const STARTUP_COUNT: u8 = 2;
pub const STARTUP_INTERVAL_NS: u64 = 15 * S;
/// Listen this long (plus up to [`JITTER_NS`]) for another querier before
/// stepping in. Longer than the RFC default query interval (125 s), so a
/// standard querier is always heard first.
pub const LISTEN_NS: u64 = 130 * S;
/// Random jitter added to the listen period and to the other querier
/// present timer, so two EtherAudio Macs do not act in the same second.
pub const JITTER_NS: u64 = 10 * S;
/// Other querier present interval when nothing better is known (RFC
/// default: 2 × 125 s + 5 s).
pub const OQP_DEFAULT_NS: u64 = 255 * S;
/// Bounds of the other querier present interval.
pub const OQP_MIN_NS: u64 = 65 * S;
pub const OQP_MAX_NS: u64 = 300 * S;
/// Queries with source 0.0.0.0 (a switch's snooping proxy) count as a
/// querier only after two of them, at least [`ZERO_SRC_MIN_GAP_NS`] apart
/// and within [`ZERO_SRC_WINDOW_NS`]: one-off topology-change queries come
/// alone or in quick bursts.
pub const ZERO_SRC_WINDOW_NS: u64 = 300 * S;
pub const ZERO_SRC_MIN_GAP_NS: u64 = 20 * S;
/// How long a heard querier that is not an EtherAudio Mac keeps `auto`
/// mode from stepping in.
pub const OTHER_SEEN_NS: u64 = 24 * 3600 * S;
/// In `auto` mode, querying this long without hearing a single IGMP
/// message from another device means EtherAudio cannot confirm that it
/// would hear another querier: it stops querying.
pub const CANNOT_HEAR_NS: u64 = 300 * S;
/// ... and only after at least this many queries.
pub const CANNOT_HEAR_MIN_QUERIES: u64 = 3;
/// Membership refresh period, plus or minus half of
/// [`REFRESH_JITTER_NS`].
pub const REFRESH_INTERVAL_NS: u64 = 60 * S;
pub const REFRESH_JITTER_NS: u64 = 10 * S;
/// A new group is reported this soon, then once more
/// [`NEW_GROUP_REPEAT_NS`] later (RFC robustness: two unsolicited reports).
pub const NEW_GROUP_DELAY_NS: u64 = S;
pub const NEW_GROUP_REPEAT_NS: u64 = 2 * S;
/// While EtherAudio is the querier its own reports go out this long after
/// each of its queries: just after the response window.
pub const REPORT_AFTER_QUERY_NS: u64 = MAX_RESP_NS + S;

// ---------------------------------------------------------------- packets

/// The Internet checksum (RFC 1071) of `data`.
pub fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut chunks = data.chunks_exact(2);
    for c in &mut chunks {
        sum += u32::from(u16::from_be_bytes([c[0], c[1]]));
    }
    if let [b] = chunks.remainder() {
        sum += u32::from(*b) << 8;
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn with_checksum(mut m: [u8; 8]) -> [u8; 8] {
    m[2] = 0;
    m[3] = 0;
    let c = checksum(&m).to_be_bytes();
    m[2] = c[0];
    m[3] = c[1];
    m
}

/// An IGMPv2 general query (8 bytes, group 0.0.0.0).
pub fn v2_general_query(max_resp_ds: u8) -> [u8; 8] {
    with_checksum([TYPE_QUERY, max_resp_ds, 0, 0, 0, 0, 0, 0])
}

/// An IGMPv2 membership report for `group` (sent to `group`). This is the
/// only report EtherAudio builds; there is deliberately no leave builder.
pub fn v2_report(group: Ipv4Addr) -> [u8; 8] {
    let g = group.octets();
    with_checksum([TYPE_V2_REPORT, 0, 0, 0, g[0], g[1], g[2], g[3]])
}

/// RFC 3376 4.1.1 / 4.1.7 code: values of 128 and more are a floating
/// point form (exponent in bits 4-6, mantissa in bits 0-3).
pub fn decode_code(code: u8) -> u32 {
    if code < 128 {
        u32::from(code)
    } else {
        let mant = u32::from(code & 0x0f);
        let exp = u32::from((code >> 4) & 0x07);
        (mant | 0x10) << (exp + 3)
    }
}

/// A received query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Query {
    /// 1, 2 or 3 (by length and max response code, RFC 3376 7.1).
    pub version: u8,
    /// 0.0.0.0 for a general query.
    pub group: Ipv4Addr,
    /// Max response time in ms (10 s for v1).
    pub max_resp_ms: u32,
    /// v3 only: robustness variable (0 = not set).
    pub qrv: Option<u8>,
    /// v3 only: the querier's query interval in seconds.
    pub qqi_s: Option<u32>,
}

impl Query {
    pub fn is_general(&self) -> bool {
        self.group.is_unspecified()
    }

    pub fn max_resp_ns(&self) -> u64 {
        u64::from(self.max_resp_ms) * 1_000_000
    }
}

/// A received IGMP message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    Query(Query),
    /// IGMPv1 (version 1) or v2 (version 2) membership report.
    Report {
        version: u8,
        group: Ipv4Addr,
    },
    /// IGMPv3 report with this many group records.
    ReportV3 {
        records: u16,
    },
    Leave {
        group: Ipv4Addr,
    },
    Other {
        kind: u8,
    },
}

/// A received datagram: IP addresses and the IGMP message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Received {
    pub src: Ipv4Addr,
    pub dst: Ipv4Addr,
    pub ttl: u8,
    pub msg: Message,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// Shorter than an IP header plus 8 bytes.
    Short,
    NotIpv4,
    NotIgmp,
    /// A query whose length is neither 8 nor at least 12 (RFC 3376 7.1:
    /// ignore it).
    BadLength,
    BadChecksum,
}

/// Parses a datagram from a raw IGMP socket: IP header then IGMP.
///
/// The IGMP offset comes from the header length (IHL × 4) and the IGMP
/// length from the received byte count. `ip_len` and `ip_off` are ignored:
/// BSD raw sockets deliver them in host byte order, some minus the header
/// length.
pub fn parse_datagram(d: &[u8]) -> Result<Received, ParseError> {
    if d.len() < 20 {
        return Err(ParseError::Short);
    }
    if d[0] >> 4 != 4 {
        return Err(ParseError::NotIpv4);
    }
    let ihl = usize::from(d[0] & 0x0f) * 4;
    if ihl < 20 || d.len() < ihl + 8 {
        return Err(ParseError::Short);
    }
    if d[9] != 2 {
        return Err(ParseError::NotIgmp);
    }
    let src = Ipv4Addr::new(d[12], d[13], d[14], d[15]);
    let dst = Ipv4Addr::new(d[16], d[17], d[18], d[19]);
    let ttl = d[8];
    let m = &d[ihl..];
    if checksum(m) != 0 {
        return Err(ParseError::BadChecksum);
    }
    let group = Ipv4Addr::new(m[4], m[5], m[6], m[7]);
    let msg = match m[0] {
        TYPE_QUERY => {
            if m.len() == 8 {
                if m[1] == 0 {
                    Message::Query(Query {
                        version: 1,
                        group,
                        max_resp_ms: 10_000,
                        qrv: None,
                        qqi_s: None,
                    })
                } else {
                    Message::Query(Query {
                        version: 2,
                        group,
                        max_resp_ms: u32::from(m[1]) * 100,
                        qrv: None,
                        qqi_s: None,
                    })
                }
            } else if m.len() >= 12 {
                Message::Query(Query {
                    version: 3,
                    group,
                    max_resp_ms: decode_code(m[1]) * 100,
                    qrv: Some(m[8] & 0x07),
                    qqi_s: Some(decode_code(m[9])),
                })
            } else {
                return Err(ParseError::BadLength);
            }
        }
        TYPE_V1_REPORT => Message::Report { version: 1, group },
        TYPE_V2_REPORT => Message::Report { version: 2, group },
        TYPE_LEAVE => Message::Leave { group },
        TYPE_V3_REPORT => Message::ReportV3 {
            records: u16::from_be_bytes([m[6], m[7]]),
        },
        kind => Message::Other { kind },
    };
    Ok(Received { src, dst, ttl, msg })
}

/// True for a group EtherAudio may report: multicast, outside the
/// link-local control block 224.0.0.0/24 (never reported, RFC 2236 6).
pub fn reportable(g: Ipv4Addr) -> bool {
    g.is_multicast() && !(g.octets()[0] == 224 && g.octets()[1] == 0 && g.octets()[2] == 0)
}

// ---------------------------------------------------------------- querier

/// `network.igmp_querier`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QuerierMode {
    /// Step in only when it is safe (SPEC 7.9).
    #[default]
    Auto,
    Off,
    /// Forced: also on Wi-Fi, slow links and networks where another
    /// querier was heard before. Still follows the RFC election.
    On,
}

impl QuerierMode {
    pub fn parse(s: &str) -> Option<QuerierMode> {
        match s {
            "auto" => Some(QuerierMode::Auto),
            "off" => Some(QuerierMode::Off),
            "on" => Some(QuerierMode::On),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            QuerierMode::Auto => "auto",
            QuerierMode::Off => "off",
            QuerierMode::On => "on",
        }
    }
}

/// The link as far as the querier is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkCheck {
    /// 1 Gbit/s or faster (full duplex, or duplex not reported).
    Ok,
    Down,
    /// Slower than 1 Gbit/s: the speed in Mbit/s.
    Slow(u64),
    HalfDuplex,
    /// The speed is not reported.
    Unknown,
}

/// Why the querier does not query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffReason {
    Setting,
    Loopback,
    RawUnavailable,
    WiFi,
    LinkDown,
    LinkSlow(u64),
    HalfDuplex,
    LinkUnknown,
    NoMulticastAudio,
    OtherQuerierSeen,
    CannotHear,
}

impl OffReason {
    pub fn as_str(self) -> &'static str {
        match self {
            OffReason::Setting => "setting",
            OffReason::Loopback => "loopback",
            OffReason::RawUnavailable => "raw_unavailable",
            OffReason::WiFi => "wifi",
            OffReason::LinkDown => "link_down",
            OffReason::LinkSlow(_) => "link_slow",
            OffReason::HalfDuplex => "half_duplex",
            OffReason::LinkUnknown => "link_unknown",
            OffReason::NoMulticastAudio => "no_multicast_audio",
            OffReason::OtherQuerierSeen => "other_querier_seen",
            OffReason::CannotHear => "cannot_hear",
        }
    }
}

/// What the querier is given every tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuerierInputs {
    pub mode: QuerierMode,
    pub loopback: bool,
    pub wireless: bool,
    /// Both raw IGMP sockets are open, with Router Alert.
    pub raw_ok: bool,
    /// EtherAudio sends or receives multicast audio.
    pub multicast_active: bool,
    pub link: LinkCheck,
}

/// Another querier currently present.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtherQuerier {
    /// 0.0.0.0 for a switch that queries without an address.
    pub ip: Ipv4Addr,
    pub version: u8,
    pub last_heard_ns: u64,
    /// The last general query from `ip`, for measuring its interval.
    pub last_general_ns: Option<u64>,
    /// Its query interval: from QQIC (v3) or measured.
    pub interval_ns: Option<u64>,
    pub expires_ns: u64,
    pub etheraudio: bool,
}

/// A querier that is not an EtherAudio Mac, heard recently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtherSeen {
    pub ip: Ipv4Addr,
    /// `auto` mode stays out until then.
    pub until_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    /// Not taking part (an off reason applies).
    Idle,
    Listening {
        until_ns: u64,
    },
    /// Another querier is present.
    NonQuerier,
    Querier {
        since_ns: u64,
        next_query_ns: u64,
        startup_left: u8,
        sent: u64,
    },
}

/// What [`Querier::heard_query`] did with a query (for the log).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    /// EtherAudio's own query.
    Own,
    /// A lone query from 0.0.0.0: not counted as a querier yet.
    ZeroSourceIgnored,
    /// Noted as the other querier (EtherAudio is not the querier).
    Noted,
    /// EtherAudio was the querier and stopped (lower address).
    Yielded,
    /// EtherAudio is the querier and stays (higher address, RFC).
    StayedQuerier,
}

/// Public state for the status and the network check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuerierStatus {
    pub mode: QuerierMode,
    /// `off` | `listening` | `querier` | `other_querier`.
    pub state: &'static str,
    pub off_reason: Option<OffReason>,
    pub other: Option<OtherQuerier>,
    pub other_seen: Option<OtherSeen>,
    pub queries_sent: u64,
    pub last_query_ns: Option<u64>,
    pub queries_heard: u64,
    pub reports_heard: u64,
    pub listen_left_ns: Option<u64>,
    pub querier_since_ns: Option<u64>,
    /// Querier for [`CANNOT_HEAR_NS`] without hearing any IGMP message
    /// from another device (in `on` mode it keeps querying).
    pub cannot_confirm: bool,
}

/// The backup querier's election state machine (RFC 2236 6, RFC 3376
/// 6.6.2, with the listen period and the `auto` rules of SPEC 7.9).
pub struct Querier {
    own: Ipv4Addr,
    role: Role,
    mode: QuerierMode,
    off_reason: Option<OffReason>,
    other: Option<OtherQuerier>,
    /// Since when no querier was heard (or the sockets opened).
    quiet_since_ns: u64,
    zero_src: Vec<u64>,
    other_seen: Option<OtherSeen>,
    queries_sent: u64,
    last_query_ns: Option<u64>,
    queries_heard: u64,
    reports_heard: u64,
    /// Any IGMP message from another device since the sockets opened.
    heard_any: bool,
    cannot_hear: bool,
    jitter: Box<dyn FnMut(u64) -> u64 + Send>,
}

impl Querier {
    /// `jitter(max)` returns a value in `0..max`. `now_ns` starts the
    /// listen period.
    pub fn new(
        own: Ipv4Addr,
        now_ns: u64,
        jitter: impl FnMut(u64) -> u64 + Send + 'static,
    ) -> Querier {
        Querier {
            own,
            role: Role::Idle,
            mode: QuerierMode::Auto,
            off_reason: Some(OffReason::RawUnavailable),
            other: None,
            quiet_since_ns: now_ns,
            zero_src: Vec::new(),
            other_seen: None,
            queries_sent: 0,
            last_query_ns: None,
            queries_heard: 0,
            reports_heard: 0,
            heard_any: false,
            cannot_hear: false,
            jitter: Box::new(jitter),
        }
    }

    /// The sockets were (re)opened: listening starts again.
    pub fn sockets_opened(&mut self, now_ns: u64) {
        self.quiet_since_ns = now_ns;
        self.heard_any = false;
        self.cannot_hear = false;
        self.role = Role::Idle;
    }

    /// Restores a querier heard before the engine started (persisted).
    pub fn restore_other_seen(&mut self, s: OtherSeen) {
        self.other_seen = Some(s);
    }

    pub fn other_seen(&self) -> Option<OtherSeen> {
        self.other_seen
    }

    /// `ip` turned out to be an EtherAudio Mac: a sighting of it as a
    /// foreign querier is dropped. Returns true when one was dropped.
    pub fn forget_peer(&mut self, ip: Ipv4Addr) -> bool {
        if let Some(o) = self.other.as_mut().filter(|o| o.ip == ip) {
            o.etheraudio = true;
        }
        if self.other_seen.is_some_and(|s| s.ip == ip) {
            self.other_seen = None;
            true
        } else {
            false
        }
    }

    pub fn is_querier(&self) -> bool {
        matches!(self.role, Role::Querier { .. })
    }

    /// No querier anywhere: EtherAudio is the querier, or nobody was heard
    /// for a full listen period. Membership refresh runs only then.
    pub fn querierless(&self, now_ns: u64) -> bool {
        self.other.is_none()
            && (self.is_querier() || now_ns >= self.quiet_since_ns.saturating_add(LISTEN_NS))
    }

    pub fn other_present(&self) -> bool {
        self.other.is_some()
    }

    fn expire(&mut self, now: u64) {
        if self.other.is_some_and(|o| now >= o.expires_ns) {
            self.other = None;
        }
        if self.other_seen.is_some_and(|s| now >= s.until_ns) {
            self.other_seen = None;
        }
        self.zero_src
            .retain(|t| now.saturating_sub(*t) < ZERO_SRC_WINDOW_NS);
    }

    fn compute_off(&self, now: u64, i: &QuerierInputs) -> Option<OffReason> {
        if i.mode == QuerierMode::Off {
            return Some(OffReason::Setting);
        }
        if i.loopback {
            return Some(OffReason::Loopback);
        }
        if !i.raw_ok {
            return Some(OffReason::RawUnavailable);
        }
        if i.mode == QuerierMode::On {
            return None;
        }
        if i.wireless {
            return Some(OffReason::WiFi);
        }
        match i.link {
            LinkCheck::Ok => {}
            LinkCheck::Down => return Some(OffReason::LinkDown),
            LinkCheck::Slow(m) => return Some(OffReason::LinkSlow(m)),
            LinkCheck::HalfDuplex => return Some(OffReason::HalfDuplex),
            LinkCheck::Unknown => return Some(OffReason::LinkUnknown),
        }
        if !i.multicast_active {
            return Some(OffReason::NoMulticastAudio);
        }
        if self.cannot_hear {
            return Some(OffReason::CannotHear);
        }
        // Only keeps auto mode from stepping in; once querying, the RFC
        // election decides (yielding to a higher address leaves a gap).
        if !self.is_querier() && self.other_seen.is_some_and(|s| now < s.until_ns) {
            return Some(OffReason::OtherQuerierSeen);
        }
        None
    }

    fn become_querier(&mut self, now: u64) {
        self.role = Role::Querier {
            since_ns: now,
            next_query_ns: now,
            startup_left: STARTUP_COUNT,
            sent: 0,
        };
    }

    /// Advances to `now_ns`. Returns true when one general query must be
    /// sent now.
    pub fn tick(&mut self, now_ns: u64, i: &QuerierInputs) -> bool {
        let now = now_ns;
        self.expire(now);
        self.mode = i.mode;
        self.off_reason = self.compute_off(now, i);
        if self.off_reason.is_some() {
            self.role = Role::Idle;
            return false;
        }
        match self.role {
            Role::Idle => {
                if self.other.is_some() {
                    self.role = Role::NonQuerier;
                } else {
                    // Listening is passive and goes on while idle: after a
                    // long enough quiet time EtherAudio steps in at once.
                    let until = self
                        .quiet_since_ns
                        .saturating_add(LISTEN_NS + (self.jitter)(JITTER_NS));
                    if now >= until {
                        self.become_querier(now);
                    } else {
                        self.role = Role::Listening { until_ns: until };
                    }
                }
            }
            Role::Listening { until_ns } => {
                if self.other.is_some() {
                    self.role = Role::NonQuerier;
                } else if now >= until_ns {
                    self.become_querier(now);
                }
            }
            Role::NonQuerier => {
                if self.other.is_none() {
                    // Other querier present timer ran out (RFC).
                    self.become_querier(now);
                }
            }
            Role::Querier { .. } => {}
        }
        let Role::Querier {
            since_ns,
            next_query_ns,
            startup_left,
            sent,
        } = self.role
        else {
            return false;
        };
        if i.mode == QuerierMode::Auto
            && !self.heard_any
            && sent >= CANNOT_HEAR_MIN_QUERIES
            && now.saturating_sub(since_ns) >= CANNOT_HEAR_NS
        {
            self.cannot_hear = true;
            self.off_reason = Some(OffReason::CannotHear);
            self.role = Role::Idle;
            return false;
        }
        if now < next_query_ns {
            return false;
        }
        let left = startup_left.saturating_sub(1);
        self.role = Role::Querier {
            since_ns,
            next_query_ns: now
                + if left > 0 {
                    STARTUP_INTERVAL_NS
                } else {
                    QUERY_INTERVAL_NS
                },
            startup_left: left,
            sent: sent + 1,
        };
        self.queries_sent += 1;
        self.last_query_ns = Some(now);
        true
    }

    /// A query was received from `src`. `etheraudio_peer`: `src` is a
    /// known EtherAudio Mac (from SAP), which does not count for
    /// `other_querier_seen`.
    pub fn heard_query(
        &mut self,
        now: u64,
        src: Ipv4Addr,
        q: &Query,
        etheraudio_peer: bool,
    ) -> Heard {
        if src == self.own {
            return Heard::Own;
        }
        self.expire(now);
        self.queries_heard += 1;
        self.heard_any = true;
        self.cannot_hear = false;
        if src.is_unspecified() {
            let confirmed = self
                .zero_src
                .iter()
                .any(|t| now.saturating_sub(*t) >= ZERO_SRC_MIN_GAP_NS);
            if self.zero_src.len() < 8 {
                self.zero_src.push(now);
            }
            if !confirmed {
                // Not a querier yet, but it may be one whose second query
                // comes a whole interval later (125 s): the listen period
                // starts again, so EtherAudio does not query over it
                // before it is confirmed. Some switches stop for good
                // once they hear a querier that has an address.
                if !self.is_querier() {
                    self.quiet_since_ns = now;
                    if matches!(self.role, Role::Listening { .. }) {
                        self.role = Role::Idle;
                    }
                }
                return Heard::ZeroSourceIgnored;
            }
        }
        self.quiet_since_ns = now;
        if !etheraudio_peer {
            self.other_seen = Some(OtherSeen {
                ip: src,
                until_ns: now + OTHER_SEEN_NS,
            });
        } else {
            // Recognised as an EtherAudio Mac only now (its first query
            // came before its first SAP announcement).
            self.forget_peer(src);
        }
        let lower = u32::from(src) < u32::from(self.own);
        let was_querier = self.is_querier();
        if was_querier && !lower {
            return Heard::StayedQuerier;
        }
        self.note_other(now, src, q, etheraudio_peer);
        if was_querier {
            self.role = Role::NonQuerier;
            return Heard::Yielded;
        }
        if matches!(self.role, Role::Listening { .. }) {
            self.role = Role::NonQuerier;
        }
        Heard::Noted
    }

    fn note_other(&mut self, now: u64, src: Ipv4Addr, q: &Query, etheraudio: bool) {
        let prev = self.other.filter(|o| o.ip == src);
        let mut interval = prev.and_then(|o| o.interval_ns);
        let mut last_general = prev.and_then(|o| o.last_general_ns);
        if q.is_general() {
            if let Some(t) = last_general {
                let gap = now.saturating_sub(t);
                // Startup and group-specific bursts are not the interval.
                if gap >= 5 * S {
                    interval = Some(gap);
                }
            }
            last_general = Some(now);
        }
        let half_resp = q.max_resp_ns() / 2;
        let oqp = match (q.qrv, q.qqi_s) {
            (Some(qrv), Some(qqi)) if qqi > 0 => {
                let qrv = if qrv == 0 { 2 } else { u64::from(qrv) };
                interval = Some(u64::from(qqi) * S);
                qrv * u64::from(qqi) * S + half_resp
            }
            _ => match interval {
                Some(i) => 2 * i + half_resp,
                None => OQP_DEFAULT_NS,
            },
        }
        .clamp(OQP_MIN_NS, OQP_MAX_NS);
        let expires = now + oqp + (self.jitter)(JITTER_NS);
        match self.other {
            // RFC: a non-querier follows the lowest address. A higher one
            // still shows that somebody queries.
            Some(o) if o.ip != src && u32::from(src) > u32::from(o.ip) => {
                if let Some(o) = &mut self.other {
                    o.expires_ns = o.expires_ns.max(expires);
                }
            }
            _ => {
                self.other = Some(OtherQuerier {
                    ip: src,
                    version: q.version,
                    last_heard_ns: now,
                    last_general_ns: last_general,
                    interval_ns: interval,
                    expires_ns: expires,
                    etheraudio,
                });
            }
        }
    }

    /// Any other IGMP message (report, leave) from `src`: proves that
    /// EtherAudio hears IGMP from other devices.
    pub fn heard_other_message(&mut self, src: Ipv4Addr) {
        if src == self.own {
            return;
        }
        self.reports_heard += 1;
        self.heard_any = true;
        self.cannot_hear = false;
    }

    pub fn status(&self, now: u64) -> QuerierStatus {
        let (state, listen_left, since) = match self.role {
            Role::Querier { since_ns, .. } => ("querier", None, Some(since_ns)),
            _ if self.other.is_some() => ("other_querier", None, None),
            Role::Listening { until_ns } => ("listening", Some(until_ns.saturating_sub(now)), None),
            Role::NonQuerier => ("other_querier", None, None),
            Role::Idle => ("off", None, None),
        };
        QuerierStatus {
            mode: self.mode,
            state,
            off_reason: if state == "off" {
                self.off_reason
            } else {
                None
            },
            other: self.other,
            other_seen: self.other_seen.filter(|s| now < s.until_ns),
            queries_sent: self.queries_sent,
            last_query_ns: self.last_query_ns,
            queries_heard: self.queries_heard,
            reports_heard: self.reports_heard,
            listen_left_ns: listen_left,
            querier_since_ns: since,
            cannot_confirm: !self.heard_any
                && since.is_some_and(|s| now.saturating_sub(s) >= CANNOT_HEAR_NS),
        }
    }
}

// ---------------------------------------------------------------- refresh

/// Membership refresh state (`igmp.refresh.state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshState {
    /// Sending reports.
    Active,
    /// Waiting for a full listen period without a querier.
    Listening,
    /// Another querier is present: the OS answers its queries.
    NotNeeded,
    /// `network.igmp_refresh` is false.
    Off,
    /// No raw IGMP socket.
    Unavailable,
    Loopback,
    /// No groups to keep alive.
    Idle,
}

impl RefreshState {
    pub fn as_str(self) -> &'static str {
        match self {
            RefreshState::Active => "active",
            RefreshState::Listening => "listening",
            RefreshState::NotNeeded => "not_needed",
            RefreshState::Off => "off",
            RefreshState::Unavailable => "unavailable",
            RefreshState::Loopback => "loopback",
            RefreshState::Idle => "idle",
        }
    }
}

/// Decides the refresh state (SPEC 7.9). Runs on Wi-Fi and slow links
/// too: a report per group per minute costs nothing.
///
/// `querying`: EtherAudio is the querier. Then the reports run even when
/// `setting` is false: this Mac's kernel never hears EtherAudio's own
/// queries (multicast loopback is off on the IGMP socket), so these
/// reports are the only answers for this Mac's groups.
pub fn refresh_state(
    setting: bool,
    querying: bool,
    loopback: bool,
    raw_ok: bool,
    has_groups: bool,
    other_present: bool,
    querierless: bool,
) -> RefreshState {
    if !setting && !querying {
        RefreshState::Off
    } else if loopback {
        RefreshState::Loopback
    } else if !raw_ok {
        RefreshState::Unavailable
    } else if !has_groups {
        RefreshState::Idle
    } else if other_present {
        RefreshState::NotNeeded
    } else if !querierless {
        RefreshState::Listening
    } else {
        RefreshState::Active
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GroupTimer {
    due_ns: u64,
    repeats_left: u8,
}

/// Schedules unsolicited membership reports for EtherAudio's own groups.
pub struct Refresher {
    groups: BTreeMap<Ipv4Addr, GroupTimer>,
    /// No report before this: a query's response window.
    blocked_until_ns: u64,
    reports_sent: u64,
    last_ns: Option<u64>,
    jitter: Box<dyn FnMut(u64) -> u64 + Send>,
}

impl Refresher {
    pub fn new(jitter: impl FnMut(u64) -> u64 + Send + 'static) -> Refresher {
        Refresher {
            groups: BTreeMap::new(),
            blocked_until_ns: 0,
            reports_sent: 0,
            last_ns: None,
            jitter: Box::new(jitter),
        }
    }

    /// The groups to keep alive now. New ones are due in
    /// [`NEW_GROUP_DELAY_NS`] (twice); removed ones stop. Groups that are
    /// not [`reportable`] are skipped.
    pub fn set_groups(&mut self, now: u64, groups: &[Ipv4Addr]) {
        self.groups.retain(|g, _| groups.contains(g));
        for g in groups.iter().copied().filter(|g| reportable(*g)) {
            self.groups.entry(g).or_insert(GroupTimer {
                due_ns: now + NEW_GROUP_DELAY_NS,
                repeats_left: 1,
            });
        }
    }

    /// A query was sent or heard: hosts answer within `max_resp_ns`, and
    /// EtherAudio's own reports stay out of that window (an IGMPv2 host
    /// that hears a report for its group cancels its own).
    pub fn note_query(&mut self, now: u64, max_resp_ns: u64) {
        self.blocked_until_ns = self.blocked_until_ns.max(now + max_resp_ns);
    }

    /// EtherAudio sent a query: its own kernel does not hear it (loopback
    /// is off), so EtherAudio reports its groups itself, right after the
    /// response window.
    pub fn after_own_query(&mut self, now: u64) {
        self.note_query(now, MAX_RESP_NS);
        for t in self.groups.values_mut() {
            t.due_ns = now + REPORT_AFTER_QUERY_NS;
        }
    }

    /// Groups to report now (when `active`), advancing their timers.
    pub fn due(&mut self, now: u64, active: bool) -> Vec<Ipv4Addr> {
        let mut out = Vec::new();
        if !active {
            return out;
        }
        let blocked = self.blocked_until_ns;
        let mut jit = Vec::new();
        for (g, t) in self.groups.iter_mut() {
            if now < t.due_ns {
                continue;
            }
            if now < blocked {
                t.due_ns = blocked + S;
                continue;
            }
            out.push(*g);
            if t.repeats_left > 0 {
                t.repeats_left -= 1;
                t.due_ns = now + NEW_GROUP_REPEAT_NS;
            } else {
                jit.push(*g);
            }
        }
        for g in jit {
            let j = (self.jitter)(REFRESH_JITTER_NS);
            if let Some(t) = self.groups.get_mut(&g) {
                t.due_ns = now + REFRESH_INTERVAL_NS - REFRESH_JITTER_NS / 2 + j;
            }
        }
        if !out.is_empty() {
            self.reports_sent += out.len() as u64;
            self.last_ns = Some(now);
        }
        out
    }

    pub fn groups(&self) -> Vec<Ipv4Addr> {
        self.groups.keys().copied().collect()
    }

    pub fn reports_sent(&self) -> u64 {
        self.reports_sent
    }

    pub fn last_ns(&self) -> Option<u64> {
        self.last_ns
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: Ipv4Addr = Ipv4Addr::new(10, 10, 10, 90);

    fn no_jitter(_: u64) -> u64 {
        0
    }

    fn ip_header(src: Ipv4Addr, dst: Ipv4Addr, options: &[u8], igmp: &[u8]) -> Vec<u8> {
        let ihl = (20 + options.len()) / 4;
        let mut d = vec![0x40 | ihl as u8, 0xc0];
        // ip_len and ip_off deliberately garbage (host order on BSD).
        d.extend_from_slice(&[0xde, 0xad, 0, 0, 0xbe, 0xef]);
        d.extend_from_slice(&[1, 2, 0, 0]);
        d.extend_from_slice(&src.octets());
        d.extend_from_slice(&dst.octets());
        d.extend_from_slice(options);
        d.extend_from_slice(igmp);
        d
    }

    fn v3_query(group: Ipv4Addr, max_code: u8, qrv: u8, qqic: u8) -> Vec<u8> {
        let g = group.octets();
        let mut m = vec![
            0x11,
            max_code,
            0,
            0,
            g[0],
            g[1],
            g[2],
            g[3],
            qrv & 7,
            qqic,
            0,
            0,
        ];
        let c = checksum(&m).to_be_bytes();
        m[2] = c[0];
        m[3] = c[1];
        m
    }

    #[test]
    fn checksum_rfc1071_and_vectors() {
        // RFC 1071 example: 00 01 f2 03 f4 f5 f6 f7 sums to ddf2.
        assert_eq!(
            checksum(&[0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7]),
            !0xddf2
        );
        assert_eq!(v2_general_query(100), [0x11, 0x64, 0xee, 0x9b, 0, 0, 0, 0]);
        let r = v2_report(Ipv4Addr::new(239, 69, 1, 2));
        assert_eq!(r[0], TYPE_V2_REPORT);
        assert_eq!(&r[4..], &[239, 69, 1, 2]);
        assert_eq!(checksum(&r), 0);
        assert_eq!(checksum(&[1, 2, 3]), !0x0402);
    }

    #[test]
    fn decode_code_float_form() {
        assert_eq!(decode_code(100), 100);
        assert_eq!(decode_code(127), 127);
        // 0x80: mant 0, exp 0 -> 0x10 << 3 = 128.
        assert_eq!(decode_code(0x80), 128);
        // 0x8d: mant 13, exp 0 -> (13|16) << 3 = 232.
        assert_eq!(decode_code(0x8d), 232);
        assert_eq!(decode_code(0xff), 31 << 10);
    }

    #[test]
    fn parse_queries_and_reports() {
        let src = Ipv4Addr::new(10, 10, 10, 1);
        let d = ip_header(src, ALL_SYSTEMS, &[], &v2_general_query(100));
        let r = parse_datagram(&d).unwrap();
        assert_eq!(r.src, src);
        assert_eq!(r.dst, ALL_SYSTEMS);
        assert_eq!(r.ttl, 1);
        let Message::Query(q) = r.msg else { panic!() };
        assert_eq!(
            (q.version, q.max_resp_ms, q.is_general()),
            (2, 10_000, true)
        );
        // With Router Alert (IHL 6).
        let d = ip_header(src, ALL_SYSTEMS, &[0x94, 4, 0, 0], &v2_general_query(100));
        assert!(matches!(parse_datagram(&d).unwrap().msg, Message::Query(q) if q.version == 2));
        // v1: max resp 0.
        let d = ip_header(
            src,
            ALL_SYSTEMS,
            &[],
            &with_checksum([0x11, 0, 0, 0, 0, 0, 0, 0]),
        );
        assert!(matches!(parse_datagram(&d).unwrap().msg,
            Message::Query(q) if q.version == 1 && q.max_resp_ms == 10_000));
        // v3 general, QRV 2, QQIC 125.
        let d = ip_header(
            src,
            ALL_SYSTEMS,
            &[0x94, 4, 0, 0],
            &v3_query(Ipv4Addr::UNSPECIFIED, 100, 2, 125),
        );
        let Message::Query(q) = parse_datagram(&d).unwrap().msg else {
            panic!()
        };
        assert_eq!(
            (q.version, q.qrv, q.qqi_s, q.max_resp_ms),
            (3, Some(2), Some(125), 10_000)
        );
        // v3 with exponent QQIC (0x8d = 232 s) and group-specific.
        let g = Ipv4Addr::new(239, 69, 1, 2);
        let d = ip_header(src, g, &[], &v3_query(g, 0x80, 3, 0x8d));
        let Message::Query(q) = parse_datagram(&d).unwrap().msg else {
            panic!()
        };
        assert_eq!(
            (q.group, q.qqi_s, q.max_resp_ms, q.is_general()),
            (g, Some(232), 12_800, false)
        );
        // Source 0.0.0.0 parses.
        let d = ip_header(
            Ipv4Addr::UNSPECIFIED,
            ALL_SYSTEMS,
            &[],
            &v2_general_query(100),
        );
        assert_eq!(parse_datagram(&d).unwrap().src, Ipv4Addr::UNSPECIFIED);
        // Reports and leave.
        let d = ip_header(src, g, &[], &v2_report(g));
        assert_eq!(
            parse_datagram(&d).unwrap().msg,
            Message::Report {
                version: 2,
                group: g
            }
        );
        let d = ip_header(src, g, &[], &with_checksum([0x12, 0, 0, 0, 239, 69, 1, 2]));
        assert_eq!(
            parse_datagram(&d).unwrap().msg,
            Message::Report {
                version: 1,
                group: g
            }
        );
        let d = ip_header(src, g, &[], &with_checksum([0x17, 0, 0, 0, 239, 69, 1, 2]));
        assert_eq!(parse_datagram(&d).unwrap().msg, Message::Leave { group: g });
        let d = ip_header(src, g, &[], &with_checksum([0x22, 0, 0, 0, 0, 0, 0, 3]));
        assert_eq!(
            parse_datagram(&d).unwrap().msg,
            Message::ReportV3 { records: 3 }
        );
    }

    #[test]
    fn parse_rejects_bad_datagrams() {
        let src = Ipv4Addr::new(10, 10, 10, 1);
        let mut q = v2_general_query(100);
        q[7] = 1;
        assert_eq!(
            parse_datagram(&ip_header(src, ALL_SYSTEMS, &[], &q)),
            Err(ParseError::BadChecksum)
        );
        let good = ip_header(src, ALL_SYSTEMS, &[], &v2_general_query(100));
        assert_eq!(parse_datagram(&good[..25]), Err(ParseError::Short));
        assert_eq!(parse_datagram(&good[..10]), Err(ParseError::Short));
        let mut udp = good.clone();
        udp[9] = 17;
        assert_eq!(parse_datagram(&udp), Err(ParseError::NotIgmp));
        let mut v6 = good.clone();
        v6[0] = 0x65;
        assert_eq!(parse_datagram(&v6), Err(ParseError::NotIpv4));
        // A 10-byte query: neither v2 nor v3.
        let mut m = vec![0x11, 100, 0, 0, 0, 0, 0, 0, 0, 0];
        let c = checksum(&m).to_be_bytes();
        m[2] = c[0];
        m[3] = c[1];
        assert_eq!(
            parse_datagram(&ip_header(src, ALL_SYSTEMS, &[], &m)),
            Err(ParseError::BadLength)
        );
    }

    fn inputs(mode: QuerierMode, active: bool) -> QuerierInputs {
        QuerierInputs {
            mode,
            loopback: false,
            wireless: false,
            raw_ok: true,
            multicast_active: active,
            link: LinkCheck::Ok,
        }
    }

    fn v2q() -> Query {
        Query {
            version: 2,
            group: Ipv4Addr::UNSPECIFIED,
            max_resp_ms: 10_000,
            qrv: None,
            qqi_s: None,
        }
    }

    /// Runs ticks every second over `from..to` s; returns the send times.
    fn run(q: &mut Querier, i: &QuerierInputs, from: u64, to: u64) -> Vec<u64> {
        (from..to).filter(|t| q.tick(t * S, i)).collect()
    }

    #[test]
    fn listens_then_queries_on_schedule() {
        let mut q = Querier::new(IP, 0, no_jitter);
        let i = inputs(QuerierMode::Auto, true);
        assert!(!q.tick(0, &i));
        assert_eq!(q.status(0).state, "listening");
        assert_eq!(q.status(30 * S).listen_left_ns, Some(100 * S));
        assert!(!q.querierless(129 * S));
        let sent = run(&mut q, &i, 1, 300);
        assert_eq!(sent, [130, 145, 205, 265]);
        assert!(q.querierless(300 * S));
        let st = q.status(300 * S);
        assert_eq!(
            (st.state, st.queries_sent, st.last_query_ns),
            ("querier", 4, Some(265 * S))
        );
    }

    #[test]
    fn jitter_lengthens_the_listen_period() {
        let mut q = Querier::new(IP, 0, |max| max - 1);
        let i = inputs(QuerierMode::Auto, true);
        let sent = run(&mut q, &i, 0, 150);
        assert_eq!(sent, [140]);
    }

    #[test]
    fn off_unless_multicast_audio_and_conditions() {
        let mut q = Querier::new(IP, 0, no_jitter);
        let mut i = inputs(QuerierMode::Auto, false);
        assert!(run(&mut q, &i, 0, 400).is_empty());
        let st = q.status(400 * S);
        assert_eq!(
            (st.state, st.off_reason),
            ("off", Some(OffReason::NoMulticastAudio))
        );
        // After a long quiet time it steps in at once when audio starts.
        i.multicast_active = true;
        assert!(q.tick(400 * S, &i));
        // Audio stops: no more queries at once.
        i.multicast_active = false;
        assert!(run(&mut q, &i, 401, 1000).is_empty());
        for (f, want) in [
            (
                (|i: &mut QuerierInputs| i.wireless = true) as fn(&mut QuerierInputs),
                OffReason::WiFi,
            ),
            (|i| i.loopback = true, OffReason::Loopback),
            (|i| i.raw_ok = false, OffReason::RawUnavailable),
            (|i| i.link = LinkCheck::Slow(100), OffReason::LinkSlow(100)),
            (|i| i.link = LinkCheck::HalfDuplex, OffReason::HalfDuplex),
            (|i| i.link = LinkCheck::Unknown, OffReason::LinkUnknown),
            (|i| i.link = LinkCheck::Down, OffReason::LinkDown),
            (|i| i.mode = QuerierMode::Off, OffReason::Setting),
        ] {
            let mut q = Querier::new(IP, 0, no_jitter);
            let mut i = inputs(QuerierMode::Auto, true);
            f(&mut i);
            assert!(run(&mut q, &i, 0, 400).is_empty(), "{want:?}");
            assert_eq!(q.status(400 * S).off_reason, Some(want));
        }
        // "on" forces Wi-Fi, slow links and no audio, never loopback or
        // a missing socket.
        let mut q = Querier::new(IP, 0, no_jitter);
        let mut i = inputs(QuerierMode::On, false);
        i.wireless = true;
        i.link = LinkCheck::Slow(100);
        assert_eq!(run(&mut q, &i, 0, 150), [130, 145]);
        for f in [
            (|i: &mut QuerierInputs| i.loopback = true) as fn(&mut QuerierInputs),
            |i| i.raw_ok = false,
        ] {
            let mut q = Querier::new(IP, 0, no_jitter);
            let mut i = inputs(QuerierMode::On, true);
            f(&mut i);
            assert!(run(&mut q, &i, 0, 400).is_empty());
        }
    }

    #[test]
    fn rfc_election_once_querying() {
        let i = inputs(QuerierMode::Auto, true);
        // Lower address: yield at once, no query at the next tick.
        let mut q = Querier::new(IP, 0, no_jitter);
        assert_eq!(run(&mut q, &i, 0, 131), [130]);
        let low = Ipv4Addr::new(10, 10, 10, 1);
        assert_eq!(q.heard_query(131 * S, low, &v2q(), true), Heard::Yielded);
        assert!(run(&mut q, &i, 131, 200).is_empty());
        assert_eq!(q.status(200 * S).state, "other_querier");
        assert_eq!(q.status(200 * S).other.unwrap().ip, low);
        // Higher address, even a switch: EtherAudio stays (the switch yields).
        let mut q = Querier::new(IP, 0, no_jitter);
        run(&mut q, &i, 0, 131);
        let high = Ipv4Addr::new(10, 10, 10, 254);
        assert_eq!(
            q.heard_query(131 * S, high, &v2q(), false),
            Heard::StayedQuerier
        );
        assert_eq!(run(&mut q, &i, 131, 150), [145]);
        assert!(q.status(150 * S).other.is_none());
        // ...but auto mode remembers it and does not step in again.
        assert_eq!(q.status(150 * S).other_seen.unwrap().ip, high);
    }

    /// The reboot race of SPEC 7.9: a switch with a higher address reboots
    /// while EtherAudio is the querier and sends its startup query. With
    /// plain RFC election EtherAudio stays and the switch (which heard the
    /// lower address) yields: there is always a querier.
    #[test]
    fn switch_reboot_race_leaves_no_gap() {
        let i = inputs(QuerierMode::Auto, true);
        let mut q = Querier::new(IP, 0, no_jitter);
        run(&mut q, &i, 0, 200);
        let switch = Ipv4Addr::new(10, 10, 10, 200);
        assert_eq!(
            q.heard_query(200 * S, switch, &v2q(), false),
            Heard::StayedQuerier
        );
        // EtherAudio keeps querying every 60 s with no gap.
        let sent = run(&mut q, &i, 200, 500);
        assert!(!sent.is_empty());
        assert!(sent.windows(2).all(|w| w[1] - w[0] == 60), "{sent:?}");
        assert!(q.is_querier());
    }

    #[test]
    fn other_querier_seen_keeps_auto_out() {
        let i = inputs(QuerierMode::Auto, true);
        let mut q = Querier::new(IP, 0, no_jitter);
        let router = Ipv4Addr::new(10, 10, 10, 1);
        q.tick(0, &i);
        assert_eq!(q.heard_query(10 * S, router, &v2q(), false), Heard::Noted);
        assert_eq!(q.status(11 * S).state, "other_querier");
        // The router goes away: its timer runs out (255 s), but auto mode
        // does not step in for 24 h.
        assert!(run(&mut q, &i, 11, 3600).is_empty());
        let st = q.status(3600 * S);
        assert_eq!(
            (st.state, st.off_reason),
            ("off", Some(OffReason::OtherQuerierSeen))
        );
        assert_eq!(st.other_seen.unwrap().ip, router);
        // "on" overrides.
        assert!(q.tick(3601 * S, &inputs(QuerierMode::On, true)));
        // After 24 h, auto steps in again.
        let mut q = Querier::new(IP, 0, no_jitter);
        q.heard_query(10 * S, router, &v2q(), false);
        let day = OTHER_SEEN_NS / S;
        assert!(run(&mut q, &i, 11, day).is_empty());
        assert!(q.tick((day + 11) * S, &i));
        // A restored (persisted) sighting works the same.
        let mut q = Querier::new(IP, 0, no_jitter);
        q.restore_other_seen(OtherSeen {
            ip: router,
            until_ns: 1000 * S,
        });
        assert!(run(&mut q, &i, 0, 1000).is_empty());
        assert!(q.tick(1000 * S, &i));
    }

    #[test]
    fn etheraudio_peers_elect_by_address() {
        let i = inputs(QuerierMode::Auto, true);
        // A peer with a lower address queries: EtherAudio waits, and takes
        // over when it goes away (no sticky rule for EtherAudio Macs).
        let mut q = Querier::new(IP, 0, no_jitter);
        let peer = Ipv4Addr::new(10, 10, 10, 50);
        q.tick(0, &i);
        for t in [10, 70, 130] {
            q.heard_query(t * S, peer, &v2q(), true);
            assert!(run(&mut q, &i, t, t + 60).is_empty());
        }
        // Measured interval 60 s: OQP = 2 * 60 + 5 = 125 s after 130.
        let o = q.status(190 * S).other.unwrap();
        assert_eq!(
            (o.interval_ns, o.expires_ns, o.etheraudio),
            (Some(60 * S), 255 * S, true)
        );
        assert_eq!(run(&mut q, &i, 190, 260), [255]);
        assert!(q.status(260 * S).other_seen.is_none());
    }

    #[test]
    fn other_querier_present_interval() {
        let i = inputs(QuerierMode::On, true);
        let r = Ipv4Addr::new(10, 10, 10, 1);
        // Default when nothing is known: 255 s.
        let mut q = Querier::new(IP, 0, no_jitter);
        q.heard_query(0, r, &v2q(), false);
        assert_eq!(q.status(0).other.unwrap().expires_ns, 255 * S);
        assert!(run(&mut q, &i, 0, 255).is_empty());
        assert!(q.tick(255 * S, &i));
        // v3 QRV 2 QQI 125: 2 * 125 + 5 = 255; QRV 0 means 2; clamps.
        for (qrv, qqi, want) in [(2, 125, 255), (0, 125, 255), (2, 10, 65), (3, 125, 300)] {
            let mut q = Querier::new(IP, 0, no_jitter);
            let v3 = Query {
                version: 3,
                qrv: Some(qrv),
                qqi_s: Some(qqi),
                ..v2q()
            };
            q.heard_query(0, r, &v3, false);
            assert_eq!(
                q.status(0).other.unwrap().expires_ns,
                want * S,
                "{qrv} {qqi}"
            );
        }
        // Jitter is added on expiry.
        let mut q = Querier::new(IP, 0, |_| 7 * S);
        q.heard_query(0, r, &v2q(), false);
        assert_eq!(q.status(0).other.unwrap().expires_ns, 262 * S);
        // Own queries are ignored.
        let mut q = Querier::new(IP, 0, no_jitter);
        assert_eq!(q.heard_query(0, IP, &v2q(), false), Heard::Own);
        assert!(q.status(0).other.is_none());
        assert_eq!(q.status(0).queries_heard, 0);
    }

    #[test]
    fn zero_source_needs_two_queries() {
        let i = inputs(QuerierMode::Auto, true);
        let z = Ipv4Addr::UNSPECIFIED;
        let mut q = Querier::new(IP, 0, no_jitter);
        assert_eq!(run(&mut q, &i, 0, 131), [130]);
        // A burst of two within seconds: still ignored.
        assert_eq!(
            q.heard_query(131 * S, z, &v2q(), false),
            Heard::ZeroSourceIgnored
        );
        assert_eq!(
            q.heard_query(133 * S, z, &v2q(), false),
            Heard::ZeroSourceIgnored
        );
        assert!(q.is_querier());
        // A second one 60 s later: a querier (0.0.0.0 is lower: yield).
        assert_eq!(q.heard_query(193 * S, z, &v2q(), false), Heard::Yielded);
        assert_eq!(q.status(193 * S).other.unwrap().ip, z);
        // Older than 300 s does not count.
        let mut q = Querier::new(IP, 0, no_jitter);
        q.heard_query(0, z, &v2q(), false);
        assert_eq!(
            q.heard_query(301 * S, z, &v2q(), false),
            Heard::ZeroSourceIgnored
        );
    }

    /// A switch that queries from 0.0.0.0 every 125 s: whenever its first
    /// query comes, EtherAudio keeps listening until the second one
    /// confirms it, and never queries over it.
    #[test]
    fn zero_source_querier_is_heard_before_stepping_in() {
        let i = inputs(QuerierMode::Auto, true);
        let z = Ipv4Addr::UNSPECIFIED;
        for jitter in [0, JITTER_NS - 1] {
            for first in [5, 20, 60, 100, 125] {
                let mut q = Querier::new(IP, 0, move |_| jitter);
                let mut sent = Vec::new();
                for t in 0..1000 {
                    if t >= first && (t - first) % 125 == 0 {
                        q.heard_query(t * S, z, &v2q(), false);
                    }
                    if q.tick(t * S, &i) {
                        sent.push(t);
                    }
                }
                assert!(sent.is_empty(), "first {first}, jitter {jitter}: {sent:?}");
                let st = q.status(1000 * S);
                assert_eq!(st.state, "other_querier", "first {first}");
                assert_eq!(st.other_seen.map(|s| s.ip), Some(z));
            }
        }
        // A one-off query from a switch only delays stepping in.
        let mut q = Querier::new(IP, 0, no_jitter);
        q.tick(0, &i);
        assert_eq!(
            q.heard_query(50 * S, z, &v2q(), false),
            Heard::ZeroSourceIgnored
        );
        assert_eq!(run(&mut q, &i, 1, 200), [180, 195]);
        // While querying, a single one changes nothing.
        let mut q = Querier::new(IP, 0, no_jitter);
        assert_eq!(run(&mut q, &i, 0, 131), [130]);
        assert_eq!(
            q.heard_query(140 * S, z, &v2q(), false),
            Heard::ZeroSourceIgnored
        );
        assert!(q.is_querier());
        assert_eq!(run(&mut q, &i, 141, 150), [145]);
    }

    /// A querier first taken for a foreign one (its SAP announcement came
    /// later) is forgotten once it is known as an EtherAudio Mac.
    #[test]
    fn late_recognised_peer_is_forgotten() {
        let i = inputs(QuerierMode::Auto, true);
        let peer = Ipv4Addr::new(10, 10, 10, 50);
        let mut q = Querier::new(IP, 0, no_jitter);
        q.tick(0, &i);
        q.heard_query(10 * S, peer, &v2q(), false);
        assert_eq!(q.other_seen().map(|s| s.ip), Some(peer));
        // Its next query, now recognised.
        q.heard_query(70 * S, peer, &v2q(), true);
        assert_eq!(q.other_seen(), None);
        assert!(q.status(70 * S).other.unwrap().etheraudio);
        // It goes away: EtherAudio takes over when its timer runs out.
        assert_eq!(run(&mut q, &i, 71, 400).first(), Some(&(70 + 125)));
        // Recognised between queries (netguard checks the sighting).
        let mut q = Querier::new(IP, 0, no_jitter);
        q.heard_query(10 * S, peer, &v2q(), false);
        assert!(!q.forget_peer(Ipv4Addr::new(10, 10, 10, 99)));
        assert!(q.forget_peer(peer));
        assert!(!q.forget_peer(peer));
        assert_eq!(q.other_seen(), None);
    }

    #[test]
    fn auto_stops_when_nothing_is_ever_heard() {
        let i = inputs(QuerierMode::Auto, true);
        let mut q = Querier::new(IP, 0, no_jitter);
        let sent = run(&mut q, &i, 0, 1000);
        // 130, 145, 205, 265, 325, 385, then stop at 430 (130 + 300).
        assert_eq!(sent, [130, 145, 205, 265, 325, 385]);
        let st = q.status(1000 * S);
        assert_eq!(
            (st.state, st.off_reason),
            ("off", Some(OffReason::CannotHear))
        );
        // Hearing anything from another device clears it.
        q.heard_other_message(Ipv4Addr::new(10, 10, 10, 7));
        assert!(q.tick(1000 * S, &i));
        // A report from another device keeps a querier going.
        let mut q = Querier::new(IP, 0, no_jitter);
        q.tick(0, &i);
        q.heard_other_message(Ipv4Addr::new(10, 10, 10, 7));
        assert_eq!(run(&mut q, &i, 1, 1000).len(), 16);
        // In "on" mode it keeps querying and only says it cannot confirm.
        let mut q = Querier::new(IP, 0, no_jitter);
        assert_eq!(
            run(&mut q, &inputs(QuerierMode::On, true), 0, 1000).len(),
            16
        );
        assert!(q.status(1000 * S).cannot_confirm);
        // Own reports do not count.
        let mut q = Querier::new(IP, 0, no_jitter);
        q.heard_other_message(IP);
        assert_eq!(q.status(0).reports_heard, 0);
    }

    #[test]
    fn refresh_state_rules() {
        use RefreshState::*;
        let r =
            |set, lo, raw, groups, other, ql| refresh_state(set, false, lo, raw, groups, other, ql);
        assert_eq!(r(false, false, true, true, false, true), Off);
        assert_eq!(r(true, true, true, true, false, true), Loopback);
        assert_eq!(r(true, false, false, true, false, true), Unavailable);
        assert_eq!(r(true, false, true, false, false, true), Idle);
        assert_eq!(r(true, false, true, true, true, false), NotNeeded);
        assert_eq!(r(true, false, true, true, false, false), Listening);
        assert_eq!(r(true, false, true, true, false, true), Active);
        // While EtherAudio is the querier it answers its own queries for
        // this Mac's groups even with the setting off (its kernel does not
        // hear them); the other rules still apply.
        assert_eq!(
            refresh_state(false, true, false, true, true, false, true),
            Active
        );
        assert_eq!(
            refresh_state(false, true, true, true, true, false, true),
            Loopback
        );
        assert_eq!(
            refresh_state(false, true, false, false, true, false, true),
            Unavailable
        );
        assert_eq!(
            refresh_state(false, true, false, true, false, false, true),
            Idle
        );
        // The querier decides "querierless" only after a full listen.
        let mut q = Querier::new(IP, 0, no_jitter);
        assert!(!q.querierless(LISTEN_NS - 1));
        assert!(q.querierless(LISTEN_NS));
        q.heard_query(LISTEN_NS, Ipv4Addr::new(10, 10, 10, 1), &v2q(), false);
        assert!(!q.querierless(LISTEN_NS + 1));
    }

    #[test]
    fn refresh_schedule() {
        let a = Ipv4Addr::new(239, 69, 1, 2);
        let b = Ipv4Addr::new(224, 0, 1, 129);
        let local = Ipv4Addr::new(224, 0, 0, 251);
        let mut r = Refresher::new(|max| max / 2);
        r.set_groups(0, &[a, b, local]);
        assert_eq!(r.groups(), [b, a]);
        let mut sent: Vec<(u64, Ipv4Addr)> = Vec::new();
        for t in 0..200 {
            for g in r.due(t * S, true) {
                sent.push((t, g));
            }
        }
        let times = |g| {
            sent.iter()
                .filter(|s| s.1 == g)
                .map(|s| s.0)
                .collect::<Vec<_>>()
        };
        // +1 s and +3 s, then every 60 s (jitter at the middle: +0).
        assert_eq!(times(a), [1, 3, 63, 123, 183]);
        assert_eq!(times(b), [1, 3, 63, 123, 183]);
        assert_eq!(r.reports_sent(), 10);
        // Inactive: nothing, and nothing is lost: due at once afterwards.
        assert!(r.due(500 * S, false).is_empty());
        assert_eq!(r.due(501 * S, true), [b, a]);
        // A removed group stops.
        r.set_groups(502 * S, &[a]);
        assert_eq!(r.groups(), [a]);
    }

    #[test]
    fn refresh_stays_out_of_response_windows() {
        let a = Ipv4Addr::new(239, 69, 1, 2);
        let mut r = Refresher::new(|max| max / 2);
        r.set_groups(0, &[a]);
        // A query heard at 0.5 s: the window ends at 10.5 s.
        r.note_query(S / 2, MAX_RESP_NS);
        let sent: Vec<u64> = (0..30).filter(|t| !r.due(t * S, true).is_empty()).collect();
        assert_eq!(sent, [12, 14]);
        // EtherAudio's own query: reports at query + 11 s.
        r.after_own_query(100 * S);
        let sent: Vec<u64> = (100..200)
            .filter(|t| !r.due(t * S, true).is_empty())
            .collect();
        assert_eq!(sent, [111, 171]);
    }

    /// Every packet the refresher's output turns into is a v2 report: no
    /// leave is ever sent.
    #[test]
    fn refresh_never_leaves() {
        let groups = [
            Ipv4Addr::new(239, 69, 1, 2),
            Ipv4Addr::new(239, 255, 255, 255),
        ];
        let mut r = Refresher::new(|max| max / 3);
        r.set_groups(0, &groups);
        let mut n = 0;
        for t in 0..1000 {
            if t == 500 {
                r.set_groups(t * S, &groups[..1]);
            }
            for g in r.due(t * S, true) {
                let p = v2_report(g);
                assert_eq!(p[0], TYPE_V2_REPORT);
                assert_ne!(p[0], TYPE_LEAVE);
                n += 1;
            }
        }
        assert!(n > 20);
    }

    #[test]
    fn mode_parse_round_trip() {
        for m in [QuerierMode::Auto, QuerierMode::Off, QuerierMode::On] {
            assert_eq!(QuerierMode::parse(m.as_str()), Some(m));
        }
        assert_eq!(QuerierMode::parse("yes"), None);
        assert!(reportable(Ipv4Addr::new(239, 69, 1, 1)));
        assert!(reportable(Ipv4Addr::new(224, 0, 1, 129)));
        assert!(!reportable(Ipv4Addr::new(224, 0, 0, 22)));
        assert!(!reportable(Ipv4Addr::new(10, 0, 0, 1)));
    }
}
