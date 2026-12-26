//! Native ESC pause menu Exit to Desktop action for the identified Series 1.0.2.1 build.
//! Ported from `larp-more-better/larp-more-better` PR #867 (`Anon0ne`, GPL-3.0).

mod desktop;
pub(crate) mod offsets;

use larp_loader::LoadedImage;

/// Whether the Exit to Desktop confirmation dialog is currently open.
pub(crate) fn asking() -> bool {
    desktop::asking()
}

fn enabled() -> bool {
    let off = |name: &str| {
        std::env::var(name).ok().is_some_and(|v| {
            let v = v.trim();
            v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false")
        })
    };
    !off("LARP_ESC_EXIT") && !off("LMB_ESC_EXIT")
}

/// Installs the script-event hook and the main ESC pause-menu "Exit to Desktop" row.
///
/// # Safety
/// The image must be the mapped, relocated Series 1.0.2.1 build and no title threads
/// may have started yet.
pub unsafe fn install(image: &LoadedImage) -> Result<(), &'static str> {
    if !enabled() {
        tracing::info!("pause menu: Exit to Desktop disabled by environment");
        return Ok(());
    }
    // SAFETY: recognized Series 1.0.2.1 build before any title thread starts.
    unsafe { crate::scriptevents::install(image) }?;
    // SAFETY: same image and stopped-thread guarantee.
    unsafe { desktop::install(image) }
}
