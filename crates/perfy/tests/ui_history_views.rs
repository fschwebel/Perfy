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
use perfy::ui::pages::history::{LANES_NODE, VIEWS, lanes_node, view_names};
use perfy::ui::source::trace::TraceSource;
use perfy_model::frame::{Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_replay::trace::{Trace, TraceSeries};

/// The fixture trace with a series for every metric of every view that the fixture lacks, each on the first entity
/// the catalogue accepts, and a value that changes along the trace.
fn trace_with_views() -> Trace {
    trace_with_metrics(&[])
}

/// The nine saturation scores: the one chart of "What limited my machine?" until item 299.
const FORMER_SCORES: [&str; 9] = [
    "label.score.cpu_all",
    "label.score.cpu_1t",
    "label.score.mem",
    "label.score.commit",
    "label.score.mem_bw",
    "label.score.gpu",
    "label.score.vram",
    "label.score.disk",
    "label.score.net",
];

/// [`trace_with_views`] with a series of each of `extra` too, where the fixture lacks it.
fn trace_with_metrics(extra: &[&str]) -> Trace {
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
        // Item 459: Intel's core temperatures.
        EntityKey::cpu_core(0, 0, 0),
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
    let wanted: Vec<&str> = VIEWS
        .iter()
        .flat_map(|(_, charts)| {
            charts
                .iter()
                .flat_map(|(_, metrics)| metrics.iter().copied())
        })
        .chain(extra.iter().copied())
        .collect();
    for metric in wanted {
        if trace
            .header
            .series
            .iter()
            .any(|s| s.desc.key.metric.as_str() == metric)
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

/// Each view shows its charts, by their titles, and is the chosen option; Overview brings the default charts back. A
/// view that holds the Bottlenecks lanes item (item 299: "What limited my machine?", the one definition without
/// metrics) shows it.
#[test]
fn each_view_replaces_the_charts_with_its_own() {
    for look in [DARK, LIGHT] {
        let mut h = history(look);
        for (question, charts) in VIEWS {
            pick(&mut h, question);
            let expected: Vec<&str> = charts
                .iter()
                .filter(|(_, metrics)| !metrics.is_empty())
                .map(|(title, _)| *title)
                .collect();
            assert_eq!(chart_titles(&h), expected, "{question}");
            let lanes = charts.iter().any(|(_, metrics)| metrics.is_empty());
            assert_eq!(
                h.query_by_label("Remove lanes").is_some(),
                lanes,
                "{question}"
            );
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
/// an error: a CPU of a load, a score and PPT has no coolant, pump, fan or power of the cooling view. (The saturation
/// scores of "What limited my machine?" served here until item 299.)
#[test]
fn a_view_without_series_shows_no_chart_and_no_error() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(three_units_trace()), look);
        open(&mut h, "Measurements");
        pick(&mut h, "Is the cooling keeping up?");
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

/// [`timeline_of`] moved to end at the trace's last whole second, so that its runs lie in the page range.
fn recent_timeline(
    runs: &[(u32, perfy_wire::timeline::LabelState, Option<&str>)],
) -> perfy_wire::timeline::TimelineReply {
    let reply = timeline_of(runs);
    let end = last_tick(&trace()).micros().div_euclid(1_000_000) * 1_000_000;
    let shift = end - reply.to.micros();
    let moved = |t: perfy_model::time::Timestamp| {
        perfy_model::time::Timestamp::from_micros(t.micros() + shift)
    };
    perfy_wire::timeline::TimelineReply {
        from: moved(reply.from),
        to: moved(reply.to),
        runs: reply
            .runs
            .iter()
            .map(|r| perfy_wire::timeline::TimelineRun {
                from: moved(r.from),
                to: moved(r.to),
                ..r.clone()
            })
            .collect(),
        ..reply.clone()
    }
}

/// The node of the limiter shares' line of item 296, which item 299 took off the page.
const SHARES: &str = "Measurements limiter shares";

/// The load charts of "What limited my machine?" (item 299), by their titles.
const LOAD_CHARTS: [&str; 4] = ["CPU load", "GPU load", "Memory", "Disk active time"];

/// Item 299 (SD3 of DEC-214, which changes the view of DEC-134): "What limited my machine?" is the Bottlenecks lanes
/// item, above the load charts of the CPU, the GPU, the memory and the disks; the limiter shares are the lanes'
/// legend, and neither the saturation scores nor a line of limiter shares stand on the page. In both themes. Before,
/// the view was one chart of the nine saturation scores with the shares in one line over it (item 296).
#[test]
fn the_first_view_is_the_lanes_and_the_load_charts_in_both_themes() {
    use perfy_wire::timeline::LabelState::{Idle, Limited, Unconstrained};
    for look in [DARK, LIGHT] {
        let reply = recent_timeline(&[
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
        pick(&mut h, "What limited my machine?");
        h.run();
        h.run();
        assert_eq!(chart_titles(&h), LOAD_CHARTS);
        assert_eq!(chosen(&h), ["What limited my machine?"]);
        let lanes = h.get_by_label(LANES_NODE).rect();
        assert!(
            lanes.bottom() < history_plot_frames(&h)[0].top(),
            "the lanes first"
        );
        let p = profile(look);
        assert_eq!(
            value_of(&h, &lanes_node("shares")),
            format!(
                "Limited by, over {} of activity in the range shown:",
                p.duration(100.0)
            )
        );
        assert!(!has_value(&h, SHARES), "no line of limiter shares");
        assert!(
            h.query_all_by_label_contains(" score").next().is_none(),
            "no saturation score"
        );
    }
}

/// Item 299: a stored layout of "What limited my machine?" (the lanes item and the load charts) shows that view as
/// chosen in the next session; a layout stored as the former view (the saturation scores' chart) is no view any more:
/// it reads "Custom charts" and keeps its chart. In both themes.
#[test]
fn the_first_view_is_recognised_and_its_former_layout_stays_custom_in_both_themes() {
    use perfy::ui::prefs::PrefsStore;
    use perfy::ui::source::session::InlineFeed;
    let trace = trace_with_metrics(&FORMER_SCORES);
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("history-limited");
        let path = dir.0.join("Perfy").join("ui.toml");
        let new = || {
            let feed = Box::new(InlineFeed::new(TraceSource::new(trace.clone())));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            open(&mut h, "Measurements");
            tall(&mut h);
            h
        };
        let mut h = new();
        pick(&mut h, "What limited my machine?");
        h.state_mut().save_view();
        let h = new();
        assert_eq!(chosen(&h), ["What limited my machine?"]);
        assert_eq!(chart_titles(&h), LOAD_CHARTS);
        // The former view, as an earlier version stored it: one chart of the scores, no `layout` key.
        let scores: Vec<String> = trace
            .header
            .series
            .iter()
            .filter(|s| FORMER_SCORES.contains(&s.desc.key.metric.as_str()))
            .map(|s| {
                let key = format!(
                    "{} {} {}",
                    s.desc.key.metric.as_str(),
                    s.desc.key.entity.as_str(),
                    s.desc.key.source.as_str()
                );
                // A TOML basic string: a GPU's key holds backslashes.
                format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""))
            })
            .collect();
        assert!(scores.len() >= FORMER_SCORES.len(), "{scores:?}");
        std::fs::write(
            &path,
            format!("[history]\ncharts = 1\nchart_0 = [{}]\n", scores.join(", ")),
        )
        .expect("an earlier file");
        let h = new();
        assert!(chosen(&h).is_empty(), "{:?}", chosen(&h));
        assert_eq!(value_of(&h, "Measurements view"), "Custom charts");
        assert_eq!(chart_titles(&h).len(), 1, "{:?}", chart_titles(&h));
        assert!(h.query_by_label("Remove lanes").is_none());
    }
}

/// The window height of the header measurements: the page height of the 2026-11-16 captures, in points.
const PAGE_HEIGHT: f32 = 1158.0;

/// Measurements over the views' trace and `reply` on a page `page` points wide and [`PAGE_HEIGHT`] high: the window
/// is as much wider as the side bar, the margins and the scroll bar take, measured with the overview of the whole
/// history, which takes the page's whole width.
fn page_wide(
    page: f32,
    look: Look,
    reply: perfy_wire::timeline::TimelineReply,
) -> Harness<'static, App> {
    let mut h = source_harness(
        TraceSource::new(trace_with_views()).with_timeline(reply),
        look,
    );
    open(&mut h, "Measurements");
    h.set_size(egui::vec2(SIZE[0], PAGE_HEIGHT));
    h.run_steps(3);
    h.get_by_label("Whole history overview").click();
    h.run_steps(3);
    let chrome = SIZE[0]
        - h.get_by_label(perfy::ui::pages::history::OVERVIEW_NAME)
            .rect()
            .width();
    h.get_by_label("Whole history overview").click();
    h.run_steps(3);
    h.set_size(egui::vec2(page + chrome, PAGE_HEIGHT));
    h.run_steps(4);
    h
}

/// The top of the first time element of the page, in points from the window's top: the lanes item's plot (item 298,
/// first in the Overview) or the first chart's plot.
fn first_plot_top(h: &Harness<'static, App>) -> f32 {
    let lanes = h
        .query_by_label(perfy::ui::pages::history::LANES_NODE)
        .map(|n| n.rect().top());
    history_plot_frames(h)
        .first()
        .map(|r| r.top())
        .into_iter()
        .chain(lanes)
        .reduce(f32::min)
        .expect("a plot")
}

/// Item 296 (E3 of the 2026-11-16 review note): between the View row and the first chart, one status line: on pages
/// 2 213, 1 350 and 1 090 points wide and 1 158 points high (text size 100 %), the first time element (the lanes item's
/// plot since items 298 and 299) starts at most at 265, 327 and 358 points on the Overview and on "What limited my
/// machine?", in both themes. The status line is one row at 2 213 points and two at 1 350 and 1 090. Measured before
/// the status line (item 295's layout, the navigator strip already gone): 336, 336 and 398 points, and 470, 470 and
/// 532 on "What limited my machine?", which had its limiter shares in one line under the status line until item 299
/// (286, 348 and 379).
#[test]
fn the_first_chart_starts_under_one_status_line_on_wide_and_narrow_pages() {
    use perfy_wire::timeline::LabelState::{Idle, Limited, Unconstrained};
    for look in [DARK, LIGHT] {
        for (page, most) in [
            (2213.0, [265.0, 265.0]),
            (1350.0, [327.0, 327.0]),
            (1090.0, [358.0, 358.0]),
        ] {
            let reply = timeline_of(&[
                (600, Idle, None),
                (60, Limited, Some("CPU_ALL")),
                (30, Limited, Some("CPU_1T")),
                (10, Unconstrained, None),
            ]);
            let mut h = page_wide(page, look, reply);
            let overview = first_plot_top(&h);
            h.get_by_role_and_label(
                egui::accesskit::Role::RadioButton,
                "What limited my machine?",
            )
            .click();
            h.run_steps(6);
            let limited = first_plot_top(&h);
            assert!(
                overview <= most[0] && limited <= most[1],
                "page {page}: the first chart at {overview} and {limited} points, at most {most:?}"
            );
            // The status line: one row on the widest page, the cells side by side.
            let range = h.get_by_label("Measurements range").rect();
            let cursor = h.get_by_label("Measurements cursor").rect();
            assert_eq!(
                (range.top() - cursor.top()).abs() < 0.5,
                page > 2000.0,
                "page {page}: {range:?} {cursor:?}"
            );
        }
    }
}

/// Two saturation scores over the last 100 s of the committed trace: CPU (all cores) at 0.62 and memory at 0.25.
fn scores_trace() -> Trace {
    use perfy_model::metrics::{desc, rows};
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start =
        perfy_model::time::Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b =
        ScenarioBuilder::new("ui_scores", "two saturation scores", start, 100).expect("scenario");
    b.group(group, 1_000_000).expect("group");
    for (metric, entity, value) in [
        ("label.score.cpu_all", EntityKey::cpu_package(0), 0.62),
        ("label.score.mem", EntityKey::memory(), 0.25),
    ] {
        let source = rows(metric).next().expect("catalogued").source;
        b.series(
            group,
            desc(metric, entity, source).expect("catalogued"),
            Signal::constant(value),
        )
        .expect("series");
    }
    b.build().expect("trace")
}

/// The texts painted left of chart `index`'s plot, at most 12 points from it and beside it: its value marks.
fn left_axis_texts(h: &Harness<'static, App>, index: usize) -> Vec<String> {
    let frame = *egui_plot::PlotMemory::load(&h.ctx, perfy::ui::pages::history::plot_id(index))
        .expect("plot memory")
        .transform()
        .frame();
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Text(t) => {
                let r = t.visual_bounding_rect();
                let beside = r.right() <= frame.left() + 0.5
                    && r.right() >= frame.left() - 12.0
                    && frame.y_range().expand(12.0).contains(r.center().y);
                beside.then(|| t.galley.text().to_owned())
            }
            _ => None,
        })
        .collect()
}

/// The picker's check boxes of the series that `words` finds (typed over the search the picker kept, if any).
fn picker_boxes(h: &mut Harness<'static, App>, words: &str) -> Vec<String> {
    h.get_by_label("Add series").click();
    h.run();
    h.run();
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, "Search:").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_role_and_label(role, "Search:").type_text(words);
    h.run();
    h.query_all_by_role(egui::accesskit::Role::CheckBox)
        .filter_map(|n| n.accesskit_node().label())
        .collect()
}

/// D3 (BC-2961): Measurements shows the saturation scores on the 0 to 1 scale of Bottlenecks (Explain's "Saturation"
/// rows, the score lanes), two decimals and no percent sign: the legend's values, the value axis (bounds 0 to 1 with
/// room above, marks without a unit and with one number of decimals, item 291), the cursor row of the collapsed chart
/// and the picker's unit; in both themes. Before, they read "62,0 %" on a 0-100 % axis. Since item 299 the scores are
/// no view's: they are added from the picker.
#[test]
fn the_saturation_scores_read_from_0_to_1_without_a_percent_sign_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(scores_trace()), look);
        open(&mut h, "Measurements");
        tall(&mut h);
        let boxes: Vec<String> = picker_boxes(&mut h, "score")
            .into_iter()
            .filter(|b| b.contains(" score"))
            .collect();
        assert_eq!(boxes.len(), 2, "{boxes:?}");
        for b in &boxes {
            h.get_by_role_and_label(egui::accesskit::Role::CheckBox, b)
                .click();
            h.run();
        }
        h.get_by_label("Add 2 series").click();
        h.run();
        h.run();
        let p = profile(look);
        let score = |v: f64| p.number(v, 2);
        let cell = |h: &Harness<'static, App>, name: &str| {
            let label = h
                .query_all_by_label_contains(name)
                .filter_map(|n| n.accesskit_node().label())
                .find(|l| l.starts_with("Measurements ") && l.ends_with(name))
                .unwrap_or_else(|| panic!("no legend cell {name}"));
            value_of(h, &label)
        };
        assert_eq!(cell(&h, "CPU (all cores) score max"), score(0.62));
        assert_eq!(cell(&h, "Memory score min"), score(0.25));
        // The value axis: 0 to 1 with room above (item 291, BC-261), its marks numbers from 0 to 1 without a unit,
        // all with the same decimals (BC-2957: "1", "0,50" and "0" before).
        let t = egui_plot::PlotMemory::load(&h.ctx, perfy::ui::pages::history::plot_id(0))
            .expect("plot memory")
            .transform();
        let (lo, hi) = (t.bounds().min()[1], t.bounds().max()[1]);
        assert!(lo == 0.0 && hi > 1.0 && hi < 1.1, "{lo} to {hi}");
        let marks = left_axis_texts(&h, 0);
        assert!(marks.len() >= 2, "{marks:?}");
        for m in &marks {
            let v: f64 = m
                .replace(',', ".")
                .parse()
                .unwrap_or_else(|_| panic!("{m:?} is not a plain number"));
            assert!((0.0..=1.0).contains(&v), "{m}");
        }
        let decimals = |m: &String| m.split([',', '.']).nth(1).map_or(0, str::len);
        assert!(
            marks.iter().all(|m| decimals(m) == decimals(&marks[0])) && decimals(&marks[0]) > 0,
            "{marks:?}"
        );
        assert!(marks.iter().any(|m| m.starts_with("1")), "{marks:?}");
        // The collapsed chart's cursor row.
        h.get_by_label("Chart 1 menu").click();
        h.run();
        h.get_by_label("Collapse chart 1").click();
        h.run();
        h.run();
        let name = h
            .query_all_by_label_contains(": cursor row")
            .filter_map(|n| n.accesskit_node().label())
            .find(|l| l.starts_with("Measurements ") && l.contains(" score"))
            .expect("the cursor row of the scores' chart");
        let row = value_of(&h, &name);
        assert!(
            row.contains(&format!("CPU (all cores) score {}", score(0.62))) && !row.contains('%'),
            "{row}"
        );
        // The picker names a score's scale instead of a unit.
        let boxes: Vec<String> = picker_boxes(&mut h, "score")
            .into_iter()
            .filter(|b| b.contains(" score"))
            .collect();
        assert_eq!(boxes.len(), 2, "{boxes:?}");
        assert!(
            boxes.iter().all(|b| b.ends_with("score (0 to 1)")),
            "{boxes:?}"
        );
    }
}

/// H2-18, failure isolation: on "What limited my machine?", a service without a timeline gives a notice in the
/// lanes item's place, not an error, and the charts stay (item 299: before, in the line of limiter shares).
#[test]
fn the_first_view_says_when_the_lanes_are_not_available() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(TraceSource::new(trace_with_views()), look);
        open(&mut h, "Measurements");
        tall(&mut h);
        pick(&mut h, "What limited my machine?");
        h.run();
        h.run();
        let state = value_of(&h, &lanes_node("state"));
        assert!(state.starts_with("Not available: "), "{state}");
        assert!(!has_value(&h, "Measurements error"));
        assert_eq!(chart_titles(&h), LOAD_CHARTS);
    }
}

/// The CPU package over the last 100 s of the committed trace: Load at 40 %, the CPU (all cores) saturation score at
/// 0.62, and PPT at 80 W with its limit at 142 W.
fn three_units_trace() -> Trace {
    use perfy_model::metrics::{desc, rows};
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start =
        perfy_model::time::Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new("ui_three_units", "a load, a score and a power", start, 100)
        .expect("scenario");
    b.group(group, 1_000_000).expect("group");
    for (metric, value) in [
        ("cpu.busy", 0.4),
        ("label.score.cpu_all", 0.62),
        ("cpu.ppt", 80.0),
        ("cpu.ppt.limit", 142.0),
    ] {
        let source = rows(metric).next().expect("catalogued").source;
        b.series(
            group,
            desc(metric, EntityKey::cpu_package(0), source).expect("catalogued"),
            Signal::constant(value),
        )
        .expect("series");
    }
    b.build().expect("trace")
}

/// BC-135, D3: a chart stored by an earlier session with a load in percent, a saturation score and PPT with its limit
/// (two units until the scores became a unit of their own) draws its first two units and names the series it does not
/// draw: "A chart takes at most two units: <title> has % and score; not drawn: <PPT> (W), <PPT limit> (W)"; a stored
/// chart of two units has no such note; in both themes. Before, the PPT lines were left out without a word while their
/// legend rows stayed.
#[test]
fn a_stored_chart_of_three_units_names_the_series_it_does_not_draw_in_both_themes() {
    use perfy::ui::prefs::PrefsStore;
    use perfy::ui::source::session::InlineFeed;
    let key = |metric: &str| {
        let source = perfy_model::metrics::rows(metric)
            .next()
            .expect("catalogued")
            .source;
        format!(
            "\"{metric} {} {source}\"",
            EntityKey::cpu_package(0).as_str()
        )
    };
    let stored = format!(
        "[history]\ncharts = 2\nchart_0 = [{}, {}, {}, {}]\nchart_1 = [{}, {}, {}]\n",
        key("cpu.busy"),
        key("label.score.cpu_all"),
        key("cpu.ppt"),
        key("cpu.ppt.limit"),
        key("cpu.busy"),
        key("cpu.ppt"),
        key("cpu.ppt.limit"),
    );
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("three-units");
        let path = dir.0.join("Perfy").join("ui.toml");
        std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        std::fs::write(&path, &stored).expect("stored charts");
        let feed = Box::new(InlineFeed::new(TraceSource::new(three_units_trace())));
        let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
        h.run();
        open(&mut h, "Measurements");
        tall(&mut h);
        assert_eq!(chart_titles(&h).len(), 2, "{:?}", chart_titles(&h));
        let notes: Vec<(String, String)> = h
            .query_all_by_label_contains(": units")
            .filter_map(|n| Some((n.accesskit_node().label()?, n.value()?)))
            .collect();
        assert_eq!(notes.len(), 1, "one chart has three units: {notes:?}");
        let (label, note) = &notes[0];
        let title = label
            .strip_prefix("Measurements ")
            .and_then(|l| l.strip_suffix(": units"))
            .unwrap_or_else(|| panic!("{label}"));
        let caption = |metric: &str| {
            h.state()
                .model
                .series
                .values()
                .find(|s| s.metric() == metric)
                .map(|s| s.caption())
                .unwrap_or_else(|| panic!("{metric}"))
        };
        assert_eq!(
            note,
            &format!(
                "A chart takes at most two units: {title} has % and score; not drawn: {} (W), {} (W)",
                caption("cpu.ppt"),
                caption("cpu.ppt.limit")
            )
        );
        // In the narrowest window the note wraps within the page.
        h.set_size(egui::vec2(640.0, 8000.0));
        h.run();
        let rect = h.get_by_label(label).rect();
        assert!(
            rect.width() > 0.0 && rect.right() <= 640.0 + 0.5,
            "{rect:?}"
        );
    }
}
