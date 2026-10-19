//! Console control events for the development console host: Ctrl+C, Ctrl+Break, closing the console
//! window, logoff and shutdown become a stop request instead of an immediate exit, so the host can flush
//! the writer before it returns.
//!
//! Windows calls the handler on a thread of its own. Ctrl+C and Ctrl+Break return at once; a second one
//! while a stop is already requested is passed on to the default handler, which ends the process (an
//! escape from a stuck shutdown). For close, logoff and shutdown events the process ends as soon as the
//! handler returns, so the handler waits until the host reports a clean stop ([`mark_stopped`]) or the
//! grace period ends (Windows allows about 5 s for these events).

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    SetConsoleCtrlHandler,
};
use windows_sys::core::BOOL;

/// The stop request and the clean-stop report; one process-wide instance serves the handler.
struct State {
    stop_requested: AtomicBool,
    stopped: AtomicBool,
}

impl State {
    const fn new() -> State {
        State {
            stop_requested: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        }
    }
}

static STATE: State = State::new();

/// How long a close, logoff or shutdown event waits for [`mark_stopped`].
pub const CLOSE_GRACE: Duration = Duration::from_millis(4500);

/// Routes the console control events of this process to the stop request. Idempotent in effect: a second
/// call registers the same handler again, which Windows allows.
pub fn install_stop_handler() -> io::Result<()> {
    // SAFETY: `handler` is a `extern "system"` function with the signature Windows expects; it stays valid
    // for the life of the process (a static function) and only touches atomics.
    let ok = unsafe { SetConsoleCtrlHandler(Some(handler), 1) };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// True once a control event (or [`request_stop`]) asked the process to stop.
pub fn stop_requested() -> bool {
    STATE.stop_requested.load(Ordering::SeqCst)
}

/// Requests a stop as a control event would.
pub fn request_stop() {
    STATE.stop_requested.store(true, Ordering::SeqCst);
}

/// Tells a waiting close, logoff or shutdown handler that the host has stopped cleanly.
pub fn mark_stopped() {
    STATE.stopped.store(true, Ordering::SeqCst);
}

extern "system" fn handler(ctrl_type: u32) -> BOOL {
    BOOL::from(on_event(&STATE, ctrl_type, CLOSE_GRACE))
}

/// Handles one control event; returns true when it is handled here, false to pass it on to the default
/// handler (which ends the process).
fn on_event(state: &State, ctrl_type: u32, grace: Duration) -> bool {
    match ctrl_type {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => !state.stop_requested.swap(true, Ordering::SeqCst),
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
            state.stop_requested.store(true, Ordering::SeqCst);
            let start = Instant::now();
            while !state.stopped.load(Ordering::SeqCst) && start.elapsed() < grace {
                std::thread::sleep(Duration::from_millis(20));
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn requested(state: &State) -> bool {
        state.stop_requested.load(Ordering::SeqCst)
    }

    #[test]
    fn ctrl_c_requests_a_stop_and_a_second_one_is_passed_on() {
        let state = State::new();
        assert!(!requested(&state));
        assert!(on_event(&state, CTRL_C_EVENT, CLOSE_GRACE));
        assert!(requested(&state));
        assert!(
            !on_event(&state, CTRL_BREAK_EVENT, CLOSE_GRACE),
            "the default handler ends a stuck stop"
        );
        assert!(
            !on_event(&State::new(), 99, CLOSE_GRACE),
            "unknown events are passed on"
        );
    }

    #[test]
    fn a_close_event_waits_for_the_clean_stop() {
        let state = Arc::new(State::new());
        let host = Arc::clone(&state);
        let marker = std::thread::spawn(move || {
            while !requested(&host) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(50));
            host.stopped.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        assert!(on_event(&state, CTRL_CLOSE_EVENT, Duration::from_secs(30)));
        let waited = start.elapsed();
        marker.join().expect("marker thread");
        assert!(
            waited >= Duration::from_millis(50) && waited < Duration::from_secs(10),
            "{waited:?}"
        );
    }

    #[test]
    fn a_close_event_returns_after_the_grace_period() {
        let state = State::new();
        let start = Instant::now();
        assert!(on_event(
            &state,
            CTRL_SHUTDOWN_EVENT,
            Duration::from_millis(100)
        ));
        assert!(start.elapsed() >= Duration::from_millis(100));
        assert!(requested(&state));
    }

    #[test]
    fn the_handler_installs() {
        install_stop_handler().expect("SetConsoleCtrlHandler");
    }
}
