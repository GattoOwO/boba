//! Ported from PengVIn `apps/pengvin/src/title/native_jobs/visibility.rs`
//! (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, commit `d3d6687c`, GPL-3.0-or-later).
//!
//! AVX2+POPCNT 8-wide object visibility selection & compaction (`0x97daf`,
//! `0x988a8`) and contiguous-run vector scatter-merge (`0xa5a2d`) inside the
//! BLAKE3-verified retail visibility pass (`0x96f50..0xadbb1`).

use std::arch::x86_64::*;

use super::{blake3_matches, near_jump, patch_group};

const BODY_START: usize = 0x96f50;
const BODY_END: usize = 0xadbb1;
const BODY_BLAKE3: &str = "c261c088340a81ee9a1b547a828b7da3fb6f7c4d16984b075d6c964fd4332e06";

const SELECT_WITH_HANDLES_START: usize = 0x97daf;
const SELECT_WITH_HANDLES_END: usize = 0x98126;
const SELECT_NO_HANDLES_START: usize = 0x988a8;
const SELECT_NO_HANDLES_END: usize = 0x98ba7;
const SCATTER_START: usize = 0xa5a2d;
const SCATTER_END: usize = 0xa5a8e;

#[repr(C)]
struct Objects {
    _header: usize,
    handles: *mut u64,
    ids: *mut u32,
    distances: *mut u32,
    fields: [*mut u32; 10],
    _unused: [usize; 3],
    extra: *mut u32,
    _reserved: [usize; 2],
    flags: *mut u32,
    hits: *mut u64,
    hidden: *mut u64,
    _padding: usize,
    indices: *mut i32,
}

const _: () = {
    assert!(std::mem::offset_of!(Objects, fields) == 0x20);
    assert!(std::mem::offset_of!(Objects, extra) == 0x88);
    assert!(std::mem::offset_of!(Objects, flags) == 0xa0);
    assert!(std::mem::offset_of!(Objects, hidden) == 0xb0);
    assert!(std::mem::offset_of!(Objects, indices) == 0xc0);
};

const fn shuffles<const N: usize>(width: usize) -> [[u8; 16]; N] {
    let mut table = [[0x80; 16]; N];
    let mut i = 0;
    while i < N {
        let mut mask = i;
        let mut out = 0;
        while mask != 0 {
            let start = mask.trailing_zeros() as usize * width;
            let mut j = 0;
            while j < width {
                table[i][out] = (start + j) as u8;
                out += 1;
                j += 1;
            }
            mask &= mask - 1;
        }
        i += 1;
    }
    table
}

static WORDS: [[u8; 16]; 16] = shuffles(4);
static PAIRS: [[u8; 16]; 4] = shuffles(8);

#[inline(always)]
unsafe fn pack_pairs(dst: *mut u64, value: __m256i, mask: u32) {
    unsafe {
        let lo = (mask & 3) as usize;
        let hi = ((mask >> 2) & 3) as usize;
        let a = _mm_loadu_si128(PAIRS[lo].as_ptr().cast());
        let b = _mm_loadu_si128(PAIRS[hi].as_ptr().cast());
        let packed = _mm256_shuffle_epi8(value, _mm256_set_m128i(b, a));
        _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(packed));
        _mm_storeu_si128(
            dst.add(lo.count_ones() as usize).cast(),
            _mm256_extracti128_si256::<1>(packed),
        );
    }
}

#[inline(always)]
unsafe fn pack<const HANDLES: bool, const BOTH: bool>(
    dst: *mut Objects,
    src: *const Objects,
    i: usize,
    out: usize,
    mask: u32,
) {
    unsafe {
        let lo = (mask & 15) as usize;
        let next = out + lo.count_ones() as usize;
        let first = _mm_loadu_si128(WORDS[lo].as_ptr().cast());
        let last = _mm_loadu_si128(WORDS[((mask >> 4) & 15) as usize].as_ptr().cast());
        let order = _mm256_set_m128i(last, first);
        let store = |to: *mut u32, value: __m256i| {
            let packed = _mm256_shuffle_epi8(value, order);
            _mm_storeu_si128(to.add(out).cast(), _mm256_castsi256_si128(packed));
            if BOTH {
                _mm_storeu_si128(to.add(next).cast(), _mm256_extracti128_si256::<1>(packed));
            }
        };
        let copy = |to: *mut u32, from: *const u32| {
            let ptr = from.add(i);
            let value = if BOTH {
                _mm256_loadu_si256(ptr.cast())
            } else {
                _mm256_zextsi128_si256(_mm_loadu_si128(ptr.cast()))
            };
            store(to, value);
        };
        for field in 0..10 {
            copy((*dst).fields[field], (*src).fields[field]);
        }
        copy((*dst).extra, (*src).extra);
        if HANDLES {
            copy((*dst).ids, (*src).ids);
            if !(*src).distances.is_null() {
                copy((*dst).distances, (*src).distances);
            }
        }
        let lanes = _mm256_add_epi32(
            _mm256_set1_epi32(i as i32),
            _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7),
        );
        store((*dst).indices.cast(), lanes);
        let emit = |at: usize, to: usize, selected: u32| {
            let pairs = |target: *mut u64, source: *const u64| {
                pack_pairs(
                    target.add(to),
                    _mm256_loadu_si256(source.add(at).cast()),
                    selected,
                );
            };
            pairs((*dst).hidden, (*src).hidden);
            if HANDLES {
                pairs((*dst).handles, (*src).handles);
            }
        };
        emit(i, out, mask);
        if BOTH {
            emit(i + 4, next, mask >> 4);
        }
    }
}

#[inline(always)]
unsafe fn dense<const HANDLES: bool>(dst: *mut Objects, src: *const Objects, i: usize, out: usize) {
    unsafe {
        let copy = |to: *mut u32, from: *const u32| {
            _mm256_storeu_si256(to.add(out).cast(), _mm256_loadu_si256(from.add(i).cast()));
        };
        for field in 0..10 {
            copy((*dst).fields[field], (*src).fields[field]);
        }
        copy((*dst).extra, (*src).extra);
        if HANDLES {
            copy((*dst).ids, (*src).ids);
            if !(*src).distances.is_null() {
                copy((*dst).distances, (*src).distances);
            }
        }
        let lanes = _mm256_add_epi32(
            _mm256_set1_epi32(i as i32),
            _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7),
        );
        _mm256_storeu_si256((*dst).indices.add(out).cast(), lanes);
        for j in [0, 4] {
            let pairs = |to: *mut u64, from: *const u64| {
                _mm256_storeu_si256(
                    to.add(out + j).cast(),
                    _mm256_loadu_si256(from.add(i + j).cast()),
                );
            };
            pairs((*dst).hidden, (*src).hidden);
            if HANDLES {
                pairs((*dst).handles, (*src).handles);
            }
        }
    }
}

#[target_feature(enable = "avx2,popcnt")]
unsafe extern "win64" fn select<const HANDLES: bool>(
    dst: *mut Objects,
    src: *mut Objects,
    count: u32,
    view: *const u8,
) -> u32 {
    unsafe {
        let bit = 1i64.wrapping_shl(*view.add(0x718) as u32);
        let view_bit = _mm256_set1_epi64x(bit);
        let category = _mm256_set1_epi32((*view.add(0x726) as i32) << 23);
        let layer =
            _mm256_set1_epi32(i32::from(view.add(0x720).cast::<u16>().read_unaligned()) << 12);
        let required = _mm256_set1_epi32(1i32.wrapping_shl(*view.add(0x722) as u32));
        let zero = _mm256_setzero_si256();
        let slots = (count as usize).next_multiple_of(4);
        let mut out = 0;
        let mut initialized = 0;
        let mut i = 0;
        while i < slots {
            let both = slots - i >= 8;
            let lower = _mm256_loadu_si256((*src).hidden.add(i).cast());
            let upper = if both {
                _mm256_loadu_si256((*src).hidden.add(i + 4).cast())
            } else {
                lower
            };
            if _mm256_testc_si256(_mm256_and_si256(lower, upper), view_bit) != 0 {
                i += 8;
                continue;
            }
            let load = |p: *const u32| {
                if both {
                    _mm256_loadu_si256(p.add(i).cast())
                } else {
                    _mm256_zextsi128_si256(_mm_loadu_si128(p.add(i).cast()))
                }
            };
            let missing = |v, bits| _mm256_cmpeq_epi32(_mm256_and_si256(v, bits), zero);
            let tags = load((*src).fields[1]);
            let category_miss = missing(load((*src).fields[0]), category);
            let disabled = _mm256_cmpgt_epi32(tags, _mm256_set1_epi32(-1));
            let reject = _mm256_or_si256(
                _mm256_or_si256(disabled, category_miss),
                _mm256_or_si256(missing(tags, layer), missing(tags, required)),
            );
            let visible = |bits| {
                let clear = _mm256_cmpeq_epi64(_mm256_and_si256(bits, view_bit), zero);
                _mm256_movemask_pd(_mm256_castsi256_pd(clear)) as u32
            };
            let open = visible(lower) | if both { visible(upper) << 4 } else { 0 };
            let hidden = _mm256_movemask_ps(_mm256_castsi256_ps(reject)) as u32;
            let changed = open & hidden;
            if changed != 0 {
                let mark = |at: usize, mask, prior| {
                    let p = (*src).hidden.add(at).cast();
                    let hide = _mm256_and_si256(_mm256_cvtepi32_epi64(mask), view_bit);
                    _mm256_storeu_si256(p, _mm256_or_si256(prior, hide));
                };
                if changed & 15 != 0 {
                    mark(i, _mm256_castsi256_si128(reject), lower);
                }
                if changed >> 4 != 0 {
                    mark(i + 4, _mm256_extracti128_si256::<1>(reject), upper);
                }
            }
            let selected = open & !hidden;
            let group = |bits| if bits != 0 && bit < 0 { 15 } else { bits };
            let lo = group(selected & 15);
            let hi = group(selected >> 4);
            let valid = (1u32 << (count as usize - i).min(8)) - 1;
            let mask = (lo | (hi << 4)) & valid;
            if mask == 255 {
                initialized = out + 8;
                dense::<HANDLES>(dst, src, i, out);
            } else if lo != 0 && hi != 0 {
                initialized = out + (mask & 15).count_ones() as usize + 4;
                pack::<HANDLES, true>(dst, src, i, out, mask);
            } else if lo != 0 {
                initialized = out + 4;
                pack::<HANDLES, false>(dst, src, i, out, mask);
            } else if hi != 0 {
                initialized = out + 4;
                pack::<HANDLES, false>(dst, src, i + 4, out, mask >> 4);
            }
            out += mask.count_ones() as usize;
            i += 8;
        }
        if initialized != 0 {
            let clear = |at: usize| {
                _mm_storeu_si128((*dst).flags.add(at).cast(), _mm_setzero_si128());
                _mm256_storeu_si256((*dst).hits.add(at).cast(), zero);
            };
            let mut start = 0;
            while start + 8 <= initialized {
                _mm256_storeu_si256((*dst).flags.add(start).cast(), zero);
                _mm256_storeu_si256((*dst).hits.add(start).cast(), zero);
                _mm256_storeu_si256((*dst).hits.add(start + 4).cast(), zero);
                start += 8;
            }
            if initialized - start > 4 {
                clear(start);
            }
            if start != initialized {
                clear(initialized - 4);
            }
        }
        out as u32
    }
}

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn scatter(dst: *mut Objects, src: *const Objects, count: usize) {
    unsafe {
        let lanes = _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7);
        let mut i = 0;
        while i < count {
            let indices = (*src).indices.add(i);
            let first = indices.read();
            if count - i >= 8 {
                let expected = _mm256_add_epi32(lanes, _mm256_set1_epi32(first));
                let actual = _mm256_loadu_si256(indices.cast());
                let diff = _mm256_xor_si256(expected, actual);
                if _mm256_testz_si256(diff, diff) != 0 {
                    let at = first as isize;
                    let merge = |to: *mut __m256i, from: *const __m256i| {
                        _mm256_storeu_si256(
                            to,
                            _mm256_or_si256(_mm256_loadu_si256(to), _mm256_loadu_si256(from)),
                        );
                    };
                    merge((*dst).flags.offset(at).cast(), (*src).flags.add(i).cast());
                    for j in [0, 4] {
                        merge(
                            (*dst).hidden.offset(at + j).cast(),
                            (*src).hidden.add(i + j as usize).cast(),
                        );
                        merge(
                            (*dst).hits.offset(at + j).cast(),
                            (*src).hits.add(i + j as usize).cast(),
                        );
                    }
                    i += 8;
                    continue;
                }
            }
            let end = (i + 8).min(count);
            while i < end {
                if i + 16 < count {
                    let ahead = (*src).indices.add(i + 16).read() as isize;
                    _mm_prefetch::<_MM_HINT_T0>((*dst).hidden.wrapping_offset(ahead).cast());
                    _mm_prefetch::<_MM_HINT_T0>((*dst).hits.wrapping_offset(ahead).cast());
                    _mm_prefetch::<_MM_HINT_T0>((*dst).flags.wrapping_offset(ahead).cast());
                }
                let at = (*src).indices.add(i).read() as isize;
                *(*dst).hidden.offset(at) |= *(*src).hidden.add(i);
                *(*dst).flags.offset(at) |= *(*src).flags.add(i);
                *(*dst).hits.offset(at) |= *(*src).hits.add(i);
                i += 1;
            }
        }
    }
}

fn build_loop_stub(base: usize, start: usize, end: usize, mut args: Vec<u8>, target: usize) -> Vec<u8> {
    args.extend([0x48, 0xb8]);
    args.extend(target.to_le_bytes());
    args.extend([0xff, 0xd0]);
    let jmp = near_jump(base + start + args.len(), base + end)
        .expect("visibility loop jump fits in rel32");
    args.extend(jmp);
    args
}

fn build_stubs(base: usize) -> [(usize, Vec<u8>); 3] {
    let select_args = vec![
        0x4c, 0x89, 0xe1, 0x4c, 0x89, 0xea, 0x44, 0x8b, 0x44, 0x24, 0x74,
    ];
    let scatter_args = vec![
        0x48, 0x8b, 0x4c, 0x24, 0x78, 0x48, 0x8b, 0x54, 0x24, 0x68, 0x49, 0x89, 0xc0,
    ];
    [
        (
            base + SELECT_WITH_HANDLES_START,
            build_loop_stub(
                base,
                SELECT_WITH_HANDLES_START,
                SELECT_WITH_HANDLES_END,
                select_args.clone(),
                select::<true> as *const () as usize,
            ),
        ),
        (
            base + SELECT_NO_HANDLES_START,
            build_loop_stub(
                base,
                SELECT_NO_HANDLES_START,
                SELECT_NO_HANDLES_END,
                select_args,
                select::<false> as *const () as usize,
            ),
        ),
        (
            base + SCATTER_START,
            build_loop_stub(
                base,
                SCATTER_START,
                SCATTER_END,
                scatter_args,
                scatter as *const () as usize,
            ),
        ),
    ]
}

pub(super) unsafe fn install(base: usize) {
    if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("popcnt") {
        tracing::info!("pengvin_opt::visibility: skipped (CPU lacks AVX2+POPCNT)");
        return;
    }
    // SAFETY: verified retail image bounds before title execution.
    if !unsafe { blake3_matches(base, BODY_START, BODY_END, BODY_BLAKE3) } {
        tracing::warn!("pengvin_opt::visibility: keeping title loops (instructions differ)");
        return;
    }
    let stubs = build_stubs(base);
    let slices = [
        (stubs[0].0, stubs[0].1.as_slice()),
        (stubs[1].0, stubs[1].1.as_slice()),
        (stubs[2].0, stubs[2].1.as_slice()),
    ];
    // SAFETY: whole enclosing function verified via BLAKE3, idle before title start.
    match unsafe { patch_group("visibility", &slices) } {
        Ok(()) => tracing::info!(
            "pengvin_opt::visibility: AVX2+POPCNT 8-wide selection & scatter-merge active"
        ),
        Err(error) => {
            tracing::warn!(%error, "pengvin_opt::visibility: keeping title loops");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_x86::{Decoder, DecoderOptions, Mnemonic};

    struct ObjArena {
        handles: Vec<u64>,
        ids: Vec<u32>,
        distances: Vec<u32>,
        fields: Vec<Vec<u32>>,
        extra: Vec<u32>,
        flags: Vec<u32>,
        hits: Vec<u64>,
        hidden: Vec<u64>,
        indices: Vec<i32>,
    }

    impl ObjArena {
        fn new(n: usize) -> Self {
            let cap = n + 16;
            Self {
                handles: vec![0; cap],
                ids: vec![0; cap],
                distances: vec![0; cap],
                fields: (0..10).map(|_| vec![0; cap]).collect(),
                extra: vec![0; cap],
                flags: vec![0xDEAD_BEEF; cap],
                hits: vec![0xCAFE_BABE; cap],
                hidden: vec![0; cap],
                indices: vec![-1; cap],
            }
        }

        fn as_objects(&mut self) -> Objects {
            let fields = std::array::from_fn(|i| self.fields[i].as_mut_ptr());
            Objects {
                _header: 0,
                handles: self.handles.as_mut_ptr(),
                ids: self.ids.as_mut_ptr(),
                distances: self.distances.as_mut_ptr(),
                fields,
                _unused: [0; 3],
                extra: self.extra.as_mut_ptr(),
                _reserved: [0; 2],
                flags: self.flags.as_mut_ptr(),
                hits: self.hits.as_mut_ptr(),
                hidden: self.hidden.as_mut_ptr(),
                _padding: 0,
                indices: self.indices.as_mut_ptr(),
            }
        }
    }

    #[test]
    fn select_and_scatter_match_scalar_reference() {
        if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("popcnt") {
            return;
        }
        let count = 20usize; // 2x8 + 4-lane tail
        let mut src = ObjArena::new(count);
        let mut dst = ObjArena::new(count);
        let mut view = vec![0u8; 0x800];
        let view_bit_idx = 5u8;
        let view_bit = 1u64 << view_bit_idx;
        view[0x718] = view_bit_idx;
        view[0x726] = 0b01; // category bit (<< 23)
        view[0x720..0x722].copy_from_slice(&0x0003u16.to_le_bytes()); // layer (<< 12)
        view[0x722] = 4; // required bit (1 << 4)

        let good_f0 = 1u32 << 23;
        let good_f1 = 0x8000_0000u32 | (1u32 << 12) | (1u32 << 4);
        let mut expected_kept = Vec::new();
        for i in 0..count {
            src.handles[i] = 0x1000 + i as u64;
            src.ids[i] = 500 + i as u32;
            src.distances[i] = 900 + i as u32;
            src.extra[i] = 700 + i as u32;
            for f in 2..10 {
                src.fields[f][i] = (f as u32) * 100 + i as u32;
            }
            // Make block 0..8 all visible (tests `dense`), block 8..16 sparse (`pack`),
            // block 16..20 tail with one already hidden & one rejected.
            let (pre_hidden, reject) = match i {
                0..=7 => (false, false),
                8 | 10 | 13 => (false, false),
                9 | 14 => (true, false),
                11 | 12 | 15 => (false, true),
                16 | 19 => (false, false),
                17 => (true, false),
                _ => (false, true),
            };
            src.hidden[i] = if pre_hidden { view_bit } else { 0 };
            src.fields[0][i] = good_f0;
            src.fields[1][i] = if reject { good_f1 & !0x8000_0000 } else { good_f1 };
            if !pre_hidden && !reject {
                expected_kept.push(i);
            }
        }

        let mut src_obj = src.as_objects();
        let mut dst_obj = dst.as_objects();
        let kept = unsafe { select::<true>(&mut dst_obj, &mut src_obj, count as u32, view.as_ptr()) }
            as usize;

        assert_eq!(kept, expected_kept.len());
        for (out_i, &orig_i) in expected_kept.iter().enumerate() {
            assert_eq!(dst.indices[out_i], orig_i as i32);
            assert_eq!(dst.handles[out_i], src.handles[orig_i]);
            assert_eq!(dst.ids[out_i], src.ids[orig_i]);
            assert_eq!(dst.distances[out_i], src.distances[orig_i]);
            assert_eq!(dst.extra[out_i], src.extra[orig_i]);
            assert_eq!(dst.flags[out_i], 0);
            assert_eq!(dst.hits[out_i], 0);
        }
        // Rejected open items should now have `view_bit` marked in `src.hidden`.
        for idx in [11, 12, 15, 18] {
            assert_ne!(src.hidden[idx] & view_bit, 0);
        }

        // Test scatter: contiguous first 8 + non-contiguous remainder.
        for out_i in 0..kept {
            dst.flags[out_i] = 1u32 << (out_i % 16);
            dst.hits[out_i] = 0x100 + out_i as u64;
            dst.hidden[out_i] = 0x8000;
        }
        src.flags.fill(0);
        src.hits.fill(0);
        unsafe { scatter(&mut src_obj, &dst_obj, kept) };
        for (out_i, &orig_i) in expected_kept.iter().enumerate() {
            assert_eq!(src.flags[orig_i], 1u32 << (out_i % 16));
            assert_eq!(src.hits[orig_i], 0x100 + out_i as u64);
            assert_ne!(src.hidden[orig_i] & 0x8000, 0);
        }
    }

    #[test]
    fn visibility_loop_stubs_decode_and_land_at_expected_ends() {
        let base = 0x1_4000_0000usize;
        let stubs = build_stubs(base);
        let ends = [
            base + SELECT_WITH_HANDLES_END,
            base + SELECT_NO_HANDLES_END,
            base + SCATTER_END,
        ];
        for ((at, bytes), end) in stubs.into_iter().zip(ends) {
            assert!(bytes.len() <= end - at);
            let mut dec = Decoder::with_ip(64, &bytes, at as u64, DecoderOptions::NONE);
            let mut last = None;
            while dec.can_decode() {
                let ins = dec.decode();
                assert!(!ins.is_invalid());
                last = Some(ins);
            }
            let jmp = last.unwrap();
            assert_eq!(jmp.mnemonic(), Mnemonic::Jmp);
            assert_eq!(jmp.near_branch_target() as usize, end);
        }
    }
}
