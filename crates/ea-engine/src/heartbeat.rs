// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The heartbeat thread (SPEC 7): stores `engine_heartbeat_ns` every 50 ms
//! and computes the 100 ms peak meters for both rings.

use std::sync::atomic::Ordering;
use std::time::Duration;

use ea_core::hostclock;
use ea_core::shm::{ShmView, EA_MAX_CHANNELS};

use crate::engine::{Engine, Meters};

/// Heartbeat period.
pub const HEARTBEAT_PERIOD: Duration = Duration::from_millis(50);
/// Meter window: 100 ms at 48 kHz.
pub const METER_WINDOW: u64 = 4_800;

/// Computes linear peaks over the last 100 ms of media time for the play
/// ring (only frames inside the play window, like the tx thread, SPEC 3.1)
/// and the rec ring. `epoch` is the clock epoch `m_now` was computed with.
pub fn compute_peaks(view: &ShmView, m_now: u64, epoch: u32, play: &mut [f32], rec: &mut [f32]) {
    let h = view.header();
    let start = m_now.saturating_sub(METER_WINDOW);
    let w = h.play_window(epoch);
    let (lo, hi) = w.clip(start, m_now);
    // Ring::peak with an empty range clears `play`.
    view.play_ring().peak(lo, hi, 0, play);
    if hi > lo && !h.play_window_intact(&w) {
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
                compute_peaks(view, a.media_at_u64(now), a.epoch, &mut play, &mut rec);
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
    use ea_core::shm::{DRIVER_STATE_IO_RUNNING, EA_PLAY_VALID_FRAMES};

    #[test]
    fn peaks_use_the_play_window() {
        let shm = TestShm::new();
        let v = &shm.view;
        let h = v.header();
        let m = 1_000_000u64;
        v.play_ring().fill_with(m - 4800, 4800, 2, 1, |_, _| 0.5);
        v.rec_ring().fill_with(m - 100, 10, 5, 1, |_, _| -0.25);
        let mut play = vec![0f32; 64];
        let mut rec = vec![0f32; 64];
        compute_peaks(v, m, 0, &mut play, &mut rec);
        assert_eq!(play[2], 0.0, "driver idle: play meters show nothing");
        assert_eq!(rec[5], 0.25);
        h.driver_state
            .store(DRIVER_STATE_IO_RUNNING, Ordering::Release);
        compute_peaks(v, m, 0, &mut play, &mut rec);
        assert_eq!(play[2], 0.0, "no play timeline yet (fresh region)");
        h.begin_play_timeline(m - 4800, 0);
        h.publish_play_written_until(m);
        compute_peaks(v, m, 0, &mut play, &mut rec);
        assert_eq!(play[2], 0.5);
        assert_eq!(play[3], 0.0);
        compute_peaks(v, m, 1, &mut play, &mut rec);
        assert_eq!(play[2], 0.0, "other clock epoch");
        // Frames before the start of the current timeline are not counted
        // (StartIO after the old frames were written).
        h.begin_play_timeline(m - 10, 0);
        h.publish_play_written_until(m + 512);
        compute_peaks(v, m, 0, &mut play, &mut rec);
        assert_eq!(play[2], 0.5);
        h.begin_play_timeline(m, 0);
        h.publish_play_written_until(m + 512);
        compute_peaks(v, m, 0, &mut play, &mut rec);
        assert_eq!(play[2], 0.0);
        // Frames older than the play validity window are not counted.
        h.begin_play_timeline(0, 0);
        h.publish_play_written_until(m + EA_PLAY_VALID_FRAMES as u64);
        compute_peaks(v, m, 0, &mut play, &mut rec);
        assert_eq!(play[2], 0.0);
        h.begin_play_timeline(0, 0);
        h.publish_play_written_until(m + EA_PLAY_VALID_FRAMES as u64 - 100);
        compute_peaks(v, m, 0, &mut play, &mut rec);
        assert_eq!(play[2], 0.5);
        // Closed window (StopIO / StartIO before the first write).
        h.close_play_window();
        compute_peaks(v, m, 0, &mut play, &mut rec);
        assert_eq!(play[2], 0.0);
    }
}
