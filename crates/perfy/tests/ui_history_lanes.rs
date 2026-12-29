//! Item 298 CONTEXT-LANES (DEC-214 steps 9 and 10, SD6 to SD9, UIR-46; docs/design/ui.md §3.2): the Workload,
//! Limited by and Not recorded lanes of Bottlenecks as an item of Measurements' chart list. First in the Overview,
//! in the page's time column with the names in its gutter, its legend of limiter shares beside or under it, the page's
//! one cursor moved by the pointer on it, a click holding a second or zooming to a session, the part of a range past
//! 31 days hatched, its own fault boundary, added from the picker, moved, collapsed, removed and stored with the
//! charts. Data: the committed trace and a Timeline answer over its last 15 minutes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::{App, Page};
use perfy::ui::guard::{PART_NOTICE, Part};
use perfy::ui::pages::history::{
    LANE_NAMES, LANES_BEYOND_NOTE, LANES_BEYOND_TEXT, LANES_NODE, LANES_NOT_ASKED_TEXT,
    LANES_PENDING_TEXT, LANES_PICKER_NAME, NO_CURSOR, WHAT_LIMITED, lanes_node, lanes_share_node,
    session_zoom,
};
use perfy::ui::prefs::PrefsStore;
use perfy::ui::source::session::{Feed, InlineFeed};
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{Command, Event};
use perfy_model::time::{ManualClock, Timestamp};
use perfy_wire::timeline::{
    LabelState, Name, SessionLine, TimelinePer, TimelineReply, TimelineRun,
};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The workload codes of the fixture (analytics.md section 4).
const GAMING: u8 = 2;
const COMPILING: u8 = 3;

/// The whole second at or before the trace's last tick, in seconds since the epoch.
fn end_s() -> i64 {
    last_tick(&trace()).micros().div_euclid(1_000_000)
}

/// `s` seconds before the end of the trace (a whole second).
fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(end_s() - s)
}

/// A run from `from` to `to` seconds before the end.
fn run(
    from: i64,
    to: i64,
    state: LabelState,
    limiter: Option<&str>,
    workload: Option<u8>,
) -> TimelineRun {
    TimelineRun {
        from: at(from),
        to: at(to),
        seconds: u32::try_from(from - to).expect("in order"),
        state,
        limiter: limiter.map(|l| Name::cut(l).expect("a name")),
        also_on: Vec::new(),
        workload,
        confidence: Some(0.8),
        reason: None,
        tags: Vec::new(),
    }
}

/// A session of `workload` from `from` to `to` seconds before the end.
fn session(from: i64, to: i64, workload: u8) -> SessionLine {
    SessionLine {
        start: at(from),
        end: at(to),
        workload,
        seconds: u32::try_from(from - to).expect("in order"),
        limiters: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
    }
}

/// A Timeline answer over the last 15 minutes of the trace with `runs` and `sessions`.
fn reply_of(runs: Vec<TimelineRun>, sessions: Vec<SessionLine>) -> TimelineReply {
    TimelineReply {
        from: at(900),
        to: at(0),
        per: TimelinePer::Second,
        workload: None,
        runs,
        runs_left_out: 0,
        episodes: Vec::new(),
        episodes_left_out: 0,
        sessions,
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    }
}

/// Idle, then a Gaming session (CPU, GPU, not limited, capped) and a Compiling one (one thread, 20 s not recorded,
/// memory): 460 s counted, memory 39 %, CPU (all cores) 17 %, GPU 13 %, capped 13 %, not limited 9 % and CPU (single
/// thread) 9 % (the largest remainders take the points the rounding down left, BC-135).
fn reply() -> TimelineReply {
    use LabelState::{Capped, Idle, Limited, Unconstrained};
    reply_of(
        vec![
            run(600, 480, Idle, None, None),
            run(480, 400, Limited, Some("CPU_ALL"), Some(GAMING)),
            run(400, 340, Limited, Some("GPU"), Some(GAMING)),
            run(340, 300, Unconstrained, None, Some(GAMING)),
            run(300, 240, Capped, None, Some(GAMING)),
            run(240, 200, Limited, Some("CPU_1T"), Some(COMPILING)),
            run(180, 0, Limited, Some("MEM"), Some(COMPILING)),
        ],
        vec![session(480, 240, GAMING), session(240, 0, COMPILING)],
    )
}

/// Measurements over the fixture and `reply`, in a tall window.
fn page(reply: TimelineReply, look: Look) -> Harness<'static, App> {
    let mut h = source_harness(fixture_source().with_timeline(reply), look);
    open(&mut h, "Measurements");
    tall(&mut h);
    h
}

/// Replaces the text of the field `name` with `text`.
fn retype(h: &mut Harness<'static, App>, name: &str, text: &str) {
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, name).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_role_and_label(role, name).type_text(text);
    h.run();
}

/// Shows the custom range of whole local minutes that ends at the minute holding the trace's end and lasts `len`
/// seconds (a whole number of minutes), as a user types it; returns the range shown.
fn show_custom(h: &mut Harness<'static, App>, len: i64) -> (Timestamp, Timestamp) {
    use perfy::ui::pages::history::{custom_text, parse_custom};
    let to = parse_custom(&zone(), &custom_text(&zone(), at(0))).expect("parses");
    let from = to.checked_add_micros(-len * 1_000_000).expect("in range");
    h.get_by_label("Custom").click();
    h.run();
    retype(h, "From", &custom_text(&zone(), from));
    retype(h, "To", &custom_text(&zone(), to));
    h.get_by_label("Show").click();
    h.run();
    h.run();
    let shown = h.state().history_span().expect("a span");
    assert_eq!(shown, (from, to));
    shown
}

/// Measurements over the fixture and [`reply`] showing the 10 minutes before the minute of the trace's end (a span,
/// which does not follow the clock), and that range.
fn page_on_span(look: Look) -> (Harness<'static, App>, (Timestamp, Timestamp)) {
    let mut h = page(reply(), look);
    let range = show_custom(&mut h, 600);
    tall(&mut h);
    (h, range)
}

/// The rectangle of the lanes' plot.
fn plot(h: &Harness<'static, App>) -> egui::Rect {
    h.get_by_label(LANES_NODE).rect()
}

/// The point of lane `lane` (0 Workload, 1 Limited by, 2 Not recorded) at `t` of the page range `range`.
fn point(
    h: &Harness<'static, App>,
    lane: usize,
    t: Timestamp,
    range: (Timestamp, Timestamp),
) -> egui::Pos2 {
    let r = plot(h);
    let x = perfy::ui::lanes::x_of(
        t.micros(),
        (range.0.micros(), range.1.micros()),
        r.x_range(),
    );
    let y = r.top() + perfy::ui::lanes::AXIS + perfy::ui::lanes::ROW * (lane as f32 + 0.5);
    egui::pos2(x, y)
}

/// The time the lanes read at `p` in the page range `range`.
fn time_at(h: &Harness<'static, App>, p: egui::Pos2, range: (Timestamp, Timestamp)) -> Timestamp {
    let us = perfy::ui::lanes::t_at(p.x, (range.0.micros(), range.1.micros()), plot(h).x_range());
    Timestamp::from_micros(us)
}

/// The second holding `t`.
fn second_of(t: Timestamp) -> Timestamp {
    Timestamp::from_micros(t.micros().div_euclid(1_000_000) * 1_000_000)
}

/// A primary click at `p`.
fn click(h: &mut Harness<'static, App>, p: egui::Pos2) {
    let button = |pressed| egui::Event::PointerButton {
        pos: p,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    h.event(egui::Event::PointerMoved(p));
    h.run_steps(1);
    h.event(button(true));
    h.event(button(false));
    h.run_steps(2);
}

/// Moves the pointer to the status line's range cell, off every chart and the lanes.
fn pointer_away(h: &mut Harness<'static, App>) {
    let away = h.get_by_label("Measurements range").rect().center();
    h.event(egui::Event::PointerMoved(away));
    h.run_steps(2);
}

/// The values of the chart nodes ("Measurements <title> chart").
fn chart_values(h: &Harness<'static, App>) -> Vec<String> {
    h.query_all_by_label_contains("Measurements ")
        .filter(|n| {
            n.accesskit_node()
                .label()
                .is_some_and(|l| l.ends_with(" chart"))
        })
        .map(|n| n.value().unwrap_or_default())
        .collect()
}

/// The legend's shares: name and value of each share node, from the top down.
fn shares(h: &Harness<'static, App>) -> Vec<(String, String)> {
    let prefix = lanes_share_node("");
    let mut rows: Vec<(f32, String, String)> = h
        .query_all_by_label_contains(&prefix)
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            let name = label.strip_prefix(&prefix)?.to_owned();
            Some((n.rect().top(), name, n.value().unwrap_or_default()))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, n, v)| (n, v)).collect()
}

/// The whole percentage in `value` ("39 %").
fn percent(value: &str) -> u32 {
    value
        .split('\u{a0}')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{value:?} is no percentage"))
}

/// The resource name the lanes give `code` without an inventory.
fn resource(code: &str) -> String {
    perfy::ui::pages::timeline::resource_text(
        code,
        &perfy::ui::device_names::DeviceNames::default(),
    )
    .0
}

/// SD9 note, DEC-214 step 9: the Overview starts with the lanes item, first and above every chart, its three lanes
/// named whole in the page's gutter left of its plot; it has its own header ("Lanes menu", "Remove lanes") and no
/// chart number, so the first chart under it is still chart 1; the View row reads the Overview. In both themes.
#[test]
fn the_overview_starts_with_the_lanes_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = page(reply(), look);
        let lanes = plot(&h);
        let first = history_plot_frames(&h)[0];
        assert!(lanes.bottom() < first.top(), "{lanes:?} {first:?}");
        for name in LANE_NAMES {
            let label = h
                .query_all_by_label(name)
                .map(|n| n.rect())
                .find(|r| {
                    r.right() <= lanes.left() + 0.5 && r.y_range().intersects(lanes.y_range())
                })
                .unwrap_or_else(|| panic!("{name}: no whole name left of the lanes"));
            assert!(label.width() > 0.0, "{name}");
        }
        assert!(h.query_by_label("Lanes menu").is_some());
        assert!(h.query_by_label("Remove lanes").is_some());
        assert!(h.query_by_label("Remove chart 1").is_some());
        assert!(
            !has_value(&h, "Measurements view"),
            "the Overview is chosen"
        );
    }
}

/// Item 293's time column, SD7: the lanes' plot starts and ends where every chart's plot does, on the narrowest
/// window, on a page whose legend tables stand under the charts and on one where they stand beside them; one time
/// stands at one x on the lanes and on the charts. In both themes.
#[test]
fn the_lanes_stand_in_the_time_column_in_both_themes() {
    for look in [DARK, LIGHT] {
        for width in [640.0, 1280.0, 2400.0] {
            let mut h = page(reply(), look);
            h.set_size(egui::vec2(width, 8000.0));
            h.run();
            h.run();
            let lanes = plot(&h);
            let frames = history_plot_frames(&h);
            assert!(!frames.is_empty(), "{width}");
            for f in frames {
                assert!(
                    (f.left() - lanes.left()).abs() < 0.5
                        && (f.right() - lanes.right()).abs() < 0.5,
                    "{width}: lanes {lanes:?}, chart {f:?}"
                );
            }
            assert!(lanes.right() <= width + 0.5, "{width}: {lanes:?}");
        }
    }
}

/// The texts painted with their box's centre in the rows `band` and the columns `xs`: each text and the x of its
/// box's centre.
fn texts_in(h: &Harness<'static, App>, band: egui::Rangef, xs: egui::Rangef) -> Vec<(String, f32)> {
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Text(t) if !t.galley.text().is_empty() => {
                let r = t.galley.rect.translate(t.pos.to_vec2());
                (band.contains(r.center().y) && xs.contains(r.center().x))
                    .then(|| (t.galley.text().to_owned(), r.center().x))
            }
            _ => None,
        })
        .collect()
}

/// Item 298 (SD7): the lanes item labels its times as the charts do, each label centred on its mark and none near an
/// end of the plot, so one time stands at one x on the lanes and on the first chart: the centres of each time label
/// the two have in common lie within half a point. Before, the lanes' labels started 2 points after their marks, as on
/// Bottlenecks, about half a label from the charts'. In both themes.
#[test]
fn a_time_stands_at_one_x_on_the_lanes_and_the_charts_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = page(reply(), look);
        let lanes = plot(&h);
        let chart = history_plot_frames(&h)[0];
        let on_lanes = texts_in(
            &h,
            egui::Rangef::new(lanes.top(), lanes.top() + perfy::ui::lanes::AXIS),
            lanes.x_range(),
        );
        let on_chart = texts_in(
            &h,
            egui::Rangef::new(chart.bottom(), chart.bottom() + 24.0),
            chart.x_range(),
        );
        let common: Vec<(&str, f32, f32)> = on_lanes
            .iter()
            .filter_map(|(text, a)| {
                on_chart
                    .iter()
                    .find(|(u, _)| u == text)
                    .map(|(_, b)| (text.as_str(), *a, *b))
            })
            .collect();
        assert!(
            !common.is_empty(),
            "no time labelled on both: lanes {on_lanes:?}, chart {on_chart:?}"
        );
        for (text, a, b) in common {
            assert!((a - b).abs() < 0.5, "{text}: lanes at {a}, chart at {b}");
        }
    }
}

/// The CPU of the V-Cache tests: 2 CCDs of 8 cores of 2 threads each, constant over the last 100 s of the trace, CCD
/// 0 with the larger L3 ("CCD 0 (V-Cache)").
fn vcache_source(reply: TimelineReply) -> TraceSource {
    use perfy_model::identity::EntityKey;
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};
    let start = Timestamp::from_secs(end_s() - 100);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new("ui_lanes", "a V-Cache CPU", start, 100).expect("scenario");
    b.group(group, 1_000_000).expect("group");
    let mut add = |metric: &str, entity: EntityKey, v: f64| {
        let source = perfy_model::metrics::rows(metric)
            .next()
            .expect("catalogued")
            .source;
        b.series(
            group,
            perfy_model::metrics::desc(metric, entity, source).expect("catalogued"),
            Signal::constant(v),
        )
        .expect("series");
    };
    for lp in 0..32u16 {
        let core = lp / 2;
        add(
            "cpu.busy",
            EntityKey::cpu_logical(0, core / 8, core, lp),
            0.02 * f64::from(lp),
        );
    }
    for ccd in 0..2u16 {
        add("cpu.busy", EntityKey::cpu_ccd(0, ccd), 0.4);
        add("cpu.temp.ccd", EntityKey::cpu_ccd(0, ccd), 60.0);
    }
    add("cpu.busy", EntityKey::cpu_package(0), 0.38);
    add("cpu.thread.max_busy", EntityKey::system(), 0.62);
    let trace = b.build().expect("trace");
    let mib = 1024 * 1024u64;
    let items = [(0, 96 * mib), (1, 32 * mib)]
        .into_iter()
        .map(|(ccd, bytes)| InventoryItem {
            key: InventoryKey::new(&format!("cpu.pkg0.ccd{ccd}.l3_bytes")).expect("key"),
            value: bytes.to_string(),
        })
        .collect();
    TraceSource::new(trace)
        .with_inventory(InventorySnapshot {
            taken_at: last_tick(&common::trace()),
            items,
        })
        .with_timeline(reply)
}

/// A harness over `source` at `ppp` pixels per point, in a window `width` points wide, on Measurements.
fn scaled(source: TraceSource, look: Look, ppp: f32, width: f32) -> Harness<'static, App> {
    let app = app(Box::new(InlineFeed::new(source)), look, None, None);
    let mut h = Harness::builder()
        .with_size(egui::vec2(width, 8000.0))
        .with_pixels_per_point(ppp)
        .with_os(egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(16)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
    h.run();
    open(&mut h, "Measurements");
    h.run();
    h
}

/// SD7: one gutter for the page, the widest of the value marks, the lane names and the heat strip's row labels: the
/// strip's "CCD 0 (V-Cache)", which sets the gutter here, is drawn whole left of the CPU chart's plot, and the lane
/// names whole left of the lanes'. Before, the gutter was the value marks' 64 points and the label was cut under the
/// plot ("CCD 0 (V-C"). At 100, 125 and 150 % (BC-2972: the room recomputed from screen positions could come out a
/// hair short of the measured gutter at 125 and 150 %), on two page widths, in both themes.
#[test]
fn the_gutter_holds_the_lane_names_and_the_strip_labels_whole_in_both_themes() {
    for (look, ppp, width) in [DARK, LIGHT].into_iter().flat_map(|look| {
        [1.0, 1.25, 1.5]
            .into_iter()
            .flat_map(move |ppp| [(look, ppp, 1280.0), (look, ppp, 1913.0)])
    }) {
        let h = scaled(vcache_source(reply()), look, ppp, width);
        let lanes = plot(&h);
        for name in LANE_NAMES {
            assert!(
                h.query_all_by_label(name)
                    .any(|n| n.rect().right() <= lanes.left() + 0.5),
                "{name} at {ppp}, {width}: not whole"
            );
        }
        let cpu = history_plot_frames(&h)[0];
        // The strip's row labels: the texts beside its rows (the legend table under it names the CCDs too).
        let strip = h.get_by_label("Measurements CPU load: heat strip").rect();
        let in_strip = |r: egui::Rect| strip.y_range().contains(r.center().y);
        let (labels, texts): (Vec<egui::Rect>, Vec<String>) = h
            .output()
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t)
                    if t.galley.text().starts_with("CCD 0")
                        && in_strip(t.visual_bounding_rect()) =>
                {
                    Some((t.visual_bounding_rect(), t.galley.text().to_owned()))
                }
                _ => None,
            })
            .unzip();
        assert!(
            texts.iter().any(|t| t.starts_with("CCD 0 (V-Cache)"))
                && !texts.iter().any(|t| t.contains('\u{2026}')),
            "at {ppp}, {width}: {texts:?}"
        );
        assert!(!labels.is_empty());
        for r in labels {
            assert!(
                r.right() <= cpu.left() + 0.5,
                "{r:?} reaches under the plot {cpu:?}"
            );
        }
        assert!((lanes.left() - cpu.left()).abs() < 0.5);
        assert!(cpu.left() - h.get_by_label("Remove chart 1").rect().left() <= 200.0 + 8.0);
    }
}

/// SD8, BC-135: the legend lists every limiter share of the range with its colour's swatch, the largest first, in
/// whole percentages that add up to 100 (memory 39 %, CPU (all cores) 17 %, GPU 13 %, capped 13 %, not limited 9 %,
/// CPU (single thread) 9 %), and says what it counts; it stands beside the lanes in the legend column on a wide page
/// and under them on a narrow one. In both themes.
#[test]
fn the_legend_lists_the_shares_beside_or_under_the_lanes_in_both_themes() {
    for look in [DARK, LIGHT] {
        for (width, beside) in [(2400.0, true), (1280.0, false)] {
            let mut h = page(reply(), look);
            h.set_size(egui::vec2(width, 8000.0));
            h.run();
            let rows = shares(&h);
            let named: Vec<(String, u32)> =
                rows.iter().map(|(n, v)| (n.clone(), percent(v))).collect();
            assert_eq!(
                named,
                [
                    (resource("MEM"), 39),
                    (resource("CPU_ALL"), 17),
                    (resource("GPU"), 13),
                    ("Capped".to_owned(), 13),
                    ("Not limited".to_owned(), 9),
                    (resource("CPU_1T"), 9),
                ],
                "{width}"
            );
            assert_eq!(named.iter().map(|(_, p)| p).sum::<u32>(), 100);
            let p = profile(look);
            assert_eq!(
                value_of(&h, &lanes_node("shares")),
                format!(
                    "Limited by, over {} of activity in the range shown:",
                    p.duration(460.0)
                )
            );
            let lanes = plot(&h);
            let share = h.get_by_label(&lanes_share_node(&resource("MEM"))).rect();
            if beside {
                assert!(
                    share.left() >= lanes.right(),
                    "{width}: {share:?} {lanes:?}"
                );
            } else {
                assert!(
                    share.top() >= lanes.bottom(),
                    "{width}: {share:?} {lanes:?}"
                );
            }
            assert!(
                h.query_by_label(&format!("Legend: {}", resource("MEM")))
                    .is_some()
            );
        }
    }
}

/// Item 623 (A-08): Measurements and Bottlenecks round the shares of one range by one rule: each limiter reads the same
/// on both, they add up to 100 %, and one of 2 s in 411 is listed as "under 1 %" on both (Measurements wrote "0 %",
/// Bottlenecks left it out). In both themes.
#[test]
fn both_pages_give_the_same_shares_in_both_themes() {
    use LabelState::{Limited, Unconstrained};
    let range = reply_of(
        vec![
            run(411, 54, Unconstrained, None, Some(GAMING)),
            run(54, 2, Limited, Some("CPU_1T"), Some(GAMING)),
            run(2, 0, Limited, Some("DISK"), Some(GAMING)),
        ],
        Vec::new(),
    );
    for look in [DARK, LIGHT] {
        let mut h = page(range.clone(), look);
        let measurements: Vec<String> = shares(&h)
            .into_iter()
            .map(|(name, share)| {
                if name == "Not limited" {
                    format!("{name} \u{b7} {share}")
                } else {
                    format!("Limited by {name} \u{b7} {share}")
                }
            })
            .collect();
        open(&mut h, "Bottlenecks");
        h.run();
        let bottlenecks: Vec<String> = (1..=3)
            .map(|k| value_of(&h, &format!("Visible period row 1.{k}")))
            .collect();
        assert_eq!(measurements, bottlenecks);
        assert_eq!(
            bottlenecks,
            [
                "Not limited \u{b7} 87\u{a0}%".to_owned(),
                format!("Limited by {} \u{b7} 13\u{a0}%", resource("CPU_1T")),
                format!("Limited by {} \u{b7} under\u{a0}1\u{a0}%", resource("DISK")),
            ]
        );
    }
}

/// Item 594: the Not recorded lane's hatch is the Capped share's, so the legend of the lanes item gives it an entry of
/// its own under the shares and the idle row, whatever the shares and whether the range holds a gap. In both themes.
#[test]
fn the_legend_names_the_hatch_of_the_not_recorded_lane_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = page(reply(), look);
        assert!(
            h.query_by_label("Legend: Not recorded").is_some(),
            "the swatch"
        );
        assert!(
            h.query_by_label_contains("Not recorded, not counted")
                .is_some(),
            "its row"
        );
        let idle = h.get_by_label("Legend: Not limited (idle)").rect();
        let gap = h.get_by_label("Legend: Not recorded").rect();
        assert!(gap.top() > idle.top(), "{gap:?} under {idle:?}");
    }
}

/// BC-600: the lanes item keeps its shape when its shares change: the share cells are of one width, so 5 % becoming
/// 25 %, or "under 1 %" (item 623, A-08), moves no row, swatch or name, and the lanes keep their place. In both themes.
#[test]
fn the_lanes_keep_their_shape_when_the_shares_change_in_both_themes() {
    use LabelState::Limited;
    let reply = |cpu: i64, gpu: i64| {
        reply_of(
            vec![
                run(100, 100 - cpu, Limited, Some("CPU_ALL"), Some(GAMING)),
                run(
                    100 - cpu,
                    100 - cpu - gpu,
                    Limited,
                    Some("GPU"),
                    Some(GAMING),
                ),
                run(100 - cpu - gpu, 0, Limited, Some("MEM"), Some(GAMING)),
            ],
            Vec::new(),
        )
    };
    let lanes_shape = |h: &Harness<'static, App>| -> Vec<common::shape::Shape> {
        common::shape::snapshot(h)
            .into_iter()
            .filter(|s| s.label.starts_with(LANES_NODE) || s.label.starts_with("Legend: "))
            .collect()
    };
    for look in [DARK, LIGHT] {
        let before = page(reply(80, 15), look);
        let after = page(reply(40, 35), look);
        let small = page(
            reply_of(
                vec![
                    run(900, 300, Limited, Some("CPU_ALL"), Some(GAMING)),
                    run(300, 1, Limited, Some("GPU"), Some(GAMING)),
                    run(1, 0, Limited, Some("MEM"), Some(GAMING)),
                ],
                Vec::new(),
            ),
            look,
        );
        assert_eq!(shares(&small)[2].1, "under\u{a0}1\u{a0}%");
        assert_eq!(
            shares(&before)
                .iter()
                .map(|(_, v)| percent(v))
                .collect::<Vec<_>>(),
            [80, 15, 5]
        );
        assert_eq!(
            shares(&after)
                .iter()
                .map(|(_, v)| percent(v))
                .collect::<Vec<_>>(),
            [40, 35, 25]
        );
        let a = lanes_shape(&before);
        assert!(a.len() >= 8, "{a:?}");
        let moved = common::shape::differences(&a, &lanes_shape(&after));
        assert!(moved.is_empty(), "{moved:?}");
        // The small share's range is longer, which its first line says; everything else keeps its place.
        let rows = |shape: Vec<common::shape::Shape>| -> Vec<common::shape::Shape> {
            let head = lanes_node("shares");
            shape.into_iter().filter(|s| s.label != head).collect()
        };
        let moved = common::shape::differences(&rows(a), &rows(lanes_shape(&small)));
        assert!(moved.is_empty(), "{moved:?}");
    }
}

/// F6 of the review of item 298, BC-766: the lanes item keeps its height as limiters enter or leave the range: the
/// legend keeps a row for each of the six shares it can list, so a range of two shares and one of six put the lanes
/// and the first chart under the item at the same place, with the legend beside the lanes and under them. Before,
/// each share was one row more and moved every chart below, which a range that follows live data can do at each
/// refresh. In both themes.
#[test]
fn the_lanes_item_keeps_its_height_whatever_the_number_of_shares_in_both_themes() {
    use LabelState::Limited;
    let limited = |runs: &[(i64, &str)]| {
        let mut to = 0;
        let mut out: Vec<TimelineRun> = runs
            .iter()
            .rev()
            .map(|(len, code)| {
                let run = run(to + len, to, Limited, Some(code), None);
                to += len;
                run
            })
            .collect();
        out.reverse();
        reply_of(out, Vec::new())
    };
    let two = limited(&[(50, "CPU_ALL"), (50, "GPU")]);
    let six = limited(&[
        (20, "CPU_ALL"),
        (20, "CPU_1T"),
        (20, "MEM"),
        (20, "COMMIT"),
        (20, "DISK"),
        (20, "GPU"),
    ]);
    for look in [DARK, LIGHT] {
        for width in [2400.0, 1280.0] {
            let place = |reply: &TimelineReply| {
                let mut h = page(reply.clone(), look);
                h.set_size(egui::vec2(width, 8000.0));
                h.run();
                h.run();
                (shares(&h).len(), plot(&h), history_plot_frames(&h)[0])
            };
            let ((two_rows, two_lanes, two_chart), (six_rows, six_lanes, six_chart)) =
                (place(&two), place(&six));
            assert_eq!((two_rows, six_rows), (2, 6), "{width}");
            assert!(
                (two_lanes.top() - six_lanes.top()).abs() < 0.5,
                "{width}: {two_lanes:?} {six_lanes:?}"
            );
            assert!(
                (two_chart.top() - six_chart.top()).abs() < 0.5,
                "{width}: the first chart at {} with two shares, {} with six",
                two_chart.top(),
                six_chart.top()
            );
        }
    }
}

/// SD8, BC-135: past six shares, the five largest and "Other (3)" for the rest, still adding up to 100. In both
/// themes.
#[test]
fn more_than_six_shares_end_with_an_other_share_in_both_themes() {
    use LabelState::{Limited, Unconstrained};
    let many = reply_of(
        vec![
            run(100, 60, Limited, Some("CPU_ALL"), None),
            run(60, 40, Limited, Some("CPU_1T"), None),
            run(40, 30, Limited, Some("MEM"), None),
            run(30, 20, Limited, Some("COMMIT"), None),
            run(20, 12, Limited, Some("DISK"), None),
            run(12, 6, Limited, Some("NET"), None),
            run(6, 2, Limited, Some("MEMBW"), None),
            run(2, 0, Unconstrained, None, None),
        ],
        Vec::new(),
    );
    for look in [DARK, LIGHT] {
        let h = page(many.clone(), look);
        let rows = shares(&h);
        assert_eq!(rows.len(), 6, "{rows:?}");
        let (name, value) = rows.last().expect("rows");
        assert_eq!((name.as_str(), percent(value)), ("Other (3)", 12));
        assert_eq!(rows.iter().map(|(_, v)| percent(v)).sum::<u32>(), 100);
    }
}

/// SD6: the pointer on the lanes moves the page's one cursor: the lanes name the second under it, the status line
/// reads it and every chart draws and names it; when the pointer leaves without a click no second is held. In both
/// themes.
#[test]
fn hovering_the_lanes_moves_the_page_cursor_on_every_chart_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, range) = page_on_span(look);
        let p = point(&h, 1, at(450), range);
        h.event(egui::Event::PointerMoved(p));
        h.run_steps(2);
        let time = profile(look).time(time_at(&h, p, range));
        assert_eq!(
            value_of(&h, "Measurements cursor"),
            format!("Cursor: {time}")
        );
        let lanes = h.get_by_label(LANES_NODE).value().unwrap_or_default();
        assert!(lanes.starts_with(&format!("{time}: Gaming")), "{lanes}");
        let charts = chart_values(&h);
        assert!(
            !charts.is_empty() && charts.iter().all(|v| *v == format!("cursor {time}")),
            "{charts:?}"
        );
        pointer_away(&mut h);
        assert_eq!(value_of(&h, "Measurements cursor"), NO_CURSOR);
    }
}

/// SD6: a click on a run of the Limited by lane holds its second: the status line keeps it once the pointer leaves,
/// and "What limited this?" opens Bottlenecks on it. In both themes.
#[test]
fn a_click_on_a_lane_holds_its_second_for_what_limited_this_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, range) = page_on_span(look);
        let p = point(&h, 1, at(270), range);
        let held = second_of(time_at(&h, p, range));
        click(&mut h, p);
        pointer_away(&mut h);
        let time = profile(look).time(held);
        assert_eq!(
            value_of(&h, "Measurements cursor"),
            format!("Cursor: {time}")
        );
        assert_eq!(h.state().history_span(), Some(range), "no zoom");
        h.get_by_label("What limited this?").click();
        h.run();
        assert_eq!(h.state().page, Page::Timeline);
        assert_eq!(value_of(&h, "Explain heading"), time);
    }
}

/// UIR-46, SD6: a click on a workload session in the Workload lane zooms to the session with a tenth of its length
/// either side. In both themes.
#[test]
fn a_click_on_a_session_zooms_to_it_with_a_margin_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, range) = page_on_span(look);
        let p = point(&h, 0, at(360), range);
        click(&mut h, p);
        let gaming = session(480, 240, GAMING);
        let expected = session_zoom(&gaming, Timestamp::from_micros(i64::MAX)).expect("a range");
        assert_eq!(expected, (at(504), at(216)));
        assert_eq!(h.state().history_span(), Some(expected));
    }
}

/// A feed that answers each Timeline request as the service does, with the runs and sessions of `reply` inside the
/// range asked and that range as the answer's, and counts the Explain requests; every other command goes to the
/// fixture's source.
struct AskedRangeFeed {
    inner: InlineFeed<TraceSource>,
    reply: TimelineReply,
    answers: Vec<Event>,
    explains: Arc<AtomicUsize>,
}

impl AskedRangeFeed {
    /// The feed over the fixture's source and `reply`.
    fn new(reply: TimelineReply) -> AskedRangeFeed {
        AskedRangeFeed {
            inner: InlineFeed::new(fixture_source()),
            reply,
            answers: Vec::new(),
            explains: Arc::default(),
        }
    }
}

impl Feed for AskedRangeFeed {
    fn send(&mut self, command: Command) {
        match command {
            Command::Timeline { request, query } => {
                let result = Ok(perfy_wire::timeline::TimelineNotRead {
                    reply: within(&self.reply, (query.from, query.to)),
                    not_read: Vec::new(),
                    not_read_left_out: 0,
                });
                self.answers.push(Event::Timeline { request, result });
            }
            other => {
                if matches!(other, Command::Explain { .. }) {
                    self.explains.fetch_add(1, Ordering::SeqCst);
                }
                self.inner.send(other);
            }
        }
    }

    fn poll(&mut self) -> Vec<Event> {
        let mut events = self.inner.poll();
        events.append(&mut self.answers);
        events
    }
}

/// The runs and sessions of `reply` inside `range`, cut to it, with `range` as the answer's range.
fn within(reply: &TimelineReply, (from, to): (Timestamp, Timestamp)) -> TimelineReply {
    let runs = reply
        .runs
        .iter()
        .filter(|r| r.to > from && r.from < to)
        .map(|r| {
            let (a, b) = (r.from.max(from), r.to.min(to));
            TimelineRun {
                from: a,
                to: b,
                seconds: u32::try_from(b.micros_since(a) / 1_000_000).expect("in range"),
                ..r.clone()
            }
        })
        .collect();
    let sessions = reply
        .sessions
        .iter()
        .filter(|s| s.end > from && s.start < to)
        .cloned()
        .collect();
    TimelineReply {
        from,
        to,
        runs,
        sessions,
        ..reply.clone()
    }
}

/// F4 of the review of item 298 and INT-3 of the review of its integration (BC-2925): a range that does not follow live
/// data is asked to its end. A session zoom ending 7 s after a 10-second mark, and one ending half a second after a
/// whole second (a session of 105 s, a margin of 10.5 s either side), get the runs of their last seconds, which the
/// lanes name; before, the request ended at the mark (on the track of item 298), then at the whole second before the
/// end (after the integration), and the lanes said "not recorded" for time that was recorded. With a feed that answers
/// the range asked, as the service does. In both themes.
#[test]
fn a_range_that_does_not_follow_is_asked_to_its_end_in_both_themes() {
    use LabelState::Limited;
    // Sessions of 100 s and 105 s whose zooms (a tenth of their length either side) end 7 s after a 10-second mark
    // and half a second after a whole second; the time pointed at, before the end of the zoom.
    let late = 100 + (end_s() + 3).rem_euclid(10);
    for (length, before_end) in [(100, 3_000_000), (105, 250_000)] {
        let early = late + length;
        let runs = reply_of(
            vec![run(early + 60, 0, Limited, Some("MEM"), Some(COMPILING))],
            vec![session(early, late, COMPILING)],
        );
        for look in [DARK, LIGHT] {
            let feed = AskedRangeFeed::new(runs.clone());
            let mut h = harness(app(Box::new(feed), look, None, None));
            h.run();
            open(&mut h, "Measurements");
            tall(&mut h);
            let range = show_custom(&mut h, 600);
            tall(&mut h);
            let on_session = point(&h, 0, at(late + 50), range);
            click(&mut h, on_session);
            let zoom = session_zoom(&session(early, late, COMPILING), at(0)).expect("a zoom");
            assert_eq!(h.state().history_span(), Some(zoom));
            let (mark, inside) = if length == 100 {
                (10_000_000, 7_000_000)
            } else {
                (1_000_000, 500_000)
            };
            assert_eq!(zoom.1.micros().rem_euclid(mark), inside);
            h.run();
            let p = point(
                &h,
                1,
                zoom.1.checked_add_micros(-before_end).expect("in range"),
                zoom,
            );
            if length == 105 {
                // The pointer is on the half second after the zoom's last whole second.
                let pointed = time_at(&h, p, zoom);
                assert!(
                    pointed < zoom.1 && second_of(pointed) == second_of(zoom.1),
                    "{pointed:?} is not in the zoom's last half second"
                );
            }
            h.event(egui::Event::PointerMoved(p));
            h.run_steps(2);
            let value = h.get_by_label(LANES_NODE).value().unwrap_or_default();
            assert!(
                value.contains(&resource("MEM")) && !value.contains("not recorded"),
                "{length} s: {value}"
            );
        }
    }
}

/// SD9: past 31 days the lanes cover the last 31 days of the range: the earlier part is hatched, says why on hover,
/// and a note under the lanes says so. In both themes.
#[test]
fn past_31_days_the_earlier_part_is_hatched_with_a_note_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = page(reply(), look);
        assert!(!has_value(&h, &lanes_node("note")));
        let range = show_custom(&mut h, 40 * 86_400);
        tall(&mut h);
        assert_eq!(value_of(&h, &lanes_node("note")), LANES_BEYOND_NOTE);
        let head = value_of(&h, &lanes_node("shares"));
        assert!(
            head.ends_with(" of activity in the last 31 days of the range:"),
            "{head}"
        );
        let p = point(&h, 1, at(35 * 86_400), range);
        h.event(egui::Event::PointerMoved(p));
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains(LANES_BEYOND_TEXT)
                .next()
                .is_some(),
            "the hover text of the hatched part"
        );
    }
}

/// INT-5 of the review of the integration of items 297 to 302 (BC-2969): on a range of 40 days, a click on the hatched
/// part, which Bottlenecks' lanes do not hold, holds its second for the readout only ("What limited this?" stays
/// disabled there) and selects nothing: once "Earlier" brings that second within the last 31 days, Bottlenecks still
/// shows the second selected before, and sends no Explain. Before, the click selected it on both pages, and Bottlenecks
/// explained it once its answer held it. With a feed that answers the range asked. In both themes.
#[test]
fn a_click_on_the_hatched_part_selects_nothing_in_both_themes() {
    for look in [DARK, LIGHT] {
        let feed = AskedRangeFeed::new(reply());
        let explains = Arc::clone(&feed.explains);
        let mut h = harness(app(Box::new(feed), look, None, None));
        h.run();
        open(&mut h, "Measurements");
        tall(&mut h);
        let range = show_custom(&mut h, 40 * 86_400);
        tall(&mut h);
        // A second of the last 31 days, selected on both pages and explained by Bottlenecks.
        let shown = point(&h, 1, at(10 * 86_400), range);
        click(&mut h, shown);
        open(&mut h, "Bottlenecks");
        h.run();
        let heading = value_of(&h, "Explain heading");
        let sent = explains.load(Ordering::SeqCst);
        assert_eq!(sent, 1, "the second selected is explained");
        open(&mut h, "Measurements");
        tall(&mut h);
        // A second of the hatched part: the readout holds it, and "What limited this?" stays disabled.
        let hatched = point(&h, 1, at(35 * 86_400), range);
        let held = second_of(time_at(&h, hatched, range));
        click(&mut h, hatched);
        pointer_away(&mut h);
        assert_eq!(
            value_of(&h, "Measurements cursor"),
            format!("Cursor: {}", profile(look).date_time(held))
        );
        assert!(h.get_by_label(WHAT_LIMITED).accesskit_node().is_disabled());
        // The range 20 days earlier: the second clicked is within its last 31 days.
        h.get_by_label("Earlier").click();
        h.run();
        open(&mut h, "Bottlenecks");
        h.run();
        assert_eq!(value_of(&h, "Explain heading"), heading);
        assert_eq!(explains.load(Ordering::SeqCst), sent, "no Explain sent");
    }
}

/// A feed over the fixture's source and [`reply`] whose answers wait while its gate is closed (the commands wait in
/// the session's queue, as they do while the service serves a long request), and which counts the Timeline requests
/// it is sent.
struct GatedFeed {
    inner: InlineFeed<TraceSource>,
    open: Arc<AtomicBool>,
    timelines: Arc<AtomicUsize>,
}

impl Feed for GatedFeed {
    fn send(&mut self, command: Command) {
        if matches!(command, Command::Timeline { .. }) {
            self.timelines.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.send(command);
    }

    fn poll(&mut self) -> Vec<Event> {
        if self.open.load(Ordering::SeqCst) {
            self.inner.poll()
        } else {
            Vec::new()
        }
    }
}

/// The gate of a [`GatedFeed`] and the count of the Timeline requests it was sent.
struct Gate {
    open: Arc<AtomicBool>,
    timelines: Arc<AtomicUsize>,
}

impl Gate {
    /// Holds the answers until [`Gate::release`].
    fn hold(&self) {
        self.open.store(false, Ordering::SeqCst);
    }

    fn release(&self) {
        self.open.store(true, Ordering::SeqCst);
    }

    /// The Timeline requests sent so far.
    fn timelines(&self) -> usize {
        self.timelines.load(Ordering::SeqCst)
    }
}

/// Measurements over a [`GatedFeed`] with the clock `clock`, in a tall window, and its gate.
fn gated_page(look: Look, clock: Arc<ManualClock>) -> (Harness<'static, App>, Gate) {
    let gate = Gate {
        open: Arc::new(AtomicBool::new(true)),
        timelines: Arc::default(),
    };
    let feed = GatedFeed {
        inner: InlineFeed::new(fixture_source().with_timeline(reply())),
        open: Arc::clone(&gate.open),
        timelines: Arc::clone(&gate.timelines),
    };
    let app = App::new(perfy::ui::app::AppConfig {
        feed: Box::new(feed),
        clock: clock as Arc<dyn perfy_model::time::Clock>,
        zone: zone(),
        prefs_store: None,
        prefs: perfy::ui::prefs::Prefs {
            theme: look.theme,
            number_style: look.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let mut h = harness(app);
    h.run();
    open(&mut h, "Measurements");
    tall(&mut h);
    (h, gate)
}

/// The point of the Limited by lane at `x`.
fn on_limited_by(h: &Harness<'static, App>, x: f32) -> egui::Pos2 {
    let r = plot(h);
    egui::pos2(
        x,
        r.top() + perfy::ui::lanes::AXIS + perfy::ui::lanes::ROW * 1.5,
    )
}

/// Whether a node's label (a tooltip's text) contains `text`.
fn shows(h: &Harness<'static, App>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

/// INT-2 of the review of the integration of items 297 to 302 (BC-2993): "15 min" chosen while the charts still show
/// the hour they answered (the answers held) hatches no part of the lanes: no 31-day note, the legend counts "the
/// range shown", the first chart keeps its place, and the part of the hour before the 15 minutes asked waits for the
/// service's answer. Before, every part before the new range's start was hatched as before the last 31 days of the
/// range, with the note moving every chart down by one line, until the charts answered. In both themes.
#[test]
fn a_shorter_range_hatches_nothing_while_the_charts_answer_in_both_themes() {
    for look in [DARK, LIGHT] {
        let clock = Arc::new(ManualClock::new(last_tick(&trace())));
        let (mut h, gate) = gated_page(look, Arc::clone(&clock));
        h.get_by_label("1 h").click();
        h.run();
        h.run();
        assert!(h.state().history_answered(), "answered at 1 h");
        let top = history_plot_frames(&h)[0].top();
        // 20 s later (the hour is asked again only after a minute), so that the 15 minutes are not those the page
        // opened on, which the window's Timeline cache holds.
        clock.advance_micros(20_000_000);
        h.run();
        let sent = gate.timelines();
        gate.hold();
        h.get_by_label("15 min").click();
        h.run_steps(5);
        assert!(!h.state().history_answered(), "the charts' answers wait");
        assert_eq!(gate.timelines(), sent + 1, "the 15 minutes are asked");
        assert!(!has_value(&h, &lanes_node("note")));
        let head = value_of(&h, &lanes_node("shares"));
        assert!(head.contains(" in the range shown"), "{head}");
        assert_eq!(history_plot_frames(&h)[0].top(), top);
        // Half an hour before the end of the hour shown, before the 15 minutes asked.
        let middle = on_limited_by(&h, plot(&h).center().x);
        h.event(egui::Event::PointerMoved(middle));
        h.run_steps(60);
        assert!(
            shows(&h, LANES_PENDING_TEXT) && !shows(&h, LANES_BEYOND_TEXT),
            "the hover text of the part not asked"
        );
        gate.release();
        h.run();
        assert!(h.state().history_answered());
    }
}

/// INT-4 of the review of the integration of items 297 to 302 (BC-2925): on the Overview at 6 h, which follows live
/// data, the lanes' runs are asked again at the charts' live interval, 6 min: twice in 15 minutes of the clock moved
/// in 30-s steps. Between two requests, the end after the latest answer says that it is not asked yet and how often
/// the lanes are updated; while a request is in flight, that the service's answer is awaited. Before, the end said
/// "Waiting for the service's answer" for up to 6 min with nothing asked. In both themes.
#[test]
fn the_end_of_a_followed_range_says_when_the_lanes_are_asked_again_in_both_themes() {
    for look in [DARK, LIGHT] {
        let clock = Arc::new(ManualClock::new(last_tick(&trace())));
        let (mut h, gate) = gated_page(look, Arc::clone(&clock));
        h.get_by_label("6 h").click();
        h.run();
        h.run();
        assert!(h.query_by_label(LANES_NODE).is_some(), "the lanes drawn");
        let before = gate.timelines();
        let not_asked = format!("{LANES_NOT_ASKED_TEXT} {}", profile(look).duration(360.0));
        // The time 2 points before the right end of the plot, on the Limited by lane.
        let hover_end = |h: &mut Harness<'static, App>| {
            let p = on_limited_by(h, plot(h).right() - 2.0);
            h.event(egui::Event::PointerMoved(p));
            h.run_steps(60);
        };
        for step in 1..=30 {
            if step == 13 {
                // 6 min 30 s after the first request, the next is due: its answer waits.
                gate.hold();
            }
            clock.advance_micros(30_000_000);
            h.run_steps(4);
            if step == 12 {
                hover_end(&mut h);
                assert!(
                    shows(&h, &not_asked) && !shows(&h, LANES_PENDING_TEXT),
                    "6 min after the first request: not asked yet"
                );
            }
            if step == 13 {
                hover_end(&mut h);
                assert!(
                    shows(&h, LANES_PENDING_TEXT) && !shows(&h, LANES_NOT_ASKED_TEXT),
                    "a request in flight"
                );
                gate.release();
                h.run_steps(4);
            }
        }
        assert_eq!(
            gate.timelines() - before,
            2,
            "asked again 6 min 30 s and 12 min 30 s after the first request"
        );
    }
}

/// A part hook that makes the lanes item panic.
fn lanes_panic(_: &mut App, part: Part) {
    if part == Part::HistoryLanes {
        panic!("the lanes broke at {}", f64::NAN);
    }
}

/// The line of the panic of [`lanes_panic_at_a_profile_path`], which it stores before it panics.
static LANES_PANIC_LINE: AtomicU32 = AtomicU32::new(0);

/// A part hook that makes the lanes item panic with a message that holds a file in a user profile folder.
fn lanes_panic_at_a_profile_path(_: &mut App, part: Part) {
    if part == Part::HistoryLanes {
        LANES_PANIC_LINE.store(line!() + 1, Ordering::SeqCst);
        panic!(r"cannot draw C:\Users\Someone\AppData\Local\Perfy\lanes.bin");
    }
}

/// Item 580 (BC-3597): the notice of a part of a page has the technical detail of a page's notice: the panic's
/// message with the user profile folder redacted, then the place of the panic from its crate's folder, with no folder
/// of the build account before it. With the window's panic hook installed as `ui::run` installs it. In both themes.
#[test]
fn a_failing_lanes_item_names_its_place_and_redacts_a_profile_folder_in_both_themes() {
    perfy::ui::start::record_panics();
    for look in [DARK, LIGHT] {
        let mut h = page(reply(), look);
        h.state_mut().set_part_hook(lanes_panic_at_a_profile_path);
        h.run();
        let notice = value_of(&h, PART_NOTICE).replace('/', "\\");
        let line = LANES_PANIC_LINE.load(Ordering::SeqCst);
        assert!(
            notice.ends_with(&format!(
                r"Technical detail: cannot draw %USERPROFILE%\AppData\Local\Perfy\lanes.bin (at crates\perfy\tests\ui_history_lanes.rs:{line})"
            )),
            "{notice}"
        );
    }
}

/// AGENTS.md section 15, item 298: a panic in the lanes item is caught at its own boundary: a notice in its place
/// says that the charts keep working, the page itself has no fault, every chart draws, and the header outside the
/// boundary still removes the item. In both themes.
#[test]
fn a_failing_lanes_item_shows_a_notice_while_the_charts_keep_drawing_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = page(reply(), look);
        h.state_mut().set_part_hook(lanes_panic);
        h.run();
        let notice = value_of(&h, PART_NOTICE);
        assert!(
            notice.contains("Bottlenecks lanes could not be drawn.")
                && notice.contains("The charts keep working.")
                && notice.contains("the lanes broke"),
            "{notice}"
        );
        assert!(
            h.state()
                .part_fault(Page::History, Part::HistoryLanes)
                .is_some()
        );
        assert!(h.state().page_fault(Page::History).is_none());
        assert_eq!(h.state().faults_on(Page::History).len(), 1);
        assert!(h.query_by_label(LANES_NODE).is_none());
        assert!(history_plot_frames(&h).len() >= 2, "the charts draw");
        h.get_by_label("Remove lanes").click();
        h.run();
        assert!(!has_value(&h, PART_NOTICE));
        assert!(!history_plot_frames(&h).is_empty());
    }
}

/// AGENTS.md section 15: a service without the Timeline gives a line in the item's place, and the charts draw. In
/// both themes.
#[test]
fn an_error_answer_is_a_line_in_place_of_the_lanes_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        open(&mut h, "Measurements");
        tall(&mut h);
        let state = value_of(&h, &lanes_node("state"));
        assert!(state.starts_with("Not available: "), "{state}");
        assert!(h.query_by_label(LANES_NODE).is_none());
        assert!(!history_plot_frames(&h).is_empty());
        assert!(h.state().faults_on(Page::History).is_empty());
    }
}

/// An answer without runs draws empty lanes, and the legend says that no second counts. In both themes.
#[test]
fn an_answer_without_runs_says_that_no_second_counts_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = page(reply_of(Vec::new(), Vec::new()), look);
        assert!(h.query_by_label(LANES_NODE).is_some());
        assert_eq!(
            value_of(&h, &lanes_node("shares")),
            "Limited by: no second with work in the range shown"
        );
        assert!(shares(&h).is_empty());
    }
}

/// AGENTS.md section 15: hostile answers (runs, sessions and ranges at any time, absurd numbers and names) never
/// break the lanes item or the page, in the narrowest window and in both themes.
#[test]
fn hostile_answers_keep_the_lanes_and_the_charts_drawing() {
    perfy_testkit::check("lanes-hostile", 6, |rng, case| {
        let look = if rng.chance(0.5) { DARK } else { LIGHT };
        let mut h = page(common::hostile::timeline(rng), look);
        h.set_size(egui::vec2(640.0, 8000.0));
        h.run();
        let p = plot_point(&h);
        if let Some(p) = p {
            click(&mut h, p);
        }
        let faults: Vec<String> = h
            .state()
            .faults_on(Page::History)
            .iter()
            .map(|(_, f)| f.message.clone())
            .collect();
        if !faults.is_empty() {
            return Err(format!("case {case}: {faults:?}"));
        }
        if history_plot_frames(&h).is_empty() {
            return Err(format!("case {case}: no chart"));
        }
        Ok(())
    });
}

/// The middle of the lanes' plot, if it is drawn.
fn plot_point(h: &Harness<'static, App>) -> Option<egui::Pos2> {
    h.query_by_label(LANES_NODE).map(|n| n.rect().center())
}

/// The narrowest window: the lanes, their names and their legend stay within it. In both themes.
#[test]
fn the_lanes_fit_the_narrowest_window_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = page(reply(), look);
        h.set_size(egui::vec2(640.0, 8000.0));
        h.run();
        h.run();
        let parts: Vec<(String, egui::Rect)> = h
            .query_all_by_label_contains(LANES_NODE)
            .filter_map(|n| Some((n.accesskit_node().label()?, n.rect())))
            .collect();
        assert!(parts.len() >= 7, "{parts:?}");
        for (name, r) in parts {
            assert!(r.right() <= 640.0 + 0.5 && r.left() >= 0.0, "{name}: {r:?}");
        }
    }
}

/// Item 298: the lanes item is collapsed to its title and cursor row, expanded, and moved like a chart: at the top
/// it cannot move up; moved down it stands under chart 1 and the charts are custom. In both themes.
#[test]
fn the_lanes_are_collapsed_and_moved_like_a_chart_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = page(reply(), look);
        h.get_by_label("Lanes menu").click();
        h.run();
        assert!(
            h.get_by_label("Move lanes up")
                .accesskit_node()
                .is_disabled()
        );
        h.get_by_label("Collapse lanes").click();
        h.run();
        assert!(h.query_by_label(LANES_NODE).is_none());
        let row = value_of(&h, &lanes_node("cursor row"));
        assert!(row.starts_with("Last "), "{row}");
        h.get_by_label("Lanes menu").click();
        h.run();
        h.get_by_label("Expand lanes").click();
        h.run();
        assert!(h.query_by_label(LANES_NODE).is_some());
        h.get_by_label("Lanes menu").click();
        h.run();
        h.get_by_label("Move lanes down").click();
        h.run();
        h.run();
        let lanes = plot(&h);
        let first = history_plot_frames(&h)[0];
        assert!(lanes.top() > first.bottom(), "{lanes:?} {first:?}");
        assert_eq!(value_of(&h, "Measurements view"), "Custom charts");
    }
}

/// Item 298: removed, the lanes item is added again from the series picker's first entry, at the top of the page;
/// while the page has it, the entry is checked and greyed. In both themes.
#[test]
fn the_lanes_are_added_from_the_picker_in_both_themes() {
    use egui::accesskit::Role;
    for look in [DARK, LIGHT] {
        let mut h = page(reply(), look);
        h.get_by_label("Remove lanes").click();
        h.run();
        assert!(h.query_by_label(LANES_NODE).is_none());
        h.get_by_label("Add series").click();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, LANES_PICKER_NAME)
            .click();
        h.run();
        h.get_by_label("Add 1 series").click();
        h.run();
        h.run();
        let lanes = plot(&h);
        assert!(lanes.bottom() < history_plot_frames(&h)[0].top());
        h.get_by_label("Add series").click();
        h.run();
        let name = format!("{LANES_PICKER_NAME}, on the page");
        let shown = h.get_by_role_and_label(Role::CheckBox, &name);
        assert!(shown.accesskit_node().is_disabled());
    }
}

/// Item 298: the lanes item gets its runs in any view, not only on the Overview and "What limited my machine?" (the
/// item's request is made while the page has it, `limiters::request`, and its answer read through the page's
/// accessors): added to "Is it running hot?", it draws its lanes and its legend. In both themes.
#[test]
fn the_lanes_get_their_runs_in_any_view_in_both_themes() {
    use egui::accesskit::Role;
    for look in [DARK, LIGHT] {
        let mut h = page(reply(), look);
        h.get_by_role_and_label(Role::RadioButton, "Is it running hot?")
            .click();
        h.run();
        tall(&mut h);
        assert!(h.query_by_label("Remove lanes").is_none(), "no lanes item");
        h.get_by_label("Add series").click();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, LANES_PICKER_NAME)
            .click();
        h.run();
        h.get_by_label("Add 1 series").click();
        h.run();
        h.run();
        assert!(h.query_by_label(LANES_NODE).is_some(), "the lanes drawn");
        assert_eq!(shares(&h).len(), 6, "{:?}", shares(&h));
    }
}

/// The text of the preferences file at `path`.
fn stored(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).expect("preferences written")
}

/// A harness on the fixture and [`reply`] with its preferences at `path`, on the page they name.
fn stored_window(path: &std::path::Path, look: Look) -> Harness<'static, App> {
    let feed = Box::new(InlineFeed::new(fixture_source().with_timeline(reply())));
    let mut h = harness(app(feed, look, Some(PrefsStore::at(path)), None));
    h.run();
    h
}

/// A harness on the fixture and [`reply`] with its preferences at `path`, on Measurements.
fn stored_page(path: &std::path::Path, look: Look) -> Harness<'static, App> {
    let mut h = stored_window(path, look);
    open(&mut h, "Measurements");
    tall(&mut h);
    h
}

/// Rewrites the preferences file at `path` as a version before the lanes item wrote it: without the `layout` key.
fn as_earlier(path: &std::path::Path) {
    let former = stored(path).replace("layout = 2\n", "");
    assert!(!former.contains("layout"), "{former}");
    std::fs::write(path, &former).expect("an earlier file");
}

/// Item 298: the lanes item is stored with the charts in its place, as one reserved key, with the form of the list
/// (`layout = 2`); the next session shows it there; an earlier version, which resolves the stored charts by series key
/// (`resolve_charts`), drops it as a chart whose series are gone, and the file reads without a note. In both themes.
#[test]
fn the_lanes_are_stored_in_their_place_and_an_earlier_version_drops_them_in_both_themes() {
    use perfy::ui::app::{resolve_charts, resolve_layout};
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("history-lanes");
        let path = dir.0.join("Perfy").join("ui.toml");
        let mut h = stored_page(&path, look);
        let charts = h.query_all_by_label_contains("Remove chart").count();
        h.get_by_label("Lanes menu").click();
        h.run();
        h.get_by_label("Move lanes down").click();
        h.run();
        h.state_mut().save_view();
        let text = stored(&path);
        assert!(
            text.contains("layout = 2\n")
                && text.contains("chart_1 = [\"timeline.lanes window timeline\"]\n"),
            "{text}"
        );
        let (_, view, note) = PrefsStore::at(&path).load();
        assert_eq!(note, None);
        let list = view.history.charts.expect("charts stored");
        let trace = fixture_trace();
        let keys = || trace.header.series.iter().map(|s| (s.id, &s.desc.key));
        assert_eq!(resolve_charts(&list, keys()).len(), charts, "dropped");
        let layout = resolve_layout(&list, keys());
        assert!(layout[1].is_lanes(), "{layout:?}");
        let h = stored_page(&path, look);
        let lanes = plot(&h);
        let frames = history_plot_frames(&h);
        assert!(lanes.top() > frames[0].bottom() && lanes.bottom() < frames[1].top());
    }
}

/// Item 298's migration: a chart list stored before the lanes item (no `layout` key) that equals the former Overview
/// gets the lanes item once at its top; removed, it does not come back; another stored list stays without it. In
/// both themes.
#[test]
fn a_stored_former_overview_gets_the_lanes_once_in_both_themes() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("history-lanes-migration");
        let path = dir.0.join("Perfy").join("ui.toml");
        // The former Overview as an earlier version stored it: the charts without the lanes item, no `layout` key.
        let mut h = stored_page(&path, look);
        h.get_by_label("Remove lanes").click();
        h.run();
        h.state_mut().save_view();
        as_earlier(&path);
        let mut h = stored_page(&path, look);
        assert!(
            h.query_by_label(LANES_NODE).is_some(),
            "the lanes item, once"
        );
        assert!(plot(&h).bottom() < history_plot_frames(&h)[0].top());
        assert!(!has_value(&h, "Measurements view"), "the Overview");
        h.get_by_label("Remove lanes").click();
        h.run();
        h.state_mut().save_view();
        assert!(stored(&path).contains("layout = 2\n"));
        let h = stored_page(&path, look);
        assert!(h.query_by_label(LANES_NODE).is_none(), "not again");
        // Another list stored by an earlier version stays as it is.
        let mut h = stored_page(&path, look);
        h.get_by_label("Remove chart 1").click();
        h.run();
        h.state_mut().save_view();
        as_earlier(&path);
        let mut h = stored_page(&path, look);
        assert!(h.query_by_label(LANES_NODE).is_none(), "another list stays");
        // BC-2971: saved while the offer waits for the model to judge the list (the clock of these harnesses stands
        // still in the first seconds of the connection), the list keeps its earlier form, so that the offer is made
        // again; written as the new form, it would never be offered again.
        h.state_mut().save_view();
        let text = stored(&path);
        assert!(!text.contains("layout"), "{text}");
    }
}

/// Item 298's migration, BC-2971: a former Overview stored without the `layout` key gets the lanes item in a session
/// that never shows Measurements, so the next session opens Measurements on the lanes at the top of the Overview.
/// Before, only Measurements settled the offer: a session on Now saved the list with `layout = 2` and without the
/// item, which then never came, and the untouched Overview read "Custom charts". In both themes.
#[test]
fn a_former_overview_gets_the_lanes_in_a_session_that_stays_on_now_in_both_themes() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("history-lanes-now");
        let path = dir.0.join("Perfy").join("ui.toml");
        // The former Overview as an earlier version stored it, the window closed on Now.
        let mut h = stored_page(&path, look);
        h.get_by_label("Remove lanes").click();
        h.run();
        h.state_mut().page = Page::Now;
        h.run();
        h.state_mut().save_view();
        as_earlier(&path);
        // A session on Now only.
        let mut h = stored_window(&path, look);
        assert_eq!(h.state().page, Page::Now);
        h.state_mut().save_view();
        let text = stored(&path);
        assert!(
            text.contains("layout = 2\n")
                && text.contains("chart_0 = [\"timeline.lanes window timeline\"]\n"),
            "{text}"
        );
        // The next session opens Measurements.
        let h = stored_page(&path, look);
        assert!(h.query_by_label(LANES_NODE).is_some(), "the lanes item");
        assert!(plot(&h).bottom() < history_plot_frames(&h)[0].top());
        assert!(!has_value(&h, "Measurements view"), "the Overview");
    }
}

/// A feed that counts the History requests it forwards, by kind: `QuerySeries`, `QuerySeriesMeans` and `Timeline`.
struct CountingFeed {
    inner: InlineFeed<TraceSource>,
    sent: Arc<Mutex<Vec<&'static str>>>,
}

impl Feed for CountingFeed {
    fn send(&mut self, command: Command) {
        let kind = match &command {
            Command::Query { .. } => Some("QuerySeries"),
            Command::QueryMeans { .. } => Some("QuerySeriesMeans"),
            Command::Timeline { .. } => Some("Timeline"),
            _ => None,
        };
        if let Some(kind) = kind {
            self.sent.lock().expect("lock").push(kind);
        }
        self.inner.send(command);
    }

    fn poll(&mut self) -> Vec<Event> {
        self.inner.poll()
    }
}

/// DEC-214 step 10: a range change of the Overview sends one `QuerySeries` per chart of series (7 on the fixture),
/// one `QuerySeriesMeans` for the page's gaps (item 296) and one `Timeline` for the lanes: 9 requests. The Timeline is
/// asked once per range, not at every frame.
#[test]
fn a_range_change_sends_one_query_per_chart_and_one_timeline() {
    let sent: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    let feed = CountingFeed {
        inner: InlineFeed::new(fixture_source().with_timeline(reply())),
        sent: Arc::clone(&sent),
    };
    let mut h = harness(app(Box::new(feed), DARK, None, None));
    h.run();
    open(&mut h, "Measurements");
    tall(&mut h);
    let charts = h.query_all_by_label_contains("Remove chart").count();
    assert_eq!(charts, 7);
    sent.lock().expect("lock").clear();
    h.get_by_label("6 h").click();
    h.run();
    h.run();
    let kinds = sent.lock().expect("lock").clone();
    let count = |kind: &str| kinds.iter().filter(|k| **k == kind).count();
    assert_eq!(
        (
            count("QuerySeries"),
            count("QuerySeriesMeans"),
            count("Timeline")
        ),
        (charts, 1, 1),
        "{kinds:?}"
    );
    assert_eq!(kinds.len(), 9);
    // The page draws on: no request more while the range stays.
    sent.lock().expect("lock").clear();
    h.run_steps(10);
    assert!(sent.lock().expect("lock").is_empty());
}

/// The fixture stretched to `seconds` of data ending at its last tick: each group's recorded frames repeat, cycling,
/// at the group's period (1 s for most series), so that every series has a sample every period.
fn stretched(seconds: i64) -> perfy_replay::trace::Trace {
    use perfy_model::frame::GroupFrame;
    let trace = fixture_trace();
    let mut frames: Vec<GroupFrame> = Vec::new();
    for group in &trace.header.groups {
        let period = group.grid.period_micros();
        let recorded: Vec<&GroupFrame> = trace
            .frames
            .iter()
            .filter(|f| f.group == group.id)
            .collect();
        let Some(last) = recorded.last() else {
            continue;
        };
        let count = seconds * 1_000_000 / period;
        for k in 0..count {
            let tick = last
                .tick
                .checked_add_micros(-(count - 1 - k) * period)
                .expect("in range");
            let source = recorded[usize::try_from(k).expect("small") % recorded.len()];
            frames.push(GroupFrame {
                group: group.id,
                tick,
                samples: source.samples.clone(),
            });
        }
    }
    frames.sort_by_key(|f| (f.tick, f.group));
    perfy_replay::trace::Trace {
        header: trace.header,
        frames,
        processes: Vec::new(),
    }
}

/// The worst Timeline answer for 6 hours: the wire's most runs (4 096) of 5 s each, states, limiters and workloads
/// changing at every run so that no two runs merge, and a session every 15 minutes.
fn six_hours_of_runs() -> TimelineReply {
    use LabelState::{Capped, Idle, Limited, Unconstrained};
    let states = [
        (Limited, Some("CPU_ALL")),
        (Limited, Some("GPU")),
        (Unconstrained, None),
        (Limited, Some("MEM")),
        (Capped, None),
        (Idle, None),
        (Limited, Some("CPU_1T")),
    ];
    let workloads = [Some(GAMING), Some(COMPILING), None];
    let runs = (0..perfy_wire::timeline::MAX_RUNS)
        .map(|i| {
            let from = 20_480 - 5 * i as i64;
            let (state, limiter) = states[i % states.len()];
            run(
                from,
                from - 5,
                state,
                limiter,
                workloads[i % workloads.len()],
            )
        })
        .collect();
    let sessions = (0..24)
        .map(|i| {
            let from = 21_600 - 900 * i;
            session(
                from,
                from - 600,
                if i % 2 == 0 { GAMING } else { COMPILING },
            )
        })
        .collect();
    TimelineReply {
        from: at(21_600),
        ..reply_of(runs, sessions)
    }
}

/// The frame times of one harness: drawn and tessellated, the vertices of its last frame.
struct Times {
    times: Vec<std::time::Duration>,
    vertices: usize,
}

impl Times {
    /// The shortest and the median frame time.
    fn summary(&mut self) -> (std::time::Duration, std::time::Duration) {
        self.times.sort_unstable();
        let min = self.times.first().copied().unwrap_or_default();
        let median = self
            .times
            .get(self.times.len() / 2)
            .copied()
            .unwrap_or_default();
        (min, median)
    }
}

/// `frames` frames of each of `hs`, drawn and tessellated, the harnesses stepped in turn so that a build running
/// beside the test slows them alike.
fn frame_times(hs: &mut [Harness<'static, App>], frames: usize) -> Vec<Times> {
    let mut out: Vec<Times> = hs
        .iter_mut()
        .map(|h| {
            h.step();
            Times {
                times: Vec::with_capacity(frames),
                vertices: 0,
            }
        })
        .collect();
    for _ in 0..frames {
        for (h, t) in hs.iter_mut().zip(out.iter_mut()) {
            let start = std::time::Instant::now();
            h.step();
            let output = h.output();
            let meshes = h
                .ctx
                .tessellate(output.shapes.clone(), output.pixels_per_point);
            t.times.push(start.elapsed());
            t.vertices = meshes
                .iter()
                .map(|m| match &m.primitive {
                    egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                    egui::epaint::Primitive::Callback(_) => 0,
                })
                .sum::<usize>();
        }
    }
    out
}

/// Measurements at 6 h over `trace` and `runs` in a window of `size` points at 150 %, answered; without the lanes
/// item when `lanes` is false.
fn six_hours(
    trace: &perfy_replay::trace::Trace,
    runs: &TimelineReply,
    size: egui::Vec2,
    lanes: bool,
) -> Harness<'static, App> {
    let source = TraceSource::new(trace.clone()).with_timeline(runs.clone());
    let app = app(Box::new(InlineFeed::new(source)), DARK, None, None);
    let mut h = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(1.5)
        .with_os(egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(64)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
    h.run();
    open(&mut h, "Measurements");
    h.get_by_label("6 h").click();
    for _ in 0..20 {
        h.run();
        if h.state().history_answered() && h.query_by_label(LANES_NODE).is_some() {
            break;
        }
    }
    assert!(h.state().history_answered() && h.query_by_label(LANES_NODE).is_some());
    if !lanes {
        h.get_by_label("Remove lanes").click_accesskit();
        h.run();
    }
    h
}

/// DEC-214 step 10, what the lanes cost per frame: the Overview at 6 h with the lanes item and the default charts over
/// 1 s data (the fixture stretched to 6 h 10 min, 4 096 runs of 5 s in the lanes), drawn and tessellated per frame. In
/// the window of the review's captures (3 840 x 2 054 pixels at 150 %): with the pointer away, with it on the lanes
/// (the cursor on every chart, the hover text) and without the lanes item; in a window tall enough for the whole page,
/// with and without the lanes item, for what the lanes add. The harnesses are stepped in turn, and each prints its
/// shortest and median frame time. These are no acceptance of step 10's budget (4 ms per frame proposed), which is
/// measured on the live window on an idle PC (ui.md §3.2, "Frame time"). Fails only above 1 s (a hang), so that a
/// loaded machine does not fail it, as the CPU chart's budget test does (`history::cpu`).
#[test]
fn slow_the_overview_at_6_h_reports_its_frame_times_with_and_without_the_lanes() {
    let trace = stretched(6 * 3_600 + 600);
    let runs = six_hours_of_runs();
    let window = egui::vec2(2560.0, 1369.0);
    let whole = egui::vec2(2560.0, 6000.0);
    let mut hs = vec![
        six_hours(&trace, &runs, window, true),
        six_hours(&trace, &runs, window, true),
        six_hours(&trace, &runs, window, false),
        six_hours(&trace, &runs, whole, true),
        six_hours(&trace, &runs, whole, false),
    ];
    if let Some(h) = hs.get_mut(1) {
        let lanes = plot(h);
        let on = egui::pos2(
            lanes.center().x,
            lanes.top() + perfy::ui::lanes::AXIS + perfy::ui::lanes::ROW * 1.5,
        );
        h.event(egui::Event::PointerMoved(on));
        h.run_steps(2);
    }
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let names = [
        "review window, the lanes, pointer away",
        "review window, the lanes, pointer on them",
        "review window, no lanes",
        "whole page, the lanes",
        "whole page, no lanes",
    ];
    for (name, mut t) in names.into_iter().zip(frame_times(&mut hs, 100)) {
        let (min, median) = t.summary();
        eprintln!(
            "Measurements Overview at 6 h, {name}: {:.2} ms per frame at least, {:.2} ms median of 100 (draw and \
             tessellation, {build} build), {} vertices",
            min.as_secs_f64() * 1e3,
            median.as_secs_f64() * 1e3,
            t.vertices
        );
        assert!(
            median < std::time::Duration::from_secs(1),
            "{name}: {median:?}"
        );
    }
}

/// Item 531: Measurements over the fixture, [`reply`] and a not-read span over its 20 s without a run (200 to 180 s
/// before the end), showing the 10 minutes before the minute of the trace's end, and that range.
fn page_not_read(look: Look) -> (Harness<'static, App>, (Timestamp, Timestamp)) {
    let source = fixture_source().with_timeline(reply()).with_not_read(vec![
        perfy_wire::timeline::NotReadSpan {
            from: at(200),
            to: at(180),
            cause: perfy_wire::timeline::NotReadCause::Undecodable,
        },
    ]);
    let mut h = source_harness(source, look);
    open(&mut h, "Measurements");
    tall(&mut h);
    let range = show_custom(&mut h, 600);
    tall(&mut h);
    (h, range)
}

/// Item 531 (BC-132): on the Not recorded lane of Measurements, a second whose stored labels were not read is worded
/// "Not read", in the hover and in the lanes' cursor text, not as a gap. In both themes.
#[test]
fn a_second_not_read_is_worded_not_read_on_the_lanes_in_both_themes() {
    for look in [DARK, LIGHT] {
        let (mut h, range) = page_not_read(look);
        let p = point(&h, 2, at(190), range);
        h.event(egui::Event::PointerMoved(p));
        h.run_steps(60);
        let p_ = profile(look);
        let line = format!(
            "Not read: the stored labels of this block do not decode \u{b7} {}\u{2013}{} (20\u{a0}s)",
            p_.time(at(200)),
            p_.time(at(181))
        );
        assert!(shows(&h, &line), "the hover: {line}");
        let lanes = h.get_by_label(LANES_NODE).value().unwrap_or_default();
        assert!(lanes.ends_with(&line), "{lanes}");
        assert!(!shows(&h, "Not recorded: no data"), "no gap line");
        pointer_away(&mut h);
    }
}

/// Item 531 (AGENTS.md section 15): hostile not-read spans over the lanes' range never stop the lanes or the charts.
#[test]
fn hostile_not_read_spans_keep_the_lanes_and_the_charts_drawing() {
    perfy_testkit::check("lanes-hostile-not-read", 6, |rng, case| {
        let look = if rng.chance(0.5) { DARK } else { LIGHT };
        let source = fixture_source()
            .with_timeline(reply())
            .with_not_read(common::hostile::not_read(rng, Some((at(900), at(0)))));
        let mut h = source_harness(source, look);
        open(&mut h, "Measurements");
        h.set_size(egui::vec2(640.0, 8000.0));
        h.run();
        if let Some(p) = plot_point(&h) {
            click(&mut h, p);
        }
        let faults: Vec<String> = h
            .state()
            .faults_on(Page::History)
            .iter()
            .map(|(_, f)| f.message.clone())
            .collect();
        if !faults.is_empty() {
            return Err(format!("case {case}: {faults:?}"));
        }
        if history_plot_frames(&h).is_empty() {
            return Err(format!("case {case}: no chart"));
        }
        Ok(())
    });
}

/// Item 593 (BC-1056, BC-3644): Measurements' lanes item words the most a `u32` holds as sent, with the window's own
/// drops added (more spans than it keeps), without a panic. In both themes.
#[test]
fn an_absurd_count_of_not_read_spans_left_out_is_named_under_the_lanes_in_both_themes() {
    for look in [DARK, LIGHT] {
        let spans = (0..perfy_wire::timeline::MAX_NOT_READ as i64 + 40)
            .map(|i| perfy_wire::timeline::NotReadSpan {
                from: Timestamp::from_micros(at(900).micros() + i * 2_000),
                to: Timestamp::from_micros(at(900).micros() + i * 2_000 + 1_000),
                cause: perfy_wire::timeline::NotReadCause::Undecodable,
            })
            .collect();
        let source = fixture_source()
            .with_timeline(reply())
            .with_not_read(spans)
            .with_not_read_left_out(u32::MAX);
        let mut h = source_harness(source, look);
        open(&mut h, "Measurements");
        tall(&mut h);
        show_custom(&mut h, 600);
        tall(&mut h);
        assert_eq!(
            h.get_by_label(&lanes_node("not read left out"))
                .value()
                .unwrap_or_default(),
            "4294967295 older spans of stored labels that do not decode are not shown: their seconds are drawn as \
             gaps. Choose a shorter range to see them."
        );
    }
}

/// Review 593-tests-1 (BC-1056, BC-3644): a service count near the top of a `u32` gets the window's own drops added
/// (40 spans past the spans it keeps) and stops at the top: `u32::MAX - 100` is worded as `u32::MAX - 60`, and
/// `u32::MAX - 10` as `u32::MAX`, not wrapped round to 29.
#[test]
fn a_count_near_the_top_of_a_u32_adds_the_windows_drops_and_stops_at_the_top() {
    let worded = |sent: u32| {
        let spans = (0..perfy_wire::timeline::MAX_NOT_READ as i64 + 40)
            .map(|i| perfy_wire::timeline::NotReadSpan {
                from: Timestamp::from_micros(at(900).micros() + i * 2_000),
                to: Timestamp::from_micros(at(900).micros() + i * 2_000 + 1_000),
                cause: perfy_wire::timeline::NotReadCause::Undecodable,
            })
            .collect();
        let source = fixture_source()
            .with_timeline(reply())
            .with_not_read(spans)
            .with_not_read_left_out(sent);
        let mut h = source_harness(source, DARK);
        open(&mut h, "Measurements");
        tall(&mut h);
        show_custom(&mut h, 600);
        tall(&mut h);
        h.get_by_label(&lanes_node("not read left out"))
            .value()
            .unwrap_or_default()
    };
    let text =
        |count: u32| perfy::ui::pages::timeline::not_read_left_out_text(count).unwrap_or_default();
    assert_eq!(
        (worded(u32::MAX - 100), worded(u32::MAX - 10)),
        (text(u32::MAX - 60), text(u32::MAX))
    );
}

/// Review 531-window-2: Measurements' lanes item says when the service left out older not-read spans (their seconds
/// read as gaps). In both themes.
#[test]
fn not_read_spans_left_out_are_named_under_the_lanes_in_both_themes() {
    for look in [DARK, LIGHT] {
        let source = fixture_source()
            .with_timeline(reply())
            .with_not_read(vec![perfy_wire::timeline::NotReadSpan {
                from: at(200),
                to: at(180),
                cause: perfy_wire::timeline::NotReadCause::Undecodable,
            }])
            .with_not_read_left_out(1);
        let mut h = source_harness(source, look);
        open(&mut h, "Measurements");
        tall(&mut h);
        show_custom(&mut h, 600);
        tall(&mut h);
        assert_eq!(
            h.get_by_label(&lanes_node("not read left out"))
                .value()
                .unwrap_or_default(),
            "1 older span of stored labels that do not decode is not shown: its seconds are drawn as gaps. Choose a \
             shorter range to see it."
        );
    }
}
