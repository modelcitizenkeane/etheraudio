// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! PTP time representations.
//!
//! * [`PtpTime`]: the 10-byte wire timestamp (48-bit seconds, 32-bit ns) in
//!   the PTP timescale (TAI, epoch 1970-01-01).
//! * [`Correction`]: correctionField / TimeInterval, scaled ns (units 2^-16 ns).
//! * [`TimeMap`]: the linear map from host monotonic ns to PTP ns that the
//!   port publishes for the engine.
//!
//! All differences are done in `i128` ns so no intermediate can overflow.

use super::{ClockIdentity, PtpRole, NS_PER_S};

/// Maximum value of the 48-bit seconds field.
pub const PTP_MAX_SECONDS: u64 = (1 << 48) - 1;

/// A PTP wire timestamp: 48-bit seconds plus nanoseconds (< 1e9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PtpTime {
    /// Seconds since the PTP epoch (only the low 48 bits are representable).
    pub seconds: u64,
    /// Nanoseconds, always < 1_000_000_000.
    pub nanoseconds: u32,
}

impl PtpTime {
    /// Time zero.
    pub const ZERO: PtpTime = PtpTime {
        seconds: 0,
        nanoseconds: 0,
    };
    /// Wire size in bytes.
    pub const WIRE_LEN: usize = 10;

    /// Validated constructor.
    pub fn new(seconds: u64, nanoseconds: u32) -> Option<Self> {
        (seconds <= PTP_MAX_SECONDS && (nanoseconds as i64) < NS_PER_S).then_some(PtpTime {
            seconds,
            nanoseconds,
        })
    }

    /// From total ns. `None` if negative or beyond 2^48 s.
    pub fn from_ns(ns: i128) -> Option<Self> {
        if ns < 0 {
            return None;
        }
        let s = ns / NS_PER_S as i128;
        if s > PTP_MAX_SECONDS as i128 {
            return None;
        }
        Some(PtpTime {
            seconds: s as u64,
            nanoseconds: (ns % NS_PER_S as i128) as u32,
        })
    }

    /// From total ns, clamped into the representable range.
    pub fn from_ns_saturating(ns: i128) -> Self {
        let max = (PTP_MAX_SECONDS as i128 + 1) * NS_PER_S as i128 - 1;
        PtpTime::from_ns(ns.clamp(0, max)).unwrap_or(PtpTime::ZERO)
    }

    /// Total ns since the PTP epoch.
    pub fn to_ns(self) -> i128 {
        self.seconds as i128 * NS_PER_S as i128 + self.nanoseconds as i128
    }

    /// Decode from 10 big-endian bytes. `None` if nanoseconds ≥ 1e9.
    pub fn read(b: &[u8; 10]) -> Option<Self> {
        let seconds = u64::from_be_bytes([0, 0, b[0], b[1], b[2], b[3], b[4], b[5]]);
        let nanoseconds = u32::from_be_bytes([b[6], b[7], b[8], b[9]]);
        PtpTime::new(seconds, nanoseconds)
    }

    /// Encode as 10 big-endian bytes (seconds truncated to 48 bits).
    pub fn write(self, out: &mut [u8; 10]) {
        let s = (self.seconds & PTP_MAX_SECONDS).to_be_bytes();
        out[..6].copy_from_slice(&s[2..8]);
        out[6..].copy_from_slice(&self.nanoseconds.to_be_bytes());
    }
}

/// correctionField / TimeInterval: signed ns multiplied by 2^16.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Correction(pub i64);

impl Correction {
    pub const ZERO: Correction = Correction(0);
    /// Special value meaning "too big to represent" (1588 13.3.2.7).
    pub const TOO_BIG: Correction = Correction(i64::MAX);

    /// From whole ns (saturating).
    pub fn from_ns(ns: i64) -> Self {
        Correction(ns.saturating_mul(1 << 16))
    }

    /// Raw scaled value (units of 2^-16 ns).
    pub fn scaled(self) -> i64 {
        self.0
    }

    /// Rounded to the nearest whole ns.
    pub fn ns(self) -> i64 {
        ((self.0 as i128 + (1 << 15)) >> 16) as i64
    }

    /// As fractional ns.
    pub fn ns_f64(self) -> f64 {
        self.0 as f64 / 65536.0
    }
}

/// Linear map from host monotonic ns to PTP (TAI) ns, as published by
/// [`super::PtpPort::time_map`]:
///
/// `ptp_ns(host_ns) = ref_ptp_ns + (host_ns − ref_host_ns) × freq_ratio`
///
/// When following, the map tracks the master. When leading or
/// free-running it is `host_ns + (CLOCK_REALTIME − host_ns at start) + 37 s`
/// (or the holdover continuation of the last followed time); it is always
/// continuous except for steps, which increment `epoch`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeMap {
    /// Host monotonic ns of the reference point.
    pub ref_host_ns: u64,
    /// PTP ns (TAI since 1970) at `ref_host_ns`.
    pub ref_ptp_ns: u64,
    /// PTP ns per host ns (1.0 ± at most 500 ppm).
    pub freq_ratio: f64,
    /// Increments on every clock step (discontinuity).
    pub epoch: u32,
    /// Following and servo-locked, or leading (we are the reference).
    pub locked: bool,
    /// Current port role.
    pub role: PtpRole,
    /// Grandmaster identity (ours when leading or free-running).
    pub gm_identity: ClockIdentity,
    /// Last measured offset from master (local − master), 0 when not following.
    pub offset_ns: i64,
    /// Filtered mean path delay to the master, 0 when not following/unknown.
    pub mean_path_delay_ns: i64,
}

impl TimeMap {
    /// PTP offset relative to host time at the reference point
    /// (`ref_ptp_ns − ref_host_ns`).
    pub fn offset_at_ref_ns(&self) -> i128 {
        self.ref_ptp_ns as i128 - self.ref_host_ns as i128
    }

    /// PTP ns at host time `host_ns` (saturating to the u64 range).
    pub fn host_to_ptp(&self, host_ns: u64) -> u64 {
        let d = host_ns as i128 - self.ref_host_ns as i128;
        let v = self.ref_ptp_ns as i128 + (d as f64 * self.freq_ratio).round() as i128;
        v.clamp(0, u64::MAX as i128) as u64
    }

    /// Host ns at which the PTP clock reads `ptp_ns` (saturating).
    pub fn ptp_to_host(&self, ptp_ns: u64) -> u64 {
        let d = ptp_ns as i128 - self.ref_ptp_ns as i128;
        let v = self.ref_host_ns as i128 + (d as f64 / self.freq_ratio).round() as i128;
        v.clamp(0, u64::MAX as i128) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptp_time_roundtrip() {
        let t = PtpTime::new(0x0000_1234_5678_9ABC, 999_999_999).unwrap();
        let mut b = [0u8; 10];
        t.write(&mut b);
        assert_eq!(
            b,
            [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0x3B, 0x9A, 0xC9, 0xFF]
        );
        assert_eq!(PtpTime::read(&b), Some(t));
        assert_eq!(PtpTime::from_ns(t.to_ns()), Some(t));
    }

    #[test]
    fn ptp_time_rejects_bad_ns() {
        assert!(PtpTime::new(1, 1_000_000_000).is_none());
        assert!(PtpTime::new(1 << 48, 0).is_none());
        let b = [0, 0, 0, 0, 0, 1, 0x3B, 0x9A, 0xCA, 0x00];
        assert!(PtpTime::read(&b).is_none());
        assert!(PtpTime::from_ns(-1).is_none());
        assert_eq!(PtpTime::from_ns_saturating(-5), PtpTime::ZERO);
        assert_eq!(
            PtpTime::from_ns_saturating(i128::MAX).seconds,
            PTP_MAX_SECONDS
        );
    }

    #[test]
    fn ptp_time_ordering_and_arith() {
        let a = PtpTime::new(10, 500).unwrap();
        let b = PtpTime::new(9, 999_999_999).unwrap();
        assert!(a > b);
        assert_eq!(a.to_ns() - b.to_ns(), 501);
    }

    #[test]
    fn correction_conversions() {
        assert_eq!(Correction::from_ns(1).scaled(), 65536);
        assert_eq!(Correction(65536 * 3 + 32768).ns(), 4);
        assert_eq!(Correction(65536 * 3 + 32767).ns(), 3);
        assert_eq!(Correction(-65536 * 2).ns(), -2);
        assert_eq!(Correction(-65536 * 2 - 40000).ns(), -3);
        assert_eq!(Correction(98304).ns_f64(), 1.5);
        assert_eq!(Correction::from_ns(i64::MAX), Correction(i64::MAX));
    }

    #[test]
    fn time_map_inverse() {
        let m = TimeMap {
            ref_host_ns: 1_000_000_000,
            ref_ptp_ns: 1_700_000_037_000_000_000,
            freq_ratio: 1.0 + 100e-6,
            epoch: 0,
            locked: true,
            role: PtpRole::Follower,
            gm_identity: ClockIdentity::default(),
            offset_ns: 0,
            mean_path_delay_ns: 0,
        };
        let h = 3_000_000_000u64;
        let p = m.host_to_ptp(h);
        assert_eq!(p, 1_700_000_037_000_000_000 + 2_000_200_000);
        assert_eq!(m.ptp_to_host(p), h);
        // Before the reference point too.
        let p0 = m.host_to_ptp(0);
        assert_eq!(p0, 1_700_000_037_000_000_000 - 1_000_100_000);
        assert_eq!(m.ptp_to_host(p0), 0);
        assert_eq!(m.offset_at_ref_ns(), 1_700_000_036_000_000_000);
    }
}
