//! Port of PengVIn `0.3.3` (`868b0c82`, GPL-3.0-or-later)
//! `apps/pengvin/src/title/native_jobs/draws/{order,exact}.rs` plus the
//! standalone `clear()` portion of `draws/lights.rs`.
//!
//! Directly targets dense 6,000–10,000 draw scenes on the title's own CPU
//! threads (zero external worker pool, zero Linux dependencies):
//! 1. **4-pass 11-bit LSD radix draw-list sort (`arrange`)**: replaces the
//!    title's O(n log n) draw-list sort (`+0x50A_1150`) at `+0x50A_1113` and
//!    `+0x50A_113F` with an O(n) radix sort and exact tie-break fallback.
//! 2. **O(n) hash-table draw-list handler join (`join`)**: replaces the
//!    title's duplicate-handler merge (`+0x50A_1190`) at `+0x50A_111B` with an
//!    open-addressed hash table + 12-ahead `_mm_prefetch`.
//! 3. **Fast chosen-lights sort + unlit-slot skip (`lights_clear`)**: replaces
//!    `+0x555_70C0` at `+0x3D7_5FC4` with radix `descending()` sort of chosen
//!    lights plus 8-ahead prefetched skipping of already-unlit light slots.

use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{base, blake3_matches, call_sites_group, expected_call};

// ---------------------------------------------------------------------------
// Exact partition & introsort fallback (`draws/exact.rs`)
// ---------------------------------------------------------------------------

mod exact {
    const SMALL: usize = 32;
    const FEW: usize = 40;

    pub(super) fn partition<T: Copy>(items: &mut [T], keep: impl Fn(&T) -> bool) -> usize {
        let (mut first, mut last) = (0, items.len());
        loop {
            while first < last && keep(&items[first]) {
                first += 1;
            }
            if first == last {
                return first;
            }
            loop {
                last -= 1;
                if first == last {
                    return first;
                }
                if keep(&items[last]) {
                    break;
                }
            }
            items.swap(first, last);
            first += 1;
        }
    }

    pub(super) fn sort<T: Copy>(items: &mut [T], less: &impl Fn(&T, &T) -> bool) {
        divide(items, items.len(), less);
    }

    fn divide<T: Copy>(mut items: &mut [T], mut ideal: usize, less: &impl Fn(&T, &T) -> bool) {
        loop {
            if items.len() <= SMALL {
                return insert(items, less);
            }
            if ideal == 0 {
                return heap(items, less);
            }
            let (low, high) = split(items, less);
            ideal = (ideal >> 1) + (ideal >> 2);
            let (left, rest) = std::mem::take(&mut items).split_at_mut(low);
            let right = &mut rest[high - low..];
            if left.len() < right.len() {
                divide(left, ideal, less);
                items = right;
            } else {
                divide(right, ideal, less);
                items = left;
            }
        }
    }

    fn insert<T: Copy>(items: &mut [T], less: &impl Fn(&T, &T) -> bool) {
        for at in 1..items.len() {
            let item = items[at];
            let mut hole = at;
            if less(&item, &items[0]) {
                items.copy_within(0..at, 1);
                hole = 0;
            } else {
                while less(&item, &items[hole - 1]) {
                    items[hole] = items[hole - 1];
                    hole -= 1;
                }
            }
            items[hole] = item;
        }
    }

    fn median<T: Copy>(
        items: &mut [T],
        first: usize,
        middle: usize,
        last: usize,
        less: &impl Fn(&T, &T) -> bool,
    ) {
        if less(&items[middle], &items[first]) {
            items.swap(middle, first);
        }
        if less(&items[last], &items[middle]) {
            items.swap(last, middle);
            if less(&items[middle], &items[first]) {
                items.swap(middle, first);
            }
        }
    }

    fn split<T: Copy>(items: &mut [T], less: &impl Fn(&T, &T) -> bool) -> (usize, usize) {
        let count = items.len();
        let (middle, end) = (count / 2, count - 1);
        if end > FEW {
            let step = count >> 3;
            median(items, 0, step, 2 * step, less);
            median(items, middle - step, middle, middle + step, less);
            median(items, end - 2 * step, end - step, end, less);
            median(items, step, middle, end - step, less);
        } else {
            median(items, 0, middle, end, less);
        }
        let (mut low, mut high) = (middle, middle + 1);
        while 0 < low
            && !less(&items[low - 1], &items[low])
            && !less(&items[low], &items[low - 1])
        {
            low -= 1;
        }
        while high < count
            && !less(&items[high], &items[low])
            && !less(&items[low], &items[high])
        {
            high += 1;
        }
        let (mut above, mut below) = (high, low);
        loop {
            while above < count {
                if !less(&items[low], &items[above]) {
                    if less(&items[above], &items[low]) {
                        break;
                    }
                    if high != above {
                        items.swap(high, above);
                    }
                    high += 1;
                }
                above += 1;
            }
            while 0 < below {
                if !less(&items[below - 1], &items[low]) {
                    if less(&items[low], &items[below - 1]) {
                        break;
                    }
                    low -= 1;
                    if low != below - 1 {
                        items.swap(low, below - 1);
                    }
                }
                below -= 1;
            }
            match (below == 0, above == count) {
                (true, true) => return (low, high),
                (true, false) => {
                    if high != above {
                        items.swap(low, high);
                    }
                    high += 1;
                    items.swap(low, above);
                    low += 1;
                    above += 1;
                }
                (false, true) => {
                    below -= 1;
                    low -= 1;
                    if below != low {
                        items.swap(below, low);
                    }
                    high -= 1;
                    items.swap(low, high);
                }
                (false, false) => {
                    below -= 1;
                    items.swap(above, below);
                    above += 1;
                }
            }
        }
    }

    fn sift<T: Copy>(items: &mut [T], top: usize, item: T, less: &impl Fn(&T, &T) -> bool) {
        let count = items.len();
        let (mut hole, mut at) = (top, top);
        let inner = (count - 1) >> 1;
        while at < inner {
            at = 2 * at + 2;
            if less(&items[at], &items[at - 1]) {
                at -= 1;
            }
            items[hole] = items[at];
            hole = at;
        }
        if at == inner && count % 2 == 0 {
            items[hole] = items[count - 1];
            hole = count - 1;
        }
        while top < hole {
            let parent = (hole - 1) >> 1;
            if !less(&items[parent], &item) {
                break;
            }
            items[hole] = items[parent];
            hole = parent;
        }
        items[hole] = item;
    }

    fn heap<T: Copy>(items: &mut [T], less: &impl Fn(&T, &T) -> bool) {
        for top in (0..items.len() / 2).rev() {
            sift(items, top, items[top], less);
        }
        for last in (1..items.len()).rev() {
            let item = items[last];
            items[last] = items[0];
            sift(&mut items[..last], 0, item, less);
        }
    }
}

// ---------------------------------------------------------------------------
// 4-pass 11-bit LSD radix draw-list sort & open-addressed hash join
// ---------------------------------------------------------------------------

const INDEX: u32 = 21;
const DIGIT: u32 = 11;
const DIGITS: usize = 4;
const SPREAD: usize = 1 << DIGIT;
const FEW: usize = 24;
const AHEAD: usize = 12;

const NEAR: u64 = 0xf8_7fff_ffff;
const FAR: u64 = 0xf9_7fff_ffff;

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Draw {
    entity: usize,
    handler: usize,
    part: u16,
    flags: u16,
    state: u32,
    distance: u32,
    level: u16,
    views: u16,
}

#[repr(C)]
struct List {
    _head: u32,
    kind: u32,
    _state: [u8; 0x18],
    room: u32,
    count: u32,
    draws: *mut Draw,
}

const _: () = {
    assert!(size_of::<Draw>() == 0x20);
    assert!(size_of::<List>() == 0x30);
    assert!(std::mem::offset_of!(List, room) == 0x20);
};

type Rule = unsafe extern "win64" fn(*mut List);

#[inline(always)]
unsafe fn read<T: Copy>(at: usize) -> T {
    // SAFETY: caller guarantees mapped title address.
    unsafe { (at as *const T).read() }
}

impl Draw {
    #[inline(always)]
    fn rank(&self, mask: u64) -> u64 {
        let group = 3 * u64::from(self.level & 4 == 0)
            + match self.state >> 24 & 12 {
                8 | 12 => 0,
                0 => 1,
                _ => 2,
            };
        let key = u64::from(self.distance) | u64::from(self.level) << 32;
        group << 40 | key & mask
    }
}

#[inline(always)]
fn index(key: u64) -> usize {
    key as usize & ((1 << INDEX) - 1)
}

fn descending(list: &mut [u32], score: impl Fn(u32) -> f32) {
    SCRATCH.with_borrow_mut(|scratch| {
        let mut ordered = true;
        scratch.rank(list.iter().map(|&item| {
            let score = score(item);
            ordered &= !score.is_nan();
            let bits = (score + 0.).to_bits();
            let rising = if bits >> 31 == 0 {
                bits | 1 << 31
            } else {
                !bits
            };
            u64::from(!rising)
        }));
        let Scratch { keys, other, .. } = scratch;
        if !ordered
            || keys
                .windows(2)
                .any(|pair| pair[0] >> INDEX == pair[1] >> INDEX)
        {
            return exact::sort(list, &|&a, &b| score(a) > score(b));
        }
        other.clear();
        other.extend(list.iter().map(|&item| u64::from(item)));
        for (item, &key) in list.iter_mut().zip(keys.iter()) {
            *item = other[index(key)] as u32;
        }
    });
}

#[derive(Default)]
struct Scratch {
    keys: Vec<u64>,
    other: Vec<u64>,
    draws: Vec<Draw>,
    seen: Vec<u32>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::default();
}

impl Scratch {
    fn digits(&mut self) {
        let count = self.keys.len();
        let mut tallies = [[0u32; SPREAD]; DIGITS];
        for &key in &self.keys {
            for (digit, tally) in tallies.iter_mut().enumerate() {
                tally[(key >> (INDEX + digit as u32 * DIGIT)) as usize % SPREAD] += 1;
            }
        }
        self.other.clear();
        self.other.resize(count, 0);
        for (digit, tally) in tallies.iter_mut().enumerate() {
            let shift = INDEX + digit as u32 * DIGIT;
            if tally[(self.keys[0] >> shift) as usize % SPREAD] as usize == count {
                continue;
            }
            let mut sum = 0;
            for slot in tally.iter_mut() {
                sum += std::mem::replace(slot, sum);
            }
            for &key in &self.keys {
                let slot = &mut tally[(key >> shift) as usize % SPREAD];
                self.other[*slot as usize] = key;
                *slot += 1;
            }
            std::mem::swap(&mut self.keys, &mut self.other);
        }
    }

    fn rank(&mut self, ranks: impl Iterator<Item = u64>) {
        self.keys.clear();
        let mut last = 0;
        let mut sorted = true;
        self.keys.extend(ranks.enumerate().map(|(index, rank)| {
            let key = rank << INDEX | index as u64;
            sorted &= key >= last;
            last = key;
            key
        }));
        if sorted {
            return;
        }
        if self.keys.len() < 256 {
            self.keys.sort_unstable();
        } else {
            self.digits();
        }
    }

    fn repeat(&mut self, draws: &[Draw]) {
        let Self { keys, other, .. } = self;
        other.clear();
        other.resize(keys.len(), 0);
        let mut class = 0;
        let mut last = None;
        for &key in keys.iter() {
            let at = index(key);
            let own = Some((key >> INDEX, draws[at].entity));
            class += u64::from(own != last);
            last = own;
            let group = key >> (INDEX + 40);
            other[at] = class << 32 | group << INDEX | at as u64;
        }
        let group = |item: &u64| (item >> INDEX) as u32 % 8;
        let own = |item: &u64| group(item) % 3 == 0;
        let near = |item: &u64| group(item) % 3 != 2;
        let whole = exact::partition(other, |item| group(item) < 3);
        let (first, rest) = other.split_at_mut(whole);
        for half in [first, rest] {
            let start = exact::partition(half, own);
            let (start, half) = half.split_at_mut(start);
            let middle = exact::partition(half, near);
            let (middle, end) = half.split_at_mut(middle);
            for part in [start, middle, end] {
                exact::sort(part, &|a, b| a >> 32 < b >> 32);
            }
        }
        std::mem::swap(keys, other);
    }

    fn arrange(&mut self, draws: &mut [Draw], mask: u64) {
        self.rank(draws.iter().map(|draw| draw.rank(mask)));
        let mut tied = false;
        let mut start = 0;
        while start + 1 < self.keys.len() {
            let rank = self.keys[start] >> INDEX;
            let mut end = start + 1;
            while end < self.keys.len() && self.keys[end] >> INDEX == rank {
                end += 1;
            }
            if end - start > 1 {
                let entity = |&key: &u64| draws[index(key)].entity;
                let same = &mut self.keys[start..end];
                same.sort_by_key(entity);
                tied |= same
                    .windows(2)
                    .any(|pair| entity(&pair[0]) == entity(&pair[1]));
            }
            start = end;
        }
        if tied {
            self.repeat(draws);
        }
        if self
            .keys
            .iter()
            .enumerate()
            .all(|(at, &key)| index(key) == at)
        {
            return;
        }
        self.draws.clear();
        self.draws.extend_from_slice(draws);
        for (draw, &key) in draws.iter_mut().zip(&self.keys) {
            *draw = self.draws[index(key)];
        }
    }

    unsafe fn join(&mut self, draws: &mut [Draw]) {
        let size = (draws.len() * 2).next_power_of_two();
        let turn = 64 - size.trailing_zeros();
        let mut fresh = false;
        for at in 0..draws.len() {
            if let Some(next) = draws.get(at + AHEAD) {
                // SAFETY: non-faulting prefetch hint.
                unsafe {
                    _mm_prefetch::<_MM_HINT_T0>(next.handler.wrapping_add(0x14) as *const i8)
                };
            }
            let handler = draws[at].handler;
            if handler == 0 || unsafe { read::<i16>(handler + 0x14) } >= 0 {
                continue;
            }
            if !std::mem::replace(&mut fresh, true) {
                self.seen.clear();
                self.seen.resize(size, 0);
            }
            let mut slot =
                (handler as u64 >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) as usize >> turn;
            while let Some(first) = self.seen[slot].checked_sub(1)
                && draws[first as usize].handler != handler
            {
                slot = (slot + 1) % size;
            }
            let Some(first) = self.seen[slot].checked_sub(1) else {
                self.seen[slot] = at as u32 + 1;
                continue;
            };
            let extra = draws[at];
            let first = &mut draws[first as usize];
            first.flags |= extra.flags;
            first.state |= extra.state;
            first.level |= extra.level;
            first.views |= extra.views & 0x1f;
            draws[at].handler = 0;
        }
    }
}

unsafe fn title(at: usize, list: *mut List) {
    // SAFETY: verified retail draw-list helper at `base() + at`.
    unsafe { std::mem::transmute::<usize, Rule>(base() + at)(list) }
}

unsafe extern "win64" fn arrange(list: *mut List) {
    // SAFETY: verified retail `List` layout and `draws` array length.
    unsafe {
        let count = (*list).count as usize;
        let mask = match (*list).kind {
            2 => NEAR,
            4 => FAR,
            _ => return title(0x50a_1150, list),
        };
        if !(FEW..1 << INDEX).contains(&count) {
            return title(0x50a_1150, list);
        }
        let draws = std::slice::from_raw_parts_mut((*list).draws, count);
        SCRATCH.with_borrow_mut(|scratch| scratch.arrange(draws, mask));
    }
}

unsafe extern "win64" fn join(list: *mut List) {
    // SAFETY: verified retail `List` layout and `draws` array length.
    unsafe {
        let count = (*list).count as usize;
        if count < FEW {
            return title(0x50a_1190, list);
        }
        let draws = std::slice::from_raw_parts_mut((*list).draws, count);
        SCRATCH.with_borrow_mut(|scratch| scratch.join(draws));
    }
}

// ---------------------------------------------------------------------------
// Standalone chosen-lights radix sort & unlit-slot skip (`draws/lights.rs`)
// ---------------------------------------------------------------------------

mod lights_clear {
    use super::*;

    const CHOSEN: usize = 0x957_f1a8;
    const SCORES: usize = 0x957_f1a0;
    const SLOTS: usize = 0x765_b060;
    const TAKEN: usize = 0x765_b17c;
    const UNLIT: usize = 0x5fc_6f48;

    pub(super) const CLEAR: usize = 0x555_70c0;
    const LET_GO: usize = 0x4e3_af50;
    const RESET: usize = 0x4e3_ad10;

    const COUNT: usize = 0xf8;
    const SIZE: usize = 0x3e0;
    const POWER: usize = 0x3d0;
    const NEAR_PREFETCH: usize = 8;

    type Job = unsafe extern "win64" fn();
    type Act = unsafe extern "win64" fn(usize);

    #[repr(C)]
    struct Array {
        room: u32,
        count: u32,
        items: *mut u8,
    }

    static CLEARED: AtomicUsize = AtomicUsize::new(0);

    unsafe fn array(at: usize) -> &'static mut Array {
        // SAFETY: verified retail static `Array` global.
        unsafe { &mut *((base() + at) as *mut Array) }
    }

    unsafe fn chosen() -> &'static mut [u32] {
        // SAFETY: verified retail chosen-lights `Array`.
        unsafe {
            let Array { count, items, .. } = array(CHOSEN);
            if *count == 0 {
                return &mut [];
            }
            std::slice::from_raw_parts_mut(items.cast(), *count as usize)
        }
    }

    pub(super) unsafe extern "win64" fn clear() {
        // SAFETY: verified retail light-slot layout and callees (`+0x555_70c0`,
        // `+0x4e3_af50`, `+0x4e3_ad10`).
        unsafe {
            let b = base();
            let slots = array(SLOTS);
            let first = slots.items as usize;
            let full = slots.count as usize == COUNT && first != 0;
            if !full || CLEARED.load(Ordering::Relaxed) != first {
                std::mem::transmute::<usize, Job>(b + CLEAR)();
                CLEARED.store(slots.items as usize, Ordering::Relaxed);
                return;
            }
            let scores = read::<usize>(b + SCORES);
            descending(chosen(), |light| read(scores + light as usize * 12 + 4));
            let let_go = std::mem::transmute::<usize, Act>(b + LET_GO);
            let reset = std::mem::transmute::<usize, Act>(b + RESET);
            let unlit = u64::from(read::<u32>(b + UNLIT));
            for slot in (0..COUNT).map(|index| first + index * SIZE) {
                _mm_prefetch::<_MM_HINT_T0>((slot + NEAR_PREFETCH * SIZE + POWER) as *const i8);
                if read::<u64>(slot + POWER) != unlit {
                    let_go(slot + 0x2c0);
                    reset(slot);
                    ((slot + POWER) as *mut u64).write(unlit);
                }
            }
            ((b + TAKEN) as *mut u32).write(0);
        }
    }
}

/// Installs PengVIn's O(n) radix draw-list sort, O(n) hash-table draw-list
/// handler join, and fast chosen-lights clear on the verified retail image.
///
/// # Safety
/// `base..base + size` must be the mapped retail image with no title threads running.
pub(super) unsafe fn install(base: usize, size: usize) {
    if size < 0x5ec_0000 {
        tracing::warn!(size, "pengvin_opt: draw_order skipped: image too small");
        return;
    }

    let same = |start: usize, end: usize, digest: &str| {
        // SAFETY: `end <= size` within retail `.text`.
        unsafe { blake3_matches(base, start, end, digest) }
    };

    let mut order_ok = false;
    if same(
        0x50a_10d0,
        0x50a_125f,
        "4a2cb25f2dff07ec74a958aeb7d58e13baf996931850f34eee80352992c65e51",
    ) && same(
        0x1e_78f0,
        0x1e_7b77,
        "f3830d27da52bab86f447f64cadcacef2ce64320b6c05f333055acb78e31d546",
    ) && same(
        0x1e_7b80,
        0x1e_7e07,
        "c6b5c9bff45dc5b1035b948d070b5571b7330362479e14ca435833e6a23b8b4b",
    ) && same(
        0x5eb_7290,
        0x5eb_72ec,
        "bb23e249a3b7d5a9c1ca5922503d340ff2af31ff13f586d8ebad0b09ffbecc4d",
    ) {
        let sort = arrange as *const () as usize;
        let calls = [
            (base + 0x50a_1113, expected_call(0x50a_1113, 0x50a_1150), sort),
            (
                base + 0x50a_111b,
                expected_call(0x50a_111b, 0x50a_1190),
                join as *const () as usize,
            ),
            (base + 0x50a_113f, expected_call(0x50a_113f, 0x50a_1150), sort),
        ];
        // SAFETY: idle mapped image, BLAKE3 verified above.
        match unsafe { call_sites_group("draw_order", &calls) } {
            Ok(()) => order_ok = true,
            Err(err) => tracing::warn!(%err, "pengvin_opt: draw_order hook failed"),
        }
    } else {
        tracing::warn!("pengvin_opt: draw_order bytes differ, keeping original");
    }

    let mut lights_clear_ok = false;
    if same(
        0x555_70c0,
        0x555_72c0,
        "d183e9f48f3508f39b56262e34a804844c58e95cb45c6f818dd3687b34edae0c",
    ) && same(
        0x4e3_ad10,
        0x4e3_af32,
        "eebceaf576e14e84d72c7281dbceec183c7bdde79449d4a44ffe71ff9326edd7",
    ) && same(
        0x4e3_af50,
        0x4e3_af9f,
        "c02191c966523a38ee0187d44e484c482b22e6e092621269e6e300dba4004db5",
    ) {
        let calls = [(
            base + 0x3d7_5fc4,
            expected_call(0x3d7_5fc4, lights_clear::CLEAR),
            lights_clear::clear as *const () as usize,
        )];
        // SAFETY: idle mapped image, BLAKE3 verified above.
        match unsafe { call_sites_group("lights_clear", &calls) } {
            Ok(()) => lights_clear_ok = true,
            Err(err) => tracing::warn!(%err, "pengvin_opt: lights_clear hook failed"),
        }
    }

    tracing::info!(
        order = order_ok,
        lights_clear = lights_clear_ok,
        "pengvin_opt: draw_order installed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_draw(entity: usize, handler: usize, state: u32, distance: u32, level: u16) -> Draw {
        Draw {
            entity,
            handler,
            part: 0,
            flags: 0,
            state,
            distance,
            level,
            views: 0,
        }
    }

    #[test]
    fn radix_arrange_matches_reference_order_for_large_draw_lists() {
        let mut draws: Vec<Draw> = (0..1200u32)
            .map(|i| {
                let x = i.wrapping_mul(2_654_435_761);
                let state = match x % 4 {
                    0 => 8 << 24,
                    1 => 12 << 24,
                    2 => 0,
                    _ => 4 << 24,
                };
                let level = ((x >> 8) as u16) & 0x00ff;
                make_draw(
                    (x as usize) & 0x1ff,
                    0,
                    state,
                    (x >> 3) & 0x7fff_ffff,
                    level,
                )
            })
            .collect();
        // Inject explicit exact ties (same rank + same entity) to exercise `repeat()`.
        draws[10] = draws[5];
        draws[500] = draws[5];
        draws[999] = draws[42];

        let mut scratch = Scratch::default();
        scratch.arrange(&mut draws, NEAR);
        for w in draws.windows(2) {
            let a = (w[0].rank(NEAR), w[0].entity);
            let b = (w[1].rank(NEAR), w[1].entity);
            assert!(a <= b, "out of order: {a:?} > {b:?}");
        }
    }

    #[test]
    fn descending_sorts_floats_including_negatives_and_ties() {
        let scores = [-10.0f32, 0.0, 42.5, -0.0, 3.25, 42.5, -100.0, 1.0];
        let mut idx: Vec<u32> = (0..scores.len() as u32).collect();
        descending(&mut idx, |i| scores[i as usize]);
        let ordered: Vec<f32> = idx.iter().map(|&i| scores[i as usize]).collect();
        assert!(ordered.windows(2).all(|w| w[0] >= w[1]), "got {ordered:?}");
    }

    #[test]
    fn hash_join_merges_duplicate_negative_flag_handlers() {
        #[repr(C)]
        struct FakeHandler {
            _pad: [u8; 0x14],
            flag: i16,
        }
        let h_merge = FakeHandler { _pad: [0; 0x14], flag: -1 };
        let h_keep = FakeHandler { _pad: [0; 0x14], flag: 1 };
        let addr_m = std::ptr::from_ref(&h_merge).addr();
        let addr_k = std::ptr::from_ref(&h_keep).addr();

        let mut draws = vec![
            Draw { entity: 1, handler: addr_m, part: 0, flags: 0x01, state: 0x10, distance: 1, level: 0x02, views: 0x03 },
            Draw { entity: 2, handler: addr_k, part: 0, flags: 0x04, state: 0x20, distance: 2, level: 0x00, views: 0x01 },
            Draw { entity: 3, handler: addr_m, part: 0, flags: 0x08, state: 0x40, distance: 3, level: 0x04, views: 0x3c },
            Draw { entity: 4, handler: addr_k, part: 0, flags: 0x10, state: 0x80, distance: 4, level: 0x00, views: 0x02 },
        ];
        let mut scratch = Scratch::default();
        // SAFETY: `h_merge` and `h_keep` live on the stack for the duration of `join`.
        unsafe { scratch.join(&mut draws) };

        assert_eq!(draws[0].handler, addr_m);
        assert_eq!(draws[0].flags, 0x09);
        assert_eq!(draws[0].state, 0x50);
        assert_eq!(draws[0].level, 0x06);
        assert_eq!(draws[0].views, 0x03 | (0x3c & 0x1f));
        // Duplicate merged entry cleared.
        assert_eq!(draws[2].handler, 0);
        // Positive-flag handler untouched.
        assert_eq!(draws[1].handler, addr_k);
        assert_eq!(draws[3].handler, addr_k);
    }
}
