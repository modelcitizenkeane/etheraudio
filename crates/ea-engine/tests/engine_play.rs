// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The play side of SPEC 3.1 end to end: an engine transmits to a plain
//! UDP socket of the test while a fake driver (tests/common) writes its
//! play ring, and the driver switches play timelines mid-run.
//!
//! 1. Timeline on the engine's clock epoch, signal variant 1: sent.
//! 2. The driver begins a timeline on another epoch (`play_epoch` =
//!    clock epoch + 1), variant 2: the engine must send silence and count
//!    it as start silence (IO runs but no playable timeline), and must
//!    never send a frame of variant 2 or a leftover variant-1 frame.
//! 3. Back on the right epoch with variant 3: sent again, from the new
//!    timeline's start only.
//!
//! Each variant is a different noise signal of the media time, so every
//! received frame tells which timeline wrote it and for which media time.

mod common;

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{base_config, noise, DriverCtl, EngineProc, FakeDriver};
use ea_core::clock::extend_rtp_ts;
use ea_core::hostclock;
use ea_core::l24::{self, Encoding};
use ea_core::rtp;
use serde_json::json;

const CHANNELS: usize = 2;

fn signal(t: u64, ch: usize, variant: u32) -> f32 {
    noise(t, variant as u64 * 1000 + ch as u64)
}

/// One received packet: extended RTP time and its frames.
struct Pkt {
    s: u64,
    frames: Vec<[f32; CHANNELS]>,
}

/// Which variant wrote frame `f` for media time `t`: Some(0) for
/// silence, Some(k) for variant k, None for anything else (audio for
/// another media time, or garbage). All channels must agree, so two noise
/// signals that happen to be within the L24 rounding error (2^-24) of
/// each other on one sample cannot be confused.
fn classify(t: u64, f: &[f32; CHANNELS]) -> Option<u32> {
    if f.iter().all(|&v| v == 0.0) {
        return Some(0);
    }
    (1..=3).find(|&k| {
        f.iter()
            .enumerate()
            .all(|(ch, &v)| (v - signal(t, ch, k)).abs() < 2e-7)
    })
}

fn tx_counters(a: &EngineProc) -> (u64, u64) {
    let st = a.get("status");
    (
        st["tx"][0]["underruns"].as_u64().unwrap(),
        st["tx"][0]["start_silence"].as_u64().unwrap(),
    )
}

#[test]
fn driver_epoch_change_mid_run() {
    let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
    sink.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let port = sink.local_addr().unwrap().port();
    let mut cfg = base_config("auto");
    cfg["sends"] = json!([common::send_json(
        "tx-1",
        &format!("play {port}"),
        &[5, 6],
        &[("127.0.0.1", port)]
    )]);
    let a = EngineProc::start("play-a", cfg, &["--no-ptp"]);

    // Collect every packet.
    let pkts: Arc<Mutex<Vec<Pkt>>> = Arc::default();
    let done = Arc::new(AtomicBool::new(false));
    let collector = {
        let (pkts, done) = (Arc::clone(&pkts), Arc::clone(&done));
        let shm = a.shm();
        std::thread::spawn(move || {
            let h = shm.header();
            let mut buf = [0u8; 2048];
            while !done.load(Ordering::Relaxed) {
                let Ok(n) = sink.recv(&mut buf) else { continue };
                let p = rtp::parse(&buf[..n]).expect("rtp");
                let mut out = vec![0f32; 48 * CHANNELS];
                assert_eq!(
                    l24::decode(p.payload, Encoding::L24, &mut out).unwrap(),
                    48 * CHANNELS
                );
                let m = h
                    .read_clock_blocking()
                    .expect("clock")
                    .media_at_u64(hostclock::host_ns());
                let s = extend_rtp_ts(p.header.timestamp, m);
                let frames = out.chunks(CHANNELS).map(|f| [f[0], f[1]]).collect();
                pkts.lock().unwrap().push(Pkt { s, frames });
            }
        })
    };

    let ctl = Arc::new(DriverCtl::default());
    ctl.set(0, 1);
    let driver = FakeDriver::start_with(&a.shm_name, Arc::clone(&ctl), |t, ch, k| {
        // Play channels 5-6 carry the signal; the rest stay silent.
        if (4..4 + CHANNELS).contains(&ch) {
            signal(t, ch - 4, k)
        } else {
            0.0
        }
    });
    let phase = Duration::from_millis(400);
    std::thread::sleep(phase);
    let (under1, start1) = tx_counters(&a);
    ctl.set(1, 2);
    std::thread::sleep(phase);
    let (under2, start2) = tx_counters(&a);
    ctl.set(0, 3);
    std::thread::sleep(phase);
    let st = a.get("status");
    assert_eq!(st["driver"]["io_running"], true, "{st}");
    drop(driver);
    std::thread::sleep(Duration::from_millis(100));
    done.store(true, Ordering::Relaxed);
    collector.join().unwrap();

    let timelines = ctl.timelines();
    let first = |k: u32| {
        timelines
            .iter()
            .find(|t| t.variant == k)
            .unwrap_or_else(|| panic!("no timeline of variant {k}: {timelines:?}"))
    };
    let (t1, t2, t3) = (first(1), first(2), first(3));
    assert_eq!(t1.epoch, t1.clock_epoch);
    assert_eq!(t2.epoch, t2.clock_epoch + 1, "{timelines:?}");
    assert_eq!(t3.epoch, t3.clock_epoch);
    if timelines.len() > 3 {
        eprintln!("note: fake driver restarted its timeline after a stall: {timelines:?}");
    }
    let pkts = pkts.lock().unwrap();

    // Every frame is silence or the signal its own timeline wrote for its
    // own media time, never a foreign-epoch frame or a frame of an earlier
    // timeline past that timeline's end.
    let (mut audio1, mut silent2, mut audio3, mut total3) = (0, 0, 0, 0);
    for p in pkts.iter() {
        let mut kinds = [0usize; 4];
        for (i, f) in p.frames.iter().enumerate() {
            let t = p.s + i as u64;
            let k = classify(t, f).unwrap_or_else(|| {
                panic!("t={t}: {f:?} is not any timeline's audio for this time")
            });
            match k {
                2 => panic!("t={t}: sent audio of the timeline on a foreign epoch"),
                1 => assert!(
                    t < t2.start + 48,
                    "t={t}: variant-1 audio after the driver left that timeline at {}",
                    t2.start
                ),
                3 => assert!(
                    t >= t3.start,
                    "t={t}: variant 3 before its start {}",
                    t3.start
                ),
                _ => {}
            }
            kinds[k as usize] += 1;
        }
        let all = 48;
        if kinds[1] == all {
            audio1 += 1;
        }
        if p.s >= t2.start + 96 && p.s + 48 <= t3.start {
            assert_eq!(kinds[0], all, "S={}: audio while on a foreign epoch", p.s);
            silent2 += 1;
        }
        if p.s >= t3.start + 48 && p.s + 48 <= t3.start + 48 * 350 {
            total3 += 1;
            if kinds[3] == all {
                audio3 += 1;
            }
        }
    }
    assert!(audio1 >= 250, "only {audio1} packets of variant-1 audio");
    assert!(
        silent2 >= 250,
        "only {silent2} silent packets on the foreign epoch"
    );
    assert!(total3 >= 250, "only {total3} packets after the switch back");
    // The fake driver keeps 40 ms ahead; only a longer stall of its thread
    // can mute a packet here.
    assert!(
        audio3 * 100 >= total3 * 95,
        "after the switch back only {audio3} of {total3} packets carry audio"
    );
    // While IO runs with nothing valid to send (a timeline on another
    // epoch is not one the engine can play), every packet counts as start
    // silence, not as an underrun (SPEC 7.7).
    assert!(
        start2 - start1 >= 250,
        "start silence on the foreign epoch: {}",
        start2 - start1
    );
    assert!(
        under2 - under1 <= 5,
        "underruns on the foreign epoch: {}",
        under2 - under1
    );
}
