//! The replay trace file format: a self-describing sequence of wire-encoded records.
//!
//! ```text
//! file    = magic record*
//! magic   = "PERFYTRC"                                  (8 bytes)
//! record  = length (u32 LE, payload bytes) payload      (perfy-wire framing, docs/design/ipc.md §2.1)
//! payload = 0x01 header | 0x02 frame | 0x03 end | 0x04 processes (version 2 on)
//! header  = version (u16, 1 to 6) origin (u8: 1 recorded, 2 synthetic) note (text, 1-256 printable ASCII)
//!           groups (list ≤ 64, ids strictly increasing: group id (u16), period µs (u64, 1 µs to 1 day))
//!           series (list ≤ 16 384, ids strictly increasing, keys unique: series id (u32), group id,
//!                   series description as in the UI catalogue)
//! frame   = group frame as in the live frame push (group id, tick, samples)
//! processes = group id (u16) tick (i64) activity (u8: 0 unknown, 1 active, 2 idle)
//!           rows (list ≤ MAX_ROWS = 32, instances (PID, CreateTime) unique: pid (u64), create time (i64),
//!                 parent pid (u64), image name (text ≤ 1024 bytes, no control character, no `\` or `/`),
//!                 cpu time (option i64), working set (u64), private bytes (u64), io read (option u64),
//!                 io write (option u64), threads (u32), max thread busy (option f64),
//!                 busiest thread id (option u64), saturated threads (u32),
//!                 version 3 on: gpu (u8 0 absent, 1 present; present: 3D, compute, video codec as f64, each
//!                 0 to 1), version 5 on: session (option u32), version 6 on: in a `perfy run` tree (bool))
//!           other (processes (u32), cpu time (i64), private bytes (u64), io bytes (u64))
//!           version 4 on: foreground (u8 0 absent, 1 present; present: pid (u64), create time (i64), the
//!                         instance of one of the rows)
//! end     = number of frame records (u64)
//! ```
//!
//! Primitives are those of `perfy-wire` (canonical varints, finite floats, bounded lists and texts). The
//! first record is the header and the last is the end record; nothing may follow it. Frames are in
//! strictly increasing (tick, group id) order, each tick lies on its group's grid, and every sample names
//! a series of the frame's group. A processes record (the per-process rows of one tick, sensors.md §4.2)
//! comes immediately before the frame of the same group and tick, at most one per frame, in the order the
//! runtime hands them to its sink. The header record is capped at 16 MiB and every later record at
//! 64 KiB, checked before the payload is read; the payload buffer grows only with bytes actually read.
//!
//! Versions: the writer writes version 6; the reader also reads version 1, which has no processes record
//! (tag 4 is an unknown tag there), version 2, whose process rows have no GPU field (M8.12: they read as
//! rows without GPU data), version 3, whose processes records have no foreground (M8.13: none), version
//! 4, whose rows have no session (M8.19: unknown), and version 5, whose rows have no `perfy run` flag
//! (DEC-99 item 4: not in a run). The reader never panics, refuses trailing data, unknown tags and versions,
//! and accepts only canonical input: for every accepted file `b` of version 6, writing the decoded trace
//! again gives `b` (an older file is written again in the canonical layout of version 6: a version 1 file
//! gives the same bytes but the version, older processes records gain the absent markers).
//! The writer applies the same checks, so everything it writes reads back.

use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::{SeriesDesc, SeriesId, SeriesKey};
use perfy_model::process::{
    Activity, GpuUse, MAX_ROWS, OtherBucket, ProcessRow, ProcessSection, ProcessTick,
};
use perfy_model::time::{TickGrid, Timestamp};
use perfy_wire::codec::{
    DecodeError, EncodeError, Reader, Wire, Writer, decode_list, decode_text, encode_list,
    encode_text,
};
use perfy_wire::frame::{PREFIX_LEN, payload_len, prefix_for};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read, Write};
use std::sync::Arc;

/// First bytes of every trace file.
pub const MAGIC: [u8; 8] = *b"PERFYTRC";
/// Format version written in the header.
pub const FORMAT_VERSION: u16 = 6;
/// The first version whose process rows carry GPU engine use (M8.12).
pub const GPU_VERSION: u16 = 3;
/// The first version whose processes records carry the foreground instance (M8.13).
pub const FOREGROUND_VERSION: u16 = 4;
/// The first version whose process rows carry the process's session (M8.19).
pub const SESSION_VERSION: u16 = 5;
/// The first version whose process rows say whether they are in a `perfy run` tree (DEC-99 item 4). Whether that
/// run is a RENDER run (`ProcessRow::run_render`, DEC-172) is not recorded: traces are development recordings, and
/// a recorded render run replays as BUILD.
pub const RUN_VERSION: u16 = 6;
/// The oldest version the reader accepts: version 1 traces (no processes record) stay readable.
pub const OLDEST_VERSION: u16 = 1;
/// Most sample groups in one trace.
pub const MAX_GROUPS: usize = 64;
/// Most series in one trace (the UI catalogue cap).
pub const MAX_SERIES: usize = 16_384;
/// Longest note in bytes.
pub const MAX_NOTE: usize = 256;
/// Longest group period: one day.
pub const MAX_PERIOD_US: u64 = 86_400_000_000;
/// Largest header record payload: 16 MiB (a full catalogue of maximal keys takes about 11 MB).
pub const MAX_HEADER_RECORD: usize = 16 * 1024 * 1024;
/// Largest frame, processes or end record payload: 64 KiB (a full 4096-sample frame takes about 61 KB,
/// 32 process rows with maximal image names about 37 KB).
pub const MAX_FRAME_RECORD: usize = 64 * 1024;
/// Longest process image name in UTF-8 bytes (the store keeps 1024 bytes, perfy-store `procs`).
pub const MAX_IMAGE_BYTES: usize = 1024;

const TAG_HEADER: u8 = 0x01;
const TAG_FRAME: u8 = 0x02;
const TAG_END: u8 = 0x03;
const TAG_PROCESSES: u8 = 0x04;

/// Initial capacity of a record buffer; it grows only as payload bytes arrive.
const READ_CHUNK: usize = 64 * 1024;

/// Where a trace comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Origin {
    /// Recorded from a real run (`perfy-collector --console --record`; `perfy export` has no `--trace`), scrubbed
    /// before it is committed.
    Recorded = 1,
    /// Built by `ScenarioBuilder` for a state that is unsafe or impractical to produce.
    Synthetic = 2,
}

impl Wire for Origin {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        w.u8(*self as u8);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            1 => Ok(Origin::Recorded),
            2 => Ok(Origin::Synthetic),
            other => Err(DecodeError::UnknownTag {
                what: "trace origin",
                tag: u64::from(other),
            }),
        }
    }
}

/// A sample group of the trace and its tick grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceGroup {
    pub id: GroupId,
    pub grid: TickGrid,
}

impl TraceGroup {
    /// A group with a period in 1 µs ..= [`MAX_PERIOD_US`].
    pub fn new(id: GroupId, period_us: i64) -> Option<TraceGroup> {
        let in_range = u64::try_from(period_us).is_ok_and(|p| (1..=MAX_PERIOD_US).contains(&p));
        let grid = TickGrid::new(period_us).filter(|_| in_range)?;
        Some(TraceGroup { id, grid })
    }
}

impl Wire for TraceGroup {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        let period = u64::try_from(self.grid.period_micros())
            .ok()
            .filter(|p| (1..=MAX_PERIOD_US).contains(p))
            .ok_or(EncodeError::Invalid("group period outside 1 µs to 1 day"))?;
        self.id.encode(w)?;
        period.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = GroupId::decode(r)?;
        let period = u64::decode(r)?;
        i64::try_from(period)
            .ok()
            .and_then(|p| TraceGroup::new(id, p))
            .ok_or(DecodeError::Invalid("group period outside 1 µs to 1 day"))
    }
}

/// One series of the trace: its id inside the trace, its group and its description.
#[derive(Debug, Clone, PartialEq)]
pub struct TraceSeries {
    pub id: SeriesId,
    pub group: GroupId,
    pub desc: SeriesDesc,
}

impl Wire for TraceSeries {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.id.encode(w)?;
        self.group.encode(w)?;
        self.desc.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(TraceSeries {
            id: SeriesId::decode(r)?,
            group: GroupId::decode(r)?,
            desc: SeriesDesc::decode(r)?,
        })
    }
}

/// What a trace contains: origin, note, sample groups and the series catalogue.
#[derive(Debug, Clone, PartialEq)]
pub struct TraceHeader {
    pub origin: Origin,
    /// For a recorded trace, the scenario; for a synthetic one, the scenario name and the reason it is
    /// synthetic. Printable ASCII, 1 to [`MAX_NOTE`] bytes.
    pub note: String,
    pub groups: Vec<TraceGroup>,
    pub series: Vec<TraceSeries>,
}

impl TraceHeader {
    /// The series with this id.
    pub fn series(&self, id: SeriesId) -> Option<&TraceSeries> {
        self.series
            .binary_search_by_key(&id, |s| s.id)
            .ok()
            .and_then(|i| self.series.get(i))
    }

    /// The group with this id.
    pub fn group(&self, id: GroupId) -> Option<&TraceGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    fn encode_body(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.origin.encode(w)?;
        encode_text(w, &self.note, "trace note", MAX_NOTE)?;
        encode_list(w, &self.groups, "trace groups", MAX_GROUPS)?;
        encode_list(w, &self.series, "trace series", MAX_SERIES)
    }

    fn decode_body(r: &mut Reader<'_>) -> Result<TraceHeader, DecodeError> {
        Ok(TraceHeader {
            origin: Origin::decode(r)?,
            note: decode_text(r, "trace note", MAX_NOTE)?,
            groups: decode_list(r, "trace groups", MAX_GROUPS)?,
            series: decode_list(r, "trace series", MAX_SERIES)?,
        })
    }
}

/// Whether `image` is an image name a trace may hold: at most [`MAX_IMAGE_BYTES`] bytes, no control
/// character and no path separator (DEC-80: image names only, never a path). The idle process has an
/// empty name.
pub fn is_image_name(image: &str) -> bool {
    image.len() <= MAX_IMAGE_BYTES
        && !image
            .chars()
            .any(|c| c.is_control() || c == '\\' || c == '/')
}

const IMAGE_RULE: &str = "process image name with a control character or a path separator";
const GPU_RULE: &str = "process GPU use outside 0 to 1";

fn is_gpu_use(g: &GpuUse) -> bool {
    [g.util_3d, g.util_compute, g.util_video_codec]
        .iter()
        .all(|v| (0.0..=1.0).contains(v))
}

fn encode_gpu(gpu: Option<&GpuUse>, w: &mut Writer) -> Result<(), EncodeError> {
    match gpu {
        None => {
            w.u8(0);
            Ok(())
        }
        Some(g) if is_gpu_use(g) => {
            w.u8(1);
            g.util_3d.encode(w)?;
            g.util_compute.encode(w)?;
            g.util_video_codec.encode(w)
        }
        Some(_) => Err(EncodeError::Invalid(GPU_RULE)),
    }
}

fn decode_gpu(r: &mut Reader<'_>) -> Result<Option<GpuUse>, DecodeError> {
    match r.u8()? {
        0 => Ok(None),
        1 => {
            let g = GpuUse {
                util_3d: f64::decode(r)?,
                util_compute: f64::decode(r)?,
                util_video_codec: f64::decode(r)?,
            };
            if !is_gpu_use(&g) {
                return Err(DecodeError::Invalid(GPU_RULE));
            }
            Ok(Some(g))
        }
        other => Err(DecodeError::UnknownTag {
            what: "process GPU use",
            tag: u64::from(other),
        }),
    }
}

fn encode_activity(activity: Activity, w: &mut Writer) {
    w.u8(match activity {
        Activity::Unknown => 0,
        Activity::Active => 1,
        Activity::Idle => 2,
    });
}

fn decode_activity(r: &mut Reader<'_>) -> Result<Activity, DecodeError> {
    match r.u8()? {
        0 => Ok(Activity::Unknown),
        1 => Ok(Activity::Active),
        2 => Ok(Activity::Idle),
        other => Err(DecodeError::UnknownTag {
            what: "process activity",
            tag: u64::from(other),
        }),
    }
}

fn encode_row(row: &ProcessRow, w: &mut Writer) -> Result<(), EncodeError> {
    if !is_image_name(&row.image) {
        return Err(EncodeError::Invalid(IMAGE_RULE));
    }
    row.pid.encode(w)?;
    row.create_time.encode(w)?;
    row.parent_pid.encode(w)?;
    encode_text(w, &row.image, "process image name", MAX_IMAGE_BYTES)?;
    row.cpu_time.encode(w)?;
    row.working_set.encode(w)?;
    row.private_bytes.encode(w)?;
    row.io_read_bytes.encode(w)?;
    row.io_write_bytes.encode(w)?;
    row.threads.encode(w)?;
    row.max_thread_busy.encode(w)?;
    row.busiest_thread_id.encode(w)?;
    row.saturated_threads.encode(w)?;
    encode_gpu(row.gpu.as_ref(), w)?;
    row.session.encode(w)?;
    row.in_run.encode(w)
}

fn decode_row(r: &mut Reader<'_>, version: u16) -> Result<ProcessRow, DecodeError> {
    let pid = u64::decode(r)?;
    let create_time = i64::decode(r)?;
    let parent_pid = u64::decode(r)?;
    let image = decode_text(r, "process image name", MAX_IMAGE_BYTES)?;
    if !is_image_name(&image) {
        return Err(DecodeError::Invalid(IMAGE_RULE));
    }
    Ok(ProcessRow {
        pid,
        create_time,
        parent_pid,
        image: Arc::from(image),
        cpu_time: Option::<i64>::decode(r)?,
        working_set: u64::decode(r)?,
        private_bytes: u64::decode(r)?,
        io_read_bytes: Option::<u64>::decode(r)?,
        io_write_bytes: Option::<u64>::decode(r)?,
        threads: u32::decode(r)?,
        max_thread_busy: Option::<f64>::decode(r)?,
        busiest_thread_id: Option::<u64>::decode(r)?,
        saturated_threads: u32::decode(r)?,
        gpu: if version >= GPU_VERSION {
            decode_gpu(r)?
        } else {
            None
        },
        session: if version >= SESSION_VERSION {
            Option::<u32>::decode(r)?
        } else {
            None
        },
        in_run: if version >= RUN_VERSION {
            bool::decode(r)?
        } else {
            false
        },
        // DEC-172: the RENDER run flag is not recorded (a trace replays a render run as BUILD).
        run_render: false,
    })
}

/// The rules of one processes record by itself: at most [`MAX_ROWS`] rows, each instance once, and a
/// foreground that is one of the rows.
fn check_rows(tick: &ProcessTick) -> Result<(), &'static str> {
    if tick.rows.len() > MAX_ROWS {
        return Err("more than MAX_ROWS process rows");
    }
    let mut seen = BTreeSet::new();
    if !tick.rows.iter().all(|row| seen.insert(row.key())) {
        return Err("a process instance appears twice in one tick");
    }
    if tick.foreground.is_some_and(|k| !seen.contains(&k)) {
        return Err("the foreground is not one of the process rows");
    }
    Ok(())
}

fn encode_section(s: &ProcessSection, w: &mut Writer) -> Result<(), EncodeError> {
    check_rows(&s.data).map_err(EncodeError::Invalid)?;
    s.group.encode(w)?;
    s.tick.encode(w)?;
    encode_activity(s.activity, w);
    w.varint(s.data.rows.len() as u64);
    for row in &s.data.rows {
        encode_row(row, w)?;
    }
    let o = &s.data.other;
    o.processes.encode(w)?;
    o.cpu_time.encode(w)?;
    o.private_bytes.encode(w)?;
    o.io_bytes.encode(w)?;
    match s.data.foreground {
        None => w.u8(0),
        Some((pid, create_time)) => {
            w.u8(1);
            pid.encode(w)?;
            create_time.encode(w)?;
        }
    }
    Ok(())
}

fn decode_section(r: &mut Reader<'_>, version: u16) -> Result<ProcessSection, DecodeError> {
    let group = GroupId::decode(r)?;
    let tick = Timestamp::decode(r)?;
    let activity = decode_activity(r)?;
    let n = r.count("process rows", MAX_ROWS)?;
    let mut rows = Vec::with_capacity(n);
    for _ in 0..n {
        rows.push(decode_row(r, version)?);
    }
    let other = OtherBucket {
        processes: u32::decode(r)?,
        cpu_time: i64::decode(r)?,
        private_bytes: u64::decode(r)?,
        io_bytes: u64::decode(r)?,
    };
    let foreground = if version >= FOREGROUND_VERSION {
        match r.u8()? {
            0 => None,
            1 => Some((u64::decode(r)?, i64::decode(r)?)),
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "process foreground",
                    tag: u64::from(other),
                });
            }
        }
    } else {
        None
    };
    let data = ProcessTick {
        rows,
        other,
        foreground,
    };
    check_rows(&data).map_err(DecodeError::Invalid)?;
    Ok(ProcessSection {
        group,
        tick,
        activity,
        data,
    })
}

/// Why a trace could not be read or written.
#[derive(Debug)]
pub enum TraceError {
    /// The input does not start with [`MAGIC`].
    BadMagic,
    /// The header names a format version this reader does not know.
    UnsupportedVersion(u16),
    /// Record `record` (0 = header, then frames and processes, then the end record) is malformed or
    /// breaks a rule.
    Decode {
        record: u64,
        error: DecodeError,
    },
    /// A value given to the writer breaks a rule of the format.
    Encode(EncodeError),
    /// The writer failed earlier; its output is incomplete.
    WriterFailed,
    Io(io::Error),
}

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TraceError::BadMagic => f.write_str("not a Perfy trace (bad magic)"),
            TraceError::UnsupportedVersion(v) => write!(f, "unsupported trace format version {v}"),
            TraceError::Decode { record, error } => write!(f, "trace record {record}: {error}"),
            TraceError::Encode(e) => write!(f, "cannot write trace: {e}"),
            TraceError::WriterFailed => f.write_str("trace writer failed earlier"),
            TraceError::Io(e) => write!(f, "trace I/O error: {e}"),
        }
    }
}

impl std::error::Error for TraceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TraceError::Decode { error, .. } => Some(error),
            TraceError::Encode(e) => Some(e),
            TraceError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<EncodeError> for TraceError {
    fn from(e: EncodeError) -> Self {
        TraceError::Encode(e)
    }
}

/// The rules shared by the reader and the writer, built from a checked header.
#[derive(Debug, Clone)]
struct Rules {
    grids: BTreeMap<GroupId, TickGrid>,
    series_group: BTreeMap<SeriesId, GroupId>,
    last: Option<(Timestamp, GroupId)>,
}

fn is_note_text(note: &str) -> bool {
    !note.is_empty() && note.len() <= MAX_NOTE && note.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

impl Rules {
    fn for_header(h: &TraceHeader) -> Result<Rules, &'static str> {
        if !is_note_text(&h.note) {
            return Err("trace note is not 1-256 printable ASCII characters");
        }
        if h.groups.len() > MAX_GROUPS || h.series.len() > MAX_SERIES {
            return Err("too many groups or series");
        }
        if !h.groups.is_sorted_by(|a, b| a.id < b.id) {
            return Err("group ids not strictly increasing");
        }
        if !h.series.is_sorted_by(|a, b| a.id < b.id) {
            return Err("series ids not strictly increasing");
        }
        let grids: BTreeMap<GroupId, TickGrid> = h.groups.iter().map(|g| (g.id, g.grid)).collect();
        let mut keys: BTreeSet<&SeriesKey> = BTreeSet::new();
        let mut series_group = BTreeMap::new();
        for s in &h.series {
            if !grids.contains_key(&s.group) {
                return Err("series in an undeclared group");
            }
            if !keys.insert(&s.desc.key) {
                return Err("duplicate series key");
            }
            series_group.insert(s.id, s.group);
        }
        Ok(Rules {
            grids,
            series_group,
            last: None,
        })
    }

    /// Checks a frame (and the processes record before it) against the header and the frames before it,
    /// and records it as the latest.
    fn accept(
        &mut self,
        frame: &GroupFrame,
        processes: Option<&ProcessSection>,
    ) -> Result<(), &'static str> {
        if processes.is_some_and(|p| (p.group, p.tick) != (frame.group, frame.tick)) {
            return Err("processes record not followed by the frame of its group and tick");
        }
        let grid = self
            .grids
            .get(&frame.group)
            .ok_or("frame of an undeclared group")?;
        if !grid.is_on_grid(frame.tick) {
            return Err("frame tick is not on its group's grid");
        }
        let order = (frame.tick, frame.group);
        if self.last.is_some_and(|last| last >= order) {
            return Err("frames not in strictly increasing (tick, group) order");
        }
        for (id, _) in &frame.samples {
            if self.series_group.get(id) != Some(&frame.group) {
                return Err("sample of a series outside the frame's group");
            }
        }
        self.last = Some(order);
        Ok(())
    }
}

fn header_payload(h: &TraceHeader) -> Result<Vec<u8>, EncodeError> {
    let mut w = Writer::new();
    w.u8(TAG_HEADER);
    FORMAT_VERSION.encode(&mut w)?;
    h.encode_body(&mut w)?;
    Ok(w.into_vec())
}

fn frame_payload(frame: &GroupFrame) -> Result<Vec<u8>, EncodeError> {
    let mut w = Writer::new();
    w.u8(TAG_FRAME);
    frame.encode(&mut w)?;
    Ok(w.into_vec())
}

fn processes_payload(section: &ProcessSection) -> Result<Vec<u8>, EncodeError> {
    let mut w = Writer::new();
    w.u8(TAG_PROCESSES);
    encode_section(section, &mut w)?;
    Ok(w.into_vec())
}

fn end_payload(frames: u64) -> Result<Vec<u8>, EncodeError> {
    let mut w = Writer::new();
    w.u8(TAG_END);
    frames.encode(&mut w)?;
    Ok(w.into_vec())
}

/// One frame of a trace with the process rows of its tick, if the trace holds them.
#[derive(Debug, Clone, PartialEq)]
pub struct TraceEntry {
    pub frame: GroupFrame,
    /// Same group and tick as `frame`.
    pub processes: Option<ProcessSection>,
}

/// Writes a trace: the magic and the header at creation, frames (with their process rows) one by one, the
/// end record at [`TraceWriter::finish`]. Every entry is checked and encoded first; a refused entry writes
/// nothing.
#[derive(Debug)]
pub struct TraceWriter<W: Write> {
    inner: W,
    rules: Rules,
    frames: u64,
    /// Bytes written so far (magic and records).
    written: u64,
    failed: bool,
}

/// Bytes of a record: the length prefix and the payload.
fn record_len(payload: &[u8]) -> u64 {
    u64::try_from(payload.len())
        .unwrap_or(u64::MAX)
        .saturating_add(PREFIX_LEN as u64)
}

impl<W: Write> TraceWriter<W> {
    pub fn new(mut inner: W, header: &TraceHeader) -> Result<TraceWriter<W>, TraceError> {
        let rules = Rules::for_header(header).map_err(EncodeError::Invalid)?;
        let payload = header_payload(header)?;
        let prefix = prefix_for(&payload, MAX_HEADER_RECORD)?;
        inner.write_all(&MAGIC).map_err(TraceError::Io)?;
        inner.write_all(&prefix).map_err(TraceError::Io)?;
        inner.write_all(&payload).map_err(TraceError::Io)?;
        Ok(TraceWriter {
            inner,
            rules,
            frames: 0,
            written: (MAGIC.len() as u64).saturating_add(record_len(&payload)),
            failed: false,
        })
    }

    fn write_records(&mut self, payloads: &[&[u8]]) -> Result<(), TraceError> {
        let mut prefixes = Vec::with_capacity(payloads.len());
        for payload in payloads {
            prefixes.push(prefix_for(payload, MAX_FRAME_RECORD)?);
        }
        for (prefix, payload) in prefixes.iter().zip(payloads) {
            let result = self
                .inner
                .write_all(prefix)
                .and_then(|()| self.inner.write_all(payload));
            if let Err(e) = result {
                self.failed = true;
                return Err(TraceError::Io(e));
            }
            self.written = self.written.saturating_add(record_len(payload));
        }
        Ok(())
    }

    /// Appends one frame. Frames must come in strictly increasing (tick, group id) order.
    pub fn write_frame(&mut self, frame: &GroupFrame) -> Result<(), TraceError> {
        self.write_entry(frame, None)
    }

    /// Appends one frame with the process rows of its group and tick (written just before the frame).
    pub fn write_entry(
        &mut self,
        frame: &GroupFrame,
        processes: Option<&ProcessSection>,
    ) -> Result<(), TraceError> {
        if self.failed {
            return Err(TraceError::WriterFailed);
        }
        let mut rules = self.rules.clone();
        rules
            .accept(frame, processes)
            .map_err(EncodeError::Invalid)?;
        let section = processes.map(processes_payload).transpose()?;
        let payload = frame_payload(frame)?;
        let next = self
            .frames
            .checked_add(1)
            .ok_or(EncodeError::Invalid("too many frames"))?;
        match &section {
            Some(s) => self.write_records(&[s, &payload])?,
            None => self.write_records(&[&payload])?,
        }
        self.rules.last = rules.last;
        self.frames = next;
        Ok(())
    }

    /// Flushes the output so that the records written so far reach it. A reader of a file cut after a flush (a
    /// killed process) streams every whole record before it, then reports the missing end record. A failed flush
    /// fails the writer.
    pub fn flush(&mut self) -> Result<(), TraceError> {
        if self.failed {
            return Err(TraceError::WriterFailed);
        }
        self.inner.flush().map_err(|e| {
            self.failed = true;
            TraceError::Io(e)
        })
    }

    /// Bytes written so far, the magic and the header included.
    pub fn bytes_written(&self) -> u64 {
        self.written
    }

    /// Frames written so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Bytes the end record adds at [`TraceWriter::finish`].
    pub fn end_record_bytes(&self) -> u64 {
        end_payload(self.frames).map_or(0, |p| record_len(&p))
    }

    /// Writes the end record and returns the output.
    pub fn finish(mut self) -> Result<W, TraceError> {
        if self.failed {
            return Err(TraceError::WriterFailed);
        }
        let payload = end_payload(self.frames)?;
        self.write_records(&[&payload])?;
        self.inner.flush().map_err(TraceError::Io)?;
        Ok(self.inner)
    }
}

/// Bytes [`TraceWriter::write_entry`] adds for this entry (records that cannot be encoded count 0: the
/// writer refuses them).
pub fn entry_len(frame: &GroupFrame, processes: Option<&ProcessSection>) -> u64 {
    let frame = frame_payload(frame).map_or(0, |p| record_len(&p));
    let section = processes
        .and_then(|s| processes_payload(s).ok())
        .map_or(0, |p| record_len(&p));
    frame.saturating_add(section)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadState {
    Frames,
    Done,
    Failed,
}

/// Streams a trace: the header is read at creation, frames one by one afterwards. Memory use is bounded by
/// the record caps, whatever the input claims. After the first error the reader yields nothing more.
#[derive(Debug)]
pub struct TraceReader<R: Read> {
    inner: R,
    header: TraceHeader,
    version: u16,
    rules: Rules,
    /// Index of the next record (0 = header).
    record: u64,
    frames: u64,
    state: ReadState,
}

/// Fills `buf` completely; `Ok(false)` if the input ended before the first byte, `Truncated` if it ended
/// after it.
fn read_full<R: Read>(inner: &mut R, buf: &mut [u8]) -> Result<bool, TraceError> {
    let mut filled = 0usize;
    while let Some(rest) = buf.get_mut(filled..).filter(|r| !r.is_empty()) {
        match inner.read(rest) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err(TraceError::Io(io::ErrorKind::UnexpectedEof.into())),
            Ok(n) => filled = filled.saturating_add(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(TraceError::Io(e)),
        }
    }
    Ok(true)
}

impl<R: Read> TraceReader<R> {
    /// Reads the magic and the header.
    pub fn new(mut inner: R) -> Result<TraceReader<R>, TraceError> {
        let mut magic = [0u8; MAGIC.len()];
        match read_full(&mut inner, &mut magic) {
            Ok(true) if magic == MAGIC => {}
            Ok(_) => return Err(TraceError::BadMagic),
            Err(TraceError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(TraceError::BadMagic);
            }
            Err(e) => return Err(e),
        }
        let decode = |error| TraceError::Decode { record: 0, error };
        let payload = read_record(&mut inner, MAX_HEADER_RECORD, 0)?;
        let mut r = Reader::new(&payload);
        let tag = r.u8().map_err(decode)?;
        if tag != TAG_HEADER {
            return Err(decode(DecodeError::UnknownTag {
                what: "header record",
                tag: u64::from(tag),
            }));
        }
        let version = u16::decode(&mut r).map_err(decode)?;
        if !(OLDEST_VERSION..=FORMAT_VERSION).contains(&version) {
            return Err(TraceError::UnsupportedVersion(version));
        }
        let header = TraceHeader::decode_body(&mut r).map_err(decode)?;
        r.finish().map_err(decode)?;
        let rules = Rules::for_header(&header).map_err(|e| decode(DecodeError::Invalid(e)))?;
        Ok(TraceReader {
            inner,
            header,
            version,
            rules,
            record: 1,
            frames: 0,
            state: ReadState::Frames,
        })
    }

    pub fn header(&self) -> &TraceHeader {
        &self.header
    }

    /// The format version of the input ([`OLDEST_VERSION`] to [`FORMAT_VERSION`]).
    pub fn version(&self) -> u16 {
        self.version
    }

    /// The next frame, or `None` after a valid end record followed by the end of the input. Process rows
    /// are checked and skipped (see [`TraceReader::next_entry`]).
    pub fn next_frame(&mut self) -> Result<Option<GroupFrame>, TraceError> {
        Ok(self.next_entry()?.map(|e| e.frame))
    }

    /// The next frame with the process rows of its tick, or `None` after a valid end record followed by
    /// the end of the input.
    pub fn next_entry(&mut self) -> Result<Option<TraceEntry>, TraceError> {
        match self.state {
            ReadState::Done => return Ok(None),
            ReadState::Failed => {
                return Err(TraceError::Decode {
                    record: self.record,
                    error: DecodeError::Invalid("the reader stopped at an earlier error"),
                });
            }
            ReadState::Frames => {}
        }
        let result = self.read_next();
        if result.is_err() {
            self.state = ReadState::Failed;
        }
        result
    }

    fn read_next(&mut self) -> Result<Option<TraceEntry>, TraceError> {
        let mut processes: Option<ProcessSection> = None;
        loop {
            let record = self.record;
            let decode = |error| TraceError::Decode { record, error };
            let payload = read_record(&mut self.inner, MAX_FRAME_RECORD, record)?;
            self.record = record.saturating_add(1);
            let mut r = Reader::new(&payload);
            match r.u8().map_err(decode)? {
                TAG_PROCESSES if self.version >= 2 => {
                    if processes.is_some() {
                        return Err(decode(DecodeError::Invalid(
                            "two processes records for one frame",
                        )));
                    }
                    let section = decode_section(&mut r, self.version).map_err(decode)?;
                    r.finish().map_err(decode)?;
                    processes = Some(section);
                }
                TAG_FRAME => {
                    let frame = GroupFrame::decode(&mut r).map_err(decode)?;
                    r.finish().map_err(decode)?;
                    self.rules
                        .accept(&frame, processes.as_ref())
                        .map_err(|e| decode(DecodeError::Invalid(e)))?;
                    self.frames = self.frames.saturating_add(1);
                    return Ok(Some(TraceEntry { frame, processes }));
                }
                TAG_END => {
                    if processes.is_some() {
                        return Err(decode(DecodeError::Invalid(
                            "processes record without its frame",
                        )));
                    }
                    let count = u64::decode(&mut r).map_err(decode)?;
                    r.finish().map_err(decode)?;
                    if count != self.frames {
                        return Err(decode(DecodeError::Invalid(
                            "end record frame count does not match",
                        )));
                    }
                    let mut probe = [0u8; 1];
                    if read_full(&mut self.inner, &mut probe)? {
                        return Err(TraceError::Decode {
                            record: self.record,
                            error: DecodeError::TrailingBytes,
                        });
                    }
                    self.state = ReadState::Done;
                    return Ok(None);
                }
                other => {
                    return Err(decode(DecodeError::UnknownTag {
                        what: "trace record",
                        tag: u64::from(other),
                    }));
                }
            }
        }
    }
}

impl<R: Read> Iterator for TraceReader<R> {
    type Item = Result<GroupFrame, TraceError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.state == ReadState::Failed {
            return None;
        }
        self.next_frame().transpose()
    }
}

/// Reads one record payload; the length is checked against `max` before anything is allocated, and the
/// buffer grows only as bytes arrive. A missing record (end of input) is `Truncated`.
fn read_record<R: Read>(inner: &mut R, max: usize, record: u64) -> Result<Vec<u8>, TraceError> {
    let decode = |error| TraceError::Decode { record, error };
    let mut prefix = [0u8; PREFIX_LEN];
    match read_full(inner, &mut prefix) {
        Ok(true) => {}
        Ok(false) => return Err(decode(DecodeError::Truncated)),
        Err(TraceError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(decode(DecodeError::Truncated));
        }
        Err(e) => return Err(e),
    }
    let len = payload_len(prefix, max).map_err(decode)?;
    let mut payload = Vec::with_capacity(len.min(READ_CHUNK));
    let want = u64::try_from(len).map_err(|_| decode(DecodeError::Truncated))?;
    inner
        .by_ref()
        .take(want)
        .read_to_end(&mut payload)
        .map_err(TraceError::Io)?;
    if payload.len() != len {
        return Err(decode(DecodeError::Truncated));
    }
    Ok(payload)
}

/// A whole trace in memory.
#[derive(Debug, Clone, PartialEq)]
pub struct Trace {
    pub header: TraceHeader,
    /// In strictly increasing (tick, group id) order.
    pub frames: Vec<GroupFrame>,
    /// The process rows of some frames, in the order of their frames: each names the group and tick of a
    /// frame, at most one per frame.
    pub processes: Vec<ProcessSection>,
}

impl Trace {
    /// Encodes the trace; refuses a header, frame or process section that breaks a rule of the format.
    pub fn to_bytes(&self) -> Result<Vec<u8>, TraceError> {
        let mut w = TraceWriter::new(Vec::new(), &self.header)?;
        let mut sections = self.processes.iter().peekable();
        for frame in &self.frames {
            let section = sections.next_if(|s| (s.group, s.tick) == (frame.group, frame.tick));
            w.write_entry(frame, section)?;
        }
        if sections.next().is_some() {
            return Err(TraceError::Encode(EncodeError::Invalid(
                "process section without a frame of its group and tick, or out of frame order",
            )));
        }
        w.finish()
    }

    /// Decodes exactly one trace from `bytes`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Trace, TraceError> {
        Trace::read(bytes)
    }

    /// Reads a whole trace from a stream (bounded per record; the frame list grows with the input).
    pub fn read<R: Read>(inner: R) -> Result<Trace, TraceError> {
        let mut reader = TraceReader::new(inner)?;
        let mut frames = Vec::new();
        let mut processes = Vec::new();
        while let Some(entry) = reader.next_entry()? {
            frames.push(entry.frame);
            processes.extend(entry.processes);
        }
        Ok(Trace {
            header: reader.header,
            frames,
            processes,
        })
    }
}
