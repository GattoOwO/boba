//! The question before the game ends, which the pause menu's "Exit Game" row asks ([`crate::achievements::pause`]). While it is up the pads, keys
//! and mouse are ours, as with the other panels.
//!
//! "Cancel" is chosen when it opens, so that a second press of what opened it closes it again. Left and right choose, A or Enter takes the chosen
//! one, B, Esc, Backspace or the right mouse button go back to the pause menu, and either button can be clicked.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};

use super::page::*;
use super::tequila::Click;
use super::{Pane, f1, lock, paint};

/// The key or button that opened it may be heard of only now, and takes nothing.
const LATE: Duration = Duration::from_millis(200);

/// In the height of the panel's text.
const WIDE: f32 = 30.0;
const MARGIN: f32 = 1.5;
const BUTTON: [f32; 2] = [12.75, 2.6];
const BUTTONS_AT: f32 = 6.2;
/// Where "Cancel" and "Exit Game" begin, from the left.
const LEFTS: [f32; 2] = [MARGIN, WIDE - MARGIN - BUTTON[0]];
const HIGH: f32 = BUTTONS_AT + BUTTON[1] + 1.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Go {
    /// To "Cancel".
    Left,
    /// To "Exit Game".
    Right,
    Other,
    Confirm,
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Stays,
    Closes,
    Ends,
}

#[derive(Clone, Copy, Debug)]
struct Question {
    on_exit: bool,
    opened: Instant,
}

impl Question {
    fn new(now: Instant) -> Self {
        Self { on_exit: false, opened: now }
    }

    fn go(&mut self, what: Go, now: Instant) -> Outcome {
        match what {
            Go::Left => self.on_exit = false,
            Go::Right => self.on_exit = true,
            Go::Other => self.on_exit = !self.on_exit,
            Go::Back => return Outcome::Closes,
            Go::Confirm if now.saturating_duration_since(self.opened) < LATE => {}
            Go::Confirm => return if self.on_exit { Outcome::Ends } else { Outcome::Closes },
        }
        Outcome::Stays
    }
}

static OPEN: AtomicBool = AtomicBool::new(false);
static QUESTION: Mutex<Option<Question>> = Mutex::new(None);

pub(crate) fn is_open() -> bool {
    OPEN.load(Relaxed)
}

/// Asks. Without the panels' thread nobody could answer, and nothing happens: the game never ends unasked.
pub(crate) fn open() {
    if !super::there_are_any() {
        return tracing::warn!("exit game: the question cannot be shown");
    }
    *lock(&QUESTION) = Some(Question::new(Instant::now()));
    OPEN.store(true, Relaxed);
    tracing::info!("exit game: asking");
    super::page_changed();
}

/// Does what the player wants; `end` ends the game.
fn answer(what: Go, now: Instant, end: impl FnOnce(&str)) {
    let mut question = lock(&QUESTION);
    let Some(asked) = question.as_mut() else { return };
    match asked.go(what, now) {
        Outcome::Stays => {}
        Outcome::Closes => {
            *question = None;
            OPEN.store(false, Relaxed);
            tracing::info!("exit game: the player stays");
        }
        // (It stays open, so that nothing reaches the game on its way out.)
        Outcome::Ends => {
            *question = None;
            end("the player chose Exit Game in the pause menu");
        }
    }
}

fn of_key(vk: u8) -> Option<Go> {
    match vk {
        0x25 | 0x26 => Some(Go::Left),
        0x27 | 0x28 => Some(Go::Right),
        0x09 => Some(Go::Other),
        0x0d => Some(Go::Confirm),
        0x1b | 0x08 => Some(Go::Back),
        _ => None,
    }
}

/// What a pad asks with `new`ly pressed wishes. Back goes before all else.
fn of_pad(new: u32) -> Option<Go> {
    [(f1::BACK, Go::Back), (f1::LEFT | f1::UP, Go::Left), (f1::RIGHT | f1::DOWN, Go::Right), (f1::CONFIRM, Go::Confirm)]
        .into_iter()
        .find(|&(wishes, _)| new & wishes != 0)
        .map(|(_, go)| go)
}

fn em([width, height]: [u32; 2]) -> f32 {
    let (width, height) = (width as f32, height as f32);
    (height / 40.0).min(0.94 * width / WIDE).min(0.94 * height / HIGH).max(6.0)
}

/// Which button is at `place` (parts of the picture), for a panel of this size in its middle. `true`: "Exit Game".
fn button_at(place: [f32; 2], picture: [u32; 2], size: [u32; 2]) -> Option<bool> {
    let [x, y] = [0, 1].map(|i| (place[i] * picture[i] as f32 - middle(picture, size)[i] as f32) / size[i] as f32 * [WIDE, HIGH][i]);
    if !(BUTTONS_AT..BUTTONS_AT + BUTTON[1]).contains(&y) {
        return None;
    }
    [false, true].into_iter().find(|&exit| (LEFTS[usize::from(exit)]..LEFTS[usize::from(exit)] + BUTTON[0]).contains(&x))
}

fn middle(picture: [u32; 2], size: [u32; 2]) -> [u32; 2] {
    [0, 1].map(|i| picture[i].saturating_sub(size[i]) / 2)
}

fn page(on_exit: bool, [title, warning, cancel, exit]: [String; 4]) -> Page {
    let mut p = Page::wide(WIDE);
    p.more(HIGH);
    p.words([MARGIN, 0.8], [WIDE - 2.0 * MARGIN, 2.0], title, How::of(TEXT).em(1.35).bold().at(Side::Middle));
    p.words([MARGIN, 3.1], [WIDE - 2.0 * MARGIN, 2.6], warning, How::of(QUIET).at(Side::Middle).wrap());
    for (i, text) in [cancel, exit].into_iter().enumerate() {
        let colour = if (i == 1) == on_exit { ACCENT } else { CHOSEN };
        p.fill([LEFTS[i], BUTTONS_AT], BUTTON, colour);
        p.words([LEFTS[i], BUTTONS_AT], BUTTON, text, How::of(TEXT).bold().at(Side::Middle));
    }
    p.fill([0.0, 0.0], [WIDE, 0.18], ACCENT);
    p
}

/// What the panels' thread has of it.
#[derive(Default)]
pub(super) struct Shown {
    /// What was painted last: the chosen button and the picture.
    painted: Option<(bool, [u32; 2])>,
    pane: Option<Arc<Pane>>,
    /// What the pad held, while it is open.
    held: Option<u32>,
    /// A click that is answered once the mouse's button is up: the game would take one still held as its own.
    clicked: Option<Click>,
}

impl Shown {
    pub(super) fn pane(&self) -> Option<&Arc<Pane>> {
        self.pane.as_ref()
    }

    /// The keys, pads and mouse while it is open. `key`: one that has just gone down; `held`: what the pad holds.
    pub(super) fn ask(&mut self, key: Option<u8>, held: u32, click: Option<Click>, picture: [u32; 2]) {
        // (What was held while it opened was meant for the menu below.)
        let before = self.held.replace(held).unwrap_or(held);
        let now = Instant::now();
        let end = crate::system::end;
        if let Some(what) = key.and_then(of_key).or_else(|| of_pad(held & !before)) {
            answer(what, now, end);
        }
        self.clicked = click.or(self.clicked);
        // SAFETY: plain questions.
        let down = [VK_LBUTTON, VK_RBUTTON].into_iter().any(|button| unsafe { GetAsyncKeyState(i32::from(button)) } < 0);
        if !down && let Some(click) = self.clicked.take() {
            if click.right {
                answer(Go::Back, now, end);
            } else if let Some(exit) = self.pane.as_ref().and_then(|pane| button_at(click.at, picture, pane.size)) {
                answer(if exit { Go::Right } else { Go::Left }, now, end);
                answer(Go::Confirm, now, end);
            }
        }
    }

    /// Paints it anew if it has changed, or takes it away. Whether it did either.
    pub(super) fn repaint(&mut self, picture: [u32; 2], another: bool) -> bool {
        let now = lock(&QUESTION).map(|question| (question.on_exit, picture));
        if !is_open() {
            (self.held, self.clicked) = (None, None);
        }
        if now == self.painted && !(another && now.is_some()) {
            return false;
        }
        self.painted = now;
        // (The game has ended or the player stays: either way it goes. Without a picture nobody would see it: it waits.)
        self.pane = now.filter(|_| picture[0] != 0).and_then(|(on_exit, _)| {
            let words = ["exit_game.question", "exit_game.warning", "exit_game.cancel", "exit_game.row"].map(|key| crate::achievements::text(key).to_string());
            match paint::paint(&page(on_exit, words), em(picture)) {
                Ok((size, texels)) => Some(Arc::new(Pane { at: middle(picture, size), size, texels })),
                Err(why) => {
                    tracing::warn!("exit game: {why}");
                    None
                }
            }
        });
        // (A question that cannot be seen is not answered blind.)
        if picture[0] != 0 && now.is_some() && self.pane.is_none() {
            answer(Go::Back, Instant::now(), |_| {});
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`QUESTION`] is one for all.
    static ALONE: Mutex<()> = Mutex::new(());

    fn asked() -> Instant {
        let now = Instant::now();
        *lock(&QUESTION) = Some(Question::new(now));
        OPEN.store(true, Relaxed);
        now + LATE
    }

    #[test]
    fn cancel_is_chosen_first_and_only_exit_confirmed_ends_the_game() {
        let _alone = lock(&ALONE);
        let later = asked();
        answer(Go::Confirm, later, |_| panic!("ended on the first button"));
        assert!(!is_open() && lock(&QUESTION).is_none());

        let later = asked();
        answer(Go::Right, later, |_| panic!());
        assert!(is_open());
        let mut said = Vec::new();
        answer(Go::Confirm, later, |why| said.push(why.to_owned()));
        assert_eq!(said, ["the player chose Exit Game in the pause menu"]);
        assert!(is_open(), "the game gets nothing on its way out");
        answer(Go::Confirm, later, |_| panic!("ended twice"));
        OPEN.store(false, Relaxed);
    }

    #[test]
    fn back_stays_in_the_game_from_either_button() {
        let _alone = lock(&ALONE);
        for choose in [Go::Left, Go::Right, Go::Other] {
            let later = asked();
            answer(choose, later, |_| panic!());
            answer(Go::Back, later, |_| panic!("back ended the game"));
            assert!(!is_open());
            answer(Go::Confirm, later, |_| panic!("answered after it closed"));
        }
    }

    #[test]
    fn the_press_that_opened_it_confirms_nothing() {
        let now = Instant::now();
        let mut question = Question::new(now);
        question.go(Go::Right, now);
        assert_eq!(question.go(Go::Confirm, now), Outcome::Stays);
        assert_eq!(question.go(Go::Confirm, now + LATE), Outcome::Ends);
    }

    #[test]
    fn keys_and_pads_answer() {
        assert_eq!([0x1b, 0x08, 0x0d, 0x25, 0x27, 0x41].map(of_key), [Some(Go::Back), Some(Go::Back), Some(Go::Confirm), Some(Go::Left), Some(Go::Right), None]);
        assert_eq!(of_pad(f1::CONFIRM | f1::BACK), Some(Go::Back));
        assert_eq!([0, f1::LEFT, f1::RIGHT, f1::CONFIRM].map(of_pad), [None, Some(Go::Left), Some(Go::Right), Some(Go::Confirm)]);
    }

    #[test]
    fn a_click_finds_its_button_and_nothing_else() {
        let (picture, size) = ([1920, 1080], [810, 270]);
        let place = |x: f32, y: f32| {
            let at = middle(picture, size);
            [(at[0] as f32 + x / WIDE * 810.0) / 1920.0, (at[1] as f32 + y / HIGH * 270.0) / 1080.0]
        };
        let mid = BUTTONS_AT + BUTTON[1] / 2.0;
        assert_eq!(button_at(place(LEFTS[0] + 1.0, mid), picture, size), Some(false));
        assert_eq!(button_at(place(LEFTS[1] + 1.0, mid), picture, size), Some(true));
        for miss in [place(WIDE / 2.0, mid), place(LEFTS[1] + 1.0, 1.0), [0.0, 0.0], [1.0, 1.0]] {
            assert_eq!(button_at(miss, picture, size), None);
        }
    }

    #[test]
    fn the_panel_says_what_it_is_given_and_marks_the_chosen_button() {
        let words = || ["Exit the game?", "Unsaved progress will be lost.", "Cancel", "Exit Game"].map(String::from);
        let p = page(false, words());
        assert_eq!(p.text(), words());
        let lit = |p: &Page| p.marks.iter().find_map(|m| match *m {
            Mark::Box { at, size, colour } if colour == ACCENT && size == BUTTON => Some(at[0]),
            _ => None,
        });
        assert_eq!((lit(&p), lit(&page(true, words()))), (Some(LEFTS[0]), Some(LEFTS[1])));
    }
}
