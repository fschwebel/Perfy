//! Rows of the `event` table written by the store: clock steps, disk-full episodes, quarantined data, the
//! collector's suspend and resume records (M1b.24), inventory changes, the readers' annotations and marks, and the
//! recording and retention changes of the Settings page (#87, #88).
//!
//! The kind codes are stable and append-only (a stored code never changes meaning). The `data` column holds
//! a small payload of varints (`bytes.rs`), decoded with the same bounds checks as every blob; the event's
//! `ts` places it on the stored timeline.
//!
//! Gap labels (storage.md §5): [`gap_parts`] cuts a gap of the timeline into parts, each named by what happened in
//! it from the events around it: recording stopped, a suspend, a disk-full episode, a clock step, or nothing known
//! (the collector was not running, or a source had no data).
//!
//! Refused rows (item 519, BC-3329): each read counts the rows whose payload it refuses (one that does not decode,
//! longer than [`MAX_PAYLOAD`] or no blob) and keeps the newest one's reason ([`EventRead`], [`LastEvent`],
//! [`RetentionCodes`], `record::LastChanges`); [`refused_rows`] reads every row for `perfy-collector doctor`.

use crate::bytes::{DecodeError, Reader, Writer, varint_len};
use crate::capped::{Refusals, RowsRefused, capped};
use perfy_model::frame::GroupId;
use perfy_model::inventory;
use perfy_model::time::Timestamp;
use rusqlite::Connection;
use rusqlite::types::ValueRef;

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

/// The largest payload an event encodes (item 330): an inventory change whose key and old and new values have the most
/// bytes allowed (`inventory::MAX_KEY`, `inventory::MAX_VALUE`), each after its length, after its bits: 2 150 bytes.
/// Every other kind is shorter (an annotation at most 680 bytes, a mark 297, a recording or history change 190). A
/// longer payload cannot decode.
pub const MAX_PAYLOAD: usize = 1
    + varint_len(inventory::MAX_KEY as u64)
    + inventory::MAX_KEY
    + 2 * (varint_len(inventory::MAX_VALUE as u64) + inventory::MAX_VALUE);

// `event_data!` states the cap as a number: a change of the inventory limits fails the build until it is updated.
const _: () = assert!(MAX_PAYLOAD == 2150);

/// Why a payload longer than [`MAX_PAYLOAD`] is refused.
const TOO_LONG: DecodeError = DecodeError::TooLarge {
    what: "event payload size in bytes",
    max: MAX_PAYLOAD as u64,
};

/// The value of a row's `data` that every read of the table selects in its place (item 330, BC-3327), through
/// [`crate::capped::capped_blob!`] with the cap [`MAX_PAYLOAD`] written as a number: the payload when it has at most
/// that many bytes, else -1, unread; NULL stays NULL. [`stored`] decodes what it selects. A macro, so that the
/// statements that use it stay constants.
macro_rules! event_data {
    () => {
        crate::capped::capped_blob!("data", "2150")
    };
}
pub(crate) use event_data;

/// The event of `kind` at `ts` (µs) from a row's payload as [`event_data!`] selects it: NULL is an empty payload, as
/// `coalesce(data, x'')` read it; a payload longer than [`MAX_PAYLOAD`] (selected as -1) and a value that is no
/// blob are refused with their reason.
pub(crate) fn stored(ts: i64, kind: i64, value: ValueRef<'_>) -> Result<Event, DecodeError> {
    let data = capped(value, TOO_LONG, "event payload that is no blob")?;
    Event::decode(ts, kind, data.unwrap_or_default())
}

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

    /// Decodes a stored event row; a payload longer than [`MAX_PAYLOAD`] is refused before it is read.
    pub fn decode(ts: i64, kind: i64, data: &[u8]) -> Result<Event, DecodeError> {
        if data.len() > MAX_PAYLOAD {
            return Err(TOO_LONG);
        }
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
    /// Item 519 (BC-3329): the rows of the range read that were refused and left out of `events` (a payload that does
    /// not decode, longer than [`MAX_PAYLOAD`] or no blob).
    pub refused: u32,
    /// Why the newest of them (by row id) was refused; `None` when none was.
    pub reason: Option<DecodeError>,
    /// The disk-full rows before the range that the read looked up (among the [`LOOKBACK_ROWS`] newest rows before
    /// it) and refused: an episode one of them recorded may reach into the range. Counted apart from `refused`, so
    /// that a count of the range's rows holds only them (519-correctness-1, BC-3436: `doctor` reported a disk-full row
    /// refused three days before its 24 h window as a row of the window).
    pub refused_before: u32,
    /// Why the newest of them (by row id) was refused; `None` when none was.
    pub reason_before: Option<DecodeError>,
}

/// The events whose `ts` lies in `[from, to]`, plus disk-full episodes that started earlier and reach into
/// it, in id order; rows that fail to decode are left out. At most [`MAX_EVENT_ROWS`] rows of the range, the
/// newest ([`load_range_capped`], which also counts the rows refused).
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
/// its age unless that many events came after it. An index on `(kind, ts)` would need a new schema version, which
/// every earlier build refuses to open (as for R479-F1).
pub const LOOKBACK_ROWS: usize = 10_000;

/// The statement of [`load_range_capped`] (SOAK-REVIEW-FIX L1, BC-942): the newest `?4` rows of the range (their
/// ids picked from the `ts` index, so only those rows' payloads are read), the disk-full rows among the newest `?5`
/// rows before it (one per episode; the ones that end before `from` are dropped after decoding; R476-B3: their ids
/// picked from the `ts` index, where the filter on `kind` walked every older row), and one row with no id that
/// carries the count of the range rows, read from the `ts` index alone. A window count (`count(*) OVER ()`)
/// would materialise every row of the range, payloads included, before the limit. The payloads are selected through
/// [`event_data!`] (item 330).
const RANGE_CAPPED_SQL: &str = concat!(
    "SELECT id, ts, kind, ",
    event_data!(),
    ", NULL FROM event WHERE id IN \
     (SELECT id FROM event WHERE ts >= ?1 AND ts <= ?2 ORDER BY id DESC LIMIT ?4) \
     UNION ALL SELECT id, ts, kind, ",
    event_data!(),
    ", NULL FROM event WHERE id IN \
     (SELECT id FROM event WHERE ts < ?1 ORDER BY ts DESC LIMIT ?5) AND kind = ?3 \
     UNION ALL SELECT NULL, NULL, NULL, NULL, count(*) FROM event WHERE ts >= ?1 AND ts <= ?2"
);

/// One row of [`RANGE_CAPPED_SQL`]: an event (id, ts, the event as decoded) or the count row.
type CappedRow = (
    Option<i64>,
    Option<i64>,
    Option<Result<Event, DecodeError>>,
    Option<i64>,
);

/// [`load_range`] with at most `cap` rows of the range: the newest are read and the older ones counted (one
/// statement, so the rows and the count come from one snapshot, BC-99). Disk-full episodes from before `from`
/// that reach into the range are read beside them, among the [`LOOKBACK_ROWS`] newest rows before it, and are not
/// counted against the cap. The rows refused are counted with the newest one's reason, those of the range
/// ([`EventRead::refused`]) apart from the disk-full rows before it ([`EventRead::refused_before`]).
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
                let (ts, kind): (Option<i64>, Option<i64>) = (r.get(1)?, r.get(2)?);
                // Item 330: each payload is decoded as it is read; no payload is kept.
                let event = match (ts, kind) {
                    (Some(ts), Some(kind)) => Some(stored(ts, kind, r.get_ref(3)?)),
                    _ => None,
                };
                Ok((r.get(0)?, ts, event, r.get(4)?))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut total = 0u64;
    let mut read_in_range = 0u64;
    let mut events: Vec<(i64, Event)> = Vec::with_capacity(rows.len());
    // The rows of the range, and the disk-full rows before it (the statement's second part reads only those before
    // `from`, its first part only those from it).
    let (mut refused, mut refused_before) = (Refusals::new(), Refusals::new());
    for (id, ts, event, count) in rows {
        match (id, ts, event, count) {
            (Some(id), Some(ts), Some(event), _) => {
                let in_range = ts >= from.micros();
                if in_range {
                    read_in_range = read_in_range.saturating_add(1);
                }
                match event {
                    Ok(event) => events.push((id, event)),
                    Err(why) if in_range => refused.note(id, why),
                    Err(why) => refused_before.note(id, why),
                }
            }
            (None, _, _, Some(n)) => total = u64::try_from(n).unwrap_or(0),
            _ => {}
        }
    }
    events.sort_unstable_by_key(|e| e.0);
    let (refused, reason) = refused.into_parts();
    let (refused_before, reason_before) = refused_before.into_parts();
    Ok(EventRead {
        events: events
            .into_iter()
            .map(|(_, event)| event)
            .filter(|e| match e {
                Event::DiskFull { until, .. } => *until >= from,
                _ => true,
            })
            .collect(),
        left_out: total.saturating_sub(read_in_range),
        refused,
        reason,
        refused_before,
        reason_before,
    })
}

/// Why a part of a gap of the timeline has no samples ([`gap_parts`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapCause {
    /// A reader stopped recording (#88): from a stop to the next start.
    RecordingStopped,
    /// The machine slept: from a Suspend to its Resume.
    Suspend,
    /// Commits failed with SQLITE_FULL and frames were dropped: the episode's time.
    DiskFull,
    /// The wall clock stepped forward: the time it skipped.
    ClockStep,
    /// No record explains it (the collector was not running or crashed, or a source had no data).
    Unknown,
}

/// The causes by [`GapCause::priority`], lowest first.
const BY_PRIORITY: [GapCause; 5] = [
    GapCause::Unknown,
    GapCause::ClockStep,
    GapCause::DiskFull,
    GapCause::Suspend,
    GapCause::RecordingStopped,
];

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

    /// Which cause names a piece of time that several explain, the highest: a reader's stop of recording explains
    /// it before anything that happened meanwhile, then a sleep, a full disk and a clock step; 0 for
    /// [`GapCause::Unknown`].
    pub fn priority(self) -> u8 {
        match self {
            GapCause::Unknown => 0,
            GapCause::ClockStep => 1,
            GapCause::DiskFull => 2,
            GapCause::Suspend => 3,
            GapCause::RecordingStopped => 4,
        }
    }
}

/// A part of a gap and its cause ([`gap_parts`]), with `from < to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GapPart {
    pub from: Timestamp,
    pub to: Timestamp,
    pub cause: GapCause,
}

/// The two margins of [`GapCauses::parts`], µs ([`crate::query::QueryResult::gap_slack`]). They differ on the hour
/// tier: its gaps are whole empty hours, so a Suspend may lie up to an hour before a gap, while the time between a
/// sleep and a series' own samples stays as short as on the other tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GapSlack {
    /// The events within this of a gap's ends count (the gap's window): the partly filled bucket beside the empty
    /// buckets of a rollup tier, the ticks around a sleep on the raw tier.
    pub window_us: i64,
    /// A piece of a gap that nothing explains, no longer than this and next to an explained one, joins it: the time
    /// from a series' last sample to a Suspend and from a Resume to its first sample.
    pub join_us: i64,
}

/// The parts of the gap `[from, to]` (the last tick before it to the first tick after it, or the empty buckets of a
/// rollup tier) according to `events` ([`GapCauses::parts`]). `events` are in id order and include the last recording
/// change at or before the gap's window ([`last_recording_change`]).
pub fn gap_parts(
    events: &[Event],
    from: Timestamp,
    to: Timestamp,
    slack: GapSlack,
) -> Vec<GapPart> {
    GapCauses::new(events).parts(from, to, slack)
}

/// A piece of time in µs, `[start, end]`, and the cause that explains it.
type Span = (i64, i64, GapCause);

/// A suspend or a resume, as [`GapCauses`] keeps them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sleep {
    Suspend,
    /// A resume, with the time of the Suspend it follows when the collector saw one.
    Resume(Option<i64>),
}

/// The events that explain gaps, kind by kind and sorted by time, so that the parts of each gap
/// ([`GapCauses::parts`]) cost a few binary searches and a walk over the events near it. Built once for the events of
/// a read; equal times keep the id order, so the later row comes last.
#[derive(Debug, Clone, Default)]
pub struct GapCauses {
    /// Recording changes: time, and whether recording started.
    recording: Vec<(i64, bool)>,
    sleeps: Vec<(i64, Sleep)>,
    /// The times of the disk-full episodes, in order: episodes that overlap or touch are one time, so that a gap
    /// walks those that meet it and not every episode over it (security review queries-1).
    full: Vec<(i64, i64)>,
    /// Forward clock steps: time after the step, and the step.
    steps: Vec<(i64, i64)>,
}

impl GapCauses {
    /// The causes in `events` (any order of times; equal times in id order).
    pub fn new(events: &[Event]) -> GapCauses {
        let mut c = GapCauses::default();
        for e in events {
            match e {
                Event::RecordingChange { ts, on, .. } => c.recording.push((ts.micros(), *on)),
                Event::Suspend { ts } => c.sleeps.push((ts.micros(), Sleep::Suspend)),
                Event::Resume {
                    ts, suspended_at, ..
                } => c.sleeps.push((
                    ts.micros(),
                    Sleep::Resume(suspended_at.map(Timestamp::micros)),
                )),
                Event::DiskFull { ts, until, .. } => {
                    let (a, b) = (ts.micros(), until.micros());
                    c.full.push((a.min(b), a.max(b)));
                }
                Event::TimeStep { ts, delta_us, .. } if *delta_us > 0 => {
                    c.steps.push((ts.micros(), *delta_us));
                }
                _ => {}
            }
        }
        // Stable sorts: equal times keep the id order.
        c.recording.sort_by_key(|r| r.0);
        c.sleeps.sort_by_key(|s| s.0);
        c.steps.sort_by_key(|s| s.0);
        c.full.sort_unstable();
        c.full.dedup_by(|next, last| {
            let joined = next.0 <= last.1;
            if joined {
                last.1 = last.1.max(next.1);
            }
            joined
        });
        c
    }

    /// The parts of the gap `[from, to]`, in time order and covering it, each named by what happened in it
    /// (item 311): the gap is cut where the time a cause explains begins or ends, and each piece takes the
    /// highest-priority cause that explains it ([`GapCause::priority`]), else [`GapCause::Unknown`]. Explained:
    ///
    /// - recording stopped: from a stop to the next start (the state at the window's start: the last change at or
    ///   before it);
    /// - suspend: from a Suspend, the first of several in a row, or else the Suspend time a Resume carries, to the
    ///   Resume; without a Resume, to the gap's end; a Resume with neither explains the gap that holds it, from its
    ///   start or the Resume before it in the window;
    /// - disk full: the episode, from its first failure to its end tick;
    /// - clock step: a forward step, from its time less the step to its time.
    ///
    /// Only the events within `slack.window_us` of the gap count (its window), with the disk-full episodes that
    /// overlap it and the last recording change at or before it, so that a part does not depend on what else was
    /// read, and an event in the partly filled bucket next to the empty buckets of a rollup tier still names them.
    /// A piece that nothing explains, no longer than `slack.join_us` and next to an explained one, joins it: the one
    /// before it, else the one after it; so the time from the last sample to a Suspend and from a Resume to the first
    /// sample leave no part of their own, while a series' own time without data, longer than that, keeps its part
    /// beside a sleep whatever the window ([`crate::query::QueryResult::gap_slack`]). An empty or inverted gap has
    /// no part.
    pub fn parts(&self, from: Timestamp, to: Timestamp, slack: GapSlack) -> Vec<GapPart> {
        let (lo, hi) = (from.micros(), to.micros());
        if hi <= lo {
            return Vec::new();
        }
        let reach = slack.window_us.max(0);
        let window = (lo.saturating_sub(reach), hi.saturating_add(reach));
        let mut spans: Vec<Span> = Vec::new();
        self.recording_spans(window, &mut spans);
        self.sleep_spans((lo, hi), window, &mut spans);
        self.full_spans(window, &mut spans);
        self.step_spans(window, &mut spans);
        absorb(paint((lo, hi), &spans), slack.join_us.max(0))
            .into_iter()
            .map(|(a, b, cause)| GapPart {
                from: Timestamp::from_micros(a),
                to: Timestamp::from_micros(b),
                cause,
            })
            .collect()
    }

    /// The times recording was stopped within `window`.
    fn recording_spans(&self, (wlo, whi): (i64, i64), spans: &mut Vec<Span>) {
        let first = self.recording.partition_point(|r| r.0 <= wlo);
        // The state at the window's start: the latest change at or before it.
        let mut stopped = match first.checked_sub(1).and_then(|i| self.recording.get(i)) {
            Some((_, false)) => Some(wlo),
            _ => None,
        };
        let changes = self.recording.get(first..).unwrap_or_default();
        for &(t, on) in changes.iter().take_while(|r| r.0 <= whi) {
            match (on, stopped) {
                (false, None) => stopped = Some(t),
                (true, Some(since)) => {
                    spans.push((since, t, GapCause::RecordingStopped));
                    stopped = None;
                }
                _ => {}
            }
        }
        if let Some(since) = stopped {
            spans.push((since, i64::MAX, GapCause::RecordingStopped));
        }
    }

    /// The times the machine slept, from the suspends and resumes within `window` of the gap `[lo, hi]`.
    fn sleep_spans(&self, (lo, hi): (i64, i64), (wlo, whi): (i64, i64), spans: &mut Vec<Span>) {
        let first = self.sleeps.partition_point(|s| s.0 < wlo);
        let mut asleep: Option<i64> = None;
        let mut woke: Option<i64> = None;
        let sleeps = self.sleeps.get(first..).unwrap_or_default();
        for &(t, sleep) in sleeps.iter().take_while(|s| s.0 <= whi) {
            match sleep {
                Sleep::Suspend => {
                    asleep.get_or_insert(t);
                }
                Sleep::Resume(suspended_at) => {
                    let since = match (asleep.take(), suspended_at) {
                        (Some(a), Some(s)) => Some(a.min(s)),
                        (a, s) => a.or(s),
                    }
                    // A Resume without a Suspend: since the gap's start or the Resume before it, in the gap that
                    // holds it only.
                    .or_else(|| (lo <= t && t <= hi).then(|| woke.map_or(lo, |w| w.max(lo))));
                    if let Some(since) = since {
                        spans.push((since.min(t), t, GapCause::Suspend));
                    }
                    woke = Some(t);
                }
            }
        }
        if let Some(since) = asleep.filter(|s| *s <= hi) {
            spans.push((since, i64::MAX, GapCause::Suspend));
        }
    }

    /// The disk-full episodes that overlap `window`.
    fn full_spans(&self, (wlo, whi): (i64, i64), spans: &mut Vec<Span>) {
        // Disjoint and in order, so their ends are in order too.
        let first = self.full.partition_point(|f| f.1 < wlo);
        let reaching = self.full.get(first..).unwrap_or_default();
        for &(a, b) in reaching.iter().take_while(|f| f.0 <= whi) {
            spans.push((a, b, GapCause::DiskFull));
        }
    }

    /// The time skipped by the forward clock steps within `window`.
    fn step_spans(&self, (wlo, whi): (i64, i64), spans: &mut Vec<Span>) {
        let first = self.steps.partition_point(|s| s.0 < wlo);
        let steps = self.steps.get(first..).unwrap_or_default();
        for &(t, delta) in steps.iter().take_while(|s| s.0 <= whi) {
            spans.push((t.saturating_sub(delta), t, GapCause::ClockStep));
        }
    }
}

/// Appends `piece` to `pieces`, joined to the last one when it continues it with the same cause.
fn push_joined(pieces: &mut Vec<Span>, piece: Span) {
    match pieces.last_mut() {
        Some(last) if last.1 == piece.0 && last.2 == piece.2 => last.1 = piece.1,
        _ => pieces.push(piece),
    }
}

/// `[lo, hi]` (`lo < hi`) cut at the ends of `spans` inside it, each piece named by the highest-priority span over
/// it, else [`GapCause::Unknown`]; neighbours of one cause joined.
fn paint((lo, hi): (i64, i64), spans: &[Span]) -> Vec<Span> {
    // The ends of the spans, clipped to the gap: position, whether a span starts there, its cause.
    let mut ends: Vec<(i64, bool, GapCause)> = Vec::with_capacity(spans.len().saturating_mul(2));
    for &(a, b, cause) in spans {
        let (a, b) = (a.max(lo), b.min(hi));
        if a < b {
            ends.push((a, true, cause));
            ends.push((b, false, cause));
        }
    }
    ends.sort_unstable_by_key(|e| e.0);
    // The spans over the current piece, per priority.
    let mut over = [0usize; BY_PRIORITY.len()];
    let top = |over: &[usize]| {
        over.iter()
            .rposition(|n| *n > 0)
            .and_then(|p| BY_PRIORITY.get(p).copied())
            .unwrap_or(GapCause::Unknown)
    };
    let mut pieces: Vec<Span> = Vec::new();
    let mut at = lo;
    for (x, starts, cause) in ends {
        if x > at {
            push_joined(&mut pieces, (at, x, top(&over)));
            at = x;
        }
        if let Some(n) = over.get_mut(usize::from(cause.priority())) {
            *n = if starts {
                n.saturating_add(1)
            } else {
                n.saturating_sub(1)
            };
        }
    }
    if at < hi {
        push_joined(&mut pieces, (at, hi, top(&over)));
    }
    pieces
}

/// `pieces` ([`paint`]: contiguous, neighbours of different causes) with each unexplained piece no longer than `join`
/// joined to the explained one before it, else to the one after it. Without an explained piece, unchanged.
fn absorb(pieces: Vec<Span>, join: i64) -> Vec<Span> {
    if pieces.iter().all(|p| p.2 == GapCause::Unknown) {
        return pieces;
    }
    let mut out: Vec<Span> = Vec::with_capacity(pieces.len());
    // The start of an unexplained piece at the gap's start, given to the next piece.
    let mut carried: Option<i64> = None;
    for (a, b, cause) in pieces {
        if cause == GapCause::Unknown && b.saturating_sub(a) <= join {
            // Its neighbours are explained: pieces of one cause were joined.
            match out.last_mut() {
                Some(last) => last.1 = b,
                None => carried = Some(a),
            }
            continue;
        }
        push_joined(&mut out, (carried.take().unwrap_or(a), b, cause));
    }
    out
}

/// The statement of [`last_recording_change_within`]: the recording changes among the newest `?3` rows at or before
/// `?1`, their ids picked from the `ts` index (R476-B3). The latest is chosen in Rust: an outer `ORDER BY ts` could
/// make the planner walk the whole index in order instead of looking the few ids up.
const RECORDING_NEAR_SQL: &str = concat!(
    "SELECT id, ts, ",
    event_data!(),
    " FROM event WHERE id IN \
     (SELECT id FROM event WHERE ts <= ?1 ORDER BY ts DESC, id DESC LIMIT ?3) AND kind = ?2"
);

/// What a read of the newest event of a kind found (item 519, BC-3329), as `inventory::LatestRead` does: the newest
/// one that decodes, if any, and the rows of that kind refused before it (those newer than `event`, or every row read
/// when none decodes) with the newest one's reason.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LastEvent {
    pub event: Option<Event>,
    pub refused: u32,
    pub reason: Option<DecodeError>,
}

impl LastEvent {
    fn new<K: Ord>(event: Option<Event>, refused: Refusals<K>) -> LastEvent {
        let (refused, reason) = refused.into_parts();
        LastEvent {
            event,
            refused,
            reason,
        }
    }
}

/// [`last_recording_change`] among the `rows` newest event rows at or before `at` (R476-B3, [`LOOKBACK_ROWS`]): the
/// request paths' read ([`crate::view::StoreView::gap_parts`]); no event when none of them is a recording change
/// that decodes. The host's read at its start, which decides whether recording is stopped, keeps the whole walk.
/// Each payload is decoded as it is read (item 330: the payloads of every recording change were kept until the end).
pub fn last_recording_change_within(
    conn: &Connection,
    at: Timestamp,
    rows: usize,
) -> rusqlite::Result<LastEvent> {
    let mut st = conn.prepare(RECORDING_NEAR_SQL)?;
    let limit = i64::try_from(rows).unwrap_or(i64::MAX);
    let kind = EventKind::RecordingChange as i64;
    let mut found = st
        .query_map((at.micros(), kind, limit), |r| {
            let ts: i64 = r.get(1)?;
            Ok((r.get::<_, i64>(0)?, ts, stored(ts, kind, r.get_ref(2)?)))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    // The later row on equal times, as `last_recording_change` reads them.
    found.sort_unstable_by_key(|(id, ts, _)| (*ts, *id));
    let mut refused = Refusals::new();
    for (id, ts, event) in found.into_iter().rev() {
        match event {
            Ok(event) => return Ok(LastEvent::new(Some(event), refused)),
            Err(why) => refused.note((ts, id), why),
        }
    }
    Ok(LastEvent::new(None, refused))
}

/// The latest recording change at or before `at` (the later row on equal times), if any: whether recording was
/// stopped at `at` ([`gap_parts`]). Rows that fail to decode are skipped ([`last_recording_change_read`] counts them).
/// Reads the `ts` index backwards from `at` to the first recording change that decodes, every older row when there is
/// none; the request paths read [`last_recording_change_within`].
pub fn last_recording_change(conn: &Connection, at: Timestamp) -> rusqlite::Result<Option<Event>> {
    Ok(last_recording_change_read(conn, at)?.event)
}

/// [`last_recording_change`] with the newer recording changes it refused and the newest one's reason ([`LastEvent`]):
/// the host's read at its start, which logs them.
pub fn last_recording_change_read(conn: &Connection, at: Timestamp) -> rusqlite::Result<LastEvent> {
    let mut st = conn.prepare(concat!(
        "SELECT id, ts, ",
        event_data!(),
        " FROM event WHERE ts <= ?1 AND kind = ?2 ORDER BY ts DESC, id DESC"
    ))?;
    let kind = EventKind::RecordingChange as i64;
    let mut rows = st.query((at.micros(), kind))?;
    let mut refused = Refusals::new();
    while let Some(r) = rows.next()? {
        let (id, ts): (i64, i64) = (r.get(0)?, r.get(1)?);
        match stored(ts, kind, r.get_ref(2)?) {
            Ok(event) => return Ok(LastEvent::new(Some(event), refused)),
            Err(why) => refused.note((ts, id), why),
        }
    }
    Ok(LastEvent::new(None, refused))
}

/// The history changes newest first (by row id), for [`retention_codes_to_keep`] and [`last_retention_change`].
const RETENTION_CHANGES_SQL: &str = concat!(
    "SELECT id, ts, ",
    event_data!(),
    " FROM event WHERE kind = ?1 ORDER BY id DESC"
);

/// What [`retention_codes_to_keep`] read: the codes, and the history changes it refused (item 519, BC-3329), whose
/// choices the codes leave out, with the newest one's reason (by row id).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RetentionCodes {
    pub codes: Vec<u8>,
    pub refused: u32,
    pub reason: Option<DecodeError>,
}

/// The history choice codes a rejected or unreadable settings file may have kept (206b, DEC-193): the new choice of
/// the newest history change (by row id, the order the collector applied them), and the old and new choices of
/// every history change at or after `since` (a change that may still be in its grace, RS-1). Rows that fail to
/// decode are skipped and counted. Reads every history change once (at most 100 per reader and day, kept with the
/// history tier).
pub fn retention_codes_to_keep(
    conn: &Connection,
    since: Timestamp,
) -> rusqlite::Result<RetentionCodes> {
    let mut st = conn.prepare(RETENTION_CHANGES_SQL)?;
    let kind = EventKind::RetentionChange as i64;
    let mut rows = st.query([kind])?;
    let mut codes = Vec::new();
    let mut refused = Refusals::new();
    let mut newest = true;
    while let Some(r) = rows.next()? {
        let (ts, old, new) = match stored(r.get(1)?, kind, r.get_ref(2)?) {
            Ok(Event::RetentionChange { ts, old, new, .. }) => (ts, old, new),
            // `stored` decodes the kind it is given: no other event.
            Ok(_) => continue,
            Err(why) => {
                refused.note(r.get::<_, i64>(0)?, why);
                continue;
            }
        };
        if newest {
            codes.push(new);
            newest = false;
        }
        if ts >= since {
            codes.extend([old, new]);
        }
    }
    let (refused, reason) = refused.into_parts();
    Ok(RetentionCodes {
        codes,
        refused,
        reason,
    })
}

/// The newest history change (by row id, as [`retention_codes_to_keep`] reads them) that decodes, if any, and the newer
/// ones refused ([`LastEvent`]): the collector compares it with the settings file at start (208).
pub fn last_retention_change(conn: &Connection) -> rusqlite::Result<LastEvent> {
    let mut st = conn.prepare(RETENTION_CHANGES_SQL)?;
    let kind = EventKind::RetentionChange as i64;
    let mut rows = st.query([kind])?;
    let mut refused = Refusals::new();
    while let Some(r) = rows.next()? {
        match stored(r.get(1)?, kind, r.get_ref(2)?) {
            Ok(event) => return Ok(LastEvent::new(Some(event), refused)),
            Err(why) => refused.note(r.get::<_, i64>(0)?, why),
        }
    }
    Ok(LastEvent::new(None, refused))
}

/// Every row of the table, in id order, for [`refused_rows`].
const EVERY_ROW_SQL: &str = concat!(
    "SELECT id, ts, kind, ",
    event_data!(),
    " FROM event ORDER BY id"
);

/// The rows of the table that the reads of the events refuse (item 519, BC-3329), each read leaving out those among the
/// rows it reads: a payload that does not decode, longer than [`MAX_PAYLOAD`] (refused unread) or no blob. For
/// `perfy-collector doctor`: reads every row, one payload at a time, each decoded and dropped.
pub fn refused_rows(conn: &Connection) -> rusqlite::Result<RowsRefused> {
    let mut st = conn.prepare(EVERY_ROW_SQL)?;
    let mut rows = st.query([])?;
    let mut read = 0u64;
    let mut refused = Refusals::new();
    while let Some(r) = rows.next()? {
        read = read.saturating_add(1);
        if let Err(why) = stored(r.get(1)?, r.get(2)?, r.get_ref(3)?) {
            refused.note(r.get::<_, i64>(0)?, why);
        }
    }
    let (refused, reason) = refused.into_parts();
    Ok(RowsRefused {
        read,
        refused,
        reason,
    })
}

/// Every event in id order (rows that fail to decode are returned as errors in place).
pub fn load(conn: &Connection) -> rusqlite::Result<Vec<Result<Event, DecodeError>>> {
    let mut st = conn.prepare(concat!(
        "SELECT ts, kind, ",
        event_data!(),
        " FROM event ORDER BY id"
    ))?;
    st.query_map([], |r| Ok(stored(r.get(0)?, r.get(1)?, r.get_ref(2)?)))?
        .collect()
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
        // Bit 4 is unknown (bit 3 announces a run's root: bits 8 without the root are cut short).
        assert_eq!(
            Event::decode(0, 8, &[16, 1, b'a', 0]),
            Err(DecodeError::Invalid("mark bits")),
            "unknown mark bits"
        );
        let mut long = vec![1, 65];
        long.extend(std::iter::repeat_n(b'a', 65));
        long.push(0);
        assert!(Event::decode(0, 8, &long).is_err(), "label above 64 bytes");
        // Group id 65536 + 1 does not fit.
        assert!(Event::decode(0, 1, &[0x81, 0x80, 0x04, 0]).is_err());
    }

    /// What [`each_text_one_byte_over_its_limit_is_refused_by_its_size`] reads of a text: the name and the limit that
    /// its refusal gives, whether `event` decodes to itself with the text at the limit, and how the payload with one
    /// byte more is read; `event` builds the text's event with the text of the length given.
    fn read_at_and_over(
        what: &'static str,
        max: usize,
        event: impl Fn(usize) -> Event,
    ) -> (&'static str, usize, bool, Result<Event, DecodeError>) {
        let decode = |e: &Event| Event::decode(e.ts().micros(), e.kind() as i64, &e.payload());
        let at = event(max);
        (what, max, decode(&at) == Ok(at), decode(&event(max + 1)))
    }

    /// Item 520: each text of an event payload is read up to its limit, and one byte more is refused by its size, with
    /// the text's name and limit; the SID of each of the four kinds that carry one is checked on its own.
    #[test]
    fn each_text_one_byte_over_its_limit_is_refused_by_its_size() {
        let t = Timestamp::from_micros(0);
        let mark = |label: String, sid: String| Event::Mark {
            ts: t,
            stop: false,
            label,
            sid,
            run: None,
            root: None,
        };
        let answers = [
            read_at_and_over("inventory key", inventory::MAX_KEY, |n| {
                Event::InventoryChange {
                    ts: t,
                    key: "k".repeat(n),
                    old: None,
                    new: Some(String::new()),
                }
            }),
            read_at_and_over("inventory value", inventory::MAX_VALUE, |n| {
                Event::InventoryChange {
                    ts: t,
                    key: "k".to_owned(),
                    old: Some("v".repeat(n)),
                    new: None,
                }
            }),
            read_at_and_over("inventory value", inventory::MAX_VALUE, |n| {
                Event::InventoryChange {
                    ts: t,
                    key: "k".to_owned(),
                    old: Some(String::new()),
                    new: Some("w".repeat(n)),
                }
            }),
            read_at_and_over("annotation text", MAX_ANNOTATION_BYTES, |n| {
                Event::Annotation {
                    ts: t,
                    to: t,
                    kind: 1,
                    text: "a".repeat(n),
                    sid: String::new(),
                }
            }),
            read_at_and_over("caller SID", MAX_SID_BYTES, |n| Event::Annotation {
                ts: t,
                to: t,
                kind: 1,
                text: String::new(),
                sid: "S".repeat(n),
            }),
            read_at_and_over("mark label", MAX_LABEL_BYTES, |n| {
                mark("l".repeat(n), String::new())
            }),
            read_at_and_over("caller SID", MAX_SID_BYTES, |n| {
                mark(String::new(), "S".repeat(n))
            }),
            read_at_and_over("caller SID", MAX_SID_BYTES, |n| Event::RecordingChange {
                ts: t,
                on: true,
                sid: "S".repeat(n),
            }),
            read_at_and_over("caller SID", MAX_SID_BYTES, |n| Event::RetentionChange {
                ts: t,
                old: 1,
                new: 2,
                sid: "S".repeat(n),
            }),
        ];
        let wanted = answers.clone().map(|(what, max, _, _)| {
            let refusal = DecodeError::TooLarge {
                what,
                max: max as u64,
            };
            (what, max, true, Err(refusal))
        });
        assert_eq!(answers, wanted);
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
        let within = |rows| {
            last_recording_change_within(&conn, s(20), rows)
                .expect("read")
                .event
        };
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

    use GapCause::{ClockStep, DiskFull, RecordingStopped, Suspend, Unknown};

    /// Parts of a gap as `(from, to, cause)`, µs.
    type Parts = Vec<(i64, i64, GapCause)>;

    /// The parts of the gap `[from, to]` (µs), with `slack_us` as both the window and the join.
    fn parts(events: &[Event], gap: (i64, i64), slack_us: i64) -> Parts {
        let slack = GapSlack {
            window_us: slack_us,
            join_us: slack_us,
        };
        parts_with(events, gap, slack)
    }

    /// The parts of the gap `[from, to]` (µs) with `slack`.
    fn parts_with(events: &[Event], (from, to): (i64, i64), slack: GapSlack) -> Parts {
        let t = Timestamp::from_micros;
        gap_parts(events, t(from), t(to), slack)
            .into_iter()
            .map(|p| (p.from.micros(), p.to.micros(), p.cause))
            .collect()
    }

    fn suspend(ts: i64) -> Event {
        Event::Suspend {
            ts: Timestamp::from_micros(ts),
        }
    }

    fn resume(ts: i64, suspended_at: Option<i64>) -> Event {
        Event::Resume {
            ts: Timestamp::from_micros(ts),
            suspended_at: suspended_at.map(Timestamp::from_micros),
            assumed: false,
        }
    }

    fn full(ts: i64, until: i64) -> Event {
        Event::DiskFull {
            ts: Timestamp::from_micros(ts),
            until: Timestamp::from_micros(until),
            dropped_frames: 3,
        }
    }

    fn step(ts: i64, delta_us: i64) -> Event {
        Event::TimeStep {
            ts: Timestamp::from_micros(ts),
            group: None,
            delta_us,
        }
    }

    fn change(ts: i64, on: bool) -> Event {
        Event::RecordingChange {
            ts: Timestamp::from_micros(ts),
            on,
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
        }
    }

    /// Item 311: each cause names the time it explains in a gap, and nothing else of it: a sleep from its Suspend,
    /// a disk-full episode until its end, a forward clock step over the time it skipped; the rest is no data. Where
    /// causes overlap, a sleep names the time before a full disk and a clock step.
    #[test]
    fn each_cause_names_the_part_of_a_gap_it_explains() {
        let gap = (100, 200);
        let cases: [(Vec<Event>, Parts); 9] = [
            (vec![], vec![(100, 200, Unknown)]),
            (
                vec![suspend(150)],
                vec![(100, 150, Unknown), (150, 200, Suspend)],
            ),
            (vec![suspend(250)], vec![(100, 200, Unknown)]),
            (
                vec![full(50, 120)],
                vec![(100, 120, DiskFull), (120, 200, Unknown)],
            ),
            (vec![full(50, 90)], vec![(100, 200, Unknown)]),
            (
                vec![step(150, 60)],
                vec![(100, 150, ClockStep), (150, 200, Unknown)],
            ),
            // A backward step leaves no gap.
            (vec![step(150, -60)], vec![(100, 200, Unknown)]),
            (
                vec![step(150, 60), full(50, 120), suspend(110)],
                vec![(100, 110, DiskFull), (110, 200, Suspend)],
            ),
            (
                vec![full(130, 170), step(190, 5)],
                vec![
                    (100, 130, Unknown),
                    (130, 170, DiskFull),
                    (170, 185, Unknown),
                    (185, 190, ClockStep),
                    (190, 200, Unknown),
                ],
            ),
        ];
        for (events, want) in cases {
            assert_eq!(parts(&events, gap, 0), want, "{events:?}");
        }
        assert_eq!(Suspend.label(), "suspend");
    }

    /// Item 311 (the hole of BC-2974): a hole of 3 hours in a series around a sleep of 10 s is no data, a sleep of
    /// 10 s, and no data; before, the whole hole was a sleep.
    #[test]
    fn a_sleep_in_the_middle_of_a_gap_names_only_its_own_time() {
        let s = 1_000_000;
        let events = [suspend(3_600 * s), resume(3_610 * s, Some(3_600 * s))];
        let want = vec![
            (0, 3_600 * s, Unknown),
            (3_600 * s, 3_610 * s, Suspend),
            (3_610 * s, 10_800 * s, Unknown),
        ];
        assert_eq!(parts(&events, (0, 10_800 * s), 0), want);
        assert_eq!(
            parts(&events, (0, 10_800 * s), 60 * s),
            want,
            "the parts are longer than the slack"
        );
    }

    /// Item 311: a gap that starts before a sleep keeps its own cause up to the Suspend (a full disk, nothing), and
    /// one that goes on after the Resume its own cause after it.
    #[test]
    fn the_parts_before_and_after_a_sleep_keep_their_own_causes() {
        let events = [full(0, 300), suspend(500), resume(900, Some(500))];
        assert_eq!(
            parts(&events, (0, 1_000), 0),
            [
                (0, 300, DiskFull),
                (300, 500, Unknown),
                (500, 900, Suspend),
                (900, 1_000, Unknown)
            ]
        );
        // The Resume's Suspend time names the sleep when its Suspend lies before the window.
        assert_eq!(
            parts(&[resume(900, Some(-5_000))], (0, 1_000), 0),
            [(0, 900, Suspend), (900, 1_000, Unknown)]
        );
    }

    /// Item 311: repeated Suspends name the sleep from the first of them, nested sleeps their union, and two sleeps
    /// in one gap each their own time, with the awake time between them no data.
    #[test]
    fn repeated_and_nested_suspends_name_the_whole_sleep() {
        let gap = (50, 400);
        assert_eq!(
            parts(
                &[suspend(100), suspend(150), resume(300, Some(150))],
                gap,
                0
            ),
            [(50, 100, Unknown), (100, 300, Suspend), (300, 400, Unknown)],
            "repeated"
        );
        assert_eq!(
            parts(
                &[
                    suspend(100),
                    suspend(150),
                    resume(200, Some(150)),
                    resume(300, Some(100))
                ],
                gap,
                0
            ),
            [(50, 100, Unknown), (100, 300, Suspend), (300, 400, Unknown)],
            "nested"
        );
        let two = [
            suspend(100),
            resume(150, Some(100)),
            suspend(250),
            resume(300, Some(250)),
        ];
        assert_eq!(
            parts(&two, gap, 0),
            [
                (50, 100, Unknown),
                (100, 150, Suspend),
                (150, 250, Unknown),
                (250, 300, Suspend),
                (300, 400, Unknown)
            ],
            "two sleeps"
        );
        // The awake time between them no longer than the slack joins the sleep before it, the time before the first
        // Suspend the sleep after it.
        assert_eq!(
            parts(&two, (50, 500), 100),
            [(50, 300, Suspend), (300, 500, Unknown)],
            "two sleeps 100 µs apart"
        );
    }

    /// Item 311: a Resume without a Suspend before it explains the gap that holds it from its start, or from the
    /// Resume before it, to the Resume; outside the gap, or with a Suspend time after it, nothing.
    #[test]
    fn a_resume_without_a_suspend_names_the_gap_up_to_it() {
        let gap = (50, 400);
        assert_eq!(
            parts(&[resume(300, None)], gap, 0),
            [(50, 300, Suspend), (300, 400, Unknown)]
        );
        assert_eq!(
            parts(&[resume(450, None)], gap, 100),
            [(50, 400, Unknown)],
            "after the gap, in its window"
        );
        assert_eq!(
            parts(
                &[suspend(100), resume(150, Some(100)), resume(300, None)],
                gap,
                0
            ),
            [(50, 100, Unknown), (100, 300, Suspend), (300, 400, Unknown)],
            "after another sleep: since its Resume"
        );
        assert_eq!(
            parts(&[resume(300, Some(350))], gap, 0),
            [(50, 400, Unknown)],
            "a Suspend time after its Resume"
        );
    }

    /// Item 311: events at a gap's ends. A Suspend at its start or a Resume at its end name it whole, a Suspend at
    /// its end or a Resume at its start nothing; an event outside the gap names it only within the slack (the
    /// partly filled bucket of a rollup tier); and the time from the last tick to the Suspend and from the Resume to
    /// the first tick, no longer than the slack, joins the sleep.
    #[test]
    fn events_at_the_ends_of_a_gap_name_it_within_the_slack() {
        let gap = (1_000, 2_000);
        let cases: [(Vec<Event>, i64, Parts); 9] = [
            (vec![suspend(1_000)], 0, vec![(1_000, 2_000, Suspend)]),
            (
                vec![resume(2_000, Some(500))],
                0,
                vec![(1_000, 2_000, Suspend)],
            ),
            (vec![suspend(2_000)], 0, vec![(1_000, 2_000, Unknown)]),
            (
                vec![resume(1_000, Some(500))],
                0,
                vec![(1_000, 2_000, Unknown)],
            ),
            // In the bucket before the gap: within a slack of 60, not of 10.
            (vec![suspend(970)], 60, vec![(1_000, 2_000, Suspend)]),
            (vec![suspend(970)], 10, vec![(1_000, 2_000, Unknown)]),
            // A Resume in the bucket after the gap, with its Suspend in the bucket before it.
            (
                vec![suspend(970), resume(2_030, Some(970))],
                60,
                vec![(1_000, 2_000, Suspend)],
            ),
            (
                vec![suspend(970), resume(2_030, Some(970))],
                0,
                vec![(1_000, 2_000, Unknown)],
            ),
            // The ticks around a sleep: 4 µs before its Suspend, 3 µs after its Resume.
            (
                vec![suspend(1_004), resume(1_997, Some(1_004))],
                5,
                vec![(1_000, 2_000, Suspend)],
            ),
        ];
        for (events, slack, want) in cases {
            assert_eq!(parts(&events, gap, slack), want, "{events:?} {slack}");
        }
        assert_eq!(
            parts(&[suspend(1_004), resume(1_997, Some(1_004))], gap, 0),
            [
                (1_000, 1_004, Unknown),
                (1_004, 1_997, Suspend),
                (1_997, 2_000, Unknown)
            ],
            "without slack"
        );
        assert_eq!(
            parts(&[suspend(1_050), resume(1_997, Some(1_050))], gap, 5),
            [(1_000, 1_050, Unknown), (1_050, 2_000, Suspend)],
            "50 µs before the Suspend is longer than the slack"
        );
    }

    /// Item 311: the window and the join are two margins. On the hour tier a gap is whole empty hours: a window of an
    /// hour finds the Suspend of a sleep 40 minutes before such a gap, while a join of a minute leaves a series' own
    /// hours without data beside a sleep of 10 s their part. With one margin of an hour for both, the 2 hours of a
    /// series' own hole around that sleep read as one sleep.
    #[test]
    fn the_window_finds_the_events_and_the_join_bounds_what_joins_them() {
        let (s, hour) = (1_000_000, 3_600_000_000);
        let hourly = GapSlack {
            window_us: hour,
            join_us: 60 * s,
        };
        // A series' hole from 10:00 to 12:00 around a sleep from 11:00:00 to 11:00:10.
        let short = [
            suspend(11 * hour),
            resume(11 * hour + 10 * s, Some(11 * hour)),
        ];
        let hole = (10 * hour, 12 * hour);
        // Asleep from 01:20 to 03:50, seen in the empty hour from 02:00 to 03:00 of a series that sampled up to it.
        let (asleep, awake) = (hour + 1_200 * s, 3 * hour + 3_000 * s);
        let long = [suspend(asleep), resume(awake, Some(asleep))];
        assert_eq!(
            [
                parts_with(&short, hole, hourly),
                parts_with(&long, (2 * hour, 3 * hour), hourly),
                parts(&short, hole, hour),
            ],
            [
                vec![
                    (10 * hour, 11 * hour, Unknown),
                    (11 * hour, 11 * hour + 10 * s, Suspend),
                    (11 * hour + 10 * s, 12 * hour, Unknown)
                ],
                vec![(2 * hour, 3 * hour, Suspend)],
                vec![(10 * hour, 12 * hour, Suspend)],
            ]
        );
    }

    /// #88, item 311: a stop of recording names the gap from the stop, or from its start when recording was stopped
    /// then, to the next start; a reader's stop names a sleep inside it; equal times take the later row.
    #[test]
    fn recording_stopped_names_the_time_from_a_stop_to_the_next_start() {
        let gap = (100, 200);
        let cases: [(Vec<Event>, Parts); 10] = [
            (vec![change(50, false)], vec![(100, 200, RecordingStopped)]),
            (
                vec![change(150, false)],
                vec![(100, 150, Unknown), (150, 200, RecordingStopped)],
            ),
            (
                vec![change(50, false), change(80, true)],
                vec![(100, 200, Unknown)],
            ),
            (
                vec![change(50, false), change(80, true), change(120, false)],
                vec![(100, 120, Unknown), (120, 200, RecordingStopped)],
            ),
            (vec![change(50, true)], vec![(100, 200, Unknown)]),
            (vec![change(250, false)], vec![(100, 200, Unknown)]),
            (
                vec![change(50, false), suspend(150)],
                vec![(100, 200, RecordingStopped)],
            ),
            (
                vec![change(80, true), change(80, false)],
                vec![(100, 200, RecordingStopped)],
            ),
            (
                vec![change(80, false), change(80, true)],
                vec![(100, 200, Unknown)],
            ),
            (
                vec![change(120, false), suspend(130), change(180, true)],
                vec![
                    (100, 120, Unknown),
                    (120, 180, RecordingStopped),
                    (180, 200, Suspend),
                ],
            ),
        ];
        for (events, want) in cases {
            assert_eq!(parts(&events, gap, 0), want, "{events:?}");
        }
    }

    #[test]
    fn the_causes_are_ordered_by_their_priority() {
        assert_eq!(BY_PRIORITY.map(GapCause::priority), [0, 1, 2, 3, 4]);
    }

    /// A time near `[0, 1000]`, now and then an extreme one.
    fn at(rng: &mut perfy_testkit::Rng) -> i64 {
        if rng.chance(0.05) {
            rng.edgy_i64()
        } else {
            rng.range_i64(-200, 1_200)
        }
    }

    /// An event of `rng`'s choice near `[0, 1000]`, now and then at an extreme time or with an extreme step.
    fn any_event(rng: &mut perfy_testkit::Rng) -> Event {
        match rng.below(6) {
            0 => suspend(at(rng)),
            1 => {
                let ts = at(rng);
                let since = rng.chance(0.7).then(|| at(rng));
                resume(ts, since)
            }
            2 => {
                let (ts, until) = (at(rng), at(rng));
                full(ts, until)
            }
            3 => {
                let ts = at(rng);
                let delta = if rng.chance(0.1) {
                    rng.edgy_i64()
                } else {
                    rng.range_i64(-300, 300)
                };
                step(ts, delta)
            }
            _ => {
                let ts = at(rng);
                change(ts, rng.chance(0.5))
            }
        }
    }

    /// Whatever the events, gap and slack, the parts cover the gap in order: the first starts at its start, each
    /// starts where the one before it ends and ends after it starts, the last ends at its end, and neighbours have
    /// different causes; an empty or inverted gap has none. No panic on extreme times.
    #[test]
    fn the_parts_cover_their_gap_whatever_the_events() {
        perfy_testkit::check("gap-parts-cover", 2_000, |rng, _| {
            let events: Vec<Event> = (0..rng.below(12)).map(|_| any_event(rng)).collect();
            let (from, to) = if rng.chance(0.05) {
                (rng.edgy_i64(), rng.edgy_i64())
            } else {
                (rng.range_i64(0, 500), rng.range_i64(400, 1_000))
            };
            let mut margin = || {
                if rng.chance(0.05) {
                    rng.edgy_i64()
                } else {
                    rng.range_i64(0, 200)
                }
            };
            let slack = GapSlack {
                window_us: margin(),
                join_us: margin(),
            };
            let got = parts_with(&events, (from, to), slack);
            if to <= from {
                return got
                    .is_empty()
                    .then_some(())
                    .ok_or_else(|| format!("{got:?} for an empty gap"));
            }
            let ordered = got.first().is_some_and(|p| p.0 == from)
                && got.last().is_some_and(|p| p.1 == to)
                && got.iter().all(|p| p.0 < p.1)
                && got.windows(2).all(|w| w[0].1 == w[1].0 && w[0].2 != w[1].2);
            ordered
                .then_some(())
                .ok_or_else(|| format!("{events:?} [{from}, {to}] {slack:?}: {got:?}"))
        });
    }

    /// Item 311 (P-F14): the parts of a gap depend only on the events of its window (the gap and the slack on each
    /// side), the disk-full episodes that overlap it and the last recording change at or before its start, so a view
    /// that read a wider range names every gap as a view that read its window alone.
    #[test]
    fn the_parts_of_a_gap_depend_only_on_the_events_of_its_window() {
        perfy_testkit::check("gap-parts-window", 2_000, |rng, _| {
            let events: Vec<Event> = (0..rng.below(16)).map(|_| any_event(rng)).collect();
            let (from, to) = (rng.range_i64(0, 500), rng.range_i64(501, 1_000));
            let slack = GapSlack {
                window_us: rng.range_i64(0, 200),
                join_us: rng.range_i64(0, 200),
            };
            let (lo, hi) = (from - slack.window_us, to + slack.window_us);
            // What a read of the window holds: its events, the overlapping episodes and the last change before it.
            let before = events
                .iter()
                .filter(|e| matches!(e, Event::RecordingChange { ts, .. } if ts.micros() <= lo))
                .max_by_key(|e| e.ts())
                .cloned();
            let mut read: Vec<Event> = before.into_iter().collect();
            read.extend(
                events
                    .iter()
                    .filter(|e| match e {
                        Event::DiskFull { ts, until, .. } => {
                            let (a, b) = (ts.micros(), until.micros());
                            a.min(b) <= hi && a.max(b) >= lo
                        }
                        _ => (lo..=hi).contains(&e.ts().micros()),
                    })
                    .cloned(),
            );
            let (all, window) = (
                parts_with(&events, (from, to), slack),
                parts_with(&read, (from, to), slack),
            );
            (all == window).then_some(()).ok_or_else(|| {
                format!("{events:?} [{from}, {to}] {slack:?}: {all:?} != {window:?}")
            })
        });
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
        let codes = |since| {
            retention_codes_to_keep(&conn, s(since))
                .expect("read")
                .codes
        };
        assert_eq!(codes(0), []);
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
        assert_eq!(codes(60), [2, 7, 4]);
        assert_eq!(codes(1000), [2]);
        assert_eq!(
            last_retention_change(&conn).expect("read").event,
            Some(change(50, 4, 2))
        );
    }

    /// 208: no history change stored, or none that decodes, gives none.
    #[test]
    fn without_a_decodable_history_change_there_is_no_last_one() {
        let dir = perfy_testkit::TestDir::new("event-retention-last");
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let empty = last_retention_change(&conn).expect("read").event;
        conn.execute(
            "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, x'00')",
            (
                Timestamp::from_secs(10).micros(),
                EventKind::RetentionChange as i64,
            ),
        )
        .expect("undecodable row");
        assert_eq!(
            (empty, last_retention_change(&conn).expect("read").event),
            (None, None)
        );
    }

    /// Each kind of event with every field at its limit.
    fn largest_events() -> Vec<Event> {
        let t = Timestamp::from_micros(i64::MIN);
        let sid = "S".repeat(MAX_SID_BYTES);
        vec![
            Event::TimeStep {
                ts: t,
                group: Some(GroupId(u16::MAX)),
                delta_us: i64::MIN,
            },
            Event::DiskFull {
                ts: t,
                until: t,
                dropped_frames: u64::MAX,
            },
            Event::Quarantine {
                ts: t,
                quarantine_id: i64::MIN,
            },
            Event::Suspend { ts: t },
            Event::Resume {
                ts: t,
                suspended_at: Some(t),
                assumed: true,
            },
            Event::InventoryChange {
                ts: t,
                key: "k".repeat(inventory::MAX_KEY),
                old: Some("v".repeat(inventory::MAX_VALUE)),
                new: Some("w".repeat(inventory::MAX_VALUE)),
            },
            Event::Annotation {
                ts: t,
                to: t,
                kind: u8::MAX,
                text: "a".repeat(MAX_ANNOTATION_BYTES),
                sid: sid.clone(),
            },
            Event::Mark {
                ts: t,
                stop: true,
                label: "l".repeat(MAX_LABEL_BYTES),
                sid: sid.clone(),
                run: Some(RunRecord {
                    wall_us: u64::MAX,
                    exit_code: u32::MAX,
                    cpu_us: Some(u64::MAX),
                }),
                root: Some(RunRoot {
                    pid: u64::MAX,
                    create_time: i64::MIN,
                }),
            },
            Event::RecordingChange {
                ts: t,
                on: true,
                sid: sid.clone(),
            },
            Event::RetentionChange {
                ts: t,
                old: u8::MAX,
                new: u8::MAX,
                sid,
            },
        ]
    }

    /// Item 330: the largest payload is an inventory change with every field at its limit, `MAX_PAYLOAD` bytes; every
    /// other kind at its limits is shorter (the sizes the documentation of `MAX_PAYLOAD` states), each decodes, and
    /// one byte more is refused by its size before it is decoded.
    #[test]
    fn the_largest_payload_is_an_inventory_change_at_the_cap() {
        let events = largest_events();
        let sizes: Vec<(EventKind, usize, bool)> = events
            .iter()
            .map(|e| {
                let p = e.payload();
                let back = Event::decode(e.ts().micros(), e.kind() as i64, &p);
                (e.kind(), p.len(), back.as_ref() == Ok(e))
            })
            .collect();
        let mut longer = events[5].payload();
        longer.push(0);
        assert_eq!(
            (sizes, Event::decode(0, 6, &longer)),
            (
                vec![
                    (EventKind::TimeStep, 13, true),
                    (EventKind::DiskFull, 20, true),
                    (EventKind::Quarantine, 10, true),
                    (EventKind::Suspend, 0, true),
                    (EventKind::Resume, 11, true),
                    (EventKind::InventoryChange, MAX_PAYLOAD, true),
                    (EventKind::Annotation, 680, true),
                    (EventKind::Mark, 297, true),
                    (EventKind::RecordingChange, 187, true),
                    (EventKind::RetentionChange, 190, true),
                ],
                Err(TOO_LONG)
            )
        );
    }

    /// The store of the capped-read tests (item 330): a disk-full episode before `from` = 7 s, then a recording change,
    /// a history change and an inventory change of `MAX_PAYLOAD` bytes, a suspend whose payload is NULL (an empty
    /// payload) and, after each of the disk-full episode, the recording change and the history change, a row of that
    /// kind whose payload of `oversized` bytes no event has. The events that decode, in id order.
    fn capped_fixture(path: &std::path::Path, oversized: i64) -> Vec<Event> {
        let s = Timestamp::from_secs;
        let sid = "S-1-5-21-1-2-3-1001".to_owned();
        let full = Event::DiskFull {
            ts: s(5),
            until: s(100),
            dropped_frames: 0,
        };
        let recording = Event::RecordingChange {
            ts: s(10),
            on: false,
            sid: sid.clone(),
        };
        let history = Event::RetentionChange {
            ts: s(11),
            old: 1,
            new: 2,
            sid,
        };
        let change = Event::InventoryChange {
            ts: s(12),
            key: format!("gpu.0.{}", "n".repeat(inventory::MAX_KEY - 6)),
            old: Some("v".repeat(inventory::MAX_VALUE)),
            new: Some("w".repeat(inventory::MAX_VALUE)),
        };
        let conn = crate::db::open(path, crate::db::Access::ReadWrite).expect("open");
        let over = |secs: i64, kind: EventKind| {
            conn.execute(
                "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, zeroblob(?3))",
                (s(secs).micros(), kind as i64, oversized),
            )
            .expect("oversized");
        };
        insert(&conn, &full).expect("full");
        over(6, EventKind::DiskFull);
        insert(&conn, &recording).expect("recording");
        insert(&conn, &history).expect("history");
        insert(&conn, &change).expect("change");
        conn.execute(
            "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, NULL)",
            (s(13).micros(), EventKind::Suspend as i64),
        )
        .expect("null payload");
        over(20, EventKind::RecordingChange);
        over(21, EventKind::RetentionChange);
        vec![
            full,
            recording,
            history,
            change,
            Event::Suspend { ts: s(13) },
        ]
    }

    /// What every read of the event table returns on [`capped_fixture`], errors as their text.
    type CappedReads = (
        Result<Vec<Event>, String>,
        Result<(Option<Event>, Option<Event>), String>,
        Result<(Vec<u8>, Option<Event>), String>,
        Result<Vec<Option<Timestamp>>, String>,
        Result<Vec<Result<Event, DecodeError>>, String>,
    );

    fn capped_reads(conn: &Connection) -> CappedReads {
        let text = |e: rusqlite::Error| e.to_string();
        let s = Timestamp::from_secs;
        let field = format!("gpu.#.{}", "n".repeat(inventory::MAX_KEY - 6));
        (
            load_range(conn, s(7), s(30)).map_err(text),
            last_recording_change(conn, s(30))
                .and_then(|a| {
                    let within = last_recording_change_within(conn, s(30), LOOKBACK_ROWS)?;
                    Ok((a, within.event))
                })
                .map_err(text),
            retention_codes_to_keep(conn, s(0))
                .and_then(|a| Ok((a.codes, last_retention_change(conn)?.event)))
                .map_err(text),
            crate::record::last_changes(conn, &[&[field.as_str()]], s(30)).map_err(text),
            load(conn).map_err(text),
        )
    }

    /// The reads of [`capped_fixture`] when its oversized payloads are skipped.
    fn capped_expected(events: &[Event]) -> CappedReads {
        let at = |i: usize| events[i].clone();
        (
            Ok(events.to_vec()),
            Ok((Some(at(1)), Some(at(1)))),
            Ok((vec![2, 1, 2], Some(at(2)))),
            Ok(vec![Some(Timestamp::from_secs(12))]),
            Ok(vec![
                Ok(at(0)),
                Err(TOO_LONG),
                Ok(at(1)),
                Ok(at(2)),
                Ok(at(3)),
                Ok(at(4)),
                Err(TOO_LONG),
                Err(TOO_LONG),
            ]),
        )
    }

    /// Item 330: every read of the event table selects a payload through `event_data!`: a payload of `MAX_PAYLOAD`
    /// bytes is read, one byte more is refused by its length and skipped (with its reason where the read returns
    /// one), and a NULL payload reads as an empty one, as `coalesce(data, x'')` read it.
    #[test]
    fn the_event_reads_skip_a_payload_beyond_the_cap_and_read_null_as_empty() {
        let dir = perfy_testkit::TestDir::new("event-capped-reads");
        let path = dir.join("e.db");
        let events = capped_fixture(&path, i64::try_from(MAX_PAYLOAD + 1).expect("cap"));
        let conn = crate::db::open(&path, crate::db::Access::ReadOnly).expect("open");
        assert_eq!(capped_reads(&conn), capped_expected(&events));
    }

    /// The store of the refused-row tests (item 519), rows in id order: a disk-full row over the payload cap at 5 s;
    /// a recording change (10 s), a history change (11 s), an inventory change of `gpu.0.name` (12 s) and a suspend
    /// (13 s) that decode; then two refused rows of each of the three kinds, one over the cap and one that does not
    /// decode, in an order where the newer one differs: recording changes over the cap (14 s) then undecodable
    /// (15 s), history changes undecodable (16 s) then over the cap (17 s), inventory changes over the cap (18 s) then
    /// undecodable (19 s). The events that decode.
    fn refused_fixture(conn: &Connection) -> [Event; 4] {
        let s = Timestamp::from_secs;
        let sid = "S-1-5-21-1-2-3-1001".to_owned();
        let events = [
            Event::RecordingChange {
                ts: s(10),
                on: false,
                sid: sid.clone(),
            },
            Event::RetentionChange {
                ts: s(11),
                old: 1,
                new: 2,
                sid,
            },
            Event::InventoryChange {
                ts: s(12),
                key: "gpu.0.name".to_owned(),
                old: Some("a".to_owned()),
                new: Some("b".to_owned()),
            },
            Event::Suspend { ts: s(13) },
        ];
        let over = |secs: i64, kind: EventKind| {
            conn.execute(
                "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, zeroblob(?3))",
                (s(secs).micros(), kind as i64, MAX_PAYLOAD as i64 + 1),
            )
            .expect("row over the cap");
        };
        let undecodable = |secs: i64, kind: EventKind, data: &[u8]| {
            conn.execute(
                "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, ?3)",
                (s(secs).micros(), kind as i64, data),
            )
            .expect("undecodable row");
        };
        over(5, EventKind::DiskFull);
        for e in &events {
            insert(conn, e).expect("event");
        }
        over(14, EventKind::RecordingChange);
        // State 7 is neither a start nor a stop.
        undecodable(15, EventKind::RecordingChange, &[7]);
        // Choice 0 is no history size.
        undecodable(16, EventKind::RetentionChange, &[0]);
        over(17, EventKind::RetentionChange);
        over(18, EventKind::InventoryChange);
        // Bits 0: neither an old nor a new value.
        undecodable(19, EventKind::InventoryChange, &[0]);
        events
    }

    /// A connection to a new store holding [`refused_fixture`], and its events that decode.
    fn refused_store(dir: &perfy_testkit::TestDir) -> (Connection, [Event; 4]) {
        let conn = crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let events = refused_fixture(&conn);
        (conn, events)
    }

    /// Item 519 (BC-3329): the reads of the newest recording change (the host's at its start and the request paths'
    /// among the newest rows) and of the newest history change count the newer rows of their kind that they refused,
    /// one over the cap and one that does not decode, with the reason of the newest of them, and return the change
    /// that decodes before them.
    #[test]
    fn the_newest_change_reads_count_the_newer_rows_they_refused() {
        let dir = perfy_testkit::TestDir::new("event-refused-newest");
        let (conn, events) = refused_store(&dir);
        let at = Timestamp::from_secs(30);
        let found = |event: &Event, reason: DecodeError| LastEvent {
            event: Some(event.clone()),
            refused: 2,
            reason: Some(reason),
        };
        let state = DecodeError::Invalid("recording change state");
        assert_eq!(
            [
                last_recording_change_read(&conn, at).expect("read"),
                last_recording_change_within(&conn, at, LOOKBACK_ROWS).expect("read"),
                last_retention_change(&conn).expect("read"),
            ],
            [
                found(&events[0], state.clone()),
                found(&events[0], state),
                found(&events[1], TOO_LONG),
            ]
        );
    }

    /// Item 519 (BC-3329): the read of the history choices counts every history change it refused, with the reason of
    /// the newest (by id), and keeps the choices of the change that decodes.
    #[test]
    fn the_history_choices_read_counts_the_changes_it_refused() {
        let dir = perfy_testkit::TestDir::new("event-refused-codes");
        let (conn, _) = refused_store(&dir);
        assert_eq!(
            retention_codes_to_keep(&conn, Timestamp::from_secs(0)).expect("read"),
            RetentionCodes {
                codes: vec![2, 1, 2],
                refused: 2,
                reason: Some(TOO_LONG),
            }
        );
    }

    /// Item 519 (BC-3329): a range read counts the rows of the range it refused, with the reason of the newest (by
    /// id): from 7 s to 30 s the six refused rows, the newest the undecodable inventory change; up to 16 s three, the
    /// newest the undecodable history change. The disk-full row over the cap at 5 s, which the read looks up before
    /// the range, is counted apart (519-correctness-1: it was counted as a row of the range). The events that decode
    /// are read.
    #[test]
    fn a_range_read_counts_the_rows_it_refused_with_the_newest_reason() {
        let dir = perfy_testkit::TestDir::new("event-refused-range");
        let (conn, events) = refused_store(&dir);
        let s = Timestamp::from_secs;
        let read = |to: i64| {
            let r = load_range_capped(&conn, s(7), s(to), MAX_EVENT_ROWS).expect("read");
            (
                r.events,
                r.left_out,
                (r.refused, r.reason),
                (r.refused_before, r.reason_before),
            )
        };
        assert_eq!(
            [read(30), read(16)],
            [
                (
                    events.to_vec(),
                    0,
                    (6, Some(DecodeError::Invalid("inventory change bits"))),
                    (1, Some(TOO_LONG))
                ),
                (
                    events.to_vec(),
                    0,
                    (3, Some(DecodeError::Invalid("history choice"))),
                    (1, Some(TOO_LONG))
                ),
            ]
        );
    }

    /// Item 519 (BC-3329): the read of the last changes of Now's records counts the inventory changes it refused (the
    /// rows of other kinds are not decoded), with the reason of the newest, and finds the change that decodes.
    #[test]
    fn the_last_changes_read_counts_the_inventory_changes_it_refused() {
        let dir = perfy_testkit::TestDir::new("event-refused-last-changes");
        let (conn, _) = refused_store(&dir);
        let read =
            crate::record::last_changes_read(&conn, &[&["gpu.#.name"]], Timestamp::from_secs(30))
                .expect("read");
        assert_eq!(
            read,
            crate::record::LastChanges {
                found: vec![Some(Timestamp::from_secs(12))],
                refused: 2,
                reason: Some(DecodeError::Invalid("inventory change bits")),
            }
        );
    }

    /// Item 519 (BC-3329): the read of every row counts every row the reads of the events refuse, of each kind, with
    /// the reason of the newest (by id); a store without a refused row gives none.
    #[test]
    fn the_read_of_every_row_counts_every_refused_row() {
        let dir = perfy_testkit::TestDir::new("event-refused-every-row");
        let (conn, events) = refused_store(&dir);
        let clean = perfy_testkit::TestDir::new("event-refused-every-row-clean");
        let clean =
            crate::db::open(&clean.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        for e in &events {
            insert(&clean, e).expect("event");
        }
        assert_eq!(
            (
                refused_rows(&conn).expect("read"),
                refused_rows(&clean).expect("read")
            ),
            (
                RowsRefused {
                    read: 11,
                    refused: 7,
                    reason: Some(DecodeError::Invalid("inventory change bits")),
                },
                RowsRefused {
                    read: 4,
                    refused: 0,
                    reason: None,
                }
            )
        );
    }

    /// Security review queries-1: disk-full episodes that overlap or touch are held as one time, so a gap under 50,000
    /// of them walks one, and its parts are those of the episodes taken one by one.
    #[test]
    fn overlapping_disk_full_episodes_are_one_time() {
        let full = |from: i64, until: i64| Event::DiskFull {
            ts: Timestamp::from_secs(from),
            until: Timestamp::from_secs(until),
            dropped_frames: 0,
        };
        let many: Vec<Event> = (0..50_000).map(|k| full(1_000 - k, 2_000 + k)).collect();
        let mut some: Vec<Event> = vec![full(10, 20), full(15, 30), full(30, 35), full(40, 41)];
        some.push(full(12, 13));
        let causes = GapCauses::new(&some);
        let slack = GapSlack {
            window_us: 60_000_000,
            join_us: 0,
        };
        let parts: Vec<(i64, i64, GapCause)> = causes
            .parts(Timestamp::from_secs(5), Timestamp::from_secs(50), slack)
            .iter()
            .map(|p| {
                (
                    p.from.micros() / 1_000_000,
                    p.to.micros() / 1_000_000,
                    p.cause,
                )
            })
            .collect();
        assert_eq!(
            (GapCauses::new(&many).full.len(), causes.full.len(), parts),
            (
                1,
                2,
                vec![
                    (5, 10, GapCause::Unknown),
                    (10, 35, GapCause::DiskFull),
                    (35, 40, GapCause::Unknown),
                    (40, 41, GapCause::DiskFull),
                    (41, 50, GapCause::Unknown)
                ]
            )
        );
    }

    /// Item 330 bench: a range read at its cap ([`MAX_EVENT_ROWS`] marks of a reader with its SID, after
    /// [`LOOKBACK_ROWS`] rows before the range), through `event_data!` with each payload decoded as it is read, against
    /// the former read, which collected every payload whole before decoding. Medians of 9 alternating runs. Numbers
    /// only; an optimized build gives the meaningful ones (bench_tests.rs).
    #[test]
    fn slow_bench_event_range_read_at_its_cap() {
        let dir = perfy_testkit::TestDir::new("event-bench-range");
        let mut conn =
            crate::db::open(&dir.join("e.db"), crate::db::Access::ReadWrite).expect("open");
        let n = i64::try_from(MAX_EVENT_ROWS + LOOKBACK_ROWS).expect("rows");
        let tx = conn.transaction().expect("transaction");
        for i in 0..n {
            let mark = Event::Mark {
                ts: Timestamp::from_secs(i),
                stop: i % 2 == 1,
                label: "build".to_owned(),
                sid: "S-1-5-21-1111111111-2222222222-3333333333-1001".to_owned(),
                run: None,
                root: None,
            };
            insert(&tx, &mark).expect("mark");
        }
        tx.commit().expect("commit");
        let (from, to) = (
            Timestamp::from_secs(i64::try_from(LOOKBACK_ROWS).expect("rows")),
            Timestamp::from_secs(n),
        );
        let after = || {
            load_range_capped(&conn, from, to, MAX_EVENT_ROWS)
                .expect("read")
                .events
                .len()
        };
        // The read before item 330: every payload into a vector, decoded once all rows were read.
        let former = || {
            let mut st = conn
                .prepare(
                    "SELECT id, ts, kind, coalesce(data, x''), NULL FROM event WHERE id IN \
                     (SELECT id FROM event WHERE ts >= ?1 AND ts <= ?2 ORDER BY id DESC LIMIT ?4) \
                     UNION ALL SELECT id, ts, kind, coalesce(data, x''), NULL FROM event WHERE id IN \
                     (SELECT id FROM event WHERE ts < ?1 ORDER BY ts DESC LIMIT ?5) AND kind = ?3 \
                     UNION ALL SELECT NULL, NULL, NULL, NULL, count(*) FROM event WHERE ts >= ?1 AND ts <= ?2",
                )
                .expect("former statement");
            type Former = (
                Option<i64>,
                Option<i64>,
                Option<i64>,
                Option<Vec<u8>>,
                Option<i64>,
            );
            let rows: Vec<Former> = st
                .query_map(
                    (
                        from.micros(),
                        to.micros(),
                        EventKind::DiskFull as i64,
                        i64::try_from(MAX_EVENT_ROWS).expect("cap"),
                        i64::try_from(LOOKBACK_ROWS).expect("rows"),
                    ),
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("rows");
            let mut events: Vec<(i64, i64, i64, Vec<u8>)> = rows
                .into_iter()
                .filter_map(|(id, ts, kind, data, _)| {
                    Some((id?, ts?, kind?, data.unwrap_or_default()))
                })
                .collect();
            events.sort_unstable_by_key(|e| e.0);
            events
                .into_iter()
                .filter_map(|(_, ts, kind, data)| Event::decode(ts, kind, &data).ok())
                .count()
        };
        // The two reads alternate, so that a change of the machine's load weighs on both.
        let ms = |f: &dyn Fn() -> usize| {
            let started = std::time::Instant::now();
            assert_eq!(f(), MAX_EVENT_ROWS);
            started.elapsed().as_secs_f64() * 1e3
        };
        let (mut a, mut b): (Vec<f64>, Vec<f64>) =
            (0..9).map(|_| (ms(&after), ms(&former))).unzip();
        a.sort_unstable_by(f64::total_cmp);
        b.sort_unstable_by(f64::total_cmp);
        let (after_ms, former_ms) = (a[4], b[4]);
        // Item 519: the read of every row that `perfy-collector doctor` makes, over the same rows.
        let mut every: Vec<f64> = (0..9)
            .map(|_| {
                let started = std::time::Instant::now();
                let read = refused_rows(&conn).expect("every row");
                assert_eq!(
                    (read.read, read.refused),
                    (u64::try_from(n).expect("rows"), 0)
                );
                started.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        every.sort_unstable_by(f64::total_cmp);
        eprintln!(
            "item 330 bench, a range read of {MAX_EVENT_ROWS} marks after {LOOKBACK_ROWS} rows: {after_ms:.2} ms, \
             former read {former_ms:.2} ms; every row of the {n} (item 519) {:.2} ms",
            every[4]
        );
    }

    /// Item 330: a payload longer than any event's is refused by its length, unread. Under a SQLite heap limit smaller
    /// than such a payload, every read of the event table (a range with the disk-full episodes before it, the last
    /// recording change of the request paths and of the host's start, the history changes, the last inventory
    /// changes of Now's records, every event) skips it; each of them failed for lack of memory when it read the
    /// payload whole. In a process of its own (`inventory::tests::fresh`): SQLite's heap limit is the whole
    /// process's.
    #[test]
    fn oversized_event_payloads_are_refused_without_being_read() {
        use crate::inventory::tests::fresh;
        const NAME: &str = "event::tests::oversized_event_payloads_are_refused_without_being_read";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        const LIMIT: i64 = 2 * 1024 * 1024;
        let dir = perfy_testkit::TestDir::new("event-capped-heap");
        let path = dir.join("e.db");
        let events = capped_fixture(&path, LIMIT);
        let conn = crate::db::open(&path, crate::db::Access::ReadOnly).expect("open");
        // Reading a payload needs one allocation of more than its size, which the limit always refuses.
        let limit: i64 = conn
            .query_row(&format!("PRAGMA hard_heap_limit = {LIMIT}"), [], |r| {
                r.get(0)
            })
            .expect("heap limit");
        assert_eq!(
            (limit, capped_reads(&conn)),
            (LIMIT, capped_expected(&events))
        );
    }
}

#[cfg(test)]
#[path = "event_campaign_tests.rs"]
mod campaign_tests;
