//! The console's audio DSP (`chad.dll`): streams that convolve blocks of
//! float samples with an impulse response (reverb), or run other block
//! transforms, on a coprocessor.
//!
//! A title connects once with a memory block for the DSP, activates
//! streams, and submits one command per block (gains, an input and an
//! output buffer). Activation hands back a status block whose second word is
//! the ticket of the last completed command and whose fourth is its result;
//! the title checks it one block later and treats a late command as an
//! overrun. Supported convolutions run on dedicated workers by default.
//!
//! Mono convolutions of 1024-frame blocks are computed on the CPU ([`conv`]):
//! the only streams the title activates (one wet-only convolution on each
//! channel of its two reverb submixes; four 256-frame mixer blocks make one
//! command, gains 1 and 1). The impulse response is
//! the title's wave asset as stored, in the coprocessor's own layout:
//! 2048-float partitions of interleaved complex bins (a last partition
//! starting with the word 0xFFFFACE1 is a marker, not response), convolved
//! with a ring of the input blocks' spectra. The title's code computes no
//! transform, so the layout is read off the assets, not off the code.
// shortcut: stereo and 512-frame convolutions, and the other block
// transforms, are not computed (the title activates none); their outputs
// are zeros.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use super::apu::workers::{Pool, Workers};
use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;
const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;

const CONVOLUTION: u32 = 1;
/// Option bits that need a stereo stream, and one convolution refuses.
const STEREO_OPTIONS: u32 = 2 | 8;
const NOT_FOR_CONVOLUTION: u32 = 4;

/// Active stream count and whether `XDspDisconnect` has been called while
/// streams were still live, so the last `XDspDeactivate` frees the connection.
#[derive(Default)]
struct DspState {
    active: u32,
    disconnected: bool,
}

pub struct Dsp {
    max_streams: u32,
    state: Mutex<DspState>,
}

/// What activation describes.
#[repr(C, packed)]
pub struct StreamDesc {
    kind: u32,
    options: u32,
    frames: u32,
    channels: u32,
    ir_floats: u32,
    ir: *const f32,
}

/// The status block a stream's owner polls.
#[repr(C)]
pub struct Status {
    submitted: u32,
    completed: u32,
    reserved: u32,
    result: HRESULT,
}

pub struct Stream {
    dsp: *mut Dsp,
    frames: u32,
    channels: u32,
    status: Box<UnsafeCell<Status>>,
    id: u32,
    asynchronous: bool,
    blocks: Blocks,
    /// A mono convolution of 1024-frame blocks, computed here ([`conv`]);
    /// `None` for every other stream, whose output is silence.
    conv: Mutex<Option<conv::Convolver>>,
}

const MAX_IN_FLIGHT: u32 = 2;
static LATE: AtomicU64 = AtomicU64::new(0);
static FULL: AtomicU64 = AtomicU64::new(0);

/// The mixer must let the worker run when both slots are occupied. Share
/// the buffer pool's lock so checking capacity and parking cannot miss a
/// completion. The worker never holds this lock while convolving.
#[derive(Default)]
struct Blocks {
    state: Mutex<BlockState>,
    completed: Condvar,
}

#[derive(Default)]
struct BlockState {
    in_flight: u32,
    waiters: u32,
    spare: Option<Vec<f32>>,
}

impl Blocks {
    fn reserve(&self, copy: bool, ticket: u32) -> Option<Vec<f32>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let full = state.in_flight >= MAX_IN_FLIGHT;
        if full {
            state.waiters += 1;
            state = self
                .completed
                .wait_while(state, |s| s.in_flight >= MAX_IN_FLIGHT)
                .unwrap_or_else(|e| e.into_inner());
            state.waiters -= 1;
        }
        let late = state.in_flight != 0;
        state.in_flight += 1;
        let input = copy.then(|| state.spare.take().unwrap_or_default());
        drop(state);
        if full && FULL.fetch_add(1, Ordering::Relaxed) == 0 {
            tracing::warn!(
                "audio DSP: a block waited for room, {MAX_IN_FLIGHT} of its stream's blocks still in flight (said once)"
            );
        }
        if late && LATE.fetch_add(1, Ordering::Relaxed) < 5 {
            tracing::debug!(
                ticket,
                "audio DSP: block reserved while previous block still running"
            );
        }
        input
    }

    /// Last access to the stream. Notify under the lock so teardown cannot
    /// free the condition variable before this worker has finished using it.
    fn complete(&self, input: Option<Vec<f32>>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.spare.is_none() {
            state.spare = input;
        }
        state.in_flight -= 1;
        if state.waiters != 0 {
            self.completed.notify_all();
        }
    }

    fn drain(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.in_flight == 0 {
            return;
        }
        state.waiters += 1;
        let (mut state, timeout) = self
            .completed
            .wait_timeout_while(state, Duration::from_secs(5), |s| s.in_flight != 0)
            .unwrap_or_else(|e| e.into_inner());
        if timeout.timed_out() {
            let left = state.in_flight;
            drop(state);
            tracing::error!(
                left,
                "audio DSP: deactivate still waiting after 5 s for worker threads to drain"
            );
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state = self
                .completed
                .wait_while(guard, |s| s.in_flight != 0)
                .unwrap_or_else(|e| e.into_inner());
        }
        state.waiters -= 1;
    }
}

fn asynchronous() -> bool {
    super::apu::asynchronous()
}

pub(crate) fn wait_until_none(count: &AtomicU32, what: &str) {
    let since = std::time::Instant::now();
    let mut said = false;
    while count.load(Ordering::Acquire) != 0 {
        if !said && since.elapsed() > std::time::Duration::from_secs(5) {
            said = true;
            tracing::error!(what, left = count.load(Ordering::Relaxed), "audio: still waiting after 5 s for worker threads to drain");
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

struct Job {
    stream: *const Stream,
    input: Option<Vec<f32>>,
    title_input: *const f32,
    gains: [f32; 2],
    output: *mut f32,
    ticket: u32,
}

// SAFETY: stream outlives its blocks (deactivation drains `in_flight`), and
// `output` is the title's buffer for this block.
unsafe impl Send for Job {}

fn workers() -> &'static Workers<Job> {
    static WORKERS: OnceLock<Workers<Job>> = OnceLock::new();
    WORKERS.get_or_init(|| Workers::new(Pool::Dsp, run))
}

/// CPU convolution of mono 1024-frame blocks with a partitioned
/// frequency-domain impulse response.
///
/// Implements two mathematically equivalent engines (both matching the scalar
/// Xbox CHAD reference to `< 1e-5` with zero added latency):
/// - **Stage 1A (Uniform)**: radix-4 AVX2+FMA `Rfft`, 32-bin 64 B-aligned
///   L1d-tiled `FreqTile` complex MAC, fused AVX2 NaN/Inf sanitization +
///   exact silence skip, and `blake3`-keyed `Arc<Response>` deduplication.
/// - **Stage 1B (Gardner NUPC)**: for genuine overlap-consistent CHAD impulse
///   responses longer than `NUPC_MIN_PARTITIONS` (16), reconstructs the
///   time-domain IR at activation and re-partitions into zero-latency
///   geometric tiers (`4 × 1024` + `4..8 × 4096` + `K × 16384`) with
///   deadline-spread scheduling, plus exact Nyquist-drop and final-partition
///   parity so outputs match the scalar CHAD reference across all inputs.
///
/// Provenance: radix-4 AVX2+FMA `Rfft`, 32-bin L1d-tiled `FreqTile` MAC,
/// `is_all_zero_avx2`, and `Arc<Response>` deduplication design adapted from
/// PengVIn (`pengvin-hle::modules::dsp::convolve`, GPL-3.0).
pub mod conv {
    use std::ops::Range;
    use std::sync::{Arc, Mutex, OnceLock, Weak};

    /// Frames in one block.
    pub const BLOCK: usize = 1024;
    /// The transform's size, and the floats in one impulse response
    /// partition (bins 0..1024, interleaved re/im).
    const N: usize = 2 * BLOCK;
    /// The first word of a trailing partition that is not response.
    const MARKER: u32 = 0xFFFF_ACE1;

    /// Bins of one frequency tile (256 B = 4 cache lines, 64 B aligned).
    const TILE_BINS: usize = 32;
    const T0_TILES: usize = BLOCK / TILE_BINS;

    /// Minimum partition count to activate Stage 1B Gardner NUPC. Below 48
    /// partitions, Stage 1A uniform tiled AVX2+FMA is faster and smaller.
    const NUPC_MIN_PARTITIONS: usize = 48;
    /// Tier 0: 4 × 1024 = 4,096 samples (0–85 ms).
    const TIER0_PARTS: usize = 4;
    /// Tier 1 block size: 4,096 samples (4 blocks).
    const TIER1_BLOCK: usize = 4 * BLOCK;
    const TIER1_TILES: usize = TIER1_BLOCK / TILE_BINS;
    /// Tier 1 partition count when Tier 2 is present (4 × 4,096 = 16,384 samples).
    const TIER1_PARTS_3TIER: usize = 4;
    /// Above 36 × 1024 samples, add Tier 2 (16,384-sample tail partitions).
    const TIER2_THRESHOLD_SAMPLES: usize = 36 * BLOCK;
    /// Tier 2 block size: 16,384 samples (16 blocks).
    const TIER2_BLOCK: usize = 16 * BLOCK;
    const TIER2_TILES: usize = TIER2_BLOCK / TILE_BINS;

    /// AVX2+FMA acceleration is enabled by default whenever the CPU supports
    /// both extensions. Setting `LARP_DSP_FMA=0` or `LARP_DSP_SIMD=0` (or
    /// `off`/`false`/`no`) forces the portable scalar fallback path.
    fn simd_enabled() -> bool {
        #[cfg(target_arch = "x86_64")]
        {
            static ON: OnceLock<bool> = OnceLock::new();
            *ON.get_or_init(|| {
                let disabled = ["LARP_DSP_FMA", "LARP_DSP_SIMD"].into_iter().any(|var| {
                    std::env::var(var).ok().is_some_and(|v| {
                        matches!(
                            v.trim().to_ascii_lowercase().as_str(),
                            "0" | "off" | "false" | "no"
                        )
                    })
                });
                let supported = std::arch::is_x86_feature_detected!("avx2")
                    && std::arch::is_x86_feature_detected!("fma");
                let on = !disabled && supported;
                if disabled {
                    tracing::info!("audio DSP: AVX2+FMA disabled via LARP_DSP_FMA=0 / LARP_DSP_SIMD=0; using scalar fallback");
                }
                on
            })
        }
        #[cfg(not(target_arch = "x86_64"))]
        false
    }

    struct StageTwiddles {
        stride: usize,
        w1_re: Vec<f32>,
        w1_im: Vec<f32>,
        w2_re: Vec<f32>,
        w2_im: Vec<f32>,
        w3_re: Vec<f32>,
        w3_im: Vec<f32>,
    }

    struct Fft {
        n: usize,
        first_radix2: bool,
        perm: Vec<u32>,
        inv_perm: Vec<u32>,
        stages: Vec<StageTwiddles>,
    }

    impl Fft {
        fn new(n: usize) -> Self {
            assert!(n.is_power_of_two() && n >= 2);
            let log2 = n.trailing_zeros() as usize;
            let first_radix2 = (log2 & 1) == 1;
            let mut radices = Vec::new();
            if first_radix2 {
                radices.push(2usize);
            }
            radices.extend(std::iter::repeat_n(4usize, log2 / 2));

            let mut perm = vec![0u32; n];
            let mut inv_perm = vec![0u32; n];
            for (dst, entry) in perm.iter_mut().enumerate() {
                let mut idx = dst;
                let mut src = 0usize;
                for &r in &radices {
                    src = src * r + (idx % r);
                    idx /= r;
                }
                *entry = src as u32;
                inv_perm[src] = dst as u32;
            }

            let mut stages = Vec::new();
            let mut stride = if first_radix2 { 2 } else { 1 };
            while stride * 4 <= n {
                let m = stride * 4;
                let mut w1_re = Vec::with_capacity(stride);
                let mut w1_im = Vec::with_capacity(stride);
                let mut w2_re = Vec::with_capacity(stride);
                let mut w2_im = Vec::with_capacity(stride);
                let mut w3_re = Vec::with_capacity(stride);
                let mut w3_im = Vec::with_capacity(stride);
                for k in 0..stride {
                    let a1 = -2.0 * std::f64::consts::PI * k as f64 / m as f64;
                    let a2 = 2.0 * a1;
                    let a3 = 3.0 * a1;
                    w1_re.push(a1.cos() as f32);
                    w1_im.push(a1.sin() as f32);
                    w2_re.push(a2.cos() as f32);
                    w2_im.push(a2.sin() as f32);
                    w3_re.push(a3.cos() as f32);
                    w3_im.push(a3.sin() as f32);
                }
                stages.push(StageTwiddles {
                    stride,
                    w1_re,
                    w1_im,
                    w2_re,
                    w2_im,
                    w3_re,
                    w3_im,
                });
                stride *= 4;
            }

            Self {
                n,
                first_radix2,
                perm,
                inv_perm,
                stages,
            }
        }

        /// Runs radix-4 (and optional initial radix-2) butterflies in place
        /// assuming `(re, im)` is already in `self.perm` order.
        #[inline]
        fn run_permuted(&self, re: &mut [f32], im: &mut [f32], inverse: bool, simd: bool) {
            let n = self.n;
            debug_assert!(re.len() == n && im.len() == n);

            if self.first_radix2 {
                let mut i = 0;
                while i < n {
                    let (ar, ai) = (re[i], im[i]);
                    let (br, bi) = (re[i + 1], im[i + 1]);
                    re[i] = ar + br;
                    im[i] = ai + bi;
                    re[i + 1] = ar - br;
                    im[i + 1] = ai - bi;
                    i += 2;
                }
            }

            for stage in &self.stages {
                let stride = stage.stride;
                if stride == 1 {
                    if inverse {
                        let mut i = 0;
                        while i < n {
                            let (r0, i0) = (re[i], im[i]);
                            let (r1, i1) = (re[i + 1], im[i + 1]);
                            let (r2, i2) = (re[i + 2], im[i + 2]);
                            let (r3, i3) = (re[i + 3], im[i + 3]);
                            let (u0r, u0i) = (r0 + r2, i0 + i2);
                            let (u1r, u1i) = (r0 - r2, i0 - i2);
                            let (u2r, u2i) = (r1 + r3, i1 + i3);
                            let (u3r, u3i) = (r1 - r3, i1 - i3);
                            re[i] = u0r + u2r;
                            im[i] = u0i + u2i;
                            re[i + 2] = u0r - u2r;
                            im[i + 2] = u0i - u2i;
                            re[i + 1] = u1r - u3i;
                            im[i + 1] = u1i + u3r;
                            re[i + 3] = u1r + u3i;
                            im[i + 3] = u1i - u3r;
                            i += 4;
                        }
                    } else {
                        let mut i = 0;
                        while i < n {
                            let (r0, i0) = (re[i], im[i]);
                            let (r1, i1) = (re[i + 1], im[i + 1]);
                            let (r2, i2) = (re[i + 2], im[i + 2]);
                            let (r3, i3) = (re[i + 3], im[i + 3]);
                            let (u0r, u0i) = (r0 + r2, i0 + i2);
                            let (u1r, u1i) = (r0 - r2, i0 - i2);
                            let (u2r, u2i) = (r1 + r3, i1 + i3);
                            let (u3r, u3i) = (r1 - r3, i1 - i3);
                            re[i] = u0r + u2r;
                            im[i] = u0i + u2i;
                            re[i + 2] = u0r - u2r;
                            im[i + 2] = u0i - u2i;
                            re[i + 1] = u1r + u3i;
                            im[i + 1] = u1i - u3r;
                            re[i + 3] = u1r - u3i;
                            im[i + 3] = u1i + u3r;
                            i += 4;
                        }
                    }
                    continue;
                }

                #[cfg(target_arch = "x86_64")]
                if simd {
                    if stride == 4 {
                        // SAFETY: `simd` is only true when AVX2 and FMA were detected.
                        unsafe { radix4_stage_avx2_s4(re, im, stage, inverse) };
                        continue;
                    }
                    if stride >= 8 {
                        // SAFETY: `simd` is only true when AVX2 and FMA were detected;
                        // `stride` is a power of two >= 8.
                        unsafe { radix4_stage_avx2(re, im, stage, inverse) };
                        continue;
                    }
                }
                let _ = simd;

                radix4_stage_scalar(re, im, stage, inverse);
            }
        }
    }

    #[inline]
    fn radix4_stage_scalar(re: &mut [f32], im: &mut [f32], stage: &StageTwiddles, inverse: bool) {
        let n = re.len();
        let s = stage.stride;
        let m = 4 * s;
        let sign = if inverse { -1.0f32 } else { 1.0f32 };
        let mut start = 0;
        while start < n {
            for k in 0..s {
                let (i0, i1, i2, i3) = (
                    start + k,
                    start + k + s,
                    start + k + 2 * s,
                    start + k + 3 * s,
                );
                let (t0r, t0i) = (re[i0], im[i0]);

                let (w1r, w1i) = (stage.w1_re[k], sign * stage.w1_im[k]);
                let (a1r, a1i) = (re[i1], im[i1]);
                let t1r = a1r * w1r - a1i * w1i;
                let t1i = a1r * w1i + a1i * w1r;

                let (w2r, w2i) = (stage.w2_re[k], sign * stage.w2_im[k]);
                let (a2r, a2i) = (re[i2], im[i2]);
                let t2r = a2r * w2r - a2i * w2i;
                let t2i = a2r * w2i + a2i * w2r;

                let (w3r, w3i) = (stage.w3_re[k], sign * stage.w3_im[k]);
                let (a3r, a3i) = (re[i3], im[i3]);
                let t3r = a3r * w3r - a3i * w3i;
                let t3i = a3r * w3i + a3i * w3r;

                let (u0r, u0i) = (t0r + t2r, t0i + t2i);
                let (u1r, u1i) = (t0r - t2r, t0i - t2i);
                let (u2r, u2i) = (t1r + t3r, t1i + t3i);
                let (u3r, u3i) = (t1r - t3r, t1i - t3i);

                re[i0] = u0r + u2r;
                im[i0] = u0i + u2i;
                re[i2] = u0r - u2r;
                im[i2] = u0i - u2i;
                if inverse {
                    re[i1] = u1r - u3i;
                    im[i1] = u1i + u3r;
                    re[i3] = u1r + u3i;
                    im[i3] = u1i - u3r;
                } else {
                    re[i1] = u1r + u3i;
                    im[i1] = u1i - u3r;
                    re[i3] = u1r - u3i;
                    im[i3] = u1i + u3r;
                }
            }
            start += m;
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn radix4_stage_avx2_s4(
        re: &mut [f32],
        im: &mut [f32],
        stage: &StageTwiddles,
        inverse: bool,
    ) {
        use std::arch::x86_64::*;

        let n = re.len();
        debug_assert!(stage.stride == 4 && n.is_multiple_of(16));
        let re_ptr = re.as_mut_ptr();
        let im_ptr = im.as_mut_ptr();
        let (w1r, w1i, w2r, w2i, w3r, w3i) = unsafe {
            (
                _mm_loadu_ps(stage.w1_re.as_ptr()),
                _mm_loadu_ps(stage.w1_im.as_ptr()),
                _mm_loadu_ps(stage.w2_re.as_ptr()),
                _mm_loadu_ps(stage.w2_im.as_ptr()),
                _mm_loadu_ps(stage.w3_re.as_ptr()),
                _mm_loadu_ps(stage.w3_im.as_ptr()),
            )
        };

        let mut start = 0;
        if inverse {
            while start < n {
                unsafe {
                    let t0r = _mm_loadu_ps(re_ptr.add(start));
                    let t0i = _mm_loadu_ps(im_ptr.add(start));
                    let a1r = _mm_loadu_ps(re_ptr.add(start + 4));
                    let a1i = _mm_loadu_ps(im_ptr.add(start + 4));
                    let t1r = _mm_fmadd_ps(a1r, w1r, _mm_mul_ps(a1i, w1i));
                    let t1i = _mm_fmsub_ps(a1i, w1r, _mm_mul_ps(a1r, w1i));

                    let a2r = _mm_loadu_ps(re_ptr.add(start + 8));
                    let a2i = _mm_loadu_ps(im_ptr.add(start + 8));
                    let t2r = _mm_fmadd_ps(a2r, w2r, _mm_mul_ps(a2i, w2i));
                    let t2i = _mm_fmsub_ps(a2i, w2r, _mm_mul_ps(a2r, w2i));

                    let a3r = _mm_loadu_ps(re_ptr.add(start + 12));
                    let a3i = _mm_loadu_ps(im_ptr.add(start + 12));
                    let t3r = _mm_fmadd_ps(a3r, w3r, _mm_mul_ps(a3i, w3i));
                    let t3i = _mm_fmsub_ps(a3i, w3r, _mm_mul_ps(a3r, w3i));

                    let u0r = _mm_add_ps(t0r, t2r);
                    let u0i = _mm_add_ps(t0i, t2i);
                    let u1r = _mm_sub_ps(t0r, t2r);
                    let u1i = _mm_sub_ps(t0i, t2i);
                    let u2r = _mm_add_ps(t1r, t3r);
                    let u2i = _mm_add_ps(t1i, t3i);
                    let u3r = _mm_sub_ps(t1r, t3r);
                    let u3i = _mm_sub_ps(t1i, t3i);

                    _mm_storeu_ps(re_ptr.add(start), _mm_add_ps(u0r, u2r));
                    _mm_storeu_ps(im_ptr.add(start), _mm_add_ps(u0i, u2i));
                    _mm_storeu_ps(re_ptr.add(start + 8), _mm_sub_ps(u0r, u2r));
                    _mm_storeu_ps(im_ptr.add(start + 8), _mm_sub_ps(u0i, u2i));
                    _mm_storeu_ps(re_ptr.add(start + 4), _mm_sub_ps(u1r, u3i));
                    _mm_storeu_ps(im_ptr.add(start + 4), _mm_add_ps(u1i, u3r));
                    _mm_storeu_ps(re_ptr.add(start + 12), _mm_add_ps(u1r, u3i));
                    _mm_storeu_ps(im_ptr.add(start + 12), _mm_sub_ps(u1i, u3r));
                }
                start += 16;
            }
        } else {
            while start < n {
                unsafe {
                    let t0r = _mm_loadu_ps(re_ptr.add(start));
                    let t0i = _mm_loadu_ps(im_ptr.add(start));
                    let a1r = _mm_loadu_ps(re_ptr.add(start + 4));
                    let a1i = _mm_loadu_ps(im_ptr.add(start + 4));
                    let t1r = _mm_fmsub_ps(a1r, w1r, _mm_mul_ps(a1i, w1i));
                    let t1i = _mm_fmadd_ps(a1r, w1i, _mm_mul_ps(a1i, w1r));

                    let a2r = _mm_loadu_ps(re_ptr.add(start + 8));
                    let a2i = _mm_loadu_ps(im_ptr.add(start + 8));
                    let t2r = _mm_fmsub_ps(a2r, w2r, _mm_mul_ps(a2i, w2i));
                    let t2i = _mm_fmadd_ps(a2r, w2i, _mm_mul_ps(a2i, w2r));

                    let a3r = _mm_loadu_ps(re_ptr.add(start + 12));
                    let a3i = _mm_loadu_ps(im_ptr.add(start + 12));
                    let t3r = _mm_fmsub_ps(a3r, w3r, _mm_mul_ps(a3i, w3i));
                    let t3i = _mm_fmadd_ps(a3r, w3i, _mm_mul_ps(a3i, w3r));

                    let u0r = _mm_add_ps(t0r, t2r);
                    let u0i = _mm_add_ps(t0i, t2i);
                    let u1r = _mm_sub_ps(t0r, t2r);
                    let u1i = _mm_sub_ps(t0i, t2i);
                    let u2r = _mm_add_ps(t1r, t3r);
                    let u2i = _mm_add_ps(t1i, t3i);
                    let u3r = _mm_sub_ps(t1r, t3r);
                    let u3i = _mm_sub_ps(t1i, t3i);

                    _mm_storeu_ps(re_ptr.add(start), _mm_add_ps(u0r, u2r));
                    _mm_storeu_ps(im_ptr.add(start), _mm_add_ps(u0i, u2i));
                    _mm_storeu_ps(re_ptr.add(start + 8), _mm_sub_ps(u0r, u2r));
                    _mm_storeu_ps(im_ptr.add(start + 8), _mm_sub_ps(u0i, u2i));
                    _mm_storeu_ps(re_ptr.add(start + 4), _mm_add_ps(u1r, u3i));
                    _mm_storeu_ps(im_ptr.add(start + 4), _mm_sub_ps(u1i, u3r));
                    _mm_storeu_ps(re_ptr.add(start + 12), _mm_sub_ps(u1r, u3i));
                    _mm_storeu_ps(im_ptr.add(start + 12), _mm_add_ps(u1i, u3r));
                }
                start += 16;
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn radix4_stage_avx2(
        re: &mut [f32],
        im: &mut [f32],
        stage: &StageTwiddles,
        inverse: bool,
    ) {
        use std::arch::x86_64::*;

        let n = re.len();
        let s = stage.stride;
        let m = 4 * s;
        let re_ptr = re.as_mut_ptr();
        let im_ptr = im.as_mut_ptr();
        let w1r_ptr = stage.w1_re.as_ptr();
        let w1i_ptr = stage.w1_im.as_ptr();
        let w2r_ptr = stage.w2_re.as_ptr();
        let w2i_ptr = stage.w2_im.as_ptr();
        let w3r_ptr = stage.w3_re.as_ptr();
        let w3i_ptr = stage.w3_im.as_ptr();

        let mut start = 0;
        if inverse {
            while start < n {
                let mut k = 0;
                while k < s {
                    let p0 = start + k;
                    let p1 = p0 + s;
                    let p2 = p1 + s;
                    let p3 = p2 + s;
                    unsafe {
                        let t0r = _mm256_loadu_ps(re_ptr.add(p0));
                        let t0i = _mm256_loadu_ps(im_ptr.add(p0));

                        let a1r = _mm256_loadu_ps(re_ptr.add(p1));
                        let a1i = _mm256_loadu_ps(im_ptr.add(p1));
                        let w1r = _mm256_loadu_ps(w1r_ptr.add(k));
                        let w1i = _mm256_loadu_ps(w1i_ptr.add(k));
                        let t1r = _mm256_fmadd_ps(a1r, w1r, _mm256_mul_ps(a1i, w1i));
                        let t1i = _mm256_fmsub_ps(a1i, w1r, _mm256_mul_ps(a1r, w1i));

                        let a2r = _mm256_loadu_ps(re_ptr.add(p2));
                        let a2i = _mm256_loadu_ps(im_ptr.add(p2));
                        let w2r = _mm256_loadu_ps(w2r_ptr.add(k));
                        let w2i = _mm256_loadu_ps(w2i_ptr.add(k));
                        let t2r = _mm256_fmadd_ps(a2r, w2r, _mm256_mul_ps(a2i, w2i));
                        let t2i = _mm256_fmsub_ps(a2i, w2r, _mm256_mul_ps(a2r, w2i));

                        let a3r = _mm256_loadu_ps(re_ptr.add(p3));
                        let a3i = _mm256_loadu_ps(im_ptr.add(p3));
                        let w3r = _mm256_loadu_ps(w3r_ptr.add(k));
                        let w3i = _mm256_loadu_ps(w3i_ptr.add(k));
                        let t3r = _mm256_fmadd_ps(a3r, w3r, _mm256_mul_ps(a3i, w3i));
                        let t3i = _mm256_fmsub_ps(a3i, w3r, _mm256_mul_ps(a3r, w3i));

                        let u0r = _mm256_add_ps(t0r, t2r);
                        let u0i = _mm256_add_ps(t0i, t2i);
                        let u1r = _mm256_sub_ps(t0r, t2r);
                        let u1i = _mm256_sub_ps(t0i, t2i);
                        let u2r = _mm256_add_ps(t1r, t3r);
                        let u2i = _mm256_add_ps(t1i, t3i);
                        let u3r = _mm256_sub_ps(t1r, t3r);
                        let u3i = _mm256_sub_ps(t1i, t3i);

                        _mm256_storeu_ps(re_ptr.add(p0), _mm256_add_ps(u0r, u2r));
                        _mm256_storeu_ps(im_ptr.add(p0), _mm256_add_ps(u0i, u2i));
                        _mm256_storeu_ps(re_ptr.add(p2), _mm256_sub_ps(u0r, u2r));
                        _mm256_storeu_ps(im_ptr.add(p2), _mm256_sub_ps(u0i, u2i));
                        _mm256_storeu_ps(re_ptr.add(p1), _mm256_sub_ps(u1r, u3i));
                        _mm256_storeu_ps(im_ptr.add(p1), _mm256_add_ps(u1i, u3r));
                        _mm256_storeu_ps(re_ptr.add(p3), _mm256_add_ps(u1r, u3i));
                        _mm256_storeu_ps(im_ptr.add(p3), _mm256_sub_ps(u1i, u3r));
                    }
                    k += 8;
                }
                start += m;
            }
        } else {
            while start < n {
                let mut k = 0;
                while k < s {
                    let p0 = start + k;
                    let p1 = p0 + s;
                    let p2 = p1 + s;
                    let p3 = p2 + s;
                    unsafe {
                        let t0r = _mm256_loadu_ps(re_ptr.add(p0));
                        let t0i = _mm256_loadu_ps(im_ptr.add(p0));

                        let a1r = _mm256_loadu_ps(re_ptr.add(p1));
                        let a1i = _mm256_loadu_ps(im_ptr.add(p1));
                        let w1r = _mm256_loadu_ps(w1r_ptr.add(k));
                        let w1i = _mm256_loadu_ps(w1i_ptr.add(k));
                        let t1r = _mm256_fmsub_ps(a1r, w1r, _mm256_mul_ps(a1i, w1i));
                        let t1i = _mm256_fmadd_ps(a1r, w1i, _mm256_mul_ps(a1i, w1r));

                        let a2r = _mm256_loadu_ps(re_ptr.add(p2));
                        let a2i = _mm256_loadu_ps(im_ptr.add(p2));
                        let w2r = _mm256_loadu_ps(w2r_ptr.add(k));
                        let w2i = _mm256_loadu_ps(w2i_ptr.add(k));
                        let t2r = _mm256_fmsub_ps(a2r, w2r, _mm256_mul_ps(a2i, w2i));
                        let t2i = _mm256_fmadd_ps(a2r, w2i, _mm256_mul_ps(a2i, w2r));

                        let a3r = _mm256_loadu_ps(re_ptr.add(p3));
                        let a3i = _mm256_loadu_ps(im_ptr.add(p3));
                        let w3r = _mm256_loadu_ps(w3r_ptr.add(k));
                        let w3i = _mm256_loadu_ps(w3i_ptr.add(k));
                        let t3r = _mm256_fmsub_ps(a3r, w3r, _mm256_mul_ps(a3i, w3i));
                        let t3i = _mm256_fmadd_ps(a3r, w3i, _mm256_mul_ps(a3i, w3r));

                        let u0r = _mm256_add_ps(t0r, t2r);
                        let u0i = _mm256_add_ps(t0i, t2i);
                        let u1r = _mm256_sub_ps(t0r, t2r);
                        let u1i = _mm256_sub_ps(t0i, t2i);
                        let u2r = _mm256_add_ps(t1r, t3r);
                        let u2i = _mm256_add_ps(t1i, t3i);
                        let u3r = _mm256_sub_ps(t1r, t3r);
                        let u3i = _mm256_sub_ps(t1i, t3i);

                        _mm256_storeu_ps(re_ptr.add(p0), _mm256_add_ps(u0r, u2r));
                        _mm256_storeu_ps(im_ptr.add(p0), _mm256_add_ps(u0i, u2i));
                        _mm256_storeu_ps(re_ptr.add(p2), _mm256_sub_ps(u0r, u2r));
                        _mm256_storeu_ps(im_ptr.add(p2), _mm256_sub_ps(u0i, u2i));
                        _mm256_storeu_ps(re_ptr.add(p1), _mm256_add_ps(u1r, u3i));
                        _mm256_storeu_ps(im_ptr.add(p1), _mm256_sub_ps(u1i, u3r));
                        _mm256_storeu_ps(re_ptr.add(p3), _mm256_sub_ps(u1r, u3i));
                        _mm256_storeu_ps(im_ptr.add(p3), _mm256_add_ps(u1i, u3r));
                    }
                    k += 8;
                }
                start += m;
            }
        }
    }

    /// Real-to-complex FFT of `2 * block` real samples packed into `block`
    /// bins: `re[0]` is DC, `im[0]` is Nyquist, `(re[k], im[k])` is bin `k`.
    struct Rfft {
        block: usize,
        cfft: Fft,
        tw_re: Vec<f32>,
        tw_im: Vec<f32>,
    }

    impl Rfft {
        fn new(block: usize) -> Self {
            assert!(block.is_power_of_two() && block >= 2);
            let half = block / 2;
            let mut tw_re = Vec::with_capacity(half + 1);
            let mut tw_im = Vec::with_capacity(half + 1);
            for k in 0..=half {
                let angle = -std::f64::consts::PI * k as f64 / block as f64;
                tw_re.push(angle.cos() as f32);
                tw_im.push(angle.sin() as f32);
            }
            Self {
                block,
                cfft: Fft::new(block),
                tw_re,
                tw_im,
            }
        }

        #[inline]
        fn finish_forward(&self, out_re: &mut [f32], out_im: &mut [f32], simd: bool) {
            let m = self.block;
            let half = m / 2;
            self.cfft.run_permuted(out_re, out_im, false, simd);

            let (z0r, z0i) = (out_re[0], out_im[0]);
            out_re[0] = z0r + z0i;
            out_im[0] = z0r - z0i;

            for k in 1..half {
                let j = m - k;
                let (ar, ai) = (out_re[k], out_im[k]);
                let (br, bi) = (out_re[j], out_im[j]);
                let er = 0.5 * (ar + br);
                let ei = 0.5 * (ai - bi);
                let or = 0.5 * (ai + bi);
                let oi = 0.5 * (br - ar);
                let (wr, wi) = (self.tw_re[k], self.tw_im[k]);
                let tr = or * wr - oi * wi;
                let ti = or * wi + oi * wr;
                out_re[k] = er + tr;
                out_im[k] = ei + ti;
                out_re[j] = er - tr;
                out_im[j] = ti - ei;
            }
            out_im[half] = -out_im[half];
        }

        fn forward(
            &self,
            first: &[f32],
            second: &[f32],
            out_re: &mut [f32],
            out_im: &mut [f32],
            simd: bool,
        ) {
            let m = self.block;
            let half = m / 2;
            debug_assert!(first.len() == m && second.len() == m);
            debug_assert!(out_re.len() == m && out_im.len() == m);

            for (dst, &src) in self.cfft.perm.iter().enumerate() {
                let t = src as usize;
                if t < half {
                    let idx = 2 * t;
                    out_re[dst] = first[idx];
                    out_im[dst] = first[idx + 1];
                } else {
                    let idx = 2 * (t - half);
                    out_re[dst] = second[idx];
                    out_im[dst] = second[idx + 1];
                }
            }
            self.finish_forward(out_re, out_im, simd);
        }

        /// Forward real FFT of `[first, 0..0]`.
        fn forward_zero_second(
            &self,
            first: &[f32],
            out_re: &mut [f32],
            out_im: &mut [f32],
            simd: bool,
        ) {
            let m = self.block;
            let half = m / 2;
            debug_assert!(first.len() == m && out_re.len() == m && out_im.len() == m);

            for (dst, &src) in self.cfft.perm.iter().enumerate() {
                let t = src as usize;
                if t < half {
                    let idx = 2 * t;
                    out_re[dst] = first[idx];
                    out_im[dst] = first[idx + 1];
                } else {
                    out_re[dst] = 0.0;
                    out_im[dst] = 0.0;
                }
            }
            self.finish_forward(out_re, out_im, simd);
        }

        /// Forward real FFT of `[0..0, second]`.
        fn forward_zero_first(
            &self,
            second: &[f32],
            out_re: &mut [f32],
            out_im: &mut [f32],
            simd: bool,
        ) {
            let m = self.block;
            let half = m / 2;
            debug_assert!(second.len() == m && out_re.len() == m && out_im.len() == m);

            for (dst, &src) in self.cfft.perm.iter().enumerate() {
                let t = src as usize;
                if t < half {
                    out_re[dst] = 0.0;
                    out_im[dst] = 0.0;
                } else {
                    let idx = 2 * (t - half);
                    out_re[dst] = second[idx];
                    out_im[dst] = second[idx + 1];
                }
            }
            self.finish_forward(out_re, out_im, simd);
        }

        #[inline]
        fn prep_inverse(
            &self,
            in_re: &[f32],
            in_im: &[f32],
            work_re: &mut [f32],
            work_im: &mut [f32],
            scale_factor: f32,
            simd: bool,
        ) {
            let m = self.block;
            let half = m / 2;
            debug_assert!(in_re.len() == m && in_im.len() == m);
            debug_assert!(work_re.len() == m && work_im.len() == m);

            let inv_perm = &self.cfft.inv_perm;
            let half_scale = 0.5 * scale_factor / m as f32;

            let p0 = inv_perm[0] as usize;
            let (dc, nyq) = (in_re[0], in_im[0]);
            work_re[p0] = (dc + nyq) * half_scale;
            work_im[p0] = (dc - nyq) * half_scale;

            for k in 1..half {
                let j = m - k;
                let (ar, ai) = (in_re[k], in_im[k]);
                let (br, bi) = (in_re[j], in_im[j]);
                let er = (ar + br) * half_scale;
                let ei = (ai - bi) * half_scale;
                let dr = (ar - br) * half_scale;
                let di = (ai + bi) * half_scale;
                let (wr, wi) = (self.tw_re[k], self.tw_im[k]);
                let or = dr * wr + di * wi;
                let oi = di * wr - dr * wi;
                let pk = inv_perm[k] as usize;
                let pj = inv_perm[j] as usize;
                work_re[pk] = er - oi;
                work_im[pk] = ei + or;
                work_re[pj] = er + oi;
                work_im[pj] = or - ei;
            }
            let ph = inv_perm[half] as usize;
            let scale = scale_factor / m as f32;
            work_re[ph] = in_re[half] * scale;
            work_im[ph] = -in_im[half] * scale;

            self.cfft.run_permuted(work_re, work_im, true, simd);
        }

        /// Inverse real FFT of packed spectrum `(in_re, in_im)`, writing the
        /// second half (`block..2*block`, scaled by `scale_factor / (2 * block)`)
        /// into `output`.
        #[allow(clippy::too_many_arguments)]
        fn inverse_second_half(
            &self,
            in_re: &[f32],
            in_im: &[f32],
            work_re: &mut [f32],
            work_im: &mut [f32],
            output: &mut [f32],
            scale_factor: f32,
            simd: bool,
        ) {
            let m = self.block;
            let half = m / 2;
            debug_assert!(output.len() == m);
            self.prep_inverse(in_re, in_im, work_re, work_im, scale_factor, simd);
            for (k, chunk) in output.chunks_exact_mut(2).enumerate() {
                chunk[0] = work_re[half + k];
                chunk[1] = work_im[half + k];
            }
        }

        /// Inverse real FFT writing both halves (`0..block` and `block..2*block`),
        /// scaled by `scale_factor / (2 * block)`.
        #[allow(clippy::too_many_arguments)]
        fn inverse_full(
            &self,
            in_re: &[f32],
            in_im: &[f32],
            work_re: &mut [f32],
            work_im: &mut [f32],
            out_first: &mut [f32],
            out_second: &mut [f32],
            scale_factor: f32,
            simd: bool,
        ) {
            let m = self.block;
            let half = m / 2;
            debug_assert!(out_first.len() == m && out_second.len() == m);
            self.prep_inverse(in_re, in_im, work_re, work_im, scale_factor, simd);
            for (k, chunk) in out_first.chunks_exact_mut(2).enumerate() {
                chunk[0] = work_re[k];
                chunk[1] = work_im[k];
            }
            for (k, chunk) in out_second.chunks_exact_mut(2).enumerate() {
                chunk[0] = work_re[half + k];
                chunk[1] = work_im[half + k];
            }
        }
    }

    fn rfft_1024() -> &'static Rfft {
        static PLAN: OnceLock<Rfft> = OnceLock::new();
        PLAN.get_or_init(|| Rfft::new(BLOCK))
    }

    fn rfft_4096() -> &'static Rfft {
        static PLAN: OnceLock<Rfft> = OnceLock::new();
        PLAN.get_or_init(|| Rfft::new(TIER1_BLOCK))
    }

    fn rfft_16384() -> &'static Rfft {
        static PLAN: OnceLock<Rfft> = OnceLock::new();
        PLAN.get_or_init(|| Rfft::new(TIER2_BLOCK))
    }

    /// Thread-local transient scratch for FFT forward/inverse and single-block
    /// MAC sums, keeping working buffers L2-hot across all active streams on
    /// the DSP worker instead of allocating ~376 KiB of cold scratch per stream.
    struct FftScratch {
        re: Vec<f32>,
        im: Vec<f32>,
        sum_re: Vec<f32>,
        sum_im: Vec<f32>,
    }

    impl FftScratch {
        fn new() -> Self {
            Self {
                re: vec![0.0; TIER2_BLOCK],
                im: vec![0.0; TIER2_BLOCK],
                sum_re: vec![0.0; TIER1_BLOCK],
                sum_im: vec![0.0; TIER1_BLOCK],
            }
        }
    }

    thread_local! {
        static FFT_SCRATCH: std::cell::RefCell<FftScratch> =
            std::cell::RefCell::new(FftScratch::new());
    }

    #[inline]
    fn with_fft_scratch<R>(f: impl FnOnce(&mut FftScratch) -> R) -> R {
        FFT_SCRATCH.with(|cell| f(&mut cell.borrow_mut()))
    }

    /// Single-pass NaN/Inf sanitization (to `+0.0`, upstream #5132) combined
    /// with exact zero detection (`-0.0` and `+0.0` both count as zero).
    #[inline]
    fn sanitize_and_check_zero(src: &[f32; BLOCK], dst: &mut [f32; BLOCK], simd: bool) -> bool {
        #[cfg(target_arch = "x86_64")]
        if simd {
            // SAFETY: `simd` is only true when AVX2 and FMA were detected.
            return unsafe { sanitize_and_check_zero_avx2(src, dst) };
        }
        let _ = simd;
        let mut all_zero = true;
        for (d, &s) in dst.iter_mut().zip(src.iter()) {
            let v = if s.is_finite() { s } else { 0.0 };
            *d = v;
            if v != 0.0 {
                all_zero = false;
            }
        }
        all_zero
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn sanitize_and_check_zero_avx2(src: &[f32; BLOCK], dst: &mut [f32; BLOCK]) -> bool {
        use std::arch::x86_64::*;

        let abs_mask = _mm256_set1_epi32(0x7fff_ffff_u32 as i32);
        let inf_bits = _mm256_set1_epi32(0x7f80_0000_u32 as i32);
        let mut nz0 = _mm256_setzero_si256();
        let mut nz1 = _mm256_setzero_si256();
        let src_ptr = src.as_ptr().cast::<__m256i>();
        let dst_ptr = dst.as_mut_ptr().cast::<__m256i>();
        let mut i = 0usize;
        while i < BLOCK / 8 {
            unsafe {
                let v0 = _mm256_loadu_si256(src_ptr.add(i));
                let v1 = _mm256_loadu_si256(src_ptr.add(i + 1));
                let a0 = _mm256_and_si256(v0, abs_mask);
                let a1 = _mm256_and_si256(v1, abs_mask);
                // Signed i32 comparison: `0 <= a <= 0x7fff_ffff`, so `inf > a`
                // is exact for IEEE-754 `f32::is_finite`.
                let f0 = _mm256_cmpgt_epi32(inf_bits, a0);
                let f1 = _mm256_cmpgt_epi32(inf_bits, a1);
                let c0 = _mm256_and_si256(v0, f0);
                let c1 = _mm256_and_si256(v1, f1);
                _mm256_storeu_si256(dst_ptr.add(i), c0);
                _mm256_storeu_si256(dst_ptr.add(i + 1), c1);
                nz0 = _mm256_or_si256(nz0, _mm256_and_si256(a0, f0));
                nz1 = _mm256_or_si256(nz1, _mm256_and_si256(a1, f1));
            }
            i += 2;
        }
        let nz = _mm256_or_si256(nz0, nz1);
        _mm256_testz_si256(nz, nz) != 0
    }

    #[inline]
    fn is_all_zero(samples: &[f32], simd: bool) -> bool {
        #[cfg(target_arch = "x86_64")]
        if simd && samples.len() >= 16 {
            // SAFETY: `simd` is only true when AVX2 and FMA were detected.
            return unsafe { is_all_zero_avx2(samples) };
        }
        let _ = simd;
        samples.iter().all(|&s| s == 0.0)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn is_all_zero_avx2(samples: &[f32]) -> bool {
        use std::arch::x86_64::*;
        let mask = _mm256_set1_epi32(0x7fff_ffff_u32 as i32);
        let mut acc0 = _mm256_setzero_si256();
        let mut acc1 = _mm256_setzero_si256();
        let ptr = samples.as_ptr().cast::<__m256i>();
        let n = samples.len();
        let mut i = 0;
        while i + 16 <= n {
            unsafe {
                let v0 = _mm256_and_si256(_mm256_loadu_si256(ptr.add(i / 8)), mask);
                let v1 = _mm256_and_si256(_mm256_loadu_si256(ptr.add(i / 8 + 1)), mask);
                acc0 = _mm256_or_si256(acc0, v0);
                acc1 = _mm256_or_si256(acc1, v1);
            }
            i += 16;
        }
        let acc = _mm256_or_si256(acc0, acc1);
        if _mm256_testz_si256(acc, acc) == 0 {
            return false;
        }
        samples[i..].iter().all(|&s| s == 0.0)
    }

    /// 32 bins of one spectrum, real parts then imaginary: 256 B, four cache
    /// lines, 64 B aligned. Laid out as `[tiles][partitions]` so the MAC walks
    /// contiguous 256 B streams instead of 4 KiB-aliased flat spectra.
    #[repr(C, align(64))]
    #[derive(Clone, Copy)]
    struct FreqTile {
        re: [f32; TILE_BINS],
        im: [f32; TILE_BINS],
    }

    impl FreqTile {
        const ZERO: Self = Self {
            re: [0.0; TILE_BINS],
            im: [0.0; TILE_BINS],
        };
    }

    const _: () = {
        assert!(std::mem::offset_of!(FreqTile, re) == 0);
        assert!(std::mem::offset_of!(FreqTile, im) == TILE_BINS * 4);
        assert!(std::mem::size_of::<FreqTile>() == 256);
        assert!(std::mem::align_of::<FreqTile>() == 64);
    };

    fn scatter_tiles(tiles: &mut [FreqTile], slots: usize, slot: usize, re: &[f32], im: &[f32]) {
        for (t, (re, im)) in re.chunks(TILE_BINS).zip(im.chunks(TILE_BINS)).enumerate() {
            let tile = &mut tiles[t * slots + slot];
            tile.re[..re.len()].copy_from_slice(re);
            tile.im[..im.len()].copy_from_slice(im);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_tiles(
        inputs: &[FreqTile],
        parts: &[FreqTile],
        slots: usize,
        part_count: usize,
        tile_range: &Range<usize>,
        pairs: &[(usize, usize)],
        sum_re: &[f32],
        sum_im: &[f32],
    ) {
        let end_tile = tile_range.end;
        assert!(
            tile_range.start <= end_tile
                && inputs.len() >= end_tile * slots
                && parts.len() >= end_tile * part_count
                && sum_re.len() >= end_tile * TILE_BINS
                && sum_im.len() >= end_tile * TILE_BINS
                && pairs.iter().all(|&(x, p)| x < slots && p < part_count),
            "convolution tiles out of shape"
        );
    }

    fn dc_and_nyquist(
        inputs: &[FreqTile],
        parts: &[FreqTile],
        pairs: &[(usize, usize)],
        fused: bool,
    ) -> (f32, f32) {
        let (mut dc, mut nyq) = (0.0f32, 0.0f32);
        for &(x, p) in pairs {
            let (x, h) = (&inputs[x], &parts[p]);
            if fused {
                dc = x.re[0].mul_add(h.re[0], dc);
                nyq = x.im[0].mul_add(h.im[0], nyq);
            } else {
                dc += x.re[0] * h.re[0];
                nyq += x.im[0] * h.im[0];
            }
        }
        (dc, nyq)
    }

    #[allow(clippy::too_many_arguments)]
    fn mac_tiles_scalar(
        inputs: &[FreqTile],
        parts: &[FreqTile],
        slots: usize,
        part_count: usize,
        tile_range: Range<usize>,
        pairs: &[(usize, usize)],
        sum_re: &mut [f32],
        sum_im: &mut [f32],
    ) {
        check_tiles(
            inputs,
            parts,
            slots,
            part_count,
            &tile_range,
            pairs,
            sum_re,
            sum_im,
        );
        let do_dc = tile_range.start == 0 && !tile_range.is_empty();
        for t in tile_range {
            let xs = &inputs[t * slots..][..slots];
            let hs = &parts[t * part_count..][..part_count];
            let mut acc_re = [0f32; TILE_BINS];
            let mut acc_im = [0f32; TILE_BINS];
            for &(x, p) in pairs {
                let (x, h) = (&xs[x], &hs[p]);
                for i in 0..TILE_BINS {
                    acc_re[i] += x.re[i] * h.re[i] - x.im[i] * h.im[i];
                    acc_im[i] += x.re[i] * h.im[i] + x.im[i] * h.re[i];
                }
            }
            sum_re[t * TILE_BINS..][..TILE_BINS].copy_from_slice(&acc_re);
            sum_im[t * TILE_BINS..][..TILE_BINS].copy_from_slice(&acc_im);
        }
        if do_dc {
            (sum_re[0], sum_im[0]) = dc_and_nyquist(inputs, parts, pairs, false);
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn mac_tiles_avx2(
        inputs: &[FreqTile],
        parts: &[FreqTile],
        slots: usize,
        part_count: usize,
        tile_range: Range<usize>,
        pairs: &[(usize, usize)],
        sum_re: &mut [f32],
        sum_im: &mut [f32],
    ) {
        use std::arch::x86_64::*;

        check_tiles(
            inputs,
            parts,
            slots,
            part_count,
            &tile_range,
            pairs,
            sum_re,
            sum_im,
        );
        let do_dc = tile_range.start == 0 && !tile_range.is_empty();
        for t in tile_range {
            // SAFETY: `check_tiles` bounds every slot, partition, and output
            // tile; `FreqTile` is 64 B aligned so every 8-float offset is 32 B aligned.
            unsafe {
                let xs = inputs.as_ptr().add(t * slots);
                let hs = parts.as_ptr().add(t * part_count);
                let mut ar0 = _mm256_setzero_ps();
                let mut ai0 = _mm256_setzero_ps();
                let mut ar1 = _mm256_setzero_ps();
                let mut ai1 = _mm256_setzero_ps();
                let mut ar2 = _mm256_setzero_ps();
                let mut ai2 = _mm256_setzero_ps();
                let mut ar3 = _mm256_setzero_ps();
                let mut ai3 = _mm256_setzero_ps();
                for &(x, p) in pairs {
                    let xf = xs.add(x).cast::<f32>();
                    let hf = hs.add(p).cast::<f32>();
                    macro_rules! tile_cmac {
                        ($ar:ident, $ai:ident, $o:expr) => {{
                            let xr = _mm256_load_ps(xf.add($o));
                            let xi = _mm256_load_ps(xf.add(TILE_BINS + $o));
                            let hr = _mm256_load_ps(hf.add($o));
                            let hi = _mm256_load_ps(hf.add(TILE_BINS + $o));
                            $ar = _mm256_fmadd_ps(xr, hr, $ar);
                            $ar = _mm256_fnmadd_ps(xi, hi, $ar);
                            $ai = _mm256_fmadd_ps(xr, hi, $ai);
                            $ai = _mm256_fmadd_ps(xi, hr, $ai);
                        }};
                    }
                    tile_cmac!(ar0, ai0, 0);
                    tile_cmac!(ar1, ai1, 8);
                    tile_cmac!(ar2, ai2, 16);
                    tile_cmac!(ar3, ai3, 24);
                }
                let r = sum_re.as_mut_ptr().add(t * TILE_BINS);
                let i = sum_im.as_mut_ptr().add(t * TILE_BINS);
                _mm256_storeu_ps(r, ar0);
                _mm256_storeu_ps(i, ai0);
                _mm256_storeu_ps(r.add(8), ar1);
                _mm256_storeu_ps(i.add(8), ai1);
                _mm256_storeu_ps(r.add(16), ar2);
                _mm256_storeu_ps(i.add(16), ai2);
                _mm256_storeu_ps(r.add(24), ar3);
                _mm256_storeu_ps(i.add(24), ai3);
            }
        }
        if do_dc {
            (sum_re[0], sum_im[0]) = dc_and_nyquist(inputs, parts, pairs, true);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mac_tiles(
        inputs: &[FreqTile],
        parts: &[FreqTile],
        slots: usize,
        part_count: usize,
        tile_range: Range<usize>,
        pairs: &[(usize, usize)],
        sum_re: &mut [f32],
        sum_im: &mut [f32],
        simd: bool,
    ) {
        #[cfg(target_arch = "x86_64")]
        if simd {
            // SAFETY: `simd` is only true when AVX2 and FMA were detected.
            unsafe {
                mac_tiles_avx2(
                    inputs, parts, slots, part_count, tile_range, pairs, sum_re, sum_im,
                );
            }
            return;
        }
        let _ = simd;
        mac_tiles_scalar(
            inputs, parts, slots, part_count, tile_range, pairs, sum_re, sum_im,
        );
    }

    /// Accumulates packed complex product `(xr, xi) * (hr, hi)` into `(sum_re, sum_im)`,
    /// with DC in bin 0 real and Nyquist in bin 0 imaginary.
    fn mac_packed_add(
        sum_re: &mut [f32],
        sum_im: &mut [f32],
        xr: &[f32],
        xi: &[f32],
        hr: &[f32; BLOCK],
        hi: &[f32; BLOCK],
        simd: bool,
    ) {
        debug_assert!(
            sum_re.len() >= BLOCK
                && sum_im.len() >= BLOCK
                && xr.len() >= BLOCK
                && xi.len() >= BLOCK
        );
        let (dc, nyq) = if simd {
            (
                xr[0].mul_add(hr[0], sum_re[0]),
                xi[0].mul_add(hi[0], sum_im[0]),
            )
        } else {
            (sum_re[0] + xr[0] * hr[0], sum_im[0] + xi[0] * hi[0])
        };
        #[cfg(target_arch = "x86_64")]
        if simd {
            // SAFETY: `simd` is only true when AVX2 and FMA were detected and
            // lengths are checked >= BLOCK above.
            unsafe {
                mac_packed_add_avx2(
                    &mut sum_re[..BLOCK],
                    &mut sum_im[..BLOCK],
                    &xr[..BLOCK],
                    &xi[..BLOCK],
                    hr,
                    hi,
                );
            }
            sum_re[0] = dc;
            sum_im[0] = nyq;
            return;
        }
        for b in 1..BLOCK {
            sum_re[b] += xr[b] * hr[b] - xi[b] * hi[b];
            sum_im[b] += xr[b] * hi[b] + xi[b] * hr[b];
        }
        sum_re[0] = dc;
        sum_im[0] = nyq;
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn mac_packed_add_avx2(
        sum_re: &mut [f32],
        sum_im: &mut [f32],
        xr: &[f32],
        xi: &[f32],
        hr: &[f32; BLOCK],
        hi: &[f32; BLOCK],
    ) {
        use std::arch::x86_64::*;

        debug_assert!(
            sum_re.len() == BLOCK
                && sum_im.len() == BLOCK
                && xr.len() == BLOCK
                && xi.len() == BLOCK
        );
        let sr = sum_re.as_mut_ptr();
        let si = sum_im.as_mut_ptr();
        let xrp = xr.as_ptr();
        let xip = xi.as_ptr();
        let hrp = hr.as_ptr();
        let hip = hi.as_ptr();
        let mut b = 0usize;
        while b < BLOCK {
            unsafe {
                let mut ar = _mm256_loadu_ps(sr.add(b));
                let mut ai = _mm256_loadu_ps(si.add(b));
                let vxr = _mm256_loadu_ps(xrp.add(b));
                let vxi = _mm256_loadu_ps(xip.add(b));
                let vhr = _mm256_loadu_ps(hrp.add(b));
                let vhi = _mm256_loadu_ps(hip.add(b));
                ar = _mm256_fmadd_ps(vxr, vhr, ar);
                ar = _mm256_fnmadd_ps(vxi, vhi, ar);
                ai = _mm256_fmadd_ps(vxr, vhi, ai);
                ai = _mm256_fmadd_ps(vxi, vhr, ai);
                _mm256_storeu_ps(sr.add(b), ar);
                _mm256_storeu_ps(si.add(b), ai);
            }
            b += 8;
        }
    }

    #[inline]
    fn add_slice(dst: &mut [f32], src: &[f32], simd: bool) {
        debug_assert!(dst.len() == src.len());
        #[cfg(target_arch = "x86_64")]
        if simd && dst.len() >= 8 {
            // SAFETY: `simd` is only true when AVX2 and FMA were detected.
            let done = unsafe { add_slice_avx2(dst, src) };
            for (d, &s) in dst[done..].iter_mut().zip(&src[done..]) {
                *d += s;
            }
            return;
        }
        let _ = simd;
        for (d, &s) in dst.iter_mut().zip(src.iter()) {
            *d += s;
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn add_slice_avx2(dst: &mut [f32], src: &[f32]) -> usize {
        use std::arch::x86_64::*;
        let n = dst.len() & !7;
        let dp = dst.as_mut_ptr();
        let sp = src.as_ptr();
        let mut i = 0;
        while i < n {
            unsafe {
                let a = _mm256_loadu_ps(dp.add(i));
                let b = _mm256_loadu_ps(sp.add(i));
                _mm256_storeu_ps(dp.add(i), _mm256_add_ps(a, b));
            }
            i += 8;
        }
        n
    }

    fn gain_ramp(output: &mut [f32], gains: [f32; 2], simd: bool) {
        let [start, end] = gains;
        if start == 1.0 && end == 1.0 {
            return;
        }
        let step = (end - start) / output.len() as f32;
        #[cfg(target_arch = "x86_64")]
        if simd && output.len() >= 8 {
            // SAFETY: `simd` is only true when AVX2 and FMA were detected.
            let done = unsafe { gain_ramp_avx2(output, start, step) };
            gain_ramp_scalar(output, start, step, done);
            return;
        }
        let _ = simd;
        gain_ramp_scalar(output, start, step, 0);
    }

    fn gain_ramp_scalar(output: &mut [f32], start: f32, step: f32, from: usize) {
        for (i, sample) in output.iter_mut().enumerate().skip(from) {
            *sample *= start + step * i as f32;
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn gain_ramp_avx2(output: &mut [f32], start: f32, step: f32) -> usize {
        use std::arch::x86_64::*;
        let lanes = _mm256_setr_ps(0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0);
        let (vstart, vstep) = (_mm256_set1_ps(start), _mm256_set1_ps(step));
        let n = output.len() & !7;
        let ptr = output.as_mut_ptr();
        let mut i = 0;
        while i < n {
            let index = _mm256_add_ps(lanes, _mm256_set1_ps(i as f32));
            let gain = _mm256_add_ps(vstart, _mm256_mul_ps(vstep, index));
            unsafe {
                let v = _mm256_loadu_ps(ptr.add(i));
                _mm256_storeu_ps(ptr.add(i), _mm256_mul_ps(v, gain));
            }
            i += 8;
        }
        n
    }

    struct UniformResponse {
        parts: Vec<FreqTile>,
        nonzero: Vec<bool>,
    }

    struct TierResponse {
        part_count: usize,
        parts: Vec<FreqTile>,
        nonzero: Vec<bool>,
    }

    impl TierResponse {
        fn build(samples: &[f32], block: usize, rfft: &Rfft, simd: bool) -> Self {
            let part_count = samples.len().div_ceil(block);
            let tiles = block / TILE_BINS;
            let mut parts = vec![FreqTile::ZERO; tiles * part_count];
            let mut nonzero = vec![false; part_count];
            let mut padded = vec![0.0f32; block];
            let mut re = vec![0.0f32; block];
            let mut im = vec![0.0f32; block];
            for (p, chunk) in samples.chunks(block).enumerate() {
                if is_all_zero(chunk, simd) {
                    continue;
                }
                nonzero[p] = true;
                let src = if chunk.len() == block {
                    chunk
                } else {
                    padded.fill(0.0);
                    padded[..chunk.len()].copy_from_slice(chunk);
                    &padded
                };
                rfft.forward_zero_second(src, &mut re, &mut im, simd);
                scatter_tiles(&mut parts, part_count, p, &re, &im);
            }
            Self {
                part_count,
                parts,
                nonzero,
            }
        }
    }

    struct NupcResponse {
        tier0: TierResponse,
        tier1: Option<TierResponse>,
        tier2: Option<TierResponse>,
        /// Spectrum of `[0..BLOCK, h_{P-1}]` when the last partition is non-zero,
        /// preserving exact parity with scalar CHAD (no lag-P wrap).
        last_part: Option<Box<([f32; BLOCK], [f32; BLOCK])>>,
        /// Per-partition Nyquist residual dropped by scalar CHAD (`fft_re[BLOCK] = 0`).
        nyq_a: Vec<f32>,
    }

    enum ResponsePlan {
        Uniform(UniformResponse),
        Nupc(NupcResponse),
    }

    struct Response {
        num_partitions: usize,
        level: f32,
        plan: ResponsePlan,
    }

    static RESPONSES: Mutex<Vec<([u8; 32], usize, Weak<Response>)>> = Mutex::new(Vec::new());

    fn hash_ir(ir_used: &[f32], num_partitions: usize) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&(num_partitions as u64).to_le_bytes());
        // SAFETY: `f32` has no padding bytes and any bit pattern is valid as `u8`.
        let bytes = unsafe {
            std::slice::from_raw_parts(ir_used.as_ptr().cast::<u8>(), std::mem::size_of_val(ir_used))
        };
        hasher.update(bytes);
        *hasher.finalize().as_bytes()
    }

    /// Attempts to recover an overlap-consistent time-domain impulse response
    /// `h[0 .. P*BLOCK]` (with the `2/N` scale baked in) and the
    /// omitted Nyquist amplitudes `nyq_a[0 .. P]` from stored CHAD partitions.
    /// Returns `None` if `ir_used` is not finite or not overlap-consistent.
    fn try_recover_time_domain(
        ir_used: &[f32],
        num_partitions: usize,
        simd: bool,
    ) -> Option<(Vec<f32>, Vec<f32>)> {
        if ir_used.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let rfft = rfft_1024();
        let mut in_re = [0.0f32; BLOCK];
        let mut in_im = [0.0f32; BLOCK];
        let mut work_re = [0.0f32; BLOCK];
        let mut work_im = [0.0f32; BLOCK];
        let mut g_first = [0.0f32; BLOCK];
        let mut g_second = [0.0f32; BLOCK];
        let mut h = Vec::with_capacity(num_partitions * BLOCK);
        let mut nyq_a = Vec::with_capacity(num_partitions);
        let mut max_overlap_err = 0.0f32;
        let mut max_h = 0.0f32;

        for p in 0..num_partitions {
            let part = &ir_used[p * N..(p + 1) * N];
            in_re[0] = part[0];
            in_im[0] = 0.0; // Nyquist is omitted (zero) in scalar CHAD.
            for b in 1..BLOCK {
                in_re[b] = part[2 * b];
                in_im[b] = part[2 * b + 1];
            }
            rfft.inverse_full(
                &in_re,
                &in_im,
                &mut work_re,
                &mut work_im,
                &mut g_first,
                &mut g_second,
                2.0,
                simd,
            );

            {
                let prev = (p > 0).then(|| &h[(p - 1) * BLOCK..p * BLOCK]);
                let mut fit = 0.0f64;
                for t in 0..BLOCK {
                    let want = prev.map_or(0.0, |pr| pr[t]);
                    let sign = if (t & 1) == 0 { 1.0 } else { -1.0 };
                    fit += f64::from(g_first[t] - want) * sign;
                }
                let a = (-fit / BLOCK as f64) as f32;
                nyq_a.push(a);

                for t in 0..BLOCK {
                    let sign = if (t & 1) == 0 { 1.0f32 } else { -1.0f32 };
                    let want = prev.map_or(0.0, |pr| pr[t]);
                    let err = ((g_first[t] + a * sign) - want).abs();
                    if err > max_overlap_err {
                        max_overlap_err = err;
                    }
                }
            }
            let a = *nyq_a.last().unwrap();
            for t in 0..BLOCK {
                let sign = if (t & 1) == 0 { 1.0f32 } else { -1.0f32 };
                let s = g_second[t] + a * sign;
                let abs_s = s.abs();
                if abs_s > max_h {
                    max_h = abs_s;
                }
                h.push(s);
            }
        }

        if max_h == 0.0 || !max_h.is_finite() || !max_overlap_err.is_finite() {
            return None;
        }
        // Genuine f32 CHAD overlap-save IRs match within ~1e-6..1e-5 * max_h;
        // reject arbitrary synthetic frequency-domain spectra back to Stage 1A.
        if max_overlap_err > 5e-5 * max_h {
            return None;
        }
        Some((h, nyq_a))
    }

    impl Response {
        fn shared(ir_used: &[f32], num_partitions: usize, simd: bool) -> (Arc<Self>, bool) {
            let key = hash_ir(ir_used, num_partitions);
            {
                let mut kept = RESPONSES.lock().unwrap_or_else(|e| e.into_inner());
                kept.retain(|(_, _, held)| held.strong_count() != 0);
                if let Some(held) = kept
                    .iter()
                    .find(|(k, parts, _)| *k == key && *parts == num_partitions)
                    .and_then(|(_, _, held)| held.upgrade())
                {
                    return (held, true);
                }
            }
            let made = Arc::new(Self::build(ir_used, num_partitions, simd, true));
            let mut kept = RESPONSES.lock().unwrap_or_else(|e| e.into_inner());
            kept.retain(|(_, _, held)| held.strong_count() != 0);
            if let Some(held) = kept
                .iter()
                .find(|(k, parts, _)| *k == key && *parts == num_partitions)
                .and_then(|(_, _, held)| held.upgrade())
            {
                return (held, true);
            }
            kept.push((key, num_partitions, Arc::downgrade(&made)));
            (made, false)
        }

        fn build(ir_used: &[f32], num_partitions: usize, simd: bool, allow_nupc: bool) -> Self {
            // A unit impulse is stored as 0.5 in every bin (matching scalar `2/N`),
            // so the response's RMS energy is the bins' squares over BLOCK / 4.
            let energy: f64 = ir_used
                .iter()
                .map(|&v| f64::from(v) * f64::from(v))
                .sum::<f64>()
                / (BLOCK / 4) as f64;
            let level = energy.sqrt() as f32;
            let level = if level.is_finite() { level } else { 1.0 };

            if allow_nupc
                && num_partitions > NUPC_MIN_PARTITIONS
                && let Some((h, nyq_a)) = try_recover_time_domain(ir_used, num_partitions, simd)
            {
                let plan = Self::build_nupc(&h, nyq_a, simd);
                return Self {
                    num_partitions,
                    level,
                    plan: ResponsePlan::Nupc(plan),
                };
            }

            let plan = Self::build_uniform(ir_used, num_partitions);
            Self {
                num_partitions,
                level,
                plan: ResponsePlan::Uniform(plan),
            }
        }

        fn build_uniform(ir_used: &[f32], num_partitions: usize) -> UniformResponse {
            let mut parts = vec![FreqTile::ZERO; T0_TILES * num_partitions];
            let mut nonzero = vec![false; num_partitions];
            let mut re = [0.0f32; BLOCK];
            let mut im = [0.0f32; BLOCK];
            for p in 0..num_partitions {
                let part = &ir_used[p * N..(p + 1) * N];
                let dc = part[0];
                let mut nz = dc != 0.0;
                re[0] = dc;
                im[0] = 0.0; // Nyquist is always zero in scalar CHAD.
                for b in 1..BLOCK {
                    let r = part[2 * b];
                    let i = part[2 * b + 1];
                    re[b] = r;
                    im[b] = i;
                    if r != 0.0 || i != 0.0 {
                        nz = true;
                    }
                }
                if nz {
                    nonzero[p] = true;
                    scatter_tiles(&mut parts, num_partitions, p, &re, &im);
                }
            }
            UniformResponse { parts, nonzero }
        }

        fn build_nupc(h: &[f32], nyq_a: Vec<f32>, simd: bool) -> NupcResponse {
            let full_len = h.len() - BLOCK;
            let last_slice = &h[full_len..];
            let last_part = if last_slice.iter().all(|&s| s.abs() < 1e-8) {
                None
            } else {
                let mut lp = Box::new(([0.0f32; BLOCK], [0.0f32; BLOCK]));
                rfft_1024().forward_zero_first(last_slice, &mut lp.0, &mut lp.1, simd);
                Some(lp)
            };

            // Trim exact-zero trailing blocks from `full_h` (preserving zero error).
            let active_end = h[..full_len]
                .iter()
                .rposition(|&s| s != 0.0)
                .map_or(0, |i| (i + 1).div_ceil(BLOCK) * BLOCK);
            let full_h = &h[..active_end];

            let t0_end = full_h.len().min(TIER0_PARTS * BLOCK);
            let tier0 = if t0_end == 0 {
                TierResponse {
                    part_count: 1,
                    parts: vec![FreqTile::ZERO; T0_TILES],
                    nonzero: vec![false],
                }
            } else {
                TierResponse::build(&full_h[..t0_end], BLOCK, rfft_1024(), simd)
            };

            let (tier1, tier2) = if full_h.len() <= TIER0_PARTS * BLOCK {
                (None, None)
            } else if full_h.len() <= TIER2_THRESHOLD_SAMPLES {
                let t1 = TierResponse::build(
                    &full_h[TIER0_PARTS * BLOCK..],
                    TIER1_BLOCK,
                    rfft_4096(),
                    simd,
                );
                (Some(t1), None)
            } else {
                let t1_start = TIER0_PARTS * BLOCK;
                let t1_end = t1_start + TIER1_PARTS_3TIER * TIER1_BLOCK;
                let t1 = TierResponse::build(&full_h[t1_start..t1_end], TIER1_BLOCK, rfft_4096(), simd);
                let t2 = TierResponse::build(&full_h[t1_end..], TIER2_BLOCK, rfft_16384(), simd);
                (Some(t1), Some(t2))
            };

            let nyq_a = if nyq_a.iter().any(|&a| a.abs() > 1e-12) {
                nyq_a
            } else {
                Vec::new()
            };

            NupcResponse {
                tier0,
                tier1,
                tier2,
                last_part,
                nyq_a,
            }
        }
    }

    struct UniformState {
        inputs: Vec<FreqTile>,
        inputs_nonzero: Vec<bool>,
        active_inputs: usize,
        newest: usize,
        active_pairs: Vec<(usize, usize)>,
    }

    impl UniformState {
        fn new(num_partitions: usize) -> Self {
            Self {
                inputs: vec![FreqTile::ZERO; T0_TILES * num_partitions],
                inputs_nonzero: vec![false; num_partitions],
                active_inputs: 0,
                newest: 0,
                active_pairs: Vec::with_capacity(num_partitions),
            }
        }

        fn process(
            &mut self,
            resp: &UniformResponse,
            clean_input: &[f32; BLOCK],
            input_is_zero: bool,
            gains: [f32; 2],
            output: &mut [f32],
            simd: bool,
        ) {
            let count = self.inputs_nonzero.len();
            self.newest = if self.newest == 0 {
                count - 1
            } else {
                self.newest - 1
            };
            if self.inputs_nonzero[self.newest] {
                self.active_inputs -= 1;
            }
            with_fft_scratch(|scratch| {
                if input_is_zero {
                    self.inputs_nonzero[self.newest] = false;
                } else {
                    rfft_1024().forward_zero_second(
                        clean_input,
                        &mut scratch.re[..BLOCK],
                        &mut scratch.im[..BLOCK],
                        simd,
                    );
                    scatter_tiles(
                        &mut self.inputs,
                        count,
                        self.newest,
                        &scratch.re[..BLOCK],
                        &scratch.im[..BLOCK],
                    );
                    self.inputs_nonzero[self.newest] = true;
                    self.active_inputs += 1;
                }

                if self.active_inputs == 0 {
                    output.fill(0.0);
                    return;
                }

                self.active_pairs.clear();
                let slots = (self.newest..count).chain(0..self.newest);
                for (lag, slot) in slots.enumerate() {
                    if resp.nonzero[lag] && self.inputs_nonzero[slot] {
                        self.active_pairs.push((slot, lag));
                    }
                }
                if self.active_pairs.is_empty() {
                    output.fill(0.0);
                    return;
                }

                mac_tiles(
                    &self.inputs,
                    &resp.parts,
                    count,
                    count,
                    0..T0_TILES,
                    &self.active_pairs,
                    &mut scratch.sum_re[..BLOCK],
                    &mut scratch.sum_im[..BLOCK],
                    simd,
                );
                rfft_1024().inverse_second_half(
                    &scratch.sum_re[..BLOCK],
                    &scratch.sum_im[..BLOCK],
                    &mut scratch.re[..BLOCK],
                    &mut scratch.im[..BLOCK],
                    output,
                    2.0,
                    simd,
                );
                gain_ramp(output, gains, simd);
            });
        }
    }

    struct Tier0State {
        inputs: Vec<FreqTile>,
        inputs_nonzero: Vec<bool>,
        active_inputs: usize,
        newest: usize,
        prev: Box<[f32; BLOCK]>,
        prev_is_zero: bool,
        active_pairs: Vec<(usize, usize)>,
    }

    impl Tier0State {
        fn new(part_count: usize) -> Self {
            let slots = part_count.max(1);
            Self {
                inputs: vec![FreqTile::ZERO; T0_TILES * slots],
                inputs_nonzero: vec![false; slots],
                active_inputs: 0,
                newest: 0,
                prev: Box::new([0.0; BLOCK]),
                prev_is_zero: true,
                active_pairs: Vec::with_capacity(slots),
            }
        }

        fn reset(&mut self) {
            self.inputs_nonzero.fill(false);
            self.active_inputs = 0;
            self.newest = 0;
            self.prev.fill(0.0);
            self.prev_is_zero = true;
        }
    }

    struct Tier1State {
        inputs: Vec<FreqTile>,
        inputs_nonzero: Vec<bool>,
        active_inputs: usize,
        newest: usize,
        prev_buf: Vec<f32>,
        prev_nonzero: bool,
        cur_buf: Vec<f32>,
        cur_nonzero: bool,
        out_buf: Vec<f32>,
        out_nonzero: bool,
        pending_mac_ifft: bool,
        active_pairs: Vec<(usize, usize)>,
    }

    impl Tier1State {
        fn new(part_count: usize) -> Self {
            let slots = part_count.max(1);
            Self {
                inputs: vec![FreqTile::ZERO; TIER1_TILES * slots],
                inputs_nonzero: vec![false; slots],
                active_inputs: 0,
                newest: 0,
                prev_buf: vec![0.0; TIER1_BLOCK],
                prev_nonzero: false,
                cur_buf: vec![0.0; TIER1_BLOCK],
                cur_nonzero: false,
                out_buf: vec![0.0; TIER1_BLOCK],
                out_nonzero: false,
                pending_mac_ifft: false,
                active_pairs: Vec::with_capacity(slots),
            }
        }

        fn reset(&mut self) {
            self.inputs_nonzero.fill(false);
            self.active_inputs = 0;
            self.newest = 0;
            self.prev_buf.fill(0.0);
            self.prev_nonzero = false;
            self.cur_buf.fill(0.0);
            self.cur_nonzero = false;
            self.out_buf.fill(0.0);
            self.out_nonzero = false;
            self.pending_mac_ifft = false;
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Tier2Step {
        Idle,
        MacFirstHalf,
        MacSecondHalf,
        Ifft,
    }

    struct Tier2State {
        inputs: Vec<FreqTile>,
        inputs_nonzero: Vec<bool>,
        active_inputs: usize,
        newest: usize,
        prev_buf: Vec<f32>,
        prev_nonzero: bool,
        cur_buf: Vec<f32>,
        cur_nonzero: bool,
        cur_out: Vec<f32>,
        cur_out_nonzero: bool,
        next_out: Vec<f32>,
        next_out_nonzero: bool,
        step: Tier2Step,
        sum_re: Vec<f32>,
        sum_im: Vec<f32>,
        active_pairs: Vec<(usize, usize)>,
    }

    impl Tier2State {
        fn new(part_count: usize) -> Self {
            let slots = part_count.max(1);
            Self {
                inputs: vec![FreqTile::ZERO; TIER2_TILES * slots],
                inputs_nonzero: vec![false; slots],
                active_inputs: 0,
                newest: 0,
                prev_buf: vec![0.0; TIER2_BLOCK],
                prev_nonzero: false,
                cur_buf: vec![0.0; TIER2_BLOCK],
                cur_nonzero: false,
                cur_out: vec![0.0; TIER2_BLOCK],
                cur_out_nonzero: false,
                next_out: vec![0.0; TIER2_BLOCK],
                next_out_nonzero: false,
                step: Tier2Step::Idle,
                sum_re: vec![0.0; TIER2_BLOCK],
                sum_im: vec![0.0; TIER2_BLOCK],
                active_pairs: Vec::with_capacity(slots),
            }
        }

        fn reset(&mut self) {
            self.inputs_nonzero.fill(false);
            self.active_inputs = 0;
            self.newest = 0;
            self.prev_buf.fill(0.0);
            self.prev_nonzero = false;
            self.cur_buf.fill(0.0);
            self.cur_nonzero = false;
            self.cur_out.fill(0.0);
            self.cur_out_nonzero = false;
            self.next_out.fill(0.0);
            self.next_out_nonzero = false;
            self.step = Tier2Step::Idle;
        }
    }

    struct NupcState {
        num_partitions: usize,
        t0: Tier0State,
        t1: Option<Tier1State>,
        t2: Option<Tier2State>,
        last_hist: Vec<f32>,
        last_hist_nonzero: Vec<bool>,
        last_hist_head: usize,
        nyq_ring: Vec<f32>,
        nyq_head: usize,
        block_idx: u64,
        silent_blocks: usize,
        is_silent: bool,
    }

    impl NupcState {
        fn new(num_partitions: usize, resp: &NupcResponse) -> Self {
            let (last_hist, last_hist_nonzero) = if resp.last_part.is_some() {
                (vec![0.0; num_partitions * BLOCK], vec![false; num_partitions])
            } else {
                (Vec::new(), Vec::new())
            };
            let nyq_ring = if !resp.nyq_a.is_empty() {
                vec![0.0; num_partitions]
            } else {
                Vec::new()
            };
            Self {
                num_partitions,
                t0: Tier0State::new(resp.tier0.part_count),
                t1: resp.tier1.as_ref().map(|t| Tier1State::new(t.part_count)),
                t2: resp.tier2.as_ref().map(|t| Tier2State::new(t.part_count)),
                last_hist,
                last_hist_nonzero,
                last_hist_head: 0,
                nyq_ring,
                nyq_head: 0,
                block_idx: 0,
                silent_blocks: num_partitions,
                is_silent: true,
            }
        }

        fn reset_to_silent(&mut self) {
            self.t0.reset();
            if let Some(t1) = &mut self.t1 {
                t1.reset();
            }
            if let Some(t2) = &mut self.t2 {
                t2.reset();
            }
            self.last_hist_nonzero.fill(false);
            self.last_hist_head = 0;
            self.nyq_ring.fill(0.0);
            self.nyq_head = 0;
            self.block_idx = 0;
            self.is_silent = true;
        }

        fn process(
            &mut self,
            resp: &NupcResponse,
            clean_input: &[f32; BLOCK],
            input_is_zero: bool,
            gains: [f32; 2],
            output: &mut [f32],
            simd: bool,
        ) {
            if input_is_zero {
                if self.is_silent {
                    output.fill(0.0);
                    return;
                }
                self.silent_blocks += 1;
                if self.silent_blocks >= self.num_partitions {
                    self.reset_to_silent();
                    output.fill(0.0);
                    return;
                }
            } else {
                self.is_silent = false;
                self.silent_blocks = 0;
            }

            let t = self.block_idx;

            with_fft_scratch(|scratch| {
                // --- Tier 0 (1024-sample head, runs every block) ---
                let t0 = &mut self.t0;
                let t0_slots = t0.inputs_nonzero.len();
                t0.newest = if t0.newest == 0 {
                    t0_slots - 1
                } else {
                    t0.newest - 1
                };
                if t0.inputs_nonzero[t0.newest] {
                    t0.active_inputs -= 1;
                }
                if t0.prev_is_zero && input_is_zero {
                    t0.inputs_nonzero[t0.newest] = false;
                } else {
                    rfft_1024().forward(
                        &*t0.prev,
                        clean_input,
                        &mut scratch.re[..BLOCK],
                        &mut scratch.im[..BLOCK],
                        simd,
                    );
                    scatter_tiles(
                        &mut t0.inputs,
                        t0_slots,
                        t0.newest,
                        &scratch.re[..BLOCK],
                        &scratch.im[..BLOCK],
                    );
                    t0.inputs_nonzero[t0.newest] = true;
                    t0.active_inputs += 1;
                    if input_is_zero {
                        t0.prev.fill(0.0);
                        t0.prev_is_zero = true;
                    } else {
                        t0.prev.copy_from_slice(clean_input);
                        t0.prev_is_zero = false;
                    }
                }

                let mut t0_has_spec = false;
                if t0.active_inputs != 0 {
                    t0.active_pairs.clear();
                    let slots = (t0.newest..t0_slots).chain(0..t0.newest);
                    for (lag, slot) in slots.enumerate() {
                        if resp.tier0.nonzero[lag] && t0.inputs_nonzero[slot] {
                            t0.active_pairs.push((slot, lag));
                        }
                    }
                    if !t0.active_pairs.is_empty() {
                        mac_tiles(
                            &t0.inputs,
                            &resp.tier0.parts,
                            t0_slots,
                            resp.tier0.part_count,
                            0..T0_TILES,
                            &t0.active_pairs,
                            &mut scratch.sum_re[..BLOCK],
                            &mut scratch.sum_im[..BLOCK],
                            simd,
                        );
                        t0_has_spec = true;
                    }
                }

                // Exact final-partition causal half (`h_{P-1}` at lag P-1, no lag-P spill).
                if let Some(last_part) = &resp.last_part {
                    let p_cnt = self.num_partitions;
                    let slot_cur = self.last_hist_head;
                    if input_is_zero {
                        self.last_hist_nonzero[slot_cur] = false;
                    } else {
                        self.last_hist[slot_cur * BLOCK..(slot_cur + 1) * BLOCK]
                            .copy_from_slice(clean_input);
                        self.last_hist_nonzero[slot_cur] = true;
                    }
                    let slot_old = if slot_cur + 1 == p_cnt {
                        0
                    } else {
                        slot_cur + 1
                    };
                    self.last_hist_head = slot_old;
                    if self.last_hist_nonzero[slot_old] {
                        rfft_1024().forward_zero_second(
                            &self.last_hist[slot_old * BLOCK..(slot_old + 1) * BLOCK],
                            &mut scratch.re[..BLOCK],
                            &mut scratch.im[..BLOCK],
                            simd,
                        );
                        if !t0_has_spec {
                            scratch.sum_re[..BLOCK].fill(0.0);
                            scratch.sum_im[..BLOCK].fill(0.0);
                            t0_has_spec = true;
                        }
                        mac_packed_add(
                            &mut scratch.sum_re[..BLOCK],
                            &mut scratch.sum_im[..BLOCK],
                            &scratch.re[..BLOCK],
                            &scratch.im[..BLOCK],
                            &last_part.0,
                            &last_part.1,
                            simd,
                        );
                    }
                }

                // Exact scalar-CHAD Nyquist-drop adjustment: -(-1)^i * sum(a_p * X_{t-p}[N/2]).
                let mut nyq_sum = 0.0f32;
                if !resp.nyq_a.is_empty() {
                    let p_cnt = self.num_partitions;
                    let cur_nyq = if input_is_zero {
                        0.0
                    } else {
                        let mut acc = 0.0f32;
                        for pair in clean_input.chunks_exact(2) {
                            acc += pair[0] - pair[1];
                        }
                        acc
                    };
                    self.nyq_head = if self.nyq_head == 0 {
                        p_cnt - 1
                    } else {
                        self.nyq_head - 1
                    };
                    self.nyq_ring[self.nyq_head] = cur_nyq;
                    let first_len = p_cnt - self.nyq_head;
                    for (&a, &x) in resp.nyq_a[..first_len]
                        .iter()
                        .zip(&self.nyq_ring[self.nyq_head..])
                    {
                        nyq_sum = a.mul_add(x, nyq_sum);
                    }
                    for (&a, &x) in resp.nyq_a[first_len..]
                        .iter()
                        .zip(&self.nyq_ring[..self.nyq_head])
                    {
                        nyq_sum = a.mul_add(x, nyq_sum);
                    }
                }

                if t0_has_spec {
                    if nyq_sum != 0.0 {
                        scratch.sum_im[0] -= (N as f32) * nyq_sum;
                    }
                    rfft_1024().inverse_second_half(
                        &scratch.sum_re[..BLOCK],
                        &scratch.sum_im[..BLOCK],
                        &mut scratch.re[..BLOCK],
                        &mut scratch.im[..BLOCK],
                        output,
                        1.0,
                        simd,
                    );
                } else if nyq_sum != 0.0 {
                    for pair in output.chunks_exact_mut(2) {
                        pair[0] = -nyq_sum;
                        pair[1] = nyq_sum;
                    }
                } else {
                    output.fill(0.0);
                }

                // --- Tier 1 (4096-sample mid, offset 4 blocks; fwd at p1=3, MAC+inv at p1=0) ---
                if let (Some(t1), Some(r1)) = (&mut self.t1, &resp.tier1) {
                    let p1 = (t & 3) as usize;
                    let dst = &mut t1.cur_buf[p1 * BLOCK..(p1 + 1) * BLOCK];
                    if input_is_zero {
                        dst.fill(0.0);
                    } else {
                        dst.copy_from_slice(clean_input);
                        t1.cur_nonzero = true;
                    }

                    if p1 == 0 && t1.pending_mac_ifft {
                        t1.pending_mac_ifft = false;
                        let slots = t1.inputs_nonzero.len();
                        if t1.active_inputs == 0 {
                            t1.out_nonzero = false;
                        } else {
                            t1.active_pairs.clear();
                            let iter = (t1.newest..slots).chain(0..t1.newest);
                            for (lag, slot) in iter.enumerate() {
                                if r1.nonzero[lag] && t1.inputs_nonzero[slot] {
                                    t1.active_pairs.push((slot, lag));
                                }
                            }
                            if t1.active_pairs.is_empty() {
                                t1.out_nonzero = false;
                            } else {
                                mac_tiles(
                                    &t1.inputs,
                                    &r1.parts,
                                    slots,
                                    r1.part_count,
                                    0..TIER1_TILES,
                                    &t1.active_pairs,
                                    &mut scratch.sum_re[..TIER1_BLOCK],
                                    &mut scratch.sum_im[..TIER1_BLOCK],
                                    simd,
                                );
                                rfft_4096().inverse_second_half(
                                    &scratch.sum_re[..TIER1_BLOCK],
                                    &scratch.sum_im[..TIER1_BLOCK],
                                    &mut scratch.re[..TIER1_BLOCK],
                                    &mut scratch.im[..TIER1_BLOCK],
                                    &mut t1.out_buf,
                                    1.0,
                                    simd,
                                );
                                t1.out_nonzero = true;
                            }
                        }
                    }

                    if t1.out_nonzero {
                        add_slice(output, &t1.out_buf[p1 * BLOCK..(p1 + 1) * BLOCK], simd);
                    }

                    if p1 == 3 {
                        let slots = t1.inputs_nonzero.len();
                        t1.newest = if t1.newest == 0 {
                            slots - 1
                        } else {
                            t1.newest - 1
                        };
                        if t1.inputs_nonzero[t1.newest] {
                            t1.active_inputs -= 1;
                        }
                        if !t1.prev_nonzero && !t1.cur_nonzero {
                            t1.inputs_nonzero[t1.newest] = false;
                        } else {
                            rfft_4096().forward(
                                &t1.prev_buf,
                                &t1.cur_buf,
                                &mut scratch.re[..TIER1_BLOCK],
                                &mut scratch.im[..TIER1_BLOCK],
                                simd,
                            );
                            scatter_tiles(
                                &mut t1.inputs,
                                slots,
                                t1.newest,
                                &scratch.re[..TIER1_BLOCK],
                                &scratch.im[..TIER1_BLOCK],
                            );
                            t1.inputs_nonzero[t1.newest] = true;
                            t1.active_inputs += 1;
                        }
                        std::mem::swap(&mut t1.prev_buf, &mut t1.cur_buf);
                        t1.prev_nonzero = t1.cur_nonzero;
                        t1.cur_nonzero = false;
                        t1.pending_mac_ifft = true;
                    }
                }

                // --- Tier 2 (16384-sample tail, offset 20 blocks; deadline-spread across p2=15,1,2,3) ---
                if let (Some(t2), Some(r2)) = (&mut self.t2, &resp.tier2) {
                    let p2 = (t & 15) as usize;
                    let dst = &mut t2.cur_buf[p2 * BLOCK..(p2 + 1) * BLOCK];
                    if input_is_zero {
                        dst.fill(0.0);
                    } else {
                        dst.copy_from_slice(clean_input);
                        t2.cur_nonzero = true;
                    }

                    if p2 == 4 {
                        std::mem::swap(&mut t2.cur_out, &mut t2.next_out);
                        t2.cur_out_nonzero = t2.next_out_nonzero;
                        t2.next_out_nonzero = false;
                    }

                    if t2.cur_out_nonzero {
                        let read_blk = (p2 + 12) & 15;
                        add_slice(
                            output,
                            &t2.cur_out[read_blk * BLOCK..(read_blk + 1) * BLOCK],
                            simd,
                        );
                    }

                    match p2 {
                        15 => {
                            let slots = t2.inputs_nonzero.len();
                            t2.newest = if t2.newest == 0 {
                                slots - 1
                            } else {
                                t2.newest - 1
                            };
                            if t2.inputs_nonzero[t2.newest] {
                                t2.active_inputs -= 1;
                            }
                            if !t2.prev_nonzero && !t2.cur_nonzero {
                                t2.inputs_nonzero[t2.newest] = false;
                            } else {
                                rfft_16384().forward(
                                    &t2.prev_buf,
                                    &t2.cur_buf,
                                    &mut scratch.re[..TIER2_BLOCK],
                                    &mut scratch.im[..TIER2_BLOCK],
                                    simd,
                                );
                                scatter_tiles(
                                    &mut t2.inputs,
                                    slots,
                                    t2.newest,
                                    &scratch.re[..TIER2_BLOCK],
                                    &scratch.im[..TIER2_BLOCK],
                                );
                                t2.inputs_nonzero[t2.newest] = true;
                                t2.active_inputs += 1;
                            }
                            std::mem::swap(&mut t2.prev_buf, &mut t2.cur_buf);
                            t2.prev_nonzero = t2.cur_nonzero;
                            t2.cur_nonzero = false;

                            t2.active_pairs.clear();
                            if t2.active_inputs != 0 {
                                let iter = (t2.newest..slots).chain(0..t2.newest);
                                for (lag, slot) in iter.enumerate() {
                                    if r2.nonzero[lag] && t2.inputs_nonzero[slot] {
                                        t2.active_pairs.push((slot, lag));
                                    }
                                }
                            }
                            if t2.active_pairs.is_empty() {
                                t2.next_out_nonzero = false;
                                t2.step = Tier2Step::Idle;
                            } else {
                                t2.step = Tier2Step::MacFirstHalf;
                            }
                        }
                        1 if t2.step == Tier2Step::MacFirstHalf => {
                            let slots = t2.inputs_nonzero.len();
                            mac_tiles(
                                &t2.inputs,
                                &r2.parts,
                                slots,
                                r2.part_count,
                                0..(TIER2_TILES / 2),
                                &t2.active_pairs,
                                &mut t2.sum_re,
                                &mut t2.sum_im,
                                simd,
                            );
                            t2.step = Tier2Step::MacSecondHalf;
                        }
                        2 if t2.step == Tier2Step::MacSecondHalf => {
                            let slots = t2.inputs_nonzero.len();
                            mac_tiles(
                                &t2.inputs,
                                &r2.parts,
                                slots,
                                r2.part_count,
                                (TIER2_TILES / 2)..TIER2_TILES,
                                &t2.active_pairs,
                                &mut t2.sum_re,
                                &mut t2.sum_im,
                                simd,
                            );
                            t2.step = Tier2Step::Ifft;
                        }
                        3 if t2.step == Tier2Step::Ifft => {
                            rfft_16384().inverse_second_half(
                                &t2.sum_re,
                                &t2.sum_im,
                                &mut scratch.re[..TIER2_BLOCK],
                                &mut scratch.im[..TIER2_BLOCK],
                                &mut t2.next_out,
                                1.0,
                                simd,
                            );
                            t2.next_out_nonzero = true;
                            t2.step = Tier2Step::Idle;
                        }
                        _ => {}
                    }
                }
            });

            gain_ramp(output, gains, simd);
            self.block_idx = self.block_idx.wrapping_add(1);
        }
    }

    enum ConvolverState {
        Uniform(UniformState),
        Nupc(NupcState),
    }

    pub struct Convolver {
        response: Arc<Response>,
        shared_hit: bool,
        simd: bool,
        clean_input: Box<[f32; BLOCK]>,
        state: ConvolverState,
    }

    impl Convolver {
        /// From the title's impulse response, excluding its trailing marker.
        pub fn new(ir_slice: &[f32]) -> Option<Self> {
            let mut num_partitions = ir_slice.len() / N;
            if num_partitions > 0 && ir_slice[(num_partitions - 1) * N].to_bits() == MARKER {
                num_partitions -= 1;
            }
            if num_partitions == 0 {
                return None;
            }
            let simd = simd_enabled();
            let (response, shared_hit) =
                Response::shared(&ir_slice[..num_partitions * N], num_partitions, simd);
            Some(Self::from_response(response, shared_hit, simd))
        }

        fn from_response(response: Arc<Response>, shared_hit: bool, simd: bool) -> Self {
            let state = match &response.plan {
                ResponsePlan::Uniform(_) => {
                    ConvolverState::Uniform(UniformState::new(response.num_partitions))
                }
                ResponsePlan::Nupc(nupc) => {
                    ConvolverState::Nupc(NupcState::new(response.num_partitions, nupc))
                }
            };
            Self {
                response,
                shared_hit,
                simd,
                clean_input: Box::new([0.0; BLOCK]),
                state,
            }
        }

        #[cfg(test)]
        fn new_for_test(ir_slice: &[f32], simd: bool, allow_nupc: bool) -> Option<Self> {
            let mut num_partitions = ir_slice.len() / N;
            if num_partitions > 0 && ir_slice[(num_partitions - 1) * N].to_bits() == MARKER {
                num_partitions -= 1;
            }
            if num_partitions == 0 {
                return None;
            }
            let response = Arc::new(Response::build(
                &ir_slice[..num_partitions * N],
                num_partitions,
                simd,
                allow_nupc,
            ));
            Some(Self::from_response(response, false, simd))
        }

        /// The convolution's output level against its input's (RMS, for a
        /// wide-band input): what a send comes back at.
        pub fn level(&self) -> f32 {
            self.response.level
        }

        /// The response's partitions of [`BLOCK`] frames each.
        pub fn partitions(&self) -> usize {
            self.response.num_partitions
        }

        /// Active convolution engine name for load telemetry.
        pub fn mode_name(&self) -> &'static str {
            match &self.response.plan {
                ResponsePlan::Uniform(_) => "uniform",
                ResponsePlan::Nupc(n) => match (&n.tier1, &n.tier2) {
                    (Some(_), Some(_)) => "nupc-3tier",
                    (Some(_), None) => "nupc-2tier",
                    _ => "nupc-1tier",
                },
            }
        }

        /// Whether activation reused an existing deduplicated `Arc<Response>`.
        pub fn shared_hit(&self) -> bool {
            self.shared_hit
        }

        pub fn process(&mut self, input: &[f32; BLOCK], gains: [f32; 2], output: &mut [f32]) {
            let out = &mut output[..BLOCK];
            let input_is_zero = sanitize_and_check_zero(input, &mut self.clean_input, self.simd);
            match (&self.response.plan, &mut self.state) {
                (ResponsePlan::Uniform(resp), ConvolverState::Uniform(state)) => {
                    state.process(resp, &self.clean_input, input_is_zero, gains, out, self.simd);
                }
                (ResponsePlan::Nupc(resp), ConvolverState::Nupc(state)) => {
                    state.process(resp, &self.clean_input, input_is_zero, gains, out, self.simd);
                }
                _ => unreachable!("Convolver state matches response plan"),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Exact preserved original scalar radix-2 complex-FFT `Convolver`
        /// used as the deterministic ground-truth parity reference.
        struct ScalarRefConvolver {
            ir_re: Vec<f32>,
            ir_im: Vec<f32>,
            num_partitions: usize,
            ring_re: Vec<f32>,
            ring_im: Vec<f32>,
            ring_head: usize,
            fft_re: Box<[f32; N]>,
            fft_im: Box<[f32; N]>,
        }

        impl ScalarRefConvolver {
            const FFT_LOG2: u32 = N.trailing_zeros();
            const IFFT_SCALE: f32 = 2.0 / N as f32;

            fn fft(re: &mut [f32; N], im: &mut [f32; N], inverse: bool) {
                let shift = u16::BITS - Self::FFT_LOG2;
                for i in 0..N {
                    let j = ((i as u16).reverse_bits() >> shift) as usize;
                    if i < j {
                        re.swap(i, j);
                        im.swap(i, j);
                    }
                }
                let sign = if inverse { 1.0f64 } else { -1.0f64 };
                for stage in 0..Self::FFT_LOG2 {
                    let half = 1usize << stage;
                    let step = half << 1;
                    let len = step as f64;
                    for start in (0..N).step_by(step) {
                        for k in 0..half {
                            let angle = sign * 2.0 * std::f64::consts::PI * (k as f64) / len;
                            let (si, co) = angle.sin_cos();
                            let (wr, wi) = (co as f32, si as f32);
                            let a = start + k;
                            let b = a + half;
                            let (ar, ai) = (re[a], im[a]);
                            let (br, bi) = (re[b], im[b]);
                            let tr = br * wr - bi * wi;
                            let ti = br * wi + bi * wr;
                            re[a] = ar + tr;
                            im[a] = ai + ti;
                            re[b] = ar - tr;
                            im[b] = ai - ti;
                        }
                    }
                }
            }

            fn new(ir_slice: &[f32]) -> Option<Self> {
                let mut num_partitions = ir_slice.len() / N;
                if num_partitions > 0 && ir_slice[(num_partitions - 1) * N].to_bits() == MARKER {
                    num_partitions -= 1;
                }
                if num_partitions == 0 {
                    return None;
                }
                let mut ir_re = Vec::with_capacity(num_partitions * BLOCK);
                let mut ir_im = Vec::with_capacity(num_partitions * BLOCK);
                for p in 0..num_partitions {
                    let part = &ir_slice[p * N..(p + 1) * N];
                    for b in 0..BLOCK {
                        ir_re.push(part[2 * b]);
                        ir_im.push(part[2 * b + 1]);
                    }
                }
                Some(Self {
                    ir_re,
                    ir_im,
                    num_partitions,
                    ring_re: vec![0.0; num_partitions * BLOCK],
                    ring_im: vec![0.0; num_partitions * BLOCK],
                    ring_head: 0,
                    fft_re: Box::new([0.0; N]),
                    fft_im: Box::new([0.0; N]),
                })
            }

            fn process(&mut self, input: &[f32; BLOCK], gains: [f32; 2], output: &mut [f32]) {
                for (dst, &sample) in self.fft_re[..BLOCK].iter_mut().zip(input) {
                    *dst = if sample.is_finite() { sample } else { 0.0 };
                }
                self.fft_re[BLOCK..].fill(0.0);
                self.fft_im.fill(0.0);

                Self::fft(&mut self.fft_re, &mut self.fft_im, false);

                let head = self.ring_head;
                let head_offset = head * BLOCK;
                self.ring_re[head_offset..head_offset + BLOCK]
                    .copy_from_slice(&self.fft_re[..BLOCK]);
                self.ring_im[head_offset..head_offset + BLOCK]
                    .copy_from_slice(&self.fft_im[..BLOCK]);

                let split = head_offset + BLOCK;
                let (ring_re_first, ring_re_second) = self.ring_re.split_at(split);
                let (ring_im_first, ring_im_second) = self.ring_im.split_at(split);
                let (ir_re_first, ir_re_second) = self.ir_re.split_at(split);
                let (ir_im_first, ir_im_second) = self.ir_im.split_at(split);

                let acc_re = &mut self.fft_re[..BLOCK];
                let acc_im = &mut self.fft_im[..BLOCK];
                acc_re.fill(0.0);
                acc_im.fill(0.0);
                for (rr, ri, ir, ii) in [
                    (ring_re_first, ring_im_first, ir_re_first, ir_im_first),
                    (ring_re_second, ring_im_second, ir_re_second, ir_im_second),
                ] {
                    for (((xr, xi), ir_p), ii_p) in rr
                        .chunks_exact(BLOCK)
                        .rev()
                        .zip(ri.chunks_exact(BLOCK).rev())
                        .zip(ir.chunks_exact(BLOCK))
                        .zip(ii.chunks_exact(BLOCK))
                    {
                        for b in 0..BLOCK {
                            let (xr, xi, ir_v, ii_v) = (xr[b], xi[b], ir_p[b], ii_p[b]);
                            acc_re[b] += xr * ir_v - xi * ii_v;
                            acc_im[b] += xr * ii_v + xi * ir_v;
                        }
                    }
                }

                self.ring_head = if head + 1 == self.num_partitions {
                    0
                } else {
                    head + 1
                };

                self.fft_re[BLOCK] = 0.0;
                self.fft_im[BLOCK] = 0.0;
                for b in 1..BLOCK {
                    self.fft_re[N - b] = self.fft_re[b];
                    self.fft_im[N - b] = -self.fft_im[b];
                }

                Self::fft(&mut self.fft_re, &mut self.fft_im, true);

                let gain_start = gains[0];
                let gain_step = (gains[1] - gains[0]) / (BLOCK as f32);
                for (i, (dst, &re)) in output[..BLOCK]
                    .iter_mut()
                    .zip(&self.fft_re[BLOCK..N])
                    .enumerate()
                {
                    let gain = gain_start + gain_step * (i as f32);
                    *dst = re * Self::IFFT_SCALE * gain;
                }
            }
        }

        /// Deterministic xorshift64 PRNG for repeatable unit tests.
        fn lcg_samples(seed: u64, len: usize, scale: f32) -> Vec<f32> {
            let mut s = seed;
            (0..len)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 7;
                    s ^= s << 17;
                    let u = ((s >> 40) as f32) / ((1u32 << 24) as f32);
                    (u * 2.0 - 1.0) * scale
                })
                .collect()
        }

        /// Encodes a time-domain impulse response `h` into Xbox CHAD stored
        /// partition format (`0.5 * FFT_2048([h_{p-1}, h_p])[0..1024]` + marker).
        fn encode_chad_ir(h: &[f32], include_marker: bool) -> Vec<f32> {
            let parts = h.len().div_ceil(BLOCK);
            let mut padded = vec![0.0f32; (parts + 1) * BLOCK];
            padded[BLOCK..BLOCK + h.len()].copy_from_slice(h);
            let mut out = Vec::with_capacity((parts + usize::from(include_marker)) * N);
            let mut re = [0.0f32; N];
            let mut im = [0.0f32; N];
            for p in 0..parts {
                re.copy_from_slice(&padded[p * BLOCK..(p + 2) * BLOCK]);
                im.fill(0.0);
                ScalarRefConvolver::fft(&mut re, &mut im, false);
                for k in 0..BLOCK {
                    out.push(0.5 * re[k]);
                    out.push(if k == 0 { 0.0 } else { 0.5 * im[k] });
                }
            }
            if include_marker {
                let mut end = vec![0.0f32; N];
                end[0] = f32::from_bits(MARKER);
                out.extend(end);
            }
            out
        }

        fn make_decaying_ir(partitions: usize, seed: u64, trailing_zero_parts: usize) -> Vec<f32> {
            let total = partitions * BLOCK;
            let active = (partitions - trailing_zero_parts) * BLOCK;
            let mut h = lcg_samples(seed, total, 0.25);
            for (i, s) in h.iter_mut().enumerate() {
                if i >= active {
                    *s = 0.0;
                } else {
                    let decay = (-(i as f32) / (active as f32 * 0.35)).exp();
                    *s *= decay / (BLOCK as f32).sqrt();
                }
            }
            // Add a sharp early reflection + impulse at sample 0 to verify zero latency.
            h[0] += 0.5;
            if total > 137 {
                h[137] -= 0.25;
            }
            h
        }

        fn assert_parity(
            ir: &[f32],
            blocks: &[[f32; BLOCK]],
            gains_seq: &[[f32; 2]],
            simd: bool,
            allow_nupc: bool,
            expect_mode: Option<&str>,
            label: &str,
        ) {
            let mut reference = ScalarRefConvolver::new(ir).unwrap();
            let mut candidate = Convolver::new_for_test(ir, simd, allow_nupc).unwrap();
            if let Some(m) = expect_mode {
                assert_eq!(candidate.mode_name(), m, "{label}: unexpected engine mode");
            }
            let mut ref_out = [0.0f32; BLOCK];
            let mut cand_out = [0.0f32; BLOCK];
            let mut max_err = 0.0f32;
            for (b, (inp, &gains)) in blocks.iter().zip(gains_seq.iter()).enumerate() {
                reference.process(inp, gains, &mut ref_out);
                candidate.process(inp, gains, &mut cand_out);
                for i in 0..BLOCK {
                    assert!(
                        cand_out[i].is_finite(),
                        "{label}: non-finite output at block {b} sample {i}"
                    );
                    let err = (cand_out[i] - ref_out[i]).abs();
                    if err > max_err {
                        max_err = err;
                    }
                    assert!(
                        err < 1e-5,
                        "{label}: block {b} sample {i}: cand={} ref={} err={err}",
                        cand_out[i],
                        ref_out[i]
                    );
                }
            }
            let _ = max_err;
        }

        #[test]
        fn convolution_keeps_partition_order_as_ring_wraps() {
            let weights = [0.5, 0.25, -0.125];
            let mut ir = vec![0.0; N * (weights.len() + 1)];
            for (i, &weight) in weights.iter().enumerate() {
                ir[i * N] = weight;
            }
            ir[weights.len() * N] = f32::from_bits(MARKER);
            let mut convolver = Convolver::new(&ir).unwrap();
            let inputs = [1.0, 3.0, -2.0, 0.0, 5.0, -4.0, 0.5, 1.0];
            let mut output = [0.0; BLOCK];
            for (i, &value) in inputs.iter().enumerate() {
                convolver.process(&[value; BLOCK], [0.5, 1.0], &mut output);
                let expected: f32 = weights
                    .iter()
                    .zip(inputs[..=i].iter().rev())
                    .map(|(w, x)| w * x)
                    .sum();
                for (j, &sample) in output.iter().enumerate() {
                    let gain = 0.5 + 0.5 * j as f32 / BLOCK as f32;
                    assert!(
                        (sample - expected * gain).abs() < 1e-5,
                        "block {i}, sample {j}"
                    );
                }
            }
        }

        #[test]
        fn stage1a_uniform_parity_matches_scalar_reference() {
            let simd_modes: &[bool] = if simd_enabled() {
                &[false, true]
            } else {
                &[false]
            };
            // Synthetic arbitrary frequency-domain IR (non-overlap-consistent, 23 partitions)
            // plus a genuine CHAD 19-partition IR forced through Stage 1A uniform.
            let synth_ir: Vec<f32> = lcg_samples(0xA11CE, 23 * N, 0.05);
            let chad_h = make_decaying_ir(19, 0xBEEF, 0);
            let chad_ir = encode_chad_ir(&chad_h, true);

            let mut blocks = Vec::new();
            let mut gains = Vec::new();
            for b in 0..32usize {
                let mut blk = [0.0f32; BLOCK];
                match b {
                    0 => blk[0] = 1.0,
                    1..=3 => {
                        let s = lcg_samples(0x100 + b as u64, BLOCK, 0.5);
                        blk.copy_from_slice(&s);
                    }
                    4..=10 => {} // silent gap
                    11..=15 => {
                        for (i, dst) in blk.iter_mut().enumerate() {
                            let phase = (b * BLOCK + i) as f32 * 0.07;
                            *dst = phase.sin() * 0.4;
                        }
                    }
                    _ => {} // ring wrap & tail drain
                }
                blocks.push(blk);
                gains.push(if b % 3 == 0 { [1.0, 1.0] } else { [0.25, 0.85] });
            }

            for &simd in simd_modes {
                assert_parity(
                    &synth_ir,
                    &blocks,
                    &gains,
                    simd,
                    true,
                    Some("uniform"),
                    "synth-uniform-fallback",
                );
                assert_parity(
                    &chad_ir,
                    &blocks,
                    &gains,
                    simd,
                    false,
                    Some("uniform"),
                    "chad-stage1a-uniform",
                );
            }
        }

        #[test]
        fn stage1b_nupc_2tier_and_3tier_parity_matches_scalar_reference() {
            let simd_modes: &[bool] = if simd_enabled() {
                &[false, true]
            } else {
                &[false]
            };

            // 19 partitions -> 2-tier NUPC (with non-zero last partition)
            let h19 = make_decaying_ir(19, 0x1919, 0);
            let ir19 = encode_chad_ir(&h19, true);
            // 65 partitions -> 3-tier NUPC (with non-zero last partition)
            let h65 = make_decaying_ir(65, 0x6565, 0);
            let ir65 = encode_chad_ir(&h65, true);
            // 70 partitions -> 3-tier NUPC (with trailing zero partition, `last_part = None`)
            let h70 = make_decaying_ir(70, 0x7070, 2);
            let ir70 = encode_chad_ir(&h70, true);

            // Drive across 90 blocks: impulse, noise, sine sweep, full silence drain,
            // and re-excitation across multiple Tier-1 (4) and Tier-2 (16) super-block wraps.
            let mut blocks = Vec::new();
            let mut gains = Vec::new();
            for b in 0..90usize {
                let mut blk = [0.0f32; BLOCK];
                match b {
                    0 => blk[0] = 1.0,
                    1 => blk[BLOCK - 1] = -0.75,
                    2..=7 => {
                        let s = lcg_samples(0x5000 + b as u64, BLOCK, 0.4);
                        blk.copy_from_slice(&s);
                    }
                    15..=17 => {
                        // Crosses Tier-2 super-block boundary (15 -> 16) + Nyquist tone
                        for (i, dst) in blk.iter_mut().enumerate() {
                            *dst = if i & 1 == 0 { 0.25 } else { -0.25 };
                        }
                    }
                    20..=24 => {
                        let s = lcg_samples(0x9000 + b as u64, BLOCK, 0.3);
                        blk.copy_from_slice(&s);
                    }
                    // 25..89: silence long enough for 19-part full silence reset & re-check,
                    // plus tail ringout of 65/70-part IRs
                    86 => blk[42] = 0.8,
                    _ => {}
                }
                blocks.push(blk);
                gains.push(if b & 1 == 0 { [1.0, 1.0] } else { [0.4, 0.9] });
            }

            for &simd in simd_modes {
                assert_parity(
                    &ir19,
                    &blocks,
                    &gains,
                    simd,
                    true,
                    Some("uniform"),
                    "uniform-19p-under-threshold",
                );
                assert_parity(
                    &ir65,
                    &blocks,
                    &gains,
                    simd,
                    true,
                    Some("nupc-3tier"),
                    "nupc-3tier-65p",
                );
                assert_parity(
                    &ir70,
                    &blocks,
                    &gains,
                    simd,
                    true,
                    Some("nupc-3tier"),
                    "nupc-3tier-70p-zerotail",
                );
            }
        }

        #[test]
        fn silence_skip_is_bit_exact_and_zero_latency_preserved() {
            let h65 = make_decaying_ir(65, 0xCAFE, 0);
            let ir65 = encode_chad_ir(&h65, true);
            let mut conv = Convolver::new(&ir65).unwrap();
            assert_eq!(conv.mode_name(), "nupc-3tier");

            // Initial silence (including -0.0) must produce bit-exact +0.0 output.
            let neg_zero = [-0.0f32; BLOCK];
            let mut out = [123.0f32; BLOCK];
            for _ in 0..10 {
                conv.process(&neg_zero, [1.0, 1.0], &mut out);
                assert!(out.iter().all(|&v| v.to_bits() == 0));
            }

            // Unit impulse at sample 0 must appear at sample 0 of the VERY SAME block (zero latency).
            let mut impulse = [0.0f32; BLOCK];
            impulse[0] = 1.0;
            let mut ref_conv = ScalarRefConvolver::new(&ir65).unwrap();
            let mut ref_out = [0.0f32; BLOCK];
            for _ in 0..10 {
                ref_conv.process(&neg_zero, [1.0, 1.0], &mut ref_out);
            }
            conv.process(&impulse, [1.0, 1.0], &mut out);
            ref_conv.process(&impulse, [1.0, 1.0], &mut ref_out);
            assert!(out[0].abs() > 0.4, "impulse response delayed: out[0]={}", out[0]);
            assert!((out[0] - ref_out[0]).abs() < 1e-5);

            // Feed 64 silent blocks (tail still active), then block 65+ must be bit-exact 0.0.
            let zero = [0.0f32; BLOCK];
            for step in 1..=70 {
                conv.process(&zero, [1.0, 1.0], &mut out);
                ref_conv.process(&zero, [1.0, 1.0], &mut ref_out);
                if step >= 65 {
                    assert!(
                        out.iter().all(|&v| v.to_bits() == 0),
                        "expected bit-exact silence at step {step}"
                    );
                } else {
                    for i in 0..BLOCK {
                        assert!((out[i] - ref_out[i]).abs() < 1e-5);
                    }
                }
            }

            // Re-excitation after full silence reset must still match scalar reference cleanly.
            let noise = lcg_samples(0xDEAD, BLOCK, 0.5);
            let mut blk = [0.0f32; BLOCK];
            blk.copy_from_slice(&noise);
            conv.process(&blk, [0.5, 1.0], &mut out);
            ref_conv.process(&blk, [0.5, 1.0], &mut ref_out);
            for i in 0..BLOCK {
                assert!((out[i] - ref_out[i]).abs() < 1e-5);
            }
        }

        #[test]
        fn nan_and_inf_inputs_are_sanitized_without_contaminating_ring() {
            let h65 = make_decaying_ir(65, 0xFACE, 0);
            let ir65 = encode_chad_ir(&h65, true);
            for allow_nupc in [false, true] {
                let mut ref_conv = ScalarRefConvolver::new(&ir65).unwrap();
                let mut conv = Convolver::new_for_test(&ir65, simd_enabled(), allow_nupc).unwrap();
                let mut dirty = [0.0f32; BLOCK];
                dirty[0] = f32::NAN;
                dirty[7] = f32::from_bits(0xFFFF_FFFF); // negative qNaN
                dirty[15] = f32::INFINITY;
                dirty[512] = f32::NEG_INFINITY;
                dirty[100] = 0.75;
                dirty[BLOCK - 1] = f32::NAN;

                let mut ref_out = [0.0f32; BLOCK];
                let mut out = [0.0f32; BLOCK];
                for b in 0..72 {
                    let inp = if b == 0 { &dirty } else { &[0.0f32; BLOCK] };
                    ref_conv.process(inp, [1.0, 1.0], &mut ref_out);
                    conv.process(inp, [1.0, 1.0], &mut out);
                    for i in 0..BLOCK {
                        assert!(out[i].is_finite(), "allow_nupc={allow_nupc} b={b} i={i}");
                        assert!((out[i] - ref_out[i]).abs() < 1e-5);
                    }
                }
            }

            // A block containing ONLY NaN/Inf must sanitize to exact silence.
            let mut only_bad = [0.0f32; BLOCK];
            only_bad[0] = f32::NAN;
            only_bad[33] = f32::INFINITY;
            only_bad[1023] = f32::NEG_INFINITY;
            let mut clean = [1.0f32; BLOCK];
            assert!(sanitize_and_check_zero(&only_bad, &mut clean, simd_enabled()));
            assert!(clean.iter().all(|&v| v == 0.0));
        }

        #[test]
        fn identical_responses_deduplicate_via_shared_arc() {
            let h = make_decaying_ir(65, 0xDEDE_1234, 0);
            let ir = encode_chad_ir(&h, true);
            let c1 = Convolver::new(&ir).unwrap();
            let c2 = Convolver::new(&ir).unwrap();
            assert!(c2.shared_hit(), "second activation should hit Arc<Response> cache");
            assert!(Arc::ptr_eq(&c1.response, &c2.response));
        }

        #[test]
        fn stage1b_nupc_103_partitions_long_ring_wrap_matches_scalar_reference() {
            let h103 = make_decaying_ir(103, 0x1031_0310, 0);
            let ir103 = encode_chad_ir(&h103, true);
            let mut blocks = Vec::with_capacity(140);
            let mut gains = Vec::with_capacity(140);
            for b in 0..140usize {
                let mut blk = [0.0f32; BLOCK];
                if b % 17 == 0 || (b >= 30 && b <= 35) || b == 103 || b == 119 {
                    let s = lcg_samples(0x7777 + b as u64, BLOCK, 0.35);
                    blk.copy_from_slice(&s);
                }
                blocks.push(blk);
                gains.push(if b % 4 == 0 { [1.0, 1.0] } else { [0.6, 0.9] });
            }
            assert_parity(
                &ir103,
                &blocks,
                &gains,
                simd_enabled(),
                true,
                Some("nupc-3tier"),
                "nupc-3tier-103p-wrap",
            );
        }

        #[test]
        #[ignore = "timing comparison, run by hand"]
        fn reverb_cost_compare() {
            let input: [f32; BLOCK] = std::array::from_fn(|i| ((i as f32) * 0.13).sin() * 0.25);
            let silent = [0.0f32; BLOCK];
            let mut output = [0.0f32; BLOCK];
            for partitions in [19usize, 65, 87, 103] {
                let h = make_decaying_ir(partitions, 0xBEEF + partitions as u64, 0);
                let ir = encode_chad_ir(&h, true);
                let mut r = ScalarRefConvolver::new(&ir).unwrap();
                let mut s1a = Convolver::new_for_test(&ir, simd_enabled(), false).unwrap();
                let mut s1b = Convolver::new_for_test(&ir, simd_enabled(), true).unwrap();
                let mut s1b_sil = Convolver::new_for_test(&ir, simd_enabled(), true).unwrap();
                // Warm up delay rings
                for _ in 0..partitions + 16 {
                    r.process(&input, [1.0, 1.0], &mut output);
                    s1a.process(&input, [1.0, 1.0], &mut output);
                    s1b.process(&input, [1.0, 1.0], &mut output);
                }
                let iters = 640usize;
                let t0 = std::time::Instant::now();
                for _ in 0..iters {
                    r.process(std::hint::black_box(&input), [1.0, 1.0], &mut output);
                    std::hint::black_box(&output);
                }
                let us_ref = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;
                let t1 = std::time::Instant::now();
                for _ in 0..iters {
                    s1a.process(std::hint::black_box(&input), [1.0, 1.0], &mut output);
                    std::hint::black_box(&output);
                }
                let us_1a = t1.elapsed().as_secs_f64() * 1e6 / iters as f64;
                let t2 = std::time::Instant::now();
                for _ in 0..iters {
                    s1b.process(std::hint::black_box(&input), [1.0, 1.0], &mut output);
                    std::hint::black_box(&output);
                }
                let us_1b = t2.elapsed().as_secs_f64() * 1e6 / iters as f64;
                let t3 = std::time::Instant::now();
                for _ in 0..iters {
                    s1b_sil.process(std::hint::black_box(&silent), [1.0, 1.0], &mut output);
                    std::hint::black_box(&output);
                }
                let us_sil = t3.elapsed().as_secs_f64() * 1e6 / iters as f64;
                println!(
                    "{partitions:>3} parts ({:>10}): ref={us_ref:6.1} us | 1A={us_1a:5.1} us ({:4.1}x) | 1B={us_1b:5.1} us ({:4.1}x) | silent={us_sil:4.2} us",
                    s1b.mode_name(),
                    us_ref / us_1a,
                    us_ref / us_1b
                );
            }

            // 18-stream round-robin (6 unique 87-part IRs shared 3x each, exceeding 12 MB L3).
            let unique_irs: Vec<Vec<f32>> = (0..6)
                .map(|i| {
                    let h = make_decaying_ir(87, 0xCAFE_0000 + i as u64, 0);
                    encode_chad_ir(&h, true)
                })
                .collect();
            let resps_1a: Vec<Arc<Response>> = unique_irs
                .iter()
                .map(|ir| Arc::new(Response::build(&ir[..87 * N], 87, simd_enabled(), false)))
                .collect();
            let resps_1b: Vec<Arc<Response>> = unique_irs
                .iter()
                .map(|ir| Arc::new(Response::build(&ir[..87 * N], 87, simd_enabled(), true)))
                .collect();
            let mut streams_1a: Vec<Convolver> = (0..18)
                .map(|i| Convolver::from_response(Arc::clone(&resps_1a[i % 6]), i >= 6, simd_enabled()))
                .collect();
            let mut streams_1b: Vec<Convolver> = (0..18)
                .map(|i| Convolver::from_response(Arc::clone(&resps_1b[i % 6]), i >= 6, simd_enabled()))
                .collect();
            for _ in 0..96 {
                for s in &mut streams_1a {
                    s.process(&input, [1.0, 1.0], &mut output);
                }
                for s in &mut streams_1b {
                    s.process(&input, [1.0, 1.0], &mut output);
                }
            }
            let rounds = 64usize;
            let t_a = std::time::Instant::now();
            for _ in 0..rounds {
                for s in &mut streams_1a {
                    s.process(std::hint::black_box(&input), [1.0, 1.0], &mut output);
                    std::hint::black_box(&output);
                }
            }
            let us_18_1a = t_a.elapsed().as_secs_f64() * 1e6 / (rounds * 18) as f64;
            let t_b = std::time::Instant::now();
            for _ in 0..rounds {
                for s in &mut streams_1b {
                    s.process(std::hint::black_box(&input), [1.0, 1.0], &mut output);
                    std::hint::black_box(&output);
                }
            }
            let us_18_1b = t_b.elapsed().as_secs_f64() * 1e6 / (rounds * 18) as f64;
            println!(
                "18-stream round-robin (87p, 6 shared IRs): 1A={us_18_1a:5.1} us/blk ({:.2}% core) | 1B={us_18_1b:5.1} us/blk ({:.2}% core)",
                us_18_1a * 18.0 / 21_333.0 * 100.0,
                us_18_1b * 18.0 / 21_333.0 * 100.0
            );
        }
    }
}

/// One block of work.
#[repr(C)]
pub struct Command {
    gains: [f32; 2],
    input: *const f32,
    output: *mut f32,
    reserved: u64,
}

pub extern "system" fn XDspConnectWithMaximumStreamLimit(
    base: *mut c_void,
    base_length: u32,
    ir_seconds: u32,
    max_streams: u32,
    max_channels: u32,
    out: *mut *mut Dsp,
) -> HRESULT {
    if base.is_null()
        || !(0x1_0000..=0x1F40_0000).contains(&base_length)
        || ir_seconds > 0x80
        || max_streams > 0x100
        || max_channels > 2
    {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    tracing::debug!(
        base_length,
        ir_seconds,
        max_streams,
        max_channels,
        "audio DSP: connected"
    );
    let dsp = Box::new(Dsp {
        max_streams,
        state: Mutex::new(DspState::default()),
    });
    // SAFETY: checked non-null.
    unsafe { out.write(Box::into_raw(dsp)) };
    S_OK
}

pub extern "system" fn XDspDisconnect(dsp: *mut Dsp) -> HRESULT {
    if dsp.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XDspConnectWithMaximumStreamLimit`; disconnected once.
    let free_now = {
        let mut state = unsafe { &*dsp }.state.lock().unwrap_or_else(|e| e.into_inner());
        state.disconnected = true;
        if state.active != 0 {
            tracing::warn!(
                active = state.active,
                "audio DSP: disconnected with streams still active; deferring free until last stream deactivates"
            );
            false
        } else {
            true
        }
    };
    if free_now {
        // SAFETY: zero active streams and disconnected; no other owner exists.
        drop(unsafe { Box::from_raw(dsp) });
    }
    S_OK
}

fn valid(desc: &StreamDesc) -> bool {
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    let shape = if kind == CONVOLUTION {
        (1..=2).contains(&channels)
            && matches!(frames, 0x200 | 0x400)
            && options & NOT_FOR_CONVOLUTION == 0
    } else {
        channels == 1 && matches!(frames, 0x200 | 0x400 | 0x800)
    };
    shape && (options & STEREO_OPTIONS == 0 || channels == 2)
}

pub extern "system" fn XDspActivate(
    dsp: *mut Dsp,
    desc: *const StreamDesc,
    status: *mut *const Status,
    stream: *mut *mut Stream,
) -> HRESULT {
    if status.is_null() || stream.is_null() {
        return E_POINTER;
    }
    if dsp.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes its description.
    let desc = unsafe { &*desc };
    if !valid(desc) {
        return E_INVALIDARG;
    }
    let (kind, options, frames, channels) = (desc.kind, desc.options, desc.frames, desc.channels);
    tracing::trace!(
        kind,
        options,
        frames,
        channels,
        "audio DSP stream: activated"
    );
    {
        // SAFETY: a connection from `XDspConnectWithMaximumStreamLimit`.
        let dsp = unsafe { &*dsp };
        let mut state = dsp.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.disconnected || state.active >= dsp.max_streams {
            return E_OUTOFMEMORY;
        }
        state.active += 1;
    }
    let conv = if kind == CONVOLUTION && channels == 1 && frames == conv::BLOCK as u32 {
        let (ir, ir_floats) = (desc.ir, desc.ir_floats);
        // SAFETY: the title's impulse response, `ir_floats` floats, read
        // (copied) here at activation as the hardware takes it.
        let ir = (!ir.is_null() && ir_floats != 0)
            .then(|| unsafe { std::slice::from_raw_parts(ir, ir_floats as usize) });
        ir.and_then(conv::Convolver::new)
    } else {
        None
    };
    static IDS: AtomicU32 = AtomicU32::new(0);
    let async_mode = conv.is_some() && asynchronous();
    let new = Box::new(Stream {
        dsp,
        frames: desc.frames,
        channels: desc.channels,
        status: Box::new(UnsafeCell::new(Status {
            submitted: 0,
            completed: 0,
            reserved: 0,
            result: S_OK,
        })),
        id: IDS.fetch_add(1, Ordering::Relaxed),
        asynchronous: async_mode,
        blocks: Blocks::default(),
        conv: Mutex::new(conv),
    });
    // SAFETY: checked non-null.
    unsafe {
        status.write(new.status.get().cast_const());
        stream.write(Box::into_raw(new));
    }
    S_OK
}

pub extern "system" fn XDspDeactivate(stream: *mut Stream) -> HRESULT {
    if stream.is_null() {
        return E_INVALIDARG;
    }
    // Wait for any in-flight worker block before freeing the stream.
    // SAFETY: made by `XDspActivate`, not yet deactivated.
    unsafe { &(*stream).blocks }.drain();
    // SAFETY: made by `XDspActivate`; deactivated once.
    let stream = unsafe { Box::from_raw(stream) };
    // SAFETY: the connection outlives its streams until `disconnected && active == 0`.
    let free_dsp = {
        let dsp = unsafe { &*stream.dsp };
        let mut state = dsp.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active = state.active.saturating_sub(1);
        state.disconnected && state.active == 0
    };
    if free_dsp {
        // SAFETY: disconnected and the last active stream just finished.
        drop(unsafe { Box::from_raw(stream.dsp) });
    }
    S_OK
}

/// Submits one block: mono 1024-frame convolution runs asynchronously on
/// high-priority DSP workers (`LARP_AUDIO_ASYNC`, default on) off the title's
/// mixer thread; other modes write silence and complete at once.
pub extern "system" fn XDspSubmitCommand(
    stream: *mut Stream,
    command: *const Command,
    ticket: *mut u32,
) -> HRESULT {
    if stream.is_null() || command.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a stream from `XDspActivate`, the title's command.
    let (s, command) = unsafe { (&*stream, &*command) };
    let status = s.status.get();
    // SAFETY: only the submitting thread writes `submitted`.
    let next = unsafe { std::ptr::read_volatile(&raw const (*status).submitted) }.wrapping_add(1);
    let input = if s.asynchronous {
        let copy = !command.output.is_null() && !command.input.is_null();
        s.blocks.reserve(copy, next).map(|mut block| {
            // SAFETY: mono 1024-frame convolution input block.
            let raw = unsafe { std::slice::from_raw_parts(command.input, conv::BLOCK) };
            block.clear();
            block.extend_from_slice(raw);
            block
        })
    } else {
        None
    };
    let job = Job {
        stream: s,
        input,
        title_input: command.input,
        gains: command.gains,
        output: command.output,
        ticket: next,
    };
    // SAFETY: the status block is read by title code on other threads.
    unsafe { std::ptr::write_volatile(&raw mut (*status).submitted, next) };
    if !ticket.is_null() {
        // SAFETY: optional out parameter.
        unsafe { ticket.write(next) };
    }
    if s.asynchronous {
        if let Err(job) = workers().send(s.id as usize, job) {
            run(job);
        }
    } else {
        run(job);
    }
    S_OK
}

fn run(job: Job) {
    let Job { stream, input, title_input, gains, output, ticket } = job;
    // SAFETY: stream outlives its blocks (deactivation drains `in_flight`).
    let s = unsafe { &*stream };
    let mut result = S_OK;
    if !output.is_null() {
        let mut conv = s.conv.lock().unwrap_or_else(|e| e.into_inner());
        let inline;
        let given: Option<&[f32; conv::BLOCK]> = match input.as_deref() {
            Some(copied) => copied.try_into().ok(),
            None if !title_input.is_null() && conv.is_some() => {
                // The title can convolve in place. Finish reading its input
                // before borrowing any of the same samples for output.
                // SAFETY: synchronous submission keeps the full input block live.
                inline = unsafe { title_input.cast::<[f32; conv::BLOCK]>().read_unaligned() };
                Some(&inline)
            }
            None => None,
        };
        match (conv.as_mut(), given) {
            (Some(c), Some(in_arr)) => {
                // SAFETY: output holds one block and input is a private copy.
                let out_slice = unsafe { std::slice::from_raw_parts_mut(output, conv::BLOCK) };
                let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    c.process(in_arr, gains, out_slice);
                }));
                if ran.is_err() {
                    tracing::error!("audio DSP: convolution panicked; outputting silence and disabling stream reverb");
                    out_slice.fill(0.0);
                    *conv = None;
                    result = E_FAIL;
                }
            }
            _ => {
                let samples = (s.frames * s.channels) as usize;
                // SAFETY: title's output buffer holds one block of the stream.
                unsafe { std::ptr::write_bytes(output, 0, samples) };
            }
        }
    }
    let status = s.status.get();
    // SAFETY: release fence ensures output samples are visible before `completed`.
    unsafe {
        std::ptr::write_volatile(&raw mut (*status).result, result);
        fence(Ordering::Release);
        std::ptr::write_volatile(&raw mut (*status).completed, ticket);
    }
    if s.asynchronous {
        s.blocks.complete(input);
    }
}

#[cfg(test)]
#[test]
fn full_stream_parks_until_one_completion_and_drains_after_the_last() {
    use std::sync::{Arc, mpsc};
    use std::time::Instant;

    const TIMEOUT: Duration = Duration::from_secs(2);
    let blocks = Arc::new(Blocks::default());
    let wait_for_park = |expected| {
        let start = Instant::now();
        loop {
            let state = blocks.state.lock().unwrap();
            assert_eq!(state.in_flight, expected);
            if state.waiters == 1 {
                break;
            }
            drop(state);
            assert!(start.elapsed() < TIMEOUT, "waiter did not park");
            std::thread::yield_now();
        }
    };

    let mut first = blocks.reserve(true, 1).unwrap();
    first.push(0.25);
    assert!(blocks.reserve(false, 2).is_none());
    let (sent, received) = mpsc::channel();
    let producer = Arc::clone(&blocks);
    let submit = std::thread::spawn(move || sent.send(producer.reserve(true, 3)).unwrap());
    wait_for_park(2);
    blocks.complete(Some(first));
    let third = received.recv_timeout(TIMEOUT).unwrap().unwrap();
    submit.join().unwrap();
    assert_eq!(third, [0.25]);
    assert_eq!(blocks.state.lock().unwrap().in_flight, 2);

    // A command without a copy still releases its slot. Teardown must wait
    // for the remaining command before the owner can reclaim the stream.
    blocks.complete(None);
    let (sent, received) = mpsc::channel();
    let owner = Arc::clone(&blocks);
    let deactivate = std::thread::spawn(move || {
        owner.drain();
        sent.send(()).unwrap();
    });
    wait_for_park(1);
    blocks.complete(Some(third));
    received.recv_timeout(TIMEOUT).unwrap();
    deactivate.join().unwrap();
    let state = blocks.state.lock().unwrap();
    assert_eq!((state.in_flight, state.waiters), (0, 0));
}

#[cfg(test)]
#[test]
fn disconnect_before_deactivate_frees_connection_when_last_stream_ends() {
    let mut dsp = std::ptr::null_mut();
    let mut backing = 0u8;
    assert_eq!(
        XDspConnectWithMaximumStreamLimit(
            std::ptr::from_mut(&mut backing).cast(),
            0x1_0000,
            1,
            2,
            2,
            &mut dsp
        ),
        S_OK
    );
    assert!(!dsp.is_null());
    let desc = StreamDesc {
        kind: CONVOLUTION,
        options: 0,
        frames: conv::BLOCK as u32,
        channels: 1,
        ir_floats: 0,
        ir: std::ptr::null(),
    };
    let mut status = std::ptr::null();
    let mut stream = std::ptr::null_mut();
    assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut stream), S_OK);
    // Disconnecting while a stream is active defers freeing `dsp` and rejects new streams.
    assert_eq!(XDspDisconnect(dsp), S_OK);
    let mut rejected = std::ptr::null_mut();
    assert_eq!(XDspActivate(dsp, &desc, &mut status, &mut rejected), E_OUTOFMEMORY);
    // Deactivating the last active stream frees both `stream` and `dsp`.
    assert_eq!(XDspDeactivate(stream), S_OK);
}

#[cfg(test)]
#[test]
fn in_place_convolution_silences_only_invalid_samples_across_blocks() {
    let mut dsp = Dsp {
        max_streams: 1,
        state: Mutex::new(DspState::default()),
    };
    let mut ir = vec![0.0; 4 * conv::BLOCK];
    ir[0] = 0.75;
    ir[2 * conv::BLOCK] = -0.25;
    let mut reference = conv::Convolver::new(&ir).unwrap();
    let desc = StreamDesc {
        kind: CONVOLUTION,
        options: 0,
        frames: conv::BLOCK as u32,
        channels: 1,
        ir_floats: ir.len() as u32,
        ir: ir.as_ptr(),
    };
    let mut status = std::ptr::null();
    let mut stream = std::ptr::null_mut();
    assert_eq!(
        XDspActivate(&mut dsp, &desc, &mut status, &mut stream),
        S_OK
    );
    // Tests submit synchronously. Check the damaged block, its reverb tail
    // and the first block after the two-partition ring has wrapped.
    for block in 0..3 {
        let mut samples = [0.0; conv::BLOCK];
        if block == 0 {
            samples[23] = 1.0;
        }
        let gains = [0.5, 1.0];
        let mut expected = [0.0; conv::BLOCK];
        reference.process(&samples, gains, &mut expected);
        if block == 0 {
            samples[0] = f32::NAN;
            samples[99] = f32::INFINITY;
            samples[conv::BLOCK - 1] = f32::NEG_INFINITY;
        }
        let buffer = samples.as_mut_ptr();
        let command = Command {
            gains,
            input: buffer,
            output: buffer,
            reserved: 0,
        };
        let mut ticket = 0;
        assert_eq!(XDspSubmitCommand(stream, &command, &mut ticket), S_OK);
        assert_eq!(ticket, block + 1);
        assert_eq!(samples, expected);
        assert_eq!(samples.iter().any(|&x| x != 0.0), block < 2);
    }
    assert_eq!(XDspDeactivate(stream), S_OK);
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "dsp",
        dlls: &["chad.dll"],
        exports: vec![
            hle_export!(XDspConnectWithMaximumStreamLimit),
            hle_export!(XDspDisconnect),
            hle_export!(XDspActivate),
            hle_export!(XDspDeactivate),
            hle_export!(XDspSubmitCommand),
        ],
    }
}
