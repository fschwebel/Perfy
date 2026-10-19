//! `--record <trace>`: the console host writes the frames it assembles and their process rows to a trace file
//! (docs/dev/testing.md §5), so that a real run can be replayed (`--source replay:<trace>`). Values are the f64
//! values of the frames, before the store's quantisation.
//!
//! - The file is created new: an existing file (or link) is never overwritten, the final component is opened
//!   without following a reparse point, and a parent directory that is a reparse point is refused.
//! - The header is the registration of the run: the sample groups in use and every registered series with its
//!   store id. Series registered later (after a device change) are not in the header; their samples are left out
//!   and counted.
//! - Frames reach the sink in close order, which can differ from tick order across groups (a slow provider's
//!   frame closes after the next 1 s frame). The recorder keeps frames for [`REORDER_US`] of trace time and writes
//!   them in (tick, group) order; a frame older than one already written is dropped and counted.
//! - Bounded: the recording stops (with a valid end record) before the file would exceed the size limit
//!   (`--record-max-mb`, default [`DEFAULT_MAX_MB`] MB), and at most [`MAX_PENDING`] frames wait for reordering.
//! - Rotating (`--lossless`, [`RecordArgs::rotate`]): the files are `<stem>-001.ptrace`, `<stem>-002.ptrace`, ...
//!   next to the path given; when a file would exceed the size limit it is ended and the next one starts with the
//!   same header, so the recording only ends with the run.
//! - The file is flushed every [`FLUSH_US`] of trace time: a killed process (or a shutdown that does not wait for
//!   the stop) loses at most that much plus the reordering window; such a file streams every whole record and
//!   then reports the missing end record.
//!
//! Captures go under the gitignored `target\captures\` by convention; a trace is committed only after
//! `perfy-collector trace scrub` and a README row (`tests/fixtures/traces/README.md`).

use perfy_collect::register::Registration;
use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::SeriesId;
use perfy_model::log::Logger;
use perfy_model::process::ProcessSection;
use perfy_model::time::Timestamp;
use perfy_replay::trace::{
    Origin, TraceError, TraceGroup, TraceHeader, TraceSeries, TraceWriter, entry_len,
};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Default size limit of a recording, in MB (10^6 bytes).
pub const DEFAULT_MAX_MB: u64 = 1_000;
/// Trace time a frame waits before it is written, so that frames of slower groups can be put in tick order.
pub const REORDER_US: i64 = 5_000_000;
/// Most frames waiting for reordering (then the oldest is written at once).
pub const MAX_PENDING: usize = 1_024;
/// Trace time between two flushes of the file.
pub const FLUSH_US: i64 = 10_000_000;

const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// `--record <trace>` and `--record-max-mb`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordArgs {
    pub path: PathBuf,
    /// Size limit of one file.
    pub max_bytes: u64,
    /// Start a new file at the size limit instead of ending the recording; the files are [`part_path`]`(path, n)`.
    pub rotate: bool,
}

/// The `n`-th file of a rotating recording: `<stem>-<n, three digits at least>.<extension>` next to `base`.
pub fn part_path(base: &Path, n: u32) -> PathBuf {
    let stem = base.file_stem().unwrap_or_default().to_string_lossy();
    let name = match base.extension() {
        Some(ext) => format!("{stem}-{n:03}.{}", ext.to_string_lossy()),
        None => format!("{stem}-{n:03}"),
    };
    base.with_file_name(name)
}

/// Counters of a recording.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecordStats {
    pub frames: u64,
    pub sections: u64,
    /// Samples of series registered after the header was written.
    pub unknown_samples: u64,
    /// Frames older than a frame already written.
    pub late_frames: u64,
    /// Frames the trace format refused (for example a process row with a path as image name).
    pub refused: u64,
}

/// Why a recording ended before the run.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ended {
    Full,
    Failed(String),
}

type Writer = TraceWriter<BufWriter<File>>;

/// Writes the frames of a run to a trace file (or, rotating, to a numbered series of them).
pub struct Recorder {
    writer: Option<Writer>,
    /// The file being written.
    path: PathBuf,
    max_bytes: u64,
    /// Rotating recordings: the path given, the number of the current file and the header every file starts with.
    rotation: Option<Rotation>,
    /// Bytes of the files already ended (rotating recordings).
    ended_bytes: u64,
    /// The tick of the last flush.
    last_flush: Option<Timestamp>,
    series: BTreeMap<SeriesId, GroupId>,
    /// The process rows handed over just before the next frame.
    next_section: Option<ProcessSection>,
    pending: BTreeMap<(Timestamp, GroupId), (GroupFrame, Option<ProcessSection>)>,
    newest: Option<Timestamp>,
    last_written: Option<(Timestamp, GroupId)>,
    stats: RecordStats,
    ended: Option<Ended>,
}

/// The state of a rotating recording.
struct Rotation {
    base: PathBuf,
    part: u32,
    header: TraceHeader,
}

impl std::fmt::Debug for Recorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recorder")
            .field("stats", &self.stats)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

/// The trace header of a run: the groups in use and the registered series, by store id.
pub fn header(registration: &Registration, note: String) -> TraceHeader {
    let groups = registration
        .groups()
        .iter()
        .filter_map(|g| TraceGroup::new(g.id, g.period_us))
        .collect();
    let mut series: BTreeMap<SeriesId, TraceSeries> = BTreeMap::new();
    for p in registration.providers() {
        let Some(group) = p.group.filter(|_| p.schedulable()) else {
            continue;
        };
        for (id, desc) in p.series.iter().zip(&p.descs) {
            if let Some(id) = id {
                series.entry(*id).or_insert_with(|| TraceSeries {
                    id: *id,
                    group: group.id,
                    desc: desc.clone(),
                });
            }
        }
    }
    TraceHeader {
        origin: Origin::Recorded,
        note,
        groups,
        series: series.into_values().collect(),
    }
}

/// Creates `path` (never an existing file) for writing, refusing a parent directory that is a reparse point.
fn create_new(path: &Path) -> Result<File, String> {
    crate::datadir::local_path(path).map_err(|e| format!("cannot create the record file: {e}"))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let meta = std::fs::symlink_metadata(&parent)
        .map_err(|e| format!("cannot read the folder of the record file: {e}"))?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(
            "the folder of the record file is a reparse point (junction or symbolic link)"
                .to_owned(),
        );
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                "the record file already exists; choose a new file name".to_owned()
            }
            _ => format!("cannot create the record file: {e}"),
        })
}

/// Creates `path` and writes the trace header; the header alone must fit in `max_bytes`.
fn open_writer(path: &Path, header: &TraceHeader, max_bytes: u64) -> Result<Writer, String> {
    let file = create_new(path)?;
    let writer = TraceWriter::new(BufWriter::with_capacity(1 << 16, file), header)
        .map_err(|e| format!("cannot write the record file: {e}"))?;
    if writer.bytes_written() > max_bytes {
        return Err("the trace header alone exceeds --record-max-mb".to_owned());
    }
    Ok(writer)
}

impl Recorder {
    /// Creates the trace file (the first one of a rotating recording) and writes its header.
    pub fn create(args: &RecordArgs, header: &TraceHeader) -> Result<Recorder, String> {
        let path = if args.rotate {
            part_path(&args.path, 1)
        } else {
            args.path.clone()
        };
        let writer = open_writer(&path, header, args.max_bytes)?;
        Ok(Recorder {
            writer: Some(writer),
            path,
            max_bytes: args.max_bytes,
            rotation: args.rotate.then(|| Rotation {
                base: args.path.clone(),
                part: 1,
                header: header.clone(),
            }),
            ended_bytes: 0,
            last_flush: None,
            series: header.series.iter().map(|s| (s.id, s.group)).collect(),
            next_section: None,
            pending: BTreeMap::new(),
            newest: None,
            last_written: None,
            stats: RecordStats::default(),
            ended: None,
        })
    }

    /// The process rows of the frame that comes next (same group and tick).
    pub fn processes(&mut self, section: ProcessSection) {
        if self.writer.is_some() {
            self.next_section = Some(section);
        }
    }

    /// One assembled frame; frames old enough are written in (tick, group) order.
    pub fn frame(&mut self, frame: &GroupFrame, log: &Logger) {
        if self.writer.is_none() {
            return;
        }
        let section = self
            .next_section
            .take()
            .filter(|s| (s.group, s.tick) == (frame.group, frame.tick));
        let key = (frame.tick, frame.group);
        if self.last_written.is_some_and(|last| key <= last) || self.pending.contains_key(&key) {
            self.stats.late_frames = self.stats.late_frames.saturating_add(1);
            return;
        }
        let mut kept = frame.clone();
        let series = &self.series;
        let before = kept.samples.len();
        kept.samples
            .retain(|(id, _)| series.get(id) == Some(&frame.group));
        let unknown = before.saturating_sub(kept.samples.len()) as u64;
        self.stats.unknown_samples = self.stats.unknown_samples.saturating_add(unknown);
        self.pending.insert(key, (kept, section));
        self.newest = Some(self.newest.map_or(frame.tick, |n| n.max(frame.tick)));
        self.release(false, log);
    }

    /// Writes the pending frames that are old enough (all of them with `all`).
    fn release(&mut self, all: bool, log: &Logger) {
        let horizon = self.newest.and_then(|n| n.checked_add_micros(-REORDER_US));
        loop {
            let crowded = self.pending.len() > MAX_PENDING;
            let Some(entry) = self.pending.first_entry() else {
                break;
            };
            let old_enough = horizon.is_some_and(|h| entry.key().0 <= h);
            if !(all || old_enough || crowded) {
                break;
            }
            let (key, (frame, section)) = entry.remove_entry();
            self.write(key, &frame, section.as_ref(), log);
            if self.writer.is_none() {
                self.pending.clear();
                return;
            }
        }
    }

    fn write(
        &mut self,
        key: (Timestamp, GroupId),
        frame: &GroupFrame,
        section: Option<&ProcessSection>,
        log: &Logger,
    ) {
        let Some(writer) = self.writer.as_ref() else {
            return;
        };
        let size = writer
            .bytes_written()
            .saturating_add(entry_len(frame, section))
            .saturating_add(writer.end_record_bytes());
        // An entry too large for a file that holds no frame yet would not fit the next file either: the end.
        if size > self.max_bytes && self.rotation.is_some() && writer.frames() > 0 {
            if let Err(e) = self.rotate() {
                log.error("record", &format!("the recording failed: {e}"));
                self.writer = None;
                self.ended = Some(Ended::Failed(e));
                return;
            }
            log.info(
                "record",
                &format!("next trace file {}", self.path.display()),
            );
        } else if size > self.max_bytes {
            log.warn(
                "record",
                &format!(
                    "the recording reached --record-max-mb ({} MB): it stops here",
                    self.max_bytes / 1_000_000
                ),
            );
            self.end(Some(Ended::Full));
            return;
        }
        let Some(writer) = self.writer.as_mut() else {
            return;
        };
        match writer.write_entry(frame, section) {
            Ok(()) => {
                self.last_written = Some(key);
                self.stats.frames = self.stats.frames.saturating_add(1);
                if section.is_some() {
                    self.stats.sections = self.stats.sections.saturating_add(1);
                }
                let due = self.last_flush.is_none_or(|last| {
                    frame.tick.micros().saturating_sub(last.micros()) >= FLUSH_US
                });
                if due {
                    self.last_flush = Some(frame.tick);
                    if let Err(e) = writer.flush() {
                        log.error("record", &format!("the recording failed: {e}"));
                        self.writer = None;
                        self.ended = Some(Ended::Failed(e.to_string()));
                    }
                }
            }
            Err(TraceError::Encode(e)) => {
                self.stats.refused = self.stats.refused.saturating_add(1);
                log.warn("record", &format!("a frame was not recorded: {e}"));
            }
            Err(e) => {
                log.error("record", &format!("the recording failed: {e}"));
                self.writer = None;
                self.ended = Some(Ended::Failed(e.to_string()));
            }
        }
    }

    /// Ends the current file of a rotating recording and starts the next one.
    fn rotate(&mut self) -> Result<(), String> {
        let Some(rotation) = self.rotation.as_mut() else {
            return Err("the recording does not rotate".to_owned());
        };
        let part = rotation
            .part
            .checked_add(1)
            .ok_or_else(|| "too many trace files".to_owned())?;
        let next = part_path(&rotation.base, part);
        if let Some(writer) = self.writer.take() {
            writer
                .finish()
                .and_then(|w| w.into_inner().map_err(|e| TraceError::Io(e.into_error())))
                .and_then(|f| f.sync_all().map_err(TraceError::Io))
                .map_err(|e| format!("cannot end {}: {e}", self.path.display()))?;
        }
        self.ended_bytes = self
            .ended_bytes
            .saturating_add(std::fs::metadata(&self.path).map_or(0, |m| m.len()));
        self.writer = Some(open_writer(&next, &rotation.header, self.max_bytes)?);
        rotation.part = part;
        self.path = next;
        Ok(())
    }

    /// Writes the end record (the trace is then complete) and records why the recording ended early.
    fn end(&mut self, why: Option<Ended>) {
        if let Some(writer) = self.writer.take() {
            let result = writer
                .finish()
                .and_then(|w| w.into_inner().map_err(|e| TraceError::Io(e.into_error())))
                .and_then(|f| f.sync_all().map_err(TraceError::Io));
            if let Err(e) = result {
                self.ended = Some(Ended::Failed(e.to_string()));
                return;
            }
        }
        if why.is_some() {
            self.ended = why;
        }
    }

    /// Writes what is pending and the end record; returns the summary line, or an error if the file is
    /// incomplete.
    pub fn finish(&mut self, log: &Logger) -> Result<String, String> {
        self.release(true, log);
        self.end(None);
        let RecordStats {
            frames,
            sections,
            unknown_samples,
            late_frames,
            refused,
        } = self.stats;
        let bytes = std::fs::metadata(&self.path)
            .map_or(0, |m| m.len())
            .saturating_add(self.ended_bytes);
        let mut line = match &self.rotation {
            Some(r) => format!(
                "record: {frames} frame(s) and {sections} process section(s) written to {} file(s), {} to {} \
                 ({bytes} bytes)",
                r.part,
                part_path(&r.base, 1).display(),
                self.path.display()
            ),
            None => format!(
                "record: {frames} frame(s) and {sections} process section(s) written to {} ({bytes} bytes)",
                self.path.display()
            ),
        };
        for (n, what) in [
            (
                unknown_samples,
                "sample(s) of series registered after start left out",
            ),
            (late_frames, "late frame(s) dropped"),
            (refused, "frame(s) refused by the trace format"),
        ] {
            if n > 0 {
                line.push_str(&format!("; {n} {what}"));
            }
        }
        match &self.ended {
            None => Ok(line),
            Some(Ended::Full) => Ok(format!(
                "{line}; stopped at the size limit of {} MB",
                self.max_bytes / 1_000_000
            )),
            Some(Ended::Failed(e)) => Err(format!("{line}; the recording failed: {e}")),
        }
    }
}

impl Drop for Recorder {
    /// A recorder dropped without [`Recorder::finish`] (a runtime that did not stop cleanly) still ends its
    /// trace, without the frames waiting for reordering.
    fn drop(&mut self) {
        self.end(None);
    }
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
