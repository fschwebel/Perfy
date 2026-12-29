//! Tiered query tests: tier rule, raw envelopes and gaps against the oracle, tier containment, on-the-fly
//! rollups of the current day, retention horizons, and the raw tier read through blocks kept across views (item
//! 506).

use super::*;
use crate::m4::tests::naive;
use crate::shared_open::SharedOpenBlock;
use crate::testutil::{
    BASE, DAY, HOUR, Oracle, SECOND, fixture, frame, no_flush, random_frame, ts,
};
use crate::view::StoreView;
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_testkit::{Rng, TestDir, check};
use std::collections::BTreeMap;

const MINUTE: i64 = 60 * SECOND;

#[test]
fn the_tier_rule_gives_the_research_thresholds() {
    let px = 1920;
    assert_eq!(tier_for_span(SECOND, DAY, px), Tier::Raw);
    assert_eq!(tier_for_span(SECOND, 26 * HOUR, px), Tier::Raw);
    assert_eq!(tier_for_span(SECOND, 27 * HOUR, px), Tier::L1);
    assert_eq!(tier_for_span(SECOND, 66 * DAY, px), Tier::L1);
    assert_eq!(tier_for_span(SECOND, 67 * DAY, px), Tier::L2);
    assert_eq!(tier_for_span(SECOND, 3650 * DAY, px), Tier::L2);
    // Fewer columns or a faster series move to rollups sooner; a slow series stays raw longer.
    assert_eq!(tier_for_span(SECOND, 2 * HOUR, 100), Tier::L1);
    assert_eq!(tier_for_span(SECOND / 2, 14 * HOUR, px), Tier::L1);
    assert_eq!(tier_for_span(MINUTE, 60 * DAY, px), Tier::Raw);
}

/// Item 311: the margins of a result's gaps, (window, join) in seconds by tier and period. The join is 2.5 periods and
/// at least a minute on every tier; the window is the join, and at least a bucket on a rollup tier, so the hour tier
/// finds the events an hour away while the join stays that of the period.
#[test]
fn the_gap_margins_follow_the_period_and_the_tier() {
    let margins = |tier: Tier, period_us: i64| {
        let slack = QueryResult {
            tier,
            period_us,
            columns: Vec::new(),
            gaps: Vec::new(),
            corrupt: Vec::new(),
            rolled_from: Timestamp::from_secs(0),
            raw_from: Timestamp::from_secs(0),
        }
        .gap_slack();
        (slack.window_us / SECOND, slack.join_us / SECOND)
    };
    assert_eq!(
        [
            margins(Tier::Raw, SECOND),
            margins(Tier::L1, SECOND),
            margins(Tier::L2, SECOND),
            margins(Tier::Raw, 30 * SECOND),
            margins(Tier::L1, 30 * SECOND),
            margins(Tier::L2, MINUTE),
            margins(Tier::Raw, 10 * MINUTE),
            margins(Tier::Raw, 0),
            margins(Tier::Raw, i64::MAX),
        ],
        [
            (60, 60),
            (60, 60),
            (3_600, 60),
            (75, 75),
            (75, 75),
            (3_600, 150),
            (1_500, 1_500),
            (60, 60),
            (i64::MAX / 2 / SECOND, i64::MAX / 2 / SECOND),
        ]
    );
}

fn policy() -> StagePolicy {
    StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    }
}

/// Naive gaps of the raw tier: consecutive ticks of the group in `[from, to)` (and the range ends) further
/// apart than 1.5 periods, one gap per pair: two gaps that touch at a tick stay apart (item 548).
fn naive_gaps(ticks: &[i64], from: i64, to: i64, period: i64) -> Vec<Gap> {
    let inside: Vec<i64> = ticks
        .iter()
        .copied()
        .filter(|t| *t >= from && *t < to)
        .collect();
    let mut edges = vec![from];
    edges.extend(&inside);
    edges.push(to);
    let mut gaps: Vec<Gap> = Vec::new();
    for (i, w) in edges.windows(2).enumerate() {
        let last = i + 2 == edges.len();
        let long = w[1] - w[0] > period * 3 / 2;
        if long || (inside.is_empty() && last) {
            let (a, b) = (w[0], w[1]);
            if a < b {
                gaps.push(Gap {
                    from: ts(a),
                    to: ts(b),
                });
            }
        }
    }
    gaps
}

/// Random frames with seals, a restart and the open block; random short ranges on the raw tier equal
/// the naive M4 envelope and the naive gaps of the oracle.
#[test]
fn raw_queries_equal_the_m4_oracle() {
    check("query-raw-oracle", 8, |rng, case| {
        let dir = TestDir::new("query-raw");
        let (mut w, series) = fixture(dir.path(), policy());
        no_flush(&w);
        let mut oracle = Oracle::default();
        let mut clock: BTreeMap<GroupId, (i64, bool)> = BTreeMap::new();
        let start = BASE + 4 * HOUR - rng.range_i64(0, 600) * SECOND;
        for i in 0..3000 {
            let (g, period) = crate::testutil::GROUPS[rng.below(3) as usize];
            let group = GroupId(g);
            let (t, jumped) = clock.entry(group).or_insert((start, false));
            // A jump after a jump leaves a lone tick between two holes (item 548).
            *jumped = rng.chance(0.01) || (*jumped && rng.chance(0.5));
            *t += if *jumped {
                rng.range_i64(1, 5 * 3600) * SECOND
            } else {
                period
            };
            let f = random_frame(rng, group, *t, &series[&group]);
            oracle.accept(&f);
            w.accept(&f).map_err(|e| e.to_string())?;
            if i == 1500 {
                w.stage().map_err(|e| e.to_string())?;
                drop(w);
                w = fixture(dir.path(), policy()).0;
                no_flush(&w);
            }
        }
        let end = clock.values().map(|c| c.0).max().unwrap_or(start);
        for _ in 0..30 {
            let (g, period) = crate::testutil::GROUPS[rng.below(3) as usize];
            let group = GroupId(g);
            let s = series[&group][rng.below(3) as usize];
            let from = rng.range_i64(start - HOUR, end);
            let to = from + rng.range_i64(1, 3 * HOUR);
            let px = [1, 7, 300, 1920][rng.below(4) as usize];
            let ticks: Vec<i64> = oracle
                .data
                .get(&group)
                .map_or(Vec::new(), |d| d.iter().map(|(t, _)| t.micros()).collect());
            let items: Vec<crate::m4::Item> = oracle
                .data
                .get(&group)
                .into_iter()
                .flatten()
                .filter_map(|(t, samples)| {
                    samples
                        .get(&s)
                        .and_then(|x| x.value)
                        .map(|v| crate::m4::Item::point(*t, v as f64))
                })
                .collect();
            let result = query_tier(
                w.connection(),
                Some(w.block()),
                s,
                ts(from),
                ts(to),
                px,
                Tier::Raw,
            )
            .map_err(|e| e.to_string())?;
            if result.columns != naive(from, to, px, &items) {
                return Err(format!(
                    "case {case}: series {} [{from}, {to}) px {px}: columns differ",
                    s.0
                ));
            }
            let expected_gaps = naive_gaps(&ticks, from, to, period);
            if result.gaps != expected_gaps {
                return Err(format!(
                    "case {case}: gaps {:?}, expected {expected_gaps:?}",
                    result.gaps
                ));
            }
        }
        Ok(())
    });
}

/// Two days of a 1 Hz random walk on series 0 of group 1, with a hole from 05:00 to 08:00 on day 1; the
/// daily job has run at 00:05 on day 2. Day 2 has ten minutes of data in the open block.
fn two_days(dir: &TestDir) -> (Writer, SeriesId) {
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    let mut rng = Rng::new(17);
    let mut v = 0i64;
    let hole = (BASE + DAY + 5 * HOUR)..(BASE + DAY + 8 * HOUR);
    let mut t = BASE;
    while t < BASE + 2 * DAY + 10 * MINUTE {
        if !hole.contains(&t) {
            v += rng.range_i64(-3, 3);
            w.accept(&frame(
                GroupId(1),
                t,
                &[(s, Some(v as f64), SampleFlags::NONE)],
            ))
            .expect("accept");
        }
        if t == BASE + 2 * DAY + 5 * MINUTE {
            w.run_daily(ts(t), &crate::jobs::JobPolicy::default())
                .expect("daily job");
        }
        t += SECOND;
    }
    (w, s)
}

fn columns(w: &Writer, s: SeriesId, from: i64, to: i64, px: u32, tier: Tier) -> QueryResult {
    query_tier(
        w.connection(),
        Some(w.block()),
        s,
        ts(from),
        ts(to),
        px,
        tier,
    )
    .expect("query")
}

/// `r` without the parts it names (`rolled_from`, `raw_from`, item 584): the envelope, for the tests that compare a
/// day computed from raw samples with its stored rollup.
fn envelope(mut r: QueryResult) -> QueryResult {
    r.rolled_from = Timestamp::from_secs(0);
    r.raw_from = Timestamp::from_secs(0);
    r
}

/// With columns aligned on whole buckets, every tier gives the same columns with the same minimum and
/// maximum; first and last of a coarser tier lie within them.
#[test]
fn coarser_tiers_contain_finer_ones() {
    let dir = TestDir::new("query-containment");
    let (w, s) = two_days(&dir);
    for (from, hours) in [
        (BASE + 3 * HOUR, 8),
        (BASE + DAY, 24),
        (BASE + 20 * HOUR, 30),
    ] {
        let to = from + hours * HOUR;
        for (px, tiers) in [
            (hours as u32, [Tier::Raw, Tier::L1, Tier::L2]),
            (hours as u32 * 60, [Tier::Raw, Tier::L1, Tier::L1]),
        ] {
            let results: Vec<QueryResult> = tiers
                .iter()
                .map(|t| columns(&w, s, from, to, px, *t))
                .collect();
            let raw = &results[0];
            assert!(!raw.columns.is_empty());
            for coarse in &results[1..] {
                assert_eq!(
                    coarse.columns.len(),
                    raw.columns.len(),
                    "{:?} px {px}",
                    coarse.tier
                );
                for (c, f) in coarse.columns.iter().zip(&raw.columns) {
                    assert_eq!(
                        (c.index, c.min, c.max, c.count),
                        (f.index, f.min, f.max, f.count),
                        "{:?} px {px}",
                        coarse.tier
                    );
                    assert!(
                        c.min <= c.first && c.first <= c.max && c.min <= c.last && c.last <= c.max
                    );
                }
            }
        }
    }
}

/// The current day (not rolled up yet) is computed on the fly with the same result the daily job stores.
#[test]
fn rollups_of_the_current_day_are_computed_on_the_fly() {
    let dir = TestDir::new("query-on-the-fly");
    let (mut w, s) = two_days(&dir);
    let from = BASE + DAY + 12 * HOUR;
    let to = BASE + 2 * DAY + HOUR;
    let before: Vec<QueryResult> = [Tier::L1, Tier::L2]
        .iter()
        .map(|t| envelope(columns(&w, s, from, to, 37, *t)))
        .collect();
    // Day 2 (00:00-00:10) falls in column 34 of 37 (each 21 min 5 s wide).
    assert_eq!(
        before[0].columns.last().map(|c| c.index),
        Some(34),
        "today's minutes are in the result"
    );
    w.run_daily(
        ts(BASE + 3 * DAY + 5 * MINUTE),
        &crate::jobs::JobPolicy::default(),
    )
    .expect("daily job");
    let after: Vec<QueryResult> = [Tier::L1, Tier::L2]
        .iter()
        .map(|t| envelope(columns(&w, s, from, to, 37, *t)))
        .collect();
    assert_eq!(before, after);
}

#[test]
fn rollup_tiers_report_empty_buckets_as_gaps() {
    let dir = TestDir::new("query-gaps");
    let (w, s) = two_days(&dir);
    let from = BASE + DAY;
    let to = BASE + 2 * DAY + 10 * MINUTE;
    let hole = Gap {
        from: ts(BASE + DAY + 5 * HOUR),
        to: ts(BASE + DAY + 8 * HOUR),
    };
    let raw = columns(&w, s, from, to, 100, Tier::Raw);
    // On the raw tier a gap runs from the last tick before it to the first tick after it.
    assert_eq!(
        raw.gaps,
        [Gap {
            from: ts(hole.from.micros() - SECOND),
            to: hole.to
        }]
    );
    let l1 = columns(&w, s, from, to, 100, Tier::L1);
    assert_eq!(l1.gaps, [hole]);
    let l2 = columns(&w, s, from, to, 100, Tier::L2);
    assert_eq!(l2.gaps, [hole]);
    // A partial first bucket still counts: an L2 query from 00:30 includes the 00:00 bucket's values.
    let partial = columns(&w, s, BASE + 30 * MINUTE, BASE + HOUR, 1, Tier::L2);
    let full = columns(&w, s, BASE, BASE + HOUR, 1, Tier::L2);
    assert_eq!(partial.columns, full.columns);
    assert_eq!(partial.columns.len(), 1);
}

/// A 1 s series of group 1 with samples from 0 s to 59 s, one lone sample at 200 s and samples from 400 s to 459 s
/// after `BASE`: a hole on each side of the lone tick, each longer than 1.5 periods and than two minute buckets.
fn lone_tick(dir: &TestDir) -> (Writer, SeriesId) {
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    let seconds = (0..60).chain([200]).chain(400..460);
    for t in seconds {
        w.accept(&frame(
            GroupId(1),
            BASE + t * SECOND,
            &[(s, Some(1.0), SampleFlags::NONE)],
        ))
        .expect("accept");
    }
    (w, s)
}

/// Item 548: on the raw tier, the holes on each side of a lone tick are two gaps that touch at it, so the tick's
/// sample lies outside both; before, they were merged into one gap over the sample.
#[test]
fn a_lone_tick_between_two_raw_holes_keeps_two_gaps() {
    let dir = TestDir::new("query-lone-raw");
    let (w, s) = lone_tick(&dir);
    let raw = columns(&w, s, BASE, BASE + 460 * SECOND, 46, Tier::Raw);
    let gap = |a: i64, b: i64| Gap {
        from: ts(BASE + a * SECOND),
        to: ts(BASE + b * SECOND),
    };
    assert_eq!(raw.gaps, [gap(59, 200), gap(200, 400)]);
}

/// Item 548: the rollup tiers still merge the empty buckets that touch: around the lone tick, the minute tier gives
/// one gap per run of empty minutes, not one per minute.
#[test]
fn rollup_runs_of_empty_buckets_stay_merged_around_a_lone_tick() {
    let dir = TestDir::new("query-lone-l1");
    let (w, s) = lone_tick(&dir);
    let l1 = columns(&w, s, BASE, BASE + 7 * MINUTE, 7, Tier::L1);
    let gap = |a: i64, b: i64| Gap {
        from: ts(BASE + a * MINUTE),
        to: ts(BASE + b * MINUTE),
    };
    assert_eq!(l1.gaps, [gap(1, 3), gap(4, 6)]);
}

/// POWER-COVERAGE: an hour bucket with ten minutes of samples is no gap on the rollup tiers, but its column counts
/// 600 samples of a 1 s series, so the time its data covers is 600 s, the same on every tier.
#[test]
fn a_partly_filled_bucket_counts_only_its_samples() {
    let dir = TestDir::new("query-count");
    let (w, s) = two_days(&dir);
    let (from, to) = (BASE + 2 * DAY, BASE + 2 * DAY + HOUR);
    for tier in [Tier::Raw, Tier::L1, Tier::L2] {
        let r = columns(&w, s, from, to, 1, tier);
        let covered = r.columns[0].count as i64 * r.period_us;
        assert_eq!((r.period_us, covered), (SECOND, 600 * SECOND), "{tier:?}");
        if tier == Tier::L2 {
            assert_eq!(r.gaps, [], "the bucket with data is no gap");
        }
    }
}

#[test]
fn query_series_picks_the_tier_and_respects_retention() {
    let dir = TestDir::new("query-choice");
    let (w, s) = two_days(&dir);
    let q = |from: i64, to: i64| {
        query_series(w.connection(), Some(w.block()), s, ts(from), ts(to), 1920).expect("query")
    };
    assert_eq!(q(BASE, BASE + HOUR).tier, Tier::Raw);
    assert_eq!(q(BASE, BASE + 2 * DAY).tier, Tier::L1);
    assert_eq!(q(BASE - 100 * DAY, BASE + 2 * DAY).tier, Tier::L2);
    // Raw data before the retention mark is gone: the same short range then comes from L1, and from L2
    // once L1 is gone too.
    let set = |key: &str, t: i64| {
        w.connection()
            .execute(
                "INSERT OR REPLACE INTO job_state (name, done_until) VALUES (?1, ?2)",
                (key, t),
            )
            .expect("mark");
    };
    set(RETENTION_RAW_KEY, BASE + DAY);
    assert_eq!(q(BASE, BASE + HOUR).tier, Tier::L1);
    assert_eq!(q(BASE + DAY, BASE + DAY + HOUR).tier, Tier::Raw);
    set(RETENTION_L1_KEY, BASE + DAY);
    assert_eq!(q(BASE, BASE + HOUR).tier, Tier::L2);
    assert!(matches!(
        query_series(w.connection(), None, s, ts(BASE), ts(BASE), 10),
        Err(QueryError::M4(M4Error::EmptyRange))
    ));
}

/// Item 584 (BC-977): a query names where it read stored rollups and where raw data (`rolled_from`, `raw_from`): the
/// raw tier reads raw data over its whole range; a rollup tier reads the rolled-up days (before the daily job's rollup
/// mark, here the third day) from their rollups and the others from raw data, and the days its retention deleted from
/// neither.
#[test]
fn a_query_names_where_it_read_rollups_and_raw_data() {
    let dir = TestDir::new("query-parts");
    let (w, s) = two_days(&dir);
    let parts = |from: i64, to: i64, tier: Tier| {
        let r = columns(&w, s, from, to, 24, tier);
        (r.rolled_from.micros(), r.raw_from.micros())
    };
    let end = BASE + 2 * DAY + 10 * MINUTE;
    let third = BASE + 2 * DAY;
    w.connection()
        .execute(
            "INSERT OR REPLACE INTO job_state (name, done_until) VALUES (?1, ?2)",
            (RETENTION_L2_KEY, BASE + DAY),
        )
        .expect("mark");
    assert_eq!(
        [
            parts(BASE + HOUR, BASE + 2 * HOUR, Tier::Raw),
            parts(BASE + HOUR, end, Tier::L1),
            parts(BASE + HOUR, BASE + DAY, Tier::L1),
            parts(third + MINUTE, end, Tier::L1),
            parts(BASE + HOUR, end, Tier::L2),
        ],
        [
            (BASE + HOUR, BASE + HOUR),
            (BASE + HOUR, third),
            (BASE + HOUR, BASE + DAY),
            (third + MINUTE, third + MINUTE),
            (BASE + DAY, third),
        ]
    );
}

/// Item 610 (BC-977): with a rollup mark and a retention mark that are not midnights (a damaged or edited store; the
/// daily job writes midnights), the parts a query names start on the day boundaries its day loop used: the day that
/// holds the retention mark starts before it and reads as a gap, and the day that holds the rollup mark starts before
/// it and reads its stored rollup, so the rollups start at the next midnight after the first mark and the raw data at
/// the next midnight after the second, not at the marks themselves.
#[test]
fn a_query_names_its_parts_on_the_day_boundaries_it_read_by() {
    let dir = TestDir::new("query-parts-off-midnight");
    let (w, s) = two_days(&dir);
    let set = |key: &str, t: i64| {
        w.connection()
            .execute(
                "INSERT OR REPLACE INTO job_state (name, done_until) VALUES (?1, ?2)",
                (key, t),
            )
            .expect("mark");
    };
    set(RETENTION_L2_KEY, BASE + 2 * HOUR);
    set(ROLLUP_KEY, BASE + DAY + 10 * HOUR);
    let end = BASE + 2 * DAY + 10 * MINUTE;
    let r = columns(&w, s, BASE + HOUR, end, 24, Tier::L2);
    assert_eq!(
        (r.rolled_from.micros(), r.raw_from.micros()),
        (BASE + DAY, BASE + 2 * DAY)
    );
}

/// BC-66: client ranges at the ends of the `i64` range are refused before any arithmetic (they used to
/// overflow in `day_start` and `block_start`); ranges at the ends of the accepted window are answered.
#[test]
fn ranges_outside_the_accepted_window_are_refused_without_a_panic() {
    let dir = TestDir::new("query-extremes");
    let (w, s) = two_days(&dir);
    let (min, max) = (QUERY_MIN.micros(), QUERY_MAX.micros());
    for (from, to) in [
        (i64::MIN, 0),
        (i64::MIN, i64::MIN + 1),
        (i64::MIN, i64::MAX),
        (i64::MAX - 1, i64::MAX),
        (0, BASE),
        (min - 1, min + HOUR),
        (max - HOUR, max + 1),
    ] {
        for tier in [Tier::Raw, Tier::L1, Tier::L2] {
            assert!(
                matches!(
                    query_tier(
                        w.connection(),
                        Some(w.block()),
                        s,
                        ts(from),
                        ts(to),
                        8,
                        tier
                    ),
                    Err(QueryError::Range { .. })
                ),
                "{from}..{to} {tier:?}"
            );
        }
        assert!(
            matches!(
                query_series(w.connection(), Some(w.block()), s, ts(from), ts(to), 1920),
                Err(QueryError::Range { .. })
            ),
            "{from}..{to}"
        );
    }
    for (from, to) in [(min, min + HOUR), (max - 2 * DAY, max)] {
        for tier in [Tier::Raw, Tier::L1, Tier::L2] {
            let r = query_tier(
                w.connection(),
                Some(w.block()),
                s,
                ts(from),
                ts(to),
                8,
                tier,
            )
            .expect("a range at the edge of the window");
            assert!(r.columns.is_empty(), "{tier:?}");
            assert_eq!(
                r.gaps,
                [Gap {
                    from: ts(from),
                    to: ts(to)
                }],
                "{tier:?}"
            );
        }
    }
}

/// BC-66: the block and day starts of the oldest representable times saturate instead of overflowing.
#[test]
fn block_and_day_starts_saturate_at_the_oldest_representable_time() {
    use crate::rollup::day_start;
    use crate::seal::{BLOCK_DAY_US, block_start};
    // The first whole day starts this far after i64::MIN; everything before it is the partial day.
    let first_day = i64::MIN + (DAY - i64::MIN.rem_euclid(DAY));
    for t in [i64::MIN, i64::MIN + 1, first_day - 1] {
        assert_eq!(day_start(ts(t)), ts(i64::MIN), "{t}");
        assert_eq!(block_start(ts(t), BLOCK_DAY_US), ts(i64::MIN), "{t}");
    }
    assert_eq!(day_start(ts(first_day)), ts(first_day));
    assert_eq!(day_start(ts(first_day + 1)), ts(first_day));
    assert_eq!(day_start(ts(i64::MAX)).micros() % DAY, 0);
    assert_eq!(day_start(ts(BASE + HOUR)), ts(BASE));
}

/// DEC-125 (BC-550): IMPLAUSIBLE samples round-trip through sealed chunks with their value and flag, and enter
/// no query tier and no rollup (min, max, mean and count); before, a 6553.5 reading became every tier's maximum.
#[test]
fn implausible_samples_are_kept_but_enter_no_tier_and_no_rollup() {
    let dir = TestDir::new("query-implausible");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    let mut t = BASE;
    let mut flagged = 0;
    while t < BASE + 2 * HOUR {
        let n = (t - BASE) / SECOND;
        let (v, flags) = if n % 7 == 3 {
            flagged += 1;
            (6553.0, SampleFlags::IMPLAUSIBLE)
        } else {
            (40.0 + (n % 5) as f64, SampleFlags::NONE)
        };
        w.accept(&frame(GroupId(1), t, &[(s, Some(v), flags)]))
            .expect("accept");
        t += SECOND;
    }
    w.run_daily(
        ts(BASE + DAY + 5 * MINUTE),
        &crate::jobs::JobPolicy::default(),
    )
    .expect("daily job");
    let (_, read) = crate::reader::read_samples(
        w.connection(),
        Some(w.block()),
        s,
        ts(BASE),
        ts(BASE + 2 * HOUR),
    )
    .expect("read");
    let kept: Vec<_> = read
        .points
        .iter()
        .filter(|(_, p)| p.flags == SampleFlags::IMPLAUSIBLE)
        .collect();
    assert_eq!(kept.len(), flagged, "every flagged sample is kept");
    assert!(
        kept.iter()
            .all(|(_, p)| p.value == Some(6553) && p.usable().is_none())
    );
    for tier in [Tier::Raw, Tier::L1, Tier::L2] {
        let r = columns(&w, s, BASE, BASE + 2 * HOUR, 2, tier);
        assert_eq!(r.columns.len(), 2, "{tier:?}");
        for c in &r.columns {
            assert!(c.max <= 44.0 && c.min >= 40.0, "{tier:?}: {c:?}");
        }
    }
    let stored = crate::rollup::load(w.connection(), s, Level::L1, ts(BASE), ts(BASE + DAY))
        .expect("rollups");
    let rows: Vec<_> = stored
        .days
        .iter()
        .flat_map(|(_, r)| r.rows.iter().filter(|row| row.count > 0))
        .collect();
    assert_eq!(rows.len(), 120, "two hours of minutes");
    let counted: u64 = rows.iter().map(|row| u64::from(row.count)).sum();
    assert_eq!(
        counted as usize,
        7200 - flagged,
        "flagged samples are not counted"
    );
}

/// The queries of two series over the two days `[BASE, end)` through `view`: hour buckets over both days, minute
/// buckets from day 0 20:00 on.
fn two_day_queries(view: &StoreView, series: [SeriesId; 2], end: i64) -> Vec<QueryResult> {
    let mut results = Vec::new();
    for s in series {
        for (from, px, tier) in [(BASE, 33, Tier::L2), (BASE + 20 * HOUR, 40, Tier::L1)] {
            let r = view.query_series(s, ts(from), ts(end), px).expect("query");
            assert_eq!(r.tier, tier);
            assert!(!r.columns.is_empty());
            results.push(r);
        }
    }
    results
}

/// P-F14 of the 0.2.4 audit: the sealed part of a day without a stored rollup is computed once for the views of
/// a database. One sample per minute from day 0 00:00 to day 1 09:00, no daily job: both days are computed from
/// raw samples. The first view computes each series, level and day (8 misses); a second view of the same
/// snapshot reads them from the cache (8 hits); after a seal of the 08:00 block of day 1, day 0 is still read
/// from the cache and day 1 is computed again. Every answer equals the answer of a view without the cache.
#[test]
fn the_sealed_part_of_a_day_is_computed_once_for_the_views_of_a_database() {
    let dir = TestDir::new("query-sealed-days");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let pair = [series[&GroupId(1)][0], series[&GroupId(1)][1]];
    let fill = |w: &mut Writer, from: i64, to: i64| {
        let mut t = from;
        while t < to {
            let m = (t - BASE) / MINUTE;
            w.accept(&frame(
                GroupId(1),
                t,
                &[
                    (pair[0], Some((m % 50) as f64), SampleFlags::NONE),
                    (pair[1], (m % 3 == 0).then_some(1.0), SampleFlags::NONE),
                ],
            ))
            .expect("accept");
            t += MINUTE;
        }
        w.stage().expect("flush");
    };
    let path = dir.join("perfy.db");
    let shared = Arc::new(SharedOpenBlock::new());
    let stats = |shared: &SharedOpenBlock| {
        let s = shared.sealed_day_stats();
        (s.hits, s.misses)
    };
    let mut end = BASE + DAY + 9 * HOUR;
    fill(&mut w, BASE, end);
    let plain = two_day_queries(&StoreView::open(&path).expect("view"), pair, end);
    let first = StoreView::open_shared(&path, &shared).expect("view");
    assert_eq!(two_day_queries(&first, pair, end), plain);
    assert_eq!(stats(&shared), (0, 8));
    let second = StoreView::open_shared(&path, &shared).expect("view");
    assert_eq!(two_day_queries(&second, pair, end), plain);
    assert_eq!(stats(&shared), (8, 8));
    drop((first, second));
    // Four more hours: the 08:00 block of day 1 is sealed, so the sealed part of day 1 grew.
    fill(&mut w, end, end + 4 * HOUR);
    end += 4 * HOUR;
    let plain = two_day_queries(&StoreView::open(&path).expect("view"), pair, end);
    let third = StoreView::open_shared(&path, &shared).expect("view");
    assert_eq!(two_day_queries(&third, pair, end), plain);
    assert_eq!(
        stats(&shared),
        (12, 12),
        "day 0 from the cache, day 1 computed"
    );
    // 24 hour buckets and 1 440 minute buckets of day 0, 12 and 720 of day 1, for two series.
    assert_eq!(
        shared.sealed_day_stats().buckets,
        2 * (24 + 1440 + 12 + 720)
    );
}

/// BC-3323 (item 516): a round of queries over more sealed buckets than the readers' cache holds, asked again in the
/// same order, finds what it kept. The series picker of Measurements asks every series of the catalogue over the page
/// range in one column, 64 series per request; over the 15-minute preset that is the minute tier, and in the 15
/// minutes after a seal the range starts before the new mark, so each series computes the sealed part of today. Here
/// 120 series of a 1 Hz group with one sample a minute from 00:00 to 20:10, asked over 19:55 to 20:10: 1 200 minute
/// buckets each, 144 000 in all, more than `MAX_BUCKETS`. Evicted in the order they were stored, the entries of each
/// request left before the next round asked for them, and the second round found none.
#[test]
fn a_round_of_more_sealed_days_than_the_cache_holds_finds_what_it_kept() {
    use crate::sealed_days::MAX_BUCKETS;
    let dir = TestDir::new("query-sealed-days-round");
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, policy());
    crate::testutil::no_flush(&w);
    w.register_group(GroupId(1), "1 Hz", SECOND).expect("group");
    let ids: Vec<SeriesId> = (0..120)
        .map(|i| {
            w.register_series(
                &crate::testutil::desc(&format!("m{i}"), 1.0),
                GroupId(1),
                ts(BASE),
            )
            .expect("series")
        })
        .collect();
    let end = BASE + 20 * HOUR + 10 * MINUTE;
    let mut t = BASE;
    while t < end {
        let samples: Vec<_> = ids
            .iter()
            .map(|id| (*id, Some(((t / MINUTE) % 50) as f64), SampleFlags::NONE))
            .collect();
        w.accept(&frame(GroupId(1), t, &samples)).expect("accept");
        t += MINUTE;
    }
    w.stage().expect("flush");
    let path = dir.join("perfy.db");
    let shared = Arc::new(SharedOpenBlock::new());
    let round = || -> u64 {
        let before = shared.sealed_day_stats().hits;
        for request in ids.chunks(64) {
            let view = StoreView::open_shared(&path, &shared).expect("view");
            for id in request {
                let r = view
                    .query_series(*id, ts(end - 15 * MINUTE), ts(end), 1)
                    .expect("query");
                assert_eq!(r.tier, Tier::L1);
            }
        }
        shared.sealed_day_stats().hits - before
    };
    assert_eq!(round(), 0, "the first round computes every series");
    assert_eq!(
        round(),
        (MAX_BUCKETS / 1_200) as u64,
        "the second finds the 109 series kept"
    );
    assert!(shared.sealed_day_stats().buckets <= MAX_BUCKETS);
}

/// One sample a minute of `pair` (series of group 1, 1 s) over `[from, to)`, the second series valid every third
/// minute only, and none from 20:20 to 20:30 of day 0; staged.
fn minutes_of(w: &mut Writer, pair: [SeriesId; 2], from: i64, to: i64) {
    let hole = (BASE + 20 * HOUR + 20 * MINUTE)..(BASE + 20 * HOUR + 30 * MINUTE);
    let mut t = from;
    while t < to {
        if !hole.contains(&t) {
            let m = (t - BASE) / MINUTE;
            w.accept(&frame(
                GroupId(1),
                t,
                &[
                    (pair[0], Some((m % 50) as f64), SampleFlags::NONE),
                    (pair[1], (m % 3 == 0).then_some(1.0), SampleFlags::NONE),
                ],
            ))
            .expect("accept");
        }
        t += MINUTE;
    }
    w.stage().expect("flush");
}

/// BC-980 (item 516): a query whose range starts at or after the group's sealed-until mark reads nothing of the
/// sealed part of the day, whose buckets all end before the range. The series picker of Measurements asks every
/// series over the last 15 minutes in one column, the minute tier, every 15 s; each of its queries computed or read
/// the whole sealed part of today, up to 1 200 buckets of up to five 4 h blocks, to use none of it. Here one sample a
/// minute from 00:00 to 20:40, so the mark is at 20:00: queries from 20:00 on, on the minute and the hour tier,
/// through a view with the readers' cache, ask it for nothing (before, 4 misses and 2 hits).
#[test]
fn a_range_after_the_sealed_until_mark_reads_no_sealed_block() {
    use crate::sealed_days::SealedDayStats;
    let dir = TestDir::new("query-after-the-mark");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let pair = [series[&GroupId(1)][0], series[&GroupId(1)][1]];
    let seal = BASE + 20 * HOUR;
    minutes_of(&mut w, pair, BASE, seal + 40 * MINUTE);
    let shared = Arc::new(SharedOpenBlock::new());
    let view = StoreView::open_shared(&dir.join("perfy.db"), &shared).expect("view");
    for (from, to, tier) in [
        (seal + 5 * MINUTE, seal + 35 * MINUTE, Tier::L1),
        (seal, seal + 40 * MINUTE, Tier::L1),
        (seal, seal + HOUR, Tier::L2),
    ] {
        for s in pair {
            let r = view.query_series(s, ts(from), ts(to), 1).expect("query");
            assert_eq!(r.tier, tier);
            assert!(!r.columns.is_empty(), "the open block's minutes are read");
        }
    }
    assert_eq!(shared.sealed_day_stats(), SealedDayStats::default());
}

/// Item 516: ranges that start at the sealed-until mark or after it, and ranges across it, answer on the minute and
/// the hour tier as the stored rollups of the day do once the daily job ran: the open block's part of the day alone
/// gives every bucket of a range after the mark. One sample a minute from 00:00 to 21:10 (the mark at 20:00, a hole
/// from 20:20 to 20:30), then on to 00:10 of the next day and the daily job.
#[test]
fn ranges_from_and_across_the_sealed_until_mark_answer_like_the_stored_rollups() {
    let dir = TestDir::new("query-after-the-mark-rollups");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let pair = [series[&GroupId(1)][0], series[&GroupId(1)][1]];
    let seal = BASE + 20 * HOUR;
    let live_end = seal + HOUR + 10 * MINUTE;
    minutes_of(&mut w, pair, BASE, live_end);
    let asks = [
        (seal + 5 * MINUTE, seal + 50 * MINUTE, 3, Tier::L1),
        (seal, seal + HOUR, 7, Tier::L1),
        (seal, seal + HOUR, 1, Tier::L2),
        (seal - 30 * MINUTE, seal + 30 * MINUTE, 4, Tier::L1),
        (seal - HOUR, seal + HOUR, 2, Tier::L2),
    ];
    let answers = |w: &Writer| -> Vec<QueryResult> {
        asks.iter()
            .flat_map(|(from, to, px, tier)| {
                pair.iter()
                    .map(move |s| envelope(columns(w, *s, *from, *to, *px, *tier)))
            })
            .collect()
    };
    let live = answers(&w);
    assert!(live.iter().all(|r| !r.columns.is_empty()));
    minutes_of(&mut w, pair, live_end, BASE + DAY + 10 * MINUTE);
    w.run_daily(
        ts(BASE + DAY + 5 * MINUTE),
        &crate::jobs::JobPolicy::default(),
    )
    .expect("daily job");
    assert_eq!(answers(&w), live);
}

/// A chunk blob holding the samples of `blob` with every valid value raised by one.
fn raised(blob: &[u8]) -> Vec<u8> {
    let mut samples = crate::chunk::decode_chunk(blob).expect("chunk");
    for s in &mut samples {
        s.value = s.value.map(|v| v + 1);
    }
    crate::chunk::encode_chunk(&samples).expect("chunk")
}

/// Compares a view with the cache of sealed days and a view without it on the snapshot of now: for every
/// series, one hour-bucket query over all the data and one minute-bucket query over the last 30 hours, then
/// random ranges and widths.
fn compare_views(
    rng: &mut Rng,
    path: &std::path::Path,
    shared: &Arc<SharedOpenBlock>,
    series: &BTreeMap<GroupId, Vec<SeriesId>>,
    (start, now): (i64, i64),
) -> Result<(), String> {
    let plain = StoreView::open(path).map_err(|e| e.to_string())?;
    let cached = StoreView::open_shared(path, shared).map_err(|e| e.to_string())?;
    let all: Vec<SeriesId> = series.values().flatten().copied().collect();
    let mut asks: Vec<(SeriesId, i64, i64, u32)> = Vec::new();
    for s in &all {
        asks.push((*s, start - HOUR, now + HOUR, 1));
        asks.push((*s, now - 30 * HOUR, now, 40));
    }
    for _ in 0..8 {
        let s = all[rng.below(all.len() as u64) as usize];
        let from = rng.range_i64(start - 2 * HOUR, now);
        asks.push((
            s,
            from,
            from + rng.range_i64(1, 60) * HOUR,
            rng.range_i64(1, 40) as u32,
        ));
    }
    for (s, from, to, px) in asks {
        let expected = plain
            .query_series(s, ts(from), ts(to), px)
            .map_err(|e| e.to_string())?;
        let actual = cached
            .query_series(s, ts(from), ts(to), px)
            .map_err(|e| e.to_string())?;
        if actual != expected {
            return Err(format!(
                "series {} over [{from}, {to}) in {px} columns ({:?}): the view with the cache differs",
                s.0, expected.tier
            ));
        }
    }
    Ok(())
}

/// Views with the cache of sealed days answer like views without it, whatever happens between two requests:
/// random frames of four groups (the label group among them) with jumps across blocks and days, seals and a
/// daily job; and, between two requests on the same sealed rows, a chunk of the label group rewritten in
/// place as the relabel rewrites it (series of that group are never cached), and a sealed row found corrupt and
/// moved aside by the writer.
#[test]
fn views_with_the_cache_of_sealed_days_answer_like_views_without_it() {
    use crate::relabel::LABEL_GROUP_ID;
    check("query-sealed-days", 10, |rng, case| {
        let dir = TestDir::new("query-sealed-days-random");
        let (mut w, mut series) = fixture(dir.path(), policy());
        no_flush(&w);
        w.register_group(LABEL_GROUP_ID, "labels", SECOND)
            .map_err(|e| e.to_string())?;
        let label = w
            .register_series(
                &crate::testutil::desc("label.state", 1.0),
                LABEL_GROUP_ID,
                ts(BASE),
            )
            .map_err(|e| e.to_string())?;
        series.insert(LABEL_GROUP_ID, vec![label]);
        let groups: Vec<GroupId> = series.keys().copied().collect();
        let path = dir.join("perfy.db");
        let shared = Arc::new(SharedOpenBlock::new());
        let start = BASE + rng.range_i64(0, 20) * HOUR;
        let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
        // The newest chunk row of the label series, or of another series: id, series and blob.
        let newest_chunk = |w: &Writer, of_label: bool| -> Option<(i64, i64, Vec<u8>)> {
            w.connection()
                .query_row(
                    "SELECT id, series, data FROM raw_chunk WHERE (series = ?1) = ?2 \
                     ORDER BY id DESC LIMIT 1",
                    (i64::from(label.0), of_label),
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok()
        };
        for round in 0..6 {
            for _ in 0..rng.range_i64(40, 160) {
                let group = groups[rng.below(groups.len() as u64) as usize];
                let last = clock.entry(group).or_insert(start);
                *last += if rng.chance(0.03) {
                    rng.range_i64(1, 9) * HOUR
                } else {
                    rng.range_i64(1, 40) * MINUTE
                };
                let f = random_frame(rng, group, *last, &series[&group]);
                w.accept(&f).map_err(|e| e.to_string())?;
            }
            w.stage().map_err(|e| e.to_string())?;
            let now = clock.values().copied().max().unwrap_or(start);
            if rng.chance(0.2) {
                w.run_daily(ts(now), &crate::jobs::JobPolicy::default())
                    .map_err(|e| e.to_string())?;
            }
            let span = (start, now);
            compare_views(rng, &path, &shared, &series, span)
                .map_err(|e| format!("case {case}, round {round}: {e}"))?;
            // The same sealed rows, one of them rewritten in place: what the relabel does to a label chunk.
            if let Some((id, _, blob)) = newest_chunk(&w, true) {
                w.connection()
                    .execute(
                        "UPDATE raw_chunk SET data = ?1 WHERE id = ?2",
                        (raised(&blob), id),
                    )
                    .map_err(|e| e.to_string())?;
                compare_views(rng, &path, &shared, &series, span)
                    .map_err(|e| format!("case {case}, round {round}, after a relabel: {e}"))?;
            }
            // A row found corrupt by a read is moved aside by the writer: a chunk row, or the ticks row of a
            // block (the block is then gone for every series of its group).
            let ticks_row = rng.chance(0.4);
            let target: Option<(i64, SeriesId)> = if ticks_row {
                w.connection()
                    .query_row(
                        "SELECT id, sample_group FROM raw_ticks ORDER BY id DESC LIMIT 1",
                        [],
                        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, u16>(1)?)),
                    )
                    .ok()
                    .and_then(|(id, g)| series.get(&GroupId(g)).map(|s| (id, s[0])))
            } else {
                newest_chunk(&w, false)
                    .and_then(|(id, s, _)| u32::try_from(s).ok().map(|s| (id, SeriesId(s))))
            };
            if rng.chance(0.5)
                && let Some((id, s)) = target
            {
                let table = if ticks_row { "raw_ticks" } else { "raw_chunk" };
                w.connection()
                    .execute(
                        &format!(
                            "UPDATE {table} SET data = CAST(substr(data, 1, length(data) - 1) || x'00' \
                             AS BLOB) WHERE id = ?1"
                        ),
                        [id],
                    )
                    .map_err(|e| e.to_string())?;
                let found = crate::reader::read_series(
                    w.connection(),
                    None,
                    s,
                    ts(start - DAY),
                    ts(now + DAY),
                )
                .map_err(|e| e.to_string())?
                .corrupt;
                w.quarantine(&found).map_err(|e| e.to_string())?;
                compare_views(rng, &path, &shared, &series, span)
                    .map_err(|e| format!("case {case}, round {round}, after a quarantine: {e}"))?;
            }
        }
        let stats = shared.sealed_day_stats();
        if stats.hits == 0 || stats.misses == 0 {
            return Err(format!(
                "case {case}: the cache answered {} days and computed {}",
                stats.hits, stats.misses
            ));
        }
        Ok(())
    });
}

/// Item 506: `perfy export`'s 2 h windows of a compacted day, each asked of a view of its own, decode the day's ticks
/// and chunk once through kept blocks, and once per window (twelve times) with no room to keep them; every window
/// answers from the raw tier as a query without kept blocks does.
#[test]
fn the_windows_of_a_compacted_day_decode_it_once() {
    let dir = TestDir::new("query-kept-windows");
    let (_w, s) = two_days(&dir);
    let path = dir.join("perfy.db");
    let shared = Arc::new(SharedOpenBlock::new());
    let windows = |budget: usize| {
        let mut kept = DecodedBlocks::new(budget);
        let mut same = true;
        for k in 0..12 {
            let (from, to) = (ts(BASE + k * 2 * HOUR), ts(BASE + (k + 1) * 2 * HOUR));
            let view = StoreView::open_shared(&path, &shared).expect("view");
            let answer = view
                .query_series_kept(s, (from, to), 7_200, &mut kept)
                .expect("query");
            let plain = StoreView::open(&path)
                .expect("view")
                .query_series(s, from, to, 7_200)
                .expect("query");
            same &= answer.tier == Tier::Raw && answer == plain;
        }
        (same, kept.decodes())
    };
    assert_eq!((windows(1 << 30), windows(0)), ((true, 2), (true, 24)));
}

/// Asks each of `requests` (series, `[from, to)` in µs, columns) of views of their own on the readers' shared state,
/// as a pipe request opens one: through `kept`, and without kept blocks. Returns the first answer that differs, else
/// whether every answer of the last request came without a corrupt row. Both views use the shared state, so that
/// only the kept blocks tell them apart: the cache of sealed days keys its entries by the rows' ids and counts
/// (`sealed_days`), and a chunk of another group than the labels rewritten in place, which only this test does, is
/// answered from it as it was first read.
fn compare_kept(
    path: &std::path::Path,
    shared: &Arc<SharedOpenBlock>,
    kept: &mut DecodedBlocks,
    requests: &[(Vec<SeriesId>, i64, i64, u32)],
) -> Result<bool, String> {
    let mut clean = true;
    for (ids, from, to, px) in requests {
        let view = StoreView::open_shared(path, shared).map_err(|e| e.to_string())?;
        let plain = StoreView::open_shared(path, shared).map_err(|e| e.to_string())?;
        clean = true;
        for s in ids {
            let expected = plain
                .query_series(*s, ts(*from), ts(*to), *px)
                .map_err(|e| e.to_string())?;
            let actual = view
                .query_series_kept(*s, (ts(*from), ts(*to)), *px, kept)
                .map_err(|e| e.to_string())?;
            if actual != expected {
                return Err(format!(
                    "series {} over [{from}, {to}) in {px} columns ({:?}): the answer through kept blocks differs",
                    s.0, expected.tier
                ));
            }
            clean &= actual.corrupt.is_empty();
        }
    }
    Ok(clean)
}

/// Item 506 (BC-99, BC-3300): queries whose raw tier reads through one `DecodedBlocks` across the views of many
/// snapshots, as a pipe connection's `QuerySeries` requests do, answer like queries without it. Random frames of three
/// groups with jumps across blocks and days, seals and daily jobs (compaction). Each round asks the export's 2 h
/// windows of the last day, every series in each, then random ranges and widths (rollup tiers among them), each request
/// on a view of its own; then a window again, twice, the second time with fewer decodes than reads that keep nothing
/// when the blocks fit in the budget and read without a corrupt row: most often the window that holds a tick of a
/// block kept then (a random kept column), else the last window. Then one stored row changes, the targeted block's when
/// there is one (BC-3413: the change hits what the blocks hold, and the window that reads it is asked right after),
/// else any row: a chunk rewritten in place with other values (as the relabel rewrites a label chunk), a chunk or a
/// ticks row spoiled (and, at times, moved aside by the writer), a ticks row given another tick count, or a chunk
/// deleted; and the window is asked once more. The bytes kept never pass the budget.
#[test]
fn kept_queries_equal_queries_as_the_rows_change() {
    use rusqlite::OptionalExtension;
    check("query-kept", 12, |rng, case| {
        let dir = TestDir::new("query-kept-random");
        let (mut w, series) = fixture(dir.path(), policy());
        no_flush(&w);
        let path = dir.join("perfy.db");
        let shared = Arc::new(SharedOpenBlock::new());
        let groups: Vec<GroupId> = series.keys().copied().collect();
        let all: Vec<SeriesId> = series.values().flatten().copied().collect();
        let roomy = rng.chance(0.5);
        let budget = if roomy {
            1 << 30
        } else {
            rng.range_i64(0, 400_000) as usize
        };
        let mut kept = DecodedBlocks::new(budget);
        let start = BASE + rng.range_i64(0, 20) * HOUR;
        let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
        for round in 0..5 {
            for _ in 0..rng.range_i64(100, 400) {
                let group = groups[rng.below(groups.len() as u64) as usize];
                let last = clock.entry(group).or_insert(start);
                *last += if rng.chance(0.01) {
                    rng.range_i64(1, 9) * HOUR
                } else {
                    rng.range_i64(1, 120) * SECOND
                };
                let f = random_frame(rng, group, *last, &series[&group]);
                w.accept(&f).map_err(|e| e.to_string())?;
            }
            w.stage().map_err(|e| e.to_string())?;
            let now = clock.values().copied().max().unwrap_or(start);
            if rng.chance(0.3) {
                w.run_daily(ts(now), &crate::jobs::JobPolicy::default())
                    .map_err(|e| e.to_string())?;
            }
            let window = 2 * HOUR;
            let last_window = now.div_euclid(window) * window;
            let mut requests: Vec<(Vec<SeriesId>, i64, i64, u32)> = (0..12)
                .rev()
                .map(|k| {
                    let from = last_window - k * window;
                    (all.clone(), from, from + window, 720)
                })
                .collect();
            for _ in 0..6 {
                let s = all[rng.below(all.len() as u64) as usize];
                let from = rng.range_i64(start - HOUR, now + HOUR);
                let to = from + rng.range_i64(1, 30) * HOUR;
                requests.push((vec![s], from, to, rng.range_i64(1, 800) as u32));
            }
            compare_kept(&path, &shared, &mut kept, &requests)
                .map_err(|e| format!("case {case}, round {round}: {e}"))?;
            // The window asked again, and the block the change below targets (BC-3413): most often a block kept now
            // (a random kept column) and the 2 h window that holds one of its ticks, so that the window reads that
            // block through the kept one and the change hits what the blocks hold; else the last window and any row.
            let kept_now = kept.kept_columns();
            let mut again = requests[11].clone();
            let target = (!kept_now.is_empty() && rng.chance(0.8)).then(|| {
                let (s, block, first, last) = kept_now[rng.below(kept_now.len() as u64) as usize];
                let from = rng.range_i64(first, last + 1).div_euclid(window) * window;
                again = (all.clone(), from, from + window, 720);
                (s, block)
            });
            // The window asked again, on new views, with nothing changed in between: once to make it each
            // series' last read, then to count its decodes against those of reads that keep nothing.
            compare_kept(&path, &shared, &mut kept, std::slice::from_ref(&again))
                .map_err(|e| format!("case {case}, round {round}, the window again: {e}"))?;
            let before = kept.decodes();
            let clean = compare_kept(&path, &shared, &mut kept, std::slice::from_ref(&again))
                .map_err(|e| format!("case {case}, round {round}, the window again: {e}"))?;
            let mut nothing_kept = DecodedBlocks::new(0);
            compare_kept(
                &path,
                &shared,
                &mut nothing_kept,
                std::slice::from_ref(&again),
            )
            .map_err(|e| format!("case {case}, round {round}, the window again: {e}"))?;
            let (made, fresh) = (kept.decodes() - before, nothing_kept.decodes());
            if roomy && clean && fresh > 0 && made >= fresh {
                return Err(format!(
                    "case {case}, round {round}: the window asked again decoded {made} blobs, {fresh} without \
                     kept blocks"
                ));
            }
            // One stored row changes, then the window is asked again: the chunk or the ticks row of the targeted
            // block (the window read it, and the blocks keep it unless reads of other series needed the room), else
            // any row.
            let change = rng.below(6);
            let conn = w.connection();
            let mut pick = |table: &str| -> Result<Option<i64>, String> {
                if let Some((s, block)) = target {
                    let (column, key) = match table {
                        "raw_ticks" => (
                            "sample_group",
                            series
                                .iter()
                                .find(|(_, ids)| ids.contains(&s))
                                .map_or(0, |(g, _)| i64::from(g.0)),
                        ),
                        _ => ("series", i64::from(s.0)),
                    };
                    return conn
                        .query_row(
                            &format!(
                                "SELECT id FROM {table} WHERE {column} = ?1 AND block_start = ?2"
                            ),
                            [key, block],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string());
                }
                let ids: Vec<i64> = conn
                    .prepare(&format!("SELECT id FROM {table} ORDER BY id"))
                    .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
                    .map_err(|e| e.to_string())?;
                Ok((!ids.is_empty()).then(|| ids[rng.below(ids.len() as u64) as usize]))
            };
            let spoil = |table: &str, id: i64| {
                conn.execute(
                    &format!(
                        "UPDATE {table} SET data = CAST(substr(data, 1, length(data) - 1) || x'00' AS BLOB) \
                         WHERE id = ?1"
                    ),
                    [id],
                )
                .map_err(|e| e.to_string())
            };
            match change {
                0 => {
                    if let Some(id) = pick("raw_chunk")? {
                        let blob: Vec<u8> = conn
                            .query_row("SELECT data FROM raw_chunk WHERE id = ?1", [id], |r| {
                                r.get(0)
                            })
                            .map_err(|e| e.to_string())?;
                        if crate::chunk::decode_chunk(&blob).is_ok() {
                            conn.execute(
                                "UPDATE raw_chunk SET data = ?1 WHERE id = ?2",
                                (raised(&blob), id),
                            )
                            .map_err(|e| e.to_string())?;
                        }
                    }
                }
                1 => {
                    if let Some(id) = pick("raw_chunk")? {
                        spoil("raw_chunk", id)?;
                    }
                }
                2 => {
                    if let Some(id) = pick("raw_ticks")? {
                        spoil("raw_ticks", id)?;
                    }
                }
                3 => {
                    if let Some(id) = pick("raw_chunk")? {
                        conn.execute("DELETE FROM raw_chunk WHERE id = ?1", [id])
                            .map_err(|e| e.to_string())?;
                    }
                }
                4 => {
                    // The same ticks blob with another count: the block no longer decodes.
                    if let Some(id) = pick("raw_ticks")? {
                        conn.execute(
                            "UPDATE raw_ticks SET tick_count = tick_count + 1 WHERE id = ?1",
                            [id],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                }
                _ => {}
            }
            compare_kept(&path, &shared, &mut kept, std::slice::from_ref(&again))
                .map_err(|e| format!("case {case}, round {round}, after change {change}: {e}"))?;
            if rng.chance(0.3) {
                let mut found = Vec::new();
                for s in &all {
                    found.extend(
                        crate::reader::read_series(
                            w.connection(),
                            None,
                            *s,
                            ts(start - DAY),
                            ts(now + DAY),
                        )
                        .map_err(|e| e.to_string())?
                        .corrupt,
                    );
                }
                w.quarantine(&found).map_err(|e| e.to_string())?;
            }
        }
        if kept.peak_bytes() > budget {
            return Err(format!(
                "case {case}: {} bytes kept for a budget of {budget}",
                kept.peak_bytes()
            ));
        }
        Ok(())
    });
}

/// One request of every series in `ids` over `[from, to)` (µs, 720 columns) on a view of its own on the readers'
/// shared state, through `kept` when given.
fn ask_every_series(
    path: &std::path::Path,
    shared: &Arc<SharedOpenBlock>,
    ids: &[SeriesId],
    (from, to): (i64, i64),
    mut kept: Option<&mut DecodedBlocks>,
) -> Result<Vec<QueryResult>, String> {
    let view = StoreView::open_shared(path, shared).map_err(|e| e.to_string())?;
    let mut answers = Vec::with_capacity(ids.len());
    for s in ids {
        let answer = match kept.as_deref_mut() {
            Some(kept) => view.query_series_kept(*s, (ts(from), ts(to)), 720, kept),
            None => view.query_series(*s, ts(from), ts(to), 720),
        };
        answers.push(answer.map_err(|e| e.to_string())?);
    }
    Ok(answers)
}

/// Item 506 (BC-3300: failed and interrupted reads): a query through kept blocks that is interrupted at any of its
/// checks, as the query pool interrupts a request that timed out, leaves blocks that later queries read as well as
/// fresh reads. Two series of a 1 Hz group and two of a 2 s group; requests across the compacted first day and the
/// second day's 4 h blocks, across two 4 h blocks, and inside the compacted day, each asked once to fill the blocks,
/// then interrupted at its first check, at its second, and so on until it runs whole; after each interruption every
/// request answers as without kept blocks, and the bytes counted equal a count of what is kept. With room for every
/// block and with room for a few.
#[test]
fn kept_queries_interrupted_at_each_check_leave_blocks_that_answer_right() {
    let dir = TestDir::new("query-kept-interrupted");
    let (mut w, series) = fixture(dir.path(), policy());
    no_flush(&w);
    let (g1, g2) = (&series[&GroupId(1)][..2], &series[&GroupId(2)][..2]);
    let end = BASE + DAY + 9 * HOUR;
    let mut t = BASE;
    while t < end {
        let samples = |ids: &[SeriesId], k0: i64| -> Vec<(SeriesId, Option<f64>, SampleFlags)> {
            ids.iter()
                .zip(k0..)
                .map(|(s, k)| (*s, Some((t / SECOND * k % 97) as f64), SampleFlags::NONE))
                .collect()
        };
        w.accept(&frame(GroupId(1), t, &samples(g1, 1)))
            .expect("accept");
        if t % (2 * SECOND) == 0 {
            w.accept(&frame(GroupId(2), t, &samples(g2, 3)))
                .expect("accept");
        }
        t += SECOND;
    }
    w.run_daily(ts(end), &crate::jobs::JobPolicy::default())
        .expect("daily job");
    let path = dir.join("perfy.db");
    let shared = Arc::new(SharedOpenBlock::new());
    let ids: Vec<SeriesId> = g1.iter().chain(g2).copied().collect();
    let requests = [
        (BASE + 22 * HOUR, BASE + DAY + 2 * HOUR),
        (BASE + DAY + 3 * HOUR, BASE + DAY + 5 * HOUR),
        (BASE + 10 * HOUR, BASE + 12 * HOUR),
    ];
    let expected: Vec<Vec<QueryResult>> = requests
        .iter()
        .map(|r| ask_every_series(&path, &shared, &ids, *r, None).expect("fresh"))
        .collect();
    let (mut failures, mut interrupted) = (Vec::new(), 0);
    for budget in [1usize << 30, 1 << 20] {
        let mut kept = DecodedBlocks::new(budget);
        for r in requests {
            ask_every_series(&path, &shared, &ids, r, Some(&mut kept)).expect("fill");
        }
        for (i, r) in requests.into_iter().enumerate() {
            for n in 0u64.. {
                crate::interrupt::fail_checks_after(Some(n));
                let attempt = ask_every_series(&path, &shared, &ids, r, Some(&mut kept));
                crate::interrupt::fail_checks_after(None);
                if kept.bytes() != kept.recount() || kept.peak_bytes() > budget {
                    failures.push(format!(
                        "budget {budget}, request {i} interrupted at check {n}: {} bytes counted, {} kept",
                        kept.bytes(),
                        kept.recount()
                    ));
                }
                for (j, (r, want)) in requests.into_iter().zip(&expected).enumerate() {
                    if ask_every_series(&path, &shared, &ids, r, Some(&mut kept)).as_ref()
                        != Ok(want)
                    {
                        failures.push(format!(
                            "budget {budget}, request {i} interrupted at check {n}: request {j} differs"
                        ));
                    }
                }
                if attempt.is_ok() {
                    break;
                }
                interrupted += 1;
            }
        }
    }
    assert_eq!(
        (failures, interrupted > 0),
        (Vec::<String>::new(), true),
        "{interrupted} interrupted requests"
    );
}

/// Item 643 (BC-3890): a minute rollup row stored at a `day` that is not a UTC midnight (a copy of day 1's row 1 µs
/// after its midnight, which no writer stores) leaves the stored days of the series as they read without it. Before,
/// the day merge of `query_series_in` never consumed that row, so day 2's stored row was not reached and day 2 read as
/// one gap.
#[test]
fn a_rollup_row_off_midnight_leaves_the_later_days_read() {
    let dir = TestDir::new("query-rollup-off-midnight");
    let (w, s) = two_days(&dir);
    let (from, to) = (BASE, BASE + 2 * DAY);
    let before = columns(&w, s, from, to, 96, Tier::L1);
    w.connection()
        .execute(
            "INSERT INTO rollup (level, series, day, data) \
             SELECT level, series, day + 1, data FROM rollup WHERE level = 60 AND series = ?1 AND day = ?2",
            (i64::from(s.0), BASE),
        )
        .expect("row off midnight");
    assert_eq!(columns(&w, s, from, to, 96, Tier::L1), before);
}
