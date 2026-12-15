// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Engine ⇄ driver shared memory layout (SPEC 3).
//!
//! The C mirror is `macos/driver/include/etheraudio_shm.h`. Every offset is
//! asserted at compile time and in the unit tests below.
//!
//! All header fields are declared as std atomics with the same size and
//! alignment as the plain integer in the SPEC table (`f64` fields are stored
//! as their IEEE-754 bits in an `AtomicU64`), so the header can be shared
//! between processes without data-race UB on the Rust side. Fields that are
//! written once at initialisation are read with `Relaxed` ordering after the
//! reader has observed `magic` with `Acquire`.

use crate::clock::ClockAnchor;
use crate::ring::Ring;
use core::ptr::NonNull;
use core::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};
use thiserror::Error;

/// Magic number, bytes "EAH1" in little-endian memory order (unchanged).
pub const EA_SHM_MAGIC: u32 = 0x3148_4145;
/// Layout version (1 in 0.0.1).
pub const EA_SHM_VERSION: u32 = 2;
/// Header size in bytes; the play ring starts here.
pub const EA_SHM_HEADER_SIZE: usize = 4096;
/// Sample rate in Hz.
pub const EA_SAMPLE_RATE: u32 = 48_000;
/// Fewest channels per direction.
pub const EA_MIN_CHANNELS: u32 = 1;
/// Most channels per direction (in v1 this was the fixed count 64).
pub const EA_MAX_CHANNELS: u32 = 256;
/// Default channel count per direction.
pub const EA_DEFAULT_CHANNELS: u32 = 64;
/// Ring length in frames (power of two).
pub const EA_RING_FRAMES: u32 = 16_384;
/// HAL zero time stamp period in frames.
pub const EA_ZERO_TS_PERIOD: u32 = 16_384;
/// Most frames the driver writes into the play ring between two
/// publications of `play_written_until` (SPEC 3.1). Larger HAL buffers are
/// written in chunks of at most this many frames.
pub const EA_MAX_IO_FRAMES: u32 = 6_144;
/// The engine reads play ring frames `S` only when
/// `play_written_until − EA_PLAY_VALID_FRAMES <= S < play_written_until`
/// (SPEC 3.1). Frames further back may already be overwritten by a write
/// of up to [`EA_MAX_IO_FRAMES`] frames that has not been published yet.
pub const EA_PLAY_VALID_FRAMES: u32 = EA_RING_FRAMES - EA_MAX_IO_FRAMES;
/// `play_valid_from` value meaning "no play frame is valid" (SPEC 3.1).
pub const EA_PLAY_WINDOW_CLOSED: u64 = u64::MAX;
/// Send lead: the engine sends packet `[S, S+48)` at media time
/// `S + EA_TX_PATH_FRAMES` (0.25 ms after its first frame), which is the
/// time this Mac's audio needs to get on the wire (SPEC 3.1, 3.4). Used up
/// inside the receiver's latency; not reported to Core Audio. (Up to
/// 0.0.2-alpha.2 this was 96: one packet plus one TX wake.)
pub const EA_TX_PATH_FRAMES: u32 = 12;
/// Frames per AES67 packet the engine sends (1 ms at 48 kHz). By media time
/// `M` the engine may have sent frames up to
/// `M + EA_TX_PACKET_FRAMES - EA_TX_PATH_FRAMES` (SPEC 3.1).
pub const EA_TX_PACKET_FRAMES: u32 = 48;
/// Device safety offset reported to Core Audio (SPEC 3.4).
pub const EA_IO_SAFETY_FRAMES: u32 = 48;
/// Default receive buffer, 5 ms.
pub const EA_DEFAULT_REC_LATENCY_FRAMES: u32 = 240;
/// Default playout delay at the receiving device, 5 ms (SPEC 3.4).
pub const EA_DEFAULT_PLAY_LATENCY_FRAMES: u32 = 240;
/// Largest latency value in the header, 100 ms.
pub const EA_MAX_LATENCY_FRAMES: u32 = 4_800;
/// Smallest valid `rec_latency_frames` (`max(12, round(ms × 48))`, SPEC
/// 3.4). Header values below it are clamped up.
const MIN_REC_LATENCY_FRAMES: u32 = 12;
/// `total_size(1, 1)`.
pub const EA_SHM_MIN_TOTAL_SIZE: usize = 135_168;
/// `total_size(256, 256)`.
pub const EA_SHM_MAX_TOTAL_SIZE: usize = 33_558_528;

/// Byte offset of the play ring from the region start.
pub const EA_PLAY_RING_OFFSET: usize = EA_SHM_HEADER_SIZE;

/// Bytes of one ring of `ch` channels: `EA_RING_FRAMES × ch × 4`
/// (65536 × ch). The ring stride equals the channel count.
pub const fn ring_bytes(ch: u32) -> usize {
    EA_RING_FRAMES as usize * ch as usize * 4
}

/// Byte offset of the rec ring for `p` play channels: `4096 + 65536 × p`
/// (always 64-byte aligned).
pub const fn rec_ring_offset(p: u32) -> usize {
    EA_PLAY_RING_OFFSET + ring_bytes(p)
}

/// Total region size for `p` play and `r` rec channels:
/// `4096 + 65536 × (p + r)`.
pub const fn total_size(p: u32, r: u32) -> usize {
    rec_ring_offset(p) + ring_bytes(r)
}

/// True if `ch` is a valid per-direction channel count (1..=256).
#[inline]
pub const fn channels_valid(ch: u32) -> bool {
    ch >= EA_MIN_CHANNELS && ch <= EA_MAX_CHANNELS
}

/// `driver_flags` bit 0: the settings the driver applied differ from the
/// region's settings (a configuration change is wanted or in progress).
pub const DRIVER_FLAG_CHANGE_PENDING: u32 = 1;
/// `driver_flags` bit 1: the driver has written fields 240..259 at least
/// once into this region.
pub const DRIVER_FLAG_REPORTED: u32 = 2;

/// Default POSIX shm name on Linux (SPEC 2).
pub const EA_SHM_DEFAULT_NAME: &str = "/etheraudio-v2";

/// `engine_state`: engine stopped.
pub const ENGINE_STATE_STOPPED: u32 = 0;
/// `engine_state`: running on the free-run clock.
pub const ENGINE_STATE_FREERUN: u32 = 1;
/// `engine_state`: running, PTP-locked.
pub const ENGINE_STATE_PTP_LOCKED: u32 = 2;
/// `driver_state`: idle.
pub const DRIVER_STATE_IDLE: u32 = 0;
/// `driver_state`: IO running.
pub const DRIVER_STATE_IO_RUNNING: u32 = 1;

/// Max seqlock retries for readers on real-time threads (SPEC 3).
pub const SEQLOCK_RT_MAX_RETRIES: u32 = 4;
/// The engine counts as absent if its heartbeat is older than this (SPEC 3.2).
pub const ENGINE_STALE_NS: u64 = 2_000_000_000;

/// The 4096-byte shared memory header (SPEC 3). Never constructed by value:
/// obtain a reference through [`ShmView::header`].
#[repr(C)]
pub struct ShmHeader {
    /// 0: [`EA_SHM_MAGIC`]; stored last (Release) by [`ShmView::init_header`].
    pub magic: AtomicU32,
    /// 4: [`EA_SHM_VERSION`].
    pub version: AtomicU32,
    /// 8: 4096.
    pub header_size: AtomicU32,
    /// 12: 48000.
    pub sample_rate: AtomicU32,
    /// 16: P, channels apps play into (device output), 1..=256, fixed for
    /// the region's life.
    pub channels_play: AtomicU32,
    /// 20: R, channels apps record from (device input), 1..=256, fixed for
    /// the region's life.
    pub channels_rec: AtomicU32,
    /// 24: [`EA_RING_FRAMES`].
    pub ring_frames: AtomicU32,
    /// 28: 0.
    pub flags: AtomicU32,
    /// 32: byte offset of the play ring (4096).
    pub play_ring_offset: AtomicU64,
    /// 40: byte offset of the rec ring.
    pub rec_ring_offset: AtomicU64,
    /// 48: total region bytes.
    pub total_size: AtomicU64,
    /// 56: random nonzero id, new every engine start.
    pub engine_instance: AtomicU64,
    /// 64: 0 stopped, 1 free-run, 2 PTP-locked (engine writes).
    pub engine_state: AtomicU32,
    /// 68: 0 idle, 1 IO running (driver writes).
    pub driver_state: AtomicU32,
    /// 72: host ns, updated at least every 100 ms (engine writes).
    pub engine_heartbeat_ns: AtomicU64,
    /// 80: host ns, updated at least every 1 s while the driver has the
    /// region mapped and each IO cycle while running (driver writes).
    pub driver_heartbeat_ns: AtomicU64,
    _pad0: [u8; 40],
    /// 128: seqlock counter, odd while the clock block is being written.
    pub clock_seq: AtomicU32,
    /// 132: increments on clock discontinuity. Seqlock protected.
    pub clock_epoch: AtomicU32,
    /// 136: host ns at the anchor. Seqlock protected.
    pub anchor_host_ns: AtomicU64,
    /// 144: media sample time at the anchor. Seqlock protected.
    pub anchor_sample: AtomicU64,
    /// 152: host ns per media sample, f64 bits. Seqlock protected.
    pub ns_per_sample_bits: AtomicU64,
    _pad1: [u8; 32],
    /// 192: one past the highest sample time written into the play ring
    /// (driver writes, Release).
    pub play_written_until: AtomicU64,
    /// 200: one past the highest sample time written into the rec ring
    /// (engine writes, Release).
    pub rec_written_until: AtomicU64,
    /// 208: rec ring frames in `[rec_zeroed_until - ring_frames,
    /// rec_zeroed_until)` are zeroed or valid (engine writes, Release).
    pub rec_zeroed_until: AtomicU64,
    /// 216: first media sample time of the current play timeline, or
    /// [`EA_PLAY_WINDOW_CLOSED`] (driver writes, SPEC 3.1).
    pub play_valid_from: AtomicU64,
    /// 224: `clock_epoch` the current play timeline was written on (driver
    /// writes, SPEC 3.1).
    pub play_epoch: AtomicU32,
    /// 228: the receive buffer in frames, 12..=4800 (engine writes; before
    /// magic at init, then Release whenever `rx_latency_ms` changes).
    pub rec_latency_frames: AtomicU32,
    /// 232: output stream latency to report, 0..=4800 (engine writes).
    pub play_latency_frames: AtomicU32,
    /// 236: [`EA_IO_SAFETY_FRAMES`] (engine writes at init).
    pub safety_offset_frames: AtomicU32,
    /// 240: output channel count the Core Audio device currently has (0 =
    /// the driver has not written this region yet). Driver writes.
    pub driver_channels_play: AtomicU32,
    /// 244: input channel count the Core Audio device currently has (0 =
    /// not written yet). Driver writes.
    pub driver_channels_rec: AtomicU32,
    /// 248: input stream latency the Core Audio device currently reports.
    /// Driver writes.
    pub driver_rec_latency_frames: AtomicU32,
    /// 252: [`DRIVER_FLAG_CHANGE_PENDING`] | [`DRIVER_FLAG_REPORTED`].
    /// Driver writes, after 240..252 and 256 (Release).
    pub driver_flags: AtomicU32,
    /// 256: output stream latency the Core Audio device currently reports.
    /// Driver writes.
    pub driver_play_latency_frames: AtomicU32,
    _reserved: [u8; EA_SHM_HEADER_SIZE - 260],
}

// Compile-time layout checks (also asserted in tests).
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<ShmHeader>() == EA_SHM_HEADER_SIZE);
    assert!(offset_of!(ShmHeader, magic) == 0);
    assert!(offset_of!(ShmHeader, engine_state) == 64);
    assert!(offset_of!(ShmHeader, clock_seq) == 128);
    assert!(offset_of!(ShmHeader, ns_per_sample_bits) == 152);
    assert!(offset_of!(ShmHeader, play_written_until) == 192);
    assert!(offset_of!(ShmHeader, rec_zeroed_until) == 208);
    assert!(offset_of!(ShmHeader, play_valid_from) == 216);
    assert!(offset_of!(ShmHeader, play_epoch) == 224);
    assert!(offset_of!(ShmHeader, rec_latency_frames) == 228);
    assert!(offset_of!(ShmHeader, driver_channels_play) == 240);
    assert!(offset_of!(ShmHeader, driver_flags) == 252);
    assert!(offset_of!(ShmHeader, driver_play_latency_frames) == 256);
    assert!(EA_PLAY_VALID_FRAMES + EA_MAX_IO_FRAMES == EA_RING_FRAMES);
    assert!(total_size(64, 64) == 8_392_704);
    assert!(total_size(1, 1) == EA_SHM_MIN_TOTAL_SIZE);
    assert!(total_size(EA_MAX_CHANNELS, EA_MAX_CHANNELS) == EA_SHM_MAX_TOTAL_SIZE);
    assert!(ring_bytes(1) & 63 == 0);
};

/// What the driver reports about the Core Audio device in a region (header
/// fields 240..259 and 80; SPEC 3, 7.8 `driver.*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DriverReport {
    /// 240: output channels the device has (0 = not written yet).
    pub channels_play: u32,
    /// 244: input channels the device has (0 = not written yet).
    pub channels_rec: u32,
    /// 248: input stream latency the device reports.
    pub rec_latency_frames: u32,
    /// 256: output stream latency the device reports.
    pub play_latency_frames: u32,
    /// 252: `DRIVER_FLAG_*` bits.
    pub flags: u32,
    /// 80: `driver_heartbeat_ns`.
    pub heartbeat_ns: u64,
}

impl DriverReport {
    /// `driver_flags` bit 1: the driver wrote its fields into this region.
    pub fn reported(&self) -> bool {
        self.flags & DRIVER_FLAG_REPORTED != 0
    }

    /// `driver_flags` bit 0: a configuration change is wanted or running.
    pub fn change_pending(&self) -> bool {
        self.flags & DRIVER_FLAG_CHANGE_PENDING != 0
    }
}

/// The play ring frames the engine may send as audio (SPEC 3.1):
/// `[lo, hi)`, all written by the driver's current play timeline. Every
/// other frame is silence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayWindow {
    /// First valid frame.
    pub lo: u64,
    /// One past the last valid frame (`lo == hi`: nothing is valid).
    pub hi: u64,
    /// `play_valid_from` and `play_epoch` as read;
    /// [`ShmHeader::play_window_intact`] compares against them after the
    /// frames were copied.
    pub valid_from: u64,
    /// See `valid_from`.
    pub epoch: u32,
    /// `driver_state == 1` (an empty window while the driver runs is an
    /// underrun; while it is idle it is not).
    pub driver_running: bool,
}

impl PlayWindow {
    /// Nothing is valid.
    pub const EMPTY: PlayWindow = PlayWindow {
        lo: 0,
        hi: 0,
        valid_from: EA_PLAY_WINDOW_CLOSED,
        epoch: 0,
        driver_running: false,
    };

    /// The SPEC 3.1 rule applied to one consistent snapshot of the play
    /// fields. `epoch` is the clock epoch of the anchor the reader uses for
    /// `M_now`. Pure.
    pub fn from_fields(
        driver_running: bool,
        valid_from: u64,
        play_epoch: u32,
        written_until: u64,
        epoch: u32,
    ) -> PlayWindow {
        let lo = valid_from.max(written_until.saturating_sub(EA_PLAY_VALID_FRAMES as u64));
        if !driver_running
            || valid_from == EA_PLAY_WINDOW_CLOSED
            || play_epoch != epoch
            || written_until <= lo
        {
            return PlayWindow {
                driver_running,
                ..PlayWindow::EMPTY
            };
        }
        PlayWindow {
            lo,
            hi: written_until,
            valid_from,
            epoch: play_epoch,
            driver_running,
        }
    }

    /// True if no frame is valid.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.hi <= self.lo
    }

    /// The valid sub-range of `[s, e)`; empty (`start == end`) when none
    /// of it is valid.
    #[inline]
    pub fn clip(&self, s: u64, e: u64) -> (u64, u64) {
        let lo = s.max(self.lo);
        let hi = e.min(self.hi);
        if hi <= lo {
            (s, s)
        } else {
            (lo, hi)
        }
    }
}

impl ShmHeader {
    /// Reads the engine's play window (SPEC 3.1): `driver_state`, then
    /// `play_valid_from`, `play_epoch` and `play_written_until` (all
    /// Acquire, in this order). `epoch` is the clock epoch of the reader's
    /// anchor. The three play fields are not one atomic snapshot: frames
    /// copied out of the window are only valid if
    /// [`play_window_intact`](Self::play_window_intact) holds afterwards.
    /// RT-safe (four atomic loads).
    pub fn play_window(&self, epoch: u32) -> PlayWindow {
        let running = self.driver_state.load(Ordering::Acquire) == DRIVER_STATE_IO_RUNNING;
        let v = self.play_valid_from.load(Ordering::Acquire);
        let e = self.play_epoch.load(Ordering::Acquire);
        let p = self.play_written_until.load(Ordering::Acquire);
        PlayWindow::from_fields(running, v, e, p, epoch)
    }

    /// Call after copying frames `[copied_lo, ..)` of `w` out of the play
    /// ring (`copied_lo` is the first copied frame, inside `w`): false if
    /// the copied frames may not be what `w` promised, in which case they
    /// must be replaced by silence (SPEC 3.1). That is the case if
    ///
    /// - the driver started another play timeline since `w` was read (the
    ///   copied frames may then be that timeline's audio for other media
    ///   times, or `w` may pair one timeline's start with another's end), or
    /// - the current timeline moved on so far that its later frames may
    ///   have overwritten (lapped) the copied ring slots:
    ///   `copied_lo < play_written_until − EA_PLAY_VALID_FRAMES` now. The
    ///   driver writes at most EA_MAX_IO_FRAMES frames past the value it
    ///   last published and issues a release fence between publishing and
    ///   writing on, so a reader that copied a lapped frame reloads a
    ///   `play_written_until` at or after that publication in its
    ///   modification order. That value may be lower (the first value of a
    ///   newer timeline), so it is loaded with Acquire before
    ///   `play_valid_from` and `play_epoch`: a reader that sees a newer
    ///   timeline's value also sees that timeline's `play_valid_from`
    ///   (or the closed marker) and `play_epoch`, and rejects the copy.
    ///
    /// Acquire fence, then three loads (the first Acquire). RT-safe.
    pub fn play_window_intact(&self, w: &PlayWindow, copied_lo: u64) -> bool {
        // Pairs with the driver's release fence after publishing, for frames
        // copied out of the ring before this call.
        fence(Ordering::Acquire);
        // Acquire (not Relaxed): orders the two loads below after it, so a
        // value stored by BeginPlayTimeline is never paired with the
        // previous timeline's play_valid_from/play_epoch (SPEC 3.1).
        let p_now = self.play_written_until.load(Ordering::Acquire);
        self.play_valid_from.load(Ordering::Relaxed) == w.valid_from
            && self.play_epoch.load(Ordering::Relaxed) == w.epoch
            && copied_lo >= p_now.saturating_sub(EA_PLAY_VALID_FRAMES as u64)
    }

    /// Driver side (SPEC 3.1): closes the play window, so the engine sends
    /// silence until the next play timeline starts. Used before
    /// `driver_state` becomes 1 and when IO stops. Only for driver
    /// stand-ins (`etheraudio shm tone`, tests); the real driver is C++.
    pub fn close_play_window(&self) {
        self.play_valid_from
            .store(EA_PLAY_WINDOW_CLOSED, Ordering::Release);
    }

    /// Driver side (SPEC 3.1): starts a play timeline at media time
    /// `start` on clock epoch `epoch`. Call before writing the timeline's
    /// first frames, then publish them with
    /// [`publish_play_written_until`](Self::publish_play_written_until).
    pub fn begin_play_timeline(&self, start: u64, epoch: u32) {
        self.play_valid_from
            .store(EA_PLAY_WINDOW_CLOSED, Ordering::Relaxed);
        self.play_epoch.store(epoch, Ordering::Release);
        self.play_written_until.store(start, Ordering::Release);
        self.play_valid_from.store(start, Ordering::Release);
        // Orders the stores above before the ring writes that follow, for
        // readers that check play_window_intact after copying frames.
        fence(Ordering::Release);
    }

    /// Driver side (SPEC 3.1): publishes frames written on the current play
    /// timeline: `play_written_until = max(play_written_until, end)`
    /// (Release), then a release fence. Single writer.
    pub fn publish_play_written_until(&self, end: u64) {
        if end > self.play_written_until.load(Ordering::Relaxed) {
            self.play_written_until.store(end, Ordering::Release);
            // Orders the store above before the ring writes that follow, so
            // a reader that copied a frame written after this publication
            // also sees at least `end` in play_window_intact (lap check).
            fence(Ordering::Release);
        }
    }

    /// Publishes a clock anchor through the seqlock (SPEC 3). Single writer
    /// (the engine) only. Lock free and allocation free.
    pub fn write_clock(&self, a: &ClockAnchor) {
        let s = self.clock_seq.load(Ordering::Relaxed);
        // Odd: write in progress. The Release fence orders this store before
        // the field stores below for any reader that observes a field.
        self.clock_seq
            .store(s.wrapping_add(1) | 1, Ordering::Relaxed);
        fence(Ordering::Release);
        self.clock_epoch.store(a.epoch, Ordering::Relaxed);
        self.anchor_host_ns.store(a.host_ns, Ordering::Relaxed);
        self.anchor_sample.store(a.sample, Ordering::Relaxed);
        self.ns_per_sample_bits
            .store(a.ns_per_sample.to_bits(), Ordering::Relaxed);
        // Even again: Release publishes the fields.
        self.clock_seq
            .store((s.wrapping_add(1) | 1).wrapping_add(1), Ordering::Release);
    }

    /// Reads the clock anchor through the seqlock, retrying at most
    /// `max_retries` times after the first attempt (use
    /// [`SEQLOCK_RT_MAX_RETRIES`] on real-time threads and fall back to the
    /// last good copy on `None`). Returns `None` if no consistent snapshot was
    /// obtained, or if no valid anchor has been published yet
    /// (`ns_per_sample` not finite and positive). RT-safe.
    pub fn read_clock(&self, max_retries: u32) -> Option<ClockAnchor> {
        for _ in 0..=max_retries {
            let s1 = self.clock_seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                core::hint::spin_loop();
                continue;
            }
            let epoch = self.clock_epoch.load(Ordering::Relaxed);
            let host_ns = self.anchor_host_ns.load(Ordering::Relaxed);
            let sample = self.anchor_sample.load(Ordering::Relaxed);
            let nps = f64::from_bits(self.ns_per_sample_bits.load(Ordering::Relaxed));
            fence(Ordering::Acquire);
            let s2 = self.clock_seq.load(Ordering::Relaxed);
            if s1 == s2 {
                let a = ClockAnchor::new(host_ns, sample, nps, epoch);
                return a.is_valid().then_some(a);
            }
            core::hint::spin_loop();
        }
        None
    }

    /// Non-real-time read: retries (yielding the thread) for up to ~1000
    /// attempts. `None` if nothing valid was published or the writer appears
    /// stuck mid-update.
    pub fn read_clock_blocking(&self) -> Option<ClockAnchor> {
        for _ in 0..1000 {
            if let Some(a) = self.read_clock(SEQLOCK_RT_MAX_RETRIES) {
                return Some(a);
            }
            if self.clock_seq.load(Ordering::Acquire) & 1 == 0 {
                // Stable but invalid: nothing published yet.
                return None;
            }
            std::thread::yield_now();
        }
        None
    }

    /// True if the engine is running and its heartbeat is at most
    /// [`ENGINE_STALE_NS`] old at `now_host_ns` (SPEC 3.2). RT-safe.
    pub fn engine_alive(&self, now_host_ns: u64) -> bool {
        self.engine_state.load(Ordering::Acquire) != ENGINE_STATE_STOPPED
            && now_host_ns.saturating_sub(self.engine_heartbeat_ns.load(Ordering::Acquire))
                <= ENGINE_STALE_NS
    }

    /// P: device output channels (play ring stride). Relaxed: written once
    /// before `magic`; trust it only after [`validate`](Self::validate).
    pub fn channels_play(&self) -> u32 {
        self.channels_play.load(Ordering::Relaxed)
    }

    /// R: device input channels (rec ring stride). See
    /// [`channels_play`](Self::channels_play).
    pub fn channels_rec(&self) -> u32 {
        self.channels_rec.load(Ordering::Relaxed)
    }

    /// Engine side (SPEC 3, 3.4): stores the receive buffer in frames
    /// (Release), clamped to 12..=4800. Call after the stream table that uses
    /// the new value has been published.
    pub fn set_rec_latency_frames(&self, v: u32) {
        self.rec_latency_frames.store(
            v.clamp(MIN_REC_LATENCY_FRAMES, EA_MAX_LATENCY_FRAMES),
            Ordering::Release,
        );
    }

    /// The receive buffer in frames (Acquire).
    pub fn rec_latency_frames(&self) -> u32 {
        self.rec_latency_frames.load(Ordering::Acquire)
    }

    /// Engine side (SPEC 3.4): stores the output stream latency to report
    /// (Release), clamped to 0..=4800.
    pub fn set_play_latency_frames(&self, v: u32) {
        self.play_latency_frames
            .store(v.min(EA_MAX_LATENCY_FRAMES), Ordering::Release);
    }

    /// The output stream latency to report (Acquire).
    pub fn play_latency_frames(&self) -> u32 {
        self.play_latency_frames.load(Ordering::Acquire)
    }

    /// The device safety offset to report (Acquire).
    pub fn safety_offset_frames(&self) -> u32 {
        self.safety_offset_frames.load(Ordering::Acquire)
    }

    /// What the driver reports about the Core Audio device (SPEC 3, 7.8):
    /// Acquire loads of `driver_flags` first (the driver stores it last),
    /// then 240..259 and `driver_heartbeat_ns`. Not RT-relevant.
    pub fn driver_report(&self) -> DriverReport {
        let a = Ordering::Acquire;
        let flags = self.driver_flags.load(a);
        DriverReport {
            channels_play: self.driver_channels_play.load(a),
            channels_rec: self.driver_channels_rec.load(a),
            rec_latency_frames: self.driver_rec_latency_frames.load(a),
            play_latency_frames: self.driver_play_latency_frames.load(a),
            flags,
            heartbeat_ns: self.driver_heartbeat_ns.load(a),
        }
    }

    /// Driver side (SPEC 9.3 `WriteApplied`): stores what the Core Audio
    /// device currently has into 240, 244, 248 and 256, then `driver_flags`
    /// = [`DRIVER_FLAG_REPORTED`] | ([`DRIVER_FLAG_CHANGE_PENDING`] if
    /// `differs`), all Release. Only for driver stand-ins (tests, tools); the
    /// real driver is C++.
    pub fn write_driver_applied(
        &self,
        channels_play: u32,
        channels_rec: u32,
        rec_latency_frames: u32,
        play_latency_frames: u32,
        differs: bool,
    ) {
        let r = Ordering::Release;
        self.driver_channels_play.store(channels_play, r);
        self.driver_channels_rec.store(channels_rec, r);
        self.driver_rec_latency_frames.store(rec_latency_frames, r);
        self.driver_play_latency_frames
            .store(play_latency_frames, r);
        let pending = if differs {
            DRIVER_FLAG_CHANGE_PENDING
        } else {
            0
        };
        self.driver_flags.store(DRIVER_FLAG_REPORTED | pending, r);
    }

    /// Validates the header (SPEC 3, same rules as the driver's
    /// `ValidateHeader`): magic (Acquire), version 2, header size, sample
    /// rate, 1 ≤ P ≤ 256, 1 ≤ R ≤ 256, ring frames, play ring offset 4096,
    /// rec ring offset = `rec_ring_offset(P)`, total size =
    /// `total_size(P, R)`, `engine_instance` ≠ 0, and a mapping of
    /// `mapped_len` bytes that covers the total size.
    pub fn validate(&self, mapped_len: usize) -> Result<(), ShmError> {
        let magic = self.magic.load(Ordering::Acquire);
        if magic != EA_SHM_MAGIC {
            return Err(ShmError::BadMagic(magic));
        }
        let version = self.version.load(Ordering::Relaxed);
        if version != EA_SHM_VERSION {
            return Err(ShmError::BadVersion(version));
        }
        let r = Ordering::Relaxed;
        let p = self.channels_play.load(r);
        let rec = self.channels_rec.load(r);
        let counts_ok = channels_valid(p) && channels_valid(rec);
        let checks: [(bool, &'static str); 9] = [
            (
                self.header_size.load(r) as usize == EA_SHM_HEADER_SIZE,
                "header_size",
            ),
            (self.sample_rate.load(r) == EA_SAMPLE_RATE, "sample_rate"),
            (channels_valid(p), "channels_play"),
            (channels_valid(rec), "channels_rec"),
            (self.ring_frames.load(r) == EA_RING_FRAMES, "ring_frames"),
            (
                self.play_ring_offset.load(r) == EA_PLAY_RING_OFFSET as u64,
                "play_ring_offset",
            ),
            (
                counts_ok && self.rec_ring_offset.load(r) == rec_ring_offset(p) as u64,
                "rec_ring_offset",
            ),
            (
                counts_ok && self.total_size.load(r) == total_size(p, rec) as u64,
                "total_size",
            ),
            (self.engine_instance.load(r) != 0, "engine_instance"),
        ];
        if let Some((_, what)) = checks.iter().find(|(ok, _)| !ok) {
            return Err(ShmError::Layout(what));
        }
        let needed = total_size(p, rec);
        if mapped_len < needed {
            return Err(ShmError::TooSmall {
                len: mapped_len,
                needed,
            });
        }
        Ok(())
    }
}

/// Errors from mapping or validating the shared memory region.
#[derive(Debug, Error)]
pub enum ShmError {
    /// A null base pointer was supplied.
    #[error("null shared memory pointer")]
    Null,
    /// The base pointer is not 64-byte aligned.
    #[error("shared memory base is not 64-byte aligned")]
    Misaligned,
    /// The mapping is smaller than the layout requires.
    #[error("shared memory too small: {len} < {needed} bytes")]
    TooSmall {
        /// Mapped length.
        len: usize,
        /// Required length.
        needed: usize,
    },
    /// The magic number does not match (not initialised, or foreign).
    #[error("bad shared memory magic {0:#010x}")]
    BadMagic(u32),
    /// Unsupported layout version.
    #[error("unsupported shared memory version {0}")]
    BadVersion(u32),
    /// A header geometry field does not match this build.
    #[error("shared memory layout mismatch: {0}")]
    Layout(&'static str),
    /// The POSIX shm name is invalid (must be "/name", ≤ 31 bytes, no NUL or
    /// further '/').
    #[error("invalid shared memory name")]
    InvalidName,
    /// An OS call failed.
    #[error("{op} failed: {source}")]
    Os {
        /// The failing call.
        op: &'static str,
        /// The OS error.
        #[source]
        source: std::io::Error,
    },
}

/// A non-owning view of a mapped shared memory region (at least the
/// 4096-byte header). `Send + Sync`: every access is atomic.
#[derive(Debug)]
pub struct ShmView {
    base: NonNull<u8>,
    len: usize,
}

// SAFETY: the region is only accessed through atomics (header, rings).
unsafe impl Send for ShmView {}
// SAFETY: as above.
unsafe impl Sync for ShmView {}

impl ShmView {
    /// Wraps a mapped region. Checks only for null, 64-byte alignment and a
    /// length of at least [`EA_SHM_HEADER_SIZE`]; does not check contents
    /// (see [`ShmView::validate`]; the rings are sized by the header's
    /// channel counts).
    ///
    /// # Safety
    /// `ptr` must stay valid for reads and writes of `len` bytes for as long
    /// as the view (and any reference or [`Ring`] derived from it) is in use,
    /// and the memory must only be accessed with atomic or race-tolerant
    /// operations by others (other processes, other views).
    pub unsafe fn from_raw(ptr: *mut u8, len: usize) -> Result<ShmView, ShmError> {
        let base = NonNull::new(ptr).ok_or(ShmError::Null)?;
        if ptr as usize & 63 != 0 {
            return Err(ShmError::Misaligned);
        }
        if len < EA_SHM_HEADER_SIZE {
            return Err(ShmError::TooSmall {
                len,
                needed: EA_SHM_HEADER_SIZE,
            });
        }
        Ok(ShmView { base, len })
    }

    /// Base pointer of the region.
    pub fn as_ptr(&self) -> *mut u8 {
        self.base.as_ptr()
    }

    /// Mapped length in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Always false (a view is at least [`EA_SHM_HEADER_SIZE`] bytes).
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The header.
    pub fn header(&self) -> &ShmHeader {
        // SAFETY: base is valid, 64-byte aligned and at least 4096 bytes;
        // ShmHeader consists of atomics and padding only.
        unsafe { &*self.base.as_ptr().cast::<ShmHeader>() }
    }

    /// Validates the header (magic, version, geometry, mapping size).
    pub fn validate(&self) -> Result<(), ShmError> {
        self.header().validate(self.len)
    }

    /// Initialises the region (engine only): zeroes the header and both
    /// rings (`total_size(channels_play, channels_rec)` bytes), writes every
    /// header field including `rec_latency_frames` (clamped to 12..=4800),
    /// `play_latency_frames` (clamped to 0..=4800) and
    /// `safety_offset_frames` = [`EA_IO_SAFETY_FRAMES`], and stores `magic`
    /// last with Release ordering. `engine_state` is left at
    /// [`ENGINE_STATE_STOPPED`]; the clock block is unpublished (all zero);
    /// the driver fields 240..259 are 0 (not written by a driver yet).
    ///
    /// Requires `&mut self` so no header references from this view are live.
    ///
    /// # Panics
    /// If `engine_instance` is 0, a count is outside 1..=256, or the mapping
    /// is smaller than `total_size(channels_play, channels_rec)`.
    pub fn init_header(
        &mut self,
        engine_instance: u64,
        channels_play: u32,
        channels_rec: u32,
        rec_latency_frames: u32,
        play_latency_frames: u32,
    ) {
        assert!(engine_instance != 0, "engine_instance must be nonzero");
        assert!(
            channels_valid(channels_play) && channels_valid(channels_rec),
            "channel counts must be 1..=256 (got {channels_play} x {channels_rec})"
        );
        let total = total_size(channels_play, channels_rec);
        assert!(
            self.len >= total,
            "shared memory mapping of {} bytes is smaller than {total}",
            self.len
        );
        // SAFETY: the region is valid for `total` bytes (checked above) and
        // no Rust reference into it is live (&mut self).
        unsafe { core::ptr::write_bytes(self.base.as_ptr(), 0, total) };
        let h = self.header();
        let r = Ordering::Relaxed;
        h.version.store(EA_SHM_VERSION, r);
        h.header_size.store(EA_SHM_HEADER_SIZE as u32, r);
        h.sample_rate.store(EA_SAMPLE_RATE, r);
        h.channels_play.store(channels_play, r);
        h.channels_rec.store(channels_rec, r);
        h.ring_frames.store(EA_RING_FRAMES, r);
        h.flags.store(0, r);
        h.play_ring_offset.store(EA_PLAY_RING_OFFSET as u64, r);
        h.rec_ring_offset
            .store(rec_ring_offset(channels_play) as u64, r);
        h.total_size.store(total as u64, r);
        h.engine_instance.store(engine_instance, r);
        h.engine_state.store(ENGINE_STATE_STOPPED, r);
        h.rec_latency_frames.store(
            rec_latency_frames.clamp(MIN_REC_LATENCY_FRAMES, EA_MAX_LATENCY_FRAMES),
            r,
        );
        h.play_latency_frames
            .store(play_latency_frames.min(EA_MAX_LATENCY_FRAMES), r);
        h.safety_offset_frames.store(EA_IO_SAFETY_FRAMES, r);
        h.magic.store(EA_SHM_MAGIC, Ordering::Release);
    }

    /// The channel counts (P, R) from the header.
    ///
    /// # Panics
    /// If the counts are outside 1..=256 or the rings they describe do not
    /// fit in the mapping (call [`validate`](Self::validate) or
    /// [`init_header`](Self::init_header) first). This guard keeps every
    /// ring access inside the mapping even for a corrupt header.
    pub fn geometry(&self) -> (u32, u32) {
        let h = self.header();
        let (p, r) = (h.channels_play(), h.channels_rec());
        assert!(
            channels_valid(p) && channels_valid(r) && total_size(p, r) <= self.len,
            "shared memory geometry {p} x {r} invalid for a {}-byte mapping",
            self.len
        );
        (p, r)
    }

    /// Raw pointer to the play ring (interleaved f32, P channels × 16384
    /// frames). Panics like [`geometry`](Self::geometry).
    pub fn play_ring_ptr(&self) -> *mut f32 {
        let _ = self.geometry();
        // SAFETY: offset is within the region (geometry fits the mapping).
        unsafe { self.base.as_ptr().add(EA_PLAY_RING_OFFSET).cast::<f32>() }
    }

    /// Raw pointer to the rec ring (interleaved f32, R channels × 16384
    /// frames). Panics like [`geometry`](Self::geometry).
    pub fn rec_ring_ptr(&self) -> *mut f32 {
        let (p, _) = self.geometry();
        // SAFETY: offset is within the region (geometry fits the mapping).
        unsafe { self.base.as_ptr().add(rec_ring_offset(p)).cast::<f32>() }
    }

    /// The play ring (apps → network; driver writes, engine reads), stride
    /// P. Panics like [`geometry`](Self::geometry).
    pub fn play_ring(&self) -> Ring<'_> {
        let (p, _) = self.geometry();
        // SAFETY: the ring lies within the region, which outlives &self.
        unsafe { Ring::from_raw(self.play_ring_ptr(), EA_RING_FRAMES as usize, p as usize) }
    }

    /// The rec ring (network → apps; engine writes, driver reads), stride
    /// R. Panics like [`geometry`](Self::geometry).
    pub fn rec_ring(&self) -> Ring<'_> {
        let (_, r) = self.geometry();
        // SAFETY: the ring lies within the region, which outlives &self.
        unsafe { Ring::from_raw(self.rec_ring_ptr(), EA_RING_FRAMES as usize, r as usize) }
    }
}

/// Generates a random nonzero `engine_instance` from the OS RNG.
pub fn random_engine_instance() -> u64 {
    let mut b = [0u8; 8];
    loop {
        if getrandom::getrandom(&mut b).is_err() {
            // Fall back to the clock if the RNG is unavailable.
            let t = crate::hostclock::realtime_ns() ^ crate::hostclock::host_ns().rotate_left(32);
            b = t.to_le_bytes();
        }
        let v = u64::from_le_bytes(b);
        if v != 0 {
            return v;
        }
    }
}

#[cfg(unix)]
pub use posix::PosixShm;

#[cfg(unix)]
mod posix {
    use super::*;
    use std::ffi::CString;
    use std::io;

    /// An owned POSIX shared memory mapping (`shm_open` + `mmap`). Unmaps on
    /// drop; never unlinks implicitly (use [`PosixShm::unlink`]).
    ///
    /// Used by the engine on Linux (SPEC 4) and by tests/tools on both
    /// Linux and macOS.
    #[derive(Debug)]
    pub struct PosixShm {
        view: ShmView,
        map_len: usize,
        name: String,
    }

    fn os_err(op: &'static str) -> ShmError {
        ShmError::Os {
            op,
            source: io::Error::last_os_error(),
        }
    }

    fn c_name(name: &str) -> Result<CString, ShmError> {
        let ok = name.len() >= 2
            && name.len() <= 31
            && name.starts_with('/')
            && !name[1..].contains('/');
        if !ok {
            return Err(ShmError::InvalidName);
        }
        CString::new(name).map_err(|_| ShmError::InvalidName)
    }

    fn shm_open(name: &CString, oflag: libc::c_int, mode: u32) -> libc::c_int {
        // SAFETY: valid NUL-terminated name. On Apple shm_open is variadic and
        // takes the mode as a promoted unsigned int.
        #[cfg(target_vendor = "apple")]
        unsafe {
            libc::shm_open(name.as_ptr(), oflag, mode as libc::c_uint)
        }
        // SAFETY: as above.
        #[cfg(not(target_vendor = "apple"))]
        unsafe {
            libc::shm_open(name.as_ptr(), oflag, mode as libc::mode_t)
        }
    }

    fn map(fd: libc::c_int, len: usize) -> Result<*mut u8, ShmError> {
        // SAFETY: fd is a valid shm descriptor of at least len bytes.
        let p = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            Err(os_err("mmap"))
        } else {
            Ok(p.cast::<u8>())
        }
    }

    impl PosixShm {
        /// Engine side: unlinks any stale region with this name, creates a
        /// new one (`O_CREAT|O_EXCL|O_RDWR`, mode 0660, enforced with fchmod
        /// except on macOS, which does not support fchmod on shm objects),
        /// sizes it to `total_size(channels_play, channels_rec)`, maps it
        /// and runs [`ShmView::init_header`] with the given values.
        /// `engine_instance` must be nonzero; counts outside 1..=256 give
        /// [`ShmError::Layout`].
        pub fn create(
            name: &str,
            engine_instance: u64,
            channels_play: u32,
            channels_rec: u32,
            rec_latency_frames: u32,
            play_latency_frames: u32,
        ) -> Result<PosixShm, ShmError> {
            if !channels_valid(channels_play) {
                return Err(ShmError::Layout("channels_play"));
            }
            if !channels_valid(channels_rec) {
                return Err(ShmError::Layout("channels_rec"));
            }
            let size = total_size(channels_play, channels_rec);
            let cname = c_name(name)?;
            Self::unlink(name)?;
            let fd = shm_open(&cname, libc::O_CREAT | libc::O_EXCL | libc::O_RDWR, 0o660);
            if fd < 0 {
                return Err(os_err("shm_open"));
            }
            let result = (|| {
                // Enforce 0660 regardless of the umask. macOS rejects fchmod
                // on POSIX shm objects with EINVAL (seen on macOS 27), so
                // there the mode passed to shm_open (minus the umask)
                // stands. POSIX shm is only the Linux and test path on
                // macOS; the installed engine shares memory over Mach.
                #[cfg(not(target_vendor = "apple"))]
                // SAFETY: valid fd.
                if unsafe { libc::fchmod(fd, 0o660) } != 0 {
                    return Err(os_err("fchmod"));
                }
                // SAFETY: valid fd.
                if unsafe { libc::ftruncate(fd, size as libc::off_t) } != 0 {
                    return Err(os_err("ftruncate"));
                }
                map(fd, size)
            })();
            // SAFETY: fd is valid; the mapping stays alive after close.
            unsafe { libc::close(fd) };
            let ptr = match result {
                Ok(p) => p,
                Err(e) => {
                    let _ = Self::unlink(name);
                    return Err(e);
                }
            };
            // SAFETY: ptr maps `size` bytes until we munmap in Drop.
            let view = match unsafe { ShmView::from_raw(ptr, size) } {
                Ok(v) => v,
                Err(e) => {
                    // SAFETY: unmapping the mapping we just created.
                    unsafe { libc::munmap(ptr.cast(), size) };
                    return Err(e);
                }
            };
            let mut shm = PosixShm {
                view,
                map_len: size,
                name: name.to_owned(),
            };
            shm.view.init_header(
                engine_instance,
                channels_play,
                channels_rec,
                rec_latency_frames,
                play_latency_frames,
            );
            Ok(shm)
        }

        /// Client side: opens an existing region read/write, maps it (the
        /// object's size, at most [`EA_SHM_MAX_TOTAL_SIZE`]) and validates
        /// magic, version, geometry and size. The returned view is exactly
        /// the header's `total_size` long: macOS rounds POSIX shm objects
        /// up to its 16 KiB page size, so `st_size` can be larger than the
        /// region (the extra tail is mapped but never part of the view).
        pub fn open(name: &str) -> Result<PosixShm, ShmError> {
            let cname = c_name(name)?;
            let fd = shm_open(&cname, libc::O_RDWR, 0);
            if fd < 0 {
                return Err(os_err("shm_open"));
            }
            let result = (|| {
                // SAFETY: zeroed stat is a valid out buffer.
                let mut st: libc::stat = unsafe { core::mem::zeroed() };
                // SAFETY: valid fd and out pointer.
                if unsafe { libc::fstat(fd, &mut st) } != 0 {
                    return Err(os_err("fstat"));
                }
                let size = usize::try_from(st.st_size).unwrap_or(0);
                if size < EA_SHM_MIN_TOTAL_SIZE {
                    return Err(ShmError::TooSmall {
                        len: size,
                        needed: EA_SHM_MIN_TOTAL_SIZE,
                    });
                }
                let size = size.min(EA_SHM_MAX_TOTAL_SIZE);
                map(fd, size).map(|p| (p, size))
            })();
            // SAFETY: valid fd; mapping survives close.
            unsafe { libc::close(fd) };
            let (ptr, size) = result?;
            let mut shm = PosixShm {
                // SAFETY: ptr maps `size` bytes until Drop.
                view: match unsafe { ShmView::from_raw(ptr, size) } {
                    Ok(v) => v,
                    Err(e) => {
                        // SAFETY: unmapping our own mapping.
                        unsafe { libc::munmap(ptr.cast(), size) };
                        return Err(e);
                    }
                },
                map_len: size,
                name: name.to_owned(),
            };
            // On error `shm` is dropped and unmapped.
            shm.view.validate()?;
            let total = shm.view.header().total_size.load(Ordering::Relaxed) as usize;
            if total < shm.view.len() {
                // SAFETY: validate() checked total <= the mapped length; the
                // mapping (map_len bytes) lives until Drop.
                shm.view = unsafe { ShmView::from_raw(ptr, total) }?;
            }
            Ok(shm)
        }

        /// Removes the name (existing mappings stay valid). A missing name is
        /// not an error.
        pub fn unlink(name: &str) -> Result<(), ShmError> {
            let cname = c_name(name)?;
            // SAFETY: valid NUL-terminated name.
            if unsafe { libc::shm_unlink(cname.as_ptr()) } != 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() != Some(libc::ENOENT) {
                    return Err(ShmError::Os {
                        op: "shm_unlink",
                        source: e,
                    });
                }
            }
            Ok(())
        }

        /// The shm name this mapping was opened with.
        pub fn name(&self) -> &str {
            &self.name
        }

        /// The mapped view.
        pub fn view(&self) -> &ShmView {
            &self.view
        }

        /// Mutable view (for [`ShmView::init_header`]).
        pub fn view_mut(&mut self) -> &mut ShmView {
            &mut self.view
        }
    }

    impl core::ops::Deref for PosixShm {
        type Target = ShmView;
        fn deref(&self) -> &ShmView {
            &self.view
        }
    }

    impl Drop for PosixShm {
        fn drop(&mut self) {
            // SAFETY: we own this mapping; no borrows of the view outlive self.
            unsafe { libc::munmap(self.view.as_ptr().cast(), self.map_len) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::NOMINAL_NS_PER_SAMPLE;
    use core::mem::{offset_of, size_of};

    #[test]
    fn constants() {
        assert_eq!(EA_SHM_MAGIC.to_le_bytes(), *b"EAH1");
        assert_eq!(EA_SHM_VERSION, 2);
        assert_eq!(EA_PLAY_RING_OFFSET, 4096);
        assert_eq!((EA_MIN_CHANNELS, EA_MAX_CHANNELS), (1, 256));
        assert_eq!(EA_DEFAULT_CHANNELS, 64);
        assert!(EA_RING_FRAMES.is_power_of_two());
        assert_eq!(EA_TX_PATH_FRAMES, 12);
        assert_eq!(EA_IO_SAFETY_FRAMES, 48);
        assert_eq!(EA_DEFAULT_REC_LATENCY_FRAMES, 240);
        assert_eq!(EA_DEFAULT_PLAY_LATENCY_FRAMES, 240);
        assert_eq!(EA_MAX_LATENCY_FRAMES, 4800);
        assert_eq!(EA_SHM_MIN_TOTAL_SIZE, total_size(1, 1));
        assert_eq!(EA_SHM_MAX_TOTAL_SIZE, total_size(256, 256));
        assert_eq!(EA_SHM_DEFAULT_NAME, "/etheraudio-v2");
        assert_eq!((DRIVER_FLAG_CHANGE_PENDING, DRIVER_FLAG_REPORTED), (1, 2));
    }

    /// The SPEC 3 geometry table.
    #[test]
    fn geometry_table() {
        assert_eq!(ring_bytes(1), 65_536);
        assert_eq!(ring_bytes(64), 4_194_304);
        for (p, r, rec_off, total) in [
            (1, 1, 69_632, 135_168),
            (2, 2, 135_168, 266_240),
            (64, 64, 4_198_400, 8_392_704),
            (128, 32, 8_392_704, 10_489_856),
            (256, 256, 16_781_312, 33_558_528),
        ] {
            assert_eq!(rec_ring_offset(p), rec_off, "{p} x {r}");
            assert_eq!(total_size(p, r), total, "{p} x {r}");
            assert_eq!(rec_ring_offset(p) % 64, 0);
        }
        // 8 x 4 (the engine's region geometry test, SPEC 13.5).
        assert_eq!(total_size(8, 4), 790_528);
        assert!(channels_valid(1) && channels_valid(256));
        assert!(!channels_valid(0) && !channels_valid(257));
    }

    #[test]
    fn header_offsets_match_spec() {
        assert_eq!(size_of::<ShmHeader>(), 4096);
        assert_eq!(offset_of!(ShmHeader, magic), 0);
        assert_eq!(offset_of!(ShmHeader, version), 4);
        assert_eq!(offset_of!(ShmHeader, header_size), 8);
        assert_eq!(offset_of!(ShmHeader, sample_rate), 12);
        assert_eq!(offset_of!(ShmHeader, channels_play), 16);
        assert_eq!(offset_of!(ShmHeader, channels_rec), 20);
        assert_eq!(offset_of!(ShmHeader, ring_frames), 24);
        assert_eq!(offset_of!(ShmHeader, flags), 28);
        assert_eq!(offset_of!(ShmHeader, play_ring_offset), 32);
        assert_eq!(offset_of!(ShmHeader, rec_ring_offset), 40);
        assert_eq!(offset_of!(ShmHeader, total_size), 48);
        assert_eq!(offset_of!(ShmHeader, engine_instance), 56);
        assert_eq!(offset_of!(ShmHeader, engine_state), 64);
        assert_eq!(offset_of!(ShmHeader, driver_state), 68);
        assert_eq!(offset_of!(ShmHeader, engine_heartbeat_ns), 72);
        assert_eq!(offset_of!(ShmHeader, driver_heartbeat_ns), 80);
        assert_eq!(offset_of!(ShmHeader, clock_seq), 128);
        assert_eq!(offset_of!(ShmHeader, clock_epoch), 132);
        assert_eq!(offset_of!(ShmHeader, anchor_host_ns), 136);
        assert_eq!(offset_of!(ShmHeader, anchor_sample), 144);
        assert_eq!(offset_of!(ShmHeader, ns_per_sample_bits), 152);
        assert_eq!(offset_of!(ShmHeader, play_written_until), 192);
        assert_eq!(offset_of!(ShmHeader, rec_written_until), 200);
        assert_eq!(offset_of!(ShmHeader, rec_zeroed_until), 208);
        assert_eq!(offset_of!(ShmHeader, play_valid_from), 216);
        assert_eq!(offset_of!(ShmHeader, play_epoch), 224);
        assert_eq!(offset_of!(ShmHeader, rec_latency_frames), 228);
        assert_eq!(offset_of!(ShmHeader, play_latency_frames), 232);
        assert_eq!(offset_of!(ShmHeader, safety_offset_frames), 236);
        assert_eq!(offset_of!(ShmHeader, driver_channels_play), 240);
        assert_eq!(offset_of!(ShmHeader, driver_channels_rec), 244);
        assert_eq!(offset_of!(ShmHeader, driver_rec_latency_frames), 248);
        assert_eq!(offset_of!(ShmHeader, driver_flags), 252);
        assert_eq!(offset_of!(ShmHeader, driver_play_latency_frames), 256);
        assert_eq!(offset_of!(ShmHeader, _reserved), 260);
    }

    /// A 64-byte aligned heap buffer standing in for a mapping.
    struct Region(Vec<AtomicU64>, usize);
    impl Region {
        /// Room for a 64 x 64 region.
        fn new() -> Self {
            Self::with_len(total_size(64, 64))
        }
        fn with_len(len: usize) -> Self {
            let n = len.div_ceil(8) + 8;
            Region(
                (0..n)
                    .map(|_| AtomicU64::new(0xDEAD_BEEF_DEAD_BEEF))
                    .collect(),
                len,
            )
        }
        fn view(&self) -> ShmView {
            let p = self.0.as_ptr() as usize;
            let aligned = (p + 63) & !63;
            // SAFETY: the buffer covers aligned..aligned+len and outlives
            // the views in each test.
            unsafe { ShmView::from_raw(aligned as *mut u8, self.1).unwrap() }
        }
    }

    /// `init_header` with the defaults of the 0.0.1 tests (64 x 64, 5 ms).
    fn init64(v: &mut ShmView, instance: u64) {
        v.init_header(instance, 64, 64, 240, 240);
    }

    fn raw_u32(v: &ShmView, off: usize) -> u32 {
        // SAFETY: off + 4 <= 4096 and the header is mapped.
        let raw = unsafe { core::slice::from_raw_parts(v.as_ptr(), 4096) };
        u32::from_le_bytes(raw[off..off + 4].try_into().unwrap())
    }

    fn raw_u64(v: &ShmView, off: usize) -> u64 {
        // SAFETY: as raw_u32.
        let raw = unsafe { core::slice::from_raw_parts(v.as_ptr(), 4096) };
        u64::from_le_bytes(raw[off..off + 8].try_into().unwrap())
    }

    #[test]
    fn from_raw_checks() {
        assert!(matches!(
            unsafe { ShmView::from_raw(core::ptr::null_mut(), 1 << 24) },
            Err(ShmError::Null)
        ));
        let r = Region::new();
        let v = r.view();
        let p = v.as_ptr();
        assert!(matches!(
            unsafe { ShmView::from_raw(p.add(8), total_size(64, 64)) },
            Err(ShmError::Misaligned)
        ));
        assert!(matches!(
            unsafe { ShmView::from_raw(p, 4095) },
            Err(ShmError::TooSmall { needed: 4096, .. })
        ));
        // Only the header is required by from_raw; validate checks the rest.
        assert!(unsafe { ShmView::from_raw(p, 4096) }.is_ok());
    }

    #[test]
    fn init_and_validate() {
        let r = Region::new();
        let mut v = r.view();
        assert!(matches!(v.validate(), Err(ShmError::BadMagic(_))));
        v.init_header(0x1234_5678_9ABC_DEF0, 64, 64, 240, 240);
        v.validate().unwrap();
        let h = v.header();
        assert_eq!(h.magic.load(Ordering::Relaxed), EA_SHM_MAGIC);
        assert_eq!(h.total_size.load(Ordering::Relaxed), 8_392_704);
        assert_eq!((h.channels_play(), h.channels_rec()), (64, 64));
        assert_eq!(v.geometry(), (64, 64));
        assert_eq!(
            h.engine_instance.load(Ordering::Relaxed),
            0x1234_5678_9ABC_DEF0
        );
        assert_eq!(h.engine_state.load(Ordering::Relaxed), ENGINE_STATE_STOPPED);
        assert_eq!(h.clock_seq.load(Ordering::Relaxed), 0);
        assert!(h.read_clock(4).is_none(), "nothing published yet");
        assert!(h.read_clock_blocking().is_none());
        assert_eq!(h.rec_latency_frames(), 240);
        assert_eq!(h.play_latency_frames(), 240);
        assert_eq!(h.safety_offset_frames(), EA_IO_SAFETY_FRAMES);
        // The driver has not written anything yet.
        assert_eq!(h.driver_report(), DriverReport::default());
        assert!(!h.driver_report().reported());
        // Raw bytes check (as the C side would see them).
        let raw = unsafe { core::slice::from_raw_parts(v.as_ptr(), 4096) };
        assert_eq!(&raw[0..4], b"EAH1");
        assert_eq!(raw_u32(&v, 4), 2);
        assert_eq!(raw_u32(&v, 24), 16_384);
        assert_eq!(raw_u64(&v, 40), rec_ring_offset(64) as u64);
        assert_eq!(raw_u32(&v, 228), 240);
        assert_eq!(raw_u32(&v, 232), 240);
        assert_eq!(raw_u32(&v, 236), 48);
        assert!(raw[216..228].iter().all(|&b| b == 0));
        assert!(raw[240..].iter().all(|&b| b == 0));
        // Rings zeroed.
        assert_eq!(v.play_ring().read_sample(16_383, 63), 0.0);
        assert_eq!(v.rec_ring().read_sample(0, 0), 0.0);
        // Ring pointers.
        assert_eq!(v.play_ring_ptr() as usize - v.as_ptr() as usize, 4096);
        assert_eq!(
            v.rec_ring_ptr() as usize - v.as_ptr() as usize,
            rec_ring_offset(64)
        );
        // Corrupt geometry is detected.
        h.ring_frames.store(8192, Ordering::Relaxed);
        assert!(matches!(v.validate(), Err(ShmError::Layout("ring_frames"))));
        h.ring_frames.store(EA_RING_FRAMES, Ordering::Relaxed);
        h.version.store(1, Ordering::Relaxed);
        assert!(matches!(v.validate(), Err(ShmError::BadVersion(1))));
        h.version.store(EA_SHM_VERSION, Ordering::Relaxed);
        v.validate().unwrap();
    }

    /// `init_header` with (1,1), (64,64), (256,256) and an odd shape: the
    /// header describes the geometry, validates, and the latency fields are
    /// in place when `magic` is (they are stored before it).
    #[test]
    fn init_header_shapes() {
        for (p, rc, rl, pl) in [
            (1, 1, 12, 0),
            (64, 64, 240, 240),
            (256, 256, 4800, 4800),
            (128, 32, 480, 96),
            (3, 7, 240, 240),
        ] {
            let r = Region::with_len(total_size(p, rc));
            let mut v = r.view();
            v.init_header(77, p, rc, rl, pl);
            v.validate().unwrap();
            let h = v.header();
            assert_eq!(h.magic.load(Ordering::Acquire), EA_SHM_MAGIC);
            assert_eq!(h.rec_latency_frames(), rl);
            assert_eq!(h.play_latency_frames(), pl);
            assert_eq!(h.safety_offset_frames(), 48);
            assert_eq!(v.geometry(), (p, rc));
            assert_eq!(raw_u32(&v, 16), p);
            assert_eq!(raw_u32(&v, 20), rc);
            assert_eq!(raw_u64(&v, 32), 4096);
            assert_eq!(raw_u64(&v, 40), rec_ring_offset(p) as u64);
            assert_eq!(raw_u64(&v, 48), total_size(p, rc) as u64);
            assert_eq!(v.play_ring().channels(), p as usize);
            assert_eq!(v.rec_ring().channels(), rc as usize);
            assert_eq!(
                v.rec_ring_ptr() as usize - v.as_ptr() as usize,
                rec_ring_offset(p)
            );
            // A mapping one byte short does not validate.
            assert!(matches!(
                h.validate(total_size(p, rc) - 1),
                Err(ShmError::TooSmall { .. })
            ));
        }
        // Out-of-range latencies are clamped into the header's ranges.
        let r = Region::with_len(total_size(1, 1));
        let mut v = r.view();
        v.init_header(1, 1, 1, 0, 99_999);
        assert_eq!(v.header().rec_latency_frames(), 12);
        assert_eq!(v.header().play_latency_frames(), 4800);
    }

    #[test]
    #[should_panic]
    fn zero_instance_panics() {
        let r = Region::new();
        init64(&mut r.view(), 0);
    }

    #[test]
    #[should_panic]
    fn zero_channels_panic() {
        let r = Region::new();
        r.view().init_header(1, 0, 64, 240, 240);
    }

    #[test]
    #[should_panic]
    fn too_many_channels_panic() {
        let r = Region::with_len(EA_SHM_MAX_TOTAL_SIZE + 65_536);
        r.view().init_header(1, 64, 257, 240, 240);
    }

    #[test]
    #[should_panic]
    fn short_mapping_panics() {
        let r = Region::new();
        // 64 x 64 fits, 64 x 65 does not.
        r.view().init_header(1, 64, 65, 240, 240);
    }

    /// SPEC 3 validation rules, one by one.
    #[test]
    fn validation_rejects() {
        let r = Region::with_len(total_size(256, 256));
        let mut v = r.view();
        v.init_header(9, 8, 4, 240, 240);
        v.validate().unwrap();
        let h = v.header();
        let rel = Ordering::Relaxed;
        let expect = |what: &str| match v.validate() {
            Err(ShmError::Layout(w)) => assert_eq!(w, what),
            other => panic!("expected Layout({what}), got {other:?}"),
        };
        // Counts 0 and 257.
        for bad in [0, 257] {
            h.channels_play.store(bad, rel);
            expect("channels_play");
            h.channels_play.store(8, rel);
            h.channels_rec.store(bad, rel);
            expect("channels_rec");
            h.channels_rec.store(4, rel);
        }
        v.validate().unwrap();
        // A count change without the matching offsets is caught.
        h.channels_play.store(9, rel);
        expect("rec_ring_offset");
        h.rec_ring_offset.store(rec_ring_offset(9) as u64, rel);
        expect("total_size");
        h.total_size.store(total_size(9, 4) as u64, rel);
        v.validate().unwrap();
        // Wrong rec offset, wrong total, wrong play offset.
        h.rec_ring_offset.store(rec_ring_offset(8) as u64, rel);
        expect("rec_ring_offset");
        h.rec_ring_offset.store(rec_ring_offset(9) as u64, rel);
        h.total_size.store(total_size(9, 4) as u64 + 64, rel);
        expect("total_size");
        h.total_size.store(total_size(9, 4) as u64, rel);
        h.play_ring_offset.store(4160, rel);
        expect("play_ring_offset");
        h.play_ring_offset.store(4096, rel);
        h.sample_rate.store(44_100, rel);
        expect("sample_rate");
        h.sample_rate.store(48_000, rel);
        h.header_size.store(8192, rel);
        expect("header_size");
        h.header_size.store(4096, rel);
        h.engine_instance.store(0, rel);
        expect("engine_instance");
        h.engine_instance.store(9, rel);
        v.validate().unwrap();
        // Mapping smaller than total, and version 1.
        assert!(matches!(
            h.validate(total_size(9, 4) - 4),
            Err(ShmError::TooSmall { needed, .. }) if needed == total_size(9, 4)
        ));
        h.version.store(1, rel);
        assert!(matches!(v.validate(), Err(ShmError::BadVersion(1))));
    }

    /// A corrupt header never yields a ring outside the mapping.
    #[test]
    #[should_panic]
    fn rings_refuse_a_geometry_beyond_the_mapping() {
        let r = Region::with_len(total_size(2, 2));
        let mut v = r.view();
        v.init_header(1, 2, 2, 240, 240);
        v.header().channels_rec.store(3, Ordering::Relaxed);
        let _ = v.rec_ring();
    }

    #[test]
    fn rings_do_not_overlap() {
        for (p, rc) in [(1u32, 1u32), (2, 2), (64, 64), (128, 32), (3, 256)] {
            let r = Region::with_len(total_size(p, rc));
            let mut v = r.view();
            v.init_header(1, p, rc, 240, 240);
            let (pu, ru) = (p as usize, rc as usize);
            v.play_ring().fill_with(0, 16_384, 0, pu, |_, _| 1.0);
            assert_eq!(v.rec_ring().read_sample(0, 0), 0.0);
            assert_eq!(v.header().magic.load(Ordering::Relaxed), EA_SHM_MAGIC);
            v.rec_ring().fill_with(0, 16_384, 0, ru, |_, _| 2.0);
            assert_eq!(v.play_ring().read_sample(16_383, pu - 1), 1.0);
            // The play ring's last float is just before the rec ring; the rec
            // ring's last float is the last float of the region.
            let at = |off: usize| unsafe { *(v.as_ptr().add(off) as *const f32) };
            assert_eq!(at(rec_ring_offset(p) - 4), 1.0);
            assert_eq!(at(rec_ring_offset(p)), 2.0);
            assert_eq!(at(total_size(p, rc) - 4), 2.0);
            // Interleaving: channel c of frame t sits at t * ch + c.
            v.rec_ring().write_sample(5, ru - 1, 0.5);
            assert_eq!(at(rec_ring_offset(p) + (5 * ru + ru - 1) * 4), 0.5);
        }
    }

    #[test]
    fn latency_fields_and_driver_report() {
        let r = Region::new();
        let mut v = r.view();
        init64(&mut v, 3);
        let h = v.header();
        h.set_rec_latency_frames(480);
        h.set_play_latency_frames(0);
        assert_eq!((h.rec_latency_frames(), h.play_latency_frames()), (480, 0));
        assert_eq!((raw_u32(&v, 228), raw_u32(&v, 232)), (480, 0));
        // Clamped to the SPEC ranges.
        h.set_rec_latency_frames(1);
        assert_eq!(h.rec_latency_frames(), 12);
        h.set_rec_latency_frames(10_000);
        assert_eq!(h.rec_latency_frames(), 4800);
        h.set_play_latency_frames(4801);
        assert_eq!(h.play_latency_frames(), 4800);
        // Driver side, as WriteApplied in the C++ driver.
        h.driver_heartbeat_ns.store(123, Ordering::Release);
        h.write_driver_applied(32, 8, 240, 96, true);
        let rep = h.driver_report();
        assert_eq!(
            rep,
            DriverReport {
                channels_play: 32,
                channels_rec: 8,
                rec_latency_frames: 240,
                play_latency_frames: 96,
                flags: DRIVER_FLAG_REPORTED | DRIVER_FLAG_CHANGE_PENDING,
                heartbeat_ns: 123,
            }
        );
        assert!(rep.reported() && rep.change_pending());
        assert_eq!(
            (raw_u32(&v, 240), raw_u32(&v, 244), raw_u32(&v, 248)),
            (32, 8, 240)
        );
        assert_eq!((raw_u32(&v, 252), raw_u32(&v, 256)), (3, 96));
        h.write_driver_applied(64, 64, 480, 0, false);
        let rep = h.driver_report();
        assert!(rep.reported() && !rep.change_pending());
        assert_eq!(rep.flags, DRIVER_FLAG_REPORTED);
    }

    #[test]
    fn seqlock_roundtrip_and_concurrency() {
        let r = Region::new();
        let mut v = r.view();
        init64(&mut v, 7);
        let h = v.header();
        let a = ClockAnchor::new(123, 456, NOMINAL_NS_PER_SAMPLE, 3);
        h.write_clock(&a);
        assert_eq!(h.read_clock(SEQLOCK_RT_MAX_RETRIES), Some(a));
        assert_eq!(h.clock_seq.load(Ordering::Relaxed), 2);
        // Writer stuck mid-update: bounded reader gives up.
        h.clock_seq.store(3, Ordering::Relaxed);
        assert_eq!(h.read_clock(SEQLOCK_RT_MAX_RETRIES), None);
        h.clock_seq.store(4, Ordering::Relaxed);
        h.write_clock(&ClockAnchor::new(1, 2, 1.0, 1));

        // Concurrent writer/readers: every snapshot must be self-consistent
        // (all fields derived from the same i).
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                for i in 1..200_000u64 {
                    h.write_clock(&ClockAnchor::new(i, i * 2, i as f64, i as u32));
                }
                stop.store(true, Ordering::Release);
            });
            for _ in 0..2 {
                s.spawn(|| {
                    let mut good = 0u64;
                    while !stop.load(Ordering::Acquire) {
                        if let Some(c) = h.read_clock(SEQLOCK_RT_MAX_RETRIES) {
                            assert_eq!(c.sample, c.host_ns * 2);
                            assert_eq!(c.ns_per_sample, c.host_ns as f64);
                            assert_eq!(c.epoch, c.host_ns as u32);
                            good += 1;
                        }
                    }
                    assert!(good > 0 || h.read_clock_blocking().is_some());
                });
            }
        });
    }

    /// The C mirror the driver compiles against.
    const C_SHM_HEADER: &str = include_str!("../../../macos/driver/include/etheraudio_shm.h");

    /// The tokens after `#define NAME` in the C header, joined by spaces.
    fn c_define(name: &str) -> String {
        C_SHM_HEADER
            .lines()
            .find_map(|line| {
                let mut it = line.split_whitespace();
                (it.next() == Some("#define") && it.next() == Some(name))
                    .then(|| it.collect::<Vec<_>>().join(" "))
            })
            .unwrap_or_else(|| panic!("{name} not defined in etheraudio_shm.h"))
    }

    /// SPEC 3: every constant and header offset of the C mirror agrees with
    /// this file (`play_constants_match_c_header`, extended for v2).
    #[test]
    fn play_constants_match_c_header() {
        let u = |v: u64| format!("{v}u");
        for (name, v) in [
            ("EA_SHM_VERSION", u64::from(EA_SHM_VERSION)),
            ("EA_SHM_HEADER_SIZE", EA_SHM_HEADER_SIZE as u64),
            ("EA_SAMPLE_RATE", u64::from(EA_SAMPLE_RATE)),
            ("EA_MIN_CHANNELS", u64::from(EA_MIN_CHANNELS)),
            ("EA_MAX_CHANNELS", u64::from(EA_MAX_CHANNELS)),
            ("EA_DEFAULT_CHANNELS", u64::from(EA_DEFAULT_CHANNELS)),
            ("EA_RING_FRAMES", u64::from(EA_RING_FRAMES)),
            ("EA_ZERO_TS_PERIOD", u64::from(EA_ZERO_TS_PERIOD)),
            ("EA_MAX_IO_FRAMES", u64::from(EA_MAX_IO_FRAMES)),
            ("EA_TX_PATH_FRAMES", u64::from(EA_TX_PATH_FRAMES)),
            ("EA_TX_PACKET_FRAMES", u64::from(EA_TX_PACKET_FRAMES)),
            ("EA_IO_SAFETY_FRAMES", u64::from(EA_IO_SAFETY_FRAMES)),
            (
                "EA_DEFAULT_REC_LATENCY_FRAMES",
                u64::from(EA_DEFAULT_REC_LATENCY_FRAMES),
            ),
            (
                "EA_DEFAULT_PLAY_LATENCY_FRAMES",
                u64::from(EA_DEFAULT_PLAY_LATENCY_FRAMES),
            ),
            ("EA_MAX_LATENCY_FRAMES", u64::from(EA_MAX_LATENCY_FRAMES)),
            ("EA_SHM_MIN_TOTAL_SIZE", EA_SHM_MIN_TOTAL_SIZE as u64),
            ("EA_SHM_MAX_TOTAL_SIZE", EA_SHM_MAX_TOTAL_SIZE as u64),
            (
                "EA_DRIVER_FLAG_CHANGE_PENDING",
                u64::from(DRIVER_FLAG_CHANGE_PENDING),
            ),
            ("EA_DRIVER_FLAG_REPORTED", u64::from(DRIVER_FLAG_REPORTED)),
            ("EA_ENGINE_STATE_STOPPED", u64::from(ENGINE_STATE_STOPPED)),
            ("EA_ENGINE_STATE_FREERUN", u64::from(ENGINE_STATE_FREERUN)),
            (
                "EA_ENGINE_STATE_PTP_LOCKED",
                u64::from(ENGINE_STATE_PTP_LOCKED),
            ),
            ("EA_DRIVER_STATE_IDLE", u64::from(DRIVER_STATE_IDLE)),
            (
                "EA_DRIVER_STATE_IO_RUNNING",
                u64::from(DRIVER_STATE_IO_RUNNING),
            ),
            (
                "EA_SEQLOCK_RT_MAX_RETRIES",
                u64::from(SEQLOCK_RT_MAX_RETRIES),
            ),
        ] {
            assert_eq!(c_define(name), u(v), "{name}");
        }
        assert_eq!(c_define("EA_SHM_MAGIC"), format!("{EA_SHM_MAGIC:#010x}u"));
        assert_eq!(
            c_define("EA_ENGINE_STALE_NS"),
            format!("{ENGINE_STALE_NS}ull")
        );
        assert_eq!(
            c_define("EA_PLAY_RING_OFFSET"),
            "((uint64_t)EA_SHM_HEADER_SIZE)"
        );
        assert_eq!(
            c_define("EA_PLAY_VALID_FRAMES"),
            "(EA_RING_FRAMES - EA_MAX_IO_FRAMES)"
        );
        assert_eq!(c_define("EA_PLAY_WINDOW_CLOSED"), "UINT64_MAX");
        assert_eq!(EA_PLAY_WINDOW_CLOSED, u64::MAX);
        assert_eq!(EA_PLAY_VALID_FRAMES, 10_240);
        // The v1 fixed-layout constants are gone on both sides.
        for gone in ["EA_RING_BYTES", "EA_REC_RING_OFFSET", "EA_SHM_TOTAL_SIZE"] {
            assert!(
                !C_SHM_HEADER.contains(&format!("#define {gone} ")),
                "{gone} must not be defined in etheraudio_shm.h"
            );
        }
        for (field, off) in [
            ("magic", 0),
            ("channels_play", 16),
            ("channels_rec", 20),
            ("rec_ring_offset", 40),
            ("total_size", 48),
            ("engine_state", 64),
            ("driver_heartbeat_ns", 80),
            ("clock_seq", 128),
            ("play_written_until", 192),
            ("rec_zeroed_until", 208),
            ("play_valid_from", 216),
            ("play_epoch", 224),
            ("rec_latency_frames", 228),
            ("play_latency_frames", 232),
            ("safety_offset_frames", 236),
            ("driver_channels_play", 240),
            ("driver_channels_rec", 244),
            ("driver_rec_latency_frames", 248),
            ("driver_flags", 252),
            ("driver_play_latency_frames", 256),
            ("_reserved", 260),
        ] {
            let assert_line = format!("offsetof(ea_shm_header_t, {field}) == {off}");
            assert!(
                C_SHM_HEADER.contains(&assert_line),
                "etheraudio_shm.h must assert {assert_line}"
            );
        }
        assert!(C_SHM_HEADER.contains("_reserved[EA_SHM_HEADER_SIZE - 260]"));
        // The C geometry functions compute the same formulas.
        for f in [
            "static inline uint64_t ea_shm_ring_bytes(uint32_t ch)",
            "return (uint64_t)EA_RING_FRAMES * (uint64_t)ch * 4u;",
            "static inline uint64_t ea_shm_rec_ring_offset(uint32_t p)",
            "return (uint64_t)EA_SHM_HEADER_SIZE + ea_shm_ring_bytes(p);",
            "static inline uint64_t ea_shm_total_size(uint32_t p, uint32_t r)",
            "return ea_shm_rec_ring_offset(p) + ea_shm_ring_bytes(r);",
        ] {
            assert!(C_SHM_HEADER.contains(f), "etheraudio_shm.h: {f}");
        }
    }

    #[test]
    fn play_window_rule() {
        let w = |run, vf, pe, p, e| PlayWindow::from_fields(run, vf, pe, p, e);
        // Normal: [max(valid_from, p - VALID), p).
        assert_eq!(
            w(true, 1_000, 3, 5_000, 3),
            PlayWindow {
                lo: 1_000,
                hi: 5_000,
                valid_from: 1_000,
                epoch: 3,
                driver_running: true
            }
        );
        assert_eq!(
            w(true, 0, 0, 50_000, 0).lo,
            50_000 - EA_PLAY_VALID_FRAMES as u64
        );
        // Driver not running, window closed, other epoch: nothing.
        assert!(w(false, 1_000, 3, 5_000, 3).is_empty());
        assert!(w(true, EA_PLAY_WINDOW_CLOSED, 3, 5_000, 3).is_empty());
        assert!(w(true, 1_000, 2, 5_000, 3).is_empty());
        // Timeline begun, nothing published yet.
        assert!(w(true, 5_000, 3, 5_000, 3).is_empty());
        let win = w(true, 1_000, 3, 5_000, 3);
        assert_eq!(win.clip(900, 948), (900, 900));
        assert_eq!(win.clip(990, 1_038), (1_000, 1_038));
        assert_eq!(win.clip(4_980, 5_028), (4_980, 5_000));
        assert_eq!(win.clip(5_000, 5_048), (5_000, 5_000));
        assert_eq!(PlayWindow::EMPTY.clip(7, 55), (7, 7));
    }

    #[test]
    fn play_timeline_protocol() {
        let r = Region::new();
        let mut v = r.view();
        init64(&mut v, 5);
        let h = v.header();
        let ring = v.play_ring();
        // Fresh region: nothing valid even with driver_state = 1.
        h.driver_state
            .store(DRIVER_STATE_IO_RUNNING, Ordering::Release);
        assert!(h.play_window(0).is_empty());
        // Timeline 1 on epoch 4 from 100_000.
        h.begin_play_timeline(100_000, 4);
        assert!(h.play_window(4).is_empty(), "begun, nothing published");
        ring.fill_with(100_000, 512, 0, 64, |_, _| 0.5);
        h.publish_play_written_until(100_512);
        let w1 = h.play_window(4);
        assert_eq!((w1.lo, w1.hi), (100_000, 100_512));
        assert!(h.play_window(5).is_empty(), "engine on another epoch");
        assert!(h.play_window_intact(&w1, w1.lo));
        // Publishing never moves backwards on one timeline.
        h.publish_play_written_until(100_100);
        assert_eq!(h.play_window(4).hi, 100_512);
        // A backward step: timeline 2 starts below timeline 1 (not a
        // multiple of the ring). The old frames are no longer valid and a
        // window read before the switch is detected as broken.
        h.begin_play_timeline(90_001, 5);
        assert!(!h.play_window_intact(&w1, w1.lo));
        assert!(h.play_window(4).is_empty());
        assert!(h.play_window(5).is_empty());
        h.publish_play_written_until(90_513);
        assert_eq!(h.play_window(5).clip(89_952, 90_000), (89_952, 89_952));
        assert_eq!(h.play_window(5).clip(90_000, 90_048), (90_001, 90_048));
        // StopIO / StartIO close the window.
        h.close_play_window();
        assert!(h.play_window(5).is_empty());
    }

    /// A driver thread keeps starting play timelines (each on its own epoch,
    /// with its own sample value) whose frames overlap the previous
    /// timeline's, moving backwards and forwards. Reader threads must never
    /// accept a frame that the timeline of the epoch they read with did not
    /// write (SPEC 3.1 read rule plus play_window_intact).
    #[test]
    fn play_window_never_mixes_timelines() {
        let r = Region::new();
        let mut v = r.view();
        init64(&mut v, 11);
        let h = v.header();
        h.driver_state
            .store(DRIVER_STATE_IO_RUNNING, Ordering::Release);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let rejected = AtomicU64::new(0);
        std::thread::scope(|s| {
            s.spawn(|| {
                let ring = v.play_ring();
                for k in 1..20_000u32 {
                    let start = 10_000_000 + u64::from(k % 7) * 50;
                    h.begin_play_timeline(start, k);
                    let mut t = start;
                    for _ in 0..8 {
                        ring.fill_with(t, 48, 0, 2, |_, _| k as f32);
                        t += 48;
                        h.publish_play_written_until(t);
                    }
                }
                stop.store(true, Ordering::Release);
            });
            for _ in 0..2 {
                s.spawn(|| {
                    let ring = v.play_ring();
                    let mut checked = 0u64;
                    while !stop.load(Ordering::Acquire) {
                        let epoch = h.play_epoch.load(Ordering::Acquire);
                        let w = h.play_window(epoch);
                        if w.is_empty() {
                            continue;
                        }
                        let bad = (w.lo..w.hi)
                            .map(|t| (t, ring.read_sample(t, 1)))
                            .find(|&(_, x)| x != epoch as f32);
                        if h.play_window_intact(&w, w.lo) {
                            assert_eq!(
                                bad, None,
                                "frame of another timeline in {w:?} (epoch {epoch})"
                            );
                            checked += 1;
                        } else {
                            rejected.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    assert!(checked > 0);
                });
            }
        });
    }

    /// RT-LAP-1: a reader that read its window and then stalled while the
    /// driver wrote on the same timeline far enough to lap the window must
    /// see the copy rejected, although `play_valid_from` and `play_epoch`
    /// did not change.
    #[test]
    fn play_window_intact_rejects_a_lapped_copy() {
        let r = Region::new();
        let mut v = r.view();
        init64(&mut v, 3);
        let h = v.header();
        let ring = v.play_ring();
        h.driver_state
            .store(DRIVER_STATE_IO_RUNNING, Ordering::Release);
        let n = 4096u64;
        let m = 10_000_000u64;
        let mut p = m - 20_000;
        h.begin_play_timeline(p, 0);
        while p < m + 2 * n {
            ring.fill_with(p, n as usize, 0, 1, |t, _| (t % 1000) as f32 / 1000.0);
            p += n;
            h.publish_play_written_until(p);
        }
        let w = h.play_window(0);
        let s = m - 48;
        let (lo, _) = w.clip(s, s + 48);
        assert_eq!(lo, s);
        assert!(h.play_window_intact(&w, lo), "nothing written since");
        for _ in 0..2 {
            ring.fill_with(p, n as usize, 0, 1, |_, _| 0.999);
            p += n;
            h.publish_play_written_until(p);
        }
        assert_eq!(ring.read_sample(s, 0), 0.999, "slot of S was lapped");
        assert!(!h.play_window_intact(&w, lo), "lapped copy accepted");
        // Frames of the snapshot still inside the window read now are kept.
        let now = h.play_window(0);
        assert!(now.lo <= w.hi);
        assert!(h.play_window_intact(&w, now.lo));
    }

    /// RT2-2: a reader stalls after copying, the driver laps the copy and
    /// then starts a new timeline whose start T0 is below the lapping
    /// `play_written_until` (quick StopIO/StartIO on the same epoch, or a
    /// backward step on a new epoch), so the lap test alone
    /// (`lo >= T0 − EA_PLAY_VALID_FRAMES`) passes. The copy must still be
    /// rejected: `play_written_until` is loaded with Acquire before
    /// `play_valid_from`/`play_epoch`, so seeing T0 means seeing the new
    /// timeline's fields. (x86 cannot show the reordering the Acquire
    /// rules out on arm64; this pins the observable outcome.)
    #[test]
    fn play_window_intact_rejects_a_lap_followed_by_a_lower_timeline() {
        for (epoch2, back) in [(0u32, 0u64), (1u32, 1_000_000u64)] {
            let r = Region::new();
            let mut v = r.view();
            init64(&mut v, 5);
            let h = v.header();
            let ring = v.play_ring();
            h.driver_state
                .store(DRIVER_STATE_IO_RUNNING, Ordering::Release);
            let n = 4096u64;
            let m = 10_000_000u64;
            let mut p = m - 20_000;
            let start1 = p;
            h.begin_play_timeline(start1, 0);
            while p < m + 2 * n {
                ring.fill_with(p, n as usize, 0, 1, |t, _| (t % 1000) as f32 / 1000.0);
                p += n;
                h.publish_play_written_until(p);
            }
            let w = h.play_window(0);
            let s = m - 48;
            let (lo, _) = w.clip(s, s + 48);
            assert_eq!(lo, s);
            for _ in 0..2 {
                ring.fill_with(p, n as usize, 0, 1, |_, _| 0.999);
                p += n;
                h.publish_play_written_until(p);
            }
            // New timeline starting below the lapping p, but late enough
            // (same epoch) that it starts after timeline 1 began.
            let t0 = if epoch2 == 0 { s + 1 } else { s - back };
            assert!(t0 > start1 || epoch2 != 0);
            assert!(t0 < p && lo >= t0.saturating_sub(EA_PLAY_VALID_FRAMES as u64));
            h.begin_play_timeline(t0, epoch2);
            assert_eq!(h.play_written_until.load(Ordering::Relaxed), t0);
            assert!(
                !h.play_window_intact(&w, lo),
                "lapped copy accepted after a timeline switch (epoch {epoch2})"
            );
        }
    }

    /// A driver thread writes one long timeline in EA_MAX_IO_FRAMES chunks,
    /// each published before the next (SPEC 3.1), lapping the ring many
    /// times. Readers stall between reading the window and copying; a copy
    /// that play_window_intact accepts must hold the frames of the media
    /// times it was read for, never a later lap.
    #[test]
    fn play_window_never_sends_a_later_lap() {
        let r = Region::new();
        let mut v = r.view();
        init64(&mut v, 13);
        let h = v.header();
        h.driver_state
            .store(DRIVER_STATE_IO_RUNNING, Ordering::Release);
        let lap = |t: u64| (t / u64::from(EA_RING_FRAMES)) as f32;
        let start = 1_000_000u64;
        h.begin_play_timeline(start, 0);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let rejected = AtomicU64::new(0);
        std::thread::scope(|s| {
            s.spawn(|| {
                let ring = v.play_ring();
                let chunk = u64::from(EA_MAX_IO_FRAMES);
                let mut t = start;
                for _ in 0..3_000 {
                    ring.fill_with(t, chunk as usize, 0, 1, |f, _| lap(f));
                    t += chunk;
                    h.publish_play_written_until(t);
                }
                stop.store(true, Ordering::Release);
            });
            for k in 0..2u32 {
                let (stop, rejected, v, lap) = (&stop, &rejected, &v, &lap);
                s.spawn(move || {
                    let ring = v.play_ring();
                    let mut checked = 0u64;
                    let mut i = 0u32;
                    while !stop.load(Ordering::Acquire) {
                        i = i.wrapping_add(1);
                        let w = h.play_window(0);
                        if w.is_empty() {
                            continue;
                        }
                        // Stall for a varying time, sometimes long enough
                        // for the driver to lap the window several times.
                        match (i + k) % 4 {
                            0 => {}
                            1 => std::thread::yield_now(),
                            2 => (0..1_000).for_each(|_| std::hint::spin_loop()),
                            _ => std::thread::sleep(std::time::Duration::from_micros(200)),
                        }
                        let lo = w.lo + (w.hi - w.lo) / 2;
                        let got: Vec<(u64, f32)> =
                            (lo..w.hi).map(|t| (t, ring.read_sample(t, 0))).collect();
                        if h.play_window_intact(&w, lo) {
                            for (t, x) in got {
                                assert_eq!(x, lap(t), "later lap at {t} in {w:?}");
                            }
                            checked += 1;
                        } else {
                            rejected.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    assert!(checked > 0);
                });
            }
        });
        assert!(
            rejected.load(Ordering::Relaxed) > 0,
            "no stall lapped a window"
        );
    }

    #[test]
    fn engine_alive_check() {
        let r = Region::new();
        let mut v = r.view();
        init64(&mut v, 9);
        let h = v.header();
        assert!(!h.engine_alive(1_000));
        h.engine_state
            .store(ENGINE_STATE_FREERUN, Ordering::Release);
        h.engine_heartbeat_ns
            .store(10_000_000_000, Ordering::Release);
        assert!(h.engine_alive(11_000_000_000));
        assert!(h.engine_alive(12_000_000_000));
        assert!(!h.engine_alive(12_000_000_001));
    }

    #[test]
    fn random_instance_nonzero() {
        let a = random_engine_instance();
        let b = random_engine_instance();
        assert_ne!(a, 0);
        assert_ne!(a, b);
    }
}
