//! OWNS: living with the kernel's limit on realtime threads (RLIMIT_RTTIME). A realtime thread that runs
//! that long without a sleep gets a warning (SIGXCPU) at the soft limit, and at the hard one the kernel
//! kills the whole app. On a player's PC the app gets a hard limit of 200 ms on its way to realtime
//! priority (WebKit sets it, since RealtimeKit asks for it), with the soft one set equal, so the warning never
//! comes: the app was killed in the middle of a full jam's autosave, by WebKit's thread and not the audio's.
//!
//! [`keep`] holds the soft limit below the hard one, and the warning lets the thread that ran too long sleep
//! once, which starts its count again. The thread keeps its priority. The audio thread is covered too: 100 ms
//! without a sleep is dozens of missed blocks already, and the rest costs it a tenth of a millisecond. The
//! kernel hands the warning to the thread that ran too long unless that thread blocks it; in the release
//! AppImage WebKit's two and PipeWire's data loop all take it (2026-12-24).

use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};

use libc::{c_int, rlim_t, rlimit, sigaction, RLIMIT_RTTIME, RLIM_INFINITY, SIGXCPU};

/// Where the warning comes, in µs of a realtime thread's unbroken run.
const WARN_AT: rlim_t = 100_000;
const REST: libc::timespec = libc::timespec { tv_sec: 0, tv_nsec: 100_000 };

/// Warnings since the last [`keep`] that told of them, and the thread that had the latest.
static RESTS: AtomicU32 = AtomicU32::new(0);
static RESTED: AtomicI32 = AtomicI32::new(0);
/// Lines in the log so far, `TELL` at most: a thread that never sleeps would write ten a second.
static TOLD: AtomicU32 = AtomicU32::new(0);
const TELL: u32 = 20;

/// The limit as it stands and as it should: None while there is no hard limit, so nothing to be killed by.
fn limits() -> Option<(rlimit, rlimit)> {
    let mut now = rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `now` outlives the call, which only writes it.
    let read = unsafe { libc::getrlimit(RLIMIT_RTTIME, &mut now) } == 0;
    (read && now.rlim_max != RLIM_INFINITY).then(|| (now, rlimit { rlim_cur: WARN_AT.min(now.rlim_max / 2), ..now }))
}

/// The warning, on the thread that ran too long: system calls and atomics only, all safe in a signal handler.
extern "C" fn rest(_signal: c_int) {
    // SAFETY: errno is the thread's own and put back; `REST` is a constant, and `limits` hands a whole struct.
    unsafe {
        let errno = libc::__errno_location();
        let held = *errno;
        libc::nanosleep(&REST, std::ptr::null_mut());
        // The kernel moves the soft limit a second up with each warning, past the hard one.
        if let Some((_, wanted)) = limits() {
            libc::setrlimit(RLIMIT_RTTIME, &wanted);
        }
        RESTED.store(libc::gettid(), Relaxed);
        *errno = held;
    }
    RESTS.fetch_add(1, Relaxed);
}

/// Keep the warning ahead of the kill, and log the threads that had one. Every tick of the feed's thread, off
/// the audio path: the limit arrives after the start, with WebKit's first realtime thread, and WebKit puts in a
/// handler of its own.
pub(crate) fn keep() {
    let Some((now, wanted)) = limits() else { return };
    // SAFETY: both structs outlive their calls, and `rest` stays for the life of the process. The handler goes
    // in before the limit: without one the warning itself ends the app.
    unsafe {
        let mut held: sigaction = std::mem::zeroed();
        libc::sigaction(SIGXCPU, std::ptr::null(), &mut held);
        let ours = rest as extern "C" fn(c_int) as libc::sighandler_t;
        if held.sa_sigaction != ours {
            let mut set: sigaction = std::mem::zeroed();
            set.sa_sigaction = ours;
            set.sa_flags = libc::SA_RESTART | libc::SA_ONSTACK;
            if libc::sigaction(SIGXCPU, &set, std::ptr::null_mut()) != 0 {
                return;
            }
        }
        if now.rlim_cur != wanted.rlim_cur {
            libc::setrlimit(RLIMIT_RTTIME, &wanted);
        }
    }
    let rests = RESTS.swap(0, Relaxed);
    if rests > 0 && TOLD.fetch_add(1, Relaxed) < TELL {
        let name = std::fs::read_to_string(format!("/proc/self/task/{}/comm", RESTED.load(Relaxed))).unwrap_or_default();
        log::warn!("realtime: {} ran too long without a sleep and was rested ({rests} since the last tick)", name.trim());
    }
}
