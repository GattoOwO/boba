//! Port of PengVIn `0.3.3` (`868b0c82`, GPL-3.0-or-later)
//! `apps/pengvin/src/title/native_jobs/sweeps/spheres.rs` (standalone
//! single-thread AVX2+FMA+POPCNT 8-wide spatial sphere query with 4-block
//! SIMD packing and 12-ahead prefetching — zero `fan.rs` / Linux deps).

use std::arch::x86_64::*;
use std::cell::RefCell;

use super::{base, blake3_matches, call_sites_group, expected_call};

const JOB: usize = 0x109_9dd0;
const TAKE: usize = 0x23d_4fe0;
const WORLD: usize = 0xa02_4230;
const LOCAL: u32 = 0x3f_ffff;
const STEP: usize = 512;
const AHEAD: usize = 12;

const PACKED: [[u8; 16]; 16] = {
    let mut packed = [[0; 16]; 16];
    let mut found = 0;
    while found < 16 {
        let (mut from, mut to) = (0, 0);
        while from < 16 {
            if found >> (from / 4) & 1 != 0 {
                packed[found][to] = from as u8;
                to += 1;
            }
            from += 1;
        }
        found += 1;
    }
    packed
};

struct Step {
    blocks: [u32; STEP],
    inside: [u8; STEP],
    count: usize,
}

type Query = unsafe extern "win64" fn(usize, *const Area, u32, *const Visit, u8);
type Bounds = unsafe extern "win64" fn(usize, *mut Area, u32);
type Allocate = unsafe extern "win64" fn(usize, usize) -> usize;
type Free = unsafe extern "win64" fn(usize);

#[inline(always)]
unsafe fn read<T: Copy>(at: usize) -> T {
    // SAFETY: caller guarantees mapped retail address.
    unsafe { (at as *const T).read() }
}

#[inline(always)]
unsafe fn write<T>(at: usize, val: T) {
    // SAFETY: caller guarantees mapped writable retail address.
    unsafe { (at as *mut T).write(val) }
}

#[inline(always)]
fn fetch(at: usize) {
    // SAFETY: hardware prefetch never faults.
    unsafe { _mm_prefetch::<_MM_HINT_T0>(at as *const i8) };
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct Area {
    low: [f32; 4],
    high: [f32; 4],
}

impl Area {
    #[inline(always)]
    fn meets(&self, other: &Self) -> bool {
        (0..3).all(|i| self.low[i] <= other.high[i] && other.low[i] <= self.high[i])
    }
}

#[repr(C)]
struct Taken {
    index: usize,
    list: usize,
    query: usize,
}

#[repr(C)]
struct Visit {
    taken: *const Taken,
    visit: usize,
}

struct List {
    at: usize,
}

impl List {
    unsafe fn append(&self, items: &[u32]) {
        if items.is_empty() {
            return;
        }
        // SAFETY: verified retail dynamic array layout (`+0` room, `+4` count, `+8` ptr)
        // and retail alloc/free helpers (`+0x4d9_c140`, `+0x4d9_c130`).
        unsafe {
            let b = base();
            let count = read::<u32>(self.at + 4);
            let wanted = count + items.len() as u32;
            let mut room = read::<u32>(self.at);
            if room < wanted {
                while room < wanted {
                    room += (room / 2).max(1);
                }
                let old = read::<usize>(self.at + 8);
                let new = std::mem::transmute::<usize, Allocate>(b + 0x4d9_c140)(
                    4,
                    room as usize * size_of::<u32>(),
                );
                if new != old {
                    if old != 0 && new != 0 {
                        std::ptr::copy_nonoverlapping(
                            old as *const u32,
                            new as *mut u32,
                            count as usize,
                        );
                    }
                    if old != 0 {
                        std::mem::transmute::<usize, Free>(b + 0x4d9_c130)(old);
                    }
                }
                write(self.at + 8, new);
                write(self.at, room);
            }
            let to = read::<usize>(self.at + 8);
            if to != 0 {
                std::ptr::copy_nonoverlapping(
                    items.as_ptr(),
                    (to as *mut u32).add(count as usize),
                    items.len(),
                );
            }
            write(self.at + 4, wanted);
        }
    }
}

struct Search {
    index: usize,
    area: Area,
    center: [f32; 3],
    count: i32,
    x: *const f32,
    y: *const f32,
    z: *const f32,
    reach: *const f32,
    kinds: *const u16,
    layers: u16,
    owned: u16,
    space: u32,
    bounds: Option<Bounds>,
    items: Option<(usize, u32)>,
}

impl Search {
    unsafe fn new(
        index: usize,
        area: *const Area,
        layers: u16,
        taken: *const Taken,
        exact: bool,
    ) -> Self {
        // SAFETY: verified retail spatial index structure offsets.
        unsafe {
            let b = base();
            let area = *area;
            let center = std::array::from_fn(|i| (area.high[i] + area.low[i]) * 0.5);
            let packed = read::<u8>(index + 0x24) == 1;
            let bounds = if !exact {
                Some(std::mem::transmute::<usize, Bounds>(b + 0x525_57a0))
            } else if packed {
                Some(std::mem::transmute::<usize, Bounds>(b + 0x525_58b0))
            } else {
                None
            };
            let world = b + WORLD;
            let checked =
                read::<u32>((*taken).query + 0x54) == 1 && read::<usize>(index + 8) == world;
            Self {
                index,
                area,
                center,
                count: read(index + 0x4c),
                x: read(index + 0x50),
                y: read(index + 0x60),
                z: read(index + 0x70),
                reach: read(index + 0x80),
                kinds: read(index + 0x18),
                layers,
                owned: read(index + 0x110),
                space: (read::<u32>(read::<usize>(index + 8) + 0xc) & 0x3f) << 22,
                bounds,
                items: (checked && read::<u8>(b + 0x9df_79a8) == 1)
                    .then(|| (read(world + 0x38), read(world + 0x40))),
            }
        }
    }

    #[inline(always)]
    fn wanted(&self, kind: u16) -> bool {
        let layer = (1u32 << (kind >> 9 & 31)) as u16;
        let open = if kind & 0x80 != 0 {
            kind & 0x100 != 0
        } else {
            kind & 0x7c != 4
        };
        kind & 0x180 != 0x80
            && kind & 0x180 != 0x180
            && layer & self.layers != 0
            && layer & self.owned != 0
            && open
    }

    #[inline(always)]
    unsafe fn meets(&self, local: u32) -> bool {
        self.bounds.is_none_or(|bounds| {
            let mut area = Area::default();
            // SAFETY: verified retail bounds helper.
            unsafe { bounds(self.index, &mut area, local | self.space) };
            area.meets(&self.area)
        })
    }

    #[inline(always)]
    unsafe fn take(&self, local: u32) -> u32 {
        if let Some((items, stride)) = self.items {
            fetch(items + local.wrapping_mul(stride) as usize + 0x25);
        }
        local | self.space
    }

    unsafe fn shown(&self, found: &mut Vec<u32>) {
        if self.items.is_some() {
            type Hidden = unsafe extern "win64" fn(u32) -> u8;
            let hidden = unsafe { std::mem::transmute::<usize, Hidden>(base() + 0x55a_b020) };
            found.retain(|&id| unsafe { hidden(id) } == 0);
        }
    }

    #[target_feature(enable = "avx2,fma,popcnt")]
    unsafe fn near(&self, blocks: std::ops::Range<u32>, step: &mut Step) {
        let center = _mm256_set1_ps(self.center[0]);
        let inside = |block: u32| unsafe {
            let at = block as usize * 8;
            let away = _mm256_sub_ps(center, _mm256_loadu_ps(self.x.add(at)));
            let reach = _mm256_loadu_ps(self.reach.add(at));
            let near = _mm256_cmp_ps::<_CMP_LE_OS>(_mm256_mul_ps(away, away), reach);
            _mm256_castps_si256(near)
        };
        let mut kept = 0;
        let mut from = blocks.start;
        let mut four = _mm_add_epi32(_mm_set1_epi32(from as i32), _mm_setr_epi32(0, 1, 2, 3));
        // SAFETY: `avx2,fma,popcnt` verified at install time; `blocks` lies within `STEP`.
        unsafe {
            while blocks.end - from >= 4 {
                let low = _mm256_packs_epi32(inside(from), inside(from + 1));
                let high = _mm256_packs_epi32(inside(from + 2), inside(from + 3));
                let all = _mm256_packs_epi16(low, high);
                let all = _mm_or_si128(
                    _mm256_castsi256_si128(all),
                    _mm256_extracti128_si256::<1>(all),
                );
                let none = _mm_castsi128_ps(_mm_cmpeq_epi32(_mm_setzero_si128(), all));
                let found = 15 ^ _mm_movemask_ps(none) as usize;
                let order = _mm_loadu_si128(PACKED[found].as_ptr().cast());
                let to = step.blocks.as_mut_ptr().add(kept).cast();
                _mm_storeu_si128(to, _mm_shuffle_epi8(four, order));
                kept += found.count_ones() as usize;
                four = _mm_add_epi32(four, _mm_set1_epi32(4));
                from += 4;
            }
            for block in from..blocks.end {
                *step.blocks.get_unchecked_mut(kept) = block;
                kept += usize::from(_mm256_testz_si256(inside(block), inside(block)) == 0);
            }
        }
        step.count = kept;
    }

    #[target_feature(enable = "avx2,fma")]
    unsafe fn sift(&self, step: &mut Step, axis: usize) -> usize {
        let [x, y, z] = self.center.map(|value| _mm256_set1_ps(value));
        let mut kept = 0;
        for at in 0..step.count {
            // SAFETY: `at < step.count <= STEP` and `block < count.div_ceil(8)`.
            unsafe {
                let ahead = *step.blocks.get_unchecked((at + AHEAD).min(step.count - 1));
                let lane = |values: *const f32, block: u32| values.wrapping_add(block as usize * 8);
                let block = *step.blocks.get_unchecked(at);
                let load = |values| _mm256_loadu_ps(lane(values, block));
                let dx = _mm256_sub_ps(load(self.x), x);
                let mut distance = _mm256_mul_ps(dx, dx);
                fetch(lane([self.y, self.z][axis - 1], ahead) as usize);
                let dy = _mm256_sub_ps(load(self.y), y);
                distance = _mm256_fmadd_ps(dy, dy, distance);
                if axis > 1 {
                    let dz = _mm256_sub_ps(load(self.z), z);
                    distance = _mm256_fmadd_ps(dz, dz, distance);
                }
                let near = _mm256_cmp_ps::<_CMP_LE_OS>(distance, load(self.reach));
                let inside = _mm256_movemask_ps(near) as u8;
                *step.blocks.get_unchecked_mut(kept) = block;
                *step.inside.get_unchecked_mut(kept) = inside;
                kept += usize::from(inside != 0);
            }
        }
        kept
    }

    #[target_feature(enable = "avx2,fma,popcnt")]
    unsafe fn walk(&self, first: u32, end: u32, found: &mut Vec<u32>) {
        found.clear();
        let mut step = Step {
            blocks: [0; STEP],
            inside: [0; STEP],
            count: 0,
        };
        for from in (first..end).step_by(STEP) {
            // SAFETY: `avx2,fma,popcnt` enabled on `walk`.
            unsafe { self.near(from..end.min(from + STEP as u32), &mut step) };
            for axis in 1..3 {
                step.count = unsafe { self.sift(&mut step, axis) };
            }
            for at in 0..step.count {
                let block = step.blocks[at];
                let mut inside = u32::from(step.inside[at]);
                while inside != 0 {
                    let local = block << 3 | inside.trailing_zeros();
                    inside &= inside - 1;
                    if local < self.count as u32
                        && self.wanted(unsafe { self.kinds.add(local as usize).read() })
                        && unsafe { self.meets(local) }
                    {
                        found.push(unsafe { self.take(local) });
                    }
                }
            }
        }
        unsafe { self.shown(found) };
    }
}

thread_local! {
    static FOUND: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "win64" fn query(
    index: usize,
    area: *const Area,
    layers: u32,
    visit: *const Visit,
    exact: u8,
) {
    // SAFETY: verified retail call site (`+0x23d_4eeb`) and spatial index layout.
    unsafe {
        let count = read::<i32>(index + 0x4c);
        let on = (*visit).visit == base() + TAKE
            && (*(*visit).taken).index == index
            && (1..LOCAL as i32).contains(&count);
        if !on {
            std::mem::transmute::<usize, Query>(base() + JOB)(index, area, layers, visit, exact);
            return;
        }
        let layers = layers as u16 & read::<u16>(index + 0x108);
        if layers == 0 {
            return;
        }
        let taken = &*(*visit).taken;
        let search = Search::new(index, area, layers, taken, exact != 0);
        let list = List { at: taken.list };
        let blocks = (count as u32).div_ceil(8);
        FOUND.with_borrow_mut(|found| {
            search.walk(0, blocks, found);
            list.append(found);
        });
    }
}

/// # Safety
/// `base..base + size` must be the mapped verified retail image with no title threads running.
pub(super) unsafe fn install(image_base: usize, image_size: usize) {
    if !is_x86_feature_detected!("avx2")
        || !is_x86_feature_detected!("fma")
        || !is_x86_feature_detected!("popcnt")
        || 0x525_5a30 > image_size
    {
        return;
    }
    // SAFETY: bounds verified above.
    let same = unsafe {
        blake3_matches(
            image_base,
            0x109_9dd0,
            0x109_a1b5,
            "eee17b14cdd9a067a3fd5a14d0f6500e9efe1f076d2a8deb60d55375124a82dd",
        ) && blake3_matches(
            image_base,
            0x23d_4e60,
            0x23d_4fd1,
            "3bb45881b24ab609d16856646a171f99d605abbd218ce9ec46e307b6e30ad4c8",
        ) && blake3_matches(
            image_base,
            0x23d_4fe0,
            0x23d_5137,
            "f57fd12bf6cb1c2d76627ee0112729711e5a2231c7703d26b7c9bf6454df59e2",
        ) && blake3_matches(
            image_base,
            0x525_57a0,
            0x525_5a30,
            "9d717e49ad1820005b581b73948926275342ca429d990d5e4e8d84d1601af2ae",
        )
    };
    if !same {
        tracing::warn!("pengvin_opt::sweeps_spheres: bytes differ, keeping original");
        return;
    }
    let calls = [(
        image_base + 0x23d_4eeb,
        expected_call(0x23d_4eeb, JOB),
        query as *const () as usize,
    )];
    // SAFETY: verified call site and 4 callee BLAKE3 digests before title start.
    match unsafe { call_sites_group("sweeps_spheres", &calls) } {
        Ok(()) => tracing::info!("pengvin_opt::sweeps_spheres: AVX2+FMA+POPCNT 8-wide sphere queries active"),
        Err(err) => tracing::warn!(%err, "pengvin_opt::sweeps_spheres: hook failed"),
    }
}
