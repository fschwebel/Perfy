//! "Save the report" on the Hardware support card (HW-REPORT-BUTTON, decided 2026-10-15): the window writes the
//! same redacted Markdown report as `perfy report` ([`crate::cli::report::render`]) from the service's `Advice`
//! answer (asked over the window's session, off the UI thread, with its time-outs) and the last `Status`, into the
//! user's Documents folder as a new file `perfy-report-<local date>-<time>.md`; a taken name gets `-2`, `-3`, ...
//! and no file is ever overwritten ([`perfy_win::outfile::write_new`]). The card then names the file and offers to
//! show it in Explorer. The copyable command it replaces failed in PowerShell (a quoted path needs `&` there) and
//! needed Perfy's folder, which is not on PATH.

use crate::cli::redact::Redactor;
use crate::cli::report::{PREPARING_WAIT, ReportInput, render};
use crate::ui::app::App;
use crate::ui::tz::{TimeZone, civil};
use perfy_model::time::Timestamp;
use perfy_win::outfile::OutFileError;

/// The button.
pub const SAVE_REPORT: &str = "Save the report";

/// The button that shows the saved file in Explorer.
pub const OPEN_FOLDER: &str = "Open the folder";

/// The accessible name of the state line under the button.
pub const STATUS_NAME: &str = "Report status";

/// The state line while the service's advice is on its way.
pub const WRITING: &str = "Writing the report: waiting for the service's advice";

/// The state line without a connection.
pub const NOT_CONNECTED: &str = "Not saved: the service is not connected, and the report is built from its advice \
                                 and status. Try again when the top bar reads \"Service running\".";

/// The state line when the service keeps preparing its first advice.
pub const STILL_PREPARING: &str =
    "Not saved: the service is still preparing its advice. Try again in a minute.";

/// How many names are tried before the report gives up (`-2` to `-99`).
const MAX_NAMES: u32 = 99;

/// A report written to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedReport {
    /// The full path, for Explorer.
    pub path: String,
    /// What the card shows: "Documents\perfy-report-2026-10-15-220412.md" (no user folder on the screen).
    pub shown: String,
}

/// The state of the button.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum ReportSave {
    #[default]
    Idle,
    /// The click asked the service for its advice at `since` (UI clock); the report is written when it comes.
    Waiting {
        since: Timestamp,
    },
    Saved(SavedReport),
    /// Why nothing was saved, in words.
    Failed(String),
}

/// The file name of a report written at `now`, without its extension: `perfy-report-2026-10-15-220412`, in local
/// time.
pub fn file_base(zone: &TimeZone, now: Timestamp) -> String {
    let c = civil(zone.to_local_us(now.micros()));
    format!(
        "perfy-report-{:04}-{:02}-{:02}-{:02}{:02}{:02}",
        c.year, c.month, c.day, c.hour, c.minute, c.second
    )
}

/// The `n`-th name tried for `base` (from 1): `base.md`, then `base-2.md`, `base-3.md`, ...
pub fn file_name(base: &str, n: u32) -> String {
    if n <= 1 {
        format!("{base}.md")
    } else {
        format!("{base}-{n}.md")
    }
}

/// Writes a new file in `dir` through `write` (which must refuse an existing name with
/// [`OutFileError::AlreadyExists`]): the first free name of [`file_name`]. Returns the path and the file name; an
/// error other than a taken name stops at once, in words.
pub fn save_new(
    dir: &str,
    base: &str,
    mut write: impl FnMut(&str) -> Result<(), OutFileError>,
) -> Result<(String, String), String> {
    for n in 1..=MAX_NAMES {
        let name = file_name(base, n);
        let path = format!("{}\\{name}", dir.trim_end_matches('\\'));
        match write(&path) {
            Ok(()) => return Ok((path, name)),
            Err(OutFileError::AlreadyExists) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(format!(
        "{} names for the report are taken already",
        MAX_NAMES
    ))
}

/// The user's Documents folder: `%USERPROFILE%\Documents` (perfy-win has no known-folder lookup), refused when it
/// lies in Program Files, ProgramData or the Windows folder (a window started as a service account) or does not
/// exist. The Windows folder is the one the system names (`GetSystemWindowsDirectoryW`), not the `SystemRoot`
/// variable (BC-74, N4-PRIV-03). The error names no user folder.
pub fn documents_dir() -> Result<String, String> {
    let profile = std::env::var("USERPROFILE")
        .map_err(|_| "the user folder is not known (USERPROFILE is not set)".to_owned())?;
    let dir = format!("{}\\Documents", profile.trim_end_matches('\\'));
    let lower = dir.to_ascii_lowercase();
    let folders = [
        ("ProgramFiles", std::env::var("ProgramFiles").ok()),
        ("ProgramFiles(x86)", std::env::var("ProgramFiles(x86)").ok()),
        ("ProgramData", std::env::var("ProgramData").ok()),
        ("the Windows folder", perfy_win::oscheck::system_root().ok()),
    ];
    for (name, folder) in folders {
        if let Some(system) = folder
            && !system.is_empty()
            && lower.starts_with(&system.trim_end_matches('\\').to_ascii_lowercase())
        {
            return Err(format!(
                "this window's Documents folder is inside {name}: open Perfy as the signed-in user"
            ));
        }
    }
    if !std::path::Path::new(&dir).is_dir() {
        return Err("there is no Documents folder in the user folder".to_owned());
    }
    Ok(dir)
}

/// The click on [`SAVE_REPORT`]: asks the service for its advice (unless a request is in flight) and waits for it.
pub fn start(app: &mut App) {
    if !app.model.is_connected() {
        app.report = ReportSave::Failed(NOT_CONNECTED.to_owned());
        return;
    }
    if !app.advice.is_pending() {
        crate::ui::pages::advice::request(app);
    }
    app.report = ReportSave::Waiting {
        since: app.clock.now_utc(),
    };
    poll(app);
}

/// Called once per frame by the shell: writes the report once the advice answered, or says why it cannot.
pub fn poll(app: &mut App) {
    let ReportSave::Waiting { since } = app.report else {
        return;
    };
    if !app.model.is_connected() {
        app.report = ReportSave::Failed(NOT_CONNECTED.to_owned());
        return;
    }
    if app.advice.is_pending() {
        return;
    }
    if app.advice.is_preparing() {
        // The shell asks again while the service prepares (ADVICE-BG), within `perfy report`'s own wait.
        let waited = app.clock.now_utc().micros_since(since);
        if waited > i64::try_from(PREPARING_WAIT.as_micros()).unwrap_or(i64::MAX) {
            app.report = ReportSave::Failed(STILL_PREPARING.to_owned());
        }
        return;
    }
    match &app.advice.data {
        Some(Ok(reply)) => {
            let reply = reply.clone();
            app.report = save(app, &reply);
        }
        Some(Err(e)) => {
            app.report = ReportSave::Failed(format!(
                "Not saved: the service gave no advice: {}",
                e.cause_text()
            ));
        }
        None => crate::ui::pages::advice::request(app),
    }
}

/// Renders the redacted report from `advice` and the last status and writes it ([`crate::ui::local::Local`]).
fn save(app: &mut App, advice: &perfy_wire::advice::AdviceReply) -> ReportSave {
    let now = app.clock.now_utc();
    let redactor = Redactor::from_env();
    let text = render(&ReportInput {
        advice,
        status: app.model.status.as_ref(),
        inventory: app.model.inventory.as_ref().and_then(Option::as_ref),
        generated: now,
        version: &perfy_model::build::version_text(),
        redactor: Some(&redactor),
        declines: &app.view.advice_declined,
    });
    let base = file_base(&app.zone, now);
    match app.local.save_report(&base, &text) {
        Ok(saved) => ReportSave::Saved(saved),
        Err(e) => ReportSave::Failed(format!("Not saved: {e}")),
    }
}

/// The click on [`OPEN_FOLDER`]: Explorer on the report's folder with the file selected; a failure is said instead.
pub fn show(app: &mut App, saved: &SavedReport) {
    if let Err(e) = app.local.show_in_folder(&saved.path) {
        app.report = ReportSave::Failed(format!("The folder was not opened: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name is the local date and time, to the second.
    #[test]
    fn the_name_is_the_local_date_and_time() {
        let zone = TimeZone::by_windows_name("W. Europe Standard Time");
        // 2026-10-15T20:04:12Z is 22:04:12 in Berlin (summer time).
        let t = Timestamp::from_secs(1_792_094_652);
        assert_eq!(file_base(&zone, t), "perfy-report-2026-10-15-220412");
        assert_eq!(file_name("perfy-report-x", 1), "perfy-report-x.md");
        assert_eq!(file_name("perfy-report-x", 3), "perfy-report-x-3.md");
    }

    /// No overwrite: a taken name moves to the next one; another error stops at once.
    #[test]
    fn a_taken_name_moves_to_the_next_and_nothing_is_overwritten() {
        let taken = ["D:\\Docs\\r.md", "D:\\Docs\\r-2.md"];
        let mut tried = Vec::new();
        let got = save_new("D:\\Docs\\", "r", |p| {
            tried.push(p.to_owned());
            if taken.contains(&p) {
                Err(OutFileError::AlreadyExists)
            } else {
                Ok(())
            }
        });
        assert_eq!(
            got,
            Ok(("D:\\Docs\\r-3.md".to_owned(), "r-3.md".to_owned()))
        );
        assert_eq!(
            tried,
            ["D:\\Docs\\r.md", "D:\\Docs\\r-2.md", "D:\\Docs\\r-3.md"]
        );
        let refused = save_new("D:\\Docs", "r", |_| {
            Err(OutFileError::InvalidPath("not a local drive path"))
        });
        assert_eq!(
            refused,
            Err("invalid output path: not a local drive path".to_owned())
        );
        let full = save_new("D:\\Docs", "r", |_| Err(OutFileError::AlreadyExists));
        assert!(full.is_err());
    }

    /// The real file system: two saves of one name give two files, the first one untouched.
    #[test]
    fn os_two_saves_of_one_name_give_two_files() {
        let dir = std::env::temp_dir().join(format!("perfy-test-report-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir_text = dir.to_str().unwrap().to_owned();
        let write =
            |text: &'static str| move |p: &str| perfy_win::outfile::write_new(p, text.as_bytes());
        let (first, _) = save_new(&dir_text, "r", write("one")).unwrap();
        let (second, name) = save_new(&dir_text, "r", write("two")).unwrap();
        assert_eq!(name, "r-2.md");
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "two");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
