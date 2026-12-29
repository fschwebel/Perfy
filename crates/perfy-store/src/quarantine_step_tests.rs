//! The step to schema v3 on a damaged quarantine table (BC-3976): the store file is damaged as a disk damages it, one
//! bit or one page of the closed file at a time, and the step must move it, lose no sound row, and write into no page
//! that is not the table's.

use super::*;
use crate::db::{Access, open, open_older};
use crate::migrate::{self, MigrateError, SCHEMA_STEPS};
use crate::quarantine::CorruptRow;
use crate::testutil::{BASE, DAY, fixture, loosened, make_older, no_flush, no_flush_conn, ts};
use crate::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use rusqlite::types::Value;
use std::ops::Range;
use std::path::PathBuf;

const PAGE: usize = 4096;
const TS: i64 = 1_728_000_000_000_000;

/// A quarantine row as a v2 build stores it: id, start, origin, origin row id, reason, data.
type Stored = (i64, i64, &'static str, i64, &'static str, Vec<u8>);

/// Four rows whose values take the serial types that a quarantine row has: a start of 8 bytes, row ids of 1, 3 and 4
/// bytes and the row id 1 (no byte), texts and blobs of several lengths, an empty blob.
fn four_rows() -> Vec<Stored> {
    vec![
        (1, TS, "raw_chunk", 1, "chunk CRC", vec![0xA5; 20]),
        (2, TS + 1, "stage", 70_000, "stage row", vec![]),
        (
            3,
            TS + 2,
            "proc_block",
            9_000_000,
            "ticks",
            b"PF\x05x".to_vec(),
        ),
        (4, TS + 3, "rollup", 0, "day", vec![1, 2, 3]),
    ]
}

/// A closed store of schema v2 whose quarantine holds `rows`, its log folded in.
fn v2_store(dir: &TestDir, rows: impl IntoIterator<Item = Stored>) -> PathBuf {
    let path = dir.join("perfy.db");
    let conn = open(&path, Access::ReadWrite).expect("create");
    no_flush_conn(&conn);
    make_older(&conn, 2);
    conn.execute_batch("BEGIN").expect("begin");
    let mut st = conn
        .prepare(
            "INSERT INTO quarantine (id, ts, origin, origin_id, reason, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .expect("prepare");
    for row in rows {
        st.execute(row).expect("row");
    }
    drop(st);
    conn.execute_batch("COMMIT").expect("commit");
    path
}

/// Row `i` of a table of several pages: 3,000 bytes of data, so that each leaf page holds one row.
fn wide_row(i: i64) -> Stored {
    (i, TS + i, "raw_chunk", i, "chunk CRC", vec![i as u8; 3000])
}

fn varint(b: &[u8], mut at: usize) -> (u64, usize) {
    let start = at;
    let mut v = 0u64;
    loop {
        v = (v << 7) | u64::from(b[at] & 0x7F);
        at += 1;
        if b[at - 1] < 0x80 {
            return (v, at - start);
        }
    }
}

/// The closed store file at a path, page by page.
struct File {
    path: PathBuf,
    bytes: Vec<u8>,
}

impl File {
    fn read(path: &Path) -> File {
        File {
            path: path.to_owned(),
            bytes: std::fs::read(path).expect("read"),
        }
    }

    fn save(&self) {
        std::fs::write(&self.path, &self.bytes).expect("write");
    }

    /// The root page of the quarantine table.
    fn root(&self) -> usize {
        self.root_of("quarantine")
    }

    fn root_of(&self, table: &str) -> usize {
        let page: i64 = Connection::open(&self.path)
            .expect("open")
            .query_row(
                "SELECT rootpage FROM sqlite_schema WHERE name = ?1",
                [table],
                |r| r.get(0),
            )
            .expect("root");
        usize::try_from(page).expect("page")
    }

    fn page(&mut self, page: usize) -> &mut [u8] {
        &mut self.bytes[(page - 1) * PAGE..page * PAGE]
    }

    /// The offsets, in its page, of the cells of `page`.
    fn cells(&mut self, page: usize) -> Vec<usize> {
        let p = self.page(page);
        let header = if p[0] == 0x05 { 12 } else { 8 };
        let n = usize::from(u16::from_be_bytes([p[3], p[4]]));
        (0..n)
            .map(|i| {
                usize::from(u16::from_be_bytes([
                    p[header + 2 * i],
                    p[header + 2 * i + 1],
                ]))
            })
            .collect()
    }

    /// The child pages of the interior page `page`, in the order of their rows.
    fn children(&mut self, page: usize) -> Vec<usize> {
        assert_eq!(self.page(page)[0], 0x05, "an interior page of a table");
        let cells = self.cells(page);
        let p = self.page(page);
        let child =
            |at: usize| u32::from_be_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]]) as usize;
        cells.into_iter().chain([8]).map(child).collect()
    }

    /// The offsets, in the leaf page `page`, of the serial type and of the first byte of column `column` of the record
    /// in cell `cell` (record headers of one-byte serial types only).
    fn column(&mut self, page: usize, cell: usize, column: usize) -> (usize, usize) {
        let at = self.cells(page)[cell];
        let p = self.page(page);
        let (_, a) = varint(p, at);
        let (_, b) = varint(p, at + a);
        let record = at + a + b;
        let header = usize::from(p[record]);
        let body = (record + 1..record + 1 + column)
            .map(|s| match p[s] {
                0 | 8 | 9 => 0,
                n @ 1..=4 => usize::from(n),
                5 => 6,
                6 | 7 => 8,
                n => (usize::from(n) - 12) / 2,
            })
            .sum::<usize>();
        (record + 1 + column, record + header + body)
    }
}

/// Every value of the rows of `table`, by id; a text that is not UTF-8 as its bytes.
fn rows_of(conn: &Connection, table: &str) -> Vec<Vec<Value>> {
    let mut st = conn
        .prepare(&format!("SELECT * FROM {table} ORDER BY id"))
        .expect("prepare");
    let n = st.column_count();
    let value = |r: &Row<'_>, i| -> rusqlite::Result<Value> {
        Ok(match r.get_ref(i)? {
            ValueRef::Text(b) if std::str::from_utf8(b).is_err() => Value::Blob(b.to_vec()),
            _ => r.get(i)?,
        })
    };
    st.query_map([], |r| (0..n).map(|i| value(r, i)).collect())
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

/// The values of a stored row as v3 holds it.
fn values(r: &Stored) -> Vec<Value> {
    vec![
        Value::Integer(r.0),
        Value::Integer(r.1),
        Value::Text(r.2.to_owned()),
        Value::Integer(r.3),
        Value::Text(r.4.to_owned()),
        Value::Blob(r.5.clone()),
        Value::Null,
        Value::Null,
        Value::Null,
    ]
}

/// The step from v2 to v3 on the store at `path`, without waiting for the disk.
fn step(path: &Path) -> Result<Option<Damage>, DbError> {
    let conn = open_older(path, Access::ReadWrite).expect("a v2 store");
    no_flush_conn(&conn);
    migrate::run_step(path, &conn, &SCHEMA_STEPS[2])
}

/// What the plain statements, the whole step before BC-3976, do with a store.
#[derive(Debug, PartialEq, Eq)]
enum Plain {
    /// They fail with this message: the service did not start.
    Refused(String),
    /// They leave a row whose record does not read, on which the readers of the table fail.
    Unread,
    Moved,
}

/// [`Plain`] of the store at `path`, which stays as it is.
fn plain(path: &Path) -> Plain {
    let conn = open_older(path, Access::ReadWrite).expect("a v2 store");
    conn.execute_batch("BEGIN").expect("begin");
    let done = match conn.execute_batch(db::V3_COLUMNS) {
        Err(rusqlite::Error::SqliteFailure(_, Some(text))) => Plain::Refused(text),
        Err(e) => Plain::Refused(e.to_string()),
        Ok(()) => {
            let read = conn.query_row("SELECT count(typeof(block_end)) FROM quarantine", [], |r| {
                r.get::<_, i64>(0)
            });
            if read.is_ok() {
                Plain::Moved
            } else {
                Plain::Unread
            }
        }
    };
    let _ = conn.execute_batch("ROLLBACK");
    done
}

#[test]
fn no_two_origins_are_within_two_damaged_bytes() {
    for a in Origin::ALL {
        for b in Origin::ALL {
            let (x, y) = (a.table().as_bytes(), b.table().as_bytes());
            let differ = x.iter().zip(y).filter(|(a, b)| a != b).count();
            assert!(a == b || x.len() != y.len() || differ > 2, "{a:?} {b:?}");
        }
    }
}

/// Each kind of damage that one flipped bit does to a value of a quarantine row and that the validation of ALTER TABLE
/// can meet: the error of the plain statements, and the row and the note the step leaves.
/// Every value whose bytes are still in the file comes back as it was stored, and nothing is left of the
/// old table, which stays for the others.
#[test]
fn a_row_with_one_flipped_bit_keeps_what_its_bytes_still_say() {
    const CHECK: &str = "CHECK constraint failed";
    const TYPE: &str = "type mismatch on DEFAULT";
    const NULL: &str = "NOT NULL constraint failed";
    // The damaged row and column (1 the start, 2 the origin, 3 its row id, 4 the reason, 5 the data), the bit flipped in
    // the serial type (`true`) or in the first byte of the value, the error of the plain statements, and the note.
    type Case = (usize, usize, bool, u8, &'static str, &'static str);
    let cases: [Case; 16] = [
        (0, 1, true, 0x01, TYPE, "start restored to 1728000000000000"),
        (0, 2, false, 0x01, CHECK, "origin restored to raw_chunk"),
        (0, 2, false, 0x80, CHECK, "origin restored to raw_chunk"),
        (0, 2, true, 0x01, TYPE, "origin restored to raw_chunk"),
        (0, 3, true, 0x02, NULL, "origin row id unknown, set to 0"),
        (0, 3, true, 0x04, TYPE, "origin row id restored to 1"),
        (3, 3, true, 0x08, NULL, "origin row id unknown, set to 0"),
        (3, 3, true, 0x04, TYPE, "origin row id restored to 0"),
        (1, 3, true, 0x10, TYPE, "origin row id restored to 70000"),
        (2, 3, true, 0x10, TYPE, "origin row id restored to 9000000"),
        (0, 4, true, 0x01, TYPE, "reason restored"),
        (3, 4, true, 0x10, TYPE, "reason lost"),
        (0, 5, true, 0x01, TYPE, "data restored"),
        (1, 5, true, 0x01, TYPE, "data restored"),
        (1, 5, true, 0x04, TYPE, "data lost"),
        (2, 5, true, 0x10, TYPE, "data lost"),
    ];
    for (row, column, serial, bit, error, note) in cases {
        let case = format!("row {row}, column {column}, bit {bit:#x}, serial type {serial}");
        let dir = TestDir::new("quarantine-step-row");
        let path = v2_store(&dir, four_rows());
        let mut f = File::read(&path);
        let root = f.root();
        let (s, v) = f.column(root, row, column);
        f.page(root)[if serial { s } else { v }] ^= bit;
        f.save();
        let refused = plain(&path);
        let planned = migrate::plan(&path).expect("plan").quarantine;
        let damage = step(&path).expect(&case);
        let conn = open(&path, Access::ReadOnly).expect("a v3 store");
        let after = rows_of(&conn, "quarantine");

        let mut expected: Vec<Vec<Value>> = four_rows().iter().map(values).collect();
        let id = four_rows()[row].0;
        let lost = note.contains("unknown") || note.contains("lost");
        let found = Some(Damage {
            copied: 4,
            repaired: 1,
            named: vec![(id, note.to_owned())],
            // A value that could not be restored stays in the old table.
            kept: lost,
            ..Damage::default()
        });
        let reason = four_rows()[row].4;
        let e = &mut expected[row];
        e[4] = Value::Text(if note == "reason lost" {
            format!("(damaged row, step to schema v3: {note})")
        } else {
            format!("{reason} (damaged row, step to schema v3: {note})")
        });
        if note.ends_with("unknown, set to 0") {
            e[3] = Value::Integer(0);
        }
        if note == "data lost" {
            e[5] = Value::Blob(Vec::new());
        }
        assert_eq!(
            (refused, planned, damage, after, is_present(&conn)),
            (
                Plain::Refused(error.to_owned()),
                found.clone(),
                found,
                expected,
                Ok(lost)
            ),
            "{case}"
        );
    }
}

/// A reason that is not UTF-8 after one flipped bit: SQLite does not check it, so the plain statements accept the row,
/// which keeps its bytes.
#[test]
fn a_reason_that_is_not_utf8_passes_the_step_as_it_is() {
    let dir = TestDir::new("quarantine-step-utf8");
    let path = v2_store(&dir, four_rows());
    let mut f = File::read(&path);
    let root = f.root();
    let (_, at) = f.column(root, 0, 4);
    f.page(root)[at] ^= 0x80;
    f.save();
    let damage = step(&path).expect("the step");
    let reason: Vec<u8> = open(&path, Access::ReadOnly)
        .expect("a v3 store")
        .query_row(
            "SELECT CAST(reason AS BLOB) FROM quarantine WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .expect("reason");
    assert_eq!((damage, reason), (None, b"\xE3hunk CRC".to_vec()));
}

/// Whether the readers of the raw rows answer on the quarantine table of `conn`: over a range far from its rows, since
/// the table has no index and each of them reads every row.
fn readers_answer(conn: &Connection) -> bool {
    use perfy_model::frame::GroupId;
    use perfy_model::identity::SeriesId;
    let (from, to) = (ts(TS + 400 * DAY), ts(TS + 401 * DAY));
    let g = GroupId(1);
    crate::quarantine::raw_rows_of_groups(conn, &[g], from, to, 16).is_ok()
        && crate::quarantine::raw_blocks_of(conn, g, SeriesId(1), from, to, 16).is_ok()
        && crate::quarantine::holds_sealed_rows(conn, from, to).is_ok()
        && crate::quarantine::starts_in(conn, Origin::RawTicks, from, to).is_ok()
}

/// A row whose record does not read (one flipped bit of its payload length, or of a type that changes a value's
/// length): the plain statements accept the table, and every reader of the raw rows then failed on it. The step copies
/// the other rows, keeps the old table, and the readers answer.
#[test]
fn a_row_whose_record_does_not_read_is_left_in_the_old_table() {
    // Row 2 of 4: the payload length, the header length, and the type of the start (8 bytes to 4).
    for (what, back, bit) in [
        ("payload length", 3, 0x10),
        ("header length", 1, 0x08),
        ("type", 0, 0x02),
    ] {
        let dir = TestDir::new("quarantine-step-record");
        let path = v2_store(&dir, four_rows());
        let mut f = File::read(&path);
        let root = f.root();
        let (serial, _) = f.column(root, 1, 1);
        // The header: its length, the type of the id, then the start's; before it, the payload length and the row id.
        let at = if back == 0 { serial } else { serial - 1 - back };
        f.page(root)[at] ^= bit;
        f.save();
        let before = plain(&path);
        let damage = step(&path).expect(what);
        let conn = open(&path, Access::ReadOnly).expect("a v3 store");
        let mut expected: Vec<Vec<Value>> = four_rows().iter().map(values).collect();
        expected.remove(1);
        assert_eq!(
            (
                before,
                damage,
                rows_of(&conn, "quarantine"),
                readers_answer(&conn)
            ),
            (
                Plain::Unread,
                Some(Damage {
                    copied: 3,
                    kept: true,
                    ..Damage::default()
                }),
                expected,
                true
            ),
            "{what}"
        );
    }
}

/// The sound rows of `rows` that SQLite still reads from the damaged table at `path`: from the first one on, and from
/// the last one back, until a read fails.
fn readable(path: &Path, rows: &[Stored]) -> Vec<Vec<Value>> {
    let conn = Connection::open(path).expect("open");
    let mut out: Vec<Vec<Value>> = Vec::new();
    for order in ["ASC", "DESC"] {
        let mut st = conn
            .prepare(&format!("SELECT * FROM quarantine ORDER BY id {order}"))
            .expect("prepare");
        let mut found = st.query([]).expect("query");
        while let Ok(Some(r)) = found.next() {
            let row: rusqlite::Result<Vec<Value>> = (0..6).map(|i| r.get(i)).collect();
            if let Ok(mut row) = row {
                row.extend([Value::Null, Value::Null, Value::Null]);
                if !out.contains(&row) {
                    out.push(row);
                }
            }
        }
    }
    rows.iter()
        .map(values)
        .filter(|r| out.contains(r))
        .collect()
}

/// What a campaign of flipped bits met.
#[derive(Debug, Default, PartialEq, Eq)]
struct Met {
    runs: usize,
    /// Flips after which the plain statements fail, and those after which they leave a row that does not read.
    refused: usize,
    unread: usize,
    /// Flips after which the step replaced the table and dropped the old one, or kept it.
    replaced: usize,
    kept: usize,
    /// Flips whose result the dry run did not foresee.
    unseen: usize,
}

/// Flips the bits `bits` of each of the bytes `offsets` of page `page` in turn, runs the step on a copy of the store at
/// `path`, and checks that it moves the store as the dry run says, that every sound row SQLite could still read is there
/// as it was, that the readers of the table answer, that the other tables hold what they held, that they pass
/// `quick_check`, and that the schema check accepts the file.
fn flip_bits(
    path: &Path,
    rows: &[Stored],
    page: usize,
    offsets: &[usize],
    bits: fn(usize) -> Range<u8>,
) -> Met {
    let base = File::read(path);
    let others = |conn: &Connection| rows_of(conn, "event");
    let events = others(&Connection::open(path).expect("open"));
    let interior = base.bytes[(page - 1) * PAGE] == 0x05;
    let mut met = Met::default();
    for &at in offsets {
        for bit in bits(at) {
            let case = format!("page {page}, byte {at}, bit {bit}");
            let mut f = File {
                path: path.to_owned(),
                bytes: base.bytes.clone(),
            };
            f.page(page)[at] ^= 1 << bit;
            f.save();
            let before = plain(path);
            let sound = readable(path, rows);
            let planned = migrate::plan(path)
                .unwrap_or_else(|e| panic!("{case}: {e}"))
                .quarantine;
            let damage = step(path).unwrap_or_else(|e| panic!("{case}: {e}"));
            // The rows left out are not compared: with a damaged cell pointer to the last bytes of the page, SQLite reads
            // the bytes that follow the page in memory as the rest of the row, and they differ at each read.
            let without_left_out =
                |d: &Option<Damage>| d.clone().map(|d| Damage { left_out: 0, ..d });
            // The dry run does not see a record that only the columns of v3 show to be damaged.
            if without_left_out(&planned) != without_left_out(&damage) {
                assert_eq!(before, Plain::Unread, "{case}: the dry run: {planned:?}");
                assert!(damage.as_ref().is_some_and(|d| d.kept), "{case}");
                met.unseen += 1;
            }
            let conn = open(path, Access::ReadOnly).unwrap_or_else(|e| panic!("{case}: {e}"));
            assert_eq!(damage.is_some(), before != Plain::Moved, "{case}");
            assert_eq!(
                is_present(&conn),
                Ok(damage.as_ref().is_some_and(|d| d.kept)),
                "{case}"
            );
            if let Some(damage) = &damage {
                let after = rows_of(&conn, "quarantine");
                let lost: Vec<_> = sound.iter().filter(|r| !after.contains(r)).collect();
                assert!(lost.is_empty(), "{case}: {damage}: lost {lost:?}");
                // Once the old table is gone, every row is there with all its values, the damaged one too.
                if !damage.kept {
                    let whole = rows.iter().map(values).all(|row| {
                        after.iter().any(|r| {
                            let note = match (&r[4], &row[4]) {
                                (Value::Text(r), Value::Text(row)) => r.strip_prefix(row.as_str()),
                                _ => None,
                            };
                            r[..4] == row[..4]
                                && r[5] == row[5]
                                && note.is_some_and(|n| {
                                    n.is_empty() || n.starts_with(" (damaged row,")
                                })
                        })
                    });
                    assert!(whole, "{case}: {damage}: {after:?}");
                }
                // Damage of an interior page alone changes no row: whatever else was copied is another table's.
                if interior {
                    let known: Vec<_> = rows.iter().map(values).collect();
                    assert!(after.iter().all(|r| known.contains(r)), "{case}: {damage}");
                }
                let check = crate::view::StoreView::open(path)
                    .and_then(|v| v.quick_check())
                    .unwrap_or_else(|e| panic!("{case}: {e}"));
                assert_eq!(check, ["ok"], "{case}: {damage}");
            } else {
                // A page may still be damaged that the statements accept: the table is then as it was.
                assert_eq!(readable(path, rows), sound, "{case}");
            }
            assert!(readers_answer(&conn), "{case}");
            assert_eq!(others(&conn), events, "{case}: another table changed");
            met.runs += 1;
            met.refused += usize::from(matches!(before, Plain::Refused(_)));
            met.unread += usize::from(before == Plain::Unread);
            met.replaced += usize::from(damage.as_ref().is_some_and(|d| !d.kept));
            met.kept += usize::from(damage.as_ref().is_some_and(|d| d.kept));
        }
    }
    met
}

/// Forty events on pages of their own, next to those of the quarantine.
fn add_events(path: &Path) {
    let conn = open_older(path, Access::ReadWrite).expect("a v2 store");
    no_flush_conn(&conn);
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 40) \
         INSERT INTO event (ts, kind, data) SELECT i, 99, zeroblob(500) FROM n",
    )
    .expect("events");
}

/// Runs [`flip_bits`] on the root page of the quarantine that holds `rows`: its header, its cell pointers and the first
/// 64 bytes of each cell, which hold the whole of a small row, and of a larger one all but the end of the reason and the
/// data.
fn flip_bits_of_the_root(rows: Vec<Stored>, bits: fn(usize) -> Range<u8>) -> Met {
    let dir = TestDir::new("quarantine-step-bits");
    let path = v2_store(&dir, rows.clone());
    add_events(&path);
    let mut f = File::read(&path);
    let root = f.root();
    let cells = f.cells(root);
    let header = if f.page(root)[0] == 0x05 { 12 } else { 8 };
    let cells = cells.into_iter().flat_map(|at| at..PAGE.min(at + 64));
    let offsets: std::collections::BTreeSet<usize> =
        (0..header + 2 * f.cells(root).len()).chain(cells).collect();
    let offsets: Vec<usize> = offsets.into_iter().collect();
    let met = flip_bits(&path, &rows, root, &offsets, bits);
    println!("{met:?}");
    met
}

/// [`flip_bits_of_the_root`] at the same time of a small quarantine table (a leaf page with its rows), of two leaf pages
/// whose rows have types of more than one byte (data of 900 and of 20,000 bytes, a reason of 74), whose flipped bits
/// change how many columns the record seems to hold, and of a table of several pages (an interior page).
fn flip_bits_of_the_roots(bits: fn(usize) -> Range<u8>) -> [Met; 4] {
    const REASON: &str =
        "invalid data: chunk of the block at 04, 240 samples, CRC does not match it";
    assert_eq!(REASON.len(), 74);
    let long = vec![
        (1, TS, "raw_chunk", 5, "chunk CRC", vec![0xA5; 900]),
        (2, TS + 1, "raw_ticks", 70_000, REASON, vec![0xA5; 30]),
    ];
    let overflow = vec![(1, TS, "proc_block", 5, "ticks", vec![0xA5; 20_000])];
    let interior = (1..=12).map(wide_row).collect();
    std::thread::scope(|scope| {
        [four_rows(), long, overflow, interior]
            .map(|rows| scope.spawn(move || flip_bits_of_the_root(rows, bits)))
            .map(|met| met.join().expect("the campaign of one page"))
    })
}

/// One bit of every second byte of the root page flipped, of quarantine tables of one page and of several (an interior
/// page, whose child pointers then lead to pages of other tables too): each store moves, no sound row that still reads is
/// lost, once the old table is gone the damaged row is whole, the readers of the table answer, and no other table changes.
/// Before BC-3976, the
/// service did not start, or its readers failed, on every store whose table the step now replaces.
#[test]
fn a_store_moves_with_bits_of_its_quarantine_root_flipped() {
    let one = |at: usize| {
        let bit = (at / 2 % 8) as u8;
        if at.is_multiple_of(2) {
            bit..bit + 1
        } else {
            0..0
        }
    };
    let [leaf, long, overflow, interior] = flip_bits_of_the_roots(one);
    assert!(
        leaf.replaced > 5 && leaf.kept > 5 && long.kept > 5 && overflow.kept > 5,
        "{leaf:?} {long:?} {overflow:?}"
    );
    assert!(interior.kept > 20, "{interior:?}");
}

/// The same with every bit of each byte.
#[test]
fn slow_a_store_moves_with_any_one_bit_of_its_quarantine_root_flipped() {
    let [leaf, long, overflow, interior] = flip_bits_of_the_roots(|_| 0..8);
    assert!(
        leaf.replaced > 40 && leaf.kept > 40 && interior.kept > 400,
        "{leaf:?} {interior:?}"
    );
    // The records that read with other values are among them.
    assert!(
        long.replaced > 40 && long.unseen > 0 && overflow.replaced > 10 && overflow.unseen > 0,
        "{long:?} {overflow:?}"
    );
}

/// A page of the quarantine table that does not read, as a zeroed page or a wrong page type leaves it: ALTER TABLE,
/// DELETE and DROP TABLE all fail on it. The step sets the table aside and saves the rows of the other pages; the
/// store then opens for writing and for reading, its writer moves rows to the new table, and a second migration has
/// nothing to do.
#[test]
fn a_quarantine_page_that_does_not_read_is_set_aside_with_its_table() {
    // Rows on 3,000 bytes each, one per leaf page: 600 of them make a tree of three levels.
    let wide = || (1..=600).map(wide_row).collect::<Vec<_>>();
    type Damages = fn(&mut File, usize);
    let zero_root: Damages = |f, root| f.page(root).fill(0);
    let root_type: Damages = |f, root| f.page(root)[0] ^= 0x01;
    let first_interior: Damages = |f, root| {
        let page = f.children(root)[0];
        f.page(page).fill(0);
    };
    let one_leaf: Damages = |f, root| {
        let interior = f.children(root)[0];
        let page = f.children(interior)[10];
        f.page(page)[0] ^= 0x01;
    };
    let cases: [(&str, Vec<Stored>, Damages, &[i64]); 6] = [
        (
            "an empty table, its root zeroed",
            Vec::new(),
            zero_root,
            &[],
        ),
        ("four rows, the root zeroed", four_rows(), zero_root, &[]),
        (
            "four rows, the type of the root",
            four_rows(),
            root_type,
            &[],
        ),
        ("600 rows, the root zeroed", wide(), zero_root, &[]),
        ("600 rows, an interior page", wide(), first_interior, &[-1]),
        ("600 rows, a leaf page", wide(), one_leaf, &[11]),
    ];
    for (case, rows, damage_page, lost) in cases {
        let dir = TestDir::new("quarantine-step-page");
        let path = v2_store(&dir, rows.clone());
        let mut f = File::read(&path);
        let root = f.root();
        // The rows of the first interior page end at the key of its cell in the root.
        let mut expected: Vec<Vec<Value>> = rows.iter().map(values).collect();
        match lost {
            [] => expected.clear(),
            [-1] => {
                let cell = f.cells(root)[0];
                let (key, _) = varint(f.page(root), cell + 4);
                assert!((100..600).contains(&key), "{key}");
                expected.drain(..key as usize);
            }
            ids => expected.retain(|r| !ids.iter().any(|i| r[0] == Value::Integer(*i))),
        }
        damage_page(&mut f, root);
        f.save();
        assert_eq!(
            plain(&path),
            Plain::Refused("database disk image is malformed".to_owned()),
            "{case}"
        );
        let before = std::fs::read(&path).expect("read");
        let planned = migrate::plan(&path).expect(case).quarantine;
        assert_eq!(std::fs::read(&path).expect("read"), before, "{case}");

        let done = migrate::migrate(&path).expect(case);
        let found = Some(Damage {
            copied: expected.len() as u64,
            kept: true,
            ..Damage::default()
        });
        assert_eq!((&planned, &done.quarantine), (&found, &found), "{case}");
        let reader = open(&path, Access::ReadOnly).expect(case);
        assert_eq!(rows_of(&reader, "quarantine"), expected, "{case}");
        assert_eq!(is_present(&reader), Ok(true), "{case}");
        drop(reader);

        // The writer resumes on it, and a row that does not decode moves to the new table.
        let conn = open(&path, Access::ReadWrite).expect(case);
        no_flush_conn(&conn);
        conn.execute(
            "INSERT INTO stage (id, t0, t1, data) VALUES (7, ?1, ?1, x'00')",
            [BASE],
        )
        .expect(case);
        let w = Writer::resume(conn, StagePolicy::default()).expect(case);
        no_flush(&w);
        let moved: i64 = w
            .connection()
            .query_row(
                "SELECT count(*) FROM quarantine WHERE origin = 'stage' AND origin_id = 7",
                [],
                |r| r.get(0),
            )
            .expect(case);
        assert_eq!(moved, 1, "{case}");
        drop(w);
        // Nothing is left to do, on this store or on a copy of its file.
        let copied = dir.join("copy.db");
        std::fs::copy(&path, &copied).expect("copy");
        for store in [&path, &copied] {
            assert!(migrate::plan(store).expect(case).steps.is_empty(), "{case}");
            assert_eq!(
                migrate::migrate(store).expect(case).quarantine,
                None,
                "{case}"
            );
        }
    }
}

/// The schema check takes one table more than the schema of v3: the one the step sets aside, with v2's columns. The
/// same name with another text, in a store of v2, or any other table, is refused.
#[test]
fn the_schema_check_accepts_no_other_table_than_the_one_set_aside() {
    let columns = db::v2_quarantine()
        .expect("v2")
        .strip_prefix("CREATE TABLE quarantine ")
        .expect("columns")
        .to_owned();
    let accepted = |version: i64, sql: &str| -> bool {
        let dir = TestDir::new("quarantine-step-schema");
        let path = dir.join("perfy.db");
        let conn = open(&path, Access::ReadWrite).expect("create");
        if version == 2 {
            make_older(&conn, 2);
        }
        conn.execute_batch(sql).expect(sql);
        drop(conn);
        if version == 2 {
            open_older(&path, Access::ReadWrite).is_ok()
        } else {
            open(&path, Access::ReadWrite).is_ok() && open(&path, Access::ReadOnly).is_ok()
        }
    };
    let aside = format!("CREATE TABLE \"{SET_ASIDE}\" {columns}");
    assert_eq!(
        [
            accepted(3, ""),
            accepted(3, &aside),
            accepted(2, ""),
            accepted(2, &aside),
            accepted(
                3,
                &format!("CREATE TABLE \"{SET_ASIDE}\" (x INTEGER) STRICT")
            ),
            accepted(3, &format!("CREATE TABLE quarantine_damaged2 {columns}")),
            accepted(
                3,
                &format!("{aside}; CREATE INDEX extra ON {SET_ASIDE} (ts)")
            ),
        ],
        [true, true, true, false, false, false, false]
    );
}

/// The damaged stores of the tests below: one whose rows all have a damaged origin, one with a page that does not read.
fn damaged_stores(name: &str) -> [(TestDir, PathBuf); 2] {
    [false, true].map(|page| {
        let dir = TestDir::new(name);
        let small = |i| (i, TS + i, "raw_chunk", i, "chunk CRC", vec![7; 10]);
        let path = if page {
            v2_store(&dir, (1..=12).map(wide_row))
        } else {
            v2_store(&dir, (1..=300).map(small))
        };
        if page {
            let mut f = File::read(&path);
            let root = f.root();
            let leaf = f.children(root)[3];
            f.page(leaf).fill(0);
            f.save();
        } else {
            let changed = loosened(
                &path,
                "quarantine",
                (
                    " CHECK (origin IN ('stage', 'raw_ticks', 'raw_chunk', 'rollup', 'proc_block'))",
                    "",
                ),
                "UPDATE quarantine SET origin = 'raw_chunj'",
            );
            assert_eq!(changed, 300);
        }
        (dir, path)
    })
}

/// What a failed step must leave as it was: the version, the tables and the bytes of the file.
fn content(path: &Path) -> (i64, Vec<u8>) {
    (
        db::probe(path).expect("probe").1,
        std::fs::read(path).expect("read"),
    )
}

/// A full disk (here the most pages the file may have) fails the copy of the table and leaves the file as it was; the
/// step works once there is room. Nor does the part of the copy that was written stay in the log.
#[test]
fn a_full_disk_fails_the_step_and_leaves_the_file_unchanged() {
    for (dir, path) in damaged_stores("quarantine-step-full") {
        let conn = open_older(&path, Access::ReadWrite).expect("a v2 store");
        while conn
            .query_row("PRAGMA incremental_vacuum(1)", [], |_| Ok(()))
            .is_ok()
        {}
        db::fold_log(&conn).expect("fold");
        let before = content(&path);
        let pages: i64 = conn
            .pragma_query_value(None, "page_count", |r| r.get(0))
            .expect("pages");
        // Room for a part of the copy, which a small page cache writes to the log before the disk is full.
        conn.pragma_update(None, "max_page_count", pages + 6)
            .expect("limit");
        conn.pragma_update(None, "cache_size", 2).expect("cache");
        db::keep_logs_on_close(&conn).expect("keep the log");
        let full = migrate::run_step(&path, &conn, &SCHEMA_STEPS[2]);
        assert!(
            matches!(&full, Err(DbError::Sqlite(e)) if db::is_full(e)),
            "{full:?}"
        );
        assert!(conn.is_autocommit(), "no transaction is left open");
        drop(conn);
        let log = std::fs::metadata(dir.join("perfy.db-wal")).map(|m| m.len());
        assert_eq!(log.expect("the log"), 0, "the log is left empty");
        assert_eq!(content(&path), before);
        assert!(step(&path).expect("with room").is_some());
    }
}

/// A store that another connection writes fails the step, which is no reason to replace the table.
#[test]
fn a_store_in_use_fails_the_step_and_leaves_the_file_unchanged() {
    for (_dir, path) in damaged_stores("quarantine-step-busy") {
        let before = content(&path);
        let other = Connection::open(&path).expect("open");
        other.execute_batch("BEGIN IMMEDIATE").expect("lock");
        let busy = migrate::migrate_schema(&path);
        other.execute_batch("ROLLBACK").expect("unlock");
        drop(other);
        assert!(
            matches!(&busy, Err(MigrateError::Db(DbError::Sqlite(e)))
                if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)),
            "{busy:?}"
        );
        assert_eq!(content(&path), before);
    }
}

/// A crash inside the step (failpoint `migrate.before_commit`) leaves the store at version 2 as it was,
/// and the next start moves it.
#[test]
fn a_crash_in_the_step_on_a_damaged_quarantine_leaves_version_2() {
    for (_dir, path) in damaged_stores("quarantine-step-crash") {
        let before = content(&path);
        assert_eq!(
            crate::migrate::tests::crash_migration(&path),
            Some(crate::failpoint::EXIT_CODE)
        );
        assert_eq!(content(&path).0, 2, "still version 2");
        let planned = migrate::plan(&path).expect("plan").quarantine;
        // A checkpoint folds the log of the crashed step, which holds no committed page.
        Connection::open(&path)
            .expect("open")
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .expect("checkpoint");
        assert_eq!(content(&path), before, "the crash changed nothing");
        assert_eq!(step(&path).expect("the next start"), planned);
    }
}

/// Which failures of the plain statements lead to the second way: a refused row, a damaged page or record; not a read
/// error, a full disk, a file in use, a failed write, a shortage of memory or a stop.
#[test]
fn only_a_table_that_sqlite_refuses_or_finds_damaged_is_replaced() {
    let replaced =
        |code: i32| refuses(&rusqlite::Error::SqliteFailure(ffi::Error::new(code), None));
    assert_eq!(
        [
            ffi::SQLITE_ERROR,
            ffi::SQLITE_CORRUPT,
            ffi::SQLITE_IOERR,
            ffi::SQLITE_IOERR_READ,
            ffi::SQLITE_IOERR_SHORT_READ,
            ffi::SQLITE_IOERR_WRITE,
            ffi::SQLITE_FULL,
            ffi::SQLITE_BUSY,
            ffi::SQLITE_READONLY,
            ffi::SQLITE_NOMEM,
            ffi::SQLITE_INTERRUPT,
        ]
        .map(replaced),
        [
            true, true, false, false, false, false, false, false, false, false, false
        ]
    );
}

/// A read error of the disk that happens once, in each read the step needs: the start fails, the file stays as it was, no
/// table is replaced, and the next start moves the store. SQLite ends the transaction of the connection that met the
/// error, so a step that went on would commit each later statement on its own.
#[test]
fn a_read_error_in_any_read_fails_the_step_and_leaves_the_file_unchanged() {
    // A sound store has the first two reads only.
    let sound = || {
        let dir = TestDir::new("quarantine-step-read-error");
        let path = v2_store(&dir, four_rows());
        (dir, path)
    };
    let [damaged, _] = damaged_stores("quarantine-step-read-error-rows");
    let [_, unreadable] = damaged_stores("quarantine-step-read-error-page");
    for ((_dir, path), reads) in [
        (sound(), [Read::Validation, Read::Records].as_slice()),
        (damaged, &[Read::Validation, Read::Pages, Read::Copy]),
        (unreadable, &[Read::Validation, Read::Pages, Read::Copy]),
    ] {
        let before = content(&path);
        for read in reads {
            FAIL_READ.set(Some(*read));
            let failed = step(&path);
            assert_eq!(FAIL_READ.get(), None, "{read:?} was reached");
            assert!(
                matches!(&failed, Err(DbError::Sqlite(e))
                    if e.sqlite_extended_error_code() == Some(ffi::SQLITE_IOERR_READ)),
                "{read:?}: {failed:?}"
            );
            assert_eq!(content(&path), before, "{read:?}");
        }
        let next = step(&path).expect("the next start");
        assert_eq!(next.is_some(), reads.contains(&Read::Copy));
    }
}

/// The page check reports a page that the disk did not give as a message with the error code: a read error, unlike the
/// messages that name damage.
#[test]
fn a_message_of_a_page_not_read_is_a_read_error() {
    let page = |code: i32| {
        format!(
            "*** in database main ***\nTree 25 page 214: unable to get the page. error code={code}\nTree 25"
        )
    };
    assert_eq!(
        [
            page(ffi::SQLITE_IOERR_READ),
            page(ffi::SQLITE_IOERR),
            page(ffi::SQLITE_CORRUPT),
            "*** in database main ***\nTree 25 page 25: btreeInitPage() returns error code 11"
                .to_owned(),
            "ok".to_owned(),
        ]
        .map(|m| names_a_read_error(&m)),
        [true, true, false, false, false]
    );
}

/// Two messages of the page check do not say whether a page is damaged or was not given by the disk: the check runs once
/// more and its answer counts. It runs once with any other answer.
#[test]
fn an_unclear_page_check_runs_once_more() {
    let sound = |answers: &[&str]| {
        let mut left = answers.iter();
        let sound = pages_are_sound(|| Ok((*left.next().expect("one check too many")).to_owned()));
        (sound.map_err(|e| e.to_string()), left.len())
    };
    let overflow = "*** in database main ***\nTree 3 page 8 cell 0: failed to get page 5";
    let pointer_map = "*** in database main ***\nFailed to read ptrmap key=18";
    assert_eq!(
        [
            sound(&[overflow, "ok"]),
            sound(&[pointer_map, "ok"]),
            sound(&[pointer_map, pointer_map]),
            sound(&[
                "*** in database main ***\nTree 3 page 8: free space corruption",
                "ok"
            ]),
            sound(&["ok", "ok"]),
        ],
        [
            (Ok(true), 0),
            (Ok(true), 0),
            (Ok(false), 0),
            (Ok(false), 1),
            (Ok(true), 1),
        ]
    );
}

/// A row with several damaged values keeps the old table: one flipped bit in the id's type (0 becomes 128) shifts every
/// value by one column, on sound pages, and the copy loses bytes; so it is kept also when each value was restored (a
/// start read as a real, an origin with one damaged character).
#[test]
fn a_row_with_several_damaged_values_keeps_the_old_table() {
    for (what, shifted) in [("shifted", true), ("two values restored", false)] {
        let dir = TestDir::new("quarantine-step-several");
        let path = v2_store(&dir, four_rows());
        let mut f = File::read(&path);
        let root = f.root();
        let (start, _) = f.column(root, 0, 1);
        let (_, origin) = f.column(root, 0, 2);
        if shifted {
            f.page(root)[start - 1] ^= 0x80;
        } else {
            f.page(root)[start] ^= 0x01;
            f.page(root)[origin] ^= 0x01;
        }
        f.save();
        let damage = step(&path).expect("the step").expect("damage");
        let several = damage.named.first().is_some_and(|(_, w)| w.contains(", "));
        assert_eq!(
            (damage.copied, damage.repaired, several, damage.kept),
            (4, 1, true, true),
            "{what}: {damage}"
        );
    }
}

/// A table whose pages `quick_check` finds damaged stays, although every one of its rows was read and copied: DROP
/// TABLE frees the pages that its pointers name.
#[test]
fn a_table_with_a_damaged_page_stays_although_every_row_was_copied() {
    let dir = TestDir::new("quarantine-step-fragments");
    let path = v2_store(&dir, four_rows());
    let mut f = File::read(&path);
    let root = f.root();
    let (_, origin) = f.column(root, 0, 2);
    f.page(root)[origin] ^= 0x01;
    // The count of fragmented free bytes in the page's header.
    f.page(root)[7] ^= 0x01;
    f.save();
    let damage = step(&path).expect("the step").expect("damage");
    let conn = open(&path, Access::ReadOnly).expect("a v3 store");
    assert_eq!(
        (
            damage.copied,
            damage.repaired,
            damage.kept,
            is_present(&conn)
        ),
        (4, 1, true, Ok(true))
    );
}

/// A step whose transaction SQLite ended, or refuses to go on with or to commit, is an error of the step and leaves the
/// version and the table as they were, whatever its statements returned; none leads to the second way.
#[test]
fn a_step_whose_transaction_ends_or_does_not_commit_replaces_no_table() {
    use crate::migrate::SchemaStep;
    use crate::testutil::fail_commits_writing;
    let ended = SchemaStep {
        from: 2,
        what: "ends its transaction",
        apply: |c| c.execute_batch("ROLLBACK"),
    };
    let uncommitted = SchemaStep {
        from: 2,
        what: "does not commit",
        apply: |c| c.execute_batch("INSERT INTO event (ts, kind) VALUES (1, 99)"),
    };
    // A statement met a damaged page: SQLite then refuses every write of the transaction, with SQLITE_CORRUPT.
    let read_only = SchemaStep {
        from: 2,
        what: "goes on after a damaged page",
        apply: |c| {
            let read = c.query_row("SELECT count(typeof(data)) FROM quarantine", [], |_| Ok(()));
            assert!(read.is_err());
            Ok(())
        },
    };
    for step in [ended, uncommitted, read_only] {
        let [_, (_dir, path)] = damaged_stores("quarantine-step-transaction");
        let before = content(&path);
        let conn = open_older(&path, Access::ReadWrite).expect("a v2 store");
        fail_commits_writing(&conn, &["event"]);
        let failed = migrate::run_step(&path, &conn, &step);
        assert!(failed.is_err(), "{}: {failed:?}", step.what);
        assert!(conn.is_autocommit(), "{}", step.what);
        drop(conn);
        assert_eq!(content(&path), before, "{}", step.what);
    }
}

/// The second way takes a table of v2 only: a table that already has the columns of v3 is refused, and stays.
#[test]
fn a_table_that_is_not_v2s_is_not_replaced() {
    let dir = TestDir::new("quarantine-step-not-v2");
    let path = dir.join("perfy.db");
    let conn = open(&path, Access::ReadWrite).expect("a v3 store");
    let refused = replace(&path, &conn, false);
    assert!(
        matches!(&refused, Err(DbError::SchemaMismatch(name)) if name == "quarantine"),
        "{refused:?}"
    );
    assert_eq!(is_present(&conn), Ok(false));
}

/// While a table is set aside, the rollups of every day the store held at the step count as made from rows moved since (they stay
/// as they are), those of later days do not, and the incremental vacuum, which moves pages of the damaged table, does
/// not run; on a store whose damaged table was replaced whole, both are as on a sound one.
#[test]
fn a_table_set_aside_keeps_older_rollups_and_stops_the_vacuum() {
    let mut out = Vec::new();
    for (_dir, path) in damaged_stores("quarantine-step-after") {
        open_older(&path, Access::ReadWrite)
            .expect("a v2 store")
            .execute(
                "INSERT INTO stage (t0, t1, data) VALUES (?1, ?1, x'00')",
                [BASE],
            )
            .expect("the last day");
        step(&path).expect("the step").expect("damage");
        let conn = open(&path, Access::ReadWrite).expect("a v3 store");
        no_flush_conn(&conn);
        conn.execute_batch(
            "INSERT INTO event (ts, kind, data) SELECT id, 99, zeroblob(3000) FROM quarantine",
        )
        .expect("events");
        conn.execute_batch("DELETE FROM event").expect("free pages");
        // A day without a quarantine row, up to the last one the store held, and one of the year 2200.
        let holds = |day: i64| {
            crate::quarantine::holds_sealed_rows(&conn, ts(day * DAY), ts((day + 1) * DAY))
                .expect("holds")
        };
        let vacuum =
            crate::compact::vacuum_if_due(&conn, ts(BASE), 1, 256, 1 << 20).expect("vacuum");
        out.push((
            holds(100),
            holds(84_000),
            vacuum.released > 0,
            vacuum.complete,
        ));
    }
    assert_eq!(
        out,
        [(false, false, true, true), (true, false, false, true)]
    );
}

/// One flipped bit in the first byte of a type of two bytes (the data's, 900 bytes long) makes the record seem to hold one
/// column more: read as a row of v2 it has a data of one byte and nothing wrong, and only the read of the columns of v3
/// fails. The old table stays, with the whole data, and the dry run does not foresee it.
#[test]
fn a_record_that_reads_with_other_values_keeps_the_old_table() {
    let dir = TestDir::new("quarantine-step-short-data");
    let rows = [(1, TS, "raw_chunk", 5, "chunk CRC", vec![0xA5; 900])];
    let path = v2_store(&dir, rows);
    let mut f = File::read(&path);
    let root = f.root();
    let (data, _) = f.column(root, 0, 5);
    f.page(root)[data] ^= 0x80;
    f.save();
    let before = plain(&path);
    let planned = migrate::plan(&path).expect("plan").quarantine;
    let damage = step(&path).expect("the step");
    let kept = Some(Damage {
        copied: 1,
        kept: true,
        ..Damage::default()
    });
    assert_eq!((before, planned, damage), (Plain::Unread, None, kept));
}

/// The days a table set aside protects end with the last day rolled up, whatever the clock says and however far in the
/// future a damaged start of the raw ticks lies; without a mark of the rollups, with the last day of the raw ticks and the
/// stage rows. A read error in one of these reads, or a damaged page, leaves that table out and does not fail the step.
#[test]
fn the_days_a_table_set_aside_protects_come_from_the_store() {
    let stage = |day: i64| {
        let end = day * DAY + 5;
        format!("INSERT INTO stage (t0, t1, data) VALUES (0, {end}, x'00');")
    };
    let ticks = |day: i64| {
        let start = day * DAY;
        format!(
            "INSERT INTO sample_group (id, name, period_us) VALUES (1, 'g', 1000000); \
             INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) VALUES (1, {start}, 1, x'00');"
        )
    };
    let marks = |day: i64| {
        let (rollup, labels) = ((day - 1) * DAY, day * DAY);
        format!(
            "INSERT INTO job_state (name, done_until) VALUES ('rollup', {rollup}), ('label_rollup', {labels});"
        )
    };
    let rollup = |day: i64| {
        let until = day * DAY;
        format!("INSERT INTO job_state (name, done_until) VALUES ('rollup', {until});")
    };
    const YEAR_2200: i64 = 84_000;
    // What the store holds, whether its stage page is damaged, the read that fails, and the last day protected.
    for (what, sql, damaged_stage, fails, last) in [
        ("both marks", marks(20_001), false, None, 20_001),
        (
            "a rollup mark and ticks in 2200",
            rollup(20_001) + &ticks(YEAR_2200),
            false,
            None,
            20_001,
        ),
        (
            "ticks and stage",
            ticks(20_000) + &stage(19_000),
            false,
            None,
            20_000,
        ),
        ("stage, 2100", stage(47_500), false, None, 47_500),
        (
            "ticks and a damaged stage page",
            ticks(20_000) + &stage(30_000),
            true,
            None,
            20_000,
        ),
        (
            "the marks are not read",
            marks(20_001) + &ticks(20_005),
            false,
            Some(Read::Marks),
            20_005,
        ),
        (
            "the ticks are not read",
            ticks(20_000) + &stage(19_000),
            false,
            Some(Read::Ticks),
            19_000,
        ),
        (
            "the stage is not read",
            ticks(19_000) + &stage(20_000),
            false,
            Some(Read::Stage),
            19_000,
        ),
    ] {
        let [_, (_dir, path)] = damaged_stores("quarantine-step-days");
        open_older(&path, Access::ReadWrite)
            .expect("a v2 store")
            .execute_batch(&sql)
            .expect(what);
        if damaged_stage {
            let mut f = File::read(&path);
            let page = f.root_of("stage");
            f.page(page).fill(0);
            f.save();
        }
        FAIL_READ.set(fails);
        assert!(step(&path).expect(what).expect("damage").kept);
        assert_eq!(FAIL_READ.get(), None, "{what}: the read was reached");
        let conn = open(&path, Access::ReadOnly).expect("a v3 store");
        let holds = |day: i64| {
            crate::quarantine::holds_sealed_rows(&conn, ts(day * DAY), ts((day + 1) * DAY))
                .expect("holds")
        };
        assert_eq!(
            [holds(100), holds(last), holds(last + 1)],
            [true, true, false],
            "{what}"
        );
    }
}

/// `quick_check` of a store with a table set aside is that of every other table: ok when they are, and a damaged row of
/// one of them is reported, which the check of the whole file does not reach.
#[test]
fn quick_check_reads_past_a_table_set_aside() {
    let [_, (_dir, path)] = damaged_stores("quarantine-step-check");
    step(&path).expect("the step").expect("damage");
    let check = || {
        let view = crate::view::StoreView::open(&path).expect("view");
        view.quick_check().expect("check")
    };
    let sound = check();
    open(&path, Access::ReadWrite)
        .expect("open")
        .execute_batch("INSERT INTO stage (t0, t1, data) VALUES (1, 2, x'01')")
        .expect("stage row");
    loosened(
        &path,
        "stage",
        (" CHECK (t1 >= t0)", ""),
        "UPDATE stage SET data = 'a text'",
    );
    let whole: rusqlite::Result<Vec<String>> = Connection::open(&path)
        .expect("open")
        .prepare("PRAGMA quick_check")
        .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect());
    assert!(
        !whole.is_ok_and(|rows| rows.iter().any(|r| r.contains("stage"))),
        "the check of the whole file does not reach the row"
    );
    assert_eq!(
        (sound, check()),
        (
            vec!["ok".to_owned()],
            vec!["non-BLOB value in stage.data".to_owned()]
        )
    );
}

/// A store of v2 with rows in every table, a sound one and one with a damaged quarantine row: the step changes no row of
/// any table but the damaged one, and gives every quarantine row the three new columns, empty.
#[test]
fn every_row_of_every_table_is_there_after_the_step() {
    for damaged in [false, true] {
        let dir = TestDir::new("quarantine-step-tables");
        let (mut w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        w.quarantine(&[CorruptRow {
            origin: Origin::RawChunk,
            id: 1,
            ts: ts(BASE),
            reason: "no such row".to_owned(),
        }])
        .expect("quarantine");
        let conn = w.connection();
        make_older(conn, 2);
        conn.execute_batch(
            "INSERT INTO session (boot, start_ts) VALUES (1, 1);
             INSERT INTO event (ts, kind, data) VALUES (1, 99, x'00');
             INSERT INTO system_event (ts, kind, record) VALUES (1, 4, 7);
             INSERT INTO inventory_snapshot (ts, data) VALUES (1, x'01');
             INSERT INTO job_state (name, done_until) VALUES ('a', 1), ('b', 2);
             INSERT INTO stage (t0, t1, data) VALUES (1, 2, x'0102'), (3, 4, x'03');
             INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) VALUES (1, 0, 1, x'01');
             INSERT INTO raw_chunk (series, block_start, valid_count, data) SELECT id, 0, 1, x'02' FROM series;
             INSERT INTO rollup (level, series, day, data) SELECT 60, id, 0, x'03' FROM series;
             INSERT INTO label_rollup (level, day, data) VALUES (60, 0, x'04');
             INSERT INTO proc_image (id, name) VALUES (1, 'a.exe');
             INSERT INTO proc_instance (id, pid, create_time, image, parent_pid, first_ts, last_ts) \
             VALUES (1, 4, 5, 1, 0, 6, 7);
             INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) VALUES (1, 0, 1, 1, x'05');
             INSERT INTO proc_day VALUES (0, 1, 1, 1, 1, 1, 1, 1, 1);
             INSERT INTO episode (resource, entity, start_ts, end_ts, sustained, tags, confidence, version, top) \
             VALUES (1, 'cpu', 1, 2, 0, 0, 0.5, 1, x'06');
             INSERT INTO workload_session (workload, start_ts, end_ts, seconds, version, summary) \
             VALUES (1, 1, 2, 1, 1, x'07');",
        )
        .expect("rows");
        for row in four_rows() {
            conn.execute(
                "INSERT INTO quarantine (id, ts, origin, origin_id, reason, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                row,
            )
            .expect("quarantine row");
        }
        drop(w);
        let path = dir.join("perfy.db");
        if damaged {
            let mut f = File::read(&path);
            let root = f.root();
            let (serial, _) = f.column(root, 2, 1);
            f.page(root)[serial] ^= 1;
            f.save();
        }
        // Every row of every table, as text; the quarantine rows with the columns that v2 has.
        let dump = |version: i64| -> Vec<String> {
            let conn = Connection::open(&path).expect("open");
            let tables: Vec<String> = conn
                .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
                .expect("prepare")
                .query_map([], |r| r.get(0))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("tables");
            assert_eq!(tables.len(), 22, "{tables:?}");
            let mut out = Vec::new();
            for table in tables {
                let mut st = conn
                    .prepare(&format!("SELECT * FROM {table}"))
                    .expect("prepare");
                let n = st.column_count();
                let rows: Vec<String> = st
                    .query_map([], |r| {
                        (0..n)
                            .map(|i| r.get::<_, Value>(i).map(|v| format!("{v:?}")))
                            .collect::<Result<Vec<_>, _>>()
                            .map(|v| v.join("|"))
                    })
                    .expect("query")
                    .collect::<Result<_, _>>()
                    .expect("rows");
                assert!(!rows.is_empty(), "{table} holds no row");
                out.extend(rows.into_iter().map(|mut row| {
                    if table == "quarantine" && version == 2 {
                        row.push_str("|Null|Null|Null");
                    }
                    format!("{table}|{row}")
                }));
            }
            out
        };
        let mut before = dump(2);
        let damage = migrate::migrate_schema(&path).expect("the step").quarantine;
        let after = dump(3);
        if damaged {
            let row = before
                .iter_mut()
                .find(|r| r.starts_with("quarantine|Integer(3)|Real("))
                .expect("the damaged row");
            *row = format!(
                "quarantine|Integer(3)|Integer({})|Text(\"proc_block\")|Integer(9000000)|\
                 Text(\"ticks (damaged row, step to schema v3: start restored to {})\")|\
                 Blob([80, 70, 5, 120])|Null|Null|Null",
                TS + 2,
                TS + 2
            );
        }
        assert_eq!(
            (damage.map(|d| (d.repaired, d.kept)), after),
            (damaged.then_some((1, false)), before)
        );
    }
}

/// Sixteen damaged rows of 1 MiB of data each are copied with SQLite's heap limited to 8 MiB, and those of a table with
/// a page that does not read: at most one row's data is held at a time. Alone in a process of its own: the heap limit is the whole process's.
#[test]
fn the_step_holds_one_row_at_a_time() {
    use crate::inventory::tests::fresh;
    const NAME: &str = "quarantine_step::tests::the_step_holds_one_row_at_a_time";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    let mut done = Vec::new();
    for page in [false, true] {
        let dir = TestDir::new("quarantine-step-memory");
        let rows = (1..=16).map(|i| (i, TS + i, "raw_chunk", i, "chunk CRC", vec![1; 1 << 20]));
        let path = v2_store(&dir, rows);
        if page {
            // The root is a leaf that holds the start of each row: one row's record does not read, and a refused one
            // before it makes the step look at the pages.
            let mut f = File::read(&path);
            let root = f.root();
            assert_eq!(f.page(root)[0], 0x05, "an interior root");
            let last = *f.children(root).last().expect("children");
            f.page(last).fill(0);
            f.save();
        } else {
            loosened(
                &path,
                "quarantine",
                (
                    " CHECK (origin IN ('stage', 'raw_ticks', 'raw_chunk', 'rollup', 'proc_block'))",
                    "",
                ),
                "UPDATE quarantine SET origin = 'raw_chunj'",
            );
        }
        let conn = open_older(&path, Access::ReadWrite).expect("open");
        no_flush_conn(&conn);
        let limit = crate::testutil::heap_limit(&conn, 8 << 20);
        let damage = migrate::run_step(&path, &conn, &SCHEMA_STEPS[2]);
        crate::testutil::heap_limit(&conn, 0);
        done.push((
            limit,
            damage
                .map(|d| d.map(|d| (d.repaired, d.copied > 0, d.kept)))
                .map_err(|e| e.to_string()),
        ));
    }
    assert_eq!(
        done,
        [
            (8 << 20, Ok(Some((16, true, false)))),
            (8 << 20, Ok(Some((0, true, true))))
        ]
    );
}

/// The time of the step on 100,000 quarantine rows of 200 bytes, sound and damaged (printed; docs/design/storage.md
/// section 13 gives those of rows of 4,000 bytes too).
#[test]
fn slow_bench_the_step_on_100_000_rows() {
    for (what, every, page) in [
        ("sound", 0, false),
        ("one damaged row", 100_000, false),
        ("every row damaged", 1, false),
        ("a leaf page that does not read", 0, true),
    ] {
        let dir = TestDir::new("quarantine-step-bench");
        let rows = (1..=100_000).map(|i| {
            (
                i,
                TS + i,
                "raw_chunk",
                i,
                "invalid data: chunk CRC",
                vec![7; 200],
            )
        });
        let path = v2_store(&dir, rows);
        if every > 0 {
            loosened(
                &path,
                "quarantine",
                (
                    " CHECK (origin IN ('stage', 'raw_ticks', 'raw_chunk', 'rollup', 'proc_block'))",
                    "",
                ),
                &format!("UPDATE quarantine SET origin = 'raw_chunj' WHERE id % {every} = 0"),
            );
        }
        if page {
            let mut f = File::read(&path);
            let mut at = f.root();
            while f.page(at)[0] == 0x05 {
                let children = f.children(at);
                at = children[children.len() / 2];
            }
            f.page(at).fill(0);
            f.save();
        }
        let started = std::time::Instant::now();
        let report = migrate::migrate_schema(&path).expect("the step");
        println!(
            "{what}: {:.2} s, {:?}",
            started.elapsed().as_secs_f64(),
            report.quarantine.map(|d| (d.copied, d.repaired, d.kept))
        );
    }
}
