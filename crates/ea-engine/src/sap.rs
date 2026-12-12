// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! SAP announcements and stream discovery (SPEC 5).
//!
//! - [`Discovery`] is the table of discovered streams, keyed by the SDP
//!   session identity: `o=` username, session id and origin address (so a
//!   changed stream, whose SAP message id hash changes with its session
//!   version, replaces its old entry), with deletion by identity for the
//!   same or a newer version (by SAP origin and nonzero msg id hash only
//!   when the deletion names no session), and expiry after
//!   120 s. The table is capped ([`MAX_DISCOVERED`] entries, SDPs up to
//!   [`MAX_SDP_LEN`] bytes) so a flood from the LAN cannot exhaust memory.
//! - [`Announcer`] tracks what we announced and decides what to send.
//! - [`run`] is the SAP thread: it listens on 239.255.255.255:9875 and
//!   announces our transmit streams every 30 s, immediately on creation or
//!   change, and sends deletions on removal and shutdown.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use ea_core::sap::{self, SAP_EXPIRY_S, SAP_GROUP, SAP_INTERVAL_S, SAP_PORT, SAP_TTL};
use ea_core::sdp::{self, SdpStream};
use serde::Serialize;
use socket2::{SockAddr, Socket};

use crate::net;

const NS: u64 = 1_000_000_000;
/// Most remote streams kept in the discovery table; further new sessions
/// are dropped (and counted) until entries expire.
pub const MAX_DISCOVERED: usize = 512;
/// Largest SDP accepted from the network (bytes).
pub const MAX_SDP_LEN: usize = 4096;
/// At most this many datagrams are read per loop iteration, so a flood
/// cannot starve our own announcements, expiry or shutdown.
pub const MAX_DATAGRAMS_PER_POLL: usize = 64;

/// SDP session identity: `o=` username, session id text, origin address.
pub type SessionKey = (String, String, Ipv4Addr);

/// One discovered stream, as served by `/api/v1/discovered`.
#[derive(Clone, Debug, PartialEq)]
pub struct Discovered {
    pub id: String,
    pub stream: SdpStream,
    pub msg_id_hash: u16,
    pub sap_origin: Ipv4Addr,
    pub local: bool,
    pub last_seen_host_ns: u64,
    /// Wall clock of the last announcement (ms since the Unix epoch).
    pub last_announce_unix_ms: u64,
}

/// JSON shape of a discovered stream (SPEC 7).
#[derive(Clone, Debug, Serialize)]
pub struct DiscoveredJson {
    pub id: String,
    pub name: String,
    pub origin_ip: String,
    pub dest: String,
    pub port: u16,
    pub channels: u16,
    pub encoding: String,
    pub sample_rate: u32,
    pub ptime_ms: f64,
    pub local: bool,
    pub last_seen_s: f64,
    pub sdp: String,
    /// EtherAudio metadata (SPEC 5.1) or null.
    pub ea: serde_json::Value,
    /// The source key this stream belongs to (filled in by the engine).
    pub source_key: Option<String>,
    /// `a=ts-refclk` grandmaster, formatted, or null.
    pub refclk_gm: Option<String>,
    /// Dante-style `i=` channel labels.
    pub channel_labels: Vec<String>,
}

/// EtherAudio metadata as JSON.
pub fn ea_json(ea: &Option<sdp::EaMeta>) -> serde_json::Value {
    match ea {
        None => serde_json::Value::Null,
        Some(e) => serde_json::json!({
            "node_id": e.node_id,
            "host": crate::config::clean_text(&e.host, 64),
            "send_id": e.send_id,
            "part": e.part,
            "first": e.first,
            "send_name": crate::config::clean_text(&e.send_name, 100),
            "labels": e.labels.iter().map(|l| crate::config::clean_text(l, 32)).collect::<Vec<_>>(),
            "unused": e.unused,
        }),
    }
}

impl Discovered {
    pub fn to_json(&self, now_host_ns: u64) -> DiscoveredJson {
        let s = &self.stream;
        DiscoveredJson {
            id: self.id.clone(),
            // From the network: no control characters (terminal escapes)
            // reach API clients, the same cleaning RX names get.
            name: crate::config::name_from_sdp(&s.name),
            origin_ip: s.origin_ip.to_string(),
            dest: s.dest_ip.to_string(),
            port: s.port,
            channels: s.channels,
            encoding: s.encoding.as_str().to_string(),
            sample_rate: s.sample_rate,
            ptime_ms: s.ptime_ms,
            local: self.local,
            last_seen_s: (now_host_ns.saturating_sub(self.last_seen_host_ns) / 100_000_000) as f64
                / 10.0,
            sdp: s.raw.clone(),
            ea: ea_json(&s.ea),
            source_key: None,
            refclk_gm: s.ts_refclk_gm.as_ref().map(sdp::format_gm_identity),
            channel_labels: s.channel_labels.clone(),
        }
    }
}

/// Discovery id for a session (URL-safe, unique per [`SessionKey`]):
/// `{origin_ip}-{session_id}` for the usual `o=- <digits>` origin, else
/// `{origin_ip}-h{hash}` with a 64-bit hash of username and session id.
pub fn discovered_id(key: &SessionKey) -> String {
    let (user, session, origin) = key;
    let plain = user == "-"
        && !session.is_empty()
        && session.len() <= 20
        && session.bytes().all(|b| b.is_ascii_digit());
    if plain {
        return format!("{origin}-{session}");
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in user.bytes().chain([0u8]).chain(session.bytes()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{origin}-h{h:016x}")
}

/// The discovered-streams table.
#[derive(Default)]
pub struct Discovery {
    inner: Mutex<DiscoveryInner>,
}

#[derive(Default)]
struct DiscoveryInner {
    entries: BTreeMap<String, Discovered>,
    /// Session identities of our own transmit streams.
    local_keys: HashSet<SessionKey>,
    /// New remote sessions dropped because the table was full.
    dropped: u64,
    /// The table changed since [`Discovery::take_dirty`] (SPEC 5.2).
    dirty: bool,
    /// Our node id, to detect copies of this Mac (SPEC 5.2).
    own_node_id: String,
    /// Last announcement carrying our node id from another address.
    conflict: Option<NodeConflict>,
    /// When the conflict was last logged (host ns).
    conflict_logged_ns: Option<u64>,
    /// Remote EtherAudio streams removed by SAP deletions, for the
    /// remembered sources (SPEC 7.4).
    deleted: Vec<SdpStream>,
}

/// Another Mac announcing our node id (a cloned disk, SPEC 5.2).
#[derive(Clone, Debug, PartialEq)]
pub struct NodeConflict {
    pub other_ip: Ipv4Addr,
    pub other_name: String,
    pub last_host_ns: u64,
}

/// A node id conflict is reported this long after the last announcement.
pub const NODE_CONFLICT_HOLD_NS: u64 = 120 * NS;
/// A node id conflict is logged at most this often.
const NODE_CONFLICT_LOG_NS: u64 = 3600 * NS;
/// Most remembered deletions between two routing refreshes.
const MAX_DELETED: usize = 256;

impl Discovery {
    fn lock(&self) -> std::sync::MutexGuard<'_, DiscoveryInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Handles one received SAP datagram. Returns false if it was not a
    /// usable SDP announcement or deletion (or was dropped).
    pub fn handle_datagram(&self, data: &[u8], now_host_ns: u64) -> bool {
        let Ok(pkt) = sap::decode(data) else {
            return false;
        };
        let Ok(text) = pkt.sdp() else { return false };
        if text.len() > MAX_SDP_LEN {
            return false;
        }
        let mut inner = self.lock();
        if pkt.deletion {
            // A deletion whose payload names the session (its o= line, alone
            // or in a full SDP) removes only that session, and only if its
            // version is not older than the entry's (deleting version N
            // after announcing N+1 must not remove N+1). The 16-bit msg id
            // hash is not unique (RFC 2974; some senders reuse one value,
            // or 0, for all their sessions), so (SAP origin, msg id hash)
            // is used only when the payload has no usable o= line, and
            // never for hash 0. Our own entries are managed by the
            // Announcer only.
            let named = sdp::origin_identity(text);
            let before = inner.entries.len();
            let mut removed_ea = Vec::new();
            inner.entries.retain(|_, e| {
                if e.local {
                    return true;
                }
                let deleted = match &named {
                    Some((key, version)) => {
                        *key == e.stream.session_identity() && *version >= e.stream.session_version
                    }
                    None => {
                        pkt.msg_id_hash != 0
                            && e.sap_origin == pkt.origin
                            && e.msg_id_hash == pkt.msg_id_hash
                    }
                };
                if deleted && e.stream.ea.is_some() {
                    removed_ea.push(e.stream.clone());
                }
                !deleted
            });
            if inner.entries.len() != before {
                inner.dirty = true;
            }
            for s in removed_ea {
                if inner.deleted.len() < MAX_DELETED {
                    inner.deleted.push(s);
                }
            }
            return true;
        }
        let Ok(mut stream) = SdpStream::parse(text) else {
            return false;
        };
        if stream.raw.is_empty() {
            stream.raw = text.to_string();
        }
        let key = stream.session_identity();
        if inner.local_keys.contains(&key) {
            // Our own announcement looped back (or another sender claiming
            // our identity): the Announcer already keeps that entry.
            return true;
        }
        if let Some(ea) = &stream.ea {
            if !inner.own_node_id.is_empty() && ea.node_id == inner.own_node_id {
                let other_name = crate::config::clean_text(&ea.host, 64);
                let log_due = inner
                    .conflict_logged_ns
                    .is_none_or(|t| now_host_ns.saturating_sub(t) >= NODE_CONFLICT_LOG_NS);
                if log_due {
                    log::warn!(
                        "another Mac ({other_name}, {}) announces this Mac's EtherAudio identity \
                         {}; it was probably copied from this one. Run 'etheraudio node-id reset' \
                         on one of them.",
                        stream.origin_ip,
                        ea.node_id
                    );
                    inner.conflict_logged_ns = Some(now_host_ns);
                }
                inner.conflict = Some(NodeConflict {
                    other_ip: stream.origin_ip,
                    other_name,
                    last_host_ns: now_host_ns,
                });
            }
        }
        let id = discovered_id(&key);
        match inner.entries.get(&id) {
            None => {
                let remote = inner.entries.values().filter(|e| !e.local).count();
                if remote >= MAX_DISCOVERED {
                    inner.dropped += 1;
                    return false;
                }
                inner.dirty = true;
            }
            Some(old) => {
                if old.stream.raw != stream.raw {
                    inner.dirty = true;
                }
            }
        }
        inner.entries.insert(
            id.clone(),
            Discovered {
                id,
                stream,
                msg_id_hash: pkt.msg_id_hash,
                sap_origin: pkt.origin,
                local: false,
                last_seen_host_ns: now_host_ns,
                last_announce_unix_ms: crate::config::unix_ms(),
            },
        );
        true
    }

    /// True (once) if the table changed since the last call.
    pub fn take_dirty(&self) -> bool {
        std::mem::take(&mut self.lock().dirty)
    }

    /// Sets our node id (conflict detection).
    pub fn set_own_node_id(&self, id: &str) {
        let mut inner = self.lock();
        if inner.own_node_id != id {
            inner.own_node_id = id.to_owned();
            inner.conflict = None;
        }
    }

    /// The current node id conflict, if one was seen in the last 120 s.
    pub fn node_conflict(&self, now_host_ns: u64) -> Option<NodeConflict> {
        let inner = self.lock();
        inner
            .conflict
            .clone()
            .filter(|c| now_host_ns.saturating_sub(c.last_host_ns) <= NODE_CONFLICT_HOLD_NS)
    }

    /// Remote EtherAudio streams removed by SAP deletions since the last
    /// call.
    pub fn take_deleted(&self) -> Vec<SdpStream> {
        std::mem::take(&mut self.lock().deleted)
    }

    /// New remote sessions dropped so far because the table was full.
    pub fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    /// Records one of our own announcements directly (so local streams are
    /// listed even if multicast loopback does not deliver them).
    pub fn insert_local(
        &self,
        sap_origin: Ipv4Addr,
        stream: SdpStream,
        msg_id_hash: u16,
        now_host_ns: u64,
    ) {
        let mut inner = self.lock();
        let key = stream.session_identity();
        let id = discovered_id(&key);
        inner.local_keys.insert(key);
        inner.entries.insert(
            id.clone(),
            Discovered {
                id,
                stream,
                msg_id_hash,
                sap_origin,
                local: true,
                last_seen_host_ns: now_host_ns,
                last_announce_unix_ms: crate::config::unix_ms(),
            },
        );
    }

    /// Removes one of our own streams (after its deletion was sent).
    pub fn remove_local(&self, key: &SessionKey) {
        let mut inner = self.lock();
        inner.local_keys.remove(key);
        inner.entries.remove(&discovered_id(key));
    }

    /// One entry by id.
    #[cfg(test)]
    pub fn get(&self, id: &str) -> Option<Discovered> {
        self.lock().entries.get(id).cloned()
    }

    /// Drops entries not refreshed for 120 s.
    pub fn expire(&self, now_host_ns: u64) {
        let mut inner = self.lock();
        let before = inner.entries.len();
        inner
            .entries
            .retain(|_, e| now_host_ns.saturating_sub(e.last_seen_host_ns) <= SAP_EXPIRY_S * NS);
        if inner.entries.len() != before {
            inner.dirty = true;
        }
    }

    /// A snapshot of all entries.
    pub fn list(&self) -> Vec<Discovered> {
        self.lock().entries.values().cloned().collect()
    }
}

/// One of our transmit streams to announce.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalAnnouncement {
    pub stream_id: String,
    pub sdp: SdpStream,
}

#[derive(Clone, Debug)]
struct Announced {
    sdp: SdpStream,
    text: String,
    hash: u16,
    next_due_ns: u64,
}

/// A SAP packet to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SapSend {
    pub deletion: bool,
    pub bytes: Vec<u8>,
}

/// Decides SAP announcements and deletions (pure logic).
pub struct Announcer {
    origin: Ipv4Addr,
    announced: HashMap<String, Announced>,
}

impl Announcer {
    pub fn new(origin: Ipv4Addr) -> Announcer {
        Announcer {
            origin,
            announced: HashMap::new(),
        }
    }

    /// Compares the wanted set with what was announced. New or changed
    /// streams are announced immediately (a changed stream first has its
    /// old description deleted); removed streams get a deletion; others
    /// are re-announced every 30 s. Local entries in `discovery` are kept
    /// in sync.
    pub fn poll(
        &mut self,
        wanted: &[LocalAnnouncement],
        now_ns: u64,
        discovery: &Discovery,
    ) -> Vec<SapSend> {
        let mut out = Vec::new();
        let wanted_ids: HashSet<&str> = wanted.iter().map(|w| w.stream_id.as_str()).collect();
        let removed: Vec<String> = self
            .announced
            .keys()
            .filter(|k| !wanted_ids.contains(k.as_str()))
            .cloned()
            .collect();
        for id in removed {
            if let Some(a) = self.announced.remove(&id) {
                out.push(self.deletion(&a));
                discovery.remove_local(&a.sdp.session_identity());
            }
        }
        for w in wanted {
            let text = w.sdp.generate();
            let changed = match self.announced.get(&w.stream_id) {
                Some(a) if a.text == text => {
                    if now_ns < a.next_due_ns {
                        continue;
                    }
                    false
                }
                Some(_) => true,
                None => false,
            };
            if changed {
                let old = self.announced.remove(&w.stream_id).expect("present");
                out.push(self.deletion(&old));
                discovery.remove_local(&old.sdp.session_identity());
            }
            let hash = sap::msg_id_hash_for_sdp(&text);
            out.push(SapSend {
                deletion: false,
                bytes: sap::encode(false, hash, self.origin, &text),
            });
            let mut stream = w.sdp.clone();
            stream.raw = text.clone();
            discovery.insert_local(self.origin, stream.clone(), hash, now_ns);
            self.announced.insert(
                w.stream_id.clone(),
                Announced {
                    sdp: stream,
                    text,
                    hash,
                    next_due_ns: now_ns + SAP_INTERVAL_S * NS,
                },
            );
        }
        out
    }

    /// Deletions for everything announced (clean shutdown).
    pub fn delete_all(&mut self, discovery: &Discovery) -> Vec<SapSend> {
        let all: Vec<Announced> = self.announced.drain().map(|(_, a)| a).collect();
        all.iter()
            .map(|a| {
                discovery.remove_local(&a.sdp.session_identity());
                self.deletion(a)
            })
            .collect()
    }

    fn deletion(&self, a: &Announced) -> SapSend {
        SapSend {
            deletion: true,
            bytes: sap::encode(true, a.hash, self.origin, &a.text),
        }
    }
}

/// Opens the SAP socket on the interface.
pub fn open_socket(iface_ip: Ipv4Addr) -> std::io::Result<Socket> {
    net::multicast_socket(SAP_PORT, SAP_GROUP, iface_ip, SAP_TTL, None)
}

/// The SAP thread. `wanted` returns the current local announcements;
/// `dirty` requests an immediate re-check.
pub fn run(
    socket: Option<Socket>,
    origin: Ipv4Addr,
    discovery: &Discovery,
    wanted: &dyn Fn() -> Vec<LocalAnnouncement>,
    dirty: &AtomicBool,
    shutdown: &AtomicBool,
) {
    let dest = SockAddr::from(SocketAddrV4::new(SAP_GROUP, SAP_PORT));
    let send = |s: &SapSend| {
        if let Some(sock) = &socket {
            if let Err(e) = sock.send_to(&s.bytes, &dest) {
                log::debug!("sap: send failed: {e}");
            }
        }
    };
    let mut ann = Announcer::new(origin);
    let mut buf = vec![0u8; 65_536];
    let mut next_check = 0u64;
    while !shutdown.load(Ordering::Relaxed) {
        let now = ea_core::hostclock::host_ns();
        if dirty.swap(false, Ordering::AcqRel) || now >= next_check {
            for s in ann.poll(&wanted(), now, discovery) {
                send(&s);
            }
            discovery.expire(now);
            next_check = now + NS;
        }
        match &socket {
            Some(sock) => {
                let mut pfd = libc::pollfd {
                    fd: sock.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one initialised pollfd.
                let n = unsafe { libc::poll(&mut pfd, 1, 100) };
                if n > 0 {
                    // Bounded: under a flood the loop still returns to the
                    // announcer, expiry and the shutdown check.
                    for _ in 0..MAX_DATAGRAMS_PER_POLL {
                        let Ok(info) = net::recv_with_info(sock.as_raw_fd(), &mut buf) else {
                            break;
                        };
                        discovery.handle_datagram(&buf[..info.len], ea_core::hostclock::host_ns());
                    }
                }
            }
            None => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
    let deletions = ann.delete_all(discovery);
    for _ in 0..2 {
        for s in &deletions {
            send(s);
        }
    }
    if !deletions.is_empty() {
        log::info!("sap: sent {} deletion(s)", deletions.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(name: &str, sid: u64, ver: u64, origin: [u8; 4]) -> SdpStream {
        SdpStream::aes67_tx(
            name,
            Ipv4Addr::from(origin),
            sid,
            ver,
            Ipv4Addr::new(239, 69, 1, 1),
            5004,
            8,
            [0, 1, 2, 0xff, 0xfe, 3, 4, 5],
            0,
        )
    }

    fn la(id: &str, s: SdpStream) -> LocalAnnouncement {
        LocalAnnouncement {
            stream_id: id.into(),
            sdp: s,
        }
    }

    #[test]
    fn announce_schedule_change_and_removal() {
        let d = Discovery::default();
        let origin = Ipv4Addr::new(10, 0, 0, 5);
        let mut a = Announcer::new(origin);
        let s1 = stream("A", 11, 1, [10, 0, 0, 5]);
        let out = a.poll(&[la("tx-1", s1.clone())], 0, &d);
        assert_eq!(out.len(), 1);
        assert!(!out[0].deletion);
        let p = sap::decode(&out[0].bytes).unwrap();
        assert_eq!(p.origin, origin);
        assert!(p.sdp().unwrap().contains("s=A"));
        assert_eq!(d.list().len(), 1);
        assert!(d.list()[0].local);
        // Nothing until 30 s later.
        assert!(a.poll(&[la("tx-1", s1.clone())], 29 * NS, &d).is_empty());
        assert_eq!(a.poll(&[la("tx-1", s1.clone())], 30 * NS, &d).len(), 1);
        // Change: deletion of the old, announcement of the new.
        let s2 = stream("A2", 11, 2, [10, 0, 0, 5]);
        let out = a.poll(&[la("tx-1", s2.clone())], 31 * NS, &d);
        assert_eq!(out.len(), 2);
        assert!(out[0].deletion && !out[1].deletion);
        assert_eq!(d.list().len(), 1);
        assert_eq!(d.list()[0].stream.name, "A2");
        // Removal.
        let out = a.poll(&[], 32 * NS, &d);
        assert_eq!(out.len(), 1);
        assert!(out[0].deletion);
        assert!(d.list().is_empty());
        // Shutdown deletes everything still announced.
        a.poll(&[la("x", s1)], 40 * NS, &d);
        let dels = a.delete_all(&d);
        assert_eq!(dels.len(), 1);
        assert!(sap::decode(&dels[0].bytes).unwrap().deletion);
    }

    #[test]
    fn discovery_table_lifecycle() {
        let d = Discovery::default();
        let s = stream("Remote", 77, 1, [192, 168, 1, 9]);
        let text = s.generate();
        let hash = sap::msg_id_hash_for_sdp(&text);
        let pkt = sap::encode(false, hash, Ipv4Addr::new(192, 168, 1, 9), &text);
        assert!(d.handle_datagram(&pkt, 5 * NS));
        let l = d.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].id, "192.168.1.9-77");
        assert!(!l[0].local);
        let j = l[0].to_json(7 * NS);
        assert_eq!(j.channels, 8);
        assert_eq!(j.encoding, "L24");
        assert_eq!(j.last_seen_s, 2.0);
        assert_eq!(j.dest, "239.69.1.1");
        assert!(j.sdp.contains("a=rtpmap:98 L24/48000/8"));
        // A new version replaces the old entry (same origin + session id).
        let s2 = stream("Remote v2", 77, 2, [192, 168, 1, 9]);
        let t2 = s2.generate();
        let pkt2 = sap::encode(
            false,
            sap::msg_id_hash_for_sdp(&t2),
            Ipv4Addr::new(192, 168, 1, 9),
            &t2,
        );
        assert!(d.handle_datagram(&pkt2, 6 * NS));
        assert_eq!(d.list().len(), 1);
        assert_eq!(d.get("192.168.1.9-77").unwrap().stream.name, "Remote v2");
        // Expiry after 120 s.
        d.expire(6 * NS + SAP_EXPIRY_S * NS);
        assert_eq!(d.list().len(), 1);
        d.expire(6 * NS + SAP_EXPIRY_S * NS + 1);
        assert!(d.list().is_empty());
        // Deletion by hash.
        assert!(d.handle_datagram(&pkt2, 300 * NS));
        let del = sap::encode(
            true,
            sap::msg_id_hash_for_sdp(&t2),
            Ipv4Addr::new(192, 168, 1, 9),
            &t2,
        );
        assert!(d.handle_datagram(&del, 301 * NS));
        assert!(d.list().is_empty());
        // Garbage is rejected.
        assert!(!d.handle_datagram(b"\x00\x01", 1));
    }

    fn announce_text(text: &str, sap_origin: [u8; 4], deletion: bool) -> Vec<u8> {
        sap::encode(
            deletion,
            sap::msg_id_hash_for_sdp(text),
            Ipv4Addr::from(sap_origin),
            text,
        )
    }

    fn raw_sdp(user: &str, sid: &str, ver: u64, name: &str) -> String {
        format!(
            "v=0\r\no={user} {sid} {ver} IN IP4 10.7.7.7\r\ns={name}\r\nc=IN IP4 239.7.7.7/16\r\nt=0 0\r\nm=audio 5004 RTP/AVP 97\r\na=rtpmap:97 L24/48000/2\r\n"
        )
    }

    /// F3: a SAP name with terminal escape sequences is served without
    /// control characters.
    #[test]
    fn discovered_names_lose_control_characters() {
        let d = Discovery::default();
        let text = raw_sdp(
            "-",
            "42",
            1,
            "Choir\u{1b}]52;c;QQ==\u{7}\u{1b}[2KStage\u{9b}1A",
        );
        assert!(d.handle_datagram(&announce_text(&text, [10, 7, 7, 7], false), NS));
        let l = d.list();
        assert_eq!(l.len(), 1);
        let j = l[0].to_json(2 * NS);
        assert_eq!(j.name, "Choir ]52;c;QQ==  [2KStage 1A");
        assert!(!j.name.chars().any(char::is_control));
    }

    #[test]
    fn entries_are_replaced_by_origin_identity() {
        // SPEC 5: an announcement whose o= username, session id and origin
        // address match an existing entry replaces it.
        let d = Discovery::default();
        let o = [10, 7, 7, 7];
        let v1 = raw_sdp("-", "5", 1, "Main");
        let v2 = raw_sdp("-", "5", 2, "Main renamed");
        assert!(d.handle_datagram(&announce_text(&v1, o, false), NS));
        assert!(d.handle_datagram(&announce_text(&v2, o, false), 2 * NS));
        let l = d.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].id, "10.7.7.7-5");
        assert_eq!(l[0].stream.name, "Main renamed");
        assert_eq!(l[0].msg_id_hash, sap::msg_id_hash_for_sdp(&v2));
        // Same session id but another username, or ids too big for u64:
        // distinct sessions, each with its own id.
        let texts = [
            raw_sdp("-", "99999999999999999999", 1, "Stage L/R"),
            raw_sdp("-", "99999999999999999998", 1, "Choir"),
            raw_sdp("alice", "7", 1, "Band A"),
            raw_sdp("bob", "7", 1, "Band B"),
        ];
        for t in &texts {
            assert!(d.handle_datagram(&announce_text(t, o, false), 3 * NS));
        }
        let l = d.list();
        assert_eq!(l.len(), 5);
        let ids: HashSet<&str> = l.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids.len(), 5);
        for e in &l {
            assert!(
                e.id.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'),
                "{}",
                e.id
            );
        }
        // Each id leads back to its own stream.
        for (t, name) in texts.iter().zip(["Stage L/R", "Choir", "Band A", "Band B"]) {
            let key = SdpStream::parse(t).unwrap().session_identity();
            assert_eq!(d.get(&discovered_id(&key)).unwrap().stream.name, name);
        }
        // A deletion of one of them leaves the others.
        assert!(d.handle_datagram(&announce_text(&texts[2], o, true), 4 * NS));
        assert_eq!(d.list().len(), 4);
        assert!(d.list().iter().any(|e| e.stream.name == "Band B"));
    }

    #[test]
    fn deletion_of_older_version_keeps_newer_announcement() {
        let d = Discovery::default();
        let o = [10, 7, 7, 7];
        let v1 = raw_sdp("-", "5", 1, "Main");
        let v2 = raw_sdp("-", "5", 2, "Main");
        assert!(d.handle_datagram(&announce_text(&v1, o, false), NS));
        assert!(d.handle_datagram(&announce_text(&v2, o, false), 2 * NS));
        // RFC 2974: announce N+1, then delete N.
        assert!(d.handle_datagram(&announce_text(&v1, o, true), 3 * NS));
        let l = d.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].stream.session_version, 2);
        // Deleting the current version (by hash, or a newer version by
        // identity) removes it.
        assert!(d.handle_datagram(&announce_text(&v2, o, true), 4 * NS));
        assert!(d.list().is_empty());
        assert!(d.handle_datagram(&announce_text(&v1, o, false), 5 * NS));
        let v3 = raw_sdp("-", "5", 3, "Main");
        assert!(d.handle_datagram(&announce_text(&v3, [10, 0, 0, 1], true), 6 * NS));
        assert!(d.list().is_empty());
    }

    #[test]
    fn our_update_sequence_keeps_the_new_local_entry() {
        // Announcer::poll deletes the old version, then announces the new
        // one; when our own multicast comes back, the deletion (older
        // version) must not remove the new entry.
        let d = Discovery::default();
        let origin = Ipv4Addr::new(10, 0, 0, 5);
        let mut a = Announcer::new(origin);
        a.poll(&[la("tx-1", stream("A", 11, 1, [10, 0, 0, 5]))], 0, &d);
        let out = a.poll(&[la("tx-1", stream("A2", 11, 2, [10, 0, 0, 5]))], NS, &d);
        assert_eq!(out.len(), 2);
        for o in &out {
            d.handle_datagram(&o.bytes, NS);
        }
        let l = d.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].stream.name, "A2");
        assert!(l[0].local);
    }

    #[test]
    fn foreign_packets_never_touch_local_entries() {
        // Two engines on one host (tests on loopback) share origin address
        // and stream ids; the other one's announcements and deletions must
        // not replace or remove our own entry.
        let d = Discovery::default();
        let origin = Ipv4Addr::new(127, 0, 0, 1);
        let mut a = Announcer::new(origin);
        a.poll(&[la("tx-1", stream("Ours", 11, 5, [127, 0, 0, 1]))], 0, &d);
        let theirs = stream("Theirs", 11, 9, [127, 0, 0, 1]).generate();
        assert!(d.handle_datagram(&announce_text(&theirs, [127, 0, 0, 1], false), NS));
        assert!(d.handle_datagram(&announce_text(&theirs, [127, 0, 0, 1], true), NS));
        let l = d.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].stream.name, "Ours");
        assert!(l[0].local);
    }

    #[test]
    fn flood_is_bounded() {
        let d = Discovery::default();
        let o = [10, 9, 9, 9];
        for i in 0..(MAX_DISCOVERED + 100) {
            let t = raw_sdp("-", &i.to_string(), 1, "x");
            d.handle_datagram(&announce_text(&t, o, false), NS);
        }
        assert_eq!(d.list().len(), MAX_DISCOVERED);
        assert_eq!(d.dropped(), 100);
        // Known sessions are still refreshed, and our own are always listed.
        let t0 = raw_sdp("-", "0", 2, "refreshed");
        assert!(d.handle_datagram(&announce_text(&t0, o, false), 2 * NS));
        assert_eq!(d.get("10.7.7.7-0").unwrap().stream.name, "refreshed");
        let mut a = Announcer::new(Ipv4Addr::new(10, 0, 0, 5));
        a.poll(&[la("tx-1", stream("Ours", 11, 1, [10, 0, 0, 5]))], 0, &d);
        assert_eq!(d.list().len(), MAX_DISCOVERED + 1);
        // Oversized SDPs are refused.
        let big = raw_sdp("-", "999999", 1, &"n".repeat(MAX_SDP_LEN));
        assert!(!d.handle_datagram(&announce_text(&big, [10, 1, 1, 1], false), NS));
        // After expiry there is room again.
        d.expire(NS + SAP_EXPIRY_S * NS + 1);
        assert_eq!(d.list().len(), 1);
        let t = raw_sdp("-", "100000", 1, "new");
        assert!(d.handle_datagram(&announce_text(&t, o, false), 200 * NS));
    }

    /// R3-NET-5: the msg id hash is not unique. A deletion that names one
    /// session keeps the other sessions of the same origin that share its
    /// hash (nonzero or 0).
    #[test]
    fn deletion_removes_only_the_named_session() {
        let o = Ipv4Addr::new(10, 7, 7, 7);
        for hash in [0x1234u16, 0] {
            let d = Discovery::default();
            let a = raw_sdp("-", "1", 1, "A");
            let b = raw_sdp("-", "2", 1, "B");
            assert!(d.handle_datagram(&sap::encode(false, hash, o, &a), NS));
            assert!(d.handle_datagram(&sap::encode(false, hash, o, &b), NS));
            assert_eq!(d.list().len(), 2);
            // Full SDP of A.
            assert!(d.handle_datagram(&sap::encode(true, hash, o, &a), 2 * NS));
            let l = d.list();
            assert_eq!(l.len(), 1, "hash {hash:#x}");
            assert_eq!(l[0].stream.name, "B");
            // An o=-only deletion of B (RFC 2974).
            assert!(d.handle_datagram(&sap::encode(false, hash, o, &a), 3 * NS));
            let only_o = "o=- 2 1 IN IP4 10.7.7.7\r\n";
            assert!(d.handle_datagram(&sap::encode(true, hash, o, only_o), 4 * NS));
            let l = d.list();
            assert_eq!(l.len(), 1, "hash {hash:#x}");
            assert_eq!(l[0].stream.name, "A");
            // An o=-only deletion of an older version keeps the entry.
            let b2 = raw_sdp("-", "2", 5, "B");
            assert!(d.handle_datagram(&sap::encode(false, hash, o, &b2), 5 * NS));
            assert!(d.handle_datagram(&sap::encode(true, hash, o, only_o), 6 * NS));
            assert_eq!(d.list().len(), 2);
        }
        // No usable o= line: (SAP origin, msg id hash), but never hash 0.
        let d = Discovery::default();
        let a = raw_sdp("-", "1", 1, "A");
        let b = raw_sdp("-", "2", 1, "B");
        assert!(d.handle_datagram(&sap::encode(false, 0, o, &a), NS));
        assert!(d.handle_datagram(&sap::encode(false, 0x77, o, &b), NS));
        assert!(d.handle_datagram(&sap::encode(true, 0, o, "v=0\r\n"), 2 * NS));
        assert_eq!(d.list().len(), 2, "hash 0 deletes nothing");
        let other = Ipv4Addr::new(10, 7, 7, 8);
        assert!(d.handle_datagram(&sap::encode(true, 0x77, other, "v=0\r\n"), 2 * NS));
        assert_eq!(d.list().len(), 2, "another SAP origin");
        assert!(d.handle_datagram(&sap::encode(true, 0x77, o, "v=0\r\n"), 2 * NS));
        let l = d.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].stream.name, "A");
    }
}
