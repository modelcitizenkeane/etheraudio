// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The real-time transmit thread (SPEC 3.1, 5, 7).
//!
//! Every 1 ms (absolute deadline) the thread reads the media clock from
//! shared memory and, for every enabled transmit stream, sends each packet
//! of 48 frames `[S, S+48)` whose last sample is in the past
//! (`M_now >= S + 48`). Only frames inside the play window
//! ([`ShmHeader::play_window`], SPEC 3.1) are sent as audio: frames the
//! driver's current play timeline wrote, on the clock epoch the engine is
//! using, not older than `play_written_until − EA_PLAY_VALID_FRAMES`.
//! Everything else, and everything while `driver_state != 1`, is silence.
//! After copying a packet's frames the window is re-checked
//! ([`ShmHeader::play_window_intact`]); if the driver started a new play
//! timeline meanwhile, or wrote so far ahead that the copied ring slots may
//! hold a later lap, the packet is sent silent.
//!
//! The engine never writes the play ring: the driver is its only writer,
//! so the engine cannot erase frames the driver wrote for later.
//!
//! REAL-TIME: the loop does not allocate, lock, log or block other than
//! the periodic absolute sleep and a non-blocking `send` on a socket the
//! control plane connected to the destination. The packet buffer
//! lives on the stack; the stream table is read through RCU.

use std::sync::atomic::Ordering::Relaxed;

use ea_core::clock::ClockAnchor;
use ea_core::hostclock;
use ea_core::l24;
use ea_core::ring::Ring;
use ea_core::rtp::{self, RtpHeader, AES67_PAYLOAD_TYPE, RTP_HEADER_LEN};
use ea_core::shm::{PlayWindow, ShmHeader, SEQLOCK_RT_MAX_RETRIES};

use crate::config::MAX_TX_CHANNELS;
use crate::rcu::RcuReader;
use crate::streams::{StreamTable, TxEntry, TX_FRAMES_PER_PACKET};

/// Longest time one tx wake spent servicing streams (ns), for the load
/// test report (logged at shutdown). Written with one atomic `fetch_max`
/// per wake (RT-safe).
pub static MAX_WAKE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Tx thread period.
pub const TX_PERIOD_NS: u64 = 1_000_000;
/// At most this many packets per stream per wake (catch-up after a stall).
pub const MAX_PACKETS_PER_WAKE: u32 = 8;
/// If a stream is further behind than this many packets it skips ahead.
pub const MAX_BEHIND_PACKETS: u64 = 20;
/// Largest RTP packet we build: header + 48 frames × 8 ch × 3 bytes.
pub const TX_BUF_LEN: usize =
    RTP_HEADER_LEN + TX_FRAMES_PER_PACKET as usize * MAX_TX_CHANNELS as usize * 3;

/// The play side as seen by one tx wake.
#[derive(Clone, Copy)]
pub struct PlaySource<'a> {
    /// The play ring.
    pub ring: &'a Ring<'a>,
    /// The play window read at the start of the wake.
    pub window: PlayWindow,
    /// The header to re-check the window against after copying frames
    /// (`None` only in unit tests that use a bare ring).
    pub header: Option<&'a ShmHeader>,
}

impl PlaySource<'_> {
    /// True if frames `[copied_lo, ..)` copied out of `window` may be sent
    /// (SPEC 3.1: same timeline, and not lapped by its later frames).
    #[inline]
    fn intact(&self, copied_lo: u64) -> bool {
        self.header
            .is_none_or(|h| h.play_window_intact(&self.window, copied_lo))
    }

    /// After a failed [`Self::intact`]: true if the driver began another
    /// play timeline (or closed the window) since the window was read.
    #[inline]
    fn timeline_changed(&self) -> bool {
        self.header.is_some_and(|h| {
            h.play_valid_from.load(std::sync::atomic::Ordering::Acquire) != self.window.valid_from
                || h.play_epoch.load(std::sync::atomic::Ordering::Acquire) != self.window.epoch
        })
    }
}

/// How a built packet was filled (SPEC 7.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketFill {
    /// Every frame came from the play window, or the driver is idle
    /// (counted in neither counter).
    Full,
    /// Silent frames only because a play timeline had not started yet.
    StartSilence,
    /// A real gap while playing.
    Underrun,
}

/// Classifies a packet `[s, s+n)` of which `[lo, hi)` was copied from
/// `window` (SPEC 7.7). Pure.
pub fn classify(window: &PlayWindow, s: u64, n: u64, lo: u64, hi: u64) -> PacketFill {
    if !window.driver_running {
        return PacketFill::Full;
    }
    if window.is_empty() {
        return PacketFill::StartSilence;
    }
    let copied = hi > lo;
    if copied && lo == s && hi == s + n {
        return PacketFill::Full;
    }
    // Missing frames: [s, lo) and [hi, s+n) (all of them if none copied).
    let last_missing = if !copied || hi < s + n {
        s + n - 1
    } else {
        lo - 1
    };
    if last_missing >= window.valid_from {
        PacketFill::Underrun
    } else {
        PacketFill::StartSilence
    }
}

/// Builds the RTP packet for media samples `[s, s+48)` of stream `e` into
/// `buf` and returns `(length, fill)`. RT-safe (no allocation).
pub fn build_tx_packet(
    e: &TxEntry,
    play: &PlaySource<'_>,
    s: u64,
    seq: u16,
    buf: &mut [u8],
) -> (usize, PacketFill) {
    let n = TX_FRAMES_PER_PACKET;
    let ch = e.channels;
    let payload_len = n as usize * ch * 3;
    let header = RtpHeader {
        marker: false,
        payload_type: AES67_PAYLOAD_TYPE,
        sequence: seq,
        timestamp: s as u32,
        ssrc: e.rt.ssrc,
    };
    let (lo, hi) = play.window.clip(s, s + n);
    let mut fill = classify(&play.window, s, n, lo, hi);
    let len = rtp::build_packet(&header, payload_len, buf, |payload| {
        payload.fill(0);
        if hi > lo {
            let off = (lo - s) as usize * ch * 3;
            // Cannot fail: the payload is sized for exactly these frames.
            let _ = l24::encode_l24_from_ring_slots(
                play.ring,
                lo,
                (hi - lo) as usize,
                e.active_slots(),
                &mut payload[off..],
            );
            if !play.intact(lo) {
                // A new play timeline began while we copied, or the
                // current one lapped the copied slots: the frames may be
                // audio for other media times.
                payload.fill(0);
                fill = if play.timeline_changed() {
                    PacketFill::StartSilence
                } else {
                    PacketFill::Underrun
                };
            }
        }
    })
    .unwrap_or(0);
    (len, fill)
}

/// Sends every due packet of one stream. RT-safe.
pub fn service_stream(e: &TxEntry, play: &PlaySource<'_>, m_now: u64, epoch: u32, buf: &mut [u8]) {
    let rt = &e.rt;
    let c = &rt.counters;
    let n = TX_FRAMES_PER_PACKET;
    // Start of the packet currently being "filled" by the media clock.
    let current = m_now / n * n;
    let mut next = rt.next_sample.load(Relaxed);
    let restart = next == 0
        || rt.epoch.load(Relaxed) != epoch
        || next > current + n
        || current.saturating_sub(next) > MAX_BEHIND_PACKETS * n;
    if restart {
        if next != 0 && rt.epoch.load(Relaxed) == epoch && current > next {
            c.skipped.fetch_add((current - next) / n, Relaxed);
        }
        // Begin with the packet that completes next.
        next = current;
        rt.epoch.store(epoch, Relaxed);
    }
    // Due packets are usually one per wake; the counters are added once per
    // wake, not per packet, and only the send itself sits between packets.
    let mut seq = rt.seq.load(Relaxed) as u16;
    let (mut packets, mut bytes, mut errors) = (0u64, 0u64, 0u64);
    let mut sent = 0;
    while next + n <= m_now && sent < MAX_PACKETS_PER_WAKE {
        let (len, fill) = build_tx_packet(e, play, next, seq, buf);
        if len > 0 {
            match e.sock.send(&buf[..len], &e.dest) {
                Ok(_) => {
                    packets += 1;
                    bytes += len as u64;
                }
                Err(_) => errors += 1,
            }
            match fill {
                PacketFill::Full => {}
                PacketFill::StartSilence => {
                    c.start_silence.fetch_add(1, Relaxed);
                }
                PacketFill::Underrun => {
                    c.underruns.fetch_add(1, Relaxed);
                }
            }
        }
        seq = seq.wrapping_add(1);
        next += n;
        sent += 1;
    }
    if sent > 0 {
        rt.seq.store(seq as u32, Relaxed);
        if packets > 0 {
            c.packets.fetch_add(packets, Relaxed);
            c.bytes.fetch_add(bytes, Relaxed);
        }
        if errors > 0 {
            c.send_errors.fetch_add(errors, Relaxed);
        }
    }
    rt.next_sample.store(next, Relaxed);
}

/// The tx thread body. Returns when `shutdown` becomes true.
pub fn run(
    mut reader: RcuReader<StreamTable>,
    header: &ShmHeader,
    play: Ring<'_>,
    shutdown: &std::sync::atomic::AtomicBool,
) {
    // Not RT yet: logging allowed before the loop.
    match hostclock::promote_current_thread_realtime(TX_PERIOD_NS, 250_000, TX_PERIOD_NS) {
        Ok(()) => log::info!("tx thread: real-time priority"),
        Err(e) => log::warn!(
            "tx thread: real-time priority unavailable ({e}), running at normal priority"
        ),
    }
    let mut buf = [0u8; TX_BUF_LEN];
    let mut last_anchor: Option<ClockAnchor> = None;
    let mut deadline = hostclock::host_ns() + TX_PERIOD_NS;

    // ---- REAL-TIME LOOP: no allocation, locks, logging ----
    while !shutdown.load(Relaxed) {
        hostclock::sleep_until_host_ns(deadline);
        let now = hostclock::host_ns();
        deadline += TX_PERIOD_NS;
        if now > deadline + 10 * TX_PERIOD_NS {
            // We stalled badly; do not try to catch up on wakes.
            deadline = now + TX_PERIOD_NS;
        }
        if let Some(a) = header.read_clock(SEQLOCK_RT_MAX_RETRIES) {
            last_anchor = Some(a);
        }
        let Some(anchor) = last_anchor else {
            reader.quiescent();
            continue;
        };
        let m_now = anchor.media_at_u64(now);
        let src = PlaySource {
            ring: &play,
            window: header.play_window(anchor.epoch),
            header: Some(header),
        };
        {
            let table = reader.read();
            for e in &table.tx {
                service_stream(e, &src, m_now, anchor.epoch, &mut buf);
            }
        }
        reader.quiescent();
        MAX_WAKE_NS.fetch_max(hostclock::host_ns().saturating_sub(now), Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streams::{tx_dest, TxRuntime};
    use crate::testutil::TestShm;
    use ea_core::ring::OwnedRing;
    use ea_core::shm::{
        DRIVER_STATE_IDLE, DRIVER_STATE_IO_RUNNING, EA_MAX_IO_FRAMES, EA_PLAY_VALID_FRAMES,
        EA_PLAY_WINDOW_CLOSED, EA_RING_FRAMES,
    };
    use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
    use std::sync::atomic::Ordering::Release;
    use std::sync::Arc;

    fn entry(first_ch: usize, channels: usize, port: u16) -> TxEntry {
        let mut slots = [-1i16; 8];
        for (j, s) in slots.iter_mut().enumerate().take(channels) {
            *s = (first_ch + j) as i16;
        }
        let rt = Arc::new(TxRuntime::new(Ipv4Addr::LOCALHOST).unwrap());
        let sock = rt
            .prepare(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port), false)
            .unwrap();
        TxEntry {
            rt,
            sock,
            dest: tx_dest(Ipv4Addr::LOCALHOST, port),
            channels,
            slots,
        }
    }

    /// A window for a bare ring: timeline from `vf` on epoch 1.
    fn win(running: bool, vf: u64, written_until: u64) -> PlayWindow {
        PlayWindow::from_fields(running, vf, 1, written_until, 1)
    }

    fn bare<'a>(ring: &'a Ring<'a>, window: PlayWindow) -> PlaySource<'a> {
        PlaySource {
            ring,
            window,
            header: None,
        }
    }

    fn peak_of_packet(buf: &[u8], len: usize, channels: usize) -> f32 {
        let p = rtp::parse(&buf[..len]).unwrap();
        let mut out = vec![0f32; 48 * channels];
        l24::decode(p.payload, l24::Encoding::L24, &mut out).unwrap();
        out.iter().fold(0f32, |a, v| a.max(v.abs()))
    }

    /// Peak of every packet the engine would send that lies entirely inside
    /// `[from, to)` (packets start at multiples of 48), reading the window
    /// from the header as the tx thread does.
    fn sent_peaks(shm: &TestShm, epoch: u32, from: u64, to: u64) -> Vec<(u64, f32)> {
        let v = &shm.view;
        let ring = v.play_ring();
        let src = PlaySource {
            ring: &ring,
            window: v.header().play_window(epoch),
            header: Some(v.header()),
        };
        let e = entry(0, 8, 9);
        let mut buf = [0u8; TX_BUF_LEN];
        let mut out = Vec::new();
        let mut s = from.div_ceil(48) * 48;
        while s + 48 <= to {
            let (len, _) = build_tx_packet(&e, &src, s, 1, &mut buf);
            out.push((s, peak_of_packet(&buf, len, 8)));
            s += 48;
        }
        out
    }

    fn assert_silent(peaks: &[(u64, f32)], what: &str) {
        for &(s, p) in peaks {
            assert_eq!(p, 0.0, "{what}: audio sent at S={s}");
        }
    }

    /// Driver stand-in following SPEC 3.1: writes `n` frames of `v` at `t`
    /// on the current timeline and publishes them.
    fn drv_write(shm: &TestShm, t: u64, n: u64, v: f32) {
        shm.view
            .play_ring()
            .fill_with(t, n as usize, 0, 64, |_, _| v);
        shm.view.header().publish_play_written_until(t + n);
    }

    #[test]
    fn window_rules() {
        let off = win(false, 0, 1000);
        assert_eq!(off.clip(0, 48), (0, 0));
        let on = win(true, 0, 1000);
        assert_eq!(on.clip(900, 948), (900, 948));
        assert_eq!(on.clip(980, 1028), (980, 1000));
        assert_eq!(on.clip(1000, 1048), (1000, 1000));
        // Older than written_until - EA_PLAY_VALID_FRAMES is stale.
        let far = win(true, 0, 100_000);
        assert_eq!(far.clip(0, 48), (0, 0));
        assert_eq!(far.clip(89_740, 89_788), (89_760, 89_788));
        // Frames before the start of the current timeline are silence.
        let started = win(true, 99_990, 100_000);
        assert_eq!(started.clip(99_952, 100_000), (99_990, 100_000));
        // Another epoch, or a closed window: silence.
        assert!(PlayWindow::from_fields(true, 0, 2, 1000, 1).is_empty());
        assert!(win(true, ea_core::shm::EA_PLAY_WINDOW_CLOSED, 1000).is_empty());
    }

    #[test]
    fn large_io_buffers_stay_valid() {
        // DRV-2: with a 4096-frame HAL buffer the driver writes [c+N, c+2N)
        // at cycle c, so play_written_until is c + 8192 while the engine
        // still sends the packet ending near c.
        let n = 4096u64;
        for c in [1_000_000u64, 1_000_016, 1_000_040] {
            let st = win(true, 900_000, c + 2 * n);
            let s = c / 48 * 48 - 48;
            assert_eq!(st.clip(s, s + 48), (s, s + 48), "c={c}");
            let s = c / 48 * 48;
            assert_eq!(st.clip(s, s + 48), (s, s + 48), "c={c}");
        }
        // The window never reaches a slot a pending write of up to
        // EA_MAX_IO_FRAMES frames may already be overwriting.
        assert_eq!(EA_PLAY_VALID_FRAMES + EA_MAX_IO_FRAMES, EA_RING_FRAMES);
    }

    #[test]
    fn start_io_does_not_replay_old_session_audio() {
        // RT-1: session 1 left program audio in every ring slot. Minutes
        // later a new IO session writes from T0 = M_now + 512 only. The
        // frames [M_now - 960, T0) must be silence, not the old audio.
        let shm = TestShm::new(64, 64);
        let h = shm.view.header();
        let s1 = 48_000 * 3_600 * 24 * 365 * 50u64;
        h.driver_state.store(DRIVER_STATE_IO_RUNNING, Release);
        h.begin_play_timeline(s1 - 16_384, 7);
        drv_write(&shm, s1 - 16_384, 16_384 + 512, 0.7);
        let before = sent_peaks(&shm, 7, s1 - 480, s1);
        assert!(
            before.iter().all(|&(_, p)| (p - 0.7).abs() < 1e-6),
            "{before:?}"
        );
        // StopIO.
        h.close_play_window();
        h.driver_state.store(DRIVER_STATE_IDLE, Release);
        let m_now = s1 + 40_010;
        assert_silent(&sent_peaks(&shm, 7, m_now - 960, m_now), "driver idle");
        // StartIO: the window stays closed until the first write.
        h.close_play_window();
        h.driver_state.store(DRIVER_STATE_IO_RUNNING, Release);
        assert_silent(
            &sent_peaks(&shm, 7, m_now - 960, m_now + 1024),
            "before first write",
        );
        // Session 2 writes 512 frames of silence at T0.
        let t0 = m_now + 512;
        h.begin_play_timeline(t0, 7);
        drv_write(&shm, t0, 512, 0.0);
        assert_silent(&sent_peaks(&shm, 7, m_now - 960, t0 + 512), "after StartIO");
    }

    #[test]
    fn quick_restart_does_not_send_previous_session_tail() {
        // StopIO and StartIO within a few ms (an app changing its buffer
        // size): session 1 already wrote audio up to M_now + 1024, session
        // 2's first write lands at M_now + 512. The tail of session 1 for
        // [M_now, M_now + 512) was not written by session 2.
        let shm = TestShm::new(64, 64);
        let h = shm.view.header();
        let m = 5_000_000u64;
        h.driver_state.store(DRIVER_STATE_IO_RUNNING, Release);
        h.begin_play_timeline(m - 4096, 0);
        drv_write(&shm, m - 4096, 4096 + 1024, 0.5);
        h.close_play_window();
        h.driver_state.store(DRIVER_STATE_IDLE, Release);
        h.close_play_window();
        h.driver_state.store(DRIVER_STATE_IO_RUNNING, Release);
        h.begin_play_timeline(m + 512, 0);
        drv_write(&shm, m + 512, 256, 0.25);
        let peaks = sent_peaks(&shm, 0, m - 96, m + 768);
        assert_eq!(peaks.len(), 17);
        for (s, p) in peaks {
            // The packet holding M_now + 512 carries session 2's first frames.
            let expect = if s + 48 > m + 512 { 0.25 } else { 0.0 };
            assert!((p - expect).abs() < 1e-6, "S={s}: {p} != {expect}");
        }
    }

    #[test]
    fn skipped_hal_cycles_read_as_silence() {
        // An overload makes the HAL skip 2000 frames: the driver resumes at
        // a later media time, which (gap larger than its write) starts a
        // new play timeline. The gap was never written: its slots still
        // hold audio from one ring lap earlier.
        let shm = TestShm::new(64, 64);
        let h = shm.view.header();
        h.driver_state.store(DRIVER_STATE_IO_RUNNING, Release);
        let base = 10_000_000u64;
        h.begin_play_timeline(base, 3);
        let mut t = base;
        while t < base + 30_000 {
            drv_write(&shm, t, 512, 0.5);
            t += 512;
        }
        let resume = t + 2_000;
        h.begin_play_timeline(resume, 3);
        drv_write(&shm, resume, 512, 0.25);
        assert_eq!(
            shm.view.play_ring().read_sample(t + 100, 0),
            0.5,
            "stale slot"
        );
        assert_silent(&sent_peaks(&shm, 3, t - 960, resume), "gap");
        let after = sent_peaks(&shm, 3, resume, resume + 512);
        assert!(after.iter().all(|&(_, p)| (p - 0.25).abs() < 1e-6));
    }

    #[test]
    fn stalled_copy_never_sends_a_later_lap() {
        // RT-LAP-1: 4096-frame HAL buffers, the driver has written up to
        // M + 8192 when the tx wake reads its window at M. The tx thread is
        // then preempted while the driver completes two more SPEC-compliant
        // cycles (write, publish, write, publish) on the same timeline:
        // the slot of S now holds media S + 16384. The packet must be sent
        // silent, not with audio from ~340 ms later.
        let shm = TestShm::new(64, 64);
        let h = shm.view.header();
        h.driver_state.store(DRIVER_STATE_IO_RUNNING, Release);
        let n = 4096u64;
        let m = 10_000_000u64;
        let mut p = m - 20_000;
        h.begin_play_timeline(p, 2);
        while p < m + 2 * n {
            drv_write(&shm, p, n, 0.5);
            p += n;
        }
        let ring = shm.view.play_ring();
        let src = PlaySource {
            ring: &ring,
            window: h.play_window(2),
            header: Some(h),
        };
        let e = entry(0, 8, 9);
        let mut buf = [0u8; TX_BUF_LEN];
        let s = m - 48;
        // Without a stall the packet carries the audio.
        let (len, fill) = build_tx_packet(&e, &src, s, 1, &mut buf);
        assert!((peak_of_packet(&buf, len, 8) - 0.5).abs() < 1e-6);
        assert_eq!(fill, PacketFill::Full);
        // The tx thread stalls with this window while the driver completes
        // two more cycles.
        for _ in 0..2 {
            drv_write(&shm, p, n, 0.25);
            p += n;
        }
        assert_eq!(ring.read_sample(s, 0), 0.25, "slot of S was lapped");
        let (len, fill) = build_tx_packet(&e, &src, s, 1, &mut buf);
        assert_eq!(peak_of_packet(&buf, len, 8), 0.0, "later lap sent as audio");
        assert_eq!(fill, PacketFill::Underrun, "lapped copy");
    }

    #[test]
    fn clock_steps_never_send_other_timeline_audio() {
        // Backward and forward steps that are not multiples of
        // ring_frames, with the driver noticing before or after the engine.
        for (delta, driver_first) in [
            (-5_003i64, false),
            (-5_003, true),
            (7_777, false),
            (7_777, true),
        ] {
            let shm = TestShm::new(64, 64);
            let h = shm.view.header();
            h.driver_state.store(DRIVER_STATE_IO_RUNNING, Release);
            let m = 20_000_000u64;
            h.begin_play_timeline(m - 8_192, 1);
            drv_write(&shm, m - 8_192, 8_192 + 1_024, 0.5);
            let m2 = (m as i64 + delta) as u64;
            if driver_first {
                // The driver already moved to epoch 2; the engine has not
                // read the new clock yet and still sends epoch-1 times.
                h.begin_play_timeline(m2 + 512, 2);
                drv_write(&shm, m2 + 512, 512, 0.25);
                assert_silent(&sent_peaks(&shm, 1, m - 960, m + 1_024), "engine behind");
            } else {
                // The engine moved to epoch 2; the driver still writes its
                // epoch-1 timeline.
                drv_write(&shm, m + 1_024, 512, 0.5);
                assert_silent(&sent_peaks(&shm, 2, m2 - 960, m2 + 2_048), "driver behind");
                h.begin_play_timeline(m2 + 512, 2);
                drv_write(&shm, m2 + 512, 512, 0.25);
            }
            assert_silent(
                &sent_peaks(&shm, 2, m2 - 960, m2 + 512),
                "before first write",
            );
            let after = sent_peaks(&shm, 2, m2 + 528, m2 + 1_008);
            assert!(
                after.iter().all(|&(_, p)| (p - 0.25).abs() < 1e-6),
                "{after:?}"
            );
            // The engine never wrote the play ring: the driver's frames are
            // all still there.
            assert_eq!(shm.view.play_ring().read_sample(m2 + 1_000, 5), 0.25);
        }
    }

    #[test]
    fn engine_restart_starts_closed() {
        // A new engine instance creates a fresh region: even with
        // driver_state = 1 nothing is valid until the driver begins a play
        // timeline in it.
        let shm = TestShm::new(64, 64);
        let h = shm.view.header();
        h.driver_state.store(DRIVER_STATE_IO_RUNNING, Release);
        shm.view.play_ring().fill_with(0, 16_384, 0, 64, |_, _| 0.5);
        assert!(h.play_window(0).is_empty());
        assert_silent(&sent_peaks(&shm, 0, 960, 16_000), "fresh region");
    }

    #[test]
    fn timeline_switch_during_copy_is_sent_silent() {
        // The window is read, then the driver starts a new timeline whose
        // first write lands on the same ring slots before the packet is
        // built: the copied frames are the new timeline's audio for other
        // media times and must not be sent.
        let shm = TestShm::new(64, 64);
        let h = shm.view.header();
        h.driver_state.store(DRIVER_STATE_IO_RUNNING, Release);
        let m = 3_000_000u64;
        h.begin_play_timeline(m - 2_048, 4);
        drv_write(&shm, m - 2_048, 2_048 + 512, 0.5);
        let ring = shm.view.play_ring();
        let src = PlaySource {
            ring: &ring,
            window: h.play_window(4),
            header: Some(h),
        };
        let e = entry(0, 8, 9);
        let mut buf = [0u8; TX_BUF_LEN];
        let s = m - 480;
        let (len, fill) = build_tx_packet(&e, &src, s, 1, &mut buf);
        assert_eq!(peak_of_packet(&buf, len, 8), 0.5);
        assert_eq!(fill, PacketFill::Full);
        let t = s + 16_384 * 3;
        h.begin_play_timeline(t, 4);
        drv_write(&shm, t, 48, 0.75);
        let (len, fill) = build_tx_packet(&e, &src, s, 2, &mut buf);
        assert_eq!(peak_of_packet(&buf, len, 8), 0.0);
        assert_eq!(
            fill,
            PacketFill::StartSilence,
            "new timeline during the copy"
        );
    }

    #[test]
    fn packet_contents_and_silence() {
        let owned = OwnedRing::new(1024, 64);
        let ring = owned.ring();
        ring.fill_with(0, 1024, 0, 64, |t, ch| {
            ((t % 100) as f32 / 200.0) * if ch == 3 { -1.0 } else { 1.0 }
        });
        let e = entry(2, 2, 9);
        let mut buf = [0u8; TX_BUF_LEN];
        let st = bare(&ring, win(true, 0, 520));
        let (len, fill) = build_tx_packet(&e, &st, 480, 7, &mut buf);
        assert_eq!(len, 12 + 48 * 2 * 3);
        assert_eq!(fill, PacketFill::Underrun);
        let p = rtp::parse(&buf[..len]).unwrap();
        assert_eq!(p.header.sequence, 7);
        assert_eq!(p.header.timestamp, 480);
        assert_eq!(p.header.payload_type, 98);
        assert_eq!(p.header.ssrc, e.rt.ssrc);
        let mut out = [0f32; 96];
        l24::decode(p.payload, l24::Encoding::L24, &mut out).unwrap();
        for f in 0..48u64 {
            let t = 480 + f;
            let (a, b) = (out[f as usize * 2], out[f as usize * 2 + 1]);
            if t < 520 {
                let v = (t % 100) as f32 / 200.0;
                assert!((a - v).abs() < 1e-6, "t={t} a={a} v={v}");
                assert!((b + v).abs() < 1e-6);
            } else {
                assert_eq!((a, b), (0.0, 0.0));
            }
        }
        let idle = bare(&ring, win(false, 0, 10_000));
        let (len, fill) = build_tx_packet(&e, &idle, 480, 8, &mut buf);
        assert_eq!(fill, PacketFill::Full, "driver idle counts in neither");
        assert!(buf[12..len].iter().all(|&b| b == 0));
    }

    #[test]
    fn service_sends_due_packets_in_order() {
        let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
        sink.set_nonblocking(true).unwrap();
        let e = entry(0, 8, sink.local_addr().unwrap().port());
        let owned = OwnedRing::new(16384, 64);
        let ring = owned.ring();
        let base = 48_000 * 1000 + 10; // mid-packet
        let st = bare(&ring, win(true, 0, base + 48 * 4));
        let mut buf = [0u8; TX_BUF_LEN];
        service_stream(&e, &st, base, 1, &mut buf);
        // First call only arms the stream.
        assert_eq!(e.rt.counters.packets.load(Relaxed), 0);
        service_stream(&e, &st, base + 48 * 3, 1, &mut buf);
        assert_eq!(e.rt.counters.packets.load(Relaxed), 3);
        // A large stall makes the stream skip ahead.
        service_stream(&e, &st, base + 48 * 100, 1, &mut buf);
        assert!(e.rt.counters.skipped.load(Relaxed) > 0);
        // An epoch change re-arms without sending.
        let before = e.rt.counters.packets.load(Relaxed);
        service_stream(&e, &st, 5_000_000, 2, &mut buf);
        assert_eq!(e.rt.counters.packets.load(Relaxed), before);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut seqs = Vec::new();
        let mut ts = Vec::new();
        let mut b = [0u8; 2048];
        while let Ok(n) = sink.recv(&mut b) {
            let p = rtp::parse(&b[..n]).unwrap();
            assert_eq!(p.payload.len(), 48 * 8 * 3);
            seqs.push(p.header.sequence);
            ts.push(p.header.timestamp);
        }
        assert_eq!(seqs.len(), 3);
        assert_eq!(seqs[1], seqs[0].wrapping_add(1));
        assert_eq!(ts[0] as u64, (base / 48) * 48);
        assert_eq!(ts[1], ts[0] + 48);
        assert_eq!(e.rt.counters.underruns.load(Relaxed), 0);
    }

    /// SPEC 7.7 through the send path: packets before a play timeline
    /// starts count as start silence, a real gap while playing as an
    /// underrun, an idle driver as neither; every packet is still sent
    /// (counted per wake, not per packet).
    #[test]
    fn service_counts_start_silence_apart_from_underruns() {
        let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
        let e = entry(0, 2, sink.local_addr().unwrap().port());
        let owned = OwnedRing::new(16384, 64);
        let ring = owned.ring();
        let c = &e.rt.counters;
        let counts = || {
            (
                c.packets.load(Relaxed),
                c.start_silence.load(Relaxed),
                c.underruns.load(Relaxed),
            )
        };
        let base = 48 * 1000u64;
        let mut buf = [0u8; TX_BUF_LEN];
        // Timeline starts 10 frames into the third packet; the driver has
        // written up to the start of packet 10.
        let playing = bare(&ring, win(true, base + 96 + 10, base + 480));
        service_stream(&e, &playing, base, 1, &mut buf); // arms
        assert_eq!(counts(), (0, 0, 0));
        service_stream(&e, &playing, base + 48 * 4, 1, &mut buf);
        assert_eq!(counts(), (4, 3, 0), "playback start is not an underrun");
        // Packets 4..=9 are written, 10 and 11 are a gap while playing.
        service_stream(&e, &playing, base + 48 * 12, 1, &mut buf);
        assert_eq!(counts(), (12, 3, 2));
        // Driver idle: sent silent, counted in neither.
        let idle = bare(&ring, win(false, base, base + 480));
        service_stream(&e, &idle, base + 48 * 14, 1, &mut buf);
        assert_eq!(counts(), (14, 3, 2));
        assert_eq!(c.send_errors.load(Relaxed), 0);
        assert_eq!(c.bytes.load(Relaxed), 14 * (12 + 48 * 2 * 3));
    }

    #[test]
    fn counter_classification() {
        let w = |vf: u64, p: u64| PlayWindow::from_fields(true, vf, 1, p, 1);
        // Timeline beginning mid-packet: start silence.
        let a = w(1000, 2000);
        let (lo, hi) = a.clip(984, 1032);
        assert_eq!(classify(&a, 984, 48, lo, hi), PacketFill::StartSilence);
        // Timeline entirely after the packet: start silence.
        let (lo, hi) = a.clip(480, 528);
        assert_eq!(classify(&a, 480, 48, lo, hi), PacketFill::StartSilence);
        // A gap during steady play (driver behind): underrun.
        let (lo, hi) = a.clip(1980, 2028);
        assert_eq!(classify(&a, 1980, 48, lo, hi), PacketFill::Underrun);
        let (lo, hi) = a.clip(2400, 2448);
        assert_eq!(classify(&a, 2400, 48, lo, hi), PacketFill::Underrun);
        // Full packet.
        let (lo, hi) = a.clip(1200, 1248);
        assert_eq!(classify(&a, 1200, 48, lo, hi), PacketFill::Full);
        // Closed window while running: start silence.
        let closed = PlayWindow::from_fields(true, EA_PLAY_WINDOW_CLOSED, 1, 2000, 1);
        assert_eq!(
            classify(&closed, 1200, 48, 1200, 1200),
            PacketFill::StartSilence
        );
        // Driver idle: neither.
        let idle = PlayWindow::from_fields(false, 1000, 1, 2000, 1);
        assert_eq!(classify(&idle, 1200, 48, 1200, 1200), PacketFill::Full);
    }

    #[test]
    fn empty_places_are_silent() {
        let owned = OwnedRing::new(1024, 4);
        let ring = owned.ring();
        ring.fill_with(0, 1024, 0, 4, |_, ch| 0.1 * (ch + 1) as f32);
        let mut e = entry(0, 3, 9);
        e.slots[1] = -1;
        e.slots[2] = 3;
        let st = bare(&ring, win(true, 0, 1000));
        let mut buf = [0u8; TX_BUF_LEN];
        let (len, _) = build_tx_packet(&e, &st, 96, 1, &mut buf);
        let p = rtp::parse(&buf[..len]).unwrap();
        let mut out = [0f32; 144];
        l24::decode(p.payload, l24::Encoding::L24, &mut out).unwrap();
        assert!((out[0] - 0.1).abs() < 1e-6);
        assert_eq!(out[1], 0.0);
        assert!((out[2] - 0.4).abs() < 1e-6);
    }
}
