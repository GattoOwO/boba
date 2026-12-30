//! Ported from PengVIn `apps/pengvin/src/title/native_jobs/{instance_indices,coronas}.rs`
//! (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, commit `d3d6687c`, GPL-3.0-or-later).
//!
//! Thread-local atomic-contention reducers for the retail `1.0.2.1` executable:
//! - `instance_indices` (`0x4e4_62a0` / `0x30_71d0`): per-thread 16-index block
//!   cache eliminating per-draw `lock xadd` contention across render workers,
//!   automatically falling back to the title allocator near the 65535 cap.
//! - `coronas` (`0x25f_6168`, `0x25f_621d`, `0x50e_8726`, `0x35c_bd10`):
//!   per-thread 16-corona batching + write-intent prefetch eliminating per-light
//!   CAS bouncing on the global corona counter.

use std::arch::x86_64::*;
use std::cell::{Cell, UnsafeCell};
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicUsize, Ordering};

use super::{base, blake3_matches, call_sites_group, expected_call};

// ---------------------------------------------------------------------------
// 1. Instance indices: per-thread 16-index block cache
// ---------------------------------------------------------------------------

mod instance_indices {
    use super::*;

    const NEXT_RVA: usize = 0x4e4_62a0;
    const NEXT_END: usize = 0x4e4_62c1;
    const NEXT_BLAKE3: &str = "cfa25e41a39b8c925b43f3afad56db763e2ddfcb13fbec9115d05ef731c82238";
    const NEXT_DISPLACED: &[u8] = &[
        0x66, 0xb8, 0x01, 0x00, 0x66, 0xf0, 0x0f, 0xc1, 0x05, 0xcb, 0x01, 0x5c, 0x03,
    ];
    const NEXT_RIP_REL: &[usize] = &[9];

    const RESET_RVA: usize = 0x30_71d0;
    const RESET_END: usize = 0x30_71ef;
    const RESET_BLAKE3: &str = "d783680ded7a14e5c20bf3cec21e1155469931435ec1cde7590a9bb11d61357f";
    const RESET_DISPLACED: &[u8] = &[0x31, 0xc0, 0x66, 0x89, 0x05, 0xa5, 0xf2, 0x0f, 0x08];
    const RESET_RIP_REL: &[usize] = &[5];

    const USED_RVA: usize = 0x840_6478;
    const LIMIT_RVA: usize = 0x840_643c;

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    static RESET: AtomicUsize = AtomicUsize::new(0);
    static EPOCH: AtomicU32 = AtomicU32::new(1);

    const BLOCK: u16 = 16;
    const SPARE: u32 = 64 * BLOCK as u32;
    const NONE: u32 = 0xffff;

    #[derive(Clone, Copy)]
    struct Held {
        epoch: u32,
        next: u16,
        end: u16,
    }

    thread_local! {
        static HELD: Cell<Held> = const { Cell::new(Held { epoch: 0, next: 0, end: 0 }) };
    }

    type Next = unsafe extern "win64" fn() -> u32;
    type Reset = unsafe extern "win64" fn();

    #[inline(always)]
    fn next_from(
        epoch_cell: &AtomicU32,
        used: &AtomicU16,
        limit_raw: u32,
        held_cell: &Cell<Held>,
    ) -> Option<u32> {
        let epoch = epoch_cell.load(Ordering::Acquire);
        let mut held = held_cell.get();
        if held.epoch != epoch || held.next == held.end {
            let limit = limit_raw.min(NONE);
            if u32::from(used.load(Ordering::Relaxed)) + SPARE < limit {
                let first = used.fetch_add(BLOCK, Ordering::SeqCst);
                held = Held {
                    epoch,
                    next: first,
                    end: first.wrapping_add(BLOCK),
                };
            }
        }
        if held.epoch == epoch && held.next != held.end {
            let index = held.next;
            held.next = held.next.wrapping_add(1);
            held_cell.set(held);
            return Some(u32::from(index));
        }
        None
    }

    unsafe extern "win64" fn next() -> u32 {
        unsafe {
            let b = base();
            let used = &*((b + USED_RVA) as *const AtomicU16);
            let limit = ((b + LIMIT_RVA) as *const u32).read_unaligned();
            if let Some(idx) = HELD.with(|cell| next_from(&EPOCH, used, limit, cell)) {
                return idx;
            }
            std::mem::transmute::<usize, Next>(NEXT.load(Ordering::Acquire))()
        }
    }

    unsafe extern "win64" fn reset() {
        unsafe { std::mem::transmute::<usize, Reset>(RESET.load(Ordering::Acquire))() };
        EPOCH.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) unsafe fn install(base: usize) -> bool {
        if !unsafe { blake3_matches(base, NEXT_RVA, NEXT_END, NEXT_BLAKE3) }
            || !unsafe { blake3_matches(base, RESET_RVA, RESET_END, RESET_BLAKE3) }
        {
            tracing::warn!(
                "pengvin_opt::instance_indices: keeping title allocator (instructions differ)"
            );
            return false;
        }
        // Check `next` displaced bytes up front so we don't detour `reset` only to fail on `next`.
        let next_live =
            unsafe { std::slice::from_raw_parts((base + NEXT_RVA) as *const u8, NEXT_DISPLACED.len()) };
        if next_live != NEXT_DISPLACED {
            tracing::warn!(
                "pengvin_opt::instance_indices: keeping title allocator (next prologue differs)"
            );
            return false;
        }
        if let Err(error) = unsafe {
            larp_loader::detour(
                base + RESET_RVA,
                RESET_DISPLACED,
                RESET_RIP_REL,
                reset as *const () as usize,
                &RESET,
            )
        } {
            tracing::warn!(%error, "pengvin_opt::instance_indices: reset detour failed");
            return false;
        }
        if let Err(error) = unsafe {
            larp_loader::detour(
                base + NEXT_RVA,
                NEXT_DISPLACED,
                NEXT_RIP_REL,
                next as *const () as usize,
                &NEXT,
            )
        } {
            tracing::warn!(%error, "pengvin_opt::instance_indices: next detour failed");
            return false;
        }
        true
    }

    #[cfg(test)]
    pub(super) fn run_unit_test() {
        let epoch = AtomicU32::new(1);
        let used = AtomicU16::new(0);
        let cell = Cell::new(Held { epoch: 0, next: 0, end: 0 });
        // First 16 indices served from one atomic block claim.
        for expected in 0u32..16 {
            assert_eq!(next_from(&epoch, &used, 4096, &cell), Some(expected));
        }
        assert_eq!(used.load(Ordering::Relaxed), 16);
        // 17th claims next block of 16.
        assert_eq!(next_from(&epoch, &used, 4096, &cell), Some(16));
        assert_eq!(used.load(Ordering::Relaxed), 32);
        // Epoch bump resets cached block on frame boundary.
        used.store(0, Ordering::Relaxed);
        epoch.fetch_add(1, Ordering::AcqRel);
        assert_eq!(next_from(&epoch, &used, 4096, &cell), Some(0));
        assert_eq!(used.load(Ordering::Relaxed), 16);
        // Near limit (used + SPARE >= limit), once local block empties it falls back to None.
        used.store(4000, Ordering::Relaxed);
        epoch.fetch_add(1, Ordering::AcqRel);
        assert_eq!(next_from(&epoch, &used, 4096, &cell), None);
    }
}

// ---------------------------------------------------------------------------
// 2. Coronas: per-thread 16-corona batching + write-intent prefetch
// ---------------------------------------------------------------------------

mod coronas {
    use super::*;

    const ADD: usize = 0x50e_9100;
    const ADD_END: usize = 0x50e_932a;
    const ADD_BLAKE3: &str = "763ef15ac6f1672bfdf874caf85ccfa2388d5829f2ab8e3bb5f092f7e790d530";

    const CALLER_START: usize = 0x25f_60c0;
    const CALLER_END: usize = 0x25f_6236;
    const CALLER_BLAKE3: &str = "fd4059d29ab98503c7a1fbe4301113bc2b62b68cb5c7abf3ea2b4658e9120a30";

    const OPEN: usize = 0x4e3_ad10;
    const CLOSE: usize = 0x4e3_af50;
    const ROOM: usize = 0x9f3_61f0;
    const COUNT: usize = 0x9f3_61f4;
    const ITEMS: usize = 0x9f3_6200;
    const STRIDE: usize = 0x50;
    const BATCH: usize = 16;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Corona {
        place: [f32; 3],
        tint: u32,
        facing: [f32; 4],
        glow: f32,
        color: u32,
        size: f32,
        haze: f32,
        pull: f32,
        group: u32,
        marks: u32,
        owner: [u32; 2],
    }

    const _: () = assert!(std::mem::size_of::<Corona>() == 0x44);

    type Add = unsafe extern "win64" fn(
        *const f32,
        f32,
        u32,
        f32,
        f32,
        *const f32,
        f32,
        f32,
        f32,
        u16,
        f32,
        u32,
        u32,
        u64,
    );
    type Act = unsafe extern "win64" fn(usize);

    thread_local! {
        static HELD: UnsafeCell<[MaybeUninit<Corona>; BATCH]> =
            const { UnsafeCell::new([MaybeUninit::uninit(); BATCH]) };
        static COUNTED: Cell<usize> = const { Cell::new(0) };
        static ACTIVE: Cell<bool> = const { Cell::new(false) };
    }

    #[inline(always)]
    unsafe fn global<T: Copy>(rva: usize) -> T {
        unsafe { ((base() + rva) as *const T).read_unaligned() }
    }

    #[inline(always)]
    unsafe fn title<F: Copy>(rva: usize) -> F {
        const { assert!(std::mem::size_of::<F>() == std::mem::size_of::<usize>()) };
        unsafe { std::mem::transmute_copy(&(base() + rva)) }
    }

    unsafe fn hold(corona: Corona) {
        let count = COUNTED.get();
        HELD.with(|held| unsafe { (*held.get())[count % BATCH].write(corona) });
        COUNTED.set(count + 1);
        if count + 1 == BATCH {
            unsafe { publish() };
        }
    }

    #[target_feature(enable = "avx,fma")]
    unsafe fn normalize_facing(facing: *const f32, spread: f32, half_const: f32) -> [f32; 4] {
        unsafe {
            let aim = _mm_loadu_ps(facing);
            let squares = _mm_blend_ps::<8>(_mm_mul_ps(aim, aim), _mm_setzero_ps());
            let length = _mm_hadd_ps(squares, squares);
            let length = _mm_hadd_ps(length, length);
            let rough = _mm_rsqrt_ps(length);
            let half = _mm_set1_ps(half_const);
            let error = _mm_mul_ps(_mm_mul_ps(rough, rough), length);
            let error = _mm_fmsub_ps(half, error, half);
            let scale = _mm_fmadd_ps(error, rough, rough);
            let mut unit = [0.0; 4];
            _mm_storeu_ps(unit.as_mut_ptr(), _mm_mul_ps(scale, aim));
            unit[3] = spread;
            unit
        }
    }

    #[target_feature(enable = "avx,fma")]
    unsafe fn corona(
        place: *const f32,
        glow: f32,
        color: u32,
        size: f32,
        haze: f32,
        facing: *const f32,
        spread: f32,
        inner: f32,
        outer: f32,
        kind: u16,
        pull: f32,
        group: u32,
        marks: u32,
        owner: u64,
    ) -> Corona {
        unsafe {
            let (most, least) = (global::<f32>(0x615_9ca8), global::<f32>(0x615_9ef4));
            let outside = inner < 0.0 || outer < 0.0 || most < inner || most < outer;
            let (mut glow, mut inner, mut outer) = (glow, inner, outer);
            if outside || !(glow > least) {
                glow = if glow > least { glow } else { least };
                let within = |angle: f32| match angle {
                    angle if angle < 0.0 => 0.0,
                    angle if most < angle => most,
                    angle => angle,
                };
                (inner, outer) = (within(inner), within(outer));
            }
            let unit = normalize_facing(facing, spread, global(0x5fc_6f08));
            let whole = |angle: f32| _mm_cvttss_si32(_mm_set_ss(angle)) as u32;
            Corona {
                place: place.cast::<[f32; 3]>().read_unaligned(),
                tint: whole(inner) << 24 | (whole(outer) & 0xff) << 16 | u32::from(kind),
                facing: unit,
                glow,
                color,
                size,
                haze,
                pull,
                group,
                marks,
                owner: [owner as u32, (owner >> 32) as u32],
            }
        }
    }

    unsafe extern "win64" fn add(
        place: *const f32,
        glow: f32,
        color: u32,
        size: f32,
        haze: f32,
        facing: *const f32,
        spread: f32,
        inner: f32,
        outer: f32,
        kind: u16,
        pull: f32,
        group: u32,
        marks: u32,
        owner: u64,
    ) {
        unsafe {
            if !ACTIVE.get() {
                return title::<Add>(ADD)(
                    place, glow, color, size, haze, facing, spread, inner, outer, kind, pull,
                    group, marks, owner,
                );
            }
            if glow == 0.0 || size <= 0.0 {
                return;
            }
            let corona = corona(
                place, glow, color, size, haze, facing, spread, inner, outer, kind, pull, group,
                marks, owner,
            );
            hold(corona);
        }
    }

    unsafe fn publish() {
        let held_count = COUNTED.replace(0);
        if held_count == 0 {
            return;
        }
        HELD.with(|list| unsafe {
            let held =
                std::slice::from_raw_parts((*list.get()).as_ptr().cast::<Corona>(), held_count);
            let b = base();
            let count = &*((b + COUNT) as *const AtomicU32);
            let room = (*((b + ROOM) as *const AtomicU32)).load(Ordering::Relaxed);
            let mut first = count.load(Ordering::Relaxed);
            let taken = loop {
                let taken = room.saturating_sub(first).min(held.len() as u32);
                if taken == 0 {
                    return;
                }
                match count.compare_exchange_weak(
                    first,
                    first + taken,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break taken,
                    Err(now) => first = now,
                }
            };
            let to = (b + ITEMS) as *mut u8;
            let next = to.addr() + (first + taken) as usize * STRIDE;
            let remaining = room.saturating_sub(first + taken) as usize;
            for line in (0..BATCH.min(remaining) * STRIDE).step_by(64) {
                _mm_prefetch::<_MM_HINT_ET0>((next + line) as *const i8);
            }
            for (at, corona) in held[..taken as usize].iter().enumerate() {
                to.add((first as usize + at) * STRIDE)
                    .cast::<Corona>()
                    .write_unaligned(*corona);
            }
        });
    }

    unsafe extern "win64" fn open(slot: usize) {
        unsafe {
            COUNTED.set(0);
            ACTIVE.set(true);
            title::<Act>(OPEN)(slot);
        }
    }

    unsafe extern "win64" fn close(slot: usize) {
        unsafe {
            if ACTIVE.replace(false) {
                publish();
            }
            title::<Act>(CLOSE)(slot);
        }
    }

    pub(super) unsafe fn install(base: usize) -> bool {
        if !is_x86_feature_detected!("avx") || !is_x86_feature_detected!("fma") {
            tracing::info!("pengvin_opt::coronas: skipped (CPU lacks AVX+FMA)");
            return false;
        }
        if !unsafe { blake3_matches(base, ADD, ADD_END, ADD_BLAKE3) }
            || !unsafe { blake3_matches(base, CALLER_START, CALLER_END, CALLER_BLAKE3) }
        {
            tracing::warn!("pengvin_opt::coronas: keeping title coronas (instructions differ)");
            return false;
        }
        let calls = [
            (
                base + 0x25f_6168,
                expected_call(0x25f_6168, OPEN),
                open as *const () as usize,
            ),
            (
                base + 0x25f_621d,
                expected_call(0x25f_621d, CLOSE),
                close as *const () as usize,
            ),
            (
                base + 0x50e_8726,
                expected_call(0x50e_8726, ADD),
                add as *const () as usize,
            ),
            (
                base + 0x35c_bd10,
                expected_call(0x35c_bd10, ADD),
                add as *const () as usize,
            ),
        ];
        match unsafe { call_sites_group("coronas", &calls) } {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "pengvin_opt::coronas: keeping title coronas");
                false
            }
        }
    }

    #[cfg(test)]
    pub(super) fn run_unit_test() {
        if !is_x86_feature_detected!("avx") || !is_x86_feature_detected!("fma") {
            return;
        }
        let v = [3.0f32, 4.0, 0.0, 99.0];
        let unit = unsafe { normalize_facing(v.as_ptr(), 0.75, -0.5) };
        assert!((unit[0] - 0.6).abs() < 1e-4, "unit[0]={}", unit[0]);
        assert!((unit[1] - 0.8).abs() < 1e-4, "unit[1]={}", unit[1]);
        assert!(unit[2].abs() < 1e-5, "unit[2]={}", unit[2]);
        assert_eq!(unit[3], 0.75);
    }
}

pub(super) unsafe fn install(base: usize) {
    let mut active = Vec::new();
    // SAFETY: verified retail image, idle before title start.
    if unsafe { instance_indices::install(base) } {
        active.push("instance_indices");
    }
    // SAFETY: verified retail image, idle before title start.
    if unsafe { coronas::install(base) } {
        active.push("coronas");
    }
    if !active.is_empty() {
        tracing::info!(
            hooks = active.join("+"),
            "pengvin_opt::contention: thread-local atomic-contention reducers active"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_indices_block_cache_and_epoch_reset() {
        instance_indices::run_unit_test();
    }

    #[test]
    fn corona_facing_normalization_matches_unit_vector() {
        coronas::run_unit_test();
    }
}
