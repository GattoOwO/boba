//! Tells Windows that the game draws in the screen's real pixels.
//!
//! Ported from `larp-more-better` PR #738 (`@davemathews12`, GPL-3.0-or-later).
//!
//! A program that says nothing is taken for one that knows no display
//! scaling (`DPI_AWARENESS_CONTEXT_UNAWARE`, the default). With Windows'
//! display scaling above 100% it is then shown a smaller screen (e.g., 1080p
//! at 125% as 1536x864), and the desktop stretches its window to the real
//! one. A stretched window goes through the desktop's compositor on every
//! frame: it is never handed to the screen directly, so G-SYNC and VRR stay
//! off and the picture comes later.
//!
//! The awareness is the process's, can be set once, and has to be set before
//! the first window, of the title or of a mod. A choice made in the
//! program's Properties > Compatibility > "Change high DPI settings" is
//! Windows' to apply before the program starts, and is left as it is.

/// What [`declare`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Declared {
    /// Windows now gives the process real pixels.
    Now,
    /// It was set before (a compatibility setting, a manifest or a DLL).
    Before,
    /// Refused, with Windows' error code.
    Refused(u32),
}

/// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`, and the one before it for a
/// system that does not know that (Windows before 1703, older Wine).
const PER_MONITOR: [isize; 2] = [-4, -3];

/// Asks for each of [`PER_MONITOR`] until the system knows one. `set` makes
/// one call of `SetProcessDpiAwarenessContext`: the error it left, if any.
fn ask(mut set: impl FnMut(isize) -> Result<(), u32>) -> Declared {
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    for context in PER_MONITOR {
        match set(context) {
            Ok(()) => return Declared::Now,
            Err(ERROR_ACCESS_DENIED) => return Declared::Before,
            Err(ERROR_INVALID_PARAMETER) => {}
            Err(error) => return Declared::Refused(error),
        }
    }
    Declared::Refused(ERROR_INVALID_PARAMETER)
}

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn SetProcessDpiAwarenessContext(context: isize) -> i32;
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLastError() -> u32;
}

/// Declares the process aware of each monitor's scaling. Call before
/// anything that can make a window.
#[cfg(windows)]
pub fn declare() -> Declared {
    let done = ask(|context| {
        // SAFETY: a plain call that takes one of Windows' named values; the
        // error is read on the same thread right after it.
        unsafe {
            if SetProcessDpiAwarenessContext(context) != 0 {
                Ok(())
            } else {
                Err(GetLastError())
            }
        }
    });
    match done {
        Declared::Now => tracing::info!("display scaling: the game's window is in the screen's own pixels"),
        Declared::Before => tracing::info!(
            "display scaling: already set for boba.exe (a compatibility setting or a DLL), which stays"
        ),
        Declared::Refused(error) => tracing::warn!(
            error,
            "display scaling: Windows did not take the setting; above 100% scaling it stretches the window"
        ),
    }
    done
}

#[cfg(not(windows))]
pub fn declare() -> Declared {
    Declared::Refused(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_made_before_is_told_from_a_refusal() {
        let answers = |answers: &[Result<(), u32>]| {
            let (mut asked, mut left) = (Vec::new(), answers.iter().copied());
            let done = ask(|context| {
                asked.push(context);
                left.next().expect("asked again after an answer that settles it")
            });
            (done, asked)
        };
        assert_eq!(answers(&[Ok(())]), (Declared::Now, vec![-4]));
        assert_eq!(answers(&[Err(5)]), (Declared::Before, vec![-4]));
        assert_eq!(answers(&[Err(8)]), (Declared::Refused(8), vec![-4]));
        assert_eq!(answers(&[Err(87), Ok(())]), (Declared::Now, vec![-4, -3]), "an older system");
        assert_eq!(answers(&[Err(87), Err(5)]), (Declared::Before, vec![-4, -3]));
        assert_eq!(answers(&[Err(87), Err(87)]), (Declared::Refused(87), vec![-4, -3]));
    }

    /// A window a mod or the title makes before the call would keep the old
    /// scaling: nothing of the run may come first.
    #[test]
    fn the_run_declares_it_before_anything_that_can_make_a_window() {
        let main = include_str!("main.rs");
        let at = |what: &str| main.find(what).unwrap_or_else(|| panic!("main.rs has no `{what}`"));
        let declared = at("dpi::declare()");
        for later in ["mods::start_ultrawide(", "mods::load_mods()", "run::run("] {
            assert!(declared < at(later), "`{later}` runs before dpi::declare()");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_gives_every_later_thread_real_pixels() {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetThreadDpiAwarenessContext() -> isize;
            fn GetAwarenessFromDpiAwarenessContext(context: isize) -> i32;
        }
        /// `DPI_AWARENESS_PER_MONITOR_AWARE`, of both contexts.
        const EACH_MONITOR: i32 = 2;
        let first = declare();
        assert!(matches!(first, Declared::Now | Declared::Before), "{first:?}");
        if first == Declared::Now {
            // SAFETY: plain queries of the calling thread.
            let later = std::thread::spawn(|| unsafe { GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()) });
            assert_eq!(later.join().unwrap(), EACH_MONITOR);
        }
        assert_eq!(declare(), Declared::Before, "set once; a second call leaves it");
    }
}
