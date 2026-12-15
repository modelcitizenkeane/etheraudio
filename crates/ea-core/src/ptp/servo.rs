// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Follower clock servo: median-of-5 path delay filter and a PI servo that
//! steers the frequency of the virtual PTP clock (SPEC section 6).
//!
//! The servo works on `offset = local − master` in ns, sampled once per Sync.
//! Its output is the fractional frequency `y` of the virtual PTP clock
//! relative to the host clock (`freq_ratio = 1 + y`):
//!
//! ```text
//! integral += ki × offset / T
//! y        = −(kp × offset / T + integral)      clamped to ±500 ppm
//! ```
//!
//! where `T` is the sync interval in ns, so `kp` and `ki` are "per sync"
//! gains (kp = 0.7 removes 70 % of the measured offset over the next sync
//! interval). The closed loop has poles at |z| = √(1 − kp) ≈ 0.55: stable and
//! well damped. Offsets above the step threshold (1 ms) are not slewed; after
//! `step_confirm` such samples in a row the caller steps the clock and
//! increments the epoch. A shorter run of them (one Sync held up by a busy
//! Mac) is ignored: it neither moves the frequency nor steps the clock.

/// Servo tuning and lock criteria.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ServoConfig {
    /// Proportional gain per sync interval.
    pub kp: f64,
    /// Integral gain per sync interval.
    pub ki: f64,
    /// Maximum |fractional frequency| (5e-4 = 500 ppm).
    pub max_freq: f64,
    /// |offset| above which the clock is stepped (ns).
    pub step_threshold_ns: i64,
    /// |offset| below which a sample counts towards lock (ns).
    pub lock_threshold_ns: i64,
    /// Consecutive good samples required to lock.
    pub lock_count: u32,
    /// Consecutive samples above `step_threshold_ns` required before a step.
    /// Shorter runs are outliers and are ignored.
    pub step_confirm: u32,
}

impl Default for ServoConfig {
    fn default() -> Self {
        ServoConfig {
            kp: 0.7,
            ki: 0.3,
            max_freq: 500e-6,
            step_threshold_ns: 1_000_000,
            lock_threshold_ns: 50_000,
            lock_count: 8,
            step_confirm: 3,
        }
    }
}

/// What the caller must do with the clock after a sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ServoOutput {
    /// Step the clock by −`offset_ns` (and increment the epoch). The servo
    /// is now unlocked; the frequency is unchanged.
    Step { offset_ns: i64 },
    /// Set the clock's fractional frequency to `freq` (ratio = 1 + freq).
    Adjust { freq: f64 },
}

/// PI servo state.
#[derive(Clone, Debug)]
pub struct PiServo {
    cfg: ServoConfig,
    integral: f64,
    freq: f64,
    good: u32,
    big: u32,
    locked: bool,
}

impl PiServo {
    pub fn new(cfg: ServoConfig) -> Self {
        PiServo {
            cfg,
            integral: 0.0,
            freq: 0.0,
            good: 0,
            big: 0,
            locked: false,
        }
    }

    /// Configuration in use.
    pub fn config(&self) -> &ServoConfig {
        &self.cfg
    }

    /// Feed one offset sample (`local − master`, ns) taken `interval_ns`
    /// after the previous one (nominal sync interval).
    pub fn sample(&mut self, offset_ns: i64, interval_ns: u64) -> ServoOutput {
        if offset_ns.unsigned_abs() > self.cfg.step_threshold_ns.unsigned_abs() {
            self.big = self.big.saturating_add(1);
            if self.big < self.cfg.step_confirm.max(1) {
                // Possibly a single late Sync: hold the frequency, no step.
                return ServoOutput::Adjust { freq: self.freq };
            }
            self.big = 0;
            self.unlock();
            return ServoOutput::Step { offset_ns };
        }
        self.big = 0;
        let t = interval_ns.clamp(1_000_000, 16_000_000_000) as f64;
        let o = offset_ns as f64;
        let max = self.cfg.max_freq;
        // Anti-windup: the integral alone may never exceed the clamp.
        self.integral = (self.integral + self.cfg.ki * o / t).clamp(-max, max);
        self.freq = (-(self.cfg.kp * o / t + self.integral)).clamp(-max, max);
        if offset_ns.unsigned_abs() < self.cfg.lock_threshold_ns.unsigned_abs() {
            self.good = self.good.saturating_add(1);
            if self.good >= self.cfg.lock_count {
                self.locked = true;
            }
        } else {
            // Lock, once acquired, is only lost by a step or a timeout.
            self.good = 0;
        }
        ServoOutput::Adjust { freq: self.freq }
    }

    /// Clear lock state (master change, timeout, step). Frequency is kept.
    pub fn unlock(&mut self) {
        self.good = 0;
        self.big = 0;
        self.locked = false;
    }

    /// Forget everything including the learned frequency.
    pub fn reset(&mut self) {
        *self = PiServo::new(self.cfg);
    }

    /// Lock state.
    pub fn locked(&self) -> bool {
        self.locked
    }

    /// Current fractional frequency output.
    pub fn freq(&self) -> f64 {
        self.freq
    }

    /// Seed the frequency (e.g. holdover value). Clamped.
    pub fn set_freq(&mut self, freq: f64) {
        let max = self.cfg.max_freq;
        self.freq = freq.clamp(-max, max);
        self.integral = -self.freq;
    }
}

/// Median-of-N (N = 5) filter for path delay samples. Fixed size, no allocation.
#[derive(Clone, Debug, Default)]
pub struct DelayFilter {
    samples: [i64; DelayFilter::LEN],
    len: usize,
    next: usize,
}

impl DelayFilter {
    /// Window length.
    pub const LEN: usize = 5;

    pub fn new() -> Self {
        Self::default()
    }

    /// Add a sample and return the new median.
    pub fn push(&mut self, sample_ns: i64) -> i64 {
        self.samples[self.next] = sample_ns;
        self.next = (self.next + 1) % Self::LEN;
        self.len = (self.len + 1).min(Self::LEN);
        self.median().expect("non-empty after push")
    }

    /// Median of the samples held (mean of the middle two for even counts).
    pub fn median(&self) -> Option<i64> {
        if self.len == 0 {
            return None;
        }
        let mut s = [0i64; Self::LEN];
        s[..self.len].copy_from_slice(&self.samples[..self.len]);
        let s = &mut s[..self.len];
        s.sort_unstable();
        let m = self.len / 2;
        Some(if self.len % 2 == 1 {
            s[m]
        } else {
            (s[m - 1] + s[m]) / 2
        })
    }

    /// Number of samples held (≤ 5).
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 125_000_000;

    #[test]
    fn median_of_five() {
        let mut f = DelayFilter::new();
        assert_eq!(f.median(), None);
        assert_eq!(f.push(100), 100);
        assert_eq!(f.push(300), 200);
        assert_eq!(f.push(200), 200);
        assert_eq!(f.push(10_000), 250);
        assert_eq!(f.push(150), 200);
        // Oldest (100) drops out: {300, 200, 10000, 150, 50}
        assert_eq!(f.push(50), 200);
        assert_eq!(f.len(), 5);
        // A single outlier never moves the median far.
        assert_eq!(f.push(-1_000_000), 150);
        f.reset();
        assert!(f.is_empty());
    }

    #[test]
    fn step_above_threshold_after_three_in_a_row() {
        let mut s = PiServo::new(ServoConfig::default());
        assert!(matches!(s.sample(1_000_001, T), ServoOutput::Adjust { .. }));
        assert!(matches!(
            s.sample(-2_000_000, T),
            ServoOutput::Adjust { .. }
        ));
        assert_eq!(
            s.sample(1_500_000, T),
            ServoOutput::Step {
                offset_ns: 1_500_000
            }
        );
        // The count starts again after a step.
        assert!(matches!(s.sample(2_000_000, T), ServoOutput::Adjust { .. }));
        assert!(matches!(s.sample(1_000_000, T), ServoOutput::Adjust { .. }));
    }

    #[test]
    fn single_outlier_is_ignored_while_locked() {
        let mut s = PiServo::new(ServoConfig::default());
        for _ in 0..20 {
            s.sample(1_000, T);
        }
        assert!(s.locked());
        let before = s.freq();
        // One Sync held up 1.5 ms by a busy host: no step, no frequency jump.
        assert_eq!(s.sample(1_500_000, T), ServoOutput::Adjust { freq: before });
        assert!(s.locked());
        // A normal sample, then two outliers in a row: still no step.
        s.sample(1_000, T);
        s.sample(1_500_000, T);
        s.sample(1_500_000, T);
        assert!(matches!(s.sample(1_000, T), ServoOutput::Adjust { .. }));
        assert!(s.locked());
    }

    #[test]
    fn proportional_and_integral_signs() {
        let mut s = PiServo::new(ServoConfig::default());
        // Local ahead by 10 us → slow down.
        let ServoOutput::Adjust { freq } = s.sample(10_000, T) else {
            panic!()
        };
        let expect = -(0.7 * 10_000.0 / T as f64 + 0.3 * 10_000.0 / T as f64);
        assert!((freq - expect).abs() < 1e-15, "{freq} vs {expect}");
        assert!(freq < 0.0);
    }

    #[test]
    fn frequency_clamped() {
        let mut s = PiServo::new(ServoConfig::default());
        let ServoOutput::Adjust { freq } = s.sample(999_000, 1_000_000) else {
            panic!()
        };
        assert_eq!(freq, -500e-6);
        let ServoOutput::Adjust { freq } = s.sample(-999_000, 1_000_000) else {
            panic!()
        };
        assert!((-500e-6..=500e-6).contains(&freq));
    }

    /// Closed loop: a host clock 100 ppm off converges and locks.
    #[test]
    fn converges_on_constant_drift() {
        let mut s = PiServo::new(ServoConfig::default());
        let drift = 100e-6; // master runs 100 ppm faster than host
        let mut offset = 500_000.0f64; // local − master
        let mut locked_at = None;
        for k in 0..200 {
            let y = match s.sample(offset.round() as i64, T) {
                ServoOutput::Adjust { freq } => freq,
                ServoOutput::Step { .. } => panic!("unexpected step"),
            };
            offset += (y - drift) * T as f64;
            if s.locked() && locked_at.is_none() {
                locked_at = Some(k);
            }
        }
        assert!(offset.abs() < 10.0, "residual {offset}");
        assert!((s.freq() - drift).abs() < 1e-9);
        assert!(locked_at.unwrap() < 60, "locked at {locked_at:?}");
    }

    #[test]
    fn lock_requires_eight_consecutive_and_holds() {
        let mut s = PiServo::new(ServoConfig::default());
        for _ in 0..7 {
            s.sample(1_000, T);
        }
        assert!(!s.locked());
        s.sample(60_000, T); // resets the count
        for _ in 0..7 {
            s.sample(1_000, T);
        }
        assert!(!s.locked());
        s.sample(1_000, T);
        assert!(s.locked());
        // Stays locked for offsets between 50 us and 1 ms.
        s.sample(500_000, T);
        assert!(s.locked());
        // One sample above 1 ms is an outlier: still locked.
        s.sample(2_000_000, T);
        assert!(s.locked());
        // Lost by a step (three in a row).
        s.sample(2_000_000, T);
        s.sample(2_000_000, T);
        assert!(!s.locked());
    }

    #[test]
    fn set_freq_and_reset() {
        let mut s = PiServo::new(ServoConfig::default());
        s.set_freq(1.0);
        assert_eq!(s.freq(), 500e-6);
        s.reset();
        assert_eq!(s.freq(), 0.0);
    }
}
