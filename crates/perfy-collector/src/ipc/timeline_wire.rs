//! `Timeline` and `Explain` (protocol 3, UIR-40; ipc.md §6.4): the structured form of the console host's
//! `query timeline` and `query explain` ([`crate::timeline`]), read on the query pool from a shared view.
//!
//! - `Timeline` takes whole seconds (per second) or whole minutes (per minute) of the requested range, at most
//!   [`MAX_SECOND_RANGE_S`] per second and [`MAX_MINUTE_RANGE_S`] per minute (`BadRequest` beyond). Runs per second
//!   group consecutive seconds with the same label ([`crate::timeline::second_runs`], the console's rows); runs per
//!   minute group consecutive minutes with the same main label of the L1 label rollups. With a workload, only its
//!   runs, episodes and sessions are kept, and a note names the time left out (H3-02). Over [`MAX_RUNS`],
//!   neighbouring runs are merged so the whole range stays covered, with a note ([`coalesce`], H3-01); over
//!   [`MAX_EPISODES`], the newest episodes and sessions are kept (the store reads the newest `labels::MAX_ROWS` of
//!   each and a note counts the older ones, item 597). Resources are named by
//!   [`crate::timeline::resource_label`] (no serial number); image names are cut to the wire's caps and escaped by
//!   the client.
//! - `TimelineNotRead` (protocol 10, item 531) is the same reply with the spans of the range whose stored labels were
//!   not read, from the same reads: per second those the runs leave out (item 514), per minute the minutes the label
//!   rollups leave out (item 529); each span merged with those it overlaps or touches, the newest [`MAX_NOT_READ`]
//!   kept and the others counted ([`not_read_spans`]). The per-minute reply also gets the note the per-second one has.
//! - `Explain` is [`crate::timeline::render_explain`] (lines already escaped through `sanitize`) with the
//!   classifier configuration of [`crate::query::explain_config`].

use super::handlers::{Refusal, open_shared};
use crate::advice_reads::UnreadSpan;
use perfy_analyze::label::{State, Tags};
use perfy_analyze::record::{self, StoredLabel};
use perfy_analyze::workload::Workload;
use perfy_model::identity::EntityKey;
use perfy_model::time::Timestamp;
use perfy_store::label_rollup::{Combo, LabelRollup};
use perfy_store::rollup::Level;
use perfy_store::shared_open::SharedOpenBlock;
use perfy_store::view::StoreView;
use perfy_wire::advice::{Line, Share, capped};
use perfy_wire::timeline::{
    EpisodeLine, ExplainReply, LabelState, MAX_ALSO_ON, MAX_EPISODES, MAX_EXPLAIN_LINES,
    MAX_NOT_READ, MAX_RUNS, MAX_SESSION_LIMITERS, MAX_TAGS, MAX_TIMELINE_NOTES, MAX_TOP, Name,
    NameSeconds, NotReadCause, NotReadSpan, SessionLine, TimelineNotRead, TimelinePer,
    TimelineReply, TimelineRequest, TimelineRun,
};
use perfy_wire::ui::ErrorCode;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// Longest per-second range: 6 hours (21 600 runs at most before the cap).
pub const MAX_SECOND_RANGE_S: i64 = 6 * 3600;
/// Longest per-minute range: 31 days.
pub const MAX_MINUTE_RANGE_S: i64 = 31 * 86_400;

const SECOND_US: i64 = 1_000_000;
const MINUTE_US: i64 = 60 * SECOND_US;

pub(super) fn bad(detail: &str) -> Refusal {
    (ErrorCode::BadRequest, detail.to_owned())
}

pub(super) fn internal(e: impl std::fmt::Display) -> Refusal {
    (ErrorCode::Internal, e.to_string())
}

fn floor(t: Timestamp, unit: i64) -> Timestamp {
    Timestamp::from_micros(t.micros().div_euclid(unit).saturating_mul(unit))
}

fn ceil(t: Timestamp, unit: i64) -> Timestamp {
    let f = floor(t, unit);
    if f == t {
        f
    } else {
        Timestamp::from_micros(f.micros().saturating_add(unit))
    }
}

fn name(text: &str) -> Name {
    Name::cut(text).unwrap_or_else(|| Name::cut("?").unwrap_or_else(|| unreachable!()))
}

pub(super) fn fraction(v: f64) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

pub(super) fn finite(v: Option<f64>) -> Option<f32> {
    v.filter(|x| x.is_finite() && x.abs() <= f64::from(f32::MAX))
        .map(|x| x as f32)
}

fn workload_code(w: Option<u8>) -> Option<u8> {
    w.filter(|c| Workload::from_code(*c).is_some())
}

fn tag_names(tags: Tags) -> Vec<Name> {
    tags.iter().take(MAX_TAGS).map(|t| name(t.name())).collect()
}

pub(super) fn shares(top: &[(String, f64)]) -> Vec<Share> {
    top.iter()
        .take(MAX_TOP)
        .map(|(image, share)| Share {
            name: Line::cut(image),
            share: fraction(*share),
        })
        .collect()
}

pub(super) fn resource(kind: u8, entity: &str) -> Name {
    match (record::kind_of_code(kind), EntityKey::parse(entity)) {
        (Some(k), Ok(e)) => name(&crate::timeline::resource_label(k, &e)),
        _ => name("?"),
    }
}

fn label_state(s: State) -> Option<LabelState> {
    LabelState::from_code(s.code())
}

/// The runs of per-second labels.
fn second_runs(labels: &[StoredLabel], workload: Option<u8>) -> Vec<TimelineRun> {
    let mut out = Vec::new();
    for range in crate::timeline::second_runs(labels) {
        let run = &labels[range];
        let (Some(first), Some(last)) = (run.first(), run.last()) else {
            continue;
        };
        let Some(state) = first.state.and_then(label_state) else {
            continue;
        };
        let w = first.workload.map(Workload::code);
        if workload.is_some() && w != workload {
            continue;
        }
        let confidences: Vec<f64> = run.iter().filter_map(|l| l.confidence).collect();
        let confidence = (!confidences.is_empty())
            .then(|| fraction(confidences.iter().sum::<f64>() / confidences.len() as f64));
        out.push(TimelineRun {
            from: first.t,
            to: Timestamp::from_micros(last.t.micros().saturating_add(SECOND_US)),
            seconds: u32::try_from(run.len()).unwrap_or(u32::MAX),
            state,
            limiter: first
                .dominant()
                .map(|d| name(&crate::timeline::resource_label(d.kind, &d.entity))),
            also_on: first
                .on()
                .filter(|r| r.role != Some(record::Role::Dominant))
                .take(MAX_ALSO_ON)
                .map(|r| name(&crate::timeline::resource_label(r.kind, &r.entity)))
                .collect(),
            workload: w,
            confidence,
            reason: first.reason.map(|r| name(r.name())),
            tags: tag_names(first.tags),
        });
    }
    out
}

/// The main label of a minute: its combo with the most seconds (ties: the lower combo).
fn main_combo(b: &perfy_store::label_rollup::LabelBucket) -> Option<Combo> {
    let mut combos = b.combos.clone();
    combos.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    combos.first().map(|(c, _)| *c)
}

fn combo_limiter(r: &LabelRollup, c: &Combo) -> Option<Name> {
    let (kind, entity) = r.resources.get(c.dominant?)?;
    let kind = record::resource_metric(&format!("label.role.{kind}")).map(|(k, _)| k)?;
    let entity = EntityKey::parse(entity).ok()?;
    Some(name(&crate::timeline::resource_label(kind, &entity)))
}

/// A run of minutes being built.
struct MinuteRun {
    key: (u8, Option<Name>, Option<u8>),
    from: Timestamp,
    to: Timestamp,
    seconds: u32,
    confidence: (f64, u32),
    tags: BTreeMap<u8, u32>,
}

impl MinuteRun {
    fn finish(self) -> Option<TimelineRun> {
        let state = State::from_code(self.key.0).and_then(label_state)?;
        let mut tags: Vec<(u8, u32)> = self.tags.into_iter().collect();
        tags.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let tags = tags
            .iter()
            .filter_map(|(bit, _)| {
                perfy_analyze::label::Tag::all()
                    .iter()
                    .find(|t| **t as u8 == *bit)
            })
            .take(MAX_TAGS)
            .map(|t| name(t.name()))
            .collect();
        Some(TimelineRun {
            from: self.from,
            to: self.to,
            seconds: self.seconds.max(1),
            state,
            limiter: self.key.1,
            also_on: Vec::new(),
            workload: self.key.2,
            confidence: (self.confidence.1 > 0)
                .then(|| fraction(self.confidence.0 / f64::from(self.confidence.1))),
            reason: None,
            tags,
        })
    }
}

/// The runs of the L1 label rollups of `[from, to)` (whole minutes).
fn minute_runs(
    days: &[LabelRollup],
    from: Timestamp,
    to: Timestamp,
    workload: Option<u8>,
) -> Vec<TimelineRun> {
    let mut out = Vec::new();
    let mut open: Option<MinuteRun> = None;
    for r in days {
        for b in &r.buckets {
            let start = r.bucket_start(b);
            if start < from || start >= to || b.seconds == 0 {
                continue;
            }
            let Some(c) = main_combo(b) else { continue };
            let key = (c.state, combo_limiter(r, &c), workload_code(c.workload));
            if workload.is_some() && key.2 != workload {
                if let Some(run) = open.take().and_then(MinuteRun::finish) {
                    out.push(run);
                }
                continue;
            }
            let end =
                Timestamp::from_micros(start.micros().saturating_add(MINUTE_US).min(to.micros()));
            let seconds = b.seconds.min(60);
            let confidence = b
                .mean_confidence()
                .map_or((0.0, 0), |c| (c * f64::from(seconds), seconds));
            match &mut open {
                Some(run) if run.key == key && run.to == start => {
                    run.to = end;
                    run.seconds = run.seconds.saturating_add(seconds);
                    run.confidence.0 += confidence.0;
                    run.confidence.1 = run.confidence.1.saturating_add(confidence.1);
                    // Item 447 (BC-66): stored counts, at most a minute per bucket; the sum saturates.
                    for (bit, n) in &b.tags {
                        let sum = run.tags.entry(*bit).or_default();
                        *sum = sum.saturating_add((*n).min(60));
                    }
                }
                _ => {
                    if let Some(run) = open.take().and_then(MinuteRun::finish) {
                        out.push(run);
                    }
                    open = Some(MinuteRun {
                        key,
                        from: start,
                        to: end,
                        seconds,
                        confidence,
                        tags: b.tags.iter().map(|(bit, n)| (*bit, (*n).min(60))).collect(),
                    });
                }
            }
        }
    }
    if let Some(run) = open.and_then(MinuteRun::finish) {
        out.push(run);
    }
    out
}

pub(super) fn left_out(total: usize, kept: usize) -> u32 {
    u32::try_from(total.saturating_sub(kept)).unwrap_or(u32::MAX)
}

/// The last `max` entries of `list` (in time order), the older ones dropped.
fn keep_newest<T>(list: &mut Vec<T>, max: usize) {
    if list.len() > max {
        list.drain(..list.len() - max);
    }
}

/// H3-02 (BC-1056): the note of a workload filter: the time of the other workloads and of idle seconds in the
/// range, which the reply leaves out although it was recorded.
pub(crate) fn other_workloads_note(workload: u8, other_us: i64) -> String {
    let name = Workload::from_code(workload)
        .map_or("this workload", perfy_analyze::advice::words::workload_name);
    format!(
        "Only {name} is shown: {} of other workloads or idle time in the range are left out by the filter \
         (recorded, not gaps)",
        super::sessions_wire::span(u64::try_from(other_us).unwrap_or(0))
    )
}

/// H3-01 (BC-1056): `runs` (in time order, not overlapping) as at most `max` runs that cover the same time. Over
/// the cap, runs that touch (one ends where the next starts) and start in the same bin of `width` counted from the
/// epoch are merged into one run under the label of its run with the most seconds (ties: the earliest), with the
/// seconds summed and the confidence weighted by seconds. `width` is the least of two, four, eight... `unit`s that
/// splits `range` into at most `max` bins, doubled again while separate stretches keep the runs over the cap. A gap
/// between runs is never bridged, so it is still drawn as not recorded. The second value is the width used, `None`
/// when the runs fitted; more separate stretches than `max` stay over the cap (the caller cuts).
///
/// Item 238 (BC-1801): the bins were counted from the request's start and the width chosen from the number of runs,
/// so each round of a live range moved the bins and could change the width: a merged run's label and confidence
/// changed for the same past seconds. Bins on the epoch and a width from the range's length keep them while the
/// range keeps its length.
pub(crate) fn coalesce(
    runs: Vec<TimelineRun>,
    range: (Timestamp, Timestamp),
    unit: i64,
    max: usize,
) -> (Vec<TimelineRun>, Option<i64>) {
    if runs.len() <= max {
        return (runs, None);
    }
    let span = match (runs.first(), runs.last()) {
        (Some(a), Some(b)) => b.to.micros().saturating_sub(a.from.micros()),
        _ => return (runs, None),
    };
    let bin = |t: Timestamp, width: i64| t.micros().div_euclid(width.max(1));
    let groups = |width: i64| -> Vec<std::ops::Range<usize>> {
        let mut out: Vec<std::ops::Range<usize>> = Vec::new();
        for (i, r) in runs.iter().enumerate() {
            let joins = i
                .checked_sub(1)
                .and_then(|p| runs.get(p))
                .is_some_and(|p| p.to == r.from && bin(p.from, width) == bin(r.from, width));
            match out.last_mut() {
                Some(g) if joins => g.end = i + 1,
                _ => out.push(i..i + 1),
            }
        }
        out
    };
    let length = range.1.micros().saturating_sub(range.0.micros());
    let bins = i64::try_from(max.max(1)).unwrap_or(i64::MAX);
    let mut width = unit.max(1).saturating_mul(2);
    while length.saturating_add(width.saturating_sub(1)) / width > bins && width <= length {
        width = width.saturating_mul(2);
    }
    let mut found = groups(width);
    while found.len() > max && width <= span {
        width = width.saturating_mul(2);
        found = groups(width);
    }
    let merged = found
        .into_iter()
        .filter_map(|g| merge_runs(runs.get(g)?))
        .collect();
    (merged, Some(width))
}

/// One run for `group` (touching runs): the label of its run with the most seconds.
fn merge_runs(group: &[TimelineRun]) -> Option<TimelineRun> {
    let (first, last) = (group.first()?, group.last()?);
    let main = group
        .iter()
        .enumerate()
        .max_by(|(i, a), (j, b)| a.seconds.cmp(&b.seconds).then(j.cmp(i)))
        .map(|(_, r)| r)?;
    let seconds = group
        .iter()
        .map(|r| r.seconds)
        .fold(0u32, u32::saturating_add);
    let (sum, n) = group
        .iter()
        .filter_map(|r| {
            r.confidence
                .map(|c| (f64::from(c) * f64::from(r.seconds), r.seconds))
        })
        .fold((0.0, 0u32), |(s, n), (c, k)| (s + c, n.saturating_add(k)));
    Some(TimelineRun {
        from: first.from,
        to: last.to,
        seconds: seconds.max(1),
        confidence: (n > 0).then(|| fraction(sum / f64::from(n))),
        ..main.clone()
    })
}

/// The `Timeline` reply.
pub fn timeline(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    req: &TimelineRequest,
) -> Result<TimelineReply, Refusal> {
    let (from, to) = checked_range(req)?;
    let view = open_shared(db, shared)?;
    reply(&view, req, from, to).map(|(r, _)| r)
}

/// The `TimelineNotRead` reply (protocol 10, item 531): the `Timeline` reply and the spans of its range whose stored
/// labels were not read, from the same reads ([`not_read_spans`]).
pub fn timeline_not_read(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    req: &TimelineRequest,
) -> Result<TimelineNotRead, Refusal> {
    let (from, to) = checked_range(req)?;
    let view = open_shared(db, shared)?;
    let (reply, unread) = reply(&view, req, from, to)?;
    let (not_read, not_read_left_out) = not_read_spans(&unread, (reply.from, reply.to));
    Ok(TimelineNotRead {
        reply,
        not_read,
        not_read_left_out,
    })
}

/// Item 531 (BC-977): `unread` as a reply's not-read spans: within `range`, merged where they overlap or touch (a
/// merged span is quarantined only when each of its parts is), in time order; the newest [`MAX_NOT_READ`] (the range's
/// live end, as for runs), with the count of the others.
pub(crate) fn not_read_spans(
    unread: &[UnreadSpan],
    range: (Timestamp, Timestamp),
) -> (Vec<NotReadSpan>, u32) {
    not_read_spans_at_most(unread, range, MAX_NOT_READ)
}

/// [`not_read_spans`] with at most `max` spans kept: item 585's chart replies keep
/// [`perfy_wire::ui::MAX_SERIES_NOT_READ`] per series.
pub(crate) fn not_read_spans_at_most(
    unread: &[UnreadSpan],
    (from, to): (Timestamp, Timestamp),
    max: usize,
) -> (Vec<NotReadSpan>, u32) {
    let mut parts: Vec<(i64, i64, bool)> = unread
        .iter()
        .map(|u| {
            (
                u.from.max(from.micros()),
                u.to.min(to.micros()),
                u.quarantined,
            )
        })
        .filter(|(a, b, _)| a < b)
        .collect();
    parts.sort_by_key(|p| (p.0, p.1));
    let mut merged: Vec<(i64, i64, bool)> = Vec::new();
    for (a, b, q) in parts {
        match merged.last_mut() {
            Some(last) if a <= last.1 => {
                last.1 = last.1.max(b);
                last.2 = last.2 && q;
            }
            _ => merged.push((a, b, q)),
        }
    }
    let total = merged.len();
    keep_newest(&mut merged, max);
    let spans: Vec<NotReadSpan> = merged
        .into_iter()
        .map(|(a, b, q)| NotReadSpan {
            from: Timestamp::from_micros(a),
            to: Timestamp::from_micros(b),
            cause: if q {
                NotReadCause::Quarantined
            } else {
                NotReadCause::Undecodable
            },
        })
        .collect();
    let left = left_out(total, spans.len());
    (spans, left)
}

/// The range of `req` widened to whole seconds or minutes, within 2000-2200 UTC and the length its resolution allows.
fn checked_range(req: &TimelineRequest) -> Result<(Timestamp, Timestamp), Refusal> {
    let (unit, max_s) = match req.per {
        TimelinePer::Second => (SECOND_US, MAX_SECOND_RANGE_S),
        TimelinePer::Minute => (MINUTE_US, MAX_MINUTE_RANGE_S),
    };
    let (from, to) = (floor(req.from, unit), ceil(req.to, unit));
    if !perfy_store::query::range_is_valid(from, to) {
        return Err(bad(
            "the range must lie within 2000-01-01 and 2200-01-01 UTC",
        ));
    }
    if to.micros().saturating_sub(from.micros()) > max_s.saturating_mul(SECOND_US) {
        return Err(bad(match req.per {
            TimelinePer::Second => "a timeline per second covers at most 6 hours",
            TimelinePer::Minute => "a timeline per minute covers at most 31 days",
        }));
    }
    Ok((from, to))
}

/// The runs of a reply over `range` within [`MAX_RUNS`]. H3-01 (BC-1056): over the cap, neighbouring runs are merged
/// ([`coalesce`]), so the whole range stays covered, and a note in `notes` says so in the words of
/// `perfy_wire::timeline::merged_runs_note`, which `perfy export` reads back (item 577, BC-3526). More separate
/// stretches of data than the cap: the newest are kept (the range's live end).
fn capped_runs(
    runs: Vec<TimelineRun>,
    range: (Timestamp, Timestamp),
    unit: i64,
    notes: &mut Vec<String>,
) -> Vec<TimelineRun> {
    let runs_total = runs.len();
    let (mut runs, width) = coalesce(runs, range, unit, MAX_RUNS);
    if let Some(width) = width {
        notes.push(perfy_wire::timeline::merged_runs_note(
            runs_total,
            &super::sessions_wire::span(u64::try_from(width).unwrap_or(0)),
            runs.len(),
        ));
    }
    if runs.len() > MAX_RUNS {
        runs.drain(..runs.len() - MAX_RUNS);
    }
    runs
}

/// The reply of `req` over `[from, to)` (whole units) and the spans of the range whose stored labels were not read
/// (item 531): per second, the blocks of the runs' label series that do not decode, in place or moved to quarantine
/// (item 514), cut to their ticks ([`crate::timeline::StoredRead::left_out`]); per minute, the minutes the label rollups leave out for such a block
/// ([`crate::timeline::minute_unread`], item 529).
fn reply(
    view: &StoreView,
    req: &TimelineRequest,
    from: Timestamp,
    to: Timestamp,
) -> Result<(TimelineReply, Vec<UnreadSpan>), Refusal> {
    let mut notes = Vec::new();
    let unread: Vec<UnreadSpan>;
    // H3-02 (BC-1056): the runs of every workload are built, then filtered, so that the time of the other
    // workloads is known and named (it is recorded, not a gap).
    let (all_runs, unit) = match req.per {
        TimelinePer::Second => {
            // Item 514 (BC-3321): the runs' fields only, so that a block of another label series that does not decode
            // leaves the runs whole.
            let read = crate::timeline::stored_fields(view, (from, to), crate::timeline::run_field)
                .map_err(internal)?;
            // Item 514 (BC-977): the seconds of a stored label block that does not decode are unknown, not unlabelled.
            // Item 531 (BC-3577): those of its ticks, which the note names as the spans do.
            unread = read.left_out(view).map_err(internal)?;
            notes.extend(crate::timeline::unread_text(&unread));
            (second_runs(&read.labels, None), SECOND_US)
        }
        TimelinePer::Minute => {
            let read = view.label_rollups(Level::L1, from, to).map_err(internal)?;
            if !read.corrupt_days.is_empty() {
                notes.push(format!(
                    "{} stored day(s) of label rollups could not be read and were recomputed",
                    read.corrupt_days.len()
                ));
            }
            // Item 531 (BC-3492): the minutes the rollups leave out for a label block whose samples are unknown.
            unread = crate::timeline::minute_unread(view, &read, (from, to)).map_err(internal)?;
            notes.extend(crate::timeline::unread_text(&unread));
            (minute_runs(&read.days, from, to, None), MINUTE_US)
        }
    };
    let runs: Vec<TimelineRun> = match req.workload {
        None => all_runs,
        Some(w) => {
            let (kept, other): (Vec<TimelineRun>, Vec<TimelineRun>) =
                all_runs.into_iter().partition(|r| r.workload == Some(w));
            let other_us: i64 = other
                .iter()
                .map(|r| r.to.micros().saturating_sub(r.from.micros()))
                .fold(0, i64::saturating_add);
            if other_us > 0 {
                notes.push(other_workloads_note(w, other_us));
            }
            kept
        }
    };
    let runs_total = runs.len();
    let runs = capped_runs(runs, (from, to), unit, &mut notes);
    let episodes = view.episodes(from, to).map_err(internal)?;
    // Item 597 (BC-911): the store reads the newest rows of the range; the older ones are counted apart from
    // `episodes_left_out` (which counts the rows read and not sent) and named in a note.
    if episodes.left_out > 0 {
        notes.push(crate::timeline::rows_cap_note(
            "episodes",
            episodes.left_out,
        ));
    }
    if !episodes.corrupt.is_empty() {
        notes.push(format!(
            "{} episode row(s) could not be read",
            episodes.corrupt.len()
        ));
    }
    let mut episode_lines: Vec<EpisodeLine> = episodes
        .rows
        .iter()
        .filter(|e| req.workload.is_none() || e.workload == req.workload)
        .map(|e| EpisodeLine {
            start: e.start,
            end: e.end.max(e.start),
            resource: resource(e.resource, &e.entity),
            sustained: e.sustained,
            confidence: fraction(e.confidence),
            workload: workload_code(e.workload),
            tags: tag_names(Tags::from_bits(e.tags)),
            top: shares(&e.top),
        })
        .collect();
    let episodes_total = episode_lines.len();
    // H3-01: over the cap, the newest episodes and sessions are kept (the Timeline follows live data).
    keep_newest(&mut episode_lines, MAX_EPISODES);
    let sessions = view.sessions(from, to).map_err(internal)?;
    if sessions.left_out > 0 {
        notes.push(crate::timeline::rows_cap_note(
            "sessions",
            sessions.left_out,
        ));
    }
    if !sessions.corrupt.is_empty() {
        notes.push(format!(
            "{} session row(s) could not be read",
            sessions.corrupt.len()
        ));
    }
    let mut session_lines: Vec<SessionLine> = sessions
        .rows
        .iter()
        .filter(|s| req.workload.is_none_or(|w| s.workload == w))
        .filter(|s| Workload::from_code(s.workload).is_some())
        .map(|s| {
            let mut limiters = s.limiters.clone();
            limiters.sort_by_key(|l| std::cmp::Reverse(l.2));
            SessionLine {
                start: s.start,
                end: s.end.max(s.start),
                workload: s.workload,
                seconds: s.seconds,
                limiters: limiters
                    .iter()
                    .take(MAX_SESSION_LIMITERS)
                    .map(|(k, e, n)| NameSeconds {
                        name: resource(*k, e),
                        seconds: *n,
                    })
                    .collect(),
                top: shares(&s.top),
                fps_p50: finite(s.fps_p50),
                fps_p1: finite(s.fps_p1),
            }
        })
        .collect();
    let sessions_total = session_lines.len();
    keep_newest(&mut session_lines, MAX_EPISODES);
    let (events, events_note) = super::advice_wire::events(view, from, to)?;
    notes.extend(events_note);
    let reply = TimelineReply {
        from,
        to,
        per: req.per,
        workload: req.workload,
        runs_left_out: left_out(runs_total, runs.len()),
        runs,
        episodes_left_out: left_out(episodes_total, episode_lines.len()),
        episodes: episode_lines,
        sessions_left_out: left_out(sessions_total, session_lines.len()),
        sessions: session_lines,
        events,
        notes: kept_notes(notes),
    };
    Ok((reply, unread))
}

/// The reply's notes within [`MAX_TIMELINE_NOTES`]. Item 597 (BC-911): the notes the window and `perfy export` take
/// back from their text (`perfy_wire::advice::is_read_back`: the events refused and left out by the cap, the merged
/// runs) keep their place, the others are cut from the last back; the events notes come last, so a plain cut left
/// them out first, and the window then took the list of changes as complete (H3-07).
fn kept_notes(notes: Vec<String>) -> Vec<Line> {
    perfy_wire::advice::capped_keeping(
        notes.into_iter().map(|n| {
            let keep = if perfy_wire::advice::is_read_back(&n) {
                perfy_wire::advice::Keep::First
            } else {
                perfy_wire::advice::Keep::No
            };
            (n, keep)
        }),
        MAX_TIMELINE_NOTES,
    )
}

/// The `Explain` reply for the second of `at`.
pub fn explain(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    at: Timestamp,
) -> Result<ExplainReply, Refusal> {
    let at = floor(at, SECOND_US);
    let from = Timestamp::from_micros(
        at.micros()
            .saturating_sub(crate::recompute::WARM_UP_SECONDS.saturating_mul(SECOND_US)),
    );
    if !perfy_store::query::range_is_valid(
        from,
        Timestamp::from_micros(at.micros().saturating_add(SECOND_US)),
    ) {
        return Err(bad(
            "the second must lie within 2000-01-01 and 2200-01-01 UTC",
        ));
    }
    let view = open_shared(db, shared)?;
    let (cfg, note) = crate::query::explain_config(db);
    // A second without stored data, or one whose process rows (item 513), other measurements or thinning label (item
    // 528) were not read: the service answered, from what the store holds; the window words each itself.
    let text = crate::timeline::render_explain(&view, at, &cfg).map_err(|e| {
        if e.starts_with("no stored data")
            || e.starts_with(crate::timeline::NOT_READ)
            || e.starts_with(crate::timeline::MEASUREMENTS_NOT_READ)
            || e.starts_with(crate::timeline::LABELS_NOT_READ)
        {
            (ErrorCode::BadRequest, e)
        } else {
            internal(e)
        }
    })?;
    // The note of a rejected `config.toml` carries the parser's text; the reply names the fact only.
    let note = note.map(|_| {
        "note: config.toml could not be read; the explanation uses the compiled defaults".to_owned()
    });
    let lines = text.lines().map(str::to_owned).chain(note);
    Ok(ExplainReply {
        at,
        from,
        lines: capped(lines, MAX_EXPLAIN_LINES),
    })
}

#[cfg(test)]
#[path = "timeline_wire_tests.rs"]
mod tests;
