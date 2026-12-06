//! Rows of the `event` table written by the store: clock steps, disk-full episodes, quarantined data, the
//! collector's suspend and resume records (M1b.24), inventory changes, the readers' annotations and marks, and the
//! recording and retention changes of the Settings page (#87, #88).
//!
//! The kind codes are stable and append-only (a stored code never changes meaning). The `data` column holds
//! a small payload of varints (`bytes.rs`), decoded with the same bounds checks as every blob; the event's
//! `ts` places it on the stored timeline.
//!
//! Gap labels (storage.md §5): [`gap_cause`] names why a gap of the timeline has no samples from the events
//! around it: recording stopped, a suspend, a disk-full episode, a clock step, or nothing known (the collector was
//! not running).

use crate::bytes::{DecodeError, Reader, Writer};
use perfy_model::frame::GroupId;
use perfy_model::inventory;
use perfy_model::time::Timestamp;
use rusqlite::Connection;

/// Stable codes of the `event.kind` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EventKind {
    TimeStep = 1,
    DiskFull = 2,
    Quarantine = 3,
    Suspend = 4,
    Resume = 5,
    InventoryChange = 6,
    /// A short annotation of a reader (ipc.md §6.2, M7b).
    Annotation = 7,
    /// A start or stop mark of a reader, with a `perfy run` result on a stop (ipc.md §6.2, M7b).
    Mark = 8,
    /// Recording stopped or started by a reader (#88, DEC-184).
    RecordingChange = 9,
    /// The history size changed by a reader (#87, DEC-183).
    RetentionChange = 10,
}

impl EventKind {
    pub fn from_code(code: i64) -> Option<EventKind> {
        [
            EventKind::TimeStep,
            EventKind::DiskFull,
            EventKind::Quarantine,
            EventKind::Suspend,
            EventKind::Resume,
            EventKind::InventoryChange,
            EventKind::Annotation,
            EventKind::Mark,
            EventKind::RecordingChange,
            EventKind::RetentionChange,
        ]
        .into_iter()
        .find(|k| *k as i64 == code)
    }
}

/// An event and its payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The wall clock stepped by `delta_us` (negative: backwards). With a group: the writer refused a
    /// tick of that group that was not after its last stored tick (`ts`), and keeps refusing until UTC
    /// passes it. Without a group: a step reported by the runtime (TIMECHANGE or the step detector).
    TimeStep {
        ts: Timestamp,
        group: Option<GroupId>,
        delta_us: i64,
    },
    /// Commits failed with SQLITE_FULL from `ts` until `until`; samples were kept in memory, and
    /// `dropped_frames` frames were dropped because the memory bound was reached.
    DiskFull {
        ts: Timestamp,
        until: Timestamp,
        dropped_frames: u64,
    },
    /// A stored row that failed to decode was moved to the `quarantine` table (row `quarantine_id`).
    Quarantine { ts: Timestamp, quarantine_id: i64 },
    /// The machine was about to sleep (UTC when the collector handled the Suspend); no tick until it resumes.
    Suspend { ts: Timestamp },
    /// The machine resumed (UTC when the collector handled the Resume), after a Suspend at `suspended_at` if
    /// one was seen; `assumed`: no Resume arrived within the suspend timeout.
    Resume {
        ts: Timestamp,
        suspended_at: Option<Timestamp>,
        assumed: bool,
    },
    /// An inventory fact changed between two stored snapshots (`crate::inventory`): added (`old` empty),
    /// removed (`new` empty) or changed; `ts` is when the newer snapshot was taken.
    InventoryChange {
        ts: Timestamp,
        key: String,
        old: Option<String>,
        new: Option<String>,
    },
    /// A reader's annotation of `[ts, to]` (`ts` is its start): kind code (1 note, 2 change), text and the
    /// caller's SID from its token. The text is the caller's input: shown escaped, redacted in reports.
    Annotation {
        ts: Timestamp,
        to: Timestamp,
        kind: u8,
        text: String,
        sid: String,
    },
    /// A reader's mark at `ts` (the collector's clock when it was received): start or stop of `label`, the
    /// caller's SID, on a stop sent by `perfy run` its result, and on the marks of `perfy run` the root of its
    /// process tree (DEC-99 item 4).
    Mark {
        ts: Timestamp,
        stop: bool,
        label: String,
        sid: String,
        run: Option<RunRecord>,
        root: Option<RunRoot>,
    },
    /// Recording started (`on`) or stopped at `ts` (the collector's clock when it applied the change) by the
    /// reader whose SID is `sid` (#88).
    RecordingChange {
        ts: Timestamp,
        on: bool,
        sid: String,
    },
    /// The history size changed at `ts` from the choice `old` to `new` (the codes of the Settings choices,
    /// `perfy_model::retention::Choice`, 1-7; decoding refuses 0) by the reader whose SID is `sid` (#87).
    RetentionChange {
        ts: Timestamp,
        old: u8,
        new: u8,
        sid: String,
    },
}

/// The root process of a `perfy run` tree: PID and CreateTime (FILETIME, 100 ns since 1601), the instance key
/// of the process rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunRoot {
    pub pid: u64,
    pub create_time: i64,
}

/// What `perfy run` measured (stored with its stop mark).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunRecord {
    pub wall_us: u64,
    pub exit_code: u32,
    /// CPU time of the process tree; `None` when job accounting was not available.
    pub cpu_us: Option<u64>,
}

/// Longest annotation text in bytes (120 characters of up to 4 bytes).
pub const MAX_ANNOTATION_BYTES: usize = 480;
/// Longest mark label in bytes.
pub const MAX_LABEL_BYTES: usize = 64;
/// Longest SID text (`S-1-` and up to 15 sub-authorities of 10 digits).
pub const MAX_SID_BYTES: usize = 184;

/// Writes a text as its byte length and UTF-8 bytes.
fn text(w: &mut Writer, t: &str) {
    w.varint(t.len() as u64);
    w.bytes(t.as_bytes());
}

/// Reads a text of at most `max` bytes.
fn read_text(r: &mut Reader<'_>, what: &'static str, max: usize) -> Result<String, DecodeError> {
    let n = r.count(what, max as u64)?;
    let bytes = r.bytes(n)?;
    String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Invalid(what))
}

impl Event {
    pub fn ts(&self) -> Timestamp {
        match self {
            Event::TimeStep { ts, .. }
            | Event::DiskFull { ts, .. }
            | Event::Quarantine { ts, .. }
            | Event::Suspend { ts }
            | Event::Resume { ts, .. }
            | Event::InventoryChange { ts, .. }
            | Event::Annotation { ts, .. }
            | Event::Mark { ts, .. }
            | Event::RecordingChange { ts, .. }
            | Event::RetentionChange { ts, .. } => *ts,
        }
    }

    pub fn kind(&self) -> EventKind {
        match self {
            Event::TimeStep { .. } => EventKind::TimeStep,
            Event::DiskFull { .. } => EventKind::DiskFull,
            Event::Quarantine { .. } => EventKind::Quarantine,
            Event::Suspend { .. } => EventKind::Suspend,
            Event::Resume { .. } => EventKind::Resume,
            Event::InventoryChange { .. } => EventKind::InventoryChange,
            Event::Annotation { .. } => EventKind::Annotation,
            Event::Mark { .. } => EventKind::Mark,
            Event::RecordingChange { .. } => EventKind::RecordingChange,
            Event::RetentionChange { .. } => EventKind::RetentionChange,
        }
    }

    /// The `data` payload.
    pub fn payload(&self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            Event::TimeStep {
                group, delta_us, ..
            } => {
                // 0: no group; otherwise the group id plus one.
                w.varint(group.map_or(0, |g| u64::from(g.0) + 1));
                w.zigzag(*delta_us);
            }
            Event::DiskFull {
                until,
                dropped_frames,
                ..
            } => {
                w.zigzag(until.micros());
                w.varint(*dropped_frames);
            }
            Event::Quarantine { quarantine_id, .. } => w.zigzag(*quarantine_id),
            Event::Suspend { .. } => {}
            Event::Resume {
                suspended_at,
                assumed,
                ..
            } => {
                // Bit 0: assumed; bit 1: a Suspend time follows.
                w.varint(u64::from(*assumed) | (u64::from(suspended_at.is_some()) << 1));
                if let Some(at) = suspended_at {
                    w.zigzag(at.micros());
                }
            }
            Event::InventoryChange { key, old, new, .. } => {
                // Bit 0: an old value follows; bit 1: a new value follows.
                w.varint(u64::from(old.is_some()) | (u64::from(new.is_some()) << 1));
                text(&mut w, key);
                for value in [old, new].into_iter().flatten() {
                    text(&mut w, value);
                }
            }
            Event::Annotation {
                to,
                kind,
                text: t,
                sid,
                ..
            } => {
                w.zigzag(to.micros());
                w.varint(u64::from(*kind));
                text(&mut w, t);
                text(&mut w, sid);
            }
            Event::Mark {
                stop,
                label,
                sid,
                run,
                root,
                ..
            } => {
                // Bit 0: stop; bit 1: a run result follows; bit 2: the run has a CPU time; bit 3: the root of
                // the run's process tree follows (DEC-99 item 4).
                let cpu = run.and_then(|r| r.cpu_us);
                w.varint(
                    u64::from(*stop)
                        | (u64::from(run.is_some()) << 1)
                        | (u64::from(cpu.is_some()) << 2)
                        | (u64::from(root.is_some()) << 3),
                );
                text(&mut w, label);
                text(&mut w, sid);
                if let Some(r) = run {
                    w.varint(r.wall_us);
                    w.varint(u64::from(r.exit_code));
                    if let Some(c) = cpu {
                        w.varint(c);
                    }
                }
                if let Some(root) = root {
                    w.varint(root.pid);
                    w.zigzag(root.create_time);
                }
            }
            Event::RecordingChange { on, sid, .. } => {
                // 1: started; 0: stopped.
                w.varint(u64::from(*on));
                text(&mut w, sid);
            }
            Event::RetentionChange { old, new, sid, .. } => {
                w.varint(u64::from(*old));
                w.varint(u64::from(*new));
                text(&mut w, sid);
            }
        }
        w.into_vec()
    }

    /// Decodes a stored event row.
    pub fn decode(ts: i64, kind: i64, data: &[u8]) -> Result<Event, DecodeError> {
        let ts = Timestamp::from_micros(ts);
        let mut r = Reader::new(data);
        let event = match EventKind::from_code(kind) {
            Some(EventKind::TimeStep) => {
                let group = match r.varint()? {
                    0 => None,
                    g => Some(GroupId(
                        u16::try_from(g - 1)
                            .map_err(|_| DecodeError::Invalid("group id above u16"))?,
                    )),
                };
                Event::TimeStep {
                    ts,
                    group,
                    delta_us: r.zigzag()?,
                }
            }
            Some(EventKind::DiskFull) => Event::DiskFull {
                ts,
                until: Timestamp::from_micros(r.zigzag()?),
                dropped_frames: r.varint()?,
            },
            Some(EventKind::Quarantine) => Event::Quarantine {
                ts,
                quarantine_id: r.zigzag()?,
            },
            Some(EventKind::Suspend) => Event::Suspend { ts },
            Some(EventKind::Resume) => {
                let bits = r.varint()?;
                if bits > 3 {
                    return Err(DecodeError::Invalid("unknown resume event bits"));
                }
                let suspended_at = if bits & 2 != 0 {
                    Some(Timestamp::from_micros(r.zigzag()?))
                } else {
                    None
                };
                Event::Resume {
                    ts,
                    suspended_at,
                    assumed: bits & 1 != 0,
                }
            }
            Some(EventKind::InventoryChange) => {
                let bits = r.varint()?;
                if bits > 3 || bits == 0 {
                    return Err(DecodeError::Invalid("inventory change bits"));
                }
                let key = read_text(&mut r, "inventory key", inventory::MAX_KEY)?;
                if !inventory::is_valid_key(&key) {
                    return Err(DecodeError::Invalid("inventory key"));
                }
                let mut value = |present: bool| -> Result<Option<String>, DecodeError> {
                    if !present {
                        return Ok(None);
                    }
                    let v = read_text(&mut r, "inventory value", inventory::MAX_VALUE)?;
                    if inventory::is_valid_value(&v) {
                        Ok(Some(v))
                    } else {
                        Err(DecodeError::Invalid("inventory value"))
                    }
                };
                let old = value(bits & 1 != 0)?;
                let new = value(bits & 2 != 0)?;
                Event::InventoryChange { ts, key, old, new }
            }
            Some(EventKind::Annotation) => {
                let to = Timestamp::from_micros(r.zigzag()?);
                if to < ts {
                    return Err(DecodeError::Invalid("annotation ends before it starts"));
                }
                let kind = u8::try_from(r.varint()?)
                    .map_err(|_| DecodeError::Invalid("annotation kind"))?;
                Event::Annotation {
                    ts,
                    to,
                    kind,
                    text: read_text(&mut r, "annotation text", MAX_ANNOTATION_BYTES)?,
                    sid: read_text(&mut r, "caller SID", MAX_SID_BYTES)?,
                }
            }
            Some(EventKind::Mark) => {
                let bits = r.varint()?;
                if bits > 15 || (bits & 4 != 0 && bits & 2 == 0) || (bits & 2 != 0 && bits & 1 == 0)
                {
                    return Err(DecodeError::Invalid("mark bits"));
                }
                let label = read_text(&mut r, "mark label", MAX_LABEL_BYTES)?;
                let sid = read_text(&mut r, "caller SID", MAX_SID_BYTES)?;
                let run = if bits & 2 != 0 {
                    let wall_us = r.varint()?;
                    let exit_code = u32::try_from(r.varint()?)
                        .map_err(|_| DecodeError::Invalid("exit code above u32"))?;
                    let cpu_us = if bits & 4 != 0 {
                        Some(r.varint()?)
                    } else {
                        None
                    };
                    Some(RunRecord {
                        wall_us,
                        exit_code,
                        cpu_us,
                    })
                } else {
                    None
                };
                let root = if bits & 8 != 0 {
                    Some(RunRoot {
                        pid: r.varint()?,
                        create_time: r.zigzag()?,
                    })
                } else {
                    None
                };
                Event::Mark {
                    ts,
                    stop: bits & 1 != 0,
                    label,
                    sid,
                    run,
                    root,
                }
            }
            Some(EventKind::RecordingChange) => {
                let on = match r.varint()? {
                    0 => false,
                    1 => true,
                    _ => return Err(DecodeError::Invalid("recording change state")),
                };
                Event::RecordingChange {
                    ts,
                    on,
                    sid: read_text(&mut r, "caller SID", MAX_SID_BYTES)?,
                }
            }
            Some(EventKind::RetentionChange) => {
                let mut choice = || -> Result<u8, DecodeError> {
                    u8::try_from(r.varint()?)
                        .ok()
                        .filter(|c| *c != 0)
                        .ok_or(DecodeError::Invalid("history choice"))
                };
                let old = choice()?;
                let new = choice()?;
                Event::RetentionChange {
                    ts,
                    old,
                    new,
                    sid: read_text(&mut r, "caller SID", MAX_SID_BYTES)?,
                }
            }
            None => return Err(DecodeError::Invalid("unknown event kind")),
        };
        r.finish()?;
        Ok(event)
    }
}

/// Inserts an event row.
pub fn insert(conn: &Connection, event: &Event) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, ?3)",
        (event.ts().micros(), event.kind() as i64, event.payload()),
    )?;
    Ok(())
}

/// Event rows one read loads at most (Sessions review Info item): a range with more keeps the newest, and the
/// reader says how many it left out. Events are rare (changes, annotations, marks, sleeps); 50 000 rows of a
/// 31-day range is far beyond what a PC writes (an annotation flood is limited to 1000 a day per user).
pub const MAX_EVENT_ROWS: usize = 50_000;

/// What [`load_range_capped`] read.
#[derive(Debug, Default)]
pub struct EventRead {
    /// In id order.
    pub events: Vec<Event>,
    /// Older rows of the range beyond the cap, not read.
    pub left_out: u64,
}

/// The events whose `ts` lies in `[from, to]`, plus disk-full episodes that started earlier and reach into
/// it, in id order; rows that fail to decode are left out. At most [`MAX_EVENT_ROWS`] rows of the range, the
/// newest ([`load_range_capped`]).
pub fn load_range(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<Vec<Event>> {
    Ok(load_range_capped(conn, from, to, MAX_EVENT_ROWS)?.events)
}

/// Event rows before a time that the reads of the state in force at that time look at, at most (R476-B3): the
/// disk-full episodes that started before a range and reach into it ([`load_range_capped`]), and the last recording
/// change at or before a gap ([`last_recording_change_within`]). Both filter on `kind`, which no index holds
/// (`event_ts` is on `ts` only), so without a bound they walked every older event row, at each `Timeline`,
/// `Advice`, `Sessions` and series query with a gap; R479 measured 185 ms over 1 476 620 events. The newest rows
/// before the time are read through `event_ts`, their ids only, then looked up. Bounded by rows, not by time: a
/// recording stop or a disk-full episode that lasts weeks writes few events (no sample, no inventory reading while
/// recording is stopped; the notes of the readers are at most 1000 a day per account), so its row is found whatever
/// its age unless that many events came after it. An index on `(kind, ts)` would need schema v3, which every
/// earlier build refuses to open (as for R479-F1).
pub const LOOKBACK_ROWS: usize = 10_000;

/// The statement of [`load_range_capped`] (SOAK-REVIEW-FIX L1, BC-942): the newest `?4` rows of the range (their
/// ids picked from the `ts` index, so only those rows' payloads are read), the disk-full rows among the newest `?5`
/// rows before it (one per episode; the ones that end before `from` are dropped after decoding; R476-B3: their ids
/// picked from the `ts` index, where the filter on `kind` walked every older row), and one row with no id that
/// carries the count of the range rows, read from the `ts` index alone. A window count (`count(*) OVER ()`)
/// would materialise every row of the range, payloads included, before the limit.
const RANGE_CAPPED_SQL: &str = "SELECT id, ts, kind, coalesce(data, x''), NULL FROM event WHERE id IN \
     (SELECT id FROM event WHERE ts >= ?1 AND ts <= ?2 ORDER BY id DESC LIMIT ?4) \
     UNION ALL SELECT id, ts, kind, coalesce(data, x''), NULL FROM event WHERE id IN \
     (SELECT id FROM event WHERE ts < ?1 ORDER BY ts DESC LIMIT ?5) AND kind = ?3 \
     UNION ALL SELECT NULL, NULL, NULL, NULL, count(*) FROM event WHERE ts >= ?1 AND ts <= ?2";

/// One row of [`RANGE_CAPPED_SQL`]: an event (id, ts, kind, payload) or the count row.
type CappedRow = (
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<Vec<u8>>,
    Option<i64>,
);

/// [`load_range`] with at most `cap` rows of the range: the newest are read and the older ones counted (one
/// statement, so the rows and the count come from one snapshot, BC-99). Disk-full episodes from before `from`
/// that reach into the range are read beside them, among the [`LOOKBACK_ROWS`] newest rows before it, and are not
/// counted against the cap.
pub fn load_range_capped(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    cap: usize,
) -> rusqlite::Result<EventRead> {
    load_range_looking_back(conn, (from, to), cap, LOOKBACK_ROWS)
}

/// [`load_range_capped`] with the disk-full episodes looked for among the `lookback` newest rows before `from`.
pub(crate) fn load_range_looking_back(
    conn: &Connection,
    (from, to): (Timestamp, Timestamp),
    cap: usize,
    lookback: usize,
) -> rusqlite::Result<EventRead> {
    let mut st = conn.prepare(RANGE_CAPPED_SQL)?;
    let limit = i64::try_from(cap).unwrap_or(i64::MAX);
    let lookback = i64::try_from(lookback).unwrap_or(i64::MAX);
    let rows = st
        .query_map(
            (
                from.micros(),
                to.micros(),
                EventKind::DiskFull as i64,
                limit,
                lookback,
            ),
            |r| -> rusqlite::Result<CappedRow> {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut total = 0u64;
    let mut read_in_range = 0u64;
    let mut events: Vec<(i64, i64, i64, Vec<u8>)> = Vec::with_capacity(rows.len());
    for (id, ts, kind, data, count) in rows {
        match (id, ts, kind, count) {
            (Some(id), Some(ts), Some(kind), _) => {
                if ts >= from.micros() {
                    read_in_range = read_in_range.saturating_add(1);
                }
                events.push((id, ts, kind, data.unwrap_or_default()));
            }
            (None, _, _, Some(n)) => total = u64::try_from(n).unwrap_or(0),
            _ => {}
        }
    }
    events.sort_unstable_by_key(|e| e.0);
    Ok(EventRead {
        events: events
            .into_iter()
            .filter_map(|(_, ts, kind, data)| Event::decode(ts, kind, &data).ok())
            .filter(|e| match e {
                Event::DiskFull { until, .. } => *until >= from,
                _ => true,
            })
            .collect(),
        left_out: total.saturating_sub(read_in_range),
    })
}

/// Why a gap of the timeline has no samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapCause {
    /// A reader stopped recording (#88): the gap starts while stopped, or a stop lies in it.
    RecordingStopped,
    /// The machine slept: a Suspend or Resume record lies in the gap.
    Suspend,
    /// Commits failed with SQLITE_FULL and frames were dropped.
    DiskFull,
    /// The wall clock stepped forward.
    ClockStep,
    /// No record explains it (the collector was not running, or crashed).
    Unknown,
}

impl GapCause {
    pub fn label(self) -> &'static str {
        match self {
            GapCause::RecordingStopped => "recording stopped",
            GapCause::Suspend => "suspend",
            GapCause::DiskFull => "disk full",
            GapCause::ClockStep => "clock step",
            GapCause::Unknown => "no data",
        }
    }
}

/// The cause of the gap `[from, to]` (from the last tick before it to the first tick after it) according to
/// `events`, in this order: recording stopped (the last recording change at or before `from` is a stop, or a stop
/// lies in the gap; a reader's choice explains the gap before anything that happened during it), a Suspend or
/// Resume in the gap (or a Resume whose Suspend is in it), a disk-full episode overlapping it, a forward clock step
/// in it. `events` are in id order and include the last recording change before the gap
/// ([`last_recording_change`]).
pub fn gap_cause(events: &[Event], from: Timestamp, to: Timestamp) -> GapCause {
    let inside = |t: Timestamp| t >= from && t <= to;
    // The state at `from`: the latest change at or before it (the later row on equal times).
    let mut state: Option<(Timestamp, bool)> = None;
    let mut stop_inside = false;
    for e in events {
        if let Event::RecordingChange { ts, on, .. } = e {
            if *ts <= from && state.is_none_or(|(t, _)| *ts >= t) {
                state = Some((*ts, *on));
            }
            stop_inside |= !*on && inside(*ts);
        }
    }
    if stop_inside || state.is_some_and(|(_, on)| !on) {
        return GapCause::RecordingStopped;
    }
    let suspend = events.iter().any(|e| match e {
        Event::Suspend { ts } => inside(*ts),
        Event::Resume {
            ts, suspended_at, ..
        } => inside(*ts) || suspended_at.is_some_and(inside),
        _ => false,
    });
    if suspend {
        return GapCause::Suspend;
    }
    let full = events.iter().any(|e| match e {
        Event::DiskFull { ts, until, .. } => *ts <= to && *until >= from,
        _ => false,
    });
    if full {
        return GapCause::DiskFull;
    }
    let step = events
        .iter()
        .any(|e| matches!(e, Event::TimeStep { ts, delta_us, .. } if inside(*ts) && *delta_us > 0));
    if step {
        return GapCause::ClockStep;
    }
    GapCause::Unknown
}

/// The statement of [`last_recording_change_within`]: the recording changes among the newest `?3` rows at or before
/// `?1`, their ids picked from the `ts` index (R476-B3). The latest is chosen in Rust: an outer `ORDER BY ts` could
/// make the planner walk the whole index in order instead of looking the few ids up.
const RECORDING_NEAR_SQL: &str = "SELECT id, ts, coalesce(data, x'') FROM event WHERE id IN \
     (SELECT id FROM event WHERE ts <= ?1 ORDER BY ts DESC, id DESC LIMIT ?3) AND kind = ?2";

/// [`last_recording_change`] among the `rows` newest event rows at or before `at` (R476-B3, [`LOOKBACK_ROWS`]): the
/// request paths' read ([`crate::view::StoreView::gap_causes`]); `None` when none of them is a recording change
/// that decodes. The host's read at its start, which decides whether recording is stopped, keeps the whole walk.
pub fn last_recording_change_within(
    conn: &Connection,
    at: Timestamp,
    rows: usize,
) -> rusqlite::Result<Option<Event>> {
    let mut st = conn.prepare(RECORDING_NEAR_SQL)?;
    let limit = i64::try_from(rows).unwrap_or(i64::MAX);
    let mut found = st
        .query_map(
            (at.micros(), EventKind::RecordingChange as i64, limit),
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    // The later row on equal times, as `last_recording_change` reads them.
    found.sort_unstable_by_key(|(id, ts, _)| (*ts, *id));
    Ok(found
        .into_iter()
        .rev()
        .find_map(|(_, ts, data)| Event::decode(ts, EventKind::RecordingChange as i64, &data).ok()))
}

/// The latest recording change at or before `at` (the later row on equal times), if any: whether recording was
/// stopped at `at` ([`gap_cause`]). Rows that fail to decode are skipped. Reads the `ts` index backwards from `at`
/// to the first recording change, every older row when there is none: the host's read at its start; the request
/// paths read [`last_recording_change_within`].
pub fn last_recording_change(conn: &Connection, at: Timestamp) -> rusqlite::Result<Option<Event>> {
    let mut st = conn.prepare(
        "SELECT ts, coalesce(data, x'') FROM event WHERE ts <= ?1 AND kind = ?2 ORDER BY ts DESC, id DESC",
    )?;
    let mut rows = st.query((at.micros(), EventKind::RecordingChange as i64))?;
    while let Some(r) = rows.next()? {
        let data: Vec<u8> = r.get(1)?;
        if let Ok(e) = Event::decode(r.get(0)?, EventKind::RecordingChange as i64, &data) {
            return Ok(Some(e));
        }
    }
    Ok(None)
}

/// The history choice codes a rejected or unreadable settings file may have kept (206b, DEC-193): the new choice of
/// the newest history change (by row id, the order the collector applied them), and the old and new choices of
/// every history change at or after `since` (a change that may still be in its grace, RS-1). Rows that fail to
/// decode are skipped. Reads every history change once (at most 100 per reader and day, kept with the history tier).
pub fn retention_codes_to_keep(conn: &Connection, since: Timestamp) -> rusqlite::Result<Vec<u8>> {
    let mut st =
        conn.prepare("SELECT ts, coalesce(data, x'') FROM event WHERE kind = ?1 ORDER BY id DESC")?;
    let mut rows = st.query([EventKind::RetentionChange as i64])?;
    let mut codes = Vec::new();
    let mut newest = true;
    while let Some(r) = rows.next()? {
        let data: Vec<u8> = r.get(1)?;
        let Ok(Event::RetentionChange { ts, old, new, .. }) =
            Event::decode(r.get(0)?, EventKind::RetentionChange as i64, &data)
        else {
            continue;
        };
        if newest {
            codes.push(new);
            newest = false;
        }
        if ts >= since {
            codes.extend([old, new]);
        }
    }
    Ok(codes)
}

/// The newest history change (by row id, as [`retention_codes_to_keep`] reads them) that decodes, if any: the
/// collector compares it with the settings file at start (208).
pub fn last_retention_change(conn: &Connection) -> rusqlite::Result<Option<Event>> {
    let mut st =
        conn.prepare("SELECT ts, coalesce(data, x'') FROM event WHERE kind = ?1 ORDER BY id DESC")?;
    let mut rows = st.query([EventKind::RetentionChange as i64])?;
    while let Some(r) = rows.next()? {
        let data: Vec<u8> = r.get(1)?;
        if let Ok(e) = Event::decode(r.get(0)?, EventKind::RetentionChange as i64, &data) {
            return Ok(Some(e));
        }
    }
    Ok(None)
}

/// Every event in id order (rows that fail to decode are returned as errors in place).
pub fn load(conn: &Connection) -> rusqlite::Result<Vec<Result<Event, DecodeError>>> {
    let mut st = conn.prepare("SELECT ts, kind, coalesce(data, x'') FROM event ORDER BY id")?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .map(|(ts, kind, data)| Event::decode(ts, kind, &data))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_codes_are_stable() {
        assert_eq!(
            [
                EventKind::TimeStep,
                EventKind::DiskFull,
                EventKind::Quarantine,
                EventKind::Suspend,
                EventKind::Resume,
                EventKind::InventoryChange,
                EventKind::Annotation,
                EventKind::Mark,
                EventKind::RecordingChange,
                EventKind::RetentionChange,
            ]
            .map(|k| k as u8),
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
        );
        assert_eq!(EventKind::from_code(0), None);
        assert_eq!(EventKind::from_code(11), None);
    }

    #[test]
    fn events_round_trip_and_bad_payloads_are_errors() {
        let t = Timestamp::from_micros(-5);
        for event in [
            Event::TimeStep {
                ts: t,
                group: Some(GroupId(u16::MAX)),
                delta_us: i64::MIN,
            },
            Event::TimeStep {
                ts: t,
                group: None,
                delta_us: 3_600_000_000,
            },
            Event::DiskFull {
                ts: t,
                until: Timestamp::from_micros(i64::MAX),
                dropped_frames: u64::MAX,
            },
            Event::Quarantine {
                ts: t,
                quarantine_id: 7,
            },
            Event::Resume {
                ts: t,
                suspended_at: Some(Timestamp::from_micros(i64::MIN)),
                assumed: true,
            },
            Event::Resume {
                ts: t,
                suspended_at: None,
                assumed: false,
            },
            Event::InventoryChange {
                ts: t,
                key: "gpu.0.bar_max".to_owned(),
                old: Some("256 MiB".to_owned()),
                new: Some("16 GiB".to_owned()),
            },
            Event::InventoryChange {
                ts: t,
                key: "display.1.mode".to_owned(),
                old: None,
                new: Some(String::new()),
            },
            Event::InventoryChange {
                ts: t,
                key: "path.03.dir".to_owned(),
                old: Some(r"C:\Tools".to_owned()),
                new: None,
            },
            Event::Annotation {
                ts: t,
                to: Timestamp::from_micros(i64::MAX),
                kind: 2,
                text: "EXPO enabled in the BIOS".to_owned(),
                sid: "S-1-5-21-1-2-3-1001".to_owned(),
            },
            Event::Mark {
                ts: t,
                stop: false,
                label: "cargo build".to_owned(),
                sid: "S-1-5-21-1-2-3-1001".to_owned(),
                run: None,
                root: Some(RunRoot {
                    pid: 4242,
                    create_time: 134_041_368_000_000_000,
                }),
            },
            Event::Mark {
                ts: t,
                stop: true,
                label: "cargo build".to_owned(),
                sid: "S-1-5-21-1-2-3-1001".to_owned(),
                run: Some(RunRecord {
                    wall_us: u64::MAX,
                    exit_code: u32::MAX,
                    cpu_us: Some(7),
                }),
                root: Some(RunRoot {
                    pid: u64::MAX,
                    create_time: i64::MIN,
                }),
            },
            Event::Mark {
                ts: t,
                stop: true,
                label: "x".to_owned(),
                sid: String::new(),
                run: Some(RunRecord {
                    wall_us: 1,
                    exit_code: 0,
                    cpu_us: None,
                }),
                root: None,
            },
            Event::RecordingChange {
                ts: t,
                on: false,
                sid: "S-1-5-21-1-2-3-1001".to_owned(),
            },
            Event::RecordingChange {
                ts: t,
                on: true,
                sid: String::new(),
            },
            Event::RetentionChange {
                ts: t,
                old: 6,
                new: 1,
                sid: "S-1-5-21-1-2-3-1001".to_owned(),
            },
            Event::RetentionChange {
                ts: t,
                old: 255,
                new: 2,
                sid: String::new(),
            },
        ] {
            let payload = event.payload();
            assert_eq!(
                Event::decode(t.micros(), event.kind() as i64, &payload),
                Ok(event.clone())
            );
            let mut longer = payload.clone();
            longer.push(0);
            assert!(Event::decode(t.micros(), event.kind() as i64, &longer).is_err());
            assert!(
                Event::decode(
                    t.micros(),
                    event.kind() as i64,
                    &payload[..payload.len() - 1]
                )
                .is_err()
            );
        }
        assert!(Event::decode(0, 11, &[]).is_err());
        // Recording changes: a state of 0 or 1; retention changes: choices of 1-255; SIDs of at most 184 bytes.
        assert!(Event::decode(0, 9, &[2, 0]).is_err(), "recording state 2");
        assert!(
            Event::decode(0, 10, &[0, 1, 0]).is_err(),
            "history choice 0"
        );
        assert!(
            Event::decode(0, 10, &[0x80, 0x02, 1, 0]).is_err(),
            "history choice 256"
        );
        let mut long = vec![1, 185, 1];
        long.extend(std::iter::repeat_n(b'1', 185));
        assert!(Event::decode(0, 9, &long).is_err(), "SID above 184 bytes");
        assert_eq!(
            Event::decode(3, 4, &[]),
            Ok(Event::Suspend {
                ts: Timestamp::from_micros(3)
            })
        );
        assert!(
            Event::decode(3, 4, &[0]).is_err(),
            "a suspend has no payload"
        );
        assert!(Event::decode(3, 5, &[4]).is_err(), "unknown resume bits");
        // Inventory changes: no value at all, a bad key, a control character or an over-long key are refused.
        assert!(
            Event::decode(0, 6, &[0, 1, b'a']).is_err(),
            "neither old nor new"
        );
        assert!(
            Event::decode(0, 6, &[2, 1, b'A', 0]).is_err(),
            "upper-case key"
        );
        assert!(
            Event::decode(0, 6, &[2, 1, b'a', 1, 7]).is_err(),
            "control character"
        );
        let mut long = vec![2, 97];
        long.extend(std::iter::repeat_n(b'a', 97));
        long.push(0);
        assert!(Event::decode(0, 6, &long).is_err(), "key above 96 bytes");
        // Annotations end at or after their start; marks: a run belongs to a stop, a CPU time to a run.
        assert!(
            Event::decode(10, 7, &[9, 1, 1, b'a', 0]).is_err(),
            "ends before it starts"
        );
        assert!(
            Event::decode(0, 8, &[2, 1, b'a', 0, 1, 0]).is_err(),
            "run on a start"
        );
        assert!(
            Event::decode(0, 8, &[5, 1, b'a', 0]).is_err(),
            "CPU time without a run"
        );
        assert!(
            Event::decode(0, 8, &[8, 1, b'a', 0]).is_err(),
            "unknown mark bits"
        );
        let mut long = vec![1, 65];
        long.extend(std::iter::repeat_n(b'a', 65));
        long.push(0);
        assert!(Event::decode(0, 8, &long).is_err(), "label above 64 bytes");
        // Group id 65536 + 1 does not fit.
        assert!(Event::decode(0, 1, &[0x81, 0x80, 0x04, 0]).is_err());
    }

    /// Sessions review Info item: over the cap the newest rows are read, in id order, with the count left out.
    #[test]
    fn a_capped_read_keeps_the_newest_rows_and_counts_the_rest() {
        let dir = perfy_testkit::TestDir::new("event-cap");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        for s in 1..=5 {
            insert(
                &conn,
                &Event::Suspend {
                    ts: Timestamp::from_secs(s),
                },
            )
            .expect("insert");
        }
        let (from, to) = (Timestamp::from_secs(0), Timestamp::from_secs(10));
        let read = load_range_capped(&conn, from, to, 3).expect("read");
        assert_eq!(
            (read.events, read.left_out),
            (
                (3..=5)
                    .map(|s| Event::Suspend {
                        ts: Timestamp::from_secs(s)
                    })
                    .collect(),
                2
            )
        );
        let all = load_range_capped(&conn, from, to, 10).expect("read");
        assert_eq!((all.events.len(), all.left_out), (5, 0));
        let none = load_range_capped(&conn, Timestamp::from_secs(20), Timestamp::from_secs(30), 3)
            .expect("read");
        assert_eq!((none.events.len(), none.left_out), (0, 0));
    }

    /// SOAK-REVIEW-FIX L1 (BC-942): over the cap, the note counts only the range rows left out, never a disk-full
    /// episode from before the range that ended before it; one that reaches into the range is read.
    #[test]
    fn the_cap_note_counts_only_range_rows_left_out() {
        let dir = perfy_testkit::TestDir::new("event-cap-note");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let s = Timestamp::from_secs;
        let full = |ts, until| Event::DiskFull {
            ts: s(ts),
            until: s(until),
            dropped_frames: 1,
        };
        insert(&conn, &full(1, 2)).expect("insert");
        insert(&conn, &full(3, 150)).expect("insert");
        for t in 100..120 {
            insert(&conn, &Event::Suspend { ts: s(t) }).expect("insert");
        }
        insert(&conn, &full(4, 5)).expect("insert");
        let read = load_range_capped(&conn, s(100), s(200), 5).expect("read");
        let mut want = vec![full(3, 150)];
        want.extend((115..120).map(|t| Event::Suspend { ts: s(t) }));
        assert_eq!((read.events, read.left_out), (want, 15));
    }

    /// SOAK-REVIEW-FIX L1 (BC-942): the count and the choice of the newest rows come from the `ts` index alone
    /// (no payload), and no part of the statement scans the whole table.
    #[test]
    fn the_capped_read_counts_from_the_index() {
        let dir = perfy_testkit::TestDir::new("event-cap-plan");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let plan = crate::testutil::query_plan(&conn, RANGE_CAPPED_SQL);
        assert_eq!(
            plan.iter()
                .filter(|l| l.contains("USING COVERING INDEX event_ts (ts>? AND ts<?)"))
                .count(),
            2,
            "the count and the choice of the newest ids: {plan:?}"
        );
        assert!(
            !plan
                .iter()
                .any(|l| l.starts_with("SCAN event") && !l.contains("INDEX")),
            "{plan:?}"
        );
    }

    /// R476-B3 (the class of R479-F1): the reads of the state in force before a range (disk-full episodes, the last
    /// recording change) pick the newest older rows from the `ts` index alone and look their ids up. They filtered on
    /// `kind`, which no index holds, and walked every older row through `event_ts` (`USING INDEX event_ts (ts<?)`).
    #[test]
    fn the_reads_before_a_range_pick_the_newest_older_rows_from_the_index() {
        let dir = perfy_testkit::TestDir::new("event-lookback-plan");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let walks = |plan: &[String]| {
            plan.iter().any(|l| {
                l.contains("USING INDEX event_ts")
                    || (l.starts_with("SCAN event") && !l.contains("COVERING"))
            })
        };
        let picks = |plan: &[String], range: &str| {
            plan.iter()
                .any(|l| l.contains(&format!("USING COVERING INDEX event_ts ({range})")))
        };
        let range = crate::testutil::query_plan(&conn, RANGE_CAPPED_SQL);
        let recording = crate::testutil::query_plan(&conn, RECORDING_NEAR_SQL);
        assert_eq!(
            (
                picks(&range, "ts<?"),
                walks(&range),
                picks(&recording, "ts<?"),
                walks(&recording)
            ),
            (true, false, true, false),
            "{range:#?} {recording:#?}"
        );
    }

    /// R476-B3: a disk-full episode that reaches into the range is read among the newest rows before it, and not
    /// beyond them.
    #[test]
    fn a_disk_full_episode_is_looked_for_among_the_newest_rows_before_the_range() {
        let dir = perfy_testkit::TestDir::new("event-lookback-full");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let s = Timestamp::from_secs;
        let full = Event::DiskFull {
            ts: s(1),
            until: s(150),
            dropped_frames: 1,
        };
        insert(&conn, &full).expect("insert");
        for t in 10..15 {
            insert(&conn, &Event::Suspend { ts: s(t) }).expect("insert");
        }
        let read = |lookback| {
            load_range_looking_back(&conn, (s(100), s(200)), 10, lookback)
                .expect("read")
                .events
        };
        assert_eq!((read(6), read(5)), (vec![full], Vec::new()));
    }

    /// R476-B3: the last recording change at or before a time is the one `last_recording_change` reads (the later
    /// row on equal times) when it is among the newest rows before that time, and none beyond them.
    #[test]
    fn the_last_recording_change_is_looked_for_among_the_newest_rows() {
        let dir = perfy_testkit::TestDir::new("event-lookback-recording");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let s = Timestamp::from_secs;
        let change = |on| Event::RecordingChange {
            ts: s(5),
            on,
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
        };
        insert(&conn, &change(false)).expect("insert");
        insert(&conn, &change(true)).expect("insert");
        for t in 10..15 {
            insert(&conn, &Event::Suspend { ts: s(t) }).expect("insert");
        }
        let within = |rows| last_recording_change_within(&conn, s(20), rows).expect("read");
        assert_eq!(
            (
                within(7),
                within(6),
                within(5),
                last_recording_change(&conn, s(20)).expect("read")
            ),
            (
                Some(change(true)),
                Some(change(true)),
                None,
                Some(change(true))
            )
        );
    }

    #[test]
    fn gap_causes_follow_the_events_in_and_around_the_gap() {
        let t = Timestamp::from_micros;
        let (from, to) = (t(100), t(200));
        let cause = |events: &[Event]| gap_cause(events, from, to);
        assert_eq!(cause(&[]), GapCause::Unknown);
        assert_eq!(cause(&[Event::Suspend { ts: t(150) }]), GapCause::Suspend);
        assert_eq!(cause(&[Event::Suspend { ts: t(250) }]), GapCause::Unknown);
        let resume = |ts: i64, suspended_at: Option<i64>| Event::Resume {
            ts: t(ts),
            suspended_at: suspended_at.map(t),
            assumed: false,
        };
        assert_eq!(cause(&[resume(199, None)]), GapCause::Suspend);
        assert_eq!(
            cause(&[resume(260, Some(120))]),
            GapCause::Suspend,
            "the Suspend time of a later Resume"
        );
        let full = |ts, until| Event::DiskFull {
            ts: t(ts),
            until: t(until),
            dropped_frames: 3,
        };
        assert_eq!(cause(&[full(50, 120)]), GapCause::DiskFull);
        assert_eq!(cause(&[full(50, 90)]), GapCause::Unknown);
        let step = |ts, delta_us| Event::TimeStep {
            ts: t(ts),
            group: None,
            delta_us,
        };
        assert_eq!(cause(&[step(150, 60)]), GapCause::ClockStep);
        assert_eq!(
            cause(&[step(150, -60)]),
            GapCause::Unknown,
            "a backward step leaves no gap"
        );
        assert_eq!(
            cause(&[step(150, 60), full(50, 120), Event::Suspend { ts: t(110) }]),
            GapCause::Suspend,
            "a suspend explains the gap first"
        );
        assert_eq!(GapCause::Suspend.label(), "suspend");
    }

    /// #88: a gap is "recording stopped" when the last recording change at or before its start is a stop, or a
    /// stop lies in it; a later start, or a start alone, leaves the other causes.
    #[test]
    fn a_gap_after_a_stop_without_a_start_is_recording_stopped() {
        let t = Timestamp::from_micros;
        let (from, to) = (t(100), t(200));
        let cause = |events: &[Event]| gap_cause(events, from, to);
        let change = |ts: i64, on: bool| Event::RecordingChange {
            ts: t(ts),
            on,
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
        };
        assert_eq!(
            [
                cause(&[change(50, false)]),
                cause(&[change(150, false)]),
                cause(&[change(50, false), change(80, true)]),
                cause(&[change(50, false), change(80, true), change(120, false)]),
                cause(&[change(50, true)]),
                cause(&[change(250, false)]),
                cause(&[change(50, false), Event::Suspend { ts: t(150) }]),
                cause(&[change(80, true), change(80, false)]),
            ],
            [
                GapCause::RecordingStopped,
                GapCause::RecordingStopped,
                GapCause::Unknown,
                GapCause::RecordingStopped,
                GapCause::Unknown,
                GapCause::Unknown,
                GapCause::RecordingStopped,
                GapCause::RecordingStopped,
            ]
        );
    }

    /// The latest recording change at or before a time is found however far back it is.
    #[test]
    fn the_last_recording_change_before_a_time_is_found() {
        let dir = perfy_testkit::TestDir::new("event-recording");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let s = Timestamp::from_secs;
        let change = |ts: i64, on: bool| Event::RecordingChange {
            ts: s(ts),
            on,
            sid: String::new(),
        };
        for e in [
            change(10, false),
            Event::Suspend { ts: s(20) },
            change(30, true),
            change(30, false),
            Event::Suspend { ts: s(40) },
        ] {
            insert(&conn, &e).expect("insert");
        }
        assert_eq!(
            [
                last_recording_change(&conn, s(5)).expect("read"),
                last_recording_change(&conn, s(25)).expect("read"),
                last_recording_change(&conn, s(100)).expect("read"),
            ],
            [None, Some(change(10, false)), Some(change(30, false))]
        );
    }

    /// 206b: the newest history change's new choice (by row id, even with an older time), and both choices of the
    /// changes since a time; an undecodable row is skipped.
    #[test]
    fn the_history_choices_to_keep_after_a_rejected_file_are_found() {
        let dir = perfy_testkit::TestDir::new("event-retention-codes");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let s = Timestamp::from_secs;
        assert_eq!(retention_codes_to_keep(&conn, s(0)).expect("read"), []);
        let change = |ts: i64, old: u8, new: u8| Event::RetentionChange {
            ts: s(ts),
            old,
            new,
            sid: String::new(),
        };
        for e in [change(10, 6, 7), change(100, 7, 4), change(50, 4, 2)] {
            insert(&conn, &e).expect("insert");
        }
        conn.execute(
            "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, x'00')",
            (s(200).micros(), EventKind::RetentionChange as i64),
        )
        .expect("undecodable row");
        // The newest decodable row (time 50, inserted last) names 2; since 60 adds the change at 100.
        assert_eq!(
            retention_codes_to_keep(&conn, s(60)).expect("read"),
            [2, 7, 4]
        );
        assert_eq!(retention_codes_to_keep(&conn, s(1000)).expect("read"), [2]);
        assert_eq!(
            last_retention_change(&conn).expect("read"),
            Some(change(50, 4, 2))
        );
    }

    /// 208: no history change stored, or none that decodes, gives none.
    #[test]
    fn without_a_decodable_history_change_there_is_no_last_one() {
        let dir = perfy_testkit::TestDir::new("event-retention-last");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let empty = last_retention_change(&conn).expect("read");
        conn.execute(
            "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, x'00')",
            (
                Timestamp::from_secs(10).micros(),
                EventKind::RetentionChange as i64,
            ),
        )
        .expect("undecodable row");
        assert_eq!(
            (empty, last_retention_change(&conn).expect("read")),
            (None, None)
        );
    }
}
