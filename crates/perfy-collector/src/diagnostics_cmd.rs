//! `perfy-collector diagnostics --data-dir <dir>` (DEC-108, M10.9): the sizes of a data directory's database for
//! the soak (testing.md §14): the database file, its write-ahead log, the page size and the page and freelist
//! counts. The sizes are those of the files before the database is opened; the counts come from a read-only
//! view ([`StoreView::pages`]), so they include the pages still in the WAL. No pipe and no provider: it runs
//! next to a running console host (WAL readers do not block the writer). Numbers use the invariant format
//! (decimal point, no grouping), sizes are in MB (10^6 bytes) with the exact byte count.

use crate::format;
use perfy_model::time::Timestamp;
use perfy_store::view::{Pages, StoreView};
use std::path::Path;

/// The facts printed by [`render`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub database: String,
    pub file_bytes: u64,
    /// 0 when the WAL file does not exist.
    pub wal_bytes: u64,
    pub pages: Pages,
}

fn mb(bytes: u64) -> String {
    format!("{:.2} MB ({bytes} B)", bytes as f64 / 1e6)
}

/// Reads the facts of the database at `db`.
pub fn gather(db: &Path) -> Result<Facts, String> {
    if !db.is_file() {
        return Err(crate::datadir::missing_store(db));
    }
    let file_bytes = std::fs::metadata(db)
        .map_err(|e| format!("cannot read the size of the database: {e}"))?
        .len();
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    let wal_bytes = match std::fs::metadata(Path::new(&wal)) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(format!("cannot read the size of the WAL: {e}")),
    };
    // TM-41 (BC-847): an administrator may run this on the service's `data\`; no planted link is followed.
    // The files stay held until `view` closes (declared after `_held`, it drops first).
    let _held = crate::datadir::hold_store_files(db)?;
    let view = StoreView::open(db).map_err(|e| format!("cannot open the database: {e}"))?;
    let pages = view
        .pages()
        .map_err(|e| format!("cannot read the page counts: {e}"))?;
    Ok(Facts {
        database: db
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        file_bytes,
        wal_bytes,
        pages,
    })
}

/// The report, one fact per line.
pub fn render(f: &Facts, now: Timestamp) -> String {
    let p = &f.pages;
    format!(
        "perfy-collector diagnostics, {}\n\
         database: {}\n\
         database file: {}\n\
         WAL file: {}\n\
         page size: {} B\n\
         pages: {}, {}\n\
         freelist pages: {}, {}\n",
        format::utc(now),
        perfy_model::sanitize::text(&f.database, perfy_model::sanitize::MAX_LINE),
        mb(f.file_bytes),
        mb(f.wal_bytes),
        p.page_size,
        p.page_count,
        mb(p.page_count.saturating_mul(p.page_size)),
        p.freelist_count,
        mb(p.freelist_count.saturating_mul(p.page_size)),
    )
}

/// The command: gathers and renders.
pub fn run(db: &Path, now: Timestamp) -> Result<String, String> {
    gather(db).map(|f| render(&f, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_uses_the_invariant_format_and_mb() {
        let facts = Facts {
            database: "perfy.db".to_owned(),
            file_bytes: 1_234_567_890,
            wal_bytes: 4_120_032,
            pages: Pages {
                page_size: 4096,
                page_count: 301_408,
                freelist_count: 3,
            },
        };
        let text = render(&facts, Timestamp::from_secs(1_791_100_200));
        assert_eq!(
            text,
            "perfy-collector diagnostics, 2026-10-04T07:50:00Z\n\
             database: perfy.db\n\
             database file: 1234.57 MB (1234567890 B)\n\
             WAL file: 4.12 MB (4120032 B)\n\
             page size: 4096 B\n\
             pages: 301408, 1234.57 MB (1234567168 B)\n\
             freelist pages: 3, 0.01 MB (12288 B)\n"
        );
    }

    /// BC-847: SQLite writes the shared-memory file even for a read-only connection; a planted hard link is
    /// refused before the store is opened, and its target is unchanged.
    #[test]
    fn a_hard_linked_shared_memory_file_is_refused() {
        let dir = perfy_testkit::TestDir::new("diagnostics-linked-shm");
        let elsewhere = perfy_testkit::TestDir::new("diagnostics-linked-shm-target");
        let (db, target, before) = crate::datadir::planted_shm(&dir, &elsewhere);
        let e = gather(&db).expect_err("refused");
        assert!(e.contains("links"), "{e}");
        assert_eq!(std::fs::read(&target).expect("read"), before);
    }

    #[test]
    fn a_missing_database_is_an_error_not_a_new_file() {
        let dir = perfy_testkit::TestDir::new("diagnostics-missing");
        let db = dir.join("perfy.db");
        let e = gather(&db).expect_err("no database");
        assert!(e.contains("holds no database"), "{e}");
        assert!(!db.exists());
    }
}
