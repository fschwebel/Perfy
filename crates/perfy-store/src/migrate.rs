//! Format migration (storage.md §13, docs/dev/storage-format.md §10-§11): what `perfy-collector migrate` does to
//! a database before a build of another format opens it.
//!
//! Two levels:
//! - Schema: the file's `user_version` against this build's [`db::SCHEMA_VERSION`]. An older version is moved
//!   forward by the steps of [`SCHEMA_STEPS`], one per version, each in one transaction; a newer version (a
//!   later build wrote the file) or another application id is refused, and nothing is changed. Until the M2c
//!   freeze there was no step: schema v0 changed without migration. The freeze added the step from v0 to v1,
//!   which keeps every schema object (v1 is v0 as it stood at the freeze, checked against v1's objects by
//!   [`db::open_older`]) and sets `user_version` to 1; G-01 (item 409) the step from v1 to v2, which adds the
//!   `system_event` table; item 529 the step from v2 to v3, which adds the `quarantine` columns of a raw row's group,
//!   series and block end and gets past a damaged quarantine ([`quarantine_step`], BC-3976). Each step runs in its own
//!   transaction, with `user_version` set in the same transaction, so a crash leaves either version.
//! - Blobs: every stored blob whose format version is older than the version this build writes is decoded and
//!   written again at the current version ([`reencode`]); a blob already at the current version is left as it
//!   is, so a second run changes nothing. The values are the decoded values (the quantized LSBs do not change),
//!   so the migrated store reads exactly as before. Covered: stage rows, raw chunks and ticks, rollups, process
//!   blocks and session summaries. Label rollups have two versions and are not rewritten: a version 1 row stays
//!   until the daily job or the relabel writes its day again (storage-format.md section 6.2, R398-F01). The
//!   other blobs (inventory, episode top images, event payloads) have one version only. Quarantined rows are
//!   left as they are. Item 518 (BC-3327): a chunk, ticks, rollup or summary blob longer than its kind's cap is
//!   refused unread, as one that does not decode. Its version is not read either (a part of a blob cannot be read
//!   without reading it whole): a blob that a later build wrote longer than this build's cap is moved to quarantine,
//!   or left for a summary, instead of stopping the migration as a newer blob does ([`MigrateError::NewerBlob`]);
//!   the readers already take any row of a newer format, which they cannot decode, as one that does not decode.
//!
//! The rewrite runs table by table in transactions of at most [`BATCH`] rows on a connection of this build's
//! schema ([`db::open`], which refuses a file of another schema), in passes bounded by a [`Budget`]
//! ([`rewrite_pass`]). `perfy-collector migrate` runs the schema steps and the whole rewrite with no writer on
//! the file (it holds `perfy.lock`). A host at start runs only the schema steps ([`migrate_schema`], R2-F02):
//! every build decodes every older blob version, so nothing needs the rewrite before the host serves, and the
//! writer continues it in its maintenance passes on its own connection, with a row and time budget per pass,
//! until the [`REWRITE_KEY`] mark says this build's versions are reached. Failpoint `migrate.before_commit`.

use crate::bytes::DecodeError;
use crate::capped::CappedBlob;
use crate::chunk::{chunk_data, decode_chunk, encode_chunk};
use crate::db::{self, Access, DbError};
use crate::envelope::BlobKind;
use crate::failpoint;
use crate::labels::{self, SessionRow, summary_data};
use crate::procs::{self, decode_proc_block, encode_proc_block};
use crate::quarantine::{self, CorruptRow, Origin};
use crate::quarantine_step::{self, Damage};
use crate::rollup::{self, rollup_data};
use crate::stage::{self, decode_stage, encode_stage};
use crate::ticks::{decode_ticks, encode_ticks, ticks_data};
use perfy_model::time::Timestamp;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::time::{Duration, Instant};

/// Rows rewritten per transaction.
pub const BATCH: usize = 256;
/// Failpoint inside each rewrite transaction, before its commit (a registered name, BC-660).
pub const FAILPOINT: &str = failpoint::MIGRATE_BEFORE_COMMIT;

/// One schema step: from `from` to `from + 1`, in the transaction it is given.
pub struct SchemaStep {
    pub from: i64,
    pub what: &'static str,
    pub apply: fn(&Connection) -> rusqlite::Result<()>,
}

/// The schema steps, in version order.
pub const SCHEMA_STEPS: &[SchemaStep] = &[
    SchemaStep {
        from: 0,
        what: "schema v0 to v1 (the format frozen at M2c: the same objects, user_version 1)",
        apply: v0_to_v1,
    },
    SchemaStep {
        from: 1,
        what: "schema v1 to v2 (G-01: the system_event table of the System-log events)",
        apply: v1_to_v2,
    },
    SchemaStep {
        from: 2,
        what: "schema v2 to v3 (item 529: the group, series and block end of a quarantined raw row)",
        apply: v2_to_v3,
    },
];

/// v0 to v1: no object changes (the objects were checked by [`db::open_older`]).
fn v0_to_v1(_conn: &Connection) -> rusqlite::Result<()> {
    Ok(())
}

/// v1 to v2 (G-01, item 409): the `system_event` table, empty; every v1 row stays as it is. The objects of the v1
/// file were checked by [`db::open_older`], and the table is created from the same text as in a new database, so
/// the migrated file has exactly the v2 objects.
fn v1_to_v2(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(db::V2_OBJECTS)
}

/// v2 to v3 (item 529): the `quarantine` columns of a raw row's group, series and block end, NULL in every row moved
/// before, which keeps no attribution: the readers of a raw series read such a block as samples without a value, and
/// no reader names it (`quarantine::rows_in` lists the row by its start, and only the process blocks' readers use
/// it). The same statements
/// as in a new database ([`db::V3_COLUMNS`]), so the migrated file has exactly the v3 objects. ALTER TABLE ADD COLUMN
/// writes no row, but SQLite refuses it on a table that holds one damaged row: [`run_step`] then has a second way
/// (BC-3976).
fn v2_to_v3(conn: &Connection) -> rusqlite::Result<()> {
    quarantine_step::add_columns(conn)
}

/// A kind of stored blob that has more than one format version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Blob {
    Stage,
    Chunk,
    Ticks,
    Rollup,
    Processes,
    SessionSummary,
}

impl Blob {
    pub const ALL: [Blob; 6] = [
        Blob::Stage,
        Blob::Chunk,
        Blob::Ticks,
        Blob::Rollup,
        Blob::Processes,
        Blob::SessionSummary,
    ];

    /// The table and column that hold it.
    pub fn column(self) -> (&'static str, &'static str) {
        match self {
            Blob::Stage => ("stage", "data"),
            Blob::Chunk => ("raw_chunk", "data"),
            Blob::Ticks => ("raw_ticks", "data"),
            Blob::Rollup => ("rollup", "data"),
            Blob::Processes => ("proc_block", "data"),
            Blob::SessionSummary => ("workload_session", "summary"),
        }
    }

    /// The newest format version this build writes: a blob above it comes from a later build. Above [`Blob::current`]
    /// only where a version is written for some contents alone (DEC-172: a stage blob or a process block with a row in
    /// a RENDER run); a blob of such a version needs no rewrite.
    pub fn newest(self) -> u8 {
        match self {
            Blob::Stage => stage::RENDER_VERSION,
            Blob::Processes => procs::BLOCK_RENDER_VERSION,
            other => other.current(),
        }
    }

    /// The format version this build writes (for every contents); an older blob is rewritten.
    pub fn current(self) -> u8 {
        match self {
            Blob::Stage => stage::VERSION,
            Blob::Chunk => crate::chunk::VERSION,
            Blob::Ticks => crate::ticks::VERSION,
            Blob::Rollup => rollup::VERSION,
            Blob::Processes => procs::BLOCK_VERSION,
            Blob::SessionSummary => labels::SUMMARY_VERSION,
        }
    }

    /// Where a row whose blob does not decode goes, and the column that places it on the timeline; `None`
    /// for the session summaries, which have no quarantine origin.
    fn origin(self) -> Option<(Origin, &'static str)> {
        match self {
            Blob::Stage => Some((Origin::Stage, "t0")),
            Blob::Chunk => Some((Origin::RawChunk, "block_start")),
            Blob::Ticks => Some((Origin::RawTicks, "block_start")),
            Blob::Rollup => Some((Origin::Rollup, "day")),
            Blob::Processes => Some((Origin::ProcBlock, "block_start")),
            Blob::SessionSummary => None,
        }
    }

    fn kind(self) -> Option<BlobKind> {
        match self {
            Blob::Stage => Some(BlobKind::Stage),
            Blob::Chunk => Some(BlobKind::Chunk),
            Blob::Ticks => Some(BlobKind::Ticks),
            Blob::Rollup => Some(BlobKind::Rollup),
            Blob::Processes => Some(BlobKind::Processes),
            Blob::SessionSummary => None,
        }
    }

    /// What a read of the blob column selects (item 518, BC-3327): the value through its kind's size cap, so that a
    /// longer blob is refused unread; the column itself for the stage rows and the process blocks, whose encoders'
    /// limits bound no blob usefully below SQLite's own limit (storage.md §7, "Blob size caps").
    fn value_sql(self) -> &'static str {
        match self {
            Blob::Stage | Blob::Processes => "data",
            Blob::Chunk => chunk_data!("data"),
            Blob::Ticks => ticks_data!("data"),
            Blob::Rollup => rollup_data!("data"),
            Blob::SessionSummary => summary_data!(),
        }
    }

    /// The blob of a row as [`Blob::value_sql`] selects it in column 0: its bytes, or why its size cap refused it
    /// unread (also a value that is no blob, BC-701: read with its type, it failed the plan and the whole rewrite).
    fn read(self, r: &rusqlite::Row<'_>) -> rusqlite::Result<CappedBlob> {
        let value = r.get_ref(0)?;
        let blob_or = |what| match value {
            ValueRef::Blob(b) => Ok(b),
            _ => Err(DecodeError::Invalid(what)),
        };
        let stored = match self {
            Blob::Stage => blob_or("stage row value that is no blob"),
            Blob::Processes => blob_or("process block value that is no blob"),
            Blob::Chunk => crate::chunk::stored(value),
            Blob::Ticks => crate::ticks::stored(value),
            Blob::Rollup => rollup::stored(value),
            Blob::SessionSummary => labels::stored_summary_bytes(value),
        };
        Ok(stored.map(<[u8]>::to_vec))
    }

    /// The format version a stored blob says it has (the envelope's version byte, or the first byte of a
    /// summary); `None` for bytes too short or of another envelope kind.
    pub fn version_of(self, bytes: &[u8]) -> Option<u8> {
        match self.kind() {
            Some(kind) => (bytes.get(..2) == Some(b"PF".as_slice())
                && bytes.get(2) == Some(&(kind as u8)))
            .then(|| bytes.get(3).copied())
            .flatten(),
            None => bytes.first().copied(),
        }
    }
}

#[derive(Debug)]
pub enum MigrateError {
    Db(DbError),
    /// The file is not a Perfy database.
    Foreign(i64),
    /// A later build wrote the file: this build cannot read or migrate it.
    Newer {
        file: i64,
        build: i64,
    },
    /// No step moves the schema on from this version.
    NoStep(i64),
    /// A blob of a format version newer than this build writes (a later build wrote it): the migration stops
    /// before any write of its batch, and the row is not quarantined. Only a blob within its kind's size cap has its
    /// version read (item 518): a longer one, newer or not, is refused unread as one that does not decode.
    NewerBlob {
        blob: Blob,
        row: i64,
        version: u8,
    },
}

impl fmt::Display for MigrateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MigrateError::Db(e) => write!(f, "{e}"),
            MigrateError::Foreign(id) => write!(f, "not a Perfy database (application id {id:#x})"),
            MigrateError::Newer { file, build } => write!(
                f,
                "the database has schema version {file}, newer than this build's {build}: use a later build"
            ),
            MigrateError::NoStep(v) => write!(f, "no migration from schema version {v}"),
            MigrateError::NewerBlob { blob, row, version } => write!(
                f,
                "{blob:?} row {row} has format version {version}, newer than this build's {}: use a later build",
                blob.newest()
            ),
        }
    }
}

impl std::error::Error for MigrateError {}

impl From<DbError> for MigrateError {
    fn from(e: DbError) -> Self {
        MigrateError::Db(e)
    }
}

impl From<rusqlite::Error> for MigrateError {
    fn from(e: rusqlite::Error) -> Self {
        MigrateError::Db(DbError::Sqlite(e))
    }
}

/// The blob written again at the current version, or `None` when it is at a version this build writes already,
/// [`Blob::current`] to [`Blob::newest`] (a no-op: the bytes stay; RND-SR-02: a version 4 process block or stage
/// row of a RENDER run is current). An error names why the blob does not decode.
pub fn reencode(blob: Blob, bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if blob
        .version_of(bytes)
        .is_some_and(|v| (blob.current()..=blob.newest()).contains(&v))
    {
        return Ok(None);
    }
    let e = |e: &dyn fmt::Display| e.to_string();
    let out = match blob {
        Blob::Stage => encode_stage(&decode_stage(bytes).map_err(|x| e(&x))?).map_err(|x| e(&x))?,
        Blob::Chunk => encode_chunk(&decode_chunk(bytes).map_err(|x| e(&x))?).map_err(|x| e(&x))?,
        Blob::Ticks => encode_ticks(&decode_ticks(bytes).map_err(|x| e(&x))?).map_err(|x| e(&x))?,
        Blob::Rollup => {
            rollup::encode(&rollup::decode(bytes).map_err(|x| e(&x))?).map_err(|x| e(&x))?
        }
        Blob::Processes => {
            encode_proc_block(&decode_proc_block(bytes).map_err(|x| e(&x))?).map_err(|x| e(&x))?
        }
        Blob::SessionSummary => {
            // The summary holds the lists only; the columns of the row are not part of the blob.
            let mut row = SessionRow {
                workload: 1,
                start: Timestamp::from_micros(0),
                end: Timestamp::from_micros(1),
                seconds: 1,
                version: 0,
                states: Vec::new(),
                limiters: Vec::new(),
                peaks: Vec::new(),
                means: Vec::new(),
                top: Vec::new(),
                fps_p50: None,
                fps_p1: None,
                game: None,
                fps_capped: None,
            };
            labels::decode_summary(&mut row, bytes).map_err(|x| e(&x))?;
            labels::encode_summary(&row)
        }
    };
    Ok(Some(out))
}

/// What a database holds and what a migration would do.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub file_version: i64,
    pub build_version: i64,
    /// The schema steps to apply.
    pub steps: Vec<&'static str>,
    /// What the step to v3 would do with a damaged quarantine table (BC-3976); `None` for a sound one.
    pub quarantine: Option<Damage>,
    /// Rows per blob kind and format version.
    pub blobs: BTreeMap<(Blob, Option<u8>), u64>,
    /// Older rows that the migration leaves as they are, per blob kind: those that do not decode, of the kinds
    /// without a quarantine origin (session summaries; the other kinds' undecodable rows are moved to
    /// quarantine by the migration), and those that SQLite refuses to write again ([`refuses_write_sql`]). Counted
    /// apart, so that the plan after a migration that skipped them is a no-op (track S follow-up 5).
    pub undecodable: BTreeMap<Blob, u64>,
}

impl Plan {
    /// Rows whose blob is older than the current version (or of no readable version), less those the migration
    /// leaves as they are ([`Plan::undecodable`]). A blob newer than this build is not work: the migration stops
    /// at it ([`Plan::newer`], freeze review I5).
    pub fn to_rewrite(&self) -> u64 {
        let older: u64 = self
            .blobs
            .iter()
            .filter(|((blob, v), _)| v.is_none_or(|v| v < blob.current()))
            .map(|(_, n)| *n)
            .sum();
        older.saturating_sub(self.undecodable.values().sum())
    }

    /// Rows whose blob a later build wrote: the migration stops at the first of them ([`MigrateError::NewerBlob`]).
    /// A blob longer than its kind's size cap counts as of no version, whoever wrote it (item 518).
    pub fn newer(&self) -> u64 {
        self.blobs
            .iter()
            .filter(|((blob, v), _)| v.is_some_and(|v| v > blob.newest()))
            .map(|(_, n)| *n)
            .sum()
    }

    /// Whether the migration has nothing to do and nothing that stops it.
    pub fn is_noop(&self) -> bool {
        self.steps.is_empty() && self.to_rewrite() == 0 && self.newer() == 0
    }
}

/// The schema version check: the steps from the file's version to this build's, or why there is none.
pub fn schema_steps(file: i64, build: i64) -> Result<Vec<&'static SchemaStep>, MigrateError> {
    if file > build {
        return Err(MigrateError::Newer { file, build });
    }
    (file..build)
        .map(|v| {
            SCHEMA_STEPS
                .iter()
                .find(|s| s.from == v)
                .ok_or(MigrateError::NoStep(v))
        })
        .collect()
}

fn checked(path: &Path) -> Result<(i64, Vec<&'static SchemaStep>), MigrateError> {
    let (app, version) = db::probe(path)?;
    if app != db::APPLICATION_ID {
        return Err(MigrateError::Foreign(app));
    }
    Ok((version, schema_steps(version, db::SCHEMA_VERSION)?))
}

/// The SQL condition that SQLite refuses to write a row of `blob`'s table again with a new blob (BC-3977): another
/// column holds a value of a type that is not its own (NULL aside, which it does not check in a column that the UPDATE
/// does not set). The tables are STRICT, so only a damaged file holds such a value.
fn refuses_write_sql(conn: &Connection, blob: Blob) -> rusqlite::Result<String> {
    let (table, column) = blob.column();
    let mut st = conn.prepare("SELECT name, type FROM pragma_table_info(?1) WHERE name <> ?2")?;
    let tests = st
        .query_map([table, column], |r| {
            let (name, kind): (String, String) = (r.get(0)?, r.get(1)?);
            let types = match kind.as_str() {
                "INTEGER" => "'integer'",
                "REAL" => "'real', 'integer'",
                "TEXT" => "'text'",
                _ => "'blob'",
            };
            Ok(format!("typeof({name}) NOT IN ({types}, 'null')"))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(tests.join(" OR "))
}

fn count_blobs(conn: &Connection, plan: &mut Plan) -> Result<(), MigrateError> {
    for blob in Blob::ALL {
        let (table, _) = blob.column();
        let mut st = conn.prepare(&format!(
            "SELECT {}, {} FROM {table}",
            blob.value_sql(),
            refuses_write_sql(conn, blob)?
        ))?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            // A blob longer than its kind's cap (item 518) has no version that can be read: it does not decode.
            let bytes = blob.read(r)?;
            let version = bytes.as_deref().ok().and_then(|b| blob.version_of(b));
            *plan.blobs.entry((blob, version)).or_default() += 1;
            // Only a kind with no quarantine origin (session summaries, small) and a row that SQLite does not write
            // again are decoded here: the migration leaves the first in place when it does not decode, the second
            // when it does, so they are not work to do (BC-802).
            let refused: bool = r.get(1)?;
            if version.is_none_or(|v| v < blob.current()) && (refused || blob.origin().is_none()) {
                let decodes = bytes.is_ok_and(|b| reencode(blob, &b).is_ok());
                if decodes && refused || !decodes && blob.origin().is_none() {
                    *plan.undecodable.entry(blob).or_default() += 1;
                }
            }
        }
    }
    Ok(())
}

/// Reads what a migration of the database at `path` would do, without changing it.
pub fn plan(path: &Path) -> Result<Plan, MigrateError> {
    let (file_version, steps) = checked(path)?;
    let mut plan = Plan {
        file_version,
        build_version: db::SCHEMA_VERSION,
        steps: steps.iter().map(|s| s.what).collect(),
        quarantine: None,
        blobs: BTreeMap::new(),
        undecodable: BTreeMap::new(),
    };
    let conn = if steps.is_empty() {
        db::open(path, Access::ReadOnly)?
    } else {
        db::open_older(path, Access::ReadOnly)?
    };
    if steps.iter().any(|s| s.from == 2) {
        plan.quarantine = quarantine_step::plan(path)?;
    }
    count_blobs(&conn, &mut plan)?;
    Ok(plan)
}

/// What a migration did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub steps: Vec<&'static str>,
    /// What the step to v3 did with a damaged quarantine table (BC-3976); `None` for a sound one.
    pub quarantine: Option<Damage>,
    /// Rows rewritten per blob kind.
    pub rewritten: BTreeMap<Blob, u64>,
    /// Rows whose blob does not decode, moved to quarantine, per blob kind (T4-F02).
    pub quarantined: BTreeMap<Blob, u64>,
    /// Rows left as they are: their ids per blob kind. Those whose blob does not decode and that have no quarantine
    /// origin (session summaries), and those of any kind that SQLite does not write again, because another of their
    /// columns holds a damaged value (BC-701, BC-3977); their older blob still decodes.
    pub skipped: BTreeMap<Blob, Vec<i64>>,
    /// Item 635 (BC-3931): rows whose blob does not decode and that a damaged key kept in their tables, not moved to
    /// quarantine ([`crate::damaged_key`]).
    pub left: crate::damaged_key::LeftRows,
}

/// The `job_state` mark of the blob rewrite (R2-F02): set when a rewrite pass reached the end of every table,
/// to [`versions_mark`] (the blob versions this build writes, not a time). A writer whose store holds this
/// build's mark skips the rewrite; a build that writes a newer blob version has another mark, so its writer
/// rewrites once.
pub const REWRITE_KEY: &str = "migrate/blob_versions";

/// The blob versions this build writes, one byte per kind of [`Blob::ALL`], as the value of [`REWRITE_KEY`].
pub fn versions_mark() -> i64 {
    Blob::ALL
        .iter()
        .fold(0i64, |mark, blob| (mark << 8) | i64::from(blob.current()))
}

/// True when the store's blobs may be older than this build's: the rewrite mark is missing or another
/// build's.
pub fn rewrite_needed(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(crate::jobs::mark(conn, REWRITE_KEY)?.is_none_or(|m| m.micros() != versions_mark()))
}

/// Where a blob rewrite stands: the kind of [`Blob::ALL`] it is at and the last row id it scanned in that kind's
/// table (`None`: none yet; the table is then read from its first row, whatever its id, BC-3320).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    kind: usize,
    last_id: Option<i64>,
}

impl Cursor {
    /// Before the first row of the first kind.
    pub const START: Cursor = Cursor {
        kind: 0,
        last_id: None,
    };
}

/// The `job_state` key holding the blob versions ([`versions_mark`]) the saved rewrite position leads to (freeze
/// review I2): a position saved by a build that writes other versions is not used.
pub const POSITION_TARGET_KEY: &str = "migrate/rewrite_target";

/// The `job_state` key of the last row id the rewrite scanned in `blob`'s table, `i64::MAX` once that table is
/// done (freeze review I2; keyed by table and column, so that the order of [`Blob::ALL`] does not matter), and
/// `i64::MIN` before its first row, as every build saves it. A row numbered `i64::MIN` scanned last is therefore
/// saved as the table's start: after a restart that one row is read again, and a rewrite of a blob already at this
/// build's version writes nothing (BC-3320).
fn position_key(blob: Blob) -> String {
    let (table, column) = blob.column();
    format!("{POSITION_PREFIX}{table}.{column}")
}

/// Where an unfinished rewrite towards this build's blob versions stopped (freeze review I2: a restart goes on
/// from the last committed batch instead of rescanning from the first row); [`Cursor::START`] without a saved
/// position or with one saved for other versions.
pub fn saved_cursor(conn: &Connection) -> rusqlite::Result<Cursor> {
    let target = crate::jobs::mark(conn, POSITION_TARGET_KEY)?;
    if target.map(Timestamp::micros) != Some(versions_mark()) {
        return Ok(Cursor::START);
    }
    for (kind, blob) in Blob::ALL.iter().enumerate() {
        match crate::jobs::mark(conn, &position_key(*blob))?.map(Timestamp::micros) {
            Some(i64::MAX) => continue,
            None | Some(i64::MIN) => {
                return Ok(Cursor {
                    kind,
                    last_id: None,
                });
            }
            Some(last_id) => {
                return Ok(Cursor {
                    kind,
                    last_id: Some(last_id),
                });
            }
        }
    }
    Ok(Cursor {
        kind: Blob::ALL.len(),
        last_id: None,
    })
}

/// Saves `cursor` (the tables before its kind done, its table scanned up to its last id) in one transaction, after
/// the batch it covers was committed; a crash between the two rescans that one batch, which rewrites nothing twice.
fn save_position(conn: &Connection, cursor: Cursor) -> rusqlite::Result<()> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| -> rusqlite::Result<()> {
        let target = crate::jobs::mark(conn, POSITION_TARGET_KEY)?.map(Timestamp::micros);
        if target != Some(versions_mark()) {
            clear_position(conn)?;
            crate::jobs::set_mark(
                conn,
                POSITION_TARGET_KEY,
                Timestamp::from_micros(versions_mark()),
            )?;
        }
        for (kind, blob) in Blob::ALL.iter().enumerate() {
            let at = match kind.cmp(&cursor.kind) {
                std::cmp::Ordering::Less => i64::MAX,
                std::cmp::Ordering::Equal => cursor.last_id.unwrap_or(i64::MIN),
                std::cmp::Ordering::Greater => break,
            };
            crate::jobs::set_mark(conn, &position_key(*blob), Timestamp::from_micros(at))?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => db::commit_or_roll_back(conn),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

const POSITION_PREFIX: &str = "migrate/rewrite_at/";

/// Removes the saved position (the rewrite is done, or a position of other versions is replaced).
fn clear_position(conn: &Connection) -> rusqlite::Result<()> {
    // Item 633 (BC-3745): a name longer than `MAX_MARK_NAME_READ` is left unread (a CASE evaluates in order).
    conn.execute(
        "DELETE FROM job_state WHERE CASE WHEN octet_length(name) > ?3 THEN 0 \
         ELSE name = ?1 OR substr(name, 1, length(?2)) = ?2 END",
        rusqlite::params![
            POSITION_TARGET_KEY,
            POSITION_PREFIX,
            crate::jobs::MAX_MARK_NAME_READ
        ],
    )?;
    Ok(())
}

/// What one rewrite pass may use (R2-F02): it stops after `rows` scanned rows or once `time` has passed,
/// whichever comes first, and always scans at least one row, so that every pass makes progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub rows: usize,
    pub time: Duration,
}

impl Budget {
    /// No limit: the whole rewrite in one call (`perfy-collector migrate`, no writer running).
    pub const UNLIMITED: Budget = Budget {
        rows: usize::MAX,
        time: Duration::MAX,
    };
}

/// Why a schema step failed.
enum StepError {
    /// Its own statements did.
    Work(DbError),
    /// Its transaction did: BEGIN, `user_version` or COMMIT, or SQLite had ended it.
    Transaction(DbError),
}

/// Runs `work`, one schema step from version `from`, in its own transaction with its `user_version`; an error leaves the
/// file as it was.
///
/// After some errors (a read error of the disk, a full disk) SQLite ends the transaction by itself, and each later
/// statement would commit on its own: the transaction must still be open after `work` and after `user_version`, whatever
/// `work` returned.
fn in_step<T>(
    conn: &Connection,
    from: i64,
    work: impl FnOnce() -> Result<T, DbError>,
) -> Result<T, StepError> {
    let of_transaction = |e: rusqlite::Error| StepError::Transaction(e.into());
    let still_open = || {
        if conn.is_autocommit() {
            return Err(of_transaction(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ABORT_ROLLBACK),
                Some("the transaction of the schema step ended before its commit".to_owned()),
            )));
        }
        Ok(())
    };
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(of_transaction)?;
    let result = work().map_err(StepError::Work).and_then(|done| {
        still_open()?;
        conn.pragma_update(None, "user_version", from.saturating_add(1))
            .map_err(of_transaction)?;
        failpoint::hit(FAILPOINT);
        still_open()?;
        Ok(done)
    });
    match result {
        Ok(done) => {
            db::commit_or_roll_back(conn).map_err(of_transaction)?;
            Ok(done)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Runs `step` on `conn`, the connection of the store at `path`. The step to v3 has a second way, in a transaction of
/// its own, on a quarantine table that its statements refuse ([`quarantine_step::replace`], what it did is returned);
/// an error of the first transaction, or of the disk, never leads there.
pub(crate) fn run_step(
    path: &Path,
    conn: &Connection,
    step: &SchemaStep,
) -> Result<Option<Damage>, DbError> {
    let done = match in_step(conn, step.from, || Ok((step.apply)(conn)?)) {
        Err(StepError::Work(DbError::Sqlite(e)))
            if step.from == 2 && quarantine_step::refuses(&e) =>
        {
            let unreadable = quarantine_step::is_corrupt(&e);
            in_step(conn, step.from, || {
                quarantine_step::replace(path, conn, unreadable)
            })
            .map(Some)
        }
        done => done.map(|()| None),
    };
    done.map_err(|e| {
        // The copy of a large table fills the log before it fails, and the connection leaves it on the disk when it
        // closes (`db::keep_logs_on_close`): folded, it holds nothing of the step, whose transaction was rolled back.
        let _ = db::fold_log(conn);
        match e {
            StepError::Work(e) | StepError::Transaction(e) => e,
        }
    })
}

/// What the schema steps did ([`migrate_schema`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SchemaReport {
    /// The steps applied, in order.
    pub steps: Vec<&'static str>,
    /// What the step to v3 did with a damaged quarantine table (BC-3976); `None` for a sound one.
    pub quarantine: Option<Damage>,
}

/// Runs only the schema steps of the database at `path` (R2-F02: what a host does at start, before the writer
/// opens the store); returns the steps applied. Each step runs in its own transaction with its `user_version`.
pub fn migrate_schema(path: &Path) -> Result<SchemaReport, MigrateError> {
    let (_, steps) = checked(path)?;
    let mut done = SchemaReport::default();
    if steps.is_empty() {
        return Ok(done);
    }
    // The steps run on a connection of the older schema (db::open refuses it).
    let conn = db::open_older(path, Access::ReadWrite)?;
    db::keep_logs_on_close(&conn)?;
    for step in steps {
        if let Some(damage) = run_step(path, &conn, step)? {
            done.quarantine = Some(damage);
        }
        done.steps.push(step.what);
    }
    db::fold_log(&conn)?;
    Ok(done)
}

/// Migrates the database at `path` to this build's format: the schema steps, then every older blob. No writer
/// may run on it. A second run does nothing.
pub fn migrate(path: &Path) -> Result<Report, MigrateError> {
    let schema = migrate_schema(path)?;
    let mut report = Report {
        steps: schema.steps,
        quarantine: schema.quarantine,
        ..Report::default()
    };
    let conn = db::open(path, Access::ReadWrite)?;
    db::keep_logs_on_close(&conn)?;
    let mut cursor = Cursor::START;
    while !rewrite_pass(&conn, &mut cursor, Budget::UNLIMITED, &mut report)? {}
    db::fold_log(&conn)?;
    Ok(report)
}

/// The numbers of the next rows of `table` after the row `after` (`None`: from the first row), at most `limit`, in
/// increasing order.
///
/// BC-3746: each number lies after `after`, and the caller goes on after the last one, so the scan of a table ends. The
/// numbers stored in a damaged file may be out of order: with one flipped bit, the search went back to the same rows
/// for ever when a batch ended at that row, or left out the rows up to a number far above the others. A number at or
/// before `after` is passed over here, and one more row than the limit is read, of which the largest number is left
/// for a later batch. A row that the search itself misses keeps its older blob, which every reader decodes.
fn next_ids(
    conn: &Connection,
    table: &str,
    after: Option<i64>,
    limit: usize,
) -> rusqlite::Result<Vec<i64>> {
    // A table not started is read without a bound: `id > i64::MIN` would leave out a row numbered `i64::MIN` (BC-3320).
    let bound = if after.is_some() { "WHERE id > ?1" } else { "" };
    let mut st = conn.prepare(&format!("SELECT id FROM {table} {bound} ORDER BY id"))?;
    let mut rows = match after {
        Some(after) => st.query([after])?,
        None => st.query([])?,
    };
    let mut ids = BTreeSet::new();
    while ids.len() <= limit
        && let Some(r) = rows.next()?
    {
        let id: i64 = r.get(0)?;
        if after.is_none_or(|a| id > a) {
            ids.insert(id);
        }
    }
    Ok(ids.into_iter().take(limit).collect())
}

/// One bounded pass of the blob rewrite on a connection of this build's schema (the writer's, in its
/// maintenance passes, R2-F02; or [`migrate`]'s): rewrites the older blobs from `cursor` on, within `budget`,
/// adding to `report`, and moves `cursor` past the rows it scanned. Returns true once every table is done: the
/// [`REWRITE_KEY`] mark is then set. A crash or an error leaves every committed batch; the rows of the batch in
/// progress keep their older blob, which a later pass rewrites.
pub fn rewrite_pass(
    conn: &Connection,
    cursor: &mut Cursor,
    budget: Budget,
    report: &mut Report,
) -> Result<bool, MigrateError> {
    let started = Instant::now();
    let mut search = quarantine::RecordSearch::default();
    let mut scanned = 0usize;
    while let Some(&blob) = Blob::ALL.get(cursor.kind) {
        if scanned > 0 && (scanned >= budget.rows || started.elapsed() >= budget.time) {
            return Ok(false);
        }
        let (table, column) = blob.column();
        let limit = BATCH.min(budget.rows.saturating_sub(scanned)).max(1);
        // The ids of the batch first, then one row at a time: its blob is read, written again and dropped before
        // the next one is read (P-F19 of the 0.2.4 audit: a batch of 256 process blocks held every blob and its
        // new encoding at once, 250 to 370 MB).
        let batch = next_ids(conn, table, cursor.last_id, limit)?;
        if batch.is_empty() {
            *cursor = Cursor {
                kind: cursor.kind.saturating_add(1),
                last_id: None,
            };
            save_position(conn, *cursor)?;
            continue;
        }
        let mut corrupt = Vec::new();
        let mut refused = Vec::new();
        let mut last = cursor.last_id;
        let mut rewritten = 0u64;
        // The batch's transaction, opened by its first change (a batch of current blobs writes nothing).
        let mut open = false;
        let walked = (|| -> Result<(), MigrateError> {
            let mut read = conn.prepare(&format!(
                "SELECT {} FROM {table} WHERE id = ?1",
                blob.value_sql()
            ))?;
            let mut write =
                conn.prepare(&format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2"))?;
            for id in &batch {
                // Item 518 (BC-3327): a blob longer than its kind's cap is refused unread: it does not decode. A row
                // that the search by its number does not find (`None`: a damaged number near it or its own) keeps its
                // older blob, which every reader decodes.
                let reencoded = match read.query_row([id], |r| blob.read(r)).optional()? {
                    None => Ok(None),
                    Some(Err(refused)) => Err(refused.to_string()),
                    Some(Ok(bytes)) => {
                        if let Some(version) =
                            blob.version_of(&bytes).filter(|v| *v > blob.newest())
                        {
                            return Err(MigrateError::NewerBlob {
                                blob,
                                row: *id,
                                version,
                            });
                        }
                        reencode(blob, &bytes)
                    }
                };
                match reencoded {
                    Ok(Some(new)) => {
                        if !open {
                            conn.execute_batch("BEGIN IMMEDIATE")?;
                            open = true;
                        }
                        match write.execute((new, id)) {
                            Ok(_) => rewritten = rewritten.saturating_add(1),
                            // BC-3977: an UPDATE of a STRICT table checks the type of every column of the row, so a
                            // value damaged in another column refuses it, before anything is written.
                            Err(e)
                                if e.sqlite_error_code()
                                    == Some(rusqlite::ErrorCode::ConstraintViolation) =>
                            {
                                refused.push(*id);
                            }
                            Err(e) => return Err(e.into()),
                        }
                    }
                    Ok(None) => {}
                    // T4-F02: one undecodable row must not stop the rewrite of every later row for good.
                    Err(why) => corrupt.push((*id, why)),
                }
                last = Some(*id);
                scanned = scanned.saturating_add(1);
                // One decode can take a tenth of a second (a 4 h process block): the time is checked per row.
                if started.elapsed() >= budget.time {
                    break;
                }
            }
            if open {
                failpoint::hit(FAILPOINT);
            }
            Ok(())
        })();
        // A blob newer than this build, or an error: nothing of the batch is written.
        match walked {
            Ok(()) if open => db::commit_or_roll_back(conn)?,
            Ok(()) => {}
            Err(e) => {
                if open {
                    let _ = conn.execute_batch("ROLLBACK");
                }
                return Err(e);
            }
        }
        if rewritten > 0 {
            *report.rewritten.entry(blob).or_default() += rewritten;
        }
        if !refused.is_empty() {
            report.skipped.entry(blob).or_default().extend(refused);
        }
        for (id, why) in corrupt {
            match blob.origin() {
                Some((origin, time)) => {
                    // Item 635 (BC-3804): a time that is not an integer (only a damaged file holds one) is taken
                    // as `typed::time_of` takes it, else 0; read with `get::<i64>`, it failed the pass at every
                    // start.
                    let ts = conn
                        .query_row(
                            &format!("SELECT {time} FROM {table} WHERE id = ?1"),
                            [id],
                            |r| crate::typed::integer_at(r, 0),
                        )?
                        .unwrap_or(0);
                    let row = CorruptRow {
                        origin,
                        id,
                        ts: Timestamp::from_micros(ts),
                        reason: format!("migration: {why}"),
                    };
                    match quarantine::move_row_within(conn, &row, &mut search)? {
                        quarantine::Moved::To(_) => {
                            *report.quarantined.entry(blob).or_default() += 1;
                        }
                        quarantine::Moved::Gone => {}
                        quarantine::Moved::Left(why) => report.left.add(why, origin.table(), id),
                    }
                }
                None => report.skipped.entry(blob).or_default().push(id),
            }
        }
        cursor.last_id = last;
        save_position(conn, *cursor)?;
    }
    crate::jobs::set_mark(conn, REWRITE_KEY, Timestamp::from_micros(versions_mark()))?;
    clear_position(conn)?;
    Ok(true)
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
pub(crate) mod tests;
