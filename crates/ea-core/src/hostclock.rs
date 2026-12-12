// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Host monotonic clock, absolute sleeps and real-time thread promotion.
//!
//! `host_ns` (SPEC 3): macOS `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` (same
//! timebase as `mach_absolute_time`, in ns); Linux `CLOCK_MONOTONIC`.
//!
//! [`host_ns`], [`realtime_ns`], [`sleep_until_host_ns`] and the tick
//! conversions are safe to call from real-time threads: no allocation, no
//! locks (the macOS timebase is cached in a `OnceLock`, which is a single
//! atomic load once initialised; call [`init`] from a non-real-time thread
//! first so the first-call initialisation never happens on an RT thread).

use thiserror::Error;

/// SCHED_FIFO priority used for real-time threads on Linux (SPEC 7).
pub const LINUX_RT_PRIORITY: i32 = 70;

/// Error returned by [`promote_current_thread_realtime`].
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum RealtimeError {
    /// The OS refused the request for lack of privileges (Linux `EPERM`).
    #[error("permission denied for real-time scheduling")]
    PermissionDenied,
    /// The period/computation/constraint values are inconsistent.
    #[error("invalid real-time parameters")]
    InvalidArgument,
    /// A POSIX call failed with this errno.
    #[error("OS error {0}")]
    Os(i32),
    /// A Mach call failed with this `kern_return_t`.
    #[error("mach error {0}")]
    Mach(i32),
    /// Real-time promotion is not implemented on this platform.
    #[error("real-time scheduling unsupported on this platform")]
    Unsupported,
}

/// Moves the calling thread to the utility QoS class on macOS
/// (`pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0)`), so the
/// scheduler prefers the efficiency cores for it. For the engine's
/// non-real-time threads (SAP, API, network watch, heartbeat, Mach shm
/// server); the tx/rx threads keep their time-constraint policy. Call once
/// at thread start. Returns true if the class was applied; a no-op that
/// returns false on other platforms.
pub fn lower_current_thread_to_utility_qos() -> bool {
    #[cfg(target_vendor = "apple")]
    {
        // SAFETY: plain call on the current thread; int
        // pthread_set_qos_class_self_np(qos_class_t, int) from
        // <pthread/qos.h>, bound by the libc crate.
        let rc =
            unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) };
        rc == 0
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        false
    }
}

/// Initialises cached clock state (macOS timebase). Call once from a normal
/// thread at startup. Cheap and idempotent.
pub fn init() {
    #[cfg(target_os = "macos")]
    {
        let _ = imp::timebase();
    }
}

/// Host monotonic time in nanoseconds (SPEC 3). RT-safe.
#[inline]
pub fn host_ns() -> u64 {
    imp::host_ns()
}

/// Wall clock (`CLOCK_REALTIME`) in nanoseconds since the Unix epoch. RT-safe.
#[inline]
pub fn realtime_ns() -> u64 {
    imp::realtime_ns()
}

/// Sleeps until the host clock reaches `deadline_host_ns` (absolute).
/// Returns immediately if the deadline has passed. Retries on signal
/// interruption, so it never returns early. RT-safe (it blocks by design,
/// which is the point of an RT thread's period wait).
#[inline]
pub fn sleep_until_host_ns(deadline_host_ns: u64) {
    imp::sleep_until_host_ns(deadline_host_ns)
}

/// Converts host ns to host clock ticks (`mach_absolute_time` units on
/// macOS; identity elsewhere).
#[inline]
pub fn host_ns_to_ticks(ns: u64) -> u64 {
    imp::ns_to_ticks(ns)
}

/// Converts host clock ticks to host ns (identity outside macOS).
#[inline]
pub fn ticks_to_host_ns(ticks: u64) -> u64 {
    imp::ticks_to_ns(ticks)
}

/// Promotes the calling thread to real-time scheduling.
///
/// - macOS: `THREAD_TIME_CONSTRAINT_POLICY` via `thread_policy_set`, with
///   period/computation/constraint converted to absolute-time ticks,
///   preemptible. `computation_ns` must be nonzero and not exceed
///   `constraint_ns`; `constraint_ns` must not exceed `period_ns` unless
///   `period_ns` is 0 (aperiodic).
/// - Linux: `SCHED_FIFO` priority [`LINUX_RT_PRIORITY`] via
///   `pthread_setschedparam` (the timing arguments are validated but not
///   otherwise used). Returns [`RealtimeError::PermissionDenied`] without
///   `CAP_SYS_NICE` / RLIMIT_RTPRIO; callers then continue at normal priority.
///
/// Not RT-safe itself; call once at thread start.
pub fn promote_current_thread_realtime(
    period_ns: u64,
    computation_ns: u64,
    constraint_ns: u64,
) -> Result<(), RealtimeError> {
    if computation_ns == 0
        || computation_ns > constraint_ns
        || (period_ns != 0 && constraint_ns > period_ns)
    {
        return Err(RealtimeError::InvalidArgument);
    }
    imp::promote(period_ns, computation_ns, constraint_ns)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::RealtimeError;
    use std::sync::OnceLock;

    extern "C" {
        // <time.h>, macOS 10.12+. Not bound by the libc crate.
        fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
    }

    static TIMEBASE: OnceLock<(u32, u32)> = OnceLock::new();

    /// `(numer, denom)` of `mach_timebase_info`: ns = ticks * numer / denom.
    pub(super) fn timebase() -> (u32, u32) {
        *TIMEBASE.get_or_init(|| {
            let mut info = mach2::mach_time::mach_timebase_info { numer: 0, denom: 0 };
            // SAFETY: valid out pointer.
            let kr = unsafe { mach2::mach_time::mach_timebase_info(&mut info) };
            if kr != 0 || info.numer == 0 || info.denom == 0 {
                (1, 1)
            } else {
                (info.numer, info.denom)
            }
        })
    }

    #[inline]
    pub(super) fn host_ns() -> u64 {
        // SAFETY: plain FFI call with a valid clock id.
        unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
    }

    #[inline]
    pub(super) fn realtime_ns() -> u64 {
        // SAFETY: plain FFI call with a valid clock id.
        unsafe { clock_gettime_nsec_np(libc::CLOCK_REALTIME) }
    }

    #[inline]
    pub(super) fn ns_to_ticks(ns: u64) -> u64 {
        let (numer, denom) = timebase();
        if numer == denom {
            return ns;
        }
        (ns as u128 * denom as u128 / numer as u128).min(u64::MAX as u128) as u64
    }

    #[inline]
    pub(super) fn ticks_to_ns(ticks: u64) -> u64 {
        let (numer, denom) = timebase();
        if numer == denom {
            return ticks;
        }
        (ticks as u128 * numer as u128 / denom as u128).min(u64::MAX as u128) as u64
    }

    pub(super) fn sleep_until_host_ns(deadline: u64) {
        let ticks = ns_to_ticks(deadline);
        // mach_wait_until can return early (KERN_ABORTED) on interruption.
        while host_ns() < deadline {
            // SAFETY: plain FFI call.
            unsafe {
                mach2::mach_time::mach_wait_until(ticks);
            }
        }
    }

    pub(super) fn promote(
        period: u64,
        computation: u64,
        constraint: u64,
    ) -> Result<(), RealtimeError> {
        use mach2::thread_policy::{
            thread_policy_set, thread_time_constraint_policy, THREAD_TIME_CONSTRAINT_POLICY,
            THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        };
        let to_u32 =
            |ns: u64| u32::try_from(ns_to_ticks(ns)).map_err(|_| RealtimeError::InvalidArgument);
        let mut policy = thread_time_constraint_policy {
            period: to_u32(period)?,
            computation: to_u32(computation)?,
            constraint: to_u32(constraint)?,
            preemptible: 1,
        };
        // SAFETY: pthread_self is always valid; pthread_mach_thread_np returns
        // the thread's port without taking a reference (no deallocation).
        let thread = unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) };
        // SAFETY: policy points to a properly sized, initialised struct and
        // the count matches its size in integer_t units.
        let kr = unsafe {
            thread_policy_set(
                thread as _,
                THREAD_TIME_CONSTRAINT_POLICY,
                &mut policy as *mut thread_time_constraint_policy as libc::thread_policy_t,
                THREAD_TIME_CONSTRAINT_POLICY_COUNT,
            )
        };
        if kr == 0 {
            Ok(())
        } else {
            Err(RealtimeError::Mach(kr))
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use super::{RealtimeError, LINUX_RT_PRIORITY};

    #[inline]
    fn clock_ns(clock: libc::clockid_t) -> u64 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: valid out pointer; these clocks always exist on Linux.
        unsafe {
            libc::clock_gettime(clock, &mut ts);
        }
        ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
    }

    #[inline]
    pub(super) fn host_ns() -> u64 {
        clock_ns(libc::CLOCK_MONOTONIC)
    }

    #[inline]
    pub(super) fn realtime_ns() -> u64 {
        clock_ns(libc::CLOCK_REALTIME)
    }

    #[inline]
    pub(super) fn ns_to_ticks(ns: u64) -> u64 {
        ns
    }

    #[inline]
    pub(super) fn ticks_to_ns(ticks: u64) -> u64 {
        ticks
    }

    pub(super) fn sleep_until_host_ns(deadline: u64) {
        let ts = libc::timespec {
            tv_sec: (deadline / 1_000_000_000) as libc::time_t,
            tv_nsec: (deadline % 1_000_000_000) as libc::c_long,
        };
        loop {
            // SAFETY: valid timespec; remainder is unused with TIMER_ABSTIME.
            let rc = unsafe {
                libc::clock_nanosleep(
                    libc::CLOCK_MONOTONIC,
                    libc::TIMER_ABSTIME,
                    &ts,
                    std::ptr::null_mut(),
                )
            };
            if rc != libc::EINTR {
                break;
            }
        }
    }

    pub(super) fn promote(
        _period: u64,
        _computation: u64,
        _constraint: u64,
    ) -> Result<(), RealtimeError> {
        let param = libc::sched_param {
            sched_priority: LINUX_RT_PRIORITY,
        };
        // SAFETY: pthread_self is valid; param is a valid pointer.
        let rc =
            unsafe { libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param) };
        match rc {
            0 => Ok(()),
            libc::EPERM => Err(RealtimeError::PermissionDenied),
            e => Err(RealtimeError::Os(e)),
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
mod imp {
    //! Portable fallback (development only): std clocks, no RT promotion.
    use super::RealtimeError;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    static START: OnceLock<Instant> = OnceLock::new();

    pub(super) fn host_ns() -> u64 {
        START.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
    }

    pub(super) fn realtime_ns() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    }

    pub(super) fn ns_to_ticks(ns: u64) -> u64 {
        ns
    }

    pub(super) fn ticks_to_ns(ticks: u64) -> u64 {
        ticks
    }

    pub(super) fn sleep_until_host_ns(deadline: u64) {
        loop {
            let now = host_ns();
            if now >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_nanos(deadline - now));
        }
    }

    pub(super) fn promote(_p: u64, _c: u64, _k: u64) -> Result<(), RealtimeError> {
        Err(RealtimeError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utility_qos_applies_on_macos_only() {
        let applied = std::thread::spawn(lower_current_thread_to_utility_qos)
            .join()
            .unwrap();
        #[cfg(target_vendor = "apple")]
        assert!(applied, "pthread_set_qos_class_self_np failed");
        #[cfg(not(target_vendor = "apple"))]
        assert!(!applied);
    }

    #[test]
    fn host_clock_is_monotonic_and_ticks() {
        init();
        let a = host_ns();
        let b = host_ns();
        assert!(b >= a);
        assert!(a > 0);
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(host_ns() - a >= 2_000_000);
    }

    #[test]
    fn realtime_is_plausible() {
        // After 2020-01-01 and before 2100.
        let r = realtime_ns();
        assert!(r > 1_577_836_800_000_000_000);
        assert!(r < 4_102_444_800_000_000_000);
    }

    #[test]
    fn tick_conversion_roundtrip() {
        for ns in [0u64, 1, 1_000, 20_833, 1_000_000_000, 1 << 50] {
            let t = host_ns_to_ticks(ns);
            let back = ticks_to_host_ns(t);
            assert!(back.abs_diff(ns) <= 100, "{ns} -> {t} -> {back}");
        }
    }

    #[test]
    fn absolute_sleep() {
        let start = host_ns();
        let deadline = start + 3_000_000;
        sleep_until_host_ns(deadline);
        let end = host_ns();
        assert!(end >= deadline);
        // Past deadlines return immediately.
        let t0 = host_ns();
        sleep_until_host_ns(t0.saturating_sub(1_000_000_000));
        assert!(host_ns() - t0 < 100_000_000);
    }

    #[test]
    fn realtime_promotion_validates_and_tries() {
        assert_eq!(
            promote_current_thread_realtime(1_000_000, 0, 500_000),
            Err(RealtimeError::InvalidArgument)
        );
        assert_eq!(
            promote_current_thread_realtime(1_000_000, 600_000, 500_000),
            Err(RealtimeError::InvalidArgument)
        );
        assert_eq!(
            promote_current_thread_realtime(1_000_000, 100_000, 2_000_000),
            Err(RealtimeError::InvalidArgument)
        );
        // Run on a throwaway thread: it may succeed (root) or be refused.
        let r = std::thread::spawn(|| promote_current_thread_realtime(1_000_000, 300_000, 900_000))
            .join()
            .unwrap();
        match r {
            Ok(()) | Err(RealtimeError::PermissionDenied) => {}
            other => panic!("unexpected result {other:?}"),
        }
    }
}
