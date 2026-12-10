// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Interleaved float32 audio rings indexed by media sample time (SPEC 3).
//!
//! The frame for media sample time `t` sits at frame index
//! `t & (frames - 1)`; channel `c` at float index `frame_index * channels + c`.
//!
//! Rings live in shared memory and are read and written concurrently by
//! another process (engine vs. driver) or thread. Every sample is therefore
//! accessed as a relaxed `AtomicU32` holding the `f32` bits: on x86_64 and
//! aarch64 that compiles to plain loads/stores, and it keeps the Rust side
//! free of data-race UB. Torn *frames* (some channels old, some new) are
//! possible by design; ordering between producer and consumer is provided by
//! the `*_written_until` / `rec_zeroed_until` atomics in the shm header.
//!
//! **Real-time:** every method on [`Ring`] is allocation free, lock free and
//! does not log or block. They are intended for the tx/rx threads.

use core::fmt;
use core::marker::PhantomData;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// A view of an interleaved f32 ring. Cheap to copy.
#[derive(Clone, Copy)]
pub struct Ring<'a> {
    ptr: NonNull<AtomicU32>,
    frames: usize,
    channels: usize,
    _life: PhantomData<&'a [AtomicU32]>,
}

// SAFETY: all accesses go through atomics; the pointer is valid for 'a.
unsafe impl Send for Ring<'_> {}
// SAFETY: as above.
unsafe impl Sync for Ring<'_> {}

impl fmt::Debug for Ring<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ring")
            .field("ptr", &self.ptr)
            .field("frames", &self.frames)
            .field("channels", &self.channels)
            .finish()
    }
}

impl<'a> Ring<'a> {
    /// Creates a ring view over raw memory.
    ///
    /// # Panics
    /// If `ptr` is null or not 4-byte aligned, `frames` is not a nonzero power
    /// of two, or `channels` is zero.
    ///
    /// # Safety
    /// `ptr` must be valid for reads and writes of `frames * channels` f32
    /// values for the whole lifetime `'a`, and must only be accessed
    /// concurrently through atomic or racy-tolerant means (other processes,
    /// other `Ring` views).
    pub unsafe fn from_raw(ptr: *mut f32, frames: usize, channels: usize) -> Ring<'a> {
        assert!(
            frames.is_power_of_two(),
            "ring frames must be a power of two"
        );
        assert!(channels > 0, "ring needs at least one channel");
        assert!(
            ptr as usize & (core::mem::align_of::<AtomicU32>() - 1) == 0,
            "misaligned ring"
        );
        let ptr = NonNull::new(ptr.cast::<AtomicU32>()).expect("null ring pointer");
        Ring {
            ptr,
            frames,
            channels,
            _life: PhantomData,
        }
    }

    /// Creates a ring view over an atomic buffer (safe constructor).
    ///
    /// # Panics
    /// If `buf.len() < frames * channels`, or the geometry is invalid (see
    /// [`Ring::from_raw`]).
    pub fn from_atomic_slice(buf: &'a [AtomicU32], frames: usize, channels: usize) -> Ring<'a> {
        assert!(buf.len() >= frames.checked_mul(channels).expect("ring size overflow"));
        // SAFETY: the slice is valid for 'a and only accessed atomically.
        unsafe { Ring::from_raw(buf.as_ptr() as *mut f32, frames, channels) }
    }

    /// Ring length in frames (a power of two).
    #[inline]
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Channels per frame.
    #[inline]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Raw base pointer of the ring (interleaved f32).
    #[inline]
    pub fn as_ptr(&self) -> *mut f32 {
        self.ptr.as_ptr().cast::<f32>()
    }

    /// Frame index of media sample time `t`.
    #[inline]
    pub fn frame_index(&self, t: u64) -> usize {
        (t & (self.frames as u64 - 1)) as usize
    }

    #[inline]
    fn cell(&self, idx: usize) -> &AtomicU32 {
        debug_assert!(idx < self.frames * self.channels);
        // SAFETY: idx is in bounds (all callers derive it from frame_index
        // and a channel < channels); the memory is valid for 'a.
        unsafe { &*self.ptr.as_ptr().add(idx) }
    }

    /// Reads one sample. Channels out of range read as 0.0.
    #[inline]
    pub fn read_sample(&self, t: u64, ch: usize) -> f32 {
        if ch >= self.channels {
            return 0.0;
        }
        f32::from_bits(
            self.cell(self.frame_index(t) * self.channels + ch)
                .load(Relaxed),
        )
    }

    /// Writes one sample. Channels out of range are ignored.
    #[inline]
    pub fn write_sample(&self, t: u64, ch: usize, v: f32) {
        if ch < self.channels {
            self.cell(self.frame_index(t) * self.channels + ch)
                .store(v.to_bits(), Relaxed);
        }
    }

    /// Splits `n` frames starting at media time `start` into at most two
    /// contiguous runs `(frame_index, count)` (the second one after the wrap).
    /// `n` must be `<= frames`.
    #[inline]
    fn runs(&self, start: u64, n: usize) -> [(usize, usize); 2] {
        debug_assert!(n <= self.frames);
        let i0 = self.frame_index(start);
        let first = n.min(self.frames - i0);
        [(i0, first), (0, n - first)]
    }

    /// Copies interleaved `src` (with `src_channels` channels per frame) into
    /// the ring at media time `start`, placing source channel 0 at ring
    /// channel `dst_first_ch`. Source channels that do not fit in the ring
    /// are dropped. Returns the number of frames (`src.len() / src_channels`);
    /// if that exceeds the ring length only the last `frames` are kept.
    pub fn write_interleaved(
        &self,
        start: u64,
        src: &[f32],
        src_channels: usize,
        dst_first_ch: usize,
    ) -> usize {
        if src_channels == 0 {
            return 0;
        }
        let total = src.len() / src_channels;
        let skip = total.saturating_sub(self.frames);
        let n = total - skip;
        let ncopy = src_channels.min(self.channels.saturating_sub(dst_first_ch));
        if ncopy == 0 {
            return total;
        }
        let mut s = skip * src_channels;
        for (fi, count) in self.runs(start + skip as u64, n) {
            for f in fi..fi + count {
                let base = f * self.channels + dst_first_ch;
                for c in 0..ncopy {
                    self.cell(base + c).store(src[s + c].to_bits(), Relaxed);
                }
                s += src_channels;
            }
        }
        total
    }

    /// Copies `dst.len() / dst_channels` frames out of the ring starting at
    /// media time `start`, reading ring channels
    /// `src_first_ch .. src_first_ch + dst_channels` into interleaved `dst`.
    /// Channels outside the ring read as 0.0. Frame requests longer than the
    /// ring wrap around (the same ring frame is read again). Returns frames.
    pub fn read_interleaved(
        &self,
        start: u64,
        dst: &mut [f32],
        dst_channels: usize,
        src_first_ch: usize,
    ) -> usize {
        if dst_channels == 0 {
            return 0;
        }
        let total = dst.len() / dst_channels;
        let nread = dst_channels.min(self.channels.saturating_sub(src_first_ch));
        for (f, frame) in dst.chunks_exact_mut(dst_channels).enumerate() {
            let base = self.frame_index(start + f as u64) * self.channels + src_first_ch;
            for (c, out) in frame.iter_mut().enumerate() {
                *out = if c < nread {
                    f32::from_bits(self.cell(base + c).load(Relaxed))
                } else {
                    0.0
                };
            }
        }
        total
    }

    /// Calls `f(t, ch)` for every frame `t` in `start..start + frames` and
    /// every channel `ch` in `first_ch..first_ch + count` (clipped to the
    /// ring) and stores the returned sample. `frames` may exceed the ring
    /// length (later frames overwrite earlier ones). Generic, no allocation.
    pub fn fill_with<F: FnMut(u64, usize) -> f32>(
        &self,
        start: u64,
        frames: usize,
        first_ch: usize,
        count: usize,
        mut f: F,
    ) {
        let end_ch = first_ch.saturating_add(count).min(self.channels);
        for i in 0..frames as u64 {
            let t = start + i;
            let base = self.frame_index(t) * self.channels;
            for ch in first_ch..end_ch {
                self.cell(base + ch).store(f(t, ch).to_bits(), Relaxed);
            }
        }
    }

    /// Zeroes all channels of the media sample range `[start, end)`. Ranges
    /// longer than the ring zero the whole ring. Empty if `end <= start`.
    pub fn zero_range(&self, start: u64, end: u64) {
        self.zero_range_channels(start, end, 0, self.channels);
    }

    /// Zeroes channels `first_ch .. first_ch + count` (clipped to the ring)
    /// of the media sample range `[start, end)`. Ranges longer than the ring
    /// cover the whole ring.
    pub fn zero_range_channels(&self, start: u64, end: u64, first_ch: usize, count: usize) {
        if end <= start {
            return;
        }
        let end_ch = first_ch.saturating_add(count).min(self.channels);
        if first_ch >= end_ch {
            return;
        }
        let n = (end - start).min(self.frames as u64) as usize;
        for (fi, cnt) in self.runs(start, n) {
            if first_ch == 0 && end_ch == self.channels {
                // Whole frames: one contiguous span of samples.
                let lo = fi * self.channels;
                for i in lo..lo + cnt * self.channels {
                    self.cell(i).store(0, Relaxed);
                }
            } else {
                for f in fi..fi + cnt {
                    let base = f * self.channels;
                    for ch in first_ch..end_ch {
                        self.cell(base + ch).store(0, Relaxed);
                    }
                }
            }
        }
    }

    /// Peak absolute value per channel over the media range `[start, end)`,
    /// for ring channels `first_ch .. first_ch + out.len()`. If the range is
    /// longer than the ring only its last `frames` frames are measured.
    /// Channels outside the ring, and empty ranges, give 0.0. NaN samples
    /// are ignored.
    pub fn peak(&self, start: u64, end: u64, first_ch: usize, out: &mut [f32]) {
        out.iter_mut().for_each(|v| *v = 0.0);
        if end <= start {
            return;
        }
        let start = start.max(end - (end - start).min(self.frames as u64));
        let n = (end - start) as usize;
        let ncount = out.len().min(self.channels.saturating_sub(first_ch));
        if ncount == 0 {
            return;
        }
        for (fi, cnt) in self.runs(start, n) {
            for f in fi..fi + cnt {
                let base = f * self.channels + first_ch;
                for (c, peak) in out[..ncount].iter_mut().enumerate() {
                    let v = f32::from_bits(self.cell(base + c).load(Relaxed)).abs();
                    if v > *peak {
                        *peak = v;
                    }
                }
            }
        }
    }
}

/// A heap-allocated ring, for tests and tools (not for shared memory).
pub struct OwnedRing {
    buf: Box<[AtomicU32]>,
    frames: usize,
    channels: usize,
}

impl OwnedRing {
    /// Allocates a zeroed ring. Panics on invalid geometry (see
    /// [`Ring::from_raw`]).
    pub fn new(frames: usize, channels: usize) -> Self {
        assert!(frames.is_power_of_two() && channels > 0);
        let n = frames.checked_mul(channels).expect("ring size overflow");
        let buf: Box<[AtomicU32]> = (0..n).map(|_| AtomicU32::new(0)).collect();
        OwnedRing {
            buf,
            frames,
            channels,
        }
    }

    /// Returns a view of this ring.
    pub fn ring(&self) -> Ring<'_> {
        Ring::from_atomic_slice(&self.buf, self.frames, self.channels)
    }
}

impl fmt::Debug for OwnedRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnedRing")
            .field("frames", &self.frames)
            .field("channels", &self.channels)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn val(t: u64, ch: usize) -> f32 {
        ((t % 1000) as f32) * 0.001 + ch as f32 * 0.0001
    }

    #[test]
    fn geometry_and_indexing() {
        let o = OwnedRing::new(16, 4);
        let r = o.ring();
        assert_eq!(r.frames(), 16);
        assert_eq!(r.channels(), 4);
        assert_eq!(r.frame_index(17), 1);
        assert_eq!(r.frame_index(u64::MAX), 15);
        r.write_sample(17, 3, 0.5);
        assert_eq!(r.read_sample(1, 3), 0.5);
        assert_eq!(r.read_sample(1, 4), 0.0);
        r.write_sample(1, 9, 1.0); // ignored
                                   // Memory layout: frame 1, channel 3 -> float index 7.
        let raw = unsafe { *r.as_ptr().add(7) };
        assert_eq!(raw, 0.5);
    }

    #[test]
    #[should_panic]
    fn non_power_of_two_panics() {
        let _ = OwnedRing::new(12, 2);
    }

    #[test]
    fn write_read_with_wrap_and_offset() {
        let o = OwnedRing::new(16, 8);
        let r = o.ring();
        // 10 frames of 3 channels starting at t=12 -> wraps after 4 frames.
        let src: Vec<f32> = (0..10u64)
            .flat_map(|f| (0..3).map(move |c| val(12 + f, c)))
            .collect();
        assert_eq!(r.write_interleaved(12, &src, 3, 2), 10);
        for f in 0..10u64 {
            for c in 0..3 {
                assert_eq!(r.read_sample(12 + f, 2 + c), val(12 + f, c));
            }
            assert_eq!(r.read_sample(12 + f, 0), 0.0);
            assert_eq!(r.read_sample(12 + f, 5), 0.0);
        }
        let mut dst = vec![9.0f32; 10 * 4];
        assert_eq!(r.read_interleaved(12, &mut dst, 4, 1), 10);
        for f in 0..10usize {
            assert_eq!(dst[f * 4], 0.0);
            for c in 0..3 {
                assert_eq!(dst[f * 4 + 1 + c], val(12 + f as u64, c));
            }
        }
    }

    #[test]
    fn channel_clipping() {
        let o = OwnedRing::new(8, 4);
        let r = o.ring();
        let src = [1.0f32, 2.0, 3.0, 4.0]; // one frame, 4 channels
        r.write_interleaved(0, &src, 4, 2); // only channels 2,3 fit
        assert_eq!(r.read_sample(0, 2), 1.0);
        assert_eq!(r.read_sample(0, 3), 2.0);
        assert_eq!(r.read_sample(0, 0), 0.0);
        // Entirely outside: nothing written, frames still reported.
        assert_eq!(r.write_interleaved(0, &src, 4, 7), 1);
        let mut dst = [7.0f32; 4];
        r.read_interleaved(0, &mut dst, 4, 2);
        assert_eq!(dst, [1.0, 2.0, 0.0, 0.0]);
        assert_eq!(r.read_interleaved(0, &mut dst, 0, 0), 0);
    }

    #[test]
    fn write_longer_than_ring_keeps_tail() {
        let o = OwnedRing::new(4, 1);
        let r = o.ring();
        let src: Vec<f32> = (0..10).map(|i| i as f32).collect();
        assert_eq!(r.write_interleaved(100, &src, 1, 0), 10);
        for t in 106..110u64 {
            assert_eq!(r.read_sample(t, 0), (t - 100) as f32);
        }
    }

    #[test]
    fn zero_ranges() {
        let o = OwnedRing::new(16, 2);
        let r = o.ring();
        r.fill_with(0, 16, 0, 2, |_, _| 1.0);
        r.zero_range(14, 18); // wraps: frames 14,15,0,1
        for t in 0..16u64 {
            let expect = if [14, 15, 0, 1].contains(&t) {
                0.0
            } else {
                1.0
            };
            assert_eq!(r.read_sample(t, 0), expect, "t={t}");
            assert_eq!(r.read_sample(t, 1), expect, "t={t}");
        }
        r.zero_range(5, 5); // empty
        r.zero_range(9, 3); // inverted -> empty
        assert_eq!(r.read_sample(5, 0), 1.0);
        // Single channel zeroing.
        r.zero_range_channels(4, 8, 1, 5);
        assert_eq!(r.read_sample(4, 0), 1.0);
        assert_eq!(r.read_sample(4, 1), 0.0);
        // Longer than ring zeroes everything.
        r.zero_range(1_000, 1_000 + 100);
        for t in 0..16u64 {
            assert_eq!(r.read_sample(t, 0), 0.0);
        }
    }

    #[test]
    fn peaks() {
        let o = OwnedRing::new(16, 3);
        let r = o.ring();
        r.write_sample(30, 0, -0.75);
        r.write_sample(31, 0, 0.5);
        r.write_sample(33, 1, 0.25);
        r.write_sample(33, 2, f32::NAN);
        let mut out = [9.0f32; 4];
        r.peak(30, 34, 0, &mut out);
        assert_eq!(out, [0.75, 0.25, 0.0, 0.0]);
        r.peak(31, 34, 0, &mut out);
        assert_eq!(out[0], 0.5);
        r.peak(31, 34, 1, &mut out[..2]);
        assert_eq!(&out[..2], &[0.25, 0.0]);
        r.peak(34, 34, 0, &mut out);
        assert_eq!(out, [0.0; 4]);
        // Range longer than the ring: only the last 16 frames (18..34).
        r.peak(0, 34, 0, &mut out[..1]);
        assert_eq!(out[0], 0.75);
    }

    #[test]
    fn fill_with_generates() {
        let o = OwnedRing::new(8, 2);
        let r = o.ring();
        r.fill_with(6, 4, 1, 10, |t, ch| t as f32 + ch as f32 * 100.0);
        assert_eq!(r.read_sample(6, 1), 106.0);
        assert_eq!(r.read_sample(9, 1), 109.0);
        assert_eq!(r.read_sample(9, 0), 0.0);
    }

    #[test]
    fn ring_is_send_sync_and_concurrent() {
        let o = OwnedRing::new(1024, 2);
        let r = o.ring();
        std::thread::scope(|s| {
            s.spawn(|| r.fill_with(0, 1024, 0, 1, |t, _| t as f32));
            s.spawn(|| r.fill_with(0, 1024, 1, 1, |t, _| -(t as f32)));
        });
        assert_eq!(r.read_sample(1000, 0), 1000.0);
        assert_eq!(r.read_sample(1000, 1), -1000.0);
    }
}
