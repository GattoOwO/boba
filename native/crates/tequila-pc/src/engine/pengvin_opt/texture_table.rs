//! Ported from **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.3 `868b0c82`,
//! `apps/pengvin/src/title/native_jobs/texture_table.rs`, GPL-3.0-or-later).
//!
//! Skips redundant atomic `lock cmpxchg` reader-claim loops at three hot
//! retail `1.0.2.1` texture-table lookup sites (`+0x13_47ab`, `+0x335_5205`,
//! `+0x335_5355`).

use super::patch_group;

struct Reader {
    at: usize,
    claim: &'static [u8],
    past: usize,
}

const READERS: [Reader; 3] = [
    Reader {
        at: 0x13_47ab,
        claim: &[0x8d, 0x48, 0xff, 0xf0, 0x41, 0x0f, 0xb1, 0x0e],
        past: 0x13_47c0,
    },
    Reader {
        at: 0x335_5205,
        claim: &[0x8d, 0x48, 0xff, 0xf0, 0x0f, 0xb1, 0x0b],
        past: 0x335_5217,
    },
    Reader {
        at: 0x335_5355,
        claim: &[0x8d, 0x48, 0xff, 0xf0, 0x0f, 0xb1, 0x0b],
        past: 0x335_5367,
    },
];

impl Reader {
    unsafe fn holds(&self, base: usize, size: usize) -> bool {
        self.at.checked_add(self.claim.len()).is_some_and(|end| end <= size)
            // SAFETY: inside mapped image bounds verified above.
            && unsafe { std::slice::from_raw_parts((base + self.at) as *const u8, self.claim.len()) }
                == self.claim
    }

    fn jump(&self) -> Vec<u8> {
        let mut code = vec![0xcc; self.claim.len()];
        code[..2].copy_from_slice(&[0xeb, (self.past - self.at - 2) as u8]);
        code
    }
}

/// # Safety
/// `base..base + size` must be the mapped verified retail image with no title threads running.
pub(super) unsafe fn install(base: usize, size: usize) {
    // SAFETY: forwarded from caller.
    if !READERS.iter().all(|r| unsafe { r.holds(base, size) }) {
        tracing::warn!("pengvin_opt::texture_table: keeping title readers (instructions differ)");
        return;
    }
    let jumps = READERS.map(|reader| (base + reader.at, reader.jump()));
    let patches: Vec<(usize, &[u8])> = jumps.iter().map(|(at, code)| (*at, code.as_slice())).collect();
    // SAFETY: all 3 sites verified byte-for-byte above, patched all-or-nothing.
    match unsafe { patch_group("texture_table", &patches) } {
        Ok(()) => tracing::info!("pengvin_opt::texture_table: lock-free reader fast paths active"),
        Err(error) => tracing::warn!(%error, "pengvin_opt::texture_table: keeping title readers"),
    }
}
