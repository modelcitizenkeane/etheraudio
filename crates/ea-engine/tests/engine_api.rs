// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! HTTP API behaviour of a running engine (SPEC 7).

mod common;

use std::time::Duration;

use common::{base_config, EngineProc};
use serde_json::{json, Value};

const SDP: &str = "v=0\r\no=- 42 1 IN IP4 10.9.8.7\r\ns=Remote desk\r\nc=IN IP4 239.69.222.5/16\r\nt=0 0\r\nm=audio 5240 RTP/AVP 97\r\na=rtpmap:97 L16/48000/4\r\na=ptime:0.250\r\n";

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

#[test]
fn api_endpoints() {
    let mut cfg = base_config("auto");
    cfg["tx_streams"] =
        json!([{ "id": "tx-1", "name": "Main", "first_channel": 1, "channels": 8 }]);
    let mut e = EngineProc::start("api", cfg, &["--no-ptp"]);

    // --- status shape
    let st = e.get("status");
    for k in [
        "version",
        "hostname",
        "interface",
        "ip",
        "engine_state",
        "sample_rate",
        "channels_play",
        "channels_rec",
        "uptime_s",
        "clock",
        "driver",
        "tx",
        "rx",
    ] {
        assert!(st.get(k).is_some(), "status lacks {k}: {st}");
    }
    assert_eq!(st["version"], "0.0.1");
    assert_eq!(st["interface"], "lo");
    assert_eq!(st["ip"], "127.0.0.1");
    assert_eq!(st["engine_state"], 1);
    assert_eq!(st["sample_rate"], 48000);
    assert_eq!(st["channels_play"], 64);
    assert_eq!(st["channels_rec"], 64);
    for k in [
        "mode",
        "role",
        "locked",
        "gm_identity",
        "offset_ns",
        "mean_path_delay_ns",
        "epoch",
    ] {
        assert!(st["clock"].get(k).is_some(), "clock lacks {k}");
    }
    assert_eq!(st["clock"]["role"], "freerun");
    assert_eq!(st["clock"]["locked"], false);
    assert_eq!(st["clock"]["mode"], "auto");
    let gm = st["clock"]["gm_identity"].as_str().unwrap();
    assert_eq!(gm.len(), 23);
    assert_eq!(gm.matches('-').count(), 7);
    assert_eq!(
        st["driver"],
        json!({ "connected": false, "io_running": false })
    );
    let tx = &st["tx"][0];
    for k in [
        "id",
        "name",
        "enabled",
        "dest",
        "port",
        "channels",
        "first_channel",
        "packets",
        "bytes",
        "underruns",
    ] {
        assert!(tx.get(k).is_some(), "tx lacks {k}");
    }
    // Automatic multicast destination 239.69.{octet4}.{index+1}.
    assert_eq!(tx["dest"], "239.69.1.1");
    assert_eq!(tx["port"], 5004);

    // --- config GET / PUT
    let cfg = e.get("config");
    assert_eq!(cfg["version"], 1);
    assert_eq!(cfg["tx_streams"][0]["id"], "tx-1");
    let mut bad = cfg.clone();
    bad["tx_streams"][0]["channels"] = json!(9);
    let (code, v) = e.request("PUT", "config", Some(&bad));
    assert_eq!(code, 400);
    assert!(v["error"].as_str().unwrap().contains("channels"), "{v}");
    let mut bad = cfg.clone();
    bad["tx_streams"] = json!([cfg["tx_streams"][0], cfg["tx_streams"][0]]);
    let (code, v) = e.request("PUT", "config", Some(&bad));
    assert_eq!(code, 400);
    assert!(v["error"].as_str().unwrap().contains("duplicate"), "{v}");
    let mut bad = cfg.clone();
    bad["tx_streams"][0]["dest"] = json!("300.1.1.1");
    assert_eq!(e.request("PUT", "config", Some(&bad)).0, 400);
    let mut bad = cfg.clone();
    bad["tx_streams"][0]["port"] = json!(0);
    assert_eq!(e.request("PUT", "config", Some(&bad)).0, 400);
    let mut bad = cfg.clone();
    bad["rx_streams"] = json!([{ "id": "r", "first_channel": 62, "sdp": SDP }]);
    let (code, v) = e.request("PUT", "config", Some(&bad));
    assert_eq!(code, 400, "{v}");
    let (code, v) = e.request("PUT", "config", Some(&json!({ "version": "one" })));
    assert_eq!(code, 400, "{v}");
    let raw = e.raw(&format!(
        "PUT /api/v1/config HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Type: application/json\r\nContent-Length: 5\r\nConnection: close\r\n\r\n{{bad}}",
        p = e.api_port
    ));
    assert!(raw.starts_with("HTTP/1.1 400"), "{raw}");
    let mut good = cfg.clone();
    good["rx_latency_ms"] = json!(7.5);
    good["ptp"]["priority1"] = json!(200);
    let (code, v) = e.request("PUT", "config", Some(&good));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["rx_latency_ms"], 7.5);
    assert_eq!(e.get("config")["ptp"]["priority1"], 200);
    let on_disk: Value =
        serde_json::from_str(&std::fs::read_to_string(e.dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(on_disk["rx_latency_ms"], 7.5);

    // --- tx add / patch / remove
    let (code, v) = e.request(
        "POST",
        "tx",
        Some(&json!({ "name": "Aux", "first_channel": 9, "channels": 2, "dest": "239.69.77.7", "port": 5010 })),
    );
    assert_eq!(code, 201, "{v}");
    assert_eq!(v["id"], "tx-2");
    assert_eq!(v["enabled"], true);
    let sdp = v["sdp"].as_str().unwrap();
    assert!(
        sdp.contains("s=Aux\r\n") && sdp.contains("m=audio 5010 RTP/AVP 98"),
        "{sdp}"
    );
    assert!(sdp.contains("a=rtpmap:98 L24/48000/2"));
    let (code, v) = e.request(
        "POST",
        "tx",
        Some(&json!({ "first_channel": 60, "channels": 8 })),
    );
    assert_eq!(code, 400, "{v}");
    let (code, _) = e.request(
        "POST",
        "tx",
        Some(&json!({ "first_channel": 1, "channels": 9 })),
    );
    assert_eq!(code, 400);
    let (code, _) = e.request("POST", "tx", Some(&json!({ "first_channel": 1 })));
    assert_eq!(code, 400);
    let (code, v) = e.request(
        "PATCH",
        "tx/tx-2",
        Some(&json!({ "name": "Aux 2", "enabled": false })),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["name"], "Aux 2");
    assert_eq!(v["enabled"], false);
    let (code, _) = e.request("PATCH", "tx/tx-2", Some(&json!({ "channels": 0 })));
    assert_eq!(code, 400);
    let (code, _) = e.request("PATCH", "tx/nope", Some(&json!({ "name": "x" })));
    assert_eq!(code, 404);
    let st = e.get("status");
    assert_eq!(st["tx"].as_array().unwrap().len(), 2);
    assert_eq!(st["tx"][1]["enabled"], false);
    // Re-enabling after a pause restarts the stream's packet clock rather
    // than counting the pause as skipped packets.
    std::thread::sleep(Duration::from_millis(300));
    let (code, _) = e.request("PATCH", "tx/tx-2", Some(&json!({ "enabled": true })));
    assert_eq!(code, 200);
    std::thread::sleep(Duration::from_millis(200));
    let st = e.get("status");
    assert_eq!(st["tx"][1]["skipped"], 0, "{}", st["tx"][1]);
    assert!(st["tx"][1]["packets"].as_u64().unwrap() > 100);
    let (code, _) = e.request("PATCH", "tx/tx-2", Some(&json!({ "enabled": false })));
    assert_eq!(code, 200);

    // Our streams appear in /discovered as local (disabled ones do not).
    let d = e
        .wait_for(Duration::from_secs(3), |e| {
            let d = e.get("discovered");
            d.as_array()
                .unwrap()
                .iter()
                .find(|x| x["name"] == "Main" && x["local"] == true)
                .cloned()
        })
        .expect("local stream listed");
    for k in [
        "id",
        "name",
        "origin_ip",
        "dest",
        "port",
        "channels",
        "encoding",
        "sample_rate",
        "ptime_ms",
        "local",
        "last_seen_s",
        "sdp",
    ] {
        assert!(d.get(k).is_some(), "discovered lacks {k}");
    }
    assert_eq!(d["channels"], 8);
    assert_eq!(d["encoding"], "L24");
    let (code, _) = e.request("DELETE", "tx/tx-2", None);
    assert_eq!(code, 204);
    let (code, _) = e.request("DELETE", "tx/tx-2", None);
    assert_eq!(code, 404);

    // --- rx add / patch / remove
    let (code, v) = e.request(
        "POST",
        "rx",
        Some(&json!({ "first_channel": 33, "sdp": SDP })),
    );
    assert_eq!(code, 201, "{v}");
    assert_eq!(v["id"], "rx-1");
    assert_eq!(v["name"], "Remote desk");
    let (code, v) = e.request(
        "POST",
        "rx",
        Some(&json!({ "first_channel": 1, "sdp": "nonsense" })),
    );
    assert_eq!(code, 400, "{v}");
    let (code, _) = e.request("POST", "rx", Some(&json!({ "first_channel": 1 })));
    assert_eq!(code, 400);
    let (code, _) = e.request(
        "POST",
        "rx",
        Some(&json!({ "first_channel": 1, "discovered_id": "1.2.3.4-5" })),
    );
    assert_eq!(code, 404);
    let (code, _) = e.request(
        "POST",
        "rx",
        Some(&json!({ "first_channel": 62, "sdp": SDP })),
    );
    assert_eq!(code, 400, "4 channels from 62 exceed 64");
    let (code, v) = e.request(
        "POST",
        "rx",
        Some(&json!({ "first_channel": 1, "discovered_id": d["id"] })),
    );
    assert_eq!(code, 201, "{v}");
    assert_eq!(v["id"], "rx-2");
    let (code, v) = e.request(
        "PATCH",
        "rx/rx-1",
        Some(&json!({ "first_channel": 40, "name": "Desk" })),
    );
    assert_eq!(code, 200, "{v}");
    let st = e.get("status");
    let r = &st["rx"][0];
    for k in [
        "id",
        "name",
        "enabled",
        "first_channel",
        "channels",
        "source",
        "packets",
        "lost",
        "late",
        "early",
        "malformed",
        "receiving",
    ] {
        assert!(r.get(k).is_some(), "rx lacks {k}");
    }
    assert_eq!(r["first_channel"], 40);
    assert_eq!(r["channels"], 4);
    assert_eq!(r["receiving"], false);
    assert!(r["source"].as_str().unwrap().contains("10.9.8.7"));
    // rx-2 receives our own multicast stream over loopback.
    let got = e.wait_for(Duration::from_secs(3), |e| {
        let st = e.get("status");
        (st["rx"][1]["packets"].as_u64().unwrap() > 100).then_some(st)
    });
    assert!(
        got.is_some(),
        "own multicast stream not received: {}",
        e.get("status")
    );
    let (code, _) = e.request("PATCH", "rx/rx-2", Some(&json!({ "enabled": false })));
    assert_eq!(code, 200);
    let (code, _) = e.request("DELETE", "rx/rx-1", None);
    assert_eq!(code, 204);
    let (code, _) = e.request("DELETE", "rx/missing", None);
    assert_eq!(code, 404);

    // --- meters
    let m = e.get("meters");
    assert_eq!(keys(&m), vec!["play".to_string(), "rec".to_string()]);
    assert_eq!(m["play"].as_array().unwrap().len(), 64);
    assert!(m["play"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v.as_f64() == Some(-120.0)));

    // --- methods and paths
    assert_eq!(e.request("POST", "status", Some(&json!({}))).0, 405);
    assert_eq!(e.request("GET", "nothing", None).0, 404);

    // --- web UI
    let index = e.raw(&format!(
        "GET / HTTP/1.1\r\nHost: localhost:{}\r\nConnection: close\r\n\r\n",
        e.api_port
    ));
    assert!(index.starts_with("HTTP/1.1 200"), "{index}");
    assert!(index
        .to_ascii_lowercase()
        .contains("content-type: text/html"));
    for (path, ct) in [
        ("/app.js", "application/javascript"),
        ("/style.css", "text/css"),
    ] {
        let r = e.raw(&format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            e.api_port
        ));
        assert!(r.starts_with("HTTP/1.1 200"), "{path}: {r}");
        assert!(
            r.to_ascii_lowercase()
                .contains(&format!("content-type: {ct}")),
            "{path}"
        );
    }

    // --- Host / Origin / Content-Type guards
    let evil = e.raw(&format!(
        "GET /api/v1/status HTTP/1.1\r\nHost: evil.example:{}\r\nConnection: close\r\n\r\n",
        e.api_port
    ));
    assert!(evil.starts_with("HTTP/1.1 403"), "{evil}");
    let no_port =
        e.raw("GET /api/v1/status HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    assert!(no_port.starts_with("HTTP/1.1 403"), "{no_port}");
    let body = r#"{"first_channel":1,"channels":2}"#;
    let origin = e.raw(&format!(
        "POST /api/v1/tx HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nOrigin: http://evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
        p = e.api_port
    ));
    assert!(origin.starts_with("HTTP/1.1 403"), "{origin}");
    let plain = e.raw(&format!(
        "POST /api/v1/tx HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
        p = e.api_port
    ));
    assert!(plain.starts_with("HTTP/1.1 415"), "{plain}");
    let same_origin = e.raw(&format!(
        "POST /api/v1/tx HTTP/1.1\r\nHost: localhost:{p}\r\nOrigin: http://localhost:{p}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
        p = e.api_port
    ));
    assert!(same_origin.starts_with("HTTP/1.1 201"), "{same_origin}");
    assert_eq!(e.get("config")["tx_streams"].as_array().unwrap().len(), 2);

    // --- clean shutdown
    let shm = e.shm();
    let status = e.terminate();
    assert!(status.success(), "exit {status}");
    assert_eq!(
        shm.header()
            .engine_state
            .load(std::sync::atomic::Ordering::Acquire),
        0
    );
}

#[test]
fn rejects_invalid_config_file_and_args() {
    let dir = std::env::temp_dir().join(format!("ea-it-badcfg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.json");
    std::fs::write(
        &path,
        r#"{"version":1,"tx_streams":[{"id":"a","channels":12}]}"#,
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_etheraudiod"))
        .args([
            "--config",
            path.to_str().unwrap(),
            "--interface",
            "lo",
            "--shm-name",
            "/eait-bad",
            "--no-ptp",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("channels"));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_etheraudiod"))
        .arg("--bogus")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_etheraudiod"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "etheraudiod 0.0.1"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn starts_with_streams_disabled_when_a_socket_fails() {
    // Occupy a UDP port without SO_REUSEPORT so the engine cannot bind it.
    let blocker = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let port = blocker.local_addr().unwrap().port();
    let sdp = format!(
        "v=0\r\no=- 7 1 IN IP4 10.1.1.1\r\ns=Blocked\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio {port} RTP/AVP 98\r\na=rtpmap:98 L24/48000/2\r\na=ptime:1\r\n"
    );
    let mut cfg = base_config("auto");
    cfg["tx_streams"] = json!([{ "id": "tx-1", "name": "T", "first_channel": 1, "channels": 2, "dest": "127.0.0.1", "port": 5999 }]);
    cfg["rx_streams"] = json!([{ "id": "rx-1", "name": "R", "first_channel": 1, "sdp": sdp }]);
    let mut e = EngineProc::start("degraded", cfg, &["--no-ptp"]);
    let st = e.get("status");
    assert_eq!(st["rx"][0]["enabled"], false, "{st}");
    assert_eq!(st["tx"][0]["enabled"], false, "{st}");
    assert!(
        e.log().contains("starting with all streams disabled"),
        "{}",
        e.log()
    );
    // The file on disk is untouched.
    let on_disk: Value =
        serde_json::from_str(&std::fs::read_to_string(e.dir.join("config.json")).unwrap()).unwrap();
    assert_ne!(on_disk["rx_streams"][0]["enabled"], false);
    assert_eq!(on_disk["rx_streams"][0]["id"], "rx-1");
    // Once the port is free the stream can be re-enabled through the API.
    drop(blocker);
    let (code, v) = e.request("PATCH", "rx/rx-1", Some(&json!({ "enabled": true })));
    assert_eq!(code, 200, "{v}");
    assert!(e.terminate().success());
}
