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
use std::collections::{BTreeMap, BTreeSet};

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
        // T5-10: the name of its group, one name for one state on the page.
        ItemState::InsufficientEvidence => "Not enough data",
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

/// A cost class as the Advice page and the report write it everywhere (T5-12: the row, the details line and the
/// report's state line said "Free", "cost free" and "(cost free)"): "free", "low cost", "medium cost", "high cost";
/// the row capitalises it.
pub fn cost_phrase(c: ItemCost) -> &'static str {
    match c {
        ItemCost::Free => "free",
        ItemCost::Low => "low cost",
        ItemCost::Medium => "medium cost",
        ItemCost::High => "high cost",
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
        EventKind::RecordingChange => "Recording",
        EventKind::RetentionChange => "History size",
    }
}

/// The label and text of an event line on the Advice page (T5-28): an annotation is a "Note" or a "Change note" (the
/// service sends "note: <text>" and "change: <text>"; a "change" annotation is a note about a change, not a Change
/// event), and a run reads "took" and "CPU time" for the service's "wall" and "CPU" ("cargo build: took 93.5 s, CPU
/// time 2400.0 s, exit code 0"). The service's text is kept on the wire, where Compare reads its run labels from
/// ": wall ". Other events: [`event_kind`] and the text as given.
pub fn event_line(kind: EventKind, text: &str) -> (&'static str, String) {
    match kind {
        EventKind::Annotation => match text
            .strip_prefix("note: ")
            .map(|t| ("Note", t))
            .or_else(|| text.strip_prefix("change: ").map(|t| ("Change note", t)))
        {
            Some((label, rest)) => (label, rest.to_owned()),
            None => (event_kind(kind), text.to_owned()),
        },
        EventKind::Run => {
            let shown = text.rsplit_once(": wall ").map_or_else(
                || text.to_owned(),
                |(label, rest)| {
                    format!(
                        "{label}: took {}",
                        rest.replacen(", CPU ", ", CPU time ", 1)
                    )
                },
            );
            (event_kind(kind), shown)
        }
        _ => (event_kind(kind), text.to_owned()),
    }
}

/// The text of an event as shown: a change event names its inventory key in words and writes its values as a
/// change ("memory.0.configured_speed: 4800 MT/s -> 6000 MT/s" reads "Memory module 1 configured speed: 4800 MT/s
/// -> 6000 MT/s", BC-262; "game_mode: on -> (absent)" reads "Game Mode: on -> not recorded"); other texts are
/// unchanged. An identifier's values are not shown ([`ID_CHANGED`], BC-2999). `text` is already escaped.
pub fn event_text(kind: EventKind, text: &str) -> String {
    let Some((key, rest)) = text.split_once(": ") else {
        return text.to_owned();
    };
    if kind != EventKind::Change || !is_inventory_key(key) {
        return text.to_owned();
    }
    if id_change(key) {
        let (subject, _, _, _) = crate::ui::pages::sensors::key_subject(key);
        return format!("{subject}: {ID_CHANGED}");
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

/// The number of stored event rows that the service's read of the range refused (a payload that does not decode, too
/// long, no blob), read from its note among `lines` (the Advice reply's inputs, the Timeline reply's notes); 0 without
/// such a note (item 554, BC-3329). The note's wording is `perfy_wire::advice::refused_events_note`, which the
/// collector writes and this reads back. Those rows are in no list, so a list or an absence drawn from the events is
/// not complete (H3-07).
pub fn events_not_read<'a>(lines: impl IntoIterator<Item = &'a str>) -> u64 {
    lines
        .into_iter()
        .map(perfy_wire::advice::refused_events_in_note)
        .fold(0, u64::saturating_add)
}

/// "1 event row" or "12 event rows", the rows that [`events_not_read`] counts.
pub fn event_rows_text(p: &crate::ui::format::FormatProfile, rows: u64) -> String {
    format!(
        "{} event {}",
        p.number(rows as f64, 0),
        if rows == 1 { "row" } else { "rows" }
    )
}

/// Where the page shows the service's note on the event rows it could not read, which gives the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotReadReason {
    /// Advice: under "Details", then "Inputs read", both collapsed.
    AdviceInputs,
    /// A page that shows the reply's notes at its top (Sessions & events).
    NotesAbove,
}

/// The line under a change list that the service could not read all rows of: "2 event rows could not be read, so
/// they are not listed: open Details, then Inputs read, to see why", its end naming where `reason` is shown. `None`
/// when it read them all.
pub fn events_not_read_text(
    p: &crate::ui::format::FormatProfile,
    rows: u64,
    reason: NotReadReason,
) -> Option<String> {
    let why = match reason {
        NotReadReason::AdviceInputs => "open Details, then Inputs read, to see why",
        NotReadReason::NotesAbove => "the note at the top of the page says why",
    };
    (rows > 0).then(|| {
        format!(
            "{} could not be read, so {} not listed: {why}",
            event_rows_text(p, rows),
            if rows == 1 { "it is" } else { "they are" }
        )
    })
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
/// first, then the newest runs, annotations and other changes" (T5-28: the name the list's filter gives them).
/// `None` when none were left out.
pub fn events_left_out_text(p: &crate::ui::format::FormatProfile, left_out: u64) -> Option<String> {
    (left_out > 0).then(|| {
        format!(
            "{} more are not listed: setting and device changes come first, then the newest runs, annotations and \
             other changes",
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

/// The plural of a device noun for a count: "modules", "disks", "GPUs", "entries", "batteries" (item 447: it
/// wrote "entrys"); a "y" after a vowel stays ("displays").
pub fn plural(noun: &str) -> String {
    match noun.strip_suffix('y') {
        Some(stem) if !stem.ends_with(['a', 'e', 'i', 'o', 'u']) && !stem.is_empty() => {
            format!("{stem}ies")
        }
        _ => format!("{noun}s"),
    }
}

/// `n` and the singular or plural phrase: "1 run", "3 runs" (item 447: "1 runs", "1 days", "1 more events").
pub fn counted(n: impl Into<u64>, one: &str, many: &str) -> String {
    let n: u64 = n.into();
    format!("{n} {}", if n == 1 { one } else { many })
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
/// runs and change texts of another shape keep a row each. `text`s are escaped. A device whose identity field changed
/// in the second is named by identity and paired across indexes ([`identity_rows`], 85b).
pub fn event_rows<'a>(
    events: impl IntoIterator<Item = (Timestamp, EventKind, &'a str)>,
) -> Vec<EventRow> {
    let events: Vec<(Timestamp, EventKind, &str)> = events.into_iter().collect();
    let (consumed, identity) = identity_rows(&events);
    let mut by_position: BTreeMap<usize, Vec<EventRow>> = BTreeMap::new();
    for (pos, row) in identity {
        by_position.entry(pos).or_default().push(row);
    }
    let mut rows: Vec<(EventRow, String, bool, Vec<Part>)> = Vec::new();
    for (pos, (at, kind, text)) in events.iter().copied().enumerate() {
        // The identity rows stand where their first event stood; the events they replace have no row of their own.
        for row in by_position.remove(&pos).unwrap_or_default() {
            rows.push((row, String::new(), false, Vec::new()));
        }
        if consumed.contains(&pos) {
            continue;
        }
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

/// The field that names a device of an instance family whose index follows the list position (85b, BC-04): the
/// GPU's PCI device id, a disk's model, a display's monitor id, a memory module's slot locator, a PATH entry's
/// folder. A GPU's name is no identity: a driver install or update renames the adapter at its PCI id (N4-UI-01), so
/// a second without a device event keeps its rows per index. Memory slots are positional by design, and a network
/// adapter's identity is an interface GUID that is no name: their rows stay per index.
fn identity_field(prefix: &str) -> Option<&'static str> {
    match prefix {
        "gpu" => Some("device"),
        "disk" => Some("model"),
        "display" => Some("monitor"),
        "memory" => Some("locator"),
        "path" => Some("dir"),
        _ => None,
    }
}

/// One change event of an instance family, parsed.
struct InstanceEvent<'a> {
    /// Its position in the input.
    pos: usize,
    at: Timestamp,
    key: &'a str,
    n: u32,
    field: &'a str,
    old: Option<&'a str>,
    new: Option<&'a str>,
}

/// The rows of the devices whose identity field changed within one second (85b, BC-04: the inventory numbers the
/// devices of a kind by list position, so a device removed or added shifts the others): the old and new identities
/// are paired by value in index order; one without a partner is "<Family> <id> removed: <old values>" or "added:
/// <new values>"; a pair at two indexes is a move, with a row only for a field whose old value (at the old index) and
/// new value (at the new index) are both in the events and differ. An old and a new identity without a partner at one
/// index are a change of that index, not a removal and an addition (N4-UI-01: a disk model or a slot label that a
/// driver or BIOS update rewrites), and keep that index's rows per index. Returns the positions of the events these
/// rows replace and the rows with the position of their first event. Indexes whose identity field has no event keep
/// their rows per index; so does everything when an identity value is missing (the wire's cap of events).
fn identity_rows(
    events: &[(Timestamp, EventKind, &str)],
) -> (BTreeSet<usize>, Vec<(usize, EventRow)>) {
    let mut groups: BTreeMap<(i64, &'static str), (&'static str, Vec<InstanceEvent<'_>>)> =
        BTreeMap::new();
    for (pos, (at, kind, text)) in events.iter().enumerate() {
        if *kind != EventKind::Change {
            continue;
        }
        let Some((key, old, new)) = parse_change(text) else {
            continue;
        };
        let Some((prefix, label, n, field)) = crate::ui::pages::sensors::key_instance(key) else {
            continue;
        };
        if identity_field(prefix).is_none() {
            continue;
        }
        groups
            .entry((second(*at), prefix))
            .or_insert_with(|| (label, Vec::new()))
            .1
            .push(InstanceEvent {
                pos,
                at: *at,
                key,
                n,
                field,
                old,
                new,
            });
    }
    let mut consumed = BTreeSet::new();
    let mut rows = Vec::new();
    for ((_, prefix), (label, group)) in &groups {
        let Some(id) = identity_field(prefix)
            .filter(|f| group.iter().any(|e| e.field == *f && e.old != e.new))
        else {
            continue;
        };
        let changed: Vec<&InstanceEvent<'_>> = group
            .iter()
            .filter(|e| e.field == id && e.old != e.new)
            .collect();
        let mut handled: BTreeSet<u32> = changed.iter().map(|e| e.n).collect();
        let old_id: BTreeMap<u32, &str> = changed
            .iter()
            .filter_map(|e| Some((e.n, e.old.filter(|v| !v.trim().is_empty())?)))
            .collect();
        let new_id: BTreeMap<u32, &str> = changed
            .iter()
            .filter_map(|e| Some((e.n, e.new.filter(|v| !v.trim().is_empty())?)))
            .collect();
        let value = |n: u32, field: &str, old: bool| {
            group
                .iter()
                .find(|e| e.n == n && e.field == field)
                .and_then(|e| if old { e.old } else { e.new })
        };
        let mut used: BTreeSet<u32> = BTreeSet::new();
        let mut pairs: Vec<(u32, u32, &str)> = Vec::new();
        let mut removed: Vec<(u32, &str)> = Vec::new();
        for (&n, &v) in &old_id {
            match new_id.iter().find(|(m, w)| !used.contains(*m) && **w == v) {
                Some((&m, _)) => {
                    used.insert(m);
                    pairs.push((n, m, v));
                }
                None => removed.push((n, v)),
            }
        }
        let mut added: Vec<(u32, &str)> = new_id
            .iter()
            .filter(|(m, _)| !used.contains(*m))
            .map(|(m, v)| (*m, *v))
            .collect();
        // N4-UI-01: an identity that changed at one index without a partner on either side, both values read, is a
        // change of that index (a disk model or a slot label rewritten in place), not a device removed and another
        // added: the index's events keep their rows per index.
        let in_place: BTreeSet<u32> = removed
            .iter()
            .filter(|(n, _)| added.iter().any(|(m, _)| m == n))
            .map(|(n, _)| *n)
            .collect();
        removed.retain(|(n, _)| !in_place.contains(n));
        added.retain(|(m, _)| !in_place.contains(m));
        handled.retain(|n| !in_place.contains(n));
        let of_handled: Vec<&InstanceEvent<'_>> =
            group.iter().filter(|e| handled.contains(&e.n)).collect();
        let Some(first) = of_handled.iter().map(|e| e.pos).min() else {
            continue;
        };
        let at = of_handled
            .first()
            .map_or(Timestamp::from_micros(0), |e| e.at);
        // The other fields of instance `n`, old or new, in their row order.
        let values = |n: u32, old: bool| -> (Vec<String>, Vec<String>) {
            let mut fields: Vec<(usize, &InstanceEvent<'_>)> = group
                .iter()
                .filter(|e| e.n == n && e.field != id)
                .map(|e| (crate::ui::pages::sensors::key_subject(e.key).2, e))
                .collect();
            fields.sort_by_key(|(rank, _)| *rank);
            // Item 449 (review 447, A): each value with its field's name, "; " between them, as values hold
            // commas ("refresh rates 60.00, 59.95 Hz; range 30-75 Hz").
            let shown = fields
                .iter()
                .filter_map(|(_, e)| {
                    let v = if old { e.old } else { e.new }?;
                    Some(format!(
                        "{} {}",
                        crate::ui::pages::sensors::field_name(e.field),
                        inventory_value(v)
                    ))
                })
                .collect();
            // The identity key first: a row's weight (`meaningful_change`) reads its keys.
            let keys = changed
                .iter()
                .copied()
                .filter(|e| e.n == n)
                .take(1)
                .chain(fields.iter().map(|(_, e)| *e))
                .map(|e| e.key.to_owned())
                .collect();
            (shown, keys)
        };
        let mut group_rows: Vec<EventRow> = Vec::new();
        let device = |v: &str| format!("{label} {}", inventory_value(v));
        for (n, v) in &removed {
            let (shown, keys) = values(*n, true);
            let summary = format!("{} removed", device(v));
            group_rows.push(EventRow {
                at,
                kind: EventKind::Change,
                text: if shown.is_empty() {
                    summary.clone()
                } else {
                    format!("{summary}: {}", shown.join("; "))
                },
                summary,
                keys,
                facts: Vec::new(),
            });
        }
        for (m, v) in &added {
            let (shown, keys) = values(*m, false);
            let summary = format!("{} added", device(v));
            group_rows.push(EventRow {
                at,
                kind: EventKind::Change,
                text: if shown.is_empty() {
                    summary.clone()
                } else {
                    format!("{summary}: {}", shown.join("; "))
                },
                summary,
                keys,
                facts: Vec::new(),
            });
        }
        for (n, m, v) in &pairs {
            let mut parts: Vec<Part> = Vec::new();
            for e in group.iter().filter(|e| e.n == *m && e.field != id) {
                let (Some(old), Some(new)) = (value(*n, e.field, true), e.new) else {
                    continue;
                };
                if old == new {
                    continue;
                }
                let (_, field, rank, _) = crate::ui::pages::sensors::key_subject(e.key);
                let (name, noun) = crate::ui::pages::sensors::key_fact_name(e.key);
                parts.push(Part {
                    key: e.key.to_owned(),
                    field,
                    name,
                    noun,
                    rank,
                    old: Some(inventory_value(old)),
                    new: Some(inventory_value(new)),
                });
            }
            if parts.is_empty() {
                continue;
            }
            parts.sort_by_key(|p| p.rank);
            let (text, summary, facts) = change_row(&device(v), true, &parts);
            group_rows.push(EventRow {
                at,
                kind: EventKind::Change,
                text,
                summary,
                keys: parts.iter().map(|p| p.key.clone()).collect(),
                facts,
            });
        }
        consumed.extend(of_handled.iter().map(|e| e.pos));
        rows.extend(group_rows.into_iter().map(|r| (first, r)));
    }
    (consumed, rows)
}

/// The words a change row gives the change of an identifier (an adapter's interface GUID, `net.N.entity`), whose
/// values are no names and are not shown (item 302, BC-2999).
pub const ID_CHANGED: &str = "identifier changed";

/// The text, the summary and the facts of a change row. The values of an identifier ([`id_change`]) are left out of
/// the text, which says [`ID_CHANGED`] after the other fields' changes (BC-2999): adapters stay per index, so an
/// alias and a GUID changed together are another interface at that index, not a renamed one. The facts keep the
/// values for Compare, which leaves them out too (LC-05).
fn change_row(subject: &str, instance: bool, parts: &[Part]) -> (String, String, Vec<Fact>) {
    const NOT: &str = "not recorded";
    let shown: Vec<&Part> = parts.iter().filter(|p| !id_change(&p.key)).collect();
    // Item 449 (review 447, A): a device added or removed names each value ("kind integrated; Resizable BAR off").
    let values = |of: fn(&Part) -> Option<&String>| {
        shown
            .iter()
            .copied()
            .filter_map(|p| Some(format!("{} {}", p.field, of(p)?)))
            .collect::<Vec<_>>()
            .join("; ")
    };
    let with = |summary: &str, values: String| {
        if values.is_empty() {
            summary.to_owned()
        } else {
            format!("{summary}: {values}")
        }
    };
    if instance && parts.iter().all(|p| p.old.is_none()) {
        let summary = format!("{subject} added");
        return (
            with(&summary, values(|p| p.new.as_ref())),
            summary,
            Vec::new(),
        );
    }
    if instance && parts.iter().all(|p| p.new.is_none()) {
        let summary = format!("{subject} removed");
        return (
            with(&summary, values(|p| p.old.as_ref())),
            summary,
            Vec::new(),
        );
    }
    let mut changes: Vec<String> = shown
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
    if parts.iter().any(|p| id_change(&p.key)) {
        changes.push(ID_CHANGED.to_owned());
    }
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
/// counts. Not: the agent's facts (Game Mode, the Xbox Game Bar, BitLocker, `not_available.*`), which come and go
/// with the agent;
/// disk and adapter instance fields, which follow the list position (an added or removed device changes the
/// count); PATH, OEM tools and read errors.
pub fn meaningful_change(key: &str) -> bool {
    let family = key.split('.').next().unwrap_or(key);
    if key.ends_with("error") {
        return false;
    }
    match family {
        "game_mode" | "game_bar" | "bitlocker" | "not_available" | "path" | "oemtool"
        | "smbios" => false,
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

/// The words that stand for the value of an identifier key ([`id_change`]) wherever the window writes the key
/// (DEC-218): "(interface identifier)" for an adapter's `net.N.entity`, "(identifier)" for any other; `None` for a
/// key whose value may be shown.
pub fn identifier_value(key: &str) -> Option<&'static str> {
    if !id_change(key) {
        return None;
    }
    let family = key.strip_prefix("gone.").unwrap_or(key);
    Some(if family.starts_with("net.") {
        "(interface identifier)"
    } else {
        "(identifier)"
    })
}

/// The words that stand for a GUID inside an inventory value ([`inventory_value`], DEC-218).
pub const GUID_VALUE: &str = "(identifier)";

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

/// An inventory value as shown, in a row, its hover text and a change row: each braced GUID written as
/// [`GUID_VALUE`], none of its digits (DEC-218: even the first 8 hex digits of an interface GUID are a stable token
/// of the machine; they read `{65616a6e…}` before), and plan item ids such as " (M4a)" left out (LUI-29).
pub fn inventory_value(value: &str) -> String {
    without_guids(&strip_milestones(value))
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

/// `text` with each braced GUID, braces included, written as [`GUID_VALUE`].
fn without_guids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        let inner = rest.get(at + 1..at + 37);
        if inner.is_some_and(is_guid) && rest.as_bytes().get(at + 37) == Some(&b'}') {
            out.push_str(&rest[..at]);
            out.push_str(GUID_VALUE);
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
/// `DISK nvme0` → "Disk nvme0", `NET Wi-Fi` → "Network Wi-Fi"; a GPU's PCI id goes to the hover text only, `GPU
/// 1002:7550` → "GPU", and the GUID digits of an adapter nowhere, `NET {90d4b67a...}` → "Network" with the code
/// "NET", BC-2999, DEC-218). Any other text is returned as it is, with no hover text. The caller escapes the text
/// first. [`share_name_with`] names the device from the inventory.
pub fn share_name(code: &str) -> (String, Option<String>) {
    share_name_with(code, &DeviceNames::default())
}

/// [`share_name`] with the device named from the inventory (LUI-07, LUI-30): `GPU 1002:7550` → "GPU AMD Radeon RX
/// 9070", `DISK WDC WD80EAZZ-00BKLB0` → "Disk WDC WD80EAZZ-00BKLB0 (HDD)", `NET {65616a6e...}` → "Network Wi-Fi"
/// (item 302); a device the inventory does not name keeps [`share_name`]'s text. A network code whose instance is in
/// braces, the collector's first 8 hex digits of the adapter's GUID or any other braced text
/// ([`crate::ui::device_names::net_code_identifier`]), never shows the instance, in the name or in the code (DEC-218):
/// an adapter without an alias reads "Network adapter 2" by its place among the catalogue's adapters
/// (`DeviceNames::adapter_number_by_code`, BC-3041), else "Network", code "NET". The adapter's kind that Compare and
/// Advice send stays ("NET wired" → "Network wired"; item 302).
pub fn share_name_with(code: &str, devices: &DeviceNames) -> (String, Option<String>) {
    if let Some(s) = state_by_name(code) {
        return (state(s).to_owned(), Some(code.to_owned()));
    }
    let (head, rest) = code.split_once(' ').unwrap_or((code, ""));
    let Some(kind) = resource_by_name(head) else {
        return (code.to_owned(), None);
    };
    let identifier =
        || kind == ResourceKind::Net && crate::ui::device_names::net_code_identifier(rest);
    let name = match devices.of_share(kind, rest) {
        Some(device) => format!("{} {device}", resource(kind)),
        // BC-3041: an adapter without an alias by its place among the catalogue's adapters, as Measurements and the
        // lanes number it.
        None if identifier() => devices.adapter_number_by_code(rest).map_or_else(
            || resource(kind).to_owned(),
            |n| format!("Network adapter {n}"),
        ),
        None if rest.is_empty() || is_pci_id(rest) => resource(kind).to_owned(),
        None => format!("{} {rest}", resource(kind)),
    };
    (name, Some(shown_code(code)))
}

/// A classifier code as the window writes it in a hover text (DEC-218): a network code whose instance is in braces
/// (`NET {65616a6e...}`, [`crate::ui::device_names::net_code_identifier`]) is "NET" alone; any other code as it is
/// ("GPU 1002:7550", "NET Wi-Fi", "DISK WDC WD80EAZZ-00BKLB0", "CPU_ALL").
pub fn shown_code(code: &str) -> String {
    match code.split_once(' ') {
        Some(("NET", rest)) if crate::ui::device_names::net_code_identifier(rest) => {
            "NET".to_owned()
        }
        _ => code.to_owned(),
    }
}

/// Whether a share rounds to 0.0 % at one decimal and is left out of a share list (LUI-30).
pub fn negligible_share(share: f32) -> bool {
    share.is_nan() || f64::from(share) * 100.0 < 0.05
}

/// The Compare metric of the name the collector sends (`wall time`), if this build knows it.
pub fn compare_metric(name: &str) -> Option<Metric> {
    Metric::ALL.into_iter().find(|m| m.name() == name)
}

/// The display name of a Compare metric ("Frame rate, median").
pub fn metric(m: Metric) -> &'static str {
    match m {
        // Item 447: the words of Sessions, Bottlenecks and Advice, not "p50" and "p1".
        Metric::FpsP50 => "Frame rate, median",
        Metric::FpsP1 => "Frame rate, 1 % low",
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

/// The hover text of the top bar's "Times in UTC+01:00" (LE-29, decision U27 C): the label names the
/// offset of today, and each time on the pages uses the offset of its own date.
pub const TIMES_IN_HOVER: &str = "Times are local. Each time uses the UTC offset of its own date: a time from \
                                  before or after a daylight-saving change uses that date's offset, not today's.";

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

/// The display name of a label state ("Capped" for `CAPPED`). LE-22 (decision U27 A): `UNCONSTRAINED`
/// is "Not limited" everywhere, as the top bar, Now and Bottlenecks already wrote it (DEC-128).
pub fn state(state: State) -> &'static str {
    match state {
        State::Idle => "Idle",
        State::Limited => "Limited",
        State::Unconstrained => "Not limited",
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
        Workload::Render => "Rendering",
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
/// High confidence", "No workload   Not limited (idle)".
pub fn label_line(label: &LiveLabel) -> String {
    label_line_with(label, &DeviceNames::default(), None)
}

/// The three-space gap between the fields of the live limiter line.
const FIELD_GAP: &str = "   ";

/// The hover text of the "Limited by" field name (DEC-128).
pub const LIMITED_BY_HOVER: &str =
    "The component that set the pace of this second. See Bottlenecks for its history.";

/// One field of the live limiter line: an optional field name ("Workload", "Limited by") and its value; an
/// `optional` field (the confidence) is left out where the line does not fit its room (LV-04).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimiterField {
    pub name: Option<&'static str>,
    pub value: String,
    pub optional: bool,
}

/// The fields of the live limiter line (DEC-128): the workload (its plain name; "No workload" without a field name
/// while idle or unknown, item 458 (b), as Bottlenecks says it; it read "Workload: none"), what
/// limits ("Limited by: GPU ...", "Not limited", "Not limited (idle)", "Capped by vsync (60 fps)") and the
/// confidence ("High confidence"; none while idle). The limiting device is named by its letter and medium
/// ("Disk D: (HDD)"), its model in the hover text. `fps` is the current frame rate, for a capped label.
pub fn limiter_fields(
    label: &LiveLabel,
    devices: &DeviceNames,
    fps: Option<f64>,
) -> Vec<LimiterField> {
    let idle = label.state == State::Idle;
    let field = |name: Option<&'static str>, value: String| LimiterField {
        name,
        value,
        optional: false,
    };
    let mut fields = vec![match label.workload {
        Some(w) if !idle => field(Some("Workload"), workload(w).to_owned()),
        _ => field(None, "No workload".to_owned()),
    }];
    match (label.state, &label.dominant) {
        (State::Limited, Some((kind, entity))) => {
            let device = devices.entity_short(entity.as_str(), *kind);
            fields.push(field(
                Some("Limited by"),
                match device {
                    Some(d) => d,
                    None => resource(*kind).to_owned(),
                },
            ));
        }
        (State::Limited, None) => fields.push(field(Some("Limited by"), "unknown".to_owned())),
        (State::Idle, _) => fields.push(field(None, "Not limited (idle)".to_owned())),
        (State::Unconstrained, _) => fields.push(field(None, "Not limited".to_owned())),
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
            fields.push(field(
                None,
                match by {
                    Some(by) => format!("Capped by {by}{}", rate.unwrap_or_default()),
                    None => format!("Capped{}", rate.unwrap_or_default()),
                },
            ));
        }
    }
    if !idle && let Some(c) = label.confidence {
        fields.push(LimiterField {
            name: None,
            value: format!("{} confidence", confidence(c)),
            optional: true,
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

/// The text of a live label older than [`crate::ui::app::LABEL_STALE_US`], "label stale (6 s)", with a no-break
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

/// [`label_hover`] with the full name of the limiting device (its model) from the inventory. The device is never
/// named by its entity key, which holds a drive's serial number (BC-2999).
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
            "Dominant resource: {} ({})",
            resource(*kind),
            kind.name()
        ));
        if let Some(device) = devices.resource_device(*kind, entity.as_str()) {
            lines.push(format!("Device: {device}"));
        }
    }
    if let Some(w) = label.workload {
        lines.push(format!("Workload: {} ({})", workload(w), w.name()));
    }
    if let Some(c) = label.confidence {
        // Item 447: a percentage, as every other confidence reads (it wrote "High (0.76)").
        lines.push(format!(
            "Confidence: {} ({:.0}\u{a0}%)",
            confidence(c),
            c * 100.0
        ));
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

    /// Item 447: the plural of a family noun and a count of one ("2 entrys", "1 runs" before).
    #[test]
    fn plurals_and_counts_of_one_read_right() {
        let plurals: Vec<String> = ["entry", "battery", "display", "disk", "GPU", "PATH entry"]
            .into_iter()
            .map(plural)
            .collect();
        assert_eq!(
            plurals,
            [
                "entries",
                "batteries",
                "displays",
                "disks",
                "GPUs",
                "PATH entries"
            ]
        );
        assert_eq!(counted(1u32, "run", "runs"), "1 run");
        assert_eq!(counted(0u32, "run", "runs"), "0 runs");
        assert_eq!(counted(3u64, "day", "days"), "3 days");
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
            assert!(
                !cost_phrase(c).is_empty() && !cost_phrase(c).contains('_'),
                "{c:?}"
            );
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
                "Rendering",
                "Local AI",
                "Virtual machine",
                "Media",
                "General use"
            ]
        );
    }

    /// LE-22 (U27 A): one name for the unconstrained state, "Not limited", in the state shares of Advice, the
    /// reports and Compare as on the top bar and Bottlenecks (Advice read "Unconstrained 6.1 %").
    #[test]
    fn the_unconstrained_state_is_not_limited_everywhere() {
        assert_eq!(state(State::Unconstrained), "Not limited");
        assert_eq!(share_name("UNCONSTRAINED").0, "Not limited");
        let label = LiveLabel {
            state: State::Unconstrained,
            dominant: None,
            workload: None,
            confidence: None,
            reason: None,
            age_us: 0,
        };
        assert!(
            label_line_with(&label, &DeviceNames::default(), None).contains("Not limited"),
            "{}",
            label_line_with(&label, &DeviceNames::default(), None)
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

    /// BC-2999 (item 302): a network code names its adapter by its alias, found by the first 8 hex digits of its
    /// interface GUID that the collector writes (`NET {65616a6e...}`), an adapter the snapshot no longer lists by its
    /// last-known alias; an adapter the inventory does not name and digits two adapters share read "Network"; they
    /// read "Network {65616a6e...}". DEC-218 (BC-3040): the digits are in the code of the hover text no more ("NET"),
    /// and an instance of another braced shape is no name either ("NET {6561...}" read "Network {6561...}").
    #[test]
    fn network_codes_name_the_adapter_never_its_guid() {
        let devices = DeviceNames::from_items([
            ("net.0.entity", "net/{65616a6e-0000-0000-0000-000000000000}"),
            ("net.0.alias", "Wi-Fi"),
            ("net.1.entity", "net/{12345678-0000-0000-0000-000000000001}"),
            ("net.1.alias", "Ethernet"),
            ("net.2.entity", "net/{12345678-0000-0000-0000-000000000002}"),
            ("net.2.alias", "Ethernet 2"),
            (
                "gone.net.0.entity",
                "net/{0000000a-0000-0000-0000-000000000000}",
            ),
            ("gone.net.0.alias", "USB Ethernet"),
        ]);
        assert_eq!(
            share_name_with("NET {65616a6e...}", &devices),
            ("Network Wi-Fi".to_owned(), Some("NET".to_owned()))
        );
        assert_eq!(
            share_name_with("NET {65616A6E...}", &devices).0,
            "Network Wi-Fi"
        );
        assert_eq!(
            share_name_with("NET {0000000a...}", &devices).0,
            "Network USB Ethernet"
        );
        for code in [
            "NET {12345678...}",
            "NET {ffffffff...}",
            "NET",
            "NET {6561...}",
            "NET {65616a6e}",
            "NET {65616a6e",
        ] {
            assert_eq!(
                share_name_with(code, &devices),
                ("Network".to_owned(), Some("NET".to_owned())),
                "{code}"
            );
        }
        assert_eq!(
            share_name("NET {65616a6e...}"),
            ("Network".to_owned(), Some("NET".to_owned()))
        );
    }

    /// BC-3041 (item 307): a network code of an adapter without an alias reads its place among the catalogue's
    /// adapters, the number Measurements gives it, in every run, episode, session and share text; it read "Network",
    /// one word for every adapter without an alias. Without a catalogue, or for digits the catalogue does not hold
    /// once, it stays "Network".
    #[test]
    fn network_codes_number_an_adapter_without_an_alias() {
        let (wifi, unnamed) = (
            "net/{65616a6e-0000-0000-0000-000000000000}",
            "net/{9b8c7d6e-0000-0000-0000-000000000000}",
        );
        let items = [("net.0.entity", wifi), ("net.0.alias", "Wi-Fi")];
        let devices =
            DeviceNames::from_items(items).with_adapters(vec![unnamed.to_owned(), wifi.to_owned()]);
        assert_eq!(
            share_name_with("NET {9b8c7d6e...}", &devices),
            ("Network adapter 1".to_owned(), Some("NET".to_owned()))
        );
        assert_eq!(
            share_name_with("NET {65616a6e...}", &devices).0,
            "Network Wi-Fi"
        );
        for code in ["NET {00000000...}", "NET {9b8c...}", "NET"] {
            assert_eq!(share_name_with(code, &devices).0, "Network", "{code}");
        }
        assert_eq!(
            share_name_with("NET {9b8c7d6e...}", &DeviceNames::from_items(items)).0,
            "Network"
        );
    }

    /// DEC-218 (BC-3040): the code a hover text shows keeps no part of an interface identifier; any other code is
    /// written as the collector sent it.
    #[test]
    fn shown_codes_hold_no_interface_identifier() {
        for (code, shown) in [
            ("NET {65616a6e...}", "NET"),
            ("NET {65616A6E-1111-2222-3333-444455556666}", "NET"),
            ("NET  {6561", "NET"),
            ("NET Wi-Fi", "NET Wi-Fi"),
            ("NET wired", "NET wired"),
            ("NET", "NET"),
            ("GPU 1002:7550", "GPU 1002:7550"),
            ("DISK WDC WD80EAZZ-00BKLB0", "DISK WDC WD80EAZZ-00BKLB0"),
            ("CPU_ALL", "CPU_ALL"),
            ("LIMITED", "LIMITED"),
        ] {
            assert_eq!(shown_code(code), shown, "{code}");
        }
    }

    /// DEC-218 (BC-3040): an identifier key keeps its key and reads its value in words; a braced GUID inside any
    /// inventory value reads "(identifier)", none of its digits (it read `{65616a6e…}`).
    #[test]
    fn inventory_identifiers_are_written_in_words() {
        assert_eq!(
            identifier_value("net.3.entity"),
            Some("(interface identifier)")
        );
        assert_eq!(
            identifier_value("gone.net.0.entity"),
            Some("(interface identifier)")
        );
        assert_eq!(identifier_value("other.0.entity"), Some("(identifier)"));
        for shown in [
            "net.0.alias",
            "gpu.0.device",
            "disk.1.model",
            "power.plan_guid",
        ] {
            assert_eq!(identifier_value(shown), None, "{shown}");
        }
        assert_eq!(
            inventory_value("net/{65616A6E-1111-2222-3333-444455556666}"),
            "net/(identifier)"
        );
        assert_eq!(
            inventory_value(
                "a {65616a6e-1111-2222-3333-444455556666}, b {00000000-0000-0000-0000-000000000001}"
            ),
            "a (identifier), b (identifier)"
        );
        // Not a braced GUID: kept.
        for kept in [
            "{65616a6e}",
            "{65616a6e-1111-2222-3333-44445555666}",
            "{",
            "\u{e9}{x",
        ] {
            assert_eq!(inventory_value(kept), kept);
        }
    }

    /// Item 302: Compare and Advice name a network limiter by its adapter's kind, `NET Wi-Fi` or `NET
    /// wired` (`perfy_collector::workload_cmd::Names::resource`), with no GUID digits; the code keeps its words
    /// whatever the inventory names, as before item 302. The first fix of BC-2999 read them "Network", which lost
    /// the kind on Compare, Advice and in `perfy report`.
    #[test]
    fn network_kind_codes_keep_their_words() {
        let named = DeviceNames::from_items([
            ("net.0.entity", "net/{65616a6e-0000-0000-0000-000000000000}"),
            ("net.0.alias", "Ethernet 2"),
        ]);
        for devices in [DeviceNames::default(), named] {
            assert_eq!(
                share_name_with("NET Wi-Fi", &devices),
                ("Network Wi-Fi".to_owned(), Some("NET Wi-Fi".to_owned()))
            );
            assert_eq!(share_name_with("NET wired", &devices).0, "Network wired");
        }
    }

    /// BC-2999 (item 302): the live limiter line's hover text names the limiting resource by its code and its device,
    /// never by its entity key; it read "Dominant resource: Disk (DISK, disk/<model>/<serial>)".
    #[test]
    fn the_limiter_hover_never_shows_an_entity_key() {
        let mut limited = label(State::Limited);
        let drive = perfy_model::identity::EntityKey::disk("CBM Flash Disk", "S3R1AL-T35T-0001")
            .expect("key");
        limited.dominant = Some((ResourceKind::Disk, drive));
        let listed =
            DeviceNames::from_items([("disk.0.model", "CBM Flash Disk"), ("disk.0.volumes", "F:")]);
        for (devices, device) in [
            (DeviceNames::default(), "Device: CBM Flash Disk"),
            (listed, "Device: F: CBM Flash Disk"),
        ] {
            let hover = label_hover_with(&limited, &devices);
            assert!(hover.contains("Dominant resource: Disk (DISK)"), "{hover}");
            assert!(hover.contains(device), "{hover}");
            for part in ["S3R1AL", "%20", "disk/"] {
                assert!(!hover.contains(part), "{hover}");
            }
        }
        assert!(!label_hover(&limited).contains("disk/"));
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
                    1800 s keep the labels of an older version (their measurements are gone or unreadable)";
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

    /// Item 554: the rows the service refused come from its note, written with the wire crate's builder; the other
    /// notes of the events count none.
    #[test]
    fn the_events_not_read_come_from_the_services_note() {
        let p = crate::ui::format::FormatProfile::user_custom();
        let note = perfy_wire::advice::refused_events_note(4, Some("truncated data"));
        let other = "1 disk-full event row(s) from before the range could not be read: a disk-full episode may be missing";
        let cap = "44 more change(s), note(s) and run mark(s) of the range are not listed (at most 256 are: ...)";
        assert_eq!(events_not_read([other, cap, note.as_str()]), 4);
        assert_eq!(
            events_not_read([note.as_str(), note.as_str()]),
            8,
            "the notes of the Timeline reply add up"
        );
        assert_eq!(events_not_read([other, cap]), 0);
        assert_eq!(events_not_read(std::iter::empty()), 0);
        assert_eq!(
            events_not_read_text(&p, 0, NotReadReason::AdviceInputs),
            None
        );
        assert_eq!(
            events_not_read_text(&p, 1, NotReadReason::AdviceInputs).as_deref(),
            Some(
                "1 event row could not be read, so it is not listed: open Details, then Inputs read, to see why"
            )
        );
        assert_eq!(
            events_not_read_text(&p, 3, NotReadReason::NotesAbove).as_deref(),
            Some(
                "3 event rows could not be read, so they are not listed: the note at the top of the page says why"
            )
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

    /// T5-28: an annotation line carries one label, a "Note" or a "Change note", and a run says how long it took
    /// and its CPU time; a text of another shape keeps the kind's name.
    #[test]
    fn an_event_line_has_one_label_and_plain_words() {
        assert_eq!(
            event_line(EventKind::Annotation, "note: fans cleaned"),
            ("Note", "fans cleaned".to_owned())
        );
        assert_eq!(
            event_line(EventKind::Annotation, "change: new cooler"),
            ("Change note", "new cooler".to_owned())
        );
        assert_eq!(
            event_line(EventKind::Annotation, "other"),
            ("Annotation", "other".to_owned())
        );
        assert_eq!(
            event_line(
                EventKind::Run,
                "a: b: wall 93.5 s, CPU 2400.0 s, exit code 0"
            ),
            (
                "Run",
                "a: b: took 93.5 s, CPU time 2400.0 s, exit code 0".to_owned()
            )
        );
        assert_eq!(
            event_line(
                EventKind::Run,
                "build: wall 1.0 s, CPU not measured, exit code 1"
            )
            .1,
            "build: took 1.0 s, CPU time not measured, exit code 1"
        );
        assert_eq!(
            event_line(EventKind::Run, "odd text"),
            ("Run", "odd text".to_owned())
        );
        assert_eq!(
            event_line(EventKind::Change, "Disk 2: model A -> B"),
            ("Change", "Disk 2: model A -> B".to_owned())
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
            "Network adapter in inventory slot 1 alias: Wi-Fi 3 -> Wi-Fi"
        );
        // BC-2999 (item 302): an adapter's identifier is no name; it read "Network adapter 2 entity: net/{90d4b67a…} ->
        // not recorded".
        assert_eq!(
            e("net.1.entity: net/{90d4b67a-7e60-48e3-81de-72c9b142a576} -> (absent)"),
            "Network adapter in inventory slot 2: identifier changed"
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

    /// BC-2999 (item 302): the change rows of a network adapter leave the values of its identifier out, its alias
    /// naming it, and say that the identifier changed, alone or after the other changes: an alias and a GUID changed
    /// at one index are another interface there, which a rename alone is not. They read "Network adapter 3: alias
    /// Wi-Fi -> Wi-Fi 4; entity net/{90d4b67a…} -> net/{6ac814cb…}", and the first fix left the identifier's change
    /// out of a row with another change ("Network adapter 3: alias Wi-Fi -> Wi-Fi 4", as a rename). The row keeps the
    /// key, which Compare leaves out (LC-05). BC-3041 (review m2): the row names the inventory slot ("Network adapter in
    /// inventory slot 3"), not "Network adapter 3", which every other page gives the catalogue's third adapter.
    #[test]
    fn adapter_rows_never_show_an_interface_guid() {
        let c = EventKind::Change;
        let t = 1_000_000_000_000;
        let list = rows(&[
            (t, c, "net.2.alias: Wi-Fi -> Wi-Fi 4"),
            (
                t,
                c,
                "net.2.entity: net/{90d4b67a-7e60-48e3-81de-72c9b142a576} -> net/{6ac814cb-0000-0000-0000-000000000003}",
            ),
            (t, c, "net.4.alias: (absent) -> Ethernet"),
            (
                t,
                c,
                "net.4.entity: (absent) -> net/{00000000-0000-0000-0000-000000000004}",
            ),
            (
                t,
                c,
                "net.5.entity: net/{00000000-0000-0000-0000-000000000005} -> net/{00000000-0000-0000-0000-000000000006}",
            ),
            (
                t,
                c,
                "net.6.entity: net/{00000000-0000-0000-0000-000000000007} -> (absent)",
            ),
            (t, c, "net.7.alias: Ethernet -> Ethernet 2"),
        ]);
        let texts: Vec<&str> = list.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Network adapter in inventory slot 3: alias Wi-Fi -> Wi-Fi 4; identifier changed",
                "Network adapter in inventory slot 5 added: alias Ethernet",
                "Network adapter in inventory slot 6: identifier changed",
                "Network adapter in inventory slot 7 removed",
                "Network adapter in inventory slot 8: alias Ethernet -> Ethernet 2"
            ]
        );
        assert!(list[0].keys.iter().any(|k| k == "net.2.entity"));
        for r in &list {
            assert!(!r.text.contains('{') && !r.summary.contains('{'), "{r:?}");
        }
    }

    /// LUI-09, LUI-46: the changes of one second are grouped by device or component, a device whose fields all
    /// appear is "added", and the rows come newest first. 85b (BC-04): a disk added before another shifts its index;
    /// the rows name the new disk by its model ("added") and the moved one has no row (nothing of it changed), where
    /// they read "Disk 2: model WD_BLACK SN850X 4000GB -> WDC WD80EAZZ-00BKLB0; class nvme -> hdd" and "Disk 3 added".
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
                "Disk WDC WD80EAZZ-00BKLB0 added: class hdd",
                "Storage: Disks 2 -> 3",
                "build: wall 1.0 s, CPU 1.0 s, exit code 0",
            ]
        );
        assert_eq!(list[0].summary, "Game Mode, BitLocker C:");
        assert_eq!(list[1].summary, "Disk WDC WD80EAZZ-00BKLB0 added");
        assert_eq!(list[0].keys, ["game_mode", "bitlocker.c"]);
    }

    /// The inventory changes of 2026-10-16: the integrated GPU turned off, so the discrete GPU moved from
    /// index 1 to index 0 (#85).
    fn igpu_off(t: i64) -> Vec<(i64, EventKind, &'static str)> {
        let c = EventKind::Change;
        vec![
            (t, c, "gpu.0.device: 1002:13C0 -> 1002:7550"),
            (t, c, "gpu.0.kind: integrated -> discrete"),
            (
                t,
                c,
                "gpu.0.name: AMD Radeon(TM) Graphics -> AMD Radeon RX 9070",
            ),
            (t, c, "gpu.0.resizable_bar: off -> on"),
            (t, c, "gpu.1.device: 1002:7550 -> (absent)"),
            (t, c, "gpu.1.kind: discrete -> (absent)"),
            (t, c, "gpu.1.name: AMD Radeon RX 9070 -> (absent)"),
            (t, c, "gpu.1.resizable_bar: on -> (absent)"),
            (t, c, "gpu.count: 2 -> 1"),
        ]
    }

    /// 85b (BC-04): a device removed shifts the others' indexes; the rows name devices by identity: the integrated GPU
    /// is "removed", the discrete GPU that moved from index 1 to 0 has no row (nothing of it changed), and the count
    /// row stays. Before, the rows read "GPU 1: device 1002:13C0 -> 1002:7550; ..." and "GPU 2 removed".
    #[test]
    fn a_device_that_moves_is_named_by_identity_and_only_its_real_changes_are_rows() {
        let list = rows(&igpu_off(1_000_000_000_000));
        let texts: Vec<&str> = list.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "GPU 1002:13C0 removed: name AMD Radeon(TM) Graphics; kind integrated; Resizable BAR off",
                "GPU: GPUs 2 -> 1",
            ]
        );
        assert_eq!(list[0].summary, "GPU 1002:13C0 removed");
        assert!(list[0].keys.contains(&"gpu.0.device".to_owned()));
        // Moved and changed: the discrete GPU at index 0 now, its Resizable BAR turned off.
        let c = EventKind::Change;
        let t = 2_000_000_000_000;
        let mut events = igpu_off(t);
        events[3] = (t, c, "gpu.0.resizable_bar: off -> off");
        let list = rows(&events);
        let texts: Vec<&str> = list.iter().map(|r| r.text.as_str()).collect();
        assert!(
            texts.contains(&"GPU 1002:7550: Resizable BAR on -> off"),
            "{texts:?}"
        );
        // A field that changes at a stable index keeps its row by index.
        let list = rows(&[(t, c, "gpu.0.resizable_bar: on -> off")]);
        assert_eq!(list[0].text, "GPU 1: Resizable BAR on -> off");
    }

    /// 85b: two disks of one model are paired in index order; a removed one is named by its model.
    #[test]
    fn two_devices_of_one_model_pair_in_index_order() {
        let c = EventKind::Change;
        let t = 3_000_000_000_000;
        let list = rows(&[
            (t, c, "disk.1.model: Twin HDD -> WD_BLACK SN850X 4000GB"),
            (t, c, "disk.1.class: hdd -> nvme"),
            (t, c, "disk.2.model: WD_BLACK SN850X 4000GB -> (absent)"),
            (t, c, "disk.2.class: nvme -> (absent)"),
            (t, c, "disk.count: 3 -> 2"),
        ]);
        let texts: Vec<&str> = list.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            ["Disk Twin HDD removed: class hdd", "Storage: Disks 3 -> 2"]
        );
    }

    /// N4-UI-01 (BC-04): a GPU renamed at an unchanged PCI id (a driver update) is one GPU whose name changed, a row by
    /// index; since 85b its name was its identity in a second without a `device` event, and the rows read "GPU AMD
    /// Radeon RX 9070 removed" and "GPU AMD Radeon RX 9070 Gaming added" (review probe P1).
    #[test]
    fn a_gpu_renamed_at_its_pci_id_is_one_change_of_its_name() {
        let list = rows(&[(
            5_000_000_000_000,
            EventKind::Change,
            "gpu.0.name: AMD Radeon RX 9070 -> AMD Radeon RX 9070 Gaming",
        )]);
        let texts: Vec<&str> = list.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            ["GPU 1: name AMD Radeon RX 9070 -> AMD Radeon RX 9070 Gaming"]
        );
    }

    /// N4-UI-01 (BC-04): the vendor driver installed over Microsoft Basic Display Adapter renames the adapter at its
    /// PCI id and gives its kind and memory: one row of that GPU; since 85b the rows read "GPU Microsoft Basic Display
    /// Adapter removed: integrated, 0 B" and "GPU AMD Radeon RX 9070 added: discrete, 15 GiB" (review probe P1).
    #[test]
    fn a_driver_install_at_a_gpu_s_pci_id_is_one_change_of_that_gpu() {
        let c = EventKind::Change;
        let t = 5_000_000_000_000;
        let list = rows(&[
            (t, c, "gpu.0.kind: integrated -> discrete"),
            (
                t,
                c,
                "gpu.0.name: Microsoft Basic Display Adapter -> AMD Radeon RX 9070",
            ),
            (t, c, "gpu.0.vram: 0 B -> 15 GiB"),
        ]);
        let texts: Vec<&str> = list.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "GPU 1: name Microsoft Basic Display Adapter -> AMD Radeon RX 9070; kind integrated -> \
                 discrete; VRAM 0 B -> 15 GiB"
            ]
        );
    }

    /// N4-UI-01 (BC-04): an identity rewritten at one index without a partner on either side (a disk's model after a
    /// driver update, a module's slot label after a BIOS update) is a change of that index, not a device removed and
    /// another added; a disk that left at another index of the same second is still named removed.
    #[test]
    fn an_identity_rewritten_at_one_index_is_a_change_of_that_index() {
        let c = EventKind::Change;
        let t = 6_000_000_000_000;
        let list = rows(&[
            (
                t,
                c,
                "disk.0.model: Samsung SSD 990 PRO 2TB -> Samsung SSD 990 PRO with Heatsink 2TB",
            ),
            (t, c, "disk.1.model: WDC WD80EAZZ-00BKLB0 -> (absent)"),
            (t, c, "disk.1.class: hdd -> (absent)"),
            (t, c, "disk.count: 2 -> 1"),
            (t, c, "memory.1.locator: DIMM_A2 -> A2"),
        ]);
        let texts: Vec<&str> = list.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Disk 1: model Samsung SSD 990 PRO 2TB -> Samsung SSD 990 PRO with Heatsink 2TB",
                "Disk WDC WD80EAZZ-00BKLB0 removed: class hdd",
                "Storage: Disks 2 -> 1",
                "Memory module 2: slot DIMM_A2 -> A2",
            ]
        );
    }

    /// 85b, AGENTS.md section 15: garbage lines (an identity equal before and after, missing values, an index that is
    /// not a number, repeated lines) give rows without a panic, and the same rows whatever their order in the second.
    #[test]
    fn garbage_change_lines_give_rows_in_any_order() {
        let c = EventKind::Change;
        let t = 4_000_000_000_000;
        let mut lines = vec![
            (t, c, "gpu.0.device: 1002:7550 -> 1002:7550"),
            (t, c, "gpu.x.device: a -> b"),
            (t, c, "gpu.1.device: (absent) -> (absent)"),
            (t, c, "gpu.2.device: 10DE:2684 -> (absent)"),
            (t, c, "gpu.2.device: 10DE:2684 -> (absent)"),
            (t, c, "gpu.3.device: (absent) -> 10DE:2684"),
            (t, c, "gpu.3.name: (absent) -> NVIDIA GeForce RTX 4090"),
            (t, c, "disk.0.model: -> X"),
            (t, c, "display.9.monitor: ABC 1234 -> "),
        ];
        let texts = |l: &[(i64, EventKind, &str)]| {
            let mut t: Vec<String> = rows(l).into_iter().map(|r| r.text).collect();
            t.sort();
            t
        };
        let forward = texts(&lines);
        assert!(!forward.is_empty());
        lines.reverse();
        assert_eq!(texts(&lines), forward);
        // The device that moved from index 2 to 3 has no change: no row; nothing names it by index.
        assert!(
            !forward
                .iter()
                .any(|t| t.starts_with("GPU 3") || t.starts_with("GPU 4")),
            "{forward:?}"
        );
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
            "game_bar",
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
            "No workload   Not limited (idle)"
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
