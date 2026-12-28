//! Spin and contention fixes on three hot retail `1.0.2.1` title paths, ported
//! from **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.3 `868b0c82`,
//! `crates/pengvin-game/src/spin_fixes.rs`, GPL-3.0-or-later, originally adapted
//! from `larp-more-better`'s `spin_fixes` and extended with thread-local 8 KiB
//! per-frame bump-allocator slices).
//!
//! Each site compares its exact bytes before writing and is left untouched with
//! a warning if they differ; all three install independently:
//!
//! 1. **`sysCriticalSectionToken::Lock` (`+0x4B8A`)**: replaces the blind
//!    `lock cmpxchg` spin loop (which calls a `pause; ret` leaf every iteration
//!    and forces exclusive cache-line ownership on every spinning core) with an
//!    inline test-and-test-and-set spin capped at [`CRITICAL_SPIN_CAP`].
//! 2. **2048-slot MPMC job queue pop (`+0x4D9_DA60`)**: rewritten in place
//!    inside its 80-byte body + padding with `pause` before retry on a lost CAS
//!    or unpublished slot. Preserves the first 15 bytes verbatim for full
//!    compatibility with `larp_hle::joinwake`.
//! 3. **`g_frameheap` bump allocator (`+0x3_1E30`) + per-frame thread-local
//!    8 KiB slices (`+0x267_84B0`)**: eliminates two 64-bit `div` loops (GCD +
//!    alignment) on every allocation and satisfies small (`<= 1 KiB`) per-frame
//!    allocations from lock-free per-thread 8 KiB slices, falling back cleanly
//!    to the title's original allocator on overflow or zero alignment.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Maximum spin iterations before falling through to the title's slow wait.
pub const CRITICAL_SPIN_CAP: u32 = 1024;

/// Owner word of a free critical section lock.
const CS_FREE: u64 = 0xFFFF_FFFF_0000_0000;

const CRITICAL_SPIN_AT: usize = 0x4B8A;
/// `test ebp, ebp; je slow; movabs r14, FREE; spin: mov rax, r14; lock cmpxchg [rsi], r15;
/// je acquired; call pause; dec ebp; jne spin`.
const CRITICAL_SPIN: [u8; 33] = [
    0x85, 0xED, 0x74, 0x1D, 0x49, 0xBE, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x4C,
    0x89, 0xF0, 0xF0, 0x4C, 0x0F, 0xB1, 0x3E, 0x74, 0x3D, 0xE8, 0x79, 0x6A, 0xF4, 0x04, 0xFF,
    0xCD, 0x75, 0xED,
];
const CRITICAL_SLOW: usize = 0x4BAB;
const CRITICAL_ACQUIRED: usize = 0x4BDF;
const CRITICAL_SLOW_HEAD: [u8; 13] = [
    0x49, 0xBE, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x4C, 0x39, 0xF3,
];
const CRITICAL_ACQUIRED_CODE: [u8; 7] = [0xC7, 0x46, 0x10, 0x01, 0x00, 0x00, 0x00];

/// Stand-in spin phase: `RSI` = lock, `R15` = desired owner word, `EBP` = spin
/// count; `R14` and `RAX` are scratch.
fn critical_spin_stub(base: usize) -> Vec<u8> {
    let mut code = vec![0x85, 0xED, 0x74, 0x00]; // test ebp, ebp; jz exhausted
    let to_exhausted = code.len() - 1;
    code.push(0xB8); // mov eax, CAP
    code.extend(CRITICAL_SPIN_CAP.to_le_bytes());
    code.extend([0x39, 0xC5, 0x0F, 0x47, 0xE8]); // cmp ebp, eax; cmova ebp, eax
    code.extend([0x49, 0xBE]); // movabs r14, FREE
    code.extend(CS_FREE.to_le_bytes());
    let spin = code.len();
    code.extend([0x48, 0x8B, 0x06]); // mov rax, [rsi]
    code.extend([0x4C, 0x39, 0xF0, 0x75, 0x07]); // cmp rax, r14; jne pause
    code.extend([0xF0, 0x4C, 0x0F, 0xB1, 0x3E]); // lock cmpxchg [rsi], r15
    code.extend([0x74, 0x00]); // je acquired
    let to_acquired = code.len() - 1;
    code.extend([0xF3, 0x90, 0xFF, 0xCD, 0x75]); // pause; dec ebp; jnz spin
    code.push((spin as isize - (code.len() + 1) as isize) as i8 as u8);
    let exhausted = code.len();
    code.extend(larp_loader::absolute_jump(base + CRITICAL_SLOW));
    let acquired = code.len();
    code.extend(larp_loader::absolute_jump(base + CRITICAL_ACQUIRED));
    code[to_exhausted] = (exhausted - (to_exhausted + 1)) as u8;
    code[to_acquired] = (acquired - (to_acquired + 1)) as u8;
    code
}

const MPMC_POP_AT: usize = 0x4D9_DA60;
const MPMC_POP: [u8; 80] = [
    0x8B, 0x41, 0x04, 0x41, 0x89, 0xC0, 0x89, 0xC2, 0x41, 0x81, 0xE0, 0xFF, 0x07, 0x00, 0x00, 0x8D,
    0x42, 0x01, 0x46, 0x8B, 0x4C, 0x81, 0x08, 0x41, 0x39, 0xC1, 0x75, 0x20, 0x89, 0xD0, 0xF0, 0x44,
    0x0F, 0xB1, 0x49, 0x04, 0x39, 0xC2, 0x75, 0xDB, 0x4A, 0x8B, 0x84, 0xC1, 0x08, 0x20, 0x00, 0x00,
    0x81, 0xC2, 0x00, 0x08, 0x00, 0x00, 0x42, 0x89, 0x54, 0x81, 0x08, 0xC3, 0x79, 0xC2, 0x31, 0xC0,
    0xC3, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC,
];
const MPMC_POP_PAUSED: [u8; 80] = [
    0x8B, 0x41, 0x04, 0x41, 0x89, 0xC0, 0x89, 0xC2, 0x41, 0x81, 0xE0, 0xFF, 0x07, 0x00, 0x00, 0x8D,
    0x42, 0x01, 0x46, 0x8B, 0x4C, 0x81, 0x08, 0x41, 0x39, 0xC1, 0x75, 0x20, 0x89, 0xD0, 0xF0, 0x44,
    0x0F, 0xB1, 0x49, 0x04, 0x39, 0xC2, 0x75, 0x1A, 0x4A, 0x8B, 0x84, 0xC1, 0x08, 0x20, 0x00, 0x00,
    0x81, 0xC2, 0x00, 0x08, 0x00, 0x00, 0x42, 0x89, 0x54, 0x81, 0x08, 0xC3, 0x78, 0x08, 0xF3, 0x90,
    0xEB, 0xBE, 0xF3, 0x90, 0xEB, 0xBD, 0x31, 0xC0, 0xC3, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC,
];

const FRAMEHEAP_AT: usize = 0x3_1E30;
const FRAMEHEAP_ENTRY: [u8; 16] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38,
];
const FRAMEHEAP_LEAS: [(usize, [u8; 7], usize); 5] = [
    (0x3_1E45, [0x48, 0x8D, 0x15, 0x74, 0x67, 0x1D, 0x06], 0x620_85C0),
    (0x3_1EB2, [0x48, 0x8D, 0x0D, 0xE7, 0xC3, 0x77, 0x07], 0x77A_E2A0),
    (0x3_1EB9, [0x48, 0x8D, 0x35, 0x50, 0xC4, 0x77, 0x07], 0x77A_E310),
    (0x3_1ECE, [0x48, 0x8D, 0x0D, 0xFB, 0xC2, 0x77, 0x07], 0x77A_E1D0),
    (0x3_1EE0, [0x48, 0x8D, 0x05, 0x59, 0xC4, 0x77, 0x07], 0x77A_E340),
];
const FRAMEHEAP_BUFFER_STRIDE: usize = 0x18;
const FRAMEHEAP_TURN_AT: usize = 0x267_84B0;
const FRAMEHEAP_TURN: [u8; 7] = [0x0F, 0xB6, 0x05, 0x4D, 0x5E, 0x13, 0x05];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Placed,
    Differs,
    Failed(&'static str),
}

fn lea_target(at: usize, lea: &[u8; 7]) -> usize {
    let displacement = i32::from_le_bytes([lea[3], lea[4], lea[5], lea[6]]);
    (at + lea.len()).wrapping_add_signed(displacement as isize)
}

unsafe fn holds(base: usize, size: usize, rva: usize, expected: &[u8]) -> bool {
    rva.checked_add(expected.len()).is_some_and(|end| end <= size)
        // SAFETY: inside mapped image bounds verified above.
        && unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) } == expected
}

/// Advances the per-thread `g_frameheap` slice epoch on every frame flip.
/// Driven directly from `heap_events::flipping()` when `heap_events` already
/// owns the `frameheap_flip` detour at `+0x267_84B0`.
#[inline]
pub(super) fn on_frame_turn() {
    frameheap::bump_epoch();
}

/// # Safety
/// The retail image is mapped at `base` for `size` bytes, stays mapped, and no title thread runs.
pub(super) unsafe fn install(base: usize, size: usize) {
    // SAFETY: forwarded from caller.
    let done = unsafe {
        [
            ("critical section spin", critical_lock(base, size)),
            ("MPMC job pop", mpmc_pop(base, size)),
            ("frame heap bump", frameheap::install(base, size)),
        ]
    };
    let mut placed = 0u32;
    for (what, outcome) in done {
        match outcome {
            Outcome::Placed => placed += 1,
            other => tracing::warn!(?other, "pengvin_opt::spin_fixes: {what} left as it is"),
        }
    }
    if placed > 0 {
        tracing::info!(placed, "pengvin_opt::spin_fixes: TTAS lock, paused MPMC pop, and lock-free frame-heap slices active");
    }
}

unsafe fn critical_lock(base: usize, size: usize) -> Outcome {
    // SAFETY: forwarded from caller.
    let ours = unsafe {
        holds(base, size, CRITICAL_SPIN_AT, &CRITICAL_SPIN)
            && holds(base, size, CRITICAL_SLOW, &CRITICAL_SLOW_HEAD)
            && holds(base, size, CRITICAL_ACQUIRED, &CRITICAL_ACQUIRED_CODE)
    };
    if !ours {
        return Outcome::Differs;
    }
    // SAFETY: whole instructions no outside branch enters; stub preserves all live registers.
    match unsafe {
        larp_loader::jump_stub(base + CRITICAL_SPIN_AT, &CRITICAL_SPIN, &critical_spin_stub(base))
    } {
        Ok(()) => Outcome::Placed,
        Err(error) => {
            tracing::warn!(%error, "pengvin_opt::spin_fixes: critical section stub");
            Outcome::Failed("stub placement failed")
        }
    }
}

unsafe fn mpmc_pop(base: usize, size: usize) -> Outcome {
    // SAFETY: forwarded from caller.
    if !unsafe { holds(base, size, MPMC_POP_AT, &MPMC_POP) } {
        return Outcome::Differs;
    }
    // SAFETY: verified whole leaf and its int3 padding.
    match unsafe { larp_loader::patch(base + MPMC_POP_AT, &MPMC_POP, &MPMC_POP_PAUSED) } {
        Ok(()) => Outcome::Placed,
        Err(_) => Outcome::Failed("patch failed"),
    }
}

mod frameheap {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::AtomicU32;

    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static TABLES: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];
    static TURN: AtomicUsize = AtomicUsize::new(0);
    static EPOCH: AtomicU32 = AtomicU32::new(0);

    type Alloc = extern "win64" fn(u64, u64, u64, u64, u64) -> u64;

    const PIECE: u32 = 8192;
    const SMALL: u32 = 1024;
    const HEAPS: usize = 6;

    #[derive(Clone, Copy)]
    struct Piece {
        epoch: u32,
        start: u32,
        end: u32,
    }

    thread_local! {
        static PIECES: [[Cell<Piece>; 2]; HEAPS] = const {
            [const { [const { Cell::new(Piece { epoch: 0, start: 0, end: 0 }) }; 2] }; HEAPS]
        };
    }

    impl Piece {
        #[inline(always)]
        fn take(&mut self, size: u32, reverse: bool, delta: u64, align: u64) -> Option<u32> {
            if reverse {
                let top = self.end.checked_sub(size)? & 0xFFFF_FF80;
                let placed = u32::try_from(align_down(u64::from(top), delta, align)).ok()?;
                if placed > top || placed < self.start {
                    return None;
                }
                self.end = placed;
                Some(placed)
            } else {
                let placed = u32::try_from(align_up(u64::from(self.start), delta, align)).ok()?;
                let end = placed.checked_add(size)?;
                if placed < self.start || end > self.end {
                    return None;
                }
                self.start = end;
                Some(placed)
            }
        }
    }

    #[inline(always)]
    fn small(
        state: &AtomicU64,
        heap: usize,
        size: u32,
        reverse: bool,
        delta: u64,
        align: u64,
    ) -> Option<u32> {
        if size == 0 || size > SMALL || align > u64::from(SMALL) || heap >= HEAPS {
            return None;
        }
        let epoch = EPOCH.load(Ordering::Acquire);
        if epoch == 0 {
            return None;
        }
        PIECES
            .try_with(|pieces| {
                let slot = &pieces[heap][usize::from(reverse)];
                let mut piece = slot.get();
                if piece.epoch == epoch
                    && let Some(placed) = piece.take(size, reverse, delta, align)
                {
                    slot.set(piece);
                    return Some(placed);
                }
                let start = bump(state, PIECE, reverse, delta, 128)?;
                piece = Piece {
                    epoch,
                    start,
                    end: start + PIECE,
                };
                let placed = piece.take(size, reverse, delta, align);
                slot.set(piece);
                placed
            })
            .ok()
            .flatten()
    }

    #[inline]
    pub(super) fn bump_epoch() {
        EPOCH.store(EPOCH.load(Ordering::Relaxed).wrapping_add(1).max(1), Ordering::Release);
    }

    extern "win64" fn turn() {
        // SAFETY: `detour` published the relocated entry before this hook could run.
        let original = unsafe {
            std::mem::transmute::<usize, extern "win64" fn()>(TURN.load(Ordering::Acquire))
        };
        original();
        bump_epoch();
    }

    fn gcd(mut u: u64, mut v: u64) -> u64 {
        if u == 0 || v == 0 {
            return u | v;
        }
        let shift = (u | v).trailing_zeros();
        u >>= u.trailing_zeros();
        loop {
            v >>= v.trailing_zeros();
            if u > v {
                std::mem::swap(&mut u, &mut v);
            }
            v -= u;
            if v == 0 {
                return u << shift;
            }
        }
    }

    #[inline(always)]
    pub(super) fn lcm(table: u64, caller: u64) -> Option<u64> {
        if table == 0 || caller == 0 {
            return None;
        }
        if table.is_power_of_two()
            && caller.is_power_of_two()
            && table.trailing_zeros() + caller.trailing_zeros() < 64
        {
            return Some(table.max(caller));
        }
        if table == 0x30 && caller.is_power_of_two() && caller <= 1 << 57 {
            return Some(if caller <= 16 { 0x30 } else { caller * 3 });
        }
        let lcm = table.wrapping_mul(caller) / gcd(table, caller);
        (lcm != 0).then_some(lcm)
    }

    #[inline(always)]
    fn rem(x: u64, align: u64) -> u64 {
        if align.is_power_of_two() { x & (align - 1) } else { x % align }
    }

    #[inline(always)]
    pub(super) fn align_up(off: u64, delta: u64, align: u64) -> u64 {
        let sum = delta.wrapping_add(off);
        if rem(sum, align) == 0 {
            off
        } else {
            align
                .wrapping_add(off)
                .wrapping_sub(1)
                .wrapping_sub(rem(align.wrapping_add(sum).wrapping_sub(1), align))
        }
    }

    #[inline(always)]
    pub(super) fn align_down(off: u64, delta: u64, align: u64) -> u64 {
        off.wrapping_sub(rem(delta.wrapping_add(off), align))
    }

    pub(super) fn bump(
        state: &AtomicU64,
        size: u32,
        reverse: bool,
        delta: u64,
        align: u64,
    ) -> Option<u32> {
        const MAX_OFFSET: u32 = i32::MAX as u32;
        if size > MAX_OFFSET || align == 0 || align > u64::from(MAX_OFFSET) {
            return None;
        }
        let mut seen = state.load(Ordering::Relaxed);
        loop {
            let fwd = seen as u32;
            let rev = (seen >> 32) as u32;
            if fwd > MAX_OFFSET || rev > MAX_OFFSET || fwd > rev {
                return None;
            }
            let (placed, next) = if reverse {
                let top = rev.checked_sub(size)? & 0xFFFF_FF80;
                let aligned = align_down(u64::from(top), delta, align);
                if aligned > u64::from(top) {
                    return None;
                }
                let placed = u32::try_from(aligned).ok()?;
                if placed < fwd || placed > rev {
                    return None;
                }
                (placed, u64::from(fwd) | (u64::from(placed) << 32))
            } else {
                let aligned = align_up(u64::from(fwd), delta, align);
                if aligned < u64::from(fwd) {
                    return None;
                }
                let placed = u32::try_from(aligned).ok()?;
                let end = placed.checked_add(size)?;
                if end > MAX_OFFSET || end > rev {
                    return None;
                }
                (placed, u64::from(end) | (u64::from(rev) << 32))
            };
            match state.compare_exchange_weak(seen, next, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => return Some(placed),
                Err(now) => {
                    std::hint::spin_loop();
                    seen = now;
                }
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn original(size: u64, reverse: u64, class: u64, align: u64, heap: u64) -> u64 {
        // SAFETY: `detour` published the relocated entry before this hook could run.
        let original = unsafe {
            std::mem::transmute::<usize, Alloc>(ORIGINAL.load(Ordering::Acquire))
        };
        original(size, reverse, class, align, heap)
    }

    extern "win64" fn alloc(size: u64, reverse: u64, class: u64, align: u64, heap: u64) -> u64 {
        let table = |i: usize| TABLES[i].load(Ordering::Relaxed);
        let (aligns, bias, bases, buffers, states) =
            (table(0), table(1), table(2), table(3), table(4));
        // SAFETY: title's verified alignment table, indexed by class.
        let table = unsafe { *((aligns + (class as u32 as usize) * 8) as *const u64) };
        let Some(lcm) = lcm(table, align) else {
            return original(size, reverse, class, align, heap);
        };
        let heap_at = heap as u32 as usize;
        // SAFETY: title's verified per-heap arrays, indexed by heap.
        let (delta, heap_base, state) = unsafe {
            let bias = u64::from(*((bias + heap_at * 4) as *const u32));
            let heap_base = *((bases + heap_at * 8) as *const u64);
            let buffer = *((buffers + heap_at * FRAMEHEAP_BUFFER_STRIDE) as *const u64);
            let state = AtomicU64::from_ptr((states + heap_at * 8) as *mut u64);
            (bias.wrapping_add(heap_base).wrapping_sub(buffer), heap_base, state)
        };
        let Some(size32) = u32::try_from(size).ok().filter(|&s| s <= i32::MAX as u32) else {
            return original(size, reverse, class, align, heap);
        };
        let reverse_end = reverse as u8 != 0;
        if let Some(offset) = small(state, heap_at, size32, reverse_end, delta, lcm) {
            return u64::from(offset).wrapping_add(heap_base);
        }
        match bump(state, size32, reverse_end, delta, lcm) {
            Some(offset) => u64::from(offset).wrapping_add(heap_base),
            None => original(size, reverse, class, align, heap),
        }
    }

    pub(super) unsafe fn install(base: usize, size: usize) -> Outcome {
        // SAFETY: forwarded from caller.
        let ours = unsafe {
            holds(base, size, FRAMEHEAP_AT, &FRAMEHEAP_ENTRY)
                && FRAMEHEAP_LEAS.iter().all(|(at, lea, _)| holds(base, size, *at, lea))
        };
        if !ours || FRAMEHEAP_LEAS.iter().any(|&(at, lea, to)| lea_target(at, &lea) != to) {
            return Outcome::Differs;
        }
        for (table, &(_, _, rva)) in TABLES.iter().zip(&FRAMEHEAP_LEAS) {
            table.store(base + rva, Ordering::Relaxed);
        }
        // SAFETY: verified prologue without RIP-relative operands; idle before title start.
        match unsafe {
            larp_loader::detour(
                base + FRAMEHEAP_AT,
                &FRAMEHEAP_ENTRY,
                &[],
                alloc as *const () as usize,
                &ORIGINAL,
            )
        } {
            Ok(()) => {
                if crate::heap_events::flip_hooked() {
                    // Per-thread 8 KiB frame-heap slices fragment `g_frameheap` across
                    // worker threads, inflating `LARP_HEAP_DIRECT`'s `flip_ranges` upload
                    // from ~3-5 MB to 20+ MB/frame and causing hundreds of stripe-collision
                    // fallback copies. Keep slices opt-in (`LARP_PENGVIN_FRAMEHEAP_SLICES=1`)
                    // while retaining the division-free lock-free `bump()` fast path.
                    let slices_on = matches!(
                        std::env::var("LARP_PENGVIN_FRAMEHEAP_SLICES").ok().as_deref().map(str::trim),
                        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true")
                    );
                    if slices_on {
                        EPOCH.store(1, Ordering::Release);
                        tracing::info!("pengvin_opt::spin_fixes: per-thread 8 KiB frame-heap slices active (LARP_PENGVIN_FRAMEHEAP_SLICES=1)");
                    } else {
                        tracing::info!("pengvin_opt::spin_fixes: lock-free g_frameheap bump active (per-thread 8 KiB slices off to protect LARP_HEAP_DIRECT)");
                    }
                } else {
                    // SAFETY: verified 7-byte RIP-relative load at displacement offset 3.
                    let turned = unsafe {
                        larp_loader::detour(
                            base + FRAMEHEAP_TURN_AT,
                            &FRAMEHEAP_TURN,
                            &[3],
                            turn as *const () as usize,
                            &TURN,
                        )
                    };
                    if let Err(error) = turned {
                        tracing::warn!(%error, "pengvin_opt::spin_fixes: per-thread frame-heap slices disabled (turn hook failed)");
                    } else {
                        EPOCH.store(1, Ordering::Release);
                    }
                }
                Outcome::Placed
            }
            Err(error) => {
                tracing::warn!(%error, "pengvin_opt::spin_fixes: frame heap detour");
                Outcome::Failed("detour failed")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::frameheap::{align_down, align_up, bump, lcm};
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc,
        VirtualFree, VirtualProtect,
    };

    struct ExecBuf {
        ptr: *mut u8,
        len: usize,
    }

    impl ExecBuf {
        fn new(pieces: &[(usize, &[u8])]) -> Self {
            let len = pieces.iter().map(|(at, c)| at + c.len()).max().unwrap().next_multiple_of(4096);
            // SAFETY: anonymous private allocation for test machine code.
            let ptr = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
            assert!(!ptr.is_null());
            // SAFETY: freshly allocated `len` bytes.
            let bytes = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
            bytes.fill(0xCC);
            for (at, c) in pieces {
                bytes[*at..*at + c.len()].copy_from_slice(c);
            }
            let mut old = 0u32;
            // SAFETY: make test code executable.
            let ok = unsafe { VirtualProtect(ptr.cast(), len, PAGE_EXECUTE_READ, &mut old) };
            assert_ne!(ok, 0);
            Self { ptr, len }
        }

        fn addr(&self) -> usize {
            self.ptr as usize
        }
    }

    impl Drop for ExecBuf {
        fn drop(&mut self) {
            let _ = self.len;
            // SAFETY: matches `VirtualAlloc`.
            unsafe { VirtualFree(self.ptr.cast(), 0, MEM_RELEASE) };
        }
    }

    fn critical_stub() -> (ExecBuf, usize) {
        const SLOW_AT: usize = 0x100;
        const STUB_AT: usize = 0x200;
        let slow: &[u8] = &[0xB8, 1, 0, 0, 0, 0xC3];
        let acquired: &[u8] = &[0xB8, 2, 0, 0, 0, 0xC3];
        let len = 4096;
        // SAFETY: private allocation for test machine code.
        let ptr = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        assert!(!ptr.is_null());
        let base = (ptr as usize + SLOW_AT).wrapping_sub(CRITICAL_SLOW);
        let stub = critical_spin_stub(base);
        // SAFETY: freshly allocated `len` bytes.
        let bytes = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
        bytes.fill(0xCC);
        for (at, c) in [
            (SLOW_AT, slow),
            (SLOW_AT + CRITICAL_ACQUIRED - CRITICAL_SLOW, acquired),
            (STUB_AT, &stub[..]),
        ] {
            bytes[at..at + c.len()].copy_from_slice(c);
        }
        let mut old = 0u32;
        assert_ne!(unsafe { VirtualProtect(ptr.cast(), len, PAGE_EXECUTE_READ, &mut old) }, 0);
        let at = ptr as usize + STUB_AT;
        (ExecBuf { ptr, len }, at)
    }

    fn spin(stub: usize, lock: &AtomicU64, want: u64, count: u32) -> (u64, u32) {
        let way: u64;
        let left: u64;
        // SAFETY: matches `critical_spin_stub` register contract; preserves `rbp`.
        unsafe {
            std::arch::asm!(
                "push rbp",
                "mov ebp, ecx",
                "call rax",
                "mov rdx, rbp",
                "pop rbp",
                in("ecx") count,
                out("rdx") left,
                in("rsi") lock.as_ptr(),
                in("r15") want,
                inlateout("rax") stub as u64 => way,
                out("r14") _,
            );
        }
        (way, left as u32)
    }

    #[test]
    fn a_free_lock_is_taken_at_once() {
        let (_map, stub) = critical_stub();
        let lock = AtomicU64::new(CS_FREE);
        let want = (7u64 << 32) | 1;
        let (way, left) = spin(stub, &lock, want, 1000);
        assert_eq!((way, left), (2, 1000));
        assert_eq!(lock.load(Ordering::Relaxed), want);
    }

    #[test]
    fn a_held_lock_spins_out_to_the_slow_wait_unwritten() {
        let (_map, stub) = critical_stub();
        let held = (9u64 << 32) | 1;
        let lock = AtomicU64::new(held);
        for count in [0, 1, 1000, CRITICAL_SPIN_CAP, 100_000] {
            assert_eq!(spin(stub, &lock, (7 << 32) | 1, count), (1, 0), "count {count}");
            assert_eq!(lock.load(Ordering::Relaxed), held);
        }
    }

    struct Queue(Box<[u64]>);

    impl Queue {
        fn new() -> Self {
            let q = Self(vec![0u64; 0x2008 / 8 + 2048].into_boxed_slice());
            for i in 0..2048 {
                q.seq(i).store(i as u32, Ordering::Relaxed);
            }
            q
        }

        fn word(&self, at: usize) -> &AtomicU32 {
            // SAFETY: inside queue, 4-byte aligned.
            unsafe { AtomicU32::from_ptr((self.0.as_ptr() as *mut u8).add(at).cast()) }
        }

        fn seq(&self, i: usize) -> &AtomicU32 {
            self.word(8 + i * 4)
        }

        fn push(&self, pos: u32, item: u64) {
            let i = (pos & 0x7FF) as usize;
            // SAFETY: inside queue; single producer before Release store.
            unsafe { (self.0.as_ptr() as *mut u8).add(0x2008 + i * 8).cast::<u64>().write(item) };
            self.seq(i).store(pos + 1, Ordering::Release);
        }

        fn addr(&self) -> usize {
            self.0.as_ptr() as usize
        }
    }

    #[test]
    fn the_paused_pop_returns_what_the_original_does() {
        let pops = ExecBuf::new(&[(0, &MPMC_POP), (0x100, &MPMC_POP_PAUSED)]);
        // SAFETY: Win64 pop signature over matching queue layout.
        let [old, new] = [0, 0x100].map(|at| unsafe {
            std::mem::transmute::<usize, extern "win64" fn(usize) -> u64>(pops.addr() + at)
        });
        let (a, b) = (Queue::new(), Queue::new());
        assert_eq!((old(a.addr()), new(b.addr())), (0, 0), "empty");
        let mut pos = 0;
        for round in 0..3000u64 {
            for _ in 0..(round % 5) {
                a.push(pos, round * 31 + 1);
                b.push(pos, round * 31 + 1);
                pos += 1;
            }
            for _ in 0..(round % 3 + 1) {
                assert_eq!(old(a.addr()), new(b.addr()), "round {round}");
            }
        }
        assert_eq!(a.word(4).load(Ordering::Relaxed), b.word(4).load(Ordering::Relaxed));
    }

    #[test]
    fn concurrent_paused_pops_take_every_item_once() {
        let pops = ExecBuf::new(&[(0, &MPMC_POP_PAUSED)]);
        let pop = pops.addr();
        let queue = Arc::new(Queue::new());
        for pos in 0..2000 {
            queue.push(pos, u64::from(pos) + 1);
        }
        let takers: Vec<_> = (0..4)
            .map(|_| {
                let queue = queue.clone();
                std::thread::spawn(move || {
                    // SAFETY: as above.
                    let pop = unsafe {
                        std::mem::transmute::<usize, extern "win64" fn(usize) -> u64>(pop)
                    };
                    std::iter::from_fn(|| Some(pop(queue.addr())).filter(|&i| i != 0))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut all: Vec<u64> = takers.into_iter().flat_map(|t| t.join().unwrap()).collect();
        all.sort_unstable();
        assert_eq!(all, (1..=2000).collect::<Vec<_>>());
    }

    fn lcm_exact(table: u64, caller: u64) -> u64 {
        fn gcd(a: u64, b: u64) -> u64 {
            if b == 0 { a } else { gcd(b, a % b) }
        }
        table.wrapping_mul(caller) / gcd(table, caller)
    }

    #[test]
    fn the_lcm_is_the_titles_without_a_div() {
        let aligns = [
            1u64, 2, 4, 8, 16, 0x20, 0x30, 0x40, 0x60, 0x80, 0xC0, 0x100, 0x1000, 3, 5, 7, 12,
            1 << 40, 1 << 57,
        ];
        for &t in &aligns {
            for &c in &aligns {
                assert_eq!(
                    lcm(t, c),
                    Some(lcm_exact(t, c)).filter(|&l| l != 0),
                    "lcm({t:#x}, {c:#x})"
                );
            }
            assert_eq!(lcm(t, 0), None);
            assert_eq!(lcm(0, t), None);
        }
    }

    #[test]
    fn alignment_matches_the_titles_leaves() {
        let up = |off: u64, delta: u64, a: u64| {
            let r9 = delta.wrapping_add(off);
            if r9.is_multiple_of(a) {
                off
            } else {
                a.wrapping_add(off)
                    .wrapping_sub(1)
                    .wrapping_sub(a.wrapping_add(r9).wrapping_sub(1) % a)
            }
        };
        for a in [0x10u64, 0x30, 0x60, 0x100, 7] {
            for off in (0..5000u64).step_by(37) {
                for delta in [0u64, 0x10, 0x18, 0x7FFF_0040, u64::MAX - 0x20] {
                    assert_eq!(align_up(off, delta, a), up(off, delta, a));
                    assert_eq!(
                        align_down(off, delta, a),
                        off.wrapping_sub(delta.wrapping_add(off) % a)
                    );
                    assert_eq!(delta.wrapping_add(align_up(off, delta, a)) % a, 0);
                }
            }
        }
    }

    #[test]
    fn the_bump_places_both_ways_until_they_meet() {
        let state = AtomicU64::new(0x1000u64 << 32);
        assert_eq!(bump(&state, 0x10, false, 0, 0x10), Some(0));
        assert_eq!(bump(&state, 0x10, false, 0, 0x100), Some(0x100));
        assert_eq!(state.load(Ordering::Relaxed), (0x1000 << 32) | 0x110);
        assert_eq!(bump(&state, 0x40, true, 0, 0x10), Some(0xF80));
        assert_eq!(state.load(Ordering::Relaxed), (0xF80 << 32) | 0x110);
        assert_eq!(bump(&state, 0x2000, false, 0, 0x10), None);
        assert_eq!(bump(&state, 0x2000, true, 0, 0x10), None);
        assert_eq!(state.load(Ordering::Relaxed), (0xF80 << 32) | 0x110);
    }

    #[test]
    fn concurrent_bumps_never_overlap() {
        let state = Arc::new(AtomicU64::new(0x10_0000u64 << 32));
        let threads: Vec<_> = (0..4)
            .map(|n| {
                let state = state.clone();
                std::thread::spawn(move || {
                    (0..2000)
                        .filter_map(|_| {
                            bump(&state, 0x30, n % 2 == 1, 0, 0x10).map(|at| (at, n % 2 == 1))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut all: Vec<_> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
        all.sort_unstable();
        for pair in all.windows(2) {
            assert!(pair[0].0 + 0x30 <= pair[1].0, "{pair:x?} overlap");
        }
        assert_eq!(all.len(), 8000);
    }
}
