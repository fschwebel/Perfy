//! The collector's PresentMon capture (M8, sensors.md section 8): which executable, session and target each host
//! uses. The capture itself (verified start, job, limits, parser, provider) is `perfy_collect::frametiming`.
//!
//! | | service | console host |
//! |---|---|---|
//! | executable | `C:\Program Files\Perfy\PresentMon-2.6.0-x64.exe` (FrameTiming feature), verified before every start | the same installed file, only with `--frame-target` |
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
use perfy_collect::provider::{Provider, ProviderError};
use perfy_model::log::Logger;
use perfy_model::status::ReasonCode;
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

/// Why the console host started without `--frame-target` captures no frames, as the `presentmon` source reports
/// it (#181): the FrameTiming feature not installed (`NotPresent`, as the service says it), or no target given
/// (`DisabledByConfig`, which the window words for this source). Listing the source keeps the window from saying
/// the collector does not report frame timing at all.
pub fn no_target() -> ProviderError {
    no_target_with(installed_exe().is_some())
}

fn no_target_with(installed: bool) -> ProviderError {
    if installed {
        ProviderError::Unavailable {
            reason: ReasonCode::DisabledByConfig,
            detail: "the console host captures frames only with --frame-target <pid>".to_owned(),
        }
    } else {
        ProviderError::Unavailable {
            reason: ReasonCode::NotPresent,
            detail: format!(
                r"{INSTALL_DIR}\{} is not installed (FrameTiming feature)",
                pin::FILE_NAME
            ),
        }
    }
}

/// The capture, or why it cannot start, with the reason the `presentmon` source then reports (SIDE-01): the
/// FrameTiming feature not installed, the launcher's refusal, or a start that failed.
fn capture(session: &str) -> Result<(Arc<FrameTiming>, Box<dyn Provider>), ProviderError> {
    let failed = |reason: ReasonCode, detail: String| ProviderError::Unavailable { reason, detail };
    if installed_exe().is_none() {
        return Err(no_target_with(false));
    }
    let sddl = pipe_sddl().map_err(|e| failed(ReasonCode::Transient, e))?;
    let launcher = PinnedLauncher::new(INSTALL_DIR, session, &sddl)
        .map_err(|e| failed(e.reason(), e.to_string()))?;
    let check = SnapshotCheck::new()
        .map_err(|e| failed(ReasonCode::Transient, format!("process snapshot: {e}")))?;
    let timing = FrameTiming::start(Box::new(launcher), Box::new(check), Limits::default())
        .map_err(|e| {
            failed(
                ReasonCode::Transient,
                format!("the PresentMon supervisor did not start: {e}"),
            )
        })?;
    let timing = Arc::new(timing);
    let provider: Box<dyn Provider> = Box::new(FrameProvider::new(Arc::clone(&timing)));
    Ok((timing, provider))
}

/// The service's capture (session `Perfy_PM`); the host's classifier sets its target.
pub fn service_capture() -> Result<(Arc<FrameTiming>, Box<dyn Provider>), ProviderError> {
    capture(child::SERVICE_SESSION)
}

/// The console host's capture of the fixed process `pid` (session `Perfy_PM_<own pid>`), joined with the
/// process's creation time and session from a snapshot; the same session rule as the service's targets applies
/// (never session 0, never a system process of the session). N4-COL-07: a target that cannot be captured is
/// `NotSupported`; the capture's own refusal keeps its reason, as on the service (`NotPresent` without the
/// FrameTiming feature, which the window answers with the install hint).
pub fn console_capture(pid: u32) -> Result<Capture, ProviderError> {
    console_capture_with(pid, capture)
}

/// A started capture and its provider.
pub type Capture = (Arc<FrameTiming>, Box<dyn Provider>);

/// [`console_capture`] with the capture start `start` (the tests inject a refusal, so that no PresentMon starts
/// where the FrameTiming feature is installed).
fn console_capture_with(
    pid: u32,
    start: impl FnOnce(&str) -> Result<Capture, ProviderError>,
) -> Result<Capture, ProviderError> {
    let refused = |detail: String| ProviderError::Unavailable {
        reason: ReasonCode::NotSupported,
        detail,
    };
    let (create_time, session, image) = perfy_win::nt::processes()
        .map_err(|e| refused(format!("process snapshot: {e}")))?
        .into_iter()
        .find(|p| p.info.pid == u64::from(pid))
        .map(|p| (p.info.create_time, p.info.session_id, p.image_name))
        .ok_or_else(|| refused(format!("--frame-target {pid}: no such process")))?;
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
    .map_err(|e| refused(format!("--frame-target {pid}: {e}")))?;
    let (timing, provider) = start(&child::console_session(std::process::id()))?;
    timing.set_target(Some(target));
    Ok((timing, provider))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_target_process_is_refused() {
        let e = console_capture(u32::MAX - 3)
            .err()
            .expect("refused")
            .to_string();
        assert!(
            e.contains("no such process") || e.contains("not installed"),
            "{e}"
        );
    }

    #[test]
    fn a_session_0_target_is_refused() {
        // PID 4 is the System process, in session 0.
        let e = console_capture(4).err().expect("refused").to_string();
        assert!(e.contains("session 0"), "{e}");
    }

    /// N4-COL-07: the console host keeps the reason of a refusal: a target that cannot be captured is
    /// `NotSupported`, and the capture's own refusal keeps its reason, here the `NotPresent` of a missing FrameTiming
    /// feature (the window's install hint), injected so that no PresentMon starts where the feature is installed;
    /// every refusal was `NotSupported` before.
    #[test]
    fn the_console_capture_keeps_the_reason_of_its_refusal() {
        let e = console_capture(u32::MAX - 3).err().expect("refused");
        assert!(
            matches!(
                e,
                ProviderError::Unavailable {
                    reason: ReasonCode::NotSupported,
                    ..
                }
            ),
            "{e}"
        );
        let not_installed = |_: &str| -> Result<Capture, ProviderError> {
            Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "PresentMon is not installed (FrameTiming feature; injected)".to_owned(),
            })
        };
        let e = console_capture_with(std::process::id(), not_installed)
            .err()
            .expect("not installed");
        assert!(
            matches!(
                e,
                ProviderError::Unavailable {
                    reason: ReasonCode::NotPresent,
                    ..
                }
            ),
            "{e}"
        );
    }

    /// #181: without `--frame-target` the console host still lists `presentmon`, with the reason the window words:
    /// not installed as on the service, or no target given.
    #[test]
    fn without_a_target_the_console_host_says_why_no_frames_are_captured() {
        let reason = |installed| match no_target_with(installed) {
            ProviderError::Unavailable { reason, .. } => reason,
            other => panic!("{other}"),
        };
        assert_eq!(
            (reason(false), reason(true)),
            (ReasonCode::NotPresent, ReasonCode::DisabledByConfig)
        );
    }

    #[test]
    fn the_capture_needs_the_installed_executable() {
        if installed_exe().is_some() {
            return; // FrameTiming installed on this machine: the refusal path cannot be observed.
        }
        let e = service_capture().err().expect("not installed");
        assert!(e.to_string().contains("FrameTiming feature"), "{e}");
        assert!(
            matches!(
                e,
                ProviderError::Unavailable {
                    reason: ReasonCode::NotPresent,
                    ..
                }
            ),
            "{e}"
        );
    }

    #[test]
    fn the_pipe_descriptor_names_only_the_current_account() {
        let sddl = pipe_sddl().expect("sddl");
        let me = perfy_win::token::process_user_sid().expect("me");
        assert_eq!(sddl, format!("O:{me}D:P(A;;FA;;;{me})"));
    }
}
