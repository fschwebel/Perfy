//! Monotonic timestamps through the writer: backward clock steps, TimeStep events, sealed blocks, restarts,
//! runtime-reported steps and the DST change (UTC storage only).

use crate::event::{self, Event};
use crate::testutil::{
    BASE, DAY, HOUR, Oracle, SECOND, fixture, frame, no_flush, random_frame, stored, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_testkit::{TestDir, check};
use std::collections::BTreeMap;

const G1: GroupId = GroupId(1);
const G3: GroupId = GroupId(3);

fn events(w: &Writer) -> Vec<Event> {
    event::load(w.connection())
        .expect("events")
        .into_iter()
        .collect::<Result<_, _>>()
        .expect("decode")
}

fn tick(w: &mut Writer, group: GroupId, t: i64) -> bool {
    w.accept(&frame(group, t, &[])).expect("accept")
}

#[test]
fn ticks_are_dropped_until_utc_passes_the_last_stored_tick() {
    let dir = TestDir::new("time-backward");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let t0 = BASE + HOUR;
    for i in 0..=10 {
        assert!(tick(&mut w, G1, t0 + i * SECOND));
    }
    // The clock steps back one hour: every tick up to the last stored one is dropped.
    let back = t0 + 11 * SECOND - HOUR;
    for i in 0..3600 - 1 {
        assert!(!tick(&mut w, G1, back + i * SECOND), "tick {i}");
    }
    assert!(
        !tick(&mut w, G1, t0 + 10 * SECOND),
        "equal to the last tick"
    );
    assert!(tick(&mut w, G1, t0 + 11 * SECOND));
    w.stage().expect("flush");
    assert_eq!(
        events(&w),
        [Event::TimeStep {
            ts: ts(t0 + 10 * SECOND),
            group: Some(G1),
            delta_us: SECOND - HOUR,
        }],
        "one event for the step"
    );
    assert_eq!(w.dropped_frames(), 3600);
    let ticks: Vec<_> = stored(&w)[&G1].iter().map(|(t, _)| *t).collect();
    assert_eq!(
        ticks,
        (0..=11).map(|i| ts(t0 + i * SECOND)).collect::<Vec<_>>()
    );
    // A second step later is a second event.
    assert!(!tick(&mut w, G1, t0));
    w.stage().expect("flush");
    assert_eq!(events(&w).len(), 2);
}

#[test]
fn a_step_back_into_a_sealed_block_is_dropped_after_a_restart() {
    let dir = TestDir::new("time-sealed");
    let boundary = BASE + 4 * HOUR;
    {
        let (mut w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        assert!(tick(&mut w, G1, boundary - SECOND));
        assert!(tick(&mut w, G1, boundary));
        w.seal_due(ts(boundary + 4 * HOUR)).expect("seal");
        assert!(w.block().group_ids().is_empty());
    }
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    // The open block is empty; the sealed-until mark still refuses the old block.
    assert!(!tick(&mut w, G1, boundary + HOUR));
    assert!(tick(&mut w, G1, boundary + 4 * HOUR));
    w.stage().expect("flush");
    assert_eq!(
        events(&w),
        [Event::TimeStep {
            ts: ts(boundary + 4 * HOUR),
            group: Some(G1),
            delta_us: -3 * HOUR,
        }]
    );
}

/// Item 447 (BC-3250): a frame stamped just before the PC slept that arrives after the wake, once maintenance has
/// sealed the hours of the sleep, is refused without a clock step: its tick is after the group's latest one, so
/// the clock did not go back. A real step back in the same run still records one.
#[test]
fn a_late_frame_after_the_seal_of_a_sleep_is_refused_without_a_clock_step() {
    let dir = TestDir::new("time-late");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let t0 = BASE + HOUR;
    for i in 0..=10 {
        assert!(tick(&mut w, G1, t0 + i * SECOND));
    }
    let wake = t0 + 6 * HOUR + 37 * 60 * SECOND;
    w.seal_due(ts(wake)).expect("maintenance after the wake");
    assert!(w.block().group_ids().is_empty(), "the sleep's hours sealed");
    assert!(!tick(&mut w, G1, t0 + 30 * SECOND), "the late frame");
    assert!(tick(&mut w, G1, wake));
    w.stage().expect("flush");
    assert_eq!(events(&w), [], "a late frame is not a clock step");
    assert_eq!(w.dropped_frames(), 1);
    // A real step back once the group's ticks are all sealed: measured from its latest tick, not from the mark.
    w.seal_due(ts(wake + 8 * HOUR)).expect("seal");
    assert!(w.block().group_ids().is_empty());
    assert!(!tick(&mut w, G1, wake - 2 * SECOND), "a real step back");
    w.stage().expect("flush");
    assert_eq!(
        events(&w),
        [Event::TimeStep {
            ts: ts(wake),
            group: Some(G1),
            delta_us: -2 * SECOND,
        }]
    );
}

#[test]
fn each_group_reports_its_own_step_and_runtime_steps_are_recorded() {
    let dir = TestDir::new("time-groups");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert!(tick(&mut w, G1, BASE + 10 * SECOND));
    assert!(tick(&mut w, G3, BASE + 10 * SECOND));
    assert_eq!(w.stage().expect("flush the two ticks"), 2);
    assert!(!tick(&mut w, G1, BASE));
    assert!(!tick(&mut w, G3, BASE));
    assert!(!tick(&mut w, G3, BASE + SECOND / 2));
    w.time_step(ts(BASE), -10 * SECOND);
    assert_eq!(
        w.stage().expect("flush"),
        0,
        "no samples pending, events only"
    );
    let kinds: Vec<_> = events(&w)
        .into_iter()
        .map(|e| match e {
            Event::TimeStep { group, .. } => group,
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(kinds, [Some(G1), Some(G3), None]);
}

/// The DST change of 2026-10-25 (Europe/Berlin, 03:00 CEST becomes 02:00 CET at 01:00 UTC) does not touch
/// storage: UTC ticks from 00:00 to 04:00 are stored unchanged and the block boundary is 04:00 UTC.
#[test]
fn the_dst_change_leaves_utc_storage_unchanged() {
    let dir = TestDir::new("time-dst");
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let midnight = 20_751 * DAY;
    let s = series[&G1][0];
    for i in 0..=4 * 3600 {
        let f = frame(
            G1,
            midnight + i * SECOND,
            &[(s, Some(1.0), SampleFlags::NONE)],
        );
        assert!(w.accept(&f).expect("accept"), "tick {i}");
    }
    let (start, n): (i64, i64) = w
        .connection()
        .query_row("SELECT block_start, tick_count FROM raw_ticks", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("one sealed block");
    assert_eq!((start, n), (midnight, 4 * 3600));
    let ticks: Vec<_> = stored(&w)[&G1].iter().map(|(t, _)| *t).collect();
    assert_eq!(ticks.len(), 4 * 3600 + 1);
    assert!(
        ticks
            .windows(2)
            .all(|p| p[1].micros() - p[0].micros() == SECOND)
    );
    assert!(events(&w).is_empty());
}

/// A clock that steps back and forth at random: stored ticks stay strictly increasing per group, equal the
/// oracle (a tick is kept only if it is after the group's last kept tick), and every drop episode gives
/// exactly one event.
#[test]
fn random_clock_steps_keep_ticks_increasing_with_one_event_per_step() {
    check("writer-clock-steps", 32, |rng, case| {
        let dir = TestDir::new("time-random");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let mut oracle = Oracle::default();
        let mut stepping: BTreeMap<GroupId, bool> = BTreeMap::new();
        let mut expected_events = 0usize;
        let mut clock = BASE + 4 * HOUR - 30 * SECOND;
        for _ in 0..400 {
            clock += if rng.chance(0.03) {
                -rng.range_i64(1, 2 * 3600) * SECOND
            } else if rng.chance(0.02) {
                rng.range_i64(1, 3600) * SECOND
            } else {
                SECOND
            };
            let (g, _) = crate::testutil::GROUPS[[0, 2][rng.below(2) as usize]];
            let group = GroupId(g);
            let f = random_frame(rng, group, clock, &series[&group]);
            let kept = oracle.accept(&f);
            let in_step = stepping.entry(group).or_insert(false);
            if !kept && !*in_step {
                expected_events += 1;
            }
            *in_step = !kept;
            let accepted = w.accept(&f).map_err(|e| e.to_string())?;
            if accepted != kept {
                return Err(format!("case {case}: tick {clock} accepted {accepted}"));
            }
        }
        w.stage().map_err(|e| e.to_string())?;
        if stored(&w) != oracle.data {
            return Err(format!("case {case}: store differs from the oracle"));
        }
        let n = events(&w).len();
        if n != expected_events {
            return Err(format!(
                "case {case}: {n} events, expected {expected_events}"
            ));
        }
        Ok(())
    });
}
