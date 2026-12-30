//! Dynamic VRAM pressure, tier guard, and frame-time upload pacing.
//!
//! Ported from Prosecco v6.5 (`cardmem::Pressure`, `stream6`, and `vice`, GPL-3.0-or-later):
//! - Distance-band mip thinning (`band_drop`) steps up when dedicated VRAM exceeds the target
//!   margin or the title's streaming pool refuses allocations, thinning distant bands first while
//!   keeping the nearest camera band whole unless the streaming pool itself is starving.
//! - Five usage tiers (`tier`) with cooldown hysteresis scale speculative texture upgrade bandwidth
//!   (`finer_budget`, `list_budget`) and unused kept-mip cache retention (`kept_cap`).
//! - Recent frame-time tracking (`presented`) holds back background texture upgrades and spare
//!   cache growth during slow frames (< 28 FPS) and for 90 frames after pressure subsides.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::card;

const MIB: u64 = 1 << 20;

/// Physical dedicated VRAM threshold below which constrained-VRAM caps and shorter cold-target
/// windows apply (`< 10 GiB`: 6 GB and 8 GB GPUs).
pub(crate) const TIGHT_DEDICATED: u64 = 10 << 30;
/// Dedicated VRAM cutoff separating 6 GB cards (`< 7,400 MiB`, e.g. 5,920 MiB RTX 4050) from
/// 8 GB cards (`~7,899–8,192 MiB`, e.g. RTX 5060 Laptop).
const SIX_GB_DEDICATED: u64 = 7400 * MIB;

pub(crate) const MOST_PRESSURE: u32 = 4;
const CARD_OVER_MOST: u32 = 2;
const RAISE_FRAMES: u32 = 8;
const LOWER_FRAMES: u32 = 150;
const BOUNCE_FRAMES: u32 = 300;
const MOST_BOUNCES: u32 = 3;

/// Whether the dynamic VRAM pressure & tier guard is active (`LARP_VRAM_GUARD=0` or `PROSECCO_STREAM6=0` disables).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        for name in ["LARP_VRAM_GUARD", "PROSECCO_STREAM6"] {
            if let Ok(v) = std::env::var(name) {
                match v.trim().to_ascii_lowercase().as_str() {
                    "0" | "off" | "false" | "no" => return false,
                    "1" | "on" | "true" | "yes" => return true,
                    _ => {}
                }
            }
        }
        true
    })
}

#[inline]
pub(super) fn is_tight_card(dedicated: u64, room: u64) -> bool {
    if dedicated != 0 {
        dedicated < TIGHT_DEDICATED
    } else {
        room != 0 && room < TIGHT_DEDICATED
    }
}

/// Computes `(effective_budget, target)` for streaming mip pressure, kept-mip cache trimming, and
/// cold alias-pool target reclamation without altering `limit::of` (so `space.rs` keeps 6–8 GB
/// hot buffer heaps in local ReBAR VRAM).
///
/// - On 6 GB cards (`< 7,400 MiB` dedicated), caps the streaming/cache ceiling at 85% of physical
///   dedicated VRAM (~5,032 MiB on 5,920 MiB RTX 4050) with a `max(effective / 12, 384 MiB)` margin.
/// - On 8 GB cards (`7,400 MiB..10 GiB` dedicated), uses the real DXGI budget (`room`, ~6,967 MiB)
///   with a `max(room / 14, 384 MiB)` (~497 MiB) safety margin (~6,470 MiB target) so crisp full-res
///   textures stay at level 0 while >500 MiB DXGI VRAM is still free.
pub(super) fn target_for(room: u64, dedicated: u64) -> (u64, u64) {
    if room == 0 {
        return (0, 0);
    }
    if dedicated != 0 && dedicated < SIX_GB_DEDICATED {
        let effective = room.min(dedicated.saturating_mul(85) / 100);
        let margin = (effective / 12).max(384 * MIB);
        (effective, effective.saturating_sub(margin))
    } else if is_tight_card(dedicated, room) {
        let margin = (room / 14).max(384 * MIB);
        (room, room.saturating_sub(margin))
    } else {
        let margin = (room / 32).max(256 * MIB);
        (room, room.saturating_sub(margin))
    }
}

/// Distance-band mip drops for `level` (`0..=4`) and `band` (`0` farthest .. `3` nearest).
///
/// Levels `1..=2` thin only distant/mid bands (`0..=2`), keeping the nearest camera band (`3`)
/// at full resolution unless streaming pool refusals or large-card budget overruns reach `3..=4`.
const DROPS: [[u32; 4]; 5] = [
    [0, 0, 0, 0],
    [1, 1, 0, 0],
    [2, 1, 1, 0],
    [3, 2, 1, 1],
    [3, 2, 2, 2],
];

#[inline]
pub(super) fn adaptive_drop_for(level: u32, band: u32) -> u32 {
    DROPS[level.min(MOST_PRESSURE) as usize][band.min(3) as usize]
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    refused: u64,
    pool_milli: u64,
    card_floor: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pressure {
    level: u32,
    refused_level: u32,
    hot: u32,
    calm: u32,
    bounces: u32,
    since_lower: u32,
}

impl Default for Pressure {
    fn default() -> Self {
        Self::NEW
    }
}

impl Pressure {
    const NEW: Self = Self {
        level: 0,
        refused_level: 0,
        hot: 0,
        calm: 0,
        bounces: 0,
        since_lower: u32::MAX,
    };

    fn step(&mut self, s: Sample) -> Option<u32> {
        self.since_lower = self.since_lower.saturating_add(1);
        let floor = if s.refused > 0 { MOST_PRESSURE } else { s.card_floor.unwrap_or(0) };
        if self.level < floor {
            self.calm = 0;
            self.hot += 1;
            if self.hot >= RAISE_FRAMES {
                self.hot = 0;
                if self.since_lower <= BOUNCE_FRAMES {
                    self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
                }
                self.level += 1;
                if s.refused > 0 {
                    self.refused_level = self.level;
                }
                return Some(self.level);
            }
            return None;
        }
        self.hot = 0;
        let full_holds = s.pool_milli >= 900
            && match s.card_floor {
                None => true,
                Some(0) => false,
                Some(_) => self.level <= self.refused_level.max(CARD_OVER_MOST),
            };
        if full_holds || self.level == floor {
            self.calm = 0;
            return None;
        }
        self.calm += 1;
        if self.level > 0 && self.calm >= LOWER_FRAMES << self.bounces {
            self.calm = 0;
            self.level -= 1;
            self.refused_level = self.refused_level.min(self.level);
            self.since_lower = 0;
            if self.level == 0 {
                self.bounces = self.bounces.saturating_sub(1);
            }
            return Some(self.level);
        }
        None
    }
}

fn usage_tier(used: u64, budget: u64) -> u32 {
    if budget == 0 {
        return 0;
    }
    match u128::from(used) * 100 / u128::from(budget) {
        0..=74 => 0,
        75..=84 => 1,
        85..=91 => 2,
        92..=95 => 3,
        _ => 4,
    }
}

fn step_tier(old: u32, cool: u32, now: u32) -> (u32, u32) {
    if now >= old {
        (now, if now > 0 { 30 } else { 0 })
    } else if cool > 0 {
        (old, cool - 1)
    } else {
        (old - 1, 10)
    }
}

#[inline]
fn over_budget_floor(tight_card: bool) -> u32 {
    // On < 10 GiB cards, keep nearest camera band whole unless the title's streaming pool actually refuses.
    if tight_card { CARD_OVER_MOST } else { MOST_PRESSURE }
}

static LEVEL: AtomicU32 = AtomicU32::new(0);
static TIER: AtomicU32 = AtomicU32::new(0);
static TIER_COOL: AtomicU32 = AtomicU32::new(0);
static LATE_BITS: AtomicU32 = AtomicU32::new(0);
static VICE_COOL: AtomicU32 = AtomicU32::new(0);
static BAND_CALLS: AtomicU64 = AtomicU64::new(0);
static STATE: Mutex<(Pressure, u64)> = Mutex::new((Pressure::NEW, 0));

/// Hot-path lock-free distance-band drop queried by `engine::small::level`.
#[inline]
pub(crate) fn band_drop(band: u32) -> u32 {
    if !enabled() {
        return 0;
    }
    BAND_CALLS.fetch_add(1, Relaxed);
    adaptive_drop_for(LEVEL.load(Relaxed), band)
}

/// Records one presented real frame interval (`us` microseconds).
pub(crate) fn presented(us: u32) {
    if !enabled() {
        return;
    }
    let history = (LATE_BITS.load(Relaxed) << 1 | u32::from(us > 35_714)) & 255;
    LATE_BITS.store(history, Relaxed);
    let cool = if LEVEL.load(Relaxed) > 0 || TIER.load(Relaxed) >= 2 {
        90
    } else {
        VICE_COOL.load(Relaxed).saturating_sub(1)
    };
    VICE_COOL.store(cool, Relaxed);
}

#[inline]
pub(crate) fn late() -> bool {
    enabled() && LATE_BITS.load(Relaxed).count_ones() >= 5
}

/// Scales the per-frame byte budget for speculative texture upgrades (`FINER_A_FRAME`).
pub(crate) fn finer_budget(bound: u64) -> u64 {
    if !enabled() {
        return bound;
    }
    finer_under(bound, TIER.load(Relaxed), LEVEL.load(Relaxed), late())
}

/// A `bound` above the usual 48 MiB counts only while nothing presses; else it is scaled as 48 MiB are.
fn finer_under(bound: u64, tier: u32, level: u32, late: bool) -> u64 {
    if tier == 0 && level == 0 && !late {
        return bound.max(4 * MIB);
    }
    let bound = bound.min(48 * MIB);
    let tier_cap = [48, 36, 24, 16, 8][tier.min(4) as usize] * MIB;
    let by_pressure = match (level, late) {
        (0, false) => bound,
        (0, true) | (1, false) => bound * 3 / 4,
        (1 | 2, _) => bound / 2,
        _ => bound / 4,
    };
    bound.min(tier_cap).min(by_pressure).max(4 * MIB)
}

/// Scales the per-command-list byte cap (`AT_ONCE`) on the file texture copy queue.
pub(crate) fn list_budget(bound: u64) -> u64 {
    if !enabled() {
        return bound;
    }
    list_under(bound, TIER.load(Relaxed), LEVEL.load(Relaxed), late())
}

/// A `bound` above the usual 64 MiB counts only while nothing presses; else it is capped as 64 MiB are.
fn list_under(bound: u64, tier: u32, level: u32, late: bool) -> u64 {
    if tier == 0 && level == 0 && !late {
        return bound;
    }
    bound.min([64, 56, 40, 24, 16][tier.min(4) as usize] * MIB)
}

/// Caps unused kept file textures under VRAM pressure or post-pressure cooldown.
pub(crate) fn kept_cap(most: u64, budget: Option<(u64, u64)>) -> u64 {
    if !enabled() {
        return most;
    }
    let Some((room, used)) = budget.filter(|&(room, _)| room != 0) else {
        return most;
    };
    let dedicated = card::get().map_or(0, |c| c.memory);
    let tight = is_tight_card(dedicated, room);
    if !tight && LEVEL.load(Relaxed) == 0 && TIER.load(Relaxed) < 2 {
        return most;
    }
    let (_, target) = target_for(room, dedicated);
    let t = TIER.load(Relaxed);
    let lvl = LEVEL.load(Relaxed);
    let eight_gb = dedicated >= SIX_GB_DEDICATED && tight;
    let free = room.saturating_sub(used);
    // On 8 GB cards while >= 512 MiB DXGI VRAM is still free (and streaming pool is not refusing),
    // preserve a 96 MiB warm cache floor instead of collapsing to 16 MiB and thrashing reborn textures.
    let floor = if eight_gb && lvl < 3 && free >= 512 * MIB { 96 * MIB } else { 0 };
    if lvl >= 2 || t >= 3 || used >= target {
        return most.min((16 * MIB).max(floor));
    }
    if lvl == 1 || t == 2 || VICE_COOL.load(Relaxed) > 0 {
        return most.min((48 * MIB).max(floor));
    }
    let spare = target.saturating_sub(used).saturating_sub(u64::from(t) * 64 * MIB);
    if tight {
        let base = 64 * MIB;
        let adaptive = if spare >= 256 * MIB {
            base + 128 * MIB
        } else if spare >= 128 * MIB {
            base + 64 * MIB
        } else if spare >= 64 * MIB {
            base + 32 * MIB
        } else {
            base
        };
        most.min(adaptive)
    } else {
        most
    }
}

/// Stepped once per rendered frame (`Renderer::frame`).
pub(crate) fn frame() {
    if !enabled() {
        return;
    }
    let dedicated = card::get().map_or(0, |c| c.memory);
    let memory = {
        let [used, room] = card::seen();
        if room != 0 {
            Some([used, room])
        } else {
            card::memory_used().filter(|&[_, room]| room != 0)
        }
    };
    if let Some([used, room]) = memory {
        let (effective, _) = target_for(room, dedicated);
        let (t, c) = step_tier(TIER.load(Relaxed), TIER_COOL.load(Relaxed), usage_tier(used, effective));
        TIER.store(t, Relaxed);
        TIER_COOL.store(c, Relaxed);
    } else {
        TIER.store(0, Relaxed);
        TIER_COOL.store(0, Relaxed);
    }

    let card_floor = memory.map(|[used, room]| {
        let (effective, target) = target_for(room, dedicated);
        if used > effective {
            over_budget_floor(is_tight_card(dedicated, room))
        } else if used > target {
            CARD_OVER_MOST
        } else {
            0
        }
    });

    let [pool_used, pool_budget, refused_total] = crate::system::streamed_pressure_sample().unwrap_or([0; 3]);
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let refused = refused_total.saturating_sub(state.1);
    state.1 = refused_total;
    let pool_milli = if pool_budget == 0 {
        0
    } else {
        (u128::from(pool_used) * 1000 / u128::from(pool_budget)) as u64
    };
    if let Some(next) = state.0.step(Sample { refused, pool_milli, card_floor }) {
        LEVEL.store(next, Relaxed);
        let [used_mb, eff_mb, target_mb] = memory.map_or([0; 3], |[u, r]| {
            let (eff, tgt) = target_for(r, dedicated);
            [u >> 20, eff >> 20, tgt >> 20]
        });
        tracing::info!(
            level = next,
            tier = TIER.load(Relaxed),
            used_mb,
            target_mb,
            effective_budget_mb = eff_mb,
            pool_mb = pool_used >> 20,
            pool_budget_mb = pool_budget >> 20,
            refused,
            "PC renderer: streaming pressure: far streamed textures thinned to level {next} of {MOST_PRESSURE} (0: as the title chooses)"
        );
    }
}

pub(crate) fn line() -> String {
    let dedicated = card::get().map_or(0, |c| c.memory);
    let [used, room] = card::memory_used().unwrap_or([0, 0]);
    let (effective, target) = target_for(room, dedicated);
    format!(
        "vram guard: level {} of {MOST_PRESSURE}, tier {}, late {}, {} of {} MiB (effective {} MiB, target {} MiB), {} band checks",
        LEVEL.load(Relaxed),
        TIER.load(Relaxed),
        late(),
        used >> 20,
        room >> 20,
        effective >> 20,
        target >> 20,
        BAND_CALLS.load(Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESSED: Sample = Sample { refused: 100, pool_milli: 1000, card_floor: Some(0) };
    const CALM: Sample = Sample { refused: 0, pool_milli: 700, card_floor: Some(0) };
    const OVER_TARGET: Sample = Sample { card_floor: Some(CARD_OVER_MOST), ..CALM };

    fn run(p: &mut Pressure, s: Sample, frames: u32) -> Vec<u32> {
        (0..frames).filter_map(|_| p.step(s)).collect()
    }

    #[test]
    fn far_bands_thin_first_and_nearest_stays_whole_until_level_three() {
        assert_eq!([0, 1, 2, 3].map(|b| adaptive_drop_for(0, b)), [0, 0, 0, 0]);
        assert_eq!([0, 1, 2, 3].map(|b| adaptive_drop_for(1, b)), [1, 1, 0, 0]);
        assert_eq!([0, 1, 2, 3].map(|b| adaptive_drop_for(2, b)), [2, 1, 1, 0]);
        assert_eq!([0, 1, 2, 3].map(|b| adaptive_drop_for(3, b)), [3, 2, 1, 1]);
        assert_eq!([0, 1, 2, 3].map(|b| adaptive_drop_for(4, b)), [3, 2, 2, 2]);
    }

    #[test]
    fn tight_card_over_target_caps_at_level_two_while_refusals_reach_four() {
        let mut p = Pressure::default();
        assert_eq!(run(&mut p, OVER_TARGET, 10_000), [1, 2]);
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES * 2), [3, 4]);
        assert_eq!(run(&mut p, OVER_TARGET, LOWER_FRAMES * 4), [3, 2]);
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES * 8), [1, 0]);
    }

    #[test]
    fn target_for_caps_tight_cards_at_85_percent_of_dedicated_vram() {
        // 6 GB RTX 4050 (5,920 MiB dedicated, 5,632 MiB SIX_ROOM): streaming ceiling 5,032 MiB, target ~4,613 MiB.
        let (eff6, tgt6) = target_for(5632 * MIB, 5920 * MIB);
        assert_eq!(eff6 / MIB, 5032);
        assert_eq!(tgt6, eff6 - (eff6 / 12).max(384 * MIB));
        // 8 GB RTX 5060 Laptop (7,899 MiB dedicated, 6,967 MiB DXGI budget): keeps full DXGI budget with ~497 MiB margin (~6,470 MiB target).
        let (eff8, tgt8) = target_for(6967 * MIB, 7899 * MIB);
        assert_eq!(eff8, 6967 * MIB);
        assert_eq!(tgt8, eff8 - (eff8 / 14).max(384 * MIB));
        assert!(tgt8 >= 6450 * MIB, "8 GB card should not thin textures at 6.1 GiB when 800+ MiB is free");
        // Lower explicit player cap (e.g. 4,000 MiB) still wins.
        let (capped, _) = target_for(4000 * MIB, 5920 * MIB);
        assert_eq!(capped, 4000 * MIB);
        // 12 GB RTX 5070 (12,282 MiB dedicated, 11,147 MiB DXGI budget): keeps full DXGI budget.
        let (eff12, tgt12) = target_for(11_147 * MIB, 12_282 * MIB);
        assert_eq!(eff12, 11_147 * MIB);
        assert_eq!(tgt12, eff12 - (eff12 / 32).max(256 * MIB));
    }

    #[test]
    fn usage_tiers_and_gradual_recovery() {
        for (v, expected) in [(74, 0), (75, 1), (84, 1), (85, 2), (91, 2), (92, 3), (95, 3), (96, 4), (120, 4)] {
            assert_eq!(usage_tier(v, 100), expected);
        }
        let mut s = step_tier(0, 0, 4);
        for _ in 0..30 {
            s = step_tier(s.0, s.1, 0);
        }
        assert_eq!(s, (4, 0));
        assert_eq!(step_tier(4, 0, 0), (3, 10));
    }

    #[test]
    fn raised_streaming_budgets_count_only_while_nothing_presses() {
        assert_eq!(finer_under(96 * MIB, 0, 0, false), 96 * MIB);
        assert_eq!(list_under(128 * MIB, 0, 0, false), 128 * MIB);
        for tier in 0..=5 {
            for level in 0..=MOST_PRESSURE {
                for late in [false, true] {
                    if (tier, level, late) == (0, 0, false) {
                        assert_eq!((finer_under(48 * MIB, 0, 0, false), list_under(64 * MIB, 0, 0, false)), (48 * MIB, 64 * MIB));
                        continue;
                    }
                    let at = (tier, level, late);
                    assert_eq!(finer_under(256 * MIB, tier, level, late), finer_under(48 * MIB, tier, level, late), "{at:?}");
                    assert_eq!(list_under(256 * MIB, tier, level, late), list_under(64 * MIB, tier, level, late), "{at:?}");
                    assert!(finer_under(16 * MIB, tier, level, late) <= 16 * MIB && list_under(16 * MIB, tier, level, late) <= 16 * MIB, "{at:?}");
                }
            }
        }
    }
}
