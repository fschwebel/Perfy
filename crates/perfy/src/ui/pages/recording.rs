//! History and recording (#87, #88; DEC-183 to DEC-185, DEC-193; ui.md §3.9): the Settings card that chooses how much
//! history the Perfy service keeps and stops or restarts recording, the banner every page shows while recording is
//! stopped, and the texts they share. The card reads the service's `Settings` answer (wire protocol 7):
//!
//! - seven choices, each with the size the whole history reaches on this PC and when, and what it keeps ("about
//!   1.8 GB after 2 years (per-second data 30 days, minute data 1 year, hourly data 2 years)"; a choice that keeps a
//!   tier forever adds what it grows by each year), from the history profile the service measured
//!   (`perfy_model::retention::estimate`), with the Advice checks and the reach of Compare a shorter history takes
//!   away (`perfy_analyze::advice::lookback`), and the yearly growth of Keep everything;
//! - a confirmation before a shortening, which names what the nightly maintenance deletes, and before a stop;
//!   nothing is sent on Cancel; a longer choice and turning recording on are sent at once;
//! - while a shortening is in its 12 h grace (RS-1), what will be deleted and when, with Undo (the previous choice);
//! - recording on, or stopped and since when;
//! - a service older than protocol 7, or one that does not serve the settings yet, gets one sentence and nothing to
//!   click; an answer that does not decode (an unknown choice code) says it could not be read.

use crate::ui::app::App;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::source::{Command, ErrorKind, SettingsChange, SourceError};
use crate::ui::tone::Tone;
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use perfy_analyze::advice::lookback;
use perfy_model::retention::{self, Choice, Estimate, Profile, Tiers};
use perfy_model::time::Timestamp;
use perfy_wire::settings::{HistorySpan, MeasuredProfile, PendingChange, Recording, SettingsReply};

/// The card's title.
pub const CARD: &str = "History and recording";
/// The node of the card's one line when it shows no choice (connecting, older service, not served, unreadable).
pub const STATE_NAME: &str = "History and recording state";
/// The node of the line that says what the sizes are estimated from.
pub const BASIS_NAME: &str = "History size basis";
/// The node of the open confirmation.
pub const CONFIRM_NAME: &str = "History and recording confirmation";
/// The node of the pending deletion notice.
pub const PENDING_NAME: &str = "History deletion pending";
/// The node of the recording state.
pub const RECORDING_NAME: &str = "Recording";
/// The node of the settings file problem the service reports.
pub const FILE_PROBLEM_NAME: &str = "Settings file problem";
/// The node of the outcome of a refused change.
pub const CHANGE_NOTE_NAME: &str = "History and recording change note";
/// The node of the banner shown on every page while recording is stopped.
pub const BANNER_NAME: &str = "Recording stopped banner";

/// The button that asks to stop recording.
pub const STOP: &str = "Stop recording";
/// The button of the stop confirmation that stops it.
pub const CONFIRM_STOP: &str = "Yes, stop recording";
/// The button that turns recording on again.
pub const START: &str = "Turn recording on";
/// The confirmation's button that sends nothing.
pub const CANCEL: &str = "Cancel";
/// The banner's link to the card.
pub const OPEN_SETTINGS: &str = "Open Settings";

/// The days of per-second data Compare reads with the default choice: a shorter raw tier takes reach away.
const COMPARE_DAYS: i64 = 30;

/// The name of a choice as listed.
pub fn choice_label(choice: Choice) -> &'static str {
    match choice {
        Choice::OneDay => "1 day",
        Choice::OneWeek => "1 week",
        Choice::OneMonth => "1 month",
        Choice::OneYear => "1 year",
        // Retired (DEC-198): never listed; a service that still reports it is named by what it was.
        Choice::TwoYears => "2 years",
        Choice::KeepSummaries => "1 year + summaries forever",
        Choice::KeepEverything => "Everything forever",
    }
}

/// A choice as the list shows it: its name, with " (default)" for the default (DEC-198).
pub fn listed_label(choice: Choice) -> String {
    if choice == Choice::default() {
        format!("{} (default)", choice_label(choice))
    } else {
        choice_label(choice).to_owned()
    }
}

/// The node of a choice's size: "History size 1 week".
pub fn size_name(choice: Choice) -> String {
    format!("History size {}", choice_label(choice))
}

/// The node of a choice's warning: "History warning 1 week".
pub fn warning_name(choice: Choice) -> String {
    format!("History warning {}", choice_label(choice))
}

/// The button that confirms a shortening: "Shorten to 1 week".
pub fn shorten_button(choice: Choice) -> String {
    format!("Shorten to {}", choice_label(choice))
}

/// The Undo button of a pending shortening: "Undo: back to Keep summaries".
pub fn undo_button(kept: Choice) -> String {
    format!("Undo: back to {}", choice_label(kept))
}

/// A length of time in days as a person says it: "1 day", "1 week", "1 month", "1 year", "2 years", else "45 days".
pub fn span_text(days: i64) -> String {
    match days {
        1 => "1 day".to_owned(),
        7 => "1 week".to_owned(),
        30 => "1 month".to_owned(),
        d if d > 0 && d % 365 == 0 => match d / 365 {
            1 => "1 year".to_owned(),
            n => format!("{n} years"),
        },
        d => format!("{d} days"),
    }
}

/// A history size rounded as a size people compare: "about 1.8 GB", "about 230 MB", "under 1 MB" (SI units, as
/// storage sizes are; one decimal under 10).
#[allow(clippy::cast_precision_loss)] // a size shown to two figures
pub fn history_size(p: &FormatProfile, bytes: u64) -> String {
    let exact = bytes as f64;
    if exact < 1e6 {
        return format!("under {}", with_unit("1", "MB"));
    }
    // Two significant figures (874 MB reads 870 MB), so that an estimate does not look measured to the megabyte.
    let step = 10f64.powf(exact.log10().floor() - 1.0);
    let b = (exact / step).round() * step;
    let (v, unit) = if b >= 1e12 {
        (b / 1e12, "TB")
    } else if b >= 1e9 {
        (b / 1e9, "GB")
    } else {
        (b / 1e6, "MB")
    };
    let decimals = usize::from(v < 9.95);
    format!("about {}", with_unit(&p.number(v, decimals), unit))
}

/// The estimate's inputs from the service's measured profile: `None` until the raw tier and the file overhead are
/// measured on at least one recorded day. A tier not measured yet counts as nothing, and an unknown recording share
/// as all the time.
pub fn model_profile(m: &MeasuredProfile) -> Option<Profile> {
    if m.observed_days == 0 {
        return None;
    }
    let bytes = |v: Option<u64>| v.map_or(0.0, |b| b as f64);
    #[allow(clippy::cast_precision_loss)]
    // bytes per day, far below 2^53 in practice; saturating otherwise
    let raw = m.raw_bytes_per_day? as f64;
    Some(Profile {
        raw_bytes_per_day: raw,
        minute_bytes_per_day: bytes(m.minute_bytes_per_day),
        rest_bytes_per_day: bytes(m.hour_bytes_per_day) + bytes(m.rest_bytes_per_day),
        overhead: f64::from(m.overhead_permille?) / 1000.0,
        recording_share: m.recording_permille.map_or(1.0, |p| f64::from(p) / 1000.0),
    })
}

/// What one choice reaches on this PC and what it keeps (DEC-193): "about 1.7 GB after 1 year (per-second data
/// 30 days, minute and hourly data 1 year)"; a choice that keeps a tier forever adds what it grows by each year:
/// "about 1.7 GB after 1 year (per-second data 30 days, minute data 1 year), then about 62 MB more each year (hourly
/// data and events)". Without a profile: "size not known yet (...)", with what the choice keeps.
pub fn size_text(p: &FormatProfile, m: &MeasuredProfile, choice: Choice) -> String {
    let tiers = choice.tiers();
    let (bounded, forever) = (bounded_text(&tiers), forever_text(&tiers));
    let Some(e) = model_profile(m).and_then(|profile| retention::estimate(&profile, choice)) else {
        return format!("size not known yet ({})", kept_text(&tiers));
    };
    estimate_text(p, &e, bounded.as_deref(), forever.as_deref())
}

fn estimate_text(
    p: &FormatProfile,
    e: &Estimate,
    bounded: Option<&str>,
    forever: Option<&str>,
) -> String {
    let mut text = format!(
        "{} after {}",
        history_size(p, e.bytes),
        span_text(e.full_after_days)
    );
    if let Some(b) = bounded {
        text.push_str(&format!(" ({b})"));
    }
    if let Some(g) = e.yearly_growth_bytes {
        text.push_str(&format!(", then {} more each year", history_size(p, g)));
        if let Some(f) = forever {
            text.push_str(&format!(" ({f})"));
        }
    }
    text
}

/// What a choice keeps, in the tier names of DEC-198: "per-second data 1 month, minute summaries 1 year, hourly
/// summaries and events kept", "everything is kept" (Settings' line without a size, and About's Retention row).
fn kept_text(tiers: &Tiers) -> String {
    match (bounded_text(tiers), forever_text(tiers)) {
        (Some(b), Some(f)) if f != EVERYTHING_KEPT => format!("{b}, {f} kept"),
        (Some(b), _) => b,
        (None, f) => f.unwrap_or_default(),
    }
}

/// What [`forever_text`] says of a choice that keeps every tier forever.
const EVERYTHING_KEPT: &str = "everything is kept";

/// A tier's days as the choices' lines say them ([`span_text`]: "1 month", as the list names it).
fn kept_span(days: i64) -> String {
    span_text(days)
}

/// What a choice keeps of its tiers kept a number of days (DEC-198: per-second data, then summaries): "all data 1
/// week", "per-second data 1 month, summaries and events 1 year", "per-second data 1 month, minute summaries 1
/// year"; `None` when it keeps every tier forever.
fn bounded_text(tiers: &Tiers) -> Option<String> {
    let kept = [tiers.raw_days, tiers.minute_days, tiers.rest_days];
    if let [Some(a), Some(b), Some(c)] = kept
        && a == b
        && b == c
    {
        return Some(format!("all data {}", kept_span(a)));
    }
    let mut parts = Vec::new();
    if let Some(d) = tiers.raw_days {
        parts.push(format!("per-second data {}", kept_span(d)));
    }
    match (tiers.minute_days, tiers.rest_days) {
        (Some(m), Some(r)) if m == r => {
            parts.push(format!("summaries and events {}", kept_span(m)))
        }
        (minute, rest) => {
            if let Some(m) = minute {
                parts.push(format!("minute summaries {}", kept_span(m)));
            }
            if let Some(r) = rest {
                parts.push(format!("hourly summaries and events {}", kept_span(r)));
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// What a choice keeps forever: "hourly summaries and events", "everything is kept"; `None` when it keeps every
/// tier a number of days.
fn forever_text(tiers: &Tiers) -> Option<String> {
    let names: Vec<String> = [
        (tiers.raw_days, "per-second data"),
        (tiers.minute_days, "minute summaries"),
        (tiers.rest_days, "hourly summaries and events"),
    ]
    .into_iter()
    .filter(|(days, _)| days.is_none())
    .map(|(_, name)| name.to_owned())
    .collect();
    match names.len() {
        0 => None,
        3 => Some(EVERYTHING_KEPT.to_owned()),
        _ => Some(and_list(&names)),
    }
}

/// The warning of a choice that keeps the per-second data forever (Keep everything, DEC-193): the history grows
/// without bound, by about as much each year as its first year takes.
pub fn growth_warning(p: &FormatProfile, m: &MeasuredProfile, choice: Choice) -> Option<String> {
    if choice.tiers().raw_days.is_some() {
        return None;
    }
    let growth = model_profile(m)
        .and_then(|profile| retention::estimate(&profile, choice))
        .and_then(|e| e.yearly_growth_bytes);
    Some(match growth {
        Some(g) => format!(
            "disk use grows without bound, {} more each year",
            history_size(p, g)
        ),
        None => "disk use grows without bound, by a year of per-second data each year".to_owned(),
    })
}

/// What the sizes are estimated from: "Estimated from 15 recorded days on this PC, which recorded 49 % of the
/// last 30 days."
pub fn basis_text(p: &FormatProfile, m: &MeasuredProfile) -> String {
    if model_profile(m).is_none() {
        return "The sizes will show once the service has measured a day of recording on this PC."
            .to_owned();
    }
    let days = match m.observed_days {
        1 => "1 recorded day".to_owned(),
        n => format!("{n} recorded days"),
    };
    let share = match m.recording_permille {
        Some(permille) => format!(
            "which recorded {} of the last 30 days",
            with_unit(&p.number(f64::from(permille) / 10.0, 0), "%")
        ),
        None => "counted as recording all the time (the share is not measured yet)".to_owned(),
    };
    format!("Sizes are the whole history, estimated from {days} on this PC, {share}.")
}

/// What a history kept with `choice` takes away: the Advice checks whose data it does not reach back to, then how
/// far Compare reaches when the per-second data is kept less than 30 days.
pub fn warnings(choice: Choice) -> Vec<String> {
    warnings_with(choice, None)
}

/// [`warnings`] with the Advice page's titles when its answer is known (T5-33: "Memory profile (EXPO)", as the page
/// names the check, not the rule's "Memory profile"): "Advice, Commit pressure: needs 1 week of history for the
/// memory and commit peaks".
pub fn warnings_with(
    choice: Choice,
    advice: Option<&perfy_wire::advice::AdviceReply>,
) -> Vec<String> {
    let tiers = choice.tiers();
    let mut lines: Vec<String> = lookback::lacking(&tiers)
        .iter()
        .map(|l| {
            let title = match (l.reader, advice) {
                (lookback::Reader::Day0(rule), Some(reply)) => {
                    crate::ui::pages::advice::title_of(reply, rule.code())
                }
                (reader, _) => reader.title().to_owned(),
            };
            format!(
                "Advice, {title}: needs {} of history for {}",
                span_text(l.days),
                l.checks
            )
        })
        .collect();
    if let Some(days) = compare_reach(&tiers) {
        lines.push(format!(
            "Compare: both windows must lie in the last {}",
            span_text(days)
        ));
    }
    lines
}

/// The days Compare reaches back with `tiers`, when the per-second data is kept less than the 30 days it reads.
fn compare_reach(tiers: &Tiers) -> Option<i64> {
    tiers.raw_days.filter(|d| *d < COMPARE_DAYS)
}

/// The short form of [`warnings`] beside a choice: "4 setup checks and the workload advice lack evidence; Compare
/// reaches back 1 week"; `None` when the choice takes nothing away. T5-08 (BC-3125): it counts the checks, not the
/// lookback rows (two for Memory profile, two for Network link, two for the workload advice).
pub fn warning_summary(choice: Choice) -> Option<String> {
    let tiers = choice.tiers();
    let lacking = lookback::lacking(&tiers);
    let mut checks: Vec<perfy_analyze::advice::RuleId> = lacking
        .iter()
        .filter_map(|l| match l.reader {
            lookback::Reader::Day0(rule) => Some(rule),
            lookback::Reader::Workloads => None,
        })
        .collect();
    checks.sort_unstable();
    checks.dedup();
    let workloads = lacking
        .iter()
        .any(|l| l.reader == lookback::Reader::Workloads);
    let mut parts = Vec::new();
    let setup = match checks.len() {
        0 => None,
        1 => Some("1 setup check".to_owned()),
        n => Some(format!("{n} setup checks")),
    };
    match (setup, workloads) {
        (None, false) => {}
        (None, true) => parts.push("the workload advice lacks evidence".to_owned()),
        (Some(s), true) => parts.push(format!("{s} and the workload advice lack evidence")),
        (Some(s), false) if checks.len() == 1 => parts.push(format!("{s} lacks evidence")),
        (Some(s), false) => parts.push(format!("{s} lack evidence")),
    }
    if let Some(days) = compare_reach(&tiers) {
        parts.push(format!("Compare reaches back {}", span_text(days)));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// The parts of the history a change from `kept` to `choice` deletes: "per-second data older than 1 week", ... A tier
/// kept forever by `kept` and a number of days by `choice` is deleted beyond them too (from Keep everything).
fn deleted_parts(kept: Tiers, choice: Tiers) -> Vec<String> {
    [
        (choice.raw_days, kept.raw_days, "per-second data"),
        (choice.minute_days, kept.minute_days, "minute summaries"),
        (
            choice.rest_days,
            kept.rest_days,
            "hourly summaries, events and sessions",
        ),
    ]
    .into_iter()
    .filter_map(|(new, old, what)| {
        retention::shortened(new, old).map(|d| format!("{what} older than {}", kept_span(d)))
    })
    .collect()
}

/// A list in prose: "a", "a and b", "a, b and c".
fn and_list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// The question before a shortening from `current` (whose data `kept` still holds) to `choice`.
pub fn shorten_text(current: Choice, kept: Choice, choice: Choice) -> String {
    let deleted = deleted_parts(kept.tiers(), choice.tiers());
    let what = if deleted.is_empty() {
        "nothing more".to_owned()
    } else {
        and_list(&deleted)
    };
    format!(
        "Shorten the history from {} to {}? The first nightly maintenance at least 12 hours from now deletes {what}. \
         Until then nothing is deleted, and you can undo the change here.",
        choice_label(current),
        choice_label(choice)
    )
}

/// One UTC day, µs.
const DAY_US: i64 = 86_400_000_000;
/// The grace of a shortening, µs (the service's `GRACE_US`, RS-1). The estimate stays on the safe side only while
/// this is at least the service's grace (security review of 219, I2); both are 12 h by design (RS-1).
const GRACE_US: i64 = 12 * 3_600_000_000;

/// Item 219: whether a change from what the store keeps (`kept`) to `choice` deletes something it holds now
/// (`span`, the service's oldest row per tier): a tier `choice` keeps less than `kept` deletes when its oldest row lies
/// before the cutoff of the latest nightly run the change can reach (the grace, then up to a day), counted from the
/// later of `now` and the span's reading. Without a span (an older service, not read yet) it may: the card asks.
pub fn deletes_something(
    span: Option<&HistorySpan>,
    now: Timestamp,
    kept: Choice,
    choice: Choice,
) -> bool {
    let Some(s) = span else {
        return true;
    };
    let run = now
        .micros()
        .max(s.now.micros())
        .saturating_add(GRACE_US)
        .saturating_add(DAY_US);
    let today = run - run.rem_euclid(DAY_US);
    let (k, c) = (kept.tiers(), choice.tiers());
    [
        (c.raw_days, k.raw_days, s.raw),
        (c.minute_days, k.minute_days, s.minute),
        (c.rest_days, k.rest_days, s.history),
    ]
    .into_iter()
    .any(
        |(new, old, oldest)| match (retention::shortened(new, old), oldest) {
            (Some(days), Some(o)) => o.micros() < today.saturating_sub(days.saturating_mul(DAY_US)),
            _ => false,
        },
    )
}

/// Item 219: whether a pending shortening deletes something the store holds (`span`): a boundary after a tier's
/// oldest row. Without a span it may: the notice shows.
pub fn pending_deletes(span: Option<&HistorySpan>, pending: &PendingChange) -> bool {
    let Some(s) = span else {
        return true;
    };
    [
        (pending.raw_before, s.raw),
        (pending.minute_before, s.minute),
        (pending.history_before, s.history),
    ]
    .into_iter()
    .any(|(before, oldest)| matches!((before, oldest), (Some(b), Some(o)) if o < b))
}

/// The question before a stop.
pub const STOP_TEXT: &str = "Stop recording? The Perfy service stops sampling and storing, and the agent stops \
     (foreground app and frame timing), until you turn recording on here again, also after a restart. The service \
     keeps running. Measurements and Bottlenecks show the stopped time as a gap, and Advice leaves it out.";

/// The notice of a shortening in its grace: what the nightly run deletes and when, with what Undo keeps.
pub fn pending_text(
    p: &FormatProfile,
    choice: Choice,
    pending: &PendingChange,
    now: Timestamp,
) -> String {
    let mut parts = Vec::new();
    for (before, what) in [
        (pending.raw_before, "per-second data"),
        (pending.minute_before, "minute summaries"),
        (
            pending.history_before,
            "hourly summaries, events and sessions",
        ),
    ] {
        if let Some(t) = before {
            parts.push(format!("{what} before {}", p.date(t)));
        }
    }
    let what = if parts.is_empty() {
        "nothing".to_owned()
    } else {
        and_list(&parts)
    };
    let when = if pending.at <= now {
        format!(
            "The deletion was planned for {} and runs at the next nightly maintenance: it deletes {what}.",
            p.date_time(pending.at)
        )
    } else {
        format!(
            "Nothing is deleted before {}; the nightly maintenance of {} deletes {what}.",
            p.date_time(pending.not_before),
            p.date_time(pending.at)
        )
    };
    format!(
        "The history is being shortened from {} to {}. {when} Undo goes back to {}.",
        choice_label(pending.kept),
        choice_label(choice),
        choice_label(pending.kept)
    )
}

/// The recording state: "On" or "Stopped since <date and time>".
pub fn recording_text(p: &FormatProfile, recording: Recording) -> String {
    match recording {
        Recording::On => "On".to_owned(),
        Recording::Stopped { since } => format!("Stopped since {}", p.date_time(since)),
    }
}

/// The banner of every page while recording is stopped.
pub fn banner_text(p: &FormatProfile, since: Timestamp) -> String {
    format!(
        "Recording has been stopped since {}: Perfy samples and stores nothing until it is turned on again in \
         Settings, {CARD}.",
        p.date_time(since)
    )
}

/// The tiers of a choice as the About card's Retention row says them: Settings' words ([`kept_text`], DEC-198) after
/// the choice's name (item 623, R-B-03: About said "rollups" where Settings says "summaries").
pub fn tiers_text(choice: Choice) -> String {
    let kept = kept_text(&choice.tiers());
    if kept == EVERYTHING_KEPT {
        return format!("{}: {kept}", choice_label(choice));
    }
    format!("{}: {kept}; {INVENTORY_KEPT}", choice_label(choice))
}

/// What every choice keeps besides its tiers.
pub const INVENTORY_KEPT: &str = "inventory snapshots are kept";

/// The card's one line when the service gives no settings to choose from.
pub fn unserved_text(e: &SourceError) -> String {
    // #191: since S6 the service answers `Unavailable` only while it starts (or for a change it could not save),
    // so the window no longer claims the settings are unsupported; it asks again at its next refresh.
    if e.not_served() {
        return format!(
            "The Perfy service did not give its settings; the window asks again shortly. The service said: {}.",
            e.detail.trim_end_matches('.')
        );
    }
    match e.kind {
        // The older-service sentence, or the source's own ("a recorded trace has no ...").
        ErrorKind::Unsupported => sentence(&e.detail),
        _ => format!(
            "The service's settings could not be read: {}",
            sentence(&e.cause_text())
        ),
    }
}

/// `text` with a capital first letter and a final full stop.
fn sentence(text: &str) -> String {
    let mut chars = text.trim().chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut s: String = first.to_uppercase().chain(chars).collect();
    if !s.ends_with('.') {
        s.push('.');
    }
    s
}

/// What a change is, for the note of a refused one.
fn change_text(change: SettingsChange) -> String {
    match change {
        SettingsChange::Retention(c) => format!("The history was not set to {}", choice_label(c)),
        SettingsChange::Recording(true) => "Recording was not turned on".to_owned(),
        SettingsChange::Recording(false) => "Recording was not stopped".to_owned(),
    }
}

/// What the card asks before sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Shorten(Choice),
    Stop,
}

/// The card's state: the open confirmation, the change in flight and the note of a refused change.
#[derive(Debug, Clone, Default)]
pub struct RecordingState {
    confirm: Option<Confirm>,
    sending: Option<SettingsChange>,
    note: Option<String>,
}

impl RecordingState {
    /// The answer to a change: the card can be used again, and a refusal is said under it.
    pub fn accept(&mut self, change: SettingsChange, result: &Result<SettingsReply, SourceError>) {
        if self.sending == Some(change) {
            self.sending = None;
        }
        self.note = result
            .as_ref()
            .err()
            .map(|e| format!("{}: {}", change_text(change), sentence(&e.cause_text())));
    }

    /// A new connection: nothing is in flight any more, and nothing asked before it is confirmed on it.
    pub fn reset(&mut self) {
        *self = RecordingState::default();
    }

    /// Whether a change waits for its answer.
    pub fn is_sending(&self) -> bool {
        self.sending.is_some()
    }
}

fn send(app: &mut App, change: SettingsChange) {
    app.recording.confirm = None;
    app.recording.note = None;
    app.recording.sending = Some(change);
    app.send(Command::ChangeSettings(change));
}

/// A wrapped line exposed as the node `name` with its text as value.
fn line(ui: &mut egui::Ui, name: &str, text: RichText, value: &str) {
    let r = ui.add(egui::Label::new(text).wrap());
    r.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
}

/// The Settings card.
pub fn card(ui: &mut egui::Ui, app: &mut App) {
    widgets::card(ui, CARD, |ui| body(ui, app));
}

fn body(ui: &mut egui::Ui, app: &mut App) {
    if let Some(text) = crate::ui::app::not_connected_text(&app.model.connection, CARD) {
        line(ui, STATE_NAME, RichText::new(&text).weak(), &text);
        return;
    }
    let reply = match &app.model.settings {
        None => {
            let text = "Reading the service's settings";
            line(ui, STATE_NAME, RichText::new(text).weak(), text);
            return;
        }
        Some(Err(e)) => {
            let text = unserved_text(e);
            line(ui, STATE_NAME, RichText::new(&text), &text);
            return;
        }
        Some(Ok(s)) => s.clone(),
    };
    served(ui, app, &reply);
}

fn served(ui: &mut egui::Ui, app: &mut App, reply: &SettingsReply) {
    let p = app.profile.clone();
    let now = app.clock.now_utc();
    // Item 623 (R-B-13): a console host is not the installed service.
    let who = if crate::ui::app::is_console_host(app.endpoint.as_ref()) {
        "this console host"
    } else {
        "the Perfy service"
    };
    ui.label(format!(
        "How much history {who} keeps on this PC, and whether it records. A shorter history deletes older data at \
         a nightly maintenance; inventory snapshots are always kept."
    ));
    let basis = basis_text(&p, &reply.profile);
    line(ui, BASIS_NAME, RichText::new(&basis).weak(), &basis);
    ui.add_space(4.0);
    let sending = app.recording.is_sending();
    let kept = reply.pending.map_or(reply.choice, |pending| pending.kept);
    let mut picked = None;
    ui.add_enabled_ui(!sending, |ui| {
        for &choice in Choice::listed() {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .radio(choice == reply.choice, listed_label(choice))
                    .clicked()
                {
                    picked = Some(choice);
                }
                let size = size_text(&p, &reply.profile, choice);
                widgets::named_value(ui, &size_name(choice), &size, false);
            });
        }
    });
    // S10 detail 3 (2026-11-09): one warning, for the choice in force, under the list; the other
    // choices' losses show in the confirmation a shorter choice opens. Keep everything warns of its growth instead
    // (DEC-193).
    let growth = growth_warning(&p, &reply.profile, reply.choice);
    let summary: Vec<String> = warning_summary(reply.choice)
        .into_iter()
        .chain(growth.clone())
        .collect();
    if !summary.is_empty() {
        let text = format!(
            "With {}: {}",
            choice_label(reply.choice),
            summary.join("; ")
        );
        let advice = app.advice.current_reply(app.model.connected_at);
        let full = warnings_with(reply.choice, advice)
            .into_iter()
            .chain(growth)
            .collect::<Vec<_>>()
            .join("\n");
        let r = ui.add(egui::Label::new(RichText::new(&text).weak()).wrap());
        r.widget_info(|| {
            let mut info =
                egui::WidgetInfo::labeled(egui::Role::Unknown, true, warning_name(reply.choice));
            info.current_text_value = Some(text.clone());
            info
        });
        r.on_hover_text(full);
    }
    // Item 219: the age of the stored history, when the service told it (protocol 8).
    let span = app
        .model
        .history_span
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .copied();
    if let Some(choice) = picked {
        if choice == reply.choice {
            app.recording.confirm = None;
        } else if choice.code() < reply.choice.code()
            && deletes_something(span.as_ref(), now, kept, choice)
        {
            app.recording.confirm = Some(Confirm::Shorten(choice));
        } else {
            // A longer choice, or a shorter one that deletes nothing the store holds (item 219): sent at once; the
            // line under the list then says what Advice and Compare lack with it.
            send(app, SettingsChange::Retention(choice));
        }
    }
    if let Some(Confirm::Shorten(choice)) = app.recording.confirm {
        if choice.code() < reply.choice.code() {
            let mut text = shorten_text(reply.choice, kept, choice);
            let lost = warnings_with(choice, app.advice.current_reply(app.model.connected_at));
            if !lost.is_empty() {
                text.push_str(" With ");
                text.push_str(choice_label(choice));
                text.push_str(": ");
                text.push_str(&lost.join("; "));
                text.push('.');
            }
            let answer = confirmation(ui, &text, &shorten_button(choice));
            match answer {
                Some(true) => send(app, SettingsChange::Retention(choice)),
                Some(false) => app.recording.confirm = None,
                None => {}
            }
        } else {
            // The service's answer changed under the question: it is no longer a shortening.
            app.recording.confirm = None;
        }
    }
    // Item 219: no notice for a shortening that deletes nothing the store holds.
    if let Some(pending) = reply
        .pending
        .as_ref()
        .filter(|p| pending_deletes(span.as_ref(), p))
    {
        ui.add_space(4.0);
        let text = pending_text(&p, reply.choice, pending, now);
        ui.horizontal_top(|ui| {
            widgets::dot(ui, Tone::Attention.colour(ui));
            ui.vertical(|ui| {
                line(ui, PENDING_NAME, RichText::new(&text), &text);
                if ui
                    .add_enabled(!sending, egui::Button::new(undo_button(pending.kept)))
                    .on_hover_text("Keeps the previous choice; nothing is deleted")
                    .clicked()
                {
                    send(app, SettingsChange::Retention(pending.kept));
                }
            });
        });
    }
    ui.add_space(6.0);
    ui.separator();
    let state = recording_text(&p, reply.recording);
    ui.horizontal_wrapped(|ui| {
        ui.label("Recording:");
        let stopped = matches!(reply.recording, Recording::Stopped { .. });
        if stopped {
            widgets::dot(ui, Tone::Attention.colour(ui));
        }
        widgets::named_value(ui, RECORDING_NAME, &state, stopped);
        let (button, hover) = if stopped {
            (
                START,
                "Perfy samples and stores again, and starts its agent",
            )
        } else {
            (STOP, "Asks before it stops")
        };
        if ui
            .add_enabled(!sending, egui::Button::new(button))
            .on_hover_text(hover)
            .clicked()
        {
            if stopped {
                send(app, SettingsChange::Recording(true));
            } else {
                app.recording.confirm = Some(Confirm::Stop);
            }
        }
    });
    if app.recording.confirm == Some(Confirm::Stop) {
        if matches!(reply.recording, Recording::On) {
            match confirmation(ui, STOP_TEXT, CONFIRM_STOP) {
                Some(true) => send(app, SettingsChange::Recording(false)),
                Some(false) => app.recording.confirm = None,
                None => {}
            }
        } else {
            app.recording.confirm = None;
        }
    }
    if let Some(error) = &reply.error {
        let text = format!(
            "The service reports a problem with its settings file: {}. Until you save these settings again, \
             Perfy keeps recording and keeps at least the history of the last saved choice.",
            perfy_model::sanitize::text(error, perfy_model::sanitize::MAX_DETAIL)
                .trim_end_matches('.')
        );
        ui.horizontal_top(|ui| {
            widgets::dot(ui, Tone::Attention.colour(ui));
            line(ui, FILE_PROBLEM_NAME, RichText::new(&text), &text);
        });
    }
    if let Some(note) = app.recording.note.clone() {
        line(
            ui,
            CHANGE_NOTE_NAME,
            RichText::new(&note).color(widgets::error_colour(ui)),
            &note,
        );
    }
}

/// A question with its confirming button and Cancel, framed under what it is about: `Some(true)` when confirmed,
/// `Some(false)` on Cancel, `None` while open.
fn confirmation(ui: &mut egui::Ui, text: &str, confirm: &str) -> Option<bool> {
    let mut answer = None;
    ui.add_space(4.0);
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.0, Tone::Attention.colour(ui)))
        .corner_radius(4)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            line(ui, CONFIRM_NAME, RichText::new(text), text);
            ui.horizontal(|ui| {
                if ui.button(confirm).clicked() {
                    answer = Some(true);
                }
                if ui.button(CANCEL).clicked() {
                    answer = Some(false);
                }
            });
        });
    answer
}

/// The banner of every page while recording is stopped (DEC-184): the attention dot, the sentence and, except on
/// Settings, a link to the card; one node [`BANNER_NAME`] with the sentence as value.
pub fn banner(ui: &mut egui::Ui, app: &mut App, since: Timestamp) {
    let text = banner_text(&app.profile, since);
    let on_settings = app.page == crate::ui::app::Page::Settings;
    let shown = ui.horizontal_wrapped(|ui| {
        widgets::dot(ui, Tone::Attention.colour(ui));
        ui.label(RichText::new(&text).strong());
        if !on_settings && ui.button(OPEN_SETTINGS).clicked() {
            app.page = crate::ui::app::Page::Settings;
        }
    });
    ui.interact(
        shown.response.rect,
        ui.scope_id().with("perfy-recording-banner"),
        egui::Sense::hover(),
    )
    .widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, BANNER_NAME);
        info.current_text_value = Some(text.clone());
        info
    });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A span read at `now_s` (s) whose tiers' oldest rows are `ages` days old (`None`: the tier holds nothing).
    fn span_aged(now_s: i64, ages: [Option<i64>; 3]) -> HistorySpan {
        let at = |days: Option<i64>| days.map(|d| Timestamp::from_secs(now_s - d * 86_400));
        HistorySpan {
            now: Timestamp::from_secs(now_s),
            raw: at(ages[0]),
            minute: at(ages[1]),
            history: at(ages[2]),
        }
    }

    /// Item 219: a shortening deletes something only when a tier it shortens holds rows older than the cutoff of the
    /// latest run it reaches; without a span it may.
    #[test]
    fn a_shortening_deletes_only_rows_older_than_its_cutoff() {
        let now_s = 1_794_100_000;
        let now = Timestamp::from_secs(now_s);
        let young = span_aged(now_s, [Some(3), Some(3), Some(3)]);
        // 1 year + summaries forever to 1 week, 1 month or 1 year: three days of history lose nothing.
        for choice in [Choice::OneWeek, Choice::OneMonth, Choice::OneYear] {
            assert!(
                !deletes_something(Some(&young), now, Choice::KeepSummaries, choice),
                "{choice:?}"
            );
        }
        // To 1 day it loses what is older than the day before the run.
        assert!(deletes_something(
            Some(&young),
            now,
            Choice::KeepSummaries,
            Choice::OneDay
        ));
        // The run that deletes comes up to 36 h later, so its 1-week cutoff lies about 6 days back: a 7-day-old row
        // is deleted, a 4-day-old one is not.
        let six = span_aged(now_s, [Some(7), Some(7), Some(7)]);
        assert!(deletes_something(
            Some(&six),
            now,
            Choice::KeepSummaries,
            Choice::OneWeek
        ));
        let four = span_aged(now_s, [Some(4), Some(4), Some(4)]);
        assert!(!deletes_something(
            Some(&four),
            now,
            Choice::KeepSummaries,
            Choice::OneWeek
        ));
        // A tier the choice keeps as long deletes nothing, whatever its age: 40 days of per-second data under
        // 1 year + summaries forever (30 days) and 1 year (30 days).
        let raw_old = span_aged(now_s, [Some(40), Some(40), Some(40)]);
        assert!(!deletes_something(
            Some(&raw_old),
            now,
            Choice::KeepSummaries,
            Choice::OneYear
        ));
        // An empty store deletes nothing; no span: ask.
        let empty = span_aged(now_s, [None, None, None]);
        assert!(!deletes_something(
            Some(&empty),
            now,
            Choice::KeepEverything,
            Choice::OneDay
        ));
        assert!(deletes_something(
            None,
            now,
            Choice::KeepSummaries,
            Choice::OneMonth
        ));
    }

    /// Item 219: a pending shortening's notice shows only when a boundary lies after a tier's oldest row.
    #[test]
    fn a_pending_shortening_deletes_only_rows_before_its_boundaries() {
        let now_s = 1_794_100_000;
        let pending = PendingChange {
            kept: Choice::KeepSummaries,
            not_before: Timestamp::from_secs(now_s + 43_200),
            at: Timestamp::from_secs(now_s + 54_000),
            raw_before: Some(Timestamp::from_secs(now_s - 7 * 86_400)),
            minute_before: Some(Timestamp::from_secs(now_s - 7 * 86_400)),
            history_before: Some(Timestamp::from_secs(now_s - 7 * 86_400)),
        };
        assert!(!pending_deletes(
            Some(&span_aged(now_s, [Some(3), Some(3), Some(3)])),
            &pending
        ));
        assert!(pending_deletes(
            Some(&span_aged(now_s, [Some(3), Some(9), Some(3)])),
            &pending
        ));
        assert!(pending_deletes(None, &pending));
    }

    fn p() -> FormatProfile {
        FormatProfile::en_us()
    }

    /// The options document's profile (§2) as the service sends it: 27.05 MB raw, 1.8 MB minute, 0.15 MB rest
    /// per recorded day, overhead 1.13, measured over 15 days.
    fn measured(permille: u32) -> MeasuredProfile {
        MeasuredProfile {
            raw_bytes_per_day: Some(27_050_000),
            minute_bytes_per_day: Some(1_800_000),
            hour_bytes_per_day: Some(100_000),
            rest_bytes_per_day: Some(50_000),
            overhead_permille: Some(1130),
            recording_permille: Some(permille),
            observed_days: 15,
        }
    }

    /// DEC-193: each line says what the choice keeps; 1 year + summaries forever is anchored at 1 year, when its minute data is
    /// full, and grows by its hourly data and events; Everything forever grows each year by as much as its first year.
    #[test]
    fn each_choice_states_the_size_it_reaches_when_and_what_it_keeps() {
        let sizes: Vec<String> = Choice::listed()
            .iter()
            .map(|&c| size_text(&p(), &measured(1000), c))
            .collect();
        assert_eq!(
            sizes,
            [
                "about 33\u{a0}MB after 1 day (all data 1 day)",
                "about 230\u{a0}MB after 1 week (all data 1 week)",
                "about 980\u{a0}MB after 1 month (all data 1 month)",
                "about 1.7\u{a0}GB after 1 year (per-second data 1 month, summaries and events 1 year)",
                "about 1.7\u{a0}GB after 1 year (per-second data 1 month, minute summaries 1 year), then about \
                 62\u{a0}MB more each year (hourly summaries and events)",
                "about 12\u{a0}GB after 1 year, then about 12\u{a0}GB more each year (everything is kept)",
            ]
        );
    }

    #[test]
    fn the_recording_share_scales_the_sizes() {
        assert_eq!(
            size_text(&p(), &measured(490), Choice::TwoYears),
            "about 870\u{a0}MB after 2 years (per-second data 1 month, minute summaries 1 year, hourly summaries and events 2 years)"
        );
    }

    /// Only Everything forever warns of its growth, with the yearly figure once a day is measured.
    #[test]
    fn keep_everything_warns_that_disk_use_grows_without_bound() {
        let warned: Vec<Option<String>> = Choice::all()
            .iter()
            .map(|&c| growth_warning(&p(), &measured(1000), c))
            .collect();
        let mut want = vec![None; 7];
        want[6] = Some("disk use grows without bound, about 12\u{a0}GB more each year".to_owned());
        assert_eq!(warned, want);
        assert_eq!(
            growth_warning(&p(), &MeasuredProfile::default(), Choice::KeepEverything).as_deref(),
            Some("disk use grows without bound, by a year of per-second data each year")
        );
        assert_eq!(warning_summary(Choice::KeepEverything), None);
    }

    #[test]
    fn without_a_measured_day_no_size_is_stated() {
        for m in [
            MeasuredProfile::default(),
            MeasuredProfile {
                observed_days: 0,
                ..measured(1000)
            },
            MeasuredProfile {
                raw_bytes_per_day: None,
                ..measured(1000)
            },
        ] {
            assert_eq!(
                size_text(&p(), &m, Choice::KeepSummaries),
                "size not known yet (per-second data 1 month, minute summaries 1 year, hourly summaries and events kept)"
            );
            assert_eq!(
                size_text(&p(), &m, Choice::KeepEverything),
                "size not known yet (everything is kept)"
            );
            assert_eq!(
                size_text(&p(), &m, Choice::OneWeek),
                "size not known yet (all data 1 week)"
            );
            assert!(basis_text(&p(), &m).starts_with("The sizes will show once"));
        }
    }

    #[test]
    fn huge_sizes_are_written_without_overflow() {
        let m = MeasuredProfile {
            raw_bytes_per_day: Some(u64::MAX),
            minute_bytes_per_day: Some(u64::MAX),
            hour_bytes_per_day: Some(u64::MAX),
            rest_bytes_per_day: Some(u64::MAX),
            overhead_permille: Some(u32::MAX),
            recording_permille: Some(1000),
            observed_days: u32::MAX,
        };
        for &c in Choice::all() {
            assert!(size_text(&p(), &m, c).contains("TB"), "{c:?}");
        }
        assert_eq!(history_size(&p(), 0), "under 1\u{a0}MB");
    }

    #[test]
    fn spans_read_as_people_say_them() {
        let got: Vec<String> = [1, 7, 30, 365, 730, 90, 0, -3, i64::MAX]
            .into_iter()
            .map(span_text)
            .collect();
        assert_eq!(
            got[..7],
            [
                "1 day", "1 week", "1 month", "1 year", "2 years", "90 days", "0 days"
            ]
        );
    }

    #[test]
    fn only_the_choices_shorter_than_a_year_take_something_away() {
        let summaries: Vec<Option<String>> =
            Choice::all().iter().map(|&c| warning_summary(c)).collect();
        assert!(
            summaries[0]
                .as_deref()
                .is_some_and(|s| s.contains("Compare reaches back 1 day"))
        );
        assert!(
            summaries[1]
                .as_deref()
                .is_some_and(|s| s.contains("Compare reaches back 1 week"))
        );
        // 1 month keeps 30 days of every tier: the SSD check's 90 days of minute rollups only.
        assert_eq!(
            summaries[2].as_deref(),
            Some("1 setup check lacks evidence")
        );
        assert_eq!(summaries[3..], [None, None, None, None]);
        assert!(
            warnings(Choice::OneWeek)
                .iter()
                .any(|w| w.starts_with("Advice, Memory profile"))
        );
    }

    /// T5-08 (BC-3125): the summary counts the setup checks that lack evidence, not the lookback rows, and names the
    /// workload advice apart; T5-33: each warning line reads "needs <span> of history for <what>".
    #[test]
    fn the_summary_counts_checks_not_lookback_rows() {
        // One day: D2, D4, D7, D11, D12, D13, D14, D15 (two rows each for D2 and D7) and the two workload rows; one
        // week: D2, D7, D11, D13 and D15 (G-01: the System-log events are kept with the history tier).
        assert_eq!(
            warning_summary(Choice::OneDay).as_deref(),
            Some(
                "8 setup checks and the workload advice lack evidence; Compare reaches back 1 day"
            )
        );
        assert_eq!(
            warning_summary(Choice::OneWeek).as_deref(),
            Some(
                "5 setup checks and the workload advice lack evidence; Compare reaches back 1 week"
            )
        );
        let week = warnings(Choice::OneWeek);
        assert!(
            week.contains(
                &"Advice, Workload advice: needs 1 month of history for each workload's labelled time, sessions \
                  and episodes"
                    .to_owned()
            ),
            "{week:?}"
        );
        assert!(
            week.contains(
                &"Advice, Hybrid processor setup: needs 1 month of history for the time spent gaming".to_owned()
            ),
            "{week:?}"
        );
    }

    #[test]
    fn a_shortening_names_what_it_deletes() {
        assert_eq!(
            shorten_text(
                Choice::KeepSummaries,
                Choice::KeepSummaries,
                Choice::OneYear
            ),
            "Shorten the history from 1 year + summaries forever to 1 year? The first nightly maintenance at least 12 hours \
             from now deletes hourly summaries, events and sessions older than 1 year. Until then nothing is \
             deleted, and you can undo the change here."
        );
        let week = shorten_text(
            Choice::KeepSummaries,
            Choice::KeepSummaries,
            Choice::OneWeek,
        );
        assert!(
            week.contains(
                "deletes per-second data older than 1 week, minute summaries older than 1 week and hourly summaries, \
                 events and sessions older than 1 week."
            ),
            "{week}"
        );
    }

    /// From Everything forever (DEC-193), a shorter choice deletes the raw samples and minute rollups it no longer
    /// keeps, which 1 year + summaries forever keeps a bounded time.
    #[test]
    fn a_shortening_from_keep_everything_names_the_raw_and_minute_data_it_deletes() {
        assert_eq!(
            shorten_text(
                Choice::KeepEverything,
                Choice::KeepEverything,
                Choice::KeepSummaries
            ),
            "Shorten the history from Everything forever to 1 year + summaries forever? The first nightly maintenance at least \
             12 hours from now deletes per-second data older than 1 month and minute summaries older than 1 year. \
             Until then nothing is deleted, and you can undo the change here."
        );
        // A grace that still keeps everything names what the new choice deletes from all of it.
        let year = shorten_text(
            Choice::KeepSummaries,
            Choice::KeepEverything,
            Choice::OneYear,
        );
        assert!(
            year.contains(
                "deletes per-second data older than 1 month, minute summaries older than 1 year and hourly \
                 summaries, events and sessions older than 1 year."
            ),
            "{year}"
        );
    }

    #[test]
    fn a_pending_deletion_in_the_past_runs_at_the_next_maintenance() {
        let at = Timestamp::from_secs(1_790_000_000);
        let pending = PendingChange {
            kept: Choice::KeepSummaries,
            not_before: at,
            at,
            raw_before: None,
            minute_before: None,
            history_before: Some(at),
        };
        let late = pending_text(
            &p(),
            Choice::OneYear,
            &pending,
            Timestamp::from_secs(1_800_000_000),
        );
        assert!(
            late.contains("runs at the next nightly maintenance"),
            "{late}"
        );
        assert!(
            late.ends_with("Undo goes back to 1 year + summaries forever."),
            "{late}"
        );
        let early = pending_text(
            &p(),
            Choice::OneYear,
            &pending,
            Timestamp::from_secs(1_780_000_000),
        );
        assert!(early.contains("Nothing is deleted before"), "{early}");
    }

    /// Item 623 (R-B-03): About's Retention row names the tiers as Settings does (DEC-198), for every choice: the
    /// choice's name, Settings' words, and the inventory snapshots; never "rollups" or "raw samples".
    #[test]
    fn the_about_retention_names_each_tier_as_settings_does() {
        assert_eq!(
            tiers_text(Choice::KeepSummaries),
            "1 year + summaries forever: per-second data 1 month, minute summaries 1 year, hourly summaries and \
             events kept; inventory snapshots are kept"
        );
        assert_eq!(
            tiers_text(Choice::KeepEverything),
            "Everything forever: everything is kept"
        );
        assert_eq!(
            tiers_text(Choice::OneWeek),
            "1 week: all data 1 week; inventory snapshots are kept"
        );
        for &choice in Choice::listed() {
            let about = tiers_text(choice);
            assert!(about.contains(&kept_text(&choice.tiers())), "{about}");
            assert!(
                !about.contains("rollup") && !about.contains("raw samples"),
                "{about}"
            );
        }
    }
}
