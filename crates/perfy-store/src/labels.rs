//! Analytics tables (storage.md §4, analytics.md §11.2, M6b): limiter episodes and workload sessions written by
//! the collector's online classifier. The per-second records are series of the `labels` sample group.
//!
//! Rows reach the writer as [`EpisodeRow`] and [`SessionRow`] and are committed with the next stage row or
//! flush, in its transaction (like the events), so a crash loses at most the rows of the last stage interval.
//! They are kept forever (storage.md §10). The writer checks a row before queuing it ([`EpisodeRow::valid`],
//! [`SessionRow::valid`]), so a bad row can never make a stage commit fail.
//!
//! Blobs (no envelope; like the inventory snapshot): a version byte (1 for `episode.top`; 1 to 4 for a summary, as
//! below), then varints and length-prefixed UTF-8.
//! - `episode.top`: the count of images (at most [`MAX_LIST`]), then per image its name (at most
//!   [`MAX_TEXT`] bytes) and its share in units of 0.01 %.
//! - `workload_session.summary`: states (count, then code byte and seconds), limiters (count, then kind byte,
//!   entity key and seconds), peaks (count, then kind byte, entity key and S̃ in 0.01 %), version 2 (DEC-99
//!   item 5, before the format freeze): means (count, then kind byte, entity key, the mean S̃ over the ON
//!   seconds in 0.01 % and the number of ON seconds), then top images (as an episode's), then a byte with bit 0
//!   "fps p50 follows" and bit 1 "fps p1 follows" and those rates in 0.001 fps. Version 1 summaries (written
//!   before) decode without means. Version 3 (GAME-TARGET, 274): the same layout, and bit 2 of that byte "game
//!   follows", then after the rates the game's image name (at most [`MAX_TEXT`] bytes, not empty). Version 4 (D-15):
//!   the same layout, and bit 3 of that byte "capped frame rate follows", then after the game the number of the
//!   session's CAPPED seconds with a frame rate and, when it is not 0, their median rate in 0.001 fps. Bit 2 is
//!   refused in versions 1 and 2, bit 3 in versions 1 to 3, every other bit in every version. A build before
//!   version N refuses a version N summary: its readers leave the row out as one that does not decode, and its
//!   migration stops at it as a newer blob.
//!
//! Decoding is bounded (every count capped before allocation, trailing bytes rejected) and never panics. Every read
//! selects a blob through its size cap ([`MAX_TOP_BLOB`], [`MAX_SUMMARY_BLOB`]): a longer one is refused unread, and
//! its row is left out as one that does not decode (item 518, BC-3327).

use crate::bytes::{DecodeError, Reader, Writer, varint_len};
use crate::capped::capped;
use perfy_model::time::Timestamp;
use rusqlite::Connection;
use rusqlite::types::ValueRef;

/// Version byte of the episode blob and of version 1 session summaries.
const VERSION: u8 = 1;
/// Version byte of the session summaries of DEC-99 item 5 (the means over ON seconds), before the game.
const MEANS_VERSION: u8 = 2;
/// Version byte of the session summaries of GAME-TARGET (274): the game of a GAME session may follow.
const GAME_VERSION: u8 = 3;
/// Version byte of the session summary since D-15: the frame rate of a GAME session's CAPPED seconds may follow.
pub const SUMMARY_VERSION: u8 = 4;
/// Frame-rate flags byte of the summary: the median rate follows, the 1st percentile follows, the game follows
/// (version 3), the capped frame rate follows (version 4).
const FLAG_FPS_P50: u8 = 1;
const FLAG_FPS_P1: u8 = 2;
const FLAG_GAME: u8 = 4;
const FLAG_FPS_CAPPED: u8 = 8;
/// Items of one list at most.
pub const MAX_LIST: usize = 64;
/// Bytes of one text (image name, entity key) at most.
pub const MAX_TEXT: usize = 1024;
/// Rows returned by one range query at most.
pub const MAX_ROWS: usize = 10_000;
/// Shares and scores are stored in units of 0.01 % (this many per 1).
const SHARE_PER_ONE: f64 = 10_000.0;
/// Frame rates are stored in units of 0.001 fps (this many per fps).
const FPS_PER_ONE: f64 = 1_000.0;

/// The most bytes of a text as [`put_text`] writes it and [`get_text`] reads it.
const MAX_TEXT_LEN: usize = varint_len(MAX_TEXT as u64) + MAX_TEXT;
/// The most bytes of a list of shares as [`get_shares`] reads it: the count, then per image its name and a share of
/// any varint (a share above 1, which an earlier build could write, is read and left out, BC-3133).
const MAX_SHARES_LEN: usize =
    varint_len(MAX_LIST as u64) + MAX_LIST * (MAX_TEXT_LEN + varint_len(u64::MAX));
/// The most bytes of a `u32` count of seconds.
const SECONDS_LEN: usize = varint_len(u32::MAX as u64);

/// The most bytes of `episode.top` (item 518, BC-3327): the longest blob [`decode_top`] accepts, a version byte and
/// [`MAX_LIST`] images of [`MAX_TEXT`] bytes with their shares at the widest varint; it holds every blob
/// [`encode_top`] writes for a row [`EpisodeRow::valid`] accepts, and the rows earlier builds wrote. 66 306 bytes.
/// Every read of the table refuses a longer blob unread ([`top_data!`]).
pub const MAX_TOP_BLOB: usize = 1 + MAX_SHARES_LEN;

/// The most bytes of `workload_session.summary` (item 518, BC-3327): the longest blob [`decode_summary`] accepts
/// (version 4, every count at [`MAX_LIST`], every text at [`MAX_TEXT`] bytes, every varint at its widest: a `u32`
/// count of seconds 5 bytes, a share, score or rate 10): the version byte, the states, limiters, peaks and means,
/// the top images, the flags byte, two rates, the game and the capped frame rate. It holds every blob
/// [`encode_summary`] writes for a row [`SessionRow::valid`] accepts, and the rows earlier builds wrote (versions 1
/// to 3 are shorter). 266 860 bytes. Every read of the table refuses a longer blob unread ([`summary_data!`]).
pub const MAX_SUMMARY_BLOB: usize = 1
    + varint_len(MAX_LIST as u64)
    + MAX_LIST * (1 + SECONDS_LEN)
    + varint_len(MAX_LIST as u64)
    + MAX_LIST * (1 + MAX_TEXT_LEN + SECONDS_LEN)
    + varint_len(MAX_LIST as u64)
    + MAX_LIST * (1 + MAX_TEXT_LEN + varint_len(u64::MAX))
    + varint_len(MAX_LIST as u64)
    + MAX_LIST * (1 + MAX_TEXT_LEN + varint_len(u64::MAX) + SECONDS_LEN)
    + MAX_SHARES_LEN
    + 1
    + 2 * varint_len(u64::MAX)
    + MAX_TEXT_LEN
    + SECONDS_LEN
    + varint_len(u64::MAX);

// `top_data!` and `summary_data!` state the caps as numbers: a change of the limits fails the build until they are
// updated.
const _: () = assert!(MAX_TOP_BLOB == 66_306 && MAX_SUMMARY_BLOB == 266_860);

/// Why an episode's top images longer than [`MAX_TOP_BLOB`] are refused.
const TOP_TOO_LONG: DecodeError = DecodeError::TooLarge {
    what: "episode top images size in bytes",
    max: MAX_TOP_BLOB as u64,
};

/// Why a session summary longer than [`MAX_SUMMARY_BLOB`] is refused.
const SUMMARY_TOO_LONG: DecodeError = DecodeError::TooLarge {
    what: "session summary size in bytes",
    max: MAX_SUMMARY_BLOB as u64,
};

/// The value of `episode.top` that every read selects in its place (item 518, [`crate::capped::capped_blob!`] with
/// the cap [`MAX_TOP_BLOB`] written as a number): the blob when it has at most that many bytes, else -1, unread.
macro_rules! top_data {
    () => {
        crate::capped::capped_blob!("top", "66306")
    };
}
// For the test of the numbers (`capped::tests`); the reads of this module use the macro in place.
#[cfg(test)]
pub(crate) use top_data;

/// The value of `workload_session.summary` that every read selects in its place (item 518, with the cap
/// [`MAX_SUMMARY_BLOB`] written as a number): the blob when it has at most that many bytes, else -1, unread.
macro_rules! summary_data {
    () => {
        crate::capped::capped_blob!("summary", "266860")
    };
}
pub(crate) use summary_data;

/// The value of `episode.entity` that every read of its text selects in its place (item 628, BC-3745; [`MAX_TEXT`]
/// written as a number): the text when it has at most that many bytes, else NULL, unread (SQLite takes the byte
/// length from the record header, as for [`crate::capped::capped_blob!`]). The writer refuses a longer entity
/// ([`EpisodeRow::valid`]), so only a damaged or crafted file holds one, up to SQLite's limit of 10^9 bytes; the
/// column is NOT NULL, so NULL stands for such a value and no stored key equals it. A read of its size only takes
/// `octet_length(entity)`, also from the header (the history profile, `stats::history_profile_of`); never
/// `length(CAST(entity AS BLOB))` or `length(entity)`, which read the whole value. The rule holds for every size
/// the store measures, of a TEXT column and of a BLOB column alike (item 634): STRICT checks a type only on write
/// and the open runs no `quick_check`, so a crafted file holds a TEXT of up to 10^9 bytes in a BLOB column, and
/// `length(data)` reads such a value whole where it takes a BLOB's size from the header. Every size sum of
/// `stats::efficiency`, `stats::history_profile_of` and `format_stats`, and the block length of
/// `proc_query::sealed_blocks`, therefore take `octet_length`; no query of the store's shipped code names `length(`
/// of a stored column. Only test code does (test modules, `*_tests.rs` files and `testutil.rs`), on values the test
/// wrote itself. The test `labels::tests::no_shipped_query_measures_a_stored_column_with_length` scans the crate's
/// sources for it (review 634-tests-1).
macro_rules! entity_data {
    () => {
        "CASE WHEN octet_length(entity) > 1024 THEN NULL ELSE entity END"
    };
}
pub(crate) use entity_data;

/// An episode's top images as [`top_data!`] selects them, decoded; a blob longer than [`MAX_TOP_BLOB`] and a value
/// that is no blob are refused with their reason.
fn stored_top(value: ValueRef<'_>) -> Result<Vec<(String, f64)>, DecodeError> {
    const NO_BLOB: &str = "episode top images that are no blob";
    decode_top(capped(value, TOP_TOO_LONG, NO_BLOB)?.ok_or(DecodeError::Invalid(NO_BLOB))?)
}

/// A session summary as [`summary_data!`] selects it, decoded into `row`; a blob longer than [`MAX_SUMMARY_BLOB`]
/// and a value that is no blob are refused with their reason.
pub(crate) fn stored_summary(row: &mut SessionRow, value: ValueRef<'_>) -> Result<(), DecodeError> {
    let data = stored_summary_bytes(value)?;
    decode_summary(row, data)
}

/// The bytes of a session summary as [`summary_data!`] selects it (refused as [`stored_summary`] refuses them).
pub(crate) fn stored_summary_bytes(value: ValueRef<'_>) -> Result<&[u8], DecodeError> {
    const NO_BLOB: &str = "session summary that is no blob";
    capped(value, SUMMARY_TOO_LONG, NO_BLOB)?.ok_or(DecodeError::Invalid(NO_BLOB))
}

/// A limiter episode (analytics.md §8 d, §11.2).
#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeRow {
    /// Resource kind code (analytics `ResourceKind`).
    pub resource: u8,
    /// Entity key of the resource (the entity of its label series).
    pub entity: String,
    pub start: Timestamp,
    /// Exclusive.
    pub end: Timestamp,
    pub sustained: bool,
    /// Tag bitset.
    pub tags: u64,
    /// 0-1.
    pub confidence: f64,
    /// Workload code, if one was the most frequent.
    pub workload: Option<u8>,
    /// Classifier version.
    pub version: u32,
    /// Image names with their share of the resource, highest first.
    pub top: Vec<(String, f64)>,
}

/// A workload session and its summary (analytics.md §11.2).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    /// Workload code.
    pub workload: u8,
    pub start: Timestamp,
    /// Exclusive.
    pub end: Timestamp,
    /// Seconds labelled with the workload.
    pub seconds: u32,
    pub version: u32,
    /// Seconds per state code.
    pub states: Vec<(u8, u32)>,
    /// Seconds per dominant resource (kind code, entity key).
    pub limiters: Vec<(u8, String, u32)>,
    /// Highest S̃ per resource (kind code, entity key, 0-1).
    pub peaks: Vec<(u8, String, f64)>,
    /// Mean S̃ per resource over its ON seconds (kind code, entity key, 0-1, ON seconds); empty in summaries
    /// of version 1.
    pub means: Vec<(u8, String, f64, u32)>,
    /// Image names with their share of the session's CPU time.
    pub top: Vec<(String, f64)>,
    pub fps_p50: Option<f64>,
    pub fps_p1: Option<f64>,
    /// GAME: the image name of the process the GAME label named in most of the session's seconds (GAME-TARGET,
    /// 274); `None` without one and in summaries of versions 1 and 2.
    pub game: Option<String>,
    /// GAME (D-15): the frame rate of the session's CAPPED seconds; `None` for the other workloads and in summaries
    /// of versions 1 to 3 (not measured).
    pub fps_capped: Option<CappedFps>,
}

/// The frame rate of a GAME session's CAPPED seconds (D-15).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CappedFps {
    /// CAPPED seconds with a frame rate.
    pub seconds: u32,
    /// Their median frame rate; `Some` exactly when `seconds` is not 0.
    pub p50: Option<f64>,
}

fn text_ok(t: &str) -> bool {
    t.len() <= MAX_TEXT
}

fn share_ok(s: f64) -> bool {
    s.is_finite() && (0.0..=1.0).contains(&s)
}

/// A frame rate a session summary may hold: finite, from 0 to below 10^6 frames per second. Checked on write
/// ([`SessionRow::valid`]) and on read ([`decode_summary`], R398-F05), so that a row written outside this build
/// cannot put an absurd rate into a text.
fn fps_ok(f: f64) -> bool {
    f.is_finite() && (0.0..1e6).contains(&f)
}

impl EpisodeRow {
    /// Whether the row can be stored: a non-empty range, finite values in range, bounded lists and texts.
    pub fn valid(&self) -> bool {
        self.end > self.start
            && !self.entity.is_empty()
            && text_ok(&self.entity)
            && share_ok(self.confidence)
            && i64::try_from(self.tags).is_ok()
            && self.top.len() <= MAX_LIST
            && self.top.iter().all(|(i, s)| text_ok(i) && share_ok(*s))
    }
}

impl SessionRow {
    /// Whether the row can be stored (as [`EpisodeRow::valid`]).
    pub fn valid(&self) -> bool {
        let fps_ok = |f: Option<f64>| f.is_none_or(fps_ok);
        self.end > self.start
            && self.seconds > 0
            && self.workload > 0
            && self.states.len() <= MAX_LIST
            && self.limiters.len() <= MAX_LIST
            && self.limiters.iter().all(|(_, e, _)| text_ok(e))
            && self.peaks.len() <= MAX_LIST
            && self
                .peaks
                .iter()
                .all(|(_, e, s)| text_ok(e) && share_ok(*s))
            && self.means.len() <= MAX_LIST
            && self
                .means
                .iter()
                .all(|(_, e, s, n)| text_ok(e) && share_ok(*s) && *n > 0)
            && self.top.len() <= MAX_LIST
            && self.top.iter().all(|(i, s)| text_ok(i) && share_ok(*s))
            && fps_ok(self.fps_p50)
            && fps_ok(self.fps_p1)
            && self
                .game
                .as_deref()
                .is_none_or(|g| !g.is_empty() && text_ok(g))
            && self
                .fps_capped
                .is_none_or(|c| fps_ok(c.p50) && c.p50.is_some() == (c.seconds > 0))
    }
}

fn put_text(w: &mut Writer, t: &str) {
    w.varint(t.len() as u64);
    w.bytes(t.as_bytes());
}

fn get_text(r: &mut Reader<'_>, what: &'static str) -> Result<String, DecodeError> {
    let n = r.count(what, MAX_TEXT as u64)?;
    String::from_utf8(r.bytes(n)?.to_vec()).map_err(|_| DecodeError::Invalid(what))
}

fn units(v: f64, per_one: f64) -> u64 {
    (v * per_one).round().max(0.0) as u64
}

fn put_shares(w: &mut Writer, list: &[(String, f64)]) {
    w.varint(list.len() as u64);
    for (name, share) in list {
        put_text(w, name);
        w.varint(units(*share, SHARE_PER_ONE));
    }
}

fn get_shares(r: &mut Reader<'_>) -> Result<Vec<(String, f64)>, DecodeError> {
    let n = r.count("images", MAX_LIST as u64)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let name = get_text(r, "image name")?;
        let share = r.varint()? as f64 / SHARE_PER_ONE;
        // BC-3133: a share above 1, which `share_ok` refuses on write, is left out on read.
        if share_ok(share) {
            out.push((name, share));
        }
    }
    Ok(out)
}

/// Encodes an episode's top images.
pub fn encode_top(top: &[(String, f64)]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(VERSION);
    put_shares(&mut w, top);
    w.into_vec()
}

/// Decodes an episode's top images.
pub fn decode_top(data: &[u8]) -> Result<Vec<(String, f64)>, DecodeError> {
    let mut r = Reader::new(data);
    if r.u8()? != VERSION {
        return Err(DecodeError::Invalid("episode blob version"));
    }
    let top = get_shares(&mut r)?;
    r.finish()?;
    Ok(top)
}

/// Encodes a session's summary.
pub fn encode_summary(s: &SessionRow) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(SUMMARY_VERSION);
    w.varint(s.states.len() as u64);
    for (code, n) in &s.states {
        w.u8(*code);
        w.varint(u64::from(*n));
    }
    w.varint(s.limiters.len() as u64);
    for (kind, entity, n) in &s.limiters {
        w.u8(*kind);
        put_text(&mut w, entity);
        w.varint(u64::from(*n));
    }
    w.varint(s.peaks.len() as u64);
    for (kind, entity, peak) in &s.peaks {
        w.u8(*kind);
        put_text(&mut w, entity);
        w.varint(units(*peak, SHARE_PER_ONE));
    }
    w.varint(s.means.len() as u64);
    for (kind, entity, mean, n) in &s.means {
        w.u8(*kind);
        put_text(&mut w, entity);
        w.varint(units(*mean, SHARE_PER_ONE));
        w.varint(u64::from(*n));
    }
    put_shares(&mut w, &s.top);
    // A game the decoder would refuse (empty, or longer than MAX_TEXT) is not written; `valid` refuses such a row.
    let game = s.game.as_deref().filter(|g| !g.is_empty() && text_ok(g));
    let flag = |set: bool, bit: u8| if set { bit } else { 0 };
    w.u8(flag(s.fps_p50.is_some(), FLAG_FPS_P50)
        | flag(s.fps_p1.is_some(), FLAG_FPS_P1)
        | flag(game.is_some(), FLAG_GAME)
        | flag(s.fps_capped.is_some(), FLAG_FPS_CAPPED));
    for f in [s.fps_p50, s.fps_p1].into_iter().flatten() {
        w.varint(units(f, FPS_PER_ONE));
    }
    if let Some(g) = game {
        put_text(&mut w, g);
    }
    // D-15: the median follows a count that is not 0; a count without a median (which `valid` refuses) is written as
    // no capped second, so the blob always decodes.
    if let Some(c) = s.fps_capped {
        match c.p50.filter(|_| c.seconds > 0) {
            Some(p50) => {
                w.varint(u64::from(c.seconds));
                w.varint(units(p50, FPS_PER_ONE));
            }
            None => w.varint(0),
        }
    }
    w.into_vec()
}

fn seconds(r: &mut Reader<'_>) -> Result<u32, DecodeError> {
    u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("seconds"))
}

/// Decodes a session's summary (version 1 to 4) into `row` (whose columns are already set).
pub(crate) fn decode_summary(row: &mut SessionRow, data: &[u8]) -> Result<(), DecodeError> {
    let mut r = Reader::new(data);
    let version = r.u8()?;
    if !(VERSION..=SUMMARY_VERSION).contains(&version) {
        return Err(DecodeError::Invalid("session blob version"));
    }
    let n = r.count("states", MAX_LIST as u64)?;
    for _ in 0..n {
        let code = r.u8()?;
        row.states.push((code, seconds(&mut r)?));
    }
    let n = r.count("limiters", MAX_LIST as u64)?;
    for _ in 0..n {
        let kind = r.u8()?;
        let entity = get_text(&mut r, "entity key")?;
        row.limiters.push((kind, entity, seconds(&mut r)?));
    }
    let n = r.count("peaks", MAX_LIST as u64)?;
    for _ in 0..n {
        let kind = r.u8()?;
        let entity = get_text(&mut r, "entity key")?;
        let peak = r.varint()? as f64 / SHARE_PER_ONE;
        // BC-3133: checked on read as on write.
        if share_ok(peak) {
            row.peaks.push((kind, entity, peak));
        }
    }
    if version >= MEANS_VERSION {
        let n = r.count("means", MAX_LIST as u64)?;
        for _ in 0..n {
            let kind = r.u8()?;
            let entity = get_text(&mut r, "entity key")?;
            let mean = r.varint()? as f64 / SHARE_PER_ONE;
            let on = seconds(&mut r)?;
            if on == 0 {
                return Err(DecodeError::Invalid("a mean over no ON second"));
            }
            // BC-3133: checked on read as on write.
            if share_ok(mean) {
                row.means.push((kind, entity, mean, on));
            }
        }
    }
    row.top = get_shares(&mut r)?;
    let flags = r.u8()?;
    let known = match version {
        SUMMARY_VERSION.. => FLAG_FPS_P50 | FLAG_FPS_P1 | FLAG_GAME | FLAG_FPS_CAPPED,
        GAME_VERSION => FLAG_FPS_P50 | FLAG_FPS_P1 | FLAG_GAME,
        _ => FLAG_FPS_P50 | FLAG_FPS_P1,
    };
    if flags & !known != 0 {
        return Err(DecodeError::Invalid("frame rate flags"));
    }
    // R398-F05, BC-3133: a rate outside `fps_ok` reads as not measured; the field is still consumed, so the rest of
    // the row decodes as written.
    let rate = |raw: u64| Some(raw as f64 / FPS_PER_ONE).filter(|f| fps_ok(*f));
    if flags & FLAG_FPS_P50 != 0 {
        row.fps_p50 = rate(r.varint()?);
    }
    if flags & FLAG_FPS_P1 != 0 {
        row.fps_p1 = rate(r.varint()?);
    }
    if flags & FLAG_GAME != 0 {
        let game = get_text(&mut r, "game image")?;
        if game.is_empty() {
            return Err(DecodeError::Invalid("an empty game image"));
        }
        row.game = Some(game);
    }
    if flags & FLAG_FPS_CAPPED != 0 {
        let n = seconds(&mut r)?;
        if n > 0 {
            // A median out of range leaves the whole capped figure unmeasured: a count without its median is
            // not a valid figure (`SessionRow::valid`).
            row.fps_capped = rate(r.varint()?).map(|p50| CappedFps {
                seconds: n,
                p50: Some(p50),
            });
        } else {
            row.fps_capped = Some(CappedFps {
                seconds: 0,
                p50: None,
            });
        }
    }
    r.finish()
}

/// Inserts an episode (in the caller's transaction).
pub fn insert_episode(conn: &Connection, e: &EpisodeRow) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO episode (resource, entity, start_ts, end_ts, sustained, tags, confidence, workload, \
         version, top) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        rusqlite::params![
            i64::from(e.resource),
            e.entity,
            e.start.micros(),
            e.end.micros(),
            i64::from(e.sustained),
            i64::try_from(e.tags).unwrap_or(0),
            e.confidence,
            e.workload.map(i64::from),
            i64::from(e.version),
            encode_top(&e.top),
        ],
    )?;
    Ok(())
}

/// Inserts a session (in the caller's transaction).
pub fn insert_session(conn: &Connection, s: &SessionRow) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO workload_session (workload, start_ts, end_ts, seconds, version, summary) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            i64::from(s.workload),
            s.start.micros(),
            s.end.micros(),
            i64::from(s.seconds),
            i64::from(s.version),
            encode_summary(s),
        ],
    )?;
    Ok(())
}

/// What a range query read, with the rows whose blob did not decode (left out, by id).
#[derive(Debug, Clone, PartialEq)]
pub struct Read<T> {
    pub rows: Vec<T>,
    pub corrupt: Vec<i64>,
    /// Item 597 (BC-911): the rows of the range older than the rows read, past [`MAX_ROWS`], not read (0 for
    /// [`longest_sessions`], whose [`Ranked::total`] counts every row).
    pub left_out: u64,
}

impl<T> Default for Read<T> {
    fn default() -> Self {
        Read {
            rows: Vec::new(),
            corrupt: Vec::new(),
            left_out: 0,
        }
    }
}

/// The rows a capped read read and the count of every row of its range (the last column of its statement).
#[derive(Default)]
struct Counted {
    read: u64,
    total: u64,
}

impl Counted {
    /// One row of the statement, whose column `total` holds the count of the range.
    fn row(&mut self, r: &rusqlite::Row<'_>, total: usize) -> rusqlite::Result<()> {
        self.read = self.read.saturating_add(1);
        self.total = u64::try_from(r.get::<_, i64>(total)?).unwrap_or(0);
        Ok(())
    }

    /// The rows of the range not read.
    fn left_out(&self) -> u64 {
        self.total.saturating_sub(self.read)
    }
}

/// The episodes overlapping `[from, to)`, by start: the newest [`MAX_ROWS`] by start, the older ones counted in
/// [`Read::left_out`] (item 597, BC-911, as `event::load_range_capped`). One statement, so the rows and the count
/// come from one snapshot (BC-99); the ids of the newest are picked first, so only their blobs are read, and the
/// count is a scalar subquery over the `end_ts` index (as [`longest_sessions`], BC-942).
pub fn episodes(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<Read<EpisodeRow>> {
    // Item 518 (BC-3327): the top images through their size cap, so a longer blob is refused unread; item 628
    // (BC-3745): the entity through `MAX_TEXT`, so a longer text is refused unread.
    let mut st = conn.prepare(concat!(
        "SELECT id, resource, ",
        entity_data!(),
        ", start_ts, end_ts, sustained, tags, confidence, workload, version, ",
        top_data!(),
        ", (SELECT count(*) FROM episode WHERE end_ts > ?1 AND start_ts < ?2) FROM episode WHERE id IN \
         (SELECT id FROM episode WHERE end_ts > ?1 AND start_ts < ?2 ORDER BY start_ts DESC, id DESC LIMIT ?3) \
         ORDER BY start_ts, id"
    ))?;
    let mut out = Read::default();
    let mut counted = Counted::default();
    let mut rows = st.query((from.micros(), to.micros(), MAX_ROWS as i64))?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        counted.row(r, 11)?;
        let Ok(top) = stored_top(r.get_ref(10)?) else {
            out.corrupt.push(id);
            continue;
        };
        // An entity longer than `MAX_TEXT` (NULL here) or that is not UTF-8 is a row that does not decode, never an
        // error of the whole read.
        let entity = match r.get_ref(2)? {
            ValueRef::Text(t) => std::str::from_utf8(t).ok().map(str::to_owned),
            _ => None,
        };
        let Some(entity) = entity else {
            out.corrupt.push(id);
            continue;
        };
        out.rows.push(EpisodeRow {
            resource: u8::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
            entity,
            start: Timestamp::from_micros(r.get(3)?),
            end: Timestamp::from_micros(r.get(4)?),
            sustained: r.get::<_, i64>(5)? != 0,
            tags: u64::try_from(r.get::<_, i64>(6)?).unwrap_or(0),
            confidence: r.get(7)?,
            workload: r
                .get::<_, Option<i64>>(8)?
                .and_then(|w| u8::try_from(w).ok()),
            version: u32::try_from(r.get::<_, i64>(9)?).unwrap_or(0),
            top,
        });
    }
    out.left_out = counted.left_out();
    Ok(out)
}

/// The sessions overlapping `[from, to)`, by start: the newest [`MAX_ROWS`] by start, the older ones counted in
/// [`Read::left_out`] (item 597, BC-911; one statement, as [`episodes`]).
pub fn sessions(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<Read<SessionRow>> {
    // Item 518 (BC-3327): the summary through its size cap, so a longer blob is refused unread.
    let mut st = conn.prepare(concat!(
        "SELECT id, workload, start_ts, end_ts, seconds, version, ",
        summary_data!(),
        ", (SELECT count(*) FROM workload_session WHERE end_ts > ?1 AND start_ts < ?2) FROM workload_session \
         WHERE id IN (SELECT id FROM workload_session WHERE end_ts > ?1 AND start_ts < ?2 \
         ORDER BY start_ts DESC, id DESC LIMIT ?3) ORDER BY start_ts, id"
    ))?;
    let mut out = Read::default();
    let mut counted = Counted::default();
    let mut rows = st.query((from.micros(), to.micros(), MAX_ROWS as i64))?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        counted.row(r, 7)?;
        let mut row = session_row(r)?;
        match stored_summary(&mut row, r.get_ref(6)?) {
            Ok(()) => out.rows.push(row),
            Err(_) => out.corrupt.push(id),
        }
    }
    out.left_out = counted.left_out();
    Ok(out)
}

/// What [`longest_sessions`] read: at most `cap` sessions and the count of every matching row.
#[derive(Debug, Default)]
pub struct Ranked {
    pub read: Read<SessionRow>,
    /// Every session of the range with one of the workloads, the ones not returned included.
    pub total: u64,
}

/// The longest `cap` sessions overlapping `[from, to)` whose workload is one of `workloads` (ties: the later
/// start), in that order, and the count of every such session (Sessions review Info item: the ranking runs over
/// all rows of the range, not over the first [`MAX_ROWS`] by start). One statement, so the rows and the count
/// come from one snapshot (BC-99); the workload codes are bound parameters.
pub fn longest_sessions(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    workloads: &[u8],
    cap: usize,
) -> rusqlite::Result<Ranked> {
    let mut out = Ranked::default();
    let mut codes = workloads.to_vec();
    codes.sort_unstable();
    codes.dedup();
    if codes.is_empty() || cap == 0 {
        return Ok(out);
    }
    let mut st = conn.prepare(&longest_sql(codes.len()))?;
    let limit = i64::try_from(cap).unwrap_or(i64::MAX);
    let mut params: Vec<i64> = vec![from.micros(), to.micros(), limit];
    params.extend(codes.iter().map(|&w| i64::from(w)));
    let mut rows = st.query(rusqlite::params_from_iter(params))?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        out.total = u64::try_from(r.get::<_, i64>(7)?).unwrap_or(0);
        let mut row = session_row(r)?;
        match stored_summary(&mut row, r.get_ref(6)?) {
            Ok(()) => out.read.rows.push(row),
            Err(_) => out.read.corrupt.push(id),
        }
    }
    Ok(out)
}

/// The statement of [`longest_sessions`] for `n` distinct workload codes, bound as `?4` to `?(n + 3)` (only
/// placeholders enter the text). SOAK-REVIEW-FIX L1 (BC-942): the ids of the longest `?3` are ranked first
/// (the sort holds ids and keys, not summaries), only those rows are read, and the count is a scalar subquery
/// of the same statement. A window count (`count(*) OVER ()`) would materialise every row of the range,
/// summary blobs included, before the limit. Item 518: the summary through its size cap ([`summary_data!`]).
fn longest_sql(n: usize) -> String {
    let codes = (4..n.saturating_add(4))
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let range = format!("end_ts > ?1 AND start_ts < ?2 AND workload IN ({codes})");
    format!(
        "SELECT id, workload, start_ts, end_ts, seconds, version, {}, \
         (SELECT count(*) FROM workload_session WHERE {range}) FROM workload_session WHERE id IN \
         (SELECT id FROM workload_session WHERE {range} ORDER BY seconds DESC, start_ts DESC, id DESC LIMIT ?3) \
         ORDER BY seconds DESC, start_ts DESC, id DESC",
        summary_data!()
    )
}

/// The columns 1 to 5 of a `workload_session` row (workload, start, end, seconds, version); the summary is
/// decoded by the caller.
fn session_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        workload: u8::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
        start: Timestamp::from_micros(r.get(2)?),
        end: Timestamp::from_micros(r.get(3)?),
        seconds: u32::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
        version: u32::try_from(r.get::<_, i64>(5)?).unwrap_or(0),
        states: Vec::new(),
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
    })
}

#[cfg(test)]
#[path = "labels_tests.rs"]
pub(crate) mod tests;
