//! A time-critical thread on a high-resolution waitable timer. WUDFHost stays on the 15.6 ms
//! system tick, and a WDF timer or a plain wait quantises to it (~64 wakes/s whatever the
//! period); a high-resolution waitable timer does not. Raising the process timer resolution does
//! not move a WDF timer either.

use core::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x2;
const TIMER_ALL_ACCESS: u32 = 0x001F_0003;
const INFINITE: u32 = u32::MAX;
const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateWaitableTimerExW(
        attributes: *const c_void,
        name: *const u16,
        flags: u32,
        access: u32,
    ) -> *mut c_void;
    fn SetWaitableTimer(
        timer: *mut c_void,
        due: *const i64,
        period: i32,
        routine: *const c_void,
        context: *const c_void,
        resume: i32,
    ) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, ms: u32) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetCurrentThread() -> *mut c_void;
    fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
}

/// A closure run every period on its own thread. Dropping it stops and joins the thread, so the
/// owner drops it before anything the closure touches goes away.
pub struct Ticker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Ticker {
    /// Runs `tick` every `period` on a time-critical thread named `name`. Deadlines are absolute,
    /// so a late wake never pushes the next one back, and a game saturating the CPU does not
    /// stretch the period. `None` when the thread did not start.
    pub fn spawn(
        name: &str,
        period: Duration,
        tick: impl FnMut() + Send + 'static,
    ) -> Option<Ticker> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || run(&flag, period, tick))
            .ok()?;
        Some(Ticker {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The ticker thread: `tick`, then a wait to the next deadline, until `stop`. Without a
/// high-resolution timer (Windows before 1803) it sleeps at the system tick.
fn run(stop: &AtomicBool, period: Duration, mut tick: impl FnMut()) {
    // SAFETY: the calling thread's own pseudo-handle and a plain priority constant.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    // SAFETY: an unnamed timer with default security; null on failure, checked below.
    let timer = unsafe {
        CreateWaitableTimerExW(
            core::ptr::null(),
            core::ptr::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS,
        )
    };
    let period_ns = period.as_nanos().max(1) as u64;
    let start = Instant::now();
    let mut n: u64 = 0;
    while !stop.load(Ordering::Relaxed) {
        tick();
        let now_ns = start.elapsed().as_nanos() as u64;
        n = (n + 1).max(now_ns / period_ns + 1);
        let wait_ns = n * period_ns - now_ns;
        let due = -((wait_ns / 100).max(1) as i64);
        // SAFETY: our own timer handle; `due` outlives the call; no completion routine.
        let armed = !timer.is_null()
            && unsafe { SetWaitableTimer(timer, &due, 0, core::ptr::null(), core::ptr::null(), 0) }
                != 0;
        if armed {
            // SAFETY: the timer handle is live until the CloseHandle below.
            unsafe { WaitForSingleObject(timer, INFINITE) };
        } else {
            std::thread::sleep(Duration::from_nanos(wait_ns));
        }
    }
    if !timer.is_null() {
        // SAFETY: created above, closed once.
        unsafe { CloseHandle(timer) };
    }
}
