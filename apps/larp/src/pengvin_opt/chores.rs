//! Ported from **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.3 `868b0c82`,
//! `apps/pengvin/src/title/native_jobs/chores/{pending,tracks,heap}.rs`, GPL-3.0-or-later).
//!
//! Three independent, BLAKE3-verified retail `1.0.2.1` CPU prefetch & loop-skip optimizations:
//! 1. **`pending_updates`** (`+0x50_074e` -> `+0x52d_f8f0`): prefetches pending-update and
//!    check Swiss-table owner pointers and vtable handlers ahead of the title's pass.
//! 2. **`track_corners`** (`+0x54d_ca56`): skips redundant track-tessellation corner work.
//! 3. **`heap_compaction`** (`+0x4f8_766a` -> `+0x4f8_7700`): prefetches upcoming live blocks
//!    6 steps ahead with `_MM_HINT_ET0` + `_MM_HINT_T0` during title heap compaction.

use super::{base, blake3_matches, expected_call};
use std::arch::x86_64::{_MM_HINT_ET0, _MM_HINT_T0, _mm_prefetch};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

#[inline(always)]
unsafe fn read<T: Copy>(at: usize) -> T {
    // SAFETY: verified retail title data structures.
    unsafe { (at as *const T).read_unaligned() }
}

#[inline(always)]
fn fetch(at: usize) {
    // SAFETY: hardware prefetch never faults on x86-64.
    unsafe { _mm_prefetch::<_MM_HINT_T0>(at as *const i8) };
}

mod pending {
    use super::*;

    const UPDATES: usize = 0x77a_e3d8;
    const CHECKS: usize = 0x77a_e3e8;
    const GROUP: usize = 0x110;
    const EMPTY: u8 = 0x80;
    const MOST: usize = 64;

    unsafe fn owners(table: usize, found: &mut [usize; MOST], mut count: usize) -> usize {
        // SAFETY: verified retail Swiss-table layout.
        unsafe {
            let groups = read::<u32>(table) as usize;
            let first = read::<usize>(table + 8);
            for group in (0..groups).map(|group| first + group * GROUP) {
                for slot in 0..16 {
                    if count == MOST {
                        return count;
                    }
                    if read::<u8>(group + slot) != EMPTY {
                        let owner = read::<usize>(group + 0x10 + slot * 0x10);
                        fetch(owner + 0x28);
                        found[count] = owner;
                        count += 1;
                    }
                }
            }
            count
        }
    }

    unsafe fn ahead(image_base: usize) {
        // SAFETY: verified retail globals and handler chains.
        unsafe {
            let mut found = [0; MOST];
            let count = owners(image_base + UPDATES, &mut found, 0);
            let count = owners(image_base + CHECKS, &mut found, count);
            for owner in &mut found[..count] {
                *owner = read(*owner + 0x28);
                if *owner != 0 {
                    fetch(*owner);
                }
            }
            for &handler in &found[..count] {
                if handler != 0 {
                    fetch(read::<usize>(handler) + 0x10);
                }
            }
        }
    }

    unsafe extern "win64" fn run() {
        let image_base = base();
        // SAFETY: verified retail function signature.
        unsafe {
            ahead(image_base);
            let orig: unsafe extern "win64" fn() = std::mem::transmute(image_base + 0x52d_f8f0);
            orig();
        }
    }

    pub(super) unsafe fn install(image_base: usize, size: usize) -> bool {
        if 0x52d_fc36 > size {
            return false;
        }
        // SAFETY: bounds verified above against mapped retail image.
        let same = unsafe {
            blake3_matches(
                image_base,
                0x52d_f8f0,
                0x52d_fb90,
                "954e3f60247a1b5ecb3cfe32f52b02e4b1c3892350f97f0411f98b48dcf741e3",
            ) && blake3_matches(
                image_base,
                0x52d_fb90,
                0x52d_fc36,
                "f2570a0f5413ab25984ab68469db00afd3acefa3d287db1695d08e836a453d67",
            )
        };
        if !same {
            tracing::warn!("pengvin_opt::chores: pending_updates instructions differ, keeping title");
            return false;
        }
        let expected = expected_call(0x50_074e, 0x52d_f8f0);
        // SAFETY: verified call site and full callee hashes before title start.
        match unsafe { larp_loader::call_site(image_base + 0x50_074e, &expected, run as *const () as usize) } {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "pengvin_opt::chores: pending_updates not placed");
                false
            }
        }
    }
}

mod tracks {
    use super::*;

    static BUILT: AtomicUsize = AtomicUsize::new(0);

    #[unsafe(naked)]
    unsafe extern "win64" fn corners() {
        core::arch::naked_asm!(
            "mov r15d, 0x68",
            "jmp qword ptr [rip + {built}]",
            built = sym BUILT,
        );
    }

    pub(super) unsafe fn install(image_base: usize, size: usize) -> bool {
        if 0x54d_cda7 > size {
            return false;
        }
        // SAFETY: bounds verified above against mapped retail image.
        let same = unsafe {
            blake3_matches(
                image_base,
                0x54d_c660,
                0x54d_cda7,
                "65777dc0d7aa384e9beb0b76a9c7a01f7b067556e3141082260a0b2f7982445f",
            ) && blake3_matches(
                image_base,
                0xf9_2890,
                0xf9_2ced,
                "c943220f577e567da392e690b9c6ff8ce0e38e7a541fc88a20851e3ab86d470d",
            )
        };
        if !same {
            tracing::warn!("pengvin_opt::chores: track_corners instructions differ, keeping title");
            return false;
        }
        BUILT.store(image_base + 0x54d_ca85, Ordering::Release);
        const EXPECTED: [u8; 6] = [0x41, 0xbf, 0x68, 0x00, 0x00, 0x00];
        // SAFETY: verified exact 6-byte `mov r15d, 0x68` and full function hashes before title start.
        match unsafe { larp_loader::replace(image_base + 0x54d_ca56, &EXPECTED, corners as *const () as usize) } {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "pengvin_opt::chores: track_corners not placed");
                false
            }
        }
    }
}

mod heap {
    use super::*;

    const END: usize = 0x9e4_e9e0;
    const HEAD: usize = 0x10;
    const TAKEN: u64 = 1 << 16;
    const LEAD: u32 = 6;
    const STEPS: u32 = 2;

    thread_local! {
        static FRONT: Cell<(usize, u32)> = const { Cell::new((0, 0)) };
    }

    fn size(head: u64) -> usize {
        (head >> 16) as usize & 0xffff_ffff_fff0
    }

    unsafe extern "win64" fn compact(budget: i32) {
        FRONT.set((0, 0));
        // SAFETY: verified retail function signature.
        unsafe {
            let orig: extern "win64" fn(i32) = std::mem::transmute(base() + 0x4f8_7510);
            orig(budget);
        }
    }

    unsafe extern "win64" fn moved(block: usize, by: isize) {
        let image_base = base();
        // SAFETY: verified retail heap block header layout.
        unsafe {
            let end = read::<usize>(image_base + END);
            let gap = block + size(read(block - HEAD));
            let next = gap + size(read(gap)) + HEAD;
            let (mut front, mut lead) = match FRONT.get() {
                (front, lead) if front > next => (front, lead.saturating_sub(1)),
                _ => (next, 0),
            };
            for _ in 0..STEPS {
                if lead == LEAD || front >= end {
                    break;
                }
                let head = read::<u64>(front);
                if head & TAKEN != 0 {
                    _mm_prefetch::<_MM_HINT_ET0>(read::<usize>(front + HEAD) as *const i8);
                    lead += 1;
                }
                front += size(head) + HEAD;
                fetch(front);
            }
            FRONT.set((front, lead));
            let orig: extern "win64" fn(usize, isize) = std::mem::transmute(image_base + 0x4f8_7700);
            orig(block, by);
        }
    }

    pub(super) unsafe fn install(image_base: usize, image_size: usize) -> bool {
        if 0x4f8_78e2 > image_size {
            return false;
        }
        // SAFETY: bounds verified above against mapped retail image.
        let same = unsafe {
            blake3_matches(
                image_base,
                0x4f8_7510,
                0x4f8_76fa,
                "281afcbf60222c86c536499d84ad763dd0fa82b615e4443fad2a2eb0d39de3d5",
            ) && blake3_matches(
                image_base,
                0x4f8_7700,
                0x4f8_78e2,
                "a778b31dbac891abc98e7e1eb6880d4141a1d3b5a0121c88ac7018fa2a354779",
            )
        };
        if !same {
            tracing::warn!("pengvin_opt::chores: heap_compaction instructions differ, keeping title");
            return false;
        }
        let calls = [
            (image_base + 0x47a_e0cd, expected_call(0x47a_e0cd, 0x4f8_7510), compact as *const () as usize),
            (image_base + 0x4f8_766a, expected_call(0x4f8_766a, 0x4f8_7700), moved as *const () as usize),
        ];
        // SAFETY: verified call sites and full callee hashes before title start.
        match unsafe { super::super::call_sites_group("chores_heap", &calls) } {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "pengvin_opt::chores: heap_compaction not placed");
                false
            }
        }
    }
}

/// # Safety
/// `base..base + size` must be the mapped verified retail image with no title threads running.
pub(super) unsafe fn install(image_base: usize, size: usize) {
    // SAFETY: forwarded from caller.
    let p = unsafe { pending::install(image_base, size) };
    let t = unsafe { tracks::install(image_base, size) };
    let h = unsafe { heap::install(image_base, size) };
    if p || t || h {
        tracing::info!(
            pending_updates = p,
            track_corners = t,
            heap_compaction = h,
            "pengvin_opt::chores: prefetch and track-tessellation optimizations active"
        );
    }
}
