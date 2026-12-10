// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! End-to-end audio over loopback: engine A transmits (unicast and
//! multicast), engine B receives; the test is the "driver" on both sides.
//!
//! A's play ring gets a 1 kHz sine on channel 3 and a deterministic noise
//! signal on channels 4 and 1. A sends channels 3-4 unicast to 127.0.0.1
//! and channel 1 to a multicast group. B subscribes (via SAP discovery when
//! available, else via A's SDP) and writes them at rec channels 10-11 and
//! 20. Because B writes each packet at `RTP timestamp + rx_latency`, B's
//! rec ring must equal A's play ring delayed by exactly 240 samples.

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{base_config, noise, sine_1k, EngineProc, FakeDriver};
use ea_core::hostclock;
use ea_core::ring::Ring;
use serde_json::{json, Value};

const LATENCY: u64 = 240; // 5 ms default

fn a_signal(t: u64, ch: usize) -> f32 {
    match ch {
        0 => noise(t, 99),
        2 => sine_1k(t),
        3 => noise(t, 0),
        _ => 0.0,
    }
}

/// Finds the delay (0..2000) at which `rec` channel `ch` matches
/// `expected`, then returns (delay, fraction of samples within 1e-5).
fn match_delay(
    rec: &Ring<'_>,
    ch: usize,
    t0: u64,
    n: u64,
    expected: impl Fn(u64) -> f32,
) -> (u64, f64) {
    let mut best = (u64::MAX, f64::MAX);
    for lag in 0..2000u64 {
        let err: f64 = (0..64)
            .map(|i| (rec.read_sample(t0 + i, ch) - expected(t0 + i - lag)).abs() as f64)
            .sum();
        if err < best.1 {
            best = (lag, err);
        }
    }
    let lag = best.0;
    let good = (0..n)
        .filter(|i| (rec.read_sample(t0 + i, ch) - expected(t0 + i - lag)).abs() < 1e-5)
        .count();
    (lag, good as f64 / n as f64)
}

fn rx_status<'a>(st: &'a Value, id: &str) -> &'a Value {
    st["rx"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("no rx {id} in {st}"))
}

#[test]
fn two_engines_unicast_and_multicast_audio() {
    let uni_port = common::free_udp_port();
    let mc_port = common::free_udp_port();
    let group = format!(
        "239.69.{}.{}",
        100 + (std::process::id() % 100),
        1 + uni_port % 250
    );

    // B first so it hears A's initial SAP announcement.
    let mut b = EngineProc::start("rx-b", base_config("auto"), &["--no-ptp"]);
    let mut cfg_a = base_config("auto");
    cfg_a["tx_streams"] = json!([
        { "id": "tx-1", "name": format!("A uni {uni_port}"), "enabled": true, "first_channel": 3,
          "channels": 2, "dest": "127.0.0.1", "port": uni_port },
        { "id": "tx-2", "name": format!("A mc {mc_port}"), "enabled": true, "first_channel": 1,
          "channels": 1, "dest": group, "port": mc_port }
    ]);
    let mut a = EngineProc::start("tx-a", cfg_a, &["--no-ptp"]);

    // Subscribe B to both streams: via SAP discovery if loopback multicast
    // delivers it, else using the SDP A lists for its own streams.
    let find = |p: &EngineProc, name: &str, local: bool| -> Option<Value> {
        p.get("discovered")
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == name && d["local"] == local)
            .cloned()
    };
    let mut via_sap = true;
    for (stream, first) in [
        (format!("A uni {uni_port}"), 10),
        (format!("A mc {mc_port}"), 20),
    ] {
        let body = match b.wait_for(Duration::from_secs(5), |b| find(b, &stream, false)) {
            Some(d) => json!({ "first_channel": first, "discovered_id": d["id"] }),
            None => {
                eprintln!("warning: {stream} not discovered via SAP on loopback; using A's SDP");
                via_sap = false;
                let d = find(&a, &stream, true).expect("A lists its own stream");
                json!({ "first_channel": first, "sdp": d["sdp"] })
            }
        };
        let (st, v) = b.request("POST", "rx", Some(&body));
        assert_eq!(st, 201, "{v}");
        assert_eq!(v["name"], stream.as_str());
    }

    let driver = FakeDriver::start(&a.shm_name, a_signal);

    // Wait for steady reception on both streams.
    let ready = b.wait_for(Duration::from_secs(10), |b| {
        let st = b.get("status");
        let ok = ["rx-1", "rx-2"].iter().all(|id| {
            let r = rx_status(&st, id);
            r["packets"].as_u64().unwrap() > 1500 && r["receiving"] == true
        });
        ok.then_some(st)
    });
    let st = ready.unwrap_or_else(|| panic!("B never received steadily: {}", b.get("status")));

    // Compare B's rec ring with A's play signal.
    let shm_b = b.shm();
    let hb = shm_b.header();
    let anchor = hb.read_clock_blocking().expect("B clock");
    let m = anchor.media_at_u64(hostclock::host_ns());
    let rec = shm_b.rec_ring();
    let t0 = m - 4000;
    let n = 3000;
    let (lag, frac) = match_delay(&rec, 10, t0, n, |t| noise(t, 0));
    assert_eq!(lag, LATENCY, "noise channel delay");
    assert!(
        frac > 0.99,
        "noise channel: only {:.3} of samples match",
        frac
    );
    let (lag_s, frac_s) = match_delay(&rec, 9, t0, n, sine_1k);
    assert_eq!(lag_s % 48, LATENCY % 48, "sine channel delay (mod period)");
    assert!(
        frac_s > 0.99,
        "sine channel: only {frac_s:.3} of samples match"
    );
    let (lag_mc, frac_mc) = match_delay(&rec, 19, t0, n, |t| noise(t, 99));
    assert_eq!(lag_mc, LATENCY, "multicast channel delay");
    assert!(frac_mc > 0.99, "multicast channel: only {frac_mc:.3} match");

    // Frequency and amplitude of the sine channel.
    let samples: Vec<f32> = (0..n).map(|i| rec.read_sample(t0 + i, 9)).collect();
    let rising = samples
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count();
    let freq = rising as f64 * 48_000.0 / n as f64;
    assert!((freq - 1000.0).abs() < 20.0, "estimated {freq} Hz");
    let peak = samples.iter().fold(0f32, |p, v| p.max(v.abs()));
    assert!((peak - 0.5).abs() < 0.01, "peak {peak}");
    // Neighbouring channels stay silent.
    for ch in [8usize, 11, 18, 20, 0] {
        assert!(
            (0..n).all(|i| rec.read_sample(t0 + i, ch) == 0.0),
            "channel {ch} not silent"
        );
    }

    // Counters.
    for id in ["rx-1", "rx-2"] {
        let r = rx_status(&st, id);
        assert_eq!(r["lost"], 0, "{r}");
        assert_eq!(r["malformed"], 0, "{r}");
        assert_eq!(r["early"], 0, "{r}");
        assert!(r["late"].as_u64().unwrap() <= 2, "{r}");
    }
    assert_eq!(rx_status(&st, "rx-1")["channels"], 2);
    assert_eq!(rx_status(&st, "rx-1")["first_channel"], 10);
    let sa = a.get("status");
    for t in sa["tx"].as_array().unwrap() {
        assert!(t["packets"].as_u64().unwrap() > 1500, "{t}");
        assert!(t["underruns"].as_u64().unwrap() <= 5, "{t}");
        assert_eq!(t["send_errors"], 0, "{t}");
    }
    assert_eq!(sa["driver"]["io_running"], true);
    assert_eq!(sa["driver"]["connected"], true);
    assert_eq!(sa["engine_state"], 1);
    assert!(hb.rec_written_until.load(Ordering::Acquire) > m);
    assert!(hb.rec_zeroed_until.load(Ordering::Acquire) >= m + 8192);

    // Meters: A play channel 3 (sine 0.5 = -6 dBFS), B rec channel 10.
    std::thread::sleep(Duration::from_millis(250));
    let ma = a.get("meters");
    let mb = b.get("meters");
    assert_eq!(ma["play"].as_array().unwrap().len(), 64);
    assert_eq!(mb["rec"].as_array().unwrap().len(), 64);
    let db = |v: &Value| v.as_f64().unwrap();
    assert!((db(&ma["play"][2]) + 6.0).abs() < 0.5, "{}", ma["play"][2]);
    assert!((db(&mb["rec"][9]) + 6.0).abs() < 0.5, "{}", mb["rec"][9]);
    assert_eq!(db(&mb["rec"][30]), -120.0);

    // Removing the receive streams stops reception.
    for id in ["rx-1", "rx-2"] {
        let (code, _) = b.request("DELETE", &format!("rx/{id}"), None);
        assert_eq!(code, 204);
    }
    assert_eq!(b.get("status")["rx"].as_array().unwrap().len(), 0);

    // Clean shutdown of A: SAP deletions reach B, shm state goes to 0.
    drop(driver);
    let shm_a = a.shm();
    let status = a.terminate();
    assert!(status.success(), "A exit status {status}");
    assert_eq!(shm_a.header().engine_state.load(Ordering::Acquire), 0);
    assert!(
        ea_core::shm::PosixShm::open(&a.shm_name).is_err(),
        "A shm name not removed"
    );
    if via_sap {
        let gone = b.wait_for(Duration::from_secs(3), |b| {
            find(b, &format!("A uni {uni_port}"), false)
                .is_none()
                .then_some(())
        });
        assert!(
            gone.is_some(),
            "B still lists A's stream after A's SAP deletion"
        );
    }
    let status = b.terminate();
    assert!(status.success(), "B exit status {status}");
    assert!(a.log().contains("stopped"));
}
