// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The heartbeat thread (SPEC 7): stores `engine_heartbeat_ns` every 50 ms
//! and computes the 100 ms peak meters for both rings.

use std::sync::atomic::Ordering;
use std::time::Duration;

use ea_core::hostclock;
use ea_core::shm::{ShmView, DRIVER_STATE_IO_RUNNING, EA_MAX_CHANNELS, EA_PLAY_VALID_FRAMES};

use crate::engine::{Engine, Meters};

/// Heartbeat period.
pub const HEARTBEAT_PERIOD: Duration = Duration::from_millis(50);
/// Meter window: 100 ms at 48 kHz.
pub const METER_WINDOW: u64 = 4_800;

/// Computes linear peaks over the last 100 ms of media time for the play
/// ring (only samples the driver actually wrote, with the same validity
/// window as the tx thread, SPEC 3.1) and the rec ring.
pub fn compute_peaks(view: &ShmView, m_now: u64, play: &mut [f32], rec: &mut [f32]) {
    let h = view.header();
    let start = m_now.saturating_sub(METER_WINDOW);
    let driver = h.driver_state.load(Ordering::Acquire) == DRIVER_STATE_IO_RUNNING;
    let pwu = h.play_written_until.load(Ordering::Acquire);
    if driver {
        let lo = start.max(pwu.saturating_sub(EA_PLAY_VALID_FRAMES as u64));
        view.play_ring().peak(lo, m_now.min(pwu), 0, play);
    } else {
        play.iter_mut().for_each(|p| *p = 0.0);
    }
    view.rec_ring().peak(start, m_now, 0, rec);
}

/// The heartbeat thread body.
pub fn run(engine: &Engine) {
    let view = engine.shm.view();
    let h = view.header();
    let mut play = vec![0f32; EA_MAX_CHANNELS as usize];
    let mut rec = vec![0f32; EA_MAX_CHANNELS as usize];
    let mut meter_tick = false;
    while !engine.shutdown.load(Ordering::Relaxed) {
        let now = hostclock::host_ns();
        h.engine_heartbeat_ns.store(now, Ordering::Release);
        // Meters every other heartbeat (100 ms).
        meter_tick = !meter_tick;
        if meter_tick {
            if let Some(a) = h.read_clock_blocking() {
                compute_peaks(view, a.media_at_u64(now), &mut play, &mut rec);
                Meters::store(&engine.meters.play, &play);
                Meters::store(&engine.meters.rec, &rec);
            }
        }
        std::thread::sleep(HEARTBEAT_PERIOD);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestShm;

    #[test]
    fn peaks_respect_driver_state() {
        let shm = TestShm::new();
        let v = &shm.view;
        let m = 1_000_000u64;
        v.play_ring().fill_with(m - 4800, 4800, 2, 1, |_, _| 0.5);
        v.rec_ring().fill_with(m - 100, 10, 5, 1, |_, _| -0.25);
        let mut play = vec![0f32; 64];
        let mut rec = vec![0f32; 64];
        compute_peaks(v, m, &mut play, &mut rec);
        assert_eq!(play[2], 0.0, "driver idle: play meters show nothing");
        assert_eq!(rec[5], 0.25);
        v.header().driver_state.store(1, Ordering::Release);
        v.header().play_written_until.store(m, Ordering::Release);
        compute_peaks(v, m, &mut play, &mut rec);
        assert_eq!(play[2], 0.5);
        assert_eq!(play[3], 0.0);
        // Samples beyond play_written_until are not counted.
        v.header()
            .play_written_until
            .store(m - 4800, Ordering::Release);
        compute_peaks(v, m, &mut play, &mut rec);
        assert_eq!(play[2], 0.0);
        // Frames older than the play validity window are not counted.
        v.header()
            .play_written_until
            .store(m + EA_PLAY_VALID_FRAMES as u64, Ordering::Release);
        compute_peaks(v, m, &mut play, &mut rec);
        assert_eq!(play[2], 0.0);
        v.header()
            .play_written_until
            .store(m + EA_PLAY_VALID_FRAMES as u64 - 100, Ordering::Release);
        compute_peaks(v, m, &mut play, &mut rec);
        assert_eq!(play[2], 0.5);
    }
}
