//! Stream the mip levels an upscaler needs. Adapted from LarpSandwich Native by MochaMishu
//! (engine/texture_distance.rs, render/samplers.rs and render/governor.rs, GPL-3.0-or-later).
//!
//! All streaming quality presets set +0x71287F0 to 1. The scale update then loads a constant
//! instead of calling the upscaler and taking exp2(-bias). Redirect just that call and branch.
//! The adjacent constant load patched by `finer` remains the fallback on rollback or mismatch.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use larp_game::settings::{MIP_AUTO_SOFT, MIP_STABLE};

const BRANCH: usize = 0xB1_8F8A;
const CALL: usize = 0xB1_8F96;
const GET: [u8; 5] = [0xE8, 0x45, 0xD0, 0x95, 0x01];
// vmovss xmm0, [rip + ...] (+0x75B3120), ret
const NUMBER: usize = 0x247_5FE0;
const READ: [u8; 9] = [0xC5, 0xFA, 0x10, 0x05, 0x38, 0xD1, 0x13, 0x05, 0xC3];
const PACE: f32 = 0.25;
const AWAY: Duration = Duration::from_secs(2);
const CALM: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Distance {
    Menu,
    Auto,
    Fixed(f32),
}

fn configured(value: Option<&str>) -> Option<Distance> {
    let Some(value) = value else { return Some(Distance::Menu) };
    let word = value.trim().to_ascii_lowercase();
    match word.as_str() {
        "0" | "off" | "false" | "no" => None,
        "auto" | "on" => Some(Distance::Auto),
        "game" => Some(Distance::Fixed(1.0)),
        _ => match word.strip_suffix('x').unwrap_or(&word).parse::<f32>() {
            Ok(n) if n.is_finite() && n > 0.0 => Some(Distance::Fixed(n.clamp(1.0, 4.0))),
            _ => {
                tracing::warn!("LARP_TEXTURE_DISTANCE={word:?} ignored, use auto, 1 to 4, or off");
                Some(Distance::Menu)
            }
        },
    }
}

struct Hook {
    mode: Distance,
    number: extern "system" fn() -> f32,
}

impl Hook {
    fn target(&self, enabled: bool, bias: f32) -> f32 {
        match self.mode {
            Distance::Menu if !enabled => 0.0,
            Distance::Fixed(times) => times.log2(),
            Distance::Menu | Distance::Auto => samplers_want((self.number)(), bias),
        }
    }
}

static HOOK: OnceLock<Hook> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(true);
static BIAS: AtomicU32 = AtomicU32::new((MIP_STABLE as f32).to_bits());
static GLIDE: Mutex<Glide> = Mutex::new(Glide { last: None, tight: None, requested: None });

pub(crate) fn sharper(value: Option<f64>) {
    ENABLED.store(value != Some(0.0), Relaxed);
    super::at_speed::sharper(value);
    super::finer::want(value == Some(1.0));
}

pub(crate) fn bias(value: Option<f64>) {
    BIAS.store((value.unwrap_or(MIP_STABLE) as f32).to_bits(), Relaxed);
}

pub(crate) fn automatic() -> bool {
    HOOK.get().is_some_and(|hook| matches!(hook.mode, Distance::Menu | Distance::Auto))
}

/// Only run the old frame update when at least one of its two instructions is still in use.
pub(crate) fn frame() {
    if HOOK.get().is_none() || !super::at_speed::installed() {
        super::finer::frame();
    }
}

/// The title reports log2(render fraction) - 1. Fade the extra 0.95 mip near native
/// resolution, as in LarpSandwich and Native's NVIDIA sampler path. No sampler is changed.
fn samplers_want(number: f32, bias: f32) -> f32 {
    if !number.is_finite() || number >= -1.0 || bias == 0.0 {
        return 0.0;
    }
    let part = (number + 1.0).max(-1.0);
    let scale = part.exp2();
    if scale >= 0.99 {
        return 0.0;
    }
    let extra = if bias == MIP_AUTO_SOFT as f32 { 0.0 } else { 0.95 * ((0.99 - scale) / (0.99 - 0.85)).clamp(0.0, 1.0) };
    extra - part
}

/// The renderer already samples the budget, including its short-memory / refused-allocation
/// latch. Never ask DXGI from a streaming worker. Small budgets get at most one extra mip.
fn thrift(dedicated: u64, (small, tight): (bool, bool)) -> f32 {
    if tight || dedicated < 7 << 30 {
        1.0
    } else if small || dedicated < 10 << 30 {
        0.5
    } else {
        0.0
    }
}

pub(super) fn saving() -> f32 {
    thrift(crate::render::card_memory(), crate::render::card_memory_pressure())
}

#[derive(Default)]
struct Glide {
    last: Option<(f32, Instant)>,
    tight: Option<Instant>,
    requested: Option<(f32, f32)>,
}

impl Glide {
    /// Work directly in mips. Saving half of two levels means 2x instead of 4x.
    /// Give up the boost immediately on pressure, then wait for sustained headroom
    /// and ease back in even if a load screen interrupted the frame callbacks.
    fn step(&mut self, now: Instant, target: f32, saved: f32) -> f32 {
        if saved == 1.0 {
            self.tight = Some(now);
        }
        let recovering = self.tight.is_some();
        let level = if self.tight.is_some_and(|at| now.saturating_duration_since(at) < CALM) {
            0.0
        } else {
            self.tight = None;
            let to = target * (1.0 - saved);
            match self.last {
                Some((was, at)) if now.saturating_duration_since(at) < AWAY => {
                    let limit = PACE * now.saturating_duration_since(at).as_secs_f32();
                    (was + (to - was).clamp(-limit, limit)).min(2.0 * (1.0 - saved))
                }
                _ if recovering || saved > 0.0 => 0.0,
                _ => to,
            }
        };
        self.last = Some((level, now));
        level
    }
}

/// Called once per frame. The engine does the exponentiation and stores both the
/// multiplier and its square. Returning zero leaves both at one.
extern "system" fn levels() -> f32 {
    let Some(hook) = HOOK.get() else { return 0.0 };
    let target = hook.target(ENABLED.load(Relaxed), f32::from_bits(BIAS.load(Relaxed)));
    let saved = saving();
    let mut glide = GLIDE.lock().unwrap_or_else(PoisonError::into_inner);
    let level = glide.step(Instant::now(), target, saved);
    if glide.requested.replace((target, saved)) != Some((target, saved)) {
        drop(glide);
        tracing::info!(
            "texture streaming: {:?}, target {:.2}x, memory allowance {:.2}x, now {:.2}x",
            hook.mode,
            target.exp2(),
            (target * (1.0 - saved)).exp2(),
            level.exp2()
        );
    }
    -level
}

/// # Safety
/// The verified program is mapped at `base` and no thread has entered it yet.
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    let Some(mode) = configured(std::env::var("LARP_TEXTURE_DISTANCE").ok().as_deref()) else { return Ok(()) };
    if !super::image::matches(base, NUMBER, &READ) {
        tracing::warn!("texture distance: unexpected upscaler getter, keeping Sharper Textures");
        return Ok(());
    }
    // SAFETY: the original call targets NUMBER. Both sites are checked before either
    // write and the call is restored if forcing the branch fails.
    unsafe {
        super::patch_pair::apply(base, "texture distance", [(CALL, &GET), (BRANCH, &[0x74, 0x0A])], |i, at, old| {
            if i == 0 {
                larp_loader::call_site(at, &GET, levels as *const () as usize).map_err(|e| e.to_string())
            } else {
                larp_loader::patch(at, old, &[0xEB, 0x0A]).map_err(|e| e.to_string())?;
                // The verified leaf reads only the engine's current upscaler bias.
                let number = std::mem::transmute::<usize, extern "system" fn() -> f32>(base + NUMBER);
                let _ = HOOK.set(Hook { mode, number });
                Ok(())
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_and_rollback_are_distinct() {
        assert_eq!(configured(None), Some(Distance::Menu));
        for word in ["0", " off ", "FALSE", "no"] {
            assert_eq!(configured(Some(word)), None);
        }
        assert_eq!(configured(Some(" AUTO ")), Some(Distance::Auto));
        for (word, scale) in [("game", 1.0), ("1", 1.0), ("1.5X", 1.5), ("3", 3.0), ("5", 4.0)] {
            assert_eq!(configured(Some(word)), Some(Distance::Fixed(scale)));
        }
        for word in ["NaN", "inf", "-1", "2xx", ""] {
            assert_eq!(configured(Some(word)), Some(Distance::Menu));
        }
    }

    #[test]
    fn fixed_and_auto_overrides_take_precedence_over_the_live_menu_switch() {
        extern "system" fn performance() -> f32 {
            -2.0
        }
        let target = |mode, enabled| Hook { mode, number: performance }.target(enabled, MIP_STABLE as f32);
        assert_eq!(target(Distance::Menu, false), 0.0);
        assert_eq!(target(Distance::Menu, true), 1.95);
        assert_eq!(target(Distance::Auto, false), 1.95);
        for enabled in [true, false] {
            for times in [1.0, 1.5, 3.0, 4.0] {
                let returned = -target(Distance::Fixed(times), enabled);
                assert!(((-returned).exp2() - times).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn quality_balanced_and_performance_match_the_reference_distances() {
        let stable = MIP_STABLE as f32;
        for (part, times) in [(2.0f32 / 3.0, 2.90), (0.58, 3.33), (0.5, 3.86), (1.0, 1.0), (0.995, 1.0)] {
            let number = part.log2() - 1.0;
            let actual = samplers_want(number, stable).exp2();
            assert!((actual - times).abs() < 0.01, "{part} gave {actual}");
            assert_eq!(samplers_want(number, 0.0), 0.0);
        }
        assert_eq!(samplers_want(-2.0, MIP_AUTO_SOFT as f32), 1.0);
        assert_eq!(samplers_want(-4.0, stable), samplers_want(-2.0, stable));
        for number in [0.0, -0.5, 1.0, f32::NAN, f32::NEG_INFINITY, f32::INFINITY] {
            assert_eq!(samplers_want(number, stable), 0.0);
        }
    }

    #[test]
    fn a_mode_switch_moves_a_quarter_mip_per_second_in_either_direction() {
        let start = Instant::now();
        let mut glide = Glide::default();
        let mut at = |ms, target| glide.step(start + Duration::from_millis(ms), target, 0.0);
        assert_eq!(at(0, 1.5), 1.5);
        assert_eq!(at(1000, 0.0), 1.25);
        assert_eq!(at(1500, 2.0), 1.375);
        assert_eq!(at(2000, 1.4), 1.4);
        assert_eq!(at(4000, 0.0), 0.0);
        for i in 1..=375 {
            assert!((at(4000 + i * 16, 1.5) - i as f32 * 0.004).abs() < 2e-5);
        }
    }

    #[test]
    fn pressure_sheds_the_boost_immediately_and_waits_before_recovery() {
        let start = Instant::now();
        let mut glide = Glide::default();
        let mut at = |secs, saved| glide.step(start + Duration::from_secs(secs), 2.0, saved).exp2();
        let normal = thrift(16 << 30, (false, false));
        let small = thrift(8 << 30, (false, false));
        let tight = thrift(16 << 30, (false, true));
        assert_eq!(thrift(16 << 30, (true, false)), small);
        assert_eq!(thrift(8 << 30, (false, true)), tight);
        assert_eq!(thrift(0, (false, false)), 1.0);
        assert_eq!(thrift(6 << 30, (false, false)), 1.0);
        assert_eq!(at(0, normal), 4.0);
        assert_eq!(at(1, small), 2.0);
        assert_eq!(at(2, tight), 1.0);
        assert_eq!(at(8, normal), 1.0);
        assert_eq!(at(9, tight), 1.0);
        assert_eq!(at(16, normal), 1.0);
        for i in 1..=8 {
            assert_eq!(at(16 + i, small), (0.25 * i as f32).min(1.0).exp2());
        }
        assert_eq!(at(25, tight), 1.0);
        assert_eq!(at(45, normal), 1.0);
    }

    #[test]
    #[ignore = "needs the retail image (TEQUILA_TEST_PROGRAM), no title code is run"]
    fn retail_hooks_coexist_with_sharper_textures_and_reject_mismatches() {
        let base = super::super::program_tests::lay_out().base;
        let matches = |at, bytes: &[u8]| super::super::image::matches(base, at, bytes);
        // SAFETY: private copy of the verified retail program, never executed.
        unsafe {
            super::super::finer::install(base).unwrap();
            for site in [BRANCH, CALL, NUMBER] {
                let byte = (base + site) as *mut u8;
                *byte ^= 1;
                install(base).unwrap();
                *byte ^= 1;
                assert!(matches(BRANCH, &[0x74, 0x0A]) && matches(CALL, &GET));
            }
            install(base).unwrap();
            if configured(std::env::var("LARP_TEXTURE_DISTANCE").ok().as_deref()).is_some() {
                assert!(matches(BRANCH, &[0xEB, 0x0A]) && matches(CALL, &[0xE8]) && !matches(CALL, &GET));
            } else {
                assert!(matches(BRANCH, &[0x74, 0x0A]) && matches(CALL, &GET));
            }
            assert!(matches(NUMBER, &READ));
        }
    }
}
