//! Selective Native ports of OS-agnostic, zero-visual-loss CPU, audio,
//! visibility, contention, and retail crash-guard fixes from **PengVIn**
//! (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.2 `d3d6687c`, v0.3.3 `7bf05fe2`,
//! and v0.3.3 hotfix `868b0c82`, GPL-3.0-or-later, by joshdude, lobo, and
//! contributors).
//!
//! Only the subsystems that have zero RVA conflicts with Native `tequila-pc`
//! and zero visual quality trade-offs are ported here. Native already provides
//! its own replacements for `spin_fixes`, `pose_locks`, `entity_components`,
//! `entity_lookup`, `async_job_pool`, and `job_workers`, and `detail` is
//! intentionally omitted to preserve full graphical fidelity.
//!
//! Each subsystem defaults **ON** on verified retail `1.0.2.1` images, verifies
//! pristine retail code via BLAKE3/prologue checks (failing closed on mismatch),
//! touches zero shaders (preserving `render.pack` / PSO cache identity), and
//! can be disabled independently:
//!
//! - `LARP_PENGVIN_VISIBILITY=0`: disable AVX2+POPCNT 8-wide object visibility
//!   selection and contiguous-run scatter-merge (installed before
//!   `steady_reflections` so `0x96f50..0xadbb1` hashes pristine retail bytes).
//! - `LARP_PENGVIN_MIXER=0`: disable AVX2+FMA audio mixer detours (`clear`,
//!   `place`, `spread`, `band`) and atomic effect-chain clear batching.
//! - `LARP_PENGVIN_JOBS=0`: disable native job-graph, culling, spatial-sphere,
//!   and hash-lookup replacements (`index_lookup`, `sphere_select`,
//!   `recycle_buckets`, `release_dependencies`, `add_dependencies`,
//!   `merge_pending`, `sweeps_spheres`).
//! - `LARP_PENGVIN_CONTENTION=0`: disable thread-local atomic-contention
//!   reducers (`instance_indices` 16-index block cache and `coronas`
//!   16-corona batching).
//! - `LARP_PENGVIN_CLAIMS=0`: disable 32-bit word-batched visibility-cell
//!   claims and batched moved/visible entity merges.
//! - `LARP_PENGVIN_SIMULATION=0`: disable simulation CPU engines (`links`
//!   prefetch, `requests` prefetch, O(n) 4-bucket `by_rank` counting sort;
//!   `LARP_PENGVIN_SIM_HEAVY=1` opts in to `transforms`/`updates`/`ranges`).
//! - `LARP_PENGVIN_DRAW_ORDER=0`: disable O(n) 4-pass 11-bit LSD radix
//!   draw-list sort, O(n) hash-table draw-list handler join, and fast
//!   chosen-lights clear.
//! - `LARP_PENGVIN_TEXTURE_TABLE=0`: disable lock-free texture-table reader
//!   fast paths.
//! - `LARP_PENGVIN_BATCHES=0`: disable adaptive RDTSC-guided component sweep
//!   batch sizing.
//! - `LARP_PENGVIN_CHORES=0`: disable pending-update / heap-compaction
//!   prefetching, heap-slack skip, AVX paint clear, and track-corner skip.
//! - `LARP_PENGVIN_CCD_LOOKUP=0`: disable physics CCD flag early-out, unused
//!   `instTable` skip, and concurrent pair-list crash guards.
//! - `LARP_PENGVIN_SKELETON_GUARD=0`: disable retail `1.0.2.1` attachment
//!   break-transfer `crSkeleton::GetBoneData` null/bounds crash guards.

mod batches;
mod ccd_pair_lookup;
mod chores;
mod claims;
mod contention;
mod draw_order;
mod mixer;
mod mixer_chains;
mod native_jobs;
mod simulation;
mod skeleton_bone_lookup;
mod sweeps_spheres;
mod texture_table;
mod visibility;

use std::sync::atomic::{AtomicUsize, Ordering};

const RETAIL_BLAKE3: &str = super::image::BUILD;

static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);

#[inline(always)]
pub(self) fn base() -> usize {
    IMAGE_BASE.load(Ordering::Relaxed)
}

pub(self) fn env_default_on(name: &str) -> bool {
    match std::env::var(name).ok().as_deref().map(str::trim) {
        Some(v)
            if v.eq_ignore_ascii_case("0")
                || v.eq_ignore_ascii_case("off")
                || v.eq_ignore_ascii_case("false")
                || v.eq_ignore_ascii_case("no") =>
        {
            false
        }
        _ => true,
    }
}

/// Builds a 5-byte `jmp rel32` (`E9 disp32`) from `from` to `to`.
pub(self) fn near_jump(from: usize, to: usize) -> Option<[u8; 5]> {
    let disp = i32::try_from(to as i64 - (from as i64 + 5)).ok()?;
    let mut out = [0xE9u8; 5];
    out[1..5].copy_from_slice(&disp.to_le_bytes());
    Some(out)
}

/// Builds the expected 5-byte `call rel32` (`E8 disp32`) at `at` targeting `target`.
pub(self) fn expected_call(at: usize, target: usize) -> [u8; 5] {
    let [a, b, c, d] = (target as i32 - at as i32 - 5).to_le_bytes();
    [0xE8, a, b, c, d]
}

/// Verifies that the mapped bytes `[base + start .. base + end)` match `digest`.
///
/// # Safety
/// `[base + start .. base + end)` must lie inside the mapped retail image.
pub(self) unsafe fn blake3_matches(base: usize, start: usize, end: usize, digest: &str) -> bool {
    let len = end - start;
    // SAFETY: caller guarantees mapped retail image bounds.
    let bytes = unsafe { std::slice::from_raw_parts((base + start) as *const u8, len) };
    blake3::hash(bytes).to_hex().as_str() == digest
}

/// Patches a group of `(address, new_bytes)` spans all-or-nothing, rolling back
/// earlier writes if a later write fails.
///
/// # Safety
/// Every `(at, new)` span must be mapped, idle title code already verified by
/// the caller (for example via BLAKE3 over the enclosing loop/function).
pub(self) unsafe fn patch_group(
    name: &str,
    patches: &[(usize, &[u8])],
) -> Result<(), larp_loader::DetourError> {
    let mut backups: Vec<(usize, Vec<u8>)> = Vec::with_capacity(patches.len());
    for &(at, new) in patches {
        // SAFETY: caller guarantees mapped idle title code.
        let old = unsafe { std::slice::from_raw_parts(at as *const u8, new.len()) }.to_vec();
        // SAFETY: forwarded from caller.
        if let Err(err) = unsafe { larp_loader::patch(at, &old, new) } {
            for (prev_at, prev_old) in backups.into_iter().rev() {
                // SAFETY: rolling back bytes we just wrote before any thread runs.
                let prev_cur =
                    unsafe { std::slice::from_raw_parts(prev_at as *const u8, prev_old.len()) }
                        .to_vec();
                if let Err(rb_err) = unsafe { larp_loader::patch(prev_at, &prev_cur, &prev_old) } {
                    tracing::error!(
                        name,
                        at = format_args!("{prev_at:#x}"),
                        %rb_err,
                        "pengvin_opt: rollback failed"
                    );
                }
            }
            return Err(err);
        }
        backups.push((at, old));
    }
    Ok(())
}

/// Rewrites a group of 5-byte direct call sites all-or-nothing after verifying
/// every site's exact original bytes up front.
///
/// # Safety
/// Every `(at, expected, hook)` must refer to an idle mapped direct `E8` call
/// site whose callee signature matches `hook`.
pub(self) unsafe fn call_sites_group(
    name: &str,
    calls: &[(usize, [u8; 5], usize)],
) -> Result<(), larp_loader::DetourError> {
    for &(at, expected, _) in calls {
        // SAFETY: caller guarantees mapped title code.
        let found = unsafe { std::slice::from_raw_parts(at as *const u8, 5) };
        if found != expected {
            return Err(larp_loader::DetourError::OtherCode(at));
        }
    }
    let mut applied: Vec<(usize, [u8; 5])> = Vec::with_capacity(calls.len());
    for &(at, expected, hook) in calls {
        // SAFETY: forwarded from caller.
        if let Err(err) = unsafe { larp_loader::call_site(at, &expected, hook) } {
            for (prev_at, prev_old) in applied.into_iter().rev() {
                // SAFETY: rolling back a 5-byte call site we just wrote before title start.
                let prev_cur = unsafe { std::slice::from_raw_parts(prev_at as *const u8, 5) }.to_vec();
                if let Err(rb_err) = unsafe { larp_loader::patch(prev_at, &prev_cur, &prev_old) } {
                    tracing::error!(
                        name,
                        at = format_args!("{prev_at:#x}"),
                        %rb_err,
                        "pengvin_opt: call-site rollback failed"
                    );
                }
            }
            return Err(err);
        }
        applied.push((at, expected));
    }
    Ok(())
}

/// Installs the visibility-pass AVX2+POPCNT optimization before
/// `steady_reflections` patches two call sites (`0xA8AE7`, `0xA8B7C`) inside
/// `0x96f50..0xadbb1`. The byte spans modified by `visibility` and
/// `steady_reflections` are completely disjoint, so installing `visibility`
/// first allows both modules to pass full byte/BLAKE3 verification.
///
/// # Safety
/// `base..base + size` must be the mapped retail executable identified by
/// `blake3_hex`, with no title threads running yet.
pub(super) unsafe fn install_early(blake3_hex: &str, base: usize, size: usize) {
    if !RETAIL_BLAKE3.eq_ignore_ascii_case(blake3_hex) || size < 0xae000 {
        return;
    }
    IMAGE_BASE.store(base, Ordering::Release);

    if env_default_on("LARP_PENGVIN_VISIBILITY") {
        // SAFETY: verified retail image, idle before title start.
        unsafe { visibility::install(base) };
    } else {
        tracing::info!("pengvin_opt: visibility off (LARP_PENGVIN_VISIBILITY=0)");
    }
}

/// Installs the remaining zero-conflict, zero-visual-loss PengVIn CPU/audio
/// optimizations and retail `1.0.2.1` crash guards on the verified retail image
/// before any title thread starts (and before `finish()` installs `spins`).
///
/// # Safety
/// `base..base + size` must be the mapped retail executable identified by
/// `blake3_hex`, with no title threads running yet.
pub(super) unsafe fn install(blake3_hex: &str, base: usize, size: usize) {
    if !RETAIL_BLAKE3.eq_ignore_ascii_case(blake3_hex) {
        return;
    }
    IMAGE_BASE.store(base, Ordering::Release);

    if env_default_on("LARP_PENGVIN_MIXER") {
        // SAFETY: verified retail image, idle before title start.
        unsafe {
            mixer::install(base);
            mixer_chains::install(base, size);
        }
    } else {
        tracing::info!("pengvin_opt: mixer off (LARP_PENGVIN_MIXER=0)");
    }

    if env_default_on("LARP_PENGVIN_JOBS") {
        // SAFETY: verified retail image, idle before title start.
        unsafe {
            native_jobs::install(base);
            sweeps_spheres::install(base, size);
        }
    } else {
        tracing::info!("pengvin_opt: native_jobs off (LARP_PENGVIN_JOBS=0)");
    }

    if env_default_on("LARP_PENGVIN_CONTENTION") {
        // SAFETY: verified retail image, idle before title start.
        unsafe { contention::install(base) };
    } else {
        tracing::info!("pengvin_opt: contention off (LARP_PENGVIN_CONTENTION=0)");
    }

    if env_default_on("LARP_PENGVIN_CLAIMS") {
        // SAFETY: verified retail image bounds `base..base + size`, idle before title start.
        unsafe { claims::install(base, size) };
    } else {
        tracing::info!("pengvin_opt: claims off (LARP_PENGVIN_CLAIMS=0)");
    }

    if env_default_on("LARP_PENGVIN_SIMULATION") {
        // SAFETY: verified retail image bounds `base..base + size`, idle before title start.
        unsafe { simulation::install(base, size) };
    } else {
        tracing::info!("pengvin_opt: simulation off (LARP_PENGVIN_SIMULATION=0)");
    }

    if env_default_on("LARP_PENGVIN_DRAW_ORDER") {
        // SAFETY: verified retail image bounds `base..base + size`, idle before title start.
        unsafe { draw_order::install(base, size) };
    } else {
        tracing::info!("pengvin_opt: draw_order off (LARP_PENGVIN_DRAW_ORDER=0)");
    }

    if env_default_on("LARP_PENGVIN_TEXTURE_TABLE") {
        // SAFETY: verified retail image bounds `base..base + size`, idle before title start.
        unsafe { texture_table::install(base, size) };
    } else {
        tracing::info!("pengvin_opt: texture_table off (LARP_PENGVIN_TEXTURE_TABLE=0)");
    }

    if env_default_on("LARP_PENGVIN_BATCHES") {
        // SAFETY: verified retail image bounds `base..base + size`, idle before title start.
        unsafe { batches::install(base, size) };
    } else {
        tracing::info!("pengvin_opt: batches off (LARP_PENGVIN_BATCHES=0)");
    }

    if env_default_on("LARP_PENGVIN_CHORES") {
        // SAFETY: verified retail image bounds `base..base + size`, idle before title start.
        unsafe { chores::install(base, size) };
    } else {
        tracing::info!("pengvin_opt: chores off (LARP_PENGVIN_CHORES=0)");
    }

    if env_default_on("LARP_PENGVIN_CCD_LOOKUP") {
        // SAFETY: verified retail image bounds `base..base + size`, idle before title start.
        unsafe { ccd_pair_lookup::install(base, size) };
    } else {
        tracing::info!("pengvin_opt: ccd_pair_lookup off (LARP_PENGVIN_CCD_LOOKUP=0)");
    }

    if env_default_on("LARP_PENGVIN_SKELETON_GUARD") {
        // SAFETY: verified retail image bounds `base..base + size`, idle before title start.
        let _ = unsafe { skeleton_bone_lookup::install(base, size) };
    } else {
        tracing::info!("pengvin_opt: skeleton_bone_lookup off (LARP_PENGVIN_SKELETON_GUARD=0)");
    }
}
