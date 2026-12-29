//! The SQLite database: opening with hardened settings, and schema version 3: the objects of version 1 (the format
//! frozen at M2c; they are those of the development schema v0, which `migrate` moves to v1), since G-01 the
//! `system_event` table ([`V2_OBJECTS`], added by the migration step from v1 to v2), and since item 529 the group,
//! series and block end of a raw row moved to quarantine ([`V3_COLUMNS`], added by the step from v2 to v3).
//!
//! Only the collector opens the database, which lives in its admin-only data folder. Connections use
//! explicit open flags (no URI filenames, no shared cache, no mutex: one connection per thread) and are then
//! locked down: DEFENSIVE on, schema not trusted, no ATTACH that creates or writes files, no triggers or
//! views (the schema has none), no writable schema, foreign keys on, cell-size checks on, temporary data in
//! memory, no memory-mapped I/O, bounded page caches (2,000 KiB for the writer, 512 KiB per reader) and an
//! explicit busy timeout. Every setting is read back. A file is accepted only if its
//! `application_id` is Perfy's and its schema is exactly the one below; anything else is refused unchanged. SQLite's
//! planner statistics are the one exception (item 632, [`PLANNER_STATISTICS`]): a writing open of a Perfy file whose
//! schema is otherwise exact removes them (it keeps them in a file that `PRAGMA quick_check` finds damaged), and a
//! read-only open refuses a file that holds them.

use perfy_model::units::Unit;
use rusqlite::config::DbConfig;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use std::fmt;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

/// `PRAGMA application_id` of a Perfy database: "PRFY".
pub const APPLICATION_ID: i64 = 0x5052_4659;
/// `PRAGMA user_version`: 0 during development, 1 since the format freeze (M2c), 2 since the System-log events
/// (G-01, item 409), 3 since the quarantine keeps the group, series and block end of a raw row (item 529).
pub const SCHEMA_VERSION: i64 = 3;
/// The writer waits at most this long for a lock held by a reader's checkpoint.
pub const BUSY_TIMEOUT: Duration = Duration::from_millis(1000);
/// Page cache of the writer's connection, KiB (SQLite's default, set explicitly; V5, docs/dev/overhead.md).
pub const WRITER_CACHE_KIB: i64 = 2_000;
/// Page cache of a read-only connection, KiB. A query's connection lives for one request and reads most pages
/// once; 512 KiB keeps the B-tree pages it revisits (measured: the same query time as with 2,000 KiB, 1 MB
/// less per running query).
pub const READER_CACHE_KIB: i64 = 512;
/// `PRAGMA journal_size_limit` of a writing connection, bytes (storage.md §2: 64 MiB, the soak test's bound on the
/// log): when the log restarts after a checkpoint, SQLite truncates the `-wal` file to this size. Without it the file
/// keeps the largest size it ever reached, for example after reads that overlapped long enough to starve the
/// checkpoints (R476-B6).
pub const JOURNAL_SIZE_LIMIT: i64 = 64 * 1024 * 1024;

/// The objects of schema version 1, those of version 0 unchanged. STRICT tables, blobs only in rowid tables,
/// timestamps in microseconds UTC. Version 2 adds [`V2_OBJECTS`].
const SCHEMA_V1: &str = "
CREATE TABLE unit (
    id INTEGER PRIMARY KEY,
    symbol TEXT NOT NULL UNIQUE
) STRICT;
CREATE TABLE metric (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    unit INTEGER NOT NULL REFERENCES unit (id),
    kind INTEGER NOT NULL CHECK (kind IN (1, 2, 3)),
    hot_threshold REAL,
    histogram_edges BLOB
) STRICT;
CREATE TABLE entity (
    id INTEGER PRIMARY KEY,
    stable_key TEXT NOT NULL UNIQUE,
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL
) STRICT;
CREATE TABLE sample_group (
    id INTEGER PRIMARY KEY CHECK (id BETWEEN 0 AND 65535),
    name TEXT NOT NULL UNIQUE,
    period_us INTEGER NOT NULL CHECK (period_us > 0)
) STRICT;
CREATE TABLE series (
    id INTEGER PRIMARY KEY CHECK (id BETWEEN 0 AND 4294967295),
    metric INTEGER NOT NULL REFERENCES metric (id),
    entity INTEGER NOT NULL REFERENCES entity (id),
    source TEXT NOT NULL,
    sample_group INTEGER NOT NULL REFERENCES sample_group (id),
    scale REAL NOT NULL CHECK (scale > 0),
    counter_bits INTEGER CHECK (counter_bits BETWEEN 1 AND 64),
    first_ts INTEGER,
    last_ts INTEGER,
    UNIQUE (metric, entity, source)
) STRICT;
CREATE TABLE stage (
    id INTEGER PRIMARY KEY,
    t0 INTEGER NOT NULL,
    t1 INTEGER NOT NULL CHECK (t1 >= t0),
    data BLOB NOT NULL
) STRICT;
CREATE TABLE raw_ticks (
    id INTEGER PRIMARY KEY,
    sample_group INTEGER NOT NULL REFERENCES sample_group (id),
    block_start INTEGER NOT NULL,
    tick_count INTEGER NOT NULL CHECK (tick_count >= 0),
    data BLOB NOT NULL,
    UNIQUE (sample_group, block_start)
) STRICT;
CREATE TABLE raw_chunk (
    id INTEGER PRIMARY KEY,
    series INTEGER NOT NULL REFERENCES series (id),
    block_start INTEGER NOT NULL,
    valid_count INTEGER NOT NULL CHECK (valid_count >= 0),
    min_value INTEGER,
    max_value INTEGER,
    data BLOB NOT NULL,
    UNIQUE (series, block_start)
) STRICT;
CREATE TABLE rollup (
    id INTEGER PRIMARY KEY,
    level INTEGER NOT NULL CHECK (level IN (60, 3600)),
    series INTEGER NOT NULL REFERENCES series (id),
    day INTEGER NOT NULL,
    data BLOB NOT NULL,
    UNIQUE (level, series, day)
) STRICT;
CREATE TABLE session (
    id INTEGER PRIMARY KEY,
    boot INTEGER NOT NULL,
    start_ts INTEGER NOT NULL,
    end_ts INTEGER,
    clean_shutdown INTEGER NOT NULL DEFAULT 0 CHECK (clean_shutdown IN (0, 1))
) STRICT;
CREATE TABLE event (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    kind INTEGER NOT NULL,
    entity INTEGER REFERENCES entity (id),
    data BLOB
) STRICT;
CREATE INDEX event_ts ON event (ts);
CREATE TABLE inventory_snapshot (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    data BLOB NOT NULL
) STRICT;
CREATE TABLE job_state (
    name TEXT PRIMARY KEY,
    done_until INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE TABLE quarantine (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    origin TEXT NOT NULL CHECK (origin IN ('stage', 'raw_ticks', 'raw_chunk', 'rollup', 'proc_block')),
    origin_id INTEGER NOT NULL,
    reason TEXT NOT NULL,
    data BLOB NOT NULL
) STRICT;
CREATE TABLE proc_image (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
) STRICT;
CREATE TABLE proc_instance (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    pid INTEGER NOT NULL CHECK (pid >= 0),
    create_time INTEGER NOT NULL,
    image INTEGER NOT NULL REFERENCES proc_image (id),
    parent_pid INTEGER NOT NULL CHECK (parent_pid >= 0),
    parent INTEGER REFERENCES proc_instance (id) ON DELETE SET NULL,
    first_ts INTEGER NOT NULL,
    last_ts INTEGER NOT NULL CHECK (last_ts >= first_ts),
    UNIQUE (pid, create_time)
) STRICT;
CREATE INDEX proc_instance_parent_pid ON proc_instance (parent_pid);
CREATE INDEX proc_instance_parent ON proc_instance (parent);
CREATE INDEX proc_instance_image ON proc_instance (image);
CREATE TABLE proc_block (
    id INTEGER PRIMARY KEY,
    sample_group INTEGER NOT NULL REFERENCES sample_group (id),
    block_start INTEGER NOT NULL,
    tick_count INTEGER NOT NULL CHECK (tick_count >= 0),
    row_count INTEGER NOT NULL CHECK (row_count >= 0),
    data BLOB NOT NULL,
    UNIQUE (sample_group, block_start)
) STRICT;
CREATE TABLE proc_day (
    day INTEGER NOT NULL,
    image INTEGER NOT NULL REFERENCES proc_image (id),
    instances INTEGER NOT NULL CHECK (instances > 0),
    rows INTEGER NOT NULL CHECK (rows > 0),
    cpu_time INTEGER NOT NULL CHECK (cpu_time >= 0),
    cpu_time_max INTEGER NOT NULL CHECK (cpu_time_max >= 0),
    private_max INTEGER NOT NULL CHECK (private_max >= 0),
    working_set_max INTEGER NOT NULL CHECK (working_set_max >= 0),
    io_bytes INTEGER NOT NULL CHECK (io_bytes >= 0),
    PRIMARY KEY (day, image)
) STRICT, WITHOUT ROWID;
CREATE TABLE episode (
    id INTEGER PRIMARY KEY,
    resource INTEGER NOT NULL CHECK (resource BETWEEN 0 AND 255),
    entity TEXT NOT NULL,
    start_ts INTEGER NOT NULL,
    end_ts INTEGER NOT NULL CHECK (end_ts > start_ts),
    sustained INTEGER NOT NULL CHECK (sustained IN (0, 1)),
    tags INTEGER NOT NULL CHECK (tags >= 0),
    confidence REAL NOT NULL CHECK (confidence BETWEEN 0 AND 1),
    workload INTEGER CHECK (workload BETWEEN 0 AND 255),
    version INTEGER NOT NULL CHECK (version >= 0),
    top BLOB NOT NULL
) STRICT;
CREATE INDEX episode_end ON episode (end_ts);
CREATE TABLE workload_session (
    id INTEGER PRIMARY KEY,
    workload INTEGER NOT NULL CHECK (workload BETWEEN 1 AND 255),
    start_ts INTEGER NOT NULL,
    end_ts INTEGER NOT NULL CHECK (end_ts > start_ts),
    seconds INTEGER NOT NULL CHECK (seconds > 0),
    version INTEGER NOT NULL CHECK (version >= 0),
    summary BLOB NOT NULL
) STRICT;
CREATE INDEX workload_session_end ON workload_session (end_ts);
CREATE TABLE label_rollup (
    id INTEGER PRIMARY KEY,
    level INTEGER NOT NULL CHECK (level IN (60, 3600)),
    day INTEGER NOT NULL,
    data BLOB NOT NULL,
    UNIQUE (level, day)
) STRICT;
";

/// The objects schema version 2 adds to version 1 (G-01, item 409): the System-log events the collector read
/// ([`crate::system_event`]), one row per event: its time created (µs UTC), its kind
/// (`perfy_model::syslog::SystemEvent` code, append-only) and its record ID. The unique key keeps an event read twice
/// once, and orders the rows by time for the window reads and the retention; a log cleared since gives its records
/// new times, so an ID used again is another event. The migration step from v1 to v2 runs this text
/// (`crate::migrate`).
pub(crate) const V2_OBJECTS: &str = "
CREATE TABLE system_event (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    kind INTEGER NOT NULL CHECK (kind BETWEEN 1 AND 255),
    record INTEGER NOT NULL CHECK (record >= 0),
    UNIQUE (ts, kind, record)
) STRICT;
";

/// The columns schema version 3 adds to the `quarantine` table (item 529), NULL in the rows moved before and in those of
/// the other origins: for a row of `raw_chunk` or `raw_ticks`, its sample group, its series (a chunk only) and the end
/// of its block (µs UTC, exclusive: `relabel::block_end` at the move, before a compaction merges the blocks around it),
/// so that a reader of the series tells the seconds of a raw row moved to quarantine, whose samples are unknown, from
/// seconds without a sample (`quarantine::raw_blocks_of`). A new database adds them with the same statements as the
/// migration step from v2 to v3 (`crate::migrate`), so that both hold the same table text: SQLite writes an added
/// column into the stored `CREATE TABLE` text its own way. No constraint: the move copies what the row holds.
pub(crate) const V3_COLUMNS: &str = "
ALTER TABLE quarantine ADD COLUMN sample_group INTEGER;
ALTER TABLE quarantine ADD COLUMN series INTEGER;
ALTER TABLE quarantine ADD COLUMN block_end INTEGER;
";

/// The SQL that creates the objects of schema `version` (0 to [`SCHEMA_VERSION`]) in an empty database, in order;
/// `None` for another version.
fn schema_texts(version: i64) -> Option<&'static [&'static str]> {
    match version {
        0 | 1 => Some(&[SCHEMA_V1]),
        2 => Some(&[SCHEMA_V1, V2_OBJECTS]),
        3 => Some(&[SCHEMA_V1, V2_OBJECTS, V3_COLUMNS]),
        _ => None,
    }
}

/// How a connection may use the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The single writer: creates the database and its schema if the file is new.
    ReadWrite,
    /// Readers (queries): read-only flags and `query_only`.
    ReadOnly,
}

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    /// The file is not a Perfy database (its application id).
    ForeignDatabase(i64),
    /// A Perfy database of another schema version.
    UnsupportedVersion(i64),
    /// The schema differs from this build's schema (named object).
    SchemaMismatch(String),
    /// A hardening setting did not take effect.
    SettingNotApplied(&'static str),
    /// Item 632: a read-only open of a file that holds SQLite's planner statistics (the named table), which change
    /// the plans of the store's statements; only a writing open removes them.
    PlannerStatistics(&'static str),
    /// Item 632 (review plannerstats-4): the file holds SQLite's planner statistics (`table`) and `PRAGMA quick_check`
    /// finds it damaged (`check`, its first message, at most [`CHECK_MESSAGE_MAX`] bytes): a writing open keeps them
    /// rather than freeing pages in the file, and a read-only open refuses the file.
    DamagedStatistics {
        table: &'static str,
        check: String,
    },
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DbError::Sqlite(e) => write!(f, "SQLite: {e}"),
            DbError::ForeignDatabase(id) => {
                write!(f, "not a Perfy database (application id {id:#x})")
            }
            DbError::UnsupportedVersion(v) => write!(f, "unsupported schema version {v}"),
            DbError::SchemaMismatch(name) => write!(f, "schema differs from this build at {name}"),
            DbError::SettingNotApplied(name) => write!(f, "SQLite setting not applied: {name}"),
            DbError::PlannerStatistics(name) => write!(
                f,
                "the file holds SQLite planner statistics ({name}); the running Perfy service will try to remove them \
                 from its store within about a minute, or an hour after a failed try; they change how the store's \
                 queries search it; the service's log (%ProgramData%\\Perfy\\logs) says why a try failed; a service that \
                 is not running will try the next time it starts; when PRAGMA quick_check finds the file damaged, the \
                 service keeps them, goes on recording, and writes the check's first message and what to do to its \
                 log; to read a damaged store again, {STORE_STEPS}"
            ),
            DbError::DamagedStatistics { table, check } => write!(
                f,
                "{STORE_STEPS}; the file is damaged and holds SQLite planner statistics ({table}), which change how the \
                 store's queries search it: the Perfy service (perfy-collector) keeps them and goes on recording; its \
                 log (%ProgramData%\\Perfy\\logs) gives the commands; PRAGMA quick_check: \"{check}\""
            ),
        }
    }
}

impl DbError {
    /// The SQLite error it wraps (`None`: another error). Every variant is named, so that a new one that wraps a
    /// SQLite error is classified too (BC-2987).
    pub fn sqlite(&self) -> Option<&rusqlite::Error> {
        match self {
            DbError::Sqlite(e) => Some(e),
            DbError::ForeignDatabase(_)
            | DbError::UnsupportedVersion(_)
            | DbError::SchemaMismatch(_)
            | DbError::SettingNotApplied(_)
            | DbError::PlannerStatistics(_)
            | DbError::DamagedStatistics { .. } => None,
        }
    }
}

/// Whether `e` is SQLITE_FULL: the disk or the database is full.
pub fn is_full(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(e: rusqlite::Error) -> Self {
        DbError::Sqlite(e)
    }
}

/// Opens the database at `path` with the hardened settings, creating it if `access` is `ReadWrite` and
/// the file does not exist yet.
pub fn open(path: &Path, access: Access) -> Result<Connection, DbError> {
    let flags = match access {
        Access::ReadWrite => {
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
        }
        Access::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    };
    let mut conn = connect(path, flags)?;
    match access {
        Access::ReadWrite => {
            if is_new(&conn)? {
                create(&conn)?;
            }
            let found = check(&conn)?;
            if found.is_empty() {
                // Statistics an earlier writer of this process kept are gone: nothing to remember for this
                // connection ([`KeptStatistics::version`] is that of the connection that checked).
                note_kept(&conn, None);
            } else {
                conn = match remove_statistics(conn, path, flags, SCHEMA_VERSION)? {
                    Removal::Dropped(conn) => {
                        refuse_statistics(&conn, &check(&conn)?)?;
                        conn
                    }
                    Removal::Kept(conn) => conn,
                };
            }
            conn.pragma_update(None, "journal_mode", "WAL")?;
            conn.pragma_update(None, "synchronous", "FULL")?;
            conn.pragma_update(None, "cache_size", -WRITER_CACHE_KIB)?;
            expect_pragma(
                &conn,
                "cache_size",
                &(-WRITER_CACHE_KIB).to_string(),
                "writer cache_size",
            )?;
            expect_pragma(&conn, "journal_mode", "wal", "journal_mode=WAL")?;
            expect_pragma(&conn, "synchronous", "2", "synchronous=FULL")?;
            limit_log(&conn)?;
        }
        Access::ReadOnly => {
            conn.pragma_update(None, "query_only", true)?;
            expect_pragma(&conn, "query_only", "1", "query_only")?;
            conn.pragma_update(None, "cache_size", -READER_CACHE_KIB)?;
            expect_pragma(
                &conn,
                "cache_size",
                &(-READER_CACHE_KIB).to_string(),
                "reader cache_size",
            )?;
            refuse_statistics(&conn, &check(&conn)?)?;
        }
    }
    Ok(conn)
}

/// A connection to `path` with `flags` and the lockdown of [`harden`].
fn connect(path: &Path, flags: OpenFlags) -> Result<Connection, DbError> {
    let conn = Connection::open_with_flags(path, flags)?;
    harden(&conn)?;
    Ok(conn)
}

/// SQLite's planner statistics tables, each with the SQL text its `ANALYZE` stores when it creates it: `ANALYZE` and
/// `PRAGMA optimize` write `sqlite_stat1` and, in this build (STAT4), `sqlite_stat4` (`openStatTable` in the bundled
/// `sqlite3.c`, `CREATE TABLE %Q.%s(%s)` with the columns `tbl,idx,stat` and `tbl,idx,neq,nlt,ndlt,sample`; SQLite
/// stores the text without the schema name). SQLite loads them with the schema, on every connection, read-only ones
/// included, and plans each statement with them.
///
/// Item 632 (BC-3800): the store never writes them, and the costs the documents state for its statements assume the
/// plans SQLite chooses without them (each statement's index, in its order). A `sqlite_stat1` row that marks
/// `episode_end` as `unordered` turned each batch search of the relabel's delete into a scan and a sort of the whole
/// table, (rows / 4,096) scans in one transaction on the writer thread, and other rows can move any statement to
/// another index or to a scan. A writing open therefore removes them ([`remove_statistics`]) once the rest of the
/// schema is found exact, and a read-only open, which cannot remove them, refuses the file
/// ([`DbError::PlannerStatistics`]); the service's writer opens the store before its readers, so they meet only
/// statistics written while the service runs, which the writer thread's next maintenance pass removes
/// ([`remove_new_statistics`]). Only the tables [`planner_statistics`] accepts count.
///
/// Review plannerstats-1 and plannerstats-2 (BC-3808): `sqlite_stat2` and `sqlite_stat3`, older forms that this SQLite
/// neither writes nor reads, are no longer listed, so a table under those names is a foreign object (refused as a
/// schema mismatch, the file unchanged) as any other: they do not change a plan, and only an old SQLite tool writes
/// them.
pub const PLANNER_STATISTICS: [(&str, &str); 2] = [
    ("sqlite_stat1", "CREATE TABLE sqlite_stat1(tbl,idx,stat)"),
    (
        "sqlite_stat4",
        "CREATE TABLE sqlite_stat4(tbl,idx,neq,nlt,ndlt,sample)",
    ),
];

/// The longest first message of `PRAGMA quick_check` kept and shown ([`DbError::DamagedStatistics`]), bytes. SQLite
/// writes the message (page numbers and the names of the schema's objects); the cap bounds what a refusal carries
/// whatever the file holds.
pub const CHECK_MESSAGE_MAX: usize = 240;

/// What an administrator does to read a store whose planner statistics the service keeps (the file damaged): the
/// steps of [`DbError::PlannerStatistics`] and [`DbError::DamagedStatistics`].
///
/// Review 632-text-2 (BC-3944): SQLite pairs a `perfy.db-wal` with whatever file is named `perfy.db`, so the log and
/// the shared-memory file a stopped service may leave go out with the damaged file: a backup put next to them got the
/// old log's frames at the next open ("database disk image is malformed" in the review's run, SQLite 3.50.4), and a new
/// store made SQLite delete the log of the file moved out. A backup is copied in, not moved, so that it takes the
/// folder's permissions, and under the name perfy.db: Perfy ignores one of another name and creates an empty store
/// (security review 632e-steps-2). In a terminal opened as administrator, not in File Explorer, whose "Continue" at the
/// access prompt adds an entry to the folder's permissions: the service compares them exactly at start and then refuses
/// to start (632e-steps-1). The folder is the refused file's own: an administrator command prints the same steps for a
/// copy of a store, and the service's folder named there sent the reader to the live store (632e-steps-2). The commands
/// are in the log line ([`store_commands`]).
///
/// Review 632-text-1 (BC-3945): the window shows a refusal after "the service cannot answer now: the store
/// <data>\perfy.db cannot be read: " within 256 bytes (the wire's cap, then the window's), so the steps come first in
/// [`DbError::DamagedStatistics`] and fit with that prefix up to "start Perfy".
const STORE_STEPS: &str = "in a terminal opened as administrator (not File Explorer), stop Perfy, move perfy.db, \
     perfy.db-wal and perfy.db-shm out of its folder, copy any backup in as perfy.db, start Perfy (with no backup, \
     Perfy will create a new, empty store)";

/// The commands of [`STORE_STEPS`] for the log line of the store at `path` (storage.md section 2 gives the same ones), as
/// one script block that stops at the first step that fails.
///
/// Security reviews 632f-steps-1 and 632f-steps-2: the service starts again only when the three files were moved out
/// together (when one does not move, those already moved go back), since a `perfy.db` without its log lacks the commits
/// that only the log holds. The files go to a new folder that only administrators and the system can open: for the
/// service's store in `$env:ProgramData\Perfy`, whose entries for others do not pass on, and of which the service checks
/// the folder itself, `data` and `logs` alone at start (`programdata::verify`), as the setup does. In a folder under the
/// drive's root, every signed-in user could replace the files. An existing folder of that name stops the commands.
///
/// Only the service's store names the service and its folder, as `$env:ProgramData\Perfy`: the log's redaction replaces
/// the folder's own path with `<data>`. The accounts are given by SID, whose names depend on the Windows language.
pub(crate) fn store_commands(path: &str) -> String {
    let service = path
        .to_ascii_lowercase()
        .ends_with(r"\programdata\perfy\data\perfy.db");
    let (stop, folder, parent, start) = if service {
        (
            "Stop-Service Perfy; ",
            r#""$env:ProgramData\Perfy\data""#,
            r"$env:ProgramData\Perfy",
            "; Start-Service Perfy",
        )
    } else {
        ("", "'<the folder of this perfy.db>'", "$d", "")
    };
    format!(
        "& {{ $ErrorActionPreference = 'Stop'; {stop}$d = {folder}; \
         $to = \"{parent}\\damaged-$(Get-Date -Format yyyyMMdd-HHmmss)\"; \
         $null = New-Item -ItemType Directory $to; \
         $null = icacls $to /inheritance:r /grant '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F'; \
         if ($LASTEXITCODE) {{ throw 'icacls failed' }}; \
         $f = 'perfy.db', 'perfy.db-wal', 'perfy.db-shm' | where {{ Test-Path \"$d\\$_\" }}; \
         try {{ $f | foreach {{ Move-Item \"$d\\$_\" $to }} }} \
         catch {{ $f | where {{ Test-Path \"$to\\$_\" }} | foreach {{ Move-Item \"$to\\$_\" $d }}; throw }}; \
         Copy-Item '<backup file>' \"$d\\perfy.db\"{start} }}"
    )
}

/// The most store files whose kept statistics this process remembers ([`kept_statistics`]): a process opens one
/// store for writing (the service, the console host); tests open many, each in its own process under nextest.
pub const KEPT_STORES_MAX: usize = 8;

/// Item 632 (review plannerstats-4, BC-3934): the store files of this process whose planner statistics a writing
/// open or the writer's removal kept, each with the reason ([`KeptWhy`]), keyed by the full path SQLite gives the file
/// (`Connection::path`, the same for every connection to it). A read-only open of a damaged one in the same process
/// (each pipe read of the service) refuses it with the check's message ([`DbError::DamagedStatistics`]) rather than with the promise of a removal that the
/// writer will not make. At most [`KEPT_STORES_MAX`] entries, the oldest dropped first.
static KEPT: Mutex<Vec<(String, KeptStatistics)>> = Mutex::new(Vec::new());

/// Why planner statistics stay in a file ([`KeptStatistics`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptWhy {
    /// `PRAGMA quick_check` found the file damaged: the first table kept, and the check's first message, at most
    /// [`CHECK_MESSAGE_MAX`] bytes.
    Damaged { table: &'static str, check: String },
    /// The writing open's removal failed with this SQLite error, and the writer thread tries again (security review
    /// 632e-lasting-1: the open dropped the error, which nothing reported); `brief`: [`is_brief`].
    NotRemoved { error: String, brief: bool },
}

/// Planner statistics kept in a file ([`kept_statistics`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptStatistics {
    pub why: KeptWhy,
    /// `PRAGMA data_version` of the writing open's connection, read inside the transaction of that check (`None`: the
    /// check ran on another connection, the writer's removal at run time, whose version the writer thread reads).
    ///
    /// Review 632-memory-2 (BC-3946): the writer thread read it when it started, after the rest of the host's start
    /// (the writer's resume, the pipe, the providers), so a commit by another program in between was taken as checked
    /// already and no pass checked the file again until a later commit.
    pub version: Option<i64>,
}

/// Records (`Some`) or forgets (`None`) the kept statistics of `conn`'s file.
fn note_kept(conn: &Connection, kept: Option<KeptStatistics>) {
    let Some(path) = conn.path().filter(|p| !p.is_empty()) else {
        return;
    };
    let mut stores = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    stores.retain(|(stored, _)| stored != path);
    if let Some(kept) = kept {
        stores.push((path.to_owned(), kept));
        while stores.len() > KEPT_STORES_MAX {
            stores.remove(0);
        }
    }
}

/// The planner statistics of `conn`'s file that a writing open or the writer's removal in this process kept
/// ([`KEPT`]).
pub fn kept_statistics(conn: &Connection) -> Option<KeptStatistics> {
    let path = conn.path().filter(|p| !p.is_empty())?;
    KEPT.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|(stored, _)| stored == path)
        .map(|(_, kept)| kept.clone())
}

/// `PRAGMA data_version` of `conn`: it changes when another connection commits a change to the file, never for the
/// connection's own commits.
pub fn data_version(conn: &Connection) -> Result<i64, DbError> {
    Ok(conn.pragma_query_value(None, "data_version", |r| r.get(0))?)
}

/// Whether the removal of planner statistics tries again after `e` ([`is_brief`]: at its next pass; otherwise with a
/// back-off, `writer_thread`) rather than remembering it as a refusal (review plannerstats-3): every SQLite error (a lock held by another connection, a full disk, an I/O error,
/// a file that cannot be opened for writing, a `PRAGMA quick_check` that could not read a page, [`check_verdict`]).
/// Only a check that completed is remembered: the damage `PRAGMA quick_check` reports
/// ([`DbError::DamagedStatistics`]) and the refusals of the schema check (a foreign object, another version).
///
/// Review 632-memory-1 (BC-3933): only a lock and a full disk were tried again, so a page read that failed once during
/// the check was remembered as damage until another program committed to the file (for the whole run at a writing
/// open), every read of the store was refused meanwhile with the steps for a damaged file, and an I/O error on the
/// `DROP` or the `COMMIT` after a sound check left the readers promised a removal that no pass made. An error that
/// lasts (a disk that fails to read the same page) is reported and repeats the check at most once an hour in the end
/// (security review 632e-lasting-1).
pub fn is_transient(e: &DbError) -> bool {
    e.sqlite().is_some()
}

/// Whether `e` usually ends within a pass or two (a lock held by another connection, a full disk): it is tried again at
/// each pass, and reported from its second pass in a row on.
pub(crate) fn is_brief(e: &DbError) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked, DiskFull};
    e.sqlite()
        .and_then(rusqlite::Error::sqlite_error_code)
        .is_some_and(|code| matches!(code, DatabaseBusy | DatabaseLocked | DiskFull))
}

/// Whether a `PRAGMA quick_check` answer says that the check could not read a page (the bundled `sqlite3.c`), so that
/// it did not complete and says nothing of the file's damage: `checkTreePage`'s "unable to get the page. error
/// code=N" with an I/O or out-of-memory code (`N & 0xff` is SQLITE_IOERR or SQLITE_NOMEM; SQLITE_CORRUPT is damage),
/// and `checkList`'s "failed to get page N" (the page number passed `checkRef`, so the read itself failed).
/// `checkPtrmap`'s "Failed to read ptrmap key=N" carries no code: it is damage when the key N is itself a pointer-map
/// page (a statistics table planted on page 2), which are page 2 and every (page size / 5 + 1) pages after it. For
/// another key the pointer-map page did not read, or holds an entry of no known type (security review 632e-ptrmap-1: one
/// failed read was remembered as damage): the check does not tell these apart, so it is tried again, with the back-off
/// and the report of a failed read.
fn check_unread(answer: &str, page_size: i64) -> bool {
    let number_after = |label: &str| {
        let at = answer.find(label)?;
        let digits: String = answer
            .get(at.saturating_add(label.len())..)?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse::<i64>().ok()
    };
    let unread_code = |code: i64| {
        [rusqlite::ffi::SQLITE_IOERR, rusqlite::ffi::SQLITE_NOMEM]
            .into_iter()
            .any(|unread| code & 0xff == i64::from(unread))
    };
    let maps_every = (page_size.max(0) / 5).saturating_add(1);
    number_after("unable to get the page. error code=").is_some_and(unread_code)
        || answer.contains("failed to get page")
        || number_after("Failed to read ptrmap key=")
            .is_some_and(|key| key < 2 || (key - 2) % maps_every != 0)
}

/// The damage `PRAGMA quick_check(1)` reports of a file with pages of `page_size` bytes (`answer`, its first row or the
/// statement's error): `Ok(None)` when the
/// file is sound, `Ok(Some(message))` when a completed check found damage, and a SQLite error ([`is_transient`]) when
/// the statement failed or the check could not read a page ([`check_unread`]; review 632-memory-1, BC-3933): SQLite
/// reports a page it cannot read inside the answer ("Tree 5 page 7: unable to get the page. error code=266") and
/// completes the statement, and that answer was taken as damage.
fn check_verdict(
    answer: Result<String, rusqlite::Error>,
    page_size: i64,
) -> Result<Option<String>, DbError> {
    let answer = answer?;
    if answer == "ok" {
        return Ok(None);
    }
    if check_unread(&answer, page_size) {
        return Err(DbError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
            Some(format!(
                "PRAGMA quick_check could not read the file: {}",
                capped(&answer)
            )),
        )));
    }
    Ok(Some(answer))
}

/// `text` cut at [`CHECK_MESSAGE_MAX`] bytes, on a character boundary.
fn capped(text: &str) -> String {
    let mut end = text.len().min(CHECK_MESSAGE_MAX);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// One row of `sqlite_schema` ([`schema_rows`]): type, name, table name, root page (`None`: not an integer) and SQL
/// text (`None`: NULL).
type SchemaRow = (String, String, String, Option<i64>, Option<String>);

/// The planner statistics tables of the file ([`PLANNER_STATISTICS`]).
///
/// Item 632 (BC-3808): a table under such a name counts as planner statistics, which a writing open drops, only when
/// the drop removes its row and frees its own pages and nothing else: its row's type is `table`, its name and table
/// name equal the lowercase name exactly, its SQL text equals byte for byte the text `ANALYZE` stores, it is the only
/// row of `sqlite_schema` that names it (no index or trigger on it, no automatic index named after it), and its root
/// page is above 1 and the root page of no other row. Anything else under those names stays among the objects
/// compared, so the file is refused as a schema mismatch and left unchanged. Every table under those names counted
/// before: the drop of a planted virtual table failed (no such module), so the service stopped at every start while
/// each read-only open said that it would remove the table, and the drop of a table planted on another table's root
/// page freed that table's pages. Review plannerstats-1: a table whose table name, or the name in its SQL text,
/// differed in letter case loaded (SQLite compares them without case) but its drop deletes the rows of the name in its
/// text with exact case, so the row stayed while its page was freed, and the writer then reused the page. Review
/// plannerstats-2: a foreign-key clause in the text made the drop fail (it deletes the table's rows with foreign-key
/// processing on) while the read-only opens promised the removal. The rows do not show what the root page is (a free
/// page, a pointer-map page, a page inside another B-tree): [`drop_statistics`] checks the file before it drops.
fn planner_statistics(rows: &[SchemaRow]) -> Vec<(String, &'static str)> {
    let owns_its_pages = |(kind, name, table, root, sql): &SchemaRow, text: &str| {
        let automatic = format!("sqlite_autoindex_{}_", name.to_ascii_lowercase());
        let naming = rows
            .iter()
            .filter(|(_, n, t, _, _)| {
                t.eq_ignore_ascii_case(name) || n.to_ascii_lowercase().starts_with(&automatic)
            })
            .count();
        kind == "table"
            && table == name
            && sql.as_deref() == Some(text)
            && root.is_some_and(|page| page > 1)
            && rows.iter().filter(|other| other.3 == *root).count() == 1
            && naming == 1
    };
    PLANNER_STATISTICS
        .into_iter()
        .filter_map(|(known, text)| {
            rows.iter()
                .find(|row| row.1 == known && owns_its_pages(row, text))
                .map(|row| (row.1.clone(), known))
        })
        .collect()
}

/// What a writing open did with the planner statistics of a file ([`remove_statistics`]).
enum Removal {
    /// Dropped: a new connection to the file, which loaded none.
    Dropped(Connection),
    /// Kept, the file damaged ([`DbError::DamagedStatistics`]) or the removal failed with a SQLite error: the connection
    /// that found them, which plans with them.
    Kept(Connection),
}

/// Drops the planner statistics tables of the file of `conn` (schema `version`) and returns a new connection to `path`:
/// the connection that drops them keeps the statistics it loaded with the schema (a `DROP TABLE` updates its schema in
/// place, without reading the statistics again), and a new one loads none. The old connection closes without a
/// checkpoint or a delete of the log files ([`keep_logs_on_close`]), which an administrator command may hold without
/// delete sharing.
///
/// Review plannerstats-4 (BC-3934): a file that `PRAGMA quick_check` finds damaged keeps them, and `conn` is returned
/// to go on with ([`Removal::Kept`]): the writer records into the file and plans with them, and the read-only opens
/// refuse it with the check's message ([`kept_statistics`]). A writing open that failed would stop the service at every
/// start on a store with damage that its statements never reach, once it also holds statistics, while the same store
/// without statistics starts and records. No page is freed in a file whose page accounting may be wrong.
///
/// Review 632-memory-1 (BC-3933): a removal that fails with a SQLite error ([`is_transient`]: a check that could not
/// run or read, a `DROP` or a `COMMIT` that failed) keeps them too, without a verdict on the file: the read-only opens
/// say that the service will try to remove them, and the writer thread's first maintenance pass tries again. Such an
/// error was taken as damage and remembered for the whole run. It is recorded for the writer thread's status, which the
/// host logs ([`KeptWhy::NotRemoved`], security review 632e-lasting-1).
fn remove_statistics(
    conn: Connection,
    path: &Path,
    flags: OpenFlags,
    version: i64,
) -> Result<Removal, DbError> {
    match drop_statistics(&conn, version, true) {
        Ok(_) => {}
        Err(DbError::DamagedStatistics { .. }) => return Ok(Removal::Kept(conn)),
        Err(e) if is_transient(&e) => {
            let why = KeptWhy::NotRemoved {
                error: e.to_string(),
                brief: is_brief(&e),
            };
            note_kept(&conn, Some(KeptStatistics { why, version: None }));
            return Ok(Removal::Kept(conn));
        }
        Err(e) => return Err(e),
    }
    keep_logs_on_close(&conn)?;
    conn.close().map_err(|(_, e)| DbError::Sqlite(e))?;
    Ok(Removal::Dropped(connect(path, flags)?))
}

/// Item 632 (BC-3809): drops the planner statistics written into the store of the writer's connection `conn` while it
/// runs (an administrator's `ANALYZE`, or a SQLite tool that runs `PRAGMA optimize` when it closes), and returns the
/// tables dropped (`None`: nothing tried, `conn` holds a transaction). The writer's open removes those it finds at
/// start, but SQLite gives the statistics to every connection that loads the schema afterwards: each read-only open
/// refused the store until the next start, and the writer's connection, which reloads its schema when another
/// connection changes it, planned with them.
///
/// A query of `sqlite_schema` on `conn` comes first (one per maintenance pass); only when it finds a table under a
/// name that starts with `sqlite_stat` does a second connection to the same file check the store as a writing open
/// does ([`check`], [`planner_statistics`]) and drop the tables ([`drop_statistics`]). The drop from another connection
/// changes the schema under `conn`, which loads it again, without statistics, at its next statement. The second
/// connection closes without a checkpoint or a delete of the log files ([`keep_logs_on_close`]). Nothing is done while
/// `conn` holds a transaction (the drop would wait for it): the next pass tries again. A file refused by the check
/// (another object, a table under such a name that is not planner statistics) or by `PRAGMA quick_check`
/// ([`DbError::DamagedStatistics`]) is left unchanged, and the error is returned; the writer thread remembers it until
/// the file changes (review plannerstats-3).
pub fn remove_new_statistics(conn: &Connection) -> Result<Option<Vec<&'static str>>, DbError> {
    if !conn.is_autocommit() {
        return Ok(None);
    }
    let named: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type = 'table' \
         AND name LIKE 'sqlite\\_stat%' ESCAPE '\\'",
        [],
        |r| r.get(0),
    )?;
    if named == 0 {
        note_kept(conn, None);
        return Ok(Some(Vec::new()));
    }
    let path = match conn.path() {
        Some(path) if !path.is_empty() => Path::new(path),
        _ => return Ok(Some(Vec::new())),
    };
    let other = connect(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    keep_logs_on_close(&other)?;
    let found = check(&other)?;
    let dropped = if found.is_empty() {
        found
    } else {
        drop_statistics(&other, SCHEMA_VERSION, false)?
    };
    other.close().map_err(|(_, e)| DbError::Sqlite(e))?;
    Ok(Some(dropped))
}

/// `PRAGMA quick_check` runs of [`drop_statistics`] in this process (tests: the writer thread remembers a refusal).
#[cfg(test)]
pub(crate) static QUICK_CHECKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Drops the planner statistics tables of the file of `conn` (schema `version`) in one transaction and returns them.
/// Inside the transaction (`BEGIN IMMEDIATE`, so no other connection writes meanwhile) it checks the file again as
/// [`check_objects`] does, runs `PRAGMA quick_check`, drops the tables, and checks that no row of `sqlite_schema` is
/// left under a name that starts with `sqlite_stat` before it commits. A check that refuses the file, or a row left,
/// rolls back with the check's error (a schema mismatch for a row left); a `quick_check` that reports damage rolls back
/// with [`DbError::DamagedStatistics`] and records the message ([`note_kept`]). The file is then unchanged.
///
/// Item 632 (BC-3808, review findings 632-correctness-1 and 632-robustness-1): [`planner_statistics`] compares only
/// the rows of `sqlite_schema`, and two root pages pass it that are not the table's own: a free page (the drop freed
/// it a second time, and `integrity_check` then failed with "2nd reference to page"; a later allocation could give the
/// page to two B-trees) and a pointer-map page of the store's incremental auto-vacuum (page 2 and every (page size /
/// 5 + 1) pages after it: the drop failed with "database disk image is malformed"). The check reads every page once:
/// about 2 ms per MiB with the file in the OS cache (204 to 212 ms for 107 MiB, SQLite 3.50.4, 2026-12-29), and it runs
/// only when a file holds statistics: at a writing open, and in the writer's maintenance pass until a refusal, which
/// the writer thread then remembers until another connection changes the file (review plannerstats-3). Review
/// plannerstats-1: the check of the rows ran before `BEGIN IMMEDIATE` only, and nothing checked that the drops removed
/// the rows; both are done here.
///
/// `own`: `conn` is the writing open's connection, which goes on as the writer's: the damage is recorded with its
/// `PRAGMA data_version`, read inside the transaction of the check ([`KeptStatistics::version`]).
///
/// Review 632-memory-1 (BC-3933): only a check that completed and found damage gives
/// [`DbError::DamagedStatistics`]; a check that failed or could not read a page gives its SQLite error
/// ([`check_verdict`]), which records nothing and is tried again.
fn drop_statistics(
    conn: &Connection,
    version: i64,
    own: bool,
) -> Result<Vec<&'static str>, DbError> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let stored: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if stored != version {
        return Err(DbError::UnsupportedVersion(stored));
    }
    let found = check_objects(&tx, version)?;
    let Some(first) = found.first().copied() else {
        return Ok(found);
    };
    #[cfg(test)]
    QUICK_CHECKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let answer = tx.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0));
    let page_size: i64 = tx.pragma_query_value(None, "page_size", |r| r.get(0))?;
    if let Some(damage) = check_verdict(answer, page_size)? {
        let at = if own { data_version(&tx).ok() } else { None };
        drop(tx);
        let check = capped(&damage);
        note_kept(
            conn,
            Some(KeptStatistics {
                why: KeptWhy::Damaged {
                    table: first,
                    check: check.clone(),
                },
                version: at,
            }),
        );
        return Err(DbError::DamagedStatistics {
            table: first,
            check,
        });
    }
    for name in &found {
        tx.execute_batch(&format!("DROP TABLE {name}"))?;
    }
    let left: i64 = tx.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE name LIKE 'sqlite\\_stat%' ESCAPE '\\' \
         OR tbl_name LIKE 'sqlite\\_stat%' ESCAPE '\\'",
        [],
        |r| r.get(0),
    )?;
    if left != 0 {
        return Err(DbError::SchemaMismatch(first.to_owned()));
    }
    tx.commit()?;
    note_kept(conn, None);
    Ok(found)
}

/// Refuses a connection whose file holds the planner statistics `found` ([`PLANNER_STATISTICS`]): with the message of
/// the `PRAGMA quick_check` that kept them when a writer of this process kept them ([`kept_statistics`]).
fn refuse_statistics(conn: &Connection, found: &[&'static str]) -> Result<(), DbError> {
    match (
        found.first().copied(),
        kept_statistics(conn).map(|kept| kept.why),
    ) {
        (Some(table), Some(KeptWhy::Damaged { check, .. })) => {
            Err(DbError::DamagedStatistics { table, check })
        }
        (Some(name), _) => Err(DbError::PlannerStatistics(name)),
        (None, _) => Ok(()),
    }
}

/// Opens a Perfy database of an older schema version (at most this build's) for the migration
/// (`crate::migrate`): the hardened settings of [`open`], the application id checked, and the schema objects
/// compared with those of the file's own version (versions 0 and 1 have the same objects; version 2 adds
/// [`V2_OBJECTS`], version 3 [`V3_COLUMNS`]). Never creates a file.
pub fn open_older(path: &Path, access: Access) -> Result<Connection, DbError> {
    let flags = match access {
        Access::ReadWrite => OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        Access::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    };
    let mut conn = connect(path, flags)?;
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    if app != APPLICATION_ID {
        return Err(DbError::ForeignDatabase(app));
    }
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if !(0..=SCHEMA_VERSION).contains(&version) {
        return Err(DbError::UnsupportedVersion(version));
    }
    let found = check_objects(&conn, version)?;
    if access == Access::ReadWrite && !found.is_empty() {
        conn = match remove_statistics(conn, path, flags, version)? {
            Removal::Dropped(conn) => {
                refuse_statistics(&conn, &check_objects(&conn, version)?)?;
                conn
            }
            Removal::Kept(conn) => conn,
        };
    } else {
        refuse_statistics(&conn, &found)?;
    }
    match access {
        Access::ReadWrite => {
            conn.pragma_update(None, "synchronous", "FULL")?;
            expect_pragma(&conn, "journal_mode", "wal", "journal_mode=WAL")?;
            expect_pragma(&conn, "synchronous", "2", "synchronous=FULL")?;
            limit_log(&conn)?;
        }
        Access::ReadOnly => {
            conn.pragma_update(None, "query_only", true)?;
            expect_pragma(&conn, "query_only", "1", "query_only")?;
        }
    }
    Ok(conn)
}

/// Folds the write-ahead log of the Perfy database at `path` (any schema version up to this build's) into the
/// main file and truncates it, then closes the connection, so that the file alone holds the whole store and may
/// be renamed (FZ-6). The caller holds the data directory's lock. An error leaves the file unchanged: a file that
/// is not a Perfy database, a newer schema, or a reader that keeps the log busy.
pub fn checkpoint_truncate(path: &Path) -> Result<(), DbError> {
    let conn = open_older(path, Access::ReadWrite)?;
    keep_logs_on_close(&conn)?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if busy != 0 {
        return Err(DbError::SettingNotApplied(
            "wal_checkpoint(TRUNCATE): the file is in use",
        ));
    }
    conn.close().map_err(|(_, e)| DbError::Sqlite(e))
}

/// Next step 31: an administrator command holds the store files without delete sharing while its connections
/// are open (`perfy-collector`'s `datadir::hold_store_files`), so the last connection's close must not try to
/// delete `-wal` and `-shm` (SQLite retries a refused delete for about 1.4 s per file, measured as 2.8 s per
/// close). With `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` the close neither checkpoints nor deletes; the caller folds
/// the log itself ([`fold_log`]) on its success path, and the next opener uses the files left.
pub fn keep_logs_on_close(conn: &Connection) -> Result<(), DbError> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    if !conn.db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE)? {
        return Err(DbError::SettingNotApplied("NO_CKPT_ON_CLOSE on"));
    }
    Ok(())
}

/// Folds the log into the main file and truncates it (`PRAGMA wal_checkpoint(TRUNCATE)`); a reader that keeps
/// the log busy leaves it for the next checkpoint, which is not an error.
pub fn fold_log(conn: &Connection) -> Result<(), DbError> {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        r.get::<_, i64>(0)
    })?;
    Ok(())
}

/// The application id and `user_version` of the file at `path`, read through a hardened read-only connection
/// without the schema check of [`open`] (the migration decides from them what to do).
pub fn probe(path: &Path) -> Result<(i64, i64), DbError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    harden(&conn)?;
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    Ok((app, version))
}

/// The connection-level lockdown, applied to every connection and read back.
fn harden(conn: &Connection) -> Result<(), DbError> {
    let settings = [
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true, "DEFENSIVE on"),
        (
            DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA,
            false,
            "TRUSTED_SCHEMA off",
        ),
        (
            DbConfig::SQLITE_DBCONFIG_WRITABLE_SCHEMA,
            false,
            "WRITABLE_SCHEMA off",
        ),
        (
            DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_CREATE,
            false,
            "ATTACH_CREATE off",
        ),
        (
            DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_WRITE,
            false,
            "ATTACH_WRITE off",
        ),
        (
            DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER,
            false,
            "TRIGGER off",
        ),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false, "VIEW off"),
        (DbConfig::SQLITE_DBCONFIG_DQS_DDL, false, "DQS_DDL off"),
        (DbConfig::SQLITE_DBCONFIG_DQS_DML, false, "DQS_DML off"),
        (
            DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY,
            true,
            "foreign keys on",
        ),
    ];
    for (option, wanted, name) in settings {
        conn.set_db_config(option, wanted)?;
        if conn.db_config(option)? != wanted {
            return Err(DbError::SettingNotApplied(name));
        }
    }
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "cell_size_check", true)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    // No memory-mapped I/O (SQLite's default here, set explicitly): reads go through the bounded page cache.
    conn.pragma_update(None, "mmap_size", 0)?;
    expect_pragma(conn, "cell_size_check", "1", "cell_size_check")?;
    expect_pragma(conn, "mmap_size", "0", "mmap_size=0")?;
    expect_pragma(conn, "temp_store", "2", "temp_store=MEMORY")?;
    expect_pragma(conn, "trusted_schema", "0", "trusted_schema off")?;
    Ok(())
}

/// Sets [`JOURNAL_SIZE_LIMIT`] on a writing connection and reads it back (R476-B6: documented in storage.md §2 since
/// M1a, set by no code).
fn limit_log(conn: &Connection) -> Result<(), DbError> {
    conn.pragma_update(None, "journal_size_limit", JOURNAL_SIZE_LIMIT)?;
    expect_pragma(
        conn,
        "journal_size_limit",
        &JOURNAL_SIZE_LIMIT.to_string(),
        "journal_size_limit",
    )
}

fn expect_pragma(
    conn: &Connection,
    pragma: &str,
    wanted: &str,
    name: &'static str,
) -> Result<(), DbError> {
    let value: rusqlite::types::Value = conn.pragma_query_value(None, pragma, |row| row.get(0))?;
    let text = match value {
        rusqlite::types::Value::Integer(i) => i.to_string(),
        rusqlite::types::Value::Text(t) => t.to_ascii_lowercase(),
        _ => String::new(),
    };
    if text == wanted {
        Ok(())
    } else {
        Err(DbError::SettingNotApplied(name))
    }
}

/// A file without any schema object and without an application id.
fn is_new(conn: &Connection) -> Result<bool, DbError> {
    let objects: i64 = conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    Ok(objects == 0 && app == 0)
}

fn create(conn: &Connection) -> Result<(), DbError> {
    // auto_vacuum must be chosen before the first table exists.
    conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| -> Result<(), DbError> {
        for text in schema_texts(SCHEMA_VERSION).unwrap_or_default() {
            conn.execute_batch(text)?;
        }
        let mut insert = conn.prepare("INSERT INTO unit (id, symbol) VALUES (?1, ?2)")?;
        for unit in Unit::all() {
            insert.execute((i64::from(unit.code()), unit.symbol()))?;
        }
        conn.pragma_update(None, "application_id", APPLICATION_ID)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(commit_or_roll_back(conn)?),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Commits the transaction a caller opened by hand with `BEGIN`. When the COMMIT fails, the transaction is rolled
/// back before the error is returned (BC-2980): SQLite leaves it open after a failed COMMIT (a busy snapshot, a
/// deferred foreign key) and may or may not roll it back itself after SQLITE_FULL or an I/O error
/// (`sqlite3_get_autocommit`), so without the ROLLBACK every later `BEGIN` on the connection would fail. The
/// ROLLBACK's own error is ignored: it fails only when nothing is open any more.
pub(crate) fn commit_or_roll_back(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("COMMIT").inspect_err(|_| {
        let _ = conn.execute_batch("ROLLBACK");
    })
}

/// The schema objects (type, name, SQL text) of a connection, sorted by name; the automatic indexes of the UNIQUE
/// constraints are left out (named `sqlite_autoindex_*`, without SQL text: SQLite builds them from the table's text,
/// which is compared, and refuses such an entry that matches no constraint as an orphan index). Every other object is
/// listed, SQLite's own tables included. Item 632 (BC-3801): every name that starts with `sqlite_` was left out, so a
/// file could hold, besides the planner statistics ([`PLANNER_STATISTICS`]), an index with its own SQL text under such
/// a name (written with `writable_schema`) that SQLite loads and plans with, and the check did not see it.
fn schema_objects(conn: &Connection) -> Result<Vec<(String, String, String)>, DbError> {
    Ok(objects_of(&schema_rows(conn)?))
}

/// The schema objects among `rows`, as [`schema_objects`] lists them.
fn objects_of(rows: &[SchemaRow]) -> Vec<(String, String, String)> {
    rows.iter()
        .filter(|(_, name, _, _, sql)| {
            !(sql.is_none() && name.to_ascii_lowercase().starts_with("sqlite_autoindex_"))
        })
        .map(|(kind, name, _, _, sql)| {
            (kind.clone(), name.clone(), sql.clone().unwrap_or_default())
        })
        .collect()
}

/// Every row of `sqlite_schema`, sorted by name: read once per check for both [`objects_of`] and
/// [`planner_statistics`].
fn schema_rows(conn: &Connection) -> Result<Vec<SchemaRow>, DbError> {
    let mut statement = conn
        .prepare("SELECT type, name, tbl_name, rootpage, sql FROM sqlite_schema ORDER BY name")?;
    let rows = statement
        .query_map([], |r| {
            let root = match r.get_ref(3)? {
                ValueRef::Integer(i) => Some(i),
                _ => None,
            };
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, root, r.get(4)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Accepts the database only if it is Perfy's, of this schema version, with exactly this build's schema, planner
/// statistics aside; returns the planner statistics tables it holds ([`check_objects`]).
fn check(conn: &Connection) -> Result<Vec<&'static str>, DbError> {
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    if app != APPLICATION_ID {
        return Err(DbError::ForeignDatabase(app));
    }
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version != SCHEMA_VERSION {
        return Err(DbError::UnsupportedVersion(version));
    }
    check_objects(conn, SCHEMA_VERSION)
}

/// The schema objects of `version`, as [`schema_objects`] lists them for a new database of that version. They follow
/// from [`schema_texts`] alone, so they are built once per process and version: built at each open they took 0.6 to
/// 0.8 ms, more than a third of a read-only open (P-F11 of the 0.2.4 audit), and every pipe request that reads the
/// store opens a connection. Nothing of the database under check enters them. A failure to build them is not kept:
/// the next open builds them again.
fn expected_objects(version: i64) -> Result<&'static [(String, String, String)], DbError> {
    static V1: OnceLock<Vec<(String, String, String)>> = OnceLock::new();
    static V2: OnceLock<Vec<(String, String, String)>> = OnceLock::new();
    static V3: OnceLock<Vec<(String, String, String)>> = OnceLock::new();
    let (kept, texts) = match (version, schema_texts(version)) {
        (0 | 1, Some(texts)) => (&V1, texts),
        (2, Some(texts)) => (&V2, texts),
        (3, Some(texts)) => (&V3, texts),
        _ => return Err(DbError::UnsupportedVersion(version)),
    };
    if let Some(objects) = kept.get() {
        return Ok(objects);
    }
    let reference = Connection::open_in_memory()?;
    for text in texts {
        reference.execute_batch(text)?;
    }
    let built = schema_objects(&reference)?;
    Ok(kept.get_or_init(|| built))
}

/// The application id is Perfy's and the schema objects are exactly those of `version`, besides the planner statistics
/// tables ([`PLANNER_STATISTICS`]), which it returns: the caller removes or refuses them.
fn check_objects(conn: &Connection, version: i64) -> Result<Vec<&'static str>, DbError> {
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    if app != APPLICATION_ID {
        return Err(DbError::ForeignDatabase(app));
    }
    let expected = expected_objects(version)?;
    let rows = schema_rows(conn)?;
    let found = planner_statistics(&rows);
    let mut actual = objects_of(&rows);
    actual.retain(|(kind, name, _)| {
        !(kind == "table" && found.iter().any(|(stored, _)| name == stored))
    });
    if actual.as_slice() != expected {
        let name = actual
            .iter()
            .zip(expected.iter())
            .find(|(a, e)| a != e)
            .map(|(a, _)| a.1.clone())
            .unwrap_or_else(|| "the list of schema objects".to_owned());
        return Err(DbError::SchemaMismatch(name));
    }
    Ok(found.into_iter().map(|(_, known)| known).collect())
}

/// Item 632: writes into the store at `path`, through a connection without the lockdown, the planner statistics an
/// `ANALYZE` leaves (`sqlite_stat1`, and `sqlite_stat4` in this STAT4 build) and a `sqlite_stat1` row for each end
/// index (`episode_end`, `workload_session_end`) that marks it `unordered` over 10,000,000 rows: SQLite then never
/// uses the index for a range or an order, so a search on the end scans its table and sorts it.
#[cfg(test)]
pub(crate) fn plant_unordered_end_statistics(path: &Path) {
    let raw = Connection::open(path).expect("raw");
    raw.execute_batch(
        "ANALYZE;
         DELETE FROM sqlite_stat1 WHERE idx IN ('episode_end', 'workload_session_end');
         INSERT INTO sqlite_stat1 (tbl, idx, stat) VALUES
             ('episode', 'episode_end', '10000000 1 unordered'),
             ('workload_session', 'workload_session_end', '10000000 1 unordered');",
    )
    .expect("statistics");
}

/// Three plants of genuine statistics tables (the text `ANALYZE` stores) on a page they do not own, which
/// `PRAGMA quick_check` finds and the rows of `sqlite_schema` do not show: the pointer-map page 2 of the incremental
/// auto-vacuum, a free page, and a page inside the B-tree of `job_state` (not its root).
#[cfg(test)]
pub(crate) const STATISTICS_ON_PAGES_NOT_THEIR_OWN: [&str; 3] = [
    "PRAGMA writable_schema = ON;
     INSERT INTO sqlite_schema (type, name, tbl_name, rootpage, sql) VALUES ('table', 'sqlite_stat1',
         'sqlite_stat1', 2, 'CREATE TABLE sqlite_stat1(tbl,idx,stat)');",
    // The filler's pages stay in the file, free (incremental auto-vacuum); the last one is a leaf of it.
    "CREATE TABLE filler (x BLOB);
     INSERT INTO filler WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 40)
         SELECT zeroblob(3000) FROM n;
     DROP TABLE filler;
     PRAGMA writable_schema = ON;
     INSERT INTO sqlite_schema (type, name, tbl_name, rootpage, sql) SELECT 'table', 'sqlite_stat1',
         'sqlite_stat1', page_count, 'CREATE TABLE sqlite_stat1(tbl,idx,stat)' FROM pragma_page_count();",
    // The last page is one of the pages of `job_state` or of its index, not their root.
    "INSERT INTO job_state (name, done_until)
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
         SELECT printf('filler/%04d/%s', i, hex(zeroblob(100))), i FROM n;
     PRAGMA writable_schema = ON;
     INSERT INTO sqlite_schema (type, name, tbl_name, rootpage, sql) SELECT 'table', 'sqlite_stat1',
         'sqlite_stat1', page_count, 'CREATE TABLE sqlite_stat1(tbl,idx,stat)' FROM pragma_page_count();",
];

/// Sets or clears the read-only attribute of the file at `path`: a connection opened for writing afterwards is opened
/// read-only by SQLite: its `BEGIN IMMEDIATE` and `PRAGMA quick_check` succeed and its first write (the `DROP` of the
/// removal) fails with SQLITE_READONLY, while connections already open keep writing.
#[cfg(test)]
pub(crate) fn set_read_only(path: &Path, read_only: bool) {
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_readonly(read_only);
    std::fs::set_permissions(path, permissions).expect("permissions");
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::TestDir;

    fn pragma(conn: &Connection, name: &str) -> String {
        let value: rusqlite::types::Value = conn
            .pragma_query_value(None, name, |r| r.get(0))
            .expect("pragma");
        match value {
            rusqlite::types::Value::Integer(i) => i.to_string(),
            rusqlite::types::Value::Text(t) => t,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn a_new_database_gets_the_schema_and_every_setting() {
        let dir = TestDir::new("db-new");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        for (name, wanted) in [
            ("application_id", APPLICATION_ID.to_string()),
            ("user_version", "3".to_owned()),
            ("journal_mode", "wal".to_owned()),
            ("synchronous", "2".to_owned()),
            ("auto_vacuum", "2".to_owned()),
            ("foreign_keys", "1".to_owned()),
            ("cell_size_check", "1".to_owned()),
            ("temp_store", "2".to_owned()),
            ("trusted_schema", "0".to_owned()),
        ] {
            assert_eq!(pragma(&conn, name), wanted, "{name}");
        }
        assert!(
            conn.db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE)
                .expect("defensive")
        );
        assert!(
            !conn
                .db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_CREATE)
                .expect("attach")
        );
        let units: i64 = conn
            .query_row("SELECT count(*) FROM unit", [], |r| r.get(0))
            .expect("units");
        assert_eq!(units, Unit::all().len() as i64);
    }

    /// R476-B6: every writing connection, the migration's included, truncates the log to 64 MiB when it restarts
    /// (storage.md §2); read-only connections never write the log. SQLite's default, -1, kept the largest size the
    /// file ever reached.
    #[test]
    fn writing_connections_limit_the_log_they_keep() {
        let dir = TestDir::new("db-journal-limit");
        let path = dir.join("perfy.db");
        let writer = open(&path, Access::ReadWrite).expect("create");
        let older = open_older(&path, Access::ReadWrite).expect("older");
        let reader = open(&path, Access::ReadOnly).expect("reader");
        assert_eq!(
            [
                pragma(&writer, "journal_size_limit"),
                pragma(&older, "journal_size_limit"),
                pragma(&reader, "journal_size_limit")
            ],
            ["67108864", "67108864", "-1"]
        );
    }

    #[test]
    fn reopening_keeps_the_data_and_accepts_the_schema() {
        let dir = TestDir::new("db-reopen");
        let path = dir.join("perfy.db");
        {
            let conn = open(&path, Access::ReadWrite).expect("create");
            conn.execute(
                "INSERT INTO job_state (name, done_until) VALUES ('rollup', 42)",
                [],
            )
            .expect("insert");
        }
        let conn = open(&path, Access::ReadWrite).expect("reopen");
        let done: i64 = conn
            .query_row(
                "SELECT done_until FROM job_state WHERE name = 'rollup'",
                [],
                |r| r.get(0),
            )
            .expect("read back");
        assert_eq!(done, 42);
        let reader = open(&path, Access::ReadOnly).expect("reader");
        assert!(
            reader.execute("DELETE FROM job_state", []).is_err(),
            "readers cannot write"
        );
        // V5: the page caches are bounded explicitly, and no file is memory-mapped.
        assert_eq!(pragma(&reader, "cache_size"), "-512");
        assert_eq!(pragma(&conn, "cache_size"), "-2000");
        assert_eq!(pragma(&reader, "mmap_size"), "0");
        assert_eq!(pragma(&conn, "mmap_size"), "0");
    }

    #[test]
    fn a_foreign_database_is_refused_and_left_unchanged() {
        let dir = TestDir::new("db-foreign");
        let path = dir.join("other.db");
        {
            let other = Connection::open(&path).expect("create foreign");
            other
                .execute_batch("CREATE TABLE secrets (x TEXT); INSERT INTO secrets VALUES ('a');")
                .expect("fill");
        }
        assert!(matches!(
            open(&path, Access::ReadWrite),
            Err(DbError::ForeignDatabase(0))
        ));
        let other = Connection::open(&path).expect("reopen foreign");
        let tables: i64 = other
            .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
            .expect("count");
        assert_eq!(tables, 1, "nothing was added to the foreign file");
    }

    #[test]
    fn a_changed_schema_is_refused() {
        let dir = TestDir::new("db-changed");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        {
            let raw = Connection::open(&path).expect("raw");
            raw.execute_batch("CREATE TABLE extra (x INTEGER) STRICT;")
                .expect("alter");
        }
        assert!(matches!(
            open(&path, Access::ReadWrite),
            Err(DbError::SchemaMismatch(_))
        ));
    }

    /// P-F11: this build's schema objects are built once per process, and the database's are still read at every
    /// open: a database a reader was given before its schema changed is refused at the next open.
    #[test]
    fn a_schema_changed_after_an_accepted_open_is_refused_at_the_next_open() {
        let dir = TestDir::new("db-changed-later");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        drop(open(&path, Access::ReadOnly).expect("the reader is accepted"));
        {
            let raw = Connection::open(&path).expect("raw");
            raw.execute_batch("CREATE TABLE extra (x INTEGER) STRICT;")
                .expect("alter");
        }
        assert!(matches!(
            open(&path, Access::ReadOnly),
            Err(DbError::SchemaMismatch(_))
        ));
    }

    /// The pipe's request threads may open their first connections at the same moment: each open is checked
    /// against the same expected objects, whichever thread built them.
    #[test]
    fn first_opens_on_several_threads_at_once_are_all_accepted() {
        const THREADS: usize = 8;
        let dir = TestDir::new("db-first-opens");
        let start = std::sync::Barrier::new(THREADS);
        let accepted = std::thread::scope(|scope| {
            let opens: Vec<_> = (0..THREADS)
                .map(|i| {
                    let path = dir.join(&format!("perfy-{i}.db"));
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        open(&path, Access::ReadWrite).is_ok()
                    })
                })
                .collect();
            opens
                .into_iter()
                .map(|open| open.join().unwrap_or(false))
                .filter(|accepted| *accepted)
                .count()
        });
        assert_eq!(accepted, THREADS);
    }

    fn objects_text(objects: &[(String, String, String)]) -> String {
        objects
            .iter()
            .map(|(kind, name, sql)| format!("-- {kind} {name}\n{sql};\n"))
            .collect()
    }

    /// The schema objects of a new database, as `check` compares them: a schema change shows in review. The
    /// v0 golden stays as the reference of the development schema; v1 kept its objects (the migration step
    /// from v0 to v1 relies on it), and the objects `open_older` expects of a v1 file are still v1's; v2 is v1
    /// with the `system_event` table (G-01), and the objects `open_older` expects of a v2 file are still v2's; v3 is v2
    /// with three columns added to `quarantine` (item 529).
    #[test]
    fn the_schema_matches_its_golden() {
        let dir = TestDir::new("db-schema");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let text = objects_text(&schema_objects(&conn).expect("schema"));
        let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
        perfy_testkit::golden::assert_text(&golden.join("schema-v3.sql"), &text);
        for (version, file, what) in [
            (
                1,
                "schema-v1.sql",
                "a v1 file is checked against the objects of the freeze",
            ),
            (
                2,
                "schema-v2.sql",
                "a v2 file is checked against the objects of G-01",
            ),
        ] {
            assert_eq!(
                std::fs::read_to_string(golden.join(file)).expect("golden"),
                objects_text(expected_objects(version).expect("objects")),
                "{what}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(golden.join("schema-v0.sql")).expect("v0 golden"),
            std::fs::read_to_string(golden.join("schema-v1.sql")).expect("v1 golden"),
            "schema v1 has the objects of v0"
        );
        let changed = |from: i64| -> Vec<String> {
            schema_objects(&conn)
                .expect("schema")
                .into_iter()
                .filter(|o| !expected_objects(from).expect("older").contains(o))
                .map(|(_, name, _)| name)
                .collect()
        };
        assert_eq!(
            (changed(1), changed(2)),
            (
                vec!["quarantine".to_owned(), "system_event".to_owned()],
                vec!["quarantine".to_owned()]
            )
        );
    }

    /// A file of each older version is accepted by `open_older` only with the objects of its own version: a v2 file
    /// that already holds the v3 columns, a v1 file that already holds the v2 table, or a v3 file without them, is
    /// refused.
    #[test]
    fn open_older_checks_the_objects_of_the_files_own_version() {
        let dir = TestDir::new("db-older-objects");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        let v2 = format!(
            "{} PRAGMA user_version = 2;",
            crate::testutil::V3_COLUMNS_DROPPED
        );
        for (sql, accepted) in [
            ("PRAGMA user_version = 2;", false),
            (v2.as_str(), true),
            ("PRAGMA user_version = 1;", false),
            ("DROP TABLE system_event; PRAGMA user_version = 1;", true),
            ("PRAGMA user_version = 0;", true),
            ("PRAGMA user_version = 3;", false),
        ] {
            Connection::open(&path)
                .expect("raw")
                .execute_batch(sql)
                .expect("change");
            let result = open_older(&path, Access::ReadOnly);
            assert_eq!(result.is_ok(), accepted, "{sql}: {:?}", result.err());
        }
        assert!(matches!(
            open(&path, Access::ReadOnly),
            Err(DbError::SchemaMismatch(_))
        ));
    }

    /// The planner statistics tables the file at `path` holds, read without the lockdown.
    fn statistics_tables(path: &Path) -> Vec<String> {
        let raw = Connection::open(path).expect("raw");
        let mut stmt = raw
            .prepare(
                "SELECT name FROM sqlite_schema WHERE name LIKE 'sqlite\\_stat%' ESCAPE '\\' ORDER BY name",
            )
            .expect("prepare");
        stmt.query_map([], |r| r.get(0))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("names")
    }

    /// Item 632 (BC-3800): a writing open, the migration's included, removes the planner statistics an `ANALYZE` left
    /// in a Perfy file (`sqlite_stat1` and `sqlite_stat4`), so that no connection opened after it plans with them.
    #[test]
    fn a_writing_open_removes_the_planner_statistics() {
        let remaining = [false, true].map(|older| {
            let dir = TestDir::new("db-statistics-removed");
            let path = dir.join("perfy.db");
            drop(open(&path, Access::ReadWrite).expect("create"));
            plant_unordered_end_statistics(&path);
            let opened = if older {
                open_older(&path, Access::ReadWrite)
            } else {
                open(&path, Access::ReadWrite)
            };
            drop(opened.expect("writing open"));
            statistics_tables(&path)
        });
        assert_eq!(remaining, [Vec::<String>::new(), Vec::new()]);
    }

    /// Item 632 (BC-3800): a read-only open, the migration's included, refuses a Perfy file that holds planner
    /// statistics with its own reason, and leaves them in the file.
    #[test]
    fn a_reading_open_refuses_the_planner_statistics() {
        let dir = TestDir::new("db-statistics-refused");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        plant_unordered_end_statistics(&path);
        let reason = |r: Result<Connection, DbError>| r.err().map(|e| e.to_string());
        let refusal = Some(
            "the file holds SQLite planner statistics (sqlite_stat1); the running Perfy service will try to remove \
             them from its store within about a minute, or an hour after a failed try; they change how the store's \
             queries search it; the service's log (%ProgramData%\\Perfy\\logs) says why a try failed; a service that \
             is not running will try the next time it starts; when PRAGMA quick_check finds the file damaged, the \
             service keeps them, goes on recording, and writes the check's first message and what to do to its log; \
             to read a damaged store again, in a terminal opened as administrator (not File Explorer), stop Perfy, \
             move perfy.db, perfy.db-wal and perfy.db-shm out of its folder, copy any backup in as perfy.db, start \
             Perfy (with no backup, Perfy will create a new, empty store)"
                .to_owned(),
        );
        assert_eq!(
            (
                reason(open(&path, Access::ReadOnly)),
                reason(open_older(&path, Access::ReadOnly)),
                statistics_tables(&path)
            ),
            (
                refusal.clone(),
                refusal,
                vec!["sqlite_stat1".to_owned(), "sqlite_stat4".to_owned()]
            )
        );
    }

    /// Item 632: a file refused for another reason (a foreign application id, a newer version, a foreign object)
    /// keeps its planner statistics: a writing open removes them only from a Perfy file whose schema is otherwise
    /// exact.
    #[test]
    fn a_refused_file_keeps_its_planner_statistics() {
        let kept = [
            "PRAGMA application_id = 7;",
            "PRAGMA user_version = 4;",
            "CREATE TABLE extra (x INTEGER);",
        ]
        .map(|change| {
            let dir = TestDir::new("db-statistics-kept");
            let path = dir.join("perfy.db");
            drop(open(&path, Access::ReadWrite).expect("create"));
            plant_unordered_end_statistics(&path);
            Connection::open(&path)
                .expect("raw")
                .execute_batch(change)
                .expect("change");
            let refused = open(&path, Access::ReadWrite).is_err();
            (refused, statistics_tables(&path).len())
        });
        assert_eq!(kept, [(true, 2); 3]);
    }

    /// Item 632 (BC-3808): a table planted under a planner statistics name (with `writable_schema`) that is not the
    /// table `ANALYZE` writes is a foreign object: every writing open, every read-only open and the writer's removal
    /// at run time refuse the file as a schema mismatch, and the file is left as it was. A virtual table (its drop
    /// failed with "no such module", so the service stopped at every start while the read-only opens said that it
    /// would remove the table), an ordinary table on another table's root page, and an ordinary table whose automatic
    /// index has that root page (each drop freed the pages of `episode`). Review plannerstats-1: a table whose text
    /// names it in capitals and one whose table name is in capitals (each drop freed its page and committed, the row
    /// left in `sqlite_schema`). Review plannerstats-2: a table with a foreign-key clause, deferred or on itself, and
    /// one without a `tbl` column (each drop failed, and the read-only opens promised the removal). `sqlite_stat3`,
    /// which this SQLite neither writes nor reads.
    #[test]
    fn a_table_under_a_statistics_name_that_does_not_own_its_pages_is_refused() {
        // A table `x` with the rows of a statistics table, renamed in `sqlite_schema` with the given text.
        let renamed = |name: &str, table: &str, text: &str| {
            format!(
                "CREATE TABLE x (tbl, idx, stat);
                 INSERT INTO x VALUES ('episode', 'episode_end', '10000000 1 unordered');
                 PRAGMA writable_schema = ON;
                 UPDATE sqlite_schema SET name = '{name}', tbl_name = '{table}', sql = '{text}' WHERE name = 'x';"
            )
        };
        let plant = [
            "PRAGMA writable_schema = ON;
             INSERT INTO sqlite_schema (type, name, tbl_name, rootpage, sql) VALUES ('table', 'sqlite_stat1',
                 'sqlite_stat1', 0, 'CREATE VIRTUAL TABLE sqlite_stat1 USING nosuch(tbl, idx, stat)');"
                .to_owned(),
            "PRAGMA writable_schema = ON;
             INSERT INTO sqlite_schema (type, name, tbl_name, rootpage, sql) SELECT 'table', 'sqlite_stat1',
                 'sqlite_stat1', rootpage, 'CREATE TABLE sqlite_stat1(tbl,idx,stat)'
                 FROM sqlite_schema WHERE name = 'episode';"
                .to_owned(),
            "CREATE TABLE x (tbl, idx, stat, UNIQUE (tbl));
             PRAGMA writable_schema = ON;
             UPDATE sqlite_schema SET name = 'sqlite_stat1', tbl_name = 'sqlite_stat1',
                 sql = 'CREATE TABLE sqlite_stat1 (tbl, idx, stat, UNIQUE (tbl))' WHERE name = 'x';
             UPDATE sqlite_schema SET name = 'sqlite_autoindex_sqlite_stat1_1', tbl_name = 'sqlite_stat1',
                 rootpage = (SELECT rootpage FROM sqlite_schema WHERE name = 'episode')
                 WHERE name = 'sqlite_autoindex_x_1';"
                .to_owned(),
            renamed(
                "sqlite_stat1",
                "sqlite_stat1",
                "CREATE TABLE SQLITE_STAT1(tbl,idx,stat)",
            ),
            renamed(
                "sqlite_stat1",
                "SQLITE_STAT1",
                "CREATE TABLE sqlite_stat1(tbl,idx,stat)",
            ),
            renamed(
                "sqlite_stat1",
                "sqlite_stat1",
                "CREATE TABLE sqlite_stat1(tbl, idx, stat, FOREIGN KEY(tbl) REFERENCES nosuch(k) DEFERRABLE \
                 INITIALLY DEFERRED)",
            ),
            renamed(
                "sqlite_stat1",
                "sqlite_stat1",
                "CREATE TABLE sqlite_stat1(tbl, idx, stat, FOREIGN KEY(idx) REFERENCES sqlite_stat1(tbl))",
            ),
            renamed(
                "sqlite_stat1",
                "sqlite_stat1",
                "CREATE TABLE sqlite_stat1(tb,idx,stat)",
            ),
            renamed(
                "sqlite_stat3",
                "sqlite_stat3",
                "CREATE TABLE sqlite_stat3(tbl,idx,neq,nlt,ndlt,sample)",
            ),
        ];
        let outcomes = plant.map(|change| {
            let dir = TestDir::new("db-statistics-not-owned");
            let path = dir.join("perfy.db");
            drop(open(&path, Access::ReadWrite).expect("create"));
            Connection::open(&path)
                .expect("raw")
                .execute_batch(&change)
                .expect("plant");
            let before = std::fs::read(&path).expect("file");
            let reason = |r: Result<Connection, DbError>| r.err().map(|e| e.to_string());
            let writing = reason(open(&path, Access::ReadWrite));
            let reading = reason(open(&path, Access::ReadOnly));
            let removal = remove_new_statistics(&Connection::open(&path).expect("raw"))
                .err()
                .map(|e| e.to_string());
            let unchanged = std::fs::read(&path).expect("file") == before;
            let refused = |name: &str| Some(format!("schema differs from this build at {name}"));
            let named = if change.contains("sqlite_stat3") {
                "sqlite_stat3"
            } else {
                "sqlite_stat1"
            };
            (
                writing == refused(named),
                reading == refused(named),
                removal == refused(named),
                unchanged,
            )
        });
        assert_eq!(outcomes, [(true, true, true, true); 9]);
    }

    /// Item 632, review plannerstats-1: the texts [`planner_statistics`] accepts are those this build's `ANALYZE`
    /// stores, byte for byte, so that the statistics an administrator's `ANALYZE` writes are removed and not refused.
    #[test]
    fn the_accepted_statistics_texts_are_those_analyze_stores() {
        let dir = TestDir::new("db-statistics-texts");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        let raw = Connection::open(&path).expect("raw");
        raw.execute_batch("ANALYZE").expect("analyze");
        let mut stmt = raw
            .prepare(
                "SELECT name, sql FROM sqlite_schema WHERE name LIKE 'sqlite\\_stat%' ESCAPE '\\' ORDER BY name",
            )
            .expect("prepare");
        let stored: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("texts");
        let accepted: Vec<(String, String)> = PLANNER_STATISTICS
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect();
        assert_eq!(stored, accepted);
    }

    /// Item 632, review findings 632-correctness-1 and 632-robustness-1 (BC-3808): statistics tables on a page they
    /// do not own (their drop failed with "database disk image is malformed", freed a free page a second time, or
    /// freed a page that another tree still uses) are never dropped: the `PRAGMA quick_check` before the drop finds
    /// the damage, and the file is left as it was. Review plannerstats-4 (BC-3934): the writing open then goes on
    /// with them (it refused the file, so the service stopped at every start and recorded nothing), and the read-only
    /// opens and the writer's removal refuse with the damage and the check's message.
    #[test]
    fn statistics_on_a_page_they_do_not_own_are_kept_and_the_writing_open_goes_on() {
        let outcomes = STATISTICS_ON_PAGES_NOT_THEIR_OWN.map(|change| {
            let dir = TestDir::new("db-statistics-damaged");
            let path = dir.join("perfy.db");
            drop(open(&path, Access::ReadWrite).expect("create"));
            Connection::open(&path)
                .expect("raw")
                .execute_batch(change)
                .expect("plant");
            let before = std::fs::read(&path).expect("file");
            let damaged = |r: &DbError| {
                matches!(r, DbError::DamagedStatistics { table: "sqlite_stat1", check } if !check.is_empty())
            };
            let writing = open(&path, Access::ReadWrite).map(drop).map_err(|e| e.to_string());
            let reading = open(&path, Access::ReadOnly).err().is_some_and(|e| damaged(&e));
            let removal = remove_new_statistics(&Connection::open(&path).expect("raw"))
                .err()
                .is_some_and(|e| damaged(&e));
            let unchanged = std::fs::read(&path).expect("file") == before;
            (writing, reading, removal, unchanged, statistics_tables(&path))
        });
        let kept = (Ok(()), true, true, true, vec!["sqlite_stat1".to_owned()]);
        assert_eq!(outcomes, [kept.clone(), kept.clone(), kept]);
    }

    /// Review plannerstats-4 (BC-3934): the read-only refusal of a store whose statistics the writer kept names the
    /// damage, the check's first message, and what the reader can do; a read-only open of a store whose writer runs
    /// in another process (an administrator command) says that a damaged file keeps them.
    #[test]
    fn the_refusal_of_kept_statistics_names_the_damage_and_what_to_do() {
        let dir = TestDir::new("db-statistics-damaged-reason");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        Connection::open(&path)
            .expect("raw")
            .execute_batch(STATISTICS_ON_PAGES_NOT_THEIR_OWN[1])
            .expect("plant");
        let other_process = open(&path, Access::ReadOnly).err().map(|e| e.to_string());
        let writer = open(&path, Access::ReadWrite).expect("writing open");
        let check = match kept_statistics(&writer).map(|kept| kept.why) {
            Some(KeptWhy::Damaged { check, .. }) => check,
            _ => String::new(),
        };
        let reason = open(&path, Access::ReadOnly).err().map(|e| e.to_string());
        let expected = format!(
            "in a terminal opened as administrator (not File Explorer), stop Perfy, move perfy.db, perfy.db-wal and \
             perfy.db-shm out of its folder, copy any backup in as perfy.db, start Perfy (with no backup, Perfy will \
             create a new, empty store); the file is damaged and holds SQLite planner statistics (sqlite_stat1), \
             which change how the store's queries search it: the Perfy service (perfy-collector) keeps them and goes \
             on recording; its log (%ProgramData%\\Perfy\\logs) gives the commands; PRAGMA quick_check: \"{check}\""
        );
        assert_eq!(
            (
                other_process.is_some_and(|e| {
                    e.contains(
                        "when PRAGMA quick_check finds the file damaged, the service keeps them",
                    )
                }),
                check.is_empty(),
                reason,
            ),
            (true, false, Some(expected))
        );
    }

    /// Review plannerstats-4: the kept statistics of at most [`KEPT_STORES_MAX`] store files are remembered, the
    /// oldest forgotten first, and a store whose removal succeeds is forgotten.
    #[test]
    fn the_kept_statistics_remember_at_most_their_bound() {
        let dir = TestDir::new("db-statistics-kept-bound");
        let conns: Vec<Connection> = (0..=KEPT_STORES_MAX)
            .map(|i| {
                let conn = Connection::open(dir.join(&format!("s{i}.db"))).expect("open");
                note_kept(
                    &conn,
                    Some(KeptStatistics {
                        why: KeptWhy::Damaged {
                            table: "sqlite_stat1",
                            check: "damaged".to_owned(),
                        },
                        version: None,
                    }),
                );
                conn
            })
            .collect();
        note_kept(&conns[KEPT_STORES_MAX], None);
        let remembered: Vec<bool> = conns.iter().map(|c| kept_statistics(c).is_some()).collect();
        let mut expected = vec![true; KEPT_STORES_MAX + 1];
        expected[0] = false;
        expected[KEPT_STORES_MAX] = false;
        assert_eq!(remembered, expected);
    }

    /// Review 632-memory-1 (BC-3933): a `PRAGMA quick_check` answer is damage only when the check completed; a page it
    /// could not read (the three reports of the bundled `sqlite3.c`) and a statement that failed are SQLite errors,
    /// which the removal tries again ([`is_transient`]). Security review 632e-ptrmap-1: a pointer-map entry that did not
    /// read is damage only for the key of a pointer-map page (with pages of 4,096 bytes: 2, 822, 1642...).
    #[test]
    fn a_check_that_could_not_read_a_page_is_tried_again_and_not_damage() {
        let ioerr = || {
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR_READ),
                None,
            )
        };
        let answers = [
            Ok("ok".to_owned()),
            Ok("*** in database main ***\nmax rootpage (86) disagrees with header (43)".to_owned()),
            Ok(
                "*** in database main ***\nTree 5 page 7: unable to get the page. error code=266"
                    .to_owned(),
            ),
            Ok(
                "*** in database main ***\nTree 5 page 7: unable to get the page. error code=7"
                    .to_owned(),
            ),
            Ok(
                "*** in database main ***\nTree 5 page 7: unable to get the page. error code=11"
                    .to_owned(),
            ),
            Ok("*** in database main ***\nfailed to get page 9".to_owned()),
            Ok("*** in database main ***\nFailed to read ptrmap key=2".to_owned()),
            Ok("*** in database main ***\nFailed to read ptrmap key=822".to_owned()),
            Ok("*** in database main ***\nFailed to read ptrmap key=823".to_owned()),
            Err(ioerr()),
        ];
        let outcomes = answers.map(|answer| match check_verdict(answer, 4096) {
            Ok(None) => "sound",
            Ok(Some(_)) => "damage",
            Err(e) if is_transient(&e) => "tried again",
            Err(_) => "remembered",
        });
        assert_eq!(
            outcomes,
            [
                "sound",
                "damage",
                "tried again",
                "tried again",
                "damage",
                "tried again",
                "damage",
                "damage",
                "tried again",
                "tried again"
            ]
        );
    }

    /// Review 632-memory-1 (BC-3933): a writing open whose removal fails with a SQLite error (here the file is
    /// read-only, so the `DROP` after a sound check fails with SQLITE_READONLY) keeps the statistics without
    /// a verdict on the file, records the error for the writer thread's status, and the read-only opens say that the
    /// service will try to remove them, which its first maintenance pass does. The open failed with that error before,
    /// and a check that could not read a page was remembered as damage for the whole run.
    #[test]
    fn a_writing_open_whose_removal_fails_keeps_the_statistics_and_their_error() {
        let dir = TestDir::new("db-statistics-removal-fails");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        plant_unordered_end_statistics(&path);
        set_read_only(&path, true);
        let writer = open(&path, Access::ReadWrite);
        let remembered = writer.as_ref().ok().and_then(kept_statistics);
        let reading = open(&path, Access::ReadOnly).err();
        let opened = writer.map(drop).map_err(|e| e.to_string());
        set_read_only(&path, false);
        assert_eq!(
            (
                opened,
                remembered,
                reading.is_some_and(|e| matches!(e, DbError::PlannerStatistics("sqlite_stat1")))
            ),
            (
                Ok(()),
                Some(KeptStatistics {
                    why: KeptWhy::NotRemoved {
                        error: "SQLite: attempt to write a readonly database".to_owned(),
                        brief: false,
                    },
                    version: None,
                }),
                true
            )
        );
    }

    /// The plan of a search of the episodes by their end, on `conn`, after a statement that reads the file (an
    /// `EXPLAIN` does not: the schema it plans with is the one `conn` holds, and a statement that reads loads the
    /// schema again when another connection changed it).
    fn end_search_plan(conn: &Connection) -> Vec<String> {
        conn.query_row("SELECT count(*) FROM episode", [], |r| r.get::<_, i64>(0))
            .expect("read");
        let mut stmt = conn
            .prepare("EXPLAIN QUERY PLAN SELECT id FROM episode WHERE end_ts > ?1 ORDER BY end_ts LIMIT 10")
            .expect("plan");
        stmt.query_map([0], |r| r.get(3))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("detail")
    }

    /// Item 632 (BC-3809): planner statistics written into the store while the writer's connection is open (an
    /// administrator's `ANALYZE`) are dropped by [`remove_new_statistics`] on that connection: the writer's own
    /// connection plans the search by end on the end index again, and a read-only open, which refused the store
    /// until the next start, opens it.
    #[test]
    fn statistics_written_while_the_writer_runs_are_removed() {
        let dir = TestDir::new("db-statistics-at-run-time");
        let path = dir.join("perfy.db");
        let writer = open(&path, Access::ReadWrite).expect("writer");
        plant_unordered_end_statistics(&path);
        let planned_with = end_search_plan(&writer);
        let refused = open(&path, Access::ReadOnly).err().map(|e| e.to_string());
        let removed = remove_new_statistics(&writer).expect("removed");
        let reading = open(&path, Access::ReadOnly).map(|_| ());
        assert_eq!(
            (
                planned_with,
                refused.is_some(),
                removed,
                end_search_plan(&writer),
                reading.map_err(|e| e.to_string()),
                statistics_tables(&path)
            ),
            (
                vec![
                    "SCAN episode".to_owned(),
                    "USE TEMP B-TREE FOR ORDER BY".to_owned()
                ],
                true,
                Some(vec!["sqlite_stat1", "sqlite_stat4"]),
                vec!["SEARCH episode USING COVERING INDEX episode_end (end_ts>?)".to_owned()],
                Ok(()),
                Vec::<String>::new()
            )
        );
    }

    /// Item 632 (BC-3801): an index under a name reserved to SQLite (`sqlite_*`, written with `writable_schema`) is
    /// a foreign object. The check left every such name out, so the file opened and SQLite planned with the index.
    #[test]
    fn an_index_under_a_reserved_name_is_refused() {
        let dir = TestDir::new("db-reserved-index");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        Connection::open(&path)
            .expect("raw")
            .execute_batch(
                "CREATE INDEX hidden ON episode (start_ts);
                 PRAGMA writable_schema = ON;
                 UPDATE sqlite_schema SET name = 'sqlite_hidden',
                     sql = 'CREATE INDEX sqlite_hidden ON episode (start_ts)' WHERE name = 'hidden';",
            )
            .expect("hidden index");
        let reason = open(&path, Access::ReadOnly).err().map(|e| e.to_string());
        assert_eq!(
            reason.as_deref(),
            Some("schema differs from this build at sqlite_hidden")
        );
    }

    #[test]
    fn locked_down_features_are_refused() {
        let dir = TestDir::new("db-lockdown");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let attach = dir.join("attached.db");
        let sql = format!("ATTACH DATABASE '{}' AS other", attach.display());
        assert!(
            conn.execute_batch(&sql).is_err(),
            "ATTACH may not create a file"
        );
        assert!(!attach.exists());
        assert!(
            conn.query_row("SELECT \"text\"", [], |r| r.get::<_, String>(0))
                .is_err(),
            "double-quoted string literals are refused"
        );
        assert!(
            conn.query_row("SELECT load_extension('x')", [], |r| r.get::<_, i64>(0))
                .is_err(),
            "extension loading is compiled out"
        );
    }
}
