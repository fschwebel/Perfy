//! Display names in sentence case for every `ResourceKind`, `State`, `LabelReason` and workload of the classifier,
//! with the code in the hover text (UIR-08), used by the top bar and Now, and later by Advice, Compare, Sensors and
//! Timeline (UIR-42). The matches are exhaustive, so a new code does not compile without a name.
//!
//! Owner: Phase 1 track S (docs/design/ui-review-2026-10-06.md §6); Phase 2 track P extends it with the Advice and
//! Compare vocabulary (UIR-42): item states, severities, costs and confidences, event kinds, the codes the collector
//! writes into share and limiter names (`LIMITED`, `CPU_ALL`, `GPU 1002:7550`), and the Compare metrics with the
//! direction that is better.

use crate::ui::device_names::DeviceNames;
use crate::ui::model::LiveLabel;
use perfy_analyze::compare::Metric;
use perfy_analyze::label::{ConfidenceClass, LabelReason, State};
use perfy_analyze::score::ResourceKind;
use perfy_analyze::workload::Workload;
use perfy_model::time::Timestamp;
use perfy_wire::advice::{EventKind, ItemConfidence, ItemCost, ItemSeverity, ItemState};

/// Every resource kind, in code order.
pub const RESOURCES: [ResourceKind; 9] = [
    ResourceKind::CpuAll,
    ResourceKind::Cpu1T,
    ResourceKind::Mem,
    ResourceKind::Commit,
    ResourceKind::MemBw,
    ResourceKind::Gpu,
    ResourceKind::Vram,
    ResourceKind::Disk,
    ResourceKind::Net,
];

/// Advice item states in the order the Advice page lists them (UIR-33): what needs action first, then what is
/// followed, then what is fine or does not apply.
pub const ADVICE_ORDER: [ItemState; 7] = [
    ItemState::Alert,
    ItemState::Advised,
    ItemState::EarlySignal,
    ItemState::Watching,
    ItemState::InsufficientEvidence,
    ItemState::Ok,
    ItemState::NotApplicable,
];

/// The display name of an advice item state ("Early signal" for `EarlySignal`).
pub fn advice_state(s: ItemState) -> &'static str {
    match s {
        ItemState::Alert => "Alert",
        ItemState::Advised => "Advised",
        ItemState::EarlySignal => "Early signal",
        ItemState::Watching => "Watching",
        ItemState::InsufficientEvidence => "Insufficient evidence",
        ItemState::Ok => "Ok",
        ItemState::NotApplicable => "Not applicable",
    }
}

/// The display name of an advice severity.
pub fn severity(s: ItemSeverity) -> &'static str {
    match s {
        ItemSeverity::Info => "Info",
        ItemSeverity::Warning => "Warning",
        ItemSeverity::Critical => "Critical",
    }
}

/// The display name of a cost class, in lower case to follow "cost" ("cost free").
pub fn cost(c: ItemCost) -> &'static str {
    match c {
        ItemCost::Free => "free",
        ItemCost::Low => "low",
        ItemCost::Medium => "medium",
        ItemCost::High => "high",
    }
}

/// The display name of an advice confidence class.
pub fn item_confidence(c: ItemConfidence) -> &'static str {
    match c {
        ItemConfidence::Low => "Low",
        ItemConfidence::Medium => "Medium",
        ItemConfidence::High => "High",
    }
}

/// The display name of an event kind (Advice, Timeline and Sessions replies).
pub fn event_kind(k: EventKind) -> &'static str {
    match k {
        EventKind::Change => "Change",
        EventKind::Annotation => "Annotation",
        EventKind::Run => "Run",
        EventKind::Mark => "Mark",
        EventKind::Sleep => "Sleep",
        EventKind::Wake => "Wake",
        EventKind::ClockStep => "Clock step",
        EventKind::DiskFull => "Disk full",
        EventKind::SetAside => "Data set aside",
    }
}

/// The text of an event as shown: a change event names its inventory key in words and writes its values as a
/// change ("memory.0.configured_speed: 4800 MT/s -> 6000 MT/s" reads "Memory module 1 configured speed: 4800 MT/s
/// -> 6000 MT/s", BC-262; "game_mode: on -> (absent)" reads "Game Mode: on -> not recorded"); other texts are
/// unchanged. `text` is already escaped.
pub fn event_text(kind: EventKind, text: &str) -> String {
    let Some((key, rest)) = text.split_once(": ") else {
        return text.to_owned();
    };
    if kind != EventKind::Change || !is_inventory_key(key) {
        return text.to_owned();
    }
    let values = match rest.split_once(" -> ") {
        Some((old, new)) => format!("{} -> {}", change_value(old), change_value(new)),
        None => change_value(rest),
    };
    format!(
        "{}: {values}",
        crate::ui::pages::sensors::inventory_key_name(key)
    )
}

/// One row of an event list (LUI-09, LUI-46): an annotation or a run, or the changes of one second about one
/// subject (a device, "Disk 3", or a component group, "OS"), its fields in one text: "Disk 2: model Samsung SSD
/// SN850X 4TB -> WDC WD80EAZZ-00BKLB0; class nvme -> hdd", "Disk 3 added: WD_BLACK SN850X 4000GB, nvme", "OS:
/// Game Mode on -> not recorded; BitLocker C: on -> not recorded".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    pub at: Timestamp,
    pub kind: EventKind,
    /// The shown text, escaped.
    pub text: String,
    /// The short form for a list of rows: "Disk 3 added", "Game Mode, BitLocker C:"; the text for other kinds.
    pub summary: String,
    /// The inventory keys of a change row.
    pub keys: Vec<String>,
    /// What a change row changed, field by field and value (CMP-NAMES); empty for an instance added or removed
    /// (its summary says so) and for the other kinds.
    pub facts: Vec<Fact>,
}

impl EventRow {
    /// Whether the row is a minor change (H2-15): a change of the machine's facts none of whose keys is worth
    /// comparing around ([`meaningful_change`]: Game Mode, BitLocker, list positions, read errors).
    pub fn is_minor(&self) -> bool {
        self.kind == EventKind::Change
            && !self.keys.is_empty()
            && self.keys.iter().all(|k| !meaningful_change(k))
    }
}

/// Whether an event of the wire (its kind and text) is a minor change, as [`EventRow::is_minor`] for one line.
pub fn is_minor_event(kind: EventKind, text: &str) -> bool {
    kind == EventKind::Change
        && parse_change(text).is_some_and(|(key, _, _)| !meaningful_change(key))
}

/// Splits `items` into the events to list first and the minor setting changes to fold under "Minor changes (n)"
/// (H2-15), each part in the input order.
pub fn split_minor<T>(
    items: impl IntoIterator<Item = T>,
    event: impl Fn(&T) -> (EventKind, &str),
) -> (Vec<T>, Vec<T>) {
    items.into_iter().partition(|item| {
        let (kind, text) = event(item);
        !is_minor_event(kind, text)
    })
}

/// What follows the number in the note the service sends when its cap leaves events out of the change list
/// (H3-07, BC-1055): among the inputs of the Advice reply and the notes of the Timeline reply, "12 more change(s),
/// note(s) and run mark(s) of the range are not listed (at most 256 are: ...)".
const EVENTS_LEFT_OUT_NOTE: &str =
    " more change(s), note(s) and run mark(s) of the range are not listed";

/// The number of events the service's cap left out of a change list, read from its note among `lines` (the Advice
/// reply's inputs, the Timeline reply's notes); 0 without such a note. The wire carries no count field before its
/// next version (BC-1091), so the number comes from the note's text; the collector's test pins that text.
pub fn events_left_out<'a>(lines: impl IntoIterator<Item = &'a str>) -> u64 {
    lines
        .into_iter()
        .filter_map(|line| {
            let digits = line.find(|c: char| !c.is_ascii_digit())?;
            let (count, rest) = line.split_at(digits);
            if rest.starts_with(EVENTS_LEFT_OUT_NOTE) {
                count.parse::<u64>().ok()
            } else {
                None
            }
        })
        .fold(0, u64::saturating_add)
}

/// The words of the Advice reply's Inputs line on the labels after its share (`perfy-collector`
/// `relabel::inputs_text`): "  labels: 70 % of the labelled seconds of the last 30 days follow the current rules
/// (version 6); Perfy relabels the others from the stored measurements, newest first".
const RELABEL_SHARE_WORDS: &str = " % of the labelled seconds of the last ";

/// The words of that line while the relabel runs (seconds of an older version remain).
const RELABEL_RUNNING_WORDS: &str = "; Perfy relabels the others from the stored measurements";

/// The share in percent of the labelled seconds that follow the current rules while the service relabels the others
/// (LD-05), read from the labels line among `lines` (the Advice reply's inputs); `None` when no line says the relabel
/// runs. The wire carries no field for it (BC-1091): the number comes from the line's text, which the collector's
/// tests pin (`relabel_tests`) and the window's tests copy; a reworded line turns the notice off, never on.
pub fn relabel_progress<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<u8> {
    lines.into_iter().find_map(|line| {
        let rest = line.trim_start().strip_prefix("labels: ")?;
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let (share, words) = rest.split_at(digits);
        (words.starts_with(RELABEL_SHARE_WORDS) && words.contains(RELABEL_RUNNING_WORDS))
            .then(|| share.parse::<u8>().ok().filter(|p| *p <= 100))
            .flatten()
    })
}

/// The notice at the top of Advice while the relabel runs (LD-05): "Perfy is updating older data to the current
/// rules: 70 % done; advice may change when it ends".
pub fn relabel_notice(share: u8) -> String {
    format!(
        "Perfy is updating older data to the current rules: {} done; advice may change when it ends",
        crate::ui::format::with_unit(&share.to_string(), "%")
    )
}

/// The line under a change list that left events out: "12 more are not listed: setting and device changes come
/// first, then the newest runs, notes and other changes". `None` when none were left out.
pub fn events_left_out_text(p: &crate::ui::format::FormatProfile, left_out: u64) -> Option<String> {
    (left_out > 0).then(|| {
        format!(
            "{} more are not listed: setting and device changes come first, then the newest runs, notes and other \
             changes",
            p.number(left_out as f64, 0)
        )
    })
}

/// One changed field of a change row, named by what it is and its values: "Memory speed" 4800 MT/s -> 6000 MT/s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    /// The component and the field: "Memory speed", "Game Mode", "BIOS version".
    pub name: String,
    /// The values as shown, "not recorded" for an absent one.
    pub old: String,
    pub new: String,
    /// The singular noun of the device the field belongs to ("module", "disk"); `None` for a single fact.
    pub noun: Option<String>,
    /// The inventory key of the fact (`memory.0.speed`), for its weight ([`meaningful_change`],
    /// [`performance_change`]).
    pub key: String,
}

impl Fact {
    /// The values of the fact: "4800 -> 6000 MT/s" when both end with the same unit, else "4800 MT/s -> 6000 kT/s".
    pub fn values(&self) -> String {
        let unit = |v: &str| {
            v.rsplit_once(' ')
                .map(|(n, u)| (n.to_owned(), u.to_owned()))
        };
        if let (Some((on, ou)), Some((nn, nu))) = (unit(&self.old), unit(&self.new))
            && ou == nu
            && on.parse::<f64>().is_ok()
            && nn.parse::<f64>().is_ok()
        {
            return format!("{on} -> {nn} {nu}");
        }
        format!("{} -> {}", self.old, self.new)
    }
}

/// The plural of a device noun for a count: "modules", "disks", "GPUs".
pub fn plural(noun: &str) -> String {
    format!("{noun}s")
}

/// One field of a change row: its name, rank in the row, and old and new values as shown (`None`: not recorded).
struct Part {
    /// The inventory key.
    key: String,
    field: String,
    /// The component and the field ([`Fact::name`]) and the device noun.
    name: String,
    noun: Option<String>,
    rank: usize,
    old: Option<String>,
    new: Option<String>,
}

/// A change event's key and old and new values (`None` for the collector's "(absent)"); `None` for another text.
fn parse_change(text: &str) -> Option<(&str, Option<&str>, Option<&str>)> {
    let (key, rest) = text.split_once(": ")?;
    if !is_inventory_key(key) {
        return None;
    }
    let (old, new) = rest.split_once(" -> ")?;
    Some((
        key,
        (old != "(absent)").then_some(old),
        (new != "(absent)").then_some(new),
    ))
}

/// The second of a time, for grouping.
fn second(t: Timestamp) -> i64 {
    t.micros().div_euclid(1_000_000)
}

/// The rows of an event list, newest second first (the input order within a second): the change events of one second are grouped by subject; annotations,
/// runs and change texts of another shape keep a row each. `text`s are escaped.
pub fn event_rows<'a>(
    events: impl IntoIterator<Item = (Timestamp, EventKind, &'a str)>,
) -> Vec<EventRow> {
    let mut rows: Vec<(EventRow, String, bool, Vec<Part>)> = Vec::new();
    for (at, kind, text) in events {
        let change = if kind == EventKind::Change {
            parse_change(text)
        } else {
            None
        };
        let Some((key, old, new)) = change else {
            let shown = event_text(kind, text);
            let row = EventRow {
                at,
                kind,
                text: shown.clone(),
                summary: shown,
                keys: Vec::new(),
                facts: Vec::new(),
            };
            rows.push((row, String::new(), false, Vec::new()));
            continue;
        };
        let (subject, field, rank, instance) = crate::ui::pages::sensors::key_subject(key);
        let (name, noun) = crate::ui::pages::sensors::key_fact_name(key);
        let part = Part {
            key: key.to_owned(),
            field,
            name,
            noun,
            rank,
            old: old.map(inventory_value),
            new: new.map(inventory_value),
        };
        let same = rows.iter_mut().find(|(r, s, _, parts)| {
            !parts.is_empty() && second(r.at) == second(at) && *s == subject
        });
        match same {
            Some((r, _, _, parts)) => {
                r.keys.push(key.to_owned());
                parts.push(part);
            }
            None => {
                let row = EventRow {
                    at,
                    kind,
                    text: String::new(),
                    summary: String::new(),
                    keys: vec![key.to_owned()],
                    facts: Vec::new(),
                };
                rows.push((row, subject, instance, vec![part]));
            }
        }
    }
    let mut out: Vec<EventRow> = rows
        .into_iter()
        .map(|(mut row, subject, instance, mut parts)| {
            if !parts.is_empty() {
                parts.sort_by_key(|p| p.rank);
                (row.text, row.summary, row.facts) = change_row(&subject, instance, &parts);
            }
            row
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(second(r.at)));
    out
}

/// The text, the summary and the facts of a change row.
fn change_row(subject: &str, instance: bool, parts: &[Part]) -> (String, String, Vec<Fact>) {
    const NOT: &str = "not recorded";
    let values = |of: fn(&Part) -> Option<&String>| {
        parts
            .iter()
            .filter_map(of)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    if instance && parts.iter().all(|p| p.old.is_none()) {
        let summary = format!("{subject} added");
        return (
            format!("{summary}: {}", values(|p| p.new.as_ref())),
            summary,
            Vec::new(),
        );
    }
    if instance && parts.iter().all(|p| p.new.is_none()) {
        let summary = format!("{subject} removed");
        return (
            format!("{summary}: {}", values(|p| p.old.as_ref())),
            summary,
            Vec::new(),
        );
    }
    let changes: Vec<String> = parts
        .iter()
        .map(|p| {
            format!(
                "{} {} -> {}",
                p.field,
                p.old.as_deref().unwrap_or(NOT),
                p.new.as_deref().unwrap_or(NOT)
            )
        })
        .collect();
    let summary = if instance {
        subject.to_owned()
    } else {
        parts
            .iter()
            .map(|p| p.field.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let facts = parts
        .iter()
        .map(|p| Fact {
            name: p.name.clone(),
            old: p.old.clone().unwrap_or_else(|| NOT.to_owned()),
            new: p.new.clone().unwrap_or_else(|| NOT.to_owned()),
            noun: p.noun.clone(),
            key: p.key.clone(),
        })
        .collect();
    (format!("{subject}: {}", changes.join("; ")), summary, facts)
}

/// Whether a changed inventory key is a change of the machine worth comparing around (LUI-10): BIOS, board, CPU
/// and microcode, X3D, memory and page file, GPUs and displays, power plan, VBS and HVCI, WSL, and the device
/// counts. Not: the agent's facts (Game Mode, BitLocker, `not_available.*`), which come and go with the agent;
/// disk and adapter instance fields, which follow the list position (an added or removed device changes the
/// count); PATH, OEM tools and read errors.
pub fn meaningful_change(key: &str) -> bool {
    let family = key.split('.').next().unwrap_or(key);
    if key.ends_with("error") {
        return false;
    }
    match family {
        "game_mode" | "bitlocker" | "not_available" | "path" | "oemtool" | "smbios" => false,
        "disk" | "net" => key.ends_with(".count"),
        _ => true,
    }
}

/// Whether a changed inventory key can change how fast the PC runs (LC-05): a [`meaningful_change`] other than the
/// number of drives or network adapters, which a USB stick, a VPN or a virtual adapter changes. Compare opens on the
/// latest such change; the other changes stay in its list.
pub fn performance_change(key: &str) -> bool {
    meaningful_change(key) && !matches!(key, "disk.count" | "net.count")
}

/// Whether a changed inventory key is an identifier only (`net.0.entity`, the adapter's GUID key): Compare names
/// devices by their names and leaves such a change out of an anchor's text (LC-05).
pub fn id_change(key: &str) -> bool {
    key.ends_with(".entity")
}

/// Whether `key` has the shape of an inventory key (`game_mode`, `memory.0.speed`): lower-case words, digits,
/// dots and underscores, starting with a letter.
fn is_inventory_key(key: &str) -> bool {
    key.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
}

/// A value of a change event: "not recorded" for the collector's `(absent)`, else [`inventory_value`].
fn change_value(value: &str) -> String {
    if value == "(absent)" {
        "not recorded".to_owned()
    } else {
        inventory_value(value)
    }
}

/// An inventory value as shown: braced GUIDs cut to their first 8 hex digits (`{65616a6e…}`; the full value stays
/// in the hover text where the page has one), and plan item ids such as " (M4a)" left out (LUI-29).
pub fn inventory_value(value: &str) -> String {
    short_guids(&strip_milestones(value))
}

/// `text` without parenthesised plan item ids (" (M4a)", " (M10)").
fn strip_milestones(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("(M") {
        let tail = &rest[at + 2..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let id = tail.bytes().take_while(u8::is_ascii_alphanumeric).count();
        if digits > 0 && tail.as_bytes().get(id) == Some(&b')') {
            out.push_str(rest[..at].trim_end_matches(' '));
            rest = &tail[id + 1..];
        } else {
            out.push_str(&rest[..at + 2]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// Whether `text` is a GUID in its 8-4-4-4-12 form.
fn is_guid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// `text` with each braced GUID cut to its first 8 hex digits and an ellipsis.
fn short_guids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        let inner = rest.get(at + 1..at + 37);
        if inner.is_some_and(is_guid) && rest.as_bytes().get(at + 37) == Some(&b'}') {
            out.push_str(&rest[..at + 9]);
            out.push_str("\u{2026}}");
            rest = &rest[at + 38..];
        } else {
            out.push_str(&rest[..=at]);
            rest = &rest[at + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// The display name of a workload code (analytics.md §4); "Workload n" for a code this build does not know.
pub fn workload_code(code: u8) -> String {
    Workload::from_code(code).map_or_else(|| format!("Workload {code}"), |w| workload(w).to_owned())
}

/// The label state of a code name (`LIMITED`).
pub fn state_by_name(code: &str) -> Option<State> {
    STATES.into_iter().find(|s| s.name() == code)
}

/// The resource kind of a code name (`CPU_ALL`).
pub fn resource_by_name(code: &str) -> Option<ResourceKind> {
    RESOURCES.into_iter().find(|r| r.name() == code)
}

/// Whether `text` is a PCI vendor and device id pair (`1002:7550`).
fn is_pci_id(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 9
        && b.get(4) == Some(&b':')
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || c.is_ascii_hexdigit())
}

/// A share or limiter name written by the collector, as the window shows it, and the code behind it for the hover
/// text: a state code (`LIMITED` → "Limited"), a resource code with its instance (`CPU_ALL` → "CPU (all cores)",
/// `DISK nvme0` → "Disk nvme0"; a GPU's PCI id goes to the hover text only, `GPU 1002:7550` → "GPU"). Any other
/// text is returned as it is, with no hover text. The caller escapes the text first. [`share_name_with`] names the
/// device from the inventory.
pub fn share_name(code: &str) -> (String, Option<String>) {
    share_name_with(code, &DeviceNames::default())
}

/// [`share_name`] with the device named from the inventory (LUI-07, LUI-30): `GPU 1002:7550` → "GPU AMD Radeon RX
/// 9070", `DISK WDC WD80EAZZ-00BKLB0` → "Disk WDC WD80EAZZ-00BKLB0 (HDD)"; a device the inventory does not name
/// keeps [`share_name`]'s text.
pub fn share_name_with(code: &str, devices: &DeviceNames) -> (String, Option<String>) {
    if let Some(s) = state_by_name(code) {
        return (state(s).to_owned(), Some(code.to_owned()));
    }
    let (head, rest) = code.split_once(' ').unwrap_or((code, ""));
    let Some(kind) = resource_by_name(head) else {
        return (code.to_owned(), None);
    };
    let name = match devices.of_share(kind, rest) {
        Some(device) => format!("{} {device}", resource(kind)),
        None if rest.is_empty() || is_pci_id(rest) => resource(kind).to_owned(),
        None => format!("{} {rest}", resource(kind)),
    };
    (name, Some(code.to_owned()))
}

/// Whether a share rounds to 0.0 % at one decimal and is left out of a share list (LUI-30).
pub fn negligible_share(share: f32) -> bool {
    share.is_nan() || f64::from(share) * 100.0 < 0.05
}

/// The Compare metric of the name the collector sends (`wall time`), if this build knows it.
pub fn compare_metric(name: &str) -> Option<Metric> {
    Metric::ALL.into_iter().find(|m| m.name() == name)
}

/// The display name of a Compare metric ("Frame rate p50").
pub fn metric(m: Metric) -> &'static str {
    match m {
        Metric::FpsP50 => "Frame rate p50",
        Metric::FpsP1 => "Frame rate p1",
        Metric::WallTime => "Wall time",
        Metric::CpuTime => "CPU time (process tree)",
        Metric::CpuTemp => "CPU temperature (Tctl)",
        Metric::GpuTemp => "GPU temperature",
        Metric::CpuPower => "CPU package power",
        Metric::Duration => "Unit length",
    }
}

/// The display name of a Compare metric name from the collector; an unknown name is shown as it is.
pub fn metric_name(name: &str) -> String {
    compare_metric(name).map_or_else(|| name.to_owned(), |m| metric(m).to_owned())
}

/// Which direction of a Compare metric is better: the collector's flag, else this build's table
/// (`Metric::better`); "Neither" for temperatures, power and lengths.
pub fn better_is(name: &str, higher_better: Option<bool>) -> &'static str {
    match higher_better.or_else(|| compare_metric(name).and_then(Metric::better)) {
        Some(true) => "Higher",
        Some(false) => "Lower",
        None => "Neither",
    }
}

/// Every label state, in code order.
pub const STATES: [State; 4] = [
    State::Idle,
    State::Limited,
    State::Unconstrained,
    State::Capped,
];

/// The one mention of the UTC offset in the top bar (UIR-42, UIR-D17): "Times in UTC+02:00" at `now`. The History
/// and Timeline range lines carry the offset too; no other time on a page repeats it.
pub fn times_in(
    profile: &crate::ui::format::FormatProfile,
    now: perfy_model::time::Timestamp,
) -> String {
    format!("Times in {}", profile.offset_label(now))
}

/// The display name of a resource kind ("CPU (all cores)" for `CPU_ALL`).
pub fn resource(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::CpuAll => "CPU (all cores)",
        ResourceKind::Cpu1T => "CPU (single thread)",
        ResourceKind::Mem => "Memory",
        ResourceKind::Commit => "Commit charge",
        ResourceKind::MemBw => "Memory bandwidth",
        ResourceKind::Gpu => "GPU",
        ResourceKind::Vram => "VRAM",
        ResourceKind::Disk => "Disk",
        ResourceKind::Net => "Network",
    }
}

/// The display name of a label state ("Capped" for `CAPPED`).
pub fn state(state: State) -> &'static str {
    match state {
        State::Idle => "Idle",
        State::Limited => "Limited",
        State::Unconstrained => "Unconstrained",
        State::Capped => "Capped",
    }
}

/// The display name of a label reason, in lower case to follow a state ("Capped (vsync)").
pub fn reason(reason: LabelReason) -> &'static str {
    match reason {
        LabelReason::DominantMax => "highest score",
        LabelReason::TieBreak => "tie broken by priority",
        LabelReason::Suppressed => "caused by another resource",
        LabelReason::CappedVsync => "vsync",
        LabelReason::CappedApp => "app limiter",
        LabelReason::VsyncQuantised => "vsync steps",
        LabelReason::VrNoFrames => "VR without frame data",
        LabelReason::LowCoverage => "few signals",
        LabelReason::CappedSpin => "a frame limiter that keeps the CPU busy",
    }
}

/// The plain display name of a workload everywhere the user sees it (DEC-129): "Gaming" for `GAME`, "Compiling" for
/// `BUILD`, "General use" for `OTHER`; the code stays in the hover text and Explain.
pub fn workload(workload: Workload) -> &'static str {
    match workload {
        Workload::Vr => "VR",
        Workload::Game => "Gaming",
        Workload::Build => "Compiling",
        Workload::Ai => "Local AI",
        Workload::Vm => "Virtual machine",
        Workload::Media => "Media",
        Workload::Other => "General use",
    }
}

/// The display name of a confidence value's class (analytics.md §9: High ≥ 0.75, Medium ≥ 0.5, else Low).
pub fn confidence(value: f64) -> &'static str {
    match perfy_analyze::label::class(value) {
        ConfidenceClass::High => "High",
        ConfidenceClass::Medium => "Medium",
        ConfidenceClass::Low => "Low",
    }
}

/// A state with the reason that qualifies it: "Capped (vsync)", "Capped (app limiter)"; other states alone.
pub fn state_with_reason(s: State, r: Option<LabelReason>) -> String {
    match (s, r) {
        (
            State::Capped,
            Some(r @ (LabelReason::CappedVsync | LabelReason::CappedApp | LabelReason::CappedSpin)),
        ) => {
            format!("{} ({})", state(s), reason(r))
        }
        _ => state(s).to_owned(),
    }
}

/// What a label state says about the limit, in the labelled style of DEC-128: "Not limited", "Not limited (idle)",
/// "Capped by vsync", "Limited by: <resource>" (`limiter` names the resource; "unknown" without one). The one place
/// the Timeline, Explain and the lists get this wording from, so that no line runs the state and the confidence
/// together ("CPU limited  confidence high").
pub fn limit_phrase(s: State, r: Option<LabelReason>, limiter: Option<&str>) -> String {
    match s {
        State::Idle => "Not limited (idle)".to_owned(),
        State::Unconstrained => "Not limited".to_owned(),
        State::Capped => match r {
            Some(
                r @ (LabelReason::CappedVsync | LabelReason::CappedApp | LabelReason::CappedSpin),
            ) => {
                format!("Capped by {}", reason(r))
            }
            _ => "Capped".to_owned(),
        },
        State::Limited => format!("Limited by: {}", limiter.unwrap_or("unknown")),
    }
}

/// A confidence after a comma, class first: "high confidence (76 %)" (`percent` is the formatted percentage).
pub fn confidence_phrase(value: f64, percent: &str) -> String {
    format!(
        "{} confidence ({percent})",
        confidence(value).to_lowercase()
    )
}

/// `limit` followed, after a comma, by the confidence phrase when there is one: "Limited by: GPU, high confidence
/// (76 %)".
pub fn with_confidence(limit: String, confidence: Option<String>) -> String {
    match confidence {
        Some(c) => format!("{limit}, {c}"),
        None => limit,
    }
}

/// The live limiter line in labelled fields (DEC-128): "Workload: Gaming   Limited by: GPU AMD Radeon RX 9070
/// High confidence", "Workload: none   Not limited (idle)".
pub fn label_line(label: &LiveLabel) -> String {
    label_line_with(label, &DeviceNames::default(), None)
}

/// The three-space gap between the fields of the live limiter line.
const FIELD_GAP: &str = "   ";

/// The hover text of the "Limited by" field name (DEC-128).
pub const LIMITED_BY_HOVER: &str =
    "The component that set the pace of this second. See Bottlenecks for its history.";

/// One field of the live limiter line: an optional field name ("Workload", "Limited by") and its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimiterField {
    pub name: Option<&'static str>,
    pub value: String,
}

/// The fields of the live limiter line (DEC-128): the workload (its plain name, "none" while idle or unknown), what
/// limits ("Limited by: GPU ...", "Not limited", "Not limited (idle)", "Capped by vsync (60 fps)") and the
/// confidence ("High confidence"; none while idle). The limiting device is named by its letter and medium
/// ("Disk D: (HDD)"), its model in the hover text. `fps` is the current frame rate, for a capped label.
pub fn limiter_fields(
    label: &LiveLabel,
    devices: &DeviceNames,
    fps: Option<f64>,
) -> Vec<LimiterField> {
    let idle = label.state == State::Idle;
    let workload = match label.workload {
        Some(w) if !idle => workload(w).to_owned(),
        _ => "none".to_owned(),
    };
    let mut fields = vec![LimiterField {
        name: Some("Workload"),
        value: workload,
    }];
    match (label.state, &label.dominant) {
        (State::Limited, Some((kind, entity))) => {
            let device = devices.entity_short(entity.as_str(), *kind);
            fields.push(LimiterField {
                name: Some("Limited by"),
                value: match device {
                    Some(d) => d,
                    None => resource(*kind).to_owned(),
                },
            });
        }
        (State::Limited, None) => fields.push(LimiterField {
            name: Some("Limited by"),
            value: "unknown".to_owned(),
        }),
        (State::Idle, _) => fields.push(LimiterField {
            name: None,
            value: "Not limited (idle)".to_owned(),
        }),
        (State::Unconstrained, _) => fields.push(LimiterField {
            name: None,
            value: "Not limited".to_owned(),
        }),
        (State::Capped, _) => {
            let by = match label.reason {
                Some(LabelReason::CappedVsync) => Some("vsync"),
                Some(LabelReason::CappedApp) => Some("app limiter"),
                Some(LabelReason::CappedSpin) => Some("a frame limiter that keeps the CPU busy"),
                _ => None,
            };
            let rate = fps.filter(|f| f.is_finite() && *f > 0.0).map(|f| {
                format!(
                    " ({})",
                    crate::ui::format::with_unit(&format!("{}", f.round()), "fps")
                )
            });
            fields.push(LimiterField {
                name: None,
                value: match by {
                    Some(by) => format!("Capped by {by}{}", rate.unwrap_or_default()),
                    None => format!("Capped{}", rate.unwrap_or_default()),
                },
            });
        }
    }
    if !idle && let Some(c) = label.confidence {
        fields.push(LimiterField {
            name: None,
            value: format!("{} confidence", confidence(c)),
        });
    }
    fields
}

/// [`label_line`] with the limiting device named from the inventory (BC-375) and the frame rate of a capped
/// label.
pub fn label_line_with(label: &LiveLabel, devices: &DeviceNames, fps: Option<f64>) -> String {
    limiter_fields(label, devices, fps)
        .iter()
        .map(|f| match f.name {
            Some(n) => format!("{n}: {}", f.value),
            None => f.value.clone(),
        })
        .collect::<Vec<_>>()
        .join(FIELD_GAP)
}

/// The text of a live label older than [`crate::ui::app::LABEL_STALE_US`], "label stale (5 s)", with a no-break
/// space before the unit (BC-225); `None` while the label is current. The one stale-label rule of the top bar and
/// Now's limiter line (LA-26): the label's age alone.
pub fn stale_label(label: &LiveLabel) -> Option<String> {
    (label.age_us > crate::ui::app::LABEL_STALE_US).then(|| {
        format!(
            "label stale ({})",
            crate::ui::format::with_unit(&(label.age_us / 1_000_000).to_string(), "s")
        )
    })
}

/// The hover text of the live limiter line: the classifier's codes and values behind each part.
pub fn label_hover(label: &LiveLabel) -> String {
    label_hover_with(label, &DeviceNames::default())
}

/// [`label_hover`] with the full name of the limiting device (its model) from the inventory.
pub fn label_hover_with(label: &LiveLabel, devices: &DeviceNames) -> String {
    let mut lines = vec![format!(
        "State: {} ({})",
        state(label.state),
        label.state.name()
    )];
    if let Some(r) = label.reason {
        lines.push(format!("Reason: {} ({})", reason(r), r.name()));
    }
    if let Some((kind, entity)) = &label.dominant {
        lines.push(format!(
            "Dominant resource: {} ({}, {})",
            resource(*kind),
            kind.name(),
            entity.as_str()
        ));
        if let Some(device) = devices.entity(entity.as_str()) {
            lines.push(format!("Device: {device}"));
        }
    }
    if let Some(w) = label.workload {
        lines.push(format!("Workload: {} ({})", workload(w), w.name()));
    }
    if let Some(c) = label.confidence {
        lines.push(format!("Confidence: {} ({c:.2})", confidence(c)));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::identity::EntityKey;

    /// A display name in sentence case: a capital first letter, and no code in capitals with underscores.
    fn sentence_case(name: &str) -> bool {
        name.chars().next().is_some_and(char::is_uppercase) && !name.contains('_')
    }

    #[test]
    fn every_resource_kind_state_and_workload_has_a_display_name() {
        for (_, kind) in crate::ui::model::ROLE_METRICS {
            let name = resource(kind);
            assert!(sentence_case(name), "{name}");
        }
        assert_eq!(resource(ResourceKind::CpuAll), "CPU (all cores)");
        assert_eq!(resource(ResourceKind::Cpu1T), "CPU (single thread)");
        assert_eq!(resource(ResourceKind::MemBw), "Memory bandwidth");
        let states = (1..=u8::MAX).filter_map(State::from_code).count();
        assert_eq!(states, STATES.len(), "every state code is listed");
        for s in STATES {
            assert!(sentence_case(state(s)) && state(s) != s.name(), "{s:?}");
        }
        for w in Workload::all() {
            assert!(sentence_case(workload(*w)), "{w:?}");
        }
        for r in (1..=u8::MAX).filter_map(LabelReason::from_code) {
            assert!(!reason(r).is_empty() && !reason(r).contains('_'), "{r:?}");
        }
    }

    #[test]
    fn every_advice_and_compare_code_has_a_sentence_case_name() {
        let states: Vec<ItemState> = (1..=u8::MAX).filter_map(ItemState::from_code).collect();
        assert_eq!(states.len(), ADVICE_ORDER.len(), "every state is ordered");
        for s in states {
            assert!(ADVICE_ORDER.contains(&s), "{s:?}");
            assert!(sentence_case(advice_state(s)), "{s:?}");
        }
        for s in (1..=u8::MAX).filter_map(ItemSeverity::from_code) {
            assert!(sentence_case(severity(s)), "{s:?}");
        }
        for c in (1..=u8::MAX).filter_map(ItemConfidence::from_code) {
            assert!(sentence_case(item_confidence(c)), "{c:?}");
        }
        for c in (1..=u8::MAX).filter_map(ItemCost::from_code) {
            assert!(!cost(c).is_empty() && !cost(c).contains('_'), "{c:?}");
        }
        for k in (1..=u8::MAX).filter_map(EventKind::from_code) {
            assert!(sentence_case(event_kind(k)), "{k:?}");
        }
        for m in Metric::ALL {
            assert!(sentence_case(metric(m)), "{m:?}");
            assert_eq!(compare_metric(m.name()), Some(m));
        }
        let codes: Vec<u8> = RESOURCES.iter().map(|r| *r as u8).collect();
        assert_eq!(codes, (1..=9).collect::<Vec<u8>>(), "codes 1 to 9 in order");
        for r in RESOURCES {
            assert_eq!(resource_by_name(r.name()), Some(r));
        }
        assert_eq!(workload_code(2), "Gaming");
        assert_eq!(workload_code(200), "Workload 200");
        // DEC-129: plain names, never the codes.
        let names: Vec<&str> = Workload::all().iter().map(|w| workload(*w)).collect();
        assert_eq!(
            names,
            [
                "VR",
                "Gaming",
                "Compiling",
                "Local AI",
                "Virtual machine",
                "Media",
                "General use"
            ]
        );
    }

    /// UIF-43, UIF-22: codes and PCI ids in share and limiter names become display names; the code stays in the
    /// hover text.
    #[test]
    fn share_names_hide_codes_and_pci_ids() {
        assert_eq!(
            share_name("LIMITED"),
            ("Limited".to_owned(), Some("LIMITED".to_owned()))
        );
        assert_eq!(share_name("CPU_ALL").0, "CPU (all cores)");
        assert_eq!(
            share_name("GPU 1002:7550"),
            ("GPU".to_owned(), Some("GPU 1002:7550".to_owned()))
        );
        assert_eq!(share_name("DISK nvme0").0, "Disk nvme0");
        assert_eq!(
            share_name("something else"),
            ("something else".to_owned(), None)
        );
        assert!(!is_pci_id("1002:755"));
        assert!(negligible_share(0.0004) && negligible_share(f32::NAN));
        assert!(!negligible_share(0.0005));
        assert!(!is_pci_id("10g2:7550"));
    }

    /// LUI-07, LUI-30: with the inventory, a share names its GPU or disk; the code stays in the hover text.
    #[test]
    fn share_names_name_the_device_from_the_inventory() {
        let devices = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
            ("disk.0.model", "WDC WD80EAZZ-00BKLB0"),
            ("disk.0.class", "hdd"),
        ]);
        assert_eq!(
            share_name_with("GPU 1002:7550", &devices),
            (
                "GPU AMD Radeon RX 9070".to_owned(),
                Some("GPU 1002:7550".to_owned())
            )
        );
        assert_eq!(
            share_name_with("VRAM 1002:7550", &devices).0,
            "VRAM AMD Radeon RX 9070"
        );
        assert_eq!(
            share_name_with("DISK WDC WD80EAZZ-00BKLB0", &devices).0,
            "Disk WDC WD80EAZZ-00BKLB0 (HDD)"
        );
        assert_eq!(share_name_with("GPU 10DE:2684", &devices).0, "GPU");
        assert_eq!(share_name_with("LIMITED", &devices).0, "Limited");
    }

    /// H3-07 (BC-1055, BC-1091): the number of events a cap left out is read from the service's note, whatever the
    /// other lines say; a number that does not start a line, a note without a number and a hostile count are not
    /// read as one.
    /// LD-05 (BC-1091): the relabel's progress comes from the service's labels line only while it says the relabel
    /// runs (a copy of the words `relabel_tests` pins); a finished relabel, a line of kept older labels, another
    /// line or an absurd share give none.
    #[test]
    fn the_relabel_progress_comes_from_the_labels_line_while_it_runs() {
        let running = "labels: 70 % of the labelled seconds of the last 30 days follow the current rules (version \
                       6); Perfy relabels the others from the stored measurements, newest first";
        let other = "labels over the last 30 days: 75600 labelled active seconds on 6 days, 20 sessions, 9 episodes";
        assert_eq!(relabel_progress([other, running]), Some(70));
        assert_eq!(
            relabel_progress([format!("  {running}\n").as_str()]),
            Some(70)
        );
        let kept = "labels: 98 % of the labelled seconds of the last 30 days follow the current rules (version 6); \
                    1800 s keep the labels of an older version (their measurements are gone)";
        assert_eq!(relabel_progress([other, kept]), None);
        assert_eq!(relabel_progress([other]), None);
        assert_eq!(relabel_progress(std::iter::empty()), None);
        for hostile in [
            "labels: 170 % of the labelled seconds of the last 30 days follow the current rules (version 6); Perfy \
             relabels the others from the stored measurements, newest first",
            "labels: % of the labelled seconds of the last 30 days; Perfy relabels the others from the stored \
             measurements",
            "labels: 99999999999 % of the labelled seconds of the last 30 days; Perfy relabels the others from the \
             stored measurements",
        ] {
            assert_eq!(relabel_progress([hostile]), None, "{hostile}");
        }
        assert_eq!(
            relabel_notice(70),
            "Perfy is updating older data to the current rules: 70\u{a0}% done; advice may change when it ends"
        );
    }

    #[test]
    fn the_events_left_out_come_from_the_services_note() {
        // The note as `advice_wire::capped_events_note` writes it (its test pins this text).
        let note = "44 more change(s), note(s) and run mark(s) of the range are not listed (at most 256 are: \
                    setting and device changes first, then the newest runs, notes and other changes)";
        let other = "212 inventory change events since 2026-09-14T12:00:00Z";
        assert_eq!(events_left_out([other, note]), 44);
        assert_eq!(events_left_out([other]), 0);
        assert_eq!(events_left_out(std::iter::empty()), 0);
        assert_eq!(
            events_left_out([
                "more change(s), note(s) and run mark(s) of the range are not listed",
                " 5 more change(s), note(s) and run mark(s) of the range are not listed",
                "5 more events are not listed",
            ]),
            0
        );
        let huge = format!(
            "{} more change(s), note(s) and run mark(s) of the range are not listed",
            u64::MAX
        );
        assert_eq!(events_left_out([huge.as_str(), note]), u64::MAX);
        assert_eq!(
            events_left_out([
                "99999999999999999999999 more change(s), note(s) and run mark(s) of the range are not listed"
            ]),
            0
        );
        let p = crate::ui::format::FormatProfile::user_custom();
        assert_eq!(events_left_out_text(&p, 0), None);
        let text = events_left_out_text(&p, 1234).expect("a line");
        assert!(
            text.starts_with(&format!(
                "{} more are not listed: setting and device changes come first",
                p.number(1234.0, 0)
            )),
            "{text}"
        );
    }

    /// UIR-D17: the top bar's offset follows the daylight-saving rule of the moment.
    #[test]
    fn the_top_bar_names_the_offset_of_the_moment() {
        let p = crate::ui::format::FormatProfile::user_custom();
        let summer = perfy_model::time::Timestamp::from_secs(1_791_115_200);
        let winter = perfy_model::time::Timestamp::from_secs(1_791_115_200 + 60 * 86_400);
        assert_eq!(times_in(&p, summer), "Times in UTC+02:00");
        assert_eq!(times_in(&p, winter), "Times in UTC+01:00");
    }

    #[test]
    fn compare_metrics_have_names_and_directions() {
        assert_eq!(metric_name("wall time"), "Wall time");
        assert_eq!(metric_name("new metric"), "new metric");
        assert_eq!(better_is("wall time", None), "Lower");
        assert_eq!(better_is("frame rate p1", None), "Higher");
        assert_eq!(better_is("GPU temperature", None), "Neither");
        // The collector's flag wins over the table.
        assert_eq!(better_is("wall time", Some(true)), "Higher");
    }

    fn label(state: State) -> LiveLabel {
        LiveLabel {
            state,
            dominant: None,
            workload: Some(Workload::Game),
            confidence: Some(0.8),
            reason: None,
            age_us: 0,
        }
    }

    /// BC-262: a change event names its inventory key in words; runs and annotations keep their text.
    #[test]
    fn change_events_name_their_inventory_key() {
        assert_eq!(
            event_text(
                EventKind::Change,
                "memory.0.configured_speed: 4800 MT/s -> 6000 MT/s"
            ),
            "Memory module 1 configured speed: 4800 MT/s -> 6000 MT/s"
        );
        assert_eq!(
            event_text(EventKind::Change, "bios.version: 1.A50 -> 1.A30"),
            "BIOS version: 1.A50 -> 1.A30"
        );
        let run = "cargo build -r: wall 93.5 s, CPU 2400.0 s, exit code 0";
        assert_eq!(event_text(EventKind::Run, run), run);
        assert_eq!(
            event_text(EventKind::Annotation, "a.b.c: note"),
            "a.b.c: note"
        );
    }

    /// LUI-29 (BC-262): keys without a dot, BitLocker volumes, X3D and network adapter keys are named in words,
    /// adapters numbered from 1 as disks are; "(absent)" reads "not recorded", GUIDs are cut and plan item ids
    /// left out.
    #[test]
    fn change_events_name_every_key_family_the_collector_writes() {
        let e = |t: &str| event_text(EventKind::Change, t);
        assert_eq!(
            e("game_mode: on -> (absent)"),
            "Game Mode: on -> not recorded"
        );
        assert_eq!(e("bitlocker.c: on -> off"), "BitLocker C:: on -> off");
        assert_eq!(
            e("x3d.service: running -> stopped"),
            "X3D service (amd3dvcacheSvc): running -> stopped"
        );
        assert_eq!(
            e("net.0.alias: Wi-Fi 3 -> Wi-Fi"),
            "Network adapter 1 alias: Wi-Fi 3 -> Wi-Fi"
        );
        assert_eq!(
            e("net.1.entity: net/{90d4b67a-7e60-48e3-81de-72c9b142a576} -> (absent)"),
            "Network adapter 2 entity: net/{90d4b67a\u{2026}} -> not recorded"
        );
        assert_eq!(
            // Built at run time: no literal of the window names a milestone (BC-156).
            e(&format!(
                "not_available.bitlocker: shell property System.Volume.BitLockerProtection, read by the agent (M{}a)",
                4
            )),
            "BitLocker (read by the Perfy agent): shell property System.Volume.BitLockerProtection, read by the agent"
        );
        assert_eq!(e("gpu.error: access denied"), "GPU error: access denied");
        assert_eq!(e("net.count: 5 -> 2"), "Network adapters: 5 -> 2");
        assert_eq!(
            inventory_value("{not-a-guid} (Mx) (M)"),
            "{not-a-guid} (Mx) (M)"
        );
    }

    fn rows(list: &[(i64, EventKind, &str)]) -> Vec<EventRow> {
        event_rows(
            list.iter()
                .map(|(at, k, t)| (Timestamp::from_micros(*at), *k, *t)),
        )
    }

    /// LUI-09, LUI-46: the changes of one second are grouped by device or component, a device whose fields all
    /// appear is "added", and the rows come newest first.
    #[test]
    fn change_events_of_one_second_are_grouped_by_subject_newest_first() {
        let c = EventKind::Change;
        let t = 1_000_000_000_000;
        let list = rows(&[
            (t, c, "disk.1.class: nvme -> hdd"),
            (
                t,
                c,
                "disk.1.model: WD_BLACK SN850X 4000GB -> WDC WD80EAZZ-00BKLB0",
            ),
            (t + 200_000, c, "disk.2.class: (absent) -> nvme"),
            (
                t + 200_000,
                c,
                "disk.2.model: (absent) -> WD_BLACK SN850X 4000GB",
            ),
            (t + 300_000, c, "disk.count: 2 -> 3"),
            (t + 5_000_000, c, "game_mode: on -> (absent)"),
            (t + 5_000_000, c, "bitlocker.c: on -> (absent)"),
            (
                t - 1,
                EventKind::Run,
                "build: wall 1.0 s, CPU 1.0 s, exit code 0",
            ),
        ]);
        let texts: Vec<&str> = list.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "OS: Game Mode on -> not recorded; BitLocker C: on -> not recorded",
                "Disk 2: model WD_BLACK SN850X 4000GB -> WDC WD80EAZZ-00BKLB0; class nvme -> hdd",
                "Disk 3 added: WD_BLACK SN850X 4000GB, nvme",
                "Storage: Disks 2 -> 3",
                "build: wall 1.0 s, CPU 1.0 s, exit code 0",
            ]
        );
        assert_eq!(list[0].summary, "Game Mode, BitLocker C:");
        assert_eq!(list[2].summary, "Disk 3 added");
        assert_eq!(list[0].keys, ["game_mode", "bitlocker.c"]);
    }

    /// LUI-10: agent facts, positional instance fields and errors are no anchor; machine changes and counts are.
    #[test]
    fn meaningful_changes_leave_out_agent_facts_and_list_positions() {
        for key in [
            "bios.version",
            "cpu.microcode",
            "memory.0.configured_speed",
            "power.plan",
            "x3d.service",
            "gpu.count",
            "disk.count",
            "net.count",
        ] {
            assert!(meaningful_change(key), "{key}");
        }
        for key in [
            "game_mode",
            "bitlocker.c",
            "not_available.game_mode",
            "disk.1.model",
            "net.0.alias",
            "net.1.entity",
            "path.001.dir",
            "x3d.error",
        ] {
            assert!(!meaningful_change(key), "{key}");
        }
    }

    /// LC-05: a device count alone (a USB stick, a VPN adapter) is a change of the machine, not one that can affect
    /// performance; an adapter's GUID key is an identifier.
    #[test]
    fn performance_changes_leave_out_device_counts_and_ids_are_named() {
        for key in [
            "bios.version",
            "x3d.service",
            "memory.0.speed",
            "power.plan",
            "gpu.count",
        ] {
            assert!(performance_change(key), "{key}");
        }
        for key in ["disk.count", "net.count", "net.0.alias", "game_mode"] {
            assert!(!performance_change(key), "{key}");
        }
        assert!(id_change("net.1.entity"));
        assert!(!id_change("net.1.alias"));
    }

    #[test]
    fn the_limiter_line_names_workload_resource_and_confidence() {
        let mut limited = label(State::Limited);
        limited.dominant = Some((
            ResourceKind::CpuAll,
            EntityKey::parse("cpu/pkg0").expect("entity key"),
        ));
        assert_eq!(
            label_line(&limited),
            "Workload: Gaming   Limited by: CPU (all cores)   High confidence"
        );
        let mut capped = label(State::Capped);
        capped.reason = Some(LabelReason::CappedVsync);
        capped.confidence = Some(0.6);
        assert_eq!(
            label_line(&capped),
            "Workload: Gaming   Capped by vsync   Medium confidence"
        );
        assert_eq!(
            label_line_with(&capped, &DeviceNames::default(), Some(143.6)),
            "Workload: Gaming   Capped by vsync (144\u{a0}fps)   Medium confidence"
        );
        assert_eq!(
            label_line(&label(State::Idle)),
            "Workload: none   Not limited (idle)"
        );
        assert_eq!(
            label_line(&label(State::Unconstrained)),
            "Workload: Gaming   Not limited   High confidence"
        );
        let hover = label_hover(&capped);
        assert!(
            hover.contains("CAPPED") && hover.contains("CAPPED_VSYNC"),
            "{hover}"
        );
    }
}
