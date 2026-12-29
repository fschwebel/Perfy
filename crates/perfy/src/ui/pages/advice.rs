//! Advice (docs/design/ui.md §3.7, advisor.md §7, DEC-210, DEC-203, DEC-207): a one-line header ("5 to act on ·
//! computed 3 min ago, at 14:00:00 · Refresh"), chips that filter the list by section, one ranked list of the items
//! to act on (Alert, then Advised, across the setup checks, the workloads and the cross-workload items), then
//! collapsed groups: for information, early signals, all good, not enough data, the changes, annotations and runs,
//! and the details (the period read, inventory, inputs read and each workload's evidence). Not applicable items are
//! not shown.
//!
//! Each item is a compact row ([`row`]): its state marker, title, one-line finding (the first sentence of its summary,
//! D-19) and cost; a row expands in place to its summary, cause, when, steps, purchase, evidence, notes, sources,
//! missing inputs, "Decline" and "Why?". The grouping and the order are [`groups`], which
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
use perfy_analyze::shares::{Digits, Shown, Split, split};
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_wire::advice::{
    AdviceItem, AdviceReply, EventKind, ItemSeverity, ItemState, WorkloadBlock,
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
    /// The request in flight.
    pending: Option<u64>,
    pub data: Option<Result<AdviceReply, SourceError>>,
    /// The connection the answer came over (`Model::connected_at` when it was taken). Item 527 (BC-3431): it was the
    /// connection the request was made on, but the session keeps a request made while the service is away and sends
    /// it on the next connection: its answer was then taken for one of an earlier connection, cleared with
    /// [`RECONNECTED`] and asked again.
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
    /// D-20: the connection (`Model::connected_at`) over which the page asked for the store's span ([`ask_span`]).
    span_asked: Option<Option<Timestamp>>,
}

impl AdviceState {
    /// Takes the answer to the request in flight, which came over `connection` (`Model::connected_at`); other answers
    /// are ignored.
    pub fn accept(
        &mut self,
        request: u64,
        result: Result<AdviceReply, SourceError>,
        connection: Option<Timestamp>,
    ) -> bool {
        match self.pending {
            Some(id) if id == request => {
                self.pending = None;
                let preparing =
                    matches!(&result, Err(e) if e.kind == crate::ui::source::ErrorKind::Preparing);
                if preparing && self.refresh_at.is_some() && matches!(self.data, Some(Ok(_))) {
                    return true;
                }
                self.refresh_at = None;
                self.data = Some(result);
                self.answered_on = Some(connection);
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
    app.advice.pending = Some(id);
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

/// Severity, cost and confidence of an item: "Warning", "free" or "medium cost" (T5-12: the row's form), "confidence
/// high"; no confidence for an item that concludes nothing (T5-07, BC-3122: a service before item 386 sent D3's
/// confidence while its BAR state was not known).
fn details(item: &AdviceItem) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = item.severity {
        parts.push(glossary::severity(s).to_owned());
    }
    if let Some(c) = item.cost {
        parts.push(glossary::cost_phrase(c).to_owned());
    }
    if let Some(c) = item
        .confidence
        .filter(|_| item.state != ItemState::InsufficientEvidence)
    {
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

/// The hover text of the count: how the list is ordered (`groups::ranked`). T5-03: the setup checks have no score;
/// at one cost they come before the scored items, in the analyzer's order (the BIOS update before the checks that
/// wait for it).
pub const ORDER_REASON: &str = "Alerts first, then advice; within each, the cheapest to act on first. At the same \
                                cost, the setup checks come first, the BIOS update before the checks that wait for \
                                it; then the workload items, by how much of the time the problem limited the \
                                workload, how severe it is and how sure Perfy is";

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

/// The button of an open row that declines its item (DEC-208); its hover text says what brings the item back by
/// itself ([`decline::hover`], T5-05, D-18).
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
    // T5-29: a key inside a fact or derived name in words ("decoded memory.0.part_number" is "Decoded memory module 1
    // part number"), abbreviations in capitals ("cpu line-up" is "CPU line-up", "x3d_misplaced" "X3D misplaced"); a
    // key template ("memory.slot.<j>.{locator,bank,populated}") stays as written (the technical detail, §12.7).
    let humanise = |name: &str| {
        let words: Vec<String> = name
            .split(' ')
            .map(|word| {
                let key = word.contains('.')
                    && word.split('.').all(|p| {
                        !p.is_empty()
                            && p.chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                    });
                if key {
                    return lower_first(&crate::ui::pages::sensors::inventory_key_name(word));
                }
                if word.contains(['<', '{', '.']) {
                    return word.to_owned();
                }
                word.split('_')
                    .map(|part| match part {
                        "cpu" => "CPU".to_owned(),
                        "gpu" => "GPU".to_owned(),
                        "igpu" => "iGPU".to_owned(),
                        "x3d" => "X3D".to_owned(),
                        "bios" => "BIOS".to_owned(),
                        "soc" => "SoC".to_owned(),
                        "ssd" => "SSD".to_owned(),
                        "smr" => "SMR".to_owned(),
                        "oem" => "OEM".to_owned(),
                        "ram" => "RAM".to_owned(),
                        "vram" => "VRAM".to_owned(),
                        "pci" => "PCI".to_owned(),
                        _ => part.to_owned(),
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        sentence(&words.join(" "))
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
        // T5-29: "BIOS date" keeps its capitals (it read "bios date").
        return format!(
            "Change of {} at {at}",
            lower_first(&crate::ui::pages::sensors::inventory_key_name(key))
        );
    }
    source.to_owned()
}

/// The cost of a row: "Free", "Low cost", "Medium cost", "High cost"; empty without a cost class.
pub fn cost_text(item: &AdviceItem) -> String {
    item.cost
        .map_or_else(String::new, |c| sentence(glossary::cost_phrase(c)))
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
            "Show the period the advice read ({}) in Measurements",
            period_dates(p, reply.from, reply.to)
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
/// the widest; each value wraps in its own column and is a node named "<title>: <part>" (`row::ItemNames`).
fn facts(ui: &mut egui::Ui, names: row::ItemNames<'_>, lines: &[(&str, &str, Fact)]) {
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
            let name = names.name(part);
            match value {
                Fact::Text(text) => {
                    let r = ui.add(egui::Label::new(text.as_str()).wrap());
                    r.widget_info(|| {
                        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, &name);
                        info.current_text_value = Some(text.clone());
                        info
                    });
                    names.tag(&r, part);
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
                        names.tag(&r, part);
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

/// The open part of a row, under its summary (DEC-210): the data period; the cause, the episodes, the items to do
/// first and a waiting item's missing inputs as label and value lines; "What to do" over the numbered steps, the
/// purchase and the possible gain; the notes in the weak colour; the collapsed evidence, sources and missing
/// inputs; then a row of "Decline", "Why?" and the links, the cost and confidence at its right in the weak colour.
/// T5-24: the times of the cause, the episodes and the evidence read in the page's local time (`p`).
#[allow(clippy::too_many_arguments)]
fn row_content(
    ui: &mut egui::Ui,
    p: &crate::ui::format::FormatProfile,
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
    let names = row::ItemNames {
        id: &id,
        title: &name,
    };
    let weak = ui.visuals().weak_text_color();
    // An early signal's row already says what its data is.
    if group != Group::EarlySignals
        && let Some(period) = data_period(item)
    {
        let text = format!("Based on {period}");
        let r = widgets::named_value_coloured(ui, &names.name("data period"), &text, weak);
        names.tag(&r, "data period");
    }
    let mut lines: Vec<(&str, &str, Fact)> = Vec::new();
    // DEC-206: the cause and the episodes, lifted out of the evidence.
    if let Some(c) = groups::cause(item) {
        lines.push(("Cause", "cause", Fact::Text(local_minutes(p, &safe(c)))));
    }
    if let Some(w) = groups::when(item) {
        lines.push(("When", "when", Fact::Text(local_minutes(p, &safe(w)))));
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
        // T5-15: "After" did not say which comes first.
        lines.push(("Do first", "after", Fact::After(after)));
    }
    // T5-06: what a waiting item lacks, as the labelled technical list (advisor.md §12.7 lets it name keys), not a
    // sentence built from it ("decided once Perfy reads inventory memory.<i>.part_number").
    let missing_fact = item.state == ItemState::InsufficientEvidence && !item.missing.is_empty();
    if missing_fact {
        lines.push(("Missing inputs", "missing", Fact::Text(missing_text(item))));
    }
    facts(ui, names, &lines);
    if !item.actions.is_empty() || item.purchase.is_some() || item.ceiling.is_some() {
        part_label(ui, "What to do");
    }
    for (n, a) in item.actions.iter().enumerate() {
        let part = format!("action {}", n + 1);
        let r = widgets::named_value(
            ui,
            &names.name(&part),
            &format!("{}. {}", n + 1, safe(a.as_str())),
            false,
        );
        names.tag(&r, &part);
    }
    if let Some(p) = &item.purchase {
        let r = widgets::named_value(
            ui,
            &names.name("purchase"),
            // T5-13: the service sends "high cost, only if ...: <what>"; the cost first, one colon.
            &format!("Purchase, {}", safe(p.as_str())),
            false,
        );
        names.tag(&r, "purchase");
    }
    if let Some(c) = &item.ceiling {
        let r = widgets::named_value(
            ui,
            &names.name("ceiling"),
            // T5-14: "Ceiling" did not read as the most the fix can gain. REL-F04 (BC-3149): a neutral label, since
            // the text says what kind of figure it gives (an upper bound, an estimate or a value measured on this
            // PC); "Upper bound of the gain" called estimates upper bounds.
            &format!("Possible gain: {}", safe(c.as_str())),
            false,
        );
        names.tag(&r, "ceiling");
    }
    if !item.notes.is_empty() {
        ui.add_space(2.0);
    }
    for (n, note) in item.notes.iter().enumerate() {
        let part = format!("notes {}", n + 1);
        let r = widgets::named_value_coloured(ui, &names.name(&part), &safe(note.as_str()), weak);
        names.tag(&r, &part);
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
                        local_stamps(p, &evidence_label(&safe(e.source.as_str()))),
                        local_minutes(p, &local_stamps(p, &safe(e.value.as_str())))
                    )
                })
                .collect(),
        ),
        (
            "Sources",
            item.sources.iter().map(|m| safe(m.as_str())).collect(),
        ),
        // Shown above as a fact line for a waiting item.
        (
            "Missing inputs",
            if missing_fact {
                Vec::new()
            } else {
                item.missing.iter().map(|m| safe(m.as_str())).collect()
            },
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
                    let part = format!("{} {}", title.to_lowercase(), n + 1);
                    let r = widgets::named_value(ui, &names.name(&part), l, false);
                    names.tag(&r, &part);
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
        let r = ui.small_button(DECLINE).on_hover_text(decline::hover(item));
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, names.name("decline")));
        names.tag(&r, "decline");
        if r.clicked() {
            ui.ctx()
                .data_mut(|d| d.insert_temp(decline_request_id(), decline::key(item)));
        }
        if let Some(lesson) = why {
            let r = ui.small_button(WHY).on_hover_text(
                "Opens the topic of Know your PC that explains what this item checks",
            );
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, names.name("why")));
            names.tag(&r, "why");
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
            // period the advice read (the exact range of one item is not on the wire).
            let whose = workload.map_or_else(
                || "every workload".to_owned(),
                |w| format!("the {} workload", glossary::workload_code(w)),
            );
            if ui
                .small_button("Show sessions")
                .on_hover_text(format!(
                    "Show the sessions of {whose} in the period the advice read, on Sessions & events"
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
            let r = widgets::named_value_coloured(ui, &names.name("details"), &details, weak);
            names.tag(&r, "details");
            r.on_hover_text(sentence(&all.join(", ")));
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
                let finding = local_minutes(&app.profile, &safe(&groups::finding(e.item)));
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
                        information: group == Group::Information,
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
                            row_content(
                                ui,
                                &app.profile,
                                reply,
                                e,
                                group,
                                link.as_ref(),
                                why,
                                on_page,
                            );
                        });
                }
            }
        });
    clicked
}

/// The Declined group (DEC-208): one line per declined item, "Undo" then the marker and "<title>: declined on
/// 2026-11-15; comes back by itself if it becomes advice" (D-18: what brings it back, [`decline::back_text`]; named
/// "<title>: declined"; the button "<title>: undo"; `row::ItemNames`).
fn declined_lines(ui: &mut egui::Ui, list: &[Entry<'_>], declines: &decline::Declines) {
    for e in list {
        let id = safe(e.item.id.as_str());
        let title = safe(e.item.title.as_str());
        let names = row::ItemNames {
            id: &id,
            title: &title,
        };
        let text = match decline::holding(declines, e.item) {
            Some(d) => format!(
                "{}: declined on {}; {}",
                safe(e.item.title.as_str()),
                safe(&d.date),
                decline::back_text(e.item, d)
            ),
            None => format!("{}: declined", safe(e.item.title.as_str())),
        };
        ui.horizontal(|ui| {
            let r = ui
                .small_button(UNDO)
                .on_hover_text("Brings this item back to the advice");
            r.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, names.name("undo"))
            });
            names.tag(&r, "undo");
            if r.clicked() {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(undo_request_id(), decline::key(e.item)));
            }
            let _ = row::line(
                ui,
                names,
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

/// The missing inputs of an item, escaped and joined by "; ".
fn missing_text(item: &AdviceItem) -> String {
    let missing: Vec<String> = item.missing.iter().map(|m| safe(m.as_str())).collect();
    missing.join("; ")
}

/// Draws `list` as one line each ("All good", "Not enough data"): the marker, then "<title>: <finding>", cut to the
/// width (the whole text and, for a waiting item, its missing inputs in the hover text); named "<title>: <part>" (`row::ItemNames`).
fn lines(
    ui: &mut egui::Ui,
    p: &crate::ui::format::FormatProfile,
    list: &[Entry<'_>],
    part: &str,
    reveal: Option<&str>,
) {
    for e in list {
        let id = safe(e.item.id.as_str());
        let title = safe(e.item.title.as_str());
        let names = row::ItemNames {
            id: &id,
            title: &title,
        };
        let text = format!(
            "{}: {}",
            title,
            local_minutes(p, &safe(&groups::finding(e.item)))
        );
        // T5-06: only a waiting item lists what it lacks (a passed check may carry a missing input it did without).
        let hover = if e.item.state == ItemState::InsufficientEvidence && !e.item.missing.is_empty()
        {
            format!("Missing inputs: {}", missing_text(e.item))
        } else {
            String::new()
        };
        let r = row::line(
            ui,
            names,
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

/// The shares of the states and of the limiters of `w` as the page and `perfy report` list them, rounded together in
/// tenths so that Limited is the sum of its limiters ([`split`], item 623).
pub(crate) fn workload_shares(w: &WorkloadBlock) -> Split {
    let parts = |list: &[perfy_wire::advice::Share]| -> Vec<f64> {
        list.iter().map(|s| f64::from(s.share)).collect()
    };
    let limited = perfy_analyze::label::State::Limited.name();
    split(
        &parts(&w.states),
        w.states.iter().position(|s| s.name.as_str() == limited),
        &parts(&w.limiters),
        1.0,
        Digits::Tenth,
    )
}

/// "Limited 40.6 %, Capped 40.0 %" of `list` with its rounded shares `rounded` ([`workload_shares`]), with the codes for
/// the hover text; a device named from the inventory (LUI-07). A share above zero that rounds to zero reads "under
/// 0.1 %" (item 623, A-08; LUI-30 left it out).
fn shares(app: &App, list: &[perfy_wire::advice::Share], rounded: &[Shown]) -> (String, String) {
    let p = &app.profile;
    let devices = app.model.device_names();
    let mut shown = Vec::with_capacity(list.len());
    let mut codes = Vec::with_capacity(list.len());
    for (s, share) in list.iter().zip(rounded) {
        let raw = safe(s.name.as_str());
        let (name, code) = glossary::share_name_with(&raw, &devices);
        codes.push(code.unwrap_or(raw));
        if !share.is_zero() {
            shown.push(format!("{name} {}", p.share(*share)));
        }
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

/// The one line of a workload's evidence in Details while the workload is below its evidence minimum (DEC-138):
/// "Early signals only: 25 min 00 s and 4 builds of compiling so far; full advice needs at least 1 h 35 min more or
/// 6 more builds.". It names what is missing, from the block's sessions and seconds and this build's rule
/// (`workload_rules::Minimum`): the time, the sessions (builds for Compiling) or both, with the remainder in whole
/// minutes, and the days the sessions must span. `None` once the minimum is met and for a workload without rules.
/// When the collector's minimum text is not this build's rule, or the numbers say it is met although the block does
/// not, the line says so without a remainder.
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
            "Early signals only: {time} of {name} so far; full advice needs more data."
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
        // Whole minutes, rounded up, without seconds (T5-16): "1 h 50 min more", "30 min more".
        let left = (goal_seconds - w.seconds).div_ceil(60);
        more.push(format!("{} more", whole_minutes(p, left)));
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
    // T5-16: the sessions of the workload "on 1 day", not "1 day of gaming" (24 h).
    let mut so_far = if seen.is_empty() {
        name.clone()
    } else {
        format!("{} of {name}", seen.join(" and "))
    };
    if days_left > 0 {
        let days = u64::from(w.days);
        so_far.push_str(&format!(
            " on {days} {}",
            if days == 1 { "day" } else { "days" }
        ));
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
    // T5-16: "early signals" as the state and its group name them; the minimum is necessary, not sufficient (each
    // item must also recur, DEC-205), hence "at least".
    Some(format!(
        "Early signals only: {so_far} so far; full advice needs at least {more}."
    ))
}

/// `minutes` as a duration without seconds: "30 min", "1 h 50 min" (the parts joined by no-break spaces, BC-225).
fn whole_minutes(p: &crate::ui::format::FormatProfile, minutes: u64) -> String {
    if minutes < 60 {
        with_unit(&minutes.to_string(), "min")
    } else {
        p.duration(minutes.saturating_mul(60) as f64)
    }
}

/// What the empty list says (T5-02): no period (the answer's window is always the last 30 days, whatever the store
/// holds, and the setup checks read the current inventory), and when items to act on were declined, where they are.
pub fn empty_list_text(declined: usize) -> String {
    match declined {
        0 => "Nothing to act on now".to_owned(),
        1 => "Nothing else to act on now; 1 declined item is under Declined".to_owned(),
        n => format!("Nothing else to act on now; {n} declined items are under Declined"),
    }
}

/// A day, µs.
const DAY_US: i64 = 86_400_000_000;

/// When Perfy started recording, from the store's oldest samples (`HistorySpan`): the oldest raw sample when it lies
/// within a day of the oldest minute rollup (the rollups are dated by their UTC day, so the oldest of them is the start
/// of the first day), else the oldest minute rollup (the raw samples of a longer history were deleted); `None` for a
/// store without samples. The history tier is left out (item 633, review span-1): it holds the System-log events that
/// the first read imports from the 30 days before the install. Every history size that keeps 30 days or more keeps
/// the minute rollups 30 days or more (`perfy_model::retention::Choice::tiers`), so the 30 days the workload rules read
/// are seen without it.
pub(crate) fn recording_start(span: &perfy_wire::settings::HistorySpan) -> Option<Timestamp> {
    let earliest = [span.raw, span.minute].into_iter().flatten().min()?;
    Some(match span.raw {
        Some(raw) if raw.micros_since(earliest) < DAY_US => raw,
        _ => earliest,
    })
}

/// D-20: the line under an empty list while the store holds less than the period the workload rules read
/// (`lookback::WORKLOAD_DAYS`, 30 days), so that an empty list on a new install does not read as a clean bill of
/// health: how long Perfy has recorded, in whole days, from its oldest data (`span`, protocol 8) to `at` (the advice's
/// evaluation, or the span's reading when later). With a history size that keeps fewer days (`kept`, the days of the
/// sessions and episodes), the history never reaches the period, which the line says instead. `None` when the span
/// is not known (the empty list says only that nothing is to act on) and once the store holds the whole period.
pub fn recorded_text(
    span: Option<&perfy_wire::settings::HistorySpan>,
    at: Timestamp,
    kept: Option<i64>,
) -> Option<String> {
    let period = perfy_analyze::advice::lookback::WORKLOAD_DAYS;
    if let Some(days) = kept.filter(|d| *d < period) {
        return Some(format!(
            "The history size in Settings keeps {}; workload advice looks at the last {period} days.",
            crate::ui::pages::recording::span_text(days)
        ));
    }
    let span = span?;
    let now = at.max(span.now);
    let micros = recording_start(span).map_or(0, |start| now.micros_since(start).max(0));
    let days = micros / DAY_US;
    if days >= period {
        return None;
    }
    Some(match days {
        0 => "Perfy has recorded for less than a day so far; workload advice needs a few days of use.".to_owned(),
        1 => "Perfy has recorded for 1 day so far; workload advice needs more days of use.".to_owned(),
        n => format!("Perfy has recorded for {n} days so far; workload advice needs more days of use."),
    })
}

/// D-20: asks the service for the store's span (`HistorySpan`, protocol 8, item 219) while the list is empty and the
/// window holds none: once per connection (an answer, an error or an older service's refusal is kept until the next
/// connection), so that this store-wide read is not repeated every minute (security review of item 219, L2). Settings
/// asks for it too while it is shown, and Sessions & events while one of its lists is empty (item 623, BC-3528).
pub(crate) fn ask_span(app: &mut App) {
    if !app.model.is_connected()
        || app.model.history_span.is_some()
        || app.advice.span_asked == Some(app.model.connected_at)
    {
        return;
    }
    app.advice.span_asked = Some(app.model.connected_at);
    app.send(Command::HistorySpan);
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
    let rounded = workload_shares(w);
    let (text, codes) = shares(app, &w.states, &rounded.states);
    if !text.is_empty() {
        widgets::named_value(
            ui,
            &format!("{name} states"),
            // T5-26: what the shares are of.
            &format!("Time by state: {text}"),
            false,
        )
        .on_hover_text(codes);
    }
    let (text, codes) = shares(app, &w.limiters, &rounded.limiters);
    if !text.is_empty() {
        widgets::named_value(
            ui,
            &format!("{name} limiters"),
            &format!("Time by limiting part: {text}"),
            false,
        )
        .on_hover_text(codes);
    }
    // T5-26: the median of the sessions' median frame rates, and the lowest of their 1 % lows (`workload_rules`).
    if let (Some(a), Some(b)) = (w.fps_p50, w.fps_p1) {
        widgets::named_value(
            ui,
            &format!("{name} frame rate"),
            &format!(
                "Frame rate: typical session median {}; lowest {} low of a session {}",
                with_unit(&p.number(f64::from(a), 1), "fps"),
                with_unit("1", "%"),
                with_unit(&p.number(f64::from(b), 1), "fps")
            ),
            false,
        );
    }
}

/// "Details" (collapsed): the period the advice read, the inventory, the inputs read with the classifier version, and
/// the evidence of each workload Perfy has seen (DEC-138, DEC-143).
fn details_group(ui: &mut egui::Ui, app: &App, reply: &AdviceReply) {
    egui::CollapsingHeader::new(RichText::new("Details").strong())
        .id_salt("advice-details")
        .default_open(false)
        .show(ui, |ui| {
            let p = &app.profile;
            // T5-25: "telemetry window" is internal wording ("window" reads as the application's).
            widgets::named_value(
                ui,
                "Advice window",
                &format!("Period read: {}", period_dates(p, reply.from, reply.to)),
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
                // Item 374: the dates of the Advice window row, not "the window". Item 623 (BC-3528): from the
                // store's first data when the store is younger than the period, as the event list says it.
                let start = app
                    .model
                    .history_span
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .and_then(recording_start);
                widgets::named_value(
                    ui,
                    "Workloads",
                    &format!(
                        "No labelled workload data {}",
                        none_dates(p, (reply.from, reply.to), start)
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
        // T5-04: what Refresh reads again (`perfy-collector` `advice_cmd::READ_AGAIN`); `.wslconfig` is not.
        let refresh = ui
            .add_enabled(!app.advice.is_pending(), egui::Button::new("Refresh"))
            .on_hover_text(REFRESH_HOVER);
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

/// The hover text of Refresh (T5-04): the facts it reads again, as the service's Inputs paragraph and the inventory
/// line name them; the rest is the last inventory snapshot's.
pub const REFRESH_HOVER: &str = "Reads the power plan, the V-Cache service and driver, the page file and the PATH \
                                 folders again and computes the advice now; the other facts come from the last \
                                 inventory";

/// The note while a refresh is computed (T5-04).
pub const REFRESHING: &str = "Computing the advice again; the advice below is the previous one";

/// The chips above the list ("Show: All (5) Setup (2) Gaming (2) Across workloads (1)"): one per section with an item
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
        widgets::named_value(ui, "Advice refresh", REFRESHING, false);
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
        let declined_to_act_on = all
            .iter()
            .filter(|e| {
                groups::group(e.item) == Group::ToActOn
                    && group_of(e.item, &declines) == Group::Declined
            })
            .count();
        widgets::named_value(
            ui,
            "Advice list",
            &empty_list_text(declined_to_act_on),
            false,
        );
        // D-20: how long Perfy has recorded, while the store holds less than the workload rules read.
        let span = app
            .model
            .history_span
            .as_ref()
            .and_then(|r| r.as_ref().ok());
        let kept = app
            .model
            .settings
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(|s| s.choice.tiers().rest_days);
        if let Some(text) = recorded_text(span, reply.at, kept) {
            widgets::named_value(ui, "Advice history", &text, false);
        }
        ask_span(app);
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
            lines(ui, &app_ref.profile, &good, "all good", reveal_key);
        },
    );
    group_fold(
        ui,
        "advice-waiting",
        "Not enough data",
        waiting.len(),
        opens(Group::NotEnoughData),
        |ui| {
            lines(
                ui,
                &app_ref.profile,
                &waiting,
                "not enough data",
                reveal_key,
            );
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
    // Item 623 (BC-3528): Details' empty workload line starts where the store does.
    if !reply.workloads.iter().any(has_data) {
        ask_span(app);
    }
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

/// Item 570 (BC-3528): where an empty list's sentence "None from ... to ..." starts: the store's first data (`start`,
/// from the history span) when it lies after the period's start and not after its end, since nothing earlier was
/// recorded; else the period's start (`from`: the span is not known, or the store is older than the period).
pub fn events_period_start(from: Timestamp, to: Timestamp, start: Option<Timestamp>) -> Timestamp {
    match start {
        Some(start) if start > from && start <= to => start,
        _ => from,
    }
}

/// The dates of a period: "2026-09-04 to 2026-10-04", the date alone when both are the same (item 623, R-B-24).
fn period_dates(p: &crate::ui::format::FormatProfile, from: Timestamp, to: Timestamp) -> String {
    let (first, last) = (p.date(from), p.date(to));
    if first == last {
        last
    } else {
        format!("{first} to {last}")
    }
}

/// When an empty list's sentence holds (`from`..`to`, begun where the store's first data `start` lie,
/// [`events_period_start`]): "from 2026-09-04 to 2026-10-04"; a single day as "on 2026-12-23", with "(Perfy has
/// recorded since 14:05)" when the store's first data lie in that day, since nothing before them was recorded (item
/// 623, R-B-24: it read "from 2026-12-23 to 2026-12-23"). No time is given while the store's start is not known.
pub fn none_dates(
    p: &crate::ui::format::FormatProfile,
    (from, to): (Timestamp, Timestamp),
    start: Option<Timestamp>,
) -> String {
    let from = events_period_start(from, to, start);
    let day = p.date(to);
    if p.date(from) != day {
        return format!("from {}", period_dates(p, from, to));
    }
    match start.filter(|s| p.date(*s) == day) {
        Some(start) => format!(
            "on {day} (Perfy has recorded since {})",
            p.time_to_the_minute(start)
        ),
        None => format!("on {day}"),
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
    // Item 554 (BC-3329): the rows the service's read refused (its note is among the inputs) are in no list either.
    let not_read = glossary::events_not_read(reply.inputs.iter().map(|l| l.as_str()));
    if reply.events.is_empty() {
        ui.label(heading);
        // T5-28: the dates of the Details' period, not "the window" (item 374).
        let p = &app.profile;
        // With rows not read, "None" would say that nothing happened.
        let none = if not_read > 0 { "None listed" } else { "None" };
        // Item 570 (BC-3528): the sentence starts where the store does, so that a new store does not read as read
        // over the whole period.
        let start = app
            .model
            .history_span
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(recording_start);
        widgets::named_value(
            ui,
            "Events",
            &format!("{none} {}", none_dates(p, (reply.from, reply.to), start)),
            false,
        );
        if let Some(text) = glossary::events_left_out_text(&app.profile, left_out) {
            widgets::named_value(ui, "Events left out", &text, false);
        }
        if let Some(text) = glossary::events_not_read_text(
            &app.profile,
            not_read,
            glossary::NotReadReason::AdviceInputs,
        ) {
            widgets::named_value(ui, "Events not read", &text, false);
        }
        ask_span(app);
        return;
    }
    let texts: Vec<(Timestamp, EventKind, String)> = reply
        .events
        .iter()
        .map(|e| (e.at, e.kind, safe(e.text.as_str())))
        .collect();
    let rows = glossary::event_rows(texts.iter().map(|(at, k, t)| (*at, *k, t.as_str())));
    let p = app.profile.clone();
    let mut counts = vec![format!("{} listed", rows.len())];
    if left_out > 0 {
        counts.push(format!("{} more not listed", p.number(left_out as f64, 0)));
    }
    if not_read > 0 {
        counts.push(format!("{} not read", p.number(not_read as f64, 0)));
    }
    let title = if counts.len() > 1 {
        format!("Changes, annotations and runs ({})", counts.join(", "))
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
                let (label, text) = glossary::event_line(r.kind, &r.text);
                format!("{} {label}: {text}", p.date_time(r.at))
            };
            for (n, r) in main.iter().enumerate() {
                widgets::named_value(ui, &format!("Event {}", n + 1), &line(r), false);
            }
            let minor: Vec<String> = minor.iter().map(|r| line(r)).collect();
            widgets::minor_changes(ui, "advice-minor-events", "Minor event", &minor);
            if let Some(text) = glossary::events_left_out_text(&p, left_out) {
                widgets::named_value(ui, "Events left out", &text, false);
            }
            if let Some(text) =
                glossary::events_not_read_text(&p, not_read, glossary::NotReadReason::AdviceInputs)
            {
                widgets::named_value(ui, "Events not read", &text, false);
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

/// `text` (a cause or when line, whose times the analysis writes in UTC to the minute, "longest 77 s on 2026-10-01
/// 20:35 UTC, 22 s on 2026-10-03 11:43") with every such time in the page's local time and without its "UTC" (T5-24:
/// only the first time carried "UTC", so the next ones read as local on a page in local time).
pub fn local_minutes(p: &crate::ui::format::FormatProfile, text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut copied = 0usize;
    while i + 16 <= bytes.len() {
        let Some((t, len)) = utc_minute(bytes.get(i..).unwrap_or_default()) else {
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

/// A UTC time to the minute at the start of `b` (`YYYY-MM-DD HH:MM`, not followed by seconds, an optional " UTC")
/// and its length in bytes.
fn utc_minute(b: &[u8]) -> Option<(perfy_model::time::Timestamp, usize)> {
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|s| s.iter().all(u8::is_ascii_digit));
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    let shape = digits(0..4)
        && at(4, b'-')
        && digits(5..7)
        && at(7, b'-')
        && digits(8..10)
        && at(10, b' ')
        && digits(11..13)
        && at(13, b':')
        && digits(14..16)
        && !b.get(16).is_some_and(|c| *c == b':' || c.is_ascii_digit());
    if !shape {
        return None;
    }
    let text = std::str::from_utf8(b.get(..16)?).ok()?;
    let (date, time) = text.split_at(10);
    let t = crate::cli::report::parse_utc(&format!("{date}T{}:00Z", time.trim_start()))?;
    let len = if b.get(16..20) == Some(b" UTC".as_slice()) {
        20
    } else {
        16
    };
    Some((t, len))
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

    /// Item 623 (R-B-24): the day of an empty list's sentence is the reader's, not UTC's: at UTC+02:00, a store begun at
    /// 23:30 UTC and a period that ends at 08:00 UTC the next date lie in one day, and one begun at 21:30 UTC in two.
    #[test]
    fn a_one_day_sentence_follows_the_readers_time_zone() {
        let mut p = crate::ui::format::FormatProfile::user_custom();
        p.zone = crate::ui::tz::TimeZone {
            name: "test".to_owned(),
            bias_min: -120,
            daylight: None,
            fallback: false,
            windows: None,
        };
        let at = |s: &str| crate::cli::report::parse_utc(s).expect("time");
        let period = (at("2026-11-23T08:00:00Z"), at("2026-12-23T08:00:00Z"));
        let (same, before) = (at("2026-12-22T23:30:15Z"), at("2026-12-22T21:30:00Z"));
        assert_eq!(
            [
                none_dates(&p, period, Some(same)),
                none_dates(&p, period, Some(before)),
                none_dates(&p, period, None),
                none_dates(&p, (same, period.1), None),
            ],
            [
                format!("on {} (Perfy has recorded since 01:30)", p.date(same)),
                format!("from {} to {}", p.date(before), p.date(same)),
                format!("from {} to {}", p.date(period.0), p.date(same)),
                format!("on {}", p.date(same)),
            ]
        );
    }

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
        assert_eq!(evidence_label("derived x3d_misplaced"), "X3D misplaced");
        assert_eq!(evidence_label("telemetry data period"), "Data period");
        // Item 396: the device line of a workload item.
        assert_eq!(evidence_label(decline::DEVICE_SOURCE), "Device");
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

    /// T5-29 (BC-3123): a key inside a fact or derived name reads in words and abbreviations keep their capitals; a
    /// key template is kept as written.
    #[test]
    fn keys_and_abbreviations_inside_fact_names_read_in_words() {
        assert_eq!(
            evidence_label("derived decoded memory.0.part_number"),
            "Decoded memory module 1 part number"
        );
        assert_eq!(evidence_label("fact cpu line-up"), "CPU line-up");
        assert_eq!(
            evidence_label("fact cpu Ryzen 9 7950X"),
            "CPU Ryzen 9 7950X"
        );
        assert_eq!(
            evidence_label("derived board slots from memory.slot.<j>.{locator,bank,populated}"),
            "Board slots from memory.slot.<j>.{locator,bank,populated}"
        );
        assert_eq!(
            evidence_label("fact AMD's SoC voltage guidance for AM5"),
            "AMD's SoC voltage guidance for AM5"
        );
        assert_eq!(
            evidence_label("change bios.date at 2026-10-03T12:00:00Z"),
            "Change of BIOS date at 2026-10-03T12:00:00Z"
        );
    }

    /// T5-24 (BC-3124): every UTC time of a cause or when line reads in local time, the ones the analysis leaves
    /// without "UTC" too; a time with seconds or another shape is left to `local_stamps` or kept.
    #[test]
    fn the_times_of_a_when_line_read_in_local_time() {
        let p = crate::ui::format::FormatProfile::en_us();
        let at = |s: &str| crate::cli::report::parse_utc(s).expect("time");
        let (a, b) = (at("2026-10-01T20:35:00Z"), at("2026-10-03T11:43:00Z"));
        assert_eq!(
            local_minutes(
                &p,
                "12 times on 3 days; longest 77 s on 2026-10-01 20:35 UTC, 22 s on 2026-10-03 11:43"
            ),
            format!(
                "12 times on 3 days; longest 77 s on {}, 22 s on {}",
                p.date_time(a),
                p.date_time(b)
            )
        );
        for kept in [
            "on 2026-10-01 20:35:10 UTC",
            "on 2026-10-01 2035",
            "2026-13-01 20:35",
            "between 2026-10-01 and 2026-10-03",
            "\u{e9}2026-10-01 20:3",
            "",
        ] {
            let shown = local_minutes(&p, kept);
            assert!(
                shown == kept || !shown.contains("2026-1"),
                "{kept:?}: {shown:?}"
            );
        }
        assert_eq!(
            local_minutes(&p, "on 2026-10-01 20:35:10 UTC"),
            "on 2026-10-01 20:35:10 UTC"
        );
    }

    /// T5-02: the empty list names no period, and says where declined items to act on are.
    #[test]
    fn the_empty_list_names_no_period() {
        assert_eq!(empty_list_text(0), "Nothing to act on now");
        assert_eq!(
            empty_list_text(1),
            "Nothing else to act on now; 1 declined item is under Declined"
        );
        assert_eq!(
            empty_list_text(3),
            "Nothing else to act on now; 3 declined items are under Declined"
        );
    }

    /// Item 633 (review span-1, BC-3812): the history tier of the span starts at the System-log events that the first
    /// read imports from the 30 days before the install; a store that started 2 h ago still reads as recorded for less
    /// than a day (counted from the history tier, it read as holding the whole period and the line went).
    #[test]
    fn the_recorded_time_leaves_out_the_imported_system_log_events() {
        use perfy_wire::settings::HistorySpan;
        let at = Timestamp::from_secs(1_800_000_000);
        let raw = Timestamp::from_secs(1_800_000_000 - 2 * 3600);
        let span = HistorySpan {
            now: at,
            raw: Some(raw),
            minute: Some(Timestamp::from_secs(
                raw.micros() / 1_000_000 / 86_400 * 86_400,
            )),
            history: Some(Timestamp::from_secs(1_800_000_000 - 30 * 86_400)),
        };
        assert_eq!(
            recorded_text(Some(&span), at, None).as_deref(),
            Some(
                "Perfy has recorded for less than a day so far; workload advice needs a few days of use."
            )
        );
    }

    /// D-20: the line under an empty list says how long Perfy has recorded, in whole days ("1 day", never "0 days"),
    /// while the store holds less than the 30 days the workload rules read; nothing without a span or from 30 days.
    #[test]
    fn the_empty_list_says_how_long_perfy_has_recorded() {
        use perfy_wire::settings::HistorySpan;
        let at = Timestamp::from_secs(1_800_000_000);
        let hours = |h: i64| Timestamp::from_secs(1_800_000_000 - h * 3600);
        // A store that started `h` hours before `at`: raw samples from then, rollups from the start of that UTC day.
        let started = |h: i64| {
            let raw = hours(h);
            let day = Timestamp::from_secs(raw.micros() / 1_000_000 / 86_400 * 86_400);
            HistorySpan {
                now: at,
                raw: Some(raw),
                minute: Some(day),
                history: Some(day),
            }
        };
        let text = |span: &HistorySpan| recorded_text(Some(span), at, None);
        let under = "Perfy has recorded for less than a day so far; workload advice needs a few days of use.";
        assert_eq!(text(&started(2)).as_deref(), Some(under));
        assert_eq!(
            text(&started(23)).as_deref(),
            Some(under),
            "the day's rollups"
        );
        assert_eq!(
            text(&started(24)).as_deref(),
            Some("Perfy has recorded for 1 day so far; workload advice needs more days of use.")
        );
        assert_eq!(
            text(&started(3 * 24 + 5)).as_deref(),
            Some("Perfy has recorded for 3 days so far; workload advice needs more days of use.")
        );
        assert!(text(&started(29 * 24 + 23)).is_some_and(|t| t.contains("for 29 days")));
        assert_eq!(text(&started(30 * 24)), None, "the whole period");
        // A long history whose raw samples were deleted: the oldest rollup counts.
        let long = HistorySpan {
            raw: Some(hours(10 * 24)),
            ..started(400 * 24)
        };
        assert_eq!(text(&long), None);
        // An empty store, and times after the evaluation (another clock): less than a day.
        let empty = HistorySpan {
            now: at,
            raw: None,
            minute: None,
            history: None,
        };
        assert_eq!(text(&empty).as_deref(), Some(under));
        let later = HistorySpan {
            now: at,
            raw: Some(hours(-5)),
            minute: None,
            history: None,
        };
        assert_eq!(text(&later).as_deref(), Some(under));
        // A span read after the evaluation counts up to its reading.
        let read_later = HistorySpan {
            now: Timestamp::from_secs(1_800_000_000 + 2 * 86_400),
            ..started(2)
        };
        assert!(text(&read_later).is_some_and(|t| t.contains("for 2 days")));
        assert_eq!(recorded_text(None, at, None), None, "no span known");
        // Absurd times (AGENTS.md section 15): no panic; a span over the whole range reads as long.
        let absurd = HistorySpan {
            now: Timestamp::from_micros(i64::MAX),
            raw: Some(Timestamp::from_micros(i64::MIN)),
            minute: Some(Timestamp::from_micros(i64::MAX)),
            history: None,
        };
        assert_eq!(
            recorded_text(Some(&absurd), Timestamp::from_micros(i64::MIN), None),
            None
        );
        // A history size that keeps fewer days than the period: said whatever the span.
        let week =
            "The history size in Settings keeps 1 week; workload advice looks at the last 30 days.";
        assert_eq!(recorded_text(None, at, Some(7)).as_deref(), Some(week));
        assert_eq!(
            recorded_text(Some(&started(2)), at, Some(7)).as_deref(),
            Some(week)
        );
        assert_eq!(
            recorded_text(Some(&started(2)), at, Some(30)).as_deref(),
            Some(under)
        );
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
            "advised (medium cost, confidence high, score 0.102)"
        );
        // T5-07 (BC-3122): an item that concludes nothing shows no confidence, whatever the service sends.
        let mut open = item();
        open.state = ItemState::InsufficientEvidence;
        open.state_text = Line("insufficient evidence".to_owned());
        open.cost = Some(ItemCost::Free);
        open.score = None;
        assert_eq!(state_line(&open), "insufficient evidence (free)");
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
            pending: Some(7),
            ..AdviceState::default()
        };
        let err = || Err(SourceError::new(crate::ui::source::ErrorKind::Server, "x"));
        assert!(!s.accept(6, err(), None));
        assert!(s.data.is_none());
        assert!(s.accept(7, err(), None));
        assert!(!s.is_pending());
    }

    /// DEC-138: the early-advice line names the missing time or sessions with the remainder; none once the minimum
    /// is met; a minimum text this build does not know gives no remainder; absurd numbers do not panic. T5-16: the
    /// remainder is in whole minutes ("30 min more", not "30 min 00 s"), without "about", the days are days with
    /// sessions ("2 sessions of gaming on 1 day"), and the state is named as its group names it.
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
                "Early signals only: 1\u{a0}h\u{a0}30\u{a0}min and 1 build of compiling so far; \
                 full advice needs at least 30\u{a0}min more or 9 more builds."
            )
        );
        // Rendering (DEC-172): renders, either condition.
        assert_eq!(
            early_advice_line(&p, &block(8, 1, 1800, "≥ 3 renders or ≥ 2 h")).as_deref(),
            Some(
                "Early signals only: 30\u{a0}min\u{a0}00\u{a0}s and 1 render of rendering so far; \
                 full advice needs at least 1\u{a0}h\u{a0}30\u{a0}min more or 2 more renders."
            )
        );
        // Gaming with enough time: only the sessions are missing.
        assert_eq!(
            early_advice_line(&p, &block(2, 2, 3 * 3600, "≥ 3 sessions and ≥ 3 h")).as_deref(),
            Some(
                "Early signals only: 2 sessions of gaming on 1 day so far; full advice needs at least 1 more \
                 session, on 1 more day."
            )
        );
        let met = WorkloadBlock {
            minimum_met: true,
            ..block(2, 1, 5400, "≥ 3 sessions and ≥ 3 h")
        };
        assert_eq!(early_advice_line(&p, &met), None);
        let unknown = early_advice_line(&p, &block(2, 1, 5400, "≥ 5 runs")).expect("a line");
        assert!(
            unknown.ends_with("so far; full advice needs more data."),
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
            Some(
                "Early signals only: gaming on 1 day so far; full advice needs at least 1 more day."
            )
        );
        assert_eq!(
            early_advice_line(&p, &block(2, 3 * 3600, 1, "≥ 3 sessions and ≥ 3 h")).as_deref(),
            Some(
                "Early signals only: 2 sessions of gaming on 1 day so far; full advice needs at least 1 more \
                 session, on 1 more day."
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
        s.pending = Some(1);
        assert!(!s.needs_request(now, true), "one request at a time");
        assert!(s.accept(1, Ok(reply(10_000 - 601)), None));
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
            pending: Some(1),
            ..AdviceState::default()
        };
        assert!(s.accept(1, preparing(), None));
        assert!(matches!(s.data, Some(Ok(_))), "the old answer stays");
        assert_eq!(s.refresh_at, Some(asked), "the time to ask for again");
        let later = Timestamp::from_secs(10_000 + 4);
        assert!(s.needs_request(later, false), "asked again");
        s.pending = Some(2);
        assert!(s.accept(2, Ok(reply(10_000)), None));
        assert_eq!(s.refresh_at, None);
        assert_eq!(s.current_reply(None).map(|r| r.at), Some(asked));
        // An error ends the refresh too: the page shows it.
        s.refresh_at = Some(asked);
        s.pending = Some(3);
        assert!(s.accept(
            3,
            Err(SourceError::new(crate::ui::source::ErrorKind::Server, "x")),
            None
        ));
        assert_eq!(s.refresh_at, None);
    }

    /// UIR-33: an answer from an earlier connection is dropped with a note once connected again.
    #[test]
    fn an_answer_of_an_earlier_connection_is_dropped() {
        let first = Some(Timestamp::from_secs(100));
        let mut s = AdviceState {
            pending: Some(1),
            ..AdviceState::default()
        };
        assert!(s.accept(
            1,
            Err(SourceError::new(crate::ui::source::ErrorKind::Server, "x")),
            first
        ));
        assert!(!s.drop_if_reconnected(first));
        assert!(!s.drop_if_reconnected(None), "not connected: kept");
        assert!(s.drop_if_reconnected(Some(Timestamp::from_secs(200))));
        assert!(s.data.is_none());
        assert_eq!(s.note, Some(RECONNECTED));
    }

    /// Item 527 (BC-3431): an answer belongs to the connection it came over, whatever the connection the request was
    /// made on: a request made while the service was away, which the session sends on the next connection, gives an
    /// answer of that connection, neither dropped nor asked again there.
    #[test]
    fn an_answer_belongs_to_the_connection_it_came_over() {
        let now = Timestamp::from_secs(10_000);
        let on = Some(Timestamp::from_secs(100));
        let mut s = AdviceState::default();
        // Made while the service was away.
        assert!(s.needs_request(now, true));
        s.pending = Some(1);
        s.asked_at = Some((now, std::time::Instant::now()));
        assert!(s.accept(1, Ok(reply(10_000)), on));
        assert_eq!(s.current_reply(on).map(|r| r.at), Some(now));
        assert!(!s.background_due(now, on), "not asked again");
        assert!(!s.drop_if_reconnected(on), "kept");
        assert_eq!(s.note, None);
    }
}
