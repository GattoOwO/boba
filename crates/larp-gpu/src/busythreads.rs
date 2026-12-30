//! The log's line of which threads work and which wait: the busiest threads
//! of the process with their share of one processor, the process's and the
//! PC's load, page faults and bytes read.
//!
//! The other lines name the waits of ours a slow frame had. One player's
//! frames of 95 ms had 23 ms of those and nothing on the rest, spent in the
//! title's own threads: this line says whether one of them works all the
//! time (its share is near 100%) or all of them wait. What a waiting thread
//! waits for, `LARP_HITCH_STACKS` (`crate::stall`) prints.
//!
//! Taken by the thread that writes the meter's lines, every few seconds: a
//! query or two for each thread, no thread stopped.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Instant;

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};

/// What a thread of the title does, by the calls of ours it makes: the title
/// gives its threads no names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub(crate) enum Role {
    FrameEvents = 1,
    Records = 2,
    Submits = 4,
    Presents = 8,
}

const ROLES: [(Role, &str); 4] = [
    (Role::FrameEvents, "waits for frame events"),
    (Role::Records, "records lists"),
    (Role::Submits, "submits"),
    (Role::Presents, "presents"),
];

/// Threads with a role at most; later ones go without.
const SLOTS: usize = 64;
/// Each thread's id (0: free) and its roles.
static SLOT: [[AtomicU32; 2]; SLOTS] = [const { [const { AtomicU32::new(0) }; 2] }; SLOTS];

/// This thread, one of the title's, makes a call of `role`. After the first
/// time a look at a value of the thread's own.
#[inline]
pub(crate) fn here(role: Role) {
    thread_local! {
        static MINE: Cell<u32> = const { Cell::new(0) };
    }
    let had = MINE.get();
    if had & role as u32 == 0 {
        MINE.set(had | role as u32);
        note(crate::stall::thread_id(), had | role as u32);
    }
}

#[cold]
fn note(thread: u32, roles: u32) {
    let slot = SLOT.iter().find(|s| s[0].load(Relaxed) == thread).or_else(|| {
        SLOT.iter().find(|s| s[0].compare_exchange(0, thread, Relaxed, Relaxed).is_ok())
    });
    if let Some(slot) = slot {
        slot[1].store(roles, Relaxed);
    }
}

fn roles_of(thread: u32) -> String {
    let roles = SLOT.iter().find(|s| s[0].load(Relaxed) == thread).map_or(0, |s| s[1].load(Relaxed));
    let names: Vec<&str> = ROLES.iter().filter(|(role, _)| roles & *role as u32 != 0).map(|(_, name)| *name).collect();
    names.join(", ")
}

/// One thread at a reading: the processor cycles it has run, and its time in
/// Windows and in all (100 ns units, counted in steps of the clock's tick).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Ran {
    thread: u32,
    cycles: u64,
    system: u64,
    all: u64,
}

/// One reading of the process.
struct Reading {
    at: Instant,
    /// The processor's clock the threads' cycles are counted by.
    clock: u64,
    threads: Vec<Ran>,
    process: u64,
    idle: u64,
    total: u64,
    faults: u32,
    read: u64,
}

/// A thread's share of one processor between two readings, and the part of
/// its time spent in Windows, both in percent.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Share {
    thread: u32,
    busy: f64,
    system: f64,
}

/// Each thread's share over `clock` cycles, the busiest first. A thread not
/// in `before`, or with more there than now (its number given again), began
/// in between: all it ran counts.
fn shares(before: &[Ran], now: &[Ran], clock: u64) -> Vec<Share> {
    let before: std::collections::HashMap<u32, Ran> = before.iter().map(|r| (r.thread, *r)).collect();
    let mut shares: Vec<Share> = now
        .iter()
        .map(|r| {
            let was = before.get(&r.thread).filter(|b| b.cycles <= r.cycles).copied().unwrap_or_default();
            let part = |part: u64, whole: u64| if whole == 0 { 0.0 } else { part as f64 * 100.0 / whole as f64 };
            Share {
                thread: r.thread,
                busy: part(r.cycles - was.cycles, clock),
                system: part(r.system.saturating_sub(was.system), r.all.saturating_sub(was.all)).min(100.0),
            }
        })
        .collect();
    shares.sort_by(|a, b| b.busy.total_cmp(&a.busy));
    shares
}

/// Threads the line names.
const NAMED: usize = 8;

/// The busiest threads as the line names them, and how many more are busy
/// for a tenth of a processor or longer.
fn busiest(shares: &[Share], name: impl Fn(u32) -> String) -> String {
    let named: Vec<String> = shares
        .iter()
        .take(NAMED)
        .filter(|s| s.busy >= 1.0)
        .map(|s| format!("{} {} {:.0}% ({:.0}% of it in Windows)", s.thread, name(s.thread), s.busy, s.system))
        .collect();
    let more = shares.iter().skip(NAMED).filter(|s| s.busy >= 10.0).count();
    format!("{}; {more} more over 10%", if named.is_empty() { "none over 1%".to_owned() } else { named.join(", ") })
}

/// Writes the line for the `frames` presented since the last one.
pub(crate) fn line(frames: f64) {
    static LAST: Mutex<Option<Reading>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(now) = read() else { return };
    for slot in &SLOT {
        let thread = slot[0].load(Relaxed);
        if thread != 0 && !now.threads.iter().any(|r| r.thread == thread) {
            // Ended: its number may be given to another.
            slot[1].store(0, Relaxed);
            slot[0].store(0, Relaxed);
        }
    }
    if let Some(before) = last.as_ref() {
        let seconds = now.at.duration_since(before.at).as_secs_f64();
        let total = now.total.saturating_sub(before.total);
        if seconds >= 0.5 && total != 0 && frames >= 1.0 {
            let load = |part: u64| (part as f64 * 100.0 / total as f64).clamp(0.0, 100.0);
            tracing::info!(
                "threads over {frames:.0} frames ({:.1} ms each), by their share of one processor (near 100%: works \
                 all the time; far below: waits, or gets no processor when the PC is full): {}; load of all processors: this process {:.0}%, the PC {:.0}%; per \
                 frame {:.0} page faults, {:.2} MB read",
                seconds * 1e3 / frames,
                busiest(&shares(&before.threads, &now.threads, now.clock.saturating_sub(before.clock)), name),
                load(now.process.saturating_sub(before.process)),
                load(total.saturating_sub(now.idle.saturating_sub(before.idle))),
                f64::from(now.faults.wrapping_sub(before.faults)) / frames,
                now.read.saturating_sub(before.read) as f64 / 1e6 / frames,
            );
        }
    }
    *last = Some(now);
}

/// How the line names a thread: by its name, what it does for the title, or
/// the module it began in (a mod's thread has neither of the first two).
fn name(thread: u32) -> String {
    let name = crate::stall::name_of(thread);
    let roles = roles_of(thread);
    match (name.is_empty(), roles.is_empty()) {
        (false, true) => format!("\"{name}\""),
        (false, false) => format!("\"{name}\" (title: {roles})"),
        (true, false) => format!("(title: {roles})"),
        (true, true) => format!("(no name, began in {})", began_in(thread).unwrap_or_else(|| "?".to_owned())),
    }
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtGetNextThread(
        process: HANDLE,
        thread: HANDLE,
        access: u32,
        attributes: u32,
        flags: u32,
        next: *mut HANDLE,
    ) -> i32;
    fn NtQueryInformationThread(
        thread: HANDLE,
        class: u32,
        info: *mut std::ffi::c_void,
        len: u32,
        ret_len: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
}

/// The file name of the module the thread's first function is in.
fn began_in(thread: u32) -> Option<String> {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, THREAD_QUERY_INFORMATION};
    /// `ThreadQuerySetWin32StartAddress`, which the limited right is refused.
    const START_ADDRESS: u32 = 9;
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let (mut start, mut module, mut path) = (0usize, std::ptr::null_mut(), [0u16; 512]);
    // SAFETY: a handle opened and closed here; the queries fill what they are
    // given, of the sizes said.
    let len = unsafe {
        let handle = OpenThread(THREAD_QUERY_INFORMATION, 0, thread);
        if handle.is_null() {
            return None;
        }
        let size = size_of::<usize>() as u32;
        let asked = NtQueryInformationThread(handle, START_ADDRESS, (&raw mut start).cast(), size, std::ptr::null_mut());
        CloseHandle(handle);
        if asked < 0 || GetModuleHandleExW(flags, start as *const u16, &mut module) == 0 {
            return None;
        }
        GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) as usize
    };
    // The file alone: its folder can hold the player's name.
    let path = String::from_utf16_lossy(&path[..len.min(path.len())]);
    path.rsplit(['\\', '/']).next().filter(|file| !file.is_empty()).map(str::to_owned)
}

fn ticks(f: FILETIME) -> u64 {
    (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)
}

/// Every thread of the process. The system hands out a handle at a time:
/// no snapshot of the whole PC's threads.
fn threads() -> Vec<Ran> {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetThreadId, GetThreadTimes, THREAD_QUERY_LIMITED_INFORMATION,
    };
    let mut threads = Vec::with_capacity(256);
    let mut thread: HANDLE = std::ptr::null_mut();
    loop {
        let mut next: HANDLE = std::ptr::null_mut();
        // SAFETY: walks this process's threads; each handle is closed once
        // the next one is had, and the queries fill what they are given.
        unsafe {
            let status = NtGetNextThread(GetCurrentProcess(), thread, THREAD_QUERY_LIMITED_INFORMATION, 0, 0, &mut next);
            if !thread.is_null() {
                CloseHandle(thread);
            }
            if status < 0 || next.is_null() {
                return threads;
            }
            thread = next;
            let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
            let mut cycles = 0;
            if QueryThreadCycleTime(thread, &mut cycles) != 0
                && GetThreadTimes(thread, &mut created, &mut exited, &mut kernel, &mut user) != 0
            {
                let system = ticks(kernel);
                threads.push(Ran { thread: GetThreadId(thread), cycles, system, all: system + ticks(user) });
            }
        }
    }
}

fn read() -> Option<Reading> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessIoCounters, GetProcessTimes, GetSystemTimes, IO_COUNTERS,
    };
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    let (mut idle, mut all_kernel, mut all_user) = (zero, zero, zero);
    // SAFETY: zeroed is valid for both; plain queries of this process and the
    // PC that fill what they are given, of the sizes said.
    let (io, memory) = unsafe {
        let mut io: IO_COUNTERS = std::mem::zeroed();
        let mut memory: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let process = GetCurrentProcess();
        if GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) == 0
            || GetSystemTimes(&mut idle, &mut all_kernel, &mut all_user) == 0
        {
            return None;
        }
        GetProcessIoCounters(process, &mut io);
        K32GetProcessMemoryInfo(process, &mut memory, size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
        (io, memory)
    };
    // SAFETY: every x86-64 processor has the instruction.
    let clock = unsafe { std::arch::x86_64::_rdtsc() };
    Some(Reading {
        at: Instant::now(),
        clock,
        threads: threads(),
        process: ticks(kernel) + ticks(user),
        idle: ticks(idle),
        // The PC's kernel time includes its idle time.
        total: ticks(all_kernel) + ticks(all_user),
        faults: memory.PageFaultCount,
        read: io.ReadTransferCount,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(thread: u32, cycles: u64, system: u64, all: u64) -> Ran {
        Ran { thread, cycles, system, all }
    }

    #[test]
    fn a_thread_that_works_all_the_time_has_a_whole_processor() {
        let before = [ran(1, 100, 0, 10), ran(2, 500, 5, 5), ran(3, 900, 0, 0)];
        // 3 ended, and its number went to a thread that ran 250 since.
        let now = [ran(1, 300, 0, 10), ran(2, 1500, 25, 85), ran(3, 250, 0, 0), ran(4, 100, 1, 1)];
        assert_eq!(
            shares(&before, &now, 1000),
            [
                Share { thread: 2, busy: 100.0, system: 25.0 },
                Share { thread: 3, busy: 25.0, system: 0.0 },
                Share { thread: 1, busy: 20.0, system: 0.0 },
                Share { thread: 4, busy: 10.0, system: 100.0 },
            ]
        );
        assert!(shares(&before, &now, 0).iter().all(|s| s.busy == 0.0));
    }

    #[test]
    fn the_line_names_the_busiest_and_counts_the_rest() {
        let share = |thread, busy| Share { thread, busy, system: 10.0 };
        assert_eq!(
            busiest(&[share(7, 98.4), share(8, 0.4)], |t| format!("t{t}")),
            "7 t7 98% (10% of it in Windows); 0 more over 10%"
        );
        assert_eq!(busiest(&[share(8, 0.4)], |t| format!("t{t}")), "none over 1%; 0 more over 10%");
        let many: Vec<Share> = (0..12).map(|t| share(t, if t < 10 { 50.0 } else { 5.0 })).collect();
        let text = busiest(&many, |t| format!("t{t}"));
        assert_eq!(text.matches("50%").count(), NAMED);
        assert!(text.ends_with("; 2 more over 10%"), "{text}");
    }

    /// The real queries: a thread that spins has near all of a processor,
    /// one that sleeps near nothing, and roles and names come through.
    #[test]
    fn a_spinning_thread_is_told_from_a_sleeping_one() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let stop = Arc::new(AtomicBool::new(false));
        let (tell, told) = std::sync::mpsc::channel();
        let run = |name: &str, spins: bool| {
            let (stop, tell) = (stop.clone(), tell.clone());
            std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || {
                    if spins {
                        here(Role::Records);
                        here(Role::Submits);
                    }
                    tell.send((spins, crate::stall::thread_id())).unwrap();
                    while !stop.load(Relaxed) {
                        if spins {
                            std::hint::spin_loop();
                        } else {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                    }
                })
                .unwrap()
        };
        let threads = [run("busy-test-spins", true), run("busy-test-sleeps", false)];
        let ids: std::collections::HashMap<bool, u32> = [told.recv().unwrap(), told.recv().unwrap()].into();
        let before = read().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        let began = Instant::now();
        let now = read().unwrap();
        println!("one reading of {} threads: {:?}", now.threads.len(), began.elapsed());
        let shares = shares(&before.threads, &now.threads, now.clock - before.clock);
        let busy = |spins: bool| shares.iter().find(|s| s.thread == ids[&spins]).unwrap().busy;
        let (spins, sleeps) = (busy(true), busy(false));
        println!("{}", busiest(&shares, name));
        // The same by the clock's ticks: the cycles are counted by the clock
        // they are divided by.
        let all = |r: &Reading| r.threads.iter().find(|t| t.thread == ids[&true]).unwrap().all;
        let by_ticks = (all(&now) - all(&before)) as f64 / 1e5 / (now.at - before.at).as_secs_f64();
        println!("spins: {spins:.1}% by cycles, {by_ticks:.1}% by ticks");
        let (named, began) = (name(ids[&true]), began_in(ids[&true]));
        stop.store(true, Relaxed);
        for thread in threads {
            thread.join().unwrap();
        }
        // Room for a PC that is busy with other tests.
        assert!((20.0..=110.0).contains(&spins), "spins: {spins}");
        assert!(sleeps < 15.0 && sleeps < spins / 2.0, "sleeps: {sleeps}");
        assert_eq!(named, "\"busy-test-spins\" (title: records lists, submits)");
        assert!(began.as_deref().is_some_and(|file| file.contains("larp_gpu")), "{began:?}");
        assert!((spins - by_ticks).abs() < 15.0, "{spins} by cycles, {by_ticks} by ticks");
    }
}
