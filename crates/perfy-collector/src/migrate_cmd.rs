//! `perfy-collector migrate --data-dir <dir> [--dry-run]` (storage.md §13, docs/dev/storage-format.md §11): moves
//! the store of a data directory to this build's format ([`perfy_store::migrate`]) and says what it did.
//!
//! The store must not be written meanwhile: the command holds the data directory's lock file, which every host
//! (console host and installed service) also holds while it runs (R2-F02), so a host on the directory refuses to
//! start and the command refuses while one runs. `--dry-run` reports what would change and changes nothing. A store already in this build's
//! format is left as it is.

use crate::datadir;
use perfy_store::migrate::{self, Plan};
use std::fmt::Write as _;
use std::path::Path;

fn describe(plan: &Plan) -> String {
    let mut out = format!(
        "schema version {} (this build: {})\n",
        plan.file_version, plan.build_version
    );
    for step in &plan.steps {
        let _ = writeln!(out, "schema step: {step}");
    }
    // BC-3976: what the step to v3 does with a damaged quarantine.
    if let Some(damage) = &plan.quarantine {
        let _ = writeln!(out, "schema step to v3, planned: {damage}");
    }
    for ((blob, version), n) in &plan.blobs {
        let v = version.map_or_else(|| "unknown".to_owned(), |v| v.to_string());
        let state = match version {
            Some(v) if (blob.current()..=blob.newest()).contains(v) => "current",
            // The migration stops at such a row (a later build wrote it): not work it would do.
            Some(v) if *v > blob.newest() => "newer than this build",
            _ => "to rewrite",
        };
        let _ = writeln!(out, "{blob:?} version {v}: {n} row(s), {state}");
    }
    for (blob, n) in &plan.undecodable {
        let _ = writeln!(
            out,
            "{blob:?}: {n} older row(s) do not decode or hold another damaged value, and are left as they are"
        );
    }
    out
}

/// Plans, then (without `dry_run`) migrates the store `db` of `data_dir`.
pub fn run(data_dir: &Path, db: &Path, dry_run: bool) -> Result<String, String> {
    let legacy = data_dir.join(datadir::LEGACY_DB_FILE);
    if !datadir::present(db) && !datadir::present(&legacy) {
        return Ok("no database in the data directory: nothing to migrate\n".to_owned());
    }
    let _lock = crate::capture::lock(data_dir)?;
    let mut out = String::new();
    // FZ-6: the development name becomes the v1 name first (a dry run says so and plans on the old name).
    let mut db = db;
    if !datadir::present(db) {
        if dry_run {
            let _ = writeln!(
                out,
                "dry run: {} would be renamed to {}",
                datadir::LEGACY_DB_FILE,
                datadir::DB_FILE
            );
            db = &legacy;
        } else if let datadir::Adoption::Moved { leftovers } =
            datadir::adopt_legacy_store(data_dir, db)?
        {
            let _ = writeln!(
                out,
                "{} renamed to {}",
                datadir::LEGACY_DB_FILE,
                datadir::DB_FILE
            );
            for note in leftovers {
                let _ = writeln!(out, "{note}");
            }
        }
    } else if datadir::present(&legacy) {
        let _ = writeln!(
            out,
            "both {legacy} and {db} exist: {db} is used and {legacy} was left in place",
            legacy = datadir::LEGACY_DB_FILE,
            db = datadir::DB_FILE
        );
    }
    // TM-41 (BC-847): an administrator runs this command; no file the collector planted in `data\` is followed.
    // Held through the plan and the migration, until their connections are closed.
    let _held = datadir::hold_store_files(db).map_err(|e| format!("cannot migrate: {e}"))?;
    let plan = migrate::plan(db).map_err(|e| format!("cannot migrate {}: {e}", db.display()))?;
    out.push_str(&describe(&plan));
    if plan.is_noop() {
        out.push_str("the store is in this build's format: nothing to do\n");
        return Ok(out);
    }
    if dry_run {
        // BC-3976: only a table with the columns of v3 shows a record whose header seems to hold one more column.
        if plan.file_version < 3 {
            out.push_str(
                "schema step to v3: a dry run does not see every damage of a stored quarantine row; when the migration \
                 finds more, it copies the rows to a new table and keeps the old one as quarantine_damaged\n",
            );
        }
        let _ = write!(
            out,
            "dry run: {} row(s) would be rewritten",
            plan.to_rewrite()
        );
        // Freeze review I5: a blob newer than this build is not work the migration would do; it stops there.
        match plan.newer() {
            0 => out.push('\n'),
            n => {
                let _ = writeln!(
                    out,
                    "; the migration would stop at the first of {n} row(s) newer than this build"
                );
            }
        }
        return Ok(out);
    }
    let report = migrate::migrate(db).map_err(|e| format!("migration stopped: {e}"))?;
    if let Some(damage) = &report.quarantine {
        let _ = writeln!(out, "schema step to v3, done: {damage}");
    }
    for (blob, n) in &report.rewritten {
        let _ = writeln!(out, "{blob:?}: {n} row(s) rewritten");
    }
    // T4-F02: rows that do not decode no longer stop the migration; say what became of them.
    for (blob, n) in &report.quarantined {
        let _ = writeln!(
            out,
            "{blob:?}: {n} row(s) do not decode, moved to quarantine"
        );
    }
    for (blob, ids) in &report.skipped {
        let shown: Vec<i64> = ids
            .iter()
            .copied()
            .take(perfy_store::quarantine_step::NAMED_MAX)
            .collect();
        let _ = writeln!(
            out,
            "{blob:?}: {} row(s) left as they are, which do not decode or hold another damaged value (the first ids: {shown:?})",
            ids.len()
        );
    }
    // Item 635 (BC-3931): the rows of older formats that a damaged key kept in their tables.
    if !report.left.is_empty() {
        let _ = writeln!(out, "{}", report.left);
    }
    out.push_str("migrated\n");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_store::db::{Access, open};
    use perfy_testkit::TestDir;

    #[test]
    fn an_empty_data_directory_has_nothing_to_migrate() {
        let dir = TestDir::new("migrate-cmd-empty");
        let out = run(dir.path(), &dir.join("perfy.db"), false).expect("run");
        assert!(out.contains("nothing to migrate"), "{out}");
    }

    #[test]
    fn a_current_store_is_left_as_it_is_and_a_running_host_blocks_the_command() {
        let dir = TestDir::new("migrate-cmd-current");
        let db = dir.join("perfy.db");
        drop(open(&db, Access::ReadWrite).expect("create"));
        let before = std::fs::read(&db).expect("read");
        let out = run(dir.path(), &db, false).expect("run");
        assert!(out.contains("nothing to do"), "{out}");
        assert_eq!(std::fs::read(&db).expect("read"), before);
        let held = crate::capture::lock(dir.path()).expect("a host holds the lock");
        let refused = run(dir.path(), &db, true).expect_err("in use");
        assert!(refused.contains("in use"), "{refused}");
        drop(held);
    }

    /// TM-41 (BC-847), found in the search after review L1 of d548748a: `migrate` run by an administrator opens
    /// the store's log and shared-memory files through SQLite, which follows a hard link the collector planted
    /// in `data\`; such a file is refused before anything opens the store, and the link target stays as it is.
    #[test]
    fn a_hard_linked_store_file_is_refused_before_the_store_is_opened() {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let dir = TestDir::new("migrate-cmd-linked");
            let db = dir.join("perfy.db");
            drop(open(&db, Access::ReadWrite).expect("create"));
            let elsewhere = TestDir::new("migrate-cmd-linked-target");
            let target = elsewhere.join("admin-only.bin");
            let linked = dir.join(&format!("perfy.db{suffix}"));
            if suffix.is_empty() {
                std::fs::rename(&db, &target).expect("move the store away");
            } else {
                std::fs::write(&target, b"must stay as it is").expect("target");
            }
            let before = std::fs::read(&target).expect("read");
            std::fs::hard_link(&target, &linked).expect("link");
            for dry_run in [true, false] {
                let e = run(dir.path(), &db, dry_run).expect_err(suffix);
                assert!(e.contains("links"), "{suffix}: {e}");
            }
            assert_eq!(std::fs::read(&target).expect("read"), before, "{suffix}");
        }
    }

    /// R2-F02: a running service host holds the data directory's lock as a console host does, so the command
    /// refuses while it runs, and runs once it stopped.
    #[test]
    fn a_running_service_host_blocks_the_command() {
        let dir = TestDir::new("migrate-cmd-service");
        let data = dir.join("data");
        let db = data.join(crate::datadir::DB_FILE);
        let args = crate::cli::ConsoleArgs {
            data_dir: data.clone(),
            pipe: None,
            broker_pipe: None,
            source: crate::cli::Source::None,
            interval_s: 3600,
            duration_s: Some(120),
            record: None,
            capture: crate::capture::CaptureArgs::default(),
            frame_target: None,
        };
        let mut layout = crate::layout::Layout::console();
        layout.kind = crate::layout::HostKind::Service;
        let (stop, commands) = std::sync::mpsc::channel();
        let host = std::thread::spawn(move || {
            crate::host::run_with(
                &layout,
                &args,
                Vec::new(),
                &|| false,
                &commands,
                &mut std::io::sink(),
                &crate::logging::null(),
            )
        });
        let started = std::time::Instant::now();
        let refused = loop {
            if db.exists()
                && let Err(e) = run(&data, &db, true)
            {
                break Some(e);
            }
            if started.elapsed() > std::time::Duration::from_secs(60) || host.is_finished() {
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        let _ = stop.send(crate::host::HostCommand::Stop);
        host.join().expect("host thread").expect("host runs");
        let refused = refused.expect("the command is refused while the service host runs");
        assert!(refused.contains("in use"), "{refused}");
        assert!(run(&data, &db, true).is_ok(), "the lock ends with the host");
    }

    #[test]
    fn a_foreign_file_is_refused() {
        let dir = TestDir::new("migrate-cmd-foreign");
        let db = dir.join("perfy.db");
        std::fs::write(&db, b"not a database at all, longer than a header").expect("write");
        let refused = run(dir.path(), &db, true).expect_err("foreign");
        assert!(refused.starts_with("cannot migrate"), "{refused}");
    }

    /// Track S follow-up 5: an older session summary that does not decode is left as it is, so the command
    /// says there is nothing to do and names it, instead of announcing a rewrite at every run.
    #[test]
    fn an_undecodable_summary_left_in_place_is_not_work_to_do() {
        let dir = TestDir::new("migrate-cmd-summary");
        let db = dir.join("perfy.db");
        open(&db, Access::ReadWrite)
            .expect("create")
            .execute(
                "INSERT INTO workload_session (workload, start_ts, end_ts, seconds, version, summary) \
                 VALUES (1, 0, 1000000, 1, 0, X'01FFFF')",
                [],
            )
            .expect("undecodable summary");
        let out = run(dir.path(), &db, false).expect("run");
        assert!(
            out.contains("nothing to do")
                && out.contains("SessionSummary: 1 older row(s) do not decode"),
            "{out}"
        );
    }

    /// Freeze review I5: a dry run does not count a blob newer than this build as a row to rewrite, and says
    /// that the migration would stop at it.
    #[test]
    fn a_dry_run_does_not_count_a_newer_blob_as_work() {
        let dir = TestDir::new("migrate-cmd-newer");
        let db = dir.join("perfy.db");
        let newer = [
            b'P',
            b'F',
            perfy_store::envelope::BlobKind::Processes as u8,
            perfy_store::procs::BLOCK_RENDER_VERSION + 1,
            0,
            0,
        ];
        let conn = open(&db, Access::ReadWrite).expect("create");
        conn.execute(
            "INSERT INTO sample_group (id, name, period_us) VALUES (1, 'test-newer', 1000000)",
            [],
        )
        .expect("group");
        conn.execute(
            "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) \
             VALUES (1, 0, 1, 1, ?1)",
            [newer.as_slice()],
        )
        .expect("newer blob");
        drop(conn);
        let out = run(dir.path(), &db, true).expect("run");
        assert!(
            out.contains(
                "dry run: 0 row(s) would be rewritten; the migration would stop at the first of 1 row(s) newer"
            ),
            "{out}"
        );
    }

    fn v0_store_named_v0(dir: &TestDir) -> std::path::PathBuf {
        let legacy = dir.join(crate::datadir::LEGACY_DB_FILE);
        open(&legacy, Access::ReadWrite)
            .expect("create")
            .execute_batch(
                "INSERT INTO event (ts, kind, data) VALUES (1, 99, X'00'); ALTER TABLE quarantine DROP COLUMN block_end; ALTER TABLE quarantine DROP COLUMN series; ALTER TABLE quarantine DROP COLUMN sample_group; DROP TABLE system_event; PRAGMA user_version = 0;",
            )
            .expect("v0 store");
        legacy
    }

    /// BC-3976: a dry run says what the step to schema v3 would do with a damaged quarantine, a row or the whole table,
    /// and changes nothing; the migration then says that it did it.
    #[test]
    fn a_damaged_quarantine_is_reported_by_the_dry_run_and_the_migration() {
        let row = "damaged quarantine table replaced by a new one with the 1 row(s) that read, damaged values \
                   restored or replaced in 1 of them (row 1: origin restored to raw_chunk)";
        let table = "damaged quarantine table replaced by a new one with the 0 row(s) that read; the damaged table \
                     stays in the store as quarantine_damaged, which Perfy does not read";
        for (page, what) in [(false, row), (true, table)] {
            let dir = TestDir::new("migrate-cmd-quarantine");
            let db = dir.join("perfy.db");
            let conn = open(&db, Access::ReadWrite).expect("create");
            conn.execute_batch(
                "PRAGMA ignore_check_constraints = ON; \
                 INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES (5, 'raw_chunj', 7, 'r', x'01'); \
                 ALTER TABLE quarantine DROP COLUMN block_end; ALTER TABLE quarantine DROP COLUMN series; \
                 ALTER TABLE quarantine DROP COLUMN sample_group; PRAGMA user_version = 2;",
            )
            .expect("v2 store");
            let root: u32 = conn
                .query_row(
                    "SELECT rootpage FROM sqlite_schema WHERE name = 'quarantine'",
                    [],
                    |r| r.get(0),
                )
                .expect("root");
            drop(conn);
            let root = root as usize;
            let mut file = std::fs::read(&db).expect("read");
            if page {
                file[(root - 1) * 4096..root * 4096].fill(0);
                std::fs::write(&db, &file).expect("damage");
            }
            let planned = run(dir.path(), &db, true).expect("dry run");
            assert_eq!(std::fs::read(&db).expect("read"), file, "unchanged");
            let done = run(dir.path(), &db, false).expect("migrate");
            assert!(
                planned.contains(&format!("schema step to v3, planned: {what}\n"))
                    && done.contains(&format!("schema step to v3, done: {what}\n"))
                    && done.ends_with("migrated\n"),
                "{planned}\n{done}"
            );
        }
    }

    /// FZ-6: `migrate` moves `perfy.v0.db` to `perfy.db` and then migrates it to the current schema.
    #[test]
    fn migrate_renames_the_old_store_name_and_migrates_the_store() {
        let dir = TestDir::new("migrate-cmd-rename");
        let legacy = v0_store_named_v0(&dir);
        let db = dir.join("perfy.db");
        let out = run(dir.path(), &db, false).expect("run");
        assert!(out.contains("perfy.v0.db renamed to perfy.db"), "{out}");
        assert!(out.contains("migrated"), "{out}");
        assert!(!legacy.exists());
        assert_eq!(
            perfy_store::db::probe(&db).expect("probe"),
            (
                perfy_store::db::APPLICATION_ID,
                perfy_store::db::SCHEMA_VERSION
            )
        );
    }

    /// FZ-6: a dry run plans on the old file and moves nothing.
    #[test]
    fn a_dry_run_reports_the_rename_and_changes_nothing() {
        let dir = TestDir::new("migrate-cmd-rename-dry");
        let legacy = v0_store_named_v0(&dir);
        let before = std::fs::read(&legacy).expect("read");
        let out = run(dir.path(), &dir.join("perfy.db"), true).expect("run");
        assert!(
            out.contains("perfy.v0.db would be renamed to perfy.db"),
            "{out}"
        );
        assert!(out.contains("dry run"), "{out}");
        assert_eq!(std::fs::read(&legacy).expect("read"), before);
        assert!(!dir.join("perfy.db").exists());
    }

    /// FZ-6: with both files the command works on `perfy.db` and says it left the old file.
    #[test]
    fn with_both_files_migrate_uses_perfy_db_and_says_so() {
        let dir = TestDir::new("migrate-cmd-both");
        let legacy = v0_store_named_v0(&dir);
        let before = std::fs::read(&legacy).expect("read");
        let db = dir.join("perfy.db");
        drop(open(&db, Access::ReadWrite).expect("create"));
        let out = run(dir.path(), &db, false).expect("run");
        assert!(out.contains("left in place"), "{out}");
        assert!(out.contains("nothing to do"), "{out}");
        assert_eq!(std::fs::read(&legacy).expect("read"), before);
    }
}
