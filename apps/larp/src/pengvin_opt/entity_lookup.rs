//! Swiss-table probe termination fix for the draw-list entity lookup at `+0x50E_B750`
//! (retail build `1.0.2.1`), ported from **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`,
//! v0.3.3 `868b0c82`, `crates/pengvin-game/src/entity_lookup.rs`, GPL-3.0-or-later).
//!
//! Zero hot-path overhead: guards only the probe-miss continuation (`+0x50E_B9D1`) and
//! table-empty check (`+0x50E_B805`), preventing 30-second watchdog hangs when async
//! body work probes a deleted/recycled entity across frame boundaries.

use larp_loader::absolute_jump;

const CAP_LOAD_AT: usize = 0x50E_B7B1;
const CAP_LOAD: [u8; 7] = [0x44, 0x8B, 0x15, 0x90, 0x44, 0x68, 0x03];
const DEC_CAP_AT: usize = 0x50E_B7DD;
const DEC_CAP: [u8; 3] = [0x41, 0xFF, 0xCA];
const PTR_LOAD_AT: usize = 0x50E_B7F4;
const PTR_LOAD: [u8; 7] = [0x48, 0x8B, 0x15, 0x55, 0x44, 0x68, 0x03];
const SETUP_XMM0_AT: usize = 0x50E_B805;
const SETUP_XMM0: [u8; 10] = [0xC4, 0xC1, 0x79, 0x6E, 0xC3, 0xC4, 0xE2, 0x79, 0x78, 0xC0];
const LOOP_HEAD_AT: usize = 0x50E_B80F;
const LOOP_HEAD: [u8; 29] = [
    0x44, 0x21, 0xD0, 0x48, 0x8D, 0x1C, 0xC0, 0x48, 0xC1, 0xE3, 0x04, 0xC5, 0xF9, 0x74, 0x0C,
    0x1A, 0xC5, 0x79, 0xD7, 0xD9, 0x45, 0x85, 0xDB, 0x0F, 0x84, 0xA5, 0x01, 0x00, 0x00,
];
const EPILOGUE_AT: usize = 0x50E_B910;
const EPILOGUE: [u8; 17] = [
    0x48, 0x83, 0xC4, 0x28, 0x5B, 0x5D, 0x5F, 0x5E, 0x41, 0x5C, 0x41, 0x5D, 0x41, 0x5E, 0x41,
    0x5F, 0xC3,
];
const MISS_TAIL_AT: usize = 0x50E_B9C6;
const MISS_TAIL: [u8; 18] = [
    0xC4, 0xC2, 0x08, 0xF3, 0xCE, 0x0F, 0x85, 0x62, 0xFE, 0xFF, 0xFF, 0xFF, 0xC0, 0xE9, 0x37,
    0xFE, 0xFF, 0xFF,
];
const MISS_NEXT_AT: usize = 0x50E_B9D1;
const MISS_NEXT: [u8; 7] = [0xFF, 0xC0, 0xE9, 0x37, 0xFE, 0xFF, 0xFF];

const ANCHORS: [(usize, &[u8]); 7] = [
    (CAP_LOAD_AT, &CAP_LOAD),
    (DEC_CAP_AT, &DEC_CAP),
    (PTR_LOAD_AT, &PTR_LOAD),
    (SETUP_XMM0_AT, &SETUP_XMM0),
    (LOOP_HEAD_AT, &LOOP_HEAD),
    (EPILOGUE_AT, &EPILOGUE),
    (MISS_TAIL_AT, &MISS_TAIL),
];

fn entry_guard_stub(base: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(64);
    code.extend_from_slice(&[0x48, 0x85, 0xD2, 0x74, 0x00]);
    let je_null = code.len() - 1;
    code.extend_from_slice(&[0x41, 0x83, 0xFA, 0xFF, 0x74, 0x00]);
    let je_empty = code.len() - 1;
    code.extend_from_slice(&SETUP_XMM0);
    code.extend_from_slice(&absolute_jump(base.wrapping_add(LOOP_HEAD_AT)));
    let epilogue = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(EPILOGUE_AT)));
    code[je_null] = (epilogue - (je_null + 1)) as u8;
    code[je_empty] = (epilogue - (je_empty + 1)) as u8;
    code
}

fn miss_guard_stub(base: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(64);
    code.extend_from_slice(&[
        0x48, 0x8D, 0x1C, 0xC0,
        0x48, 0xC1, 0xE3, 0x04,
        0xC5, 0xF9, 0x6F, 0x0C, 0x1A,
        0xC4, 0xE2, 0x71, 0x08, 0xC9,
        0xC5, 0x79, 0xD7, 0xD9,
        0x45, 0x85, 0xDB,
        0x75, 0x00,
    ]);
    let jne_epilogue = code.len() - 1;
    code.extend_from_slice(&[0xFF, 0xC0]);
    code.extend_from_slice(&absolute_jump(base.wrapping_add(LOOP_HEAD_AT)));
    let epilogue = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(EPILOGUE_AT)));
    code[jne_epilogue] = (epilogue - (jne_epilogue + 1)) as u8;
    code
}

unsafe fn verify_and_patch(base: usize) -> bool {
    for &(rva, expected) in &ANCHORS {
        // SAFETY: caller verified bounds into mapped idle code.
        let found = unsafe { std::slice::from_raw_parts(base.wrapping_add(rva) as *const u8, expected.len()) };
        if found != expected {
            return false;
        }
    }
    let miss = miss_guard_stub(base);
    let entry = entry_guard_stub(base);
    // SAFETY: exact retail sequences verified above before title start.
    if let Err(error) = unsafe { larp_loader::jump_stub(base.wrapping_add(MISS_NEXT_AT), &MISS_NEXT, &miss) } {
        tracing::warn!(%error, "pengvin_opt::entity_lookup: empty-slot probe guard failed");
        return false;
    }
    if let Err(error) = unsafe { larp_loader::jump_stub(base.wrapping_add(SETUP_XMM0_AT), &SETUP_XMM0, &entry) } {
        tracing::warn!(%error, "pengvin_opt::entity_lookup: empty-table guard failed, rolling back");
        let _ = unsafe { larp_loader::restore_bytes(base.wrapping_add(MISS_NEXT_AT), &MISS_NEXT) };
        return false;
    }
    true
}

/// # Safety
/// `base..base + size` must be the mapped verified retail image with no title threads running.
pub(super) unsafe fn install(base: usize, size: usize) {
    let fits = ANCHORS
        .iter()
        .all(|&(rva, bytes)| rva.checked_add(bytes.len()).is_some_and(|end| end <= size));
    if !fits {
        return;
    }
    // SAFETY: all anchor RVAs verified within `0..size` above.
    if unsafe { verify_and_patch(base) } {
        tracing::info!("pengvin_opt::entity_lookup: Swiss-table probe termination guard active");
    } else {
        tracing::warn!("pengvin_opt::entity_lookup: probe guard left unplaced");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc,
        VirtualFree, VirtualProtect,
    };

    const MATCH_CHECK_AT: usize = 0x50E_B82C;
    const MATCH_CHECK: [u8; 23] = [
        0x48, 0x01, 0xD3, 0x45, 0x0F, 0xB7, 0xF3, 0xF3, 0x45, 0x0F, 0xBC, 0xDE, 0x42, 0x39, 0x4C,
        0xDB, 0x10, 0x0F, 0x85, 0x83, 0x01, 0x00, 0x00,
    ];
    const WINDOW_START: usize = 0x50E_B700;
    const WINDOW_LEN: usize = 4096;

    #[repr(C, align(16))]
    #[derive(Clone, Copy)]
    struct Group {
        ctrl: [u8; 16],
        entries: [u64; 16],
    }

    impl Group {
        fn empty() -> Self {
            Self { ctrl: [0x80; 16], entries: [0; 16] }
        }

        fn set(&mut self, slot: usize, tag: u8, key: u32, payload: u32) {
            self.ctrl[slot] = tag;
            self.entries[slot] = u64::from(key) | (u64::from(payload) << 32);
        }
    }

    fn hash_handle(handle: u32) -> (u32, u8) {
        let mut h = (handle >> 16) ^ handle;
        h = h.wrapping_mul(0x85EB_CA6B);
        h = (h >> 13) ^ h;
        h = h.wrapping_mul(0xC2B2_AE35);
        h = (h >> 16) ^ h;
        (h >> 7, (h & 0x7F) as u8)
    }

    struct ExecPage(*mut u8);
    impl Drop for ExecPage {
        fn drop(&mut self) {
            unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
        }
    }

    #[test]
    fn patched_probe_finds_present_keys_and_exits_cleanly_on_stale_or_empty_tables() {
        if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("bmi1") {
            return;
        }
        let ptr = unsafe { VirtualAlloc(std::ptr::null(), WINDOW_LEN, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        assert!(!ptr.is_null());
        let _guard = ExecPage(ptr);
        let buf = unsafe { std::slice::from_raw_parts_mut(ptr, WINDOW_LEN) };
        buf.fill(0xCC);
        let put = |buf: &mut [u8], rva: usize, bytes: &[u8]| {
            let off = rva - WINDOW_START;
            buf[off..off + bytes.len()].copy_from_slice(bytes);
        };
        for &(rva, bytes) in &ANCHORS {
            put(buf, rva, bytes);
        }
        put(buf, MATCH_CHECK_AT, &MATCH_CHECK);
        let match_at = MATCH_CHECK_AT + MATCH_CHECK.len();
        let mut on_match = [
            0xC1, 0xE0, 0x04, 0x44, 0x09, 0xD8, 0x49, 0x89, 0x00, 0xE9, 0, 0, 0, 0,
        ];
        let rel = (EPILOGUE_AT as i32) - ((match_at + on_match.len()) as i32);
        on_match[10..14].copy_from_slice(&rel.to_le_bytes());
        put(buf, match_at, &on_match);

        let mut entry = vec![
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83,
            0xEC, 0x28, 0xE9, 0, 0, 0, 0,
        ];
        let entry_rel = (SETUP_XMM0_AT as i32) - ((WINDOW_START + entry.len()) as i32);
        entry[17..21].copy_from_slice(&entry_rel.to_le_bytes());
        put(buf, WINDOW_START, &entry);

        let mut old = 0u32;
        assert_ne!(unsafe { VirtualProtect(ptr.cast(), WINDOW_LEN, PAGE_EXECUTE_READ, &mut old) }, 0);
        let virtual_base = (ptr as usize).wrapping_sub(WINDOW_START);
        assert!(unsafe { verify_and_patch(virtual_base) });
        let harness = ptr as usize;

        let run_probe = |table: *const Group, group_count: u32, key: u32| -> Option<u64> {
            let (init_group, tag) = hash_handle(key);
            let group_mask = group_count.wrapping_sub(1);
            let mut out = u64::MAX;
            unsafe {
                std::arch::asm!(
                    "call {harness}",
                    harness = in(reg) harness,
                    inout("rcx") u64::from(key) => _,
                    inout("rdx") table => _,
                    inout("r10") u64::from(group_mask) => _,
                    inout("rax") u64::from(init_group) => _,
                    inout("r11") u64::from(tag) => _,
                    inout("r8") (&raw mut out) => _,
                    out("xmm0") _,
                    out("xmm1") _,
                );
            }
            (out != u64::MAX).then_some(out)
        };

        assert_eq!(run_probe(std::ptr::null(), 0, 0x1234_5678), None);
        let key_old = 0x0400_1234u32;
        let key_new_gen = 0x0440_1234u32;
        let (g_old, t_old) = hash_handle(key_old);
        let mut table = [Group::empty(); 4];
        table[(g_old & 3) as usize].set(5, t_old, key_old, 0xCAFE);
        assert_eq!(run_probe(table.as_ptr(), 4, key_old), Some(u64::from(((g_old & 3) << 4) | 5)));
        assert_eq!(run_probe(table.as_ptr(), 4, key_new_gen), None);
    }
}
