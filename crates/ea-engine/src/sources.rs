// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Sources: aggregation of this Mac's sends, discovered streams and
//! remembered sources into the blocks of channels the matrix shows, with
//! stable identities, matching, re-keying, host grouping and the one
//! order every list uses (SPEC 7.4). Pure functions.

use std::collections::{BTreeMap, HashSet};
use std::net::Ipv4Addr;

use ea_core::sdp::SdpStream;

use crate::config::{
    clean_text, name_from_sdp, parse_channel_key, Config, RememberedSource, Route, SourceKind,
    StoredPart,
};
use crate::natsort;
use crate::sap::Discovered;

/// Ms in 10 minutes (`last_seen_unix_ms` refresh while present).
pub const LAST_SEEN_REFRESH_MS: u64 = 600_000;
/// A remembered source is pruned after this long absent (SPEC 7.4).
pub const PRUNE_AFTER_MS: u64 = 24 * 3_600_000;

/// The key of an EtherAudio send: `ea-{node_id}-{send_id}`.
pub fn ea_key(node_id: &str, send_id: &str) -> String {
    format!("ea-{node_id}-{send_id}")
}

/// The key of a plain AES67 stream: `aes67-{h}`, h = FNV-1a 64 of
/// `username \0 session \0 origin_ip`.
pub fn aes67_key(user: &str, session: &str, origin: Ipv4Addr) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let o = origin.to_string();
    for b in user
        .bytes()
        .chain([0u8])
        .chain(session.bytes())
        .chain([0u8])
        .chain(o.bytes())
    {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("aes67-{h:016x}")
}

/// `"{username} {session id}"` of an SDP's `o=` line.
pub fn session_text(sdp: &SdpStream) -> String {
    let (u, s, _) = sdp.session_identity();
    format!("{u} {s}")
}

/// Why this Mac cannot hear one of its own send parts (local loopback,
/// SPEC 1.1), or None if it can. Local routes receive the Mac's own
/// stream from the network: that works for multicast (the engine turns on
/// multicast loop) and for a stream sent to this Mac's own address, but a
/// stream sent to another device never comes back. Subscribing to it would
/// also bind a wildcard socket on the unicast port, which can take packets
/// meant for another unicast subscription on that port.
pub fn local_unreachable(sdp: &SdpStream) -> Option<String> {
    let d = sdp.dest_ip;
    if d.is_multicast() || d.is_unspecified() || d.is_loopback() || d == sdp.origin_ip {
        return None;
    }
    Some(format!(
        "{} goes to one device ({d}), so this Mac cannot hear it. Use an automatic \
         (multicast) address to monitor it here.",
        name_from_sdp(&sdp.name)
    ))
}

/// One of this Mac's send parts with its generated SDP.
#[derive(Clone, Debug)]
pub struct LocalPart {
    pub send_id: String,
    pub part: u32,
    pub sdp: SdpStream,
}

/// One part (stream) of a source.
#[derive(Clone, Debug)]
pub struct SourcePart {
    pub part: u32,
    /// Source channel of stream channel 1.
    pub first: u32,
    pub channels: u32,
    /// The present SDP if present, else the stored one.
    pub sdp: SdpStream,
    pub present: bool,
}

/// A source as the matrix shows it.
#[derive(Clone, Debug)]
pub struct Source {
    pub key: String,
    pub kind: SourceKind,
    pub local: bool,
    pub present: bool,
    pub remembered: bool,
    pub manual: bool,
    pub name: String,
    pub label: Option<String>,
    /// EtherAudio: the sender's network name; AES67: the origin address.
    pub host: String,
    pub host_key: String,
    pub node_id: Option<String>,
    pub send_id: Option<String>,
    pub origin_ip: Option<Ipv4Addr>,
    pub session: Option<String>,
    pub last_seen_unix_ms: Option<u64>,
    pub channels: u32,
    /// Sender labels per source channel (index 0 = channel 1).
    pub sender_labels: Vec<String>,
    /// User labels by source channel.
    pub user_labels: BTreeMap<u32, String>,
    /// Source channels that are empty places at the sender.
    pub unused: Vec<u32>,
    pub parts: Vec<SourcePart>,
    pub warning: Option<String>,
}

impl Source {
    /// `label` if set, else `name`.
    pub fn display_name(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }

    /// The label of channel c: user label, else sender label, else "".
    pub fn channel_label(&self, c: u32) -> (&str, Option<&'static str>) {
        if let Some(l) = self.user_labels.get(&c) {
            return (l, Some("user"));
        }
        match self.sender_labels.get(c as usize - 1) {
            Some(l) if !l.is_empty() => (l, Some("sender")),
            _ => ("", None),
        }
    }

    /// The part carrying source channel `c` and the stream channel there.
    pub fn part_for(&self, c: u32) -> Option<(&SourcePart, u32)> {
        self.parts
            .iter()
            .find(|p| c >= p.first && c < p.first + p.channels)
            .map(|p| (p, c - p.first + 1))
    }

    /// Packet time in ms (of the first known part; 1 ms if none).
    pub fn packet_time_ms(&self) -> f64 {
        self.parts
            .iter()
            .find(|p| p.present)
            .or(self.parts.first())
            .map(|p| p.sdp.frames_per_packet() as f64 / 48.0)
            .unwrap_or(1.0)
    }

    /// The minimum receive buffer for this source (packet time + 2 ms).
    pub fn min_rx_latency_ms(&self) -> f64 {
        crate::sends::round1(self.packet_time_ms() + 2.0)
    }

    /// The reference clock of the first known part: (grandmaster, domain).
    pub fn refclk(&self) -> Option<([u8; 8], Option<u8>)> {
        let p = self
            .parts
            .iter()
            .find(|p| p.present)
            .or(self.parts.first())?;
        p.sdp.ts_refclk_gm.map(|g| (g, p.sdp.ts_refclk_domain))
    }
}

/// A device (host) grouping sources.
#[derive(Clone, Debug)]
pub struct Host {
    pub key: String,
    pub label: String,
    pub auto_label: String,
    pub custom_label: bool,
    pub local: bool,
    pub warning: Option<String>,
    /// Indexes into [`Catalog::sources`], in order.
    pub sources: Vec<usize>,
}

/// Every source, grouped and ordered (SPEC 7.4 order).
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    /// In host order, then source order.
    pub sources: Vec<Source>,
    pub hosts: Vec<Host>,
}

impl Catalog {
    /// The source with this key.
    pub fn get(&self, key: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.key == key)
    }

    /// The host with this key.
    pub fn host(&self, key: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.key == key)
    }
}

/// What every SDP field that matters for receiving or display looks like;
/// a change of it updates the stored copy (SPEC 7.4).
fn signature(s: &SdpStream) -> String {
    format!(
        "{}|{}|{}|{:?}|{}|{}|{:?}|{:?}|{}|{:?}|{:?}",
        s.dest_ip,
        s.port,
        s.channels,
        s.encoding,
        s.payload_type,
        s.frames_per_packet(),
        s.source_filter_ip,
        s.mediaclk_offset,
        s.name,
        s.ea,
        s.channel_labels
    )
}

fn parse_stored(p: &StoredPart) -> Option<SdpStream> {
    SdpStream::parse(&p.sdp).ok()
}

/// (first, channels) of a stream for an EtherAudio source.
fn ea_span(s: &SdpStream) -> (u32, u32) {
    let first = s.ea.as_ref().map(|e| e.first as u32).unwrap_or(1);
    (first, s.channels as u32)
}

fn user_labels(r: &RememberedSource) -> BTreeMap<u32, String> {
    r.channel_labels
        .iter()
        .filter_map(|(k, v)| Some((parse_channel_key(k)?, v.clone())))
        .collect()
}

/// Present remote streams grouped into sources (before matching).
struct RemoteEa<'a> {
    node_id: String,
    send_id: String,
    /// part → (stream, discovered entry)
    parts: BTreeMap<u32, Vec<&'a Discovered>>,
}

/// Resolves which of several streams claiming one EtherAudio part wins:
/// the one from the remembered origin, else the lowest address.
fn pick_claim<'a>(claims: &[&'a Discovered], remembered_origin: Option<&str>) -> &'a Discovered {
    if let Some(o) = remembered_origin {
        if let Some(d) = claims.iter().find(|d| d.stream.origin_ip.to_string() == o) {
            return d;
        }
    }
    claims
        .iter()
        .min_by_key(|d| u32::from(d.stream.origin_ip))
        .expect("non-empty")
}

fn group_remote_ea<'a>(remote: &'a [Discovered], own_node: &str) -> BTreeMap<String, RemoteEa<'a>> {
    let mut out: BTreeMap<String, RemoteEa<'a>> = BTreeMap::new();
    for d in remote.iter().filter(|d| !d.local) {
        let Some(ea) = &d.stream.ea else { continue };
        if ea.node_id == own_node {
            // A copy of this Mac (node id conflict, reported in the
            // status); its sends would collide with ours.
            continue;
        }
        let key = ea_key(&ea.node_id, &ea.send_id);
        out.entry(key)
            .or_insert_with(|| RemoteEa {
                node_id: ea.node_id.clone(),
                send_id: ea.send_id.clone(),
                parts: BTreeMap::new(),
            })
            .parts
            .entry(ea.part as u32)
            .or_default()
            .push(d);
    }
    out
}

/// Matching of remote AES67 streams (no metadata) to remembered sources
/// (SPEC 7.4 step 4): returns discovered id → key.
fn match_aes67(cfg: &Config, remote: &[Discovered]) -> Vec<(usize, String, bool)> {
    let plain: Vec<(usize, &Discovered)> = remote
        .iter()
        .enumerate()
        .filter(|(_, d)| !d.local && d.stream.ea.is_none())
        .collect();
    let aes: Vec<&RememberedSource> = cfg
        .sources
        .iter()
        .filter(|s| s.kind == SourceKind::Aes67)
        .collect();
    let mut out: Vec<(usize, String, bool)> = Vec::new();
    let mut matched: HashSet<&str> = HashSet::new();
    let mut unmatched = Vec::new();
    // a. same session and origin.
    for (i, d) in &plain {
        let sess = session_text(&d.stream);
        let ip = d.stream.origin_ip.to_string();
        match aes
            .iter()
            .find(|r| r.session.as_deref() == Some(&sess) && r.origin_ip == ip)
        {
            Some(r) if !matched.contains(r.key.as_str()) => {
                matched.insert(r.key.as_str());
                out.push((*i, r.key.clone(), false));
            }
            _ => unmatched.push((*i, *d)),
        }
    }
    // b. unique name and channel count among unmatched remembered ones.
    let mut rest = Vec::new();
    for (i, d) in unmatched {
        let name = name_from_sdp(&d.stream.name);
        let cands: Vec<&&RememberedSource> = aes
            .iter()
            .filter(|r| {
                !matched.contains(r.key.as_str())
                    && r.name == name
                    && r.channels == d.stream.channels as u32
            })
            .collect();
        // Unique among the remembered sources, and no other unmatched
        // present stream competes for it.
        if cands.len() == 1 {
            out.push((i, cands[0].key.clone(), true));
            matched.insert(cands[0].key.as_str());
        } else {
            rest.push((i, d));
        }
    }
    // c. unremembered, computed key (suffix on collision).
    let remembered_keys: HashSet<&str> = cfg.sources.iter().map(|s| s.key.as_str()).collect();
    let mut used: HashSet<String> = out.iter().map(|(_, k, _)| k.clone()).collect();
    for (i, d) in rest {
        let (u, s, ip) = d.stream.session_identity();
        let base = aes67_key(&u, &s, ip);
        let mut key = base.clone();
        let mut n = 2;
        while remembered_keys.contains(key.as_str()) || used.contains(&key) {
            key = format!("{base}-{n}");
            n += 1;
        }
        used.insert(key.clone());
        out.push((i, key, false));
    }
    out
}

/// What [`reconcile`] changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReconcileResult {
    /// Something a route means changed (re-key): new `config_revision`
    /// and save at once.
    pub revision: bool,
    /// Remembered data changed (SDP copies, names, addresses, last seen):
    /// save (the engine throttles these).
    pub data: bool,
    pub logs: Vec<String>,
}

/// Updates the remembered sources from what is present (SPEC 7.4 steps 2
/// and 4b, "Updating remembered data"): re-keys sources of upgraded
/// senders, follows AES67 devices to a new address, refreshes stored SDP
/// copies and `last_seen_unix_ms`. `was_present` holds the keys present at
/// the previous call and is updated.
pub fn reconcile(
    cfg: &mut Config,
    local: &[LocalPart],
    remote: &[Discovered],
    now_ms: u64,
    was_present: &mut HashSet<String>,
) -> ReconcileResult {
    let mut res = ReconcileResult::default();
    // 2. Re-key upgraded senders.
    let mut ea_streams: Vec<(&SdpStream, String, bool)> = Vec::new();
    for p in local {
        ea_streams.push((&p.sdp, cfg.local_key(&p.send_id), true));
    }
    for d in remote.iter().filter(|d| !d.local) {
        if let Some(ea) = &d.stream.ea {
            if ea.node_id != cfg.node_id {
                ea_streams.push((&d.stream, ea_key(&ea.node_id, &ea.send_id), false));
            }
        }
    }
    for (sdp, k, is_local) in &ea_streams {
        let sess = session_text(sdp);
        let ip = sdp.origin_ip.to_string();
        let Some(ri) = cfg.sources.iter().position(|r| {
            r.kind == SourceKind::Aes67 && r.session.as_deref() == Some(&sess) && r.origin_ip == ip
        }) else {
            continue;
        };
        let r = cfg.sources.remove(ri);
        let first = sdp.ea.as_ref().map(|e| e.first as u32).unwrap_or(1);
        let mut n = 0;
        let remap = |route: &mut Route, n: &mut usize| {
            if route.source == r.key {
                route.source = k.clone();
                route.channel = first + route.channel - 1;
                *n += 1;
            }
        };
        for route in cfg.routes.iter_mut() {
            remap(route, &mut n);
        }
        let mut np = 0;
        for p in cfg.presets.iter_mut() {
            for route in p.routes.iter_mut() {
                remap(route, &mut np);
            }
        }
        if !*is_local {
            let shifted: BTreeMap<String, String> = r
                .channel_labels
                .iter()
                .filter_map(|(c, v)| {
                    Some(((parse_channel_key(c)? + first - 1).to_string(), v.clone()))
                })
                .collect();
            match cfg.sources.iter_mut().find(|s| &s.key == k) {
                Some(e) => {
                    if e.label.is_none() {
                        e.label = r.label.clone();
                    }
                    for (c, v) in shifted {
                        e.channel_labels.entry(c).or_insert(v);
                    }
                    e.manual |= r.manual;
                }
                None => {
                    let ea = sdp.ea.as_ref().expect("ea stream");
                    let part = ea.part as u32;
                    let mut labels = vec![String::new(); (first - 1) as usize];
                    labels.extend(ea.labels.iter().cloned());
                    cfg.sources.push(RememberedSource {
                        key: k.clone(),
                        kind: SourceKind::Etheraudio,
                        name: clean_text(&ea.send_name, 100),
                        label: r.label.clone(),
                        host: clean_text(&ea.host, 64),
                        node_id: Some(ea.node_id.clone()),
                        send_id: Some(ea.send_id.clone()),
                        origin_ip: ip.clone(),
                        session: None,
                        channels: first + sdp.channels as u32 - 1,
                        labels,
                        channel_labels: shifted,
                        unused: ea.unused.iter().map(|u| *u as u32 + first - 1).collect(),
                        manual: r.manual,
                        last_seen_unix_ms: Some(now_ms),
                        streams: vec![StoredPart {
                            part,
                            sdp: sdp.raw.clone(),
                        }],
                    });
                }
            }
        }
        res.revision = true;
        res.logs.push(format!(
            "Source {} on {} upgraded to EtherAudio; {n} routes kept",
            r.name, r.origin_ip
        ));
    }

    // 4. AES67 matching, including moves (4b).
    let mut present: HashSet<String> = HashSet::new();
    for (i, key, moved) in match_aes67(cfg, remote) {
        let d = &remote[i];
        present.insert(key.clone());
        let Some(r) = cfg.sources.iter_mut().find(|s| s.key == key) else {
            continue;
        };
        let ip = d.stream.origin_ip.to_string();
        if moved {
            res.logs.push(format!("source {} moved to {ip}", r.name));
            r.origin_ip = ip.clone();
            r.session = Some(session_text(&d.stream));
            res.data = true;
        }
        let name = name_from_sdp(&d.stream.name);
        let ch = d.stream.channels as u32;
        let stored_sig = r
            .streams
            .first()
            .and_then(parse_stored)
            .map(|s| signature(&s));
        if stored_sig.as_deref() != Some(&signature(&d.stream))
            || r.name != name
            || r.channels != ch
            || r.labels != d.stream.channel_labels
        {
            r.name = name;
            r.channels = ch;
            r.labels = d.stream.channel_labels.clone();
            r.streams = vec![StoredPart {
                part: 1,
                sdp: d.stream.raw.clone(),
            }];
            res.data = true;
        }
    }
    // 3. EtherAudio sources: refresh stored copies.
    let groups = group_remote_ea(remote, &cfg.node_id);
    for (key, g) in &groups {
        present.insert(key.clone());
        let Some(r) = cfg.sources.iter_mut().find(|s| &s.key == key) else {
            continue;
        };
        let mut changed = false;
        for (part, claims) in &g.parts {
            let d = pick_claim(claims, Some(&r.origin_ip));
            let s = &d.stream;
            let ea = s.ea.as_ref().expect("ea");
            match r.streams.iter_mut().find(|p| p.part == *part) {
                Some(p) => {
                    if parse_stored(p).map(|x| signature(&x)) != Some(signature(s)) {
                        p.sdp = s.raw.clone();
                        changed = true;
                    }
                }
                None => {
                    r.streams.push(StoredPart {
                        part: *part,
                        sdp: s.raw.clone(),
                    });
                    r.streams.sort_by_key(|p| p.part);
                    changed = true;
                }
            }
            let ip = s.origin_ip.to_string();
            if r.origin_ip != ip {
                r.origin_ip = ip;
                changed = true;
            }
            let name = clean_text(&ea.send_name, 100);
            let host = clean_text(&ea.host, 64);
            if r.name != name || r.host != host {
                r.name = name;
                r.host = host;
                changed = true;
            }
        }
        if changed {
            // Recompute derived data from the stored parts.
            let (ch, labels, unused) = ea_derived(&r.streams);
            r.channels = ch;
            r.labels = labels;
            r.unused = unused;
            res.data = true;
        }
    }
    for p in local {
        present.insert(cfg.local_key(&p.send_id));
    }
    // last_seen: refreshed every 10 min while present, and when it goes
    // absent.
    for r in cfg.sources.iter_mut() {
        let now_present = present.contains(&r.key);
        let stale = r
            .last_seen_unix_ms
            .is_none_or(|t| now_ms.saturating_sub(t) >= LAST_SEEN_REFRESH_MS);
        if (now_present && stale) || (!now_present && was_present.contains(&r.key)) {
            r.last_seen_unix_ms = Some(now_ms);
            res.data = true;
        }
    }
    *was_present = present;
    res
}

/// Channel count, labels and unused positions from stored EtherAudio parts.
fn ea_derived(parts: &[StoredPart]) -> (u32, Vec<String>, Vec<u32>) {
    let mut ch = 0;
    let mut labels: Vec<String> = Vec::new();
    let mut unused = Vec::new();
    for p in parts {
        let Some(s) = parse_stored(p) else { continue };
        let (first, n) = ea_span(&s);
        ch = ch.max(first + n - 1);
        if labels.len() < (first + n - 1) as usize {
            labels.resize((first + n - 1) as usize, String::new());
        }
        if let Some(ea) = &s.ea {
            for (j, l) in ea.labels.iter().enumerate() {
                labels[(first - 1) as usize + j] = l.clone();
            }
            unused.extend(ea.unused.iter().map(|u| *u as u32 + first - 1));
        }
    }
    if labels.iter().all(String::is_empty) {
        labels.clear();
    }
    unused.sort_unstable();
    (ch, labels, unused)
}

/// Handles SAP deletions of EtherAudio parts (SPEC 7.4): the stored part
/// is removed unless a route uses one of its channels. A deletion of a
/// part that `remote` (the present streams) still holds is skipped: a
/// sender deletes the old text before every changed announcement, so that
/// is a change, not a removal. Returns whether anything changed. Removing
/// an unrouted stored part changes no route's meaning, so the caller
/// treats it as remembered data, not as a new `config_revision`.
pub fn apply_deletions(cfg: &mut Config, deleted: &[SdpStream], remote: &[Discovered]) -> bool {
    let mut changed = false;
    for s in deleted {
        let Some(ea) = &s.ea else { continue };
        let still_announced = remote.iter().any(|d| {
            !d.local
                && d.stream.ea.as_ref().is_some_and(|e| {
                    e.node_id == ea.node_id && e.send_id == ea.send_id && e.part == ea.part
                })
        });
        if still_announced {
            continue;
        }
        let key = ea_key(&ea.node_id, &ea.send_id);
        let (first, n) = ea_span(s);
        let routed = cfg
            .routes
            .iter()
            .any(|r| r.source == key && r.channel >= first && r.channel < first + n);
        if routed {
            continue;
        }
        if let Some(r) = cfg.sources.iter_mut().find(|r| r.key == key) {
            let before = r.streams.len();
            r.streams.retain(|p| p.part != ea.part as u32);
            if r.streams.len() != before && !r.streams.is_empty() {
                let (ch, labels, unused) = ea_derived(&r.streams);
                r.channels = ch;
                r.labels = labels;
                r.unused = unused;
                changed = true;
            } else if r.streams.is_empty() {
                // Keep the last part so the source stays describable.
                r.streams.push(StoredPart {
                    part: ea.part as u32,
                    sdp: s.raw.clone(),
                });
            }
        }
    }
    changed
}

/// Builds the catalog (SPEC 7.4 steps 1, 3, 4, 5, host grouping, order).
/// Call [`reconcile`] first so remembered data is current.
pub fn build(cfg: &Config, local: &[LocalPart], remote: &[Discovered]) -> Catalog {
    let mut sources: Vec<Source> = Vec::new();
    // 1. Local sends.
    for send in &cfg.sends {
        let parts: Vec<SourcePart> = local
            .iter()
            .filter(|p| p.send_id == send.id)
            .map(|p| SourcePart {
                part: p.part,
                first: crate::sends::part_first(send, p.part as usize),
                channels: p.sdp.channels as u32,
                sdp: p.sdp.clone(),
                present: send.enabled,
            })
            .collect();
        let sender_labels: Vec<String> = send
            .slots
            .iter()
            .map(|s| {
                s.and_then(|o| cfg.channel_names.output(o))
                    .unwrap_or("")
                    .to_owned()
            })
            .collect();
        sources.push(Source {
            key: cfg.local_key(&send.id),
            kind: SourceKind::Etheraudio,
            local: true,
            present: send.enabled,
            remembered: false,
            manual: false,
            name: send.name.clone(),
            label: None,
            host: cfg.device_name.clone(),
            host_key: "local".into(),
            node_id: Some(cfg.node_id.clone()),
            send_id: Some(send.id.clone()),
            origin_ip: local.first().map(|p| p.sdp.origin_ip),
            session: None,
            last_seen_unix_ms: None,
            channels: send.slots.len() as u32,
            sender_labels,
            user_labels: BTreeMap::new(),
            unused: send
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.is_none())
                .map(|(i, _)| i as u32 + 1)
                .collect(),
            warning: parts.iter().find_map(|p| local_unreachable(&p.sdp)),
            parts,
        });
    }
    let mut seen: HashSet<String> = sources.iter().map(|s| s.key.clone()).collect();
    // 3. Remote EtherAudio sends.
    for (key, g) in group_remote_ea(remote, &cfg.node_id) {
        let rem = cfg.source(&key);
        let mut parts: Vec<SourcePart> = Vec::new();
        let mut warning = None;
        let mut last_announce = 0u64;
        let mut origin = None;
        let mut name = String::new();
        let mut host = String::new();
        for (part, claims) in &g.parts {
            let d = pick_claim(claims, rem.map(|r| r.origin_ip.as_str()));
            if claims.len() > 1 {
                let mut ips: Vec<Ipv4Addr> = claims.iter().map(|c| c.stream.origin_ip).collect();
                ips.sort();
                ips.dedup();
                if ips.len() > 1 {
                    warning = Some(format!(
                        "Two Macs announce this source ({} and {}). One of them was probably \
                         copied from the other; run 'etheraudio node-id reset' on one of them.",
                        ips[0], ips[1]
                    ));
                }
            }
            let ea = d.stream.ea.as_ref().expect("ea");
            last_announce = last_announce.max(d.last_announce_unix_ms);
            origin = Some(d.stream.origin_ip);
            name = clean_text(&ea.send_name, 100);
            host = clean_text(&ea.host, 64);
            parts.push(SourcePart {
                part: *part,
                first: ea.first as u32,
                channels: d.stream.channels as u32,
                sdp: d.stream.clone(),
                present: true,
            });
        }
        if let Some(r) = rem {
            for p in &r.streams {
                if parts.iter().any(|x| x.part == p.part) {
                    continue;
                }
                if let Some(s) = parse_stored(p) {
                    let (first, n) = ea_span(&s);
                    parts.push(SourcePart {
                        part: p.part,
                        first,
                        channels: n,
                        sdp: s,
                        present: false,
                    });
                }
            }
        }
        parts.sort_by_key(|p| p.part);
        let channels = parts
            .iter()
            .map(|p| p.first + p.channels - 1)
            .max()
            .unwrap_or(0);
        let mut sender_labels: Vec<String> = rem.map(|r| r.labels.clone()).unwrap_or_default();
        sender_labels.resize(channels as usize, String::new());
        let mut unused: Vec<u32> = rem.map(|r| r.unused.clone()).unwrap_or_default();
        for p in parts.iter().filter(|p| p.present) {
            let ea = p.sdp.ea.as_ref().expect("ea");
            let range = p.first..p.first + p.channels;
            unused.retain(|u| !range.contains(u));
            unused.extend(ea.unused.iter().map(|u| *u as u32 + p.first - 1));
            for j in 0..p.channels {
                sender_labels[(p.first + j - 1) as usize] =
                    ea.labels.get(j as usize).cloned().unwrap_or_default();
            }
        }
        unused.sort_unstable();
        unused.dedup();
        seen.insert(key.clone());
        sources.push(Source {
            key: key.clone(),
            kind: SourceKind::Etheraudio,
            local: false,
            present: true,
            remembered: rem.is_some(),
            manual: rem.is_some_and(|r| r.manual),
            name,
            label: rem.and_then(|r| r.label.clone()),
            host,
            host_key: format!("ea-{}", g.node_id),
            node_id: Some(g.node_id.clone()),
            send_id: Some(g.send_id.clone()),
            origin_ip: origin,
            session: None,
            last_seen_unix_ms: Some(last_announce),
            channels,
            sender_labels,
            user_labels: rem.map(user_labels).unwrap_or_default(),
            unused,
            parts,
            warning,
        });
    }
    // 4. Remote AES67 streams.
    for (i, key, _) in match_aes67(cfg, remote) {
        let d = &remote[i];
        let rem = cfg.source(&key);
        seen.insert(key.clone());
        let ch = d.stream.channels as u32;
        let mut labels = d.stream.channel_labels.clone();
        labels.resize(ch as usize, String::new());
        let (u, s, _) = d.stream.session_identity();
        sources.push(Source {
            key,
            kind: SourceKind::Aes67,
            local: false,
            present: true,
            remembered: rem.is_some(),
            manual: rem.is_some_and(|r| r.manual),
            name: name_from_sdp(&d.stream.name),
            label: rem.and_then(|r| r.label.clone()),
            host: d.stream.origin_ip.to_string(),
            host_key: format!("ip-{}", d.stream.origin_ip),
            node_id: None,
            send_id: None,
            origin_ip: Some(d.stream.origin_ip),
            session: Some(format!("{u} {s}")),
            last_seen_unix_ms: Some(d.last_announce_unix_ms),
            channels: ch,
            sender_labels: labels,
            user_labels: rem.map(user_labels).unwrap_or_default(),
            unused: Vec::new(),
            parts: vec![SourcePart {
                part: 1,
                first: 1,
                channels: ch,
                sdp: d.stream.clone(),
                present: true,
            }],
            warning: None,
        });
    }
    // 5. Remembered sources that are absent.
    for r in cfg.sources.iter().filter(|r| !seen.contains(&r.key)) {
        let mut parts: Vec<SourcePart> = r
            .streams
            .iter()
            .filter_map(|p| {
                let s = parse_stored(p)?;
                let (first, n) = match r.kind {
                    SourceKind::Etheraudio => ea_span(&s),
                    SourceKind::Aes67 => (1, s.channels as u32),
                };
                Some(SourcePart {
                    part: p.part,
                    first,
                    channels: n,
                    sdp: s,
                    present: false,
                })
            })
            .collect();
        parts.sort_by_key(|p| p.part);
        let origin: Option<Ipv4Addr> = r.origin_ip.parse().ok();
        let host_key = match (r.kind, &r.node_id) {
            (SourceKind::Etheraudio, Some(n)) => format!("ea-{n}"),
            _ => format!("ip-{}", r.origin_ip),
        };
        // EtherAudio: labels and empty places from the stored parts (they
        // may have been added one by one); AES67: as remembered.
        let (channels, mut sender_labels, unused) = match r.kind {
            SourceKind::Etheraudio => {
                let (ch, labels, unused) = ea_derived(&r.streams);
                if ch > 0 {
                    (ch, labels, unused)
                } else {
                    (r.channels, r.labels.clone(), r.unused.clone())
                }
            }
            SourceKind::Aes67 => (r.channels, r.labels.clone(), r.unused.clone()),
        };
        sender_labels.resize(channels as usize, String::new());
        sources.push(Source {
            key: r.key.clone(),
            kind: r.kind,
            local: false,
            present: false,
            remembered: true,
            manual: r.manual,
            name: r.name.clone(),
            label: r.label.clone(),
            host: r.host.clone(),
            host_key,
            node_id: r.node_id.clone(),
            send_id: r.send_id.clone(),
            origin_ip: origin,
            session: r.session.clone(),
            last_seen_unix_ms: r.last_seen_unix_ms,
            channels,
            sender_labels,
            user_labels: user_labels(r),
            unused,
            parts,
            warning: None,
        });
    }
    group_and_order(cfg, sources)
}

/// Longest common prefix (in characters) of `names`.
fn common_prefix(names: &[&str]) -> String {
    let Some(first) = names.first() else {
        return String::new();
    };
    let mut n = first.chars().count();
    for s in &names[1..] {
        n = n.min(
            first
                .chars()
                .zip(s.chars())
                .take_while(|(a, b)| a == b)
                .count(),
        );
    }
    first.chars().take(n).collect()
}

/// The automatic host label of AES67 sources at one origin (SPEC 7.4).
pub fn aes67_host_label(names: &[&str], origin: &str) -> String {
    let p = common_prefix(names);
    let p = p.trim_end_matches([' ', ':', '-']);
    if p.chars().count() >= 3 {
        p.to_owned()
    } else {
        origin.to_owned()
    }
}

fn group_and_order(cfg: &Config, sources: Vec<Source>) -> Catalog {
    let mut by_host: BTreeMap<String, Vec<Source>> = BTreeMap::new();
    for s in sources {
        by_host.entry(s.host_key.clone()).or_default().push(s);
    }
    let mut hosts: Vec<(Host, Vec<Source>)> = Vec::new();
    for (key, mut list) in by_host {
        let local = key == "local";
        let auto_label = if local {
            format!("This Mac ({})", cfg.device_name)
        } else if key.starts_with("ea-") {
            list.iter()
                .find(|s| s.present && !s.host.is_empty())
                .or(list.iter().find(|s| !s.host.is_empty()))
                .map(|s| s.host.clone())
                .unwrap_or_else(|| key.trim_start_matches("ea-").to_owned())
        } else {
            let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
            aes67_host_label(&names, key.trim_start_matches("ip-"))
        };
        let custom = (!local)
            .then(|| cfg.host_labels.get(&key).cloned())
            .flatten();
        // A local source's warning (a send this Mac cannot hear) is about
        // that send only, not about the device.
        let warning = list
            .iter()
            .filter(|s| !s.local)
            .find_map(|s| s.warning.clone());
        list.sort_by(|a, b| {
            natsort::cmp(a.display_name(), b.display_name()).then_with(|| a.key.cmp(&b.key))
        });
        for s in list.iter_mut() {
            if s.kind == SourceKind::Aes67 && !s.local {
                s.host = custom.clone().unwrap_or_else(|| auto_label.clone());
            }
        }
        hosts.push((
            Host {
                key,
                label: custom.clone().unwrap_or_else(|| auto_label.clone()),
                auto_label,
                custom_label: custom.is_some(),
                local,
                warning,
                sources: Vec::new(),
            },
            list,
        ));
    }
    hosts.sort_by(|(a, _), (b, _)| {
        b.local
            .cmp(&a.local)
            .then_with(|| natsort::cmp(&a.label, &b.label))
            .then_with(|| a.key.cmp(&b.key))
    });
    let mut cat = Catalog::default();
    for (mut h, list) in hosts {
        for s in list {
            h.sources.push(cat.sources.len());
            cat.sources.push(s);
        }
        cat.hosts.push(h);
    }
    cat
}

/// A remembered entry for a present, unremembered source (routing or
/// labelling it remembers it, SPEC 7.4).
pub fn to_remembered(s: &Source, now_ms: u64) -> RememberedSource {
    RememberedSource {
        key: s.key.clone(),
        kind: s.kind,
        name: s.name.clone(),
        label: s.label.clone(),
        host: match s.kind {
            SourceKind::Etheraudio => s.host.clone(),
            SourceKind::Aes67 => s.origin_ip.map(|i| i.to_string()).unwrap_or_default(),
        },
        node_id: (s.kind == SourceKind::Etheraudio)
            .then(|| s.node_id.clone())
            .flatten(),
        send_id: (s.kind == SourceKind::Etheraudio)
            .then(|| s.send_id.clone())
            .flatten(),
        origin_ip: s.origin_ip.map(|i| i.to_string()).unwrap_or_default(),
        session: s.session.clone(),
        channels: s.channels,
        labels: if s.sender_labels.iter().all(String::is_empty) {
            Vec::new()
        } else {
            s.sender_labels.clone()
        },
        channel_labels: s
            .user_labels
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
        unused: s.unused.clone(),
        manual: s.manual,
        last_seen_unix_ms: Some(now_ms),
        streams: s
            .parts
            .iter()
            .map(|p| StoredPart {
                part: p.part,
                sdp: p.sdp.raw.clone(),
            })
            .collect(),
    }
}

/// Remembers the present source `key` if it is not remembered yet (and
/// not local). Returns whether it was added.
pub fn remember(cfg: &mut Config, cat: &Catalog, key: &str, now_ms: u64) -> bool {
    if cfg.source(key).is_some() {
        return false;
    }
    match cat.get(key) {
        Some(s) if !s.local && s.present => {
            cfg.sources.push(to_remembered(s, now_ms));
            true
        }
        _ => false,
    }
}

/// Prunes remembered sources (SPEC 7.4): not manual, no route or preset
/// refers to it, no label or channel labels, not present, last seen more
/// than 24 h ago. Returns the removed entries.
pub fn prune(cfg: &mut Config, present: &HashSet<String>, now_ms: u64) -> Vec<RememberedSource> {
    let used: HashSet<String> = cfg
        .routes
        .iter()
        .chain(cfg.presets.iter().flat_map(|p| &p.routes))
        .map(|r| r.source.clone())
        .collect();
    let mut removed = Vec::new();
    cfg.sources.retain(|r| {
        let old = r
            .last_seen_unix_ms
            .is_none_or(|t| now_ms.saturating_sub(t) > PRUNE_AFTER_MS);
        let prune = !r.manual
            && !used.contains(&r.key)
            && r.label.is_none()
            && r.channel_labels.is_empty()
            && !present.contains(&r.key)
            && old;
        if prune {
            removed.push(r.clone());
        }
        !prune
    });
    removed
}

/// Clock comparison of one source (SPEC 7.4): `same`, `different` or
/// `unknown`. `reference` is our grandmaster and domain while following
/// and locked or leading.
pub fn clock_of(s: &Source, reference: Option<([u8; 8], u8)>) -> &'static str {
    if s.local {
        return "same";
    }
    let (Some((gm, dom)), Some((sgm, sdom))) = (reference, s.refclk()) else {
        return "unknown";
    };
    if sgm == gm && sdom.is_none_or(|d| d == dom) {
        "same"
    } else {
        "different"
    }
}

/// A host's clock: `different` if any present source is, else `same` if
/// any is, else `unknown`.
pub fn host_clock<'a>(clocks: impl Iterator<Item = (&'a Source, &'static str)>) -> &'static str {
    let mut same = false;
    for (s, c) in clocks {
        if !s.present {
            continue;
        }
        match c {
            "different" => return "different",
            "same" => same = true,
            _ => {}
        }
    }
    if same {
        "same"
    } else {
        "unknown"
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::Preset;
    use ea_core::sdp::{session_id_for, EaMeta};

    /// A remote AES67 (Dante style) stream.
    pub fn dante(name: &str, origin: [u8; 4], sid: u64, dest: [u8; 4], ch: u16) -> Discovered {
        let mut s = SdpStream::aes67_tx(
            name,
            Ipv4Addr::from(origin),
            sid,
            1,
            Ipv4Addr::from(dest),
            5004,
            ch,
            [9; 8],
            0,
        );
        let labels: Vec<String> = (0..ch).map(|i| format!("{name} ch{}", i + 1)).collect();
        s.info = Some(format!("{ch} channels: {}", labels.join(", ")));
        s.raw = s.generate();
        s.raw = s.raw.replacen(
            "t=0 0\r\n",
            &format!("i={}\r\nt=0 0\r\n", s.info.clone().unwrap()),
            1,
        );
        let s = SdpStream::parse(&s.raw).unwrap();
        disc(s)
    }

    pub fn disc(s: SdpStream) -> Discovered {
        let (u, sess, ip) = s.session_identity();
        Discovered {
            id: crate::sap::discovered_id(&(u, sess, ip)),
            stream: s,
            msg_id_hash: 1,
            sap_origin: Ipv4Addr::new(0, 0, 0, 0),
            local: false,
            last_seen_host_ns: 0,
            last_announce_unix_ms: 1_000,
        }
    }

    /// A remote EtherAudio part.
    #[allow(clippy::too_many_arguments)]
    pub fn ea_part(
        node: &str,
        host: &str,
        send: &str,
        name: &str,
        part: u16,
        ch: u16,
        origin: [u8; 4],
        dest: [u8; 4],
    ) -> Discovered {
        let first = (part - 1) * 8 + 1;
        let mut s = SdpStream::aes67_tx(
            &format!("{name} {first}-{}", first + 7),
            Ipv4Addr::from(origin),
            session_id_for(&format!("{send}.{part}")),
            1,
            Ipv4Addr::from(dest),
            5004,
            ch,
            [9; 8],
            0,
        );
        s.ea = Some(EaMeta {
            node_id: node.into(),
            host: host.into(),
            send_id: send.into(),
            part,
            first,
            send_name: name.into(),
            labels: (0..ch).map(|i| format!("L{}", first + i)).collect(),
            unused: vec![],
        });
        s.raw = s.generate();
        disc(SdpStream::parse(&s.raw).unwrap())
    }

    pub fn base_cfg() -> Config {
        let mut c = Config::initial("foh");
        c.node_id = "3f9c2a1b7d4e6f80".into();
        c.assign_auto_dests(Ipv4Addr::new(10, 0, 0, 20)).unwrap();
        c
    }

    /// [`base_cfg`] without sends (no local sources).
    pub fn bare_cfg() -> Config {
        let mut c = base_cfg();
        c.sends.clear();
        c
    }

    pub fn local_parts(c: &Config) -> Vec<LocalPart> {
        let ip = Ipv4Addr::new(10, 0, 0, 20);
        let dests = c.resolved_dests(ip);
        c.sends
            .iter()
            .flat_map(|s| (1..=s.streams.len()).map(move |k| (s, k)))
            .map(|(s, k)| LocalPart {
                send_id: s.id.clone(),
                part: k as u32,
                sdp: crate::sends::part_sdp(c, s, k, ip, dests[&s.streams[k - 1].id], [1; 8]),
            })
            .collect()
    }

    const NODE: &str = "9b0e4d2c1a7f3e65";

    #[test]
    fn keys() {
        let k = aes67_key("-", "123", Ipv4Addr::new(1, 2, 3, 4));
        assert!(k.starts_with("aes67-") && k.len() == 22);
        assert_eq!(k, aes67_key("-", "123", Ipv4Addr::new(1, 2, 3, 4)));
        assert_ne!(k, aes67_key("-", "123", Ipv4Addr::new(1, 2, 3, 5)));
        assert_eq!(ea_key("ab", "send-1"), "ea-ab-send-1");
    }

    #[test]
    fn aggregation_and_order() {
        let mut c = base_cfg();
        c.channel_names.outputs.insert("2".into(), "Snare".into());
        let remote = vec![
            ea_part(
                NODE,
                "stage-mac",
                "send-1",
                "Band",
                1,
                8,
                [10, 0, 0, 31],
                [239, 69, 31, 1],
            ),
            ea_part(
                NODE,
                "stage-mac",
                "send-1",
                "Band",
                2,
                8,
                [10, 0, 0, 31],
                [239, 69, 31, 2],
            ),
            dante("CL5 : 10", [10, 0, 0, 40], 10, [239, 1, 1, 10], 8),
            dante("CL5 : 2", [10, 0, 0, 40], 2, [239, 1, 1, 2], 8),
            dante("CL5 : 1", [10, 0, 0, 40], 1, [239, 1, 1, 1], 2),
        ];
        let cat = build(&c, &local_parts(&c), &remote);
        let hosts: Vec<_> = cat.hosts.iter().map(|h| h.label.as_str()).collect();
        assert_eq!(hosts, ["This Mac (foh)", "CL5", "stage-mac"]);
        let names: Vec<_> = cat.sources.iter().map(|s| s.display_name()).collect();
        assert_eq!(names, ["foh", "CL5 : 1", "CL5 : 2", "CL5 : 10", "Band"]);
        let local = &cat.sources[0];
        assert!(local.local && local.present);
        assert_eq!(local.channel_label(2), ("Snare", Some("sender")));
        let band = cat.get(&ea_key(NODE, "send-1")).unwrap();
        assert_eq!(band.channels, 16, "count from parts, no total in the SDP");
        assert_eq!(band.channel_label(10).0, "L10");
        assert_eq!(band.part_for(10).map(|(p, j)| (p.part, j)), Some((2, 2)));
        let cl1 = &cat.sources[1];
        assert_eq!(cl1.channels, 2);
        assert_eq!(
            cl1.channel_label(2),
            ("CL5 : 1 ch2", Some("sender")),
            "Dante i= labels"
        );
        assert!(!cl1.remembered);
        // Host labels and user channel labels.
        let mut c2 = c.clone();
        c2.host_labels
            .insert("ip-10.0.0.40".into(), "Yamaha CL5 (FOH)".into());
        let mut r = to_remembered(cl1, 5);
        r.channel_labels.insert("2".into(), "Pastor".into());
        c2.sources.push(r);
        let cat2 = build(&c2, &local_parts(&c2), &remote);
        assert_eq!(cat2.hosts[1].label, "stage-mac");
        assert_eq!(cat2.hosts[2].label, "Yamaha CL5 (FOH)");
        let cl1b = cat2.get(&cl1.key).unwrap();
        assert_eq!(cl1b.channel_label(2), ("Pastor", Some("user")));
        assert!(cl1b.remembered);
        // device_name is the local host label.
        c2.device_name = "Booth".into();
        assert_eq!(build(&c2, &[], &[]).hosts[0].label, "This Mac (Booth)");
    }

    #[test]
    fn absent_sources_keep_their_place() {
        let mut c = bare_cfg();
        let a = dante("Pulpit", [10, 0, 0, 40], 1, [239, 1, 1, 1], 2);
        let b = dante("Choir", [10, 0, 0, 40], 2, [239, 1, 1, 2], 2);
        let cat = build(&c, &[], &[a.clone(), b.clone()]);
        for s in &cat.sources {
            c.sources.push(to_remembered(s, 1));
        }
        let order = |cat: &Catalog| {
            cat.sources
                .iter()
                .map(|s| s.key.clone())
                .collect::<Vec<_>>()
        };
        let before = order(&build(&c, &[], &[a.clone(), b.clone()]));
        let absent = build(&c, &[], std::slice::from_ref(&b));
        assert_eq!(order(&absent), before);
        assert!(!absent.get(&cat.sources[1].key).unwrap().present);
    }

    #[test]
    fn matching_and_moves() {
        let mut c = bare_cfg();
        let a = dante("Pulpit", [10, 0, 0, 40], 1, [239, 1, 1, 1], 2);
        let cat = build(&c, &[], std::slice::from_ref(&a));
        c.sources.push(to_remembered(&cat.sources[0], 1));
        let key = cat.sources[0].key.clone();
        // Same identity.
        assert_eq!(build(&c, &[], std::slice::from_ref(&a)).sources[0].key, key);
        // New address (DHCP): unique name and channel count re-match.
        let moved = dante("Pulpit", [10, 0, 0, 41], 1, [239, 1, 1, 1], 2);
        let mut present = HashSet::new();
        let r = reconcile(&mut c, &[], std::slice::from_ref(&moved), 10, &mut present);
        assert!(
            r.logs.iter().any(|l| l.contains("moved to 10.0.0.41")),
            "{r:?}"
        );
        assert!(!r.revision);
        assert_eq!(c.sources[0].origin_ip, "10.0.0.41");
        assert_eq!(
            build(&c, &[], std::slice::from_ref(&moved)).sources[0].key,
            key
        );
        // Ambiguous names do not match.
        let mut c2 = bare_cfg();
        let x = dante("Mic", [10, 0, 0, 50], 1, [239, 1, 1, 5], 2);
        let y = dante("Mic", [10, 0, 0, 51], 1, [239, 1, 1, 6], 2);
        let cat = build(&c2, &[], &[x.clone(), y.clone()]);
        for s in &cat.sources {
            c2.sources.push(to_remembered(s, 1));
        }
        let z = dante("Mic", [10, 0, 0, 52], 1, [239, 1, 1, 7], 2);
        let cat = build(&c2, &[], std::slice::from_ref(&z));
        let zs = cat.sources.iter().find(|s| s.present).unwrap();
        assert!(!zs.remembered, "ambiguous: new source");
        // Collision suffix: a remembered source holds the computed key.
        let mut c3 = bare_cfg();
        let p = dante("Pulpit", [10, 0, 0, 40], 1, [239, 1, 1, 1], 2);
        let mut r = to_remembered(&build(&c3, &[], std::slice::from_ref(&p)).sources[0], 1);
        r.session = Some("other 1".into());
        r.name = "Other".into();
        let k = r.key.clone();
        c3.sources.push(r);
        let cat = build(&c3, &[], std::slice::from_ref(&p));
        let ps = cat.sources.iter().find(|s| s.present).unwrap();
        assert_eq!(ps.key, format!("{k}-2"));
    }

    #[test]
    fn rekey_upgraded_sender() {
        // A 0.0.1 sender's stream remembered as aes67 (part 2 of its send
        // after the upgrade, first 9), routes and presets to it.
        let mut c = bare_cfg();
        let up = ea_part(
            NODE,
            "stage-mac",
            "tx-2",
            "Band",
            2,
            8,
            [10, 0, 0, 31],
            [239, 69, 31, 2],
        );
        let mut old = up.stream.clone();
        old.ea = None;
        old.raw = old.generate();
        let old = disc(SdpStream::parse(&old.raw).unwrap());
        let cat = build(&c, &[], std::slice::from_ref(&old));
        let mut r = to_remembered(&cat.sources[0], 1);
        r.label = Some("Band (old)".into());
        r.channel_labels.insert("2".into(), "Snare".into());
        let akey = r.key.clone();
        c.sources.push(r);
        c.routes.push(Route {
            input: 1,
            source: akey.clone(),
            channel: 2,
        });
        c.presets.push(Preset {
            name: "Sunday".into(),
            saved_unix_ms: 1,
            routes: vec![Route {
                input: 3,
                source: akey.clone(),
                channel: 1,
            }],
        });
        let mut present = HashSet::new();
        let res = reconcile(&mut c, &[], std::slice::from_ref(&up), 5, &mut present);
        assert!(res.revision);
        assert_eq!(res.logs.len(), 1, "{res:?}");
        assert!(res.logs[0].contains("upgraded to EtherAudio; 1 routes kept"));
        let k = ea_key(NODE, "tx-2");
        assert_eq!(
            c.routes[0],
            Route {
                input: 1,
                source: k.clone(),
                channel: 10
            }
        );
        assert_eq!(c.presets[0].routes[0].channel, 9);
        let e = c.source(&k).unwrap();
        assert_eq!(e.label.as_deref(), Some("Band (old)"));
        assert_eq!(
            e.channel_labels.get("10").map(String::as_str),
            Some("Snare")
        );
        assert!(c.source(&akey).is_none());
        c.validate().unwrap();
        // The same for a local part: routes follow our own send.
        let mut c = base_cfg();
        let lp = local_parts(&c);
        let mut old = lp[0].sdp.clone();
        old.ea = None;
        old.raw = old.generate();
        let old = disc(SdpStream::parse(&old.raw).unwrap());
        let cat = build(&c, &[], std::slice::from_ref(&old));
        let r = to_remembered(cat.sources.iter().find(|s| !s.local).unwrap(), 1);
        let akey = r.key.clone();
        c.sources.push(r);
        c.routes.push(Route {
            input: 9,
            source: akey,
            channel: 3,
        });
        let res = reconcile(&mut c, &lp, &[], 5, &mut HashSet::new());
        assert!(res.revision);
        assert_eq!(c.routes[0].source, c.local_key("send-1"));
        assert!(c.sources.is_empty());
    }

    #[test]
    fn node_conflict_warning() {
        let mut c = bare_cfg();
        let a = ea_part(
            NODE,
            "stage-mac",
            "send-1",
            "Band",
            1,
            8,
            [10, 0, 0, 31],
            [239, 69, 31, 1],
        );
        let b = ea_part(
            NODE,
            "stage-mac",
            "send-1",
            "Band",
            1,
            8,
            [10, 0, 0, 32],
            [239, 69, 32, 1],
        );
        let cat = build(&c, &[], &[a.clone(), b.clone()]);
        let s = &cat.sources[0];
        assert_eq!(
            s.origin_ip,
            Some(Ipv4Addr::new(10, 0, 0, 31)),
            "lowest address"
        );
        assert!(s
            .warning
            .as_deref()
            .unwrap()
            .contains("10.0.0.31 and 10.0.0.32"));
        assert!(cat.hosts[0].warning.is_some());
        let mut r = to_remembered(s, 1);
        r.origin_ip = "10.0.0.32".into();
        c.sources.push(r);
        let cat = build(&c, &[], &[a, b]);
        assert_eq!(
            cat.sources[0].origin_ip,
            Some(Ipv4Addr::new(10, 0, 0, 32)),
            "remembered"
        );
    }

    #[test]
    fn pruning_rules() {
        let mut c = bare_cfg();
        let a = dante("Pulpit", [10, 0, 0, 40], 1, [239, 1, 1, 1], 2);
        let r = to_remembered(&build(&c, &[], std::slice::from_ref(&a)).sources[0], 0);
        c.sources.push(r.clone());
        c.routes.push(Route {
            input: 1,
            source: r.key.clone(),
            channel: 1,
        });
        let none = HashSet::new();
        assert!(
            prune(&mut c, &none, PRUNE_AFTER_MS * 2).is_empty(),
            "routed"
        );
        c.routes.clear();
        assert!(
            prune(&mut c, &none, PRUNE_AFTER_MS / 2).is_empty(),
            "seen recently"
        );
        let present: HashSet<String> = [r.key.clone()].into();
        assert!(
            prune(&mut c, &present, PRUNE_AFTER_MS * 2).is_empty(),
            "present"
        );
        c.sources[0].label = Some("x".into());
        assert!(
            prune(&mut c, &none, PRUNE_AFTER_MS * 2).is_empty(),
            "labelled"
        );
        c.sources[0].label = None;
        c.sources[0].manual = true;
        assert!(
            prune(&mut c, &none, PRUNE_AFTER_MS * 2).is_empty(),
            "manual"
        );
        c.sources[0].manual = false;
        c.presets.push(Preset {
            name: "p".into(),
            saved_unix_ms: 0,
            routes: vec![Route {
                input: 1,
                source: r.key.clone(),
                channel: 1,
            }],
        });
        assert!(
            prune(&mut c, &none, PRUNE_AFTER_MS * 2).is_empty(),
            "preset"
        );
        c.presets.clear();
        assert_eq!(prune(&mut c, &none, PRUNE_AFTER_MS * 2).len(), 1);
    }

    #[test]
    fn clock_comparison() {
        let c = base_cfg();
        let a = dante("Pulpit", [10, 0, 0, 40], 1, [239, 1, 1, 1], 2);
        let cat = build(&c, &local_parts(&c), std::slice::from_ref(&a));
        let s = cat.sources.iter().find(|s| !s.local).unwrap();
        assert_eq!(clock_of(s, Some(([9; 8], 0))), "same");
        assert_eq!(clock_of(s, Some(([8; 8], 0))), "different");
        assert_eq!(clock_of(s, Some(([9; 8], 1))), "different", "other domain");
        assert_eq!(clock_of(s, None), "unknown", "no reference");
        let mut no_ref = s.clone();
        no_ref.parts[0].sdp.ts_refclk_gm = None;
        assert_eq!(clock_of(&no_ref, Some(([9; 8], 0))), "unknown");
        assert_eq!(clock_of(&cat.sources[0], None), "same", "local");
        let pairs = [(s, "same"), (&no_ref, "unknown")];
        assert_eq!(host_clock(pairs.iter().map(|(s, c)| (*s, *c))), "same");
        let pairs = [(s, "same"), (s, "different")];
        assert_eq!(host_clock(pairs.iter().map(|(s, c)| (*s, *c))), "different");
        assert_eq!(host_clock(std::iter::empty()), "unknown");
    }

    #[test]
    fn deletion_of_unrouted_part_removes_it() {
        let mut c = bare_cfg();
        let p1 = ea_part(
            NODE,
            "m",
            "s",
            "Band",
            1,
            8,
            [10, 0, 0, 31],
            [239, 69, 31, 1],
        );
        let p2 = ea_part(
            NODE,
            "m",
            "s",
            "Band",
            2,
            4,
            [10, 0, 0, 31],
            [239, 69, 31, 2],
        );
        let cat = build(&c, &[], &[p1.clone(), p2.clone()]);
        c.sources.push(to_remembered(&cat.sources[0], 1));
        assert_eq!(c.sources[0].channels, 12);
        c.routes.push(Route {
            input: 1,
            source: cat.sources[0].key.clone(),
            channel: 1,
        });
        assert!(
            !apply_deletions(&mut c, std::slice::from_ref(&p1.stream), &[]),
            "routed"
        );
        assert!(apply_deletions(
            &mut c,
            std::slice::from_ref(&p2.stream),
            &[]
        ));
        assert_eq!(c.sources[0].channels, 8);
    }

    /// R3: a sender deletes the old SDP before every changed announcement.
    /// The deletion and the new announcement land in the same refresh; the
    /// stored part must stay and nothing a route means changed.
    #[test]
    fn changed_reannouncement_keeps_stored_part() {
        use crate::sap::{Announcer, Discovery, LocalAnnouncement};
        let origin = Ipv4Addr::new(10, 0, 0, 31);
        let p1 = ea_part(
            NODE,
            "m",
            "s",
            "Band",
            1,
            8,
            [10, 0, 0, 31],
            [239, 69, 31, 1],
        )
        .stream;
        let p2 = ea_part(
            NODE,
            "m",
            "s",
            "Band",
            2,
            8,
            [10, 0, 0, 31],
            [239, 69, 31, 2],
        )
        .stream;
        let sender = Discovery::default();
        let mut ann = Announcer::new(origin);
        let la = |id: &str, s: &SdpStream| LocalAnnouncement {
            stream_id: id.into(),
            sdp: s.clone(),
        };
        let rx = Discovery::default();
        let ns = 1_000_000_000u64;
        for pkt in ann.poll(&[la("s.1", &p1), la("s.2", &p2)], ns, &sender) {
            assert!(rx.handle_datagram(&pkt.bytes, ns));
        }
        let mut c = bare_cfg();
        let cat = build(&c, &[], &rx.list());
        let mut r = to_remembered(&cat.sources[0], 1);
        r.label = Some("Band".into());
        c.sources.push(r);
        let mut wp = HashSet::new();
        reconcile(&mut c, &[], &rx.list(), 2, &mut wp);
        let _ = rx.take_deleted();
        let parts = |c: &Config| {
            c.sources[0]
                .streams
                .iter()
                .map(|p| p.part)
                .collect::<Vec<_>>()
        };
        assert_eq!(parts(&c), [1, 2]);
        // The sender renames a label in part 2.
        let mut p2b = p2.clone();
        p2b.session_version = 2;
        p2b.ea.as_mut().unwrap().labels[3] = "Renamed".into();
        p2b.raw = p2b.generate();
        let out = ann.poll(&[la("s.1", &p1), la("s.2", &p2b)], 2 * ns, &sender);
        assert!(
            out.iter().any(|o| o.deletion),
            "the sender deletes the old text"
        );
        for pkt in out {
            assert!(rx.handle_datagram(&pkt.bytes, 2 * ns));
        }
        // The engine's refresh order: reconcile, then deletions.
        let remote = rx.list();
        let deleted = rx.take_deleted();
        assert!(!deleted.is_empty());
        let res = reconcile(&mut c, &[], &remote, 3, &mut wp);
        assert!(!res.revision);
        assert!(!apply_deletions(&mut c, &deleted, &remote));
        assert_eq!(parts(&c), [1, 2]);
        assert_eq!(c.sources[0].channels, 16);
        assert_eq!(c.sources[0].labels[11], "Renamed");
        // A real removal (the part is gone from discovery) still removes it.
        let only_p1: Vec<Discovered> = remote
            .iter()
            .filter(|d| d.stream.ea.as_ref().unwrap().part == 1)
            .cloned()
            .collect();
        assert!(apply_deletions(&mut c, &deleted, &only_p1));
        assert_eq!(parts(&c), [1]);
    }

    #[test]
    fn host_label_prefix() {
        assert_eq!(aes67_host_label(&["CL5 : 1", "CL5 : 2"], "1.2.3.4"), "CL5");
        assert_eq!(aes67_host_label(&["Ab", "Ac"], "1.2.3.4"), "1.2.3.4");
        assert_eq!(aes67_host_label(&["Pulpit"], "1.2.3.4"), "Pulpit");
    }
}
