//! The History views (D10, DEC-134): a "View" row with Overview and six views, each named by its question; choosing
//! one replaces the charts with its charts (titles through AccessKit), an edit makes them Custom, and a layout that
//! equals a view shows it as chosen. The fixture has few of the views' metrics, so each view's series are added as
//! synthetic series on a fitting entity.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::pages::history::{VIEWS, view_names};
use perfy::ui::source::trace::TraceSource;
use perfy_model::frame::{Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_replay::trace::{Trace, TraceSeries};

/// The fixture trace with a series for every metric of every view that the fixture lacks, each on the first entity
/// the catalogue accepts, and a value that changes along the trace.
fn trace_with_views() -> Trace {
    let mut trace = fixture_trace();
    let group = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "label.state")
        .expect("a group")
        .group;
    let entity_of = |trace: &Trace, metric: &str| {
        trace
            .header
            .series
            .iter()
            .find(|s| s.desc.key.metric.as_str() == metric)
            .map(|s| s.desc.key.entity.clone())
    };
    let gpu = entity_of(&trace, "gpu.vram.used").expect("a GPU");
    let disk = entity_of(&trace, "disk.read.bytes").expect("a disk");
    let candidates = vec![
        EntityKey::system(),
        EntityKey::memory(),
        EntityKey::cpu_package(0),
        EntityKey::cpu_ccd(0, 0),
        gpu,
        disk,
        EntityKey::net("00000000-0000-4000-8000-000000000001").expect("net"),
        EntityKey::chip("kraken").expect("chip"),
        EntityKey::chip("nct6687d-r.fan1").expect("chip"),
        EntityKey::chip("spd5118-50").expect("chip"),
    ];
    let mut next = trace
        .header
        .series
        .iter()
        .map(|s| s.id.0)
        .max()
        .unwrap_or(0);
    let mut added: Vec<SeriesId> = Vec::new();
    for (_, charts) in VIEWS {
        for (_, metrics) in charts {
            for metric in *metrics {
                if trace
                    .header
                    .series
                    .iter()
                    .any(|s| s.desc.key.metric.as_str() == *metric)
                {
                    continue;
                }
                let spec = perfy_model::metrics::rows(metric)
                    .next()
                    .expect("catalogued");
                let desc = candidates
                    .iter()
                    .find_map(|e| perfy_model::metrics::desc(metric, e.clone(), spec.source).ok())
                    .unwrap_or_else(|| panic!("no entity fits {metric}"));
                next += 1;
                trace.header.series.push(TraceSeries {
                    id: SeriesId(next),
                    group,
                    desc,
                });
                added.push(SeriesId(next));
            }
        }
    }
    for (i, frame) in trace
        .frames
        .iter_mut()
        .filter(|f| f.group == group)
        .enumerate()
    {
        for id in &added {
            frame.samples.push((
                *id,
                Sample {
                    value: Some(1.0 + (i % 7) as f64),
                    flags: SampleFlags::NONE,
                },
            ));
        }
    }
    trace
}

fn history(look: Look) -> Harness<'static, App> {
    let mut h = source_harness(TraceSource::new(trace_with_views()), look);
    open(&mut h, "Measurements");
    tall(&mut h);
    h
}

/// The titles of the chart nodes ("Measurements <title> chart") from the top of the page down.
fn chart_titles(h: &Harness<'static, App>) -> Vec<String> {
    let mut charts: Vec<(f32, String)> = h
        .query_all_by_label_contains("Measurements ")
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            let title = label
                .strip_prefix("Measurements ")?
                .strip_suffix(" chart")?;
            Some((n.rect().top(), title.to_owned()))
        })
        .collect();
    charts.sort_by(|a, b| a.0.total_cmp(&b.0));
    charts.into_iter().map(|(_, t)| t).collect()
}

/// The names of the options of the View row that are chosen.
fn chosen(h: &Harness<'static, App>) -> Vec<String> {
    h.query_all_by_role(egui::accesskit::Role::RadioButton)
        .filter(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True))
        .filter_map(|n| n.accesskit_node().label())
        .filter(|l| view_names().contains(&l.as_str()))
        .collect()
}

fn pick(h: &mut Harness<'static, App>, option: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, option)
        .click();
    h.run();
    tall(h);
}

#[test]
fn the_view_row_offers_overview_and_the_six_questions_with_overview_chosen() {
    for look in [DARK, LIGHT] {
        let h = history(look);
        let group = h.get_by_role_and_label(egui::accesskit::Role::RadioGroup, "View");
        let options: Vec<String> = group
            .get_all_by_role(egui::accesskit::Role::RadioButton)
            .filter_map(|n| n.accesskit_node().label())
            .collect();
        assert_eq!(options, view_names());
        assert_eq!(chosen(&h), ["Overview"]);
        assert_eq!(chart_titles(&h)[..2], ["CPU load", "CPU temperatures"]);
    }
}

/// Each view shows its charts, by their titles, and is the chosen option; Overview brings the default charts back.
#[test]
fn each_view_replaces_the_charts_with_its_own() {
    for look in [DARK, LIGHT] {
        let mut h = history(look);
        for (question, charts) in VIEWS {
            pick(&mut h, question);
            let expected: Vec<&str> = charts.iter().map(|(title, _)| *title).collect();
            assert_eq!(chart_titles(&h), expected, "{question}");
            assert_eq!(chosen(&h), [question], "{question}");
        }
        pick(&mut h, "Overview");
        assert_eq!(chosen(&h), ["Overview"]);
        assert_eq!(chart_titles(&h)[..2], ["CPU load", "CPU temperatures"]);
    }
}

/// An edit turns the view into Custom: no option is chosen and the row says so; choosing the view again brings its
/// charts back.
#[test]
fn an_edit_makes_the_charts_custom() {
    for look in [DARK, LIGHT] {
        let mut h = history(look);
        pick(&mut h, "Is the cooling keeping up?");
        assert_eq!(chosen(&h), ["Is the cooling keeping up?"]);
        assert!(!has_value(&h, "Measurements view"));
        // Moving a chart is an edit: the second chart goes up.
        h.get_by_label("Chart 2 menu").click();
        h.run();
        h.get_by_label("Move chart 2 up").click();
        h.run();
        assert!(chosen(&h).is_empty(), "{:?}", chosen(&h));
        assert_eq!(value_of(&h, "Measurements view"), "Custom charts");
        pick(&mut h, "Is the cooling keeping up?");
        assert_eq!(chosen(&h), ["Is the cooling keeping up?"]);
    }
}

/// A view whose metrics have no series on the machine shows no chart for them (as the default charts do) instead of
/// an error: the fixture without the synthetic series has none of the saturation scores.
#[test]
fn a_view_without_series_shows_no_chart_and_no_error() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        pick(&mut h, "What limited my machine?");
        assert!(chart_titles(&h).is_empty());
        assert!(!has_value(&h, "Measurements error"));
        pick(&mut h, "Overview");
        assert!(!chart_titles(&h).is_empty(), "Overview is back");
    }
}

/// The charts are stored by series key, and a stored layout that equals a view shows that view as chosen in the next
/// session (the view is derived from the charts).
#[test]
fn a_stored_view_is_chosen_again_in_the_next_session() {
    use perfy::ui::prefs::PrefsStore;
    use perfy::ui::source::session::InlineFeed;
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("history-views");
        let path = dir.0.join("Perfy").join("ui.toml");
        let new = |first: bool| {
            let feed = Box::new(InlineFeed::new(TraceSource::new(trace_with_views())));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            if first {
                open(&mut h, "Measurements");
            }
            tall(&mut h);
            h
        };
        let mut h = new(true);
        pick(&mut h, "Is memory running out?");
        h.state_mut().save_view();
        let h2 = new(false); // the page shown is kept too
        assert_eq!(chosen(&h2), ["Is memory running out?"]);
        assert_eq!(
            chart_titles(&h2),
            ["Memory and commit", "Standby and compressed"]
        );
    }
}

/// A timeline reply of runs: (seconds, state, limiter).
fn timeline_of(
    runs: &[(u32, perfy_wire::timeline::LabelState, Option<&str>)],
) -> perfy_wire::timeline::TimelineReply {
    use perfy_wire::timeline::{Name, TimelinePer, TimelineReply, TimelineRun};
    let at = |s: i64| perfy_model::time::Timestamp::from_secs(1_790_000_000 + s);
    let mut clock = 0i64;
    let runs = runs
        .iter()
        .map(|(seconds, state, limiter)| {
            let run = TimelineRun {
                from: at(clock),
                to: at(clock + i64::from(*seconds)),
                seconds: *seconds,
                state: *state,
                limiter: limiter.map(|l| Name::cut(l).expect("name")),
                also_on: Vec::new(),
                workload: Some(2),
                confidence: Some(0.8),
                reason: None,
                tags: Vec::new(),
            };
            clock += i64::from(*seconds);
            run
        })
        .collect();
    TimelineReply {
        from: at(0),
        to: at(clock),
        per: TimelinePer::Second,
        workload: None,
        runs,
        runs_left_out: 0,
        episodes: Vec::new(),
        episodes_left_out: 0,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    }
}

/// H2-18: "What limited my machine?" says it in words above the charts: the share of each limiter over the seconds
/// that were not idle, from the Timeline's runs of the range; the other views have no such block. In both themes.
#[test]
fn the_first_view_states_the_limiter_shares_in_words() {
    use perfy_wire::timeline::LabelState::{Idle, Limited, Unconstrained};
    for look in [DARK, LIGHT] {
        let reply = timeline_of(&[
            (600, Idle, None),
            (60, Limited, Some("CPU_ALL")),
            (30, Limited, Some("CPU_1T")),
            (10, Unconstrained, None),
        ]);
        let mut h = source_harness(
            TraceSource::new(trace_with_views()).with_timeline(reply),
            look,
        );
        open(&mut h, "Measurements");
        tall(&mut h);
        assert!(
            !has_value(&h, "Measurements limiter share 1"),
            "only in the view"
        );
        pick(&mut h, "What limited my machine?");
        h.run();
        h.run();
        let p = profile(look);
        let pct = |v: f64| format!("{}\u{a0}%", p.number(v, 0));
        assert_eq!(
            value_of(&h, "Measurements limiter share 1"),
            format!("Limited by CPU (all cores) {}", pct(60.0))
        );
        assert_eq!(
            value_of(&h, "Measurements limiter share 2"),
            format!("Limited by CPU (single thread) {}", pct(30.0))
        );
        assert_eq!(
            value_of(&h, "Measurements limiter share 3"),
            format!("Not limited {}", pct(10.0))
        );
        assert_eq!(
            value_of(&h, "Measurements limiter share 4"),
            format!(
                "{} of activity counted; idle seconds are left out",
                p.duration(100.0)
            )
        );
        pick(&mut h, "Is memory running out?");
        assert!(!has_value(&h, "Measurements limiter share 1"));
    }
}

/// H2-18, failure isolation: a service without a timeline gives a notice, not an error, and the charts stay.
#[test]
fn the_limiter_shares_say_when_they_are_not_available() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace_with_views()), look);
        open(&mut h, "Measurements");
        tall(&mut h);
        pick(&mut h, "What limited my machine?");
        h.run();
        h.run();
        assert!(
            value_of(&h, "Measurements limiter shares").starts_with("Not available"),
            "{}",
            value_of(&h, "Measurements limiter shares")
        );
        assert!(!has_value(&h, "Measurements error"));
        assert!(!chart_titles(&h).is_empty());
    }
}
