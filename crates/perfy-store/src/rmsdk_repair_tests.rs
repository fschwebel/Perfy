//! Tests of the one-time repair of the stored Ryzen Master records (item 301): the dry run, the flags of refused
//! records and dropped values, the rollups written again, untouched series, the done mark, idempotence, a crash
//! inside a day's transaction and kills at every commit, the wait for the seal of the cover, the records after the
//! cover left to the broker (in the cover's block and in a compacted day), corrupt and absurd rows, and the cost on
//! 30 days of raw data (slow tier).

use super::*;
use crate::db::{self, Access};
use crate::jobs::JobPolicy;
use crate::reader::read_series;
use crate::rollup::Level;
use crate::testutil::{BASE, DAY, HOUR, SECOND, fixture, frame, no_flush, ts};
use crate::writer::{StagePolicy, Writer};
use perfy_model::identity::EntityKey;
use perfy_model::metrics::{desc, plausibility, plausible_range};
use perfy_testkit::TestDir;
use std::collections::BTreeMap;
use std::path::Path;

/// The sample group of the records (the fixture's 1 Hz group).
const GROUP: GroupId = GroupId(1);
/// Seconds between two stored records (keeps the fixture small: 8 640 records a day).
const STEP: i64 = 10 * SECOND;

/// The writer's clock in these tests: after every record they store, so that it never caps a cover (review I5).
fn now() -> Timestamp {
    ts(BASE + 400 * DAY)
}
/// The stored fields in the collector's order, with the value of a record of readings.
const GOOD: [(&str, f64); 10] = [
    ("cpu.tctl", 47.875),
    ("cpu.ppt", 45.5),
    ("cpu.ppt.limit", 200.0),
    ("cpu.tdc", 31.2),
    ("cpu.tdc.limit", 160.0),
    ("cpu.edc", 52.4),
    ("cpu.edc.limit", 225.0),
    ("cpu.htc.limit", 95.0),
    ("cpu.voltage.core", 1.244),
    ("cpu.voltage.soc", 1.025),
];

/// A record: the value of each stored field (`None`: absent).
type Rec = [Option<f64>; 10];

fn good(t: i64) -> Rec {
    // Tctl moves between 45 and 60 °C, so the rollups' minimum is a reading.
    let wave = ((t - BASE) / STEP % 120) as f64 / 8.0;
    let mut r = GOOD.map(|(_, v)| Some(v));
    r[0] = Some(45.0 + wave);
    r
}

fn with(mut r: Rec, changes: &[(usize, Option<f64>)]) -> Rec {
    for (i, v) in changes {
        r[*i] = *v;
    }
    r
}

/// A record of zeros as stored on 2026-11-10, beside an impossible EDC limit.
fn zeros(t: i64) -> Rec {
    let mut r = good(t);
    for i in [0, 1, 3, 5, 8, 9] {
        r[i] = Some(0.0);
    }
    r[4] = Some(3_910.9);
    r[6] = Some(983_112_450.0);
    r
}

/// The records of the fixture: day 0 and day 1 to 21:00, one every [`STEP`].
fn record(t: i64) -> Rec {
    let day0 = |h: i64, m: i64| BASE + h * HOUR + m * 60 * SECOND;
    let day1 = |h: i64, m: i64| BASE + DAY + h * HOUR + m * 60 * SECOND;
    if (day0(1, 0)..day0(1, 10)).contains(&t) || (day1(20, 30)..day1(20, 31)).contains(&t) {
        zeros(t)
    } else if t == day0(1, 10) {
        // Only a PPT limit of 7.8e8 W (2026-11-10).
        [
            None,
            None,
            Some(7.8e8),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ]
    } else if t == day0(2, 0) {
        // A Tctl of 0 among readings: dropped, the rest kept.
        with(good(t), &[(0, Some(0.0))])
    } else if t == day0(3, 0) {
        // A SoC voltage outside its range (2026-11-06): the whole record refused.
        with(good(t), &[(9, Some(2.34))])
    } else if (day1(12, 0)..day1(12, 1)).contains(&t) {
        // #152: a PPT limit of 0.2 W, TDC and cHTC limits of 0, every value 0.
        [
            Some(0.0),
            Some(0.0),
            Some(0.2),
            Some(0.0),
            Some(0.0),
            Some(0.0),
            Some(193.3),
            Some(0.0),
            Some(0.0),
            Some(0.0),
        ]
    } else {
        good(t)
    }
}

/// The fixture's series: the ten `rmsdk` series, then the `pawnio` Tctl, which the repair must not touch.
struct Store {
    w: Writer,
    rmsdk: Vec<(String, SeriesId)>,
    pawnio: SeriesId,
    /// The fixture's own series of the group (source `test`).
    others: Vec<SeriesId>,
}

fn register(w: &mut Writer) -> (Vec<(String, SeriesId)>, SeriesId) {
    let entity = EntityKey::cpu_package(0);
    let rmsdk = GOOD
        .iter()
        .map(|(m, _)| {
            let d = desc(m, entity.clone(), SOURCE).expect("catalogued");
            (
                (*m).to_owned(),
                w.register_series(&d, GROUP, ts(BASE)).expect("series"),
            )
        })
        .collect();
    let d = desc("cpu.tctl", entity, "pawnio").expect("catalogued");
    let pawnio = w.register_series(&d, GROUP, ts(BASE)).expect("series");
    (rmsdk, pawnio)
}

/// Writes the records of `[from, to)` as the collector writes them: a value out of its metric's range flagged
/// IMPLAUSIBLE (DEC-125), the `pawnio` Tctl a reading at every tick (0.5 °C under the record's when it has one),
/// and the fixture's own series.
fn write(store: &mut Store, from: i64, to: i64, records: impl Fn(i64) -> Rec) {
    let mut t = from;
    while t < to {
        let r = records(t);
        let mut samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = store
            .rmsdk
            .iter()
            .zip(r)
            .filter_map(|((m, id), v)| {
                let (value, flags) = plausibility(plausible_range(m), v?);
                Some((*id, value, flags))
            })
            .collect();
        samples.push((store.pawnio, Some(52.5), SampleFlags::NONE));
        for (i, id) in store.others.iter().enumerate() {
            samples.push((
                *id,
                Some(i as f64 + (t - BASE) as f64 / 1e9),
                SampleFlags::NONE,
            ));
        }
        assert!(store.w.accept(&frame(GROUP, t, &samples)).expect("frame"));
        t += STEP;
    }
}

/// Day 0 rolled up (the daily job keeps its 4 h blocks: a day block of this data would not be smaller); day 1 sealed
/// in 4 h blocks to 20:00, 20:00 to 21:00 in the open block (its records of zeros at 20:30 are not sealed yet).
fn store_in(dir: &Path) -> Store {
    store_in_with(dir, false)
}

/// [`store_in`] with `flush`: whether its commits wait for the disk (`synchronous=FULL`, as shipped), for the test
/// that kills a child at a commit.
fn store_in_with(dir: &Path, flush: bool) -> Store {
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir, policy);
    if !flush {
        no_flush(&w);
    }
    let (rmsdk, pawnio) = register(&mut w);
    let others = series.get(&GROUP).cloned().unwrap_or_default();
    let mut store = Store {
        w,
        rmsdk,
        pawnio,
        others,
    };
    write(&mut store, BASE, BASE + DAY, record);
    store
        .w
        .run_daily(ts(BASE + DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    write(&mut store, BASE + DAY, BASE + DAY + 21 * HOUR, record);
    store.w.seal_due(ts(BASE + DAY + 21 * HOUR)).expect("seal");
    store
}

/// Every chunk blob of the store by (series, block start).
fn chunks(w: &Writer) -> BTreeMap<(i64, i64), Vec<u8>> {
    let mut st = w
        .connection()
        .prepare("SELECT series, block_start, data FROM raw_chunk")
        .expect("prepare");
    st.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

/// Every rollup blob of the store by (level, series, day).
fn rollups(w: &Writer) -> BTreeMap<(i64, i64, i64), Vec<u8>> {
    let mut st = w
        .connection()
        .prepare("SELECT level, series, day, data FROM rollup")
        .expect("prepare");
    st.query_map([], |r| Ok(((r.get(0)?, r.get(1)?, r.get(2)?), r.get(3)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
}

/// Runs maintenance passes of the repair with an unlimited budget until it is finished (at most `max` passes);
/// returns the progress after each pass.
fn passes(w: &mut Writer, max: usize) -> Vec<Progress> {
    let mut seen = Vec::new();
    for _ in 0..max {
        w.continue_repair(now(), Duration::MAX).expect("pass");
        seen.extend(w.repair_progress());
        if matches!(
            seen.last(),
            Some(Progress::Done { .. } | Progress::Failed { .. } | Progress::Held { .. })
        ) {
            break;
        }
    }
    seen
}

/// Starts a new block of the group at the start of day 2, which seals day 1's last block (and with it the records
/// stored before the repair's cover).
fn seal_day_1(store: &mut Store) {
    write(store, BASE + 2 * DAY, BASE + 2 * DAY + STEP, good);
}

/// The cover of the fixture: the tick after its last record (day 1 20:59:50).
const COVER: i64 = BASE + DAY + 21 * HOUR - STEP + 1;

/// What a start of the service does: the first maintenance pass sets the cover and waits (day 1's 20:00 to 21:00 is
/// in the open block), then the new build's first frame of day 2 seals day 1.
fn start(store: &mut Store) {
    store.w.continue_repair(now(), Duration::MAX).expect("pass");
    assert_eq!(
        store.w.repair_progress(),
        Some(Progress::Waiting { cover: ts(COVER) })
    );
    seal_day_1(store);
}

/// The fields the fixture's stored samples report (item 304): its records of readings hold the six stored readings
/// with values other than 0, so a reading of 0 in any of them refuses its record.
fn fixture_reported() -> Reported {
    rmsdk::FIELDS
        .into_iter()
        .fold(Reported::NONE, Reported::with)
}

/// The judgement of a record of the fixture, whose samples report the six stored readings.
fn judged(values: &rmsdk::Values) -> Verdict {
    rmsdk::judge(values, fixture_reported())
}

/// The counts of a plan by reason, in the oracle's order.
fn by_reason(c: &Counts) -> [u64; 6] {
    [
        c.unfilled,
        c.low_limit,
        c.high_limit,
        c.out_of_range,
        c.negative_limit,
        c.reported_zero,
    ]
}

/// What the judgement makes of the fixture's records over `[from, to)`: refused records by reason (every reading 0,
/// low limit, high limit, out of range, a single limit below 0, a reading of 0 in a reported field), dropped values,
/// and the samples to flag (present and not out of range).
fn oracle(from: i64, to: i64) -> ([u64; 6], u64, u64) {
    let mut refused = [0u64; 6];
    let (mut dropped, mut samples) = (0u64, 0u64);
    let mut t = from;
    while t < to {
        let r = record(t);
        let mut values = [None; rmsdk::COUNT];
        for ((m, _), v) in GOOD.iter().zip(r) {
            values[Field::from_metric(m).expect("field").index()] = v;
        }
        let stored_flagged = |i: usize| {
            let (m, _) = GOOD[i];
            r[i].is_some_and(|v| plausibility(plausible_range(m), v).1 != SampleFlags::NONE)
        };
        match judged(&values) {
            Verdict::Keep(d) => {
                for (i, (m, _)) in GOOD.iter().enumerate() {
                    if d.contains(Field::from_metric(m).expect("field")) {
                        dropped += 1;
                        samples += u64::from(!stored_flagged(i));
                    }
                }
            }
            Verdict::Refuse(reason) => {
                refused[match reason {
                    Refusal::Unfilled => 0,
                    Refusal::LowLimit(..) => 1,
                    Refusal::HighLimit(..) => 2,
                    Refusal::OutOfRange(..) => 3,
                    Refusal::NegativeLimit(..) => 4,
                    Refusal::Zero(..) => 5,
                }] += 1;
                samples += (0..10)
                    .filter(|i| r[*i].is_some() && !stored_flagged(*i))
                    .count() as u64;
            }
        }
        t += STEP;
    }
    (refused, dropped, samples)
}

#[test]
fn the_dry_run_counts_what_the_repair_changes_and_writes_nothing() {
    let dir = TestDir::new("rmsdk-repair-plan");
    let mut store = store_in(dir.path());
    start(&mut store);
    let before = (chunks(&store.w), rollups(&store.w));
    store.w.continue_repair(now(), Duration::MAX).expect("pass");
    let Some(Progress::Planned { cover, plan }) = store.w.repair_progress() else {
        panic!("planned: {:?}", store.w.repair_progress());
    };
    // The cover: the tick after the last record stored or in the open block at the first pass (day 1 20:59:50).
    assert_eq!(cover, ts(COVER));
    let (refused, dropped, samples) = oracle(BASE, BASE + DAY + 21 * HOUR);
    assert_eq!(by_reason(&plan), refused);
    // The 6 records of #152 (every value 0) are records of zeros: judged by their zeros first (item 292 follow-up
    // review I-2). The record with a Tctl of 0 among readings (day 0 02:00) is refused (item 304: the store's samples
    // report Tctl), where version 3 dropped its 0.
    assert_eq!(
        refused,
        [60 + 6 + 6, 0, 1, 1, 0, 1],
        "the fixture's refused records"
    );
    assert_eq!(plan.reported, fixture_reported());
    assert_eq!((plan.dropped, plan.samples), (dropped, samples));
    assert_eq!(plan.days, 2);
    // Eight series hold a sample to flag in the 12:00 and 20:00 blocks of day 1: the SoC voltages of those records are
    // flagged already (0 V lies outside its range), and so are, since item 309 (ING-08), the PPT limit of 0.2 W at
    // 12:00 (below 1 W) and the EDC limit of 9.8e8 A at 20:30 (above 10 000 A). In the 00:00 block of day 0 the SoC
    // voltage holds one too (item 304): that of the record with a Tctl of 0, 1.025 V, refused with its record; the
    // limit series hold the samples of the records refused there whose limits lie in their ranges.
    assert_eq!(plan.chunks, 10 + 8 + 8);
    assert_eq!(plan.first, Some(ts(BASE + HOUR)));
    assert_eq!(
        plan.last,
        Some(ts(BASE + DAY + 20 * HOUR + 30 * 60 * SECOND + 5 * STEP))
    );
    assert_eq!(
        (chunks(&store.w), rollups(&store.w)),
        before,
        "a dry run writes nothing"
    );
    assert_eq!(
        jobs::mark(store.w.connection(), &done_key()).expect("mark"),
        None
    );
}

#[test]
fn the_repair_flags_the_refused_records_and_the_dropped_values_only() {
    let dir = TestDir::new("rmsdk-repair-flags");
    let mut store = store_in(dir.path());
    start(&mut store);
    let before = chunks(&store.w);
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done { plan, done, .. }) = seen.last().cloned() else {
        panic!("done: {seen:?}");
    };
    assert!(
        matches!(seen.first(), Some(Progress::Planned { .. })),
        "the dry run comes first, in its own pass: {seen:?}"
    );
    assert_eq!(done.samples, plan.samples);
    assert_eq!(done.chunks, plan.chunks);
    assert_eq!(done.refused(), plan.refused());
    let conn = store.w.connection();
    let (from, to) = (BASE, BASE + DAY + 21 * HOUR);
    for (i, (m, id)) in store.rmsdk.iter().enumerate() {
        let read = read_series(conn, Some(store.w.block()), *id, ts(from), ts(to)).expect("read");
        for p in &read.points {
            let t = p.ts.micros();
            let r = record(t);
            let mut values = [None; rmsdk::COUNT];
            for ((metric, _), v) in GOOD.iter().zip(r) {
                values[Field::from_metric(metric).expect("field").index()] = v;
            }
            let field = Field::from_metric(m).expect("field");
            let out_of_range =
                r[i].is_some_and(|v| plausibility(plausible_range(m), v).1 != SampleFlags::NONE);
            let expected = match judged(&values) {
                Verdict::Refuse(_) => r[i].is_some(),
                Verdict::Keep(d) => d.contains(field) || out_of_range,
            };
            assert_eq!(
                p.flags.contains(SampleFlags::IMPLAUSIBLE),
                expected,
                "{m} at {t}: {r:?}"
            );
            // The values themselves are kept as stored.
            let stored = r[i].map(|v| {
                let res = desc(m, EntityKey::cpu_package(0), SOURCE)
                    .expect("d")
                    .resolution;
                match res.quantize(v) {
                    perfy_model::units::Quantized::Value(q) => res.dequantize(q),
                    _ => f64::NAN,
                }
            });
            assert_eq!(p.value, stored, "{m} at {t}");
        }
    }
    // Every chunk of another series is byte for byte as it was.
    let after = chunks(&store.w);
    let rmsdk: Vec<i64> = store.rmsdk.iter().map(|(_, id)| i64::from(id.0)).collect();
    for (key, blob) in &before {
        if !rmsdk.contains(&key.0) {
            assert_eq!(
                after.get(key),
                Some(blob),
                "series {} block {}",
                key.0,
                key.1
            );
        }
    }
    assert_eq!(after.len(), before.len(), "no chunk added or removed");
}

#[test]
fn the_rollups_are_written_again_from_the_usable_values_and_the_others_kept() {
    let dir = TestDir::new("rmsdk-repair-rollups");
    let mut store = store_in(dir.path());
    start(&mut store);
    let tctl = store.rmsdk[0].1;
    let min_of = |w: &Writer, id: SeriesId, level: Level, day: i64| {
        let stored =
            crate::rollup::load(w.connection(), id, level, ts(day), ts(day + DAY)).expect("load");
        stored
            .days
            .iter()
            .flat_map(|(_, r)| r.rows.iter().filter(|row| row.count > 0).map(|row| row.min))
            .min()
    };
    assert_eq!(
        min_of(&store.w, tctl, Level::L1, BASE),
        Some(0),
        "the zeros reached the rollups"
    );
    assert_eq!(min_of(&store.w, tctl, Level::L2, BASE), Some(0));
    let before = rollups(&store.w);
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done { done, .. }) = seen.last() else {
        panic!("{seen:?}");
    };
    // Day 0 is rolled up: the rollups of its ten changed series are written again (the SoC voltage's for the record
    // with a Tctl of 0, refused since item 304); day 1 is not rolled up yet.
    assert_eq!((done.rollups, done.rollups_kept), (10, 0));
    for level in [Level::L1, Level::L2] {
        // Tctl 45 °C at 0.125 °C per LSB.
        assert_eq!(min_of(&store.w, tctl, level, BASE), Some(360), "{level:?}");
    }
    let after = rollups(&store.w);
    let rmsdk: Vec<i64> = store.rmsdk.iter().map(|(_, id)| i64::from(id.0)).collect();
    for (key, blob) in &before {
        if !rmsdk.contains(&key.1) {
            assert_eq!(
                after.get(key),
                Some(blob),
                "rollup {key:?} of another series"
            );
        }
    }
    // Day 1 is rolled up later from the flagged samples.
    store
        .w
        .run_daily(ts(BASE + 2 * DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    assert_eq!(min_of(&store.w, tctl, Level::L1, BASE + DAY), Some(360));
    let ppt_limit = store.rmsdk[2].1;
    let low = min_of(&store.w, ppt_limit, Level::L2, BASE + DAY);
    assert_eq!(
        low,
        Some(2_000),
        "the PPT limit of 0.2 W of #152 left the hour rollups"
    );
}

#[test]
fn the_done_mark_records_the_counts_and_stops_the_repair() {
    let dir = TestDir::new("rmsdk-repair-mark");
    let mut store = store_in(dir.path());
    start(&mut store);
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done { cover, done, .. }) = seen.last().cloned() else {
        panic!("{seen:?}");
    };
    let conn = store.w.connection();
    let mark = |k: &str| jobs::mark(conn, k).expect("mark").map(Timestamp::micros);
    assert_eq!(mark(&done_key()), cover.map(Timestamp::micros));
    assert_eq!(mark(&key("cover")), cover.map(Timestamp::micros));
    assert_eq!(mark(&key("refused")), Some(done.refused() as i64));
    assert_eq!(mark(&key("flagged")), Some(done.samples as i64));
    assert_eq!(mark(&key("first")), done.first.map(Timestamp::micros));
    assert_eq!(mark(&key("last")), done.last.map(Timestamp::micros));
    assert_eq!(done_key(), format!("repair/rmsdk/v{}", rmsdk::VERSION));
    // A new writer does not repair again.
    let path = dir.join("perfy.db");
    drop(store);
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    crate::testutil::no_flush(&w);
    assert!(!pending(w.connection()).expect("pending"));
    w.continue_repair(now(), Duration::MAX).expect("pass");
    assert_eq!(w.repair_progress(), None);
}

/// The count and newest row id of the chunk rows of each series and UTC day: what a reader that keeps what it
/// computed from the sealed rows of a day checks them by.
fn row_identities(w: &Writer) -> BTreeMap<(i64, i64), (i64, i64)> {
    let mut st = w
        .connection()
        .prepare("SELECT series, block_start, id FROM raw_chunk")
        .expect("prepare");
    let rows: Vec<(i64, i64, i64)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    let mut out: BTreeMap<(i64, i64), (i64, i64)> = BTreeMap::new();
    for (series, start, id) in rows {
        let entry = out
            .entry((series, day_start(ts(start)).micros()))
            .or_insert((0, 0));
        *entry = (entry.0 + 1, entry.1.max(id));
    }
    out
}

/// Item 301 review F2: a reader may keep what it computed from the sealed rows of a day and check those rows by their
/// count and newest id per series and day. A chunk the repair rewrites takes a new row id above every other, so the
/// identity of each series-day it rewrote changes (its count does not), and that of every other series-day stays.
#[test]
fn a_repaired_chunk_takes_a_new_row_id() {
    let dir = TestDir::new("rmsdk-repair-row-ids");
    let mut store = store_in(dir.path());
    start(&mut store);
    let (blobs, identities) = (chunks(&store.w), row_identities(&store.w));
    let newest = identities.values().map(|(_, id)| *id).max().unwrap_or(0);
    passes(&mut store.w, 8);
    let rewritten: BTreeSet<(i64, i64)> = chunks(&store.w)
        .into_iter()
        .filter(|(key, blob)| blobs.get(key) != Some(blob))
        .map(|((series, start), _)| (series, day_start(ts(start)).micros()))
        .collect();
    assert_eq!(
        rewritten.len(),
        10 + 9,
        "day 0 of ten series (item 304) and day 1 of nine"
    );
    let after = row_identities(&store.w);
    assert_eq!(after.len(), identities.len());
    for (key, (count, id)) in &identities {
        let (count_after, id_after) = after.get(key).copied().unwrap_or_default();
        if rewritten.contains(key) {
            assert_eq!(count_after, *count, "{key:?}");
            assert!(id_after > newest, "{key:?}: {id_after} after {newest}");
        } else {
            assert_eq!((count_after, id_after), (*count, *id), "{key:?}");
        }
    }
}

/// Item 301 review F2 (BC-2986), with the readers' cache of the sealed part of the days computed from raw samples
/// (item 258, `sealed_days`): a day cached before a repair pass reads the flagged values after it. Day 1 has no stored
/// rollups, so a query computes it from its sealed blocks, and a view opened on the same shared open block keeps that
/// part, checked by the count and newest id of the day's rows. Before the repair its Tctl minimum is the 0 °C of the
/// records of #152; after it, a view with the cache answers as a view without it, with no 0: the rewritten chunks took
/// new row ids, so the cached day is computed again. With the rewrite in place under the same ids, the cached day kept
/// the refused values until the group's next seal.
#[test]
fn a_day_cached_before_the_repair_reads_the_flagged_values_after_it() {
    use crate::shared_open::SharedOpenBlock;
    use crate::view::StoreView;
    use std::sync::Arc;
    let dir = TestDir::new("rmsdk-repair-cache");
    let mut store = store_in(dir.path());
    start(&mut store);
    let path = dir.path().join("perfy.db");
    let tctl = store.rmsdk[0].1;
    let query = |view: &StoreView| {
        view.query_series(tctl, ts(BASE + DAY), ts(BASE + DAY + 21 * HOUR), 40)
            .expect("query")
    };
    let lowest = |r: &crate::query::QueryResult| {
        r.columns
            .iter()
            .map(|c| c.min)
            .fold(f64::INFINITY, f64::min)
    };
    let shared = Arc::new(SharedOpenBlock::new());
    let before = query(&StoreView::open_shared(&path, &shared).expect("view"));
    assert_eq!(
        lowest(&before),
        0.0,
        "the records of #152 before the repair"
    );
    let computed = shared.sealed_day_stats().misses;
    assert!(computed > 0, "day 1 is computed from its sealed blocks");
    let seen = passes(&mut store.w, 8);
    assert!(
        matches!(seen.last(), Some(Progress::Done { .. })),
        "{seen:?}"
    );
    let cached = query(&StoreView::open_shared(&path, &shared).expect("view"));
    let plain = query(&StoreView::open(&path).expect("view"));
    assert_eq!(
        cached, plain,
        "the view with the cache answers as one without it"
    );
    assert!(lowest(&cached) >= 45.0, "{}", lowest(&cached));
    assert!(
        shared.sealed_day_stats().misses > computed,
        "the cached day is computed again"
    );
}

/// A repair that ran to its last day but not to its done mark (a kill between the two) runs again at the next start
/// and changes nothing.
#[test]
fn a_second_run_changes_nothing() {
    let dir = TestDir::new("rmsdk-repair-twice");
    let mut store = store_in(dir.path());
    start(&mut store);
    passes(&mut store.w, 8);
    let done = (chunks(&store.w), rollups(&store.w));
    store
        .w
        .connection()
        .execute("DELETE FROM job_state WHERE name = ?1", [done_key()])
        .expect("delete");
    let path = dir.join("perfy.db");
    drop(store);
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    crate::testutil::no_flush(&w);
    let seen = passes(&mut w, 8);
    let Some(Progress::Done {
        plan, done: again, ..
    }) = seen.last()
    else {
        panic!("{seen:?}");
    };
    assert_eq!(
        (plan.samples, again.samples),
        (0, 0),
        "nothing left to flag"
    );
    assert!(plan.refused() > 0, "the refused records are still counted");
    assert_eq!((chunks(&w), rollups(&w)), done);
    assert!(!pending(w.connection()).expect("pending"));
}

#[test]
fn the_repair_waits_until_the_ticks_before_its_cover_are_sealed() {
    let dir = TestDir::new("rmsdk-repair-wait");
    let mut store = store_in(dir.path());
    let before = chunks(&store.w);
    store.w.continue_repair(now(), Duration::MAX).expect("pass");
    let cover = ts(COVER);
    assert_eq!(store.w.repair_progress(), Some(Progress::Waiting { cover }));
    store.w.continue_repair(now(), Duration::MAX).expect("pass");
    assert_eq!(store.w.repair_progress(), Some(Progress::Waiting { cover }));
    assert_eq!(chunks(&store.w), before);
    seal_day_1(&mut store);
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done {
        cover: Some(c),
        done,
        ..
    }) = seen.last()
    else {
        panic!("{seen:?}");
    };
    assert_eq!(*c, cover, "the cover set at the first pass is kept");
    assert_eq!(done.unfilled, 60 + 6 + 6, "with the 6 records of #152");
}

/// Item 301 integration (BC-91): while the writer's commits fail (here SQLITE_READONLY, as `writer_fail_tests`
/// simulates an I/O error), the repair does nothing: its own transactions would meet the same error, and the writer
/// retries its commits with a back-off. Once a commit succeeds again, the next pass carries the repair on. Before,
/// only a full disk held it back: the first pass met the error and stopped the repair until the next start.
#[test]
fn the_repair_waits_while_commits_fail() {
    let dir = TestDir::new("rmsdk-repair-failing");
    let mut store = store_in(dir.path());
    let read_only = |w: &Writer, on: bool| {
        w.connection()
            .pragma_update(None, "query_only", on)
            .expect("query_only");
    };
    read_only(&store.w, true);
    assert!(
        store.w.stage().is_err(),
        "the pending samples are not committed"
    );
    assert!(store.w.commit_failure().is_some(), "commits are failing");
    store.w.continue_repair(now(), Duration::MAX).expect("pass");
    assert_eq!(
        store.w.repair_progress(),
        None,
        "no pass while commits fail"
    );
    read_only(&store.w, false);
    store.w.stage().expect("stage");
    assert!(store.w.commit_failure().is_none(), "the episode is over");
    store.w.continue_repair(now(), Duration::MAX).expect("pass");
    assert_eq!(
        store.w.repair_progress(),
        Some(Progress::Waiting { cover: ts(COVER) })
    );
}

/// A record of readings with a Tctl of 0, a field the fixture reports: the judgement refuses it, and every value lies
/// inside its store range, so the writer flags none (an EDC limit above its ceiling, which this record held before
/// item 309, is outside the store's range since ING-08 and flagged as written). After the cover it stands for a
/// record the repair leaves to the broker (the broker of this build refuses it as it reads it; one of a later
/// judgement may store what this one refuses), so the repair must leave it as it is.
fn refused_in_range(t: i64) -> Rec {
    with(good(t), &[(0, Some(0.0))])
}

/// Every `rmsdk` series holds samples in `[from, to)`, none of them flagged.
fn unflagged(w: &Writer, rmsdk: &[(String, SeriesId)], from: i64, to: i64) {
    for (m, id) in rmsdk {
        let read = read_series(w.connection(), None, *id, ts(from), ts(to)).expect("read");
        assert!(!read.points.is_empty(), "{m}");
        assert!(
            read.points
                .iter()
                .all(|p| !p.flags.contains(SampleFlags::IMPLAUSIBLE)),
            "{m}"
        );
    }
}

/// Item 301 review F3: the new build's records land in the block of the cover (day 1 20:00 to 24:00, theirs from
/// 21:00): the block is judged up to the cover, and the records after it, the broker's, are neither counted nor
/// flagged.
#[test]
fn the_records_after_the_cover_in_its_block_are_not_judged() {
    let dir = TestDir::new("rmsdk-repair-cover-block");
    let mut store = store_in(dir.path());
    store.w.continue_repair(now(), Duration::MAX).expect("pass");
    write(
        &mut store,
        BASE + DAY + 21 * HOUR,
        BASE + DAY + 22 * HOUR,
        refused_in_range,
    );
    seal_day_1(&mut store);
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done { plan, done, .. }) = seen.last() else {
        panic!("{seen:?}");
    };
    let (refused, dropped, samples) = oracle(BASE, COVER);
    assert_eq!(by_reason(plan), refused);
    assert_eq!((plan.dropped, done.samples), (dropped, samples));
    assert!(done.last.is_some_and(|t| t < ts(COVER)), "{done:?}");
    unflagged(&store.w, &store.rmsdk, COVER, BASE + DAY + 22 * HOUR);
}

/// Item 301 review F3: a day that the daily job compacted before the repair read it is one block holding the records
/// of both sides of the cover; only those before it are judged, and the day's rollups are written again. The block
/// is built as the compaction leaves it (one day block of the group; this fixture's 4 h blocks are kept by the
/// daily job, a day block of their data not being smaller): the records of the build before to 10:00, with the
/// cover its successor set there, then the new build's, ten minutes of them with a Tctl of 0 the judgement
/// refuses.
#[test]
fn a_day_compacted_before_the_repair_is_judged_up_to_the_cover() {
    let dir = TestDir::new("rmsdk-repair-cover-day");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let (rmsdk, _) = register(&mut w);
    let cover = BASE + 10 * HOUR - STEP + 1;
    let records = |t: i64| {
        if t < cover {
            record(t)
        } else if (BASE + 12 * HOUR..BASE + 12 * HOUR + 10 * 60 * SECOND).contains(&t) {
            refused_in_range(t)
        } else {
            good(t)
        }
    };
    let ticks: Vec<Timestamp> = (0..DAY / STEP).map(|k| ts(BASE + k * STEP)).collect();
    let mut columns = crate::open_block::Columns::new();
    for (i, (m, id)) in rmsdk.iter().enumerate() {
        let res = desc(m, EntityKey::cpu_package(0), SOURCE)
            .expect("d")
            .resolution;
        let column = ticks
            .iter()
            .map(|t| {
                let (value, flags) = records(t.micros())[i]
                    .map_or((None, SampleFlags::NONE), |v| {
                        plausibility(plausible_range(m), v)
                    });
                crate::open_block::quantize_sample(res, value, flags)
            })
            .collect();
        columns.insert(*id, column);
    }
    let block = crate::seal::encode_block(GROUP, ts(BASE), &ticks, &columns).expect("encode");
    let conn = w.connection();
    crate::seal::insert_block(conn, &block).expect("insert");
    jobs::set_mark(conn, &crate::seal::sealed_until_key(GROUP), ts(BASE + DAY)).expect("mark");
    jobs::set_mark(conn, &key("cover"), ts(cover)).expect("cover");
    for (_, id) in &rmsdk {
        conn.execute(
            "UPDATE series SET first_ts = ?2, last_ts = ?3 WHERE id = ?1",
            (i64::from(id.0), BASE, BASE + DAY - STEP),
        )
        .expect("span");
    }
    let path = dir.join("perfy.db");
    drop(w);
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    crate::testutil::no_flush(&w);
    w.run_daily(ts(BASE + DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    let seen = passes(&mut w, 8);
    let Some(Progress::Done { plan, done, .. }) = seen.last() else {
        panic!("{seen:?}");
    };
    let (refused, dropped, samples) = oracle(BASE, cover);
    assert_eq!(by_reason(plan), refused);
    assert_eq!((plan.dropped, done.samples), (dropped, samples));
    // The ten series of the day: the SoC voltage's for the record with a Tctl of 0 (item 304).
    assert_eq!((done.rollups, done.rollups_kept), (10, 0));
    unflagged(&w, &rmsdk, cover, BASE + DAY);
}

/// Item 301 review L1: the guard holds a plan whose refused records are more than a quarter of the judged ones, or
/// more than half of them on more than three group-days; a quarter, and three such days, are applied.
#[test]
fn the_guard_holds_past_a_quarter_of_the_records_or_past_half_on_more_than_three_days() {
    let plan = |judged: u64, refused: u64, days_over_half: u64| Counts {
        judged,
        out_of_range: refused,
        days_over_half,
        ..Counts::default()
    };
    assert!(
        !held(&plan(400, 100, HELD_DAYS)),
        "a quarter, three days over half"
    );
    assert!(held(&plan(400, 101, 0)), "past a quarter");
    assert!(held(&plan(1_000_000, 10, HELD_DAYS + 1)), "four days");
    assert!(!held(&plan(0, 0, 0)), "nothing judged");
    assert!(held(&plan(0, 1, 0)), "refused records and none judged");
}

/// A store of one UTC day per item of `days`, the first two hours of each day (720 records, one every [`STEP`]): the
/// first `days[d]` records of day `d` from `refused`, the others readings; every block sealed, the days rolled up.
fn shaped(dir: &Path, days: &[i64], refused: fn(i64) -> Rec) -> Store {
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir, policy);
    no_flush(&w);
    let (rmsdk, pawnio) = register(&mut w);
    let others = series.get(&GROUP).cloned().unwrap_or_default();
    let mut store = Store {
        w,
        rmsdk,
        pawnio,
        others,
    };
    for (d, count) in days.iter().enumerate() {
        let start = BASE + d as i64 * DAY;
        let count = *count;
        write(&mut store, start, start + 2 * HOUR, |t| {
            if (t - start) / STEP < count {
                refused(t)
            } else {
                good(t)
            }
        });
    }
    let end = BASE + days.len() as i64 * DAY;
    store.w.seal_due(ts(end)).expect("seal");
    store
        .w
        .run_daily(ts(end + HOUR), &JobPolicy::default())
        .expect("daily");
    store
}

/// A record of readings with a SoC voltage of 0.45 V, under the store's floor of 0.5 V (DEC-181): a machine whose SoC
/// runs that low would have every record refused.
fn soc_045(t: i64) -> Rec {
    with(good(t), &[(9, Some(0.45))])
}

/// Item 301 review L1: a store whose every record holds a SoC voltage of 0.45 V is held, not applied: the dry run
/// refuses every record, so the repair writes the held mark with its counts and no done mark, changes no chunk and no
/// rollup, says so in its progress (logged at Warn), and does not run again at the next start.
#[test]
fn a_store_whose_every_record_holds_a_soc_voltage_of_0_45_v_is_held() {
    let dir = TestDir::new("rmsdk-repair-held");
    let mut store = shaped(dir.path(), &[720, 720], soc_045);
    let before = (chunks(&store.w), rollups(&store.w));
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Held { plan, .. }) = seen.last() else {
        panic!("held: {seen:?}");
    };
    assert_eq!(
        (plan.judged, plan.out_of_range, plan.days_over_half),
        (1_440, 1_440, 2)
    );
    assert_eq!((chunks(&store.w), rollups(&store.w)), before);
    let conn = store.w.connection();
    assert!(jobs::mark(conn, &done_key()).expect("mark").is_none());
    assert!(jobs::mark(conn, &key("held")).expect("mark").is_some());
    assert_eq!(
        jobs::mark(conn, &key("held/refused")).expect("mark"),
        Some(Timestamp::from_micros(1_440))
    );
    assert!(!pending(conn).expect("pending"), "held: not again");
    drop(store);
    let mut again = Writer::resume(
        db::open(&dir.join("perfy.db"), Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    crate::testutil::no_flush(&again);
    again.continue_repair(now(), Duration::MAX).expect("pass");
    assert_eq!(again.repair_progress(), None, "no repair at the next start");
}

/// Integration security review I3 (BC-803): a kill during the apply, then raw retention of the older, clean days,
/// raises the refused share of the next start's dry run past the guard's quarter (1 360 of 5 760 records, 24 %, then of
/// 2 880, 47 %). The guard's decision to apply is kept from the first dry run: the next start applies what is left and
/// writes the done mark. Before, it held the partly repaired store under a held mark that says nothing was changed.
#[test]
fn a_dry_run_again_after_a_kill_during_the_apply_keeps_the_decision_to_apply() {
    let dir = TestDir::new("rmsdk-repair-planned");
    let mut store = shaped(dir.path(), &[0, 0, 0, 0, 0, 0, 680, 680], zeros);
    store
        .w
        .continue_repair(now(), Duration::MAX)
        .expect("dry run");
    let Some(Progress::Planned { plan, .. }) = store.w.repair_progress() else {
        panic!("{:?}", store.w.repair_progress());
    };
    assert_eq!((plan.judged, plan.refused()), (5_760, 1_360));
    assert!(!held(&plan));
    // One day applied (a pass of no budget applies one), then a kill.
    store
        .w
        .continue_repair(now(), Duration::ZERO)
        .expect("apply");
    drop(store);
    let conn = db::open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    assert!(
        jobs::mark(&conn, &done_key()).expect("mark").is_none(),
        "killed"
    );
    for table in ["raw_chunk", "raw_ticks"] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE block_start < ?1"),
            [BASE + 4 * DAY],
        )
        .expect("retention");
    }
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    crate::testutil::no_flush(&w);
    let seen = passes(&mut w, 8);
    let Some(Progress::Done { plan, done, .. }) = seen.last() else {
        panic!("{seen:?}");
    };
    assert_eq!((plan.judged, plan.refused()), (2_880, 1_360));
    assert!(held(plan), "past the guard on its own");
    assert_eq!(done.refused(), 680, "the day the kill left");
    let conn = w.connection();
    assert!(jobs::mark(conn, &done_key()).expect("mark").is_some());
    assert!(jobs::mark(conn, &key("held")).expect("mark").is_none());
}

/// Item 301 review L1: a store shaped like the development PC's is applied. Its stored records of 2026-10-17 to
/// 2026-11-16 (item 301's dry run on their exports): 19 days with data, 15 of them without a refused record; one day
/// with nearly all its records refused (#152), two with somewhat less than half, one with about a fifth; in all a few
/// percent. Here: 19 days of 720 records, the same shares on the same kinds of days.
#[test]
fn a_store_shaped_like_the_development_pcs_is_applied() {
    let dir = TestDir::new("rmsdk-repair-applied");
    let days = [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 681, 0, 295, 321, 158, 0, 0, 0, 0,
    ];
    let mut store = shaped(dir.path(), &days, zeros);
    let seen = passes(&mut store.w, 16);
    let Some(Progress::Done { plan, done, .. }) = seen.last() else {
        panic!("applied: {seen:?}");
    };
    assert_eq!(
        (plan.judged, plan.refused(), plan.days_over_half),
        (19 * 720, 681 + 295 + 321 + 158, 1)
    );
    assert!(!held(plan));
    assert_eq!(
        done.refused(),
        plan.refused(),
        "every refused record flagged"
    );
    assert!(
        jobs::mark(store.w.connection(), &done_key())
            .expect("mark")
            .is_some()
    );
}

#[test]
fn a_store_without_rmsdk_samples_is_done_at_the_first_pass() {
    let dir = TestDir::new("rmsdk-repair-empty");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    register(&mut w);
    w.continue_repair(now(), Duration::MAX).expect("pass");
    assert_eq!(
        w.repair_progress(),
        Some(Progress::Done {
            cover: None,
            plan: Counts::default(),
            done: Counts::default(),
            peak_bytes: 0
        })
    );
    assert!(!pending(w.connection()).expect("pending"));
}

/// Item 301 review I4: a stage that judges records without a cover judges nothing (it would judge the broker's
/// records too): the pass fails with `NoCover`, so the writer stops the repair until the next start, and no chunk,
/// rollup or mark changes. The first stage always sets the cover, so the repair here is put in that state. Before,
/// the stage fell back to a cover after every record and judged them all.
#[test]
fn a_missing_cover_judges_nothing() {
    let dir = TestDir::new("rmsdk-repair-no-cover");
    let mut store = store_in(dir.path());
    seal_day_1(&mut store);
    let before = (chunks(&store.w), rollups(&store.w));
    let conn = store.w.connection();
    for stage in [
        Stage::Wait,
        Stage::Plan {
            at: 0,
            plan: Counts::default(),
        },
    ] {
        let mut repair = Repair {
            stage,
            targets: targets(conn).expect("targets"),
            ..Repair::new()
        };
        let pass = repair.pass(conn, now(), Duration::MAX, |_| None);
        assert!(matches!(pass, Err(RepairError::NoCover)), "{pass:?}");
        assert_eq!(repair.progress(), None);
    }
    assert_eq!((chunks(&store.w), rollups(&store.w)), before);
    assert!(pending(store.w.connection()).expect("pending"), "no mark");
}

/// Item 301 review I5: the cover is at most the writer's clock plus 1 µs. A stored `last_ts` after the clock (a
/// damaged or future one, or a clock set back) set the cover after it, which would cover the broker's records to come
/// or keep the repair waiting for the seal of ticks that never come; the first pass now caps it, says so
/// (`Progress::Capped`, logged at Warn) and keeps the capped cover, and the repair goes on from there. The clock lies
/// after every stored tick, so only the `last_ts` is after it (a clock behind stored records keeps no cover:
/// `a_clock_behind_the_stored_records_keeps_no_cover_until_it_passes_them`).
#[test]
fn the_cover_is_capped_at_the_writers_clock() {
    let dir = TestDir::new("rmsdk-repair-capped");
    let mut store = store_in(dir.path());
    let future = ts(BASE + 300 * DAY);
    store
        .w
        .connection()
        .execute(
            "UPDATE series SET last_ts = ?1 WHERE id = ?2",
            (future.micros(), i64::from(store.rmsdk[0].1.0)),
        )
        .expect("future last_ts");
    // After day 1's records, the last of them in the open block.
    let clock = ts(BASE + DAY + 22 * HOUR);
    let cover = ts(clock.micros() + 1);
    store.w.continue_repair(clock, Duration::MAX).expect("pass");
    assert_eq!(
        store.w.repair_progress(),
        Some(Progress::Capped {
            cover,
            latest: future
        })
    );
    assert_eq!(
        jobs::mark(store.w.connection(), &key("cover")).expect("mark"),
        Some(cover)
    );
    // The new build's first frame seals day 1; the records before the capped cover are judged as with the uncapped
    // one: none lies between them.
    seal_day_1(&mut store);
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done {
        cover: Some(done_cover),
        done,
        ..
    }) = seen.last()
    else {
        panic!("{seen:?}");
    };
    assert_eq!(*done_cover, cover);
    assert_eq!(done.refused(), 66 + 6 + 1 + 1 + 1);
}

/// Integration security review I2 (BC-124): a first pass whose clock is behind the stored records (the service started
/// before the clock was set, or with a dead RTC battery) judges nothing, keeps no cover and says so
/// (`Progress::ClockBehind`, logged at Warn), pass after pass; once the clock lies after them, the next pass covers
/// them as at a start, and the repair flags what it would have flagged then. Before, the cover was capped at that clock
/// and kept, the dry run found no block before it, and the done mark ended this version's repair for good.
#[test]
fn a_clock_behind_the_stored_records_keeps_no_cover_until_it_passes_them() {
    let dir = TestDir::new("rmsdk-repair-clock-behind");
    let mut store = store_in(dir.path());
    let before = (chunks(&store.w), rollups(&store.w));
    let behind = ts(BASE - DAY);
    for _ in 0..2 {
        store
            .w
            .continue_repair(behind, Duration::MAX)
            .expect("pass");
        assert_eq!(
            store.w.repair_progress(),
            Some(Progress::ClockBehind {
                latest: ts(COVER - 1)
            })
        );
    }
    let conn = store.w.connection();
    assert_eq!(jobs::mark(conn, &key("cover")).expect("mark"), None);
    assert!(pending(conn).expect("pending"), "no done mark");
    assert_eq!((chunks(&store.w), rollups(&store.w)), before);
    // The clock is set: the first pass after it sets the cover after the stored records and waits for their seal.
    start(&mut store);
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done {
        cover: Some(cover),
        done,
        ..
    }) = seen.last()
    else {
        panic!("{seen:?}");
    };
    assert_eq!(*cover, ts(COVER));
    assert_eq!(done.refused(), 66 + 6 + 1 + 1 + 1);
}

/// Integration follow-up review SR-04 (BC-124): a clock inside the last sealed block, behind records sealed in it (the
/// newest ticks sealed before a stop, nothing in the open block), is behind records actually stored: a pass keeps no
/// cover (`Progress::ClockBehind`) while the group's sealed-until mark lies after the clock, the bound the writer refuses
/// frames before; once the clock passes it, the repair covers and judges every stored record, the records of zeros of
/// day 1 at 20:30, after the earlier clock, among them. Before, only a sealed block that starts after the clock counted:
/// the pass capped the cover at the clock, and the done mark ended this version's repair without judging the records
/// after it.
#[test]
fn a_clock_inside_the_last_sealed_block_keeps_no_cover_until_it_passes_the_seal() {
    let dir = TestDir::new("rmsdk-repair-clock-in-seal");
    let mut store = store_in(dir.path());
    // Day 1's last block sealed with nothing after it: its records from 20:00 to 20:59:50, zeros at 20:30.
    store.w.seal_due(ts(BASE + 2 * DAY)).expect("seal");
    let behind = ts(BASE + DAY + 20 * HOUR + 15 * 60 * SECOND);
    store
        .w
        .continue_repair(behind, Duration::MAX)
        .expect("pass");
    assert_eq!(
        store.w.repair_progress(),
        Some(Progress::ClockBehind {
            latest: ts(COVER - 1)
        })
    );
    assert_eq!(
        jobs::mark(store.w.connection(), &key("cover")).expect("mark"),
        None
    );
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done {
        cover: Some(cover),
        done,
        ..
    }) = seen.last()
    else {
        panic!("{seen:?}");
    };
    assert_eq!(*cover, ts(COVER));
    assert_eq!(done.refused(), 66 + 6 + 1 + 1 + 1);
}

/// Item 301 review I6: a real SQLITE_FULL inside a day's apply (`PRAGMA max_page_count` at the database's size, the
/// free pages released first) rolls the day back: no chunk or rollup changes, no done mark, and the repair stays at
/// the same day for the next pass instead of stopping (the writer itself is not failing: its commits still fit). Once
/// the limit is raised, the repair ends and flags what the dry run planned. Before, only synthetic errors tested the
/// classification.
#[test]
fn a_full_disk_during_a_days_apply_leaves_the_day_for_a_later_pass() {
    let dir = TestDir::new("rmsdk-repair-full");
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let (rmsdk, pawnio) = register(&mut w);
    let others = series.get(&GROUP).cloned().unwrap_or_default();
    let mut store = Store {
        w,
        rmsdk,
        pawnio,
        others,
    };
    // One record in five refused, spread over the day (a fifth, under the guard's quarter): the flags of every chunk
    // break into short runs, so the rewritten blobs need more pages than the day's own.
    write(&mut store, BASE, BASE + DAY, |t| {
        if (t - BASE) / STEP % 5 == 0 {
            zeros(t)
        } else {
            good(t)
        }
    });
    store
        .w
        .run_daily(ts(BASE + DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    store.w.continue_repair(now(), Duration::MAX).expect("pass");
    let Some(Progress::Planned { cover, plan }) = store.w.repair_progress() else {
        panic!("planned: {:?}", store.w.repair_progress());
    };
    let before = (chunks(&store.w), rollups(&store.w));
    let conn = store.w.connection();
    conn.execute_batch("PRAGMA incremental_vacuum;")
        .expect("free pages released");
    let pages: i64 = conn
        .pragma_query_value(None, "page_count", |r| r.get(0))
        .expect("page_count");
    conn.pragma_update(None, "max_page_count", pages)
        .expect("max_page_count");
    for _ in 0..2 {
        store
            .w
            .continue_repair(now(), Duration::MAX)
            .expect("a full disk is no failure");
        assert_eq!(
            store.w.repair_progress(),
            Some(Progress::Planned { cover, plan }),
            "the same day waits"
        );
        assert_eq!((chunks(&store.w), rollups(&store.w)), before, "rolled back");
        assert!(pending(store.w.connection()).expect("pending"));
        assert!(
            store.w.commit_failure().is_none(),
            "the writer is not failing"
        );
    }
    store
        .w
        .connection()
        .pragma_update(None, "max_page_count", 1_073_741_823_i64)
        .expect("max_page_count");
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done { done, .. }) = seen.last() else {
        panic!("{seen:?}");
    };
    assert_eq!(
        done.samples, plan.samples,
        "every planned sample flagged once"
    );
    assert!(!pending(store.w.connection()).expect("pending"));
}

/// Only sealed chunks of the source `rmsdk` with a stored field are targets: another source's Tctl, an unknown
/// `rmsdk` metric and a series of another entity or group are not judged as one record.
#[test]
fn the_targets_are_the_rmsdk_series_of_a_group_and_entity() {
    let dir = TestDir::new("rmsdk-repair-targets");
    let mut store = store_in(dir.path());
    let entity = EntityKey::cpu_package(1);
    let d = desc("cpu.tctl", entity, SOURCE).expect("d");
    let other = store
        .w
        .register_series(&d, GROUP, ts(BASE))
        .expect("series");
    let mut odd = desc("cpu.ppt", EntityKey::cpu_package(0), SOURCE).expect("d");
    odd.key.metric = perfy_model::identity::MetricName::new("cpu.ppt.extra").expect("name");
    store
        .w
        .register_series(&odd, GROUP, ts(BASE))
        .expect("series");
    let found = targets(store.w.connection()).expect("targets");
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].series.len(), 10);
    assert_eq!(
        found[1]
            .series
            .iter()
            .map(|(id, ..)| *id)
            .collect::<Vec<_>>(),
        [other]
    );
    assert!(found.iter().all(|t| t.group == GROUP));
}

/// AGENTS.md §15: a chunk that does not decode skips its day (counted), never a panic; the other days are repaired.
#[test]
fn a_day_with_a_row_that_does_not_decode_is_skipped_and_the_others_repaired() {
    let dir = TestDir::new("rmsdk-repair-corrupt");
    let mut store = store_in(dir.path());
    start(&mut store);
    let ppt = store.rmsdk[1].1;
    store
        .w
        .connection()
        .execute(
            "UPDATE raw_chunk SET data = x'50460200ff' WHERE series = ?1 AND block_start = ?2",
            (i64::from(ppt.0), BASE),
        )
        .expect("corrupt");
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done { plan, done, .. }) = seen.last() else {
        panic!("{seen:?}");
    };
    assert_eq!((plan.corrupt_days, plan.days), (1, 1));
    assert_eq!(done.days, 1);
    assert_eq!(
        done.unfilled,
        6 + 6,
        "day 1 repaired: the records of #152 and of zeros"
    );
    let conn = store.w.connection();
    let tctl = read_series(
        conn,
        None,
        store.rmsdk[0].1,
        ts(BASE + HOUR),
        ts(BASE + HOUR + STEP),
    )
    .expect("read");
    assert!(
        tctl.points
            .iter()
            .all(|p| !p.flags.contains(SampleFlags::IMPLAUSIBLE)),
        "day 0 left as it was"
    );
}

/// Absurd values are judged, never a panic: a clamped huge value, a negative one and a record missing most fields.
#[test]
fn absurd_and_absent_values_are_judged_without_a_panic() {
    let dir = TestDir::new("rmsdk-repair-absurd");
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    let (mut w, _) = fixture(dir.path(), policy);
    no_flush(&w);
    let (rmsdk, pawnio) = register(&mut w);
    let mut store = Store {
        w,
        rmsdk,
        pawnio,
        others: Vec::new(),
    };
    // One record in ten of each kind, so that the refused ones stay under the guard's quarter (review L1).
    let absurd = |t: i64| match (t - BASE) / STEP % 10 {
        0 => with(good(t), &[(0, Some(1e300))]),
        1 => with(good(t), &[(1, Some(-5.0))]),
        2 => [
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(1.1),
            None,
        ],
        3 => [None; 10],
        _ => good(t),
    };
    write(&mut store, BASE, BASE + 4 * HOUR, absurd);
    // The first pass sets the cover after 03:59:50; the frame at 04:00 seals the block before it.
    store.w.continue_repair(now(), Duration::MAX).expect("pass");
    write(&mut store, BASE + 4 * HOUR, BASE + 4 * HOUR + STEP, good);
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done { done, .. }) = seen.last() else {
        panic!("{seen:?}");
    };
    // Every tenth record clamped (Tctl beyond the quantum range, flagged CLAMPED and IMPLAUSIBLE when stored) and
    // every tenth with a negative PPT: refused out of range.
    assert_eq!(done.out_of_range, 2 * 1440 / 10);
    assert_eq!(done.unfilled + done.low_limit + done.high_limit, 0);
}

/// Item 301 review F6: the bytes a block takes count what its judgement holds (its ticks, its blobs, the values and
/// flags of its series, one decoded chunk and the samples to flag), and the samples to flag take one bit each. A day
/// block of 86 400 ticks and the ten series, every record refused: 8 bytes per sample to flag would be 6.9 MB.
#[test]
fn the_bytes_of_a_block_count_what_it_holds() {
    let n = 86_400usize;
    let zero = ChunkSample {
        value: Some(0),
        flags: SampleFlags::NONE,
    };
    let blob = encode_chunk(&vec![zero; n]).expect("encode");
    let series: Vec<(SeriesId, Field, Resolution)> = GOOD
        .iter()
        .enumerate()
        .map(|(i, (m, _))| {
            let res = desc(m, EntityKey::cpu_package(0), SOURCE)
                .expect("d")
                .resolution;
            (
                SeriesId(100 + i as u32),
                Field::from_metric(m).expect("field"),
                res,
            )
        })
        .collect();
    let target = Target {
        group: GROUP,
        entity: "cpu/pkg0".to_owned(),
        series,
    };
    let block = Block {
        ticks: (0..n as i64).map(|k| ts(BASE + k * SECOND)).collect(),
        blobs: vec![Some(blob.clone()); GOOD.len()],
    };
    let mut counts = Counts::default();
    let judge = Judge {
        judge: rmsdk::judge,
        reported: Reported::NONE,
    };
    let (fix, bytes) =
        judge_block(&target, judge, &block, ts(BASE + DAY), &mut counts).expect("judged");
    assert_eq!(counts.refused(), n as u64, "every record refused");
    assert_eq!(counts.samples, (n * GOOD.len()) as u64);
    let bits = fix.bytes();
    assert!(
        bits <= GOOD.len() * (n.div_ceil(64) + 1) * 8,
        "{bits} B to flag"
    );
    let held = n * size_of::<Timestamp>()
        + GOOD.len() * blob.len()
        + GOOD.len() * n * (size_of::<f64>() + size_of::<bool>())
        + bits;
    assert!(bytes as usize >= held, "{bytes} B counted, {held} B held");
    assert!(bytes < 16 << 20, "{bytes} B");
}

/// SQLITE_FULL, as SQLite reports a full disk or database.
fn full() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL), None)
}

/// Another SQLite failure (SQLITE_IOERR).
fn io_error() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR), None)
}

/// Every way the repair's errors wrap a SQLite error.
fn wrappings(e: fn() -> rusqlite::Error) -> Vec<RepairError> {
    use crate::catalogue::CatalogueError;
    use crate::db::DbError;
    vec![
        RepairError::Sqlite(e()),
        RepairError::Catalogue(CatalogueError::Db(DbError::Sqlite(e()))),
        RepairError::Job(JobError::Sqlite(e())),
        RepairError::Job(JobError::Read(crate::reader::ReadError::Sqlite(e()))),
        RepairError::Job(JobError::Rollup(crate::rollup::StoreError::Sqlite(e()))),
        RepairError::Job(JobError::Catalogue(CatalogueError::Db(
            DbError::Sqlite(e()),
        ))),
    ]
}

/// Item 301 review F4 (BC-2987): SQLITE_FULL is a full disk however the repair's error wraps it, the INSERT of the
/// rollups written again (`JobError::Rollup`) included, so the repair waits for a later pass instead of stopping;
/// another error, of SQLite or not, stops it.
#[test]
fn a_full_disk_is_told_through_every_wrapping() {
    for e in wrappings(full) {
        assert!(e.is_disk_full(), "{e:?}");
    }
    for e in wrappings(io_error) {
        assert!(!e.is_disk_full(), "{e:?}");
    }
    for e in [
        RepairError::Job(JobError::Rollup(crate::rollup::StoreError::Rollup(
            crate::rollup::RollupError::UnknownCodec(9),
        ))),
        RepairError::Job(JobError::Read(crate::reader::ReadError::BadScale(
            SeriesId(3),
        ))),
        RepairError::Catalogue(catalogue::CatalogueError::Conflict {
            what: "unit",
            key: "cpu.tctl".to_owned(),
        }),
    ] {
        assert!(!e.is_disk_full(), "{e:?}");
    }
}

const CHILD_DB: &str = "PERFY_STORE_REPAIR_DB";
const CHILD_TEST: &str = "rmsdk_repair::tests::repair_child";

/// The child of the crash tests: runs the repair of the database named by `PERFY_STORE_REPAIR_DB` to its end.
#[test]
fn repair_child() {
    let Ok(target) = std::env::var(CHILD_DB) else {
        return; // Only the crash tests run this as their child.
    };
    let conn = db::open(Path::new(&target), Access::ReadWrite).expect("open");
    // keeps FULL: the crash tests' child writer.
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    passes(&mut w, 16);
}

/// Runs the child on `path` with the failpoint `repair.before_commit` armed at its `hit`-th hit; returns its exit code.
fn run_child(path: &Path, hit: u32) -> Option<i32> {
    std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([CHILD_TEST, "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD_DB, path)
        .env(
            crate::failpoint::ENV,
            format!("{}@{hit}", crate::failpoint::REPAIR_BEFORE_COMMIT),
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("child")
        .code()
}

fn integrity(w: &Writer) -> String {
    w.connection()
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("integrity")
}

/// A kill inside each day's transaction (failpoint `repair.before_commit` at its first and second hit) leaves a
/// consistent store with that day as it was and no done mark; the next start repairs what is left, and the end
/// state equals an uninterrupted repair's.
#[test]
fn a_kill_before_each_commit_leaves_the_day_as_it_was_and_the_next_start_ends_the_repair() {
    let reference = TestDir::new("rmsdk-repair-kill-ref");
    let mut store = store_in_with(reference.path(), true);
    start(&mut store);
    passes(&mut store.w, 8);
    let expected = (chunks(&store.w), rollups(&store.w));
    drop(store);
    for hit in [1, 2] {
        let dir = TestDir::new(&format!("rmsdk-repair-kill-{hit}"));
        let mut store = store_in_with(dir.path(), true);
        start(&mut store);
        let before = (chunks(&store.w), rollups(&store.w));
        drop(store);
        let path = dir.join("perfy.db");
        assert_eq!(run_child(&path, hit), Some(crate::failpoint::EXIT_CODE));
        let conn = db::open(&path, Access::ReadWrite).expect("open");
        // keeps FULL: the writer after the crash.
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
        assert_eq!(integrity(&w), "ok");
        assert!(
            pending(w.connection()).expect("pending"),
            "no done mark after a kill"
        );
        let now = (chunks(&w), rollups(&w));
        if hit == 1 {
            assert_eq!(now, before, "the first day's transaction never committed");
        } else {
            assert_ne!(now, before, "the first day committed");
            assert_ne!(now, expected, "the second day did not");
        }
        let seen = passes(&mut w, 8);
        assert!(
            matches!(seen.last(), Some(Progress::Done { .. })),
            "{seen:?}"
        );
        assert_eq!((chunks(&w), rollups(&w)), expected, "hit {hit}");
    }
}

/// A store of `days` days, one record every [`STEP`], with a run of 60 records of zeros at 01:00 of each day; every
/// day rolled up, nothing in the open block.
fn days_in(dir: &Path, days: i64) -> Store {
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    // keeps FULL: the store of the kill harness.
    let (mut w, series) = fixture(dir, policy);
    let (rmsdk, pawnio) = register(&mut w);
    let others = series.get(&GROUP).cloned().unwrap_or_default();
    let mut store = Store {
        w,
        rmsdk,
        pawnio,
        others,
    };
    let daily = |t: i64| {
        let in_day = (t - BASE).rem_euclid(DAY);
        if (HOUR..HOUR + 10 * 60 * SECOND).contains(&in_day) {
            zeros(t)
        } else {
            good(t)
        }
    };
    write(&mut store, BASE, BASE + days * DAY, daily);
    store
        .w
        .run_daily(ts(BASE + days * DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    store
}

/// The store's chunks and rollups by UTC day.
type Days = BTreeMap<i64, (BTreeMap<(i64, i64), Vec<u8>>, BTreeMap<(i64, i64), Vec<u8>>)>;

fn by_day(w: &Writer) -> Days {
    let mut out = Days::new();
    for ((series, start), blob) in chunks(w) {
        let day = day_start(ts(start)).micros();
        out.entry(day).or_default().0.insert((series, start), blob);
    }
    for ((level, series, day), blob) in rollups(w) {
        out.entry(day).or_default().1.insert((level, series), blob);
    }
    out
}

const STEP_CHILD_DB: &str = "PERFY_STORE_REPAIR_STEP_DB";
const STEP_CHILD_TEST: &str = "rmsdk_repair::tests::repair_step_child";

/// The child of the kill harness: runs the repair of the database named by `PERFY_STORE_REPAIR_STEP_DB` one day per
/// pass (a zero budget), printing `PASS` after each pass, until it is done.
#[test]
fn repair_step_child() {
    use std::io::Write as _;
    let Ok(target) = std::env::var(STEP_CHILD_DB) else {
        return; // Only the kill harness runs this as its child.
    };
    let conn = db::open(Path::new(&target), Access::ReadWrite).expect("open");
    // keeps FULL: the kill harness's child writer.
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    let mut out = std::io::stdout();
    for _ in 0..64 {
        w.continue_repair(now(), Duration::ZERO).expect("pass");
        let _ = writeln!(out, "PASS");
        let _ = out.flush();
        if matches!(w.repair_progress(), Some(Progress::Done { .. })) {
            break;
        }
    }
}

/// Kills a child running the repair `iterations` times at seeded random points (after a random number of passes and
/// a random spin, so that some kills land inside a day's transaction): after each kill the store is consistent and
/// each day is either repaired whole, its chunks with its rollups, or as it was; the next child goes on, from the
/// original store again once a child has ended the repair; at least `min_partial` kills leave some days repaired and
/// others not, and the end state equals an uninterrupted repair's. `PERFY_TEST_SEED` replays a run.
fn kill_harness(label: &str, iterations: usize, min_partial: usize) {
    use std::io::{BufRead, BufReader};
    let seed = std::env::var("PERFY_TEST_SEED")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0x5245_5041_4952);
    let mut rng = perfy_testkit::Rng::new(seed);
    let reference = TestDir::new(&format!("{label}-ref"));
    let mut store = days_in(reference.path(), 6);
    passes(&mut store.w, 8);
    let repaired = by_day(&store.w);
    drop(store);
    let dir = TestDir::new(label);
    let store = days_in(dir.path(), 6);
    let original = by_day(&store.w);
    drop(store);
    assert_ne!(original, repaired);
    let path = dir.join("perfy.db");
    db::checkpoint_truncate(&path).expect("checkpoint");
    let pristine = dir.join("pristine.db");
    std::fs::copy(&path, &pristine).expect("copy");
    let restore = || {
        for log in ["perfy.db-wal", "perfy.db-shm"] {
            let _ = std::fs::remove_file(dir.join(log));
        }
        std::fs::copy(&pristine, &path).expect("restore");
    };
    let (mut partial, mut restarts) = (0usize, 0usize);
    for iteration in 0..iterations {
        let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                STEP_CHILD_TEST,
                "--exact",
                "--nocapture",
                "--test-threads",
                "1",
            ])
            .env(STEP_CHILD_DB, &path)
            .env_remove(crate::failpoint::ENV)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("child");
        let stdout = child.stdout.take().expect("stdout");
        let mut lines = BufReader::new(stdout).lines();
        for _ in 0..rng.below(12) {
            if !matches!(lines.next(), Some(Ok(_))) {
                break;
            }
        }
        for _ in 0..rng.below(2_000_000) {
            std::hint::spin_loop();
        }
        let _ = child.kill();
        let _ = child.wait();
        let conn = db::open(&path, Access::ReadWrite).expect("open");
        // keeps FULL: the writer after a kill.
        let w = Writer::resume(conn, StagePolicy::default()).expect("resume");
        let fail =
            |m: String| panic!("{m} at iteration {iteration}; replay: PERFY_TEST_SEED={seed}");
        if integrity(&w) != "ok" {
            fail("integrity".to_owned());
        }
        let now = by_day(&w);
        for (day, state) in &now {
            if Some(state) != original.get(day) && Some(state) != repaired.get(day) {
                fail(format!("day {day} is neither as it was nor repaired whole"));
            }
        }
        if now.len() != repaired.len() {
            fail("a day appeared or went".to_owned());
        }
        let done = now
            .iter()
            .filter(|(day, state)| {
                repaired.get(day) == Some(state) && original.get(day) != Some(state)
            })
            .count();
        if done > 0 && done < now.len() {
            partial += 1;
        }
        let finished = !pending(w.connection()).expect("pending");
        if finished && done != now.len() {
            fail("the done mark is written before every day is repaired".to_owned());
        }
        drop(w);
        if finished {
            restarts += 1;
            restore();
        }
    }
    println!(
        "{label}: {iterations} kill(s), {partial} between two repaired days, {restarts} after the end of the repair"
    );
    assert!(
        partial >= min_partial,
        "{partial} kill(s) between two repaired days, {min_partial} expected (seed {seed})"
    );
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    // keeps FULL: the writer after the kills.
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    let seen = passes(&mut w, 8);
    assert!(
        matches!(seen.last(), Some(Progress::Done { .. }) | None),
        "{seen:?} (seed {seed})"
    );
    assert_eq!(by_day(&w), repaired, "seed {seed}");
    assert!(!pending(w.connection()).expect("pending"));
}

#[test]
fn kills_at_random_points_leave_each_day_repaired_whole_or_as_it_was() {
    kill_harness("rmsdk-repair-kills", 6, 0);
}

#[test]
fn slow_kill_harness_of_the_repair_60_iterations() {
    kill_harness("rmsdk-repair-kills-slow", 60, 5);
}

/// The records of the 30-day store, one per second: day 8 holds 30 000 records of #152 from 08:00, days 10, 11 and
/// 12 runs of 70, 2 and 1 239 records of zeros at 01:00, day 12 then one record holding only a PPT limit of 7.8e8 W
/// (the development PC's stored records of 2026-11-06 to 2026-11-10, in size).
fn record_1hz(t: i64) -> Rec {
    let (day, in_day) = ((t - BASE) / DAY, (t - BASE) % DAY);
    let run = |from: i64, seconds: i64| (from..from + seconds * SECOND).contains(&in_day);
    match day {
        8 if run(8 * HOUR, 30_000) => record(BASE + DAY + 12 * HOUR),
        10 if run(HOUR, 70) => zeros(t),
        11 if run(HOUR, 2) => zeros(t),
        12 if run(HOUR, 1_239) => zeros(t),
        12 if in_day == HOUR + 1_239 * SECOND => record(BASE + HOUR + 10 * 60 * SECOND),
        _ => good(t),
    }
}

/// Item 301's bound: the repair of a store of 30 days of raw data at 1 Hz (day blocks of 86 400 ticks; the ten
/// `rmsdk` series, the `pawnio` Tctl, rolled up), with [`BUDGET`] per pass as the writer thread runs it. Prints the
/// passes, their longest, the total time and the most memory one block took; checks the counts and that no rollup
/// minimum of Tctl is 0 afterwards. Measure it optimized:
/// `cargo nextest run -p perfy-store --profile slow --cargo-profile release --no-capture -E 'test(/slow_the_repair_of_30_days/)'`.
#[test]
fn slow_the_repair_of_30_days_of_raw_data() {
    const DAYS: i64 = 30;
    let dir = TestDir::new("rmsdk-repair-30-days");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let (rmsdk, pawnio) = register(&mut w);
    let started = Instant::now();
    let tctl_res = desc("cpu.tctl", EntityKey::cpu_package(0), "pawnio")
        .expect("d")
        .resolution;
    for d in 0..DAYS {
        let day = BASE + d * DAY;
        let ticks: Vec<Timestamp> = (0..86_400).map(|k| ts(day + k * SECOND)).collect();
        let records: Vec<Rec> = ticks.iter().map(|t| record_1hz(t.micros())).collect();
        let mut columns = crate::open_block::Columns::new();
        for (i, (m, id)) in rmsdk.iter().enumerate() {
            let res = desc(m, EntityKey::cpu_package(0), SOURCE)
                .expect("d")
                .resolution;
            let column = records
                .iter()
                .map(|r| {
                    let (value, flags) = r[i].map_or((None, SampleFlags::NONE), |v| {
                        plausibility(plausible_range(m), v)
                    });
                    crate::open_block::quantize_sample(res, value, flags)
                })
                .collect();
            columns.insert(*id, column);
        }
        let reading = crate::open_block::quantize_sample(tctl_res, Some(52.5), SampleFlags::NONE);
        columns.insert(pawnio, vec![reading; ticks.len()]);
        let block = crate::seal::encode_block(GROUP, ts(day), &ticks, &columns).expect("encode");
        crate::seal::insert_block(w.connection(), &block).expect("insert");
    }
    let conn = w.connection();
    jobs::set_mark(
        conn,
        &crate::seal::sealed_until_key(GROUP),
        ts(BASE + DAYS * DAY),
    )
    .expect("mark");
    for id in rmsdk.iter().map(|(_, id)| *id).chain([pawnio]) {
        conn.execute(
            "UPDATE series SET first_ts = ?2, last_ts = ?3 WHERE id = ?1",
            (i64::from(id.0), BASE, BASE + DAYS * DAY - SECOND),
        )
        .expect("span");
    }
    let path = dir.join("perfy.db");
    drop(w);
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    crate::testutil::no_flush(&w);
    w.run_daily(ts(BASE + DAYS * DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    println!(
        "30-day store built and rolled up in {:?}",
        started.elapsed()
    );
    let mut times = Vec::new();
    let mut planned = None;
    let all = Instant::now();
    while times.len() < 1_000 {
        let pass = Instant::now();
        w.continue_repair(now(), BUDGET).expect("pass");
        times.push(pass.elapsed());
        match w.repair_progress() {
            Some(Progress::Planned { .. }) if planned.is_none() => planned = Some(times.len()),
            Some(Progress::Done { .. }) => break,
            _ => {}
        }
    }
    let total = all.elapsed();
    let Some(Progress::Done {
        plan,
        done,
        peak_bytes,
        ..
    }) = w.repair_progress()
    else {
        panic!("not done after {} passes", times.len());
    };
    let longest = times.iter().max().copied().unwrap_or_default();
    println!(
        "repair of {DAYS} days: {} pass(es) ({} for the dry run), longest {longest:?}, total {total:?}, \
         peak {peak_bytes} B for one block; {} record(s) refused, {} sample(s) flagged in {} chunk(s), \
         {} series-day(s) of rollups written again",
        times.len(),
        planned.unwrap_or(0),
        done.refused(),
        done.samples,
        done.chunks,
        done.rollups
    );
    assert_eq!(plan.refused(), 30_000 + 70 + 2 + 1_239 + 1);
    assert_eq!(done.samples, plan.samples);
    assert_eq!(done.days, 4);
    // Ten series of 86 400 values and one flag each, the ticks, one decoded chunk, the blobs and one bit per sample to
    // flag: about 10.7 MB.
    assert!(peak_bytes < 16 << 20, "{peak_bytes} B");
    let tctl = rmsdk[0].1;
    for level in [Level::L1, Level::L2] {
        let stored =
            crate::rollup::load(w.connection(), tctl, level, ts(BASE), ts(BASE + DAYS * DAY))
                .expect("load");
        assert_eq!(stored.days.len(), 30);
        let min = stored
            .days
            .iter()
            .flat_map(|(_, r)| r.rows.iter().filter(|row| row.count > 0).map(|row| row.min))
            .min();
        assert_eq!(min, Some(360), "{level:?}: Tctl 45 °C, no 0 left");
    }
}

/// The judgement of version 3, which the repair of 0.2.850 applied: a reading of 0 dropped whatever the store's
/// samples report (item 304), and a single limit below 0 other than the PPT limit dropped (item 305), the rest of
/// the record judged alike.
fn version_3(values: &rmsdk::Values, _: Reported) -> Verdict {
    match rmsdk::judge(values, Reported::NONE) {
        Verdict::Refuse(Refusal::NegativeLimit(field, _)) => {
            let mut rest = *values;
            rest[field.index()] = None;
            match rmsdk::judge(&rest, Reported::NONE) {
                Verdict::Keep(dropped) => Verdict::Keep(dropped.with(field)),
                refused => refused,
            }
        }
        verdict => verdict,
    }
}

/// Runs `repair` on the writer's store, as the maintenance passes of a build run it, with an unlimited budget until it
/// is finished (at most `max` passes); returns the progress after each pass.
fn run_repair(w: &Writer, repair: &mut Repair, max: usize) -> Vec<Progress> {
    let mut seen = Vec::new();
    for _ in 0..max {
        let block = w.block();
        repair
            .pass(w.connection(), now(), Duration::MAX, |g| {
                block.tick_range(g)
            })
            .expect("pass");
        seen.extend(repair.progress().cloned());
        if repair.is_finished() {
            break;
        }
    }
    seen
}

/// Item 304: a record of 2026-11-06 that the judgement of version 3 kept (sensors.md §3.4): a PPT of 4.4 W beside a
/// Tctl and core and SoC voltages of 0, stored as read before item 292 dropped the zeros.
fn ppt_beside_zeros(_: i64) -> Rec {
    [
        Some(0.0),
        Some(4.4),
        None,
        None,
        None,
        None,
        None,
        None,
        Some(0.0),
        Some(0.0),
    ]
}

/// Item 304: a record of 2026-11-09 that the judgement of version 3 kept: a PPT of 2 979.6 W beside an EDC of 0.
fn ppt_beside_edc_0(_: i64) -> Rec {
    let mut r = [None; 10];
    r[1] = Some(2_979.6);
    r[5] = Some(0.0);
    r
}

/// A record that the broker of 0.2.850 (version 3) stored from a record like [`ppt_beside_zeros`]: its zeros dropped,
/// so the store holds the PPT alone.
fn ppt_alone(_: i64) -> Rec {
    let mut r = [None; 10];
    r[1] = Some(4.4);
    r
}

/// A store with the fixture's series and no record yet (hourly stage rows).
fn empty_store(dir: &Path) -> Store {
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir, policy);
    no_flush(&w);
    let (rmsdk, pawnio) = register(&mut w);
    let others = series.get(&GROUP).cloned().unwrap_or_default();
    Store {
        w,
        rmsdk,
        pawnio,
        others,
    }
}

/// The records of a day of the store: the first two hours, one every [`STEP`] (720), the `k`-th from `kind(k)`.
fn write_day(store: &mut Store, day: i64, kind: impl Fn(i64) -> fn(i64) -> Rec) {
    let start = BASE + day * DAY;
    write(store, start, start + 2 * HOUR, |t| {
        kind((t - start) / STEP)(t)
    });
}

/// A store as 0.2.850 left it, in which its repair (version 3) is still to run: day 0 holds 60 records of a PPT beside
/// zeros (2026-11-06), 30 records of zeros (item 292), 9 records of a PPT beside an EDC of 0 (2026-11-09), one with a
/// SoC voltage of 2.34 V (item 301) and readings; every block sealed, the day rolled up.
fn before_version_3(dir: &Path) -> Store {
    let mut store = empty_store(dir);
    write_day(&mut store, 0, |k| match k {
        0..60 => ppt_beside_zeros,
        60..90 => zeros,
        90..99 => ppt_beside_edc_0,
        99 => |t| with(good(t), &[(9, Some(2.34))]),
        _ => good,
    });
    store.w.seal_due(ts(BASE + DAY)).expect("seal");
    store
        .w
        .run_daily(ts(BASE + DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    store
}

/// Whether the sample of series `id` at `t` is flagged IMPLAUSIBLE (`None`: no sample, or a tick without a value).
fn flagged_at(w: &Writer, id: SeriesId, t: i64) -> Option<bool> {
    read_series(w.connection(), None, id, ts(t), ts(t + 1))
        .expect("read")
        .points
        .first()
        .filter(|p| p.value.is_some())
        .map(|p| p.flags.contains(SampleFlags::IMPLAUSIBLE))
}

/// Item 304 (DEC-220): the repair of version 4 on a store that the repair of 0.2.850 (version 3) already repaired, the
/// broker of 0.2.850 having stored a day of records since. Version 3 dropped the zeros of the records of a PPT beside
/// zeros and of a PPT beside an EDC of 0 and kept their PPT; version 4, whose store's samples report the six readings,
/// refuses those records and flags their PPT, the only samples not flagged yet: nothing is counted or flagged twice. Its
/// plan counts every record it refuses, those version 3 refused included (the guard's shares are those of this
/// version's judgement). Each version keeps its own marks and cover: version 4's cover lies after the broker's day, and
/// the marks of version 3 stay as they were. The records the broker of 0.2.850 stored with its zeros dropped (a PPT
/// alone) cannot be told from a record without those fields, and stay. Before the fix, version 4's plan was version 3's
/// with nothing to flag, and the PPT of 4.4 W and of 2 979.6 W stayed readings.
#[test]
fn version_4_refuses_what_version_3_kept_on_a_store_it_repaired() {
    let dir = TestDir::new("rmsdk-repair-v3-v4");
    let mut store = before_version_3(dir.path());
    let mut v3 = Repair::of_judgement(3, version_3);
    let seen = run_repair(&store.w, &mut v3, 8);
    let Some(Progress::Done {
        cover: Some(v3_cover),
        plan: v3_plan,
        ..
    }) = seen.last().cloned()
    else {
        panic!("version 3 done: {seen:?}");
    };
    assert_eq!(
        (
            v3_plan.unfilled,
            v3_plan.out_of_range,
            v3_plan.reported_zero
        ),
        (30, 1, 0)
    );
    assert_eq!(v3_plan.dropped, 60 * 3 + 9, "the zeros dropped");
    // The broker of 0.2.850 stores a day more: 30 records of a PPT alone, then readings.
    write_day(&mut store, 1, |k| if k < 30 { ppt_alone } else { good });
    store.w.seal_due(ts(BASE + 2 * DAY)).expect("seal");
    let conn = store.w.connection();
    let v3_marks: Vec<Option<Timestamp>> = ["", "/cover", "/refused", "/flagged"]
        .iter()
        .map(|p| jobs::mark(conn, &format!("repair/rmsdk/v3{p}")).expect("mark"))
        .collect();
    assert!(pending(conn).expect("pending"), "version 4 still to run");
    let before = chunks(&store.w);
    // This build's repair (the writer's own, version 4).
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done {
        cover: Some(v4_cover),
        plan,
        done,
        ..
    }) = seen.last().cloned()
    else {
        panic!("version 4 done: {seen:?}");
    };
    assert_eq!(plan.reported, fixture_reported());
    // Follow-up review I5: the done counts name the fields judged with too.
    assert_eq!(done.reported, fixture_reported());
    assert_eq!(
        by_reason(&plan),
        [30, 0, 0, 1, 0, 60 + 9],
        "every record version 4 refuses"
    );
    assert_eq!(plan.judged, 2 * 720);
    assert_eq!(plan.dropped, 0);
    assert_eq!(
        (plan.samples, done.samples),
        (69, 69),
        "the PPT of the 69 records, the only samples not flagged yet"
    );
    assert!(
        v4_cover > v3_cover && v4_cover > ts(BASE + DAY + HOUR),
        "{v4_cover:?}"
    );
    let conn = store.w.connection();
    let after_marks: Vec<Option<Timestamp>> = ["", "/cover", "/refused", "/flagged"]
        .iter()
        .map(|p| jobs::mark(conn, &format!("repair/rmsdk/v3{p}")).expect("mark"))
        .collect();
    assert_eq!(after_marks, v3_marks, "version 3's marks as they were");
    assert_eq!(
        jobs::mark(conn, &key("cover")).expect("mark"),
        Some(v4_cover)
    );
    // Every sample of the refused records flagged; the PPT alone and the readings not.
    let ppt = store.rmsdk[1].1;
    for k in 0..99 {
        let t = BASE + k * STEP;
        if (60..90).contains(&k) {
            continue;
        }
        for (m, id) in &store.rmsdk {
            assert_ne!(flagged_at(&store.w, *id, t), Some(false), "{m} at {k}");
        }
    }
    for k in 0..30 {
        assert_eq!(
            flagged_at(&store.w, ppt, BASE + DAY + k * STEP),
            Some(false)
        );
    }
    unflagged(&store.w, &store.rmsdk, BASE + 100 * STEP, BASE + 2 * HOUR);
    // Only the PPT's chunk changed: the zeros and the EDC of 0 were flagged by version 3.
    let after = chunks(&store.w);
    let changed: Vec<i64> = before
        .iter()
        .filter(|(key, blob)| after.get(key) != Some(blob))
        .map(|((series, _), _)| *series)
        .collect();
    assert_eq!(changed, [i64::from(ppt.0)]);
    // A second start changes nothing.
    let path = dir.join("perfy.db");
    drop(store);
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    let w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    crate::testutil::no_flush(&w);
    assert!(!pending(w.connection()).expect("pending"));
}

/// Item 304: the guard of version 4 counts every record this version refuses, those version 3 refused and flagged
/// included. A store whose records of zeros version 3 refused (a fifth of them, under its quarter) and applied, with as
/// many again of a PPT beside zeros that it kept, is held by version 4 (more than a third refused): nothing changes,
/// version 4's held mark is written beside version 3's done mark, and version 3's flags stay. Its new refusals alone
/// (a seventh) would have passed the guard.
#[test]
fn the_guard_of_version_4_counts_what_version_3_refused() {
    let dir = TestDir::new("rmsdk-repair-v3-held");
    let mut store = empty_store(dir.path());
    for day in 0..4 {
        write_day(&mut store, day, |k| match k {
            0..150 => zeros,
            150..250 => ppt_beside_zeros,
            _ => good,
        });
    }
    store.w.seal_due(ts(BASE + 4 * DAY)).expect("seal");
    store
        .w
        .run_daily(ts(BASE + 4 * DAY + HOUR), &JobPolicy::default())
        .expect("daily");
    let seen = run_repair(&store.w, &mut Repair::of_judgement(3, version_3), 8);
    let Some(Progress::Done { plan: v3_plan, .. }) = seen.last() else {
        panic!("version 3 applied: {seen:?}");
    };
    assert_eq!((v3_plan.judged, v3_plan.refused()), (2_880, 600));
    assert!(!held(v3_plan));
    let before = (chunks(&store.w), rollups(&store.w));
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Held { plan, .. }) = seen.last() else {
        panic!("version 4 held: {seen:?}");
    };
    assert_eq!((plan.judged, plan.refused()), (2_880, 1_000));
    assert_eq!(plan.reported_zero, 400, "its new refusals: 14 %");
    assert_eq!((chunks(&store.w), rollups(&store.w)), before);
    let conn = store.w.connection();
    assert!(jobs::mark(conn, &key("held")).expect("mark").is_some());
    assert!(jobs::mark(conn, &done_key()).expect("mark").is_none());
    assert!(jobs::mark(conn, "repair/rmsdk/v3").expect("mark").is_some());
    // Version 3's flags stay (a record of zeros), and the PPT of a record of a PPT beside zeros stays a reading.
    assert_eq!(flagged_at(&store.w, store.rmsdk[1].1, BASE), Some(true));
    assert_eq!(
        flagged_at(&store.w, store.rmsdk[1].1, BASE + 150 * STEP),
        Some(false)
    );
}

/// Item 304 (DEC-220): a field whose every stored sample is 0, or flagged (a CPU that does not report it; values the
/// collector or an earlier repair flagged report nothing), is not reported, and its zeros are dropped as before, never a
/// reason to refuse; the fields with a usable sample other than 0 are reported.
#[test]
fn a_field_whose_every_stored_sample_is_0_or_flagged_is_not_reported() {
    // TDC always 0, the SoC voltage always 0.3 V (flagged by the collector: under its range).
    let dir = TestDir::new("rmsdk-repair-unreported");
    let mut store = empty_store(dir.path());
    write_day(&mut store, 0, |_| {
        |t| with(good(t), &[(3, Some(0.0)), (9, Some(0.3))])
    });
    store.w.seal_due(ts(BASE + DAY)).expect("seal");
    let targets = targets(store.w.connection()).expect("targets");
    let [target] = targets.as_slice() else {
        panic!("{targets:?}");
    };
    let got = reported(store.w.connection(), target).expect("reported");
    assert_eq!(
        got.fields().collect::<Vec<_>>(),
        [
            Field::Temperature,
            Field::PptValue,
            Field::EdcValue,
            Field::PeakCoreVoltage
        ]
    );
    // TDC always 0 beside readings: each 0 dropped (flagged as version 3 did), no record refused.
    let dir = TestDir::new("rmsdk-repair-tdc-0");
    let mut store = empty_store(dir.path());
    write_day(&mut store, 0, |_| |t| with(good(t), &[(3, Some(0.0))]));
    store.w.seal_due(ts(BASE + DAY)).expect("seal");
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done { plan, .. }) = seen.last() else {
        panic!("{seen:?}");
    };
    assert!(!plan.reported.contains(Field::TdcValue));
    assert_eq!((plan.refused(), plan.dropped), (0, 720));
}

/// Item 305 (DEC-221): the repair of version 4 on a store that version 3 repaired refuses the records of readings with a
/// single limit below 0 other than the PPT limit, which version 3 kept with the limit dropped (the collector had flagged
/// it already, a limit lying from 0 to 1e9): their nine other values are flagged now, the limit not counted again.
#[test]
fn version_4_refuses_the_records_of_a_single_limit_below_0_that_version_3_kept() {
    let dir = TestDir::new("rmsdk-repair-v3-negative");
    let mut store = empty_store(dir.path());
    write_day(&mut store, 0, |k| {
        if k < 10 {
            |t| with(good(t), &[(4, Some(-2.0))])
        } else {
            good
        }
    });
    store.w.seal_due(ts(BASE + DAY)).expect("seal");
    let seen = run_repair(&store.w, &mut Repair::of_judgement(3, version_3), 8);
    let Some(Progress::Done { plan: v3, .. }) = seen.last() else {
        panic!("version 3 done: {seen:?}");
    };
    assert_eq!((v3.refused(), v3.dropped, v3.samples), (0, 10, 0));
    let seen = passes(&mut store.w, 8);
    let Some(Progress::Done { plan, done, .. }) = seen.last() else {
        panic!("version 4 done: {seen:?}");
    };
    assert_eq!((plan.negative_limit, plan.refused()), (10, 10));
    assert_eq!(done.samples, 10 * 9, "the nine other values of each record");
    for k in 0..10 {
        for (m, id) in &store.rmsdk {
            assert_eq!(
                flagged_at(&store.w, *id, BASE + k * STEP),
                Some(true),
                "{m} at {k}"
            );
        }
    }
    unflagged(&store.w, &store.rmsdk, BASE + 10 * STEP, BASE + 2 * HOUR);
}

/// Item 304 follow-up review L4: the fields a dry run judged with are kept with its planned mark, and a dry run again
/// after a kill during the apply takes them, whatever the samples read then: here the samples of EDC read as 0
/// meanwhile (their chunk rows' minimum and maximum set to 0), yet the 50 records with an EDC of 0 are refused, as by
/// the dry run that decided to apply. Before, the dry run again read the set afresh and kept those records.
#[test]
fn a_dry_run_again_after_a_kill_judges_with_the_planned_fields() {
    let dir = TestDir::new("rmsdk-repair-planned-set");
    let mut store = empty_store(dir.path());
    write_day(&mut store, 0, |k| {
        if k < 50 {
            |t| with(good(t), &[(5, Some(0.0))])
        } else {
            good
        }
    });
    store.w.seal_due(ts(BASE + DAY)).expect("seal");
    let edc = store.rmsdk[5].1;
    let mut planned = false;
    for _ in 0..8 {
        store.w.continue_repair(now(), Duration::MAX).expect("pass");
        if let Some(Progress::Planned { plan, .. }) = store.w.repair_progress() {
            assert_eq!(plan.reported_zero, 50);
            planned = true;
            break;
        }
    }
    assert!(planned, "{:?}", store.w.repair_progress());
    // A kill before the apply, and the samples of EDC read as 0 at the next start.
    let path = dir.join("perfy.db");
    drop(store);
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    conn.execute(
        "UPDATE raw_chunk SET min_value = 0, max_value = 0 WHERE series = ?1",
        [i64::from(edc.0)],
    )
    .expect("edc read as 0");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    crate::testutil::no_flush(&w);
    let seen = passes(&mut w, 8);
    let Some(Progress::Done { plan, done, .. }) = seen.last() else {
        panic!("{seen:?}");
    };
    assert!(
        plan.reported.contains(Field::EdcValue),
        "{:?}",
        plan.reported
    );
    assert_eq!((plan.reported_zero, done.reported_zero), (50, 50));
    for k in 0..50 {
        assert_eq!(flagged_at(&w, edc, BASE + k * STEP), Some(true), "{k}");
    }
}

/// Item 518 (BC-3327): the ticks row of day 0's first block and the chunk of the first `rmsdk` series in day 1's first
/// block are one byte longer than their caps. Under a SQLite heap limit below both blobs, the repair's block read
/// refuses each of them unread with the cap as its reason and reads the store's other blocks, and the repair counts
/// both days as days with a row that does not decode, judges nothing and flags nothing (a day with such a row is left
/// as it is). The block read failed for lack of memory when it read the blobs whole. In a process of its own
/// (`inventory::tests::fresh`).
#[test]
fn oversized_rows_are_refused_without_being_read() {
    use crate::inventory::tests::fresh;
    const NAME: &str = "rmsdk_repair::tests::oversized_rows_are_refused_without_being_read";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    let dir = TestDir::new("rmsdk-repair-oversized");
    let first = {
        let store = store_in(dir.path());
        store.rmsdk[0].1
    };
    let path = dir.join("perfy.db");
    crate::testutil::oversize(
        &path,
        &format!(
            "UPDATE raw_ticks SET data = zeroblob(?1) WHERE sample_group = 1 AND block_start = {BASE}"
        ),
        crate::ticks::MAX_BLOB + 1,
    );
    crate::testutil::oversize(
        &path,
        &format!(
            "UPDATE raw_chunk SET data = zeroblob(?1) WHERE series = {} AND block_start = {}",
            first.0,
            BASE + DAY
        ),
        crate::chunk::MAX_BLOB + 1,
    );
    let conn = db::open(&path, Access::ReadWrite).expect("open");
    let limit = crate::testutil::heap_limit(&conn, 8 << 20);
    let target = targets(&conn)
        .expect("targets")
        .into_iter()
        .find(|t| t.group == GROUP)
        .expect("target");
    // Day 0's six blocks and day 1's five sealed ones (20:00 to 21:00 is in the open block).
    let blocks: Vec<Result<usize, String>> = (0..11)
        .map(
            |i| match read_block(&conn, &target, ts(BASE + i * 4 * HOUR)).expect("read") {
                Ok(Some(block)) => Ok(block.ticks.len()),
                Ok(None) => Err("no block".to_owned()),
                Err(reason) => Err(reason),
            },
        )
        .collect();
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    // The writer that built the store kept 20:00 to 21:00 of day 1 unstaged: every stored record is sealed, so the
    // first pass sets the cover and runs the dry run.
    let mut w = Writer::resume(conn, policy).expect("resume");
    crate::testutil::no_flush(&w);
    let counts = match passes(&mut w, 8).pop() {
        Some(Progress::Done { plan, done, .. }) => Ok((
            (plan.corrupt_days, plan.judged, plan.samples),
            (done.samples, done.chunks),
        )),
        other => Err(format!("{other:?}")),
    };
    let block = Ok(4 * 360);
    let mut expected = vec![block.clone(); 11];
    expected[0] = Err("ticks: ticks blob size in bytes exceeds the limit of 8478744".to_owned());
    expected[6] = Err("chunk: chunk blob size in bytes exceeds the limit of 10706972".to_owned());
    assert_eq!(
        (limit, blocks, counts),
        (8 << 20, expected, Ok(((2, 0, 0), (0, 0))))
    );
}
