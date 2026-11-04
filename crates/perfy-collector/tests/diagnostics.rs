//! `perfy-collector diagnostics --data-dir <dir>` (M10.9, DEC-108): the database and WAL sizes and the page
//! and freelist counts of a data directory, read-only, against a database made by the store while its writing
//! connection is still open (so the WAL holds pages).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_store::db::{Access, open};
use perfy_testkit::TestDir;
use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_perfy-collector"))
        .args(args)
        .output()
        .expect("the binary starts")
}

/// The rest of the report line that starts with `key`.
fn value(report: &str, key: &str) -> String {
    report
        .lines()
        .find_map(|l| l.strip_prefix(key))
        .unwrap_or_else(|| panic!("no line {key:?} in\n{report}"))
        .to_owned()
}

fn mb(bytes: i64) -> String {
    format!("{:.2} MB ({bytes} B)", bytes as f64 / 1e6)
}

#[test]
fn diagnostics_prints_the_file_sizes_and_the_page_counts() {
    let dir = TestDir::new("collector-diagnostics");
    let db = dir.join("perfy.db");
    let conn = open(&db, Access::ReadWrite).expect("open");
    // Free pages: about 1 MB in a table that is dropped again (incremental auto-vacuum keeps the pages on the
    // freelist until a vacuum step).
    conn.execute_batch(
        "CREATE TABLE scratch(b BLOB);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 256)
         INSERT INTO scratch SELECT zeroblob(4000) FROM n;
         DROP TABLE scratch;",
    )
    .expect("free pages");
    let pragma = |name: &str| {
        conn.pragma_query_value(None, name, |r| r.get::<_, i64>(0))
            .expect(name)
    };
    let (page_size, pages, free) = (
        pragma("page_size"),
        pragma("page_count"),
        pragma("freelist_count"),
    );
    assert!(free > 0, "the fixture has free pages");
    let size = |p: &std::path::Path| {
        i64::try_from(std::fs::metadata(p).expect("size").len()).expect("i64")
    };
    let file = size(&db);
    let wal = size(&dir.join("perfy.db-wal"));
    assert!(wal > 0, "the open writing connection keeps a WAL");

    let out = run(&[
        "diagnostics",
        "--data-dir",
        dir.path().to_str().expect("path"),
    ]);
    let report = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{report}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        report.starts_with("perfy-collector diagnostics, "),
        "{report}"
    );
    assert_eq!(value(&report, "database: "), "perfy.db");
    assert_eq!(value(&report, "database file: "), mb(file));
    assert_eq!(value(&report, "WAL file: "), mb(wal));
    assert_eq!(value(&report, "page size: "), format!("{page_size} B"));
    assert_eq!(
        value(&report, "pages: "),
        format!("{pages}, {}", mb(pages * page_size))
    );
    assert_eq!(
        value(&report, "freelist pages: "),
        format!("{free}, {}", mb(free * page_size))
    );
    drop(conn);
}

/// A usage error exits with 2; a data directory without a database with 1, before anything is created.
#[test]
fn diagnostics_exit_codes() {
    assert_eq!(run(&["diagnostics"]).status.code(), Some(2));
    let dir = TestDir::new("collector-diagnostics-empty");
    let out = run(&[
        "diagnostics",
        "--data-dir",
        dir.path().to_str().expect("path"),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("holds no database"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!dir.join("perfy.db").exists(), "nothing is created");
}
