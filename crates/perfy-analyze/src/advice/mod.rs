//! Day-0 advice D1-D19, post-change checks and the stability watch (docs/design/advisor.md §3-§5, M7a).
//!
//! The advisor is a pure function of its [`Inputs`]: the latest inventory snapshot, the inventory change
//! events, summary telemetry, the platform facts and "now". Each rule gives one [`Item`] whose [`State`] says
//! whether it is advised, an alert, a running watch, a passed check, not applicable, or lacking evidence; every
//! item lists its evidence with the source key and value, so the result is explainable, and the same inputs
//! always give the same items in the same order ([`Advice::items`], free fixes first).
//!
//! Inventory values, part numbers and device strings are external input: parsers here refuse what they do not
//! recognise and never guess, and [`Advice::render`] passes every string through `perfy_model::sanitize`.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

pub mod boards;
pub mod cause;
pub mod chassis;
pub mod cpu_rules;
pub mod cpus;
pub mod crashes;
pub mod date;
mod devices;
pub mod fact_dates;
pub mod facts;
pub mod inputs;
pub mod lookback;
pub mod oem;
pub mod oemtool;
pub mod part;
pub mod rules;
pub mod slots;
pub mod ssd;
pub mod value;
pub mod watch;
pub mod words;
pub mod workload_history;
pub mod workload_rules;
// Item 410: D16 to D19.
pub mod health;
pub mod power_settings;
pub mod system_volume;
pub mod wired_link;

use crate::label::ConfidenceClass;
use date::{Date, utc_text};
pub use facts::PlatformFacts;
pub use inputs::{ChangeEvent, CpuTelemetry, Inputs, Telemetry};
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use std::fmt::Write as _;

/// Longest rendered string (bytes), after sanitising.
const MAX_TEXT: usize = 1024;

/// The note of an item that found something but has no step to offer (ADVICE-ACTION): it is shown as information
/// (`ok`), not advised, and is not counted in "To act on" nor in the side-bar badge.
pub const NO_STEP_NOTE: &str =
    "Perfy found no step to offer for this finding, so it is shown as information, not as advice.";

/// The day-0 rules of advisor.md §3 (D9: DEC-87; D10: DEC-113; D12-D14: cpu-support.md §7.2; D16-D19: item 410).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleId {
    D1,
    D2,
    D3,
    D4,
    D5,
    D6,
    D7,
    D8,
    D9,
    D10,
    D11,
    D12,
    D13,
    D14,
    D15,
    D16,
    D17,
    D18,
    D19,
}

impl RuleId {
    pub const ALL: [RuleId; 19] = [
        RuleId::D1,
        RuleId::D2,
        RuleId::D3,
        RuleId::D4,
        RuleId::D5,
        RuleId::D6,
        RuleId::D7,
        RuleId::D8,
        RuleId::D9,
        RuleId::D10,
        RuleId::D11,
        RuleId::D12,
        RuleId::D13,
        RuleId::D14,
        RuleId::D15,
        RuleId::D16,
        RuleId::D17,
        RuleId::D18,
        RuleId::D19,
    ];

    pub fn code(self) -> &'static str {
        match self {
            RuleId::D1 => "D1",
            RuleId::D2 => "D2",
            RuleId::D3 => "D3",
            RuleId::D4 => "D4",
            RuleId::D5 => "D5",
            RuleId::D6 => "D6",
            RuleId::D7 => "D7",
            RuleId::D8 => "D8",
            RuleId::D9 => "D9",
            RuleId::D10 => "D10",
            RuleId::D11 => "D11",
            RuleId::D12 => "D12",
            RuleId::D13 => "D13",
            RuleId::D14 => "D14",
            RuleId::D15 => "D15",
            RuleId::D16 => "D16",
            RuleId::D17 => "D17",
            RuleId::D18 => "D18",
            RuleId::D19 => "D19",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            RuleId::D1 => "BIOS update",
            RuleId::D2 => "Memory profile",
            RuleId::D3 => "Smart Access Memory (Resizable BAR)",
            RuleId::D4 => "Commit pressure",
            RuleId::D5 => "X3D configuration",
            RuleId::D6 => "SMR hard disk and SATA link",
            RuleId::D7 => "Network link",
            RuleId::D8 => "PATH folder permissions",
            RuleId::D9 => "Memory slot population",
            RuleId::D10 => "OEM update tool",
            RuleId::D11 => "SSD fill level",
            RuleId::D12 => "Integrated graphics memory",
            RuleId::D13 => "Hybrid processor setup",
            RuleId::D14 => "Power limits",
            RuleId::D15 => "Crashes and restarts",
            RuleId::D16 => "Drive health",
            RuleId::D17 => "Free space on the Windows drive",
            RuleId::D18 => "Power settings",
            RuleId::D19 => "Wired network speed",
        }
    }

    /// The cost class of the rule's action (§6.3); D5 has no action of its own ("-" in §3), and D14 describes BIOS
    /// settings that the user decides (cpu-support.md §7.1).
    pub fn cost(self) -> Option<Cost> {
        match self {
            RuleId::D5 | RuleId::D14 => None,
            _ => Some(Cost::Free),
        }
    }
}

/// Which check of a rule an item reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Check {
    /// The day-0 rule over the current inventory and telemetry.
    DayZero,
    /// After a BIOS change event: microcode, VBS and HVCI, BAR size and memory speed (§3 D1).
    PostBios,
    /// The 14-day System-log watch after a memory configuration change (§5).
    StabilityWatch,
    /// The SoC voltage peak above the limit (D2, §3).
    SocVoltage,
}

impl Check {
    fn suffix(self) -> &'static str {
        match self {
            Check::DayZero => "",
            Check::PostBios => " post-BIOS checks",
            Check::StabilityWatch => " stability watch",
            Check::SocVoltage => " SoC voltage",
        }
    }

    /// The check in words after the rule's title on a card ([`Item::card_title`]); `None` for the day-0 rule.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Check::DayZero => None,
            Check::PostBios => Some("checks after the update"),
            Check::StabilityWatch => Some("stability watch"),
            Check::SocVoltage => Some("SoC voltage"),
        }
    }
}

/// Severity on the machine-check scale of report-style.md §6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    pub fn text(self) -> &'static str {
        match self {
            Severity::Info => "Info",
            Severity::Warning => "Warning",
            Severity::Critical => "Critical",
        }
    }
}

/// Cost classes of advisor.md §6.3 (0 free to 3 high).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cost {
    Free,
    Low,
    Medium,
    High,
}

impl Cost {
    pub fn text(self) -> &'static str {
        match self {
            Cost::Free => "free",
            Cost::Low => "low",
            Cost::Medium => "medium",
            Cost::High => "high",
        }
    }

    /// The cost class as the Advice page writes it (T5-12): "free", "low cost", "medium cost", "high cost".
    pub fn phrase(self) -> &'static str {
        match self {
            Cost::Free => "free",
            Cost::Low => "low cost",
            Cost::Medium => "medium cost",
            Cost::High => "high cost",
        }
    }
}

/// The outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// A regression after a change, or an error event during a watch: act now.
    Alert,
    /// The rule applies: its actions are advised.
    Advised,
    /// A watch is running (until the date when it has one); nothing to do now.
    Watching { until: Option<Date> },
    /// The evidence is present and nothing needs doing.
    Ok,
    /// The rule does not apply to this machine.
    NotApplicable,
    /// The evidence the rule needs is missing ([`Item::missing`] lists it); nothing is concluded.
    InsufficientEvidence,
}

impl State {
    /// Order of presentation: alerts, advice, watches, passed checks, not applicable, insufficient evidence.
    pub fn rank(self) -> u8 {
        match self {
            State::Alert => 0,
            State::Advised => 1,
            State::Watching { .. } => 2,
            State::Ok => 3,
            State::NotApplicable => 4,
            State::InsufficientEvidence => 5,
        }
    }

    pub fn text(self) -> String {
        match self {
            State::Alert => "alert".to_owned(),
            State::Advised => "advised".to_owned(),
            State::Watching { until: Some(d) } => format!("watching until {d}"),
            State::Watching { until: None } => "watching".to_owned(),
            State::Ok => "ok".to_owned(),
            State::NotApplicable => "not applicable".to_owned(),
            State::InsufficientEvidence => "insufficient evidence".to_owned(),
        }
    }

    /// Whether the item asks the user to act (an alert or advice).
    pub fn fires(self) -> bool {
        matches!(self, State::Alert | State::Advised)
    }
}

/// Where a piece of evidence comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    /// An inventory key of the latest snapshot.
    Inventory(String),
    /// A summary of stored telemetry: the series name and the statistic.
    Telemetry(String),
    /// An inventory change event (`InventoryChange`) on the key, at the time.
    Change { key: String, at: Timestamp },
    /// A System-log event, at the time.
    SystemLog(Timestamp),
    /// An entry of the platform-facts file.
    Fact(String),
    /// A value derived by Perfy from other evidence (for example a decoded part number).
    Derived(String),
    /// The cause of an episode-based finding: the programs and workloads behind it (DEC-206, [`cause`]); the wire
    /// source `cause` (`perfy_wire::advice::EVIDENCE_CAUSE`).
    Cause,
    /// The episodes of such a finding: their count, days and largest ones with dates and durations (DEC-206); the
    /// wire source `when` (`perfy_wire::advice::EVIDENCE_WHEN`).
    When,
}

impl Source {
    pub fn text(&self) -> String {
        match self {
            Source::Inventory(k) => format!("inventory {k}"),
            Source::Telemetry(s) => format!("telemetry {s}"),
            Source::Change { key, at } => format!("change {key} at {}", utc_text(*at)),
            Source::SystemLog(at) => format!("System log at {}", utc_text(*at)),
            Source::Fact(f) => format!("fact {f}"),
            Source::Derived(d) => format!("derived {d}"),
            Source::Cause => "cause".to_owned(),
            Source::When => "when".to_owned(),
        }
    }
}

/// One piece of evidence: its source and value (with units).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Evidence {
    pub source: Source,
    pub value: String,
}

impl Evidence {
    pub fn inventory(key: &str, value: impl Into<String>) -> Evidence {
        Evidence {
            source: Source::Inventory(key.to_owned()),
            value: value.into(),
        }
    }

    pub fn telemetry(series: &str, value: impl Into<String>) -> Evidence {
        Evidence {
            source: Source::Telemetry(series.to_owned()),
            value: value.into(),
        }
    }

    pub fn fact(name: &str, value: impl Into<String>) -> Evidence {
        Evidence {
            source: Source::Fact(name.to_owned()),
            value: value.into(),
        }
    }

    pub fn derived(name: &str, value: impl Into<String>) -> Evidence {
        Evidence {
            source: Source::Derived(name.to_owned()),
            value: value.into(),
        }
    }

    /// The cause line of an episode-based finding ([`cause`]).
    pub fn cause(value: impl Into<String>) -> Evidence {
        Evidence {
            source: Source::Cause,
            value: value.into(),
        }
    }

    /// The when line of an episode-based finding ([`cause`]).
    pub fn when(value: impl Into<String>) -> Evidence {
        Evidence {
            source: Source::When,
            value: value.into(),
        }
    }
}

/// One check of one rule.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub rule: RuleId,
    pub check: Check,
    pub state: State,
    pub severity: Severity,
    /// The cost class of the item's actions: the rule's ([`RuleId::cost`]) unless the item needs a purchase
    /// (D9 with one module); `None` when not stated.
    pub cost: Option<Cost>,
    /// `None` when nothing is concluded (insufficient evidence).
    pub confidence: Option<ConfidenceClass>,
    /// Why Perfy is that sure, without the class (writing rule d, advisor.md §12.7, #42): "read from the Windows
    /// settings". [`evaluate_with`] ends the summary of every concluded item with [`Item::certainty`].
    pub why: Option<String>,
    /// What was found; after [`evaluate_with`] its last sentence says how sure Perfy is and why
    /// ([`Item::certainty`]).
    pub summary: String,
    pub evidence: Vec<Evidence>,
    /// The inputs the rule needs and did not get (inventory keys, telemetry series, facts).
    pub missing: Vec<String>,
    /// Steps for the user, in order.
    pub actions: Vec<String>,
    /// The expected effect as an upper bound, with its inputs.
    pub ceiling: Option<String>,
    pub notes: Vec<String>,
    /// Rules whose advised actions come first (the BIOS update before EXPO and Re-Size BAR).
    pub after: Vec<RuleId>,
    /// The card's title for the processor's family when it differs from the rule's (CS-C6: "Memory profile (XMP)"
    /// on Intel); `None`: [`RuleId::title`].
    pub family_title: Option<&'static str>,
}

impl Item {
    /// Whether the item is advised and gives nothing to do: no step, and no item whose steps come first
    /// ([`settle_steps`] shows it as information).
    pub fn advised_without_step(&self) -> bool {
        self.state == State::Advised && self.actions.is_empty() && self.after.is_empty()
    }

    /// Whether the item is an alert and gives nothing to do. N3L-F06: an alert is never shown as information (that
    /// would hide a WHEA or memory-regression alert from "To act on" and the badge); an alert without a step is a
    /// rule bug, which [`Advice::without_step`] names so that the golden tests catch it.
    pub fn alert_without_step(&self) -> bool {
        self.state == State::Alert && self.actions.is_empty() && self.after.is_empty()
    }

    /// An item with no evidence, actions or notes yet.
    pub fn new(rule: RuleId, check: Check, state: State, summary: impl Into<String>) -> Item {
        Item {
            rule,
            check,
            state,
            severity: Severity::Info,
            cost: rule.cost(),
            confidence: None,
            why: None,
            summary: summary.into(),
            evidence: Vec::new(),
            missing: Vec::new(),
            actions: Vec::new(),
            ceiling: None,
            notes: Vec::new(),
            after: Vec::new(),
            family_title: None,
        }
    }

    /// The item's title for a card: the family's title when set, else the rule's.
    pub fn title(&self) -> &'static str {
        self.family_title.unwrap_or_else(|| self.rule.title())
    }

    /// The title of the item's row and declined line (T5-09): [`Item::title`], and for a check other than the day-0
    /// rule, which check after a comma ("BIOS update, checks after the update", "Memory profile (EXPO), stability
    /// watch"; a colon would be followed by the page's own "<title>: <finding>"), so that two items of one rule never
    /// share a title.
    pub fn card_title(&self) -> String {
        match self.check.label() {
            Some(check) => format!("{}, {check}", self.title()),
            None => self.title().to_owned(),
        }
    }

    /// The item's name, for example `D1` or `D1 post-BIOS checks`.
    pub fn name(&self) -> String {
        format!("{}{}", self.rule.code(), self.check.suffix())
    }

    /// Whether the item concludes something: a confidence, and a state other than insufficient evidence (a D3
    /// whose BAR state is unknown keeps the confidence of its GPU's kind).
    pub fn concludes(&self) -> bool {
        self.confidence.is_some() && self.state != State::InsufficientEvidence
    }

    /// The certainty sentence of writing rule d (advisor.md §12.7, #42): "Confidence high: read from the Windows
    /// settings."; `None` while nothing is concluded ([`Item::concludes`]) or the rule gave no reason.
    pub fn certainty(&self) -> Option<String> {
        let class = self.confidence.filter(|_| self.concludes())?;
        let why = self.why.as_deref()?;
        Some(format!("Confidence {}: {why}.", words::confidence(class)))
    }

    /// The inventory keys the evidence cites.
    pub fn inventory_keys(&self) -> impl Iterator<Item = &str> {
        self.evidence.iter().filter_map(|e| match &e.source {
            Source::Inventory(k) => Some(k.as_str()),
            _ => None,
        })
    }

    /// The presentation order: state, then cost (free first; no cost last), then low confidence last (365), then
    /// rule and check, so that the BIOS update (D1) comes before the rules that follow it. An item of a rule in
    /// `awaited` (another item's [`Item::after`]) keeps its place whatever its confidence, so that the dependency
    /// order holds.
    fn order(&self, awaited: &[RuleId]) -> (u8, u8, bool, RuleId, Check) {
        let cost = self.cost.map_or(u8::MAX, |c| c as u8);
        let low_last =
            self.confidence == Some(ConfidenceClass::Low) && !awaited.contains(&self.rule);
        (self.state.rank(), cost, low_last, self.rule, self.check)
    }
}

/// The advice for one set of inputs.
#[derive(Debug, Clone, PartialEq)]
pub struct Advice {
    /// "Today" (the UTC date of the inputs' `now`).
    pub as_of: Date,
    /// When the inventory snapshot used was taken.
    pub inventory_at: Option<Timestamp>,
    items: Vec<Item>,
}

impl Item {
    /// The texts of the item the user reads on its card (advisor.md §12.7): the title, the summary, the steps, the
    /// ceiling and the notes. The evidence and missing-input lists are the technical detail and name keys.
    pub fn user_texts(&self) -> Vec<&str> {
        let mut out = vec![self.title(), self.summary.as_str()];
        out.extend(self.actions.iter().map(String::as_str));
        out.extend(self.ceiling.as_deref());
        out.extend(self.notes.iter().map(String::as_str));
        out
    }
}

impl Advice {
    /// The names of the items that ask for action and offer no step: advised ones ([`Item::advised_without_step`],
    /// none after [`evaluate`], which shows them as information) and alerts ([`Item::alert_without_step`], a rule
    /// bug: they stay alerts). Empty after [`evaluate`] while every rule gives its alerts a step.
    pub fn without_step(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| i.advised_without_step() || i.alert_without_step())
            .map(Item::name)
            .collect()
    }

    /// The names of the concluded items ([`Item::concludes`]) whose rule gave no reason for their confidence
    /// ([`Item::why`]): writing rule d (#42). Empty after [`evaluate`] while every rule gives each conclusion its
    /// reason; the golden tests of the day-0 fixtures assert it.
    pub fn without_certainty(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| i.concludes() && i.why.is_none())
            .map(Item::name)
            .collect()
    }

    /// What [`words::problems`] finds in the texts of every item ([`Item::user_texts`]), one line per problem:
    /// "D4: id D2 in \"...\"". Empty when every text is plain language.
    pub fn wording_problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for item in &self.items {
            for text in item.user_texts() {
                for p in words::problems(text) {
                    out.push(format!("{}: {p} in {text:?}", item.name()));
                }
            }
        }
        out
    }

    /// The advice of `items`, ordered for presentation.
    pub fn new(as_of: Date, inventory_at: Option<Timestamp>, mut items: Vec<Item>) -> Advice {
        let awaited: Vec<RuleId> = items.iter().flat_map(|i| i.after.iter().copied()).collect();
        items.sort_by_key(|i| i.order(&awaited));
        Advice {
            as_of,
            inventory_at,
            items,
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The item of `rule` and `check`, if it was produced.
    pub fn item(&self, rule: RuleId, check: Check) -> Option<&Item> {
        self.items
            .iter()
            .find(|i| i.rule == rule && i.check == check)
    }

    /// Plain text for the terminal and goldens; every string is sanitised.
    pub fn render(&self) -> String {
        let s = |t: &str| sanitize::text(t, MAX_TEXT);
        let mut out = String::new();
        let _ = write!(out, "Advice as of {}", self.as_of);
        match self.inventory_at {
            Some(t) => {
                let _ = writeln!(out, "; inventory taken {}", utc_text(t));
            }
            None => out.push_str("; no inventory snapshot\n"),
        }
        let fired = self.items.iter().filter(|i| i.state.fires()).count();
        // T5-31: "1 item"; an ok item without a step is information, listed with the passed checks.
        let _ = writeln!(
            out,
            "{}, {fired} to act on. Order: alerts, advice (free fixes first, in dependency order, low confidence \
             last), watches, passed checks and information, not applicable, insufficient evidence.",
            plural(self.items.len(), "item", "items")
        );
        for item in &self.items {
            out.push('\n');
            let _ = write!(
                out,
                "{} {}{}: {} ({}",
                item.rule.code(),
                item.title(),
                item.check.suffix(),
                item.state.text(),
                item.severity.text()
            );
            // T5-12: the cost as the page writes it ("free", "medium cost").
            if let Some(c) = item.cost {
                let _ = write!(out, ", {}", c.phrase());
            }
            // T5-07, T5-31: a confidence in words, and none for an item that concludes nothing.
            if let Some(c) = item.confidence.filter(|_| item.concludes()) {
                let _ = write!(out, ", confidence {}", words::confidence(c));
            }
            out.push_str(")\n");
            let _ = writeln!(out, "  {}", s(&item.summary));
            if !item.evidence.is_empty() {
                out.push_str("  Evidence:\n");
                for e in &item.evidence {
                    let _ = writeln!(out, "    - {}: {}", s(&e.source.text()), s(&e.value));
                }
            }
            if !item.missing.is_empty() {
                out.push_str("  Missing:\n");
                for m in &item.missing {
                    let _ = writeln!(out, "    - {}", s(m));
                }
            }
            if !item.after.is_empty() {
                let after: Vec<&str> = item.after.iter().map(|r| r.code()).collect();
                let _ = writeln!(out, "  After: {}", after.join(", "));
            }
            if !item.actions.is_empty() {
                out.push_str("  Actions:\n");
                for (n, a) in item.actions.iter().enumerate() {
                    let _ = writeln!(out, "    {}. {}", n.saturating_add(1), s(a));
                }
            }
            if let Some(c) = &item.ceiling {
                let _ = writeln!(out, "  Ceiling: {}", s(c));
            }
            if !item.notes.is_empty() {
                out.push_str("  Notes:\n");
                for n in &item.notes {
                    let _ = writeln!(out, "    - {}", s(n));
                }
            }
        }
        out
    }
}

/// `n` and the singular or plural noun phrase (`1 change`, `2 changes`).
pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The card title of a day-0 rule on the processor's family (CS-C6): the memory profile is named as the platform
/// names it ([`rules::memory_profile`]: XMP on Intel, EXPO on AM5 with DDR5, XMP or DOCP on AM4 with DDR4, no name
/// when the inventory tells neither, #113), and Smart Access Memory is AMD's name of Resizable BAR with an AMD
/// processor and an AMD graphics card (PG-10, [`rules::smart_access_memory`]): any other pair reads "Resizable BAR".
/// The one source of these titles, for the cards and for the texts that point to a card, such as a purchase queued
/// behind it (N3A-F05, BC-1630). D5's title on a processor without V-Cache follows the rule's own result
/// (`rules::NO_VCACHE_TITLE`); no text points to that card.
pub(crate) fn family_title(rule: RuleId, inv: rules::Inv<'_>) -> &'static str {
    match rule {
        // #113 D2-DOCP (BC-2881): the profile's name follows the platform and the memory generation, not the
        // processor's vendor alone.
        RuleId::D2 => {
            rules::memory_profile(inv).map_or("Memory profile", rules::MemoryProfile::title)
        }
        RuleId::D3 if !rules::smart_access_memory(inv) => "Resizable BAR",
        _ => rule.title(),
    }
}

/// ADVICE-ACTION: an advised item that offers no step is an observation, not advice: it is shown as information
/// (`ok`) with its finding kept. An alert is left as it is (N3L-F06, [`Item::alert_without_step`]).
fn settle_steps(items: &mut [Item]) {
    for i in items {
        if i.advised_without_step() {
            i.state = State::Ok;
            i.severity = Severity::Info;
            i.notes.push(NO_STEP_NOTE.to_owned());
        }
    }
}

/// Evaluates every rule and check over `inputs`; deterministic and free of side effects. The CPU-family telemetry
/// of D12 and D14 is not recorded ([`evaluate_with`] passes it).
pub fn evaluate(inputs: &Inputs<'_>) -> Advice {
    evaluate_with(inputs, &CpuTelemetry::default())
}

/// [`evaluate`] with the CPU-family telemetry of D12 (the integrated GPU's use) and D14 (Intel power limits).
pub fn evaluate_with(inputs: &Inputs<'_>, cpu: &CpuTelemetry) -> Advice {
    let today = Date::of(inputs.now);
    let inv = rules::Inv(inputs.inventory);
    let mut items = vec![
        rules::d1(inv, inputs.facts, today),
        rules::d2(inv, inputs.facts, today, inputs.telemetry),
        rules::d3(inv, inputs.changes),
        rules::d4(inv, inputs.telemetry),
        rules::d5(inv, inputs.changes, inputs.now),
        rules::d6(inv, inputs.telemetry, inputs.facts, today),
        rules::d7(inputs.telemetry),
        rules::d8(inv),
        slots::d9(inv, inputs.facts, today),
        oemtool::d10(inv, inputs.facts, today),
        ssd::d11(inv, inputs.telemetry),
        cpu_rules::d12(inv, inputs.telemetry, &cpu.igpu_use),
        cpu_rules::d13(inv, inputs.telemetry, cpu.ac.as_ref()),
        cpu_rules::d14(inv, inputs.telemetry, cpu.power_limits.as_ref()),
        crashes::d15(
            inputs.telemetry.system_log.as_ref(),
            inputs
                .telemetry
                .not_read_of(&[crashes::SYSTEM_LOG_READ], None),
            inputs.now,
        ),
    ];
    // Item 410: D17 and D18 read the setup checks above whose steps they do not repeat (D11; D5 and D13).
    let checks = [
        health::d16(inv, inputs.telemetry),
        system_volume::d17(inv, inputs.telemetry, &items),
        power_settings::d18(inv, inputs.telemetry, &items),
        wired_link::d19(inputs.telemetry),
    ];
    items.extend(checks);
    // Review 530-correctness-1: with the SoC voltage readings that could not be read.
    items.extend(rules::soc_alert(
        inv,
        inputs.telemetry.soc_voltage.as_ref(),
        inputs.telemetry.not_read_of(&["cpu.voltage.soc"], None),
    ));
    items.extend(watch::post_bios(
        inputs.inventory,
        inputs.changes,
        inputs.now,
    ));
    items.extend(watch::stability_watch(
        inputs.inventory,
        inputs.changes,
        inputs.telemetry.system_log.as_ref(),
        inputs.now,
    ));
    let watch_alert = items
        .iter()
        .any(|i| i.check == Check::StabilityWatch && i.state == State::Alert);
    if watch_alert {
        // Item 387: the step itself says to stay below the speed that logged errors, instead of a note that
        // contradicted the "Enable the profile" step.
        for i in &mut items {
            rules::d2_after_watch_alert(inv, i);
        }
    }
    for i in &mut items {
        let title = family_title(i.rule, inv);
        if title != i.rule.title() {
            i.family_title = Some(title);
        }
    }
    // Writing rule d (advisor.md §12.7, #42): how sure Perfy is and why, as the summary's last sentence.
    for i in &mut items {
        if let Some(sentence) = i.certainty() {
            i.summary.push(' ');
            i.summary.push_str(&sentence);
        }
    }
    settle_steps(&mut items);
    queue_after_bios(&mut items);
    Advice::new(today, inputs.inventory.map(|s| s.taken_at), items)
}

/// The BIOS update comes before EXPO and Re-Size BAR: when D1 is advised, D2 and D3, when advised, wait for it.
/// Runs after [`settle_steps`] (N3L-F06): a D1 shown as information is not waited for.
fn queue_after_bios(items: &mut [Item]) {
    let bios_first = items
        .iter()
        .any(|i| i.rule == RuleId::D1 && i.state == State::Advised);
    if bios_first {
        for i in items {
            if matches!(i.rule, RuleId::D2 | RuleId::D3)
                && i.check == Check::DayZero
                && i.state == State::Advised
            {
                i.after.push(RuleId::D1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(rule: RuleId, check: Check, state: State) -> Item {
        Item::new(rule, check, state, format!("{rule:?} {check:?}"))
    }

    /// ADVICE-ACTION: an advised item with no step and nothing to wait for is information; one with a step, or
    /// waiting for another item's steps, stays; an item that is not asking for action is left alone.
    #[test]
    fn an_advised_item_without_a_step_is_information_and_not_counted() {
        let mut stepless = item(RuleId::D3, Check::DayZero, State::Advised);
        stepless.severity = Severity::Warning;
        let mut stepped = item(RuleId::D4, Check::DayZero, State::Advised);
        stepped.actions.push("Do this.".to_owned());
        let mut waiting = item(RuleId::D2, Check::DayZero, State::Advised);
        waiting.after.push(RuleId::D1);
        let mut watching = item(
            RuleId::D2,
            Check::StabilityWatch,
            State::Watching { until: None },
        );
        watching.severity = Severity::Info;
        let mut items = vec![stepless, stepped, waiting, watching];
        assert_eq!(items.iter().filter(|i| i.advised_without_step()).count(), 1);
        settle_steps(&mut items);
        let states: Vec<State> = items.iter().map(|i| i.state).collect();
        assert_eq!(
            states,
            [
                State::Ok,
                State::Advised,
                State::Advised,
                State::Watching { until: None }
            ]
        );
        let [shown, stepped, waiting, _] = items.as_slice() else {
            panic!("four items");
        };
        assert_eq!(shown.severity, Severity::Info);
        assert_eq!(shown.notes, [NO_STEP_NOTE]);
        assert!(stepped.notes.is_empty() && waiting.notes.is_empty());
        let as_of = Date::new(2026, 10, 4).expect("valid");
        let advice = Advice::new(as_of, None, items);
        assert_eq!(advice.without_step(), Vec::<String>::new());
        assert_eq!(advice.items().iter().filter(|i| i.state.fires()).count(), 2);
    }

    /// N3L-F06: an alert without a step stays an alert with its severity (it is not hidden from "To act on"), and
    /// `without_step` names it, so the golden tests fail on the rule that produced it.
    #[test]
    fn an_alert_without_a_step_stays_an_alert_and_is_named_as_a_rule_bug() {
        let mut alert = item(RuleId::D1, Check::PostBios, State::Alert);
        alert.severity = Severity::Critical;
        let mut items = vec![alert];
        settle_steps(&mut items);
        let as_of = Date::new(2026, 10, 4).expect("valid");
        let advice = Advice::new(as_of, None, items);
        let kept: Vec<(State, Severity, usize)> = advice
            .items()
            .iter()
            .map(|i| (i.state, i.severity, i.notes.len()))
            .collect();
        assert_eq!(kept, [(State::Alert, Severity::Critical, 0)]);
        assert_eq!(advice.without_step(), ["D1 post-BIOS checks"]);
    }

    /// N3L-F06: D2 and D3 wait for the BIOS update only while D1 stays advised; a D1 without a step, shown as
    /// information, is not waited for.
    #[test]
    fn memory_and_bar_wait_for_the_bios_update_only_when_it_is_advised_with_a_step() {
        let after = |d1_steps: &[&str]| {
            let mut d1 = item(RuleId::D1, Check::DayZero, State::Advised);
            d1.actions = d1_steps.iter().map(|s| (*s).to_owned()).collect();
            let mut d2 = item(RuleId::D2, Check::DayZero, State::Advised);
            d2.actions.push("Enable EXPO.".to_owned());
            let mut items = vec![d1, d2];
            settle_steps(&mut items);
            queue_after_bios(&mut items);
            items.get(1).map(|d2| d2.after.clone()).expect("D2")
        };
        assert_eq!(after(&["Update the BIOS."]), [RuleId::D1]);
        assert_eq!(after(&[]), Vec::<RuleId>::new());
    }

    #[test]
    fn items_are_ordered_alerts_then_advice_then_watches_then_the_rest() {
        let as_of = Date::new(2026, 10, 4).expect("valid");
        let a = Advice::new(
            as_of,
            None,
            vec![
                item(RuleId::D8, Check::DayZero, State::InsufficientEvidence),
                item(RuleId::D3, Check::DayZero, State::Advised),
                item(RuleId::D5, Check::DayZero, State::Advised),
                item(RuleId::D1, Check::DayZero, State::Advised),
                item(
                    RuleId::D2,
                    Check::StabilityWatch,
                    State::Watching { until: None },
                ),
                item(RuleId::D1, Check::PostBios, State::Alert),
                item(RuleId::D7, Check::DayZero, State::Ok),
                item(RuleId::D6, Check::DayZero, State::NotApplicable),
            ],
        );
        let names: Vec<String> = a.items().iter().map(Item::name).collect();
        assert_eq!(
            names,
            [
                "D1 post-BIOS checks",
                "D1",
                "D3",
                "D5",
                "D2 stability watch",
                "D7",
                "D6",
                "D8"
            ]
        );
        assert!(a.item(RuleId::D3, Check::DayZero).is_some());
        assert!(a.item(RuleId::D3, Check::PostBios).is_none());
    }

    /// 365: within one state and cost, low-confidence advice comes after the other advice; cost still comes
    /// first, and an item another item waits for keeps its place.
    #[test]
    fn low_confidence_advice_comes_after_the_other_advice_of_its_cost() {
        let with = |rule: RuleId, cost: Cost, confidence: ConfidenceClass| {
            let mut i = item(rule, Check::DayZero, State::Advised);
            i.cost = Some(cost);
            i.confidence = Some(confidence);
            i
        };
        let names = |items: Vec<Item>| -> Vec<String> {
            Advice::new(Date::new(2026, 11, 20).expect("valid"), None, items)
                .items()
                .iter()
                .map(Item::name)
                .collect()
        };
        assert_eq!(
            names(vec![
                with(RuleId::D11, Cost::Free, ConfidenceClass::Low),
                with(RuleId::D13, Cost::Free, ConfidenceClass::Medium),
                with(RuleId::D12, Cost::Free, ConfidenceClass::High),
                with(RuleId::D6, Cost::Low, ConfidenceClass::High),
            ]),
            ["D12", "D13", "D11", "D6"]
        );
        let mut waiting = with(RuleId::D3, Cost::Free, ConfidenceClass::High);
        waiting.after.push(RuleId::D1);
        assert_eq!(
            names(vec![
                waiting,
                with(RuleId::D2, Cost::Free, ConfidenceClass::Medium),
                with(RuleId::D1, Cost::Free, ConfidenceClass::Low),
            ]),
            ["D1", "D2", "D3"]
        );
    }

    #[test]
    fn render_lists_every_part_and_sanitises_strings() {
        let mut i = item(RuleId::D8, Check::DayZero, State::Advised);
        i.severity = Severity::Warning;
        i.confidence = Some(ConfidenceClass::High);
        i.summary = "1 machine PATH folder is writable by non-administrators.".to_owned();
        i.evidence.push(Evidence::inventory(
            "path.001.dir",
            "C:\\Tools\u{202e}nib\\x\n",
        ));
        i.missing.push("inventory driver.*".to_owned());
        i.actions
            .push("Remove the write permission for non-administrators with icacls.".to_owned());
        i.ceiling = Some("none".to_owned());
        i.notes.push("A note.".to_owned());
        i.after.push(RuleId::D1);
        let a = Advice::new(
            Date::new(2026, 10, 4).expect("valid"),
            Some(Timestamp::from_secs(1_791_115_200)),
            vec![i],
        );
        let text = a.render();
        assert_eq!(
            text,
            "Advice as of 2026-10-04; inventory taken 2026-10-04T12:00:00Z\n\
             1 item, 1 to act on. Order: alerts, advice (free fixes first, in dependency order, low confidence \
             last), watches, passed checks and information, not applicable, insufficient evidence.\n\
             \n\
             D8 PATH folder permissions: advised (Warning, free, confidence high)\n\
             \x20 1 machine PATH folder is writable by non-administrators.\n\
             \x20 Evidence:\n\
             \x20   - inventory path.001.dir: C:\\Tools\\u{202e}nib\\x\\u{a}\n\
             \x20 Missing:\n\
             \x20   - inventory driver.*\n\
             \x20 After: D1\n\
             \x20 Actions:\n\
             \x20   1. Remove the write permission for non-administrators with icacls.\n\
             \x20 Ceiling: none\n\
             \x20 Notes:\n\
             \x20   - A note.\n"
        );
    }

    /// T5-09: the checks of one rule have titles of their own; T5-07 (BC-3122): an item that concludes nothing is
    /// rendered without the confidence it keeps inside the analysis.
    #[test]
    fn the_checks_of_one_rule_are_told_apart_and_an_open_check_shows_no_confidence() {
        let titled = |rule, check| Item::new(rule, check, State::Ok, "").card_title();
        assert_eq!(titled(RuleId::D1, Check::DayZero), "BIOS update");
        assert_eq!(
            titled(RuleId::D1, Check::PostBios),
            "BIOS update, checks after the update"
        );
        let mut watch = Item::new(RuleId::D2, Check::StabilityWatch, State::Ok, "");
        watch.family_title = Some("Memory profile (EXPO)");
        assert_eq!(watch.card_title(), "Memory profile (EXPO), stability watch");
        let mut open = Item::new(RuleId::D3, Check::DayZero, State::InsufficientEvidence, "x");
        open.confidence = Some(ConfidenceClass::High);
        let text = Advice::new(Date::new(2026, 10, 4).expect("valid"), None, vec![open]).render();
        assert!(
            text.contains(
                "D3 Smart Access Memory (Resizable BAR): insufficient evidence (Info, free)\n"
            ),
            "{text}"
        );
    }

    /// Writing rule d (#42): `evaluate` ends the summary of every concluded item with one certainty sentence, with the
    /// class word and the rule's reason; an item that concludes nothing (no confidence, or insufficient evidence)
    /// gets none, and a rule's reason is never written twice.
    #[test]
    fn every_concluded_summary_ends_with_one_certainty_sentence() {
        use perfy_model::inventory::{Item as InvItem, Snapshot};
        let now = Timestamp::from_secs(1_791_115_200);
        let items = [
            ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
            ("cpu.vendor", "GenuineIntel"),
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.kind", "discrete"),
            ("gpu.0.vram", "16188.5 MiB"),
            ("power.plan", "Balanced"),
            ("game_mode", "off"),
            ("cpu.hybrid", "yes"),
        ]
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid"))
        .collect();
        let snapshot = Snapshot::new(now, items).expect("snapshot");
        let advice = evaluate(&Inputs {
            now,
            inventory: Some(&snapshot),
            changes: &[],
            telemetry: &Telemetry::default(),
            facts: &PlatformFacts::none(),
        });
        assert_eq!(advice.without_certainty(), Vec::<String>::new());
        let mut concluded = 0;
        for i in advice.items() {
            let count = i.summary.matches("Confidence ").count();
            if i.concludes() {
                concluded += 1;
                let sentence = i.certainty().expect("a reason");
                assert!(i.summary.ends_with(&sentence), "{}", i.summary);
                assert_eq!(count, 1, "{}", i.summary);
                let class = words::confidence(i.confidence.expect("concluded"));
                assert!(sentence.starts_with(&format!("Confidence {class}: ")));
            } else {
                assert_eq!(count, 0, "{}: {}", i.name(), i.summary);
            }
        }
        assert!(concluded >= 3, "{concluded} concluded items");
        // D13's reason, formerly written by the rule itself, is the same sentence once.
        let d13 = advice.item(RuleId::D13, Check::DayZero).expect("D13");
        assert!(
            d13.summary
                .ends_with(". Confidence high: read from the Windows settings."),
            "{}",
            d13.summary
        );
        // A D3 without a known BAR state keeps the confidence of its GPU's kind but concludes nothing.
        let d3 = advice.item(RuleId::D3, Check::DayZero).expect("D3");
        assert_eq!(d3.state, State::InsufficientEvidence);
        assert!(d3.certainty().is_none() && !d3.summary.contains("Confidence "));
        let mut bare = item(RuleId::D8, Check::DayZero, State::Ok);
        bare.confidence = Some(ConfidenceClass::High);
        let without = Advice::new(advice.as_of, None, vec![bare]);
        assert_eq!(without.without_certainty(), ["D8"]);
    }

    #[test]
    fn only_alerts_and_advice_ask_for_action() {
        let fires: Vec<bool> = [
            State::Alert,
            State::Advised,
            State::Watching { until: None },
            State::Ok,
            State::NotApplicable,
            State::InsufficientEvidence,
        ]
        .iter()
        .map(|s| s.fires())
        .collect();
        assert_eq!(fires, [true, true, false, false, false, false]);
    }

    #[test]
    fn d2_advice_mentions_errors_logged_under_the_previous_attempt() {
        use inputs::{SystemEvent, SystemLog};
        use perfy_model::inventory::{Item as InvItem, Snapshot};
        let now = Timestamp::from_secs(1_791_115_200);
        let day = 86_400_000_000;
        let at = |days: i64| {
            Timestamp::from_micros(now.micros().saturating_sub(days.saturating_mul(day)))
        };
        let mut items = Vec::new();
        for i in 0..2 {
            for (k, v) in [
                ("part_number", "F5-6000J3040G32GX2-FX5"),
                ("configured_speed", "4800 MT/s"),
            ] {
                items.push(InvItem::new(&format!("memory.{i}.{k}"), v).expect("valid"));
            }
        }
        let snapshot = Snapshot::new(now, items).expect("snapshot");
        let changes = [ChangeEvent {
            at: at(5),
            key: "memory.0.configured_speed".to_owned(),
            old: Some("4800 MT/s".to_owned()),
            new: Some("6000 MT/s".to_owned()),
        }];
        let telemetry = Telemetry {
            system_log: Some(SystemLog::of_events(
                at(30),
                now,
                &[(at(4), SystemEvent::CorrectedHardwareError)],
            )),
            ..Telemetry::default()
        };
        let advice = evaluate(&Inputs {
            now,
            inventory: Some(&snapshot),
            changes: &changes,
            telemetry: &telemetry,
            facts: &PlatformFacts::none(),
        });
        let d2 = advice.item(RuleId::D2, Check::DayZero).expect("D2");
        assert_eq!(d2.state, State::Advised);
        // Item 387: the first step stays below the speed that logged errors; it said "Enable the EXPO profile" while
        // a note said to retry lower.
        assert!(
            d2.actions.first().is_some_and(|a| a.starts_with(
                "The stability watch logged System-log errors after the last memory change: set the memory speed by \
                 hand in the BIOS below the speed that logged them"
            )),
            "{:?}",
            d2.actions
        );
        assert!(
            d2.actions.iter().all(|a| !a.starts_with("Enable ")),
            "{:?}",
            d2.actions
        );
    }
}
