// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! SDP (RFC 4566 / AES67 / RAVENNA / Dante) generation and tolerant parsing
//! for single-audio-stream sessions (SPEC 5).
//!
//! Not real-time: these functions allocate.

use std::fmt::Write as _;
use std::net::Ipv4Addr;
use thiserror::Error;

pub use crate::l24::Encoding;

/// Errors from [`SdpStream::parse`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SdpError {
    /// A required line or attribute is missing.
    #[error("SDP is missing {0}")]
    Missing(&'static str),
    /// A required line is malformed; contains the offending line.
    #[error("malformed SDP line: {0}")]
    Malformed(String),
    /// The audio encoding is not L16/L24; contains the rtpmap encoding.
    #[error("unsupported audio encoding: {0}")]
    UnsupportedEncoding(String),
    /// Only IPv4 (`IN IP4`) addresses are supported.
    #[error("unsupported address type: {0}")]
    UnsupportedAddress(String),
}

/// One audio stream described by an SDP session.
#[derive(Clone, Debug, PartialEq)]
pub struct SdpStream {
    /// Session name (`s=`).
    pub name: String,
    /// Media or session information (`i=`), media-level preferred.
    pub info: Option<String>,
    /// Origin unicast address (`o=` ... `IN IP4 <addr>`).
    pub origin_ip: Ipv4Addr,
    /// Origin session id.
    pub session_id: u64,
    /// Origin session version.
    pub session_version: u64,
    /// Origin username (`o=` first field; `-` when none).
    pub origin_username: String,
    /// Origin session id exactly as written (it may exceed u64, in which
    /// case `session_id` is 0).
    pub origin_session: String,
    /// Destination address (`c=`; media-level overrides session-level).
    pub dest_ip: Ipv4Addr,
    /// Multicast TTL from `c=addr/ttl` (None for unicast or when absent).
    pub ttl: Option<u8>,
    /// Destination UDP port (`m=audio <port>`).
    pub port: u16,
    /// RTP payload type.
    pub payload_type: u8,
    /// L16 or L24.
    pub encoding: Encoding,
    /// Sample rate in Hz from `a=rtpmap`.
    pub sample_rate: u32,
    /// Channel count from `a=rtpmap` (default 1).
    pub channels: u16,
    /// Packet time in milliseconds (`a=ptime`, may be fractional). When
    /// absent it is derived from `a=framecount`, else 1.0.
    pub ptime_ms: f64,
    /// `a=framecount` if present.
    pub framecount: Option<u32>,
    /// RTP timestamp offset from `a=mediaclk:direct=<offset>`.
    pub mediaclk_offset: Option<u64>,
    /// PTP grandmaster identity from `a=ts-refclk:ptp=IEEE1588-20xx:<id>:<dom>`.
    pub ts_refclk_gm: Option<[u8; 8]>,
    /// PTP domain from `a=ts-refclk` (or `a=clock-domain:PTPv2 <dom>`).
    pub ts_refclk_domain: Option<u8>,
    /// Source address from `a=source-filter: incl IN IP4 <dest> <src>`.
    pub source_filter_ip: Option<Ipv4Addr>,
    /// EtherAudio metadata (SPEC 5.1): Some only if valid
    /// `a=x-etheraudio-node` and `a=x-etheraudio-group` lines are present.
    /// [`SdpStream::generate`] writes the five EtherAudio lines from it.
    pub ea: Option<EaMeta>,
    /// Channel labels from a Dante-style `i=` (`{n} channels: {a}, {b}`,
    /// SPEC 5): exactly `channels` entries, or empty. Derived when parsing;
    /// not written by [`SdpStream::generate`].
    pub channel_labels: Vec<String>,
    /// The SDP text as parsed (empty for streams built in code until
    /// [`SdpStream::generate`] output is stored by the caller).
    pub raw: String,
}

/// Longest EtherAudio channel label, in characters (SPEC 5.1).
const EA_LABEL_MAX_CHARS: usize = 32;
/// Longest network name in `x-etheraudio-node`, in characters (SPEC 5.1).
const EA_HOST_MAX_CHARS: usize = 64;
/// Highest send position / part number (SPEC 5.1).
const EA_MAX_POSITION: u16 = 256;

/// EtherAudio SDP metadata of one stream (part) of a send (SPEC 5.1).
///
/// Written as media-level attributes after the standard lines:
///
/// ```text
/// a=x-etheraudio-node:{node_id} {host}
/// a=x-etheraudio-group:{send_id} {part} {first}
/// a=x-etheraudio-group-name:{send_name}
/// a=x-etheraudio-labels:{label_1}|...|{label_n}   (only if a label is set)
/// a=x-etheraudio-unused:{i},{j},...               (only if a place is empty)
/// ```
///
/// Every value depends only on this part, the send's name and the sender's
/// network name, so adding channels at the end of a send leaves the other
/// parts' SDP text byte-identical.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EaMeta {
    /// The sender's node id: 16 lowercase hex digits.
    pub node_id: String,
    /// The sender's network name (`device_name`).
    pub host: String,
    /// The send's id (`A-Z a-z 0-9 - _ .`, 1..64 characters).
    pub send_id: String,
    /// This stream's 1-based part number, 1..=256.
    pub part: u16,
    /// 1-based send position of this stream's channel 1, 1..=256.
    pub first: u16,
    /// The send's name.
    pub send_name: String,
    /// Channel labels: empty, or exactly `channels` entries (decoded).
    pub labels: Vec<String>,
    /// 1-based stream channel indexes whose place is empty (sent silent),
    /// ascending.
    pub unused: Vec<u16>,
}

/// True if `s` is a valid EtherAudio node id: 16 lowercase hex digits.
pub fn is_valid_node_id(s: &str) -> bool {
    s.len() == 16
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// True if `s` is a valid send or stream id: 1..64 of `A-Z a-z 0-9 - _ .`
/// (SPEC 7.1).
pub fn is_valid_send_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Replaces control characters by spaces (one-line SDP values).
fn controls_to_spaces(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The first `n` characters of `s`.
fn cut_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Percent-encodes one EtherAudio label (SPEC 5.1): `%`, `|`, every byte
/// below 0x20 and 0x7F become `%XX` (uppercase hex); other UTF-8 is literal.
pub fn ea_label_encode(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for c in label.chars() {
        if c == '%' || c == '|' || (c as u32) < 0x20 || c as u32 == 0x7F {
            let _ = write!(out, "%{:02X}", c as u32);
        } else {
            out.push(c);
        }
    }
    out
}

/// Decodes one percent-encoded EtherAudio label. None on a bad escape or
/// if the result is not UTF-8.
pub fn ea_label_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            if !hex.bytes().all(|h| h.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Raw values of the EtherAudio attributes at one SDP level.
#[derive(Clone, Default)]
struct EaRaw {
    node: Option<String>,
    group: Option<String>,
    group_name: Option<String>,
    labels: Option<String>,
    unused: Option<String>,
}

impl EaRaw {
    /// Media-level values (self) win over session-level ones, per attribute.
    fn merged_over(self, s: EaRaw) -> EaRaw {
        EaRaw {
            node: self.node.or(s.node),
            group: self.group.or(s.group),
            group_name: self.group_name.or(s.group_name),
            labels: self.labels.or(s.labels),
            unused: self.unused.or(s.unused),
        }
    }

    /// The metadata for a stream of `channels` channels (SPEC 5.1 rules):
    /// None unless the node and group lines are present and valid; a bad
    /// labels or unused line only empties that field.
    fn meta(&self, channels: u16) -> Option<EaMeta> {
        let node = self.node.as_deref()?.trim();
        let (node_id, host) = match node.split_once(char::is_whitespace) {
            Some((id, rest)) => (id, rest),
            None => (node, ""),
        };
        if !is_valid_node_id(node_id) {
            return None;
        }
        let host = cut_chars(controls_to_spaces(host).trim(), EA_HOST_MAX_CHARS).to_owned();
        let g: Vec<&str> = self.group.as_deref()?.split_whitespace().collect();
        let [send_id, part, first] = g[..] else {
            return None;
        };
        if !is_valid_send_id(send_id) {
            return None;
        }
        let part: u16 = part.parse().ok()?;
        let first: u16 = first.parse().ok()?;
        if !(1..=EA_MAX_POSITION).contains(&part)
            || first == 0
            || u32::from(first) + u32::from(channels).saturating_sub(1) > u32::from(EA_MAX_POSITION)
        {
            return None;
        }
        let send_name = match self.group_name.as_deref().map(controls_to_spaces) {
            Some(n) if !n.trim().is_empty() => n.trim().to_owned(),
            _ => send_id.to_owned(),
        };
        let labels = self
            .labels
            .as_deref()
            .and_then(|l| {
                let parts: Vec<&str> = l.split('|').collect();
                if parts.len() != usize::from(channels) {
                    return None;
                }
                parts
                    .iter()
                    .map(|p| {
                        ea_label_decode(p).map(|d| cut_chars(&d, EA_LABEL_MAX_CHARS).to_owned())
                    })
                    .collect::<Option<Vec<String>>>()
            })
            .filter(|v| v.iter().any(|l| !l.is_empty()))
            .unwrap_or_default();
        let unused = self
            .unused
            .as_deref()
            .and_then(|u| {
                let mut v = u
                    .split(',')
                    .map(|i| {
                        i.trim()
                            .parse::<u16>()
                            .ok()
                            .filter(|&i| i >= 1 && i <= channels)
                    })
                    .collect::<Option<Vec<u16>>>()?;
                v.sort_unstable();
                v.dedup();
                Some(v)
            })
            .unwrap_or_default();
        Some(EaMeta {
            node_id: node_id.to_owned(),
            host,
            send_id: send_id.to_owned(),
            part,
            first,
            send_name,
            labels,
            unused,
        })
    }
}

/// Channel labels from a Dante-style `i=` text (SPEC 5): `{n} channel:
/// {name}` or `{n} channels: {name}, {name}, ...` where n equals `channels`
/// and exactly n comma-separated names follow (trimmed, empty allowed, cut
/// to 32 characters, control characters removed). Anything else gives an
/// empty list.
pub fn dante_channel_labels(info: &str, channels: u16) -> Vec<String> {
    let parse = || -> Option<Vec<String>> {
        let (head, names) = info.trim().split_once(':')?;
        let mut h = head.split_whitespace();
        let n: u16 = h.next()?.parse().ok()?;
        let word = h.next()?;
        if h.next().is_some()
            || n != channels
            || !(word.eq_ignore_ascii_case("channel") || word.eq_ignore_ascii_case("channels"))
        {
            return None;
        }
        let v: Vec<String> = names
            .split(',')
            .map(|x| {
                let clean: String = x.chars().filter(|c| !c.is_control()).collect();
                cut_chars(clean.trim(), EA_LABEL_MAX_CHARS).to_owned()
            })
            .collect();
        (v.len() == usize::from(n)).then_some(v)
    };
    parse().unwrap_or_default()
}

impl SdpStream {
    /// Builds the description of one of our AES67 transmit streams with the
    /// SPEC 5 defaults: payload type 98, L24/48000, ptime 1 ms, framecount
    /// 48, `mediaclk:direct=0`; multicast destinations get TTL 16 and a
    /// source filter on `origin_ip`.
    #[allow(clippy::too_many_arguments)]
    pub fn aes67_tx(
        name: &str,
        origin_ip: Ipv4Addr,
        session_id: u64,
        session_version: u64,
        dest_ip: Ipv4Addr,
        port: u16,
        channels: u16,
        gm_identity: [u8; 8],
        domain: u8,
    ) -> SdpStream {
        let mc = dest_ip.is_multicast();
        SdpStream {
            name: name.to_owned(),
            info: None,
            origin_ip,
            session_id,
            session_version,
            origin_username: "-".to_owned(),
            origin_session: session_id.to_string(),
            dest_ip,
            ttl: mc.then_some(16),
            port,
            payload_type: crate::rtp::AES67_PAYLOAD_TYPE,
            encoding: Encoding::L24,
            sample_rate: 48_000,
            channels,
            ptime_ms: 1.0,
            framecount: Some(48),
            mediaclk_offset: Some(0),
            ts_refclk_gm: Some(gm_identity),
            ts_refclk_domain: Some(domain),
            source_filter_ip: mc.then_some(origin_ip),
            ea: None,
            channel_labels: Vec::new(),
            raw: String::new(),
        }
    }

    /// True if the destination is an IPv4 multicast group.
    pub fn is_multicast(&self) -> bool {
        self.dest_ip.is_multicast()
    }

    /// Frames per packet: `framecount` if present, else
    /// `round(ptime_ms * sample_rate / 1000)`.
    pub fn frames_per_packet(&self) -> u32 {
        self.framecount
            .unwrap_or_else(|| (self.ptime_ms * self.sample_rate as f64 / 1000.0).round() as u32)
    }

    /// Generates SDP text exactly per the SPEC 5 template, CRLF line
    /// endings. The `c=` lines carry `/ttl` for multicast (TTL defaults to
    /// 16 if `ttl` is None) and no TTL for unicast; `a=source-filter` is
    /// emitted for multicast when `source_filter_ip` is set;
    /// `a=ts-refclk` only when a grandmaster identity is set;
    /// `a=framecount` / `a=mediaclk` only when set. Newlines in `name` are
    /// replaced by spaces; an empty name is written as a single space.
    pub fn generate(&self) -> String {
        let mut s = String::with_capacity(512);
        let conn = if self.is_multicast() {
            format!("IN IP4 {}/{}", self.dest_ip, self.ttl.unwrap_or(16))
        } else {
            format!("IN IP4 {}", self.dest_ip)
        };
        let mut name: String = self
            .name
            .chars()
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .collect();
        if name.trim().is_empty() {
            // RFC 4566 5.3: s= must not be empty; a single space is the
            // "no name" value.
            name = " ".to_owned();
        }
        let domain = self.ts_refclk_domain.unwrap_or(0);
        // Writing to a String cannot fail.
        let _ = write!(
            s,
            "v=0\r\n\
             o=- {} {} IN IP4 {}\r\n\
             s={}\r\n\
             c={}\r\n\
             t=0 0\r\n\
             a=clock-domain:PTPv2 {}\r\n\
             m=audio {} RTP/AVP {}\r\n\
             c={}\r\n\
             a=rtpmap:{} {}/{}/{}\r\n\
             a=sync-time:0\r\n",
            self.session_id,
            self.session_version,
            self.origin_ip,
            name,
            conn,
            domain,
            self.port,
            self.payload_type,
            conn,
            self.payload_type,
            self.encoding,
            self.sample_rate,
            self.channels,
        );
        if let Some(fc) = self.framecount {
            let _ = write!(s, "a=framecount:{fc}\r\n");
        }
        let _ = write!(s, "a=ptime:{}\r\n", format_ptime(self.ptime_ms));
        if let Some(off) = self.mediaclk_offset {
            let _ = write!(s, "a=mediaclk:direct={off}\r\n");
        }
        if let Some(gm) = self.ts_refclk_gm {
            let _ = write!(
                s,
                "a=ts-refclk:ptp=IEEE1588-2008:{}:{}\r\n",
                format_gm_identity(&gm),
                domain
            );
        }
        s.push_str("a=recvonly\r\n");
        if let (true, Some(src)) = (self.is_multicast(), self.source_filter_ip) {
            let _ = write!(
                s,
                "a=source-filter: incl IN IP4 {} {}\r\n",
                self.dest_ip, src
            );
        }
        if let Some(ea) = &self.ea {
            self.write_ea(&mut s, ea);
        }
        s
    }

    /// Appends the SPEC 5.1 lines. Values are made safe for one SDP line:
    /// control characters become spaces (labels percent-encode them), the
    /// host is trimmed and cut to 64 characters, labels to 32; `labels` is
    /// written with exactly `channels` entries and only if one is
    /// non-empty; `unused` ascending, within 1..=channels, only if
    /// non-empty.
    fn write_ea(&self, s: &mut String, ea: &EaMeta) {
        let host = controls_to_spaces(&ea.host);
        let host = cut_chars(host.trim(), EA_HOST_MAX_CHARS);
        if host.is_empty() {
            let _ = write!(s, "a=x-etheraudio-node:{}\r\n", ea.node_id);
        } else {
            let _ = write!(s, "a=x-etheraudio-node:{} {}\r\n", ea.node_id, host);
        }
        let _ = write!(
            s,
            "a=x-etheraudio-group:{} {} {}\r\n",
            ea.send_id, ea.part, ea.first
        );
        let _ = write!(
            s,
            "a=x-etheraudio-group-name:{}\r\n",
            controls_to_spaces(&ea.send_name)
        );
        let n = usize::from(self.channels);
        let label = |i: usize| {
            ea.labels
                .get(i)
                .map(|l| cut_chars(l, EA_LABEL_MAX_CHARS))
                .unwrap_or("")
        };
        if (0..n).any(|i| !label(i).is_empty()) {
            s.push_str("a=x-etheraudio-labels:");
            for i in 0..n {
                if i > 0 {
                    s.push('|');
                }
                s.push_str(&ea_label_encode(label(i)));
            }
            s.push_str("\r\n");
        }
        let mut unused: Vec<u16> = ea
            .unused
            .iter()
            .copied()
            .filter(|&i| i >= 1 && i <= self.channels)
            .collect();
        unused.sort_unstable();
        unused.dedup();
        if !unused.is_empty() {
            let list: Vec<String> = unused.iter().map(u16::to_string).collect();
            let _ = write!(s, "a=x-etheraudio-unused:{}\r\n", list.join(","));
        }
    }

    /// Parses SDP text tolerantly (SPEC 5): LF or CRLF; session- or
    /// media-level `c=` (media wins); `a=rtpmap` L16/L24; float `a=ptime`;
    /// `a=framecount`; `a=ts-refclk` (IEEE1588-2008/2019); `a=mediaclk`
    /// with offset; `a=source-filter`; `i=`; unknown lines and attributes
    /// are ignored. Every `m=` section is evaluated on its own (with
    /// session-level `c=`, `i=` and attributes as defaults; media wins) and
    /// the first `m=audio` section with an L16/L24 payload type is used, so
    /// a video section or an AM824 section before it does not hide it. If
    /// none qualifies, the error of the first `m=audio` section is returned.
    pub fn parse(text: &str) -> Result<SdpStream, SdpError> {
        let mut origin: Option<Origin> = None;
        let mut name: Option<String> = None;
        let mut session_info: Option<String> = None;
        let mut session_conn: Option<(Ipv4Addr, Option<u8>)> = None;
        let mut session_attrs = Attrs::default();
        let mut sections: Vec<MediaSection<'_>> = Vec::new();

        for raw_line in text.split('\n') {
            let line = raw_line.trim_end_matches('\r').trim_start();
            if line.len() < 2 || line.as_bytes()[1] != b'=' {
                continue;
            }
            let (kind, value) = (line.as_bytes()[0], &line[2..]);
            if kind == b'm' {
                sections.push(MediaSection {
                    line,
                    value,
                    audio: value.starts_with("audio "),
                    lines: Vec::new(),
                });
                continue;
            }
            if let Some(sec) = sections.last_mut() {
                sec.lines.push((kind, value, line));
                continue;
            }
            match kind {
                b'o' => origin = Some(parse_origin(line, value)?),
                b's' => name = Some(value.trim().to_owned()),
                b'i' => session_info = Some(value.trim().to_owned()),
                b'c' => session_conn = Some(parse_conn(line, value)?),
                b'a' => session_attrs.apply(value),
                _ => {}
            }
        }

        let origin = origin.ok_or(SdpError::Missing("o= origin"))?;
        let mut first_err: Option<SdpError> = None;
        for sec in sections.iter().filter(|s| s.audio) {
            match sec.evaluate(session_conn, &session_attrs) {
                Ok(m) => {
                    let info = m.info.or(session_info);
                    let channel_labels = info
                        .as_deref()
                        .map(|i| dante_channel_labels(i, m.channels))
                        .unwrap_or_default();
                    let ea = m.attrs.ea.meta(m.channels);
                    return Ok(SdpStream {
                        name: name.unwrap_or_default(),
                        info,
                        origin_ip: origin.ip,
                        session_id: origin.id,
                        session_version: origin.version,
                        origin_username: origin.username,
                        origin_session: origin.session,
                        dest_ip: m.dest_ip,
                        ttl: if m.dest_ip.is_multicast() {
                            m.ttl
                        } else {
                            None
                        },
                        port: m.port,
                        payload_type: m.payload_type,
                        encoding: m.encoding,
                        sample_rate: m.sample_rate,
                        channels: m.channels,
                        ptime_ms: m.ptime_ms,
                        framecount: m.attrs.framecount,
                        mediaclk_offset: m.attrs.mediaclk_offset,
                        ts_refclk_gm: m.attrs.gm,
                        ts_refclk_domain: m.attrs.gm_domain.or(m.attrs.clock_domain),
                        source_filter_ip: m.attrs.source_filter,
                        ea,
                        channel_labels,
                        raw: text.to_owned(),
                    });
                }
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
        }
        Err(first_err.unwrap_or(SdpError::Missing("m=audio")))
    }

    /// The SAP/SDP session identity (RFC 4566 `o=` username, session id
    /// text and origin address): announcements with the same identity
    /// describe the same session (SPEC 5).
    pub fn session_identity(&self) -> (String, String, Ipv4Addr) {
        let session = if self.origin_session.is_empty() {
            self.session_id.to_string()
        } else {
            self.origin_session.clone()
        };
        let user = if self.origin_username.is_empty() {
            "-".to_owned()
        } else {
            self.origin_username.clone()
        };
        (user, session, self.origin_ip)
    }
}

/// The session identity (as [`SdpStream::session_identity`]) and session
/// version from the first session-level `o=` line of `text`, without
/// parsing the rest. For SAP deletions, whose payload may be the `o=` line
/// alone (RFC 2974). None if there is no usable `o=` line.
pub fn origin_identity(text: &str) -> Option<((String, String, Ipv4Addr), u64)> {
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r').trim_start();
        if line.starts_with("m=") {
            return None;
        }
        if let Some(value) = line.strip_prefix("o=") {
            let o = parse_origin(line, value).ok()?;
            return Some(((o.username, o.session, o.ip), o.version));
        }
    }
    None
}

/// The parsed `o=` line.
struct Origin {
    username: String,
    session: String,
    id: u64,
    version: u64,
    ip: Ipv4Addr,
}

/// One `m=` section: its line and the lines that follow it.
struct MediaSection<'a> {
    line: &'a str,
    value: &'a str,
    audio: bool,
    lines: Vec<(u8, &'a str, &'a str)>,
}

/// What one usable audio section yields.
struct AudioMedia {
    info: Option<String>,
    dest_ip: Ipv4Addr,
    ttl: Option<u8>,
    port: u16,
    payload_type: u8,
    encoding: Encoding,
    sample_rate: u32,
    channels: u16,
    ptime_ms: f64,
    attrs: Attrs,
}

impl MediaSection<'_> {
    fn evaluate(
        &self,
        session_conn: Option<(Ipv4Addr, Option<u8>)>,
        session_attrs: &Attrs,
    ) -> Result<AudioMedia, SdpError> {
        let (port, pts) = parse_media(self.line, self.value)?;
        let mut info = None;
        let mut conn = None;
        let mut attrs = Attrs::default();
        for &(kind, value, line) in &self.lines {
            match kind {
                b'i' => info = Some(value.trim().to_owned()),
                b'c' => conn = Some(parse_conn(line, value)?),
                b'a' => attrs.apply(value),
                _ => {}
            }
        }
        let (dest_ip, ttl) = conn
            .or(session_conn)
            .ok_or(SdpError::Missing("c= connection"))?;
        let a = attrs.merged_over(session_attrs.clone());

        // Pick the first payload type of the m= line that has an L16/L24 rtpmap.
        let mut unsupported: Option<String> = None;
        let mut chosen: Option<(u8, Encoding, u32, u16)> = None;
        for pt in &pts {
            if let Some((_, enc, rate, ch)) = a.rtpmaps.iter().find(|m| m.0 == *pt) {
                match Encoding::from_name(enc) {
                    Some(e) => {
                        chosen = Some((*pt, e, *rate, *ch));
                        break;
                    }
                    None => unsupported = unsupported.or_else(|| Some(enc.clone())),
                }
            }
        }
        let (payload_type, encoding, sample_rate, channels) = match (chosen, unsupported) {
            (Some(c), _) => c,
            (None, Some(enc)) => return Err(SdpError::UnsupportedEncoding(enc)),
            (None, None) => return Err(SdpError::Missing("a=rtpmap for the audio payload type")),
        };
        if sample_rate == 0 || channels == 0 {
            return Err(SdpError::Missing("valid rtpmap rate/channels"));
        }
        let ptime_ms = a
            .ptime
            .or_else(|| {
                a.framecount
                    .map(|fc| fc as f64 * 1000.0 / sample_rate as f64)
            })
            .unwrap_or(1.0);
        Ok(AudioMedia {
            info,
            dest_ip,
            ttl,
            port,
            payload_type,
            encoding,
            sample_rate,
            channels,
            ptime_ms,
            attrs: a,
        })
    }
}

/// Attribute values collected at one level (session or media).
#[derive(Clone, Default)]
struct Attrs {
    rtpmaps: Vec<(u8, String, u32, u16)>,
    ptime: Option<f64>,
    framecount: Option<u32>,
    mediaclk_offset: Option<u64>,
    gm: Option<[u8; 8]>,
    gm_domain: Option<u8>,
    clock_domain: Option<u8>,
    source_filter: Option<Ipv4Addr>,
    ea: EaRaw,
}

impl Attrs {
    /// Applies one `a=` value; malformed or unknown attributes are ignored.
    fn apply(&mut self, value: &str) {
        let (key, val) = match value.split_once(':') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (value.trim(), ""),
        };
        match key.to_ascii_lowercase().as_str() {
            "rtpmap" => {
                if let Some(m) = parse_rtpmap(val) {
                    self.rtpmaps.push(m);
                }
            }
            "ptime" => {
                if let Ok(p) = val.parse::<f64>() {
                    if p.is_finite() && p > 0.0 {
                        self.ptime = Some(p);
                    }
                }
            }
            "framecount" => self.framecount = val.parse().ok().filter(|&n| n > 0),
            "mediaclk" => {
                // "direct=<offset>[ rate=...]" ; "sender" etc. carry no offset.
                if let Some(rest) = val.strip_prefix("direct=") {
                    let num = rest.split_whitespace().next().unwrap_or("");
                    self.mediaclk_offset = num.parse().ok();
                }
            }
            "ts-refclk" => {
                if let Some((gm, dom)) = parse_ts_refclk(val) {
                    self.gm = Some(gm);
                    self.gm_domain = dom;
                }
            }
            "clock-domain" => {
                // "PTPv2 <domain>"
                let mut it = val.split_whitespace();
                if it.next().is_some_and(|p| p.eq_ignore_ascii_case("PTPv2")) {
                    self.clock_domain = it.next().and_then(|d| d.parse().ok());
                }
            }
            "source-filter" => {
                // "incl IN IP4 <dest> <src> [<src>...]"
                let f: Vec<&str> = val.split_whitespace().collect();
                if f.len() >= 5
                    && f[0].eq_ignore_ascii_case("incl")
                    && f[2].eq_ignore_ascii_case("IP4")
                {
                    self.source_filter = f[4].parse().ok();
                }
            }
            "x-etheraudio-node" => self.ea.node = Some(val.to_owned()),
            "x-etheraudio-group" => self.ea.group = Some(val.to_owned()),
            "x-etheraudio-group-name" => self.ea.group_name = Some(val.to_owned()),
            "x-etheraudio-labels" => self.ea.labels = Some(val.to_owned()),
            "x-etheraudio-unused" => self.ea.unused = Some(val.to_owned()),
            _ => {}
        }
    }

    /// Media-level values (self) win over session-level ones.
    fn merged_over(mut self, s: Attrs) -> Attrs {
        self.rtpmaps.extend(s.rtpmaps);
        Attrs {
            rtpmaps: self.rtpmaps,
            ptime: self.ptime.or(s.ptime),
            framecount: self.framecount.or(s.framecount),
            mediaclk_offset: self.mediaclk_offset.or(s.mediaclk_offset),
            gm: self.gm.or(s.gm),
            gm_domain: if self.gm.is_some() {
                self.gm_domain
            } else {
                s.gm_domain
            },
            clock_domain: self.clock_domain.or(s.clock_domain),
            source_filter: self.source_filter.or(s.source_filter),
            ea: self.ea.merged_over(s.ea),
        }
    }
}

fn malformed(line: &str) -> SdpError {
    SdpError::Malformed(line.to_owned())
}

/// `o=<user> <sess-id> <sess-version> IN IP4 <addr>`
fn parse_origin(line: &str, v: &str) -> Result<Origin, SdpError> {
    let f: Vec<&str> = v.split_whitespace().collect();
    if f.len() < 6 || !f[3].eq_ignore_ascii_case("IN") {
        return Err(malformed(line));
    }
    if !f[4].eq_ignore_ascii_case("IP4") {
        return Err(SdpError::UnsupportedAddress(line.to_owned()));
    }
    // Some senders use ids beyond u64; tolerate them as 0 (the origin line
    // text, not the number, identifies the session for SAP).
    let id = f[1].parse().unwrap_or(0);
    let ver = f[2].parse().unwrap_or(0);
    let ip = f[5].parse().map_err(|_| malformed(line))?;
    Ok(Origin {
        username: f[0].to_owned(),
        session: f[1].to_owned(),
        id,
        version: ver,
        ip,
    })
}

/// `c=IN IP4 <addr>[/<ttl>[/<count>]]`
fn parse_conn(line: &str, v: &str) -> Result<(Ipv4Addr, Option<u8>), SdpError> {
    let f: Vec<&str> = v.split_whitespace().collect();
    if f.len() < 3 || !f[0].eq_ignore_ascii_case("IN") {
        return Err(malformed(line));
    }
    if !f[1].eq_ignore_ascii_case("IP4") {
        return Err(SdpError::UnsupportedAddress(line.to_owned()));
    }
    let mut parts = f[2].split('/');
    let ip: Ipv4Addr = parts
        .next()
        .unwrap_or("")
        .parse()
        .map_err(|_| malformed(line))?;
    let ttl = parts.next().and_then(|t| t.parse().ok());
    Ok((ip, ttl))
}

/// `m=audio <port>[/<n>] RTP/AVP <pt> [<pt>...]`
fn parse_media(line: &str, v: &str) -> Result<(u16, Vec<u8>), SdpError> {
    let f: Vec<&str> = v.split_whitespace().collect();
    if f.len() < 4 {
        return Err(malformed(line));
    }
    let port = f[1]
        .split('/')
        .next()
        .unwrap_or("")
        .parse()
        .map_err(|_| malformed(line))?;
    let pts: Vec<u8> = f[3..].iter().filter_map(|p| p.parse().ok()).collect();
    if pts.is_empty() {
        return Err(malformed(line));
    }
    Ok((port, pts))
}

/// `<pt> <enc>/<rate>[/<channels>]`
fn parse_rtpmap(v: &str) -> Option<(u8, String, u32, u16)> {
    let (pt, rest) = v.split_once(char::is_whitespace)?;
    let mut p = rest.trim().split('/');
    let enc = p.next()?.trim().to_owned();
    let rate = p.next()?.trim().parse().ok()?;
    let ch = match p.next() {
        Some(c) => c.trim().parse().ok()?,
        None => 1,
    };
    Some((pt.parse().ok()?, enc, rate, ch))
}

/// `ptp=IEEE1588-2008:<gm>[:<domain>]` (also -2019 / -2002). Returns None
/// for `traceable`, `localmac=` and other clock sources.
fn parse_ts_refclk(v: &str) -> Option<([u8; 8], Option<u8>)> {
    let rest = v.strip_prefix("ptp=")?;
    let mut it = rest.split(':');
    let ver = it.next()?;
    if !ver.to_ascii_uppercase().starts_with("IEEE1588") {
        return None;
    }
    let gm = parse_gm_identity(it.next()?)?;
    let dom = it.next().and_then(|d| d.trim().parse().ok());
    Some((gm, dom))
}

/// Formats an 8-byte PTP clock identity as `XX-XX-XX-XX-XX-XX-XX-XX`
/// (uppercase hex).
pub fn format_gm_identity(id: &[u8; 8]) -> String {
    let mut s = String::with_capacity(23);
    for (i, b) in id.iter().enumerate() {
        if i > 0 {
            s.push('-');
        }
        let _ = write!(s, "{b:02X}");
    }
    s
}

/// Parses a clock identity written as 8 hex byte pairs separated by `-`
/// or `:`, or as 16 contiguous hex digits. Case-insensitive.
pub fn parse_gm_identity(s: &str) -> Option<[u8; 8]> {
    let s = s.trim();
    let mut out = [0u8; 8];
    let parts: Vec<&str> = s.split(['-', ':']).collect();
    if parts.len() == 8 {
        for (o, p) in out.iter_mut().zip(&parts) {
            if p.len() != 2 {
                return None;
            }
            *o = u8::from_str_radix(p, 16).ok()?;
        }
        Some(out)
    } else if parts.len() == 1 && s.len() == 16 && s.is_ascii() {
        for (i, o) in out.iter_mut().enumerate() {
            *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(out)
    } else {
        None
    }
}

/// Formats a packet time in ms without trailing zeros ("1", "0.125",
/// "0.333").
fn format_ptime(p: f64) -> String {
    if p.fract() == 0.0 && p.abs() < 1e15 {
        format!("{}", p as i64)
    } else {
        let s = format!("{p:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// 64-bit FNV-1a hash.
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// SDP session id for a stream id (SPEC 5: "hash of stream id"): FNV-1a 64
/// folded to 32 bits, never 0. Kept within 32 bits for compatibility with
/// devices that store session ids in 32-bit fields.
pub fn session_id_for(stream_id: &str) -> u64 {
    let h = fnv1a64(stream_id.as_bytes());
    let v = ((h >> 32) ^ (h & 0xFFFF_FFFF)) as u32;
    if v == 0 {
        1
    } else {
        v as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GM: [u8; 8] = [0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x12, 0x34, 0x56];

    #[test]
    fn generate_multicast_exact() {
        let s = SdpStream::aes67_tx(
            "studio-mac 1-8",
            Ipv4Addr::new(192, 168, 1, 20),
            123_456,
            2,
            Ipv4Addr::new(239, 69, 20, 1),
            5004,
            8,
            GM,
            0,
        );
        let expected = "v=0\r\n\
o=- 123456 2 IN IP4 192.168.1.20\r\n\
s=studio-mac 1-8\r\n\
c=IN IP4 239.69.20.1/16\r\n\
t=0 0\r\n\
a=clock-domain:PTPv2 0\r\n\
m=audio 5004 RTP/AVP 98\r\n\
c=IN IP4 239.69.20.1/16\r\n\
a=rtpmap:98 L24/48000/8\r\n\
a=sync-time:0\r\n\
a=framecount:48\r\n\
a=ptime:1\r\n\
a=mediaclk:direct=0\r\n\
a=ts-refclk:ptp=IEEE1588-2008:00-1D-C1-FF-FE-12-34-56:0\r\n\
a=recvonly\r\n\
a=source-filter: incl IN IP4 239.69.20.1 192.168.1.20\r\n";
        assert_eq!(s.generate(), expected);
        // And it parses back to the same stream.
        let p = SdpStream::parse(expected).unwrap();
        assert_eq!(
            SdpStream {
                raw: String::new(),
                ..p
            },
            s
        );
    }

    #[test]
    fn generate_unicast() {
        let s = SdpStream::aes67_tx(
            "u",
            Ipv4Addr::new(10, 0, 0, 1),
            1,
            1,
            Ipv4Addr::new(10, 0, 0, 2),
            5006,
            2,
            GM,
            0,
        );
        let g = s.generate();
        assert!(g.contains("\r\nc=IN IP4 10.0.0.2\r\nt=0 0\r\n"));
        assert!(g.contains("m=audio 5006 RTP/AVP 98\r\nc=IN IP4 10.0.0.2\r\n"));
        assert!(!g.contains("source-filter"));
        assert!(g.ends_with("a=recvonly\r\n"));
        assert!(!g.contains("10.0.0.2/"));
        let p = SdpStream::parse(&g).unwrap();
        assert_eq!(p.ttl, None);
        assert_eq!(p.source_filter_ip, None);
        assert_eq!(p.channels, 2);
    }

    #[test]
    fn parse_dante() {
        let dante = "v=0\r\n\
o=- 1423986 1423994 IN IP4 169.254.98.63\r\n\
s=AOIP44-serial-1614 : 2\r\n\
c=IN IP4 239.65.125.63/32\r\n\
t=0 0\r\n\
a=keywds:Dante\r\n\
m=audio 5004 RTP/AVP 97\r\n\
i=2 channels: Left, Right\r\n\
a=recvonly\r\n\
a=rtpmap:97 L24/48000/2\r\n\
a=ptime:1\r\n\
a=ts-refclk:ptp=IEEE1588-2008:00-1D-C1-FF-FE-12-34-56:0\r\n\
a=mediaclk:direct=0\r\n";
        let s = SdpStream::parse(dante).unwrap();
        assert_eq!(s.name, "AOIP44-serial-1614 : 2");
        assert_eq!(s.info.as_deref(), Some("2 channels: Left, Right"));
        assert_eq!(s.origin_ip, Ipv4Addr::new(169, 254, 98, 63));
        assert_eq!((s.session_id, s.session_version), (1_423_986, 1_423_994));
        assert_eq!(s.dest_ip, Ipv4Addr::new(239, 65, 125, 63));
        assert_eq!(s.ttl, Some(32));
        assert_eq!(s.port, 5004);
        assert_eq!(s.payload_type, 97);
        assert_eq!(s.encoding, Encoding::L24);
        assert_eq!((s.sample_rate, s.channels), (48_000, 2));
        assert_eq!(s.ptime_ms, 1.0);
        assert_eq!(s.framecount, None);
        assert_eq!(s.frames_per_packet(), 48);
        assert_eq!(s.mediaclk_offset, Some(0));
        assert_eq!(s.ts_refclk_gm, Some(GM));
        assert_eq!(s.ts_refclk_domain, Some(0));
        assert_eq!(s.source_filter_ip, None);
        assert_eq!(s.raw, dante);
        // SPEC 5: Dante-style i= gives channel labels; no EtherAudio lines.
        assert_eq!(s.channel_labels, vec!["Left", "Right"]);
        assert_eq!(s.ea, None);
    }

    #[test]
    fn parse_ravenna_session_level_and_lf() {
        // Session-level c= and source-filter, L16, fractional ptime, mediaclk
        // offset with rate, IEEE1588-2019, extra media section, LF only.
        let rav = "v=0\n\
o=- 1311738121 1311738121 IN IP4 192.168.0.155\n\
s=Stage Box 1\n\
i=Ravenna session\n\
c=IN IP4 239.1.16.51/15\n\
t=0 0\n\
a=clock-domain:PTPv2 3\n\
a=source-filter: incl IN IP4 239.1.16.51 192.168.0.155\n\
a=ts-refclk:ptp=IEEE1588-2019:00-1d-c1-ff-fe-12-34-56:3\n\
m=audio 5004 RTP/AVP 96 98\n\
a=rtpmap:96 L32/48000/8\n\
a=rtpmap:98 L16/48000/8\n\
a=ptime:0.250\n\
a=framecount:12\n\
a=mediaclk:direct=963214424 rate=48000/1\n\
a=x-unknown:whatever\n\
a=recvonly\n\
m=video 5006 RTP/AVP 99\n\
c=IN IP4 239.9.9.9/1\n\
a=rtpmap:99 raw/90000\n";
        let s = SdpStream::parse(rav).unwrap();
        assert_eq!(s.name, "Stage Box 1");
        assert_eq!(s.info.as_deref(), Some("Ravenna session"));
        assert_eq!(s.dest_ip, Ipv4Addr::new(239, 1, 16, 51));
        assert_eq!(s.ttl, Some(15));
        assert_eq!(s.payload_type, 98);
        assert_eq!(s.encoding, Encoding::L16);
        assert_eq!(s.channels, 8);
        assert_eq!(s.ptime_ms, 0.25);
        assert_eq!(s.framecount, Some(12));
        assert_eq!(s.frames_per_packet(), 12);
        assert_eq!(s.mediaclk_offset, Some(963_214_424));
        assert_eq!(s.ts_refclk_gm, Some(GM));
        assert_eq!(s.ts_refclk_domain, Some(3));
        assert_eq!(s.source_filter_ip, Some(Ipv4Addr::new(192, 168, 0, 155)));
    }

    #[test]
    fn parse_tolerates_variants() {
        // Media-level c= overrides session-level; no ptime but framecount;
        // traceable refclk; clock-domain supplies the domain; unicast drops TTL.
        let t = "v=0\r\n\
o=user 1 1 IN IP4 10.1.1.1\r\n\
s=x\r\n\
c=IN IP4 239.0.0.1/8\r\n\
t=0 0\r\n\
a=clock-domain:PTPv2 5\r\n\
m=audio 6000/1 RTP/AVP 100\r\n\
c=IN IP4 10.1.1.2\r\n\
a=rtpmap:100 l24/48000\r\n\
a=framecount:6\r\n\
a=ts-refclk:ptp=traceable\r\n";
        let s = SdpStream::parse(t).unwrap();
        assert_eq!(s.dest_ip, Ipv4Addr::new(10, 1, 1, 2));
        assert_eq!(s.ttl, None);
        assert_eq!(s.port, 6000);
        assert_eq!(s.channels, 1);
        assert!((s.ptime_ms - 0.125).abs() < 1e-12);
        assert_eq!(s.ts_refclk_gm, None);
        assert_eq!(s.ts_refclk_domain, Some(5));
        assert_eq!(s.mediaclk_offset, None);
        assert_eq!(s.ptime_ms, 0.125);
    }

    #[test]
    fn parse_errors() {
        assert_eq!(SdpStream::parse(""), Err(SdpError::Missing("o= origin")));
        let no_m = "v=0\no=- 1 1 IN IP4 1.2.3.4\ns=a\nc=IN IP4 239.1.1.1/1\n";
        assert_eq!(SdpStream::parse(no_m), Err(SdpError::Missing("m=audio")));
        let no_c =
            "v=0\no=- 1 1 IN IP4 1.2.3.4\ns=a\nm=audio 5004 RTP/AVP 97\na=rtpmap:97 L24/48000/2\n";
        assert_eq!(
            SdpStream::parse(no_c),
            Err(SdpError::Missing("c= connection"))
        );
        let bad_enc = "o=- 1 1 IN IP4 1.2.3.4\nc=IN IP4 239.1.1.1\nm=audio 5004 RTP/AVP 97\na=rtpmap:97 AM824/48000/2\n";
        assert_eq!(
            SdpStream::parse(bad_enc),
            Err(SdpError::UnsupportedEncoding("AM824".into()))
        );
        let no_map = "o=- 1 1 IN IP4 1.2.3.4\nc=IN IP4 239.1.1.1\nm=audio 5004 RTP/AVP 97\n";
        assert!(matches!(
            SdpStream::parse(no_map),
            Err(SdpError::Missing(_))
        ));
        let v6 = "o=- 1 1 IN IP6 ::1\n";
        assert!(matches!(
            SdpStream::parse(v6),
            Err(SdpError::UnsupportedAddress(_))
        ));
        let bad_c = "o=- 1 1 IN IP4 1.2.3.4\nc=IN IP4 nope\n";
        assert!(matches!(
            SdpStream::parse(bad_c),
            Err(SdpError::Malformed(_))
        ));
    }

    #[test]
    fn first_usable_audio_section_wins() {
        // RT-6: an ST 2110 session with video first, then L24 audio.
        let combo = "v=0\r\n\
o=- 7 1 IN IP4 10.0.0.9\r\n\
s=Cam 1\r\n\
t=0 0\r\n\
m=video 5000 RTP/AVP 96\r\n\
c=IN IP4 239.1.1.1/32\r\n\
a=rtpmap:96 raw/90000\r\n\
a=ptime:9\r\n\
m=audio 5004 RTP/AVP 97\r\n\
c=IN IP4 239.1.1.2/32\r\n\
a=rtpmap:97 L24/48000/2\r\n\
a=ptime:1\r\n";
        let s = SdpStream::parse(combo).unwrap();
        assert_eq!(s.dest_ip, Ipv4Addr::new(239, 1, 1, 2));
        assert_eq!((s.port, s.payload_type, s.channels), (5004, 97, 2));
        assert_eq!(s.ptime_ms, 1.0);
        // AM824 first, then L24: the L24 section is used, with its own
        // attributes (not the AM824 section's).
        let am = "v=0\n\
o=- 8 1 IN IP4 10.0.0.9\n\
s=AES3\n\
c=IN IP4 239.1.1.5/32\n\
t=0 0\n\
a=ptime:1\n\
m=audio 5004 RTP/AVP 96\n\
a=rtpmap:96 AM824/48000/2\n\
a=framecount:6\n\
m=audio 5006 RTP/AVP 98\n\
c=IN IP4 239.1.1.6/32\n\
a=rtpmap:98 L24/48000/8\n";
        let s = SdpStream::parse(am).unwrap();
        assert_eq!((s.dest_ip, s.port), (Ipv4Addr::new(239, 1, 1, 6), 5006));
        assert_eq!((s.encoding, s.channels), (Encoding::L24, 8));
        assert_eq!(s.framecount, None);
        assert_eq!(s.ptime_ms, 1.0, "session-level ptime inherited");
        // Session-level c= is inherited by a later section.
        let inherit = am.replace("c=IN IP4 239.1.1.6/32\n", "");
        assert_eq!(
            SdpStream::parse(&inherit).unwrap().dest_ip,
            Ipv4Addr::new(239, 1, 1, 5)
        );
        // Only unusable sections: the first audio section's error.
        let only_am = am.split("m=audio 5006").next().unwrap().to_owned();
        assert_eq!(
            SdpStream::parse(&only_am),
            Err(SdpError::UnsupportedEncoding("AM824".into()))
        );
    }

    #[test]
    fn origin_identity() {
        let t = "o=alice 99999999999999999999 3 IN IP4 10.7.7.7\nc=IN IP4 239.1.1.1/1\nm=audio 5004 RTP/AVP 97\na=rtpmap:97 L24/48000/2\n";
        let s = SdpStream::parse(t).unwrap();
        assert_eq!(s.session_id, 0);
        assert_eq!(s.origin_username, "alice");
        assert_eq!(s.origin_session, "99999999999999999999");
        assert_eq!(
            s.session_identity(),
            (
                "alice".to_owned(),
                "99999999999999999999".to_owned(),
                Ipv4Addr::new(10, 7, 7, 7)
            )
        );
        let ours = SdpStream::aes67_tx(
            "x",
            Ipv4Addr::LOCALHOST,
            42,
            1,
            Ipv4Addr::new(239, 69, 0, 1),
            5004,
            1,
            GM,
            0,
        );
        assert_eq!(ours.session_identity().0, "-");
        assert_eq!(ours.session_identity().1, "42");
        let back = SdpStream::parse(&ours.generate()).unwrap();
        assert_eq!(back.session_identity(), ours.session_identity());
    }

    #[test]
    fn empty_name_is_a_space() {
        let s = SdpStream::aes67_tx(
            " ",
            Ipv4Addr::LOCALHOST,
            1,
            1,
            Ipv4Addr::new(239, 69, 0, 1),
            5004,
            1,
            GM,
            0,
        );
        let g = s.generate();
        assert!(g.contains("\r\ns= \r\n"), "{g}");
        let s = SdpStream {
            name: String::new(),
            ..s
        };
        assert!(s.generate().contains("\r\ns= \r\n"));
    }

    #[test]
    fn gm_identity_formats() {
        assert_eq!(format_gm_identity(&GM), "00-1D-C1-FF-FE-12-34-56");
        assert_eq!(parse_gm_identity("00-1d-c1-ff-fe-12-34-56"), Some(GM));
        assert_eq!(parse_gm_identity("00:1D:C1:FF:FE:12:34:56"), Some(GM));
        assert_eq!(parse_gm_identity("001DC1FFFE123456"), Some(GM));
        assert_eq!(parse_gm_identity("00-1D-C1-FF-FE-12-34"), None);
        assert_eq!(parse_gm_identity("00-1D-C1-FF-FE-12-34-5G"), None);
        assert_eq!(parse_gm_identity("0-1D-C1-FF-FE-12-34-556"), None);
    }

    #[test]
    fn ptime_formatting() {
        assert_eq!(format_ptime(1.0), "1");
        assert_eq!(format_ptime(4.0), "4");
        assert_eq!(format_ptime(0.125), "0.125");
        assert_eq!(format_ptime(0.25), "0.25");
        assert_eq!(format_ptime(1.0 / 3.0), "0.333");
    }

    #[test]
    fn session_ids() {
        let a = session_id_for("tx-1");
        assert_eq!(a, session_id_for("tx-1"));
        assert_ne!(a, session_id_for("tx-2"));
        assert!(a > 0 && a <= u32::MAX as u64);
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn name_newlines_sanitised() {
        let mut s = SdpStream::aes67_tx(
            "a\r\nb",
            Ipv4Addr::LOCALHOST,
            1,
            1,
            Ipv4Addr::new(239, 69, 0, 1),
            5004,
            1,
            GM,
            0,
        );
        s.ts_refclk_gm = None;
        let g = s.generate();
        assert!(g.contains("\r\ns=a  b\r\n"));
        assert!(!g.contains("ts-refclk"));
    }

    #[test]
    fn origin_identity_reads_the_o_line_alone() {
        let ip = Ipv4Addr::new(10, 1, 2, 3);
        assert_eq!(
            super::origin_identity("o=- 42 7 IN IP4 10.1.2.3\r\n"),
            Some((("-".into(), "42".into(), ip), 7))
        );
        let full = "v=0\r\no=alice 99999999999999999999 3 IN IP4 10.1.2.3\r\ns=x\r\nc=IN IP4 239.1.1.1/16\r\nt=0 0\r\nm=audio 5004 RTP/AVP 97\r\na=rtpmap:97 L24/48000/2\r\n";
        let (key, ver) = super::origin_identity(full).unwrap();
        assert_eq!(key, SdpStream::parse(full).unwrap().session_identity());
        assert_eq!(ver, 3);
        assert_eq!(super::origin_identity(""), None);
        assert_eq!(
            super::origin_identity("v=0\r\nm=audio 5004 RTP/AVP 97\r\no=- 1 1 IN IP4 1.2.3.4\r\n"),
            None
        );
        assert_eq!(super::origin_identity("o=- 1 1 IN IP6 ::1\n"), None);
        assert_eq!(super::origin_identity("o=garbage\n"), None);
    }

    fn ea_meta() -> EaMeta {
        EaMeta {
            node_id: "3f9c2a1b7d4e6f80".into(),
            host: "foh-mac".into(),
            send_id: "send-2".into(),
            part: 2,
            first: 9,
            send_name: "Stage Mix".into(),
            labels: vec![
                "Kick".into(),
                "".into(),
                "Snare|Top".into(),
                "".into(),
                "".into(),
                "".into(),
                "".into(),
                "100%".into(),
            ],
            unused: vec![2, 4],
        }
    }

    fn ea_stream(channels: u16, ea: Option<EaMeta>) -> SdpStream {
        SdpStream {
            ea,
            ..SdpStream::aes67_tx(
                "Stage Mix 9-16",
                Ipv4Addr::new(192, 168, 1, 20),
                session_id_for("send-2.2"),
                3,
                Ipv4Addr::new(239, 69, 20, 3),
                5004,
                channels,
                GM,
                0,
            )
        }
    }

    /// SPEC 5 / 5.1 / 13.1: the 0.0.1 template followed by all five
    /// EtherAudio lines, in order; it parses back to the same stream.
    #[test]
    fn generate_with_ea_exact() {
        let s = ea_stream(8, Some(ea_meta()));
        let sid = session_id_for("send-2.2");
        let expected = format!(
            "v=0\r\n\
o=- {sid} 3 IN IP4 192.168.1.20\r\n\
s=Stage Mix 9-16\r\n\
c=IN IP4 239.69.20.3/16\r\n\
t=0 0\r\n\
a=clock-domain:PTPv2 0\r\n\
m=audio 5004 RTP/AVP 98\r\n\
c=IN IP4 239.69.20.3/16\r\n\
a=rtpmap:98 L24/48000/8\r\n\
a=sync-time:0\r\n\
a=framecount:48\r\n\
a=ptime:1\r\n\
a=mediaclk:direct=0\r\n\
a=ts-refclk:ptp=IEEE1588-2008:00-1D-C1-FF-FE-12-34-56:0\r\n\
a=recvonly\r\n\
a=source-filter: incl IN IP4 239.69.20.3 192.168.1.20\r\n\
a=x-etheraudio-node:3f9c2a1b7d4e6f80 foh-mac\r\n\
a=x-etheraudio-group:send-2 2 9\r\n\
a=x-etheraudio-group-name:Stage Mix\r\n\
a=x-etheraudio-labels:Kick||Snare%7CTop|||||100%25\r\n\
a=x-etheraudio-unused:2,4\r\n"
        );
        let g = s.generate();
        assert_eq!(g, expected);
        // The 0.0.1 block is a byte-for-byte prefix.
        let plain = ea_stream(8, None).generate();
        assert!(g.starts_with(&plain));
        let p = SdpStream::parse(&g).unwrap();
        assert_eq!(p.ea, Some(ea_meta()));
        assert_eq!(
            SdpStream {
                raw: String::new(),
                ..p
            },
            s
        );
    }

    /// Labels and unused lines are omitted when empty; the group line is
    /// `{send_id} {part} {first}` and carries no part or channel totals.
    #[test]
    fn generate_with_ea_omits_empty_lines() {
        let ea = EaMeta {
            labels: vec![String::new(); 4],
            unused: vec![],
            part: 1,
            first: 1,
            ..ea_meta()
        };
        let g = ea_stream(4, Some(ea.clone())).generate();
        assert!(g.ends_with(
            "a=x-etheraudio-node:3f9c2a1b7d4e6f80 foh-mac\r\n\
a=x-etheraudio-group:send-2 1 1\r\n\
a=x-etheraudio-group-name:Stage Mix\r\n"
        ));
        assert!(!g.contains("x-etheraudio-labels"));
        assert!(!g.contains("x-etheraudio-unused"));
        let p = SdpStream::parse(&g).unwrap().ea.unwrap();
        assert_eq!(p.labels, Vec::<String>::new());
        assert_eq!(p.unused, Vec::<u16>::new());
        // Fewer labels than channels are padded; more are cut; unused
        // entries outside the stream are dropped; control characters in
        // the host and name become spaces (one line each).
        let ea = EaMeta {
            host: "  foh\nmac ".into(),
            send_name: "Stage\r\nMix".into(),
            labels: vec!["A".into(), "B".into(), "C".into(), "D".into(), "E".into()],
            unused: vec![9, 3, 3, 0],
            ..ea_meta()
        };
        let g = ea_stream(2, Some(ea)).generate();
        assert!(
            g.contains("a=x-etheraudio-node:3f9c2a1b7d4e6f80 foh mac\r\n"),
            "{g}"
        );
        assert!(g.contains("a=x-etheraudio-group-name:Stage  Mix\r\n"));
        assert!(g.contains("a=x-etheraudio-labels:A|B\r\n"));
        assert!(!g.contains("x-etheraudio-unused"));
        let ea = EaMeta {
            labels: vec!["A".into()],
            unused: vec![2],
            ..ea_meta()
        };
        let g = ea_stream(3, Some(ea)).generate();
        assert!(g.contains("a=x-etheraudio-labels:A||\r\n"));
        assert!(g.contains("a=x-etheraudio-unused:2\r\n"));
        // An empty host writes the node id alone.
        let ea = EaMeta {
            host: String::new(),
            ..ea_meta()
        };
        let g = ea_stream(8, Some(ea)).generate();
        assert!(g.contains("a=x-etheraudio-node:3f9c2a1b7d4e6f80\r\n"));
        assert_eq!(SdpStream::parse(&g).unwrap().ea.unwrap().host, "");
    }

    /// Labels percent-encoding round trip: `|`, `%`, control characters,
    /// DEL and multi-byte UTF-8; labels are cut to 32 characters.
    #[test]
    fn ea_label_encoding_roundtrip() {
        for l in [
            "",
            "Kick",
            "a|b",
            "100%",
            "%41",
            "tab\there",
            "nl\nx",
            "del\u{7f}",
            "Grüße 🎤 Chor",
            "日本語のラベル",
        ] {
            let e = ea_label_encode(l);
            assert!(
                !e.contains('|') && !e.chars().any(|c| c.is_control()),
                "{e}"
            );
            assert_eq!(ea_label_decode(&e).as_deref(), Some(l), "{l:?} -> {e}");
        }
        assert_eq!(ea_label_encode("a|b%\u{1}\u{7f}é"), "a%7Cb%25%01%7Fé");
        assert_eq!(ea_label_decode("%7c%7C").as_deref(), Some("||"));
        assert_eq!(ea_label_decode("%"), None);
        assert_eq!(ea_label_decode("%4"), None);
        assert_eq!(ea_label_decode("%G1"), None);
        assert_eq!(ea_label_decode("%FF"), None, "not UTF-8");
        // Through a whole SDP with a 40-character multi-byte label.
        let long: String = "é".repeat(40);
        let ea = EaMeta {
            labels: vec![long.clone(), "x".into()],
            unused: vec![],
            ..ea_meta()
        };
        let g = ea_stream(2, Some(ea)).generate();
        let p = SdpStream::parse(&g).unwrap().ea.unwrap();
        assert_eq!(p.labels, vec!["é".repeat(32), "x".to_owned()]);
    }

    /// Adds EtherAudio lines (given as SDP text) to a plain 8-channel
    /// stream, at media level.
    fn with_lines(lines: &str) -> SdpStream {
        let base = ea_stream(8, None).generate();
        SdpStream::parse(&format!("{base}{lines}")).unwrap()
    }

    /// SPEC 5.1 / 13.1: malformed EtherAudio lines give `ea: None` or empty
    /// labels/unused, never a parse failure.
    #[test]
    fn ea_malformed_lines() {
        let node = "a=x-etheraudio-node:3f9c2a1b7d4e6f80 foh-mac\r\n";
        let group = "a=x-etheraudio-group:send-2 2 9\r\n";
        // Both required lines present: Some, with send_name = send_id when
        // the name line is missing.
        let ok = with_lines(&format!("{node}{group}")).ea.unwrap();
        assert_eq!(ok.send_name, "send-2");
        assert_eq!((ok.part, ok.first), (2, 9));
        assert_eq!(ok.host, "foh-mac");
        // A missing node or group line.
        assert_eq!(with_lines(node).ea, None);
        assert_eq!(with_lines(group).ea, None);
        // Bad node ids.
        for bad in [
            "a=x-etheraudio-node:3F9C2A1B7D4E6F80 x\r\n",
            "a=x-etheraudio-node:3f9c2a1b7d4e6f8 x\r\n",
            "a=x-etheraudio-node:3f9c2a1b7d4e6f800 x\r\n",
            "a=x-etheraudio-node:3f9c2a1b7d4e6g80 x\r\n",
            "a=x-etheraudio-node:\r\n",
        ] {
            assert_eq!(with_lines(&format!("{bad}{group}")).ea, None, "{bad}");
        }
        // Bad group lines (8 channels: first may be at most 249).
        for bad in [
            "a=x-etheraudio-group:send-2 2\r\n",
            "a=x-etheraudio-group:send-2 2 9 4\r\n",
            "a=x-etheraudio-group:send/2 2 9\r\n",
            "a=x-etheraudio-group:send-2 0 9\r\n",
            "a=x-etheraudio-group:send-2 257 9\r\n",
            "a=x-etheraudio-group:send-2 2 0\r\n",
            "a=x-etheraudio-group:send-2 2 250\r\n",
            "a=x-etheraudio-group:send-2 x 9\r\n",
            "a=x-etheraudio-group:send-2 -1 9\r\n",
        ] {
            assert_eq!(with_lines(&format!("{node}{bad}")).ea, None, "{bad}");
        }
        let edge = with_lines(&format!("{node}a=x-etheraudio-group:s.1_A 256 249\r\n"));
        assert_eq!(edge.ea.map(|e| (e.part, e.first)), Some((256, 249)));
        // Labels with a wrong count or a bad escape: empty labels, rest kept.
        for bad in [
            "a=x-etheraudio-labels:a|b\r\n",
            "a=x-etheraudio-labels:a|b|c|d|e|f|g|h|i\r\n",
            "a=x-etheraudio-labels:%ZZ|b|c|d|e|f|g|h\r\n",
        ] {
            let ea = with_lines(&format!("{node}{group}{bad}")).ea.unwrap();
            assert!(ea.labels.is_empty(), "{bad}");
            assert_eq!(ea.send_id, "send-2");
        }
        let good = with_lines(&format!(
            "{node}{group}a=x-etheraudio-labels:a|b|c|d|e|f|g|h\r\n"
        ));
        assert_eq!(good.ea.unwrap().labels.len(), 8);
        // Unused outside 1..channels or garbage: empty; otherwise sorted.
        for bad in [
            "a=x-etheraudio-unused:0\r\n",
            "a=x-etheraudio-unused:9\r\n",
            "a=x-etheraudio-unused:1,x\r\n",
            "a=x-etheraudio-unused:\r\n",
        ] {
            let ea = with_lines(&format!("{node}{group}{bad}")).ea.unwrap();
            assert!(ea.unused.is_empty(), "{bad}");
        }
        let ea = with_lines(&format!("{node}{group}a=x-etheraudio-unused:8, 3,3\r\n"))
            .ea
            .unwrap();
        assert_eq!(ea.unused, vec![3, 8]);
        // A blank group name falls back to the send id.
        let ea = with_lines(&format!("{node}{group}a=x-etheraudio-group-name: \r\n"))
            .ea
            .unwrap();
        assert_eq!(ea.send_name, "send-2");
    }

    /// The attributes are read at media level, falling back to session
    /// level, per attribute; media wins.
    #[test]
    fn ea_session_level_fallback() {
        let t = "v=0\r\n\
o=- 5 1 IN IP4 10.0.0.5\r\n\
s=Band 1-8\r\n\
t=0 0\r\n\
a=x-etheraudio-node:9b0e4d2c1a7f3e65 stage-mac\r\n\
a=x-etheraudio-group:send-1 1 1\r\n\
a=x-etheraudio-group-name:Session Name\r\n\
m=audio 5004 RTP/AVP 98\r\n\
c=IN IP4 239.69.31.1/16\r\n\
a=rtpmap:98 L24/48000/2\r\n\
a=x-etheraudio-group-name:Band\r\n\
a=x-etheraudio-labels:Kick|Snare\r\n";
        let ea = SdpStream::parse(t).unwrap().ea.unwrap();
        assert_eq!(ea.node_id, "9b0e4d2c1a7f3e65");
        assert_eq!(ea.host, "stage-mac");
        assert_eq!(ea.send_id, "send-1");
        assert_eq!(ea.send_name, "Band");
        assert_eq!(ea.labels, vec!["Kick", "Snare"]);
    }

    /// SPEC 13.1: frames_per_packet from framecount, and from ptime 1,
    /// 0.125 and 0.333 ms.
    #[test]
    fn frames_per_packet_variants() {
        let base = "o=- 1 1 IN IP4 10.0.0.1\nc=IN IP4 239.1.1.1/16\nm=audio 5004 RTP/AVP 97\na=rtpmap:97 L24/48000/2\n";
        let fpp = |extra: &str| {
            SdpStream::parse(&format!("{base}{extra}"))
                .unwrap()
                .frames_per_packet()
        };
        assert_eq!(fpp(""), 48);
        assert_eq!(fpp("a=ptime:1\n"), 48);
        assert_eq!(fpp("a=ptime:0.125\n"), 6);
        assert_eq!(fpp("a=ptime:0.333\n"), 16);
        assert_eq!(fpp("a=ptime:0.25\n"), 12);
        assert_eq!(fpp("a=ptime:4\n"), 192);
        assert_eq!(fpp("a=framecount:12\n"), 12);
        assert_eq!(fpp("a=ptime:1\na=framecount:6\n"), 6, "framecount wins");
    }

    /// SPEC 5: Dante-style `i=` channel labels.
    #[test]
    fn dante_i_labels() {
        assert_eq!(
            dante_channel_labels("2 channels: TxChan 0, TxChan 1", 2),
            vec!["TxChan 0", "TxChan 1"]
        );
        assert_eq!(dante_channel_labels("1 channel: Mono", 1), vec!["Mono"]);
        assert_eq!(
            dante_channel_labels("3 channels: a, , c ", 3),
            vec!["a", "", "c"]
        );
        // Count mismatch (header or list), free text, wrong word.
        assert!(dante_channel_labels("2 channels: TxChan 0, TxChan 1", 3).is_empty());
        assert!(dante_channel_labels("2 channels: a, b, c", 2).is_empty());
        assert!(dante_channel_labels("2 channels: a", 2).is_empty());
        assert!(dante_channel_labels("Ravenna session", 2).is_empty());
        assert!(dante_channel_labels("2 lanes: a, b", 2).is_empty());
        assert!(dante_channel_labels("", 1).is_empty());
        // Cut to 32 characters, control characters removed.
        let long = format!("1 channel: {}", "x".repeat(40));
        assert_eq!(dante_channel_labels(&long, 1), vec!["x".repeat(32)]);
        assert_eq!(dante_channel_labels("1 channel: a\u{7}b", 1), vec!["ab"]);
        // Through the parser: media-level i= wins over session level.
        let t = "o=- 1 1 IN IP4 169.254.1.2\ns=CL5 : 1\ni=session text\nc=IN IP4 239.65.1.1/32\nm=audio 5004 RTP/AVP 97\ni=2 channels: TxChan 0, TxChan 1\na=rtpmap:97 L24/48000/2\n";
        let p = SdpStream::parse(t).unwrap();
        assert_eq!(p.channel_labels, vec!["TxChan 0", "TxChan 1"]);
        let t = t.replace("i=2 channels: TxChan 0, TxChan 1\n", "");
        assert!(SdpStream::parse(&t).unwrap().channel_labels.is_empty());
    }

    #[test]
    fn id_validators() {
        assert!(is_valid_node_id("0123456789abcdef"));
        assert!(!is_valid_node_id("0123456789ABCDEF"));
        assert!(!is_valid_node_id(""));
        assert!(is_valid_send_id("tx-1"));
        assert!(is_valid_send_id("send-2.1_A"));
        assert!(is_valid_send_id(&"a".repeat(64)));
        assert!(!is_valid_send_id(&"a".repeat(65)));
        assert!(!is_valid_send_id(""));
        assert!(!is_valid_send_id("a b"));
        assert!(!is_valid_send_id("a/b"));
    }
}
