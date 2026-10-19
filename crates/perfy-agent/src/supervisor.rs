//! The supervisor (`perfy-agent --supervise`, started by the HKLM Run value; architecture.md §6, SG2-41): one per
//! session, it starts the worker and restarts it after a crash.
//!
//! - Single instance: the mutex `Local\Perfy.Agent` (a console-host target uses `Local\<pipe name>`); a second
//!   supervisor in the session exits with [`exit::ALREADY_RUNNING`].
//! - The worker is this executable with `--worker` (full path from the running image, no shell, the same token:
//!   no new privilege). Its exit code decides: [`exit::OK`] (end of session, close request, the collector's
//!   maintenance notice) ends the supervisor; [`exit::REFUSED`] (elevated, not a reader) ends it without restart;
//!   anything else (a crash, a kill) restarts it after 1 s, doubling to 60 s, back to 1 s after a run of 60 s.
//! - The supervisor's own window gets the end of the session and close requests: it stops restarting, asks the
//!   worker to close (`WM_CLOSE` to its window), waits up to [`CLOSE_WAIT`] and then ends it.
//! - After an MSI upgrade or repair (SG3A-F07, SG3a decision D2, BC-185): Restart Manager closes the supervisor and
//!   the worker (exit 0). The supervisor registers itself (`RegisterApplicationRestart`, after an update only:
//!   never after a crash, a hang or a reboot) so that Restart Manager starts it again at the end of the upgrade with
//!   its own arguments; it then starts the worker. Without it (0.1.123 and earlier) nothing started the agent
//!   until the next sign-in. Restart Manager restarts only an application that ran as the signed-in user and not
//!   elevated; a start as another account or elevated still exits 3 at the start check (`main`), before the
//!   per-user log files are opened (BC-191).

use crate::args::{self, Target};
use crate::exit;
use perfy_model::log::Logger;
use perfy_win::session::SingleInstance;
use perfy_win::window::{SessionMessage, SessionWindow, send_to_process};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// SG3a decision D2: register the supervisor for a restart by Restart Manager after an update (BC-185: off until
/// 0.1.123, so an MSI upgrade left no agent running). An elevated start or one as another account exits 3 anyway.
pub const REGISTER_RESTART: bool = true;

/// The arguments Restart Manager passes to the restarted supervisor (its image is this executable).
pub fn restart_arguments(target: &Target) -> String {
    let mut args = args::worker_args(target);
    if let Some(first) = args.first_mut() {
        "--supervise".clone_into(first);
    }
    args.join(" ")
}

/// The supervisor window's class.
pub const WINDOW_CLASS: &str = "Perfy.Agent.Supervisor";
/// How long the supervisor waits for a worker it asked to close.
pub const CLOSE_WAIT: Duration = Duration::from_secs(3);
/// The longest wait before a restart.
pub const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// A worker that ran this long resets the backoff.
pub const STABLE_RUN: Duration = Duration::from_secs(60);

/// The wait before restarting a worker that ran `ran` and ended abnormally, after the wait `previous` (none: the
/// first restart): 1 s, doubling to [`MAX_BACKOFF`], back to 1 s after a run of [`STABLE_RUN`] (SG3A-F13: the
/// first wait was 2 s).
pub fn next_backoff(previous: Option<Duration>, ran: Duration) -> Duration {
    match previous {
        Some(p) if ran < STABLE_RUN => (p * 2).min(MAX_BACKOFF),
        _ => Duration::from_secs(1),
    }
}

/// What the supervisor does after a worker exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    /// End with this exit code.
    End(u8),
    Restart,
}

/// The decision for a worker's exit code (`None`: no code, ended by a signal or a kill).
pub fn after(code: Option<i32>) -> After {
    match code {
        Some(c) if c == i32::from(exit::OK) => After::End(exit::OK),
        Some(c) if c == i32::from(exit::REFUSED) => After::End(exit::REFUSED),
        _ => After::Restart,
    }
}

fn start_worker(target: &Target) -> std::io::Result<Child> {
    let exe = std::env::current_exe()?;
    Command::new(exe).args(args::worker_args(target)).spawn()
}

/// Asks the worker to close, then ends it.
fn close(child: &mut Child, log: &Logger) {
    let pid = child.id();
    let _ = send_to_process(pid, crate::worker::WINDOW_CLASS, SessionMessage::Close);
    let end = Instant::now() + CLOSE_WAIT;
    while Instant::now() < end {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    log.warn(
        "supervisor",
        &format!("the worker (PID {pid}) did not close; ending it"),
    );
    let _ = child.kill();
    let _ = child.wait();
}

fn supervise(target: &Target, stop: &AtomicBool, log: &Logger) -> u8 {
    let mut backoff: Option<Duration> = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            return exit::OK;
        }
        let started = Instant::now();
        let mut child = match start_worker(target) {
            Ok(c) => c,
            Err(e) => {
                log.error("supervisor", &format!("the worker cannot start: {e}"));
                return exit::FAILED;
            }
        };
        log.info("supervisor", &format!("worker started: PID {}", child.id()));
        let code = loop {
            if stop.load(Ordering::SeqCst) {
                close(&mut child, log);
                return exit::OK;
            }
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => {
                    log.error("supervisor", &format!("the worker cannot be watched: {e}"));
                    let _ = child.kill();
                    break None;
                }
            }
        };
        match after(code) {
            After::End(c) => {
                log.info("supervisor", &format!("the worker ended with code {c}"));
                return c;
            }
            After::Restart => {
                let ran = started.elapsed();
                let wait = next_backoff(backoff, ran);
                backoff = Some(wait);
                log.warn(
                    "supervisor",
                    &format!(
                        "the worker ended with {code:?} after {} s; restart in {} s",
                        ran.as_secs(),
                        wait.as_secs()
                    ),
                );
                let end = Instant::now() + wait;
                while Instant::now() < end {
                    if stop.load(Ordering::SeqCst) {
                        return exit::OK;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

/// Runs the supervisor for `target`; returns the process exit code.
pub fn run(target: &Target, log: &Arc<Logger>) -> u8 {
    let _instance = match SingleInstance::acquire(&target.mutex()) {
        Ok(Some(i)) => i,
        Ok(None) => {
            log.info("supervisor", "another agent runs in this session");
            return exit::ALREADY_RUNNING;
        }
        Err(e) => {
            log.error(
                "supervisor",
                &format!("the session mutex cannot be created: {e}"),
            );
            return exit::FAILED;
        }
    };
    let window = match SessionWindow::create(WINDOW_CLASS) {
        Ok(w) => w,
        Err(e) => {
            log.error(
                "supervisor",
                &format!("the session window cannot be created: {e}"),
            );
            return exit::FAILED;
        }
    };
    if REGISTER_RESTART
        && let Err(e) =
            perfy_win::session::register_restart_after_update(&restart_arguments(target))
    {
        log.warn("supervisor", &format!("no restart after an update: {e}"));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let result = Arc::new(AtomicU8::new(exit::OK));
    let thread: Arc<Mutex<Option<JoinHandle<()>>>> = {
        let (target, stop, result, tlog) = (
            target.clone(),
            Arc::clone(&stop),
            Arc::clone(&result),
            Arc::clone(log),
        );
        let spawned = std::thread::Builder::new()
            .name("perfy-agent-supervisor".to_owned())
            .spawn(move || {
                result.store(supervise(&target, &stop, &tlog), Ordering::SeqCst);
                stop.store(true, Ordering::SeqCst);
            });
        match spawned {
            Ok(h) => Arc::new(Mutex::new(Some(h))),
            Err(e) => {
                log.error("supervisor", &format!("no supervision thread: {e}"));
                return exit::FAILED;
            }
        }
    };
    let handler = {
        let (stop, thread, log) = (Arc::clone(&stop), Arc::clone(&thread), Arc::clone(log));
        move |event| {
            if event == perfy_win::window::SessionEvent::Resumed {
                return;
            }
            log.info("supervisor", &format!("{event:?}: stopping"));
            stop.store(true, Ordering::SeqCst);
            // The worker gets the same session messages; wait until it closed (or was ended).
            let end = Instant::now() + CLOSE_WAIT + Duration::from_secs(1);
            while thread
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .is_some_and(|h| !h.is_finished())
                && Instant::now() < end
            {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    window.run(&stop, handler);
    stop.store(true, Ordering::SeqCst);
    if let Some(h) = thread.lock().unwrap_or_else(PoisonError::into_inner).take() {
        let _ = h.join();
    }
    result.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_end_or_restart() {
        assert_eq!(after(Some(0)), After::End(exit::OK));
        assert_eq!(after(Some(3)), After::End(exit::REFUSED));
        assert_eq!(after(Some(1)), After::Restart);
        assert_eq!(after(Some(-1073741819)), After::Restart, "access violation");
        assert_eq!(after(None), After::Restart);
    }

    #[test]
    fn the_backoff_doubles_to_a_minute_and_resets_after_a_stable_run() {
        let s = Duration::from_secs;
        assert_eq!(
            next_backoff(None, s(2)),
            s(1),
            "the first restart waits 1 s"
        );
        assert_eq!(next_backoff(Some(s(1)), s(2)), s(2));
        assert_eq!(next_backoff(Some(s(32)), s(2)), s(60));
        assert_eq!(next_backoff(Some(s(60)), s(2)), s(60));
        assert_eq!(next_backoff(Some(s(60)), s(60)), s(1));
    }

    #[test]
    fn the_restart_is_on_and_restarts_the_supervisor_of_the_same_target() {
        const {
            assert!(
                REGISTER_RESTART,
                "BC-185: an upgrade must start the agent again"
            )
        };
        assert_eq!(restart_arguments(&Target::Service), "--supervise");
        assert_eq!(
            restart_arguments(&Target::Console("perfy-test-x".to_owned())),
            "--supervise --pipe perfy-test-x"
        );
    }

    /// The registration call works in a user process (it lasts as long as the process).
    #[test]
    fn os_the_restart_registration_is_accepted() {
        assert_eq!(
            perfy_win::session::register_restart_after_update("--supervise"),
            Ok(())
        );
    }
}
