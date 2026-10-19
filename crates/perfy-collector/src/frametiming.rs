//! The collector's PresentMon capture (M8, sensors.md section 8): which executable, session and target each host
//! uses. The capture itself (verified start, job, limits, parser, provider) is `perfy_collect::frametiming`.
//!
//! | | service | console host |
//! |---|---|---|
//! | executable | `C:\Program Files\Perfy\PresentMon-2.5.1-x64.exe` (FrameTiming feature), verified before every start | the same installed file, only with `--frame-target` |
//! | ETW session | `Perfy_PM` | `Perfy_PM_<pid>` |
//! | target | the classifier's rule (foreground game, analytics.md §4), debounced | the fixed `--frame-target <pid>` |
//! | output pipes | owner and only ACE: the service's account | the current user |
//! | `[vendors] presentmon = "off"` | no target, also after a reload (SG4-F13) | not read (explicit target) |
//!
//! Without the installed file (FrameTiming feature absent) the provider is not started. Performance Log Users
//! (S-1-5-32-559) is granted to `NT SERVICE\Perfy` by the FrameTiming feature; the console host works only for
//! a user whose token holds it.

use crate::startcheck::INSTALL_DIR;
use perfy_collect::frametiming::check::{self, SnapshotCheck};
use perfy_collect::frametiming::child::{self, PinnedLauncher};
use perfy_collect::frametiming::pin;
use perfy_collect::frametiming::provider::FrameProvider;
use perfy_collect::frametiming::supervisor::{FrameTiming, Limits, Note, Target};
use perfy_collect::provider::Provider;
use perfy_model::log::Logger;
use std::sync::Arc;

/// Logs the capture's notes (the start's session stop, SG4-F05): problems as warnings.
pub fn log_notes(timing: &FrameTiming, log: &Logger) {
    for note in timing.take_notes() {
        match note {
            Note::Info(text) => log.info("presentmon", &text),
            Note::Problem(text) => log.warn("presentmon", &text),
        }
    }
}

/// The descriptor of the child's output pipes: the current account only.
fn pipe_sddl() -> Result<String, String> {
    let me = perfy_win::token::process_user_sid().map_err(|e| format!("token: {e}"))?;
    Ok(format!("O:{me}D:P(A;;FA;;;{me})"))
}

/// The installed executable, if the FrameTiming feature put it there.
pub fn installed_exe() -> Option<String> {
    let exe = format!(r"{INSTALL_DIR}\{}", pin::FILE_NAME);
    std::path::Path::new(&exe).is_file().then_some(exe)
}

fn capture(session: &str) -> Result<(Arc<FrameTiming>, Box<dyn Provider>), String> {
    if installed_exe().is_none() {
        return Err(format!(
            r"{INSTALL_DIR}\{} is not installed (FrameTiming feature)",
            pin::FILE_NAME
        ));
    }
    let launcher =
        PinnedLauncher::new(INSTALL_DIR, session, &pipe_sddl()?).map_err(|e| e.to_string())?;
    let check = SnapshotCheck::new().map_err(|e| format!("process snapshot: {e}"))?;
    let timing = FrameTiming::start(Box::new(launcher), Box::new(check), Limits::default())
        .map_err(|e| format!("the PresentMon supervisor did not start: {e}"))?;
    let timing = Arc::new(timing);
    let provider: Box<dyn Provider> = Box::new(FrameProvider::new(Arc::clone(&timing)));
    Ok((timing, provider))
}

/// The service's capture (session `Perfy_PM`); the host's classifier sets its target.
pub fn service_capture() -> Result<(Arc<FrameTiming>, Box<dyn Provider>), String> {
    capture(child::SERVICE_SESSION)
}

/// The console host's capture of the fixed process `pid` (session `Perfy_PM_<own pid>`), joined with the
/// process's creation time and session from a snapshot; the same session rule as the service's targets applies
/// (never session 0, never a system process of the session).
pub fn console_capture(pid: u32) -> Result<(Arc<FrameTiming>, Box<dyn Provider>), String> {
    let (create_time, session, image) = perfy_win::nt::processes()
        .map_err(|e| format!("process snapshot: {e}"))?
        .into_iter()
        .find(|p| p.info.pid == u64::from(pid))
        .map(|p| (p.info.create_time, p.info.session_id, p.image_name))
        .ok_or_else(|| format!("--frame-target {pid}: no such process"))?;
    let target = Target {
        pid,
        create_time,
        session,
    };
    check::check_seen(
        &target,
        Some(check::Seen {
            create_time,
            session,
            image: &image,
        }),
    )
    .map_err(|e| format!("--frame-target {pid}: {e}"))?;
    let (timing, provider) = capture(&child::console_session(std::process::id()))?;
    timing.set_target(Some(target));
    Ok((timing, provider))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_target_process_is_refused() {
        let e = console_capture(u32::MAX - 3).err().expect("refused");
        assert!(
            e.contains("no such process") || e.contains("not installed"),
            "{e}"
        );
    }

    #[test]
    fn a_session_0_target_is_refused() {
        // PID 4 is the System process, in session 0.
        let e = console_capture(4).err().expect("refused");
        assert!(e.contains("session 0"), "{e}");
    }

    #[test]
    fn the_capture_needs_the_installed_executable() {
        if installed_exe().is_some() {
            return; // FrameTiming installed on this machine: the refusal path cannot be observed.
        }
        let e = service_capture().err().expect("not installed");
        assert!(e.contains("FrameTiming feature"), "{e}");
    }

    #[test]
    fn the_pipe_descriptor_names_only_the_current_account() {
        let sddl = pipe_sddl().expect("sddl");
        let me = perfy_win::token::process_user_sid().expect("me");
        assert_eq!(sddl, format!("O:{me}D:P(A;;FA;;;{me})"));
    }
}
