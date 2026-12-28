//! Explain (docs/design/analytics.md §12): re-runs the classifier with tracing over the raw data around one
//! second and reports why it got its label: per-resource raw S, S̃ and ON/OFF; every
//! contributing signal with its value, thresholds and provenance; the rule path (idle gate, workload rule,
//! causality marks, suppressions, tie-break, CAPPED tests); the confidence breakdown; missing sources, named as the
//! window's About, Sources table names their rows (item 546, [`Source::name`]), with their `Unavailable` reason (or
//! that no reading of them is stored for the 300 s up to the second), or with what their samples carried when none
//! had a usable value over the 300 s up to the second (item 116, [`crate::signals::Missing`]); and the error signals
//! that create no score.
//!
//! The rendered trace is read by users (Timeline's Explain panel, `perfy explain`): resources, states, reasons and
//! workloads are written with the display names of the UI glossary (`perfy/src/ui/glossary.rs`: "CPU (single
//! thread)", "Capped", "vsync", "Gaming"), not as classifier codes; per-device resources carry the classifier's
//! index ("GPU 0", "Disk 1"), which the collector's trace header maps to the device. Signal symbols (`u`, `g`,
//! `S~`) and provenance tags stay: they are the formulas of analytics.md.

use crate::inventory::{ClassifierConfig, Inventory};
use crate::label::{CappedTest, Confidence, LabelReason, Mark, State, class};
use crate::pipeline::{Classifier, Detail, TickLabel};
use crate::score::{ResourceId, ResourceKind, Term};
use crate::signals::{Missing, SecondInput, Source, finite, ratio};
use crate::workload::Workload;
use perfy_model::frame::SampleFlags;
use perfy_model::status::ReasonCode;
use perfy_model::time::Timestamp;
use std::fmt::Write as _;

/// `% DPC Time` > 10 % and `% Interrupt Time` > 5 % are reported as errors [PAL].
pub const DPC_ERROR: f64 = 0.10;
pub const INTERRUPT_ERROR: f64 = 0.05;

/// One condition of the idle gate.
#[derive(Debug, Clone, PartialEq)]
pub struct GateCheck {
    pub condition: String,
    pub holds: bool,
}

/// Why one resource has its score and state.
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceExplain {
    pub resource: ResourceId,
    pub raw: Option<f64>,
    pub smoothed: Option<f64>,
    pub on: bool,
    pub coverage: f64,
    pub missing: Vec<&'static str>,
    pub terms: Vec<Term>,
    pub onsets: u32,
    pub notes: Vec<String>,
    pub marks: Vec<Mark>,
}

/// The trace of one second.
#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub label: TickLabel,
    pub active: bool,
    pub gate: Vec<GateCheck>,
    pub workload_rule: Option<String>,
    pub resources: Vec<ResourceExplain>,
    pub capped: CappedTest,
    pub frames_usable: bool,
    pub vr: bool,
    /// The resource forced to S = 1 by the quantisation rule, if any.
    pub quantised_override: Option<ResourceId>,
    pub dominant_notes: Vec<String>,
    pub confidence: Option<Confidence>,
    pub tag_notes: Vec<String>,
    /// AI inference (ai-inference.md §4): placement, phase and the limiter rule that decided.
    pub ai_notes: Vec<String>,
    pub missing_sources: Vec<(Source, Missing)>,
    pub errors: Vec<String>,
}

impl Classifier {
    /// [`Classifier::push`] with the trace of each second it settles, appended to `out`.
    pub fn push_explained(&mut self, input: SecondInput, out: &mut Vec<Explanation>) {
        let inv = self.inventory().clone();
        self.push_detailed(input, &mut |label, detail, input| {
            out.push(explained(label, detail, &input, &inv));
        });
    }

    /// [`Classifier::flush`] with the trace of each second it settles, appended to `out`.
    pub fn flush_explained(&mut self, out: &mut Vec<Explanation>) {
        let inv = self.inventory().clone();
        self.flush_detailed(&mut |label, detail, input| {
            out.push(explained(label, detail, &input, &inv));
        });
    }
}

fn explained(
    label: TickLabel,
    detail: Detail,
    input: &SecondInput,
    inv: &Inventory,
) -> Explanation {
    let mut e = build(label, detail, input);
    e.missing_sources = missing_sources(&input.unavailable, inv);
    e
}

/// The missing sources of a second for the CPU's vendor (N3C-F10): the CPU's limit source is the Ryzen Master SDK on an
/// AMD CPU and the broker's IntelMSR reads on an Intel CPU, and the mapper names each that has no series or gave no
/// usable reading (item 116). An Intel CPU never misses the SDK, an AMD tool whose series exist wherever the broker
/// service is installed and give nothing there; any other CPU (AMD, or a vendor not known) misses the IntelMSR reads
/// only when their series gave no usable reading, never for having none.
pub fn missing_sources(
    unavailable: &[(Source, Missing)],
    inv: &Inventory,
) -> Vec<(Source, Missing)> {
    let intel = inv.cpu.vendor == Some(crate::advice::cpus::CpuVendor::Intel);
    unavailable
        .iter()
        .copied()
        .filter(|(s, m)| match s {
            Source::RyzenMasterSdk => !intel,
            Source::IntelMsr => intel || matches!(m, Missing::NoReading(_)),
            _ => true,
        })
        .collect()
}

/// Re-runs the classifier over `frames` (the raw data around `at`, oldest first) and explains the second `at`.
/// Returns `None` when `at` is not in `frames`. The frames before `at` warm up smoothing, hysteresis and the
/// run counters, and the [`crate::pipeline::LOOKAHEAD`] frames after it complete its S̃ (without them the
/// second is settled with the samples that exist, as at the end of a run); Explain gives the online result only
/// when they cover the same history (at least the longest window, 60 s).
pub fn explain(
    frames: &[SecondInput],
    inventory: &Inventory,
    cfg: &ClassifierConfig,
    at: Timestamp,
) -> Option<Explanation> {
    frames.iter().position(|f| f.t == at)?;
    let mut c = Classifier::new(inventory.clone(), cfg.clone());
    let mut warm = Vec::new();
    let mut out = Vec::new();
    for f in frames {
        if f.t < at {
            c.push(f.clone(), &mut warm);
            warm.clear();
        } else {
            c.push_explained(f.clone(), &mut out);
            if let Some(i) = out.iter().position(|e| e.label.t == at) {
                return Some(out.swap_remove(i));
            }
        }
    }
    c.flush_explained(&mut out);
    out.into_iter().find(|e| e.label.t == at)
}

fn build(label: TickLabel, d: Detail, input: &SecondInput) -> Explanation {
    let resources = d
        .tracks
        .iter()
        .map(|(r, raw, smoothed, on)| {
            let sc = d.scores.iter().find(|s| s.resource == *r);
            ResourceExplain {
                resource: *r,
                raw: *raw,
                smoothed: *smoothed,
                on: *on,
                coverage: sc.map_or(0.0, |s| s.coverage.value()),
                missing: sc.map_or_else(Vec::new, |s| s.coverage.missing.clone()),
                terms: sc.map_or_else(Vec::new, |s| s.terms.clone()),
                onsets: sc.map_or(0, |s| s.onsets),
                notes: sc.map_or_else(Vec::new, |s| s.notes.clone()),
                marks: label
                    .marks
                    .iter()
                    .filter(|(id, _)| id == r)
                    .map(|(_, m)| *m)
                    .collect(),
            }
        })
        .collect();
    Explanation {
        active: d.active,
        gate: d
            .gate
            .into_iter()
            .map(|(condition, holds)| GateCheck { condition, holds })
            .collect(),
        workload_rule: d
            .workload
            .map(|w| rule_text(w.workload, &w.rule.to_string())),
        resources,
        capped: d.capped,
        frames_usable: d.frames_usable,
        vr: d.vr,
        quantised_override: d.quantised_override,
        dominant_notes: d.dominant_note,
        confidence: d.confidence,
        tag_notes: d.tag_notes,
        ai_notes: d.ai.map(|a| a.notes).unwrap_or_default(),
        missing_sources: input.unavailable.clone(),
        errors: errors(input),
        label,
    }
}

fn errors(input: &SecondInput) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(n) = input.cpu.whea_events.filter(|n| *n > 0) {
        out.push(format!("{n} WHEA-Logger event(s)"));
    }
    if let Some(d) = ratio(input.cpu.dpc_time).filter(|d| *d > DPC_ERROR) {
        out.push(format!("% DPC Time {:.1} % > 10 % [PAL]", d * 100.0));
    }
    if let Some(i) = ratio(input.cpu.interrupt_time).filter(|i| *i > INTERRUPT_ERROR) {
        out.push(format!("% Interrupt Time {:.1} % > 5 % [PAL]", i * 100.0));
    }
    for n in &input.nets {
        if let Some(e) = finite(n.errors_per_s).filter(|e| *e > 0.0) {
            out.push(format!(
                "Network {} packet errors or discards {e:.1}/s > 0 [PAL]",
                n.interface
            ));
        }
    }
    out
}

// --- Words for the trace (the UI glossary's display names, `perfy/src/ui/glossary.rs`) ---------------------

/// The display name of a resource kind, as the UI glossary writes it ("CPU (single thread)" for `CPU_1T`).
pub fn kind_text(kind: ResourceKind) -> &'static str {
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

/// A resource in words: the kind's display name, with the classifier's index for a per-device kind ("GPU 0",
/// "Disk 1"; the collector's trace header names the device of each index).
pub fn resource_text(r: ResourceId) -> String {
    match r.kind {
        ResourceKind::Gpu | ResourceKind::Vram | ResourceKind::Disk | ResourceKind::Net => {
            format!("{} {}", kind_text(r.kind), r.index)
        }
        _ => kind_text(r.kind).to_owned(),
    }
}

/// The display name of a label state ("Capped"), as the window names it (`perfy` `ui::glossary::state`): "Not
/// limited" for UNCONSTRAINED (LE-22, decision U27 A).
pub fn state_text(s: State) -> &'static str {
    match s {
        State::Idle => "Idle",
        State::Limited => "Limited",
        State::Unconstrained => "Not limited",
        State::Capped => "Capped",
    }
}

/// The display name of a label reason ("vsync" for `CAPPED_VSYNC`).
pub fn reason_text(r: LabelReason) -> &'static str {
    match r {
        LabelReason::DominantMax => "highest score",
        LabelReason::TieBreak => "tie broken by priority",
        LabelReason::Suppressed => "caused by another resource",
        LabelReason::CappedVsync => "vsync",
        LabelReason::CappedApp => "app limiter",
        LabelReason::VsyncQuantised => "vsync steps",
        LabelReason::VrNoFrames => "VR without frame data",
        LabelReason::LowCoverage => "few signals",
        LabelReason::CappedSpin => "spin-waiting frame limiter",
    }
}

/// The display name of a workload ("Compiling" for `BUILD`), the one every page and Advice use (DEC-129,
/// `advice::words::workload_name`); the trace said "Game" and "Build" where the window said Gaming and Compiling.
pub fn workload_text(w: Workload) -> &'static str {
    crate::advice::words::workload_name(w)
}

/// Where the window shows a source's state now, with its reason ("About, Sources"), as Explain's missing-source lines
/// name it; each line names the source as that page names its row ([`Source::name`], item 546).
pub const SOURCE_STATE_PAGE: &str = "About, Sources says its current state";

/// The broker service, which reads the Ryzen Master SDK and PawnIO, as the window names it (`perfy`
/// `ui::support::BROKER_MISSING`, the setup's name; 546-tests-2: Explain said "the Perfy broker service").
pub const BROKER_SERVICE: &str = "Perfy's hardware sensors service";

/// Where the window shows the broker service's state, with what installing it adds while it is not installed (the
/// Components page; About, Sources leaves the broker's sources out when the service manager says that the service
/// is not installed), as Explain's lines name it (item 546).
pub const SERVICE_STATE_PAGE: &str = "Components says its current state";

/// The words of a source that was not available at the second explained ([`Missing::Unavailable`]), for the reasons
/// the mapper gives (item 546, BC-3460). The second is a stored one, so the cause is in the past tense, and a cause
/// that is a state that can change names where the window shows that state now ([`SOURCE_STATE_PAGE`],
/// [`SERVICE_STATE_PAGE`]). The lines took the logs' text, [`ReasonCode::describe`], in the present tense and without
/// that pointer ("the Perfy agent is not running in this session" for a second three hours before, the agent running
/// now); a reason the mapper does not give keeps that text. Each text states what the stored data shows, nothing
/// more:
/// - NoAgentInSession: the collector counts only the agent of the session shown on the computer's own screen (the
///   active console session), so an agent that runs in a Remote Desktop session counts as not running
///   (546-tests-3: "the Perfy agent was not running" was false there).
/// - BrokerNotRunning: given without any series of the broker's sources over the range, which the collector writes
///   whenever the service is installed, running or not; so the service was not installed, or the collector was not
///   connected to it (its connection thread did not start, the service could not be queried, or a console host ran
///   without `--broker-pipe`; item 619: "could not reach it" was false for that console host, which does not try).
///   "Was not running" sent the reader to Services, where a service that is not installed is not listed
///   (546-robustness-1, 546-tests-2).
fn unavailable_text(reason: ReasonCode) -> String {
    match reason {
        ReasonCode::NoAgentInSession => format!(
            "no Perfy agent was running in the session shown on the computer's own screen; {SOURCE_STATE_PAGE}"
        ),
        ReasonCode::BrokerNotRunning => format!(
            "{BROKER_SERVICE} was not installed, or Perfy was not connected to it; {SERVICE_STATE_PAGE}"
        ),
        // This build's own feature, so the present tense.
        ReasonCode::BuiltWithoutFeature => "this build of Perfy does not include it".to_owned(),
        other => other.describe().to_owned(),
    }
}

/// Why a source is missing, in words: the reason of a source that was not available at the second, in the past
/// tense ("Perfy's hardware sensors service was not installed, or Perfy was not connected to it"), that no reading of
/// it is stored for the 300 s up to the second ("no reading of it is stored for the last 300 s"), or what the samples
/// of a source carried when none had a usable value (item 116): "no usable reading in the last 300 s: it was not
/// available or reported errors". SOURCE_ERROR is worded as broadly as the runtime writes it,
/// for a failed read and for a source that is absent, turned off or not installed alike (116-tests-3, BC-2750:
/// "source errors" called a calm absence a fault); a sample STALE "sent no new reading", one IMPLAUSIBLE "gave
/// implausible readings". A line whose cause is the source's state names where the window shows it
/// ([`SOURCE_STATE_PAGE`]).
pub fn missing_text(m: Missing) -> String {
    match m {
        Missing::Unavailable(reason) => unavailable_text(reason),
        // Item 567 (567-tests-1, BC-3471): "for this range" was false once a source counted only from its samples over
        // the 300 s up to the second, as the recompute also reads the 80 s after it, where the source may have them.
        Missing::NotStored => {
            let window = crate::mapper::SOURCE_WINDOW_US.div_euclid(1_000_000);
            format!("no reading of it is stored for the last {window} s; {SOURCE_STATE_PAGE}")
        }
        Missing::NoReading(flags) => {
            let what: Vec<&str> = [
                (
                    SampleFlags::SOURCE_ERROR,
                    "was not available or reported errors",
                ),
                (SampleFlags::STALE, "sent no new reading"),
                (SampleFlags::IMPLAUSIBLE, "gave implausible readings"),
            ]
            .into_iter()
            .filter(|(f, _)| flags.contains(*f))
            .map(|(_, words)| words)
            .collect();
            let window = crate::mapper::SOURCE_WINDOW_US.div_euclid(1_000_000);
            let state = match what.split_last() {
                None => String::new(),
                Some((last, [])) => format!(": it {last}"),
                Some((last, rest)) => format!(": it {} and {last}", rest.join(", ")),
            };
            let page = if flags.contains(SampleFlags::SOURCE_ERROR)
                || flags.contains(SampleFlags::STALE)
            {
                format!("; {SOURCE_STATE_PAGE}")
            } else {
                String::new()
            };
            format!("no usable reading in the last {window} s{state}{page}")
        }
    }
}

/// A resource mark in words ("caused by Memory").
fn mark_text(m: Mark) -> String {
    match m {
        Mark::Suppressed => "suppressed".to_owned(),
        Mark::CausedBy(r) => format!("caused by {}", resource_text(r)),
        Mark::CausedByVm => "caused by a virtual machine".to_owned(),
        Mark::Frames(v) => format!("excluded by frame timing ({})", v.name()),
    }
}

/// The workload rule with the workload's display name in place of its code ("Game: Game Mode is active").
fn rule_text(w: Workload, rule: &str) -> String {
    match rule.split_once(": ") {
        Some((code, rest)) if code == w.name() => format!("{}: {rest}", workload_text(w)),
        _ => rule.to_owned(),
    }
}

fn opt(v: Option<f64>, digits: usize) -> String {
    v.map_or_else(|| "-".into(), |v| format!("{v:.digits$}"))
}

impl Explanation {
    /// Plain-text rendering (CLI and tests); the UI draws the same fields.
    pub fn render(&self) -> String {
        let l = &self.label;
        let mut s = String::new();
        let _ = writeln!(s, "second {} s UTC", l.t.micros().div_euclid(1_000_000));
        // LV-SR-02: a second without a label has no state or confidence to show; the note says why.
        let labelled = l.is_labelled();
        if labelled {
            let _ = writeln!(
                s,
                "state {}, dominant {}, reason {}, confidence {:.2} ({:?}), workload {}",
                state_text(l.state),
                l.dominant.map_or_else(|| "-".into(), resource_text),
                l.reason.map_or("-", reason_text),
                l.confidence,
                class(l.confidence),
                l.workload.map_or("-", workload_text),
            );
        } else {
            let note = self
                .dominant_notes
                .iter()
                .find(|n| n.starts_with("no label"))
                .map_or("no label", String::as_str);
            let _ = writeln!(s, "state -, {note}");
        }
        let _ = writeln!(
            s,
            "idle gate: {}",
            if self.active {
                "active"
            } else if labelled {
                "idle"
            } else {
                "cannot judge"
            }
        );
        for g in &self.gate {
            let _ = writeln!(s, "  [{}] {}", if g.holds { "x" } else { " " }, g.condition);
        }
        if let Some(rule) = &self.workload_rule {
            let _ = writeln!(s, "workload rule: {rule}");
        }
        if self.active {
            let _ = writeln!(s, "resources:");
        }
        for r in self.resources.iter().filter(|_| self.active) {
            let _ = writeln!(
                s,
                "  {}: raw {}, S~ {}, {}, coverage {:.2}, onsets {}{}",
                resource_text(r.resource),
                opt(r.raw, 3),
                opt(r.smoothed, 3),
                if r.on { "on" } else { "off" },
                r.coverage,
                r.onsets,
                if r.marks.is_empty() {
                    String::new()
                } else {
                    format!(
                        ", {}",
                        r.marks
                            .iter()
                            .map(|m| mark_text(*m))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            );
            for t in &r.terms {
                let _ = writeln!(
                    s,
                    "    {} = {}; ramp {}..{} {} -> {}",
                    t.signal,
                    opt(t.value, 3),
                    t.lo,
                    t.hi,
                    t.provenance.tag(),
                    opt(t.contribution, 3)
                );
            }
            for n in &r.notes {
                let _ = writeln!(s, "    note: {n}");
            }
            if !r.missing.is_empty() {
                let _ = writeln!(s, "    missing: {}", r.missing.join(", "));
            }
        }
        for n in &self.dominant_notes {
            let _ = writeln!(s, "dominant: {n}");
        }
        if self.active {
            let c = &self.capped;
            let _ = writeln!(
                s,
                "frames: {}; F {} ms, T {} ms, n {}, G {} ms, C {} ms, H {}; quantised {}, vsync {}, app {}, quantised-limited {}",
                if self.vr {
                    "ignored (VR)"
                } else if self.frames_usable {
                    "usable"
                } else {
                    "none"
                },
                opt(c.f, 2),
                opt(c.t, 2),
                c.n.map_or_else(|| "-".into(), |n| n.to_string()),
                opt(c.g, 2),
                opt(c.c, 2),
                opt(c.headroom, 2),
                c.quantised,
                c.vsync,
                c.app,
                self.quantised_override
                    .map_or_else(|| "-".into(), resource_text),
            );
            if let Some(sp) = c.spin {
                let _ = writeln!(
                    s,
                    "frames: spin-waiting limiter: target {:.2} ms ({:.0} fps), this second {}, {} of the last {} s pinned, CPU busy ≥ {:.0} % of the frame; {}",
                    sp.target_ms,
                    sp.fps,
                    if sp.excursion {
                        "an excursion"
                    } else {
                        "pinned"
                    },
                    sp.pinned,
                    crate::label::SPIN_RUN_SECONDS,
                    crate::label::SPIN_CPU_BUSY * 100.0,
                    if sp.excursion {
                        "excluded from CPU and GPU limits by the run, not CAPPED_SPIN"
                    } else if c.headroom.is_some() {
                        "H from GPU busy"
                    } else {
                        "H not measured (no GPU busy)"
                    }
                );
            }
        }
        if let Some(c) = &self.confidence {
            let _ = writeln!(
                s,
                "confidence: coverage {:.2}, margin {:.2}, f {:.1}, cap {} -> {:.2}",
                c.coverage,
                c.margin,
                c.f,
                opt(c.cap, 2),
                c.value
            );
        }
        let _ = writeln!(
            s,
            "tags: {}",
            if l.tags.is_empty() {
                "-".into()
            } else {
                l.tags.to_string()
            }
        );
        for n in &self.tag_notes {
            let _ = writeln!(s, "  {n}");
        }
        for n in &self.ai_notes {
            let _ = writeln!(s, "AI inference: {n}");
        }
        for top in &l.top {
            let list: Vec<String> = top
                .processes
                .iter()
                .map(|p| match p.tid {
                    Some(tid) => format!("{} (thread {tid}) {:.0} %", p.image, p.share * 100.0),
                    None => format!("{} {:.0} %", p.image, p.share * 100.0),
                })
                .collect();
            let _ = writeln!(
                s,
                "top processes on {}: {}; other {:.0} %",
                resource_text(top.resource),
                list.join(", "),
                top.other * 100.0
            );
        }
        if self.missing_sources.is_empty() {
            let _ = writeln!(s, "missing sources: none");
        }
        for (src, why) in &self.missing_sources {
            let _ = writeln!(s, "missing source: {} ({})", src.name(), missing_text(*why));
        }
        for e in &self.errors {
            let _ = writeln!(s, "error: {e}");
        }
        s
    }
}
