//! Stopping cleanly. SIGINT, SIGTERM, Quit in the tray and a newer build taking over all end the
//! same way:
//!
//! 1. `request()` raises a flag (all a signal handler may safely do).
//! 2. The render loop (service.rs) sees it at the top of its next frame, so a frame that's being
//!    sent (eight pages plus the end packet) always finishes first. It stops the animation,
//!    sends one resting frame (the profile's own colours) if it had been streaming, closes the
//!    keyboard and calls `render_stopped()`.
//! 3. The helper waits for that (a couple of seconds at most), then for any lighting or key-map
//!    write in progress (the device lock), then exits.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static REQUESTED: AtomicBool = AtomicBool::new(false);
static RENDER_STOPPED: AtomicBool = AtomicBool::new(false);
static RENDER_RUNNING: AtomicBool = AtomicBool::new(false);

pub fn request() {
    REQUESTED.store(true, Ordering::SeqCst);
}

pub fn requested() -> bool {
    REQUESTED.load(Ordering::SeqCst)
}

/// The render loop is running (so the helper should wait for it when stopping).
pub fn render_started() {
    RENDER_RUNNING.store(true, Ordering::SeqCst);
}

/// The render loop has finished its last frame and let go of the keyboard.
pub fn render_stopped() {
    RENDER_STOPPED.store(true, Ordering::SeqCst);
}

/// Ask everything to stop and wait (up to `limit`) for the render loop to put the resting frame
/// on the keyboard, then for any section write in progress.
pub fn stop_and_wait(limit: Duration) {
    request();
    let start = Instant::now();
    if RENDER_RUNNING.load(Ordering::SeqCst) {
        while !RENDER_STOPPED.load(Ordering::SeqCst) && start.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !RENDER_STOPPED.load(Ordering::SeqCst) {
            eprintln!("helper: the lighting loop didn't stop in time; exiting anyway");
        }
    }
    crate::device::exclusive(|| ()); // waits for a lighting or key-map write to finish
}

#[cfg(unix)]
extern "C" fn on_signal(_sig: i32) {
    request();
}

/// Turn SIGINT, SIGTERM and SIGHUP into `request()`. Call once, early.
pub fn install() {
    #[cfg(unix)]
    {
        extern "C" {
            fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
        }
        // SIGHUP 1, SIGINT 2, SIGTERM 15 (the same on Linux, the BSDs and macOS)
        for sig in [1, 2, 15] {
            unsafe {
                signal(sig, on_signal);
            }
        }
    }
}

/// Call `f` once a stop has been requested (from its own thread, polling every 50 ms).
pub fn on_request(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        while !requested() {
            std::thread::sleep(Duration::from_millis(50));
        }
        f();
    });
}
