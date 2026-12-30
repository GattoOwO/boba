// SPDX-License-Identifier: GPL-3.0-or-later
// Ported from Darner (`native/crates/darner-pc/src/engine/shared_shader.rs`, GPL-3.0-or-later).
//! A shader the engine gives up while a frame still draws with it.
//!
//! When a graphics setting changes that its pictures depend on, the engine rebuilds
//! a shared shader (`+0x84dca20`) and immediately frees the previous object, even
//! while in-flight frames recorded on worker threads still reference it (crash at
//! `+0x5387667`). Skipping the immediate free leaks only ~64 bytes per setting change
//! and eliminates the use-after-free crash. Opt out with `LARP_PC_SHARED_SHADER_FIX=0`.

/// Where the engine frees the shared shader object (two calls before clearing the pointer).
const AT: usize = 0x0328_F9A1;
const FREES: [u8; 21] = [
    0x48, 0x89, 0xF1, // mov rcx, rsi
    0xE8, 0x87, 0x06, 0xD2, 0x01, // call +0x4fb0030
    0xBA, 0x40, 0, 0, 0, // mov edx, 40h
    0x48, 0x89, 0xF1, // mov rcx, rsi
    0xE8, 0x7A, 0xC7, 0xB0, 0x01, // call +0x4d9c130
];
/// Jump past both free calls to where the pointer is cleared.
const KEEPS: [u8; 21] = {
    let mut to = FREES;
    (to[0], to[1], to[2]) = (0xEB, FREES.len() as u8 - 2, 0x90);
    to
};

/// # Safety
/// The retail program image is mapped at `base` and nothing of it runs yet.
pub(super) unsafe fn install(base: usize) {
    if !super::enabled("LARP_PC_SHARED_SHADER_FIX") {
        tracing::info!("the engine: shared_shader fix disabled via LARP_PC_SHARED_SHADER_FIX=0");
        return;
    }
    // SAFETY: by contract; `change` verifies exact bytes before patching.
    match unsafe { super::change(base, AT, &FREES, &KEEPS, "shared shader use-after-free guard") } {
        Ok(()) => tracing::info!("the engine: shared shader use-after-free guard active at +{AT:#x}"),
        Err(why) => tracing::warn!("{why} (skipped)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_lands_exactly_after_both_free_calls() {
        assert_eq!(KEEPS[0], 0xEB);
        // Short jump target = 2 (instruction length) + rel8.
        assert_eq!(2 + KEEPS[1] as usize, FREES.len());
    }
}
