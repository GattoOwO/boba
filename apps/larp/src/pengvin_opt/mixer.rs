//! Ported from PengVIn `apps/pengvin/src/title/mixer.rs`
//! (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, commit `d3d6687c`, GPL-3.0-or-later).
//!
//! AVX2+FMA audio/DSP mixer detours for the retail `1.0.2.1` executable:
//! - `0x4d9_f6c0` (`clear`): cached AVX2 zeroing replacing non-temporal `vmovntps`.
//! - `0x4da_09d0` (`place`): 8-wide AVX2+FMA 3D speaker-triangle gain solver.
//! - `0x4da_0750` (`spread`): vectorized multi-source speaker gain accumulation.
//! - `0x4dc_d7d0` (`band`): 4-way pipelined AVX2+FMA biquad IIR filter.

use std::arch::x86_64::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static CLEAR: AtomicUsize = AtomicUsize::new(0);
static PLACE: AtomicUsize = AtomicUsize::new(0);
static SPREAD: AtomicUsize = AtomicUsize::new(0);
static BAND: AtomicUsize = AtomicUsize::new(0);

const SAMPLES: usize = 256;
const LEAST: f32 = -f32::MAX;

type Place = unsafe extern "win64" fn(u32, *const __m128, usize, *mut __m128) -> u32;

type Spread = unsafe extern "win64" fn(
    u32,
    *const __m128,
    *const f32,
    u32,
    usize,
    *mut f32,
    *const u32,
    *const __m128,
);

struct Hook {
    name: &'static str,
    at: usize,
    head: &'static [u8],
    displaced: usize,
    with: usize,
    original: &'static AtomicUsize,
}

#[target_feature(enable = "avx2")]
unsafe extern "win64" fn clear(to: usize) {
    unsafe {
        let zero = _mm256_setzero_ps();
        for i in 0..SAMPLES / 8 {
            _mm256_store_ps((to + 32 * i) as *mut f32, zero);
        }
    }
}

#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn eight(row: usize) -> [__m256; 3] {
    unsafe {
        let two = |i: usize| {
            _mm256_insertf128_ps::<1>(
                _mm256_castps128_ps256(_mm_loadu_ps((row + 48 * i) as *const f32)),
                _mm_loadu_ps((row + 48 * (i + 4)) as *const f32),
            )
        };
        let (a, b, c, d) = (two(0), two(1), two(2), two(3));
        let (ab, cd) = (_mm256_unpacklo_ps(a, b), _mm256_unpacklo_ps(c, d));
        [
            _mm256_shuffle_ps::<0x44>(ab, cd),
            _mm256_shuffle_ps::<0xee>(ab, cd),
            _mm256_shuffle_ps::<0x44>(_mm256_unpackhi_ps(a, b), _mm256_unpackhi_ps(c, d)),
        ]
    }
}

#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn one(at: usize, to: __m128) -> __m128 {
    unsafe {
        let row = |i: usize| _mm_load_ps((at + 16 * i) as *const f32);
        let none = _mm_setzero_ps();
        let (r0, r1, r2) = (row(0), row(1), row(2));
        let (near, middle) = (_mm_unpacklo_ps(r0, r2), _mm_unpacklo_ps(r1, none));
        let far = _mm_unpacklo_ps(_mm_unpackhi_ps(r0, r2), _mm_unpackhi_ps(r1, none));
        let x = _mm_mul_ps(
            _mm_shuffle_ps::<0x00>(to, to),
            _mm_unpacklo_ps(near, middle),
        );
        let y = _mm_fmadd_ps(
            _mm_shuffle_ps::<0x55>(to, to),
            _mm_unpackhi_ps(near, middle),
            x,
        );
        _mm_fmadd_ps(_mm_shuffle_ps::<0xaa>(to, to), far, y)
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe extern "win64" fn place(
    mode: u32,
    to: *const __m128,
    layout: usize,
    gains: *mut __m128,
) -> u32 {
    unsafe { nearest(mode, to, layout, gains) }
}

#[target_feature(enable = "avx2,fma")]
unsafe extern "win64" fn spread(
    mode: u32,
    to: *const __m128,
    weights: *const f32,
    count: u32,
    speakers: usize,
    out: *mut f32,
    known: *const u32,
    known_gains: *const __m128,
) {
    unsafe {
        if count == 0 {
            let original: Spread = std::mem::transmute(SPREAD.load(Ordering::Acquire));
            return original(mode, to, weights, count, speakers, out, known, known_gains);
        }
        let (none, one, half) = (_mm_setzero_ps(), _mm_set1_ps(1.0), _mm_set1_ps(-0.5));
        let least = _mm_set1_ps(f32::MIN_POSITIVE);
        let among = _mm_set1_ps(count as f32);
        let rough = _mm_rcp_ps(among);
        let share = _mm_fmadd_ps(rough, _mm_or_ps(among, _mm_set1_ps(-0.0)), one);
        let share = _mm_fmadd_ps(share, rough, rough);
        let some = _mm_cmpneq_ps(among, none);
        let names = ((speakers + 8) as *const *const u16).read();
        let mut gains = none;
        for i in 0..count as usize {
            let set = if known.is_null() || known_gains.is_null() {
                nearest(mode, to.add(i), speakers + 0x20, &mut gains as *mut __m128)
            } else {
                gains = known_gains.add(i).read();
                known.add(i).read()
            };
            if set == u32::MAX {
                continue;
            }
            let weight = if weights.is_null() {
                1.0
            } else {
                weights.add(i).read()
            };
            let name = |k: u32| usize::from(names.add(set.wrapping_add(k) as usize).read());
            let to = [name(0), name(1), name(2)];
            let squares = _mm_blend_ps::<8>(_mm_mul_ps(gains, gains), none);
            let squares = _mm_hadd_ps(squares, squares);
            let sum = _mm_hadd_ps(squares, squares);
            let rough = _mm_rsqrt_ps(sum);
            let fix = _mm_fmsub_ps(half, _mm_mul_ps(_mm_mul_ps(rough, rough), sum), half);
            let root = _mm_mul_ps(_mm_fmadd_ps(fix, rough, rough), sum);
            let root = _mm_and_ps(_mm_cmple_ps(least, sum), root);
            let rough = _mm_rcp_ps(root);
            let inverse = _mm_fnmadd_ps(_mm_fmsub_ps(root, rough, one), rough, rough);
            let level = _mm_and_ps(_mm_cmpneq_ps(root, none), _mm_mul_ps(inverse, gains));
            let level = _mm_and_ps(some, _mm_mul_ps(share, level));
            let level = _mm_mul_ps(level, _mm_set1_ps(weight));
            let mut parts = [0f32; 4];
            _mm_storeu_ps(parts.as_mut_ptr(), level);
            for (at, part) in to.into_iter().zip(parts) {
                *out.add(at) += part;
            }
        }
    }
}

#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn nearest(mode: u32, to: *const __m128, layout: usize, gains: *mut __m128) -> u32 {
    unsafe {
        if mode & !2 != 0 {
            let original: Place = std::mem::transmute(PLACE.load(Ordering::Acquire));
            return original(mode, to, layout, gains);
        }
        let direction = to.read();
        let still = _mm_mul_ps(direction, _mm_setzero_ps());
        if _mm_movemask_ps(_mm_cmpunord_ps(still, still)) != 0 {
            let original: Place = std::mem::transmute(PLACE.load(Ordering::Acquire));
            return original(mode, to, layout, gains);
        }
        gains.write(_mm_setzero_ps());
        let count = ((layout + 4) as *const i32).read();
        if count <= 0 {
            return u32::MAX;
        }
        let count = count as usize;
        let sets = ((layout + 8) as *const usize).read();
        let (x, y, z) = (
            _mm256_broadcastss_ps(direction),
            _mm256_broadcastss_ps(_mm_shuffle_ps::<0x55>(direction, direction)),
            _mm256_broadcastss_ps(_mm_shuffle_ps::<0xaa>(direction, direction)),
        );
        let none = _mm256_setzero_ps();
        let (mut best, mut least, mut below) = (usize::MAX, LEAST, 3);
        let mut i = 0;
        while i + 8 <= count {
            let gain = |k: usize| {
                let [a, b, c] = eight(sets + 48 * i + 16 * k);
                _mm256_fmadd_ps(z, c, _mm256_fmadd_ps(y, b, _mm256_mul_ps(x, a)))
            };
            let g = [gain(0), gain(1), gain(2)];
            let lowest = _mm256_min_ps(_mm256_min_ps(g[0], g[1]), g[2]);
            let mut better =
                _mm256_movemask_ps(_mm256_cmp_ps::<_CMP_LT_OS>(_mm256_set1_ps(least), lowest))
                    as u32;
            if better != 0 {
                let mut low = [0f32; 8];
                _mm256_storeu_ps(low.as_mut_ptr(), lowest);
                let under = g.map(|g| {
                    _mm256_movemask_ps(_mm256_and_ps(g, _mm256_cmp_ps::<_CMP_NEQ_UQ>(g, none)))
                        as u32
                });
                while better != 0 {
                    let k = better.trailing_zeros();
                    better &= better - 1;
                    let count = under.iter().map(|mask| mask >> k & 1).sum::<u32>();
                    if least < low[k as usize] && count <= below {
                        (best, least, below) = (i + k as usize, low[k as usize], count);
                    }
                }
            }
            i += 8;
        }
        for i in i..count {
            let g = one(sets + 48 * i, direction);
            let lowest = _mm_cvtss_f32(_mm_min_ss(
                _mm_min_ss(g, _mm_shuffle_ps::<0x55>(g, g)),
                _mm_shuffle_ps::<0xaa>(g, g),
            ));
            if least < lowest {
                let under =
                    _mm_movemask_ps(_mm_and_ps(g, _mm_cmpneq_ps(g, _mm_setzero_ps()))).count_ones();
                if under <= below {
                    (best, least, below) = (i, lowest, under);
                }
            }
        }
        if best == usize::MAX {
            return u32::MAX;
        }
        gains.write(one(sets + 48 * best, direction));
        best as u32 * 3
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe extern "win64" fn band(
    samples: *mut __m128,
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    state: *mut __m128,
) {
    unsafe {
        let (once, twice) = (_mm256_set1_ps(-a1), _mm256_set1_ps(-a2));
        let r0 = _mm256_setr_ps(0.0, 0.0, 0.0, b0, b1, b2, -a1, -a2);
        let r1 = _mm256_fmadd_ps(
            r0,
            once,
            _mm256_setr_ps(0.0, 0.0, b0, b1, b2, 0.0, -a2, 0.0),
        );
        let r2 = _mm256_fmadd_ps(
            r1,
            once,
            _mm256_setr_ps(0.0, b0, b1, b2, 0.0, 0.0, 0.0, 0.0),
        );
        let r2 = _mm256_fmadd_ps(r0, twice, r2);
        let r3 = _mm256_fmadd_ps(
            r2,
            once,
            _mm256_setr_ps(b0, b1, b2, 0.0, 0.0, 0.0, 0.0, 0.0),
        );
        let r3 = _mm256_fmadd_ps(r1, twice, r3);
        let (low, high) = (_mm256_unpacklo_ps(r0, r1), _mm256_unpackhi_ps(r0, r1));
        let (low_after, high_after) = (_mm256_unpacklo_ps(r2, r3), _mm256_unpackhi_ps(r2, r3));
        let pairs = [
            _mm256_shuffle_ps::<0x44>(low, low_after),
            _mm256_shuffle_ps::<0xee>(low, low_after),
            _mm256_shuffle_ps::<0x44>(high, high_after),
            _mm256_shuffle_ps::<0xee>(high, high_after),
        ];
        let [k0, k1, k2, k3] = pairs.map(|pair| _mm256_castps256_ps128(pair));
        let [k4, k5, k6, k7] = pairs.map(|pair| _mm256_extractf128_ps::<1>(pair));
        let held = state.read();
        let mut y3 = _mm_shuffle_ps::<0x00>(held, held);
        let mut y2 = _mm_shuffle_ps::<0x55>(held, held);
        let mut x3 = _mm_shuffle_ps::<0xaa>(held, held);
        let mut x2 = _mm_shuffle_ps::<0xff>(held, held);
        let (mut x, mut y) = (_mm_setzero_ps(), _mm_setzero_ps());
        for i in 0..SAMPLES / 4 {
            let near = _mm_fmadd_ps(k6, y3, _mm_mul_ps(x3, k4));
            let far = _mm_fmadd_ps(k7, y2, _mm_mul_ps(x2, k5));
            x = samples.add(i).read();
            x3 = _mm_shuffle_ps::<0xff>(x, x);
            x2 = _mm_shuffle_ps::<0xaa>(x, x);
            let near = _mm_fmadd_ps(x3, k0, near);
            let far = _mm_fmadd_ps(x2, k1, far);
            let near = _mm_fmadd_ps(k2, _mm_shuffle_ps::<0x55>(x, x), near);
            let far = _mm_fmadd_ps(k3, _mm_shuffle_ps::<0x00>(x, x), far);
            y = _mm_add_ps(far, near);
            samples.add(i).write(y);
            y3 = _mm_shuffle_ps::<0xff>(y, y);
            y2 = _mm_shuffle_ps::<0xaa>(y, y);
        }
        state.write(_mm_shuffle_ps::<0xbb>(y, x));
    }
}

pub(super) unsafe fn install(base: usize) {
    if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("fma") {
        tracing::info!("pengvin_opt::mixer: skipped (CPU lacks AVX2+FMA)");
        return;
    }
    let hooks = [
        Hook {
            name: "audio clears",
            at: 0x4d9_f6c0,
            head: &[
                0xc5, 0xf8, 0x57, 0xc0, 0xc5, 0xfc, 0x2b, 0x01, 0xc5, 0xfc, 0x2b, 0x41, 0x20, 0xc5,
                0xfc, 0x2b, 0x41, 0x40, 0xc5, 0xfc, 0x2b, 0x41, 0x60,
            ],
            displaced: 8,
            with: clear as *const () as usize,
            original: &CLEAR,
        },
        Hook {
            name: "speaker gains",
            at: 0x4da_09d0,
            head: &[0x56, 0x57, 0x48, 0x83, 0xec, 0x68],
            displaced: 6,
            with: place as *const () as usize,
            original: &PLACE,
        },
        Hook {
            name: "speaker levels",
            at: 0x4da_0750,
            head: &[
                0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81,
                0xec, 0xc8,
            ],
            displaced: 6,
            with: spread as *const () as usize,
            original: &SPREAD,
        },
        Hook {
            name: "audio bands",
            at: 0x4dc_d7d0,
            head: &[
                0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xb8, 0x05, 0x00, 0x00, 0x48, 0x8d, 0xac,
                0x24, 0x80, 0x00, 0x00, 0x00,
            ],
            displaced: 11,
            with: band as *const () as usize,
            original: &BAND,
        },
    ];
    let mut installed = 0usize;
    for hook in &hooks {
        let target = base + hook.at;
        // SAFETY: verified retail image bounds before title execution.
        let found = unsafe { std::slice::from_raw_parts(target as *const u8, hook.head.len()) };
        if found != hook.head {
            tracing::warn!(name = hook.name, "pengvin_opt::mixer: keeping title mixer");
            continue;
        }
        // SAFETY: full prologue verified; `displaced` covers whole instructions with no RIP-rel ops.
        match unsafe {
            larp_loader::detour(
                target,
                &hook.head[..hook.displaced],
                &[],
                hook.with,
                hook.original,
            )
        } {
            Ok(()) => installed += 1,
            Err(error) => {
                tracing::warn!(%error, name = hook.name, "pengvin_opt::mixer: keeping title mixer");
            }
        }
    }
    if installed > 0 {
        tracing::info!(
            hooks = installed,
            "pengvin_opt::mixer: AVX2+FMA audio mixer active"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C, align(32))]
    struct AlignedBuf([f32; SAMPLES]);

    #[repr(C, align(16))]
    struct AlignedVec4([f32; 4]);

    #[repr(C, align(16))]
    struct AlignedMat3x4([[f32; 4]; 3]);

    #[repr(C)]
    struct MockLayout {
        _pad: u32,
        count: i32,
        sets: usize,
    }

    #[test]
    fn clear_zeroes_all_256_samples() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut buf = AlignedBuf([42.0; SAMPLES]);
        unsafe { clear(buf.0.as_mut_ptr() as usize) };
        assert!(buf.0.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn band_matches_scalar_direct_form_i_across_two_blocks() {
        if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("fma") {
            return;
        }
        let (b0, b1, b2, a1, a2) = (0.067455f32, 0.134911f32, 0.067455f32, -1.14298f32, 0.412802f32);
        let mut scalar_y1 = 0.25f32;
        let mut scalar_y2 = -0.15f32;
        let mut scalar_x1 = 0.5f32;
        let mut scalar_x2 = -0.35f32;

        let mut simd_state = AlignedVec4([scalar_y1, scalar_y2, scalar_x1, scalar_x2]);

        for block in 0..2 {
            let mut scalar = [0.0f32; SAMPLES];
            let mut simd = AlignedBuf([0.0; SAMPLES]);
            for i in 0..SAMPLES {
                let t = (block * SAMPLES + i) as f32;
                let v = (t * 0.13).sin() + 0.4 * (t * 0.37).cos();
                scalar[i] = v;
                simd.0[i] = v;
            }
            for x in &mut scalar {
                let xi = *x;
                let yi = b0 * xi + b1 * scalar_x1 + b2 * scalar_x2 - a1 * scalar_y1 - a2 * scalar_y2;
                scalar_x2 = scalar_x1;
                scalar_x1 = xi;
                scalar_y2 = scalar_y1;
                scalar_y1 = yi;
                *x = yi;
            }
            unsafe {
                band(
                    simd.0.as_mut_ptr().cast(),
                    b0,
                    b1,
                    b2,
                    a1,
                    a2,
                    simd_state.0.as_mut_ptr().cast(),
                );
            }
            for i in 0..SAMPLES {
                assert!(
                    (simd.0[i] - scalar[i]).abs() < 1e-5,
                    "block {block} sample {i}: simd={} scalar={}",
                    simd.0[i],
                    scalar[i]
                );
            }
            assert!((simd_state.0[0] - scalar_y1).abs() < 1e-5);
            assert!((simd_state.0[1] - scalar_y2).abs() < 1e-5);
            assert!((simd_state.0[2] - scalar_x1).abs() < 1e-5);
            assert!((simd_state.0[3] - scalar_x2).abs() < 1e-5);
        }
    }

    #[test]
    fn nearest_matches_scalar_across_avx2_and_tail_triangles() {
        if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("fma") {
            return;
        }
        // 11 triangles -> 8 in AVX2 loop + 3 in SSE tail.
        let mut sets: Vec<AlignedMat3x4> = (0..11)
            .map(|i| {
                let f = i as f32 * 0.17;
                AlignedMat3x4([
                    [f.cos() - 0.2, f.sin(), 0.3, 0.0],
                    [-0.4, (f + 1.0).cos(), (f + 0.5).sin(), 0.0],
                    [0.2, -0.1, (f + 2.0).cos() + 0.4, 0.0],
                ])
            })
            .collect();
        // Make triangle 9 clearly positive for direction (0.5, 0.6, 0.7).
        sets[9] = AlignedMat3x4([
            [1.2, 0.1, 0.1, 0.0],
            [0.1, 1.3, 0.1, 0.0],
            [0.1, 0.1, 1.4, 0.0],
        ]);
        let layout = MockLayout {
            _pad: 0,
            count: sets.len() as i32,
            sets: sets.as_ptr() as usize,
        };
        let dir = AlignedVec4([0.5, 0.6, 0.7, 0.0]);
        let mut out_gains = AlignedVec4([0.0; 4]);
        let idx = unsafe {
            nearest(
                0,
                dir.0.as_ptr().cast(),
                (&layout as *const MockLayout) as usize,
                out_gains.0.as_mut_ptr().cast(),
            )
        };
        assert_eq!(idx, 9 * 3);
        let exp0 = 1.2 * 0.5 + 0.1 * 0.6 + 0.1 * 0.7;
        let exp1 = 0.1 * 0.5 + 1.3 * 0.6 + 0.1 * 0.7;
        let exp2 = 0.1 * 0.5 + 0.1 * 0.6 + 1.4 * 0.7;
        assert!((out_gains.0[0] - exp0).abs() < 1e-5);
        assert!((out_gains.0[1] - exp1).abs() < 1e-5);
        assert!((out_gains.0[2] - exp2).abs() < 1e-5);
    }
}
