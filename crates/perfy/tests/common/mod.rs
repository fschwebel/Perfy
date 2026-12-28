//! The kittest harness of the UI tests (docs/dev/testing.md §11): fixed window size and scale (1 pixel per point),
//! bundled fonts only, Windows as the OS, a fixed step, an injected clock and format profile, dark or light theme,
//! and the committed scrubbed E2E trace as data. Widgets are found through AccessKit queries only.

#![allow(dead_code)]

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::{App, AppConfig};
use perfy::ui::format::{FormatProfile, NumberStyle};
use perfy::ui::prefs::{Prefs, PrefsStore};
use perfy::ui::source::DataSource;
use perfy::ui::source::pipe::Endpoint;
use perfy::ui::source::session::{Feed, InlineFeed};
use perfy::ui::source::trace::TraceSource;
use perfy::ui::tz::TimeZone;
use perfy_model::identity::{SeriesId, SeriesKey};
use perfy_model::time::{ManualClock, Timestamp};
use perfy_replay::trace::Trace;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub mod away;
pub mod docs;
pub mod hostile;
pub mod layout;
pub mod sessions;
pub mod shape;

/// The committed scrubbed trace (tests/fixtures/traces/README.md).
pub fn trace_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/traces/e2e-native-20261004.ptrace")
}

pub fn trace_bytes() -> Vec<u8> {
    std::fs::read(trace_path()).expect("the committed trace")
}

pub fn trace() -> Trace {
    Trace::read(trace_bytes().as_slice()).expect("the trace reads")
}

pub fn trace_source() -> TraceSource {
    TraceSource::from_bytes(&trace_bytes()).expect("the trace reads")
}

/// The committed trace with the vendor-source fixture overlaid and the placeholder game in the foreground
/// (`perfy::ui::fixture`).
pub fn fixture_trace() -> Trace {
    let merged = perfy::ui::fixture::overlay(trace()).expect("the fixture overlays the trace");
    perfy::ui::fixture::with_foreground(merged, Timestamp::from_micros(0))
}

pub fn fixture_source() -> TraceSource {
    TraceSource::new(fixture_trace())
}

/// `trace` without the samples of the series `pick` accepts in its last `seconds` seconds: their source stopped
/// delivering them (a frozen ADLX sample the agent withholds, a stopped broker), so that at the last tick their
/// values are `seconds` old.
pub fn silenced(
    mut trace: Trace,
    pick: impl Fn(&perfy_replay::trace::TraceSeries) -> bool,
    seconds: i64,
) -> Trace {
    let ids: Vec<SeriesId> = trace
        .header
        .series
        .iter()
        .filter(|s| pick(s))
        .map(|s| s.id)
        .collect();
    let from = last_tick(&trace)
        .checked_add_micros(-seconds * 1_000_000)
        .expect("in range");
    for f in trace.frames.iter_mut().filter(|f| f.tick > from) {
        f.samples.retain(|(id, _)| !ids.contains(id));
    }
    trace
}

/// [`silenced`] for every series of `source`.
pub fn silenced_source(trace: Trace, source: &str, seconds: i64) -> Trace {
    silenced(trace, |s| s.desc.key.source.as_str() == source, seconds)
}

/// `source` with `gap` in every series of `trace`: a gap of the collector's own (a sleep, a stop of recording), which
/// the store reports for every series it records (`perfy_store::event::gap_parts` names the parts of each series'
/// gap). A gap added to one series stands for a hole of that series alone.
pub fn with_collector_gap(
    source: TraceSource,
    trace: &Trace,
    gap: perfy_wire::ui::Gap,
) -> TraceSource {
    trace
        .header
        .series
        .iter()
        .fold(source, |s, info| s.with_gap(info.id, gap))
}

/// Window size of every harness, in points (1 pixel per point).
pub const SIZE: [f32; 2] = [1280.0, 900.0];

/// The time zone of every harness: the reference desktop's (W. Europe Standard Time).
pub fn zone() -> TimeZone {
    TimeZone::by_windows_name("W. Europe Standard Time")
}

/// The theme and number style of a run.
#[derive(Debug, Clone, Copy)]
pub struct Look {
    pub theme: egui::ThemePreference,
    pub numbers: NumberStyle,
}

pub const DARK: Look = Look {
    theme: egui::ThemePreference::Dark,
    numbers: NumberStyle::Comma,
};
pub const LIGHT: Look = Look {
    theme: egui::ThemePreference::Light,
    numbers: NumberStyle::Point,
};

/// The profile the app uses for `look`.
pub fn profile(look: Look) -> FormatProfile {
    FormatProfile::with_style(look.numbers, zone())
}

/// An app over `feed` with a clock fixed at the trace's end and the default fixed local facts (no agent, no
/// AMD runtime, no PawnIO).
pub fn app(
    feed: Box<dyn Feed>,
    look: Look,
    store: Option<PrefsStore>,
    endpoint: Option<Endpoint>,
) -> App {
    app_with(
        feed,
        look,
        store,
        endpoint,
        Box::new(perfy::ui::local::FixedLocal::default()),
    )
}

/// An app over `feed` with the given local facts and agent start.
pub fn app_with_local(
    feed: Box<dyn Feed>,
    look: Look,
    local: Box<dyn perfy::ui::local::Local>,
) -> App {
    app_with(feed, look, None, None, local)
}

pub fn app_with(
    feed: Box<dyn Feed>,
    look: Look,
    store: Option<PrefsStore>,
    endpoint: Option<Endpoint>,
    local: Box<dyn perfy::ui::local::Local>,
) -> App {
    let end = trace().frames.last().expect("frames").tick;
    App::new(AppConfig {
        feed,
        clock: Arc::new(ManualClock::new(end)),
        zone: zone(),
        prefs_store: store,
        prefs: Prefs {
            theme: look.theme,
            number_style: look.numbers,
        },
        local,
        endpoint,
        reconnector: None,
    })
}

/// A harness running `app` with the fixed settings.
pub fn harness(app: App) -> Harness<'static, App> {
    Harness::builder()
        .with_size(egui::Vec2::from(SIZE))
        .with_pixels_per_point(1.0)
        .with_os(egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(16)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), app)
}

/// A harness over an in-memory source.
pub fn source_harness(source: impl DataSource + 'static, look: Look) -> Harness<'static, App> {
    let mut h = harness(app(Box::new(InlineFeed::new(source)), look, None, None));
    h.run();
    h
}

/// A harness over the committed trace.
pub fn trace_harness(look: Look) -> Harness<'static, App> {
    source_harness(trace_source(), look)
}

/// The right edge of the side bar (the `perfy-nav` panel) as drawn, in the physical pixels of AccessKit's bounding
/// boxes (the window's scale can change, from Settings): the rail of icons below the look's `rail_below`, else the
/// full bar. The entries end within it; the page and its range bar lie to the right.
pub fn side_bar_edge(h: &Harness<'static, App>) -> f64 {
    let look = perfy::ui::look::current(&h.ctx);
    let width = if h.ctx.content_rect().width() < look.rail_below {
        look.rail_width
    } else {
        look.nav_width
    };
    f64::from(width * h.ctx.pixels_per_point()) + 0.5
}

/// Opens a page through its side-bar entry: the button of the side bar named like the page, or named "<page>, ..."
/// (ADVICE-BADGE: Advice's is "Advice, 5 items to act on" while advice is to act on). A page's own widgets can carry
/// a page's name (the range bar's "Now" button, the heading "About"): the entry is known by its place in the side bar
/// (a widget whose right edge is within `side_bar_edge`), not by its name (BC-3531).
pub fn open(h: &mut Harness<'static, App>, page: &str) {
    let edge = side_bar_edge(h);
    let with_count = format!("{page}, ");
    let entry = h
        .query_all_by(|n| {
            n.role() == egui::accesskit::Role::Button
                && n.bounding_box().is_some_and(|b| b.x1 <= edge)
                && n.label()
                    .is_some_and(|l| l == page || l.starts_with(&with_count))
        })
        .next()
        .unwrap_or_else(|| panic!("the side bar has no entry named {page}"));
    entry.click();
    h.run();
}

/// The names of the row buttons of Components (`Component: CPU`), in page order (DEC-212).
pub fn component_rows(h: &Harness<'static, App>) -> Vec<String> {
    let mut rows: Vec<(f32, String)> = h
        .query_all_by_role(egui::accesskit::Role::Button)
        .filter_map(|n| {
            let label = egui_kittest::kittest::NodeT::accesskit_node(&n).label()?;
            label
                .starts_with("Component: ")
                .then(|| (n.rect().top(), label.to_owned()))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, name)| name).collect()
}

/// Opens every row of Components, as a user clicks them (DEC-212: the rows are closed by default). Call it once,
/// on a page whose rows are all closed.
pub fn open_component_rows(h: &mut Harness<'static, App>) {
    for name in component_rows(h) {
        h.get_by_role_and_label(egui::accesskit::Role::Button, &name)
            .click();
        h.run();
    }
}

/// Opens Components, makes the window tall and opens every row.
pub fn open_components(h: &mut Harness<'static, App>) {
    open(h, "Components");
    tall(h);
    open_component_rows(h);
}

/// Opens Now's "n idle drives hidden" and "n idle adapters hidden" headers (UIR-21), scrolled to first as a user
/// does, so that the rows of idle entities are in the tree.
pub fn open_idle(h: &mut Harness<'static, App>) {
    use egui_kittest::kittest::NodeT;
    let headings: Vec<String> = h
        .query_all_by_label_contains(" hidden")
        .filter_map(|n| n.accesskit_node().label())
        .filter(|l| l.contains(" idle "))
        .collect();
    for heading in headings {
        h.get_by_label(&heading).scroll_to_me();
        h.run();
        h.get_by_label(&heading).click();
        h.run();
    }
}

/// The AccessKit value of the named value `name` (`widgets::named_value`: a node of role Unknown whose label is
/// the name and whose value is the text shown).
pub fn value_of(h: &Harness<'static, App>, name: &str) -> String {
    h.get_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .value()
        .unwrap_or_else(|| panic!("{name} has no value"))
}

/// The node whose AutomationId (AccessKit's `author_id`) is `id`: Advice names an item's nodes by its title and
/// gives them the AutomationId "<item id> <part>" ("D1 state"; item 623, R-B-07).
pub fn by_author_id<'a>(h: &'a Harness<'static, App>, id: &str) -> Option<egui_kittest::Node<'a>> {
    let id = id.to_owned();
    h.query_all_by(move |n| n.author_id() == Some(id.as_str()))
        .next()
}

/// Whether a named value `name` is shown.
pub fn has_value(h: &Harness<'static, App>, name: &str) -> bool {
    h.query_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .is_some()
}

/// Draws `page` in a window `width` points wide (a page asks for its data in its first frame and draws the answer in
/// a later one) and returns its failures: the faults its guard caught, its own and its parts' (BC-2970), and the
/// failure notice when it shows. A sweep over the pages asserts these are empty (R477-F8): the guard turns a page
/// that panics into a notice, which a plain draw does not notice.
pub fn draw_page(
    h: &mut Harness<'static, App>,
    page: perfy::ui::app::Page,
    width: f32,
) -> Vec<String> {
    h.set_size(egui::vec2(width, 900.0));
    h.state_mut().page = page;
    h.run();
    h.run();
    let mut failed: Vec<String> = h
        .state()
        .faults_on(page)
        .into_iter()
        .map(|(part, fault)| format!("{} ({part:?}): {}", page.title(), fault.message))
        .collect();
    if has_value(h, perfy::ui::guard::NOTICE) {
        failed.push(format!("{}: the failure notice shows", page.title()));
    }
    failed
}

/// Clicks the node labelled `name` as a user does: scrolled into view first (a click on a widget outside the window
/// does nothing; DEC-174's sizes put more of the pages below the fold of the 900-point window).
pub fn click_in_view(h: &mut Harness<'static, App>, name: &str) {
    h.get_by_label(name).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(name).click();
    h.run();
}

/// Makes the window tall enough for the whole page to be painted (a shape outside the view is not painted).
pub fn tall(h: &mut Harness<'static, App>) {
    h.set_size(egui::vec2(SIZE[0], 8000.0));
    h.run();
}

/// The visuals of the harness's theme (for the expected colours of `perfy::ui::tone::Tone::colour_in`).
pub fn visuals(h: &Harness<'static, App>) -> egui::Visuals {
    h.ctx.global_style().visuals.clone()
}

/// The colour of the status dot (`widgets::dot`, radius 4.5) nearest before the named value `name` on its line;
/// `None` without one.
pub fn dot_before(h: &Harness<'static, App>, name: &str) -> Option<egui::Color32> {
    let label = h
        .get_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .rect();
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Circle(d)
                if d.radius == 4.5
                    && d.center.x < label.left()
                    && label.left() - d.center.x < 400.0
                    && label.y_range().contains(d.center.y) =>
            {
                Some((d.center.x, d.fill))
            }
            _ => None,
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, fill)| fill)
}

/// Whether the text of the named value `name` is drawn whole: the text shape under the centre of its node is not cut
/// with an ellipsis.
pub fn drawn_whole(h: &Harness<'static, App>, name: &str) -> bool {
    let centre = h
        .get_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .rect()
        .center();
    h.output()
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.visual_bounding_rect().contains(centre) => {
                Some(!t.galley.elided)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no text shape under {name}"))
}

/// The labels of the named values of `h` whose text gives an age ("68.9 %, 21 s old", UIR-07), outside the summary
/// tiles (whose lines wrap).
pub fn aged_values(h: &Harness<'static, App>) -> Vec<String> {
    h.query_all_by_role(egui::accesskit::Role::Unknown)
        .filter_map(|n| {
            let node = egui_kittest::kittest::NodeT::accesskit_node(&n);
            let (label, value) = (node.label()?, node.value()?);
            (value.ends_with(" old") && !label.starts_with("Summary:")).then_some(label)
        })
        .collect()
}

/// The colour of the text of the named value `name`: the text shape under the centre of its node, its override
/// colour, else its first section's colour (the fallback colour for the default text colour).
pub fn text_colour(h: &Harness<'static, App>, name: &str) -> egui::Color32 {
    let centre = h
        .get_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .rect()
        .center();
    h.output()
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.visual_bounding_rect().contains(centre) => {
                Some(t.override_text_color.unwrap_or_else(|| {
                    let colour = t
                        .galley
                        .job
                        .sections
                        .first()
                        .map_or(egui::Color32::PLACEHOLDER, |s| s.format.color);
                    if colour == egui::Color32::PLACEHOLDER {
                        t.fallback_color
                    } else {
                        colour
                    }
                }))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no text shape under {name}"))
}

/// The last valid value of every series of `trace`.
pub fn last_values(trace: &Trace) -> BTreeMap<SeriesId, f64> {
    let mut last = BTreeMap::new();
    for f in &trace.frames {
        for (id, s) in &f.samples {
            if let Some(v) = s.value {
                last.insert(*id, v);
            }
        }
    }
    last
}

/// The expected Now value of every series: (accessible name, formatted value), "–" when the series' last sample
/// carries no value. Series are matched by key (metric, entity, source): a collector assigns its own series ids.
pub fn expected_now(app: &App, trace: &Trace) -> Vec<(String, String)> {
    let by_id = last_samples(trace);
    let last: BTreeMap<SeriesKey, Option<f64>> = trace
        .header
        .series
        .iter()
        .map(|s| (s.desc.key.clone(), by_id.get(&s.id).copied().flatten()))
        .collect();
    // Only the trace's own series: a collector replaying it also stores the classifier's `label.*` series (M6b).
    app.model
        .series
        .values()
        .filter(|info| last.contains_key(&info.desc.key))
        .map(|info| {
            let shown = match last.get(&info.desc.key).copied().flatten() {
                Some(v) => app.profile().quantity(info.desc.unit, info.metric(), v),
                None => "\u{2013}".to_owned(),
            };
            (info.caption(), shown)
        })
        .collect()
}

/// The last sample of every series of `trace` (`None` when it carries no value).
pub fn last_samples(trace: &Trace) -> BTreeMap<SeriesId, Option<f64>> {
    let mut last = BTreeMap::new();
    for f in &trace.frames {
        for (id, s) in &f.samples {
            last.insert(*id, s.value);
        }
    }
    last
}

/// The trace's last tick.
pub fn last_tick(trace: &Trace) -> Timestamp {
    trace.frames.last().expect("frames").tick
}

/// A unique temporary directory, removed on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(label: &str) -> TempDir {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "perfy-ui-{label}-{}-{}-{nanos}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("temporary directory");
        TempDir(dir)
    }
}

impl Drop for TempDir {
    /// Waits for the directory's files to be closed, and fails the test when one stays open (BC-3079).
    fn drop(&mut self) {
        perfy_testkit::remove_test_dir(&self.0);
    }
}

/// The frames of every History plot on the page, in chart order (from egui_plot's memory).
pub fn history_plot_frames(h: &Harness<'static, App>) -> Vec<egui::Rect> {
    (0..16)
        .filter_map(|i| egui_plot::PlotMemory::load(&h.ctx, perfy::ui::pages::history::plot_id(i)))
        .map(|m| *m.transform().frame())
        .collect()
}

/// CPU-UI-1: the distance in points between the right edge of the column heading `head` nearest above the named
/// value `name` (in the same column) and the right edge of that value. A right-aligned live column has none.
pub fn heading_gap(h: &Harness<'static, App>, head: &str, name: &str) -> f32 {
    let value = h
        .get_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .rect();
    let heading = h
        .query_all_by_label(head)
        .map(|n| n.rect())
        .filter(|r| {
            r.bottom() <= value.top() + 1.0
                && r.right() > value.left() - 20.0
                && r.left() < value.right() + 20.0
        })
        .max_by(|a, b| a.bottom().total_cmp(&b.bottom()))
        .unwrap_or_else(|| panic!("no heading {head} above {name}"));
    (heading.right() - value.right()).abs()
}

/// The fill of the headroom bar (`widgets::bar`, 4 points high, opaque where it is filled) on the line of the named
/// value `share_name`, left of it; `None` without a filled bar there.
pub fn bar_fill_before(h: &Harness<'static, App>, share_name: &str) -> Option<egui::Color32> {
    let share = h
        .get_by_role_and_label(egui::accesskit::Role::Unknown, share_name)
        .rect();
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Rect(r)
                if (r.rect.height() - 4.0).abs() < 0.01
                    && r.fill.a() == 255
                    && r.rect.right() <= share.left() + 1.0
                    && share.left() - r.rect.right() < 200.0
                    && share.y_range().contains(r.rect.center().y) =>
            {
                Some((r.rect.right(), r.fill))
            }
            _ => None,
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, fill)| fill)
}
