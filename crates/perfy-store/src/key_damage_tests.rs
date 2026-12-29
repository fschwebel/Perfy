//! Item 635 (BC-3931): one damaged copy of one key of a stored block, run through the daily jobs of the next two days.
//!
//! The rule: no sample that the build before item 635 (commit cf1b17cc6) could still read may become unreadable, move or
//! go. [`CASES`] states, for each damage, what that build kept, measured by running this file's [`run_case`] on its
//! sources (`slow_every_bit_of_a_block_key` writes the results), and what this build keeps.

use crate::db::{Access, open};
use crate::jobs::JobPolicy;
use crate::reader::read_series;
use crate::rollup::{self, Level};
use crate::testutil::{
    BASE, DAY, HOUR, KeyPart, SECOND, daily_rows, desc, fixture, flip_key_bit, frame, no_flush,
    proc_section, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_testkit::TestDir;
use std::path::{Path, PathBuf};

const G1: GroupId = GroupId(1);
const LABELS: GroupId = GroupId(10);
const MINUTE: i64 = 60 * SECOND;

/// What the store still gives: the valid samples of group 1 and of the label group that read with their own series'
/// value, the process rows of group 1 and the samples its minute rollups count, each read 4 h at a time (a read that
/// fails gives none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Kept {
    pub(crate) raw: usize,
    labels: usize,
    procs: usize,
    rolled: u64,
}

impl Kept {
    pub(crate) fn at_least(self, other: Kept) -> bool {
        self.raw >= other.raw
            && self.labels >= other.labels
            && self.procs >= other.procs
            && self.rolled >= other.rolled
    }
}

/// The value of the samples of series `s`.
fn value_of(s: SeriesId) -> f64 {
    f64::from(s.0) + 1.0
}

/// A closed store with nine hours of samples a minute apart on `BASE`'s day (blocks at 0 h, 4 h and 8 h) and five on the
/// next one, of group 1 (with process rows) and of two label series, all sealed. `compacted`: the first day's daily
/// job ran, so that its blocks are day blocks.
pub(crate) struct Store {
    dir: TestDir,
    raw: Vec<SeriesId>,
    pub(crate) labels: Vec<SeriesId>,
}

pub(crate) fn store(name: &str, compacted: bool) -> Store {
    let dir = TestDir::new(name);
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    w.register_group(LABELS, "labels", SECOND).expect("group");
    let labels: Vec<SeriesId> = ["label.state", "label.role.cpu_all"]
        .into_iter()
        .map(|m| {
            w.register_series(&desc(m, 1.0), LABELS, ts(BASE))
                .expect("series")
        })
        .collect();
    let raw = series[&G1].clone();
    for (day, hours) in [(BASE, 9), (BASE + DAY, 5)] {
        for t in (0..hours * 60).map(|m| day + m * MINUTE) {
            let valued = |ids: &[SeriesId]| {
                ids.iter()
                    .map(|s| (*s, Some(value_of(*s)), SampleFlags::NONE))
                    .collect::<Vec<_>>()
            };
            let section = proc_section(G1, t, &daily_rows(t));
            w.accept_with_processes(&frame(G1, t, &valued(&raw)), Some(&section))
                .expect("accept");
            w.accept(&frame(LABELS, t, &valued(&labels)))
                .expect("labels");
        }
        w.seal_due(ts(day + DAY)).expect("seal");
        if compacted && day == BASE {
            w.run_daily(ts(BASE + DAY + 10 * MINUTE), &JobPolicy::default())
                .expect("first job");
        }
    }
    Store { dir, raw, labels }
}

impl Store {
    pub(crate) fn db(&self) -> PathBuf {
        self.dir.join("perfy.db")
    }

    /// The row id that `sql` selects.
    pub(crate) fn id(&self, sql: &str) -> i64 {
        rusqlite::Connection::open(self.db())
            .expect("open")
            .query_row(sql, [], |r| r.get(0))
            .expect(sql)
    }
}

pub(crate) fn resumed(path: &Path) -> Result<Writer, String> {
    let conn = open(path, Access::ReadWrite).map_err(|e| e.to_string())?;
    let w = Writer::resume(conn, StagePolicy::default()).map_err(|e| e.to_string())?;
    no_flush(&w);
    Ok(w)
}

pub(crate) fn kept(w: &Writer, store: &Store) -> Kept {
    let windows = || (0..18).map(|k| (ts(BASE + k * 4 * HOUR), ts(BASE + (k + 1) * 4 * HOUR)));
    let samples = |ids: &[SeriesId]| {
        ids.iter()
            .flat_map(|s| windows().map(move |range| (*s, range)))
            .map(|(s, (from, to))| {
                read_series(w.connection(), Some(w.block()), s, from, to).map_or(0, |r| {
                    r.points
                        .iter()
                        .filter(|p| p.value == Some(value_of(s)))
                        .count()
                })
            })
            .sum()
    };
    let procs = windows()
        .map(|(from, to)| {
            let mut rows = 0;
            let read = crate::proc_query::for_each_sealed(
                w.connection(),
                from,
                to,
                &mut Vec::new(),
                |g, ticks| {
                    if g == G1 {
                        rows += ticks.iter().map(|t| t.rows.len()).sum::<usize>();
                    }
                },
            );
            if read.is_ok() { rows } else { 0 }
        })
        .sum();
    let rolled = store
        .raw
        .iter()
        .map(|s| {
            rollup::load(w.connection(), *s, Level::L1, ts(BASE), ts(BASE + 3 * DAY)).map_or(
                0,
                |r| {
                    r.days
                        .iter()
                        .flat_map(|(_, r)| r.rows.iter().map(|b| u64::from(b.count)))
                        .sum()
                },
            )
        })
        .sum();
    Kept {
        raw: samples(&store.raw),
        labels: samples(&store.labels),
        procs,
        rolled,
    }
}

/// One flipped bit of one copy of a key: the b-tree, the row id, the column of its record, the part and the bit.
type Damage = (&'static str, i64, usize, KeyPart, u32);

/// What a copy of `store` with `damage` keeps after the daily jobs of the two days after its data; when the first call
/// of a job fails, it is called once more, as the writer thread does a minute later. Without `repair`, the daily check of
/// the keys does not run, as when it cannot repair them.
fn run_case(store: &Store, damage: Option<Damage>, repair: bool) -> Kept {
    let copy = TestDir::new("key-damage-case");
    let path = copy.join("perfy.db");
    std::fs::copy(store.db(), &path).expect("copy");
    if let Some((btree, id, column, part, bit)) = damage {
        flip_key_bit(&path, btree, id, column, part, bit);
    }
    let mut w = match resumed(&path) {
        Ok(w) => w,
        Err(e) => panic!("the writer does not start: {e}"),
    };
    for day in [2, 3] {
        for _ in 0..2 {
            let now = ts(BASE + day * DAY + 10 * MINUTE);
            if !repair {
                w.without_key_check(now);
            }
            let _ = w.run_daily(now, &JobPolicy::default());
        }
    }
    kept(&w, store)
}

/// The table and the row id of the block at `start` of each of the three block tables: group 1's ticks and processes, and
/// the chunk of group 1's second series.
fn targets(store: &Store, start: i64) -> [(&'static str, i64); 3] {
    let s = store.raw[1].0;
    [
        (
            "raw_ticks",
            store.id(&format!(
                "SELECT id FROM raw_ticks WHERE sample_group = 1 AND block_start = {start}"
            )),
        ),
        (
            "raw_chunk",
            store.id(&format!(
                "SELECT id FROM raw_chunk WHERE series = {s} AND block_start = {start}"
            )),
        ),
        (
            "proc_block",
            store.id(&format!(
                "SELECT id FROM proc_block WHERE sample_group = 1 AND block_start = {start}"
            )),
        ),
    ]
}

pub(crate) fn index_of(table: &str) -> &'static str {
    match table {
        "raw_ticks" => "sqlite_autoindex_raw_ticks_1",
        "raw_chunk" => "sqlite_autoindex_raw_chunk_1",
        _ => "sqlite_autoindex_proc_block_1",
    }
}

use KeyPart::{Type, Value};
use Part::{Owner, Start};
use Which::{Entry, Record};

/// The damaged copy of the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Which {
    /// The table's record.
    Record,
    /// The entry of the table's unique index.
    Entry,
}

/// The damaged column of the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The group or the series.
    Owner,
    /// The block start.
    Start,
}

/// One case: whether the damaged block is a compacted day (else the 4 h block at 4 h of a day not compacted yet), the
/// table, the copy, the column, the part and the bit; then what the build before item 635 kept, what this one keeps when
/// it does not repair the key, and what it keeps.
type Case = (
    bool,
    &'static str,
    Which,
    Part,
    KeyPart,
    u32,
    Kept,
    Kept,
    Kept,
);

const fn kept_of(raw: usize, labels: usize, procs: usize, rolled: u64) -> Kept {
    Kept {
        raw,
        labels,
        procs,
        rolled,
    }
}

#[rustfmt::skip]
const CASES: [Case; 52] = [
    (false, "raw_ticks", Record, Owner, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_ticks", Record, Start, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_ticks", Record, Start, Value, 20, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_ticks", Record, Start, Value, 44, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_ticks", Entry, Owner, Type, 0, kept_of(2280, 1680, 1680, 1080), kept_of(2520, 1680, 1680, 1080), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_ticks", Entry, Start, Type, 0, kept_of(1080, 1680, 1680, 0), kept_of(1800, 1680, 1680, 1080), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_ticks", Entry, Start, Value, 20, kept_of(1800, 1680, 1680, 1800), kept_of(1800, 1680, 1680, 1800), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_ticks", Entry, Start, Value, 44, kept_of(720, 1680, 1680, 720), kept_of(1620, 1680, 1680, 720), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Record, Owner, Value, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Record, Owner, Value, 5, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Record, Start, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Record, Start, Value, 20, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Record, Start, Value, 44, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Entry, Owner, Value, 0, kept_of(1920, 1680, 1680, 1920), kept_of(2220, 1680, 1680, 1920), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Entry, Owner, Value, 5, kept_of(1440, 1680, 1680, 1920), kept_of(2220, 1680, 1680, 1920), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Entry, Start, Type, 0, kept_of(2280, 1680, 1680, 2280), kept_of(2280, 1680, 1680, 2280), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Entry, Start, Value, 20, kept_of(2280, 1680, 1680, 2280), kept_of(2280, 1680, 1680, 2280), kept_of(2520, 1680, 1680, 2520)),
    (false, "raw_chunk", Entry, Start, Value, 44, kept_of(2280, 1680, 1680, 1920), kept_of(2280, 1680, 1680, 1920), kept_of(2520, 1680, 1680, 2520)),
    (false, "proc_block", Record, Owner, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "proc_block", Record, Start, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "proc_block", Record, Start, Value, 20, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "proc_block", Record, Start, Value, 44, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "proc_block", Entry, Owner, Type, 0, kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "proc_block", Entry, Start, Type, 0, kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "proc_block", Entry, Start, Value, 20, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (false, "proc_block", Entry, Start, Value, 44, kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_ticks", Record, Owner, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_ticks", Record, Start, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_ticks", Record, Start, Value, 20, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_ticks", Record, Start, Value, 44, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_ticks", Entry, Owner, Type, 0, kept_of(900, 1680, 1680, 2520), kept_of(900, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_ticks", Entry, Start, Type, 0, kept_of(900, 1680, 1680, 2520), kept_of(900, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_ticks", Entry, Start, Value, 20, kept_of(900, 1680, 1680, 2520), kept_of(900, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_ticks", Entry, Start, Value, 44, kept_of(0, 1680, 1680, 1620), kept_of(900, 1680, 1680, 1620), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Record, Owner, Value, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Record, Owner, Value, 5, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Record, Start, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Record, Start, Value, 20, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Record, Start, Value, 44, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Entry, Owner, Value, 0, kept_of(1980, 1680, 1680, 2220), kept_of(1440, 1680, 1680, 2220), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Entry, Owner, Value, 5, kept_of(1680, 1680, 1680, 1920), kept_of(1440, 1680, 1680, 1920), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Entry, Start, Type, 0, kept_of(1980, 1680, 1680, 2520), kept_of(1980, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Entry, Start, Value, 20, kept_of(1980, 1680, 1680, 2520), kept_of(1980, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "raw_chunk", Entry, Start, Value, 44, kept_of(1980, 1680, 1680, 2220), kept_of(1980, 1680, 1680, 2220), kept_of(2520, 1680, 1680, 2520)),
    (true, "proc_block", Record, Owner, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "proc_block", Record, Start, Type, 0, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "proc_block", Record, Start, Value, 20, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "proc_block", Record, Start, Value, 44, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "proc_block", Entry, Owner, Type, 0, kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "proc_block", Entry, Start, Type, 0, kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "proc_block", Entry, Start, Value, 20, kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520), kept_of(2520, 1680, 1680, 2520)),
    (true, "proc_block", Entry, Start, Value, 44, kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1200, 2520), kept_of(2520, 1680, 1680, 2520)),
];

/// The cases that keep less than the build before when the key is not repaired. The damaged entry is out of order in its
/// index and misleads the searches near it; which intact rows they pass over depends on where the entry stands among the
/// index pages. After the damage and before any job, 1,140 and 900 raw samples were found; the deletes and inserts of the
/// day compactions move the entry, and where they left it more of the others were found in the build before than in this
/// one.
const KNOWN_LESS: [(bool, &str, Which, Part, KeyPart, u32); 2] = [
    (true, "raw_chunk", Entry, Owner, Value, 0),
    (true, "raw_chunk", Entry, Owner, Value, 5),
];
/// Item 635 (BC-3931), findings keys-1 and keys-2 of its security review among them (the serial type of a start or of a
/// group in a record; a series in a record that becomes an unused id): what the daily jobs leave readable after one
/// damaged copy of a key, against the build before, without the daily check of the keys and with it.
#[test]
fn one_damaged_copy_of_a_block_key_costs_no_sample_that_was_read_before() {
    let stores = [store("key-damage", false), store("key-damage", true)];
    let undamaged = stores.each_ref().map(|s| run_case(s, None, true));
    let mut wrong = Vec::new();
    for (compacted, table, copy, part, key_part, bit, before, left, now) in CASES {
        let store = &stores[usize::from(compacted)];
        let start = if compacted { BASE } else { BASE + 4 * HOUR };
        let (_, id) = targets(store, start)
            .into_iter()
            .find(|(t, _)| *t == table)
            .expect("table");
        let (btree, first) = match copy {
            Record => (table, 1),
            Entry => (index_of(table), 0),
        };
        let column = first + usize::from(part == Start);
        let damage = Some((btree, id, column, key_part, bit));
        let got = [false, true].map(|repair| run_case(store, damage, repair));
        let case = (compacted, table, copy, part, key_part, bit);
        if got != [left, now]
            || !now.at_least(before)
            || !(left.at_least(before) || KNOWN_LESS.contains(&case))
        {
            wrong.push((case, got));
        }
    }
    assert_eq!(
        (undamaged, wrong),
        ([kept_of(2520, 1680, 1680, 2520); 2], Vec::new())
    );
}

/// Every single bit of both copies of each key of one block (the serial type and the value of the owner and of the
/// start, and the low byte of the row id in the entry), on a day not compacted and on a compacted one, one line per
/// damage, to the file named by `PERFY_KEY_DAMAGE_OUT`: run on two builds, the two files compare them. Without the
/// variable it checks that no damage stops the writer or panics.
#[test]
fn slow_every_bit_of_a_block_key() {
    let mut cases = Vec::new();
    for compacted in [false, true] {
        let store = store("key-damage-bits", compacted);
        let start = if compacted { BASE } else { BASE + 4 * HOUR };
        for (table, id) in targets(&store, start) {
            let index = index_of(table);
            for (btree, first) in [(table, 1), (index, 0)] {
                for (column, part, bits) in [
                    (first, KeyPart::Type, 8),
                    (first, KeyPart::Value, 8),
                    (first + 1, KeyPart::Type, 8),
                    (first + 1, KeyPart::Value, 64),
                ] {
                    cases.extend((0..bits).map(|bit| (compacted, (btree, id, column, part, bit))));
                }
            }
            cases.extend((0..8).map(|bit| (compacted, (index, id, 2, KeyPart::Value, bit))));
        }
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::env::var("NEXTEST_TEST_THREADS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(4);
    let mut lines: Vec<(usize, String)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let stores = [
                        store("key-damage-worker", false),
                        store("key-damage-worker", true),
                    ];
                    let mut out = Vec::new();
                    loop {
                        let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((compacted, damage)) = cases.get(n) else {
                            return out;
                        };
                        let store = &stores[usize::from(*compacted)];
                        let k = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            run_case(
                                store,
                                Some(*damage),
                                std::env::var("PERFY_KEY_DAMAGE_LEFT").is_err(),
                            )
                        }));
                        let k = k.map_or("panic".to_owned(), |k| {
                            format!("{} {} {} {}", k.raw, k.labels, k.procs, k.rolled)
                        });
                        out.push((n, format!("{compacted} {damage:?}: {k}")));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("worker"))
            .collect()
    });
    lines.sort();
    let text: String = lines.iter().map(|(_, l)| format!("{l}\n")).collect();
    if let Ok(out) = std::env::var("PERFY_KEY_DAMAGE_OUT") {
        std::fs::write(out, &text).expect("write");
    }
    assert!(!text.contains("panic"), "{text}");
}
