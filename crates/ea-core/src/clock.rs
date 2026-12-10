// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Media clock math shared by the engine and (mirrored in C++) the driver.
//!
//! See docs/SPEC.md sections 3.1 and 3.2.
//!
//! # Model
//!
//! The *media sample time* `M` is a real number that advances by one per
//! sample at 48 kHz. Integer sample `s` is the instant at which `M == s`.
//! A [`ClockAnchor`] maps the host monotonic clock (`host_ns`, see
//! [`crate::hostclock`]) to media time with a straight line:
//!
//! ```text
//! M(h) = anchor.sample + (h - anchor.host_ns) / anchor.ns_per_sample
//! ```
//!
//! When PTP-locked, `M = ptp_time_ns * 48000 / 1e9` (AES67 `mediaclk:direct=0`),
//! so the RTP timestamp of sample `s` is `s mod 2^32`.
//!
//! All functions here are pure, allocation free and lock free; they are safe
//! to call from real-time threads.

/// Media sample rate in Hz (SPEC 1: 48 kHz only in 0.0.1).
pub const SAMPLE_RATE: u32 = 48_000;

/// Nominal host nanoseconds per media sample at 48 kHz (20833.333...).
pub const NOMINAL_NS_PER_SAMPLE: f64 = 1_000_000_000.0 / SAMPLE_RATE as f64;

/// Maximum disagreement allowed between an old and a re-published anchor at
/// the instant of re-publication (SPEC 3.1).
pub const CONTINUITY_TOLERANCE_NS: f64 = 1_000.0;

/// Offsets larger than this are corrected by a step (new `clock_epoch`)
/// instead of a smooth rate correction (SPEC 3.1, 6).
pub const STEP_THRESHOLD_NS: u64 = 1_000_000;

/// A linear mapping from host monotonic nanoseconds to media sample time.
///
/// This is the payload of the shared memory clock block (SPEC 3, offsets
/// 132..159) and is published through the seqlock in [`crate::shm`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockAnchor {
    /// Host monotonic ns at the anchor point (`anchor_host_ns`).
    pub host_ns: u64,
    /// Media sample time at the anchor point (`anchor_sample`).
    pub sample: u64,
    /// Host ns per media sample (`ns_per_sample`, nominal 20833.333...).
    pub ns_per_sample: f64,
    /// Discontinuity counter (`clock_epoch`), incremented on every step.
    pub epoch: u32,
}

impl ClockAnchor {
    /// Creates an anchor from its raw parts.
    pub const fn new(host_ns: u64, sample: u64, ns_per_sample: f64, epoch: u32) -> Self {
        Self {
            host_ns,
            sample,
            ns_per_sample,
            epoch,
        }
    }

    /// Creates an anchor running at exactly the nominal rate.
    pub const fn nominal(host_ns: u64, sample: u64, epoch: u32) -> Self {
        Self::new(host_ns, sample, NOMINAL_NS_PER_SAMPLE, epoch)
    }

    /// Builds an anchor from a simultaneous (host ns, PTP ns) observation.
    ///
    /// The real-valued media time at `ptp_ns` is `ptp_ns * 48000 / 1e9`.
    /// The anchor is placed on the integer sample `s = floor(that)`, at host
    /// time `host_ns - frac * ns_per_sample` where `frac` is the fractional
    /// sample part. Exact integer arithmetic is used for `s` and `frac`.
    pub fn from_ptp_time(host_ns: u64, ptp_ns: u64, ns_per_sample: f64, epoch: u32) -> Self {
        let scaled = ptp_ns as u128 * SAMPLE_RATE as u128;
        let sample = (scaled / 1_000_000_000) as u64;
        let rem = (scaled % 1_000_000_000) as f64; // in units of 1e-9 samples
        let frac_samples = rem / 1_000_000_000.0;
        let back_ns = (frac_samples * ns_per_sample).round() as i128;
        let host = clamp_u64(host_ns as i128 - back_ns);
        Self::new(host, sample, ns_per_sample, epoch)
    }

    /// True if `ns_per_sample` is finite and strictly positive. An all-zero
    /// (never published) anchor is not valid.
    pub fn is_valid(&self) -> bool {
        self.ns_per_sample.is_finite() && self.ns_per_sample > 0.0
    }

    /// Media samples elapsed between the anchor and `host_ns` (negative
    /// before the anchor). Kept relative to preserve f64 precision.
    #[inline]
    pub fn samples_since_anchor(&self, host_ns: u64) -> f64 {
        (host_ns as i128 - self.host_ns as i128) as f64 / self.ns_per_sample
    }

    /// Real-valued media sample time at `host_ns`.
    ///
    /// Note: absolute PTP-derived media times are around 8e13, where f64 has a
    /// resolution of ~0.016 samples. Use [`Self::media_at_u64`] or
    /// [`Self::samples_since_anchor`] when precision matters.
    #[inline]
    pub fn media_at(&self, host_ns: u64) -> f64 {
        self.sample as f64 + self.samples_since_anchor(host_ns)
    }

    /// Integer media sample time at `host_ns`: `floor(M(host_ns))`, clamped
    /// to `0..=u64::MAX`.
    #[inline]
    pub fn media_at_u64(&self, host_ns: u64) -> u64 {
        let d = self.samples_since_anchor(host_ns).floor();
        clamp_u64(self.sample as i128 + d as i128)
    }

    /// Host ns at which media time equals integer `sample` (rounded to the
    /// nearest ns, clamped to `0..=u64::MAX`).
    #[inline]
    pub fn host_at(&self, sample: u64) -> u64 {
        let ds = (sample as i128 - self.sample as i128) as f64;
        clamp_u64(self.host_ns as i128 + (ds * self.ns_per_sample).round() as i128)
    }

    /// Re-anchors near `now_host_ns` with a new rate, keeping continuity.
    ///
    /// The new anchor sits on integer sample `s = floor(M_old(now))` at host
    /// time `h = host_at_old(s)`, so both mappings agree at `h` (to 0.5 ns).
    /// At `now` they differ by `(now - h) * |1 - new/old|`, with
    /// `now - h < ns_per_sample`. That stays below
    /// [`CONTINUITY_TOLERANCE_NS`] for any rate change under ~4 %, far more
    /// than the servo's ±500 ppm clamp. The epoch is unchanged.
    pub fn rebased(&self, now_host_ns: u64, new_ns_per_sample: f64) -> ClockAnchor {
        let s = self.media_at_u64(now_host_ns);
        let h = self.host_at(s);
        ClockAnchor::new(h, s, new_ns_per_sample, self.epoch)
    }

    /// Moves the anchor point near `now_host_ns` without changing the rate.
    /// Useful to keep `host_ns - anchor.host_ns` small (f64 precision).
    pub fn reanchored(&self, now_host_ns: u64) -> ClockAnchor {
        self.rebased(now_host_ns, self.ns_per_sample)
    }

    /// Returns a discontinuous anchor (a step) with `epoch + 1`.
    pub fn stepped(&self, host_ns: u64, sample: u64, ns_per_sample: f64) -> ClockAnchor {
        ClockAnchor::new(host_ns, sample, ns_per_sample, self.epoch.wrapping_add(1))
    }

    /// Difference `other - self` in host ns, evaluated at `at_host_ns`
    /// (media difference times `self.ns_per_sample`). Used to verify the
    /// 1 µs continuity rule of SPEC 3.1.
    pub fn continuity_error_ns(&self, other: &ClockAnchor, at_host_ns: u64) -> f64 {
        let ds = (other.sample as i128 - self.sample as i128) as f64;
        let dm =
            ds + other.samples_since_anchor(at_host_ns) - self.samples_since_anchor(at_host_ns);
        dm * self.ns_per_sample
    }
}

/// Integer media sample at PTP time `ptp_ns`: `round(ptp_ns * 48000 / 1e9)`
/// (SPEC 3.1), ties rounded up.
pub fn media_from_ptp_ns(ptp_ns: u64) -> u64 {
    ((ptp_ns as u128 * SAMPLE_RATE as u128 + 500_000_000) / 1_000_000_000) as u64
}

/// PTP ns of integer media sample `sample`: `round(sample * 1e9 / 48000)`.
pub fn ptp_ns_from_media(sample: u64) -> u64 {
    let num = sample as u128 * 1_000_000_000;
    let den = SAMPLE_RATE as u128;
    ((num + den / 2) / den).min(u64::MAX as u128) as u64
}

/// Extends a 32-bit RTP timestamp to 64 bits: the value congruent to `ts`
/// mod 2^32 that is closest to `now_media` (SPEC 5). Exactly half-way values
/// resolve to the earlier candidate. Results never go below 0 or above
/// `u64::MAX`.
#[inline]
pub fn extend_rtp_ts(ts: u32, now_media: u64) -> u64 {
    let diff = ts.wrapping_sub(now_media as u32) as i32 as i128;
    let v = now_media as i128 + diff;
    if v < 0 {
        (v + (1i128 << 32)) as u64
    } else if v > u64::MAX as i128 {
        (v - (1i128 << 32)) as u64
    } else {
        v as u64
    }
}

/// Picks the driver's sample-time origin: `media_now` rounded down to a
/// multiple of `period` (SPEC 3.2). `period` must be nonzero.
#[inline]
pub fn choose_origin(media_now: u64, period: u64) -> u64 {
    media_now - media_now % period
}

/// HAL zero time stamp seed (SPEC 3.2): `1 + clock_epoch + low 32 bits of
/// engine_instance`, wrapping. Changes whenever either input changes.
#[inline]
pub fn zero_ts_seed(clock_epoch: u32, engine_instance: u64) -> u64 {
    1u64.wrapping_add(clock_epoch as u64)
        .wrapping_add(engine_instance & 0xFFFF_FFFF)
}

/// Computes the HAL zero time stamp (SPEC 3.2). The C++ driver mirrors this
/// exact math; keep both in sync.
///
/// Inputs: the current anchor, the current host time, the driver `origin`
/// (media sample time of device sample 0) and the zero time stamp `period`
/// (EA_ZERO_TS_PERIOD = 16384). Returns `(device_sample_time, host_ns)`:
///
/// ```text
/// x      = (anchor.sample - origin) + (now_host_ns - anchor.host_ns) / ns_per_sample
///          (= M(now) - origin, computed relative to keep f64 precision;
///           both differences in 128-bit integers before conversion to double)
/// k      = floor(x / period)                      (signed)
/// sample = k * period                             (device sample time)
/// host   = anchor.host_ns + round((origin + sample - anchor.sample) * ns_per_sample)
///          (the bracketed difference in 128-bit integers, then converted to
///           double, multiplied, rounded half away from zero, clamped to u64)
/// ```
///
/// `sample` is returned as f64 because the HAL wants a Float64 sample time.
/// `period` must be nonzero.
pub fn hal_zero_timestamp(
    anchor: &ClockAnchor,
    now_host_ns: u64,
    origin: u64,
    period: u64,
) -> (f64, u64) {
    let base = (anchor.sample as i128 - origin as i128) as f64;
    let x = base + anchor.samples_since_anchor(now_host_ns);
    let k = (x / period as f64).floor() as i128;
    let sample = k * period as i128;
    let media_minus_anchor = origin as i128 + sample - anchor.sample as i128;
    let host =
        anchor.host_ns as i128 + (media_minus_anchor as f64 * anchor.ns_per_sample).round() as i128;
    (sample as f64, clamp_u64(host))
}

#[inline]
fn clamp_u64(v: i128) -> u64 {
    v.clamp(0, u64::MAX as i128) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_and_host_roundtrip() {
        let a = ClockAnchor::nominal(1_000_000_000, 48_000, 0);
        assert_eq!(a.media_at_u64(1_000_000_000), 48_000);
        assert_eq!(a.media_at_u64(2_000_000_000), 96_000);
        assert_eq!(a.media_at_u64(1_000_020_833), 48_000);
        assert_eq!(a.media_at_u64(1_000_020_834), 48_001);
        assert!((a.media_at(1_500_000_000) - 72_000.0).abs() < 1e-6);
        assert_eq!(a.host_at(96_000), 2_000_000_000);
        assert_eq!(a.host_at(48_001), 1_000_020_833);
        // Before the anchor.
        assert_eq!(a.media_at_u64(999_999_999), 47_999);
        assert_eq!(a.host_at(0), 0);
        // Clamping at zero.
        let b = ClockAnchor::nominal(1_000_000_000, 10, 0);
        assert_eq!(b.media_at_u64(0), 0);
    }

    #[test]
    fn validity() {
        assert!(!ClockAnchor::new(0, 0, 0.0, 0).is_valid());
        assert!(!ClockAnchor::new(0, 0, f64::NAN, 0).is_valid());
        assert!(ClockAnchor::nominal(0, 0, 0).is_valid());
    }

    #[test]
    fn rebase_keeps_continuity() {
        let mut a = ClockAnchor::nominal(5_000_000_000, 3_600 * 48_000 * 24 * 365 * 56, 3);
        let mut now = a.host_ns;
        // Walk the clock through many rate changes, re-anchoring every 100 ms.
        for i in 0..2_000u64 {
            now += 100_000_000 + (i * 7919) % 20_833;
            let ppm = ((i as f64) * 0.37).sin() * 500.0;
            let nps = NOMINAL_NS_PER_SAMPLE * (1.0 + ppm * 1e-6);
            let b = a.rebased(now, nps);
            let err = a.continuity_error_ns(&b, now);
            assert!(err.abs() < CONTINUITY_TOLERANCE_NS, "err {err} at {i}");
            assert!(err.abs() < 25.0, "err {err} at {i}");
            assert_eq!(b.epoch, 3);
            assert!(b.host_ns <= now && now - b.host_ns < 20_834);
            a = b;
        }
    }

    #[test]
    fn rebase_continuity_large_change() {
        let a = ClockAnchor::nominal(0, 1_000_000, 0);
        let now = 777_777_777;
        let b = a.rebased(now, NOMINAL_NS_PER_SAMPLE * 1.02);
        assert!(a.continuity_error_ns(&b, now).abs() < CONTINUITY_TOLERANCE_NS);
    }

    #[test]
    fn step_increments_epoch() {
        let a = ClockAnchor::nominal(0, 0, u32::MAX);
        let b = a.stepped(10, 20, NOMINAL_NS_PER_SAMPLE);
        assert_eq!(b.epoch, 0);
        assert_eq!((b.host_ns, b.sample), (10, 20));
    }

    #[test]
    fn ptp_conversions() {
        assert_eq!(media_from_ptp_ns(0), 0);
        assert_eq!(media_from_ptp_ns(1_000_000_000), 48_000);
        assert_eq!(media_from_ptp_ns(20_833), 1); // 0.99998 -> 1
        assert_eq!(media_from_ptp_ns(10_416), 0); // 0.49997 -> 0
        assert_eq!(media_from_ptp_ns(10_417), 1); // 0.50002 -> 1
        assert_eq!(ptp_ns_from_media(48_000), 1_000_000_000);
        assert_eq!(ptp_ns_from_media(1), 20_833);
        assert_eq!(ptp_ns_from_media(2), 41_667);
        // TAI-ish epoch, 2026.
        let ptp = 1_798_000_000_123_456_789u64;
        let s = media_from_ptp_ns(ptp);
        assert!(ptp_ns_from_media(s).abs_diff(ptp) <= 10_417);
    }

    #[test]
    fn anchor_from_ptp_time() {
        let host = 123_456_789_000u64;
        let ptp = 1_798_000_000_000_010_000u64; // 10 µs past a whole second
        let a = ClockAnchor::from_ptp_time(host, ptp, NOMINAL_NS_PER_SAMPLE, 7);
        assert_eq!(a.epoch, 7);
        // Whole second -> sample is integer; 10 µs = 0.48 samples later.
        assert_eq!(a.sample, 1_798_000_000 * 48_000);
        assert_eq!(a.host_ns, host - 10_000);
        // The mapping hits the exact real media time at `host`.
        let m_rel = a.samples_since_anchor(host);
        assert!((m_rel - 0.48).abs() < 1e-6);
    }

    #[test]
    fn extend_rtp_timestamps() {
        assert_eq!(extend_rtp_ts(100, 100), 100);
        assert_eq!(extend_rtp_ts(90, 100), 90);
        assert_eq!(extend_rtp_ts(110, 100), 110);
        // Near zero: no negative results.
        assert_eq!(extend_rtp_ts(u32::MAX, 5), u32::MAX as u64);
        // Across a 2^32 boundary, both directions.
        let now = (7u64 << 32) + 10;
        assert_eq!(extend_rtp_ts(u32::MAX - 5, now), (7u64 << 32) - 6);
        assert_eq!(extend_rtp_ts(20, now), (7u64 << 32) + 20);
        let now = (7u64 << 32) - 10;
        assert_eq!(extend_rtp_ts(5, now), (7u64 << 32) + 5);
        // Large PTP-era media times.
        let now = 1_798_000_000u64 * 48_000 + 12_345;
        for d in [-1_000_000i64, -48, 0, 48, 240, 1_000_000] {
            let t = (now as i64 + d) as u64;
            assert_eq!(extend_rtp_ts(t as u32, now), t);
        }
        // Near u64::MAX.
        assert_eq!(extend_rtp_ts(1, u64::MAX - 1), u64::MAX - (1u64 << 32) + 2);
    }

    #[test]
    fn origin_and_seed() {
        assert_eq!(choose_origin(16_384 * 5 + 77, 16_384), 16_384 * 5);
        assert_eq!(choose_origin(16_384 * 5, 16_384), 16_384 * 5);
        assert_eq!(zero_ts_seed(0, 0), 1);
        assert_eq!(zero_ts_seed(2, 0xABCD_0000_0010), 1 + 2 + 0x10);
        assert_ne!(zero_ts_seed(1, 5), zero_ts_seed(2, 5));
    }

    #[test]
    fn zero_timestamp_math() {
        let p = 16_384u64;
        let a = ClockAnchor::nominal(10_000_000_000, 1_000_000, 0);
        let origin = choose_origin(a.media_at_u64(a.host_ns), p);
        assert_eq!(origin, 999_424);
        // At the anchor: m - origin = 576 -> k = 0.
        let (s0, h0) = hal_zero_timestamp(&a, a.host_ns, origin, p);
        assert_eq!(s0, 0.0);
        assert_eq!(h0, a.host_at(origin));
        assert!(h0 < a.host_ns);
        let (s, h) = hal_zero_timestamp(&a, a.host_at(origin + p) + 5, origin, p);
        assert_eq!(s, 16_384.0);
        assert_eq!(h, a.host_at(origin + 16_384));
        // Exactly one period later the next zero stamp appears.
        let (s2, h2) = hal_zero_timestamp(&a, a.host_at(origin + 2 * p), origin, p);
        assert_eq!(s2, 2.0 * p as f64);
        assert_eq!(h2, a.host_at(origin + 2 * p));
        // Just before that boundary we still get the previous one.
        let (s3, _) = hal_zero_timestamp(&a, a.host_at(origin + 2 * p) - 1, origin, p);
        assert_eq!(s3, p as f64);
        // Host difference between stamps equals period * ns_per_sample.
        let diff = h2 - h;
        assert!((diff as f64 - p as f64 * NOMINAL_NS_PER_SAMPLE).abs() <= 1.0);
    }

    #[test]
    fn zero_timestamp_with_rate_and_big_media() {
        let p = 16_384u64;
        let nps = NOMINAL_NS_PER_SAMPLE * (1.0 + 300e-6);
        let a = ClockAnchor::new(987_654_321_000, 1_798_000_000 * 48_000 + 5, nps, 2);
        let origin = choose_origin(a.sample - 100_000, p);
        for i in 0..1000u64 {
            let now = a.host_ns + i * 3_333_333;
            let (s, h) = hal_zero_timestamp(&a, now, origin, p);
            assert_eq!(s % p as f64, 0.0);
            assert!(h <= now, "zero stamp must not be in the future");
            assert!(now - h < (p as f64 * nps) as u64 + 2);
            // host maps back to media origin + sample within half a sample.
            let m = a.media_at_u64(h + 1);
            assert!(m.abs_diff(origin + s as u64) <= 1);
        }
    }
}
