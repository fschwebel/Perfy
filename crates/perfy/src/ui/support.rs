//! Hardware support (docs/design/ui.md §3.8.1, DEC-151): what Perfy reads of each component of this computer, as
//! Supported, Partial, Not supported, None (no such device) or Not checked (cannot be judged now), with one line
//! per missing or unchecked part and its reason in words.
//!
//! [`assess`] is a pure function of what the window already receives ([`Input::from_model`]): each source's merged
//! status and reason code, the catalogue's series (metric, source) and the inventory facts. No wire change. The card
//! of Components and the line on Now draw it (`pages::components`, `pages::support`). Every fact is read without indexing or
//! unchecked arithmetic, and shown through `perfy_model::sanitize::text` (AGENTS.md §15).

use crate::ui::agent_session::AgentSession;
use crate::ui::source_names;
use perfy_analyze::advice::cpus;
use perfy_model::board::{intel_msr, kraken, nct6687, zen_thermal};
use perfy_model::status::{ReasonCode, SourceStatus};
use std::collections::{BTreeMap, BTreeSet};

/// Longest device name or fact the card shows, in bytes.
const MAX_TEXT: usize = 120;
/// Most GPUs and drives the card names.
const MAX_DEVICES: usize = 8;
/// Most inventory indexes read per device kind (`gpu.N.*`, `disk.N.*`).
const MAX_INDEX: u32 = 64;

/// The rows of the CPU facts table checked against the vendor's data: the reference machine's (cpu-support.md
/// §3.1, advisor.md §6.4). Every other row says its own caveat ([`cpus::Provenance`]; the desktop rows are offline
/// knowledge, [`cpus::CAVEAT`]).
pub const CHECKED_CPU_FACTS: [&str; 1] = ["9950X3D"];

/// Whether Perfy's Intel CPU readings were checked on a real Intel CPU (a tester's report, cpu-support.md §8.4 T5).
pub const INTEL_READINGS_CHECKED: bool = false;

/// Whether Perfy's NVIDIA readings were checked on a GeForce card (compatibility.md §3.1: a tester). The probe read a
/// rented Tesla T4 on 2026-11-09; the stored series were not checked there.
pub const NVIDIA_READINGS_CHECKED: bool = false;

/// Whether Perfy's battery readings were checked on a real laptop (a tester's report, LAP-14; compatibility.md
/// section 1, DEC-151: Partial until then).
pub const BATTERY_READINGS_CHECKED: bool = false;

/// The line of a computer without a battery.
pub const NO_BATTERY: &str = "This computer has no battery.";

/// The text of a component that needs the inventory while the service has sent none.
pub const NO_INVENTORY: &str = "Not known yet: the service has not sent an inventory.";

/// The text of every component before the first status, and while the status was sent before the service published
/// its sources' statuses (`source_names::status_pending`, item 647: right after the service starts).
pub const NO_STATUS: &str = "Not known yet: waiting for the service's status.";

/// A component of the card, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Component {
    Cpu,
    Gpu,
    Memory,
    Board,
    Cooler,
    Storage,
    Network,
    Battery,
    Frames,
}

impl Component {
    pub const ALL: [Component; 9] = [
        Component::Cpu,
        Component::Gpu,
        Component::Memory,
        Component::Board,
        Component::Cooler,
        Component::Storage,
        Component::Network,
        Component::Battery,
        Component::Frames,
    ];

    /// The component's name: the title of its row on Components (`pages::components::SECTIONS`), also in Now's
    /// Hardware support notice, the summary, the accessible names and the hardware report (item 623, A-10 and
    /// R-B-06: the notice said "Board sensors" and the nodes "Cooler support" under the rows "BIOS and board" and
    /// "Cooling").
    pub fn title(self) -> &'static str {
        match self {
            Component::Cpu => "CPU",
            Component::Gpu => "GPU",
            Component::Memory => "Memory",
            Component::Board => "BIOS and board",
            Component::Cooler => "Cooling",
            Component::Storage => "Storage",
            Component::Network => "Network",
            Component::Battery => "Battery",
            Component::Frames => "Frame timing",
        }
    }

    /// The prefix of its line keys (stored with a dismissal of the Now line).
    pub fn key(self) -> &'static str {
        match self {
            Component::Cpu => "cpu",
            Component::Gpu => "gpu",
            Component::Memory => "memory",
            Component::Board => "board",
            Component::Cooler => "cooler",
            Component::Storage => "storage",
            Component::Network => "network",
            Component::Battery => "battery",
            Component::Frames => "frames",
        }
    }
}

/// The state of a component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Every source Perfy has for this kind of hardware delivers, on checked knowledge.
    Supported,
    /// A source Perfy has for this kind of hardware is missing, or a part runs on unchecked knowledge.
    Partial,
    /// The device is there and Perfy has no reader for it.
    NotSupported,
    /// This computer has no such device: not a limitation.
    Absent,
    /// It cannot be judged now (no status or inventory yet, a source in a passing state).
    NotChecked,
    /// Its only source is switched off (Perfy's safety check, or the configuration; DEC-166): not a limitation of
    /// Perfy's support, so not counted as partial.
    Off,
}

impl State {
    /// The word the card shows.
    pub fn word(self) -> &'static str {
        match self {
            State::Supported => "Supported",
            State::Partial => "Partial",
            State::NotSupported => "Not supported",
            State::Absent => "None",
            State::NotChecked => "Not checked",
            State::Off => "Off",
        }
    }

    /// Partial and Not supported: what the summary and the Now line name.
    pub fn is_limit(self) -> bool {
        matches!(self, State::Partial | State::NotSupported)
    }
}

/// What a line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// A reading Perfy has for this kind of hardware that is not read here: a limitation.
    Missing,
    /// A part that runs on knowledge not checked on such hardware: a limitation.
    Unchecked,
    /// A source in a passing state (no agent, hung, bus busy): not a limitation.
    NotNow,
    /// Information (no such device, a source an older service does not report): not a limitation.
    Note,
    /// A source switched off (DEC-166): not a limitation; the Sources table says how to turn it back on.
    Off,
}

impl LineKind {
    pub fn is_limit(self) -> bool {
        matches!(self, LineKind::Missing | LineKind::Unchecked)
    }
}

/// One line under a component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Stable within a version: `cpu.ccd`, `gpu.adlx`.
    pub key: String,
    pub kind: LineKind,
    pub text: String,
}

/// One component of the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub component: Component,
    pub state: State,
    /// The device it names from the inventory ("AMD Ryzen 9 9950X3D 16-Core Processor"); empty when none.
    pub device: String,
    pub lines: Vec<Line>,
    /// The sources its rule asked, in the order asked, each once: what Components lists under "What Perfy reads"
    /// (DEC-212). Not part of the hardware report.
    pub sources: Vec<String>,
    /// Why a Not checked component cannot be judged now, for the one-line reason of its closed row on Components (item
    /// 623, R-B-15). Made with the line of [`Row::lines`] that says it in full; `None` in every other state, and when no
    /// line says why.
    pub why_not_checked: Option<WhyNotChecked>,
}

/// Why a component is Not checked ([`Row::why_not_checked`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhyNotChecked {
    /// The cause of a passing state ("the Perfy agent is not running in this session."), which the row gives after
    /// what it shows: a source's state does not say whether its values, or another source's, are read.
    Passing(String),
    /// A sentence of its own: the wait for the first status or the inventory, a source an older service does not
    /// report.
    Said(String),
}

impl WhyNotChecked {
    /// The line of a row that shows a current value (`shows_a_value`: "Partly read now: ...") or none ("Not read now:
    /// ...").
    pub fn text(&self, shows_a_value: bool) -> String {
        match self {
            WhyNotChecked::Passing(why) if shows_a_value => format!("Partly read now: {why}"),
            WhyNotChecked::Passing(why) => format!("Not read now: {why}"),
            WhyNotChecked::Said(text) => text.clone(),
        }
    }
}

/// The card: one row per [`Component::ALL`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Support {
    pub rows: Vec<Row>,
    /// Whether another source than the Ryzen Master SDK gives Tctl ([`tctl_elsewhere`]): the SDK's list of what it
    /// reads leaves Tctl out then, on Components and on Now's CPU card alike (item 623, A-17, R-B-21).
    pub tctl_elsewhere: bool,
}

impl Support {
    /// The row of `component`.
    pub fn row(&self, component: Component) -> Option<&Row> {
        self.rows.iter().find(|r| r.component == component)
    }

    /// Whether any component is Partial or Not supported.
    pub fn has_limit(&self) -> bool {
        self.rows.iter().any(|r| r.state.is_limit())
    }

    /// The keys of every limitation line, what a dismissal of the Now line stores.
    pub fn limit_keys(&self) -> BTreeSet<String> {
        self.rows
            .iter()
            .flat_map(|r| &r.lines)
            .filter(|l| l.kind.is_limit())
            .map(|l| l.key.clone())
            .collect()
    }

    /// "4 of the 6 components of this PC supported; partial: CPU, GPU; not on this computer: Cooling"; "All 6
    /// components of this PC are supported" (item 458 (h): it read "6 of 8 components supported; not on this
    /// computer: Battery, Cooler"); "Not checked now: CPU, ..." when no component could be checked (LE-28: without a
    /// service it read "0 of 8 components supported").
    pub fn summary(&self) -> String {
        let named = |state: State| {
            self.rows
                .iter()
                .filter(|r| r.state == state)
                .map(|r| r.component.title())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let supported = self
            .rows
            .iter()
            .filter(|r| r.state == State::Supported)
            .count();
        if !self.rows.is_empty() && self.rows.iter().all(|r| r.state == State::NotChecked) {
            return format!("Not checked now: {}", named(State::NotChecked));
        }
        if self.rows.is_empty() {
            return "No component checked".to_owned();
        }
        let present = self
            .rows
            .iter()
            .filter(|r| r.state != State::Absent)
            .count();
        if present > 0 && supported == present {
            return if present == 1 {
                "The one component of this PC is supported".to_owned()
            } else {
                format!("All {present} components of this PC are supported")
            };
        }
        let mut parts = vec![format!(
            "{supported} of the {present} components of this PC supported"
        )];
        for (state, label) in [
            (State::Partial, "partial"),
            (State::NotSupported, "not supported"),
            (State::Off, "off"),
            (State::NotChecked, "not checked now"),
            (State::Absent, "not on this computer"),
        ] {
            let names = named(state);
            if !names.is_empty() {
                parts.push(format!("{label}: {names}"));
            }
        }
        parts.join("; ")
    }

    /// The text of the Now line, `None` while nothing is Partial or Not supported: "Hardware support: CPU
    /// partial, BIOS and board not supported. ...".
    pub fn notice(&self) -> Option<String> {
        let limited: Vec<String> = self
            .rows
            .iter()
            .filter(|r| r.state.is_limit())
            .map(|r| {
                format!(
                    "{} {}",
                    r.component.title(),
                    r.state.word().to_ascii_lowercase()
                )
            })
            .collect();
        if limited.is_empty() {
            return None;
        }
        Some(format!(
            "Hardware support: {}. Some readings are missing or unchecked on this computer; Components says \
             which and why.",
            limited.join(", ")
        ))
    }
}

/// Whether a row has something a lesson of Know your PC explains (its "Why?", DEC-157): a limitation (Partial,
/// Not supported), a source switched off (DEC-166), or a missing, unchecked or switched-off part.
pub fn explains(row: &Row) -> bool {
    row.state.is_limit()
        || row.state == State::Off
        || row.lines.iter().any(|l| {
            matches!(
                l.kind,
                LineKind::Missing | LineKind::Unchecked | LineKind::Off
            )
        })
}

/// The network adapters (`net/{guid}`) of `model` with a current reading ([`Input::connected_nets`]): the one part
/// of the assessment's input that follows the live data, so the model keeps an assessment while this set and its
/// status, catalogue and inventory stay the same (`Model::support`).
pub fn connected_nets(model: &crate::ui::model::Model) -> Option<BTreeSet<String>> {
    model.latest_tick.map(|_| {
        model
            .series
            .values()
            .filter(|s| s.desc.key.entity.kind() == "net" && model.recently_valid(s.id))
            .map(|s| s.desc.key.entity.as_str().to_owned())
            .collect()
    })
}

/// The (metric, source) pairs with a current value of the sources that the status says are Degraded
/// ([`Input::degraded_values`]), by the test of the rows' values (`components::current`). Empty, without a look at the
/// series, while no source is Degraded; so that the assessment is kept as [`connected_nets`] says.
pub fn degraded_values(model: &crate::ui::model::Model) -> BTreeSet<(String, String)> {
    let degraded: Vec<&str> = model
        .status
        .iter()
        .flat_map(|s| &s.sources)
        .filter(|e| matches!(e.status, SourceStatus::Degraded { .. }))
        .map(|e| e.source.as_str())
        .collect();
    if degraded.is_empty() {
        return BTreeSet::new();
    }
    model
        .series
        .values()
        .filter(|s| degraded.contains(&s.desc.key.source.as_str()))
        .filter(|s| crate::ui::pages::components::current(model, s))
        .map(|s| (s.metric().to_owned(), s.desc.key.source.as_str().to_owned()))
        .collect()
}

/// What the assessment reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Input {
    /// The merged status of each source (`pages::sensors::merged_sources`); `None` before the first status.
    pub statuses: Option<BTreeMap<String, SourceStatus>>,
    /// The service's state in the same status; `None` before the first status. With the number of sources listed,
    /// it tells a status sent before the service published its sources' statuses ([`Input::known_statuses`]).
    pub service_state: Option<perfy_wire::ui::ServiceState>,
    /// (metric, source) of every series of the catalogue.
    pub series: BTreeSet<(String, String)>,
    /// The inventory facts; `None` while the service has sent none.
    pub facts: Option<BTreeMap<String, String>>,
    /// The network adapters (`net/{guid}`) with a current reading: connected now (the service reads an adapter only
    /// while it is up, LD-09); `None` while the window has no live data.
    pub connected_nets: Option<BTreeSet<String>>,
    /// The (metric, source) pairs with a current value of the Degraded sources ([`degraded_values`]): such a source
    /// keeps its series in the catalogue and may give none of them a value, which tells "partly read now" from "not read
    /// now" in its line. `None` for a report, made without live data: "partly read now".
    pub degraded_values: Option<BTreeSet<(String, String)>>,
    /// The status says that no agent runs in the console session (`StatusReply::no_agent_in_session`): an agent
    /// source it does not list is not read now for that reason (`source_names::unlisted`).
    pub no_agent_in_session: bool,
    /// Whether the window's session is the one whose agent the collector counts: the words of the same state
    /// (item 565); the console session for a report made without a window.
    pub agent_session: crate::ui::agent_session::AgentSession,
}

impl Input {
    /// The input of the service's answers, as the window and `perfy report --hardware` hold them: the merged status
    /// of each source, the catalogue's (metric, source) pairs and the inventory facts; no live data
    /// (`connected_nets` is `None`).
    pub fn from_replies(
        status: Option<&perfy_wire::ui::StatusReply>,
        series: impl IntoIterator<Item = (String, String)>,
        inventory: Option<&perfy_wire::ui::InventorySnapshot>,
    ) -> Input {
        Input {
            statuses: status.map(|s| {
                crate::ui::pages::sensors::merged_sources(&s.sources)
                    .into_iter()
                    .map(|e| (e.source.as_str().to_owned(), e.status))
                    .collect()
            }),
            service_state: status.map(|s| s.state),
            series: series.into_iter().collect(),
            facts: inventory.map(crate::ui::facts::from_snapshot),
            connected_nets: None,
            degraded_values: None,
            no_agent_in_session: status.is_some_and(|s| s.no_agent_in_session),
            agent_session: crate::ui::agent_session::AgentSession::default(),
        }
    }

    /// The input of the window's model.
    pub fn from_model(model: &crate::ui::model::Model) -> Input {
        let mut input = Input::from_replies(
            model.status.as_ref(),
            model
                .series
                .values()
                .map(|i| (i.metric().to_owned(), i.desc.key.source.as_str().to_owned())),
            model.inventory.as_ref().and_then(Option::as_ref),
        );
        input.connected_nets = connected_nets(model);
        input.degraded_values = Some(degraded_values(model));
        input.agent_session = model.agent_session;
        input
    }

    /// The input with every fact value `v` of key `k` replaced by `f(k, v)` (the report's redaction,
    /// `Redactor::inventory_value`); keys, order, statuses, series and adapters unchanged.
    pub fn map_facts(mut self, f: impl Fn(&str, &str) -> String) -> Input {
        if let Some(facts) = self.facts.as_mut() {
            for (k, v) in facts.iter_mut() {
                *v = f(k, v);
            }
        }
        self
    }

    /// The status of each source when the service has published them: `None` before the first status, and for a
    /// status sent before the service published its sources' statuses (`source_names::status_pending`, item 647),
    /// whose missing entries say nothing about any source.
    pub fn known_statuses(&self) -> Option<&BTreeMap<String, SourceStatus>> {
        self.statuses.as_ref().filter(|s| {
            !self.service_state.is_some_and(|state| {
                source_names::status_pending(state, s.len(), self.agent_session)
            })
        })
    }

    /// The value of fact `key`, trimmed, `None` when absent or blank ([`crate::ui::facts::fact`]).
    pub fn fact(&self, key: &str) -> Option<&str> {
        crate::ui::facts::fact(self.facts.as_ref(), key)
    }

    fn has(&self, source: &str, wants: &dyn Fn(&str) -> bool) -> bool {
        self.series.iter().any(|(m, s)| s == source && wants(m))
    }

    /// Whether the Degraded `source` gives a current value of the series `wants` accepts; true without live data.
    fn gives(&self, source: &str, wants: &dyn Fn(&str) -> bool) -> bool {
        self.degraded_values
            .as_ref()
            .is_none_or(|v| v.iter().any(|(m, s)| s == source && wants(m)))
    }
}

/// What one source gives for a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Got {
    /// Ok, with the rule's series.
    Delivers,
    /// Degraded, with the rule's series: the reason, the GPU sample state the agent's GPU source reports with it
    /// (item 309, `source_names::GpuSample`), and whether one of the series has a current value ([`Input::gives`]).
    Degraded {
        reason: ReasonCode,
        sample: Option<source_names::GpuSample>,
        gives: bool,
    },
    /// Ok without the rule's series.
    Silent,
    /// Not read: why, as a sentence.
    Missing(String),
    /// This computer has no such device.
    Absent,
    /// A passing state: why, as a sentence.
    NotNow(String),
    /// The status does not list the source, and nothing known says why (`source_names::Unlisted::NotInThisService`).
    Unlisted,
    /// Switched off (DEC-166): by Perfy's safety check (`stop`), else in the configuration.
    Off { stop: bool },
}

/// The device sources whose `NotPresent` means that this computer has no such device.
const DEVICE_SOURCES: [&str; 5] = ["kraken", "nvme", "ata", "wlan", "battery"];

/// The sources whose `NotPresent` means that the hardware they read is not in this computer although the component
/// may be ([`LIBRARY_FINDS_NO_GPU`]: no GPU of the library's vendor; [`NO_ENERGY_METER`]; the Ryzen Master SDK's
/// folder, which setup configures on an AMD CPU only, item 211): counted as no device in the source summaries
/// (DEC-167), but not [`Got::Absent`] for the Hardware support card, which asks the GPU libraries only for a GPU of
/// their vendor, the Ryzen Master SDK only on an AMD CPU, and keeps the energy meter's line. `pdh-tz` (the ACPI
/// thermal zones, item 241) is the same: most desktops have no zone, and the board row says nothing about them
/// then (item 622).
const NO_HARDWARE_SOURCES: [&str; 6] = ["nvml", "adlx", "adl", "emi", "rmsdk", "pdh-tz"];

/// Whether `status` says that this computer has no such device: Unavailable with `NotPresent` from a device source
/// or from a GPU library or the energy meter that finds no hardware (DEC-167). The source summaries of About and of
/// the hardware report count these apart from the sources that are not Ok; Degraded, Off, every
/// other reason and the `NotPresent` of any other source (PawnIO or PresentMon not installed) stay not Ok.
pub fn no_device(source: &str, status: &SourceStatus) -> bool {
    matches!(
        status,
        SourceStatus::Unavailable {
            reason: ReasonCode::NotPresent,
            ..
        }
    ) && (DEVICE_SOURCES.contains(&source) || NO_HARDWARE_SOURCES.contains(&source))
}

/// Why the agent's GPU library `source` (`adlx` and `adl`: AMD's; `nvml`: NVIDIA's) is not used on this computer
/// (DEC-248): "no AMD GPU" or "no NVIDIA GPU", when the inventory lists GPUs and each has a known vendor, none the library's
/// (PCI vendor ID of `gpu.N.device`, as the Hardware support card asks a library only for a GPU of its vendor), and
/// the library's own state (`status`, [`crate::ui::pages::sensors::shown_status`]) is Ok, the missing device of
/// [`no_device`] or one of [`NO_AGENT_TO_RUN`]. A library that fails for another reason is not hidden by this, and
/// nothing is said while the inventory is missing or lists no GPU. The agent lists each library as Ok whether or not
/// its GPU exists, so the reports said "ok" for a library with nothing to read; item 623 (R-B-22): without an agent,
/// About counted such a library among the sources that need the agent, which would find nothing for it to read.
pub fn unused_gpu_library(
    source: &str,
    status: &SourceStatus,
    inventory: Option<&perfy_wire::ui::InventorySnapshot>,
) -> Option<&'static str> {
    let (vendor, why) = match source {
        "adlx" | "adl" => (AMD, "no AMD GPU"),
        "nvml" => (NVIDIA, "no NVIDIA GPU"),
        _ => return None,
    };
    let no_agent = status
        .reason()
        .is_some_and(|r| NO_AGENT_TO_RUN.contains(&r));
    if !(status.is_ok() || no_device(source, status) || no_agent) {
        return None;
    }
    let input = Input::from_replies(None, std::iter::empty(), inventory);
    let gpus = gpu_list(&input);
    // A GPU whose vendor is not known may be of either vendor: then nothing is claimed (R431-F05).
    let known = gpus.iter().all(|g| g.vendor.is_some());
    (!gpus.is_empty() && known && gpus.iter().all(|g| g.vendor != Some(vendor))).then_some(why)
}

/// The reasons of an agent source that no agent runs to read: the vendor check of [`unused_gpu_library`] comes
/// before them.
const NO_AGENT_TO_RUN: [ReasonCode; 3] = [
    ReasonCode::NoAgentInSession,
    ReasonCode::NoUserLoggedOn,
    ReasonCode::NeedsUserSession,
];

/// The reasons of a passing state: nothing to report.
const PASSING: [ReasonCode; 9] = [
    ReasonCode::NoAgentInSession,
    ReasonCode::NoUserLoggedOn,
    ReasonCode::NeedsElevation,
    ReasonCode::NeedsUserSession,
    ReasonCode::Hung,
    ReasonCode::Panicked,
    ReasonCode::Contended,
    ReasonCode::Transient,
    ReasonCode::PartRestarting,
];

/// The steps that open Perfy's setup from the window (item 619, R-B-05, decided 2026-12-28): About's Installation
/// card shows Change components to every account and starts the setup with Windows' "runas" verb, which asks an
/// administrator to approve (an administrator's consent, or a standard account's administrator credentials); the
/// setup's maintenance page then enables its check boxes. Where User Account Control is off, Windows asks a standard
/// account nothing; the page then disables its choices and names an administrator's account (735).
macro_rules! open_setup {
    () => {
        "press Change components on About, under Installation; Windows will ask for an administrator's approval. \
         In Perfy's setup, "
    };
}
pub const OPEN_SETUP: &str = open_setup!();

/// What follows once the hardware sensors service runs: the readings, or the line's reason why not. The service can
/// run and still read nothing for this line (a prerequisite installed after the service, an unsupported board or
/// chip); the line then gives that reason (`classify`: `PAWNIO_MISSING`, `RMSDK_MISSING`, About's sentences).
macro_rules! readings_follow {
    () => {
        "these readings will then appear on their own, or this line will say why they cannot be read."
    };
}
pub const READINGS_FOLLOW: &str = readings_follow!();

/// The sentence of an optional part that is not installed, with how to add it and what follows. The names are the
/// setup's (item 211, DEC-194): the check boxes Hardware sensors service and Frame timing, and the button Change
/// components of its maintenance page. What follows is read from the setup's custom actions: adding either
/// component restarts a running Perfy service (`perfy_setup` `jobs::broker_on` and `jobs::frametiming_on`), whose
/// start queries the service manager for the hardware sensors service and opens its connection (`perfy-collector`
/// `broker_client::service_providers`), and the window reconnects on its own. No delay is stated: the time to the
/// first reading adds the helpers' start, which no constant bounds.
///
/// The two sentences of a broker source listed as not connected: the service lists the broker's sources only when
/// the service manager says that the broker service is installed, so it is installed and not running (Repair starts
/// it again), or, on a console host given `--broker-pipe`, absent. The setup shows the hardware sensors box
/// whenever the service is installed. The window cannot tell whether PawnIO or the SDK is there while the service
/// does not run, so the sentence promises the readings or the line's reason ([`READINGS_FOLLOW`]).
pub const BROKER_FOR_PAWNIO: &str = concat!(
    "Perfy's hardware sensors service is not installed or not running; Perfy reads this through it and PawnIO. To \
     add or start it, ",
    open_setup!(),
    "tick Hardware sensors service and press Change components, or press Repair if it is ticked already. Once it \
     runs, ",
    readings_follow!()
);
pub const BROKER_FOR_RMSDK: &str = concat!(
    "Perfy's hardware sensors service is not installed or not running; Perfy reads this through it and the Ryzen \
     Master SDK. To add or start it, ",
    open_setup!(),
    "tick Hardware sensors service and press Change components, or press Repair if it is ticked already. Once it \
     runs, ",
    readings_follow!()
);
/// The sentence of a broker source the status does not list: once the service has published its sources' statuses,
/// it leaves them out only when the service manager says that the broker service is not installed, and a console
/// host of this build lists them always (`source_names::BROKER_SOURCES`, item 619); a status sent before that first
/// publication lists no source and gives [`NO_STATUS`] instead (`source_names::status_pending`, item 647). The
/// setup shows its hardware sensors box when PawnIO is installed, or AMD's SDK on an AMD CPU (`PERFY_SENSORS_FOUND`,
/// installer/perfy.wxs), so the box can show while this line's own prerequisite is missing; and it configures the
/// service for PawnIO only when PawnIO is there
/// (`SetPerfyPawnioDefault`; PawnIO installed later needs the box unticked and ticked again, docs/install.md section
/// 4). Each sentence therefore asks for its own prerequisite first. The Ryzen Master SDK's rows are those of an AMD
/// CPU only.
pub const BROKER_MISSING: &str = concat!(
    "Perfy's hardware sensors service is not installed; Perfy reads this through it and PawnIO. Install PawnIO \
     first if it is not installed. Then, to add the service, ",
    open_setup!(),
    "tick Hardware sensors service and press Change components. The setup will restart Perfy's service, and ",
    readings_follow!()
);
pub const BROKER_MISSING_FOR_RMSDK: &str = concat!(
    "Perfy's hardware sensors service is not installed; Perfy reads this through it and the Ryzen Master SDK. \
     Install the Ryzen Master SDK first if it is not installed. Then, to add the service, ",
    open_setup!(),
    "tick Hardware sensors service and press Change components. The setup will restart Perfy's service, and ",
    readings_follow!()
);
pub const PAWNIO_MISSING: &str =
    "PawnIO is not installed or its driver is not running; installing PawnIO adds this.";
/// Item 623 (A-17, R-B-21): the display name, then once AMD's product name, which the reader looks for to install it.
pub const RMSDK_MISSING: &str = "The Ryzen Master SDK (AMD's Ryzen Master Monitoring SDK) is not installed; installing it \
                                 adds this.";
/// The Frame timing box shows in every maintenance run of the setup.
pub const PRESENTMON_MISSING: &str = concat!(
    "PresentMon, the Frame timing component of Perfy's setup, is not installed. To add it, ",
    open_setup!(),
    "tick Frame timing and press Change components. The setup will restart Perfy's service, and Perfy will then \
     read the frame rates of games."
);
pub const NO_ENERGY_METER: &str = "Windows has no energy meter for this CPU.";
pub const LIBRARY_FINDS_NO_GPU: &str = "Its library finds no GPU of this vendor.";
/// Why `source` is not read for `reason`, and whether it is a passing state or no such device. The sentences are
/// About's (`source_names::source_reason_sentence`, item 496) unless an optional part is not installed.
fn classify(session: AgentSession, source: &str, reason: ReasonCode) -> Got {
    use ReasonCode::*;
    // #153: the SDK's reads failing names the likely cause seen on 2026-11-06 (#148).
    if source == "rmsdk" && matches!(reason, Transient | CrashLoop) {
        let text = format!(
            "{} {RMSDK_AMD_CLIENT}",
            source_names::source_reason_sentence_in(session, source, reason)
        );
        return if PASSING.contains(&reason) {
            Got::NotNow(text)
        } else {
            Got::Missing(text)
        };
    }
    if PASSING.contains(&reason) {
        return Got::NotNow(source_names::source_reason_sentence_in(
            session, source, reason,
        ));
    }
    // A listed Kraken that has sent no status report (`perfy_agent::cooler`): not an error, nothing to install.
    if source == "kraken" && reason == NotSupported {
        return Got::NotNow(KRAKEN_SILENT.to_owned());
    }
    // Item 496: `VendorRuntimeMissing` is a Visual C++ runtime file missing from System32, not the vendor's software
    // (`perfy_win::vendor::Refusal::RuntimeMissing`); it has About's sentence, which says so.
    let text = match (source, reason) {
        (s, NotPresent) if DEVICE_SOURCES.contains(&s) => return Got::Absent,
        ("pawnio", BrokerNotRunning) => BROKER_FOR_PAWNIO,
        ("rmsdk", BrokerNotRunning) => BROKER_FOR_RMSDK,
        ("pawnio", NotPresent | DriverNotRunning) => PAWNIO_MISSING,
        ("rmsdk", NotPresent | DriverNotRunning) => RMSDK_MISSING,
        ("presentmon", NotPresent) => PRESENTMON_MISSING,
        ("adlx" | "adl" | "nvml", NotPresent) => LIBRARY_FINDS_NO_GPU,
        ("emi", NotPresent) => NO_ENERGY_METER,
        (_, r) => {
            return Got::Missing(source_names::source_reason_sentence_in(session, source, r));
        }
    };
    Got::Missing(text.to_owned())
}

/// What `source` gives for the series `wants` accepts.
fn got(input: &Input, source: &str, wants: &dyn Fn(&str) -> bool) -> Got {
    let Some(statuses) = input.known_statuses() else {
        return Got::NotNow(NO_STATUS.to_owned());
    };
    let Some(status) = statuses.get(source) else {
        // T4-UI: the cause of a missing entry from what is known; "this version of the service" only otherwise.
        return match source_names::unlisted(source, input.no_agent_in_session, input.agent_session)
        {
            source_names::Unlisted::NoAgent => {
                Got::NotNow(input.agent_session.no_agent_sentence().to_owned())
            }
            source_names::Unlisted::BrokerNotInstalled if source == "rmsdk" => {
                Got::Missing(BROKER_MISSING_FOR_RMSDK.to_owned())
            }
            source_names::Unlisted::BrokerNotInstalled => Got::Missing(BROKER_MISSING.to_owned()),
            source_names::Unlisted::NotReadByConsoleHost => {
                Got::Missing(source_names::CONSOLE_NOT_NATIVE.to_owned())
            }
            source_names::Unlisted::NotInThisService => Got::Unlisted,
        };
    };
    // Item 619: a broker source on a console host without --broker-pipe (not the service's settings file, which
    // reports the same reason), or whose service could not query the service manager (not a stopped service).
    if let Some(link) = source_names::broker_link(source, status) {
        return Got::Missing(link.sentence().to_owned());
    }
    let has = input.has(source, wants);
    // Item 309: the agent's GPU sources share the agent's merged status; each is judged by its own state
    // (`source_names::own_status`, decided 2026-11-18), so an AMD GPU's frozen sample does not make the NVIDIA
    // readings, or ADL's memory controller load, partly read (review M1). A timestamp the driver does not keep is Ok
    // with a note.
    let shown = crate::ui::pages::sensors::shown_status(source, status);
    // DEC-166: a source switched off is one cause, not a limitation of each component it feeds; a GPU vendor switched
    // off by its own part of the agent's merged status too (item 339).
    if crate::ui::tone::standing(&shown) == crate::ui::tone::Standing::Off {
        return Got::Off {
            stop: crate::ui::tone::safety_stop(&shown),
        };
    }
    let detail = crate::ui::off::detail(status);
    let sample = match source_names::gpu_share(source, &detail) {
        source_names::GpuShare::Own(part) => part.gpu_sample().map(|(s, _)| s),
        _ => None,
    };
    match (&*shown, sample) {
        (SourceStatus::Ok, Some(source_names::GpuSample::Undated)) if has => Got::Degraded {
            reason: ReasonCode::NotSupported,
            sample,
            gives: true,
        },
        (SourceStatus::Ok, _) if has => Got::Delivers,
        (SourceStatus::Ok, _) => Got::Silent,
        (SourceStatus::Degraded { reason, .. }, _) if has => Got::Degraded {
            reason: *reason,
            sample,
            gives: input.gives(source, wants),
        },
        (
            SourceStatus::Degraded { reason, .. }
            | SourceStatus::Unavailable { reason, .. }
            | SourceStatus::Disabled { reason },
            _,
        ) => classify(input.agent_session, source, *reason),
    }
}

/// The rule's name for what a source reads ("CCD temperatures") and the key of its line.
struct Item<'a> {
    key: &'a str,
    what: String,
}

fn item(key: &str, what: impl Into<String>) -> Item<'_> {
    Item {
        key,
        what: what.into(),
    }
}

/// The cause `why` of `source` after "Not read now: " (item 623, R-B-15): its first sentence, with Perfy's reading of
/// the source ([`source_names::reading`]) where it says "It" (the row's name stands above, so "It" would read as the
/// component, and the source's name as the device or driver that failed), and with its first letter in lower case
/// unless it starts with a name. The line of the open row holds `why` whole.
fn short_cause(source: &str, why: &str) -> String {
    let first = why.split_inclusive(". ").next().unwrap_or(why).trim_end();
    if let Some(rest) = first.strip_prefix("It ") {
        return format!("{} {rest}", source_names::reading(source));
    }
    let word = first.split(' ').next().unwrap_or_default();
    if matches!(word, "A" | "Another" | "No" | "The" | "This") {
        let mut chars = first.chars();
        return chars.next().map_or_else(String::new, |c| {
            c.to_lowercase().chain(chars).collect::<String>()
        });
    }
    first.to_owned()
}

/// One component's lines and state while its rule runs.
struct Builder<'a> {
    input: &'a Input,
    component: Component,
    device: String,
    lines: Vec<Line>,
    sources: Vec<String>,
    delivered: bool,
    absent: bool,
    not_supported: bool,
    /// The first passing state's cause and the first source an older service does not report, for
    /// [`Row::why_not_checked`].
    passing: Option<String>,
    unlisted: Option<String>,
}

/// The component a source mainly reads, where an off source's line says why (the others name it in short).
pub fn home(source: &str) -> Option<Component> {
    match source {
        "pawnio" => Some(Component::Board),
        "rmsdk" | "emi" | "pdh-cpu" => Some(Component::Cpu),
        "adlx" | "adl" | "nvml" | "d3dkmt" => Some(Component::Gpu),
        "pdh-mem" => Some(Component::Memory),
        "kraken" => Some(Component::Cooler),
        "nvme" | "ata" => Some(Component::Storage),
        "iphlp" | "wlan" => Some(Component::Network),
        "presentmon" => Some(Component::Frames),
        "battery" => Some(Component::Battery),
        _ => None,
    }
}

impl<'a> Builder<'a> {
    fn new(input: &'a Input, component: Component) -> Builder<'a> {
        Builder {
            input,
            component,
            device: String::new(),
            lines: Vec::new(),
            sources: Vec::new(),
            delivered: false,
            absent: false,
            not_supported: false,
            passing: None,
            unlisted: None,
        }
    }

    /// Notes the cause of a passing line for [`Row::why_not_checked`], the first one kept.
    fn note_passing(&mut self, source: &str, why: &str) {
        if self.passing.is_none() {
            self.passing = Some(short_cause(source, why));
        }
    }

    fn line(&mut self, key: &str, kind: LineKind, text: String) {
        self.lines.push(Line {
            key: format!("{}.{key}", self.component.key()),
            kind,
            text,
        });
    }

    /// What `source` gives, without a line; the source is noted as one the rule asked.
    fn probe(&mut self, source: &str, wants: &dyn Fn(&str) -> bool) -> Got {
        if !self.sources.iter().any(|s| s == source) {
            self.sources.push(source.to_owned());
        }
        got(self.input, source, wants)
    }

    /// The line of `got` for `item` of `source` (none while it delivers).
    fn report(&mut self, got: &Got, source: &str, item: Item<'_>) {
        let name = source_names::display_name(source);
        let what = item.what;
        match got {
            Got::Delivers => self.delivered = true,
            // Item 309: a frozen GPU sample is a passing state whose values are withheld until they change; a
            // timestamp the driver does not keep leaves every value read, which is no limitation.
            Got::Degraded {
                sample: Some(state),
                gives,
                ..
            } => {
                self.delivered = true;
                // Review M2: the GPU rule lists the discrete GPUs only, and the agent names a GPU by its place in
                // ADLX's list; with several AMD GPUs, the frozen one may be another than the one this line names.
                let several = gpu_list(self.input)
                    .iter()
                    .filter(|g| g.vendor == Some(AMD))
                    .count()
                    > 1;
                let gpu = several.then_some(crate::ui::model::ONE_GPU);
                let why = source_names::gpu_sample_sentence(*state, gpu);
                if *state == source_names::GpuSample::Frozen {
                    self.note_passing(source, &why);
                }
                let (kind, text) = match state {
                    source_names::GpuSample::Frozen if several && *gives => {
                        (LineKind::NotNow, format!("{what}: partly read now. {why}"))
                    }
                    source_names::GpuSample::Frozen => {
                        (LineKind::NotNow, format!("{what}: not read now. {why}"))
                    }
                    source_names::GpuSample::Undated => {
                        (LineKind::Note, format!("{what}: read. {why}"))
                    }
                };
                self.line(item.key, kind, text);
            }
            Got::Degraded {
                reason,
                sample: None,
                gives,
            } => {
                self.delivered = true;
                // By the values, not the state: a Degraded source may give none (a bus held by another program).
                let read = if *gives { "partly read" } else { "not read" };
                let why = source_names::source_reason_sentence_in(
                    self.input.agent_session,
                    source,
                    *reason,
                );
                if PASSING.contains(reason) {
                    self.note_passing(source, &why);
                    self.line(
                        item.key,
                        LineKind::NotNow,
                        format!("{what}: {read} now. {why}"),
                    );
                } else {
                    self.line(
                        item.key,
                        LineKind::Missing,
                        format!("{what}: {read}. {why}"),
                    );
                }
            }
            Got::Silent => self.line(
                item.key,
                LineKind::Missing,
                format!("{what}: not read. {name} delivers no reading."),
            ),
            Got::Missing(why) => {
                self.line(
                    item.key,
                    LineKind::Missing,
                    format!("{what}: not read. {why}"),
                );
            }
            Got::Absent => self.absent = true,
            Got::NotNow(why) => {
                self.note_passing(source, why);
                self.line(
                    item.key,
                    LineKind::NotNow,
                    format!("{what}: not read now. {why}"),
                );
            }
            Got::Unlisted => {
                let why = format!("This version of the service does not report {name}.");
                self.line(
                    item.key,
                    LineKind::Note,
                    format!("{what}: not known. {why}"),
                );
                if self.unlisted.is_none() {
                    self.unlisted = Some(short_cause(source, &why));
                }
            }
            // DEC-166: the cause once, under the component the source mainly reads; elsewhere in short.
            Got::Off { stop } => {
                let text = match (home(source).is_none_or(|c| c == self.component), stop) {
                    // Item 496 (W-13): the place said in full, About's Sources table, which has the command.
                    (true, true) => format!(
                        "{what}: off. Perfy turned {} off as a precaution; About, Sources says why and how to turn \
                         it back on.",
                        crate::ui::off::short(source)
                    ),
                    (true, false) => format!(
                        "{what}: off. {}",
                        source_names::source_reason_sentence(source, ReasonCode::DisabledByConfig)
                    ),
                    (false, _) => format!("{what}: {}.", crate::ui::off::short_state(source)),
                };
                self.line(item.key, LineKind::Off, text);
            }
        }
    }

    /// [`Builder::probe`] then [`Builder::report`]; returns what the source gives.
    fn need(&mut self, source: &str, wants: &dyn Fn(&str) -> bool, item: Item<'_>) -> Got {
        let g = self.probe(source, wants);
        self.report(&g, source, item);
        g
    }

    /// Why the component is Not checked ([`Row::why_not_checked`]): the first passing state, else the wait for the
    /// first status or the inventory (its line as it is), else a source an older service does not report.
    fn why_not_checked(&self) -> Option<WhyNotChecked> {
        if let Some(why) = &self.passing {
            return Some(WhyNotChecked::Passing(why.clone()));
        }
        if let Some(line) = self.lines.iter().find(|l| l.kind == LineKind::NotNow) {
            return Some(WhyNotChecked::Said(line.text.clone()));
        }
        self.unlisted
            .as_ref()
            .map(|why| WhyNotChecked::Said(format!("Not known: {why}")))
    }

    fn finish(self) -> Row {
        let state = if self.lines.iter().any(|l| l.kind.is_limit()) {
            if self.not_supported {
                State::NotSupported
            } else {
                State::Partial
            }
        } else if self.lines.iter().any(|l| l.kind == LineKind::NotNow) {
            State::NotChecked
        } else if !self.delivered && self.lines.iter().any(|l| l.kind == LineKind::Off) {
            State::Off
        } else if self.delivered {
            State::Supported
        } else if self.absent {
            State::Absent
        } else {
            State::NotChecked
        };
        Row {
            component: self.component,
            state,
            why_not_checked: (state == State::NotChecked)
                .then(|| self.why_not_checked())
                .flatten(),
            device: self.device,
            lines: self.lines,
            sources: self.sources,
        }
    }
}

/// `text` as the card shows a fact: display-safe and bounded.
fn shown(text: &str) -> String {
    perfy_model::sanitize::text(text.trim(), MAX_TEXT)
}

/// A hexadecimal fact (`0x1A`, `1A`), `None` for anything else.
fn hex(text: Option<&str>) -> Option<u32> {
    let t = text?.trim();
    let digits = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    if digits.is_empty() || digits.len() > 8 {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// The CPU's vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Vendor {
    Amd,
    Intel,
    Other,
    Unknown,
}

fn cpu_vendor(input: &Input) -> Vendor {
    match input.fact("cpu.vendor") {
        Some("AuthenticAMD") => Vendor::Amd,
        Some("GenuineIntel") => Vendor::Intel,
        Some(_) => Vendor::Other,
        None => match input.fact("cpu.name").and_then(cpus::name_vendor) {
            Some(cpus::CpuVendor::Amd) => Vendor::Amd,
            Some(cpus::CpuVendor::Intel) => Vendor::Intel,
            None => Vendor::Unknown,
        },
    }
}

/// Assesses every component.
pub fn assess(input: &Input) -> Support {
    Support {
        rows: Component::ALL
            .into_iter()
            .map(|c| assess_one(input, c))
            .collect(),
        tctl_elsewhere: tctl_elsewhere(input),
    }
}

/// Whether PawnIO, the only other source of `cpu.tctl` (`perfy_model::metrics`), gives Tctl: Ok or Degraded with
/// its series in the catalogue. The one rule of Components and Now for leaving Tctl out of the Ryzen Master SDK's
/// list (review of item 623, BC-3838: Now judged the freshness of the series, Components PawnIO's status).
fn tctl_elsewhere(input: &Input) -> bool {
    matches!(
        got(input, "pawnio", &|m| m == "cpu.tctl"),
        Got::Delivers | Got::Degraded { .. }
    )
}

fn assess_one(input: &Input, component: Component) -> Row {
    let mut b = Builder::new(input, component);
    if input.known_statuses().is_none() {
        b.line("status", LineKind::NotNow, NO_STATUS.to_owned());
        return b.finish();
    }
    let needs_facts = matches!(
        component,
        Component::Cpu | Component::Gpu | Component::Memory | Component::Board
    );
    if needs_facts && input.facts.is_none() {
        b.line("inventory", LineKind::NotNow, NO_INVENTORY.to_owned());
        return b.finish();
    }
    match component {
        Component::Cpu => cpu(&mut b),
        Component::Gpu => gpu(&mut b),
        Component::Memory => memory(&mut b),
        Component::Board => board(&mut b),
        Component::Cooler => cooler(&mut b),
        Component::Storage => storage(&mut b),
        Component::Network => network(&mut b),
        Component::Battery => battery(&mut b),
        Component::Frames => frames(&mut b),
    }
    b.finish()
}

/// The likely cause when the Ryzen Master SDK's reads fail (#148, #153): AMD Software's own SDK client. Seen on
/// 2026-11-06: while it ran every read failed, and after it was ended the reads returned values that are not
/// readings (refused, #152); AMD's Ryzen Master 3.1.0 release notes describe the same conflict.
pub const RMSDK_AMD_CLIENT: &str = "If AMD Software is running, its CPU metrics (CPUMetricsServer.exe) can make \
                                    these reads fail; AMD's Ryzen Master notes describe the same conflict.";

fn cpu(b: &mut Builder<'_>) {
    let input = b.input;
    let name = input.fact("cpu.name");
    b.device = name.map(shown).unwrap_or_default();
    b.need(
        "pdh-cpu",
        &|m| m.starts_with("cpu."),
        item("counters", "Load and clocks"),
    );
    b.need(
        "emi",
        &|m| m == "cpu.power.package",
        item("power", "Package power"),
    );
    processes(b);
    if let Some(channels) = input.fact("emi.unknown_channels") {
        b.line(
            "emi-channels",
            LineKind::Unchecked,
            format!(
                "Energy meter channels Perfy does not know: {}. They are not stored.",
                shown(&channels.replace(',', ", "))
            ),
        );
    }
    match name.and_then(cpus::find) {
        None => b.line(
            "facts",
            LineKind::Unchecked,
            "Model: not in Perfy's table of CPU facts; advice uses generic texts without this model's figures."
                .to_owned(),
        ),
        // The row's own caveat: a server row (cpu-support.md §1.1) was checked against listings, not offline.
        Some(m) if !CHECKED_CPU_FACTS.contains(&m.spec.token) => b.line(
            "facts",
            LineKind::Unchecked,
            format!(
                "Product facts (cores, TjMax, power figures): {}.",
                m.spec.provenance.caveat
            ),
        ),
        Some(_) => {}
    }
    let family = hex(input.fact("cpu.family"));
    let model = hex(input.fact("cpu.model"));
    match cpu_vendor(input) {
        Vendor::Amd => amd_cpu(b, family, model),
        Vendor::Intel => intel_cpu(b, family, model),
        Vendor::Other => {
            b.not_supported = true;
            b.line(
                "vendor",
                LineKind::Missing,
                "Temperatures and limits: not read. Perfy has no reader for CPUs of this vendor; it shows the \
                 load, clocks and power that Windows reports."
                    .to_owned(),
            );
        }
        Vendor::Unknown => {
            b.not_supported = true;
            b.line(
                "vendor",
                LineKind::Missing,
                "Temperatures and limits: not read. The inventory does not name this CPU's vendor; Perfy shows the \
                 load, clocks and power that Windows reports."
                    .to_owned(),
            );
        }
    }
}

/// What the process source reads, for the card (PG-02).
const PROCESSES_WHAT: &str = "Processes and threads (workloads, main-thread limit)";

/// The process source `nt-proc` (any of its `proc.*` series or `cpu.thread.max_busy`). A Windows build whose
/// process list layout Perfy has not checked (`OsBuildNotAllowed`, sensors.md section 4.2) names the build of the
/// `os.build` fact (PG-02); other reasons keep their sentences.
fn processes(b: &mut Builder<'_>) {
    let input = b.input;
    let got = b.probe("nt-proc", &|m| {
        m == "cpu.thread.max_busy" || m.starts_with("proc.")
    });
    let reason = match input.statuses.as_ref().and_then(|s| s.get("nt-proc")) {
        Some(
            SourceStatus::Degraded { reason, .. }
            | SourceStatus::Unavailable { reason, .. }
            | SourceStatus::Disabled { reason },
        ) => Some(*reason),
        _ => None,
    };
    if matches!(got, Got::Missing(_)) && reason == Some(ReasonCode::OsBuildNotAllowed) {
        let build = match input.fact("os.build") {
            Some(v) => format!("Windows build {}", shown(v)),
            None => "This Windows build".to_owned(),
        };
        b.line(
            "processes",
            LineKind::Missing,
            format!(
                "Processes and threads: not read. {build} is not one whose process list Perfy has checked; a \
                 Perfy update adds it."
            ),
        );
    } else {
        b.report(&got, "nt-proc", item("processes", PROCESSES_WHAT));
    }
}

/// Whether an AMD CPU is of the families Perfy reads (17h to 1Ah, Zen to Zen 5); without the family fact, whether
/// its name is a Ryzen, Threadripper or EPYC.
fn zen(input: &Input, family: Option<u32>) -> bool {
    match family {
        Some(f) => (0x17..=0x1A).contains(&f),
        None => input.fact("cpu.name").is_some_and(|n| {
            let upper = n.to_ascii_uppercase();
            ["RYZEN", "THREADRIPPER", "EPYC"]
                .iter()
                .any(|w| upper.contains(w))
        }),
    }
}

fn amd_cpu(b: &mut Builder<'_>, family: Option<u32>, model: Option<u32>) {
    let input = b.input;
    // Item 623 (A-17, R-B-21): the catalogue's list, Tctl left out while PawnIO reads it.
    let tctl_elsewhere = tctl_elsewhere(input);
    let rmsdk = b.need(
        "rmsdk",
        &|m| m == "cpu.ppt",
        item("rmsdk", source_names::rmsdk_reads(tctl_elsewhere)),
    );
    let rmsdk_tctl = matches!(rmsdk, Got::Delivers | Got::Degraded { .. })
        && input.has("rmsdk", &|m| m == "cpu.tctl");
    if !zen(input, family) {
        let tctl = rmsdk_tctl || input.has("pawnio", &|m| m == "cpu.tctl");
        let which = family.map_or_else(
            || "this one's family is not known".to_owned(),
            |f| format!("this one is family {f:X}h"),
        );
        if !tctl {
            b.not_supported = true;
        }
        b.line(
            "family",
            LineKind::Missing,
            format!(
                "Temperatures from the CPU's registers: not read. Perfy reads AMD CPUs of families 17h to 1Ah \
                 (Zen to Zen 5); {which}."
            ),
        );
        return;
    }
    let pawnio = b.probe("pawnio", &|m| m == "cpu.tctl" || m == "cpu.temp.ccd");
    let layout = match (family, model) {
        (Some(f), Some(m)) => zen_thermal::ccd_layout(f, m),
        _ => None,
    };
    match layout {
        Some(l) if l.checked => match pawnio {
            Got::Delivers | Got::Degraded { .. }
                if !input.has("pawnio", &|m| m == "cpu.temp.ccd") =>
            {
                b.report(&pawnio, "pawnio", item("ccd", "CCD temperatures"));
                b.line(
                    "ccd",
                    LineKind::Missing,
                    "CCD temperatures: not read. PawnIO reads no valid CCD temperature register on this CPU."
                        .to_owned(),
                );
            }
            Got::Silent => b.line(
                "ccd",
                LineKind::Missing,
                "CCD temperatures: not read. PawnIO reads no temperature register on this CPU."
                    .to_owned(),
            ),
            other => b.report(&other, "pawnio", item("ccd", "CCD temperatures")),
        },
        Some(l) => {
            b.line(
                "ccd",
                LineKind::Unchecked,
                format!(
                    "CCD temperatures: not read. The register layout of {} is not checked on such a CPU yet.",
                    l.name
                ),
            );
            if !rmsdk_tctl {
                tctl_from_pawnio(b, &pawnio);
            }
        }
        None if !rmsdk_tctl => tctl_from_pawnio(b, &pawnio),
        None => {}
    }
}

/// The Tctl of the CPU's registers, when the Ryzen Master SDK gives none.
fn tctl_from_pawnio(b: &mut Builder<'_>, pawnio: &Got) {
    match pawnio {
        Got::Silent => b.line(
            "tctl",
            LineKind::Missing,
            "Tctl: not read. PawnIO reads no temperature register on this CPU.".to_owned(),
        ),
        other => b.report(other, "pawnio", item("tctl", "Tctl")),
    }
}

/// The metrics PawnIO's IntelMSR module brings (metrics.md, the `pawnio` rows of Intel): any of them read means the
/// module runs on this CPU (CP2-08A), not only a temperature.
const INTEL_MSR_METRICS: [&str; 8] = [
    "cpu.temp.package",
    "cpu.temp.core",
    "cpu.temp.limit",
    "cpu.throttle",
    "cpu.voltage.core",
    "cpu.pl1.time",
    "cpu.pl1.limit",
    "cpu.pl2.limit",
];

/// The parts of the IntelMSR readings a listed model reads, each with the metrics that bring it (CP2-08A): a part
/// with none of them in the catalogue has its own line.
const INTEL_MSR_PARTS: [(&str, &str, &[&str]); 3] = [
    (
        "intel-temperatures",
        "Package and core temperatures",
        &["cpu.temp.package", "cpu.temp.core"],
    ),
    ("intel-limits", "Power limits", &["cpu.pl1.time"]),
    ("intel-voltages", "Core voltages", &["cpu.voltage.core"]),
];

/// What the IntelMSR readings are, for the card's lines.
const INTEL_MSR_WHAT: &str = "Temperatures, throttle reasons and power limits";

/// The line of an Intel CPU whose PawnIO lane runs but brings none of the IntelMSR metrics (CP2-08A): before the
/// broker pins the module (`intel_msr::MODULE_PINNED` false) this version does not load it; once pinned, the module
/// ran and returned nothing.
fn intel_msr_silent(pinned: bool) -> String {
    if pinned {
        format!(
            "{INTEL_MSR_WHAT}: not read. PawnIO's IntelMSR module returned none of the processor's registers on \
             this CPU."
        )
    } else {
        format!(
            "{INTEL_MSR_WHAT}: not read. This version of Perfy does not load PawnIO's IntelMSR module yet."
        )
    }
}

fn intel_cpu(b: &mut Builder<'_>, family: Option<u32>, model: Option<u32>) {
    let input = b.input;
    let what = INTEL_MSR_WHAT;
    let pawnio = b.probe("pawnio", &|m| INTEL_MSR_METRICS.contains(&m));
    match pawnio {
        Got::Silent => b.line(
            "intel-msr",
            LineKind::Missing,
            intel_msr_silent(intel_msr::MODULE_PINNED),
        ),
        Got::Delivers | Got::Degraded { .. } => {
            b.report(&pawnio, "pawnio", item("intel-msr", what));
            match (family, model) {
                (Some(f), Some(m)) if !intel_msr::model_listed(f, m) => b.line(
                    "intel-model",
                    LineKind::Unchecked,
                    format!(
                        "Power limits, limit reasons and core voltages: not read. This model (family {f:X}h, model \
                         {m:02X}h) is not on the list of Intel models Perfy reads in full."
                    ),
                ),
                (Some(_), Some(_)) => {
                    // A listed model reads every part: one line for each the module brought none of.
                    for (key, part, metrics) in INTEL_MSR_PARTS {
                        if !input.has("pawnio", &|m| metrics.contains(&m)) {
                            b.line(
                                key,
                                LineKind::Missing,
                                format!(
                                    "{part}: not read. PawnIO's IntelMSR module returned none of their registers \
                                     on this CPU."
                                ),
                            );
                        }
                    }
                }
                _ => {}
            }
            if !INTEL_READINGS_CHECKED && input.has("pawnio", &|m| m.starts_with("cpu.")) {
                b.line(
                    "intel-unchecked",
                    LineKind::Unchecked,
                    "Intel readings: not checked on a real Intel CPU yet; values may be wrong."
                        .to_owned(),
                );
            }
        }
        // Item 221: while the module is not pinned, the hardware sensors service and PawnIO read nothing of an Intel
        // CPU, so the line does not send the user to install them (a tester's Intel laptop, 2026-11-11).
        _ if !intel_msr::MODULE_PINNED => {
            b.line("intel-msr", LineKind::Missing, intel_msr_silent(false))
        }
        other => b.report(&other, "pawnio", item("intel-msr", what)),
    }
}

/// Whether the inventory says this computer is a laptop: a lid (`system.lid`) or a system battery that is not a
/// UPS (`crate::ui::facts::laptop`).
fn is_laptop(input: &Input) -> bool {
    crate::ui::facts::laptop(|k| input.fact(k))
}

/// The board sensors line of a laptop that reads none (item 221): a laptop's embedded controller runs its fans and
/// holds its sensors, and Perfy does not read it; the hardware sensors service would not change that.
pub const LAPTOP_BOARD: &str = "Temperatures, voltages and fans: not read. On a laptop the embedded controller runs \
                                the fans and holds these sensors, and Perfy does not read it.";

/// One GPU of the inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Gpu {
    index: u32,
    vendor: Option<u16>,
    discrete: Option<bool>,
    name: String,
}

/// The GPUs of the inventory (`gpu.N.device`, `.name`, `.kind`), by index.
fn gpu_list(input: &Input) -> Vec<Gpu> {
    let Some(facts) = &input.facts else {
        return Vec::new();
    };
    let mut indexes: BTreeSet<u32> = BTreeSet::new();
    for key in facts.keys() {
        if let Some(i) = key
            .strip_prefix("gpu.")
            .and_then(|r| r.split_once('.'))
            .and_then(|(i, _)| i.parse::<u32>().ok())
            .filter(|i| *i < MAX_INDEX)
        {
            indexes.insert(i);
        }
    }
    indexes
        .into_iter()
        .map(|i| {
            let fact = |name: &str| input.fact(&format!("gpu.{i}.{name}"));
            let device = fact("device");
            let vendor = device
                .and_then(|d| d.split_once(':'))
                .and_then(|(v, _)| u16::from_str_radix(v.trim(), 16).ok());
            let name = fact("name")
                .map(shown)
                .or_else(|| device.map(|d| format!("GPU {}", shown(d))))
                .unwrap_or_else(|| format!("GPU {i}"));
            Gpu {
                index: i,
                vendor,
                discrete: match fact("kind") {
                    Some("discrete") => Some(true),
                    Some("integrated") => Some(false),
                    _ => None,
                },
                name,
            }
        })
        .collect()
}

/// PCI vendor ids.
const AMD: u16 = 0x1002;
const NVIDIA: u16 = 0x10DE;
const INTEL: u16 = 0x8086;
/// Microsoft's software adapters (Basic Render Driver, remote display).
const MICROSOFT: u16 = 0x1414;

fn gpu(b: &mut Builder<'_>) {
    let all: Vec<Gpu> = gpu_list(b.input)
        .into_iter()
        .filter(|g| g.vendor != Some(MICROSOFT))
        .collect();
    let discrete: Vec<Gpu> = all
        .iter()
        .filter(|g| g.discrete == Some(true))
        .cloned()
        .collect();
    let counted = if discrete.is_empty() { all } else { discrete };
    if counted.is_empty() {
        b.absent = true;
        return;
    }
    b.device = counted
        .iter()
        .take(MAX_DEVICES)
        .map(|g| g.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    b.need(
        "pdh",
        &|m| m.starts_with("gpu."),
        item("counters", "Engine load and memory"),
    );
    let several = counted.len() > 1;
    let mut vendors: Vec<Option<u16>> = counted.iter().map(|g| g.vendor).collect();
    vendors.sort_unstable();
    vendors.dedup();
    for vendor in vendors {
        let prefix = if several {
            let names: Vec<&str> = counted
                .iter()
                .filter(|g| g.vendor == vendor)
                .map(|g| g.name.as_str())
                .collect();
            format!("{}: ", names.join(" and "))
        } else {
            String::new()
        };
        match vendor {
            Some(AMD) => {
                b.need(
                    "adlx",
                    &|m| m.starts_with("gpu."),
                    item(
                        "adlx",
                        format!("{prefix}Temperatures, clocks, power, fan and VRAM"),
                    ),
                );
                b.need(
                    "adl",
                    &|m| m == "gpu.util.memory",
                    item("adl", format!("{prefix}Memory controller load")),
                );
            }
            Some(NVIDIA) => {
                let g = b.need(
                    "nvml",
                    &|m| m.starts_with("gpu."),
                    item(
                        "nvml",
                        format!(
                            "{prefix}Load, temperature, clocks, power, fan, VRAM and PCIe traffic"
                        ),
                    ),
                );
                if !NVIDIA_READINGS_CHECKED && matches!(g, Got::Delivers | Got::Degraded { .. }) {
                    b.line(
                        "nvml-unchecked",
                        LineKind::Unchecked,
                        format!("{prefix}NVIDIA readings: not checked on a GeForce card yet; values may be wrong."),
                    );
                }
            }
            Some(INTEL) => {
                b.line(
                    "intel-library",
                    LineKind::Missing,
                    format!(
                        "{prefix}Clocks, power and fan: not read. Perfy has no Intel GPU library yet; the load, \
                         memory and temperature come from Windows."
                    ),
                );
                b.need(
                    "d3dkmt",
                    &|m| m == "gpu.temp",
                    item("temperature", format!("{prefix}Temperature")),
                );
            }
            _ => {
                b.line(
                    "other-library",
                    LineKind::Missing,
                    format!(
                        "{prefix}Clocks, power and fan: not read. Perfy has no library for GPUs of this vendor; \
                         the load, memory and temperature come from Windows."
                    ),
                );
                b.need(
                    "d3dkmt",
                    &|m| m == "gpu.temp",
                    item("temperature", format!("{prefix}Temperature")),
                );
            }
        }
    }
}

fn memory(b: &mut Builder<'_>) {
    let input = b.input;
    let kind = (0..MAX_INDEX).find_map(|i| input.fact(&format!("memory.{i}.type")));
    let count = input
        .fact("memory.count")
        .and_then(|c| c.parse::<u32>().ok())
        .filter(|c| *c > 0 && *c <= 1024);
    b.device = match (count, kind) {
        (Some(1), Some(k)) => format!("1 module, {}", shown(k)),
        (Some(n), Some(k)) => format!("{n} modules, {}", shown(k)),
        (Some(1), None) => "1 module".to_owned(),
        (Some(n), None) => format!("{n} modules"),
        (None, Some(k)) => shown(k),
        (None, None) => String::new(),
    };
    b.need(
        "pdh-mem",
        &|m| m.starts_with("mem.") && m != "mem.dimm.temp",
        item("counters", "Memory use, commit and cache"),
    );
    if kind != Some("DDR5") {
        return;
    }
    match cpu_vendor(input) {
        Vendor::Amd => {
            let what = "DIMM temperatures";
            match b.probe("pawnio", &|m| m == "mem.dimm.temp") {
                Got::Silent => b.line(
                    "dimm",
                    LineKind::Missing,
                    format!(
                        "{what}: not read. No module answered at the SPD5118 sensor addresses."
                    ),
                ),
                other => b.report(&other, "pawnio", item("dimm", what)),
            }
        }
        Vendor::Intel => b.line(
            "dimm",
            LineKind::Missing,
            "DIMM temperatures: not read. Perfy reads them through AMD chipsets only so far."
                .to_owned(),
        ),
        Vendor::Other | Vendor::Unknown => {}
    }
}

fn board(b: &mut Builder<'_>) {
    let input = b.input;
    b.device = [
        input.fact("board.manufacturer"),
        input.fact("board.product"),
    ]
    .into_iter()
    .flatten()
    .map(shown)
    .collect::<Vec<_>>()
    .join(" ");
    let what = "Temperatures, voltages and fans";
    thermal_zones(b);
    let got = b.probe("pawnio", &|m| {
        m.starts_with("board.") && m != crate::ui::model::THERMAL_ZONE
    });
    if is_laptop(input) && !matches!(got, Got::Delivers | Got::Degraded { .. }) {
        b.not_supported = true;
        b.line("chip", LineKind::Missing, LAPTOP_BOARD.to_owned());
        return;
    }
    match got {
        Got::Silent => {
            b.not_supported = true;
            b.line(
                "chip",
                LineKind::Missing,
                format!(
                    "{what}: not read. Perfy reads the Nuvoton NCT6687D sensor chip of MSI boards only; this board \
                     has another chip, or none that Perfy can reach."
                ),
            );
        }
        g @ (Got::Delivers | Got::Degraded { .. }) => {
            b.report(&g, "pawnio", item("chip", what));
            if checked_board_family(input.fact("board.product")) {
                b.line("names", LineKind::Note, BOARD_FAMILY_NAMES.to_owned());
            } else {
                b.line(
                    "names",
                    LineKind::Unchecked,
                    BOARD_NAMES_UNCHECKED.to_owned(),
                );
            }
        }
        other => b.report(&other, "pawnio", item("chip", what)),
    }
}

/// The board row's line about the ACPI thermal zones (item 241, DEC-202): a note while they are read, the reason
/// when they are read in part; nothing on a PC without a zone (most desktops) or with a service that does not report
/// them.
fn thermal_zones(b: &mut Builder<'_>) {
    let zone = |m: &str| m == crate::ui::model::THERMAL_ZONE;
    match b.probe("pdh-tz", &zone) {
        Got::Delivers => b.line("zones", LineKind::Note, THERMAL_ZONES_READ.to_owned()),
        g @ Got::Degraded { .. } => b.report(&g, "pdh-tz", item("zones", "ACPI thermal zones")),
        _ => {}
    }
}

/// The note of the ACPI thermal zones while they are read (DEC-202).
pub const THERMAL_ZONES_READ: &str = "ACPI thermal zones: read. Which sensor each zone reads is the firmware's \
                                      choice, so Now and the default charts show them only while no CPU \
                                      temperature is read.";

/// The names line of an MSI 800-series board (BC-287, sensors.md §10.1): information, not a limitation.
pub const BOARD_FAMILY_NAMES: &str = "Input names: they follow the layout of MSI's 800-series boards, checked \
                                      against HWiNFO on one of them.";
/// The names line of any other board read with the MSI profile: a limitation.
pub const BOARD_NAMES_UNCHECKED: &str =
    "Input names: they follow the MSI board layout and are not checked on this board yet.";

/// Whether the SMBIOS board `product` is an MSI board (an MS code, `(MS-7E47)`) of the 800-series family whose input
/// names were checked against HWiNFO on one of its boards (`nct6687::msi_800_board`, BC-287): the rule by which the
/// broker's PawnIO helper reads the board with that layout (item 309, ING-04), so the window and the helper agree.
pub fn checked_board_family(product: Option<&str>) -> bool {
    product.is_some_and(nct6687::msi_800_board)
}

/// The cooler Perfy reads, while it delivers (the status names the model only when it does not).
pub const KRAKEN: &str = "NZXT Kraken";

/// The line of a computer without a Kraken.
pub const NO_KRAKEN: &str = "No supported NZXT Kraken found. Perfy reads no other AIO cooler; fans on the board's \
                             headers show with the board sensors.";

/// Why a listed Kraken that the agent found gives no values: it has sent no status report (some models send one
/// only in answer to a request, which Perfy does not send; sensors.md §11).
pub const KRAKEN_SILENT: &str =
    "The cooler has sent no status report yet; Perfy does not ask the cooler for one.";

fn cooler(b: &mut Builder<'_>) {
    let g = b.need(
        "kraken",
        &|m| m.starts_with("cooler."),
        item("kraken", "Coolant temperature, pump and fan"),
    );
    match g {
        Got::Delivers | Got::Degraded { .. } => b.device = KRAKEN.to_owned(),
        Got::Absent => b.line("none", LineKind::Note, NO_KRAKEN.to_owned()),
        Got::NotNow(why) if why == KRAKEN_SILENT => {
            // The agent's detail names the model it found (`perfy_agent::cooler`).
            let model = match b.input.statuses.as_ref().and_then(|s| s.get("kraken")) {
                Some(
                    SourceStatus::Degraded { detail, .. }
                    | SourceStatus::Unavailable { detail, .. },
                ) => kraken::model_in(detail),
                _ => None,
            };
            b.device = model.unwrap_or(KRAKEN).to_owned();
        }
        _ => {}
    }
}

/// Why a drive on `bus` (`disk.N.bus`, `perfy_win::storage::bus_name`) has no health reading, as the kind of its
/// line and a sentence; `None` for the buses whose drives the `nvme` and `ata` sources read (PG-03).
fn health_not_read(bus: &str) -> Option<(LineKind, &'static str)> {
    let why = match bus {
        "nvme" | "sata" | "ata" => return None,
        "raid" | "scsi" | "sas" => (
            LineKind::Missing,
            "The drive is behind a RAID or VMD controller, which Perfy does not query for health.",
        ),
        "usb" | "sd" | "mmc" => (
            LineKind::Note,
            "USB and card-reader adapters do not pass health queries.",
        ),
        "spaces" => (
            LineKind::Note,
            "It is a Storage Spaces disk, which has no health of its own.",
        ),
        "virtual" | "file-backed" => (
            LineKind::Note,
            "It is a virtual disk, which has no health of its own.",
        ),
        _ => (
            LineKind::Missing,
            "Perfy reads health from NVMe and SATA drives only.",
        ),
    };
    Some(why)
}

/// The batteries of the inventory (`battery.N.name`, with its maker when the name does not hold it; a UPS as
/// "UPS: <name>").
fn battery_names(input: &Input) -> String {
    (0..MAX_INDEX)
        .filter_map(|i| {
            let name = input.fact(&format!("battery.{i}.name"))?;
            let named = match input.fact(&format!("battery.{i}.maker")) {
                Some(maker)
                    if !name
                        .to_ascii_lowercase()
                        .contains(&maker.to_ascii_lowercase()) =>
                {
                    format!("{} ({})", shown(name), shown(maker))
                }
                _ => shown(name),
            };
            Some(match input.fact(&format!("battery.{i}.kind")) {
                Some("ups") => format!("UPS: {named}"),
                _ => named,
            })
        })
        .take(MAX_DEVICES)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The battery (LAP-06): the `battery` source's charge series (`battery.charge`, `.energy`, `.rate`, `power.ac`)
/// and capacities (`battery.capacity.*`). `NotPresent` is a desktop: None, with [`NO_BATTERY`]. While it delivers,
/// the readings stay unchecked until a tester's laptop is read ([`BATTERY_READINGS_CHECKED`]).
fn battery(b: &mut Builder<'_>) {
    b.device = battery_names(b.input);
    let charge = b.need(
        "battery",
        &|m| {
            matches!(
                m,
                "battery.charge" | "battery.energy" | "battery.rate" | "power.ac"
            )
        },
        item("charge", "Charge, energy and charge rate"),
    );
    match charge {
        Got::Absent => b.line("none", LineKind::Note, NO_BATTERY.to_owned()),
        Got::Delivers | Got::Degraded { .. } => {
            b.need(
                "battery",
                &|m| m.starts_with("battery.capacity."),
                item("capacity", "Design and full-charge capacity"),
            );
            if !BATTERY_READINGS_CHECKED {
                b.line(
                    "unchecked",
                    LineKind::Unchecked,
                    "Battery readings: not checked on a laptop yet; values may be wrong."
                        .to_owned(),
                );
            }
        }
        _ => {}
    }
}

fn storage(b: &mut Builder<'_>) {
    let input = b.input;
    // PG-03: an external drive is named with its bus, as Windows lists it among the removable drives.
    let models: Vec<String> = (0..MAX_INDEX)
        .filter_map(|i| {
            let model = input.fact(&format!("disk.{i}.model"))?;
            Some(match input.fact(&format!("disk.{i}.bus")) {
                Some("usb") => format!("{} (USB)", shown(model)),
                _ => shown(model),
            })
        })
        .take(MAX_DEVICES)
        .collect();
    b.device = models.join(", ");
    b.need(
        "pdh",
        &|m| m.starts_with("disk."),
        item("counters", "Disk activity, throughput and latency"),
    );
    b.need(
        "nvme",
        &|m| m.starts_with("disk."),
        item("nvme", "NVMe health (temperature, wear and errors)"),
    );
    b.need(
        "ata",
        &|m| m.starts_with("disk."),
        item("ata", "SATA health (temperature and errors)"),
    );
    // PG-03: one line per drive on a bus without a health source, at most MAX_DEVICES.
    let drives = (0..MAX_INDEX).filter_map(|i| {
        let (kind, why) = health_not_read(input.fact(&format!("disk.{i}.bus"))?)?;
        let name = input
            .fact(&format!("disk.{i}.model"))
            .map_or_else(|| format!("drive {i}"), shown);
        Some((i, kind, format!("Health of {name}: not read. {why}")))
    });
    for (i, kind, text) in drives.take(MAX_DEVICES) {
        b.line(&format!("drive-{i}"), kind, text);
    }
}

fn network(b: &mut Builder<'_>) {
    // LC-18: the adapters by the names Windows shows (`net.N.alias`), as the other rows name their devices.
    let input = b.input;
    b.device = adapters_text(input);
    b.need(
        "iphlp",
        &|m| m.starts_with("net."),
        item("counters", "Throughput, errors and link speed"),
    );
    b.need(
        "wlan",
        &|m| m.starts_with("net."),
        item("wlan", "Wi-Fi signal"),
    );
}

/// The Network row's adapters by kind and description (DEC-248 HRS-4), when the inventory carries the facts of the
/// adapters' bus (`net.N.physical`, `net.virtual_count`): "Wired: <description>; Wi-Fi: <description>; 13 virtual
/// adapters". Only an adapter whose `physical` fact is `yes` is named, by its kind (`wired`, `wifi`; any other
/// kind reads `Other`) and its description, which the collector sets on physical adapters only; the virtual ones
/// are counted, for their descriptions can name the software they belong to. An alias is never shown: it is the
/// user's own text. `None` when the inventory has neither fact (a service of an older version): the row then names
/// the aliases ([`adapters_text`]).
fn adapters_by_kind(input: &Input) -> Option<String> {
    let virtual_count = input.fact("net.virtual_count");
    let any_physical = (0..MAX_INDEX).any(|i| input.fact(&format!("net.{i}.physical")).is_some());
    if virtual_count.is_none() && !any_physical {
        return None;
    }
    let mut named: Vec<String> = Vec::new();
    for i in 0..MAX_INDEX {
        if input.fact(&format!("net.{i}.physical")) != Some("yes") {
            continue;
        }
        let kind = match input.fact(&format!("net.{i}.kind")) {
            Some("wired") => "Wired",
            Some("wifi") => "Wi-Fi",
            _ => "Other",
        };
        let text = match input.fact(&format!("net.{i}.description")).map(shown) {
            Some(d) if !d.is_empty() => format!("{kind}: {d}"),
            _ => kind.to_owned(),
        };
        if !named.contains(&text) && named.len() < MAX_DEVICES {
            named.push(text);
        }
    }
    match virtual_count.and_then(|n| n.parse::<u32>().ok()) {
        Some(1) => named.push("1 virtual adapter".to_owned()),
        Some(n) if n > 1 => named.push(format!("{n} virtual adapters")),
        _ => {}
    }
    Some(named.join("; "))
}

/// The Network row's adapters (LC-18, LD-09): their aliases, the connected ones only when the window knows which
/// are (`Input::connected_nets`), with the others counted ("Ethernet, Wi-Fi and 3 adapters not connected"); the
/// inventory lists every present hardware adapter, connected or not, and cannot tell a physical one from another.
fn adapters_text(input: &Input) -> String {
    if let Some(text) = adapters_by_kind(input) {
        return text;
    }
    let adapters: Vec<(Option<&str>, String)> = (0..MAX_INDEX)
        .filter_map(|i| {
            let alias = shown(input.fact(&format!("net.{i}.alias"))?);
            (!alias.is_empty()).then(|| (input.fact(&format!("net.{i}.entity")), alias))
        })
        .collect();
    let names = |list: &mut dyn Iterator<Item = &String>| {
        let mut out: Vec<String> = Vec::new();
        for alias in list {
            if !out.contains(alias) && out.len() < MAX_DEVICES {
                out.push(alias.clone());
            }
        }
        out.join(", ")
    };
    let up = input.connected_nets.as_ref().filter(|up| {
        adapters
            .iter()
            .any(|(e, _)| e.is_some_and(|e| up.contains(e)))
    });
    let Some(up) = up else {
        return names(&mut adapters.iter().map(|(_, a)| a));
    };
    let connected = |e: &Option<&str>| e.is_some_and(|e| up.contains(e));
    let shown = names(
        &mut adapters
            .iter()
            .filter(|(e, _)| connected(e))
            .map(|(_, a)| a),
    );
    match adapters.iter().filter(|(e, _)| !connected(e)).count() {
        0 => shown,
        1 => format!("{shown} and 1 adapter not connected"),
        n => format!("{shown} and {n} adapters not connected"),
    }
}

fn frames(b: &mut Builder<'_>) {
    match b.probe("presentmon", &|m| m.starts_with("frame.")) {
        // No capture yet is the normal state of a computer without a game in the foreground.
        Got::Silent | Got::Delivers => {
            b.delivered = true;
            b.device = "PresentMon".to_owned();
        }
        other => b.report(
            &other,
            "presentmon",
            item("presentmon", "Frame rate and frame times"),
        ),
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests of the hardware support assessment (ui.md §3.8.1): this machine, an Intel machine without the
    //! broker, an APU without a discrete GPU, unchecked layouts and boards, passing states, missing and absurd input,
    //! and the wording of every text.

    use super::*;

    /// DEC-167: `NotPresent` is "no device" for the device sources, the GPU libraries and the energy meter; any
    /// other reason of those, another status, and the `NotPresent` of a source that is installed software stay not
    /// Ok.
    #[test]
    fn only_a_missing_device_counts_as_no_device() {
        let unavailable = |reason| SourceStatus::Unavailable {
            reason,
            detail: String::new(),
        };
        for source in [
            "kraken", "nvme", "ata", "wlan", "battery", "nvml", "adlx", "adl", "emi", "rmsdk",
            "pdh-tz",
        ] {
            assert!(
                no_device(source, &unavailable(ReasonCode::NotPresent)),
                "{source}"
            );
            for other in [
                SourceStatus::Ok,
                unavailable(ReasonCode::VendorRuntimeMissing),
                unavailable(ReasonCode::DriverNotRunning),
                unavailable(ReasonCode::DisabledByConfig),
                SourceStatus::Degraded {
                    reason: ReasonCode::NotPresent,
                    detail: String::new(),
                },
                SourceStatus::Disabled {
                    reason: ReasonCode::NotPresent,
                },
            ] {
                assert!(!no_device(source, &other), "{source}: {other:?}");
            }
        }
        for source in ["pawnio", "presentmon", "pdh", "", "<b>nvml</b>"] {
            assert!(
                !no_device(source, &unavailable(ReasonCode::NotPresent)),
                "{source}"
            );
        }
    }

    fn ok(sources: &[&str]) -> BTreeMap<String, SourceStatus> {
        sources
            .iter()
            .map(|s| ((*s).to_owned(), SourceStatus::Ok))
            .collect()
    }

    fn unavailable(reason: ReasonCode) -> SourceStatus {
        SourceStatus::Unavailable {
            reason,
            detail: String::new(),
        }
    }

    fn series(list: &[(&str, &str)]) -> BTreeSet<(String, String)> {
        list.iter()
            .map(|(m, s)| ((*m).to_owned(), (*s).to_owned()))
            .collect()
    }

    fn facts(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    /// The sources the installed service lists on the reference desktop, all Ok.
    const THIS_MACHINE_SOURCES: [&str; 18] = [
        "pdh-cpu",
        "pdh-mem",
        "emi",
        "nt-proc",
        "pdh",
        "d3dkmt",
        "nvme",
        "ata",
        "volume",
        "iphlp",
        "collector",
        "agent",
        "kraken",
        "adlx",
        "adl",
        "rmsdk",
        "pawnio",
        "presentmon",
    ];

    const THIS_MACHINE_SERIES: [(&str, &str); 20] = [
        ("cpu.busy", "pdh-cpu"),
        ("proc.count", "nt-proc"),
        ("cpu.power.package", "emi"),
        ("cpu.ppt", "rmsdk"),
        ("cpu.tctl", "rmsdk"),
        ("cpu.tctl", "pawnio"),
        ("cpu.temp.ccd", "pawnio"),
        ("board.temp", "pawnio"),
        ("board.fan.speed", "pawnio"),
        ("mem.dimm.temp", "pawnio"),
        ("mem.used", "pdh-mem"),
        ("gpu.util.3d", "pdh"),
        ("gpu.temp", "adlx"),
        ("gpu.util.memory", "adl"),
        ("cooler.temp.coolant", "kraken"),
        ("disk.read.bytes", "pdh"),
        ("disk.temp", "nvme"),
        ("disk.temp", "ata"),
        ("net.rx", "iphlp"),
        ("frame.fps", "presentmon"),
    ];

    const THIS_MACHINE_FACTS: [(&str, &str); 20] = [
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
        ("cpu.vendor", "AuthenticAMD"),
        ("cpu.family", "0x1A"),
        ("cpu.model", "0x44"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.kind", "discrete"),
        ("gpu.1.device", "1002:13C0"),
        ("gpu.1.name", "AMD Radeon(TM) Graphics"),
        ("gpu.1.kind", "integrated"),
        ("memory.count", "2"),
        ("memory.0.type", "DDR5"),
        ("memory.1.type", "DDR5"),
        ("board.manufacturer", "Micro-Star International Co., Ltd."),
        ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
        ("disk.count", "2"),
        ("disk.0.model", "WD_BLACK SN850X 4000GB"),
        ("disk.1.model", "WDC WD80EAAZ-00BXBB0"),
        ("net.count", "1"),
        ("net.0.alias", "Wi-Fi"),
    ];

    fn this_machine() -> Input {
        let mut statuses = ok(&THIS_MACHINE_SOURCES);
        statuses.insert("battery".to_owned(), unavailable(ReasonCode::NotPresent));
        Input {
            statuses: Some(statuses),
            service_state: Some(perfy_wire::ui::ServiceState::Running),
            series: series(&THIS_MACHINE_SERIES),
            facts: Some(facts(&THIS_MACHINE_FACTS)),
            connected_nets: None,
            degraded_values: None,
            no_agent_in_session: false,
            agent_session: AgentSession::Console,
        }
    }

    /// An i9-13900K with an RTX 4090 and the UHD 770, on an ASUS board, without the broker feature, PresentMon or a
    /// Kraken: what a first Intel user sees.
    fn intel_without_broker() -> Input {
        let mut statuses = ok(&[
            "pdh-cpu", "pdh-mem", "emi", "nt-proc", "pdh", "d3dkmt", "nvme", "iphlp", "wlan",
            "nvml", "agent",
        ]);
        let broker = SourceStatus::Unavailable {
            reason: ReasonCode::BrokerNotRunning,
            detail: "the hardware sensors service is not installed".to_owned(),
        };
        statuses.insert("pawnio".to_owned(), broker.clone());
        statuses.insert("rmsdk".to_owned(), broker);
        statuses.insert("presentmon".to_owned(), unavailable(ReasonCode::NotPresent));
        statuses.insert("kraken".to_owned(), unavailable(ReasonCode::NotPresent));
        statuses.insert("battery".to_owned(), unavailable(ReasonCode::NotPresent));
        statuses.insert("ata".to_owned(), unavailable(ReasonCode::NotPresent));
        statuses.insert(
            "adlx".to_owned(),
            unavailable(ReasonCode::VendorRuntimeMissing),
        );
        Input {
            statuses: Some(statuses),
            service_state: Some(perfy_wire::ui::ServiceState::Running),
            series: series(&[
                ("cpu.busy", "pdh-cpu"),
                ("proc.count", "nt-proc"),
                ("cpu.power.package", "emi"),
                ("mem.used", "pdh-mem"),
                ("gpu.util.3d", "pdh"),
                ("gpu.temp", "nvml"),
                ("gpu.temp", "d3dkmt"),
                ("disk.read.bytes", "pdh"),
                ("disk.temp", "nvme"),
                ("net.rx", "iphlp"),
                ("net.wifi.signal", "wlan"),
            ]),
            facts: Some(facts(&[
                ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
                ("cpu.vendor", "GenuineIntel"),
                ("cpu.family", "0x6"),
                ("cpu.model", "0xB7"),
                ("gpu.0.device", "10DE:2684"),
                ("gpu.0.name", "NVIDIA GeForce RTX 4090"),
                ("gpu.0.kind", "discrete"),
                ("gpu.1.device", "8086:A780"),
                ("gpu.1.name", "Intel(R) UHD Graphics 770"),
                ("gpu.1.kind", "integrated"),
                ("memory.count", "2"),
                ("memory.0.type", "DDR5"),
                ("board.manufacturer", "ASUSTeK COMPUTER INC."),
                ("board.product", "ROG STRIX Z790-E GAMING WIFI"),
                ("disk.0.model", "Samsung SSD 990 PRO 2TB"),
            ])),
            connected_nets: None,
            degraded_values: None,
            no_agent_in_session: false,
            agent_session: AgentSession::Console,
        }
    }

    /// A Ryzen 5 8600G with its Radeon 760M only, no SATA drive, no Wi-Fi and no Kraken.
    fn apu_without_discrete_gpu() -> Input {
        let mut statuses = ok(&[
            "pdh-cpu",
            "pdh-mem",
            "emi",
            "nt-proc",
            "pdh",
            "d3dkmt",
            "nvme",
            "iphlp",
            "adlx",
            "adl",
            "rmsdk",
            "pawnio",
            "presentmon",
        ]);
        for s in ["kraken", "ata", "wlan", "nvml", "battery"] {
            statuses.insert(s.to_owned(), unavailable(ReasonCode::NotPresent));
        }
        Input {
            statuses: Some(statuses),
            service_state: Some(perfy_wire::ui::ServiceState::Running),
            series: series(&[
                ("cpu.busy", "pdh-cpu"),
                ("proc.count", "nt-proc"),
                ("cpu.power.package", "emi"),
                ("cpu.ppt", "rmsdk"),
                ("cpu.tctl", "rmsdk"),
                ("cpu.tctl", "pawnio"),
                ("board.temp", "pawnio"),
                ("mem.used", "pdh-mem"),
                ("mem.dimm.temp", "pawnio"),
                ("gpu.util.3d", "pdh"),
                ("gpu.temp", "adlx"),
                ("gpu.util.memory", "adl"),
                ("disk.read.bytes", "pdh"),
                ("disk.temp", "nvme"),
                ("net.rx", "iphlp"),
            ]),
            facts: Some(facts(&[
                ("cpu.name", "AMD Ryzen 5 8600G w/ Radeon 760M Graphics"),
                ("cpu.vendor", "AuthenticAMD"),
                ("cpu.family", "0x19"),
                ("cpu.model", "0x75"),
                ("gpu.0.device", "1002:15BF"),
                ("gpu.0.name", "AMD Radeon 760M Graphics"),
                ("gpu.0.kind", "integrated"),
                ("gpu.1.device", "1414:008C"),
                ("gpu.1.name", "Microsoft Basic Render Driver"),
                ("memory.count", "2"),
                ("memory.0.type", "DDR5"),
                ("board.manufacturer", "Micro-Star International Co., Ltd."),
                ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
                ("disk.0.model", "WD_BLACK SN850X 1000GB"),
            ])),
            connected_nets: None,
            degraded_values: None,
            no_agent_in_session: false,
            agent_session: AgentSession::Console,
        }
    }

    fn row(s: &Support, c: Component) -> &Row {
        s.row(c).expect("every component has a row")
    }

    fn state(s: &Support, c: Component) -> State {
        row(s, c).state
    }

    fn keys(s: &Support, c: Component) -> Vec<String> {
        row(s, c).lines.iter().map(|l| l.key.clone()).collect()
    }

    fn text_of(s: &Support, key: &str) -> String {
        s.rows
            .iter()
            .flat_map(|r| &r.lines)
            .find(|l| l.key == key)
            .map(|l| l.text.clone())
            .unwrap_or_else(|| panic!("no line {key}"))
    }

    #[test]
    fn this_machine_is_supported_everywhere() {
        let s = assess(&this_machine());
        // A desktop: no battery (LAP-06).
        for r in s.rows.iter().filter(|r| r.component != Component::Battery) {
            assert_eq!(r.state, State::Supported, "{r:?}");
            assert!(r.lines.iter().all(|l| !l.kind.is_limit()), "{r:?}");
        }
        assert!(!s.has_limit());
        assert_eq!(s.notice(), None);
        assert!(s.limit_keys().is_empty());
        assert_eq!(s.summary(), "All 8 components of this PC are supported");
    }

    /// #153: the SDK's reads failing (a temporary error, then the crash loop) name AMD Software's CPU metrics as the
    /// likely cause (#148); another reason of the SDK (the broker not running) does not.
    #[test]
    fn failing_sdk_reads_name_amd_softwares_cpu_metrics() {
        for reason in [ReasonCode::Transient, ReasonCode::CrashLoop] {
            let mut input = this_machine();
            if let Some(statuses) = input.statuses.as_mut() {
                statuses.insert(
                    "rmsdk".to_owned(),
                    SourceStatus::Unavailable {
                        reason,
                        detail: "GetCPUParameters: Sdk(-1)".to_owned(),
                    },
                );
            }
            input.series.retain(|(_, source)| source != "rmsdk");
            let text = text_of(&assess(&input), "cpu.rmsdk");
            assert!(text.contains("CPUMetricsServer.exe"), "{reason:?}: {text}");
            assert!(
                text.starts_with(&format!("{}: not read", source_names::rmsdk_reads(true))),
                "{reason:?}: {text}"
            );
        }
        let mut input = this_machine();
        if let Some(statuses) = input.statuses.as_mut() {
            statuses.insert(
                "rmsdk".to_owned(),
                SourceStatus::Unavailable {
                    reason: ReasonCode::BrokerNotRunning,
                    detail: String::new(),
                },
            );
        }
        input.series.retain(|(_, source)| source != "rmsdk");
        let text = text_of(&assess(&input), "cpu.rmsdk");
        assert!(!text.contains("CPUMetricsServer"), "{text}");
    }

    /// DEC-166 (BC-2750): PawnIO switched off by Perfy's safety check is one cause, not a limitation of three
    /// components: BIOS and board Off with the reason, CPU and Memory Supported with one weak short line each, no Now
    /// line and no limitation key; the summary names it as off, not partial.
    #[test]
    fn a_source_switched_off_is_one_cause_and_no_limitation() {
        let mut input = this_machine();
        input.statuses.as_mut().expect("statuses").insert(
            "pawnio".to_owned(),
            SourceStatus::Unavailable {
                reason: ReasonCode::UnexpectedSideEffect,
                detail: "1 side effect(s)".to_owned(),
            },
        );
        let s = assess(&input);
        assert_eq!(state(&s, Component::Board), State::Off);
        assert_eq!(state(&s, Component::Cpu), State::Supported);
        assert_eq!(state(&s, Component::Memory), State::Supported);
        assert_eq!(
            text_of(&s, "board.chip"),
            "Temperatures, voltages and fans: off. Perfy turned PawnIO off as a precaution; About, Sources says why and how to turn it back on."
        );
        assert_eq!(
            text_of(&s, "cpu.ccd"),
            "CCD temperatures: not read while PawnIO is off."
        );
        assert_eq!(
            text_of(&s, "memory.dimm"),
            "DIMM temperatures: not read while PawnIO is off."
        );
        assert_eq!(s.notice(), None);
        assert!(s.limit_keys().is_empty());
        assert_eq!(
            s.summary(),
            "7 of the 8 components of this PC supported; off: BIOS and board; not on this computer: Battery"
        );
        // Know your PC (DEC-157): the row switched off, and the rows with a short off line, have a "Why?".
        for c in [Component::Board, Component::Cpu, Component::Memory] {
            assert!(explains(row(&s, c)), "{c:?}");
        }
        assert!(!explains(row(&s, Component::Gpu)));
        // Turned off in the configuration: Off too, with its own reason.
        input.statuses.as_mut().expect("statuses").insert(
            "pawnio".to_owned(),
            SourceStatus::Disabled {
                reason: ReasonCode::DisabledByConfig,
            },
        );
        let s = assess(&input);
        assert_eq!(state(&s, Component::Board), State::Off);
        let turned_off = format!(
            "Temperatures, voltages and fans: off. {}",
            source_names::source_reason_sentence("pawnio", ReasonCode::DisabledByConfig)
        );
        assert_eq!(text_of(&s, "board.chip"), turned_off);
        // Item 499: as the collector reports the broker's switch (`broker_client::absent_reason`).
        input.statuses.as_mut().expect("statuses").insert(
            "pawnio".to_owned(),
            SourceStatus::Unavailable {
                reason: ReasonCode::DisabledByConfig,
                detail: "[vendors] pawnio = \"off\" in config.toml".to_owned(),
            },
        );
        let s = assess(&input);
        assert_eq!(state(&s, Component::Board), State::Off);
        assert_eq!(text_of(&s, "board.chip"), turned_off);
    }

    #[test]
    fn this_machine_names_its_devices() {
        let s = assess(&this_machine());
        assert_eq!(
            row(&s, Component::Cpu).device,
            "AMD Ryzen 9 9950X3D 16-Core Processor"
        );
        // The integrated GPU is left out while a discrete one is there.
        assert_eq!(row(&s, Component::Gpu).device, "AMD Radeon RX 9070");
        assert_eq!(row(&s, Component::Memory).device, "2 modules, DDR5");
        assert_eq!(
            row(&s, Component::Board).device,
            "Micro-Star International Co., Ltd. MPG X870E CARBON WIFI (MS-7E49)"
        );
        assert_eq!(row(&s, Component::Cooler).device, KRAKEN);
        assert_eq!(
            row(&s, Component::Storage).device,
            "WD_BLACK SN850X 4000GB, WDC WD80EAAZ-00BXBB0"
        );
        // LC-18: the Network row named no adapter.
        assert_eq!(row(&s, Component::Network).device, "Wi-Fi");
    }

    /// LD-09: with the window's live data, the Network row names the connected adapters and counts the others; it
    /// listed five aliases ("Wi-Fi 3, Wi-Fi 2, Wi-Fi 4, Wi-Fi, Ethernet") of which two were connected. Without live
    /// data, or with none of them connected, it lists every adapter.
    #[test]
    fn the_network_row_names_the_connected_adapters_and_counts_the_others() {
        let mut input = this_machine();
        let adapters = ["Wi-Fi 3", "Wi-Fi 2", "Wi-Fi 4", "Wi-Fi", "Ethernet"];
        let facts = input.facts.get_or_insert_with(BTreeMap::new);
        facts.insert("net.count".to_owned(), "5".to_owned());
        for (i, alias) in adapters.iter().enumerate() {
            facts.insert(format!("net.{i}.entity"), format!("net/{{0000000{i}}}"));
            facts.insert(format!("net.{i}.alias"), (*alias).to_owned());
        }
        let device = |input: &Input| row(&assess(input), Component::Network).device.clone();
        assert_eq!(device(&input), "Wi-Fi 3, Wi-Fi 2, Wi-Fi 4, Wi-Fi, Ethernet");
        input.connected_nets = Some(BTreeSet::new());
        assert_eq!(device(&input), "Wi-Fi 3, Wi-Fi 2, Wi-Fi 4, Wi-Fi, Ethernet");
        input.connected_nets = Some(
            ["net/{00000003}", "net/{00000004}"]
                .map(str::to_owned)
                .into(),
        );
        assert_eq!(
            device(&input),
            "Wi-Fi, Ethernet and 3 adapters not connected"
        );
        input.connected_nets = Some(["net/{00000003}"].map(str::to_owned).into());
        let one = ["Wi-Fi", "Ethernet"];
        let facts = input.facts.get_or_insert_with(BTreeMap::new);
        facts.retain(|k, _| !k.starts_with("net."));
        for (i, alias) in one.iter().enumerate() {
            facts.insert(
                format!("net.{i}.entity"),
                format!("net/{{0000000{}}}", i + 3),
            );
            facts.insert(format!("net.{i}.alias"), (*alias).to_owned());
        }
        assert_eq!(device(&input), "Wi-Fi and 1 adapter not connected");
    }

    /// The installed service lists no `wlan`: a weak note, not a limitation.
    #[test]
    fn a_source_an_older_service_does_not_list_is_a_note() {
        let s = assess(&this_machine());
        let network = row(&s, Component::Network);
        assert_eq!(network.state, State::Supported);
        assert_eq!(
            network.lines.iter().map(|l| l.kind).collect::<Vec<_>>(),
            [LineKind::Note]
        );
        assert!(text_of(&s, "network.wlan").contains("does not report Wi-Fi"));
    }

    #[test]
    fn an_intel_machine_without_the_broker_is_partial_with_its_reasons() {
        let s = assess(&intel_without_broker());
        assert_eq!(state(&s, Component::Cpu), State::Partial);
        // Item 221: the IntelMSR module is not pinned, so the line says that this version does not read it,
        // and does not send the user to install the service.
        let msr = text_of(&s, "cpu.intel-msr");
        assert_eq!(msr, intel_msr_silent(false));
        assert!(!msr.contains(OPEN_SETUP), "{msr}");
        // Item 211: nothing about AMD's SDK on an Intel CPU, whatever the rmsdk source says.
        assert!(
            s.rows
                .iter()
                .flat_map(|r| r.lines.iter())
                .all(|l| !l.text.contains("Ryzen Master")),
            "{s:#?}"
        );
        // The 13900K has a row in the facts table, from offline knowledge.
        assert!(text_of(&s, "cpu.facts").contains("not checked at the vendor page"));
        // The RTX 4090 counts, the UHD 770 does not; NVML delivers but is unchecked on a real card.
        assert_eq!(row(&s, Component::Gpu).device, "NVIDIA GeForce RTX 4090");
        assert_eq!(keys(&s, Component::Gpu), ["gpu.nvml-unchecked"]);
        assert_eq!(state(&s, Component::Gpu), State::Partial);
        assert!(text_of(&s, "memory.dimm").contains("AMD chipsets only"));
        assert_eq!(state(&s, Component::Board), State::Partial);
        assert!(text_of(&s, "board.chip").contains("hardware sensors service"));
        assert_eq!(state(&s, Component::Cooler), State::Absent);
        assert_eq!(state(&s, Component::Storage), State::Supported);
        assert_eq!(state(&s, Component::Network), State::Supported);
        assert_eq!(state(&s, Component::Frames), State::Partial);
        assert!(text_of(&s, "frames.presentmon").contains("Frame timing component"));
        assert_eq!(
            s.notice().as_deref(),
            Some(
                "Hardware support: CPU partial, GPU partial, Memory partial, BIOS and board partial, Frame timing \
             partial. Some readings are missing or unchecked on this computer; Components says which and why."
            )
        );
    }

    /// Item 221: on a laptop (a lid, or a system battery) the board sensors are the embedded controller's, which
    /// Perfy does not read: Not supported, with that reason, never "install the service"; a desktop keeps its line.
    #[test]
    fn a_laptops_board_sensors_are_not_supported_without_sending_the_user_to_install() {
        for laptop in [("system.lid", "yes"), ("battery.count", "1")] {
            let mut input = intel_without_broker();
            input.facts = Some(facts(&[
                ("cpu.name", "Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz"),
                ("cpu.vendor", "GenuineIntel"),
                ("board.manufacturer", "LENOVO"),
                ("board.product", "20M8L38033"),
                laptop,
            ]));
            let s = assess(&input);
            assert_eq!(
                state(&s, Component::Board),
                State::NotSupported,
                "{laptop:?}"
            );
            assert_eq!(text_of(&s, "board.chip"), LAPTOP_BOARD);
        }
        let desktop = assess(&intel_without_broker());
        assert!(text_of(&desktop, "board.chip").contains("hardware sensors service"));
    }

    /// Item 241 (DEC-202): a laptop's ACPI thermal zones add a note to the board row, which stays Not supported for
    /// its embedded controller; a PC without a zone has no line about them.
    #[test]
    fn thermal_zones_read_add_a_note_and_no_zone_adds_nothing() {
        let mut input = intel_without_broker();
        input.facts = Some(facts(&[
            ("cpu.vendor", "GenuineIntel"),
            ("system.lid", "yes"),
        ]));
        if let Some(st) = input.statuses.as_mut() {
            st.insert("pdh-tz".to_owned(), SourceStatus::Ok);
        }
        input
            .series
            .extend(series(&[("board.temp.zone", "pdh-tz")]));
        let s = assess(&input);
        assert_eq!(text_of(&s, "board.zones"), THERMAL_ZONES_READ);
        assert_eq!(text_of(&s, "board.chip"), LAPTOP_BOARD);
        assert_eq!(state(&s, Component::Board), State::NotSupported);
        let mut desktop = intel_without_broker();
        if let Some(st) = desktop.statuses.as_mut() {
            st.insert("pdh-tz".to_owned(), unavailable(ReasonCode::NotPresent));
        }
        let d = assess(&desktop);
        assert!(
            d.rows
                .iter()
                .flat_map(|r| r.lines.iter())
                .all(|l| l.key != "board.zones"),
            "{d:#?}"
        );
    }

    /// The AMD runtime that a machine without an AMD GPU lacks is not asked for.
    #[test]
    fn a_vendor_library_is_asked_only_for_a_gpu_of_its_vendor() {
        let s = assess(&intel_without_broker());
        assert!(
            s.rows
                .iter()
                .flat_map(|r| &r.lines)
                .all(|l| !l.text.contains("AMD graphics driver")),
            "{s:?}"
        );
    }

    #[test]
    fn a_machine_without_a_discrete_gpu_or_absent_devices_has_no_limitation_for_them() {
        let s = assess(&apu_without_discrete_gpu());
        assert_eq!(row(&s, Component::Gpu).device, "AMD Radeon 760M Graphics");
        assert_eq!(state(&s, Component::Gpu), State::Supported);
        assert_eq!(state(&s, Component::Cooler), State::Absent);
        assert_eq!(
            row(&s, Component::Cooler).lines,
            [Line {
                key: "cooler.none".to_owned(),
                kind: LineKind::Note,
                text: NO_KRAKEN.to_owned()
            }]
        );
        assert_eq!(state(&s, Component::Storage), State::Supported);
        assert_eq!(state(&s, Component::Network), State::Supported);
        assert!(row(&s, Component::Storage).lines.is_empty());
        assert!(row(&s, Component::Network).lines.is_empty());
        // An APU has no CCD temperature register Perfy reads: no CCD line. Its facts row is offline knowledge.
        assert_eq!(keys(&s, Component::Cpu), ["cpu.facts"]);
        assert_eq!(
            s.limit_keys().into_iter().collect::<Vec<_>>(),
            ["cpu.facts"]
        );
    }

    #[test]
    fn a_machine_whose_only_adapter_is_microsofts_has_no_gpu() {
        let mut input = this_machine();
        let f = input.facts.as_mut().expect("facts");
        f.retain(|k, _| !k.starts_with("gpu."));
        f.insert("gpu.0.device".to_owned(), "1414:008C".to_owned());
        let s = assess(&input);
        assert_eq!(state(&s, Component::Gpu), State::Absent);
        assert!(row(&s, Component::Gpu).device.is_empty());
    }

    #[test]
    fn an_unchecked_ccd_layout_is_named() {
        let mut input = this_machine();
        let f = input.facts.as_mut().expect("facts");
        f.insert(
            "cpu.name".to_owned(),
            "AMD Ryzen 9 7950X 16-Core Processor".to_owned(),
        );
        f.insert("cpu.family".to_owned(), "0x19".to_owned());
        f.insert("cpu.model".to_owned(), "0x61".to_owned());
        input
            .series
            .remove(&("cpu.temp.ccd".to_owned(), "pawnio".to_owned()));
        let s = assess(&input);
        assert_eq!(state(&s, Component::Cpu), State::Partial);
        assert_eq!(
            text_of(&s, "cpu.ccd"),
            "CCD temperatures: not read. The register layout of Zen 4 desktop (Raphael) is not checked on such a CPU \
         yet."
        );
        assert_eq!(keys(&s, Component::Cpu), ["cpu.facts", "cpu.ccd"]);
    }

    #[test]
    fn optional_parts_say_what_installing_them_adds() {
        let mut input = this_machine();
        let st = input.statuses.as_mut().expect("statuses");
        st.insert("pawnio".to_owned(), unavailable(ReasonCode::NotPresent));
        st.insert("rmsdk".to_owned(), unavailable(ReasonCode::NotPresent));
        let s = assess(&input);
        assert_eq!(
            text_of(&s, "cpu.rmsdk"),
            format!(
                "{}: not read. {RMSDK_MISSING}",
                source_names::rmsdk_reads(false)
            )
        );
        assert_eq!(
            text_of(&s, "cpu.ccd"),
            format!("CCD temperatures: not read. {PAWNIO_MISSING}")
        );
        assert_eq!(
            text_of(&s, "board.chip"),
            format!("Temperatures, voltages and fans: not read. {PAWNIO_MISSING}")
        );
        assert_eq!(
            text_of(&s, "memory.dimm"),
            format!("DIMM temperatures: not read. {PAWNIO_MISSING}")
        );
        for c in [Component::Cpu, Component::Memory, Component::Board] {
            assert_eq!(state(&s, c), State::Partial, "{c:?}");
        }
    }

    /// Item 546 (546-tests-2): Explain's line for a CPU limit source without any series of the broker's sources
    /// (`perfy_analyze::explain::missing_text`, which the collector writes) names the service as the window does and
    /// sends the reader to Components, whose line for the Ryzen Master SDK says, while the service is not installed
    /// (the status lists neither of its sources), that it is not and what installing it adds. Explain said "the Perfy
    /// broker service is not running", a name the window does not use, for a service that was not installed.
    #[test]
    fn explain_sends_the_reader_to_the_components_line_of_a_service_not_installed() {
        use perfy_analyze::explain::{BROKER_SERVICE, SERVICE_STATE_PAGE};
        let mut input = this_machine();
        let st = input.statuses.as_mut().expect("statuses");
        st.remove("rmsdk");
        st.remove("pawnio");
        input
            .series
            .retain(|(_, source)| source != "rmsdk" && source != "pawnio");
        assert_eq!(
            (
                text_of(&assess(&input), "cpu.rmsdk"),
                SERVICE_STATE_PAGE.starts_with(crate::ui::app::Page::Components.title()),
                BROKER_MISSING_FOR_RMSDK.starts_with(BROKER_SERVICE),
            ),
            (
                format!(
                    "{}: not read. {BROKER_MISSING_FOR_RMSDK}",
                    source_names::rmsdk_reads(false)
                ),
                true,
                true
            )
        );
    }

    /// This machine with both broker sources in `status` and none of their series.
    fn broker_sources_as(status: &SourceStatus) -> Input {
        let mut input = this_machine();
        let st = input.statuses.as_mut().expect("statuses");
        for source in source_names::BROKER_SOURCES {
            st.insert(source.to_owned(), status.clone());
        }
        input
            .series
            .retain(|(_, source)| !source_names::BROKER_SOURCES.contains(&source.as_str()));
        input
    }

    /// The texts of every line of `s` that say "not installed".
    fn not_installed(s: &Support) -> Vec<String> {
        s.rows
            .iter()
            .flat_map(|r| &r.lines)
            .filter(|l| l.text.contains("not installed"))
            .map(|l| l.text.clone())
            .collect()
    }

    /// The texts of the lines of `s` that say "not installed" without giving About's Change components, or that name
    /// Settings > Apps, after at least one such line was found (`None` when no line says "not installed").
    fn without_the_route(s: &Support) -> Option<Vec<String>> {
        let lines = not_installed(s);
        (!lines.is_empty()).then(|| {
            lines
                .into_iter()
                .filter(|l| !l.contains(OPEN_SETUP) || l.contains("Settings > Apps"))
                .collect()
        })
    }

    /// Item 619 (R-B-05): the lines of the hardware sensors service not installed (the status lists neither broker
    /// source) ended with "Modify for Perfy in Settings > Apps adds it.", a page that disables Change components for
    /// a standard account (DEC-194 item 10); they now give About's Change components, which every account has.
    #[test]
    fn a_service_not_installed_sends_the_reader_to_change_components_on_about() {
        let mut input = broker_sources_as(&SourceStatus::Ok);
        let st = input.statuses.as_mut().expect("statuses");
        for source in source_names::BROKER_SOURCES {
            st.remove(source);
        }
        assert_eq!(without_the_route(&assess(&input)), Some(Vec::new()));
    }

    /// Item 619 (R-B-05): a listed broker source without its connection (the service is installed and not running)
    /// gives the same route, with Repair for a service whose box is ticked already.
    #[test]
    fn a_service_not_running_sends_the_reader_to_repair_from_about() {
        let s = assess(&broker_sources_as(&SourceStatus::Unavailable {
            reason: ReasonCode::BrokerNotRunning,
            detail: "the pipe is closed".to_owned(),
        }));
        assert_eq!(
            (
                without_the_route(&s),
                text_of(&s, "cpu.rmsdk").contains("or press Repair if it is ticked already"),
            ),
            (Some(Vec::new()), true)
        );
    }

    /// Item 619 (R-B-05): PresentMon not installed (Frame timing left out of the setup) gives the same route, with
    /// the Frame timing box.
    #[test]
    fn frame_timing_not_installed_sends_the_reader_to_change_components_on_about() {
        let mut input = this_machine();
        input
            .statuses
            .as_mut()
            .expect("statuses")
            .insert("presentmon".to_owned(), unavailable(ReasonCode::NotPresent));
        input.series.retain(|(_, source)| source != "presentmon");
        let s = assess(&input);
        assert_eq!(
            (
                without_the_route(&s),
                not_installed(&s)
                    .iter()
                    .any(|l| l.contains("tick Frame timing")),
            ),
            (Some(Vec::new()), true)
        );
    }

    /// The lines of `s` that name the hardware sensors service and break a promise rule: a line read through PawnIO
    /// that does not ask for PawnIO first, one read through the Ryzen Master SDK that does not ask for the SDK first
    /// (when `first` is set), or one that does not end with [`READINGS_FOLLOW`]; with the count of lines checked.
    fn broken_promises(s: &Support, first: bool) -> (usize, Vec<String>) {
        let lines: Vec<&str> = s
            .rows
            .iter()
            .flat_map(|r| &r.lines)
            .map(|l| l.text.as_str())
            .filter(|t| t.contains("hardware sensors service is not installed"))
            .collect();
        let broken = lines
            .iter()
            .filter(|t| {
                let pawnio = t.contains("through it and PawnIO.");
                let sdk = t.contains("through it and the Ryzen Master SDK.");
                (first && pawnio && !t.contains("Install PawnIO first"))
                    || (first && sdk && !t.contains("Install the Ryzen Master SDK first"))
                    || !t.ends_with(READINGS_FOLLOW)
            })
            .map(|t| (*t).to_owned())
            .collect();
        (lines.len(), broken)
    }

    /// Review of item 619 (BC-3835): the setup shows its hardware sensors box when PawnIO or, on an AMD CPU, the
    /// Ryzen Master SDK is found, and configures the service for PawnIO only when PawnIO is there. The lines of a
    /// service not installed promised the readings once the box was ticked, which was false with the other
    /// prerequisite only; each now asks for its own prerequisite first and promises the readings or the line's
    /// reason.
    #[test]
    fn a_service_not_installed_asks_for_each_lines_own_prerequisite_first() {
        let mut input = broker_sources_as(&SourceStatus::Ok);
        let st = input.statuses.as_mut().expect("statuses");
        for source in source_names::BROKER_SOURCES {
            st.remove(source);
        }
        let (checked, broken) = broken_promises(&assess(&input), true);
        assert_eq!((checked > 1, broken), (true, Vec::<String>::new()));
    }

    /// Review of item 619 (BC-3835): a service installed and not running may lack PawnIO or the SDK, which the
    /// window cannot tell; the line promises the readings once the service runs, or the line's reason.
    #[test]
    fn a_service_not_running_promises_the_readings_or_the_reason() {
        let s = assess(&broker_sources_as(&SourceStatus::Unavailable {
            reason: ReasonCode::BrokerNotRunning,
            detail: "the pipe is closed".to_owned(),
        }));
        let lines: Vec<&str> = s
            .rows
            .iter()
            .flat_map(|r| &r.lines)
            .map(|l| l.text.as_str())
            .filter(|t| t.contains("not installed or not running"))
            .collect();
        let broken: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|t| !t.ends_with(READINGS_FOLLOW))
            .collect();
        assert_eq!((lines.is_empty(), broken), (false, Vec::<&str>::new()));
    }

    /// Item 619 (BC-3787): a console host started without `--broker-pipe` lists both broker sources as
    /// `DisabledByConfig` with its own detail. Components gave them the service's sentence for that reason (the
    /// settings file turns them off) before the console host listed them, "is not installed" for the missing
    /// entries; each line now says how to connect the console host, and no line says "not installed".
    #[test]
    fn a_console_host_without_a_broker_pipe_is_not_called_a_service_not_installed() {
        let s = assess(&broker_sources_as(&SourceStatus::Unavailable {
            reason: ReasonCode::DisabledByConfig,
            detail: perfy_model::source_names::BROKER_NOT_CONNECTED.to_owned(),
        }));
        assert_eq!(
            (
                not_installed(&s),
                text_of(&s, "cpu.rmsdk"),
                text_of(&s, "board.chip"),
            ),
            (
                Vec::<String>::new(),
                format!(
                    "{}: not read. {}",
                    source_names::rmsdk_reads(false),
                    source_names::CONSOLE_WITHOUT_BROKER
                ),
                format!(
                    "Temperatures, voltages and fans: not read. {}",
                    source_names::CONSOLE_WITHOUT_BROKER
                ),
            )
        );
    }

    /// Item 619 (BC-3787): a service whose query of the service manager failed lists both broker sources as
    /// `BrokerNotRunning` with the "could not be queried" detail; Components says so and what to do, never that the
    /// hardware sensors service is not installed or how to add it.
    #[test]
    fn a_failed_query_of_the_service_manager_is_not_called_a_service_not_installed() {
        let s = assess(&broker_sources_as(&SourceStatus::Unavailable {
            reason: ReasonCode::BrokerNotRunning,
            detail: format!(
                "{}: Win32 error 1722",
                perfy_model::source_names::BROKER_NOT_QUERIED
            ),
        }));
        assert_eq!(
            (not_installed(&s), text_of(&s, "cpu.rmsdk")),
            (
                Vec::<String>::new(),
                format!(
                    "{}: not read. {}",
                    source_names::rmsdk_reads(false),
                    source_names::BROKER_NOT_QUERIED
                ),
            )
        );
    }

    /// Item 619: the broker's switch in `config.toml` keeps the service's sentence, which names the file and the
    /// setting: only the console host's own detail gets the console host's words.
    #[test]
    fn the_broker_switch_of_the_settings_file_keeps_its_sentence() {
        let s = assess(&broker_sources_as(&SourceStatus::Unavailable {
            reason: ReasonCode::DisabledByConfig,
            detail: "[vendors] pawnio = \"off\" in config.toml".to_owned(),
        }));
        assert_eq!(
            text_of(&s, "board.chip"),
            format!(
                "Temperatures, voltages and fans: off. {}",
                source_names::source_reason_sentence("pawnio", ReasonCode::DisabledByConfig)
            )
        );
    }

    /// Item 496: `VendorRuntimeMissing` is a Visual C++ runtime file missing from System32
    /// (`perfy_win::vendor::Refusal::RuntimeMissing`), not the vendor's software: the line says which file to
    /// install, never that the SDK or the graphics driver is not installed.
    #[test]
    fn a_missing_runtime_file_is_not_called_a_missing_driver_or_sdk() {
        for (source, key) in [("rmsdk", "cpu.rmsdk"), ("nvml", "gpu.nvml")] {
            let mut input = if source == "nvml" {
                intel_without_broker()
            } else {
                this_machine()
            };
            input.statuses.as_mut().expect("statuses").insert(
                source.to_owned(),
                unavailable(ReasonCode::VendorRuntimeMissing),
            );
            let text = text_of(&assess(&input), key);
            assert!(
                text.contains("Microsoft Visual C++ runtime file")
                    && !text.contains("is not installed"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_board_without_a_chip_perfy_reads_is_not_supported_and_an_unchecked_board_is_partial() {
        let mut input = this_machine();
        input.series.retain(|(m, _)| !m.starts_with("board."));
        let s = assess(&input);
        assert_eq!(state(&s, Component::Board), State::NotSupported);
        assert!(text_of(&s, "board.chip").contains("NCT6687D"));
        let mut input = this_machine();
        input.facts.as_mut().expect("facts").insert(
            "board.product".to_owned(),
            "MAG B650 TOMAHAWK WIFI (MS-7D75)".to_owned(),
        );
        let s = assess(&input);
        assert_eq!(state(&s, Component::Board), State::Partial);
        assert_eq!(keys(&s, Component::Board), ["board.names"]);
    }

    /// BC-287: an MSI 800-series board is Supported, with a note (not a limitation) that its input names follow the
    /// family's layout, checked against HWiNFO on one of its boards.
    #[test]
    fn an_800_series_board_is_supported_with_the_family_note() {
        let mut input = this_machine();
        input.facts.as_mut().expect("facts").insert(
            "board.product".to_owned(),
            "MPG Z890I EDGE TI WIFI (MS-7E30)".to_owned(),
        );
        let s = assess(&input);
        assert_eq!(
            (
                state(&s, Component::Board),
                row(&s, Component::Board).lines.clone()
            ),
            (
                State::Supported,
                vec![Line {
                    key: "board.names".to_owned(),
                    kind: LineKind::Note,
                    text: BOARD_FAMILY_NAMES.to_owned()
                }]
            )
        );
    }

    /// BC-287: only an MSI product (an MS code) of an 800-series chipset is the checked family.
    #[test]
    fn the_checked_board_family_needs_an_msi_800_series_product() {
        let checked: Vec<bool> = [
            Some("PRO X870-P WIFI (MS-7E47)"),
            Some("MAG B650 TOMAHAWK WIFI (MS-7D75)"),
            Some("X870E desktop board"),
            Some("ROG STRIX B850-F GAMING WIFI"),
            None,
        ]
        .into_iter()
        .map(checked_board_family)
        .collect();
        assert_eq!(checked, [true, false, false, false, false]);
    }

    /// A listed Kraken that has sent no status report (the agent's Degraded state, forwarded as Unavailable with its
    /// detail): a passing line, not a limitation, and the row names the model from the detail.
    #[test]
    fn a_kraken_without_status_reports_is_named_and_not_a_limitation() {
        let mut input = this_machine();
        input.series.retain(|(m, _)| !m.starts_with("cooler."));
        input.statuses.as_mut().expect("statuses").insert(
            "kraken".to_owned(),
            SourceStatus::Unavailable {
                reason: ReasonCode::NotSupported,
                detail: "NZXT Kraken 2024 Elite RGB: no status report from the cooler yet; Perfy does not ask the \
                         cooler for one"
                    .to_owned(),
            },
        );
        let s = assess(&input);
        let r = row(&s, Component::Cooler);
        assert_eq!(
            (r.state, r.device.as_str(), r.lines.clone()),
            (
                State::NotChecked,
                "NZXT Kraken 2024 Elite RGB",
                vec![Line {
                    key: "cooler.kraken".to_owned(),
                    kind: LineKind::NotNow,
                    text: format!(
                        "Coolant temperature, pump and fan: not read now. {KRAKEN_SILENT}"
                    )
                }]
            )
        );
    }

    #[test]
    fn unknown_energy_meter_channels_are_unchecked() {
        let mut input = this_machine();
        input.facts.as_mut().expect("facts").insert(
            "emi.unknown_channels".to_owned(),
            "RAPL_Package0_DRAM,RAPL_Package0_PSYS".to_owned(),
        );
        let s = assess(&input);
        assert_eq!(state(&s, Component::Cpu), State::Partial);
        assert_eq!(
            text_of(&s, "cpu.emi-channels"),
            "Energy meter channels Perfy does not know: RAPL_Package0_DRAM, RAPL_Package0_PSYS. They are not stored."
        );
    }

    #[test]
    fn passing_states_are_not_checked_and_not_limitations() {
        let mut input = this_machine();
        let st = input.statuses.as_mut().expect("statuses");
        for s in ["adlx", "adl", "kraken"] {
            st.insert(s.to_owned(), unavailable(ReasonCode::NoAgentInSession));
        }
        st.insert(
            "pawnio".to_owned(),
            SourceStatus::Degraded {
                reason: ReasonCode::Contended,
                detail: "bus held".to_owned(),
            },
        );
        let s = assess(&input);
        assert_eq!(state(&s, Component::Gpu), State::NotChecked);
        assert_eq!(state(&s, Component::Cooler), State::NotChecked);
        assert_eq!(state(&s, Component::Board), State::NotChecked);
        assert!(text_of(&s, "gpu.adlx").contains("not read now. The Perfy agent is not running"));
        assert!(text_of(&s, "board.chip").contains("partly read now"));
        assert!(!s.has_limit());
        assert_eq!(s.notice(), None);
    }

    /// The one-line reason of `c` beside a row that shows a current value or not.
    fn why(s: &Support, c: Component, shows_a_value: bool) -> Option<String> {
        row(s, c)
            .why_not_checked
            .as_ref()
            .map(|w| w.text(shows_a_value))
    }

    /// Item 623 (R-B-15): the short reason of a Not checked component says whether a part of it is read, by the values
    /// its row shows, and why the rest is not, in the words of the open row's line.
    #[test]
    fn a_not_checked_component_says_why_in_one_short_line() {
        let mut input = this_machine();
        let st = input.statuses.as_mut().expect("statuses");
        for s in ["adlx", "adl", "kraken"] {
            st.insert(s.to_owned(), unavailable(ReasonCode::NoAgentInSession));
        }
        st.insert("pawnio".to_owned(), unavailable(ReasonCode::Hung));
        let s = assess(&input);
        assert_eq!(
            [
                why(&s, Component::Gpu, true),
                why(&s, Component::Cooler, false),
                why(&s, Component::Board, false),
                why(&s, Component::Network, true),
            ]
            .each_ref()
            .map(Option::as_deref),
            [
                Some("Partly read now: the Perfy agent is not running in this session."),
                Some("Not read now: the Perfy agent is not running in this session."),
                Some(
                    "Not read now: Perfy's reading through PawnIO stopped responding; Perfy retries it."
                ),
                None,
            ]
        );
    }

    /// Review of item 623: whatever source is in whatever passing state, the reason of a closed row says what Perfy's
    /// reading, the agent, the user or another program did: "the AMD graphics driver failed unexpectedly" and "Network
    /// adapters stopped responding" named the driver or the device as what failed. The two states whose sentence is
    /// about the device by what it gives, the cooler that sends no report and the driver that repeats a sample, keep it.
    #[test]
    fn no_closed_rows_reason_says_that_a_device_or_its_driver_failed() {
        let sources: BTreeSet<String> = [
            this_machine(),
            intel_without_broker(),
            apu_without_discrete_gpu(),
        ]
        .iter()
        .flat_map(|i| assess(i).rows)
        .flat_map(|r| r.sources)
        .chain(["nvml", "d3dkmt", "battery", "presentmon"].map(str::to_owned))
        .collect();
        let mut wrong = Vec::new();
        for source in &sources {
            assert_ne!(
                source_names::reading(source),
                source_names::reading("a source of a later version"),
                "{source} has no words of its own"
            );
            for reason in PASSING {
                for session in [
                    AgentSession::Console,
                    AgentSession::Other,
                    AgentSession::ConsoleHost,
                ] {
                    let Got::NotNow(why) = classify(session, source, reason) else {
                        panic!("{source} {reason:?} is a passing state");
                    };
                    let cause = short_cause(source, &why);
                    if ![
                        "Perfy's reading ",
                        "the Perfy agent is not running ",
                        "no Perfy agent is ",
                        "no user is signed in.",
                        "another monitoring tool held ",
                        "a read failed once; ",
                    ]
                    .iter()
                    .any(|subject| cause.starts_with(subject))
                    {
                        wrong.push(format!("{source} {reason:?}: {cause}"));
                    }
                }
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
    }

    /// Review of item 623: the line of a Degraded source says "partly read now" only while one of its values is current;
    /// a report, made without live data, keeps those words.
    #[test]
    fn the_line_of_a_degraded_source_follows_its_values() {
        let mut input = this_machine();
        input.statuses.as_mut().expect("statuses").insert(
            "pawnio".to_owned(),
            SourceStatus::Degraded {
                reason: ReasonCode::Contended,
                detail: String::new(),
            },
        );
        let mut head = |values: Option<&[&str]>| {
            input.degraded_values = values.map(|v| {
                v.iter()
                    .map(|m| ((*m).to_owned(), "pawnio".to_owned()))
                    .collect()
            });
            let text = text_of(&assess(&input), "board.chip");
            text.split(". ").next().map(str::to_owned)
        };
        let of = |read: &str| Some(format!("Temperatures, voltages and fans: {read} now"));
        assert_eq!(
            [
                head(Some(&["board.temp"])),
                head(Some(&[])),
                head(Some(&["cpu.tctl"])),
                head(None)
            ],
            [
                of("partly read"),
                of("not read"),
                of("not read"),
                of("partly read")
            ]
        );
    }

    /// Item 623 (R-B-15): each cause that has no source's reason: the wait for the first status and for the inventory,
    /// and a source that an older service does not report.
    #[test]
    fn a_not_checked_component_says_what_it_waits_for_or_what_is_not_reported() {
        let mut no_facts = this_machine();
        no_facts.facts = None;
        let mut older = this_machine();
        older
            .statuses
            .as_mut()
            .expect("statuses")
            .remove("presentmon");
        assert_eq!(
            [
                why(&assess(&Input::default()), Component::Network, false),
                why(&assess(&no_facts), Component::Cpu, true),
                why(&assess(&older), Component::Frames, false),
            ]
            .each_ref()
            .map(Option::as_deref),
            [
                Some(NO_STATUS),
                Some(NO_INVENTORY),
                Some(
                    "Not known: this version of the service does not report Frame timing (PresentMon)."
                ),
            ]
        );
    }

    /// Item 623 (R-B-15): whatever source is in whatever passing state, in each session, a Not checked component has a
    /// reason, one sentence that reads on after its colon and that its open row says too; a component in another state
    /// has none.
    #[test]
    fn every_cause_of_a_not_checked_component_gives_one_sentence_of_its_open_row() {
        let sources: Vec<String> = this_machine()
            .statuses
            .expect("statuses")
            .into_keys()
            .collect();
        let sessions = [
            AgentSession::Console,
            AgentSession::Other,
            AgentSession::ConsoleHost,
        ];
        let mut seen = 0;
        for source in &sources {
            for reason in PASSING.into_iter().chain([ReasonCode::NotSupported]) {
                for session in sessions {
                    let mut input = this_machine();
                    input.agent_session = session;
                    let st = input.statuses.as_mut().expect("statuses");
                    st.insert(source.clone(), unavailable(reason));
                    for r in assess(&input).rows {
                        let what = format!("{source} {reason:?} {session:?}: {r:?}");
                        assert_eq!(
                            r.why_not_checked.is_some(),
                            r.state == State::NotChecked,
                            "{what}"
                        );
                        let Some(why) = r.why_not_checked.as_ref().map(|w| w.text(false)) else {
                            continue;
                        };
                        seen += 1;
                        let (head, cause) = why.split_once(": ").expect("a head");
                        assert_eq!(head, "Not read now", "{what}");
                        assert!(cause.ends_with('.') && !cause.contains(". "), "{what}");
                        let reading = source_names::reading(source);
                        assert!(
                            cause.starts_with(|c: char| c.is_lowercase())
                                || cause.starts_with(reading),
                            "{what}"
                        );
                        // The words after the subject stand in the open row's line.
                        let tail = cause.split_once(' ').map_or(cause, |(_, t)| t);
                        let tail = cause.strip_prefix(reading).unwrap_or(tail);
                        assert!(r.lines.iter().any(|l| l.text.contains(tail)), "{what}");
                    }
                }
            }
        }
        assert!(seen > 100, "{seen} Not checked rows");
    }

    /// Item 565 (BC-3513): a window in a session other than the console's words the missing agent as Explain does,
    /// on the line of a listed source and on the line of an agent source the status does not list.
    #[test]
    fn a_window_in_another_session_words_the_missing_agent_for_its_session() {
        let mut input = this_machine();
        input.agent_session = AgentSession::Other;
        input.no_agent_in_session = true;
        let st = input.statuses.as_mut().expect("statuses");
        st.insert("adlx".to_owned(), unavailable(ReasonCode::NoAgentInSession));
        st.remove("kraken");
        let s = assess(&input);
        let other = AgentSession::Other.no_agent_sentence();
        assert!(
            text_of(&s, "gpu.adlx").ends_with(other),
            "{}",
            text_of(&s, "gpu.adlx")
        );
        assert!(!text_of(&s, "gpu.adlx").contains("not running in this session"));
        input.agent_session = AgentSession::Console;
        let s = assess(&input);
        assert!(
            text_of(&s, "gpu.adlx").ends_with("The Perfy agent is not running in this session.")
        );
    }

    #[test]
    fn a_refused_or_degraded_vendor_library_is_a_limitation() {
        let mut input = intel_without_broker();
        input.statuses.as_mut().expect("statuses").insert(
            "nvml".to_owned(),
            SourceStatus::Degraded {
                reason: ReasonCode::SignatureInvalid,
                detail: "nvml: signer".to_owned(),
            },
        );
        let s = assess(&input);
        assert_eq!(
            text_of(&s, "gpu.nvml"),
            format!(
                "Load, temperature, clocks, power, fan, VRAM and PCIe traffic: partly read. {}",
                source_names::source_reason_sentence("nvml", ReasonCode::SignatureInvalid)
            )
        );
        input.statuses.as_mut().expect("statuses").insert(
            "nvml".to_owned(),
            unavailable(ReasonCode::VendorRuntimeMissing),
        );
        let s = assess(&input);
        assert!(
            text_of(&s, "gpu.nvml").ends_with(&source_names::source_reason_sentence(
                "nvml",
                ReasonCode::VendorRuntimeMissing
            ))
        );
        assert_eq!(keys(&s, Component::Gpu), ["gpu.nvml"]);
    }

    /// Item 309: the collector gives the agent's merged GPU status to every GPU source; each is judged by its own
    /// state (decided 2026-11-18). An AMD GPU's frozen sample (the ADLX part) leaves the NVIDIA readings read; NVML
    /// refused beside a running ADLX is not read, with its own reason; ADL's memory controller load, which the agent
    /// still sends while an ADLX sample is frozen, is read (review M1).
    #[test]
    fn each_gpu_vendor_is_judged_by_its_own_part_of_the_merged_status() {
        const FROZEN: &str = "adlx: Hung: the ADLX sample of GPU 0 is frozen: neither its timestamp nor its values \
                              changed for 3 reads in a row; its values are not sent";
        let mut input = intel_without_broker();
        let mut set = |status: SourceStatus| {
            input
                .statuses
                .as_mut()
                .expect("statuses")
                .insert("nvml".to_owned(), status);
            assess(&input)
        };
        let s = set(SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: FROZEN.to_owned(),
        });
        let gpu = keys(&s, Component::Gpu);
        assert!(!gpu.contains(&"gpu.nvml".to_owned()), "{gpu:?}");
        let s = set(SourceStatus::Degraded {
            reason: ReasonCode::SignatureInvalid,
            detail: format!("{FROZEN}; nvml: SignatureInvalid: signer"),
        });
        assert_eq!(
            text_of(&s, "gpu.nvml"),
            format!(
                "Load, temperature, clocks, power, fan, VRAM and PCIe traffic: not read. {}",
                source_names::source_reason_sentence("nvml", ReasonCode::SignatureInvalid)
            )
        );
        let mut input = this_machine();
        let frozen = SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: FROZEN.to_owned(),
        };
        if let Some(statuses) = input.statuses.as_mut() {
            statuses.insert("adlx".to_owned(), frozen.clone());
            statuses.insert("adl".to_owned(), frozen);
        }
        let s = assess(&input);
        let gpu = keys(&s, Component::Gpu);
        assert!(gpu.contains(&"gpu.adlx".to_owned()), "{gpu:?}");
        assert!(!gpu.contains(&"gpu.adl".to_owned()), "{gpu:?}");
    }

    #[test]
    fn an_intel_cpu_with_pawnio_but_no_intel_module_says_so_and_a_listed_model_is_unchecked() {
        let mut input = intel_without_broker();
        input
            .statuses
            .as_mut()
            .expect("statuses")
            .insert("pawnio".to_owned(), SourceStatus::Ok);
        let s = assess(&input);
        assert!(
            text_of(&s, "cpu.intel-msr").contains("does not load PawnIO's IntelMSR module yet")
        );
        input
            .series
            .insert(("cpu.temp.package".to_owned(), "pawnio".to_owned()));
        let s = assess(&input);
        // CP2-08A: a listed model names the parts the module brought none of (here the power limits and the core
        // voltages).
        assert_eq!(
            keys(&s, Component::Cpu),
            [
                "cpu.facts",
                "cpu.intel-limits",
                "cpu.intel-voltages",
                "cpu.intel-unchecked"
            ]
        );
        // A model off the list reads no power limits, limit reasons or core voltages (CP2-04).
        input
            .facts
            .as_mut()
            .expect("facts")
            .insert("cpu.model".to_owned(), "0xAA".to_owned());
        let s = assess(&input);
        assert!(text_of(&s, "cpu.intel-model").contains("family 6h, model AAh"));
        assert!(
            text_of(&s, "cpu.intel-model")
                .starts_with("Power limits, limit reasons and core voltages: not read.")
        );
        assert!(
            !keys(&s, Component::Cpu).contains(&"cpu.intel-limits".to_owned()),
            "no part line on a model off the list"
        );
    }

    /// PG-02: the process source on the CPU row. A Windows build whose process list Perfy has not checked names the
    /// build (CPU Partial); delivering gives no line; a service that does not list it gives a Note; a passing state
    /// is Not checked; another reason keeps its sentence.
    #[test]
    fn the_cpu_row_names_a_windows_build_whose_process_list_is_not_checked() {
        let with = |status: Option<SourceStatus>, build: Option<&str>| {
            let mut input = this_machine();
            let statuses = input.statuses.as_mut().expect("statuses");
            match status {
                Some(st) => statuses.insert("nt-proc".to_owned(), st),
                None => statuses.remove("nt-proc"),
            };
            if let Some(b) = build {
                input
                    .facts
                    .as_mut()
                    .expect("facts")
                    .insert("os.build".to_owned(), b.to_owned());
            }
            input.series.retain(|(_, source)| source != "nt-proc");
            assess(&input)
        };
        let refused = Some(unavailable(ReasonCode::OsBuildNotAllowed));
        let s = with(refused.clone(), Some("27100.1\u{7}"));
        assert_eq!(state(&s, Component::Cpu), State::Partial);
        let text = text_of(&s, "cpu.processes");
        assert_eq!(
            text,
            "Processes and threads: not read. Windows build 27100.1\\u{7} is not one whose process list Perfy \
             has checked; a Perfy update adds it."
        );
        let s = with(refused, None);
        assert!(text_of(&s, "cpu.processes").contains(". This Windows build is not one"));
        let s = with(Some(unavailable(ReasonCode::Hung)), None);
        assert_eq!(state(&s, Component::Cpu), State::NotChecked);
        assert!(
            text_of(&s, "cpu.processes")
                .starts_with("Processes and threads (workloads, main-thread limit): not read now.")
        );
        let s = with(None, None);
        assert!(text_of(&s, "cpu.processes").contains("not known."));
        assert_eq!(state(&s, Component::Cpu), State::Supported);
        let s = with(Some(unavailable(ReasonCode::NotSupported)), None);
        assert!(!text_of(&s, "cpu.processes").contains("Windows build"));
        let s = assess(&this_machine());
        assert!(!keys(&s, Component::Cpu).contains(&"cpu.processes".to_owned()));
    }

    /// PG-03: a drive on a bus without a health source has its own line (RAID, SCSI and SAS a limitation; USB, card
    /// readers, Storage Spaces and virtual disks a note; any other bus a limitation), none for NVMe and SATA drives,
    /// at most eight; an external drive is named with its bus.
    #[test]
    fn each_drive_without_a_health_source_has_its_line() {
        let mut input = this_machine();
        let f = input.facts.as_mut().expect("facts");
        for (i, bus) in ["nvme", "sata", "raid", "usb", "spaces", "virtual", "fibre"]
            .iter()
            .enumerate()
        {
            f.insert(format!("disk.{i}.bus"), (*bus).to_owned());
            f.insert(format!("disk.{i}.model"), format!("Drive{i}"));
        }
        let s = assess(&input);
        assert_eq!(
            keys(&s, Component::Storage),
            [
                "storage.drive-2",
                "storage.drive-3",
                "storage.drive-4",
                "storage.drive-5",
                "storage.drive-6"
            ]
        );
        assert_eq!(
            text_of(&s, "storage.drive-2"),
            "Health of Drive2: not read. The drive is behind a RAID or VMD controller, which Perfy does not query \
             for health."
        );
        assert!(text_of(&s, "storage.drive-3").contains("USB and card-reader adapters"));
        assert!(text_of(&s, "storage.drive-6").ends_with("NVMe and SATA drives only."));
        assert_eq!(state(&s, Component::Storage), State::Partial);
        assert!(row(&s, Component::Storage).device.contains("Drive3 (USB)"));
        assert!(!row(&s, Component::Storage).device.contains("Drive0 ("));
        // A USB drive alone is a note: the drives Perfy can read are all read.
        let mut input = this_machine();
        let f = input.facts.as_mut().expect("facts");
        f.insert("disk.1.bus".to_owned(), "usb".to_owned());
        f.remove("disk.1.model");
        let s = assess(&input);
        assert_eq!(state(&s, Component::Storage), State::Supported);
        assert!(text_of(&s, "storage.drive-1").starts_with("Health of drive 1: not read."));
        // Nine RAID drives give eight lines.
        let mut input = this_machine();
        let f = input.facts.as_mut().expect("facts");
        for i in 0..9 {
            f.insert(format!("disk.{i}.bus"), "raid".to_owned());
        }
        assert_eq!(keys(&assess(&input), Component::Storage).len(), 8);
    }

    /// A laptop of this machine's other parts: the battery source delivering `series`, with its inventory facts.
    fn laptop(series_of_battery: &[&str], kind: &str) -> Input {
        let mut input = this_machine();
        input
            .statuses
            .as_mut()
            .expect("statuses")
            .insert("battery".to_owned(), SourceStatus::Ok);
        for m in series_of_battery {
            input.series.insert(((*m).to_owned(), "battery".to_owned()));
        }
        let f = input.facts.as_mut().expect("facts");
        f.insert("battery.count".to_owned(), "1".to_owned());
        f.insert("battery.0.name".to_owned(), "DELL 7FMXV9A".to_owned());
        f.insert("battery.0.maker".to_owned(), "SMP".to_owned());
        f.insert("battery.0.kind".to_owned(), kind.to_owned());
        input
    }

    const ALL_BATTERY: [&str; 7] = [
        "power.ac",
        "battery.charge",
        "battery.energy",
        "battery.rate",
        "battery.capacity.full",
        "battery.capacity.design",
        "battery.cycles",
    ];

    /// LAP-06 (LAP-T11): a desktop's Battery row is None with its note; a laptop reading every series is Partial
    /// with the unchecked line only; a battery without capacities says the source delivers none; a UPS is named
    /// as one; a battery source not listed is not known.
    #[test]
    fn the_battery_row_follows_the_battery_source() {
        let s = assess(&this_machine());
        assert_eq!(state(&s, Component::Battery), State::Absent);
        assert_eq!(text_of(&s, "battery.none"), NO_BATTERY);
        // Item 458 (h): a component this PC does not have is no limitation of the summary.
        assert_eq!(s.summary(), "All 8 components of this PC are supported");

        let s = assess(&laptop(&ALL_BATTERY, "system"));
        assert_eq!(state(&s, Component::Battery), State::Partial);
        assert_eq!(keys(&s, Component::Battery), ["battery.unchecked"]);
        assert_eq!(row(&s, Component::Battery).device, "DELL 7FMXV9A (SMP)");
        assert!(s.notice().is_some_and(|n| n.contains("Battery partial")));

        let s = assess(&laptop(&["power.ac", "battery.charge"], "system"));
        assert_eq!(
            text_of(&s, "battery.capacity"),
            "Design and full-charge capacity: not read. Battery delivers no reading."
        );

        let s = assess(&laptop(&ALL_BATTERY, "ups"));
        assert_eq!(
            row(&s, Component::Battery).device,
            "UPS: DELL 7FMXV9A (SMP)"
        );

        let mut old = this_machine();
        old.statuses.as_mut().expect("statuses").remove("battery");
        let s = assess(&old);
        assert_eq!(state(&s, Component::Battery), State::NotChecked);
        assert!(text_of(&s, "battery.charge").contains("not known."));
    }

    /// CP2-08A: the line of a PawnIO lane without IntelMSR readings follows the pin state: before the broker pins the
    /// module this version does not load it; once pinned, the module returned nothing, without the "does not load"
    /// text.
    #[test]
    fn the_silent_intel_line_follows_whether_the_module_is_pinned() {
        assert!(intel_msr_silent(false).ends_with("does not load PawnIO's IntelMSR module yet."));
        let pinned = intel_msr_silent(true);
        assert_eq!(
            pinned,
            "Temperatures, throttle reasons and power limits: not read. PawnIO's IntelMSR module returned none of \
             the processor's registers on this CPU."
        );
        assert!(!pinned.contains("does not load"));
        let mut input = intel_without_broker();
        input
            .statuses
            .as_mut()
            .expect("statuses")
            .insert("pawnio".to_owned(), SourceStatus::Ok);
        let s = assess(&input);
        assert_eq!(
            text_of(&s, "cpu.intel-msr"),
            intel_msr_silent(intel_msr::MODULE_PINNED)
        );
    }

    /// CP2-08A: any reading of PawnIO's IntelMSR module counts, not only a temperature: a lane that brings the
    /// throttle reasons alone has no "does not load" line, and the temperatures it misses have their own line.
    #[test]
    fn an_intel_lane_with_only_the_throttle_reasons_names_the_missing_temperatures() {
        let mut input = intel_without_broker();
        input
            .statuses
            .as_mut()
            .expect("statuses")
            .insert("pawnio".to_owned(), SourceStatus::Ok);
        input
            .series
            .insert(("cpu.throttle".to_owned(), "pawnio".to_owned()));
        let s = assess(&input);
        assert!(
            !keys(&s, Component::Cpu).contains(&"cpu.intel-msr".to_owned()),
            "{:?}",
            keys(&s, Component::Cpu)
        );
        assert_eq!(
            text_of(&s, "cpu.intel-temperatures"),
            "Package and core temperatures: not read. PawnIO's IntelMSR module returned none of their registers on \
             this CPU."
        );
    }

    /// CP2-08A: a listed model that reads every part has no part line; absurd facts give no model or part line
    /// and no panic.
    #[test]
    fn a_listed_intel_model_reading_every_part_has_no_part_line() {
        let mut input = intel_without_broker();
        input
            .statuses
            .as_mut()
            .expect("statuses")
            .insert("pawnio".to_owned(), SourceStatus::Ok);
        for metric in [
            "cpu.temp.core",
            "cpu.throttle",
            "cpu.pl1.time",
            "cpu.voltage.core",
        ] {
            input
                .series
                .insert((metric.to_owned(), "pawnio".to_owned()));
        }
        let s = assess(&input);
        assert_eq!(
            keys(&s, Component::Cpu),
            ["cpu.facts", "cpu.intel-unchecked"]
        );
        input
            .series
            .remove(&("cpu.pl1.time".to_owned(), "pawnio".to_owned()));
        input
            .facts
            .as_mut()
            .expect("facts")
            .insert("cpu.family".to_owned(), "not a number".to_owned());
        let s = assess(&input);
        assert_eq!(
            keys(&s, Component::Cpu),
            ["cpu.facts", "cpu.intel-unchecked"]
        );
    }

    #[test]
    fn an_intel_gpu_alone_has_no_vendor_library() {
        let mut input = intel_without_broker();
        input
            .facts
            .as_mut()
            .expect("facts")
            .retain(|k, _| !k.starts_with("gpu.0."));
        let s = assess(&input);
        assert_eq!(row(&s, Component::Gpu).device, "Intel(R) UHD Graphics 770");
        assert_eq!(keys(&s, Component::Gpu), ["gpu.intel-library"]);
        assert!(text_of(&s, "gpu.intel-library").contains("no Intel GPU library"));
    }

    #[test]
    fn two_gpus_of_two_vendors_are_named_in_their_lines() {
        let mut input = intel_without_broker();
        let f = input.facts.as_mut().expect("facts");
        f.insert("gpu.1.kind".to_owned(), "discrete".to_owned());
        let s = assess(&input);
        assert_eq!(
            row(&s, Component::Gpu).device,
            "NVIDIA GeForce RTX 4090, Intel(R) UHD Graphics 770"
        );
        assert!(text_of(&s, "gpu.intel-library").starts_with("Intel(R) UHD Graphics 770: Clocks"));
        assert!(
            text_of(&s, "gpu.nvml-unchecked")
                .starts_with("NVIDIA GeForce RTX 4090: NVIDIA readings")
        );
    }

    #[test]
    fn other_cpu_vendors_are_not_supported() {
        let mut input = this_machine();
        let f = input.facts.as_mut().expect("facts");
        f.insert("cpu.vendor".to_owned(), "HygonGenuine".to_owned());
        f.insert("cpu.name".to_owned(), "Hygon C86 7185".to_owned());
        let s = assess(&input);
        assert_eq!(state(&s, Component::Cpu), State::NotSupported);
        assert_eq!(keys(&s, Component::Cpu), ["cpu.facts", "cpu.vendor"]);
    }

    #[test]
    fn an_amd_cpu_outside_the_zen_families_without_a_temperature_is_not_supported() {
        let mut input = this_machine();
        input.series.retain(|(m, _)| m != "cpu.tctl");
        let f = input.facts.as_mut().expect("facts");
        f.insert("cpu.family".to_owned(), "0x15".to_owned());
        f.insert(
            "cpu.name".to_owned(),
            "AMD FX(tm)-8350 Eight-Core Processor".to_owned(),
        );
        let s = assess(&input);
        assert_eq!(state(&s, Component::Cpu), State::NotSupported);
        assert!(text_of(&s, "cpu.family").contains("this one is family 15h"));
    }

    /// Snapshots written before the CPU identity facts: the vendor and the family come from the name.
    #[test]
    fn an_old_snapshot_without_cpu_identity_reads_the_name() {
        let mut input = this_machine();
        input
            .facts
            .as_mut()
            .expect("facts")
            .retain(|k, _| !matches!(k.as_str(), "cpu.vendor" | "cpu.family" | "cpu.model"));
        let s = assess(&input);
        assert_eq!(state(&s, Component::Cpu), State::Supported, "{s:?}");
    }

    #[test]
    fn without_status_or_inventory_nothing_is_a_limitation() {
        let s = assess(&Input::default());
        assert!(s.rows.iter().all(|r| r.state == State::NotChecked));
        assert!(text_of(&s, "cpu.status").contains("waiting for the service's status"));
        let mut input = this_machine();
        input.facts = None;
        let s = assess(&input);
        for c in [
            Component::Cpu,
            Component::Gpu,
            Component::Memory,
            Component::Board,
        ] {
            assert_eq!(state(&s, c), State::NotChecked, "{c:?}");
        }
        assert_eq!(state(&s, Component::Cooler), State::Supported);
        assert!(!s.has_limit());
    }

    #[test]
    fn the_summary_names_the_states() {
        let s = assess(&intel_without_broker());
        assert_eq!(
            s.summary(),
            "2 of the 7 components of this PC supported; partial: CPU, GPU, Memory, BIOS and board, Frame timing; not \
             on this computer: Cooling, Battery"
        );
    }

    /// LE-28: with nothing checked (no status), the summary says so and counts no "0 of 8 components supported".
    #[test]
    fn a_summary_without_any_check_counts_nothing() {
        let s = assess(&Input::default());
        assert_eq!(
            s.summary(),
            "Not checked now: CPU, GPU, Memory, BIOS and board, Cooling, Storage, Network, Battery, Frame timing"
        );
        let mut partly = this_machine();
        partly.facts = None;
        assert!(
            assess(&partly)
                .summary()
                .starts_with("4 of the 8 components of this PC supported; ")
        );
        assert_eq!(
            Support {
                rows: Vec::new(),
                tctl_elsewhere: false,
            }
            .summary(),
            "No component checked"
        );
    }

    /// HR-2: the redaction of the copied lines maps the fact values only: keys, their order, the statuses, the series
    /// and the connected adapters stay, so the states are those of the card.
    #[test]
    fn mapping_the_facts_keeps_keys_statuses_and_series() {
        let mut input = this_machine();
        input.connected_nets = Some(BTreeSet::from(["net/{x}".to_owned()]));
        let mapped = input.clone().map_facts(|k, v| {
            if k.ends_with(".alias") {
                "<interface-alias>".to_owned()
            } else {
                v.to_owned()
            }
        });
        let keys = |i: &Input| {
            i.facts
                .as_ref()
                .map(|f| f.keys().cloned().collect::<Vec<_>>())
        };
        assert_eq!(keys(&mapped), keys(&input));
        assert_eq!(mapped.statuses, input.statuses);
        assert_eq!(mapped.series, input.series);
        assert_eq!(mapped.connected_nets, input.connected_nets);
        assert_eq!(mapped.fact("net.0.alias"), Some("<interface-alias>"));
        assert_eq!(mapped.fact("cpu.name"), input.fact("cpu.name"));
        let states = |s: &Support| s.rows.iter().map(|r| r.state).collect::<Vec<_>>();
        assert_eq!(states(&assess(&mapped)), states(&assess(&input)));
        assert_eq!(
            Input::default().map_facts(|_, _| "x".to_owned()),
            Input::default()
        );
    }

    #[test]
    fn hex_facts_read_with_or_without_their_prefix() {
        assert_eq!(hex(Some("0x1A")), Some(0x1A));
        assert_eq!(hex(Some("1a")), Some(0x1A));
        assert_eq!(hex(Some(" 0X6 ")), Some(6));
        for bad in ["", "0x", "zz", "0x123456789", "-1", "0x-1"] {
            assert_eq!(hex(Some(bad)), None, "{bad}");
        }
        assert_eq!(hex(None), None);
    }

    /// AGENTS.md §15: whatever the facts and statuses (garbage, control characters, huge values, absurd indexes),
    /// the assessment returns one row per component, with bounded, display-safe device texts.
    #[test]
    fn absurd_input_gives_a_row_per_component() {
        const KEYS: [&str; 16] = [
            "cpu.name",
            "cpu.vendor",
            "cpu.family",
            "cpu.model",
            "gpu.0.device",
            "gpu.0.name",
            "gpu.0.kind",
            "gpu.4294967295.device",
            "gpu.63.name",
            "memory.count",
            "memory.0.type",
            "board.product",
            "board.manufacturer",
            "disk.0.model",
            "emi.unknown_channels",
            "gpu.x.device",
        ];
        const VALUES: [&str; 12] = [
            "",
            "AuthenticAMD",
            "GenuineIntel",
            "0x1A",
            "0xFFFFFFFFFFFF",
            "1002:7550",
            "zz:zz",
            "DDR5",
            "-5",
            "discrete",
            "\u{1b}[31m\u{0}",
            "AMD Ryzen 9 9950X3D",
        ];
        const SOURCES: [&str; 8] = [
            "pawnio",
            "rmsdk",
            "adlx",
            "kraken",
            "presentmon",
            "pdh",
            "emi",
            "nvml",
        ];
        perfy_testkit::check("support-absurd-input", 500, |rng, _| {
            let mut f = BTreeMap::new();
            for _ in 0..rng.below(24) {
                let key = KEYS[rng.below(KEYS.len() as u64) as usize];
                let value = if rng.chance(0.1) {
                    "x".repeat(rng.below(5000) as usize)
                } else {
                    VALUES[rng.below(VALUES.len() as u64) as usize].to_owned()
                };
                f.insert(key.to_owned(), value);
            }
            let mut statuses = BTreeMap::new();
            for s in SOURCES {
                let status = match rng.below(4) {
                    0 => SourceStatus::Ok,
                    1 => continue,
                    _ => {
                        let all = ReasonCode::all();
                        let reason = all[rng.below(all.len() as u64) as usize];
                        if rng.chance(0.5) {
                            unavailable(reason)
                        } else {
                            SourceStatus::Degraded {
                                reason,
                                detail: String::new(),
                            }
                        }
                    }
                };
                statuses.insert(s.to_owned(), status);
            }
            let mut input = this_machine();
            input.facts = rng.chance(0.9).then_some(f);
            input.statuses = rng.chance(0.95).then_some(statuses);
            let s = assess(&input);
            if s.rows.len() != Component::ALL.len() {
                return Err(format!("{} rows", s.rows.len()));
            }
            for r in &s.rows {
                // GPU and drive lists join at most MAX_DEVICES bounded names.
                if r.device.len() > (MAX_TEXT + 2) * MAX_DEVICES {
                    return Err(format!(
                        "{:?}: device text of {} bytes",
                        r.component,
                        r.device.len()
                    ));
                }
                if r.device.chars().any(char::is_control) {
                    return Err(format!(
                        "{:?}: control character in {:?}",
                        r.component, r.device
                    ));
                }
                if r.lines.iter().any(|l| l.text.chars().any(char::is_control)) {
                    return Err(format!("{:?}: control character in a line", r.component));
                }
            }
            Ok(())
        });
    }

    /// Every text the assessment can write, from fixtures that reach each rule.
    fn every_text() -> Vec<String> {
        let mut inputs = vec![
            this_machine(),
            intel_without_broker(),
            apu_without_discrete_gpu(),
            Input::default(),
        ];
        for reason in ReasonCode::all() {
            let mut input = intel_without_broker();
            let st = input.statuses.as_mut().expect("statuses");
            for s in THIS_MACHINE_SOURCES.iter().chain(["nvml", "wlan"].iter()) {
                st.insert((*s).to_owned(), unavailable(*reason));
            }
            inputs.push(input);
            let mut input = this_machine();
            let st = input.statuses.as_mut().expect("statuses");
            for s in THIS_MACHINE_SOURCES {
                st.insert(s.to_owned(), unavailable(*reason));
            }
            inputs.push(input);
        }
        let mut no_inventory = this_machine();
        no_inventory.facts = None;
        inputs.push(no_inventory);
        let mut silent = this_machine();
        silent.series.clear();
        inputs.push(silent);
        let mut texts: Vec<String> = Vec::new();
        for input in &inputs {
            let s = assess(input);
            texts.push(s.summary());
            texts.extend(s.notice());
            for r in &s.rows {
                texts.push(r.state.word().to_owned());
                texts.extend(r.lines.iter().map(|l| l.text.clone()));
            }
        }
        let mut drives = this_machine();
        let f = drives.facts.as_mut().expect("facts");
        for (i, bus) in ["raid", "usb", "spaces", "virtual", "other"]
            .iter()
            .enumerate()
        {
            f.insert(format!("disk.{i}.bus"), (*bus).to_owned());
        }
        for line in assess(&drives).rows.iter().flat_map(|r| r.lines.iter()) {
            texts.push(line.text.clone());
        }
        for input in [
            laptop(&ALL_BATTERY, "ups"),
            laptop(&["battery.charge"], "system"),
        ] {
            for line in assess(&input).rows.iter().flat_map(|r| r.lines.iter()) {
                texts.push(line.text.clone());
            }
        }
        // The pinned wording of the IntelMSR line, unreachable while the constant is false (CP2-08A).
        texts.push(intel_msr_silent(true));
        texts.sort();
        texts.dedup();
        texts
    }

    /// `t` with the fixture's drive models replaced by "Model": a model is the device's own name (it may hold an
    /// underscore, `WD_BLACK`), not Perfy's wording.
    fn without_drive_models(t: &str) -> String {
        THIS_MACHINE_FACTS
            .iter()
            .filter(|(k, _)| k.ends_with(".model"))
            .fold(t.to_owned(), |t, (_, model)| t.replace(model, "Model"))
    }

    /// Texts in words (ui.md §3.8.1): no planning id, code, tag or key (`words::problems`), no exclamation mark, and
    /// each line a sentence.
    #[test]
    fn every_text_is_plain_words() {
        let texts = every_text();
        assert!(texts.len() > 40, "{}", texts.len());
        for t in &texts {
            let problems = perfy_analyze::advice::words::problems(&without_drive_models(t));
            assert!(problems.is_empty(), "{t:?}: {problems:?}");
            assert!(!t.contains('!'), "{t}");
        }
    }

    fn facts_input(facts: &[(&str, &str)]) -> Input {
        Input {
            facts: Some(
                facts
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            ),
            ..Input::default()
        }
    }

    /// DEC-248 HRS-4: with the adapters' bus facts the Network row names the physical adapters by kind and
    /// description and counts the virtual ones; the alias, the user's own text, is never shown; a description of an
    /// adapter that is not physical, a kind that is not known and a count that is not a number are read as they
    /// are, never as a name.
    #[test]
    fn the_network_row_names_the_adapters_by_kind_and_counts_the_virtual_ones() {
        let device = |facts: &[(&str, &str)]| adapters_text(&facts_input(facts));
        assert_eq!(
            device(&[
                ("net.0.alias", "Marie Curie VPN"),
                ("net.0.kind", "wired"),
                ("net.0.physical", "yes"),
                ("net.0.description", "Realtek PCIe 2.5GbE Family Controller"),
                ("net.1.alias", "Wi-Fi"),
                ("net.1.kind", "wifi"),
                ("net.1.physical", "yes"),
                ("net.1.description", "Intel(R) Wi-Fi 6E AX211 160MHz"),
                ("net.virtual_count", "13"),
            ]),
            "Wired: Realtek PCIe 2.5GbE Family Controller; Wi-Fi: Intel(R) Wi-Fi 6E AX211 160MHz; 13 virtual adapters"
        );
        // One virtual adapter; a kind that is not wired or Wi-Fi; no description; two adapters that read the same.
        assert_eq!(
            device(&[
                ("net.0.kind", "other"),
                ("net.0.physical", "yes"),
                ("net.0.description", "USB RNDIS"),
                ("net.1.kind", "wired"),
                ("net.1.physical", "yes"),
                ("net.2.kind", "wired"),
                ("net.2.physical", "yes"),
                ("net.3.kind", "mystery"),
                ("net.3.physical", "yes"),
                ("net.3.description", "USB RNDIS"),
                ("net.virtual_count", "1"),
            ]),
            "Other: USB RNDIS; Wired; 1 virtual adapter"
        );
        // Only virtual adapters, or none at all.
        assert_eq!(
            device(&[("net.virtual_count", "5"), ("net.0.physical", "no")]),
            "5 virtual adapters"
        );
        assert_eq!(device(&[("net.virtual_count", "0")]), "");
        // A virtual adapter's description is never named, whatever the facts hold; a count that is not a number is
        // not written.
        let text = device(&[
            ("net.0.alias", "Marie Curie VPN"),
            ("net.0.physical", "no"),
            ("net.0.description", "NordLynx Tunnel"),
            ("net.1.description", "TAP-Windows Adapter"),
            ("net.virtual_count", "many"),
        ]);
        assert_eq!(text, "");
        // A service of an older version has neither fact: the aliases, as before.
        assert_eq!(
            device(&[("net.0.alias", "Ethernet"), ("net.1.alias", "Wi-Fi")]),
            "Ethernet, Wi-Fi"
        );
        // A count of absurd size is a number, not a name.
        assert_eq!(
            device(&[("net.virtual_count", "4294967295")]),
            "4294967295 virtual adapters"
        );
    }

    /// DEC-248: a GPU library of a vendor that the inventory has no GPU of is not used; a library that fails, a
    /// vendor that is there, a source that is not a GPU library and an inventory without GPUs are left alone.
    #[test]
    fn a_gpu_library_without_a_gpu_of_its_vendor_is_not_used() {
        use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};
        let inventory = |facts: &[(&str, &str)]| InventorySnapshot {
            taken_at: perfy_model::time::Timestamp::from_secs(1),
            items: facts
                .iter()
                .map(|(k, v)| InventoryItem {
                    key: InventoryKey::new(k).expect("key"),
                    value: (*v).to_owned(),
                })
                .collect(),
        };
        let intel_nvidia =
            inventory(&[("gpu.0.device", "8086:A780"), ("gpu.1.device", "10DE:2684")]);
        let ok = SourceStatus::Ok;
        let absent = SourceStatus::Unavailable {
            reason: ReasonCode::NotPresent,
            detail: String::new(),
        };
        for status in [&ok, &absent] {
            assert_eq!(
                unused_gpu_library("adlx", status, Some(&intel_nvidia)),
                Some("no AMD GPU")
            );
            assert_eq!(
                unused_gpu_library("adl", status, Some(&intel_nvidia)),
                Some("no AMD GPU")
            );
            assert_eq!(
                unused_gpu_library("nvml", status, Some(&intel_nvidia)),
                None
            );
        }
        let amd = inventory(&[("gpu.0.device", "1002:7550")]);
        assert_eq!(unused_gpu_library("adlx", &ok, Some(&amd)), None);
        // Item 623 (R-B-22): the vendor comes before the agent: no agent to run the library changes nothing.
        let no_agent = SourceStatus::Unavailable {
            reason: ReasonCode::NoAgentInSession,
            detail: String::new(),
        };
        assert_eq!(
            unused_gpu_library("nvml", &no_agent, Some(&amd)),
            Some("no NVIDIA GPU")
        );
        assert_eq!(unused_gpu_library("adlx", &no_agent, Some(&amd)), None);
        assert_eq!(
            unused_gpu_library("nvml", &ok, Some(&amd)),
            Some("no NVIDIA GPU")
        );
        // Not a library, a failure, and what is not known.
        assert_eq!(unused_gpu_library("pdh", &ok, Some(&amd)), None);
        let refused = SourceStatus::Unavailable {
            reason: ReasonCode::SignatureInvalid,
            detail: String::new(),
        };
        assert_eq!(unused_gpu_library("nvml", &refused, Some(&amd)), None);
        assert_eq!(unused_gpu_library("nvml", &ok, None), None);
        assert_eq!(
            unused_gpu_library("nvml", &ok, Some(&inventory(&[("cpu.name", "x")]))),
            None
        );
        // R431-F05: a GPU of no known vendor (a vendor ID that is not a number, or no device ID) may be of either
        // vendor: neither library is called unused, alone or beside a GPU of a known other vendor.
        for facts in [
            &[("gpu.0.device", "zzzz:0001")][..],
            &[("gpu.0.name", "Some GPU")][..],
            &[("gpu.0.device", "8086:A780"), ("gpu.1.device", "zzzz:0001")][..],
        ] {
            let odd = inventory(facts);
            for library in ["adlx", "adl", "nvml"] {
                assert_eq!(
                    unused_gpu_library(library, &ok, Some(&odd)),
                    None,
                    "{library} {facts:?}"
                );
            }
        }
    }
}
