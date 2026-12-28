//! Port of PengVIn `0.3.3` (`868b0c82`, GPL-3.0-or-later)
//! `apps/pengvin/src/title/native_jobs/simulation` (core + `transforms` +
//! `updates` + `lists`).
//!
//! Runs 100% on the title's own worker threads (zero external worker pool,
//! zero Linux dependencies) and accelerates six hot simulation CPU paths:
//! 1. **Transform cache (`transforms`)**: 128-slot per-thread cache with
//!    AVX+FMA translation-only recompute and adaptive thrash bypass across
//!    12 hot skeleton/hierarchy transform call sites (`+0x4DA_5AE0`).
//! 2. **Dynamic object-update batching (`updates`)**: RDTSC-guided adaptive
//!    batch claiming (`width = 1..8`) + actor prefetching on `+0x267_7814`
//!    and `+0x267_7864`.
//! 3. **Simulation node-link prefetch (`visit`)**: prefetches child links in
//!    the two simulation node pools before calling `+0x4DA_26C0` at `+0x111_03D`.
//! 4. **Dynamic simulation work-stealing (`ranges`)**: replaces static coarse
//!    partitioning at `+0x21C_3A9A` with adaptive RDTSC-paced work-stealing
//!    over `+0x4D9_C460`.
//! 5. **Streaming request batch prefetch (`lists::requests`)**: prefetches
//!    loading bitmap words, slot structs, and object headers ahead of
//!    `+0x258_B150` at `+0x9D_943F`.
//! 6. **O(n) 4-bucket rank sort (`lists::by_rank`)**: replaces the `qsort`
//!    tail-call at `+0x55A_B34D` with a stable counting sort over the 2-bit
//!    rank key using thread-local scratch buffers (zero per-call heap alloc).

use std::arch::x86_64::{
    __m128, _MM_HINT_T0, _mm_add_ps, _mm_fmadd_ps, _mm_fnmadd_ps, _mm_fnmsub_ps, _mm_loadu_ps,
    _mm_mul_ps, _mm_permute_ps, _mm_prefetch, _mm_set1_ps, _mm_setzero_ps, _mm_unpackhi_ps,
    _mm_unpacklo_ps, _rdtsc,
};
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use super::{blake3_matches, call_sites_group, expected_call};

#[repr(C)]
struct Dispatch {
    jobs: i32,
    group: *mut u8,
}

#[repr(C)]
struct Ranges {
    next: AtomicU32,
    pieces: u32,
}

const _: () = assert!(size_of::<Ranges>() == 8);

type Register = unsafe extern "win64" fn(*const [usize; 4], u32, usize) -> usize;
type Launch = unsafe extern "win64" fn(*const Dispatch) -> u8;
type Process = unsafe extern "win64" fn(u32, u32);
type Visit = unsafe extern "win64" fn(usize, *const u8);

struct Simulation {
    base: usize,
    register: Register,
    launch: Launch,
    process: Process,
    visit: Visit,
}

static TITLE: OnceLock<Simulation> = OnceLock::new();

// ---------------------------------------------------------------------------
// 1. Linked-node prefetch (`visit`, +0x111_03d -> +0x4da_26c0)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn visit(context: usize, node: *const u8) {
    let title = TITLE.get().expect("simulation initialized");
    // SAFETY: verified retail node layout (`+0x18`, `+0x1c` 31-bit pool index
    // + bit 31 pool selector) and verified `visit` callee.
    unsafe {
        for offset in [0x18, 0x1c] {
            let link = node.add(offset).cast::<u32>().read_unaligned();
            let index = link & 0x7fff_ffff;
            if index != 0 {
                let pool = if link >> 31 == 0 {
                    0x9fe_5f78
                } else {
                    0x9fe_64f0
                };
                let start = ((title.base + pool) as *const *const i8).read();
                _mm_prefetch::<_MM_HINT_T0>(start.wrapping_add(index as usize + 0x10));
            }
        }
        (title.visit)(context, node);
    }
}

// ---------------------------------------------------------------------------
// 2. Dynamic work-stealing simulation ranges (+0x21c_3a9a -> +0x1c8_6590)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn register(descriptor: *const [usize; 4], id: u32, parent: usize) -> usize {
    let title = TITLE.get().expect("simulation initialized");
    // SAFETY: verified retail descriptor layout (`[usize; 4]`) and `register`.
    unsafe {
        if id == 0x2ec6_dc84 && (*descriptor)[1] == title.base + 0x21c_3b20 {
            let mut local = descriptor.read();
            local[1] = launch as *const () as usize;
            (title.register)(&local, id, parent)
        } else {
            (title.register)(descriptor, id, parent)
        }
    }
}

unsafe extern "win64" fn launch(dispatch: *const Dispatch) -> u8 {
    let title = TITLE.get().expect("simulation initialized");
    // SAFETY: verified retail `Dispatch` / job-group layout and `launch`.
    unsafe {
        let jobs = (*dispatch).jobs;
        let group = (*dispatch).group;
        let capture = group.add(group.align_offset(16));
        let invoke = group.add(0x30).cast::<usize>();
        let run = drain_ranges as *const () as usize;
        if !(8..=2040).contains(&jobs)
            || jobs % 8 != 0
            || capture.add(8).cast::<usize>().read() != title.base + 0x4200
            || (invoke.read() != title.base + 0x512_9810 && invoke.read() != run)
        {
            return (title.launch)(dispatch);
        }
        let objects = ((title.base + 0x898_2144) as *const i32).read().max(1) as u32;
        let workers = jobs as u32 / 8;
        let pieces = objects
            .div_ceil(32)
            .clamp(jobs as u32, jobs as u32 * 2)
            .min(objects);
        let populated = objects.div_ceil(128).min(8);
        let active = (workers * 2).max(populated).min(pieces);
        capture.cast::<Ranges>().write(Ranges {
            next: AtomicU32::new(active),
            pieces,
        });
        invoke.write(run);
        (title.launch)(&Dispatch {
            jobs: active as i32,
            group,
        })
    }
}

unsafe extern "win64" fn drain_ranges(ranges: *const Ranges, job: *const u8) {
    // SAFETY: `ranges` points to `Ranges` written by `launch`, `job+0x20` holds
    // the 0-based worker index, and `process` is the verified `+0x4d9_c460`.
    unsafe {
        let title = TITLE.get().expect("simulation initialized");
        let process = title.process;
        let ranges = &*ranges;
        let mut part = job.add(0x20).cast::<u32>().read();
        let mut end = part + 1;
        while part < ranges.pieces {
            let start = _rdtsc();
            let first = part;
            while part < end {
                process(part, ranges.pieces);
                part += 1;
            }
            if ranges.next.load(Ordering::Relaxed) >= ranges.pieces {
                break;
            }
            let elapsed = _rdtsc().wrapping_sub(start);
            let width = if elapsed < 12_000 * u64::from(end - first) {
                4
            } else {
                1
            };
            part = ranges.next.fetch_add(width, Ordering::Relaxed);
            end = (part + width).min(ranges.pieces);
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Per-thread AVX+FMA transform cache (12 call sites -> +0x4da_5ae0)
// ---------------------------------------------------------------------------

mod transforms {
    use super::*;

    const TRANSFORM: usize = 0x4da_5ae0;
    const SLOTS: usize = 128;
    const RETRY: u8 = 4;
    const BYPASS: u8 = 16;
    type Output = [u32; 12];
    type Transform = unsafe extern "win64" fn(*const u8, *mut Output, i32);

    pub(super) const CALL_SITES: [usize; 12] = [
        0x34773, 0x4da582a, 0x4e336e5, 0x4e33a84, 0x4e33ab3, 0x4e33ceb, 0x4e34c41, 0x4ec0bc4,
        0x5026492, 0x50e8983, 0x50e899b, 0x50e8ede,
    ];

    #[derive(Clone, Copy)]
    struct Cached {
        mode: u32,
        first: [u32; 15],
        second: [u32; 16],
        basis: Output,
        result: Output,
    }

    thread_local! {
        static CACHE: [Cell<Cached>; SLOTS] = const { [const { Cell::new(Cached {
            mode: u32::MAX, first: [0; 15], second: [0; 16], basis: [0; 12], result: [0; 12],
        }) }; SLOTS] };
        static MISSES: [Cell<u8>; SLOTS] = const { [const { Cell::new(0) }; SLOTS] };
    }

    #[target_feature(enable = "avx,fma")]
    pub(super) unsafe fn position(
        first: &[u32; 15],
        second: &[u32; 16],
        basis: &[u32; 12],
    ) -> [u32; 4] {
        // SAFETY: `avx` + `fma` verified by caller before installing hooks;
        // all slice offsets stay strictly within `[u32; 15]`, `[u32; 16]`, `[u32; 12]`.
        unsafe {
            let read = |data: &[u32], i: usize| _mm_loadu_ps(data.as_ptr().add(i).cast());
            let x = read(first, 0);
            let y = read(first, 4);
            let z = read(first, 8);
            let xz = _mm_unpacklo_ps(x, z);
            let y0 = _mm_unpacklo_ps(y, _mm_setzero_ps());
            let row0 = _mm_unpacklo_ps(xz, y0);
            let row1 = _mm_unpackhi_ps(xz, y0);
            let row2 =
                _mm_unpacklo_ps(_mm_unpackhi_ps(x, z), _mm_unpackhi_ps(y, _mm_setzero_ps()));
            let t = _mm_mul_ps(row0, _mm_set1_ps(f32::from_bits(first[12])));
            let t = _mm_fmadd_ps(_mm_set1_ps(f32::from_bits(first[13])), row1, t);
            let t = _mm_fnmsub_ps(_mm_set1_ps(f32::from_bits(first[14])), row2, t);
            let point = _mm_fmadd_ps(_mm_permute_ps::<0>(t), read(second, 0), read(second, 12));
            let point = _mm_fmadd_ps(read(second, 4), _mm_permute_ps::<0x55>(t), point);
            let point = _mm_fmadd_ps(read(second, 8), _mm_permute_ps::<0xaa>(t), point);
            let point = _mm_mul_ps(read(basis, 8), point);
            let rotation = read(basis, 0);
            let rot_yzx = _mm_permute_ps::<0xc9>(rotation);
            let rot_zxy = _mm_permute_ps::<0xd2>(rotation);
            let cross = |v| {
                _mm_fnmadd_ps(
                    rot_zxy,
                    _mm_permute_ps::<0xc9>(v),
                    _mm_mul_ps(rot_yzx, _mm_permute_ps::<0xd2>(v)),
                )
            };
            let axis = cross(point);
            let axis = _mm_add_ps(axis, axis);
            let origin = _mm_add_ps(point, read(basis, 4));
            let sum = _mm_fmadd_ps(_mm_permute_ps::<0xff>(rotation), axis, origin);
            std::mem::transmute::<__m128, [u32; 4]>(_mm_add_ps(sum, cross(axis)))
        }
    }

    #[inline(always)]
    fn mode() -> u32 {
        let mut value = 0u32;
        // SAFETY: `stmxcsr` stores the current thread's 32-bit MXCSR register.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &mut value, options(nostack, preserves_flags))
        };
        value
    }

    unsafe extern "win64" fn transform(context: *const u8, out: *mut Output, index: i32) {
        // SAFETY: verified retail transform context layout and `+0x4da_5ae0` callee.
        unsafe {
            let original = std::mem::transmute::<usize, Transform>(
                TITLE.get().expect("simulation initialized").base + TRANSFORM,
            );
            let slot = ((context.addr() >> 6) ^ index as usize) & (SLOTS - 1);
            let misses = MISSES.with(|state| state[slot].get());
            if misses > RETRY {
                MISSES.with(|state| state[slot].set(misses - 1));
                return original(context, out, index);
            }
            let base = context.cast::<*const u8>().read();
            let count = context.add(0x1d8).cast::<i32>().read();
            let offset = context.add(0x1d4).cast::<u32>().read();
            let links = base.offset(96 * count as isize + 48).cast::<i16>();
            let next = links.add(offset as usize).offset(index as isize).read() as i32;
            if next == -1 {
                return original(context, out, index);
            }
            let split = context.add(0x1d0).cast::<i32>().read();
            let matrix = |id: i32| {
                if id < split {
                    let pool = context.add(0x18).cast::<*const u8>().read();
                    pool.add(0x30)
                        .cast::<*const u8>()
                        .read()
                        .offset(id as isize * 64)
                } else {
                    context
                        .add(0x1a0)
                        .cast::<*const u8>()
                        .read()
                        .offset((id - split) as isize * 64)
                }
            };
            let first = matrix(index).cast::<[u32; 15]>();
            let second = matrix(next).cast::<[u32; 16]>();
            let parent = links.offset(next as isize).read() as isize;
            let basis = base
                .offset(48 * (count as isize + parent + 1))
                .cast::<Output>();
            CACHE.with(|cache| {
                let entry = &cache[slot];
                let old = &*entry.as_ptr();
                if old.first[..12] == (&*first)[..12]
                    && old.second[..12] == (&*second)[..12]
                    && old.basis[..4] == (&*basis)[..4]
                    && old.basis[8..] == (&*basis)[8..]
                    && old.mode & 0x1f80 == 0x1f80
                    && old.mode == mode()
                {
                    MISSES.with(|state| state[slot].set(0));
                    let mut result = old.result;
                    let moved = old.first[12..] != (&*first)[12..]
                        || old.second[12..] != (&*second)[12..]
                        || old.basis[4..8] != (&*basis)[4..8];
                    if moved {
                        let xyz = position(&*first, &*second, &*basis);
                        if xyz.iter().any(|&n| !f32::from_bits(n).is_finite()) {
                            return original(context, out, index);
                        }
                        result[4..8].copy_from_slice(&xyz);
                    }
                    out.write(result);
                    return;
                }
                MISSES.with(|state| {
                    state[slot].set(if misses + 1 >= RETRY {
                        RETRY + BYPASS
                    } else {
                        misses + 1
                    })
                });
                let inputs = (*first, *second, *basis);
                original(context, out, index);
                entry.set(Cached {
                    mode: mode(),
                    first: inputs.0,
                    second: inputs.1,
                    basis: inputs.2,
                    result: out.read(),
                });
            });
        }
    }

    pub(super) fn build_calls(base: usize) -> Vec<(usize, [u8; 5], usize)> {
        CALL_SITES
            .iter()
            .map(|&at| {
                (
                    base + at,
                    expected_call(at, TRANSFORM),
                    transform as *const () as usize,
                )
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// 4. Adaptive RDTSC object-update batching (+0x267_7814, +0x267_7864)
// ---------------------------------------------------------------------------

mod updates {
    use super::*;

    #[repr(C)]
    struct Entry {
        object: *mut u8,
        _reserved: u32,
        flags: u32,
        data: u64,
        _tail: u64,
    }

    #[derive(Default)]
    struct Batch {
        target: usize,
        calls: u32,
        changes: u32,
    }

    const _: () = assert!(size_of::<Entry>() == 32);
    const WIDTH: u32 = 8;
    type Update = unsafe extern "win64" fn(*mut u8, *mut u8, u32, u64);

    thread_local! {
        static KIND: [Cell<usize>; 32] = const { [const { Cell::new(0) }; 32] };
        static COST: [Cell<u64>; 64] = const { [const { Cell::new(2500) }; 64] };
    }

    #[inline(always)]
    fn claim(group: &Ranges, width: u32) -> (u32, u32) {
        let mut first = group.next.load(Ordering::Relaxed);
        loop {
            let left = group.pieces.saturating_sub(first);
            let n = width.min(left / 16);
            if n <= 1 {
                let first = group.next.fetch_add(1, Ordering::AcqRel);
                return (first, u32::from(first < group.pieces));
            }
            match group.next.compare_exchange_weak(
                first,
                first + n,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return (first, n),
                Err(actual) => first = actual,
            }
        }
    }

    impl Batch {
        #[inline(always)]
        unsafe fn run(&mut self, src: *const Entry, n: u32, frame: u32) {
            // SAFETY: caller verified `src..src+n` are valid entries in the
            // title's object-update table.
            unsafe {
                for i in 1..n as usize {
                    let entry = src.add(i);
                    if (*entry).flags & 1 != 0 {
                        _mm_prefetch::<_MM_HINT_T0>((*entry).object.wrapping_add(0x28).cast());
                    }
                }
                for i in 0..n as usize {
                    let entry = src.add(i);
                    if (*entry).flags & 1 == 0 {
                        continue;
                    }
                    let object = (*entry).object;
                    if object.is_null() {
                        continue;
                    }
                    let actor = object.add(0x28).cast::<*mut u8>().read();
                    let target = actor.cast::<*const usize>().read().add(2).read();
                    self.calls += 1;
                    self.changes += u32::from(self.target != target);
                    self.target = target;
                    let callback = std::mem::transmute::<usize, Update>(target);
                    callback(actor, object, frame, (*entry).data >> 8);
                }
            }
        }
    }

    pub(super) unsafe extern "win64" fn drain(group: *const Ranges) {
        let base = TITLE.get().expect("simulation initialized").base;
        // SAFETY: verified retail object-update table (`+0x77a_e168`) and frame
        // counter (`+0x77a_e494`) and `group` layout.
        unsafe {
            let group = &*group;
            let items = ((base + 0x77a_e168) as *const *const Entry).read();
            let frame = ((base + 0x77a_e494) as *const u32).read();
            let kind = (std::ptr::from_ref(group).addr() / size_of::<Ranges>()) & 31;
            let estimate = KIND.with(|classes| classes[kind].get());
            let old = COST.with(|cost| cost[estimate].get());
            let width = (24_000 / old.max(1)).clamp(1, WIDTH as u64) as u32;
            let (mut first, mut n) = claim(group, width);
            if n == 0 {
                return;
            }
            let began = _rdtsc();
            let mut total = 0;
            let mut batch = Batch::default();
            loop {
                batch.run(items.add(first as usize), n, frame);
                total += n;
                (first, n) = claim(group, width);
                if n == 0 {
                    break;
                }
            }
            let ticks = _rdtsc().wrapping_sub(began) / u64::from(total);
            let class = if batch.changes == 1 {
                32 + (((batch.target >> 4) ^ (batch.target >> 10)) & 31)
            } else {
                kind
            };
            KIND.with(|classes| classes[kind].set(class));
            COST.with(|cost| cost[class].set((cost[class].get() * 3 + ticks.min(100_000)) / 4));
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Streaming list prefetch & O(n) 4-bucket rank sort (`lists`)
// ---------------------------------------------------------------------------

mod lists {
    use super::*;

    pub(super) const REQUESTS: usize = 0x258_b150;
    pub(super) const LOADED: usize = 0x229_48f0;
    const SLOTS: usize = 0xa02_4230;
    const NO_ID: u32 = 0xfff_ffff;

    #[repr(C)]
    struct List {
        capacity: u32,
        count: u32,
        first: *const Request,
    }

    #[repr(C)]
    struct Request {
        id: u32,
        _rest: [u8; 22],
        kind: u16,
    }

    #[repr(C)]
    struct Slots {
        _handles: u64,
        first: u32,
        _kind: u32,
        count: u32,
        _reserved: [u32; 9],
        start: *const u8,
        stride: u32,
        _unused: [u32; 7],
        used: *const u8,
    }

    const _: () = {
        assert!(size_of::<List>() == 16);
        assert!(size_of::<Request>() == 28);
        assert!(std::mem::offset_of!(Request, kind) == 0x1a);
        assert!(std::mem::offset_of!(Slots, start) == 0x38);
        assert!(std::mem::offset_of!(Slots, used) == 0x60);
    };

    type Requests = unsafe extern "win64" fn(*const u8, usize, i32);

    thread_local! {
        static RANK_SCRATCH: RefCell<(Vec<u8>, Vec<*const u32>)> =
            const { RefCell::new((Vec::new(), Vec::new())) };
    }

    pub(super) unsafe extern "win64" fn requests(queue: *const u8, context: usize, bucket: i32) {
        let base = TITLE.get().expect("simulation initialized").base;
        // SAFETY: reads copies of title structures without forming Rust references
        // over concurrently written memory, issues non-faulting prefetches, and
        // delegates to verified `+0x258_b150`.
        unsafe {
            let group = queue.offset(bucket as isize * 160 + 0x20);
            let list = group
                .cast::<List>()
                .add(queue.add(0x14).cast::<u32>().read() as usize)
                .read();
            let count = list.count.min(256);
            if count > 1 {
                let loading = group.add(0x38).cast::<*const u32>().read();
                let slots = ((base + SLOTS) as *const Slots).read();
                let checked = queue.add(0x168e0).cast::<usize>().read() == base + LOADED;
                let slot = |request: *const Request| {
                    let index = ((*request).id & NO_ID).wrapping_sub(slots.first);
                    (checked && (*request).kind & 0x1e0 == 0xa0 && index < slots.count).then(|| {
                        (
                            index,
                            slots
                                .start
                                .wrapping_add(index as usize * slots.stride as usize),
                        )
                    })
                };
                for i in 0..count as usize {
                    let request = list.first.add(i);
                    let id = (*request).id & NO_ID;
                    if id != NO_ID {
                        _mm_prefetch::<_MM_HINT_T0>(
                            loading.wrapping_add(id as usize / 503 / 32).cast(),
                        );
                    }
                    if let Some((_, at)) = slot(request) {
                        _mm_prefetch::<_MM_HINT_T0>(at.cast());
                        _mm_prefetch::<_MM_HINT_T0>(at.wrapping_add(0x28).cast());
                    }
                }
                for i in 0..count as usize {
                    if let Some((index, at)) = slot(list.first.add(i))
                        && slots.used.add(index as usize / 8).read() >> (index % 8) & 1 != 0
                    {
                        let object = at.cast::<*const u8>().read();
                        _mm_prefetch::<_MM_HINT_T0>(object.wrapping_add(0xc4).cast());
                    }
                }
            }
            std::mem::transmute::<usize, Requests>(base + REQUESTS)(queue, context, bucket);
        }
    }

    // The title's comparator for this list is `(b[1] & 3) - (a[1] & 3)`, and its
    // `qsort` keeps equals in place (stable descending sort over 2-bit rank).
    pub(super) unsafe extern "win64" fn by_rank(list: *mut *const u32, count: usize) {
        if count < 2 {
            return;
        }
        // SAFETY: caller passes a valid array of `count` record pointers where
        // each record has at least 2 `u32` words.
        let list = unsafe { std::slice::from_raw_parts_mut(list, count) };
        RANK_SCRATCH.with_borrow_mut(|(ranks, before)| {
            ranks.clear();
            ranks.extend(list.iter().map(|&at| unsafe { at.add(1).read() } as u8 & 3));
            if ranks.is_sorted_by(|a, b| a >= b) {
                return;
            }
            let mut next = [0usize; 4];
            for &rank in ranks.iter() {
                for later in &mut next[..usize::from(rank)] {
                    *later += 1;
                }
            }
            before.clear();
            before.extend_from_slice(list);
            for (&at, &rank) in before.iter().zip(ranks.iter()) {
                let place = &mut next[usize::from(rank)];
                list[*place] = at;
                *place += 1;
            }
        });
    }
}

/// Installs PengVIn's six title-side simulation CPU optimizations on the
/// verified retail image before title threads start.
///
/// # Safety
/// `base..base + size` must be the mapped retail image with no title threads running.
pub(super) unsafe fn install(base: usize, size: usize) {
    if size < 0x55b_0000 {
        tracing::warn!(size, "pengvin_opt: simulation skipped: image too small");
        return;
    }

    // SAFETY: verified retail image offsets.
    let title = unsafe {
        Simulation {
            base,
            register: std::mem::transmute::<usize, Register>(base + 0x1c8_6590),
            launch: std::mem::transmute::<usize, Launch>(base + 0x21c_3b20),
            process: std::mem::transmute::<usize, Process>(base + 0x4d9_c460),
            visit: std::mem::transmute::<usize, Visit>(base + 0x4da_26c0),
        }
    };
    if TITLE.set(title).is_err() {
        return;
    }

    let same = |start: usize, end: usize, digest: &str| {
        // SAFETY: `end <= size` verified by callers within retail `.text`.
        unsafe { blake3_matches(base, start, end, digest) }
    };

    // The 28.6 KiB per-thread transform cache (3x MSVC TLS lookups + `stmxcsr`
    // per call) and RDTSC-paced `updates`/`ranges` hooks regressed moving city
    // CPU on Windows MSVC (`v1.1.0` playtest). Keep the zero-overhead wins
    // (`links`, `requests`, `ranks`) default ON and gate the heavy hooks opt-in
    // behind `LARP_PENGVIN_SIM_HEAVY=1`.
    let heavy_on = matches!(
        std::env::var("LARP_PENGVIN_SIM_HEAVY").ok().as_deref().map(str::trim),
        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true")
    );

    let mut transforms_ok = false;
    if heavy_on
        && is_x86_feature_detected!("avx")
        && is_x86_feature_detected!("fma")
        && same(
            0x4da5ae0,
            0x4da5fca,
            "f7ba9666bdb1cc244c5e841c2093ab9c3d16b1926ce26a8939f883fe44f7fb8a",
        )
    {
        let calls = transforms::build_calls(base);
        // SAFETY: idle mapped image, BLAKE3 verified above.
        match unsafe { call_sites_group("simulation_transforms", &calls) } {
            Ok(()) => transforms_ok = true,
            Err(err) => tracing::warn!(%err, "pengvin_opt: simulation transforms hook failed"),
        }
    }

    let mut updates_ok = false;
    if heavy_on
        && same(
            0x26777b0,
            0x267787f,
            "ad7c4956a9a80ae0f45fc678564609a2fac6d16d8d01f37b397b49ddd33616f1",
        )
        && same(
            0x4eea9a0,
            0x4eeaa6d,
            "45f47cb8dab55d69db4cbedb32a0707c35425df3fa9306bf026103bbe8940e01",
        )
    {
        let calls = [
            (
                base + 0x267_7814,
                [0xe8, 0x87, 0x31, 0x87, 0x02],
                updates::drain as *const () as usize,
            ),
            (
                base + 0x267_7864,
                [0xe8, 0x37, 0x31, 0x87, 0x02],
                updates::drain as *const () as usize,
            ),
        ];
        // SAFETY: idle mapped image, BLAKE3 verified above.
        match unsafe { call_sites_group("simulation_updates", &calls) } {
            Ok(()) => updates_ok = true,
            Err(err) => tracing::warn!(%err, "pengvin_opt: simulation updates hook failed"),
        }
    }

    let mut links_ok = false;
    if same(
        0x110ed0,
        0x111391,
        "fc2c8943d4a3751a6f90f0a35f9c371d1d7448d0210a005d3d3fa9db3791f121",
    ) {
        let calls = [(
            base + 0x111_03d,
            [0xe8, 0x7e, 0x16, 0xc9, 0x04],
            visit as *const () as usize,
        )];
        // SAFETY: idle mapped image, BLAKE3 verified above.
        match unsafe { call_sites_group("simulation_links", &calls) } {
            Ok(()) => links_ok = true,
            Err(err) => tracing::warn!(%err, "pengvin_opt: simulation links hook failed"),
        }
    }

    let mut ranges_ok = false;
    if heavy_on
        && same(
            0x21c3a50,
            0x21c3b5e,
            "7e0ec1b1e3977c09a816b1b0a519507b7491bc5bb42fc5c43d3de95bf418c71c",
        )
        && same(
            0x1f41c4c,
            0x1f41cb3,
            "a1b5aff0a50ad1c4aa471fb975f7ffd79bbc243264fee53fda642e890440111d",
        )
        && same(
            0x4200,
            0x4211,
            "b436e5d5802744fa92f9396712d70b448d62b66b87b8579789771dac142a17d7",
        )
        && same(
            0x4d9c460,
            0x4d9d6f2,
            "0c7c49233d6b6d45e281aeed60c73fa50a16d2dcf40da11765d05a7197844372",
        )
        && same(
            0x5129810,
            0x512982a,
            "a1d6be6ab139bf4cad1f494657ae30c683bc1c1bf9c438de3767d8e362203b43",
        )
    {
        let calls = [(
            base + 0x21c_3a9a,
            [0xe8, 0xf1, 0x2a, 0xac, 0xff],
            register as *const () as usize,
        )];
        // SAFETY: idle mapped image, BLAKE3 verified above.
        match unsafe { call_sites_group("simulation_ranges", &calls) } {
            Ok(()) => ranges_ok = true,
            Err(err) => tracing::warn!(%err, "pengvin_opt: simulation ranges hook failed"),
        }
    }

    let mut requests_ok = false;
    if same(
        0x9d93f0,
        0x9d949b,
        "9a704bf33f9fa7224faef039b5af72aaaeb26672db820d0f5d7fea499dde7ac8",
    ) && same(
        lists::REQUESTS,
        0x258b942,
        "ba9f421abd9ef25da7514e74a7b2cfd6e0b215e05986b3194a2c7586e15a3c4d",
    ) && same(
        lists::LOADED,
        0x2294969,
        "334ebb646f1911aba29d688afa7ce55a766ed9906de64ef421f5f21dfef39c9d",
    ) {
        let calls = [(
            base + 0x9d9_43f,
            [0xe8, 0x0c, 0x1d, 0xbb, 0x01],
            lists::requests as *const () as usize,
        )];
        // SAFETY: idle mapped image, BLAKE3 verified above.
        match unsafe { call_sites_group("simulation_requests", &calls) } {
            Ok(()) => requests_ok = true,
            Err(err) => tracing::warn!(%err, "pengvin_opt: simulation requests hook failed"),
        }
    }

    let mut ranks_ok = false;
    if same(
        0x55ab1d0,
        0x55ab1e5,
        "2fa0591b720f5b5e0b11f10b550630ccde027187fff971721095ce7413d62959",
    ) && same(
        0x55ab1f0,
        0x55ab354,
        "8d3656e7c29c1a4bdfd96877aa8492063d06f75eb3572d5082abe8270b90dfe4",
    ) {
        // SAFETY: idle mapped image, exact 7-byte indirect tail-jump verified.
        match unsafe {
            larp_loader::replace(
                base + 0x55a_b34d,
                &[0x48, 0xff, 0x25, 0x64, 0x95, 0x1e, 0x01],
                lists::by_rank as *const () as usize,
            )
        } {
            Ok(()) => ranks_ok = true,
            Err(err) => tracing::warn!(%err, "pengvin_opt: simulation ranks hook failed"),
        }
    }

    tracing::info!(
        transforms = transforms_ok,
        updates = updates_ok,
        links = links_ok,
        ranges = ranges_ok,
        requests = requests_ok,
        ranks = ranks_ok,
        "pengvin_opt: simulation installed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_rank_is_stable_descending_on_2bit_key() {
        // Each record is `[id, rank_word]`.
        let records: [[u32; 2]; 10] = [
            [10, 0x100], // rank 0
            [11, 0x102], // rank 2
            [12, 0x103], // rank 3
            [13, 0x101], // rank 1
            [14, 0x102], // rank 2 (second)
            [15, 0x103], // rank 3 (second)
            [16, 0x100], // rank 0 (second)
            [17, 0x101], // rank 1 (second)
            [18, 0x103], // rank 3 (third)
            [19, 0x102], // rank 2 (third)
        ];
        let mut ptrs: Vec<*const u32> = records.iter().map(|r| r.as_ptr()).collect();
        // SAFETY: valid array of 2-word records.
        unsafe { lists::by_rank(ptrs.as_mut_ptr(), ptrs.len()) };
        let ids: Vec<u32> = ptrs.iter().map(|&p| unsafe { p.read() }).collect();
        assert_eq!(ids, vec![12, 15, 18, 11, 14, 19, 13, 17, 10, 16]);
    }

    #[test]
    fn transform_position_identity_basis_applies_translation_and_scale() {
        if !is_x86_feature_detected!("avx") || !is_x86_feature_detected!("fma") {
            return;
        }
        // Identity rotation in `first` (`row0=(1,0,0), row1=(0,1,0), row2=(0,0,1)`)
        // and translation `(2, 3, -5)`. Note `fnmsub` flips z sign so t = (2, 3, 5).
        let mut first = [0u32; 15];
        first[0] = 1.0f32.to_bits();
        first[5] = 1.0f32.to_bits();
        first[10] = 1.0f32.to_bits();
        first[12] = 2.0f32.to_bits();
        first[13] = 3.0f32.to_bits();
        first[14] = (-5.0f32).to_bits();

        // Identity 3x4 `second` with translation `(10, 20, 30)`.
        let mut second = [0u32; 16];
        second[0] = 1.0f32.to_bits();
        second[5] = 1.0f32.to_bits();
        second[10] = 1.0f32.to_bits();
        second[12] = 10.0f32.to_bits();
        second[13] = 20.0f32.to_bits();
        second[14] = 30.0f32.to_bits();

        // Identity quaternion `(0, 0, 0, 1)`, origin `(100, 200, 300)`, scale `(2, 2, 2, 1)`.
        let mut basis = [0u32; 12];
        basis[3] = 1.0f32.to_bits();
        basis[4] = 100.0f32.to_bits();
        basis[5] = 200.0f32.to_bits();
        basis[6] = 300.0f32.to_bits();
        basis[8] = 2.0f32.to_bits();
        basis[9] = 2.0f32.to_bits();
        basis[10] = 2.0f32.to_bits();
        basis[11] = 1.0f32.to_bits();

        // SAFETY: `avx` + `fma` checked above.
        let out = unsafe { transforms::position(&first, &second, &basis) };
        let xyz: Vec<f32> = out[..3].iter().map(|&b| f32::from_bits(b)).collect();
        // `fnmsub(a, b, c) = -(a*b) - c` computes `-R^T * t = -(2, 3, -5) = (-2, -3, 5)`.
        // Adding `second` translation `(10, 20, 30)` gives `(8, 17, 35)`;
        // scaled by `2` + basis origin `(100, 200, 300)` gives `(116, 234, 370)`.
        assert!((xyz[0] - 116.0).abs() < 1e-4, "got {xyz:?}");
        assert!((xyz[1] - 234.0).abs() < 1e-4, "got {xyz:?}");
        assert!((xyz[2] - 370.0).abs() < 1e-4, "got {xyz:?}");
    }
}
