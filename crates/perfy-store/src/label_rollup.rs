//! Label rollups (storage.md §10, analytics.md §11.2, M6b): per UTC day and level (L1 = 60 s, L2 = 3600 s
//! buckets), the seconds per state × dominant resource × workload, the ON-seconds per resource, the seconds per
//! tag, the mean confidence and the classifier versions, from the per-second records (the `label.*` series,
//! analytics.md §11.1). They are kept forever, so the labels outlive the 30 days of raw data.
//!
//! The daily job builds them for every completed day with label data ([`roll_up_days`], mark
//! `label_rollup`; one transaction per day; failpoint `label_rollup.before_commit`; a re-run replaces a day's
//! rows with the same blobs), before raw retention, which waits for the mark ([`labelled_until`]). The current
//! day (and yesterday before the job ran) is computed from raw data and the open block by the same function
//! ([`load`]).
//!
//! The store reads the records without the classifier's types: a resource is its `label.role.<kind>` suffix and
//! its entity key, a state, workload or reason a code, the tags a bitset. Values that are not valid codes are
//! ignored (a second without a valid state is not counted).
//!
//! Blob (version 2; no envelope, like the inventory snapshot): level (varint), the resources of the day
//! (count, then kind suffix and entity key as length-prefixed UTF-8), the non-empty buckets (count, then per
//! bucket: the bucket index as a delta from the previous index + 1, seconds, confidence count and sum in
//! 0.001 units, versions, state × dominant × workload combinations, ON-seconds per resource, seconds per
//! tag, and since version 2 the seconds per overlap of [`OVERLAPS`]: count, then per overlap its code, strictly
//! increasing, and its seconds). Version 1 blobs (written before the overlaps, D-17) decode with
//! [`LabelRollup::overlaps_counted`] false: their overlaps are not measured, not zero. Every count is capped before
//! allocation, indexes must increase, unknown overlap codes are refused, and trailing bytes are rejected.
//!
//! The overlaps (D-17) are the seconds in which a tag held while a resource of given kinds had a role in the same
//! second, which the seconds per tag and the ON-seconds per resource cannot give: VR.airlink's `air_link` with a
//! network interface ON, GAME.ecores' `ecore_misplaced` with the main thread or every core dominant. Their tag bits
//! and kind suffixes are the classifier's codes, which never change their meaning (storage-format.md §10 rule 2);
//! the tests check them against `perfy_analyze`.

use crate::bytes::{DecodeError, Reader, Writer};
use crate::catalogue::{self, CatalogueError};
use crate::failpoint;
use crate::jobs::{JobError, mark, set_mark};
use crate::open_block::OpenBlock;
use crate::quarantine::CorruptRow;
use crate::reader::read_series;
use crate::rollup::{DAY_US, Level, day_start};
use perfy_model::frame::GroupId;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};

/// Every day before this mark has its label rollups.
pub const LABEL_ROLLUP_KEY: &str = "label_rollup";
/// Version byte of the blob since the overlaps (D-17).
const VERSION: u8 = 2;
/// Version byte of the blobs written before the overlaps; they decode without them.
const VERSION_1: u8 = 1;
/// Resources of one day at most.
pub const MAX_RESOURCES: usize = 1024;
/// Combinations of one bucket at most.
const MAX_COMBOS: usize = 4096;
/// Classifier versions of one bucket at most.
const MAX_VERSIONS: usize = 16;
/// Texts (kind suffix, entity key) at most.
const MAX_TEXT: usize = 512;
/// Confidence sums are kept in units of 0.001 (the resolution of `label.confidence`).
const CONFIDENCE_PER_ONE: f64 = 1000.0;

/// An overlap a bucket counts (D-17): the seconds in which tag bit `tag` held while a resource whose kind suffix is
/// one of `kinds` was dominant (`dominant`) or ON (role 1 to 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overlap {
    /// The code stored in the blob (append-only).
    pub code: u8,
    /// The tag bit of `label.tags` (the classifier's `Tag` code).
    pub tag: u8,
    /// `label.role.<kind>` suffixes.
    pub kinds: &'static [&'static str],
    /// `true`: the resource is the dominant one (role 3); `false`: it is ON (role 1, 2 or 3).
    pub dominant: bool,
}

/// VR.airlink (D-17): `air_link` (tag 30, the PC sending the VR stream over its own Wi-Fi) while a network
/// interface was ON (busy near its capacity).
pub const AIR_LINK_NET_ON: Overlap = Overlap {
    code: 0,
    tag: 30,
    kinds: &["net"],
    dominant: false,
};
/// GAME.ecores (D-17): `ecore_misplaced` (tag 38, the game's busy threads on the E-cores) while the main thread or
/// every core was the dominant resource (the processor limited the frames).
pub const ECORE_CPU_DOMINANT: Overlap = Overlap {
    code: 1,
    tag: 38,
    kinds: &["cpu_1t", "cpu_all"],
    dominant: true,
};
/// The overlaps of version 2, by code.
pub const OVERLAPS: [Overlap; 2] = [AIR_LINK_NET_ON, ECORE_CPU_DOMINANT];

/// One second of the per-second record, as the store reads it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LabelSecond {
    pub state: Option<u8>,
    pub workload: Option<u8>,
    /// Confidence in units of 0.001.
    pub confidence: Option<u64>,
    pub tags: u64,
    pub version: Option<u32>,
    /// Role code per resource index (0 OFF, 1 ON, 2 ON but excluded, 3 dominant).
    pub roles: Vec<(usize, u8)>,
}

/// A state × dominant resource × workload combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Combo {
    pub state: u8,
    /// Index into [`LabelRollup::resources`].
    pub dominant: Option<usize>,
    pub workload: Option<u8>,
}

/// One bucket of a label rollup.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LabelBucket {
    /// Index of the bucket in the day.
    pub index: usize,
    /// Seconds with a valid state.
    pub seconds: u32,
    pub confidence_n: u32,
    /// Sum of the confidences, 0.001 units.
    pub confidence_sum: u64,
    pub versions: Vec<u32>,
    pub combos: Vec<(Combo, u32)>,
    /// ON-seconds per resource index.
    pub on: Vec<(usize, u32)>,
    /// Seconds per tag bit.
    pub tags: Vec<(u8, u32)>,
    /// Seconds per overlap code ([`OVERLAPS`]), the overlaps with seconds only; empty in a version 1 blob, whose
    /// rollup says so ([`LabelRollup::overlaps_counted`]).
    pub overlaps: Vec<(u8, u32)>,
}

impl LabelBucket {
    /// Mean confidence of the bucket's seconds.
    pub fn mean_confidence(&self) -> Option<f64> {
        (self.confidence_n > 0)
            .then(|| self.confidence_sum as f64 / CONFIDENCE_PER_ONE / f64::from(self.confidence_n))
    }
}

/// The label rollup of one day and level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelRollup {
    pub level: Level,
    pub day: Timestamp,
    /// Resources as (kind suffix, entity key), sorted.
    pub resources: Vec<(String, String)>,
    /// Non-empty buckets, by index.
    pub buckets: Vec<LabelBucket>,
    /// Whether the buckets count the overlaps (D-17): false for a rollup stored before them (blob version 1), whose
    /// overlaps were not measured.
    pub overlaps_counted: bool,
}

impl LabelRollup {
    /// The start of a bucket.
    pub fn bucket_start(&self, b: &LabelBucket) -> Timestamp {
        Timestamp::from_micros(self.day.micros() + b.index as i64 * self.level.bucket_us())
    }
}

/// A valid code of a value (0-255, whole).
fn code(v: Option<f64>) -> Option<u8> {
    v.filter(|x| x.is_finite() && x.fract() == 0.0 && (0.0..=255.0).contains(x))
        .map(|x| x as u8)
}

/// Per-second records of a range, the resources they name, and the corrupt sealed rows met.
pub struct Seconds {
    pub seconds: Vec<(Timestamp, LabelSecond)>,
    pub resources: Vec<(String, String)>,
    pub corrupt: Vec<CorruptRow>,
}

/// The per-second records of `[from, to)` from the label series, and the resources they name.
pub fn read_seconds(
    conn: &Connection,
    block: Option<&OpenBlock>,
    from: Timestamp,
    to: Timestamp,
) -> Result<Seconds, JobError> {
    let entries = catalogue::load(conn).map_err(catalogue_error)?;
    let label: Vec<_> = entries
        .iter()
        .filter(|e| e.metric.starts_with("label."))
        .collect();
    let resources: Vec<(String, String)> = label
        .iter()
        .filter_map(|e| {
            Some((
                e.metric.strip_prefix("label.role.")?.to_owned(),
                e.entity.clone(),
            ))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut seconds: BTreeMap<i64, LabelSecond> = BTreeMap::new();
    let mut corrupt = Vec::new();
    for e in label {
        // R2-F03: `read_series` checks the job's interrupt at its head.
        let read = read_series(conn, block, e.id, from, to)?;
        corrupt.extend(read.corrupt);
        let role_of = e
            .metric
            .strip_prefix("label.role.")
            .and_then(|s| resources.iter().position(|r| r.0 == s && r.1 == e.entity));
        for p in read.points {
            let Some(v) = p.value else { continue };
            let s = seconds.entry(p.ts.micros()).or_default();
            match e.metric.as_str() {
                "label.state" => s.state = code(Some(v)),
                "label.workload" => s.workload = code(Some(v)),
                "label.confidence" => {
                    s.confidence = (v.is_finite() && v >= 0.0)
                        .then(|| (v * CONFIDENCE_PER_ONE).round() as u64);
                }
                "label.tags" => {
                    s.tags = if v.is_finite() && v >= 0.0 && v < 2f64.powi(63) {
                        v as u64
                    } else {
                        0
                    };
                }
                "label.version" => {
                    s.version =
                        (v.is_finite() && v >= 0.0 && v <= f64::from(u32::MAX)).then_some(v as u32);
                }
                _ => {
                    if let (Some(i), Some(role)) = (role_of, code(Some(v))) {
                        s.roles.push((i, role));
                    }
                }
            }
        }
    }
    Ok(Seconds {
        seconds: seconds
            .into_iter()
            .map(|(t, s)| (Timestamp::from_micros(t), s))
            .collect(),
        resources,
        corrupt,
    })
}

fn catalogue_error(e: CatalogueError) -> JobError {
    JobError::Catalogue(e)
}

/// A bucket being built: the bucket, its combinations, ON-seconds, tag seconds, versions and overlap seconds.
type Acc = (
    LabelBucket,
    BTreeMap<Combo, u32>,
    BTreeMap<usize, u32>,
    BTreeMap<u8, u32>,
    BTreeSet<u32>,
    BTreeMap<u8, u32>,
);

/// Whether second `s` holds overlap `o`; `of_kind[i]` tells whether resource `i` is of one of its kinds.
fn holds(o: &Overlap, of_kind: &[bool], s: &LabelSecond) -> bool {
    o.tag < 64
        && s.tags & (1u64 << o.tag) != 0
        && s.roles.iter().any(|(i, role)| {
            of_kind.get(*i).copied().unwrap_or(false)
                && if o.dominant {
                    *role == 3
                } else {
                    matches!(role, 1..=3)
                }
        })
}

/// The rollup of one day and level from its per-second records.
pub fn compute(
    level: Level,
    day: Timestamp,
    seconds: &[(Timestamp, LabelSecond)],
    resources: &[(String, String)],
) -> LabelRollup {
    let mut buckets: BTreeMap<usize, Acc> = BTreeMap::new();
    let end = day.micros() + DAY_US;
    // Per overlap, whether each resource is of one of its kinds.
    let of_kind: Vec<Vec<bool>> = OVERLAPS
        .iter()
        .map(|o| {
            resources
                .iter()
                .map(|(kind, _)| o.kinds.contains(&kind.as_str()))
                .collect()
        })
        .collect();
    for (t, s) in seconds {
        if t.micros() < day.micros() || t.micros() >= end {
            continue;
        }
        let Some(state) = s.state else { continue };
        let index = ((t.micros() - day.micros()) / level.bucket_us()) as usize;
        let (b, combos, on, tags, versions, overlaps) = buckets.entry(index).or_default();
        b.index = index;
        b.seconds += 1;
        if let Some(c) = s.confidence {
            b.confidence_n += 1;
            b.confidence_sum += c;
        }
        if let Some(v) = s.version {
            versions.insert(v);
        }
        let dominant = s.roles.iter().find(|(_, r)| *r == 3).map(|(i, _)| *i);
        *combos
            .entry(Combo {
                state,
                dominant,
                workload: s.workload,
            })
            .or_default() += 1;
        for (i, role) in &s.roles {
            if matches!(role, 1..=3) {
                *on.entry(*i).or_default() += 1;
            }
        }
        for bit in 0..64u8 {
            if s.tags & (1 << bit) != 0 {
                *tags.entry(bit).or_default() += 1;
            }
        }
        for (o, k) in OVERLAPS.iter().zip(&of_kind) {
            if holds(o, k, s) {
                *overlaps.entry(o.code).or_default() += 1;
            }
        }
    }
    LabelRollup {
        level,
        day,
        resources: resources.to_vec(),
        buckets: buckets
            .into_values()
            .map(|(mut b, combos, on, tags, versions, overlaps)| {
                b.combos = combos.into_iter().collect();
                b.on = on.into_iter().collect();
                b.tags = tags.into_iter().collect();
                b.versions = versions.into_iter().collect();
                b.overlaps = overlaps.into_iter().collect();
                b
            })
            .collect(),
        overlaps_counted: true,
    }
}

fn put_text(w: &mut Writer, t: &str) {
    w.varint(t.len() as u64);
    w.bytes(t.as_bytes());
}

fn get_text(r: &mut Reader<'_>) -> Result<String, DecodeError> {
    let n = r.count("label rollup text", MAX_TEXT as u64)?;
    String::from_utf8(r.bytes(n)?.to_vec()).map_err(|_| DecodeError::Invalid("label rollup text"))
}

/// Encodes a rollup at version 2 (texts longer than the limit are cut to an empty text, which decodes; overlaps with a
/// code [`OVERLAPS`] does not hold, or out of order, are left out, so the blob always decodes).
pub fn encode(r: &LabelRollup) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(VERSION);
    w.varint(r.level.seconds() as u64);
    w.varint(r.resources.len() as u64);
    for (kind, entity) in &r.resources {
        put_text(&mut w, if kind.len() <= MAX_TEXT { kind } else { "" });
        put_text(&mut w, if entity.len() <= MAX_TEXT { entity } else { "" });
    }
    w.varint(r.buckets.len() as u64);
    let mut next = 0usize;
    for b in &r.buckets {
        w.varint((b.index - next) as u64);
        next = b.index + 1;
        w.varint(u64::from(b.seconds));
        w.varint(u64::from(b.confidence_n));
        w.varint(b.confidence_sum);
        w.varint(b.versions.len() as u64);
        for v in &b.versions {
            w.varint(u64::from(*v));
        }
        w.varint(b.combos.len() as u64);
        for (c, n) in &b.combos {
            w.u8(c.state);
            w.varint(c.dominant.map_or(0, |d| d as u64 + 1));
            w.u8(c.workload.unwrap_or(0));
            w.varint(u64::from(*n));
        }
        w.varint(b.on.len() as u64);
        for (i, n) in &b.on {
            w.varint(*i as u64);
            w.varint(u64::from(*n));
        }
        w.varint(b.tags.len() as u64);
        for (bit, n) in &b.tags {
            w.u8(*bit);
            w.varint(u64::from(*n));
        }
        let mut last: Option<u8> = None;
        let overlaps: Vec<(u8, u32)> = b
            .overlaps
            .iter()
            .filter(|(code, _)| {
                let ok = usize::from(*code) < OVERLAPS.len() && last.is_none_or(|l| *code > l);
                if ok {
                    last = Some(*code);
                }
                ok
            })
            .copied()
            .collect();
        w.varint(overlaps.len() as u64);
        for (code, n) in overlaps {
            w.u8(code);
            w.varint(u64::from(n));
        }
    }
    w.into_vec()
}

fn small(r: &mut Reader<'_>, what: &'static str) -> Result<u32, DecodeError> {
    u32::try_from(r.varint()?).map_err(|_| DecodeError::Invalid(what))
}

/// Decodes a stored rollup of `day` (version 1 or 2).
pub fn decode(day: Timestamp, data: &[u8]) -> Result<LabelRollup, DecodeError> {
    let mut r = Reader::new(data);
    let version = r.u8()?;
    if !(VERSION_1..=VERSION).contains(&version) {
        return Err(DecodeError::Invalid("label rollup version"));
    }
    let level = i64::try_from(r.varint()?)
        .ok()
        .and_then(Level::from_seconds)
        .ok_or(DecodeError::Invalid("label rollup level"))?;
    let n = r.count("label rollup resources", MAX_RESOURCES as u64)?;
    let mut resources = Vec::with_capacity(n);
    for _ in 0..n {
        resources.push((get_text(&mut r)?, get_text(&mut r)?));
    }
    let n = r.count("label rollup buckets", level.rows() as u64)?;
    let mut buckets = Vec::with_capacity(n);
    let mut next = 0usize;
    for _ in 0..n {
        let index = next
            .checked_add(r.count("bucket index", level.rows() as u64)?)
            .filter(|i| *i < level.rows())
            .ok_or(DecodeError::Invalid("bucket index"))?;
        next = index + 1;
        let mut b = LabelBucket {
            index,
            seconds: small(&mut r, "seconds")?,
            confidence_n: small(&mut r, "confidence count")?,
            confidence_sum: r.varint()?,
            ..LabelBucket::default()
        };
        let k = r.count("versions", MAX_VERSIONS as u64)?;
        for _ in 0..k {
            b.versions.push(small(&mut r, "version")?);
        }
        let k = r.count("combinations", MAX_COMBOS as u64)?;
        for _ in 0..k {
            let state = r.u8()?;
            let d = r.varint()?;
            let dominant = match d {
                0 => None,
                d => Some(
                    usize::try_from(d - 1)
                        .ok()
                        .filter(|i| *i < resources.len())
                        .ok_or(DecodeError::Invalid("dominant resource"))?,
                ),
            };
            let workload = Some(r.u8()?).filter(|w| *w != 0);
            b.combos.push((
                Combo {
                    state,
                    dominant,
                    workload,
                },
                small(&mut r, "combination seconds")?,
            ));
        }
        let k = r.count("on resources", MAX_RESOURCES as u64)?;
        for _ in 0..k {
            let i = r.count("resource index", resources.len().saturating_sub(1) as u64)?;
            if i >= resources.len() {
                return Err(DecodeError::Invalid("resource index"));
            }
            b.on.push((i, small(&mut r, "on seconds")?));
        }
        let k = r.count("tags", 64)?;
        for _ in 0..k {
            let bit = r.u8()?;
            if bit >= 64 {
                return Err(DecodeError::Invalid("tag bit"));
            }
            b.tags.push((bit, small(&mut r, "tag seconds")?));
        }
        if version >= VERSION {
            let k = r.count("overlaps", OVERLAPS.len() as u64)?;
            for _ in 0..k {
                let code = r.u8()?;
                if usize::from(code) >= OVERLAPS.len()
                    || b.overlaps.last().is_some_and(|(l, _)| code <= *l)
                {
                    return Err(DecodeError::Invalid("overlap code"));
                }
                b.overlaps.push((code, small(&mut r, "overlap seconds")?));
            }
        }
        buckets.push(b);
    }
    r.finish()?;
    Ok(LabelRollup {
        level,
        day,
        resources,
        buckets,
        overlaps_counted: version >= VERSION,
    })
}

/// The groups holding label series.
fn label_groups(conn: &Connection) -> rusqlite::Result<Vec<GroupId>> {
    let mut st = conn.prepare(
        "SELECT DISTINCT s.sample_group FROM series s JOIN metric m ON m.id = s.metric \
         WHERE m.name LIKE 'label.%' ORDER BY 1",
    )?;
    st.query_map([], |r| r.get::<_, u16>(0).map(GroupId))?
        .collect()
}

/// The UTC day of the first sealed tick of a label group at or after `from`.
fn next_label_day(
    conn: &Connection,
    from: Option<Timestamp>,
) -> rusqlite::Result<Option<Timestamp>> {
    let mut first: Option<i64> = None;
    for g in label_groups(conn)? {
        let t: Option<i64> = conn.query_row(
            "SELECT min(block_start) FROM raw_ticks WHERE sample_group = ?1 AND block_start >= ?2",
            (g.0, from.map_or(i64::MIN, Timestamp::micros)),
            |r| r.get(0),
        )?;
        first = match (first, t) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    Ok(first.map(|t| day_start(Timestamp::from_micros(t))))
}

/// What the label part of one daily run did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LabelJobReport {
    /// Days whose label rollups were written.
    pub days: Vec<Timestamp>,
}

/// Writes (or writes again) both levels of the label rollups of `day` from its sealed per-second records, in the
/// caller's transaction (the daily job). Returns the corrupt sealed rows met.
pub fn write_day(conn: &Connection, day: Timestamp) -> Result<Vec<CorruptRow>, JobError> {
    let end = Timestamp::from_micros(day.micros() + DAY_US);
    let read = read_seconds(conn, None, day, end)?;
    store_day(conn, day, &read)?;
    Ok(read.corrupt)
}

/// [`write_day`] only when every sealed label row of the day decodes and none of the day's sealed rows is in
/// quarantine (the relabel, N3R-F03, N3R-F18): otherwise the stored rollups stay as they are (rollups are kept
/// forever; partial ones would lose the seconds of the rows that do not decode or were moved away) and the result is
/// false.
pub fn write_day_if_whole(conn: &Connection, day: Timestamp) -> Result<bool, JobError> {
    let end = Timestamp::from_micros(day.micros().saturating_add(DAY_US));
    if crate::quarantine::holds_sealed_rows(conn, day, end)? {
        return Ok(false);
    }
    let read = read_seconds(conn, None, day, end)?;
    if !read.corrupt.is_empty() {
        return Ok(false);
    }
    store_day(conn, day, &read)?;
    Ok(true)
}

/// Both levels of a day's label rollups from its per-second records.
fn store_day(conn: &Connection, day: Timestamp, read: &Seconds) -> Result<(), JobError> {
    for level in Level::ALL {
        let r = compute(level, day, &read.seconds, &read.resources);
        conn.execute(
            "INSERT INTO label_rollup (level, day, data) VALUES (?1, ?2, ?3) \
             ON CONFLICT (level, day) DO UPDATE SET data = excluded.data",
            (level.seconds(), day.micros(), encode(&r)),
        )?;
    }
    Ok(())
}

/// Writes the label rollups of every completed day with label data not yet rolled up (the caller sealed every
/// block before `today`). Corrupt sealed rows met are added to `corrupt`.
pub fn roll_up_days(
    conn: &Connection,
    today: Timestamp,
    report: &mut LabelJobReport,
    corrupt: &mut Vec<CorruptRow>,
) -> Result<(), JobError> {
    roll_up_days_within(conn, today, report, corrupt, &crate::jobs::Deadline::none()).map(|_| ())
}

/// [`roll_up_days`] until `deadline`, asked before each day: false when it passed before every day was done (the
/// `label_rollup` mark says where the next call goes on).
pub(crate) fn roll_up_days_within(
    conn: &Connection,
    today: Timestamp,
    report: &mut LabelJobReport,
    corrupt: &mut Vec<CorruptRow>,
    deadline: &crate::jobs::Deadline,
) -> Result<bool, JobError> {
    loop {
        let day = match mark(conn, LABEL_ROLLUP_KEY)? {
            Some(day) => day,
            None => match next_label_day(conn, None)? {
                Some(first) => first,
                None => return Ok(true),
            },
        };
        if day >= today {
            return Ok(true);
        }
        if deadline.stop() {
            return Ok(false);
        }
        let end = Timestamp::from_micros(day.micros() + DAY_US);
        let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        corrupt.append(&mut write_day(&tx, day)?);
        let target = next_label_day(&tx, Some(end))?.map_or(today, |d| d.min(today));
        set_mark(&tx, LABEL_ROLLUP_KEY, target.max(end))?;
        failpoint::hit(failpoint::LABEL_ROLLUP_MID);
        tx.commit()?;
        report.days.push(day);
        deadline.worked();
    }
}

/// The end of the last day whose raw data may be deleted for the label rollups: every day before the mark is
/// rolled up (no mark and no label data before `today`: nothing restricts).
pub fn labelled_until(conn: &Connection, today: Timestamp) -> rusqlite::Result<i64> {
    if let Some(m) = mark(conn, LABEL_ROLLUP_KEY)? {
        return Ok(m.micros());
    }
    let pending = next_label_day(conn, None)?.is_some_and(|d| d < today);
    Ok(if pending { i64::MIN } else { i64::MAX })
}

/// What [`load`] read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LabelRead {
    /// One rollup per UTC day of the range that has label data, by day.
    pub days: Vec<LabelRollup>,
    /// Stored rollups that failed to decode (their days are computed from raw data when it still exists),
    /// and sealed rows that failed to decode.
    pub corrupt_days: Vec<Timestamp>,
    pub corrupt: Vec<CorruptRow>,
}

/// The label rollups of the UTC days overlapping `[from, to)`: stored for days before the `label_rollup` mark,
/// computed from raw data and the open block for the later ones.
pub fn load(
    conn: &Connection,
    block: Option<&OpenBlock>,
    level: Level,
    from: Timestamp,
    to: Timestamp,
) -> Result<LabelRead, JobError> {
    let mut out = LabelRead::default();
    if to <= from {
        return Ok(out);
    }
    let done = mark(conn, LABEL_ROLLUP_KEY)?.map_or(i64::MIN, Timestamp::micros);
    let mut day = day_start(from);
    while day < to {
        // R2-F03: a 31-day read stops at the next day once its caller gave up.
        crate::interrupt::check()?;
        let end = Timestamp::from_micros(day.micros() + DAY_US);
        let stored: Option<Vec<u8>> = if day.micros() < done {
            conn.query_row(
                "SELECT data FROM label_rollup WHERE level = ?1 AND day = ?2",
                (level.seconds(), day.micros()),
                |r| r.get(0),
            )
            .optional()?
        } else {
            None
        };
        match stored.map(|b| decode(day, &b)) {
            Some(Ok(r)) => {
                if !r.buckets.is_empty() {
                    out.days.push(r);
                }
            }
            other => {
                if matches!(other, Some(Err(_))) {
                    out.corrupt_days.push(day);
                }
                let Seconds {
                    seconds,
                    resources,
                    corrupt: mut bad,
                } = read_seconds(conn, block, day, end)?;
                out.corrupt.append(&mut bad);
                let r = compute(level, day, &seconds, &resources);
                if !r.buckets.is_empty() {
                    out.days.push(r);
                }
            }
        }
        day = end;
    }
    Ok(out)
}

#[cfg(test)]
#[path = "label_rollup_tests.rs"]
mod tests;
