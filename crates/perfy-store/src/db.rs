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
//! `application_id` is Perfy's and its schema is exactly the one below; anything else is refused unchanged. One table
//! may be there or not: the damaged quarantine that the step to v3 set aside (`quarantine_step::SET_ASIDE`, BC-3976),
//! with exactly the text it has then.

use perfy_model::units::Unit;
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags};
use std::fmt;
use std::path::Path;
use std::sync::OnceLock;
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

/// The text of the `quarantine` table of schema v2, as SQLite stores it.
pub(crate) fn v2_quarantine() -> Result<&'static str, DbError> {
    expected_objects(2)?
        .iter()
        .find(|(_, name, _)| name == "quarantine")
        .map(|(_, _, sql)| sql.as_str())
        .ok_or_else(|| DbError::SchemaMismatch("quarantine".to_owned()))
}

/// Whether `object` is the one object that a file of schema v3 or later may hold besides those of its version: the
/// quarantine table of v2 that the step to v3 found damaged and renamed (`quarantine_step::replace`, BC-3976), whose
/// text is `v2`, that table's, under the new name, quoted as SQLite's ALTER TABLE writes it (test
/// `quarantine_step::tests::the_schema_check_accepts_no_other_table_than_the_one_set_aside`).
fn is_set_aside(object: &(String, String, String), v2: &str) -> bool {
    const NAME: &str = crate::quarantine_step::SET_ASIDE;
    let (kind, name, sql) = object;
    let stored = sql
        .strip_prefix("CREATE TABLE \"")
        .and_then(|s| s.strip_prefix(NAME))
        .and_then(|s| s.strip_prefix("\" "));
    kind == "table"
        && name == NAME
        && stored.is_some()
        && stored == v2.strip_prefix("CREATE TABLE quarantine ")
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
            | DbError::SettingNotApplied(_) => None,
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
    let conn = Connection::open_with_flags(path, flags)?;
    harden(&conn)?;
    match access {
        Access::ReadWrite => {
            if is_new(&conn)? {
                create(&conn)?;
            }
            check(&conn)?;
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
            check(&conn)?;
        }
    }
    Ok(conn)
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
    let conn = Connection::open_with_flags(path, flags)?;
    harden(&conn)?;
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    if app != APPLICATION_ID {
        return Err(DbError::ForeignDatabase(app));
    }
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if !(0..=SCHEMA_VERSION).contains(&version) {
        return Err(DbError::UnsupportedVersion(version));
    }
    check_objects(&conn, version)?;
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

/// A hardened read-only connection on the file at `path`, without the schema check of [`open`].
pub(crate) fn open_unchecked(path: &Path) -> Result<Connection, DbError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    harden(&conn)?;
    Ok(conn)
}

/// The application id and `user_version` of the file at `path`, read without the schema check of [`open`] (the
/// migration decides from them what to do).
pub fn probe(path: &Path) -> Result<(i64, i64), DbError> {
    let conn = open_unchecked(path)?;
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

/// The schema objects (type, name, SQL text) of a connection, sorted by name; SQLite's own objects and
/// automatic indexes are left out, but not an index with an SQL text under one of SQLite's names (item 632, BC-3801):
/// SQLite creates none, and a planted one would serve the store's reads. No single damaged bit of a genuine row makes
/// one: an automatic index holds NULL, whose serial type no flipped bit turns into a text's. Nothing else of the rows
/// left out is read, so none can fail the open.
fn schema_objects(conn: &Connection) -> Result<Vec<(String, String, String)>, DbError> {
    let mut statement = conn.prepare(
        "SELECT type, name, coalesce(sql, '') FROM sqlite_schema \
         WHERE name NOT LIKE 'sqlite\\_%' ESCAPE '\\' OR (type = 'index' AND typeof(sql) = 'text') \
         ORDER BY name",
    )?;
    let rows = statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// The tables of SQLite's planner statistics in the store of `conn` (item 632, BC-3800): `ANALYZE` and `PRAGMA optimize`
/// write them, which the store never runs and another program may. SQLite loads them with the schema on every
/// connection and plans with them, so a statement may take another index or a scan than the documents state. They are
/// left as they are (DEC-261), and the writer thread reports them.
pub(crate) fn planner_statistics(conn: &Connection) -> rusqlite::Result<Vec<&'static str>> {
    let mut held = conn.prepare("SELECT 1 FROM sqlite_schema WHERE name = ?1")?;
    let mut out = Vec::new();
    for name in ["sqlite_stat1", "sqlite_stat4"] {
        if held.exists([name])? {
            out.push(name);
        }
    }
    Ok(out)
}

/// Accepts the database only if it is Perfy's, of this schema version, with exactly this build's schema.
fn check(conn: &Connection) -> Result<(), DbError> {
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

/// The application id is Perfy's and the schema objects are exactly those of `version`, besides a quarantine table set
/// aside ([`is_set_aside`]).
fn check_objects(conn: &Connection, version: i64) -> Result<(), DbError> {
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    if app != APPLICATION_ID {
        return Err(DbError::ForeignDatabase(app));
    }
    let expected = expected_objects(version)?;
    let mut actual = schema_objects(conn)?;
    if version >= 3
        && actual
            .iter()
            .any(|(_, name, _)| name == crate::quarantine_step::SET_ASIDE)
    {
        let v2 = v2_quarantine()?;
        actual.retain(|o| !is_set_aside(o, v2));
    }
    if actual.as_slice() != expected {
        let name = actual
            .iter()
            .zip(expected.iter())
            .find(|(a, e)| a != e)
            .map(|(a, _)| a.1.clone())
            .unwrap_or_else(|| "the list of schema objects".to_owned());
        return Err(DbError::SchemaMismatch(name));
    }
    Ok(())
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

    /// Item 632 (BC-3800): a store that holds the tables of SQLite's planner statistics, genuine or not, opens for writing
    /// and for reading, and keeps them.
    #[test]
    fn a_store_with_planner_statistics_opens_and_keeps_them() {
        let outcomes: Vec<_> = [
            "ANALYZE",
            "CREATE TABLE sqlite_stat1(TBL, idx, stat, more)",
            "CREATE TABLE sqlite_stat3(tbl, idx, neq, nlt, ndlt, sample)",
        ]
        .into_iter()
        .map(|sql| {
            let dir = TestDir::new("db-632-statistics");
            let path = dir.join("perfy.db");
            drop(open(&path, Access::ReadWrite).expect("create"));
            let raw = Connection::open(&path).expect("raw");
            if sql == "ANALYZE" {
                raw.execute_batch(sql).expect("analyze");
            } else {
                // SQLite creates no object under its own names; a tool with a writable schema does.
                raw.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, false)
                    .expect("defensive off");
                raw.execute_batch(&format!(
                    "PRAGMA writable_schema = ON; \
                     CREATE TABLE planted (x); \
                     UPDATE sqlite_schema SET name = 'sqlite_stat', tbl_name = 'sqlite_stat', \
                     sql = '{sql}' WHERE name = 'planted'; \
                     UPDATE sqlite_schema SET name = '{name}', tbl_name = '{name}' WHERE name = 'sqlite_stat';",
                    name = if sql.contains("stat3") {
                        "sqlite_stat3"
                    } else {
                        "sqlite_stat1"
                    },
                ))
                .expect("plant");
            }
            drop(raw);
            let opened = [Access::ReadWrite, Access::ReadOnly]
                .map(|access| open(&path, access).map(|_| ()).map_err(|e| e.to_string()));
            let kept = Connection::open(&path)
                .expect("raw")
                .query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE name GLOB 'sqlite_stat*'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .expect("count");
            (opened, kept > 0)
        })
        .collect();
        assert_eq!(outcomes, vec![([Ok(()), Ok(())], true); 3]);
    }

    /// Item 632 (BC-3801): an index with an SQL text under one of SQLite's names, which SQLite never creates itself and
    /// which would serve the store's reads, is refused, the file unchanged.
    #[test]
    fn a_planted_index_under_a_reserved_name_is_refused() {
        let dir = TestDir::new("db-632-reserved-index");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        let raw = Connection::open(&path).expect("raw");
        raw.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, false)
            .expect("defensive off");
        raw.execute_batch(
            "CREATE INDEX planted ON raw_ticks (block_start); PRAGMA writable_schema = ON; \
             UPDATE sqlite_schema SET name = 'sqlite_planted', \
             sql = 'CREATE INDEX sqlite_planted ON raw_ticks (block_start)' WHERE name = 'planted';",
        )
        .expect("plant");
        drop(raw);
        let refused = [Access::ReadWrite, Access::ReadOnly].map(|access| {
            matches!(open(&path, access), Err(DbError::SchemaMismatch(name)) if name == "sqlite_planted")
        });
        assert_eq!(refused, [true, true]);
    }

    /// Item 632: every single bit of the type and of the table name (their serial types and their values) in the
    /// `sqlite_schema` rows of the automatic indexes, which SQLite and the schema check have no use for: the store opens
    /// for writing and for reading whenever the check before this item accepts its schema, which it does for every
    /// bit of the values.
    #[test]
    fn a_damaged_bit_in_the_schema_row_of_an_automatic_index_fails_no_open() {
        use crate::testutil::{KeyPart, flip_key_bit};
        let dir = TestDir::new("db-632-schema-bits");
        let path = dir.join("perfy.db");
        drop(open(&path, Access::ReadWrite).expect("create"));
        // The statement of the check before this item, on a connection of its own.
        let before = |path: &Path| -> Option<Vec<(String, String, String)>> {
            Connection::open(path)
                .ok()?
                .prepare(
                    "SELECT type, name, coalesce(sql, '') FROM sqlite_schema \
                     WHERE name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name",
                )
                .ok()?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .ok()?
                .collect::<Result<_, _>>()
                .ok()
        };
        let expected = before(&path).expect("schema");
        let rows: Vec<(i64, i64, i64)> = Connection::open(&path)
            .expect("raw")
            .prepare(
                "SELECT rowid, length(type), length(tbl_name) FROM sqlite_schema WHERE sql IS NULL",
            )
            .expect("prepare")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows");
        assert!(rows.len() >= 10, "automatic indexes: {}", rows.len());
        let intact = std::fs::read(&path).expect("read");
        let every_bit = |(rowid, kind, table): (i64, i64, i64)| {
            let dir = TestDir::new("db-632-schema-row");
            let path = dir.join("perfy.db");
            let (mut accepted, mut failed) = (0, Vec::new());
            for (column, length) in [(0, kind), (2, table)] {
                let bits = u32::try_from(length).expect("length") * 8;
                let bits = (0..8)
                    .map(|bit| (KeyPart::Type, bit))
                    .chain((0..bits).map(|bit| (KeyPart::Value, bit)));
                for (part, bit) in bits {
                    std::fs::write(&path, &intact).expect("intact");
                    flip_key_bit(&path, "sqlite_schema", rowid, column, part, bit);
                    if before(&path).as_ref() != Some(&expected) {
                        assert_eq!(
                            part,
                            KeyPart::Type,
                            "row {rowid}, column {column}, bit {bit}"
                        );
                        continue;
                    }
                    accepted += 1;
                    for access in [Access::ReadWrite, Access::ReadOnly] {
                        if let Err(e) = open(&path, access) {
                            failed.push((rowid, column, part, bit, e.to_string()));
                        }
                    }
                }
            }
            (accepted, failed)
        };
        let every_bit = &every_bit;
        let outcomes: Vec<_> = std::thread::scope(|s| {
            let threads: Vec<_> = rows
                .into_iter()
                .map(|row| s.spawn(move || every_bit(row)))
                .collect();
            threads
                .into_iter()
                .map(|t| t.join().expect("thread"))
                .collect()
        });
        let accepted: i32 = outcomes.iter().map(|o| o.0).sum();
        let failed: Vec<_> = outcomes.into_iter().flat_map(|o| o.1).collect();
        assert!(accepted > 1_000, "{accepted}");
        assert_eq!(failed, Vec::new());
    }
}
