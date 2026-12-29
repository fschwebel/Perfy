//! `perfy report --hardware` (compatibility.md §5, HR-1): a redacted Markdown report of this computer's hardware for
//! testers and issues. It holds a header, the Hardware support card's rows ([`crate::ui::support`]) and the Super I/O
//! chip IDs the broker logged ([`super::hwchip`]), every source's status and reads, the sensors' readings of the last
//! 10 minutes ([`super::hwreadings`]), the vendor runtimes and drivers with the versions of their files
//! ([`super::hwfiles`]), the inventory's hardware facts, and what it leaves out (format 2, DEC-248).
//!
//! The report is built in the client from the `Status`, `Diagnostics`, `Catalog` and `Inventory` answers that the
//! window also holds (no wire change). The readings come over the same pipe (`QuerySeries`), or from the window's own
//! ring; the AMD runtimes, the vendor files' versions, the chip IDs event and the Windows version are read here, as the
//! signed-in user, without loading anything; the PawnIO device is not opened (a security check, not hardware support, BC-2401). Every
//! string from the service or the system is redacted (unless `--no-redact`) and then escaped as Markdown text
//! (`perfy_model::sanitize::markdown`), so no link, image, HTML or emphasis comes from data; the fixed text holds no
//! Markdown special character. A part that could not be read says so in one sentence, and every heading is written.
//!
//! D-HR1, pending a decision: the inventory lists the hardware families of [`HARDWARE_FAMILIES`] and counts the
//! others ([`HARDWARE_ONLY`]); listing every fact, redacted, is the change of that one constant.

use super::hwchip::{self, ChipRead};
use super::hwfiles::{self, VendorFiles};
use super::hwreadings::{self, SeriesReading};
use super::redact::{self, Redactor};
use crate::ui::local::{NvmlState, RuntimeState};
use crate::ui::source::pipe::{Endpoint, REQUEST_TIMEOUT};
use crate::ui::support::{self, Support};
use perfy_analyze::advice::date::{Date, utc_text};
use perfy_ipc::client::Client;
use perfy_model::identity::SeriesDesc;
use perfy_model::sanitize;
use perfy_model::status::SourceStatus;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{
    CatalogReply, ClientKind, DiagnosticsReply, InventorySnapshot, Reply, Request, ServiceState,
    StatusReply,
};
use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;

/// The report's first line.
pub const TITLE: &str = "# Perfy hardware report";

/// The report's format, written in [`FORMAT_LINE`]. `cargo xtask scrub --report` and `--check` (HR-4) refuse a
/// report whose format line is not this format's; xtask keeps its own copy of the line (it uses the standard
/// library only), and its contract tests read this crate's golden report.
pub const FORMAT: u32 = 2;

/// The header line that names the report's kind and format.
pub const FORMAT_LINE: &str = "- Report: hardware, format 2";

/// D-HR1 (hwreport plan §1.1), pending a decision: `true` lists the inventory's hardware families only (the
/// recommended option (b): hardware support needs no Windows configuration, PATH folder names are free text outside
/// every redaction class, and adding a family later is easier than removing data from a published issue); `false`
/// lists every fact, redacted (option (a)).
pub const HARDWARE_ONLY: bool = true;

/// The inventory families (first key segment) and single keys the report lists whole while [`HARDWARE_ONLY`] holds.
pub const HARDWARE_FAMILIES: [&str; 13] = [
    "bios",
    "board",
    "cpu",
    "disk",
    "display",
    "emi",
    "gpu",
    "memory",
    "system",
    "x3d",
    "smbios.error",
    "l3.error",
    "microcode.error",
];

/// The families of which only the keys named here are listed (DEC-248 HRS-3 and HRS-4): `(family, keys of the form
/// <family>.<key>, keys of the form <family>.<index>.<key>)`. A key of these families that is not named is left out,
/// so a key that a later version adds (a serial number, an instance ID, an owner or organisation name) never enters
/// a report by being missing from a list of exclusions. `net.N.entity`, the adapters' interface identifier, is
/// never listed; `net.N.alias` is listed as `<interface-alias>`; `net.N.description` is listed for an adapter
/// whose `physical` fact is `yes` only ([`render`]).
pub const KEYED_FAMILIES: [(&str, &[&str], &[&str]); 6] = [
    (
        "net",
        &["count", "error", "virtual_count"],
        &["alias", "kind", "speed_max", "physical", "description"],
    ),
    (
        "battery",
        &["count", "source", "error"],
        &[
            "name",
            "maker",
            "chemistry",
            "kind",
            "units",
            "design",
            "refused",
        ],
    ),
    ("os", &["build", "version", "edition"], &[]),
    ("sleep", &["modern_standby", "error"], &[]),
    (
        "platform",
        &["count", "more", "error"],
        &["role", "id", "rev", "name"],
    ),
    ("usb", &["count", "more", "error"], &["id", "name"]),
];

/// Longest escaped string of a cell or a fact, bytes.
const MAX_TEXT: usize = 2048;
/// Longest escaped metrics cell, bytes.
const MAX_METRICS_TEXT: usize = 4096;

/// What leaves a fact out of the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listed {
    Yes,
    /// Outside [`HARDWARE_FAMILIES`].
    NotHardware,
    /// A network adapter's interface identifier (`net.N.entity`).
    Identifier,
}

/// What the report holds besides the service's answers (DEC-248 HRS-2, HRS-5 and HRS-8): the sensor readings, the
/// versions of the vendor files and the Super I/O chip IDs the broker logged. Each is read apart from the answers
/// (the pipe's series values, the files, the Application log), so each says that it was not read when it was not.
pub struct Extras<'a> {
    /// The hardware sensor series with their values, or why they were not read.
    pub readings: Result<&'a [SeriesReading], String>,
    /// The vendor files' versions; `None`: not checked.
    pub files: Option<&'a VendorFiles>,
    /// The chip IDs line of the broker; `None`: not checked.
    pub chips: Option<&'a ChipRead>,
}

impl Extras<'static> {
    /// Nothing read: the readings say so, the files and the chip IDs are not checked.
    pub fn none() -> Extras<'static> {
        Extras {
            readings: Err("they were not collected".to_owned()),
            files: None,
            chips: None,
        }
    }
}

/// Whether the report lists the inventory fact `key` (D-HR1).
pub fn listed(key: &str) -> Listed {
    if !HARDWARE_ONLY {
        return Listed::Yes;
    }
    let parts: Vec<&str> = key.split('.').collect();
    let family = parts.first().copied().unwrap_or(key);
    if let Some((_, plain, indexed)) = KEYED_FAMILIES.iter().find(|(f, _, _)| *f == family) {
        let named = match parts.as_slice() {
            [_, k] => plain.contains(k),
            [_, i, k] => {
                !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()) && indexed.contains(k)
            }
            _ => false,
        };
        let entity = family == "net"
            && matches!(parts.as_slice(), [_, i, "entity"] if !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()));
        return match (named, entity) {
            (true, _) => Listed::Yes,
            (false, true) => Listed::Identifier,
            (false, false) => Listed::NotHardware,
        };
    }
    if HARDWARE_FAMILIES.contains(&family) || HARDWARE_FAMILIES.contains(&key) {
        Listed::Yes
    } else {
        Listed::NotHardware
    }
}

/// What the report is built from. Each answer is the reply or why it was not read.
pub struct HardwareInput<'a> {
    pub status: Result<&'a StatusReply, String>,
    pub diagnostics: Result<&'a DiagnosticsReply, String>,
    /// The catalogue's series.
    pub series: Result<Vec<&'a SeriesDesc>, String>,
    /// `Ok(None)`: the service has no snapshot yet.
    pub inventory: Result<Option<&'a InventorySnapshot>, String>,
    /// The AMD runtimes (`crate::ui::local::amd_runtimes`); `None`: not checked.
    pub runtimes: Option<&'a [(String, RuntimeState)]>,
    /// The NVIDIA runtime `nvml.dll` (`crate::ui::local::nvml_runtime`, HR-5); `None`: not checked.
    pub nvml: Option<&'a NvmlState>,
    /// `major.minor.build`, or why it was not read.
    pub windows: Result<String, String>,
    /// Whether the answers are current (the window may render the last ones it holds).
    pub connected: bool,
    pub generated: Timestamp,
    pub version: &'a str,
    /// `None`: `--no-redact`.
    pub redactor: Option<&'a Redactor>,
    /// The readings, the vendor files' versions and the chip IDs.
    pub extras: Extras<'a>,
    /// The session this command (or window) runs in, as the agent is concerned (item 576, [`crate::ui::agent_session`]):
    /// worded in the Sources section and in the support lines. `perfy report --hardware` reads it once
    /// ([`crate::ui::local::agent_session_now`]), `ConsoleHost` on a console host's pipe as the window takes it
    /// ([`crate::ui::app::for_endpoint`], item 647 review); tests inject it.
    pub agent_session: crate::ui::agent_session::AgentSession,
}

/// Redacts (when on) and escapes data for the report.
#[derive(Clone, Copy)]
pub struct Md<'a> {
    pub redactor: Option<&'a Redactor>,
}

impl Md<'_> {
    /// `raw` redacted, then escaped Markdown text of at most `max` bytes.
    pub(super) fn bounded(&self, raw: &str, max: usize) -> String {
        match self.redactor {
            Some(r) => sanitize::markdown(&r.apply(raw), max),
            None => sanitize::markdown(raw, max),
        }
    }

    /// `raw` redacted, then escaped.
    pub fn text(&self, raw: &str) -> String {
        self.bounded(raw, MAX_TEXT)
    }

    /// An inventory value: an alias becomes `<interface-alias>` (`Redactor::inventory_value`), then escaped.
    fn fact(&self, key: &str, value: &str) -> String {
        match self.redactor {
            Some(r) => sanitize::markdown(&r.inventory_value(key, value), MAX_TEXT),
            None => sanitize::markdown(value, MAX_TEXT),
        }
    }
}

/// A name the service validated (an inventory key, a metric or source name: lower-case words, digits, `_`, `.` and
/// `-`), escaped and not redacted: a user named like a key word must not change the keys.
pub(super) fn name(raw: &str) -> String {
    sanitize::markdown(raw, MAX_TEXT)
}

/// The assessment's input from the answers: redacted facts unless `--no-redact` (redaction never changes a state:
/// the rules parse `cpu.*`, `gpu.N.device`, `board.product` and `memory.*`, none of which holds a redaction class).
/// Without the catalogue the rules cannot tell a source that reads nothing from one not asked, so the rows are not
/// assessed (no status).
pub fn assessment_input(
    status: Option<&StatusReply>,
    series: Option<&[&SeriesDesc]>,
    inventory: Option<&InventorySnapshot>,
    redactor: Option<&Redactor>,
    agent_session: crate::ui::agent_session::AgentSession,
) -> support::Input {
    let pairs = series.unwrap_or_default().iter().map(|d| {
        (
            d.key.metric.as_str().to_owned(),
            d.key.source.as_str().to_owned(),
        )
    });
    let mut input =
        support::Input::from_replies(status.filter(|_| series.is_some()), pairs, inventory);
    input.agent_session = agent_session;
    match redactor {
        Some(r) => input.map_facts(|k, v| r.inventory_value(k, v)),
        None => input,
    }
}

/// The lines of the "Hardware support" section, as the card shows them: the summary, then per component
/// `- <Component>: <State> (<device>)` and an indented item per line. Every text is passed through `md`.
pub fn support_section(support: &Support, md: &dyn Fn(&str) -> String) -> Vec<String> {
    support_section_with(support, md, &|_| Vec::new())
}

/// [`support_section`] with `extra`'s lines (already escaped) added after the lines of a component's row: the report
/// adds the broker's chip IDs line to the BIOS and board row, which the window's card does not show.
pub fn support_section_with(
    support: &Support,
    md: &dyn Fn(&str) -> String,
    extra: &dyn Fn(support::Component) -> Vec<String>,
) -> Vec<String> {
    let mut out = vec![format!("Summary: {}.", md(&support.summary()))];
    for row in &support.rows {
        let device = if row.device.is_empty() {
            String::new()
        } else {
            format!(" ({})", md(&row.device))
        };
        out.push(format!(
            "- {}: {}{device}",
            row.component.title(),
            row.state.word()
        ));
        for line in &row.lines {
            out.push(format!("  - {}", md(&line.text)));
        }
        for line in extra(row.component) {
            out.push(format!("  - {line}"));
        }
    }
    out
}

/// The answers the window holds, owned, so that a worker thread can render the report that the card's "Copy the
/// report" and "Save the report" give (DEC-248, HRS-1). [`Answers::render`] writes the text `perfy report --hardware`
/// writes for the same answers: it calls the same [`render`], not a second renderer.
pub struct Answers {
    pub status: Result<StatusReply, String>,
    pub diagnostics: Result<DiagnosticsReply, String>,
    /// The catalogue's series.
    pub series: Result<Vec<SeriesDesc>, String>,
    pub inventory: Result<Option<InventorySnapshot>, String>,
    /// The AMD runtimes and `nvml.dll` as the window's local checks read them; `None`: not checked yet.
    pub runtimes: Option<Vec<(String, RuntimeState)>>,
    pub nvml: Option<NvmlState>,
    pub windows: Result<String, String>,
    /// Whether the window is connected to the service.
    pub connected: bool,
    /// The hardware sensor series with their values over the last 10 minutes (the window's own ring), or why not.
    pub readings: Result<Vec<SeriesReading>, String>,
    /// The vendor files' versions and the broker's chip IDs line, as the window's local checks read them; `None`:
    /// not checked yet.
    pub files: Option<VendorFiles>,
    pub chips: Option<ChipRead>,
    /// The window's session, as the agent is concerned (item 565, 576).
    pub agent_session: crate::ui::agent_session::AgentSession,
}

impl Answers {
    /// The report of these answers at `generated`, with `redactor` (`None`: `--no-redact`).
    pub fn render(
        &self,
        generated: Timestamp,
        version: &str,
        redactor: Option<&Redactor>,
    ) -> String {
        render(&HardwareInput {
            status: self.status.as_ref().map_err(Clone::clone),
            diagnostics: self.diagnostics.as_ref().map_err(Clone::clone),
            series: self
                .series
                .as_ref()
                .map(|v| v.iter().collect())
                .map_err(Clone::clone),
            inventory: self
                .inventory
                .as_ref()
                .map(Option::as_ref)
                .map_err(Clone::clone),
            runtimes: self.runtimes.as_deref(),
            nvml: self.nvml.as_ref(),
            windows: self.windows.clone(),
            connected: self.connected,
            generated,
            version,
            redactor,
            extras: Extras {
                readings: self
                    .readings
                    .as_ref()
                    .map(Vec::as_slice)
                    .map_err(Clone::clone),
                files: self.files.as_ref(),
                chips: self.chips.as_ref(),
            },
            agent_session: self.agent_session,
        })
    }
}

/// `major.minor.build` of this Windows, or why it was not read.
pub fn windows_version() -> Result<String, String> {
    perfy_win::nt::os_version()
        .map(|v| format!("{}.{}.{}", v.major, v.minor, v.build))
        .map_err(|e| e.to_string())
}

/// One row of the Sources table.
#[derive(Default)]
struct SourceRow {
    /// `None`: not in the status.
    status: Option<SourceStatus>,
    /// Samples since the service started (`Diagnostics`), summed per source name.
    reads: Option<u64>,
    /// Metric -> the entities the catalogue holds it for.
    metrics: BTreeMap<String, BTreeSet<String>>,
}

/// The Sources table's rows: the status's sources in its order, then the providers of the diagnostics and the
/// catalogue's sources not in it.
fn source_rows(input: &HardwareInput<'_>) -> Vec<(String, SourceRow)> {
    fn at<'r>(
        rows: &'r mut BTreeMap<String, SourceRow>,
        order: &mut Vec<String>,
        id: &str,
    ) -> &'r mut SourceRow {
        rows.entry(id.to_owned()).or_insert_with(|| {
            order.push(id.to_owned());
            SourceRow::default()
        })
    }
    let mut order: Vec<String> = Vec::new();
    let mut rows: BTreeMap<String, SourceRow> = BTreeMap::new();
    if let Ok(s) = &input.status {
        for e in crate::ui::pages::sensors::merged_sources(&s.sources) {
            at(&mut rows, &mut order, e.source.as_str()).status = Some(e.status);
        }
    }
    if let Ok(d) = &input.diagnostics {
        for p in &d.providers {
            let row = at(&mut rows, &mut order, p.source.as_str());
            row.reads = Some(row.reads.unwrap_or(0).saturating_add(p.samples));
        }
    }
    if let Ok(series) = &input.series {
        // The catalogue's own sources in name order, after those of the status and the diagnostics.
        let mut sorted: Vec<&&SeriesDesc> = series.iter().collect();
        sorted.sort_by(|a, b| a.key.source.as_str().cmp(b.key.source.as_str()));
        for d in sorted {
            at(&mut rows, &mut order, d.key.source.as_str())
                .metrics
                .entry(d.key.metric.as_str().to_owned())
                .or_default()
                .insert(d.key.entity.as_str().to_owned());
        }
    }
    order
        .into_iter()
        .filter_map(|id| {
            let row = rows.remove(&id)?;
            Some((id, row))
        })
        .collect()
}

/// `us` as "3 d 4 h", "2 h 5 min", "12 min" or "45 s".
fn uptime_text(us: u64) -> String {
    let s = us / 1_000_000;
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{m} min"),
        3600..86_400 => format!("{h} h {m} min"),
        _ => format!("{d} d {h} h"),
    }
}

/// The summary's sources sentence for a status sent before the service published its sources' statuses
/// ([`status_pending`], item 647): it lists no source, and the hardware support rows say
/// [`support::NO_STATUS`]. A report is a fixed text that nothing updates, so the sentence says how to get a complete
/// one: the host publishes on the first pass of its loop once its sources are started, and every 500 ms after it
/// (`perfy-collector` `host.rs` `PUBLISH_EVERY`; the test `os_the_hardware_report_comes_through_the_pipe` waits for
/// it after a console host starts).
pub const STATUS_PENDING: &str = "Not known yet: the service had not sent the status of its sources when this \
     report was made, as happens while it starts. Make the report again in a few seconds (run perfy report \
     --hardware again, or press Copy the report on Components again): it will then list them.";

/// Whether the report's status was sent before the service published its sources' statuses
/// (`source_names::status_pending`, item 647, BC-3900): its missing entries say nothing about any source.
fn status_pending(input: &HardwareInput<'_>) -> bool {
    input.status.as_ref().is_ok_and(|s| {
        crate::ui::source_names::status_pending(s.state, s.sources.len(), input.agent_session)
    })
}

fn state_word(state: ServiceState) -> &'static str {
    match state {
        ServiceState::Starting => "starting",
        ServiceState::Running => "running",
        ServiceState::Stopping => "stopping",
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

struct Out {
    lines: Vec<String>,
}

impl Out {
    fn line(&mut self, text: impl Into<String>) {
        self.lines.push(text.into());
    }

    fn blank(&mut self) {
        self.lines.push(String::new());
    }

    fn heading(&mut self, text: &str) {
        self.line(format!("## {text}"));
        self.blank();
    }
}

/// The report as Markdown.
pub fn render(input: &HardwareInput<'_>) -> String {
    let md = Md {
        redactor: input.redactor,
    };
    let status = input.status.as_ref().ok().copied();
    let inventory = input.inventory.as_ref().ok().copied().flatten();
    let support = support::assess(&assessment_input(
        status,
        input.series.as_ref().ok().map(Vec::as_slice),
        inventory,
        input.redactor,
        input.agent_session,
    ));
    let rows = source_rows(input);
    let mut o = Out { lines: Vec::new() };
    o.line(TITLE);
    o.blank();
    let sources = match status {
        Some(_) if status_pending(input) => STATUS_PENDING.to_owned(),
        Some(_) => {
            // DEC-167: a source whose device this computer does not have is named apart, not as not ok.
            let mut not_ok: Vec<String> = Vec::new();
            let mut absent: Vec<String> = Vec::new();
            // LV-08: the count is of the sources in the service's status, as Sources & coverage counts them; a
            // source the catalogue or the diagnostics list without a status entry (the classifier's `analytics`)
            // is named after it.
            let mut unlisted: Vec<String> = Vec::new();
            for (id, r) in &rows {
                // Item 338: each of the agent's GPU sources by its own state, as About counts it.
                let shown = r
                    .status
                    .as_ref()
                    .map(|s| crate::ui::pages::sensors::shown_status(id, s));
                // DEC-248: a GPU library of a vendor this computer has no GPU of is not used: no device.
                let unused = shown
                    .as_deref()
                    .and_then(|s| support::unused_gpu_library(id, s, inventory));
                match shown.as_deref() {
                    Some(_) if unused.is_some() => absent.push(name(id)),
                    Some(s) if support::no_device(id, s) => absent.push(name(id)),
                    Some(s) if *s != SourceStatus::Ok => not_ok.push(name(id)),
                    Some(_) => {}
                    None => unlisted.push(name(id)),
                }
            }
            let in_status = rows.len() - unlisted.len();
            let listed = plural(in_status, "source listed", "sources listed");
            let none_here = format!(
                "{} with no device on this computer: {}",
                absent.len(),
                absent.join(", ")
            );
            let summary = match (not_ok.is_empty(), absent.is_empty()) {
                (true, true) => format!("{listed}, all ok."),
                (true, false) => format!("{listed}, all ok except {none_here}."),
                (false, true) => {
                    format!("{listed}, {} not ok: {}.", not_ok.len(), not_ok.join(", "))
                }
                (false, false) => format!(
                    "{listed}, {} not ok: {}; {none_here}.",
                    not_ok.len(),
                    not_ok.join(", ")
                ),
            };
            if unlisted.is_empty() {
                summary
            } else {
                format!(
                    "{summary} With series but not in the status: {}.",
                    unlisted.join(", ")
                )
            }
        }
        None => "The service's status was not read.".to_owned(),
    };
    o.line(format!(
        "Summary: {}. {sources}",
        md.text(&support.summary())
    ));
    o.blank();
    let taken = match &input.inventory {
        Ok(Some(s)) => format!("inventory taken {}", utc_text(s.taken_at)),
        Ok(None) => "no inventory snapshot yet".to_owned(),
        Err(_) => "inventory not read".to_owned(),
    };
    o.line(format!(
        "As of: {} (status read {}; {taken})",
        Date::of(input.generated),
        utc_text(input.generated)
    ));
    o.blank();
    o.line(format!("- Generated: {}", utc_text(input.generated)));
    let service = match &input.diagnostics {
        Ok(d) => format!(
            "service build {}, protocol {}, running for {}",
            md.text(d.build_id.as_str()),
            d.proto_version,
            uptime_text(d.uptime_us)
        ),
        Err(why) => format!("service details not read: {}", md.text(why)),
    };
    o.line(format!(
        "- Perfy version: {}; {service}",
        md.text(input.version)
    ));
    match &input.windows {
        Ok(v) => o.line(format!("- Windows: {}", md.text(v))),
        Err(why) => o.line(format!("- Windows: not read: {}", md.text(why))),
    }
    o.line(FORMAT_LINE);
    match input.redactor {
        Some(_) => o.line(format!("- Redaction: on ({})", redact::CLASSES)),
        None => o.line("- Redaction: off (--no-redact): the report may contain identifiers"),
    }
    o.line("- Not included: register snapshots of the board sensor chips (they need the hardware sensors service)");
    if !input.connected {
        let line = crate::ui::pages::support::disconnected_line(input.status.is_ok());
        o.line(format!("- {line}"));
    }
    o.blank();
    hardware_support(&mut o, input, &support, md);
    sources_section(&mut o, input, &rows, inventory, md);
    readings_section(&mut o, input, md);
    vendor_section(&mut o, input, inventory, md);
    inventory_section(&mut o, input, md);
    let mut text = o.lines.join("\n");
    text.push('\n');
    text
}

fn hardware_support(o: &mut Out, input: &HardwareInput<'_>, support: &Support, md: Md<'_>) {
    o.heading("Hardware support");
    match (&input.status, &input.series) {
        (Err(why), _) => o.line(format!(
            "Not assessed: the service's status was not read: {}.",
            md.text(why)
        )),
        (Ok(_), Err(why)) => o.line(format!(
            "Not assessed: the service's series list was not read: {}.",
            md.text(why)
        )),
        (Ok(_), Ok(_)) => {}
    }
    // DEC-248 HRS-5: the Super I/O chip IDs the hardware sensors service read, under the BIOS and board row.
    let chips = |component: support::Component| match (component, input.extras.chips) {
        (support::Component::Board, Some(read)) => vec![md.text(&hwchip::line(read))],
        (support::Component::Board, None) => {
            vec!["Super I/O chip IDs the hardware sensors service read: not checked".to_owned()]
        }
        _ => Vec::new(),
    };
    for line in support_section_with(support, &|t| md.text(t), &chips) {
        o.line(line);
    }
    o.blank();
}

/// The Readings section (DEC-248 HRS-2): the hardware sensors' values over the last 10 minutes
/// ([`hwreadings::render`]), or why they were not read.
fn readings_section(o: &mut Out, input: &HardwareInput<'_>, md: Md<'_>) {
    o.heading("Readings");
    let readings = input
        .extras
        .readings
        .as_ref()
        .map(|r| &r[..])
        .map_err(String::as_str);
    for line in hwreadings::render(readings, md) {
        o.line(line);
    }
    o.blank();
}

/// "cpu.busy (33), cpu.freq (33)": each metric escaped with its count of entities, at most [`MAX_METRICS_TEXT`]
/// bytes, then "and N more".
fn metrics_text(metrics: &BTreeMap<String, BTreeSet<String>>) -> String {
    let mut out = String::new();
    let mut shown = 0usize;
    for (m, entities) in metrics {
        let piece = format!("{} ({})", name(m), entities.len());
        if out.len().saturating_add(piece.len()) > MAX_METRICS_TEXT {
            break;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&piece);
        shown = shown.saturating_add(1);
    }
    let left = metrics.len().saturating_sub(shown);
    if left > 0 {
        out.push_str(&format!(" and {left} more"));
    }
    out
}

/// The Status cell of the source `id`, whose status is `s` as received: "ok"; "off: ..." for a source switched off
/// (DEC-166), not as unavailable support; else the status with its reason, detail and code. Each of the agent's GPU
/// sources says its own state and each part of its own of the agent's merged GPU status with that part's code
/// (`source_names::own_words`, item 338), as About, Components and Now show them: a frozen ADLX sample is "degraded:
/// the driver repeats the same GPU sample (...)" on `adlx` only, a timestamp the driver does not keep "ok, with a
/// note: ...", a refused vendor "unavailable: <reason> (<detail>)"; another vendor's part is left to its own row.
fn status_cell(
    id: &str,
    s: &SourceStatus,
    session: crate::ui::agent_session::AgentSession,
    md: Md<'_>,
) -> String {
    if let Some(own) = crate::ui::source_names::own_words(session, id, s) {
        return own.text(&|text, reason| format!("{} (code {})", md.text(text), reason.code()));
    }
    // Item 619 review (BC-3787): a console host's broker sources and a failed query of the service manager share
    // their reasons with other states ("disabled in the configuration", "the Perfy broker service is not running").
    if let (Some(link), Some(reason)) = (crate::ui::source_names::broker_link(id, s), s.reason()) {
        let text = link.report_text(&crate::ui::off::detail(s));
        return format!("{} (code {})", md.text(&text), reason.code());
    }
    match s {
        SourceStatus::Ok => "ok".to_owned(),
        SourceStatus::Unavailable { reason, .. } | SourceStatus::Disabled { reason }
            if crate::ui::tone::standing(s) == crate::ui::tone::Standing::Off =>
        {
            let detail = crate::ui::off::detail(s);
            let text = if detail.is_empty() {
                format!("off: {}", reason.describe())
            } else {
                format!("off: {} ({detail})", reason.describe())
            };
            format!("{} (code {})", md.text(&text), reason.code())
        }
        SourceStatus::Degraded { reason, .. }
        | SourceStatus::Unavailable { reason, .. }
        | SourceStatus::Disabled { reason } => {
            format!(
                "{} (code {})",
                md.text(&session.status_text(s)),
                reason.code()
            )
        }
    }
}

fn sources_section(
    o: &mut Out,
    input: &HardwareInput<'_>,
    rows: &[(String, SourceRow)],
    inventory: Option<&InventorySnapshot>,
    md: Md<'_>,
) {
    o.heading("Sources");
    match &input.status {
        Ok(s) => {
            let mut service = format!("- Service: {}", state_word(s.state));
            if s.config_error {
                service.push_str(
                    "; its configuration file was rejected, so it uses its defaults or its last good configuration",
                );
            }
            o.line(service);
            if s.no_agent_in_session {
                o.line(format!("- {}", input.agent_session.no_agent_banner()));
            }
        }
        Err(why) => o.line(format!("- Status: not read: {}", md.text(why))),
    }
    if let Err(why) = &input.diagnostics {
        o.line(format!("- Reads: not read: {}", md.text(why)));
    }
    if let Err(why) = &input.series {
        o.line(format!("- Metrics: not read: {}", md.text(why)));
    }
    o.blank();
    if rows.is_empty() {
        o.line("No source reported.");
        o.blank();
        return;
    }
    // DEC-248 HRS-3: the workload classifier and the collector's own series read no hardware: they are named in one
    // line after the table, not as rows of it.
    let (own, hardware): (Vec<_>, Vec<_>) = rows
        .iter()
        .partition(|(id, _)| OTHER_SOURCES.contains(&id.as_str()));
    o.line("| Source | Name | Status | Reads | Metrics |");
    o.line("|---|---|---|---|---|");
    for (id, row) in hardware {
        // Reads and metrics of a source are the same cells in the table and in the line of the other sources.
        let (reads, metrics) = reads_and_metrics(input, row);
        let status = source_status(input, id, row, inventory, md);
        // The display names are Perfy's own words, or the validated id of a source Perfy does not know.
        o.line(format!(
            "| {} | {} | {status} | {reads} | {metrics} |",
            name(id),
            name(&crate::ui::source_names::display_name(id))
        ));
    }
    o.blank();
    o.line(
        "Reads: the number of samples the source has given since the service started. Metrics: the series the \
         service's store holds for the source, devices seen earlier included; the number counts the devices or \
         inputs.",
    );
    o.blank();
    if !own.is_empty() {
        let each: Vec<String> = own
            .iter()
            .map(|(id, row)| {
                let (reads, _) = reads_and_metrics(input, row);
                let metrics = if input.series.is_ok() {
                    plural(row.metrics.len(), "metric", "metrics")
                } else {
                    "metrics not read".to_owned()
                };
                let status = source_status(input, id, row, inventory, md);
                format!(
                    "{} ({}): {status}, {reads} reads, {metrics}",
                    name(id),
                    name(&crate::ui::source_names::display_name(id))
                )
            })
            .collect();
        o.line(format!(
            "Other sources, left out of the table because they read no hardware: {}.",
            each.join("; ")
        ));
        o.blank();
    }
}

/// The sources that read no hardware, named in one line after the Sources table: the workload classifier
/// (`analytics`) and the collector's own series (`collector`).
const OTHER_SOURCES: [&str; 2] = ["analytics", "collector"];

/// The Reads and the Metrics cells of a source's row.
fn reads_and_metrics(input: &HardwareInput<'_>, row: &SourceRow) -> (String, String) {
    // A source the diagnostics do not list has no provider there: it read nothing.
    let reads = match (&input.diagnostics, row.reads) {
        (Err(_), _) => "not read".to_owned(),
        (Ok(_), n) => n.unwrap_or(0).to_string(),
    };
    let metrics = if row.metrics.is_empty() {
        if input.series.is_ok() {
            "none".to_owned()
        } else {
            "not read".to_owned()
        }
    } else {
        metrics_text(&row.metrics)
    };
    (reads, metrics)
}

/// The Status cell of a source's row: "not used: no AMD GPU" (or "no NVIDIA GPU") for a GPU library of a vendor that
/// this computer has no GPU of (DEC-248), else the status as [`status_cell`] writes it.
fn source_status(
    input: &HardwareInput<'_>,
    id: &str,
    row: &SourceRow,
    inventory: Option<&InventorySnapshot>,
    md: Md<'_>,
) -> String {
    match &row.status {
        None if status_pending(input) => "not known yet".to_owned(),
        None if input.status.is_ok() => "not in the status".to_owned(),
        None => "not read".to_owned(),
        Some(s) => {
            let shown = crate::ui::pages::sensors::shown_status(id, s);
            match support::unused_gpu_library(id, &shown, inventory) {
                Some(why) => format!("not used: {why}"),
                None => status_cell(id, s, input.agent_session, md),
            }
        }
    }
}

fn vendor_section(
    o: &mut Out,
    input: &HardwareInput<'_>,
    inventory: Option<&InventorySnapshot>,
    md: Md<'_>,
) {
    o.heading("Vendor runtimes and drivers");
    o.line(
        "The AMD runtimes, nvml.dll, PawnIO, the Ryzen Master SDK and PresentMon are checked by Perfy as the \
         signed-in user, from their files, without loading them; the other lines come from the inventory.",
    );
    o.blank();
    match input.runtimes {
        None => o.line("- AMD runtimes: not checked"),
        Some([]) => o.line("- AMD runtimes: not checked, the System32 folder was not found"),
        Some(list) => {
            for (file, state) in list {
                o.line(format!(
                    "- {}: {}",
                    md.text(file),
                    md.text(&crate::ui::pages::sensors::runtime_text(state))
                ));
            }
        }
    }
    // HR-5: the NVIDIA runtime's version, read without loading it.
    let nvml = perfy_model::nvml_runtime::NVML_DLL;
    match input.nvml {
        None => o.line(format!("- {nvml}: not checked")),
        Some(state) => o.line(format!(
            "- {nvml}: {}",
            md.text(&crate::ui::pages::sensors::nvml_text(state))
        )),
    }
    // DEC-248 HRS-8: the versions of PawnIO, its modules, the Ryzen Master SDK and PresentMon.
    match input.extras.files {
        None => o.line("- PawnIO, its modules, the Ryzen Master SDK and PresentMon: not checked"),
        Some(files) => {
            for line in hwfiles::lines(files) {
                o.line(format!("- {}", md.text(&line)));
            }
        }
    }
    let fact = |key: &str| {
        inventory?
            .items
            .iter()
            .find(|i| i.key.as_str() == key)
            .map(|i| i.value.trim())
            .filter(|v| !v.is_empty())
            .map(|v| md.fact(key, v))
    };
    if let Some(driver) = fact("x3d.driver") {
        let state = fact("x3d.driver_state")
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        o.line(format!("- AMD 3D V-Cache driver: {driver}{state}"));
    }
    let bios: Vec<String> = ["bios.vendor", "bios.version"]
        .into_iter()
        .filter_map(fact)
        .collect();
    if !bios.is_empty() {
        let date = fact("bios.date")
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        o.line(format!("- BIOS: {}{date}", bios.join(" ")));
    }
    if let Some(microcode) = fact("cpu.microcode") {
        o.line(format!("- CPU microcode: {microcode}"));
    }
    if input.inventory.is_err() {
        o.line(
            "- BIOS, CPU microcode and the V-Cache driver: not read, the inventory was not read",
        );
    }
    o.blank();
}

fn inventory_section(o: &mut Out, input: &HardwareInput<'_>, md: Md<'_>) {
    o.heading("Inventory");
    let snapshot = match &input.inventory {
        Err(why) => {
            o.line(format!("Not read: {}.", md.text(why)));
            return;
        }
        Ok(None) => {
            o.line("No inventory snapshot yet.");
            return;
        }
        Ok(Some(s)) => s,
    };
    let mut not_hardware: BTreeMap<&str, usize> = BTreeMap::new();
    let mut identifiers = 0usize;
    let mut virtual_descriptions = 0usize;
    let mut facts = Vec::new();
    // The adapters whose bus the collector read as hardware (`net.N.physical` is `yes`): only their description is a
    // hardware model; the description of a virtual adapter can name the software it belongs to.
    let physical: BTreeSet<&str> = snapshot
        .items
        .iter()
        .filter(|i| i.value == "yes")
        .filter_map(|i| {
            i.key
                .as_str()
                .strip_prefix("net.")?
                .strip_suffix(".physical")
        })
        .collect();
    for item in &snapshot.items {
        let key = item.key.as_str();
        // LE-11: the last-known names of devices the snapshot no longer lists are not facts of it.
        if key.starts_with("gone.") {
            continue;
        }
        let description_of_other = key
            .strip_prefix("net.")
            .and_then(|r| r.strip_suffix(".description"))
            .is_some_and(|index| !physical.contains(index));
        if description_of_other && listed(key) == Listed::Yes {
            virtual_descriptions = virtual_descriptions.saturating_add(1);
            continue;
        }
        match listed(key) {
            Listed::Yes => facts.push(item),
            Listed::NotHardware => {
                let family = key.split('.').next().unwrap_or(key);
                let n = not_hardware.entry(family).or_default();
                *n = n.saturating_add(1);
            }
            Listed::Identifier => identifiers = identifiers.saturating_add(1),
        }
    }
    let mut head = format!(
        "Taken {}; {}.",
        utc_text(snapshot.taken_at),
        plural(facts.len(), "fact listed", "facts listed")
    );
    if !not_hardware.is_empty() {
        let families: Vec<String> = not_hardware
            .iter()
            .map(|(f, n)| format!("{} ({n})", name(f)))
            .collect();
        head.push_str(&format!(
            " Left out, not hardware: {}.",
            families.join(", ")
        ));
    }
    if identifiers > 0 {
        head.push_str(&format!(
            " Left out, the network adapters' interface identifiers: {identifiers}."
        ));
    }
    if virtual_descriptions > 0 {
        head.push_str(&format!(
            " Left out, descriptions of network adapters that are not hardware: {virtual_descriptions}."
        ));
    }
    o.line(head);
    let mut family = "";
    for item in facts {
        let key = item.key.as_str();
        let this = key.split('.').next().unwrap_or(key);
        if this != family {
            family = this;
            o.blank();
            o.line(format!("### {}", name(family)));
            o.blank();
        }
        o.line(format!("- {}: {}", name(key), md.fact(key, &item.value)));
    }
}

/// The answers `perfy report --hardware` reads, over one connection.
pub struct Collected {
    pub status: Result<StatusReply, String>,
    pub diagnostics: Result<DiagnosticsReply, String>,
    pub series: Result<Vec<SeriesDesc>, String>,
    pub inventory: Result<Option<InventorySnapshot>, String>,
    /// The hardware sensor series with their values over the last 10 minutes (HRS-2).
    pub readings: Result<Vec<SeriesReading>, String>,
}

impl Collected {
    /// Item 451: every answer not read, for `why` (the service could not be reached).
    pub fn unread(why: &str) -> Collected {
        Collected {
            status: Err(why.to_owned()),
            diagnostics: Err(why.to_owned()),
            series: Err(why.to_owned()),
            inventory: Err(why.to_owned()),
            readings: Err(why.to_owned()),
        }
    }
}

/// Connects as a command-line client and asks for `Status`, `Diagnostics` (without `quick_check`), the catalogue and
/// the inventory; each answer is kept with the display-safe reason it failed. A failed connection is an error.
pub fn collect(endpoint: &Endpoint) -> Result<Collected, String> {
    let error = |e| crate::ui::source::SourceError::from(e).to_string();
    let mut client = Client::connect(
        &endpoint.name,
        &endpoint.check,
        ClientKind::Cli,
        REQUEST_TIMEOUT,
    )
    .map_err(error)?;
    let mut ask = |request: Request| client.request(request, REQUEST_TIMEOUT).map_err(error);
    const UNEXPECTED: &str = "the service sent an unexpected reply";
    let status = match ask(Request::Status) {
        Ok(Reply::Status(s)) => Ok(s),
        Ok(_) => Err(UNEXPECTED.to_owned()),
        Err(e) => Err(e),
    };
    let diagnostics = match ask(Request::Diagnostics { quick_check: false }) {
        Ok(Reply::Diagnostics(d)) => Ok(d),
        Ok(_) => Err(UNEXPECTED.to_owned()),
        Err(e) => Err(e),
    };
    let (series, entries) = match ask(Request::Catalog { epoch: 0 }) {
        Ok(Reply::Catalog(CatalogReply::Full { series, .. })) => (
            Ok(series.iter().map(|e| e.desc.clone()).collect()),
            Ok(series),
        ),
        Ok(Reply::Catalog(CatalogReply::Unchanged { .. })) => (Ok(Vec::new()), Ok(Vec::new())),
        Ok(_) => (Err(UNEXPECTED.to_owned()), Err(UNEXPECTED.to_owned())),
        Err(e) => (Err(e.clone()), Err(e)),
    };
    let inventory = match ask(Request::Inventory) {
        Ok(Reply::Inventory(s)) => Ok(s),
        Ok(_) => Err(UNEXPECTED.to_owned()),
        Err(e) => Err(e),
    };
    // HRS-2: the values of the hardware series, over the same connection (as `perfy export` asks for them).
    let readings = match (&entries, &inventory) {
        (Ok(entries), Ok(snapshot)) => {
            hwreadings::from_pipe(&mut ask, entries, snapshot.as_ref(), super::report::now())
        }
        (Ok(entries), Err(_)) => {
            hwreadings::from_pipe(&mut ask, entries, None, super::report::now())
        }
        (Err(why), _) => Err(format!("the series list was not read: {why}")),
    };
    Ok(Collected {
        status,
        diagnostics,
        series,
        inventory,
        readings,
    })
}

/// `perfy report --hardware`: the answers, the AMD runtimes and the Windows version, rendered and written like the
/// advice report (`report::emit`).
pub fn main(args: &super::report::ReportArgs, endpoint: &Endpoint) -> ExitCode {
    // Item 451 (review 447, A-04): without the service the report is still written (compatibility.md section 5),
    // each part it would have read saying so, and the parts read here (runtimes, files, chip IDs, Windows) as
    // always: a tester whose service fails on unsupported hardware still has them. It exited with one sentence.
    let (collected, connected) = match collect(endpoint) {
        Ok(c) => (c, true),
        Err(e) => {
            let why = format!("the service is not reachable ({})", sanitize::text(&e, 512));
            eprintln!("perfy report: {why}; each part of the report that needs it says so");
            (Collected::unread(&why), false)
        }
    };
    let runtimes = crate::ui::local::amd_runtimes();
    let nvml = crate::ui::local::nvml_runtime();
    let files = hwfiles::read();
    let chips = hwchip::read();
    let windows = windows_version();
    let redactor = args.redact.then(Redactor::from_env);
    let text = render(&HardwareInput {
        status: collected.status.as_ref().map_err(Clone::clone),
        diagnostics: collected.diagnostics.as_ref().map_err(Clone::clone),
        series: collected
            .series
            .as_ref()
            .map(|v| v.iter().collect())
            .map_err(Clone::clone),
        inventory: collected
            .inventory
            .as_ref()
            .map(Option::as_ref)
            .map_err(Clone::clone),
        runtimes: Some(&runtimes),
        nvml: Some(&nvml),
        windows,
        connected,
        generated: args.generated.unwrap_or_else(super::report::now),
        version: &perfy_model::build::version_text(),
        redactor: redactor.as_ref(),
        extras: Extras {
            readings: collected
                .readings
                .as_ref()
                .map(Vec::as_slice)
                .map_err(Clone::clone),
            files: Some(&files),
            chips: Some(&chips),
        },
        agent_session: crate::ui::app::for_endpoint(
            crate::ui::local::agent_session_now(),
            Some(endpoint),
        ),
    });
    let code = super::report::emit(&text, args.out.as_deref(), args.redact);
    if code == ExitCode::SUCCESS && args.out.is_some() {
        eprintln!("{}", form_line());
    }
    code
}

/// The line `perfy report --hardware --out <file>` prints after its "written to" line (item 439): where to paste the
/// report. The command only prints the address; it opens nothing and makes no connection.
pub fn form_line() -> String {
    format!(
        "perfy report: to report a hardware problem, paste the report in the \"Hardware support\" form at {}",
        perfy_win::helper::HARDWARE_SUPPORT_FORM
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::identity::{EntityKey, MetricName, SeriesKey, SeriesKind, SourceName};
    use perfy_model::status::ReasonCode;
    use perfy_model::units::{Resolution, Unit};
    use perfy_wire::ui::{
        BuildId, InventoryItem, InventoryKey, ProviderDiag, QuickCheck, SourceEntry,
    };

    #[test]
    fn hardware_families_are_listed_and_the_rest_is_counted() {
        assert_eq!(listed("cpu.name"), Listed::Yes);
        assert_eq!(listed("gpu.0.resizable_bar"), Listed::Yes);
        assert_eq!(listed("smbios.error"), Listed::Yes);
        assert_eq!(listed("net.0.alias"), Listed::Yes);
        assert_eq!(listed("net.count"), Listed::Yes);
        assert_eq!(listed("net.0.entity"), Listed::Identifier);
        // DEC-248: the keys of the families of format 2 are named; any other key of them is left out.
        for key in [
            "net.0.kind",
            "net.0.physical",
            "net.0.description",
            "net.virtual_count",
            "battery.count",
            "battery.0.maker",
            "os.build",
            "sleep.modern_standby",
            "platform.0.id",
            "platform.more",
            "usb.0.name",
            "usb.error",
        ] {
            assert_eq!(listed(key), Listed::Yes, "{key}");
        }
        for key in [
            "battery.0.serial",
            "battery.0.unique_id",
            "battery.serial",
            "os.product_key",
            "os.owner",
            "usb.0.instance",
            "usb.0.serial",
            "platform.0.serial",
            "sleep.s3",
            "net.0.mac",
            "net.virtual_count.0",
            "usb.x.id",
            "usb..id",
            "usb",
        ] {
            assert_eq!(listed(key), Listed::NotHardware, "{key}");
        }
        for key in [
            "path.000.dir",
            "wsl.config",
            "bitlocker.c",
            "power.plan",
            "smbios.other",
            "not_available.game_mode",
        ] {
            assert_eq!(listed(key), Listed::NotHardware, "{key}");
        }
    }

    /// Item 619 review (BC-3787): the Sources table's Status cell words a console host's broker sources without
    /// `--broker-pipe` and a failed query of the service manager as About does;
    /// before, they read "off: disabled in the configuration (...)" and "unavailable: the Perfy broker service is not
    /// running (...)", false for a console host and for a service that may run.
    #[test]
    fn the_status_cell_words_a_broker_not_connected_or_not_queried() {
        use perfy_model::source_names::{BROKER_NOT_CONNECTED, BROKER_NOT_QUERIED};
        let cell = |reason, detail: String| {
            status_cell(
                "pawnio",
                &SourceStatus::Unavailable { reason, detail },
                crate::ui::agent_session::AgentSession::Console,
                Md { redactor: None },
            )
        };
        let cells = [
            cell(
                ReasonCode::DisabledByConfig,
                BROKER_NOT_CONNECTED.to_owned(),
            ),
            cell(
                ReasonCode::BrokerNotRunning,
                format!("{BROKER_NOT_QUERIED}: Win32 error 1722"),
            ),
        ];
        assert_eq!(
            cells
                .iter()
                .map(|c| (
                    c.starts_with("off: This console collector was started without --broker-pipe")
                        || (c.starts_with("unavailable: When Perfy's service started")
                            && c.contains("Win32 error 1722")),
                    c.contains("disabled in the configuration") || c.contains("is not running"),
                ))
                .collect::<Vec<_>>(),
            vec![(true, false); 2],
            "{cells:#?}"
        );
    }

    #[test]
    fn uptimes_read_in_the_largest_units() {
        assert_eq!(uptime_text(45_000_000), "45 s");
        assert_eq!(uptime_text(12 * 60_000_000), "12 min");
        assert_eq!(uptime_text((2 * 3600 + 5 * 60) * 1_000_000), "2 h 5 min");
        assert_eq!(uptime_text((3 * 86_400 + 4 * 3600) * 1_000_000), "3 d 4 h");
        assert_eq!(uptime_text(u64::MAX), uptime_text(u64::MAX));
    }

    /// A string of `len` bytes or fewer from the hostile alphabet: Markdown specials, link and mail forms, C0
    /// controls and bidirectional overrides.
    fn hostile(rng: &mut perfy_testkit::Rng, len: usize) -> String {
        const PIECES: [&str; 22] = [
            "[",
            "]",
            "(",
            ")",
            "<",
            ">",
            "!",
            "`",
            "*",
            "_",
            "&",
            "|",
            "#",
            "http://x.example/",
            "https://y.example",
            "www.example.org",
            "a@b.example",
            "\u{1b}",
            "\u{0}",
            "\u{202e}",
            "\u{2066}",
            "word ",
        ];
        let mut s = String::new();
        while s.len() < len {
            let i = rng.below(PIECES.len() as u64) as usize;
            s.push_str(PIECES.get(i).copied().unwrap_or("x"));
        }
        s
    }

    fn desc(metric: &str, entity: &str, source: &str) -> Option<SeriesDesc> {
        Some(SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new(metric).ok()?,
                entity: EntityKey::parse(entity).ok()?,
                source: SourceName::new(source).ok()?,
            },
            unit: Unit::Count,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(1.0)?,
            counter_bits: None,
        })
    }

    /// The `perfy report` check (`tests/report.rs`, `no_link_image_html_or_emphasis_comes_from_the_data`) over random
    /// answers: no link, image, HTML, emphasis, raw control or bidirectional character comes from data, and the
    /// report stays bounded.
    #[test]
    fn no_link_image_html_or_control_comes_from_random_answers() {
        perfy_testkit::check("hwreport-markdown", 2000, |rng, _| {
            let reasons = ReasonCode::all();
            let mut sources = Vec::new();
            for i in 0..rng.below(24) {
                let reason = reasons
                    .get(rng.below(reasons.len() as u64) as usize)
                    .copied()
                    .unwrap_or(ReasonCode::NotPresent);
                let len = rng.below(1024) as usize;
                let detail = hostile(rng, len);
                let status = match rng.below(4) {
                    0 => SourceStatus::Ok,
                    1 => SourceStatus::Degraded { reason, detail },
                    2 => SourceStatus::Unavailable { reason, detail },
                    _ => SourceStatus::Disabled { reason },
                };
                let id = if rng.chance(0.5) {
                    ["pdh-cpu", "pawnio", "adlx", "nvml", "kraken"]
                        .get((i % 5) as usize)
                        .copied()
                        .unwrap_or("pdh")
                        .to_owned()
                } else {
                    format!("unknown-{i}")
                };
                sources.push(SourceEntry {
                    source: SourceName::new(&id).map_err(|e| format!("{e:?}"))?,
                    status,
                });
            }
            let status = StatusReply {
                state: ServiceState::Running,
                config_error: rng.chance(0.5),
                no_agent_in_session: rng.chance(0.5),
                sources,
            };
            let diagnostics = DiagnosticsReply {
                proto_version: 6,
                build_id: BuildId::new("0.1.0+test").map_err(|e| format!("{e:?}"))?,
                uptime_us: rng.next_u64(),
                last_stage_commit: None,
                db_bytes: 0,
                wal_bytes: 0,
                quick_check: QuickCheck::NotRun,
                providers: status
                    .sources
                    .iter()
                    .map(|e| ProviderDiag {
                        source: e.source.clone(),
                        status: e.status.clone(),
                        samples: u64::MAX,
                        cpu_time_us: 0,
                    })
                    .collect(),
                process_cpu_time_us: 0,
                working_set_bytes: 0,
                private_bytes: 0,
                stored_samples: 0,
                stored_sample_bytes: 0,
            };
            let series: Vec<SeriesDesc> = (0..rng.below(40))
                .filter_map(|i| {
                    desc(
                        ["cpu.busy", "gpu.temp_edge", "disk.read_bytes", "a_b.c_d"]
                            .get((i % 4) as usize)
                            .copied()
                            .unwrap_or("x"),
                        &format!("cpu/pkg0/ccd0/core{i}/lp{i}"),
                        ["pdh-cpu", "adlx", "only-in-catalogue"]
                            .get((i % 3) as usize)
                            .copied()
                            .unwrap_or("pdh"),
                    )
                })
                .collect();
            let keys = [
                "cpu.name",
                "gpu.0.name",
                "net.0.alias",
                "net.0.entity",
                "path.000.dir",
                "display.0.monitor",
                "bios.vendor",
                "x3d.driver",
            ];
            let mut items: Vec<InventoryItem> = Vec::new();
            for k in keys {
                if !rng.chance(0.8) {
                    continue;
                }
                let len = rng.below(1024) as usize;
                items.push(InventoryItem {
                    key: InventoryKey::new(k).map_err(|e| format!("{e:?}"))?,
                    value: hostile(rng, len),
                });
            }
            items.sort_by(|a, b| a.key.as_str().cmp(b.key.as_str()));
            let snapshot = InventorySnapshot {
                taken_at: Timestamp::from_secs(1_790_000_000),
                items,
            };
            let runtimes = vec![(hostile(rng, 40), RuntimeState::Refused(hostile(rng, 300)))];
            let nvml = NvmlState::Refused(hostile(rng, 300));
            let redactor = Redactor::new(Some("Jdoe"), Some("DESKTOP-ABC123"), &[]);
            let item_count = status.sources.len() * 2 + series.len() + snapshot.items.len() + 1;
            let text = render(&HardwareInput {
                agent_session: crate::ui::agent_session::AgentSession::Console,
                status: Ok(&status),
                diagnostics: Ok(&diagnostics),
                series: Ok(series.iter().collect()),
                inventory: Ok(Some(&snapshot)),
                runtimes: Some(&runtimes),
                nvml: Some(&nvml),
                windows: Err(hostile(rng, 200)),
                connected: rng.chance(0.5),
                generated: Timestamp::from_secs(1_790_000_100),
                version: "0.1.0-test",
                redactor: rng.chance(0.5).then_some(&redactor),
                extras: Extras::none(),
            });
            for bad in [
                "](", "http://", "https://", "www.", "\u{202e}", "\u{2066}", "\u{1b}", "\u{0}",
            ] {
                if text.contains(bad) {
                    return Err(format!("{bad:?} in the report"));
                }
            }
            for c in ['[', ']', '<', '>', '!', '`', '*', '_', '&'] {
                for (i, _) in text.match_indices(c) {
                    if !text.get(..i).is_some_and(|b| b.ends_with('\\')) {
                        return Err(format!("unescaped {c:?} at {i}"));
                    }
                }
            }
            let limit = 64 * 1024 + 4096 * item_count;
            if text.len() > limit {
                return Err(format!("{} bytes, more than {limit}", text.len()));
            }
            Ok(())
        });
    }

    /// Every fixed sentence passes the wording checks (ui.md §3.8.1): no planning id, code, tag or key. The lines
    /// that hold data (inventory facts, the table, the support rows' texts, checked in `ui::support`) are left out.
    #[test]
    fn every_fixed_sentence_is_plain_words() {
        let none = HardwareInput {
            agent_session: crate::ui::agent_session::AgentSession::Console,
            status: Err("why".to_owned()),
            diagnostics: Err("why".to_owned()),
            series: Err("why".to_owned()),
            inventory: Err("why".to_owned()),
            runtimes: None,
            nvml: None,
            windows: Err("why".to_owned()),
            connected: false,
            generated: Timestamp::from_secs(1_790_000_000),
            version: "0.1.0-test",
            redactor: None,
            extras: Extras::none(),
        };
        let status = StatusReply {
            state: ServiceState::Running,
            config_error: true,
            no_agent_in_session: true,
            sources: vec![SourceEntry {
                source: SourceName::new("nvml").expect("name"),
                status: SourceStatus::Unavailable {
                    reason: ReasonCode::NotPresent,
                    detail: String::new(),
                },
            }],
        };
        let series: Vec<SeriesDesc> = desc("cpu.busy", "sys", "pdh-cpu").into_iter().collect();
        let snapshot = InventorySnapshot {
            taken_at: Timestamp::from_secs(1_790_000_000),
            items: [
                ("bios.vendor", "Vendor"),
                ("path.000.dir", "C:\\x"),
                ("x3d.driver", "1.0"),
            ]
            .iter()
            .map(|(k, v)| InventoryItem {
                key: InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
        };
        let full = HardwareInput {
            agent_session: crate::ui::agent_session::AgentSession::Console,
            status: Ok(&status),
            diagnostics: Err("why".to_owned()),
            series: Ok(series.iter().collect()),
            inventory: Ok(Some(&snapshot)),
            runtimes: Some(&[]),
            nvml: None,
            windows: Ok("10.0.26100".to_owned()),
            connected: true,
            generated: Timestamp::from_secs(1_790_000_000),
            version: "0.1.0-test",
            redactor: None,
            extras: Extras::none(),
        };
        for text in [render(&none), render(&full)] {
            let mut facts = false;
            for line in text.lines() {
                if line.starts_with("## ") {
                    facts = line == "## Inventory";
                }
                let data = line.starts_with('#')
                    || line.starts_with('|')
                    || line.starts_with("  - ")
                    || (facts && line.starts_with("- "));
                if data {
                    continue;
                }
                // The option name is the command line's, not a sentence word.
                let line = line.replace("--no-redact", "");
                let problems = perfy_analyze::advice::words::problems(&line);
                assert!(problems.is_empty(), "{line:?}: {problems:?}");
            }
        }
    }

    /// LE-11: the last-known names the service appends (`gone.*`) are not facts of the snapshot: the Inventory
    /// section neither lists nor counts them.
    #[test]
    fn last_known_names_are_not_listed_as_inventory_facts() {
        let snapshot = InventorySnapshot {
            taken_at: Timestamp::from_secs(1_790_000_000),
            items: [
                ("bios.vendor", "Vendor"),
                ("gone.gpu.0.device", "1002:13C0"),
                ("gone.gpu.0.name", "AMD Radeon 780M Graphics"),
                ("gone.net.0.alias", "USB Ethernet"),
            ]
            .iter()
            .map(|(k, v)| InventoryItem {
                key: InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
        };
        let text = render(&HardwareInput {
            agent_session: crate::ui::agent_session::AgentSession::Console,
            status: Err("why".to_owned()),
            diagnostics: Err("why".to_owned()),
            series: Err("why".to_owned()),
            inventory: Ok(Some(&snapshot)),
            runtimes: None,
            nvml: None,
            windows: Err("why".to_owned()),
            connected: true,
            generated: Timestamp::from_secs(1_790_000_000),
            version: "0.1.0-test",
            redactor: None,
            extras: Extras::none(),
        });
        assert!(text.contains("1 fact listed"), "{text}");
        for absent in ["gone", "780M", "USB Ethernet"] {
            assert!(!text.contains(absent), "{absent}: {text}");
        }
    }
}
