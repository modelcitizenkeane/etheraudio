// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Migration of 0.0.1 config files (version 1) to version 2 (SPEC 7.2).
//!
//! Transmit streams become one-part sends that keep their stream id (so
//! the SDP session id), explicit name (so the announced `s=`), address and
//! port: Dante subscriptions to 0.0.1 streams survive the upgrade. Receive
//! streams become routes: from this Mac's own send when the stream is our
//! own loop, otherwise from a remembered, manual source.

use std::collections::HashMap;

use ea_core::sdp::session_id_for;
use serde::Deserialize;
use serde_json::Value;

use crate::config::{
    self, clean_text, default_device_name, ApiSection, Config, ConfigError, PtpSection,
    RememberedSource, Route, SendConfig, SendStream, SourceKind, StoredPart,
};
use crate::sources;

#[derive(Deserialize)]
#[serde(default)]
struct V1Tx {
    id: String,
    name: String,
    enabled: bool,
    first_channel: u32,
    channels: u32,
    dest: String,
    port: u16,
}

impl Default for V1Tx {
    fn default() -> Self {
        V1Tx {
            id: String::new(),
            name: String::new(),
            enabled: true,
            first_channel: 1,
            channels: 8,
            dest: String::new(),
            port: config::DEFAULT_RTP_PORT,
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct V1Rx {
    name: String,
    enabled: bool,
    first_channel: u32,
    sdp: String,
}

impl Default for V1Rx {
    fn default() -> Self {
        V1Rx {
            name: String::new(),
            enabled: true,
            first_channel: 1,
            sdp: String::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct V1 {
    device_name: String,
    interface: String,
    rx_latency_ms: f64,
    ptp: PtpSection,
    api: ApiSection,
    tx_streams: Vec<V1Tx>,
    rx_streams: Vec<V1Rx>,
}

impl Default for V1 {
    fn default() -> Self {
        V1 {
            device_name: String::new(),
            interface: String::new(),
            rx_latency_ms: 5.0,
            ptp: PtpSection::default(),
            api: ApiSection::default(),
            tx_streams: Vec::new(),
            rx_streams: Vec::new(),
        }
    }
}

/// Removes one trailing ` {a}-{b}` (space, number, hyphen, number).
fn strip_range_suffix(name: &str) -> &str {
    let Some((head, tail)) = name.rsplit_once(' ') else {
        return name;
    };
    let is_range = tail.split_once('-').is_some_and(|(a, b)| {
        !a.is_empty()
            && !b.is_empty()
            && a.bytes().all(|c| c.is_ascii_digit())
            && b.bytes().all(|c| c.is_ascii_digit())
    });
    if is_range {
        head
    } else {
        name
    }
}

/// Migrates a version 1 document (SPEC 7.2). `hostname` is the short
/// hostname. Returns the version 2 config and notes for the log.
pub fn v1_to_v2(v1: &Value, hostname: &str) -> Result<(Config, Vec<String>), ConfigError> {
    let old: V1 = serde_json::from_value(v1.clone())
        .map_err(|e| ConfigError::Parse(format!("0.0.1 config: {e}")))?;
    let mut notes = Vec::new();
    let mut cfg = Config::default();
    let host = default_device_name(hostname);
    cfg.interface = old.interface;
    cfg.rx_latency_ms = old.rx_latency_ms;
    cfg.ptp = old.ptp;
    cfg.api = old.api;
    let dn = old.device_name.trim();
    cfg.device_name = if dn.is_empty() || dn == "EtherAudio" {
        host.clone()
    } else {
        clean_text(dn, config::MAX_SHORT_NAME_CHARS)
    };
    cfg.fill_identity(hostname);

    // 2. Transmit streams become sends.
    let mut max_seq = 0u64;
    for t in &old.tx_streams {
        let first = t.first_channel;
        let last = first + t.channels.max(1) - 1;
        let n = if t.name.trim().is_empty() {
            format!("{host} {first}-{last}")
        } else {
            t.name.clone()
        };
        let mut base: String = strip_range_suffix(n.trim())
            .trim()
            .chars()
            .take(config::MAX_SEND_NAME_CHARS)
            .collect::<String>()
            .trim()
            .to_owned();
        if base.is_empty() {
            base = host.clone();
        }
        let taken = |c: &Config, name: &str| {
            c.sends
                .iter()
                .any(|s| s.name.trim().to_lowercase() == name.to_lowercase())
        };
        let mut name = base.clone();
        let mut k = 2;
        while taken(&cfg, &name) {
            name = format!("{base} {k}");
            k += 1;
        }
        if let Some(n) =
            t.id.strip_prefix("send-")
                .and_then(|n| n.parse::<u64>().ok())
        {
            max_seq = max_seq.max(n);
        }
        cfg.sends.push(SendConfig {
            id: t.id.clone(),
            name,
            enabled: t.enabled,
            channels_per_stream: 8,
            port: t.port,
            slots: (first..=last).map(Some).collect(),
            streams: vec![SendStream {
                part: 1,
                id: t.id.clone(),
                name: Some(n.chars().take(config::MAX_NAME_CHARS).collect()),
                dest: t.dest.clone(),
                port: t.port,
            }],
        });
    }
    // 3.
    cfg.next_send_seq = (max_seq + 1).max(1);

    // 4. Receive streams become sources and routes.
    let mut sources_by_key: HashMap<String, usize> = HashMap::new();
    let mut routes: Vec<Route> = Vec::new();
    for (idx, s) in old.rx_streams.iter().enumerate() {
        let sdp = match config::parse_rx_sdp(&s.sdp) {
            Ok(sdp) => sdp,
            Err(e) => {
                notes.push(format!(
                    "receive stream {} ({:?}) was dropped: {e}",
                    idx + 1,
                    s.name
                ));
                continue;
            }
        };
        // a. This Mac's own loop (SPEC 7.2 4a). The destination must match
        // a saved, non-empty dest: o= session ids are a pure hash of the
        // stream id, so every 0.0.1 Mac's "tx-1" on port 5004 has the same
        // one. A loop whose dest was never saved becomes a remembered aes67
        // source below, and sources::reconcile re-keys it to the local key
        // once this Mac announces the same session from the same address.
        let own = old.tx_streams.iter().find(|t| {
            sdp.origin_session == session_id_for(&t.id).to_string()
                && sdp.port == t.port
                && !t.dest.trim().is_empty()
                && t.dest.trim() == sdp.dest_ip.to_string()
        });
        let (key, first) = if let Some(t) = own {
            (cfg.local_key(&t.id), 1u32)
        } else {
            // b. A remembered, manual source.
            let (key, first, part) = match &sdp.ea {
                Some(ea) => (
                    sources::ea_key(&ea.node_id, &ea.send_id),
                    ea.first as u32,
                    ea.part as u32,
                ),
                None => {
                    let (user, session, ip) = sdp.session_identity();
                    (sources::aes67_key(&user, &session, ip), 1, 1)
                }
            };
            let sdp_name = config::name_from_sdp(&sdp.name);
            match sources_by_key.get(&key) {
                Some(&i) => {
                    let r: &mut RememberedSource = &mut cfg.sources[i];
                    if !r.streams.iter().any(|p| p.part == part) {
                        r.streams.push(StoredPart {
                            part,
                            sdp: s.sdp.clone(),
                        });
                        r.streams.sort_by_key(|p| p.part);
                    }
                    r.channels = r.channels.max(first + sdp.channels as u32 - 1);
                }
                None => {
                    let label = (s.name.trim() != sdp_name && !s.name.trim().is_empty())
                        .then(|| clean_text(&s.name, config::MAX_SHORT_NAME_CHARS));
                    let (kind, name, host, node_id, send_id, session) = match &sdp.ea {
                        Some(ea) => (
                            SourceKind::Etheraudio,
                            clean_text(&ea.send_name, config::MAX_SEND_NAME_CHARS),
                            clean_text(&ea.host, 64),
                            Some(ea.node_id.clone()),
                            Some(ea.send_id.clone()),
                            None,
                        ),
                        None => {
                            let (user, session, _) = sdp.session_identity();
                            (
                                SourceKind::Aes67,
                                sdp_name.clone(),
                                sdp.origin_ip.to_string(),
                                None,
                                None,
                                Some(format!("{user} {session}")),
                            )
                        }
                    };
                    let labels = match &sdp.ea {
                        Some(ea) => {
                            let mut l = vec![String::new(); (first - 1) as usize];
                            l.extend(ea.labels.iter().cloned());
                            l
                        }
                        None => sdp.channel_labels.clone(),
                    };
                    cfg.sources.push(RememberedSource {
                        key: key.clone(),
                        kind,
                        name,
                        label,
                        host,
                        node_id,
                        send_id,
                        origin_ip: sdp.origin_ip.to_string(),
                        session,
                        channels: first + sdp.channels as u32 - 1,
                        labels,
                        channel_labels: Default::default(),
                        unused: Vec::new(),
                        manual: true,
                        last_seen_unix_ms: None,
                        streams: vec![StoredPart {
                            part,
                            sdp: s.sdp.clone(),
                        }],
                    });
                    sources_by_key.insert(key.clone(), cfg.sources.len() - 1);
                }
            }
            (key, first)
        };
        // 5. Routes of enabled streams; a later stream wins an input.
        if !s.enabled {
            continue;
        }
        for i in 0..sdp.channels as u32 {
            let input = s.first_channel + i;
            if let Some(pos) = routes.iter().position(|r| r.input == input) {
                routes.remove(pos);
                notes.push(format!(
                    "input {input} was used by two receive streams; the later one wins"
                ));
            }
            routes.push(Route {
                input,
                source: key.clone(),
                channel: first + i,
            });
        }
    }
    routes.sort_by_key(|r| r.input);
    cfg.routes = routes;
    cfg.normalize();
    notes.extend(cfg.dedupe_part_names());
    cfg.validate()?;
    notes.insert(
        0,
        format!(
            "migrated a 0.0.1 config: {} send(s), {} remembered source(s), {} route(s)",
            cfg.sends.len(),
            cfg.sources.len(),
            cfg.routes.len()
        ),
    );
    Ok((cfg, notes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ea_core::sdp::SdpStream;
    use serde_json::json;
    use std::net::Ipv4Addr;

    fn tx_sdp(id: &str, origin: [u8; 4], dest: [u8; 4], port: u16, ch: u16, name: &str) -> String {
        let s = SdpStream::aes67_tx(
            name,
            Ipv4Addr::from(origin),
            session_id_for(id),
            7,
            Ipv4Addr::from(dest),
            port,
            ch,
            [1; 8],
            0,
        );
        s.generate()
    }

    fn default_v1() -> Value {
        json!({
            "version": 1, "device_name": "EtherAudio", "interface": "", "rx_latency_ms": 5.0,
            "ptp": {"mode": "auto", "domain": 0, "priority1": 250, "priority2": 250},
            "api": {"bind": "127.0.0.1:47800"},
            "tx_streams": [{"id": "tx-1", "name": "foh-mac 1-8", "enabled": true,
                            "first_channel": 1, "channels": 8, "dest": "239.69.20.1", "port": 5004}],
            "rx_streams": []
        })
    }

    #[test]
    fn default_file_becomes_one_send() {
        let (c, notes) = v1_to_v2(&default_v1(), "foh-mac").unwrap();
        assert!(!notes.is_empty());
        assert_eq!(c.device_name, "foh-mac");
        assert_eq!(c.channels.outputs, 64);
        assert_eq!(c.playout_latency_ms, 5.0);
        let s = &c.sends[0];
        assert_eq!((s.id.as_str(), s.name.as_str()), ("tx-1", "foh-mac"));
        assert_eq!(s.streams[0].id, "tx-1");
        assert_eq!(s.streams[0].name.as_deref(), Some("foh-mac 1-8"));
        assert_eq!(s.streams[0].dest, "239.69.20.1");
        assert_eq!(s.slots, (1..=8).map(Some).collect::<Vec<_>>());
        assert_eq!(c.next_send_seq, 1);
        // Adding outputs 9-16 later creates part 2 "foh-mac 9-16".
        let mut c2 = c.clone();
        crate::sends::add(&mut c2, 0, &(9..=16).collect::<Vec<_>>(), 1).unwrap();
        assert_eq!(crate::sends::part_name(&c2.sends[0], 2), "foh-mac 9-16");
        assert_eq!(crate::sends::part_name(&c2.sends[0], 1), "foh-mac 1-8");
    }

    #[test]
    fn names_and_seq() {
        let mut v = default_v1();
        v["tx_streams"] = json!([
            {"id": "tx-1", "name": "foh-mac 9-16", "first_channel": 9, "channels": 8, "dest": "239.69.20.1"},
            {"id": "send-7", "name": "foh-mac", "first_channel": 1, "channels": 2, "dest": "239.69.20.2"},
            {"id": "tx-3", "name": " ", "first_channel": 3, "channels": 2, "dest": "239.69.20.3"},
        ]);
        v["device_name"] = json!("Booth");
        let (c, _) = v1_to_v2(&v, "foh-mac").unwrap();
        assert_eq!(c.device_name, "Booth");
        let names: Vec<_> = c.sends.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["foh-mac", "foh-mac 2", "foh-mac 3"]);
        assert_eq!(c.sends[2].streams[0].name.as_deref(), Some("foh-mac 3-4"));
        assert_eq!(c.next_send_seq, 8);
    }

    #[test]
    fn own_loop_becomes_local_route() {
        // The owner's 0.0.1 loop test: TX tx-1 outputs 1-8, RX of its own
        // SDP on inputs 9-16.
        let mut v = default_v1();
        v["rx_streams"] = json!([{"id": "rx-1", "name": "loop", "enabled": true, "first_channel": 9,
            "sdp": tx_sdp("tx-1", [192, 168, 1, 20], [239, 69, 20, 1], 5004, 8, "foh-mac 1-8")}]);
        let (c, _) = v1_to_v2(&v, "foh-mac").unwrap();
        assert!(c.sources.is_empty());
        let key = c.local_key("tx-1");
        let r: Vec<_> = c
            .routes
            .iter()
            .map(|r| (r.input, r.source.as_str(), r.channel))
            .collect();
        let want: Vec<_> = (0..8).map(|i| (9 + i, key.as_str(), 1 + i)).collect();
        assert_eq!(r, want);
    }

    /// R1: every 0.0.1 Mac's first stream is "tx-1" on port 5004, so the
    /// o= session id alone cannot tell this Mac's loop from another Mac's
    /// default stream. With no saved dest the receive stays a remembered
    /// aes67 source of the other Mac.
    #[test]
    fn unsaved_dest_does_not_take_a_remote_default_stream() {
        let mut v = default_v1();
        v["tx_streams"][0]["dest"] = json!("");
        v["rx_streams"] = json!([{"id": "rx-1", "name": "stage-mac 1-8", "enabled": true,
            "first_channel": 1,
            "sdp": tx_sdp("tx-1", [192, 168, 1, 31], [239, 69, 31, 1], 5004, 8, "stage-mac 1-8")}]);
        let (c, _) = v1_to_v2(&v, "foh-mac").unwrap();
        assert_eq!(c.sources.len(), 1);
        let key = c.sources[0].key.clone();
        assert!(key.starts_with("aes67-"), "{key}");
        assert_eq!(c.sources[0].origin_ip, "192.168.1.31");
        assert_eq!(c.routes.len(), 8);
        assert!(c.routes.iter().all(|r| r.source == key));
        assert!(!c.routes.iter().any(|r| r.source == c.local_key("tx-1")));
    }

    /// R1: a saved dest that differs from the receive's address is not
    /// this Mac's loop either.
    #[test]
    fn different_saved_dest_is_not_own_loop() {
        let mut v = default_v1();
        v["rx_streams"] = json!([{"id": "rx-1", "name": "stage-mac 1-8", "enabled": true,
            "first_channel": 1,
            "sdp": tx_sdp("tx-1", [192, 168, 1, 31], [239, 69, 31, 1], 5004, 8, "stage-mac 1-8")}]);
        let (c, _) = v1_to_v2(&v, "foh-mac").unwrap();
        assert_eq!(c.sources.len(), 1);
        assert!(c.routes.iter().all(|r| r.source == c.sources[0].key));
    }

    /// R1: a true loop whose dest was not saved becomes an aes67 source at
    /// migration and is re-keyed to the local send by the first
    /// reconcile, keeping its routes.
    #[test]
    fn unsaved_dest_own_loop_is_rekeyed_by_reconcile() {
        let mut v = default_v1();
        v["tx_streams"][0]["dest"] = json!("");
        // sources::tests::local_parts announces from 10.0.0.20.
        v["rx_streams"] = json!([{"id": "rx-1", "name": "loop", "enabled": true, "first_channel": 9,
            "sdp": tx_sdp("tx-1", [10, 0, 0, 20], [239, 69, 20, 1], 5004, 8, "foh-mac 1-8")}]);
        let (mut c, _) = v1_to_v2(&v, "foh-mac").unwrap();
        assert_eq!(c.sources.len(), 1);
        assert!(c.sources[0].key.starts_with("aes67-"));
        let local = crate::sources::tests::local_parts(&c);
        let mut was = std::collections::HashSet::new();
        let res = crate::sources::reconcile(&mut c, &local, &[], 1_000, &mut was);
        assert!(res.revision);
        assert!(c.sources.is_empty(), "{:?}", c.sources);
        let key = c.local_key("tx-1");
        let r: Vec<_> = c
            .routes
            .iter()
            .map(|r| (r.input, r.source.as_str(), r.channel))
            .collect();
        let want: Vec<_> = (0..8).map(|i| (9 + i, key.as_str(), 1 + i)).collect();
        assert_eq!(r, want);
    }

    /// R4: the common 0.0.1 layout of two streams "foh-mac 1-8" and
    /// "foh-mac 9-16" keeps both s= names; growing the first send would
    /// compute a second "foh-mac 9-16", which validation refuses with a
    /// plain message instead of announcing two streams with one name.
    #[test]
    fn migrated_part_names_stay_unique_after_growth() {
        let mut v = default_v1();
        v["tx_streams"] = json!([
            {"id": "tx-1", "name": "foh-mac 1-8", "first_channel": 1, "channels": 8, "dest": "239.69.20.1"},
            {"id": "tx-2", "name": "foh-mac 9-16", "first_channel": 9, "channels": 8, "dest": "239.69.20.2"},
        ]);
        let (c, _) = v1_to_v2(&v, "foh-mac").unwrap();
        let names: Vec<_> = c.sends.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["foh-mac", "foh-mac 2"]);
        assert_eq!(c.sends[1].streams[0].name.as_deref(), Some("foh-mac 9-16"));
        for outs in [9..=16, 17..=24] {
            let mut c2 = c.clone();
            crate::sends::add(&mut c2, 0, &outs.collect::<Vec<_>>(), 1).unwrap();
            let e = c2.validate().unwrap_err().to_string();
            assert_eq!(
                e,
                "Two streams would both be announced as foh-mac 9-16 (sends foh-mac and \
                 foh-mac 2). Rename one of the sends or streams."
            );
        }
        // Renaming the second send's stream (or the send) resolves it.
        let mut c3 = c.clone();
        crate::sends::add(&mut c3, 0, &(9..=16).collect::<Vec<_>>(), 1).unwrap();
        c3.sends[1].streams[0].name = None;
        c3.validate().unwrap();
    }

    /// R4: 0.0.1 streams with the same name migrate with unique names.
    #[test]
    fn same_named_v1_streams_get_unique_part_names() {
        let mut v = default_v1();
        v["tx_streams"] = json!([
            {"id": "tx-1", "name": "Main", "first_channel": 1, "channels": 2, "dest": "239.69.20.1"},
            {"id": "tx-2", "name": "Main", "first_channel": 3, "channels": 2, "dest": "239.69.20.2"},
        ]);
        let (c, notes) = v1_to_v2(&v, "foh-mac").unwrap();
        let parts: Vec<_> = c
            .sends
            .iter()
            .map(|s| crate::sends::part_name(s, 1))
            .collect();
        assert_eq!(parts, ["Main", "Main (2)"]);
        assert!(notes.iter().any(|n| n.contains("now called Main (2)")));
    }

    #[test]
    fn remote_streams_become_manual_sources() {
        let other = tx_sdp(
            "tx-1",
            [192, 168, 1, 31],
            [239, 69, 31, 1],
            5004,
            8,
            "Band 1-8",
        );
        let mut v = default_v1();
        v["rx_streams"] = json!([
            {"id": "rx-1", "name": "Band 1-8", "first_channel": 1, "sdp": other},
            {"id": "rx-2", "name": "Band again", "first_channel": 5, "sdp": other},
            {"id": "rx-3", "name": "off", "enabled": false, "first_channel": 30,
             "sdp": tx_sdp("tx-2", [192, 168, 1, 32], [239, 69, 32, 1], 5004, 2, "Pulpit")},
            {"id": "rx-4", "name": "junk", "first_channel": 40, "sdp": "garbage"},
        ]);
        let (c, notes) = v1_to_v2(&v, "foh-mac").unwrap();
        assert_eq!(c.sources.len(), 2, "same key merged; disabled kept");
        let band = &c.sources[0];
        assert!(band.key.starts_with("aes67-"));
        assert!(band.manual);
        assert_eq!(band.label, None, "same as the SDP name");
        assert_eq!(
            band.session.as_deref(),
            Some(&*format!("- {}", session_id_for("tx-1")))
        );
        assert_eq!(c.sources[1].name, "Pulpit");
        assert_eq!(c.sources[1].label.as_deref(), Some("off"));
        // rx-2 covers inputs 5..12 and wins 5..8.
        assert_eq!(c.routes.len(), 12);
        let r5 = c.routes.iter().find(|r| r.input == 5).unwrap();
        assert_eq!(r5.channel, 1);
        assert!(notes
            .iter()
            .any(|n| n.contains("input 5 was used by two receive streams")));
        assert!(notes.iter().any(|n| n.contains("dropped")));
        assert!(!c.routes.iter().any(|r| r.input >= 30));
    }

    #[test]
    fn load_or_create_migrates_once_with_backup() {
        let dir = std::env::temp_dir().join(format!("ea-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, default_v1().to_string()).unwrap();
        let (c, outcome) = config::load_or_create(&path, "foh-mac").unwrap();
        let config::LoadOutcome::Migrated { backup, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(backup, dir.join("config.json.v1-backup"));
        assert!(std::fs::read_to_string(&backup)
            .unwrap()
            .contains("tx_streams"));
        let (c2, outcome) = config::load_or_create(&path, "foh-mac").unwrap();
        assert!(matches!(outcome, config::LoadOutcome::Loaded { .. }));
        assert_eq!(c, c2, "loading the migrated file again changes nothing");
        // A second migration keeps the first backup.
        std::fs::write(&path, default_v1().to_string()).unwrap();
        let (_, outcome) = config::load_or_create(&path, "foh-mac").unwrap();
        let config::LoadOutcome::Migrated { backup: b2, .. } = outcome else {
            panic!()
        };
        assert_ne!(b2, backup);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn range_suffix() {
        assert_eq!(strip_range_suffix("foh-mac 1-8"), "foh-mac");
        assert_eq!(strip_range_suffix("Stage 9-16 1-8"), "Stage 9-16");
        assert_eq!(strip_range_suffix("Stage"), "Stage");
        assert_eq!(strip_range_suffix("Stage A-B"), "Stage A-B");
    }
}
