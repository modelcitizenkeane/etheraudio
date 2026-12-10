// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A minimal read-copy-update cell for publishing immutable tables to
//! real-time threads (SPEC 7, "RCU style").
//!
//! - Readers ([`RcuReader`]) are registered up front, one per real-time
//!   thread. [`RcuReader::read`] is a single atomic acquire load: no
//!   allocation, no locks, no syscalls. The returned reference borrows the
//!   reader mutably, so it must be dropped before the reader announces a
//!   quiescent state with [`RcuReader::quiescent`] (also a single atomic
//!   store). Readers call `quiescent` once per loop iteration.
//! - The writer ([`Rcu::publish`], non-real-time) swaps in a new boxed
//!   value and retires the old one. [`Rcu::reclaim`] frees a retired value
//!   only after BOTH a grace period (100 ms by default) has passed AND every
//!   reader has passed a quiescent state since the retirement (or has gone
//!   offline). The grace period alone would be enough in practice; the
//!   quiescent counters make it correct even if a reader stalls.

use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Default grace period before freeing a retired value.
pub const DEFAULT_GRACE_NS: u64 = 100_000_000;

/// Reader counter value meaning "offline" (thread exited).
const OFFLINE: u64 = u64::MAX;

struct Retired<T> {
    /// Kept only to be dropped on reclamation.
    _value: Box<T>,
    retired_at_ns: u64,
    /// Reader counters sampled right after the swap.
    counters: Vec<u64>,
}

/// The RCU cell. Share it as `Arc<Rcu<T>>`.
pub struct Rcu<T> {
    ptr: AtomicPtr<T>,
    readers: Vec<AtomicU64>,
    reader_taken: Vec<std::sync::atomic::AtomicBool>,
    retired: Mutex<Vec<Retired<T>>>,
    grace_ns: u64,
}

// SAFETY: the cell hands out shared references to T across threads (needs
// T: Sync) and moves boxed T values between threads for freeing (T: Send).
unsafe impl<T: Send + Sync> Send for Rcu<T> {}
// SAFETY: as above.
unsafe impl<T: Send + Sync> Sync for Rcu<T> {}

impl<T: Send + Sync> Rcu<T> {
    /// Creates a cell holding `initial`, with `num_readers` reader slots
    /// and the given grace period.
    pub fn new(initial: T, num_readers: usize, grace_ns: u64) -> Arc<Rcu<T>> {
        Arc::new(Rcu {
            ptr: AtomicPtr::new(Box::into_raw(Box::new(initial))),
            readers: (0..num_readers).map(|_| AtomicU64::new(OFFLINE)).collect(),
            reader_taken: (0..num_readers)
                .map(|_| std::sync::atomic::AtomicBool::new(false))
                .collect(),
            retired: Mutex::new(Vec::new()),
            grace_ns,
        })
    }

    /// Registers reader `slot` (each slot can be taken once). Returns None
    /// if the slot does not exist or is taken.
    pub fn reader(self: &Arc<Self>, slot: usize) -> Option<RcuReader<T>> {
        let taken = self.reader_taken.get(slot)?;
        if taken.swap(true, Ordering::AcqRel) {
            return None;
        }
        self.readers[slot].store(0, Ordering::SeqCst);
        Some(RcuReader {
            rcu: Arc::clone(self),
            slot,
            count: 0,
        })
    }

    /// Writer side (non-real-time): publishes `value`, retiring the
    /// previous one for later [`Rcu::reclaim`].
    pub fn publish(&self, value: T, now_ns: u64) {
        let new = Box::into_raw(Box::new(value));
        let old = self.ptr.swap(new, Ordering::SeqCst);
        let counters = self
            .readers
            .iter()
            .map(|c| c.load(Ordering::SeqCst))
            .collect();
        // SAFETY: `old` came from Box::into_raw and is no longer reachable
        // through `ptr`; readers may still hold references until they pass
        // a quiescent state, so it is only freed in reclaim().
        let value = unsafe { Box::from_raw(old) };
        self.retired
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Retired {
                _value: value,
                retired_at_ns: now_ns,
                counters,
            });
    }

    /// Frees retired values whose grace period has elapsed and that no
    /// reader can still reference. Returns the number freed.
    pub fn reclaim(&self, now_ns: u64) -> usize {
        let mut list = self.retired.lock().unwrap_or_else(|e| e.into_inner());
        let before = list.len();
        list.retain(|r| {
            let grace_over = now_ns.saturating_sub(r.retired_at_ns) >= self.grace_ns;
            let readers_done = self.readers.iter().zip(&r.counters).all(|(c, &at)| {
                let now = c.load(Ordering::SeqCst);
                at == OFFLINE || now == OFFLINE || now > at
            });
            !(grace_over && readers_done)
        });
        before - list.len()
    }

    /// Number of retired values not yet freed.
    #[cfg(test)]
    pub fn retired_len(&self) -> usize {
        self.retired.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl<T> Drop for Rcu<T> {
    fn drop(&mut self) {
        let p = *self.ptr.get_mut();
        if !p.is_null() {
            // SAFETY: no readers exist any more (they hold an Arc to us).
            drop(unsafe { Box::from_raw(p) });
        }
    }
}

/// A registered reader. Owned by exactly one (real-time) thread.
pub struct RcuReader<T: Send + Sync> {
    rcu: Arc<Rcu<T>>,
    slot: usize,
    count: u64,
}

impl<T: Send + Sync> RcuReader<T> {
    /// The current value. RT-safe: one atomic acquire load. The reference
    /// must be dropped before [`RcuReader::quiescent`] (enforced by the
    /// borrow checker).
    #[inline]
    pub fn read(&mut self) -> &T {
        // SAFETY: the pointee is freed only after this reader's counter has
        // advanced past the value's retirement, i.e. after quiescent() was
        // called, which requires this borrow to have ended.
        unsafe { &*self.rcu.ptr.load(Ordering::Acquire) }
    }

    /// Announces that this reader holds no references. RT-safe: one store.
    #[inline]
    pub fn quiescent(&mut self) {
        self.count += 1;
        self.rcu.readers[self.slot].store(self.count, Ordering::SeqCst);
    }
}

impl<T: Send + Sync> Drop for RcuReader<T> {
    fn drop(&mut self) {
        self.rcu.readers[self.slot].store(OFFLINE, Ordering::SeqCst);
        self.rcu.reader_taken[self.slot].store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Tracked(u32, Arc<AtomicUsize>);
    impl Drop for Tracked {
        fn drop(&mut self) {
            self.1.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn reclaim_waits_for_grace_and_readers() {
        let drops = Arc::new(AtomicUsize::new(0));
        let rcu = Rcu::new(Tracked(1, drops.clone()), 2, 100);
        let mut r0 = rcu.reader(0).unwrap();
        assert!(rcu.reader(0).is_none());
        let mut r1 = rcu.reader(1).unwrap();
        assert_eq!(r0.read().0, 1);
        rcu.publish(Tracked(2, drops.clone()), 1000);
        assert_eq!(rcu.retired_len(), 1);
        // Grace not over.
        assert_eq!(rcu.reclaim(1050), 0);
        // Grace over but readers have not passed a quiescent state.
        assert_eq!(rcu.reclaim(2000), 0);
        r0.quiescent();
        assert_eq!(rcu.reclaim(2000), 0);
        r1.quiescent();
        assert_eq!(rcu.reclaim(2000), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(r1.read().0, 2);
        // An offline reader does not block reclamation.
        drop(r1);
        rcu.publish(Tracked(3, drops.clone()), 3000);
        r0.quiescent();
        assert_eq!(rcu.reclaim(4000), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
        drop(r0);
        drop(rcu);
        assert_eq!(drops.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn concurrent_readers_see_consistent_values() {
        let rcu = Rcu::new(vec![0u64; 64], 2, 1_000_000);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handles: Vec<_> = (0..2)
            .map(|slot| {
                let mut r = rcu.reader(slot).unwrap();
                let stop = stop.clone();
                std::thread::spawn(move || {
                    let mut n = 0u64;
                    while !stop.load(Ordering::Relaxed) {
                        let v = r.read();
                        let first = v[0];
                        assert!(v.iter().all(|&x| x == first));
                        n += 1;
                        r.quiescent();
                    }
                    n
                })
            })
            .collect();
        let t0 = std::time::Instant::now();
        for i in 1..2000u64 {
            let now = t0.elapsed().as_nanos() as u64;
            rcu.publish(vec![i; 64], now);
            rcu.reclaim(now);
        }
        stop.store(true, Ordering::Relaxed);
        for h in handles {
            assert!(h.join().unwrap() > 0);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        rcu.reclaim(u64::MAX);
        assert_eq!(rcu.retired_len(), 0);
    }
}
