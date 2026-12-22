//! P-F21 of the 0.2.4 audit: Bottlenecks keeps what it builds from its answer ([`Built`]) between passes, under a key
//! that names every input of [`build`] (BC-2976), and shares the answer with the window's Timeline cache.

use super::*;
use crate::ui::model::Domain;
use crate::ui::prefs::Prefs;
use egui_kittest::Harness;
use perfy_model::identity::EntityKey;
use perfy_wire::advice::{EventKind, EventLine, Line};
use perfy_wire::timeline::Name;
use perfy_wire::ui::Column;

const TRACE: &[u8] =
    include_bytes!("../../../../../../tests/fixtures/traces/e2e-native-20261004.ptrace");

fn t(s: i64) -> Timestamp {
    Timestamp::from_secs(1_791_072_000 + s)
}

fn run(from: i64, to: i64, limiter: Option<&str>, workload: Option<u8>) -> TimelineRun {
    TimelineRun {
        from: t(from),
        to: t(to),
        seconds: u32::try_from(to - from).expect("short"),
        state: if limiter.is_some() {
            LabelState::Limited
        } else {
            LabelState::Idle
        },
        limiter: limiter.and_then(Name::cut),
        also_on: Vec::new(),
        workload,
        confidence: Some(0.6),
        reason: None,
        tags: Vec::new(),
    }
}

/// 15 minutes with two gaps, a run limited by a GPU the inventory can name, an event and a count of events left
/// out above a thousand (written with the number format's group separator).
fn answer() -> TimelineReply {
    TimelineReply {
        from: t(0),
        to: t(900),
        per: TimelinePer::Second,
        workload: None,
        runs: vec![
            run(0, 240, Some("GPU 1002:7550"), Some(2)),
            run(240, 300, Some("CPU_ALL"), Some(3)),
            run(300, 420, None, None),
            run(420, 480, Some("CPU_ALL"), Some(3)),
            run(600, 660, Some("GPU 1002:7550"), Some(2)),
        ],
        runs_left_out: 0,
        episodes: Vec::new(),
        episodes_left_out: 0,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events: vec![EventLine {
            at: t(100),
            kind: EventKind::Annotation,
            text: Line::cut("mark"),
        }],
        notes: vec![Line::cut(
            "1234 more change(s), note(s) and run mark(s) of the range are not listed",
        )],
    }
}

/// The window on Bottlenecks over the committed trace, whose service answers `reply` to every Timeline request,
/// after the passes that ask for the answer and take it.
fn page(reply: TimelineReply) -> Harness<'static, App> {
    let trace = perfy_replay::trace::Trace::read(TRACE).expect("the trace reads");
    let end = trace.frames.last().expect("frames").tick;
    let source = crate::ui::source::trace::TraceSource::new(trace).with_timeline(reply);
    let mut app = App::new(crate::ui::app::AppConfig {
        feed: Box::new(crate::ui::source::session::InlineFeed::new(source)),
        clock: Arc::new(perfy_model::time::ManualClock::new(end)),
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
    h
}

/// The colours and the strip size the page draws with now, found apart from the kept key.
fn inputs(h: &Harness<'static, App>) -> (Colours, StripSize) {
    let colours = Colours::from_visuals(&h.ctx.global_style().visuals);
    let app = h.state();
    let key = app.timeline.shown.expect("an answer shown");
    (
        colours,
        app.timeline.strip_size(key.to.micros_since(key.from)),
    )
}

/// What the page keeps of its answer, and what a new build gives from the page's state as it is now.
fn kept_and_fresh(h: &Harness<'static, App>) -> (Arc<Built>, Built) {
    let (colours, size) = inputs(h);
    let app = h.state();
    let Some(Ok(reply)) = &*app.timeline.data else {
        panic!("the page holds no answer")
    };
    let fresh = build(
        reply,
        &app.timeline,
        &app.model.series,
        (&app.profile, &colours, size),
    );
    let kept = app.timeline.built.kept().expect("built by a pass");
    (kept, fresh)
}

/// Draws the page after a change of `what`, then checks that the kept build equals a new one and that the change
/// changed what is built (so that a key missing it would have shown the build of before); returns the new build.
fn check(h: &mut Harness<'static, App>, what: &str, before: &Built) -> Built {
    h.run();
    let (kept, fresh) = kept_and_fresh(h);
    assert_eq!(*kept, fresh, "{what}");
    assert_ne!(&fresh, before, "{what} changes what is built");
    fresh
}

/// BC-2976: what the page keeps of its answer equals a new build after a change of each input of its key: the
/// answer, "Details", "Shade by confidence", the strip size, the theme, the number format, the time zone and the
/// device names of the inventory.
#[test]
fn the_kept_build_follows_each_of_its_inputs() {
    let mut h = page(answer());
    let (kept, mut before) = kept_and_fresh(&h);
    assert_eq!(*kept, before, "after the first passes");
    // An answer written to the page, as one read from the cache.
    let mut other = answer();
    other.runs[1].limiter = Name::cut("MEM");
    *h.state_mut().timeline.data = Some(Ok(Arc::new(other.into())));
    before = check(&mut h, "another answer", &before);
    h.state_mut().timeline.details = true;
    before = check(&mut h, "Details", &before);
    h.state_mut().timeline.shade = true;
    before = check(&mut h, "Shade by confidence", &before);
    // 5 min asks the answer per minute (another key of the cache); 30 min reads the same one.
    h.state_mut().timeline.strip = Some(StripSize::Min5);
    before = check(&mut h, "5 min strips", &before);
    h.state_mut().timeline.strip = Some(StripSize::Min30);
    before = check(&mut h, "the strip size alone", &before);
    let app = h.state_mut();
    let prefs = Prefs {
        theme: egui::ThemePreference::Light,
        ..app.prefs
    };
    app.set_prefs(prefs);
    before = check(&mut h, "the theme", &before);
    let app = h.state_mut();
    let prefs = Prefs {
        number_style: crate::ui::format::NumberStyle::Comma,
        ..app.prefs
    };
    app.set_prefs(prefs);
    before = check(&mut h, "the number format", &before);
    h.state_mut().profile.zone = crate::ui::tz::TimeZone {
        name: "test".to_owned(),
        bias_min: -45,
        daylight: None,
        fallback: false,
        windows: None,
    };
    before = check(&mut h, "the time zone", &before);
    let items = [
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.kind", "discrete"),
    ];
    h.state_mut()
        .model
        .apply(crate::ui::source::Event::Inventory(Some(
            perfy_wire::ui::InventorySnapshot {
                taken_at: t(0),
                items: items
                    .iter()
                    .map(|(k, v)| perfy_wire::ui::InventoryItem {
                        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                        value: (*v).to_owned(),
                    })
                    .collect(),
            },
        )));
    check(&mut h, "the inventory", &before);
}

/// BC-2976: with "Details" on, the kept score lanes follow the catalogue's score series and their columns. Checked
/// without a pass, which would ask the service for the scores of the series added.
#[test]
fn the_kept_score_lanes_follow_the_catalogue_and_the_columns() {
    let mut h = page(answer());
    h.state_mut().timeline.details = true;
    h.run();
    let (colours, size) = inputs(&h);
    let kept_now = |h: &Harness<'static, App>| {
        let built = kept_build(h.state(), &colours, size).expect("an answer");
        let (_, fresh) = kept_and_fresh(h);
        assert_eq!(*built, fresh);
        fresh
    };
    let before = kept_now(&h);
    assert!(before.scored.is_empty(), "no score series yet");
    let id = SeriesId(60_000);
    let desc = perfy_model::metrics::desc(
        "label.score.cpu_all",
        EntityKey::cpu_package(0),
        "analytics",
    )
    .expect("a series");
    let app = h.state_mut();
    app.model.series.insert(
        id,
        SeriesInfo {
            id,
            desc,
            domain: Domain::Cpu,
            metric_label: String::new(),
            entity_label: String::new(),
        },
    );
    let columns = |v: f32| {
        let key = score_lanes::Key {
            from: t(0),
            to: t(900),
            px: 4,
            refresh: 0,
            connection: None,
        };
        let column = Column {
            index: 0,
            first: v,
            min: v,
            max: v,
            last: v,
        };
        Some((key, vec![(id, vec![column])]))
    };
    *app.timeline.score_lanes.data = columns(0.9);
    let scored = kept_now(&h);
    assert_eq!(scored.scored.len(), 1, "a score lane");
    *h.state_mut().timeline.score_lanes.data = columns(0.3);
    let lighter = kept_now(&h);
    assert_ne!(lighter, scored, "the columns alone change the lane");
}

/// P-F21: the page shares the answer with the cache, as one `Arc`, and keeps no copy of it; what it built is kept
/// from pass to pass, and built again once another answer is read ("Refresh" asks the service again).
#[test]
fn a_pass_shares_the_answer_and_keeps_its_build_until_another_answer() {
    let mut h = page(answer());
    let shared = |h: &Harness<'static, App>| {
        let app = h.state();
        let key = app.timeline.shown.expect("an answer shown");
        let (Some(Ok(shown)), Some(Ok(cached))) = (&*app.timeline.data, app.timelines.answer(&key))
        else {
            panic!("an answer in the page and in the cache")
        };
        assert!(Arc::ptr_eq(shown, cached), "one answer, shared");
        // Measurements' lanes item shares the answer of the same range too (item 298), never a copy.
        let measurements = app
            .history
            .timeline_runs()
            .map(|(_, r)| std::ptr::eq(r, &**shown));
        assert_ne!(measurements, Some(false), "Measurements holds no copy");
        let holders = 2 + usize::from(measurements == Some(true));
        assert_eq!(
            Arc::strong_count(shown),
            holders,
            "the cache's, the page's and Measurements'"
        );
        Arc::clone(shown)
    };
    let first = shared(&h);
    let built = h.state().timeline.built.kept().expect("built");
    h.run_steps(10);
    let kept = h.state().timeline.built.kept().expect("built");
    assert!(Arc::ptr_eq(&built, &kept), "kept from pass to pass");
    h.state_mut().timelines.refresh();
    // A pass asks again, a later one takes the answer.
    h.run_steps(4);
    let second = shared(&h);
    assert!(!Arc::ptr_eq(&first, &second), "another answer");
    // Nothing the page kept holds the former answer; Measurements' lanes item keeps it until it asks again.
    let measurements = h
        .state()
        .history
        .timeline_runs()
        .is_some_and(|(_, r)| std::ptr::eq(r, &*first));
    assert_eq!(
        Arc::strong_count(&first),
        1 + usize::from(measurements),
        "the page released the former answer"
    );
    let rebuilt = h.state().timeline.built.kept().expect("built");
    assert!(!Arc::ptr_eq(&built, &rebuilt), "built again for it");
}

/// Item 312 (BC-175): the lanes' tessellation is kept from pass to pass, and made again once another answer is read
/// ("Refresh" asks the service again).
#[test]
fn the_lanes_are_tessellated_once_per_answer() {
    let mut h = page(answer());
    let first = h.state().timeline.drawn.kept().expect("tessellated");
    h.run_steps(10);
    let kept = h.state().timeline.drawn.kept().expect("tessellated");
    assert!(Arc::ptr_eq(&first, &kept), "kept from pass to pass");
    h.state_mut().timelines.refresh();
    h.run_steps(4);
    let again = h.state().timeline.drawn.kept().expect("tessellated");
    assert!(
        !Arc::ptr_eq(&first, &again),
        "made again for the new answer"
    );
}

/// BC-3390: once the service is lost, the page keeps its answer and is drawn dimmed (DEC-119), and its lanes are
/// still drawn from a kept tessellation, made once for that opacity. Before, a dimmed page drew the shapes one by one
/// at each pass and left the tessellation as it was.
#[test]
fn the_dimmed_lanes_are_drawn_from_a_kept_tessellation() {
    let mut h = page(answer());
    let connected = h.state().timeline.drawn.kept().expect("tessellated");
    h.state_mut()
        .model
        .apply(crate::ui::source::Event::Disconnected {
            error: SourceError::new(ErrorKind::Closed, "The pipe closed"),
            retry_in: std::time::Duration::from_secs(60),
        });
    h.run_steps(4);
    assert_eq!(h.state().page_opacity(), crate::ui::app::DIMMED_OPACITY);
    let dimmed = h.state().timeline.drawn.kept().expect("tessellated");
    h.run_steps(4);
    let kept = h.state().timeline.drawn.kept().expect("tessellated");
    assert!(
        !Arc::ptr_eq(&connected, &dimmed) && Arc::ptr_eq(&dimmed, &kept),
        "tessellated for the dimmed page: {}, then kept: {}",
        !Arc::ptr_eq(&connected, &dimmed),
        Arc::ptr_eq(&dimmed, &kept)
    );
}

/// BC-3132 (item 397): the marks of the Events lane, read from the hover, word an annotation and a run as the list
/// below the lanes and the Advice page do ("Note: ...", "took ..., CPU time ..."), not as the service sent them.
#[test]
fn the_events_lane_words_annotations_and_runs_as_the_lists_do() {
    let mut reply = answer();
    reply.events = vec![
        EventLine {
            at: t(100),
            kind: EventKind::Annotation,
            text: Line::cut("note: new cooler"),
        },
        EventLine {
            at: t(200),
            kind: EventKind::Run,
            text: Line::cut("cargo build: wall 93.5 s, CPU 2400.0 s, exit code 0"),
        },
    ];
    let mut h = page(reply);
    h.state_mut().timeline.details = true;
    h.run();
    let (kept, _) = kept_and_fresh(&h);
    let events = kept
        .lanes
        .iter()
        .find(|l| l.name == "Events")
        .expect("the events lane");
    let texts: Vec<&str> = events.marks.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Run: cargo build: took 93.5 s, CPU time 2400.0 s, exit code 0",
            "Note: new cooler"
        ]
    );
}
