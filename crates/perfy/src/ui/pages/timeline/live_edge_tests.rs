//! Item 618 LIVE-EDGE-GAP (BC-3789): the end of a range asked at the live edge that the classifier had not labelled
//! yet when the answer came is neither hatched nor counted as "Not recorded", on Bottlenecks and in Measurements'
//! lanes, and reads "Not labelled yet"; once the classifier stops labelling live, the same end is a gap again.

use super::*;
use crate::ui::prefs::Prefs;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const TRACE: &[u8] =
    include_bytes!("../../../../../../tests/fixtures/traces/e2e-native-20261004.ptrace");

const SECOND: i64 = 1_000_000;

fn idle(from: Timestamp, to: Timestamp) -> TimelineRun {
    TimelineRun {
        from,
        to,
        seconds: u32::try_from(to.micros_since(from) / SECOND).unwrap_or(0),
        state: LabelState::Idle,
        limiter: None,
        also_on: Vec::new(),
        workload: None,
        confidence: Some(0.7),
        reason: None,
        tags: Vec::new(),
    }
}

/// 15 minutes ending at `to`, whose one run stops 3 s before the end.
fn short_of_the_end(to: Timestamp) -> TimelineReply {
    let from = Timestamp::from_micros(to.micros() - 900 * SECOND);
    TimelineReply {
        from,
        to,
        per: TimelinePer::Second,
        workload: None,
        runs: vec![idle(from, Timestamp::from_micros(to.micros() - 3 * SECOND))],
        runs_left_out: 0,
        episodes: Vec::new(),
        episodes_left_out: 0,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    }
}

/// The window on Bottlenecks over the committed trace with the fixture's live labels (one per second up to the
/// trace's last frame), its clock `late` µs after that frame, whose service answers every Timeline request with 15
/// minutes ending just after the last frame (as the page asks at the live edge) whose run stops 3 s before the end;
/// after the passes that ask for the answer and take it. Returns the end of the range too.
fn page(late: i64) -> (Harness<'static, App>, Timestamp) {
    let base = perfy_replay::trace::Trace::read(TRACE).expect("the trace reads");
    let trace = crate::ui::fixture::overlay(base).expect("the fixture overlays the trace");
    let last = trace.frames.last().expect("frames").tick;
    let end = Timestamp::from_micros((last.micros().div_euclid(SECOND) + 1) * SECOND);
    let source =
        crate::ui::source::trace::TraceSource::new(trace).with_timeline(short_of_the_end(end));
    let mut app = App::new(crate::ui::app::AppConfig {
        feed: Box::new(crate::ui::source::session::InlineFeed::new(source)),
        clock: Arc::new(perfy_model::time::ManualClock::new(Timestamp::from_micros(
            last.micros() + late,
        ))),
        zone: crate::ui::tz::TimeZone::utc(),
        prefs_store: None,
        prefs: Prefs {
            theme: egui::ThemePreference::Dark,
            ..Prefs::default()
        },
        local: Box::new(crate::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    app.page = crate::ui::app::Page::Timeline;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 900.0))
        .with_pixels_per_point(1.0)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
    h.run();
    assert!(
        matches!(&*h.state().timeline.data, Some(Ok(_))),
        "the page holds the answer"
    );
    (h, end)
}

fn value_of(h: &Harness<'static, App>, name: &str) -> String {
    h.get_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .value()
        .unwrap_or_else(|| panic!("{name} has no value"))
}

/// Item 618: with the classifier labelling live, the last 3 s of the range that no run covers are not a gap: the
/// visible period counts none (it counted "1 gap (3 s)").
#[test]
fn the_unlabelled_end_of_a_range_at_the_live_edge_is_not_a_gap() {
    let (h, _) = page(0);
    assert_eq!(
        value_of(&h, "Visible period summary"),
        "0 episodes \u{b7} Not recorded: 0 gaps (0\u{a0}s)"
    );
}

/// Item 618: a second of that end, selected, reads "Not labelled yet" on the lanes and in the Explain panel, not
/// "Not recorded".
#[test]
fn a_second_of_the_unlabelled_end_reads_not_labelled_yet() {
    let (mut h, end) = page(0);
    let at = Timestamp::from_micros(end.micros() - 2 * SECOND);
    h.state_mut().history.select_second(at);
    h.run();
    h.run();
    let (cursor, verdict) = (
        value_of(&h, "Bottlenecks lanes"),
        value_of(&h, "Explain verdict"),
    );
    assert!(
        cursor.contains(NOT_LABELLED_TEXT) && verdict.starts_with(NOT_LABELLED_TEXT),
        "{cursor} / {verdict}"
    );
}

/// Item 618: once the classifier no longer labels live (its latest label older than the top bar's staleness when
/// the answer comes), the end no run covers is a gap, as before.
#[test]
fn with_a_stale_label_the_end_stays_a_gap() {
    let (h, _) = page(crate::ui::app::LABEL_STALE_US + 2 * SECOND);
    assert_eq!(
        value_of(&h, "Visible period summary"),
        "0 episodes \u{b7} Not recorded: 1 gap (3\u{a0}s)"
    );
}

/// The answer of [`short_of_the_end`] ending at 900 s with its last 3 s pending.
fn pending_answer() -> Answered {
    let mut answered = Answered::from(short_of_the_end(Timestamp::from_secs(1_791_072_900)));
    answered.pending = Some(Timestamp::from_secs(1_791_072_897));
    answered
}

/// Item 618: the Not recorded lane draws nothing in the pending end, also in Measurements' lanes item, which draws it
/// from the same lanes.
#[test]
fn the_not_recorded_lane_draws_nothing_in_the_pending_end() {
    let lanes = context_lanes(&pending_answer(), &Arc::default(), &egui::Visuals::dark());
    let last = lanes.last().expect("the Not recorded lane");
    assert!(last.segments.is_empty(), "{:?}", last.segments);
}

/// Item 618: at a strip size, no bin covers the pending end: the last bin ends where it starts, so that it is not
/// drawn or hovered as mostly not recorded.
#[test]
fn no_strip_covers_the_pending_end() {
    let (mut h, end) = page(0);
    h.state_mut().timeline.strip = Some(StripSize::Min5);
    h.run();
    h.run();
    let built = h.state().timeline.built.kept().expect("built by a pass");
    let last = built.strips.last().expect("bins");
    assert_eq!(last.to, Timestamp::from_micros(end.micros() - 3 * SECOND));
}
