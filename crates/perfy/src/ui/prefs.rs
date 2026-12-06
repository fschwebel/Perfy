//! Per-user UI preferences (docs/design/ui.md §4): the colour mode and the number style, stored by `perfy.exe` in
//! `%APPDATA%\Perfy\ui.toml` (eframe's `persistence` feature is off). The file is a strict TOML subset document
//! (`perfy_model::toml_subset`); unknown keys are ignored and invalid values fall back to the defaults, so a damaged
//! file never stops the UI. Writes go to a temporary file renamed over the old one.

use crate::ui::format::NumberStyle;
use eframe::egui::ThemePreference;
use perfy_model::toml_subset::{self, Scalar, Value};
use std::path::{Path, PathBuf};

/// File name under the per-user folder.
pub const FILE_NAME: &str = "ui.toml";

/// The preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefs {
    pub theme: ThemePreference,
    pub number_style: NumberStyle,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            theme: ThemePreference::System,
            number_style: NumberStyle::default(),
        }
    }
}

fn theme_key(t: ThemePreference) -> &'static str {
    match t {
        ThemePreference::System => "auto",
        ThemePreference::Dark => "dark",
        ThemePreference::Light => "light",
    }
}

fn theme_from_key(k: &str) -> Option<ThemePreference> {
    match k {
        "auto" => Some(ThemePreference::System),
        "dark" => Some(ThemePreference::Dark),
        "light" => Some(ThemePreference::Light),
        _ => None,
    }
}

/// The text size (UIR-36): a zoom of the whole window, so that text, controls and charts keep their proportions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextSize {
    #[default]
    Normal,
    Large,
    Larger,
}

impl TextSize {
    pub const ALL: [TextSize; 3] = [TextSize::Normal, TextSize::Large, TextSize::Larger];

    /// The size in percent of the system's scale, as stored and shown.
    pub fn percent(self) -> u16 {
        match self {
            TextSize::Normal => 100,
            TextSize::Large => 115,
            TextSize::Larger => 130,
        }
    }

    pub fn from_percent(percent: i64) -> Option<TextSize> {
        TextSize::ALL
            .into_iter()
            .find(|t| i64::from(t.percent()) == percent)
    }

    /// "115 %", with a no-break space (BC-225).
    pub fn label(self) -> String {
        crate::ui::format::with_unit(&self.percent().to_string(), "%")
    }

    /// The next larger size (Ctrl+Plus); the largest stays.
    pub fn larger(self) -> TextSize {
        match self {
            TextSize::Normal => TextSize::Large,
            TextSize::Large | TextSize::Larger => TextSize::Larger,
        }
    }

    /// The next smaller size (Ctrl+Minus); the smallest stays.
    pub fn smaller(self) -> TextSize {
        match self {
            TextSize::Normal | TextSize::Large => TextSize::Normal,
            TextSize::Larger => TextSize::Large,
        }
    }

    /// The egui zoom factor: pixels per point = the system's pixels per point × this factor.
    pub fn zoom(self) -> f32 {
        f32::from(self.percent()) / 100.0
    }
}

/// The window's place on the screen (UIR-37, WINDOW-PLACE): the outer position in physical pixels of the virtual
/// desktop, the inner size in device-independent points (the same on a monitor of any scale), and whether the window
/// was maximized (the place is then that of the window before it was maximized). `ui::window_place` reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

/// The choices of the Compare page (UIR-37), by key rather than by position in a list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompareView {
    /// `change`, `runs` or `periods`; `None`: the default of UIR-D18 (not chosen yet).
    pub mode: Option<String>,
    /// The length of each side in seconds.
    pub side_s: Option<i64>,
    /// The workload code of the units; `None`: all sessions.
    pub workload: Option<i64>,
    pub label: String,
    pub a_start: String,
    pub b_start: String,
}

/// A series by its key (metric, entity and source), which stays the same when the collector numbers its series
/// again (UIR-37).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesRef {
    pub metric: String,
    pub entity: String,
    pub source: String,
}

impl SeriesRef {
    /// The stored form of Measurements' estimated wall power chart (DEC-214), alone in its chart:
    /// "power.wall window estimate". No series has its key, its entity being no entity kind
    /// (`perfy_model::identity`), so a version without that chart reads it as a series that is gone and drops the
    /// chart without a note (`app::resolve_charts`).
    pub fn wall_power() -> SeriesRef {
        SeriesRef {
            metric: "power.wall".to_owned(),
            entity: "window".to_owned(),
            source: "estimate".to_owned(),
        }
    }

    /// Whether it is [`SeriesRef::wall_power`].
    pub fn is_wall_power(&self) -> bool {
        *self == SeriesRef::wall_power()
    }

    /// The stored form of Measurements' Bottlenecks lanes item (item 298), alone in its chart: "timeline.lanes window
    /// timeline". As [`SeriesRef::wall_power`], no series has its key, so a version without the item reads it as a
    /// series that is gone and drops it without a note.
    pub fn context_lanes() -> SeriesRef {
        SeriesRef {
            metric: "timeline.lanes".to_owned(),
            entity: "window".to_owned(),
            source: "timeline".to_owned(),
        }
    }

    /// Whether it is [`SeriesRef::context_lanes`].
    pub fn is_context_lanes(&self) -> bool {
        *self == SeriesRef::context_lanes()
    }

    /// "metric entity source": none of the three holds a space (entity keys escape it).
    fn text(&self) -> String {
        format!("{} {} {}", self.metric, self.entity, self.source)
    }

    fn parse(text: &str) -> Option<SeriesRef> {
        let mut parts = text.split(' ');
        let r = SeriesRef {
            metric: parts.next()?.to_owned(),
            entity: parts.next()?.to_owned(),
            source: parts.next()?.to_owned(),
        };
        let filled = !r.metric.is_empty() && !r.entity.is_empty() && !r.source.is_empty();
        (parts.next().is_none() && filled).then_some(r)
    }
}

/// The History page as stored (UIR-37): the range preset by key and the charts by series key.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryView {
    /// A key of `app::RANGE_KEYS`; `None`: the default preset.
    pub range: Option<String>,
    /// `None`: the default charts. The estimated wall power chart is a chart of [`SeriesRef::wall_power`] alone, the
    /// Bottlenecks lanes item one of [`SeriesRef::context_lanes`] alone.
    pub charts: Option<Vec<Vec<SeriesRef>>>,
    /// The form of the stored chart list (`[history] layout`): [`LAYOUT_LANES`] for a list written by a version
    /// that has the lanes item (item 298), whose list without it is the user's choice; `None` for an earlier list,
    /// which gets the lanes item once at its top when it equals the Overview of that version.
    pub layout: Option<i64>,
}

/// The [`HistoryView::layout`] of a chart list written by a version with the Bottlenecks lanes item (item 298).
pub const LAYOUT_LANES: i64 = 2;

/// The Bottlenecks page as stored (DEC-131, TIMELINE-TOGGLES): whether "Details" and "Shade by confidence" are on.
/// Both are off by default; a key that is absent means off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TimelineView {
    pub details: bool,
    pub shade: bool,
}

/// The power supply the estimated whole-PC power uses (DEC-144, DEC-146, sensors.md §17): a setting of the user's,
/// never detected.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum PsuChoice {
    /// No estimate is shown.
    #[default]
    NotSet,
    /// The certification (80 PLUS or Cybenetics ETA) and the rated power in W (within `power::RATED_W_RANGE`).
    Certified {
        certification: perfy_model::power::Certification,
        rated_w: u32,
    },
}

impl PsuChoice {
    /// The power supply of the estimate; `None` while not set.
    pub fn psu(&self) -> Option<perfy_model::power::Psu> {
        match *self {
            PsuChoice::NotSet => None,
            PsuChoice::Certified {
                certification,
                rated_w,
            } => perfy_model::power::Psu::new(certification, f64::from(rated_w)),
        }
    }
}

/// The power settings (`[power]` table): the power supply, and an optional price per kWh with the user's own unit
/// label (any currency; Perfy converts nothing).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PowerSetting {
    pub psu: PsuChoice,
    /// Finite and at least 0; `None`: no cost is shown.
    pub price_per_kwh: Option<f64>,
    /// "EUR", "ct", "CHF": at most [`MAX_PRICE_UNIT`] characters, no control character.
    pub price_unit: String,
}

/// Longest price unit label, in characters.
pub const MAX_PRICE_UNIT: usize = 12;

/// Greatest price per kWh accepted (any currency).
pub const MAX_PRICE: f64 = 1.0e6;

/// `text` as a price unit label: without control characters, trimmed, at most [`MAX_PRICE_UNIT`] characters.
pub fn price_unit(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    clean.trim().chars().take(MAX_PRICE_UNIT).collect()
}

/// A typed price per kWh ("0.25", "0,2516", empty): `Ok(None)` when empty, `Err` when it is not a number from 0 to
/// [`MAX_PRICE`].
pub fn parse_price(text: &str) -> Result<Option<f64>, &'static str> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let v: f64 = t
        .replace(',', ".")
        .parse()
        .map_err(|_| "not a number: write it as 0.25 or 0,25")?;
    if v.is_finite() && (0.0..=MAX_PRICE).contains(&v) {
        Ok(Some(v))
    } else {
        Err("out of range: from 0 up to 1 000 000")
    }
}

impl PowerSetting {
    fn from_doc(doc: &toml_subset::Document, note: &mut Option<String>) -> PowerSetting {
        use perfy_model::power;
        let t = doc.table("power");
        let mut s = PowerSetting::default();
        let rated = get_i64(t, "rated_w").and_then(|w| u32::try_from(w).ok());
        let certified = |certification: Option<power::Certification>, rated: Option<u32>| match (
            certification,
            rated,
        ) {
            (Some(certification), Some(rated_w))
                if power::Psu::new(certification, f64::from(rated_w)).is_some() =>
            {
                Some(PsuChoice::Certified {
                    certification,
                    rated_w,
                })
            }
            _ => None,
        };
        if get(t, "certification").is_some() {
            // DEC-146: `certification` and `rated_w`.
            let certification =
                get_str(t, "certification").and_then(power::Certification::from_key);
            match certified(certification, rated) {
                Some(choice) => s.psu = choice,
                None => *note = Some("preferences: the power supply is invalid".to_owned()),
            }
        } else {
            // Before DEC-146 (PWR-2): `psu` was "tier" (with `tier` and `rated_w`) or a model entry. A tier is
            // migrated silently, and the file is rewritten in the new form when the window next saves; a model
            // entry is no longer read (#198).
            match get_str(t, "psu") {
                None | Some("not_set") => {}
                Some("tier") => {
                    let tier = get_str(t, "tier").and_then(power::Tier::from_key);
                    match certified(tier.map(power::Certification::Plus80), rated) {
                        Some(choice) => s.psu = choice,
                        None => {
                            *note =
                                Some("preferences: the power supply tier is invalid".to_owned());
                        }
                    }
                }
                Some(_) => *note = Some("preferences: unknown power supply model".to_owned()),
            }
        }
        let price = match get(t, "price_per_kwh") {
            Some(Value::Scalar(Scalar::Float(f))) => Some(*f),
            Some(Value::Scalar(Scalar::Integer(i))) => Some(*i as f64),
            _ => None,
        };
        if let Some(p) = price {
            if p.is_finite() && (0.0..=MAX_PRICE).contains(&p) {
                s.price_per_kwh = Some(p);
            } else {
                *note = Some("preferences: the price per kWh is out of range".to_owned());
            }
        }
        s.price_unit = get_str(t, "price_unit").map(price_unit).unwrap_or_default();
        s
    }

    fn table(&self) -> Option<toml_subset::Table> {
        let mut entries = Vec::new();
        match self.psu {
            PsuChoice::NotSet => {}
            PsuChoice::Certified {
                certification,
                rated_w,
            } => {
                entries.push(entry("certification", string(certification.key())));
                entries.push(entry(
                    "rated_w",
                    Value::Scalar(Scalar::Integer(i64::from(rated_w))),
                ));
            }
        }
        if let Some(p) = self.price_per_kwh.filter(|p| p.is_finite()) {
            entries.push(entry("price_per_kwh", Value::Scalar(Scalar::Float(p))));
        }
        let unit = price_unit(&self.price_unit);
        if !unit.is_empty() {
            entries.push(entry("price_unit", string(&unit)));
        }
        (!entries.is_empty()).then(|| table("power", entries))
    }
}

/// Most charts stored (as `pages::history::MAX_CHARTS`).
const MAX_STORED_CHARTS: usize = 10;

/// Most collapsing-header states kept.
const MAX_SECTIONS: usize = 128;

/// Most dismissed hardware support lines kept.
const MAX_DISMISSED: usize = 64;

/// Whether `key` can be a key of a hardware support line (`cpu.facts`, `gpu.nvml-unchecked`): 1 to 64 lowercase
/// ASCII letters, digits, dots and hyphens.
fn support_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// What the window keeps between sessions besides the preferences of the root table (UIR-36, UIR-37), in the
/// tables of the same file: `[view]` the text size and the page shown, `[window]` the window's place, `[compare]`
/// the Compare choices, `[history]` the History range and charts, `[sections]` the collapsing headers, `[power]` the
/// power supply and price of the estimated power (DEC-144), `[support]` the hardware support lines whose Now line
/// was dismissed (DEC-151), `[advice]` the declined advice items (DEC-208).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ViewState {
    pub text_size: TextSize,
    /// Where the accent colour comes from (DEC-175): `[view] accent`, written when it is not the default.
    pub accent: crate::ui::accent::Source,
    /// The key of the page shown (`app::Page::key`); `None`: the first page.
    pub page: Option<String>,
    pub window: Option<WindowRect>,
    pub compare: CompareView,
    pub history: HistoryView,
    pub timeline: TimelineView,
    /// The power supply and price of the estimated whole-PC power (`[power]`, DEC-144).
    pub power: PowerSetting,
    /// Whether each collapsing header is open, by its key (a bare TOML key; `App::section_initial`). The former
    /// Measurements section `history_power`, open, becomes one estimated wall power chart and is then dropped
    /// (DEC-214, `pages::history::power::settle`).
    pub sections: std::collections::BTreeMap<String, bool>,
    /// The keys of the hardware support lines shown when the Now line was dismissed (`[support] dismissed`,
    /// ui.md §3.8.1): the line stays hidden while every limitation is one of them.
    pub support_dismissed: std::collections::BTreeSet<String>,
    /// The declined advice items (`[advice] declined`, DEC-208, `pages::advice::decline`): one string each, "<UTC
    /// date> <fingerprint> <level> <item id>", the level from -1 (a workload item declined before it was advice, D-18)
    /// to 5; a string that does not parse is dropped.
    pub advice_declined: crate::ui::pages::advice::decline::Declines,
}

/// Longest stored free text (a label or a typed start), in bytes.
const MAX_TEXT: usize = 256;

/// `text` as it can be stored: without control characters (the TOML subset has no `\u` escape) and at most
/// [`MAX_TEXT`] bytes, cut at a character boundary.
fn storable(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > MAX_TEXT {
            break;
        }
        out.push(c);
    }
    out
}

fn get_i64(table: Option<&toml_subset::Table>, key: &str) -> Option<i64> {
    match get(table, key)? {
        Value::Scalar(Scalar::Integer(i)) => Some(*i),
        _ => None,
    }
}

/// The value of `key` in `table`, if present.
fn get<'a>(table: Option<&'a toml_subset::Table>, key: &str) -> Option<&'a Value> {
    table?
        .entries
        .iter()
        .find(|e| e.key == key)
        .map(|e| &e.value)
}

fn get_str<'a>(table: Option<&'a toml_subset::Table>, key: &str) -> Option<&'a str> {
    match get(table, key)? {
        Value::Scalar(Scalar::String(s)) => Some(s),
        _ => None,
    }
}

fn get_f32(table: Option<&toml_subset::Table>, key: &str) -> Option<f32> {
    let v = match get(table, key)? {
        Value::Scalar(Scalar::Float(f)) => *f,
        Value::Scalar(Scalar::Integer(i)) => *i as f64,
        _ => return None,
    };
    // Points of any real screen; anything else is a damaged file.
    (v.is_finite() && v.abs() <= 1.0e6).then_some(v as f32)
}

fn float(v: f32) -> Value {
    Value::Scalar(Scalar::Float(f64::from(v)))
}

impl ViewState {
    /// The view state of a parsed document; `note` gets a sentence when a value was ignored.
    fn from_doc(doc: &toml_subset::Document, note: &mut Option<String>) -> ViewState {
        let mut view = ViewState::default();
        let v = doc.table("view");
        match get(v, "text_size") {
            None => {}
            Some(Value::Scalar(Scalar::Integer(p))) => match TextSize::from_percent(*p) {
                Some(t) => view.text_size = t,
                None => *note = Some(INVALID_TEXT_SIZE.to_owned()),
            },
            Some(_) => *note = Some(INVALID_TEXT_SIZE.to_owned()),
        }
        match get_str(v, "accent") {
            None => {}
            Some(key) => match crate::ui::accent::Source::from_key(key) {
                Some(source) => view.accent = source,
                None => *note = Some("preferences: unknown accent colour".to_owned()),
            },
        }
        view.page = get_str(v, "page").map(str::to_owned);
        let w = doc.table("window");
        if let (Some(x), Some(y), Some(width), Some(height)) = (
            get_f32(w, "left"),
            get_f32(w, "top"),
            get_f32(w, "width"),
            get_f32(w, "height"),
        ) {
            view.window = Some(WindowRect {
                x,
                y,
                width,
                height,
                maximized: matches!(
                    get(w, "maximized"),
                    Some(Value::Scalar(Scalar::Boolean(true)))
                ),
            });
        } else if w.is_some() && get(w, "x").is_none() {
            // A table with the former keys "x" and "y" (points of the monitor it was saved on) is dropped without a
            // note: the window opens by the first-start rule and stores the new keys when it closes.
            *note = Some("preferences: the window's place is incomplete".to_owned());
        }
        let c = doc.table("compare");
        let text = |key| get_str(c, key).map(storable).unwrap_or_default();
        view.compare = CompareView {
            mode: get_str(c, "mode").map(str::to_owned),
            side_s: get_i64(c, "side_s"),
            workload: get_i64(c, "workload"),
            label: text("label"),
            a_start: text("a_start"),
            b_start: text("b_start"),
        };
        if let Some(t) = doc.table("sections") {
            for e in t.entries.iter().take(MAX_SECTIONS) {
                if let Value::Scalar(Scalar::Boolean(open)) = e.value {
                    view.sections.insert(e.key.clone(), open);
                }
            }
        }
        let on = |key: &str| {
            matches!(
                get(doc.table("timeline"), key),
                Some(Value::Scalar(Scalar::Boolean(true)))
            )
        };
        view.timeline.details = on("details");
        view.timeline.shade = on("shade");
        // A key this version does not write is dropped: the Now line shows again, which is the safe side.
        if let Some(Value::Array(items)) = get(doc.table("support"), "dismissed") {
            view.support_dismissed = items
                .iter()
                .filter_map(|s| match s {
                    Scalar::String(s) if support_key(s) => Some(s.clone()),
                    _ => None,
                })
                .take(MAX_DISMISSED)
                .collect();
        }
        // DEC-208: a declined item whose line does not parse shows again, which is the safe side.
        match get(doc.table("advice"), "declined") {
            None => {}
            Some(Value::Array(items)) => {
                for s in items {
                    match s {
                        Scalar::String(s) => {
                            if let Some((key, d)) = crate::ui::pages::advice::decline::parse_line(s)
                            {
                                if view.advice_declined.len()
                                    < crate::ui::pages::advice::decline::MAX_DECLINED
                                {
                                    view.advice_declined.insert(key, d);
                                }
                            } else {
                                *note = Some(
                                    "preferences: a declined advice item is invalid".to_owned(),
                                );
                            }
                        }
                        _ => {
                            *note =
                                Some("preferences: a declined advice item is invalid".to_owned())
                        }
                    }
                }
            }
            Some(_) => *note = Some("preferences: advice declined is not a list".to_owned()),
        }
        view.power = PowerSetting::from_doc(doc, note);
        let h = doc.table("history");
        view.history.range = get_str(h, "range").map(str::to_owned);
        view.history.layout = get_i64(h, "layout");
        if let Some(n) = get_i64(h, "charts") {
            let n = usize::try_from(n).unwrap_or(0).min(MAX_STORED_CHARTS);
            let mut charts = Vec::new();
            for i in 0..n {
                let Some(Value::Array(items)) = get(h, &format!("chart_{i}")) else {
                    *note = Some(format!("preferences: Measurements chart {i} is missing"));
                    continue;
                };
                let series: Vec<SeriesRef> = items
                    .iter()
                    .filter_map(|s| match s {
                        Scalar::String(s) => SeriesRef::parse(s),
                        _ => None,
                    })
                    .collect();
                if series.len() != items.len() {
                    *note = Some(format!(
                        "preferences: Measurements chart {i} has an invalid series"
                    ));
                }
                if !series.is_empty() {
                    charts.push(series);
                }
            }
            view.history.charts = Some(charts);
        }
        view
    }

    fn tables(&self) -> Vec<toml_subset::Table> {
        let mut v = vec![entry(
            "text_size",
            Value::Scalar(Scalar::Integer(i64::from(self.text_size.percent()))),
        )];
        if self.accent != crate::ui::accent::Source::default() {
            v.push(entry("accent", string(self.accent.key())));
        }
        if let Some(page) = &self.page {
            v.push(entry("page", string(page)));
        }
        let mut tables = vec![table("view", v)];
        if let Some(w) = self.window {
            tables.push(table(
                "window",
                vec![
                    entry("left", float(w.x)),
                    entry("top", float(w.y)),
                    entry("width", float(w.width)),
                    entry("height", float(w.height)),
                    entry("maximized", Value::Scalar(Scalar::Boolean(w.maximized))),
                ],
            ));
        }
        let c = &self.compare;
        let mut compare = Vec::new();
        if let Some(mode) = &c.mode {
            compare.push(entry("mode", string(&storable(mode))));
        }
        for (key, value) in [("side_s", c.side_s), ("workload", c.workload)] {
            if let Some(v) = value {
                compare.push(entry(key, Value::Scalar(Scalar::Integer(v))));
            }
        }
        for (key, value) in [
            ("label", &c.label),
            ("a_start", &c.a_start),
            ("b_start", &c.b_start),
        ] {
            compare.push(entry(key, string(&storable(value))));
        }
        tables.push(table("compare", compare));
        let mut history = Vec::new();
        if let Some(range) = &self.history.range {
            history.push(entry("range", string(&storable(range))));
        }
        if let Some(layout) = self.history.layout {
            history.push(entry("layout", Value::Scalar(Scalar::Integer(layout))));
        }
        if let Some(charts) = &self.history.charts {
            let charts: Vec<&Vec<SeriesRef>> = charts.iter().take(MAX_STORED_CHARTS).collect();
            history.push(entry(
                "charts",
                Value::Scalar(Scalar::Integer(charts.len() as i64)),
            ));
            for (i, chart) in charts.into_iter().enumerate() {
                let items = chart
                    .iter()
                    .map(|s| Scalar::String(s.text().chars().filter(|c| !c.is_control()).collect()))
                    .collect();
                history.push(entry(&format!("chart_{i}"), Value::Array(items)));
            }
        }
        tables.push(table("history", history));
        // Only what is on is written: a key that is absent means off.
        let mut timeline = Vec::new();
        for (key, on) in [
            ("details", self.timeline.details),
            ("shade", self.timeline.shade),
        ] {
            if on {
                timeline.push(entry(key, Value::Scalar(Scalar::Boolean(true))));
            }
        }
        if !timeline.is_empty() {
            tables.push(table("timeline", timeline));
        }
        if let Some(power) = self.power.table() {
            tables.push(power);
        }
        let dismissed: Vec<Scalar> = self
            .support_dismissed
            .iter()
            .filter(|k| support_key(k))
            .take(MAX_DISMISSED)
            .map(|k| Scalar::String(k.clone()))
            .collect();
        if !dismissed.is_empty() {
            tables.push(table(
                "support",
                vec![entry("dismissed", Value::Array(dismissed))],
            ));
        }
        let declined: Vec<Scalar> = self
            .advice_declined
            .iter()
            .take(crate::ui::pages::advice::decline::MAX_DECLINED)
            .map(|(key, d)| {
                Scalar::String(crate::ui::pages::advice::decline::line(&storable(key), d))
            })
            .collect();
        if !declined.is_empty() {
            tables.push(table(
                "advice",
                vec![entry("declined", Value::Array(declined))],
            ));
        }
        let sections = self
            .sections
            .iter()
            .filter(|(key, _)| toml_subset::is_bare_key(key))
            .take(MAX_SECTIONS)
            .map(|(key, open)| entry(key, Value::Scalar(Scalar::Boolean(*open))))
            .collect();
        tables.push(table("sections", sections));
        tables
    }
}

fn entry(key: &str, value: Value) -> toml_subset::Entry {
    toml_subset::Entry {
        key: key.to_owned(),
        value,
        pos: toml_subset::Pos::default(),
    }
}

fn table(name: &str, entries: Vec<toml_subset::Entry>) -> toml_subset::Table {
    toml_subset::Table {
        name: name.to_owned(),
        pos: toml_subset::Pos::default(),
        entries,
    }
}

fn string(s: &str) -> Value {
    Value::Scalar(Scalar::String(s.to_owned()))
}

/// The first line of the file.
const HEADER: &str = "# Perfy UI preferences (written by perfy.exe)\n";

/// Parses a preferences document: the preferences, the view state and a note when something was ignored.
pub fn parse_all(text: &str) -> (Prefs, ViewState, Option<String>) {
    let doc = match toml_subset::parse(text) {
        Ok(d) => d,
        Err(e) => {
            return (
                Prefs::default(),
                ViewState::default(),
                Some(format!("preferences ignored: {e}")),
            );
        }
    };
    let mut note = None;
    let prefs = Prefs::from_doc(&doc, &mut note);
    let view = ViewState::from_doc(&doc, &mut note);
    (prefs, view, note)
}

/// The document of `prefs` and `view`; `None` when a value cannot be written in the TOML subset.
pub fn document_text(prefs: &Prefs, view: &ViewState) -> Option<String> {
    let doc = toml_subset::Document {
        root: vec![
            entry("theme", string(theme_key(prefs.theme))),
            entry("number_style", string(prefs.number_style.key())),
        ],
        tables: view.tables(),
    };
    doc.to_toml().ok().map(|body| format!("{HEADER}{body}"))
}

impl Prefs {
    /// Parses a preferences document; returns the preferences and a note when something was ignored.
    pub fn parse(text: &str) -> (Prefs, Option<String>) {
        let (prefs, _, note) = parse_all(text);
        (prefs, note)
    }

    /// The preferences of a parsed document's root table.
    fn from_doc(doc: &toml_subset::Document, note: &mut Option<String>) -> Prefs {
        let mut prefs = Prefs::default();
        for entry in &doc.root {
            let Value::Scalar(Scalar::String(v)) = &entry.value else {
                *note = Some(format!(
                    "preferences: {} in ui.toml is not valid; the default is used",
                    setting_name(&entry.key)
                ));
                continue;
            };
            match entry.key.as_str() {
                "theme" => match theme_from_key(v) {
                    Some(t) => prefs.theme = t,
                    None => *note = Some("preferences: unknown theme".to_owned()),
                },
                "number_style" => match NumberStyle::from_key(v) {
                    Some(s) => prefs.number_style = s,
                    None => *note = Some("preferences: unknown number style".to_owned()),
                },
                _ => {}
            }
        }
        prefs
    }

    /// The preferences document, with the default view state.
    pub fn to_text(&self) -> String {
        document_text(self, &ViewState::default()).unwrap_or_default()
    }
}

/// Where the preferences live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefsStore {
    path: PathBuf,
}

impl PrefsStore {
    /// `%APPDATA%\Perfy\ui.toml` of the current user, if the folder is known and local. A roaming folder
    /// redirected to a share or a network drive is never opened (BC-74): the UI then keeps its preferences
    /// in memory for the session.
    pub fn user_default() -> Option<PrefsStore> {
        Self::user_default_with(
            std::env::var_os("APPDATA").as_deref(),
            perfy_win::netpath::check,
        )
    }

    /// [`PrefsStore::user_default`] with the folder and the local-path check as parameters (tests).
    pub fn user_default_with(
        appdata: Option<&std::ffi::OsStr>,
        local: impl Fn(&str) -> Result<(), perfy_win::netpath::NotLocal>,
    ) -> Option<PrefsStore> {
        let base = PathBuf::from(appdata?);
        local(base.to_str()?).ok()?;
        Some(PrefsStore {
            path: base.join("Perfy").join(FILE_NAME),
        })
    }

    /// A store at an explicit path (tests).
    pub fn at(path: &Path) -> PrefsStore {
        PrefsStore {
            path: path.to_owned(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The stored preferences and view state; defaults when the file is missing, unreadable or invalid (with a
    /// note).
    pub fn load(&self) -> (Prefs, ViewState, Option<String>) {
        let defaults = |note: String| (Prefs::default(), ViewState::default(), Some(note));
        match std::fs::read(&self.path) {
            Ok(bytes) if bytes.len() <= toml_subset::MAX_INPUT_BYTES => {
                match String::from_utf8(bytes) {
                    Ok(text) => parse_all(&text),
                    Err(_) => defaults("preferences ignored: not UTF-8".to_owned()),
                }
            }
            Ok(_) => defaults("preferences ignored: file too large".to_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                (Prefs::default(), ViewState::default(), None)
            }
            Err(e) => defaults(format!("preferences unreadable: {}", e.kind())),
        }
    }

    /// Writes the preferences and the view state (temporary file, then rename).
    pub fn save(&self, prefs: &Prefs, view: &ViewState) -> std::io::Result<()> {
        let text = document_text(prefs, view).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "a value cannot be written in the TOML subset",
            )
        })?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.path)
    }
}

/// The note of a text size in ui.toml that is not one of the sizes (item 447: it named the key `text_size`).
const INVALID_TEXT_SIZE: &str =
    "preferences: the text size in ui.toml is not valid; the default is used";

/// A root key of ui.toml in words, for a note: the settings by their names in Settings, any other key as "a
/// setting" (item 447: the notes named keys such as `number_style`).
fn setting_name(key: &str) -> &'static str {
    match key {
        "theme" => "the theme",
        "number_style" => "the number style",
        _ => "a setting",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_round_trip_through_their_document() {
        for theme in [
            ThemePreference::System,
            ThemePreference::Dark,
            ThemePreference::Light,
        ] {
            for number_style in NumberStyle::ALL {
                let p = Prefs {
                    theme,
                    number_style,
                };
                assert_eq!(Prefs::parse(&p.to_text()), (p, None));
            }
        }
    }

    #[test]
    fn invalid_documents_fall_back_to_the_defaults_with_a_note() {
        let (p, note) = Prefs::parse("theme = \"purple\"\n");
        assert_eq!(p, Prefs::default());
        assert!(note.is_some());
        let (p, note) = Prefs::parse("theme = [1, 2\n");
        assert_eq!(p, Prefs::default());
        assert!(note.is_some());
        assert_eq!(Prefs::parse("other = 1\n").0, Prefs::default());
    }

    /// DEC-175: the accent source round-trips through the `[view]` table; the default (Windows) is not written, and
    /// an unknown value falls back to it with a note.
    #[test]
    fn the_accent_source_round_trips_and_its_default_is_not_written() {
        use crate::ui::accent::Source;
        let perfy = ViewState {
            accent: Source::Perfy,
            ..ViewState::default()
        };
        let text = document_text(&Prefs::default(), &perfy).expect("writable");
        assert!(text.contains("accent = \"perfy\""), "{text}");
        assert_eq!(parse_all(&text).1, perfy);
        let text = document_text(&Prefs::default(), &ViewState::default()).expect("writable");
        assert!(!text.contains("accent"), "{text}");
        let (_, view, note) = parse_all("[view]\naccent = \"purple\"\n");
        assert_eq!(view.accent, Source::Windows);
        assert_eq!(note.as_deref(), Some("preferences: unknown accent colour"));
    }

    /// UIR-36: the text size round-trips through the `[view]` table; an unknown size falls back with a note, and
    /// a file without the table (written before) still gives its preferences.
    #[test]
    fn the_text_size_round_trips_and_older_files_still_load() {
        let prefs = Prefs {
            theme: ThemePreference::Dark,
            number_style: NumberStyle::Comma,
        };
        for text_size in TextSize::ALL {
            let view = ViewState {
                text_size,
                ..ViewState::default()
            };
            let text = document_text(&prefs, &view).expect("writable");
            assert_eq!(parse_all(&text), (prefs, view, None));
        }
        assert_eq!(TextSize::Large.label(), "115\u{a0}%");
        let (_, view, note) = parse_all("[view]\ntext_size = 120\n");
        assert_eq!((view, note.is_some()), (ViewState::default(), true));
        let old = "# Perfy UI preferences (written by perfy.exe)\ntheme = \"dark\"\nnumber_style = \"comma\"\n";
        assert_eq!(parse_all(old), (prefs, ViewState::default(), None));
    }

    /// TIMELINE-TOGGLES: "Details" and "Shade by confidence" round-trip; only what is on is written, and an absent
    /// key means off (an older file has no `shade`).
    #[test]
    fn the_timeline_toggles_round_trip_and_an_absent_key_means_off() {
        for (details, shade) in [(false, false), (true, false), (false, true), (true, true)] {
            let view = ViewState {
                timeline: TimelineView { details, shade },
                ..ViewState::default()
            };
            let text = document_text(&Prefs::default(), &view).expect("writable");
            assert_eq!(text.contains("details = true"), details, "{text}");
            assert_eq!(text.contains("shade = true"), shade, "{text}");
            assert_eq!(parse_all(&text).1.timeline, view.timeline, "{text}");
        }
        let (_, old, note) = parse_all("[timeline]\ndetails = true\n");
        assert_eq!(
            old.timeline,
            TimelineView {
                details: true,
                shade: false
            }
        );
        assert!(note.is_none());
        let (_, none, _) = parse_all("[view]\ntext_size = 100\n");
        assert_eq!(none.timeline, TimelineView::default());
        let (_, wrong, _) = parse_all("[timeline]\nshade = \"yes\"\n");
        assert!(!wrong.timeline.shade, "a value of another type means off");
    }

    /// UIR-37: the page, the window's place and the Compare choices round-trip; a damaged place is dropped with a
    /// note.
    #[test]
    fn the_page_the_window_and_the_compare_choices_round_trip() {
        let view = ViewState {
            page: Some("history".to_owned()),
            window: Some(WindowRect {
                x: -1280.0,
                y: 40.5,
                width: 1600.0,
                height: 900.0,
                maximized: true,
            }),
            ..ViewState::default()
        };
        let text = document_text(&Prefs::default(), &view).expect("writable");
        assert_eq!(parse_all(&text).1, view);
        let compare = ViewState {
            compare: CompareView {
                mode: Some("runs".to_owned()),
                side_s: Some(604_800),
                workload: Some(3),
                label: "cargo build \"-r\"\\x".to_owned(),
                a_start: "2026-10-04 09:10".to_owned(),
                b_start: String::new(),
            },
            ..ViewState::default()
        };
        let text = document_text(&Prefs::default(), &compare).expect("writable");
        assert_eq!(parse_all(&text).1, compare);
        // A control character cannot be written in the subset: it is dropped, and the rest is kept.
        let typed = ViewState {
            compare: CompareView {
                label: "a\u{1}b".to_owned(),
                ..CompareView::default()
            },
            ..ViewState::default()
        };
        let text = document_text(&Prefs::default(), &typed).expect("writable");
        assert_eq!(parse_all(&text).1.compare.label, "ab");
        for damaged in [
            "[window]\nleft = 1.0\ntop = 2.0\nwidth = 3.0\n",
            "[window]\nleft = 1.0\ntop = 2.0\nwidth = 3.0\nheight = 1e300\n",
        ] {
            let (_, view, note) = parse_all(damaged);
            assert_eq!((view.window, note.is_some()), (None, true), "{damaged}");
        }
        // WINDOW-PLACE: the former keys (points of one monitor) are ignored without a note; a place stored without
        // the flag is not maximized.
        let (_, view, note) = parse_all("[window]\nx = 1.0\ny = 2.0\nwidth = 3.0\nheight = 4.0\n");
        assert_eq!((view.window, note), (None, None));
        let (_, view, note) =
            parse_all("[window]\nleft = 1.0\ntop = 2.0\nwidth = 3.0\nheight = 4.0\n");
        assert_eq!(note, None);
        assert_eq!(view.window.map(|w| w.maximized), Some(false));
    }

    /// UIR-37: the History range and charts round-trip by key (entity keys with backslashes and escapes included);
    /// no chart stored stays distinct from no chart left; an invalid series is dropped with a note.
    #[test]
    fn the_history_range_and_charts_round_trip() {
        let r = |metric: &str, entity: &str, source: &str| SeriesRef {
            metric: metric.to_owned(),
            entity: entity.to_owned(),
            source: source.to_owned(),
        };
        for charts in [
            None,
            Some(Vec::new()),
            Some(vec![
                vec![
                    r("cpu.busy", "cpu/pkg0", "pdh"),
                    r("cpu.busy", "cpu/ccd0", "pdh"),
                ],
                vec![r(
                    "gpu.temp",
                    r"gpu/PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\0&0&0&00000000",
                    "adlx",
                )],
                vec![r("disk.read.bytes", "disk/NVMe%20SSD/0001", "pdh")],
            ]),
        ] {
            let view = ViewState {
                history: HistoryView {
                    range: Some("7d".to_owned()),
                    charts,
                    layout: Some(LAYOUT_LANES),
                },
                ..ViewState::default()
            };
            let text = document_text(&Prefs::default(), &view).expect("writable");
            assert_eq!(parse_all(&text), (Prefs::default(), view, None), "{text}");
        }
        let (_, view, note) = parse_all(
            "[history]\ncharts = 2\nchart_0 = [\"cpu.busy cpu/pkg0\"]\nchart_1 = [\"a b c\"]\n",
        );
        assert_eq!(view.history.charts, Some(vec![vec![r("a", "b", "c")]]));
        assert!(note.is_some());
    }

    /// DEC-214: the estimated wall power chart is stored as a chart of one reserved key, in its place, and round-trips.
    /// The text reads as a series key, so that a version without that chart parses it without a note and drops the
    /// chart as one whose series are gone (`app::resolve_charts`): no series can have it, "window" being no entity kind.
    #[test]
    fn the_wall_power_chart_round_trips_as_one_reserved_key() {
        let busy = SeriesRef {
            metric: "cpu.busy".to_owned(),
            entity: "cpu/pkg0".to_owned(),
            source: "pdh".to_owned(),
        };
        let view = ViewState {
            history: HistoryView {
                range: None,
                charts: Some(vec![vec![SeriesRef::wall_power()], vec![busy]]),
                layout: None,
            },
            ..ViewState::default()
        };
        let text = document_text(&Prefs::default(), &view).expect("writable");
        assert!(
            text.contains("chart_0 = [\"power.wall window estimate\"]"),
            "{text}"
        );
        assert_eq!(parse_all(&text), (Prefs::default(), view, None), "{text}");
        assert_eq!(
            SeriesRef::parse("power.wall window estimate"),
            Some(SeriesRef::wall_power())
        );
        assert!(SeriesRef::wall_power().is_wall_power());
        assert!(perfy_model::identity::EntityKey::parse("window").is_err());
    }

    /// DEC-151: the dismissed hardware support lines round-trip through `[support]`; none writes no table, and a key
    /// this version would not write is dropped.
    #[test]
    fn the_dismissed_hardware_support_lines_round_trip() {
        let view = ViewState {
            support_dismissed: ["cpu.facts", "gpu.nvml-unchecked"]
                .map(str::to_owned)
                .into(),
            ..ViewState::default()
        };
        let text = document_text(&Prefs::default(), &view).expect("writable");
        assert!(text.contains("[support]"), "{text}");
        assert_eq!(parse_all(&text), (Prefs::default(), view, None), "{text}");
        let none = document_text(&Prefs::default(), &ViewState::default()).expect("writable");
        assert!(!none.contains("[support]"), "{none}");
        let (_, view, _) =
            parse_all("[support]\ndismissed = [\"cpu.facts\", \"Bad Key\", \"\", \"x/y\"]\n");
        assert_eq!(
            view.support_dismissed.into_iter().collect::<Vec<_>>(),
            ["cpu.facts"]
        );
    }

    /// DEC-208: the declined advice items round-trip through `[advice] declined`; none writes no table; strings that do
    /// not parse and values of another type are dropped with a note, the valid ones kept.
    #[test]
    fn the_declined_advice_items_round_trip() {
        use crate::ui::pages::advice::decline::Declined;
        let d = |date: &str, fingerprint, level| Declined {
            date: date.to_owned(),
            fingerprint,
            level,
        };
        let view = ViewState {
            advice_declined: [
                ("D2 stability watch".to_owned(), d("2026-11-15", 7, 0)),
                ("GAME.vram".to_owned(), d("2026-11-14", u64::MAX, 3)),
                // D-18: a workload item declined as an early signal.
                ("BUILD.cpu".to_owned(), d("2026-11-13", 9, -1)),
            ]
            .into(),
            ..ViewState::default()
        };
        let text = document_text(&Prefs::default(), &view).expect("writable");
        assert!(text.contains("[advice]"), "{text}");
        assert_eq!(parse_all(&text), (Prefs::default(), view, None), "{text}");
        let none = document_text(&Prefs::default(), &ViewState::default()).expect("writable");
        assert!(!none.contains("[advice]"), "{none}");
        let (_, view, note) = parse_all(
            "[advice]\ndeclined = [\"2026-11-15 0000000000000007 0 D1\", \"junk\", \"\"]\n",
        );
        assert_eq!(
            view.advice_declined.keys().collect::<Vec<_>>(),
            ["D1"],
            "the valid line is kept"
        );
        assert!(note.is_some());
        let (_, view, note) = parse_all("[advice]\ndeclined = \"D1\"\n");
        assert!(view.advice_declined.is_empty());
        assert!(note.is_some());
    }

    /// DEC-146: the power supply (a certification and its rated power) and the price per kWh with its unit round-trip
    /// through the `[power]` table, for every certification; not set writes no table, and an older file without one
    /// is "not set".
    #[test]
    fn the_power_setting_round_trips() {
        use perfy_model::power::{Certification, RATED_W_RANGE};
        let certified = |certification, rated_w| PowerSetting {
            psu: PsuChoice::Certified {
                certification,
                rated_w,
            },
            ..PowerSetting::default()
        };
        let mut settings = vec![
            PowerSetting::default(),
            PowerSetting {
                price_per_kwh: Some(0.2516),
                price_unit: "EUR".to_owned(),
                ..certified(Certification::ALL[4], 1000)
            },
            PowerSetting {
                price_per_kwh: Some(31.0),
                price_unit: "ct".to_owned(),
                ..certified(Certification::ALL[2], 850)
            },
        ];
        for certification in Certification::ALL {
            settings.push(certified(certification, 1600));
            settings.push(certified(certification, RATED_W_RANGE.0 as u32));
            settings.push(certified(certification, RATED_W_RANGE.1 as u32));
        }
        for setting in settings {
            let view = ViewState {
                power: setting.clone(),
                ..ViewState::default()
            };
            let text = document_text(&Prefs::default(), &view).expect("writable");
            assert_eq!(text.contains("[power]"), setting != PowerSetting::default());
            assert!(!text.contains("psu ="), "{text}");
            assert_eq!(parse_all(&text), (Prefs::default(), view, None), "{text}");
        }
        let (_, view, note) = parse_all("theme = \"dark\"\n");
        assert_eq!((view.power, note), (PowerSetting::default(), None));
        assert_eq!(PsuChoice::NotSet.psu(), None);
        let psu = certified(Certification::ALL[9], 750)
            .psu
            .psu()
            .expect("a psu");
        assert_eq!(
            (psu.certification(), psu.rated_w()),
            (Some(Certification::ALL[9]), 750.0)
        );
    }

    /// DEC-146: a `[power]` table written before it (PWR-2) is read as the new setting without a note: an 80 PLUS
    /// tier keeps its tier and rated power, "not set" stays so, the price and its unit are kept, and saving
    /// writes the new form only.
    #[test]
    fn an_older_power_setting_is_migrated_without_a_note() {
        use perfy_model::power::{Certification, Tier};
        let titanium = PsuChoice::Certified {
            certification: Certification::Plus80(Tier::Titanium),
            rated_w: 1000,
        };
        let (_, view, note) = parse_all(
            "[power]\npsu = \"tier\"\ntier = \"titanium\"\nrated_w = 1000\nprice_per_kwh = 0.25\nprice_unit = \"EUR\"\n",
        );
        assert_eq!(note, None);
        assert_eq!(view.power.psu, titanium);
        assert_eq!(view.power.price_per_kwh, Some(0.25));
        assert_eq!(view.power.price_unit, "EUR");
        let psu = view.power.psu.psu().expect("a psu");
        assert_eq!(psu.curve().key, "80plus_titanium");
        let saved = document_text(&Prefs::default(), &view).expect("writable");
        assert!(
            !saved.contains("tier =") && !saved.contains("psu ="),
            "{saved}"
        );
        assert_eq!(parse_all(&saved), (Prefs::default(), view, None));
        for tier in Tier::ALL {
            let old = format!(
                "[power]\npsu = \"tier\"\ntier = \"{}\"\nrated_w = 850\n",
                tier.key()
            );
            let (_, view, note) = parse_all(&old);
            assert_eq!(note, None, "{old}");
            assert_eq!(
                view.power.psu,
                PsuChoice::Certified {
                    certification: Certification::Plus80(tier),
                    rated_w: 850
                },
                "{old}"
            );
        }
        let (_, view, note) = parse_all("[power]\npsu = \"not_set\"\nprice_per_kwh = 0.3\n");
        assert_eq!((view.power.psu, note), (PsuChoice::NotSet, None));
    }

    /// A damaged `[power]` table falls back to "not set" (or no price) with a note, never to a guess.
    #[test]
    fn a_damaged_power_setting_is_not_set_with_a_note() {
        for damaged in [
            "[power]\npsu = \"nowhere_9000\"\n",
            "[power]\npsu = \"tier\"\ntier = \"gold\"\n",
            "[power]\npsu = \"tier\"\ntier = \"copper\"\nrated_w = 650\n",
            "[power]\npsu = \"tier\"\ntier = \"gold\"\nrated_w = 50\n",
            "[power]\npsu = \"tier\"\ntier = \"gold\"\nrated_w = -650\n",
            "[power]\ncertification = \"eta_gold\"\n",
            "[power]\ncertification = \"eta_copper\"\nrated_w = 650\n",
            "[power]\ncertification = \"80plus_gold\"\nrated_w = 50\n",
            "[power]\ncertification = \"80plus_gold\"\nrated_w = 5000\n",
            "[power]\ncertification = \"80plus_gold\"\nrated_w = -650\n",
            "[power]\ncertification = \"80plus_gold\"\nrated_w = \"big\"\n",
            "[power]\ncertification = 7\nrated_w = 650\n",
            "[power]\ncertification = \"eta_diamond\"\nrated_w = 1e9\n",
        ] {
            let (_, view, note) = parse_all(damaged);
            assert_eq!(view.power.psu, PsuChoice::NotSet, "{damaged}");
            assert!(note.is_some(), "{damaged}");
        }
        let (_, view, note) = parse_all("[power]\nprice_per_kwh = -1.0\nprice_unit = \"EUR\"\n");
        assert_eq!(view.power.price_per_kwh, None);
        assert!(note.is_some());
        assert_eq!(view.power.price_unit, "EUR");
    }

    /// A typed price reads with a point or a comma, empty is no price, and anything else is refused with a reason;
    /// a unit label is trimmed, without control characters, and bounded.
    #[test]
    fn a_typed_price_and_unit_are_checked() {
        assert_eq!(parse_price("0.25"), Ok(Some(0.25)));
        assert_eq!(parse_price(" 0,2516 "), Ok(Some(0.2516)));
        assert_eq!(parse_price(""), Ok(None));
        for bad in ["abc", "-1", "1e9", "NaN", "inf", "0.2.5"] {
            assert!(parse_price(bad).is_err(), "{bad}");
        }
        assert_eq!(price_unit("  EUR \u{7}"), "EUR");
        assert_eq!(price_unit(&"x".repeat(40)).chars().count(), MAX_PRICE_UNIT);
    }

    /// BC-74: a roaming folder redirected to a share or a network drive gives no store, so the UI never
    /// reads or writes there; the check sees the path before anything else does.
    #[test]
    fn a_redirected_roaming_folder_is_never_used() {
        use perfy_win::netpath;
        use std::ffi::OsStr;
        for share in [
            r"\\127.0.0.1\c$\Users\x\AppData\Roaming",
            r"\\?\UNC\127.0.0.1\c$\x",
            "Roaming",
        ] {
            let store = PrefsStore::user_default_with(Some(OsStr::new(share)), netpath::check);
            assert_eq!(store, None, "{share}");
        }
        let remote = |p: &str| netpath::check_with(p, |_| netpath::DRIVE_REMOTE);
        assert_eq!(
            PrefsStore::user_default_with(Some(OsStr::new(r"Z:\Roaming")), remote),
            None
        );
        let local = PrefsStore::user_default_with(Some(OsStr::new(r"C:\Roaming")), |_| Ok(()));
        assert!(local.is_some_and(|s| s.path().ends_with(r"Perfy\ui.toml")));
    }

    #[test]
    fn the_default_store_is_under_the_roaming_profile() {
        if let Some(store) = PrefsStore::user_default() {
            assert!(store.path().ends_with(r"Perfy\ui.toml"));
        }
    }
}
