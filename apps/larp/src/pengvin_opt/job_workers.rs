//! Ported from **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.3 `868b0c82`,
//! `crates/pengvin-game/src/job_workers.rs`, GPL-3.0-or-later).
//!
//! Marks a retail `1.0.2.1` job worker idle (`xchg [rsi+0x10], eax`) **before**
//! checking both the linked queue and its own queue, closing the lost-wakeup
//! race window where newly queued work can be stranded until the next wake.

const BEFORE_SLEEP_AT: usize = 0x221_c381;
const BEFORE_SLEEP_EXPECTED: [u8; 51] = [
    0x48, 0x8b, 0x4f, 0x30, 0x48, 0x85, 0xc9, 0x74, 0x0e, 0xe8, 0x61, 0x16, 0xb8, 0x02,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0xd2, 0xfe, 0xff, 0xff, 0x31, 0xc0, 0x87, 0x46, 0x10,
    0x48, 0x89, 0xf9, 0xe8, 0x4b, 0x16, 0xb8, 0x02, 0x48, 0x85, 0xc0, 0x74, 0x0f,
    0x48, 0x89, 0xc3, 0xc7, 0x46, 0x10, 1, 0, 0, 0,
];

const IDLE_BEFORE_BOTH_POLLS: [u8; 28] = [
    0x31, 0xc0, 0x87, 0x46, 0x10,
    0x48, 0x8b, 0x4f, 0x30, 0x48, 0x85, 0xc9, 0x74, 0x0e, 0xe8, 0x5c, 0x16, 0xb8, 0x02,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0x0d, 0, 0, 0,
];

/// # Safety
/// `base..base + size` must be the mapped verified retail image with no title threads running.
pub(super) unsafe fn install(base: usize, size: usize) {
    if BEFORE_SLEEP_AT.checked_add(BEFORE_SLEEP_EXPECTED.len()).is_none_or(|end| end > size) {
        return;
    }
    let at = base + BEFORE_SLEEP_AT;
    // SAFETY: bounds checked above against mapped retail image.
    let actual = unsafe { std::slice::from_raw_parts(at as *const u8, BEFORE_SLEEP_EXPECTED.len()) };
    if actual != BEFORE_SLEEP_EXPECTED {
        tracing::warn!("pengvin_opt::job_workers: keeping title worker sleep check (instructions differ)");
        return;
    }
    // SAFETY: verified exact 51-byte sequence; first 28 bytes replaced in place with identical control flow.
    match unsafe { larp_loader::patch(at, &BEFORE_SLEEP_EXPECTED[..IDLE_BEFORE_BOTH_POLLS.len()], &IDLE_BEFORE_BOTH_POLLS) } {
        Ok(()) => tracing::info!("pengvin_opt::job_workers: idle-before-both-polls patch active"),
        Err(error) => tracing::warn!(%error, "pengvin_opt::job_workers: keeping title worker sleep check"),
    }
}
