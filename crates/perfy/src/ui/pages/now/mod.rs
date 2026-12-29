//! Now (docs/design/ui.md §3.1): current values by domain from the live subscription, each with its unit, a
//! 15-minute sparkline, its freshness and its source's status; the CPU limits as value / limit and % of the limit;
//! the board, cooler and frame-timing cards; the session line (foreground application, Game Mode, input); the
//! process top-N of the latest tick; and the limiter line. A card whose source delivers nothing says why (broker
//! not running, no agent in this session, PawnIO not configured, ...) instead of staying empty.
//!
//! Layout (UIR-11, DEC-177 (3), DEC-178, DEC-179): the cards CPU, GPU, Memory, Frame timing, Disks and Network in a
//! fixed priority order, card `i` in column `i % n` of `n` stacked columns (`widgets::card_columns`), then Board,
//! fans and cooler across the width with two inner columns while they fit, then the processes across the width. The
//! number of columns is the page width's alone ([`per_row`], NOW-COLUMNS): one below 1 260 points, two from there
//! at any width, so that every card keeps its full form at the widths measured. In a column too narrow for them, the
//! GPU and storage tables drop their 15-minute range and the CPU card takes its compact form (`widgets::WideForm`);
//! a card still wider is clipped at its column's edge (BC-305), never given fewer columns (BC-2912).
//!
//! Modules (ui-review-2026-10-06.md §6): this one lays out the page; `summary` holds the lines at the top (time of
//! the last sample, limiter, session), `cpu_card` the CPU card, and `cards` the other cards with their rows,
//! limits, absence reasons and process table.

mod ai;
mod cards;
mod cpu_card;
mod power_tile;
mod strip;
mod summary;
pub mod tops;

pub use cards::{
    AGENT_SOURCES, BOARD_CHECKED, BOARD_UNCHECKED, BUS_BUSY, EXPECTED, Expected, GONE_HOVER,
    GPU_USERS_NOTE_NAME, Gone, KRAKEN_NO_REPORT, LIMITS, NEEDS_AGENT, NOT_CONNECTED,
    NOTE_LISTED_SHARE, NOTE_MIN_UNEXPLAINED, REQUESTS_OUTSTANDING, RING_HEADINGS, RING_HOVERS,
    TOP_ROWS, UNIDENTIFIED_INPUTS, WAITING_FOR_STATUS, absence_reason, age_room, age_suffix, aged,
    amount_label, count_growth, cpu_percent, gone_detail, gone_list, gone_summary_name,
    gpu_users_note, health_tone, implausible_hover, implausible_text, is_idle, lifetime_count,
    logical_processors, machine_share, other_count, processes_unsupported, ranked, reason_phrase,
    ring_hover, ring_names, ring_span, ring_span_heading, ring_span_start, ring_span_words,
    ring_text, stale_age, table_age_room,
};
pub use cpu_card::{
    CCD_CLOCK, CCD_MAX, CCD_TEMP_TOOLTIP, PACKAGE_POWER, TCTL_NOTE, clock_text, tctl_text,
};
pub use power_tile::{
    NO_ESTIMATE as POWER_NO_ESTIMATE, NOT_SET_HINT as POWER_NOT_SET_HINT,
    OPEN_HISTORY as POWER_OPEN_HISTORY, OPEN_SETTINGS as POWER_OPEN_SETTINGS,
    REASON as POWER_REASON, TITLE as POWER_TITLE, tile as power_summary,
};
#[cfg(test)]
pub(crate) use strip::tile_builds;
pub use strip::{
    KeptStrip, StorageValue, Strip, TWO_ROWS_BELOW, dedicated_vram, drive_rate, followed_drive,
    ghz, gpu_item, pci_id, primary_gpu, tiles, transfer_latency,
};

use crate::ui::app::App;
use crate::ui::format::FormatProfile;
use crate::ui::model::{Domain, Model};
use crate::ui::widgets;
use eframe::egui;

/// The sections shown in pairs before the full-width ones, in priority order.
pub const PAIRED: [Domain; 6] = [
    Domain::Cpu,
    Domain::Gpu,
    Domain::Memory,
    Domain::Frames,
    Domain::Disk,
    Domain::Network,
];

/// The title of the card that holds the board and the cooler.
pub const BOARD_AND_COOLER: &str = "Board, fans and cooler";

/// Page width from which the cards stand in two columns (NOW-COLUMNS, BC-2912): columns of 626 points, so that
/// every card keeps its full form (BC-305: fewer columns rather than a squeezed card). The widest full form
/// measured on 2026-11-06 is the CPU card's, 593 points of content (the fixture; 546 on the development PC; GPU
/// 477, Disks 491), 615 with the card's margins and stroke, plus a margin for longer values. A card wider than
/// that on another PC takes its narrow form inside its column; the columns do not change for it. Far above the
/// page widths of 752 to 890 points on either side of the side bar's widening (a window of 1 000 to 1 020 points),
/// so that a wider window never has fewer columns.
pub const TWO_COLUMNS: f32 = 1260.0;

/// How many columns the cards stand in at a page `width` of points: the width's alone (NOW-COLUMNS), never what a
/// card measured, so one width always gives the same columns and a wider page never fewer. Two at most (DEC-179):
/// a wider page gives wider cards.
pub fn per_row(width: f32) -> usize {
    if width >= TWO_COLUMNS { 2 } else { 1 }
}

/// Whether the card of `domain` is drawn: a card with an expected source always is (it says what is missing),
/// the processes card unless the source has no process message (UIR-D8), the others when they have series. The
/// former Other card is gone: the classifier's labels are in the limiter line, the collector's own cost in
/// About.
fn shown(model: &Model, domain: Domain) -> bool {
    match domain {
        Domain::Process => !processes_unsupported(model),
        // LAP-D2: no Now card for the power source and the battery yet (Measurements only).
        Domain::Session | Domain::Other | Domain::Power => false,
        // H2-16: the cooler is drawn when it has values or something to say; a PC without an NZXT Kraken has neither.
        Domain::Cooling => cards::has_content(model, domain),
        d => EXPECTED.iter().any(|e| e.domain == d) || !model.by_domain(d).is_empty(),
    }
}

/// What Now holds while it is paused (NOW-PAUSE): the model as it was at the click and the time of the click. The
/// live model goes on collecting; only Now draws from this copy.
pub struct Pause {
    at: perfy_model::time::Timestamp,
    model: Box<Model>,
}

/// The text of the banner of a paused Now: when it was paused and how long ago.
fn paused_text(
    profile: &FormatProfile,
    at: perfy_model::time::Timestamp,
    now: Option<perfy_model::time::Timestamp>,
) -> String {
    let since = now.map_or(0.0, |n| n.micros_since(at).max(0) as f64 / 1e6);
    format!(
        "Paused at {}, {} ago. The values are held; collection goes on.",
        profile.time(at),
        profile.duration(since)
    )
}

/// The page's title row (DEC-177 (1)): its icon and "Now" at the title size, and the Pause button at the right end
/// while the page has values and is not paused.
fn title_row(ui: &mut egui::Ui, app: &mut App) {
    let look = crate::ui::look::current(ui.ctx());
    let s = look.surfaces(ui.visuals().dark_mode);
    ui.horizontal(|ui| {
        crate::ui::kit::icon(
            ui,
            crate::ui::icons::ACTIVITY,
            look.scale.title * 0.9,
            s.accent,
        );
        ui.add_space(look.space.s);
        ui.label(
            egui::RichText::new("Now")
                .size(look.scale.title)
                .family(crate::ui::fonts::semibold_in(ui.ctx()))
                .color(s.text),
        );
        if app.now_pause.is_none() && app.model.latest_tick.is_some() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                widgets::clear_of_scroll_bar(ui);
                pause_button(ui, app);
                crate::ui::kit::icon(ui, crate::ui::icons::PAUSE, look.scale.body, s.weak);
            });
        }
    });
    ui.add_space(look.space.xs);
}

/// The Pause button (NOW-PAUSE): holds the values of this page.
fn pause_button(ui: &mut egui::Ui, app: &mut App) {
    let pause = ui
        .button("Pause")
        .on_hover_text("Hold the values on this page; collection and the other pages go on");
    if pause.clicked()
        && let Some(at) = app.model.now()
    {
        app.now_pause = Some(Pause {
            at,
            model: Box::new(app.model.clone()),
        });
    }
}

/// The banner of a paused page with its Resume button (NOW-PAUSE). Only Now is held: the collection, the other
/// pages and the shell go on.
fn pause_row(ui: &mut egui::Ui, app: &mut App) {
    if app.now_pause.is_none() {
        return;
    }
    let text = app
        .now_pause
        .as_ref()
        .map(|p| paused_text(&app.profile, p.at, app.model.now()))
        .unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        widgets::named_value(ui, "Now paused", &text, false);
        if ui.button("Resume").clicked() {
            app.now_pause = None;
        }
    });
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    title_row(ui, app);
    // Not connected and nothing received: one line, in the wording of every page (LE-28); the shell's banner says why.
    if app.model.latest_tick.is_none() && !app.model.is_connected() {
        app.now_pause = None;
        if let Some(text) = crate::ui::app::not_connected_text(&app.model.connection, "Now") {
            widgets::named_value(ui, "Now status", &text, false);
        }
        return;
    }
    if app.model.latest_tick.is_none() {
        waiting_for_samples(ui, app);
        return;
    }
    pause_row(ui, app);
    // DEC-144: today's energy for the Power (estimated) tile, asked while a power supply is set.
    power_tile::ask_today(app);
    // DEC-251: the records that set the top of the Storage, Network and Power tiles.
    tops::ask(app);
    // A paused Now draws the values it held; the live model is untouched.
    let held = app.now_pause.take();
    let model = held.as_ref().map_or(&app.model, |p| &*p.model);
    summary::show(ui, model, &app.profile);
    app.now_pause = held;
    no_agent_banner(ui, app);
    // DEC-151: one dismissible line while a component is supported only in part, linking to its card.
    crate::ui::pages::support::now_line(ui, app);
    // DEC-166: one notice per source that Perfy's safety check switched off.
    crate::ui::off::now_notices(ui, app);
    let held = app.now_pause.as_ref();
    let (model, profile) = (held.map_or(&app.model, |p| &*p.model), &app.profile);
    ui.add_space(8.0);
    // DEC-144: the estimated whole-PC power is the last tile of the strip, from the power supply set in Settings.
    // Item 509: the tiles are built again only when what they read changed, not at each pass.
    let tiles = app
        .now_strip
        .get(model, profile, &app.view.power, &app.now_power);
    if strip::show(ui, &tiles) {
        // DEC-214: set, the tile opens Measurements on its estimated wall power chart, added when the page has none.
        if app.view.power.psu.psu().is_some() {
            app.open_power_chart();
        } else {
            app.page = crate::ui::app::Page::Settings;
        }
    }
    ui.add_space(4.0);
    let held = app.now_pause.as_ref();
    let (model, profile) = (held.map_or(&app.model, |p| &*p.model), &app.profile);
    ui.add_space(4.0);
    // NOW-COLUMNS (BC-2912): the number of columns is the page width's alone, so one width always gives the same
    // columns and a wider window never fewer. It no longer follows what a card measured (BC-305's discarded pass,
    // whose record depended on the way the window reached its width); each card fits its column with its narrow
    // forms, and `card_columns` clips one that still does not at its column's edge.
    let n = per_row(ui.available_width());
    let paired: Vec<Domain> = PAIRED.into_iter().filter(|d| shown(model, *d)).collect();
    let processes = shown(model, Domain::Process);
    let board_shown = shown(model, Domain::Board) || shown(model, Domain::Cooling);
    // Item 509: while AccessKit is off and nothing has the keyboard focus, a card outside the view is only its place,
    // as high as when it was laid out last; the strip above is always drawn. Every card is laid out again in the first
    // pass after what shapes the cards changed (`CardsShape`: the catalogue, the status, the inventory, the
    // connection, the first data) and at least every `CARDS_LAID_OUT_EVERY_US`, so that a place follows the cards'
    // contents (rows that appear with values, a drive that goes idle) within that time, and in the pass in which a
    // tile asks to scroll to its card, so that the scroll's target, which egui computes once, is the card's place as
    // laid out. Not at every second of data: egui drops the shaped texts of a card not laid out in a pass, and laying
    // every card out again shapes them all anew (1.3 ms on the gallery's desktop). The page's last card is always laid
    // out: with no focus, Shift+Tab gives the focus to the last widget laid out in the pass before (egui 0.37), Open
    // Task Manager as without placing.
    // Item 536 (BC-3516): each time, the cards are laid out in two passes in a row before they are placed. A pass
    // sizes an egui grid's rows and columns from the grid's previous pass (egui 0.37) and draws a new grid invisible,
    // so a card laid out once after a change of shape or a time without layout (its grids last drawn with other
    // contents, or never) can be a few points from its height; the second pass gives the height it keeps.
    let shape = CardsShape::of(model);
    let now: i64 = model.now().map_or(0, perfy_model::time::Timestamp::micros);
    let pass = ui.ctx().cumulative_pass_nr();
    let laid_out: Option<CardsLaidOut> = ui.ctx().data(|d| d.get_temp(cards_laid_out_id()));
    let recent = laid_out.is_some_and(|l| {
        l.settled
            && l.shape == shape
            && (0..CARDS_LAID_OUT_EVERY_US).contains(&now.saturating_sub(l.at))
    });
    let place = widgets::may_place_hidden_cards(ui) && !strip::scroll_pending(ui.ctx()) && recent;
    widgets::begin_cards(ui);
    // DEC-177 (3): the cards in `n` columns by their place in the priority order, each column stacked without the
    // gap a row of equal heights left beside a short card.
    let titles: Vec<&str> = paired.iter().map(|d| d.title()).collect();
    let last_paired = paired
        .len()
        .checked_sub(1)
        .filter(|_| !processes && !board_shown);
    let cards = widgets::card_columns(
        ui,
        &titles,
        n,
        |i| place && Some(i) != last_paired,
        |i, ui| {
            if let Some(domain) = paired.get(i) {
                section_content(ui, model, profile, *domain);
            }
        },
    );
    for (domain, (_, response)) in paired.iter().zip(&cards) {
        scroll_if_target(ui, response.rect, *domain);
    }
    ui.add_space(8.0);
    // AI.4: the card of local AI inference, while the live workload is AI.
    if ai::show(ui, model, profile) {
        ui.add_space(8.0);
    }
    if board_shown {
        // The board card's two inner columns are its own wide form: they never change the page's columns.
        let board = widgets::WideForm::new(("perfy-now-wide-form", "board"));
        widgets::card_or_place(ui, BOARD_AND_COOLER, place && processes, |ui| {
            let two = n > 1 && board.fits(ui);
            let offered = ui.available_width();
            cards::board_and_cooler(ui, model, profile, two);
            if two {
                board.measured(ui, offered, ui.min_rect().width());
            }
        });
        ui.add_space(8.0);
    }
    // Every card was laid out in this pass: their places are those of this shape and this time (not in a pass egui
    // discards, whose heights are not kept), settled when the pass before laid them out at the same shape.
    if !place && !ui.ctx().will_discard() {
        let settled =
            laid_out.is_some_and(|l| l.shape == shape && l.pass.checked_add(1) == Some(pass));
        let record = CardsLaidOut {
            shape,
            at: now,
            pass,
            settled,
        };
        ui.ctx()
            .data_mut(|d| d.insert_temp(cards_laid_out_id(), record));
    }
    if processes && processes_section(ui, model, profile, app.task_manager_note.as_deref()) {
        app.open_task_manager();
    }
}

/// How long the places of Now's cards outside the view may go without every card laid out again, µs (item 509): a
/// card's height follows its contents within this time.
pub const CARDS_LAID_OUT_EVERY_US: i64 = 5_000_000;

/// What shapes Now's cards beyond their values (item 509): the catalogue, the status, the inventory, the drives'
/// numbers and the tiles' records (their revisions), the connection's state, the wait for the replayed ring, the
/// connection's first seconds and whether any data arrived. A change lays every card out again at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CardsShape {
    revisions: [u64; 5],
    connection: [bool; 5],
}

impl CardsShape {
    fn of(model: &Model) -> CardsShape {
        let r = model.revisions();
        CardsShape {
            revisions: [r.series, r.status, r.inventory, r.drive_numbers, r.records],
            connection: [
                model.is_connected(),
                model.live_values_shown(),
                model.waiting_for_data(),
                crate::ui::tone::starting(model),
                model.latest_tick.is_some(),
            ],
        }
    }
}

/// The last pass that laid every card of Now out (items 509 and 536).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CardsLaidOut {
    shape: CardsShape,
    /// The model's time, µs.
    at: i64,
    /// egui's pass number (`Context::cumulative_pass_nr`).
    pass: u64,
    /// The pass before also laid every card out, at the same shape: the heights are those the cards keep.
    settled: bool,
}

/// Where Now keeps [`CardsLaidOut`] (item 509).
fn cards_laid_out_id() -> egui::Id {
    egui::Id::unique("perfy-now-cards-laid-out")
}

/// Time without a sample after which the empty state says so (UIR-18).
pub const NO_SAMPLE_AFTER_US: i64 = 10_000_000;

/// The text while connected without a sample and the service busy (a request timed out, LE-24): the values are not
/// missing, they wait for the service.
pub const BUSY_WAITING: &str = "The service is busy; the values follow once it answers.";

/// The text while connected without a sample: "Waiting for the first sample (normally within 2 s)" for the first
/// 10 s, then "No sample after 10 s"; [`BUSY_WAITING`] while the service is busy.
pub fn waiting_text(waited_us: Option<i64>, busy: bool) -> &'static str {
    match waited_us {
        _ if busy => BUSY_WAITING,
        Some(w) if w > NO_SAMPLE_AFTER_US => {
            "No sample after 10 s: the service is connected but sends no values"
        }
        _ => "Connected to the service. Waiting for the first sample (normally within 2 s).",
    }
}

/// The button of Now that opens About at its Sources card while no sample arrives (DEC-212).
pub const OPEN_SOURCES: &str = "Open About, Sources";

/// Connected without any sample yet.
fn waiting_for_samples(ui: &mut egui::Ui, app: &mut App) {
    let waited = match (app.model.connected_at, app.model.now()) {
        (Some(at), Some(now)) => Some(now.micros_since(at)),
        _ => None,
    };
    let busy = app.model.busy.is_some();
    let text = waiting_text(waited, busy);
    widgets::named_value(ui, "Now status", text, false);
    if !busy && waited.is_some_and(|w| w > NO_SAMPLE_AFTER_US) && ui.button(OPEN_SOURCES).clicked()
    {
        app.page = crate::ui::app::Page::About;
        crate::ui::pages::sensors::request_sources_scroll(ui.ctx());
    }
}

/// The banner of a session without an agent (UIR-18): the cause once, with the Start button of About's Agent card
/// (`App::start_agent`); cards that miss only agent sources say "Needs the Perfy agent".
/// Item 469 (review 447, A-05): the one wording of a session without the agent, on Now, on Components and in both
/// reports (they said it three ways, and the advice report named ADLX on an NVIDIA PC).
/// Item 623 (A-04): it names what only the agent reads; "the GPU sensors" was false beside the GPU's load,
/// temperature and VRAM, which Windows' own counters and kernel interface give without it.
pub const NO_AGENT: &str = "No Perfy agent in this session: the GPU's power, clocks and fan, the cooler, the \
                            foreground application, Game Mode and BitLocker are not read.";

fn no_agent_banner(ui: &mut egui::Ui, app: &mut App) {
    if !app
        .model
        .status
        .as_ref()
        .is_some_and(|s| s.no_agent_in_session)
    {
        return;
    }
    // The start is offered unless this window's checks found it cannot be (not installed, elevated); the start
    // itself refuses what is not offered.
    // Item 565: an agent started from a session other than the console's is not counted, so none is offered.
    let offered = app.model.agent_session.counts_agent_started_here()
        && app
            .local_facts
            .as_ref()
            .is_none_or(|f| f.agent == crate::ui::local::AgentOffer::Available);
    ui.add_space(4.0);
    crate::ui::kit::card_frame(ui)
        .stroke(egui::Stroke::new(1.0, widgets::warn_colour(ui)))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::with_dot(ui, Some(widgets::warn_colour(ui)), |ui| {
                widgets::named_value(
                    ui,
                    "No agent",
                    app.model.agent_session.no_agent_banner(),
                    false,
                );
                if offered
                    && ui
                        .add_enabled(
                            app.can_start_agent(),
                            egui::Button::new(crate::ui::pages::sensors::START_AGENT),
                        )
                        .on_disabled_hover_text(
                            "Starting: waiting for the service to list the agent",
                        )
                        .clicked()
                {
                    app.start_agent();
                }
            });
            if let Some(note) = app.agent_note() {
                widgets::named_value(ui, "Agent start result", note, false);
            }
        });
}

/// The content of the card of `domain`.
fn section_content(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile, domain: Domain) {
    match domain {
        Domain::Cpu => cpu_card::show(ui, model, profile),
        _ => cards::show(ui, model, profile, domain),
    }
}

/// Scrolls to the card of `domain` at `rect` when its summary tile was clicked.
fn scroll_if_target(ui: &mut egui::Ui, rect: egui::Rect, domain: Domain) {
    let key = strip::scroll_target();
    if ui.ctx().data(|d| d.get_temp::<Domain>(key)) == Some(domain) {
        ui.ctx().data_mut(|d| d.remove::<Domain>(key));
        ui.scroll_to_rect(rect, Some(egui::Align::TOP));
    }
}

/// The button at the foot of the Processes card (NOW-TASK-MANAGER): the card shows the top processes, Windows Task
/// Manager every one of them.
pub const OPEN_TASK_MANAGER: &str = "Open Task Manager";

/// The accessible name of the line that says why Task Manager did not open.
pub const TASK_MANAGER_NOTE: &str = "Task Manager";

/// The Processes card on its own, full width, with [`OPEN_TASK_MANAGER`] at its foot and `note` (why the last
/// click opened nothing) under it; scrolled to when its summary tile was clicked. The page's last card: always laid
/// out (item 509). Returns whether the button was clicked.
fn processes_section(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    note: Option<&str>,
) -> bool {
    let (clicked, rect) = widgets::card_or_place(ui, Domain::Process.title(), false, |ui| {
        section_content(ui, model, profile, Domain::Process);
        ui.add_space(6.0);
        let clicked = ui
            .button(OPEN_TASK_MANAGER)
            .on_hover_text("Every process and its details, in Windows Task Manager")
            .clicked();
        if let Some(note) = note {
            widgets::named_value(ui, TASK_MANAGER_NOTE, note, false);
        }
        clicked
    });
    scroll_if_target(ui, rect, Domain::Process);
    clicked.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UIR-19: informational text is body size; the small style (about 9 points) is not used on these pages.
    #[test]
    fn these_pages_use_no_small_text() {
        for (file, text) in [
            ("now/mod.rs", include_str!("mod.rs")),
            ("now/summary.rs", include_str!("summary.rs")),
            ("now/cards.rs", include_str!("cards.rs")),
            ("now/strip.rs", include_str!("strip.rs")),
            ("compare.rs", include_str!("../compare.rs")),
            ("sensors.rs", include_str!("../sensors.rs")),
        ] {
            let needle = [".sm", "all()"].concat();
            assert!(!text.contains(&needle), "{file}");
        }
    }

    #[test]
    fn sections_per_row_follow_the_page_width() {
        assert_eq!(per_row(600.0), 1);
        assert_eq!(per_row(1259.0), 1);
        assert_eq!(per_row(1260.0), 2);
        assert_eq!(per_row(f32::NAN), 1);
    }

    /// DEC-179: two columns at most, however wide the page.
    #[test]
    fn a_wide_page_has_two_columns_at_most() {
        for width in [1880.0, 2500.0, 10_000.0, f32::INFINITY] {
            assert_eq!(per_row(width), 2, "{width}");
        }
    }

    /// NOW-COLUMNS: a wider page never has fewer columns.
    #[test]
    fn a_wider_page_never_has_fewer_columns() {
        let counts: Vec<usize> = (0..4000).map(|w| per_row(w as f32)).collect();
        assert!(counts.windows(2).all(|p| p[0] <= p[1]));
    }
}
