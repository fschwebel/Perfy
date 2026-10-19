//! The console host's options for long unattended runs, first of all the one-week lossless capture of M2c
//! (storage.md §13, docs/dev/runs/M2c-capture.md):
//!
//! - `--lossless`: besides the store (which keeps its resolutions and process thinning), every assembled frame and
//!   its process rows are written as f64 values to a rotating trace (`<data-dir>\traces\capture-<start UTC>-NNN.ptrace`,
//!   [`LOSSLESS_FILE_MB`] MB per file, [`crate::replay::record`]); the traces replay into a store of any resolution,
//!   which is what `bench-format` measures. `--lossless-max-gb` (default [`DEFAULT_LOSSLESS_MAX_GB`]) bounds the
//!   data directory (database, logs and traces): the host stops when it is reached and refuses to start above it.
//!   Each start and stop appends a line to `<data-dir>\traces\runs.txt` ([`RunLog`]): the run record writer.
//! - `--until <UTC>`: the host stops at that time and, started later, exits at once (code 0).
//! - `--min-free-gb <n>`: the host stops when the data directory's volume has less than n GB free for the user, and
//!   refuses to start below it (code 1).
//! - The stop file `<data-dir>\stop` (console host only): while it exists the host exits at once (code 0), and the
//!   running host stops within [`STOP_FILE_EVERY`]; it is the clean stop of a host without a console to type `q`
//!   in. The file is never deleted by the host.
//! - The lock file `<data-dir>\perfy.lock` (every host: console host and service, R2-F02) is held open without
//!   sharing for the host's lifetime: a second host and `perfy-collector migrate` on the same data directory
//!   refuse to start (the OS releases the lock when the process ends, however it ends).
//!
//! The decision is a pure function of what was observed ([`check`]); the host observes every
//! [`STOP_FILE_EVERY`] (stop file, end time) and every [`SPACE_EVERY`] (free space, data directory size).

use crate::format;
use perfy_model::time::Timestamp;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The folder of the lossless traces and of the run log, inside the data directory.
pub const TRACES_DIR: &str = "traces";
/// The stop file, inside the data directory.
pub const STOP_FILE: &str = "stop";
/// The lock file, inside the data directory.
pub const LOCK_FILE: &str = "perfy.lock";
/// The run log, inside [`TRACES_DIR`].
pub const RUNS_FILE: &str = "runs.txt";
/// Size of one lossless trace file, in MB (10^6 bytes): a file stays easy to copy and to read whole.
pub const LOSSLESS_FILE_MB: u64 = 256;
/// Default bound of the data directory with `--lossless`, in GB (10^9 bytes).
pub const DEFAULT_LOSSLESS_MAX_GB: u64 = 20;
/// How often the host looks for the stop file and the end time.
pub const STOP_FILE_EVERY: Duration = Duration::from_secs(1);
/// How often the host measures the free space and the data directory.
pub const SPACE_EVERY: Duration = Duration::from_secs(60);

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
/// `ERROR_SHARING_VIOLATION`.
const SHARING_VIOLATION: i32 = 32;

/// The capture options of a console run (all off by default; the service uses none).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureArgs {
    pub lossless: Option<LosslessArgs>,
    pub until: Option<Timestamp>,
    /// `--min-free-gb`, in bytes.
    pub min_free_bytes: Option<u64>,
}

/// `--lossless` and `--lossless-max-gb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LosslessArgs {
    /// Bound of the data directory, in bytes.
    pub max_total_bytes: u64,
    /// Size of one trace file, in bytes ([`LOSSLESS_FILE_MB`]; smaller in tests).
    pub file_bytes: u64,
}

impl LosslessArgs {
    /// `--lossless-max-gb <gb>` with the standard file size.
    pub fn with_max_gb(gb: u64) -> LosslessArgs {
        LosslessArgs {
            max_total_bytes: gb.saturating_mul(1_000_000_000),
            file_bytes: LOSSLESS_FILE_MB.saturating_mul(1_000_000),
        }
    }
}

/// Why a host ends, or does not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The stop file exists.
    StopFile,
    /// The time of `--until` has come.
    Deadline(Timestamp),
    /// The volume has less free space than `--min-free-gb`.
    LowDisk { available: u64, min: u64 },
    /// The data directory reached `--lossless-max-gb`.
    CaptureFull { bytes: u64, max: u64 },
}

impl End {
    /// A planned end (exit code 0), not a guard that stopped the run (exit code 1).
    pub fn planned(&self) -> bool {
        matches!(self, End::StopFile | End::Deadline(_))
    }

    /// The stop reason of the status line and the log.
    pub fn reason(&self) -> &'static str {
        match self {
            End::StopFile => "stop file",
            End::Deadline(_) => "end time reached",
            End::LowDisk { .. } => "disk space low",
            End::CaptureFull { .. } => "capture size limit reached",
        }
    }

    /// The full text, with the paths and numbers.
    pub fn describe(&self, data_dir: &Path) -> String {
        match self {
            End::StopFile => format!(
                "the stop file {} exists (delete it to run again)",
                data_dir.join(STOP_FILE).display()
            ),
            End::Deadline(t) => format!("the end time {} has come", format::utc(*t)),
            End::LowDisk { available, min } => format!(
                "{} GB free on the volume of the data directory, under --min-free-gb {}",
                gb(*available),
                gb(*min)
            ),
            End::CaptureFull { bytes, max } => format!(
                "the data directory holds {} GB, at or over --lossless-max-gb {}",
                gb(*bytes),
                gb(*max)
            ),
        }
    }
}

/// Bytes as GB with one decimal (10^9 bytes, decimal point).
fn gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1e9)
}

/// What the host observed. `None`: not measured this time (or the measurement failed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observed {
    pub now: Timestamp,
    pub stop_file: bool,
    pub available: Option<u64>,
    pub data_bytes: Option<u64>,
}

/// The end the observation calls for, in order: stop file, end time, free space, data directory size.
pub fn check(args: &CaptureArgs, seen: &Observed) -> Option<End> {
    if seen.stop_file {
        return Some(End::StopFile);
    }
    if let Some(until) = args.until
        && seen.now >= until
    {
        return Some(End::Deadline(until));
    }
    if let (Some(min), Some(available)) = (args.min_free_bytes, seen.available)
        && available < min
    {
        return Some(End::LowDisk { available, min });
    }
    if let (Some(l), Some(bytes)) = (args.lossless, seen.data_bytes)
        && bytes >= l.max_total_bytes
    {
        return Some(End::CaptureFull {
            bytes,
            max: l.max_total_bytes,
        });
    }
    None
}

/// Whether the stop file exists (any kind of entry with that name counts).
pub fn stop_file_exists(data_dir: &Path) -> bool {
    std::fs::symlink_metadata(data_dir.join(STOP_FILE)).is_ok()
}

/// The bytes the volume of `data_dir` has free for the user.
pub fn available_bytes(data_dir: &Path) -> Option<u64> {
    perfy_win::volume::space(data_dir.to_str()?)
        .ok()
        .map(|s| s.available)
}

/// The bytes of the files in `data_dir` and in its direct subfolders (database, logs, traces). Reparse points
/// are not followed; a deeper tree is not counted.
pub fn data_bytes(data_dir: &Path) -> u64 {
    fn files(dir: &Path, depth: u8) -> u64 {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut sum = 0u64;
        for entry in entries.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
            if meta.is_file() {
                sum = sum.saturating_add(meta.len());
            } else if meta.is_dir() && depth > 0 {
                sum = sum.saturating_add(files(&entry.path(), depth - 1));
            }
        }
        sum
    }
    files(data_dir, 1)
}

/// Observes everything [`check`] needs; `space`: measure the free space and the data directory as well.
pub fn observe(data_dir: &Path, args: &CaptureArgs, now: Timestamp, space: bool) -> Observed {
    Observed {
        now,
        stop_file: stop_file_exists(data_dir),
        available: (space && args.min_free_bytes.is_some())
            .then(|| available_bytes(data_dir))
            .flatten(),
        data_bytes: (space && args.lossless.is_some()).then(|| data_bytes(data_dir)),
    }
}

/// Holds `<data-dir>\perfy.lock` open without sharing: a second host (console or service) or `migrate` on the
/// same data directory gets a sharing violation. The lock ends with the handle, when the host returns or the process ends.
pub fn lock(data_dir: &Path) -> Result<File, String> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT: a planted link is opened, not followed
        .open(data_dir.join(LOCK_FILE))
        .map_err(|e| match e.raw_os_error() {
            Some(SHARING_VIOLATION) => {
                "the data directory is in use by another host or command (its perfy.lock is open: a console host, the service or migrate)"
                    .to_owned()
            }
            _ => format!("cannot open the lock file of the data directory: {e}"),
        })
}

/// `--lossless`: the rotating recording of a run that started at `started`.
pub fn record_args(
    data_dir: &Path,
    lossless: &LosslessArgs,
    started: Timestamp,
) -> crate::replay::record::RecordArgs {
    crate::replay::record::RecordArgs {
        path: data_dir
            .join(TRACES_DIR)
            .join(format!("capture-{}.ptrace", stamp(started))),
        max_bytes: lossless.file_bytes,
        rotate: true,
    }
}

/// `YYYYMMDDTHHMMSSZ` of the whole second of `t`.
pub fn stamp(t: Timestamp) -> String {
    let whole = Timestamp::from_secs(t.micros().div_euclid(1_000_000));
    format::utc(whole).replace(['-', ':'], "")
}

/// The SHA-256 of a file, in lowercase hex (the running executable, for the run log).
pub fn file_sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hash = perfy_win::sha256::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(buf.get(..n).unwrap_or_default());
    }
    Ok(perfy_win::sha256::hex(&hash.finish()))
}

/// The run log `<data-dir>\traces\runs.txt`: one line per start, refusal and stop, `key=value` fields after the
/// event and its UTC time, for the run record (docs/dev/runs/). Appended, never rewritten.
pub struct RunLog {
    path: PathBuf,
}

impl RunLog {
    /// Creates the traces folder if missing (refusing a reparse point).
    pub fn open(data_dir: &Path) -> Result<RunLog, String> {
        let dir = data_dir.join(TRACES_DIR);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                return Err(format!(
                    "{} is a reparse point (junction or symbolic link)",
                    dir.display()
                ));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(format!("{} is not a folder", dir.display()));
            }
            Ok(_) => {}
            Err(_) => std::fs::create_dir(&dir)
                .map_err(|e| format!("cannot create {}: {e}", dir.display()))?,
        }
        Ok(RunLog {
            path: dir.join(RUNS_FILE),
        })
    }

    /// Appends `<event> <UTC> <fields>`; a failure is returned for the caller to log, never fatal.
    pub fn append(
        &self,
        event: &str,
        at: Timestamp,
        fields: &[(&str, String)],
    ) -> Result<(), String> {
        let mut line = format!("{event} {}", format::utc(at));
        for (key, value) in fields {
            let value = perfy_model::sanitize::text(value, 260).replace(' ', "_");
            line.push_str(&format!(" {key}={value}"));
        }
        line.push_str("\r\n");
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .custom_flags(0x0020_0000)
            .open(&self.path)
            .and_then(|mut f| f.write_all(line.as_bytes()))
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }
}

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;
