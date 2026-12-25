//! The title's `Sleep`, passed to the host with the call's place in the
//! title noted for the frame's waits (`larp_gpu::framewaits`): its
//! polls sleep where its render thread ends a frame and where one of its
//! pools has run out, and only the place tells those apart.
//!
//! One `Sleep(0)` is not passed on once the host asks for that
//! ([`skip_task_yield_at`]): a yield the title makes in the middle of a
//! recording task, at a place whose code the host has verified. The call
//! returns at once, as `Sleep(0)` does when no other thread is ready, and
//! nothing else the title does there changes.
//!
//! `LARP_HIRES_SLEEP=1` (opt-in, off by default; adapted from VIctory Bogdy
//! V2.7.0 `crates/bogdy-hle/src/modules/waits.rs`, commit `2318db039f`,
//! ByBogdy, GPL-3.0): replaces short title polling sleeps (`Sleep(1..=2)`)
//! with a per-thread `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` waitable timer
//! while keeping plain `Sleep` on threads that feed audio and at any title
//! call site where an audio thread has been observed sleeping.
#![allow(non_snake_case)]

use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::WaitForSingleObject as host_wait_for_single_object;

use super::apu::workers;
use crate::{HleModule, hle_export, runtime};

/// The place of the `Sleep(0)` a recording task skips (the return address's
/// offset in the title's image); 0: none.
static TASK_YIELD_PLACE: AtomicUsize = AtomicUsize::new(0);
static TASK_YIELDS_SKIPPED: AtomicU64 = AtomicU64::new(0);

/// `LARP_HIRES_SLEEP=1` (opt-in, off by default).
static HIRES: AtomicBool = AtomicBool::new(false);
const HIRES_VAR: &str = "LARP_HIRES_SLEEP";
/// Longest title `Sleep` (ms) routed through the high-resolution timer.
const HIRES_MOST_MS: u32 = 2;
/// How often the hires-sleep summary line logs while active.
const HIRES_REPORT_EVERY: Duration = Duration::from_secs(30);
/// Counters since the last report: timer calls, ms asked, us slept, plain
/// audio-thread calls, plain audio-place calls, timer creation/wait failures.
static HIRES_COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
const HIRES_CALLS: usize = 0;
const HIRES_ASKED_MS: usize = 1;
const HIRES_SLEPT_US: usize = 2;
const HIRES_AUDIO_THREAD: usize = 3;
const HIRES_AUDIO_PLACE: usize = 4;
const HIRES_FAILED: usize = 5;

const AUDIO_PLACE_SLOTS: usize = 128;

/// Lock-free set of title return-address offsets where an audio-feeding thread
/// has been observed sleeping; those places always stay on plain `Sleep`.
struct AudioPlaces {
    slots: [AtomicUsize; AUDIO_PLACE_SLOTS],
}

impl AudioPlaces {
    const fn new() -> Self {
        Self { slots: [const { AtomicUsize::new(0) }; AUDIO_PLACE_SLOTS] }
    }

    fn learn(&self, place: usize) {
        if place == 0 {
            return;
        }
        let start = place.wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as usize) & (AUDIO_PLACE_SLOTS - 1);
        for step in 0..AUDIO_PLACE_SLOTS {
            let slot = &self.slots[(start + step) & (AUDIO_PLACE_SLOTS - 1)];
            let cur = slot.load(Relaxed);
            if cur == place {
                return;
            }
            if cur == 0 {
                match slot.compare_exchange(0, place, Relaxed, Relaxed) {
                    Ok(_) => return,
                    Err(other) if other == place => return,
                    Err(_) => {}
                }
            }
        }
    }

    fn holds(&self, place: usize) -> bool {
        if place == 0 {
            return false;
        }
        let start = place.wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as usize) & (AUDIO_PLACE_SLOTS - 1);
        for step in 0..AUDIO_PLACE_SLOTS {
            let cur = self.slots[(start + step) & (AUDIO_PLACE_SLOTS - 1)].load(Relaxed);
            if cur == place {
                return true;
            }
            if cur == 0 {
                return false;
            }
        }
        false
    }

    fn count(&self) -> usize {
        self.slots.iter().filter(|s| s.load(Relaxed) != 0).count()
    }
}

static AUDIO_PLACES: AudioPlaces = AudioPlaces::new();

const TIMER_NOT_MADE: usize = 0;
const TIMER_FAILED: usize = usize::MAX;

/// A thread's high-resolution waitable timer (its handle stored as an address).
struct HiresTimer(Cell<usize>);

impl HiresTimer {
    /// Waits `ms` milliseconds on the timer; false (nothing waited) if it
    /// cannot be created or armed.
    fn sleep(&self, ms: u32) -> bool {
        use windows_sys::Win32::System::Threading::{
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE,
            SetWaitableTimer, TIMER_ALL_ACCESS,
        };
        let mut handle = self.0.get();
        if handle == TIMER_NOT_MADE {
            // SAFETY: no attributes, no name; the handle belongs to this thread.
            let made = unsafe {
                CreateWaitableTimerExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                )
            };
            handle = if made.is_null() { TIMER_FAILED } else { made as usize };
            self.0.set(handle);
        }
        if handle == TIMER_FAILED {
            return false;
        }
        let timer = handle as HANDLE;
        // Relative time in 100 ns units.
        let due = -i64::from(ms) * 10_000;
        // SAFETY: our live timer; no completion routine.
        if unsafe { SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) } == 0 {
            return false;
        }
        // SAFETY: our live timer; not alertable, matching `Sleep`.
        unsafe {
            host_wait_for_single_object(timer, INFINITE)
                == windows_sys::Win32::Foundation::WAIT_OBJECT_0
        }
    }
}

impl Drop for HiresTimer {
    fn drop(&mut self) {
        let handle = self.0.get();
        if handle != TIMER_NOT_MADE && handle != TIMER_FAILED {
            // SAFETY: our timer, closed once when the thread exits.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(handle as HANDLE) };
        }
    }
}

thread_local! {
    /// This thread is inside a recording task ([`RecordingTask`]).
    static IN_RECORDING_TASK: Cell<bool> = const { Cell::new(false) };
    /// This thread fed the audio workers or the audio coprocessor ([`note_audio_thread`]).
    static AUDIO_THREAD: Cell<bool> = const { Cell::new(false) };
    /// This thread's high-resolution timer, lazily created on first use.
    static TIMER: HiresTimer = const { HiresTimer(Cell::new(TIMER_NOT_MADE)) };
}

fn hires_opt_in(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

fn hires_wanted(ms: u32) -> bool {
    (1..=HIRES_MOST_MS).contains(&ms)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SleepWay {
    Timer,
    AudioThread,
    AudioPlace,
}

fn sleep_way(audio_thread: bool, audio_place: bool) -> SleepWay {
    if audio_thread {
        SleepWay::AudioThread
    } else if audio_place {
        SleepWay::AudioPlace
    } else {
        SleepWay::Timer
    }
}

fn hires_sleep(place: usize, ms: u32) {
    let audio_thread = AUDIO_THREAD.get();
    let way = sleep_way(audio_thread, !audio_thread && AUDIO_PLACES.holds(place));
    let plain = || {
        // SAFETY: plain wait.
        unsafe { windows_sys::Win32::System::Threading::Sleep(ms) }
    };
    match way {
        SleepWay::AudioThread => {
            AUDIO_PLACES.learn(place);
            HIRES_COUNTS[HIRES_AUDIO_THREAD].fetch_add(1, Relaxed);
            plain();
        }
        SleepWay::AudioPlace => {
            HIRES_COUNTS[HIRES_AUDIO_PLACE].fetch_add(1, Relaxed);
            plain();
        }
        SleepWay::Timer => {
            let began = Instant::now();
            if TIMER.with(|t| t.sleep(ms)) {
                HIRES_COUNTS[HIRES_CALLS].fetch_add(1, Relaxed);
                HIRES_COUNTS[HIRES_ASKED_MS].fetch_add(u64::from(ms), Relaxed);
                HIRES_COUNTS[HIRES_SLEPT_US].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
            } else {
                HIRES_COUNTS[HIRES_FAILED].fetch_add(1, Relaxed);
                plain();
            }
        }
    }
}

/// Marks the calling thread as feeding audio workers or the audio coprocessor
/// so its title sleeps stay on plain `Sleep` and its sleep places are learned.
/// One relaxed atomic load when `LARP_HIRES_SLEEP` is off.
pub(crate) fn note_audio_thread() {
    if HIRES.load(Relaxed) {
        AUDIO_THREAD.set(true);
    }
}

fn hires_report_line(c: [u64; 6], places: usize, seconds: f64) -> Option<String> {
    let plain = c[HIRES_AUDIO_THREAD] + c[HIRES_AUDIO_PLACE] + c[HIRES_FAILED];
    if c[HIRES_CALLS] + plain == 0 {
        return None;
    }
    Some(format!(
        "high-resolution sleeps ({HIRES_VAR}): over the last {seconds:.0} s, {} title Sleep(1..{HIRES_MOST_MS}) calls \
         on the timer, {} ms asked, {:.1} ms slept ({:.3} ms avg); plain Sleep: {} audio-thread, {} audio-place ({places} places), {} timer-failed",
        c[HIRES_CALLS],
        c[HIRES_ASKED_MS],
        c[HIRES_SLEPT_US] as f64 / 1000.0,
        if c[HIRES_CALLS] == 0 {
            0.0
        } else {
            c[HIRES_SLEPT_US] as f64 / 1000.0 / c[HIRES_CALLS] as f64
        },
        c[HIRES_AUDIO_THREAD],
        c[HIRES_AUDIO_PLACE],
        c[HIRES_FAILED],
    ))
}

fn start_hires_sleep() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        if !hires_opt_in(std::env::var(HIRES_VAR).ok().as_deref()) {
            return;
        }
        HIRES.store(true, Relaxed);
        tracing::info!(
            "high-resolution sleeps: on ({HIRES_VAR}): title Sleep(1..{HIRES_MOST_MS}) uses a high-resolution \
             waitable timer except on audio-feeding threads and their learned places; reporting every {} s",
            HIRES_REPORT_EVERY.as_secs()
        );
        let started = std::thread::Builder::new().name("larp-hires-sleep".into()).spawn(|| {
            let mut last = Instant::now();
            loop {
                std::thread::sleep(HIRES_REPORT_EVERY);
                let now = Instant::now();
                let seconds = now.duration_since(last).as_secs_f64();
                last = now;
                let counts = std::array::from_fn(|i| HIRES_COUNTS[i].swap(0, Relaxed));
                if let Some(line) = hires_report_line(counts, AUDIO_PLACES.count(), seconds) {
                    tracing::info!("{line}");
                }
            }
        });
        if let Err(error) = started {
            tracing::warn!(%error, "high-resolution sleeps: reporter thread did not start (sleeps stay on)");
        }
    });
}

/// From now on a `Sleep(0)` that returns to `place` (an offset in the
/// title's image) returns at once on a thread inside a [`RecordingTask`].
/// The caller has verified the title's code at that place; 0 turns it off.
pub fn skip_task_yield_at(place: usize) {
    TASK_YIELD_PLACE.store(place, Relaxed);
}

/// The `Sleep(0)` calls skipped so far.
pub fn task_yields_skipped() -> u64 {
    TASK_YIELDS_SKIPPED.load(Relaxed)
}

/// The calling thread runs a recording task of the title until this is
/// dropped: the only time [`skip_task_yield_at`]'s place is honoured.
pub struct RecordingTask {
    was: bool,
    /// Entered and left on one thread.
    _thread: PhantomData<*const ()>,
}

impl RecordingTask {
    pub fn enter() -> Self {
        Self { was: IN_RECORDING_TASK.replace(true), _thread: PhantomData }
    }
}

impl Drop for RecordingTask {
    fn drop(&mut self) {
        IN_RECORDING_TASK.set(self.was);
    }
}

/// Whether `Sleep(ms)` from `place` is the yield to skip: a `Sleep(0)`
/// only, at the armed place only, inside a recording task only.
#[inline]
fn is_task_yield(ms: u32, place: usize, armed: usize, in_task: bool) -> bool {
    ms == 0 && armed != 0 && place == armed && in_task
}

/// True if this call is skipped, which it then counts.
#[inline]
fn skip_task_yield(ms: u32, place: usize) -> bool {
    if ms != 0 {
        return false;
    }
    let armed = TASK_YIELD_PLACE.load(Relaxed);
    if armed == 0 || !is_task_yield(ms, place, armed, IN_RECORDING_TASK.get()) {
        return false;
    }
    let n = TASK_YIELDS_SKIPPED.fetch_add(1, Relaxed) + 1;
    if n == 1 || (n >= 4096 && n.is_power_of_two()) {
        tracing::info!("waits: Sleep(0) at title+{place:#x} skipped inside a recording task (skipped={n})");
    }
    true
}

/// `Sleep(ms)`: the return address is the place, and it is on the stack
/// only here, before any frame of ours.
#[unsafe(naked)]
extern "system" fn Sleep(_ms: u32) {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym sleep_from::<false>)
}

// Choose the entry point when registering imports. Regular Sleep calls
// have no audio bookkeeping, TLS lookups or extra timing checks.
#[unsafe(naked)]
extern "system" fn timed_Sleep(_ms: u32) {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym sleep_from::<true>)
}

/// `Sleep(ms)` called from `caller`.
extern "system" fn sleep_from<const TIMED: bool>(ms: u32, caller: usize) {
    // An offset past the image's end is a caller above the title, and
    // reads as one.
    let place = runtime::main_image()
        .and_then(|base| caller.checked_sub(base))
        .unwrap_or(0);
    if skip_task_yield(ms, place) {
        return;
    }
    let sleep = || {
        if HIRES.load(Relaxed) && hires_wanted(ms) {
            hires_sleep(place, ms);
        } else {
            // SAFETY: plain wait.
            unsafe { windows_sys::Win32::System::Threading::Sleep(ms) };
        }
    };
    larp_gpu::framewaits::title_sleep(place, ms, || {
        if TIMED {
            workers::timed_sleep(place, ms, sleep);
        } else {
            sleep();
        }
    });
}

pub(crate) fn module() -> HleModule {
    start_hires_sleep();
    let mut export = hle_export!(Sleep);
    if workers::timing_enabled() {
        export.address = timed_Sleep as *const () as usize;
    }
    HleModule {
        name: "waits",
        dlls: &["kernel32.dll", "kernelbase.dll", "api-ms-win-core-synch-*"],
        exports: vec![export],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: usize = 0x0098_6B03;

    #[test]
    fn only_the_armed_zero_sleep_inside_a_recording_task_is_a_task_yield() {
        assert!(is_task_yield(0, AT, AT, true));
        // A sleep of any length is the title's to make.
        assert!(!is_task_yield(1, AT, AT, true));
        assert!(!is_task_yield(u32::MAX, AT, AT, true));
        // Another place, and a caller outside the title's image (place 0).
        assert!(!is_task_yield(0, AT + 1, AT, true));
        assert!(!is_task_yield(0, AT - 5, AT, true));
        assert!(!is_task_yield(0, 0, AT, true));
        // The same place outside a recording task.
        assert!(!is_task_yield(0, AT, AT, false));
        // Not armed.
        assert!(!is_task_yield(0, AT, 0, true));
        assert!(!is_task_yield(0, 0, 0, true));
    }

    // The only test that arms the process-wide place or skips a yield.
    #[test]
    fn skipped_yields_are_counted_and_the_scope_ends_with_the_task() {
        let before = task_yields_skipped();
        {
            let _task = RecordingTask::enter();
            assert!(!skip_task_yield(0, AT), "not armed");
        }
        skip_task_yield_at(AT);
        assert!(!skip_task_yield(0, AT), "outside a task");
        {
            let _task = RecordingTask::enter();
            assert!(skip_task_yield(0, AT));
            assert!(skip_task_yield(0, AT));
            assert!(!skip_task_yield(1, AT));
            assert!(!skip_task_yield(0, AT + 4));
            {
                let _inner = RecordingTask::enter();
                assert!(skip_task_yield(0, AT));
            }
            // Leaving an inner scope does not end the outer one.
            assert!(skip_task_yield(0, AT));
            // The scope is this thread's alone.
            assert!(!std::thread::spawn(|| skip_task_yield(0, AT)).join().unwrap());
        }
        assert!(!skip_task_yield(0, AT), "the task is over");
        assert_eq!(task_yields_skipped(), before + 4);

        skip_task_yield_at(0);
        let _task = RecordingTask::enter();
        assert!(!skip_task_yield(0, AT), "turned off");
        assert_eq!(task_yields_skipped(), before + 4);
    }

    #[test]
    fn hires_sleep_is_opt_in_and_bounded_to_short_polls() {
        for v in [Some("0"), Some("off"), Some("false"), Some("no"), Some(" OFF ")] {
            assert!(!hires_opt_in(v), "{v:?}");
        }
        for v in [None, Some(""), Some("1"), Some("on"), Some("ON"), Some(" true "), Some("Yes")] {
            assert!(hires_opt_in(v), "{v:?}");
        }
        assert!(!hires_wanted(0));
        assert!(hires_wanted(1));
        assert!(hires_wanted(2));
        assert!(!hires_wanted(3));
        assert!(!hires_wanted(4));
        assert!(!hires_wanted(u32::MAX));
    }

    #[test]
    fn audio_threads_and_learned_places_stay_on_plain_sleep() {
        assert_eq!(sleep_way(false, false), SleepWay::Timer);
        assert_eq!(sleep_way(true, false), SleepWay::AudioThread);
        assert_eq!(sleep_way(true, true), SleepWay::AudioThread);
        assert_eq!(sleep_way(false, true), SleepWay::AudioPlace);

        let places = AudioPlaces::new();
        assert!(!places.holds(0));
        places.learn(0);
        assert_eq!(places.count(), 0);
        assert!(!places.holds(0x1234));
        places.learn(0x1234);
        places.learn(0x1234);
        places.learn(0x5678);
        assert!(places.holds(0x1234));
        assert!(places.holds(0x5678));
        assert!(!places.holds(0x9abc));
        assert_eq!(places.count(), 2);
    }

    #[test]
    fn hires_timer_waits_for_one_millisecond() {
        let timer = HiresTimer(Cell::new(TIMER_NOT_MADE));
        let began = Instant::now();
        assert!(timer.sleep(1), "CREATE_WAITABLE_TIMER_HIGH_RESOLUTION should succeed on Windows 10/11");
        let elapsed = began.elapsed();
        assert!(elapsed >= Duration::from_micros(700), "slept too little: {elapsed:?}");
        assert!(elapsed < Duration::from_millis(50), "slept far too long: {elapsed:?}");
    }
}
