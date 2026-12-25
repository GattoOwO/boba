//! Ported from PengVIn `apps/pengvin/src/title/native_jobs.rs`
//! (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, commit `d3d6687c`, GPL-3.0-or-later).
//!
//! Core native job-graph, culling, and hash-lookup replacements for the retail
//! `1.0.2.1` executable:
//! - `index_lookup` (`0x4_7dc0`): native open-addressed hash lookup.
//! - `sphere_select` (`0x54c_03e0`): AVX2+FMA+POPCNT 8-wide sphere culling +
//!   256-entry SIMD stream compaction.
//! - `recycle_buckets` (`0x55a_e100`): AVX2 16-slot-at-a-time bucket scanner.
//! - `release_dependencies` (`0x4e5_3ad0`): AVX2 7-plane bitmatrix decrement.
//! - `add_dependencies` (`0x4e5_4025`, BLAKE3-verified `0x110` B) &
//!   `merge_pending` (`0x4e5_421e`, BLAKE3-verified `0x3aa` B): AVX2 7-plane
//!   bitmatrix increment and pending-mask OR.

use std::arch::x86_64::*;

use super::{blake3_matches, near_jump, patch_group};

const INDEX_LOOKUP_RVA: usize = 0x4_7dc0;
const INDEX_LOOKUP_ENTRY: &[u8] = &[0x56, 0x83, 0x79, 0x1c, 0x00];

const RELEASE_DEPS_RVA: usize = 0x4e5_3ad0;
const RELEASE_DEPS_ENTRY: &[u8] = &[
    0x48, 0x0f, 0xbf, 0xc2, 0x48, 0xc7, 0xc2, 0xe0, 0xfd, 0xff, 0xff,
];

const RECYCLE_BUCKETS_RVA: usize = 0x55a_e100;
const RECYCLE_BUCKETS_ENTRY: &[u8] = &[0x56, 0x48, 0x8b, 0x81, 0x10, 0x00, 0x0f, 0x00];

const SPHERE_SELECT_RVA: usize = 0x54c_03e0;
const SPHERE_SELECT_ENTRY: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xec, 0x48];

const ADD_DEPS_RVA: usize = 0x4e5_4025;
const ADD_DEPS_LEN: usize = 0x110;
const ADD_DEPS_BLAKE3: &str = "3a4b78fb2563100f6be6e4e2d8270e01d4f676c85fb86f05776803399c2a5c70";

const MERGE_PENDING_RVA: usize = 0x4e5_421e;
const MERGE_PENDING_LEN: usize = 0x3aa;
const MERGE_PENDING_BLAKE3: &str =
    "d1adfa199fa78e72c655613be52b0135679f6a102fbbd861927ec96e4b34f38c";

#[derive(Clone, Copy)]
#[repr(C)]
struct Spheres {
    count: i32,
    x: *const f32,
    y: *const f32,
    z: *const f32,
    radius_squared: *const f32,
}

#[repr(align(64))]
struct Lookup([[u8; 8]; 256]);

static PACK: Lookup = {
    let mut rows = [[0; 8]; 256];
    let mut mask = 0usize;
    while mask < 256 {
        let mut bits = mask;
        let mut row = [mask.trailing_ones() as u8; 8];
        let mut i = 0;
        while bits != 0 {
            row[i] = bits.trailing_zeros() as u8;
            bits &= bits - 1;
            i += 1;
        }
        rows[mask] = row;
        mask += 1;
    }
    Lookup(rows)
};

#[target_feature(enable = "avx2,fma,popcnt")]
unsafe extern "win64" fn select(
    indices: *mut u32,
    distances: *mut f32,
    written: u32,
    spheres: *const Spheres,
    first: u32,
    end: u32,
    center: *const f32,
) -> u32 {
    match end.checked_sub(first) {
        None | Some(0) => written,
        Some(1) => unsafe { compact::<1>(indices, distances, written, spheres, first, end, center) },
        Some(2) => unsafe {
            select_batches::<2>(indices, distances, written, spheres, first, end, center)
        },
        _ => unsafe {
            select_batches::<0>(indices, distances, written, spheres, first, end, center)
        },
    }
}

#[inline(never)]
#[target_feature(enable = "avx2,fma,popcnt")]
unsafe extern "win64" fn select_batches<const N: u32>(
    indices: *mut u32,
    distances: *mut f32,
    written: u32,
    spheres: *const Spheres,
    first: u32,
    end: u32,
    center: *const f32,
) -> u32 {
    unsafe { compact::<N>(indices, distances, written, spheres, first, end, center) }
}

#[inline(always)]
unsafe fn compact<const N: u32>(
    indices: *mut u32,
    distances: *mut f32,
    mut written: u32,
    spheres: *const Spheres,
    first: u32,
    end: u32,
    center: *const f32,
) -> u32 {
    unsafe {
        let spheres = *spheres;
        let count = _mm256_set1_epi32(spheres.count);
        let x = _mm256_set1_ps(*center);
        let y = _mm256_set1_ps(*center.add(1));
        let z = _mm256_set1_ps(*center.add(2));
        let lanes = _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7);
        let mut ids = _mm256_or_si256(_mm256_set1_epi32((first << 3) as i32), lanes);
        let blocks = if N == 0 { end - first } else { N };
        for i in 0..blocks {
            let block = first + i;
            let start = block as usize * 8;
            let dx = _mm256_sub_ps(_mm256_loadu_ps(spheres.x.add(start)), x);
            let dy = _mm256_sub_ps(_mm256_loadu_ps(spheres.y.add(start)), y);
            let dz = _mm256_sub_ps(_mm256_loadu_ps(spheres.z.add(start)), z);
            let xy = _mm256_fmadd_ps(dy, dy, _mm256_mul_ps(dx, dx));
            let d2 = _mm256_fmadd_ps(dz, dz, xy);
            let radius = _mm256_loadu_ps(spheres.radius_squared.add(start));
            let inside = _mm256_cmp_ps::<_CMP_LE_OS>(d2, radius);
            let valid = _mm256_and_ps(inside, _mm256_castsi256_ps(_mm256_cmpgt_epi32(count, ids)));
            let mask = _mm256_movemask_ps(valid) as u8;
            if mask != 0 {
                let order = _mm256_cvtepu8_epi32(_mm_loadl_epi64(
                    PACK.0[usize::from(mask)].as_ptr().cast(),
                ));
                let positions = _mm256_and_si256(ids, _mm256_castps_si256(valid));
                let values = _mm256_and_ps(d2, valid);
                _mm256_storeu_si256(
                    indices.add(written as usize).cast(),
                    _mm256_permutevar8x32_epi32(positions, order),
                );
                _mm256_storeu_ps(
                    distances.add(written as usize),
                    _mm256_permutevar8x32_ps(values, order),
                );
                written = written.wrapping_add(mask.count_ones());
            }
            ids = _mm256_add_epi32(ids, _mm256_set1_epi32(8));
        }
    }
    written
}

#[repr(C)]
struct Buckets {
    slots: *mut *mut Node,
    capacity: u32,
    _reserved: u32,
    count: u32,
    _storage: [u8; 20],
    free: *mut Node,
}

#[repr(C)]
struct Node {
    free_next: *mut Node,
    _payload: [u8; 24],
    next: *mut Node,
}

const _: () = {
    assert!(std::mem::offset_of!(Buckets, count) == 0x10);
    assert!(std::mem::offset_of!(Buckets, free) == 0x28);
    assert!(std::mem::offset_of!(Node, next) == 0x20);
};

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn recycle(owner: *mut u8) -> *mut Buckets {
    unsafe {
        let table = owner.add(0xf0010).cast::<*mut Buckets>().read();
        let capacity = (*table).capacity as usize;
        let mut left = (*table).count;
        if left != 0 && capacity != 0 {
            let slots = (*table).slots;
            let mut head = (*table).free;
            let mut i = 0;
            while left != 0 && capacity - i >= 16 {
                let mut used = 0;
                for j in (0..16).step_by(4) {
                    let row = _mm256_loadu_si256(slots.add(i + j).cast());
                    let empty = _mm256_cmpeq_epi64(row, _mm256_setzero_si256());
                    used |= (!(_mm256_movemask_pd(_mm256_castsi256_pd(empty)) as u32) & 15) << j;
                }
                while used != 0 && left != 0 {
                    let at = i + used.trailing_zeros() as usize;
                    used &= used - 1;
                    release_chain(slots.add(at), &mut head, &mut left);
                }
                i += 16;
            }
            while left != 0 && i < capacity {
                if !slots.add(i).read().is_null() {
                    release_chain(slots.add(i), &mut head, &mut left);
                }
                i += 1;
            }
            (*table).free = head;
        }
        (*table).count = 0;
        owner.add(0xf001c).cast::<u32>().write(0x3000);
        table
    }
}

#[inline(always)]
unsafe fn release_chain(slot: *mut *mut Node, head: &mut *mut Node, left: &mut u32) {
    unsafe {
        let mut node = slot.read();
        while !node.is_null() {
            let next = (*node).next;
            (*node).free_next = *head;
            *head = node;
            *left = left.wrapping_sub(1);
            node = next;
        }
        slot.write(std::ptr::null_mut());
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Pair {
    key: u32,
    value: u32,
}

#[repr(C)]
struct Indices {
    _header: [u8; 24],
    capacity: u32,
    entries: u32,
    slots: *const Pair,
    single: *const u8,
    _rest: [u8; 60],
    count: u16,
}

const _: () = {
    assert!(std::mem::offset_of!(Indices, slots) == 0x20);
    assert!(std::mem::offset_of!(Indices, single) == 0x28);
    assert!(std::mem::offset_of!(Indices, count) == 0x6c);
};

unsafe extern "win64" fn lookup(map: *const Indices, key: u32, result: *mut u32) -> bool {
    unsafe {
        if (*map).entries == 0 {
            let count = (*map).count as u32;
            if key < count {
                result.write_unaligned(key);
                return true;
            }
            if count == 1 && (*map).single.add(0x1c).cast::<u32>().read() == key {
                result.write_unaligned(0);
                return true;
            }
            return false;
        }
        let capacity = (*map).capacity;
        if key == u32::MAX || capacity == 0 {
            return false;
        }
        let mask = capacity - 1;
        let mut index = key & mask;
        let slots = (*map).slots;
        loop {
            let pair = slots.add(index as usize);
            let found = (*pair).key;
            if found == key {
                result.write_unaligned((*pair).value);
                return true;
            }
            if found == u32::MAX {
                return false;
            }
            index = (index + 1) & mask;
        }
    }
}

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn release_dependencies(graph: *mut u8, job: i16) {
    unsafe { update_dependencies::<false>(graph, job as u32) };
}

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn add_dependencies(graph: *mut u8, job: u32) {
    unsafe { update_dependencies::<true>(graph, job) };
}

const STRIDE: usize = 0x220;

#[inline(always)]
unsafe fn update_dependencies<const ADD: bool>(graph: *mut u8, job: u32) {
    unsafe {
        let rows = graph.add(0x1aa0).cast::<*const u8>().read();
        let row = rows.add(job as usize * STRIDE);
        let counts = graph.add(0x310);
        let update = |offset: usize, half: bool| {
            let load = |p: *const u8| {
                if half {
                    _mm256_zextsi128_si256(_mm_loadu_si128(p.cast()))
                } else {
                    _mm256_loadu_si256(p.cast())
                }
            };
            let store = |p: *mut u8, value| {
                if half {
                    _mm_storeu_si128(p.cast(), _mm256_castsi256_si128(value));
                } else {
                    _mm256_storeu_si256(p.cast(), value);
                }
            };
            let mut carry = load(row.add(offset));
            let mut pending = _mm256_setzero_si256();
            if _mm256_testz_si256(carry, carry) != 0 {
                for bit in 0..7 {
                    pending = _mm256_or_si256(pending, load(counts.add(bit * STRIDE + offset)));
                }
                store(counts.add(7 * STRIDE + offset), pending);
                return;
            }
            for bit in 0..7 {
                let plane = counts.add(bit * STRIDE + offset);
                let old = load(plane);
                let next = _mm256_xor_si256(old, carry);
                carry = if ADD {
                    _mm256_and_si256(old, carry)
                } else {
                    _mm256_andnot_si256(old, carry)
                };
                pending = _mm256_or_si256(pending, next);
                store(plane, next);
            }
            store(counts.add(7 * STRIDE + offset), pending);
        };
        let head = counts.addr() & 16;
        if head != 0 {
            update(0, true);
        }
        for offset in (head..STRIDE - head).step_by(32) {
            update(offset, false);
        }
        if head != 0 {
            update(STRIDE - 16, true);
        }
        if !ADD {
            graph.add(0x1850).write(1);
        }
    }
}

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn merge_pending(out: *mut u8, pending: *const u8) {
    unsafe {
        for offset in (0..STRIDE).step_by(32) {
            let active = _mm256_loadu_si256(pending.add(offset).cast());
            let blocked = _mm256_loadu_si256(out.add(STRIDE + offset).cast());
            _mm256_storeu_si256(out.add(offset).cast(), _mm256_or_si256(active, blocked));
        }
    }
}

fn build_add_stub(increment: usize, target_fn: usize) -> Vec<u8> {
    let mut add = vec![
        0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x48, 0x83, 0xec, 0x28, 0x89, 0xc2, 0x48, 0xb8,
    ];
    add.extend(target_fn.to_le_bytes());
    add.extend([
        0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58,
    ]);
    let jmp = near_jump(increment + add.len(), increment + ADD_DEPS_LEN)
        .expect("0x110-byte loop jump fits in rel32");
    add.extend(jmp);
    add
}

fn build_merge_stub(combine: usize, target_fn: usize) -> Vec<u8> {
    let mut merge = vec![0x48, 0xb8];
    merge.extend(target_fn.to_le_bytes());
    merge.extend([
        0xff, 0xd0, 0x4c, 0x89, 0xf1, 0x4c, 0x89, 0xe2, 0x49, 0x89, 0xd8, 0x45, 0x89, 0xe9, 0x48,
        0x89, 0xf8,
    ]);
    let jmp = near_jump(combine + merge.len(), combine + MERGE_PENDING_LEN)
        .expect("0x3aa-byte loop jump fits in rel32");
    merge.extend(jmp);
    merge
}

unsafe fn install_dependency_updates(base: usize) -> bool {
    let increment = base + ADD_DEPS_RVA;
    let combine = base + MERGE_PENDING_RVA;
    // SAFETY: verified retail image bounds before title execution.
    if !unsafe { blake3_matches(base, ADD_DEPS_RVA, ADD_DEPS_RVA + ADD_DEPS_LEN, ADD_DEPS_BLAKE3) }
        || !unsafe {
            blake3_matches(
                base,
                MERGE_PENDING_RVA,
                MERGE_PENDING_RVA + MERGE_PENDING_LEN,
                MERGE_PENDING_BLAKE3,
            )
        }
    {
        tracing::warn!(
            "pengvin_opt::native_jobs: keeping title dependency loops (instructions differ)"
        );
        return false;
    }
    let add = build_add_stub(increment, add_dependencies as *const () as usize);
    let merge = build_merge_stub(combine, merge_pending as *const () as usize);
    // SAFETY: both enclosing loops verified via BLAKE3 and idle before title start.
    match unsafe {
        patch_group(
            "job dependencies",
            &[(increment, add.as_slice()), (combine, merge.as_slice())],
        )
    } {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "pengvin_opt::native_jobs: keeping title dependency loops");
            false
        }
    }
}

pub(super) unsafe fn install(base: usize) {
    let mut installed = 0usize;
    let place = |name: &'static str, rva: usize, entry: &[u8], with: usize| -> usize {
        // SAFETY: verified retail image entry bytes, idle before title start.
        match unsafe { larp_loader::replace(base + rva, entry, with) } {
            Ok(()) => 1,
            Err(error) => {
                tracing::warn!(%error, name, "pengvin_opt::native_jobs: keeping title job");
                0
            }
        }
    };

    installed += place(
        "index_lookup",
        INDEX_LOOKUP_RVA,
        INDEX_LOOKUP_ENTRY,
        lookup as *const () as usize,
    );

    if is_x86_feature_detected!("avx2") {
        if unsafe { install_dependency_updates(base) } {
            installed += 2;
        }
        installed += place(
            "recycle_buckets",
            RECYCLE_BUCKETS_RVA,
            RECYCLE_BUCKETS_ENTRY,
            recycle as *const () as usize,
        );
        installed += place(
            "release_dependencies",
            RELEASE_DEPS_RVA,
            RELEASE_DEPS_ENTRY,
            release_dependencies as *const () as usize,
        );
        if is_x86_feature_detected!("fma") && is_x86_feature_detected!("popcnt") {
            installed += place(
                "sphere_select",
                SPHERE_SELECT_RVA,
                SPHERE_SELECT_ENTRY,
                select as *const () as usize,
            );
        }
    } else {
        tracing::info!("pengvin_opt::native_jobs: CPU lacks AVX2, installed index_lookup only");
    }

    if installed > 0 {
        tracing::info!(
            hooks = installed,
            "pengvin_opt::native_jobs: native job-graph & culling replacements active"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_x86::{Decoder, DecoderOptions, Mnemonic};

    #[test]
    fn sphere_select_matches_scalar_reference() {
        if !is_x86_feature_detected!("avx2")
            || !is_x86_feature_detected!("fma")
            || !is_x86_feature_detected!("popcnt")
        {
            return;
        }
        let n = 21usize; // 2 full 8-wide blocks + 5 valid lanes in 3rd block
        let padded = 24usize;
        let mut x = vec![0.0f32; padded];
        let mut y = vec![0.0f32; padded];
        let mut z = vec![0.0f32; padded];
        let mut r2 = vec![0.0f32; padded];
        for i in 0..padded {
            x[i] = (i as f32) * 0.7 - 5.0;
            y[i] = ((i * 3) as f32 % 11.0) - 4.0;
            z[i] = ((i * 5) as f32 % 9.0) - 3.0;
            r2[i] = if i % 3 == 0 { 25.0 } else { 4.0 };
        }
        let center = [1.0f32, -1.0, 0.5];
        let spheres = Spheres {
            count: n as i32,
            x: x.as_ptr(),
            y: y.as_ptr(),
            z: z.as_ptr(),
            radius_squared: r2.as_ptr(),
        };
        let mut out_idx = vec![u32::MAX; padded + 8];
        let mut out_d2 = vec![-1.0f32; padded + 8];
        let written = unsafe {
            select(
                out_idx.as_mut_ptr(),
                out_d2.as_mut_ptr(),
                0,
                &spheres,
                0,
                3,
                center.as_ptr(),
            )
        } as usize;

        let mut exp_idx = Vec::new();
        let mut exp_d2 = Vec::new();
        for i in 0..n {
            let dx = x[i] - center[0];
            let dy = y[i] - center[1];
            let dz = z[i] - center[2];
            let d2 = dx * dx + dy * dy + dz * dz;
            if d2 <= r2[i] {
                exp_idx.push(i as u32);
                exp_d2.push(d2);
            }
        }
        assert_eq!(written, exp_idx.len());
        assert_eq!(&out_idx[..written], exp_idx.as_slice());
        for i in 0..written {
            assert!((out_d2[i] - exp_d2[i]).abs() < 1e-4);
        }
    }

    #[test]
    fn bitplane_dependencies_add_release_and_merge_match_scalar() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        // Test both 32-byte aligned and 16-byte-mod-32 unaligned `counts` base.
        for extra_shift in [0usize, 16usize] {
            let mut graph = vec![0u8; 0x2000 + extra_shift];
            let mut rows = vec![0u8; STRIDE * 3];
            // Row 1 toggles scattered bits across first 16B, middle 32B chunks, and last 16B.
            for idx in [0usize, 7, 15, 16, 31, 32, 200, STRIDE - 17, STRIDE - 16, STRIDE - 1] {
                rows[STRIDE + idx] = 0b1010_0101;
            }
            // Row 2 overlaps part of row 1 to force multi-bit carry & borrow propagation.
            for idx in [0usize, 15, 16, 200, STRIDE - 1] {
                rows[2 * STRIDE + idx] = 0b1111_0001;
            }
            let gptr = unsafe { graph.as_mut_ptr().add(extra_shift) };
            unsafe { gptr.add(0x1aa0).cast::<*const u8>().write(rows.as_ptr()) };

            let mut expected = vec![0u8; STRIDE * 8]; // per-bit counter 0..127
            let apply_scalar = |exp: &mut [u8], job: usize, add: bool| {
                for byte in 0..STRIDE {
                    let mask = rows[job * STRIDE + byte];
                    for bit in 0..8 {
                        if (mask >> bit) & 1 != 0 {
                            let slot = byte * 8 + bit;
                            exp[slot] = if add { exp[slot] + 1 } else { exp[slot] - 1 };
                        }
                    }
                }
            };
            let check = |exp: &[u8], g: *const u8| {
                let counts = unsafe { g.add(0x310) };
                for byte in 0..STRIDE {
                    let mut exp_pending = 0u8;
                    for bit in 0..8 {
                        let v = exp[byte * 8 + bit];
                        if v != 0 {
                            exp_pending |= 1 << bit;
                        }
                        for plane in 0..7 {
                            let got = unsafe { *counts.add(plane * STRIDE + byte) };
                            let got_bit = (got >> bit) & 1;
                            let exp_bit = (v >> plane) & 1;
                            assert_eq!(got_bit, exp_bit, "plane {plane} byte {byte} bit {bit}");
                        }
                    }
                    let got_pending = unsafe { *counts.add(7 * STRIDE + byte) };
                    assert_eq!(got_pending, exp_pending, "pending byte {byte}");
                }
            };

            // Add row 1 twice, add row 2 three times (forces carry across planes 0->1->2).
            for &(job, add) in &[(1, true), (1, true), (2, true), (2, true), (2, true), (1, false), (2, false)] {
                apply_scalar(&mut expected, job, add);
                unsafe {
                    if add {
                        add_dependencies(gptr, job as u32);
                    } else {
                        release_dependencies(gptr, job as i16);
                    }
                }
                check(&expected, gptr);
            }
            assert_eq!(unsafe { *gptr.add(0x1850) }, 1);

            // Verify merge_pending ORs `pending` with `out + STRIDE` into `out`.
            let mut out = vec![0u8; STRIDE * 2];
            let mut pending = vec![0u8; STRIDE];
            for i in 0..STRIDE {
                out[STRIDE + i] = (i as u8).wrapping_mul(3);
                pending[i] = (i as u8).wrapping_mul(7) ^ 0x55;
            }
            unsafe { merge_pending(out.as_mut_ptr(), pending.as_ptr()) };
            for i in 0..STRIDE {
                assert_eq!(out[i], pending[i] | out[STRIDE + i]);
            }
        }
    }

    #[test]
    fn index_lookup_and_recycle_buckets_work() {
        let slots = [
            Pair { key: u32::MAX, value: 0 },
            Pair { key: 9, value: 109 },
            Pair { key: 1, value: 101 },
            Pair { key: u32::MAX, value: 0 },
        ];
        let map = Indices {
            _header: [0; 24],
            capacity: 4,
            entries: 2,
            slots: slots.as_ptr(),
            single: std::ptr::null(),
            _rest: [0; 60],
            count: 0,
        };
        let mut out = 0u32;
        assert!(unsafe { lookup(&map, 1, &mut out) } && out == 101);
        assert!(unsafe { lookup(&map, 9, &mut out) } && out == 109);
        assert!(!unsafe { lookup(&map, 5, &mut out) });

        if !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut nodes = [
            Node { free_next: std::ptr::null_mut(), _payload: [0; 24], next: std::ptr::null_mut() },
            Node { free_next: std::ptr::null_mut(), _payload: [0; 24], next: std::ptr::null_mut() },
            Node { free_next: std::ptr::null_mut(), _payload: [0; 24], next: std::ptr::null_mut() },
        ];
        nodes[0].next = &mut nodes[1];
        let mut slot_ptrs = vec![std::ptr::null_mut::<Node>(); 20];
        slot_ptrs[3] = &mut nodes[0];
        slot_ptrs[18] = &mut nodes[2];
        let mut table = Buckets {
            slots: slot_ptrs.as_mut_ptr(),
            capacity: 20,
            _reserved: 0,
            count: 3,
            _storage: [0; 20],
            free: std::ptr::null_mut(),
        };
        let mut owner = vec![0u8; 0xf0030];
        unsafe { owner.as_mut_ptr().add(0xf0010).cast::<*mut Buckets>().write(&mut table) };
        let ret = unsafe { recycle(owner.as_mut_ptr()) };
        assert_eq!(ret, &mut table as *mut Buckets);
        assert_eq!(table.count, 0);
        assert!(slot_ptrs.iter().all(|p| p.is_null()));
        assert_eq!(unsafe { owner.as_ptr().add(0xf001c).cast::<u32>().read() }, 0x3000);
        // Count nodes returned to free list.
        let mut freed = 0usize;
        let mut cur = table.free;
        while !cur.is_null() {
            freed += 1;
            cur = unsafe { (*cur).free_next };
        }
        assert_eq!(freed, 3);
    }

    #[test]
    fn inline_dependency_stubs_decode_and_land_at_loop_ends() {
        let base = 0x1_4000_0000usize;
        let inc = base + ADD_DEPS_RVA;
        let add = build_add_stub(inc, 0x7ff6_1234_5678);
        assert!(add.len() <= ADD_DEPS_LEN);
        let mut dec = Decoder::with_ip(64, &add, inc as u64, DecoderOptions::NONE);
        let mut last = None;
        while dec.can_decode() {
            let ins = dec.decode();
            assert!(!ins.is_invalid(), "invalid instruction in add_deps stub");
            last = Some(ins);
        }
        let jmp = last.unwrap();
        assert_eq!(jmp.mnemonic(), Mnemonic::Jmp);
        assert_eq!(jmp.near_branch_target() as usize, inc + ADD_DEPS_LEN);

        let comb = base + MERGE_PENDING_RVA;
        let merge = build_merge_stub(comb, 0x7ff6_8765_4321);
        assert!(merge.len() <= MERGE_PENDING_LEN);
        let mut dec = Decoder::with_ip(64, &merge, comb as u64, DecoderOptions::NONE);
        let mut last = None;
        while dec.can_decode() {
            let ins = dec.decode();
            assert!(!ins.is_invalid(), "invalid instruction in merge_pending stub");
            last = Some(ins);
        }
        let jmp = last.unwrap();
        assert_eq!(jmp.mnemonic(), Mnemonic::Jmp);
        assert_eq!(jmp.near_branch_target() as usize, comb + MERGE_PENDING_LEN);
    }
}
