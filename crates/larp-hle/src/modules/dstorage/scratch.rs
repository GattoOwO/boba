//! Reuse initialized file and inflate buffers (adapted from eyyun's
//! larpcity/larp #1544). Archive reads and decoded store hits use the same
//! slot. Both slots together retain at most the old store reader's allowance.

use std::collections::TryReserveError;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

pub(super) const RETAIN_CAP: usize = 8 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Read,
    Intermediate,
}

const MIB: usize = 1 << 20;

struct Pool {
    idle: [Vec<u8>; 2],
    live: usize,
    streak: Option<(Slot, usize, u8)>,
}

impl Pool {
    const fn new() -> Self {
        Self { idle: [Vec::new(), Vec::new()], live: 0, streak: None }
    }
}

/// Every thread's scratch pool so RAM-pressure reclamation reaches parked
/// workers too. Exited threads prune out on the next registration or release.
static WORKER_POOLS: Mutex<Vec<Weak<Mutex<Pool>>>> = Mutex::new(Vec::new());

thread_local! {
    static POOL: Arc<Mutex<Pool>> = {
        let pool = Arc::new(Mutex::new(Pool::new()));
        let mut workers = WORKER_POOLS.lock().unwrap_or_else(|e| e.into_inner());
        workers.retain(|w| w.strong_count() != 0);
        workers.push(Arc::downgrade(&pool));
        pool
    };
}

fn lock_pool(pool: &Mutex<Pool>) -> MutexGuard<'_, Pool> {
    pool.lock().unwrap_or_else(|e| e.into_inner())
}

/// Releases idle per-worker scratch buffers under host RAM pressure.
/// In-flight `Scratch` instances own their `Vec<u8>` directly; each buffer
/// drops outside both locks.
#[cold]
pub(super) fn release_idle() {
    release_idle_in(&WORKER_POOLS);
}

fn release_idle_in(workers: &Mutex<Vec<Weak<Mutex<Pool>>>>) {
    let pools: Vec<Arc<Mutex<Pool>>> = {
        let mut workers = workers.lock().unwrap_or_else(|e| e.into_inner());
        workers.retain(|w| w.strong_count() != 0);
        workers.iter().filter_map(Weak::upgrade).collect()
    };
    for pool in pools {
        let old = {
            let mut guard = lock_pool(&pool);
            guard.streak = None;
            std::mem::replace(&mut guard.idle, [Vec::new(), Vec::new()])
        };
        drop(old);
    }
}

/// A request owns its bytes until its last use, including on decoder replay.
/// The vector keeps its initialized high-water mark. Only the current prefix
/// is visible, and file reads must fill it completely before it can be used.
pub(super) struct Scratch {
    bytes: Vec<u8>,
    len: usize,
    slot: Slot,
    // The live-borrow count belongs to the thread that issued this buffer.
    _local: std::marker::PhantomData<*mut ()>,
}

impl Scratch {
    pub(super) fn read(len: usize) -> Result<Self, TryReserveError> {
        Self::take(Slot::Read, len, true)
    }

    pub(super) fn intermediate(len: usize) -> Result<Self, TryReserveError> {
        Self::take(Slot::Intermediate, len, true)
    }

    /// Reserves an intermediate buffer without zero-filling newly allocated
    /// capacity (`Tequila #65`). Callers must fill `0..n` through
    /// [`Self::spare_uninit`] and commit via [`Self::set_initialized_len`]
    /// before reading via `Deref`.
    pub(super) fn intermediate_uninit(len: usize) -> Result<Self, TryReserveError> {
        Self::take(Slot::Intermediate, len, false)
    }

    pub(super) fn spare_uninit(&mut self) -> &mut [std::mem::MaybeUninit<u8>] {
        // SAFETY: `capacity >= self.len`; returning the entire prefix as
        // `MaybeUninit<u8>` allows `libdeflate::zlib_uninit` to write into
        // both previously initialized and newly reserved capacity.
        unsafe { std::slice::from_raw_parts_mut(self.bytes.as_mut_ptr().cast(), self.len) }
    }

    /// Commits `n` bytes initialized into [`Self::spare_uninit`].
    ///
    /// # Safety
    /// The caller must have initialized `0..n` (`n <= self.len`).
    pub(super) unsafe fn set_initialized_len(&mut self, n: usize) {
        debug_assert!(n <= self.len);
        if self.bytes.len() < n {
            // SAFETY: caller guarantees `0..n` are initialized and `n <= capacity`.
            unsafe { self.bytes.set_len(n) };
        }
        self.len = n;
    }

    fn take(slot: Slot, len: usize, zero_fill: bool) -> Result<Self, TryReserveError> {
        Self::take_with(slot, len, zero_fill, Vec::try_reserve_exact)
    }

    fn take_with(
        slot: Slot,
        len: usize,
        zero_fill: bool,
        reserve: impl FnOnce(&mut Vec<u8>, usize) -> Result<(), TryReserveError>,
    ) -> Result<Self, TryReserveError> {
        let mut bytes = POOL.with(|pool| {
            let mut pool = lock_pool(pool);
            let previous = pool.streak.take();
            pool.live += 1;
            if !(1..=RETAIN_CAP).contains(&len) {
                return Vec::new();
            }
            let index = slot as usize;
            let other = 1 - index;
            if len + pool.idle[other].capacity() <= RETAIN_CAP {
                return std::mem::take(&mut pool.idle[index]);
            }
            // A previous two-stage decode may occupy the entire allowance.
            if slot == Slot::Read && pool.idle[other].len() >= len {
                return std::mem::take(&mut pool.idle[other]);
            }
            // Nested stages interrupt the streak, even if dropped out of order.
            if pool.live == 1 {
                let mib = len.div_ceil(MIB);
                let count = match previous {
                    Some((s, size, n)) if s == slot && size == mib => n + 1,
                    _ => 1,
                };
                pool.streak = Some((slot, mib, count));
            }
            Vec::new()
        });
        if bytes.len() < len {
            let extra = len - bytes.len();
            if let Err(error) = reserve(&mut bytes, extra) {
                POOL.with(|pool| {
                    let mut pool = lock_pool(pool);
                    pool.live -= 1;
                    pool.streak = None;
                });
                return Err(error);
            }
            if zero_fill {
                bytes.resize(len, 0);
            }
        }
        Ok(Self { bytes, len, slot, _local: std::marker::PhantomData })
    }

    pub(super) fn truncate(&mut self, len: usize) {
        self.len = self.len.min(len);
    }
}

impl Deref for Scratch {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl DerefMut for Scratch {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.bytes[..self.len]
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let cap = self.bytes.capacity();
        let mut evicted = [Vec::new(), Vec::new()];
        let _ = POOL.try_with(|pool| {
            let mut pool = lock_pool(pool);
            pool.live -= 1;
            if !(1..=RETAIN_CAP).contains(&cap) || super::inflate_cache::under_pressure() {
                pool.streak = None;
                return;
            }
            let slot = self.slot as usize;
            if pool.live == 0 && matches!(pool.streak, Some((_, _, 3))) {
                pool.streak = None;
                // A conflict always allocated a fresh vector. Its initialized
                // length still holds the original request after truncate().
                if pool.idle[slot].capacity() < self.bytes.len() {
                    evicted[0] = std::mem::take(&mut pool.idle[1 - slot]);
                    evicted[1] = std::mem::replace(&mut pool.idle[slot], std::mem::take(&mut self.bytes));
                    return;
                }
            }
            if cap > pool.idle[slot].capacity() && cap + pool.idle[1 - slot].capacity() <= RETAIN_CAP {
                evicted[0] = std::mem::replace(&mut pool.idle[slot], std::mem::take(&mut self.bytes));
            }
        });
        drop(evicted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_stages_expose_only_their_prefix_and_reuse_initialized_bytes() {
        let mut source = Scratch::read(8192).unwrap();
        source.fill(0x2a);
        let mut packed = Scratch::intermediate(16384).unwrap();
        packed.fill(0x7a);
        packed.truncate(12);
        assert_eq!(&*packed, &[0x7a; 12]);
        assert_eq!(&*source, &[0x2a; 8192]);
        let addresses = (source.as_ptr(), packed.as_ptr());
        drop((source, packed));
        let source = Scratch::read(4).unwrap();
        let packed = Scratch::intermediate(512).unwrap();
        assert_eq!((source.as_ptr(), packed.as_ptr()), addresses);
        assert_eq!(&*source, &[0x2a; 4]);
        assert_eq!(&*packed, &[0x7a; 512]);
    }

    fn warm_pair() {
        drop(Scratch::read(4 * MIB).unwrap());
        drop(Scratch::intermediate(4 * MIB).unwrap());
        assert_eq!(capacities(), [4 * MIB; 2]);
    }

    fn capacities() -> [usize; 2] {
        POOL.with(|pool| {
            let pool = lock_pool(pool);
            let caps = pool.idle.each_ref().map(Vec::capacity);
            assert!(caps.iter().sum::<usize>() <= RETAIN_CAP);
            caps
        })
    }

    #[test]
    fn third_conflict_replaces_the_idle_pair_and_reuses_the_initialized_prefix() {
        warm_pair();
        let mut allocations = 0;
        for i in 0..6 {
            let mut read = Scratch::take_with(Slot::Read, 5 * MIB, true, |v, extra| {
                allocations += 1;
                v.try_reserve_exact(extra)
            }).unwrap();
            if i == 2 {
                read[5 * MIB - 1] = 42;
                read.truncate(7);
            } else if i > 2 {
                assert_eq!(read[5 * MIB - 1], 42);
            }
            drop(read);
            assert_eq!(capacities(), if i < 2 { [4 * MIB; 2] } else { [5 * MIB, 0] });
        }
        assert_eq!(allocations, 3);
    }

    #[test]
    fn reuse_outliers_failed_reserve_and_nested_borrows_interrupt_conflicts() {
        warm_pair();
        for _ in 0..4 {
            drop(Scratch::read(5 * MIB).unwrap());
            drop(Scratch::read(4 * MIB).unwrap());
        }
        let twice = || {
            for _ in 0..2 {
                drop(Scratch::read(5 * MIB).unwrap());
                assert_eq!(capacities(), [4 * MIB; 2]);
            }
        };
        twice();
        drop(Scratch::read(RETAIN_CAP + 1).unwrap());
        twice();
        assert!(Scratch::take_with(Slot::Read, 5 * MIB, true, |v, _| v.try_reserve_exact(usize::MAX)).is_err());
        twice();
        // Even a retainable request may receive an over-cap allocation.
        let oversized = Scratch::take_with(Slot::Read, 5 * MIB, true, |v, _| {
            v.try_reserve_exact(RETAIN_CAP + 1)
        }).unwrap();
        drop(oversized);
        twice();
        let third = Scratch::read(5 * MIB).unwrap();
        let live = Scratch::read(1).unwrap();
        drop(third);
        assert_eq!(capacities(), [0, 4 * MIB]);
        drop(live);
        assert_eq!(capacities(), [4 * MIB; 2]);
        POOL.with(|pool| {
            let pool = lock_pool(pool);
            assert!(pool.live == 0 && pool.streak.is_none());
        });
    }

    #[test]
    fn streak_requires_the_same_slot_and_rounded_size() {
        warm_pair();
        for (slot, len) in [
            (Slot::Read, 5 * MIB), (Slot::Read, 5 * MIB),
            (Slot::Intermediate, 5 * MIB), (Slot::Intermediate, 5 * MIB),
            (Slot::Intermediate, 5 * MIB + 1), (Slot::Intermediate, 6 * MIB - 1),
        ] {
            drop(Scratch::take(slot, len, true).unwrap());
            assert_eq!(capacities(), [4 * MIB; 2]);
        }
        drop(Scratch::intermediate(6 * MIB).unwrap());
        assert_eq!(capacities(), [0, 6 * MIB]);
    }

    #[test]
    fn a_large_idle_intermediate_becomes_the_read_buffer() {
        let packed = Scratch::intermediate(RETAIN_CAP).unwrap();
        let at = packed.as_ptr();
        drop(packed);
        for _ in 0..3 {
            let source = Scratch::read(1 << 20).unwrap();
            assert_eq!(source.as_ptr(), at);
            assert_eq!(source.len(), 1 << 20);
        }
        POOL.with(|pool| {
            assert_eq!(lock_pool(pool).idle.iter().map(Vec::capacity).sum::<usize>(), RETAIN_CAP);
        });
    }

    #[test]
    fn two_stages_share_one_retention_limit_and_outliers_leave_warm_storage_intact() {
        let source = Scratch::read(RETAIN_CAP / 2).unwrap();
        let at = source.as_ptr();
        drop(source);
        drop(Scratch::intermediate(RETAIN_CAP / 2).unwrap());
        drop(Scratch::read(RETAIN_CAP / 2 + 1).unwrap());
        drop(Scratch::intermediate(RETAIN_CAP / 2 + 1).unwrap());
        drop(Scratch::read(RETAIN_CAP + 1).unwrap());
        POOL.with(|pool| {
            assert!(lock_pool(pool).idle.iter().map(Vec::capacity).sum::<usize>() <= RETAIN_CAP)
        });
        assert_eq!(Scratch::read(1).unwrap().as_ptr(), at);
    }

    #[test]
    fn release_idle_frees_retained_worker_scratch() {
        let live = Arc::new(Mutex::new(Pool::new()));
        {
            let mut g = lock_pool(&live);
            g.idle[0] = Vec::with_capacity(4 * MIB);
            g.idle[1] = Vec::with_capacity(4 * MIB);
            g.streak = Some((Slot::Read, 5, 2));
        }
        let dead = Arc::new(Mutex::new(Pool::new()));
        let workers = Mutex::new(vec![Arc::downgrade(&live), Arc::downgrade(&dead)]);
        drop(dead);

        release_idle_in(&workers);

        let g = lock_pool(&live);
        assert_eq!(g.idle.each_ref().map(Vec::capacity), [0, 0]);
        assert!(g.streak.is_none());
        assert_eq!(workers.lock().unwrap().len(), 1, "dead worker weak pruned");
    }
}
