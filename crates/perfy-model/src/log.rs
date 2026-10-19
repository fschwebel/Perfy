//! The structured logger of the collector (architecture.md §4 "Logs", conventions.md §2.5, DEC-67).
//!
//! - A record is one line: `2026-10-04T12:00:00.123Z WARN  <key>: <message> k=v k2="v 2"`. The time is UTC with
//!   milliseconds from the injected [`Clock`]; the key names the component or event (`runtime`, `store`,
//!   `ipc`, `config`, `host`, ...).
//! - Every message and field value is redacted (data directory, user-profile folders: [`Redaction`]) and passed
//!   through [`sanitize`] (controls, CR/LF, bidi and other format characters escaped; at most
//!   [`sanitize::MAX_LOG_FIELD`] bytes each), so text from processes, devices or the store cannot forge or hide a
//!   record. A field value that is empty or holds a space, `"` or `=` is quoted, with `\` and `"` escaped inside
//!   the quotes.
//! - Levels: [`Level`] (`error`, `warn`, `info`, `debug`, from `[log] level`); [`Logger::set_level`] applies a
//!   reloaded configuration. Each target can also require a more severe level (the console shows warnings and
//!   errors only).
//! - Rate limit per key: at most [`RateLimit::burst`] records per [`RateLimit::window_us`]; the records over it are
//!   counted, and the next record of that key after the window carries `suppressed=<n>`. At most [`MAX_KEYS`]
//!   keys are tracked; further keys share one bucket.
//! - Targets: [`RotatingFile`] (daily files, a size cap per file, a bounded number of files) and any
//!   [`LogWriter`]; the last [`BACKLOG`] records are kept so that a target added later (the log file, once the
//!   data directory is known) starts with them.
//! - Windows event log: [`EventLog`] is the interface of the `Perfy` Application-log source; [`Logger::event`]
//!   writes a record and reports it there (start, stop, fatal and configuration errors). The source and
//!   `ReportEventW` belong to the service (M3b); the console host never registers one.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::sanitize::{self, Redaction};
use crate::time::{Clock, Timestamp};
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub use crate::config::LogLevel as Level;

/// Records kept for a target added later.
pub const BACKLOG: usize = 64;
/// Keys tracked by the rate limiter; further keys share one bucket.
pub const MAX_KEYS: usize = 256;
/// The key of the shared bucket.
const OVERFLOW_KEY: &str = "(other)";

/// A destination of formatted records (one line each, without the line end).
pub trait LogWriter: Send {
    /// Writes one record; `utc` is its time (a file target rotates on it).
    fn write_record(&mut self, utc: Timestamp, record: &str) -> std::io::Result<()>;
}

/// The Windows event-log layer (`Perfy` source in the Application log). Perfy never reads its own status back from
/// that log, which any interactive user can write (TM-67).
pub trait EventLog: Send + Sync {
    /// Reports one event; `message` is already redacted and sanitized.
    fn report(&self, level: Level, key: &str, message: &str);
}

/// The service's event-log layer until the installer registers the `Perfy` source and `ReportEventW` is wired in
/// (M3b): reports nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullEventLog;

impl EventLog for NullEventLog {
    fn report(&self, _level: Level, _key: &str, _message: &str) {}
}

/// Per-key rate limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    /// Records per window and key.
    pub burst: u32,
    /// Window length in microseconds of UTC time.
    pub window_us: i64,
}

impl Default for RateLimit {
    /// 20 records per key and minute.
    fn default() -> Self {
        RateLimit {
            burst: 20,
            window_us: 60_000_000,
        }
    }
}

struct Target {
    writer: Box<dyn LogWriter>,
    /// Records less severe than this are not written to this target.
    min: Level,
    /// Write errors not reported yet (a failing target must not fail the logger).
    failed: u64,
}

#[derive(Default)]
struct KeyState {
    window_start: i64,
    count: u32,
    suppressed: u64,
}

struct Inner {
    level: Level,
    keys: HashMap<String, KeyState>,
    targets: Vec<Target>,
    backlog: VecDeque<(Timestamp, String)>,
    event_log: Option<Arc<dyn EventLog>>,
}

/// The logger; share it as `Arc<Logger>`.
pub struct Logger {
    clock: Arc<dyn Clock>,
    redaction: Redaction,
    limit: RateLimit,
    inner: Mutex<Inner>,
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// (year, month, day) of a day count since 1970-01-01 (proleptic Gregorian calendar). The day count comes from an
/// `i64` of microseconds, so every intermediate value stays far inside `i64`.
#[allow(clippy::arithmetic_side_effects)]
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe.saturating_add(era.saturating_mul(400)) + i64::from(m <= 2);
    (y, m, d)
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ`.
#[allow(clippy::arithmetic_side_effects)]
pub fn utc_millis(ts: Timestamp) -> String {
    let us = ts.micros();
    let secs = us.div_euclid(1_000_000);
    let ms = us.rem_euclid(1_000_000) / 1000;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let sod = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        sod / 3600,
        sod / 60 % 60,
        sod % 60
    )
}

/// `YYYYMMDD` of a UTC time (the day of a log file).
pub fn utc_day(ts: Timestamp) -> String {
    let (y, m, d) = civil_from_days(ts.micros().div_euclid(1_000_000).div_euclid(86_400));
    format!("{y:04}{m:02}{d:02}")
}

/// A field key: letters, digits, `_`, `-` and `.`; anything else becomes `_`.
fn clean_key(key: &str) -> String {
    key.chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A field value, quoted when needed.
fn field_value(v: &str) -> String {
    if !v.is_empty() && !v.contains([' ', '"', '=']) {
        return v.to_owned();
    }
    let mut out = String::with_capacity(v.len().saturating_add(2));
    out.push('"');
    for c in v.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

impl Logger {
    /// A logger without targets at `level`.
    pub fn new(
        level: Level,
        clock: Arc<dyn Clock>,
        redaction: Redaction,
        limit: RateLimit,
    ) -> Logger {
        Logger {
            clock,
            redaction,
            limit,
            inner: Mutex::new(Inner {
                level,
                keys: HashMap::new(),
                targets: Vec::new(),
                backlog: VecDeque::with_capacity(BACKLOG),
                event_log: None,
            }),
        }
    }

    /// Adds a target that receives the records at `min` or more severe; with `backlog`, it first receives the kept
    /// records of that severity.
    pub fn add_target(&self, mut writer: Box<dyn LogWriter>, min: Level, backlog: bool) {
        let mut inner = lock(&self.inner);
        let mut failed = 0u64;
        if backlog {
            for (utc, record) in inner.backlog.iter() {
                if writer.write_record(*utc, record).is_err() {
                    failed = failed.saturating_add(1);
                }
            }
        }
        inner.targets.push(Target {
            writer,
            min,
            failed,
        });
    }

    /// Sets the event-log layer that [`Logger::event`] reports to.
    pub fn set_event_log(&self, event_log: Arc<dyn EventLog>) {
        lock(&self.inner).event_log = Some(event_log);
    }

    /// Applies a new level (a reloaded configuration).
    pub fn set_level(&self, level: Level) {
        lock(&self.inner).level = level;
    }

    pub fn level(&self) -> Level {
        lock(&self.inner).level
    }

    /// Records that a target failed to write so far.
    pub fn write_failures(&self) -> u64 {
        lock(&self.inner)
            .targets
            .iter()
            .fold(0u64, |n, t| n.saturating_add(t.failed))
    }

    /// Formats a record (redacted and sanitized).
    fn format(
        &self,
        utc: Timestamp,
        level: Level,
        key: &str,
        message: &str,
        fields: &[(&str, &str)],
    ) -> String {
        let mut line = format!(
            "{} {:<5} {}: {}",
            utc_millis(utc),
            level.as_str().to_ascii_uppercase(),
            clean_key(key),
            sanitize::redacted(message, &self.redaction, sanitize::MAX_LOG_FIELD)
        );
        for (k, v) in fields {
            let v = sanitize::redacted(v, &self.redaction, sanitize::MAX_LOG_FIELD);
            let _ = write!(line, " {}={}", clean_key(k), field_value(&v));
        }
        line
    }

    /// Whether a record of `key` passes the rate limit now; returns the count suppressed since the last one.
    fn admit(inner: &mut Inner, limit: RateLimit, key: &str, now: i64) -> Option<u64> {
        let tracked = inner.keys.len() < MAX_KEYS || inner.keys.contains_key(key);
        let key = if tracked { key } else { OVERFLOW_KEY };
        let state = inner.keys.entry(key.to_owned()).or_default();
        if now.saturating_sub(state.window_start) >= limit.window_us || now < state.window_start {
            state.window_start = now;
            state.count = 0;
        }
        if state.count >= limit.burst {
            state.suppressed = state.suppressed.saturating_add(1);
            return None;
        }
        state.count = state.count.saturating_add(1);
        Some(std::mem::take(&mut state.suppressed))
    }

    /// Logs one record. Text from outside (process, device, store or pipe text) may go in `message` or `fields`:
    /// both are redacted and sanitized.
    pub fn log(&self, level: Level, key: &str, message: &str, fields: &[(&str, &str)]) {
        let mut inner = lock(&self.inner);
        self.write(&mut inner, level, key, message, fields, false);
    }

    /// Logs one record and reports it to the event log (start, stop, fatal and configuration errors).
    pub fn event(&self, level: Level, key: &str, message: &str, fields: &[(&str, &str)]) {
        let mut inner = lock(&self.inner);
        self.write(&mut inner, level, key, message, fields, true);
    }

    /// Like [`Logger::event`], but skipped when the logger is busy: for a panic hook, which may run while the
    /// panicking thread holds the logger.
    pub fn try_event(&self, level: Level, key: &str, message: &str) -> bool {
        let mut inner = match self.inner.try_lock() {
            Ok(inner) => inner,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return false,
        };
        self.write(&mut inner, level, key, message, &[], true);
        true
    }

    fn write(
        &self,
        inner: &mut Inner,
        level: Level,
        key: &str,
        message: &str,
        fields: &[(&str, &str)],
        event: bool,
    ) {
        let utc = self.clock.now_utc();
        if level > inner.level && !event {
            return;
        }
        let Some(suppressed) = Logger::admit(inner, self.limit, key, utc.micros()) else {
            return;
        };
        let count = suppressed.to_string();
        let mut all: Vec<(&str, &str)> = fields.to_vec();
        if suppressed > 0 {
            all.push(("suppressed", &count));
        }
        let record = self.format(utc, level, key, message, &all);
        if let Some(log) = inner.event_log.as_ref().filter(|_| event) {
            log.report(
                level,
                &clean_key(key),
                &sanitize::redacted(message, &self.redaction, sanitize::MAX_LOG_FIELD),
            );
        }
        if level > inner.level {
            return;
        }
        if inner.backlog.len() >= BACKLOG {
            inner.backlog.pop_front();
        }
        inner.backlog.push_back((utc, record.clone()));
        for t in inner.targets.iter_mut().filter(|t| level <= t.min) {
            if t.writer.write_record(utc, &record).is_err() {
                t.failed = t.failed.saturating_add(1);
            }
        }
    }

    pub fn error(&self, key: &str, message: &str) {
        self.log(Level::Error, key, message, &[]);
    }

    pub fn warn(&self, key: &str, message: &str) {
        self.log(Level::Warn, key, message, &[]);
    }

    pub fn info(&self, key: &str, message: &str) {
        self.log(Level::Info, key, message, &[]);
    }

    pub fn debug(&self, key: &str, message: &str) {
        self.log(Level::Debug, key, message, &[]);
    }
}

/// Log files `<prefix>-<YYYYMMDD>-<nn>.log` in one folder: a new file each UTC day and whenever the current one
/// would exceed the size cap (at most 100 per day; further records of that day are dropped and counted), and at
/// most `max_files` files (the oldest are deleted). Only names of this form are ever deleted.
pub struct RotatingFile {
    dir: PathBuf,
    prefix: String,
    opener: Opener,
    max_bytes: u64,
    max_files: usize,
    current: Option<(String, u32, std::fs::File, u64)>,
    /// Records dropped because the day used all its file numbers.
    pub dropped: u64,
}

/// Opens a log file for appending, creating it if missing. The service passes one that refuses reparse points
/// and hard links (`perfy_win::outfile::open_append`, TM-41); the default is a plain open.
pub type Opener = fn(&Path) -> std::io::Result<std::fs::File>;

/// The plain [`Opener`]: create if missing, append.
pub fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

/// Size cap of one log file.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Log files kept.
pub const MAX_FILES: usize = 14;
/// File numbers per day.
const PARTS_PER_DAY: u32 = 100;

impl RotatingFile {
    /// Log files in `dir` (which must exist) named `<prefix>-...`.
    pub fn new(dir: &Path, prefix: &str, max_bytes: u64, max_files: usize) -> RotatingFile {
        RotatingFile {
            dir: dir.to_owned(),
            prefix: prefix.to_owned(),
            opener: open_append,
            max_bytes: max_bytes.max(1),
            max_files: max_files.max(1),
            current: None,
            dropped: 0,
        }
    }

    /// Opens the files with `opener` instead of the plain [`open_append`].
    #[must_use]
    pub fn with_opener(mut self, opener: Opener) -> RotatingFile {
        self.opener = opener;
        self
    }

    fn name(&self, day: &str, part: u32) -> String {
        format!("{}-{day}-{part:02}.log", self.prefix)
    }

    /// The day and part of a file name of this target.
    fn parse(&self, name: &str) -> Option<(String, u32)> {
        let rest = name.strip_prefix(&self.prefix)?.strip_prefix('-')?;
        let rest = rest.strip_suffix(".log")?;
        let (day, part) = rest.split_once('-')?;
        if day.len() != 8 || !day.bytes().all(|b| b.is_ascii_digit()) || part.len() != 2 {
            return None;
        }
        Some((day.to_owned(), part.parse().ok()?))
    }

    /// Names of this target's files, oldest first.
    pub fn files(&self) -> std::io::Result<Vec<String>> {
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)?
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| self.parse(n).is_some())
            .collect();
        names.sort();
        Ok(names)
    }

    /// Deletes the oldest files so that `keep` remain.
    fn prune(&self, keep: usize) -> std::io::Result<()> {
        let names = self.files()?;
        let excess = names.len().saturating_sub(keep);
        for name in names.iter().take(excess) {
            std::fs::remove_file(self.dir.join(name))?;
        }
        Ok(())
    }

    /// Opens (appending) the file of `day` with `part`, after pruning to leave room for it.
    fn open(&mut self, day: &str, part: u32) -> std::io::Result<()> {
        let name = self.name(day, part);
        let path = self.dir.join(&name);
        if !path.exists() {
            self.prune(self.max_files.saturating_sub(1))?;
        }
        let file = (self.opener)(&path)?;
        let len = file.metadata()?.len();
        self.current = Some((day.to_owned(), part, file, len));
        Ok(())
    }

    /// The latest part of `day` already on disk, if any.
    fn latest_part(&self, day: &str) -> std::io::Result<Option<u32>> {
        Ok(self
            .files()?
            .iter()
            .filter_map(|n| self.parse(n))
            .filter(|(d, _)| d == day)
            .map(|(_, p)| p)
            .max())
    }
}

impl LogWriter for RotatingFile {
    fn write_record(&mut self, utc: Timestamp, record: &str) -> std::io::Result<()> {
        let day = utc_day(utc);
        let line_len = u64::try_from(record.len())
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let same_day = self.current.as_ref().is_some_and(|(d, ..)| *d == day);
        if !same_day {
            let part = self.latest_part(&day)?.unwrap_or(0);
            self.open(&day, part)?;
        }
        let full = self.current.as_ref().is_some_and(|(_, _, _, len)| {
            *len > 0 && len.saturating_add(line_len) > self.max_bytes
        });
        if full {
            let next = self
                .current
                .as_ref()
                .map_or(0, |(_, p, ..)| p.saturating_add(1));
            if next >= PARTS_PER_DAY {
                self.dropped = self.dropped.saturating_add(1);
                return Ok(());
            }
            self.open(&day, next)?;
        }
        let Some((_, _, file, len)) = self.current.as_mut() else {
            return Ok(());
        };
        let mut bytes = Vec::with_capacity(record.len().saturating_add(1));
        bytes.extend_from_slice(record.as_bytes());
        bytes.push(b'\n');
        file.write_all(&bytes)?;
        *len = len.saturating_add(line_len);
        Ok(())
    }
}

/// Standard error as a target (the console host shows warnings and errors there).
pub struct Stderr;

impl LogWriter for Stderr {
    fn write_record(&mut self, _utc: Timestamp, record: &str) -> std::io::Result<()> {
        writeln!(std::io::stderr().lock(), "{record}")
    }
}

/// Records kept in memory (tests and the pipe's diagnostics).
#[derive(Clone, Default)]
pub struct Memory(pub Arc<Mutex<Vec<String>>>);

impl Memory {
    pub fn lines(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl LogWriter for Memory {
    fn write_record(&mut self, _utc: Timestamp, record: &str) -> std::io::Result<()> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(record.to_owned());
        Ok(())
    }
}

#[cfg(test)]
#[path = "log_tests.rs"]
mod tests;
