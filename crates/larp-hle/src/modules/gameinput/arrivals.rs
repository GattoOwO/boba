//! When to look for new pads. Each look walks the PC's devices, and an empty
//! XInput slot can take 67 ms to answer, so the threads that look wait until
//! Windows reports a device coming or going. Not every pad is reported (one
//! that wakes behind an Xbox 360 receiver, say), so they also look now and
//! then without a report.
//!
//! Ported from `larp-more-better` PR #739 (`@davemathews12`, GPL-3.0-or-later).

use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES,
    CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification, CR_SUCCESS, HCMNOTIFICATION,
};

/// A pad may not answer at once when its device is reported: this long after
/// a report the looks go on at the thread's quick pace.
const SETTLE: Duration = Duration::from_secs(10);

/// Reports so far, and the wake for the threads waiting for one.
struct Reports {
    count: Mutex<u64>,
    more: Condvar,
}

impl Reports {
    const fn new() -> Self {
        Self { count: Mutex::new(0), more: Condvar::new() }
    }

    fn add(&self) {
        *self.count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.more.notify_all();
    }

    /// Waits until there are more than `seen` or `most` has passed; how many
    /// there are.
    fn wait(&self, seen: u64, most: Duration) -> u64 {
        let count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        *self.more.wait_timeout_while(count, most, |n| *n == seen).unwrap_or_else(PoisonError::into_inner).0
    }
}

static REPORTS: Reports = Reports::new();

/// Tells the threads that a pad came or went.
pub(super) fn changed() {
    REPORTS.add();
}

unsafe extern "system" fn reported(
    _: HCMNOTIFICATION,
    _: *const core::ffi::c_void,
    _: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    changed();
    0
}

/// Whether Windows reports devices to us; asked for once, for the whole run.
static REPORTED: LazyLock<bool> = LazyLock::new(|| {
    let filter = CM_NOTIFY_FILTER {
        cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
        Flags: CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES,
        FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        ..Default::default()
    };
    let mut handle: HCMNOTIFICATION = Default::default();
    // SAFETY: a filled filter, a callback that lives as long as the program,
    // and room for the handle, which is kept for the whole run.
    let answer = unsafe { CM_Register_Notification(&filter, std::ptr::null(), Some(reported), &mut handle) };
    if answer != CR_SUCCESS {
        tracing::info!(answer, "pads: Windows does not report new devices to us; looking for pads on a timer");
    }
    answer == CR_SUCCESS
});

/// The pace of one thread that looks for pads.
pub(super) struct Looks {
    /// Between looks right after a report, or where Windows sends none.
    quick: Duration,
    /// Between looks otherwise.
    calm: Duration,
    seen: u64,
    quick_until: Instant,
}

impl Looks {
    pub(super) fn new(quick: Duration, calm: Duration) -> Self {
        Self { quick, calm, seen: 0, quick_until: Instant::now() + SETTLE }
    }

    /// Waits until the next look is due. `keep`: stay quick, the last look
    /// found something that may answer without a report.
    pub(super) fn wait(&mut self, keep: bool) {
        let quick = keep || !*REPORTED;
        self.wait_for(&REPORTS, quick);
    }

    fn wait_for(&mut self, reports: &Reports, quick: bool) {
        if quick || Instant::now() < self.quick_until {
            std::thread::sleep(self.quick);
            // Reports during the sleep count too, without cutting it short.
            self.note(reports.wait(self.seen, Duration::ZERO));
        } else {
            self.note(reports.wait(self.seen, self.calm));
        }
    }

    fn note(&mut self, count: u64) {
        if count != self.seen {
            self.seen = count;
            self.quick_until = Instant::now() + SETTLE;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUICK: Duration = Duration::from_millis(20);
    const CALM: Duration = Duration::from_millis(400);

    fn timed(looks: &mut Looks, reports: &Reports, quick: bool) -> Duration {
        let start = Instant::now();
        looks.wait_for(reports, quick);
        start.elapsed()
    }

    #[test]
    fn looks_are_quick_after_a_report_and_calm_otherwise() {
        let reports = Reports::new();
        let mut looks = Looks::new(QUICK, CALM);
        assert!(timed(&mut looks, &reports, false) < CALM, "quick at the start");

        looks.quick_until = Instant::now();
        assert!(timed(&mut looks, &reports, false) >= CALM, "calm without a report");
        assert!(timed(&mut looks, &reports, true) < CALM, "quick when asked to stay so");

        reports.add();
        assert!(timed(&mut looks, &reports, false) < CALM, "a report ends the calm wait");
        assert!(looks.quick_until > Instant::now(), "and the looks after it are quick");

        looks.quick_until = Instant::now();
        assert!(timed(&mut looks, &reports, false) >= CALM, "one report counts once");
    }

    #[test]
    fn a_report_wakes_a_waiting_thread() {
        let reports = Reports::new();
        std::thread::scope(|s| {
            let waiting = s.spawn(|| reports.wait(0, Duration::from_secs(30)));
            std::thread::sleep(Duration::from_millis(50));
            reports.add();
            assert_eq!(waiting.join().unwrap(), 1);
        });
    }

    /// Wine 9 refuses the registration; the looks then keep the quick pace.
    #[test]
    fn a_refused_registration_keeps_the_looks_quick() {
        let mut looks = Looks::new(QUICK, CALM);
        looks.quick_until = Instant::now();
        let start = Instant::now();
        if !*REPORTED {
            looks.wait(false);
            assert!(start.elapsed() < CALM);
        }
    }
}
