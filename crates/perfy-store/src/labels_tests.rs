//! Episodes and sessions: committed with the stage row, read back by range, blobs bounded and robust.

use super::*;
use crate::testutil::{BASE, SECOND, fixture, frame};
use crate::writer::StagePolicy;
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_testkit::TestDir;

pub(crate) fn episode(start_s: i64, len_s: i64) -> EpisodeRow {
    EpisodeRow {
        resource: 0x10,
        entity: "cpu/pkg0".into(),
        start: Timestamp::from_micros(BASE + start_s * SECOND),
        end: Timestamp::from_micros(BASE + (start_s + len_s) * SECOND),
        sustained: len_s >= 60,
        tags: 1 << 7,
        confidence: 0.8125,
        workload: Some(3),
        version: 1,
        top: vec![("cl.exe".into(), 0.85), ("link.exe".into(), 0.0625)],
    }
}

pub(crate) fn session(start_s: i64, len_s: i64) -> SessionRow {
    SessionRow {
        workload: 3,
        start: Timestamp::from_micros(BASE + start_s * SECOND),
        end: Timestamp::from_micros(BASE + (start_s + len_s) * SECOND),
        seconds: u32::try_from(len_s).unwrap_or(1),
        version: 1,
        states: vec![(2, 250), (3, 50)],
        limiters: vec![(0x10, "cpu/pkg0".into(), 250)],
        peaks: vec![(0x10, "cpu/pkg0".into(), 0.995), (0x30, "mem".into(), 0.0)],
        means: vec![(0x10, "cpu/pkg0".into(), 0.8125, 240)],
        top: vec![("cl.exe".into(), 0.85)],
        fps_p50: None,
        fps_p1: Some(59.5),
    }
}

#[test]
fn episodes_and_sessions_are_committed_with_the_stage_row_and_read_by_range() {
    let dir = TestDir::new("labels-rows");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    let s = series[&GroupId(1)][0];
    assert!(w.record_episode(episode(0, 30)));
    assert!(w.record_episode(episode(100, 600)));
    assert!(w.record_session(session(0, 700)));
    w.accept(&frame(
        GroupId(1),
        BASE,
        &[(s, Some(1.0), SampleFlags::NONE)],
    ))
    .expect("frame");
    assert_eq!(
        episodes(
            w.connection(),
            Timestamp::from_micros(0),
            Timestamp::from_micros(i64::MAX)
        )
        .expect("read")
        .rows
        .len(),
        0,
        "nothing before the stage commit"
    );
    w.stage().expect("stage");
    let all = episodes(
        w.connection(),
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .expect("read");
    assert_eq!(all.rows, [episode(0, 30), episode(100, 600)]);
    let overlapping = episodes(
        w.connection(),
        Timestamp::from_micros(BASE + 30 * SECOND),
        Timestamp::from_micros(BASE + 101 * SECOND),
    )
    .expect("read");
    assert_eq!(overlapping.rows, [episode(100, 600)], "end is exclusive");
    let sessions = sessions(
        w.connection(),
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .expect("read");
    assert_eq!(sessions.rows, [session(0, 700)]);
}

#[test]
fn rows_that_cannot_be_stored_are_refused_before_the_commit() {
    let dir = TestDir::new("labels-invalid");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    let mut bad = episode(0, 10);
    bad.end = bad.start;
    assert!(!w.record_episode(bad));
    let mut bad = episode(0, 10);
    bad.confidence = f64::NAN;
    assert!(!w.record_episode(bad));
    let mut bad = episode(0, 10);
    bad.top = vec![("x".into(), 0.1); MAX_LIST + 1];
    assert!(!w.record_episode(bad));
    let mut bad = session(0, 100);
    bad.peaks.push((1, "x".repeat(MAX_TEXT + 1), 0.5));
    assert!(!w.record_session(bad));
    let mut bad = session(0, 100);
    bad.fps_p50 = Some(f64::INFINITY);
    assert!(!w.record_session(bad));
    assert_eq!(w.stage().expect("stage"), 0);
    let read = episodes(
        w.connection(),
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .expect("read");
    assert!(read.rows.is_empty());
}

#[test]
fn blobs_round_trip() {
    let s = session(0, 300);
    let mut back = SessionRow {
        states: Vec::new(),
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        ..s.clone()
    };
    decode_summary(&mut back, &encode_summary(&s)).expect("decode");
    assert_eq!(back, s);
    let e = episode(0, 10);
    assert_eq!(decode_top(&encode_top(&e.top)).expect("decode"), e.top);
}

#[test]
fn arbitrary_bytes_never_panic_the_decoders() {
    perfy_testkit::check("labels-blob-decode", 100_000, |rng, _| {
        let len = rng.below(96) as usize;
        let mut data = rng.bytes(len);
        if rng.chance(0.5)
            && let Some(first) = data.first_mut()
        {
            *first = VERSION;
        }
        let _ = decode_top(&data);
        let mut row = session(0, 1);
        let _ = decode_summary(&mut row, &data);
        Ok(())
    });
}

/// The session of the summary goldens.
pub(crate) fn golden_session() -> SessionRow {
    SessionRow {
        workload: 3,
        start: Timestamp::from_micros(BASE),
        end: Timestamp::from_micros(BASE + 300 * SECOND),
        seconds: 300,
        version: 1,
        states: vec![(2, 250)],
        limiters: vec![(0x10, "cpu/pkg0".into(), 250)],
        peaks: vec![(0x10, "cpu/pkg0".into(), 0.995)],
        means: vec![(0x10, "cpu/pkg0".into(), 0.8125, 240)],
        top: vec![("cl.exe".into(), 0.85)],
        fps_p50: None,
        fps_p1: Some(59.5),
    }
}

fn golden(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(name)
}

/// Version 1 summaries (before DEC-99 item 5) still decode, without means.
#[test]
fn version_1_summaries_still_decode() {
    let text = std::fs::read_to_string(golden("session-summary-v1.hex")).expect("fixture");
    let mut back = SessionRow {
        states: Vec::new(),
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p1: None,
        ..golden_session()
    };
    decode_summary(&mut back, &perfy_testkit::golden::from_hex_dump(&text)).expect("decode");
    assert_eq!(
        back,
        SessionRow {
            means: Vec::new(),
            ..golden_session()
        }
    );
}

/// The version 2 layout must never change.
#[test]
fn summary_layout_is_stable() {
    let blob = encode_summary(&golden_session());
    assert_eq!(blob.first(), Some(&SUMMARY_VERSION));
    perfy_testkit::golden::assert_bytes(&golden("session-summary-v2.hex"), &blob);
}

#[test]
fn a_mean_over_no_on_second_is_refused() {
    let mut s = golden_session();
    s.means[0].3 = 0;
    assert!(!s.valid());
    let mut back = golden_session();
    assert!(decode_summary(&mut back, &encode_summary(&s)).is_err());
}

/// SOAK-REVIEW-FIX L1 (BC-942): over a range with more matching sessions than the cap, the longest are read in
/// order and the count covers every matching session, and only those (other workloads and ranges are not counted).
#[test]
fn the_longest_sessions_and_their_count_hold_above_the_cap() {
    let dir = TestDir::new("labels-longest");
    let conn = crate::db::open(&dir.join("l.db"), crate::db::Access::ReadWrite).expect("open");
    for i in 0..40 {
        let mut s = session(i * 100, 10 + i);
        s.workload = if i % 4 == 0 { 7 } else { 3 };
        insert_session(&conn, &s).expect("insert");
    }
    insert_session(&conn, &session(100_000, 500)).expect("insert");
    let (from, to) = (
        Timestamp::from_micros(BASE),
        Timestamp::from_micros(BASE + 10_000 * SECOND),
    );
    let ranked = longest_sessions(&conn, from, to, &[3, 3, 9], 5).expect("read");
    let seconds: Vec<u32> = ranked.read.rows.iter().map(|r| r.seconds).collect();
    assert_eq!((seconds, ranked.total), (vec![49, 48, 47, 45, 44], 30));
}

/// SOAK-REVIEW-FIX L1 (BC-942): no window pass over the range rows (which would hold every summary blob before
/// the limit) and no full scan of the table; the count reads the `end_ts` index.
#[test]
fn the_longest_sessions_statement_has_no_window_pass() {
    let dir = TestDir::new("labels-longest-plan");
    let conn = crate::db::open(&dir.join("l.db"), crate::db::Access::ReadWrite).expect("open");
    let plan = crate::testutil::query_plan(&conn, &longest_sql(2));
    assert!(
        !plan
            .iter()
            .any(|l| l.starts_with("SCAN") && !l.contains("INDEX")),
        "{plan:?}"
    );
    assert_eq!(
        plan.iter()
            .filter(|l| l.contains("USING INDEX workload_session_end"))
            .count(),
        2,
        "{plan:?}"
    );
}
