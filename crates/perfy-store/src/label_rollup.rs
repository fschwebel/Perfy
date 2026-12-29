//! Label rollups (storage.md §10, analytics.md §11.2, M6b): per UTC day and level (L1 = 60 s, L2 = 3600 s
//! buckets), the seconds per state × dominant resource × workload, the ON-seconds per resource, the seconds per
//! tag, the mean confidence and the classifier versions, from the per-second records (the `label.*` series,
//! analytics.md §11.1). They are kept forever, so the labels outlive the 30 days of raw data.
//!
//! The daily job builds them for every completed day with label data ([`roll_up_days`], mark
//! `label_rollup`; one transaction per day; failpoint `label_rollup.before_commit`; a re-run replaces a day's
//! rows with the same blobs), before raw retention, which waits for the mark ([`labelled_until`]). The current
//! day (and yesterday before the job ran) is computed from raw data and the open block by the same function
//! ([`load`]); the readers keep the part of such a day that comes from sealed rows
//! ([`crate::sealed_label_days`]).
//!
//! The store reads the records without the classifier's types: a resource is its `label.role.<kind>` suffix and
//! its entity key, a state, workload or reason a code, the tags a bitset. Values that are not valid codes are
//! ignored (a second without a valid state is not counted).
//!
//! What a rollup reads (item 507, F7 of the performance hunt of 2026-12-20): only the series it counts
//! ([`Inputs`]: state, workload, confidence, tags, version and the roles, 14 of the classifier's 26 series on a PC
//! with one GPU, one disk and one network interface; not the scores, the reason, the headroom or the reference
//! clock). Each sealed block's ticks are decoded once for all of them and the samples go into dense columns, one
//! slot per tick ([`Records`]), then into one accumulator per bucket of the day ([`Buckets`]); a map per second and
//! a map per bucket did this before. The rollups are those of the earlier implementation, which
//! `label_rollup_reference.rs` keeps for the differential tests: when several series give one field at a tick, the
//! last in catalogue order decides it (an invalid value clears it), and each role series adds its role in that
//! order (the first dominant one is the second's dominant resource). A tick read twice (sealed rows over the open
//! block, or sealed blocks over one another, in a store the writer did not write) is one second as well: each field
//! takes the last value read (a series' sealed blocks by start, then its part of the open block), and a role series
//! adds each valid role it gives at that second. Counts and sums saturate (BC-66: four stored
//! confidences at the largest value the writer stores, 2^62 LSB, in one bucket overflowed the sum).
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

use crate::bytes::{DecodeError, Reader, Writer, varint_len};
use crate::capped::{CappedBlob, Held};
use crate::chunk::chunk_data;
use crate::failpoint;
use crate::jobs::{JobError, mark, set_mark};
use crate::open_block::{OpenBlock, OpenColumns};
use crate::quarantine::CorruptRow;
use crate::reader::{ReadError, decode_chunk_row, decode_ticks_row};
use crate::rollup::{DAY_US, Level, day_start};
use crate::sealed_label_days::SealedLabelDays;
use crate::ticks::ticks_data;
use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::collections::BTreeSet;
use std::sync::Arc;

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
/// Tags of one bucket at most (the bits of `label.tags`).
const MAX_TAGS: usize = 64;

/// An upper bound of the bytes of a stored label rollup of `level` (item 518, BC-3327), from the decoder's caps: each
/// count at its cap ([`MAX_RESOURCES`], one bucket per row of the level, [`MAX_VERSIONS`], [`MAX_COMBOS`],
/// [`MAX_TAGS`], the [`OVERLAPS`]) and each varint at its widest (a `u32` count of seconds 5 bytes, the confidence
/// sum 10, a bucket's index gap as wide as the level's rows allow). It is the longest blob [`decode`] accepts at L2,
/// and 1 440 bytes more than it at L1, whose 1 440 buckets, all present, take one byte of gap each. [`encode`] writes
/// no other layout and leaves its counts to the rollup, so the bound also holds every blob it writes that can be read
/// back; version 1 blobs, without the overlaps, are shorter. 65 185 958 bytes for L1, 2 121 542 for L2. The read of a
/// stored rollup refuses a longer blob unread.
pub const fn max_blob(level: Level) -> usize {
    let rows = level.rows();
    let small = varint_len(u32::MAX as u64);
    let text = varint_len(MAX_TEXT as u64) + MAX_TEXT;
    let resources = varint_len(MAX_RESOURCES as u64) + MAX_RESOURCES * 2 * text;
    let combo = 1 + varint_len(MAX_RESOURCES as u64) + 1 + small;
    let bucket = varint_len(rows as u64)
        + 2 * small
        + varint_len(u64::MAX)
        + varint_len(MAX_VERSIONS as u64)
        + MAX_VERSIONS * small
        + varint_len(MAX_COMBOS as u64)
        + MAX_COMBOS * combo
        + varint_len(MAX_RESOURCES as u64)
        + MAX_RESOURCES * (varint_len(MAX_RESOURCES as u64 - 1) + small)
        + varint_len(MAX_TAGS as u64)
        + MAX_TAGS * (1 + small)
        + varint_len(OVERLAPS.len() as u64)
        + OVERLAPS.len() * (1 + small);
    1 + varint_len(level.seconds() as u64) + resources + varint_len(rows as u64) + rows * bucket
}

// The read binds the cap of the level it asks for.
const _: () = assert!(max_blob(Level::L1) == 65_185_958 && max_blob(Level::L2) == 2_121_542);

/// Why a stored rollup of `level` longer than [`max_blob`] is refused.
fn too_long(level: Level) -> DecodeError {
    DecodeError::TooLarge {
        what: "label rollup size in bytes",
        max: max_blob(level) as u64,
    }
}

/// Why a stored rollup value that is no blob is refused (NULL included: the column is NOT NULL).
const NO_BLOB: &str = "label rollup that is no blob";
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

    /// The bytes its lists hold on the heap (for the bound of the kept days).
    pub(crate) fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.versions.capacity() * size_of::<u32>()
            + self.combos.capacity() * size_of::<(Combo, u32)>()
            + self.on.capacity() * size_of::<(usize, u32)>()
            + self.tags.capacity() * size_of::<(u8, u32)>()
            + self.overlaps.capacity() * size_of::<(u8, u32)>()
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

/// What a label series gives the per-second record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    State,
    Workload,
    Confidence,
    Tags,
    Version,
    /// The role of resource `resource` of [`Inputs::resources`], in role column `column` of [`Records::roles`].
    Role {
        resource: usize,
        column: usize,
    },
}

/// A series a label rollup reads.
#[derive(Debug, Clone, PartialEq)]
struct Input {
    id: SeriesId,
    group: GroupId,
    resolution: Resolution,
    field: Field,
    /// The index of the series among the inputs of its group ([`BlockRows::chunks`]).
    in_group: usize,
}

/// The series a label rollup reads, in catalogue (id) order: `label.state`, `label.workload`, `label.confidence`,
/// `label.tags`, `label.version` and every `label.role.*`, in any group; and the resources the roles name, the kind
/// suffix and entity key of every `label.role.*` series, sorted. The other `label.*` series (the scores, the reason,
/// the headroom and the reference clock) count for nothing in a rollup and are not read.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Inputs {
    series: Vec<Input>,
    resources: Vec<(String, String)>,
    /// The groups of the series, in the order they first appear.
    groups: Vec<GroupId>,
    /// The number of role series.
    role_columns: usize,
}

impl Inputs {
    /// The series of `group`, in catalogue order (the order of [`BlockRows::chunks`]).
    fn of_group(&self, group: GroupId) -> Vec<SeriesId> {
        self.series
            .iter()
            .filter(|i| i.group == group)
            .map(|i| i.id)
            .collect()
    }

    /// Whether `series` is an input whose unknown samples leave their seconds out ([`Field::places_seconds`]).
    fn places_seconds(&self, series: SeriesId) -> bool {
        self.series
            .iter()
            .any(|i| i.id == series && i.field.places_seconds())
    }

    /// Inputs that name `resources` and read no series (tests of the kept days).
    #[cfg(test)]
    pub(crate) fn naming(resources: &[(&str, &str)]) -> Inputs {
        Inputs {
            resources: resources
                .iter()
                .map(|(k, e)| ((*k).to_owned(), (*e).to_owned()))
                .collect(),
            ..Inputs::default()
        }
    }

    /// The bytes held on the heap (for the bound of the kept days).
    pub(crate) fn heap_bytes(&self) -> usize {
        self.series.capacity() * std::mem::size_of::<Input>()
            + self.groups.capacity() * std::mem::size_of::<GroupId>()
            + self.resources.capacity() * std::mem::size_of::<(String, String)>()
            + self
                .resources
                .iter()
                .map(|(k, e)| k.capacity() + e.capacity())
                .sum::<usize>()
    }
}

/// A label series: its id, metric name, entity key, sample group and scale.
type LabelSeriesRow = (u32, String, String, i64, f64);

/// The label series of the catalogue, by id: those whose metric name starts with `label.`.
///
/// Item 635 (BC-3931): a metric's name and a series' metric are stored twice, in their record and in the entry of a
/// unique index, and a damaged copy leaves the series out, or gives it a name that is no input's: a day written then
/// lacks the label, for good. The series are therefore read by the indexes and by the records. Where the two differ, the
/// one whose name is an input's is taken ([`is_input`]), the index's when both are, as before, unless the index gives the
/// series twice: an entry whose row id is damaged names it beside its own. A name that is not UTF-8 in both fails the
/// read, and with it the day, whose mark stays.
fn label_series_rows(conn: &Connection) -> Result<Vec<LabelSeriesRow>, JobError> {
    // The metric names that start with `label.`, from their index ('/' follows '.').
    const BY_INDEX: &str = "SELECT s.id, m.name, e.stable_key, s.sample_group, s.scale FROM series s \
         JOIN metric m ON m.id = s.metric JOIN entity e ON e.id = s.entity \
         WHERE m.name >= 'label.' AND m.name < 'label/' ORDER BY s.id";
    const BY_RECORD: &str = "SELECT s.id, m.name, e.stable_key, s.sample_group, s.scale \
         FROM series s NOT INDEXED CROSS JOIN metric m NOT INDEXED ON m.id = s.metric \
         JOIN entity e NOT INDEXED ON e.id = s.entity \
         WHERE m.name >= 'label.' AND m.name < 'label/' ORDER BY s.id";
    type Found = std::collections::BTreeMap<u32, (Vec<u8>, rusqlite::Result<(String, i64, f64)>)>;
    let read = |sql: &str| -> rusqlite::Result<(Found, BTreeSet<u32>)> {
        let mut st = conn.prepare(sql)?;
        let mut rows = st.query([])?;
        let (mut out, mut twice) = (Found::new(), BTreeSet::new());
        while let Some(r) = rows.next()? {
            let name = match r.get_ref(1)? {
                rusqlite::types::ValueRef::Text(name) => name.to_vec(),
                _ => Vec::new(),
            };
            let rest = (|| Ok((r.get(2)?, r.get(3)?, r.get(4)?)))();
            let id = r.get(0)?;
            if out.insert(id, (name, rest)).is_some() {
                twice.insert(id);
            }
        }
        Ok((out, twice))
    };
    let (mut rows, _) = read(BY_RECORD)?;
    // An index that does not read to its end leaves the records.
    let (by_index, twice) = read(BY_INDEX).unwrap_or_default();
    for (id, row) in by_index {
        let recorded = rows.get(&id).is_some_and(|stored| is_input(&stored.0));
        if !recorded || (is_input(&row.0) && !twice.contains(&id)) {
            rows.insert(id, row);
        }
    }
    rows.into_iter()
        .map(|(id, (name, rest))| {
            let (entity, group, scale) = rest?;
            let name = String::from_utf8(name).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    1,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok((id, name, entity, group, scale))
        })
        .collect()
}

/// Whether `name` is the name of a label that the rollups hold ([`read_inputs`]).
fn is_input(name: &[u8]) -> bool {
    matches!(
        name,
        b"label.state" | b"label.workload" | b"label.confidence" | b"label.tags" | b"label.version"
    ) || std::str::from_utf8(name).is_ok_and(|name| name.starts_with("label.role."))
}

/// The series of the label rollups ([`Inputs`]), from the catalogue of `conn`.
pub(crate) fn read_inputs(conn: &Connection) -> Result<Inputs, JobError> {
    let rows = label_series_rows(conn)?;
    let resources: Vec<(String, String)> = rows
        .iter()
        .filter_map(|(_, metric, entity, _, _)| {
            Some((
                metric.strip_prefix("label.role.")?.to_owned(),
                entity.clone(),
            ))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut out = Inputs {
        resources,
        ..Inputs::default()
    };
    for (id, metric, entity, group, scale) in &rows {
        let id = SeriesId(*id);
        let field = match metric.as_str() {
            "label.state" => Field::State,
            "label.workload" => Field::Workload,
            "label.confidence" => Field::Confidence,
            "label.tags" => Field::Tags,
            "label.version" => Field::Version,
            m => {
                let Some(kind) = m.strip_prefix("label.role.") else {
                    continue;
                };
                let Ok(resource) = out.resources.binary_search_by(|(k, e)| {
                    (k.as_str(), e.as_str()).cmp(&(kind, entity.as_str()))
                }) else {
                    continue;
                };
                let column = out.role_columns;
                out.role_columns += 1;
                Field::Role { resource, column }
            }
        };
        let resolution = Resolution::new(*scale).ok_or(ReadError::BadScale(id))?;
        let group = u16::try_from(*group)
            .map(GroupId)
            .map_err(|_| ReadError::UnknownSeries(id))?;
        if !out.groups.contains(&group) {
            out.groups.push(group);
        }
        let in_group = out.series.iter().filter(|i| i.group == group).count();
        out.series.push(Input {
            id,
            group,
            resolution,
            field,
            in_group,
        });
    }
    Ok(out)
}

/// The rows of a sealed block that a label rollup computed from, as the readers' kept days keep them
/// ([`RowsCopy`]): the ticks row, and the chunk row of each input of the block's group (`None`: no chunk, every sample
/// invalid). A blob longer than its kind's cap is not read: it is the reason it was refused (item 518, BC-3327), and
/// the row reads as one that does not decode.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BlockRows {
    start: i64,
    tick_count: i64,
    ticks: CappedBlob,
    /// Per input of the group, in the order of [`Inputs::of_group`]: the chunk row's bytes.
    chunks: Vec<Option<CappedBlob>>,
}

impl BlockRows {
    /// Whether `other` holds the same rows byte for byte: a rollup computes the same from both. A row written again
    /// under the same id and with the same length differs in its bytes (BC-2986).
    #[cfg(test)]
    pub(crate) fn same_bytes(&self, other: &BlockRows) -> bool {
        self.start == other.start
            && self.tick_count == other.tick_count
            && self.ticks == other.ticks
            && self.chunks == other.chunks
    }

    /// Rows of the block at `start` whose ticks row holds `bytes` bytes, without chunks (tests of the kept days).
    #[cfg(test)]
    pub(crate) fn of_size(start: i64, bytes: usize) -> BlockRows {
        BlockRows {
            start,
            tick_count: 0,
            ticks: Ok(vec![0; bytes]),
            chunks: Vec::new(),
        }
    }

    /// The bytes held on the heap (for the bound of the kept days).
    pub(crate) fn heap_bytes(&self) -> usize {
        self.ticks.as_ref().map_or(0, Vec::capacity)
            + self.chunks.capacity() * std::mem::size_of::<Option<CappedBlob>>()
            + self
                .chunks
                .iter()
                .flatten()
                .map(|b| b.as_ref().map_or(0, Vec::capacity))
                .sum::<usize>()
    }
}

/// The ticks rows of the group `?1` whose blocks start in `[?2, ?3)`, by start. Item 518 (BC-3327): each blob through
/// its size cap, so a longer one is refused unread.
const TICKS_ROWS: &str = concat!(
    "SELECT block_start, id, tick_count, ",
    ticks_data!("data"),
    " FROM raw_ticks \
     WHERE sample_group = ?1 AND block_start >= ?2 AND block_start < ?3 ORDER BY block_start"
);

/// The chunk rows of the series `?1` whose blocks start in `[?2, ?3)`, by start, each blob through its size cap.
const CHUNK_ROWS: &str = concat!(
    "SELECT block_start, id, ",
    chunk_data!("data"),
    " FROM raw_chunk \
     WHERE series = ?1 AND block_start >= ?2 AND block_start < ?3 ORDER BY block_start"
);

/// A blob as a capped read takes it from a row: its bytes, or why the read refused it unread.
type RowBlob<'a> = Result<&'a [u8], DecodeError>;

/// The bytes of a blob as the read takes them (0 for one refused unread).
fn blob_len(blob: &RowBlob<'_>) -> usize {
    blob.as_ref().map_or(0, |b| b.len())
}

/// Whether a kept blob holds the bytes of a row's blob, or was refused for the same reason.
fn same_blob(kept: &CappedBlob, now: &RowBlob<'_>) -> bool {
    match (kept, now) {
        (Ok(a), Ok(b)) => a.as_slice() == *b,
        (Err(a), Err(b)) => a == b,
        _ => false,
    }
}

/// The copy of the sealed rows of one group that a read computes from, which the readers' kept days keep with its
/// result to tell whether a later read's rows are the same ([`kept_day`]). BOUND (item 543, BC-3496): at most
/// [`crate::sealed_label_days::MAX_BYTES`], the bound of the kept days, which keep no entry above it, counted as they
/// count an entry's rows (the list's capacity of [`BlockRows`] and [`BlockRows::heap_bytes`]: the blobs, and the
/// chunk slots of every input of each block, so that a day of many small blocks counts what it holds; BC-3497). Each
/// addition is counted before it is allocated; the copy is dropped once the count would exceed the bound, and when a
/// row fails to decode (a read that met a corrupt row is not kept), so that the read holds that bound at most besides
/// the row it decodes.
struct RowsCopy {
    /// `None`: dropped.
    rows: Option<Vec<BlockRows>>,
    /// The chunks per block: the inputs of the group.
    inputs: usize,
    /// The bytes counted, as `sealed_label_days::Entry` counts `rows`.
    bytes: usize,
    held: Held,
}

impl RowsCopy {
    fn new(inputs: usize) -> RowsCopy {
        RowsCopy {
            rows: Some(Vec::new()),
            inputs,
            bytes: 0,
            held: Held::default(),
        }
    }

    /// Counts `bytes` more bytes, before they are allocated; drops the copy and returns false when the count would
    /// exceed the bound, or when the copy was dropped.
    fn fits(&mut self, bytes: usize) -> bool {
        if self.rows.is_none() {
            return false;
        }
        let total = self.bytes.saturating_add(bytes);
        if total > crate::sealed_label_days::MAX_BYTES {
            self.drop_rows();
            return false;
        }
        self.bytes = total;
        self.held.add(bytes);
        true
    }

    fn drop_rows(&mut self) {
        self.rows = None;
        self.held = Held::default();
    }

    /// Copies the ticks row of the next block.
    fn ticks(&mut self, start: i64, tick_count: i64, blob: &RowBlob<'_>) {
        let Some(rows) = &self.rows else {
            return;
        };
        // The list grows as `Vec` does (twice its capacity, at least 4), reserved here so that the growth is counted
        // before it is allocated.
        let (len, capacity) = (rows.len(), rows.capacity());
        let grown = if len < capacity {
            capacity
        } else {
            capacity.saturating_mul(2).max(4)
        };
        let slots = self.inputs.saturating_mul(size_of::<Option<CappedBlob>>());
        let list = grown
            .saturating_sub(capacity)
            .saturating_mul(size_of::<BlockRows>());
        if !self.fits(list.saturating_add(slots).saturating_add(blob_len(blob))) {
            return;
        }
        let inputs = self.inputs;
        if let Some(rows) = &mut self.rows {
            rows.reserve_exact(grown.saturating_sub(len));
            rows.push(BlockRows {
                start,
                tick_count,
                ticks: blob.clone().map(<[u8]>::to_vec),
                chunks: vec![None; inputs],
            });
        }
    }

    /// Copies the chunk row of the input `input` (its index among the group's) in the block `block` (its index among
    /// the blocks copied).
    fn chunk(&mut self, block: usize, input: usize, blob: &RowBlob<'_>) {
        let has_slot = self
            .rows
            .as_ref()
            .and_then(|rows| rows.get(block))
            .is_some_and(|b| b.chunks.get(input).is_some());
        if !has_slot || !self.fits(blob_len(blob)) {
            return;
        }
        if let Some(slot) = self
            .rows
            .as_mut()
            .and_then(|rows| rows.get_mut(block))
            .and_then(|b| b.chunks.get_mut(input))
        {
            *slot = Some(blob.clone().map(<[u8]>::to_vec));
        }
    }

    fn into_rows(self) -> Option<Vec<BlockRows>> {
        self.rows
    }
}

/// Drops the copy, if any: a read that met a corrupt row is not kept.
fn drop_copy(copy: Option<&mut RowsCopy>) {
    if let Some(c) = copy {
        c.drop_rows();
    }
}

/// Whether the sealed rows of `group` in `[from, to)`, with the chunk rows of `series` (the inputs of the group, in
/// the order of [`Inputs::of_group`]), are `rows` byte for byte, row ids aside: a rollup computes the same from both.
/// The rows are read and compared one at a time, and the read stops at the first difference (item 543).
fn rows_unchanged(
    conn: &Connection,
    group: GroupId,
    series: &[SeriesId],
    (from, to): (Timestamp, Timestamp),
    rows: &[BlockRows],
) -> Result<bool, JobError> {
    let mut st = conn.prepare(TICKS_ROWS)?;
    let mut read = st.query((i64::from(group.0), from.micros(), to.micros()))?;
    let mut n = 0;
    while let Some(r) = read.next()? {
        let blob = crate::ticks::stored(r.get_ref(3)?);
        let _held = Held::new(blob_len(&blob));
        // Item 635 (BC-3804): a start or a tick count that is not an integer differs from the copy, so the rollup is
        // computed again.
        let (Some(start), Some(tick_count)) = (
            crate::typed::integer_at(r, 0)?,
            crate::typed::integer_at(r, 2)?,
        ) else {
            return Ok(false);
        };
        if !rows.get(n).is_some_and(|b| {
            b.start == start && b.tick_count == tick_count && same_blob(&b.ticks, &blob)
        }) {
            return Ok(false);
        }
        n += 1;
    }
    if n != rows.len() {
        return Ok(false);
    }
    if rows.is_empty() {
        return Ok(true);
    }
    let mut st = conn.prepare(CHUNK_ROWS)?;
    for (j, id) in series.iter().enumerate() {
        // R2-F03: the read stops at the next series once its job's caller gave up.
        crate::interrupt::check()?;
        let has_chunk = |b: &BlockRows| b.chunks.get(j).is_some_and(Option::is_some);
        let mut read = st.query((i64::from(id.0), from.micros(), to.micros()))?;
        // The next block whose chunk of the series is not compared yet.
        let mut b = 0;
        while let Some(r) = read.next()? {
            let Some(start) = crate::typed::integer_at(r, 0)? else {
                return Ok(false);
            };
            while let Some(x) = rows.get(b).filter(|x| x.start < start) {
                if has_chunk(x) {
                    return Ok(false);
                }
                b += 1;
            }
            let Some(x) = rows.get(b).filter(|x| x.start == start) else {
                continue;
            };
            let blob = crate::chunk::stored(r.get_ref(2)?);
            let _held = Held::new(blob_len(&blob));
            match x.chunks.get(j) {
                Some(Some(kept)) if same_blob(kept, &blob) => b += 1,
                _ => return Ok(false),
            }
        }
        if rows.get(b..).unwrap_or_default().iter().any(has_chunk) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The ticks of a group in the open block inside a range, and the group's columns.
#[derive(Debug, Clone, Copy)]
struct OpenPart<'a> {
    /// The ticks inside the range.
    ticks: &'a [Timestamp],
    /// The index of the first of them among the group's ticks in the open block.
    first: usize,
    columns: &'a OpenColumns,
}

/// The part of the open block of `group` inside `[from, to)` (`None`: the open block holds no tick of the group).
fn open_part(
    block: Option<&OpenBlock>,
    group: GroupId,
    (from, to): (Timestamp, Timestamp),
) -> Option<OpenPart<'_>> {
    let (ticks, columns) = block?.group(group)?;
    let first = ticks.partition_point(|t| *t < from);
    let end = ticks.partition_point(|t| *t < to).max(first);
    Some(OpenPart {
        ticks: ticks.get(first..end)?,
        first,
        columns,
    })
}

/// Whether the reader reads no sealed block of `group` for a range that starts at `from`: the open block holds a
/// tick of the group at or before it (`reader::read_samples_with`).
fn in_open_block(block: Option<&OpenBlock>, group: GroupId, from: Timestamp) -> bool {
    block
        .and_then(|b| b.group(group))
        .is_some_and(|(ticks, _)| ticks.first().is_some_and(|t| *t <= from))
}

/// One group's part of a range: whether its sealed blocks that start in the range are read, and its part of the open
/// block.
struct GroupPart<'a> {
    group: GroupId,
    sealed: bool,
    open: Option<OpenPart<'a>>,
}

/// The per-second records of a range as dense columns: one slot per tick of the groups read, in time order.
#[derive(Debug, Default)]
struct Records {
    ticks: Vec<Timestamp>,
    state: Vec<Option<u8>>,
    workload: Vec<Option<u8>>,
    /// In units of 0.001.
    confidence: Vec<Option<u64>>,
    tags: Vec<u64>,
    version: Vec<Option<u32>>,
    /// Per role series ([`Field::Role`]), in catalogue order: its resource, and its role code at each slot.
    roles: Vec<(usize, Vec<Option<u8>>)>,
    /// The further roles of a role series at a slot it gives more than once, as (slot, role column, role code) in
    /// the order read, sorted by slot and column once every series is read: a tick read twice (sealed rows over the
    /// open block, or sealed blocks over one another, which the writer never writes) is one second, at which the
    /// per-second map kept every valid role.
    extra_roles: Vec<(usize, usize, u8)>,
}

/// Sets `column[slot]`.
fn set_at<T>(column: &mut [T], slot: usize, value: T) {
    if let Some(c) = column.get_mut(slot) {
        *c = value;
    }
}

impl Records {
    fn new(ticks: Vec<Timestamp>, inputs: &Inputs) -> Records {
        let n = ticks.len();
        let mut roles = vec![(0, Vec::new()); inputs.role_columns];
        for i in &inputs.series {
            if let Field::Role { resource, column } = i.field
                && let Some(c) = roles.get_mut(column)
            {
                *c = (resource, vec![None; n]);
            }
        }
        Records {
            ticks,
            state: vec![None; n],
            workload: vec![None; n],
            confidence: vec![None; n],
            tags: vec![0; n],
            version: vec![None; n],
            roles,
            extra_roles: Vec::new(),
        }
    }

    /// Records the value `v` of a series of `field` at `slot`, as the per-second map did: the series are read in
    /// catalogue order (each one's sealed blocks by start, then its part of the open block), the last value of a field
    /// at a slot decides it (a value that is no valid code or number clears it), and a role series gives its role
    /// when the value is a valid code, each time it gives one at the slot.
    fn set(&mut self, field: Field, slot: usize, v: f64) {
        match field {
            Field::State => set_at(&mut self.state, slot, code(Some(v))),
            Field::Workload => set_at(&mut self.workload, slot, code(Some(v))),
            Field::Confidence => set_at(
                &mut self.confidence,
                slot,
                (v.is_finite() && v >= 0.0).then(|| (v * CONFIDENCE_PER_ONE).round() as u64),
            ),
            Field::Tags => set_at(
                &mut self.tags,
                slot,
                if v.is_finite() && v >= 0.0 && v < 2f64.powi(63) {
                    v as u64
                } else {
                    0
                },
            ),
            Field::Version => set_at(
                &mut self.version,
                slot,
                (v.is_finite() && v >= 0.0 && v <= f64::from(u32::MAX)).then_some(v as u32),
            ),
            Field::Role { column, .. } => {
                if let Some(role) = code(Some(v))
                    && let Some(c) = self
                        .roles
                        .get_mut(column)
                        .and_then(|(_, codes)| codes.get_mut(slot))
                {
                    match c {
                        None => *c = Some(role),
                        // The series gives this second again: only its own column holds a value at the slot.
                        Some(_) => self.extra_roles.push((slot, column, role)),
                    }
                }
            }
        }
    }

    /// Leaves the seconds of `spans` (µs, `[start, end)`) out of the rollups (item 529): their slots get no state, and a
    /// slot without a state counts in no bucket ([`rollup_of`]). The slots are in time order.
    fn leave_out(&mut self, spans: &[(i64, i64)]) {
        for (from, to) in spans {
            let first = self.ticks.partition_point(|t| t.micros() < *from);
            let end = self.ticks.partition_point(|t| t.micros() < *to).max(first);
            if let Some(states) = self.state.get_mut(first..end) {
                states.fill(None);
            }
        }
    }

    /// The roles at `slot` in the order the per-second map gave them (role series in catalogue order, each one's
    /// values in the order read), for a slot with further roles: `extra` is the run of [`Records::extra_roles`] at
    /// `slot`.
    fn roles_with_extra(&self, slot: usize, extra: &[(usize, usize, u8)]) -> Vec<(usize, u8)> {
        let mut out = Vec::new();
        for (column, (resource, codes)) in self.roles.iter().enumerate() {
            if let Some(Some(role)) = codes.get(slot) {
                out.push((*resource, *role));
            }
            out.extend(
                extra
                    .iter()
                    .filter(|(_, c, _)| *c == column)
                    .map(|(_, _, role)| (*resource, *role)),
            );
        }
        out
    }
}

/// Where a sealed block's run of ticks inside a range lies.
struct BlockRun {
    /// The block's tick count (its chunks hold as many samples).
    len: usize,
    /// The run among the block's ticks.
    first: usize,
    end: usize,
    /// The index of the run's first tick among the group's ticks of the range.
    at: usize,
}

/// The sealed blocks of a group read for a range, by start: each one's start and run (`None`: its ticks row failed).
type Runs = Vec<(i64, Option<BlockRun>)>;

/// Whether `ticks` strictly increase.
fn increasing(ticks: &[Timestamp]) -> bool {
    ticks.windows(2).all(|w| match w {
        [a, b] => a < b,
        _ => true,
    })
}

/// The records of `[from, to)` from `parts`, one per group of the inputs, with the sealed rows that fail to decode
/// (each once). As in the reader, a block whose ticks row fails gives no tick, and a chunk that fails gives its
/// series no value in its block. A tick is one slot, as it was one key of the per-second map, also when two groups
/// have it or one group has it twice (sealed rows over the open block, or sealed blocks over one another, which the
/// writer never writes); the slots are then the merged ticks, else one group's ticks as they are. With `copy` (one
/// part), the sealed rows read are copied into it.
///
/// BOUND (item 543, BC-3496): each sealed row is decoded as it is read, the ticks rows of every part first, then the
/// chunks of each input, so the read holds one row at a time (at most `chunk::MAX_BLOB`, 10.7 MB) besides the
/// decoded ticks, the records and `copy`, where it held every ticks row and input chunk of the range before decoding
/// them (about 0.95 GB for six 4 h blocks of the 14 inputs of a PC with one GPU, one disk and one network interface,
/// at the caps).
fn records(
    conn: &Connection,
    inputs: &Inputs,
    parts: &[GroupPart<'_>],
    (from, to): (Timestamp, Timestamp),
    mut copy: Option<&mut RowsCopy>,
) -> Result<(Records, Vec<CorruptRow>), JobError> {
    let mut corrupt = Vec::new();
    let mut ticks_rows = None;
    // Per part: the group's ticks of the range, the start and run of each sealed block (`None`: its ticks row failed)
    // and the index at which the open block's ticks begin.
    let mut layouts: Vec<(Vec<Timestamp>, Runs, usize)> = Vec::with_capacity(parts.len());
    for part in parts {
        let mut ticks = Vec::new();
        let mut runs = Vec::new();
        if part.sealed {
            let st = match &mut ticks_rows {
                Some(st) => st,
                None => ticks_rows.insert(conn.prepare(TICKS_ROWS)?),
            };
            let mut rows = st.query((i64::from(part.group.0), from.micros(), to.micros()))?;
            while let Some(r) = rows.next()? {
                crate::interrupt::check()?;
                let id: i64 = r.get(1)?;
                // Item 635 (BC-3804): a row whose start is not an integer is corrupt and left out (no run: the
                // chunks of its block are not read), where `get::<i64>` failed the day's label rollups on every daily
                // run.
                let Some(start) = crate::typed::integer_at(r, 0)? else {
                    corrupt.push(crate::typed::not_integer(
                        crate::quarantine::Origin::RawTicks,
                        id,
                        crate::typed::integer_at(r, 0)?,
                        from,
                    ));
                    drop_copy(copy.as_deref_mut());
                    continue;
                };
                let blob = crate::ticks::stored(r.get_ref(3)?);
                let _held = Held::new(blob_len(&blob));
                let tick_count = crate::reader::tick_count_of(
                    crate::typed::integer_at(r, 2)?,
                    blob.as_ref().ok().copied(),
                );
                if let Some(c) = copy.as_deref_mut() {
                    c.ticks(start, tick_count, &blob);
                }
                match decode_ticks_row(start, id, tick_count, blob.as_deref()) {
                    Ok(decoded) => {
                        let first = decoded.partition_point(|t| *t < from);
                        let end = decoded.partition_point(|t| *t < to).max(first);
                        runs.push((
                            start,
                            Some(BlockRun {
                                len: decoded.len(),
                                first,
                                end,
                                at: ticks.len(),
                            }),
                        ));
                        ticks.extend_from_slice(decoded.get(first..end).unwrap_or_default());
                    }
                    Err(row) => {
                        corrupt.push(row);
                        runs.push((start, None));
                        drop_copy(copy.as_deref_mut());
                    }
                }
            }
        }
        let open_at = ticks.len();
        if let Some(open) = &part.open {
            ticks.extend_from_slice(open.ticks);
        }
        layouts.push((ticks, runs, open_at));
    }
    // The slots: the ticks of one group as they are when they increase, else the ticks of every group merged.
    let (slots, maps): (Vec<Timestamp>, Vec<Option<Vec<usize>>>) = match layouts.as_mut_slice() {
        [(ticks, _, _)] if increasing(ticks) => (std::mem::take(ticks), vec![None]),
        many => {
            let mut all: Vec<Timestamp> = many
                .iter()
                .flat_map(|(t, _, _)| t.iter().copied())
                .collect();
            all.sort_unstable();
            all.dedup();
            let maps = many
                .iter()
                .map(|(t, _, _)| {
                    Some(
                        t.iter()
                            .map(|x| all.binary_search(x).unwrap_or(0))
                            .collect(),
                    )
                })
                .collect();
            (all, maps)
        }
    };
    let mut records = Records::new(slots, inputs);
    let mut chunk_rows = None;
    for input in &inputs.series {
        crate::interrupt::check()?;
        let Some(p) = parts.iter().position(|p| p.group == input.group) else {
            continue;
        };
        let (Some(part), Some((_, runs, open_at)), Some(map)) =
            (parts.get(p), layouts.get(p), maps.get(p))
        else {
            continue;
        };
        let slot = |i: usize| match map {
            Some(m) => m.get(i).copied(),
            None => Some(i),
        };
        if !runs.is_empty() {
            let st = match &mut chunk_rows {
                Some(st) => st,
                None => chunk_rows.insert(conn.prepare(CHUNK_ROWS)?),
            };
            let mut rows = st.query((i64::from(input.id.0), from.micros(), to.micros()))?;
            // The block of the next chunk row: the first block that does not start before it.
            let mut b = 0;
            while let Some(r) = rows.next()? {
                let Some(start) = crate::typed::integer_at(r, 0)? else {
                    corrupt.push(crate::typed::not_integer(
                        crate::quarantine::Origin::RawChunk,
                        r.get(1)?,
                        crate::typed::integer_at(r, 0)?,
                        from,
                    ));
                    drop_copy(copy.as_deref_mut());
                    continue;
                };
                while runs.get(b).is_some_and(|(s, _)| *s < start) {
                    b += 1;
                }
                let Some((_, run)) = runs.get(b).filter(|(s, _)| *s == start) else {
                    continue;
                };
                let blob = crate::chunk::stored(r.get_ref(2)?);
                if let Some(c) = copy.as_deref_mut() {
                    c.chunk(b, input.in_group, &blob);
                }
                let Some(run) = run else {
                    continue;
                };
                crate::interrupt::check()?;
                let _held = Held::new(blob_len(&blob));
                match decode_chunk_row(start, r.get(1)?, blob.as_deref(), run.len) {
                    Ok(samples) => {
                        let inside = samples.get(run.first..run.end).unwrap_or_default();
                        for (k, s) in inside.iter().enumerate() {
                            if let (Some(q), Some(i)) = (s.value, slot(run.at + k)) {
                                records.set(input.field, i, input.resolution.dequantize(q));
                            }
                        }
                    }
                    Err(row) => {
                        corrupt.push(row);
                        drop_copy(copy.as_deref_mut());
                    }
                }
            }
        }
        if let Some(open) = &part.open
            && let Some(column) = open.columns.get(&input.id)
        {
            let samples = column.iter_from(open.first).take(open.ticks.len());
            for (k, s) in samples.enumerate() {
                if let (Some(q), Some(i)) = (s.value, slot(open_at + k)) {
                    records.set(input.field, i, input.resolution.dequantize(q));
                }
            }
        }
    }
    // A stable sort: the roles of one series at one slot stay in the order read.
    records
        .extra_roles
        .sort_by_key(|(slot, column, _)| (*slot, *column));
    Ok((records, corrupt))
}

/// The records of the UTC day `day` from raw data and `block`, with the sealed rows that fail to decode.
fn day_records(
    conn: &Connection,
    block: Option<&OpenBlock>,
    inputs: &Inputs,
    day: Timestamp,
) -> Result<(Records, Vec<CorruptRow>), JobError> {
    let range = (
        day,
        Timestamp::from_micros(day.micros().saturating_add(DAY_US)),
    );
    let parts: Vec<GroupPart<'_>> = inputs
        .groups
        .iter()
        .map(|g| GroupPart {
            group: *g,
            sealed: !in_open_block(block, *g, day),
            open: open_part(block, *g, range),
        })
        .collect();
    records(conn, inputs, &parts, range, None)
}

/// Adds `n` to the count of `key` in `list`, sorted by key.
fn add_count<K: Ord + Copy>(list: &mut Vec<(K, u32)>, key: K, n: u32) {
    match list.binary_search_by(|(k, _)| k.cmp(&key)) {
        Ok(i) => {
            if let Some((_, c)) = list.get_mut(i) {
                *c = c.saturating_add(n);
            }
        }
        Err(i) => list.insert(i, (key, n)),
    }
}

/// Adds `v` to the sorted set `set`.
fn add_version(set: &mut Vec<u32>, v: u32) {
    if let Err(i) = set.binary_search(&v) {
        set.insert(i, v);
    }
}

/// A second with a valid state, as a bucket counts it.
struct Second<R> {
    state: u8,
    workload: Option<u8>,
    confidence: Option<u64>,
    tags: u64,
    version: Option<u32>,
    /// The roles in the order the series give them: (resource, role code).
    roles: R,
}

/// One bucket being built.
#[derive(Debug, Clone)]
struct Acc {
    seconds: u32,
    confidence_n: u32,
    confidence_sum: u64,
    /// Sorted.
    versions: Vec<u32>,
    /// Sorted by combination.
    combos: Vec<(Combo, u32)>,
    /// Sorted by resource.
    on: Vec<(usize, u32)>,
    tags: [u32; 64],
    overlaps: [u32; OVERLAPS.len()],
}

impl Acc {
    fn new() -> Acc {
        Acc {
            seconds: 0,
            confidence_n: 0,
            confidence_sum: 0,
            versions: Vec::new(),
            combos: Vec::new(),
            on: Vec::new(),
            tags: [0; 64],
            overlaps: [0; OVERLAPS.len()],
        }
    }

    /// Counts one second; `of_kind[k][i]` tells whether resource `i` is of a kind of overlap `k`. The dominant
    /// resource is the first role 3 the series give.
    fn add<R: Iterator<Item = (usize, u8)>>(&mut self, s: Second<R>, of_kind: &[Vec<bool>]) {
        self.seconds = self.seconds.saturating_add(1);
        if let Some(c) = s.confidence {
            self.confidence_n = self.confidence_n.saturating_add(1);
            self.confidence_sum = self.confidence_sum.saturating_add(c);
        }
        if let Some(v) = s.version {
            add_version(&mut self.versions, v);
        }
        let mut dominant = None;
        let mut held = [false; OVERLAPS.len()];
        for (i, role) in s.roles {
            if role == 3 && dominant.is_none() {
                dominant = Some(i);
            }
            let on = matches!(role, 1..=3);
            if on {
                add_count(&mut self.on, i, 1);
            }
            for ((h, o), kinds) in held.iter_mut().zip(&OVERLAPS).zip(of_kind) {
                *h |= o.tag < 64
                    && s.tags & (1u64 << o.tag) != 0
                    && kinds.get(i).copied().unwrap_or(false)
                    && if o.dominant { role == 3 } else { on };
            }
        }
        add_count(
            &mut self.combos,
            Combo {
                state: s.state,
                dominant,
                workload: s.workload,
            },
            1,
        );
        let mut bits = s.tags;
        while bits != 0 {
            if let Some(n) = self.tags.get_mut(bits.trailing_zeros() as usize) {
                *n = n.saturating_add(1);
            }
            bits &= bits - 1;
        }
        for (n, h) in self.overlaps.iter_mut().zip(held) {
            if h {
                *n = n.saturating_add(1);
            }
        }
    }

    fn finish(self, index: usize) -> LabelBucket {
        LabelBucket {
            index,
            seconds: self.seconds,
            confidence_n: self.confidence_n,
            confidence_sum: self.confidence_sum,
            versions: self.versions,
            combos: self.combos,
            on: self.on,
            tags: (0u8..).zip(self.tags).filter(|(_, n)| *n > 0).collect(),
            overlaps: OVERLAPS
                .iter()
                .zip(self.overlaps)
                .filter(|(_, n)| *n > 0)
                .map(|(o, n)| (o.code, n))
                .collect(),
        }
    }
}

/// The buckets of one day at one level being built: one accumulator per bucket of the day.
struct Buckets {
    level: Level,
    day: Timestamp,
    accs: Vec<Option<Acc>>,
    /// Per overlap of [`OVERLAPS`], whether each resource is of one of its kinds.
    of_kind: Vec<Vec<bool>>,
}

impl Buckets {
    fn new(level: Level, day: Timestamp, resources: &[(String, String)]) -> Buckets {
        Buckets {
            level,
            day,
            accs: (0..level.rows()).map(|_| None).collect(),
            of_kind: OVERLAPS
                .iter()
                .map(|o| {
                    resources
                        .iter()
                        .map(|(kind, _)| o.kinds.contains(&kind.as_str()))
                        .collect()
                })
                .collect(),
        }
    }

    /// Counts the second `s` at `t` in its bucket; a second outside the day is left out.
    fn add<R: Iterator<Item = (usize, u8)>>(&mut self, t: Timestamp, s: Second<R>) {
        let Some(offset) = t
            .micros()
            .checked_sub(self.day.micros())
            .filter(|o| (0..DAY_US).contains(o))
        else {
            return;
        };
        let index = usize::try_from(offset / self.level.bucket_us()).unwrap_or(usize::MAX);
        if let Some(acc) = self.accs.get_mut(index) {
            acc.get_or_insert_with(Acc::new).add(s, &self.of_kind);
        }
    }

    /// The buckets with a second, by index.
    fn finish(self) -> Vec<LabelBucket> {
        self.accs
            .into_iter()
            .enumerate()
            .filter_map(|(i, a)| Some(a?.finish(i)))
            .collect()
    }
}

/// The rollup of `day` at `level` from its records.
fn rollup_of(
    level: Level,
    day: Timestamp,
    records: &Records,
    resources: &[(String, String)],
) -> LabelRollup {
    let mut buckets = Buckets::new(level, day, resources);
    // The further roles not yet passed, sorted by slot.
    let mut extra = records.extra_roles.as_slice();
    for (slot, t) in records.ticks.iter().enumerate() {
        let here = extra.partition_point(|(s, _, _)| *s <= slot);
        let (at_slot, rest) = extra.split_at(here);
        extra = rest;
        let Some(Some(state)) = records.state.get(slot).copied() else {
            continue;
        };
        let workload = records.workload.get(slot).copied().flatten();
        let confidence = records.confidence.get(slot).copied().flatten();
        let tags = records.tags.get(slot).copied().unwrap_or(0);
        let version = records.version.get(slot).copied().flatten();
        if at_slot.is_empty() {
            let roles = records
                .roles
                .iter()
                .filter_map(|(resource, codes)| Some((*resource, codes.get(slot).copied()??)));
            buckets.add(
                *t,
                Second {
                    state,
                    workload,
                    confidence,
                    tags,
                    version,
                    roles,
                },
            );
        } else {
            let roles = records.roles_with_extra(slot, at_slot).into_iter();
            buckets.add(
                *t,
                Second {
                    state,
                    workload,
                    confidence,
                    tags,
                    version,
                    roles,
                },
            );
        }
    }
    LabelRollup {
        level,
        day,
        resources: resources.to_vec(),
        buckets: buckets.finish(),
        overlaps_counted: true,
    }
}

/// The rollup of one day and level from its per-second records.
pub fn compute(
    level: Level,
    day: Timestamp,
    seconds: &[(Timestamp, LabelSecond)],
    resources: &[(String, String)],
) -> LabelRollup {
    let mut buckets = Buckets::new(level, day, resources);
    for (t, s) in seconds {
        let Some(state) = s.state else { continue };
        buckets.add(
            *t,
            Second {
                state,
                workload: s.workload,
                confidence: s.confidence,
                tags: s.tags,
                version: s.version,
                roles: s.roles.iter().copied(),
            },
        );
    }
    LabelRollup {
        level,
        day,
        resources: resources.to_vec(),
        buckets: buckets.finish(),
        overlaps_counted: true,
    }
}

/// The bucket of the seconds of `a` and `b`, two buckets of one index whose seconds differ.
fn sum_buckets(mut a: LabelBucket, b: LabelBucket) -> LabelBucket {
    a.seconds = a.seconds.saturating_add(b.seconds);
    a.confidence_n = a.confidence_n.saturating_add(b.confidence_n);
    a.confidence_sum = a.confidence_sum.saturating_add(b.confidence_sum);
    for v in b.versions {
        add_version(&mut a.versions, v);
    }
    for (c, n) in b.combos {
        add_count(&mut a.combos, c, n);
    }
    for (i, n) in b.on {
        add_count(&mut a.on, i, n);
    }
    for (t, n) in b.tags {
        add_count(&mut a.tags, t, n);
    }
    for (o, n) in b.overlaps {
        add_count(&mut a.overlaps, o, n);
    }
    a
}

/// The buckets of a day from those of two parts of its seconds that share no second (the sealed rows and the open
/// block): every bucket of either, those of one index summed, as one pass over both parts counts them.
fn merge_buckets(a: &[LabelBucket], b: Vec<LabelBucket>) -> Vec<LabelBucket> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let mut b = b.into_iter().peekable();
    for x in a {
        while let Some(y) = b.next_if(|y| y.index < x.index) {
            out.push(y);
        }
        out.push(match b.next_if(|y| y.index == x.index) {
            Some(y) => sum_buckets(x.clone(), y),
            None => x.clone(),
        });
    }
    out.extend(b);
    out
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
        let k = r.count("tags", MAX_TAGS as u64)?;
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

/// The groups holding label series. CROSS JOIN makes SQLite walk the `series` table, where it could take the series of
/// a metric from an index and search their rows by number: a sound series that a damaged number near it hides from
/// that search failed the label rollups with SQLITE_CORRUPT at every pass, and with them the raw retention (security
/// review stagewalk-4, BC-3746).
fn label_groups(conn: &Connection) -> rusqlite::Result<Vec<GroupId>> {
    let mut st = conn.prepare(
        "SELECT DISTINCT s.sample_group FROM series s CROSS JOIN metric m ON m.id = s.metric \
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
        let t = conn.query_row(
            concat!(
                "SELECT min(block_start) FROM raw_ticks WHERE sample_group = ?1 AND block_start >= ?2 AND ",
                crate::typed::is_time!("block_start")
            ),
            (g.0, from.map_or(i64::MIN, Timestamp::micros)),
            |r| crate::typed::integer_at(r, 0),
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
    /// The table of the rows moved to quarantine does not read, for this reason: the seconds of the days above around
    /// each move that are no longer stored were left out, whatever was moved ([`crate::quarantine::raw_rows_of_groups`]).
    pub quarantine_unread: Option<String>,
}

/// What the daily job stores for a completed day ([`completed_day`]).
struct CompletedDay {
    /// `None`: the rollups that the day has already stay.
    records: Option<Records>,
    inputs: Inputs,
    /// The corrupt sealed rows met.
    corrupt: Vec<CorruptRow>,
    /// [`LabelJobReport::quarantine_unread`].
    quarantine_unread: Option<String>,
}

/// The per-second records of `day` from its sealed rows, for the daily job, which writes both levels of the day's label
/// rollups from them. Read before the job's transaction: SQLite refuses every later write of a transaction in which a
/// statement met a damaged page, and a page of the quarantine that does not read must not keep the day from being
/// written (security review quarantine-readers-1, BC-3980).
///
/// Item 529 (BC-977, BC-3491): the seconds of a block whose samples of an input that places a second in the rollups
/// are unknown ([`leaves_seconds_out`]: the state, the workload, the tags or a role) are left out of the rollups
/// ([`unread_blocks`], [`Records::leave_out`]): a block that does not decode, which the job moves to quarantine after
/// its steps, and an input's raw row moved to quarantine before (an upgrade's blob rewrite, or an earlier pass whose
/// label step failed). Before, its seconds were written as seconds without that input (a chunk of `label.tags`: seconds
/// without a tag), and the cross scan fills the hours it could not read from these rollups
/// (`workload_cmd::unread_buckets`). An unknown block of `label.confidence` or `label.version` leaves only that value
/// out: the mean confidence and the versions count the seconds that have one, as for a second without it. The rollups
/// are written once per day and kept forever, so its seconds stay left out; the relabel never writes such a day again
/// ([`write_day_if_whole`]).
fn completed_day(conn: &Connection, day: Timestamp) -> Result<CompletedDay, JobError> {
    let inputs = read_inputs(conn)?;
    let (mut records, corrupt) = day_records(conn, None, &inputs, day)?;
    let end = Timestamp::from_micros(day.micros().saturating_add(DAY_US));
    // Item 635 (review damage-3): a day that has its rollups already (the mark was lost) keeps them unless every row of
    // the day is still there and decodes, as in `write_day_if_whole`.
    let whole = corrupt.is_empty() && !crate::quarantine::holds_sealed_rows(conn, day, end)?;
    if !whole
        && conn
            .prepare("SELECT 1 FROM label_rollup WHERE day = ?1")?
            .exists([day.micros()])?
    {
        return Ok(CompletedDay {
            records: None,
            inputs,
            corrupt,
            quarantine_unread: None,
        });
    }
    let (spans, quarantine_unread) = unread_blocks(conn, &inputs, &corrupt, (day, end))?;
    records.leave_out(&spans);
    Ok(CompletedDay {
        records: Some(records),
        inputs,
        corrupt,
        quarantine_unread,
    })
}

/// Item 529 (BC-3491): whether a block of the label series `metric` whose samples are unknown leaves its seconds out of
/// the label rollups: the series that place a second in them (`label.state`, `label.workload`, `label.tags` and every
/// `label.role.*`, which give the state, the combination, the tags, the ON-seconds and the overlaps). A block of
/// `label.confidence` or `label.version` leaves only its value out, and the other `label.*` series are not read by the
/// rollups ([`Inputs`]). The cross scan names the hours such a block leaves out (`workload_cmd`).
pub fn leaves_seconds_out(metric: &str) -> bool {
    matches!(metric, "label.state" | "label.workload" | "label.tags")
        || metric.starts_with("label.role.")
}

impl Field {
    /// Whether an unknown block of a series of this field leaves its seconds out ([`leaves_seconds_out`]).
    fn places_seconds(self) -> bool {
        !matches!(self, Field::Confidence | Field::Version)
    }
}

/// Spans (µs, `[start, end)`) that the rollups leave out, and why the table of the rows moved to quarantine does not
/// read, when it does not.
type LeftOut = (Vec<(i64, i64)>, Option<String>);

/// The spans (µs, `[start, end)`) of the blocks of `[from, to)` whose samples of an input that places a second in the
/// rollups are unknown (item 529): those of `corrupt`, the rows a read of the range could not decode (each block from
/// its start to its end, `relabel::block_end`), and those of the raw rows moved to quarantine ([`quarantined_spans`]).
/// A ticks row counts for every input of its group; a chunk of `label.confidence` or `label.version` for none
/// ([`Field::places_seconds`]). And why the quarantine does not read, when it does not ([`quarantined_spans`]).
fn unread_blocks(
    conn: &Connection,
    inputs: &Inputs,
    corrupt: &[CorruptRow],
    range: (Timestamp, Timestamp),
) -> Result<LeftOut, JobError> {
    let mut out = Vec::new();
    for c in corrupt {
        let (_, series, end) = crate::quarantine::raw_place(conn, c.origin, c.id)?;
        let places = match series.and_then(|s| u32::try_from(s).ok()) {
            Some(s) => inputs.places_seconds(SeriesId(s)),
            None => true,
        };
        if let (true, Some(end)) = (places, end) {
            out.push((c.ts.micros(), end));
        }
    }
    let (moved, quarantine_unread) = quarantined_spans(conn, inputs, range)?;
    out.extend(moved);
    Ok((out, quarantine_unread))
}

/// The spans (µs, `[start, end)`) of the raw rows moved to quarantine since schema v3 whose block meets `[from, to)`
/// and held samples of an input that places a second in the rollups (item 529): the ticks rows of an input's group and
/// the chunks of such an input ([`crate::quarantine::raw_rows_of_groups`] of the inputs' groups, one query). A row
/// moved before v3 keeps no series and is not among them: its seconds read as seconds without the series.
///
/// Item 633 (BC-3745): at most [`MAX_QUARANTINED_ROWS`] rows are read; past them, the seconds from the start of the
/// last row read to the end of the range are one unknown span (the rows not read start there or later), so that the
/// rollups leave them out instead of writing them as seconds without the label.
///
/// Second: why the quarantine's table does not read, when it does not; the spans are then those around its moves'
/// events that are no longer stored ([`crate::quarantine::QuarantinedRawRead::unread`]).
fn quarantined_spans(
    conn: &Connection,
    inputs: &Inputs,
    (from, to): (Timestamp, Timestamp),
) -> Result<LeftOut, JobError> {
    let read = crate::quarantine::raw_rows_of_groups(
        conn,
        &inputs.groups,
        from,
        to,
        MAX_QUARANTINED_ROWS,
    )?;
    let rest = read.more.then(|| {
        let start = read.rows.last().map_or(from, |q| q.block.ts).max(from);
        (start.micros(), to.micros())
    });
    let spans = read
        .rows
        .into_iter()
        .filter(|q| match q.series {
            Some(s) => inputs.places_seconds(s),
            None => inputs.groups.contains(&q.group),
        })
        .map(|q| (q.block.ts.micros(), q.block.end.micros()))
        .chain(rest)
        .collect();
    Ok((spans, read.unread))
}

/// The most raw rows moved to quarantine that the label rollups read for one day ([`quarantined_spans`], item 633). A
/// day of the label groups holds six 4 h blocks, each with one ticks row and one chunk per label series, so a store
/// with a few hundred label series moved whole stays under it; a read holds at most about 1 KB a row (a reason of at
/// most `quarantine::REASON_BYTES` bytes, then 240 characters), about 4 MB. Only a damaged or tampered file holds more
/// in one day.
pub(crate) const MAX_QUARANTINED_ROWS: usize = 4_096;

/// Writes both levels of the label rollups of `day` again from its sealed per-second records, in the caller's
/// transaction, only when every sealed row the rollups read of the day decodes and none of the day's sealed rows is
/// in quarantine (the relabel, N3R-F03, N3R-F18): otherwise the stored rollups stay as they are (rollups are kept
/// forever; partial ones would lose the seconds of the rows that do not decode or were moved away) and the result is
/// false. A label series the rollups do not read ([`Inputs`]) takes no part in them, whether its rows decode or not.
/// `moved`: a sealed row of the day is in quarantine ([`crate::quarantine::holds_sealed_rows`], which the caller asks
/// before its transaction).
pub fn write_day_if_whole(
    conn: &Connection,
    day: Timestamp,
    moved: bool,
) -> Result<bool, JobError> {
    if moved {
        return Ok(false);
    }
    let inputs = read_inputs(conn)?;
    let (records, corrupt) = day_records(conn, None, &inputs, day)?;
    if !corrupt.is_empty() {
        return Ok(false);
    }
    store_day(conn, day, &records, &inputs.resources)?;
    Ok(true)
}

/// Both levels of a day's label rollups from its per-second records.
fn store_day(
    conn: &Connection,
    day: Timestamp,
    records: &Records,
    resources: &[(String, String)],
) -> Result<(), JobError> {
    for level in Level::ALL {
        let r = rollup_of(level, day, records, resources);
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
        // Read before the transaction (`completed_day`): the writer's thread alone changes the rows it reads.
        let mut completed = completed_day(conn, day)?;
        let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        if let Some(records) = &completed.records {
            store_day(&tx, day, records, &completed.inputs.resources)?;
        }
        corrupt.append(&mut completed.corrupt);
        report.quarantine_unread = completed
            .quarantine_unread
            .or(report.quarantine_unread.take());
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
    /// The sealed rows of the series a rollup reads that failed to decode, each once (item 507: a ticks row was
    /// listed once per series, and the rows of every `label.*` series).
    pub corrupt: Vec<CorruptRow>,
}

/// What [`live_day`] computes: a day's rollup and the sealed rows that failed to decode.
struct DayRollup {
    rollup: LabelRollup,
    corrupt: Vec<CorruptRow>,
}

/// The rollup of the UTC day `day` at `level` from raw data and `block`, with the sealed rows that fail to decode.
/// With `kept` and inputs of one group, the part that comes from sealed rows is taken from `kept` when it was computed
/// from the same inputs and rows, and kept there otherwise ([`kept_day`]).
///
/// Item 529 (BC-3491): the seconds of the inputs' raw rows moved to quarantine are left out, as [`completed_day`] leaves
/// them out when it writes the day ([`quarantined_spans`]), so that a day computed before the daily job reads as the
/// rollups the job will store (a label step stopped at its deadline, or failed, leaves a day after the mark whose rows
/// the job moved). A block that does not decode in place is reported in `corrupt` and keeps its seconds until then.
fn live_day(
    conn: &Connection,
    block: Option<&OpenBlock>,
    inputs: &Inputs,
    (level, day): (Level, Timestamp),
    kept: Option<&SealedLabelDays>,
) -> Result<DayRollup, JobError> {
    if let (Some(kept), [group]) = (kept, inputs.groups.as_slice())
        && let Some(r) = kept_day(conn, block, inputs, *group, (level, day), kept)?
    {
        return Ok(r);
    }
    let (mut records, corrupt) = day_records(conn, block, inputs, day)?;
    let end = Timestamp::from_micros(day.micros().saturating_add(DAY_US));
    records.leave_out(&quarantined_spans(conn, inputs, (day, end))?.0);
    Ok(DayRollup {
        rollup: rollup_of(level, day, &records, &inputs.resources),
        corrupt,
    })
}

/// [`live_day`] for inputs of one group: the buckets of the day's sealed rows, from `kept` when it holds them for the
/// same inputs and rows (else computed, and kept when no row failed to decode), with those of the open block's part,
/// computed each time and added bucket by bucket ([`merge_buckets`]). The two parts share no second: the open block
/// holds the group's ticks after every sealed one. `None` when the day is to be computed at once: the open block holds
/// a tick of the group at or before the start of the day (no sealed block is read), or its first tick of the day is
/// not after the last sealed one. Only a store the writer did not write gives the second case (sealed rows over the
/// open block); the two parts may then share a tick, which added buckets would count twice and [`records`] counts
/// once.
fn kept_day(
    conn: &Connection,
    block: Option<&OpenBlock>,
    inputs: &Inputs,
    group: GroupId,
    (level, day): (Level, Timestamp),
    kept: &SealedLabelDays,
) -> Result<Option<DayRollup>, JobError> {
    if in_open_block(block, group, day) {
        return Ok(None);
    }
    let range = (
        day,
        Timestamp::from_micros(day.micros().saturating_add(DAY_US)),
    );
    let series = inputs.of_group(group);
    let found = kept.get((day, level), inputs, |rows| {
        rows_unchanged(conn, group, &series, range, rows)
    })?;
    let (sealed, last, corrupt) = match found {
        Some(entry) => (Arc::clone(&entry.buckets), entry.last_tick, Vec::new()),
        None => {
            let part = GroupPart {
                group,
                sealed: true,
                open: None,
            };
            let mut copy = RowsCopy::new(series.len());
            let (mut records, corrupt) = records(conn, inputs, &[part], range, Some(&mut copy))?;
            records.leave_out(&quarantined_spans(conn, inputs, range)?.0);
            let last = records.ticks.last().copied();
            let buckets: Arc<[LabelBucket]> = rollup_of(level, day, &records, &inputs.resources)
                .buckets
                .into();
            // A read that met a corrupt row is not kept: every request reports the row until the writer moves it
            // aside (the copy is dropped then), nor one whose rows exceed the bound of the kept days. Nor a day without
            // a sealed row (security review queries-3): nothing was computed for it, and requests over months to come
            // filled the shared state with such days, which are newer than today's, so that today's left it for good.
            if corrupt.is_empty()
                && let Some(rows) = copy.into_rows().filter(|rows| !rows.is_empty())
            {
                kept.put(
                    (day, level),
                    crate::sealed_label_days::Entry::new(
                        inputs.clone(),
                        rows,
                        Arc::clone(&buckets),
                        last,
                    ),
                );
            }
            (buckets, last, corrupt)
        }
    };
    let open = open_part(block, group, range);
    if let (Some(last), Some(first)) = (last, open.and_then(|o| o.ticks.first().copied()))
        && first <= last
    {
        return Ok(None);
    }
    let part = GroupPart {
        group,
        sealed: false,
        open,
    };
    let (records, _) = records(conn, inputs, &[part], range, None)?;
    let open_buckets = rollup_of(level, day, &records, &inputs.resources).buckets;
    Ok(Some(DayRollup {
        rollup: LabelRollup {
            level,
            day,
            resources: inputs.resources.clone(),
            buckets: merge_buckets(&sealed, open_buckets),
            overlaps_counted: true,
        },
        corrupt,
    }))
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
    load_in(conn, block, None, level, (from, to))
}

/// [`load`], with the part of the days after the `label_rollup` mark (today, and yesterday until the daily job ran)
/// that comes from sealed rows taken from `kept` and kept there (the readers' shared state,
/// [`crate::sealed_label_days`]): the same result. A day before the mark is read from its stored rollup, or
/// computed at each read when it has none (a day without labels, or whose stored rollup does not decode).
pub(crate) fn load_in(
    conn: &Connection,
    block: Option<&OpenBlock>,
    kept: Option<&SealedLabelDays>,
    level: Level,
    (from, to): (Timestamp, Timestamp),
) -> Result<LabelRead, JobError> {
    let mut out = LabelRead::default();
    if to <= from {
        return Ok(out);
    }
    let done = mark(conn, LABEL_ROLLUP_KEY)?.map_or(i64::MIN, Timestamp::micros);
    // The days before the mark are read from their stored rollups from now on.
    if let Some(kept) = kept {
        kept.forget_before(Timestamp::from_micros(done));
    }
    let mut inputs: Option<Inputs> = None;
    let mut day = day_start(from);
    while day < to {
        // R2-F03: a 31-day read stops at the next day once its caller gave up.
        crate::interrupt::check()?;
        let end = Timestamp::from_micros(day.micros().saturating_add(DAY_US));
        // Item 518 (BC-3327): the blob through the size cap of its level, so a longer one is refused unread, and
        // decoded as it is read.
        let stored: Option<Result<LabelRollup, DecodeError>> = if day.micros() < done {
            conn.query_row(
                concat!(
                    "SELECT ",
                    crate::capped::capped_blob!("data", "?3"),
                    " FROM label_rollup WHERE level = ?1 AND day = ?2"
                ),
                (
                    level.seconds(),
                    day.micros(),
                    i64::try_from(max_blob(level)).unwrap_or(i64::MAX),
                ),
                |r| {
                    Ok(
                        crate::capped::capped(r.get_ref(0)?, too_long(level), NO_BLOB)
                            .and_then(|b| decode(day, b.ok_or(DecodeError::Invalid(NO_BLOB))?)),
                    )
                },
            )
            .optional()?
        } else {
            None
        };
        match stored {
            Some(Ok(r)) => {
                if !r.buckets.is_empty() {
                    out.days.push(r);
                }
            }
            other => {
                if matches!(other, Some(Err(_))) {
                    out.corrupt_days.push(day);
                }
                // The catalogue is read once for the days computed.
                let inputs: &Inputs = match &mut inputs {
                    Some(i) => i,
                    empty => empty.insert(read_inputs(conn)?),
                };
                let kept = kept.filter(|_| day.micros() >= done);
                let DayRollup {
                    rollup,
                    mut corrupt,
                } = live_day(conn, block, inputs, (level, day), kept)?;
                out.corrupt.append(&mut corrupt);
                if !rollup.buckets.is_empty() {
                    out.days.push(rollup);
                }
            }
        }
        if end <= day {
            break;
        }
        day = end;
    }
    Ok(out)
}

#[cfg(test)]
#[path = "label_rollup_tests.rs"]
mod tests;
