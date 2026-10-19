//! Sessions & events (ui.md §3.4) through AccessKit, in both themes: the sessions newest first with their
//! headings, an opened session's summary, events and episodes, the events of the range, the left-out lines, a
//! source without the request, and the evidence link from Advice (ui.md §12).

mod common;

use common::*;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::{App, Page};
use perfy::ui::source::trace::TraceSource;
use perfy_model::time::Timestamp;
use perfy_wire::advice::{EventKind, EventLine, Line, Share};
use perfy_wire::sessions::{Peak, SessionSummary, SessionsReply, StateSeconds};
use perfy_wire::timeline::{
    EpisodeLine, LabelState, Name, NameSeconds, TimelinePer, TimelineReply,
};

const T0: i64 = 1_791_000_000;

fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

fn name(n: &str) -> Name {
    Name::cut(n).expect("name")
}

fn game() -> SessionSummary {
    SessionSummary {
        start: at(0),
        end: at(3_600),
        workload: 2,
        seconds: 3_600,
        states: vec![
            StateSeconds {
                state: LabelState::Limited,
                seconds: 2_700,
            },
            StateSeconds {
                state: LabelState::Capped,
                seconds: 900,
            },
        ],
        limiters: vec![NameSeconds {
            name: name("CPU_ALL"),
            seconds: 2_700,
        }],
        peaks: vec![Peak {
            name: name("CPU_ALL"),
            score: 0.97,
        }],
        top: vec![Share {
            name: Line("game.exe".to_owned()),
            share: 0.5,
        }],
        fps_p50: Some(144.0),
        fps_p1: Some(62.0),
    }
}

fn build() -> SessionSummary {
    SessionSummary {
        start: at(7_200),
        end: at(7_320),
        workload: 3,
        seconds: 120,
        states: Vec::new(),
        limiters: Vec::new(),
        peaks: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
    }
}

fn reply() -> SessionsReply {
    SessionsReply {
        from: at(-86_400),
        to: at(86_400),
        workload: None,
        sessions: vec![game(), build()],
        sessions_left_out: 0,
        events: vec![
            EventLine {
                at: at(600),
                kind: EventKind::Annotation,
                text: Line("note: new cooler \u{202e}fitted".to_owned()),
            },
            EventLine {
                at: at(5_000),
                kind: EventKind::Sleep,
                text: Line("the PC went to sleep".to_owned()),
            },
        ],
        events_left_out: 0,
        notes: Vec::new(),
    }
}

fn episodes() -> TimelineReply {
    TimelineReply {
        from: at(0),
        to: at(3_600),
        per: TimelinePer::Minute,
        workload: Some(2),
        runs: Vec::new(),
        runs_left_out: 0,
        episodes: vec![EpisodeLine {
            start: at(60),
            end: at(600),
            resource: name("CPU_ALL"),
            sustained: true,
            confidence: 0.8,
            workload: Some(2),
            tags: vec![name("thermal_limit")],
            top: Vec::new(),
        }],
        episodes_left_out: 2,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    }
}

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
        assert!(note.contains("Annotation: "), "{note}");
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
        assert!(value_of(&h, &format!("{n} event 1")).contains("Annotation"));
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
