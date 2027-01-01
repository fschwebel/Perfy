//! Advice D10, OEM update tool (DEC-113, advisor.md §3 D10): on a Dell, HP or Lenovo system, the vendor's tool
//! for BIOS and driver updates should be installed and not older than the first version that fixes the
//! vulnerabilities of the vendor's security advisories for it.
//!
//! The collector looks for each tool at its documented install path only (`oemtool.*` keys, sensors.md §12):
//! Dell Command | Update, HP Support Assistant, Lenovo System Update and the Lenovo Vantage Service. HP Image
//! Assistant has no install path and is never seen, so on an HP business model the advice says so. The minimum
//! versions are lower-bound facts like the BIOS facts (DEC-113): an installed version below one is outdated
//! whatever the fact's age; a version at or above it is "not older than the minimum known on the as-of date".

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::date::Date;
use super::facts::{Fact, PlatformFacts};
use super::oem::{self, OemMatch, Vendor};
use super::rules::{Gather, Inv};
use super::{Check, Evidence, Item, RuleId, Severity, State};
use crate::label::ConfidenceClass;

/// The OEM update tools the collector looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tool {
    DellCommandUpdate,
    HpSupportAssistant,
    LenovoSystemUpdate,
    LenovoVantage,
}

impl Tool {
    pub const ALL: [Tool; 4] = [
        Tool::DellCommandUpdate,
        Tool::HpSupportAssistant,
        Tool::LenovoSystemUpdate,
        Tool::LenovoVantage,
    ];

    /// The inventory key the collector writes.
    pub fn key(self) -> &'static str {
        match self {
            Tool::DellCommandUpdate => "oemtool.dell.dcu",
            Tool::HpSupportAssistant => "oemtool.hp.hpsa",
            Tool::LenovoSystemUpdate => "oemtool.lenovo.su",
            Tool::LenovoVantage => "oemtool.lenovo.vantage",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::DellCommandUpdate => "Dell Command | Update",
            Tool::HpSupportAssistant => "HP Support Assistant",
            Tool::LenovoSystemUpdate => "Lenovo System Update",
            Tool::LenovoVantage => "Lenovo Vantage",
        }
    }

    pub fn vendor(self) -> Vendor {
        match self {
            Tool::DellCommandUpdate => Vendor::Dell,
            Tool::HpSupportAssistant => Vendor::Hp,
            Tool::LenovoSystemUpdate | Tool::LenovoVantage => Vendor::Lenovo,
        }
    }

    /// The tools of `vendor`, in [`Tool::ALL`] order.
    pub fn of_vendor(vendor: Vendor) -> Vec<Tool> {
        Tool::ALL
            .into_iter()
            .filter(|t| t.vendor() == vendor)
            .collect()
    }
}

/// The first version of a tool without the vulnerabilities of a vendor security advisory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolMinimum {
    pub tool: Tool,
    /// Dotted version, compared component by component (missing components count as 0).
    pub version: Vec<u32>,
    /// The advisory ID and CVE count or ID, for example `DSA-2026-309`.
    pub advisory: String,
}

/// A dotted version of 1 to 4 decimal components (`5.7.1.0`, `9.11`); `None` for anything else.
pub fn parse_version(text: &str) -> Option<Vec<u32>> {
    let parts: Vec<&str> = text.trim().split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    parts
        .iter()
        .map(|p| {
            (!p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
                .then(|| p.parse().ok())
                .flatten()
        })
        .collect()
}

/// `5.7.1`.
pub fn version_text(v: &[u32]) -> String {
    v.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

/// Whether `installed` is below `minimum`; a missing component counts as 0 (`9.11` = `9.11.0.0`).
pub fn is_below(installed: &[u32], minimum: &[u32]) -> bool {
    let n = installed.len().max(minimum.len());
    let at = |v: &[u32], i: usize| v.get(i).copied().unwrap_or(0);
    (0..n)
        .map(|i| (at(installed, i), at(minimum, i)))
        .find(|(a, b)| a != b)
        .is_some_and(|(a, b)| a < b)
}

/// What the inventory says of one tool.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Absent,
    /// Installed; the version when the value is one.
    Present(Option<Vec<u32>>),
}

fn status(value: &str) -> Status {
    match value.trim() {
        "absent" => Status::Absent,
        v => Status::Present(parse_version(v)),
    }
}

/// Business or consumer model line, from the model name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Business,
    Consumer,
    Unknown,
}

/// The HP line of a model name: EliteBook, EliteDesk, EliteOne, Elite, ProBook, ProDesk, ProOne, Pro, ZBook and
/// the Z workstations are business models (HP Image Assistant); any other named model is a consumer one.
pub fn hp_line(model: &str) -> Line {
    let words: Vec<String> = model
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_uppercase)
        .collect();
    if words.is_empty() {
        return Line::Unknown;
    }
    let business = words.iter().any(|w| {
        matches!(
            w.as_str(),
            "ELITEBOOK"
                | "ELITEDESK"
                | "ELITEONE"
                | "ELITE"
                | "PROBOOK"
                | "PRODESK"
                | "PROONE"
                | "PRO"
                | "ZBOOK"
        ) || (w.len() >= 2 && w.starts_with('Z') && w.bytes().skip(1).all(|b| b.is_ascii_digit()))
    });
    if business {
        Line::Business
    } else {
        Line::Consumer
    }
}

/// The Lenovo line of a model name: ThinkPad, ThinkCentre, ThinkStation and ThinkBook are business models
/// (Commercial Vantage, System Update); any other named model is a consumer one (Lenovo Vantage).
pub fn lenovo_line(model: &str) -> Line {
    let m = model.trim().to_ascii_uppercase();
    if m.is_empty() {
        Line::Unknown
    } else if m.contains("THINK") {
        Line::Business
    } else {
        Line::Consumer
    }
}

/// The model name the line is read from: HP writes it in `system.product`; Lenovo writes the machine type
/// there, so its model comes from the OEM system facts.
fn model_line(vendor: Vendor, inv: Inv<'_>, facts: &PlatformFacts) -> Line {
    let fact_model = match oem::find(&facts.oem, |k| inv.get(k)) {
        OemMatch::Found(f) => Some(f.value.model.as_str()),
        _ => None,
    };
    match vendor {
        // 250: Dell's business lines use Dell Command | Update; its consumer lines ship SupportAssist.
        Vendor::Dell => inv.get("system.product").map_or(Line::Unknown, dell_line),
        Vendor::Hp => inv
            .get("system.product")
            .or(fact_model)
            .map_or(Line::Unknown, hp_line),
        Vendor::Lenovo => fact_model.map_or(Line::Unknown, lenovo_line),
    }
}

/// 250: a Dell model's line from its product name: Latitude, OptiPlex, Precision and Vostro are business models
/// (Dell Command | Update); Inspiron, XPS, Alienware and the Dell G series are consumer models (SupportAssist).
/// Item 383 (T2-25): the names Dell gives new models since January 2025: "Dell Pro" and "Dell Pro Max" (successors
/// of Latitude and Precision) are business models; "Dell" followed by a screen size, "Dell Plus" and "Dell Premium"
/// are consumer models. The product name is taken as "Dell Pro 14 PC14250" *(unverified on a real system: the
/// DMTF product registry and Dell's listings name the model so)*.
fn dell_line(product: &str) -> Line {
    let p = product.to_ascii_uppercase();
    let has = |w: &str| p.split_whitespace().any(|t| t == w);
    let words: Vec<&str> = p.split_whitespace().collect();
    let new_business = matches!(words.as_slice(), ["DELL", "PRO", ..]);
    let new_consumer = match words.as_slice() {
        ["DELL", "PLUS" | "PREMIUM", ..] => true,
        ["DELL", size, ..] => !size.is_empty() && size.bytes().all(|b| b.is_ascii_digit()),
        _ => false,
    };
    if ["LATITUDE", "OPTIPLEX", "PRECISION", "VOSTRO"]
        .iter()
        .any(|w| has(w))
        || new_business
    {
        Line::Business
    } else if ["INSPIRON", "XPS", "ALIENWARE"].iter().any(|w| has(w))
        || p.starts_with("DELL G")
        || p.starts_with("G15")
        || p.starts_with("G16")
        || new_consumer
    {
        Line::Consumer
    } else {
        Line::Unknown
    }
}

/// 250: whether the tool advised for this vendor and line may be installed without Perfy seeing it (HP Image
/// Assistant, which runs from any folder; Dell SupportAssist on consumer models, which counts as Dell's tool and
/// which Perfy does not look for): then no advice, a note.
fn undetectable(vendor: Vendor, line: Line) -> bool {
    match vendor {
        Vendor::Dell => line != Line::Business,
        Vendor::Hp => line != Line::Consumer,
        Vendor::Lenovo => false,
    }
}

/// Item 383 (T2-27, T2-44): how the collector finds the tools (each at its documented install path, never from the
/// list of installed programs), for the certainty reasons.
const LOOKED_FOR: &str = "the tools are looked for at their install paths";

/// Item 383 (T2-26): the summary when none of the tools Perfy looks for is there and the tool of this model line is
/// one Perfy cannot see.
fn unseen_summary(vendor: Vendor, line: Line) -> String {
    let found = format!(
        "Perfy found no {} update tool in the folders it installs to",
        vendor.name()
    );
    match (vendor, line) {
        (Vendor::Dell, Line::Consumer) => format!(
            "{found}; Dell's consumer models ship with Dell SupportAssist, which Perfy does not look for."
        ),
        (Vendor::Dell, _) => format!(
            "{found}; the tool of this model may be Dell SupportAssist, which Perfy does not look for."
        ),
        (Vendor::Hp, Line::Business) => format!(
            "{found}; HP's business models use HP Image Assistant, which Perfy cannot detect."
        ),
        (Vendor::Hp, _) => format!(
            "{found}; the tool of this model may be HP Image Assistant, which Perfy cannot detect."
        ),
        (Vendor::Lenovo, _) => format!("{found}."),
    }
}

/// Item 383 (T2-48): an advisory ID as what it is ("Dell security advisory DSA-2026-309"), unless the facts already
/// name the vendor.
fn advisory_text(vendor: Vendor, advisory: &str) -> String {
    if advisory
        .to_ascii_lowercase()
        .starts_with(&vendor.name().to_ascii_lowercase())
    {
        return advisory.to_owned();
    }
    let kind = match vendor {
        Vendor::Hp => "security bulletin",
        Vendor::Dell | Vendor::Lenovo => "security advisory",
    };
    format!("{} {kind} {advisory}", vendor.name())
}

/// "A", "A and B", "A, B and C".
fn join_and(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// The action when no tool is installed, and a note when Perfy cannot see the tool it advises.
fn install_advice(vendor: Vendor, line: Line) -> (String, Option<String>) {
    const WHY: &str = "to receive BIOS and driver updates";
    // Item 383 (T2-26): this note shows where no advice is given (the tool cannot be detected), so it explains why.
    let hpia_note = || {
        Some(
            "Perfy cannot detect HP Image Assistant: it runs from the folder it is extracted to, without an \
             install path."
                .to_owned(),
        )
    };
    match (vendor, line) {
        (Vendor::Dell, Line::Business) => (
            format!("Install Dell Command | Update from Dell's support site {WHY}."),
            None,
        ),
        (Vendor::Dell, _) => (
            format!(
                "Install Dell SupportAssist (consumer models) or Dell Command | Update (business models) from Dell's \
                 support site {WHY}."
            ),
            // Item 383 (T2-26): the summary says that Perfy does not look for Dell SupportAssist.
            None,
        ),
        (Vendor::Hp, Line::Consumer) => (
            format!("Install HP Support Assistant from HP's support site {WHY}."),
            None,
        ),
        (Vendor::Hp, Line::Business) => (
            format!("Install HP Image Assistant from HP's support site {WHY}."),
            hpia_note(),
        ),
        (Vendor::Hp, Line::Unknown) => (
            format!(
                "Install HP Support Assistant (consumer models) or HP Image Assistant (business models) from \
                 HP's support site {WHY}."
            ),
            hpia_note(),
        ),
        (Vendor::Lenovo, Line::Business) => (
            format!(
                "Install Lenovo Commercial Vantage or Lenovo System Update from Lenovo's support site {WHY}."
            ),
            None,
        ),
        (Vendor::Lenovo, Line::Consumer) => (
            format!("Install Lenovo Vantage from Lenovo's support site {WHY}."),
            None,
        ),
        (Vendor::Lenovo, Line::Unknown) => (
            format!(
                "Install Lenovo Vantage (Lenovo Commercial Vantage on Think models) or Lenovo System Update from \
                 Lenovo's support site {WHY}."
            ),
            None,
        ),
    }
}

/// Whether the OEM system facts show the installed BIOS older than a listed release (the D1 comparison of an
/// OEM system, DEC-113), with that release as evidence.
fn bios_behind(g: &mut Gather<'_>, inv: Inv<'_>, facts: &PlatformFacts) -> bool {
    let OemMatch::Found(f) = oem::find(&facts.oem, |k| inv.get(k)) else {
        return false;
    };
    let Some(bios) = &f.value.bios else {
        return false;
    };
    let Some(installed) = inv.get("bios.date").and_then(Date::parse) else {
        return false;
    };
    let listed = inv
        .get("bios.version")
        .is_some_and(|v| f.value.is_installed(v));
    if installed >= bios.date || listed {
        return false;
    }
    g.note("bios.date");
    g.evidence.push(Evidence::fact(
        "BIOS release known for this system",
        format!(
            "{} dated {}, newer than the installed BIOS ({})",
            bios.version,
            bios.date,
            f.lower_bound_provenance()
        ),
    ));
    true
}

/// D10: the vendor's update tool on a Dell, HP or Lenovo system.
pub fn d10(inv: Inv<'_>, facts: &PlatformFacts, today: Date) -> Item {
    let mut g = Gather::new(inv);
    let new = |state, summary: &str| Item::new(RuleId::D10, Check::DayZero, state, summary);
    let Some(maker) = g.need("system.manufacturer") else {
        let item = new(
            State::InsufficientEvidence,
            "The system manufacturer is not in the inventory: Perfy cannot tell whether an OEM update tool \
             applies.",
        );
        return g.finish(item);
    };
    let Some(vendor) = Vendor::of_manufacturer(maker) else {
        let mut item = new(
            State::NotApplicable,
            "Not a Dell, HP or Lenovo system: no OEM update tool applies.",
        );
        item.confidence = Some(ConfidenceClass::High);
        item.why = Some("the system manufacturer is read from the firmware".to_owned());
        return g.finish(item);
    };
    let tools = Tool::of_vendor(vendor);
    let mut seen: Vec<(Tool, Status)> = Vec::new();
    for t in &tools {
        if let Some(v) = g.need(t.key()) {
            seen.push((*t, status(v)));
        }
    }
    let present: Vec<(Tool, Option<Vec<u32>>)> = seen
        .iter()
        .filter_map(|(t, s)| match s {
            Status::Present(v) => Some((*t, v.clone())),
            Status::Absent => None,
        })
        .collect();
    if present.is_empty() && seen.len() < tools.len() {
        g.note("oemtool.error");
        g.note("oemtool.service_error");
        let item = new(
            State::InsufficientEvidence,
            &format!(
                "The inventory does not say whether the {} update tool is installed.",
                vendor.name()
            ),
        );
        return g.finish(item);
    }
    if present.is_empty() {
        let behind = bios_behind(&mut g, inv, facts);
        let line = model_line(vendor, inv, facts);
        let (action, note) = install_advice(vendor, line);
        // 250 (AR-11): a tool Perfy cannot see may be installed: a note, not advice that never clears.
        if undetectable(vendor, line) {
            let mut item = new(State::Ok, &unseen_summary(vendor, line));
            item.confidence = Some(ConfidenceClass::Medium);
            item.why = Some(format!(
                "{LOOKED_FOR}, but the tool for this model is one Perfy {}",
                if vendor == Vendor::Hp {
                    "cannot detect"
                } else {
                    "does not look for"
                }
            ));
            item.notes
                .push(format!("If no update tool is installed: {action}"));
            item.notes.extend(note);
            return g.finish(item);
        }
        // Item 383 (T2-44): the collector looks for each tool in its install folder only.
        let mut item = new(
            State::Advised,
            &format!(
                "Perfy found no {} update tool in the folders it installs to{}.",
                vendor.name(),
                if behind {
                    ", and the BIOS is older than a release the vendor lists for this system"
                } else {
                    ""
                }
            ),
        );
        item.confidence = Some(if behind {
            ConfidenceClass::High
        } else {
            ConfidenceClass::Medium
        });
        item.why = Some(if behind {
            format!("{LOOKED_FOR}, and the vendor's BIOS release is read from the facts file")
        } else {
            format!(
                "{LOOKED_FOR}; with no newer BIOS in the facts file, Perfy cannot tell whether an update is \
                 waiting"
            )
        });
        item.actions = vec![action];
        item.notes.extend(note);
        return g.finish(item);
    }
    let mut outdated: Vec<String> = Vec::new();
    let mut actions: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut caveats = false;
    let mut partial = false;
    // Item 383 (T2-27): what the certainty reason names: the tools compared with a minimum, those without one, those
    // whose version could not be read, and those not read in every folder.
    let (mut compared, mut no_minimum, mut unread, mut partly) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let error = inv.get("oemtool.error");
    for (tool, version) in &present {
        let Some(f) = facts.tools.iter().find(|f| f.value.tool == *tool) else {
            no_minimum.push(tool.name());
            notes.push(format!(
                "No minimum version for {}: the facts file has no {} security advisory with a fixed version for \
                 it.",
                tool.name(),
                vendor.name()
            ));
            continue;
        };
        let min = version_text(&f.value.version);
        g.evidence.push(Evidence::fact(
            &format!("first fixed version of {}", tool.name()),
            format!(
                "{min}, {} ({})",
                f.value.advisory,
                f.lower_bound_provenance()
            ),
        ));
        caveats |= f.caveat.is_some();
        let advisory = advisory_text(vendor, &f.value.advisory);
        match version {
            None => {
                unread.push(tool.name());
                notes.push(format!(
                    "The {} version could not be read: not compared with {min}.",
                    tool.name()
                ));
            }
            // OEM-SR-01 (BC-2880): a version found while another folder of the tool was not read is partial
            // evidence (a newer copy may be there), so it gives a note, never "Update".
            Some(v)
                if is_below(v, &f.value.version) && unchecked_reason(error, *tool).is_some() =>
            {
                partial = true;
                partly.push(tool.name());
                notes.push(format!(
                    "Perfy found {} {}, below {min}, but did not read every folder it may be installed in ({}): \
                     no update is advised from this partial reading.",
                    tool.name(),
                    version_text(v),
                    unchecked_reason(error, *tool).unwrap_or_default()
                ));
            }
            // Item 383 (T2-48): the advisory is named as what it is, and the summary states the finding.
            Some(v) if is_below(v, &f.value.version) => {
                compared.push(tool.name());
                outdated.push(format!(
                    "{} {} is older than {min}, the first version with the fixes of {advisory}",
                    tool.name(),
                    version_text(v),
                ));
                actions.push(format!(
                    "Update {} with its own update function or from {}'s support site: {advisory} affects the \
                     versions before {min}.",
                    tool.name(),
                    vendor.name(),
                ));
            }
            Some(_) => {
                compared.push(tool.name());
                if !f.confirms_current_on(today) {
                    notes.push(format!(
                        "The {} minimum is the one known on {}: a later advisory may raise it.",
                        tool.name(),
                        f.as_of
                    ));
                }
            }
        }
    }
    let names: Vec<&str> = present.iter().map(|(t, _)| t.name()).collect();
    let mut item = if outdated.is_empty() {
        let mut i = new(
            State::Ok,
            &format!(
                "{} {} installed.",
                names.join(" and "),
                if names.len() == 1 { "is" } else { "are" }
            ),
        );
        i.confidence = Some(fact_confidence(caveats || partial));
        i
    } else {
        let mut i = new(State::Advised, &format!("{}.", outdated.join("; ")));
        i.severity = Severity::Warning;
        i.confidence = Some(fact_confidence(caveats));
        i.actions = actions;
        i
    };
    let mut why = format!("{LOOKED_FOR}, and their versions read from their program files");
    if !compared.is_empty() {
        why.push_str(&format!(
            "; the version of {} is compared with the minimum in the facts file",
            join_and(&compared)
        ));
    }
    if !no_minimum.is_empty() {
        why.push_str(&format!(
            "; no minimum version is known for {}",
            join_and(&no_minimum)
        ));
    }
    if !unread.is_empty() {
        why.push_str(&format!(
            "; the version of {} could not be read",
            join_and(&unread)
        ));
    }
    if !partly.is_empty() {
        why.push_str(&format!(
            "; not every folder of {} could be read",
            join_and(&partly)
        ));
    }
    item.why = Some(super::rules::facts_why(&why, caveats));
    if partial {
        g.note("oemtool.error");
    }
    item.notes = notes;
    g.finish(item)
}

/// The reason of the `oemtool.error` entry that names `tool` (`<key>: <reason>`, entries joined by `; `), when there
/// is one: Perfy found the tool, but did not read every folder it may be in (OEM-SR-01).
fn unchecked_reason(error: Option<&str>, tool: Tool) -> Option<&str> {
    error?.split(';').find_map(|e| {
        e.trim()
            .strip_prefix(tool.key())
            .and_then(|r| r.strip_prefix(':'))
            .map(str::trim)
    })
}

fn fact_confidence(caveats: bool) -> ConfidenceClass {
    if caveats {
        ConfidenceClass::Medium
    } else {
        ConfidenceClass::High
    }
}

/// The minimum versions of advisor.md §3 D10, each from the newest security advisory of its vendor for the tool
/// (BC-3997), with the day it was read. Lenovo has none: its advisory pages refuse automated reads, and the Vantage
/// Service version is not the Vantage version that the advisories list.
pub fn builtin_minimums() -> Vec<Fact<ToolMinimum>> {
    let day = |y, m, d| Date::new(y, m, d).unwrap_or_else(|| Date::from_days(0));
    vec![
        Fact::new(
            ToolMinimum {
                tool: Tool::DellCommandUpdate,
                version: vec![5, 7, 1],
                advisory: "DSA-2026-309".to_owned(),
            },
            day(2026, 10, 6),
            "Dell security advisory DSA-2026-309 (dell.com KB 000501378, published 2026-08-18): Dell Command | \
             Update versions prior to 5.7.1 affected, 11 CVEs",
            None,
        ),
        Fact::new(
            ToolMinimum {
                tool: Tool::HpSupportAssistant,
                version: vec![9, 55, 10, 0],
                advisory: "HPSBGN04141 (CVE-2026-19915)".to_owned(),
            },
            day(2027, 1, 1),
            "HP's CVE record CVE-2026-19915 (cveawg.mitre.org, published 2026-09-22, updated 2026-09-29), which names \
             HP security bulletin HPSBGN04141: HP Support Assistant versions prior to 9.55.10.0 affected",
            Some(
                "the bulletin itself did not load (support.hp.com); the HPSF.exe file version is taken as the HP \
                 Support Assistant version",
            ),
        ),
    ]
}

#[cfg(test)]
#[path = "oemtool_tests.rs"]
mod tests;
