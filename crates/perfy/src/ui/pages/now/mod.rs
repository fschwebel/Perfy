//! Now (docs/design/ui.md §3.1): current values by domain from the live subscription, each with its unit, a
//! 15-minute sparkline, its freshness and its source's status; the CPU limits as value / limit and % of the limit;
//! the board, cooler and frame-timing cards; the session line (foreground application, Game Mode, input); the
//! process top-N of the latest tick; and the limiter line. A card whose source delivers nothing says why (broker
//! not running, no agent in this session, PawnIO not configured, ...) instead of staying empty.
//!
//! Layout (UIR-11, ui-review-2026-10-06.md §4.1): rows of sections in a fixed priority order, each row as wide as
//! the page and as tall as its tallest section: CPU and GPU, Memory and Frames, Storage and Network (three per row
//! from 1 500 points: CPU, GPU, Memory, then Frames, Storage, Network), then Board, fans and cooler across the
//! width with two inner columns, then the processes across the width. A row takes fewer sections, and the board card
//! one column, while a card is wider than its column (BC-305: tables do not wrap, so a squeezed card ran into its
//! neighbour). In a column too narrow for them, the GPU and storage tables drop their 15-minute columns and the CPU
//! card takes its compact form (`widgets::WideForm`).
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

pub use cards::{
    AGENT_SOURCES, BOARD_CHECKED, BOARD_UNCHECKED, BUS_BUSY, EXPECTED, Expected, GONE_NEVER_HOVER,
    GONE_STOPPED_HOVER, Gone, LIMITS, NEEDS_AGENT, NO_ACTIVITY_DATA, RING_HEADINGS, RING_HOVERS,
    TOP_ROWS, UNIDENTIFIED_INPUTS, absence_reason, amount_label, count_growth, cpu_percent,
    gone_name, gone_text, health_tone, is_idle, lifetime_count, logical_processors, machine_share,
    other_count, processes_unsupported, ranked, reason_phrase, ring_hover, ring_names, ring_span,
    ring_span_heading, ring_span_start, ring_span_words, ring_text,
};
pub use cpu_card::{CCD_MAX, CCD_TEMP_TOOLTIP, PACKAGE_POWER, TCTL_NOTE, clock_text, tctl_text};
pub use power_tile::{
    NO_ESTIMATE as POWER_NO_ESTIMATE, NOT_SET as POWER_NOT_SET, NOT_SET_HINT as POWER_NOT_SET_HINT,
    OPEN_HISTORY as POWER_OPEN_HISTORY, OPEN_SETTINGS as POWER_OPEN_SETTINGS, TITLE as POWER_TITLE,
    tile as power_summary,
};
pub use strip::{
    TWO_ROWS_BELOW, dedicated_vram, followed_drive, ghz, gpu_item, pci_id, primary_gpu, tiles,
};

use crate::ui::app::App;
use crate::ui::format::FormatProfile;
use crate::ui::model::{Domain, Model};
use crate::ui::widgets;
use eframe::egui;

/// The sections shown in pairs (or threes) before the full-width ones, in priority order.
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

/// Page width from which three sections share a row.
pub const WIDE: f32 = 1500.0;

/// Page width up to which every section takes the whole width.
pub const NARROW: f32 = 700.0;

/// How many sections share a row at `width` points, at most.
pub fn per_row(width: f32) -> usize {
    if width >= WIDE {
        3
    } else if width > NARROW {
        2
    } else {
        1
    }
}

/// The width of each of `n` columns sharing `width` points with `gap` points between them (`egui::Ui::columns`).
pub fn column_width(width: f32, gap: f32, n: usize) -> f32 {
    let n = n.max(1) as f32;
    (width - gap * (n - 1.0)) / n
}

/// How many sections share a row at `width` points when the widest of them needs `need` points (BC-305): at most
/// [`per_row`], and fewer while a column would be narrower than the widest card. A card is never squeezed: its
/// tables do not wrap, so a narrower column would let it run into the next one.
pub fn columns_for(width: f32, gap: f32, need: f32) -> usize {
    let mut n = per_row(width);
    while n > 1 && column_width(width, gap, n) + FIT_SLACK < need {
        n -= 1;
    }
    n
}

/// Width by which a card may exceed its column before it counts as not fitting, in points.
const FIT_SLACK: f32 = 0.5;

/// What the paired cards needed at the page width they were last drawn at (BC-305): the width each card took when
/// it was wider than its column, and whether the board card's two inner columns did not fit. Kept in egui memory;
/// measured again at every new page width, so that a card that became narrower can share a row again.
#[derive(Debug, Clone, Default)]
struct Fit {
    width: f32,
    needs: Vec<(Domain, f32)>,
    board_single: bool,
}

impl Fit {
    fn key() -> egui::Id {
        egui::Id::new("perfy-now-fit")
    }

    /// The record for page width `width`: the stored one if it was measured at that width, else an empty one.
    fn load(ctx: &egui::Context, width: f32) -> Fit {
        ctx.data(|d| d.get_temp::<Fit>(Fit::key()))
            .filter(|f| (f.width - width).abs() < FIT_SLACK)
            .unwrap_or(Fit {
                width,
                ..Fit::default()
            })
    }

    fn need(&self, domains: &[Domain]) -> f32 {
        self.needs
            .iter()
            .filter(|(d, _)| domains.contains(d))
            .map(|(_, w)| *w)
            .fold(0.0, f32::max)
    }

    fn record(&mut self, domain: Domain, width: f32) {
        match self.needs.iter_mut().find(|(d, _)| *d == domain) {
            Some((_, w)) => *w = w.max(width),
            None => self.needs.push((domain, width)),
        }
    }
}

/// Whether the card of `domain` is drawn: a card with an expected source always is (it says what is missing),
/// the processes card unless the source has no process message (UIR-D8), the others when they have series. The
/// former Other card is gone: the classifier's labels are in the limiter line, the collector's own cost in
/// Sensors & coverage.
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

/// The Pause button next to the heading, or the banner of a paused page with its Resume button (NOW-PAUSE). Only
/// Now is held: the collection, the other pages and the shell go on.
fn pause_row(ui: &mut egui::Ui, app: &mut App) {
    if app.now_pause.is_none() {
        let can = app.model.latest_tick.is_some();
        let pause = ui
            .add_enabled(can, egui::Button::new("Pause"))
            .on_hover_text("Hold the values on this page; collection and the other pages go on");
        if pause.clicked()
            && let Some(at) = app.model.now()
        {
            app.now_pause = Some(Pause {
                at,
                model: Box::new(app.model.clone()),
            });
        }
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
    ui.heading("Now");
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
    let power = power_tile::tile(model, profile, &app.view.power, &app.now_power);
    if strip::show(ui, model, profile, &power) {
        app.page = if app.view.power.psu.psu().is_some() {
            crate::ui::app::Page::History
        } else {
            crate::ui::app::Page::Settings
        };
    }
    ui.add_space(4.0);
    let held = app.now_pause.as_ref();
    let (model, profile) = (held.map_or(&app.model, |p| &*p.model), &app.profile);
    ui.add_space(4.0);
    // BC-305: the number of columns follows what the cards need, measured when one did not fit its column; that
    // pass is discarded and drawn again with fewer columns, so an overlap is never shown.
    let width = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let mut fit = Fit::load(ui.ctx(), width);
    let paired: Vec<Domain> = PAIRED.into_iter().filter(|d| shown(model, *d)).collect();
    let n = columns_for(width, gap, fit.need(&paired));
    let column = column_width(width, gap, n);
    let mut overflow = false;
    for row in paired.chunks(n) {
        // NOW-CARD-HEIGHT (BC-880): the cards of a row have the height of the tallest, measured in this pass.
        let titles: Vec<&str> = row.iter().map(|d| d.title()).collect();
        let cards = widgets::card_row(ui, &titles, n, |i, ui| {
            if let Some(domain) = row.get(i) {
                section_content(ui, model, profile, *domain);
            }
        });
        for (domain, (_, response)) in row.iter().zip(&cards) {
            scroll_if_target(ui, response.rect, *domain);
            let taken = response.rect.width();
            if taken > column + FIT_SLACK {
                fit.record(*domain, taken);
                overflow |= n > 1;
            }
        }
        ui.add_space(8.0);
    }
    // AI.4: the card of local AI inference, while the live workload is AI.
    if ai::show(ui, model, profile) {
        ui.add_space(8.0);
    }
    if shown(model, Domain::Board) || shown(model, Domain::Cooling) {
        let two = n > 1 && !fit.board_single;
        // The content's width against the width the card offered it.
        let (offered, taken) = widgets::card(ui, BOARD_AND_COOLER, |ui| {
            let offered = ui.available_width();
            cards::board_and_cooler(ui, model, profile, two);
            (offered, ui.min_rect().width())
        });
        if two && taken > offered + FIT_SLACK {
            fit.board_single = true;
            overflow = true;
        }
        ui.add_space(8.0);
    }
    ui.ctx().data_mut(|d| d.insert_temp(Fit::key(), fit));
    if overflow {
        ui.ctx()
            .request_discard("Now: a card is wider than its column");
    }
    if shown(model, Domain::Process) {
        section(ui, model, profile, Domain::Process);
    }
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

/// Connected without any sample yet.
fn waiting_for_samples(ui: &mut egui::Ui, app: &mut App) {
    let waited = match (app.model.connected_at, app.model.now()) {
        (Some(at), Some(now)) => Some(now.micros_since(at)),
        _ => None,
    };
    let busy = app.model.busy.is_some();
    let text = waiting_text(waited, busy);
    widgets::named_value(ui, "Now status", text, false);
    if !busy
        && waited.is_some_and(|w| w > NO_SAMPLE_AFTER_US)
        && ui.button("Open Sensors & coverage").clicked()
    {
        app.page = crate::ui::app::Page::Sensors;
    }
}

/// The banner of a session without an agent (UIR-18): the cause once, with the Start button of Sensors & coverage
/// (`App::start_agent`); cards that miss only agent sources say "Needs the Perfy agent".
pub const NO_AGENT: &str = "No Perfy agent in this session: GPU sensors, cooler, Game Mode and the foreground \
                            application are unavailable.";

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
    let offered = app
        .local_facts
        .as_ref()
        .is_none_or(|f| f.agent == crate::ui::local::AgentOffer::Available);
    ui.add_space(4.0);
    egui::Frame::group(ui.style())
        .stroke(egui::Stroke::new(1.0, widgets::warn_colour(ui)))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                widgets::dot(ui, widgets::warn_colour(ui));
                widgets::named_value(ui, "No agent", NO_AGENT, false);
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

/// One card on its own, full width; scrolled to when its summary tile was clicked. Returns the card's rectangle.
fn section(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    domain: Domain,
) -> egui::Rect {
    let rect = ui
        .scope(|ui| {
            widgets::card(ui, domain.title(), |ui| {
                section_content(ui, model, profile, domain)
            });
        })
        .response
        .rect;
    scroll_if_target(ui, rect, domain);
    rect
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
        assert_eq!(per_row(1100.0), 2);
        assert_eq!(per_row(1499.0), 2);
        assert_eq!(per_row(1500.0), 3);
    }

    /// BC-305: a card wider than its column is not squeezed: the row takes fewer columns.
    #[test]
    fn a_card_wider_than_its_column_takes_a_row_with_fewer_columns() {
        // 1 100 points: two columns of 546.
        assert_eq!(column_width(1100.0, 8.0, 2), 546.0);
        assert_eq!(columns_for(1100.0, 8.0, 0.0), 2);
        assert_eq!(columns_for(1100.0, 8.0, 546.0), 2);
        assert_eq!(columns_for(1100.0, 8.0, 600.0), 1);
        // 1 600 points: three columns of 528, two of 796.
        assert_eq!(columns_for(1600.0, 8.0, 560.0), 2);
        assert_eq!(columns_for(1600.0, 8.0, 900.0), 1);
    }
}
