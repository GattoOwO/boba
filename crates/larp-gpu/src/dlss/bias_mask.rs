//! Isolate the two sources of DLSS history rejection when diagnosing shimmer.
//! Inspired by ZerefDragnee1l's LarpCity #1558. Keep the title's masks for
//! SR and RR. Brightness alone cannot distinguish particles from noisy rays.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Auto,
    Disabled,
    Title,
    Fallback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    None,
    Title,
    Luminance,
}

impl Policy {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" => Self::Disabled,
            "title" => Self::Title,
            "fallback" => Self::Fallback,
            _ => Self::Auto,
        }
    }

    fn title_allowed(self) -> bool {
        matches!(self, Self::Auto | Self::Title)
    }

    fn luminance(self, fix: bool) -> bool {
        self == Self::Fallback || (self == Self::Auto && !fix)
    }

    fn select(self, rr: bool, title: bool, fallback: bool, fix: bool) -> Source {
        if title && self.title_allowed() {
            Source::Title
        } else if rr && fallback && self.luminance(fix) {
            Source::Luminance
        } else {
            Source::None
        }
    }
}

fn policy() -> Policy {
    static MODE: OnceLock<Policy> = OnceLock::new();
    *MODE.get_or_init(|| Policy::parse(&std::env::var("LARP_DLSS_BIAS_MASK").unwrap_or_default()))
}

pub(super) fn firefly_fix() -> bool {
    static FIX: OnceLock<bool> = OnceLock::new();
    *FIX.get_or_init(|| crate::optimization("LARP_RR_FIREFLY_BIAS_FIX"))
}

/// Conversion starts with luminance whenever t7 is empty, even if t8
/// supplies transparency. Put a lone transparency mask in t7 so it retains
/// its continuous weights without importing specular noise. With neither
/// mask, omit the optional bias output. Folded colour cleanup has its own input.
fn conversion<T, C>(mode: Policy, fix: bool, mut masks: [Option<T>; 2], color: Option<C>) -> ([Option<T>; 2], Option<C>) {
    if !mode.luminance(fix) {
        if masks[0].is_none() {
            masks.swap(0, 1);
        }
        if masks[0].is_none() {
            return (masks, None);
        }
    }
    (masks, color)
}

pub(super) fn rr_inputs<T, C>(masks: [Option<T>; 2], color: Option<C>) -> ([Option<T>; 2], Option<C>) {
    conversion(policy(), firefly_fix(), masks, color)
}

/// Diagnostic title-only mode must bypass both combiners.
pub(super) fn combine_allowed() -> bool {
    policy() == Policy::Auto
}

pub(super) fn use_title() -> bool {
    policy().title_allowed()
}

pub(super) fn for_dispatch(
    rr: bool,
    title: Option<*mut c_void>,
    fallback: Option<*mut c_void>,
) -> Option<*mut c_void> {
    static SEEN: AtomicU32 = AtomicU32::new(0);
    let mode = policy();
    let source = mode.select(rr, title.is_some(), fallback.is_some(), firefly_fix());
    // At most one record per distinct path and source, even when RR toggles.
    let bit = 1 << (source as u32 + 3 * u32::from(rr));
    if SEEN.load(Relaxed) & bit == 0 && SEEN.fetch_or(bit, Relaxed) & bit == 0 {
        tracing::info!(rr, ?mode, ?source, "DLSS: current color bias mask");
    }
    match source {
        Source::Title => title,
        Source::Luminance => fallback,
        Source::None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_preserves_title_masks_and_only_uses_luminance_on_rollback() {
        for setting in ["", "1", "auto", "unexpected"] {
            let mode = Policy::parse(setting);
            for rr in [false, true] {
                for fix in [false, true] {
                    assert_eq!(mode.select(rr, true, true, fix), Source::Title);
                    assert_eq!(mode.select(rr, false, false, fix), Source::None);
                    assert_eq!(mode.select(rr, false, true, fix), if rr && !fix { Source::Luminance } else { Source::None });
                }
            }
        }
    }

    #[test]
    fn transparency_alone_never_imports_fireflies_from_the_colour_input() {
        let (title, glass, color) = (Some(1), Some(2), Some(3));
        let inputs = |masks| conversion(Policy::Auto, true, masks, color);
        assert_eq!(inputs([title, glass]), ([title, glass], color));
        assert_eq!(inputs([None, glass]), ([glass, None], color));
        assert_eq!(inputs([None, None]), ([None, None], None));
        assert_eq!(conversion(Policy::Auto, false, [None, glass], color), ([None, glass], color));
        assert_eq!(conversion(Policy::Fallback, true, [None::<u8>, None], color).1, color);
    }

    #[test]
    fn isolation_does_not_silently_reenable_the_other_mask() {
        for setting in ["0", " OFF ", "false"] {
            let mode = Policy::parse(setting);
            assert!(!mode.title_allowed());
            assert_eq!(mode.select(true, true, true, true), Source::None);
            assert_eq!(mode.select(false, true, false, false), Source::None);
        }
        let title = Policy::parse("title");
        assert_eq!(title.select(true, false, true, false), Source::None);
        assert_eq!(title.select(false, true, false, true), Source::Title);
        let fallback = Policy::parse("fallback");
        assert!(!fallback.title_allowed());
        assert_eq!(fallback.select(true, true, true, true), Source::Luminance);
        assert_eq!(fallback.select(false, true, true, false), Source::None);
    }
}
