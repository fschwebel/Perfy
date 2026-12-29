//! `Timeline` and `Explain` on the database of `timeline_tests`: an idle minute, two minutes of an all-core
//! compile, an idle minute; the runs match the console's rows (`tests/golden/timeline-*.txt`).

use super::*;
use crate::analytics::tests::{Harness, T0, second};
use perfy_testkit::check;
use perfy_wire::codec::{from_bytes, to_bytes};

const SECONDS: i64 = 240;

fn scenario(name: &str) -> Harness {
    let mut h = Harness::new(name, true);
    for t in 0..SECONDS {
        let busy_from = if t < 180 { 60 } else { i64::MAX };
        h.feed(&second(t, busy_from));
    }
    h.stop();
    h
}

fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

fn request(from: i64, to: i64, per: TimelinePer, workload: Option<u8>) -> TimelineRequest {
    TimelineRequest {
        from: at(from),
        to: at(to),
        per,
        workload,
    }
}

fn ask(h: &Harness, req: &TimelineRequest) -> Result<TimelineReply, Refusal> {
    timeline(
        &h.dir.join("perfy.db"),
        &Arc::new(SharedOpenBlock::new()),
        req,
    )
}

/// The runs per second are the rows of `timeline-seconds.txt`: idle 60 s, CPU_ALL limited 120 s (BUILD; the centred S~
/// of DEC-224 has no onset delay), idle 60 s; and the reply passes the wire's checks (runs in order, without overlap).
#[test]
fn runs_per_second_are_the_console_rows() {
    let h = scenario("timeline-wire-seconds");
    let reply = ask(&h, &request(0, SECONDS, TimelinePer::Second, None)).expect("timeline");
    type Row<'a> = (i64, u32, LabelState, Option<&'a str>, Option<u8>);
    let rows: Vec<Row> = reply
        .runs
        .iter()
        .map(|r| {
            (
                r.from.micros_since(at(0)) / 1_000_000,
                r.seconds,
                r.state,
                r.limiter.as_ref().map(Name::as_str),
                r.workload,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (0, 60, LabelState::Idle, None, None),
            (60, 120, LabelState::Limited, Some("CPU_ALL"), Some(3)),
            (180, 60, LabelState::Idle, None, None),
        ]
    );
    assert_eq!(
        reply.runs[1].reason.as_ref().map(Name::as_str),
        Some("DOMINANT_MAX")
    );
    assert_eq!(reply.episodes.len(), 1);
    assert_eq!(reply.episodes[0].resource.as_str(), "CPU_ALL");
    assert_eq!(reply.sessions.len(), 1);
    assert_eq!(reply.sessions[0].workload, 3);
    assert_eq!(reply.sessions[0].limiters[0].name.as_str(), "CPU_ALL");
    let bytes = to_bytes(&reply).expect("encodes");
    assert_eq!(from_bytes::<TimelineReply>(&bytes), Ok(reply));
}

#[test]
fn runs_per_minute_merge_minutes_with_the_same_main_label() {
    let h = scenario("timeline-wire-minutes");
    let reply = ask(&h, &request(0, SECONDS, TimelinePer::Minute, None)).expect("timeline");
    let rows: Vec<(i64, i64, LabelState, Option<&str>)> = reply
        .runs
        .iter()
        .map(|r| {
            (
                r.from.micros_since(at(0)) / 1_000_000,
                r.to.micros_since(at(0)) / 1_000_000,
                r.state,
                r.limiter.as_ref().map(Name::as_str),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (0, 60, LabelState::Idle, None),
            (60, 180, LabelState::Limited, Some("CPU_ALL")),
            (180, 240, LabelState::Idle, None),
        ]
    );
    to_bytes(&reply).expect("encodes");
}

#[test]
fn a_workload_keeps_only_its_runs_episodes_and_sessions() {
    let h = scenario("timeline-wire-workload");
    let build = ask(&h, &request(0, SECONDS, TimelinePer::Second, Some(3))).expect("timeline");
    assert_eq!(build.runs.len(), 1);
    assert!(build.runs.iter().all(|r| r.workload == Some(3)));
    let game = ask(&h, &request(0, SECONDS, TimelinePer::Second, Some(2))).expect("timeline");
    assert!(game.runs.is_empty() && game.episodes.is_empty() && game.sessions.is_empty());
}

/// Property: for any range of the scenario, at either resolution, the runs lie in the reply's range, in order and
/// without overlap (the reply encodes), and the labelled seconds never exceed the range.
#[test]
fn runs_cover_any_range_without_overlap() {
    let h = scenario("timeline-wire-property");
    check("timeline-wire-runs", 200, |rng, _| {
        let from = rng.range_i64(-120, SECONDS);
        let to = from + rng.range_i64(1, 400);
        let per = if rng.chance(0.5) {
            TimelinePer::Second
        } else {
            TimelinePer::Minute
        };
        let reply = ask(&h, &request(from, to, per, None)).map_err(|e| e.1)?;
        to_bytes(&reply).map_err(|e| format!("[{from}, {to}) {per:?}: {e}"))?;
        let seconds: u64 = reply.runs.iter().map(|r| u64::from(r.seconds)).sum();
        let span = reply.to.micros_since(reply.from) / 1_000_000;
        if seconds > span.unsigned_abs() {
            return Err(format!("{seconds} s labelled in a range of {span} s"));
        }
        Ok(())
    });
}

#[test]
fn ranges_beyond_their_limit_are_refused() {
    let h = scenario("timeline-wire-limits");
    let six_hours = MAX_SECOND_RANGE_S;
    let e = ask(&h, &request(0, six_hours + 1, TimelinePer::Second, None)).expect_err("too long");
    assert_eq!(e.0, ErrorCode::BadRequest);
    ask(&h, &request(0, six_hours, TimelinePer::Second, None)).expect("six hours");
    let e = ask(
        &h,
        &request(0, MAX_MINUTE_RANGE_S + 60, TimelinePer::Minute, None),
    )
    .expect_err("too long");
    assert_eq!(e.0, ErrorCode::BadRequest);
    let old = TimelineRequest {
        from: Timestamp::from_secs(0),
        to: Timestamp::from_secs(60),
        per: TimelinePer::Second,
        workload: None,
    };
    assert_eq!(ask(&h, &old).expect_err("1970").0, ErrorCode::BadRequest);
}

/// Explain returns the console's trace (`tests/golden/explain-compile.txt`) line by line.
#[test]
fn explain_returns_the_console_trace() {
    let h = scenario("timeline-wire-explain");
    let db = h.dir.join("perfy.db");
    let shared = Arc::new(SharedOpenBlock::new());
    let reply = explain(
        &db,
        &shared,
        Timestamp::from_micros(at(150).micros() + 400_000),
    )
    .expect("explain");
    assert_eq!(reply.at, at(150));
    assert_eq!(reply.from, at(150 - crate::recompute::WARM_UP_SECONDS));
    let golden = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/explain-compile.txt"),
    )
    .expect("golden");
    let lines: Vec<&str> = reply.lines.iter().map(Line::as_str).collect();
    assert_eq!(lines, golden.lines().collect::<Vec<_>>());
    to_bytes(&reply).expect("encodes");
    let e = explain(&db, &shared, at(SECONDS + 10)).expect_err("no data");
    assert_eq!(e.0, ErrorCode::BadRequest);
}

/// 513-tests-4: Explain of a stored second whose process block does not decode is refused as `BadRequest`, as a
/// second without stored data is (the service answered from what the store holds), and its detail starts with the
/// words the window matches to say it in its own sentence ([`crate::timeline::NOT_READ`]).
#[test]
fn explain_of_a_second_that_was_not_read_is_a_bad_request_the_window_recognises() {
    use crate::relabel::tests::{corrupt_proc_block, f10d, live};
    let h = live("timeline-wire-explain-unread", &f10d(3600), false);
    let db = h.dir.join("perfy.db");
    corrupt_proc_block(&db, crate::analytics::ANALYSED_GROUP, at(0));
    let e = explain(&db, &Arc::new(SharedOpenBlock::new()), at(3600 + 400)).expect_err("not read");
    assert_eq!(
        (e.0, e.1.starts_with("process rows not read at ")),
        (ErrorCode::BadRequest, true),
        "{}",
        e.1
    );
}

/// Item 571 (BC-3454): Explain of a stored second whose samples of a series that can change its label do not decode is
/// answered with its trace, recomputed from the series that decode, and one of its lines starts with the words the
/// window matches for its note ([`crate::timeline::EXPLAINED_WITHOUT`]); item 528 refused it as `BadRequest`
/// ("measurements not read"). F10d across 04:00 from its template (BC-3333), a second of the 00:00 block.
#[test]
fn explain_of_a_second_whose_measurements_were_not_read_is_answered_with_the_line_the_window_recognises()
 {
    use crate::relabel::tests::{f10d_live, spoil_chunks};
    let dir = perfy_testkit::TestDir::new("timeline-wire-explain-chunk-unread");
    let db = f10d_live(&dir, false);
    assert_eq!(spoil_chunks(&db, "frame.time.p50", at(0)), 1);
    let reply =
        explain(&db, &Arc::new(SharedOpenBlock::new()), at(4 * 3600 - 100)).expect("explained");
    let noted = reply.lines.iter().any(|l| {
        l.as_str().starts_with(&format!(
            "{} frame.time.p50: ",
            crate::timeline::EXPLAINED_WITHOUT
        ))
    });
    assert!(noted, "{:?}", reply.lines);
}

/// Item 528 (528-tests-3): Explain of a time of a block of the analysed group whose ticks do not decode is refused as
/// `BadRequest`, and its detail starts with the words the window matches for the measurements
/// ([`crate::timeline::MEASUREMENTS_NOT_READ`]). The slower groups' measurements still read: the window says that some
/// of them cannot be read (528-tests-4). F10d across 04:00 from its template (BC-3333), a second of the 00:00 block.
#[test]
fn explain_of_a_second_whose_measurements_were_not_read_is_a_bad_request_the_window_recognises() {
    use crate::relabel::tests::{f10d_live, spoil_ticks};
    let dir = perfy_testkit::TestDir::new("timeline-wire-explain-ticks-unread");
    let db = f10d_live(&dir, false);
    spoil_ticks(&db, crate::analytics::ANALYSED_GROUP, at(0));
    let e =
        explain(&db, &Arc::new(SharedOpenBlock::new()), at(4 * 3600 - 100)).expect_err("not read");
    assert_eq!(
        (e.0, e.1.starts_with("measurements not read at ")),
        (ErrorCode::BadRequest, true),
        "{}",
        e.1
    );
}

/// Item 528 (528-correctness-3): Explain of a stored second without stored process rows whose stored label, which
/// tells whether the store thinned them, does not decode is refused as `BadRequest` too, and its detail starts with
/// the words the window matches for the label ([`crate::timeline::LABELS_NOT_READ`]), not those of a process block.
#[test]
fn explain_of_a_second_whose_thinning_label_was_not_read_is_a_bad_request_the_window_recognises() {
    use crate::relabel::tests::{idle_live, spoil_chunks};
    let dir = perfy_testkit::TestDir::new("timeline-wire-explain-label-unread");
    let db = idle_live(&dir);
    assert_eq!(spoil_chunks(&db, "label.state", at(0)), 1);
    let e = explain(&db, &Arc::new(SharedOpenBlock::new()), at(1205)).expect_err("not read");
    assert_eq!(
        (e.0, e.1.starts_with("labels not read at ")),
        (ErrorCode::BadRequest, true),
        "{}",
        e.1
    );
}

/// H3-02 (BC-1056): with a workload filter, the reply names the time of the other workloads and idle time it
/// leaves out, so it is not read as a recording gap: the BUILD filter of the scenario leaves out its two idle
/// minutes.
#[test]
fn a_workload_filter_names_the_time_it_leaves_out() {
    let h = scenario("timeline-wire-filter-note");
    let build = ask(&h, &request(0, SECONDS, TimelinePer::Second, Some(3))).expect("timeline");
    let notes: Vec<&str> = build.notes.iter().map(Line::as_str).collect();
    assert_eq!(
        notes,
        [
            "Only Compiling is shown: 2 min of other workloads or idle time in the range are left out by the filter \
             (recorded, not gaps)"
        ]
    );
    let all = ask(&h, &request(0, SECONDS, TimelinePer::Second, None)).expect("timeline");
    assert!(all.notes.is_empty(), "{:?}", all.notes);
}

/// Item 597 (BC-911): over `labels::MAX_ROWS` episodes and sessions in the range, the store reads the newest and the
/// reply's notes say how many older ones it did not read; the newest are the ones sent (H3-01).
#[test]
fn rows_past_the_stores_read_cap_are_named_in_a_note() {
    let n = perfy_store::labels::MAX_ROWS + 1;
    let dir = crate::timeline::tests::many_label_rows("timeline-wire-row-cap", n);
    let last = i64::try_from(n).expect("fits") * 60;
    let reply = timeline(
        &dir.join("perfy.db"),
        &Arc::new(SharedOpenBlock::new()),
        &request(0, last, TimelinePer::Minute, None),
    )
    .expect("timeline");
    let notes: Vec<&str> = reply
        .notes
        .iter()
        .map(Line::as_str)
        .filter(|l| l.contains("older one(s) were not"))
        .collect();
    assert_eq!(
        (notes, reply.episodes.last().map(|e| e.start)),
        (
            vec![
                "the range holds more than 10000 episodes: the newest were read, 1 older one(s) were not",
                "the range holds more than 10000 sessions: the newest were read, 1 older one(s) were not",
            ],
            Some(at(last - 60))
        )
    );
}

/// Item 597 (BC-911): a session row that does not decode is named in the notes, as an episode row is.
#[test]
fn a_session_row_that_does_not_decode_is_named_in_a_note() {
    let dir = crate::timeline::tests::one_session_not_decoding("timeline-wire-session-corrupt");
    let reply = timeline(
        &dir.join("perfy.db"),
        &Arc::new(SharedOpenBlock::new()),
        &request(0, 180, TimelinePer::Minute, None),
    )
    .expect("timeline");
    assert_eq!(
        (
            reply.sessions.len(),
            reply
                .notes
                .iter()
                .any(|l| l.as_str() == "1 session row(s) could not be read")
        ),
        (1, true),
        "{:?}",
        reply.notes
    );
}

/// Review 597-correctness-1: with every source of notes at once (12 notes, per minute over a damaged store), the
/// reply keeps the notes the window and `perfy export` take back from their text, which come last or in the middle:
/// the events refused, the events the cap left out and the merged runs. Before, the cap of 8 kept the first 7 and the
/// window read no event left out.
#[test]
fn a_full_list_of_notes_keeps_the_notes_read_back() {
    let notes = vec![
        "2 stored day(s) of label rollups could not be read and were recomputed".to_owned(),
        "labels from 2026-10-01 00:00 UTC to 2026-10-01 01:00 UTC not read, left out (label.state: the block does not \
         decode)"
            .to_owned(),
        other_workloads_note(2, 3_600_000_000),
        perfy_wire::timeline::merged_runs_note(6000, "2 s", 3050),
        crate::timeline::rows_cap_note("episodes", 3),
        "1 episode row(s) could not be read".to_owned(),
        crate::timeline::rows_cap_note("sessions", 4),
        "1 session row(s) could not be read".to_owned(),
        crate::ipc::sessions_wire::events_note(5),
        perfy_wire::advice::refused_events_note(2, None),
        "1 disk-full event row(s) from before the range could not be read: a disk-full episode that reaches into the \
         range may be missing"
            .to_owned(),
        perfy_wire::advice::capped_events_note(12),
    ];
    let kept = kept_notes(notes);
    let texts: Vec<&str> = kept.iter().map(Line::as_str).collect();
    let sum = |count: fn(&str) -> u64| texts.iter().map(|l| count(l)).sum::<u64>();
    assert_eq!(
        (
            texts.len(),
            sum(perfy_wire::advice::capped_events_in_note),
            sum(perfy_wire::advice::refused_events_in_note),
            texts
                .iter()
                .any(|l| perfy_wire::timeline::is_merged_runs_note(l)),
            texts.contains(&"... and 5 more"),
        ),
        (MAX_TIMELINE_NOTES, 12, 2, true, true),
        "{texts:#?}"
    );
}

fn run(from: i64, to: i64, state: LabelState, workload: Option<u8>) -> TimelineRun {
    TimelineRun {
        from: at(from),
        to: at(to),
        seconds: u32::try_from(to - from).unwrap_or(u32::MAX),
        state,
        limiter: None,
        also_on: Vec::new(),
        workload,
        confidence: Some(0.5),
        reason: None,
        tags: Vec::new(),
    }
}

/// H3-01 (BC-1056): 5000 runs of one second (GPU and CPU limits alternating, as in a game) over 6 h are merged
/// into at most `MAX_RUNS` runs that cover the same seconds: the newest second is covered, the labelled seconds
/// are kept, a gap stays a gap, and the reply passes the wire's checks.
#[test]
fn runs_over_the_cap_are_merged_and_cover_the_whole_range() {
    let mut runs: Vec<TimelineRun> = (0..5000)
        .map(|s| {
            let state = if s % 2 == 0 {
                LabelState::Limited
            } else {
                LabelState::Unconstrained
            };
            run(s, s + 1, state, Some(2))
        })
        .collect();
    // A recording gap of 100 s, then 1000 more runs.
    runs.extend((5100..6100).map(|s| run(s, s + 1, LabelState::Limited, Some(2))));
    let (merged, width) = coalesce(runs, (at(0), at(6100)), SECOND_US, MAX_RUNS);
    assert!(
        merged.len() <= MAX_RUNS && width.is_some(),
        "{}",
        merged.len()
    );
    assert_eq!(
        merged.last().map(|r| r.to),
        Some(at(6100)),
        "the newest second"
    );
    assert_eq!(merged.first().map(|r| r.from), Some(at(0)));
    let seconds: u64 = merged.iter().map(|r| u64::from(r.seconds)).sum();
    assert_eq!(seconds, 6000, "every labelled second is kept");
    let gaps: Vec<(Timestamp, Timestamp)> = merged
        .windows(2)
        .filter_map(|w| match w {
            [a, b] if a.to != b.from => Some((a.to, b.from)),
            _ => None,
        })
        .collect();
    assert_eq!(gaps, [(at(5000), at(5100))], "only the recording gap");
    let reply = TimelineReply {
        from: at(0),
        to: at(6100),
        per: TimelinePer::Second,
        workload: None,
        runs: merged,
        runs_left_out: 0,
        episodes: Vec::new(),
        episodes_left_out: 0,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    };
    to_bytes(&reply).expect("the merged runs pass the wire's checks");
}

/// Item 238 (BC-1801): two rounds of a live range of the same length, 13 s apart, merge the seconds they share
/// into the same runs: the bins are counted from the epoch, not from the range's start, and the width comes from
/// the range's length. Failed before the fix: the odd shift moved every two-second bin by one second, so each
/// merged run took another label for the same seconds.
#[test]
fn a_live_range_keeps_its_merged_runs_from_round_to_round() {
    let runs = |from: i64, to: i64| -> Vec<TimelineRun> {
        (from..to)
            .map(|s| {
                let state = if s % 3 == 0 {
                    LabelState::Limited
                } else {
                    LabelState::Unconstrained
                };
                run(s, s + 1, state, Some(2))
            })
            .collect()
    };
    let (a, wa) = coalesce(runs(0, 6100), (at(0), at(6100)), SECOND_US, MAX_RUNS);
    let (b, wb) = coalesce(runs(13, 6113), (at(13), at(6113)), SECOND_US, MAX_RUNS);
    assert_eq!((wa, wb), (Some(2 * SECOND_US), Some(2 * SECOND_US)));
    let inside = |list: &[TimelineRun]| -> Vec<TimelineRun> {
        list.iter()
            .filter(|r| r.from >= at(100) && r.to <= at(6000))
            .cloned()
            .collect()
    };
    let shared = inside(&a);
    assert!(shared.len() > 2000, "{}", shared.len());
    assert_eq!(shared, inside(&b));
}

/// H3-01: within the cap nothing is merged; a merged run takes the label of its run with the most seconds and the
/// seconds-weighted confidence.
#[test]
fn a_merged_run_takes_its_main_label() {
    let runs = vec![
        run(0, 1, LabelState::Idle, None),
        run(1, 4, LabelState::Limited, Some(3)),
    ];
    let (same, width) = coalesce(runs.clone(), (at(0), at(4)), SECOND_US, 2);
    assert_eq!((same, width), (runs.clone(), None));
    let (merged, width) = coalesce(runs, (at(0), at(4)), SECOND_US, 1);
    let [m] = merged.as_slice() else {
        panic!("one run: {merged:?}");
    };
    assert_eq!(
        (m.from, m.to, m.seconds, m.state, m.workload, m.confidence),
        (at(0), at(4), 4, LabelState::Limited, Some(3), Some(0.5))
    );
    assert!(width.is_some());
}

/// Item 577 (BC-3526): the runs of a reply over the cap (5000 runs of one second, alternating labels) are merged
/// and the reply's notes carry the merged-runs note in the words `perfy export` finds
/// (`perfy_wire::timeline::is_merged_runs_note`), once; within the cap no note is added.
#[test]
fn runs_merged_over_the_cap_carry_the_note_perfy_export_finds() {
    let runs: Vec<TimelineRun> = (0..5000)
        .map(|s| {
            let state = if s % 2 == 0 {
                LabelState::Limited
            } else {
                LabelState::Unconstrained
            };
            run(s, s + 1, state, Some(2))
        })
        .collect();
    let mut notes = Vec::new();
    let kept = capped_runs(runs.clone(), (at(0), at(5000)), SECOND_US, &mut notes);
    assert!(kept.len() <= MAX_RUNS, "{}", kept.len());
    let found: Vec<&String> = notes
        .iter()
        .filter(|n| perfy_wire::timeline::is_merged_runs_note(n))
        .collect();
    assert_eq!(found.len(), 1, "{notes:?}");
    let mut within = Vec::new();
    let all = capped_runs(
        runs[..MAX_RUNS].to_vec(),
        (at(0), at(5000)),
        SECOND_US,
        &mut within,
    );
    assert_eq!((all.len(), within.len()), (MAX_RUNS, 0), "{within:?}");
}

/// BC-2882 (#130): the note of a workload filter names the workload as the window does ("Only Game is shown" before).
#[test]
fn the_filter_note_names_the_workload_as_the_window_does() {
    let note = other_workloads_note(perfy_analyze::workload::Workload::Game.code(), 60_000_000);
    assert!(note.starts_with("Only Gaming is shown: "), "{note}");
    let unknown = other_workloads_note(200, 0);
    assert!(
        unknown.starts_with("Only this workload is shown: "),
        "{unknown}"
    );
}

/// Item 447 (BC-66): the tag seconds of two damaged stored buckets add up past `u32::MAX`; the per-minute runs
/// count at most a minute per bucket and never overflow (the sum panicked, so every per-minute Timeline over the
/// range answered Internal).
#[test]
fn hostile_tag_seconds_of_stored_buckets_do_not_overflow_a_run() {
    use perfy_store::label_rollup::{Combo, LabelBucket, LabelRollup};
    let combo = Combo {
        state: perfy_analyze::label::State::Unconstrained.code(),
        dominant: None,
        workload: None,
    };
    let bucket = |index| LabelBucket {
        index,
        seconds: 60,
        combos: vec![(combo, 60)],
        tags: vec![(0, u32::MAX)],
        ..LabelBucket::default()
    };
    let rollup = LabelRollup {
        level: perfy_store::rollup::Level::L1,
        day: at(0),
        resources: Vec::new(),
        buckets: vec![bucket(0), bucket(1)],
        overlaps_counted: true,
    };
    let runs = minute_runs(&[rollup], at(0), at(120), None);
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].seconds, 120);
}

fn unread(from: i64, to: i64, quarantined: bool) -> UnreadSpan {
    UnreadSpan {
        from: at(from).micros(),
        to: at(to).micros(),
        cause: "label.tags: the block of 2026-10-04T00:00:00Z does not decode (bad checksum)"
            .into(),
        quarantined,
        block: (at(from).micros(), at(to).micros()),
        past_bound: false,
    }
}

/// Item 531: the spans of several series and blocks become the reply's spans: clipped to the range, merged where they
/// overlap or touch (quarantined only when each part is), in time order; reversed, empty and outside spans left out;
/// over the cap the newest are kept and the others counted, and the result passes the wire's checks.
#[test]
fn not_read_spans_are_merged_clipped_and_capped_for_the_wire() {
    let range = (at(0), at(600));
    let (spans, left) = not_read_spans(
        &[
            unread(300, 400, true),
            unread(-50, 20, false),
            unread(350, 450, true),
            unread(450, 500, false),
            unread(550, 700, true),
            unread(80, 70, false),
            unread(700, 800, false),
        ],
        range,
    );
    let got: Vec<(i64, i64, NotReadCause)> = spans
        .iter()
        .map(|s| (s.from.micros(), s.to.micros(), s.cause))
        .collect();
    assert_eq!(
        (got, left),
        (
            vec![
                (at(0).micros(), at(20).micros(), NotReadCause::Undecodable),
                (
                    at(300).micros(),
                    at(500).micros(),
                    NotReadCause::Undecodable
                ),
                (
                    at(550).micros(),
                    at(600).micros(),
                    NotReadCause::Quarantined
                ),
            ],
            0
        )
    );
    let many: Vec<UnreadSpan> = (0..300).map(|i| unread(i * 2, i * 2 + 1, true)).collect();
    let (spans, left) = not_read_spans(&many, range);
    let first = spans.first().map(|s| s.from);
    assert_eq!((spans.len(), left, first), (MAX_NOT_READ, 44, Some(at(88))));
    let reply = TimelineNotRead {
        reply: TimelineReply {
            from: range.0,
            to: range.1,
            per: TimelinePer::Second,
            workload: None,
            runs: Vec::new(),
            runs_left_out: 0,
            episodes: Vec::new(),
            episodes_left_out: 0,
            sessions: Vec::new(),
            sessions_left_out: 0,
            events: Vec::new(),
            notes: Vec::new(),
        },
        not_read: spans,
        not_read_left_out: left,
    };
    assert!(to_bytes(&reply).is_ok());
}

/// Item 531: the seconds a per-second read leaves out are its spans cut to the stretches of skipped ticks (a whole
/// second without a tick ends one); a span without a skipped tick takes the stretches of its block's ticks in the
/// span (review 531-correctness-1, BC-3577): none when the block's ticks lie outside it or none is known, the whole
/// span only when the block's ticks row is unread.
#[test]
fn the_seconds_left_out_are_the_stretches_of_the_block_ticks() {
    use crate::timeline::BlockTicks;
    let tick = |s: i64| at(s).micros();
    let span = |from: i64, to: i64, block: (i64, i64)| UnreadSpan {
        block: (tick(block.0), tick(block.1)),
        ..unread(from, to, false)
    };
    let read = crate::timeline::StoredRead {
        labels: Vec::new(),
        unread: vec![
            span(0, 100, (0, 100)),
            span(300, 400, (200, 400)),
            span(400, 500, (400, 600)),
            span(600, 700, (600, 900)),
            span(1000, 1100, (1000, 1200)),
        ],
        skipped: [10, 11, 12, 14, 15, 99].into_iter().map(tick).collect(),
    };
    let got: Vec<(i64, i64)> = read
        .left_out_with(|block| {
            Ok(match block.0 / 1_000_000 - at(0).micros() / 1_000_000 {
                // Ticks only before the span (the range starts in the block's tail without a tick).
                200 => BlockTicks::Known(vec![tick(210), tick(299)]),
                // Ticks in the span, none read by the read's series.
                400 => BlockTicks::Known(vec![tick(420), tick(421), tick(480)]),
                600 => BlockTicks::None,
                _ => BlockTicks::Unreadable,
            })
        })
        .expect("left out")
        .iter()
        .map(|u| (u.from, u.to))
        .collect();
    assert_eq!(
        got,
        vec![
            (tick(10), tick(13)),
            (tick(14), tick(16)),
            (tick(99), tick(100)),
            (tick(420), tick(422)),
            (tick(480), tick(481)),
            (tick(1000), tick(1100)),
        ]
    );
}

/// Review 531-tests-2 and 531-wording-3: the note counts blocks, not the pieces a block is cut into (the stretches or
/// minutes of its ticks): two pieces of one block are one block, named from the first piece's start to the last
/// piece's end; a piece of another block is "1 more".
#[test]
fn the_note_counts_the_pieces_of_one_block_as_one_block() {
    let block = (at(0).micros(), at(7200).micros());
    let piece = |from: i64, to: i64| UnreadSpan {
        block,
        ..unread(from, to, true)
    };
    let one = crate::timeline::unread_text(&[piece(0, 600), piece(3000, 3600)]);
    let two = crate::timeline::unread_text(&[
        piece(0, 600),
        piece(3000, 3600),
        UnreadSpan {
            block: (at(7200).micros(), at(9000).micros()),
            ..unread(7200, 7800, true)
        },
    ]);
    let from = crate::format::utc(at(0));
    let to = crate::format::utc(at(3600));
    let head = format!("labels from {from} to {to} not read, left out (label.tags: ");
    assert_eq!(
        (
            one.as_deref()
                .is_some_and(|t| t.starts_with(&head) && t.ends_with("(bad checksum))")),
            two.as_deref().is_some_and(|t| t.starts_with(&head)
                && t.ends_with("(bad checksum)); 1 more stored label block not read")),
        ),
        (true, true),
        "{one:?} {two:?}"
    );
}

/// Item 585: a chart reply keeps at most `MAX_SERIES_NOT_READ` spans per series, the newest, and counts the others; the
/// part passes the wire's checks for one envelope.
#[test]
fn a_chart_reply_keeps_the_newest_spans_of_a_series_up_to_its_bound() {
    use perfy_wire::ui::{ChartNotRead, MAX_SERIES_NOT_READ, SeriesNotRead};
    let range = (at(0), at(800));
    let many: Vec<UnreadSpan> = (0..300).map(|i| unread(i * 2, i * 2 + 1, false)).collect();
    let (spans, left) = not_read_spans_at_most(&many, range, MAX_SERIES_NOT_READ);
    let first = spans.first().map(|s| s.from);
    assert_eq!(
        (spans.len(), left, first),
        (MAX_SERIES_NOT_READ, 44, Some(at(88)))
    );
    let part = ChartNotRead {
        from: range.0,
        to: range.1,
        series: vec![SeriesNotRead {
            spans,
            left_out: left,
        }],
    };
    let reply = perfy_wire::ui::SeriesDataNotRead {
        data: perfy_wire::ui::SeriesData {
            tier: perfy_wire::ui::Tier::Raw,
            series: vec![perfy_wire::ui::SeriesEnvelope {
                id: perfy_model::identity::SeriesId(1),
                columns: Vec::new(),
                gaps: Vec::new(),
            }],
        },
        not_read: part,
    };
    assert!(to_bytes(&reply).is_ok());
}
