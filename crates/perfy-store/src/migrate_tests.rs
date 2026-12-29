//! The migration: every older blob version of the goldens moves to the current one with the same values, a
//! current blob is left as it is, a database is migrated once, and the version checks refuse what this build
//! cannot migrate.

use super::*;
use crate::labels::tests::{golden_session, session};
use crate::testutil::{
    BASE, HOUR, SECOND, V3_COLUMNS_DROPPED, fixture, frame, make_older, no_flush,
};
use crate::writer::StagePolicy;
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_testkit::TestDir;
use perfy_testkit::golden::from_hex_dump;

fn golden(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(name);
    from_hex_dump(&std::fs::read_to_string(path).expect("golden"))
}

/// Every blob golden of the store: its kind and the format version it has.
const GOLDENS: &[(Blob, &str, u8)] = &[
    (Blob::Stage, "stage-v0.hex", 0),
    (Blob::Stage, "stage-v1.hex", 1),
    (Blob::Stage, "stage-v2.hex", 2),
    (Blob::Stage, "stage-v3.hex", 3),
    (Blob::Chunk, "chunk-v0-empty.hex", 0),
    (Blob::Chunk, "chunk-v0-const.hex", 0),
    (Blob::Chunk, "chunk-v0-rle.hex", 0),
    (Blob::Chunk, "chunk-v0-for64.hex", 0),
    (Blob::Ticks, "ticks-v0.hex", 0),
    (Blob::Rollup, "rollup-l1-v0.hex", 0),
    (Blob::Rollup, "rollup-l2-v0.hex", 0),
    (Blob::Processes, "proc-block-v0.hex", 0),
    (Blob::Processes, "proc-block-v1.hex", 1),
    (Blob::Processes, "proc-block-v2.hex", 2),
    (Blob::Processes, "proc-block-v3.hex", 3),
    (Blob::SessionSummary, "session-summary-v1.hex", 1),
    (Blob::SessionSummary, "session-summary-v2.hex", 2),
    (Blob::SessionSummary, "session-summary-v3.hex", 3),
    (Blob::SessionSummary, "session-summary-v4.hex", 4),
];

/// The decoded content of a blob, for comparison.
fn decoded(blob: Blob, bytes: &[u8]) -> String {
    match blob {
        Blob::Stage => format!("{:?}", decode_stage(bytes).expect("stage")),
        Blob::Chunk => format!("{:?}", decode_chunk(bytes).expect("chunk")),
        Blob::Ticks => format!("{:?}", decode_ticks(bytes).expect("ticks")),
        Blob::Rollup => format!("{:?}", rollup::decode(bytes).expect("rollup")),
        Blob::Processes => format!("{:?}", decode_proc_block(bytes).expect("processes")),
        Blob::SessionSummary => {
            let mut row = golden_session();
            row.states.clear();
            row.limiters.clear();
            row.peaks.clear();
            row.means.clear();
            row.top.clear();
            row.fps_p50 = None;
            row.fps_p1 = None;
            row.game = None;
            row.fps_capped = None;
            labels::decode_summary(&mut row, bytes).expect("summary");
            format!("{row:?}")
        }
    }
}

#[test]
fn every_golden_moves_to_the_current_version_with_the_same_values() {
    for blob in Blob::ALL {
        assert!(
            GOLDENS
                .iter()
                .any(|(b, _, v)| *b == blob && *v == blob.current()),
            "{blob:?}: a golden of the current version"
        );
    }
    for &(blob, name, version) in GOLDENS {
        let old = golden(name);
        assert_eq!(blob.version_of(&old), Some(version), "{name}");
        let out = reencode(blob, &old).expect(name);
        if version == blob.current() {
            assert_eq!(out, None, "{name}: a current blob is left as it is");
            continue;
        }
        let new = out.unwrap_or_else(|| panic!("{name}: an older blob is written again"));
        assert_eq!(blob.version_of(&new), Some(blob.current()), "{name}");
        assert_eq!(decoded(blob, &new), decoded(blob, &old), "{name}: values");
        assert_eq!(reencode(blob, &new), Ok(None), "{name}: once only");
    }
}

#[test]
fn an_undecodable_blob_is_an_error_not_a_panic() {
    let mut bad = golden("proc-block-v1.hex");
    if let Some(b) = bad.get_mut(10) {
        *b ^= 0xFF;
    }
    assert!(reencode(Blob::Processes, &bad).is_err(), "the CRC fails");
    assert!(reencode(Blob::SessionSummary, &[9]).is_err());
}

#[test]
fn the_schema_version_check_refuses_newer_files_and_missing_steps() {
    assert!(matches!(schema_steps(0, 0), Ok(steps) if steps.is_empty()));
    assert!(matches!(schema_steps(2, 2), Ok(steps) if steps.is_empty()));
    assert!(matches!(
        schema_steps(3, 2),
        Err(MigrateError::Newer { file: 3, build: 2 })
    ));
    assert!(matches!(schema_steps(0, 1), Ok(steps) if steps.len() == 1 && steps[0].from == 0));
    assert!(matches!(schema_steps(1, 2), Ok(steps) if steps.len() == 1 && steps[0].from == 1));
    assert!(matches!(schema_steps(0, 2), Ok(steps) if steps.iter().map(|s| s.from).eq([0, 1])));
    assert!(matches!(schema_steps(2, 3), Ok(steps) if steps.len() == 1 && steps[0].from == 2));
    assert!(matches!(schema_steps(3, 4), Err(MigrateError::NoStep(3))));
}

/// The version of the file and the rows of the tables, read without the store's checks.
fn raw(path: &Path) -> (i64, Vec<String>) {
    let c =
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).expect("raw");
    let v: i64 = c
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .expect("version");
    // The process blobs are compared decoded: the migration writes them again at the current version. The
    // rewrite's own mark (R2-F02) is the one row a migration adds.
    let mark = format!(r#"Text("job")|Text("{REWRITE_KEY}")"#);
    let rows = crate::testutil::dump(&c)
        .into_iter()
        .filter(|row| !row.starts_with(r#"Text("proc_block")"#) && !row.starts_with(&mark))
        .collect();
    (v, rows)
}

/// The freeze (M2c): a v0 database written by the current writer (v1 kept the objects of v0; only
/// `user_version` was 0; the v2 table dropped) is refused by `db::open`, moves to the current schema with its
/// older blobs re-encoded and the same rows, and a second run changes nothing.
#[test]
fn a_v0_database_moves_to_the_current_schema_once_with_the_same_values() {
    let dir = TestDir::new("migrate-v0");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    for i in 0..20 {
        let f = frame(
            GroupId(1),
            BASE + 4 * HOUR - 10 * SECOND + i * SECOND,
            &[(s, Some(i as f64), SampleFlags::NONE)],
        );
        w.accept(&f).expect("accept");
    }
    assert!(w.record_session(session(0, 600)));
    w.stage().expect("stage");
    let conn = w.connection();
    conn.execute(
        "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) VALUES (1, 0, 2, 4, ?1)",
        [golden("proc-block-v2.hex")],
    )
    .expect("older process block");
    make_older(conn, 0);
    drop(w);
    let path = dir.join("perfy.db");
    let (version, before) = raw(&path);
    assert_eq!(version, 0);
    assert!(matches!(
        db::open(&path, Access::ReadOnly),
        Err(DbError::UnsupportedVersion(0))
    ));
    let planned = plan(&path).expect("plan");
    assert_eq!(planned.steps.len(), 3, "{planned:?}");
    assert_eq!(planned.to_rewrite(), 1, "{planned:?}");
    let report = migrate(&path).expect("migrate");
    assert_eq!(report.steps.len(), 3);
    assert_eq!(report.rewritten, BTreeMap::from([(Blob::Processes, 1)]));
    let conn = db::open(&path, Access::ReadOnly).expect("a current file opens");
    let blob: Vec<u8> = conn
        .query_row(
            "SELECT data FROM proc_block WHERE block_start = 0",
            [],
            |r| r.get(0),
        )
        .expect("process block");
    assert_eq!(
        Blob::Processes.version_of(&blob),
        Some(procs::BLOCK_VERSION)
    );
    assert_eq!(
        decode_proc_block(&blob).expect("current"),
        decode_proc_block(&golden("proc-block-v2.hex")).expect("v2"),
        "the process rows"
    );
    drop(conn);
    let (version, after) = raw(&path);
    assert_eq!(version, db::SCHEMA_VERSION);
    assert_eq!(after, before, "the same rows and samples");
    assert!(plan(&path).expect("plan").is_noop());
    assert_eq!(migrate(&path).expect("again"), Report::default());
}

/// A crash inside the v0 to v1 step (failpoint `migrate.before_commit`, BC-660) leaves the file at version
/// 0, and the next run moves it to the current version.
#[test]
fn a_crash_in_the_schema_step_leaves_version_0() {
    let dir = TestDir::new("migrate-v0-crash");
    let path = dir.join("perfy.db");
    {
        let conn = db::open(&path, Access::ReadWrite).expect("create");
        make_older(&conn, 0);
    }
    assert_eq!(crash_migration(&path), Some(crate::failpoint::EXIT_CODE));
    assert_eq!(db::probe(&path).expect("probe").1, 0, "still version 0");
    assert_eq!(migrate(&path).expect("migrate").steps.len(), 3);
    assert_eq!(db::probe(&path).expect("probe").1, db::SCHEMA_VERSION);
}

/// G-01 (item 409): a store of schema v1 with data in every kind of table opens after the step to v2 with the same
/// rows, an empty `system_event` table that takes the reader's batches, and the writer resumes on it; a crash inside
/// the step leaves version 1 without the table, and the next run adds it (and the columns of v3, item 529).
#[test]
fn a_v1_store_moves_to_v2_and_keeps_its_data() {
    let dir = TestDir::new("migrate-v1");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    for i in 0..20 {
        let f = frame(
            GroupId(1),
            BASE + 4 * HOUR - 10 * SECOND + i * SECOND,
            &[(s, Some(i as f64), SampleFlags::NONE)],
        );
        w.accept(&f).expect("accept");
    }
    assert!(w.record_session(session(0, 600)));
    w.stage().expect("stage");
    let conn = w.connection();
    crate::event::insert(
        conn,
        &crate::event::Event::Suspend {
            ts: Timestamp::from_micros(BASE),
        },
    )
    .expect("event");
    make_older(conn, 1);
    drop(w);
    let path = dir.join("perfy.db");
    let (version, before) = raw(&path);
    assert_eq!(version, 1);
    let history = |path: &Path| {
        crate::testutil::dump_history(&db::open_older(path, Access::ReadOnly).expect("open"))
    };
    let history_before = history(&path);
    assert!(matches!(
        db::open(&path, Access::ReadOnly),
        Err(DbError::UnsupportedVersion(1))
    ));
    assert_eq!(crash_migration(&path), Some(crate::failpoint::EXIT_CODE));
    assert_eq!(db::probe(&path).expect("probe").1, 1, "still version 1");
    assert_eq!(raw(&path).1, before, "the crash changed nothing");
    assert_eq!(
        migrate_schema(&path).expect("the schema steps").steps,
        [
            "schema v1 to v2 (G-01: the system_event table of the System-log events)",
            "schema v2 to v3 (item 529: the group, series and block end of a quarantined raw row)"
        ]
    );
    let (version, after) = raw(&path);
    assert_eq!(version, 3);
    assert_eq!(after, before, "the same rows and samples");
    assert_eq!(
        history(&path),
        history_before,
        "the same events and sessions"
    );
    let mut conn = db::open(&path, Access::ReadWrite).expect("a v2 file opens");
    let batch = crate::system_event::Batch {
        events: vec![crate::system_event::EventRow {
            ts: Timestamp::from_micros(BASE + HOUR),
            kind: 4,
            record: 7,
        }],
        from: Timestamp::from_micros(BASE),
        until: Timestamp::from_micros(BASE + 2 * HOUR),
        position: None,
    };
    assert_eq!(
        crate::system_event::record(&mut conn, &batch)
            .expect("the table takes a batch")
            .stored,
        1
    );
    // keeps FULL: only the check that the writer resumes after the step; it writes nothing more.
    crate::writer::Writer::resume(conn, StagePolicy::default()).expect("the writer resumes");
}

/// Item 529: a store of schema v2 with a raw chunk moved to quarantine (a row of v2, without group, series or block
/// end) moves to v3 with the same rows: a crash inside the step (failpoint `migrate.before_commit`) leaves version 2
/// unchanged, and the next run adds the columns. The row moved before keeps no series, so it is not among the
/// quarantined blocks of its series and stays listed by its start alone (item 513's rule, `quarantine::rows_in`); a
/// chunk moved by the writer on the migrated store keeps its group, series and block end.
#[test]
fn a_v2_store_moves_to_v3_and_keeps_its_quarantine_rows() {
    use crate::quarantine::{self, CorruptRow, Origin, QuarantinedBlock};
    let dir = TestDir::new("migrate-v2");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    // One tick in each of three 4 h blocks, and one in a fourth that seals the third.
    for block in 0..4 {
        let f = frame(
            GroupId(1),
            BASE + block * 4 * HOUR,
            &[(s, Some(1.0), SampleFlags::NONE)],
        );
        w.accept(&f).expect("accept");
    }
    w.stage().expect("stage");
    let chunk = |w: &crate::writer::Writer, block: i64| -> i64 {
        w.connection()
            .query_row(
                "SELECT id FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
                (i64::from(s.0), BASE + block * 4 * HOUR),
                |r| r.get(0),
            )
            .expect("chunk")
    };
    let (first, second) = (chunk(&w, 0), chunk(&w, 1));
    let conn = w.connection();
    make_older(conn, 2);
    // The first block's chunk moved to quarantine as a v2 build moved it.
    conn.execute(
        "INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES (?1, 'raw_chunk', ?2, 'a v2 move', x'00')",
        (BASE, first),
    )
    .expect("a v2 quarantine row");
    conn.execute("DELETE FROM raw_chunk WHERE id = ?1", [first])
        .expect("moved");
    drop(w);
    let path = dir.join("perfy.db");
    let (version, before) = raw(&path);
    assert_eq!(version, 2);
    let quarantine_rows = |path: &Path| -> Vec<String> {
        let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("raw");
        let mut st = c
            .prepare("SELECT * FROM quarantine ORDER BY id")
            .expect("prepare");
        let n = st.column_count();
        st.query_map([], |r| {
            (0..n)
                .map(|i| {
                    r.get::<_, rusqlite::types::Value>(i)
                        .map(|v| format!("{v:?}"))
                })
                .collect::<Result<Vec<_>, _>>()
                .map(|v| v.join("|"))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
    };
    let quarantine_before = quarantine_rows(&path);
    assert_eq!(crash_migration(&path), Some(crate::failpoint::EXIT_CODE));
    assert_eq!(db::probe(&path).expect("probe").1, 2, "still version 2");
    assert_eq!(
        (raw(&path).1, quarantine_rows(&path)),
        (before.clone(), quarantine_before.clone()),
        "the crash changed nothing"
    );
    assert_eq!(
        migrate_schema(&path).expect("the schema step").steps,
        ["schema v2 to v3 (item 529: the group, series and block end of a quarantined raw row)"]
    );
    let (version, after) = raw(&path);
    let older: Vec<String> = quarantine_before
        .iter()
        .map(|row| format!("{row}|Null|Null|Null"))
        .collect();
    assert_eq!(
        (version, after, quarantine_rows(&path)),
        (3, before, older),
        "the same rows, the older one without group, series or block end"
    );
    let mut w = crate::writer::Writer::resume(
        db::open(&path, Access::ReadWrite).expect("a v3 file opens"),
        StagePolicy::default(),
    )
    .expect("the writer resumes");
    crate::testutil::no_flush(&w);
    let moved = w
        .quarantine(&[CorruptRow {
            origin: Origin::RawChunk,
            id: second,
            ts: Timestamp::from_micros(BASE + 4 * HOUR),
            reason: "a v3 move".to_owned(),
        }])
        .expect("quarantine");
    let day = (
        Timestamp::from_micros(BASE),
        Timestamp::from_micros(BASE + 24 * HOUR),
    );
    let blocks = quarantine::raw_blocks_of(w.connection(), GroupId(1), s, day.0, day.1, 16)
        .expect("blocks")
        .blocks;
    let listed = quarantine::rows_in(w.connection(), Origin::RawChunk, day.0, day.1, 16)
        .expect("rows")
        .rows
        .len();
    assert_eq!(
        (moved, blocks, listed),
        (
            1,
            vec![QuarantinedBlock {
                ts: Timestamp::from_micros(BASE + 4 * HOUR),
                end: Timestamp::from_micros(BASE + 8 * HOUR),
                reason: "a v3 move".to_owned(),
                chunk: true,
            }],
            2
        )
    );
}

#[test]
fn a_foreign_file_is_refused_unchanged() {
    let dir = TestDir::new("migrate-foreign");
    let path = dir.join("other.db");
    {
        let c = Connection::open(&path).expect("create");
        c.execute_batch("CREATE TABLE t (x INTEGER); PRAGMA application_id = 7;")
            .expect("schema");
    }
    let before = std::fs::read(&path).expect("read");
    assert!(matches!(plan(&path), Err(MigrateError::Foreign(7))));
    assert!(matches!(migrate(&path), Err(MigrateError::Foreign(7))));
    assert_eq!(std::fs::read(&path).expect("read"), before);
}

/// A store with blobs of older versions (written by earlier builds: the goldens put in place of the current
/// ones) is migrated to the current versions; the plan shows it before and nothing after; a second run is a
/// no-op.
#[test]
fn a_database_with_older_blobs_is_migrated_once() {
    let dir = TestDir::new("migrate-db");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    for i in 0..20 {
        let f = frame(
            GroupId(1),
            BASE + 4 * HOUR - 10 * SECOND + i * SECOND,
            &[(s, Some(i as f64), SampleFlags::NONE)],
        );
        w.accept(&f).expect("accept");
    }
    assert!(w.record_session(session(0, 600)));
    w.stage().expect("stage");
    let conn = w.connection();
    conn.execute(
        "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) VALUES (1, 0, 2, 4, ?1)",
        [golden("proc-block-v1.hex")],
    )
    .expect("older process block");
    conn.execute(
        "UPDATE workload_session SET summary = ?1",
        [golden("session-summary-v1.hex")],
    )
    .expect("older summary");
    conn.execute(
        "UPDATE stage SET data = ?1 WHERE id = (SELECT min(id) FROM stage)",
        [golden("stage-v2.hex")],
    )
    .expect("older stage row");
    drop(w);
    let path = dir.join("perfy.db");
    let before = plan(&path).expect("plan");
    assert_eq!(before.to_rewrite(), 3, "{before:?}");
    assert!(!before.is_noop());
    let report = migrate(&path).expect("migrate");
    assert_eq!(
        report.rewritten,
        BTreeMap::from([
            (Blob::Stage, 1),
            (Blob::Processes, 1),
            (Blob::SessionSummary, 1)
        ])
    );
    let after = plan(&path).expect("plan");
    assert!(after.is_noop(), "{after:?}");
    assert!(
        after
            .blobs
            .keys()
            .all(|(blob, v)| *v == Some(blob.current())),
        "{after:?}"
    );
    assert!(migrate(&path).expect("again").rewritten.is_empty());
    let read = crate::labels::sessions(
        &db::open(&path, Access::ReadOnly).expect("open"),
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .expect("sessions");
    assert_eq!(read.rows[0].peaks, golden_session().peaks, "values kept");
    assert!(
        read.rows[0].means.is_empty(),
        "a version 1 summary has no means"
    );
}

const CHILD_DB: &str = "PERFY_STORE_MIGRATE_DB";
const CHILD_TEST: &str = "migrate::tests::migrate_child";

/// The child of the crash tests: migrates the database named by `PERFY_STORE_MIGRATE_DB`.
#[test]
fn migrate_child() {
    let Ok(target) = std::env::var(CHILD_DB) else {
        return; // Only a crash test runs this as its child.
    };
    let _ = migrate(Path::new(&target));
}

/// Runs [`migrate_child`] on `path` with the migration failpoint armed; returns its exit code.
pub(crate) fn crash_migration(path: &Path) -> Option<i32> {
    std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([CHILD_TEST, "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD_DB, path)
        .env(crate::failpoint::ENV, FAILPOINT)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("child")
        .code()
}

/// BC-660: the migration's failpoint can be armed (it is a registered failpoint name), and a crash inside a
/// rewrite transaction leaves the older blob, which the next run rewrites.
#[test]
fn a_crash_in_the_blob_rewrite_leaves_the_older_blob() {
    let dir = TestDir::new("migrate-crash");
    // keeps FULL: a crash test (BC-660).
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    w.connection()
        .execute(
            "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) VALUES (1, 0, 2, 4, ?1)",
            [golden("proc-block-v1.hex")],
        )
        .expect("older process block");
    drop(w);
    let path = dir.join("perfy.db");
    assert_eq!(
        crash_migration(&path),
        Some(crate::failpoint::EXIT_CODE),
        "the child stopped at the failpoint"
    );
    assert_eq!(
        plan(&path).expect("plan").to_rewrite(),
        1,
        "nothing committed"
    );
    assert_eq!(
        migrate(&path).expect("migrate").rewritten,
        BTreeMap::from([(Blob::Processes, 1)])
    );
}

/// T4-F02: a blob that does not decode (here a process block whose CRC fails, between two older blocks) does
/// not stop the migration: it is moved to quarantine, every other older blob of its table and of the later
/// tables is rewritten, and the next run is a no-op. A session summary cannot be quarantined: it is skipped
/// and counted.
#[test]
fn an_undecodable_blob_is_quarantined_and_the_migration_goes_on() {
    let dir = TestDir::new("migrate-corrupt");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert!(w.record_session(session(0, 600)));
    assert!(w.record_session(session(600, 1200)));
    w.stage().expect("stage");
    let mut bad = golden("proc-block-v1.hex");
    if let Some(b) = bad.get_mut(10) {
        *b ^= 0xFF;
    }
    let conn = w.connection();
    for (start, data) in [
        (0, golden("proc-block-v1.hex")),
        (1, bad),
        (2, golden("proc-block-v1.hex")),
    ] {
        conn.execute(
            "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) VALUES (1, ?1, 2, 4, ?2)",
            (start, data),
        )
        .expect("process block");
    }
    conn.execute(
        "UPDATE workload_session SET summary = ?1 WHERE id = (SELECT min(id) FROM workload_session)",
        [golden("session-summary-v1.hex")],
    )
    .expect("older summary");
    conn.execute(
        "UPDATE workload_session SET summary = X'01FFFF' WHERE id = (SELECT max(id) FROM workload_session)",
        [],
    )
    .expect("undecodable summary");
    drop(w);
    let path = dir.join("perfy.db");
    let report = migrate(&path).expect("the migration goes on");
    assert_eq!(
        (
            report.rewritten,
            report.quarantined,
            report.skipped.keys().copied().collect::<Vec<_>>()
        ),
        (
            BTreeMap::from([(Blob::Processes, 2), (Blob::SessionSummary, 1)]),
            BTreeMap::from([(Blob::Processes, 1)]),
            vec![Blob::SessionSummary]
        )
    );
    let conn = db::open(&path, Access::ReadOnly).expect("open");
    let quarantined: (String, i64) = conn
        .query_row("SELECT origin, count(*) FROM quarantine", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("quarantine");
    assert_eq!(quarantined, ("proc_block".to_owned(), 1));
    drop(conn);
    let again = migrate(&path).expect("again");
    assert_eq!(
        (
            again.rewritten.len(),
            again.quarantined.len(),
            again.skipped.len()
        ),
        (0, 0, 1),
        "a second run rewrites nothing and skips the summary again"
    );
    // Track S follow-up 5: the plan counts the summary it cannot rewrite apart, so it reports a no-op.
    let after = plan(&path).expect("plan");
    assert_eq!(
        (
            after.is_noop(),
            after.undecodable.clone(),
            after.to_rewrite()
        ),
        (true, BTreeMap::from([(Blob::SessionSummary, 1)]), 0),
        "{after:?}"
    );
}
/// T4-F02: a blob newer than this build writes is not taken for a corrupt one: the migration stops before any
/// write of its batch, and nothing is quarantined.
#[test]
fn a_newer_blob_stops_the_migration_and_is_not_quarantined() {
    let dir = TestDir::new("migrate-newer-blob");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let mut newer = golden("proc-block-v1.hex");
    if let Some(v) = newer.get_mut(3) {
        *v = procs::BLOCK_RENDER_VERSION + 1;
    }
    for (start, data) in [(0, golden("proc-block-v1.hex")), (1, newer)] {
        w.connection()
            .execute(
                "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) VALUES (1, ?1, 2, 4, ?2)",
                (start, data),
            )
            .expect("process block");
    }
    drop(w);
    let path = dir.join("perfy.db");
    let before = plan(&path).expect("plan");
    let stopped = migrate(&path);
    assert!(
        matches!(stopped, Err(MigrateError::NewerBlob { blob: Blob::Processes, version, .. }) if version == procs::BLOCK_RENDER_VERSION + 1),
        "{stopped:?}"
    );
    assert_eq!(
        plan(&path).expect("plan"),
        before,
        "nothing of the batch was written"
    );
    let conn = db::open(&path, Access::ReadOnly).expect("open");
    let quarantined: i64 = conn
        .query_row("SELECT count(*) FROM quarantine", [], |r| r.get(0))
        .expect("quarantine");
    assert_eq!(quarantined, 0);
}

/// Freeze review I5: a blob newer than this build is not counted as rows to rewrite; the plan counts it apart
/// and is not a no-op, since the migration stops at it.
#[test]
fn a_newer_blob_is_counted_apart_from_the_rows_to_rewrite() {
    let dir = TestDir::new("migrate-newer-plan");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let mut newer = golden("proc-block-v1.hex");
    if let Some(v) = newer.get_mut(3) {
        *v = procs::BLOCK_RENDER_VERSION + 1;
    }
    w.connection()
        .execute(
            "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) VALUES (1, 0, 2, 4, ?1)",
            [newer],
        )
        .expect("process block");
    drop(w);
    let p = plan(&dir.join("perfy.db")).expect("plan");
    assert_eq!((p.to_rewrite(), p.newer(), p.is_noop()), (0, 1, false));
}

/// T4-F07: a file with Perfy's application id and schema version 0 whose objects differ from this build's (an
/// extra trigger, an extra view, a table with an added column) is refused by `db::open_older`, so neither the
/// plan nor the migration reads or changes it.
#[test]
fn an_older_file_with_changed_objects_is_refused_unchanged() {
    for (name, change) in [
        (
            "trigger",
            "CREATE TRIGGER extra AFTER INSERT ON event BEGIN SELECT 1; END;",
        ),
        ("view", "CREATE VIEW extra AS SELECT 1;"),
        ("column", "ALTER TABLE event ADD COLUMN extra INTEGER;"),
    ] {
        let dir = TestDir::new(&format!("migrate-objects-{name}"));
        let path = dir.join("perfy.db");
        drop(db::open(&path, Access::ReadWrite).expect("create"));
        {
            // A v0 file (without the table v2 added) with one object changed.
            let raw = Connection::open(&path).expect("raw");
            raw.execute_batch(&format!(
                "{V3_COLUMNS_DROPPED} DROP TABLE system_event; {change} PRAGMA user_version = 0;"
            ))
            .expect("change");
        }
        assert_eq!(
            db::probe(&path).expect("probe"),
            (db::APPLICATION_ID, 0),
            "{name}"
        );
        let before = std::fs::read(&path).expect("read");
        for access in [Access::ReadOnly, Access::ReadWrite] {
            assert!(
                matches!(
                    db::open_older(&path, access),
                    Err(db::DbError::SchemaMismatch(_))
                ),
                "{name} {access:?}"
            );
        }
        assert!(
            matches!(
                plan(&path),
                Err(MigrateError::Db(db::DbError::SchemaMismatch(_)))
            ),
            "{name}: plan"
        );
        assert!(
            matches!(
                migrate(&path),
                Err(MigrateError::Db(db::DbError::SchemaMismatch(_)))
            ),
            "{name}: migrate"
        );
        assert_eq!(
            std::fs::read(&path).expect("read"),
            before,
            "{name}: unchanged"
        );
    }
}

/// The store of [`fixture`] with three process blocks of version 1 and its writer dropped.
fn store_with_older_blocks(dir: &TestDir) -> std::path::PathBuf {
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    for start in 0..3 {
        w.connection()
            .execute(
                "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) VALUES (1, ?1, 2, 4, ?2)",
                (start, golden("proc-block-v1.hex")),
            )
            .expect("older process block");
    }
    drop(w);
    dir.join("perfy.db")
}

/// BC-701, BC-3977: one damaged row of a table does not stop the blob rewrite, nor the plan. A blob whose serial type
/// reads as a text or an integer is moved to quarantine, as one that does not decode; a row that SQLite does not write
/// again, because another of its columns holds a value of a wrong type, is left as it is with its older blob, which
/// every build decodes, and no plan counts it as work. The other rows are rewritten. Before, the plan and the rewrite
/// both failed on the first, and the rewrite failed on the second, in every run.
#[test]
fn one_damaged_row_does_not_stop_the_blob_rewrite() {
    use crate::testutil::loosened;
    let mut out = Vec::new();
    for damage in [
        "data = 'a text'",
        "data = 7",
        "row_count = 2.5",
        "tick_count = 'two'",
    ] {
        let dir = TestDir::new("migrate-damaged-row");
        let path = store_with_older_blocks(&dir);
        let changed = loosened(
            &path,
            "proc_block",
            (" CHECK (row_count >= 0)", ""),
            &format!("UPDATE proc_block SET {damage} WHERE block_start = 1"),
        );
        let planned = plan(&path).map(|p| p.to_rewrite());
        let report = migrate(&path);
        out.push((
            damage,
            changed,
            planned.map_err(|e| e.to_string()),
            report
                .map(|r| (r.rewritten, r.quarantined, r.skipped))
                .map_err(|e| e.to_string()),
            plan(&path).map(|p| p.is_noop()).map_err(|e| e.to_string()),
        ));
    }
    let two = || BTreeMap::from([(Blob::Processes, 2)]);
    let moved = || {
        Ok((
            two(),
            BTreeMap::from([(Blob::Processes, 1)]),
            BTreeMap::new(),
        ))
    };
    let left = || {
        Ok((
            two(),
            BTreeMap::new(),
            BTreeMap::from([(Blob::Processes, vec![2])]),
        ))
    };
    assert_eq!(
        out,
        [
            ("data = 'a text'", 1, Ok(3), moved(), Ok(true)),
            ("data = 7", 1, Ok(3), moved(), Ok(true)),
            ("row_count = 2.5", 1, Ok(2), left(), Ok(true)),
            ("tick_count = 'two'", 1, Ok(2), left(), Ok(true)),
        ]
    );
}

/// R2-F02: a writer opened on a store with older blobs rewrites them in its maintenance passes, never more
/// than its budget allows per pass (one row here, by count or by time), and sets the mark at the end, so the
/// next writer start does not scan again.
#[test]
fn the_writer_rewrites_older_blobs_within_its_budget_per_pass() {
    use crate::writer::Writer;
    let dir = TestDir::new("migrate-writer-budget");
    let path = store_with_older_blocks(&dir);
    let mut w = Writer::resume(
        db::open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    crate::testutil::no_flush(&w);
    assert!(w.rewrite_pending(), "no mark yet");
    let budgets = [
        Budget {
            rows: 1,
            time: Duration::MAX,
        },
        Budget {
            rows: usize::MAX,
            time: Duration::ZERO,
        },
    ];
    let mut per_pass = Vec::new();
    while w.rewrite_pending() && per_pass.len() < 10_000 {
        let budget = budgets[per_pass.len() % 2];
        let report = w.continue_rewrite(budget).expect("pass");
        per_pass.push(report.rewritten.values().sum::<u64>());
    }
    assert_eq!(
        (
            per_pass.iter().all(|n| *n <= 1),
            per_pass.iter().sum::<u64>(),
            w.rewrite_pending()
        ),
        (true, 3, false),
        "{per_pass:?}"
    );
    drop(w);
    assert!(plan(&path).expect("plan").is_noop());
    let again = Writer::resume(
        db::open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    crate::testutil::no_flush(&again);
    assert!(!again.rewrite_pending(), "the mark ends the rewrite");
}

/// R2-F02: the writer thread's maintenance pass carries the rewrite with the configured budget: its rows finish it
/// in one pass on this small store. FLAKY-LOAD (BC-2501): the budget's time is unlimited here, since 200 ms can end
/// a pass after one row on a loaded machine; the time limit has its own test above.
#[test]
fn a_maintenance_pass_rewrites_older_blobs() {
    use crate::writer::Writer;
    use crate::writer_thread::{ThreadConfig, spawn};
    let dir = TestDir::new("migrate-writer-thread");
    let path = store_with_older_blocks(&dir);
    let w = Writer::resume(
        db::open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    crate::testutil::no_flush(&w);
    let clock = std::sync::Arc::new(perfy_model::time::ManualClock::new(Timestamp::from_micros(
        BASE,
    )));
    let mut config = ThreadConfig::new(clock);
    config.maintenance_every = None;
    config.jobs.rewrite_budget = Budget {
        rows: crate::jobs::REWRITE_BUDGET_ROWS,
        time: Duration::MAX,
    };
    let handle = spawn(w, config).expect("spawn");
    let pass = handle.maintain().expect("maintain");
    handle.shutdown().expect("shutdown");
    assert_eq!(
        pass.rewrite.rewritten,
        BTreeMap::from([(Blob::Processes, 3)])
    );
}

/// The fact the commits of this crate rely on (bundled SQLite): a COMMIT that fails, here at a deferred foreign
/// key, leaves the transaction open, and every later BEGIN on the connection fails until it is rolled back.
#[test]
fn a_failed_commit_leaves_the_transaction_open_in_sqlite() {
    let dir = TestDir::new("commit-left-open");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let conn = w.connection();
    crate::testutil::fail_commits_writing(conn, &["job_state"]);
    conn.execute_batch("BEGIN IMMEDIATE").expect("begin");
    crate::jobs::set_mark(conn, "test/mark", Timestamp::from_micros(1)).expect("mark");
    let commit = conn.execute_batch("COMMIT").is_err();
    let nested = conn
        .execute_batch("BEGIN IMMEDIATE")
        .err()
        .map(|e| e.to_string());
    assert_eq!(
        (commit, conn.is_autocommit(), nested.as_deref()),
        (
            true,
            false,
            Some("cannot start a transaction within a transaction")
        )
    );
}

/// BC-2980: a rewrite pass whose position COMMIT fails rolls its transaction back, so the writer's connection,
/// which runs the pass, is not left inside it (every stage and seal commit would then fail until a restart).
#[test]
fn a_rewrite_pass_whose_position_commit_fails_leaves_no_transaction_open() {
    let dir = TestDir::new("rewrite-position-commit");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let conn = w.connection();
    crate::testutil::fail_commits_writing(conn, &["job_state"]);
    let mut cursor = Cursor::START;
    let pass = rewrite_pass(conn, &mut cursor, Budget::UNLIMITED, &mut Report::default());
    assert_eq!((pass.is_err(), conn.is_autocommit()), (true, true));
}

/// BC-2980: a rewrite batch whose COMMIT fails is rolled back: no transaction stays open and the rows keep their
/// older blob.
#[test]
fn a_rewrite_batch_whose_commit_fails_leaves_no_transaction_open() {
    let dir = TestDir::new("rewrite-batch-commit");
    let path = store_with_older_blocks(&dir);
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    crate::testutil::fail_commits_writing(&conn, &["proc_block"]);
    let mut cursor = Cursor::START;
    let pass = rewrite_pass(
        &conn,
        &mut cursor,
        Budget::UNLIMITED,
        &mut Report::default(),
    );
    let older: i64 = conn
        .query_row(
            "SELECT count(*) FROM proc_block WHERE data = ?1",
            [golden("proc-block-v1.hex")],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(
        (pass.is_err(), conn.is_autocommit(), older),
        (true, true, 3)
    );
}

/// Item 301 integration (BC-2990): the repair of the stored Ryzen Master records takes a maintenance pass of its own,
/// after the rewrite of older blobs: no pass that rewrites blobs (one row per pass here) runs the repair, and the pass
/// after the rewrite's end runs it (here it ends at once: the store holds no `rmsdk` sample). Before, the repair
/// spent its own budget in the passes of the rewrite.
#[test]
fn the_repair_waits_until_the_blob_rewrite_is_done() {
    use crate::writer::Writer;
    use crate::writer_thread::{ThreadConfig, spawn};
    let dir = TestDir::new("migrate-repair-after-rewrite");
    let path = store_with_older_blocks(&dir);
    let w = Writer::resume(
        db::open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    crate::testutil::no_flush(&w);
    let clock = std::sync::Arc::new(perfy_model::time::ManualClock::new(Timestamp::from_micros(
        BASE,
    )));
    let mut config = ThreadConfig::new(clock);
    config.maintenance_every = None;
    config.jobs.rewrite_budget = Budget {
        rows: 1,
        time: Duration::MAX,
    };
    let handle = spawn(w, config).expect("spawn");
    let mut rewritten = 0;
    let mut repaired_after = None;
    for pass in 1..=100 {
        let report = handle.maintain().expect("maintain");
        let blobs: u64 = report.rewrite.rewritten.values().sum();
        rewritten += blobs;
        let status = handle.status(Duration::from_secs(10)).expect("status");
        if status.repair.is_some() {
            assert_eq!(blobs, 0, "pass {pass} rewrote a blob and ran the repair");
            repaired_after = Some(rewritten);
            break;
        }
    }
    handle.shutdown().expect("shutdown");
    assert_eq!(
        repaired_after,
        Some(3),
        "the repair runs once the three older blobs are rewritten"
    );
}

/// Passes of one row until `n` blobs are rewritten; returns the passes' rewritten counts.
fn rewrite_until(w: &mut crate::writer::Writer, n: u64) -> u64 {
    let budget = Budget {
        rows: 1,
        time: Duration::MAX,
    };
    let mut done = 0;
    for _ in 0..10_000 {
        if done >= n || !w.rewrite_pending() {
            break;
        }
        done += w
            .continue_rewrite(budget)
            .expect("pass")
            .rewritten
            .values()
            .sum::<u64>();
    }
    done
}

/// The first process block back at version 1 (a probe: a rewrite that starts again from the first row rewrites
/// it once more).
fn reset_first_block(path: &std::path::Path) {
    let conn = db::open(path, Access::ReadWrite).expect("open");
    conn.execute(
        "UPDATE proc_block SET data = ?1 WHERE id = (SELECT min(id) FROM proc_block)",
        [golden("proc-block-v1.hex")],
    )
    .expect("probe");
}

/// Freeze review I2: the rewrite saves its position in `job_state` at each committed batch, so a writer
/// restarted after one block was rewritten goes on from there instead of rescanning from the first row.
#[test]
fn a_restarted_writer_continues_the_blob_rewrite_at_its_saved_position() {
    use crate::writer::Writer;
    let dir = TestDir::new("migrate-rewrite-position");
    let path = store_with_older_blocks(&dir);
    let resume = || {
        let w = Writer::resume(
            db::open(&path, Access::ReadWrite).expect("open"),
            StagePolicy::default(),
        )
        .expect("resume");
        crate::testutil::no_flush(&w);
        w
    };
    let mut w = resume();
    let first = rewrite_until(&mut w, 1);
    drop(w);
    reset_first_block(&path);
    let mut w = resume();
    let rest = rewrite_until(&mut w, u64::MAX);
    let pending = w.rewrite_pending();
    drop(w);
    let left: i64 = db::open(&path, Access::ReadOnly)
        .expect("open")
        .query_row(
            "SELECT count(*) FROM job_state WHERE name LIKE 'migrate/rewrite_%'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(
        (first, rest, pending, left),
        (1, 2, false, 0),
        "the restart rewrites only the two blocks after the saved position; the position is removed at the end"
    );
}

/// Freeze review I2: a position saved towards other blob versions (another build) is not used: the rewrite
/// starts from the first row.
#[test]
fn a_position_saved_for_other_blob_versions_is_not_used() {
    use crate::writer::Writer;
    let dir = TestDir::new("migrate-rewrite-other-target");
    let path = store_with_older_blocks(&dir);
    let resume = || {
        let w = Writer::resume(
            db::open(&path, Access::ReadWrite).expect("open"),
            StagePolicy::default(),
        )
        .expect("resume");
        crate::testutil::no_flush(&w);
        w
    };
    let mut w = resume();
    assert_eq!(rewrite_until(&mut w, 1), 1);
    drop(w);
    reset_first_block(&path);
    db::open(&path, Access::ReadWrite)
        .expect("open")
        .execute(
            "UPDATE job_state SET done_until = done_until + 1 WHERE name = ?1",
            [POSITION_TARGET_KEY],
        )
        .expect("other target");
    let mut w = resume();
    assert_eq!(rewrite_until(&mut w, u64::MAX), 3);
}

/// RND-SR-02: a version 4 process block (a RENDER run) is at a version this build writes: `reencode` leaves it, and
/// a migration rewrites nothing and keeps its bytes. Before, every rewrite pass decoded it and wrote the same bytes
/// back, counted as rewritten.
#[test]
fn a_version_4_process_block_is_current_and_left_as_it_is() {
    let mut ticks = procs::decode_proc_block(&golden("proc-block-v3.hex")).expect("v3 golden");
    let row = ticks
        .iter_mut()
        .flat_map(|t| t.rows.iter_mut())
        .next()
        .expect("a row");
    row.in_run = true;
    row.run_render = true;
    let v4 = procs::encode_proc_block(&ticks).expect("encode");
    assert_eq!(
        Blob::Processes.version_of(&v4),
        Some(procs::BLOCK_RENDER_VERSION)
    );
    assert_eq!(reencode(Blob::Processes, &v4), Ok(None));
    let dir = TestDir::new("migrate-v4-current");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    w.connection()
        .execute(
            "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) VALUES (1, 0, ?1, ?2, ?3)",
            (
                ticks.len() as i64,
                ticks.iter().map(|t| t.rows.len()).sum::<usize>() as i64,
                v4.clone(),
            ),
        )
        .expect("process block");
    drop(w);
    let path = dir.join("perfy.db");
    assert!(plan(&path).expect("plan").is_noop());
    let report = migrate(&path).expect("migrate");
    assert!(report.rewritten.is_empty(), "{report:?}");
    let conn = db::open(&path, Access::ReadOnly).expect("open");
    let stored: Vec<u8> = conn
        .query_row("SELECT data FROM proc_block", [], |r| r.get(0))
        .expect("block");
    assert_eq!(stored, v4, "the bytes stay");
}

/// RND-SR-10: a version 4 stage row (a process row in a RENDER run, still staged) is also at a version this build
/// writes: `reencode` leaves it, and a migration rewrites nothing and keeps its bytes.
#[test]
fn a_version_4_stage_row_is_current_and_left_as_it_is() {
    let mut groups = decode_stage(&golden("stage-v3.hex")).expect("v3 golden");
    let row = groups
        .iter_mut()
        .flat_map(|g| g.procs.iter_mut())
        .flat_map(|t| t.rows.iter_mut())
        .next()
        .expect("a process row");
    row.in_run = true;
    row.run_render = true;
    let v4 = encode_stage(&groups).expect("encode");
    assert_eq!(
        Blob::Stage.version_of(&v4),
        Some(crate::stage::RENDER_VERSION)
    );
    assert_eq!(reencode(Blob::Stage, &v4), Ok(None));
    let dir = TestDir::new("migrate-v4-stage");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    for i in 0..20 {
        let f = frame(
            GroupId(1),
            BASE + 4 * HOUR - 10 * SECOND + i * SECOND,
            &[(s, Some(i as f64), SampleFlags::NONE)],
        );
        w.accept(&f).expect("accept");
    }
    w.stage().expect("stage");
    w.connection()
        .execute(
            "UPDATE stage SET data = ?1 WHERE id = (SELECT min(id) FROM stage)",
            [v4.clone()],
        )
        .expect("stage row");
    drop(w);
    let path = dir.join("perfy.db");
    assert!(plan(&path).expect("plan").is_noop());
    let report = migrate(&path).expect("migrate");
    assert!(report.rewritten.is_empty(), "{report:?}");
    let conn = db::open(&path, Access::ReadOnly).expect("open");
    let stored: Vec<u8> = conn
        .query_row(
            "SELECT data FROM stage WHERE id = (SELECT min(id) FROM stage)",
            [],
            |r| r.get(0),
        )
        .expect("stage row");
    assert_eq!(stored, v4, "the bytes stay");
}

/// A store whose process blocks are the version 1 golden, as rows numbered `ids` (`i64::MIN` only another program
/// writes), with no rewrite mark yet.
fn store_with_numbered_older_blocks(dir: &TestDir, ids: &[i64]) -> std::path::PathBuf {
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    for (start, id) in ids.iter().enumerate() {
        w.connection()
            .execute(
                "INSERT INTO proc_block (id, sample_group, block_start, tick_count, row_count, data) \
                 VALUES (?1, 1, ?2, 2, 4, ?3)",
                (id, start as i64, golden("proc-block-v1.hex")),
            )
            .expect("older process block");
    }
    drop(w);
    dir.join("perfy.db")
}

/// Each process block's id and blob version.
fn block_versions(path: &std::path::Path) -> Vec<(i64, Option<u8>)> {
    let conn = db::open(path, Access::ReadOnly).expect("open");
    let mut st = conn
        .prepare("SELECT id, data FROM proc_block ORDER BY id")
        .expect("prepare");
    st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            Blob::Processes.version_of(&r.get::<_, Vec<u8>>(1)?),
        ))
    })
    .expect("query")
    .collect::<Result<_, _>>()
    .expect("rows")
}

/// BC-3320: the rewrite reads a table not started from its first row, the one numbered `i64::MIN` included. Before,
/// each table's scan started after `i64::MIN`, so that row kept its older blob while the rewrite set its done mark.
#[test]
fn the_rewrite_reaches_the_row_numbered_with_the_smallest_id() {
    let dir = TestDir::new("migrate-smallest-id");
    let path = store_with_numbered_older_blocks(&dir, &[i64::MIN, 7]);
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    let mut cursor = Cursor::START;
    let done = rewrite_pass(
        &conn,
        &mut cursor,
        Budget::UNLIMITED,
        &mut Report::default(),
    )
    .expect("pass");
    let current = Some(Blob::Processes.current());
    assert_eq!(
        (
            done,
            block_versions(&path),
            rewrite_needed(&conn).expect("mark")
        ),
        (true, vec![(i64::MIN, current), (7, current)], false)
    );
}

/// BC-3320: a position saved before the fix keeps its meaning. `i64::MIN`, the value of a table not started, reads
/// the table from its first row (the row numbered `i64::MIN` included, which is now rewritten); a row id means that
/// the rows up to it are done, and they are not read again.
#[test]
fn saved_positions_keep_their_meaning() {
    let older = Some(1);
    let current = Some(Blob::Processes.current());
    let kind = Blob::ALL
        .iter()
        .position(|b| *b == Blob::Processes)
        .expect("a kind");
    for (saved, expected) in [
        (
            i64::MIN,
            vec![(i64::MIN, current), (7, current), (9, current)],
        ),
        (7, vec![(i64::MIN, older), (7, older), (9, current)]),
    ] {
        let dir = TestDir::new("migrate-saved-position");
        let path = store_with_numbered_older_blocks(&dir, &[i64::MIN, 7, 9]);
        let conn = db::open(&path, Access::ReadWrite).expect("open");
        // As a build of this build's blob versions saves them: the tables before the process blocks done.
        let mut positions = vec![(POSITION_TARGET_KEY.to_owned(), versions_mark())];
        positions.extend(
            Blob::ALL[..kind]
                .iter()
                .map(|b| (position_key(*b), i64::MAX)),
        );
        positions.push((position_key(Blob::Processes), saved));
        for (key, value) in positions {
            crate::jobs::set_mark(&conn, &key, Timestamp::from_micros(value)).expect("position");
        }
        let mut cursor = saved_cursor(&conn).expect("cursor");
        rewrite_pass(
            &conn,
            &mut cursor,
            Budget::UNLIMITED,
            &mut Report::default(),
        )
        .expect("pass");
        assert_eq!(block_versions(&path), expected, "saved position {saved}");
    }
}

/// BC-3320: a pass that stops right after the row numbered `i64::MIN` saves the table's start (the value of a table
/// not started), so a writer restarted then reads that row again. It is already at this build's version, so each
/// row is rewritten once, and the passes go on past it.
#[test]
fn a_restart_after_the_row_numbered_with_the_smallest_id_rewrites_it_once() {
    use crate::writer::Writer;
    let dir = TestDir::new("migrate-smallest-id-restart");
    let path = store_with_numbered_older_blocks(&dir, &[i64::MIN, 7]);
    let resume = || {
        let w = Writer::resume(
            db::open(&path, Access::ReadWrite).expect("open"),
            StagePolicy::default(),
        )
        .expect("resume");
        crate::testutil::no_flush(&w);
        w
    };
    let mut w = resume();
    let first = rewrite_until(&mut w, 1);
    drop(w);
    let mut w = resume();
    let rest = rewrite_until(&mut w, u64::MAX);
    let pending = w.rewrite_pending();
    drop(w);
    let current = Some(Blob::Processes.current());
    assert_eq!(
        (first, rest, pending, block_versions(&path)),
        (1, 1, false, vec![(i64::MIN, current), (7, current)])
    );
}

/// Item 633 (BC-3745): `clear_position` tests each `job_state` name by its prefix after its length, which the record
/// header gives: a name of 9 MiB (only a damaged or crafted file holds one; nothing limits the length of a TEXT) is
/// left unread under a SQLite heap limit of 8 MiB, where `name = ?` and `substr` loaded it whole. The target is
/// deleted; the other marks and the long name stay. The mark between them in key order keeps the deleted row off
/// the long name's neighbours: SQLite's b-tree delete loads the long key when it deletes the row right after it, which
/// no statement controls. In a process of its own, as the heap limit is the process's.
#[test]
fn a_long_job_state_name_is_not_read_when_the_saved_position_is_cleared() {
    use crate::inventory::tests::fresh;
    const NAME: &str =
        "migrate::tests::a_long_job_state_name_is_not_read_when_the_saved_position_is_cleared";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    let dir = TestDir::new("migrate-long-mark-name");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    drop(w);
    let path = dir.join("perfy.db");
    let long = format!("{POSITION_PREFIX}long");
    {
        let conn = db::open(&path, Access::ReadWrite).expect("open");
        for (name, until) in [
            (POSITION_TARGET_KEY.to_owned(), 11),
            ("migrate/rewrite_b".to_owned(), 12),
            ("rollup/other".to_owned(), 13),
            (long.clone(), 14),
        ] {
            conn.execute(
                "INSERT INTO job_state (name, done_until) VALUES (?1, ?2)",
                (name, until),
            )
            .expect("mark");
        }
    }
    crate::testutil::oversize(
        &path,
        &format!(
            "UPDATE job_state SET name = '{long}' || printf('%.*c', ?1, 'x') WHERE name = '{long}'"
        ),
        9 * 1024 * 1024,
    );
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    let limit = crate::testutil::heap_limit(&conn, 8 * 1024 * 1024);
    let cleared = clear_position(&conn).map_err(|e| e.to_string());
    let left: Vec<i64> = conn
        .prepare("SELECT done_until FROM job_state WHERE done_until BETWEEN 11 AND 14 ORDER BY done_until")
        .expect("marks")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(
        (limit, cleared, left),
        (8 * 1024 * 1024, Ok(()), vec![12, 13, 14])
    );
}

/// Security review stage-1's class (BC-3746): one flipped bit in one row number of a table. The rewrite reads the rows
/// in batches, each by a search for the numbers after the last one: with a batch that ended at the damaged row, the
/// search went back to the same rows for ever (the service then rewrote its position at every maintenance pass, and
/// `perfy-collector migrate` did not end), or left out the rows up to a number far above the others. A row that the
/// search by its number did not find failed the pass at every start. The rewrite now ends whatever the batch size, and
/// every row that a search by its number finds is rewritten.
#[test]
fn one_damaged_row_number_neither_stops_nor_shortens_the_blob_rewrite() {
    use crate::testutil::{RowNumber, row_numbers, set_row_number};
    let dir = TestDir::new("migrate-number");
    // Numbers of two bytes.
    let ids: Vec<i64> = (200..300).collect();
    let path = store_with_numbered_older_blocks(&dir, &ids);
    let numbers: Vec<RowNumber> = row_numbers(&path, "proc_block")
        .into_iter()
        .filter(|n| !n.interior)
        .collect();
    let first = numbers.iter().position(|n| n.leaf == 1).expect("two pages");
    let mut wrong = Vec::new();
    for at in [first - 1, first, first + 1] {
        let n = &numbers[at];
        for to in [n.number - 1, n.number + 1, n.number ^ 64, 129, 16_000] {
            for rows in [1, 2, 7, usize::MAX] {
                let copy = TestDir::new("migrate-number-case");
                let path = copy.join("perfy.db");
                std::fs::copy(dir.join("perfy.db"), &path).expect("copy");
                set_row_number(&path, n, to);
                let conn = db::open(&path, Access::ReadWrite).expect("open");
                crate::testutil::no_flush_conn(&conn);
                let mut cursor = Cursor::START;
                let budget = Budget {
                    rows,
                    time: Duration::MAX,
                };
                // Two passes a row and one a table are more than the rewrite needs.
                let passes = 2 * ids.len() + Blob::ALL.len();
                let done = (0..passes).any(|_| {
                    rewrite_pass(&conn, &mut cursor, budget, &mut Report::default()).expect("pass")
                });
                drop(conn);
                let found = |id: i64| {
                    db::open(&path, Access::ReadOnly)
                        .expect("open")
                        .query_row("SELECT 1 FROM proc_block WHERE id = ?1", [id], |_| Ok(()))
                        .is_ok()
                };
                let older = block_versions(&path)
                    .into_iter()
                    .filter(|(id, v)| *v != Some(Blob::Processes.current()) && *id != to)
                    .filter(|(id, _)| found(*id))
                    .count();
                if !done || older > 0 {
                    wrong.push((n.number, to, rows, done, older));
                }
            }
        }
    }
    assert_eq!(wrong, []);
}
