//! The per-second pipeline (docs/design/analytics.md §8): idle gate, workload, scores, smoothing and
//! hysteresis, causality, dominant or CAPPED/UNCONSTRAINED state, confidence, tags, attribution and episodes.
//!
//! [`classify`] is the pure offline entry point; [`Classifier`] is the same code driven one second at a time
//! (the online classifier of M6b). Inputs must be in increasing tick order; a tick that does not follow the
//! previous one by exactly one second is a gap: smoothing, hysteresis, run counters and open episode runs
//! restart.
//!
//! S̃ of a second is the median of the raw S of the run's seconds within two of it (DEC-224), so the label of a
//! second is settled when the input [`LOOKAHEAD`] seconds later arrives: [`Classifier::push`] advances on arrival
//! every state the raw scores read and settles the labels whose look-ahead is complete, oldest first; the end of a
//! run (a gap, an unjudged second that is not a short stall, [`Classifier::flush`]) settles the waiting seconds
//! with the samples that exist.
//!
//! IDLE seconds compute no label; for smoothing and episodes they count as raw S = 0 for every resource
//! (an IDLE second is measured low load, not missing data). A second the idle gate cannot judge (no CPU busy time
//! and no process section, and no other input that makes it ACTIVE) gets no label at all: the classifier leaves
//! its state as it was, so the next second sees a gap ([`TickLabel::is_labelled`], LV-03, BC-2820).

use crate::inventory::{ClassifierConfig, Inventory};
use crate::label::{
    CappedTest, Confidence, LabelReason, Mark, OnResource, SpinWindow, State, Tag, Tags, TieOrder,
    capped_test, choose_dominant, confidence, frame_excluded, frame_verdict, spin_headroom,
};
use crate::score::{
    self, FrameView, NonLocalBaseline, ONSET, PAGING_PAGES_PER_S, ResourceId, ResourceKind,
    SPILL_S, Score, ScoreContext, TopThread, VramEvidence,
};
use crate::signals::{
    DiskSignals, GpuSignals, NetSignals, ProcessKey, ProcessSample, SecondInput, finite, ratio,
};
use crate::tags::{TagInputs, TagState};
use crate::workload::{Workload, WorkloadDecision, WorkloadTagger};
use perfy_model::time::Timestamp;
use std::collections::{BTreeMap, VecDeque};

/// Smoothing window: S̃(t) = median of the raw S of t − 2 … t + 2, centred on its second (§8 c, DEC-224).
pub const SMOOTHING_WINDOW: usize = 5;
/// The seconds after a second that its S̃ reads: its label is settled when the input this much later arrives.
pub const LOOKAHEAD: usize = (SMOOTHING_WINDOW - 1) / 2;
/// Unjudged seconds in a row that are missing scores rather than a gap (LV-SR-03): the smoothing window, so a
/// stall never outlasts the median it leaves untouched.
pub const SHORT_STALL_SECONDS: u32 = SMOOTHING_WINDOW as u32;
/// Hysteresis without time holds (§8 c, DEC-224): OFF → ON when S̃ ≥ .6 ([`ONSET`]); ON → OFF when S̃ < .4.
pub const OFF_THRESHOLD: f64 = 0.4;
/// Episodes (§8 d): runs of raw S ≥ .4; shorter than 10 s is a transient; gaps ≤ 15 s merge; ≥ 60 s is
/// sustained [MS].
pub const EPISODE_RUN: f64 = 0.4;
pub const EPISODE_MIN_SECONDS: i64 = 10;
pub const EPISODE_MERGE_GAP_SECONDS: i64 = 15;
pub const SUSTAINED_SECONDS: i64 = 60;
/// Idle gate (§8 a).
pub const IDLE_BUSY: f64 = 0.10;
pub const IDLE_THREAD: f64 = 0.5;
pub const IDLE_GPU: f64 = 0.15;
pub const IDLE_FPS: f64 = 10.0;
pub const IDLE_DISK_BUSY: f64 = 0.2;
pub const IDLE_DISK_BYTES_PER_S: f64 = 50e6;
pub const IDLE_NET: f64 = 0.1;
/// Attribution (§10): top 8 processes per resource; episode lists keep processes at ≥ 5 %.
pub const TOP_PROCESSES: usize = 8;
pub const EPISODE_SHARE_MIN: f64 = 0.05;
/// COMMIT causality (§8 e): the share of commit growth explained by GPU `Total Committed` or the VM.
pub const COMMIT_CAUSE_SHARE: f64 = 0.5;
/// Provisional default (§14 item 9): commit growth is measured over the last 60 s.
pub const COMMIT_GROWTH_WINDOW_SECONDS: usize = 60;
/// The top GPU process keeps its `s` baseline while it has no stored row for at most this long (BC-471) [P].
pub const VRAM_ABSENT_KEEP_SECONDS: i64 = 60;

const SECOND_US: i64 = 1_000_000;

/// One process's share of a resource in one second.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessShare {
    pub process: ProcessKey,
    pub image: String,
    pub share: f64,
    /// CPU_1T only: the thread.
    pub tid: Option<u32>,
}

/// Top processes of one resource in one second (§10).
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceTop {
    pub resource: ResourceId,
    pub processes: Vec<ProcessShare>,
    /// Share of everything outside the top list.
    pub other: f64,
}

/// The label of one second (§11.1, before quantisation to the stored record).
#[derive(Debug, Clone, PartialEq)]
pub struct TickLabel {
    pub t: Timestamp,
    pub state: State,
    pub dominant: Option<ResourceId>,
    /// Resources ON (the ON-mask), in resource order.
    pub on: Vec<ResourceId>,
    /// S̃ per resource, where known.
    pub smoothed: Vec<(ResourceId, f64)>,
    pub tags: Tags,
    pub confidence: f64,
    pub reason: Option<LabelReason>,
    /// `None` for IDLE seconds.
    pub workload: Option<Workload>,
    /// H, when usable frame data exists.
    pub headroom: Option<f64>,
    /// Causality marks (§8 e).
    pub marks: Vec<(ResourceId, Mark)>,
    /// Top processes of the resources that are ON.
    pub top: Vec<ResourceTop>,
    /// The reference clock of the current CPU_ALL run, MHz (`label.clock.reference`): from the run's 11th second
    /// while it lasts, `None` otherwise (`tags::EpisodeClock`, N3C-F01).
    pub reference_mhz: Option<f64>,
    /// GAME-TARGET (274): for a GAME second, the process its label is about
    /// ([`crate::workload::WorkloadTagger::game_target`]); `None` for Game Mode alone and every other second. Not
    /// stored per second: the session summary keeps the image named most often.
    pub game: Option<ProcessKey>,
}

impl TickLabel {
    /// The result for a second the idle gate cannot judge (LV-03, BC-2820): IDLE with confidence 0 and nothing
    /// else. No judged second has that pair (an IDLE second's confidence is the share of the gate's inputs it
    /// has, and a judged second has CPU busy time or a process section), so [`TickLabel::is_labelled`] tells it
    /// apart and [`crate::record::values`] stores nothing for it: the second is unlabelled, as a dropped one.
    pub fn unlabelled(t: Timestamp) -> TickLabel {
        TickLabel {
            t,
            state: State::Idle,
            dominant: None,
            on: Vec::new(),
            smoothed: Vec::new(),
            tags: Tags::EMPTY,
            confidence: 0.0,
            reason: None,
            workload: None,
            headroom: None,
            marks: Vec::new(),
            top: Vec::new(),
            reference_mhz: None,
            game: None,
        }
    }

    /// Whether the second has a label: `false` for [`TickLabel::unlabelled`] (analytics.md §1 and §8 a: a missing
    /// signal never counts as zero load, so a second without the gate's CPU inputs is not IDLE).
    pub fn is_labelled(&self) -> bool {
        !(self.state == State::Idle && self.confidence <= 0.0)
    }

    pub fn smoothed_of(&self, r: ResourceId) -> Option<f64> {
        self.smoothed
            .iter()
            .find(|(id, _)| *id == r)
            .map(|(_, s)| *s)
    }

    pub fn is_on(&self, r: ResourceId) -> bool {
        self.on.contains(&r)
    }

    pub fn marked(&self, r: ResourceId, m: Mark) -> bool {
        self.marks.contains(&(r, m))
    }

    pub fn top_of(&self, r: ResourceId) -> Option<&ResourceTop> {
        self.top.iter().find(|t| t.resource == r)
    }
}

/// A limiter episode (§8 d, §11.2).
#[derive(Debug, Clone, PartialEq)]
pub struct Episode {
    pub resource: ResourceId,
    pub start: Timestamp,
    /// Exclusive: the tick after the last second.
    pub end: Timestamp,
    pub sustained: bool,
    pub tags: Tags,
    pub confidence: f64,
    pub workload: Option<Workload>,
    /// Images with ≥ 5 % of the resource over the episode, highest first.
    pub top: Vec<ImageShare>,
}

/// Share of a resource used by the processes of one image name over an episode (§10).
#[derive(Debug, Clone, PartialEq)]
pub struct ImageShare {
    pub image: String,
    pub share: f64,
}

impl Episode {
    pub fn seconds(&self) -> i64 {
        self.end.micros_since(self.start) / SECOND_US
    }
}

/// Classifies a trace: per-second labels and episodes (§1).
pub fn classify(
    frames: &[SecondInput],
    inventory: &Inventory,
    cfg: &ClassifierConfig,
) -> (Vec<TickLabel>, Vec<Episode>) {
    let mut c = Classifier::new(inventory.clone(), cfg.clone());
    let mut settled = Vec::with_capacity(frames.len());
    for f in frames {
        c.push(f.clone(), &mut settled);
    }
    c.flush(&mut settled);
    let labels = settled.into_iter().map(|s| s.label).collect();
    (labels, c.finish())
}

/// A second whose label is settled, with its input.
#[derive(Debug, Clone, PartialEq)]
pub struct Settled {
    pub label: TickLabel,
    pub input: SecondInput,
}

/// One resource's smoothing window and ON state (§8 c).
#[derive(Debug, Clone, Default)]
pub(crate) struct Track {
    /// The raw S of the run's last [`SMOOTHING_WINDOW`] seconds, oldest first.
    raw: VecDeque<Option<f64>>,
    pub on: bool,
}

impl Track {
    /// A second's raw S, on its arrival.
    fn push(&mut self, raw: Option<f64>) {
        self.raw.push_back(raw);
        while self.raw.len() > SMOOTHING_WINDOW {
            self.raw.pop_front();
        }
    }

    /// S̃ of the second followed by the window's last `ahead` raw S: the median of the raw S from two seconds
    /// before it to `ahead` after it (missing ones left out).
    fn smoothed(&self, ahead: usize) -> Option<f64> {
        let keep = LOOKAHEAD
            .saturating_add(1)
            .saturating_add(ahead)
            .min(self.raw.len());
        let skip = self.raw.len().saturating_sub(keep);
        median_of(self.raw.iter().skip(skip).flatten().copied())
    }

    /// The hysteresis without time holds (DEC-224): ON at S̃ ≥ .6, OFF below .4, unchanged between; OFF without S̃.
    fn settle(&mut self, s: Option<f64>) {
        self.on = match s {
            Some(s) if s >= ONSET => true,
            Some(s) if s >= OFF_THRESHOLD => self.on,
            _ => false,
        };
    }
}

/// [`median`] of at most [`SMOOTHING_WINDOW`] values, without allocating (the classifier's per-second path).
fn median_of(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut buf = [0.0_f64; SMOOTHING_WINDOW];
    let mut n = 0usize;
    for v in values {
        if let Some(slot) = buf.get_mut(n) {
            *slot = v;
            n = n.saturating_add(1);
        }
    }
    let v = buf.get_mut(..n)?;
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let mid = n / 2;
    if n % 2 == 1 {
        v.get(mid).copied()
    } else {
        Some((v.get(mid.checked_sub(1)?)? + v.get(mid)?) / 2.0)
    }
}

/// Median; the mean of the two middle values for an even count.
pub fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    let mid = n / 2;
    if n % 2 == 1 {
        v.get(mid).copied()
    } else {
        Some((v.get(mid - 1)? + v.get(mid)?) / 2.0)
    }
}

#[derive(Debug, Clone)]
struct VramTrack {
    process: ProcessKey,
    /// The last second in which the process had a stored row.
    last_seen: Timestamp,
    /// VRAM `s` baseline (§5.3) since the process became the top GPU process.
    baseline: NonLocalBaseline,
    last_nonlocal: u64,
}

#[derive(Debug, Clone, Default)]
struct Run {
    start: i64,
    last: i64,
    had_on: bool,
    conf_sum: f64,
    seconds: u32,
    tags: Tags,
    workloads: BTreeMap<u8, u32>,
    /// Consumption per image name (lower case): episode shares group processes by image, because a build
    /// runs many short-lived `cl.exe` processes.
    use_by: BTreeMap<String, (String, f64)>,
    total: f64,
}

impl Run {
    fn absorb(&mut self, other: Run) {
        self.last = other.last;
        self.had_on |= other.had_on;
        self.conf_sum += other.conf_sum;
        self.seconds += other.seconds;
        self.tags = self.tags.union(other.tags);
        for (w, n) in other.workloads {
            *self.workloads.entry(w).or_default() += n;
        }
        for (k, (img, v)) in other.use_by {
            self.use_by.entry(k).or_insert_with(|| (img, 0.0)).1 += v;
        }
        self.total += other.total;
    }
}

#[derive(Debug, Clone, Default)]
struct EpisodeTrack {
    current: Option<Run>,
    pending: Option<Run>,
}

/// What one second contributes to a resource's episode run.
struct RunSample {
    raw: Option<f64>,
    on: bool,
    confidence: f64,
    tags: Tags,
    workload: Option<Workload>,
    use_by: Vec<(ProcessKey, String, f64)>,
    /// Use by the processes outside the snapshot's list (counts in the total only).
    other: f64,
}

/// Everything computed for one second; the public label is derived from it, Explain prints it.
#[derive(Debug, Clone)]
pub(crate) struct Detail {
    pub gate: Vec<(String, bool)>,
    pub active: bool,
    pub workload: Option<WorkloadDecision>,
    pub scores: Vec<Score>,
    /// Per resource: raw S, S̃ and whether it is ON.
    pub tracks: Vec<(ResourceId, Option<f64>, Option<f64>, bool)>,
    pub capped: CappedTest,
    pub quantised_override: Option<ResourceId>,
    pub dominant_note: Vec<String>,
    pub confidence: Option<Confidence>,
    pub tag_notes: Vec<String>,
    pub vr: bool,
    pub frames_usable: bool,
    /// The AI second (ai-inference.md §4), for seconds of the AI workload.
    pub ai: Option<crate::ai::AiSecond>,
}

/// The classifier state across seconds.
pub struct Classifier {
    inv: Inventory,
    cfg: ClassifierConfig,
    resources: Vec<ResourceId>,
    tracks: BTreeMap<ResourceId, Track>,
    tagger: WorkloadTagger,
    tag_state: TagState,
    ai: crate::ai::AiState,
    /// The MEM_BW rules of the current second (the AI phase and limiter read them).
    mem_bw_rules: score::MemBwRules,
    offload_secs: u32,
    vram: BTreeMap<usize, VramTrack>,
    prev_evicted: BTreeMap<usize, u64>,
    commit_window: VecDeque<(Option<u64>, Option<u64>, Option<u64>)>,
    /// The run of seconds the spin-waiting limiter rule reads (DEC-150).
    spin: SpinWindow,
    episodes: BTreeMap<ResourceId, EpisodeTrack>,
    finished: Vec<Episode>,
    transients: u32,
    last_t: Option<Timestamp>,
    /// Unjudged seconds in a row taken as missing scores without a gap reset ([`SHORT_STALL_SECONDS`], LV-SR-03).
    stall_run: u32,
    /// The seconds of the run waiting for their look-ahead, oldest first: at most [`LOOKAHEAD`] between calls.
    slots: VecDeque<Slot>,
    /// The fault battery: `arrive` panics at this second, after all its other work (the last fallible point).
    #[cfg(test)]
    fail_at: Option<Timestamp>,
}

/// One second waiting for its look-ahead: its input and what was computed on its arrival.
struct Slot {
    input: SecondInput,
    kind: SlotKind,
}

// The slots live in a queue of at most LOOKAHEAD + 1 entries, allocated once: a box would allocate every second.
#[allow(clippy::large_enum_variant)]
enum SlotKind {
    /// A short stall (LV-SR-03): no label; its missing scores count in the medians of the seconds around it.
    Stall(Vec<(String, bool)>),
    Idle {
        gate: Vec<(String, bool)>,
        fg_top: Option<TopThread>,
    },
    Active(Arrived),
}

/// What an ACTIVE second computed on arrival, for its label once its S̃ is known.
struct Arrived {
    gate: Vec<(String, bool)>,
    vr: bool,
    frames: Option<FrameView>,
    vram_ev: Vec<VramEvidence>,
    render_gpu: Option<usize>,
    model_gpu: Option<usize>,
    top: Option<TopThread>,
    scores: Vec<Score>,
    capped: CappedTest,
    quantised_override: Option<ResourceId>,
    /// The causes that do not read the ON-mask of a smoothed resource (COMMIT, MEM_BW).
    fixed_marks: Vec<(ResourceId, Mark)>,
    verdict: Option<crate::label::FrameVerdict>,
    vram_tags: Vec<(usize, Option<f64>, bool)>,
    ai: Option<crate::ai::AiSecond>,
    mem_bw_on: bool,
    cpu_inference: bool,
    game: Option<ProcessKey>,
    decision: WorkloadDecision,
}

impl Classifier {
    pub fn new(inv: Inventory, cfg: ClassifierConfig) -> Classifier {
        let resources = score::resources(&inv);
        Classifier {
            inv,
            cfg,
            resources,
            tracks: BTreeMap::new(),
            tagger: WorkloadTagger::new(),
            tag_state: TagState::new(),
            ai: crate::ai::AiState::new(),
            mem_bw_rules: score::MemBwRules::default(),
            offload_secs: 0,
            vram: BTreeMap::new(),
            prev_evicted: BTreeMap::new(),
            commit_window: VecDeque::new(),
            spin: SpinWindow::new(),
            episodes: BTreeMap::new(),
            finished: Vec::new(),
            transients: 0,
            last_t: None,
            stall_run: 0,
            slots: VecDeque::with_capacity(LOOKAHEAD.saturating_add(1)),
            #[cfg(test)]
            fail_at: None,
        }
    }

    /// The inventory the classifier runs with.
    pub fn inventory(&self) -> &Inventory {
        &self.inv
    }

    /// Runs of raw S ≥ .4 that turned ON but lasted less than 10 s (§8 d).
    pub fn transients(&self) -> u32 {
        self.transients
    }

    /// Episodes finished so far (online use); `finish` returns the rest.
    pub fn take_episodes(&mut self) -> Vec<Episode> {
        std::mem::take(&mut self.finished)
    }

    /// The starts of the episode runs still open: a run under way, or one waiting for the merge gap (§8 d). The
    /// relabel's replay goes on until those of its block have ended (analytics.md §11.3).
    pub fn open_starts(&self) -> impl Iterator<Item = Timestamp> + '_ {
        self.episodes
            .values()
            .flat_map(|e| e.current.iter().chain(e.pending.iter()))
            .map(|r| Timestamp::from_micros(r.start))
    }

    /// Settles the seconds still waiting for their look-ahead (their labels are dropped: [`Classifier::flush`] first
    /// to keep them), closes every open run and returns all remaining episodes, in start order.
    pub fn finish(mut self) -> Vec<Episode> {
        self.flush_detailed(&mut |_, _, _| {});
        let resources: Vec<ResourceId> = self.episodes.keys().copied().collect();
        for r in resources {
            self.close_run(r);
            if let Some(p) = self.episodes.get_mut(&r).and_then(|e| e.pending.take()) {
                self.emit(r, p);
            }
        }
        let mut out = self.finished;
        out.sort_by_key(|e| (e.start, e.resource));
        out
    }

    /// Takes one second (§8). Every state that a second's raw scores need advances now; the second's label is
    /// settled once the input [`LOOKAHEAD`] seconds later has arrived (the centred median of §8 c). The labels this
    /// call settles are appended to `out`, oldest first, each with its input. Every input gets exactly one label, in
    /// input order: from this call, a later one or [`Classifier::flush`].
    pub fn push(&mut self, input: SecondInput, out: &mut Vec<Settled>) {
        self.push_detailed(input, &mut |label, _, input| {
            out.push(Settled { label, input });
        });
    }

    /// Settles every second still waiting for its look-ahead, with the samples that exist (§8 c: the median of the
    /// run's seconds within two of it). For the end of the input: a stop, a restart of the classifier.
    pub fn flush(&mut self, out: &mut Vec<Settled>) {
        self.flush_detailed(&mut |label, _, input| {
            out.push(Settled { label, input });
        });
    }

    /// The oldest second still waiting for its look-ahead.
    pub fn pending(&self) -> Option<Timestamp> {
        self.slots.front().map(|s| s.input.t)
    }

    /// LV-SR-03: a short stall (an unjudged second right after a classified or stalled one, at most
    /// [`SHORT_STALL_SECONDS`] in a row) is a second whose scores are all missing, not a gap: each resource's
    /// smoothing window gets no value (the median ignores it) and its hysteresis goes on, so a build stays LIMITED
    /// across a stall of a few seconds. A longer stall leaves the clock at its last short-stall second, and the next
    /// judged second resets the classifier as after a gap. Returns whether the second is such a stall second.
    fn note_stall(&mut self, t: Timestamp) -> bool {
        let next = self
            .last_t
            .is_some_and(|last| t.micros_since(last) == SECOND_US);
        if !next || self.stall_run >= SHORT_STALL_SECONDS {
            return false;
        }
        self.stall_run = self.stall_run.saturating_add(1);
        for tr in self.tracks.values_mut() {
            tr.push(None);
        }
        self.last_t = Some(t);
        true
    }

    fn is_gap(&self, t: Timestamp) -> bool {
        self.last_t
            .is_some_and(|last| t.micros_since(last) != SECOND_US)
    }

    /// A gap: smoothing, hysteresis, run counters and open episode runs restart.
    fn reset(&mut self) {
        self.tracks.clear();
        self.tagger.reset();
        self.tag_state.reset();
        self.ai.reset();
        self.offload_secs = 0;
        self.prev_evicted.clear();
        self.commit_window.clear();
        self.spin.reset();
        let rs: Vec<ResourceId> = self.episodes.keys().copied().collect();
        for r in rs {
            self.close_run(r);
        }
    }

    pub(crate) fn push_detailed(
        &mut self,
        input: SecondInput,
        sink: &mut dyn FnMut(TickLabel, Detail, SecondInput),
    ) {
        // LV-03 (BC-2820): without CPU busy time and a process section (and, off the IDLE grid, any other gate
        // input) the gate cannot tell an idle PC from a collection stall; unless another input makes the second
        // ACTIVE it gets no label.
        if !judged(&input) {
            let (active, gate) = gate_of(&input, &self.inv, &self.cfg);
            if !active {
                if self.note_stall(input.t) {
                    self.slots.push_back(Slot {
                        input,
                        kind: SlotKind::Stall(gate),
                    });
                    self.settle_ready(sink);
                } else {
                    // The run ends here (the next judged second sees a gap): the seconds waiting for their
                    // look-ahead settle first, so that the labels keep the input order.
                    self.flush_detailed(sink);
                    let (label, detail) = unlabelled_second(&input, gate);
                    sink(label, detail, input);
                }
                return;
            }
        }
        self.stall_run = 0;
        if self.is_gap(input.t) {
            self.flush_detailed(sink);
            self.reset();
        }
        // The clock moves only once the second has arrived: an arrival that panics (caught by the caller) leaves
        // no raw S in the windows and no slot, and the next second sees a gap, which settles the waiting seconds
        // and restarts the state, so no later window is shifted by the lost second.
        let kind = self.arrive(&input);
        self.last_t = Some(input.t);
        self.slots.push_back(Slot { input, kind });
        self.settle_ready(sink);
    }

    /// Settles the oldest second once [`LOOKAHEAD`] seconds follow it.
    fn settle_ready(&mut self, sink: &mut dyn FnMut(TickLabel, Detail, SecondInput)) {
        while self.slots.len() > LOOKAHEAD {
            let Some(slot) = self.slots.pop_front() else {
                return;
            };
            let ahead = self.slots.len();
            let (label, detail) = self.settle(slot.kind, &slot.input, ahead);
            sink(label, detail, slot.input);
        }
    }

    pub(crate) fn flush_detailed(&mut self, sink: &mut dyn FnMut(TickLabel, Detail, SecondInput)) {
        while let Some(slot) = self.slots.pop_front() {
            let ahead = self.slots.len();
            let (label, detail) = self.settle(slot.kind, &slot.input, ahead);
            sink(label, detail, slot.input);
        }
    }

    /// The part of a second that does not depend on S̃ (§8 a, b, the raw scores, the CAPPED tests, the causes that
    /// do not read the ON-mask, the AI placement and phase): every state the next seconds' raw scores read
    /// advances here, in input order.
    fn arrive(&mut self, input: &SecondInput) -> SlotKind {
        let inv = self.inv.clone();
        let no_vram: Vec<VramEvidence> = Vec::new();
        // PG-06: the card the second's frames are drawn on, and the one the model is on, once per second.
        let render_gpu = inv.render_gpu(input);
        let model_gpu = self.ai.model_gpu(&inv);
        let base_ctx = ScoreContext {
            inv: &inv,
            wan_bps: self.cfg.wan_bps,
            workload: None,
            frames: None,
            frames_applicable: false,
            vram: &no_vram,
            render_gpu,
            model_gpu,
        };

        // a) Idle gate.
        let fg_top = score::top_thread(input, None);
        let (active, gate) = idle_gate(input, &base_ctx, fg_top.as_ref());
        self.update_commit_window(input);
        if !active {
            self.tagger.reset();
            self.offload_secs = 0;
            self.spin.reset();
            // Last, after everything that can fail.
            for &r in &self.resources {
                self.tracks.entry(r).or_default().push(Some(0.0));
            }
            return SlotKind::Idle { gate, fg_top };
        }

        // b) Workload.
        let decision = self.tagger.tag(input, &inv, &self.cfg);
        let vr = decision.workload == Workload::Vr;
        let frames = if vr {
            None
        } else {
            FrameView::from_input(input, &inv, Some(&decision))
        };
        let vram_ev = self.vram_evidence(input);
        let ctx = ScoreContext {
            inv: &inv,
            wan_bps: self.cfg.wan_bps,
            workload: Some(&decision),
            frames,
            frames_applicable: decision.workload == Workload::Game,
            vram: &vram_ev,
            render_gpu,
            model_gpu,
        };

        // Raw scores.
        let top = score::top_thread(input, Some(&decision));
        let mut scores = self.raw_scores(input, &ctx);
        // RD-08 (item 408): the rate Windows ran the display at in this second, else the EDID preferred timing.
        let display = inv.display_of(input);
        let mut capped = capped_test(frames, display);
        // DEC-150: a limiter that spin-waits keeps the CPU busy for the whole frame; its headroom is the GPU's, and
        // unknown (not the CPU's spin) when the GPU busy time is not measured (N3S-F01).
        capped.spin = self.spin.step(frames, display, &capped);
        if capped.spin.is_some_and(|sp| !sp.excursion)
            && let Some(fv) = frames.as_ref()
        {
            capped.headroom = spin_headroom(fv);
        }
        let mut quantised_override = None;
        if capped.limited_gpu
            && let Some(d) = render_gpu
        {
            quantised_override = Some(ResourceId::gpu(d));
        } else if capped.limited_cpu {
            quantised_override = Some(if top.as_ref().is_some_and(|t| t.k <= 2) {
                ResourceId::CPU_1T
            } else {
                ResourceId::CPU_ALL
            });
        }
        if let Some(r) = quantised_override
            && let Some(sc) = scores.iter_mut().find(|s| s.resource == r)
        {
            sc.s = Some(1.0);
            sc.notes.push(format!(
                "quantised but limited: F {:.2} ms = {} x T, S = 1 (vsync_quantised)",
                capped.f.unwrap_or(0.0),
                capped.n.unwrap_or(0)
            ));
        }

        let mem_bw_on = scores
            .iter()
            .any(|s| s.resource == ResourceId::MEM_BW && s.s == Some(1.0));
        let fixed_marks = self.fixed_causality(mem_bw_on);
        let verdict = frame_verdict(frames, &capped);
        let vram_tags: Vec<(usize, Option<f64>, bool)> = input
            .gpus
            .iter()
            .filter(|g| score::scored_gpu(&inv, g.adapter))
            .map(|g| {
                let (sc, spill) = score::vram(g, &ctx);
                (g.adapter, sc.terms.first().and_then(|t| t.value), spill)
            })
            .collect();
        // AI inference (ai-inference.md §4): placement and phase; the limiter needs the second's tags.
        let ai = self.ai.evaluate(input, &inv, &decision, mem_bw_on);
        let game = self.tagger.game_target(&decision, input);
        #[cfg(test)]
        if self.fail_at == Some(input.t) {
            std::panic::panic_any("injected fault: arrive");
        }
        // c) The smoothing windows take the raw scores, last, after everything that can fail; S̃ and the
        // ON-mask of this second come with the look-ahead. MEM_BW is not smoothed: S̃ = raw, ON while a rule holds.
        for sc in &scores {
            self.tracks.entry(sc.resource).or_default().push(sc.s);
        }
        SlotKind::Active(Arrived {
            gate,
            vr,
            frames,
            vram_ev,
            render_gpu,
            model_gpu,
            top,
            scores,
            capped,
            quantised_override,
            fixed_marks,
            verdict,
            vram_tags,
            ai,
            mem_bw_on,
            cpu_inference: self.mem_bw_rules.cpu_inference,
            game,
            decision,
        })
    }

    /// The label of a second whose look-ahead has arrived (`ahead` seconds of its run follow it: [`LOOKAHEAD`], or
    /// fewer at the end of the input).
    fn settle(&mut self, kind: SlotKind, input: &SecondInput, ahead: usize) -> (TickLabel, Detail) {
        match kind {
            SlotKind::Stall(gate) => {
                for (r, tr) in self.tracks.iter_mut() {
                    if r.kind != ResourceKind::MemBw {
                        let s = tr.smoothed(ahead);
                        tr.settle(s);
                    }
                }
                unlabelled_second(input, gate)
            }
            SlotKind::Idle { gate, fg_top } => {
                self.flush_pending(input.t);
                self.idle_second(input, fg_top.as_ref(), gate, ahead)
            }
            SlotKind::Active(a) => {
                self.flush_pending(input.t);
                self.settle_active(a, input, ahead)
            }
        }
    }

    fn settle_active(
        &mut self,
        a: Arrived,
        input: &SecondInput,
        ahead: usize,
    ) -> (TickLabel, Detail) {
        let Arrived {
            gate,
            vr,
            frames,
            vram_ev,
            render_gpu,
            model_gpu,
            top,
            scores,
            capped,
            quantised_override,
            fixed_marks,
            verdict,
            vram_tags,
            mut ai,
            mem_bw_on,
            cpu_inference,
            game,
            decision,
        } = a;

        // c) Smoothing and hysteresis (MEM_BW: S̃ = raw, ON while a rule holds).
        let mut tracks_out: Vec<(ResourceId, Option<f64>, Option<f64>, bool)> =
            Vec::with_capacity(scores.len());
        for sc in &scores {
            let tr = self.tracks.entry(sc.resource).or_default();
            let smoothed = if sc.resource.kind == ResourceKind::MemBw {
                tr.on = sc.s == Some(1.0);
                sc.s
            } else {
                let s = tr.smoothed(ahead);
                tr.settle(s);
                s
            };
            tracks_out.push((sc.resource, sc.s, smoothed, tr.on));
        }
        let smoothed_of = |r: ResourceId| {
            tracks_out
                .iter()
                .find(|(id, ..)| *id == r)
                .and_then(|(_, _, s, _)| *s)
        };
        let on: Vec<ResourceId> = tracks_out
            .iter()
            .filter(|(.., on)| *on)
            .map(|(r, ..)| *r)
            .collect();

        // e) Causality, and the frame verdict (§7.2, BC-311): when the second's frames show which side limits
        // them, the other side never becomes the dominant (a render thread that spins while it waits for the
        // GPU reads as a saturated thread).
        let mut marks = on_causality(&self.inv, input, &on, &vram_ev);
        marks.extend(fixed_marks);
        if let Some(v) = verdict {
            for r in frame_excluded(v, render_gpu) {
                if on.contains(&r) {
                    marks.push((r, Mark::Frames(v)));
                }
            }
        }
        let excluded = |r: ResourceId| marks.iter().any(|(id, m)| *id == r && m.excludes(&on));
        let by_frames = |r: ResourceId| {
            marks
                .iter()
                .any(|(id, m)| *id == r && matches!(m, Mark::Frames(_)))
        };
        let eligible: Vec<ResourceId> = on.iter().copied().filter(|r| !by_frames(*r)).collect();

        // f) Dominant or CAPPED/UNCONSTRAINED; g) confidence.
        let score_of = |r: ResourceId| scores.iter().find(|s| s.resource == r);
        let second_best = |r: ResourceId| {
            tracks_out
                .iter()
                .filter(|(id, _, s, _)| *id != r && s.is_some() && !excluded(*id))
                .filter_map(|(_, _, s, _)| *s)
                .reduce(f64::max)
                .unwrap_or(0.0)
        };
        let conf_of = |r: ResourceId| {
            let sc = score_of(r);
            let cov = sc.map_or(0.0, |s| s.coverage.value());
            let onsets = sc.map_or(0, |s| s.onsets);
            let s_r = smoothed_of(r).unwrap_or(0.0);
            confidence(
                cov,
                s_r - second_best(r),
                onsets,
                r.kind == ResourceKind::MemBw || vr,
            )
        };
        let mut dominant_note = Vec::new();
        let (state, dominant, mut reason, conf) = if eligible.is_empty() {
            let max_s = tracks_out
                .iter()
                .filter_map(|(_, _, s, _)| *s)
                .reduce(f64::max)
                .unwrap_or(0.0);
            let covs: Vec<f64> = scores
                .iter()
                .filter(|s| measured(input, s.resource))
                .map(|s| s.coverage.value())
                .collect();
            let cov = covs.iter().sum::<f64>() / covs.len().max(1) as f64;
            let conf = confidence(cov, ONSET - max_s, 2, vr);
            let (state, reason) = if vr {
                (State::Unconstrained, Some(LabelReason::VrNoFrames))
            } else if capped.vsync {
                (State::Capped, Some(LabelReason::CappedVsync))
            } else if capped.app {
                (State::Capped, Some(LabelReason::CappedApp))
            } else if capped.spin.is_some_and(|sp| !sp.excursion) {
                // An excursion second of the run is excluded from the CPU and the dGPU by its frame verdict but
                // keeps its own state (N3S-F02).
                (State::Capped, Some(LabelReason::CappedSpin))
            } else {
                (State::Unconstrained, None)
            };
            if on.is_empty() {
                dominant_note.push(format!(
                    "nothing on; highest S~ {max_s:.2}; mean coverage {cov:.2}"
                ));
            } else {
                dominant_note.push(format!(
                    "every resource that is on is excluded by frame timing; highest S~ {max_s:.2}; mean coverage {cov:.2}"
                ));
            }
            (state, None, reason, conf)
        } else {
            let candidates: Vec<OnResource> = eligible
                .iter()
                .map(|&r| OnResource {
                    resource: r,
                    smoothed: smoothed_of(r).unwrap_or(0.0),
                    excluded: excluded(r),
                })
                .collect();
            // REL-F21: a VR second has no frame verdict, so its ties go to the GPU before CPU_1T (§7.3).
            let order = if vr { TieOrder::Vr } else { TieOrder::Default };
            match choose_dominant(&candidates, order) {
                Some(choice) => {
                    let mut reason = choice.reason;
                    if quantised_override == Some(choice.dominant)
                        && reason != LabelReason::Suppressed
                    {
                        reason = LabelReason::VsyncQuantised;
                    }
                    if !choice.tied_with.is_empty() {
                        dominant_note.push(format!(
                            "tie within {} with {}, resolved by the {}tie order",
                            crate::label::TIE_WINDOW,
                            if vr { "VR " } else { "" },
                            choice
                                .tied_with
                                .iter()
                                .map(|r| crate::explain::resource_text(*r))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                    if !choice.excluded_higher.is_empty() {
                        dominant_note.push(format!(
                            "higher but excluded: {}",
                            choice
                                .excluded_higher
                                .iter()
                                .map(|r| crate::explain::resource_text(*r))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                    let conf = conf_of(choice.dominant);
                    (State::Limited, Some(choice.dominant), Some(reason), conf)
                }
                None => (
                    State::Unconstrained,
                    None,
                    None,
                    confidence(0.0, 0.0, 0, vr),
                ),
            }
        };
        if conf.coverage < crate::label::LOW_COVERAGE_CUTOFF
            && !matches!(reason, Some(LabelReason::VrNoFrames))
        {
            reason = Some(LabelReason::LowCoverage);
        }

        // Tags.
        let gpu_on: Vec<usize> = on
            .iter()
            .filter(|r| r.kind == ResourceKind::Gpu)
            .map(|r| usize::from(r.index))
            .collect();
        let net_on: Vec<usize> = on
            .iter()
            .filter(|r| r.kind == ResourceKind::Net)
            .map(|r| usize::from(r.index))
            .collect();
        let ctx = ScoreContext {
            inv: &self.inv,
            wan_bps: self.cfg.wan_bps,
            workload: Some(&decision),
            frames,
            frames_applicable: decision.workload == Workload::Game,
            vram: &vram_ev,
            render_gpu,
            model_gpu,
        };
        let (mut tags, mut tag_notes) = self.tag_state.evaluate(&TagInputs {
            input,
            ctx: &ctx,
            top: top.as_ref(),
            cpu_all_smoothed: smoothed_of(ResourceId::CPU_ALL),
            capped: &capped,
            vram: &vram_tags,
            gpu_on: &gpu_on,
            net_on: &net_on,
        });
        // RENDER (DEC-172): the routes the second passed, measured, as its tags.
        if let crate::workload::WorkloadRule::Render(u) = &decision.rule {
            tags.set(Tag::RenderCpu, u.routes.cpu);
            tags.set(Tag::RenderGpu, u.routes.gpu);
            tags.set(Tag::RenderHwenc, u.routes.encode);
        }
        // AI inference (ai-inference.md §4): the limiter from the second's tags, and the AI tags.
        if let Some(a) = ai.as_mut() {
            a.settle(tags, mem_bw_on, cpu_inference);
            tags = tags.union(a.tags);
            tag_notes.extend(a.tag_notes.iter().cloned());
        }

        // h) Attribution, and the episode runs.
        let mut top_lists = Vec::new();
        for (r, raw, _, r_on) in &tracks_out {
            let use_by = consumption(*r, input, top.as_ref());
            let other = other_use(*r, input);
            if *r_on {
                top_lists.push(top_list(*r, &use_by, other, top.as_ref()));
            }
            let sample = RunSample {
                raw: *raw,
                on: *r_on,
                confidence: conf_of(*r).value,
                tags: resource_tags(tags, r.kind),
                workload: Some(decision.workload),
                use_by,
                other,
            };
            self.feed_run(*r, input.t, sample);
        }

        let smoothed: Vec<(ResourceId, f64)> = tracks_out
            .iter()
            .filter_map(|(r, _, s, _)| s.map(|s| (*r, s)))
            .collect();
        let label = TickLabel {
            t: input.t,
            state,
            dominant,
            on,
            smoothed,
            tags,
            confidence: conf.value,
            reason,
            workload: Some(decision.workload),
            headroom: capped.headroom,
            marks,
            top: top_lists,
            reference_mhz: self.tag_state.reference_mhz(),
            game,
        };
        let detail = Detail {
            gate,
            active: true,
            workload: Some(decision),
            scores,
            tracks: tracks_out,
            capped,
            quantised_override,
            dominant_note,
            confidence: Some(conf),
            tag_notes,
            vr,
            frames_usable: frames.is_some(),
            ai,
        };
        (label, detail)
    }

    fn idle_second(
        &mut self,
        input: &SecondInput,
        fg_top: Option<&TopThread>,
        gate: Vec<(String, bool)>,
        ahead: usize,
    ) -> (TickLabel, Detail) {
        let tags = self.tag_state.evaluate_idle(input, fg_top);
        let mut tracks_out = Vec::with_capacity(self.resources.len());
        for i in 0..self.resources.len() {
            let Some(&r) = self.resources.get(i) else {
                continue;
            };
            let tr = self.tracks.entry(r).or_default();
            let s = if r.kind == ResourceKind::MemBw {
                tr.on = false;
                Some(0.0)
            } else {
                let s = tr.smoothed(ahead);
                tr.settle(s);
                s
            };
            tracks_out.push((r, Some(0.0), s, tr.on));
            self.feed_run(
                r,
                input.t,
                RunSample {
                    raw: Some(0.0),
                    on: false,
                    confidence: 0.0,
                    tags: Tags::EMPTY,
                    workload: None,
                    use_by: Vec::new(),
                    other: 0.0,
                },
            );
        }
        let known = gate.iter().filter(|(n, _)| !n.ends_with("missing")).count();
        let coverage = known as f64 / gate.len().max(1) as f64;
        let label = TickLabel {
            t: input.t,
            state: State::Idle,
            dominant: None,
            on: Vec::new(),
            smoothed: Vec::new(),
            tags,
            confidence: coverage,
            reason: None,
            workload: None,
            headroom: None,
            marks: Vec::new(),
            top: Vec::new(),
            reference_mhz: None,
            game: None,
        };
        let detail = Detail {
            gate,
            active: false,
            workload: None,
            scores: Vec::new(),
            tracks: tracks_out,
            capped: CappedTest::default(),
            quantised_override: None,
            dominant_note: vec!["IDLE: no other label is computed".into()],
            confidence: None,
            tag_notes: Vec::new(),
            vr: false,
            frames_usable: false,
            ai: None,
        };
        (label, detail)
    }

    fn raw_scores(&mut self, input: &SecondInput, ctx: &ScoreContext) -> Vec<Score> {
        let rules = score::mem_bw_rules(input, ctx);
        self.offload_secs = if rules.offload_now {
            self.offload_secs.saturating_add(1)
        } else {
            0
        };
        self.mem_bw_rules = rules.clone();
        let mut out = Vec::with_capacity(self.resources.len());
        for &r in &self.resources {
            let idx = usize::from(r.index);
            let sc = match r.kind {
                ResourceKind::CpuAll => score::cpu_all(input, ctx),
                ResourceKind::Cpu1T => score::cpu_1t(input, ctx),
                ResourceKind::Mem => score::mem(input),
                ResourceKind::Commit => score::commit(input),
                ResourceKind::MemBw => score::mem_bw(input, ctx, &rules, self.offload_secs),
                ResourceKind::Gpu => score::gpu(&gpu_signals(input, idx), ctx),
                ResourceKind::Vram => score::vram(&gpu_signals(input, idx), ctx).0,
                ResourceKind::Disk => score::disk(&disk_signals(input, idx), ctx),
                ResourceKind::Net => score::net(&net_signals(input, idx), ctx),
            };
            out.push(sc);
        }
        out
    }

    fn vram_evidence(&mut self, input: &SecondInput) -> Vec<VramEvidence> {
        let mut out = vec![VramEvidence::default(); self.inv.gpus.len()];
        for (adapter, slot) in out.iter_mut().enumerate() {
            if !score::scored_gpu(&self.inv, adapter) {
                continue;
            }
            let cap = self.inv.gpus.get(adapter).map_or(0, |g| g.dedicated_bytes);
            let g = input.gpu(adapter);
            let evicted = g.and_then(|g| g.evicted_bytes_total);
            slot.evictions_rising = match (self.prev_evicted.get(&adapter), evicted) {
                (Some(prev), Some(now)) => Some(now > *prev),
                _ => None,
            };
            if let Some(e) = evicted {
                self.prev_evicted.insert(adapter, e);
            }
            let Some(procs) = input.processes.as_deref() else {
                continue;
            };
            let top = procs
                .iter()
                .filter(|p| {
                    let u = p.gpu_on(adapter);
                    u.local_bytes.saturating_add(u.nonlocal_bytes) > 0
                })
                .max_by_key(|p| {
                    let u = p.gpu_on(adapter);
                    u.local_bytes.saturating_add(u.nonlocal_bytes)
                });
            let Some(top) = top else {
                slot.s = Some(0.0);
                continue;
            };
            // BC-471: the tracked process may only be missing from the stored rows (the store keeps the top
            // rows): another process does not take its baseline while it was seen within the keep window; this
            // second has no `s`.
            if let Some(t) = self.vram.get(&adapter)
                && t.process != top.key
                && !procs.iter().any(|p| p.key == t.process)
                && input.t.micros_since(t.last_seen) <= VRAM_ABSENT_KEEP_SECONDS * SECOND_US
            {
                slot.s = None;
                continue;
            }
            slot.top_saturated_threads = Some(top.saturated_threads);
            let nonlocal = top.gpu_on(adapter).nonlocal_bytes;
            let track = self
                .vram
                .entry(adapter)
                .and_modify(|t| {
                    if t.process != top.key {
                        *t = VramTrack {
                            process: top.key,
                            last_seen: input.t,
                            baseline: NonLocalBaseline::default(),
                            last_nonlocal: nonlocal,
                        };
                    }
                })
                .or_insert(VramTrack {
                    process: top.key,
                    last_seen: input.t,
                    baseline: NonLocalBaseline::default(),
                    last_nonlocal: nonlocal,
                });
            track.last_seen = input.t;
            // Item 368 (BC-3067): the baseline over the process's whole run as the top one, lowered by a level held
            // for 30 s: a game that already spilled when the collector started is judged once its non-local usage
            // drops for good (a level change, a lower setting). The top process holds memory on the adapter.
            let baseline = track.baseline.push(nonlocal, true);
            slot.nonlocal_growing = nonlocal > track.last_nonlocal;
            track.last_nonlocal = nonlocal;
            slot.s = (cap > 0).then(|| nonlocal.saturating_sub(baseline) as f64 / cap as f64);
        }
        out
    }

    fn update_commit_window(&mut self, input: &SecondInput) {
        self.commit_window.push_back((
            input.mem.commit_bytes,
            input.mem.gpu_committed_bytes,
            input.mem.vm_commit_bytes,
        ));
        while self.commit_window.len() > COMMIT_GROWTH_WINDOW_SECONDS {
            self.commit_window.pop_front();
        }
    }

    /// The causes (§8 e) that do not read the ON-mask of a smoothed resource, computed on a second's arrival with the
    /// commit window, the MEM_BW rules and the model's card of that second: COMMIT's, and MEM_BW's (ON while a rule
    /// holds, `mem_bw_on`).
    fn fixed_causality(&self, mem_bw_on: bool) -> Vec<(ResourceId, Mark)> {
        let mut marks = Vec::new();
        if let (Some(first), Some(last)) = (self.commit_window.front(), self.commit_window.back())
            && let (Some(c0), Some(c1)) = (first.0, last.0)
            && c1 > c0
        {
            let growth = (c1 - c0) as f64;
            let share = |a: Option<u64>, b: Option<u64>| match (a, b) {
                (Some(a), Some(b)) if b > a => (b - a) as f64 / growth,
                _ => 0.0,
            };
            if share(first.1, last.1) >= COMMIT_CAUSE_SHARE
                && let Some(d) = self.ai.model_gpu(&self.inv)
            {
                marks.push((ResourceId::COMMIT, Mark::CausedBy(ResourceId::vram(d))));
            }
            if share(first.2, last.2) >= COMMIT_CAUSE_SHARE {
                marks.push((ResourceId::COMMIT, Mark::CausedByVm));
            }
        }
        if mem_bw_on {
            marks.push((ResourceId::CPU_ALL, Mark::CausedBy(ResourceId::MEM_BW)));
            marks.push((ResourceId::CPU_1T, Mark::CausedBy(ResourceId::MEM_BW)));
            // D24 (DEC-135): while rule (i) (partial offload) holds, the model does not fit in VRAM, so MEM_BW is
            // caused by the dGPU's VRAM. The mark excludes MEM_BW only while that VRAM is ON (`Mark::excludes`).
            if self.mem_bw_rules.offload_now
                && self.offload_secs >= score::MEM_BW_OFFLOAD_SECONDS
                && let Some(d) = self.ai.model_gpu(&self.inv)
            {
                marks.push((ResourceId::MEM_BW, Mark::CausedBy(ResourceId::vram(d))));
            }
        }
        marks
    }

    /// Finalizes pending episodes whose merge window has passed.
    fn flush_pending(&mut self, t: Timestamp) {
        let rs: Vec<ResourceId> = self.episodes.keys().copied().collect();
        for r in rs {
            let Some(track) = self.episodes.get_mut(&r) else {
                continue;
            };
            let expired = track.pending.as_ref().is_some_and(|p| {
                (t.micros() - p.last) / SECOND_US - 1 > EPISODE_MERGE_GAP_SECONDS
                    && track.current.as_ref().is_none_or(|c| {
                        (c.start - p.last) / SECOND_US - 1 > EPISODE_MERGE_GAP_SECONDS
                    })
            });
            if expired && let Some(p) = track.pending.take() {
                self.emit(r, p);
            }
        }
    }

    fn feed_run(&mut self, r: ResourceId, t: Timestamp, s: RunSample) {
        let in_run = s.raw.is_some_and(|x| x >= EPISODE_RUN);
        if !in_run {
            if s.on
                && let Some(cur) = self.episodes.get_mut(&r).and_then(|e| e.current.as_mut())
            {
                cur.had_on = true;
            }
            self.close_run(r);
            return;
        }
        let track = self.episodes.entry(r).or_default();
        let run = track.current.get_or_insert_with(|| Run {
            start: t.micros(),
            last: t.micros(),
            ..Run::default()
        });
        run.last = t.micros();
        run.had_on |= s.on;
        run.conf_sum += s.confidence;
        run.seconds += 1;
        run.tags = run.tags.union(s.tags);
        if let Some(w) = s.workload {
            *run.workloads.entry(w.code()).or_default() += 1;
        }
        for (_, img, v) in s.use_by {
            run.use_by
                .entry(img.to_ascii_lowercase())
                .or_insert_with(|| (img, 0.0))
                .1 += v;
            run.total += v;
        }
        run.total += s.other;
    }

    fn close_run(&mut self, r: ResourceId) {
        let Some(track) = self.episodes.get_mut(&r) else {
            return;
        };
        let Some(run) = track.current.take() else {
            return;
        };
        if !run.had_on {
            return;
        }
        match track.pending.take() {
            Some(mut p) if (run.start - p.last) / SECOND_US - 1 <= EPISODE_MERGE_GAP_SECONDS => {
                p.absorb(run);
                track.pending = Some(p);
            }
            Some(p) => {
                track.pending = Some(run);
                self.emit(r, p);
            }
            None => track.pending = Some(run),
        }
    }

    fn emit(&mut self, r: ResourceId, run: Run) {
        let secs = (run.last - run.start) / SECOND_US + 1;
        if secs < EPISODE_MIN_SECONDS {
            self.transients += 1;
            return;
        }
        let mean = if run.seconds > 0 {
            run.conf_sum / f64::from(run.seconds)
        } else {
            0.0
        };
        let workload = run
            .workloads
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .and_then(|(code, _)| Workload::from_code(*code));
        let mut top: Vec<ImageShare> = if run.total > 0.0 {
            run.use_by
                .values()
                .map(|(img, v)| ImageShare {
                    image: img.clone(),
                    share: v / run.total,
                })
                .filter(|p| p.share >= EPISODE_SHARE_MIN)
                .collect()
        } else {
            Vec::new()
        };
        top.sort_by(|a, b| b.share.total_cmp(&a.share));
        self.finished.push(Episode {
            resource: r,
            start: Timestamp::from_micros(run.start),
            end: Timestamp::from_micros(run.last + SECOND_US),
            sustained: secs >= SUSTAINED_SECONDS,
            tags: run.tags,
            confidence: mean * (secs as f64 / 30.0).sqrt().min(1.0),
            workload,
            top,
        });
    }
}

/// The causes (§8 e) that read the ON-mask of a smoothed resource, once the second's S̃ is known: a pagefile disk
/// caused by MEM, a GPU caused by its VRAM, CPU_1T suppressed by CPU_ALL.
fn on_causality(
    inv: &Inventory,
    input: &SecondInput,
    on: &[ResourceId],
    vram_ev: &[VramEvidence],
) -> Vec<(ResourceId, Mark)> {
    let mut marks = Vec::new();
    let h = finite(input.mem.pages_input_per_s);
    if on.contains(&ResourceId::MEM) && h.is_some_and(|h| h >= PAGING_PAGES_PER_S) {
        for (i, d) in inv.disks.iter().enumerate() {
            if d.pagefile {
                marks.push((ResourceId::disk(i), Mark::CausedBy(ResourceId::MEM)));
            }
        }
    }
    for (a, ev) in vram_ev.iter().enumerate() {
        if on.contains(&ResourceId::vram(a)) && ev.s.is_some_and(|s| s >= SPILL_S) {
            marks.push((ResourceId::gpu(a), Mark::CausedBy(ResourceId::vram(a))));
        }
    }
    if on.contains(&ResourceId::CPU_ALL) {
        marks.push((ResourceId::CPU_1T, Mark::Suppressed));
    }
    marks
}

/// Resources that count in the mean coverage of an UNCONSTRAINED or CAPPED second: the machine-wide ones
/// always, and a GPU, disk or interface only when this second has an entry for it (a disconnected interface
/// is not missing data).
fn measured(input: &SecondInput, r: ResourceId) -> bool {
    let idx = usize::from(r.index);
    match r.kind {
        ResourceKind::Gpu | ResourceKind::Vram => input.gpu(idx).is_some(),
        ResourceKind::Disk => input.disks.iter().any(|d| d.disk == idx),
        ResourceKind::Net => input.nets.iter().any(|n| n.interface == idx),
        _ => true,
    }
}

fn gpu_signals(input: &SecondInput, adapter: usize) -> GpuSignals {
    input.gpu(adapter).copied().unwrap_or(GpuSignals {
        adapter,
        ..GpuSignals::default()
    })
}

fn disk_signals(input: &SecondInput, disk: usize) -> DiskSignals {
    input
        .disks
        .iter()
        .find(|d| d.disk == disk)
        .copied()
        .unwrap_or(DiskSignals {
            disk,
            ..DiskSignals::default()
        })
}

fn net_signals(input: &SecondInput, interface: usize) -> NetSignals {
    input
        .nets
        .iter()
        .find(|n| n.interface == interface)
        .copied()
        .unwrap_or(NetSignals {
            interface,
            ..NetSignals::default()
        })
}

/// The idle gate's verdict for one second (§8 a), as the classifier computes it: the collector uses it as the
/// keep hint of the second's process rows before the classifier runs. The gate has no state across seconds.
pub fn is_active(input: &SecondInput, inventory: &Inventory, cfg: &ClassifierConfig) -> bool {
    gate_of(input, inventory, cfg).0
}

/// The UTC grid on which the store keeps the process rows of an IDLE second (`perfy_store::procs::IDLE_GRID_US`;
/// the collector checks that the two agree). Off this grid the classifier gets no process section for an IDLE
/// second, live and in a replay alike (storage.md §5).
pub const PROCESS_IDLE_GRID_US: i64 = 10_000_000;

/// Whether the idle gate can judge the second (LV-03, BC-2820): it has CPU busy time or a process section, or its
/// process section was thinned by the store's IDLE grid ([`SecondInput::processes_thinned`]). Off the grid the store
/// keeps no process rows for an IDLE second, so the section is absent by design there (LV-SR-01: a PC without
/// per-CPU busy time read as unlabelled for 9 of 10 idle seconds); a stall leaves it absent without the flag, and the
/// other inputs never stand in for it (RND-SR-01: GPU, disk or memory readings that still arrive during a stall made
/// it IDLE). A second the gate cannot judge is ACTIVE when another input holds a condition, and otherwise unlabelled,
/// never IDLE.
pub fn judged(input: &SecondInput) -> bool {
    ratio(input.cpu.busy).is_some() || input.processes.is_some() || input.processes_thinned
}
/// Explain's note on a second the gate cannot judge ([`judged`]).
pub const NO_LABEL_NOTE: &str = "no label: no CPU busy time and no process section (and none thinned away by the \
                                 store), so the idle gate cannot tell an idle PC from missing data; the second is a \
                                 gap";

/// A second the gate cannot judge: no label, no state change (the next second sees a gap), and its Explain trace.
fn unlabelled_second(input: &SecondInput, gate: Vec<(String, bool)>) -> (TickLabel, Detail) {
    let detail = Detail {
        gate,
        active: false,
        workload: None,
        scores: Vec::new(),
        tracks: Vec::new(),
        capped: CappedTest::default(),
        quantised_override: None,
        dominant_note: vec![NO_LABEL_NOTE.into()],
        confidence: None,
        tag_notes: Vec::new(),
        vr: false,
        frames_usable: false,
        ai: None,
    };
    (TickLabel::unlabelled(input.t), detail)
}

/// The idle gate (§8 a) without the classifier's state.
fn gate_of(
    input: &SecondInput,
    inventory: &Inventory,
    cfg: &ClassifierConfig,
) -> (bool, Vec<(String, bool)>) {
    let no_vram: Vec<VramEvidence> = Vec::new();
    let ctx = ScoreContext {
        inv: inventory,
        wan_bps: cfg.wan_bps,
        workload: None,
        frames: None,
        frames_applicable: false,
        vram: &no_vram,
        render_gpu: inventory.render_gpu(input),
        model_gpu: inventory.dgpu(),
    };
    let fg_top = score::top_thread(input, None);
    idle_gate(input, &ctx, fg_top.as_ref())
}

/// The idle gate (§8 a): the second is ACTIVE if any condition holds. Thread time counts only for threads
/// with w = 1, which before workload tagging means the foreground tree.
fn idle_gate(
    input: &SecondInput,
    ctx: &ScoreContext,
    fg_top: Option<&TopThread>,
) -> (bool, Vec<(String, bool)>) {
    let mut gate = Vec::new();
    let mut add = |name: String, value: Option<bool>| match value {
        Some(v) => gate.push((name, v)),
        None => gate.push((format!("{name}: missing"), false)),
    };
    let busy = ratio(input.cpu.busy);
    add(
        format!("busy {:.2} >= {IDLE_BUSY}", busy.unwrap_or(0.0)),
        busy.map(|b| b >= IDLE_BUSY),
    );
    let t = input
        .processes
        .as_ref()
        .map(|_| fg_top.filter(|t| t.w >= 1.0).map_or(0.0, |t| t.t));
    add(
        format!("foreground thread {:.2} >= {IDLE_THREAD}", t.unwrap_or(0.0)),
        t.map(|t| t >= IDLE_THREAD),
    );
    // The adapter's activity, every engine counted (`GpuSignals::busy`): a hardware encode or decode alone keeps the
    // second ACTIVE, although it does not load the GPU score's `g` (REL-F05).
    let g = input.gpus.iter().filter_map(|g| g.busy()).reduce(f64::max);
    add(
        format!("GPU activity {:.2} >= {IDLE_GPU}", g.unwrap_or(0.0)),
        g.map(|g| g >= IDLE_GPU),
    );
    if let Some(fr) = input.frames {
        let fps = finite(fr.fps);
        add(
            format!("presents {:.0} fps >= {IDLE_FPS}", fps.unwrap_or(0.0)),
            fps.map(|f| f >= IDLE_FPS),
        );
    }
    for d in &input.disks {
        let b = ratio(d.busy);
        let bytes = match (finite(d.read_bytes_per_s), finite(d.write_bytes_per_s)) {
            (None, None) => None,
            (r, w) => Some(r.unwrap_or(0.0) + w.unwrap_or(0.0)),
        };
        let v = match (b, bytes) {
            (None, None) => None,
            (b, bytes) => Some(
                b.is_some_and(|b| b >= IDLE_DISK_BUSY)
                    || bytes.is_some_and(|x| x >= IDLE_DISK_BYTES_PER_S),
            ),
        };
        add(format!("Disk {} busy or throughput", d.disk), v);
    }
    for n in &input.nets {
        let u = score::net_utilisation(n, ctx);
        add(
            format!(
                "Network {} u_net {:.2} >= {IDLE_NET}",
                n.interface,
                u.unwrap_or(0.0)
            ),
            u.map(|u| u >= IDLE_NET),
        );
    }
    let mem = score::mem(input).s;
    add(
        format!("Memory S {:.2} > 0", mem.unwrap_or(0.0)),
        mem.map(|s| s > 0.0),
    );
    let active = gate.iter().any(|(_, v)| *v);
    (active, gate)
}

/// Per-process consumption of a resource this second (§10).
fn consumption(
    r: ResourceId,
    input: &SecondInput,
    top: Option<&TopThread>,
) -> Vec<(ProcessKey, String, f64)> {
    let Some(procs) = input.processes.as_deref() else {
        return Vec::new();
    };
    let idx = usize::from(r.index);
    let value = |p: &ProcessSample| -> f64 {
        let v = match r.kind {
            ResourceKind::CpuAll | ResourceKind::MemBw => p.cpu,
            ResourceKind::Cpu1T => {
                if top.is_some_and(|t| t.process == p.key) {
                    top.map_or(0.0, |t| t.t)
                } else {
                    0.0
                }
            }
            ResourceKind::Mem | ResourceKind::Commit => p.private_bytes as f64,
            ResourceKind::Gpu => {
                let g = p.gpu_on(idx);
                g.util_3d + g.util_compute
            }
            ResourceKind::Vram => {
                let g = p.gpu_on(idx);
                g.local_bytes.saturating_add(g.nonlocal_bytes) as f64
            }
            ResourceKind::Disk => p.io_bytes_per_s,
            ResourceKind::Net => 0.0,
        };
        if v.is_finite() { v.max(0.0) } else { 0.0 }
    };
    procs
        .iter()
        .filter(|p| p.key.pid != 0)
        .map(|p| (p.key, p.image.clone(), value(p)))
        .filter(|(_, _, v)| *v > 0.0)
        .collect()
}

/// Use of a resource this second by the processes outside the snapshot's list (the "other" bucket, §10).
fn other_use(r: ResourceId, input: &SecondInput) -> f64 {
    let Some(o) = input.other else {
        return 0.0;
    };
    let v = match r.kind {
        ResourceKind::CpuAll | ResourceKind::MemBw => o.cpu,
        ResourceKind::Mem | ResourceKind::Commit => o.private_bytes as f64,
        ResourceKind::Disk => o.io_bytes_per_s,
        ResourceKind::Cpu1T | ResourceKind::Gpu | ResourceKind::Vram | ResourceKind::Net => 0.0,
    };
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

fn top_list(
    r: ResourceId,
    use_by: &[(ProcessKey, String, f64)],
    other: f64,
    top: Option<&TopThread>,
) -> ResourceTop {
    let total: f64 = use_by.iter().map(|(_, _, v)| v).sum::<f64>() + other;
    let mut list: Vec<ProcessShare> = use_by
        .iter()
        .map(|(k, img, v)| ProcessShare {
            process: *k,
            image: img.clone(),
            share: if total > 0.0 { v / total } else { 0.0 },
            tid: (r.kind == ResourceKind::Cpu1T)
                .then(|| top.filter(|t| t.process == *k).map(|t| t.tid))
                .flatten(),
        })
        .collect();
    list.sort_by(|a, b| b.share.total_cmp(&a.share));
    list.truncate(TOP_PROCESSES);
    let listed: f64 = list.iter().map(|p| p.share).sum();
    ResourceTop {
        resource: r,
        processes: list,
        other: if total > 0.0 {
            (1.0 - listed).max(0.0)
        } else {
            0.0
        },
    }
}

/// The tags that describe a resource kind (§6), for episode tag sets.
pub fn resource_tags(tags: Tags, kind: ResourceKind) -> Tags {
    let mut out = Tags::EMPTY;
    for t in tags.iter() {
        let belongs = match t {
            Tag::PptLimit
            | Tag::TdcLimit
            | Tag::EdcLimit
            | Tag::ProbablePowerLimit
            | Tag::ThermalLimit
            | Tag::ClockDeficit
            | Tag::ParkedCcd
            | Tag::ThreadPool
            | Tag::Pl1Limit
            | Tag::Pl2Limit
            | Tag::CurrentLimit
            | Tag::Prochot => kind == ResourceKind::CpuAll,
            Tag::BgSpinner => kind == ResourceKind::Cpu1T,
            // A game's placement on the cores (cpu-support.md §6.3): its single thread or all its cores.
            Tag::EcoreMisplaced | Tag::CcdSplitGame => {
                matches!(kind, ResourceKind::Cpu1T | ResourceKind::CpuAll)
            }
            Tag::X3dMisplaced | Tag::VsyncQuantised => {
                matches!(
                    kind,
                    ResourceKind::Cpu1T | ResourceKind::CpuAll | ResourceKind::Gpu
                ) && (t == Tag::VsyncQuantised || kind != ResourceKind::Gpu)
            }
            Tag::Paging | Tag::CompressionGrowth | Tag::StandbyDepleted => {
                kind == ResourceKind::Mem
            }
            Tag::CommitHigh | Tag::PagefileGrew | Tag::VmAtCap => kind == ResourceKind::Commit,
            Tag::Power | Tag::Thermal | Tag::Stutter | Tag::EncoderBound | Tag::VramBw => {
                kind == ResourceKind::Gpu
            }
            Tag::VramFull | Tag::Spill => kind == ResourceKind::Vram,
            Tag::SmrCliff | Tag::StutterDisk | Tag::NvmeThermal => kind == ResourceKind::Disk,
            Tag::Retrans | Tag::WifiDegraded | Tag::WanBound | Tag::AirLink => {
                kind == ResourceKind::Net
            }
            // AI inference (ai-inference.md §4.5): the model's placement concerns VRAM and the RAM part MEM_BW.
            Tag::Offload => matches!(kind, ResourceKind::Vram | ResourceKind::MemBw),
            Tag::Prefill | Tag::Generate | Tag::WrongGpu => kind == ResourceKind::Gpu,
            Tag::VramTaken | Tag::KvGrowth => kind == ResourceKind::Vram,
            Tag::CpuSplit => matches!(kind, ResourceKind::MemBw | ResourceKind::CpuAll),
            // RENDER (DEC-172): a CPU render describes the cores, a GPU render and a hardware encode the card.
            Tag::RenderCpu => kind == ResourceKind::CpuAll,
            Tag::RenderGpu | Tag::RenderHwenc => kind == ResourceKind::Gpu,
            // Item 411 (G-05, G-12): the card's cooling and its PCIe link.
            Tag::GpuHwThermal | Tag::GpuFanStopped | Tag::GpuHotGap | Tag::PcieSlow => {
                kind == ResourceKind::Gpu
            }
        };
        out.set(t, belongs);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(busy: impl Fn(i64) -> f64, n: i64) -> Vec<SecondInput> {
        (0..n)
            .map(|t| {
                let mut i = SecondInput::empty(Timestamp::from_secs(t));
                i.cpu.busy = Some(busy(t));
                i.cpu.busy_core = Some(busy(t));
                i.mem.available = Some(0.5);
                i
            })
            .collect()
    }

    fn run(frames: &[SecondInput]) -> (Vec<TickLabel>, Vec<Episode>) {
        classify(
            frames,
            &Inventory::reference_machine(),
            &ClassifierConfig::default(),
        )
    }

    #[test]
    fn median_handles_odd_even_and_empty() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![0.3, 0.1, 0.2]), Some(0.2));
        assert_eq!(median(vec![0.1, 0.2, 0.3, 0.4]), Some(0.25));
    }

    #[test]
    fn hysteresis_switches_at_its_thresholds_without_time_holds() {
        let mut tr = Track::default();
        let states: Vec<bool> = [
            Some(0.59),
            Some(0.6),
            Some(0.4),
            Some(0.39),
            Some(0.59),
            Some(0.9),
            None,
        ]
        .iter()
        .map(|s| {
            tr.settle(*s);
            tr.on
        })
        .collect();
        assert_eq!(states, [false, true, true, false, false, true, false]);
    }

    #[test]
    fn the_smoothed_score_is_the_median_centred_on_its_second() {
        let mut tr = Track::default();
        for s in [0.0, 0.2, 1.0, 1.0, 0.0] {
            tr.push(Some(s));
        }
        // Second 2 with two seconds on each side: median of 0, .2, 1, 1, 0.
        assert_eq!(tr.smoothed(2), Some(0.2));
        // At the end of the input: second 3 has 1 to 4 (one after it), second 4 has 2 to 4.
        assert_eq!(tr.smoothed(1), Some(0.6));
        assert_eq!(tr.smoothed(0), Some(1.0));
    }

    #[test]
    fn a_long_cpu_run_is_one_cpu_all_episode() {
        let frames = trace(|t| if (30..330).contains(&t) { 1.0 } else { 0.02 }, 400);
        let (labels, episodes) = run(&frames);
        let cpu: Vec<&Episode> = episodes
            .iter()
            .filter(|e| e.resource == ResourceId::CPU_ALL)
            .collect();
        assert_eq!(cpu.len(), 1);
        assert_eq!(cpu[0].start, Timestamp::from_secs(30));
        assert_eq!(cpu[0].end, Timestamp::from_secs(330));
        assert!(cpu[0].sustained);
        assert_eq!(labels[100].dominant, Some(ResourceId::CPU_ALL));
        assert_eq!(labels[10].state, State::Idle);
    }

    #[test]
    fn short_bursts_are_transients() {
        let frames = trace(|t| if (50..56).contains(&t) { 1.0 } else { 0.02 }, 100);
        let mut c = Classifier::new(Inventory::reference_machine(), ClassifierConfig::default());
        let mut out = Vec::new();
        for f in &frames {
            c.push(f.clone(), &mut out);
        }
        assert_eq!(c.transients(), 1);
        assert!(c.finish().is_empty());
    }

    #[test]
    fn runs_separated_by_a_short_gap_merge() {
        let frames = trace(
            |t| {
                if (10..40).contains(&t) || (50..80).contains(&t) {
                    1.0
                } else {
                    0.02
                }
            },
            120,
        );
        let (_, episodes) = run(&frames);
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].start, Timestamp::from_secs(10));
        assert_eq!(episodes[0].end, Timestamp::from_secs(80));
    }

    #[test]
    fn an_absent_interface_does_not_lower_unconstrained_confidence() {
        let mut frames = trace(|_| 0.5, 3);
        for f in &mut frames {
            f.nets.push(NetSignals {
                interface: 0,
                rx_bytes_per_s: Some(1e3),
                tx_bytes_per_s: Some(1e3),
                phy_bps: Some(1e9),
                errors_per_s: Some(0.0),
                ..NetSignals::default()
            });
        }
        // The reference machine has a second interface that reports nothing this second; a machine without
        // it must get the same confidence.
        let reference = Inventory::reference_machine();
        let mut single = reference.clone();
        single.nets.truncate(1);
        let cfg = ClassifierConfig::default();
        let (with_absent, _) = classify(&frames, &reference, &cfg);
        let (without, _) = classify(&frames, &single, &cfg);
        assert_eq!(with_absent[2].state, State::Unconstrained);
        assert_eq!(with_absent[2].confidence, without[2].confidence);
    }

    #[test]
    fn a_time_gap_restarts_smoothing_and_hysteresis() {
        // Busy before the gap; after it two seconds at S = 0, then busy again. Across the gap the window of the
        // first second after it would hold the busy seconds before it (median 1).
        let mut frames = trace(|t| if t == 5 || t == 6 { 0.5 } else { 1.0 }, 10);
        for (i, f) in frames.iter_mut().enumerate().skip(5) {
            f.t = Timestamp::from_secs(100 + i as i64);
        }
        let (labels, _) = run(&frames);
        assert!(labels[4].is_on(ResourceId::CPU_ALL));
        assert_eq!(labels[5].state, State::Unconstrained);
        assert_eq!(labels[5].smoothed_of(ResourceId::CPU_ALL), Some(0.0));
        assert!(!labels[5].is_on(ResourceId::CPU_ALL));
        assert!(labels[7].is_on(ResourceId::CPU_ALL));
    }

    /// Seconds 0..n at CPU busy .5 (ACTIVE, CPU S = 0) with the NVMe disk 0 at queue 2 and 20 ms latency over
    /// `busy` and idle elsewhere.
    fn disk_trace(busy: std::ops::Range<i64>, n: i64) -> Vec<SecondInput> {
        let mut frames = trace(|_| 0.5, n);
        for f in &mut frames {
            let t = f.t.micros() / SECOND_US;
            let on = busy.contains(&t);
            f.disks.push(DiskSignals {
                disk: 0,
                queue: Some(if on { 2.0 } else { 0.0 }),
                latency_ms: Some(if on { 20.0 } else { 0.0 }),
                ..DiskSignals::default()
            });
        }
        frames
    }

    #[test]
    fn a_disk_burst_is_limiter_exactly_over_its_seconds() {
        let frames = disk_trace(10..20, 30);
        let (labels, _) = run(&frames);
        let disk = ResourceId::disk(0);
        let s = |t: usize| labels[t].smoothed_of(disk);
        assert_eq!(
            (s(9), s(10), s(19), s(20)),
            (Some(0.0), Some(1.0), Some(1.0), Some(0.0))
        );
        let limiter: Vec<usize> = labels
            .iter()
            .enumerate()
            .filter(|(_, l)| l.dominant == Some(disk))
            .map(|(t, _)| t)
            .collect();
        assert_eq!(
            limiter,
            (10..20).collect::<Vec<_>>(),
            "no onset delay and no tail"
        );
    }

    #[test]
    fn a_spike_of_one_or_two_seconds_turns_nothing_on() {
        for len in [1, 2] {
            let frames = disk_trace(10..10 + len, 30);
            let (labels, _) = run(&frames);
            assert!(
                labels.iter().all(|l| !l.is_on(ResourceId::disk(0))),
                "a spike of {len} s"
            );
        }
    }

    #[test]
    fn a_score_between_the_thresholds_does_not_flap() {
        // CPU_ALL S = ramp(u, .8, .97): u .8765 and .8935 give S .45 and .55. ON from a busy run, it stays ON
        // through the band; OFF from S = 0, it stays OFF through it.
        let band = |t: i64| if t % 2 == 0 { 0.8765 } else { 0.8935 };
        let frames = trace(
            |t| match t {
                0..10 => 1.0,
                10..40 => band(t),
                40..60 => 0.5,
                _ => band(t),
            },
            90,
        );
        let (labels, _) = run(&frames);
        for (t, l) in labels.iter().enumerate() {
            let s = l.smoothed_of(ResourceId::CPU_ALL).unwrap_or(0.0);
            if (12..38).contains(&t) || (62..88).contains(&t) {
                assert!((0.4..0.6).contains(&s), "second {t}: S~ {s} is in the band");
            }
            let expected = t < 40;
            assert_eq!(
                l.is_on(ResourceId::CPU_ALL),
                expected,
                "second {t} (S~ {s})"
            );
        }
    }

    #[test]
    fn on_follows_the_smoothed_score_and_its_thresholds() {
        // For any sequence of scores, a resource is never ON below .4 and always ON from .6 (DEC-224).
        perfy_testkit::check("on-follows-s-tilde", 500, |rng, _| {
            let n = 20 + rng.below(40) as i64;
            let levels: Vec<f64> = (0..n).map(|_| rng.unit_f64()).collect();
            let mut frames = trace(|_| 0.5, n);
            for (f, level) in frames.iter_mut().zip(&levels) {
                // NVMe latency term: S = ramp(L, 2, 10) at queue 1.
                f.disks.push(DiskSignals {
                    disk: 0,
                    queue: Some(1.0),
                    latency_ms: Some(2.0 + 8.0 * level),
                    ..DiskSignals::default()
                });
            }
            let (labels, _) = run(&frames);
            let disk = ResourceId::disk(0);
            for l in &labels {
                let s = l
                    .smoothed_of(disk)
                    .ok_or_else(|| format!("{:?}: no S~", l.t))?;
                if l.is_on(disk) && s < OFF_THRESHOLD {
                    return Err(format!("{:?}: ON at S~ {s}", l.t));
                }
                if l.dominant == Some(disk) && s < OFF_THRESHOLD {
                    return Err(format!("{:?}: limiter at S~ {s}", l.t));
                }
                if s >= ONSET && !l.is_on(disk) {
                    return Err(format!("{:?}: OFF at S~ {s}", l.t));
                }
            }
            Ok(())
        });
    }

    #[test]
    fn the_end_of_the_input_settles_the_last_seconds_with_the_samples_that_exist() {
        let frames = disk_trace(0..8, 10);
        let mut c = Classifier::new(Inventory::reference_machine(), ClassifierConfig::default());
        let mut out = Vec::new();
        for f in &frames {
            c.push(f.clone(), &mut out);
        }
        assert_eq!(out.len(), 8, "seconds 8 and 9 wait for their look-ahead");
        assert_eq!(c.pending(), Some(Timestamp::from_secs(8)));
        c.flush(&mut out);
        assert_eq!(c.pending(), None);
        let disk = ResourceId::disk(0);
        let tail: Vec<(Option<f64>, bool)> = out
            .iter()
            .skip(8)
            .map(|s| (s.label.smoothed_of(disk), s.label.is_on(disk)))
            .collect();
        // Second 8: median of 6..9 (1, 1, 0, 0) = .5, in the band after ON; second 9: median of 7..9 = 0.
        assert_eq!(tail, [(Some(0.5), true), (Some(0.0), false)]);
        let ticks: Vec<Timestamp> = out.iter().map(|s| s.label.t).collect();
        let inputs: Vec<Timestamp> = out.iter().map(|s| s.input.t).collect();
        assert_eq!(ticks, frames.iter().map(|f| f.t).collect::<Vec<_>>());
        assert_eq!(inputs, ticks, "each label comes with its own input");
    }
    #[test]
    fn a_second_whose_arrival_panics_is_a_gap_and_shifts_no_later_window() {
        // Varied disk levels, so that every window tells its seconds apart; the arrival of second 12 panics after
        // all its work (the caller catches it, as the collector's worker does).
        let level = |t: i64| [0.1, 0.9, 0.3, 0.7, 0.5, 0.95, 0.2][(t % 7) as usize];
        let mut frames = trace(|_| 0.5, 30);
        for f in &mut frames {
            let t = f.t.micros() / SECOND_US;
            f.disks.push(DiskSignals {
                disk: 0,
                queue: Some(1.0),
                latency_ms: Some(2.0 + 8.0 * level(t)),
                ..DiskSignals::default()
            });
        }
        let lost = Timestamp::from_secs(12);
        let mut c = Classifier::new(Inventory::reference_machine(), ClassifierConfig::default());
        c.fail_at = Some(lost);
        let mut out = Vec::new();
        for f in &frames {
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                c.push(f.clone(), &mut out);
            }));
            assert_eq!(caught.is_err(), f.t == lost);
        }
        c.flush(&mut out);
        // The same input with second 12 dropped before the classifier: a gap.
        let without: Vec<SecondInput> = frames.iter().filter(|f| f.t != lost).cloned().collect();
        let (expected, _) = run(&without);
        let got: Vec<TickLabel> = out.into_iter().map(|s| s.label).collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn the_median_of_two_or_five_values() {
        assert_eq!(median(vec![0.75, 0.25]), Some(0.5));
        assert_eq!(median(vec![0.5, 0.1, 0.4, 0.2, 0.3]), Some(0.3));
    }

    /// CPU busy 1 over the `spans` (start, end exclusive; CPU_ALL S = 1) and .02 elsewhere, `n` seconds.
    fn runs(spans: &[(i64, i64)], n: i64) -> Vec<SecondInput> {
        trace(
            |t| {
                if spans.iter().any(|&(start, end)| (start..end).contains(&t)) {
                    1.0
                } else {
                    0.02
                }
            },
            n,
        )
    }

    fn cpu_episodes(frames: &[SecondInput]) -> Vec<Episode> {
        run(frames)
            .1
            .into_iter()
            .filter(|e| e.resource == ResourceId::CPU_ALL)
            .collect()
    }

    /// §8 d: runs at most 15 s apart are one episode; 16 s apart, two.
    #[test]
    fn runs_at_most_15_seconds_apart_merge() {
        let spans = |gap: i64| {
            cpu_episodes(&runs(&[(10, 40), (40 + gap, 70 + gap)], 120))
                .iter()
                .map(|e| (e.start.micros() / SECOND_US, e.end.micros() / SECOND_US))
                .collect::<Vec<_>>()
        };
        assert_eq!(spans(15), [(10, 85)]);
        assert_eq!(spans(16), [(10, 40), (56, 86)]);
    }

    /// Online, an episode is handed over once the 15 s after it have passed, while the next run is under way, and
    /// the runs still open say where they start.
    #[test]
    fn an_episode_is_handed_over_once_its_merge_window_has_passed() {
        let mut c = Classifier::new(Inventory::reference_machine(), ClassifierConfig::default());
        let mut out = Vec::new();
        for f in runs(&[(10, 40), (56, 100)], 66) {
            c.push(f, &mut out);
        }
        let open: Vec<i64> = c.open_starts().map(|t| t.micros() / SECOND_US).collect();
        assert_eq!(open, [56]);
        let handed: Vec<(i64, i64)> = c
            .take_episodes()
            .iter()
            .filter(|e| e.resource == ResourceId::CPU_ALL)
            .map(|e| (e.start.micros() / SECOND_US, e.end.micros() / SECOND_US))
            .collect();
        assert_eq!(handed, [(10, 40)]);
        assert!(c.take_episodes().is_empty(), "handed over once");
    }

    /// §8 d: a run of 10 s is an episode, a run of 9 s a transient.
    #[test]
    fn an_episode_lasts_at_least_10_seconds() {
        assert_eq!(cpu_episodes(&runs(&[(50, 60)], 100)).len(), 1);
        assert!(cpu_episodes(&runs(&[(50, 59)], 100)).is_empty());
    }

    /// §8 d: an episode's confidence is the mean of its seconds', times √(seconds / 30) below 30 s; a merged
    /// episode keeps the mean of both runs.
    #[test]
    fn an_episode_confidence_is_the_mean_of_its_seconds_scaled_below_30_seconds() {
        let frames = runs(&[(10, 25), (60, 90), (100, 130)], 160);
        let (labels, episodes) = run(&frames);
        let second = labels[70].confidence;
        let conf: Vec<f64> = episodes
            .iter()
            .filter(|e| e.resource == ResourceId::CPU_ALL)
            .map(|e| e.confidence)
            .collect();
        assert_eq!(conf.len(), 2, "{conf:?}");
        assert!((conf[0] - second * 0.5f64.sqrt()).abs() < 1e-9, "{conf:?}");
        assert!((conf[1] - second).abs() < 1e-9, "{conf:?}");
    }

    /// §10: an episode's top images share the resource with every process, the unlisted ones included, over all
    /// its runs.
    #[test]
    fn a_merged_episode_shares_its_use_over_both_runs_and_the_other_processes() {
        let mut frames = runs(&[(10, 40), (50, 80)], 120);
        for f in &mut frames {
            let t = f.t.micros() / SECOND_US;
            let image = if t < 45 { "first.exe" } else { "second.exe" };
            f.processes = Some(vec![ProcessSample {
                key: ProcessKey {
                    pid: 10,
                    create_time: 1,
                },
                image: image.into(),
                cpu: 6.0,
                ..ProcessSample::default()
            }]);
            f.other = Some(crate::signals::OtherProcesses {
                cpu: 2.0,
                ..crate::signals::OtherProcesses::default()
            });
        }
        let e = cpu_episodes(&frames);
        let top: Vec<(&str, f64)> = e[0]
            .top
            .iter()
            .map(|p| (p.image.as_str(), p.share))
            .collect();
        assert_eq!(top, [("first.exe", 0.375), ("second.exe", 0.375)]);
    }

    /// The workload of an episode is the one of most of its seconds, also when another has a lower code.
    #[test]
    fn an_episode_takes_the_workload_of_most_of_its_seconds() {
        let mut frames = runs(&[(10, 70)], 100);
        for f in &mut frames {
            let t = f.t.micros() / SECOND_US;
            // A known compiler for the first 20 s of the run: BUILD (code 3); OTHER (code 7) for the last 40 s.
            if t < 30 {
                f.processes = Some(vec![ProcessSample {
                    key: ProcessKey {
                        pid: 10,
                        create_time: 1,
                    },
                    image: "cl.exe".into(),
                    cpu: 30.0,
                    ..ProcessSample::default()
                }]);
            }
        }
        let e = cpu_episodes(&frames);
        assert_eq!(e[0].workload, Some(Workload::Other), "{e:?}");
    }

    /// An episode carries the tags of its resource kind: each tag belongs to the kinds it describes (§6).
    #[test]
    fn each_tag_belongs_to_the_resource_kinds_it_describes() {
        use ResourceKind::*;
        let kinds = [CpuAll, Cpu1T, Mem, Commit, MemBw, Gpu, Vram, Disk, Net];
        let expected = |t: Tag| -> &'static [ResourceKind] {
            match t {
                Tag::PptLimit
                | Tag::TdcLimit
                | Tag::EdcLimit
                | Tag::ProbablePowerLimit
                | Tag::ThermalLimit
                | Tag::ClockDeficit
                | Tag::ParkedCcd
                | Tag::ThreadPool
                | Tag::Pl1Limit
                | Tag::Pl2Limit
                | Tag::CurrentLimit
                | Tag::Prochot
                | Tag::RenderCpu => &[CpuAll],
                Tag::BgSpinner => &[Cpu1T],
                Tag::EcoreMisplaced | Tag::CcdSplitGame | Tag::X3dMisplaced => &[CpuAll, Cpu1T],
                Tag::VsyncQuantised => &[CpuAll, Cpu1T, Gpu],
                Tag::Paging | Tag::CompressionGrowth | Tag::StandbyDepleted => &[Mem],
                Tag::CommitHigh | Tag::PagefileGrew | Tag::VmAtCap => &[Commit],
                Tag::Offload => &[MemBw, Vram],
                Tag::CpuSplit => &[CpuAll, MemBw],
                Tag::VramFull | Tag::Spill | Tag::VramTaken | Tag::KvGrowth => &[Vram],
                Tag::SmrCliff | Tag::StutterDisk | Tag::NvmeThermal => &[Disk],
                Tag::Retrans | Tag::WifiDegraded | Tag::WanBound | Tag::AirLink => &[Net],
                _ => &[Gpu],
            }
        };
        for &t in Tag::all() {
            let mut one = Tags::EMPTY;
            one.insert(t);
            let got: Vec<ResourceKind> = kinds
                .into_iter()
                .filter(|k| resource_tags(one, *k).contains(t))
                .collect();
            let mut want = expected(t).to_vec();
            want.sort_by_key(|k| *k as u8);
            assert_eq!(got, want, "{}", t.name());
        }
    }

    /// §10: a limiter's top list shares its use among the listed processes and the other bucket; a resource without
    /// per-process use has an empty list and no other bucket.
    #[test]
    fn a_limiter_top_list_shares_its_use_with_the_other_processes() {
        let mut frames = trace(|_| 1.0, 10);
        for f in &mut frames {
            f.processes = Some(vec![
                ProcessSample {
                    key: ProcessKey {
                        pid: 10,
                        create_time: 1,
                    },
                    image: "a.exe".into(),
                    cpu: 6.0,
                    ..ProcessSample::default()
                },
                ProcessSample {
                    key: ProcessKey {
                        pid: 11,
                        create_time: 1,
                    },
                    image: "b.exe".into(),
                    cpu: 2.0,
                    ..ProcessSample::default()
                },
            ]);
            f.other = Some(crate::signals::OtherProcesses {
                cpu: 2.0,
                ..crate::signals::OtherProcesses::default()
            });
            f.nets.push(NetSignals {
                interface: 1,
                rx_bytes_per_s: Some(100e6),
                phy_bps: Some(1e9),
                ..NetSignals::default()
            });
        }
        let (labels, _) = run(&frames);
        let top = |r: ResourceId| labels[5].top.iter().find(|t| t.resource == r).cloned();
        let cpu = top(ResourceId::CPU_ALL).expect("CPU_ALL ON");
        let shares: Vec<f64> = cpu.processes.iter().map(|p| p.share).collect();
        assert_eq!(shares, [0.6, 0.2]);
        assert!((cpu.other - 0.2).abs() < 1e-12, "{}", cpu.other);
        let net = top(ResourceId::net(1)).expect("NET ON");
        assert_eq!((net.processes.len(), net.other), (0, 0.0));
    }

    /// CPU_1T's top list names the process of the busiest thread, with that thread.
    #[test]
    fn the_cpu_1t_top_list_names_the_process_of_the_busiest_thread() {
        let mut frames = trace(|_| 0.06, 10);
        for f in &mut frames {
            let key = ProcessKey {
                pid: 40,
                create_time: 1,
            };
            f.session.foreground = Some(key);
            f.processes = Some(vec![
                ProcessSample {
                    key,
                    image: "spin.exe".into(),
                    cpu: 1.0,
                    saturated_threads: 1,
                    top_thread: Some(crate::signals::ThreadSample { tid: 7, busy: 1.0 }),
                    ..ProcessSample::default()
                },
                ProcessSample {
                    key: ProcessKey {
                        pid: 41,
                        create_time: 1,
                    },
                    image: "other.exe".into(),
                    cpu: 0.5,
                    top_thread: Some(crate::signals::ThreadSample { tid: 9, busy: 0.5 }),
                    ..ProcessSample::default()
                },
            ]);
        }
        let (labels, _) = run(&frames);
        let top = labels[5]
            .top
            .iter()
            .find(|t| t.resource == ResourceId::CPU_1T)
            .expect("CPU_1T ON");
        let names: Vec<(&str, f64, Option<u32>)> = top
            .processes
            .iter()
            .map(|p| (p.image.as_str(), p.share, p.tid))
            .collect();
        assert_eq!(names, [("spin.exe", 1.0, Some(7))]);
    }

    /// The idle gate for the collector's keep hint: an idle second is not active, a busy one is, and so is an idle
    /// one under memory pressure.
    #[test]
    fn the_idle_gate_tells_an_active_second() {
        let inv = Inventory::reference_machine();
        let cfg = ClassifierConfig::default();
        let idle = trace(|_| 0.02, 1).remove(0);
        assert!(!is_active(&idle, &inv, &cfg));
        assert!(is_active(&trace(|_| 0.5, 1).remove(0), &inv, &cfg));
        let mut pressed = idle;
        pressed.mem.available = Some(0.035);
        pressed.mem.pages_input_per_s = Some(6000.0);
        assert!(is_active(&pressed, &inv, &cfg));
    }

    /// The mean coverage of an UNCONSTRAINED second counts a GPU or a disk only when the second has an entry for it:
    /// an absent one does not lower the confidence, a disk with its readings raises it.
    #[test]
    fn unconstrained_coverage_counts_a_gpu_or_disk_only_with_an_entry() {
        let bare_frames = trace(|_| 0.5, 3);
        let mut frames = bare_frames.clone();
        for f in &mut frames {
            f.disks.push(DiskSignals {
                disk: 0,
                busy: Some(0.1),
                queue: Some(0.1),
                latency_ms: Some(1.0),
                ..DiskSignals::default()
            });
        }
        let reference = Inventory::reference_machine();
        let mut bare = reference.clone();
        bare.gpus.clear();
        bare.disks.truncate(1);
        let cfg = ClassifierConfig::default();
        let (with_absent, _) = classify(&frames, &reference, &cfg);
        let (without, _) = classify(&frames, &bare, &cfg);
        let (no_entry, _) = classify(&bare_frames, &bare, &cfg);
        assert_eq!(with_absent[2].state, State::Unconstrained);
        assert_eq!(with_absent[2].confidence, without[2].confidence);
        assert!(
            without[2].confidence > no_entry[2].confidence,
            "{} {}",
            without[2].confidence,
            no_entry[2].confidence
        );
    }

    /// §9: an UNCONSTRAINED second's margin is the distance of the busiest resource to onset; a second whose mean
    /// coverage is below .5 says so; a LIMITED second at exactly .5 does not.
    #[test]
    fn unconstrained_confidence_reads_the_margin_to_onset_and_low_coverage() {
        let (far, _) = run(&trace(|_| 0.5, 3));
        // CPU_ALL S .45: a margin of .15 to onset gives .6 + .4 x .5 of the confidence of a margin of .3 or more.
        let (near, _) = run(&trace(|_| 0.8765, 3));
        assert_eq!(
            (far[2].state, near[2].state),
            (State::Unconstrained, State::Unconstrained)
        );
        let ratio = near[2].confidence / far[2].confidence;
        assert!((ratio - 0.8).abs() < 1e-6, "{ratio}");
        assert_eq!(far[2].reason, Some(LabelReason::LowCoverage));
        let (busy, _) = run(&trace(|_| 1.0, 3));
        assert_eq!(
            (busy[2].state, busy[2].reason),
            (State::Limited, Some(LabelReason::DominantMax)),
            "CPU busy time alone: a coverage of .5"
        );
    }

    /// The tags that need a resource ON read the second's ON resources of their kind: the Wi-Fi tag while NET is ON on
    /// that interface.
    #[test]
    fn the_wifi_tag_reads_net_on_its_interface() {
        let mut frames = trace(|_| 0.5, 10);
        for f in &mut frames {
            f.nets.push(NetSignals {
                interface: 0,
                rx_bytes_per_s: Some(100e6),
                phy_bps: Some(1e9),
                rssi_dbm: Some(-75.0),
                ..NetSignals::default()
            });
        }
        let (labels, _) = run(&frames);
        assert!(labels[5].is_on(ResourceId::net(0)));
        assert!(
            labels[5].tags.contains(Tag::WifiDegraded),
            "{}",
            labels[5].tags
        );
    }

    /// §9: the confidence of the dominant resource reads its margin to the next ON resource, CPU_1T suppressed by
    /// CPU_ALL counting as none: the NVMe disk leads alone with a margin of 1, and level with CPU_ALL with a margin
    /// of 0, which leaves .6 of it.
    #[test]
    fn the_dominant_confidence_reads_the_margin_to_the_next_resource() {
        let disk_with_cpu = |busy: f64| {
            let mut frames = disk_trace(0..20, 20);
            for f in &mut frames {
                f.cpu.busy = Some(busy);
                f.cpu.busy_core = Some(busy);
            }
            run(&frames).0
        };
        let (alone, level) = (disk_with_cpu(0.5), disk_with_cpu(1.0));
        assert_eq!(
            (alone[10].dominant, level[10].dominant),
            (Some(ResourceId::disk(0)), Some(ResourceId::disk(0)))
        );
        let ratio = level[10].confidence / alone[10].confidence;
        assert!((ratio - 0.6).abs() < 1e-9, "{ratio}");
    }

    /// §8 e: paging marks the pagefile disk as caused by MEM only while MEM is ON.
    #[test]
    fn paging_without_memory_pressure_marks_no_pagefile_disk() {
        let mut frames = disk_trace(0..20, 20);
        for f in &mut frames {
            f.mem.pages_input_per_s = Some(6000.0);
        }
        let (labels, _) = run(&frames);
        assert!(!labels[10].is_on(ResourceId::MEM));
        assert!(labels[10].marks.is_empty(), "{:?}", labels[10].marks);
    }

    /// A GPU ON on its own card: the PCIe tag reads it, and its top list counts 3D and compute use.
    #[test]
    fn a_gpu_on_reads_its_link_and_its_compute_use() {
        let mut frames = trace(|_| 0.5, 10);
        for f in &mut frames {
            f.gpus = vec![GpuSignals {
                adapter: 0,
                util_3d: Some(1.0),
                util: Some(1.0),
                pcie_gen: Some(3.0),
                pcie_gen_max: Some(4.0),
                pcie_width: Some(16.0),
                pcie_width_max: Some(16.0),
                ..GpuSignals::default()
            }];
            f.processes = Some(vec![ProcessSample {
                key: ProcessKey {
                    pid: 10,
                    create_time: 1,
                },
                image: "solver.exe".into(),
                cpu: 1.0,
                gpu: vec![crate::signals::ProcessGpu {
                    adapter: 0,
                    util_compute: 0.9,
                    ..crate::signals::ProcessGpu::default()
                }],
                ..ProcessSample::default()
            }]);
        }
        let (labels, _) = run(&frames);
        assert!(labels[5].is_on(ResourceId::gpu(0)));
        assert!(labels[5].tags.contains(Tag::PcieSlow), "{}", labels[5].tags);
        let top = labels[5]
            .top
            .iter()
            .find(|t| t.resource == ResourceId::gpu(0))
            .map(|t| {
                t.processes
                    .iter()
                    .map(|p| p.image.as_str())
                    .collect::<Vec<_>>()
            });
        assert_eq!(top, Some(vec!["solver.exe"]));
    }

    /// §8 e: COMMIT is caused by the virtual machines when they hold at least half of the commit growth of the last
    /// 60 s, and by the model's VRAM when the graphics driver's commit does; a smaller share, or a commit charge that
    /// does not grow, marks nothing.
    #[test]
    fn commit_growth_mostly_in_virtual_machines_is_caused_by_them() {
        let marked = |commit_per_s: u64, vm_per_s: u64| {
            let mut frames = trace(|_| 0.5, 90);
            for (t, f) in (0u64..).zip(frames.iter_mut()) {
                f.mem.commit_bytes = Some(50_000_000_000 + t * commit_per_s);
                f.mem.vm_commit_bytes = Some(t * vm_per_s);
            }
            run(&frames).0[80]
                .marks
                .contains(&(ResourceId::COMMIT, Mark::CausedByVm))
        };
        assert!(marked(200_000_000, 160_000_000), "80 % of the growth");
        assert!(!marked(200_000_000, 20_000_000), "10 %");
        assert!(!marked(0, 20_000_000), "no commit growth");
        let mut frames = trace(|_| 0.5, 90);
        for (t, f) in (0u64..).zip(frames.iter_mut()) {
            f.mem.commit_bytes = Some(50_000_000_000 + t * 200_000_000);
            f.mem.gpu_committed_bytes = Some(t * 160_000_000);
        }
        assert!(
            run(&frames).0[80]
                .marks
                .contains(&(ResourceId::COMMIT, Mark::CausedBy(ResourceId::vram(0))))
        );
    }

    /// An IDLE second inside a limit held by hysteresis (CPU_ALL S .45 after a busy start) settles it as any second:
    /// the median around it stays above .4, so the limit holds after it.
    #[test]
    fn a_held_limit_holds_across_one_idle_second() {
        let frames = trace(
            |t| match t {
                0..10 => 1.0,
                30 => 0.02,
                _ => 0.8765,
            },
            60,
        );
        let (labels, _) = run(&frames);
        assert_eq!(labels[30].state, State::Idle);
        assert_eq!(labels[40].state, State::Limited);
    }

    /// An IDLE second's confidence is the share of the gate's inputs that were read.
    #[test]
    fn an_idle_second_is_as_confident_as_its_gate_inputs_are_read() {
        let mut frames = trace(|_| 0.02, 3);
        for f in &mut frames {
            f.processes = Some(vec![]);
        }
        let (labels, _) = run(&frames);
        assert_eq!(labels[1].state, State::Idle);
        // Busy time, the foreground thread and memory read; no GPU entry.
        assert_eq!(labels[1].confidence, 0.75);
    }
}
