//! Item 637 (SPAN-LISTS-BOUND, BC-3771, BC-3875): the CPU series reads of the cool-start clock and of the cross scan
//! hold a bounded number of not-read spans whatever the catalogue holds: the cross scan's clock read stops at the first
//! series whose read gives a span (one read's spans), its label read stops past `timeline::LABEL_SPANS_MAX` spans, the
//! cool-start clock keeps one cause per run of a day (at most `COOL_STARTS_MAX`), and the clock reads keep the series of
//! at most `CLOCK_PACKAGES_MAX` packages. The bounds are checked by counts (reads made, spans and causes held,
//! packages), never by timings.

use super::*;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::EntityKey;
use perfy_model::metrics;
use perfy_store::db::{Access, open};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::{Rng, TestDir, check};
use std::path::PathBuf;

const G: GroupId = GroupId(1);
/// 2026-10-03 00:00 UTC (s).
const T0: i64 = 1_790_985_600;
const DAY: i64 = 86_400;
const US: i64 = 1_000_000;

fn ts(s: i64) -> Timestamp {
    Timestamp::from_micros(s * US)
}

/// A crafted store: one 1 s group whose `n` series are `cpu.tctl` (source `pawnio`) of the CPU packages 0 to `n - 1`,
/// each with a sample at `T0` and one at `T0 + DAY`, and a moved ticks row of the group over each of `rows` (`[from,
/// to)` s): a read of each series over a row gives a span. The database's path.
pub(crate) fn cpu_store(dir: &TestDir, n: u16, rows: &[(i64, i64)]) -> PathBuf {
    series_store(dir, G, &[("cpu.tctl", "pawnio")], n, rows)
}

/// [`cpu_store`] with the group `group` and, for each CPU package 0 to `n - 1`, a series of each (metric, source) of
/// `series`.
fn series_store(
    dir: &TestDir,
    group: GroupId,
    series: &[(&str, &str)],
    n: u16,
    rows: &[(i64, i64)],
) -> PathBuf {
    let db = dir.join("perfy.db");
    let mut w = Writer::new(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    );
    crate::analytics::tests::no_flush(&w);
    w.register_group(group, "1s", US).expect("group");
    let ids: Vec<_> = (0..n)
        .flat_map(|k| series.iter().map(move |(m, source)| (k, *m, *source)))
        .map(|(k, m, source)| {
            let d = metrics::desc(m, EntityKey::cpu_package(k), source).expect("series");
            w.register_series(&d, group, ts(T0)).expect("register")
        })
        .collect();
    for t in [T0, T0 + DAY] {
        w.accept(&GroupFrame {
            group,
            tick: ts(t),
            samples: ids
                .iter()
                .map(|id| {
                    (
                        *id,
                        Sample {
                            value: Some(50.0),
                            flags: SampleFlags::NONE,
                        },
                    )
                })
                .collect(),
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    drop(w);
    let conn = open(&db, Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    for (from, to) in rows {
        conn.execute(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
             VALUES (?1, 'raw_ticks', 0, 'bad checksum', x'', ?2, NULL, ?3)",
            (from * US, i64::from(group.0), to * US),
        )
        .expect("insert");
    }
    conn.execute_batch("COMMIT").expect("commit");
    db
}

/// 300 CPU series with 64 moved ticks rows in a cross-scan block: the block's clock read stops after the first series,
/// whose read gives spans, and names it (it held at most that read's spans); before, it read all 300 series and kept
/// their 19,200 spans in a list to use the first.
#[test]
fn the_cross_scans_clock_read_stops_at_the_first_series_whose_read_gives_a_span() {
    let dir = TestDir::new("span-lists-637-cross");
    let rows: Vec<(i64, i64)> = (0..64)
        .map(|k| (T0 + 600 + 100 * k, T0 + 602 + 100 * k))
        .collect();
    let view = StoreView::open(&cpu_store(&dir, 300, &rows)).expect("view");
    let entries = view.series().expect("catalogue");
    let mut reads = SeriesReads::plain();
    let read = ClockSeries::of(&entries).read(&view, ts(T0), ts(T0 + 4 * 3_600), &mut reads);
    assert_eq!(
        (
            reads.made,
            read.err()
                .is_some_and(|e| e.starts_with("clocks: cpu.tctl"))
        ),
        (1, true)
    );
}

/// Review 637-robustness-1: 300 `label.clock.reference` series (one per CPU package entity) with 64 moved ticks rows of
/// the label group in a cross-scan block, 19,200 spans: the block's label read stops at the read that would take it
/// past `LABEL_SPANS_MAX` (16,384) spans, the 257th, with an error the cross scan takes as the block unreadable; before,
/// it read all 300 series and returned their 19,200 spans in one list.
#[test]
fn the_cross_scans_label_read_stops_past_its_bound_of_spans() {
    let dir = TestDir::new("span-lists-637-labels");
    let rows: Vec<(i64, i64)> = (0..64)
        .map(|k| (T0 + 600 + 100 * k, T0 + 602 + 100 * k))
        .collect();
    let label = perfy_collect::groups::LABEL_GROUP.id;
    let db = series_store(
        &dir,
        label,
        &[(record::REFERENCE_METRIC, record::SOURCE)],
        300,
        &rows,
    );
    let view = StoreView::open(&db).expect("view");
    let entries = view.series().expect("catalogue");
    let mut reads = SeriesReads::plain();
    let read = crate::timeline::stored_labels(
        &view,
        &entries,
        (ts(T0), ts(T0 + 4 * 3_600)),
        scan_metric,
        &mut reads,
    );
    assert_eq!(
        (
            reads.made,
            read.err()
                .is_some_and(|e| e.starts_with("labels: more than"))
        ),
        (crate::timeline::LABEL_SPANS_MAX / 64 + 1, true)
    );
}

/// Review 637-robustness-1: under the bound, the label read of the same store with 8 moved rows returns every span of
/// its 300 series (2,400), as before.
#[test]
fn under_its_bound_the_label_read_returns_every_span() {
    let dir = TestDir::new("span-lists-637-labels-under");
    let rows: Vec<(i64, i64)> = (0..8)
        .map(|k| (T0 + 600 + 100 * k, T0 + 602 + 100 * k))
        .collect();
    let label = perfy_collect::groups::LABEL_GROUP.id;
    let db = series_store(
        &dir,
        label,
        &[(record::REFERENCE_METRIC, record::SOURCE)],
        300,
        &rows,
    );
    let view = StoreView::open(&db).expect("view");
    let entries = view.series().expect("catalogue");
    let read = crate::timeline::stored_labels(
        &view,
        &entries,
        (ts(T0), ts(T0 + 4 * 3_600)),
        scan_metric,
        &mut SeriesReads::plain(),
    )
    .expect("labels");
    assert_eq!(read.unread.len(), 2_400);
}

/// Review 637-robustness-2: a catalogue with the clock, load and temperature series of 300 CPU packages: the clock
/// reads keep those of the lowest `CLOCK_PACKAGES_MAX` (16) package numbers, so the cross scan's per-second readings
/// hold at most 16 packages; before, all 300.
#[test]
fn the_clock_reads_keep_the_series_of_the_lowest_packages() {
    let dir = TestDir::new("span-lists-637-packages");
    let db = series_store(
        &dir,
        G,
        &[
            ("cpu.freq.actual", "pdh-cpu"),
            ("cpu.busy", "pdh-cpu"),
            ("cpu.tctl", "pawnio"),
        ],
        300,
        &[],
    );
    let view = StoreView::open(&db).expect("view");
    let entries = view.series().expect("catalogue");
    let ids = ClockSeries::of(&entries);
    let packages = |v: &[(u16, &SeriesEntry)]| v.iter().map(|(p, _)| *p).collect::<BTreeSet<u16>>();
    let lowest: BTreeSet<u16> = (0..CLOCK_PACKAGES_MAX as u16).collect();
    assert_eq!(
        (packages(&ids.freq), packages(&ids.busy), ids.temp.len()),
        (lowest.clone(), lowest, CLOCK_PACKAGES_MAX)
    );
}

/// All-core runs a day, one every 1,000 s from 01:00 UTC; the even ones start 2 s before 8 moved ticks rows of 2 s
/// within their kept seconds, the odd ones meet none. The cool-start clock reads the day once per series, so with
/// `CLOCK_PACKAGES_MAX` (16) CPU series of the 300 kept, each read gives 80 spans (1,280 for the day; 24,000 over the 300
/// series before review 637-robustness-2). It leaves out the 10 even runs, names the block of a CPU series, and reads
/// the 10 others.
#[test]
fn the_cool_start_clock_of_many_cpu_series_leaves_out_each_run_a_span_meets() {
    let dir = TestDir::new("span-lists-637-cool");
    let starts: Vec<i64> = (0..20).map(|j| T0 + 3_600 + 1_000 * j).collect();
    let rows: Vec<(i64, i64)> = starts
        .iter()
        .step_by(2)
        .flat_map(|s| (0..8).map(move |i| (s + 2 + 5 * i, s + 4 + 5 * i)))
        .collect();
    let view = StoreView::open(&cpu_store(&dir, 300, &rows)).expect("view");
    let entries = view.series().expect("catalogue");
    let episodes: Vec<EpisodeSummary> = starts
        .iter()
        .map(|t| EpisodeSummary {
            resource: ResourceRef::new(ResourceKind::CpuAll, "CPU"),
            start: ts(*t),
            end: ts(t + 600),
            sustained: true,
            tags: Tags::EMPTY,
            workload: None,
            top: Vec::new(),
        })
        .collect();
    let (_, read) = cool_start_clock(&view, &entries, &episodes, ts(T0), ts(T0 + DAY))
        .expect("cool-start clock");
    assert_eq!(
        (
            read.runs,
            read.not_read,
            read.read,
            read.not_read_cause
                .as_deref()
                .is_some_and(|c| c.starts_with("cpu.tctl"))
        ),
        (20, 10, 10, true),
        "{read:?}"
    );
}

/// Review 637-tests-1: through `cool_start_clock` on the store of the test above, the day's reads give 1,280 spans
/// (80 for each of the 16 CPU series kept) and its runs hold at most one cause each, 10 (those of the even runs).
#[test]
fn the_cool_start_clock_holds_one_cause_per_run_of_its_reads_spans() {
    let dir = TestDir::new("span-lists-637-cool-held");
    let starts: Vec<i64> = (0..20).map(|j| T0 + 3_600 + 1_000 * j).collect();
    let rows: Vec<(i64, i64)> = starts
        .iter()
        .step_by(2)
        .flat_map(|s| (0..8).map(move |i| (s + 2 + 5 * i, s + 4 + 5 * i)))
        .collect();
    let view = StoreView::open(&cpu_store(&dir, 300, &rows)).expect("view");
    let entries = view.series().expect("catalogue");
    let episodes: Vec<EpisodeSummary> = starts
        .iter()
        .map(|t| EpisodeSummary {
            resource: ResourceRef::new(ResourceKind::CpuAll, "CPU"),
            start: ts(*t),
            end: ts(t + 600),
            sustained: true,
            tags: Tags::EMPTY,
            workload: None,
            top: Vec::new(),
        })
        .collect();
    COOL_SPANS.with(|c| c.set((0, 0)));
    cool_start_clock(&view, &entries, &episodes, ts(T0), ts(T0 + DAY)).expect("cool-start clock");
    assert_eq!(
        COOL_SPANS.with(std::cell::Cell::get),
        (80 * CLOCK_PACKAGES_MAX, 10)
    );
}

/// A span of `[from, to)` s with `cause`.
fn span(from: i64, to: i64, cause: &str) -> UnreadSpan {
    UnreadSpan {
        from: from * US,
        to: to * US,
        cause: cause.into(),
        quarantined: false,
        block: (from * US, to * US),
        past_bound: false,
    }
}

/// The cool-start clock's 100 runs of a day and 1,000 reads of 1,024 spans each (a read's moved-block bound), every
/// span meeting a run: the runs hold 100 causes, each that of the first read that met it (read 0 the even runs, read
/// 1 the odd ones); before item 637 the day's list held all 1,024,000 spans.
#[test]
fn the_cool_start_clock_holds_one_cause_per_run_whatever_the_reads_give() {
    let day: Vec<Timestamp> = (0..COOL_STARTS_MAX as i64)
        .map(|k| ts(T0 + 1_000 * k))
        .collect();
    let mut causes = RunCauses::new(&day);
    for r in 0..1_000_i64 {
        let cause = format!("read {}", r.min(1));
        let spans: Vec<UnreadSpan> = (0..1_024_i64)
            .map(|j| {
                // Read 0 meets the even runs only; the other reads meet every run.
                let k = if r == 0 { (2 * j) % 100 } else { j % 100 };
                let s = T0 + 1_000 * k;
                span(s + j % 7, s + j % 7 + 1, &cause)
            })
            .collect();
        causes.mark(&spans);
    }
    let named: Vec<Option<&str>> = (0..day.len()).map(|k| causes.of(k)).collect();
    let expected: Vec<Option<&str>> = (0..day.len())
        .map(|k| Some(if k % 2 == 0 { "read 0" } else { "read 1" }))
        .collect();
    assert_eq!((causes.held(), named), (COOL_STARTS_MAX, expected));
}

/// The cause each run of a day is left out for, as before item 637: the first span of the day's list (every read's
/// spans in read order) that meets the run's kept seconds.
fn causes_of_a_list(day: &[Timestamp], reads: &[Vec<UnreadSpan>]) -> Vec<Option<String>> {
    day.iter()
        .map(|t| {
            let (a, b) = run_kept(t.micros().div_euclid(1_000_000));
            reads
                .iter()
                .flatten()
                .find(|u| u.meets(a, b))
                .map(|u| u.cause.to_string())
        })
        .collect()
}

/// Seeded cases of up to 100 runs of a day (some close enough for their kept seconds to overlap, in any order) and up
/// to 20 reads of up to 50 spans (some touching a run's kept seconds at either end): each run is left out for the cause
/// it was left out for when the day's spans were kept in a list.
#[test]
fn each_run_keeps_the_cause_the_days_list_gave_it() {
    check("span-lists-637-run-causes", 512, |rng: &mut Rng, _| {
        let runs = rng.range_i64(0, 100);
        let day: Vec<Timestamp> = (0..runs)
            .map(|_| ts(T0 + rng.range_i64(0, 20_000)))
            .collect();
        let reads: Vec<Vec<UnreadSpan>> = (0..rng.range_i64(0, 20))
            .map(|r| {
                (0..rng.range_i64(0, 50))
                    .map(|j| {
                        let from = T0 + rng.range_i64(-200, 20_200);
                        span(
                            from,
                            from + rng.range_i64(1, 120),
                            &format!("read {r} span {j}"),
                        )
                    })
                    .collect()
            })
            .collect();
        let mut causes = RunCauses::new(&day);
        for read in &reads {
            causes.mark(read);
        }
        let got: Vec<Option<String>> = (0..day.len())
            .map(|k| causes.of(k).map(str::to_owned))
            .collect();
        let expected = causes_of_a_list(&day, &reads);
        if got == expected {
            Ok(())
        } else {
            Err(format!("{got:?} != {expected:?}"))
        }
    });
}
