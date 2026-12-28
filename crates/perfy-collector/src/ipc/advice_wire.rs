//! `Advice` and `Compare` over the pipe (v2, M7b.5; ipc.md §6.3): the analysis results of
//! [`crate::advice_cmd`] and [`crate::compare_cmd`] as the bounded wire documents of `perfy_wire::advice`.
//! Texts are cut at their cap and lists capped with a "... and n more" line; the client escapes every string.

use super::handlers::{Refusal, open_shared};
use perfy_analyze::advice::workload_rules::{
    Phase, Purchase, PurchaseStatus, TelemetryItem, WorkloadAdvice, resource_text,
};
use perfy_analyze::advice::{self, Advice, Cost, Item, Severity, State};
use perfy_analyze::compare::{Comparison, Estimate};
use perfy_analyze::label::ConfidenceClass;
use perfy_analyze::workload::Workload;
use perfy_model::change::{ChangeEvent, ChangeTier, tiers as change_tiers};
use perfy_model::time::Timestamp;
use perfy_store::event::Event;
use perfy_store::shared_open::SharedOpenBlock;
use perfy_store::view::StoreView;
use perfy_wire::advice::{
    self as wa, AdviceItem, AdviceReply, CompareReply, CompareRequest, EstimateLine, EventLine,
    EvidenceLine, ItemConfidence, ItemCost, ItemSeverity, ItemState, Keep, LimiterPair, Line,
    MAX_COMPARE_SPAN_US, MetricLine, Share, SideLine, WorkloadBlock, capped, capped_keeping,
};
use perfy_wire::ui::ErrorCode;
use std::path::Path;
use std::sync::Arc;

/// Times outside this range are refused (as `QuerySeries` ranges, BC-66).
const RANGE_US: (i64, i64) = (946_684_800_000_000, 7_258_118_400_000_000);

fn in_range(t: Timestamp) -> bool {
    (RANGE_US.0..RANGE_US.1).contains(&t.micros())
}

fn cost(c: Cost) -> ItemCost {
    match c {
        Cost::Free => ItemCost::Free,
        Cost::Low => ItemCost::Low,
        Cost::Medium => ItemCost::Medium,
        Cost::High => ItemCost::High,
    }
}

fn confidence(c: ConfidenceClass) -> ItemConfidence {
    match c {
        ConfidenceClass::Low => ItemConfidence::Low,
        ConfidenceClass::Medium => ItemConfidence::Medium,
        ConfidenceClass::High => ItemConfidence::High,
    }
}

fn line(t: &str) -> Line {
    Line::cut(t)
}

/// A day-0 item.
pub fn day0_item(i: &Item) -> AdviceItem {
    let state = match i.state {
        State::Alert => ItemState::Alert,
        State::Advised => ItemState::Advised,
        State::Watching { .. } => ItemState::Watching,
        State::Ok => ItemState::Ok,
        State::NotApplicable => ItemState::NotApplicable,
        State::InsufficientEvidence => ItemState::InsufficientEvidence,
    };
    AdviceItem {
        id: line(&i.name()),
        // T5-09: the check after the rule's title, so that two items of one rule never share a title.
        title: line(&i.card_title()),
        state,
        state_text: line(&i.state.text()),
        severity: Some(match i.severity {
            Severity::Info => ItemSeverity::Info,
            Severity::Warning => ItemSeverity::Warning,
            Severity::Critical => ItemSeverity::Critical,
        }),
        cost: i.cost.map(cost),
        // T5-07 (BC-3122): no confidence for an item that concludes nothing (a D3 whose BAR state is not known keeps
        // its GPU kind's confidence inside the analysis).
        confidence: i.confidence.filter(|_| i.concludes()).map(confidence),
        score: None,
        summary: line(&i.summary),
        evidence: evidence(&i.evidence),
        missing: capped(i.missing.iter().cloned(), wa::MAX_MISSING),
        after: capped(i.after.iter().map(|r| r.code().to_owned()), wa::MAX_AFTER),
        actions: capped(i.actions.iter().cloned(), wa::MAX_ACTIONS),
        purchase: None,
        ceiling: i.ceiling.as_deref().map(line),
        sources: Vec::new(),
        notes: capped(i.notes.iter().cloned(), wa::MAX_NOTES),
    }
}

fn evidence(e: &[advice::Evidence]) -> Vec<EvidenceLine> {
    let mut out: Vec<EvidenceLine> = e
        .iter()
        .take(wa::MAX_EVIDENCE.saturating_sub(1))
        .map(|e| EvidenceLine {
            source: line(&e.source.text()),
            value: line(&e.value),
        })
        .collect();
    match e.len() {
        n if n == wa::MAX_EVIDENCE => {
            if let Some(last) = e.last() {
                out.push(EvidenceLine {
                    source: line(&last.source.text()),
                    value: line(&last.value),
                });
            }
        }
        n if n > wa::MAX_EVIDENCE => out.push(EvidenceLine {
            source: line("more evidence"),
            value: line(&format!("... and {} more", n.saturating_sub(out.len()))),
        }),
        _ => {}
    }
    out
}

/// A telemetry item.
pub fn telemetry_item(i: &TelemetryItem) -> AdviceItem {
    AdviceItem {
        id: line(i.rule.id()),
        title: line(i.title()),
        state: match i.phase {
            Phase::Advised => ItemState::Advised,
            Phase::Ok => ItemState::Ok,
            Phase::EarlySignal => ItemState::EarlySignal,
            Phase::InsufficientEvidence => ItemState::InsufficientEvidence,
        },
        state_text: line(i.phase.text()),
        severity: None,
        cost: i.cost().map(cost),
        // T5-07: an item that concludes nothing has no confidence on the page.
        confidence: (i.phase != Phase::InsufficientEvidence).then(|| confidence(i.confidence)),
        score: Some(i.score as f32).filter(|s| s.is_finite()),
        summary: line(&i.summary),
        evidence: evidence(&i.evidence),
        missing: capped(i.missing.iter().cloned(), wa::MAX_MISSING),
        after: capped(i.after.iter().cloned(), wa::MAX_AFTER),
        actions: capped(i.actions.iter().cloned(), wa::MAX_ACTIONS),
        purchase: i.purchase.as_ref().map(purchase_text),
        ceiling: i.ceiling.as_deref().map(line),
        sources: capped(i.sources.iter().cloned(), wa::MAX_SOURCES),
        notes: capped(i.notes.iter().cloned(), wa::MAX_NOTES),
    }
}

/// The purchase line of a telemetry item (T5-13), after the page's "Purchase, ": its cost first, then when it applies
/// and what to buy: "high cost, only if the limit remains after the free fixes: a GPU of the 24 GB VRAM class",
/// "high cost, after Memory profile (EXPO): ...", "medium cost: ...".
fn purchase_text(p: &Purchase) -> Line {
    let cost = advice::Cost::phrase(p.cost);
    line(&match &p.status {
        PurchaseStatus::Advised => format!("{cost}: {}", p.text),
        status => format!("{cost}, {}: {}", status.text(), p.text),
    })
}

fn items<T>(list: &[T], max: usize, f: impl Fn(&T) -> AdviceItem) -> Vec<AdviceItem> {
    list.iter().take(max).map(f).collect()
}

fn workloads(w: &WorkloadAdvice) -> Vec<WorkloadBlock> {
    w.sections
        .iter()
        .take(wa::MAX_WORKLOADS)
        .map(|s| WorkloadBlock {
            workload: s.workload.code(),
            sessions: u32::try_from(s.sessions).unwrap_or(u32::MAX),
            seconds: s.seconds,
            days: u32::try_from(s.days).unwrap_or(u32::MAX),
            confidence: s.confidence.map(|c| c as f32).filter(|c| c.is_finite()),
            // 249: with the days the sessions must span ("... on ≥ 2 days"); the window reads both forms.
            minimum: s.minimum.map(|m| line(&m.full_text(s.workload))),
            minimum_met: s.minimum_met,
            states: s
                .states
                .iter()
                .take(wa::MAX_STATES)
                .map(|(st, x)| Share {
                    name: line(st.name()),
                    share: *x as f32,
                })
                .collect(),
            limiters: s
                .limiters
                .iter()
                .take(wa::MAX_LIMITERS)
                .map(|(r, x)| Share {
                    name: line(&resource_text(r)),
                    share: *x as f32,
                })
                .collect(),
            fps_p50: s.fps.map(|f| f.0 as f32),
            fps_p1: s.fps.map(|f| f.1 as f32),
            items: items(&s.items, wa::MAX_WORKLOAD_ITEMS, telemetry_item),
        })
        .collect()
}

/// The change events, annotations and runs of `[from, to]`, oldest first. The SID stored with an annotation or
/// mark is never sent.
///
/// Over [`wa::MAX_EVENTS`] (D11, DEC-134, proposals P2 cap fix (i); BC-820), the list keeps the most important
/// events, not the newest: every setting and device change and every annotation of the window first, then the
/// runs, then the newest minor changes (`perfy_model::change`), each tier newest first.
///
/// A window with more than `perfy_store::event::MAX_EVENT_ROWS` event rows is read from its newest rows; the
/// second value then holds the note saying so. H3-07 (BC-1055): when the cap leaves events out, it holds a note
/// with their number too (an input line of the Advice reply, a note of the Timeline reply), so a list is never
/// read as complete. Item 519 (BC-3329): so do the rows the read refused
/// ([`super::sessions_wire::refused_events_notes`]).
pub(crate) fn events(
    view: &StoreView,
    from: Timestamp,
    to: Timestamp,
) -> Result<(Vec<EventLine>, Vec<String>), Refusal> {
    let read = view.events_read(from, to).map_err(internal)?;
    let mut notes = Vec::new();
    if read.left_out > 0 {
        notes.push(super::sessions_wire::events_note(read.left_out));
    }
    notes.extend(super::sessions_wire::refused_events_notes(&read));
    let (lines, left_out) = select_events(&read.events);
    if left_out > 0 {
        // H3-07: the note of the changes, notes and runs the cap left out, in the words the window reads back
        // (item 577, BC-3526).
        notes.push(wa::capped_events_note(
            u64::try_from(left_out).unwrap_or(u64::MAX),
        ));
    }
    Ok((lines, notes))
}

/// The `perfy run` results (stop marks with their result, the run lines) kept ahead of the annotations under the
/// cap (H3-07): the newest of them, so that Compare's run labels cannot be pushed out by notes (any pipe user may
/// store up to 1000 a day).
pub(crate) const RESERVED_RUNS: usize = 32;

/// The rank of an event under the cap: 0 settings and device changes (and the store's own events), 1 the newest
/// [`RESERVED_RUNS`] runs, 2 annotations, 3 the other runs, 4 minor changes. Annotations rank after
/// settings because any pipe user may store up to 1000 a day, which would otherwise push a BIOS or memory change
/// out of the reply (N2 review L-1), and after the newest runs for the same reason (H3-07).
fn rank(reserved: bool, e: &Event, tier: Option<ChangeTier>) -> u8 {
    match (e, tier) {
        (Event::InventoryChange { .. }, Some(ChangeTier::Minor)) => 4,
        (Event::Mark { .. }, _) if reserved => 1,
        (Event::Mark { .. }, _) => 3,
        (Event::Annotation { .. }, _) => 2,
        _ => 0,
    }
}

/// [`events`] on events already read: the wire lines, at most [`wa::MAX_EVENTS`] of the most important, oldest
/// first, and the number left out.
pub(crate) fn select_events(all: &[Event]) -> (Vec<EventLine>, usize) {
    let mut marks: Vec<(Timestamp, usize)> = all
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            Event::Mark {
                ts, run: Some(_), ..
            } => Some((*ts, i)),
            _ => None,
        })
        .collect();
    marks.sort_unstable_by(|a, b| b.cmp(a));
    let mut reserved = vec![false; all.len()];
    for (_, i) in marks.iter().take(RESERVED_RUNS) {
        if let Some(r) = reserved.get_mut(*i) {
            *r = true;
        }
    }
    select_ranked(
        all,
        wa::MAX_EVENTS,
        &|i, e, tier| rank(reserved.get(i).copied().unwrap_or(false), e, tier),
        line_of,
    )
}

/// The lines `line` gives for `all`, at most `cap` of them by `rank` (lower first; within a rank newest first),
/// oldest first, and the number of lines left out. `rank` sees each event's index in `all` and each inventory
/// change's tier (`perfy_model::change`), computed over every change of `all`.
pub(crate) fn select_ranked(
    all: &[Event],
    cap: usize,
    rank: &dyn Fn(usize, &Event, Option<ChangeTier>) -> u8,
    line: fn(&Event) -> Option<EventLine>,
) -> (Vec<EventLine>, usize) {
    let changes: Vec<(usize, ChangeEvent<'_>)> = all
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            Event::InventoryChange { ts, key, old, new } => Some((
                i,
                ChangeEvent {
                    at_us: ts.micros(),
                    key,
                    old: old.as_deref(),
                    new: new.as_deref(),
                },
            )),
            _ => None,
        })
        .collect();
    let change_list: Vec<ChangeEvent<'_>> = changes.iter().map(|(_, c)| *c).collect();
    let mut tier_of: Vec<Option<ChangeTier>> = vec![None; all.len()];
    for ((i, _), t) in changes.iter().zip(change_tiers(&change_list)) {
        if let Some(slot) = tier_of.get_mut(*i) {
            *slot = Some(t);
        }
    }
    let mut out: Vec<(u8, usize, EventLine)> = all
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let r = rank(i, e, tier_of.get(i).copied().flatten());
            line(e).map(|l| (r, i, l))
        })
        .collect();
    let total = out.len();
    if out.len() > cap {
        out.sort_by_key(|(r, i, l)| (*r, std::cmp::Reverse(l.at), std::cmp::Reverse(*i)));
        out.truncate(cap);
    }
    out.sort_by_key(|(_, i, l)| (l.at, *i));
    let left_out = total.saturating_sub(out.len());
    (out.into_iter().map(|(_, _, l)| l).collect(), left_out)
}

/// The line of a change, an annotation or a run (the events of the Advice and Timeline replies).
pub(crate) fn line_of(e: &Event) -> Option<EventLine> {
    match e {
        Event::InventoryChange { ts, key, old, new } => Some(EventLine {
            at: *ts,
            kind: wa::EventKind::Change,
            text: line(&format!(
                "{key}: {} -> {}",
                old.as_deref().unwrap_or("(absent)"),
                new.as_deref().unwrap_or("(absent)")
            )),
        }),
        Event::Annotation { ts, kind, text, .. } => Some(EventLine {
            at: *ts,
            kind: wa::EventKind::Annotation,
            text: line(&format!(
                "{}: {text}",
                if *kind == 2 { "change" } else { "note" }
            )),
        }),
        Event::Mark {
            ts,
            label,
            run: Some(r),
            ..
        } => Some(EventLine {
            at: *ts,
            kind: wa::EventKind::Run,
            text: line(&format!(
                "{label}: wall {:.1} s, CPU {}, exit code {}",
                r.wall_us as f64 / 1e6,
                r.cpu_us.map_or_else(
                    || "not measured".to_owned(),
                    |c| format!("{:.1} s", c as f64 / 1e6)
                ),
                r.exit_code
            )),
        }),
        _ => None,
    }
}

fn internal(e: impl std::fmt::Display) -> Refusal {
    (ErrorCode::Internal, e.to_string())
}

/// Refuses an advice time outside 2000-2200 UTC (also before the worker takes a request with a time).
pub fn check_at(at: Timestamp) -> Result<(), Refusal> {
    if in_range(at) {
        Ok(())
    } else {
        Err((
            ErrorCode::BadRequest,
            "the advice time lies between 2000 and 2200 UTC".to_owned(),
        ))
    }
}

/// The `Advice` reply as of `at`. With `memo`, the Advice worker's memo of sealed process blocks and the service's
/// clock at the start of the run, the blocks it kept from earlier evaluations are not read again (item 503): the reply
/// is that of an evaluation without it, except after a kept block was damaged in place under the same identity, which
/// the memo then answers as it read it ([`crate::advice_cmd::evaluate_kept`]).
pub fn advice(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    at: Timestamp,
    refresh: Option<&dyn crate::advice_cmd::Refresh>,
    memo: Option<(&Arc<crate::advice_memo::StressMemo>, Timestamp)>,
) -> Result<AdviceReply, Refusal> {
    check_at(at)?;
    let view = open_shared(db, shared)?;
    let e = match memo {
        Some((memo, now)) => crate::advice_cmd::evaluate_kept(&view, at, refresh, memo, now),
        None => crate::advice_cmd::evaluate_fresh(&view, at, refresh),
    }
    .map_err(internal)?;
    reply(&view, &e.day0, &e.workload, &e.inputs, at)
}

fn reply(
    view: &StoreView,
    day0: &Advice,
    w: &WorkloadAdvice,
    inputs: &str,
    at: Timestamp,
) -> Result<AdviceReply, Refusal> {
    let (events, events_note) = events(view, w.from, at)?;
    Ok(AdviceReply {
        at,
        inventory_at: day0.inventory_at,
        from: w.from,
        to: w.to,
        versions: w.versions.iter().copied().take(wa::MAX_VERSIONS).collect(),
        inputs: inputs_lines(inputs, events_note),
        day0: items(day0.items(), wa::MAX_DAY0_ITEMS, day0_item),
        workloads: workloads(w),
        cross: items(&w.cross, wa::MAX_CROSS_ITEMS, telemetry_item),
        events,
    })
}

/// The reply's Inputs lines within [`wa::MAX_INPUTS`]: the lines of the evaluation's `inputs` paragraph, then the
/// notes of its events read. Item 597 (BC-911): the paragraph's last line (D16 to D19, last on purpose, item 410) and
/// the lines the window takes back from their text (`perfy_wire::advice::is_read_back`: the events refused and left
/// out by the cap, the labels line while the relabel runs) keep their place; the others are cut from the last back.
/// Item 559 (BC-820): the platform facts line ([`crate::advice_cmd::PLATFORM_FACTS_LINE`], before the D16-D19 line)
/// keeps its place too. The evaluation writes its optional lines (the samples not read, the stress hours and the like)
/// just before the platform facts line, so that the cut takes the notes of the events read that are not read back,
/// then those optional lines, before any other line of the paragraph (review 559-tests-1); a paragraph still over the
/// cap without them loses its last other lines. Finding inputs-2 (BC-3821, BC-3822): the evaluation escapes the stored
/// texts and read errors it writes (`advice_reads::said`), so none of them starts a line here; and past the room of 15
/// kept lines, the last line and the lines read back ([`Keep::First`]) are kept before the platform facts line
/// ([`Keep::Place`]), never the paragraph's first lines in their stead.
pub(crate) fn inputs_lines(inputs: &str, events_note: Vec<String>) -> Vec<Line> {
    let body: Vec<String> = inputs
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != "Inputs (read-only):")
        .map(str::to_owned)
        .collect();
    let last = body.len().saturating_sub(1);
    capped_keeping(
        body.into_iter()
            .enumerate()
            .map(|(i, l)| (i == last, l))
            .chain(events_note.into_iter().map(|l| (false, l)))
            .map(|(last, l)| {
                let keep = if last || perfy_wire::advice::is_read_back(&l) {
                    Keep::First
                } else if l == crate::advice_cmd::PLATFORM_FACTS_LINE {
                    Keep::Place
                } else {
                    Keep::No
                };
                (l, keep)
            }),
        wa::MAX_INPUTS,
    )
}

fn estimate(e: Option<Estimate>) -> Option<EstimateLine> {
    let e = e?;
    e.mean.is_finite().then(|| EstimateLine {
        n: u32::try_from(e.n).unwrap_or(u32::MAX),
        mean: e.mean,
        lo: e.ci.map(|c| c.0).filter(|x| x.is_finite()),
        hi: e.ci.map(|c| c.1).filter(|x| x.is_finite()),
    })
}

/// The longest `Compare` window (SG3A-F11): the UI asks for at most 30 days; a longer window would load every
/// event of it into memory on a query thread.
pub const MAX_COMPARE_WINDOW_US: i64 = 31 * 86_400_000_000;

/// The `Compare` reply; `log` is the service's ([`crate::compare_cmd::compare`]).
pub fn compare(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    r: &CompareRequest,
    log: &perfy_model::log::Logger,
) -> Result<CompareReply, Refusal> {
    if ![r.a_from, r.a_to, r.b_from, r.b_to]
        .into_iter()
        .all(in_range)
    {
        return Err((
            ErrorCode::BadRequest,
            "compare windows lie between 2000 and 2200 UTC".to_owned(),
        ));
    }
    let longest = [(r.a_from, r.a_to), (r.b_from, r.b_to)]
        .into_iter()
        .map(|(from, to)| to.micros().saturating_sub(from.micros()))
        .max()
        .unwrap_or(0);
    if longest > MAX_COMPARE_WINDOW_US {
        return Err((
            ErrorCode::BadRequest,
            "a compare window is at most 31 days".to_owned(),
        ));
    }
    // H3-04 (BC-1057): every argument error is refused here, so an error of the comparison itself is the store's.
    if r.a_from >= r.a_to || r.b_from >= r.b_to {
        return Err((
            ErrorCode::BadRequest,
            "each compare window must end after it starts".to_owned(),
        ));
    }
    // Item 330 (BC-3328): the two windows, in either order, lie within MAX_COMPARE_SPAN_US, the window's bound too. A
    // comparison reads the inventory snapshots from the first unit of either window to the last
    // (`compare_cmd::reached_read`), so the gap a client chose between them was bounded only by that read's row limit.
    let span = r
        .a_to
        .max(r.b_to)
        .micros()
        .saturating_sub(r.a_from.min(r.b_from).micros());
    if span > MAX_COMPARE_SPAN_US {
        return Err((
            ErrorCode::BadRequest,
            "compare windows lie within 20 years, from the start of the earlier to the end of the later".to_owned(),
        ));
    }
    let workload = match r.workload {
        None => None,
        Some(code) => Some(Workload::from_code(code).ok_or((
            ErrorCode::BadRequest,
            format!("unknown workload code {code}"),
        ))?),
    };
    let view = open_shared(db, shared)?;
    let filter = crate::compare_cmd::Filter {
        workload,
        label: r.label.as_ref().map(|l| l.as_str().to_owned()),
    };
    let c = crate::compare_cmd::compare(
        &view,
        (r.a_from, r.a_to),
        (r.b_from, r.b_to),
        &filter,
        ("A", "B"),
        log,
    )
    .map_err(internal)?;
    Ok(compare_reply(&c))
}

/// A comparison as its wire document.
pub fn compare_reply(c: &Comparison) -> CompareReply {
    let side = |s: &perfy_analyze::compare::SideSummary| SideLine {
        name: line(&s.name),
        from: s.from,
        to: s.to,
        units: u32::try_from(s.units).unwrap_or(u32::MAX),
        seconds: s.seconds,
    };
    CompareReply {
        filter: line(&c.filter),
        a: side(&c.a),
        b: side(&c.b),
        metrics: c
            .metrics
            .iter()
            .take(wa::MAX_METRICS)
            .map(|m| MetricLine {
                name: line(m.metric.name()),
                unit: line(m.metric.unit()),
                higher_better: m.metric.better(),
                a: estimate(m.a),
                b: estimate(m.b),
                diff: m
                    .diff
                    .filter(|d| d.0.is_finite())
                    .map(|(d, ci)| EstimateLine {
                        n: 0,
                        mean: d,
                        lo: ci.map(|c| c.0).filter(|x| x.is_finite()),
                        hi: ci.map(|c| c.1).filter(|x| x.is_finite()),
                    }),
            })
            .collect(),
        limiters: c
            .limiters
            .iter()
            .take(wa::MAX_LIMITERS)
            .map(|(n, a, b)| LimiterPair {
                name: line(n),
                a: *a as f32,
                b: *b as f32,
            })
            .collect(),
        warnings: capped(c.warnings.iter().cloned(), wa::MAX_WARNINGS),
        not_checked: capped(c.not_checked.iter().cloned(), wa::MAX_WARNINGS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_analyze::advice::{Check, Evidence, RuleId};

    fn item(evidence: usize) -> Item {
        let mut i = Item::new(RuleId::D8, Check::DayZero, State::Advised, "x".repeat(5000));
        for n in 0..evidence {
            i.evidence
                .push(Evidence::inventory(&format!("path.{n:03}.dir"), "D:"));
        }
        i
    }

    #[test]
    fn long_evidence_lists_are_cut_with_a_count_of_the_rest() {
        let w = day0_item(&item(40));
        assert_eq!(w.evidence.len(), wa::MAX_EVIDENCE);
        assert_eq!(
            w.evidence.last().map(|e| e.value.as_str()),
            Some("... and 25 more")
        );
        assert!(w.summary.as_str().len() <= wa::MAX_LINE);
        let w = day0_item(&item(wa::MAX_EVIDENCE));
        assert_eq!(w.evidence.len(), wa::MAX_EVIDENCE);
        assert!(w.evidence.iter().all(|e| e.value.as_str() == "D:"));
    }

    /// DEC-206: the cause and when lines reach the wire with the reserved sources, first and in that order, and keep
    /// their place when the list is cut.
    #[test]
    fn cause_and_when_lines_keep_the_reserved_sources_first() {
        let mut i = item(40);
        perfy_analyze::advice::cause::put_first(
            &mut i.evidence,
            [
                Evidence::cause("game.exe 71 % of commit"),
                Evidence::when("once"),
            ],
        );
        let w = day0_item(&i);
        let sources: Vec<&str> = w
            .evidence
            .iter()
            .take(2)
            .map(|e| e.source.as_str())
            .collect();
        assert_eq!(sources, [wa::EVIDENCE_CAUSE, wa::EVIDENCE_WHEN]);
        assert_eq!(w.evidence[0].value.as_str(), "game.exe 71 % of commit");
    }

    fn change(at_s: i64, key: &str, old: &str, new: &str) -> Event {
        Event::InventoryChange {
            ts: Timestamp::from_secs(1_790_000_000 + at_s),
            key: key.to_owned(),
            old: Some(old.to_owned()),
            new: Some(new.to_owned()),
        }
    }

    fn texts(lines: &[EventLine]) -> Vec<&str> {
        lines.iter().map(|l| l.text.as_str()).collect()
    }

    /// D11 (DEC-134), BC-820: a store test. A BIOS update and the EXPO change, older than 300 Game Mode
    /// changes, are still sent under the event cap; the minor changes fill the rest, newest first.
    #[test]
    fn setting_changes_older_than_the_cap_of_minor_changes_are_still_sent() {
        use perfy_model::inventory::{Item, Snapshot};
        use perfy_store::db::{Access, open};
        use perfy_store::writer::{StagePolicy, Writer};
        let dir = perfy_testkit::TestDir::new("advice-wire-events-cap");
        let db = dir.join("perfy.db");
        let conn = open(&db, Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        crate::analytics::tests::no_flush(&w);
        let t0 = 1_790_000_000;
        let snap = |s: i64, bios: &str, speed: &str, game: &str| {
            let items = [
                ("bios.version", bios),
                ("memory.0.speed", speed),
                ("game_mode", game),
            ]
            .iter()
            .map(|(k, v)| Item::new(k, v).expect("item"))
            .collect();
            Snapshot::new(Timestamp::from_secs(t0 + s), items).expect("snapshot")
        };
        w.record_inventory(&snap(0, "1", "4800", "off"))
            .expect("first");
        w.record_inventory(&snap(10, "2", "4800", "off"))
            .expect("bios");
        w.record_inventory(&snap(20, "2", "6000", "off"))
            .expect("expo");
        let minor = wa::MAX_EVENTS + 44;
        // 20 minutes apart: a fact that changes more than 4 times an hour would flap and wait (decision 491).
        for n in 0..minor {
            let game = if n % 2 == 0 { "on" } else { "off" };
            w.record_inventory(&snap(100 + n as i64 * 1200, "2", "6000", game))
                .expect("game mode");
        }
        drop(w);
        let view = StoreView::open(&db).expect("view");
        let (lines, notes) = events(
            &view,
            Timestamp::from_secs(t0),
            Timestamp::from_secs(t0 + 30 * 86_400),
        )
        .expect("events");
        assert_eq!(lines.len(), wa::MAX_EVENTS);
        // H3-07 (BC-1055): the cap says how many it left out.
        assert!(
            notes.len() == 1
                && notes.iter().all(|n| n.ends_with(&format!(
                    "more change(s), note(s) and run mark(s) of the range are not listed (at most {} are: \
                     setting and device changes first, then the newest runs, notes and other changes)",
                    wa::MAX_EVENTS
                ))),
            "{notes:?}"
        );
        // Item 577 (BC-3526): the window reads the number back from the note's words.
        assert_eq!(
            notes
                .iter()
                .map(|n| wa::capped_events_in_note(n))
                .sum::<u64>(),
            46,
            "{notes:?}"
        );
        assert_eq!(
            texts(&lines).get(..2),
            Some(&["bios.version: 1 -> 2", "memory.0.speed: 4800 -> 6000"][..])
        );
        assert!(lines.windows(2).all(|p| p[0].at <= p[1].at), "oldest first");
        let newest = Timestamp::from_secs(t0 + 100 + (minor as i64 - 1) * 1200);
        assert_eq!(lines.last().map(|l| l.at), Some(newest));
    }

    /// Item 519 (BC-3329, 519-correctness-2): the event list of the Advice and Timeline replies comes with a note of
    /// the rows its read refused, with the reason of the newest (by id): an annotation that ends before it starts and
    /// a newer mark whose bits do not decode, both of the range, and apart a disk-full row before the range that does
    /// not decode. The change that decodes is still listed.
    #[test]
    fn the_rows_the_event_read_refused_are_named_beside_the_list() {
        use perfy_store::db::{Access, open};
        let dir = perfy_testkit::TestDir::new("advice-wire-events-refused");
        let db = dir.join("perfy.db");
        let conn = open(&db, Access::ReadWrite).expect("open");
        perfy_store::event::insert(&conn, &change(10, "bios.version", "1", "2")).expect("change");
        let raw = |secs: i64, kind: i64, data: &[u8]| {
            conn.execute(
                "INSERT INTO event (ts, kind, data) VALUES (?1, ?2, ?3)",
                (
                    Timestamp::from_secs(1_790_000_000 + secs).micros(),
                    kind,
                    data,
                ),
            )
            .expect("row");
        };
        // Its end, -1 µs, comes before its start.
        raw(20, 7, &[0x01]);
        // Bit 2 (a CPU time) without bit 1 (a run result).
        raw(30, 8, &[0x04]);
        // The payload stops inside the varint of the episode's end.
        raw(-3 * 86_400, 2, &[0x80]);
        drop(conn);
        let view = StoreView::open(&db).expect("view");
        let (lines, notes) = events(
            &view,
            Timestamp::from_secs(1_790_000_000),
            Timestamp::from_secs(1_790_000_000 + 30 * 86_400),
        )
        .expect("events");
        assert_eq!(
            (texts(&lines), notes),
            (
                vec!["bios.version: 1 -> 2"],
                vec![
                    "2 event row(s) of the range could not be read (the newest: invalid data: mark bits): they are \
                     not listed"
                        .to_owned(),
                    "1 disk-full event row(s) from before the range could not be read (the newest: truncated data): \
                     a disk-full episode that reaches into the range may be missing"
                        .to_owned(),
                ]
            )
        );
    }

    #[test]
    fn annotations_and_device_changes_are_kept_ahead_of_minor_changes() {
        let mut all = vec![
            Event::Annotation {
                ts: Timestamp::from_secs(1_790_000_000),
                to: Timestamp::from_secs(1_790_000_000),
                kind: 2,
                text: "EXPO on".to_owned(),
                sid: "S-1-5-21-0".to_owned(),
            },
            change(1, "gpu.count", "1", "2"),
        ];
        all.extend((0..wa::MAX_EVENTS as i64).map(|n| change(10_000 + n, "net.0.alias", "a", "b")));
        let lines = select_events(&all).0;
        assert_eq!(lines.len(), wa::MAX_EVENTS);
        assert_eq!(
            texts(&lines).get(..2),
            Some(&["change: EXPO on", "gpu.count: 1 -> 2"][..])
        );
    }

    /// N2 review L-1: a pipe user may store 1000 annotations a day; they must not push a setting change out.
    #[test]
    fn annotations_newer_than_a_setting_change_do_not_push_it_out() {
        let mut all = vec![change(0, "bios.version", "1", "2")];
        all.extend((0..wa::MAX_EVENTS as i64).map(|n| Event::Annotation {
            ts: Timestamp::from_secs(1_790_000_000 + n),
            to: Timestamp::from_secs(1_790_000_000 + n),
            kind: 2,
            text: format!("note {n}"),
            sid: "S-1-5-21-0".to_owned(),
        }));
        let lines = select_events(&all).0;
        assert_eq!(lines.len(), wa::MAX_EVENTS);
        assert_eq!(texts(&lines).first(), Some(&"bios.version: 1 -> 2"));
    }

    #[test]
    fn a_reverted_count_change_is_minor_and_gives_way_to_a_setting_change() {
        let mut all = vec![
            change(0, "bios.version", "1", "2"),
            change(1, "net.count", "5", "2"),
            change(2, "net.count", "2", "5"),
        ];
        all.extend(
            (0..wa::MAX_EVENTS as i64 - 1).map(|n| change(10_000 + n, "game_mode", "a", "b")),
        );
        let lines = select_events(&all).0;
        assert_eq!(lines.len(), wa::MAX_EVENTS);
        assert_eq!(texts(&lines).first(), Some(&"bios.version: 1 -> 2"));
        assert!(!texts(&lines).iter().any(|t| t.starts_with("net.count")));
    }

    fn annotation(at_s: i64) -> Event {
        Event::Annotation {
            ts: Timestamp::from_secs(1_790_000_000 + at_s),
            to: Timestamp::from_secs(1_790_000_000 + at_s),
            kind: 2,
            text: format!("note {at_s}"),
            sid: "S-1-5-21-0".to_owned(),
        }
    }

    /// The stop mark of a `perfy run` of label "build" with its result (a run line).
    fn run(at_s: i64) -> Event {
        Event::Mark {
            ts: Timestamp::from_secs(1_790_000_000 + at_s),
            stop: true,
            label: "build".to_owned(),
            sid: "S-1-5-21-0".to_owned(),
            run: Some(perfy_store::event::RunRecord {
                wall_us: 300_000_000,
                exit_code: 0,
                cpu_us: None,
            }),
            root: None,
        }
    }

    /// H3-07 (BC-1055): notes stored after the runs (any pipe user may store 1000 a day) do not push the newest
    /// runs out, so Compare still finds their labels; the cap counts what it left out.
    #[test]
    fn the_newest_runs_are_kept_ahead_of_notes_under_the_cap() {
        let mut all: Vec<Event> = (0..10).map(|n| run(n * 10)).collect();
        all.extend((0..300).map(|n| annotation(1_000 + n)));
        let (lines, left_out) = select_events(&all);
        let runs = lines
            .iter()
            .filter(|l| l.text.as_str().starts_with("build:"))
            .count();
        assert_eq!(
            (lines.len(), runs, left_out),
            (wa::MAX_EVENTS, 10, 300 + 10 - wa::MAX_EVENTS)
        );
    }

    /// H3-07: past the reserve, older runs rank after notes again.
    #[test]
    fn runs_beyond_the_reserve_give_way_to_notes() {
        let runs = RESERVED_RUNS as i64 + 10;
        let mut all: Vec<Event> = (0..runs).map(run).collect();
        all.extend((0..wa::MAX_EVENTS as i64).map(|n| annotation(10_000 + n)));
        let (lines, _) = select_events(&all);
        let kept: Vec<Timestamp> = lines
            .iter()
            .filter(|l| l.text.as_str().starts_with("build:"))
            .map(|l| l.at)
            .collect();
        assert_eq!(kept.len(), RESERVED_RUNS);
        assert_eq!(
            kept.first(),
            Some(&Timestamp::from_secs(1_790_000_000 + 10)),
            "the newest runs"
        );
    }

    #[test]
    fn under_the_cap_every_event_is_sent_oldest_first() {
        let all = vec![
            change(5, "game_mode", "on", "off"),
            change(1, "bios.version", "1", "2"),
        ];
        assert_eq!(
            texts(&select_events(&all).0),
            ["bios.version: 1 -> 2", "game_mode: on -> off"]
        );
    }

    /// SG3A-F11: a window longer than 31 days is refused before the store is opened (here a missing database,
    /// which a refused request never reaches).
    #[test]
    fn compare_windows_longer_than_31_days_are_refused() {
        let day = 86_400;
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let request = |a_days: i64, b_days: i64| CompareRequest {
            a_from: t(0),
            a_to: t(a_days * day),
            b_from: t(40 * day),
            b_to: t(40 * day + b_days * day),
            workload: None,
            label: None,
        };
        let missing = Path::new("no-such-perfy.db");
        let shared = Arc::new(SharedOpenBlock::new());
        for (a, b) in [(32, 1), (1, 32), (365, 365)] {
            let e = compare(missing, &shared, &request(a, b), &crate::logging::null()).unwrap_err();
            assert_eq!(e.0, ErrorCode::BadRequest, "{a} {b}: {e:?}");
            assert!(e.1.contains("at most 31 days"), "{e:?}");
        }
        let e = compare(missing, &shared, &request(31, 31), &crate::logging::null()).unwrap_err();
        assert!(!e.1.contains("31 days"), "31 days pass the cap: {e:?}");
    }

    /// Item 330: the two windows lie within 20 years, from the start of the earlier to the end of the later, in
    /// either order: one microsecond more is refused before the store is opened (a missing database, which a refused
    /// request never reaches), and exactly 20 years pass the check.
    #[test]
    fn compare_windows_more_than_20_years_apart_are_refused() {
        let day = 86_400_000_000;
        let t = |us: i64| Timestamp::from_micros(1_790_000_000_000_000 + us);
        let request = |(a, b): (i64, i64)| CompareRequest {
            a_from: t(a),
            a_to: t(a + day),
            b_from: t(b),
            b_to: t(b + day),
            workload: None,
            label: None,
        };
        let missing = Path::new("no-such-perfy.db");
        let shared = Arc::new(SharedOpenBlock::new());
        let refusal = |starts| {
            compare(missing, &shared, &request(starts), &crate::logging::null()).unwrap_err()
        };
        // B's start when the span from A's start to B's end is exactly the limit.
        let last = MAX_COMPARE_SPAN_US - day;
        let over = (
            ErrorCode::BadRequest,
            "compare windows lie within 20 years, from the start of the earlier to the end of the later".to_owned(),
        );
        assert_eq!(
            (
                refusal((0, last + 1)),
                refusal((last + 1, 0)),
                refusal((0, last)).1.contains("20 years")
            ),
            (over.clone(), over, false)
        );
    }

    /// H3-04 (BC-1057): a window that does not end after it starts is the caller's error (BadRequest), refused
    /// before the store is opened, so every error the comparison itself returns afterwards is the service's
    /// (Internal) and never reads as the user's mistake; a valid request on an empty store is answered.
    #[test]
    fn compare_refuses_the_callers_errors_before_reading() {
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let request = |a_to: i64| CompareRequest {
            a_from: t(100),
            a_to: t(a_to),
            b_from: t(200),
            b_to: t(300),
            workload: None,
            label: None,
        };
        let shared = Arc::new(SharedOpenBlock::new());
        let e = compare(
            Path::new("no-such-perfy.db"),
            &shared,
            &request(100),
            &crate::logging::null(),
        )
        .unwrap_err();
        assert_eq!(
            e,
            (
                ErrorCode::BadRequest,
                "each compare window must end after it starts".to_owned()
            )
        );
        let dir = perfy_testkit::TestDir::new("advice-wire-compare-empty");
        let db = dir.join("perfy.db");
        drop(perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("create"));
        compare(&db, &shared, &request(150), &crate::logging::null()).expect("answered");
    }

    /// Review 597-robustness-1: the Inputs paragraph of the replayed week (15 lines, D16 to D19 last), with the labels
    /// line of a running relabel and the line of the stored rows left out, then the notes of an events read over both
    /// of its caps and with refused rows: 20 lines. The reply keeps 16, among them the D16-D19 line and the lines the
    /// window takes back (the refused events, the events the cap left out, the relabel's share). Before, the cap of 16
    /// kept the first 15.
    #[test]
    fn a_full_inputs_paragraph_keeps_its_last_line_and_the_lines_read_back() {
        let golden = include_str!("../../tests/golden/advice-replayed-week.txt");
        let mut body: Vec<String> = golden
            .lines()
            .take_while(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect();
        let last = body.pop().expect("the D16-D19 line");
        body.push(format!("  {}", wa::relabel_share_line(70.0, 30, 20, true)));
        body.push(
            "  stored rows: limiter episodes: the newest 10000 of the window read, 3 older left out".to_owned(),
        );
        body.push(last.clone());
        let events = vec![
            crate::ipc::sessions_wire::events_note(5),
            wa::refused_events_note(2, None),
            wa::capped_events_note(12),
        ];
        let lines = inputs_lines(&body.join("\n"), events);
        let texts: Vec<&str> = lines.iter().map(Line::as_str).collect();
        let sum = |count: fn(&str) -> u64| texts.iter().map(|l| count(l)).sum::<u64>();
        assert_eq!(
            (
                texts.len(),
                texts.iter().any(|l| *l == last.trim()),
                sum(wa::capped_events_in_note),
                sum(wa::refused_events_in_note),
                texts.iter().find_map(|l| wa::relabel_share_in_line(l)),
                texts.iter().filter(|l| l.starts_with("... and ")).count(),
            ),
            (wa::MAX_INPUTS, true, 12, 2, Some(70), 1),
            "{texts:#?}"
        );
    }

    /// Item 559 (BC-820): the replayed week's paragraph (15 lines, the platform facts line and the D16-D19 line last)
    /// with enough optional lines before the platform facts line, where the evaluation writes them (review
    /// 559-tests-1), to pass the cap, and the notes of an events read.
    /// The reply keeps 16 lines: the platform facts line, the D16-D19 line and the lines read back all stay, the
    /// optional lines are cut from the last one back and one "... and n more" counts them. Before, the platform facts
    /// line was the first one cut.
    #[test]
    fn a_full_inputs_paragraph_keeps_its_platform_facts_and_only_optional_lines_are_cut() {
        let golden = include_str!("../../tests/golden/advice-replayed-week.txt");
        let mut body: Vec<String> = golden
            .lines()
            .take_while(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect();
        let facts_at = body
            .iter()
            .position(|l| l.trim() == crate::advice_cmd::PLATFORM_FACTS_LINE)
            .expect("the platform facts line");
        let optional: Vec<String> = (0..6)
            .map(|n| format!("  samples not read, left out: optional input {n}"))
            .collect();
        for (n, line) in optional.iter().enumerate() {
            body.insert(facts_at + n, line.clone());
        }
        let last = body.last().expect("the D16-D19 line").trim().to_owned();
        let events = vec![
            crate::ipc::sessions_wire::events_note(5),
            wa::refused_events_note(2, None),
            wa::capped_events_note(12),
        ];
        let lines = inputs_lines(&body.join("\n"), events);
        let texts: Vec<&str> = lines.iter().map(Line::as_str).collect();
        let kept_optional = texts
            .iter()
            .filter(|l| l.starts_with("samples not read, left out: optional input"))
            .count();
        let sum = |count: fn(&str) -> u64| texts.iter().map(|l| count(l)).sum::<u64>();
        assert_eq!(
            (
                texts.len(),
                texts.contains(&crate::advice_cmd::PLATFORM_FACTS_LINE),
                texts.contains(&last.as_str()),
                sum(wa::capped_events_in_note),
                sum(wa::refused_events_in_note),
                kept_optional < optional.len(),
                texts.iter().filter(|l| l.starts_with("... and ")).count(),
            ),
            (wa::MAX_INPUTS, true, true, 12, 2, true, 1),
            "{texts:#?}"
        );
    }

    /// Item 559 (finding inputs-2, BC-3822): a paragraph with more kept lines than the reply's room, here 16 copies of
    /// the platform facts line before the real one (what an unescaped stored reason with line breaks gave before
    /// BC-3821), and the notes of an events read. The reply keeps 16 lines, among them the D16-D19 line and the lines
    /// the window reads back. Before, past 14 kept lines the paragraph was cut as any list: its first 15 lines kept,
    /// the D16-D19 line and the events notes left out.
    #[test]
    fn more_kept_inputs_lines_than_the_room_keep_the_last_line_and_the_lines_read_back() {
        let golden = include_str!("../../tests/golden/advice-replayed-week.txt");
        let mut body: Vec<String> = golden
            .lines()
            .take_while(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect();
        let facts_at = body
            .iter()
            .position(|l| l.trim() == crate::advice_cmd::PLATFORM_FACTS_LINE)
            .expect("the platform facts line");
        for _ in 0..16 {
            body.insert(
                facts_at,
                format!("  {}", crate::advice_cmd::PLATFORM_FACTS_LINE),
            );
        }
        let last = body.last().expect("the D16-D19 line").trim().to_owned();
        let events = vec![wa::refused_events_note(2, None), wa::capped_events_note(12)];
        let lines = inputs_lines(&body.join("\n"), events);
        let texts: Vec<&str> = lines.iter().map(Line::as_str).collect();
        let sum = |count: fn(&str) -> u64| texts.iter().map(|l| count(l)).sum::<u64>();
        assert_eq!(
            (
                texts.len(),
                texts.contains(&last.as_str()),
                sum(wa::capped_events_in_note),
                sum(wa::refused_events_in_note),
            ),
            (wa::MAX_INPUTS, true, 12, 2),
            "{texts:#?}"
        );
    }
}
