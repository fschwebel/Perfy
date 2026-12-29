//! Item 635: one damaged bit in a store, run through the daily jobs of the next two days and one past the raw retention,
//! with none, one and three blocks of each group sealed between the damage and the first job, as the service seals them.
//!
//! The rule: what the build before items 632 to 635 (commit cf1b17cc6) still read, rolled up or finished after a damage,
//! this build does too. `tests/golden/one-damaged-bit-cf1b17cc6.txt` holds what that build kept for each damage of
//! [`damages`], measured by this file's [`run`] on its sources ([`slow_no_damaged_bit_costs_more_than_before`] writes the
//! same file for this build when `PERFY_DAMAGE_OUT` names one); the damages it does not list cost it nothing.

use crate::db::{Access, open};
use crate::jobs::JobPolicy;
use crate::label_rollup;
use crate::reader::read_series;
use crate::rollup::{self, Level};
use crate::testutil::{
    BASE, DAY, HOUR, KeyPart, SECOND, daily_rows, desc, fixture, flip_key_bit, flip_mark_bit,
    frame, no_flush, proc_section, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_testkit::TestDir;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const G1: GroupId = GroupId(1);
const LABELS: GroupId = GroupId(10);
const MINUTE: i64 = 60 * SECOND;

/// What a build kept of the store: the valid samples of group 1 and of the label group that read with their own series'
/// value and the process rows of group 1, read 4 h at a time after the jobs of two days (a read that fails gives none);
/// then, after a job past the raw retention, the samples that the minute rollups of group 1 count, the seconds of the
/// label rollups and the rows of the process aggregates, and how many of the three days' jobs ended without an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Kept(pub(crate) [u64; 7]);

impl Kept {
    pub(crate) fn at_least(self, other: Kept) -> bool {
        self.0.iter().zip(other.0).all(|(a, b)| *a >= b)
    }
}

/// What a store read before the first job, and what it kept ([`run`]).
type Outcome = ([u64; 3], Kept);

/// A closed store with samples a minute apart of the first three series of group 1 (with process rows) and of two label
/// series, on three days: nine hours (blocks at 0 h, 4 h and 8 h), five and five, all sealed. `compacted`: the first day's
/// daily job ran before the second day's data, so that its blocks are day blocks. Group 1 has seven more series (12 to
/// 18) that never gave a value, as a device without a sensor does.
pub(crate) struct Store {
    dir: TestDir,
    /// The series with the value of their samples.
    raw: Vec<(SeriesId, f64)>,
    pub(crate) labels: Vec<(SeriesId, f64)>,
}

pub(crate) fn store(name: &str, compacted: bool) -> Store {
    let dir = TestDir::new(name);
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    w.register_group(LABELS, "labels", SECOND).expect("group");
    let labels: Vec<(SeriesId, f64)> = [("label.state", 2.0), ("label.role.cpu_all", 3.0)]
        .into_iter()
        .map(|(m, value)| {
            let id = w
                .register_series(&desc(m, 1.0), LABELS, ts(BASE))
                .expect("series");
            (id, value)
        })
        .collect();
    for i in 0..7 {
        w.register_series(&desc(&format!("g1.silent{i}"), 1.0), G1, ts(BASE))
            .expect("silent");
    }
    let raw: Vec<(SeriesId, f64)> = series[&G1]
        .iter()
        .map(|s| (*s, f64::from(s.0) + 1.0))
        .collect();
    for (day, hours) in [(BASE, 9), (BASE + DAY, 5), (BASE + 2 * DAY, 5)] {
        record(&mut w, &raw, &labels, day, hours * 60);
        w.seal_due(ts(day + 9 * HOUR + MINUTE)).expect("seal");
        if compacted && day == BASE {
            w.run_daily(ts(BASE + DAY + 10 * MINUTE), &JobPolicy::default())
                .expect("first job");
        }
    }
    Store { dir, raw, labels }
}

/// `minutes` samples of every series from `from` on; those that a damaged store refuses are lost.
fn record(
    w: &mut Writer,
    raw: &[(SeriesId, f64)],
    labels: &[(SeriesId, f64)],
    from: i64,
    minutes: i64,
) {
    let samples = |ids: &[(SeriesId, f64)]| {
        ids.iter()
            .map(|(s, value)| (*s, Some(*value), SampleFlags::NONE))
            .collect::<Vec<_>>()
    };
    for t in (0..minutes).map(|m| from + m * MINUTE) {
        let section = proc_section(G1, t, &daily_rows(t));
        let _ = w.accept_with_processes(&frame(G1, t, &samples(raw)), Some(&section));
        let _ = w.accept(&frame(LABELS, t, &samples(labels)));
    }
}

impl Store {
    /// Ten minutes in each of the next `blocks` blocks of 4 h, each sealed.
    pub(crate) fn seal_more(&self, w: &mut Writer, blocks: i64) {
        for start in (0..blocks).map(|k| BASE + 2 * DAY + (8 + 4 * k) * HOUR) {
            record(w, &self.raw, &self.labels, start, 10);
            let _ = w.seal_due(ts(start + 4 * HOUR + MINUTE));
        }
    }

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

/// What `w` reads of `store` now ([`Kept`]; the number of jobs is 0).
pub(crate) fn kept(w: &Writer, store: &Store) -> Kept {
    let ([raw, labels, procs], [rolled, labelled, proc_days]) = (reads(w, store), rolled(w, store));
    Kept([raw, labels, procs, rolled, labelled, proc_days, 0])
}

/// The samples, the label samples and the process rows of [`Kept`].
fn reads(w: &Writer, store: &Store) -> [u64; 3] {
    let conn = w.connection();
    let windows = || (0..18).map(|k| (ts(BASE + k * 4 * HOUR), ts(BASE + (k + 1) * 4 * HOUR)));
    let samples = |ids: &[(SeriesId, f64)]| -> usize {
        ids.iter()
            .flat_map(|s| windows().map(move |range| (*s, range)))
            .map(|((s, value), (from, to))| {
                read_series(conn, Some(w.block()), s, from, to).map_or(0, |r| {
                    let own = |p: &&crate::reader::RawPoint| p.value == Some(value);
                    r.points.iter().filter(own).count()
                })
            })
            .sum()
    };
    let procs: usize = windows()
        .map(|(from, to)| {
            let mut rows = 0;
            let read =
                crate::proc_query::for_each_sealed(conn, from, to, &mut Vec::new(), |g, ticks| {
                    if g == G1 {
                        rows += ticks.iter().map(|t| t.rows.len()).sum::<usize>();
                    }
                });
            if read.is_ok() { rows } else { 0 }
        })
        .sum();
    [
        samples(&store.raw) as u64,
        samples(&store.labels) as u64,
        procs as u64,
    ]
}

/// The rollups and the process aggregates of [`Kept`].
fn rolled(w: &Writer, store: &Store) -> [u64; 3] {
    let conn = w.connection();
    let (from, to) = (ts(BASE), ts(BASE + 3 * DAY));
    let rolled: u64 = store
        .raw
        .iter()
        .map(|(s, _)| {
            rollup::load(conn, *s, Level::L1, from, to).map_or(0, |r| {
                r.days
                    .iter()
                    .flat_map(|(_, r)| r.rows.iter().map(|b| u64::from(b.count)))
                    .sum()
            })
        })
        .sum();
    let labelled: u64 =
        label_rollup::load(conn, Some(w.block()), Level::L1, from, to).map_or(0, |r| {
            r.days
                .iter()
                .flat_map(|day| &day.buckets)
                .map(|b| {
                    u64::from(b.seconds) + b.on.iter().map(|(_, n)| u64::from(*n)).sum::<u64>()
                })
                .sum()
        });
    let proc_days: i64 = conn
        .query_row("SELECT coalesce(sum(rows), 0) FROM proc_day", [], |r| {
            r.get(0)
        })
        .unwrap_or(0);
    [rolled, labelled, u64::try_from(proc_days).unwrap_or(0)]
}

/// Where a damage is: a record of a b-tree by row id, or a mark of `job_state` by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum At {
    Row(&'static str, i64),
    Mark(&'static str),
}

/// One flipped bit: whether the store is the compacted one, the blocks sealed after it, the record, its column, the part
/// and the bit.
type Damage = (bool, i64, At, usize, KeyPart, u32);

/// Changes the bit in the closed store at `path`; false when the value has no such bit.
fn flip(path: &Path, (_, _, at, column, part, bit): Damage) -> bool {
    match at {
        At::Row(btree, id) => flip_key_bit(path, btree, id, column, part, bit),
        At::Mark(name) => flip_mark_bit(path, name, part, bit),
    }
}

/// Runs the jobs on a copy of `store` with `damage`, after `seals` blocks more; `None`: the value has no such bit. Without
/// `repair`, the daily check of the keys changes nothing, as when it cannot repair them. With what the store reads before
/// the jobs. A store that does not open for writing keeps nothing: the service does not start.
fn run(store: &Store, damage: Option<Damage>, seals: i64, repair: bool) -> Option<Outcome> {
    let copy = TestDir::new("damage-case");
    let path = copy.join("perfy.db");
    std::fs::copy(store.db(), &path).expect("copy");
    if let Some(damage) = damage
        && !flip(&path, damage)
    {
        return None;
    }
    let Ok(mut w) = resumed(&path) else {
        return Some(([0; 3], Kept::default()));
    };
    store.seal_more(&mut w, seals);
    let before = reads(&w, store);
    let mut ended = 0;
    let mut job = |w: &mut Writer, at: i64| {
        // A job that fails is run again a minute later.
        ended += u64::from((0..2).any(|_| {
            let now = ts(BASE + at);
            if !repair {
                w.without_key_check(now);
            }
            w.run_daily(now, &JobPolicy::default()).is_ok()
        }));
    };
    job(&mut w, 2 * DAY + 22 * HOUR);
    job(&mut w, 3 * DAY + 10 * HOUR);
    let [raw, labels, procs] = reads(&w, store);
    job(&mut w, 40 * DAY + 10 * HOUR);
    let [rolled, labelled, proc_days] = rolled(&w, store);
    let after = Kept([raw, labels, procs, rolled, labelled, proc_days, ended]);
    Some((before, after))
}

/// The unique index of a block table.
pub(crate) fn index_of(table: &str) -> &'static str {
    match table {
        "raw_ticks" => "sqlite_autoindex_raw_ticks_1",
        "raw_chunk" => "sqlite_autoindex_raw_chunk_1",
        _ => "sqlite_autoindex_proc_block_1",
    }
}

/// The rows whose two copies of a key the tests damage: group 1's ticks, the chunk of its second series and its process
/// block of the block at 4 h of a day not compacted yet (or of the compacted day) and of the newest block, and the ticks
/// of the label group and the chunk of its last series of the newest block. No series after that one has a chunk, and one
/// of its bits gives a series that never had one: the changed entry fits its place (finding keyrepair-1).
fn key_rows(store: &Store, compacted: bool) -> Vec<(&'static str, i64)> {
    let (s, label) = (store.raw[1].0.0, store.labels[1].0.0);
    let first = if compacted { BASE } else { BASE + 4 * HOUR };
    let newest = BASE + 2 * DAY + 4 * HOUR;
    let row = |table: &'static str, owner: &str, start: i64| {
        let sql = format!("SELECT id FROM {table} WHERE {owner} AND block_start = {start}");
        (table, store.id(&sql))
    };
    let mut rows = Vec::new();
    for start in [first, newest] {
        rows.push(row("raw_ticks", "sample_group = 1", start));
        rows.push(row("raw_chunk", &format!("series = {s}"), start));
        rows.push(row("proc_block", "sample_group = 1", start));
    }
    rows.push(row("raw_ticks", "sample_group = 10", newest));
    rows.push(row("raw_chunk", &format!("series = {label}"), newest));
    rows
}

/// The blocks sealed between a damage of a block's key and the first job.
const SEALS: [i64; 3] = [0, 1, 3];

/// Every damage of the slow test: each bit of the serial type and of the last 16 bytes of the value of
/// - the group or series and the start of [`key_rows`], in the record and in the entry, and the low byte of the row id in
///   the entry, each with [`SEALS`] blocks sealed after it, the others with none;
/// - every other column of the first three of those rows;
/// - every column of one row each of `series` (two), `metric` (two), `entity`, `sample_group` (two), `proc_instance`,
///   `proc_image` and, on the compacted day, `rollup` and `label_rollup`, and of their entries in every index;
/// - the time of the marks of the daily steps and of group 1's seals.
fn damages(store: &Store, compacted: bool) -> Vec<Damage> {
    let mut columns: Vec<(At, std::ops::Range<usize>)> = Vec::new();
    let mut row_ids = Vec::new();
    let keys = key_rows(store, compacted);
    for (table, id) in &keys {
        columns.push((At::Row(table, *id), 1..3));
        columns.push((At::Row(index_of(table), *id), 0..2));
        row_ids.push((At::Row(index_of(table), *id), 2));
    }
    for ((table, id), last) in keys.iter().zip([5, 7, 6]) {
        columns.push((At::Row(table, *id), 3..last));
    }
    let label = i64::from(store.labels[0].0.0);
    let metric = |series: i64| store.id(&format!("SELECT metric FROM series WHERE id = {series}"));
    let mut row =
        |table: &'static str, id: i64, width: usize, indexes: &[(&'static str, usize)]| {
            columns.push((At::Row(table, id), 1..width));
            for (index, width) in indexes {
                columns.push((At::Row(index, id), 0..*width));
                row_ids.push((At::Row(index, id), *width));
            }
        };
    for id in [2, label] {
        row("series", id, 9, &[("sqlite_autoindex_series_1", 3)]);
        row("metric", metric(id), 5, &[("sqlite_autoindex_metric_1", 1)]);
    }
    row("entity", 1, 4, &[("sqlite_autoindex_entity_1", 1)]);
    for id in [1, 10] {
        row(
            "sample_group",
            id,
            3,
            &[("sqlite_autoindex_sample_group_1", 1)],
        );
    }
    row(
        "proc_instance",
        1,
        8,
        &[
            ("sqlite_autoindex_proc_instance_1", 2),
            ("proc_instance_parent_pid", 1),
            ("proc_instance_parent", 1),
            ("proc_instance_image", 1),
        ],
    );
    row("proc_image", 1, 2, &[("sqlite_autoindex_proc_image_1", 1)]);
    let mut marks = vec!["seal/1"];
    if compacted {
        let rollup = store.id("SELECT id FROM rollup WHERE series = 2 AND level = 60");
        row("rollup", rollup, 5, &[("sqlite_autoindex_rollup_1", 3)]);
        let labels = store.id("SELECT id FROM label_rollup WHERE level = 60");
        row(
            "label_rollup",
            labels,
            4,
            &[("sqlite_autoindex_label_rollup_1", 2)],
        );
        marks.extend(["rollup", "compact", "proc_day", "label_rollup", "daily"]);
    }
    let bits = |at: At, column: usize| {
        (0..8)
            .map(move |bit| (compacted, 0, at, column, KeyPart::Type, bit))
            .chain((0..128).map(move |bit| (compacted, 0, at, column, KeyPart::Value, bit)))
    };
    let marks = marks.into_iter().map(|name| (At::Mark(name), 1));
    columns
        .iter()
        .flat_map(|(at, columns)| columns.clone().map(|column| (*at, column)))
        .chain(marks)
        .flat_map(|(at, column)| bits(at, column))
        .chain(row_ids.iter().flat_map(|(at, column)| {
            (0..8).map(|bit| (compacted, 0, *at, *column, KeyPart::Value, bit))
        }))
        .flat_map(|case| {
            let seals: &[i64] = if is_key(&keys, &case) { &SEALS } else { &[0] };
            seals
                .iter()
                .map(move |n| (case.0, *n, case.2, case.3, case.4, case.5))
        })
        .collect()
}

/// Whether `case` is in the key of one of `rows`, in either copy, or in the row id of its entry.
fn is_key(rows: &[(&'static str, i64)], case: &Damage) -> bool {
    rows.iter().any(|(table, id)| {
        case.2 == At::Row(table, *id) && (1..3).contains(&case.3)
            || case.2 == At::Row(index_of(table), *id)
    })
}

/// The outcomes of `cases` on threads, by case.
fn run_all(cases: &[Damage], repair: bool) -> BTreeMap<Damage, Outcome> {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(12)
        .min(cases.len());
    let stores = [store("damage", false), store("damage", true)];
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut out = Vec::new();
                    while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let store = &stores[usize::from(case.0)];
                        out.extend(
                            run(store, Some(*case), case.1, repair).map(|kept| (*case, kept)),
                        );
                    }
                    out
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("worker"))
            .collect()
    })
}

/// The start of a line of the golden file: a record's column and part.
fn line(case: &Damage) -> String {
    let (compacted, seals, at, column, part, _) = case;
    let at = match at {
        At::Row(btree, id) => format!("{btree} {id}"),
        At::Mark(name) => format!("mark {name}"),
    };
    let day = if *compacted { "compacted" } else { "blocks" };
    format!("{day}+{seals} {at} {column} {part:?}")
}

/// The outcomes that differ from the undamaged stores' as the lines of the golden file, with the bits whose damage left the
/// same.
fn golden(outcomes: &BTreeMap<Damage, Outcome>, whole: &Whole) -> String {
    let mut lines: BTreeMap<(String, [u64; 7]), Vec<String>> = BTreeMap::new();
    for (case, (_, after)) in outcomes {
        if *after != whole[&case.1] {
            lines
                .entry((line(case), after.0))
                .or_default()
                .push(case.5.to_string());
        }
    }
    lines
        .iter()
        .map(|((at, kept), bits)| {
            let kept: Vec<String> = kept.iter().map(ToString::to_string).collect();
            format!("{at}: {} = {}\n", bits.join(","), kept.join(" "))
        })
        .collect()
}

/// What the build before kept, by the line's place and the bit.
fn before() -> BTreeMap<(String, u32), Kept> {
    include_str!("../tests/golden/one-damaged-bit-cf1b17cc6.txt")
        .lines()
        .flat_map(|l| {
            let (at, rest) = l.split_once(": ").expect(l);
            let (bits, kept) = rest.split_once(" = ").expect(l);
            let kept: Vec<u64> = kept.split(' ').map(|n| n.parse().expect(l)).collect();
            let kept = Kept(kept.try_into().expect(l));
            bits.split(',')
                .map(move |bit| ((at.to_owned(), bit.parse().expect(l)), kept))
        })
        .collect()
}

/// What an undamaged store keeps, by the blocks sealed more.
type Whole = BTreeMap<i64, Kept>;

/// The cases of `outcomes` that keep less than the build before, or count more than an undamaged store holds where it did
/// not (a block read twice through an entry of another row).
fn worse(outcomes: &BTreeMap<Damage, Outcome>, whole: &Whole) -> Vec<(Damage, Kept, Kept)> {
    let before = before();
    outcomes
        .iter()
        .map(|(case, (_, after))| {
            let old = before.get(&(line(case), case.5)).copied();
            (*case, old.unwrap_or(whole[&case.1]), *after)
        })
        .filter(|(case, old, after)| {
            let columns = old.0.iter().zip(after.0).zip(whole[&case.1].0);
            columns
                .into_iter()
                .any(|((old, after), whole)| after < whole.min(*old) || after > whole.max(*old))
        })
        .collect()
}

/// What the undamaged stores keep: the same, compacted or not.
fn undamaged() -> Whole {
    let stores = [false, true].map(|compacted| store("undamaged", compacted));
    SEALS
        .iter()
        .map(|seals| {
            let [a, b] = stores
                .each_ref()
                .map(|store| run(store, None, *seals, true).expect("no damage").1);
            assert_eq!(a, b);
            (*seals, a)
        })
        .collect()
}

/// How many damages cost something, by whether they are in a key and by the blocks sealed after them.
fn costly(outcomes: &BTreeMap<Damage, Outcome>, whole: &Whole) -> String {
    let stores = [false, true].map(|compacted| store("damage-count", compacted));
    let keys = [false, true].map(|c| key_rows(&stores[usize::from(c)], c));
    let mut counts: BTreeMap<(bool, i64), [usize; 2]> = BTreeMap::new();
    for (case, (_, after)) in outcomes {
        let count = counts
            .entry((is_key(&keys[usize::from(case.0)], case), case.1))
            .or_default();
        count[0] += 1;
        count[1] += usize::from(*after != whole[&case.1]);
    }
    counts
        .iter()
        .map(|((key, seals), [all, costly])| {
            let what = if *key { "keys" } else { "others" };
            format!("{what}, {seals} seal(s) after: {costly} of {all} cost something; ")
        })
        .collect()
}

/// Bits 0, 2, 20 and 44 of the group or series and of the start of the key rows, and bit 0 of their serial types, in the
/// record and in the entry (findings keys-1, keys-2 and keyrepair-1 of the security reviews among them), with a block
/// sealed before the daily check (none on the compacted store): the store keeps at least what the build before did, and
/// all that an undamaged one does but for the damages that nothing proves.
#[test]
fn a_damaged_copy_of_a_block_key_costs_no_more_than_before() {
    let whole = undamaged();
    let cases: Vec<Damage> = [false, true]
        .into_iter()
        .flat_map(|compacted| {
            let store = store("damage-keys", compacted);
            let rows = key_rows(&store, compacted);
            damages(&store, compacted).into_iter().filter(move |case| {
                let bit = match case.4 {
                    KeyPart::Type => case.5 == 0,
                    KeyPart::Value => [0, 2, 20, 44].contains(&case.5),
                };
                is_key(&rows, case) && bit && case.1 == i64::from(!compacted)
            })
        })
        .collect();
    let outcomes = run_all(&cases, true);
    let costly = outcomes
        .iter()
        .filter(|(case, (_, after))| *after != whole[&case.1])
        .count();
    assert_eq!(worse(&outcomes, &whole), Vec::new());
    assert!(
        outcomes.len() > 200 && costly < outcomes.len() / 5,
        "{costly} of {}",
        outcomes.len()
    );
}

/// Every damage of [`damages`] against the build before: its reads, rollups, aggregates and jobs.
#[test]
fn slow_no_damaged_bit_costs_more_than_before() {
    let whole = undamaged();
    let cases: Vec<Damage> = [false, true]
        .into_iter()
        .flat_map(|compacted| damages(&store("damage-all", compacted), compacted))
        .collect();
    let outcomes = run_all(&cases, true);
    let text = golden(&outcomes, &whole);
    if let Ok(out) = std::env::var("PERFY_DAMAGE_OUT") {
        std::fs::write(out, &text).expect("write");
    }
    println!("{} whole {whole:?}", costly(&outcomes, &whole));
    let worse = worse(&outcomes, &whole);
    assert!(
        worse.is_empty(),
        "{} of {}: {:#?}",
        worse.len(),
        outcomes.len(),
        worse.iter().take(40).collect::<Vec<_>>()
    );
}

/// Every bit of both copies of the keys, when the daily check repairs none of them (a full disk, a repair refused): the
/// jobs of two days leave every sample and process row readable that read before them.
#[test]
fn slow_the_jobs_hide_nothing_that_reads_beside_a_key_not_repaired() {
    let cases: Vec<Damage> = [false, true]
        .into_iter()
        .flat_map(|compacted| {
            let store = store("damage-left", compacted);
            let rows = key_rows(&store, compacted);
            damages(&store, compacted)
                .into_iter()
                .filter(move |case| is_key(&rows, case))
        })
        .collect();
    let hidden: Vec<_> = run_all(&cases, false)
        .into_iter()
        .filter(|(_, (before, after))| {
            before
                .iter()
                .zip(after.0)
                .any(|(before, after)| after < *before)
        })
        .collect();
    assert!(
        hidden.is_empty(),
        "{} of {}: {:#?}",
        hidden.len(),
        cases.len(),
        hidden.iter().take(40).collect::<Vec<_>>()
    );
}
