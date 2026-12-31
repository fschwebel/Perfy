//! The data directory of the console host and of the queries.
//!
//! The path must be absolute on a local drive letter (no relative path, no UNC share, no mapped network
//! drive: SQLite's WAL mode needs a local file system, and Perfy never reaches the network, BC-74) and the directory must not be a reparse point (junction, symbolic link,
//! mount point), so that the database cannot be redirected elsewhere. The console host creates a missing
//! directory with the user's default ACL (the installed service's data tree gets its protected DACLs from the
//! installer, architecture.md §5, `perfy_model::datatree`); queries never create anything.

use perfy_win::netpath::{self, NotLocal};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The database file inside the data directory (storage.md §1, since the M2c format freeze, FZ-6).
pub const DB_FILE: &str = "perfy.db";

/// The name of the development store (schema v0): a host or `migrate` that finds it without [`DB_FILE`] moves
/// it there ([`adopt_legacy_store`]).
pub const LEGACY_DB_FILE: &str = "perfy.v0.db";

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Create the directory if it is missing (console host).
    Create,
    /// The directory must exist (queries).
    Existing,
}

/// Whether a file named on the command line (`--record`, `replay:<trace>`) may be opened: on a local drive
/// (one `GetDriveTypeW` call, nothing else), never a UNC path, a network drive or a device path (BC-74). A
/// relative path is first made absolute against the current folder (`std::path::absolute`, string
/// processing only), so a current folder on a share is refused too.
pub fn local_path(path: &Path) -> Result<(), String> {
    local_path_with(path, netpath::check)
}

/// [`local_path`] with the check as a parameter (tests).
pub fn local_path_with(
    path: &Path,
    local: impl Fn(&str) -> Result<(), NotLocal>,
) -> Result<(), String> {
    let full = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = full
        .to_str()
        .ok_or_else(|| "the path is not valid Unicode".to_owned())?;
    local(text).map_err(|n| format!("{}: {n}", path.display()))
}

/// Checks the data directory and returns the database path inside it.
pub fn prepare(dir: &Path, mode: Mode) -> Result<PathBuf, String> {
    prepare_with(dir, mode, netpath::check)
}

/// [`prepare`] with the local-path check as a parameter: a refused path returns before any file-system
/// call (tests).
pub fn prepare_with(
    dir: &Path,
    mode: Mode,
    local: impl Fn(&str) -> Result<(), NotLocal>,
) -> Result<PathBuf, String> {
    if dir.to_str().is_none_or(|text| local(text).is_err()) {
        return Err(
            "the data directory must be an absolute path on a local drive, like C:\\PerfyDev\\data"
                .to_owned(),
        );
    }
    let meta = match std::fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && mode == Mode::Create => {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("cannot create the data directory: {e}"))?;
            std::fs::symlink_metadata(dir)
                .map_err(|e| format!("cannot read the data directory: {e}"))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("the data directory does not exist".to_owned());
        }
        Err(e) => return Err(format!("cannot read the data directory: {e}")),
    };
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(
            "the data directory is a reparse point (junction or symbolic link); use a plain directory"
                .to_owned(),
        );
    }
    if !meta.is_dir() {
        return Err("the data directory path is not a directory".to_owned());
    }
    Ok(dir.join(DB_FILE))
}

/// What [`adopt_legacy_store`] found and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Adoption {
    /// No `perfy.v0.db`: nothing to do.
    Nothing,
    /// `perfy.v0.db` became `perfy.db`; `leftovers` lists the log files that could not follow it (normally none).
    Moved { leftovers: Vec<String> },
    /// Both files exist: `perfy.db` is used and `perfy.v0.db` stays where it is.
    LeftInPlace,
}

/// H4-01 (BC-1051): whether the store at `db` (the path of [`DB_FILE`]) is still under its development name: no
/// [`DB_FILE`], and a [`LEGACY_DB_FILE`] next to it. The state between an upgrade and the next start of the host,
/// and while the rename keeps failing (`store-rename-failed`).
pub fn legacy_store_pending(db: &Path) -> bool {
    let Some(dir) = db.parent() else {
        return false;
    };
    !present(db) && present(&dir.join(LEGACY_DB_FILE))
}

/// H4-01 (BC-1051): why a command that reads the store (`query`, `diagnostics`, `doctor`) finds no [`DB_FILE`] at
/// `db`: no store yet, or a store still named [`LEGACY_DB_FILE`] that the next start renames. One text for every
/// reader, so none of them tells the user that the data are gone while they are under the old name.
pub fn missing_store(db: &Path) -> String {
    if legacy_store_pending(db) {
        format!(
            "the store is still named {LEGACY_DB_FILE}: the service (or `perfy-collector migrate`) renames it to \
             {DB_FILE} at its next start; while the rename fails, the collector log and the event log name the \
             cause with the code store-rename-failed (another program holds the file open, or a stray \
             {DB_FILE}-wal, -shm or {LEGACY_DB_FILE}-journal blocks the move)"
        )
    } else {
        "the data directory holds no database yet; start the console host on it first".to_owned()
    }
}

/// Whether something exists at `path`, without following a link (`symlink_metadata`): a dangling link counts,
/// and so does a name that cannot be read (only "not found" is absence).
pub fn present(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

fn text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("{}: the path is not valid Unicode", path.display()))
}

/// The store files held by [`hold_store_files`]; dropping it lets them go. Keep it alive until every SQLite
/// connection on the store is closed (declare it before the connection, so that it drops after it).
#[derive(Debug)]
pub struct HeldStoreFiles {
    _held: Vec<perfy_win::fsobj::Object>,
}

/// TM-41 (BC-14, BC-847, next step 31): the collector may write in `data\`, so a store file there may be a hard
/// link or a reparse point it planted towards a file it cannot write itself, and code with administrator rights
/// (`migrate`, `query`, `doctor`, `diagnostics` on the service's `data\`) must not follow it. SQLite opens the
/// `-wal`, `-shm` and `-journal` files by name next to the store, and writes `-shm` even for a read-only
/// connection, so each of `db`, `db-wal`, `db-shm` and `db-journal` that exists must be a plain file with one
/// link and its own final path. Each is checked on a handle opened without following a reparse point and held
/// without delete sharing (`perfy_win::fsobj::hold_plain_file`): while the result lives, none of the names can
/// be renamed, removed or replaced by a link, so what SQLite opens by name is what was checked. When `db`
/// exists, an absent `-wal` and `-shm` are created empty and held as well (SQLite creates them anyway when it
/// opens a store in WAL mode), so no link can be planted under those names either. The error names the file
/// and why. A `-journal` created after the check is the residual that TM-41 records (a store in WAL mode does
/// not use one).
pub fn hold_store_files(db: &Path) -> Result<HeldStoreFiles, String> {
    let mut held = Vec::new();
    let mut db_exists = false;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        let file = PathBuf::from(name);
        let path = text(&file)?;
        let create = db_exists && matches!(suffix, "-wal" | "-shm");
        let why = match perfy_win::fsobj::hold_plain_file(path, create) {
            Ok(None) => continue,
            Ok(Some(object)) => {
                db_exists |= suffix.is_empty();
                held.push(object);
                continue;
            }
            Err(perfy_win::vendor::Refusal::ReparsePoint { .. }) => "a reparse point".to_owned(),
            Err(perfy_win::vendor::Refusal::NotAFile) => "a folder".to_owned(),
            Err(perfy_win::vendor::Refusal::HardLinks { links }) => {
                format!("a file with {links} links")
            }
            Err(perfy_win::vendor::Refusal::PathMismatch { actual }) => {
                format!("a file that resolves to {actual}")
            }
            Err(e) => format!("unreadable ({e})"),
        };
        let shown = file
            .file_name()
            .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned());
        return Err(format!(
            "{shown} is {why}, not a plain file of the store; nothing was opened and it is left as it is"
        ));
    }
    Ok(HeldStoreFiles { _held: held })
}

/// Renames the plain store file `from` to `to` without following a link and without replacing an existing
/// `to` (`perfy_win::fsobj::move_plain_file`): `Ok(false)` when `to` exists, nothing changed. A sharing
/// violation is named as such (next step 31): another program holds the file open.
fn move_store_file(from: &Path, to: &Path) -> Result<bool, String> {
    match perfy_win::fsobj::move_plain_file(text(from)?, text(to)?) {
        Ok(perfy_win::fsobj::Move::Moved) => Ok(true),
        Ok(perfy_win::fsobj::Move::TargetExists) => Ok(false),
        Err(e) if perfy_win::fsobj::is_sharing_violation(&e) => Err(format!(
            "another program holds it open (sharing violation): {e}"
        )),
        Err(e) => Err(e.to_string()),
    }
}

/// FZ-6: the store of the development format is named [`LEGACY_DB_FILE`]; the frozen v1 store is [`DB_FILE`].
/// When `db` (the path of [`DB_FILE`]) is absent and `perfy.v0.db` exists, the log is first folded into the
/// main file and truncated (`PRAGMA wal_checkpoint(TRUNCATE)`, then the connection closes and SQLite removes
/// `-wal` and `-shm`), so the main file alone holds the whole store and one rename moves it; a stray `-wal` or
/// `-shm` is moved after it. When both files exist, `perfy.db` wins and the old file is left in place. The caller
/// holds the data directory's lock (no host, no `migrate` runs meanwhile).
///
/// Nothing follows a link (TM-41, review L1 and L2 of d548748a): presence is read with `symlink_metadata`;
/// before the checkpoint, `perfy.v0.db` and its `-wal` and `-shm` must be plain files, held through the checkpoint ([`hold_store_files`]);
/// each rename goes through a handle that checks the file again and never replaces an existing name, so a
/// `perfy.db` that appears after the check makes it [`Adoption::LeftInPlace`]. A `-journal` of either name, or
/// a `perfy.db-wal` or `-shm` without `perfy.db`, refuses the move: none belongs to a WAL store that is moved.
///
/// An error leaves a usable store under its old name: the checkpoint changes only how the data are laid out in
/// the file, and the rename is the last step that matters. The error says why (typically another program holds
/// `perfy.v0.db` open), and the next start tries again.
pub fn adopt_legacy_store(data_dir: &Path, db: &Path) -> Result<Adoption, String> {
    let legacy = data_dir.join(LEGACY_DB_FILE);
    if !present(&legacy) {
        return Ok(Adoption::Nothing);
    }
    if present(db) {
        return Ok(Adoption::LeftInPlace);
    }
    let stray = |name: &str, suffix: &str| present(&data_dir.join(format!("{name}{suffix}")));
    // A log or shared-memory file of a store that is not there would be applied to the moved file.
    if stray(DB_FILE, "-wal") || stray(DB_FILE, "-shm") || stray(DB_FILE, "-journal") {
        return Err(format!(
            "{DB_FILE}-wal, {DB_FILE}-shm or {DB_FILE}-journal exists without {DB_FILE}; remove them or restore \
             {DB_FILE} before {LEGACY_DB_FILE} can be renamed"
        ));
    }
    // A rollback journal next to a WAL store would be played back into it by SQLite.
    if stray(LEGACY_DB_FILE, "-journal") {
        return Err(format!(
            "{LEGACY_DB_FILE}-journal exists next to a store in WAL mode; remove it before {LEGACY_DB_FILE} can be \
             renamed"
        ));
    }
    let held =
        hold_store_files(&legacy).map_err(|e| format!("{LEGACY_DB_FILE} is not renamed: {e}"))?;
    perfy_store::db::checkpoint_truncate(&legacy)
        .map_err(|e| format!("cannot prepare {LEGACY_DB_FILE} for its rename to {DB_FILE}: {e}"))?;
    // The renames need the names free again; each re-checks its file on the handle that renames it.
    drop(held);
    match move_store_file(&legacy, db) {
        Ok(true) => {}
        Ok(false) => return Ok(Adoption::LeftInPlace),
        Err(e) => {
            return Err(format!(
                "cannot rename {LEGACY_DB_FILE} to {DB_FILE}: {e}; the store is unchanged under its old name"
            ));
        }
    }
    let mut leftovers = Vec::new();
    for suffix in ["-wal", "-shm"] {
        let from = data_dir.join(format!("{LEGACY_DB_FILE}{suffix}"));
        let to = data_dir.join(format!("{DB_FILE}{suffix}"));
        if !present(&from) {
            continue;
        }
        match move_store_file(&from, &to) {
            Ok(true) => {}
            Ok(false) => leftovers.push(format!(
                "{LEGACY_DB_FILE}{suffix} stays: {DB_FILE}{suffix} exists"
            )),
            Err(e) => leftovers.push(format!("{LEGACY_DB_FILE}{suffix} stays: {e}")),
        }
    }
    Ok(Adoption::Moved { leftovers })
}

/// BC-847: a store whose `-shm` is a hard link to a file elsewhere, as a compromised collector could plant it in
/// the service's `data\`; returns the store, the link target and its bytes.
#[cfg(test)]
pub fn planted_shm(
    dir: &perfy_testkit::TestDir,
    elsewhere: &perfy_testkit::TestDir,
) -> (PathBuf, PathBuf, Vec<u8>) {
    let db = dir.join(DB_FILE);
    drop(perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("create"));
    let target = elsewhere.join("admin-only.bin");
    let bytes = vec![0x5a_u8; 64 * 1024];
    std::fs::write(&target, &bytes).expect("target");
    std::fs::hard_link(&target, dir.join(&format!("{DB_FILE}-shm"))).expect("link");
    (db, target, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::TestDir;

    #[test]
    fn relative_and_network_paths_are_refused() {
        for path in [
            "data",
            ".\\data",
            "\\data",
            "C:data",
            "\\\\server\\share\\data",
        ] {
            let e = prepare(Path::new(path), Mode::Create).expect_err(path);
            assert!(e.contains("absolute path on a local drive"), "{path}: {e}");
        }
        assert!(!Path::new("data").exists(), "nothing was created");
    }

    /// BC-74: UNC and device forms of a share are refused by their syntax, before any file-system call
    /// (the share is never contacted); a mapped network drive is refused on its drive type: a local folder
    /// standing in for it is neither created nor read.
    #[test]
    fn network_data_directories_never_reach_the_file_system() {
        for path in [
            r"\\127.0.0.1\c$\PerfyDev",
            r"\\?\UNC\127.0.0.1\c$\PerfyDev",
            r"\\.\UNC\127.0.0.1\c$\PerfyDev",
            "//127.0.0.1/c$/PerfyDev",
            r"\\?\GLOBALROOT\Device\Mup\127.0.0.1\c$\PerfyDev",
        ] {
            let e = prepare(Path::new(path), Mode::Create).expect_err(path);
            assert!(e.contains("absolute path on a local drive"), "{path}: {e}");
        }
        let dir = TestDir::new("datadir-remote");
        let target = dir.join("never");
        let remote = |p: &str| netpath::check_with(p, |_| netpath::DRIVE_REMOTE);
        let e = prepare_with(&target, Mode::Create, remote).expect_err("remote drive");
        assert!(e.contains("absolute path on a local drive"), "{e}");
        assert!(!target.exists(), "nothing was created on the network drive");
    }

    /// BC-74: `--record` and `replay:<trace>` files on a share or a network drive are refused; a relative
    /// file is judged on its absolute form.
    #[test]
    fn network_record_and_trace_files_are_refused() {
        for path in [r"\\127.0.0.1\c$\x.trace", r"\\?\UNC\127.0.0.1\c$\x.trace"] {
            let e = local_path(Path::new(path)).expect_err(path);
            assert!(e.contains("UNC path"), "{e}");
        }
        let remote = |p: &str| netpath::check_with(p, |_| netpath::DRIVE_REMOTE);
        assert!(local_path_with(Path::new("x.trace"), remote).is_err());
        assert!(
            local_path(Path::new("x.trace")).is_ok(),
            "the test runs on a local drive"
        );
    }

    #[test]
    fn a_missing_directory_is_created_only_for_the_console_host() {
        let dir = TestDir::new("datadir-create");
        let target = dir.join("a").join("b");
        let e = prepare(&target, Mode::Existing).expect_err("missing");
        assert!(e.contains("does not exist"));
        assert!(!target.exists());
        let db = prepare(&target, Mode::Create).expect("created");
        assert!(target.is_dir());
        assert_eq!(db, target.join(DB_FILE));
        assert_eq!(prepare(&target, Mode::Existing).expect("exists"), db);
    }

    #[test]
    fn a_file_is_not_a_data_directory() {
        let dir = TestDir::new("datadir-file");
        let file = dir.join("file");
        std::fs::write(&file, b"x").expect("write");
        let e = prepare(&file, Mode::Create).expect_err("file");
        assert!(e.contains("not a directory"));
    }

    /// A directory symbolic link needs a privilege or developer mode; a junction does not, and both are
    /// reparse points. `mklink /J` is a cmd built-in, run from System32.
    #[test]
    fn a_junction_is_refused() {
        let dir = TestDir::new("datadir-junction");
        let target = dir.join("target");
        std::fs::create_dir(&target).expect("target");
        let link = dir.join("link");
        let system = std::env::var_os("SystemRoot").expect("SystemRoot is set");
        let cmd = Path::new(&system).join("System32").join("cmd.exe");
        let status = std::process::Command::new(cmd)
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("run mklink");
        assert!(status.success(), "mklink /J failed");
        let e = prepare(&link, Mode::Create).expect_err("junction");
        assert!(e.contains("reparse point"), "{e}");
    }

    fn legacy_store(dir: &TestDir) -> PathBuf {
        let legacy = dir.join(LEGACY_DB_FILE);
        perfy_store::db::open(&legacy, perfy_store::db::Access::ReadWrite)
            .expect("create")
            .execute_batch("INSERT INTO event (ts, kind, data) VALUES (1, 99, X'00');")
            .expect("row");
        legacy
    }

    /// H4-01 (BC-1051): with only `perfy.v0.db` in the data directory, `query` and `diagnostics` say that the
    /// store still has its old name and that the next start renames it, not that there is no database.
    #[test]
    fn query_and_diagnostics_name_a_store_still_under_its_old_name() {
        let dir = TestDir::new("datadir-v0-name");
        legacy_store(&dir);
        let db = dir.join(DB_FILE);
        let now = perfy_model::time::Timestamp::from_secs(1_791_100_200);
        let query = crate::query::run(&db, &crate::cli::Query::Series, now).expect_err("query");
        let diagnostics = crate::diagnostics_cmd::gather(&db)
            .err()
            .unwrap_or_default();
        for e in [&query, &diagnostics] {
            assert!(
                e.starts_with("the store is still named perfy.v0.db")
                    && e.contains("store-rename-failed")
                    && !e.contains("no database"),
                "{e}"
            );
        }
        assert!(!db.exists(), "nothing was created");
    }

    /// H4-01: without either file the text stays "no database yet".
    #[test]
    fn an_empty_data_directory_holds_no_database_yet() {
        let dir = TestDir::new("datadir-no-store");
        let db = dir.join(DB_FILE);
        assert!(!legacy_store_pending(&db));
        assert!(missing_store(&db).contains("holds no database yet"));
    }

    /// H4-02 (BC-1052): doctor on a data directory whose rename failed (only `perfy.v0.db`, a recorded `rename`
    /// exit) names the code store-rename-failed, both file names and the exit time, not a schema migration; an
    /// exit recorded as `migrate` by an older build is read the same way.
    #[test]
    fn doctor_names_a_failed_rename_of_the_v0_store() {
        for key in [crate::exits::Cause::Rename, crate::exits::Cause::Migrate] {
            let dir = TestDir::new("datadir-doctor-rename");
            legacy_store(&dir);
            let db = dir.join(DB_FILE);
            let now = perfy_model::time::Timestamp::from_secs(1_791_100_200);
            let at = perfy_model::time::Timestamp::from_secs(1_791_100_140);
            crate::exits::record(dir.path(), key, at).expect("record");
            let report = crate::doctor::gather(&db, Vec::new(), now);
            assert!(report.legacy_store_pending, "{key:?}");
            let problems = crate::doctor::problems(&report);
            let rename: Vec<&String> = problems
                .iter()
                .filter(|p| {
                    p.contains(crate::host::RENAME_FAILED) && p.contains("could not be renamed")
                })
                .collect();
            assert_eq!(rename.len(), 1, "{key:?}: {problems:?}");
            assert!(
                rename.iter().all(|p| p
                    .contains("perfy.v0.db could not be renamed to perfy.db at ")
                    && p.contains("2026-10-04T07:49:00Z")
                    && !p.contains("  ")),
                "{rename:?}"
            );
            assert!(
                !problems
                    .iter()
                    .any(|p| p.contains(crate::host::MIGRATE_FAILED)),
                "{problems:?}"
            );
            assert!(!db.exists(), "doctor created nothing");
        }
    }

    fn count_events(db: &Path, kinds: &str) -> i64 {
        let conn = perfy_store::db::open(db, perfy_store::db::Access::ReadOnly).expect("open");
        conn.query_row(
            &format!("SELECT count(*) FROM event WHERE kind IN ({kinds})"),
            [],
            |r| r.get(0),
        )
        .expect("count")
    }

    /// FZ-6: no old file, nothing happens; the old file alone moves to the new name with its rows.
    #[test]
    fn the_old_store_name_becomes_the_new_one_with_its_rows() {
        let dir = TestDir::new("datadir-adopt");
        let db = dir.join(DB_FILE);
        assert_eq!(adopt_legacy_store(dir.path(), &db), Ok(Adoption::Nothing));
        let legacy = legacy_store(&dir);
        assert_eq!(
            adopt_legacy_store(dir.path(), &db),
            Ok(Adoption::Moved {
                leftovers: Vec::new()
            })
        );
        assert!(!legacy.exists());
        for suffix in ["-wal", "-shm"] {
            assert!(
                !dir.join(&format!("{LEGACY_DB_FILE}{suffix}")).exists(),
                "{suffix}"
            );
        }
        assert_eq!(count_events(&db, "99"), 1);
    }

    /// FZ-6: a write-ahead log that was not folded into the main file travels with the data. The files are
    /// copied while a connection is open and holds a row only in the log (as a crash leaves them), then moved.
    #[test]
    fn rows_still_in_the_log_are_in_the_moved_file() {
        let dir = TestDir::new("datadir-adopt-wal");
        let legacy = legacy_store(&dir);
        let writer =
            perfy_store::db::open(&legacy, perfy_store::db::Access::ReadWrite).expect("writer");
        writer
            .execute_batch("INSERT INTO event (ts, kind, data) VALUES (2, 98, X'00');")
            .expect("row in the log");
        let crash = TestDir::new("datadir-adopt-wal-copy");
        let mut copied = Vec::new();
        for suffix in ["", "-wal", "-shm"] {
            let from = dir.join(&format!("{LEGACY_DB_FILE}{suffix}"));
            if from.exists() {
                std::fs::copy(&from, crash.join(&format!("{LEGACY_DB_FILE}{suffix}")))
                    .expect("copy");
                copied.push(suffix);
            }
        }
        drop(writer);
        assert!(copied.contains(&"-wal"), "the log existed: {copied:?}");
        let moved = crash.join(DB_FILE);
        assert!(matches!(
            adopt_legacy_store(crash.path(), &moved),
            Ok(Adoption::Moved { .. })
        ));
        assert_eq!(
            count_events(&moved, "98, 99"),
            2,
            "the row of the log is kept"
        );
    }

    #[test]
    fn with_both_files_the_new_one_wins_and_the_old_one_stays() {
        let dir = TestDir::new("datadir-both");
        let legacy = legacy_store(&dir);
        let before = std::fs::read(&legacy).expect("read");
        let db = dir.join(DB_FILE);
        std::fs::write(&db, b"new").expect("new");
        assert_eq!(
            adopt_legacy_store(dir.path(), &db),
            Ok(Adoption::LeftInPlace)
        );
        assert_eq!(std::fs::read(&legacy).expect("read"), before);
        assert_eq!(std::fs::read(&db).expect("read"), b"new");
    }

    /// A log left by a store that is not there would be applied to the moved file: the move is refused and
    /// nothing changes.
    #[test]
    fn a_stray_log_without_the_new_store_refuses_the_move() {
        let dir = TestDir::new("datadir-stray-wal");
        let legacy = legacy_store(&dir);
        let before = std::fs::read(&legacy).expect("read");
        std::fs::write(dir.join(&format!("{DB_FILE}-wal")), b"stray").expect("stray");
        let e = adopt_legacy_store(dir.path(), &dir.join(DB_FILE)).expect_err("refused");
        assert!(e.contains("exists without"), "{e}");
        assert_eq!(std::fs::read(&legacy).expect("read"), before);
        assert!(!dir.join(DB_FILE).exists());
    }

    /// TM-41, review L1 of d548748a: a compromised collector may plant a hard link to a file it cannot write as
    /// `perfy.v0.db-wal`; `migrate` run by an administrator must not truncate it in the checkpoint nor move it.
    #[test]
    fn a_hard_linked_log_is_refused_and_its_target_unchanged() {
        let dir = TestDir::new("datadir-linked-wal");
        let legacy = legacy_store(&dir);
        let before = std::fs::read(&legacy).expect("read");
        let elsewhere = TestDir::new("datadir-linked-wal-target");
        let target = elsewhere.join("admin-only.bin");
        std::fs::write(&target, b"must stay as it is").expect("target");
        std::fs::hard_link(&target, dir.join(&format!("{LEGACY_DB_FILE}-wal"))).expect("link");
        let e = adopt_legacy_store(dir.path(), &dir.join(DB_FILE)).expect_err("refused");
        assert!(e.contains("links"), "{e}");
        assert_eq!(std::fs::read(&target).expect("read"), b"must stay as it is");
        assert_eq!(std::fs::read(&legacy).expect("read"), before);
        assert!(std::fs::symlink_metadata(dir.join(DB_FILE)).is_err());
    }

    /// Review I1 of d548748a: a rollback journal next to a store in WAL mode is not Perfy's (SQLite would play
    /// it back into the store): either name refuses the move and nothing changes.
    #[test]
    fn a_planted_journal_is_refused() {
        for name in [LEGACY_DB_FILE, DB_FILE] {
            let dir = TestDir::new("datadir-journal");
            let legacy = legacy_store(&dir);
            let before = std::fs::read(&legacy).expect("read");
            let journal = dir.join(&format!("{name}-journal"));
            std::fs::write(&journal, b"planted journal, longer than a header").expect("journal");
            let e = adopt_legacy_store(dir.path(), &dir.join(DB_FILE)).expect_err(name);
            assert!(e.contains("-journal"), "{name}: {e}");
            assert_eq!(std::fs::read(&legacy).expect("read"), before, "{name}");
            assert!(journal.exists(), "{name}");
            assert!(
                std::fs::symlink_metadata(dir.join(DB_FILE)).is_err(),
                "{name}"
            );
        }
    }

    /// Review L2 of d548748a: a `perfy.db` that appears after the absence check (simulated by creating it just
    /// before the move) is never replaced: the move reports it and both files stay as they are.
    #[test]
    fn a_store_created_before_the_move_is_not_replaced() {
        let dir = TestDir::new("datadir-late-db");
        let legacy = legacy_store(&dir);
        let before = std::fs::read(&legacy).expect("read");
        let db = dir.join(DB_FILE);
        std::fs::write(&db, b"late").expect("late");
        assert_eq!(move_store_file(&legacy, &db), Ok(false));
        assert_eq!(std::fs::read(&db).expect("read"), b"late");
        assert_eq!(std::fs::read(&legacy).expect("read"), before);
    }

    /// BC-847: `query` and `doctor` open the store read-only, yet SQLite writes its shared-memory file; an
    /// administrator running them on the service's `data\` must not follow a planted hard link.
    #[test]
    fn query_and_doctor_refuse_a_hard_linked_shared_memory_file() {
        let dir = TestDir::new("datadir-query-shm");
        let elsewhere = TestDir::new("datadir-query-shm-target");
        let (db, target, before) = planted_shm(&dir, &elsewhere);
        let now = perfy_model::time::Timestamp::from_secs(1_791_100_200);
        let e = crate::query::run(&db, &crate::cli::Query::Series, now).expect_err("query");
        assert!(e.contains("links"), "{e}");
        let report = crate::doctor::gather(&db, Vec::new(), now);
        assert!(
            report.store.as_ref().is_err_and(|e| e.contains("links")),
            "{:?}",
            report.store.err()
        );
        assert_eq!(std::fs::read(&target).expect("read"), before);
    }

    /// Next step 31 (TM-41): while the store files are held, a file planted after the check cannot take the
    /// place of one (each name refuses a rename or delete, and an absent `-wal` and `-shm` are held too), and a
    /// read-only connection opened meanwhile reads the store; after the hold ends, the names are free again.
    #[test]
    fn held_store_files_cannot_be_replaced_until_released() {
        let dir = TestDir::new("datadir-held");
        let db = dir.join(DB_FILE);
        drop(perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("create"));
        assert!(!present(&dir.join(&format!("{DB_FILE}-wal"))));
        let held = hold_store_files(&db).expect("plain files");
        for suffix in ["", "-wal", "-shm"] {
            let name = dir.join(&format!("{DB_FILE}{suffix}"));
            assert!(present(&name), "{suffix} is held");
            assert!(
                std::fs::rename(&name, dir.join("swapped")).is_err(),
                "{suffix} cannot be renamed while held"
            );
            assert!(
                std::fs::remove_file(&name).is_err(),
                "{suffix} cannot be removed while held"
            );
        }
        let view = perfy_store::view::StoreView::open(&db).expect("a reader opens");
        view.series().expect("and reads");
        drop(view);
        drop(held);
        std::fs::rename(dir.join(&format!("{DB_FILE}-shm")), dir.join("swapped")).expect("free");
    }

    /// A file that is not a Perfy store is not moved either: the error names the old file.
    #[test]
    fn a_foreign_old_file_is_refused_and_stays() {
        let dir = TestDir::new("datadir-foreign");
        let legacy = dir.join(LEGACY_DB_FILE);
        std::fs::write(&legacy, b"not a database at all, longer than a header").expect("write");
        let e = adopt_legacy_store(dir.path(), &dir.join(DB_FILE)).expect_err("refused");
        assert!(e.contains(LEGACY_DB_FILE), "{e}");
        assert!(legacy.exists() && !dir.join(DB_FILE).exists());
    }
}
