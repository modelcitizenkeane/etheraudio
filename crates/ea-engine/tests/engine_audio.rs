// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! End-to-end audio over loopback (SPEC 13.5).
//!
//! One engine with 16 outputs and 40 inputs sends "Test" (outputs 1-16,
//! two 8-channel multicast streams) and routes its own send back to its
//! inputs through the matrix API (local loopback routing): channel 3 to
//! input 40, channel 1 to inputs 2 and 3 (fan-out), channels 9-16 to
//! inputs 21-28 (map). A fake driver writes a distinct noise signal per
//! output; each routed input must carry exactly its output's signal
//! delayed by the receive buffer (240 frames), unrouted inputs silence.
//!
//! A second test checks the receive checks of SPEC 5 on a stale
//! subscription (a remembered source that is not announced): packets
//! from another sender address are ignored (`foreign`), packets of the
//! wrong size from the right address are `malformed`; the input stays
//! silent either way.

mod common;

use std::net::UdpSocket;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{base_config, noise, EngineProc, FakeDriver};
use ea_core::hostclock;
use ea_core::l24;
use ea_core::rtp::{self, RtpHeader};
use ea_core::shm::EA_RING_FRAMES;
use serde_json::{json, Value};

const LATENCY: u64 = 240; // 5 ms default
const WINDOW: u64 = 3000;
const MAX_ATTEMPTS: usize = 6;

fn out_signal(t: u64, ch: usize) -> f32 {
    noise(t, 1000 + ch as u64)
}

/// (input 0-based, output 0-based) pairs that must carry audio.
const ROUTED: [(usize, usize); 11] = [
    (39, 2),
    (1, 0),
    (2, 0),
    (20, 8),
    (21, 9),
    (22, 10),
    (23, 11),
    (24, 12),
    (25, 13),
    (26, 14),
    (27, 15),
];
/// Inputs (0-based) that must stay silent.
const SILENT: [usize; 6] = [0, 3, 19, 28, 38, 10];

fn drops(e: &EngineProc) -> u64 {
    let st = e.get("status");
    let late: u64 = st["rx"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["late"].as_u64().unwrap() + r["lost"].as_u64().unwrap())
        .sum();
    let under: u64 = st["tx"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["underruns"].as_u64().unwrap() + t["start_silence"].as_u64().unwrap())
        .sum();
    late + under
}

/// Copies `[t0, t0 + WINDOW)` of every rec channel, `t0` 4000 frames
/// before now. None if the zeroing reached the window while copying.
fn snapshot(e: &EngineProc) -> Option<(u64, Vec<Vec<f32>>)> {
    let shm = e.shm();
    let h = shm.header();
    let m = h
        .read_clock_blocking()
        .expect("clock")
        .media_at_u64(hostclock::host_ns());
    let t0 = m - 4000;
    let ring = shm.rec_ring();
    let rec: Vec<Vec<f32>> = (0..ring.channels())
        .map(|ch| (0..WINDOW).map(|i| ring.read_sample(t0 + i, ch)).collect())
        .collect();
    let zeroed = h.rec_zeroed_until.load(Ordering::Acquire);
    (zeroed <= t0 + EA_RING_FRAMES as u64).then_some((t0, rec))
}

/// Measures until one window shows every routed input carrying its
/// output's signal delayed by exactly `LATENCY`, with no drop counted.
/// A window with a counted drop (late packet on a loaded test machine,
/// see the 0.0.1 test notes) is measured again; wrong audio, a wrong
/// delay or silence nobody counted fail at once.
fn measure(e: &EngineProc, routed: &[(usize, usize)], silent: &[usize]) {
    let mut notes = Vec::new();
    for attempt in 1..=MAX_ATTEMPTS {
        let c0 = drops(e);
        std::thread::sleep(Duration::from_millis(120));
        let Some((t0, rec)) = snapshot(e) else {
            notes.push(format!("attempt {attempt}: window overwritten"));
            continue;
        };
        std::thread::sleep(Duration::from_millis(60));
        let dropped = drops(e) - c0;
        let mut mismatched = 0;
        for &(input, output) in routed {
            for (i, &v) in rec[input].iter().enumerate() {
                let t = t0 + i as u64;
                let want = out_signal(t - LATENCY, output);
                if (v - want).abs() >= 1e-5 {
                    assert_eq!(
                        v,
                        0.0,
                        "input {} at {t}: {v} instead of output {}'s {want}: wrong audio",
                        input + 1,
                        output + 1
                    );
                    mismatched += 1;
                }
            }
        }
        for &ch in silent {
            assert!(
                rec[ch].iter().all(|&v| v == 0.0),
                "input {} is not silent",
                ch + 1
            );
        }
        if mismatched == 0 {
            return;
        }
        assert!(
            dropped > 0,
            "{mismatched} samples silent although no packet was dropped"
        );
        notes.push(format!(
            "attempt {attempt}: {dropped} drops, {mismatched} silent samples"
        ));
    }
    panic!(
        "no clean window in {MAX_ATTEMPTS} attempts:\n{}",
        notes.join("\n")
    );
}

fn route_state(e: &EngineProc, input: u64) -> Value {
    let r = e.get("routes");
    r["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["input"] == input)
        .cloned()
        .unwrap_or(Value::Null)
}

fn wait_state(e: &EngineProc, input: u64, state: &str) -> Value {
    e.wait_for(Duration::from_secs(8), |e| {
        let r = route_state(e, input);
        (r["state"] == state).then_some(r)
    })
    .unwrap_or_else(|| {
        panic!(
            "input {input} never reached {state}: {}\n{}",
            route_state(e, input),
            e.get("status")
        )
    })
}

#[test]
fn local_loopback_routing_audio() {
    let port = common::free_udp_port();
    let mut cfg = base_config("auto");
    cfg["channels"] = json!({ "outputs": 16, "inputs": 40 });
    cfg["sends"] = json!([common::send_json(
        "send-1",
        "Test",
        &(1..=16).collect::<Vec<_>>(),
        &[("239.69.77.1", port), ("239.69.77.2", port)]
    )]);
    let e = EngineProc::start("loop", cfg, &["--no-ptp"]);
    let st = e.get("status");
    assert_eq!(st["channels_play"], 16);
    assert_eq!(st["channels_rec"], 40);
    let key = format!("ea-{}-send-1", st["node_id"].as_str().unwrap());
    let _driver = FakeDriver::start(&e.shm_name, |t, ch, _| out_signal(t, ch));

    let rev = e.get("routes")["config_revision"].clone();
    let (code, v) = e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "if_revision": rev, "ops": [
            { "op": "set", "input": 40, "source": key, "channel": 3 },
            { "op": "set", "input": 2, "source": key, "channel": 1 },
            { "op": "set", "input": 3, "source": key, "channel": 1 },
            { "op": "map", "source": key, "first_channel": 9, "first_input": 21, "count": 8 },
        ]})),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["changed"], 11);
    assert_eq!(v["before"].as_array().unwrap().len(), 11);
    assert!(v["before"]
        .as_array()
        .unwrap()
        .iter()
        .all(|b| b["source"].is_null()));
    assert_eq!(v["mapped"][0]["count"], 8);
    let st = e.get("status");
    assert_eq!(
        st["rx"].as_array().unwrap().len(),
        2,
        "two subscriptions: {st}"
    );

    for input in [40, 2, 21, 28] {
        wait_state(&e, input, "receiving");
    }
    measure(&e, &ROUTED, &SILENT);
    // Lost and late stay at 0 after warm-up.
    let st = e.get("status");
    for r in st["rx"].as_array().unwrap() {
        assert_eq!(r["state"], "receiving", "{r}");
        assert_eq!(r["malformed"], 0);
        assert_eq!(r["foreign"], 0);
    }
    for t in st["tx"].as_array().unwrap() {
        assert_eq!(t["underruns"], 0, "{t}");
    }
    let m = e.get("matrix");
    assert_eq!(m["inputs"].as_array().unwrap().len(), 40);
    assert_eq!(m["inputs"][39]["route"]["state"], "receiving");
    assert_eq!(m["hosts"][0]["key"], "local");
    assert_eq!(m["sources"][0]["streams"][1]["subscribed"], true);

    // Removing a route silences that input within the receive buffer.
    let (code, v) = e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [{ "op": "clear", "input": 40 }] })),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        v["before"],
        json!([{ "input": 40, "source": key, "channel": 3 }])
    );
    std::thread::sleep(Duration::from_millis(100));
    let mut silent = SILENT.to_vec();
    silent.push(39);
    measure(&e, &ROUTED[1..], &silent);

    // A 1 ms receive buffer: the API warns (Dante devices and EtherAudio
    // up to 0.0.2-alpha.2 need 3 ms), but this Mac's own send leaves
    // 0.25 ms after its timestamps (SPEC 3.4), so it still plays. A late
    // sender into a small buffer is checked in the stale subscription test.
    let (code, d) = e.request(
        "PUT",
        "device/latency",
        Some(&json!({ "rx_latency_ms": 1.0 })),
    );
    assert_eq!(code, 200, "{d}");
    assert!(d["warning"].as_str().unwrap().contains("Below 3 ms"));
    assert_eq!(d["latency"]["input_frames"], 48);
    let rx_totals = |e: &EngineProc| {
        let st = e.get("status");
        st["rx"]
            .as_array()
            .unwrap()
            .iter()
            .fold((0u64, 0u64), |(l, w), r| {
                (
                    l + r["late"].as_u64().unwrap(),
                    w + r["written"].as_u64().unwrap(),
                )
            })
    };
    std::thread::sleep(Duration::from_millis(300));
    let (late0, written0) = rx_totals(&e);
    std::thread::sleep(Duration::from_millis(2200));
    let (late1, written1) = rx_totals(&e);
    eprintln!(
        "1 ms receive buffer, own send on loopback: {} written, {} late",
        written1 - written0,
        late1 - late0
    );
    let r = route_state(&e, 2);
    assert_eq!(r["state"], "receiving", "{r}\n{}", e.get("status"));
    // SPEC 3.4: plays this Mac's own send with no late packets. A busy
    // Mac running other tests may delay a single packet, so allow under
    // 0.5 %, and no "partly late" warning (over 2 %).
    let (late, written) = (late1 - late0, written1 - written0);
    assert!(written > 1000, "only {written} packets written in 2.2 s");
    assert!(
        late * 200 <= written,
        "{late} late packets for {written} written"
    );
    assert_eq!(r["warning"], Value::Null, "{r}");
    let (code, _) = e.request(
        "PUT",
        "device/latency",
        Some(&json!({ "rx_latency_ms": 5.0 })),
    );
    assert_eq!(code, 200);
    wait_state(&e, 2, "receiving");
}

/// An RTP packet with `channels` L24 channels of `frames` frames.
fn packet(seq: u16, ts: u32, ssrc: u32, channels: usize, frames: usize) -> Vec<u8> {
    let samples = vec![0.25f32; channels * frames];
    let mut payload = vec![0u8; samples.len() * 3];
    l24::encode_l24(&samples, &mut payload).unwrap();
    let h = RtpHeader {
        marker: false,
        payload_type: 98,
        sequence: seq,
        timestamp: ts,
        ssrc,
    };
    let mut out = vec![0u8; 12 + payload.len()];
    let n = rtp::write_packet(&h, &payload, &mut out).unwrap();
    out.truncate(n);
    out
}

#[test]
fn stale_subscription_rejects_foreign_and_malformed_packets() {
    let port = common::free_udp_port();
    let mut cfg = base_config("auto");
    cfg["channels"] = json!({ "outputs": 8, "inputs": 8 });
    // The remembered sender is 127.0.0.9 so that a second loopback address
    // (127.0.0.1) can play the foreign sender. Linux routes all of
    // 127.0.0.0/8 to lo; macOS lo0 only has 127.0.0.1 unless an alias was
    // added (`sudo ifconfig lo0 alias 127.0.0.9`). Without it the sender is
    // 127.0.0.1 (its own ephemeral port) and the foreign-address part is
    // skipped; rx.rs unit tests cover the origin filter on every platform.
    let sender_ip = match UdpSocket::bind("127.0.0.9:0") {
        Ok(_) => "127.0.0.9",
        Err(err) => {
            eprintln!(
                "note: cannot bind 127.0.0.9 ({err}); skipping the foreign-address part of \
                 this test (macOS: sudo ifconfig lo0 alias 127.0.0.9 to run it)"
            );
            "127.0.0.1"
        }
    };
    let foreign_check = sender_ip != "127.0.0.1";
    let e = EngineProc::start("stale", cfg, &["--no-ptp"]);
    // An 8-channel source remembered from an SDP, not announced (stale):
    // origin `sender_ip`, unicast to us.
    let sdp = format!(
        "v=0\r\no=- 4242 1 IN IP4 {sender_ip}\r\ns=Desk\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\n\
         m=audio {port} RTP/AVP 98\r\na=rtpmap:98 L24/48000/8\r\na=ptime:1\r\na=framecount:48\r\n"
    );
    let (code, s) = e.request(
        "POST",
        "sources",
        Some(&json!({ "sdp": sdp, "label": "Old desk" })),
    );
    assert_eq!(code, 201, "{s}");
    assert_eq!(s["manual"], true);
    assert_eq!(s["present"], false);
    assert_eq!(s["display_name"], "Old desk");
    let key = s["key"].as_str().unwrap().to_owned();
    let (code, v) = e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [{ "op": "set", "input": 1, "source": key, "channel": 1 }] })),
    );
    assert_eq!(code, 200, "{v}");
    let st = e.get("status");
    assert_eq!(st["rx"][0]["stale"], true, "{st}");
    assert_eq!(st["rx"][0]["state"], "waiting");

    let shm = e.shm();
    let h = shm.header();
    let now_ts = || {
        h.read_clock_blocking()
            .unwrap()
            .media_at_u64(hostclock::host_ns()) as u32
    };
    // A 2-channel sender from another address (127.0.0.1): foreign.
    if foreign_check {
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        for i in 0..20u16 {
            let p = packet(i, now_ts().wrapping_sub(48), 7, 2, 48);
            other.send_to(&p, ("127.0.0.1", port)).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    // From the right address but 2-channel packets: malformed.
    let right = UdpSocket::bind((sender_ip, 0)).unwrap();
    for i in 0..20u16 {
        let p = packet(i, now_ts().wrapping_sub(48), 8, 2, 48);
        right.send_to(&p, ("127.0.0.1", port)).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(100));
    let st = e.get("status");
    let r = &st["rx"][0];
    assert_eq!(r["foreign"], if foreign_check { 20 } else { 0 }, "{r}");
    assert_eq!(r["malformed"], 20, "{r}");
    assert_eq!(r["written"], 0, "{r}");
    let ring = shm.rec_ring();
    let m = h
        .read_clock_blocking()
        .unwrap()
        .media_at_u64(hostclock::host_ns());
    for t in m - 4000..m + 200 {
        assert_eq!(ring.read_sample(t, 0), 0.0, "input 1 not silent at {t}");
    }
    // The right packets from the right sender are received.
    for i in 0..200u16 {
        let p = packet(100 + i, now_ts().wrapping_sub(48), 9, 8, 48);
        right.send_to(&p, ("127.0.0.1", port)).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    let r = &e.get("status")["rx"][0];
    assert!(r["written"].as_u64().unwrap() > 150, "{r}");
    assert_eq!(route_state(&e, 1)["state"], "receiving");
    // A receive buffer below the source's minimum: a sender whose packets
    // leave 2 ms after their timestamp (a Dante-like sender that waits for
    // the packet, plus a 1 ms wake) into a 1 ms buffer. Every packet is
    // late; the route is out of time and says why.
    let (code, d) = e.request(
        "PUT",
        "device/latency",
        Some(&json!({ "rx_latency_ms": 1.0 })),
    );
    assert_eq!(code, 200, "{d}");
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let mut i = 0u16;
    let r = loop {
        let p = packet(300 + i, now_ts().wrapping_sub(96), 9, 8, 48);
        right.send_to(&p, ("127.0.0.1", port)).unwrap();
        std::thread::sleep(Duration::from_millis(1));
        i = i.wrapping_add(1);
        if i % 100 == 0 {
            let r = route_state(&e, 1);
            if r["state"] == "out_of_time" {
                break r;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "never out of time: {r}\n{}",
                e.get("status")
            );
        }
    };
    assert_eq!(
        r["error"],
        "Receive buffer too small for this source (needs at least 3 ms)."
    );
    assert!(e.get("status")["rx"][0]["late"].as_u64().unwrap() >= 100);
    // Forgetting the source removes its route.
    let (code, v) = e.request("DELETE", &format!("sources/{key}"), None);
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["before"][0]["input"], 1);
    assert_eq!(e.get("routes")["routes"], json!([]));
}

/// Two Macs: A sends "Band" (16 outputs, two parts, with output names);
/// B discovers it through SAP as one EtherAudio source with A's channel
/// names under A's device name, routes it 1:1 and receives audio.
#[test]
fn two_engines_etheraudio_source() {
    let port = common::free_udp_port();
    let mut cfg_a = base_config("auto");
    cfg_a["device_name"] = json!("mac-a");
    cfg_a["channels"] = json!({ "outputs": 16, "inputs": 2 });
    // Both engines run on one host: macOS hands multicast to another local
    // process only through loopback, which is off unless allowed.
    cfg_a["allow_local_listeners"] = json!(true);
    cfg_a["channel_names"] = json!({ "outputs": { "10": "Snare" }, "inputs": {} });
    cfg_a["sends"] = json!([common::send_json(
        "send-1",
        "Band",
        &(1..=16).collect::<Vec<_>>(),
        &[("239.69.78.1", port), ("239.69.78.2", port)]
    )]);
    let mut cfg_b = base_config("auto");
    cfg_b["device_name"] = json!("mac-b");
    cfg_b["channels"] = json!({ "outputs": 2, "inputs": 32 });
    // B first, so it hears A's first announcements (the next ones come
    // 30 s later).
    let b = EngineProc::start("two-b", cfg_b, &["--no-ptp"]);
    let a = EngineProc::start("two-a", cfg_a, &["--no-ptp"]);
    let _driver = FakeDriver::start(&a.shm_name, |t, ch, _| out_signal(t, ch));
    let node_a = a.get("status")["node_id"].as_str().unwrap().to_owned();
    let key = format!("ea-{node_a}-send-1");
    let find = |e: &EngineProc| -> Option<Value> {
        let srcs = e.get("sources");
        srcs.as_array()?
            .iter()
            .find(|s| s["key"] == key.as_str() && s["channels"] == 16)
            .cloned()
    };
    let src = match b.wait_for(Duration::from_secs(12), find) {
        Some(s) => s,
        None => {
            // No SAP on this loopback: give B A's SDPs by hand.
            eprintln!("note: SAP not received on loopback; adding A's SDPs to B by hand");
            for st in a.get("sends/send-1")["streams"].as_array().unwrap() {
                let (code, v) = b.request("POST", "sources", Some(&json!({ "sdp": st["sdp"] })));
                assert_eq!(code, 201, "{v}");
            }
            find(&b).unwrap_or_else(|| panic!("{}", b.get("sources")))
        }
    };
    assert_eq!(src["kind"], "etheraudio");
    assert_eq!(src["name"], "Band");
    assert_eq!(src["host"], "mac-a");
    assert_eq!(src["host_key"], format!("ea-{node_a}"));
    assert_eq!(src["channel_info"][9]["label"], "Snare");
    assert_eq!(src["streams"].as_array().unwrap().len(), 2);
    let (code, v) = b.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [{ "op": "map", "source": key, "first_input": 1 }] })),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["changed"], 16);
    for input in [1, 16] {
        wait_state(&b, input, "receiving");
    }
    let m = b.get("matrix");
    let host = m["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["key"] == format!("ea-{node_a}"))
        .unwrap()
        .clone();
    assert_eq!(host["label"], "mac-a");
    // Audio arrives on the routed inputs, nothing on the others.
    std::thread::sleep(Duration::from_millis(200));
    let (_, rec) = snapshot(&b).expect("snapshot");
    for (ch, r) in rec.iter().enumerate().take(32) {
        let routed = ch < 16;
        assert_eq!(
            r.iter().any(|&v| v != 0.0),
            routed,
            "input {}: routed {routed}",
            ch + 1
        );
    }
    // Remembered by routing.
    assert_eq!(b.get("config")["sources"][0]["key"], key.as_str());
}
