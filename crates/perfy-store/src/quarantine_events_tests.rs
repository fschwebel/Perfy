//! The reads of the quarantine over a store whose `quarantine` table does not read (security review
//! quarantine-readers-1, BC-3980).

use super::*;
use crate::event::Event;
use crate::quarantine::{
    CorruptRow, Origin, holds_sealed_rows, raw_blocks_of, raw_rows_of_groups, read_raw_blocks_of,
    rows_in, starts_in,
};
use crate::testutil::{
    BASE, DAY, HOUR, SECOND, TestRow, fixture, frame, no_flush, proc_section, ts,
};
use crate::writer::StagePolicy;
use perfy_model::frame::SampleFlags;
use perfy_testkit::TestDir;

/// Security review quarantine-readers-1 (BC-3980): a store of two groups over a day (blocks of 4 h and of a day),
/// with one chunk of group 1 and the ticks row of its next block, the daily chunk of a series of group 2, a stage
/// row and a process block moved to quarantine, whose `quarantine` table then has a damaged page.
struct Unread {
    dir: TestDir,
    series: std::collections::BTreeMap<GroupId, Vec<SeriesId>>,
    /// The reads of the table before the damage.
    blocks: Vec<Vec<(i64, i64, bool)>>,
}

const RANGE: (i64, i64) = (BASE, BASE + DAY);

/// The moved blocks of each series of `series`, as `raw_blocks_of` gives them: start, end, whether a chunk.
fn blocks_of(
    conn: &Connection,
    series: &std::collections::BTreeMap<GroupId, Vec<SeriesId>>,
) -> Vec<Vec<(i64, i64, bool)>> {
    series
        .iter()
        .flat_map(|(g, ids)| ids.iter().map(move |s| (*g, *s)))
        .map(|(g, s)| {
            raw_blocks_of(conn, g, s, ts(RANGE.0), ts(RANGE.1), 16)
                .expect("blocks")
                .blocks
                .iter()
                .map(|b| (b.ts.micros(), b.end.micros(), b.chunk))
                .collect()
        })
        .collect()
}

impl Unread {
    /// `compacted`: the daily job then merges the day's blocks before the damage.
    fn new(name: &str, compacted: bool) -> Unread {
        let dir = TestDir::new(name);
        let (mut w, mut series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        series.remove(&GroupId(3));
        let rows: Vec<TestRow> = vec![(100, 1, 4, "cargo.exe", 156_250, 1 << 20, 0)];
        for minute in 0..20 * 60 {
            let tick = BASE + minute * 60 * SECOND;
            for (g, ids) in &series {
                let samples: Vec<_> = ids
                    .iter()
                    .map(|s| (*s, Some(1.0), SampleFlags::NONE))
                    .collect();
                let f = frame(*g, tick, &samples);
                if *g == GroupId(1) {
                    w.accept_with_processes(&f, Some(&proc_section(*g, tick, &rows)))
                        .expect("accept");
                } else {
                    w.accept(&f).expect("accept");
                }
            }
        }
        w.seal_due(ts(BASE + DAY)).expect("seal");
        let id = |sql: &str| -> i64 {
            w.connection()
                .query_row(sql, [], |r| r.get(0))
                .expect("row")
        };
        let start = |block: i64| BASE + block * 4 * HOUR;
        let chunk = |s: SeriesId, t: i64| {
            id(&format!(
                "SELECT id FROM raw_chunk WHERE series = {} AND block_start = {t}",
                s.0
            ))
        };
        let of = |sql: &str, t: i64| {
            id(&format!(
                "SELECT id FROM {sql} WHERE sample_group = 1 AND block_start = {t}"
            ))
        };
        let moved = [
            (
                Origin::RawChunk,
                chunk(series[&GroupId(1)][0], start(1)),
                start(1),
            ),
            (Origin::RawTicks, of("raw_ticks", start(2)), start(2)),
            (Origin::RawChunk, chunk(series[&GroupId(2)][1], BASE), BASE),
            (Origin::ProcBlock, of("proc_block", start(3)), start(3)),
        ];
        // A day without a ticks row is not compacted: its chunks have no ticks.
        let moved: Vec<CorruptRow> = moved
            .into_iter()
            .filter(|(origin, ..)| !compacted || *origin != Origin::RawTicks)
            .map(|(origin, id, t)| CorruptRow {
                origin,
                id,
                ts: ts(t),
                reason: "test".to_owned(),
            })
            .collect();
        assert_eq!(w.quarantine(&moved).expect("quarantine"), moved.len());
        // A stage row that a start refused, at 17:03:20.
        crate::event::insert(
            w.connection(),
            &Event::Quarantine {
                ts: ts(BASE + 17 * HOUR + 200 * SECOND),
                quarantine_id: 9,
            },
        )
        .expect("event");
        if compacted {
            let report = w
                .run_daily(ts(BASE + DAY + HOUR), &crate::jobs::JobPolicy::default())
                .expect("daily job");
            assert_eq!(report.compact.group_days, 1, "group 1's day");
        }
        let blocks = blocks_of(w.connection(), &series);
        drop(w);
        crate::testutil::break_last_leaf(&dir.join("perfy.db"), "quarantine");
        Unread {
            dir,
            series,
            blocks,
        }
    }

    fn conn(&self) -> Connection {
        crate::db::open(&self.dir.join("perfy.db"), crate::db::Access::ReadOnly).expect("open")
    }
}

/// The moved blocks of a series are those the table gave, told by the moves' events and by what is still stored: a
/// block whose ticks row and chunk are stored is read, also beside the move of another series' chunk, a process
/// block or a stage row; a series whose chunk went, or whose group's ticks row went, keeps it as unknown.
#[test]
fn the_moved_blocks_of_a_series_are_told_without_the_table() {
    let store = Unread::new("quarantine-page-blocks", false);
    let conn = store.conn();
    assert!(
        read_raw_blocks_of(
            &conn,
            GroupId(1),
            store.series[&GroupId(1)][0],
            ts(RANGE.0),
            ts(RANGE.1),
            16
        )
        .is_err_and(|e| does_not_read(&e)),
        "the table does not read"
    );
    assert_eq!(
        (
            blocks_of(&conn, &store.series),
            store.blocks.iter().map(Vec::len).collect::<Vec<_>>()
        ),
        (store.blocks.clone(), vec![2, 1, 1, 0, 1, 0])
    );
}

/// The other reads of the table: the raw rows of groups (the moved chunks with their series, the ticks row without),
/// the process blocks (the caller leaves out those still stored) and the two existence tests, which count every
/// move of the range, whatever its origin.
#[test]
fn the_other_quarantine_reads_answer_without_the_table() {
    let store = Unread::new("quarantine-page-others", false);
    let conn = store.conn();
    let (from, to) = (ts(RANGE.0), ts(RANGE.1));
    let hour = |t: Timestamp| (t.micros() - BASE) / HOUR;
    let rows = raw_rows_of_groups(&conn, &[GroupId(1), GroupId(2)], from, to, 16).expect("rows");
    let (g1, g2) = (&store.series[&GroupId(1)], &store.series[&GroupId(2)]);
    let processes: Vec<i64> = rows_in(&conn, Origin::ProcBlock, from, to, 16)
        .expect("rows")
        .rows
        .iter()
        .map(|q| hour(q.ts))
        .collect();
    let bounded = raw_rows_of_groups(&conn, &[GroupId(1), GroupId(2)], from, to, 2).expect("rows");
    assert_eq!(
        (
            rows.rows
                .iter()
                .map(|q| (hour(q.block.ts), hour(q.block.end), q.series))
                .collect::<Vec<_>>(),
            rows.unread.is_some(),
            (bounded.rows.len(), bounded.more),
            processes,
            starts_in(&conn, Origin::RawTicks, from, to).expect("exists"),
            holds_sealed_rows(&conn, ts(BASE + 9 * HOUR), ts(BASE + 11 * HOUR)).expect("exists"),
        ),
        (
            vec![(0, 24, Some(g2[1])), (4, 8, Some(g1[0])), (8, 12, None)],
            true,
            (2, true),
            vec![0, 4, 8, 12, 16],
            true,
            false
        )
    );
}

/// An interrupt, a busy database and an error that is not of the file stay the caller's.
#[test]
fn only_a_damaged_file_or_disk_is_read_without_the_table() {
    let of = |code: i32| {
        does_not_read(&rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            None,
        ))
    };
    use rusqlite::ffi;
    assert_eq!(
        (
            [ffi::SQLITE_CORRUPT, ffi::SQLITE_IOERR].map(of),
            [
                ffi::SQLITE_INTERRUPT,
                ffi::SQLITE_BUSY,
                ffi::SQLITE_LOCKED,
                ffi::SQLITE_NOMEM,
                ffi::SQLITE_FULL,
                ffi::SQLITE_ERROR
            ]
            .map(of)
        ),
        ([true; 2], [false; 6])
    );
}

/// Once a compaction merged the day's blocks, nothing tells which of them lost a row before: each block of group 1
/// around a move counts as gone for each of its series, so that no moved sample is read as good. Every block the table
/// gave is among those told without it, and a series of the daily group whose chunk is stored has none.
#[test]
fn the_blocks_moved_before_a_compaction_stay_unknown_without_the_table() {
    let store = Unread::new("quarantine-page-compacted", true);
    let told = blocks_of(&store.conn(), &store.series);
    let covered = store.blocks.iter().zip(&told).all(|(table, told)| {
        table
            .iter()
            .all(|t| told.iter().any(|b| b.0 <= t.0 && t.1 <= b.1))
    });
    assert_eq!(
        (covered, told.iter().map(Vec::len).collect::<Vec<_>>()),
        (true, vec![4, 4, 4, 0, 1, 0]),
        "{told:?}"
    );
}
