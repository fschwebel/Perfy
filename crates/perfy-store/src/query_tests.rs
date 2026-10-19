//! Tiered query tests: tier rule, raw envelopes and gaps against the oracle, tier containment, on-the-fly
//! rollups of the current day, retention horizons.

use super::*;
use crate::m4::tests::naive;
use crate::testutil::{BASE, DAY, HOUR, Oracle, SECOND, fixture, frame, random_frame, ts};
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

fn policy() -> StagePolicy {
    StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    }
}

/// Naive gaps of the raw tier: consecutive ticks of the group in `[from, to)` (and the range ends) further
/// apart than 1.5 periods.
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
            if a >= b {
                continue;
            }
            match gaps.last_mut() {
                Some(g) if g.to.micros() >= a => g.to = ts(b),
                _ => gaps.push(Gap {
                    from: ts(a),
                    to: ts(b),
                }),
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
        let mut oracle = Oracle::default();
        let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
        let start = BASE + 4 * HOUR - rng.range_i64(0, 600) * SECOND;
        for i in 0..3000 {
            let (g, period) = crate::testutil::GROUPS[rng.below(3) as usize];
            let group = GroupId(g);
            let t = clock.entry(group).or_insert(start);
            *t += if rng.chance(0.01) {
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
            }
        }
        let end = clock.values().copied().max().unwrap_or(start);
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
        .map(|t| columns(&w, s, from, to, 37, *t))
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
        .map(|t| columns(&w, s, from, to, 37, *t))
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
