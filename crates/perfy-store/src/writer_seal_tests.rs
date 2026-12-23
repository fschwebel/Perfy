//! Sealing through the writer: block boundaries, stage-row deletion, replay after a seal, daily blocks for
//! slow groups, overdue seals, and a property test against the naive oracle across restarts.

use crate::testutil::{
    BASE, DAY, HOUR, Oracle, SECOND, fixture, frame, no_flush, random_frame, spans_of, stored,
    stored_spans, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::time::Timestamp;
use perfy_testkit::{TestDir, check};
use std::collections::BTreeMap;

const G1: GroupId = GroupId(1);
const G2: GroupId = GroupId(2);

fn count(w: &Writer, table: &str) -> i64 {
    w.connection()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .expect("count")
}

fn open_ticks(w: &Writer, group: GroupId) -> Vec<Timestamp> {
    w.block()
        .group(group)
        .map(|(t, _)| t.to_vec())
        .unwrap_or_default()
}

#[test]
fn a_new_block_seals_the_previous_one_and_its_stage_rows() {
    let dir = TestDir::new("seal-boundary");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let boundary = BASE + 4 * HOUR;
    for i in -10..0 {
        let f = frame(
            G1,
            boundary + i * SECOND,
            &[(s, Some(i as f64), SampleFlags::NONE)],
        );
        assert!(w.accept(&f).expect("accept"));
    }
    assert_eq!(count(&w, "stage"), 1, "ticks -10..-5 staged");
    assert_eq!(count(&w, "raw_ticks"), 0);
    w.accept(&frame(G1, boundary, &[(s, Some(0.0), SampleFlags::NONE)]))
        .expect("accept");
    assert_eq!(count(&w, "raw_ticks"), 1);
    assert_eq!(count(&w, "raw_chunk"), 1);
    assert_eq!(count(&w, "stage"), 0, "the only stage row is sealed");
    assert_eq!(open_ticks(&w, G1), [ts(boundary)]);
    let (start, n): (i64, i64) = w
        .connection()
        .query_row("SELECT block_start, tick_count FROM raw_ticks", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("row");
    assert_eq!((start, n), (BASE, 10));
    let (valid, min, max): (i64, i64, i64) = w
        .connection()
        .query_row(
            "SELECT valid_count, min_value, max_value FROM raw_chunk",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("row");
    assert_eq!((valid, min, max), (10, -10, -1));
    let mark: i64 = w
        .connection()
        .query_row(
            "SELECT done_until FROM job_state WHERE name = 'seal/1'",
            [],
            |r| r.get(0),
        )
        .expect("mark");
    assert_eq!(mark, boundary);
    // A tick inside the sealed block is refused even though the open block is nearly empty.
    assert!(
        !w.accept(&frame(G1, boundary - SECOND, &[]))
            .expect("refused")
    );
}

#[test]
fn replay_after_a_seal_does_not_restore_sealed_samples() {
    let dir = TestDir::new("seal-replay");
    let boundary = BASE + 4 * HOUR;
    let before = {
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        for i in -20..10 {
            let t = boundary + i * SECOND;
            w.accept(&frame(
                G1,
                t,
                &[(series[&G1][0], Some(i as f64), SampleFlags::NONE)],
            ))
            .expect("accept g1");
            if i % 2 == 0 {
                w.accept(&frame(
                    G2,
                    t,
                    &[(series[&G2][0], Some(1.0), SampleFlags::NONE)],
                ))
                .expect("accept g2");
            }
        }
        w.stage().expect("flush");
        assert_eq!(
            count(&w, "raw_ticks"),
            1,
            "group 1 sealed, group 2 (daily) not"
        );
        assert!(count(&w, "stage") > 0, "rows holding group 2 stay");
        stored(&w)
    };
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert_eq!(stored(&w), before, "every sample exactly once after replay");
    assert_eq!(open_ticks(&w, G1).first(), Some(&ts(boundary)));
    assert_eq!(open_ticks(&w, G2).len(), 15);
    assert_eq!(count(&w, "raw_ticks"), 1, "replay does not seal again");
    drop(w);
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert_eq!(stored(&w), before, "a second restart is idempotent");
}

#[test]
fn groups_slower_than_1_4_s_seal_daily() {
    let dir = TestDir::new("seal-daily");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G2][0];
    for t in [BASE + 3 * HOUR, BASE + 5 * HOUR, BASE + 23 * HOUR] {
        w.accept(&frame(G2, t, &[(s, Some(1.0), SampleFlags::NONE)]))
            .expect("accept");
    }
    assert_eq!(
        count(&w, "raw_ticks"),
        0,
        "4 h boundaries do not seal a daily group"
    );
    w.accept(&frame(G2, BASE + DAY, &[(s, Some(2.0), SampleFlags::NONE)]))
        .expect("accept");
    let (start, n): (i64, i64) = w
        .connection()
        .query_row("SELECT block_start, tick_count FROM raw_ticks", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("row");
    assert_eq!((start, n), (BASE, 3));
}

#[test]
fn overdue_blocks_are_sealed_and_a_gap_seals_every_earlier_block() {
    let dir = TestDir::new("seal-due");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    w.accept(&frame(
        G1,
        BASE + HOUR,
        &[(s, Some(1.0), SampleFlags::NONE)],
    ))
    .expect("accept");
    w.accept(&frame(
        G1,
        BASE + 5 * HOUR,
        &[(s, Some(2.0), SampleFlags::NONE)],
    ))
    .expect("accept");
    assert_eq!(count(&w, "raw_ticks"), 1);
    assert_eq!(w.seal_due(ts(BASE + 7 * HOUR)).expect("not due"), 0);
    assert_eq!(w.seal_due(ts(BASE + 8 * HOUR)).expect("due"), 1);
    assert_eq!(count(&w, "raw_ticks"), 2);
    assert!(w.block().group_ids().is_empty());
    assert_eq!(count(&w, "stage"), 0);
    // The group's mark is now the start of the current block: older ticks are refused.
    assert!(!w.accept(&frame(G1, BASE + 6 * HOUR, &[])).expect("refused"));
    assert!(
        w.accept(&frame(G1, BASE + 8 * HOUR, &[]))
            .expect("accepted")
    );
    // A jump over several blocks seals the open block's block, and nothing for the empty blocks.
    w.accept(&frame(G1, BASE + 30 * HOUR, &[])).expect("accept");
    assert_eq!(count(&w, "raw_ticks"), 3);
}

/// Random frames over three groups (4 h and daily blocks, jumps over several blocks, stale ticks), with
/// clean restarts: the sealed rows plus the open block always equal the oracle, exactly once.
#[test]
fn sealed_rows_and_the_open_block_hold_every_accepted_sample_once() {
    check("writer-seal-oracle", 24, |rng, case| {
        let dir = TestDir::new("seal-oracle");
        let policy = StagePolicy {
            interval_us: [5, 30, 600][rng.below(3) as usize] * SECOND,
            max_pending_samples: 32_768,
            ..StagePolicy::default()
        };
        let (mut w, series) = fixture(dir.path(), policy);
        no_flush(&w);
        let mut oracle = Oracle::default();
        let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
        let start = BASE + 4 * HOUR - rng.range_i64(0, 600) * SECOND;
        for step in 0..300 {
            let (g, period) = crate::testutil::GROUPS[rng.below(3) as usize];
            let group = GroupId(g);
            let last = clock.entry(group).or_insert(start);
            let tick = if rng.chance(0.03) {
                *last - rng.range_i64(0, 5) * period
            } else if rng.chance(0.02) {
                *last + rng.range_i64(1, 40) * HOUR
            } else {
                *last + period
            };
            *last = (*last).max(tick);
            let f = random_frame(rng, group, tick, &series[&group]);
            let expected = oracle.accept(&f);
            let accepted = w.accept(&f).map_err(|e| e.to_string())?;
            if accepted != expected {
                return Err(format!(
                    "step {step}: accepted {accepted}, oracle {expected}"
                ));
            }
            if rng.chance(0.03) {
                w.stage().map_err(|e| e.to_string())?;
                drop(w);
                w = fixture(dir.path(), policy).0;
                no_flush(&w);
            }
        }
        if stored(&w) != oracle.data {
            return Err(format!("case {case}: store differs from the oracle"));
        }
        w.stage().map_err(|e| e.to_string())?;
        drop(w);
        let (w, _) = fixture(dir.path(), policy);
        no_flush(&w);
        if stored(&w) != oracle.data {
            return Err(format!(
                "case {case}: store differs after the final restart"
            ));
        }
        if stored_spans(w.connection()) != spans_of(&oracle.data) {
            return Err(format!("case {case}: series spans differ from the oracle"));
        }
        Ok(())
    });
}

/// A seal of samples that were never staged fills the series spans in its own transaction; the pending
/// tick of the new block does not count until it is committed.
#[test]
fn a_seal_fills_the_spans_of_unstaged_samples() {
    let dir = TestDir::new("seal-spans");
    let policy = StagePolicy {
        interval_us: i64::MAX,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let (a, b) = (series[&G1][0], series[&G1][1]);
    let boundary = BASE + 4 * HOUR;
    for i in (1..=3).rev() {
        let f = frame(
            G1,
            boundary - i * SECOND,
            &[(a, Some(1.0), SampleFlags::NONE)],
        );
        assert!(w.accept(&f).expect("accept"));
    }
    assert_eq!(count(&w, "stage"), 0);
    w.accept(&frame(
        G1,
        boundary,
        &[
            (a, Some(2.0), SampleFlags::NONE),
            (b, None, SampleFlags::STALE),
        ],
    ))
    .expect("accept");
    let spans = stored_spans(w.connection());
    assert_eq!(
        spans.get(&a),
        Some(&(ts(boundary - 3 * SECOND), ts(boundary - SECOND)))
    );
    assert_eq!(spans.get(&b), None, "the pending tick is not committed");
    w.stage().expect("flush");
    let spans = stored_spans(w.connection());
    assert_eq!(
        spans.get(&a),
        Some(&(ts(boundary - 3 * SECOND), ts(boundary)))
    );
    assert_eq!(
        spans.get(&b),
        Some(&(ts(boundary), ts(boundary))),
        "a flagged invalid sample counts"
    );
}

/// A seal stores the span of each series from the samples it seals (P-F19 of the 0.2.4 audit: read off the
/// columns as they are decoded for the encoder). Hourly ticks of one block, never staged: series `a` has no
/// sample at the first and the last tick of the block, series `b` only at those two, series `c` none. The
/// first tick of the next block seals the block: each span is the first and the last sealed sample of its
/// series, not the tick that follows; the flush of that tick then extends the spans.
#[test]
fn a_seal_stores_the_spans_of_the_samples_it_seals() {
    let dir = TestDir::new("seal-spans");
    let policy = StagePolicy {
        interval_us: i64::MAX,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let (a, b, c) = (series[&G1][0], series[&G1][1], series[&G1][2]);
    let set = |s| (s, Some(1.0), SampleFlags::NONE);
    for h in 0..4 {
        let samples = match h {
            0 | 3 => vec![set(b)],
            _ => vec![set(a)],
        };
        w.accept(&frame(G1, BASE + h * HOUR, &samples))
            .expect("accept");
    }
    assert!(stored_spans(w.connection()).is_empty(), "nothing committed");
    w.accept(&frame(G1, BASE + 4 * HOUR, &[set(a), set(b)]))
        .expect("accept");
    assert_eq!(count(&w, "raw_ticks"), 1, "the block is sealed");
    let hours = |w: &Writer| -> BTreeMap<_, _> {
        stored_spans(w.connection())
            .into_iter()
            .map(|(id, (first, last))| {
                (
                    id,
                    (
                        (first.micros() - BASE) / HOUR,
                        (last.micros() - BASE) / HOUR,
                    ),
                )
            })
            .collect()
    };
    assert_eq!(hours(&w), BTreeMap::from([(a, (1, 2)), (b, (0, 3))]));
    assert_eq!(w.series_span(c), crate::catalogue::SeriesSpan::default());
    w.stage().expect("flush");
    assert_eq!(hours(&w), BTreeMap::from([(a, (1, 4)), (b, (0, 4))]));
    assert_eq!(stored_spans(w.connection()), spans_of(&stored(&w)));
}
