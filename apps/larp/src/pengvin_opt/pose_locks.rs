//! Ported from **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.3 `868b0c82`,
//! `apps/pengvin/src/title/native_jobs/pose_locks.rs`, GPL-3.0-or-later).
//!
//! Fast-paths skipped animation pose nodes in retail `1.0.2.1` (`+0x50e_4750`,
//! `+0x21_7e10`, `+0x50e_4b70`, `+0x50e_49a0`) and NOPs two redundant lock
//! re-checks (`+0x21_7e40`, `+0x50e_4b8f`), avoiding unnecessary lock/step work
//! on animation threads.

use super::{blake3_matches, call_sites_group, expected_call, patch_group};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

const STEP: usize = 0x50e_4750;
const FIRST: usize = 0x21_7e10;
const SECOND: usize = 0x50e_4b70;
const SKIPS: usize = 0x50e_49a0;
const WAIT: usize = 0x6180;
const WAKE: usize = 0x62d0;

const LOCK: usize = 8;
const STATE: usize = 0x60;
const FREE: i64 = 1 << 32;
const KEEP_GOING: [u8; 6] = [0x66, 0x0f, 0x1f, 0x44, 0x00, 0x00];

type Slow = unsafe extern "win64" fn(*mut i64, u32, *mut i64) -> u8;

struct Title {
    skips: unsafe extern "win64" fn(usize, usize) -> u8,
    first: unsafe extern "win64" fn(usize, f32, u8) -> u8,
    second: unsafe extern "win64" fn(usize, u8),
    wait: Slow,
    wake: Slow,
}

static TITLE: OnceLock<Title> = OnceLock::new();

#[inline(always)]
unsafe fn read<T: Copy>(at: usize) -> T {
    // SAFETY: caller guarantees valid title struct address.
    unsafe { (at as *const T).read_unaligned() }
}

#[inline(always)]
unsafe fn write<T>(at: usize, value: T) {
    // SAFETY: caller guarantees valid title struct address.
    unsafe { (at as *mut T).write_unaligned(value) }
}

impl Title {
    unsafe fn skips(&self, node: usize) -> bool {
        // SAFETY: title pose node layout verified by full-function BLAKE3 hashes.
        unsafe { (self.skips)(read(node + 0x20), read(node + 0x28)) != 0 }
    }

    unsafe fn take(&self, node: usize) {
        // SAFETY: aligned atomic lock word in title pose node.
        let lock = unsafe { AtomicI64::from_ptr((node + LOCK) as *mut i64) };
        let mut seen = lock.load(Ordering::Acquire);
        loop {
            if seen >= FREE {
                match lock.compare_exchange(seen, seen - FREE, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => return,
                    Err(now) => seen = now,
                }
            } else if unsafe { (self.wait)(lock.as_ptr(), 1, &mut seen) } != 0 {
                return;
            }
        }
    }

    unsafe fn give_back(&self, node: usize) {
        // SAFETY: aligned atomic lock word in title pose node.
        let lock = unsafe { AtomicI64::from_ptr((node + LOCK) as *mut i64) };
        let mut seen = lock.load(Ordering::Acquire);
        while seen < FREE {
            if seen >= 0 {
                match lock.compare_exchange(seen, seen + FREE, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => return,
                    Err(now) => seen = now,
                }
            } else if unsafe { (self.wake)(lock.as_ptr(), 1, &mut seen) } != 0 {
                return;
            }
        }
    }

    unsafe fn skipped(&self, node: usize, begins: u8) -> bool {
        // SAFETY: forwarded from verified call sites.
        unsafe {
            if !self.skips(node) {
                return false;
            }
            if begins != 0 {
                self.take(node);
            } else {
                self.give_back(node);
            }
            true
        }
    }
}

unsafe extern "win64" fn first(node: usize, seconds: f32, begins: u8) -> u8 {
    let title = TITLE.get().unwrap();
    // SAFETY: verified call site signature.
    unsafe {
        if title.skipped(node, begins) {
            1
        } else {
            (title.first)(node, seconds, begins)
        }
    }
}

unsafe extern "win64" fn second(node: usize, begins: u8) {
    let title = TITLE.get().unwrap();
    // SAFETY: verified call site signature.
    unsafe {
        if !title.skipped(node, begins) {
            (title.second)(node, begins);
        }
    }
}

unsafe extern "win64" fn leave(owner: usize, clip: usize, step: usize, is_first: u8) -> u8 {
    let title = TITLE.get().unwrap();
    // SAFETY: verified `STEP` frame registers (`rsi` = step, `r15d` = is_first).
    unsafe {
        if (title.skips)(owner, clip) == 0 {
            return 0;
        }
        let state: u8 = read(step + STATE);
        let between = if is_first != 0 { 1 } else { 2 };
        if state & between == 0 {
            write(step + STATE, state | between);
            title.give_back(read(step + 0x50));
        }
        1
    }
}

#[unsafe(naked)]
unsafe extern "win64" fn leaves() {
    core::arch::naked_asm!("mov r8, rsi", "mov r9d, r15d", "jmp {}", sym leave);
}

/// # Safety
/// `base..base + size` must be the mapped verified retail image with no title threads running.
pub(super) unsafe fn install(base: usize, size: usize) {
    // `WAIT` (`+0x6180`) is called unaltered through its entry point and
    // contains a static TLS read (`gs:[0x58]`) rewritten at load time by
    // `larp-loader::tls`, so its in-memory bytes intentionally differ from the
    // disk digest (already verified by `RETAIL_BLAKE3`). Verify all five
    // non-TLS functions (`STEP`, `FIRST`, `SECOND`, `SKIPS`, `WAKE`).
    let code: [(&str, usize, usize, &str); 5] = [
        (
            "STEP",
            STEP,
            0x50e_4996,
            "0752e17cb4eac17c12ed2b2d674bbe811e38ce20c33b34402851d140d2e0444a",
        ),
        (
            "FIRST",
            FIRST,
            0x21_8096,
            "e4a11d0c5d9c519c95b0df680f79a2da31138ab2c2d69a0845c390ad0d54f90f",
        ),
        (
            "SECOND",
            SECOND,
            0x50e_4de3,
            "25e2648d3806e708f98f879dcacfd8cfbc5ba231ecd1275157a496b4d6fed303",
        ),
        (
            "SKIPS",
            SKIPS,
            0x50e_49ec,
            "2af867767e7a9518e63e4e1dc140df0f7c2a45732f3fdf6df9307aa6ceb4721b",
        ),
        (
            "WAKE",
            WAKE,
            0x63e3,
            "a43b472b7b515063947a8638966d30b73bc4c80d7fcba702a99c3c785f2a6a8c",
        ),
    ];
    for &(name, start, end, digest) in &code {
        if end > size || !unsafe { blake3_matches(base, start, end, digest) } {
            tracing::warn!(
                func = name,
                rva = format_args!("{start:#x}"),
                "pengvin_opt::pose_locks: keeping title pose locks (instructions differ)"
            );
            return;
        }
    }
    // SAFETY: all 6 functions verified byte-for-byte via BLAKE3.
    let functions = unsafe {
        Title {
            skips: std::mem::transmute::<usize, unsafe extern "win64" fn(usize, usize) -> u8>(base + SKIPS),
            first: std::mem::transmute::<usize, unsafe extern "win64" fn(usize, f32, u8) -> u8>(base + FIRST),
            second: std::mem::transmute::<usize, unsafe extern "win64" fn(usize, u8)>(base + SECOND),
            wait: std::mem::transmute::<usize, Slow>(base + WAIT),
            wake: std::mem::transmute::<usize, Slow>(base + WAKE),
        }
    };
    if TITLE.set(functions).is_err() {
        return;
    }
    let (first_fn, second_fn) = (first as *const () as usize, second as *const () as usize);
    let calls = [
        (base + 0x50e_477f, expected_call(0x50e_477f, SKIPS), leaves as *const () as usize),
        (base + 0x50e_4815, expected_call(0x50e_4815, FIRST), first_fn),
        (base + 0x50e_4862, expected_call(0x50e_4862, FIRST), first_fn),
        (base + 0x50e_48a3, expected_call(0x50e_48a3, FIRST), first_fn),
        (base + 0x50e_48eb, expected_call(0x50e_48eb, SECOND), second_fn),
        (base + 0x50e_4906, expected_call(0x50e_4906, SECOND), second_fn),
        (base + 0x50e_4951, expected_call(0x50e_4951, SECOND), second_fn),
    ];
    // SAFETY: all 7 direct call sites verified and patched all-or-nothing before title start.
    if let Err(error) = unsafe { call_sites_group("pose_locks", &calls) } {
        tracing::warn!(%error, "pengvin_opt::pose_locks: keeping title pose locks");
        return;
    }
    let looks_again = [
        (base + 0x21_7e40, &KEEP_GOING[..]),
        (base + 0x50e_4b8f, &KEEP_GOING[..]),
    ];
    // SAFETY: verified offsets inside `FIRST` and `SECOND`; NOPs redundant re-checks.
    if let Err(error) = unsafe { patch_group("pose_locks_nops", &looks_again) } {
        tracing::warn!(%error, "pengvin_opt::pose_locks: redundant lock re-check NOPs skipped");
    }
    tracing::info!("pengvin_opt::pose_locks: skipped-node animation pose lock fast path active");
}
