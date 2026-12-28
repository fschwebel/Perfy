//! The advice and Compare replies of the UI pipe (v2, M7b; docs/design/ipc.md §6.3): structured, bounded
//! documents that the collector fills from `perfy_analyze` and the client renders (the Advice page, Compare,
//! `perfy report`). The collector cuts every text to its cap at a character boundary and every list to its cap
//! (with a last line saying how many were left out), so that a reply filled to every cap fits in a 16 MiB frame.
//!
//! Texts are the analysis' own words plus inventory values, image names, labels and annotations, all external
//! input: clients escape them before printing (`perfy_model::sanitize`) and never build links from them.

use crate::codec::{
    DecodeError, EncodeError, Reader, Wire, Writer, decode_text, encode_text, wire_enum,
    wire_struct,
};
use perfy_model::time::Timestamp;

/// Longest text of an advice document, bytes.
pub const MAX_LINE: usize = 1024;
/// Items of the day-0 list.
pub const MAX_DAY0_ITEMS: usize = 48;
/// Workload sections (one per workload).
pub const MAX_WORKLOADS: usize = 8;
/// Items of one workload section.
pub const MAX_WORKLOAD_ITEMS: usize = 12;
/// Cross-workload items.
pub const MAX_CROSS_ITEMS: usize = 16;
/// Evidence lines of one item.
pub const MAX_EVIDENCE: usize = 16;
/// Missing-input lines of one item.
pub const MAX_MISSING: usize = 12;
/// Free-fix actions of one item.
pub const MAX_ACTIONS: usize = 8;
/// Sources of one item.
pub const MAX_SOURCES: usize = 6;
/// Notes of one item.
pub const MAX_NOTES: usize = 8;
/// Items that come first.
pub const MAX_AFTER: usize = 6;
/// Lines naming the inputs read.
pub const MAX_INPUTS: usize = 16;
/// Classifier versions.
pub const MAX_VERSIONS: usize = 16;
/// State shares of a workload.
pub const MAX_STATES: usize = 4;
/// Limiter shares of a workload or a comparison.
pub const MAX_LIMITERS: usize = 32;
/// Change events and marks listed with the advice.
pub const MAX_EVENTS: usize = 256;
/// Metrics of a comparison.
pub const MAX_METRICS: usize = 16;
/// Warnings and not-checked lines of a comparison.
pub const MAX_WARNINGS: usize = 16;

/// A text of at most [`MAX_LINE`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Line(pub String);

impl Line {
    /// `text` cut at a character boundary to at most [`MAX_LINE`] bytes (the last character replaced by `…`
    /// when cut).
    pub fn cut(text: &str) -> Line {
        if text.len() <= MAX_LINE {
            return Line(text.to_owned());
        }
        let budget = MAX_LINE.saturating_sub('…'.len_utf8());
        let mut end = 0;
        for (i, c) in text.char_indices() {
            let next = i.saturating_add(c.len_utf8());
            if next > budget {
                break;
            }
            end = next;
        }
        let mut out = text.get(..end).unwrap_or_default().to_owned();
        out.push('…');
        Line(out)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Wire for Line {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, &self.0, "advice text", MAX_LINE)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        decode_text(r, "advice text", MAX_LINE).map(Line)
    }
}

/// A list cut to `max` entries; when cut, the last kept entry is replaced by "... and n more".
pub fn capped(lines: impl IntoIterator<Item = String>, max: usize) -> Vec<Line> {
    let all: Vec<String> = lines.into_iter().collect();
    if all.len() <= max {
        return all.iter().map(|l| Line::cut(l)).collect();
    }
    let keep = max.saturating_sub(1);
    let mut out: Vec<Line> = all.iter().take(keep).map(|l| Line::cut(l)).collect();
    out.push(Line(format!(
        "... and {} more",
        all.len().saturating_sub(keep)
    )));
    out
}

/// How [`capped_keeping`] keeps a line of a list over its cap: the lines of a higher rank first, and within a rank the
/// earlier ones (a rank is cut from its last line back).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Keep {
    /// Left out first.
    No,
    /// Kept in its place while room is left after the [`Keep::First`] lines (the Advice reply's platform facts line).
    Place,
    /// Kept in its place before any other line: the lines a reader takes back from their text ([`is_read_back`]) and
    /// a line kept last on purpose (the Advice reply's D16-D19 line).
    First,
}

/// A list cut to `max` entries as [`capped`] cuts it, except that the lines are kept by their [`Keep`] rank in their
/// place: `max - 1` lines are kept, the higher ranks first and within a rank the earlier lines, and "... and n more"
/// takes the place of the first line left out. Item 597 (BC-911): the lines a reader takes back from their text and a
/// line kept last on purpose would otherwise be the first ones cut, as they come last. Item 559 (finding inputs-2,
/// BC-3822): more marked lines than the room are cut by rank too, the [`Keep::First`] lines kept before the others;
/// before, such a list was cut as [`capped`] cuts it, its first lines kept and its last line and the lines read back
/// left out.
pub fn capped_keeping(lines: impl IntoIterator<Item = (String, Keep)>, max: usize) -> Vec<Line> {
    let all: Vec<(String, Keep)> = lines.into_iter().collect();
    if all.len() <= max {
        return all.iter().map(|(l, _)| Line::cut(l)).collect();
    }
    // One entry left for "... and n more".
    let room = max.saturating_sub(1);
    let mut ranked: Vec<(Keep, usize)> =
        all.iter().enumerate().map(|(i, (_, k))| (*k, i)).collect();
    ranked.sort_by_key(|&(k, i)| (std::cmp::Reverse(k), i));
    let mut kept = vec![false; all.len()];
    for (_, i) in ranked.into_iter().take(room) {
        if let Some(k) = kept.get_mut(i) {
            *k = true;
        }
    }
    let left = all.len().saturating_sub(room);
    let mut out = Vec::with_capacity(max);
    let mut said = false;
    for ((line, _), keep) in all.iter().zip(kept) {
        if keep {
            out.push(Line::cut(line));
        } else if !said {
            said = true;
            out.push(Line(format!("... and {left} more")));
        }
    }
    out
}

/// Whether `line` is one whose text a reader takes back (BC-3526): the notes of the event rows refused
/// ([`refused_events_in_note`]) and of the events the cap left out ([`capped_events_in_note`]), the labels line
/// while the relabel runs ([`relabel_share_in_line`]) and the note of merged runs
/// ([`crate::timeline::is_merged_runs_note`]). [`capped_keeping`] keeps them under a reply's cap of lines.
pub fn is_read_back(line: &str) -> bool {
    refused_events_in_note(line) > 0
        || capped_events_in_note(line) > 0
        || relabel_share_in_line(line).is_some()
        || crate::timeline::is_merged_runs_note(line)
}

/// What follows the number in the note of the event rows that an events read refused (item 554, BC-3329): "2 event
/// row(s) of the range could not be read (the newest: invalid data: mark bits): they are not listed". The collector
/// writes the note with [`refused_events_note`] (among the Advice reply's inputs and the Timeline and Sessions
/// replies' notes) and the window reads the count back with [`refused_events_in_note`], so that a list of events is
/// not read as complete; one definition keeps the two from drifting apart.
const REFUSED_EVENTS_AFTER_COUNT: &str = " event row(s) of the range could not be read";

/// The end of that note.
const REFUSED_EVENTS_END: &str = ": they are not listed";

/// The note of `rows` event rows of the range that a read refused, with the reason of the newest when it is known
/// (item 554).
pub fn refused_events_note(rows: u64, newest: Option<&str>) -> String {
    let newest = newest.map_or_else(String::new, |why| format!(" (the newest: {why})"));
    format!("{rows}{REFUSED_EVENTS_AFTER_COUNT}{newest}{REFUSED_EVENTS_END}")
}

/// The number of event rows that `line` says a read refused ([`refused_events_note`]); 0 for any other line, and for
/// a number that does not fit. Only the start of the line is read, so a note cut with the line's ellipsis still
/// counts.
pub fn refused_events_in_note(line: &str) -> u64 {
    count_before(line, REFUSED_EVENTS_AFTER_COUNT)
}

/// The number that starts `line` when `words` follow it; 0 when they do not, without a number, and for a number
/// that does not fit.
fn count_before(line: &str, words: &str) -> u64 {
    let digits = line
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(line.len());
    let (count, rest) = line.split_at(digits);
    if rest.starts_with(words) {
        count.parse::<u64>().unwrap_or(0)
    } else {
        0
    }
}

/// What follows the number in the note of the events that the cap of a change list left out (H3-07, BC-1055): "12
/// more change(s), note(s) and run mark(s) of the range are not listed (at most 256 are: ...)". The collector writes
/// the note with [`capped_events_note`] (among the Advice reply's inputs and the Timeline reply's notes) and the
/// window reads the count back with [`capped_events_in_note`]; one definition keeps the two from drifting apart
/// (item 577, BC-3526).
const CAPPED_EVENTS_AFTER_COUNT: &str =
    " more change(s), note(s) and run mark(s) of the range are not listed";

/// The note of `left_out` events that the cap of [`MAX_EVENTS`] left out of a change list (H3-07).
pub fn capped_events_note(left_out: u64) -> String {
    format!(
        "{left_out}{CAPPED_EVENTS_AFTER_COUNT} (at most {MAX_EVENTS} are: setting and device changes first, then \
         the newest runs, notes and other changes)"
    )
}

/// The number of events that `line` says the cap left out ([`capped_events_note`]); 0 for any other line, and for a
/// number that does not fit. Only the start of the line is read, so a note cut with the line's ellipsis still counts.
pub fn capped_events_in_note(line: &str) -> u64 {
    count_before(line, CAPPED_EVENTS_AFTER_COUNT)
}

/// The start of the Advice reply's Inputs line on the labels (LD-05, analytics.md section 11.3), before its share.
const RELABEL_SHARE_START: &str = "labels: ";

/// What follows the share in that line: "labels: 70 % of the labelled seconds of the last 30 days follow the current
/// rules (version 6)".
const RELABEL_SHARE_WORDS: &str = " % of the labelled seconds of the last ";

/// The clause of that line while the relabel runs (seconds of an older version remain).
const RELABEL_RUNNING: &str =
    "; Perfy relabels the others from the stored measurements, newest first";

/// The start of the labels line: `share` percent (already rounded down by the caller) of the labelled seconds of
/// the last `days` days follow the rules of `version`, and, when `running`, the relabel's clause. The collector
/// writes it (`relabel::inputs_text`, which adds the line's indent and its other clauses) and the window reads the
/// share back with [`relabel_share_in_line`]; one definition keeps the two from drifting apart (item 577,
/// BC-3526).
pub fn relabel_share_line(share: f64, days: i64, version: u32, running: bool) -> String {
    let mut line = format!(
        "{RELABEL_SHARE_START}{share:.0}{RELABEL_SHARE_WORDS}{days} days follow the current rules (version \
         {version})"
    );
    if running {
        line.push_str(RELABEL_RUNNING);
    }
    line
}

/// The share in percent that a labels line ([`relabel_share_line`], leading blanks allowed) gives while it says the
/// relabel runs; `None` for any other line, a finished relabel and a share over 100 or that does not fit.
pub fn relabel_share_in_line(line: &str) -> Option<u8> {
    let rest = line.trim_start().strip_prefix(RELABEL_SHARE_START)?;
    let digits = rest.find(|c: char| !c.is_ascii_digit())?;
    let (share, words) = rest.split_at(digits);
    (words.starts_with(RELABEL_SHARE_WORDS) && words.contains(RELABEL_RUNNING))
        .then(|| share.parse::<u8>().ok().filter(|p| *p <= 100))
        .flatten()
}

wire_enum! {
    /// The state of an advice item (day-0 states of advisor.md §11, plus the early signal of §6.1).
    pub enum ItemState: u8, "advice item state" {
        Alert = 1,
        Advised = 2,
        Watching = 3,
        Ok = 4,
        NotApplicable = 5,
        InsufficientEvidence = 6,
        EarlySignal = 7,
    }
}

wire_enum! {
    /// Severity on the machine-check scale.
    pub enum ItemSeverity: u8, "advice severity" {
        Info = 1,
        Warning = 2,
        Critical = 3,
    }
}

wire_enum! {
    /// Cost classes (advisor.md §6.3).
    pub enum ItemCost: u8, "advice cost" {
        Free = 1,
        Low = 2,
        Medium = 3,
        High = 4,
    }
}

wire_enum! {
    /// Confidence classes.
    pub enum ItemConfidence: u8, "advice confidence" {
        Low = 1,
        Medium = 2,
        High = 3,
    }
}

/// The evidence source of an item's cause (DEC-206): the programs and workloads behind an episode-based finding,
/// for example `game.exe 71 % of commit, unattributed 12 %; Gaming 100 %`. At most one per item, first among its
/// evidence lines; the window shows it in the item's row, the report as an evidence line. A source label, not a new
/// field: protocol versions only add messages, so the item's layout stays as it is.
pub const EVIDENCE_CAUSE: &str = "cause";

/// The evidence source of an item's episodes (DEC-206): their count, days and largest ones with dates and durations,
/// for example `80 times on 6 days; longest 77 s on 2026-11-09 20:35 UTC`. At most one per item, after the cause.
pub const EVIDENCE_WHEN: &str = "when";

/// One piece of evidence: where it comes from and its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceLine {
    pub source: Line,
    pub value: Line,
}

wire_struct!(EvidenceLine {
    source: plain,
    value: plain,
});

/// One advice item: a day-0 rule's check or a telemetry rule.
#[derive(Debug, Clone, PartialEq)]
pub struct AdviceItem {
    /// `D1`, `D2 stability watch`, `GAME.display`.
    pub id: Line,
    pub title: Line,
    pub state: ItemState,
    /// The state as text (`watching until 2026-10-18`, `early signal`).
    pub state_text: Line,
    pub severity: Option<ItemSeverity>,
    pub cost: Option<ItemCost>,
    pub confidence: Option<ItemConfidence>,
    /// Telemetry items: `share × severity × confidence / (1 + cost)`.
    pub score: Option<f32>,
    pub summary: Line,
    pub evidence: Vec<EvidenceLine>,
    pub missing: Vec<Line>,
    pub after: Vec<Line>,
    /// Free fixes, in order.
    pub actions: Vec<Line>,
    /// The purchase part with its status (`queued behind D2: ...`).
    pub purchase: Option<Line>,
    pub ceiling: Option<Line>,
    /// Platform facts with their source and as-of date.
    pub sources: Vec<Line>,
    pub notes: Vec<Line>,
}

wire_struct!(AdviceItem {
    id: plain,
    title: plain,
    state: plain,
    state_text: plain,
    severity: plain,
    cost: plain,
    confidence: plain,
    score: plain,
    summary: plain,
    evidence: (list "evidence", MAX_EVIDENCE),
    missing: (list "missing inputs", MAX_MISSING),
    after: (list "items first", MAX_AFTER),
    actions: (list "actions", MAX_ACTIONS),
    purchase: plain,
    ceiling: plain,
    sources: (list "sources", MAX_SOURCES),
    notes: (list "notes", MAX_NOTES),
});

/// A name with a share (0-1).
#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    pub name: Line,
    pub share: f32,
}

wire_struct!(Share {
    name: plain,
    share: plain,
});

/// The advice of one workload.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkloadBlock {
    /// Workload code (analytics.md §4: 1 VR, 2 GAME, 3 BUILD, 4 AI, 5 VM, 6 MEDIA, 7 OTHER, 8 RENDER).
    pub workload: u8,
    pub sessions: u32,
    pub seconds: u64,
    pub days: u32,
    pub confidence: Option<f32>,
    /// The evidence minimum as text; `None` without workload-specific rules.
    pub minimum: Option<Line>,
    pub minimum_met: bool,
    pub states: Vec<Share>,
    pub limiters: Vec<Share>,
    /// GAME: median session fps p50 and lowest fps p1.
    pub fps_p50: Option<f32>,
    pub fps_p1: Option<f32>,
    pub items: Vec<AdviceItem>,
}

wire_struct!(WorkloadBlock {
    workload: plain,
    sessions: plain,
    seconds: plain,
    days: plain,
    confidence: plain,
    minimum: plain,
    minimum_met: plain,
    states: (list "state shares", MAX_STATES),
    limiters: (list "limiter shares", MAX_LIMITERS),
    fps_p50: plain,
    fps_p1: plain,
    items: (list "workload items", MAX_WORKLOAD_ITEMS),
});

wire_enum! {
    /// What a listed event is.
    pub enum EventKind: u8, "advice event kind" {
        /// An inventory fact changed (`text`: `key: old -> new`).
        Change = 1,
        /// An annotation (`text`: its kind and text).
        Annotation = 2,
        /// A `perfy run` result (`text`: label, wall time, CPU time, exit code).
        Run = 3,
        /// A start or stop mark without a run result (`text`: start or stop and the label); Sessions only.
        Mark = 4,
        /// The PC went to sleep; Sessions only.
        Sleep = 5,
        /// The PC woke up (`text` says when no wake-up notice arrived); Sessions only.
        Wake = 6,
        /// The wall clock stepped (`text`: direction and size); Sessions only.
        ClockStep = 7,
        /// The disk was full and samples were held or dropped (`text`: until when, frames dropped); Sessions only.
        DiskFull = 8,
        /// A stored block that could not be read was set aside; Sessions only.
        SetAside = 9,
        /// Recording was stopped or started from Settings (`text`: which; the caller's SID is never sent; #88);
        /// Sessions only.
        RecordingChange = 10,
        /// The history size was changed from Settings, or the collector recorded at start a change the store had
        /// missed (`text`: which, the old and new choice; the caller's SID is never sent; #87, 208b); Sessions only.
        RetentionChange = 11,
    }
}

/// A change event, annotation or run of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventLine {
    pub at: Timestamp,
    pub kind: EventKind,
    pub text: Line,
}

wire_struct!(EventLine {
    at: plain,
    kind: plain,
    text: plain,
});

/// The reply to `Advice`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdviceReply {
    /// "Now" of the evaluation.
    pub at: Timestamp,
    pub inventory_at: Option<Timestamp>,
    /// The telemetry window.
    pub from: Timestamp,
    pub to: Timestamp,
    pub versions: Vec<u32>,
    /// What was read (one line each).
    pub inputs: Vec<Line>,
    pub day0: Vec<AdviceItem>,
    pub workloads: Vec<WorkloadBlock>,
    pub cross: Vec<AdviceItem>,
    /// Change events, annotations and runs of the window, oldest first.
    pub events: Vec<EventLine>,
}

wire_struct!(AdviceReply {
    at: plain,
    inventory_at: plain,
    from: plain,
    to: plain,
    versions: (list "classifier versions", MAX_VERSIONS),
    inputs: (list "inputs", MAX_INPUTS),
    day0: (list "day-0 items", MAX_DAY0_ITEMS),
    workloads: (list "workloads", MAX_WORKLOADS),
    cross: (list "cross-workload items", MAX_CROSS_ITEMS),
    events: (list "events", MAX_EVENTS),
});

/// Timed parts of one Advice evaluation (`AdviceStatus`, protocol 5).
pub const MAX_PARTS: usize = 32;

wire_enum! {
    /// How an Advice evaluation ended (protocol 5).
    pub enum EvaluationOutcome: u8, "advice evaluation outcome" {
        /// The result was kept.
        Done = 1,
        /// A store read failed (`error` names it); the previous result stays.
        Failed = 2,
        /// The evaluation passed its deadline and was interrupted; the previous result stays.
        DeadlinePassed = 3,
        /// The service stopped during the evaluation.
        Stopped = 4,
    }
}

/// One timed part of an evaluation: its name and wall time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartTime {
    pub name: Line,
    pub us: u64,
}

wire_struct!(PartTime {
    name: plain,
    us: plain,
});

/// The last Advice evaluation: when it started, its total and per-part wall times, how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluationLine {
    pub started: Timestamp,
    pub total_us: u64,
    pub outcome: EvaluationOutcome,
    /// In the order they ran; they add up to about `total_us`.
    pub parts: Vec<PartTime>,
    pub error: Option<Line>,
}

wire_struct!(EvaluationLine {
    started: plain,
    total_us: plain,
    outcome: plain,
    parts: (list "evaluation parts", MAX_PARTS),
    error: plain,
});

/// The reply to `AdviceStatus` (protocol 5, ADVICE-BG): the state of the service's Advice evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdviceStatusReply {
    /// The `at` of the result the `Advice` request answers with; `None` before the first result.
    pub computed_at: Option<Timestamp>,
    /// An evaluation is running now.
    pub running: bool,
    /// Evaluations since the service started.
    pub evaluations: u32,
    pub last: Option<EvaluationLine>,
}

wire_struct!(AdviceStatusReply {
    computed_at: plain,
    running: plain,
    evaluations: plain,
    last: plain,
});

/// The longest span of a [`CompareRequest`], from the start of its earlier window to the end of its later one (item
/// 330): 20 years of 365.25 days. The service refuses a longer one with `BadRequest`; the window refuses it in words
/// before sending (BC-1090). A comparison reads the inventory snapshots from the first unit of either window to the
/// last, so the gap between the windows sets the extent of that read. Perfy's first data dates from 2026, so no
/// comparison of stored data reaches the limit before 2046.
pub const MAX_COMPARE_SPAN_US: i64 = 7_305 * 86_400_000_000;

/// `Compare{a, b, workload, label}`: two windows, filtered by a workload code or a run label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareRequest {
    pub a_from: Timestamp,
    pub a_to: Timestamp,
    pub b_from: Timestamp,
    pub b_to: Timestamp,
    pub workload: Option<u8>,
    pub label: Option<crate::ui::MarkLabel>,
}

impl Wire for CompareRequest {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.a_from >= self.a_to || self.b_from >= self.b_to {
            return Err(EncodeError::Invalid(
                "a compare window does not end after it starts",
            ));
        }
        if self.workload.is_some() && self.label.is_some() {
            return Err(EncodeError::Invalid(
                "a workload and a label cannot be combined",
            ));
        }
        self.a_from.encode(w)?;
        self.a_to.encode(w)?;
        self.b_from.encode(w)?;
        self.b_to.encode(w)?;
        self.workload.encode(w)?;
        self.label.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let req = CompareRequest {
            a_from: Timestamp::decode(r)?,
            a_to: Timestamp::decode(r)?,
            b_from: Timestamp::decode(r)?,
            b_to: Timestamp::decode(r)?,
            workload: Option::<u8>::decode(r)?,
            label: Option::<crate::ui::MarkLabel>::decode(r)?,
        };
        if req.a_from >= req.a_to || req.b_from >= req.b_to {
            return Err(DecodeError::Invalid(
                "a compare window does not end after it starts",
            ));
        }
        if req.workload.is_some() && req.label.is_some() {
            return Err(DecodeError::Invalid(
                "a workload and a label cannot be combined",
            ));
        }
        Ok(req)
    }
}

/// A side's mean with its 95 % interval.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EstimateLine {
    pub n: u32,
    pub mean: f64,
    pub lo: Option<f64>,
    pub hi: Option<f64>,
}

wire_struct!(EstimateLine {
    n: plain,
    mean: plain,
    lo: plain,
    hi: plain,
});

/// One metric of a comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricLine {
    pub name: Line,
    pub unit: Line,
    /// `Some(true)`: higher is better; `Some(false)`: lower is better.
    pub higher_better: Option<bool>,
    pub a: Option<EstimateLine>,
    pub b: Option<EstimateLine>,
    /// B − A with its interval.
    pub diff: Option<EstimateLine>,
}

wire_struct!(MetricLine {
    name: plain,
    unit: plain,
    higher_better: plain,
    a: plain,
    b: plain,
    diff: plain,
});

/// One side of a comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideLine {
    pub name: Line,
    pub from: Timestamp,
    pub to: Timestamp,
    pub units: u32,
    pub seconds: u64,
}

wire_struct!(SideLine {
    name: plain,
    from: plain,
    to: plain,
    units: plain,
    seconds: plain,
});

/// A limiter's share on each side.
#[derive(Debug, Clone, PartialEq)]
pub struct LimiterPair {
    pub name: Line,
    pub a: f32,
    pub b: f32,
}

wire_struct!(LimiterPair {
    name: plain,
    a: plain,
    b: plain,
});

/// The reply to `Compare`.
#[derive(Debug, Clone, PartialEq)]
pub struct CompareReply {
    pub filter: Line,
    pub a: SideLine,
    pub b: SideLine,
    pub metrics: Vec<MetricLine>,
    pub limiters: Vec<LimiterPair>,
    /// Empty: comparable.
    pub warnings: Vec<Line>,
    pub not_checked: Vec<Line>,
}

wire_struct!(CompareReply {
    filter: plain,
    a: plain,
    b: plain,
    metrics: (list "metrics", MAX_METRICS),
    limiters: (list "limiters", MAX_LIMITERS),
    warnings: (list "warnings", MAX_WARNINGS),
    not_checked: (list "not checked", MAX_WARNINGS),
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_cut_at_a_character_boundary_with_an_ellipsis() {
        assert_eq!(Line::cut("short").as_str(), "short");
        let long = "é".repeat(600);
        let cut = Line::cut(&long);
        assert!(cut.0.len() <= MAX_LINE);
        assert!(cut.0.ends_with('…'));
        assert!(cut.0.chars().filter(|c| *c == 'é').count() >= 500);
    }

    /// Item 554: the note of the refused event rows is read back to its count, with or without the newest reason, and
    /// no other note of the events (the disk-full rows before the range, the cap's) counts.
    #[test]
    fn the_refused_events_note_is_read_back_to_its_count() {
        assert_eq!(
            refused_events_note(2, Some("invalid data: mark bits")),
            "2 event row(s) of the range could not be read (the newest: invalid data: mark bits): they are not listed"
        );
        assert_eq!(
            refused_events_note(1, None),
            "1 event row(s) of the range could not be read: they are not listed"
        );
        let read = |line: &str| refused_events_in_note(line);
        assert_eq!(read(&refused_events_note(7, Some("truncated data"))), 7);
        assert_eq!(read(&refused_events_note(30, None)), 30);
        assert_eq!(
            read(&Line::cut(&refused_events_note(3, Some(&"é".repeat(600)))).0),
            3
        );
        for other in [
            "",
            "event row(s) of the range could not be read: they are not listed",
            "x event row(s) of the range could not be read: they are not listed",
            "1 disk-full event row(s) from before the range could not be read: a disk-full episode may be missing",
            "44 more change(s), note(s) and run mark(s) of the range are not listed (at most 256 are: ...)",
            "99999999999999999999999 event row(s) of the range could not be read: they are not listed",
        ] {
            assert_eq!(read(other), 0, "{other:?}");
        }
    }

    /// Item 577 (BC-3526): the cap's note of a change list is read back to its count, whole or cut with the line's
    /// ellipsis; the other notes of the events, a line without a number and a count that does not fit count none.
    #[test]
    fn the_capped_events_note_is_read_back_to_its_count() {
        assert_eq!(
            capped_events_note(44),
            "44 more change(s), note(s) and run mark(s) of the range are not listed (at most 256 are: setting and \
             device changes first, then the newest runs, notes and other changes)"
        );
        let read = |line: &str| capped_events_in_note(line);
        assert_eq!(read(&capped_events_note(1234)), 1234);
        assert_eq!(read(&capped_events_note(u64::MAX)), u64::MAX);
        assert_eq!(
            read(&Line::cut(&format!("{}{}", capped_events_note(3), "é".repeat(600))).0),
            3
        );
        for other in [
            "",
            "more change(s), note(s) and run mark(s) of the range are not listed",
            " 5 more change(s), note(s) and run mark(s) of the range are not listed",
            "5 more events are not listed",
            "99999999999999999999999 more change(s), note(s) and run mark(s) of the range are not listed",
            refused_events_note(2, None).as_str(),
        ] {
            assert_eq!(read(other), 0, "{other:?}");
        }
        assert_eq!(refused_events_in_note(&capped_events_note(7)), 0);
    }

    /// Item 577 (BC-3526): the labels line gives its share back while it says the relabel runs, with the indent and
    /// the later clauses the collector adds; a finished relabel, another line and an absurd share give none.
    #[test]
    fn the_relabel_share_is_read_back_while_the_relabel_runs() {
        assert_eq!(
            relabel_share_line(70.0, 30, 6, true),
            "labels: 70 % of the labelled seconds of the last 30 days follow the current rules (version 6); Perfy \
             relabels the others from the stored measurements, newest first"
        );
        assert_eq!(
            relabel_share_line(100.0, 30, 6, false),
            "labels: 100 % of the labelled seconds of the last 30 days follow the current rules (version 6)"
        );
        let read = |line: &str| relabel_share_in_line(line);
        assert_eq!(read(&relabel_share_line(70.0, 30, 6, true)), Some(70));
        assert_eq!(read(&relabel_share_line(0.0, 7, 1, true)), Some(0));
        assert_eq!(
            read(&format!(
                "  {}; 2 block(s) of them are skipped until the service restarts\n",
                relabel_share_line(100.0, 30, 6, true)
            )),
            Some(100)
        );
        assert_eq!(read(&relabel_share_line(98.0, 30, 6, false)), None);
        for absurd in [170.0, 99_999_999_999.0] {
            assert_eq!(read(&relabel_share_line(absurd, 30, 6, true)), None);
        }
        for other in [
            "",
            "labels over the last 30 days: 75600 labelled active seconds on 6 days, 20 sessions, 9 episodes",
            "labels: % of the labelled seconds of the last 30 days; Perfy relabels the others from the stored \
             measurements, newest first",
        ] {
            assert_eq!(read(other), None, "{other:?}");
        }
    }

    #[test]
    fn capped_lists_say_how_many_were_left_out() {
        let lines = (0..10).map(|i| format!("l{i}"));
        let out = capped(lines, 4);
        let text: Vec<&str> = out.iter().map(Line::as_str).collect();
        assert_eq!(text, ["l0", "l1", "l2", "... and 7 more"]);
        assert_eq!(capped(["a".to_owned()], 4).len(), 1);
    }

    /// Item 597 (BC-911): over the cap, the marked lines keep their place and the unmarked ones are cut from the last
    /// back, "... and n more" in the place of the first one cut; within the cap nothing moves.
    #[test]
    fn a_capped_list_keeps_its_marked_lines_in_place() {
        let lines = (0..10).map(|i| {
            (
                format!("l{i}"),
                if i == 1 || i >= 8 {
                    Keep::Place
                } else {
                    Keep::No
                },
            )
        });
        let out = capped_keeping(lines, 6);
        let text: Vec<&str> = out.iter().map(Line::as_str).collect();
        assert_eq!(text, ["l0", "l1", "l2", "... and 5 more", "l8", "l9"]);
    }

    #[test]
    fn a_list_within_its_cap_keeps_every_line_in_order() {
        let lines = (0..4).map(|i| (format!("l{i}"), if i == 0 { Keep::First } else { Keep::No }));
        let text: Vec<String> = capped_keeping(lines, 4)
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect();
        assert_eq!(text, ["l0", "l1", "l2", "l3"]);
    }

    /// More lines of one rank than the cap leaves room for: they are cut from the last one back, within the cap.
    #[test]
    fn too_many_marked_lines_are_cut_as_any_list() {
        let lines = (0..10).map(|i| (format!("l{i}"), Keep::First));
        let text: Vec<String> = capped_keeping(lines, 4)
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect();
        assert_eq!(text, ["l0", "l1", "l2", "... and 7 more"]);
    }

    /// Item 559 (finding inputs-2, BC-3822): more marked lines than the cap leaves room for keep the lines of the
    /// higher rank, in their place. Before, such a list was cut as [`capped`] cuts it: its first lines kept, its
    /// `Keep::First` lines, which come last, left out.
    #[test]
    fn too_many_marked_lines_keep_the_higher_rank() {
        let rank = |i: usize| match i {
            6 | 9 => Keep::First,
            1 | 3 | 5 => Keep::Place,
            _ => Keep::No,
        };
        let lines = (0..10).map(|i| (format!("l{i}"), rank(i)));
        let text: Vec<String> = capped_keeping(lines, 4)
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect();
        assert_eq!(text, ["... and 7 more", "l1", "l6", "l9"]);
    }

    /// The lines a reader takes back are recognised, and the notes it does not read are not.
    #[test]
    fn the_lines_read_back_are_recognised() {
        for line in [
            refused_events_note(2, None),
            capped_events_note(12),
            relabel_share_line(70.0, 30, 6, true),
            crate::timeline::merged_runs_note(6000, "2 s", 3050),
        ] {
            assert!(is_read_back(&line), "{line}");
        }
        for line in [
            "the range holds more than 50000 events: the newest were read, 3 older one(s) were not",
            relabel_share_line(98.0, 30, 6, false).as_str(),
            "1 session row(s) could not be read",
        ] {
            assert!(!is_read_back(line), "{line}");
        }
    }
}
