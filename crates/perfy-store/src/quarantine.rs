//! Quarantine: a stored row whose blob fails to decode (or whose content contradicts the catalogue) is moved
//! to the `quarantine` table with the reason, and a `Quarantine` event is recorded, in one transaction. The
//! data is kept for inspection, except a blob longer than its origin's cap, which is not read, and a value that is no
//! blob (item 518); startup and queries continue without it.

use crate::event::{self, Event};
use perfy_model::time::Timestamp;
use rusqlite::Connection;

/// The table a quarantined row came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Stage,
    RawTicks,
    RawChunk,
    Rollup,
    ProcBlock,
}

impl Origin {
    pub fn table(self) -> &'static str {
        match self {
            Origin::Stage => "stage",
            Origin::RawTicks => "raw_ticks",
            Origin::RawChunk => "raw_chunk",
            Origin::Rollup => "rollup",
            Origin::ProcBlock => "proc_block",
        }
    }

    /// The size cap of the origin's blobs (item 518, BC-3327): every read refuses a longer blob unread, and so does
    /// the copy into quarantine. `None` for the stage rows and the process blocks, which have none.
    pub fn max_blob(self) -> Option<usize> {
        match self {
            Origin::Stage | Origin::ProcBlock => None,
            Origin::RawTicks => Some(crate::ticks::MAX_BLOB),
            Origin::RawChunk => Some(crate::chunk::MAX_BLOB),
            Origin::Rollup => Some(crate::rollup::MAX_BLOB),
        }
    }
}

/// A row that failed to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptRow {
    pub origin: Origin,
    pub id: i64,
    /// Where the row's data starts on the timeline (stage t0 or block start).
    pub ts: Timestamp,
    pub reason: String,
}

/// A row moved to quarantine, as a reader of its origin's data sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quarantined {
    /// Where the row's data starts on the timeline (its block start).
    pub ts: Timestamp,
    /// Why it was moved.
    pub reason: String,
}

/// The rows of `origin` moved to quarantine whose data starts in `[from, to)`, in time order (item 513, BC-3401): a
/// reader tells the span of such a row, whose data is unknown, from a span that never had any. The table keeps no
/// group or series, so the caller attributes a row by its own stored rows. At most one row per stored row that
/// started in the range (a row moves once).
pub fn rows_in(
    conn: &Connection,
    origin: Origin,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<Vec<Quarantined>> {
    if from >= to {
        return Ok(Vec::new());
    }
    crate::interrupt::check()?;
    let mut st = conn.prepare(
        "SELECT ts, reason FROM quarantine WHERE origin = ?1 AND ts >= ?2 AND ts < ?3 ORDER BY ts, id",
    )?;
    let rows = st.query_map((origin.table(), from.micros(), to.micros()), |r| {
        Ok(Quarantined {
            ts: Timestamp::from_micros(r.get(0)?),
            reason: r.get(1)?,
        })
    })?;
    rows.collect()
}

/// Whether a sealed row (`raw_ticks` or `raw_chunk`, of any group or series) whose block starts in
/// `[from, to)` was moved to quarantine: rollups written before the move hold seconds that the rows no longer have,
/// so they are not written again from what is left (the relabel, N3R-F18).
pub fn holds_sealed_rows(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM quarantine WHERE origin IN ('raw_ticks', 'raw_chunk') \
         AND ts >= ?1 AND ts < ?2)",
        (from.micros(), to.micros()),
        |r| r.get(0),
    )
}

/// Moves `row` to the quarantine table and records the event; returns the quarantine id, or `None` if the
/// row no longer exists (already moved). Only a blob is copied, and only up to its origin's cap
/// ([`Origin::max_blob`]): a longer blob would be read whole by the copy, which every read of it refuses (item 518,
/// BC-3327, BC-3425), and a value that is no blob (NULL, or another type in a damaged file) cannot be stored in the
/// quarantine's `data BLOB NOT NULL`, so the move of such a row failed (BC-3426). The quarantine row keeps an empty
/// blob in their place, and its reason, which the read's refusal gave, names the cap or the value that is no blob.
pub fn move_row(conn: &Connection, row: &CorruptRow) -> rusqlite::Result<Option<i64>> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let table = row.origin.table();
    // `typeof` and `octet_length` read the type and the length from the record header, without the value
    // (`capped::capped_blob!`).
    let data = match row.origin.max_blob() {
        Some(max) => {
            format!(
                "CASE WHEN typeof(data) = 'blob' AND octet_length(data) <= {max} THEN data ELSE x'' END"
            )
        }
        None => "CASE WHEN typeof(data) = 'blob' THEN data ELSE x'' END".to_owned(),
    };
    let copied = tx.execute(
        &format!(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data) \
             SELECT ?1, ?2, id, ?3, {data} FROM {table} WHERE id = ?4"
        ),
        (row.ts.micros(), table, &row.reason, row.id),
    )?;
    if copied == 0 {
        return Ok(None);
    }
    let quarantine_id = tx.last_insert_rowid();
    tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [row.id])?;
    if row.origin == Origin::Stage {
        // A stage row removed outside the seal: readers' shared open blocks are rebuilt (R8-F02).
        crate::writer::bump_epoch(&tx)?;
    }
    event::insert(
        &tx,
        &Event::Quarantine {
            ts: row.ts,
            quarantine_id,
        },
    )?;
    tx.commit()?;
    Ok(Some(quarantine_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        BASE, DAY, HOUR, SECOND, TestRow, fixture, frame, loosened, proc_section, ts,
    };
    use crate::writer::StagePolicy;
    use perfy_model::frame::{GroupId, SampleFlags};
    use perfy_testkit::TestDir;

    /// Item 518 (BC-3426): chunk rows whose value is no blob, which only a damaged file holds (a text after one
    /// flipped bit of its serial type, NULL, an integer, a real), are reported by the reader and all moved to
    /// quarantine, each with an empty blob; the reader then reads their blocks with the series' samples invalid and
    /// reports nothing. The quarantine's `data BLOB NOT NULL` refused such a value as it was: the first move failed,
    /// and the rows after it stayed.
    #[test]
    fn values_that_are_no_blob_are_moved_to_quarantine_with_an_empty_blob() {
        use crate::chunk::ChunkSample;
        use crate::open_block::Columns;
        use crate::seal::{encode_block, insert_block};
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-no-blob");
        let (w, series) = fixture(dir.path(), StagePolicy::default());
        let s = series[&G1][0];
        // Five sealed 4 h blocks, one tick a minute.
        for block in 0..5 {
            let start = BASE + block * 4 * HOUR;
            let ticks: Vec<_> = (0..240).map(|i| ts(start + i * 60 * SECOND)).collect();
            let columns: Columns = series[&G1]
                .iter()
                .map(|id| {
                    let sample = ChunkSample {
                        value: Some(1),
                        flags: SampleFlags::NONE,
                    };
                    (*id, vec![sample; ticks.len()])
                })
                .collect();
            let block = encode_block(G1, ts(start), &ticks, &columns).expect("block");
            insert_block(w.connection(), &block).expect("insert");
        }
        drop(w);
        let path = dir.join("perfy.db");
        let damaged = loosened(
            &path,
            "raw_chunk",
            ("data BLOB NOT NULL", "data BLOB"),
            &format!(
                "UPDATE raw_chunk SET data = CASE block_start WHEN {} THEN 'text in place of a blob' \
                 WHEN {} THEN NULL WHEN {} THEN 7 ELSE 2.5 END WHERE series = {} AND block_start < {}",
                BASE,
                BASE + 4 * HOUR,
                BASE + 8 * HOUR,
                s.0,
                BASE + 16 * HOUR
            ),
        );
        let mut w = crate::writer::Writer::resume(
            crate::db::open(&path, crate::db::Access::ReadWrite).expect("open"),
            StagePolicy::default(),
        )
        .expect("writer");
        // The points read, those with a value, and the rows reported.
        let read = |w: &crate::writer::Writer| {
            let read =
                crate::reader::read_series(w.connection(), None, s, ts(BASE), ts(BASE + DAY))
                    .expect("read");
            let valued = read.points.iter().filter(|p| p.value.is_some()).count();
            (read.points.len(), valued, read.corrupt)
        };
        let before = read(&w);
        let moved = w.quarantine(&before.2).map_err(|e| e.to_string());
        let quarantined: Vec<(String, String, String, i64)> = w
            .connection()
            .prepare(
                "SELECT origin, reason, typeof(data), length(data) FROM quarantine ORDER BY id",
            )
            .expect("prepare")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows");
        let after = read(&w);
        let no_blob = (
            "raw_chunk".to_owned(),
            "invalid data: chunk row value that is no blob".to_owned(),
            "blob".to_owned(),
            0,
        );
        // Before the move the four blocks read as gaps; after it, as blocks whose samples of the series are invalid.
        assert_eq!(
            (
                damaged,
                (before.0, before.1, before.2.len()),
                moved,
                quarantined,
                (after.0, after.1, after.2.len())
            ),
            (
                4,
                (240, 240, 4),
                Ok(4),
                vec![no_blob.clone(), no_blob.clone(), no_blob.clone(), no_blob],
                (1200, 240, 0)
            )
        );
    }

    /// Item 513 (BC-3401): `rows_in` lists the process block the writer moved to quarantine by its block start and
    /// reason, only within its range and only for its origin.
    #[test]
    fn a_quarantined_process_block_is_listed_by_its_start_and_reason() {
        const G1: GroupId = GroupId(1);
        let dir = TestDir::new("quarantine-rows-in");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        let s = series[&G1][0];
        let rows: Vec<TestRow> = vec![(100, 1, 4, "cargo.exe", 156_250, 1 << 20, 0)];
        // One tick in each of three 4 h blocks and one in the fourth, which seals the third.
        for block in 0..4 {
            let tick = BASE + block * 4 * HOUR;
            let f = frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
            w.accept_with_processes(&f, Some(&proc_section(G1, tick, &rows)))
                .expect("accept");
        }
        let middle = BASE + 4 * HOUR;
        w.connection()
            .execute(
                "UPDATE proc_block SET tick_count = tick_count + 1 WHERE block_start = ?1",
                [middle],
            )
            .expect("corrupt");
        let read = crate::proc_query::read_procs(w.connection(), None, ts(BASE), ts(BASE + DAY))
            .expect("read");
        assert_eq!(w.quarantine(&read.corrupt).expect("quarantine"), 1);
        let listed = |origin: Origin, from: i64, to: i64| {
            rows_in(w.connection(), origin, ts(from), ts(to)).expect("rows")
        };
        assert_eq!(
            (
                listed(Origin::ProcBlock, BASE, BASE + DAY),
                listed(Origin::ProcBlock, BASE, middle),
                listed(Origin::ProcBlock, middle + SECOND, BASE + DAY),
                listed(Origin::RawChunk, BASE, BASE + DAY),
            ),
            (
                vec![Quarantined {
                    ts: ts(middle),
                    reason: "1 ticks and 1 rows for a row of 2 ticks and 1 rows".to_owned(),
                }],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
        );
    }
}
