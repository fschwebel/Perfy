//! Stage tables with one damaged row number, as one flipped bit on disk leaves it (security review stage-1, BC-3746):
//! the writer's start, a crash after it, the next seal, and the readers' open blocks.

use super::*;
use crate::db::{Access, open};
use crate::reader::open_block_from_stage;
use crate::shared_open::SharedOpenBlock;
use crate::testutil::{
    BASE, HOUR, RowNumber, SECOND, Stored, desc, first_difference, fixture, frame, no_flush,
    row_numbers, set_row_number, stored, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_testkit::{Rng, TestDir};
use std::path::{Path, PathBuf};

const G1: GroupId = GroupId(1);
const G2: GroupId = GroupId(2);
/// Ticks of group 1 in a stage row (the stage interval).
const ROW_TICKS: i64 = 5;

/// A closed store whose stage table holds `rows` rows of [`ROW_TICKS`] seconds of group 1 and a tick of group 2 now
/// and then, none of it sealed, on several leaf pages; `wide`: with so many series that a row has overflow pages.
struct StageStore {
    dir: TestDir,
    series: Vec<SeriesId>,
    data: Stored,
}

impl StageStore {
    fn new(name: &str, rows: i64, wide: bool) -> StageStore {
        let dir = TestDir::new(name);
        let (mut w, groups) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let mut series = groups[&G1].clone();
        if wide {
            for i in 0..400 {
                let d = desc(&format!("wide.s{i}"), 1.0);
                series.push(w.register_series(&d, G1, ts(BASE)).expect("series"));
            }
        }
        let mut rng = Rng::new(0x5746);
        for i in 0..rows * ROW_TICKS {
            let t = BASE + i * SECOND;
            let samples: Vec<_> = series
                .iter()
                .map(|s| (*s, Some(rng.below(1 << 20) as f64), SampleFlags::NONE))
                .collect();
            assert!(w.accept(&frame(G1, t, &samples)).expect("accept g1"));
            if i % 30 == 0 {
                let slow = [(groups[&G2][0], Some(i as f64), SampleFlags::NONE)];
                assert!(w.accept(&frame(G2, t, &slow)).expect("accept g2"));
            }
        }
        w.stage().expect("stage");
        let data = stored(&w);
        drop(w);
        StageStore { dir, series, data }
    }

    fn db(&self) -> PathBuf {
        self.dir.join("perfy.db")
    }

    /// A copy of the store whose file `damage` changes.
    fn copy(&self, damage: impl FnOnce(&Path)) -> TestDir {
        let copy = TestDir::new("stage-number-case");
        std::fs::copy(self.db(), copy.join("perfy.db")).expect("copy");
        damage(&copy.join("perfy.db"));
        copy
    }

    /// What the store holds without the ticks of the stage row `id`.
    fn without_row(&self, id: i64) -> Stored {
        let conn = open(&self.db(), Access::ReadOnly).expect("open");
        let (t0, t1): (i64, i64) = conn
            .query_row("SELECT t0, t1 FROM stage WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .expect("row");
        let mut data = self.data.clone();
        for ticks in data.values_mut() {
            ticks.retain(|(t, _)| !(t0..=t1).contains(&t.micros()));
        }
        data.retain(|_, ticks| !ticks.is_empty());
        data
    }
}

/// The ticks of every group in `data`, one per series.
fn held(data: &Stored) -> usize {
    data.values().map(Vec::len).sum()
}

/// The ticks of every group that `block` holds.
fn held_block(block: &crate::open_block::OpenBlock) -> usize {
    block
        .group_ids()
        .into_iter()
        .filter_map(|g| block.group(g).map(|(t, _)| t.len()))
        .sum()
}

/// What a store whose stage table is damaged goes through: a reader before the writer's start, the start, three more
/// rows staged, a crash (the writer dropped, nothing sealed), a second start, a reader, and the seal of the open
/// block with a last start after it. Says where samples differ from `data` plus those rows, at the first step that
/// loses some, and which rows went to quarantine.
fn run(copy: &TestDir, series: &[SeriesId], data: &Stored) -> Result<Vec<String>, String> {
    let path = copy.join("perfy.db");
    let read = |step: &str, expected: &Stored| -> Result<(), String> {
        let conn = open(&path, Access::ReadOnly).map_err(|e| format!("{step}: {e}"))?;
        let own = open_block_from_stage(&conn).map_err(|e| format!("{step}: {e}"))?;
        let ticks = held(expected);
        let shared = SharedOpenBlock::new();
        // The second read extends the first one's version, when it was kept.
        for n in 0..2 {
            let shared = shared.read(&conn).map_err(|e| format!("{step}: {e}"))?;
            if held_block(shared.block()) != ticks {
                return Err(format!("{step}: shared read {n} without every tick"));
            }
            if shared.skipped() != own.skipped {
                return Err(format!("{step}: shared read {n} skips other rows"));
            }
        }
        if held_block(&own.block) != ticks {
            return Err(format!("{step}: a reader's own block without every tick"));
        }
        Ok(())
    };
    let start = |step: &str| -> Result<Writer, String> {
        let conn = open(&path, Access::ReadWrite).map_err(|e| format!("{step}: {e}"))?;
        let w = Writer::resume(conn, StagePolicy::default()).map_err(|e| format!("{step}: {e}"))?;
        no_flush(&w);
        Ok(w)
    };
    let differs = |step: &str, w: &Writer, expected: &Stored| -> Result<(), String> {
        first_difference(&stored(w), expected).map_or(Ok(()), |d| Err(format!("{step}: {d}")))
    };
    read("before the start", data)?;
    let mut w = start("start")?;
    differs("start", &w, data)?;
    let last = data[&G1].last().expect("ticks").0.micros();
    for i in 1..=3 * ROW_TICKS {
        let samples: Vec<_> = series
            .iter()
            .map(|s| (*s, Some(i as f64), SampleFlags::NONE))
            .collect();
        let f = frame(G1, last + i * SECOND, &samples);
        w.accept(&f).map_err(|e| format!("accept: {e}"))?;
    }
    w.stage().map_err(|e| format!("stage: {e}"))?;
    let grown = stored(&w);
    drop(w);
    let mut w = start("second start")?;
    differs("second start", &w, &grown)?;
    read("after the second start", &grown)?;
    w.seal_due(ts(BASE + 24 * HOUR))
        .map_err(|e| format!("seal: {e}"))?;
    drop(w);
    let w = start("start after the seal")?;
    differs("start after the seal", &w, &grown)?;
    let mut st = w
        .connection()
        .prepare("SELECT origin, reason FROM quarantine ORDER BY id")
        .expect("prepare");
    let moved = st
        .query_map([], |r| {
            Ok(format!(
                "{}: {}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?
            ))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    Ok(moved)
}

/// Runs every bit of the row numbers `chosen` of `store` through [`run`]: the failures, by row and bit. A flip that
/// keeps the number's length must cost nothing and move nothing to quarantine; one that changes it shifts the row's
/// own columns by a byte, and only that row's ticks may go.
fn failures(store: &StageStore, chosen: &[RowNumber]) -> Vec<String> {
    let mut out = Vec::new();
    for n in chosen {
        for bit in 0..8 * n.len {
            let shifted = bit % 8 == 7;
            let copy = store.copy(|path| flip(path, n, bit));
            let expected = if shifted && !n.interior {
                store.without_row(n.number)
            } else {
                store.data.clone()
            };
            let found = match run(&copy, &store.series, &expected) {
                Ok(moved) if moved.is_empty() || (shifted && moved.len() == 1) => continue,
                Ok(moved) => format!("moved to quarantine: {moved:?}"),
                Err(e) => e,
            };
            out.push(format!("row {} bit {bit}: {found}", n.number));
        }
    }
    out
}

/// Flips bit `bit` (0 the lowest of the last byte) of the row number `n` in the closed store at `path`.
fn flip(path: &Path, n: &RowNumber, bit: usize) {
    let mut file = std::fs::read(path).expect("read");
    file[n.at + n.len - 1 - bit / 8] ^= 1 << (bit % 8);
    std::fs::write(path, &file).expect("write");
}

/// The row numbers a damage can stand at that a search meets differently: the first, middle and last cells of a leaf
/// page, the last row of the table, and two keys of the page above the leaves (the first one is stored at the end of
/// its page, which a longer one overlaps).
fn chosen(numbers: &[RowNumber]) -> Vec<RowNumber> {
    let leaf: Vec<&RowNumber> = numbers
        .iter()
        .filter(|n| !n.interior && n.leaf == 2)
        .collect();
    let keys: Vec<&RowNumber> = numbers.iter().filter(|n| n.interior).collect();
    let last = numbers.iter().rfind(|n| !n.interior).expect("rows");
    let (n, k) = (leaf.len(), keys.len());
    assert!(n > 2 && k > 2, "{n} rows on a leaf page, {k} keys above");
    [leaf[0], leaf[n / 2], leaf[n - 1], last, keys[0], keys[2]]
        .into_iter()
        .cloned()
        .collect()
}

/// Security review stage-1: one flipped bit in one row number of the stage table. The start read each row by a search
/// for the next number after the last one: it skipped sound rows, quarantined rows it had already replayed, or went
/// round for ever (this test then hangs). The start now restores every sound row, moves none to quarantine, and keeps
/// them through a crash and the next seal; a reader's open block holds them too.
#[test]
fn one_damaged_stage_row_number_costs_no_other_row() {
    let store = StageStore::new("stage-number", 300, false);
    let chosen = chosen(&row_numbers(&store.db(), "stage"));
    assert_eq!(failures(&store, &chosen), Vec::<String>::new());
}

/// As [`one_damaged_stage_row_number_costs_no_other_row`], with rows that have overflow pages: a number whose length
/// changes misplaces the row's overflow pointer too, so the row reads with SQLITE_CORRUPT, which failed every start.
#[test]
fn one_damaged_number_of_a_stage_row_with_overflow_pages_costs_no_other_row() {
    let store = StageStore::new("stage-number-wide", 170, true);
    let numbers = row_numbers(&store.db(), "stage");
    let row = numbers
        .iter()
        .find(|n| !n.interior && n.number == 135)
        .expect("row 135");
    assert_eq!(
        failures(&store, std::slice::from_ref(row)),
        Vec::<String>::new()
    );
}

/// The row stored at the end of leaf page `leaf`, the first one written on it.
fn at_the_end(numbers: &[RowNumber], leaf: usize) -> &RowNumber {
    numbers
        .iter()
        .filter(|n| !n.interior && n.leaf == leaf)
        .max_by_key(|n| n.at)
        .expect("a row")
}

/// A connection whose page cache holds 4 pages.
fn with_four_pages(path: &Path, access: Access) -> Connection {
    let conn = open(path, access).expect("open");
    conn.pragma_update(None, "cache_size", 4).expect("cache");
    conn
}

/// Security review stagewalk-1 (BC-3746): the first row written on a page lies at its end, so its number, one byte
/// longer, makes its cell overlap the end of the page, and `cell_size_check` refuses the page each time SQLite loads it.
/// The walk's second try passed only while the page was still in the cache, that is on a table of fewer pages than the
/// cache holds: with more (480 pages of the writer's, 125 of a reader's), every start failed. The cache holds 4 pages
/// here, and the check is on again after the walk.
#[test]
fn a_page_with_a_cell_past_its_end_is_read_whatever_the_cache_holds() {
    let store = StageStore::new("stage-number-cache", 500, false);
    let numbers = row_numbers(&store.db(), "stage");
    let last_leaf = numbers.iter().map(|n| n.leaf).max().expect("rows");
    assert!(last_leaf > 9, "{last_leaf} leaf pages");
    let check = |conn: &Connection| -> i64 {
        conn.pragma_query_value(None, "cell_size_check", |r| r.get(0))
            .expect("pragma")
    };
    let mut wrong = Vec::new();
    for leaf in 6..last_leaf {
        let at_the_end = at_the_end(&numbers, leaf);
        let copy = store.copy(|path| flip(path, at_the_end, 7));
        let path = copy.join("perfy.db");
        let expected = store.without_row(at_the_end.number);
        let ticks = held(&expected);
        let conn = with_four_pages(&path, Access::ReadOnly);
        let own = open_block_from_stage(&conn).map(|r| held_block(&r.block) == ticks);
        let shared = SharedOpenBlock::new()
            .read(&conn)
            .map(|r| held_block(r.block()) == ticks);
        let w = Writer::resume(
            with_four_pages(&path, Access::ReadWrite),
            StagePolicy::default(),
        );
        let start = w.map(|w| {
            no_flush(&w);
            (
                first_difference(&stored(&w), &expected),
                check(w.connection()),
            )
        });
        let found = (own, shared, check(&conn), start);
        if !matches!(found, (Ok(true), Ok(true), 1, Ok((None, 1)))) {
            wrong.push(format!("row {}: {found:?}", at_the_end.number));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// Every bit of every row number of the stage table (about 3,500 damages).
#[test]
fn slow_every_bit_of_every_stage_row_number() {
    let store = StageStore::new("stage-number-all", 300, false);
    let numbers = row_numbers(&store.db(), "stage");
    let found: Vec<String> = std::thread::scope(|s| {
        let store = &store;
        let parts: Vec<_> = numbers
            .chunks(numbers.len().div_ceil(8))
            .map(|part| s.spawn(move || failures(store, part)))
            .collect();
        parts
            .into_iter()
            .flat_map(|p| p.join().expect("part"))
            .collect()
    });
    assert_eq!(found, Vec::<String>::new());
}

/// Security review stage-1, the crafted case: every group is sealed past its last staged tick, so that the rows
/// restore nothing and none is refused, and the first row of a leaf page has the number of the row before it. The
/// search for the next number found the same row again for ever, and the service never opened its pipe.
#[test]
fn a_start_over_sealed_stage_rows_out_of_order_ends() {
    let store = StageStore::new("stage-number-sealed", 300, false);
    let numbers = row_numbers(&store.db(), "stage");
    let first = numbers
        .iter()
        .find(|n| !n.interior && n.leaf == 3)
        .expect("a fourth leaf page")
        .clone();
    let copy = store.copy(|path| {
        let conn = open(path, Access::ReadWrite).expect("open");
        for g in [G1, G2] {
            crate::seal::set_sealed_until(&conn, g, ts(BASE + 24 * HOUR)).expect("mark");
        }
        drop(conn);
        set_row_number(path, &first, first.number - 1);
    });
    let conn = open(&copy.join("perfy.db"), Access::ReadWrite).expect("open");
    let w = Writer::resume(conn, StagePolicy::default()).expect("the start ends");
    no_flush(&w);
    assert!(w.block().group_ids().is_empty(), "every tick is sealed");
}

/// The last stage row numbered `i64::MAX`: SQLite numbers the next rows at random then, so the rows staged after the
/// start lay in no order of time, and the start after a crash refused most of them. The start gives the row the number
/// after the row before it, and the rows staged since are all restored.
#[test]
fn a_last_stage_row_numbered_i64_max_leaves_the_next_rows_in_order() {
    let store = StageStore::new("stage-number-max", 20, false);
    let copy = store.copy(|path| {
        rusqlite::Connection::open(path)
            .expect("open")
            .execute(
                "UPDATE stage SET id = ?1 WHERE id = (SELECT max(id) FROM stage)",
                [i64::MAX],
            )
            .expect("number");
    });
    assert_eq!(run(&copy, &store.series, &store.data), Ok(Vec::new()));
}

/// Security review stagewalk-2 (BC-3746): as [`a_last_stage_row_numbered_i64_max_leaves_the_next_rows_in_order`], with
/// data that does not decode. The row stayed in the table, since its number does not have the length of the number
/// before it, so the next rows got random numbers: the shared open block, which knows new rows by the largest number,
/// did not show them, and the start after a crash refused most of them. The row now goes to quarantine, and it is
/// deleted when the quarantine does not take it.
#[test]
fn a_refused_last_stage_row_numbered_i64_max_leaves_the_next_rows_in_order() {
    let store = StageStore::new("stage-number-max-refused", 20, false);
    let last_row = row_numbers(&store.db(), "stage")
        .iter()
        .map(|n| n.number)
        .max()
        .expect("rows");
    let expected = store.without_row(last_row);
    for quarantine_reads in [true, false] {
        let copy = store.copy(|path| {
            rusqlite::Connection::open(path)
                .expect("open")
                .execute(
                    "UPDATE stage SET id = ?1, data = x'00' WHERE id = ?2",
                    [i64::MAX, last_row],
                )
                .expect("number");
            if !quarantine_reads {
                crate::testutil::break_last_leaf(path, "quarantine");
            }
        });
        let path = copy.join("perfy.db");
        let start = || {
            let conn = open(&path, Access::ReadWrite).expect("open");
            let w = Writer::resume(conn, StagePolicy::default()).expect("start");
            no_flush(&w);
            w
        };
        let shared = SharedOpenBlock::new();
        let ticks_read = || {
            let conn = open(&path, Access::ReadOnly).expect("open");
            held_block(shared.read(&conn).expect("read").block())
        };
        let mut w = start();
        let before = ticks_read();
        let last = store.data[&G1].last().expect("ticks").0.micros();
        for i in 1..=3 * ROW_TICKS {
            let t = last + i * SECOND;
            let samples = [(store.series[0], Some(i as f64), SampleFlags::NONE)];
            w.accept(&frame(G1, t, &samples)).expect("accept");
        }
        w.stage().expect("stage");
        let grown = stored(&w);
        let new_ticks = usize::try_from(3 * ROW_TICKS).expect("ticks");
        let after = ticks_read();
        drop(w);
        assert_eq!(
            (
                before,
                after,
                first_difference(&stored(&start()), &grown),
                quarantine_reads
            ),
            (
                held(&expected),
                held(&expected) + new_ticks,
                None,
                quarantine_reads
            )
        );
    }
}

/// Security review stagewalk-3 (BC-3746): one damaged row number of unchanged length. No version of the shared open
/// block was kept over such a table, so each request replayed every row until the next seal. The table is now replayed
/// once: a second request finds the version as it is, and a request after a new row replays that row alone. After a
/// seal, the requests replay the rows that are left.
#[test]
fn a_damaged_stage_row_number_is_replayed_once_by_the_readers() {
    let store = StageStore::new("stage-number-shared", 300, false);
    let numbers = row_numbers(&store.db(), "stage");
    let row = numbers
        .iter()
        .find(|n| !n.interior && n.number == 160)
        .expect("row 160");
    let copy = store.copy(|path| set_row_number(path, row, 145));
    let path = copy.join("perfy.db");
    let conn = open(&path, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("start");
    no_flush(&w);
    let shared = SharedOpenBlock::new();
    // Whether a request reads what a replay of its own gives, and how the requests were answered so far.
    let request = || {
        let conn = open(&path, Access::ReadOnly).expect("open");
        let own = open_block_from_stage(&conn).expect("own");
        let read = shared.read(&conn).expect("read");
        let same =
            (held_block(read.block()), read.skipped()) == (held_block(&own.block), own.skipped);
        let s = shared.stats();
        (same, [s.rebuilt, s.same, s.extended, s.not_kept])
    };
    let mut answers = vec![request(), request()];
    let last = store.data[&G1].last().expect("ticks").0.micros();
    for i in 1..=ROW_TICKS {
        let samples = [(store.series[0], Some(i as f64), SampleFlags::NONE)];
        w.accept(&frame(G1, last + i * SECOND, &samples))
            .expect("accept");
    }
    w.stage().expect("stage");
    answers.push(request());
    w.seal_due(ts(BASE + 4 * HOUR)).expect("seal");
    answers.push(request());
    assert_eq!(
        answers,
        [
            (true, [1, 0, 0, 0]),
            (true, [1, 1, 0, 0]),
            (true, [1, 1, 1, 0]),
            (true, [2, 1, 1, 0]),
        ]
    );
}

/// Security review stagewalk-5 (BC-3746): a seal whose deletes meet a damaged page of `stage` keeps the rows it covers
/// and says so. It ended in silence, and the damage of the store was reported nowhere.
#[test]
fn a_seal_that_keeps_its_covered_rows_reports_them_once_a_day() {
    let store = StageStore::new("stage-seal-kept", 300, false);
    let numbers = row_numbers(&store.db(), "stage");
    let row = at_the_end(&numbers, 1);
    let copy = store.copy(|path| flip(path, row, 7));
    // The deletes then load the page again, with the check of its cells.
    let conn = with_four_pages(&copy.join("perfy.db"), Access::ReadWrite);
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("start");
    no_flush(&w);
    let line = |w: &mut Writer, at: i64| -> (bool, String) {
        w.run_daily(ts(at), &crate::jobs::JobPolicy::default())
            .expect("the daily job ends");
        let (day, line) = w.rows_left().cloned().unwrap_or_default();
        (day == BASE + 24 * HOUR, line)
    };
    let first = line(&mut w, BASE + 25 * HOUR);
    let again = line(&mut w, BASE + 26 * HOUR);
    assert!(
        first.0
            && first.1.contains("stage 2,")
            && first.1.contains("when their samples were sealed"),
        "{first:?}"
    );
    assert_eq!(first, again);
}

/// The rows a start refuses are moved in a list of at most [`crate::writer::REFUSED_MAX`]; the others stay for the
/// next start.
#[test]
fn a_start_moves_a_bounded_number_of_refused_rows() {
    let store = StageStore::new("stage-refused-bound", 2, false);
    let max = crate::writer::REFUSED_MAX as i64;
    let copy = store.copy(|path| {
        let conn = rusqlite::Connection::open(path).expect("open");
        // Every number of two bytes, so that each fits between its neighbours ([`number_fits`]).
        conn.execute("UPDATE stage SET id = id + 1000", [])
            .expect("numbers");
        conn.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) \
             INSERT INTO stage (t0, t1, data) SELECT i, i, x'00' FROM n",
            [max + 7],
        )
        .expect("rows");
    });
    let left = |step: &str| -> i64 {
        let conn = open(&copy.join("perfy.db"), Access::ReadWrite).expect("open");
        crate::testutil::no_flush_conn(&conn);
        // keeps FULL: set above, before the start, which commits each move.
        let w = Writer::resume(conn, StagePolicy::default()).expect(step);
        w.connection()
            .query_row("SELECT count(*) FROM stage", [], |r| r.get(0))
            .expect("rows")
    };
    assert_eq!((left("first"), left("second")), (2 + 7, 2));
}

/// Each row whose columns do not read costs a walk from the first row, so their number is bounded: past the bound the
/// walk ends with the error. The check of the pages' cells is on again after either end.
#[test]
fn a_walk_passes_a_bounded_number_of_rows_that_do_not_read() {
    let store = StageStore::new("stage-unreadable-bound", 90, false);
    let rows = row_numbers(&store.db(), "stage")
        .iter()
        .filter(|n| !n.interior)
        .count();
    let walk = |broken: usize| {
        let copy = store.copy(|path| {
            for n in row_numbers(path, "stage")
                .iter()
                .filter(|n| !n.interior)
                .take(broken)
            {
                crate::testutil::break_record_header(path, "stage", n.number);
            }
        });
        let conn = open(&copy.join("perfy.db"), Access::ReadOnly).expect("open");
        let (mut good, mut bad) = (0, 0);
        let walked = for_each(&conn, None, |row| match row.data {
            StageData::Blob(_) => good += 1,
            StageData::NoBlob | StageData::Unreadable(_) => bad += 1,
        })
        .map(|()| (good, bad))
        .map_err(|e| is_damage(&e));
        let check: i64 = conn
            .pragma_query_value(None, "cell_size_check", |r| r.get(0))
            .expect("pragma");
        (walked, check)
    };
    assert_eq!(
        (walk(UNREADABLE_MAX), walk(UNREADABLE_MAX + 1)),
        (
            (Ok((rows - UNREADABLE_MAX, UNREADABLE_MAX)), 1),
            (Err(true), 1)
        )
    );
}

/// A row that does not replay and that the search by its number misses, because the number of the row in the middle of
/// its page is damaged, stays in the table: the start's line counts it. The number itself fits between its neighbours'.
#[test]
fn a_refused_row_that_is_not_found_by_its_number_is_reported_as_left() {
    let store = StageStore::new("stage-refused-missed", 300, false);
    let numbers = row_numbers(&store.db(), "stage");
    let leaf: Vec<&RowNumber> = numbers
        .iter()
        .filter(|n| !n.interior && n.leaf == 5)
        .collect();
    // SQLite compares the middle cell of a page first.
    let middle = (leaf.len() - 1) / 2;
    let refused = leaf[middle + 3].number;
    let copy = store.copy(|path| {
        rusqlite::Connection::open(path)
            .expect("open")
            .execute(
                "UPDATE stage SET data = zeroblob(octet_length(data)) WHERE id = ?1",
                [refused],
            )
            .expect("damage");
        let numbers = row_numbers(path, "stage");
        let middle = numbers
            .iter()
            .find(|n| !n.interior && n.number == leaf[middle].number)
            .expect("the middle row");
        set_row_number(path, middle, 16_000);
    });
    let conn = open(&copy.join("perfy.db"), Access::ReadWrite).expect("open");
    let w = Writer::resume(conn, StagePolicy::default()).expect("the start ends");
    no_flush(&w);
    let left = w.stage_rows_left().unwrap_or_default();
    let quarantined: i64 = w
        .connection()
        .query_row("SELECT count(*) FROM quarantine", [], |r| r.get(0))
        .expect("count");
    assert!(
        left.starts_with("1 row(s)") && left.contains(&format!("stage row {refused}:")),
        "{left}"
    );
    assert_eq!(quarantined, 0);
}
