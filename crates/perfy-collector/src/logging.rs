//! Logging of the collector ([`perfy_model::log`], architecture.md §4 "Logs").
//!
//! - The console host logs to `<data-dir>\logs\perfy-collector-<YYYYMMDD>-<nn>.log` (daily files, at most
//!   `log::MAX_FILE_BYTES` each, `log::MAX_FILES` kept) and shows warnings and errors on standard error. The
//!   service logs to `C:\ProgramData\Perfy\logs` ([`attach_dir`] without creating it, M3b.2; files opened without
//!   following reparse points, M3b.6).
//! - Records are redacted with the data directory (`<data>`) and the user-profile folders (`%USERPROFILE%`), and
//!   sanitized: provider, device, process and store text cannot forge a line.
//! - The level comes from `[log] level` and follows a reload.
//! - The Windows event log: the console host has none (it never registers event sources); the service reports
//!   start, stop, fatal and configuration errors through `perfy_model::log::EventLog` with `ReportEventW`
//!   ([`attach_event_log`], M3b.6) when the installer registered the `Perfy` source with the installed
//!   executable as its message file; otherwise the events stay in the file log only.
//! - A panic is logged (as an error with its location) before the default hook runs.

use perfy_collect::schedule::StdClock;
use perfy_model::log::{self, Level, Logger, RateLimit, RotatingFile, Stderr};
use perfy_model::sanitize::Redaction;
use std::path::Path;
use std::sync::Arc;

/// Folder of the log files, next to the database.
pub const LOG_DIR: &str = "logs";
/// File name prefix of the collector's log files.
pub const FILE_PREFIX: &str = "perfy-collector";

/// The console host's logger before the data directory is opened: warnings and errors on standard error, records
/// kept for the log file; `data_dir` is redacted as `<data>`.
pub fn console(data_dir: &Path) -> Arc<Logger> {
    let log = Arc::new(Logger::new(
        Level::Info,
        Arc::new(StdClock::new()),
        Redaction::from_env(Some(data_dir)),
        RateLimit::default(),
    ));
    log.add_target(Box::new(Stderr), Level::Warn, false);
    log
}

/// The service's logger before its log folder is attached: no console, records kept for the log file; the data
/// directory is redacted as `<data>`.
pub fn service(data_dir: &Path) -> Arc<Logger> {
    Arc::new(Logger::new(
        Level::Info,
        Arc::new(StdClock::new()),
        Redaction::from_env(Some(data_dir)),
        RateLimit::default(),
    ))
}

/// A logger without targets (tests and tools).
#[cfg(test)]
pub fn null() -> Arc<Logger> {
    Arc::new(Logger::new(
        Level::Error,
        Arc::new(StdClock::new()),
        Redaction::none(),
        RateLimit::default(),
    ))
}

/// Adds the log files in `<folder of db>\logs` (created if missing) to `log`, starting with the records kept so
/// far. Returns the folder.
#[cfg(test)]
pub fn attach_files(log: &Logger, db_path: &Path) -> Result<std::path::PathBuf, String> {
    let dir = db_path.with_file_name(LOG_DIR);
    attach_dir(log, &dir, true).map(|()| dir)
}

/// Adds the log files in `dir` to `log`, starting with the records kept so far.
///
/// With `create` (the console host) a missing folder is created and files are opened plainly. Without it (the
/// service, whose folder comes from the installer and was verified at start) the folder must exist and not be a
/// reparse point, and each file is opened without following reparse points, refusing a second link
/// ([`no_follow_open`], TM-41): a planted junction or hard link makes that record fail, never redirects it.
pub fn attach_dir(log: &Logger, dir: &Path, create: bool) -> Result<(), String> {
    if create {
        match std::fs::create_dir(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir() => {}
            Err(e) => {
                return Err(format!(
                    "the log folder {} cannot be created: {e}",
                    dir.display()
                ));
            }
        }
        let files = RotatingFile::new(dir, FILE_PREFIX, log::MAX_FILE_BYTES, log::MAX_FILES);
        log.add_target(Box::new(files), Level::Debug, true);
        return Ok(());
    }
    let text = dir
        .to_str()
        .ok_or_else(|| format!("the log folder {} is not valid Unicode", dir.display()))?;
    match perfy_win::fsobj::open_dir(text) {
        Ok(_) => {}
        Err(perfy_win::vendor::Refusal::Os(e))
            if e.code().is_some_and(|(_, c)| c == 2 || c == 3) =>
        {
            return Err(format!("the log folder {} does not exist", dir.display()));
        }
        Err(e) => return Err(format!("the log folder {}: {e}", dir.display())),
    }
    let files = RotatingFile::new(dir, FILE_PREFIX, log::MAX_FILE_BYTES, log::MAX_FILES)
        .with_opener(no_follow_open);
    log.add_target(Box::new(files), Level::Debug, true);
    Ok(())
}

/// Opens a log file of the service: created if missing, appended, never through a reparse point or a second
/// link (`perfy_win::outfile::open_append`).
pub fn no_follow_open(path: &Path) -> std::io::Result<std::fs::File> {
    let text = path
        .to_str()
        .ok_or_else(|| std::io::Error::other("the log path is not valid Unicode"))?;
    perfy_win::outfile::open_append(text).map_err(|e| std::io::Error::other(e.to_string()))
}

/// The `Perfy` event source as the logger's event-log layer.
pub struct WinEventLog(perfy_win::eventlog::EventSource);

/// The event type and id of a level: errors 3, warnings 2, information (and debug) 1. The text carries the key.
pub fn event_kind(level: Level) -> (perfy_win::eventlog::Kind, u32) {
    use perfy_win::eventlog::Kind;
    match level {
        Level::Error => (Kind::Error, 3),
        Level::Warn => (Kind::Warning, 2),
        Level::Info | Level::Debug => (Kind::Information, 1),
    }
}

impl perfy_model::log::EventLog for WinEventLog {
    fn report(&self, level: Level, key: &str, message: &str) {
        let (kind, id) = event_kind(level);
        // A failed report cannot be reported anywhere but the file log, which has the record already.
        let _ = self.0.report(kind, id, &format!("{key}: {message}"));
    }
}

/// Attaches the event source `source` to `log` if the installer registered it with `message_file` as its message
/// file; otherwise logs why and leaves the events in the file log only (fail closed). Returns whether it was
/// attached.
pub fn attach_event_log(log: &Logger, source: &str, message_file: &str) -> bool {
    match perfy_win::eventlog::EventSource::open(source, message_file) {
        Ok(s) => {
            log.set_event_log(Arc::new(WinEventLog(s)));
            true
        }
        Err(e) => {
            log.warn(
                "eventlog",
                &format!("event source {source} not used: {e}; events go to the log file only"),
            );
            false
        }
    }
}

/// The log key of a panic at `file`:`line`: one rate-limit bucket per location (R28-F05), so that a panic that
/// repeats (a contained sink or provider panic) cannot hide the records of other panics.
pub fn panic_key(file: &str, line: u32) -> String {
    let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
    let name = name.strip_suffix(".rs").unwrap_or(name);
    format!("panic.{name}.{line}")
}

/// Logs panics (message and location) to `log`, then runs the previous hook.
pub fn install_panic_hook(log: Arc<Logger>) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let key = info
            .location()
            .map_or_else(|| "panic".to_owned(), |l| panic_key(l.file(), l.line()));
        // The panicking thread may hold the logger: then the default hook alone reports the panic.
        log.try_event(Level::Error, &key, &info.to_string());
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::TestDir;

    #[test]
    fn each_panic_location_has_its_own_log_key() {
        assert_eq!(
            [
                panic_key(r"crates\perfy-collect\src\runtime.rs", 12),
                panic_key("crates/perfy-collector/src/analytics.rs", 7),
                panic_key("lib.rs", 1),
            ],
            ["panic.runtime.12", "panic.analytics.7", "panic.lib.1"]
        );
    }

    /// The console logger writes redacted records to the data directory's log folder, including the records
    /// logged before the folder was attached.
    #[test]
    fn records_reach_the_log_folder_redacted() {
        let dir = TestDir::new("logging-files");
        let data = dir.join("data");
        std::fs::create_dir(&data).expect("data");
        let log = console(&data);
        log.info("host", "before the file");
        let folder = attach_files(&log, &data.join("perfy.db")).expect("attach");
        log.warn(
            "store",
            &format!("cannot write {}", data.join("perfy.db").display()),
        );
        let names: Vec<_> = std::fs::read_dir(&folder)
            .expect("folder")
            .map(|e| e.expect("entry").file_name().into_string().expect("name"))
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(names[0].starts_with("perfy-collector-") && names[0].ends_with("-00.log"));
        let text = std::fs::read_to_string(folder.join(&names[0])).expect("read");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].ends_with("INFO  host: before the file"), "{text}");
        assert!(
            lines[1].ends_with(r"WARN  store: cannot write <data>\perfy.db"),
            "{text}"
        );
        // A second attach (a restart) appends to the same file.
        let again = console(&data);
        attach_files(&again, &data.join("perfy.db")).expect("attach again");
        again.info("host", "restarted");
        let text = std::fs::read_to_string(folder.join(&names[0])).expect("read");
        assert_eq!(text.lines().count(), 3, "{text}");
    }

    /// The service never creates its log folder: the installer does.
    #[test]
    fn a_missing_service_log_folder_is_reported_not_created() {
        let dir = TestDir::new("logging-service-missing");
        let logs = dir.join(LOG_DIR);
        let e = attach_dir(&null(), &logs, false).expect_err("missing");
        assert!(e.contains("does not exist"), "{e}");
        assert!(!logs.exists());
        std::fs::create_dir(&logs).expect("logs");
        attach_dir(&null(), &logs, false).expect("existing folder");
    }

    /// TM-41: the service's log folder may not be a junction, and a hard link planted under the day's file name
    /// makes the record fail without touching the link's target.
    #[test]
    fn the_service_log_never_follows_links() {
        let dir = TestDir::new("logging-service-links");
        let target = dir.join("elsewhere");
        std::fs::create_dir(&target).expect("target");
        let junction = dir.join("logs-link");
        let system = std::env::var_os("SystemRoot").expect("SystemRoot is set");
        let cmd = Path::new(&system).join("System32").join("cmd.exe");
        let status = std::process::Command::new(cmd)
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("mklink");
        assert!(status.success());
        let e = attach_dir(&null(), &junction, false).expect_err("junction");
        assert!(e.contains("reparse point"), "{e}");

        let logs = dir.join(LOG_DIR);
        std::fs::create_dir(&logs).expect("logs");
        let protected = dir.join("protected.txt");
        std::fs::write(&protected, "protected").expect("protected");
        let log = console(&dir.join("data"));
        let today = perfy_model::log::utc_day(perfy_model::time::Clock::now_utc(&StdClock::new()));
        std::fs::hard_link(
            &protected,
            logs.join(format!("{FILE_PREFIX}-{today}-00.log")),
        )
        .expect("hard link");
        attach_dir(&log, &logs, false).expect("attached");
        log.warn("store", "a record");
        assert!(log.write_failures() >= 1);
        assert_eq!(
            std::fs::read_to_string(&protected).expect("read"),
            "protected"
        );
    }

    #[test]
    fn levels_map_to_event_types_and_an_unregistered_source_is_not_used() {
        use perfy_win::eventlog::Kind;
        assert_eq!(event_kind(Level::Error), (Kind::Error, 3));
        assert_eq!(event_kind(Level::Warn), (Kind::Warning, 2));
        assert_eq!(event_kind(Level::Info), (Kind::Information, 1));
        let memory = perfy_model::log::Memory::default();
        let log = null();
        log.set_level(Level::Debug);
        log.add_target(Box::new(memory.clone()), Level::Debug, false);
        let source = format!("PerfyTest-{}", std::process::id());
        assert!(!attach_event_log(
            &log,
            &source,
            r"C:\Program Files\Perfy\perfy-collector.exe"
        ));
        let lines = memory.lines().join("\n");
        assert!(
            lines.contains("the event source is not registered; events go to the log file only"),
            "{lines}"
        );
    }

    #[test]
    fn a_file_in_place_of_the_log_folder_is_reported() {
        let dir = TestDir::new("logging-blocked");
        std::fs::write(dir.join(LOG_DIR), "a file").expect("file");
        let e = attach_files(&null(), &dir.join("perfy.db")).expect_err("refused");
        assert!(e.contains("cannot be created"), "{e}");
    }
}
