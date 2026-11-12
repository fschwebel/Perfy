//! Advice (docs/design/ui.md §3.7, advisor.md §7, ui-review-2026-10-06.md UIR-33): the setup checks (day-0), then
//! per workload its evidence (sessions, hours, "Early advice" while below the evidence minimum), its limiter shares
//! and its items, then the cross-workload items and the changes, annotations and runs of the window.
//!
//! Within each section the items are ordered by state (`glossary::ADVICE_ORDER`: Alert first, Not applicable last;
//! the collector's ranking within a state), and a filter shows the items to act on (Alert, Advised) or all. Each
//! card starts with a status chip (shape, colour and the state's name), then the title (the rule id is its hover
//! text); a score is shown as a rank within its section ("1 of 3 in Gaming", UIR-D19), the reason for the order in
//! words in the hover text and the accessible description (H2-05).
//!
//! The document comes from the collector (`Advice`, wire v2); every string in it is external input and is
//! escaped (`perfy_model::sanitize`) before it is shown. Each shown value has an accessible name of the form
//! `<item id> <part>` (`D1 state`, `GAME.display rank`), which the behaviour tests read.
//!
//! The answer's age is on the wall clock under the heading ("Computed 3 min ago, at 14:00:00", with a warning dot
//! after [`OLD_AFTER_US`]): the service computes the advice in the background (ADVICE-BG) and its `at` is when.
//! Before the service's first result the page says "Advice is being prepared" (not an error) and asks again every
//! [`PREPARING_RETRY_US`]; a real time-out keeps the busy handling. The page asks again when it opens on an answer
//! older than [`REFRESH_AFTER_US`], and drops an answer received over an earlier connection.

use crate::ui::app::App;
use crate::ui::device_names::DeviceNames;
use crate::ui::format::with_unit;
use crate::ui::glossary;
use crate::ui::pages::history::ViewChange;
use crate::ui::source::{Command, SourceError};
use crate::ui::widgets;
use eframe::egui::{self, Color32, RichText};
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_wire::advice::{
    AdviceItem, AdviceReply, EventKind, ItemSeverity, ItemState, WorkloadBlock,
};

/// Longest shown string, bytes.
const MAX_SHOWN: usize = 1100;

/// An answer older than this shows its age in the warning colour, µs (1 h).
pub const OLD_AFTER_US: i64 = 3_600_000_000;
/// The page asks again when it opens on an answer older than this, µs (10 min).
pub const REFRESH_AFTER_US: i64 = 600_000_000;

/// ADVICE-BADGE: the window asks for the advice in the background, on every page, after this long since its last
/// request, µs (2 min); the service computes a new result every 10 minutes, so the side-bar count follows it within
/// this delay.
pub const BACKGROUND_PERIOD_US: i64 = 120_000_000;

/// While the service prepares its first result, the page asks again after this, µs (3 s).
pub const PREPARING_RETRY_US: i64 = 3_000_000;
/// What the page says while the service prepares its first result.
pub const PREPARING: &str = "Advice is being prepared";
/// The line under it.
pub const PREPARING_NOTE: &str = "The Perfy service computes the advice in the background, after its start and every 10 minutes; it shows here      when it is ready.";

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
    /// Show every item, not only those to act on.
    pub show_all: bool,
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

/// The count to show next to Advice in the side bar: the items in state Alert, Advised or Early signal,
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
    let acting = all_items(reply).filter(|i| to_act_on(i)).count();
    let alerts = all_items(reply)
        .filter(|i| i.state == ItemState::Alert)
        .count();
    (acting > 0).then_some(Badge { acting, alerts })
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

/// Whether an item asks for action (UIR-33's "To act on"): state Alert, Advised or Early signal. The one predicate of
/// the page's default filter, its "To act on (n)" count and the side-bar badge, so the numbers always agree
/// (ADVICE-BADGE).
pub fn to_act_on(item: &AdviceItem) -> bool {
    matches!(
        item.state,
        ItemState::Alert | ItemState::Advised | ItemState::EarlySignal
    )
}

/// The position of a state in the page's order.
fn order(state: ItemState) -> usize {
    glossary::ADVICE_ORDER
        .iter()
        .position(|s| *s == state)
        .unwrap_or(glossary::ADVICE_ORDER.len())
}

/// The items of a section in the page's order: by state, the collector's order within a state.
pub fn ordered(items: &[AdviceItem]) -> Vec<&AdviceItem> {
    let mut list: Vec<&AdviceItem> = items.iter().collect();
    list.sort_by_key(|i| order(i.state));
    list
}

/// Every item of a reply.
pub(crate) fn all_items(reply: &AdviceReply) -> impl Iterator<Item = &AdviceItem> {
    reply
        .day0
        .iter()
        .chain(reply.workloads.iter().flat_map(|w| w.items.iter()))
        .chain(reply.cross.iter())
}

/// The title of the item with rule id `id` in `reply` (LC-08: a rule id is not the shown name of an item); the id
/// itself only when no item of the reply has it.
pub fn title_of(reply: &AdviceReply, id: &str) -> String {
    all_items(reply)
        .find(|i| i.id.as_str() == id)
        .map_or_else(|| id.to_owned(), |i| i.title.as_str().to_owned())
}

/// The rank of `item` among the scored items `shown` (its section's items on screen, in the page's order): (rank,
/// count), its place in that order, 1 the first (LV-11, the user's pick of 2026-11-04: the rank was the score's place
/// among all items of the section, so with the first one under All only, or an alert above a higher score, the
/// list read "Rank 2 of 2" first). Neighbours with equal scores share a rank; `None` without a score or when `item`
/// is not shown.
pub fn rank(item: &AdviceItem, shown: &[&AdviceItem]) -> Option<(usize, usize)> {
    item.score.filter(|s| s.is_finite())?;
    let scored: Vec<&AdviceItem> = shown
        .iter()
        .copied()
        .filter(|i| i.score.is_some_and(f32::is_finite))
        .collect();
    let mut rank = 0;
    let mut previous: Option<f32> = None;
    for (n, i) in scored.iter().enumerate() {
        if previous != i.score {
            rank = n + 1;
        }
        previous = i.score;
        if std::ptr::eq(*i, item) {
            return Some((rank, scored.len()));
        }
    }
    None
}

/// The status chip's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Triangle,
    Diamond,
    HollowDiamond,
    HollowCircle,
    HollowSquare,
    Disc,
    Dash,
}

/// The shape of a state's chip (the state's name is always written next to it).
fn shape(state: ItemState) -> Shape {
    match state {
        ItemState::Alert => Shape::Triangle,
        ItemState::Advised => Shape::Diamond,
        ItemState::EarlySignal => Shape::HollowDiamond,
        ItemState::Watching => Shape::HollowCircle,
        ItemState::InsufficientEvidence => Shape::HollowSquare,
        ItemState::Ok => Shape::Disc,
        ItemState::NotApplicable => Shape::Dash,
    }
}

/// The colour of an item's state (BC-480, Y-12): the error colour for an alert and a critical item to act on, the
/// warning colour for Advised and a critical early signal, green for Ok; an early
/// signal is listed under "To act on" but has low evidence, so its chip is in the text colour, as Watching (its
/// hollow diamond tells it apart); the rest weak.
fn state_colour(ui: &egui::Ui, state: ItemState, severity: Option<ItemSeverity>) -> Color32 {
    let critical = severity == Some(ItemSeverity::Critical);
    match state {
        ItemState::Alert => widgets::error_colour(ui),
        ItemState::Advised if critical => widgets::error_colour(ui),
        ItemState::Advised => widgets::warn_colour(ui),
        ItemState::EarlySignal if critical => widgets::warn_colour(ui),
        ItemState::Ok => widgets::ok_colour(ui),
        ItemState::EarlySignal | ItemState::Watching => ui.visuals().text_color(),
        _ => ui.visuals().weak_text_color(),
    }
}

/// The status chip: a shape in the state's colour and the state's name.
fn chip(ui: &mut egui::Ui, id: &str, item: &AdviceItem) {
    let colour = state_colour(ui, item.state, item.severity);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    let stroke = egui::Stroke::new(1.5, colour);
    let r = 5.0;
    match shape(item.state) {
        Shape::Triangle => p.add(egui::Shape::convex_polygon(
            vec![
                c + egui::vec2(0.0, -r),
                c + egui::vec2(r, r),
                c + egui::vec2(-r, r),
            ],
            colour,
            egui::Stroke::NONE,
        )),
        Shape::Diamond | Shape::HollowDiamond => {
            let points = vec![
                c + egui::vec2(0.0, -r),
                c + egui::vec2(r, 0.0),
                c + egui::vec2(0.0, r),
                c + egui::vec2(-r, 0.0),
            ];
            if shape(item.state) == Shape::Diamond {
                p.add(egui::Shape::convex_polygon(
                    points,
                    colour,
                    egui::Stroke::NONE,
                ))
            } else {
                p.add(egui::Shape::closed_line(points, stroke))
            }
        }
        Shape::HollowCircle => p.circle_stroke(c, r - 0.5, stroke),
        Shape::HollowSquare => p.rect_stroke(
            egui::Rect::from_center_size(c, egui::vec2(2.0 * r - 1.0, 2.0 * r - 1.0)),
            0.0,
            stroke,
            egui::StrokeKind::Inside,
        ),
        Shape::Disc => p.circle_filled(c, r - 0.5, colour),
        Shape::Dash => p.line_segment([c - egui::vec2(r, 0.0), c + egui::vec2(r, 0.0)], stroke),
    };
    let word = glossary::advice_state(item.state);
    let r = ui.label(RichText::new(word).color(colour).strong());
    let name = format!("{id} state");
    r.widget_info(|| {
        let mut w = egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &name);
        w.current_text_value = Some(word.to_owned());
        w
    });
}

/// The hover text of a rank line: what orders the `count` ranked items shown `of` a section.
pub fn rank_reason(count: usize, of: &str) -> String {
    format!(
        "Its place among the {count} ranked items shown {of}: alerts first, then advice and early signals; within \
         each, the cheapest to act on first, then by how much of the time it limited the workload, how severe it is \
         and how sure Perfy is"
    )
}

/// The rank line of a scored item, its formula in the hover text and the accessible description.
fn rank_line(ui: &mut egui::Ui, id: &str, item: &AdviceItem, shown: &[&AdviceItem], of: &str) {
    let Some((rank, count)) = rank(item, shown) else {
        return;
    };
    let text = format!("Rank {rank} of {count} {of}");
    // H2-05: the reason in words; the score and its formula stay in the CLI report.
    let formula = rank_reason(count, of);
    let r = widgets::named_value(ui, &format!("{id} rank"), &text, false);
    ui.ctx()
        .accesskit_node_builder(r.id, |node| node.set_description(formula.clone()));
    r.on_hover_text(formula);
}

/// What a card needs to link to the data behind it: the window to show in History and the hover text saying which,
/// and the workload whose sessions "Show sessions" opens (`None`: every workload).
type HistoryLink = ((Timestamp, Timestamp), String, Option<u8>);

/// The id of the egui temporary value that carries a click on "Show sessions" to [`show`] (ui.md §12).
fn sessions_request_id() -> egui::Id {
    egui::Id::new("advice-show-sessions")
}

/// The id of the egui temporary value that carries a click on "Show in Measurements" to [`show`] (ADV-H).
/// The key of a "Why?" click: the lesson to open on Know your PC.
fn learn_request_id() -> egui::Id {
    egui::Id::new("perfy-advice-learn-request")
}

fn history_request_id() -> egui::Id {
    egui::Id::new("advice-show-in-history")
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

fn item_card(
    ui: &mut egui::Ui,
    reply: &AdviceReply,
    item: &AdviceItem,
    shown: &[&AdviceItem],
    of: &str,
    link: Option<&HistoryLink>,
    why: Option<&str>,
) {
    let id = safe(item.id.as_str());
    let name = safe(item.title.as_str());
    crate::ui::kit::card_frame(ui)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                chip(ui, &id, item);
                // H2-05: the rule id is not part of the title; it is the hover text for a bug report.
                ui.label(RichText::new(safe(item.title.as_str())).strong())
                    .on_hover_text(format!("Rule {id}"));
            });
            let (parts, all) = card_details(item);
            if !parts.is_empty() {
                widgets::named_value(
                    ui,
                    &format!("{id} details"),
                    &sentence(&parts.join(", ")),
                    false,
                )
                .on_hover_text(sentence(&all.join(", ")));
            }
            rank_line(ui, &id, item, shown, of);
            widgets::named_value(
                ui,
                &format!("{id} summary"),
                &safe(item.summary.as_str()),
                false,
            );
            // DEC-157: the lesson of Know your PC behind the item's rule, on a row of its own (BC-305).
            if let Some(lesson) = why {
                let r = ui
                    .small_button(WHY)
                    .on_hover_text("Opens the topic of Know your PC that explains what this item checks");
                r.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{id} why"))
                });
                if r.clicked() {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(learn_request_id(), lesson.to_owned()));
                }
            }
            let period = data_period(item);
            // A long data period wraps; the links follow on a row of their own, so that the text and the buttons
            // never share a box (the narrowest window, ui_widths).
            if let Some(p) = &period {
                widgets::named_value(
                    ui,
                    &format!("{id} data period"),
                    &format!("Based on {p}"),
                    false,
                );
            }
            if let Some((window, hover, workload)) = link {
                ui.horizontal_wrapped(|ui| {
                        if ui
                            .small_button("Show in Measurements")
                            .on_hover_text(hover)
                            .clicked()
                        {
                            ui.ctx().data_mut(|d| {
                                d.insert_temp(
                                    history_request_id(),
                                    (window.0.micros(), window.1.micros()),
                                )
                            });
                        }
                        // The evidence link (ui.md §3.7, §12): the sessions behind the item, those of its workload
                        // in the telemetry window (the exact range of one item is not on the wire).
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
                });
            }
            if item.state == ItemState::InsufficientEvidence && !item.missing.is_empty() {
                let missing: Vec<String> = item.missing.iter().map(|m| safe(m.as_str())).collect();
                widgets::named_value(
                    ui,
                    &format!("{id} next"),
                    &format!("Next: decided once Perfy reads {}", missing.join("; ")),
                    false,
                );
            }
            if !item.after.is_empty() {
                let after: Vec<String> = item
                    .after
                    .iter()
                    .map(|a| safe(&title_of(reply, a.as_str())))
                    .collect();
                widgets::named_value(
                    ui,
                    &format!("{id} after"),
                    &format!("After: {}", after.join(", ")),
                    false,
                );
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
            let lists: [(&str, Vec<String>); 4] = [
                (
                    "Evidence",
                    item.evidence
                        .iter()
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
                    "Missing inputs",
                    item.missing.iter().map(|m| safe(m.as_str())).collect(),
                ),
                (
                    "Sources",
                    item.sources.iter().map(|m| safe(m.as_str())).collect(),
                ),
                (
                    "Notes",
                    item.notes.iter().map(|m| safe(m.as_str())).collect(),
                ),
            ];
            for (title, lines) in lists {
                if lines.is_empty() {
                    continue;
                }
                // LC-08: the header names the item by its title; the id stays in the widget id. BC-2851: a title
                // longer than the card is cut with an ellipsis, whole in the accessible name and hover text.
                let heading = format!("{title} of {name} ({})", lines.len());
                let shown = widgets::header_text(ui, &heading);
                let cut = shown != heading;
                let header = egui::CollapsingHeader::new(shown)
                    .id_salt(format!("{id}-{title}"))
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
                if cut {
                    widgets::whole_header_name(&header.header_response, &heading);
                }
            }
        });
    ui.add_space(4.0);
}

/// The items of one section, ordered and filtered; a line says what the filter hides.
fn items(
    ui: &mut egui::Ui,
    app: &App,
    reply: &AdviceReply,
    name: &str,
    list: &[AdviceItem],
    of: &str,
    window: Option<((Timestamp, Timestamp), Option<u8>)>,
) {
    let link: Option<HistoryLink> = window.map(|((from, to), workload)| {
        let p = &app.profile;
        (
            (from, to),
            format!(
                "Show the telemetry window the advice was built from ({} to {}) in Measurements",
                p.date(from),
                p.date(to)
            ),
            workload,
        )
    });
    let shown: Vec<&AdviceItem> = ordered(list)
        .into_iter()
        .filter(|i| app.advice.show_all || to_act_on(i))
        .collect();
    if shown.is_empty() && !list.is_empty() {
        widgets::named_value(
            ui,
            &format!("{name} items"),
            &format!(
                "Nothing to act on; {} {} under All",
                list.len(),
                if list.len() == 1 { "item" } else { "items" }
            ),
            false,
        );
    }
    let inputs = crate::ui::pages::learn::Inputs::of(app);
    let machine = inputs.machine();
    let lessons = crate::ui::learn::catalogue();
    for item in &shown {
        let why = lessons
            .for_rule(&machine, crate::ui::learn::rule_of(item.id.as_str()))
            .map(|l| l.id.as_str());
        item_card(ui, reply, item, &shown, of, link.as_ref(), why);
    }
}

/// "Limited 40.6 %, Capped 40.0 %", with the codes for the hover text; a device named from the inventory (LUI-07),
/// and shares that round to 0.0 % left out of the shown text (LUI-30).
fn shares(app: &App, list: &[perfy_wire::advice::Share]) -> (String, String) {
    let p = &app.profile;
    let devices = DeviceNames::from_snapshot(app.model.inventory.as_ref().and_then(Option::as_ref));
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
            .filter(|min| {
                w.minimum
                    .as_ref()
                    .is_some_and(|m| m.as_str() == min.text(wl))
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
    if more.is_empty() {
        return generic();
    }
    let joiner = if min.both { " and " } else { " or " };
    Some(format!(
        "Early advice: based on {} of {name}; firmer after about {}.",
        seen.join(" and "),
        more.join(joiner)
    ))
}

/// "30 days" for a telemetry window: whole days, at least one (H2-06).
fn period_text((from, to): (Timestamp, Timestamp)) -> String {
    let days = (to.micros_since(from).max(0) as f64 / 86_400e6)
        .round()
        .max(1.0) as u64;
    format!("{days} {}", if days == 1 { "day" } else { "days" })
}

fn workload_section(
    ui: &mut egui::Ui,
    app: &App,
    reply: &AdviceReply,
    w: &WorkloadBlock,
    window: (Timestamp, Timestamp),
) {
    let name = glossary::workload_code(w.workload);
    let p = &app.profile;
    ui.add_space(6.0);
    ui.label(RichText::new(&name).heading().size(17.0));
    // DEC-138: the card says once how much its advice rests on, only while below the evidence minimum.
    if let Some(line) = early_advice_line(p, w) {
        widgets::named_value(ui, &format!("{name} early advice"), &line, false);
    }
    // DEC-143: no mean label confidence here; it describes the labelled seconds, not the evidence.
    let evidence = evidence_text(p, w);
    widgets::named_value(ui, &format!("{name} evidence"), &evidence, false);
    // H2-03: no evidence-minimum checklist line; the early-advice line above is the one statement (ui.md 3.7).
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
    if w.items.is_empty() && w.minimum.is_some() {
        widgets::named_value(
            ui,
            &format!("{name} items"),
            &format!(
                "Nothing to improve found for {} in the last {}",
                lower_first(&name),
                period_text(window)
            ),
            false,
        );
    }
    items(
        ui,
        app,
        reply,
        &name,
        &w.items,
        &format!("in {name}"),
        Some((window, Some(w.workload))),
    );
}

/// "Computed 2 h 00 min ago, at 14:00:00", the date added when the answer is from another day; whether it is old.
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
        format!("Computed {} ago, at {when}", p.duration(age as f64 / 1e6)),
        age > OLD_AFTER_US,
    )
}

/// "Show: (o) To act on (2) ( ) All (4)".
fn filter_row(ui: &mut egui::Ui, app: &mut App, reply: &AdviceReply) {
    let total = all_items(reply).count();
    let acting = all_items(reply).filter(|i| to_act_on(i)).count();
    ui.horizontal_wrapped(|ui| {
        ui.label("Show:");
        let state = &mut app.advice;
        ui.selectable_value(&mut state.show_all, false, format!("To act on ({acting})"));
        ui.selectable_value(&mut state.show_all, true, format!("All ({total})"));
    });
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    ui.heading("Advice");
    // ADVICE-BG: the result's age, under the heading.
    if let Some(Ok(at)) = app.advice.data.as_ref().map(|d| d.as_ref().map(|r| r.at)) {
        let (age, old) = as_of(app, at);
        widgets::with_dot(ui, (old).then(|| widgets::warn_colour(ui)), |ui| {
            // LA-06: the dot carries the warning, the explanation is plain (one pattern for a warning line).
            let r = ui.label(RichText::new(&age).color(ui.visuals().text_color()));
            r.widget_info(|| {
                let mut w =
                    egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Advice as of");
                w.current_text_value = Some(age.clone());
                w
            });
        });
    }
    // LD-05: while the service relabels the stored seconds, the advice may change when it ends; said near the top,
    // from the same line as the Inputs paragraph (it was only there, collapsed).
    if let Some(Ok(reply)) = &app.advice.data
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
    // BC-305: the note wraps after the button, inside a narrow window.
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !app.advice.is_pending(),
                egui::Button::new("Refresh advice"),
            )
            .clicked()
        {
            refresh(app);
        }
        ui.label(
            RichText::new(
                "Free fixes come first; purchases only after enough evidence per workload.",
            )
            .weak(),
        );
    });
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
    let data = app.advice.data.clone();
    let reply = match data {
        None => {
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
        Some(Err(e)) => {
            widgets::named_value(
                ui,
                "Advice status",
                &e.page_text("The advice could not be loaded"),
                false,
            );
            return;
        }
        Some(Ok(r)) => r,
    };
    ui.add_space(4.0);
    let p = &app.profile;
    let versions: Vec<String> = reply.versions.iter().map(u32::to_string).collect();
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
    egui::CollapsingHeader::new(format!("Inputs read ({})", inputs_count(&reply.inputs)))
        .id_salt("advice-inputs")
        .show(ui, |ui| {
            // H2-05: the classifier version is a detail of how the answer was made, not of the page header.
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
    ui.add_space(4.0);
    filter_row(ui, app, &reply);
    ui.add_space(6.0);
    ui.label(RichText::new("Setup checks").heading().size(17.0));
    let acting = reply.day0.iter().filter(|i| to_act_on(i)).count();
    widgets::named_value(
        ui,
        "Day-0 summary",
        &format!("{} checks, {acting} to act on", reply.day0.len()),
        false,
    );
    items(
        ui,
        app,
        &reply,
        "Day-0",
        &reply.day0,
        "among the setup checks",
        None,
    );
    // A workload Perfy never saw has no card and no mention (DEC-138).
    let seen: Vec<&WorkloadBlock> = reply.workloads.iter().filter(|w| has_data(w)).collect();
    if seen.is_empty() {
        ui.add_space(6.0);
        widgets::named_value(
            ui,
            "Workloads",
            "No labelled workload data in the window",
            false,
        );
    }
    for w in seen {
        workload_section(ui, app, &reply, w, (reply.from, reply.to));
    }
    ui.add_space(6.0);
    ui.label(RichText::new("Cross-workload").heading().size(17.0));
    if reply.cross.is_empty() {
        widgets::named_value(
            ui,
            "Cross-workload items",
            &format!(
                "No issue shared across workloads in the last {}",
                period_text((reply.from, reply.to))
            ),
            false,
        );
    }
    items(
        ui,
        app,
        &reply,
        "Cross-workload",
        &reply.cross,
        "across workloads",
        Some(((reply.from, reply.to), None)),
    );
    ui.add_space(6.0);
    events(ui, app, &reply);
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
    let heading = RichText::new("Changes, annotations and runs")
        .heading()
        .size(17.0);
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
    egui::CollapsingHeader::new(RichText::new(title).heading().size(17.0))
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

    /// UIR-33: Alert first, Not applicable last, the collector's order within a state.
    #[test]
    fn items_are_ordered_by_state_then_as_received() {
        let states = [
            ItemState::Ok,
            ItemState::NotApplicable,
            ItemState::Watching,
            ItemState::Advised,
            ItemState::InsufficientEvidence,
            ItemState::EarlySignal,
            ItemState::Alert,
            ItemState::Advised,
        ];
        let list: Vec<AdviceItem> = states
            .iter()
            .enumerate()
            .map(|(n, s)| AdviceItem {
                id: Line(format!("I{n}")),
                state: *s,
                ..item()
            })
            .collect();
        let ids: Vec<&str> = ordered(&list).iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["I6", "I3", "I7", "I5", "I2", "I4", "I0", "I1"]);
    }

    /// UIR-D19, LV-11: the rank is the place among the scored items shown, in their order (not the score's place):
    /// neighbours with equal scores share it; no score or not shown, no rank.
    #[test]
    fn a_rank_is_the_place_among_the_scored_items_shown() {
        let scored = |s: Option<f32>| AdviceItem { score: s, ..item() };
        let list = [
            scored(Some(0.031)),
            scored(Some(0.102)),
            scored(None),
            scored(Some(0.102)),
            scored(Some(f32::NAN)),
            scored(Some(0.5)),
        ];
        let shown: Vec<&AdviceItem> = list[..5].iter().collect();
        assert_eq!(rank(&list[0], &shown), Some((1, 3)));
        assert_eq!(rank(&list[1], &shown), Some((2, 3)));
        assert_eq!(rank(&list[3], &shown), Some((2, 3)));
        assert_eq!(rank(&list[2], &shown), None);
        assert_eq!(rank(&list[4], &shown), None);
        assert_eq!(rank(&list[5], &shown), None, "not shown");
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
            Some("Early advice: based on 2 sessions of gaming; firmer after about 1 more session.")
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
