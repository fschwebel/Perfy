//! Behaviour of the replay source: tick order, the manual clock, externally driven time and errors.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use fixtures::*;
use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::time::{Clock, Timestamp, qpc_micros_between};
use perfy_replay::replay::{ReplaySource, ReplayTick};
use perfy_replay::trace::{Trace, TraceEntry, TraceError};
use perfy_testkit::{TestDir, check};
use std::io::{BufReader, Cursor};

#[test]
fn steps_group_the_frames_of_each_tick_in_order() {
    let mut source = ReplaySource::from_trace(&small()).expect("valid trace");
    let ticks: Vec<ReplayTick> = source.by_ref().map(|t| t.expect("tick")).collect();
    let summary: Vec<(Timestamp, Vec<GroupId>)> = ticks
        .iter()
        .map(|t| (t.at, t.frames.iter().map(|f| f.group).collect()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (at(0), vec![GroupId(1), GroupId(2)]),
            (at(1), vec![GroupId(1)]),
            (at(2), vec![GroupId(1)]),
        ]
    );
}

#[test]
fn the_clock_follows_the_replayed_ticks() {
    let mut source = ReplaySource::from_trace(&small()).expect("valid trace");
    let clock = source.clock();
    assert_eq!(clock.now_utc(), at(0), "starts at the first tick");
    let qpc0 = clock.now_qpc();
    while let Some(tick) = source.step().expect("step") {
        assert_eq!(clock.now_utc(), tick.at);
        assert_eq!(
            qpc_micros_between(qpc0, clock.now_qpc(), clock.qpc_frequency()),
            tick.at.micros_since(at(0)),
            "QPC advances with UTC"
        );
    }
}

#[test]
fn replayed_frames_equal_the_trace_for_generated_traces() {
    check("replay-frames", 2_000, |rng, _| {
        let trace = trace(rng);
        let source = ReplaySource::from_trace(&trace).map_err(|e| e.to_string())?;
        let mut frames: Vec<GroupFrame> = Vec::new();
        let mut last: Option<Timestamp> = None;
        for tick in source {
            let tick = tick.map_err(|e| e.to_string())?;
            if last.is_some_and(|l| l >= tick.at) {
                return Err(format!("ticks out of order at {:?}", tick.at));
            }
            if tick.frames.iter().any(|f| f.tick != tick.at) {
                return Err(format!("a frame of another tick in {:?}", tick.at));
            }
            last = Some(tick.at);
            frames.extend(tick.frames);
        }
        if frames != trace.frames {
            return Err("replayed frames differ from the trace".into());
        }
        Ok(())
    });
}

#[test]
fn due_returns_the_frames_the_clock_has_reached() {
    let mut source = ReplaySource::from_trace(&small()).expect("valid trace");
    let clock = source.clock();
    let groups = |entries: Vec<TraceEntry>| -> Vec<(i64, u16)> {
        entries
            .iter()
            .map(|e| (e.frame.tick.micros_since(at(0)) / SECOND, e.frame.group.0))
            .collect()
    };
    assert_eq!(groups(source.due().expect("due")), vec![(0, 1), (0, 2)]);
    assert!(source.due().expect("due").is_empty(), "nothing twice");
    clock.advance_micros(SECOND / 2);
    assert!(source.due().expect("due").is_empty(), "tick 1 not reached");
    clock.advance_micros(2 * SECOND);
    assert_eq!(groups(source.due().expect("due")), vec![(1, 1), (2, 1)]);
    assert_eq!(source.next_tick().expect("peek"), None);
}

#[test]
fn the_clock_never_moves_backwards() {
    let mut source = ReplaySource::from_trace(&small()).expect("valid trace");
    let clock = source.clock();
    clock.advance_micros(10 * SECOND);
    let tick = source.step().expect("step").expect("first tick");
    assert_eq!(tick.at, at(0));
    assert_eq!(clock.now_utc(), at(10));
}

#[test]
fn an_empty_trace_replays_nothing() {
    let mut source = ReplaySource::from_trace(&empty()).expect("valid trace");
    assert_eq!(source.clock().now_utc(), Timestamp::from_micros(0));
    assert_eq!(source.next_tick().expect("peek"), None);
    assert!(source.step().expect("step").is_none());
    assert!(source.due().expect("due").is_empty());
}

#[test]
fn an_invalid_trace_is_refused_before_replay() {
    let mut t = small();
    t.frames.swap(0, 2);
    assert!(matches!(
        ReplaySource::from_trace(&t),
        Err(TraceError::Encode(_))
    ));
}

#[test]
fn a_corrupt_stream_ends_the_replay_with_one_error() {
    let t = small();
    let frames = [
        t.frames[0].clone(),
        t.frames[2].clone(),
        t.frames[1].clone(),
    ];
    let bytes = raw_trace(&t.header, &frames);
    let mut source = ReplaySource::open(Cursor::new(bytes)).expect("header and first frame");
    let results: Vec<Result<ReplayTick, TraceError>> = source.by_ref().collect();
    assert_eq!(results.len(), 2, "{results:?}");
    assert!(results[0].is_ok(), "tick 0 replays");
    assert!(matches!(
        results[1],
        Err(TraceError::Decode { record: 3, .. })
    ));
    assert!(source.step().is_err(), "stays failed");
}

#[test]
fn a_trace_file_replays_from_disk() {
    let dir = TestDir::new("replay-file");
    let path = dir.join("small.ptrace");
    std::fs::write(&path, small().to_bytes().expect("encodes")).expect("write");
    let file = std::fs::File::open(&path).expect("open");
    let mut source = ReplaySource::open(BufReader::new(file)).expect("replay");
    assert_eq!(source.header(), &small().header);
    let frames: Vec<GroupFrame> = source
        .by_ref()
        .flat_map(|t| t.expect("tick").frames)
        .collect();
    assert_eq!(frames, small().frames);
    assert_eq!(source.clock().now_utc(), at(2));
}

#[test]
fn replay_of_bytes_equals_replay_of_the_decoded_trace() {
    let bytes = small().to_bytes().expect("encodes");
    let from_bytes: Vec<ReplayTick> = ReplaySource::open(Cursor::new(bytes.clone()))
        .expect("replay")
        .map(|t| t.expect("tick"))
        .collect();
    let decoded = Trace::from_bytes(&bytes).expect("decodes");
    let from_trace: Vec<ReplayTick> = ReplaySource::from_trace(&decoded)
        .expect("replay")
        .map(|t| t.expect("tick"))
        .collect();
    assert_eq!(from_bytes, from_trace);
}
