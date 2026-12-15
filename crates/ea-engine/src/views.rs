// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! JSON views of the engine state for the HTTP API (SPEC 7.8), built from
//! one [`Snapshot`] without holding the engine lock.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

use ea_core::shm::{DRIVER_STATE_IO_RUNNING, EA_SAMPLE_RATE, ENGINE_STALE_NS};
use serde_json::{json, Map, Value};

use crate::clock::{ClockStatus, ForeignMasterInfo};
use crate::config::{clean_text, name_from_sdp, SendConfig, RX_LATENCY_MS_MAX, RX_LATENCY_MS_MIN};
use crate::engine::{Engine, Snapshot};
use crate::qos::{self, QosProfile};
use crate::routing::{self, Placement};
use crate::sends;
use crate::sources::Source;

fn r1(x: f64) -> f64 {
    sends::round1(x)
}

/// The latency fields (SPEC 7.8 device and status).
fn latency_json(engine: &Engine, with_ms: bool) -> Value {
    let h = engine.shm.header();
    let i = h.rec_latency_frames();
    let o = h.play_latency_frames();
    let s = h.safety_offset_frames();
    let mut v = json!({ "input_frames": i, "output_frames": o, "safety_offset_frames": s });
    if with_ms {
        v["input_ms"] = json!(r1((i + s) as f64 / 48.0));
        v["output_ms"] = json!(r1((o + s) as f64 / 48.0));
    }
    v
}

/// Driver fields of the header (SPEC 7.8 `driver`).
pub struct DriverView {
    pub connected: bool,
    pub io_running: bool,
    pub channels_play: u32,
    pub channels_rec: u32,
    pub rec_latency_frames: u32,
    pub play_latency_frames: u32,
    pub updating: bool,
    pub in_sync: bool,
}

/// Reads the driver's report from the header.
pub fn driver_view(engine: &Engine, now: u64) -> DriverView {
    let h = engine.shm.header();
    let d = h.driver_report();
    let fresh = d.heartbeat_ns != 0 && now.saturating_sub(d.heartbeat_ns) < ENGINE_STALE_NS;
    let connected = fresh && d.reported();
    let updating = d.change_pending();
    let in_sync = connected
        && d.channels_play == engine.running.outputs
        && d.channels_rec == engine.running.inputs
        && d.rec_latency_frames == h.rec_latency_frames()
        && d.play_latency_frames == h.play_latency_frames()
        && !updating;
    DriverView {
        connected,
        io_running: h.driver_state.load(Ordering::Acquire) == DRIVER_STATE_IO_RUNNING,
        channels_play: d.channels_play,
        channels_rec: d.channels_rec,
        rec_latency_frames: d.rec_latency_frames,
        play_latency_frames: d.play_latency_frames,
        updating,
        in_sync,
    }
}

/// The warning shown below 3 ms of receive buffer.
pub fn rx_latency_warning(ms: f64) -> Option<&'static str> {
    (ms < crate::config::RX_LATENCY_MS_RECOMMENDED_MIN).then_some(
        "Below 3 ms, audio from EtherAudio Macs and Dante devices cannot arrive in time and those \
         inputs stay silent.",
    )
}

/// `GET /api/v1/device`.
pub fn device_json(engine: &Engine, snap: &Snapshot) -> Value {
    let c = &snap.config;
    let d = driver_view(engine, snap.now_host_ns);
    json!({
        "outputs": c.channels.outputs,
        "inputs": c.channels.inputs,
        "running": { "outputs": snap.running.outputs, "inputs": snap.running.inputs },
        "restart_pending": snap.restart_pending,
        "rx_latency_ms": c.rx_latency_ms,
        "playout_latency_ms": c.playout_latency_ms,
        "latency": latency_json(engine, true),
        "core_audio": {
            "connected": d.connected,
            "outputs": d.channels_play,
            "inputs": d.channels_rec,
            "input_latency_frames": d.rec_latency_frames,
            "output_latency_frames": d.play_latency_frames,
            "updating": d.updating,
            "in_sync": d.in_sync,
        },
        "warning": rx_latency_warning(c.rx_latency_ms),
        "limits": {
            "channels_min": crate::config::MIN_CHANNELS,
            "channels_max": crate::config::MAX_CHANNELS,
            "rx_latency_ms_min": RX_LATENCY_MS_MIN,
            "rx_latency_ms_recommended_min": 3,
            "rx_latency_ms_max": RX_LATENCY_MS_MAX,
            "playout_latency_ms_min": 0,
            "playout_latency_ms_max": crate::config::PLAYOUT_LATENCY_MS_MAX,
        },
    })
}

/// Outputs of part `k` as words: "Outputs 1-2, 4-8; place 3 silent".
fn part_words(send: &SendConfig, k: usize) -> String {
    let range = sends::part_places(send, k);
    sends::format_channel_list(&send.slots[range])
}

/// One send as JSON (SPEC 7.8 send JSON).
pub fn send_json(snap: &Snapshot, send: &SendConfig) -> Value {
    let c = &snap.config;
    let streams: Vec<Value> = send
        .streams
        .iter()
        .enumerate()
        .map(|(i, st)| {
            let k = i + 1;
            let range = sends::part_places(send, k);
            let n = range.len();
            let stats = snap.tx_stats.get(&st.id).copied().unwrap_or_default();
            json!({
                "part": st.part,
                "id": st.id,
                "name": sends::part_name(send, k),
                "custom_name": st.name.is_some(),
                "first": sends::part_first(send, k),
                "channels": n,
                "dest": snap.dests.get(&st.id).map(|d| d.to_string()).unwrap_or_default(),
                "port": st.port,
                "outputs": send.slots[range.clone()],
                "outputs_text": part_words(send, k),
                "bandwidth_mbps": r1(sends::stream_mbps(n)),
                "sdp": snap.sdps.get(&st.id),
                "packets": stats.packets,
                "underruns": stats.underruns,
                "start_silence": stats.start_silence,
                "skipped": stats.skipped,
                "send_errors": stats.send_errors,
                "late_sends": stats.late_sends,
                "error": snap.tx_errors.get(&st.id),
                "warning": snap.tx_warnings.get(&st.id),
            })
        })
        .collect();
    let empty: Vec<usize> = send
        .slots
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_none())
        .map(|(i, _)| i + 1)
        .collect();
    json!({
        "id": send.id,
        "name": send.name,
        "enabled": send.enabled,
        "channels_per_stream": send.channels_per_stream,
        "port": send.port,
        "slots": send.slots,
        "outputs": sends::format_channel_list(&send.slots),
        "channel_count": send.slots.iter().flatten().count(),
        "empty_places": empty,
        "bandwidth_mbps": r1(sends::send_mbps(send)),
        "local_source_key": c.local_key(&send.id),
        "streams": streams,
    })
}

/// `GET /api/v1/sends`.
pub fn sends_json(snap: &Snapshot) -> Value {
    let list: Vec<Value> = snap
        .config
        .sends
        .iter()
        .map(|s| send_json(snap, s))
        .collect();
    json!({
        "sends": list,
        "total_bandwidth_mbps": r1(sends::total_mbps(&snap.config)),
    })
}

/// The state and per-part states of a source.
fn source_states(snap: &Snapshot, s: &Source) -> (&'static str, Vec<(u32, &'static str)>) {
    let mut all = Vec::new();
    let mut parts = Vec::new();
    for r in snap.config.routes.iter().filter(|r| r.source == s.key) {
        if let Some(st) = snap.states.get(&r.input) {
            all.push(st.state);
            if let Some((p, _)) = s.part_for(r.channel) {
                parts.push((p.part, st.state));
            }
        }
    }
    (routing::source_state(s.present, all.into_iter()), parts)
}

/// One source as JSON (SPEC 7.8 source JSON).
pub fn source_json(snap: &Snapshot, s: &Source) -> Value {
    let (state, part_states) = source_states(snap, s);
    let channel_info: Vec<Value> = (1..=s.channels)
        .map(|c| {
            let (label, from) = s.channel_label(c);
            json!({
                "channel": c,
                "label": clean_text(label, 32),
                "label_source": from,
                "unused": s.unused.contains(&c),
                "available": s.part_for(c).is_some(),
            })
        })
        .collect();
    let streams: Vec<Value> = s
        .parts
        .iter()
        .map(|p| {
            let id = format!("{}#{}", s.key, p.part);
            let subscribed = snap.plan.sub(&id).is_some() && snap.rx_stats.contains_key(&id);
            let st = routing::source_state(
                p.present,
                part_states
                    .iter()
                    .filter(|(k, _)| *k == p.part)
                    .map(|(_, s)| *s),
            );
            json!({
                "part": p.part,
                "name": name_from_sdp(&p.sdp.name),
                "first": p.first,
                "channels": p.channels,
                "dest": p.sdp.dest_ip.to_string(),
                "port": p.sdp.port,
                "present": p.present,
                "subscribed": subscribed,
                "state": st,
            })
        })
        .collect();
    json!({
        "key": s.key,
        "kind": s.kind.as_str(),
        "name": clean_text(&s.name, 128),
        "label": s.label,
        "display_name": clean_text(s.display_name(), 128),
        "host": clean_text(&s.host, 64),
        "host_key": s.host_key,
        "local": s.local,
        "present": s.present,
        "remembered": s.remembered,
        "manual": s.manual,
        "state": state,
        "clock": snap.clocks.get(&s.key).copied().unwrap_or("unknown"),
        "warning": s.warning,
        "origin_ip": s.origin_ip.map(|i| i.to_string()),
        "last_seen_unix_ms": if s.local { None } else { s.last_seen_unix_ms },
        "packet_time_ms": s.packet_time_ms(),
        "min_rx_latency_ms": s.min_rx_latency_ms(),
        "channels": s.channels,
        "channel_info": channel_info,
        "streams": streams,
    })
}

/// `GET /api/v1/sources`.
pub fn sources_json(snap: &Snapshot) -> Value {
    Value::Array(
        snap.catalog
            .sources
            .iter()
            .map(|s| source_json(snap, s))
            .collect(),
    )
}

/// One host as JSON.
pub fn host_json(snap: &Snapshot, i: usize) -> Value {
    let h = &snap.catalog.hosts[i];
    let clock = crate::sources::host_clock(h.sources.iter().map(|&k| {
        let s = &snap.catalog.sources[k];
        (s, snap.clocks.get(&s.key).copied().unwrap_or("unknown"))
    }));
    let keys: Vec<&str> = h
        .sources
        .iter()
        .map(|&k| snap.catalog.sources[k].key.as_str())
        .collect();
    json!({
        "key": h.key,
        "label": clean_text(&h.label, 64),
        "auto_label": clean_text(&h.auto_label, 64),
        "custom_label": h.custom_label,
        "local": h.local,
        "clock": if h.local { "same" } else { clock },
        "warning": h.warning,
        "sources": keys,
    })
}

fn route_entry(snap: &Snapshot, input: u32) -> Option<Value> {
    let r = snap.config.routes.iter().find(|r| r.input == input)?;
    let st = snap.states.get(&input);
    Some(json!({
        "source": r.source,
        "channel": r.channel,
        "state": st.map(|s| s.state).unwrap_or("waiting"),
        "error": st.and_then(|s| s.error.clone()),
        "warning": st.and_then(|s| s.warning.clone()),
    }))
}

/// `GET /api/v1/routes` (and the base of mutation results).
pub fn routes_json(snap: &Snapshot) -> Value {
    let routes: Vec<Value> = snap
        .config
        .routes
        .iter()
        .map(|r| {
            let mut v = route_entry(snap, r.input).expect("route exists");
            v.as_object_mut()
                .expect("object")
                .insert("input".into(), json!(r.input));
            v
        })
        .collect();
    json!({
        "inputs": snap.config.channels.inputs,
        "config_revision": snap.config_revision,
        "routes": routes,
    })
}

fn strip_for_revision(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.remove("last_seen_unix_ms");
            m.remove("revision");
            for x in m.values_mut() {
                strip_for_revision(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(strip_for_revision),
        _ => {}
    }
}

/// FNV-1a 64 of `bytes` as 16 hex digits.
pub fn fnv_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// `GET /api/v1/matrix` (SPEC 7.8).
pub fn matrix_json(snap: &Snapshot) -> Value {
    let c = &snap.config;
    let inputs: Vec<Value> = (1..=c.channels.inputs)
        .map(|i| {
            json!({
                "input": i,
                "name": c.channel_names.input(i).unwrap_or(""),
                "route": route_entry(snap, i),
            })
        })
        .collect();
    let hosts: Vec<Value> = (0..snap.catalog.hosts.len())
        .map(|i| host_json(snap, i))
        .collect();
    let mut body = json!({
        "config_revision": snap.config_revision,
        "routing_locked": c.routing_locked,
        "allow_local_listeners": c.allow_local_listeners,
        "device_name": c.device_name,
        "rx_latency_ms": c.rx_latency_ms,
        "inputs": inputs,
        "hosts": hosts,
        "sources": sources_json(snap),
    });
    let mut stripped = body.clone();
    strip_for_revision(&mut stripped);
    let revision = fnv_hex(&serde_json::to_vec(&stripped).expect("json"));
    let mut m = Map::new();
    m.insert("revision".into(), json!(revision));
    if let Value::Object(o) = std::mem::take(&mut body) {
        m.extend(o);
    }
    Value::Object(m)
}

/// `GET /api/v1/presets`.
pub fn presets_json(snap: &Snapshot) -> Value {
    let mut list: Vec<&crate::config::Preset> = snap.config.presets.iter().collect();
    list.sort_by(|a, b| crate::natsort::cmp(&a.name, &b.name));
    let v: Vec<Value> = list
        .iter()
        .map(|p| json!({ "name": p.name, "saved_unix_ms": p.saved_unix_ms, "routes": p.routes.len() }))
        .collect();
    json!({ "presets": v })
}

/// `GET /api/v1/status` (SPEC 7.8).
pub fn status_json(engine: &Engine, snap: &Snapshot) -> Value {
    let now = snap.now_host_ns;
    let h = engine.shm.header();
    let clock = engine.clock_status();
    let c = &snap.config;
    let d = driver_view(engine, now);
    let mut tx = Vec::new();
    for send in &c.sends {
        for (i, st) in send.streams.iter().enumerate() {
            let k = i + 1;
            let range = sends::part_places(send, k);
            let n = range.len();
            let stats = snap.tx_stats.get(&st.id).copied().unwrap_or_default();
            tx.push(json!({
                "id": st.id,
                "send": send.id,
                "part": st.part,
                "name": sends::part_name(send, k),
                "enabled": send.enabled,
                "error": snap.tx_errors.get(&st.id),
                "warning": snap.tx_warnings.get(&st.id),
                "dest": snap.dests.get(&st.id).map(|d| d.to_string()).unwrap_or_default(),
                "port": st.port,
                "channels": n,
                "outputs": send.slots[range],
                "bandwidth_mbps": r1(sends::stream_mbps(n)),
                "packets": stats.packets,
                "bytes": stats.bytes,
                "underruns": stats.underruns,
                "start_silence": stats.start_silence,
                "skipped": stats.skipped,
                "send_errors": stats.send_errors,
                "late_sends": stats.late_sends,
            }));
        }
    }
    let mut rx = Vec::new();
    for sub in &snap.plan.subs {
        let st = snap.rx_stats.get(&sub.id).copied().unwrap_or_default();
        let inputs: BTreeSet<u32> = sub.map.iter().flatten().copied().collect();
        let states: Vec<&str> = inputs
            .iter()
            .filter_map(|i| snap.states.get(i).map(|s| s.state))
            .collect();
        let src = snap.catalog.get(&sub.key);
        let receiving = st.last_written_host_ns != 0
            && now.saturating_sub(st.last_written_host_ns) < 1_000_000_000;
        rx.push(json!({
            "id": sub.id,
            "source": sub.key,
            "part": sub.part,
            "name": name_from_sdp(&sub.sdp.name),
            "enabled": true,
            "error": sub.error.clone().or_else(|| snap.rx_errors.get(&sub.id).cloned()),
            "warning": src.and_then(|s| s.warning.clone()).or_else(|| {
                // A route warning of this subscription (all its routes
                // share the counters), e.g. "partly late".
                inputs
                    .iter()
                    .find_map(|i| snap.states.get(i).and_then(|s| s.warning.clone()))
            }),
            "stale": sub.stale,
            "channels": sub.sdp.channels,
            "inputs": inputs,
            "dest": sub.sdp.dest_ip.to_string(),
            "port": sub.sdp.port,
            "origin_ip": sub.sdp.origin_ip.to_string(),
            "state": routing::source_state(!sub.stale, states.into_iter()),
            "packets": st.packets,
            "bytes": st.bytes,
            "written": st.written,
            "lost": st.lost,
            "late": st.late,
            "early": st.early,
            "malformed": st.malformed,
            "foreign": st.foreign,
            "relocks": st.relocks,
            "receiving": receiving,
        }));
    }
    let mut counts = json!({ "total": c.routes.len(), "receiving": 0, "out_of_time": 0,
        "connecting": 0, "no_audio": 0, "waiting": 0, "error": 0 });
    for s in snap.states.values() {
        if let Some(n) = counts.get_mut(s.state) {
            *n = json!(n.as_u64().unwrap_or(0) + 1);
        }
    }
    // Routes the plan holds as waiting but that have no state entry.
    for r in &c.routes {
        if !snap.states.contains_key(&r.input) {
            counts["waiting"] = json!(counts["waiting"].as_u64().unwrap_or(0) + 1);
        }
    }
    let wanted = engine.info.wanted_interface(c);
    // The netwatch thread's cached list: a status poll never enumerates
    // interfaces (on macOS that is a SystemConfiguration call).
    let list = engine.netifs.get().ok();
    let interface_error = crate::netif::selection_warning(
        &engine.info.iface,
        engine.info.loopback_fallback,
        &wanted,
        list.as_ref().map(|l| l.as_slice()),
    );
    let conflict = engine
        .discovery
        .node_conflict(now)
        .map(|n| json!({ "other_ip": n.other_ip.to_string(), "other_name": n.other_name }));
    let _ = Placement::Waiting { warning: None };
    let ng = engine.netguard.get();
    json!({
        "version": ea_core::VERSION,
        "hostname": engine.info.hostname,
        "device_name": c.device_name,
        "node_id": c.node_id,
        "node_id_conflict": conflict,
        "interface": engine.info.iface.name,
        "ip": engine.info.ip.to_string(),
        "interface_error": interface_error,
        "interface_wireless": engine.info.iface.wireless,
        "engine_state": h.engine_state.load(Ordering::Acquire),
        "sample_rate": EA_SAMPLE_RATE,
        "channels_play": snap.running.outputs,
        "channels_rec": snap.running.inputs,
        "channels_configured": { "outputs": c.channels.outputs, "inputs": c.channels.inputs },
        "restart_pending": snap.restart_pending,
        "rx_latency_ms": c.rx_latency_ms,
        "playout_latency_ms": c.playout_latency_ms,
        "latency": latency_json(engine, false),
        "routing_locked": c.routing_locked,
        "allow_local_listeners": c.allow_local_listeners,
        "config_revision": snap.config_revision,
        "uptime_s": now.saturating_sub(engine.info.started_host_ns) / 1_000_000_000,
        "discovered_dropped": engine.discovery.dropped(),
        "clock": clock_json(&clock, engine.info.clock_identity),
        "igmp": crate::netguard::igmp_json(&ng, now),
        "network_check": crate::netguard::status_summary(&ng, now),
        "driver": {
            "connected": d.connected,
            "io_running": d.io_running,
            "channels_play": d.channels_play,
            "channels_rec": d.channels_rec,
            "rec_latency_frames": d.rec_latency_frames,
            "play_latency_frames": d.play_latency_frames,
            "updating": d.updating,
            "in_sync": d.in_sync,
        },
        "tx_bandwidth_mbps": r1(sends::total_mbps(c)),
        "tx": tx,
        "rx": rx,
        "routes": counts,
    })
}

fn foreign_master_json(f: &ForeignMasterInfo) -> Value {
    json!({
        "port_identity": f.port_identity,
        "gm_identity": f.gm_identity.to_dashed_hex(),
        "priority1": f.priority1,
        "clock_class": f.clock_class,
        "priority2": f.priority2,
        "ip": f.ip.map(|i| i.to_string()),
        "qualified": f.qualified,
    })
}

/// The `clock` object of `GET /api/v1/status` (SPEC 7.8).
pub fn clock_json(clock: &ClockStatus, identity: ea_core::ptp::ClockIdentity) -> Value {
    let p = &clock.stats;
    json!({
        "mode": clock.mode.as_str(),
        "role": clock.role.api_str(),
        "locked": clock.locked,
        "lock_state": clock.lock_state.api_str(),
        "ptp_enabled": clock.ptp_enabled,
        "ptp_error": clock.ptp_error,
        "identity": identity.to_dashed_hex(),
        "gm_identity": clock.gm_identity.to_dashed_hex(),
        "master_ip": clock.master_ip.map(|i| i.to_string()),
        "offset_ns": clock.offset_ns,
        "mean_path_delay_ns": clock.mean_path_delay_ns,
        "freq_ppm": (clock.freq_ppm * 1000.0).round() / 1000.0,
        "epoch": clock.epoch,
        "media_steps": clock.media_steps,
        "ptp": {
            "rx_announce": p.rx_announce,
            "rx_sync": p.rx_sync,
            "rx_follow_up": p.rx_follow_up,
            "tx_delay_req": p.tx_delay_req,
            "rx_delay_resp": p.rx_delay_resp,
            "delay_samples": p.delay_samples,
            "delay_rejected": p.delay_rejected,
            "unmatched_delay_resp": p.unmatched_delay_resp,
            "sync_samples": p.sync_samples,
            "steps": p.steps,
            "outliers_ignored": p.outliers_ignored,
            "master_changes": p.master_changes,
            "tx_sync": p.tx_sync,
            "rx_delay_req": p.rx_delay_req,
            "rx_ignored": p.rx_ignored,
            "tx_timestamp_rejected": p.tx_timestamp_rejected,
            "tx_sync_slow": p.tx_sync_slow,
            "rx_management": p.rx_management,
            "tx_management": p.tx_management,
            "management_rate_limited": p.management_rate_limited,
        },
        "rx_timestamps": clock.rx_timestamps,
        "delay_missing": clock.delay_missing,
        "sync_lost": clock.sync_lost,
        "foreign_masters": clock.foreign_masters.iter().map(foreign_master_json).collect::<Vec<_>>(),
        "other_leader": clock.leader_conflict.as_ref().map(foreign_master_json),
        "warnings": clock.warnings(),
    })
}

/// `GET /api/v1/discovered`.
pub fn discovered_json(engine: &Engine, snap: &Snapshot) -> Value {
    let now = snap.now_host_ns;
    let list: Vec<Value> = engine
        .discovery
        .list()
        .iter()
        .map(|d| {
            let mut j = d.to_json(now);
            let ident = d.stream.session_identity();
            j.source_key = snap
                .catalog
                .sources
                .iter()
                .find(|s| {
                    s.parts
                        .iter()
                        .any(|p| p.present && p.sdp.session_identity() == ident)
                })
                .map(|s| s.key.clone());
            serde_json::to_value(j).expect("json")
        })
        .collect();
    Value::Array(list)
}

/// The `qos` object of `GET /api/v1/network` (SPEC 7.8, 7.9): the profile,
/// its DSCP values, and `socket_tos`, the `IP_TOS` each open socket reports
/// (getsockopt). `socket_tos` shows the setting reached every socket; only
/// a capture shows what is on the wire.
pub fn qos_json(engine: &Engine, profile: QosProfile) -> Value {
    let t = profile.tos();
    let ptp = engine.clock.socket_tos();
    let audio: Vec<Value> = engine
        .audio_socket_tos()
        .into_iter()
        .map(|(id, tos)| json!({ "stream": id, "tos": tos }))
        .collect();
    json!({
        "profile": profile.as_str(),
        "label": profile.label(),
        "audio_dscp": qos::dscp(t.audio),
        "ptp_event_dscp": qos::dscp(t.ptp_event),
        "ptp_general_dscp": qos::dscp(t.ptp_general),
        "socket_tos": {
            "audio": audio,
            "ptp_event": ptp.event,
            "ptp_general": ptp.general,
            "ptp_event_unicast": ptp.event_unicast,
            "ptp_general_unicast": ptp.general_unicast,
        },
    })
}

/// `GET /api/v1/network` (SPEC 7.8, 7.9): the network settings, the
/// priority markings, the IGMP querier and refresh state, and the network
/// check (adapter, link, traffic, firewall, clock timing, receive stops,
/// findings). Asks the netguard thread for a fresh firewall check.
pub fn network_json(engine: &Engine) -> Value {
    let net = engine.config().network;
    let profile = QosProfile::parse(&net.qos).unwrap_or_default();
    let now = ea_core::hostclock::host_ns();
    engine.netguard.want_firewall();
    let ng = engine.netguard.get();
    let mut v = json!({
        "settings": {
            "qos": net.qos,
            "igmp_querier": net.igmp_querier,
            "igmp_refresh": net.igmp_refresh,
        },
        "qos": qos_json(engine, profile),
        "igmp": crate::netguard::igmp_json(&ng, now),
    });
    let check = crate::netguard::check_json(&ng, engine.info.ip, now, crate::config::unix_ms());
    if let (Value::Object(m), Value::Object(c)) = (&mut v, check) {
        m.extend(c);
    }
    v
}
