//! Per-thread negative & local-range cache for in-flight write checks during
//! command recording (LMB #810 by @Anon0ne, layered behind BOBA's lock-free
//! seqlock bounding box). Only addresses and a generation are cached, never
//! resource pointers.

use std::cell::RefCell;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

type Range = (usize, usize);
type Owned = (usize, usize, usize);

/// One KiB per recording thread. For snapshots with more than `MAX_LOCAL`
/// joined ranges, retain just the last known negative gap and fall back to the
/// shared index for misses.
const MAX_LOCAL: usize = 64;

struct Cache {
    generation: u64,
    gap: Range,
    ranges: [Range; MAX_LOCAL],
    count: usize,
}

impl Cache {
    const EMPTY: Self = Self {
        generation: 0,
        gap: (0, 0),
        ranges: [(0, 0); MAX_LOCAL],
        count: 0,
    };
}

struct Snapshot {
    /// Seqlock sequence (even = stable, odd = writer active). Also serves as
    /// the monotonic generation token for per-thread caches (every publish
    /// advances by 2).
    seq: AtomicU64,
    min: AtomicUsize,
    max: AtomicUsize,
    ranges: RwLock<(Vec<Range>, Vec<Owned>)>,
}

impl Snapshot {
    const fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            min: AtomicUsize::new(usize::MAX),
            max: AtomicUsize::new(0),
            ranges: RwLock::new((Vec::new(), Vec::new())),
        }
    }

    #[inline]
    fn disjoint(&self, from: usize, to: usize) -> bool {
        let s1 = self.seq.load(Ordering::Acquire);
        if s1 & 1 != 0 {
            return false;
        }
        let min = self.min.load(Ordering::Acquire);
        let max = self.max.load(Ordering::Acquire);
        // Pairs with `fence(Release)` after the writer's odd `seq` store so
        // the bounds loads cannot sink past the sequence re-check.
        std::sync::atomic::fence(Ordering::Acquire);
        if self.seq.load(Ordering::Acquire) != s1 {
            return false;
        }
        min >= max || to <= min || from >= max
    }

    fn publish(&self, written: &[Range], by_copy: &[Owned]) {
        let mut now = self.ranges.write().unwrap_or_else(|e| e.into_inner());
        let mut min = usize::MAX;
        let mut max = 0usize;
        for &(a, b) in written {
            if a < b {
                min = min.min(a);
                max = max.max(b);
            }
        }
        for &(_, a, b) in by_copy {
            if a < b {
                min = min.min(a);
                max = max.max(b);
            }
        }
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        now.0.clear();
        now.0.extend_from_slice(written);
        now.1.clear();
        now.1.extend_from_slice(by_copy);
        self.min.store(min, Ordering::Relaxed);
        self.max.store(max, Ordering::Relaxed);
        // Publish even generation before releasing the write lock so any reader
        // observing the new generation sees the updated slices and bounds.
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    #[inline]
    fn overlaps(&self, cache: &mut Cache, from: usize, to: usize) -> bool {
        if from >= to {
            return false;
        }
        if self.disjoint(from, to) {
            return false;
        }
        let seq = self.seq.load(Ordering::Acquire);
        if (seq & 1) == 0 && seq != 0 && seq == cache.generation {
            if from >= cache.gap.0 && to <= cache.gap.1 {
                return false;
            }
            if cache.count <= MAX_LOCAL {
                return super::touches(&cache.ranges[..cache.count], from, to);
            }
        }
        self.lookup(cache, from, to)
    }

    fn lookup(&self, cache: &mut Cache, from: usize, to: usize) -> bool {
        let now = self.ranges.read().unwrap_or_else(|e| e.into_inner());
        let ranges = &now.0;
        let seq = self.seq.load(Ordering::Relaxed);
        cache.generation = seq;
        cache.count = ranges.len();
        if ranges.len() <= MAX_LOCAL {
            cache.ranges[..ranges.len()].copy_from_slice(ranges);
        }
        let i = ranges.partition_point(|r| r.1 <= from);
        let end = ranges.get(i).map_or(usize::MAX, |r| r.0);
        cache.gap = (if i == 0 { 0 } else { ranges[i - 1].1 }, end);
        to > end
    }
}

static CURRENT: Snapshot = Snapshot::new();

thread_local! {
    // Tied to CURRENT for its entire lifetime.
    static CACHE: RefCell<Cache> = const { RefCell::new(Cache::EMPTY) };
}

pub(super) fn publish(written: &[Range], by_copy: &[Owned]) {
    CURRENT.publish(written, by_copy);
}

#[inline]
#[cfg(test)]
pub(super) fn disjoint(from: usize, to: usize) -> bool {
    CURRENT.disjoint(from, to)
}

#[inline]
pub(super) fn overlaps(from: usize, to: usize) -> bool {
    CACHE.with_borrow_mut(|cache| CURRENT.overlaps(cache, from, to))
}

pub(super) fn only(owner: usize, from: usize, to: usize) -> bool {
    if CURRENT.disjoint(from, to) {
        return true;
    }
    let now = CURRENT.ranges.read().unwrap_or_else(|e| e.into_inner());
    now.1
        .iter()
        .all(|&(o, a, b)| o == owner || a >= to || from >= b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_cache_matches_joined_ranges_across_publications() {
        let snapshot = Snapshot::new();
        let mut cache = Cache::EMPTY;
        for ranges in [
            &[][..],
            &[(0, 2), (5, 8), (16, 18)],
            &[(2, 5), (8, 16), (18, usize::MAX)],
            &[(1, usize::MAX)],
            &[],
        ] {
            snapshot.publish(ranges, &[]);
            for from in (0..24).chain([usize::MAX - 1, usize::MAX]) {
                for to in (0..24).chain([usize::MAX]) {
                    assert_eq!(
                        snapshot.overlaps(&mut cache, from, to),
                        super::super::touches(ranges, from, to)
                    );
                }
            }
        }
    }

    #[test]
    fn crossing_the_local_limit_never_reuses_old_entries() {
        let snapshot = Snapshot::new();
        let mut cache = Cache::EMPTY;
        let ranges: Vec<_> = (0..MAX_LOCAL * 2).map(|i| (4 * i, 4 * i + 2)).collect();
        for n in [MAX_LOCAL, MAX_LOCAL + 1, MAX_LOCAL * 2, 1, 0] {
            snapshot.publish(&ranges[..n], &[]);
            for start in 0..MAX_LOCAL * 8 {
                let end = start + 1;
                assert_eq!(
                    snapshot.overlaps(&mut cache, start, end),
                    super::super::touches(&ranges[..n], start, end)
                );
            }
        }
    }

    #[test]
    fn new_flight_inside_a_cached_gap_is_not_missed() {
        let snapshot = Snapshot::new();
        let mut cache = Cache::EMPTY;
        assert!(!snapshot.overlaps(&mut cache, 0, usize::MAX));
        std::thread::scope(|scope| {
            scope.spawn(|| snapshot.publish(&[(50, 60)], &[(1, 50, 60)]));
        });
        assert!(snapshot.overlaps(&mut cache, 51, 52));
        assert!(!snapshot.overlaps(&mut cache, 60, 90));
        assert!(snapshot.overlaps(&mut cache, 49, 51));
        snapshot.publish(&[], &[]);
        assert!(!snapshot.overlaps(&mut cache, 51, 52));
    }
}
