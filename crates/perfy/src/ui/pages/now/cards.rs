//! The cards of Now other than the CPU card's layout: one grid of rows per entity (name, value and, only when it
//! needs attention, freshness and source status; UIR-21: otherwise both are in the value's hover text), values
//! shown against their limits or totals ("used / total", UIR-24, with a headroom bar and the share, UIR-22: memory
//! against the installed total, VRAM against the inventory's dedicated VRAM), the lines of expected sources that
//! deliver nothing with the reason, the frame state, and the process top-N of the latest tick.
//!
//! Where several sources measure one quantity on one entity, one row shows the preferred fresh source and its hover
//! text the others (UIR-21, [`crate::ui::sources`]); a lasting disagreement is on Components, never here (DEC-127).
//!
//! Detail rows have no sparkline (UIR-D5: trends are read in the summary tiles and History). The 15-minute
//! minimum and maximum (UIR-26, [`Model::ring_stats`]) are columns of the GPU and storage tables and, with the
//! mean, the hover text of every value.

use crate::ui::app::NO_LIVE_VALUE;
use crate::ui::format::{FormatProfile, scale_value, with_unit};
use crate::ui::model::{Domain, Freshness, Model, RingStats, SeriesInfo};
use crate::ui::source::{ErrorKind, TopProcesses};
use crate::ui::sources;
use crate::ui::tone::Tone;
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::SeriesId;
use perfy_model::process::ProcessRow;
use perfy_model::status::{ReasonCode, SourceStatus};

/// Spacing of the value grids: rows as tall as a line of text, so that the page fits about two screens (UIR-11).
const ROW_SPACING: [f32; 2] = [10.0, 2.0];

/// Process rows shown.
pub const TOP_ROWS: usize = 8;

/// Series shown with their limit on one row: (value metric, limit metric).
pub const LIMITS: [(&str, &str); 5] = [
    ("cpu.ppt", "cpu.ppt.limit"),
    ("cpu.tdc", "cpu.tdc.limit"),
    ("cpu.edc", "cpu.edc.limit"),
    ("mem.commit", "mem.commit.limit"),
    ("mem.used", "mem.total"),
];

/// The VRAM-in-use metrics shown against the GPU's dedicated memory from the inventory (UIR-24): ADLX's VRAM used
/// and the PDH dedicated usage.
pub const VRAM_USED: [&str; 2] = ["gpu.vram.used", "gpu.vram.dedicated"];

/// The total a value is shown against (UIR-24: "used / total"): its value and the accessible name of its node.
#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    pub value: f64,
    /// The limit series' own caption ("Memory: Commit limit"), or `<row name>: total` for a computed total.
    pub name: String,
    /// The series the limit comes from (for its age); empty for an inventory value.
    pub ids: Vec<SeriesId>,
}

/// The total of `info`, shown on the row named `name`, among the series of its entity (`siblings`): the paired
/// limit series of [`LIMITS`]; for memory in use without `mem.total`, used plus available; for VRAM in use, the
/// dedicated memory of the inventory.
pub fn limit_of(
    model: &Model,
    siblings: &[&SeriesInfo],
    info: &SeriesInfo,
    name: &str,
) -> Option<Limit> {
    let metric = info.metric();
    let sibling = |m: &str| siblings.iter().find(|s| s.metric() == m);
    let paired = LIMITS
        .iter()
        .find(|(v, _)| *v == metric)
        .and_then(|(_, l)| sibling(l))
        .and_then(|l| {
            model.last_value(l.id).map(|v| Limit {
                value: v,
                name: l.caption(),
                ids: vec![l.id],
            })
        });
    if paired.is_some() {
        return paired;
    }
    let total = |value: f64, ids: Vec<SeriesId>| Limit {
        value,
        name: format!("{name}: total"),
        ids,
    };
    match metric {
        "mem.used" => {
            let available = sibling("mem.available")?;
            let sum = model.last_value(info.id)? + model.last_value(available.id)?;
            Some(total(sum, vec![info.id, available.id]))
        }
        m if VRAM_USED.contains(&m) => {
            let pci = super::strip::pci_id(info.desc.key.entity.as_str())?;
            super::strip::dedicated_vram(model, &pci).map(|d| total(d, Vec::new()))
        }
        _ => None,
    }
}

/// A source a card expects, and what it brings.
#[derive(Debug, Clone, Copy)]
pub struct Expected {
    pub domain: Domain,
    pub source: &'static str,
    /// What is missing without it; also the accessible name of the line that says why.
    pub what: &'static str,
}

/// The vendor sources of each card (docs/design/metrics.md): without a fresh value from one of them, the card
/// says why.
pub const EXPECTED: [Expected; 8] = [
    Expected {
        domain: Domain::Cpu,
        source: "rmsdk",
        // Not shown: [`missing_what`] gives the catalogue's list (item 623).
        what: "Ryzen Master SDK readings",
    },
    Expected {
        domain: Domain::Cpu,
        source: "pawnio",
        what: "CCD temperatures",
    },
    Expected {
        domain: Domain::Memory,
        source: "pawnio",
        what: "DIMM temperatures",
    },
    Expected {
        domain: Domain::Gpu,
        source: "adlx",
        what: "GPU temperatures, power, clocks, fan and VRAM",
    },
    Expected {
        domain: Domain::Gpu,
        source: "adl",
        what: "GPU memory controller load",
    },
    Expected {
        domain: Domain::Board,
        source: "pawnio",
        what: "Board temperatures, voltages and fans",
    },
    Expected {
        domain: Domain::Cooling,
        source: "kraken",
        what: "Coolant, pump and fan",
    },
    Expected {
        domain: Domain::Frames,
        source: "presentmon",
        what: "Frame rate and frame times",
    },
];

/// Sources the agent provides in the console session.
pub use crate::ui::tone::AGENT_SOURCES;

/// What a card or the session line says when its source needs the agent and none runs in the session: the cause
/// and the Start button are said once, in Now's no-agent banner (UIR-18).
pub const NEEDS_AGENT: &str = "Needs the Perfy agent";

/// What the Frames tile and card say while PresentMon reports `NotPresent`: the setup's Frame timing component is
/// not installed (Components says what installing it adds).
pub const FRAME_TIMING_NOT_INSTALLED: &str = "Frame timing is not installed";

/// What a line of a broker source says when the status does not list it: once the service has published its
/// sources' statuses, it lists the broker's sources unless the service manager says that the broker service is not
/// installed, and a console host of this build lists them always with the native source
/// (`source_names::BROKER_SOURCES`, item 619; another source: `source_names::Unlisted::NotReadByConsoleHost`). Before
/// that first publication, every line says [`WAITING_FOR_STATUS`] (item 647).
pub const BROKER_NOT_INSTALLED: &str = "Hardware sensors service not installed";

/// What a line says before the first status, and while the status was sent before the service published its
/// sources' statuses (`source_names::status_pending`, item 647: right after the service starts).
pub const WAITING_FOR_STATUS: &str = "waiting for the service's status";

/// What the cooler line says while a listed Kraken has sent no status report (Perfy does not ask for one).
pub const KRAKEN_NO_REPORT: &str = "no status report from the cooler yet";

/// A short phrase for a source that is not Ok, with the action when there is one.
pub fn reason_phrase(
    session: crate::ui::agent_session::AgentSession,
    source: &str,
    reason: Option<ReasonCode>,
) -> String {
    let pawnio = source == "pawnio";
    let text = match reason {
        None => "no reading yet",
        Some(ReasonCode::NoAgentInSession) => NEEDS_AGENT,
        Some(ReasonCode::NotPresent) if pawnio => "PawnIO not configured",
        Some(ReasonCode::NotPresent) if source == "kraken" => "no NZXT Kraken found",
        // A listed Kraken that sends no status report by itself (`perfy_agent::cooler`).
        Some(ReasonCode::NotSupported) if source == "kraken" => KRAKEN_NO_REPORT,
        // T4-UI: PresentMon's NotPresent is the Frame timing feature not installed, not a missing device.
        Some(ReasonCode::NotPresent) if source == "presentmon" => "not installed",
        // #181: the development console host started without `--frame-target`.
        Some(ReasonCode::DisabledByConfig) if source == "presentmon" => {
            crate::ui::source_names::FRAME_TARGET_PHRASE
        }
        // Item 496 (W-06): every other reason in the cards' words, never the logs' `ReasonCode::describe`.
        Some(r) => return crate::ui::source_names::reason_short_in(session, source, r),
    };
    text.to_owned()
}

/// "<source>: <reason phrase>" of `source`, whose shown status `st` ([`Model::source_status`]) is not Ok
/// ([`reason_phrase`]). The agent's GPU sources share the agent's merged status (item 309): each says its own part
/// only, a GPU sample state in its own words ("AMD GPU (ADLX): the driver repeats the same sample of AMD Radeon RX
/// 9070"), never the reason's sentence for another state ("the source stopped responding"), and never another
/// vendor's reason (review minor 2): with no part of its own, it is off or not reported by the agent.
pub fn source_reason(model: &Model, source: &str, st: &SourceStatus) -> String {
    use crate::ui::source_names::{self, GpuShare};
    // Item 619: a console host without --broker-pipe and a failed query of the service manager, which share their
    // reasons with other states.
    if let Some(link) = source_names::broker_link(source, st) {
        return format!("{}: {}", source_names::display_name(source), link.short());
    }
    let detail = crate::ui::off::detail(st);
    let text = match source_names::gpu_share(source, &detail) {
        GpuShare::Own(part) => match part.gpu_sample() {
            Some((state, at)) => source_names::gpu_sample_phrase(
                state,
                at.and_then(|n| model.adlx_gpu_words(n)).as_deref(),
            ),
            None => reason_phrase(model.agent_session, source, part.reason.or(st.reason())),
        },
        GpuShare::OtherVendor(_) => NOT_IN_AGENT_STATUS.to_owned(),
        GpuShare::NotMerged => reason_phrase(model.agent_session, source, st.reason()),
    };
    format!("{}: {text}", source_names::display_name(source))
}

/// The phrase of an agent's GPU source that the agent's merged status, which no vendor runs in, gives no part of: its
/// vendor is off in the agent's configuration or has not reported yet ([`source_reason`]).
pub const NOT_IN_AGENT_STATUS: &str = "turned off, or not reported yet by the Perfy agent";

/// What a value or a source of a shared hardware bus reads while another tool holds the bus.
pub const BUS_BUSY: &str = "bus busy (another monitoring tool)";

/// The sources that share a hardware bus with other monitoring tools (`Global\Access_*` mutexes): the collector
/// writes SOURCE_ERROR for a cycle on which another tool held the bus for the whole wait (LUI-04).
const BUS_SOURCES: [&str; 2] = ["pawnio", "rmsdk"];

/// Whether the latest sample of `info` failed because another tool held the bus: a SOURCE_ERROR from a bus source
/// on a series that had a valid value since the connection (an input the source never carries also reads
/// SOURCE_ERROR, but never had a value).
pub fn bus_busy(model: &Model, info: &SeriesInfo) -> bool {
    BUS_SOURCES.contains(&info.desc.key.source.as_str())
        && matches!(model.freshness(info.id), Some(Freshness::NoValue(f)) if f.contains(SampleFlags::SOURCE_ERROR))
        && model.last_valid_tick(info.id).is_some()
}

/// The freshness text of a row: [`BUS_BUSY`] for a bus source's failed cycle ([`bus_busy`]), else the freshness's,
/// or why there is no sample ([`no_sample_text`]); a dash while disconnected (DEC-119).
fn freshness_text(model: &Model, info: &SeriesInfo) -> String {
    if !model.live_values_shown() {
        return NO_LIVE_VALUE.to_owned();
    }
    if bus_busy(model, info) {
        return BUS_BUSY.to_owned();
    }
    model
        .freshness(info.id)
        .map_or_else(|| no_sample_text(model, info), Freshness::text)
}

/// What a series without a sample since the connection says (LA-01): with its source not Ok, "no reading ·
/// <source>: <reason>"; with its source Ok, "no sample yet" in the first seconds of the connection
/// ([`crate::ui::tone::starting`]); for a series of a slow source whose first sample is not late
/// ([`Model::first_sample_late`], LD-02), "no reading yet: <source> reads every 10 min"; then "no reading for
/// <time since the connection> from <source>".
pub fn no_sample_text(model: &Model, info: &SeriesInfo) -> String {
    let source = info.desc.key.source.as_str();
    let name = crate::ui::source_names::display_name(source);
    match model.source_status(source) {
        Some(st) if !st.is_ok() => {
            format!("no reading \u{b7} {}", source_reason(model, source, st))
        }
        _ if crate::ui::tone::starting(model) => "no sample yet".to_owned(),
        _ if !model.first_sample_late(info) => match model.period_of(info.id) {
            Some(p) => format!("no reading yet: {name} reads every {}", period_text(p)),
            None => "no sample yet".to_owned(),
        },
        _ => match connected_for(model) {
            Some(age) => format!("no reading for {age} from {name}"),
            None => "no sample yet".to_owned(),
        },
    }
}

/// A sampling period as a short text: "10 min", "30 s" (BC-225: a no-break space before the unit).
pub fn period_text(period_us: i64) -> String {
    let s = (period_us / 1_000_000).max(1);
    if s % 60 == 0 {
        format!("{}\u{a0}min", s / 60)
    } else {
        format!("{s}\u{a0}s")
    }
}

/// How long the connection has lasted, as a duration text.
fn connected_for(model: &Model) -> Option<String> {
    let age = model.now()?.micros_since(model.connected_at?).max(0) as f64 / 1e6;
    // A duration text does not depend on the number style.
    Some(FormatProfile::en_us().duration(age))
}

/// Why `source` delivers no fresh value; a dash while disconnected, when no source delivers (DEC-119: the banner
/// says why).
pub fn absence_reason(model: &Model, source: &str) -> String {
    if !model.live_values_shown() {
        return NO_LIVE_VALUE.to_owned();
    }
    if AGENT_SOURCES.contains(&source)
        && model.status.as_ref().is_some_and(|s| s.no_agent_in_session)
    {
        return NEEDS_AGENT.to_owned();
    }
    match model.source_status(source) {
        // Item 647 (BC-3900): a status sent before the service published its sources' statuses says nothing about
        // any source; its missing entries read as the broker not installed.
        None if model.status.as_ref().is_none_or(|s| {
            crate::ui::source_names::status_pending(s.state, s.sources.len(), model.agent_session)
        }) =>
        {
            WAITING_FOR_STATUS.to_owned()
        }
        // T4-UI: the cause of a missing entry from what is known (`source_names::unlisted`).
        None => {
            let name = crate::ui::source_names::display_name(source);
            let no_agent = model.status.as_ref().is_some_and(|s| s.no_agent_in_session);
            match crate::ui::source_names::unlisted(source, no_agent, model.agent_session) {
                crate::ui::source_names::Unlisted::NoAgent => NEEDS_AGENT.to_owned(),
                crate::ui::source_names::Unlisted::BrokerNotInstalled => {
                    format!("{name}: {BROKER_NOT_INSTALLED}")
                }
                crate::ui::source_names::Unlisted::NotReadByConsoleHost => {
                    format!(
                        "{name}: {}",
                        crate::ui::source_names::CONSOLE_NOT_NATIVE_SHORT
                    )
                }
                crate::ui::source_names::Unlisted::NotInThisService => {
                    format!("{name}: not reported by this service")
                }
            }
        }
        Some(SourceStatus::Ok) if source == "presentmon" => {
            "no capture running: a capture starts when a game is in the foreground".to_owned()
        }
        // T4-UI: it read "Frame timing (PresentMon): the device or data source is not present".
        Some(st) if source == "presentmon" && st.reason() == Some(ReasonCode::NotPresent) => {
            FRAME_TIMING_NOT_INSTALLED.to_owned()
        }
        // BC-331: "yet" only while nothing came since the connection; the source by its display name, without
        // the status word Ok.
        // BC-1210: the ring of a connection just made is still being replayed; an age would be the replay's.
        Some(SourceStatus::Ok) if model.waiting_for_data() => "waiting for data".to_owned(),
        Some(SourceStatus::Ok) => {
            let name = crate::ui::source_names::display_name(source);
            let last = model
                .series
                .values()
                .filter(|s| s.desc.key.source.as_str() == source)
                .filter_map(|s| model.last_valid_tick(s.id))
                .max();
            // A failed cycle of a bus source reads as the bus being busy, not as a missing reading.
            let busy = model
                .series
                .values()
                .any(|s| s.desc.key.source.as_str() == source && bus_busy(model, s));
            match (last, model.now()) {
                (Some(t), Some(now)) => {
                    let age = now.micros().saturating_sub(t).max(0) as f64 / 1e6;
                    // A duration text does not depend on the number style.
                    let age = FormatProfile::en_us().duration(age);
                    if busy {
                        format!("{BUS_BUSY}: no reading for {age} from {name}")
                    } else {
                        format!("no reading for {age} from {name}")
                    }
                }
                // LA-01: "yet" only in the first seconds of the connection.
                _ if crate::ui::tone::starting(model) => format!("no reading yet from {name}"),
                _ => match connected_for(model) {
                    Some(age) => format!("no reading for {age} from {name}"),
                    None => format!("no reading yet from {name}"),
                },
            }
        }
        // DEC-166: a safety stop is one weak "off" line; Now's off notice says why and how to turn it back on.
        Some(st) if crate::ui::tone::safety_stop(st) => crate::ui::off::short_state(source),
        // PA-07: the source by its display name, as in the Ok case.
        Some(st) => source_reason(model, source, st),
    }
}

/// Whether `source` is absent for an expected reason (no agent in the session, no device, not configured, not
/// installed or not built): its card says so in one line, and its rows without a recent value are not drawn
/// (PA-02: they read "source error" in the error colour). The list is the tone's ([`crate::ui::tone`], BC-480).
pub fn expected_absence(model: &Model, source: &str) -> bool {
    crate::ui::tone::expected_absence(model, source)
}

/// Whether the row of `info` is left to its card's absence line (PA-02, generalised by DEC-166, BC-2750): it has
/// no recent value and its source is absent for an expected reason, or is off or faulty while its card has a line
/// for that source ([`EXPECTED`]), which says why once instead of a "source error" on every row. A source in a
/// passing state keeps its rows (its last values shown while they are current).
pub fn left_to_line(model: &Model, info: &SeriesInfo) -> bool {
    use crate::ui::tone::Standing;
    // DEC-202: an ACPI thermal zone is left out while a CPU temperature is read (which sensor a zone reads is the
    // firmware's choice); Components says so.
    if info.metric() == crate::ui::model::THERMAL_ZONE && model.reads_cpu_temperature() {
        return true;
    }
    if model.recently_valid(info.id) {
        return false;
    }
    let source = info.desc.key.source.as_str();
    if expected_absence(model, source) {
        return true;
    }
    let lined = EXPECTED
        .iter()
        .any(|e| e.domain == info.domain && e.source == source);
    lined
        && model.source_status(source).is_some_and(|st| {
            matches!(
                crate::ui::tone::standing(st),
                Standing::Off | Standing::Fault
            )
        })
}

/// A part of an expected source's line and the metric prefixes that bring it.
type Part = (&'static str, &'static [&'static str]);

/// The parts of an expected source's line, with the metrics that bring each (PA-06): a part another source
/// delivers on the card is not listed as missing.
const EXPECTED_PARTS: [(&str, &[Part]); 1] = [(
    "adlx",
    &[
        ("temperatures", &["gpu.temp"]),
        ("power", &["gpu.power"]),
        ("clocks", &["gpu.clock"]),
        ("fan", &["gpu.fan"]),
        ("VRAM", &["gpu.vram"]),
    ],
)];

/// "a, b and c".
fn and_list(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What the card misses without `e`'s source: its whole text, or for a source with parts only those no other
/// source delivers on the card ("GPU power, clocks and fan" when the OS gives temperature and VRAM); `None` when
/// nothing is missing.
pub fn missing_what(model: &Model, e: &Expected) -> Option<String> {
    // Item 623 (A-17, R-B-21): the Ryzen Master SDK's list is the catalogue's, as on Components and About; Tctl is
    // left out while PawnIO gives it, by Components' rule (`support::Support::tctl_elsewhere`), so that both pages
    // show one list.
    if e.source == "rmsdk" {
        let tctl_elsewhere = model.support().tctl_elsewhere;
        return Some(crate::ui::source_names::rmsdk_reads(tctl_elsewhere).to_owned());
    }
    let Some((_, parts)) = EXPECTED_PARTS.iter().find(|(s, _)| *s == e.source) else {
        // The CPU temperatures PawnIO brings are CCD temperatures on an AMD part with CCDs, package and core
        // temperatures on Intel; a one-group part has no CCD to name.
        if e.domain == Domain::Cpu && e.source == "pawnio" {
            use crate::ui::cpu_view::{GroupKind, Vendor};
            let facts = model.cpu_facts();
            if facts.vendor() == Vendor::Intel {
                return Some(
                    "Package and core temperatures, throttle reasons and power limits".to_owned(),
                );
            }
            if facts.kind(0, 0) == GroupKind::Cores {
                return Some("CPU temperatures".to_owned());
            }
        }
        return Some(e.what.to_owned());
    };
    let from_others = |prefix: &str| {
        model.series.values().any(|s| {
            s.domain == e.domain
                && s.desc.key.source.as_str() != e.source
                && (s.metric() == prefix || s.metric().starts_with(&format!("{prefix}.")))
                && model.recently_valid(s.id)
        })
    };
    let missing: Vec<&str> = parts
        .iter()
        .filter(|(_, prefixes)| !prefixes.iter().any(|p| from_others(p)))
        .map(|(word, _)| *word)
        .collect();
    (!missing.is_empty()).then(|| format!("GPU {}", and_list(&missing)))
}

/// Whether some series of `domain` from `source` had a valid value within 2.5 of its periods (BC-331: one missed
/// sample is not an absence; the latest sample alone made the absence line flicker). The capture's count of
/// rejected rows is no reading: it is written also in the second after a capture stops (item 461, review R462
/// F5), which made the Frames card show a capture running for 2.5 s more.
pub(super) fn delivers(model: &Model, domain: Domain, source: &str) -> bool {
    model
        .series
        .values()
        .filter(|s| s.domain == domain && s.desc.key.source.as_str() == source)
        .filter(|s| s.metric() != CAPTURE_REJECTED)
        .any(|s| model.recently_valid(s.id))
}

/// The capture's count of rejected rows, a bookkeeping series ([`delivers`]).
const CAPTURE_REJECTED: &str = "frame.capture.rejected";

/// The body of the card of `domain`.
pub(super) fn show(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile, domain: Domain) {
    // The card's width before its tables: the lines after them wrap there (`within`).
    let width = ui.available_width();
    if domain == Domain::Frames {
        match capture_ended(model) {
            Some(ended) => last_capture(ui, model, profile, &ended),
            // BC-480 (LA-03): no game since the connection; the absence line says so in one weak line.
            None if no_capture_yet(model) => {}
            None => {
                frame_state(ui, model);
                frame_rows(ui, model, profile);
            }
        }
    } else {
        domain_rows(ui, model, profile, domain);
    }
    // An empty scope would still take the item spacing.
    if !absent_sources(model, domain).is_empty() {
        within(ui, width, |ui| absences(ui, model, domain));
    }
    if domain == Domain::Board {
        within(ui, width, |ui| board_note(ui, model));
    }
    if domain == Domain::Process {
        processes(ui, model, profile);
    }
}

/// Draws `add` at most `width` points wide (the card's width before its tables): a line that wraps after a table (the
/// absence lines, the gone devices, the board note) wraps at the card's edge, also where a child that ran past the
/// card widened the card's `Ui` (egui grows a `Ui` to include such a child; item 369, BC-305).
fn within<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.scope(|ui| {
        ui.set_max_width(width);
        add(ui)
    })
    .inner
}

/// The heading of the Frames card's collapsed capture values (UIR-21).
pub const CAPTURE_DETAILS: &str = "Capture details";

/// The accessible name of the Frames card's line about a capture that ended (BC-302).
pub const LAST_CAPTURE: &str = "Last capture";

/// The heading of the collapsed values of a capture that ended (BC-302).
pub const LAST_CAPTURE_VALUES: &str = "Values of the last capture";

/// A frame capture that ended normally: PresentMon is listed as Ok and delivers nothing, after values earlier in
/// the 15-minute ring (the game left the foreground).
#[derive(Debug, Clone, PartialEq)]
pub struct EndedCapture {
    /// The tick of the capture's last value.
    pub at: perfy_model::time::Timestamp,
    /// The image of its target process, from the latest process rows; `None` when they do not hold its PID.
    pub image: Option<String>,
}

/// The capture that ended (BC-302); `None` while one runs, before any, or while PresentMon is not Ok (a stalled
/// or failed capture keeps its warnings), and while disconnected (DEC-119: the capture may still run).
pub fn capture_ended(model: &Model) -> Option<EndedCapture> {
    if !model.live_values_shown()
        || delivers(model, Domain::Frames, "presentmon")
        || !model
            .source_status("presentmon")
            .is_some_and(SourceStatus::is_ok)
    {
        return None;
    }
    let presentmon = || {
        model
            .series
            .values()
            .filter(|s| s.domain == Domain::Frames && s.desc.key.source.as_str() == "presentmon")
            .filter(|s| s.metric() != CAPTURE_REJECTED)
    };
    let at = presentmon()
        .filter_map(|s| model.last_valid_tick(s.id))
        .max()?;
    let pid = presentmon()
        .filter(|s| s.metric() == "frame.pid")
        .find_map(|s| model.live.get(&s.id)?.ring.back().map(|(_, v)| *v));
    let image = pid.and_then(|pid| match &model.processes {
        Some(Ok(Some(top))) => top
            .section
            .data
            .rows
            .iter()
            .find(|r| r.pid as f64 == pid)
            .map(|r| perfy_model::sanitize::text(&r.image, 64))
            .filter(|n| !n.is_empty()),
        _ => None,
    });
    Some(EndedCapture {
        at: perfy_model::time::Timestamp::from_micros(at),
        image,
    })
}

/// Whether PresentMon is Ok and no capture ran since the connection (no game in the foreground): its rows would
/// all read "no sample yet" (LA-03); the Frames card shows only its absence line, weak (BC-480).
pub fn no_capture_yet(model: &Model) -> bool {
    model.live_values_shown()
        && model
            .source_status("presentmon")
            .is_some_and(SourceStatus::is_ok)
        && !delivers(model, Domain::Frames, "presentmon")
        && model
            .series
            .values()
            .filter(|s| s.domain == Domain::Frames && s.desc.key.source.as_str() == "presentmon")
            .all(|s| model.last_valid_tick(s.id).is_none())
}

/// The text of the line about a capture that ended: "Last capture: game.exe, ended 22:29:10; a capture starts
/// when a game is in the foreground".
pub fn last_capture_text(profile: &FormatProfile, ended: &EndedCapture) -> String {
    let what = match &ended.image {
        Some(image) => format!("{image}, ended"),
        None => "ended".to_owned(),
    };
    format!(
        "Last capture: {what} {}; a capture starts when a game is in the foreground",
        profile.time(ended.at)
    )
}

/// The Frames card after a capture ended (BC-302): one weak line naming it, and its values collapsed, without
/// warning states (the capture stopped normally; the values are only old).
fn last_capture(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile, ended: &EndedCapture) {
    weak_value(ui, LAST_CAPTURE, &last_capture_text(profile, ended));
    egui::CollapsingHeader::new(LAST_CAPTURE_VALUES)
        .id_salt("now-frames-last-capture")
        .default_open(false)
        .show(ui, |ui| frame_rows(ui, model, profile));
}

/// The frame-timing values about the capture rather than the game, under [`CAPTURE_DETAILS`]: PresentMon's own
/// CPU use and rejected rows, the target's process ID and its presentation mode.
pub const CAPTURE_METRICS: [&str; 4] = [
    "frame.capture.cpu",
    "frame.capture.rejected",
    "frame.pid",
    "frame.present_mode",
];

/// The Frames card's rows: the frame rate, frame times, latencies, drops and vsync; then, collapsed, the capture
/// details (UIR-21).
fn frame_rows(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    let capture = |s: &SeriesInfo| CAPTURE_METRICS.contains(&s.metric());
    domain_rows_where(ui, model, profile, Domain::Frames, "frames", |s| {
        !capture(s)
    });
    if model
        .by_domain(Domain::Frames)
        .iter()
        .any(|(_, series)| series.iter().any(|s| capture(s)))
    {
        egui::CollapsingHeader::new(CAPTURE_DETAILS)
            .id_salt("now-frames-capture")
            .default_open(false)
            .show(ui, |ui| {
                domain_rows_where(ui, model, profile, Domain::Frames, "capture", capture);
            });
    }
}

/// The board note on an MSI 800-series board, the family whose layout was compared with HWiNFO on one of its boards
/// (sensors.md §10.1).
pub const BOARD_CHECKED: &str = "Input names follow the layout of MSI's 800-series boards, checked against HWiNFO on one of them";
/// The board note on any other board: the names are the probable layout of the MSI boards.
pub const BOARD_UNCHECKED: &str = "Input names follow the MSI board layout; they are unverified until compared with the BIOS monitor";

/// The note under the board's values (BC-287): the checked family's layout when the inventory's board is an MSI
/// 800-series board (`support::checked_board_family`), otherwise the probable layout.
pub fn board_note_text(model: &Model) -> &'static str {
    let product = model
        .inventory
        .as_ref()
        .and_then(Option::as_ref)
        .and_then(|i| i.items.iter().find(|i| i.key.as_str() == "board.product"))
        .map(|i| i.value.as_str());
    if crate::ui::support::checked_board_family(product) {
        BOARD_CHECKED
    } else {
        BOARD_UNCHECKED
    }
}

/// The note under the board's values.
fn board_note(ui: &mut egui::Ui, model: &Model) {
    // DEC-166: no note about the names of rows that are left to the card's line.
    let shown = model.series.values().any(|s| {
        s.domain == Domain::Board
            && s.metric() != crate::ui::model::THERMAL_ZONE
            && !left_to_line(model, s)
    });
    if shown {
        ui.label(RichText::new(board_note_text(model)).weak());
    }
}

/// The board and the cooler in two columns: the board's temperatures and voltages on the left; its fans and the
/// cooler on the right.
pub(super) fn board_and_cooler(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    columns: bool,
) {
    let left = |ui: &mut egui::Ui| {
        board_inputs(ui, model, profile);
        absences(ui, model, Domain::Board);
        board_note(ui, model);
    };
    let right = |ui: &mut egui::Ui| {
        fan_table(ui, model, profile);
        // H2-16: no "Cooler" heading and no line about a cooler the PC does not have.
        if has_content(model, Domain::Cooling) {
            ui.add_space(4.0);
            ui.label(RichText::new(Domain::Cooling.title()).strong());
            domain_rows(ui, model, profile, Domain::Cooling);
            absences(ui, model, Domain::Cooling);
        }
    };
    if columns {
        ui.columns(2, |cols| {
            if let [a, b] = cols {
                left(a);
                right(b);
            }
        });
    } else {
        left(ui);
        right(ui);
    }
}

/// The heading of the board inputs without a name in the board's profile (LUI-20): read, but not compared with
/// HWiNFO, so they stay collapsed under the board note's caveat.
pub const UNIDENTIFIED_INPUTS: &str = "Unidentified inputs (not checked)";

/// Whether `info` is a board fan series (speed or duty).
fn is_fan(info: &SeriesInfo) -> bool {
    info.metric().starts_with("board.fan.")
}

/// The label of a board input or fan header: its board name ("CPU", "+12 V", "CPU_FAN1"), else its Super I/O
/// input ("vin5"), else the entity's label.
fn board_label(info: &SeriesInfo) -> String {
    match info.board_input() {
        Some((_, Some(name))) => name.to_owned(),
        Some((input, None)) => input,
        None => info.entity_label.clone(),
    }
}

/// The board's temperatures and voltages (LUI-20): the named inputs by their board name ("CPU", "+12 V"; the
/// Super I/O input in the hover text), then, collapsed, the inputs without a name, which are not checked; an
/// unconnected input (BC-286) is not shown.
fn board_inputs(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    let inputs: Vec<&SeriesInfo> = model
        .series
        .values()
        .filter(|s| {
            s.domain == Domain::Board
                && !is_fan(s)
                && !model.is_unconnected(s)
                && !model.not_collected(s)
                && !left_to_line(model, s)
        })
        .collect();
    let (unnamed, named): (Vec<&SeriesInfo>, Vec<&SeriesInfo>) =
        inputs.into_iter().partition(|s| s.is_unnamed_board_input());
    let rows = |ui: &mut egui::Ui, id: &str, series: &[&SeriesInfo]| {
        egui::Grid::new(id)
            .num_columns(3)
            .min_col_width(40.0)
            .spacing(ROW_SPACING)
            .show(ui, |ui| {
                let width = table_width(ui, profile, series.iter().copied());
                // BC-3074: room for the age of an input that is not current.
                let room = table_age_room(ui, model, profile, series.iter().copied());
                for info in series {
                    let label = board_label(info);
                    let name = info.caption();
                    let place = Place {
                        name: &name,
                        label: &label,
                        ranges: false,
                        sources: None,
                        width,
                        value: width + room,
                    };
                    row(ui, model, profile, info, &place, None);
                    ui.end_row();
                }
            });
    };
    rows(ui, "now-board-inputs", &named);
    if !unnamed.is_empty() {
        egui::CollapsingHeader::new(UNIDENTIFIED_INPUTS)
            .id_salt("now-board-unidentified")
            .default_open(false)
            .show(ui, |ui| rows(ui, "now-board-unidentified-grid", &unnamed));
    }
}

/// The column headings of the board's fan table (LUI-21).
pub const FAN_COLUMNS: [&str; 3] = ["Header", "Speed", "Duty"];

/// The board's fans as one table (LUI-21): one row per header, named by the board's header name ("CPU_FAN1"),
/// with its speed and duty (a dash where Perfy reads no duty) and their states.
fn fan_table(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    type Fan<'a> = (&'a str, Option<&'a SeriesInfo>, Option<&'a SeriesInfo>);
    let mut fans: Vec<Fan> = Vec::new();
    // BC-2000 (LC-01): a header the service collects nothing for now is not a row.
    for info in model.series.values().filter(|s| {
        s.domain == Domain::Board && is_fan(s) && !model.not_collected(s) && !left_to_line(model, s)
    }) {
        let entity = info.desc.key.entity.as_str();
        let at = match fans.iter().position(|(e, _, _)| *e == entity) {
            Some(at) => at,
            None => {
                fans.push((entity, None, None));
                fans.len() - 1
            }
        };
        let Some(fan) = fans.get_mut(at) else {
            continue;
        };
        if info.metric() == "board.fan.speed" {
            fan.1 = Some(info);
        } else {
            fan.2 = Some(info);
        }
    }
    if fans.is_empty() {
        return;
    }
    egui::Grid::new("now-board-fans")
        .num_columns(5)
        .min_col_width(40.0)
        .spacing(ROW_SPACING)
        .show(ui, |ui| {
            // CPU-UI-1: as wide as the headings Speed and Duty when those are wider.
            let width = table_width(
                ui,
                profile,
                fans.iter().flat_map(|(_, s, d)| [*s, *d]).flatten(),
            )
            .max(widgets::live::texts_width(
                ui,
                [FAN_COLUMNS[1], FAN_COLUMNS[2]],
            ))
                // BC-3074: room for the age of a fan reading that is not current.
                + table_age_room(
                    ui,
                    model,
                    profile,
                    fans.iter().flat_map(|(_, s, d)| [*s, *d]).flatten(),
                );
            // CPU-UI-1: the Speed and Duty headings end at the edge of their values.
            for (i, c) in FAN_COLUMNS.into_iter().enumerate() {
                if i == 0 {
                    ui.label(RichText::new(c).strong());
                } else {
                    widgets::live::head(ui, c, width);
                }
            }
            ui.end_row();
            for (_, speed, duty) in &fans {
                let Some(any) = speed.or(*duty) else {
                    continue;
                };
                ui.label(board_label(any));
                // LB-18: a header with no fan detected has no fan duty to show, only the board's output.
                let empty = speed.is_some_and(|s| model.is_empty_fan_header(s));
                for (i, cell) in [speed, duty].into_iter().enumerate() {
                    match cell {
                        Some(info) if empty && i == 1 => {
                            let response = widgets::live::cell(ui, width, |ui| {
                                weak_value(ui, &info.caption(), DASH)
                            });
                            response.on_hover_text(NO_FAN_DUTY_HOVER);
                        }
                        Some(info) => value_only(ui, model, profile, (info, width)),
                        // LE-26: in its column, right-aligned as the values; it sat by the speed.
                        None => {
                            let column = FAN_COLUMNS.get(i + 1).copied().unwrap_or_default();
                            widgets::live::cell(ui, width, |ui| {
                                weak_value(ui, &format!("{}: {column}", board_label(any)), DASH)
                            });
                        }
                    }
                }
                for info in [speed, duty].into_iter().flatten() {
                    state_cell(ui, model, info, &info.caption(), false);
                }
                ui.end_row();
            }
        });
}

/// A dash for a value that is not read.
const DASH: &str = "\u{2013}";

/// One value named by its series' caption, as in a row: demoted when old, "no fan detected" for an empty fan
/// header (BC-286), with the row's hover text.
fn value_only(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    (info, width): (&SeriesInfo, f32),
) {
    let name = info.caption();
    let empty_fan = model.is_empty_fan_header(info);
    let value = model.last_value(info.id).map_or_else(
        || DASH.to_owned(),
        |v| profile.quantity(info.desc.unit, info.metric(), v),
    );
    let (value, demoted) = if empty_fan {
        (NO_FAN.to_owned(), true)
    } else {
        demote(model, profile, info, value)
    };
    let response = widgets::live::cell(ui, width, |ui| {
        if demoted {
            weak_value(ui, &name, &value)
        } else {
            widgets::named_value(ui, &name, &value, true)
        }
    });
    response.on_hover_ui(|ui| {
        let mut lines = vec![source_text(model, info)];
        lines.extend(implausible_hover(model, profile, info));
        if empty_fan {
            lines.push(NO_FAN_HOVER.to_owned());
        }
        if let Some(line) = board_input_line(info) {
            lines.push(line);
        }
        lines.push(ring_text(model, profile, info).unwrap_or_else(|| no_ring(model, profile)));
        ui.label(lines.join("\n"));
    });
}

/// The hover line of a board input: its Super I/O input ("Super I/O input temp0").
fn board_input_line(info: &SeriesInfo) -> Option<String> {
    info.board_input()
        .map(|(input, _)| format!("Super I/O input {input}"))
}

/// The classifier's state of the latest second while frames arrive: "Capped (vsync)", "Limited", ...
fn frame_state(ui: &mut egui::Ui, model: &Model) {
    let Some(text) = frame_state_text(model) else {
        return;
    };
    // BC-766: a cell as wide as the widest sentence the classifier can say, so that the card does not widen or
    // narrow as the state changes.
    let width = widgets::live::texts_width(ui, frame_state_sentences());
    ui.horizontal(|ui| {
        ui.label("State");
        widgets::live::sentence(ui, "Frame state", &text, width, true);
    });
}

/// Every sentence [`frame_state_text`] can say.
fn frame_state_sentences() -> Vec<String> {
    use perfy_analyze::label::{LabelReason, State};
    let reasons = (0..=u8::MAX).map(LabelReason::from_code);
    let mut all = vec!["not classified yet".to_owned()];
    for state in (0..=u8::MAX).filter_map(State::from_code) {
        all.extend(
            reasons
                .clone()
                .map(|r| crate::ui::glossary::state_with_reason(state, r)),
        );
    }
    all
}

/// The classifier's state of the latest second while frames arrive; `None` while PresentMon delivers nothing.
pub(super) fn frame_state_text(model: &Model) -> Option<String> {
    if !delivers(model, Domain::Frames, "presentmon") {
        return None;
    }
    let code = |metric: &str| {
        model
            .series_of(metric)
            .find_map(|s| model.last_value(s.id))
            .and_then(|v| u8::try_from(v.round() as i64).ok())
    };
    use perfy_analyze::label::{LabelReason, State};
    // Display names of the glossary (UIR-08), not the classifier's codes.
    Some(match code("label.state").and_then(State::from_code) {
        None => "not classified yet".to_owned(),
        Some(state) => crate::ui::glossary::state_with_reason(
            state,
            code("label.reason").and_then(LabelReason::from_code),
        ),
    })
}

/// Whether `source` is a vendor device the PC does not have (the service found none, `NotPresent`): Now says nothing
/// about it, the absence stays on Components (H2-16; an NZXT Kraken line on a PC with an air cooler).
fn device_not_present(model: &Model, source: &str) -> bool {
    source == "kraken"
        && model
            .source_status(source)
            .is_some_and(|st| st.reason() == Some(ReasonCode::NotPresent))
}

/// Whether `e` brings nothing on this CPU (CP2-11 G2, G3; H2-16: Now says nothing about what the PC cannot have):
/// on a CPU that is not AMD's (Intel or another named vendor; item 211 added the others) the Ryzen Master SDK, AMD's
/// (cpu-support.md §4.5), and PawnIO's DIMM temperatures, which Perfy reads through AMD chipsets only so far. Sensors
/// & coverage keeps the reasons; an unknown vendor keeps the lines.
fn not_for_this_cpu(not_amd: bool, e: &Expected) -> bool {
    not_amd && (e.source == "rmsdk" || (e.domain == Domain::Memory && e.source == "pawnio"))
}

/// The expected sources of `domain` whose absence Now says in a line: they deliver nothing fresh, the capture did not
/// just end, something is missing from them, and they are not a device the PC does not have, nor a source that
/// brings nothing on this CPU ([`not_for_this_cpu`]).
fn absent_sources(model: &Model, domain: Domain) -> Vec<(&'static Expected, String)> {
    let not_amd = matches!(
        model.cpu_facts().vendor(),
        crate::ui::cpu_view::Vendor::Intel | crate::ui::cpu_view::Vendor::Other
    );
    EXPECTED
        .iter()
        .filter(|e| e.domain == domain)
        .filter(|e| !not_for_this_cpu(not_amd, e))
        .filter(|e| !delivers(model, domain, e.source))
        // BC-302: the line about the capture that ended says it.
        .filter(|e| !(e.source == "presentmon" && capture_ended(model).is_some()))
        .filter(|e| !device_not_present(model, e.source))
        .filter_map(|e| missing_what(model, e).map(|what| (e, what)))
        .collect()
}

/// Whether the card of `domain` has anything to draw: series, or an absence line ([`absent_sources`]).
pub(super) fn has_content(model: &Model, domain: Domain) -> bool {
    !model.by_domain(domain).is_empty() || !absent_sources(model, domain).is_empty()
}

/// The lines of the card's expected sources that deliver nothing fresh.
pub(super) fn absences(ui: &mut egui::Ui, model: &Model, domain: Domain) {
    for (e, what) in absent_sources(model, domain) {
        // BC-480: an expected or normal absence is one plain weak line; a dot only for what to look at (an Ok
        // source without a recent reading) or a failure, in the colour of the source's rows.
        let tone = crate::ui::tone::absence_tone(model, e.source);
        let reason = absence_reason(model, e.source);
        // A hanging indent (DEC-174): a line that wraps continues under its text, not under its dot.
        widgets::with_dot(ui, (tone != Tone::Weak).then(|| tone.colour(ui)), |ui| {
            ui.label(RichText::new(format!("{what}:")).weak());
            if tone == Tone::Weak {
                weak_value(ui, &what, &reason);
            } else {
                widgets::named_value(ui, &what, &reason, false);
            }
        });
    }
}

/// Why a device of the Disks, Network or GPU card has no current reading at all while its sources keep reading
/// (LC-01, BC-2000): it is not a fault, so the card draws one weak line for it instead of its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    /// Nothing since the connection ([`Model::not_collected`] for every series): a drive or card reader without
    /// media, a virtual disk that is not attached, a device removed before the window connected.
    Never,
    /// Its readings stopped `age_us` ago while its sources keep reading the other devices: unplugged, ejected or
    /// turned off.
    Stopped { age_us: i64 },
}

/// The start of a card's line of gone devices (row 139): "Not connected: USB DISK 2.0, Kingston DataTraveler Exodia".
pub const NOT_CONNECTED: &str = "Not connected";

/// The end of the hover text of the line of gone devices, after one line per device.
pub const GONE_HOVER: &str = "The service reads nothing from these devices while it keeps reading the others: \
                              unplugged, ejected or turned off, a card reader without media, or a virtual disk that \
                              is not attached. Each comes back by itself when it reports again; Measurements keeps \
                              their earlier readings.";

/// The devices whose readings can stop without a fault: drives, network adapters and GPUs.
fn lists_devices(domain: Domain) -> bool {
    matches!(domain, Domain::Disk | Domain::Network | Domain::Gpu)
}

/// Whether the device of `series` (one entity of the Disks, Network or GPU card) is gone ([`Gone`]): every series
/// is not collected since the connection ([`Gone::Never`]), or none has a current sample and some stopped (their
/// latest sample older than 2.5 of their periods) while the sources of those are Ok (or not listed) and one of them
/// still has a recent valid value on another device of the same card ([`Gone::Stopped`]). A device with a current
/// reading, a valueless or failed latest sample, or whose source stopped as a whole is not gone (that is a fault,
/// shown on its rows). Never in the first seconds of a connection.
pub fn gone(model: &Model, series: &[&SeriesInfo]) -> Option<Gone> {
    let first = series.first()?;
    if !model.is_connected() || model.waiting_for_data() || crate::ui::tone::starting(model) {
        return None;
    }
    if series.iter().all(|s| model.not_collected(s)) {
        return Some(Gone::Never);
    }
    // No series has a current sample (fresh, estimated, implausible or without a value), and some stopped.
    let stopped = |s: &SeriesInfo| matches!(model.freshness(s.id), Some(Freshness::Old { .. }));
    if series
        .iter()
        .any(|s| model.freshness(s.id).is_some() && !stopped(s))
    {
        return None;
    }
    let stopped_series: Vec<&SeriesInfo> = series.iter().copied().filter(|s| stopped(s)).collect();
    // The sources of the stopped series are Ok, and one of them still reads another device (a drive's health source
    // may read no other drive): the device stopped, not the collector.
    let entity = &first.desc.key.entity;
    let ok = stopped_series.iter().all(|s| {
        model
            .source_status(s.desc.key.source.as_str())
            .is_none_or(SourceStatus::is_ok)
    });
    // Another device of the same card: one source may read several kinds (PDH reads the GPUs and the drives).
    let reads_others = stopped_series.iter().any(|s| {
        model.series.values().any(|o| {
            o.desc.key.source == s.desc.key.source
                && o.domain == s.domain
                && o.desc.key.entity != *entity
                && model.recently_valid(o.id)
        })
    });
    if !ok || !reads_others {
        return None;
    }
    let now = model.now()?;
    let age_us = series.iter().filter_map(|s| model.age(s.id, now)).min()?;
    Some(Gone::Stopped { age_us })
}

/// Whether the device of `series` waits, in the first seconds of a connection ([`crate::ui::tone::starting`] or no
/// data yet), for a current reading: none of its series has a current sample (none, or only old ones). It is drawn
/// neither as rows nor on the line of gone devices until it reads (then its rows) or the start ends (then
/// [`gone`]): a USB stick seen earlier showed its rows for those seconds and then folded into "Not connected"; it
/// now goes straight to the line (2026-11-09). Not while disconnected (DEC-119 keeps the last rows).
pub fn pending(model: &Model, series: &[&SeriesInfo]) -> bool {
    !series.is_empty() && series.iter().all(|s| model.awaiting_first_reading(s))
}

/// What the hover text says of one gone device: "no reading since the window connected", "no reading for 6 min
/// 14 s".
pub fn gone_detail(gone: Gone) -> String {
    match gone {
        Gone::Never => "no reading since the window connected".to_owned(),
        // A duration text does not depend on the number style.
        Gone::Stopped { age_us } => format!(
            "no reading for {}",
            FormatProfile::en_us().duration(age_us as f64 / 1e6)
        ),
    }
}

/// The accessible name of a card's line of gone devices: "Disks not connected".
pub fn gone_summary_name(domain: Domain) -> String {
    format!("{} {}", domain.title(), NOT_CONNECTED.to_lowercase())
}

/// The names of the gone devices in their order, each once: two drives of one model are "USB DISK 2.0 \u{d7}2".
pub fn gone_list(titles: &[String]) -> String {
    let mut names: Vec<(&str, usize)> = Vec::new();
    for title in titles {
        match names.iter_mut().find(|(n, _)| *n == title.as_str()) {
            Some((_, count)) => *count += 1,
            None => names.push((title.as_str(), 1)),
        }
    }
    names
        .iter()
        .map(|(n, count)| match count {
            1 => (*n).to_owned(),
            c => format!("{n} \u{d7}{c}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// One weak line for all gone devices of a card, in place of their blocks (LC-01, row 139): "Not connected: USB
/// DISK 2.0, Kingston DataTraveler Exodia"; its hover text gives each device's detail, then [`GONE_HOVER`]. A GPU or adapter
/// the inventory no longer lists is named by its last-known name, without the "(not present)" its label carries
/// elsewhere (LE-11, DEC-173): "Not connected: AMD Radeon 780M Graphics", else "Not connected: AMD GPU 1002:13C0".
fn gone_summary(ui: &mut egui::Ui, model: &Model, domain: Domain, gone: &[(Group<'_>, Gone)]) {
    if gone.is_empty() {
        return;
    }
    let devices = model.device_names();
    let titles: Vec<String> = gone
        .iter()
        .map(|(group, _)| {
            let entity = group.1.first().map_or("", |s| s.desc.key.entity.as_str());
            devices
                .gone_title(entity)
                .unwrap_or_else(|| entity_heading(model, domain, &group.0, entity).title)
        })
        .collect();
    let mut hover: Vec<String> = titles
        .iter()
        .zip(gone)
        .map(|(title, (_, g))| format!("{title}: {}", gone_detail(*g)))
        .collect();
    hover.push(String::new());
    hover.push(GONE_HOVER.to_owned());
    let hover = hover.join("\n");
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{NOT_CONNECTED}:")).weak())
            .on_hover_text(&hover);
        weak_value(ui, &gone_summary_name(domain), &gone_list(&titles)).on_hover_text(&hover);
    });
}

/// The rows of a card, one grid per entity under its name; consecutive entities with a single series (CCD and
/// DIMM temperatures, board temperatures and voltages) share one grid, each row named by its entity.
pub(super) fn domain_rows(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    domain: Domain,
) {
    domain_rows_where(ui, model, profile, domain, "all", |_| true);
}

/// The rows of `domain` whose series pass `keep`; `part` keeps the grid ids of two parts of one card apart.
pub(super) fn domain_rows_where(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    domain: Domain,
    part: &str,
    keep: impl Fn(&SeriesInfo) -> bool,
) {
    // The width before the tables: the line of gone devices wraps there (`within`).
    let width = ui.available_width();
    let groups: Vec<Group<'_>> = model
        .by_domain(domain)
        .into_iter()
        .map(|(e, series)| {
            (
                e,
                // BC-286: an unnamed Super I/O input that read only 0 is unconnected, not a reading.
                // PA-02: the rows of a source absent for an expected reason are left to its absence line.
                series
                    .into_iter()
                    .filter(|s| keep(s) && !model.is_unconnected(s))
                    .filter(|s| !left_to_line(model, s))
                    .collect::<Vec<_>>(),
            )
        })
        .filter(|(_, series)| !series.is_empty())
        .collect();
    // LC-01 (BC-2000, row 139): the drives, adapters or GPUs whose readings stopped or never came while their
    // sources read the others (unplugged, without media, virtual) share one weak line instead of blocks of warnings;
    // one entity key at a time, as two drives of one model share their label.
    let mut gone_groups: Vec<Group<'_>> = Vec::new();
    let mut kept: Vec<Group<'_>> = Vec::new();
    for (label, series) in groups {
        if !lists_devices(domain) {
            kept.push((label, series));
            continue;
        }
        let mut keys: Vec<&str> = Vec::new();
        for s in &series {
            if !keys.contains(&s.desc.key.entity.as_str()) {
                keys.push(s.desc.key.entity.as_str());
            }
        }
        let mut rest: Vec<&SeriesInfo> = Vec::new();
        for key in keys {
            let of_key: Vec<&SeriesInfo> = series
                .iter()
                .copied()
                .filter(|s| s.desc.key.entity.as_str() == key)
                .collect();
            if pending(model, &of_key) {
                continue;
            }
            if gone(model, &of_key).is_some() {
                gone_groups.push((label.clone(), of_key));
            } else {
                rest.extend(of_key);
            }
        }
        if !rest.is_empty() {
            kept.push((label, rest));
        }
    }
    // BC-2000: a series the service collects nothing for now (a metric an earlier build wrote) is not a row.
    let groups: Vec<Group<'_>> = kept
        .into_iter()
        .map(|(label, series)| {
            let series: Vec<&SeriesInfo> = series
                .into_iter()
                .filter(|s| !model.not_collected(s))
                .collect();
            (label, series)
        })
        .filter(|(_, series)| !series.is_empty())
        .collect();
    // UIR-21: drives and adapters without activity over the 15 minutes wait behind "n idle ... hidden".
    let (idle, active): (Vec<_>, Vec<_>) = groups
        .into_iter()
        .partition(|(_, series)| is_idle_entity(model, series));
    group_rows(ui, model, profile, domain, part, &active);
    let gone_blocks: Vec<(Group<'_>, Gone)> = blocks(model, domain, &gone_groups)
        .into_iter()
        .filter_map(|block| gone(model, &block.1).map(|g| (block, g)))
        .collect();
    // An empty scope would still take the item spacing.
    if !gone_blocks.is_empty() {
        within(ui, width, |ui| {
            gone_summary(ui, model, domain, &gone_blocks)
        });
    }
    if let Some(heading) = idle_heading(domain, idle.len()) {
        egui::CollapsingHeader::new(heading)
            .id_salt(("now-idle", domain.title(), part))
            .default_open(false)
            .show(ui, |ui| {
                group_rows(ui, model, profile, domain, &format!("{part}-idle"), &idle);
            });
    }
}

/// The metrics whose zero over the whole ring makes a drive or adapter idle (UIR-21).
pub const ACTIVITY: [&str; 7] = [
    "disk.busy",
    "disk.read.bytes",
    "disk.write.bytes",
    "disk.read.ops",
    "disk.write.ops",
    "net.rx",
    "net.tx",
];

/// Whether the series of one entity show no activity over the 15-minute ring: it has activity series, at least
/// one with a valid sample, and none above zero. A drive or adapter without activity series is never idle.
pub fn is_idle_entity(model: &Model, series: &[&SeriesInfo]) -> bool {
    let stats: Vec<Option<RingStats>> = series
        .iter()
        .filter(|s| ACTIVITY.contains(&s.metric()))
        .map(|s| model.ring_stats(s.id))
        .collect();
    stats.iter().any(Option::is_some) && stats.iter().flatten().all(|r| r.max <= 0.0)
}

/// The heading of the hidden idle entities of `domain`: "1 idle drive hidden", "2 idle adapters hidden"; `None`
/// without any.
pub fn idle_heading(domain: Domain, n: usize) -> Option<String> {
    let noun = match domain {
        Domain::Disk => "drive",
        Domain::Network => "adapter",
        _ => "device",
    };
    match n {
        0 => None,
        1 => Some(format!("1 idle {noun} hidden")),
        n => Some(format!("{n} idle {noun}s hidden")),
    }
}

/// The rows of `groups` (entities with their series): one grid per entity under its name; consecutive entities
/// with a single series share one grid, each row named by its entity. The GPU and storage cards (UIR-26) draw
/// each entity as a framed block with its own heading and column headings (BC-301), discrete GPUs first.
fn group_rows(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    domain: Domain,
    part: &str,
    groups: &[(String, Vec<&SeriesInfo>)],
) {
    let tables = has_ring_columns(domain);
    // BC-305: the 15-minute columns only while the tables fit their column with them (still in the hover text).
    let wide = widgets::WideForm::new(("perfy-now-wide-form", "rings", domain.title()));
    let ranges = tables && wide.fits(ui);
    // Name, value, [the 15-minute range: min - max, DEC-177 (3)], state.
    let columns = if ranges { 4 } else { 3 };
    // BC-600: one live-value width for all blocks of the card, so that their values end at one edge (LA-21).
    let shared = table_width(ui, profile, groups.iter().flat_map(|g| g.1.iter().copied()));
    // UIR-07 (BC-3074): the value cells of the card keep room for the age of a value that is not current, so that
    // "68.9 %, 21 s old" is not cut; the range cells keep the ordinary width.
    let room = table_age_room(ui, model, profile, shown_rows(model, groups));
    let min_col = min_col_width(tables, ranges);
    let grid = |id: egui::Id| {
        egui::Grid::new(id)
            .num_columns(columns)
            .min_col_width(min_col)
            .spacing(ROW_SPACING)
    };
    if tables {
        for group in &blocks(model, domain, groups) {
            let Some(first) = group.1.first() else {
                continue;
            };
            let entity = first.desc.key.entity.as_str();
            let id = egui::Id::unique(("now", domain.title(), part, entity));
            let offered = ui.available_width();
            let taken = entity_block(
                ui,
                model,
                profile,
                (domain, part, (ranges, shared, room)),
                group,
                grid(id),
            );
            if ranges {
                wide.measured(ui, offered, taken);
            }
        }
        return;
    }
    let mut i = 0;
    while let Some(group) = groups.get(i) {
        let id = egui::Id::unique(("now", domain.title(), part, group.0.as_str(), i));
        // A table names its entity in its heading row (UIR-26), the other grids above it; not when the name
        // repeats the card's title (LUI-50: "Memory" under "Memory").
        if !single(domain, group)
            && (group.1.len() > 1 || domain != Domain::Process)
            && group.0 != domain.title()
            && let Some(first) = group.1.first()
        {
            // LUI-25: a network adapter by its name from the inventory; its position in the hover text.
            let entity = first.desc.key.entity.as_str();
            let heading = entity_heading(model, domain, &group.0, entity);
            let label = ui.label(RichText::new(&heading.title).weak());
            if let Some(hover) = &heading.hover {
                label.on_hover_text(hover);
            }
        }
        let mut n = 0;
        grid(id).show(ui, |ui| {
            n = entity_rows(
                ui,
                model,
                profile,
                domain,
                groups.get(i..).unwrap_or_default(),
                (ranges, shared, room),
            );
            // LUI-19: the single-series entities after an entity (the DIMM temperatures after the memory's rows)
            // share its grid, so that their values line up with its values.
            if !single(domain, group) && groups.get(i + n).is_some_and(|g| single(domain, g)) {
                n += entity_rows(
                    ui,
                    model,
                    profile,
                    domain,
                    groups.get(i + n..).unwrap_or_default(),
                    (ranges, shared, room),
                );
            }
        });
        i += n.max(1);
    }
}

/// The label of a single-series entity's row: a DIMM temperature by its slot ([`dimm_slot`]), a board input
/// without the "Board " prefix, else the entity's label.
fn single_label(model: &Model, info: &SeriesInfo) -> String {
    if let Some(slot) = spd_address(info).and_then(|a| dimm_slot(model, a)) {
        return format!("{slot} temperature");
    }
    info.entity_label
        .strip_prefix("Board ")
        .unwrap_or(&info.entity_label)
        .to_owned()
}

/// The SMBus address of a DDR5 SPD hub's series (`chip/spd5118-51` → 0x51).
fn spd_address(info: &SeriesInfo) -> Option<u8> {
    let name = info.desc.key.entity.as_str().strip_prefix("chip/")?;
    let name = perfy_model::identity::unescape_part(name)?;
    u8::from_str_radix(name.strip_prefix("spd5118-")?, 16).ok()
}

/// The slot of the DDR5 module whose SPD hub answers at SMBus `address` (LUI-19): hubs answer at 0x50 plus the
/// slot's index in the board's slot order, the order of the inventory's `memory.slot.N` (DIMMA1, DIMMA2, DIMMB1,
/// DIMMB2 on AM5); "DIMM A2" from the locator `DIMMA2`. `None` without an inventory, or when that slot is not
/// listed as populated (then the order does not match and the address stays).
pub fn dimm_slot(model: &Model, address: u8) -> Option<String> {
    let index = address.checked_sub(0x50)?;
    let snapshot = model.inventory.as_ref()?.as_ref()?;
    let item = |field: &str| {
        let key = format!("memory.slot.{index}.{field}");
        snapshot
            .items
            .iter()
            .find(|i| i.key.as_str() == key)
            .map(|i| i.value.as_str())
    };
    if item("populated")? != "yes" {
        return None;
    }
    let locator = item("locator")?.trim();
    Some(match locator.strip_prefix("DIMM") {
        Some(rest) if !rest.is_empty() => format!("DIMM {}", rest.trim()),
        _ => locator.to_owned(),
    })
}

/// The label of an SSD's active time on the disk card (DEC-182): the share of time with a request outstanding, which
/// on an NVMe or SATA SSD is no saturation.
pub const REQUESTS_OUTSTANDING: &str = "Requests outstanding";

/// The accessible name and label of the active time (`disk.busy`) of a drive the inventory lists as an NVMe or SATA
/// SSD: "<drive>: Requests outstanding" (DEC-182); `None` for any other row, a hard disk and a drive of unknown
/// class, which keep "Active time".
fn outstanding_label(model: &Model, info: &SeriesInfo) -> Option<(String, String)> {
    (info.metric() == "disk.busy" && model.is_solid_state_disk(info.desc.key.entity.as_str())).then(
        || {
            (
                format!("{}: {REQUESTS_OUTSTANDING}", info.entity_label),
                REQUESTS_OUTSTANDING.to_owned(),
            )
        },
    )
}

/// Whether `group` is an entity with a single series, which shares its grid with the next such entities.
fn single(domain: Domain, group: &(String, Vec<&SeriesInfo>)) -> bool {
    group.1.len() == 1 && domain != Domain::Process
}

/// The rows of the first entity of `groups`, or of the run of single-series entities it starts, inside a grid;
/// returns how many entities they cover.
fn entity_rows(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    domain: Domain,
    groups: &[(String, Vec<&SeriesInfo>)],
    (ranges, shared, room): (bool, f32, f32),
) -> usize {
    let Some(head) = groups.first() else {
        return 0;
    };
    if single(domain, head) {
        let run: Vec<&SeriesInfo> = groups
            .iter()
            .take_while(|g| single(domain, g))
            .filter_map(|g| g.1.first().copied())
            .collect();
        let width = rows_width(ui, profile, domain, run.iter().copied(), shared);
        for info in &run {
            let label = single_label(model, info);
            let name = info.caption();
            let place = Place {
                name: &name,
                label: &label,
                ranges,
                sources: None,
                width,
                value: width + room,
            };
            row(ui, model, profile, info, &place, None);
            ui.end_row();
        }
        return run.len();
    }
    let series = &head.1;
    let width = rows_width(ui, profile, domain, series.iter().copied(), shared);
    // UIR-21: one row per quantity; the other sources are in its hover text.
    let resolved = sources::resolve(model, series);
    for info in series {
        // A limit shown with its value is not a row of its own.
        let is_shown_limit = LIMITS
            .iter()
            .any(|(v, l)| *l == info.metric() && series.iter().any(|s| s.metric() == *v));
        let other_source = resolved
            .iter()
            .any(|r| r.others.iter().any(|o| o.id == info.id));
        if is_shown_limit || other_source {
            continue;
        }
        let quantity = resolved.iter().find(|r| r.shown.id == info.id);
        let (name, label) = outstanding_label(model, info).unwrap_or_else(|| {
            quantity.map_or_else(
                || (info.caption(), info.metric_label.clone()),
                |r| (r.name(), r.label()),
            )
        });
        let limit = limit_of(model, series, info, &name);
        let place = Place {
            name: &name,
            label: &label,
            ranges,
            sources: quantity,
            width,
            value: width + room,
        };
        row(ui, model, profile, info, &place, limit);
        ui.end_row();
    }
    1
}

/// The share of `limit` that `value` takes, as `43 %`; `None` without a positive limit.
pub fn share_text(profile: &FormatProfile, value: f64, limit: f64) -> Option<String> {
    (limit > 0.0 && value.is_finite())
        .then(|| with_unit(&profile.number(value / limit * 100.0, 0), "%"))
}

/// The accessible name of the share of a value's limit: `Memory: Used: share`.
pub fn share_name(caption: &str) -> String {
    format!("{caption}: share")
}

/// Whether the headroom bar of `info` takes the warning and error colours (DEC-134, Y-10): memory in use and the
/// commit charge only, where the user can act. The CPU limits and VRAM are neutral.
pub fn levelled_headroom(info: &SeriesInfo) -> bool {
    matches!(info.metric(), "mem.used" | "mem.commit")
}

/// Width of a headroom bar in the cards, in points.
pub const BAR_WIDTH: f32 = 60.0;

/// The headroom of a value against its limit (UIR-22): a 4-point bar ([`widgets::bar`], neutral below 80 %, warning
/// from 80 %, error from 95 %) and the share as text, a node named `<name>: share`; nothing without a positive
/// limit.
pub(super) fn headroom(
    ui: &mut egui::Ui,
    profile: &FormatProfile,
    name: &str,
    (value, limit): (f64, f64),
    coloured: bool,
) {
    let Some(share) = share_text(profile, value, limit) else {
        return;
    };
    ui.vertical(|ui| {
        // The bar sits on the middle of the text line.
        ui.add_space((ui.text_style_height(&egui::TextStyle::Body) - widgets::BAR_HEIGHT) / 2.0);
        if coloured {
            widgets::bar(ui, value / limit, BAR_WIDTH);
        } else {
            widgets::neutral_bar(ui, value / limit, BAR_WIDTH);
        }
    });
    let width = share_width(ui, profile);
    widgets::live::cell(ui, width, |ui| {
        widgets::named_value(ui, &share_name(name), &share, false)
    });
}

/// The live-value width of a share of a limit (BC-600): "99 %"; "100 %" extends into the gap, as any value one
/// character wider than the ordinary ones.
pub(super) fn share_width(ui: &egui::Ui, profile: &FormatProfile) -> f32 {
    let share = share_text(profile, 0.99, 1.0).unwrap_or_default();
    widgets::live::texts_width(ui, [share])
}

/// The live-value width of the value of `info` (BC-600): the widest ordinary text of its unit, and, for the series
/// that have one, the longer replacement text a row can show instead ("no fan detected", "... or more").
pub(super) fn value_width(ui: &egui::Ui, profile: &FormatProfile, info: &SeriesInfo) -> f32 {
    let mut width = widgets::live::unit_width(ui, profile, info.desc.unit, info.metric());
    if is_fan(info) {
        width = width.max(widgets::live::texts_width(ui, [NO_FAN]));
    }
    if info.metric() == "mem.standby.lifetime" {
        let ceiling = profile.quantity(info.desc.unit, info.metric(), STANDBY_CEILING_S);
        width = width.max(widgets::live::texts_width(
            ui,
            [format!("{ceiling} or more")],
        ));
    }
    width
}

/// The value of a named fan header that read 0 rpm for a minute or more (BC-286).
pub const NO_FAN: &str = "no fan detected";

/// The hover line of [`NO_FAN`].
pub const NO_FAN_HOVER: &str =
    "0 rpm for a minute or more: no fan on this header, or a fan its curve keeps stopped";

/// The hover text of the duty of a header with no fan detected (LB-18).
pub const NO_FAN_DUTY_HOVER: &str =
    "No fan is detected on this header: the duty is the output of the board, not a fan's";

/// The hover line of a per-interval amount (BC-332).
pub const AMOUNT_HOVER: &str = "The amount of the last interval, not a running total";

/// Whether `info` is an amount per tick (`SeriesKind::Delta`: bytes written, throttling time, errors).
pub fn is_amount(info: &SeriesInfo) -> bool {
    info.desc.kind == perfy_model::identity::SeriesKind::Delta
}

/// The shown label of a row (BC-332): an amount per tick names its interval ("Written in the last 30 s"), so that
/// it does not read as a lifetime total; other labels unchanged.
pub fn amount_label(model: &Model, info: &SeriesInfo, label: &str) -> String {
    if !is_amount(info) {
        return label.to_owned();
    }
    match model.live.get(&info.id).and_then(|l| l.period_us) {
        Some(p) => format!("{label} in {}", last_interval(p)),
        None => format!("{label} in the last interval"),
    }
}

/// "the last 30 s" for a period in µs; "the last second" for one second (PA-21: "the last 1 s").
pub fn last_interval(period_us: i64) -> String {
    if period_us == 1_000_000 {
        return "the last second".to_owned();
    }
    // A duration text does not depend on the number style.
    format!(
        "the last {}",
        FormatProfile::en_us().duration(period_us as f64 / 1e6)
    )
}

/// The series of `groups` that have a row of their own ([`entity_rows`]): not a limit shown with its value, not
/// another source of a quantity a row shows (UIR-21).
fn shown_rows<'a>(model: &Model, groups: &[Group<'a>]) -> Vec<&'a SeriesInfo> {
    let mut out = Vec::new();
    for (_, series) in groups {
        let resolved = sources::resolve(model, series);
        out.extend(series.iter().copied().filter(|info| {
            let is_shown_limit = LIMITS
                .iter()
                .any(|(v, l)| *l == info.metric() && series.iter().any(|s| s.metric() == *v));
            let other_source = resolved
                .iter()
                .any(|r| r.others.iter().any(|o| o.id == info.id));
            !is_shown_limit && !other_source
        }));
    }
    out
}

/// Where a row shows its series: its accessible name and label (a quantity's own when several sources measure
/// it, UIR-21), whether its table has the 15-minute columns, and the other sources of its quantity.
struct Place<'a> {
    name: &'a str,
    label: &'a str,
    ranges: bool,
    sources: Option<&'a sources::Resolved<'a>>,
    /// The live-value width of the table's value columns (BC-600): the widest of its rows, so that the values of
    /// different units end at one edge. The range and limit cells take it.
    width: f32,
    /// The width of the value cells: [`Place::width`] and the room for the age of a value that is not current
    /// (UIR-07, BC-3074, [`age_room`]).
    value: f32,
}

/// The live-value width of the value columns of a table of `infos` (BC-600).
fn table_width<'a>(
    ui: &egui::Ui,
    profile: &FormatProfile,
    infos: impl IntoIterator<Item = &'a SeriesInfo>,
) -> f32 {
    infos
        .into_iter()
        .map(|i| value_width(ui, profile, i))
        .fold(0.0, f32::max)
}

/// The live-value width of the rows of a block of `domain` (BC-600): the widest of the values and of the card's
/// other blocks (`shared`), and, in the GPU and storage tables, of the headings Value, Min and Max over them
/// (CPU-UI-1), so that a heading and its values end at one edge.
fn rows_width<'a>(
    ui: &egui::Ui,
    profile: &FormatProfile,
    domain: Domain,
    infos: impl IntoIterator<Item = &'a SeriesInfo>,
    shared: f32,
) -> f32 {
    let headings = if has_ring_columns(domain) {
        widgets::live::texts_width(ui, [VALUE_COLUMN, RING_HEADINGS[0], RING_HEADINGS[1]])
    } else {
        0.0
    };
    table_width(ui, profile, infos).max(shared).max(headings)
}

fn row(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    info: &SeriesInfo,
    place: &Place,
    limit: Option<Limit>,
) {
    let name = place.name;
    let label = ui.label(amount_label(model, info, place.label));
    note_width(ui, info.domain, 0, label.rect.width());
    // BC-302: a value undefined without activity (a latency without operations) is a dash, not an old value.
    let idle = idle_reason(model, info).is_some();
    let last = model.last_value(info.id).filter(|_| !idle);
    // Item 434: a program that holds GPU memory is named by its image ("ollama.exe"), else "process 2328".
    let user = gpu_user(info, last);
    let value = last.map_or_else(
        || "\u{2013}".to_owned(),
        |v| {
            if let Some(pid) = user {
                return model.gpu_users.label(pid);
            }
            let q = profile.quantity(info.desc.unit, info.metric(), v);
            // LA-20: the counter's ceiling is a lower bound, not a measurement.
            if at_standby_ceiling(info, v) {
                format!("{q} or more")
            } else {
                q
            }
        },
    );
    // UIR-24: a value with a total reads "used / total (share)", each part its own node.
    let value_cell = ui.horizontal(|ui| {
        // BC-286: a named fan header at 0 rpm for a minute or more has no fan; the reading is in the hover text.
        let empty_fan = model.is_empty_fan_header(info);
        let (value, demoted) = if empty_fan {
            (NO_FAN.to_owned(), true)
        } else if idle {
            (value, !model.is_connected())
        } else {
            demote(model, profile, info, value)
        };
        // LUI-26: a count whose growth means a fault is in the warning colour while it grows.
        let growing = lifetime_count(info).is_some_and(|fault| fault)
            && count_growth(model, info).is_some_and(|g| g > 0.0);
        let response = widgets::live::cell(ui, place.value, |ui| {
            if demoted {
                weak_value(ui, name, &value)
            } else if growing {
                warn_value(ui, name, &value)
            } else if let Some(tone) = health_tone(model, info) {
                coloured_value(ui, name, &value, tone.colour(ui))
            } else {
                widgets::named_value(ui, name, &value, true)
            }
        });
        // UIR-26: the 15-minute statistics in the hover text, after the other sources (UIR-21); computed only
        // while hovered.
        response.on_hover_ui(|ui| {
            let ring = ring_text(model, profile, info).unwrap_or_else(|| no_ring(model, profile));
            let mut lines = vec![source_text(model, info)];
            lines.extend(implausible_hover(model, profile, info));
            if let Some(line) = board_input_line(info) {
                lines.push(line);
            }
            if let Some(line) = count_line(model, profile, info) {
                lines.push(line);
            }
            if let Some(address) = spd_address(info) {
                lines.push(format!(
                    "SPD hub at SMBus address 0x{address:02X}; the slot follows the board's slot order"
                ));
            }
            if empty_fan {
                lines.push(NO_FAN_HOVER.to_owned());
            }
            if last.is_some_and(|v| at_standby_ceiling(info, v)) {
                lines.push(STANDBY_CEILING_HOVER.to_owned());
            }
            if is_amount(info) {
                lines.push(AMOUNT_HOVER.to_owned());
            }
            if let Some(pid) = user {
                lines.extend(gpu_user_hover(model, pid));
            }
            if let Some(r) = place.sources {
                lines.push(sources::hover_text(model, profile, r));
            }
            // A program has no 15-minute range (item 434): nothing to tell about it.
            if user.is_none() {
                lines.push(ring);
            }
            ui.label(lines.join("\n"));
        });
        if let Some(l) = &limit {
            ui.label("/");
            let text = profile.quantity(info.desc.unit, info.metric(), l.value);
            widgets::live::cell(ui, place.width, |ui| {
                widgets::named_value(ui, &l.name, &text, false)
            });
            if let Some(v) = last {
                // BC-305: the narrow form of a GPU or storage table keeps the share without its bar.
                if place.ranges || !has_ring_columns(info.domain) {
                    headroom(
                        ui,
                        profile,
                        name,
                        (v, l.value),
                        levelled_headroom(info),
                    );
                } else if let Some(share) = share_text(profile, v, l.value) {
                    let width = share_width(ui, profile);
                    widgets::live::cell(ui, width, |ui| {
                        widgets::named_value(ui, &share_name(name), &share, false)
                    });
                }
            }
        }
    });
    note_width(ui, info.domain, 1, value_cell.response.rect.width());
    // UIR-D5: no sparkline in detail rows; tables show the 15-minute minimum and maximum instead. A lifetime count
    // has no range (LUI-53: "Unsafe shutdowns 40 40 40"); its change is in the hover text.
    // A row of names or IDs has no range either (item 434: "process 2328 – – –" read as a range of programs).
    if place.ranges {
        if lifetime_count(info).is_some() || crate::ui::format::is_identifier(info.metric()) {
            widgets::empty_cell(ui);
        } else {
            ring_cells(ui, model, profile, (info, place.width), name);
        }
    }
    // The state is the last column; a table with the 15-minute columns falls back to its narrow form instead.
    state_cell(ui, model, info, name, !place.ranges);
}

/// The period of Now's 15-minute statistics, with a no-break space (BC-225), as the tiles and the cards write it.
pub const RING_SPAN: &str = "15\u{a0}min";

/// The span Now's 15-minute statistics cover in this window (LD-03, BC-2301): [`RING_SPAN`] once its rings hold
/// the 15 minutes, else "since 08:05:12", the oldest second the window received (a window just opened holds the
/// minutes the service replayed, about 10 on this machine).
pub fn ring_span(model: &Model, profile: &FormatProfile) -> String {
    model.ring_start().map_or_else(
        || RING_SPAN.to_owned(),
        |t| format!("since {}", profile.time(t)),
    )
}

/// [`ring_span`] at the start of a line: "15 min: min ...", "Since 08:05:12: min ...".
pub fn ring_span_start(model: &Model, profile: &FormatProfile) -> String {
    model.ring_start().map_or_else(
        || RING_SPAN.to_owned(),
        |t| format!("Since {}", profile.time(t)),
    )
}

/// [`ring_span`] in a sentence: "in the last 15 minutes", "since 08:05:12".
pub fn ring_span_words(model: &Model, profile: &FormatProfile) -> String {
    model.ring_start().map_or_else(
        || "in the last 15 minutes".to_owned(),
        |t| format!("since {}", profile.time(t)),
    )
}

/// [`ring_span`] as a short column heading, no wider than [`RING_SPAN`]: "15 min", else the whole minutes the rings
/// cover ("10 min", at least "1 min"); the hover text gives the time they start at.
pub fn ring_span_heading(model: &Model) -> String {
    match (model.ring_start(), model.latest_tick) {
        (Some(start), Some(latest)) => format!(
            "{}\u{a0}min",
            (latest.micros_since(start) / 60_000_000).clamp(1, 14)
        ),
        _ => RING_SPAN.to_owned(),
    }
}

/// The hover text of a value without valid samples in its ring: "15 min: no valid sample".
pub fn no_ring(model: &Model, profile: &FormatProfile) -> String {
    format!("{}: no valid sample", ring_span_start(model, profile))
}

/// The names of the 15-minute columns (UIR-26), the suffix of their cells' accessible names (LUI-52: "15 min min"
/// read awkwardly).
pub const RING_COLUMNS: [&str; 2] = ["Min (15 min)", "Max (15 min)"];

/// The visible headings of the 15-minute columns, as short as the values under them so that the tables keep
/// their width; the period is in their hover text ([`RING_HOVERS`]).
pub const RING_HEADINGS: [&str; 2] = ["Min", "Max"];

/// The hover texts of [`RING_HEADINGS`], over the whole 15 minutes.
pub const RING_HOVERS: [&str; 2] = [
    "The lowest value of the last 15 minutes",
    "The highest value of the last 15 minutes",
];

/// The hover text of [`RING_HEADINGS`] `i` in this window (LD-03): [`RING_HOVERS`], or "The lowest value since
/// 08:05:12" while the rings cover less than 15 minutes ([`ring_span_words`]); `None` for another `i`.
pub fn ring_hover(model: &Model, profile: &FormatProfile, i: usize) -> Option<String> {
    let base = RING_HOVERS.get(i)?;
    Some(model.ring_start().map_or_else(
        || (*base).to_owned(),
        |t| {
            base.replace(
                "of the last 15 minutes",
                &format!("since {}", profile.time(t)),
            )
        },
    ))
}

/// Draws the 15-minute heading `i` (0: minimum, 1: maximum) with its hover text; `what` names the value
/// ("effective clock") when the column is about one value.
///
/// CPU-UI-1: the heading is right-aligned in a cell of `width` points, the width of the value cells under it.
pub(super) fn ring_heading_cell(
    ui: &mut egui::Ui,
    (model, profile): (&Model, &FormatProfile),
    i: usize,
    what: Option<&str>,
    width: f32,
) {
    let (Some(heading), Some(base)) = (RING_HEADINGS.get(i), ring_hover(model, profile, i)) else {
        return;
    };
    let hover = match what {
        Some(w) => base.replace("value", w),
        None => base,
    };
    widgets::live::head(ui, heading, width).on_hover_text(hover);
}

/// Whether the rows of `domain` form a table with the 15-minute minimum and maximum as columns (UIR-26: the GPU
/// and storage tables; elsewhere these values are in the hover text).
pub fn has_ring_columns(domain: Domain) -> bool {
    matches!(domain, Domain::Gpu | Domain::Disk)
}

/// The accessible names of the 15-minute minimum and maximum of a value: `<caption>: Min (15 min)`.
pub fn ring_names(caption: &str) -> [String; 2] {
    RING_COLUMNS.map(|c| format!("{caption}: {c}"))
}

/// The 15-minute statistics of `info` in words (UIR-26): "15 min: min 52.0 %, max 74.0 %, mean 61.0 %", "Since
/// 08:05:12: ..." while the window holds less ([`ring_span_start`], LD-03); `None` without a valid sample or for a
/// state series (Game Mode, vsync, ...) or a process id, which have no range.
pub fn ring_text(model: &Model, profile: &FormatProfile, info: &SeriesInfo) -> Option<String> {
    let stats = model.ring_stats(info.id)?;
    stats_text(&ring_span_start(model, profile), profile, info, &stats)
}

/// [`ring_text`] of given statistics over `span` ([`ring_span_start`]).
pub fn stats_text(
    span: &str,
    profile: &FormatProfile,
    info: &SeriesInfo,
    stats: &RingStats,
) -> Option<String> {
    if !crate::ui::format::has_range(info.metric(), stats.min) {
        return None;
    }
    let q = |v: f64| profile.quantity(info.desc.unit, info.metric(), v);
    Some(format!(
        "{span}: min {}, max {}, mean {}",
        q(stats.min),
        q(stats.max),
        q(stats.mean)
    ))
}

/// The width of the 15-minute range cell for value cells of `width` points: both values and the dash between.
pub fn range_width(width: f32) -> f32 {
    2.0 * width + RANGE_DASH + 2.0 * RANGE_GAP
}

/// The 15-minute minimum and maximum of `info`, shown on the row `name`, in one cell in the weak colour (DEC-177
/// (3)): "67.0 % \u{2013} 75.0 %", each value its own named node; dashes without a valid sample.
fn ring_cells(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    (info, width): (&SeriesInfo, f32),
    name: &str,
) {
    let stats = model.ring_stats(info.id);
    let [min_name, max_name] = ring_names(name);
    // A state's code (P2, a mask of clock reasons) and a process id (LV-09) have no minimum or maximum (as in
    // [`stats_text`]).
    let text = |v: Option<f64>| {
        v.filter(|v| crate::ui::format::has_range(info.metric(), *v))
            .map_or_else(
                || "\u{2013}".to_owned(),
                |v| profile.quantity(info.desc.unit, info.metric(), v),
            )
    };
    // Item 433: while the latest reading is implausible, the range of the valid readings before it would read as
    // the range the value lies in (0.0 % - 100.0 % beside "163.9 %"): dashes, and the hover text says why, in the
    // words of the value's cell.
    let implausible = implausible_hover(model, profile, info).map(|line| {
        format!(
            "{line}\nThe range counts valid readings only: it is not shown while the latest reading is implausible"
        )
    });
    let (min, max) = if implausible.is_some() {
        ("\u{2013}".to_owned(), "\u{2013}".to_owned())
    } else {
        (text(stats.map(|s| s.min)), text(stats.map(|s| s.max)))
    };
    let weak = ui.visuals().weak_text_color();
    // Each value in a cell of its own width, right-aligned, so that neither moves when the other's text changes
    // (BC-766).
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = RANGE_GAP;
        widgets::live::cell(ui, width, |ui| {
            widgets::named_value_coloured(ui, &min_name, &min, weak)
        });
        widgets::live::cell(ui, RANGE_DASH, |ui| {
            ui.label(RichText::new("\u{2013}").color(weak))
        });
        widgets::live::cell(ui, width, |ui| {
            widgets::named_value_coloured(ui, &max_name, &max, weak)
        });
    });
    if let Some(hover) = implausible {
        row.response.on_hover_text(hover);
    }
}

/// The width of the dash's cell between the minimum and the maximum, in points.
const RANGE_DASH: f32 = 12.0;

/// The space on each side of the dash's cell, in points.
const RANGE_GAP: f32 = 4.0;

/// The heading row of a table with the 15-minute columns: the entity's name (or a blank) above the names, a blank
/// above the values, then the two headings.
fn ring_heading(
    ui: &mut egui::Ui,
    cx: (&Model, &FormatProfile),
    ranges: bool,
    domain: Domain,
    (width, value_width): (f32, f32),
) {
    // LA-21: the name and value columns as wide as the card's widest of the previous frame, so that the blocks of
    // one card line up.
    let [name, value] = shared_widths(ui, domain);
    ui.allocate_exact_size(egui::vec2(name, 0.0), egui::Sense::hover());
    ui.horizontal(|ui| {
        ui.set_min_width(value);
        // CPU-UI-1: "Value" ends at the edge of the first value cell of the rows, the min and max at theirs.
        widgets::live::head(ui, VALUE_COLUMN, value_width);
    });
    if ranges {
        let (model, profile) = cx;
        widgets::live::head(ui, &ring_span(model, profile), range_width(width))
            .on_hover_text(range_hover(model, profile));
    }
    ui.end_row();
}

/// The hover text of the 15-minute range heading: "The lowest and highest values of the last 15 minutes", or
/// "... since 08:05:12" while the rings cover less (LD-03).
pub fn range_hover(model: &Model, profile: &FormatProfile) -> String {
    let base = "The lowest and highest values of the last 15 minutes";
    model.ring_start().map_or_else(
        || base.to_owned(),
        |t| {
            base.replace(
                "of the last 15 minutes",
                &format!("since {}", profile.time(t)),
            )
        },
    )
}

/// The widest name and value cells of a card's entity blocks (LA-21): those of the frame being drawn, and those of
/// the previous frame, which the blocks' heading rows reserve so that every block's columns start at one place.
#[derive(Debug, Clone, Copy, Default)]
struct SharedColumns {
    frame: u64,
    current: [f32; 2],
    previous: [f32; 2],
}

fn shared_columns_id(domain: Domain) -> egui::Id {
    egui::Id::unique(("now-shared-columns", domain.title()))
}

/// The widths of the name and value columns of `domain`'s blocks in the last complete frame; 0 before one.
fn shared_widths(ui: &egui::Ui, domain: Domain) -> [f32; 2] {
    let frame = ui.ctx().cumulative_frame_nr();
    ui.ctx()
        .data(|d| d.get_temp::<SharedColumns>(shared_columns_id(domain)))
        .map_or([0.0; 2], |s| {
            if s.frame == frame {
                s.previous
            } else {
                s.current
            }
        })
}

/// Records a cell `width` points wide in column `column` (0: name, 1: value) of a GPU or storage block.
fn note_width(ui: &egui::Ui, domain: Domain, column: usize, width: f32) {
    if !has_ring_columns(domain) {
        return;
    }
    let frame = ui.ctx().cumulative_frame_nr();
    ui.ctx().data_mut(|d| {
        let s = d.get_temp_mut_or_default::<SharedColumns>(shared_columns_id(domain));
        if s.frame != frame {
            s.previous = s.current;
            s.current = [0.0; 2];
            s.frame = frame;
        }
        if let Some(current) = s.current.get_mut(column) {
            *current = current.max(width);
        }
    });
}

/// The narrowest a column of a card's grid is drawn. The narrow form of a GPU or storage table (BC-305) gives its
/// columns no minimum: the state column is empty while every value is fresh, and 40 points of it ran the table
/// past a 640-point window (the window's minimum).
fn min_col_width(tables: bool, ranges: bool) -> f32 {
    if tables && !ranges { 0.0 } else { 40.0 }
}

/// The heading of the value column of an entity block (BC-301).
pub const VALUE_COLUMN: &str = "Value";

/// The heading of an entity block of the GPU and storage cards (UIR-23, BC-301).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityHeading {
    /// The GPU's model name from the inventory (`gpu.N.name`), the drive's model; else the entity label.
    pub title: String,
    /// "discrete" or "integrated" for a GPU (`gpu.N.kind`), the medium for a drive ("HDD", "SSD", "NVMe SSD").
    pub tag: Option<String>,
    /// The heading's hover text: the GPU's PCI id, the network adapter's position.
    pub hover: Option<String>,
}

impl EntityHeading {
    /// The accessible name of the block: "AMD Radeon RX 9070 (discrete)".
    pub fn name(&self) -> String {
        match &self.tag {
            Some(t) => format!("{} ({t})", self.title),
            None => self.title.clone(),
        }
    }
}

/// The medium of a drive class of the inventory (`disk.N.class`).
fn medium(class: &str) -> Option<&'static str> {
    match class {
        "hdd" => Some("HDD"),
        "ssd" => Some("SSD"),
        "nvme" => Some("NVMe SSD"),
        _ => None,
    }
}

/// The heading of the entity `entity` (label `label`) of `domain`'s block, from the inventory where it has the
/// entity: a GPU by its name and kind joined on its PCI id, a drive by its model and class.
pub fn entity_heading(model: &Model, domain: Domain, label: &str, entity: &str) -> EntityHeading {
    match domain {
        Domain::Gpu => {
            let pci = super::strip::pci_id(entity);
            let item = |field: &str| {
                pci.as_deref()
                    .and_then(|p| super::strip::gpu_item(model, p, field))
            };
            EntityHeading {
                title: item("name").map_or_else(|| label.to_owned(), str::to_owned),
                tag: item("kind")
                    .filter(|k| ["discrete", "integrated"].contains(k))
                    .map(str::to_owned),
                hover: pci.map(|p| format!("PCI id {p}")),
            }
        }
        Domain::Disk => EntityHeading {
            title: label.to_owned(),
            tag: super::strip::disk_item(model, label, "class")
                .and_then(medium)
                .map(str::to_owned),
            hover: None,
        },
        Domain::Network => match net_alias(model, entity) {
            Some(alias) => EntityHeading {
                title: alias.to_owned(),
                tag: None,
                hover: Some(label.to_owned()),
            },
            None => EntityHeading {
                title: label.to_owned(),
                tag: None,
                hover: None,
            },
        },
        _ => EntityHeading {
            title: label.to_owned(),
            tag: None,
            hover: None,
        },
    }
}

/// The name the user gave the network interface `entity` (`net/{guid}`), from the inventory (`net.N.alias`,
/// joined on `net.N.entity`): "Wi-Fi", "Ethernet 2" (LUI-25); `None` without one.
pub fn net_alias<'a>(model: &'a Model, entity: &str) -> Option<&'a str> {
    let snapshot = model.inventory.as_ref()?.as_ref()?;
    let index = snapshot.items.iter().find_map(|i| {
        let rest = i.key.as_str().strip_prefix("net.")?;
        let (n, field) = rest.split_once('.')?;
        (field == "entity" && i.value.eq_ignore_ascii_case(entity)).then_some(n)
    })?;
    let key = format!("net.{index}.alias");
    snapshot
        .items
        .iter()
        .find(|i| i.key.as_str() == key)
        .map(|i| i.value.trim())
        .filter(|a| !a.is_empty())
}

/// The blocks of the GPU and storage cards: one per entity key (two drives of one model share their label), in
/// the card's order, discrete GPUs before the others.
fn blocks<'a>(
    model: &Model,
    domain: Domain,
    groups: &[(String, Vec<&'a SeriesInfo>)],
) -> Vec<(String, Vec<&'a SeriesInfo>)> {
    let mut out: Vec<(String, Vec<&'a SeriesInfo>)> = Vec::new();
    for (label, series) in groups {
        let mut keys: Vec<&str> = Vec::new();
        for s in series {
            if !keys.contains(&s.desc.key.entity.as_str()) {
                keys.push(s.desc.key.entity.as_str());
            }
        }
        for key in keys {
            let of_key: Vec<&SeriesInfo> = series
                .iter()
                .copied()
                .filter(|s| s.desc.key.entity.as_str() == key)
                .collect();
            out.push((label.clone(), of_key));
        }
    }
    if domain == Domain::Gpu {
        // A stable sort: discrete GPUs first, the others in the card's order.
        out.sort_by_key(|(label, series)| {
            let entity = series.first().map_or("", |s| s.desc.key.entity.as_str());
            entity_heading(model, domain, label, entity).tag.as_deref() != Some("discrete")
        });
    }
    if domain == Domain::Disk {
        // LUI-51: the system drive first, then by drive letter (a stable sort: without the inventory's letters, the
        // card's order).
        let devices = model.device_names();
        out.sort_by_cached_key(|(_, series)| {
            devices.disk_rank(series.first().map_or("", |s| s.desc.key.entity.as_str()))
        });
    }
    out
}

/// An entity's label with its series, as `Model::by_domain` gives them.
type Group<'a> = (String, Vec<&'a SeriesInfo>);

/// The heading of a GPU's collapsed engine loads and shared memory (LUI-28).
pub const GPU_DETAILS: &str = "Engine loads and shared memory";

/// The order of a GPU's rows (LUI-28): load, temperatures, power, clocks, VRAM, fan, voltage, memory controller
/// load; a metric not listed comes after them in catalogue order.
pub const GPU_ORDER: [&str; 15] = [
    "gpu.util",
    "gpu.temp",
    "gpu.temp.hotspot",
    "gpu.temp.memory",
    "gpu.power.board",
    "gpu.clock",
    "gpu.clock.memory",
    "gpu.vram.used",
    "gpu.vram.dedicated",
    "gpu.fan.speed",
    "gpu.fan.duty",
    "gpu.voltage",
    "gpu.util.memory",
    // NVIDIA (NVML): the performance state and why the clocks are held back.
    "gpu.pstate",
    "gpu.clock.reasons",
];

/// The rows of a GPU that are collapsed under [`GPU_DETAILS`]: the per-engine loads, shared memory and, for an NVIDIA
/// GPU, the PCIe link.
pub const GPU_DETAIL_METRICS: [&str; 11] = [
    "gpu.util.3d",
    "gpu.util.compute",
    "gpu.util.copy",
    "gpu.util.video_codec",
    "gpu.util.other",
    "gpu.vram.shared",
    "gpu.vram.evicted",
    "gpu.pcie.tx",
    "gpu.pcie.rx",
    "gpu.pcie.gen",
    "gpu.pcie.width",
];

/// A GPU block's rows split into the always-visible ones, in [`GPU_ORDER`], and the collapsed details (none when
/// the GPU has only such rows); another domain's block keeps all its rows, in catalogue order.
fn gpu_parts<'a>(domain: Domain, group: &Group<'a>) -> (Group<'a>, Group<'a>) {
    if domain != Domain::Gpu {
        return (group.clone(), (group.0.clone(), Vec::new()));
    }
    let (detail, mut main): (Vec<&SeriesInfo>, Vec<&SeriesInfo>) = group
        .1
        .iter()
        .copied()
        .partition(|s| GPU_DETAIL_METRICS.contains(&s.metric()));
    // A GPU with engine loads only (no vendor sensors) keeps them visible.
    if main.is_empty() {
        return (group.clone(), (group.0.clone(), Vec::new()));
    }
    main.sort_by_key(|s| {
        GPU_ORDER
            .iter()
            .position(|m| *m == s.metric())
            .unwrap_or(GPU_ORDER.len())
    });
    ((group.0.clone(), main), (group.0.clone(), detail))
}

/// One entity of the GPU or storage card as a framed block (BC-301): its heading, then its own grid with the
/// column headings and the rows; a node of role Group named after the heading holds the block.
fn entity_block(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    (domain, part, (ranges, shared, room)): (Domain, &str, (bool, f32, f32)),
    group: &(String, Vec<&SeriesInfo>),
    grid: egui::Grid,
) -> f32 {
    let entity = group.1.first().map_or("", |s| s.desc.key.entity.as_str());
    let heading = entity_heading(model, domain, &group.0, entity);
    let id = egui::Id::unique(("now-block", domain.title(), part, entity));
    // The grid's width with the frame's margins and its stroke (BC-2912: without the stroke, a block 2 points too
    // wide counted as fitting and its card overflowed its column).
    let mut taken = 0.0;
    let frame = crate::ui::kit::card_frame(ui).inner_margin(egui::Margin::same(6));
    let around = frame.total_margin().sum().x;
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let block = ui.scope_builder(egui::UiBuilder::new().scope_id(id), |ui| {
            // The block's node exists before its rows', so that AccessKit lists them as its children.
            let name = heading.name();
            ui.ctx().accesskit_node_builder(id, |node| {
                node.set_role(egui::accesskit::Role::Group);
                node.set_label(name);
            });
            ui.horizontal(|ui| {
                let title = ui.label(RichText::new(&heading.title).strong());
                if let Some(tag) = &heading.tag {
                    ui.label(RichText::new(tag).weak());
                }
                if let Some(hover) = &heading.hover {
                    title.on_hover_text(hover);
                }
            });
            // LUI-28: a GPU's rows in a fixed order, its engine loads and shared memory collapsed.
            let (main, detail) = gpu_parts(domain, group);
            let width = grid
                .show(ui, |ui| {
                    // The width the rows of this block take (`entity_rows`).
                    let width = rows_width(ui, profile, domain, main.1.iter().copied(), shared);
                    ring_heading(ui, (model, profile), ranges, domain, (width, width + room));
                    entity_rows(
                        ui,
                        model,
                        profile,
                        domain,
                        std::slice::from_ref(&main),
                        (ranges, shared, room),
                    );
                })
                .response
                .rect
                .width();
            // Item 434: what the programs listed do not explain of the VRAM in use.
            if let Some(note) = gpu_users_note_of(model, profile, &group.1) {
                widgets::named_value(
                    ui,
                    &format!("{}: {GPU_USERS_NOTE_NAME}", group.0),
                    &note,
                    false,
                );
            }
            if !detail.1.is_empty() {
                egui::CollapsingHeader::new(GPU_DETAILS)
                    .id_salt(("now-gpu-details", part, entity))
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::Grid::new(("now-gpu-details-grid", part, entity))
                            .num_columns(if ranges { 4 } else { 3 })
                            .min_col_width(min_col_width(true, ranges))
                            .spacing(ROW_SPACING)
                            .show(ui, |ui| {
                                entity_rows(
                                    ui,
                                    model,
                                    profile,
                                    domain,
                                    std::slice::from_ref(&detail),
                                    (ranges, shared, room),
                                );
                            });
                    });
            }
            width
        });
        taken = block.inner + around;
        let rect = block.response.rect;
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_bounds(egui::accesskit::Rect {
                x0: rect.min.x.into(),
                y0: rect.min.y.into(),
                x1: rect.max.x.into(),
                y1: rect.max.y.into(),
            });
        });
    });
    ui.add_space(4.0);
    taken
}

/// A value that is not current (UIR-07): a stale value gets its age ("61.1 °C, 12 s old"); an estimated one (from
/// part of its inputs, R19-F02) is demoted and its hover text says why; every value is demoted while the collector is
/// not connected. Returns the text and whether it is demoted (drawn weak).
pub(super) fn demote(
    model: &Model,
    profile: &FormatProfile,
    info: &SeriesInfo,
    value: String,
) -> (String, bool) {
    if model.freshness(info.id) == Some(Freshness::Implausible) {
        return (implausible_text(model, info).unwrap_or(value), true);
    }
    let (text, weak) = aged(model, profile, &[info.id], value);
    (text, weak || !model.is_connected())
}

/// The age of the oldest stale input among `ids` (UIR-07: no sample for more than 2.5 periods), µs; `None` when every
/// input is current or has no sample.
pub fn stale_age(model: &Model, ids: &[SeriesId]) -> Option<i64> {
    ids.iter()
        .filter_map(|id| match model.freshness(*id) {
            Some(Freshness::Old { age_us }) => Some(age_us),
            _ => None,
        })
        .max()
}

/// The words after a value whose inputs are `age_us` old: ", 12 s old" (UIR-07).
pub fn age_suffix(profile: &FormatProfile, age_us: i64) -> String {
    format!(", {} old", profile.duration(age_us as f64 / 1e6))
}

/// `text`, a value computed from the series `ids`, as every view shows a value that is not current (UIR-07): with the
/// age of its oldest stale input ("61.1 °C, 12 s old"), and drawn weak when an input is stale or estimated (R19-F02).
/// Returns the text and whether it is drawn weak. A text without a value (a dash) takes no age.
pub fn aged(
    model: &Model,
    profile: &FormatProfile,
    ids: &[SeriesId],
    text: String,
) -> (String, bool) {
    match stale_age(model, ids) {
        Some(_) if text == DASH => (text, true),
        Some(age_us) => (format!("{text}{}", age_suffix(profile, age_us)), true),
        None => {
            // An implausible reading is drawn weak too (item 433), as a row's is.
            let estimated = ids
                .iter()
                .any(|id| is_estimated(model, *id) || model.implausible_reading(*id).is_some());
            (text, estimated)
        }
    }
}

/// Whether the latest sample of `id` is current and flagged ESTIMATED ([`Freshness::Estimated`]).
fn is_estimated(model: &Model, id: SeriesId) -> bool {
    matches!(model.freshness(id), Some(Freshness::Estimated { .. }))
}

/// The highest of `values` and the series it is read from (item 346): NaN left out, and of equal readings a
/// measured one before an estimated one, so that the maximum is drawn as measured whenever a measured input gives
/// it.
pub fn max_reading(model: &Model, values: &[(SeriesId, f64)]) -> Option<(SeriesId, f64)> {
    values
        .iter()
        .copied()
        .filter(|(_, v)| !v.is_nan())
        .max_by(|a, b| {
            a.1.total_cmp(&b.1)
                .then_with(|| is_estimated(model, b.0).cmp(&is_estimated(model, a.0)))
        })
}

/// `text`, the maximum of the series `ids` read from `own` ([`max_reading`]), as [`aged`] gives a value (item 346,
/// BC-3075): with the age of a stale input, which may hide a higher reading; drawn weak for an estimated input only
/// when `own` is estimated, since the number shown is `own`'s reading ([`max_hover`] names the others).
pub fn aged_max(
    model: &Model,
    profile: &FormatProfile,
    ids: &[SeriesId],
    own: SeriesId,
    text: String,
) -> (String, bool) {
    if stale_age(model, ids).is_some() {
        aged(model, profile, ids, text)
    } else {
        aged(model, profile, &[own], text)
    }
}

/// The hover line of a maximum read from `own` among the series `ids` while an input is estimated (item 346): the
/// input the maximum is read from and every estimated one, each by `name`, in the words of the first estimated
/// input's source ([`crate::ui::model::estimated_text`]); `None` while no input is estimated.
pub fn max_hover(
    model: &Model,
    ids: &[SeriesId],
    own: SeriesId,
    name: impl Fn(SeriesId) -> String,
) -> Option<String> {
    let estimated: Vec<SeriesId> = ids
        .iter()
        .copied()
        .filter(|id| is_estimated(model, *id))
        .collect();
    let processors = matches!(
        model.freshness(*estimated.first()?),
        Some(Freshness::Estimated { processors: true })
    );
    let how = crate::ui::model::estimated_text(processors);
    let how = how.strip_prefix("estimated: ").unwrap_or(how);
    let names: Vec<String> = estimated.into_iter().map(&name).collect();
    Some(format!(
        "The maximum is {}'s reading. Estimated {how}: {}.",
        name(own),
        names.join(", ")
    ))
}

/// The widest age of the range of `age_us` as [`FormatProfile::duration`] writes it (µs): 59 s, 59 min 59 s, 23 h 59
/// min; beyond a day the age itself.
fn widest_age(age_us: i64) -> i64 {
    const S: i64 = 1_000_000;
    // `duration` rounds to the second.
    match age_us.saturating_add(S / 2) / S {
        ..60 => 59 * S,
        60..3600 => 3599 * S,
        3600..86_400 => 86_399 * S,
        _ => age_us,
    }
}

/// The room the age of the values of `ids` takes beside them in a live-value cell while one input is stale
/// (UIR-07, BC-3074): the width of [`age_suffix`] at the widest age of its range, so that the cell grows when the
/// value goes stale and when its age passes a minute or an hour, never with each second (BC-600); 0 while every
/// input is current.
pub fn age_room(ui: &egui::Ui, model: &Model, profile: &FormatProfile, ids: &[SeriesId]) -> f32 {
    let age = stale_age(model, ids).map_or(0.0, |age| {
        widgets::live::texts_width(ui, [age_suffix(profile, widest_age(age))])
    });
    // Item 433: the words of an implausible reading take the cell's room too; item 434: so does a program's name.
    age.max(implausible_room(ui, model, ids))
        .max(user_room(ui, model, ids))
}

/// The widest [`age_room`] of the series `infos`, one value each: the room a table's value column keeps for them.
pub fn table_age_room<'a>(
    ui: &egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    infos: impl IntoIterator<Item = &'a SeriesInfo>,
) -> f32 {
    infos
        .into_iter()
        .map(|s| age_room(ui, model, profile, &[s.id]))
        .fold(0.0, f32::max)
}

/// The text of a value flagged IMPLAUSIBLE (DEC-125, item 433): [`crate::ui::model::IMPLAUSIBLE_READING`], the same
/// words in a row, a tile and a range cell, with the value as read in [`implausible_hover`]; `None` when the latest
/// sample of `info` is not flagged. It was the value as read and a tag ("180 °C, implausible"), which a value cell
/// too narrow for it cut off, and a dash with no reason on a tile.
pub fn implausible_text(model: &Model, info: &SeriesInfo) -> Option<String> {
    model.implausible_reading(info.id)?;
    Some(crate::ui::model::IMPLAUSIBLE_READING.to_owned())
}

/// The hover line of a value flagged IMPLAUSIBLE: the value as read and the plausible range, "Implausible reading:
/// 163.9 % as read, outside the plausible range -5 % to 105 %"; "no value as read" for a flagged sample without one.
pub fn implausible_hover(
    model: &Model,
    profile: &FormatProfile,
    info: &SeriesInfo,
) -> Option<String> {
    let reading = model.implausible_reading(info.id)?;
    let read = reading.map_or_else(
        || "no value as read".to_owned(),
        |v| {
            format!(
                "{} as read",
                profile.quantity(info.desc.unit, info.metric(), v)
            )
        },
    );
    let range = perfy_model::metrics::plausible_range(info.metric());
    Some(format!(
        "{}: {read}, outside the plausible range {}",
        capitalised_first(crate::ui::model::IMPLAUSIBLE_READING),
        perfy_model::metrics::plausible_text(info.desc.unit, range)
    ))
}

/// The accessible name of the note under a GPU's memory users, after the GPU's label and ": ".
pub const GPU_USERS_NOTE_NAME: &str = "GPU memory users note";

/// The share of the VRAM in use below which the programs listed no longer explain it: they hold less than half.
pub const NOTE_LISTED_SHARE: f64 = 0.5;

/// The least VRAM, in bytes, that the programs listed leave unexplained for the note to show (1 GiB): a few hundred
/// MiB that no listed program holds is ordinary (the desktop, the display driver) and needs no note.
pub const NOTE_MIN_UNEXPLAINED: f64 = 1_073_741_824.0;

/// The note under a GPU's memory users when they hold much less than the VRAM in use (item 434): `listed` is the
/// VRAM that the programs listed hold together, `used` the adapter's VRAM in use, both in bytes. Shown when `listed`
/// is below [`NOTE_LISTED_SHARE`] of `used` and `used` exceeds `listed` by at least [`NOTE_MIN_UNEXPLAINED`]; nothing
/// for a value that is not a finite non-negative number. It says what the figures are, not which program holds the
/// rest: per-process dedicated usage counts memory shared between processes once for each of them, so the rest cannot
/// be computed, and the reader is told the usual holders.
pub fn gpu_users_note(profile: &FormatProfile, used: f64, listed: f64) -> Option<String> {
    let ok = |v: f64| v.is_finite() && v >= 0.0;
    if !ok(used)
        || !ok(listed)
        || listed >= used * NOTE_LISTED_SHARE
        || used - listed < NOTE_MIN_UNEXPLAINED
    {
        return None;
    }
    let q = |v: f64| profile.quantity(perfy_model::units::Unit::Byte, "gpu.vram.used", v);
    Some(format!(
        "The programs listed hold {} of the {} in use; the rest belongs to other or shared programs, or to WSL or a \
         virtual machine using the GPU.",
        q(listed),
        q(used)
    ))
}

/// [`gpu_users_note`] for one GPU's series `series`: the VRAM in use (`gpu.vram.used`) against the VRAM of the
/// programs listed (`gpu.proc.first.local` and `gpu.proc.second.local`); `None` without those series or a value.
fn gpu_users_note_of(
    model: &Model,
    profile: &FormatProfile,
    series: &[&SeriesInfo],
) -> Option<String> {
    let value = |metric: &str| {
        series
            .iter()
            .find(|s| s.metric() == metric)
            .and_then(|s| model.last_value(s.id))
    };
    let used = value("gpu.vram.used")?;
    let first = value("gpu.proc.first.local")?;
    let listed = first + value("gpu.proc.second.local").unwrap_or(0.0);
    gpu_users_note(profile, used, listed)
}

/// The process ID that the row of `info` shows when it is one of the programs that hold GPU memory
/// ([`crate::ui::gpu_users::PID_METRICS`]) and its value `last` is an ID; `None` otherwise.
fn gpu_user(info: &SeriesInfo, last: Option<f64>) -> Option<u64> {
    crate::ui::gpu_users::PID_METRICS
        .contains(&info.metric())
        .then_some(last)
        .flatten()
        .and_then(crate::ui::gpu_users::pid_of)
}

/// The hover lines of a program that holds GPU memory: its process ID, and why its name is not shown when the name
/// could not be read.
fn gpu_user_hover(model: &Model, pid: u64) -> Vec<String> {
    let mut lines = vec![format!("Process ID {pid}")];
    if model.gpu_users.name(pid).is_none() {
        lines.push(match model.gpu_users.failure() {
            Some(why) => format!("The program's name could not be read: {why}"),
            None => "The program's name is not read yet, or the program has ended".to_owned(),
        });
    }
    lines
}

/// The room a program's name takes in a live-value cell when one of `ids` is a program that holds GPU memory: the
/// cell is never narrower than the name (item 434: the cell is sized for a number, a name is wider). 0 otherwise.
fn user_room(ui: &egui::Ui, model: &Model, ids: &[SeriesId]) -> f32 {
    ids.iter()
        .filter_map(|id| model.series.get(id))
        .filter_map(|s| gpu_user(s, model.last_value(s.id)))
        .map(|pid| widgets::live::texts_width(ui, [model.gpu_users.label(pid)]))
        .fold(0.0, f32::max)
}

/// `text` with its first letter in capitals.
fn capitalised_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The room the words of a value flagged IMPLAUSIBLE take in a live-value cell, when one of `ids` is: the value cell
/// is never narrower than them (item 433: "163.9 %, implausible" was cut off in a cell sized for "163.9 %"); 0
/// while no input is flagged. Like [`age_room`], it is added to the cell's width, so a cell is a little wider than
/// the words need, and only while a reading is flagged.
fn implausible_room(ui: &egui::Ui, model: &Model, ids: &[SeriesId]) -> f32 {
    if ids
        .iter()
        .any(|id| model.implausible_reading(*id).is_some())
    {
        widgets::live::texts_width(ui, [crate::ui::model::IMPLAUSIBLE_READING])
    } else {
        0.0
    }
}

/// The lifetime counters of the drives (LUI-26, LUI-53), and whether their growth means a fault (a cable, a
/// sector or the media; unsafe shutdowns count power losses).
pub const LIFETIME_COUNTS: [(&str, bool); 6] = [
    ("disk.reallocated", true),
    ("disk.pending", true),
    ("disk.uncorrectable", true),
    ("disk.crc_errors", true),
    ("disk.media_errors", true),
    ("disk.unsafe_shutdowns", false),
];

/// `Some(growth means a fault)` for a lifetime counter, `None` otherwise.
pub fn lifetime_count(info: &SeriesInfo) -> Option<bool> {
    LIFETIME_COUNTS
        .iter()
        .find(|(m, _)| *m == info.metric())
        .map(|(_, fault)| *fault)
}

/// How much a lifetime counter grew over its 15-minute ring (last minus first valid value).
pub fn count_growth(model: &Model, info: &SeriesInfo) -> Option<f64> {
    let ring = &model.live.get(&info.id)?.ring;
    Some(ring.back()?.1 - ring.front()?.1)
}

/// The hover line of a lifetime counter: what it counts, and its change over the 15 minutes.
fn count_line(model: &Model, profile: &FormatProfile, info: &SeriesInfo) -> Option<String> {
    lifetime_count(info)?;
    let what = if info.metric() == "disk.crc_errors" {
        "Lifetime count of errors on the drive's link; growth means a cable or connector problem"
    } else {
        "Lifetime count"
    };
    Some(match count_growth(model, info) {
        Some(g) if g > 0.0 => format!(
            "{what}. Grew by {} {}",
            profile.number(g, 0),
            ring_span_words(model, profile)
        ),
        Some(_) => format!("{what}. No change {}", ring_span_words(model, profile)),
        None => what.to_owned(),
    })
}

/// The highest value of the PDH counter behind `mem.standby.lifetime` ("Long-Term Average Standby Cache Lifetime
/// (s)"): every sample of the live audit's 54-minute capture read 14 400 s (LA-20).
pub const STANDBY_CEILING_S: f64 = 14_400.0;

/// The hover line of a standby cache lifetime at [`STANDBY_CEILING_S`].
pub const STANDBY_CEILING_HOVER: &str =
    "The counter does not report above 4 hours: standby pages stay cached at least that long";

/// Whether `v` is the standby cache lifetime at the counter's ceiling.
fn at_standby_ceiling(info: &SeriesInfo, v: f64) -> bool {
    info.metric() == "mem.standby.lifetime" && v >= STANDBY_CEILING_S
}

/// NVMe critical-warning bits (SMART / Health Information log, byte 0): the available spare is below its
/// threshold.
const SPARE_BELOW_THRESHOLD: u32 = 1;

/// NVMe critical-warning bits: the drive's reliability is degraded (bit 2), the media is read-only (bit 3).
const RELIABILITY_LOST: u32 = (1 << 2) | (1 << 3);

/// The tone of a drive-health value that needs attention (BC-480, Y-16), as a growing fault count: a non-zero
/// NVMe critical warning (a failure for degraded reliability or read-only media), and the available spare while the
/// drive's critical warning flags it below its threshold; `None` otherwise.
pub fn health_tone(model: &Model, info: &SeriesInfo) -> Option<Tone> {
    let bits = |id| {
        model
            .last_value(id)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v.round() as u32)
    };
    match info.metric() {
        "disk.critical_warning" => {
            let b = bits(info.id)?;
            match b {
                0 => None,
                b if b & RELIABILITY_LOST != 0 => Some(Tone::Failure),
                _ => Some(Tone::Attention),
            }
        }
        "disk.spare" => {
            let warning = model
                .series_of("disk.critical_warning")
                .find(|s| s.desc.key.entity == info.desc.key.entity)?;
            (bits(warning.id)? & SPARE_BELOW_THRESHOLD != 0).then_some(Tone::Attention)
        }
        _ => None,
    }
}

/// A value drawn in the warning colour, with its accessible name (as `widgets::named_value`).
fn warn_value(ui: &mut egui::Ui, name: &str, value: &str) -> egui::Response {
    coloured_value(ui, name, value, widgets::warn_colour(ui))
}

/// A value drawn in `colour`, with its accessible name (as `widgets::named_value`).
fn coloured_value(
    ui: &mut egui::Ui,
    name: &str,
    value: &str,
    colour: egui::Color32,
) -> egui::Response {
    let response = ui.label(RichText::new(value).color(colour));
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    response
}

/// A value drawn in the weak colour, with its accessible name (as `widgets::named_value`).
pub(super) fn weak_value(ui: &mut egui::Ui, name: &str, value: &str) -> egui::Response {
    let response = ui.label(RichText::new(value).weak());
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    response
}

/// The least width a state wraps in ([`state_cell`]): below it, the state takes this width and the table measures
/// wider than its card, so that a GPU or storage table takes its narrow form (BC-305).
const STATE_WRAP_MIN: f32 = 160.0;

/// Freshness and the source's status of one row: a weak source name when both are fine, else the problem in
/// the warning or error colour. The accessible value always names both. With `wrap` (the last column of a table
/// with no narrower form to fall back to), a state longer than the room left to the card's edge wraps there, at
/// least [`STATE_WRAP_MIN`] points wide, instead of running past the card (item 369, BC-305); otherwise it keeps
/// one line, so that a table too wide with its 15-minute columns takes its narrow form.
fn state_cell(ui: &mut egui::Ui, model: &Model, info: &SeriesInfo, row_name: &str, wrap: bool) {
    let name = format!("{row_name} status");
    let full = source_text(model, info);
    let node = |response: &egui::Response| {
        response.widget_info(|| {
            let mut w = egui::WidgetInfo::labeled(egui::Role::Unknown, true, &name);
            w.current_text_value = Some(full.clone());
            w
        });
    };
    // UIR-21: a fresh value from an Ok source shows no state, which is in the value's hover text; the node stays,
    // without a size, so that a screen reader still reads it.
    if is_fine(model, info) {
        node(&ui.allocate_response(egui::Vec2::ZERO, egui::Sense::hover()));
        return;
    }
    let source = info.desc.key.source.as_str();
    let status = model.source_status(source);
    let word = status.map(crate::ui::pages::sensors::status_word);
    let fresh_text = freshness_text(model, info);
    // BC-480: the tone of the source's state, as its absence line and its dot in About's Sources table.
    let colour = crate::ui::tone::row_tone(model, info).colour(ui);
    // A text that already names the source (`no_sample_text`) is not followed by it again.
    let short = match word {
        _ if fresh_text.contains(&crate::ui::source_names::display_name(source)) => fresh_text,
        // LA-16: the source by its display name, as the absence lines.
        Some(w) if w != "Ok" => format!(
            "{fresh_text} \u{b7} {} {w}",
            crate::ui::source_names::display_name(source)
        ),
        _ => format!(
            "{fresh_text} \u{b7} {}",
            crate::ui::source_names::display_name(source)
        ),
    };
    let text = RichText::new(short).color(colour);
    if wrap {
        // The last column of a grid has the room left to the grid's right edge, the card's.
        let width = ui.available_width().max(STATE_WRAP_MIN);
        let response = ui
            .scope(|ui| {
                ui.set_max_width(width);
                ui.add(egui::Label::new(text).wrap())
            })
            .inner;
        node(&response);
    } else {
        node(&ui.label(text));
    }
}

/// Whether a value needs no state on its row: fresh, estimated from part of its logical processors (BC-480: weak, its
/// hover text says so), or undefined without activity ([`idle_reason`]), from a source the status lists as Ok or
/// does not list.
pub fn is_fine(model: &Model, info: &SeriesInfo) -> bool {
    // BC-302: the values of a capture that ended are old, not a problem.
    if info.domain == Domain::Frames
        && info.desc.key.source.as_str() == "presentmon"
        && capture_ended(model).is_some()
    {
        return true;
    }
    (model
        .freshness(info.id)
        .is_some_and(|f| matches!(f, Freshness::Fresh | Freshness::Estimated { .. }))
        || idle_reason(model, info).is_some())
        && model
            .source_status(info.desc.key.source.as_str())
            .is_none_or(SourceStatus::is_ok)
}

/// The hover text of a frame value while the target presents no frame.
pub const NO_FRAMES: &str = "no frames in the last second";

/// Values that are undefined while an activity on the same entity is zero (BC-302): (metric, activity metric,
/// the reason shown). PDH gives no disk latency without an operation in the interval (a sample without a value
/// and without a flag); PresentMon's provider writes only the frame rate, at 0, while the target presents no
/// frame, so the other frame values age.
pub const UNDEFINED_AT_ZERO: [(&str, &str, &str); 12] = [
    (
        "disk.read.latency",
        "disk.read.ops",
        "no reads in the last second",
    ),
    (
        "disk.write.latency",
        "disk.write.ops",
        "no writes in the last second",
    ),
    ("frame.time.p50", "frame.fps", NO_FRAMES),
    ("frame.time.p99", "frame.fps", NO_FRAMES),
    ("frame.cpu.busy", "frame.fps", NO_FRAMES),
    ("frame.cpu.wait", "frame.fps", NO_FRAMES),
    ("frame.gpu.busy", "frame.fps", NO_FRAMES),
    ("frame.latency.display", "frame.fps", NO_FRAMES),
    ("frame.latency.input", "frame.fps", NO_FRAMES),
    ("frame.dropped", "frame.fps", NO_FRAMES),
    ("frame.present_mode", "frame.fps", NO_FRAMES),
    ("frame.sync_interval", "frame.fps", NO_FRAMES),
];

/// Why `info` has no current value although nothing failed (BC-302): its activity on the same entity is fresh
/// and 0, and its latest sample has no value without a flag, or is older than its period. `None` otherwise, also
/// for a sample flagged SOURCE_ERROR or STALE.
pub fn idle_reason(model: &Model, info: &SeriesInfo) -> Option<&'static str> {
    let (_, activity, reason) = UNDEFINED_AT_ZERO
        .iter()
        .find(|(m, _, _)| *m == info.metric())?;
    let undefined = match model.freshness(info.id) {
        Some(Freshness::NoValue(f)) => f == perfy_model::frame::SampleFlags::NONE,
        Some(Freshness::Old { .. }) => true,
        _ => false,
    };
    let idle = model
        .series_of(activity)
        .filter(|a| a.desc.key.entity == info.desc.key.entity)
        .any(|a| {
            model.freshness(a.id).is_some_and(Freshness::is_fresh)
                && model.last_value(a.id) == Some(0.0)
        });
    (undefined && idle).then_some(*reason)
}

/// The value's freshness (or why a value undefined without activity has none, BC-302), its source and the
/// source's status (UIR-21): "fresh; source pdh-cpu Ok", "no reads in the last second; source pdh Ok"; the first
/// line of a value's hover text and the value of its state node.
pub fn source_text(model: &Model, info: &SeriesInfo) -> String {
    let source = info.desc.key.source.as_str();
    let fresh = match idle_reason(model, info) {
        Some(reason) => reason.to_owned(),
        None => freshness_text(model, info),
    };
    // LA-16: the source by its display name.
    let name = crate::ui::source_names::display_name(source);
    match model.source_status(source) {
        Some(st) => format!(
            "{fresh}; source {name} {}",
            crate::ui::pages::sensors::status_word(st)
        ),
        None => format!("{fresh}; source {name}"),
    }
}

/// Whether the source has no process message (the production pipe until wire v3): Now then draws neither the
/// Processes card nor the foreground application (UIR-D8).
pub fn processes_unsupported(model: &Model) -> bool {
    matches!(&model.processes, Some(Err(e)) if e.kind == ErrorKind::Unsupported)
}

/// The number of logical processors in the catalogue (entities `cpu/pkgP/ccdC/coreK/lpN`); 0 when it lists none.
pub fn logical_processors(model: &Model) -> usize {
    crate::ui::cpu_view::Topology::from_keys(
        model.series.values().map(|s| s.desc.key.entity.as_str()),
    )
    .logical_count()
}

fn processes(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    ui.add_space(6.0);
    let logical = logical_processors(model);
    let heading = if logical > 0 {
        format!("Top processes (share of all {logical} logical processors)")
    } else {
        "Top processes (1 logical processor = 100 %)".to_owned()
    };
    ui.label(RichText::new(heading).weak());
    match &model.processes {
        None => {
            ui.label("Waiting for process data");
        }
        // Not drawn: `processes_unsupported` hides the card.
        Some(Err(e)) if e.kind == ErrorKind::Unsupported => {}
        // DEC-119: the last rows received are not current.
        Some(_) if !model.live_values_shown() => {
            widgets::named_value(ui, "Top processes", NO_LIVE_VALUE, false);
        }
        Some(Err(e)) => {
            widgets::named_value(ui, "Top processes", &e.to_string(), false);
        }
        Some(Ok(None)) => {
            widgets::named_value(ui, "Top processes", "No process list received yet", false);
        }
        Some(Ok(Some(top))) => process_table(ui, model, profile, top, logical),
    }
}

/// CPU of a row as a percentage of one logical processor over the interval (100 ns units of CPU time).
pub fn cpu_percent(cpu_time_100ns: i64, interval_us: i64) -> f64 {
    if interval_us <= 0 {
        return 0.0;
    }
    cpu_time_100ns as f64 / (interval_us as f64 * 10.0) * 100.0
}

/// CPU of a row as a share of the whole machine (UIR-D7, as Task Manager shows it): the percentage of one logical
/// processor divided by the number of logical processors; unchanged when that number is unknown (0).
pub fn machine_share(per_thread_percent: f64, logical: usize) -> f64 {
    if logical == 0 {
        per_thread_percent
    } else {
        per_thread_percent / logical as f64
    }
}

/// Whether a row is the System Idle Process (PID 0): its CPU time is idle time, not work, so it is not ranked.
pub fn is_idle(row: &ProcessRow) -> bool {
    row.pid == 0
}

/// The process rows ranked by CPU time, then private bytes, then image name, without the idle process.
pub fn ranked(top: &TopProcesses) -> Vec<&ProcessRow> {
    let mut rows: Vec<_> = top
        .section
        .data
        .rows
        .iter()
        .filter(|r| !is_idle(r))
        .collect();
    rows.sort_by(|a, b| {
        b.cpu_time
            .unwrap_or(0)
            .cmp(&a.cpu_time.unwrap_or(0))
            .then(b.private_bytes.cmp(&a.private_bytes))
            .then(a.image.cmp(&b.image))
    });
    rows
}

/// The processes not shown (BC-333): with the process count of the rows' tick (`proc.count`, without the idle
/// process), that count minus the rows shown, so that the table and "n other processes" add up to it; without it,
/// the collector's "other" bucket plus the ranked rows beyond the first `TOP_ROWS` (UIF-17: those rows were
/// counted neither as shown nor as other).
pub fn other_count(ranked_rows: usize, other_processes: u32, count: Option<u64>) -> u64 {
    match count {
        Some(c) => c.saturating_sub(ranked_rows.min(TOP_ROWS) as u64),
        None => u64::from(other_processes) + ranked_rows.saturating_sub(TOP_ROWS) as u64,
    }
}

/// The value of `proc.count` at `tick` (the process rows' tick), from its live ring; `None` without one.
pub fn process_count_at(model: &Model, tick: perfy_model::time::Timestamp) -> Option<u64> {
    model.series_of("proc.count").find_map(|s| {
        let live = model.live.get(&s.id)?;
        live.ring
            .iter()
            .rev()
            .find(|(t, _)| *t == tick.micros())
            .map(|(_, v)| v.max(0.0).round() as u64)
    })
}

/// The shown rows in two side-by-side tables (ranks 1-4 and 5-8) when both tables and a gap of [`TABLES_GAP`] fit
/// the card's width, measured from their columns (LE-07: a fixed check, more than 700 points, let them touch at a
/// 1000-point window, "I/OImage"), else one.
fn process_table(
    ui: &mut egui::Ui,
    model: &Model,
    profile: &FormatProfile,
    top: &TopProcesses,
    logical: usize,
) {
    let rows = ranked(top);
    let shown: Vec<(usize, &ProcessRow)> =
        rows.iter().take(TOP_ROWS).copied().enumerate().collect();
    let widths = ProcessWidths::of(ui, profile);
    let gap = ui.spacing().item_spacing.x;
    if shown.len() > 1 && ui.available_width() >= 2.0 * widths.table() + TABLES_GAP + gap {
        let (left, right) = shown.split_at(shown.len().div_ceil(2));
        ui.columns(2, |cols| {
            if let [a, b] = cols {
                process_grid(a, "now-processes-1", profile, top, logical, left, &widths);
                process_grid(b, "now-processes-2", profile, top, logical, right, &widths);
            }
        });
    } else {
        process_grid(ui, "now-processes", profile, top, logical, &shown, &widths);
    }
    let other = other_count(
        rows.len(),
        top.section.data.other.processes,
        process_count_at(model, top.section.tick),
    );
    if other > 0 {
        // BC-766: a cell as wide as the longest ordinary count ("9 999 other processes").
        let width = widgets::live::texts_width(
            ui,
            [format!("{} other processes", profile.number(9999.0, 0))],
        );
        widgets::live::sentence(
            ui,
            "Other processes",
            &format!("{other} other processes"),
            width,
            false,
        );
    }
}

/// The characters of an image name the process table shows before it cuts the name with an ellipsis (BC-600).
const IMAGE_CHARS: usize = 24;

/// The space between the columns of a process table.
const GRID_GAP: f32 = 12.0;

/// The least space between the two process tables (LE-07).
const TABLES_GAP: f32 = 16.0;

/// The live-value widths of the process table's columns (BC-600).
struct ProcessWidths {
    image: f32,
    cpu: f32,
    private: f32,
    io: f32,
}

impl ProcessWidths {
    fn of(ui: &egui::Ui, profile: &FormatProfile) -> ProcessWidths {
        ProcessWidths {
            image: widgets::live::texts_width(ui, ["0".repeat(IMAGE_CHARS)]),
            cpu: widgets::live::texts_width(
                ui,
                [with_unit(&profile.number(100.0, 1), "%"), "CPU".into()],
            ),
            private: widgets::live::unit_width(
                ui,
                profile,
                perfy_model::units::Unit::Byte,
                "proc.private",
            )
            .max(widgets::live::texts_width(ui, ["Private"])),
            io: widgets::live::unit_width(
                ui,
                profile,
                perfy_model::units::Unit::BytePerSecond,
                "disk.io",
            )
            .max(widgets::live::texts_width(ui, ["I/O"])),
        }
    }

    /// The width of one table: its four columns and the gaps between them.
    fn table(&self) -> f32 {
        self.image + self.cpu + self.private + self.io + 3.0 * GRID_GAP
    }
}

/// An image name as the process table shows it in a column `width` points wide (LE-13): a hashed name shortened as
/// on the Timeline (`timeline::image_name`, "perfy_store-e25bb0d3….exe"), and when that is still wider than the
/// column, the longest start of the original name that fits with one "…" and its extension, measured, so that the
/// cell never cuts it a second time ("perfy_collector-fa9d65d2…...…" had two ellipses). Other names are left to the
/// cell's single ellipsis.
fn process_image_name(ui: &egui::Ui, name: &str, width: f32) -> String {
    let short = crate::ui::pages::timeline::image_name(name);
    if short == name || widgets::live::texts_width(ui, [&short]) <= width {
        return short;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.chars().count() <= 4 => {
            (stem, format!(".{ext}"))
        }
        _ => (name, String::new()),
    };
    let chars: Vec<char> = stem.chars().collect();
    let cut = |keep: usize| {
        let start: String = chars.iter().take(keep).collect();
        format!("{start}\u{2026}{ext}")
    };
    // The longest start that fits: the width grows with the characters kept.
    let (mut fits, mut wide) = (0usize, chars.len());
    while fits + 1 < wide {
        let keep = fits + (wide - fits) / 2;
        if widgets::live::texts_width(ui, [cut(keep)]) <= width {
            fits = keep;
        } else {
            wide = keep;
        }
    }
    cut(fits)
}

/// One table of process rows, each with its rank (0-based).
fn process_grid(
    ui: &mut egui::Ui,
    id: &str,
    profile: &FormatProfile,
    top: &TopProcesses,
    logical: usize,
    rows: &[(usize, &ProcessRow)],
    widths: &ProcessWidths,
) {
    // BC-600: the rows change every second, so every column has a fixed width: the image names are cut with an
    // ellipsis (their full name in the hover text), the values are right-aligned live-value cells.
    egui::Grid::new(id)
        .num_columns(4)
        .striped(true)
        .spacing([GRID_GAP, 2.0])
        .show(ui, |ui| {
            ui.label(RichText::new("Image").strong());
            // CPU-UI-1: the headings of the live columns end at the edge of their values.
            widgets::live::head(ui, "CPU", widths.cpu);
            widgets::live::head(ui, "Private", widths.private);
            widgets::live::head(ui, "I/O", widths.io);
            ui.end_row();
            for &(rank, r) in rows {
                let name = perfy_model::sanitize::text(&r.image, 64);
                let name = if name.is_empty() {
                    format!("PID {}", r.pid)
                } else {
                    name
                };
                // PA-22 (LUI-59), LE-13: a hashed image name shortened to fit the column, in full in the hover text.
                let short = process_image_name(ui, &name, widths.image);
                ui.allocate_ui_with_layout(
                    egui::vec2(widths.image, ui.text_style_height(&egui::TextStyle::Body)),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        // BC-600: the cell takes the column's whole width whatever the name. As wide as its name,
                        // the column followed the longest name of the rows shown: the values moved when the rows
                        // changed, and the table, whose layout had changed, asked for two more passes (P-F05).
                        ui.set_min_width(widths.image);
                        ui.set_max_width(widths.image);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        if short == name {
                            ui.label(&name);
                        } else {
                            ui.label(&short).on_hover_text(&name);
                        }
                    },
                );
                let cpu_name = format!("Process {}: {name}: CPU", rank + 1);
                match r.cpu_time {
                    None => {
                        widgets::live::cell(ui, widths.cpu, |ui| {
                            widgets::named_value(ui, &cpu_name, "\u{2013}", false)
                        });
                    }
                    Some(c) => {
                        let per_thread = cpu_percent(c, top.interval_us);
                        let share = profile.number(machine_share(per_thread, logical), 1);
                        widgets::live::cell(ui, widths.cpu, |ui| {
                            widgets::named_value(ui, &cpu_name, &with_unit(&share, "%"), false)
                                .on_hover_text(format!(
                                    "= {} logical processors",
                                    profile.number(per_thread / 100.0, 1)
                                ))
                        });
                    }
                }
                let private = profile.quantity(
                    perfy_model::units::Unit::Byte,
                    "proc.private",
                    r.private_bytes as f64,
                );
                widgets::live::cell(ui, widths.private, |ui| {
                    widgets::named_value(
                        ui,
                        &format!("Process {}: {name}: private", rank + 1),
                        &private,
                        false,
                    )
                });
                let io_rate = r.io_bytes() as f64 / (top.interval_us.max(1) as f64 / 1e6);
                let s = scale_value(perfy_model::units::Unit::BytePerSecond, "disk.io", io_rate);
                let io = with_unit(&profile.number(s.value, s.decimals), s.symbol);
                widgets::live::cell(ui, widths.io, |ui| {
                    widgets::named_value(
                        ui,
                        &format!("Process {}: {name}: I/O", rank + 1),
                        &io,
                        false,
                    )
                });
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod interval_tests {
    use super::last_interval;

    /// PA-21: a one-second interval reads "the last second", not "the last 1 s"; others keep their duration.
    #[test]
    fn a_one_second_interval_reads_the_last_second() {
        assert_eq!(last_interval(1_000_000), "the last second");
        assert_eq!(last_interval(30_000_000), "the last 30\u{a0}s");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 211: Now says nothing about the Ryzen Master SDK, or PawnIO's DIMM temperatures, on a CPU of a named
    /// vendor that is not AMD (Intel or another); an AMD or unknown vendor keeps the lines.
    #[test]
    fn the_amd_only_sources_are_left_out_on_every_other_named_vendor() {
        let rmsdk = EXPECTED
            .iter()
            .find(|e| e.source == "rmsdk")
            .expect("rmsdk");
        let dimm = EXPECTED
            .iter()
            .find(|e| e.domain == Domain::Memory && e.source == "pawnio")
            .expect("pawnio memory");
        let other = EXPECTED
            .iter()
            .find(|e| e.source != "rmsdk" && e.source != "pawnio")
            .expect("another source");
        for e in [rmsdk, dimm] {
            assert!(not_for_this_cpu(true, e), "{}", e.source);
            assert!(!not_for_this_cpu(false, e), "{}", e.source);
        }
        assert!(!not_for_this_cpu(true, other));
    }

    /// LE-13: a hashed image name still wider than the column after the Timeline's shortening is cut once to fit,
    /// keeping its extension: "perfy_collector-fa9d65d2…...…" had two ellipses. A shortened name that fits, and plain
    /// names, are unchanged.
    #[test]
    fn a_long_hashed_image_name_gets_a_single_ellipsis() {
        let ctx = egui::Context::default();
        let mut checked = false;
        for _ in 0..2 {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let width = widgets::live::texts_width(ui, ["0".repeat(IMAGE_CHARS)]);
                for name in [
                    "perfy_collector-fa9d65d2e6602fa1.exe",
                    "x-0123456789abcdef0123456789abcdef0123456789abcdef",
                    "wwwwwwwwwwwwwwwwwwwwwwww-0123456789abcdef0123.exe",
                ] {
                    let shown = process_image_name(ui, name, width);
                    assert_eq!(shown.matches('\u{2026}').count(), 1, "{shown}");
                    assert!(widgets::live::texts_width(ui, [&shown]) <= width, "{shown}");
                }
                let cut = process_image_name(ui, "perfy_collector-fa9d65d2e6602fa1.exe", width);
                assert!(
                    cut.starts_with("perfy_collector-") && cut.ends_with("\u{2026}.exe"),
                    "{cut}"
                );
                assert_eq!(
                    process_image_name(ui, "perfy_store-e25bb0d3e6602fa1.exe", width),
                    "perfy_store-e25bb0d3\u{2026}.exe"
                );
                for plain in [
                    "svchost.exe",
                    "MicrosoftEdgeUpdateBrokerService.exe",
                    "",
                    "PID 4",
                ] {
                    assert_eq!(process_image_name(ui, plain, width), plain);
                }
                checked = true;
            });
            output.drop_without_applying_deltas();
        }
        assert!(checked);
    }

    #[test]
    fn rows_beyond_the_shown_ones_count_as_other_processes() {
        assert_eq!(other_count(22, 318, None), 332);
        assert_eq!(other_count(5, 318, None), 318);
        assert_eq!(other_count(0, 0, None), 0);
    }

    /// BC-333: with the process count of the rows' tick, the rows shown and the other processes add up to it.
    #[test]
    fn shown_and_other_processes_add_up_to_the_process_count() {
        assert_eq!(other_count(22, 389, Some(383)), 375);
        assert_eq!(other_count(5, 0, Some(5)), 0);
        assert_eq!(other_count(9, 0, Some(3)), 0);
    }

    #[test]
    fn process_cpu_is_a_share_of_the_whole_machine() {
        // 450 % of one logical processor on 32 logical processors.
        assert!((machine_share(450.0, 32) - 14.0625).abs() < 1e-9);
        assert_eq!(machine_share(450.0, 0), 450.0);
    }

    /// Bug class of `model::tests::labels_name_catalogue_metrics`: names the page looks for must be catalogue
    /// rows, or the row or reason they drive never shows.
    #[test]
    fn limits_and_expected_sources_are_catalogue_rows() {
        for (value, limit) in LIMITS {
            assert!(
                perfy_model::metrics::rows(value).next().is_some(),
                "{value}"
            );
            assert!(
                perfy_model::metrics::rows(limit).next().is_some(),
                "{limit}"
            );
        }
        for metric in VRAM_USED.into_iter().chain(CAPTURE_METRICS) {
            assert!(
                perfy_model::metrics::rows(metric).next().is_some(),
                "{metric}"
            );
        }
        for e in EXPECTED {
            assert!(
                perfy_model::metrics::METRICS
                    .iter()
                    .any(|m| m.source == e.source && Domain::of_metric(m.metric) == e.domain),
                "{} {}",
                e.source,
                e.domain.title()
            );
        }
    }
}
