//! The Timeline and Explain messages of the UI pipe (protocol 3, UIR-40; docs/design/ipc.md §6.4,
//! analytics.md §11-§12): the labels of a range as runs, the limiter episodes, workload sessions and events
//! that overlap it, and the Explain trace of one second. The collector fills them with the code of the console
//! host's `query timeline` and `query explain`. Protocol 10 (item 531) adds `TimelineNotRead`: the same reply followed
//! by the spans of the range whose stored labels were not read ([`TimelineNotRead`]).
//!
//! Bounded documents: every list is capped and the replies say how many runs, episodes and sessions were left
//! out; a reply filled to every cap fits in a 16 MiB frame. Names (resources, reasons, tags) are at most
//! [`MAX_NAME`] bytes; image names, inventory values, annotation texts and Explain lines are external text:
//! clients escape them before display (`perfy_model::sanitize`).

use crate::advice::{EventLine, Line, MAX_EVENTS, Share};
use crate::codec::{
    DecodeError, EncodeError, Reader, Wire, Writer, decode_list, decode_text, encode_list,
    encode_text, wire_enum, wire_struct,
};
use perfy_model::time::Timestamp;

/// Runs of a Timeline reply at most.
pub const MAX_RUNS: usize = 4096;
/// Episodes and sessions of a Timeline reply at most, each.
pub const MAX_EPISODES: usize = 256;
/// Longest name of a resource, reason or tag, bytes.
pub const MAX_NAME: usize = 64;
/// Other resources "on" in a run at most.
pub const MAX_ALSO_ON: usize = 8;
/// Tags of a run or an episode at most.
pub const MAX_TAGS: usize = 24;
/// Top images of an episode or a session at most.
pub const MAX_TOP: usize = 3;
/// Limiters of a session at most.
pub const MAX_SESSION_LIMITERS: usize = 8;
/// Notes of a Timeline reply at most.
pub const MAX_TIMELINE_NOTES: usize = 8;
/// Lines of an Explain trace at most.
pub const MAX_EXPLAIN_LINES: usize = 512;
/// The highest workload code (analytics.md §4: 1 VR, 2 GAME, 3 BUILD, 4 AI, 5 VM, 6 MEDIA, 7 OTHER, 8 RENDER).
pub const MAX_WORKLOAD: u8 = 8;

/// The words of the note of a Timeline reply whose runs were merged over [`MAX_RUNS`] (H3-01, BC-1056): "6000 runs in
/// the range, more than 4096: neighbouring runs are shown merged under the main label of each 2 s (3050 shown);
/// choose a shorter range to see every change". The collector writes the note with [`merged_runs_note`] and
/// `perfy export` finds it with [`is_merged_runs_note`] (a merged run's tags are not those of each of its seconds);
/// one definition keeps the two from drifting apart (item 577, BC-3526).
const MERGED_RUNS_WORDS: &str =
    ": neighbouring runs are shown merged under the main label of each ";

/// The words between the two numbers of that note.
const MERGED_RUNS_BETWEEN: &str = " runs in the range, more than ";

/// The note of `total` runs merged into `shown` runs of `width` each (a span in words, such as "2 s").
pub fn merged_runs_note(total: usize, width: &str, shown: usize) -> String {
    format!(
        "{total}{MERGED_RUNS_BETWEEN}{MAX_RUNS}{MERGED_RUNS_WORDS}{width} ({shown} shown); choose a shorter range to \
         see every change"
    )
}

/// Whether `line` is the note of merged runs ([`merged_runs_note`]), whole or cut with the line's ellipsis: from the
/// start of the line, a number, the words between, a number (a service of another version may merge past another
/// bound) and the note's words. Item 559 (finding inputs-2, BC-3823): the note's words found anywhere in a line marked
/// as this note a line that quotes them, such as an Advice Inputs line holding a stored reason, which the cap of lines
/// then kept in place.
pub fn is_merged_runs_note(line: &str) -> bool {
    fn after_number(s: &str) -> Option<&str> {
        let digits = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        s.get(digits..).filter(|_| digits > 0)
    }
    after_number(line)
        .and_then(|rest| rest.strip_prefix(MERGED_RUNS_BETWEEN))
        .and_then(after_number)
        .is_some_and(|rest| rest.starts_with(MERGED_RUNS_WORDS))
}

/// A name of 1 to [`MAX_NAME`] bytes (a resource such as `GPU 1002:7550`, a reason, a tag).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(String);

impl Name {
    /// `text` cut at a character boundary to at most [`MAX_NAME`] bytes; `None` when empty.
    pub fn cut(text: &str) -> Option<Name> {
        let mut end = text.len().min(MAX_NAME);
        while !text.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        let cut = text.get(..end).unwrap_or_default();
        (!cut.is_empty()).then(|| Name(cut.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Wire for Name {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.0.is_empty() {
            return Err(EncodeError::Invalid("empty name"));
        }
        encode_text(w, &self.0, "name", MAX_NAME)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "name", MAX_NAME)?;
        if text.is_empty() {
            return Err(DecodeError::Invalid("empty name"));
        }
        Ok(Name(text))
    }
}

wire_enum! {
    /// How finely a Timeline reply describes its range.
    pub enum TimelinePer: u8, "timeline resolution" {
        /// Runs of consecutive seconds with the same label (from the `label.*` series).
        Second = 1,
        /// Runs of consecutive minutes with the same main label (from the label rollups).
        Minute = 2,
    }
}

wire_enum! {
    /// The classifier's state of a second (analytics.md §6; the codes of `perfy_analyze::label::State`).
    pub enum LabelState: u8, "label state" {
        Idle = 1,
        Limited = 2,
        Unconstrained = 3,
        Capped = 4,
    }
}

pub(crate) fn workload_ok(code: u8) -> bool {
    (1..=MAX_WORKLOAD).contains(&code)
}

pub(crate) fn fraction_ok(v: f32) -> bool {
    (0.0..=1.0).contains(&v)
}

/// `Timeline{from, to, per, workload}`: the labels of `[from, to)`, optionally of one workload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimelineRequest {
    pub from: Timestamp,
    pub to: Timestamp,
    pub per: TimelinePer,
    pub workload: Option<u8>,
}

fn request_valid(r: &TimelineRequest) -> Result<(), &'static str> {
    if r.from >= r.to {
        return Err("a timeline range does not end after it starts");
    }
    if r.workload.is_some_and(|w| !workload_ok(w)) {
        return Err("unknown workload code");
    }
    Ok(())
}

impl Wire for TimelineRequest {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        request_valid(self).map_err(EncodeError::Invalid)?;
        self.from.encode(w)?;
        self.to.encode(w)?;
        self.per.encode(w)?;
        self.workload.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let req = TimelineRequest {
            from: Timestamp::decode(r)?,
            to: Timestamp::decode(r)?,
            per: TimelinePer::decode(r)?,
            workload: Option::<u8>::decode(r)?,
        };
        request_valid(&req).map_err(DecodeError::Invalid)?;
        Ok(req)
    }
}

/// A run: consecutive seconds (or minutes) of `[from, to)` with the same state, limiter, workload, reason and
/// tags. `seconds` counts the labelled seconds (at least 1, at most the run's length).
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineRun {
    pub from: Timestamp,
    pub to: Timestamp,
    pub seconds: u32,
    pub state: LabelState,
    /// The dominant resource.
    pub limiter: Option<Name>,
    /// The other resources whose score was on.
    pub also_on: Vec<Name>,
    pub workload: Option<u8>,
    /// The mean confidence of the run's seconds (0-1).
    pub confidence: Option<f32>,
    pub reason: Option<Name>,
    pub tags: Vec<Name>,
}

fn run_valid(run: &TimelineRun) -> Result<(), &'static str> {
    if run.from >= run.to {
        return Err("a run does not end after it starts");
    }
    let span = run.to.micros().saturating_sub(run.from.micros());
    if run.seconds == 0 || i64::from(run.seconds).saturating_mul(1_000_000) > span {
        return Err("a run's seconds do not fit its range");
    }
    if run.workload.is_some_and(|w| !workload_ok(w)) {
        return Err("unknown workload code");
    }
    if run.confidence.is_some_and(|c| !fraction_ok(c)) {
        return Err("a confidence lies outside 0-1");
    }
    Ok(())
}

impl Wire for TimelineRun {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        run_valid(self).map_err(EncodeError::Invalid)?;
        self.from.encode(w)?;
        self.to.encode(w)?;
        self.seconds.encode(w)?;
        self.state.encode(w)?;
        self.limiter.encode(w)?;
        encode_list(w, &self.also_on, "resources on", MAX_ALSO_ON)?;
        self.workload.encode(w)?;
        self.confidence.encode(w)?;
        self.reason.encode(w)?;
        encode_list(w, &self.tags, "tags", MAX_TAGS)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let run = TimelineRun {
            from: Timestamp::decode(r)?,
            to: Timestamp::decode(r)?,
            seconds: u32::decode(r)?,
            state: LabelState::decode(r)?,
            limiter: Option::<Name>::decode(r)?,
            also_on: decode_list(r, "resources on", MAX_ALSO_ON)?,
            workload: Option::<u8>::decode(r)?,
            confidence: Option::<f32>::decode(r)?,
            reason: Option::<Name>::decode(r)?,
            tags: decode_list(r, "tags", MAX_TAGS)?,
        };
        run_valid(&run).map_err(DecodeError::Invalid)?;
        Ok(run)
    }
}

/// A limiter episode (analytics.md §11) overlapping the range.
#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeLine {
    pub start: Timestamp,
    pub end: Timestamp,
    pub resource: Name,
    pub sustained: bool,
    pub confidence: f32,
    pub workload: Option<u8>,
    pub tags: Vec<Name>,
    /// The images with the largest shares (0-1).
    pub top: Vec<Share>,
}

fn episode_valid(e: &EpisodeLine) -> Result<(), &'static str> {
    if e.start > e.end {
        return Err("an episode ends before it starts");
    }
    if !fraction_ok(e.confidence) {
        return Err("a confidence lies outside 0-1");
    }
    if e.workload.is_some_and(|w| !workload_ok(w)) {
        return Err("unknown workload code");
    }
    Ok(())
}

impl Wire for EpisodeLine {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        episode_valid(self).map_err(EncodeError::Invalid)?;
        self.start.encode(w)?;
        self.end.encode(w)?;
        self.resource.encode(w)?;
        self.sustained.encode(w)?;
        self.confidence.encode(w)?;
        self.workload.encode(w)?;
        encode_list(w, &self.tags, "tags", MAX_TAGS)?;
        encode_list(w, &self.top, "top images", MAX_TOP)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let e = EpisodeLine {
            start: Timestamp::decode(r)?,
            end: Timestamp::decode(r)?,
            resource: Name::decode(r)?,
            sustained: bool::decode(r)?,
            confidence: f32::decode(r)?,
            workload: Option::<u8>::decode(r)?,
            tags: decode_list(r, "tags", MAX_TAGS)?,
            top: decode_list(r, "top images", MAX_TOP)?,
        };
        episode_valid(&e).map_err(DecodeError::Invalid)?;
        Ok(e)
    }
}

/// A resource and the seconds it limited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameSeconds {
    pub name: Name,
    pub seconds: u32,
}

wire_struct!(NameSeconds {
    name: plain,
    seconds: plain,
});

/// A workload session (analytics.md §11) overlapping the range.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionLine {
    pub start: Timestamp,
    pub end: Timestamp,
    pub workload: u8,
    pub seconds: u32,
    /// The limiters with the most seconds, most first.
    pub limiters: Vec<NameSeconds>,
    pub top: Vec<Share>,
    pub fps_p50: Option<f32>,
    pub fps_p1: Option<f32>,
}

fn session_valid(s: &SessionLine) -> Result<(), &'static str> {
    if s.start > s.end {
        return Err("a session ends before it starts");
    }
    if !workload_ok(s.workload) {
        return Err("unknown workload code");
    }
    Ok(())
}

impl Wire for SessionLine {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        session_valid(self).map_err(EncodeError::Invalid)?;
        self.start.encode(w)?;
        self.end.encode(w)?;
        self.workload.encode(w)?;
        self.seconds.encode(w)?;
        encode_list(w, &self.limiters, "session limiters", MAX_SESSION_LIMITERS)?;
        encode_list(w, &self.top, "top images", MAX_TOP)?;
        self.fps_p50.encode(w)?;
        self.fps_p1.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let s = SessionLine {
            start: Timestamp::decode(r)?,
            end: Timestamp::decode(r)?,
            workload: u8::decode(r)?,
            seconds: u32::decode(r)?,
            limiters: decode_list(r, "session limiters", MAX_SESSION_LIMITERS)?,
            top: decode_list(r, "top images", MAX_TOP)?,
            fps_p50: Option::<f32>::decode(r)?,
            fps_p1: Option::<f32>::decode(r)?,
        };
        session_valid(&s).map_err(DecodeError::Invalid)?;
        Ok(s)
    }
}

/// The reply to `Timeline`: the runs of the range in time order without overlap (the first [`MAX_RUNS`];
/// `runs_left_out` counts the rest), the episodes and sessions that overlap it (the first [`MAX_EPISODES`] of
/// each, with the count of the rest), its change events, annotations and runs (the newest [`MAX_EVENTS`]) and
/// notes (stored rows that could not be read).
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineReply {
    pub from: Timestamp,
    pub to: Timestamp,
    pub per: TimelinePer,
    pub workload: Option<u8>,
    pub runs: Vec<TimelineRun>,
    pub runs_left_out: u32,
    pub episodes: Vec<EpisodeLine>,
    pub episodes_left_out: u32,
    pub sessions: Vec<SessionLine>,
    pub sessions_left_out: u32,
    pub events: Vec<EventLine>,
    pub notes: Vec<Line>,
}

fn reply_valid(t: &TimelineReply) -> Result<(), &'static str> {
    if t.from >= t.to {
        return Err("a timeline range does not end after it starts");
    }
    if t.workload.is_some_and(|w| !workload_ok(w)) {
        return Err("unknown workload code");
    }
    if t.runs.iter().any(|r| r.from < t.from || r.to > t.to) {
        return Err("a run lies outside the range");
    }
    if !t.runs.is_sorted_by(|a, b| a.to <= b.from) {
        return Err("runs overlap or are out of order");
    }
    Ok(())
}

impl Wire for TimelineReply {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        reply_valid(self).map_err(EncodeError::Invalid)?;
        self.from.encode(w)?;
        self.to.encode(w)?;
        self.per.encode(w)?;
        self.workload.encode(w)?;
        encode_list(w, &self.runs, "runs", MAX_RUNS)?;
        self.runs_left_out.encode(w)?;
        encode_list(w, &self.episodes, "episodes", MAX_EPISODES)?;
        self.episodes_left_out.encode(w)?;
        encode_list(w, &self.sessions, "sessions", MAX_EPISODES)?;
        self.sessions_left_out.encode(w)?;
        encode_list(w, &self.events, "events", MAX_EVENTS)?;
        encode_list(w, &self.notes, "notes", MAX_TIMELINE_NOTES)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let t = TimelineReply {
            from: Timestamp::decode(r)?,
            to: Timestamp::decode(r)?,
            per: TimelinePer::decode(r)?,
            workload: Option::<u8>::decode(r)?,
            runs: decode_list(r, "runs", MAX_RUNS)?,
            runs_left_out: u32::decode(r)?,
            episodes: decode_list(r, "episodes", MAX_EPISODES)?,
            episodes_left_out: u32::decode(r)?,
            sessions: decode_list(r, "sessions", MAX_EPISODES)?,
            sessions_left_out: u32::decode(r)?,
            events: decode_list(r, "events", MAX_EVENTS)?,
            notes: decode_list(r, "notes", MAX_TIMELINE_NOTES)?,
        };
        reply_valid(&t).map_err(DecodeError::Invalid)?;
        Ok(t)
    }
}

/// Not-read spans of a `TimelineNotRead` reply at most (protocol 10, item 531).
pub const MAX_NOT_READ: usize = 256;

wire_enum! {
    /// Why the stored labels of a span were not read (protocol 10, item 531), or the stored data of a chart reply's
    /// series (protocol 11, item 585).
    pub enum NotReadCause: u8, "not-read cause" {
        /// A stored block of a series the reply reads (a label series; a chart reply's series) does not decode.
        Undecodable = 1,
        /// Such a block was moved to quarantine (by the daily job or an upgrade's blob rewrite, item 529).
        Quarantined = 2,
    }
}

/// A span `[from, to)` of a Timeline range whose stored labels were not read: the reply has no run there, although
/// labels were stored (item 531). Protocol 11 (item 585): of a chart reply's range whose stored data of a series were
/// not read: its envelope has a gap there, although data were stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotReadSpan {
    pub from: Timestamp,
    pub to: Timestamp,
    pub cause: NotReadCause,
}

impl Wire for NotReadSpan {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.from >= self.to {
            return Err(EncodeError::Invalid(
                "a not-read span does not end after it starts",
            ));
        }
        self.from.encode(w)?;
        self.to.encode(w)?;
        self.cause.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let span = NotReadSpan {
            from: Timestamp::decode(r)?,
            to: Timestamp::decode(r)?,
            cause: NotReadCause::decode(r)?,
        };
        if span.from >= span.to {
            return Err(DecodeError::Invalid(
                "a not-read span does not end after it starts",
            ));
        }
        Ok(span)
    }
}

/// The reply to `TimelineNotRead` (protocol 10, item 531): the `Timeline` reply, then the spans of its range whose
/// stored labels were not read, in time order without overlap, each within the range (the newest [`MAX_NOT_READ`];
/// `not_read_left_out` counts the rest, so it is above 0 only with a full list).
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineNotRead {
    pub reply: TimelineReply,
    pub not_read: Vec<NotReadSpan>,
    pub not_read_left_out: u32,
}

fn not_read_valid(t: &TimelineNotRead) -> Result<(), &'static str> {
    let (from, to) = (t.reply.from, t.reply.to);
    if t.not_read.iter().any(|s| s.from < from || s.to > to) {
        return Err("a not-read span lies outside the range");
    }
    if !t.not_read.is_sorted_by(|a, b| a.to <= b.from) {
        return Err("not-read spans overlap or are out of order");
    }
    if t.not_read_left_out > 0 && t.not_read.len() < MAX_NOT_READ {
        return Err("not-read spans are left out of a list that is not full");
    }
    Ok(())
}

impl Wire for TimelineNotRead {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        not_read_valid(self).map_err(EncodeError::Invalid)?;
        self.reply.encode(w)?;
        encode_list(w, &self.not_read, "not-read spans", MAX_NOT_READ)?;
        self.not_read_left_out.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let t = TimelineNotRead {
            reply: TimelineReply::decode(r)?,
            not_read: decode_list(r, "not-read spans", MAX_NOT_READ)?,
            not_read_left_out: u32::decode(r)?,
        };
        not_read_valid(&t).map_err(DecodeError::Invalid)?;
        Ok(t)
    }
}

/// The reply to `Explain{at}`: the trace of the second `at`, recomputed from the stored data since `from` (the
/// warm-up start), as the lines of `perfy-collector query explain` (at most [`MAX_EXPLAIN_LINES`]; when cut, the
/// last line says how many were left out).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainReply {
    pub at: Timestamp,
    pub from: Timestamp,
    pub lines: Vec<Line>,
}

impl Wire for ExplainReply {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.from > self.at {
            return Err(EncodeError::Invalid("the warm-up starts after the second"));
        }
        self.at.encode(w)?;
        self.from.encode(w)?;
        encode_list(w, &self.lines, "explain lines", MAX_EXPLAIN_LINES)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let e = ExplainReply {
            at: Timestamp::decode(r)?,
            from: Timestamp::decode(r)?,
            lines: decode_list(r, "explain lines", MAX_EXPLAIN_LINES)?,
        };
        if e.from > e.at {
            return Err(DecodeError::Invalid("the warm-up starts after the second"));
        }
        Ok(e)
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use crate::codec::{from_bytes, to_bytes};

    /// Item 577 (BC-3526): the note of merged runs is found whole or cut with the line's ellipsis; the other notes of
    /// the reply are not.
    #[test]
    fn the_merged_runs_note_is_found_among_the_notes() {
        let note = merged_runs_note(6000, "2 s", 3050);
        assert_eq!(
            note,
            "6000 runs in the range, more than 4096: neighbouring runs are shown merged under the main label of each \
             2 s (3050 shown); choose a shorter range to see every change"
        );
        assert!(is_merged_runs_note(&note));
        assert!(is_merged_runs_note(
            &Line::cut(&merged_runs_note(6000, &"é".repeat(600), 3050)).0
        ));
        for other in [
            "",
            "3 episode row(s) could not be read",
            "the runs of the range are merged",
            crate::advice::capped_events_note(12).as_str(),
        ] {
            assert!(!is_merged_runs_note(other), "{other:?}");
        }
    }

    /// Item 559 (finding inputs-2, BC-3823): a line that quotes the note's words is not the note, and the note of a
    /// service that merges past another bound still is. Before, the words found anywhere in a line made it the note.
    #[test]
    fn a_line_quoting_the_merged_runs_words_is_not_the_note() {
        let words = ": neighbouring runs are shown merged under the main label of each ";
        let found: Vec<bool> = [
            format!("memory over the last 7 days: 6240 s; 14400 s not read, left out (x{words})"),
            format!("x 6000 runs in the range, more than 4096{words}2 s"),
            format!("6000 runs in the range, more than {words}2 s"),
            format!("6000 runs in the range, more than 8192{words}2 s (3050 shown)"),
        ]
        .iter()
        .map(|l| is_merged_runs_note(l))
        .collect();
        assert_eq!(found, [false, false, false, true]);
    }

    fn t(s: i64) -> Timestamp {
        Timestamp::from_secs(1_790_000_000 + s)
    }

    fn run(from: i64, to: i64) -> TimelineRun {
        TimelineRun {
            from: t(from),
            to: t(to),
            seconds: u32::try_from(to - from).expect("short"),
            state: LabelState::Limited,
            limiter: Name::cut("GPU 1002:7550"),
            also_on: Vec::new(),
            workload: Some(2),
            confidence: Some(0.86),
            reason: Name::cut("dominant_max"),
            tags: vec![Name::cut("stutter").expect("name")],
        }
    }

    fn reply(runs: Vec<TimelineRun>) -> TimelineReply {
        TimelineReply {
            from: t(0),
            to: t(600),
            per: TimelinePer::Second,
            workload: None,
            runs,
            runs_left_out: 0,
            episodes: Vec::new(),
            episodes_left_out: 0,
            sessions: Vec::new(),
            sessions_left_out: 0,
            events: Vec::new(),
            notes: Vec::new(),
        }
    }

    #[test]
    fn runs_cover_the_range_in_order_without_overlap() {
        let ok = reply(vec![run(0, 10), run(10, 20), run(30, 600)]);
        assert_eq!(
            from_bytes::<TimelineReply>(&to_bytes(&ok).expect("encodes")),
            Ok(ok)
        );
        for bad in [
            vec![run(0, 10), run(9, 20)],
            vec![run(10, 20), run(0, 10)],
            vec![run(590, 601)],
        ] {
            assert!(to_bytes(&reply(bad)).is_err());
        }
    }

    #[test]
    fn run_values_outside_their_ranges_are_refused() {
        let mut seconds = run(0, 10);
        seconds.seconds = 11;
        let mut zero = run(0, 10);
        zero.seconds = 0;
        let mut workload = run(0, 10);
        workload.workload = Some(MAX_WORKLOAD + 1);
        let mut confidence = run(0, 10);
        confidence.confidence = Some(1.5);
        for (r, rule) in [
            (seconds, "a run's seconds do not fit its range"),
            (zero, "a run's seconds do not fit its range"),
            (workload, "unknown workload code"),
            (confidence, "a confidence lies outside 0-1"),
        ] {
            assert_eq!(to_bytes(&r), Err(EncodeError::Invalid(rule)), "{r:?}");
        }
    }

    #[test]
    fn names_are_one_to_64_bytes_cut_at_a_character_boundary() {
        assert_eq!(Name::cut(""), None);
        let long = Name::cut(&"é".repeat(40)).expect("name");
        assert_eq!(long.as_str().len(), 64);
        let bytes = vec![0u8]; // an empty name
        assert_eq!(
            from_bytes::<Name>(&bytes),
            Err(DecodeError::Invalid("empty name"))
        );
    }

    #[test]
    fn requests_need_a_forward_range_and_a_known_workload() {
        let ok = TimelineRequest {
            from: t(0),
            to: t(1),
            per: TimelinePer::Minute,
            workload: Some(1),
        };
        assert_eq!(
            from_bytes::<TimelineRequest>(&to_bytes(&ok).expect("encodes")),
            Ok(ok)
        );
        assert!(to_bytes(&TimelineRequest { to: t(0), ..ok }).is_err());
        assert!(
            to_bytes(&TimelineRequest {
                workload: Some(0),
                ..ok
            })
            .is_err()
        );
    }

    #[test]
    fn an_explain_warm_up_starts_before_its_second() {
        let ok = ExplainReply {
            at: t(10),
            from: t(0),
            lines: vec![Line("rule path".to_owned())],
        };
        assert_eq!(
            from_bytes::<ExplainReply>(&to_bytes(&ok).expect("encodes")),
            Ok(ok.clone())
        );
        assert!(to_bytes(&ExplainReply { from: t(11), ..ok }).is_err());
    }
}
