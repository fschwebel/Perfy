//! The bundled SQLite is exactly the audited build: its version and every compile option are pinned in a
//! golden file (docs/security/dependencies.md section 7). A change of `libsqlite3-sys`, of the pinned
//! `LIBSQLITE3_FLAGS` or of the C compiler flags shows up here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

#[test]
fn sqlite_build_is_pinned() {
    let conn = rusqlite::Connection::open_in_memory().expect("open an in-memory database");
    let version: String = conn
        .query_row("SELECT sqlite_version()", [], |row| row.get(0))
        .expect("sqlite_version()");
    let mut statement = conn
        .prepare("PRAGMA compile_options")
        .expect("prepare compile_options");
    let options: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .expect("query compile_options")
        .collect::<Result<_, _>>()
        .expect("read compile_options");
    // SQLITE_TRUSTED_SCHEMA is not listed by compile_options: pin its effect, the connection default.
    let trusted_schema: i64 = conn
        .query_row("PRAGMA trusted_schema", [], |row| row.get(0))
        .expect("trusted_schema");
    let text = format!(
        "sqlite_version {version}\ndefault trusted_schema {trusted_schema}\n{}\n",
        options.join("\n")
    );
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/sqlite-build.txt");
    perfy_testkit::golden::assert_text(&golden, &text);
}
