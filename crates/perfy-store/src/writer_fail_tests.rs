//! Commit failures other than SQLITE_FULL (S-F06 of the 0.2.4 audit), simulated with `PRAGMA query_only` on the
//! writer's connection: every write then fails with SQLITE_READONLY, as one fails on an I/O error, a damaged page
//! or a file that became read-only.

use crate::testutil::{BASE, HOUR, Oracle, SECOND, fixture, no_flush, random_frame, stored};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_testkit::{Rng, TestDir};

const G1: GroupId = GroupId(1);

fn read_only(w: &Writer, on: bool) {
    w.connection()
        .pragma_update(None, "query_only", on)
        .expect("query_only");
}

/// The failures counted by the writer in the current episode (0: none).
fn failures(w: &Writer) -> u32 {
    w.commit_failure().map_or(0, |f| f.failures)
}

/// Feeds 1 Hz frames of group 1 from `*clock` on; returns how many were accepted. Accepted frames go to the
/// oracle.
fn feed(
    w: &mut Writer,
    rng: &mut Rng,
    oracle: &mut Oracle,
    series: &[SeriesId],
    clock: &mut i64,
    frames: usize,
) -> usize {
    let mut accepted = 0;
    for _ in 0..frames {
        *clock += SECOND;
        let f = random_frame(rng, G1, *clock, series);
        if w.accept(&f)
            .expect("accept never fails on a failing commit")
        {
            assert!(oracle.accept(&f));
            accepted += 1;
        }
    }
    accepted
}

/// Feeds frames until the writer reports failing commits (at most `limit` frames); returns how many it fed.
fn feed_until(
    w: &mut Writer,
    rng: &mut Rng,
    oracle: &mut Oracle,
    series: &[SeriesId],
    clock: &mut i64,
    failing: bool,
    limit: usize,
) -> usize {
    for n in 1..=limit {
        feed(w, rng, oracle, series, clock, 1);
        if w.commit_failure().is_some() == failing {
            return n;
        }
    }
    panic!("the commit failure state did not become {failing} within {limit} frames");
}

/// BC-91: a commit that fails with another error than SQLITE_FULL keeps its samples in memory and is retried
/// with a back-off (one stage interval, doubling to a minute), not at every frame; writing resumes at the first
/// retry after the error ends, nothing accepted is lost, and the back-off starts again from one interval.
#[test]
fn a_failing_commit_is_retried_with_a_back_off_and_writing_resumes() {
    let dir = TestDir::new("fail-resume");
    let mut rng = Rng::new(21);
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = series[&G1].clone();
    let mut oracle = Oracle::default();
    let mut clock = BASE + HOUR;
    feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 30);
    read_only(&w, true);
    feed_until(&mut w, &mut rng, &mut oracle, &series, &mut clock, true, 20);
    let failure = w.commit_failure().expect("failing");
    assert!(
        !failure.disk_full && w.disk_full().is_none() && failure.reason.contains("readonly"),
        "{failure:?}"
    );
    // Five minutes: retries after 5, 10, 20, 40 and then every 60 s of tick time, about 8 attempts (a retry
    // per stage interval would make 60, one per frame 300).
    assert_eq!(
        feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 300),
        300,
        "every frame is kept in memory"
    );
    let attempts = failures(&w);
    assert!((6..=10).contains(&attempts), "{attempts} attempts");
    assert!(w.stage().is_err(), "a flush is not acknowledged");
    assert_eq!(stored(&w), oracle.data, "nothing lost while commits fail");
    read_only(&w, false);
    let waited = feed_until(
        &mut w,
        &mut rng,
        &mut oracle,
        &series,
        &mut clock,
        false,
        61,
    );
    assert!(waited <= 61, "writing resumed at the next retry");
    assert_eq!(stored(&w), oracle.data);
    // A new episode backs off from one stage interval again: the second attempt follows 5 s after the first.
    read_only(&w, true);
    feed_until(&mut w, &mut rng, &mut oracle, &series, &mut clock, true, 20);
    feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 5);
    assert_eq!(failures(&w), 2);
    read_only(&w, false);
    w.stage().expect("flush");
    drop(w);
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    assert_eq!(
        stored(&w),
        oracle.data,
        "everything is durable after a restart"
    );
}

/// BC-2980: a transaction left open on the writer's connection (a COMMIT that failed and was not rolled back) is
/// rolled back before the next stage commit, which succeeds, instead of failing every commit until a restart.
#[test]
fn a_transaction_left_open_is_rolled_back_before_the_next_commit() {
    let dir = TestDir::new("fail-left-open");
    let mut rng = Rng::new(23);
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = series[&G1].clone();
    let mut oracle = Oracle::default();
    let mut clock = BASE + HOUR;
    feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 3);
    w.connection().execute_batch("BEGIN").expect("begin");
    let staged = w.stage().map_err(|e| e.to_string());
    assert_eq!(
        (
            staged,
            w.commit_failure().is_none(),
            w.transactions_rolled_back(),
            stored(&w) == oracle.data
        ),
        (Ok(9), true, 1, true)
    );
}

/// BC-790: a seal that keeps failing while the stage commits succeed (on a nearly full disk the large seal
/// transaction fails and the small stage rows still commit) keeps the episode open, and the bound holds for what
/// the writer took in since it began, staged or not: two hours of frames past the block boundary leave at most
/// 600 samples (200 ticks) more in memory, every frame beyond is dropped and counted, and once the seal succeeds
/// every accepted frame is stored.
#[test]
fn a_seal_that_keeps_failing_while_stages_succeed_stays_bounded() {
    let dir = TestDir::new("fail-seal-bound");
    let mut rng = Rng::new(24);
    let policy = StagePolicy {
        max_pending_while_full: 600,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let series = series[&G1].clone();
    let mut oracle = Oracle::default();
    let mut clock = BASE + 4 * HOUR - 100 * SECOND;
    feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 30);
    crate::testutil::fail_commits_writing(w.connection(), &["raw_ticks"]);
    feed_until(
        &mut w,
        &mut rng,
        &mut oracle,
        &series,
        &mut clock,
        true,
        200,
    );
    let held = |w: &Writer| w.block().group(G1).map_or(0, |(ticks, _)| ticks.len());
    let at_start = held(&w);
    let frames = 2 * 3600;
    let accepted = feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, frames);
    let dropped = w.commit_failure().map(|f| f.dropped_frames);
    assert_eq!(
        (dropped, accepted < frames, held(&w) <= at_start + 200),
        (Some((frames - accepted) as u64), true, true),
        "{accepted} accepted, {} ticks held, {at_start} at the start",
        held(&w)
    );
    w.connection()
        .execute_batch(
            "DROP TRIGGER temp.fail_INSERT_raw_ticks; DROP TRIGGER temp.fail_UPDATE_raw_ticks;",
        )
        .expect("the seal can commit again");
    feed_until(
        &mut w,
        &mut rng,
        &mut oracle,
        &series,
        &mut clock,
        false,
        61,
    );
    assert_eq!(stored(&w), oracle.data, "accepted frames are all stored");
}

/// S-F06: a failure that persists for two hours, across a block boundary (the seal fails too), keeps the pending
/// samples under their bound, drops and counts the frames beyond it, and makes about one attempt per minute;
/// once the error ends every accepted frame is stored.
#[test]
fn a_persisting_failure_stays_bounded_and_counts_what_it_drops() {
    let dir = TestDir::new("fail-bound");
    let mut rng = Rng::new(22);
    let policy = StagePolicy {
        max_pending_while_full: 600,
        ..StagePolicy::default()
    };
    let (mut w, series) = fixture(dir.path(), policy);
    no_flush(&w);
    let series = series[&G1].clone();
    let mut oracle = Oracle::default();
    let mut clock = BASE + 3 * HOUR;
    feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, 30);
    read_only(&w, true);
    feed_until(&mut w, &mut rng, &mut oracle, &series, &mut clock, true, 20);
    let frames = 2 * 3600;
    let accepted = feed(&mut w, &mut rng, &mut oracle, &series, &mut clock, frames);
    let failure = w.commit_failure().expect("still failing");
    assert!(accepted < frames, "the bound was reached");
    assert_eq!(
        failure.dropped_frames,
        (frames - accepted) as u64,
        "every dropped frame is counted"
    );
    assert!(
        w.block().pending_samples() <= policy.max_pending_while_full,
        "{} samples pending",
        w.block().pending_samples()
    );
    // A seal and a stage per attempt, one attempt a minute once the back-off reached its cap.
    let bound = 2 * (frames as u32 / 60 + 10);
    assert!(failure.failures <= bound, "{} failures", failure.failures);
    read_only(&w, false);
    feed_until(
        &mut w,
        &mut rng,
        &mut oracle,
        &series,
        &mut clock,
        false,
        61,
    );
    assert_eq!(stored(&w), oracle.data, "accepted frames are all stored");
}
