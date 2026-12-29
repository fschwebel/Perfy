//! Benchmarks (storage.md §14, M1 done-when; DEC-77): `slow_` tests that time an operation over repeated
//! runs with `std::time::Instant` and print the median and p95. They report numbers only (storage.md sets
//! no time thresholds). Meaningful numbers need an optimized build:
//! `cargo nextest run -p perfy-store --profile slow --cargo-profile release --no-capture -E 'test(/slow_bench/)'`.

use crate::chunk::{ChunkSample, decode_chunk, encode_chunk};
use crate::compact::compact_days;
use crate::jobs::{JobPolicy, run_daily};
use crate::open_block::Columns;
use crate::query::{Tier, query_series};
use crate::rollup::{self, Level, RollupParams};
use crate::seal::{encode_block, insert_block};
use crate::testutil::{BASE, DAY, HOUR, SECOND, desc, frame, ts};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use perfy_testkit::{Rng, TestDir};
use std::time::{Duration, Instant};

/// Median and p95 (nearest rank) of the timed runs.
struct Timing {
    median: Duration,
    p95: Duration,
}

/// Runs `run` `runs` times; each run returns the duration of its timed part (see [`timed`]). Prints and
/// returns the median and p95.
fn bench(name: &str, runs: usize, mut run: impl FnMut() -> Duration) -> Timing {
    let mut times: Vec<Duration> = (0..runs).map(|_| run()).collect();
    times.sort_unstable();
    let rank = |q: usize| times[((q * runs).div_ceil(100)).max(1) - 1];
    let timing = Timing {
        median: rank(50),
        p95: rank(95),
    };
    println!(
        "BENCH {name}: median {:.3} ms, p95 {:.3} ms ({runs} runs, {} build)",
        timing.median.as_secs_f64() * 1e3,
        timing.p95.as_secs_f64() * 1e3,
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    timing
}

/// The duration of `f`.
fn timed(f: impl FnOnce()) -> Duration {
    let start = Instant::now();
    f();
    start.elapsed()
}

/// A ±3 LSB random walk with 1 % invalid samples, continuing from `*v`.
fn walk_from(rng: &mut Rng, v: &mut i64, n: usize) -> Vec<ChunkSample> {
    (0..n)
        .map(|_| {
            *v += rng.range_i64(-3, 3);
            ChunkSample {
                value: (!rng.chance(0.01)).then_some(*v),
                flags: SampleFlags::NONE,
            }
        })
        .collect()
}

fn walk(rng: &mut Rng, n: usize) -> Vec<ChunkSample> {
    walk_from(rng, &mut 0, n)
}

#[test]
fn slow_bench_chunk_codec() {
    let mut rng = Rng::new(1);
    for (label, n) in [("4 h", 14_400), ("1 day", 86_400)] {
        let samples = walk(&mut rng, n);
        let blob = encode_chunk(&samples).expect("encode");
        println!(
            "BENCH chunk {label}: {} samples, {} B, {:.3} B/sample",
            n,
            blob.len(),
            blob.len() as f64 / n as f64
        );
        bench(&format!("chunk encode {label}"), 50, || {
            timed(|| {
                std::hint::black_box(encode_chunk(&samples).expect("encode"));
            })
        });
        bench(&format!("chunk decode {label}"), 50, || {
            timed(|| {
                std::hint::black_box(decode_chunk(&blob).expect("decode"));
            })
        });
    }
}

/// A writer with `n` series in one 1 Hz group.
fn wide_writer(dir: &TestDir, n: usize, policy: StagePolicy) -> (Writer, Vec<SeriesId>) {
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, policy);
    w.register_group(GroupId(1), "1 Hz", SECOND).expect("group");
    let ids = (0..n)
        .map(|i| {
            w.register_series(&desc(&format!("m{i}"), 0.1), GroupId(1), ts(BASE))
                .expect("series")
        })
        .collect();
    (w, ids)
}

/// One stage commit of 5 s of 900 series at 1 Hz (4,500 samples, synchronous=FULL).
#[test]
fn slow_bench_stage_commit() {
    let dir = TestDir::new("bench-stage");
    let policy = StagePolicy {
        interval_us: i64::MAX,
        max_pending_samples: usize::MAX,
        ..StagePolicy::default()
    };
    let (mut w, ids) = wide_writer(&dir, 900, policy);
    let mut rng = Rng::new(2);
    let mut t = BASE;
    bench("stage commit, 900 series x 5 s", 50, || {
        for _ in 0..5 {
            let samples: Vec<_> = ids
                .iter()
                .map(|id| {
                    (
                        *id,
                        Some(rng.range_i64(0, 1000) as f64 / 10.0),
                        SampleFlags::NONE,
                    )
                })
                .collect();
            w.accept(&frame(GroupId(1), t, &samples)).expect("accept");
            t += SECOND;
        }
        timed(|| assert_eq!(w.stage().expect("stage"), 4_500))
    });
}

/// Seals `days` days of 1 Hz random walks for `series` directly (4 h blocks), without the writer; each
/// series' walk continues across blocks.
fn sealed_days(w: &Writer, series: &[SeriesId], from_day: i64, days: i64, rng: &mut Rng) {
    let mut values = vec![0i64; series.len()];
    for block in 0..days * 6 {
        let start = from_day + block * 4 * HOUR;
        let ticks: Vec<Timestamp> = (0..14_400).map(|i| ts(start + i * SECOND)).collect();
        let columns: Columns = series
            .iter()
            .zip(values.iter_mut())
            .map(|(s, v)| (*s, walk_from(rng, v, 14_400)))
            .collect();
        let sealed = encode_block(GroupId(1), ts(start), &ticks, &columns).expect("block");
        insert_block(w.connection(), &sealed).expect("insert");
    }
}

/// Queries of one 1 Hz series at 1920 columns over 4 h and 1 day (raw tier) and 30 days (L1 tier), on 31
/// days of data for 3 series, rolled up and compacted by the daily job.
#[test]
fn slow_bench_queries() {
    let dir = TestDir::new("bench-query");
    let (mut w, ids) = wide_writer(&dir, 3, StagePolicy::default());
    sealed_days(&w, &ids, BASE, 31, &mut Rng::new(3));
    let job = Instant::now();
    let report = w
        .run_daily(ts(BASE + 31 * DAY + HOUR), &JobPolicy::default())
        .expect("daily job");
    println!(
        "BENCH daily job, 31 days x 3 series: {:.1} ms ({} series-days, {} group-days compacted)",
        job.elapsed().as_secs_f64() * 1e3,
        report.series_days,
        report.compact.group_days
    );
    let end = BASE + 31 * DAY;
    for (label, span, tier) in [
        ("4 h", 4 * HOUR, Tier::Raw),
        ("1 day", DAY, Tier::Raw),
        ("30 days", 30 * DAY, Tier::L1),
    ] {
        let result = query_series(
            w.connection(),
            Some(w.block()),
            ids[0],
            ts(end - span),
            ts(end),
            1920,
        )
        .expect("query");
        assert_eq!(result.tier, tier, "{label}");
        bench(&format!("query {label} ({tier:?}), 1920 px"), 30, || {
            timed(|| {
                std::hint::black_box(
                    query_series(
                        w.connection(),
                        Some(w.block()),
                        ids[0],
                        ts(end - span),
                        ts(end),
                        1920,
                    )
                    .expect("query"),
                );
            })
        });
    }
}

/// A chart that follows the last 15 minutes (P-F13 of the 0.2.4 audit): one raw query per series whose range
/// lies inside the open block, 20 minutes after a 4 h block of the same UTC day was sealed.
#[test]
fn slow_bench_query_inside_the_open_block() {
    let dir = TestDir::new("bench-query-open");
    let (mut w, ids) = wide_writer(&dir, 3, StagePolicy::default());
    let mut rng = Rng::new(8);
    // The 00:00 block is sealed (written directly); the writer then holds 20 minutes of the 04:00 block.
    let ticks: Vec<Timestamp> = (0..14_400).map(|i| ts(BASE + i * SECOND)).collect();
    let columns: Columns = ids.iter().map(|s| (*s, walk(&mut rng, 14_400))).collect();
    let sealed = encode_block(GroupId(1), ts(BASE), &ticks, &columns).expect("block");
    insert_block(w.connection(), &sealed).expect("insert");
    let mut t = BASE + 4 * HOUR;
    let end = t + 20 * 60 * SECOND;
    while t < end {
        let samples: Vec<_> = ids
            .iter()
            .map(|id| {
                (
                    *id,
                    Some(rng.range_i64(0, 1000) as f64 / 10.0),
                    SampleFlags::NONE,
                )
            })
            .collect();
        w.accept(&frame(GroupId(1), t, &samples)).expect("accept");
        t += SECOND;
    }
    let from = end - 15 * 60 * SECOND;
    let result = query_series(
        w.connection(),
        Some(w.block()),
        ids[0],
        ts(from),
        ts(end),
        1920,
    )
    .expect("query");
    assert_eq!((result.tier, result.columns.len()), (Tier::Raw, 900));
    bench(
        "query of the last 15 min inside the open block",
        200,
        || {
            timed(|| {
                std::hint::black_box(
                    query_series(
                        w.connection(),
                        Some(w.block()),
                        ids[0],
                        ts(from),
                        ts(end),
                        1920,
                    )
                    .expect("query"),
                );
            })
        },
    );
}

/// A store for the charts of today (P-F14 of the 0.2.4 audit): `series` series at 1 Hz, five sealed 4 h blocks
/// (00:00 to 20:00, written directly, with the group's sealed-until mark) and half an hour in the open block,
/// staged. No daily job ran, so no day has a stored rollup. Returns the series and the end of the data.
fn store_of_today(dir: &TestDir, series: usize) -> (Writer, Vec<SeriesId>, i64) {
    let (mut w, ids) = wide_writer(dir, series, StagePolicy::default());
    let mut rng = Rng::new(10);
    let mut values = vec![0i64; series];
    for block in 0..5 {
        let start = BASE + block * 4 * HOUR;
        let ticks: Vec<Timestamp> = (0..14_400).map(|i| ts(start + i * SECOND)).collect();
        let columns: Columns = ids
            .iter()
            .zip(values.iter_mut())
            .map(|(s, v)| (*s, walk_from(&mut rng, v, 14_400)))
            .collect();
        let sealed = encode_block(GroupId(1), ts(start), &ticks, &columns).expect("block");
        insert_block(w.connection(), &sealed).expect("insert");
    }
    let mut t = BASE + 20 * HOUR;
    crate::seal::set_sealed_until(w.connection(), GroupId(1), ts(t)).expect("mark");
    let end = t + 30 * 60 * SECOND;
    while t < end {
        let samples: Vec<_> = ids
            .iter()
            .map(|id| {
                (
                    *id,
                    Some(rng.range_i64(0, 1000) as f64 / 10.0),
                    SampleFlags::NONE,
                )
            })
            .collect();
        w.accept(&frame(GroupId(1), t, &samples)).expect("accept");
        t += SECOND;
    }
    w.stage().expect("stage");
    (w, ids, end)
}

/// A chart of the last 7 days on a store without a daily job yet (P-F14 of the 0.2.4 audit): 30 series in
/// minute buckets; today is computed from five sealed 4 h blocks and the open block, the six days before hold
/// no data. One round of 30 queries through a view without the readers' cache of sealed days.
#[test]
fn slow_bench_rollup_tier_of_today() {
    use crate::view::StoreView;
    let dir = TestDir::new("bench-today");
    let (_w, ids, end) = store_of_today(&dir, 30);
    let path = dir.join("perfy.db");
    let from = BASE - 6 * DAY;
    bench("7 days in minute buckets, 30 series, no cache", 10, || {
        let view = StoreView::open(&path).expect("view");
        view.skipped_stage_rows().expect("replay");
        timed(|| {
            for id in &ids {
                let r = view
                    .query_series(*id, ts(from), ts(end), 600)
                    .expect("query");
                assert_eq!(r.tier, Tier::L1);
                std::hint::black_box(r);
            }
        })
    });
}

/// [`slow_bench_rollup_tier_of_today`] through views with the readers' cache of sealed days: the first round
/// computes the sealed part of today, the next ones read it from the cache.
#[test]
fn slow_bench_rollup_tier_of_today_cached() {
    use crate::shared_open::SharedOpenBlock;
    use crate::view::StoreView;
    let dir = TestDir::new("bench-today-cached");
    let (_w, ids, end) = store_of_today(&dir, 30);
    let path = dir.join("perfy.db");
    let from = BASE - 6 * DAY;
    let shared = std::sync::Arc::new(SharedOpenBlock::new());
    let round = || {
        let view = StoreView::open_shared(&path, &shared).expect("view");
        view.skipped_stage_rows().expect("replay");
        timed(|| {
            for id in &ids {
                let r = view
                    .query_series(*id, ts(from), ts(end), 600)
                    .expect("query");
                assert_eq!(r.tier, Tier::L1);
                std::hint::black_box(r);
            }
        })
    };
    let first = round();
    println!(
        "BENCH 7 days in minute buckets, 30 series, first round with the cache: {:.3} ms",
        first.as_secs_f64() * 1e3
    );
    bench(
        "7 days in minute buckets, 30 series, sealed part from the cache",
        10,
        round,
    );
    let stats = shared.sealed_day_stats();
    println!(
        "BENCH cache of sealed days: {} hits, {} misses, {} buckets ({:.2} MB)",
        stats.hits,
        stats.misses,
        stats.buckets,
        (stats.buckets * std::mem::size_of::<crate::rollup::BucketEnvelope>()) as f64 / 1e6
    );
}

/// Rounds of the series picker over `[from, to)` on the store at `path` (item 516): the series `ids` in one column, 64
/// per request and view, through a new readers' cache. Prints the first round, the median and p95 of the next 10,
/// and how many series the last one found in the cache.
fn picker_rounds(path: &std::path::Path, ids: &[SeriesId], (from, to): (i64, i64), name: &str) {
    use crate::shared_open::SharedOpenBlock;
    use crate::view::StoreView;
    let shared = std::sync::Arc::new(SharedOpenBlock::new());
    let round = || {
        let before = shared.sealed_day_stats().hits;
        let time = timed(|| {
            for request in ids.chunks(64) {
                let view = StoreView::open_shared(path, &shared).expect("view");
                for id in request {
                    let r = view.query_series(*id, ts(from), ts(to), 1).expect("query");
                    assert_eq!(r.tier, Tier::L1);
                    std::hint::black_box(r);
                }
            }
        });
        (time, shared.sealed_day_stats().hits - before)
    };
    let (first, hits) = round();
    println!(
        "BENCH series picker round {name}, {} series in minute buckets, first round: {:.1} ms, {hits} hits",
        ids.len(),
        first.as_secs_f64() * 1e3
    );
    let mut found = 0;
    bench(
        &format!(
            "series picker round {name}, {} series in minute buckets",
            ids.len()
        ),
        10,
        || {
            let (time, hits) = round();
            found = hits;
            time
        },
    );
    println!(
        "BENCH series picker round {name}: {found} of {} series from the cache, {} buckets held",
        ids.len(),
        shared.sealed_day_stats().buckets
    );
}

/// The rounds of the series picker of Measurements over the 15-minute preset (item 516): every series of the
/// catalogue in one column, each on the minute tier. 420 series at 1 Hz (the development PC's catalogue series of
/// the groups sealed in 4 h blocks outside the label group, 2026-12-21), today from five sealed 4 h blocks and half
/// an hour in the open block. In the 15 minutes after the 20:00 seal (the round of 20:10, over 19:55 to 20:10) each
/// series needs the sealed part of today: 504 000 buckets, more than the readers' cache holds, so the first round
/// computes every series and the next ones find what the cache kept (BC-3323). After those 15 minutes (the round of
/// 20:30, over 20:15 to 20:30) the range starts after the sealed part, which no series reads (BC-980).
#[test]
fn slow_bench_series_picker_round_of_today() {
    const SERIES: usize = 420;
    let dir = TestDir::new("bench-picker-round");
    let (_w, ids, end) = store_of_today(&dir, SERIES);
    let path = dir.join("perfy.db");
    let seal = BASE + 20 * HOUR;
    let minutes = |m: i64| m * 60 * SECOND;
    picker_rounds(
        &path,
        &ids,
        (seal - minutes(5), seal + minutes(10)),
        "after the 20:00 seal",
    );
    picker_rounds(&path, &ids, (end - minutes(15), end), "at 20:30");
}

/// The seal of one 4 h block of 300 series at 1 Hz (P-F19 of the 0.2.4 audit), staged every 5 s: the frame of
/// the first tick of the next block seals the block in one transaction (every column decoded and encoded, the
/// rows inserted, the stage rows deleted). A third of the series nearly constant, a third moving by up to
/// ±100 LSB, a third random in 0-1 000 LSB; commits without a flush, so the time is the writer's own.
#[test]
fn slow_bench_seal() {
    const SERIES: usize = 300;
    let mut run = 0;
    bench("seal of a 4 h block, 300 series", 5, || {
        run += 1;
        let dir = TestDir::new("bench-seal");
        let (mut w, ids) = wide_writer(&dir, SERIES, StagePolicy::default());
        w.connection()
            .pragma_update(None, "synchronous", "OFF")
            .expect("synchronous");
        let mut rng = Rng::new(20 + run);
        let mut values = vec![500i64; SERIES];
        let mut tick = |w: &mut Writer, t: i64| {
            for (k, v) in values.iter_mut().enumerate() {
                *v = match k % 3 {
                    0 => (*v + rng.range_i64(-1, 1)).clamp(0, 1_000),
                    1 => (*v + rng.range_i64(-100, 100)).clamp(0, 1_000),
                    _ => rng.range_i64(0, 1_000),
                };
            }
            let samples: Vec<_> = ids
                .iter()
                .zip(values.iter())
                .map(|(id, v)| (*id, Some(*v as f64 / 10.0), SampleFlags::NONE))
                .collect();
            w.accept(&frame(GroupId(1), t, &samples)).expect("accept");
        };
        for i in 0..14_400 {
            tick(&mut w, BASE + i * SECOND);
        }
        assert_eq!(w.sealed_blocks(), 0);
        let elapsed = timed(|| tick(&mut w, BASE + 4 * HOUR));
        assert_eq!(w.sealed_blocks(), 1);
        elapsed
    });
}

/// The totals of Diagnostics and the Settings page (P-F07 of the 0.2.4 audit) on 10 days of 4 h blocks for 50
/// series (3 000 chunk rows): the efficiency read, the statement it no longer runs (the valid samples summed
/// by a second walk of the chunk table), and both totals in one call.
#[test]
fn slow_bench_totals() {
    let dir = TestDir::new("bench-totals");
    let (w, ids) = wide_writer(&dir, 50, StagePolicy::default());
    sealed_days(&w, &ids, BASE, 10, &mut Rng::new(9));
    let conn = w.connection();
    let now = ts(BASE + 10 * DAY);
    let e = crate::stats::efficiency(conn).expect("stats");
    println!(
        "BENCH totals: {} chunk rows, {:.1} MB of chunk blobs, file {:.1} MB",
        e.raw_chunks.rows,
        e.raw_chunks.bytes as f64 / 1e6,
        e.file_bytes as f64 / 1e6
    );
    bench("efficiency (one walk of the chunk table)", 20, || {
        timed(|| {
            std::hint::black_box(crate::stats::efficiency(conn).expect("stats"));
        })
    });
    bench(
        "the second walk, for the valid samples (removed)",
        20,
        || {
            timed(|| {
                let n: i64 = conn
                    .query_row(
                        "SELECT coalesce(sum(valid_count), 0) FROM raw_chunk",
                        [],
                        |r| r.get(0),
                    )
                    .expect("sum");
                std::hint::black_box(n);
            })
        },
    );
    bench("totals (efficiency and history profile)", 20, || {
        timed(|| {
            std::hint::black_box(crate::stats::totals(conn, now).expect("totals"));
        })
    });
}

/// Rollup of one series-day at 1 Hz (both levels, with a hot threshold and 8 histogram edges) and the
/// compaction of one group-day of 50 series.
#[test]
fn slow_bench_rollup_and_compaction() {
    let mut rng = Rng::new(4);
    let samples: Vec<(Timestamp, i64)> = walk(&mut rng, 86_400)
        .into_iter()
        .enumerate()
        .filter_map(|(i, s)| s.value.map(|v| (ts(BASE + i as i64 * SECOND), v)))
        .collect();
    let params = RollupParams {
        hot_threshold: Some(5.0),
        edges: (0..8).map(|e| f64::from(e) * 2.0 - 8.0).collect(),
    };
    let resolution = Resolution::new(0.1).expect("lsb");
    bench("rollup compute, 1 series-day (L1 + L2)", 30, || {
        timed(|| {
            for level in Level::ALL {
                std::hint::black_box(rollup::compute(
                    level,
                    ts(BASE),
                    &samples,
                    resolution,
                    &params,
                ));
            }
        })
    });
    let mut n = 0;
    bench("compaction, 1 group-day of 50 series", 10, || {
        n += 1;
        let dir = TestDir::new("bench-compact");
        let (w, ids) = wide_writer(&dir, 50, StagePolicy::default());
        sealed_days(&w, &ids, BASE, 1, &mut Rng::new(n));
        timed(|| {
            let report = compact_days(w.connection(), ts(BASE + DAY), ts(BASE)).expect("compact");
            assert_eq!(report.group_days, 1);
        })
    });
    let dir = TestDir::new("bench-job");
    let (w, ids) = wide_writer(&dir, 50, StagePolicy::default());
    sealed_days(&w, &ids, BASE, 1, &mut Rng::new(5));
    let start = Instant::now();
    let report =
        run_daily(w.connection(), ts(BASE + DAY + HOUR), &JobPolicy::default()).expect("job");
    println!(
        "BENCH daily job, 1 day x 50 series: {:.1} ms ({} series-days)",
        start.elapsed().as_secs_f64() * 1e3,
        report.series_days
    );
}

/// One tick of a 1 Hz group of `ids` (a third nearly constant, a third ±100 LSB, a third random in
/// 0-1,000 LSB, as `open_block`'s memory test) with 16 process rows (an idle desktop, overhead.md §4.2).
fn desktop_tick(w: &mut Writer, rng: &mut Rng, ids: &[SeriesId], values: &mut [i64], tick: i64) {
    desktop_tick_with(w, rng, ids, values, tick, 16);
}

/// [`desktop_tick`] with `procs` process rows.
fn desktop_tick_with(
    w: &mut Writer,
    rng: &mut Rng,
    ids: &[SeriesId],
    values: &mut [i64],
    tick: i64,
    procs: u64,
) {
    for (k, v) in values.iter_mut().enumerate() {
        *v = match k % 3 {
            0 => (*v + rng.range_i64(-1, 1)).clamp(0, 1_000),
            1 => (*v + rng.range_i64(-100, 100)).clamp(0, 1_000),
            _ => rng.range_i64(0, 1_000),
        };
    }
    let samples: Vec<_> = ids
        .iter()
        .zip(values.iter())
        .map(|(id, v)| (*id, Some(*v as f64 / 10.0), SampleFlags::NONE))
        .collect();
    const IMAGES: [&str; 4] = ["a.exe", "b.exe", "c.exe", "d.exe"];
    let rows: Vec<crate::testutil::TestRow> = (0..procs)
        .map(|p| {
            (
                100 + p,
                1_000 + p as i64,
                4,
                IMAGES[p as usize % 4],
                tick / 10 + rng.range_i64(0, 1_000),
                1 << 20,
                rng.range_i64(0, 4_096) as u64,
            )
        })
        .collect();
    let section = crate::testutil::proc_section(GroupId(1), tick, &rows);
    w.accept_with_processes(&frame(GroupId(1), tick, &samples), Some(&section))
        .expect("accept");
}

/// A read-only connection in a read transaction (the snapshot of a `StoreView`).
fn reader_snapshot(dir: &TestDir) -> rusqlite::Connection {
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly).expect("reader");
    conn.execute_batch("BEGIN").expect("begin");
    conn.query_row("SELECT count(*) FROM stage", [], |r| r.get::<_, i64>(0))
        .expect("read");
    conn
}

/// V5.11 (overhead.md §4.7 P1): a store request's open block near the end of a 4 h block (277 series at
/// 1 Hz and 16 process rows per tick, 3 h 30 min, staged every 5 s): rebuilt from the stage rows for each
/// request, against the readers' shared copy (the same snapshot, a stage commit since the previous
/// request, and four requests at once).
#[test]
fn slow_bench_shared_open_block() {
    use crate::reader::open_block_from_stage;
    use crate::shared_open::SharedOpenBlock;
    const SERIES: usize = 277;
    let dir = TestDir::new("bench-shared-open");
    let (mut w, ids) = wide_writer(&dir, SERIES, StagePolicy::default());
    let mut rng = Rng::new(7);
    let mut values = vec![500i64; SERIES];
    let mut t = BASE;
    let fill = Instant::now();
    while t < BASE + 3 * HOUR + 30 * 60 * SECOND {
        desktop_tick(&mut w, &mut rng, &ids, &mut values, t);
        t += SECOND;
    }
    w.stage().expect("stage");
    println!(
        "BENCH shared open block: filled 3 h 30 min in {:.1} s; writer's open block {:.1} MB",
        fill.elapsed().as_secs_f64(),
        w.block().heap_bytes() as f64 / 1e6
    );
    let mut held = 0;
    bench(
        "open block per request: rebuild from the stage rows",
        10,
        || {
            let conn = reader_snapshot(&dir);
            let start = Instant::now();
            let replay = open_block_from_stage(&conn).expect("replay");
            let elapsed = start.elapsed();
            held = replay.block.heap_bytes();
            elapsed
        },
    );
    println!(
        "BENCH open block per request: rebuild holds {:.1} MB per request",
        held as f64 / 1e6
    );
    let shared = SharedOpenBlock::new();
    let first = timed(|| {
        shared.read(&reader_snapshot(&dir)).expect("first");
    });
    println!(
        "BENCH shared open block: first request (a rebuild) {:.1} ms",
        first.as_secs_f64() * 1e3
    );
    bench(
        "shared open block: request without a commit since the last",
        30,
        || {
            let conn = reader_snapshot(&dir);
            timed(|| {
                std::hint::black_box(shared.read(&conn).expect("same"));
            })
        },
    );
    bench(
        "shared open block: request after one stage commit (5 s)",
        30,
        || {
            for _ in 0..5 {
                desktop_tick(&mut w, &mut rng, &ids, &mut values, t);
                t += SECOND;
            }
            w.stage().expect("stage");
            let conn = reader_snapshot(&dir);
            timed(|| {
                std::hint::black_box(shared.read(&conn).expect("extend"));
            })
        },
    );
    let (heap, shared_bytes) = shared.held_bytes().expect("a version");
    println!(
        "BENCH shared open block: version {:.1} MB, of which {:.2} MB its own (not shared with other versions)",
        heap as f64 / 1e6,
        (heap - shared_bytes) as f64 / 1e6
    );
    let stats = shared.stats();
    assert_eq!(stats.rebuilt, 1, "{stats:?}");
    assert_eq!(stats.extended, 30, "{stats:?}");
    // Four requests at once, after a stage commit, for both paths.
    for rebuild in [true, false] {
        for _ in 0..5 {
            desktop_tick(&mut w, &mut rng, &ids, &mut values, t);
            t += SECOND;
        }
        w.stage().expect("stage");
        let times: Vec<Duration> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        let conn = reader_snapshot(&dir);
                        timed(|| {
                            if rebuild {
                                std::hint::black_box(open_block_from_stage(&conn).expect("replay"));
                            } else {
                                std::hint::black_box(shared.read(&conn).expect("shared"));
                            }
                        })
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|h| h.join().expect("thread"))
                .collect()
        });
        let ms: Vec<String> = times
            .iter()
            .map(|d| format!("{:.1}", d.as_secs_f64() * 1e3))
            .collect();
        println!(
            "BENCH four requests at once, {}: {} ms",
            if rebuild { "rebuild" } else { "shared" },
            ms.join(", ")
        );
    }
}

/// The store of [`slow_bench_shared_open_block_late_in_the_day`]: 280 series at 1 Hz with `procs` process rows per
/// tick, 20 series at 2 s and 10 at 5 s (groups sealed daily), from 00:00 UTC on, with a stage commit after every
/// 5 s.
struct Day {
    w: Writer,
    fast: Vec<SeriesId>,
    slow: Vec<(GroupId, i64, Vec<SeriesId>)>,
    procs: u64,
    rng: Rng,
    values: Vec<i64>,
    /// The next tick.
    t: i64,
}

impl Day {
    const FAST: usize = 280;

    fn new(dir: &TestDir, procs: u64) -> Day {
        let policy = StagePolicy {
            interval_us: i64::MAX,
            max_pending_samples: usize::MAX,
            ..StagePolicy::default()
        };
        let (mut w, fast) = wide_writer(dir, Day::FAST, policy);
        // Commits without a flush: the times measured are the readers', and the day's 14,400 commits write no
        // more than they must.
        w.connection()
            .pragma_update(None, "synchronous", "OFF")
            .expect("synchronous");
        let slow = [(2u16, 2 * SECOND, 20usize), (3, 5 * SECOND, 10)]
            .into_iter()
            .map(|(g, period, n)| {
                let group = GroupId(g);
                w.register_group(group, &format!("every {} s", period / SECOND), period)
                    .expect("group");
                let ids = (0..n)
                    .map(|i| {
                        w.register_series(&desc(&format!("g{g}.m{i}"), 0.1), group, ts(BASE))
                            .expect("series")
                    })
                    .collect();
                (group, period, ids)
            })
            .collect();
        Day {
            w,
            fast,
            slow,
            procs,
            rng: Rng::new(505),
            values: vec![500; Day::FAST],
            t: BASE,
        }
    }

    /// Feeds every second before `until`, with a stage commit after every 5 s.
    fn run_to(&mut self, until: i64) {
        while self.t < until {
            let t = self.t;
            desktop_tick_with(
                &mut self.w,
                &mut self.rng,
                &self.fast,
                &mut self.values,
                t,
                self.procs,
            );
            for (group, period, ids) in &self.slow {
                if (t - BASE) % period == 0 {
                    let samples: Vec<_> = ids
                        .iter()
                        .map(|id| {
                            (
                                *id,
                                Some(self.rng.range_i64(0, 1000) as f64 / 10.0),
                                SampleFlags::NONE,
                            )
                        })
                        .collect();
                    self.w.accept(&frame(*group, t, &samples)).expect("accept");
                }
            }
            self.t += SECOND;
            if (self.t - BASE) % (5 * SECOND) == 0 {
                self.w.stage().expect("stage");
            }
        }
    }
}

/// Item 505 (F5 of the performance hunt of 2026-12-20, P-F09 of the 0.2.4 audit): a store request's shared open
/// block while the stage rows pile up. Every stage row holds a tick of a group sealed daily, so the 4 h seals of the
/// 1 Hz group delete none, and the rows grow by 720 an hour until 00:00 UTC. At 01:00, 10:00 and 19:55 UTC (720,
/// 7,200 and 14,340 rows; 19:55 so that the 30 commits that follow stay before the 20:00 seal), times a request
/// without a stage commit since the previous one ("same") and one after a stage commit of 5 s ("extend"), each on
/// a connection of its own, as a pipe request opens one. Two row sizes: 16 process rows per tick give rows of
/// about 4.4 kB, which SQLite stores with an overflow page (a leaf cell of about 0.5 kB), and 8 give rows of about
/// 3.9 kB, one per 4 KiB leaf page.
#[test]
fn slow_bench_shared_open_block_late_in_the_day() {
    use crate::shared_open::SharedOpenBlock;
    for procs in [16, 8] {
        let dir = TestDir::new("bench-stage-rows");
        let mut day = Day::new(&dir, procs);
        let fill = Instant::now();
        for (label, until) in [
            ("01:00", HOUR),
            ("10:00", 10 * HOUR),
            ("19:55", 19 * HOUR + 55 * 60 * SECOND),
        ] {
            day.run_to(BASE + until);
            let (rows, bytes): (i64, i64) = reader_snapshot(&dir)
                .query_row(
                    "SELECT count(*), coalesce(sum(length(data)), 0) FROM stage",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .expect("stage rows");
            let at = format!(
                "{procs} process rows per tick, {label} UTC, {rows} stage rows of {:.0} B",
                bytes as f64 / rows.max(1) as f64
            );
            println!(
                "BENCH {at}: filled in {:.0} s",
                fill.elapsed().as_secs_f64()
            );
            let shared = SharedOpenBlock::new();
            let first = timed(|| {
                shared.read(&reader_snapshot(&dir)).expect("first");
            });
            println!(
                "BENCH {at}: first request (a rebuild) {:.0} ms",
                first.as_secs_f64() * 1e3
            );
            bench(
                &format!("{at}: request without a commit since the last"),
                30,
                || {
                    let conn = reader_snapshot(&dir);
                    timed(|| {
                        std::hint::black_box(shared.read(&conn).expect("same"));
                    })
                },
            );
            bench(
                &format!("{at}: request after one stage commit (5 s)"),
                30,
                || {
                    let next = day.t + 5 * SECOND;
                    day.run_to(next);
                    let conn = reader_snapshot(&dir);
                    timed(|| {
                        std::hint::black_box(shared.read(&conn).expect("extend"));
                    })
                },
            );
            let stats = shared.stats();
            assert_eq!(
                (stats.rebuilt, stats.same, stats.extended, stats.not_kept),
                (1, 30, 30, 0),
                "{stats:?}"
            );
        }
    }
}

/// A read-only connection as every pipe request that reads the store opens one (P-F11 of the 0.2.4 audit): the
/// hardened settings, their read-back and the schema check, beside the writer's open connection.
#[test]
fn slow_bench_read_only_open() {
    let dir = TestDir::new("bench-open");
    let path = dir.join("perfy.db");
    let _writer = crate::db::open(&path, crate::db::Access::ReadWrite).expect("writer");
    bench("read-only open", 400, || {
        timed(|| drop(crate::db::open(&path, crate::db::Access::ReadOnly).expect("open")))
    });
}

/// Item 260 (P-F20): the reads of one stored day as the relabel makes them: 200 series of a 1 Hz group (±3 LSB
/// walks, 1 % invalid) read in 30-minute slices, each slice from a view of its own, with the decoded blocks kept
/// between the slices (budget 64 MiB) against decoded at each read; over 4 h blocks, then over the day compacted
/// into one block. Prints the time of the day's reads, the decodes and the peak of the bytes kept; the reads
/// give the same points either way.
#[test]
fn slow_bench_relabel_reads_of_a_day() {
    use crate::kept_blocks::DecodedBlocks;
    use crate::view::StoreView;
    let dir = TestDir::new("bench-relabel-reads");
    let (w, ids) = wide_writer(&dir, 200, StagePolicy::default());
    let mut rng = Rng::new(7);
    sealed_days(&w, &ids, BASE, 1, &mut rng);
    let db = dir.join("perfy.db");
    let slice = 30 * 60 * SECOND;
    // One pass over the day: the time, a digest of every point, the decodes and the peak kept.
    let pass = |budget: Option<usize>| {
        let mut kept = budget.map(DecodedBlocks::new);
        let mut digest = 0u64;
        let started = Instant::now();
        let mut from = BASE;
        while from < BASE + DAY {
            let view = StoreView::open_sealed(&db).expect("view");
            for id in &ids {
                let read = match kept.as_mut() {
                    Some(k) => view.read_series_kept(*id, ts(from), ts(from + slice), k),
                    None => view.read_series(*id, ts(from), ts(from + slice)),
                }
                .expect("read");
                for p in read.points {
                    let v = p.value.map_or(u64::MAX, f64::to_bits);
                    digest = digest
                        .rotate_left(5)
                        .wrapping_add(v ^ (p.ts.micros() as u64))
                        .wrapping_mul(0x100_0000_01b3);
                }
            }
            from += slice;
        }
        let elapsed = started.elapsed();
        let (decodes, peak) = kept.map_or((0, 0), |k| (k.decodes(), k.peak_bytes()));
        (elapsed, digest, decodes, peak)
    };
    for label in ["4 h blocks", "compacted day"] {
        if label == "compacted day" {
            compact_days(w.connection(), ts(BASE + 2 * DAY), ts(BASE)).expect("compact");
        }
        let (decoded, digest, _, _) = pass(None);
        let (kept, kept_digest, decodes, peak) = pass(Some(64 << 20));
        assert_eq!(kept_digest, digest, "{label}: the same points");
        println!(
            "BENCH relabel reads of a day, 200 series, 30 min slices, {label}: decoded at each read {:.0} ms, \
             kept {:.0} ms ({decodes} decodes, peak kept {:.1} MiB, {} build)",
            decoded.as_secs_f64() * 1e3,
            kept.as_secs_f64() * 1e3,
            peak as f64 / f64::from(1 << 20),
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
        );
    }
}

/// The store of [`slow_bench_label_rollups_of_a_timeline_per_minute`]: the classifier's 26 label series
/// (`testutil::classifier_labels`) each second in the `labels` group, with real-looking workloads
/// (`testutil::LabelGen`). `days` days before today are sealed 4 h blocks written directly (the PC off from 01:00 to
/// 07:00 UTC each day), with their label rollups stored by the daily job's label step; today runs from 00:00 to
/// 20:00 UTC in five sealed blocks (with a 20-minute sleep from 13:00) and from 20:00 to 23:30 in the writer's open
/// block, staged. Returns the writer and the end of the data (23:30 UTC today).
fn label_store(dir: &TestDir, days: i64) -> (Writer, i64) {
    use crate::testutil::{
        LABEL_GROUP, LabelGen, classifier_labels, label_gen_frame, register_labels, seal_labels,
    };
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    let defs = classifier_labels();
    let ids = register_labels(&mut w, LABEL_GROUP, &defs);
    let mut labels = LabelGen::new(507);
    let today = BASE + days * DAY;
    let night = |t: i64| (HOUR..7 * HOUR).contains(&(t - BASE).rem_euclid(DAY));
    seal_labels(
        w.connection(),
        LABEL_GROUP,
        (&ids, &defs),
        &mut labels,
        (BASE, today),
        |t| !night(t),
    );
    let mut report = crate::label_rollup::LabelJobReport::default();
    crate::label_rollup::roll_up_days(w.connection(), ts(today), &mut report, &mut Vec::new())
        .expect("label rollups");
    assert_eq!(report.days.len(), usize::try_from(days).expect("days"));
    let sleep = today + 13 * HOUR..today + 13 * HOUR + 20 * 60 * SECOND;
    seal_labels(
        w.connection(),
        LABEL_GROUP,
        (&ids, &defs),
        &mut labels,
        (today, today + 20 * HOUR),
        |t| !sleep.contains(&t),
    );
    let end = today + 23 * HOUR + 30 * 60 * SECOND;
    let mut t = today + 20 * HOUR;
    while t < end {
        w.accept(&label_gen_frame(LABEL_GROUP, t, &ids, &mut labels))
            .expect("accept");
        t += SECOND;
    }
    w.stage().expect("stage");
    (w, end)
}

/// Item 507 (F7 of the performance hunt of 2026-12-20; the first part of row 312): the label rollups a per-minute
/// Timeline reads (Timeline, Bottlenecks, Measurements' lanes and the Sessions detail over more than 6 h), at 23:30
/// UTC with 30 days before today ([`label_store`]): today alone, and 31 days (30 stored days and today). Each request
/// on a view of its own, its open block replayed before the timed part: views opened without the readers' shared
/// state (`StoreView::open`: nothing of a day is kept between requests), then views on it
/// (`StoreView::open_shared`, as a pipe request opens one: the first request computes today's sealed part and keeps
/// it, the next ones take it). The implementation before item 507 reads both kinds of views the same way.
#[test]
fn slow_bench_label_rollups_of_a_timeline_per_minute() {
    use crate::shared_open::SharedOpenBlock;
    use crate::view::StoreView;
    let dir = TestDir::new("bench-label-rollups");
    let fill = Instant::now();
    let (_w, end) = label_store(&dir, 30);
    let path = dir.join("perfy.db");
    println!(
        "BENCH label rollups: store filled in {:.1} s, {:.1} MB",
        fill.elapsed().as_secs_f64(),
        std::fs::metadata(&path).map_or(0, |m| m.len()) as f64 / 1e6
    );
    let today = rollup::day_start(ts(end));
    let shared = std::sync::Arc::new(SharedOpenBlock::new());
    for (views, kept) in [
        ("views without the shared state", false),
        ("views on the shared state", true),
    ] {
        for (label, from) in [
            ("today, 00:00 to 23:30 UTC", today),
            ("31 days", ts(end - 31 * DAY)),
        ] {
            let request = || {
                let view = if kept {
                    StoreView::open_shared(&path, &shared)
                } else {
                    StoreView::open(&path)
                }
                .expect("view");
                view.skipped_stage_rows().expect("replay");
                let mut read = None;
                let time = timed(|| {
                    read = Some(
                        view.label_rollups(Level::L1, from, ts(end))
                            .expect("rollups"),
                    );
                });
                (time, read.expect("read"))
            };
            let (first, read) = request();
            let seconds: u64 = read
                .days
                .iter()
                .flat_map(|d| &d.buckets)
                .map(|b| u64::from(b.seconds))
                .sum();
            println!(
                "BENCH label rollups per minute, {label}, {views}: first request {:.1} ms ({} days, {seconds} \
                 labelled seconds)",
                first.as_secs_f64() * 1e3,
                read.days.len()
            );
            bench(
                &format!("label rollups per minute, {label}, {views}"),
                20,
                || request().0,
            );
        }
    }
    let stats = shared.sealed_label_day_stats();
    println!(
        "BENCH kept sealed part of the label rollups: {} hits, {} misses, {} entries, {:.2} MiB",
        stats.hits,
        stats.misses,
        stats.entries,
        stats.bytes as f64 / f64::from(1 << 20)
    );
}

/// The groups of the store of [`slow_bench_export_requests_of_a_day`] besides the labels: id, sampling period (µs) and
/// series. With the classifier's 26 label series every second, 488 series: as many as the development PC's catalogue
/// held for item 506 (240 every second, 122 every 2 s and 100 every 5 s, the last two sealed daily).
const EXPORT_GROUPS: [(GroupId, i64, usize); 3] = [
    (GroupId(1), SECOND, 240),
    (GroupId(2), 2 * SECOND, 122),
    (GroupId(3), 5 * SECOND, 100),
];

/// The next sample of the `k`-th series of a group after `v`: nearly constant (a new level about every 10 minutes), a
/// walk of up to 3 LSB, a walk of up to 100 LSB, random in 0-1,000 LSB (a processor's busy share) or a counter, by
/// `k`; one sample in a hundred invalid for every seventh series.
fn export_sample(rng: &mut Rng, k: usize, v: &mut i64) -> Option<f64> {
    *v = match k % 5 {
        0 if rng.chance(1.0 / 600.0) => rng.range_i64(0, 1_000),
        0 => *v,
        1 => (*v + rng.range_i64(-3, 3)).clamp(0, 1_000),
        2 => (*v + rng.range_i64(-100, 100)).clamp(0, 1_000),
        3 => rng.range_i64(0, 1_000),
        _ => *v + rng.range_i64(0, 50),
    };
    (!k.is_multiple_of(7) || !rng.chance(0.01)).then_some(*v as f64 / 10.0)
}

/// Writes the store of [`slow_bench_export_requests_of_a_day`] into `db` through the writer, from `start` (a UTC
/// midnight) to `end` (µs; [`EXPORT_GROUPS`] and the classifier's label series with real-looking workloads,
/// `testutil::LabelGen`), then runs the daily job at `end`: the days before the day of `end` are compacted (the groups
/// sampled every second) and rolled up; the last hours are in the open block, staged.
fn export_store(db: &std::path::Path, start: i64, end: i64) -> Writer {
    use crate::testutil::{LABEL_GROUP, LabelGen, classifier_labels, label_gen_frame};
    let conn = crate::db::open(db, crate::db::Access::ReadWrite).expect("open");
    let policy = StagePolicy {
        interval_us: 600 * SECOND,
        max_pending_samples: 1 << 22,
        ..StagePolicy::default()
    };
    let mut w = Writer::new(conn, policy);
    let mut groups: Vec<(GroupId, i64, Vec<SeriesId>)> = Vec::new();
    let mut n = 0usize;
    for (g, period, count) in EXPORT_GROUPS {
        w.register_group(g, &format!("every {} s", period / SECOND), period)
            .expect("group");
        let ids = (0..count)
            .map(|_| {
                n += 1;
                w.register_series(&desc(&format!("export.m{n}"), 0.1), g, ts(start))
                    .expect("series")
            })
            .collect();
        groups.push((g, period, ids));
    }
    w.register_group(LABEL_GROUP, "labels", SECOND)
        .expect("label group");
    let labels: Vec<SeriesId> = classifier_labels()
        .iter()
        .map(|d| {
            w.register_series(&d.desc(), LABEL_GROUP, ts(start))
                .expect("label series")
        })
        .collect();
    let mut workloads = LabelGen::new(506);
    let mut rng = Rng::new(506);
    let mut values: Vec<Vec<i64>> = groups
        .iter()
        .map(|(_, _, ids)| vec![500; ids.len()])
        .collect();
    let mut t = start;
    while t < end {
        for ((g, period, ids), v) in groups.iter().zip(values.iter_mut()) {
            if t % period == 0 {
                let samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = ids
                    .iter()
                    .zip(v.iter_mut())
                    .enumerate()
                    .map(|(k, (id, v))| (*id, export_sample(&mut rng, k, v), SampleFlags::NONE))
                    .collect();
                w.accept(&frame(*g, t, &samples)).expect("accept");
            }
        }
        w.accept(&label_gen_frame(LABEL_GROUP, t, &labels, &mut workloads))
            .expect("accept");
        t += SECOND;
    }
    w.stage().expect("stage");
    w.run_daily(ts(end), &JobPolicy::default())
        .expect("daily job");
    w
}

/// Item 506 (F6 of the performance hunt of 2026-12-20): the store reads of `perfy export`'s requests for a compacted
/// day of every series of [`export_store`] (488 series; three days compacted, a fourth in progress): 12 windows of
/// 2 h, each asked in requests of 64 series with one column per second, every request on a view of its own on the
/// readers' shared state, as the collector serves them. A plain pass decodes each series' day block again for every
/// window; a kept pass reads through one `DecodedBlocks` across its requests, as a pipe connection keeps them. Prints
/// the time of the plain and kept passes, run alternately (16 MiB, the collector's bound), and for budgets of 8 MiB to
/// 128 MiB the time, the decodes (a plain pass counted through blocks with no room) and the most bytes kept. Every
/// pass gives the same answers. With `PERFY_EXPORT_MEASURE_DIR` set, the store is written there, dated up to now
/// (`<dir>\perfy.db`), for a console host to serve `perfy export` from ([overhead.md](../../../docs/dev/overhead.md)
/// §4.5).
#[test]
fn slow_bench_export_requests_of_a_day() {
    use crate::kept_blocks::DecodedBlocks;
    use crate::shared_open::SharedOpenBlock;
    use crate::view::StoreView;
    use std::sync::Arc;
    let keep = std::env::var_os("PERFY_EXPORT_MEASURE_DIR").map(std::path::PathBuf::from);
    let temp = TestDir::new("bench-export");
    let (db, today, end) = match &keep {
        Some(dir) => {
            std::fs::create_dir_all(dir).expect("measure directory");
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| i64::try_from(d.as_secs()).expect("now") * SECOND)
                .expect("now");
            (dir.join("perfy.db"), now - now.rem_euclid(DAY), now)
        }
        None => (
            temp.join("perfy.db"),
            BASE + 3 * DAY,
            BASE + 3 * DAY + 5 * HOUR,
        ),
    };
    let fill = Instant::now();
    drop(export_store(&db, today - 3 * DAY, end));
    println!(
        "BENCH export store: written in {:.1} s, {:.1} MB",
        fill.elapsed().as_secs_f64(),
        std::fs::metadata(&db).map_or(0, |m| m.len()) as f64 / 1e6
    );
    let ids: Vec<SeriesId> = StoreView::open(&db)
        .expect("view")
        .series()
        .expect("series")
        .iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(ids.len(), 488);
    let day = today - DAY;
    let shared = Arc::new(SharedOpenBlock::new());
    // One pass over the day's requests: its time and a digest of every answer.
    let pass = |mut kept: Option<&mut DecodedBlocks>| {
        let mut digest = 0u64;
        let mut fold = |v: u64| {
            digest = digest
                .rotate_left(5)
                .wrapping_add(v)
                .wrapping_mul(0x100_0000_01b3);
        };
        let started = Instant::now();
        for k in 0..12 {
            let (from, to) = (ts(day + k * 2 * HOUR), ts(day + (k + 1) * 2 * HOUR));
            for request in ids.chunks(64) {
                let view = StoreView::open_shared(&db, &shared).expect("view");
                for s in request {
                    let r = match kept.as_deref_mut() {
                        Some(kept) => view.query_series_kept(*s, (from, to), 7_200, kept),
                        None => view.query_series(*s, from, to, 7_200),
                    }
                    .expect("query");
                    assert_eq!(r.tier, Tier::Raw);
                    for c in &r.columns {
                        fold(u64::from(c.index));
                        for v in [c.first, c.min, c.max, c.last, c.mean] {
                            fold(v.to_bits());
                        }
                        fold(c.count);
                    }
                    for g in &r.gaps {
                        fold(g.from.micros() as u64 ^ (g.to.micros() as u64).rotate_left(32));
                    }
                }
            }
        }
        (started.elapsed(), digest)
    };
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let mut counted = DecodedBlocks::new(0);
    let (_, reference) = pass(Some(&mut counted));
    println!(
        "BENCH export requests of a day, 488 series: {} decodes without kept blocks",
        counted.decodes()
    );
    // The collector's bound per connection (`perfy-collector` `ipc::kept_reads::KEPT_BYTES`).
    const KEPT: usize = 16 << 20;
    for round in 1..=3 {
        let (plain, digest) = pass(None);
        assert_eq!(digest, reference, "plain pass {round}");
        let mut kept = DecodedBlocks::new(KEPT);
        let (time, digest) = pass(Some(&mut kept));
        assert_eq!(digest, reference, "kept pass {round}");
        println!(
            "BENCH export requests of a day, round {round}: plain {:.2} s, kept (16 MiB) {:.2} s ({build} build)",
            plain.as_secs_f64(),
            time.as_secs_f64()
        );
    }
    for mib in [8usize, 16, 32, 64, 128] {
        let mut kept = DecodedBlocks::new(mib << 20);
        let (time, digest) = pass(Some(&mut kept));
        assert_eq!(digest, reference, "{mib} MiB");
        println!(
            "BENCH export requests of a day, kept in {mib} MiB: {:.2} s, {} decodes, {:.1} MiB kept at most ({build} \
             build)",
            time.as_secs_f64(),
            kept.decodes(),
            kept.peak_bytes() as f64 / f64::from(1 << 20)
        );
    }
}

/// Item 541: the writer's start on an ordinary stage, to compare the row-by-row read with the earlier read of every
/// row into one vector. 200 series at 1 Hz with 16 process rows per tick, three hours of the open block staged
/// (about 1,800 stage rows, as many as a stage of a 4 h block holds late in its block), each start on a connection
/// of its own after the store was closed.
#[test]
fn slow_bench_writer_start_on_a_full_stage() {
    let dir = TestDir::new("bench-resume");
    {
        let (mut w, ids) = wide_writer(&dir, 200, StagePolicy::default());
        let mut rng = Rng::new(541);
        let mut values = vec![0i64; ids.len()];
        for t in 0..3 * 3_600 {
            desktop_tick(&mut w, &mut rng, &ids, &mut values, BASE + t * SECOND);
        }
        w.stage().expect("stage");
    }
    let path = dir.join("perfy.db");
    let rows: i64 = {
        let conn = crate::db::open(&path, crate::db::Access::ReadOnly).expect("reader");
        conn.query_row("SELECT count(*) FROM stage", [], |r| r.get(0))
            .expect("rows")
    };
    println!("BENCH writer start: {rows} stage rows");
    bench(&format!("writer start over {rows} stage rows"), 15, || {
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let start = Instant::now();
        let w = Writer::resume(conn, StagePolicy::default()).expect("resume");
        let took = start.elapsed();
        drop(w);
        took
    });
}

/// Item 543: the sealed reads that hold a block's rows at a time since then. The raw read of one 1 Hz series over a
/// day of six sealed 4 h blocks (`reader::read_samples`, no open block, nothing kept between reads), and the label
/// rollups of today from raw data at 23:30 UTC ([`label_store`] without days before today), on views without the
/// readers' shared state (today's sealed part computed at each request) and on views on it (the sealed rows read and
/// compared with the kept part at each request).
#[test]
fn slow_bench_sealed_reads_of_a_day() {
    use crate::shared_open::SharedOpenBlock;
    use crate::view::StoreView;
    let dir = TestDir::new("bench-sealed-reads");
    let (w, ids) = wide_writer(&dir, 1, StagePolicy::default());
    sealed_days(&w, &ids, BASE, 1, &mut Rng::new(543));
    let read = || {
        crate::reader::read_samples(w.connection(), None, ids[0], ts(BASE), ts(BASE + DAY))
            .expect("read")
            .1
    };
    assert_eq!(read().points.len(), 86_400);
    bench(
        "raw read of a day of six 4 h blocks, one series",
        200,
        || {
            timed(|| {
                std::hint::black_box(read());
            })
        },
    );
    let dir = TestDir::new("bench-sealed-reads-labels");
    let (_w, end) = label_store(&dir, 0);
    let path = dir.join("perfy.db");
    let today = rollup::day_start(ts(end));
    let shared = std::sync::Arc::new(SharedOpenBlock::new());
    for (views, kept) in [
        ("views without the shared state", false),
        ("views on the shared state", true),
    ] {
        let request = || {
            let view = if kept {
                StoreView::open_shared(&path, &shared)
            } else {
                StoreView::open(&path)
            }
            .expect("view");
            view.skipped_stage_rows().expect("replay");
            timed(|| {
                std::hint::black_box(
                    view.label_rollups(Level::L1, today, ts(end))
                        .expect("rollups"),
                );
            })
        };
        request();
        bench(&format!("label rollups of today, {views}"), 40, request);
    }
}

/// Security review queries-1: the parts of 20,000 gaps of 2 s of a raw read under 50,000 disk-full episodes that all
/// overlap them, as only a store that was tampered with holds (a request can hold ten times as many gaps), and of the
/// same gaps under one episode, as an ordinary store holds them.
#[test]
fn slow_bench_the_parts_of_many_gaps() {
    use crate::event::{Event, GapCauses, GapSlack};
    let gaps: Vec<_> = (0..20_000)
        .map(|k| (ts(BASE + 2 * k * SECOND), ts(BASE + 2 * (k + 1) * SECOND)))
        .collect();
    for (episodes, runs) in [(1i64, 15), (50_000, 3)] {
        let events: Vec<Event> = (0..episodes)
            .map(|k| Event::DiskFull {
                ts: ts(BASE - 1 - k),
                until: ts(BASE + DAY + k),
                dropped_frames: 0,
            })
            .collect();
        let causes = GapCauses::new(&events);
        let slack = GapSlack {
            window_us: 60 * SECOND,
            join_us: SECOND,
        };
        bench(
            &format!("the parts of 20,000 gaps, {episodes} disk-full episode(s) over them"),
            runs,
            || {
                timed(|| {
                    for (from, to) in &gaps {
                        std::hint::black_box(causes.parts(*from, *to, slack));
                    }
                })
            },
        );
    }
}

/// Security review queries-2: two reads of one series through kept blocks of 16 MiB over a day that holds 60,000 blocks
/// of its group, each with one tick and no chunk of the series, as only a store that was tampered with holds.
#[test]
fn slow_bench_reads_of_a_day_of_many_tiny_blocks_through_kept_blocks() {
    use crate::kept_blocks::DecodedBlocks;
    let dir = TestDir::new("bench-tiny-blocks");
    let (w, ids) = wide_writer(&dir, 1, StagePolicy::default());
    let conn = w.connection();
    conn.execute_batch("BEGIN").expect("begin");
    for k in 0..60_000i64 {
        let start = BASE + k * SECOND;
        let blob = crate::ticks::encode_ticks(&[ts(start)]).expect("ticks");
        conn.execute(
            "INSERT INTO raw_ticks (sample_group, block_start, tick_count, data) VALUES (1, ?1, 1, ?2)",
            (start, blob),
        )
        .expect("row");
    }
    conn.execute_batch("COMMIT").expect("commit");
    let view = crate::view::StoreView::open(&dir.join("perfy.db")).expect("view");
    let mut kept = DecodedBlocks::new(16 << 20);
    bench("a day of 60,000 blocks of one tick, kept blocks", 3, || {
        timed(|| {
            let read = view
                .read_series_kept(ids[0], ts(BASE), ts(BASE + DAY), &mut kept)
                .expect("read");
            assert_eq!(read.points.len(), 60_000);
        })
    });
    println!("BENCH kept: {} bytes counted", kept.bytes());
}
