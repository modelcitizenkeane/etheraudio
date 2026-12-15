// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! HTTP API integration tests (SPEC 7.8, 13.5, 13.6): every endpoint's
//! success shape and error codes, the Host/Origin/Content-Type guards, the
//! lock, `if_revision`, the UI files, the region geometry, channel count
//! changes with the engine restart, the driver report, migration of a
//! 0.0.1 config file and socket failures.

mod common;

use std::time::Duration;

use common::{base_config, driver_report, EngineProc, FakeDriver, LOOPBACK};
use serde_json::{json, Value};

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

fn has_keys(v: &Value, want: &[&str]) {
    for k in want {
        assert!(v.get(k).is_some(), "missing {k} in {v}");
    }
}

fn raw_req(e: &EngineProc, method: &str, path: &str, extra: &str, body: &str) -> String {
    e.raw(&format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
        p = e.api_port
    ))
}

const SDP: &str = "v=0\r\no=- 77 1 IN IP4 10.9.8.7\r\ns=CL5 : 1\r\ni=2 channels: Pastor, Choir\r\nc=IN IP4 239.1.2.3/32\r\nt=0 0\r\nm=audio 5004 RTP/AVP 98\r\na=rtpmap:98 L24/48000/2\r\na=ptime:1\r\na=ts-refclk:ptp=IEEE1588-2008:00-11-22-FF-FE-33-44-55:0\r\n";

#[test]
fn api_endpoints() {
    let mut cfg = base_config("auto");
    cfg["sends"] = json!([common::send_json(
        "send-1",
        "Main",
        &(1..=8).collect::<Vec<_>>(),
        &[("239.69.1.1", 5004)]
    )]);
    let mut e = EngineProc::start("api", cfg, &["--no-ptp"]);

    // --- status
    let st = e.get("status");
    has_keys(
        &st,
        &[
            "version",
            "hostname",
            "device_name",
            "node_id",
            "node_id_conflict",
            "interface",
            "ip",
            "interface_error",
            "interface_wireless",
            "engine_state",
            "sample_rate",
            "channels_play",
            "channels_rec",
            "channels_configured",
            "restart_pending",
            "rx_latency_ms",
            "playout_latency_ms",
            "latency",
            "routing_locked",
            "config_revision",
            "uptime_s",
            "discovered_dropped",
            "clock",
            "igmp",
            "network_check",
            "driver",
            "tx_bandwidth_mbps",
            "tx",
            "rx",
            "routes",
        ],
    );
    assert_eq!(st["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(st["channels_play"], 64);
    assert_eq!(
        st["latency"],
        json!({ "input_frames": 240, "output_frames": 240, "safety_offset_frames": 48 })
    );
    assert_eq!(st["tx_bandwidth_mbps"], 9.6);
    has_keys(
        &st["tx"][0],
        &[
            "id",
            "send",
            "part",
            "name",
            "enabled",
            "error",
            "warning",
            "dest",
            "port",
            "channels",
            "outputs",
            "bandwidth_mbps",
            "packets",
            "bytes",
            "underruns",
            "start_silence",
            "skipped",
            "send_errors",
            "late_sends",
        ],
    );
    assert_eq!(st["tx"][0]["name"], "Main 1-8");
    assert_eq!(st["driver"]["connected"], false);
    assert_eq!(
        keys(&st["routes"]),
        [
            "connecting",
            "error",
            "no_audio",
            "out_of_time",
            "receiving",
            "total",
            "waiting"
        ]
    );
    let node = st["node_id"].as_str().unwrap().to_owned();
    let local = format!("ea-{node}-send-1");
    let rev0 = st["config_revision"].as_str().unwrap().to_owned();
    assert!(rev0.ends_with("-0"), "{rev0}");

    // --- device
    let d = e.get("device");
    has_keys(
        &d,
        &[
            "outputs",
            "inputs",
            "running",
            "restart_pending",
            "rx_latency_ms",
            "playout_latency_ms",
            "latency",
            "core_audio",
            "warning",
            "limits",
        ],
    );
    assert_eq!(d["latency"]["input_ms"], 6.0);
    assert_eq!(d["limits"]["channels_max"], 256);
    for (body, msg) in [
        (
            json!({ "rx_latency_ms": 0.1 }),
            "The receive buffer must be between 0.25 and 100 ms.",
        ),
        (
            json!({ "playout_latency_ms": 101 }),
            "The delay at the receiving device must be between 0 and 100 ms.",
        ),
    ] {
        let (code, v) = e.request("PUT", "device/latency", Some(&body));
        assert_eq!((code, v["error"].as_str().unwrap()), (400, msg));
    }
    assert_eq!(e.request("PUT", "device/latency", Some(&json!({}))).0, 400);
    let (code, d) = e.request(
        "PUT",
        "device/latency",
        Some(&json!({ "playout_latency_ms": 10 })),
    );
    assert_eq!(code, 200, "{d}");
    assert_eq!(d["latency"]["output_frames"], 480);
    assert_eq!(d["warning"], Value::Null);
    assert_eq!(
        e.request(
            "PUT",
            "device/channels",
            Some(&json!({ "outputs": 0, "inputs": 8 }))
        )
        .0,
        400
    );
    let (code, d) = e.request(
        "PUT",
        "device/channels",
        Some(&json!({ "outputs": 64, "inputs": 64 })),
    );
    assert_eq!(
        (code, &d["restart_pending"]),
        (200, &json!(false)),
        "unchanged: no restart"
    );

    // --- channel names
    let (code, n) = e.request(
        "PUT",
        "channel-names",
        Some(&json!({ "outputs": { "1": "Kick", "2": "Snare" }, "inputs": { "9": "FOH L" } })),
    );
    assert_eq!(code, 200, "{n}");
    assert_eq!(n["outputs"]["2"], "Snare");
    let (code, n) = e.request(
        "PUT",
        "channel-names",
        Some(&json!({ "outputs": { "2": "" } })),
    );
    assert_eq!(code, 200);
    assert_eq!(n["outputs"], json!({ "1": "Kick" }));
    assert_eq!(
        e.request(
            "PUT",
            "channel-names",
            Some(&json!({ "inputs": { "65": "x" } }))
        )
        .0,
        400
    );
    assert_eq!(e.get("channel-names")["inputs"]["9"], "FOH L");

    // --- sends
    let (code, s) = e.request(
        "POST",
        "sends",
        Some(&json!({ "name": "Stage Mix", "outputs": "1-20" })),
    );
    assert_eq!(code, 201, "{s}");
    has_keys(
        &s,
        &[
            "id",
            "name",
            "enabled",
            "channels_per_stream",
            "port",
            "slots",
            "outputs",
            "channel_count",
            "empty_places",
            "bandwidth_mbps",
            "local_source_key",
            "streams",
        ],
    );
    assert_eq!(s["id"], "send-2");
    assert_eq!(s["outputs"], "1-20");
    assert_eq!(s["streams"].as_array().unwrap().len(), 3);
    assert_eq!(s["streams"][2]["name"], "Stage Mix 17-24");
    assert_eq!(s["streams"][2]["channels"], 4);
    has_keys(
        &s["streams"][0],
        &[
            "part",
            "id",
            "name",
            "custom_name",
            "first",
            "channels",
            "dest",
            "port",
            "outputs",
            "outputs_text",
            "bandwidth_mbps",
            "sdp",
            "packets",
            "underruns",
            "start_silence",
            "skipped",
            "send_errors",
            "late_sends",
            "error",
            "warning",
        ],
    );
    let sdp0 = s["streams"][0]["sdp"].as_str().unwrap().to_owned();
    assert!(sdp0.contains("a=x-etheraudio-group:send-2 1 1"), "{sdp0}");
    assert!(sdp0.contains("a=x-etheraudio-labels:Kick|"), "{sdp0}");
    let dests: Vec<Value> = s["streams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["dest"].clone())
        .collect();
    assert_eq!(
        e.request(
            "POST",
            "sends",
            Some(&json!({ "name": "stage mix", "outputs": [1] }))
        )
        .0,
        400
    );
    assert_eq!(
        e.request(
            "POST",
            "sends",
            Some(&json!({ "name": "X", "outputs": "65" }))
        )
        .0,
        400
    );
    assert_eq!(
        e.request(
            "POST",
            "sends",
            Some(&json!({ "name": "X", "outputs": [1], "bogus": 1 }))
        )
        .0,
        400
    );
    // add, remove, place, rename.
    let (code, s) = e.request(
        "PATCH",
        "sends/send-2",
        Some(&json!({ "remove_outputs": [3], "add_outputs": "21-24" })),
    );
    assert_eq!(code, 200, "{s}");
    assert_eq!(s["empty_places"], json!([3]));
    assert_eq!(s["channel_count"], 23);
    let d2: Vec<Value> = s["streams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["dest"].clone())
        .collect();
    assert_eq!(&d2[..3], &dests[..], "addresses never move");
    assert_eq!(s["streams"][0]["outputs_text"], "1-2, 4-8");
    let (code, v) = e.request(
        "PATCH",
        "sends/send-2",
        Some(&json!({ "place": [{ "position": 4, "output": 40 }] })),
    );
    assert_eq!(code, 400);
    assert_eq!(v["error"], "Place 4 of Stage Mix already carries output 4.");
    let (code, s) = e.request(
        "PATCH",
        "sends/send-2",
        Some(&json!({ "place": [{ "position": 3, "output": 40 }] })),
    );
    assert_eq!((code, &s["empty_places"]), (200, &json!([])));
    assert_eq!(
        e.request(
            "PATCH",
            "sends/send-2",
            Some(&json!({ "slots": [1], "add_outputs": [2] }))
        )
        .0,
        400
    );
    let (code, s) = e.request(
        "PATCH",
        "sends/send-2/streams/1",
        Some(&json!({ "name": "Front" })),
    );
    assert_eq!((code, &s["streams"][0]["name"]), (200, &json!("Front")));
    let (code, s) = e.request(
        "PATCH",
        "sends/send-2/streams/1",
        Some(&json!({ "name": null })),
    );
    assert_eq!(
        (code, &s["streams"][0]["custom_name"]),
        (200, &json!(false))
    );
    assert_eq!(
        e.request(
            "PATCH",
            "sends/send-2/streams/9",
            Some(&json!({ "port": 6000 }))
        )
        .0,
        404
    );
    let (code, v) = e.request(
        "PATCH",
        "sends/send-2/streams/1",
        Some(&json!({ "dest": "239.69.1.1" })),
    );
    assert_eq!(code, 400, "{v}");
    assert!(v["error"]
        .as_str()
        .unwrap()
        .contains("Another stream already sends to 239.69.1.1:5004."));
    let (code, s) = e.request("POST", "sends/send-2/compact", None);
    assert_eq!(code, 200, "{s}");
    assert_eq!(e.get("sends/send-2")["name"], "Stage Mix");
    let all = e.get("sends");
    assert_eq!(all["sends"].as_array().unwrap().len(), 2);
    assert!(all["total_bandwidth_mbps"].as_f64().unwrap() > 38.0);
    assert_eq!(e.request("GET", "sends/nope", None).0, 404);

    // --- sources
    let (code, src) = e.request("POST", "sources", Some(&json!({ "sdp": SDP })));
    assert_eq!(code, 201, "{src}");
    has_keys(
        &src,
        &[
            "key",
            "kind",
            "name",
            "label",
            "display_name",
            "host",
            "host_key",
            "local",
            "present",
            "remembered",
            "manual",
            "state",
            "clock",
            "warning",
            "origin_ip",
            "last_seen_unix_ms",
            "packet_time_ms",
            "min_rx_latency_ms",
            "channels",
            "channel_info",
            "streams",
        ],
    );
    assert_eq!(
        src["channel_info"][1],
        json!({ "channel": 2, "label": "Choir", "label_source": "sender", "unused": false, "available": true })
    );
    assert_eq!(src["min_rx_latency_ms"], 3.0);
    assert_eq!(src["state"], "waiting");
    let key = src["key"].as_str().unwrap().to_owned();
    assert_eq!(
        e.request("POST", "sources", Some(&json!({ "sdp": "garbage" })))
            .0,
        400
    );
    let (code, src) = e.request(
        "PATCH",
        &format!("sources/{key}"),
        Some(&json!({ "label": "Desk", "channel_labels": { "1": "Pulpit" } })),
    );
    assert_eq!(code, 200, "{src}");
    assert_eq!(src["display_name"], "Desk");
    assert_eq!(src["channel_info"][0]["label"], "Pulpit");
    assert_eq!(src["channel_info"][0]["label_source"], "user");
    assert_eq!(
        e.request(
            "PATCH",
            "sources/aes67-nope",
            Some(&json!({ "label": "x" }))
        )
        .0,
        404
    );
    let srcs = e.get("sources");
    assert_eq!(srcs[0]["key"], local, "this Mac first");
    // hosts
    let host_key = srcs
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["key"] == key.as_str())
        .unwrap()["host_key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(host_key, "ip-10.9.8.7");
    let (code, h) = e.request(
        "PATCH",
        &format!("hosts/{host_key}"),
        Some(&json!({ "label": "Yamaha CL5 (FOH)" })),
    );
    assert_eq!(code, 200, "{h}");
    assert_eq!(
        (h["label"].as_str(), h["custom_label"].as_bool()),
        (Some("Yamaha CL5 (FOH)"), Some(true))
    );
    let (code, v) = e.request("PATCH", "hosts/local", Some(&json!({ "label": "x" })));
    assert_eq!(
        (code, v["error"].as_str().unwrap()),
        (400, "Change this Mac's name in Settings.")
    );
    assert_eq!(
        e.request("PATCH", "hosts/ip-1.1.1.1", Some(&json!({ "label": "x" })))
            .0,
        404
    );

    // --- routes
    let rev = e.get("routes")["config_revision"].clone();
    let (code, r) = e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "if_revision": rev, "ops": [
            { "op": "map", "source": local, "first_input": 1 },
            { "op": "set", "input": 64, "source": key, "channel": 2 },
            { "op": "map", "source": key, "first_input": 63, "count": 5 },
        ]})),
    );
    assert_eq!(code, 200, "{r}");
    has_keys(
        &r,
        &[
            "inputs",
            "config_revision",
            "routes",
            "changed",
            "before",
            "mapped",
            "notes",
        ],
    );
    assert_eq!(r["changed"], 10);
    assert_eq!(r["notes"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(
        r["mapped"][1],
        json!({ "source": key, "first_channel": 1, "first_input": 63, "count": 2 })
    );
    has_keys(
        &r["routes"][0],
        &["input", "source", "channel", "state", "error", "warning"],
    );
    // A stale revision is refused and nothing is applied.
    let (code, v) = e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "if_revision": rev, "ops": [{ "op": "clear_all" }] })),
    );
    assert_eq!(code, 409, "{v}");
    assert!(v["error"]
        .as_str()
        .unwrap()
        .starts_with("Routing was changed somewhere else"));
    assert_eq!(v["config_revision"], r["config_revision"]);
    assert_eq!(e.get("routes")["routes"].as_array().unwrap().len(), 10);
    let (code, v) = e.request("POST", "routes/batch", Some(&json!({ "ops": [{ "op": "clear_all" }, { "op": "set", "input": 1, "source": "x", "channel": 1 }] })));
    assert_eq!(
        (code, v["error"].as_str().unwrap()),
        (400, "ops[1]: no source \"x\"")
    );
    assert_eq!(
        e.get("routes")["routes"].as_array().unwrap().len(),
        10,
        "all or nothing"
    );
    let (code, v) = e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [{ "op": "set", "input": 300, "source": key, "channel": 1 }] })),
    );
    assert_eq!(
        (code, v["error"].as_str().unwrap()),
        (
            400,
            "ops[0]: Input 300 does not exist. This Mac has 64 inputs."
        )
    );
    let (code, r) = e.request(
        "PUT",
        "routes",
        Some(&json!({ "routes": [{ "input": 5, "source": key, "channel": 1 }] })),
    );
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["routes"].as_array().unwrap().len(), 1);
    assert_eq!(r["before"].as_array().unwrap().len(), 10);
    assert_eq!(e.get("routes")["routes"][0]["state"], "waiting");

    // --- matrix
    let m = e.get("matrix");
    has_keys(
        &m,
        &[
            "revision",
            "config_revision",
            "routing_locked",
            "device_name",
            "rx_latency_ms",
            "inputs",
            "hosts",
            "sources",
        ],
    );
    assert_eq!(m["inputs"].as_array().unwrap().len(), 64);
    assert_eq!(m["inputs"][8]["name"], "FOH L");
    assert_eq!(m["inputs"][4]["route"]["source"], key.as_str());
    assert_eq!(m["hosts"][0]["label"], "This Mac (test-mac)");
    // Two calls 1.1 s apart with nothing changed give the same revision.
    // Engines of other tests running at the same time announce streams on
    // this loopback (new sources are a real change), so a few tries.
    let stable = (0..5).any(|_| {
        let a = e.get("matrix");
        std::thread::sleep(Duration::from_millis(1100));
        e.get("matrix")["revision"] == a["revision"]
    });
    assert!(stable, "matrix revision changed without a change");
    let m = e.get("matrix");
    e.request(
        "PUT",
        "channel-names",
        Some(&json!({ "inputs": { "5": "Lectern" } })),
    );
    assert_ne!(e.get("matrix")["revision"], m["revision"]);

    // --- presets
    let (code, p) = e.request("POST", "presets", Some(&json!({ "name": "Sunday" })));
    assert_eq!((code, &p["routes"]), (201, &json!(1)));
    assert_eq!(
        e.request("POST", "presets", Some(&json!({ "name": "sunday" })))
            .0,
        409
    );
    assert_eq!(
        e.request(
            "POST",
            "presets",
            Some(&json!({ "name": "sunday", "replace": true }))
        )
        .0,
        201
    );
    e.request("POST", "routes/batch", Some(&json!({ "ops": [{ "op": "clear_all" }, { "op": "set", "input": 7, "source": local, "channel": 2 }] })));
    let (code, dry) = e.request(
        "POST",
        "presets/Sunday/apply",
        Some(&json!({ "dry_run": true })),
    );
    assert_eq!(code, 200, "{dry}");
    assert_eq!(
        (dry["added"].as_u64(), dry["removed"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(
        e.get("routes")["routes"][0]["input"],
        7,
        "dry run changes nothing"
    );
    let (code, ap) = e.request("POST", "presets/Sunday/apply", None);
    assert_eq!(code, 200, "{ap}");
    assert_eq!(ap["before"].as_array().unwrap().len(), 2);
    assert_eq!(e.get("routes")["routes"][0]["input"], 5);
    assert_eq!(
        e.get("presets")["presets"][0],
        json!({ "name": "sunday", "saved_unix_ms": e.get("presets")["presets"][0]["saved_unix_ms"], "routes": 1 })
    );
    assert_eq!(e.request("POST", "presets/none/apply", None).0, 404);

    // --- lock: 423 for everything that changes audio
    let (code, l) = e.request("PUT", "lock", Some(&json!({ "locked": true })));
    assert_eq!((code, l), (200, json!({ "locked": true })));
    let cfg_now = e.get("config");
    for (m, p, b) in [
        ("PUT", "config", cfg_now.clone()),
        (
            "PUT",
            "device/channels",
            json!({ "outputs": 8, "inputs": 8 }),
        ),
        ("PUT", "device/latency", json!({ "rx_latency_ms": 10 })),
        ("POST", "sends", json!({ "name": "L", "outputs": [1] })),
        ("PATCH", "sends/send-2", json!({ "enabled": false })),
        ("POST", "sends/send-2/compact", json!({})),
        ("PATCH", "sends/send-2/streams/1", json!({ "port": 6000 })),
        ("DELETE", "sends/send-2", json!({})),
        ("POST", "sources", json!({ "sdp": SDP })),
        ("DELETE", &format!("sources/{key}"), json!({})),
        ("PUT", "routes", json!({ "routes": [] })),
        ("POST", "routes/batch", json!({ "ops": [] })),
        ("POST", "presets/Sunday/apply", json!({})),
        ("POST", "node-id/regenerate", json!({ "confirm": true })),
    ] {
        let (code, v) = e.request(m, p, Some(&b));
        assert_eq!(code, 423, "{m} {p}: {v}");
        assert_eq!(
            v["error"],
            "Routing is locked. Unlock it in Settings or from the EtherAudio menu."
        );
    }
    // Still allowed while locked.
    assert_eq!(
        e.request(
            "PUT",
            "channel-names",
            Some(&json!({ "inputs": { "6": "x" } }))
        )
        .0,
        200
    );
    assert_eq!(
        e.request(
            "PATCH",
            &format!("hosts/{host_key}"),
            Some(&json!({ "label": null }))
        )
        .0,
        200
    );
    assert_eq!(
        e.request(
            "PATCH",
            &format!("sources/{key}"),
            Some(&json!({ "label": null }))
        )
        .0,
        200
    );
    assert_eq!(
        e.request("POST", "presets", Some(&json!({ "name": "Locked" })))
            .0,
        201
    );
    assert_eq!(e.request("DELETE", "presets/Locked", None).0, 204);
    assert_eq!(e.get("lock"), json!({ "locked": true }));
    assert_eq!(
        e.request("PUT", "lock", Some(&json!({ "locked": false })))
            .0,
        200
    );

    // --- node id
    assert_eq!(
        e.request("POST", "node-id/regenerate", Some(&json!({}))).0,
        400
    );
    e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [{ "op": "set", "input": 9, "source": local, "channel": 1 }] })),
    );
    let (code, v) = e.request(
        "POST",
        "node-id/regenerate",
        Some(&json!({ "confirm": true })),
    );
    assert_eq!(code, 200, "{v}");
    let new_node = v["node_id"].as_str().unwrap();
    assert_ne!(new_node, node);
    let r9 = e.get("routes")["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["input"] == 9)
        .unwrap()
        .clone();
    assert_eq!(r9["source"], format!("ea-{new_node}-send-1"));
    let mut c = e.get("config");
    c["node_id"] = json!("0000000000000000");
    assert_eq!(
        e.request("PUT", "config", Some(&c)).0,
        400,
        "node_id is not changed by PUT"
    );

    // --- config: a 0.0.1 body is migrated and keeps this Mac's identity
    let node_now = e.get("status")["node_id"].clone();
    let v1 = json!({ "version": 1, "device_name": "Old", "api": { "bind": format!("127.0.0.1:{}", e.api_port) },
        "interface": LOOPBACK, "tx_streams": [{ "id": "tx-1", "name": "Old 1-8", "first_channel": 1,
        "channels": 8, "dest": "239.69.50.1", "port": 5004 }], "rx_streams": [] });
    let (code, v) = e.request("PUT", "config", Some(&v1));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["version"], 2);
    assert_eq!(v["node_id"], node_now);
    assert_eq!(v["sends"][0]["id"], "tx-1");
    let mut c = e.get("config");
    assert_eq!(c["version"], 2);
    c["device_name"] = json!("Booth");
    let (code, v) = e.request("PUT", "config", Some(&c));
    assert_eq!((code, &v["device_name"]), (200, &json!("Booth")));
    c["bogus"] = json!(1);
    assert_eq!(e.request("PUT", "config", Some(&c)).0, 400, "unknown field");
    let mut c = e.get("config");
    c["api"]["bind"] = json!("127.0.0.1:47999");
    assert_eq!(e.request("PUT", "config", Some(&c)).0, 400);

    // --- delete send with local routes
    e.request("POST", "routes/batch", Some(&json!({ "ops": [{ "op": "set", "input": 9, "source": format!("ea-{}-tx-1", node_now.as_str().unwrap()), "channel": 1 }] })));
    let (code, v) = e.request("DELETE", "sends/tx-1", None);
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["removed_routes"], 1);
    assert_eq!(v["before"][0]["input"], 9);
    assert_eq!(e.request("DELETE", "sends/tx-1", None).0, 404);

    // --- discovered, meters, removed endpoints, methods
    assert!(e.get("discovered").is_array());
    let m = e.get("meters");
    assert_eq!(m["play"].as_array().unwrap().len(), 64);
    assert_eq!(m["rec"].as_array().unwrap().len(), 64);
    for p in ["tx", "rx", "tx/tx-1", "rx/x"] {
        let (code, v) = e.request("GET", p, None);
        assert_eq!(code, 410, "{p}");
        assert_eq!(
            v["error"],
            "This endpoint was removed in 0.0.2. Use /api/v1/sends and /api/v1/routes."
        );
    }
    assert_eq!(e.request("POST", "status", Some(&json!({}))).0, 405);
    assert_eq!(e.request("DELETE", "routes", None).0, 405);
    assert_eq!(e.request("GET", "nothing", None).0, 404);

    // --- web UI: exactly the listed files with their types and headers
    for (path, ct) in [
        ("/", "text/html; charset=utf-8"),
        ("/index.html", "text/html; charset=utf-8"),
        ("/app.js", "text/javascript; charset=utf-8"),
        ("/matrix.js", "text/javascript; charset=utf-8"),
        ("/style.css", "text/css; charset=utf-8"),
        ("/brand/brand.css", "text/css; charset=utf-8"),
        ("/brand/wordmark.svg", "image/svg+xml; charset=utf-8"),
        ("/brand/symbol-32.png", "image/png"),
        ("/brand/symbol-64.png", "image/png"),
        ("/brand/symbol-128.png", "image/png"),
    ] {
        let r = raw_req(&e, "GET", path, "", "");
        assert!(r.starts_with("HTTP/1.1 200"), "{path}: {r}");
        let lower = r.to_ascii_lowercase();
        assert!(lower.contains(&format!("content-type: {ct}")), "{path}");
        assert!(lower.contains("content-security-policy: default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'"), "{path}");
        assert!(
            lower.contains("x-frame-options: deny")
                && lower.contains("cache-control: no-store")
                && lower.contains("x-content-type-options: nosniff")
        );
    }
    assert!(raw_req(&e, "GET", "/brand/other.png", "", "").starts_with("HTTP/1.1 404"));
    assert!(raw_req(&e, "GET", "/test/e2e-real.js", "", "").starts_with("HTTP/1.1 404"));

    // --- Host / Origin / Content-Type guards on mutating endpoints
    let evil = e.raw(&format!(
        "GET /api/v1/status HTTP/1.1\r\nHost: evil.example:{}\r\nConnection: close\r\n\r\n",
        e.api_port
    ));
    assert!(evil.starts_with("HTTP/1.1 403"), "{evil}");
    let body = r#"{"ops":[]}"#;
    for path in [
        "/api/v1/routes/batch",
        "/api/v1/presets",
        "/api/v1/lock",
        "/api/v1/sends",
    ] {
        let r = raw_req(
            &e,
            "POST",
            path,
            "Origin: http://evil.example\r\nContent-Type: application/json\r\n",
            body,
        );
        assert!(r.starts_with("HTTP/1.1 403"), "{path}: {r}");
        let r = raw_req(&e, "POST", path, "Content-Type: text/plain\r\n", body);
        assert!(r.starts_with("HTTP/1.1 415"), "{path}: {r}");
    }
    let ok = raw_req(
        &e,
        "POST",
        "/api/v1/routes/batch",
        &format!(
            "Origin: http://localhost:{}\r\nContent-Type: application/json\r\n",
            e.api_port
        ),
        body,
    );
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    // Percent-decoded keys and names with dots.
    let (code, v) = e.request(
        "POST",
        "sends",
        Some(&json!({ "name": "Pct", "outputs": [1] })),
    );
    assert_eq!(code, 201, "{v}");
    let enc = v["id"].as_str().unwrap().replace('-', "%2D");
    assert_eq!(e.get(&format!("sends/{enc}"))["name"], "Pct");

    let shm = e.shm();
    assert!(e.terminate().success());
    assert_eq!(
        shm.header()
            .engine_state
            .load(std::sync::atomic::Ordering::Acquire),
        0
    );
}

/// R2: one PATCH that removes the trailing outputs and adds new ones (what
/// the Send dialog sends for "1-8" edited to "1-4, 9-12") keeps the vacated
/// places silent instead of refilling them with the new outputs.
#[test]
fn send_edit_never_refills_vacated_places() {
    let mut cfg = base_config("auto");
    cfg["sends"] = json!([common::send_json(
        "send-1",
        "foh",
        &(1..=8).collect::<Vec<_>>(),
        &[("239.69.1.1", 5004)]
    )]);
    let e = EngineProc::start("r2", cfg, &["--no-ptp"]);
    let (code, s) = e.request(
        "PATCH",
        "sends/send-1",
        Some(&json!({ "remove_outputs": "5-8", "add_outputs": "9-12" })),
    );
    assert_eq!(code, 200, "{s}");
    assert_eq!(
        s["slots"],
        json!([1, 2, 3, 4, null, null, null, null, 9, 10, 11, 12])
    );
    assert_eq!(s["empty_places"], json!([5, 6, 7, 8]));
    let streams = s["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2, "{s}");
    assert_eq!(streams[0]["dest"], "239.69.1.1");
    assert_eq!(streams[0]["outputs_text"], "1-4");
    assert_eq!(streams[1]["name"], "foh 9-16");
}

#[test]
fn region_geometry_and_driver_report() {
    let mut cfg = base_config("auto");
    cfg["channels"] = json!({ "outputs": 8, "inputs": 4 });
    let e = EngineProc::start("geom", cfg, &["--no-ptp"]);
    let shm = e.shm();
    let h = shm.header();
    assert_eq!(
        h.total_size.load(std::sync::atomic::Ordering::Relaxed),
        790_528
    );
    assert_eq!(shm.view().geometry(), (8, 4));
    let st = e.get("status");
    assert_eq!(
        (st["channels_play"].as_u64(), st["channels_rec"].as_u64()),
        (Some(8), Some(4))
    );
    let m = e.get("meters");
    assert_eq!(m["play"].as_array().unwrap().len(), 8);
    assert_eq!(m["rec"].as_array().unwrap().len(), 4);
    assert_eq!(e.get("matrix")["inputs"].as_array().unwrap().len(), 4);
    // A driver that reports the region's settings is in sync; one with a
    // change pending is updating.
    driver_report(&shm, 8, 4, 240, 240, false);
    let d = e.get("status")["driver"].clone();
    assert_eq!(
        d,
        json!({ "connected": true, "io_running": false, "channels_play": 8,
        "channels_rec": 4, "rec_latency_frames": 240, "play_latency_frames": 240,
        "updating": false, "in_sync": true })
    );
    driver_report(&shm, 8, 4, 240, 240, true);
    let d = e.get("status")["driver"].clone();
    assert_eq!(
        (d["updating"].as_bool(), d["in_sync"].as_bool()),
        (Some(true), Some(false))
    );
    // A latency change makes the driver out of step until it reports it.
    driver_report(&shm, 8, 4, 240, 240, false);
    e.request(
        "PUT",
        "device/latency",
        Some(&json!({ "rx_latency_ms": 10 })),
    );
    assert_eq!(h.rec_latency_frames(), 480);
    let dev = e.get("device");
    assert_eq!(dev["core_audio"]["in_sync"], false);
    assert_eq!(dev["core_audio"]["input_latency_frames"], 240);
    driver_report(&shm, 8, 4, 480, 240, false);
    assert_eq!(e.get("device")["core_audio"]["in_sync"], true);
}

#[test]
fn channel_count_change_restarts_the_engine() {
    let mut cfg = base_config("auto");
    cfg["sends"] = json!([common::send_json(
        "send-1",
        "Main",
        &(1..=16).collect::<Vec<_>>(),
        &[("239.69.1.1", 5004), ("239.69.1.2", 5004)]
    )]);
    cfg["channel_names"] = json!({ "outputs": { "12": "Sax" }, "inputs": {} });
    let mut e = EngineProc::start("chans", cfg, &["--no-ptp"]);
    let node = e.get("status")["node_id"].as_str().unwrap().to_owned();
    let local = format!("ea-{node}-send-1");
    e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [
        { "op": "set", "input": 40, "source": local, "channel": 1 },
        { "op": "set", "input": 2, "source": local, "channel": 2 }] })),
    );
    let (code, v) = e.request(
        "PUT",
        "device/channels",
        Some(&json!({ "outputs": 10, "inputs": 32 })),
    );
    assert_eq!(code, 409, "{v}");
    assert_eq!(
        v["error"],
        "Some routes and sends use channels that would no longer exist."
    );
    assert_eq!(v["conflicts"]["routes"], json!([40]));
    assert_eq!(
        v["conflicts"]["send_outputs"],
        json!([{ "send": "send-1", "outputs": [11, 12, 13, 14, 15, 16] }])
    );
    assert_eq!(
        v["conflicts"]["names"],
        json!({ "outputs": 1, "inputs": 0 })
    );
    assert_eq!(e.get("status")["restart_pending"], false);
    let (code, d) = e.request(
        "PUT",
        "device/channels",
        Some(&json!({ "outputs": 10, "inputs": 32, "prune": true })),
    );
    assert_eq!(code, 200, "{d}");
    assert_eq!(d["restart_pending"], true);
    assert_eq!(
        (d["outputs"].as_u64(), d["running"]["outputs"].as_u64()),
        (Some(10), Some(64))
    );
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(e.dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["channels"], json!({ "outputs": 10, "inputs": 32 }));
    assert_eq!(saved["routes"].as_array().unwrap().len(), 1);
    assert_eq!(saved["sends"][0]["slots"].as_array().unwrap().len(), 10);
    assert_eq!(saved["channel_names"]["outputs"], json!({}));
    // The engine exits non-zero about 500 ms later (launchd restarts it).
    let st = e
        .wait_exit(Duration::from_secs(5))
        .unwrap_or_else(|| panic!("no restart:\n{}", e.log()));
    assert_eq!(st.code(), Some(1));
    assert!(
        e.log().contains(
            "channel counts changed; exiting so the engine restarts with 10 outputs and 32 inputs"
        ),
        "{}",
        e.log()
    );
}

/// The owner's verified 0.0.1 loop (TX outputs 1-8 multicast, RX of its
/// own stream on inputs 9-16) as a 0.0.1 config file: after migration the
/// routes come from "This Mac" and are receiving.
#[test]
fn migrated_0_0_1_loop_keeps_receiving() {
    let port = common::free_udp_port();
    let sid = ea_core::sdp::session_id_for("tx-1");
    let sdp = format!(
        "v=0\r\no=- {sid} 1 IN IP4 127.0.0.1\r\ns=box 1-8\r\nc=IN IP4 239.69.88.1/16\r\nt=0 0\r\n\
         m=audio {port} RTP/AVP 98\r\nc=IN IP4 239.69.88.1/16\r\na=rtpmap:98 L24/48000/8\r\n\
         a=framecount:48\r\na=ptime:1\r\na=mediaclk:direct=0\r\na=recvonly\r\n\
         a=source-filter: incl IN IP4 239.69.88.1 127.0.0.1\r\n"
    );
    let v1 = json!({
        "version": 1, "device_name": "EtherAudio", "interface": LOOPBACK, "rx_latency_ms": 5.0,
        "ptp": { "mode": "auto", "domain": 0, "priority1": 250, "priority2": 250 },
        "tx_streams": [{ "id": "tx-1", "name": "box 1-8", "enabled": true, "first_channel": 1,
                         "channels": 8, "dest": "239.69.88.1", "port": port }],
        "rx_streams": [{ "id": "rx-1", "name": "loop", "enabled": true, "first_channel": 9, "sdp": sdp }]
    });
    let e = EngineProc::start("migrate", v1, &["--no-ptp"]);
    assert!(e.dir.join("config.json.v1-backup").exists());
    let c = e.get("config");
    assert_eq!(c["version"], 2);
    assert_eq!(c["sends"][0]["streams"][0]["name"], "box 1-8");
    assert_eq!(c["sources"], json!([]));
    let node = c["node_id"].as_str().unwrap();
    let routes = c["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 8);
    assert_eq!(
        routes[0],
        json!({ "input": 9, "source": format!("ea-{node}-tx-1"), "channel": 1 })
    );
    let _driver = FakeDriver::start(&e.shm_name, |t, ch, _| common::noise(t, ch as u64));
    let got = e.wait_for(Duration::from_secs(8), |e| {
        let r = e.get("routes");
        r["routes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["state"] == "receiving")
            .then_some(r)
    });
    assert!(got.is_some(), "{}", e.get("routes"));
    assert_eq!(e.get("matrix")["sources"][0]["display_name"], "box");
}

#[test]
fn invalid_config_file_is_moved_aside_and_args_checked() {
    let dir = std::env::temp_dir().join(format!("ea-it-badcfg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.json");
    let bad = r#"{"version":2,"channels":{"outputs":300,"inputs":2}}"#;
    std::fs::write(&path, bad).unwrap();
    let api_port = common::free_tcp_port();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_etheraudiod"))
        .args([
            "--config",
            path.to_str().unwrap(),
            "--interface",
            LOOPBACK,
            "--shm-name",
            &format!("/eait-bad-{}", std::process::id()),
            "--api-bind",
            &format!("127.0.0.1:{api_port}"),
            "--no-ptp",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(2))
        .build();
    let t0 = std::time::Instant::now();
    let status: Value = loop {
        if let Ok(r) = agent
            .get(&format!("http://127.0.0.1:{api_port}/api/v1/status"))
            .call()
        {
            break r.into_json().unwrap();
        }
        assert!(child.try_wait().unwrap().is_none(), "engine exited");
        assert!(t0.elapsed() < Duration::from_secs(10), "API never came up");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        status["tx"].as_array().unwrap().len(),
        1,
        "initial config with send-1"
    );
    let moved: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("config.json.bad-"))
        .collect();
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert_eq!(std::fs::read_to_string(dir.join(&moved[0])).unwrap(), bad);
    // SAFETY: signalling our child process.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("between 1 and 256"));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_etheraudiod"))
        .arg("--bogus")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    // A non-127.0.0.1 API address is refused as a usage error (exit 2)
    // before anything binds, so this works on macOS, whose lo0 has no
    // 127.0.0.2.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_etheraudiod"))
        .args(["--api-bind", "127.0.0.2:47815"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("must be 127.0.0.1:PORT"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_etheraudiod"))
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("etheraudiod {}", env!("CARGO_PKG_VERSION"))
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn routes_show_socket_errors_and_recover() {
    // Occupy a UDP port without SO_REUSEPORT so the engine cannot bind it:
    // only that subscription is affected and it is retried.
    let blocker = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let port = blocker.local_addr().unwrap().port();
    let sdp = format!(
        "v=0\r\no=- 7 1 IN IP4 10.1.1.1\r\ns=Blocked\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {port} RTP/AVP 98\r\na=rtpmap:98 L24/48000/2\r\na=ptime:1\r\n"
    );
    let mut cfg = base_config("auto");
    cfg["sends"] = json!([common::send_json(
        "send-1",
        "T",
        &[1, 2],
        &[("127.0.0.1", 5999)]
    )]);
    let mut e = EngineProc::start("degraded", cfg, &["--no-ptp"]);
    let (code, s) = e.request("POST", "sources", Some(&json!({ "sdp": sdp })));
    assert_eq!(code, 201, "{s}");
    let key = s["key"].as_str().unwrap();
    e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [{ "op": "set", "input": 1, "source": key, "channel": 1 }] })),
    );
    let r = &e.get("routes")["routes"][0];
    assert_eq!(r["state"], "error", "{r}");
    assert!(
        r["error"].as_str().unwrap().contains(&port.to_string()),
        "{r}"
    );
    std::thread::sleep(Duration::from_millis(300));
    let st = e.get("status");
    assert!(st["tx"][0]["packets"].as_u64().unwrap() > 50, "{st}");
    // Unicast only: no multicast audio for the IGMP querier (SPEC 7.9).
    let g = e.wait_for(Duration::from_secs(5), |e| {
        let g = e.get("status")["igmp"].clone();
        (g["querier"]["state"] != "starting").then_some(g)
    });
    assert_eq!(g.unwrap()["multicast_audio"], false);
    drop(blocker);
    let ok = e.wait_for(Duration::from_secs(12), |e| {
        (e.get("routes")["routes"][0]["state"] != "error").then_some(())
    });
    assert!(ok.is_some(), "never recovered:\n{}", e.log());
    assert!(e.terminate().success());
}

#[test]
fn auto_destinations_are_resolved_once() {
    let mut e = EngineProc::start("autodest", base_config("auto"), &["--no-ptp"]);
    let on_disk = |e: &EngineProc| -> Value {
        serde_json::from_str(&std::fs::read_to_string(e.dir.join("config.json")).unwrap()).unwrap()
    };
    for (name, outs) in [("A", "1-2"), ("B", "3-4")] {
        let (code, v) = e.request(
            "POST",
            "sends",
            Some(&json!({ "name": name, "outputs": outs })),
        );
        assert_eq!(code, 201, "{v}");
    }
    // Other engines of this test run announce groups on the same
    // loopback (SAP), which automatic addresses avoid: check the rules,
    // not fixed numbers.
    let d = on_disk(&e);
    let a = d["sends"][0]["streams"][0]["dest"]
        .as_str()
        .unwrap()
        .to_owned();
    let b = d["sends"][1]["streams"][0]["dest"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        a.starts_with("239.69.1.") && b.starts_with("239.69.1.") && a != b,
        "{d}"
    );
    assert_eq!(e.request("DELETE", "sends/send-1", None).0, 200);
    assert_eq!(
        e.get("sends/send-2")["streams"][0]["dest"],
        b.as_str(),
        "never moves"
    );
    assert_eq!(on_disk(&e)["retired_streams"][0]["dest"], a.as_str());
    // A new send does not get the retired address of the deleted one.
    let (code, v) = e.request(
        "POST",
        "sends",
        Some(&json!({ "name": "C", "outputs": [5] })),
    );
    assert_eq!(code, 201, "{v}");
    assert_eq!(v["id"], "send-3");
    let c = v["streams"][0]["dest"].as_str().unwrap();
    assert!(c != a && c != b, "{v}");
    assert!(e.terminate().success());
}

/// Changing `interface` through the API makes netwatch restart the engine
/// (exit status 1) when the new name is an available interface, unless
/// `--interface` overrides the config.
#[test]
fn interface_change_through_api_restarts_engine() {
    let mut e = EngineProc::start_opts("ifchange", base_config("auto"), &["--no-ptp"], false);
    let mut pinned = EngineProc::start("ifpinned", base_config("auto"), &["--no-ptp"]);
    let list = e.get("interfaces");
    let list = list.as_array().expect("array");
    let lo = list
        .iter()
        .find(|i| i["name"] == LOOPBACK)
        .unwrap_or_else(|| panic!("no lo in {list:?}"));
    assert_eq!(lo["selected"], true);
    assert_eq!(e.get("status")["interface_error"], Value::Null);
    assert_eq!(e.request("POST", "interfaces", None).0, 405);
    let Some(other) = list
        .iter()
        .find(|i| i["loopback"] == false && i["up"] == true)
        .and_then(|i| i["name"].as_str())
        .map(str::to_owned)
    else {
        eprintln!("no non-loopback IPv4 interface here; skipping the restart check");
        return;
    };
    for p in [&e, &pinned] {
        let mut c = p.get("config");
        c["interface"] = json!(other);
        let (code, v) = p.request("PUT", "config", Some(&c));
        assert_eq!(code, 200, "{v}");
    }
    let st = e
        .wait_exit(Duration::from_secs(12))
        .unwrap_or_else(|| panic!("engine did not restart:\n{}", e.log()));
    assert_eq!(st.code(), Some(1), "{}", e.log());
    assert!(pinned.wait_exit(Duration::from_millis(3500)).is_none());
    let st = pinned.get("status");
    assert_eq!(st["interface"], LOOPBACK);
    assert_eq!(st["interface_error"], Value::Null, "{st}");
    assert!(pinned.terminate().success());
}

/// SPEC 7.9, 13.6: the backup IGMP querier and membership refresh on a
/// test engine. Raw IGMP sockets need root, so a test engine takes the
/// fallback: a plain reason in `status.igmp`, one warning in the log, no
/// crash. The groups EtherAudio would keep alive and the settings are
/// still visible, and the settings apply without a restart.
#[test]
fn igmp_status_and_settings() {
    // SAFETY: plain getter.
    let root = unsafe { libc::geteuid() } == 0;
    let mut cfg = base_config("auto");
    cfg["sends"] = json!([common::send_json(
        "send-1",
        "Main",
        &[1, 2],
        &[("239.69.251.1", common::free_udp_port())]
    )]);
    let mut e = EngineProc::start("igmp", cfg, &["--no-ptp"]);
    let igmp = |e: &EngineProc| e.get("status")["igmp"].clone();
    let g = e
        .wait_for(Duration::from_secs(5), |e| {
            let g = igmp(e);
            (g["querier"]["state"] != "starting").then_some(g)
        })
        .expect("netguard never published");
    assert_eq!(g["querier"]["state"], "off", "{g}");
    assert_eq!(g["querier"]["mode"], "auto");
    assert_eq!(g["querier"]["off_reason"], "loopback", "{g}");
    assert_eq!(g["querier"]["interval_s"], 60);
    assert_eq!(g["refresh"]["state"], "loopback", "{g}");
    assert_eq!(g["multicast_audio"], true, "{g}");
    assert_eq!(g["queries_heard"], 0);
    assert!(g["link"].is_object());
    if !root {
        assert_eq!(g["raw_socket"], "unavailable", "{g}");
        assert!(
            g["raw_socket_error"]
                .as_str()
                .unwrap()
                .contains("system service"),
            "{g}"
        );
        assert_eq!(g["router_alert"], false);
        let warnings = e
            .log()
            .lines()
            .filter(|l| l.contains("WARN") && l.contains("igmp:"))
            .count();
        assert_eq!(warnings, 1, "{}", e.log());
    }
    // SAP joined 239.255.255.255; no PTP group with --no-ptp.
    assert_eq!(g["refresh"]["groups"], json!(["239.255.255.255"]), "{g}");

    // A routed multicast source adds its group.
    let port = common::free_udp_port();
    let sdp = format!(
        "v=0\r\no=- 9 1 IN IP4 10.1.1.9\r\ns=Desk\r\nc=IN IP4 239.69.251.9/32\r\nt=0 0\r\nm=audio {port} RTP/AVP 98\r\na=rtpmap:98 L24/48000/2\r\na=ptime:1\r\n"
    );
    let (code, s) = e.request("POST", "sources", Some(&json!({ "sdp": sdp })));
    assert_eq!(code, 201, "{s}");
    let key = s["key"].as_str().unwrap();
    let (code, r) = e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [{ "op": "set", "input": 1, "source": key, "channel": 1 }] })),
    );
    assert_eq!(code, 200, "{r}");
    let groups = e.wait_for(Duration::from_secs(5), |e| {
        let g = igmp(e)["refresh"]["groups"].clone();
        (g.as_array().unwrap().len() == 2).then_some(g)
    });
    assert_eq!(
        groups,
        Some(json!(["239.69.251.9", "239.255.255.255"])),
        "{}",
        e.log()
    );

    // Settings: saved, validated, applied live (same process).
    let uptime = e.get("status")["uptime_s"].as_u64().unwrap();
    let (code, mut c) = e.request("GET", "config", None);
    assert_eq!(code, 200);
    assert_eq!(
        c["network"],
        json!({ "qos": "aes67", "igmp_querier": "auto", "igmp_refresh": true })
    );
    c["network"]["igmp_querier"] = json!("off");
    c["network"]["igmp_refresh"] = json!(false);
    let (code, r) = e.request("PUT", "config", Some(&c));
    assert_eq!(code, 200, "{r}");
    let g = e
        .wait_for(Duration::from_secs(5), |e| {
            let g = igmp(e);
            (g["querier"]["mode"] == "off").then_some(g)
        })
        .expect("setting not applied");
    assert_eq!(g["querier"]["off_reason"], "setting", "{g}");
    assert_eq!(g["refresh"]["state"], "off", "{g}");
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(e.dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["network"]["igmp_querier"], "off");
    assert!(e.get("status")["uptime_s"].as_u64().unwrap() >= uptime);
    let mut bad = c.clone();
    bad["network"]["igmp_querier"] = json!("always");
    let (code, r) = e.request("PUT", "config", Some(&bad));
    assert_eq!(code, 400, "{r}");
    assert!(
        r.to_string()
            .contains("network.igmp_querier must be auto, off or on"),
        "{r}"
    );
    let mut bad = c.clone();
    bad["network"]["foo"] = json!(1);
    let (code, r) = e.request("PUT", "config", Some(&bad));
    assert_eq!(code, 400, "{r}");
    assert!(r.to_string().contains("network.foo"), "{r}");
    assert!(e.terminate().success());
}

/// SPEC 5, 6, 7.9, 13.6: the priority markings (`network.qos`) apply live
/// to every audio and clock socket of a running engine, including the
/// interface pair, sockets created later (a new send, a new destination)
/// and without a restart. Read back with getsockopt(IP_TOS) by the engine
/// (`socket_tos`): the sockets' setting, not a capture of the wire. PTP
/// runs on test ports, never 319/320.
#[test]
fn qos_markings_apply_live() {
    let ports = format!("{},{}", common::free_udp_port(), common::free_udp_port());
    let mut cfg = base_config("auto");
    cfg["ptp"]["unicast_replies"] = json!(true);
    cfg["sends"] = json!([common::send_json(
        "send-1",
        "Main",
        &[1, 2],
        &[("239.69.252.1", common::free_udp_port())]
    )]);
    let mut e = EngineProc::start("qos", cfg, &["--test-ptp-ports", &ports]);
    let tos = |e: &EngineProc| e.get("network")["qos"]["socket_tos"].clone();
    let audio = |t: &Value| -> Vec<(String, u64)> {
        t["audio"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["stream"].as_str().unwrap().to_owned(),
                    a["tos"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    let wait_ptp = |e: &EngineProc, event: u64, general: u64| -> Value {
        e.wait_for(Duration::from_secs(5), |e| {
            let t = tos(e);
            (t["ptp_event"] == event
                && t["ptp_general"] == general
                && t["ptp_event_unicast"] == event
                && t["ptp_general_unicast"] == general)
                .then_some(t)
        })
        .unwrap_or_else(|| {
            panic!(
                "PTP markings not {event}/{general}: {}\n{}",
                tos(e),
                e.log()
            )
        })
    };

    // Default aes67: audio AF41 (0x88), clock EF (0xB8), as 0.0.2-alpha.2 and earlier.
    let t = wait_ptp(&e, 0xB8, 0xB8);
    assert_eq!(audio(&t), [("send-1.1".to_owned(), 0x88)]);
    let n = e.get("network");
    assert_eq!(
        n["settings"],
        json!({ "qos": "aes67", "igmp_querier": "auto", "igmp_refresh": true })
    );
    assert_eq!(n["qos"]["profile"], "aes67");
    assert_eq!(
        (
            &n["qos"]["audio_dscp"],
            &n["qos"]["ptp_event_dscp"],
            &n["qos"]["ptp_general_dscp"]
        ),
        (&json!(34), &json!(46), &json!(46))
    );
    assert!(n["igmp"]["querier"].is_object(), "{n}");
    let uptime = e.get("status")["uptime_s"].as_u64().unwrap();

    // dante_cs7: audio EF, clock events CS7, general EF; live.
    let (code, r) = e.request("PUT", "network", Some(&json!({ "qos": "dante_cs7" })));
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["settings"]["qos"], "dante_cs7");
    assert_eq!(r["qos"]["ptp_event_dscp"], 56);
    assert_eq!(
        audio(&r["qos"]["socket_tos"]),
        [("send-1.1".to_owned(), 0xB8)],
        "the running stream's socket changes before the reply"
    );
    wait_ptp(&e, 0xE0, 0xB8);
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(e.dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["network"]["qos"], "dante_cs7");
    assert!(
        e.log().contains("priority markings now dante_cs7"),
        "{}",
        e.log()
    );

    // Sockets created later: a new send, and a new destination (a new
    // connected socket) for the first one.
    let mut c = e.get("config");
    c["sends"][0]["streams"][0]["dest"] = json!("239.69.252.2");
    c["sends"].as_array_mut().unwrap().push(common::send_json(
        "send-2",
        "Second",
        &[3, 4],
        &[("239.69.252.3", common::free_udp_port())],
    ));
    let (code, r) = e.request("PUT", "config", Some(&c));
    assert_eq!(code, 200, "{r}");
    assert_eq!(
        audio(&tos(&e)),
        [("send-1.1".to_owned(), 0xB8), ("send-2.1".to_owned(), 0xB8)]
    );

    // dante: clock events back to EF; then aes67 again.
    let (code, _) = e.request("PUT", "network", Some(&json!({ "qos": "dante" })));
    assert_eq!(code, 200);
    wait_ptp(&e, 0xB8, 0xB8);
    assert_eq!(audio(&tos(&e))[1].1, 0xB8);
    let (code, _) = e.request("PUT", "network", Some(&json!({ "qos": "aes67" })));
    assert_eq!(code, 200);
    assert_eq!(
        audio(&tos(&e)),
        [("send-1.1".to_owned(), 0x88), ("send-2.1".to_owned(), 0x88)]
    );
    wait_ptp(&e, 0xB8, 0xB8);

    // No restart: the same process kept running.
    assert!(e.get("status")["uptime_s"].as_u64().unwrap() >= uptime);
    assert!(e.wait_exit(Duration::from_millis(10)).is_none());

    // Refused: bad value, unknown key, nothing given. Allowed while
    // routing is locked (not a routing change).
    for (body, want) in [
        (
            json!({ "qos": "ef" }),
            "qos must be aes67, dante or dante_cs7 (got \"ef\")",
        ),
        (
            json!({ "igmp_querier": "always" }),
            "igmp_querier must be auto, off or on",
        ),
        (json!({ "qos": "dante", "foo": 1 }), "unknown field"),
        (json!({}), "Give qos, igmp_querier or igmp_refresh."),
    ] {
        let (code, r) = e.request("PUT", "network", Some(&body));
        assert_eq!(code, 400, "{body} {r}");
        assert!(r["error"].as_str().unwrap().contains(want), "{body} {r}");
    }
    assert_eq!(e.get("network")["settings"]["qos"], "aes67");
    let mut c = e.get("config");
    c["network"]["qos"] = json!("cs7");
    let (code, r) = e.request("PUT", "config", Some(&c));
    assert_eq!(code, 400, "{r}");
    assert!(r.to_string().contains("network.qos must be"), "{r}");
    let (code, _) = e.request("PUT", "lock", Some(&json!({ "locked": true })));
    assert_eq!(code, 200);
    let (code, r) = e.request(
        "PUT",
        "network",
        Some(&json!({ "qos": "dante", "igmp_querier": "off", "igmp_refresh": false })),
    );
    assert_eq!(code, 200, "{r}");
    assert_eq!(
        r["settings"],
        json!({ "qos": "dante", "igmp_querier": "off", "igmp_refresh": false })
    );
    let (code, _) = e.request("DELETE", "network", None);
    assert_eq!(code, 405);
    assert!(e.terminate().success());
}

/// SPEC 7.8, 7.9, 13.6: the network check of a loopback test engine
/// (`GET /api/v1/network`, `status.network_check`): the interface facts,
/// the firewall read without root, findings worst first in plain words,
/// and a receive stream that stops while its source is still routed.
#[test]
fn network_check_api() {
    let mut cfg = base_config("auto");
    cfg["sends"] = json!([common::send_json(
        "send-1",
        "Main",
        &[1, 2],
        &[("239.69.252.1", common::free_udp_port())]
    )]);
    let mut e = EngineProc::start("netcheck", cfg, &["--no-ptp"]);
    let n = e
        .wait_for(Duration::from_secs(8), |e| {
            let n = e.get("network");
            (!n["checked_s_ago"].is_null() && !n["firewall"].is_null()).then_some(n)
        })
        .expect("network check never ran");
    has_keys(
        &n,
        &[
            "settings",
            "qos",
            "igmp",
            "checked_s_ago",
            "interface",
            "traffic",
            "firewall",
            "ptp",
            "receive",
            "findings",
        ],
    );
    let i = &n["interface"];
    assert_eq!(i["name"], LOOPBACK, "{i}");
    assert_eq!(i["ip"], "127.0.0.1");
    assert_eq!(i["kind"], "loopback");
    assert_eq!(i["kind_text"], "Loopback (this Mac only)");
    assert!(i["speed_mbps"].is_null(), "{i}");
    assert!(i["mtu"].as_u64().unwrap() >= 1500, "{i}");
    assert!(i["usb"].is_null());
    let fw = &n["firewall"];
    assert!(
        ["off", "on", "block_all", "unknown"].contains(&fw["state"].as_str().unwrap()),
        "{fw}"
    );
    if cfg!(target_os = "macos") {
        assert_ne!(fw["state"], "unknown", "{fw}");
    }
    assert_eq!(n["ptp"]["enabled"], false);
    assert_eq!(n["receive"]["stops"], json!([]));
    let findings = n["findings"].as_array().unwrap();
    let rank = |s: &Value| match s.as_str().unwrap() {
        "ok" => 0,
        "info" => 1,
        "warn" => 2,
        "bad" => 3,
        other => panic!("severity {other}"),
    };
    for w in findings.windows(2) {
        assert!(rank(&w[0]["severity"]) >= rank(&w[1]["severity"]), "{n}");
    }
    for f in findings {
        has_keys(f, &["id", "severity", "title", "fix", "surface"]);
        assert!(!f.to_string().contains('\u{2014}'), "{f}");
    }
    let ids: Vec<&str> = findings.iter().map(|f| f["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"loopback"), "{ids:?}");
    assert!(ids.contains(&"qos_profile"), "{ids:?}");
    assert!(!ids.contains(&"querier_missing"), "{ids:?}");
    let nc = e.get("status")["network_check"].clone();
    assert_eq!(nc["state"], "checked", "{nc}");
    assert_eq!(nc["warnings"], json!([]), "{nc}");
    assert_eq!(nc["qos"], "aes67");
    assert_eq!(nc["querier"], "off");
    assert_eq!(nc["refresh"], "loopback");
    assert_eq!(e.get("status")["clock"]["ptp"]["outliers_ignored"], 0);

    // A source added by SDP, unicast to this engine, routed; 2 s of
    // packets, then nothing.
    let port = common::free_udp_port();
    let sdp = format!(
        "v=0\r\no=- 4243 1 IN IP4 127.0.0.1\r\ns=Desk\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\n\
         m=audio {port} RTP/AVP 98\r\na=rtpmap:98 L24/48000/2\r\na=ptime:1\r\n"
    );
    let (code, s) = e.request("POST", "sources", Some(&json!({ "sdp": sdp })));
    assert_eq!(code, 201, "{s}");
    let key = s["key"].as_str().unwrap();
    let (code, r) = e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [{ "op": "set", "input": 1, "source": key, "channel": 1 }] })),
    );
    assert_eq!(code, 200, "{r}");
    let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut seq = 0u16;
    let mut send_for = |d: Duration| {
        let t0 = std::time::Instant::now();
        while t0.elapsed() < d {
            let h = ea_core::rtp::RtpHeader {
                marker: false,
                payload_type: 98,
                sequence: seq,
                timestamp: u32::from(seq).wrapping_mul(48),
                ssrc: 99,
            };
            let mut out = vec![0u8; 12 + 2 * 48 * 3];
            let len = ea_core::rtp::write_packet(&h, &[0u8; 2 * 48 * 3], &mut out).unwrap();
            sock.send_to(&out[..len], ("127.0.0.1", port)).unwrap();
            seq = seq.wrapping_add(1);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    send_for(Duration::from_secs(2));
    let stop = e
        .wait_for(Duration::from_secs(6), |e| {
            let n = e.get("network");
            n["receive"]["stops"]
                .as_array()
                .and_then(|a| a.first().cloned())
        })
        .unwrap_or_else(|| panic!("no stop: {}", e.get("network")));
    assert_eq!(stop["name"], "Desk", "{stop}");
    assert!(stop["group"].is_null(), "{stop}");
    assert_eq!(stop["recovered"], false);
    assert_eq!(stop["snooping_timed"], false);
    assert!(
        stop["after_start_s"].as_u64().is_some_and(|s| s <= 3),
        "{stop}"
    );
    let n = e.get("network");
    let f = n["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == "rx_stopped")
        .cloned()
        .unwrap_or_else(|| panic!("no rx_stopped: {n}"));
    assert_eq!(f["severity"], "warn");
    assert_eq!(f["surface"], true);
    assert!(
        f["title"]
            .as_str()
            .unwrap()
            .starts_with("Audio from \"Desk\" stopped"),
        "{f}"
    );
    // Added by SDP, so never announced: the text says so.
    assert!(
        f["title"]
            .as_str()
            .unwrap()
            .ends_with("while it was still routed (its source was added by SDP)."),
        "{f}"
    );
    assert_eq!(n["receive"]["stops"][0]["added_by_sdp"], true, "{n}");
    let nc = e.get("status")["network_check"].clone();
    assert_eq!(nc["worst"], "warn", "{nc}");
    assert!(nc["warnings"][0].as_str().unwrap().contains("Desk"), "{nc}");
    // It comes back: the stop is closed.
    send_for(Duration::from_millis(1500));
    let back = e.wait_for(Duration::from_secs(4), |e| {
        let s = e.get("network")["receive"]["stops"][0].clone();
        (s["recovered"] == true).then_some(s)
    });
    assert!(back.is_some(), "{}", e.get("network"));
    assert!(e.terminate().success());
}
