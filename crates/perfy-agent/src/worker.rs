//! The worker (`perfy-agent --worker`, started by the supervisor): the session window on the main thread, the
//! connection to the collector on a thread of its own, and each source on its own thread ([`crate::contain`]).
//! A panic of the connection thread ends the worker with [`exit::FAILED`], so that the supervisor restarts it
//! (AGENTS.md §15).
//!
//! The window receives the end of the session (`WM_ENDSESSION`), Restart Manager's close (`ENDSESSION_CLOSEAPP`)
//! and `WM_CLOSE`: the handler sets the stop flag and waits (at most [`STOP_WAIT`]) for the connection thread,
//! which closes the pipe; the process may end as soon as the handler returns. When the connection thread ends by
//! itself (an account that is no longer a reader, or the collector's maintenance notice) it requests the same
//! stop, which ends the window. The window waits for a message or that stop without a time-out ([`Stop`], item
//! 255).

use crate::args::Target;
use crate::exit;
use crate::link::{self, Ending, Sources};
use crate::stop::Stop;
use perfy_model::log::Logger;
use perfy_win::window::{SessionEvent, SessionWindow};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The worker window's class (`perfy_win::window::send_to_process` finds it by this name).
pub const WINDOW_CLASS: &str = "Perfy.Agent";
/// The longest wait of the end-of-session handler for the connection thread.
pub const STOP_WAIT: Duration = Duration::from_secs(3);

/// The exit code of an ending.
pub fn code(ending: Ending) -> u8 {
    match ending {
        Ending::Stopped | Ending::Told(_) => exit::OK,
        Ending::Denied => exit::REFUSED,
        Ending::Failed => exit::FAILED,
    }
}

type Shared = Arc<Mutex<Option<JoinHandle<Ending>>>>;

fn join_within(thread: &Shared, wait: Duration) -> Option<Ending> {
    let end = Instant::now() + wait;
    loop {
        let finished = thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_none_or(JoinHandle::is_finished);
        if finished || Instant::now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let handle = thread
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()?;
    if handle.is_finished() {
        handle.join().ok()
    } else {
        // Still in a write (at most 2 s): left to end with the process.
        None
    }
}

/// Runs the worker for `target` with the sources of `make_sources`, each on its own thread; returns the process
/// exit code.
/// `resumed` is set after a resume from sleep (the GPU source reopens ADLX).
pub fn run(
    target: &Target,
    make_sources: Sources,
    resumed: &Arc<AtomicBool>,
    log: &Arc<Logger>,
) -> u8 {
    let window = match SessionWindow::create(WINDOW_CLASS) {
        Ok(w) => w,
        Err(e) => {
            log.error(
                "worker",
                &format!("the session window cannot be created: {e}"),
            );
            return exit::FAILED;
        }
    };
    let stop = match Stop::new() {
        Ok(s) => Arc::new(s),
        Err(e) => {
            log.error("worker", &format!("the stop event cannot be created: {e}"));
            return exit::FAILED;
        }
    };
    let thread: Shared = {
        let (target, stop, tlog) = (target.clone(), Arc::clone(&stop), Arc::clone(log));

        let spawned = std::thread::Builder::new()
            .name("perfy-agent-link".to_owned())
            .spawn(move || {
                let check = link::check_for(&target);
                let console = matches!(target, Target::Console(_));
                let recheck =
                    move || crate::checks::this_process(console).map_err(|r| r.to_string());
                // The panic hook has logged a panic; the worker then ends with a failure (restarted).
                // The sources start at the first accepted Hello (`link::run`, #88).
                let ending = catch_unwind(AssertUnwindSafe(|| {
                    link::run(
                        &target,
                        &check,
                        &stop,
                        make_sources,
                        &tlog,
                        &recheck,
                        link::denied_backoff(&target),
                    )
                }))
                .unwrap_or(Ending::Failed);
                stop.request();
                ending
            });
        match spawned {
            Ok(h) => Arc::new(Mutex::new(Some(h))),
            Err(e) => {
                log.error("worker", &format!("no connection thread: {e}"));
                return exit::FAILED;
            }
        }
    };
    let handler = {
        let (stop, thread, log) = (Arc::clone(&stop), Arc::clone(&thread), Arc::clone(log));
        let resumed = Arc::clone(resumed);
        move |event| {
            if event == SessionEvent::Resumed {
                log.info("worker", "resumed from sleep");
                resumed.store(true, Ordering::SeqCst);
                return;
            }
            log.info("worker", &format!("{event:?}: stopping"));
            stop.request();
            // The process may end once this returns: let the connection close first.
            let _ = join_within(&thread, STOP_WAIT);
        }
    };
    window.run_until(stop.event(), handler);
    stop.request();
    let ending = join_within(&thread, STOP_WAIT).unwrap_or(Ending::Stopped);
    log.info("worker", &format!("ending: {ending:?}"));
    code(ending)
}
