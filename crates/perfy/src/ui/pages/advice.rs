//! Advice (docs/design/ui.md §3.7, advisor.md §7, DEC-210, DEC-203, DEC-207): a one-line header ("5 to act on ·
//! computed 3 min ago, at 14:00:00 · Refresh"), chips that filter the list by section, one ranked list of the items
//! to act on (Alert, then Advised, across the setup checks, the workloads and the cross-workload items), then
//! collapsed groups: for information, early signals, all good, not enough data, the changes, annotations and runs,
//! and the details (telemetry window, inventory, inputs read and each workload's evidence). Not applicable items are
//! not shown.
//!
//! Each item is a compact row ([`row`]): its state marker, title, one-line finding (its cause and when evidence, else
//! the first sentence of its summary) and cost; a row expands in place to its summary, steps, purchase, cause, when,
//! evidence, notes, sources, missing inputs and "Why?". The grouping and the order are [`groups`], which
//! `perfy report` shares.
//!
//! The document comes from the collector (`Advice`, wire v2); every string in it is external input and is
//! escaped (`perfy_model::sanitize`) before it is shown. Each shown value has an accessible name of the form
//! `<item id> <part>` (`D1 state`, `GAME.display finding`), which the behaviour tests read.
//!
//! The answer's age is on the wall clock in the header ("computed 3 min ago, at 14:00:00", with a warning dot
//! after [`OLD_AFTER_US`]): the service computes the advice in the background (ADVICE-BG) and its `at` is when.
//! Before the service's first result the page says "Advice is being prepared" (not an error) and asks again every
//! [`PREPARING_RETRY_US`]; a real time-out keeps the busy handling. The page asks again when it opens on an answer
//! older than [`REFRESH_AFTER_US`], and drops an answer received over an earlier connection.

pub mod decline;
pub mod groups;
pub mod row;

use crate::ui::app::App;
use crate::ui::format::with_unit;
use crate::ui::glossary;
use crate::ui::pages::history::ViewChange;
use crate::ui::source::{Command, SourceError};
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use groups::{Entry, Group, Section};
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_wire::advice::{
    AdviceItem, AdviceReply, EventKind, ItemCost, ItemSeverity, ItemState, WorkloadBlock,
};

/// Longest shown string, bytes.
const MAX_SHOWN: usize = 1100;

/// An answer older than this is led by a warning dot, µs (75 min). While a window asks for it, the service
/// evaluates the advice again 60 minutes after its last evaluation at the latest (DEC-215), and the window asks
/// every [`BACKGROUND_PERIOD_US`]: a current answer can be a few minutes more than an hour old.
pub const OLD_AFTER_US: i64 = 4_500_000_000;
/// The page asks again when it opens on an answer older than this, µs (10 min).
pub const REFRESH_AFTER_US: i64 = 600_000_000;

/// ADVICE-BADGE: the window asks for the advice in the background, on every page, after this long since its last
/// request, µs (2 min). The service evaluates the advice when a client asks for it and its inputs changed (DEC-215:
/// a configuration change within seconds, ended sessions and episodes within about 10 minutes, otherwise 60 minutes
/// after the last evaluation; nothing while no client asks), so the side-bar count follows a new result within
/// this delay.
pub const BACKGROUND_PERIOD_US: i64 = 120_000_000;

/// While the service prepares its first result, the page asks again after this, µs (3 s).
pub const PREPARING_RETRY_US: i64 = 3_000_000;
/// What the page says while the service prepares its first result.
pub const PREPARING: &str = "Advice is being prepared";
/// The line under it.
pub const PREPARING_NOTE: &str = "The Perfy service computes the advice in the background when a Perfy window asks \
                                  for it; it shows here when it is ready. While a window is open, it is computed \
                                  again when what it reads changes, and at least once an hour.";

/// The accessible name of the notice under the answer's age while the service relabels the stored seconds (LD-05).
pub const RELABEL_NOTICE: &str = "Advice relabel";

/// The note shown while the advice is loaded again after a reconnection.
pub const RECONNECTED: &str =
    "The advice from before the reconnection was cleared; it is loaded again";

/// The button of an item whose rule a lesson of Know your PC explains (DEC-157).
pub const WHY: &str = "Why?";

/// The note on numbers inside the collector's texts while the window writes a decimal comma (UIF-46, until UIR-49).
pub const DECIMAL_POINT_NOTE: &str = "Numbers inside advice texts use a decimal point.";

fn safe(text: &str) -> String {
    sanitize::text(text, MAX_SHOWN)
}

/// The Advice page's state: the latest answer, the request in flight and the filter.
#[derive(Debug, Clone, Default)]
pub struct AdviceState {
    /// The request in flight and the connection it went over (`Model::connected_at`).
    pending: Option<(u64, Option<Timestamp>)>,
    pub data: Option<Result<AdviceReply, SourceError>>,
    /// The connection the answer came over.
    answered_on: Option<Option<Timestamp>>,
    /// The section the list shows (its chip); `None`: every section.
    pub section: Option<Section>,
    /// The rows open in place, by [`open_key`].
    pub open: std::collections::BTreeSet<String>,
    /// The item an "After" link asked for: its group, opened in the next frame, and its [`open_key`], scrolled to.
    pub reveal: Option<(Group, String)>,
    /// Event kinds hidden from the change list (Change, Annotation, Run; LUI-46).
    pub hidden_events: [bool; 3],
    /// Why the page holds no answer, until the next answer.
    pub note: Option<&'static str>,
    /// The last frame the page was drawn in: a gap means the page was opened again.
    last_frame: Option<u64>,
    /// When the last request was sent, on the UI clock and on the monotonic clock (the "being prepared" retry
    /// waits for either to pass [`PREPARING_RETRY_US`]: the UI clock is frozen in some tests).
    asked_at: Option<(Timestamp, std::time::Instant)>,
    /// LC-06: the time of a "Refresh advice" click whose answer has not arrived: the request carries it (the
    /// service evaluates the advice as of that time, reading the machine again), and the retries while the service
    /// prepares it carry the same time. The answer already shown stays until the new one arrives.
    pub refresh_at: Option<Timestamp>,
}

impl AdviceState {
    /// Takes the answer to the request in flight; other answers are ignored.
    pub fn accept(&mut self, request: u64, result: Result<AdviceReply, SourceError>) -> bool {
        match self.pending {
            Some((id, on)) if id == request => {
                self.pending = None;
                let preparing =
                    matches!(&result, Err(e) if e.kind == crate::ui::source::ErrorKind::Preparing);
                if preparing && self.refresh_at.is_some() && matches!(self.data, Some(Ok(_))) {
                    return true;
                }
                self.refresh_at = None;
                self.data = Some(result);
                self.answered_on = Some(on);
                self.note = None;
                true
            }
            _ => false,
        }
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Whether the service is still preparing its first result.
    pub fn is_preparing(&self) -> bool {
        matches!(&self.data, Some(Err(e)) if e.kind == crate::ui::source::ErrorKind::Preparing)
    }

    /// Whether the page asks the collector now: it holds no answer and none is in flight, or it was just opened on
    /// an answer older than [`REFRESH_AFTER_US`] (UIR-33).
    pub fn needs_request(&self, now: Timestamp, opened: bool) -> bool {
        if self.is_pending() {
            return false;
        }
        // LC-06: a refresh in preparation is asked for again, with the same time.
        if self.refresh_at.is_some() {
            return self.asked_at.is_none_or(|(t, i)| {
                now.micros_since(t).abs() >= PREPARING_RETRY_US
                    || i128::try_from(i.elapsed().as_micros()).unwrap_or(i128::MAX)
                        >= i128::from(PREPARING_RETRY_US)
            });
        }
        match &self.data {
            None => true,
            Some(Ok(r)) => opened && now.micros_since(r.at) > REFRESH_AFTER_US,
            // ADVICE-BG: asked again until the service's first result is ready.
            Some(Err(e)) if e.kind == crate::ui::source::ErrorKind::Preparing => {
                self.asked_at.is_none_or(|(t, i)| {
                    now.micros_since(t).abs() >= PREPARING_RETRY_US
                        || i128::try_from(i.elapsed().as_micros()).unwrap_or(i128::MAX)
                            >= i128::from(PREPARING_RETRY_US)
                })
            }
            Some(Err(_)) => false,
        }
    }

    /// ADVICE-BADGE: whether the window asks now, whatever the page: [`Self::needs_request`] (nothing known, the
    /// service still preparing), or the last request is older than [`BACKGROUND_PERIOD_US`] (a new result, or a
    /// retry after an error).
    pub fn background_due(&self, now: Timestamp, connected_at: Option<Timestamp>) -> bool {
        if self.is_pending() {
            return false;
        }
        // An answer of an earlier connection is kept for the pages that read it (Compare's anchors) and replaced.
        let earlier =
            connected_at.is_some() && self.answered_on.is_some_and(|on| on != connected_at);
        earlier
            || self.needs_request(now, false)
            || self.asked_at.is_some_and(|(t, i)| {
                now.micros_since(t) >= BACKGROUND_PERIOD_US
                    || i128::try_from(i.elapsed().as_micros()).unwrap_or(i128::MAX)
                        >= i128::from(BACKGROUND_PERIOD_US)
            })
    }

    /// The answer, when it came over the connection established at `connected_at`.
    pub fn current_reply(&self, connected_at: Option<Timestamp>) -> Option<&AdviceReply> {
        match (&self.data, self.answered_on) {
            (Some(Ok(reply)), Some(on)) if on == connected_at => Some(reply),
            _ => None,
        }
    }

    /// Drops an answer received over another connection than `connected_at` (a connected session's start), with
    /// a note; returns whether it did.
    pub fn drop_if_reconnected(&mut self, connected_at: Option<Timestamp>) -> bool {
        match self.answered_on {
            Some(on) if self.data.is_some() && connected_at.is_some() && on != connected_at => {
                self.data = None;
                self.answered_on = None;
                self.note = Some(RECONNECTED);
                true
            }
            _ => false,
        }
    }
}

/// Asks the collector for the advice (also used by Compare for its anchors).
pub(crate) fn request(app: &mut App) {
    let id = app.request_id();
    app.advice.pending = Some((id, app.model.connected_at));
    app.advice.asked_at = Some((app.clock.now_utc(), std::time::Instant::now()));
    app.send(Command::Advice {
        request: id,
        at: app.advice.refresh_at,
    });
}

/// "Refresh advice" (LC-06): asks for the advice as of now, which the service evaluates after reading the facts a
/// user fixes in Windows again, instead of answering with the result it kept.
pub(crate) fn refresh(app: &mut App) {
    app.advice.refresh_at = Some(app.clock.now_utc());
    request(app);
}

/// ADVICE-BADGE: keeps the advice fresh for the side-bar count. Called once per frame by the shell, on every page:
/// asks the collector when [`AdviceState::background_due`].
pub(crate) fn keep_fresh(app: &mut App) {
    if !app.model.is_connected() {
        return;
    }
    if app
        .advice
        .background_due(app.clock.now_utc(), app.model.connected_at)
    {
        request(app);
    }
}

/// The side-bar count of the Advice entry (ADVICE-BADGE): the items to act on and, of them, the alerts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Badge {
    pub acting: usize,
    pub alerts: usize,
}

impl Badge {
    /// The count in the entry's label: "(5)", "(99+)" above 99.
    pub fn text(&self) -> String {
        if self.acting > 99 {
            "(99+)".to_owned()
        } else {
            format!("({})", self.acting)
        }
    }

    /// The accessible name of the entry: "Advice, 5 items to act on, 1 alert".
    pub fn name(&self) -> String {
        let items = if self.acting == 1 { "item" } else { "items" };
        let mut name = format!("Advice, {} {items} to act on", self.acting);
        if self.alerts > 0 {
            let alerts = if self.alerts == 1 { "alert" } else { "alerts" };
            name.push_str(&format!(", {} {alerts}", self.alerts));
        }
        name
    }
}

/// The count to show next to Advice in the side bar: the items in state Alert or Advised ([`to_act_on`]) that are
/// not declined,
/// from an answer received over the current connection. `None` (no count) at 0, while no answer is known, for an
/// error, while disconnected or reconnecting, and for an answer of an earlier connection (so for the instant between
/// a new connection and its first answer, the one absence that cannot be avoided without showing an old count).
pub fn badge(app: &App) -> Option<Badge> {
    // LC-15: an answer received over the current connection is current whether or not the live ring is still being
    // replayed (it does not depend on the ring): the count stays through the first seconds of a connection.
    if !app.model.is_connected() {
        return None;
    }
    let reply = app.advice.current_reply(app.model.connected_at)?;
    // DEC-208: a declined item is not counted.
    let list = acting(reply, &app.view.advice_declined);
    let alerts = list
        .iter()
        .filter(|e| e.item.state == ItemState::Alert)
        .count();
    (!list.is_empty()).then_some(Badge {
        acting: list.len(),
        alerts,
    })
}

/// The workload name of a code (analytics.md §4), as `perfy report` writes it.
pub fn workload_name(code: u8) -> &'static str {
    perfy_analyze::workload::Workload::from_code(code).map_or("workload", |w| w.name())
}

/// `advised (Warning, cost free, confidence high, score 0.102)`, as `perfy report` writes it.
pub fn state_line(item: &AdviceItem) -> String {
    let mut parts = details(item);
    if let Some(s) = item.score {
        parts.push(format!("score {s:.3}"));
    }
    let state = safe(item.state_text.as_str());
    if parts.is_empty() {
        state
    } else {
        format!("{state} ({})", parts.join(", "))
    }
}

/// Severity, cost and confidence of an item: "Warning", "cost free", "confidence high".
fn details(item: &AdviceItem) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = item.severity {
        parts.push(glossary::severity(s).to_owned());
    }
    if let Some(c) = item.cost {
        parts.push(format!("cost {}", glossary::cost(c)));
    }
    if let Some(c) = item.confidence {
        parts.push(format!(
            "confidence {}",
            glossary::item_confidence(c).to_lowercase()
        ));
    }
    parts
}

/// The details line of a card (LUI-44): [`details`] without an Info or Warning severity, which repeats what the
/// state chip says (a red "Alert" chip above "Warning" read as a contradiction); a Critical severity stays. The full
/// line, severity included, is the hover text.
fn card_details(item: &AdviceItem) -> (Vec<String>, Vec<String>) {
    let all = details(item);
    let shown = match item.severity {
        Some(s) if s != ItemSeverity::Critical => all.iter().skip(1).cloned().collect(),
        _ => all.clone(),
    };
    (shown, all)
}

/// `text` with a capital first letter ("cost free, ..." → "Cost free, ...").
fn sentence(text: &str) -> String {
    let mut c = text.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// Whether an item asks for action: state Alert or Advised (DEC-203: an early signal is information). The one
/// predicate of the page's list, its "n to act on" count, the chips and the side-bar badge, so the numbers always
/// agree (ADVICE-BADGE).
pub fn to_act_on(item: &AdviceItem) -> bool {
    matches!(item.state, ItemState::Alert | ItemState::Advised)
}

/// The items of `reply` to act on that are not declined (DEC-208), ranked ([`groups::ranked`]).
pub fn acting<'a>(reply: &'a AdviceReply, declines: &decline::Declines) -> Vec<Entry<'a>> {
    groups::ranked(
        groups::entries(reply)
            .into_iter()
            .filter(|e| group_of(e.item, declines) == Group::ToActOn)
            .collect(),
    )
}

/// The group of an item on the page and in the report: its state's ([`groups::group`]), or Declined while a
/// decline of it holds ([`decline::holding`]) and it would be a row (to act on, information or an early signal).
pub fn group_of(item: &AdviceItem, declines: &decline::Declines) -> Group {
    let group = groups::group(item);
    let row = matches!(
        group,
        Group::ToActOn | Group::Information | Group::EarlySignals
    );
    if row && decline::holding(declines, item).is_some() {
        Group::Declined
    } else {
        group
    }
}

/// The key of a row in [`AdviceState::open`]: its section and item id (two items of one id in one section open
/// together).
pub fn open_key(entry: &Entry<'_>) -> String {
    format!("{}/{}", entry.section.key(), entry.item.id.as_str())
}

/// Every item of a reply.
pub(crate) fn all_items(reply: &AdviceReply) -> impl Iterator<Item = &AdviceItem> {
    reply
        .day0
        .iter()
        .chain(reply.workloads.iter().flat_map(|w| w.items.iter()))
        .chain(reply.cross.iter())
}

/// The title of the item with rule id `id` in `reply` (LC-08: a rule id is not the shown name of an item), else the
/// title of the setup check of that id ("D4" is "Commit pressure"); the id itself only when neither names it.
pub fn title_of(reply: &AdviceReply, id: &str) -> String {
    all_items(reply)
        .find(|i| i.id.as_str() == id)
        .map(|i| i.title.as_str().to_owned())
        .or_else(|| {
            perfy_analyze::advice::RuleId::ALL
                .iter()
                .find(|r| r.code() == id)
                .map(|r| r.title().to_owned())
        })
        .unwrap_or_else(|| id.to_owned())
}

/// The hover text of the count: how the list is ordered.
pub const ORDER_REASON: &str = "Alerts first, then advice; within each, the cheapest to act on first, then by how much \
                                of the time it limited the workload, how severe it is and how sure Perfy is";

/// What a card needs to link to the data behind it: the window to show in History and the hover text saying which,
/// and the workload whose sessions "Show sessions" opens (`None`: every workload).
type HistoryLink = ((Timestamp, Timestamp), String, Option<u8>);

/// The id of the egui temporary value that carries a click on "Show sessions" to [`show`] (ui.md §12).
fn sessions_request_id() -> egui::Id {
    egui::Id::unique("advice-show-sessions")
}

/// The key of a "Why?" click: the lesson to open on Know your PC.
fn learn_request_id() -> egui::Id {
    egui::Id::unique("perfy-advice-learn-request")
}

/// The key of a "Decline" click: the item's [`decline::key`].
fn decline_request_id() -> egui::Id {
    egui::Id::unique("perfy-advice-decline-request")
}

/// The key of an "Undo" click under Declined: the item's [`decline::key`].
fn undo_request_id() -> egui::Id {
    egui::Id::unique("perfy-advice-undo-request")
}

/// The button of an open row that declines its item (DEC-208).
pub const DECLINE: &str = "Decline";
/// The button of a declined item that brings it back.
pub const UNDO: &str = "Undo";

/// The id of the egui temporary value that carries a click on "Show in Measurements" to [`show`] (ADV-H).
fn history_request_id() -> egui::Id {
    egui::Id::unique("advice-show-in-history")
}

/// The data period line of an item: the evidence the analysis adds to every telemetry item (ADV-H).
fn data_period(item: &AdviceItem) -> Option<String> {
    let source = format!(
        "telemetry {}",
        perfy_analyze::advice::workload_history::DATA_PERIOD
    );
    item.evidence
        .iter()
        .find(|e| e.source.as_str() == source)
        .map(|e| safe(e.value.as_str()))
}

/// The source name of an evidence line that cites a `gpu.proc.first.*` or `gpu.proc.second.*` series (N4-DSR-G-02):
/// the process such a line names is taken from either rank (the AI process is the AI holder with the most local
/// memory, N4-COL-08), so the source is named by the series family, not by the rank's live label ("Largest user's
/// VRAM"). `None` for any other series.
fn process_memory_label(series: &str) -> Option<&'static str> {
    let field = series
        .strip_prefix("gpu.proc.first.")
        .or_else(|| series.strip_prefix("gpu.proc.second."))?;
    match field {
        "local" => Some("VRAM of one process"),
        "non_local" => Some("Shared memory of one process"),
        "pid" => Some("GPU memory user (PID)"),
        _ => None,
    }
}

/// An evidence source in words (H2-07): "telemetry mem.commit" is "Commit charge", "inventory memory.0.speed" is
/// "Memory module 1 speed", "fact vsync_quantised" is "Vsync quantised"; a text of another shape ("telemetry data
/// period", "System log at ...") is kept.
pub fn evidence_label(source: &str) -> String {
    let humanise = |name: &str| {
        let spaced = name.replace('_', " ");
        let mut chars = spaced.chars();
        chars
            .next()
            .map(|c| c.to_uppercase().chain(chars).collect())
            .unwrap_or_default()
    };
    if let Some(key) = source.strip_prefix("inventory ")
        && !key.contains(' ')
    {
        return sentence(&crate::ui::pages::sensors::inventory_key_name(key));
    }
    if let Some(rest) = source.strip_prefix("telemetry ") {
        let (series, more) = rest.split_once(' ').unwrap_or((rest, ""));
        if series.contains('.') {
            let label = process_memory_label(series)
                .map_or_else(|| crate::ui::model::metric_label(series, ""), str::to_owned);
            if label != series {
                return if more.is_empty() {
                    label
                } else {
                    format!("{label} {more}")
                };
            }
            return source.to_owned();
        }
        return sentence(rest);
    }
    if let Some(name) = source
        .strip_prefix("fact ")
        .or_else(|| source.strip_prefix("derived "))
    {
        return humanise(name);
    }
    if let Some(rest) = source.strip_prefix("change ")
        && let Some((key, at)) = rest.split_once(" at ")
        && !key.contains(' ')
    {
        return format!(
            "Change of {} at {at}",
            crate::ui::pages::sensors::inventory_key_name(key).to_lowercase()
        );
    }
    source.to_owned()
}

/// The cost of a row: "Free", "Low cost", "Medium cost", "High cost"; empty without a cost class.
pub fn cost_text(item: &AdviceItem) -> String {
    match item.cost {
        None => String::new(),
        Some(ItemCost::Free) => "Free".to_owned(),
        Some(c) => format!("{} cost", sentence(glossary::cost(c))),
    }
}

/// The links of a row: the telemetry items (a workload's items and the cross-workload items) link to the answer's
/// window and to the sessions of their workload (every workload for a cross-workload item); the setup checks have
/// none.
fn link_of(app: &App, reply: &AdviceReply, section: Section) -> Option<HistoryLink> {
    let workload = match section {
        Section::Setup => return None,
        Section::Workload(w) => Some(w),
        Section::Cross => None,
    };
    let p = &app.profile;
    Some((
        (reply.from, reply.to),
        format!(
            "Show the telemetry window the advice was built from ({} to {}) in Measurements",
            p.date(reply.from),
            p.date(reply.to)
        ),
        workload,
    ))
}

/// The id of an item that an "After" link reveals: the target item's id, carried to [`show`].
fn reveal_request_id() -> egui::Id {
    egui::Id::unique("perfy-advice-reveal-request")
}

/// One value of the facts of an open row: plain text, or the titles of the items it follows, each a link when the
/// item is on the page.
enum Fact {
    Text(String),
    After(Vec<(String, Option<String>)>),
}

/// The facts of an open row as label and value lines in two columns, the labels in the weak colour and as wide as
/// the widest; each value wraps in its own column and is a node named "<id> <part>".
fn facts(ui: &mut egui::Ui, id: &str, lines: &[(&str, &str, Fact)]) {
    if lines.is_empty() {
        return;
    }
    let weak = ui.visuals().weak_text_color();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let label_w = lines
        .iter()
        .map(|(label, _, _)| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), weak)
                .size()
                .x
        })
        .fold(0.0, f32::max);
    for (label, part, value) in lines {
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(label_w, ui.text_style_height(&egui::TextStyle::Body)),
                egui::Layout::left_to_right(egui::Align::Min),
                |ui| {
                    ui.set_min_width(label_w);
                    ui.label(RichText::new(*label).color(weak));
                },
            );
            let name = format!("{id} {part}");
            match value {
                Fact::Text(text) => {
                    let r = ui.add(egui::Label::new(text.as_str()).wrap());
                    r.widget_info(|| {
                        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, &name);
                        info.current_text_value = Some(text.clone());
                        info
                    });
                }
                Fact::After(items) => {
                    // On the line of the label (a wrapped row centres its items lower); the titles are few.
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let whole: Vec<&str> = items.iter().map(|(t, _)| t.as_str()).collect();
                        let whole = whole.join(", ");
                        for (n, (title, target)) in items.iter().enumerate() {
                            if n > 0 {
                                ui.label(", ");
                            }
                            match target {
                                Some(target) => {
                                    let r =
                                        widgets::link(ui, title).on_hover_text("Opens this item");
                                    if r.clicked() {
                                        ui.ctx().data_mut(|d| {
                                            d.insert_temp(reveal_request_id(), target.clone())
                                        });
                                    }
                                }
                                None => {
                                    ui.label(title.as_str());
                                }
                            }
                        }
                        // The whole list as one named value, for screen readers and tests.
                        let r = ui.allocate_response(egui::Vec2::ZERO, egui::Sense::hover());
                        r.widget_info(|| {
                            let mut info =
                                egui::WidgetInfo::labeled(egui::Role::Unknown, true, &name);
                            info.current_text_value = Some(whole.clone());
                            info
                        });
                    });
                }
            }
        });
    }
}

/// A small label in the weak colour above a part of an open row ("What to do").
fn part_label(ui: &mut egui::Ui, text: &str) {
    let look = crate::ui::look::current(ui.ctx());
    ui.add_space(look.space.xs);
    ui.label(
        RichText::new(text)
            .size(look.scale.caption)
            .color(ui.visuals().weak_text_color()),
    );
}

/// The open part of a row, under its summary (DEC-210): the data period; the cause, the episodes, the items it
/// follows and what decides a waiting item as label and value lines; "What to do" over the numbered steps, the
/// purchase and its ceiling; the notes in the weak colour; the collapsed evidence, sources and missing inputs; then
/// a row of "Decline", "Why?" and the links, the cost and confidence at its right in the weak colour.
fn row_content(
    ui: &mut egui::Ui,
    reply: &AdviceReply,
    entry: &Entry<'_>,
    group: Group,
    link: Option<&HistoryLink>,
    why: Option<&str>,
    on_page: &dyn Fn(&str) -> bool,
) {
    let item = entry.item;
    let id = safe(item.id.as_str());
    let name = safe(item.title.as_str());
    let weak = ui.visuals().weak_text_color();
    // An early signal's row already says what its data is.
    if group != Group::EarlySignals
        && let Some(p) = data_period(item)
    {
        let text = format!("Based on {p}");
        widgets::named_value_coloured(ui, &format!("{id} data period"), &text, weak);
    }
    let mut lines: Vec<(&str, &str, Fact)> = Vec::new();
    // DEC-206: the cause and the episodes, lifted out of the evidence.
    if let Some(c) = groups::cause(item) {
        lines.push(("Cause", "cause", Fact::Text(safe(c))));
    }
    if let Some(w) = groups::when(item) {
        lines.push(("When", "when", Fact::Text(safe(w))));
    }
    if !item.after.is_empty() {
        // LC-08: the items it follows by their titles, each a link to the item when it is on the page.
        let after = item
            .after
            .iter()
            .map(|a| {
                let target = on_page(a.as_str()).then(|| a.as_str().to_owned());
                (safe(&title_of(reply, a.as_str())), target)
            })
            .collect();
        lines.push(("After", "after", Fact::After(after)));
    }
    if item.state == ItemState::InsufficientEvidence && !item.missing.is_empty() {
        let missing: Vec<String> = item.missing.iter().map(|m| safe(m.as_str())).collect();
        lines.push((
            "Next",
            "next",
            Fact::Text(format!("decided once Perfy reads {}", missing.join("; "))),
        ));
    }
    facts(ui, &id, &lines);
    if !item.actions.is_empty() || item.purchase.is_some() || item.ceiling.is_some() {
        part_label(ui, "What to do");
    }
    for (n, a) in item.actions.iter().enumerate() {
        widgets::named_value(
            ui,
            &format!("{id} action {}", n + 1),
            &format!("{}. {}", n + 1, safe(a.as_str())),
            false,
        );
    }
    if let Some(p) = &item.purchase {
        widgets::named_value(
            ui,
            &format!("{id} purchase"),
            &format!("Purchase: {}", safe(p.as_str())),
            false,
        );
    }
    if let Some(c) = &item.ceiling {
        widgets::named_value(
            ui,
            &format!("{id} ceiling"),
            &format!("Ceiling: {}", safe(c.as_str())),
            false,
        );
    }
    if !item.notes.is_empty() {
        ui.add_space(2.0);
    }
    for (n, note) in item.notes.iter().enumerate() {
        widgets::named_value_coloured(
            ui,
            &format!("{id} notes {}", n + 1),
            &safe(note.as_str()),
            weak,
        );
    }
    let lists: [(&str, Vec<String>); 3] = [
        (
            "Evidence",
            item.evidence
                .iter()
                .filter(|e| !groups::is_cause_or_when(e.source.as_str()))
                .map(|e| {
                    format!(
                        "{}: {}",
                        evidence_label(&safe(e.source.as_str())),
                        safe(e.value.as_str())
                    )
                })
                .collect(),
        ),
        (
            "Sources",
            item.sources.iter().map(|m| safe(m.as_str())).collect(),
        ),
        (
            "Missing inputs",
            item.missing.iter().map(|m| safe(m.as_str())).collect(),
        ),
    ];
    for (title, lines) in lists {
        if lines.is_empty() {
            continue;
        }
        // LC-08: the accessible name names the item by its title ("Evidence of BIOS update (3)"); the row above
        // already says which item it is, so the header shows "Evidence (3)".
        let whole = format!("{title} of {name} ({})", lines.len());
        let header = egui::CollapsingHeader::new(format!("{title} ({})", lines.len()))
            .id_salt(("advice-list", entry.section, entry.index, title))
            .show(ui, |ui| {
                for (n, l) in lines.iter().enumerate() {
                    widgets::named_value(
                        ui,
                        &format!("{id} {} {}", title.to_lowercase(), n + 1),
                        l,
                        false,
                    );
                }
            });
        widgets::whole_header_name(&header.header_response, &whole);
    }
    // DEC-208 "Decline", DEC-157 "Why?" and the data behind a telemetry item on a row of their own that wraps
    // (BC-305); the cost and confidence at its right in the weak colour, or on a line of its own when they do not
    // fit beside the buttons.
    let (parts, all) = card_details(item);
    let details = sentence(&parts.join(", "));
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        let r = ui.small_button(DECLINE).on_hover_text(
            "Hides this item until its finding changes (another device or a higher severity); Undo under Declined \
             brings it back",
        );
        r.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{id} decline"))
        });
        if r.clicked() {
            ui.ctx()
                .data_mut(|d| d.insert_temp(decline_request_id(), decline::key(item)));
        }
        if let Some(lesson) = why {
            let r = ui.small_button(WHY).on_hover_text(
                "Opens the topic of Know your PC that explains what this item checks",
            );
            r.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{id} why"))
            });
            if r.clicked() {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(learn_request_id(), lesson.to_owned()));
            }
        }
        if let Some((window, hover, workload)) = link {
            if ui
                .small_button("Show in Measurements")
                .on_hover_text(hover)
                .clicked()
            {
                ui.ctx().data_mut(|d| {
                    d.insert_temp(history_request_id(), (window.0.micros(), window.1.micros()))
                });
            }
            // The evidence link (ui.md §3.7, §12): the sessions behind the item, those of its workload in the
            // telemetry window (the exact range of one item is not on the wire).
            let whose = workload.map_or_else(
                || "every workload".to_owned(),
                |w| format!("the {} workload", glossary::workload_code(w)),
            );
            if ui
                .small_button("Show sessions")
                .on_hover_text(format!(
                    "Show the sessions of {whose} in the telemetry window on Sessions & events"
                ))
                .clicked()
            {
                ui.ctx().data_mut(|d| {
                    d.insert_temp(
                        sessions_request_id(),
                        (window.0.micros(), window.1.micros(), *workload),
                    )
                });
            }
        }
        if details.is_empty() {
            return;
        }
        let font = egui::TextStyle::Body.resolve(ui.style());
        let width = ui
            .painter()
            .layout_no_wrap(details.clone(), font, weak)
            .size()
            .x;
        if ui.available_size_before_wrap().x < width + 16.0 {
            ui.end_row();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            widgets::named_value_coloured(ui, &format!("{id} details"), &details, weak)
                .on_hover_text(sentence(&all.join(", ")));
        });
    });
}

/// Draws `list` as rows in a card, each open in place when [`AdviceState::open`] holds its key; returns the keys of
/// the rows clicked. `with_section`: the list mixes sections, so each row names its section with its cost. An open
/// row shows its summary in place of its one-line finding. `on_page` says whether an item id is on the page (an
/// "After" link); the row whose key is `reveal` is scrolled into view.
#[allow(clippy::too_many_arguments)]
fn rows(
    ui: &mut egui::Ui,
    app: &App,
    reply: &AdviceReply,
    list: &[Entry<'_>],
    group: Group,
    with_section: bool,
    on_page: &dyn Fn(&str) -> bool,
    reveal: Option<&str>,
) -> Vec<String> {
    let inputs = crate::ui::pages::learn::Inputs::of(app);
    let machine = inputs.machine();
    let lessons = crate::ui::learn::catalogue();
    let mut clicked = Vec::new();
    crate::ui::kit::card_frame(ui)
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (n, e) in list.iter().enumerate() {
                if n > 0 {
                    ui.separator();
                }
                let key = open_key(e);
                let open = app.advice.open.contains(&key);
                let id = safe(e.item.id.as_str());
                let title = safe(e.item.title.as_str());
                let finding = safe(&groups::finding(e.item));
                let summary = safe(e.item.summary.as_str());
                let second = if open && !summary.is_empty() {
                    &summary
                } else {
                    &finding
                };
                let cost = cost_text(e.item);
                let meta = match (with_section, cost.is_empty()) {
                    (true, true) => e.section.name(),
                    (true, false) => format!("{} \u{b7} {cost}", e.section.name()),
                    (false, _) => cost,
                };
                let period = (group == Group::EarlySignals)
                    .then(|| data_period(e.item))
                    .flatten()
                    .map(|p| format!("Based on {p}"));
                let r = row::row(
                    ui,
                    ("advice-row", group, e.section, e.index),
                    &row::Row {
                        id: &id,
                        title: &title,
                        state: e.item.state,
                        severity: e.item.severity,
                        finding: second,
                        meta: &meta,
                        extra: period.as_deref().map(|p| ("data period", p)),
                    },
                    Some(open),
                );
                if r.clicked() {
                    clicked.push(key.clone());
                }
                if reveal == Some(key.as_str()) {
                    r.scroll_to_me(Some(egui::Align::TOP));
                }
                if open {
                    let why = lessons
                        .for_rule(&machine, crate::ui::learn::rule_of(e.item.id.as_str()))
                        .map(|l| l.id.as_str());
                    let link = link_of(app, reply, e.section);
                    let indent = row::content_indent(ui) as i8;
                    egui::Frame::new()
                        .inner_margin(egui::Margin {
                            left: indent,
                            right: 8,
                            top: 0,
                            bottom: 8,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            row_content(ui, reply, e, group, link.as_ref(), why, on_page);
                        });
                }
            }
        });
    clicked
}

/// The Declined group (DEC-208): one line per declined item, "Undo" then the marker and "<title>: declined on
/// 2026-11-15" (named "<id> declined"; the button "<id> undo").
fn declined_lines(ui: &mut egui::Ui, list: &[Entry<'_>], declines: &decline::Declines) {
    for e in list {
        let id = safe(e.item.id.as_str());
        let date = decline::holding(declines, e.item).map_or_else(String::new, |d| safe(&d.date));
        let text = format!("{}: declined on {date}", safe(e.item.title.as_str()));
        ui.horizontal(|ui| {
            let r = ui
                .small_button(UNDO)
                .on_hover_text("Brings this item back to the advice");
            r.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{id} undo"))
            });
            if r.clicked() {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(undo_request_id(), decline::key(e.item)));
            }
            let _ = row::line(
                ui,
                &id,
                "declined",
                e.item.state,
                e.item.severity,
                true,
                &text,
                "",
            );
        });
    }
}

/// Draws `list` as one line each ("All good", "Not enough data"): the marker, then "<title>: <finding>", cut to the
/// width (the whole text and, for a waiting item, what decides it in the hover text); named "<id> <part>".
fn lines(ui: &mut egui::Ui, list: &[Entry<'_>], part: &str, reveal: Option<&str>) {
    for e in list {
        let id = safe(e.item.id.as_str());
        let text = format!(
            "{}: {}",
            safe(e.item.title.as_str()),
            safe(&groups::finding(e.item))
        );
        let hover = if e.item.missing.is_empty() {
            String::new()
        } else {
            let missing: Vec<String> = e.item.missing.iter().map(|m| safe(m.as_str())).collect();
            format!("Decided once Perfy reads {}", missing.join("; "))
        };
        let r = row::line(
            ui,
            &id,
            part,
            e.item.state,
            e.item.severity,
            false,
            &text,
            &hover,
        );
        if reveal == Some(open_key(e).as_str()) {
            r.scroll_to_me(Some(egui::Align::TOP));
        }
    }
}

/// "Limited 40.6 %, Capped 40.0 %", with the codes for the hover text; a device named from the inventory (LUI-07),
/// and shares that round to 0.0 % left out of the shown text (LUI-30).
fn shares(app: &App, list: &[perfy_wire::advice::Share]) -> (String, String) {
    let p = &app.profile;
    let devices = app.model.device_names();
    let mut shown = Vec::with_capacity(list.len());
    let mut codes = Vec::with_capacity(list.len());
    for s in list {
        let raw = safe(s.name.as_str());
        let (name, code) = glossary::share_name_with(&raw, &devices);
        codes.push(code.unwrap_or(raw));
        if glossary::negligible_share(s.share) {
            continue;
        }
        shown.push(format!(
            "{name} {}",
            with_unit(&p.number(f64::from(s.share) * 100.0, 1), "%")
        ));
    }
    (shown.join(", "), codes.join(", "))
}

/// "4 sessions, 16 h 00 min on 4 days": the time as a duration (a 47-second AI time read "0.0 h", LUI-11, BC-321),
/// its parts joined by no-break spaces (BC-225); no session count for Other, which forms no sessions
/// (`perfy_analyze::session`), so its time does not stand next to "0 sessions".
pub fn evidence_text(p: &crate::ui::format::FormatProfile, w: &WorkloadBlock) -> String {
    let time = p.duration(w.seconds as f64);
    let days = format!("{} {}", w.days, if w.days == 1 { "day" } else { "days" });
    if perfy_analyze::workload::Workload::from_code(w.workload)
        == Some(perfy_analyze::workload::Workload::Other)
    {
        return format!("{time} on {days}");
    }
    // H2-04: the same word as the early-advice line ("4 builds" for Compiling, "3 renders" for Rendering,
    // "sessions" for the others).
    let unit = unit_of(w.workload);
    format!(
        "{} {}, {time} on {days}",
        w.sessions,
        unit_word(u64::from(w.sessions), unit)
    )
}

/// DEC-143: the labelled time below which a workload with no advice item gets no card on the page and no section in
/// the report ("Virtual machine: 0 sessions, 20 s" says nothing). A workload with any item is always shown.
pub const MIN_CARD_SECONDS: u64 = 10 * 60;

/// Whether a workload block has a card on the page and a section in the report: Perfy saw at least
/// [`MIN_CARD_SECONDS`] of it in the window, or the block has an advice item (DEC-138, DEC-143). A block without
/// time, sessions, days or items is covered by the first case.
pub fn has_data(w: &WorkloadBlock) -> bool {
    w.seconds >= MIN_CARD_SECONDS || !w.items.is_empty()
}

/// The workload codes Perfy has seen in the Advice window under DEC-143's rule ([`has_data`]); `None` while the answer
/// is not loaded or failed, when a filter offers every workload (H2-11).
pub fn seen_workloads(app: &App) -> Option<Vec<u8>> {
    match &app.advice.data {
        Some(Ok(reply)) => Some(
            reply
                .workloads
                .iter()
                .filter(|w| has_data(w))
                .map(|w| w.workload)
                .collect(),
        ),
        _ => None,
    }
}

/// Whether a workload filter offers `code`: Perfy has seen it, it is the current choice, or the seen workloads are
/// not known (H2-11).
pub fn offers(seen: Option<&[u8]>, code: u8, current: Option<u8>) -> bool {
    current == Some(code) || seen.is_none_or(|s| s.contains(&code))
}

/// Asks the advice when the page holds none and none is in flight: a filter lists the workloads of its window
/// (H2-11), as Compare does for its anchors.
pub(crate) fn ensure_loaded(app: &mut App) {
    // ADVICE-BG: also asked again while the service prepares its first result.
    if app.model.is_connected() && app.advice.needs_request(app.clock.now_utc(), false) {
        request(app);
    }
}

/// "Gaming" to "gaming", "Local AI" to "local AI", "VR" unchanged.
fn lower_first(name: &str) -> String {
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(_), Some(b)) if b.is_uppercase() => name.to_owned(),
        (Some(a), _) => a.to_lowercase().chain(name.chars().skip(1)).collect(),
        _ => String::new(),
    }
}

/// The unit of a workload's sessions: "builds" for Compiling, "renders" for Rendering (DEC-172), "sessions" for the
/// others, as `workload_rules::Minimum::text` words the evidence minimum.
fn unit_of(code: u8) -> &'static str {
    use perfy_analyze::workload::Workload;
    match Workload::from_code(code) {
        Some(Workload::Build) => "builds",
        Some(Workload::Render) => "renders",
        _ => "sessions",
    }
}

/// "session" or "sessions" (builds for Compiling) after a count of `n`.
fn unit_word(n: u64, unit: &'static str) -> &'static str {
    if n == 1 {
        unit.trim_end_matches('s')
    } else {
        unit
    }
}

/// The one line of a workload card header while the workload is below its evidence minimum (DEC-138): "Early advice:
/// based on 25 min of compiling; firmer after about 35 min more.". It names what is missing, from the block's
/// sessions and seconds and this build's rule (`workload_rules::Minimum`): the time, the sessions (builds for
/// Compiling) or both, with the remainder. `None` once the minimum is met and for a workload without rules. When the
/// collector's minimum text is not this build's rule, or the numbers say it is met although the block does not, the
/// line says so without a remainder.
pub fn early_advice_line(
    p: &crate::ui::format::FormatProfile,
    w: &WorkloadBlock,
) -> Option<String> {
    use perfy_analyze::advice::workload_rules::Minimum;
    use perfy_analyze::workload::Workload;
    if w.minimum_met || w.minimum.is_none() {
        return None;
    }
    let name = lower_first(&glossary::workload_code(w.workload));
    let time = p.duration(w.seconds as f64);
    let generic = || {
        Some(format!(
            "Early advice: based on {time} of {name}; the evidence minimum is not met yet."
        ))
    };
    let rule = Workload::from_code(w.workload).and_then(|wl| {
        Minimum::of(wl)
            // 249: a service of this build sends the minimum with its days ("... on ≥ 2 days"); an older one without
            // them. Both are this build's rule.
            .filter(|min| {
                w.minimum
                    .as_ref()
                    .is_some_and(|m| m.as_str() == min.text(wl) || m.as_str() == min.full_text(wl))
            })
            .map(|min| (wl, min))
    });
    let Some((wl, min)) = rule else {
        return generic();
    };
    let unit = unit_of(wl.code());
    let goal_seconds = min.hours.saturating_mul(3600);
    let sessions = u64::from(w.sessions);
    let time_left = w.seconds < goal_seconds;
    let sessions_left = (min.sessions as u64).saturating_sub(sessions);
    let mut seen: Vec<String> = Vec::new();
    let mut more: Vec<String> = Vec::new();
    if time_left {
        seen.push(time.clone());
        // Whole minutes, rounded up: "about 1 h 50 min more".
        let left = (goal_seconds - w.seconds).div_ceil(60) * 60;
        more.push(format!("{} more", p.duration(left as f64)));
    }
    if sessions_left > 0 {
        seen.push(format!("{sessions} {}", unit_word(sessions, unit)));
        more.push(format!(
            "{sessions_left} more {}",
            unit_word(sessions_left, unit)
        ));
    }
    // 249 (DEC-205): the days the sessions must span, needed whatever the other conditions.
    let days_left = (min.days as u64).saturating_sub(u64::from(w.days));
    if more.is_empty() && days_left == 0 {
        return generic();
    }
    let joiner = if min.both { " and " } else { " or " };
    let mut more = more.join(joiner);
    if days_left > 0 {
        let days = u64::from(w.days);
        seen.push(format!("{days} {}", if days == 1 { "day" } else { "days" }));
        let day_text = format!(
            "{days_left} more {}",
            if days_left == 1 { "day" } else { "days" }
        );
        more = if more.is_empty() {
            day_text
        } else {
            format!("{more}, on {day_text}")
        };
    }
    Some(format!(
        "Early advice: based on {} of {name}; firmer after about {more}.",
        seen.join(" and ")
    ))
}

/// "30 days" for a telemetry window: whole days, at least one (H2-06).
fn period_text((from, to): (Timestamp, Timestamp)) -> String {
    let days = (to.micros_since(from).max(0) as f64 / 86_400e6)
        .round()
        .max(1.0) as u64;
    format!("{days} {}", if days == 1 { "day" } else { "days" })
}

/// One workload's evidence in Details: its name, the early-advice line while below the evidence minimum (DEC-138),
/// the sessions and time (no mean label confidence, DEC-143), the state and limiter shares and the frame rate.
fn workload_details(ui: &mut egui::Ui, app: &App, w: &WorkloadBlock) {
    let name = glossary::workload_code(w.workload);
    let p = &app.profile;
    ui.add_space(6.0);
    ui.label(RichText::new(&name).strong());
    if let Some(line) = early_advice_line(p, w) {
        widgets::named_value(ui, &format!("{name} early advice"), &line, false);
    }
    let evidence = evidence_text(p, w);
    widgets::named_value(ui, &format!("{name} evidence"), &evidence, false);
    let (text, codes) = shares(app, &w.states);
    if !text.is_empty() {
        widgets::named_value(
            ui,
            &format!("{name} states"),
            &format!("States: {text}"),
            false,
        )
        .on_hover_text(codes);
    }
    let (text, codes) = shares(app, &w.limiters);
    if !text.is_empty() {
        widgets::named_value(
            ui,
            &format!("{name} limiters"),
            &format!("Limiters (dominant share): {text}"),
            false,
        )
        .on_hover_text(codes);
    }
    if let (Some(a), Some(b)) = (w.fps_p50, w.fps_p1) {
        widgets::named_value(
            ui,
            &format!("{name} frame rate"),
            &format!(
                "Frame rate: median session p50 {}, lowest p1 {}",
                with_unit(&p.number(f64::from(a), 1), "fps"),
                with_unit(&p.number(f64::from(b), 1), "fps")
            ),
            false,
        );
    }
}

/// "Details" (collapsed): the telemetry window, the inventory, the inputs read with the classifier version, and the
/// evidence of each workload Perfy has seen (DEC-138, DEC-143).
fn details_group(ui: &mut egui::Ui, app: &App, reply: &AdviceReply) {
    egui::CollapsingHeader::new(RichText::new("Details").strong())
        .id_salt("advice-details")
        .default_open(false)
        .show(ui, |ui| {
            let p = &app.profile;
            widgets::named_value(
                ui,
                "Advice window",
                &format!("Telemetry {} to {}", p.date(reply.from), p.date(reply.to)),
                false,
            );
            let snapshot_at = app
                .model
                .inventory
                .as_ref()
                .and_then(Option::as_ref)
                .map(|s| s.taken_at);
            widgets::named_value(
                ui,
                "Inventory",
                &inventory_text(p, reply.inventory_at, snapshot_at),
                false,
            );
            let versions: Vec<String> = reply.versions.iter().map(u32::to_string).collect();
            egui::CollapsingHeader::new(format!("Inputs read ({})", inputs_count(&reply.inputs)))
                .id_salt("advice-inputs")
                .show(ui, |ui| {
                    // H2-05: the classifier version is a detail of how the answer was made.
                    widgets::named_value(
                        ui,
                        "Classifier version",
                        &format!(
                            "Classifier version {}",
                            if versions.is_empty() {
                                "none".to_owned()
                            } else {
                                versions.join(", ")
                            }
                        ),
                        false,
                    );
                    for (n, l) in reply.inputs.iter().enumerate() {
                        let text = local_stamps(p, &safe(l.as_str()));
                        widgets::named_value(ui, &format!("Input {}", n + 1), &text, false);
                    }
                });
            // A workload Perfy never saw is not mentioned (DEC-138, DEC-143).
            let seen: Vec<&WorkloadBlock> =
                reply.workloads.iter().filter(|w| has_data(w)).collect();
            if seen.is_empty() {
                // Item 374: the dates of the Advice window row, not "the window".
                widgets::named_value(
                    ui,
                    "Workloads",
                    &format!(
                        "No labelled workload data from {} to {}",
                        p.date(reply.from),
                        p.date(reply.to)
                    ),
                    false,
                );
            }
            for w in seen {
                workload_details(ui, app, w);
            }
        });
}

/// "computed 2 h 00 min ago, at 14:00:00", the date added when the answer is from another day; whether it is old.
pub fn as_of(app: &App, at: Timestamp) -> (String, bool) {
    let p = &app.profile;
    let now = app.clock.now_utc();
    let age = now.micros_since(at).max(0);
    let when = if p.date(at) == p.date(now) {
        p.time(at)
    } else {
        p.date_time(at)
    };
    (
        format!("computed {} ago, at {when}", p.duration(age as f64 / 1e6)),
        age > OLD_AFTER_US,
    )
}

/// The page's one-line header: "5 to act on · computed 3 min ago, at 14:00:00 · Refresh", led by a warning dot when
/// the answer is older than [`OLD_AFTER_US`] (LA-06: the dot carries the warning, the text stays plain); only the
/// button while the page holds no answer.
fn header(ui: &mut egui::Ui, app: &mut App, reply: Option<&AdviceReply>) {
    let age = reply.map(|r| as_of(app, r.at));
    let dot = age
        .as_ref()
        .and_then(|(_, old)| old.then(|| widgets::warn_colour(ui)));
    widgets::with_dot(ui, dot, |ui| {
        if let (Some(reply), Some((age, _))) = (reply, &age) {
            let count = format!(
                "{} to act on",
                acting(reply, &app.view.advice_declined).len()
            );
            widgets::named_value(ui, "Advice count", &count, true).on_hover_text(ORDER_REASON);
            ui.label(RichText::new("\u{b7}").weak());
            let r = ui.label(RichText::new(age).color(ui.visuals().text_color()));
            r.widget_info(|| {
                let mut w = egui::WidgetInfo::labeled(egui::Role::Unknown, true, "Advice as of");
                w.current_text_value = Some(age.clone());
                w
            });
            ui.label(RichText::new("\u{b7}").weak());
        }
        let refresh = ui
            .add_enabled(!app.advice.is_pending(), egui::Button::new("Refresh"))
            .on_hover_text(
                "Reads the machine again and computes the advice now; free fixes come first, purchases only after \
                 enough evidence per workload",
            );
        refresh.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, !app.advice.is_pending(), REFRESH)
        });
        if refresh.clicked() {
            crate::ui::pages::advice::refresh(app);
        }
    });
}

/// The accessible name of the header's button.
pub const REFRESH: &str = "Refresh advice";

/// The chips above the list ("Show: All (5) Setup (2) Gaming (2) All workloads (1)"): one per section with an item
/// to act on, each with its count; a pick sets [`AdviceState::section`].
fn chips(ui: &mut egui::Ui, app: &mut App, counts: &[(Section, usize)], total: usize) {
    let mut options = vec![format!("All ({total})")];
    options.extend(counts.iter().map(|(s, n)| format!("{} ({n})", s.name())));
    let selected = app.advice.section.map_or(0, |s| {
        counts
            .iter()
            .position(|(c, _)| *c == s)
            .map_or(0, |i| i + 1)
    });
    ui.horizontal_wrapped(|ui| {
        let r = widgets::option_row::option_row(ui, "Show:", &options, Some(selected));
        if let Some(i) = r.picked {
            app.advice.section = i
                .checked_sub(1)
                .and_then(|i| counts.get(i))
                .map(|(s, _)| *s);
        }
    });
}

/// A collapsed group under the list, "<title> (n)", drawn by `add`; nothing for an empty group. `open`: opened this
/// frame (an "After" link to one of its items).
fn group_fold<R>(
    ui: &mut egui::Ui,
    salt: &str,
    title: &str,
    n: usize,
    open: bool,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    if n == 0 {
        return None;
    }
    ui.add_space(4.0);
    egui::CollapsingHeader::new(RichText::new(format!("{title} ({n})")).strong())
        .id_salt(salt)
        .default_open(false)
        .open(open.then_some(true))
        .show(ui, add)
        .body_returned
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    ui.heading("Advice");
    let frame = ui.ctx().cumulative_frame_nr();
    let opened = app
        .advice
        .last_frame
        .is_none_or(|f| f.saturating_add(1) < frame);
    app.advice.last_frame = Some(frame);
    if app.model.is_connected() {
        app.advice.drop_if_reconnected(app.model.connected_at);
    }
    if app.advice.needs_request(app.clock.now_utc(), opened) {
        request(app);
    }
    let reply = match &app.advice.data {
        Some(Ok(r)) => Some(r.clone()),
        _ => None,
    };
    header(ui, app, reply.as_ref());
    // LD-05: while the service relabels the stored seconds, the advice may change when it ends; said at the top.
    if let Some(reply) = &reply
        && let Some(share) =
            crate::ui::glossary::relabel_progress(reply.inputs.iter().map(|l| l.as_str()))
    {
        widgets::named_value(
            ui,
            RELABEL_NOTICE,
            &crate::ui::glossary::relabel_notice(share),
            false,
        );
    }
    if app.profile.decimal != "." {
        widgets::named_value(ui, "Advice numbers", DECIMAL_POINT_NOTE, false);
    }
    ui.add_space(4.0);
    if let Some(note) = app.advice.note {
        widgets::named_value(ui, "Advice note", note, false);
    }
    if app.advice.refresh_at.is_some() {
        widgets::named_value(
            ui,
            "Advice refresh",
            "Reading the machine again; the advice below is from before",
            false,
        );
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
    }
    if app.advice.is_preparing() {
        widgets::named_value(ui, "Advice status", PREPARING, false);
        ui.label(RichText::new(PREPARING_NOTE).weak());
        // The retry needs a frame without input.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
        return;
    }
    let reply = match (&app.advice.data, reply) {
        (_, Some(r)) => r,
        (None, None) => {
            // LE-28: while not connected, the wording of every page (it read "Loading the advice from the service").
            let text = if app.model.is_connected() {
                "Loading the advice from the service".to_owned()
            } else {
                crate::ui::app::not_connected_text(&app.model.connection, "Advice")
                    .unwrap_or_else(|| crate::ui::app::CONNECTING.to_owned())
            };
            widgets::named_value(ui, "Advice status", &text, false);
            return;
        }
        (Some(Err(e)), None) => {
            let text = e.page_text("The advice could not be loaded");
            widgets::named_value(ui, "Advice status", &text, false);
            return;
        }
        (Some(Ok(_)), None) => return,
    };
    let mut clicked: Vec<String> = Vec::new();
    // An "After" link of the last frame: the group to open and the row to scroll to.
    let reveal = app.advice.reveal.take();
    let reveal_key = reveal.as_ref().map(|(_, k)| k.as_str());
    let opens = |g: Group| reveal.as_ref().is_some_and(|(r, _)| *r == g);
    let all = groups::entries(&reply);
    let declines = app.view.advice_declined.clone();
    // Whether an item is on the page, for the "After" links (DEC-207: a not-applicable item is not).
    let on_page = |id: &str| {
        all.iter()
            .any(|e| e.item.id.as_str() == id && group_of(e.item, &declines) != Group::Hidden)
    };
    // The list of the items to act on, filtered by its chips; a declined item is not in it (DEC-208).
    let acting = acting(&reply, &app.view.advice_declined);
    let counts = groups::section_counts(&acting);
    if app
        .advice
        .section
        .is_some_and(|s| !counts.iter().any(|(c, _)| *c == s))
    {
        app.advice.section = None;
    }
    if counts.len() > 1 {
        chips(ui, app, &counts, acting.len());
        ui.add_space(4.0);
    }
    let section = app.advice.section;
    let shown: Vec<Entry<'_>> = acting
        .iter()
        .filter(|e| section.is_none_or(|s| e.section == s))
        .copied()
        .collect();
    if shown.is_empty() {
        widgets::named_value(
            ui,
            "Advice list",
            &format!(
                "Nothing to act on found in the last {}",
                period_text((reply.from, reply.to))
            ),
            false,
        );
    } else {
        clicked.extend(rows(
            ui,
            app,
            &reply,
            &shown,
            Group::ToActOn,
            section.is_none() && counts.len() > 1,
            &on_page,
            reveal_key,
        ));
    }
    // The groups below the list, collapsed (DEC-210).
    let of = |g: Group| -> Vec<Entry<'_>> {
        groups::ranked(
            all.iter()
                .filter(|e| group_of(e.item, &declines) == g)
                .copied()
                .collect(),
        )
    };
    let information = of(Group::Information);
    let early = of(Group::EarlySignals);
    let good = of(Group::AllGood);
    let waiting = of(Group::NotEnoughData);
    let declined = of(Group::Declined);
    ui.add_space(4.0);
    let app_ref: &App = app;
    if let Some(c) = group_fold(
        ui,
        "advice-information",
        "For information",
        information.len(),
        opens(Group::Information),
        |ui| {
            rows(
                ui,
                app_ref,
                &reply,
                &information,
                Group::Information,
                true,
                &on_page,
                reveal_key,
            )
        },
    ) {
        clicked.extend(c);
    }
    if let Some(c) = group_fold(
        ui,
        "advice-early",
        "Early signals",
        early.len(),
        opens(Group::EarlySignals),
        |ui| {
            rows(
                ui,
                app_ref,
                &reply,
                &early,
                Group::EarlySignals,
                true,
                &on_page,
                reveal_key,
            )
        },
    ) {
        clicked.extend(c);
    }
    group_fold(
        ui,
        "advice-good",
        "All good",
        good.len(),
        opens(Group::AllGood),
        |ui| {
            lines(ui, &good, "all good", reveal_key);
        },
    );
    group_fold(
        ui,
        "advice-waiting",
        "Not enough data",
        waiting.len(),
        opens(Group::NotEnoughData),
        |ui| {
            lines(ui, &waiting, "not enough data", reveal_key);
        },
    );
    group_fold(
        ui,
        "advice-declined",
        "Declined",
        declined.len(),
        opens(Group::Declined),
        |ui| {
            declined_lines(ui, &declined, &app_ref.view.advice_declined);
        },
    );
    ui.add_space(4.0);
    events(ui, app, &reply);
    details_group(ui, app, &reply);
    for key in clicked {
        if !app.advice.open.remove(&key) {
            app.advice.open.insert(key);
        }
    }
    // An "After" link: the item it names opens (a row) and its group with it, the chips show it, and the next frame
    // scrolls to it.
    if let Some(id) = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<String>(reveal_request_id()))
        && let Some(e) = all.iter().find(|e| {
            e.item.id.as_str() == id && group_of(e.item, &app.view.advice_declined) != Group::Hidden
        })
    {
        let group = group_of(e.item, &app.view.advice_declined);
        let key = open_key(e);
        if matches!(
            group,
            Group::ToActOn | Group::Information | Group::EarlySignals
        ) {
            app.advice.open.insert(key.clone());
        }
        if group == Group::ToActOn && app.advice.section.is_some_and(|s| s != e.section) {
            app.advice.section = None;
        }
        app.advice.reveal = Some((group, key));
        ui.ctx().request_repaint();
    }
    // DEC-208: "Decline" moves the item to Declined and stores it at once; "Undo" brings it back.
    if let Some(key) = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<String>(decline_request_id()))
        && let Some(e) = all.iter().find(|e| decline::key(e.item) == key)
    {
        let today = perfy_analyze::advice::date::Date::of(app.clock.now_utc()).to_string();
        decline::decline(&mut app.view.advice_declined, e.item, &today);
        app.advice.open.remove(&open_key(e));
        app.save_prefs();
    }
    if let Some(key) = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<String>(undo_request_id()))
        && app.view.advice_declined.remove(&key).is_some()
    {
        app.save_prefs();
    }
    // ADV-H: a click on "Show in Measurements" opens the page on the window behind the item.
    let requested = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<(i64, i64)>(history_request_id()));
    if let Some((from, to)) = requested {
        let (from, to) = (Timestamp::from_micros(from), Timestamp::from_micros(to));
        let time = ui.input(|i| i.time);
        app.history
            .apply_view(ViewChange::Select { from, to }, time);
        app.page = crate::ui::app::Page::History;
    }
    // DEC-157: "Why?" opens the lesson behind the item on Know your PC.
    if let Some(lesson) = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<String>(learn_request_id()))
    {
        app.learn.open(&lesson);
        app.page = crate::ui::app::Page::Learn;
    }
    let sessions = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<(i64, i64, Option<u8>)>(sessions_request_id()));
    if let Some((from, to, workload)) = sessions {
        app.sessions.open_range(
            Timestamp::from_micros(from),
            Timestamp::from_micros(to),
            workload,
        );
        app.page = crate::ui::app::Page::Sessions;
    }
}

/// The event kinds of the change list's filter, in its order.
pub const EVENT_KINDS: [(EventKind, &str); 3] = [
    (EventKind::Change, "Changes"),
    (EventKind::Annotation, "Annotations"),
    (EventKind::Run, "Runs"),
];

/// "Changes, annotations and runs" (LUI-46): collapsed by default with its row count; the changes of one second
/// grouped by device or component (`glossary::event_rows`, LUI-09), newest first, with a filter per kind; the minor
/// changes are folded under "Minor changes (n)" after the others (H2-15).
fn events(ui: &mut egui::Ui, app: &mut App, reply: &AdviceReply) {
    // DEC-210: a group under the list, styled as the others.
    let heading = RichText::new("Changes, annotations and runs").strong();
    // H3-07 (BC-1055): the number of events the service's cap left out (its note is among the inputs), so that the
    // count in the title is not read as a total.
    let left_out = glossary::events_left_out(reply.inputs.iter().map(|l| l.as_str()));
    if reply.events.is_empty() {
        ui.label(heading);
        widgets::named_value(ui, "Events", "None in the window", false);
        if let Some(text) = glossary::events_left_out_text(&app.profile, left_out) {
            widgets::named_value(ui, "Events left out", &text, false);
        }
        return;
    }
    let texts: Vec<(Timestamp, EventKind, String)> = reply
        .events
        .iter()
        .map(|e| (e.at, e.kind, safe(e.text.as_str())))
        .collect();
    let rows = glossary::event_rows(texts.iter().map(|(at, k, t)| (*at, *k, t.as_str())));
    let p = app.profile.clone();
    let title = if left_out > 0 {
        format!(
            "Changes, annotations and runs ({} listed, {} more not listed)",
            rows.len(),
            p.number(left_out as f64, 0)
        )
    } else {
        format!("Changes, annotations and runs ({})", rows.len())
    };
    let hidden = &mut app.advice.hidden_events;
    egui::CollapsingHeader::new(RichText::new(title).strong())
        .id_salt("advice-events")
        .default_open(false)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Show:");
                for (n, (kind, name)) in EVENT_KINDS.iter().enumerate() {
                    let count = rows.iter().filter(|r| r.kind == *kind).count();
                    let mut shown = !hidden.get(n).copied().unwrap_or(false);
                    if ui
                        .checkbox(&mut shown, format!("{name} ({count})"))
                        .changed()
                        && let Some(h) = hidden.get_mut(n)
                    {
                        *h = !shown;
                    }
                }
            });
            let shown: Vec<&glossary::EventRow> = rows
                .iter()
                .filter(|r| {
                    EVENT_KINDS
                        .iter()
                        .position(|(k, _)| *k == r.kind)
                        .is_none_or(|n| !hidden.get(n).copied().unwrap_or(false))
                })
                .collect();
            if shown.is_empty() {
                widgets::named_value(ui, "Events", "None of the chosen kinds", false);
            }
            // H2-15: the setting changes, annotations and runs first; the minor changes (Game Mode, BitLocker,
            // list positions) folded below, so that they do not bury an EXPO or BIOS change.
            let (main, minor): (Vec<&glossary::EventRow>, Vec<&glossary::EventRow>) =
                shown.into_iter().partition(|r| !r.is_minor());
            let line = |r: &glossary::EventRow| {
                format!(
                    "{} {}: {}",
                    p.date_time(r.at),
                    glossary::event_kind(r.kind),
                    r.text
                )
            };
            for (n, r) in main.iter().enumerate() {
                widgets::named_value(ui, &format!("Event {}", n + 1), &line(r), false);
            }
            let minor: Vec<String> = minor.iter().map(|r| line(r)).collect();
            widgets::minor_changes(ui, "advice-minor-events", "Minor event", &minor);
            if let Some(text) = glossary::events_left_out_text(&p, left_out) {
                widgets::named_value(ui, "Events left out", &text, false);
            }
        });
}

/// The Advice page's inventory line (LE-15): the snapshot Components shows and, when the advice read the facts a user
/// fixes again after it, when: "Inventory of 2026-10-31 22:48:47; power plan, V-Cache service, page file and PATH read
/// again at 23:59:13". It read "Inventory taken 23:59:13" while Components read "Inventory taken 22:48:47".
pub fn inventory_text(
    p: &crate::ui::format::FormatProfile,
    advice_at: Option<perfy_model::time::Timestamp>,
    snapshot_at: Option<perfy_model::time::Timestamp>,
) -> String {
    match (advice_at, snapshot_at) {
        (None, _) => "No inventory snapshot".to_owned(),
        (Some(at), Some(snapshot)) if at > snapshot => format!(
            "Inventory of {}; power plan, V-Cache service, page file and PATH read again at {}",
            p.date_time(snapshot),
            p.date_time(at)
        ),
        (Some(at), _) => format!("Inventory taken {}", p.date_time(at)),
    }
}
/// The inputs a list of the service's capped lines stands for (LE-16): its last line "... and N more" stands for N
/// lines (`perfy_wire::advice::capped` replaces the last kept line by it); it read "Inputs read (16)" over 15 lines
/// and "... and 2 more".
pub fn inputs_count(lines: &[perfy_wire::advice::Line]) -> usize {
    lines
        .iter()
        .map(|l| {
            l.as_str()
                .strip_prefix("... and ")
                .and_then(|r| r.strip_suffix(" more"))
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(1)
        })
        .fold(0, usize::saturating_add)
}

/// `text` with every UTC time of the service's lines (`2026-10-31T21:48:47.562131Z`, with or without its fraction)
/// written in the page's local time to the second (LE-16: microsecond UTC stamps on a page in local time).
pub fn local_stamps(p: &crate::ui::format::FormatProfile, text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut copied = 0usize;
    while i + 20 <= bytes.len() {
        let Some((t, len)) = utc_stamp(bytes.get(i..).unwrap_or_default()) else {
            i += 1;
            continue;
        };
        out.push_str(text.get(copied..i).unwrap_or_default());
        out.push_str(&p.date_time(t));
        i += len;
        copied = i;
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

/// A UTC time at the start of `b` (`YYYY-MM-DDTHH:MM:SS`, an optional fraction, `Z`) and its length in bytes.
fn utc_stamp(b: &[u8]) -> Option<(perfy_model::time::Timestamp, usize)> {
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|s| s.iter().all(u8::is_ascii_digit));
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    let shape = digits(0..4)
        && at(4, b'-')
        && digits(5..7)
        && at(7, b'-')
        && digits(8..10)
        && at(10, b'T')
        && digits(11..13)
        && at(13, b':')
        && digits(14..16)
        && at(16, b':')
        && digits(17..19);
    if !shape {
        return None;
    }
    let mut end = 19;
    if at(end, b'.') {
        end += 1;
        while b.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
    }
    if !at(end, b'Z') {
        return None;
    }
    let text = std::str::from_utf8(b.get(..19)?).ok()?;
    let t = crate::cli::report::parse_utc(&format!("{text}Z"))?;
    Some((t, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::advice::{ItemConfidence, ItemCost, Line};

    /// LE-16: a capped list counts the inputs its last line stands for; UTC stamps read in local time to the second,
    /// and a text without a stamp, or with a near miss, is unchanged.
    #[test]
    fn inputs_are_counted_whole_and_their_stamps_read_locally() {
        use perfy_wire::advice::Line;
        let lines: Vec<Line> = ["a", "b", "... and 2 more"]
            .iter()
            .map(|s| Line((*s).to_owned()))
            .collect();
        assert_eq!(inputs_count(&lines), 4);
        assert_eq!(inputs_count(&[Line("... and x more".to_owned())]), 1);
        assert_eq!(inputs_count(&[]), 0);
        let p = crate::ui::format::FormatProfile::en_us();
        let t = crate::cli::report::parse_utc("2026-10-31T21:48:47Z").expect("time");
        assert_eq!(
            local_stamps(
                &p,
                "snapshot of 2026-10-31T21:48:47.562131Z; since 2026-10-31T21:48:47Z."
            ),
            format!("snapshot of {}; since {}.", p.date_time(t), p.date_time(t))
        );
        for plain in [
            "no stamp",
            "2026-10-31T21:48:47",
            "2026-10-31 21:48:47Z",
            "2026-13-31T21:48:47Z",
            "\u{e9}2026-10-31T21:48:47.Z",
            "",
        ] {
            let shown = local_stamps(&p, plain);
            assert!(
                shown == plain || !shown.contains("2026-10-31T"),
                "{plain:?}: {shown:?}"
            );
        }
        assert_eq!(
            local_stamps(&p, "2026-13-31T21:48:47Z"),
            "2026-13-31T21:48:47Z"
        );
    }

    /// LE-15: the inventory line names the snapshot and the later reading of the facts a user fixes.
    #[test]
    fn the_inventory_line_names_the_snapshot_and_the_later_reading() {
        let p = crate::ui::format::FormatProfile::en_us();
        let (snap, at) = (
            Timestamp::from_secs(1_793_444_000),
            Timestamp::from_secs(1_793_448_000),
        );
        assert_eq!(
            inventory_text(&p, None, Some(snap)),
            "No inventory snapshot"
        );
        assert_eq!(
            inventory_text(&p, Some(at), Some(snap)),
            format!(
                "Inventory of {}; power plan, V-Cache service, page file and PATH read again at {}",
                p.date_time(snap),
                p.date_time(at)
            )
        );
        assert_eq!(
            inventory_text(&p, Some(snap), Some(snap)),
            format!("Inventory taken {}", p.date_time(snap))
        );
        assert_eq!(
            inventory_text(&p, Some(snap), None),
            format!("Inventory taken {}", p.date_time(snap))
        );
    }
    /// H2-07: an evidence source reads in words; an unknown shape is kept as it came.
    #[test]
    fn evidence_sources_read_in_words() {
        assert_eq!(
            evidence_label("inventory memory.0.configured_speed"),
            "Memory module 1 configured speed"
        );
        assert_eq!(evidence_label("fact vsync_quantised"), "Vsync quantised");
        assert_eq!(evidence_label("derived x3d_misplaced"), "X3d misplaced");
        assert_eq!(evidence_label("telemetry data period"), "Data period");
        assert_eq!(
            evidence_label("telemetry disk.wear"),
            crate::ui::model::metric_label("disk.wear", "")
        );
        assert_eq!(
            evidence_label("telemetry unheard.of.metric"),
            "telemetry unheard.of.metric"
        );
        assert_eq!(
            evidence_label("System log at 2026-10-01 10:00:00 UTC"),
            "System log at 2026-10-01 10:00:00 UTC"
        );
        assert_eq!(evidence_label(""), "");
        assert_eq!(evidence_label("fact "), "");
    }

    /// N4-DSR-G-02: an evidence line's process comes from either rank of `gpu.proc.*`, so its source is named
    /// without a rank: the AI VRAM line of the second holder does not read "Largest user's VRAM".
    #[test]
    fn a_per_process_gpu_memory_source_is_named_without_its_rank() {
        for rank in ["first", "second"] {
            assert_eq!(
                evidence_label(&format!("telemetry gpu.proc.{rank}.local")),
                "VRAM of one process"
            );
            assert_eq!(
                evidence_label(&format!("telemetry gpu.proc.{rank}.non_local")),
                "Shared memory of one process"
            );
            assert_eq!(
                evidence_label(&format!("telemetry gpu.proc.{rank}.pid")),
                "GPU memory user (PID)"
            );
        }
        assert_eq!(
            evidence_label("telemetry gpu.proc.third.local"),
            "telemetry gpu.proc.third.local"
        );
    }

    fn item() -> AdviceItem {
        AdviceItem {
            id: Line("GAME.display".to_owned()),
            title: Line("Display".to_owned()),
            state: ItemState::Advised,
            state_text: Line("advised".to_owned()),
            severity: None,
            cost: Some(ItemCost::Medium),
            confidence: Some(ItemConfidence::High),
            score: Some(0.1024),
            summary: Line::default(),
            evidence: Vec::new(),
            missing: Vec::new(),
            after: Vec::new(),
            actions: Vec::new(),
            purchase: None,
            ceiling: None,
            sources: Vec::new(),
            notes: Vec::new(),
        }
    }

    #[test]
    fn the_state_line_lists_what_the_item_has() {
        assert_eq!(
            state_line(&item()),
            "advised (cost medium, confidence high, score 0.102)"
        );
        let mut bare = item();
        bare.cost = None;
        bare.confidence = None;
        bare.score = None;
        bare.state_text = Line("ok\u{202e}".to_owned());
        assert_eq!(state_line(&bare), "ok\\u{202e}");
    }

    #[test]
    fn only_the_answer_to_the_request_in_flight_is_taken() {
        let mut s = AdviceState {
            pending: Some((7, None)),
            ..AdviceState::default()
        };
        let err = || Err(SourceError::new(crate::ui::source::ErrorKind::Server, "x"));
        assert!(!s.accept(6, err()));
        assert!(s.data.is_none());
        assert!(s.accept(7, err()));
        assert!(!s.is_pending());
    }

    /// DEC-138: the early-advice line names the missing time or sessions with the remainder; none once the minimum
    /// is met; a minimum text this build does not know gives no remainder; absurd numbers do not panic.
    #[test]
    fn the_early_advice_line_follows_the_minimum_rule() {
        let p = crate::ui::format::FormatProfile::user_custom();
        let block = |workload, sessions, seconds, minimum: &str| WorkloadBlock {
            workload,
            sessions,
            seconds,
            days: 1,
            confidence: None,
            minimum: Some(Line(minimum.to_owned())),
            minimum_met: false,
            states: Vec::new(),
            limiters: Vec::new(),
            fps_p50: None,
            fps_p1: None,
            items: Vec::new(),
        };
        // Compiling: either condition is enough, so both remainders are offered.
        assert_eq!(
            early_advice_line(&p, &block(3, 1, 5400, "≥ 10 builds or ≥ 2 h")).as_deref(),
            Some(
                "Early advice: based on 1\u{a0}h\u{a0}30\u{a0}min and 1 build of compiling; \
                 firmer after about 30\u{a0}min\u{a0}00\u{a0}s more or 9 more builds."
            )
        );
        // Rendering (DEC-172): renders, either condition.
        assert_eq!(
            early_advice_line(&p, &block(8, 1, 1800, "≥ 3 renders or ≥ 2 h")).as_deref(),
            Some(
                "Early advice: based on 30\u{a0}min\u{a0}00\u{a0}s and 1 render of rendering; \
                 firmer after about 1\u{a0}h\u{a0}30\u{a0}min more or 2 more renders."
            )
        );
        // Gaming with enough time: only the sessions are missing.
        assert_eq!(
            early_advice_line(&p, &block(2, 2, 3 * 3600, "≥ 3 sessions and ≥ 3 h")).as_deref(),
            Some(
                "Early advice: based on 2 sessions and 1 day of gaming; firmer after about 1 more session, on 1 \
                 more day."
            )
        );
        let met = WorkloadBlock {
            minimum_met: true,
            ..block(2, 1, 5400, "≥ 3 sessions and ≥ 3 h")
        };
        assert_eq!(early_advice_line(&p, &met), None);
        let unknown = early_advice_line(&p, &block(2, 1, 5400, "≥ 5 runs")).expect("a line");
        assert!(
            unknown.ends_with("the evidence minimum is not met yet."),
            "{unknown}"
        );
        let huge = block(2, u32::MAX, u64::MAX, "≥ 3 sessions and ≥ 3 h");
        assert!(early_advice_line(&p, &huge).is_some());
    }

    /// 249: a service of this build sends GAME's minimum with its days; the line names the missing day, and an older
    /// service's text without the days still parses.
    #[test]
    fn the_early_advice_line_names_the_days_the_minimum_needs() {
        let p = crate::ui::format::FormatProfile::user_custom();
        let block = |sessions, seconds, days, minimum: &str| WorkloadBlock {
            workload: 2,
            sessions,
            seconds,
            days,
            confidence: None,
            minimum: Some(Line(minimum.to_owned())),
            minimum_met: false,
            states: Vec::new(),
            limiters: Vec::new(),
            fps_p50: None,
            fps_p1: None,
            items: Vec::new(),
        };
        // One evening: sessions and time met, one day of two.
        assert_eq!(
            early_advice_line(
                &p,
                &block(3, 4 * 3600, 1, "≥ 3 sessions and ≥ 3 h on ≥ 2 days")
            )
            .as_deref(),
            Some("Early advice: based on 1 day of gaming; firmer after about 1 more day.")
        );
        assert_eq!(
            early_advice_line(&p, &block(2, 3 * 3600, 1, "≥ 3 sessions and ≥ 3 h")).as_deref(),
            Some(
                "Early advice: based on 2 sessions and 1 day of gaming; firmer after about 1 more session, on 1 \
                 more day."
            )
        );
    }

    fn reply(at: i64) -> AdviceReply {
        AdviceReply {
            at: Timestamp::from_secs(at),
            inventory_at: None,
            from: Timestamp::from_secs(0),
            to: Timestamp::from_secs(at),
            versions: Vec::new(),
            inputs: Vec::new(),
            day0: Vec::new(),
            workloads: Vec::new(),
            cross: Vec::new(),
            events: Vec::new(),
        }
    }

    /// UIR-33, UIF-64: the page asks when it holds nothing, and again when it opens on an answer older than 10 min.
    #[test]
    fn the_page_asks_again_when_opened_on_an_old_answer() {
        let now = Timestamp::from_secs(10_000);
        let mut s = AdviceState::default();
        assert!(s.needs_request(now, false));
        s.pending = Some((1, None));
        assert!(!s.needs_request(now, true), "one request at a time");
        assert!(s.accept(1, Ok(reply(10_000 - 601))));
        assert!(s.needs_request(now, true));
        assert!(
            !s.needs_request(now, false),
            "not while the page stays open"
        );
        s.data = Some(Ok(reply(10_000 - 599)));
        assert!(!s.needs_request(now, true));
        s.data = Some(Err(SourceError::new(
            crate::ui::source::ErrorKind::Server,
            "x",
        )));
        assert!(!s.needs_request(now, true), "an error waits for Refresh");
    }

    /// LC-06: a refresh in preparation keeps the answer shown, is asked for again with the same time, and ends with
    /// the new answer (or an error) which clears it.
    #[test]
    fn a_refresh_in_preparation_keeps_the_answer_and_ends_with_the_new_one() {
        let preparing = || {
            Err(SourceError::new(
                crate::ui::source::ErrorKind::Preparing,
                "being prepared",
            ))
        };
        let asked = Timestamp::from_secs(10_000);
        let mut s = AdviceState {
            data: Some(Ok(reply(9_000))),
            refresh_at: Some(asked),
            pending: Some((1, None)),
            ..AdviceState::default()
        };
        assert!(s.accept(1, preparing()));
        assert!(matches!(s.data, Some(Ok(_))), "the old answer stays");
        assert_eq!(s.refresh_at, Some(asked), "the time to ask for again");
        let later = Timestamp::from_secs(10_000 + 4);
        assert!(s.needs_request(later, false), "asked again");
        s.pending = Some((2, None));
        assert!(s.accept(2, Ok(reply(10_000))));
        assert_eq!(s.refresh_at, None);
        assert_eq!(s.current_reply(None).map(|r| r.at), Some(asked));
        // An error ends the refresh too: the page shows it.
        s.refresh_at = Some(asked);
        s.pending = Some((3, None));
        assert!(s.accept(
            3,
            Err(SourceError::new(crate::ui::source::ErrorKind::Server, "x"))
        ));
        assert_eq!(s.refresh_at, None);
    }

    /// UIR-33: an answer from an earlier connection is dropped with a note once connected again.
    #[test]
    fn an_answer_of_an_earlier_connection_is_dropped() {
        let first = Some(Timestamp::from_secs(100));
        let mut s = AdviceState {
            pending: Some((1, first)),
            ..AdviceState::default()
        };
        assert!(s.accept(
            1,
            Err(SourceError::new(crate::ui::source::ErrorKind::Server, "x"))
        ));
        assert!(!s.drop_if_reconnected(first));
        assert!(!s.drop_if_reconnected(None), "not connected: kept");
        assert!(s.drop_if_reconnected(Some(Timestamp::from_secs(200))));
        assert!(s.data.is_none());
        assert_eq!(s.note, Some(RECONNECTED));
    }
}
