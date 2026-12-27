//! Windows ends the session (sign out, shut down, restart, or an installer
//! closing the applications whose files it replaces) with the game open.
//!
//! Ported from VIctory Bogdy PR #661 (`@Habluer`, GPL-3.0-or-later).
//!
//! Windows asks every top-level window first (`WM_QUERYENDSESSION`), then tells
//! each the answer (`WM_ENDSESSION`). Once the windows have returned from the
//! second message the process can be killed at any time, so the game's window
//! answers it only when the run has ended, or after [`LONGEST`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::WAIT_FAILED;
use windows::Win32::UI::WindowsAndMessaging::{
    MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_NOREMOVE, PM_QS_SENDMESSAGE,
    PeekMessageW, QS_SENDMESSAGE, WM_ENDSESSION, WM_QUERYENDSESSION,
};

/// How long the window holds `WM_ENDSESSION` at most. The title's ending
/// takes up to 1 s to suspend it and 3 s for the saves, then the pipelines;
/// Windows calls an application hung after 5 s (`HungAppTimeout`).
const LONGEST: Duration = Duration::from_millis(4500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// May the session end? Nothing is ended yet: another application can
    /// still refuse.
    Asked,
    /// The session goes on after all.
    Canceled,
    /// The session ends.
    Ending,
}

fn step(message: u32, wparam: usize) -> Option<Step> {
    match message {
        WM_QUERYENDSESSION => Some(Step::Asked),
        WM_ENDSESSION if wparam == 0 => Some(Step::Canceled),
        WM_ENDSESSION => Some(Step::Ending),
        _ => None,
    }
}

/// The window's answer. `end` starts the title's ending and returns at once;
/// `wait` holds the message, once: a repeated message is answered directly,
/// also one that arrives inside `wait`.
fn answer(step: Step, held: &AtomicBool, end: impl FnOnce(), wait: impl FnOnce()) -> isize {
    match step {
        Step::Asked => 1,
        Step::Canceled => 0,
        Step::Ending => {
            end();
            if !held.swap(true, Ordering::AcqRel) {
                wait();
            }
            0
        }
    }
}

/// Handles the session messages of the game's window (the same window whose
/// close ends the run); `None` for any other message or window. `end` ends
/// the title without blocking and does nothing if it is ending already; the
/// process then normally ends inside this call.
pub fn session_end(
    hwnd: *mut std::ffi::c_void,
    message: u32,
    wparam: usize,
    end: impl FnOnce(),
) -> Option<isize> {
    static HELD: AtomicBool = AtomicBool::new(false);
    let step = step(message, wparam)?;
    if !super::is_game_window(hwnd) {
        return None;
    }
    tracing::info!(?step, "window: Windows is ending the session");
    Some(answer(step, &HELD, end, || {
        answer_sent_messages(LONGEST);
        tracing::warn!("window: the title is still ending; Windows may end the process now");
    }))
}

/// Holds the calling window thread for `time`, but lets in what other
/// threads send its windows: titles hand the suspend to their window thread
/// and wait for it, and so does DXGI. Posted messages stay queued, so the
/// title's own loop is not run from inside its window procedure.
fn answer_sent_messages(time: Duration) {
    let until = Instant::now() + time;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        let slice = left.min(Duration::from_millis(50));
        let mut message = MSG::default();
        // SAFETY: waits on this thread's queue only; `message` is ours, and
        // nothing is taken off the queue (sent messages are delivered).
        unsafe {
            let woke = MsgWaitForMultipleObjectsEx(
                None,
                slice.as_millis().max(1) as u32,
                QS_SENDMESSAGE,
                MWMO_INPUTAVAILABLE,
            );
            if woke == WAIT_FAILED {
                std::thread::sleep(slice);
            }
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn only_the_session_messages_are_taken() {
        assert_eq!(step(WM_QUERYENDSESSION, 0), Some(Step::Asked));
        assert_eq!(step(WM_ENDSESSION, 0), Some(Step::Canceled));
        assert_eq!(step(WM_ENDSESSION, 1), Some(Step::Ending));
        assert_eq!(step(super::super::WM_CLOSE, 1), None);
    }

    #[test]
    fn asking_and_canceling_end_nothing() {
        let held = AtomicBool::new(false);
        assert_eq!(
            answer(Step::Asked, &held, || unreachable!(), || unreachable!()),
            1
        );
        assert_eq!(
            answer(Step::Canceled, &held, || unreachable!(), || unreachable!()),
            0
        );
        assert!(!held.load(Ordering::Relaxed));
    }

    #[test]
    fn a_repeated_end_waits_once_even_from_inside_the_wait() {
        let held = AtomicBool::new(false);
        let waits = Cell::new(0);
        let ends = Cell::new(0);
        let end = || ends.set(ends.get() + 1);
        let result = answer(Step::Ending, &held, end, || {
            assert_eq!(ends.get(), 1, "the ending starts before the wait");
            waits.set(waits.get() + 1);
            assert_eq!(answer(Step::Ending, &held, end, || unreachable!()), 0);
        });
        assert_eq!(result, 0);
        assert_eq!(answer(Step::Ending, &held, end, || unreachable!()), 0);
        assert_eq!(waits.get(), 1);
    }

    #[test]
    fn a_window_that_is_not_the_games_is_left_alone() {
        for message in [WM_QUERYENDSESSION, WM_ENDSESSION] {
            assert_eq!(
                session_end(std::ptr::null_mut(), message, 1, || unreachable!()),
                None
            );
        }
    }

    #[test]
    fn the_wait_is_bounded() {
        let start = Instant::now();
        answer_sent_messages(Duration::from_millis(120));
        assert!(start.elapsed() >= Duration::from_millis(120));
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
