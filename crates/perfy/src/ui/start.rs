//! What `perfy.exe` shows when its window cannot start or stops on a failure (item 266, S-F13 of the 0.2.4
//! performance and stability audit; ui.md section 1.3).
//!
//! The Start menu starts `perfy.exe` without a console (DEC-98), so the line it writes on standard error is read by
//! nobody. When eframe returns an error or a panic unwinds out of it, the process writes that line and then shows a
//! Windows message box ([`show`], `perfy_win::dialog::error_box`) that says that the window could not start or
//! stopped, what the user can do, and the error as a technical detail. [`outcome`] decides both from how far the
//! window got ([`Stage`]) and how eframe's run ended ([`End`]); the tests check them without a box.
//!
//! The window has one renderer, eframe's glow (OpenGL) backend: the `wgpu` feature is off (ui.md section 8), so no
//! second renderer is tried.

use crate::ui::source_names::TECHNICAL_DETAIL;
use perfy_model::sanitize::{self, Redaction};
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The name of the Start-menu shortcut (`installer/perfy.wxs`), which the texts tell the user to open.
pub const SHORTCUT: &str = "Perfy";

/// The caption of the box.
pub const CAPTION: &str = "Perfy";

/// The most bytes of the technical detail in the box.
pub const MAX_DETAIL: usize = 300;

/// How far the window got before its run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// eframe was creating the window, its OpenGL context and its painter: the renderer.
    Renderer,
    /// The renderer had started and eframe was creating the application (which starts the data thread).
    Application,
    /// The application existed: the window was running.
    Running,
}

/// How eframe's run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The window was closed.
    Closed,
    /// eframe returned an error, in the words of [`reason`].
    Error(String),
    /// A panic unwound out of eframe: its message.
    Panic(String),
}

/// The message box of a window that could not start or stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub caption: &'static str,
    pub text: String,
}

/// Why `ui::run` returned other than by the user closing the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunError {
    /// The line for standard error, after "perfy: the window failed: ".
    pub message: String,
    /// The box to show: for a failure of the window's renderer or run, none for a refusal before eframe starts.
    pub notice: Option<Notice>,
}

impl From<String> for RunError {
    /// A refusal before eframe starts (the OpenGL library override, a release build's `--pipe`): standard error alone.
    fn from(message: String) -> Self {
        RunError {
            message,
            notice: None,
        }
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// eframe's error in short words: the part that failed and the error it carries. The other variants' texts add
/// nothing (`NoGlutinConfigs` writes out the whole configuration template it searched for).
pub fn reason(error: &eframe::Error) -> String {
    let text = match error {
        eframe::Error::AppCreation(e) => e.to_string(),
        eframe::Error::Winit(e) => format!("window: {e}"),
        eframe::Error::WinitEventLoop(e) => format!("window events: {e}"),
        eframe::Error::Glutin(e) => format!("OpenGL: {e}"),
        // glutin-winit's DisplayBuilder creates the window, the OpenGL display and the pixel format search; eframe
        // reports any of their errors this way.
        eframe::Error::NoGlutinConfigs(_, e) => format!("OpenGL setup: {e}"),
        // egui_glow writes "OpenGL: " itself.
        eframe::Error::OpenGL(e) => e.to_string(),
    };
    text.trim().to_owned()
}

/// Runs eframe's application creator `create` and records how far the window got in `stage`: eframe calls the creator
/// once the renderer has started, so [`Stage::Application`] while `create` runs and [`Stage::Running`] once it has
/// returned the application. An error or a panic of `create` leaves [`Stage::Application`].
pub fn creating<T, E>(
    stage: &std::cell::Cell<Stage>,
    create: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    stage.set(Stage::Application);
    let app = create()?;
    stage.set(Stage::Running);
    Ok(app)
}

/// Runs `run` (eframe's run) and says how it ended: a panic that unwinds out of it is caught here, so that the
/// window's failure gets its box instead of ending the process with the panic message on standard error alone.
pub fn run_guarded(run: impl FnOnce() -> Result<(), eframe::Error>) -> End {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(Ok(())) => End::Closed,
        Ok(Err(e)) => End::Error(reason(&e)),
        Err(payload) => End::Panic(panic_message(payload.as_ref())),
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned())
}

/// What `ui::run` returns once eframe's run ended at `stage` the way `end` says: success for a closed window, else
/// the line for standard error and the box ([`notice`]).
pub fn outcome(stage: Stage, end: End, redaction: &Redaction) -> Result<(), RunError> {
    let message = match end {
        End::Closed => return Ok(()),
        End::Error(reason) => reason,
        End::Panic(message) => format!("panic: {message}"),
    };
    Err(RunError {
        notice: Some(notice(stage, &message, redaction)),
        message,
    })
}

/// The box for a run that ended at `stage` on the failure `raw`: what happened, what the user can do, that the
/// service does not need the window, and `raw` as a technical detail ([`detail`]).
pub fn notice(stage: Stage, raw: &str, redaction: &Redaction) -> Notice {
    let driver = "the latest driver for your graphics card, from Windows Update or from the website of your PC's \
                  or graphics card's maker";
    let (what, todo) = match stage {
        Stage::Renderer => (
            "The Perfy window could not start, because its graphics (OpenGL) did not start.",
            format!("Install {driver}. Then open {SHORTCUT} again from the Start menu."),
        ),
        Stage::Application => (
            "The Perfy window could not start.",
            format!("Open {SHORTCUT} again from the Start menu."),
        ),
        Stage::Running => (
            "The Perfy window stopped.",
            format!(
                "Open {SHORTCUT} again from the Start menu. If the window stops again, install {driver}."
            ),
        ),
    };
    let service =
        "Perfy's service does not need the window: it will keep recording in the background.";
    let detail = detail(raw, redaction);
    Notice {
        caption: CAPTION,
        text: format!("{what}\n\n{todo}\n\n{service}\n\n{TECHNICAL_DETAIL}: {detail}"),
    }
}

/// `raw` as the box shows it: each Rust source location cut to its file name (winit writes `os error at <its source
/// file's full path>:<line>: <the system's message>`, under the build account's profile in a debug build), user
/// profile folders redacted, control characters escaped, at most [`MAX_DETAIL`] bytes.
pub fn detail(raw: &str, redaction: &Redaction) -> String {
    let cut: Vec<String> = raw
        .split(' ')
        .map(|word| {
            word.find(".rs:")
                .and_then(|at| word.split_at_checked(at))
                .map_or_else(
                    || word.to_owned(),
                    |(path, rest)| {
                        let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
                        format!("{file}{rest}")
                    },
                )
        })
        .collect();
    sanitize::redacted(&cut.join(" "), redaction, MAX_DETAIL)
}

/// Shows `notice` as an error message box and waits until the user closes it: `Ok(true)`. `Ok(false)` without a box
/// where nobody could see it (a window station without visible display surfaces, such as those of session 0, where
/// services and the programs they start run), so that the process never waits for ever on a box.
pub fn show(notice: &Notice) -> Result<bool, String> {
    perfy_win::dialog::error_box(notice.caption, &notice.text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Redacts `<drive>:\Users\<name>` folders only, as `Redaction::from_env` does without a profile elsewhere.
    fn redaction() -> Redaction {
        Redaction::new(None, &[])
    }

    fn text(stage: Stage, end: End) -> String {
        outcome(stage, end, &redaction())
            .unwrap_err()
            .notice
            .expect("a box")
            .text
    }

    #[test]
    fn a_closed_window_ends_without_a_line_or_a_box() {
        for stage in [Stage::Renderer, Stage::Application, Stage::Running] {
            assert_eq!(outcome(stage, End::Closed, &redaction()), Ok(()));
        }
    }

    /// The renderer did not start (the case of S-F13: Remote Desktop, a virtual machine, a driver without OpenGL 2):
    /// the box says so, names the graphics driver and the Start-menu shortcut, and that the service records on.
    #[test]
    fn a_renderer_that_did_not_start_names_the_graphics_driver() {
        assert_eq!(
            text(
                Stage::Renderer,
                End::Error("OpenGL: egui_glow requires opengl 2.0+.".to_owned())
            ),
            "The Perfy window could not start, because its graphics (OpenGL) did not start.\n\n\
             Install the latest driver for your graphics card, from Windows Update or from the website of your PC's \
             or graphics card's maker. Then open Perfy again from the Start menu.\n\n\
             Perfy's service does not need the window: it will keep recording in the background.\n\n\
             Technical detail: OpenGL: egui_glow requires opengl 2.0+."
        );
    }

    /// eframe 0.37 panics when the pixel-format search returns no format (`config_iterator.next().expect(..)` in its
    /// glow integration): a start failure of the renderer like an error.
    #[test]
    fn a_panic_while_the_renderer_starts_is_a_start_failure() {
        let failure = outcome(
            Stage::Renderer,
            End::Panic(
                "failed to find a matching configuration for creating glutin config".to_owned(),
            ),
            &redaction(),
        )
        .unwrap_err();
        assert_eq!(
            failure.message,
            "panic: failed to find a matching configuration for creating glutin config"
        );
        let text = failure.notice.expect("a box").text;
        assert!(
            text.starts_with(
                "The Perfy window could not start, because its graphics (OpenGL) did not start."
            ) && text.ends_with(
                "Technical detail: panic: failed to find a matching configuration for creating glutin config"
            ),
            "{text}"
        );
    }

    /// The renderer started and the application did not (its data thread): no graphics driver to blame.
    #[test]
    fn an_application_that_did_not_start_asks_to_try_again() {
        assert_eq!(
            text(
                Stage::Application,
                End::Error("cannot start the data thread: out of memory".to_owned())
            ),
            "The Perfy window could not start.\n\n\
             Open Perfy again from the Start menu.\n\n\
             Perfy's service does not need the window: it will keep recording in the background.\n\n\
             Technical detail: cannot start the data thread: out of memory"
        );
    }

    /// A failure while the window runs (a buffer swap that fails after a driver reset, a panic): open it again, and
    /// the driver if it stops again.
    #[test]
    fn a_window_that_stopped_asks_to_open_it_again() {
        assert_eq!(
            text(
                Stage::Running,
                End::Error("OpenGL: [7d0] The pixel format is invalid.".to_owned())
            ),
            "The Perfy window stopped.\n\n\
             Open Perfy again from the Start menu. If the window stops again, install the latest driver for your \
             graphics card, from Windows Update or from the website of your PC's or graphics card's maker.\n\n\
             Perfy's service does not need the window: it will keep recording in the background.\n\n\
             Technical detail: OpenGL: [7d0] The pixel format is invalid."
        );
    }

    /// winit's errors carry the full path of its source file: a debug build's lies under the build account's
    /// profile, a release build's under the remapped `%CARGO_HOME%` (xtask `remap`). The box keeps the file name,
    /// the line and the system's message, and no folder.
    #[test]
    fn the_detail_keeps_a_source_files_name_and_no_folder() {
        let registry = r"\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\winit-0.30.13\src\platform_impl\windows";
        let debug = format!(
            r"OpenGL setup: os error at C:\Users\Ann{registry}\window.rs:1234: Access is denied. (os error 5)"
        );
        let release = format!(
            r"window: os error at %CARGO_HOME%{}/window.rs:77: Access is denied. (os error 5)",
            &registry[7..]
        );
        assert_eq!(
            [detail(&debug, &redaction()), detail(&release, &redaction())],
            [
                "OpenGL setup: os error at window.rs:1234: Access is denied. (os error 5)",
                "window: os error at window.rs:77: Access is denied. (os error 5)"
            ]
        );
    }

    /// A profile folder outside a source location is redacted; one whose name has a space keeps no part of the
    /// path in front of the source file.
    #[test]
    fn the_detail_names_no_profile_folder() {
        let shown = [
            detail(
                r"window: cannot load C:\Users\Ann Lee\AppData\x.dll: denied",
                &redaction(),
            ),
            detail(
                r"window: os error at C:\Users\Ann Lee\.cargo\winit\src\window.rs:9: denied",
                &redaction(),
            ),
        ];
        assert_eq!(
            shown,
            [
                r"window: cannot load %USERPROFILE%\AppData\x.dll: denied",
                "window: os error at %USERPROFILE% window.rs:9: denied"
            ]
        );
    }

    /// The detail is one line of at most MAX_DETAIL bytes: line breaks and other controls of a driver's message are
    /// escaped, and a long message (a shader compiler's log) is cut with an ellipsis.
    #[test]
    fn the_detail_is_one_bounded_line() {
        let long = format!("OpenGL: shader log:\r\n{}", "x".repeat(2_000));
        let shown = detail(&long, &redaction());
        assert!(
            shown.len() <= MAX_DETAIL
                && shown.ends_with(sanitize::ELLIPSIS)
                && shown.starts_with(r"OpenGL: shader log:\u{d}\u{a}xxx")
                && !shown.chars().any(char::is_control),
            "{shown}"
        );
    }

    #[test]
    fn the_reasons_name_the_part_that_failed() {
        let painter = eframe::Error::OpenGL(eframe::egui_glow::PainterError::from(
            "egui_glow requires opengl 2.0+. ".to_owned(),
        ));
        let app = eframe::Error::AppCreation("cannot start the data thread: denied".into());
        assert_eq!(
            [reason(&painter), reason(&app)],
            [
                "OpenGL: egui_glow requires opengl 2.0+.",
                "cannot start the data thread: denied"
            ]
        );
    }

    /// How far the window got follows eframe's call of the application creator: the application while it runs and
    /// after its error or panic (the window could not start), running once it returned the application (the window
    /// stopped).
    #[test]
    fn the_stage_follows_the_application_creator() {
        use std::cell::Cell;
        let (failed, panicked, created) = (
            Cell::new(Stage::Renderer),
            Cell::new(Stage::Renderer),
            Cell::new(Stage::Renderer),
        );
        let results = [
            creating(&failed, || Err("cannot start the data thread".to_owned())),
            creating(&created, || Ok(())),
        ];
        let end = run_guarded(|| creating(&panicked, || panic!("in App::new")));
        assert_eq!(
            ([failed.get(), panicked.get(), created.get()], results, end),
            (
                [Stage::Application, Stage::Application, Stage::Running],
                [Err("cannot start the data thread".to_owned()), Ok(())],
                End::Panic("in App::new".to_owned())
            )
        );
    }

    /// The run's three ends: a closed window, an error and a panic, which is caught.
    #[test]
    fn the_guarded_run_reports_a_closed_window_an_error_and_a_panic() {
        let ends = [
            run_guarded(|| Ok(())),
            run_guarded(|| {
                Err(eframe::Error::AppCreation(
                    "cannot start the data thread: denied".into(),
                ))
            }),
            run_guarded(|| panic!("swap failed")),
            run_guarded(|| std::panic::panic_any(7_u8)),
        ];
        assert_eq!(
            ends,
            [
                End::Closed,
                End::Error("cannot start the data thread: denied".to_owned()),
                End::Panic("swap failed".to_owned()),
                End::Panic("no message".to_owned()),
            ]
        );
    }

    /// A refusal before eframe starts is a line on standard error without a box: `tests/cli.rs` runs the binary into
    /// the OpenGL library override's refusal, which a box would keep waiting.
    #[test]
    fn a_refusal_before_eframe_has_no_box() {
        let refusal =
            RunError::from("GLUTIN_WGL_OPENGL_DLL is set; remove it to open the window".to_owned());
        assert_eq!(refusal.notice, None);
    }

    /// The texts send the user to the Start menu's Perfy: the installer's shortcut has that name.
    #[test]
    fn the_texts_name_the_installers_start_menu_shortcut() {
        let wxs = include_str!("../../../../installer/perfy.wxs");
        assert!(
            wxs.contains(&format!(
                "<Shortcut Id=\"PerfyStartMenu\" Name=\"{SHORTCUT}\""
            )),
            "the Start-menu shortcut of installer/perfy.wxs"
        );
        for stage in [Stage::Renderer, Stage::Application, Stage::Running] {
            let text = notice(stage, "x", &redaction()).text;
            assert!(
                text.to_lowercase().contains(&format!(
                    "open {} again from the start menu",
                    SHORTCUT.to_lowercase()
                )),
                "{text}"
            );
        }
    }
}
