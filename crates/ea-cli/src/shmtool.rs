// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Shared memory test tools (SPEC 8): `shm tone` acts as a fake driver
//! that writes a sine into the play ring, `shm meter` prints rec ring
//! peaks. They open the engine's POSIX shm directly (Linux, or a macOS
//! debug build against an engine started with `--shm-name`).

// In macOS release builds the tools are stubbed out; the shared helpers
// below are then only used by tests.
#![cfg_attr(
    not(any(target_os = "linux", debug_assertions)),
    allow(dead_code, unused_imports)
)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ea_core::ring::Ring;

/// Set by SIGINT/SIGTERM.
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: libc::c_int) {
    // Async-signal-safe: a single atomic store.
    STOP.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    let handler: extern "C" fn(libc::c_int) = on_signal;
    // SAFETY: installing a handler that only performs an atomic store.
    unsafe {
        libc::signal(libc::SIGINT, handler as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handler as libc::sighandler_t);
    }
}

/// How far ahead of the media clock the fake driver writes.
pub const TONE_AHEAD_FRAMES: u64 = 480;

/// Sine sample at media time `t` for frequency `freq_mhz` (milli-Hz),
/// computed exactly in integers so the phase is continuous for any `t`.
pub fn sine_at(t: u64, freq_mhz: u64, amplitude: f32) -> f32 {
    const PERIOD: u128 = 48_000 * 1000; // one second in sample·mHz units
    let cycles_num = (t as u128 * freq_mhz as u128) % PERIOD;
    let phase = cycles_num as f64 / PERIOD as f64 * std::f64::consts::TAU;
    (phase.sin() as f32) * amplitude
}

/// dBFS level to linear amplitude.
pub fn db_to_amplitude(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

/// Linear peak to dBFS (floor −120).
pub fn peak_db(p: f32) -> f64 {
    if p.is_nan() || p <= 0.0 {
        -120.0
    } else {
        (20.0 * (p as f64).log10()).max(-120.0)
    }
}

/// Options for `shm tone`.
#[derive(Clone, Debug, PartialEq)]
pub struct ToneOpts {
    /// 1-based play ring channel.
    pub channel: u32,
    pub freq_hz: f64,
    pub level_db: f64,
    pub duration: Option<Duration>,
}

/// Writes the tone for frames `[from, to)` (all 64 channels, silence on
/// the others, like a mixed driver output).
pub fn write_tone(ring: &Ring<'_>, from: u64, to: u64, ch: usize, freq_mhz: u64, amp: f32) {
    if to <= from {
        return;
    }
    ring.fill_with(from, (to - from) as usize, 0, ring.channels(), |t, c| {
        if c == ch {
            sine_at(t, freq_mhz, amp)
        } else {
            0.0
        }
    });
}

#[cfg(any(target_os = "linux", debug_assertions))]
mod imp {
    use super::*;
    use ea_core::hostclock;
    use ea_core::shm::{PosixShm, DRIVER_STATE_IDLE, DRIVER_STATE_IO_RUNNING, EA_MAX_CHANNELS};

    fn open(name: &str) -> Result<PosixShm, String> {
        PosixShm::open(name).map_err(|e| {
            format!("cannot open shared memory {name}: {e} (is etheraudiod running with this --shm-name?)")
        })
    }

    pub fn tone(shm_name: &str, o: &ToneOpts) -> Result<(), String> {
        if o.channel < 1 || o.channel > EA_MAX_CHANNELS {
            return Err(format!("--channel must be 1..{EA_MAX_CHANNELS}"));
        }
        if !(o.freq_hz > 0.0 && o.freq_hz < 24_000.0) {
            return Err("--freq must be between 0 and 24000 Hz".into());
        }
        if !(o.level_db <= 0.0 && o.level_db >= -120.0) {
            return Err("--level must be between -120 and 0 dBFS".into());
        }
        hostclock::init();
        install_signal_handlers();
        let shm = open(shm_name)?;
        let h = shm.header();
        let ring = shm.play_ring();
        let ch = o.channel as usize - 1;
        let freq_mhz = (o.freq_hz * 1000.0).round() as u64;
        let amp = db_to_amplitude(o.level_db);
        let start = Instant::now();
        let instance = h.engine_instance.load(Ordering::Relaxed);
        println!(
            "shm tone: {} Hz at {} dBFS on play channel {} of {shm_name} (Ctrl-C to stop)",
            o.freq_hz, o.level_db, o.channel
        );
        h.driver_state
            .store(DRIVER_STATE_IO_RUNNING, Ordering::Release);
        let mut written: u64 = 0;
        let mut epoch = None;
        let result = loop {
            if STOP.load(Ordering::SeqCst) || o.duration.is_some_and(|d| start.elapsed() >= d) {
                break Ok(());
            }
            let now = hostclock::host_ns();
            h.driver_heartbeat_ns.store(now, Ordering::Release);
            if !h.engine_alive(now) {
                break Err("engine stopped (engine_state 0 or stale heartbeat)".to_string());
            }
            if let Some(a) = h.read_clock_blocking() {
                let m = a.media_at_u64(now);
                if epoch != Some(a.epoch) || written < m || written > m + 4 * TONE_AHEAD_FRAMES {
                    // (Re)start: first write begins at the current media time.
                    written = m;
                    epoch = Some(a.epoch);
                }
                let target = m + TONE_AHEAD_FRAMES;
                write_tone(&ring, written, target, ch, freq_mhz, amp);
                if target > written {
                    written = target;
                    h.play_written_until.fetch_max(written, Ordering::Release);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        h.driver_state.store(DRIVER_STATE_IDLE, Ordering::Release);
        if h.engine_instance.load(Ordering::Relaxed) != instance {
            eprintln!("note: the engine instance changed while running");
        }
        println!("shm tone: stopped");
        result
    }

    pub fn meter(
        shm_name: &str,
        duration: Option<Duration>,
        interval: Duration,
    ) -> Result<(), String> {
        hostclock::init();
        install_signal_handlers();
        let shm = open(shm_name)?;
        let h = shm.header();
        let ring = shm.rec_ring();
        let n = EA_MAX_CHANNELS as usize;
        let mut peaks = vec![0f32; n];
        let start = Instant::now();
        while !STOP.load(Ordering::SeqCst) && !duration.is_some_and(|d| start.elapsed() >= d) {
            let now = hostclock::host_ns();
            if let Some(a) = h.read_clock_blocking() {
                let m = a.media_at_u64(now);
                ring.peak(m.saturating_sub(4800), m, 0, &mut peaks);
                println!(
                    "{}",
                    format_meter_line(start.elapsed().as_secs_f64(), &peaks)
                );
            } else {
                println!(
                    "{:7.1}s  (no clock published yet)",
                    start.elapsed().as_secs_f64()
                );
            }
            std::thread::sleep(interval);
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", debug_assertions)))]
mod imp {
    use super::*;
    const MSG: &str = "shm tools need Linux or a debug build (on macOS the engine shares memory \
                       with the driver over Mach IPC; run a debug build of etheraudiod with \
                       --shm-name and a debug build of etheraudio)";
    pub fn tone(_shm_name: &str, _o: &ToneOpts) -> Result<(), String> {
        Err(MSG.into())
    }
    pub fn meter(_shm_name: &str, _d: Option<Duration>, _i: Duration) -> Result<(), String> {
        Err(MSG.into())
    }
}

pub use imp::{meter, tone};

/// One meter line: elapsed time and every channel above −120 dBFS.
pub fn format_meter_line(elapsed_s: f64, peaks: &[f32]) -> String {
    let mut s = format!("{elapsed_s:7.1}s ");
    let mut any = false;
    for (i, &p) in peaks.iter().enumerate() {
        let db = peak_db(p);
        if db > -120.0 {
            s.push_str(&format!(" ch{}:{:.1}", i + 1, db));
            any = true;
        }
    }
    if !any {
        s.push_str(" silence");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use ea_core::ring::OwnedRing;

    #[test]
    fn sine_is_exact_and_continuous() {
        assert_eq!(sine_at(0, 1_000_000, 1.0), 0.0);
        // 1 kHz has a period of 48 samples.
        assert!((sine_at(12, 1_000_000, 1.0) - 1.0).abs() < 1e-6);
        assert!((sine_at(36, 1_000_000, 0.5) + 0.5).abs() < 1e-6);
        // Large media times (PTP era, ~8e13) keep exact phase.
        let t = 84_000_000_000_000u64;
        assert!((sine_at(t, 1_000_000, 1.0) - sine_at(t % 48, 1_000_000, 1.0)).abs() < 1e-6);
        // Non-integer frequency: no discontinuity between neighbours.
        let f = 997_500; // 997.5 Hz
        for k in 0..1000u64 {
            let a = sine_at(t + k, f, 1.0);
            let b = sine_at(t + k + 1, f, 1.0);
            assert!((a - b).abs() < 0.14);
        }
    }

    #[test]
    fn levels() {
        assert!((db_to_amplitude(-12.0) - 0.2512).abs() < 1e-3);
        assert_eq!(peak_db(0.0), -120.0);
        assert!((peak_db(0.5) + 6.02).abs() < 0.01);
        let line = format_meter_line(1.0, &[0.0, 0.5, 0.0]);
        assert!(line.contains("ch2:-6.0"));
        assert!(format_meter_line(1.0, &[0.0; 4]).contains("silence"));
    }

    #[test]
    fn tone_writes_only_selected_channel() {
        let owned = OwnedRing::new(1024, 64);
        let r = owned.ring();
        r.fill_with(0, 1024, 0, 64, |_, _| 0.7);
        write_tone(&r, 100, 148, 2, 1_000_000, 0.5);
        assert!((r.read_sample(108, 2) - 0.5).abs() < 1e-6);
        assert_eq!(r.read_sample(112, 1), 0.0);
        assert_eq!(r.read_sample(112, 3), 0.0);
        assert_eq!(r.read_sample(148, 1), 0.7);
    }
}
