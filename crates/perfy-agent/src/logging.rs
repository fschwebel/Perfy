//! Logging of the agent ([`perfy_model::log`]; architecture.md §4 "Logs": the agent cannot write the collector's
//! folder and uses a per-user one).
//!
//! - Standard error gets the records at information level and above: visible when the agent runs from a console
//!   or a test; a Run-value start has no standard error and loses nothing else.
//! - The installed agent (service target) also writes `%LOCALAPPDATA%\Perfy\logs\perfy-agent-<YYYYMMDD>-<nn>.log`
//!   (the worker: `perfy-agent-worker-...`)
//!   (created if missing; daily files, 4 MiB each, 14 kept), the user's own folder.
//! - Records are redacted (user-profile paths become `%USERPROFILE%`) and sanitized by the logger.

use perfy_model::log::{self, Level, Logger, RateLimit, RotatingFile, Stderr};
use perfy_model::sanitize::Redaction;
use perfy_model::time::{Clock, QpcInstant, Timestamp};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// File name prefix of the supervisor's log files.
pub const FILE_PREFIX: &str = "perfy-agent";
/// File name prefix of the worker's log files (another process: its own files).
pub const WORKER_FILE_PREFIX: &str = "perfy-agent-worker";

/// The system clock (UTC and QPC from `perfy-win`).
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_utc(&self) -> Timestamp {
        Timestamp::from_micros(perfy_win::clock::utc_now_micros())
    }

    fn now_qpc(&self) -> QpcInstant {
        QpcInstant(perfy_win::clock::qpc_now())
    }

    fn qpc_frequency(&self) -> u64 {
        perfy_win::clock::qpc_frequency()
    }
}

/// The per-user log folder, from `LOCALAPPDATA`.
pub fn user_log_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("Perfy").join("logs"))
}

/// The agent's logger; with a file prefix and a folder, the log files in that folder too (a folder that cannot be
/// created is reported on standard error and skipped).
pub fn logger(files: Option<(&str, &Path)>) -> Arc<Logger> {
    let log = Arc::new(Logger::new(
        Level::Info,
        Arc::new(SystemClock),
        Redaction::from_env(None),
        RateLimit::default(),
    ));
    log.add_target(Box::new(Stderr), Level::Info, false);
    if let Some((prefix, dir)) = files {
        match std::fs::create_dir_all(dir) {
            Ok(()) => log.add_target(
                Box::new(RotatingFile::new(
                    dir,
                    prefix,
                    log::MAX_FILE_BYTES,
                    log::MAX_FILES,
                )),
                Level::Info,
                true,
            ),
            Err(e) => log.warn("log", &format!("no log files: {e}")),
        }
    }
    log
}

/// The logger of a start that `check` decides: the files of [`logger`] only once the check passed. A refused start
/// gets standard error only, so it creates no folder and opens, prunes or writes no log file (R9-F01: a restart as
/// another account or elevated must leave the user-writable folder alone).
pub fn after_check<E>(
    files: Option<(&str, &Path)>,
    check: impl FnOnce() -> Result<(), E>,
) -> Result<Arc<Logger>, (Arc<Logger>, E)> {
    match check() {
        Ok(()) => Ok(logger(files)),
        Err(e) => Err((logger(None), e)),
    }
}

/// Logs a panic before the default hook runs.
pub fn install_panic_hook(log: Arc<Logger>) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log.error("panic", &info.to_string());
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A path under the temporary folder that nothing created yet (unique per process and call).
    fn fresh(label: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "perfy-test-{label}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// R9-F01: a refused start leaves the per-user log folder absent (no folder, no file opened or pruned).
    #[test]
    fn a_refused_start_creates_no_log_folder() {
        let base = fresh("agent-refused");
        let dir = base.join("Perfy").join("logs");
        let refused = after_check(Some((FILE_PREFIX, &dir)), || Err("not a reader"));
        let (log, why) = refused.err().expect("refused");
        log.error("agent", &format!("not started: {why}"));
        let created = base.exists();
        let _ = std::fs::remove_dir_all(&base);
        assert!(!created, "{} was created", base.display());
    }

    /// The same start, once the check passed, writes its records to the folder.
    #[test]
    fn a_passed_start_logs_to_the_folder() {
        let base = fresh("agent-passed");
        let dir = base.join("Perfy").join("logs");
        let Ok(log) = after_check(Some((FILE_PREFIX, &dir)), || Ok::<(), ()>(())) else {
            panic!("refused");
        };
        log.info("agent", "started");
        drop(log);
        let files = std::fs::read_dir(&dir).map(Iterator::count).unwrap_or(0);
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(files, 1);
    }
}
