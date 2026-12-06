//! The Hardware support card's report (HW-REPORT-BUTTON, decided 2026-10-15; DEC-248, HRS-1): the hardware report,
//! the text `perfy report --hardware` writes ([`crate::cli::hwreport`]), built from the answers the window holds
//! (the last status, diagnostics, catalogue and inventory, and its local checks of the vendor runtimes), redacted.
//! The card never writes or copies the advice report: that one names the PC's programs, and its redaction does not
//! cover them.
//!
//! "Save the report" renders the text on a worker thread and writes it into the user's Documents folder as a new
//! file `perfy-hardware-report-<local date>-<time>.md`; a taken name gets `-2`, `-3`, ... and no file is ever
//! overwritten ([`perfy_win::outfile::write_new`]). The card then names the file and offers to show it in Explorer.
//! "Copy the report" ([`copy`]) puts the same text on the clipboard. The copyable command that "Save the report"
//! replaced failed in PowerShell (a quoted path needs `&` there) and needed Perfy's folder, which is not on PATH.

use crate::cli::hwreport::{Answers, windows_version};
use crate::cli::redact::Redactor;
use crate::ui::app::App;
use crate::ui::tz::{TimeZone, civil};
use perfy_model::time::Timestamp;
use perfy_win::outfile::OutFileError;
use std::sync::{Arc, Mutex};

/// The button.
pub const SAVE_REPORT: &str = "Save the report";

/// The button that shows the saved file in Explorer.
pub const OPEN_FOLDER: &str = "Open the folder";

/// The accessible name of the state line under the button.
pub const STATUS_NAME: &str = "Report status";

/// The state line while the report is built.
pub const WRITING: &str = "Writing the report";

/// The state line without a connection.
pub const NOT_CONNECTED: &str = "Not saved: the service is not connected, and the report is built from its answers. \
                                 Try again when the top bar reads \"Service running\".";

/// The state line when the report could not be built.
pub const NOT_BUILT: &str = "Not saved: the report could not be built.";

/// How many names are tried before the report gives up (`-2` to `-99`).
const MAX_NAMES: u32 = 99;

/// The longest report that "Copy the report" copies, in characters: a GitHub issue's text holds 65,536, and the
/// rest of the form needs room.
pub const COPY_LIMIT: usize = 60_000;

/// A report written to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedReport {
    /// The full path, for Explorer.
    pub path: String,
    /// What the card shows: "Documents\perfy-hardware-report-2026-10-15-220412.md" (no user folder on the screen).
    pub shown: String,
}

/// The text a worker thread builds, taken once by [`poll`]; `Err` when the worker failed.
#[derive(Debug, Clone, Default)]
pub struct Pending(Arc<Mutex<Option<Result<String, String>>>>);

impl Pending {
    fn set(&self, text: Result<String, String>) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(text);
    }

    fn take(&self) -> Option<Result<String, String>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

impl PartialEq for Pending {
    fn eq(&self, other: &Pending) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The state of the button.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum ReportSave {
    #[default]
    Idle,
    /// The click started a worker that builds the report; it is written when the worker is done.
    Waiting {
        text: Pending,
    },
    Saved(SavedReport),
    /// Why nothing was saved, in words.
    Failed(String),
}

/// The file name of a report written at `now`, without its extension: `perfy-hardware-report-2026-10-15-220412`,
/// in local time.
pub fn file_base(zone: &TimeZone, now: Timestamp) -> String {
    let c = civil(zone.to_local_us(now.micros()));
    format!(
        "perfy-hardware-report-{:04}-{:02}-{:02}-{:02}{:02}{:02}",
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

/// The user's Documents folder as Windows knows it (`perfy_win::helper::documents_folder`; item 447: it was
/// `%USERPROFILE%\Documents`, which does not exist once OneDrive's folder backup has moved Documents), else
/// `%USERPROFILE%\Documents`; refused when it lies in Program Files, ProgramData or the Windows folder (a window
/// started as a service account) or does not exist. The Windows folder is the one the system names
/// (`GetSystemWindowsDirectoryW`), not the `SystemRoot` variable (BC-74, N4-PRIV-03). The error names no user folder.
pub fn documents_dir() -> Result<String, String> {
    let dir = local_documents(
        perfy_win::helper::documents_folder().ok(),
        std::env::var("USERPROFILE").ok(),
        &|d| perfy_win::netpath::check(d).is_ok(),
        &|d| std::path::Path::new(d).is_dir(),
    )?;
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

/// The Documents folder to write to, before it is touched: the one Windows knows when it is a local drive path,
/// else `<profile>\Documents` when that is local; never a network path (security review of item 447, F1: a
/// Documents folder redirected to a share was probed before any network-path check, BC-74). A known folder that
/// is local but missing also falls back. `local` is `netpath::check`, `exists` a folder test made on local paths
/// only. Pure.
fn local_documents(
    known: Option<String>,
    profile: Option<String>,
    local: &dyn Fn(&str) -> bool,
    exists: &dyn Fn(&str) -> bool,
) -> Result<String, String> {
    if let Some(k) = known.filter(|k| local(k) && exists(k)) {
        return Ok(k);
    }
    let profile = profile
        .ok_or_else(|| "the user folder is not known (USERPROFILE is not set)".to_owned())?;
    let fallback = format!("{}\\Documents", profile.trim_end_matches('\\'));
    if local(&fallback) {
        Ok(fallback)
    } else {
        Err("the Documents folder is not on a local drive; Perfy writes the report to a local folder only".to_owned())
    }
}

/// What an answer the window has not received yet says in the report.
pub const NO_ANSWER: &str = "the window has no answer from the service yet";

/// The hardware sensor series of the window's model with their values over the last 10 minutes, from the model's own
/// 15-minute ring of every series (DEC-248, HRS-2): no request to the service. Not read while the window holds no
/// catalogue or no sample yet.
pub fn window_readings(
    model: &crate::ui::model::Model,
) -> Result<Vec<crate::cli::hwreadings::SeriesReading>, String> {
    if model.series.is_empty() {
        return Err(NO_ANSWER.to_owned());
    }
    let now = model
        .latest_tick
        .ok_or_else(|| "the window has no sample yet".to_owned())?;
    Ok(crate::cli::hwreadings::from_model(model, now))
}

/// The answers the window holds, as the hardware report reads them: the last status, diagnostics, catalogue and
/// inventory of the model, the AMD and NVIDIA runtimes of its local checks (`None` until they ran), the Windows
/// version. An answer the window has not received is said as such, in words.
pub fn answers(app: &App) -> Answers {
    let model = &app.model;
    Answers {
        status: model
            .status
            .as_ref()
            .cloned()
            .ok_or_else(|| NO_ANSWER.to_owned()),
        diagnostics: model
            .diagnostics
            .clone()
            .ok_or_else(|| NO_ANSWER.to_owned()),
        series: Ok(model.series.values().map(|i| i.desc.clone()).collect()),
        inventory: model
            .inventory
            .as_ref()
            .cloned()
            .ok_or_else(|| NO_ANSWER.to_owned()),
        runtimes: app.local_facts.as_ref().map(|f| f.runtimes.clone()),
        nvml: app.local_facts.as_ref().map(|f| f.nvml.clone()),
        windows: windows_version(),
        connected: model.is_connected(),
        readings: window_readings(model),
        files: app.local_facts.as_ref().and_then(|f| f.hw.files.clone()),
        chips: app.local_facts.as_ref().and_then(|f| f.hw.chips.clone()),
    }
}

/// The hardware report of the window's answers, redacted: what `perfy report --hardware` writes for them.
fn render(answers: &Answers, generated: Timestamp) -> String {
    let redactor = Redactor::from_env();
    answers.render(
        generated,
        &perfy_model::build::version_text(),
        Some(&redactor),
    )
}

/// What "Copy the report" did, for the line under the button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Copied {
    /// The report of this many characters is on the clipboard.
    Done(usize),
    /// The report has this many characters, more than [`COPY_LIMIT`]: nothing was copied.
    TooLong(usize),
}

/// The click on "Copy the report": the hardware report, redacted, on the clipboard unless it is longer than
/// [`COPY_LIMIT`] characters (an issue's text is limited), in which case nothing is copied.
pub fn copy(app: &App, ctx: &egui::Context) -> Copied {
    let text = render(&answers(app), app.clock.now_utc());
    let chars = text.chars().count();
    if chars > COPY_LIMIT {
        return Copied::TooLong(chars);
    }
    ctx.copy_text(text);
    Copied::Done(chars)
}

/// The click on [`SAVE_REPORT`]: builds the report on a worker thread (the window keeps drawing) and waits for it.
pub fn start(app: &mut App, ctx: &egui::Context) {
    if !app.model.is_connected() {
        app.report = ReportSave::Failed(NOT_CONNECTED.to_owned());
        return;
    }
    let generated = app.clock.now_utc();
    let answers = answers(app);
    let text = Pending::default();
    let (worker, repaint) = (text.clone(), ctx.clone());
    let spawned = std::thread::Builder::new()
        .name("perfy-hardware-report".to_owned())
        .spawn(move || {
            let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render(&answers, generated)
            }))
            .map_err(|_| NOT_BUILT.to_owned());
            worker.set(built);
            repaint.request_repaint();
        });
    if spawned.is_err() {
        // No thread: build it here rather than not at all.
        text.set(Ok(render(&self::answers(app), generated)));
    }
    app.report = ReportSave::Waiting { text };
    poll(app);
}

/// Called once per frame by the shell: writes the report once the worker built it.
pub fn poll(app: &mut App) {
    let ReportSave::Waiting { text } = app.report.clone() else {
        return;
    };
    match text.take() {
        None => {}
        Some(Ok(text)) => app.report = save(app, &text),
        Some(Err(why)) => app.report = ReportSave::Failed(why),
    }
}

/// Writes the report `text` ([`crate::ui::local::Local`]).
fn save(app: &mut App, text: &str) -> ReportSave {
    let base = file_base(&app.zone, app.clock.now_utc());
    match app.local.save_report(&base, text) {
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

    /// Security review of item 447 (F1): the Documents folder Windows knows is used when it is local; one redirected
    /// to a network share falls back to the profile's Documents when that is local, and is refused otherwise; no
    /// network path is returned.
    #[test]
    fn the_documents_folder_is_never_a_network_path() {
        let local = |d: &str| !d.starts_with(r"\\") && !d.starts_with("Z:");
        let exists = |d: &str| !d.contains("Missing");
        let docs = |known: Option<&str>, profile: Option<&str>| {
            local_documents(
                known.map(str::to_owned),
                profile.map(str::to_owned),
                &local,
                &exists,
            )
        };
        // Follow-up of review R447: a known folder that is local but missing falls back to the profile's.
        assert_eq!(
            docs(Some(r"C:\Users\u\Missing\Documents"), Some(r"C:\Users\u")),
            Ok(r"C:\Users\u\Documents".to_owned())
        );
        assert_eq!(
            docs(Some(r"C:\Users\u\OneDrive\Documents"), Some(r"C:\Users\u")),
            Ok(r"C:\Users\u\OneDrive\Documents".to_owned())
        );
        assert_eq!(
            docs(Some(r"\\server\users\u\Documents"), Some(r"C:\Users\u\")),
            Ok(r"C:\Users\u\Documents".to_owned())
        );
        assert_eq!(
            docs(None, Some(r"C:\Users\u")),
            Ok(r"C:\Users\u\Documents".to_owned())
        );
        assert!(docs(Some(r"\\server\users\u\Documents"), Some(r"Z:\u")).is_err());
        assert!(docs(None, None).is_err());
    }

    /// The name is the local date and time, to the second.
    #[test]
    fn the_name_is_the_local_date_and_time() {
        let zone = TimeZone::by_windows_name("W. Europe Standard Time");
        // 2026-10-15T20:04:12Z is 22:04:12 in Berlin (summer time).
        let t = Timestamp::from_secs(1_792_094_652);
        assert_eq!(
            file_base(&zone, t),
            "perfy-hardware-report-2026-10-15-220412"
        );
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
