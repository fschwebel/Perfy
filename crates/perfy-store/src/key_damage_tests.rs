//! Item 635: one damaged bit in a store, run through the daily jobs of the next two days and one past the raw retention,
//! with none, one and three blocks of each group sealed between the damage and the first job, as the service seals them;
//! with a relabel in their place; and with a bounded history, one unit of work per call of the job.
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
use perfy_model::time::Timestamp;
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
/// label rollups, the rows of the process aggregates and what the hour rollups count (samples and seconds); then how many
/// of the three days' jobs ended without an error, and how many ended at all. With a bounded history, all of them are read
/// after the last job, of the day that it keeps, and the last number is that of the expired days still stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Kept(pub(crate) [u64; 10]);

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

    /// Writes the labels of the newest block again, with their values, as a relabel does ([`crate::relabel::apply`]).
    pub(crate) fn relabel(&self, w: &mut Writer) {
        let start = BASE + 2 * DAY + 4 * HOUR;
        let Ok(blob) = w.connection().query_row(
            "SELECT data FROM raw_ticks WHERE sample_group = 10 AND block_start = ?1",
            [start],
            |r| r.get::<_, Vec<u8>>(0),
        ) else {
            return;
        };
        let ticks = crate::ticks::decode_ticks(&blob).expect("ticks");
        let columns = self.labels.iter().map(|(series, value)| {
            let sample = crate::chunk::ChunkSample {
                value: Some(*value as i64),
                flags: SampleFlags::NONE,
            };
            (*series, vec![sample; ticks.len()])
        });
        let block =
            crate::seal::encode_block_from(LABELS, ts(start), &ticks, columns).expect("block");
        let mut rewrite = crate::relabel::Rewrite::new(LABELS, ts(start), blob, 1);
        rewrite.chunks = block
            .chunks
            .into_iter()
            .map(|chunk| (chunk.series, Some(chunk), None))
            .collect();
        let _ = w.relabel_block(&rewrite);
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

/// What `w` reads of `store` now ([`Kept`]; the numbers of jobs are 0).
pub(crate) fn kept(w: &Writer, store: &Store) -> Kept {
    let [raw, labels, procs] = reads(w, store, BASE);
    let [rolled, labelled, proc_days, hours] = rolled(w, store, BASE);
    Kept([
        raw, labels, procs, rolled, labelled, proc_days, hours, 0, 0, 0,
    ])
}

/// The samples, the label samples and the process rows of [`Kept`], from the day `from` on.
fn reads(w: &Writer, store: &Store, from: i64) -> [u64; 3] {
    let conn = w.connection();
    let windows = || {
        let blocks = (from - BASE) / (4 * HOUR)..18;
        blocks.map(|k| (ts(BASE + k * 4 * HOUR), ts(BASE + (k + 1) * 4 * HOUR)))
    };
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

/// The rollups and the process aggregates of [`Kept`], from the day `from` on.
fn rolled(w: &Writer, store: &Store, from: i64) -> [u64; 4] {
    let conn = w.connection();
    let (from, to) = (ts(from), ts(BASE + 3 * DAY));
    let numbers = |level: Level| -> u64 {
        store
            .raw
            .iter()
            .map(|(s, _)| {
                rollup::load(conn, *s, level, from, to).map_or(0, |r| {
                    r.days
                        .iter()
                        .flat_map(|(_, r)| r.rows.iter().map(|b| u64::from(b.count)))
                        .sum()
                })
            })
            .sum()
    };
    let labels = |level: Level| -> u64 {
        label_rollup::load(conn, Some(w.block()), level, from, to).map_or(0, |r| {
            r.days
                .iter()
                .flat_map(|day| &day.buckets)
                .map(|b| {
                    u64::from(b.seconds) + b.on.iter().map(|(_, n)| u64::from(*n)).sum::<u64>()
                })
                .sum()
        })
    };
    let proc_days: i64 = conn
        .query_row(
            "SELECT coalesce(sum(rows), 0) FROM proc_day WHERE day >= ?1",
            [from.micros()],
            |r| r.get(0),
        )
        .unwrap_or(0);
    [
        numbers(Level::L1),
        labels(Level::L1),
        u64::try_from(proc_days).unwrap_or(0),
        numbers(Level::L2) + labels(Level::L2),
    ]
}

/// The days before `until` of which a tier with a retention still holds rows, added up over the tiers (a table that does
/// not read counts as 1,000). Not the rows: their number changes with the compaction, which rests beside a damaged key.
fn expired(w: &Writer, until: i64) -> u64 {
    let tables = [
        ("raw_ticks", "block_start"),
        ("raw_chunk", "block_start"),
        ("proc_block", "block_start"),
        ("rollup", "day"),
        ("label_rollup", "day"),
        ("proc_day", "day"),
    ];
    tables
        .into_iter()
        .map(|(table, time)| {
            let sql = format!(
                "SELECT count(DISTINCT ({time} - {BASE}) / {DAY}) FROM {table} NOT INDEXED \
                 WHERE {time} >= {BASE} AND {time} < {until}"
            );
            let days: rusqlite::Result<i64> = w.connection().query_row(&sql, [], |r| r.get(0));
            days.ok()
                .and_then(|n| u64::try_from(n).ok())
                .unwrap_or(1_000)
        })
        .sum()
}

/// Where a damage is: a record of a b-tree by row id, or a mark of `job_state` by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum At {
    Row(&'static str, i64),
    Mark(&'static str),
}

/// What happens between a damage and the first job, and the retention of the jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Then {
    /// So many more blocks sealed; the default policy, each job in one call.
    Seals(i64),
    /// The labels of the newest block written again with their values, as a relabel does; the default policy.
    Relabel,
    /// Nothing; every tier kept for 38 days, so that the last job deletes the first two days and keeps the third, and a
    /// budget of zero: each call of a job does one unit of work.
    Bounded,
}

/// One flipped bit: whether the store is the compacted one, what happens after it, the record, its column, the part and
/// the bit.
type Damage = (bool, Then, At, usize, KeyPart, u32);

/// Changes the bit in the closed store at `path`; false when the value has no such bit.
fn flip(path: &Path, (_, _, at, column, part, bit): Damage) -> bool {
    match at {
        At::Row(btree, id) => flip_key_bit(path, btree, id, column, part, bit),
        At::Mark(name) => flip_mark_bit(path, name, part, bit),
    }
}

/// Runs the daily job of `now` to its end: whether without an error; `None`: it was still pending after 400 calls.
fn run_job(w: &mut Writer, now: Timestamp, policy: &JobPolicy) -> Option<bool> {
    (0..400).find_map(|_| match w.run_daily(now, policy) {
        Ok(report) => (!report.pending).then_some(true),
        Err(_) => Some(false),
    })
}

/// Runs the jobs on a copy of `store` with `damage`; `None`: the value has no such bit. Without `repair`, the daily check
/// of the keys changes nothing, as when it cannot repair them. With what the store reads before the jobs. A store that
/// does not open for writing keeps nothing: the service does not start.
fn run(store: &Store, damage: Option<Damage>, then: Then, repair: bool) -> Option<Outcome> {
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
    let mut policy = JobPolicy::default();
    match then {
        Then::Seals(blocks) => store.seal_more(&mut w, blocks),
        Then::Relabel => store.relabel(&mut w),
        Then::Bounded => {
            policy = JobPolicy {
                raw_days: Some(38),
                l1_days: Some(38),
                history_days: Some(38),
                pass_budget: Some(std::time::Duration::ZERO),
                ..policy
            }
        }
    }
    let before = reads(&w, store, BASE);
    let (mut clean, mut ended) = (0, 0);
    let mut job = |w: &mut Writer, at: i64| {
        let now = ts(BASE + at);
        // A job that fails is run again a minute later.
        let mut outcome = Some(false);
        for _ in 0..2 {
            if outcome == Some(false) {
                if !repair {
                    w.without_key_check(now);
                }
                outcome = run_job(w, now, &policy);
            }
        }
        clean += u64::from(outcome == Some(true));
        ended += u64::from(outcome.is_some());
    };
    job(&mut w, 2 * DAY + 22 * HOUR);
    job(&mut w, 3 * DAY + 10 * HOUR);
    let mut read = reads(&w, store, BASE);
    job(&mut w, 40 * DAY + 10 * HOUR);
    let (mut kept_from, mut left) = (BASE, 0);
    if then == Then::Bounded {
        kept_from = BASE + 2 * DAY;
        read = reads(&w, store, kept_from);
        left = expired(&w, kept_from);
    }
    let [raw, labels, procs] = read;
    let [rolled, labelled, proc_days, hours] = rolled(&w, store, kept_from);
    let after = Kept([
        raw, labels, procs, rolled, labelled, proc_days, hours, clean, ended, left,
    ]);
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

/// What happens between a damage of a block's key and the first job, on both stores.
const SEALS: [Then; 3] = [Then::Seals(0), Then::Seals(1), Then::Seals(3)];

/// Every damage of the slow test: each bit of the serial type and of the last 16 bytes of the value of
/// - the group or series and the start of [`key_rows`], in the record and in the entry, and the low byte of the row id in
///   the entry, each with [`SEALS`] after it, those of the label chunk on the store not compacted also with
///   [`Then::Relabel`]; the others with nothing after it;
/// - every other column of the first three of those rows;
/// - every column of one row each of `series` (two), `metric` (two), `entity`, `sample_group` (two), `proc_instance`,
///   `proc_image` and, on the compacted day, `rollup` and `label_rollup` (one of each level), and of their entries in
///   every index;
/// - the time of the marks of the daily steps and of group 1's seals.
///
/// Each of them on the compacted store also with [`Then::Bounded`].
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
        for level in [60, 3600] {
            let of = |rows: &str| store.id(&format!("SELECT id FROM {rows} level = {level}"));
            let numbers = of("rollup WHERE series = 2 AND");
            row("rollup", numbers, 5, &[("sqlite_autoindex_rollup_1", 3)]);
            let labels = of("label_rollup WHERE");
            row(
                "label_rollup",
                labels,
                4,
                &[("sqlite_autoindex_label_rollup_1", 2)],
            );
        }
        marks.extend(["rollup", "compact", "proc_day", "label_rollup", "daily"]);
    }
    let bits = |at: At, column: usize| {
        (0..8)
            .map(move |bit| (at, column, KeyPart::Type, bit))
            .chain((0..128).map(move |bit| (at, column, KeyPart::Value, bit)))
    };
    let marks = marks.into_iter().map(|name| (At::Mark(name), 1));
    columns
        .iter()
        .flat_map(|(at, columns)| columns.clone().map(|column| (*at, column)))
        .chain(marks)
        .flat_map(|(at, column)| bits(at, column))
        .chain(
            row_ids
                .iter()
                .flat_map(|(at, column)| (0..8).map(|bit| (*at, *column, KeyPart::Value, bit))),
        )
        .flat_map(|(at, column, part, bit)| {
            let case = |then: Then| (compacted, then, at, column, part, bit);
            let key = is_key(&keys, &case(Then::Bounded));
            let label = is_key(&keys[7..], &case(Then::Bounded));
            let mut after = if key {
                SEALS.to_vec()
            } else {
                vec![Then::Seals(0)]
            };
            after.extend((label && !compacted).then_some(Then::Relabel));
            after.extend(compacted.then_some(Then::Bounded));
            after.into_iter().map(case).collect::<Vec<_>>()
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
    let (compacted, then, at, column, part, _) = case;
    let at = match at {
        At::Row(btree, id) => format!("{btree} {id}"),
        At::Mark(name) => format!("mark {name}"),
    };
    let day = if *compacted { "compacted" } else { "blocks" };
    format!("{day}+{} {at} {column} {part:?}", name(*then))
}

/// The name of `then` in the golden file.
fn name(then: Then) -> String {
    match then {
        Then::Seals(blocks) => blocks.to_string(),
        Then::Relabel => "relabel".to_owned(),
        Then::Bounded => "bounded".to_owned(),
    }
}

/// The outcomes that differ from the undamaged stores' as the lines of the golden file, with the bits whose damage left the
/// same.
fn golden(outcomes: &BTreeMap<Damage, Outcome>, whole: &Whole) -> String {
    let mut lines: BTreeMap<(String, [u64; 10]), Vec<String>> = BTreeMap::new();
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

/// What an undamaged store keeps, by what happens before the jobs.
type Whole = BTreeMap<Then, Kept>;

/// The cases of `outcomes` that keep less than the build before, or count more than an undamaged store holds where it did
/// not (a block read twice through an entry of another row, an expired day still stored).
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
        .into_iter()
        .chain([Then::Relabel, Then::Bounded])
        .map(|then| {
            let [a, b] = stores
                .each_ref()
                .map(|store| run(store, None, then, true).expect("no damage").1);
            assert_eq!(a, b);
            (then, a)
        })
        .collect()
}

/// How many damages cost something, by whether they are in a key and by what happens after them.
fn costly(outcomes: &BTreeMap<Damage, Outcome>, whole: &Whole) -> String {
    let stores = [false, true].map(|compacted| store("damage-count", compacted));
    let keys = [false, true].map(|c| key_rows(&stores[usize::from(c)], c));
    let mut counts: BTreeMap<(bool, Then), [usize; 2]> = BTreeMap::new();
    for (case, (_, after)) in outcomes {
        let count = counts
            .entry((is_key(&keys[usize::from(case.0)], case), case.1))
            .or_default();
        count[0] += 1;
        count[1] += usize::from(*after != whole[&case.1]);
    }
    counts
        .iter()
        .map(|((key, then), [all, costly])| {
            let what = if *key { "keys" } else { "others" };
            format!("{what}+{}: {costly} of {all} cost something; ", name(*then))
        })
        .collect()
}

/// Bits 0, 2, 20 and 44 of the group or series and of the start of the key rows, and bit 0 of their serial types, in the
/// record and in the entry (findings keys-1, keys-2 and keyrepair-1 of the security reviews among them), with a block
/// sealed before the daily check (none on the compacted store), those of the label rows with a relabel before it (finding
/// repair-final-3); and the same bits of the keys of the rollups with a bounded history (finding repair-final-1): the
/// store keeps at least what the build before did, its jobs end, and most of the damages of the block tables cost nothing.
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
                let rollup = match case.2 {
                    At::Row("rollup", _) => (1..4).contains(&case.3),
                    At::Row(btree, _) => btree == "sqlite_autoindex_rollup_1",
                    At::Mark(_) => false,
                };
                bit && match case.1 {
                    Then::Seals(blocks) => is_key(&rows, case) && blocks == i64::from(!compacted),
                    Then::Relabel => true,
                    Then::Bounded => rollup,
                }
            })
        })
        .collect();
    let outcomes = run_all(&cases, true);
    assert_eq!(worse(&outcomes, &whole), Vec::new());
    let costs: Vec<bool> = outcomes
        .iter()
        .filter(|(case, _)| case.1 != Then::Bounded)
        .map(|(case, (_, after))| *after != whole[&case.1])
        .collect();
    let costly = costs.iter().filter(|costs| **costs).count();
    assert!(
        costs.len() > 200 && costly < costs.len() / 5,
        "{costly} of {}",
        costs.len()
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
                .filter(move |case| is_key(&rows, case) && SEALS.contains(&case.1))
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
