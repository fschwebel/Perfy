//! States, tags, label reasons, the dominant resource, the CAPPED rules and confidence
//! (docs/design/analytics.md §6, §7, §9, §11.1).

use crate::inventory::DisplayInfo;
use crate::score::{FrameView, ResourceId, ResourceKind, ramp};
use std::fmt;

/// State of one second; the code is stable (stored).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum State {
    Idle = 1,
    Limited = 2,
    Unconstrained = 3,
    Capped = 4,
}

impl State {
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Option<State> {
        [
            State::Idle,
            State::Limited,
            State::Unconstrained,
            State::Capped,
        ]
        .into_iter()
        .find(|s| s.code() == code)
    }

    pub const fn name(self) -> &'static str {
        match self {
            State::Idle => "IDLE",
            State::Limited => "LIMITED",
            State::Unconstrained => "UNCONSTRAINED",
            State::Capped => "CAPPED",
        }
    }
}

/// Label reason codes (u8; distinct from the collector's u16 source `ReasonCode`). Append-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LabelReason {
    DominantMax = 1,
    TieBreak = 2,
    Suppressed = 3,
    CappedVsync = 4,
    CappedApp = 5,
    VsyncQuantised = 6,
    VrNoFrames = 7,
    LowCoverage = 8,
    /// CAPPED by an in-game frame limiter that spin-waits (DEC-150, [`SpinWindow`]).
    CappedSpin = 9,
}

impl LabelReason {
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Option<LabelReason> {
        [
            LabelReason::DominantMax,
            LabelReason::TieBreak,
            LabelReason::Suppressed,
            LabelReason::CappedVsync,
            LabelReason::CappedApp,
            LabelReason::VsyncQuantised,
            LabelReason::VrNoFrames,
            LabelReason::LowCoverage,
            LabelReason::CappedSpin,
        ]
        .into_iter()
        .find(|r| r.code() == code)
    }

    pub const fn name(self) -> &'static str {
        match self {
            LabelReason::DominantMax => "DOMINANT_MAX",
            LabelReason::TieBreak => "TIE_BREAK",
            LabelReason::Suppressed => "SUPPRESSED",
            LabelReason::CappedVsync => "CAPPED_VSYNC",
            LabelReason::CappedApp => "CAPPED_APP",
            LabelReason::VsyncQuantised => "VSYNC_QUANTISED",
            LabelReason::VrNoFrames => "VR_NO_FRAMES",
            LabelReason::LowCoverage => "LOW_COVERAGE",
            LabelReason::CappedSpin => "CAPPED_SPIN",
        }
    }
}

/// Tags (§6). The discriminant is the bit position in [`Tags`]; append-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Tag {
    PptLimit = 0,
    TdcLimit = 1,
    EdcLimit = 2,
    ProbablePowerLimit = 3,
    ThermalLimit = 4,
    ClockDeficit = 5,
    ParkedCcd = 6,
    ThreadPool = 7,
    BgSpinner = 8,
    X3dMisplaced = 9,
    Paging = 10,
    CompressionGrowth = 11,
    StandbyDepleted = 12,
    CommitHigh = 13,
    PagefileGrew = 14,
    VmAtCap = 15,
    Power = 16,
    Thermal = 17,
    Stutter = 18,
    EncoderBound = 19,
    VramBw = 20,
    VsyncQuantised = 21,
    VramFull = 22,
    Spill = 23,
    SmrCliff = 24,
    StutterDisk = 25,
    NvmeThermal = 26,
    Retrans = 27,
    WifiDegraded = 28,
    WanBound = 29,
    AirLink = 30,
    // AI inference (ai-inference.md §4, AI-D4: codes appended before the storage freeze).
    Offload = 31,
    Prefill = 32,
    Generate = 33,
    WrongGpu = 34,
    VramTaken = 35,
    KvGrowth = 36,
    CpuSplit = 37,
    // CPU support (cpu-support.md §6.3): codes appended after the AI tags, in the order of its table.
    EcoreMisplaced = 38,
    CcdSplitGame = 39,
    Pl1Limit = 40,
    Pl2Limit = 41,
    CurrentLimit = 42,
    Prochot = 43,
    // RENDER (DEC-172, analytics.md §4): the routes a rendering second passed, measured.
    RenderCpu = 44,
    RenderGpu = 45,
    RenderHwenc = 46,
    // Item 411 (G-05, G-12): the graphics card's cooling and PCIe link.
    GpuHwThermal = 47,
    GpuFanStopped = 48,
    GpuHotGap = 49,
    PcieSlow = 50,
}

const ALL_TAGS: [Tag; 51] = [
    Tag::PptLimit,
    Tag::TdcLimit,
    Tag::EdcLimit,
    Tag::ProbablePowerLimit,
    Tag::ThermalLimit,
    Tag::ClockDeficit,
    Tag::ParkedCcd,
    Tag::ThreadPool,
    Tag::BgSpinner,
    Tag::X3dMisplaced,
    Tag::Paging,
    Tag::CompressionGrowth,
    Tag::StandbyDepleted,
    Tag::CommitHigh,
    Tag::PagefileGrew,
    Tag::VmAtCap,
    Tag::Power,
    Tag::Thermal,
    Tag::Stutter,
    Tag::EncoderBound,
    Tag::VramBw,
    Tag::VsyncQuantised,
    Tag::VramFull,
    Tag::Spill,
    Tag::SmrCliff,
    Tag::StutterDisk,
    Tag::NvmeThermal,
    Tag::Retrans,
    Tag::WifiDegraded,
    Tag::WanBound,
    Tag::AirLink,
    Tag::Offload,
    Tag::Prefill,
    Tag::Generate,
    Tag::WrongGpu,
    Tag::VramTaken,
    Tag::KvGrowth,
    Tag::CpuSplit,
    Tag::EcoreMisplaced,
    Tag::CcdSplitGame,
    Tag::Pl1Limit,
    Tag::Pl2Limit,
    Tag::CurrentLimit,
    Tag::Prochot,
    Tag::RenderCpu,
    Tag::RenderGpu,
    Tag::RenderHwenc,
    Tag::GpuHwThermal,
    Tag::GpuFanStopped,
    Tag::GpuHotGap,
    Tag::PcieSlow,
];

impl Tag {
    pub fn all() -> &'static [Tag] {
        &ALL_TAGS
    }

    pub const fn name(self) -> &'static str {
        match self {
            Tag::PptLimit => "ppt_limit",
            Tag::TdcLimit => "tdc_limit",
            Tag::EdcLimit => "edc_limit",
            Tag::ProbablePowerLimit => "probable_power_limit",
            Tag::ThermalLimit => "thermal_limit",
            Tag::ClockDeficit => "clock_deficit",
            Tag::ParkedCcd => "parked_ccd",
            Tag::ThreadPool => "thread_pool",
            Tag::BgSpinner => "bg_spinner",
            Tag::X3dMisplaced => "x3d_misplaced",
            Tag::Paging => "paging",
            Tag::CompressionGrowth => "compression_growth",
            Tag::StandbyDepleted => "standby_depleted",
            Tag::CommitHigh => "commit_high",
            Tag::PagefileGrew => "pagefile_grew",
            Tag::VmAtCap => "vm_at_cap",
            Tag::Power => "power",
            Tag::Thermal => "thermal",
            Tag::Stutter => "stutter",
            Tag::EncoderBound => "encoder_bound",
            Tag::VramBw => "vram_bw",
            Tag::VsyncQuantised => "vsync_quantised",
            Tag::VramFull => "vram_full",
            Tag::Spill => "spill",
            Tag::SmrCliff => "smr_cliff",
            Tag::StutterDisk => "stutter_disk",
            Tag::NvmeThermal => "nvme_thermal",
            Tag::Retrans => "retrans",
            Tag::WifiDegraded => "wifi_degraded",
            Tag::WanBound => "wan_bound",
            Tag::AirLink => "air_link",
            Tag::Offload => "offload",
            Tag::Prefill => "prefill",
            Tag::Generate => "generate",
            Tag::WrongGpu => "wrong_gpu",
            Tag::VramTaken => "vram_taken",
            Tag::KvGrowth => "kv_growth",
            Tag::CpuSplit => "cpu_split",
            Tag::EcoreMisplaced => "ecore_misplaced",
            Tag::CcdSplitGame => "ccd_split_game",
            Tag::Pl1Limit => "pl1_limit",
            Tag::Pl2Limit => "pl2_limit",
            Tag::CurrentLimit => "current_limit",
            Tag::Prochot => "prochot",
            Tag::RenderCpu => "render_cpu",
            Tag::RenderGpu => "render_gpu",
            Tag::RenderHwenc => "render_hwenc",
            Tag::GpuHwThermal => "gpu_hw_thermal",
            Tag::GpuFanStopped => "gpu_fan_stopped",
            Tag::GpuHotGap => "gpu_hot_gap",
            Tag::PcieSlow => "pcie_slow",
        }
    }

    /// CPU_ALL tags that are set only while CPU_ALL has S̃ ≥ .6 (§6). `prochot` is not gated: the board slows the
    /// processor whatever its load (cpu-support.md §6.3).
    pub const fn gated_on_cpu_all(self) -> bool {
        matches!(
            self,
            Tag::PptLimit
                | Tag::TdcLimit
                | Tag::EdcLimit
                | Tag::ProbablePowerLimit
                | Tag::ThermalLimit
                | Tag::ClockDeficit
                | Tag::ParkedCcd
                | Tag::Pl1Limit
                | Tag::Pl2Limit
                | Tag::CurrentLimit
        )
    }
}

/// A per-second tag bitset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Tags(u64);

impl Tags {
    pub const EMPTY: Tags = Tags(0);

    pub const fn bits(self) -> u64 {
        self.0
    }

    /// The tags of a stored bitset; bits of unknown tags are dropped.
    pub fn from_bits(bits: u64) -> Tags {
        let mut t = Tags::EMPTY;
        for tag in ALL_TAGS {
            t.set(tag, bits & (1 << (tag as u8)) != 0);
        }
        t
    }

    pub fn insert(&mut self, tag: Tag) {
        self.0 |= 1 << (tag as u8);
    }

    pub fn set(&mut self, tag: Tag, on: bool) {
        if on {
            self.insert(tag);
        }
    }

    pub const fn contains(self, tag: Tag) -> bool {
        self.0 & (1 << (tag as u8)) != 0
    }

    #[must_use]
    pub const fn union(self, other: Tags) -> Tags {
        Tags(self.0 | other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = Tag> {
        ALL_TAGS.into_iter().filter(move |t| self.contains(*t))
    }
}

impl fmt::Display for Tags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.iter().map(Tag::name).collect();
        f.write_str(&names.join(","))
    }
}

/// Tie order (§7.1): VRAM > MEM > DISK > COMMIT > MEM_BW > CPU_1T > CPU_ALL > GPU > NET; lower rank wins.
/// COMMIT and MEM_BW positions are provisional defaults (§14 item 5): COMMIT after DISK, because commit-only
/// pressure has free fixes while a saturated disk slows the work now; MEM_BW before the CPU resources it
/// explains (they are marked `caused_by=MEM_BW` anyway).
pub const fn tie_rank(kind: ResourceKind) -> u8 {
    match kind {
        ResourceKind::Vram => 0,
        ResourceKind::Mem => 1,
        ResourceKind::Disk => 2,
        ResourceKind::Commit => 3,
        ResourceKind::MemBw => 4,
        ResourceKind::Cpu1T => 5,
        ResourceKind::CpuAll => 6,
        ResourceKind::Gpu => 7,
        ResourceKind::Net => 8,
    }
}

/// Tie order of a VR second (§7.3, REL-F21): VRAM > MEM > DISK > COMMIT > MEM_BW > CPU_ALL > GPU > CPU_1T > NET, the
/// order of [`tie_rank`] with CPU_1T moved after the GPU. A VR second has no frame verdict (the headset's frames are
/// not PresentMon's), so a render thread that spins while it waits for the GPU scores CPU_1T as high as the GPU (F3b
/// on the desktop, where the frame verdict excludes it) and the order of [`tie_rank`] made CPU_1T the dominant of a
/// GPU-bound headset game. CPU_ALL keeps its place before the GPU; CPU_1T is suppressed whenever CPU_ALL is ON, so
/// the order of the two never decides.
pub const fn tie_rank_vr(kind: ResourceKind) -> u8 {
    match kind {
        ResourceKind::CpuAll => 5,
        ResourceKind::Gpu => 6,
        ResourceKind::Cpu1T => 7,
        other => tie_rank(other),
    }
}

/// The tie order that resolves a second's ties (§7.1, §7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TieOrder {
    /// Every second but a VR one: [`tie_rank`].
    Default,
    /// A VR second: [`tie_rank_vr`].
    Vr,
}

impl TieOrder {
    /// The rank of a resource kind in this order; lower wins.
    pub const fn rank(self, kind: ResourceKind) -> u8 {
        match self {
            TieOrder::Default => tie_rank(kind),
            TieOrder::Vr => tie_rank_vr(kind),
        }
    }
}

/// Ties: ON resources within this distance of the highest S̃ (§7.1).
pub const TIE_WINDOW: f64 = 0.05;

/// Why a resource is excluded from dominance (§8 e).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// CPU_1T while CPU_ALL is ON.
    Suppressed,
    /// Caused by another resource that is ON.
    CausedBy(ResourceId),
    /// COMMIT growth explained by the VM (not a resource: no exclusion, shown in Explain).
    CausedByVm,
    /// The second's frames show that another resource limits them, or that they are capped (§7.2,
    /// [`FrameVerdict`]): never the dominant, not even when no other resource is ON (BC-311).
    Frames(FrameVerdict),
}

impl Mark {
    pub fn excludes(self, on: &[ResourceId]) -> bool {
        match self {
            Mark::Suppressed | Mark::Frames(_) => true,
            Mark::CausedBy(r) => on.contains(&r),
            Mark::CausedByVm => false,
        }
    }
}

impl fmt::Display for Mark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Mark::Suppressed => f.write_str("suppressed"),
            Mark::CausedBy(r) => write!(f, "caused_by={r}"),
            Mark::CausedByVm => f.write_str("caused_by=VM"),
            Mark::Frames(v) => write!(f, "excluded by frame timing ({})", v.name()),
        }
    }
}

/// An ON resource as seen by the dominant choice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OnResource {
    pub resource: ResourceId,
    pub smoothed: f64,
    pub excluded: bool,
}

/// Result of the dominant choice (§7.1).
#[derive(Debug, Clone, PartialEq)]
pub struct DominantChoice {
    pub dominant: ResourceId,
    pub reason: LabelReason,
    /// Other eligible resources within the tie window of the highest S̃.
    pub tied_with: Vec<ResourceId>,
    /// Excluded ON resources whose S̃ is higher than the dominant's.
    pub excluded_higher: Vec<ResourceId>,
}

/// Dominant = highest S̃ among eligible ON resources; ties within .05 resolve by the tie order `order`. Falls back
/// to the excluded resources only if every ON resource is excluded (which the causality rules make impossible
/// unless the causing resource is itself excluded).
pub fn choose_dominant(on: &[OnResource], order: TieOrder) -> Option<DominantChoice> {
    let eligible: Vec<&OnResource> = on.iter().filter(|r| !r.excluded).collect();
    let pool: Vec<&OnResource> = if eligible.is_empty() {
        on.iter().collect()
    } else {
        eligible
    };
    let best = pool.iter().map(|r| r.smoothed).reduce(f64::max)?;
    let mut window: Vec<&OnResource> = pool
        .iter()
        .copied()
        .filter(|r| r.smoothed >= best - TIE_WINDOW)
        .collect();
    window.sort_by(|a, b| {
        order
            .rank(a.resource.kind)
            .cmp(&order.rank(b.resource.kind))
            .then(a.resource.index.cmp(&b.resource.index))
    });
    let dom = *window.first()?;
    let tied_with: Vec<ResourceId> = window.iter().skip(1).map(|r| r.resource).collect();
    let excluded_higher: Vec<ResourceId> = on
        .iter()
        .filter(|r| r.excluded && r.smoothed > dom.smoothed)
        .map(|r| r.resource)
        .collect();
    let reason = if !excluded_higher.is_empty() {
        LabelReason::Suppressed
    } else if !tied_with.is_empty() {
        LabelReason::TieBreak
    } else {
        LabelReason::DominantMax
    };
    Some(DominantChoice {
        dominant: dom.resource,
        reason,
        tied_with,
        excluded_higher,
    })
}

/// CAPPED and quantisation tests (§7.2).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CappedTest {
    /// T, ms.
    pub t: Option<f64>,
    pub f: Option<f64>,
    pub g: Option<f64>,
    pub c: Option<f64>,
    /// n = round(F / T).
    pub n: Option<u32>,
    /// F within ±3 % of n·T (and the capture does not report presents without vsync).
    pub quantised: bool,
    pub vsync: bool,
    pub app: bool,
    /// Quantised but limited: GPU (G > T) or CPU (C > T) with n ≥ 2.
    pub limited_gpu: bool,
    pub limited_cpu: bool,
    /// A spin-waiting frame limiter holds the frames (DEC-150): set by the pipeline from its [`SpinWindow`].
    pub spin: Option<SpinCap>,
    /// H = 1 − max(G, C) / F; with a spin-waiting limiter 1 − GPU busy / F ([`spin_headroom`]).
    pub headroom: Option<f64>,
}

/// Quantisation tolerance: F within ±3 % of n·T [P].
pub const QUANTISATION_TOLERANCE: f64 = 0.03;
/// CAPPED (vsync): max(G, C) ≤ 0.85 · T [P].
pub const VSYNC_BUSY_MAX: f64 = 0.85;
/// CAPPED (app limiter): CPU wait / F ≥ 0.25 and G / F < 0.8 [P].
pub const APP_LIMITER_WAIT: f64 = 0.25;
pub const APP_LIMITER_GPU_MAX: f64 = 0.8;

/// Evaluates the CAPPED rules on usable frame data. "Nothing is ON" is checked by the caller. `display` is the
/// second's ([`crate::inventory::Inventory::display_of`], RD-08, item 408): the rate Windows ran the display at in
/// that second, else the monitor's EDID preferred timing.
///
/// F10c (§14 item 6): with a 60 fps cap on a 60 Hz display F ≈ T, so the ±3 % test alone cannot tell an app
/// limiter from vsync. Provisional default: when PresentMon reports a sync interval of 0 (presents without
/// vsync) *(unverified, M8)*, F is treated as not quantised. Without that signal the ±3 % test decides.
pub fn capped_test(frames: Option<FrameView>, display: Option<DisplayInfo>) -> CappedTest {
    let Some(fv) = frames else {
        return CappedTest::default();
    };
    let mut ct = CappedTest {
        f: Some(fv.f),
        g: fv.g,
        c: fv.c,
        ..CappedTest::default()
    };
    let busy = match (fv.g, fv.c) {
        (None, None) => None,
        (g, c) => Some(g.unwrap_or(0.0).max(c.unwrap_or(0.0))),
    };
    ct.headroom = busy.map(|b| (1.0 - b / fv.f).clamp(0.0, 1.0));
    let Some(t) = display
        .filter(|d| d.refresh_hz.is_finite() && d.refresh_hz > 0.0)
        .map(|d| d.period_ms())
    else {
        return ct;
    };
    ct.t = Some(t);
    let n = (fv.f / t).round().max(1.0);
    ct.n = Some(n as u32);
    ct.quantised =
        fv.sync_interval != Some(0) && (fv.f - n * t).abs() <= QUANTISATION_TOLERANCE * n * t;
    if ct.quantised {
        ct.vsync = busy.is_some_and(|b| b <= VSYNC_BUSY_MAX * t);
        if n >= 2.0 {
            ct.limited_gpu = fv.g.is_some_and(|g| g > t);
            ct.limited_cpu = !ct.limited_gpu && fv.c.is_some_and(|c| c > t);
        }
    } else {
        ct.app = matches!((fv.cpu_wait, fv.g), (Some(w), Some(g))
            if w / fv.f >= APP_LIMITER_WAIT && g / fv.f < APP_LIMITER_GPU_MAX);
    }
    ct
}

/// CAPPED (spin-waiting app limiter, DEC-150): the frame time is within this share of the target period [P].
pub const SPIN_TOLERANCE: f64 = 0.015;
/// The p10 and p90 of the frame times of the run are within this share of the target period [P]: the 2026-10-14
/// evidence had p90 17.6 ms on a 16.7 ms target (5.4 %).
pub const SPIN_SPREAD: f64 = 0.06;
/// The CPU is busy for at least this share of the frame: the limiter spins instead of waiting [P] (the frame
/// verdict's [`FRAME_BOUND`]).
pub const SPIN_CPU_BUSY: f64 = FRAME_BOUND;
/// At most this share of the second's frames is dropped [P].
pub const SPIN_DROPPED_MAX: f64 = 0.02;
/// The run of consecutive seconds with frame data the rule looks at, the current one included [P].
pub const SPIN_RUN_SECONDS: usize = 10;
/// Seconds of the run whose own frame time is pinned to the target (the others may be excursions within
/// [`SPIN_SPREAD`]) [P].
pub const SPIN_PINNED_MIN: usize = 8;
/// Common frame caps of games and drivers, fps; the display refresh is a target too.
pub const COMMON_CAPS_FPS: [f64; 8] = [30.0, 60.0, 72.0, 90.0, 120.0, 144.0, 165.0, 240.0];

/// A spin-waiting frame limiter holding the frames of a second (DEC-150).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpinCap {
    /// The target frame time, ms, and its rate.
    pub target_ms: f64,
    pub fps: f64,
    /// Seconds of the run pinned to the target.
    pub pinned: usize,
    /// The second itself is an excursion: its frame time missed the target but stays within [`SPIN_SPREAD`] of
    /// it while the run holds. It gets the capped frame verdict (the CPU and the discrete GPU do not lead) but not
    /// the `CAPPED_SPIN` reason (N3S-F02).
    pub excursion: bool,
}

/// One second of the spin run: its frame time, and whether the CPU was busy for the whole frame without dropped
/// frames.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SpinSample {
    f: f64,
    spinning: bool,
}

/// The run of seconds the spin-waiting limiter rule reads (DEC-150): the last [`SPIN_RUN_SECONDS`] consecutive
/// seconds with usable frame data. A second without frame data, an IDLE second or a gap clears it.
#[derive(Debug, Clone, Default)]
pub struct SpinWindow {
    run: std::collections::VecDeque<SpinSample>,
}

/// The target period (ms) the frame time `f` is pinned to: the display refresh period (of the second's `display`,
/// [`capped_test`]) or a common cap within [`SPIN_TOLERANCE`], the nearest one.
pub fn spin_target(f: f64, display: Option<DisplayInfo>) -> Option<f64> {
    let refresh = display
        .map(|d| d.refresh_hz)
        .filter(|hz| hz.is_finite() && *hz > 0.0);
    refresh
        .into_iter()
        .chain(COMMON_CAPS_FPS)
        .map(|fps| 1000.0 / fps)
        .filter(|t| (f - t).abs() <= SPIN_TOLERANCE * t)
        .min_by(|a, b| (f - a).abs().total_cmp(&(f - b).abs()))
}

/// Nearest-rank percentile of sorted values.
fn nearest_rank(sorted: &[f64], p: f64) -> Option<f64> {
    let n = sorted.len();
    let rank = ((p * n as f64).ceil() as usize).clamp(1, n.max(1));
    sorted.get(rank - 1).copied()
}

impl SpinWindow {
    pub fn new() -> SpinWindow {
        SpinWindow::default()
    }

    pub fn reset(&mut self) {
        self.run.clear();
    }

    /// Adds the second's frames and evaluates the rule: `Some` when the current second spins (CPU busy, no dropped
    /// frames) and the run holds: a full run of seconds of which at least [`SPIN_PINNED_MIN`] are pinned to the same
    /// target, whose p10 and p90 are within [`SPIN_SPREAD`] of it. The second is then pinned to the target, or an
    /// excursion within [`SPIN_SPREAD`] of it ([`SpinCap::excursion`]). Quantised-but-limited frames (vsync on) are
    /// left to the quantisation rule.
    pub fn step(
        &mut self,
        frames: Option<FrameView>,
        display: Option<DisplayInfo>,
        capped: &CappedTest,
    ) -> Option<SpinCap> {
        let Some(fv) = frames else {
            self.reset();
            return None;
        };
        let c = fv.c.map(|c| c / fv.f);
        let frames_per_s = fv
            .fps
            .filter(|x| x.is_finite() && *x > 0.0)
            .unwrap_or(1000.0 / fv.f);
        let dropped_ok = fv
            .dropped
            .is_none_or(|d| d / frames_per_s <= SPIN_DROPPED_MAX);
        let spinning = c.is_some_and(|c| c >= SPIN_CPU_BUSY) && dropped_ok;
        self.run.push_back(SpinSample { f: fv.f, spinning });
        while self.run.len() > SPIN_RUN_SECONDS {
            self.run.pop_front();
        }
        // The other CAPPED rules come first (analytics.md §7.2, N3S-F03): the sample stays in the run, so the run
        // stays continuous, but this second is not a spin-waiting second.
        if capped.vsync
            || capped.app
            || !spinning
            || capped.limited_gpu
            || capped.limited_cpu
            || self.run.len() < SPIN_RUN_SECONDS
        {
            return None;
        }
        // The target of a pinned second is its own; an excursion second has none, so it takes the run's.
        let target = spin_target(fv.f, display).or_else(|| self.run_target(display))?;
        let pinned = self.pinned_to(target);
        let mut fs: Vec<f64> = self.run.iter().map(|s| s.f).collect();
        fs.sort_by(f64::total_cmp);
        let within = |p: f64| {
            nearest_rank(&fs, p).is_some_and(|x| (x - target).abs() <= SPIN_SPREAD * target)
        };
        if pinned < SPIN_PINNED_MIN || !within(0.1) || !within(0.9) {
            return None;
        }
        let deviation = (fv.f - target).abs();
        let excursion = deviation > SPIN_TOLERANCE * target;
        (!excursion || deviation <= SPIN_SPREAD * target).then_some(SpinCap {
            target_ms: target,
            fps: 1000.0 / target,
            pinned,
            excursion,
        })
    }

    /// Seconds of the run that spin with a frame time pinned to `target`.
    fn pinned_to(&self, target: f64) -> usize {
        self.run
            .iter()
            .filter(|s| s.spinning && (s.f - target).abs() <= SPIN_TOLERANCE * target)
            .count()
    }

    /// The first target at least [`SPIN_PINNED_MIN`] seconds of the run are pinned to.
    fn run_target(&self, display: Option<DisplayInfo>) -> Option<f64> {
        self.run
            .iter()
            .filter(|s| s.spinning)
            .filter_map(|s| spin_target(s.f, display))
            .find(|t| self.pinned_to(*t) >= SPIN_PINNED_MIN)
    }
}

/// Headroom while a spin-waiting limiter holds the frames (DEC-150): the CPU's busy time is the spin, so the
/// headroom comes from the GPU, the busiest other side: `1 − GPU busy / F`, with GPU busy as reported (no HAGS
/// bias subtracted, so the gain is not overstated). `None` without a GPU busy time.
pub fn spin_headroom(fv: &FrameView) -> Option<f64> {
    fv.gpu_busy.map(|g| (1.0 - g / fv.f).clamp(0.0, 1.0))
}

/// What the frames of a second say about their limit (§7.2, BC-311), from usable frame data (a GAME's presenting
/// process, never VR): PresentMon measures per frame how long the CPU and the GPU worked, which the utilisation and
/// thread scores cannot tell apart (a render thread that spins while it waits for the GPU reads as saturated).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameVerdict {
    /// GPU busy / F ≥ [`FRAME_BOUND`] and CPU busy / F ≤ [`FRAME_FREE`], or quantised with G > T.
    GpuBound,
    /// CPU busy / F ≥ [`FRAME_BOUND`] and GPU busy / F ≤ [`FRAME_FREE`], or quantised with C > T.
    CpuBound,
    /// A CAPPED rule holds on the frames (vsync, app limiter or spin-waiting limiter).
    Capped,
}

impl FrameVerdict {
    pub const fn name(self) -> &'static str {
        match self {
            FrameVerdict::GpuBound => "GPU-bound frames",
            FrameVerdict::CpuBound => "CPU-bound frames",
            FrameVerdict::Capped => "capped frames",
        }
    }
}

/// A side works for at least this share of the frame time: it limits the frames [P] (the CPU_1T
/// corroborator's .9, §5.1).
pub const FRAME_BOUND: f64 = 0.9;
/// A side works for at most this share of the frame time: it does not limit the frames [P] (the
/// corroborator's .75).
pub const FRAME_FREE: f64 = 0.75;

/// The frame verdict of a second (§7.2, BC-311); `None` without usable frame data, without both busy times,
/// or when both sides are busy (or neither is) for most of the frame.
pub fn frame_verdict(frames: Option<FrameView>, capped: &CappedTest) -> Option<FrameVerdict> {
    let fv = frames?;
    if capped.limited_gpu {
        return Some(FrameVerdict::GpuBound);
    }
    if capped.limited_cpu {
        return Some(FrameVerdict::CpuBound);
    }
    if capped.vsync || capped.app || capped.spin.is_some() {
        return Some(FrameVerdict::Capped);
    }
    let (c, g) = (fv.c? / fv.f, fv.gpu_busy? / fv.f);
    if g >= FRAME_BOUND && c <= FRAME_FREE {
        Some(FrameVerdict::GpuBound)
    } else if c >= FRAME_BOUND && g <= FRAME_FREE {
        Some(FrameVerdict::CpuBound)
    } else {
        None
    }
}

/// The resources a frame verdict excludes from the dominant choice: the CPU resources when the GPU limits the
/// frames, the discrete GPU when the CPU does, and both when the frames are capped.
pub fn frame_excluded(verdict: FrameVerdict, dgpu: Option<usize>) -> Vec<ResourceId> {
    let cpu = [ResourceId::CPU_1T, ResourceId::CPU_ALL];
    match verdict {
        FrameVerdict::GpuBound => cpu.to_vec(),
        FrameVerdict::CpuBound => dgpu.map(ResourceId::gpu).into_iter().collect(),
        FrameVerdict::Capped => cpu.into_iter().chain(dgpu.map(ResourceId::gpu)).collect(),
    }
}

/// Confidence classes (§9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConfidenceClass {
    Low,
    Medium,
    High,
}

pub const HIGH: f64 = 0.75;
pub const MEDIUM: f64 = 0.5;
/// Confidence ceiling for "at most Medium" (MEM_BW, VR): just below the High threshold.
pub const MEDIUM_CAP: f64 = 0.74;
/// Provisional default (§14 item 7): coverage below this gives the reason `LOW_COVERAGE`. Chosen so that a
/// label resting on less than half of its signal weight is flagged; F4b (thread times and per-CPU busy
/// without PresentMon, coverage .7) stays above it.
pub const LOW_COVERAGE_CUTOFF: f64 = 0.5;

pub fn class(confidence: f64) -> ConfidenceClass {
    if confidence >= HIGH {
        ConfidenceClass::High
    } else if confidence >= MEDIUM {
        ConfidenceClass::Medium
    } else {
        ConfidenceClass::Low
    }
}

/// Confidence breakdown for Explain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Confidence {
    pub coverage: f64,
    /// S̃_dom − S̃_second.
    pub margin: f64,
    /// 1 if ≥ 2 independent signals pass onset, else 0.8.
    pub f: f64,
    /// Ceiling applied (MEM_BW, VR), if any.
    pub cap: Option<f64>,
    pub value: f64,
}

/// `coverage · (.6 + .4 · ramp(S̃_dom − S̃_second, 0, .3)) · f`, capped (§9).
pub fn confidence(coverage: f64, margin: f64, onsets: u32, capped: bool) -> Confidence {
    let f = if onsets >= 2 { 1.0 } else { 0.8 };
    let raw = coverage.clamp(0.0, 1.0) * (0.6 + 0.4 * ramp(margin, 0.0, 0.3)) * f;
    let cap = capped.then_some(MEDIUM_CAP);
    Confidence {
        coverage,
        margin,
        f,
        cap,
        value: cap.map_or(raw, |c| raw.min(c)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(resource: ResourceId, smoothed: f64, excluded: bool) -> OnResource {
        OnResource {
            resource,
            smoothed,
            excluded,
        }
    }

    #[test]
    fn highest_score_wins() {
        let c = choose_dominant(
            &[
                on(ResourceId::CPU_ALL, 0.7, false),
                on(ResourceId::gpu(0), 1.0, false),
            ],
            TieOrder::Default,
        )
        .expect("one ON");
        assert_eq!(c.dominant, ResourceId::gpu(0));
        assert_eq!(c.reason, LabelReason::DominantMax);
    }

    #[test]
    fn ties_resolve_by_the_tie_order() {
        let c = choose_dominant(
            &[
                on(ResourceId::gpu(0), 1.0, false),
                on(ResourceId::vram(0), 0.96, false),
            ],
            TieOrder::Default,
        )
        .expect("two ON");
        assert_eq!(c.dominant, ResourceId::vram(0));
        assert_eq!(c.reason, LabelReason::TieBreak);
    }

    /// REL-F21: in a VR second a tie between the GPU and CPU_1T goes to the GPU; elsewhere CPU_1T keeps it.
    #[test]
    fn a_vr_tie_between_the_gpu_and_cpu_1t_goes_to_the_gpu() {
        let tie = [
            on(ResourceId::CPU_1T, 1.0, false),
            on(ResourceId::gpu(0), 0.96, false),
        ];
        let vr = choose_dominant(&tie, TieOrder::Vr).expect("two ON");
        assert_eq!(vr.dominant, ResourceId::gpu(0));
        assert_eq!(vr.reason, LabelReason::TieBreak);
        assert_eq!(vr.tied_with, [ResourceId::CPU_1T]);
        let desktop = choose_dominant(&tie, TieOrder::Default).expect("two ON");
        assert_eq!(desktop.dominant, ResourceId::CPU_1T);
    }

    /// REL-F21 changes only the place of CPU_1T: in VR, CPU_ALL still wins a tie with the GPU, a score above the tie
    /// window still wins, and every other pair keeps the default order.
    #[test]
    fn the_vr_tie_order_moves_only_cpu_1t() {
        let tie = [
            on(ResourceId::gpu(0), 1.0, false),
            on(ResourceId::CPU_ALL, 0.97, false),
        ];
        let c = choose_dominant(&tie, TieOrder::Vr).expect("two ON");
        assert_eq!(c.dominant, ResourceId::CPU_ALL);
        let clear = [
            on(ResourceId::CPU_1T, 1.0, false),
            on(ResourceId::gpu(0), 0.9, false),
        ];
        let c = choose_dominant(&clear, TieOrder::Vr).expect("two ON");
        assert_eq!(c.dominant, ResourceId::CPU_1T, "outside the tie window");
        assert_eq!(c.reason, LabelReason::DominantMax);
        // Every pair without CPU_1T keeps its default order; CPU_1T now comes after the GPU (and CPU_ALL, which
        // suppresses it whenever it is ON) and keeps its place against the others.
        let others = [
            ResourceKind::Vram,
            ResourceKind::Mem,
            ResourceKind::Disk,
            ResourceKind::Commit,
            ResourceKind::MemBw,
            ResourceKind::CpuAll,
            ResourceKind::Gpu,
            ResourceKind::Net,
        ];
        for a in others {
            for b in others {
                assert_eq!(
                    tie_rank(a).cmp(&tie_rank(b)),
                    tie_rank_vr(a).cmp(&tie_rank_vr(b)),
                    "{a:?} against {b:?}"
                );
            }
            let after = matches!(a, ResourceKind::CpuAll | ResourceKind::Gpu)
                || tie_rank(a) < tie_rank(ResourceKind::Cpu1T);
            assert_eq!(
                tie_rank_vr(a) < tie_rank_vr(ResourceKind::Cpu1T),
                after,
                "{a:?}"
            );
        }
    }

    #[test]
    fn excluded_resources_stay_out_and_report_suppression() {
        let c = choose_dominant(
            &[
                on(ResourceId::CPU_ALL, 1.0, true),
                on(ResourceId::MEM_BW, 0.9, false),
            ],
            TieOrder::Default,
        )
        .expect("two ON");
        assert_eq!(c.dominant, ResourceId::MEM_BW);
        assert_eq!(c.reason, LabelReason::Suppressed);
        assert_eq!(choose_dominant(&[], TieOrder::Default), None);
    }

    /// Scores saturate at 1: an excluded resource level with the dominant is not higher and suppresses nothing.
    #[test]
    fn an_excluded_resource_level_with_the_dominant_suppresses_nothing() {
        let c = choose_dominant(
            &[
                on(ResourceId::CPU_ALL, 1.0, true),
                on(ResourceId::gpu(0), 1.0, false),
            ],
            TieOrder::Default,
        )
        .expect("two ON");
        assert_eq!(
            (c.dominant, c.reason, c.excluded_higher),
            (ResourceId::gpu(0), LabelReason::DominantMax, vec![])
        );
    }

    #[test]
    fn caused_by_excludes_only_while_the_cause_is_on() {
        let m = Mark::CausedBy(ResourceId::MEM);
        assert!(m.excludes(&[ResourceId::MEM]));
        assert!(!m.excludes(&[ResourceId::CPU_ALL]));
        assert!(Mark::Suppressed.excludes(&[]));
        assert!(!Mark::CausedByVm.excludes(&[ResourceId::COMMIT]));
    }

    #[test]
    fn tags_round_trip_through_the_bitset() {
        let mut t = Tags::EMPTY;
        for &tag in Tag::all() {
            assert!(!t.contains(tag));
            t.insert(tag);
            assert!(t.contains(tag));
        }
        assert_eq!(t.iter().count(), Tag::all().len());
        let mut u = Tags::EMPTY;
        u.insert(Tag::Paging);
        u.insert(Tag::CommitHigh);
        assert_eq!(u.to_string(), "paging,commit_high");
    }

    /// An episode's tags are the union of its seconds' tags: a tag two seconds share stays.
    #[test]
    fn a_union_keeps_the_tags_both_sets_hold_and_only_no_tag_is_empty() {
        let mut a = Tags::EMPTY;
        a.insert(Tag::Paging);
        a.insert(Tag::CommitHigh);
        let mut b = Tags::EMPTY;
        b.insert(Tag::CommitHigh);
        assert_eq!(a.union(b), a);
        assert!(Tags::EMPTY.is_empty());
        assert!(!b.is_empty());
    }

    /// Tag codes are append-only bit positions (storage-format.md §10 rule 2): the list order is the code
    /// order, the AI codes follow `air_link`, and names are unique.
    #[test]
    fn tag_codes_are_dense_append_only_bit_positions() {
        for (i, &tag) in Tag::all().iter().enumerate() {
            assert_eq!(usize::from(tag as u8), i, "{}", tag.name());
        }
        let ai: Vec<(u8, &str)> = Tag::all()[31..38]
            .iter()
            .map(|t| (*t as u8, t.name()))
            .collect();
        assert_eq!(
            ai,
            [
                (31, "offload"),
                (32, "prefill"),
                (33, "generate"),
                (34, "wrong_gpu"),
                (35, "vram_taken"),
                (36, "kv_growth"),
                (37, "cpu_split")
            ]
        );
        let cpu: Vec<(u8, &str)> = Tag::all()[38..44]
            .iter()
            .map(|t| (*t as u8, t.name()))
            .collect();
        assert_eq!(
            cpu,
            [
                (38, "ecore_misplaced"),
                (39, "ccd_split_game"),
                (40, "pl1_limit"),
                (41, "pl2_limit"),
                (42, "current_limit"),
                (43, "prochot")
            ],
            "cpu-support.md §6.3, after the AI codes"
        );
        let render: Vec<(u8, &str)> = Tag::all()[44..47]
            .iter()
            .map(|t| (*t as u8, t.name()))
            .collect();
        assert_eq!(
            render,
            [(44, "render_cpu"), (45, "render_gpu"), (46, "render_hwenc")],
            "DEC-172, after the CPU support codes"
        );
        let gpu: Vec<(u8, &str)> = Tag::all()[47..]
            .iter()
            .map(|t| (*t as u8, t.name()))
            .collect();
        assert_eq!(
            gpu,
            [
                (47, "gpu_hw_thermal"),
                (48, "gpu_fan_stopped"),
                (49, "gpu_hot_gap"),
                (50, "pcie_slow")
            ],
            "item 411, after the RENDER codes"
        );
        assert!(Tag::Pl1Limit.gated_on_cpu_all() && !Tag::Prochot.gated_on_cpu_all());
        let names: std::collections::BTreeSet<&str> = Tag::all().iter().map(|t| t.name()).collect();
        assert_eq!(names.len(), Tag::all().len());
        assert!(Tag::all().len() <= 64, "a tag set is a u64");
    }

    /// A stored bitset with codes this build does not know (a newer build's tags) keeps the known ones.
    #[test]
    fn unknown_stored_tag_bits_are_dropped() {
        let t = Tags::from_bits((1 << 37) | (1 << 51) | (1 << 63));
        assert_eq!(t.iter().collect::<Vec<_>>(), [Tag::CpuSplit]);
    }

    fn frames(f: f64, gpu_busy: f64, cpu_busy: f64, wait: Option<f64>) -> FrameView {
        FrameView {
            f,
            c: Some(cpu_busy),
            g: Some(gpu_busy - 0.5),
            gpu_busy: Some(gpu_busy),
            cpu_wait: wait,
            p99: None,
            fps: Some(1000.0 / f),
            sync_interval: None,
            dropped: None,
        }
    }

    /// A spin-waiting limiter's second (DEC-150 evidence): CPU busy 16.5 of F, GPU busy 14.4 ms, no wait.
    fn spin_frames(f: f64) -> FrameView {
        let mut fv = frames(f, 14.4, f - 0.2, Some(0.1));
        fv.sync_interval = Some(0);
        fv
    }

    /// Steps a fresh window through `fs` (frame times) and returns the result of the last second.
    fn spin_run(fs: &[f64], display: Option<DisplayInfo>) -> Option<SpinCap> {
        let mut w = SpinWindow::new();
        let mut last = None;
        for &f in fs {
            let fv = spin_frames(f);
            last = w.step(Some(fv), display, &capped_test(Some(fv), display));
        }
        last
    }

    #[test]
    fn the_spin_target_is_the_refresh_or_a_common_cap_within_tolerance() {
        let near = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-9);
        assert!(near(spin_target(16.7, sixty()), 1000.0 / 60.0));
        assert!(near(spin_target(6.95, sixty()), 1000.0 / 144.0));
        assert!(near(spin_target(13.9, sixty()), 1000.0 / 72.0));
        assert_eq!(spin_target(16.0, sixty()), None);
        let hz100 = Some(DisplayInfo {
            refresh_hz: 100.0,
            vrr: false,
        });
        assert!(near(spin_target(10.05, hz100), 10.0));
        assert_eq!(spin_target(10.05, None), None);
    }

    #[test]
    fn a_frame_time_pinned_for_ten_seconds_is_a_spin_waiting_limiter() {
        let pinned = [16.7; SPIN_RUN_SECONDS];
        let cap = spin_run(&pinned, sixty()).expect("pinned for the whole run");
        assert_eq!((cap.fps.round(), cap.pinned), (60.0, SPIN_RUN_SECONDS));
        assert_eq!(spin_run(&pinned[1..], sixty()), None, "one second short");
    }

    #[test]
    fn two_excursions_within_the_spread_keep_the_run() {
        let mut fs = [16.7; SPIN_RUN_SECONDS];
        fs[2] = 17.6;
        fs[6] = 17.6;
        assert!(spin_run(&fs, sixty()).is_some());
        fs[4] = 17.6;
        assert_eq!(spin_run(&fs, sixty()), None, "three excursions");
        let mut wide = [16.7; SPIN_RUN_SECONDS];
        wide[2] = 18.5;
        wide[6] = 18.5;
        assert_eq!(spin_run(&wide, sixty()), None, "p90 beyond the spread");
    }

    #[test]
    fn an_excursion_within_the_spread_is_flagged_while_the_run_holds() {
        let mut fs = [16.7; SPIN_RUN_SECONDS];
        fs[SPIN_RUN_SECONDS - 1] = 17.6;
        let cap = spin_run(&fs, sixty()).expect("the run holds, the last second missed the cap");
        assert!(cap.excursion);
        assert_eq!(cap.pinned, SPIN_RUN_SECONDS - 1);
        assert!((cap.fps - 60.0).abs() < 1e-9);
        fs[SPIN_RUN_SECONDS - 1] = 16.7;
        assert!(!spin_run(&fs, sixty()).expect("pinned").excursion);
        // Beyond the spread the second is no excursion of the run.
        fs[SPIN_RUN_SECONDS - 1] = 18.0;
        assert_eq!(spin_run(&fs, sixty()), None, "7.8 % off the target");
        // An excursion needs the run: a single pinned second before it is not enough.
        assert_eq!(spin_run(&[16.7, 17.6], sixty()), None);
        // A second that does not spin is no excursion either.
        let mut w = SpinWindow::new();
        for _ in 0..SPIN_RUN_SECONDS - 1 {
            let fv = spin_frames(16.7);
            w.step(Some(fv), sixty(), &capped_test(Some(fv), sixty()));
        }
        let fv = frames(17.6, 14.4, 6.0, Some(10.0));
        assert_eq!(
            w.step(Some(fv), sixty(), &capped_test(Some(fv), sixty())),
            None
        );
    }

    #[test]
    fn a_varying_or_waiting_or_dropping_game_is_no_spin_limiter() {
        let varying = [15.4, 16.7, 18.1, 16.2, 17.4, 15.9, 16.7, 18.0, 15.6, 16.7];
        assert_eq!(spin_run(&varying, sixty()), None);
        let mut w = SpinWindow::new();
        let mut last = None;
        for _ in 0..SPIN_RUN_SECONDS {
            let fv = frames(16.7, 6.0, 4.0, Some(12.0));
            last = w.step(Some(fv), sixty(), &capped_test(Some(fv), sixty()));
        }
        assert_eq!(
            last, None,
            "the CPU waits: the waiting-limiter rule applies"
        );
        let mut w = SpinWindow::new();
        for _ in 0..SPIN_RUN_SECONDS {
            let mut fv = spin_frames(16.7);
            fv.dropped = Some(5.0);
            last = w.step(Some(fv), sixty(), &capped_test(Some(fv), sixty()));
        }
        assert_eq!(last, None, "dropped frames");
    }

    #[test]
    fn a_vsync_or_app_limiter_second_is_no_spin_waiting_second() {
        let fv = spin_frames(16.7);
        let base = capped_test(Some(fv), sixty());
        assert!(!base.vsync && !base.app, "the fixture holds no other rule");
        for (vsync, app) in [(true, false), (false, true), (true, true)] {
            let mut w = SpinWindow::new();
            let ct = CappedTest { vsync, app, ..base };
            for _ in 0..SPIN_RUN_SECONDS {
                assert_eq!(
                    w.step(Some(fv), sixty(), &ct),
                    None,
                    "vsync {vsync}, app {app}"
                );
            }
            // The samples stayed in the run: the first second without the other rule completes it.
            assert!(
                w.step(Some(fv), sixty(), &base).is_some(),
                "vsync {vsync}, app {app}"
            );
        }
    }

    /// Quantised-but-limited frames (the GPU or the CPU slower than a period) are left to the quantisation rule.
    #[test]
    fn a_quantised_but_limited_second_is_no_spin_waiting_second() {
        let fv = spin_frames(16.7);
        let base = capped_test(Some(fv), sixty());
        for (limited_gpu, limited_cpu) in [(true, false), (false, true)] {
            let mut w = SpinWindow::new();
            let ct = CappedTest {
                limited_gpu,
                limited_cpu,
                ..base
            };
            for _ in 0..SPIN_RUN_SECONDS {
                assert_eq!(
                    w.step(Some(fv), sixty(), &ct),
                    None,
                    "GPU {limited_gpu}, CPU {limited_cpu}"
                );
            }
        }
    }

    #[test]
    fn a_second_without_frames_restarts_the_run() {
        let mut w = SpinWindow::new();
        let fv = spin_frames(16.7);
        let ct = capped_test(Some(fv), sixty());
        for _ in 0..SPIN_RUN_SECONDS - 1 {
            assert_eq!(w.step(Some(fv), sixty(), &ct), None);
        }
        assert_eq!(w.step(None, sixty(), &ct), None);
        assert_eq!(w.step(Some(fv), sixty(), &ct), None);
    }

    #[test]
    fn spin_headroom_comes_from_gpu_busy() {
        let h = spin_headroom(&spin_frames(16.7)).unwrap_or(0.0);
        assert!((h - (1.0 - 14.4 / 16.7)).abs() < 1e-12, "{h}");
    }

    /// A 59.94 Hz display and the common 60 fps cap are both within the tolerance of a frame time near 16.7 ms:
    /// the nearer one is the target, whichever comes first.
    #[test]
    fn the_nearer_of_the_refresh_and_a_common_cap_is_the_target() {
        let display = Some(DisplayInfo {
            refresh_hz: 59.94,
            vrr: false,
        });
        let (refresh, cap) = (1000.0 / 59.94, 1000.0 / 60.0);
        assert_eq!(spin_target(refresh, display), Some(refresh));
        assert_eq!(spin_target(cap, display), Some(cap));
    }

    /// Nearest-rank p10 of ten seconds is the shortest frame time: one second far below the target breaks the run.
    #[test]
    fn one_second_far_below_the_target_breaks_the_run() {
        let mut fs = [16.7; SPIN_RUN_SECONDS];
        fs[3] = 15.0;
        assert_eq!(spin_run(&fs, sixty()), None);
    }

    /// The dropped frames are a share of the second's frames: the reported frame rate, else 1000 / F when the
    /// rate is missing or not positive.
    #[test]
    fn dropped_frames_are_a_share_of_the_frame_rate() {
        let run = |fps: Option<f64>, dropped: f64| {
            let mut w = SpinWindow::new();
            let mut last = None;
            for _ in 0..SPIN_RUN_SECONDS {
                let mut fv = spin_frames(16.7);
                fv.fps = fps;
                fv.dropped = Some(dropped);
                last = w.step(Some(fv), sixty(), &capped_test(Some(fv), sixty()));
            }
            last.is_some()
        };
        assert!(run(None, 1.0), "1 of 59.9 frames, 1.7 %");
        assert!(!run(None, 1.5), "2.5 %");
        assert!(!run(Some(30.0), 1.0), "1 of 30 frames, 3.3 %");
        assert!(run(Some(0.0), 0.0), "no rate: 1000 / F");
    }

    fn sixty() -> Option<DisplayInfo> {
        Some(DisplayInfo {
            refresh_hz: 60.0,
            vrr: false,
        })
    }

    #[test]
    fn vsync_at_refresh_is_capped() {
        let ct = capped_test(Some(frames(16.67, 8.0, 6.0, None)), sixty());
        assert!(ct.quantised && ct.vsync);
        assert_eq!(ct.n, Some(1));
        assert!(!ct.limited_gpu);
    }

    #[test]
    fn a_gpu_missing_the_refresh_is_quantised_but_limited() {
        let ct = capped_test(Some(frames(33.3, 20.5, 6.0, None)), sixty());
        assert_eq!(ct.n, Some(2));
        assert!(ct.quantised && ct.limited_gpu && !ct.vsync);
    }

    #[test]
    fn app_limiter_needs_unquantised_frames_and_cpu_wait() {
        let ct = capped_test(Some(frames(20.0, 6.0, 4.0, Some(10.0))), sixty());
        assert!(!ct.quantised && ct.app);
        // A 60 fps cap on 60 Hz looks like vsync unless the capture reports sync interval 0.
        let mut fv = frames(16.67, 6.0, 4.0, Some(8.3));
        assert!(capped_test(Some(fv), sixty()).vsync);
        fv.sync_interval = Some(0);
        let ct = capped_test(Some(fv), sixty());
        assert!(!ct.quantised && ct.app && !ct.vsync);
    }

    #[test]
    fn headroom_is_one_minus_busy_over_frame_time() {
        let ct = capped_test(Some(frames(20.0, 10.5, 5.0, None)), None);
        assert!((ct.headroom.unwrap_or(0.0) - 0.5).abs() < 1e-12);
        assert_eq!(ct.t, None);
        assert!(!ct.vsync && !ct.app);
    }

    /// A display rate that is not a positive finite number gives no refresh period: nothing is quantised against it
    /// and it is no spin target.
    #[test]
    fn a_display_rate_that_is_not_positive_and_finite_is_no_period() {
        for hz in [0.0, -60.0, f64::INFINITY, f64::NAN] {
            let display = Some(DisplayInfo {
                refresh_hz: hz,
                vrr: false,
            });
            let ct = capped_test(Some(frames(16.67, 8.0, 6.0, None)), display);
            assert_eq!(
                (ct.t, ct.quantised, ct.vsync),
                (None, false, false),
                "{hz} Hz"
            );
            assert_eq!(spin_target(16.0, display), None, "{hz} Hz");
        }
    }

    #[test]
    fn the_quantisation_tolerance_is_3_percent_of_n_periods() {
        // 34.0 ms is 2 % above two 60 Hz periods (33.3 ms): within 3 % of 2·T.
        let ct = capped_test(Some(frames(34.0, 8.0, 6.0, None)), sixty());
        assert_eq!((ct.n, ct.quantised), (Some(2), true));
    }

    #[test]
    fn vsync_needs_the_busier_side_at_most_85_percent_of_the_period() {
        // Quantised at 60 Hz with the GPU busy 15.5 ms of the 16.7 ms period (93 %).
        let ct = capped_test(Some(frames(16.67, 16.0, 6.0, None)), sixty());
        assert!(ct.quantised && !ct.vsync);
    }

    /// Quantised at two periods (33.3 ms at 60 Hz): the GPU limits when G > T, else the CPU when C > T.
    #[test]
    fn at_two_periods_the_side_slower_than_a_period_limits() {
        let limited = |gpu_busy: f64, cpu_busy: f64| {
            let ct = capped_test(Some(frames(33.33, gpu_busy, cpu_busy, None)), sixty());
            assert_eq!(ct.n, Some(2));
            (ct.limited_gpu, ct.limited_cpu)
        };
        assert_eq!(limited(20.5, 18.0), (true, false), "both slower: the GPU");
        assert_eq!(limited(10.5, 18.0), (false, true), "the CPU");
        assert_eq!(limited(10.5, 10.0), (false, false), "neither");
    }

    #[test]
    fn the_frame_verdict_names_the_side_busy_for_most_of_the_frame() {
        let verdict = |gpu_busy: f64, cpu_busy: f64| {
            let fv = frames(10.0, gpu_busy, cpu_busy, None);
            frame_verdict(Some(fv), &capped_test(Some(fv), None))
        };
        assert_eq!(verdict(9.5, 5.0), Some(FrameVerdict::GpuBound));
        assert_eq!(verdict(5.0, 9.5), Some(FrameVerdict::CpuBound));
        assert_eq!(verdict(9.5, 9.5), None, "both busy");
        assert_eq!(verdict(5.0, 5.0), None, "neither busy");
        let fv = frames(10.0, 5.0, 5.0, None);
        for capped in [
            CappedTest {
                vsync: true,
                ..CappedTest::default()
            },
            CappedTest {
                app: true,
                ..CappedTest::default()
            },
        ] {
            assert_eq!(
                frame_verdict(Some(fv), &capped),
                Some(FrameVerdict::Capped),
                "{capped:?}"
            );
        }
    }

    #[test]
    fn confidence_follows_the_formula_and_caps() {
        let c = confidence(1.0, 1.0, 2, false);
        assert_eq!(c.value, 1.0);
        assert_eq!(class(c.value), ConfidenceClass::High);
        let c = confidence(0.7, 1.0, 1, false);
        assert!((c.value - 0.56).abs() < 1e-12);
        assert_eq!(class(c.value), ConfidenceClass::Medium);
        let c = confidence(1.0, 1.0, 2, true);
        assert_eq!(class(c.value), ConfidenceClass::Medium);
        assert_eq!(
            class(confidence(0.4, 0.0, 1, false).value),
            ConfidenceClass::Low
        );
    }

    #[test]
    fn state_and_reason_codes_are_stable() {
        assert_eq!(State::Idle.code(), 1);
        assert_eq!(State::Capped.code(), 4);
        assert_eq!(LabelReason::LowCoverage.code(), 8);
        assert_eq!(LabelReason::CappedSpin.code(), 9);
        assert_eq!(LabelReason::from_code(9), Some(LabelReason::CappedSpin));
        assert_eq!(LabelReason::from_code(10), None);
    }
}
