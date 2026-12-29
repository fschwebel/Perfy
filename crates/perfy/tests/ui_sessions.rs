//! Sessions & events (ui.md §3.4) through AccessKit, in both themes: the sessions newest first with their
//! headings, an opened session's summary, events and episodes, the events of the range, the left-out lines, a
//! source without the request, and the evidence link from Advice (ui.md §12).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::{App, Page};
use perfy::ui::source::session::{Feed, InlineFeed};
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{Command, ErrorKind, Event, SourceError};
use perfy_wire::advice::{EventKind, EventLine, Line};
use perfy_wire::sessions::{SessionSummary, SessionsReply};
use perfy_wire::timeline::{LabelState, TimelineReply};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex};

// The fixtures are shared with the width sweep (item 526).
use common::sessions::{at, build, episodes, name, reply};

fn page(source: TraceSource, look: Look) -> Harness<'static, App> {
    let mut h = source_harness(source, look);
    open(&mut h, "Sessions & events");
    h.run();
    h.run();
    h
}

/// The heading of the session that starts with `prefix`.
fn heading(h: &Harness<'static, App>, prefix: &str) -> String {
    h.get_all_by(|n| {
        n.label()
            .is_some_and(|l| l.starts_with(prefix) && l.contains(" \u{b7} "))
    })
    .next()
    .and_then(|n| n.accesskit_node().label())
    .unwrap_or_else(|| panic!("no session heading starting with {prefix}"))
}

/// The sessions come newest first, each a one-line heading with its workload, span, length and main limiter; the
/// events of the range are listed newest first with their kind in words and their text escaped.
#[test]
fn sessions_are_listed_newest_first_with_the_events_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = page(trace_source().with_sessions(reply()), look);
        assert!(value_of(&h, "Sessions range").starts_with("Range: "));
        let game = heading(&h, "Gaming");
        assert!(game.contains(" \u{b7} 1\u{a0}h"), "{game}");
        assert!(game.contains("Limited by: CPU (all cores) 75"), "{game}");
        let titles: Vec<String> = h
            .get_all_by(|n| n.label().is_some_and(|l| l.contains(" \u{b7} ")))
            .filter_map(|n| n.accesskit_node().label())
            .collect();
        let build = titles.iter().position(|t| t.starts_with("Compiling"));
        let gaming = titles.iter().position(|t| t.starts_with("Gaming"));
        assert!(build < gaming, "newest first: {titles:?}");
        assert!(value_of(&h, "Event 1").contains("Sleep: the PC went to sleep"));
        let note = value_of(&h, "Event 2");
        // T5-28 (item 387): one label, as on the Advice page, not "Annotation: note: ...".
        assert!(note.contains("Note: new cooler"), "{note}");
        assert!(!note.contains("Annotation"), "{note}");
        assert!(!note.contains('\u{202e}'), "escaped: {note}");
    }
}

/// H2-15: a setting change older than many Game Mode changes is the first event, the minor changes folded below
/// under their count. In both themes.
#[test]
fn minor_changes_are_folded_below_the_other_events_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut r = reply();
        r.events = vec![EventLine {
            at: at(100),
            kind: EventKind::Change,
            text: Line("memory.0.speed: 4800 MT/s -> 6000 MT/s".to_owned()),
        }];
        r.events.extend((0..30).map(|n| EventLine {
            at: at(1_000 + 10 * n),
            kind: EventKind::Change,
            text: Line("game_mode: on -> (absent)".to_owned()),
        }));
        let mut h = page(trace_source().with_sessions(r), look);
        assert!(
            value_of(&h, "Event 1").contains("4800"),
            "{}",
            value_of(&h, "Event 1")
        );
        assert!(!has_value(&h, "Event 2"));
        h.get_by_label_contains("Minor changes (30)").click();
        h.run();
        assert!(value_of(&h, "Minor event 30").contains("Game Mode"));
    }
}

/// H2-11: the Workload row offers the workloads Perfy has seen in the advice window (DEC-143's rule), not VR, Local AI,
/// Virtual machine or Media for a user who games and compiles. In both themes.
#[test]
fn the_workload_row_offers_only_the_workloads_the_user_runs() {
    for look in [DARK, LIGHT] {
        let h = page(
            trace_source()
                .with_sessions(reply())
                .with_advice(docs::advice()),
            look,
        );
        for hidden in ["VR", "Local AI", "Virtual machine", "Media", "General use"] {
            assert!(h.query_by_label(hidden).is_none(), "{hidden} is offered");
        }
        assert!(h.query_by_label("(All)").is_some());
    }
}

/// Opening a session shows its summary in labelled fields, the events of its span and its episodes, asked from
/// the service when it is opened; only one session is open at a time.
#[test]
fn an_opened_session_shows_its_summary_events_and_episodes_in_both_themes() {
    for look in [DARK, LIGHT] {
        let source = trace_source()
            .with_sessions(reply())
            .with_timeline(episodes());
        let mut h = page(source, look);
        tall(&mut h);
        let game = heading(&h, "Gaming");
        h.get_by_label(&game).click();
        h.run();
        h.run();
        h.run();
        let n = "Session 2";
        assert_eq!(
            value_of(&h, &format!("{n} states")),
            "States: Limited 75\u{a0}%, Capped 25\u{a0}%"
        );
        // H2-10: the score is not shown as a percentage; the line names what came close to its limit.
        assert_eq!(
            value_of(&h, &format!("{n} peaks")),
            "Came close to the limit: CPU (all cores) at its limit"
        );
        assert!(value_of(&h, &format!("{n} top")).contains("game.exe 50\u{a0}%"));
        assert_eq!(
            value_of(&h, &format!("{n} frame rate")),
            "Frame rate: median 144\u{a0}fps, 1\u{a0}% low 62\u{a0}fps"
        );
        assert!(value_of(&h, &format!("{n} event 1")).contains("Note: new cooler"));
        let episode = value_of(&h, &format!("{n} episode 1"));
        assert!(episode.starts_with("Limited by: CPU"), "{episode}");
        assert!(
            episode.contains("CPU at its temperature limit"),
            "{episode}"
        );
        assert_eq!(
            value_of(&h, &format!("{n} episodes left out")),
            "2 more episodes are not listed"
        );
        assert!(
            !has_value(&h, "Session 1 states"),
            "one session open at a time"
        );
        let build = heading(&h, "Compiling");
        h.get_by_label(&build).click();
        h.run();
        h.run();
        assert!(has_value(&h, "Session 1 time"));
        assert!(!has_value(&h, &format!("{n} states")));
    }
}

/// Review of item 623: a limiter has one figure on every page that lists it, and the lists it stands in add up to 100 %. A
/// session of 15 min, limited by the GPU for 563 s (62.6 %), not limited for 276 s and capped for 61 s, fills the range:
/// its heading and its lines on Sessions & events, Limited being the sum of its limiters; the rows of the visible period
/// and the hover text of the session's row on Bottlenecks; the legend of Measurements' lanes. Each list rounded on its
/// own read "GPU 62 %" or "Limited 62 %" beside "GPU 63 %". In both themes.
#[test]
fn an_opened_sessions_states_and_limiters_agree_in_both_themes() {
    use perfy::ui::pages::history::lanes_share_node;
    use perfy_wire::sessions::StateSeconds;
    use perfy_wire::timeline::{NameSeconds, SessionLine, TimelinePer, TimelineRun};
    let end = last_tick(&trace()).micros().div_euclid(1_000_000);
    let before = |s: i64| perfy_model::time::Timestamp::from_secs(end - s);
    let limiters = vec![NameSeconds {
        name: name("GPU"),
        seconds: 563,
    }];
    let state = |state, seconds| StateSeconds { state, seconds };
    let session = SessionSummary {
        start: before(900),
        end: before(0),
        workload: 3,
        seconds: 900,
        states: vec![
            state(LabelState::Limited, 563),
            state(LabelState::Unconstrained, 276),
            state(LabelState::Capped, 61),
        ],
        limiters: limiters.clone(),
        ..build()
    };
    let run = |from: i64, to: i64, state, limiter: Option<&str>| TimelineRun {
        from: before(from),
        to: before(to),
        seconds: u32::try_from(from - to).expect("in order"),
        state,
        limiter: limiter.map(name),
        also_on: Vec::new(),
        workload: Some(3),
        confidence: Some(0.8),
        reason: None,
        tags: Vec::new(),
    };
    let timeline = TimelineReply {
        from: before(900),
        to: before(0),
        per: TimelinePer::Second,
        workload: None,
        runs: vec![
            run(900, 337, LabelState::Limited, Some("GPU")),
            run(337, 61, LabelState::Unconstrained, None),
            run(61, 0, LabelState::Capped, None),
        ],
        runs_left_out: 0,
        episodes: Vec::new(),
        episodes_left_out: 0,
        sessions: vec![SessionLine {
            start: session.start,
            end: session.end,
            workload: 3,
            seconds: 900,
            limiters,
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
        }],
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    };
    let limiter = "Limited by: GPU 63\u{a0}% of the time";
    for look in [DARK, LIGHT] {
        let source = trace_source()
            .with_sessions(SessionsReply {
                sessions: vec![session.clone()],
                ..reply()
            })
            .with_timeline(timeline.clone());
        let mut h = page(source, look);
        tall(&mut h);
        let title = heading(&h, "Compiling");
        h.get_by_label(&title).click();
        h.run();
        h.run();
        assert!(title.ends_with(limiter), "{title}");
        assert_eq!(
            [
                value_of(&h, "Session 1 states"),
                value_of(&h, "Session 1 limiters")
            ],
            [
                "States: Limited 63\u{a0}%, Not limited 30\u{a0}%, Capped 7\u{a0}%",
                limiter
            ]
        );
        open(&mut h, "Bottlenecks");
        h.run();
        assert_eq!(
            [1, 2, 3].map(|k| value_of(&h, &format!("Visible period row 1.{k}"))),
            [
                "Limited by GPU \u{b7} 63\u{a0}%",
                "Not limited \u{b7} 30\u{a0}%",
                "Capped \u{b7} 7\u{a0}%"
            ]
        );
        // The session's limiters are in the hover text of its row in the Explain panel.
        h.get_by_label("Bottlenecks lanes").click();
        h.run();
        let row = h.get_by_label("Explain session").rect().center();
        h.event(egui::Event::PointerMoved(row));
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains(limiter).next().is_some(),
            "the hover text of the session's row"
        );
        open(&mut h, "Measurements");
        h.run();
        assert_eq!(
            ["GPU", "Not limited", "Capped"].map(|n| value_of(&h, &lanes_share_node(n))),
            ["63\u{a0}%", "30\u{a0}%", "7\u{a0}%"]
        );
    }
}

/// DEC-172 (Q5): an opened Rendering session says what it ran on, from the tags of the Timeline runs of its span;
/// the heading names the workload "Rendering". In both themes.
#[test]
fn an_opened_render_session_says_what_it_ran_on_in_both_themes() {
    use perfy_wire::timeline::TimelineRun;
    let render = SessionSummary {
        workload: 8,
        ..build()
    };
    let run = |from: i64, seconds: u32, tag: &str| TimelineRun {
        from: at(from),
        to: at(from + i64::from(seconds)),
        seconds,
        state: LabelState::Limited,
        limiter: Some(name("GPU_3D")),
        also_on: Vec::new(),
        workload: Some(8),
        confidence: Some(0.9),
        reason: None,
        tags: vec![name(tag)],
    };
    let timeline = TimelineReply {
        from: at(7_200),
        to: at(7_320),
        workload: Some(8),
        runs: vec![run(7_200, 90, "render_gpu"), run(7_290, 30, "render_hwenc")],
        episodes: Vec::new(),
        episodes_left_out: 0,
        ..episodes()
    };
    for look in [DARK, LIGHT] {
        let source = trace_source()
            .with_sessions(SessionsReply {
                sessions: vec![render.clone()],
                ..reply()
            })
            .with_timeline(timeline.clone());
        let mut h = page(source, look);
        tall(&mut h);
        let heading = heading(&h, "Rendering");
        h.get_by_label(&heading).click();
        h.run();
        h.run();
        h.run();
        assert_eq!(
            value_of(&h, "Session 1 render"),
            "Rendered on: graphics card 75\u{a0}%, video encoder 25\u{a0}%"
        );
    }
}

/// Bug class BC-2851 (LV-05): at the narrowest window a session heading longer than the page ends with an ellipsis
/// inside it (it ran past the page edge, "(1 min 04 s as Compil"); its accessible name keeps the whole heading,
/// and it still opens the session. In both themes.
#[test]
fn a_long_session_heading_is_cut_inside_the_narrowest_window() {
    for look in [DARK, LIGHT] {
        let mut h = page(
            trace_source()
                .with_sessions(reply())
                .with_timeline(episodes()),
            look,
        );
        let width = perfy::ui::MIN_WINDOW_SIZE[0];
        h.set_size(egui::vec2(width, 8000.0));
        h.run_steps(3);
        let game = heading(&h, "Gaming");
        assert!(game.contains("Limited by: CPU (all cores) 75"), "{game}");
        let node = h.get_by_label(&game);
        assert!(node.rect().right() <= width + 1.0, "{:?}", node.rect());
        // The drawn text: the galley that starts with the workload, cut with an ellipsis inside the window.
        let drawn: Vec<(String, f32)> = h
            .output()
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("Gaming \u{b7}") => {
                    Some((t.galley.text().to_owned(), t.pos.x + t.galley.size().x))
                }
                _ => None,
            })
            .collect();
        assert!(
            drawn
                .iter()
                .any(|(t, right)| t.ends_with('\u{2026}') && *right <= width + 1.0),
            "{drawn:?}"
        );
        node.click();
        h.run();
        h.run();
        h.run();
        assert!(has_value(&h, "Session 2 states"), "the session opened");
    }
}

/// LE-20 (decision U34 A): one display unplug is one row per device, "Display ... removed: ...", not one
/// line per inventory key with "... -> not recorded" (9 events, 7 of them "not recorded"); the display count keeps
/// its row. In the session's events and in the range's, in both themes.
#[test]
fn a_display_unplug_is_one_row_per_device_in_both_themes() {
    let change = |text: &str| EventLine {
        at: at(1_800),
        kind: EventKind::Change,
        text: Line(text.to_owned()),
    };
    for look in [DARK, LIGHT] {
        let mut r = reply();
        r.events = vec![
            change("display.1.monitor: SAM7254 -> (absent)"),
            change("display.1.name: LS32R75 -> (absent)"),
            change("display.1.mode: 3840x2160 60.00 Hz -> (absent)"),
            change("display.1.vrr: not advertised -> (absent)"),
            change("display.1.refresh_rates: 30.00, 60.00 Hz -> (absent)"),
            change("display.1.edid: 1.4 -> (absent)"),
            change("display.1.vertical_range: 24-75 Hz -> (absent)"),
            change("display.0.refresh_rates: 60.00 Hz -> 60.00, 144.00 Hz"),
            change("display.count: 2 -> 1"),
        ];
        let mut h = page(
            trace_source().with_sessions(r).with_timeline(episodes()),
            look,
        );
        tall(&mut h);
        let rows: Vec<String> = (1..=9)
            .map(|i| format!("Event {i}"))
            .filter(|n| has_value(&h, n))
            .map(|n| value_of(&h, &n))
            .collect();
        assert!(rows.len() <= 3, "{rows:?}");
        assert!(rows.iter().all(|t| !t.contains("not recorded")), "{rows:?}");
        let removed: Vec<&String> = rows.iter().filter(|t| t.contains(" removed")).collect();
        assert_eq!(removed.len(), 1, "{rows:?}");
        assert!(removed[0].contains("LS32R75"), "{rows:?}");
        assert!(rows.iter().any(|t| t.contains("2 -> 1")), "{rows:?}");
        assert!(
            h.query_all_by_label_contains(&format!("Events ({})", rows.len()))
                .next()
                .is_some(),
            "the count is of rows"
        );
        let game = heading(&h, "Gaming");
        h.get_by_label(&game).click();
        h.run();
        h.run();
        let in_session: Vec<String> = (1..=9)
            .map(|i| format!("Session 2 event {i}"))
            .filter(|n| has_value(&h, n))
            .map(|n| value_of(&h, &n))
            .collect();
        assert!(
            in_session.iter().any(|t| t.contains(" removed")),
            "{in_session:?}"
        );
        assert!(
            in_session.iter().all(|t| !t.contains("not recorded")),
            "{in_session:?}"
        );
    }
}

/// Over the reply's caps the page says how many shorter sessions and less important events were left out.
#[test]
fn left_out_sessions_and_events_are_counted_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut r = reply();
        r.sessions_left_out = 41;
        r.events_left_out = 7;
        let h = page(trace_source().with_sessions(r), look);
        assert!(
            value_of(&h, "Sessions left out").starts_with("41 shorter sessions are not listed")
        );
        assert!(
            value_of(&h, "Events left out").starts_with("7 less important events are not listed")
        );
    }
}

/// Item 554 (BC-3329): the event rows the service's read refused (its note among the reply's notes) are counted in
/// the Events title and named under the list, and an empty list does not say that no event happened. In both
/// themes.
#[test]
fn event_rows_the_service_could_not_read_are_named_under_the_events_in_both_themes() {
    use perfy_wire::advice::refused_events_note;
    for look in [DARK, LIGHT] {
        let mut r = reply();
        r.events.clear();
        r.notes = vec![Line(refused_events_note(
            2,
            Some("invalid data: mark bits"),
        ))];
        let h = page(trace_source().with_sessions(r.clone()), look);
        assert!(
            h.query_by_label("Events (0 listed, 2 not read)").is_some(),
            "the title counts the rows not read"
        );
        assert_eq!(value_of(&h, "Events"), "No event listed in this period");
        assert_eq!(
            value_of(&h, "Events not read"),
            "2 event rows could not be read, so they are not listed: the note at the top of the page says why"
        );
        // With events listed, the line closes the list.
        let mut listed = reply();
        listed.notes = vec![Line(refused_events_note(1, None))];
        let h = page(trace_source().with_sessions(listed), look);
        assert!(
            h.get_all_by(|n| n.label().is_some_and(|l| l.starts_with("Events (")
                && l.ends_with(" listed, 1 not read)")
                && !l.starts_with("Events (0 ")))
                .next()
                .is_some()
        );
        assert_eq!(
            value_of(&h, "Events not read"),
            "1 event row could not be read, so it is not listed: the note at the top of the page says why"
        );
    }
}

/// An empty period says so; a source without the request shows its reason and sends nothing else.
#[test]
fn an_empty_period_and_a_source_without_sessions_are_named_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut r = reply();
        r.sessions.clear();
        r.events.clear();
        let h = page(trace_source().with_sessions(r), look);
        assert_eq!(
            value_of(&h, "Sessions"),
            "No workload session in this period"
        );
        assert_eq!(value_of(&h, "Events"), "No event in this period");
        let h = page(trace_source(), look);
        assert_eq!(
            value_of(&h, "Sessions status"),
            "a recorded trace has no sessions"
        );
    }
}

/// Item 623 (R-B-10, BC-3528): over a store that began inside the range, the empty lists start their sentence where
/// the store does; over 7 days of a store minutes old, "in this period" read as 7 days without any event. A store
/// older than the range keeps "in this period". In both themes.
#[test]
fn empty_lists_start_at_the_stores_first_data_in_both_themes() {
    let span = |start| perfy_wire::settings::HistorySpan {
        now: at(86_400),
        raw: Some(start),
        minute: Some(start),
        history: Some(start),
    };
    for look in [DARK, LIGHT] {
        let p = profile(look);
        let mut r = reply();
        r.sessions.clear();
        r.events.clear();
        let h = page(
            trace_source()
                .with_sessions(r.clone())
                .with_history_span(span(at(3_600))),
            look,
        );
        let since = format!("since Perfy started recording, {}", p.date_time(at(3_600)));
        assert_eq!(
            value_of(&h, "Sessions"),
            format!("No workload session {since}")
        );
        assert_eq!(value_of(&h, "Events"), format!("No event {since}"));
        let h = page(
            trace_source()
                .with_sessions(r.clone())
                .with_history_span(span(at(-2 * 86_400))),
            look,
        );
        assert_eq!(value_of(&h, "Events"), "No event in this period");
    }
}

/// ui.md §12: "Show sessions" on a telemetry item opens Sessions & events on the telemetry window, filtered to the
/// item's workload.
#[test]
fn an_advice_item_opens_the_sessions_behind_it_in_both_themes() {
    for look in [DARK, LIGHT] {
        let advice = docs::advice();
        let (from, to) = (advice.from, advice.to);
        let source = trace_source()
            .with_advice(advice)
            .with_comparison(docs::comparison())
            .with_sessions(reply());
        let mut h = source_harness(source, look);
        open(&mut h, "Advice");
        h.run();
        h.run();
        // DEC-210: the links are in the open part of a row; GAME.vram is a Gaming item.
        h.get_by_role_and_label(eframe::egui::accesskit::Role::Button, "VRAM spill")
            .click();
        h.run();
        let link = h.get_all_by_label("Show sessions").next().expect("a link");
        link.scroll_to_me();
        h.run();
        h.get_all_by_label("Show sessions")
            .next()
            .expect("a link")
            .click();
        h.run();
        h.run();
        assert_eq!(h.state().page, Page::Sessions);
        assert!(h.query_by_label("Advice window").is_some());
        let range = value_of(&h, "Sessions range");
        let p = profile(look);
        assert_eq!(
            range,
            format!("Range: {} to {}", p.date_time(from), p.date_time(to))
        );
        let selected: Vec<String> = h
            .get_all_by(|n| n.toggled() == Some(eframe::egui::accesskit::Toggled::True))
            .filter_map(|n| n.accesskit_node().label())
            .collect();
        assert!(
            selected.iter().any(|l| l == "Gaming" || l == "Compiling"),
            "the item's workload is chosen: {selected:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Item 555 (BC-3433): the open session's episodes and energy stay drawn while "Refresh" and F5 ask them again.

/// A feed over the real session whose rounds run only while `open` is set (meanwhile the commands wait in the
/// session's queue, as while a busy service serves a long request); once `fail` is set the episodes and the energy
/// answer with an error, and `episodes_reply` replaces the episodes of the answers. It counts the episodes requests
/// and the energy requests sent.
struct Held {
    feed: InlineFeed<TraceSource>,
    open: Arc<AtomicBool>,
    fail: Arc<AtomicBool>,
    episodes_reply: Arc<Mutex<Option<TimelineReply>>>,
    details: Arc<AtomicUsize>,
    energies: Arc<AtomicUsize>,
}

impl Feed for Held {
    fn send(&mut self, command: Command) {
        match command {
            Command::SessionDetail { .. } => self.details.fetch_add(1, SeqCst),
            Command::QueryMeans { .. } => self.energies.fetch_add(1, SeqCst),
            _ => 0,
        };
        self.feed.send(command);
    }

    fn poll(&mut self) -> Vec<Event> {
        if !self.open.load(SeqCst) {
            return Vec::new();
        }
        let refused = || SourceError::new(ErrorKind::Server, "the store is busy");
        let mut events = self.feed.poll();
        for event in &mut events {
            match event {
                Event::SessionDetail { result, .. } => {
                    if self.fail.load(SeqCst) {
                        *result = Err(refused());
                    } else if let Some(reply) = self.episodes_reply.lock().expect("lock").clone() {
                        *result = Ok(reply);
                    }
                }
                Event::SeriesMeans { result, .. } if self.fail.load(SeqCst) => {
                    *result = Err(refused());
                }
                _ => {}
            }
        }
        events
    }
}

/// The window over [`Held`], with the game session opened and its answers shown.
struct Opened {
    h: Harness<'static, App>,
    open: Arc<AtomicBool>,
    fail: Arc<AtomicBool>,
    episodes_reply: Arc<Mutex<Option<TimelineReply>>>,
    details: Arc<AtomicUsize>,
    energies: Arc<AtomicUsize>,
}

fn opened(look: Look) -> Opened {
    let source = trace_source()
        .with_sessions(reply())
        .with_timeline(episodes());
    let held = Held {
        feed: InlineFeed::new(source),
        open: Arc::new(AtomicBool::new(true)),
        fail: Arc::default(),
        episodes_reply: Arc::default(),
        details: Arc::default(),
        energies: Arc::default(),
    };
    let switches = (
        Arc::clone(&held.open),
        Arc::clone(&held.fail),
        Arc::clone(&held.episodes_reply),
        Arc::clone(&held.details),
        Arc::clone(&held.energies),
    );
    let mut h = harness(app(Box::new(held), look, None, None));
    h.run();
    open(&mut h, "Sessions & events");
    h.run_steps(2);
    tall(&mut h);
    let game = heading(&h, "Gaming");
    h.get_by_label(&game).click();
    h.run_steps(4);
    Opened {
        h,
        open: switches.0,
        fail: switches.1,
        episodes_reply: switches.2,
        details: switches.3,
        energies: switches.4,
    }
}

const EPISODES: &str = "Session 2 episodes";
const EPISODE_1: &str = "Session 2 episode 1";
const ENERGY: &str = "Session 2 energy";

/// "Refresh" and F5 ask the open session's episodes and energy again and leave them drawn until the new answers
/// come, which replace them. Before, both gave way to "Loading the episodes from the service" and "Energy
/// (estimated): loading". In both themes.
#[test]
fn refresh_and_f5_keep_the_open_sessions_episodes_and_energy_until_the_new_answers_in_both_themes()
{
    for look in [DARK, LIGHT] {
        for f5 in [false, true] {
            let mut o = opened(look);
            let episode = value_of(&o.h, EPISODE_1);
            let energy = value_of(&o.h, ENERGY);
            assert!(episode.starts_with("Limited by: CPU"), "{episode}");
            assert!(
                energy.starts_with("Energy (estimated): ") && !energy.ends_with("loading"),
                "{energy}"
            );
            assert_eq!((o.details.load(SeqCst), o.energies.load(SeqCst)), (1, 1));
            // The answers wait in the session's queue.
            o.open.store(false, SeqCst);
            if f5 {
                o.h.key_press(egui::Key::F5);
            } else {
                o.h.get_by_label("Refresh").click();
            }
            o.h.run_steps(3);
            assert_eq!(
                (o.details.load(SeqCst), o.energies.load(SeqCst)),
                (2, 2),
                "{look:?}: asked again"
            );
            assert_eq!(
                value_of(&o.h, EPISODE_1),
                episode,
                "{look:?} f5 {f5}: the episodes stay"
            );
            assert_eq!(value_of(&o.h, ENERGY), energy, "{look:?}: the energy stays");
            // The new answers replace them: the same session now with no episode.
            *o.episodes_reply.lock().expect("lock") = Some(TimelineReply {
                episodes: Vec::new(),
                episodes_left_out: 0,
                ..episodes()
            });
            o.open.store(true, SeqCst);
            o.h.run_steps(4);
            assert_eq!(
                value_of(&o.h, EPISODES),
                "No limiter episode in this session",
                "{look:?}: replaced"
            );
            assert!(!has_value(&o.h, EPISODE_1));
            assert_eq!(value_of(&o.h, ENERGY), energy, "{look:?}: asked and shown");
            assert_eq!((o.details.load(SeqCst), o.energies.load(SeqCst)), (2, 2));
        }
    }
}

/// An error answering the new asking replaces the episodes and the energy shown, as a first asking's error would.
/// In both themes.
#[test]
fn an_error_after_refresh_replaces_the_open_sessions_episodes_and_energy_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut o = opened(look);
        assert!(has_value(&o.h, EPISODE_1));
        o.open.store(false, SeqCst);
        o.h.get_by_label("Refresh").click();
        o.h.run_steps(3);
        assert!(has_value(&o.h, EPISODE_1), "kept while asked");
        o.fail.store(true, SeqCst);
        o.open.store(true, SeqCst);
        o.h.run_steps(4);
        assert_eq!(
            value_of(&o.h, EPISODES),
            "The episodes of this session could not be loaded: the store is busy",
            "{look:?}"
        );
        assert!(!has_value(&o.h, EPISODE_1));
        let energy = value_of(&o.h, ENERGY);
        assert!(
            energy.starts_with("Energy (estimated): ") && energy.contains("the store is busy"),
            "{energy}"
        );
    }
}
