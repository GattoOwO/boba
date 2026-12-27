//! Ported from **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.3 `868b0c82`,
//! `apps/pengvin/src/title/mixer/chains.rs`, GPL-3.0-or-later).
//!
//! Replaces audio effect chain clear dispatch (`+0x83_fc69` / `+0x7_b99d`) with
//! an atomic pending-clear counter and skips redundant effect `swap` / `tune`
//! calls while clears are pending.

use super::{call_sites_group, expected_call, patch_group};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

const CLEAR: usize = 0x83_fc69;
const CLEARED: usize = 0x7_b99d;
const SWAP: usize = 0x83_fbc0;
const TUNE: usize = 0x50e_5c00;
const FIRST_SWAP: usize = 0x83_fb31;
const FIRST_TUNE: usize = 0x83_fb44;
const LATER_SWAP: usize = 0x50e_5bb6;

const CLEARS_ON_THE_WAY: usize = 0x80d;
const NUMBERS: usize = 0x38;
const IN_PLACE: usize = 0xd4;
const HOLDS_EARLIER: usize = 0xd5;

const SENDS_A_CLEAR: [u8; 23] = [
    0x48, 0x89, 0xf1, 0xba, 0x09, 0x00, 0x00, 0x00, 0x41, 0xb0, 0x01, 0xc6, 0x86, 0x0c, 0x08, 0x00,
    0x00, 0x00, 0xe8, 0x00, 0xbd, 0x83, 0xff,
];
const COUNTS_A_CLEAR: [u8; 23] = [
    0xc6, 0x86, 0x0c, 0x08, 0x00, 0x00, 0x00, 0xf0, 0xfe, 0x86, 0x0d, 0x08, 0x00, 0x00, 0x66, 0x0f,
    0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const FORGETS_ALL_CLEARS: [u8; 7] = [0x44, 0x88, 0x81, 0x0d, 0x08, 0x00, 0x00];
const FORGETS_ONE_CLEAR: [u8; 7] = [0xf0, 0xfe, 0x89, 0x0d, 0x08, 0x00, 0x00];

type Step = unsafe extern "win64" fn(usize, usize, usize, usize);

static BASE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "win64" fn swap(chain: usize, effects: usize, group: usize, values: usize) {
    // SAFETY: verified retail effect-chain layout.
    unsafe {
        let holds_earlier = ((chain + HOLDS_EARLIER) as *const u8).read() != 0;
        let clears = AtomicU8::from_ptr((group + CLEARS_ON_THE_WAY) as *mut u8);
        if !holds_earlier && clears.load(Ordering::Acquire) != 0 {
            return;
        }
        let original: Step = std::mem::transmute(BASE.load(Ordering::Relaxed) + SWAP);
        original(chain, effects, group, values);
    }
}

unsafe extern "win64" fn tune(group: usize, values: usize, effects: usize, numbers: usize) {
    // SAFETY: verified retail effect-chain layout.
    unsafe {
        if ((numbers - NUMBERS + IN_PLACE) as *const u8).read() == 0 {
            return;
        }
        let original: Step = std::mem::transmute(BASE.load(Ordering::Relaxed) + TUNE);
        original(group, values, effects, numbers);
    }
}

/// # Safety
/// `base..base + size` must be the mapped verified retail image with no title threads running.
pub(super) unsafe fn install(base: usize, size: usize) {
    let holds = |at: usize, code: &[u8]| {
        at.checked_add(code.len()).is_some_and(|end| end <= size)
            // SAFETY: bounds checked above against mapped retail image.
            && unsafe { std::slice::from_raw_parts((base + at) as *const u8, code.len()) } == code
    };
    if !holds(CLEAR, &SENDS_A_CLEAR) || !holds(CLEARED, &FORGETS_ALL_CLEARS) {
        tracing::warn!("pengvin_opt::mixer_chains: keeping title sound-effect chains (instructions differ)");
        return;
    }
    BASE.store(base, Ordering::Relaxed);
    let (swap_fn, tune_fn) = (swap as *const () as usize, tune as *const () as usize);
    let calls = [
        (base + FIRST_SWAP, expected_call(FIRST_SWAP, SWAP), swap_fn),
        (base + FIRST_TUNE, expected_call(FIRST_TUNE, TUNE), tune_fn),
        (base + LATER_SWAP, expected_call(LATER_SWAP, SWAP), swap_fn),
    ];
    let counts = [
        (base + CLEAR, &COUNTS_A_CLEAR[..]),
        (base + CLEARED, &FORGETS_ONE_CLEAR[..]),
    ];
    // Verify call sites first so we never patch clear counters if a call site differs.
    if calls.iter().any(|&(at, exp, _)| {
        // SAFETY: mapped verified retail image.
        unsafe { std::slice::from_raw_parts(at as *const u8, 5) != exp }
    }) {
        tracing::warn!("pengvin_opt::mixer_chains: keeping title sound-effect chains (call sites differ)");
        return;
    }
    // SAFETY: both clear-counter sites and all 3 call sites verified above before title start.
    if let Err(error) = unsafe { patch_group("mixer_chains_counts", &counts) } {
        tracing::warn!(%error, "pengvin_opt::mixer_chains: keeping title sound-effect chains");
        return;
    }
    if let Err(error) = unsafe { call_sites_group("mixer_chains_calls", &calls) } {
        let rollback = [
            (base + CLEAR, &SENDS_A_CLEAR[..]),
            (base + CLEARED, &FORGETS_ALL_CLEARS[..]),
        ];
        let _ = unsafe { patch_group("mixer_chains_rollback", &rollback) };
        tracing::warn!(%error, "pengvin_opt::mixer_chains: keeping title sound-effect chains");
        return;
    }
    tracing::info!("pengvin_opt::mixer_chains: atomic effect-chain clear batching active");
}
