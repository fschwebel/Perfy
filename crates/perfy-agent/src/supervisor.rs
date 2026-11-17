//! The supervisor (`perfy-agent --supervise`, started by the HKLM Run value; architecture.md §6, SG2-41): one per
//! session, it starts the worker and restarts it after a crash.
//!
//! - Single instance: the mutex `Local\Perfy.Agent` (a console-host target uses `Local\<pipe name>`); a second
//!   supervisor in the session exits with [`exit::ALREADY_RUNNING`].
//! - Replace on start (`--replace`, AGENT-UPGRADE, item 207, R13-F01): the window's Start button, shown only while
//!   the service lists no agent in the session, starts the supervisor with `--replace`. When the mutex is held, the
//!   new supervisor asks the running one to close (`WM_CLOSE` to its window, [`window_class`], found on this
//!   desktop, owned by this user and not elevated, `perfy_win::window::user_windows`), waits up to
//!   [`REPLACE_WAIT`] for the mutex and then starts as usual; otherwise it logs why and exits with
//!   [`exit::ALREADY_RUNNING`]. Only a supervisor that has run [`REPLACE_MIN_AGE`] (30 s) or more is closed: a
//!   younger one is starting (the Run value's agent at sign-in) and is left to connect, and the new one exits with
//!   [`exit::ALREADY_RUNNING`] at once (review L3); the window then waits for the service to list an agent. Every
//!   supervisor since M4a.1 (2026-10-04) stops on `WM_CLOSE` and closes its worker, so a stale agent that an MSI
//!   upgrade left running (a double-clicked upgrade did not close it, 0.1.958) gives way. The Run value and the
//!   restart registration start the supervisor without `--replace`.
//! - The worker is this executable with `--worker` (full path from the running image, no shell, the same token:
//!   no new privilege). Its exit code decides: [`exit::OK`] (end of session, close request, the collector's
//!   maintenance notice) ends the supervisor; [`exit::REFUSED`] (elevated, not a reader) ends it without restart;
//!   anything else (a crash, a kill, the C runtime's `abort` with code 3 in a vendor library) restarts it after
//!   1 s, doubling to 60 s, back to 1 s after a run of 60 s.
//! - The supervisor's own window gets the end of the session and close requests: it stops restarting, asks the
//!   worker to close (`WM_CLOSE` to its window), waits up to [`CLOSE_WAIT`] and then ends it.
//! - Item 255 (P-F03, BC-2975): the supervision thread waits for the worker's process handle or the stop event,
//!   a restart delay ends on the stop, and the window waits for a message or the stop without a time-out
//!   ([`Stop`]); none of them wakes on a timer any more.
//! - After an MSI upgrade or repair (SG3A-F07, SG3a decision D2, BC-185): Restart Manager closes the supervisor and
//!   the worker (exit 0). The supervisor registers itself (`RegisterApplicationRestart`, after an update only:
//!   never after a crash, a hang or a reboot) so that Restart Manager starts it again at the end of the upgrade with
//!   its own arguments; it then starts the worker. Without it (0.1.123 and earlier) nothing started the agent
//!   until the next sign-in. Restart Manager restarts only an application that ran as the signed-in user and not
//!   elevated; a start as another account or elevated still exits with [`exit::REFUSED`] at the start check
//!   (`main`), before the per-user log files are opened (BC-191).

use crate::args::{self, Target};
use crate::exit;
use crate::stop::Stop;
use perfy_model::log::Logger;
use perfy_win::session::SingleInstance;
use perfy_win::window::{SessionMessage, SessionWindow, send_to_process};
use std::os::windows::io::AsHandle;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// SG3a decision D2: register the supervisor for a restart by Restart Manager after an update (BC-185: off until
/// 0.1.123, so an MSI upgrade left no agent running). An elevated start or one as another account exits with
/// [`exit::REFUSED`] anyway.
pub const REGISTER_RESTART: bool = true;

/// The arguments Restart Manager passes to the restarted supervisor (its image is this executable).
pub fn restart_arguments(target: &Target) -> String {
    let mut args = args::worker_args(target);
    if let Some(first) = args.first_mut() {
        "--supervise".clone_into(first);
    }
    args.join(" ")
}

/// The supervisor window's class for the installed service (every version since M4a.1 uses it).
pub const WINDOW_CLASS: &str = "Perfy.Agent.Supervisor";
/// How long a supervisor started with `--replace` waits for the running one to close: that one waits up to
/// [`CLOSE_WAIT`] for its worker and 1 s more in its window procedure.
pub const REPLACE_WAIT: Duration = Duration::from_secs(10);
/// A `--replace` start closes only a supervisor that has run this long (review L3 of item 207): a window opened
/// right after sign-in, while the Run value's agent is still starting and not yet listed by the service, must not
/// replace it.
pub const REPLACE_MIN_AGE: Duration = Duration::from_secs(30);

/// What a `--replace` start does with the supervisor windows it found ([`replace_step`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceStep {
    /// None found yet: look again.
    Look,
    /// One is younger than [`REPLACE_MIN_AGE`] (the youngest age): it is starting; leave it and exit.
    Starting(Duration),
    /// All have run [`REPLACE_MIN_AGE`] or more: ask them to close.
    Close,
}

/// The step for the owners' ages of the supervisor windows found.
pub fn replace_step(ages: &[Duration]) -> ReplaceStep {
    match ages.iter().copied().filter(|a| *a < REPLACE_MIN_AGE).min() {
        Some(young) => ReplaceStep::Starting(young),
        None if ages.is_empty() => ReplaceStep::Look,
        None => ReplaceStep::Close,
    }
}

/// The supervisor window's class for `target`: [`WINDOW_CLASS`] for the service, `Perfy.Agent.Supervisor.<pipe>`
/// for a console host, so that a `--replace` start on a test or development pipe never closes the installed agent
/// or another test's supervisor of the same user.
pub fn window_class(target: &Target) -> String {
    match target {
        Target::Service => WINDOW_CLASS.to_owned(),
        Target::Console(name) => format!("{WINDOW_CLASS}.{name}"),
    }
}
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

fn supervise(target: &Target, stop: &Stop, log: &Logger) -> u8 {
    let mut backoff: Option<Duration> = None;
    loop {
        if stop.is_set() {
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
            if stop.is_set() {
                close(&mut child, log);
                return exit::OK;
            }
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                // Item 255: until the worker ends or the stop is requested (it looked every 100 ms).
                Ok(None) => stop.wait_for(child.as_handle()),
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
                if stop.sleep(wait) {
                    return exit::OK;
                }
            }
        }
    }
}

/// The session's mutex, or the exit code: with `replace`, a running supervisor that has run [`REPLACE_MIN_AGE`] or
/// more is asked to close first ([`REPLACE_WAIT`]); a younger one is left to connect ([`replace_step`]).
fn acquire(target: &Target, replace: bool, log: &Logger) -> Result<SingleInstance, u8> {
    let name = target.mutex();
    let failed = |e: perfy_win::Error| {
        log.error(
            "supervisor",
            &format!("the session mutex cannot be created: {e}"),
        );
        exit::FAILED
    };
    match SingleInstance::acquire(&name) {
        Ok(Some(i)) => return Ok(i),
        Ok(None) if !replace => {
            log.info("supervisor", "another agent runs in this session");
            return Err(exit::ALREADY_RUNNING);
        }
        Ok(None) => {}
        Err(e) => return Err(failed(e)),
    }
    let class = window_class(target);
    let end = Instant::now() + REPLACE_WAIT;
    let mut asked: Vec<u32> = Vec::new();
    let mut next_ask = Instant::now();
    loop {
        // Until a window was asked, ask again every 500 ms: a supervisor that has just taken the mutex creates
        // its window a moment later.
        if asked.is_empty() && Instant::now() >= next_ask {
            match perfy_win::window::user_windows(&class) {
                Ok(windows) => {
                    let ages: Vec<Duration> = windows.iter().map(|w| w.age).collect();
                    match replace_step(&ages) {
                        ReplaceStep::Look => {}
                        ReplaceStep::Starting(age) => {
                            log.info(
                                "supervisor",
                                &format!(
                                    "another agent started {} s ago and is starting in this session; it is left \
                                     to connect (only an agent that has run {} s or more is replaced)",
                                    age.as_secs(),
                                    REPLACE_MIN_AGE.as_secs()
                                ),
                            );
                            return Err(exit::ALREADY_RUNNING);
                        }
                        ReplaceStep::Close => {
                            for w in &windows {
                                match w.close() {
                                    Ok(true) => asked.push(w.pid),
                                    Ok(false) => {}
                                    Err(e) => log.warn(
                                        "supervisor",
                                        &format!(
                                            "the supervisor (PID {}) cannot be asked to close: {e}",
                                            w.pid
                                        ),
                                    ),
                                }
                            }
                            if !asked.is_empty() {
                                log.info(
                                    "supervisor",
                                    &format!(
                                        "another agent runs in this session: asked its supervisor (PID {}) to \
                                         close",
                                        asked
                                            .iter()
                                            .map(u32::to_string)
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    ),
                                );
                            }
                        }
                    }
                }
                Err(e) => log.warn(
                    "supervisor",
                    &format!("the running agent's window cannot be looked for: {e}"),
                ),
            }
            next_ask = Instant::now() + Duration::from_millis(500);
        }
        std::thread::sleep(Duration::from_millis(100));
        match SingleInstance::acquire(&name) {
            Ok(Some(i)) => {
                log.info("supervisor", "the previous agent closed; replacing it");
                return Ok(i);
            }
            Ok(None) => {}
            Err(e) => return Err(failed(e)),
        }
        if Instant::now() >= end {
            let why = if asked.is_empty() {
                "no supervisor window of this user in this session was found to close"
            } else {
                "the running agent did not close"
            };
            log.warn(
                "supervisor",
                &format!(
                    "another agent runs in this session and was not replaced within {} s: {why}",
                    REPLACE_WAIT.as_secs()
                ),
            );
            return Err(exit::ALREADY_RUNNING);
        }
    }
}

/// Runs the supervisor for `target` (`replace`: `--replace`); returns the process exit code.
pub fn run(target: &Target, replace: bool, log: &Arc<Logger>) -> u8 {
    let _instance = match acquire(target, replace, log) {
        Ok(i) => i,
        Err(code) => return code,
    };
    let window = match SessionWindow::create(&window_class(target)) {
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
    let stop = match Stop::new() {
        Ok(s) => Arc::new(s),
        Err(e) => {
            log.error(
                "supervisor",
                &format!("the stop event cannot be created: {e}"),
            );
            return exit::FAILED;
        }
    };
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
                stop.request();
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
            stop.request();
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
    window.run_until(stop.event(), handler);
    stop.request();
    if let Some(h) = thread.lock().unwrap_or_else(PoisonError::into_inner).take() {
        let _ = h.join();
    }
    result.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_scan::{
        crates_root, creation_kinds, helper_paths, inheritance, linked_crate_findings,
        linked_crates, production, read, rel, sources,
    };

    #[test]
    fn exit_codes_end_or_restart() {
        assert_eq!(after(Some(0)), After::End(exit::OK));
        assert_eq!(
            after(Some(i32::from(exit::REFUSED))),
            After::End(exit::REFUSED)
        );
        assert_eq!(after(Some(1)), After::Restart);
        assert_eq!(after(Some(-1073741819)), After::Restart, "access violation");
        assert_eq!(after(None), After::Restart);
    }

    /// Item 292 follow-up review I-8: a worker that ends with 3, the code of the C runtime's `abort` without fault
    /// reporting (`_exit(3)`) in a vendor library (ADLX, NVML), is restarted like any other crash, and so are the
    /// fail-fast code and a Rust panic's. Before the fix `REFUSED` was 3, and such an abort ended the supervisor.
    #[test]
    fn a_runtime_abort_code_restarts_the_worker() {
        for code in [3, 101, -1073740791] {
            assert_eq!(after(Some(code)), After::Restart, "{code:#x}");
        }
        assert!(
            ![3, 101].contains(&exit::REFUSED),
            "REFUSED is no runtime's code"
        );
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

    /// Item 207: the installed agent keeps the class of every earlier version (a `--replace` start finds an older
    /// supervisor by it); a console host's supervisor has a class of its own pipe.
    #[test]
    fn the_window_class_follows_the_target() {
        assert_eq!(window_class(&Target::Service), "Perfy.Agent.Supervisor");
        assert_eq!(
            window_class(&Target::Console("perfy-test-x".to_owned())),
            "Perfy.Agent.Supervisor.perfy-test-x"
        );
        assert!(REPLACE_WAIT > CLOSE_WAIT + Duration::from_secs(1));
    }

    /// Review L3 of item 207: only supervisors that have all run 30 s or more are closed; a younger one is starting
    /// (the Run value's agent at sign-in) and is left to connect; none found: look again.
    #[test]
    fn only_a_supervisor_that_has_run_30_s_is_replaced() {
        let s = Duration::from_secs;
        assert_eq!(replace_step(&[]), ReplaceStep::Look);
        assert_eq!(replace_step(&[s(30)]), ReplaceStep::Close);
        assert_eq!(replace_step(&[s(3600), s(31)]), ReplaceStep::Close);
        assert_eq!(replace_step(&[s(29)]), ReplaceStep::Starting(s(29)));
        assert_eq!(
            replace_step(&[s(3600), s(5), s(12)]),
            ReplaceStep::Starting(s(5))
        );
        assert_eq!(
            replace_step(&[Duration::ZERO]),
            ReplaceStep::Starting(Duration::ZERO),
            "an unknown age counts as young"
        );
    }

    /// The agent's rule on one source file (BC-2610), from the collector's scanner (`perfy-collector`
    /// `tests/support/process_scan.rs`: production text, imports read, N4-PRIV-02): each process creation by its
    /// rule, each `perfy_win::helper` path (the agent names no item of that module), and each name that makes a
    /// handle inheritable.
    fn findings(src: &str) -> Vec<String> {
        let text = production(src);
        let mut out: Vec<String> = creation_kinds(&text, &[])
            .into_iter()
            .map(str::to_owned)
            .collect();
        out.extend(helper_paths(&text));
        out.extend(inheritance(&text).into_iter().map(str::to_owned));
        out
    }

    /// BC-2610: the agent creates one process, its worker, here through `std::process::Command` so that the worker
    /// gets the supervisor's standard handles (`tests/agent.rs` reads the worker's standard error through them).
    /// `std::process::Command` passes every inheritable handle on, so the agent makes no handle inheritable and
    /// creates no `perfy_win::helper` process, whose pipe ends stay inheritable until that creation returns and
    /// would reach a worker started meanwhile. Scans every module under `src/` and the first-party crates the agent
    /// links but `perfy-win` (N4-PRIV-02: the per-line scan read the top of `src/` only, and neither GPU crate).
    #[test]
    fn the_agent_creates_only_its_worker_and_makes_no_handle_inheritable() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&root, &mut files);
        assert!(files.len() > 10, "{files:?}");
        let mut found = Vec::new();
        for path in &files {
            let name = rel(&root, path);
            found.extend(
                findings(&read(path))
                    .into_iter()
                    .map(|f| format!("{name}: {f}")),
            );
        }
        assert_eq!(
            found,
            ["supervisor.rs: Command::new(", "supervisor.rs: process::{"],
            "process creation or an inheritable handle outside the worker start"
        );
        let linked = linked_crates(&crates_root(), "perfy-agent");
        assert!(
            linked.contains("perfy-gpu-amd") && linked.contains("perfy-gpu-nvidia"),
            "{linked:?}"
        );
        assert_eq!(
            linked_crate_findings("perfy-agent"),
            Vec::<String>::new(),
            "process creation or an inheritable handle in a crate the agent links"
        );
    }

    /// N4-PRIV-02: the agent's rule finds the helper module renamed, alone or in a list, which the per-line scan
    /// missed, and the forms it found: std's `Command` renamed in a list, a helper spawn imported in a list, a glob
    /// import, a renamed Win32 import, std's `Command` by its path.
    #[test]
    fn each_form_of_a_creation_or_an_inheritable_handle_is_found() {
        for (form, src) in [
            (
                "the helper module renamed",
                "use perfy_win::helper as h;\nfn f() {\n    let _ = h::spawn_with_output(&exe, &args, &cwd, &env, &job, policy, sddl);\n}\n",
            ),
            (
                "the helper module renamed in a list",
                "use perfy_win::{helper as h, token};\nfn f() {\n    let _ = h::spawn_in(&exe, &args, &cwd, &env, None, policy);\n}\n",
            ),
            (
                "std Command renamed in a list",
                "use std::process::{Command as Cmd, Stdio};\nfn f() {\n    let _ = Cmd::new(\"x.exe\").spawn();\n}\n",
            ),
            (
                "a helper spawn imported in a list",
                "use perfy_win::helper::{Job, spawn_piped};\nfn f() {\n    let _ = spawn_piped(&exe, &args, &cwd, &env, &job, policy, sddl);\n}\n",
            ),
            (
                "the helper module glob-imported",
                "use perfy_win::helper::*;\nfn f() {\n    let _ = spawn(&exe, &args, &cwd, &env, &job, policy);\n}\n",
            ),
            (
                "an inheritable handle through a renamed import",
                "use windows_sys::Win32::Foundation::SetHandleInformation as set_info;\nfn f(h: HANDLE) {\n    \
                 unsafe { set_info(h, 1, 1) };\n}\n",
            ),
            (
                "std Command by its path",
                "fn f() {\n    let _ = std::process::Command::new(\"x.exe\").spawn();\n}\n",
            ),
        ] {
            assert!(!findings(src).is_empty(), "{form}");
        }
        assert_eq!(
            findings(
                "fn f() {\n    let _ = perfy_win::session::SingleInstance::acquire(name);\n}\n"
            ),
            Vec::<String>::new()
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
