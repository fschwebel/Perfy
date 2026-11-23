//! Resources and per-second raw saturation scores (docs/design/analytics.md §5, §9 coverage).
//!
//! Each score function returns the raw S of one resource for one second (0-1, `None` when no signal of the
//! resource is available), the terms that produced it (value, ramp thresholds, provenance) for Explain, the
//! coverage of its signals and the number of independent signals that pass onset (§9). A missing signal
//! drops its term and its coverage weight; it never counts as zero load. A term whose gate input is missing
//! (for example the queue gate of a disk) is unavailable as a whole.

use crate::inventory::{DiskClass, GpuKind, Inventory};
use crate::signals::{DiskSignals, GpuSignals, NetSignals, ProcessKey, SecondInput, finite, ratio};
use crate::workload::{Tree, Workload, WorkloadDecision};
use std::fmt;

/// `ramp(x, a, b) = clamp((x - a) / (b - a), 0, 1)` (§2).
pub fn ramp(x: f64, a: f64, b: f64) -> f64 {
    ((x - a) / (b - a)).clamp(0.0, 1.0)
}

/// Onset: a resource turns ON when S̃ ≥ 0.6; a signal "passes onset" when its own term reaches it (§8 c, §9).
pub const ONSET: f64 = 0.6;

/// Provisional default (§14 item 8): the integrated GPU passes the D3DKMT type filter but is tracked as a
/// sensor only, not scored as a GPU or VRAM resource. On this machine it drives no game or inference load,
/// and its "dedicated" memory is a carve-out of system RAM, so VRAM spill rules do not apply to it.
pub const SCORE_INTEGRATED_GPU: bool = false;

/// True when the adapter is scored as GPU and VRAM resources.
pub fn scored_gpu(inv: &Inventory, adapter: usize) -> bool {
    inv.gpus
        .get(adapter)
        .is_some_and(|g| g.kind == GpuKind::Discrete || SCORE_INTEGRATED_GPU)
}

/// Resource kinds; the code is stable (stored in the per-second record).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum ResourceKind {
    CpuAll = 1,
    Cpu1T = 2,
    Mem = 3,
    Commit = 4,
    MemBw = 5,
    Gpu = 6,
    Vram = 7,
    Disk = 8,
    Net = 9,
}

impl ResourceKind {
    pub const fn name(self) -> &'static str {
        match self {
            ResourceKind::CpuAll => "CPU_ALL",
            ResourceKind::Cpu1T => "CPU_1T",
            ResourceKind::Mem => "MEM",
            ResourceKind::Commit => "COMMIT",
            ResourceKind::MemBw => "MEM_BW",
            ResourceKind::Gpu => "GPU",
            ResourceKind::Vram => "VRAM",
            ResourceKind::Disk => "DISK",
            ResourceKind::Net => "NET",
        }
    }
}

/// Instances per kind that fit the u8 resource code (GPU adapters, disks, interfaces).
pub const MAX_INSTANCES: usize = 16;

/// A resource instance: a kind and, for GPU, VRAM, DISK and NET, the inventory index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId {
    pub kind: ResourceKind,
    pub index: u8,
}

impl ResourceId {
    pub const CPU_ALL: ResourceId = ResourceId::single(ResourceKind::CpuAll);
    pub const CPU_1T: ResourceId = ResourceId::single(ResourceKind::Cpu1T);
    pub const MEM: ResourceId = ResourceId::single(ResourceKind::Mem);
    pub const COMMIT: ResourceId = ResourceId::single(ResourceKind::Commit);
    pub const MEM_BW: ResourceId = ResourceId::single(ResourceKind::MemBw);

    pub const fn single(kind: ResourceKind) -> ResourceId {
        ResourceId { kind, index: 0 }
    }

    pub fn gpu(adapter: usize) -> ResourceId {
        ResourceId::indexed(ResourceKind::Gpu, adapter)
    }

    pub fn vram(adapter: usize) -> ResourceId {
        ResourceId::indexed(ResourceKind::Vram, adapter)
    }

    pub fn disk(disk: usize) -> ResourceId {
        ResourceId::indexed(ResourceKind::Disk, disk)
    }

    pub fn net(interface: usize) -> ResourceId {
        ResourceId::indexed(ResourceKind::Net, interface)
    }

    fn indexed(kind: ResourceKind, index: usize) -> ResourceId {
        ResourceId {
            kind,
            index: u8::try_from(index.min(MAX_INSTANCES - 1)).unwrap_or(0),
        }
    }

    /// Stable u8 code: kind in the high nibble, instance in the low nibble.
    pub const fn code(self) -> u8 {
        ((self.kind as u8) << 4) | (self.index & 0x0f)
    }
}

impl fmt::Display for ResourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ResourceKind::Gpu | ResourceKind::Vram | ResourceKind::Disk | ResourceKind::Net => {
                write!(f, "{}[{}]", self.kind.name(), self.index)
            }
            _ => f.write_str(self.kind.name()),
        }
    }
}

/// Every resource of the machine, in a fixed order.
pub fn resources(inv: &Inventory) -> Vec<ResourceId> {
    let mut out = vec![
        ResourceId::CPU_ALL,
        ResourceId::CPU_1T,
        ResourceId::MEM,
        ResourceId::COMMIT,
        ResourceId::MEM_BW,
    ];
    for a in (0..inv.gpus.len().min(MAX_INSTANCES)).filter(|&a| scored_gpu(inv, a)) {
        out.push(ResourceId::gpu(a));
        out.push(ResourceId::vram(a));
    }
    out.extend((0..inv.disks.len().min(MAX_INSTANCES)).map(ResourceId::disk));
    out.extend((0..inv.nets.len().min(MAX_INSTANCES)).map(ResourceId::net));
    out
}

/// Provenance tag of a threshold (§1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    /// PAL QuickSystemOverview.
    Pal,
    /// Microsoft documentation.
    Ms,
    /// Gregg's USE method.
    G,
    /// Perfy default, calibrated in M10.
    P,
}

impl Provenance {
    pub const fn tag(self) -> &'static str {
        match self {
            Provenance::Pal => "[PAL]",
            Provenance::Ms => "[MS]",
            Provenance::G => "[G]",
            Provenance::P => "[P]",
        }
    }
}

/// One signal of a score: its value, its ramp thresholds and its contribution (Explain).
#[derive(Debug, Clone, PartialEq)]
pub struct Term {
    pub signal: &'static str,
    pub value: Option<f64>,
    pub lo: f64,
    pub hi: f64,
    pub provenance: Provenance,
    /// The term's value after ramps, gates and weights; `None` when it could not be evaluated.
    pub contribution: Option<f64>,
}

/// Coverage of a resource's signals (§9): Σ weight of available signals / Σ weight of applicable signals.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Coverage {
    pub available: f64,
    pub total: f64,
    pub missing: Vec<&'static str>,
}

impl Coverage {
    fn add(&mut self, name: &'static str, weight: f64, present: bool) {
        self.total += weight;
        if present {
            self.available += weight;
        } else {
            self.missing.push(name);
        }
    }

    pub fn value(&self) -> f64 {
        if self.total > 0.0 {
            (self.available / self.total).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// Raw score of one resource in one second.
#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    pub resource: ResourceId,
    pub s: Option<f64>,
    pub terms: Vec<Term>,
    pub coverage: Coverage,
    /// Independent signals passing onset (§9: f = 1 when ≥ 2).
    pub onsets: u32,
    /// Free-text notes for Explain (gates, overrides).
    pub notes: Vec<String>,
}

impl Score {
    fn new(resource: ResourceId) -> Score {
        Score {
            resource,
            s: None,
            terms: Vec::new(),
            coverage: Coverage::default(),
            onsets: 0,
            notes: Vec::new(),
        }
    }

    /// Adds a term and folds it into S with `max`.
    fn term(
        &mut self,
        signal: &'static str,
        value: Option<f64>,
        lo: f64,
        hi: f64,
        provenance: Provenance,
        contribution: Option<f64>,
    ) {
        if let Some(c) = contribution {
            self.s = Some(self.s.map_or(c, |s| s.max(c)));
            if c >= ONSET {
                self.onsets += 1;
            }
        }
        self.terms.push(Term {
            signal,
            value,
            lo,
            hi,
            provenance,
            contribution,
        });
    }

    fn corroborator(&mut self, holds: bool) {
        if holds {
            self.onsets += 1;
        }
    }
}

/// PresentMon data usable this second (§7.2): only for the presenting GAME process, never during VR.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameView {
    /// F: median frame time, ms.
    pub f: f64,
    /// C: median CPU busy, ms.
    pub c: Option<f64>,
    /// G: median GPU busy minus the HAGS bias, ms.
    pub g: Option<f64>,
    /// Median GPU busy as reported, ms (`rb = GPU busy / F`).
    pub gpu_busy: Option<f64>,
    pub cpu_wait: Option<f64>,
    pub p99: Option<f64>,
    pub fps: Option<f64>,
    pub sync_interval: Option<u32>,
    /// Frames of the second never displayed.
    pub dropped: Option<f64>,
}

/// HAGS bias prior subtracted from GPU busy while HAGS is enabled, ms (§7.2; calibrated in M8/M10) [P].
pub const HAGS_BIAS_MS: f64 = 0.5;

impl FrameView {
    /// Usable frame data of this second, or `None`: requires a GAME workload whose members include the
    /// presenting process, and a valid frame time.
    pub fn from_input(
        input: &SecondInput,
        inv: &Inventory,
        workload: Option<&WorkloadDecision>,
    ) -> Option<FrameView> {
        let fr = input.frames?;
        let w = workload?;
        if w.workload != Workload::Game || !w.members.contains(&fr.process) {
            return None;
        }
        let f = finite(fr.frame_ms).filter(|f| *f > 0.0)?;
        // PG-06: the HAGS state of the card that draws the frames.
        let hags = inv
            .render_gpu(input)
            .and_then(|d| inv.gpus.get(d))
            .is_some_and(|g| g.hags);
        let bias = if hags { HAGS_BIAS_MS } else { 0.0 };
        let gpu_busy = finite(fr.gpu_busy_ms).map(|g| g.max(0.0));
        Some(FrameView {
            f,
            c: finite(fr.cpu_busy_ms).map(|c| c.max(0.0)),
            g: gpu_busy.map(|g| (g - bias).max(0.0)),
            gpu_busy,
            cpu_wait: finite(fr.cpu_wait_ms).map(|c| c.max(0.0)),
            p99: finite(fr.frame_p99_ms),
            fps: finite(fr.fps),
            sync_interval: fr.sync_interval,
            dropped: finite(fr.dropped).filter(|d| *d >= 0.0),
        })
    }

    /// `stutter`: frame-time p99 / p50 ≥ 2 [P].
    pub fn stutter(&self) -> bool {
        self.p99.is_some_and(|p| p / self.f >= STUTTER_RATIO)
    }
}

/// `stutter` threshold, p99 / p50 [P].
pub const STUTTER_RATIO: f64 = 2.0;

/// The readings of a process's non-local GPU memory that set its baseline from its first second, and the length of
/// a later run of readings whose highest value lowers it (§5.3, item 368) [P].
pub const NONLOCAL_BASELINE_SECONDS: usize = 30;

/// The non-local memory baseline of a process (§5.3: the VRAM `s` of the top GPU process; ai-inference.md §4.1: the
/// `offload` tag's `shared_p`), item 368 (BC-3067): the lowest reading of its first [`NONLOCAL_BASELINE_SECONDS`]
/// seconds, then lowered by every later level held that long (the highest reading of a run of that many readings in
/// a row), so that a process that already spilled when the collector started is judged once its memory drops for
/// good (a level change, a smaller part of a model in system memory), and one low reading (a counter missing for a
/// sample, a second out of the
/// stored rows) does not lower it for the rest of the run.
#[derive(Debug, Clone, Default)]
pub struct NonLocalBaseline {
    low: Option<u64>,
    /// Readings taken so far, up to [`NONLOCAL_BASELINE_SECONDS`].
    first: usize,
    /// The last readings that may lower the baseline, oldest first; at most [`NONLOCAL_BASELINE_SECONDS`].
    run: std::collections::VecDeque<u64>,
}

impl NonLocalBaseline {
    /// Takes the reading `bytes` of a second and gives the baseline. `holds` tells whether the reading may lower the
    /// baseline after the first seconds (the process holds memory on the adapter read); a second that does not ends
    /// the run.
    pub fn push(&mut self, bytes: u64, holds: bool) -> u64 {
        if self.first < NONLOCAL_BASELINE_SECONDS {
            self.first += 1;
            self.low = Some(self.low.map_or(bytes, |l| l.min(bytes)));
        }
        if holds {
            if self.run.len() == NONLOCAL_BASELINE_SECONDS {
                self.run.pop_front();
            }
            self.run.push_back(bytes);
        } else {
            self.run.clear();
        }
        if self.run.len() == NONLOCAL_BASELINE_SECONDS
            && let Some(held) = self.run.iter().copied().max()
        {
            self.low = Some(self.low.map_or(held, |l| l.min(held)));
        }
        self.low.unwrap_or(bytes)
    }
}

/// VRAM growth evidence of one adapter, maintained across seconds by the pipeline (§5.3).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VramEvidence {
    /// `s`: growth of the top GPU process's non-local usage over its [`NonLocalBaseline`] / capacity.
    pub s: Option<f64>,
    /// Adapter `TotalBytesEvicted` rose since the previous second; `None` when unknown.
    pub evictions_rising: Option<bool>,
    /// The top GPU process's non-local usage grew since the previous second.
    pub nonlocal_growing: bool,
    /// Saturated threads of the top GPU process (the one whose non-local growth `s` measures); `None`
    /// when it has no row this second. #84: a process computing part of its work on many CPU threads
    /// holds host-side buffers in non-local memory on purpose, which growth alone cannot tell from a
    /// spill.
    pub top_saturated_threads: Option<u32>,
}

/// Per-second context shared by the score functions.
pub struct ScoreContext<'a> {
    pub inv: &'a Inventory,
    pub wan_bps: Option<f64>,
    /// The second's workload; `None` for IDLE seconds.
    pub workload: Option<&'a WorkloadDecision>,
    pub frames: Option<FrameView>,
    /// PresentMon is expected this second (GAME workload): its absence lowers coverage.
    pub frames_applicable: bool,
    /// Per adapter, indexed like `Inventory::gpus`.
    pub vram: &'a [VramEvidence],
    /// The adapter the second's frames are drawn on ([`Inventory::render_gpu`], PG-06): the one PresentMon's GPU
    /// busy and coverage belong to.
    pub render_gpu: Option<usize>,
    /// The discrete adapter the local model holds its memory on (the AI state's, from its last AI second), else
    /// [`Inventory::dgpu`] (PG-06): the one the MEM_BW offload rule reads.
    pub model_gpu: Option<usize>,
}

/// The busiest thread of the second and the facts CPU_1T needs about its process (§5.1).
#[derive(Debug, Clone, PartialEq)]
pub struct TopThread {
    pub process: ProcessKey,
    pub image: String,
    pub tid: u32,
    /// `t`: CPU fraction of the thread.
    pub t: f64,
    /// `k`: threads of its process at ≥ 0.9 of a CPU.
    pub k: u32,
    /// `w`: 1 for the foreground tree and GAME, VR, BUILD and AI processes, else 0.5.
    pub w: f64,
}

/// A thread at ≥ 0.9 of a CPU is saturated (`k`, `bg_spinner`).
pub const SATURATED_THREAD: f64 = 0.9;
/// Weight of threads outside the foreground tree and the workload's processes [P].
pub const BACKGROUND_WEIGHT: f64 = 0.5;

/// The busiest thread, or `None` without a process snapshot.
pub fn top_thread(input: &SecondInput, workload: Option<&WorkloadDecision>) -> Option<TopThread> {
    let procs = input.processes.as_deref()?;
    let (p, th) = procs
        .iter()
        .filter_map(|p| p.top_thread.filter(|t| t.busy.is_finite()).map(|t| (p, t)))
        .max_by(|a, b| a.1.busy.total_cmp(&b.1.busy))?;
    let tree = Tree::new(procs);
    let foreground = input
        .session
        .foreground
        .is_some_and(|fg| tree.descends_from(p, fg));
    let member = workload.is_some_and(|w| {
        matches!(
            w.workload,
            Workload::Game | Workload::Vr | Workload::Build | Workload::Ai
        ) && w.members.contains(&p.key)
    });
    Some(TopThread {
        process: p.key,
        image: p.image.clone(),
        tid: th.tid,
        t: th.busy.clamp(0.0, 1.0),
        k: p.saturated_threads,
        w: if foreground || member {
            1.0
        } else {
            BACKGROUND_WEIGHT
        },
    })
}

/// `q`: ready threads per unparked logical processor.
pub fn queue_per_lp(input: &SecondInput, inv: &Inventory) -> Option<f64> {
    let ready = finite(input.cpu.ready_threads)?;
    let lps = input
        .cpu
        .unparked
        .filter(|n| *n > 0)
        .unwrap_or(inv.logical_processors);
    (lps > 0).then(|| ready.max(0.0) / f64::from(lps))
}

/// CPU_ALL = max(ramp(u, .80, .97), ramp(u_core, .90, .98), [u ≥ .7] · ramp(q, 2, 10)).
pub fn cpu_all(input: &SecondInput, ctx: &ScoreContext) -> Score {
    let mut sc = Score::new(ResourceId::CPU_ALL);
    let u = ratio(input.cpu.busy);
    let u_core = ratio(input.cpu.busy_core);
    let q = queue_per_lp(input, ctx.inv);
    sc.term(
        "u",
        u,
        0.80,
        0.97,
        Provenance::Pal,
        u.map(|u| ramp(u, 0.80, 0.97)),
    );
    sc.term(
        "u_core",
        u_core,
        0.90,
        0.98,
        Provenance::P,
        u_core.map(|v| ramp(v, 0.90, 0.98)),
    );
    let q_term = match (u, q) {
        (Some(u), Some(q)) => Some(if u >= 0.7 { ramp(q, 2.0, 10.0) } else { 0.0 }),
        _ => None,
    };
    sc.term("q [u >= .7]", q, 2.0, 10.0, Provenance::Pal, q_term);
    sc.coverage.add("busy", 0.5, u.is_some());
    sc.coverage.add("queue", 0.2, q.is_some());
    sc.coverage
        .add("parking", 0.1, input.cpu.unparked.is_some());
    // The limits source: the Ryzen Master SDK on AMD, the broker's IntelMSR reads on Intel (cpu-support.md §4.2).
    let intel = ctx.inv.cpu.vendor == Some(crate::advice::cpus::CpuVendor::Intel);
    sc.coverage.add(
        if intel { "IntelMSR" } else { "SDK" },
        0.2,
        input.cpu.sdk.is_some() || input.cpu.msr.is_some(),
    );
    sc
}

/// CPU_1T = ramp(t, .85, .97) · (1 − ramp(u, .6, .8)) · w, only if k ≤ 2.
pub fn cpu_1t(input: &SecondInput, ctx: &ScoreContext) -> Score {
    let mut sc = Score::new(ResourceId::CPU_1T);
    let top = top_thread(input, ctx.workload);
    let u = ratio(input.cpu.busy);
    // BC-2820: `u` is the term's gate input; without it the term is dropped (§5), not taken as an idle CPU.
    let contribution = top.as_ref().and_then(|tt| {
        if tt.k > 2 {
            Some(0.0)
        } else {
            u.map(|u| ramp(tt.t, 0.85, 0.97) * (1.0 - ramp(u, 0.6, 0.8)) * tt.w)
        }
    });
    sc.term(
        "t",
        top.as_ref().map(|tt| tt.t),
        0.85,
        0.97,
        Provenance::P,
        contribution,
    );
    if let Some(tt) = &top {
        sc.notes.push(format!(
            "top thread {} of {} (k = {}, w = {})",
            tt.tid, tt.image, tt.k, tt.w
        ));
        if tt.k > 2 {
            sc.notes.push(
                "k > 2: CPU (single thread) not allowed (thread_pool on CPU (all cores))".into(),
            );
        } else if u.is_none() {
            sc.notes.push("u missing: the t term is dropped".into());
        }
    }
    if let Some(fv) = ctx.frames
        && let (Some(c), Some(g)) = (fv.c, fv.gpu_busy)
    {
        let holds = c / fv.f >= 0.9 && g / fv.f <= 0.75;
        sc.notes.push(format!(
            "PresentMon corroborator: CPU busy / F {:.2} >= .9 and GPU busy / F {:.2} <= .75: {holds}",
            c / fv.f,
            g / fv.f
        ));
        sc.corroborator(holds);
    }
    if let Some(lp) = ratio(input.cpu.max_lp_busy) {
        sc.corroborator(lp >= 0.95);
    }
    sc.coverage.add("thread times", 0.6, top.is_some());
    if ctx.frames_applicable {
        sc.coverage.add("PresentMon", 0.3, ctx.frames.is_some());
    }
    sc.coverage
        .add("per-CPU busy", 0.1, input.cpu.max_lp_busy.is_some());
    sc
}

/// P = ramp(1 − a, .90, .95): physical memory pressure (§5.2), `None` without `a`. Hard faults count as memory
/// pressure only while P > 0 (the MEM score and the `paging` tag, BC-312).
pub fn mem_pressure(input: &SecondInput) -> Option<f64> {
    ratio(input.mem.available).map(|a| ramp(1.0 - a, 0.90, 0.95))
}

/// MEM = P · (.6 + .4 · ramp(h, 250, 2500)), P = ramp(1 − a, .90, .95). Without `h` the lower bound P · .6
/// is used.
pub fn mem(input: &SecondInput) -> Score {
    let mut sc = Score::new(ResourceId::MEM);
    let a = ratio(input.mem.available);
    let h = finite(input.mem.pages_input_per_s).map(|h| h.max(0.0));
    let p = mem_pressure(input);
    let s = p.map(|p| p * (0.6 + 0.4 * h.map_or(0.0, |h| ramp(h, 250.0, 2500.0))));
    sc.terms.push(Term {
        signal: "1 - a",
        value: a.map(|a| 1.0 - a),
        lo: 0.90,
        hi: 0.95,
        provenance: Provenance::Pal,
        contribution: p,
    });
    sc.terms.push(Term {
        signal: "h (pages input/s)",
        value: h,
        lo: 250.0,
        hi: 2500.0,
        provenance: Provenance::P,
        contribution: h.map(|h| ramp(h, 250.0, 2500.0)),
    });
    sc.s = s;
    sc.corroborator(p.is_some_and(|p| p >= ONSET));
    sc.corroborator(h.is_some_and(|h| h >= PAGING_PAGES_PER_S));
    sc.corroborator(
        finite(input.mem.compression_growth_bytes_per_s)
            .is_some_and(|g| g >= COMPRESSION_GROWTH_BYTES_PER_S),
    );
    sc.coverage.add("available", 0.4, a.is_some());
    sc.coverage.add("pages input", 0.3, h.is_some());
    sc.coverage.add("commit", 0.2, input.mem.commit.is_some());
    sc.coverage.add(
        "compression",
        0.1,
        input.mem.compression_growth_bytes_per_s.is_some(),
    );
    sc
}

/// `paging`: h ≥ 250 pages/s [P].
pub const PAGING_PAGES_PER_S: f64 = 250.0;
/// `compression_growth`: ≥ 50 MB/s [P].
pub const COMPRESSION_GROWTH_BYTES_PER_S: f64 = 50e6;

/// COMMIT coverage weights. Provisional default (§14 item 5): commit / limit .6, commit limit .2 (for
/// `pagefile_grew`), commit attribution .2 (GPU `Total Committed` .1, VM commit .1).
pub const COMMIT_WEIGHTS: [f64; 4] = [0.6, 0.2, 0.1, 0.1];

/// COMMIT = ramp(c, .90, .98).
pub fn commit(input: &SecondInput) -> Score {
    let mut sc = Score::new(ResourceId::COMMIT);
    let c = ratio(input.mem.commit);
    sc.term(
        "c",
        c,
        0.90,
        0.98,
        Provenance::Pal,
        c.map(|c| ramp(c, 0.90, 0.98)),
    );
    let [w_c, w_limit, w_gpu, w_vm] = COMMIT_WEIGHTS;
    sc.coverage.add("commit / limit", w_c, c.is_some());
    sc.coverage.add(
        "commit limit",
        w_limit,
        input.mem.commit_limit_bytes.is_some(),
    );
    sc.coverage.add(
        "GPU Total Committed",
        w_gpu,
        input.mem.gpu_committed_bytes.is_some(),
    );
    sc.coverage
        .add("VM commit", w_vm, input.mem.vm_commit_bytes.is_some());
    sc
}

/// MEM_BW coverage weights. Provisional default (§14 item 5): thread times .4, per-process VRAM .3, dGPU
/// utilisation .2, `u_core` .1.
pub const MEM_BW_WEIGHTS: [f64; 4] = [0.4, 0.3, 0.2, 0.1];

/// MEM_BW rule (i) dGPU load ceiling (`g`, [`GpuSignals::load`]), the VRAM share of one process, and saturated-thread
/// minima.
pub const MEM_BW_OFFLOAD_VRAM_SHARE: f64 = 0.85;
pub const MEM_BW_OFFLOAD_THREADS: u32 = 4;
pub const MEM_BW_OFFLOAD_MAX_GPU: f64 = 0.6;
pub const MEM_BW_OFFLOAD_SECONDS: u32 = 10;
pub const MEM_BW_CPU_THREADS: u32 = 8;
pub const MEM_BW_CPU_U_CORE: f64 = 0.9;

/// Which MEM_BW rule holds now (§5.4); rule (i) also needs 10 s of persistence, tracked by the pipeline.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MemBwRules {
    /// Rule (i) conditions hold this second (partial offload).
    pub offload_now: bool,
    /// Rule (ii) holds (CPU inference).
    pub cpu_inference: bool,
    pub detail: Vec<String>,
}

pub fn mem_bw_rules(input: &SecondInput, ctx: &ScoreContext) -> MemBwRules {
    let mut out = MemBwRules::default();
    let Some(procs) = input.processes.as_deref() else {
        return out;
    };
    // PG-06: the discrete card the model is on, not the first one in entity order.
    if let Some(d) = ctx.model_gpu
        && let Some(info) = ctx.inv.gpus.get(d)
        && info.dedicated_bytes > 0
    {
        let gpu = input.gpu(d);
        // #83: the adapter's load, the vendor library's overall reading included; the engine sum alone read a
        // GPU-only inference as an idle GPU. REL-F05: the load `g`, without the video codec and copy engines, so
        // that a recording beside the model does not read as the GPU computing.
        let load = gpu.and_then(|g| g.load());
        for p in procs {
            let share = p.gpu_on(d).local_bytes as f64 / info.dedicated_bytes as f64;
            if share >= MEM_BW_OFFLOAD_VRAM_SHARE
                && p.saturated_threads >= MEM_BW_OFFLOAD_THREADS
                && load.is_some_and(|b| b < MEM_BW_OFFLOAD_MAX_GPU)
            {
                out.offload_now = true;
                out.detail.push(format!(
                    "(i) {} holds {share:.2} of VRAM, {} saturated threads, dGPU g {:.2}",
                    p.image,
                    p.saturated_threads,
                    load.unwrap_or(0.0)
                ));
            }
        }
    }
    let u_core = ratio(input.cpu.busy_core);
    let ai = ctx.workload.filter(|w| w.workload == Workload::Ai);
    for p in procs {
        let is_ai = crate::workload::is_inference_runtime(&p.image)
            || ai.is_some_and(|w| w.members.contains(&p.key));
        if is_ai
            && p.saturated_threads >= MEM_BW_CPU_THREADS
            && u_core.is_some_and(|u| u >= MEM_BW_CPU_U_CORE)
        {
            out.cpu_inference = true;
            out.detail.push(format!(
                "(ii) AI process {} has {} saturated threads, u_core {:.2}",
                p.image,
                p.saturated_threads,
                u_core.unwrap_or(0.0)
            ));
        }
    }
    out
}

/// MEM_BW: 1 while rule (i) has held for ≥ 10 s or rule (ii) holds, else 0 (inferred; §5.4).
pub fn mem_bw(
    input: &SecondInput,
    ctx: &ScoreContext,
    rules: &MemBwRules,
    offload_secs: u32,
) -> Score {
    let mut sc = Score::new(ResourceId::MEM_BW);
    let offload = rules.offload_now && offload_secs >= MEM_BW_OFFLOAD_SECONDS;
    let on = offload || rules.cpu_inference;
    if input.processes.is_some() {
        sc.s = Some(if on { 1.0 } else { 0.0 });
    }
    sc.corroborator(offload);
    sc.corroborator(rules.cpu_inference);
    sc.notes.extend(rules.detail.iter().cloned());
    if rules.offload_now && !offload {
        sc.notes.push(format!(
            "(i) holds for {offload_secs} s of the {MEM_BW_OFFLOAD_SECONDS} s required"
        ));
    }
    let [w_threads, w_vram, w_gpu, w_core] = MEM_BW_WEIGHTS;
    let dgpu = ctx.model_gpu.and_then(|d| input.gpu(d));
    sc.coverage
        .add("thread times", w_threads, input.processes.is_some());
    sc.coverage.add(
        "per-process VRAM",
        w_vram,
        input.processes.is_some() && ctx.model_gpu.is_some(),
    );
    sc.coverage.add(
        "dGPU utilisation",
        w_gpu,
        dgpu.is_some_and(|g| g.load().is_some()),
    );
    sc.coverage
        .add("u_core", w_core, input.cpu.busy_core.is_some());
    sc
}

/// GPU = max(ramp(g, .85, .97), ramp(rb, .80, .95)), rb = GPU busy / F. `g` ([`GpuSignals::load`], REL-F05): the
/// highest of the 3D, Compute and Other engines and the vendor library's overall reading (ADLX, NVML), never the
/// video codec or copy engines; the overall reading of every source only in a second without an engine class reading.
pub fn gpu(g: &GpuSignals, ctx: &ScoreContext) -> Score {
    let mut sc = Score::new(ResourceId::gpu(g.adapter));
    let util = g.load();
    sc.term(
        if g.has_engine_classes() {
            "g = max(3D, Compute, Other, ADLX or NVML)"
        } else {
            "g = overall (no engine class)"
        },
        util,
        0.85,
        0.97,
        Provenance::Ms,
        util.map(|u| ramp(u, 0.85, 0.97)),
    );
    // PG-06: PresentMon's GPU busy and coverage belong to the card that draws the frames.
    let is_dgpu = ctx.render_gpu == Some(g.adapter);
    let rb = ctx
        .frames
        .filter(|_| is_dgpu)
        .and_then(|fv| fv.gpu_busy.map(|b| b / fv.f));
    sc.term(
        "rb = GPU busy / F",
        rb,
        0.80,
        0.95,
        Provenance::P,
        rb.map(|rb| ramp(rb, 0.80, 0.95)),
    );
    let cap = gpu_power_cap_w(ctx.inv, g);
    let power = finite(g.board_power_w);
    sc.corroborator(matches!((power, cap), (Some(p), Some(c)) if p >= GPU_POWER_CAP_RATIO * c));
    sc.coverage.add("utilisation", 0.5, util.is_some());
    if ctx.frames_applicable && is_dgpu {
        sc.coverage.add("PresentMon", 0.3, ctx.frames.is_some());
    }
    sc.coverage.add(
        "ADLX",
        0.2,
        g.board_power_w.is_some() || g.hotspot_c.is_some(),
    );
    sc
}

/// GPU `power` tag: board power ≥ .97 × the cap [P].
pub const GPU_POWER_CAP_RATIO: f64 = 0.97;

/// The plausible board power cap, W (#79): the bound of the agent's conversion (`perfy_gpu_amd::monitor::power_cap_w`)
/// and the range of `AgentMetric::PowerLimit`, which agree. The store's own bound is the catalogue's generic power
/// range (`perfy_model::metrics::PLAUSIBLE`, 0-3000 W), so a stored limit outside this one is no limit here.
pub const GPU_POWER_CAP_W: std::ops::RangeInclusive<f64> = 1.0..=2000.0;

/// The board power cap of the adapter this second, W (#79): the measured limit (`gpu.power.limit`) when it is
/// within [`GPU_POWER_CAP_W`], else the inventory's prior when it is, else `None` (no `power` tag from board
/// power). A NaN, zero or absurd measured value falls back to the prior instead of disabling or forcing the tag.
pub fn gpu_power_cap_w(inv: &Inventory, g: &GpuSignals) -> Option<f64> {
    let plausible = |c: Option<f64>| finite(c).filter(|c| GPU_POWER_CAP_W.contains(c));
    plausible(g.power_cap_w).or_else(|| plausible(inv.gpus.get(g.adapter).map(|i| i.power_cap_w)))
}

/// The hotspot limit of the adapter this second, °C (#79, GP-04): the measured limit (`gpu.temp.hotspot.limit`)
/// when it is a plausible temperature limit ([`crate::signals::temperature_limit_c`]), else the inventory's prior
/// when it is, else `None` (no `thermal` tag from the hotspot temperature).
pub fn gpu_hotspot_limit_c(inv: &Inventory, g: &GpuSignals) -> Option<f64> {
    use crate::signals::temperature_limit_c;
    temperature_limit_c(g.hotspot_limit_c)
        .or_else(|| temperature_limit_c(inv.gpus.get(g.adapter).and_then(|i| i.hotspot_limit_c)))
}
/// VRAM spill: `s` ≥ .02 [P].
pub const SPILL_S: f64 = 0.02;
/// `vram_full` and the VRAM `v` ramp start [P].
pub const VRAM_FULL: f64 = 0.90;

/// Saturated threads of the top GPU process at which its non-local growth reads as host-side buffers of a
/// deliberate CPU/GPU split, not as a spill, while dedicated memory is not full [P] (#84; the same count
/// as MEM_BW rule (i) and the AI `offload` by-threads test).
pub const SPILL_HOST_THREADS: u32 = 4;

/// VRAM = [spill] · max(ramp(v, .90, .98), ramp(s, .02, .10)).
pub fn vram(g: &GpuSignals, ctx: &ScoreContext) -> (Score, bool) {
    let mut sc = Score::new(ResourceId::vram(g.adapter));
    let cap = ctx
        .inv
        .gpus
        .get(g.adapter)
        .map(|i| i.dedicated_bytes)
        .filter(|c| *c > 0);
    let v = match (g.local_bytes, cap) {
        (Some(l), Some(c)) => Some((l as f64 / c as f64).clamp(0.0, 1.0)),
        _ => None,
    };
    let ev = ctx.vram.get(g.adapter).copied().unwrap_or_default();
    let s = finite(ev.s).map(|s| s.max(0.0));
    let stutter = ctx.frames.is_some_and(|f| f.stutter());
    // #84: growth of non-local memory alone is also how a deliberate partial offload loads its host-side
    // layer buffers. While dedicated memory is not full and the process computes on
    // `SPILL_HOST_THREADS` or more saturated CPU threads, that growth is the split it chose, not a spill;
    // evictions and stutter with growth still are (the memory system is paging or the frames suffer).
    let host_buffers = ev
        .top_saturated_threads
        .is_some_and(|t| t >= SPILL_HOST_THREADS)
        && !v.is_some_and(|v| v >= VRAM_FULL);
    let spill = (s.is_some_and(|s| s >= SPILL_S) && !host_buffers)
        || ev.evictions_rising == Some(true)
        || (stutter && ev.nonlocal_growing);
    let gate = if spill { 1.0 } else { 0.0 };
    sc.term(
        "v [spill]",
        v,
        VRAM_FULL,
        0.98,
        Provenance::P,
        v.map(|v| gate * ramp(v, VRAM_FULL, 0.98)),
    );
    sc.term(
        "s [spill]",
        s,
        SPILL_S,
        0.10,
        Provenance::P,
        s.map(|s| gate * ramp(s, SPILL_S, 0.10)),
    );
    sc.notes.push(format!(
        "spill: s >= {SPILL_S} {}, host buffers of a CPU/GPU split {}, evictions rising {}, stutter with non-local growth {}",
        s.is_some_and(|s| s >= SPILL_S),
        host_buffers,
        ev.evictions_rising
            .map_or("unknown", |e| if e { "true" } else { "false" }),
        stutter && ev.nonlocal_growing
    ));
    sc.corroborator(ev.evictions_rising == Some(true));
    sc.coverage.add("local", 0.5, v.is_some());
    sc.coverage.add("non-local", 0.3, s.is_some());
    if ctx.frames_applicable && ctx.render_gpu == Some(g.adapter) {
        sc.coverage.add("PresentMon", 0.2, ctx.frames.is_some());
    }
    (sc, spill)
}

/// HDD latency ceiling `Lc`: 25 ms for transfers ≤ 64 KiB, else 35 ms; 35 ms when the transfer size is
/// unknown (the higher ceiling gives the lower score) [PAL].
pub fn hdd_latency_ceiling(avg_transfer_bytes: Option<f64>) -> f64 {
    match finite(avg_transfer_bytes) {
        Some(b) if b <= 64.0 * 1024.0 => 25.0,
        _ => 35.0,
    }
}

/// DISK: HDD `max([Q ≥ 1] · ramp(b, .80, .97), [Q > 1] · ramp(L, 15, Lc))`; NVMe
/// `max([Q ≥ 1] · ramp(L, 2, 10), ramp(throughput / C_obs, .80, .95))`, busy ignored.
pub fn disk(d: &DiskSignals, ctx: &ScoreContext) -> Score {
    let mut sc = Score::new(ResourceId::disk(d.disk));
    let info = ctx.inv.disks.get(d.disk);
    let class = info.map_or(DiskClass::Unknown, |i| i.class);
    let b = ratio(d.busy);
    let l = finite(d.latency_ms).map(|l| l.max(0.0));
    let q = finite(d.queue).map(|q| q.max(0.0));
    match class {
        DiskClass::Nvme => {
            sc.term(
                "L [Q >= 1] (ms)",
                l,
                2.0,
                10.0,
                Provenance::Ms,
                match (l, q) {
                    (Some(l), Some(q)) => Some(if q >= 1.0 { ramp(l, 2.0, 10.0) } else { 0.0 }),
                    _ => None,
                },
            );
            let thr = match (finite(d.read_bytes_per_s), finite(d.write_bytes_per_s)) {
                (None, None) => None,
                (r, w) => Some(r.unwrap_or(0.0).max(0.0) + w.unwrap_or(0.0).max(0.0)),
            };
            let c_obs = info.and_then(|i| i.c_obs());
            let util = thr.zip(c_obs).map(|(t, c)| t / c);
            sc.term(
                "throughput / C_obs",
                util,
                0.80,
                0.95,
                Provenance::P,
                util.map(|u| ramp(u, 0.80, 0.95)),
            );
        }
        DiskClass::Hdd | DiskClass::Unknown => {
            sc.term(
                "b [Q >= 1]",
                b,
                0.80,
                0.97,
                Provenance::Pal,
                match (b, q) {
                    (Some(b), Some(q)) => Some(if q >= 1.0 { ramp(b, 0.80, 0.97) } else { 0.0 }),
                    _ => None,
                },
            );
            let lc = hdd_latency_ceiling(d.avg_transfer_bytes);
            sc.term(
                "L [Q > 1] (ms)",
                l,
                15.0,
                lc,
                Provenance::G,
                match (l, q) {
                    (Some(l), Some(q)) => Some(if q > 1.0 { ramp(l, 15.0, lc) } else { 0.0 }),
                    _ => None,
                },
            );
        }
    }
    sc.coverage.add("latency", 0.4, l.is_some());
    sc.coverage.add("busy", 0.2, b.is_some());
    sc.coverage.add("queue", 0.2, q.is_some());
    sc.coverage
        .add("device class", 0.2, class != DiskClass::Unknown);
    sc
}

/// Network capacity C = min(0.6 × PHY rate, learned P99.9 over 10 s, user WAN speed), bit/s (§5.6).
pub fn net_capacity(n: &NetSignals, ctx: &ScoreContext) -> Option<f64> {
    let learned = ctx
        .inv
        .nets
        .get(n.interface)
        .and_then(|i| i.learned_p999_bps);
    [
        finite(n.phy_bps).map(|p| 0.6 * p),
        finite(learned),
        finite(ctx.wan_bps),
    ]
    .into_iter()
    .flatten()
    .filter(|c| *c > 0.0)
    .reduce(f64::min)
}

/// NET = ramp(u_net, .70, .95), u_net = max(rx, tx) · 8 / C.
pub fn net(n: &NetSignals, ctx: &ScoreContext) -> Score {
    let mut sc = Score::new(ResourceId::net(n.interface));
    let thr = match (finite(n.rx_bytes_per_s), finite(n.tx_bytes_per_s)) {
        (None, None) => None,
        (r, t) => Some(r.unwrap_or(0.0).max(t.unwrap_or(0.0)).max(0.0)),
    };
    let cap = net_capacity(n, ctx);
    let u_net = thr.zip(cap).map(|(t, c)| t * 8.0 / c);
    sc.term(
        "u_net",
        u_net,
        0.70,
        0.95,
        Provenance::P,
        u_net.map(|u| ramp(u, 0.70, 0.95)),
    );
    sc.coverage.add("throughput", 0.5, thr.is_some());
    sc.coverage.add("capacity", 0.3, cap.is_some());
    sc.coverage.add(
        "errors",
        0.2,
        n.errors_per_s.is_some() || n.segments_retransmitted_per_s.is_some(),
    );
    sc
}

/// `u_net` of an interface, for the idle gate.
pub fn net_utilisation(n: &NetSignals, ctx: &ScoreContext) -> Option<f64> {
    net(n, ctx).terms.first().and_then(|t| t.value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signals::{ProcessSample, ThreadSample};
    use perfy_model::time::Timestamp;

    /// The baselines a [`NonLocalBaseline`] gives for `readings` (bytes, whether the process holds memory).
    fn baselines(readings: impl IntoIterator<Item = (u64, bool)>) -> Vec<u64> {
        let mut b = NonLocalBaseline::default();
        readings.into_iter().map(|(v, h)| b.push(v, h)).collect()
    }

    /// Item 368: every reading of the first 30 seconds counts, as the start baseline did before.
    #[test]
    fn the_first_readings_each_set_the_baseline() {
        let got = baselines((0..40u64).map(|t| (if t == 10 { 100 } else { 500 }, true)));
        assert_eq!(got[9], 500);
        assert_eq!(got[39], 100);
    }

    /// The first seconds are 30 readings: a low 30th reading sets the baseline, a low 31st one alone leaves it.
    #[test]
    fn the_first_seconds_end_after_30_readings() {
        let low_at =
            |at: u64| baselines((0..40u64).map(|t| (if t == at { 100 } else { 500 }, true)));
        assert_eq!(low_at(29)[39], 100);
        assert_eq!(low_at(30)[39], 500);
    }

    /// Item 368: after the first 30 seconds, one low reading (a counter missing for a sample) leaves the baseline,
    /// and a level held for 30 readings in a row lowers it to the highest reading of that run.
    #[test]
    fn only_a_level_held_for_30_seconds_lowers_the_baseline_later() {
        let got = baselines((0..200u64).map(|t| {
            let v = match t {
                60 => 0,
                100..=129 => 200 + (t % 3),
                _ => 900,
            };
            (v, true)
        }));
        assert_eq!(got[99], 900, "one low reading at 60 s");
        assert_eq!(got[128], 900, "29 readings of the lower level");
        assert_eq!(got[129], 202, "30 readings: the highest of the run");
        assert_eq!(got[199], 202, "kept once the level rises again");
    }

    /// Item 368: a second in which the process holds no memory on the adapter ends the run and never lowers the
    /// baseline after the first seconds.
    #[test]
    fn a_second_without_memory_ends_the_run() {
        let got = baselines((0..150u64).map(|t| match t {
            40..=69 => (0, false),
            70..=89 => (100, true),
            90 => (100, false),
            91..=119 => (100, true),
            _ => (900, true),
        }));
        assert_eq!(got[119], 900, "two runs of 20 and 29 readings");
        let got = baselines((0..150u64).map(|t| match t {
            91..=120 => (100, true),
            _ => (900, true),
        }));
        assert_eq!(got[149], 100);
    }

    fn ctx(inv: &Inventory) -> ScoreContext<'_> {
        ScoreContext {
            inv,
            wan_bps: None,
            workload: None,
            frames: None,
            frames_applicable: false,
            vram: &[],
            render_gpu: inv.dgpu(),
            model_gpu: inv.dgpu(),
        }
    }

    fn input() -> SecondInput {
        SecondInput::empty(Timestamp::from_secs(10))
    }

    #[test]
    fn ramp_clamps_and_interpolates() {
        assert_eq!(ramp(0.5, 0.8, 0.97), 0.0);
        assert_eq!(ramp(1.0, 0.8, 0.97), 1.0);
        assert!((ramp(0.885, 0.8, 0.97) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn resource_codes_are_unique() {
        let inv = Inventory::reference_machine();
        let mut codes: Vec<u8> = resources(&inv).iter().map(|r| r.code()).collect();
        let n = codes.len();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), n);
        // CPU_ALL, CPU_1T, MEM, COMMIT, MEM_BW, GPU+VRAM of the dGPU only, 2 disks, 2 interfaces.
        assert_eq!(n, 11);
    }

    #[test]
    fn smt_aware_cpu_all_sees_one_thread_per_core() {
        let inv = Inventory::reference_machine();
        let mut i = input();
        i.cpu.busy = Some(0.5);
        i.cpu.busy_core = Some(1.0);
        let sc = cpu_all(&i, &ctx(&inv));
        assert_eq!(sc.s, Some(1.0));
    }

    #[test]
    fn cpu_all_without_signals_is_unknown_not_zero() {
        let inv = Inventory::reference_machine();
        let sc = cpu_all(&input(), &ctx(&inv));
        assert_eq!(sc.s, None);
        assert_eq!(sc.coverage.value(), 0.0);
    }

    #[test]
    fn queue_term_needs_u_at_least_point_seven() {
        let inv = Inventory::reference_machine();
        let mut i = input();
        i.cpu.busy = Some(0.69);
        i.cpu.ready_threads = Some(320.0);
        assert_eq!(cpu_all(&i, &ctx(&inv)).s, Some(0.0));
        i.cpu.busy = Some(0.7);
        assert_eq!(cpu_all(&i, &ctx(&inv)).s, Some(1.0));
    }

    fn spinner(foreground: bool) -> SecondInput {
        let key = ProcessKey {
            pid: 40,
            create_time: 1,
        };
        let mut i = input();
        i.cpu.busy = Some(0.05);
        i.processes = Some(vec![ProcessSample {
            key,
            image: "svc.exe".into(),
            cpu: 1.0,
            saturated_threads: 1,
            top_thread: Some(ThreadSample { tid: 7, busy: 1.0 }),
            ..ProcessSample::default()
        }]);
        if foreground {
            i.session.foreground = Some(key);
        }
        i
    }

    #[test]
    fn background_spinner_stays_below_onset() {
        let inv = Inventory::reference_machine();
        assert_eq!(cpu_1t(&spinner(false), &ctx(&inv)).s, Some(0.5));
        assert_eq!(cpu_1t(&spinner(true), &ctx(&inv)).s, Some(1.0));
    }

    #[test]
    fn thread_pools_never_score_cpu_1t() {
        let inv = Inventory::reference_machine();
        let mut i = spinner(true);
        if let Some(p) = i.processes.as_mut().and_then(|p| p.first_mut()) {
            p.saturated_threads = 3;
        }
        assert_eq!(cpu_1t(&i, &ctx(&inv)).s, Some(0.0));
    }

    #[test]
    fn mem_needs_low_available_memory() {
        let mut i = input();
        i.mem.available = Some(0.035);
        i.mem.pages_input_per_s = Some(6000.0);
        assert_eq!(mem(&i).s, Some(1.0));
        i.mem.pages_input_per_s = None;
        assert!((mem(&i).s.unwrap_or(0.0) - 0.6).abs() < 1e-12);
        i.mem.available = Some(0.45);
        i.mem.pages_input_per_s = Some(6000.0);
        assert_eq!(mem(&i).s, Some(0.0));
    }

    #[test]
    fn vram_full_without_spill_scores_zero() {
        let inv = Inventory::reference_machine();
        let g = GpuSignals {
            adapter: 0,
            local_bytes: Some(16_700_000_000),
            ..GpuSignals::default()
        };
        let ev = [VramEvidence {
            s: Some(0.0),
            evictions_rising: Some(false),
            nonlocal_growing: false,
            top_saturated_threads: None,
        }];
        let c = ScoreContext {
            vram: &ev,
            ..ctx(&inv)
        };
        let (sc, spill) = vram(&g, &c);
        assert!(!spill);
        assert_eq!(sc.s, Some(0.0));
        let ev = [VramEvidence {
            s: Some(0.13),
            ..ev[0]
        }];
        let c = ScoreContext {
            vram: &ev,
            ..ctx(&inv)
        };
        assert_eq!(vram(&g, &c).0.s, Some(1.0));
    }

    /// #84: non-local growth by a process computing on its CPU threads is a spill only once dedicated
    /// memory is full; below it, the growth is the host-side half of a deliberate CPU/GPU split (S4c:
    /// v = .86, 12 saturated threads) — unless the memory system actually pages (evictions rising).
    #[test]
    fn host_buffers_of_a_cpu_gpu_split_are_not_a_spill_below_full() {
        let inv = Inventory::reference_machine();
        let cap = inv.gpus[0].dedicated_bytes;
        let at = |local: u64, ev: VramEvidence| {
            let g = GpuSignals {
                adapter: 0,
                local_bytes: Some(local),
                ..GpuSignals::default()
            };
            let ev = [ev];
            let c = ScoreContext {
                vram: &ev,
                ..ctx(&inv)
            };
            vram(&g, &c)
        };
        let split = VramEvidence {
            s: Some(1.0),
            evictions_rising: Some(false),
            nonlocal_growing: false,
            top_saturated_threads: Some(12),
        };
        // S4c shape: not a spill, no score.
        let (sc, spill) = at(cap * 86 / 100, split);
        assert!(!spill);
        assert_eq!(sc.s, Some(0.0));
        // Dedicated memory full: the growth spills again.
        let (_, spill) = at(cap * 95 / 100, split);
        assert!(spill);
        // Few threads (a GPU-only load): the growth spills below full too.
        let (_, spill) = at(
            cap * 86 / 100,
            VramEvidence {
                top_saturated_threads: Some(1),
                ..split
            },
        );
        assert!(spill);
        // Evictions rising: a spill whatever the threads or the fill level.
        let (_, spill) = at(
            cap * 86 / 100,
            VramEvidence {
                evictions_rising: Some(true),
                ..split
            },
        );
        assert!(spill);
    }

    #[test]
    fn hdd_and_nvme_use_their_own_formulas() {
        let inv = Inventory::reference_machine();
        let busy_only = |disk| DiskSignals {
            disk,
            busy: Some(1.0),
            queue: Some(1.5),
            latency_ms: Some(1.0),
            ..DiskSignals::default()
        };
        assert_eq!(disk(&busy_only(1), &ctx(&inv)).s, Some(1.0));
        assert_eq!(disk(&busy_only(0), &ctx(&inv)).s, Some(0.0));
        let slow_nvme = DiskSignals {
            latency_ms: Some(12.0),
            queue: Some(6.0),
            ..busy_only(0)
        };
        assert_eq!(disk(&slow_nvme, &ctx(&inv)).s, Some(1.0));
    }

    #[test]
    fn disk_without_queue_is_unknown() {
        let inv = Inventory::reference_machine();
        let d = DiskSignals {
            disk: 1,
            busy: Some(1.0),
            ..DiskSignals::default()
        };
        assert_eq!(disk(&d, &ctx(&inv)).s, None);
    }

    #[test]
    fn network_capacity_is_the_smallest_known_bound() {
        let inv = Inventory::reference_machine();
        let n = NetSignals {
            interface: 0,
            rx_bytes_per_s: Some(90e6),
            phy_bps: Some(1.2e9),
            ..NetSignals::default()
        };
        let mut c = ctx(&inv);
        assert_eq!(net_capacity(&n, &c), Some(0.72e9));
        c.wan_bps = Some(0.5e9);
        assert_eq!(net_capacity(&n, &c), Some(0.5e9));
        // 720 Mbit/s of 500 Mbit/s.
        assert_eq!(net(&n, &c).s, Some(1.0));
    }

    /// A link speed of 0 (an adapter without a link) bounds nothing: the other bounds decide.
    #[test]
    fn a_zero_bound_is_no_network_capacity() {
        let inv = Inventory::reference_machine();
        let n = NetSignals {
            interface: 1,
            rx_bytes_per_s: Some(1e6),
            phy_bps: Some(0.0),
            ..NetSignals::default()
        };
        let mut c = ctx(&inv);
        assert_eq!(net_capacity(&n, &c), None);
        c.wan_bps = Some(100e6);
        // 8 Mbit/s of 100 Mbit/s.
        assert_eq!(net_utilisation(&n, &c), Some(0.08));
    }

    /// Resource codes are stored (storage-format.md): the kind in the high nibble, the instance in the low one. An
    /// instance beyond the last counts as the last, never as another instance's code.
    #[test]
    fn resource_codes_hold_the_kind_and_the_instance() {
        assert_eq!(
            [
                ResourceId::CPU_ALL.code(),
                ResourceId::gpu(1).code(),
                ResourceId::net(2).code()
            ],
            [0x10, 0x61, 0x92]
        );
        assert_eq!(ResourceId::disk(40), ResourceId::disk(MAX_INSTANCES - 1));
    }

    #[test]
    fn the_queue_is_ready_threads_per_unparked_logical_processor() {
        let inv = Inventory::reference_machine();
        let mut i = input();
        i.cpu.ready_threads = Some(32.0);
        i.cpu.unparked = Some(8);
        assert_eq!(queue_per_lp(&i, &inv), Some(4.0));
        // No unparked processor is no reading: the inventory's 32.
        i.cpu.unparked = Some(0);
        assert_eq!(queue_per_lp(&i, &inv), Some(1.0));
        let unknown = Inventory {
            logical_processors: 0,
            ..inv
        };
        i.cpu.unparked = None;
        assert_eq!(queue_per_lp(&i, &unknown), None);
    }

    /// CPU_1T counts a process with at most two saturated threads (k > 2 is a thread pool, said in the notes), and
    /// not while the cores are busy (u ≥ .8).
    #[test]
    fn cpu_1t_needs_at_most_two_saturated_threads_and_free_cores() {
        let inv = Inventory::reference_machine();
        let with = |k: u32, busy: f64| {
            let mut i = spinner(true);
            i.cpu.busy = Some(busy);
            if let Some(p) = i.processes.as_mut().and_then(|p| p.first_mut()) {
                p.saturated_threads = k;
            }
            cpu_1t(&i, &ctx(&inv))
        };
        assert_eq!(with(2, 0.05).s, Some(1.0));
        assert_eq!(with(1, 0.9).s, Some(0.0), "every core busy");
        let pool_note = |sc: Score| sc.notes.iter().any(|n| n.starts_with("k > 2"));
        assert!(!pool_note(with(2, 0.05)));
        assert!(pool_note(with(3, 0.05)));
    }

    /// In a game only the game's own processes count in full; another process keeps the background weight.
    #[test]
    fn a_process_outside_the_game_keeps_the_background_weight() {
        let inv = Inventory::reference_machine();
        let i = spinner(false);
        let game = |members: Vec<ProcessKey>| WorkloadDecision {
            workload: Workload::Game,
            rule: crate::workload::WorkloadRule::Other,
            members,
        };
        let score = |w: &WorkloadDecision| {
            cpu_1t(
                &i,
                &ScoreContext {
                    workload: Some(w),
                    ..ctx(&inv)
                },
            )
            .s
        };
        let key = ProcessKey {
            pid: 40,
            create_time: 1,
        };
        assert_eq!(score(&game(vec![])), Some(0.5));
        assert_eq!(score(&game(vec![key])), Some(1.0));
    }

    /// The PresentMon corroborator of CPU_1T: CPU busy ≥ 90 % and GPU busy ≤ 75 % of the frame time.
    #[test]
    fn the_frame_corroborator_of_cpu_1t_needs_a_busy_cpu_and_a_free_gpu() {
        let inv = Inventory::reference_machine();
        let i = spinner(true);
        let onsets = |cpu_busy: f64, gpu_busy: f64| {
            let frames = FrameView {
                f: 10.0,
                c: Some(cpu_busy),
                g: Some(gpu_busy),
                gpu_busy: Some(gpu_busy),
                cpu_wait: None,
                p99: None,
                fps: None,
                sync_interval: None,
                dropped: None,
            };
            cpu_1t(
                &i,
                &ScoreContext {
                    frames: Some(frames),
                    ..ctx(&inv)
                },
            )
            .onsets
        };
        // The t term passes onset; the corroborator adds one.
        assert_eq!(onsets(9.5, 5.0), 2);
        assert_eq!(onsets(5.0, 5.0), 1, "CPU busy 50 %");
        assert_eq!(onsets(9.5, 9.0), 1, "GPU busy 90 %");
    }

    /// [PAL]: 25 ms for transfers up to 64 KiB, else 35 ms, also when the size is unknown.
    #[test]
    fn the_hdd_latency_ceiling_follows_the_transfer_size() {
        assert_eq!(hdd_latency_ceiling(Some(4096.0)), 25.0);
        assert_eq!(hdd_latency_ceiling(Some(65_536.0)), 25.0);
        assert_eq!(hdd_latency_ceiling(Some(65_537.0)), 35.0);
        assert_eq!(hdd_latency_ceiling(None), 35.0);
    }

    /// The HDD latency term needs a queue above one request.
    #[test]
    fn hdd_latency_counts_only_with_a_queue_above_one() {
        let inv = Inventory::reference_machine();
        let hdd = |queue: f64| DiskSignals {
            disk: 1,
            busy: Some(0.0),
            queue: Some(queue),
            latency_ms: Some(40.0),
            ..DiskSignals::default()
        };
        assert_eq!(disk(&hdd(1.0), &ctx(&inv)).s, Some(0.0));
        assert_eq!(disk(&hdd(1.5), &ctx(&inv)).s, Some(1.0));
    }

    /// Rule (i), a partial offload: the model holds ≥ 85 % of the card's VRAM with ≥ 4 saturated threads and the
    /// GPU under 60 %; never on a card of unknown size. Rule (ii): an inference runtime, known by its image without
    /// an AI workload, with ≥ 8 saturated threads and u_core ≥ .9.
    #[test]
    fn the_mem_bw_rules_hold_on_their_thresholds() {
        let inv = Inventory::reference_machine();
        let cap = inv.gpus.first().map_or(0, |g| g.dedicated_bytes);
        let second = |load: f64| {
            let mut i = input();
            i.cpu.busy_core = Some(0.95);
            i.gpus = vec![GpuSignals {
                adapter: 0,
                util_3d: Some(load),
                ..GpuSignals::default()
            }];
            i.processes = Some(vec![crate::signals::ProcessSample {
                key: ProcessKey {
                    pid: 50,
                    create_time: 1,
                },
                image: "ollama.exe".into(),
                saturated_threads: 8,
                gpu_memory: vec![crate::signals::ProcessGpuMemory {
                    adapter: 0,
                    local_bytes: cap / 10 * 9,
                    ..crate::signals::ProcessGpuMemory::default()
                }],
                ..crate::signals::ProcessSample::default()
            }]);
            i
        };
        let rules = mem_bw_rules(&second(0.3), &ctx(&inv));
        assert!(rules.offload_now && rules.cpu_inference);
        assert!(
            !mem_bw_rules(&second(0.6), &ctx(&inv)).offload_now,
            "GPU at 60 %"
        );
        let mut unknown = inv.clone();
        if let Some(g) = unknown.gpus.first_mut() {
            g.dedicated_bytes = 0;
        }
        assert!(
            !mem_bw_rules(&second(0.3), &ctx(&unknown)).offload_now,
            "a card of unknown size"
        );
        // Explain says how long rule (i) has held of the 10 s it needs.
        let held = |secs: u32| {
            mem_bw(&second(0.3), &ctx(&inv), &rules, secs)
                .notes
                .iter()
                .any(|n| n.starts_with("(i) holds for"))
        };
        assert!(held(3) && !held(12));
    }

    /// A source counts in the coverage once any of its readings is present. PresentMon counts only where a game's
    /// frames are expected, for the card that draws them.
    #[test]
    fn coverage_counts_a_source_once_any_of_its_readings_is_present() {
        let inv = Inventory::reference_machine();
        let missing = |sc: Score, source: &str| sc.coverage.missing.contains(&source);
        // CPU (all cores) on this AMD desktop: the SDK, without the IntelMSR reads.
        let mut i = input();
        i.cpu.sdk = Some(crate::signals::SdkSignals::default());
        assert!(!missing(cpu_all(&i, &ctx(&inv)), "SDK"));
        // Network: the error counter alone.
        let n = NetSignals {
            interface: 1,
            errors_per_s: Some(0.0),
            ..NetSignals::default()
        };
        assert!(!missing(net(&n, &ctx(&inv)), "errors"));
        // MEM_BW: per-process VRAM needs the card the model runs on.
        i.processes = Some(vec![]);
        let no_model = ScoreContext {
            model_gpu: None,
            ..ctx(&inv)
        };
        assert!(missing(
            mem_bw(&i, &no_model, &MemBwRules::default(), 0),
            "per-process VRAM"
        ));
        // GPU outside a game: utilisation, and board power alone as the ADLX reading, are all of it.
        let g = GpuSignals {
            adapter: 0,
            util_3d: Some(0.5),
            local_bytes: Some(1 << 30),
            board_power_w: Some(200.0),
            ..GpuSignals::default()
        };
        assert_eq!(gpu(&g, &ctx(&inv)).coverage.value(), 1.0);
        assert!(!missing(vram(&g, &ctx(&inv)).0, "PresentMon"));
        // In a game without frames, PresentMon is missing for the card that draws them.
        let game = ScoreContext {
            frames_applicable: true,
            ..ctx(&inv)
        };
        assert!(missing(vram(&g, &game).0, "PresentMon"));
    }

    /// An adapter whose dedicated size is unknown (0) has no fill level.
    #[test]
    fn vram_of_a_card_of_unknown_size_has_no_fill_level() {
        let mut inv = Inventory::reference_machine();
        if let Some(g) = inv.gpus.first_mut() {
            g.dedicated_bytes = 0;
        }
        let g = GpuSignals {
            adapter: 0,
            local_bytes: Some(1 << 30),
            ..GpuSignals::default()
        };
        assert!(vram(&g, &ctx(&inv)).0.coverage.missing.contains(&"local"));
    }

    /// Dropped frames are a count: a negative or unreadable value is no reading.
    #[test]
    fn dropped_frames_below_zero_are_no_reading() {
        let inv = Inventory::reference_machine();
        let key = ProcessKey {
            pid: 60,
            create_time: 1,
        };
        let game = WorkloadDecision {
            workload: Workload::Game,
            rule: crate::workload::WorkloadRule::Other,
            members: vec![key],
        };
        let dropped = |d: f64| {
            let mut i = input();
            i.frames = Some(crate::signals::FrameSignals {
                process: key,
                fps: Some(60.0),
                frame_ms: Some(16.7),
                frame_p99_ms: None,
                cpu_busy_ms: None,
                gpu_busy_ms: None,
                cpu_wait_ms: None,
                sync_interval: None,
                present_mode: None,
                dropped: Some(d),
            });
            FrameView::from_input(&i, &inv, Some(&game)).and_then(|f| f.dropped)
        };
        assert_eq!(dropped(0.0), Some(0.0));
        assert_eq!(dropped(3.0), Some(3.0));
        assert_eq!(dropped(-1.0), None);
    }
}
