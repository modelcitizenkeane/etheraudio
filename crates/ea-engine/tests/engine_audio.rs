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
use ea_core::shm::EA_RING_FRAMES;
use serde_json::{json, Value};

const LATENCY: u64 = 240; // 5 ms default

/// Samples compared per measurement.
const WINDOW: u64 = 3000;
/// Measurement attempts before giving up (see `measure`).
const MAX_ATTEMPTS: usize = 6;

fn a_signal(t: u64, ch: usize) -> f32 {
    match ch {
        0 => noise(t, 99),
        2 => sine_1k(t),
        3 => noise(t, 0),
        _ => 0.0,
    }
}

/// B rec channels the test checks (0-based): (channel, expected signal,
/// exact delay expected; false = only modulo the 48-sample sine period).
type Expect = (usize, fn(u64) -> f32, bool);
const CHECKED: [Expect; 3] = [(10, noise0, true), (9, sine_1k, false), (19, noise99, true)];
/// Rec channels (0-based) next to the checked ones that must stay silent.
const SILENT: [usize; 5] = [8, 11, 18, 20, 0];

fn noise0(t: u64) -> f32 {
    noise(t, 0)
}
fn noise99(t: u64) -> f32 {
    noise(t, 99)
}

/// The delay (0..2000) at which `rec` (samples from media time `t0`)
/// matches `expected`. Scored on three 64-sample blocks (start, middle,
/// end), taking each lag's best block, so one dropped packet cannot hide
/// the true delay.
fn best_lag(rec: &[f32], t0: u64, expected: fn(u64) -> f32) -> u64 {
    let n = rec.len();
    let blocks = [0, n / 2, n - 64];
    let mut best = (u64::MAX, f64::MAX);
    for lag in 0..2000u64 {
        let score = blocks
            .iter()
            .map(|&b| {
                (b..b + 64)
                    .map(|i| (rec[i] - expected(t0 + i as u64 - lag)).abs() as f64)
                    .sum::<f64>()
            })
            .fold(f64::MAX, f64::min);
        if score < best.1 {
            best = (lag, score);
        }
    }
    best.0
}

/// Counters that account for audio legitimately missing at B: packets B
/// dropped as late (both streams) plus packets A sent partly silent
/// because the play window was short (underruns).
fn drop_counters(a: &EngineProc, b: &EngineProc) -> u64 {
    let late: u64 = b.get("status")["rx"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["late"].as_u64().unwrap())
        .sum();
    let under: u64 = a.get("status")["tx"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["underruns"].as_u64().unwrap())
        .sum();
    late + under
}

/// One clean measurement of B's rec ring.
struct Measurement {
    t0: u64,
    /// Rec samples `[t0, t0 + WINDOW)` per channel 0..64.
    rec: Vec<Vec<f32>>,
    attempts: usize,
}

/// Copies `[t0, t0 + WINDOW)` of every rec channel of B, where `t0` is
/// 4000 samples (83 ms) before now: long written, not yet re-zeroed.
/// None if B's zeroing reached the window while copying (the test thread
/// stalled for most of a ring lap).
fn snapshot(b: &EngineProc) -> Option<(u64, Vec<Vec<f32>>)> {
    let shm = b.shm();
    let h = shm.header();
    let m = h
        .read_clock_blocking()
        .expect("B clock")
        .media_at_u64(hostclock::host_ns());
    let t0 = m - 4000;
    let ring = shm.rec_ring();
    let rec: Vec<Vec<f32>> = (0..64)
        .map(|ch| (0..WINDOW).map(|i| ring.read_sample(t0 + i, ch)).collect())
        .collect();
    let zeroed = h.rec_zeroed_until.load(Ordering::Acquire);
    (zeroed <= t0 + EA_RING_FRAMES as u64).then_some((t0, rec))
}

/// Measures until one window of B's rec ring is exactly A's signal delayed
/// by `LATENCY` while no drop was counted.
///
/// Why retry: in this test both engines, the fake driver and the test run
/// as ordinary processes on a shared (often virtualised) machine. The
/// 5 ms receive latency leaves about 3 ms for the tx thread to wake, send
/// and the rx thread to wake; on a loaded VM, even SCHED_FIFO threads see
/// occasional wake-up stalls of 4-12 ms (hypervisor steal), and then a
/// few packets arrive late at B and are rightly dropped (counted in
/// `late`), leaving one packet of silence. That is correct engine
/// behaviour, so a window in which such a drop was counted is measured
/// again. What is never excused: a mismatch that is not silence (wrong
/// or misplaced audio), silence that no counter accounts for, a wrong
/// delay, or no clean window at all in `MAX_ATTEMPTS` tries.
fn measure(a: &EngineProc, b: &EngineProc) -> Measurement {
    let mut notes = Vec::new();
    for attempt in 1..=MAX_ATTEMPTS {
        let c0 = drop_counters(a, b);
        // The window starts 83 ms before the snapshot: wait so it lies
        // entirely after c0.
        std::thread::sleep(Duration::from_millis(120));
        let Some((t0, rec)) = snapshot(b) else {
            notes.push(format!(
                "attempt {attempt}: test thread stalled, window overwritten"
            ));
            continue;
        };
        // Late packets for the window are counted when they arrive, after
        // the media time they were due at: give stalled threads time.
        std::thread::sleep(Duration::from_millis(60));
        let dropped = drop_counters(a, b) - c0;

        let mut mismatched = 0usize;
        let mut lags = Vec::new();
        for &(ch, expected, exact) in &CHECKED {
            let r = &rec[ch];
            let lag = best_lag(r, t0, expected);
            lags.push(lag);
            let lag_ok = if exact {
                lag == LATENCY
            } else {
                lag % 48 == LATENCY % 48
            };
            for (i, &v) in r.iter().enumerate() {
                let want = expected(t0 + i as u64 - lag);
                if (v - want).abs() >= 1e-5 {
                    // Missing audio reads as silence (B zeroes its rec
                    // ring ahead); anything else is corruption.
                    assert_eq!(
                        v,
                        0.0,
                        "rec channel {ch} at media time {}: {v} instead of {want} \
                         (lag {lag}): wrong audio, not a dropped packet",
                        t0 + i as u64
                    );
                    mismatched += 1;
                }
            }
            if !lag_ok {
                // Only a window ruined by drops can make the delay
                // estimate wrong.
                assert!(
                    dropped > 0,
                    "rec channel {ch}: delay {lag}, expected {LATENCY}, with no drop counted"
                );
                mismatched += 1;
            }
        }
        for ch in SILENT {
            assert!(
                rec[ch].iter().all(|&v| v == 0.0),
                "rec channel {ch} not silent"
            );
        }
        if mismatched == 0 && dropped == 0 {
            for n in &notes {
                eprintln!("note: {n}");
            }
            return Measurement {
                t0,
                rec,
                attempts: attempt,
            };
        }
        assert!(
            dropped > 0,
            "{mismatched} rec samples silent although no packet was dropped \
             (late/underrun counters unchanged): audio lost silently"
        );
        notes.push(format!(
            "attempt {attempt}: {dropped} packet(s) dropped as late/underrun, \
             {mismatched} silent samples in the window, lags {lags:?}; measuring again"
        ));
    }
    panic!(
        "no clean measurement window in {MAX_ATTEMPTS} attempts:\n{}",
        notes.join("\n")
    );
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

    let driver = FakeDriver::start(&a.shm_name, |t, ch, _| a_signal(t, ch));

    // Wait for steady reception on both streams.
    let ready = b.wait_for(Duration::from_secs(10), |b| {
        let st = b.get("status");
        let ok = ["rx-1", "rx-2"].iter().all(|id| {
            let r = rx_status(&st, id);
            r["packets"].as_u64().unwrap() > 1500 && r["receiving"] == true
        });
        ok.then_some(st)
    });
    ready.unwrap_or_else(|| panic!("B never received steadily: {}", b.get("status")));

    // Compare B's rec ring with A's play signal.
    let meas = measure(&a, &b);
    let (t0, n) = (meas.t0, WINDOW);
    let shm_b = b.shm();
    let hb = shm_b.header();
    let m = t0 + 4000;

    // Frequency and amplitude of the sine channel.
    let samples = &meas.rec[9];
    let rising = samples
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count();
    let freq = rising as f64 * 48_000.0 / n as f64;
    assert!((freq - 1000.0).abs() < 20.0, "estimated {freq} Hz");
    let peak = samples.iter().fold(0f32, |p, v| p.max(v.abs()));
    assert!((peak - 0.5).abs() < 0.01, "peak {peak}");

    // Counters. `measure` found a window with no late packet at all. Over
    // the whole run some packets may be late after scheduling stalls of
    // this machine (see `measure`; a 15 ms stall makes about 12 per
    // stream), but a systematic problem (clock offset, latency
    // accounting, pacing) makes most packets late, or late in every
    // measurement window, not a few percent over the run.
    let st = b.get("status");
    for id in ["rx-1", "rx-2"] {
        let r = rx_status(&st, id);
        assert_eq!(r["lost"], 0, "{r}");
        assert_eq!(r["malformed"], 0, "{r}");
        assert_eq!(r["early"], 0, "{r}");
        let late = r["late"].as_u64().unwrap();
        assert!(late * 20 <= r["packets"].as_u64().unwrap(), "{r}");
        if late > 0 {
            eprintln!("note: {id}: {late} late packets over the run");
        }
    }
    if meas.attempts > 1 {
        eprintln!("note: clean window on attempt {}", meas.attempts);
    }
    assert_eq!(rx_status(&st, "rx-1")["channels"], 2);
    assert_eq!(rx_status(&st, "rx-1")["first_channel"], 10);
    let sa = a.get("status");
    // Underruns: the packet holding the start of the driver's play
    // timeline is partly silent; more only if the fake driver fell behind
    // by more than its 40 ms lead and had to begin another timeline.
    let timelines = driver.ctl.timelines().len() as u64;
    for t in sa["tx"].as_array().unwrap() {
        assert!(t["packets"].as_u64().unwrap() > 1500, "{t}");
        let under = t["underruns"].as_u64().unwrap();
        assert!(
            timelines > 1 || under <= 5,
            "{t}; driver timelines {:?}, gap fills {}",
            driver.ctl.timelines(),
            driver.ctl.gap_fills.load(Ordering::Relaxed)
        );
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
