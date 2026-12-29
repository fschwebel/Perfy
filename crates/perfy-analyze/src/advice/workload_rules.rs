//! Per-workload telemetry rules (advisor.md §6, M7b): the classifier's stored labels (label rollups, sessions,
//! episodes) turned into ranked advice per workload, with evidence minima, early signals, scores and ceilings.
//!
//! - Evidence minima (§6.1): GAME ≥ 3 sessions and ≥ 3 h, BUILD ≥ 10 builds or ≥ 2 h, AI ≥ 3 sessions and
//!   ≥ 1 h, VR ≥ 2 sessions and ≥ 1 h. Below its minimum a workload shows "Early signals (Low, n sessions)":
//!   free fixes only, confidence Low, no purchase.
//! - Free fixes first (§1, §6.3): an item lists its free actions first; a purchase is a separate part of the
//!   item that is shown only once the minimum is met, and stays queued behind the day-0 items it depends on
//!   (EXPO D2, pagefile D4) until they are done or do not apply. When the free fixes are settings that Perfy
//!   cannot see, the purchase reads "if the limit remains after the free fixes".
//! - Score (§6.3): `share × severity × confidence / (1 + cost)`, with `share` the time share of the item's
//!   condition in the workload's seconds, `severity` the mean S̃ of the resource over its ON seconds in the
//!   workload's sessions (DEC-99 item 5: stored per session since the format freeze; sessions stored before
//!   it fall back to the mean of their peak S̃; 0.6, the ON onset, when no session has either) and
//!   `confidence` the mean label confidence of the workload's seconds.
//! - Ceilings (§6.3): `1 / ((1 − x) + x / k)`, worded in plain language with the share x and the speed-up k
//!   (the formula stays in code, not in the advice text). REL-F04 (BC-3148): each one says what kind of figure it
//!   gives: an upper bound (true by construction), an estimate, or a value measured on this PC; the window's label
//!   above it is neutral. GAME.display gives none (REL-F16): its headroom is one median over every game's capped time.
//! - Category and specification level (§1): purchases name a category and specification; product names come
//!   only from valid platform facts (90 days), whose source and as-of date are listed.
//!
//! Inputs are summaries the collector builds from the store ([`WorkloadTelemetry`]); entity names are
//! identifier-free labels (GPU vendor and device id, disk model, interface kind), never serial numbers.
//! Thresholds marked [P] are Perfy defaults to calibrate at M10.

use super::boards;
use super::date::{Date, utc_text};
use super::facts::PlatformFacts;
use super::lookback::MEMORY_DAYS;
use super::rules::Inv;
use super::value;
use super::words;
use super::workload_history::{Listed, listed_verdict};
use super::{Advice, Check, Cost, Evidence, RuleId, State as Day0State};
use crate::label::{ConfidenceClass, State, Tag, Tags};
use crate::score::ResourceKind;
pub use crate::session::CappedFps;
use crate::shares::{Digits, split};
use crate::workload::Workload;
use perfy_model::inventory::Snapshot;
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use std::collections::BTreeSet;
use std::fmt::Write as _;

const HOUR: u64 = 3600;
const GIB: u64 = 1 << 30;
/// Longest rendered string (bytes), after sanitising.
const MAX_TEXT: usize = 1024;

/// A day counts for recurrence when the condition held for at least this long on it (§6.3: days with ≥ 10 min).
pub const RECURRENCE_SECONDS: u64 = 600;
/// Days of recurrence for the memory and cooling purchases (§6.2), and for every workload item (DEC-205).
pub const RECURRENCE_DAYS: usize = 3;
/// D-11 (T4-35): days with ≥ [`RECURRENCE_SECONDS`] of memory shortage after the day X.memory first met its
/// recurrence (its free steps first advised) before its RAM purchase appears: the free steps get those days to work.
pub const RAM_PURCHASE_DAYS_AFTER: usize = 3;
/// DEC-205 (AR-04): a day counts for an event-like condition (a disk episode, the WSL cap, stutter while loading) with
/// at least this many seconds of it [P].
pub const EVENT_DAY_SECONDS: u64 = 60;
/// DEC-205: a day counts for a local AI item with this many seconds of its condition (AI sessions are shorter than
/// games or builds) [P].
pub const AI_DAY_SECONDS: u64 = 300;
/// DEC-205: a day counts for BUILD.link with this many single-thread-limited seconds (link steps are short) [P].
pub const LINK_DAY_SECONDS: u64 = 300;
/// DEC-205 (DEC-172): one render whose resource limited it this long is a sustained episode: RENDER items are
/// advised from it as from three days [P].
pub const RENDER_SUSTAINED_SECONDS: u64 = 7200;
/// Severity when no session recorded a mean or a peak S̃ for the resource: the ON onset [P].
pub const DEFAULT_SEVERITY: f64 = 0.6;
/// DEC-203 (AR-03): the confidence an item below its evidence minimum is scored with at most: just below the Medium
/// threshold, so that its class and its score are a Low item's.
pub const LOW_SCORE_CAP: f64 = crate::label::MEDIUM - 0.01;
/// DEC-203 (AR-03): a workload whose last session ended more than this many days before the evaluation gives
/// information only ("last seen"), never advice [P].
pub const STALE_DAYS: i64 = 14;

/// GAME: CAPPED share for the display rule (§6.2).
pub const DISPLAY_CAPPED_SHARE: f64 = 0.30;
/// GAME.display: the smallest frame-rate gain `1 / (1 - H)` from the median headroom H of the capped time worth a
/// step (SPIN-CAP, DEC-150): below it the PC (the busier of the GPU and the processor) is close to its own limit and
/// there is nothing to change [P].
pub const DISPLAY_GAIN_MIN: f64 = 1.10;
/// GAME.display: a median frame rate of at least this share of the refresh rate runs at the refresh (H1-12) [P].
pub const AT_REFRESH: f64 = 0.95;
/// GAME.display: the largest frame-rate ratio the idle time of a frame may claim (H1-11): the bound assumes the time
/// per frame stays the same at a higher frame rate, and in a spin-waiting limiter's seconds the headroom is the GPU's
/// alone (analytics.md §7.2), so the gain beyond twice the frame rate is not claimed [P].
pub const DISPLAY_GAIN_MAX: f64 = 2.0;
/// GAME.gpu (247, DEC-204): GPU-bound frames at this share of the display's refresh or more run at the refresh: the
/// GPU is busy, as designed, drawing every frame the display shows [P].
pub const GPU_AT_REFRESH: f64 = 0.9;
/// GAME.display (247, DEC-204): the monitor's highest advertised refresh is above the current mode when it exceeds it
/// by this factor (a rate such as 59.94 against 60 is the same mode) [P].
pub const REFRESH_ABOVE_MODE: f64 = 1.05;
/// X.cooling (247, DEC-204): on a processor that boosts to its temperature limit by design, the lost clock (against
/// the first seconds of the run, or the cool-start clock) from which the item is advice rather than information [P].
pub const COOLING_DEFICIT_ADVISED: f64 = 0.15;
/// AI.bandwidth (247, DEC-204): `vram_bw` on at least this share of the generation seconds [P].
pub const VRAM_BW_GENERATE_SHARE: f64 = 0.5;
/// AI.bandwidth (247): `offload` below this share of AI time counts as no offload [P].
pub const OFFLOAD_NONE_SHARE: f64 = 0.01;
/// GAME: `vsync_quantised` share (§6.2).
pub const VSYNC_SHARE: f64 = 0.10;
/// GAME and AI: VRAM ON share before the spill rules fire [P].
pub const VRAM_SHARE: f64 = 0.05;
/// GAME.vram also needs `spill` on this share of GAME seconds (2.4 min of a 4 h session): one second of spill is not a
/// reason to buy (H1-02) [P].
pub const SPILL_SHARE: f64 = 0.01;
/// Sessions of one game (or of AI) a VRAM purchase is sized from at least (H1-02, H1-03) [P].
pub const VRAM_SIZING_SESSIONS: u32 = 2;
/// GAME, VR and AI: GPU dominant share (§6.2: ≥ 50 % of GAME time).
pub const GPU_SHARE: f64 = 0.50;
/// GAME and BUILD: CPU_1T dominant share [P] (BUILD: §6.2 link phase ≥ 20 %).
pub const CPU_1T_SHARE: f64 = 0.20;
/// GAME: share of the measured GAME seconds with the CCD without V-Cache parked from which the V-Cache driver is
/// taken to have placed the game (X3D-PLACEMENT) [P].
pub const X3D_PARKED_SHARE: f64 = 0.5;
/// GAME.cpu1t steps (X3D-PLACEMENT): the misplaced game's fixes, and the checks when the placement is unknown.
pub const GAME_BAR_STEP: &str = "In Xbox Game Bar (Win+G, Settings), tick \"Remember this is a game\" while the \
     game runs: Windows does not list it as a game, so the V-Cache driver does not park the cores without V-Cache \
     (put them to sleep) for it.";
/// BC-3135 (item 411): the steps X3D configuration shows while it is advised, whichever part of the configuration they
/// restore (it named the four parts, while that item may show only one of them, such as installing the Xbox Game Bar).
pub const D5_STEP: &str = "Apply the steps of X3D configuration first (see X3D configuration): they restore the part \
     of the configuration that keeps games on the cores with V-Cache that it found missing.";
pub const D5_CHECK: &str = "Check that the X3D configuration is intact (see X3D configuration): Balanced power \
     plan, Game Mode on, the V-Cache driver and service running.";
/// GAME.cpu1t on a processor without V-Cache on one of two CCDs (H1-09): the step that applies.
pub const CPU_SETTINGS_STEP: &str = "Lower the settings that load the game's main thread: view distance, crowd and \
     traffic density, simulation and physics detail.";
pub const GAME_BAR_CHECK: &str = "Check in Xbox Game Bar (Win+G, Settings) that \"Remember this is a game\" is \
     ticked while the game runs, so that its threads run on the cores with V-Cache.";
/// GAME.cpu1t: misplaced games whose listing is given as evidence.
pub const GAMES_LISTED_SHOWN: usize = 5;
/// GAME.vram: background holders of GPU memory named at most (H1-10).
pub const VRAM_HOLDERS_SHOWN: usize = 3;
/// GAME.disk: seconds of `stutter_disk` before the item fires on stutter alone (H1-23: one second is not a pattern)
/// [P].
pub const STUTTER_DISK_SECONDS: u64 = 60;
/// GAME: HDD dominant share during GAME [P].
pub const HDD_SHARE: f64 = 0.05;
/// VR: `encoder_bound` share [P].
pub const ENCODER_SHARE: f64 = 0.10;
/// VR: NET ON share with `air_link` [P].
pub const AIR_LINK_NET_SHARE: f64 = 0.05;
/// BUILD: Defender (`MsMpEng.exe`) share of BUILD CPU time (§6.2).
pub const DEFENDER_SHARE: f64 = 0.10;
/// BUILD: CPU_ALL dominant share for the compiler-cache advice [P].
pub const BUILD_CPU_SHARE: f64 = 0.50;
/// BUILD.cpu (247, AR-06): compilers whose repeated work a compiler cache saves, as session image names.
pub const COMPILERS: [&str; 10] = [
    "cc1.exe",
    "cc1plus.exe",
    "cl.exe",
    "clang++.exe",
    "clang-cl.exe",
    "clang.exe",
    "g++.exe",
    "gcc.exe",
    "nvcc.exe",
    "rustc.exe",
];
/// BUILD.cpu (247): compiler caches, as session image names.
pub const COMPILER_CACHES: [&str; 3] = ["buildcache.exe", "ccache.exe", "sccache.exe"];
/// BUILD.link: linkers, as image names.
pub const LINKERS: [&str; 5] = [
    "link.exe",
    "lld-link.exe",
    "rust-lld.exe",
    "ld.lld.exe",
    "mold.exe",
];
/// BUILD.link (249): linkers hold at least this share of the attributed single-thread time for the item to be the
/// link phase [P].
pub const LINK_ATTRIBUTED_SHARE: f64 = 0.5;
/// BUILD.link (272): Microsoft Defender's scanner holds at least this share of the attributed single-thread time for
/// the item to point at the Defender item's Dev Drive step [P].
pub const DEFENDER_THREAD_SHARE: f64 = 0.05;
/// BUILD.link (249): the title when linking is not shown to hold the single thread.
pub const SERIAL_STEPS_TITLE: &str = "Single-threaded build steps";
/// BUILD: seconds tagged `vm_at_cap` (§6 tag condition: ≥ 60 s).
pub const VM_AT_CAP_SECONDS: u64 = 60;
/// BUILD.vmcap (T4-09): the title when the virtual machine is not WSL's, or not identified.
pub const VM_HALF_RAM_TITLE: &str = "Virtual machine memory at half of the RAM";
/// AI: MEM_BW ON share [P].
pub const MEM_BW_SHARE: f64 = 0.20;
/// AI: MEM_BW share below which the model is taken to fit in VRAM [P].
pub const MEM_BW_FITS: f64 = 0.05;
/// AI: VRAM sizing margin (§6.2: 1.15 × peak).
pub const VRAM_MARGIN: f64 = 1.15;
/// AI.membw (T4-13): the runtimes' GPU layers settings, as their documentation names them (llama-server's `-ngl`
/// takes `all`; LM Studio's load settings name it GPU Offload; item 387: Ollama's `num_gpu` parameter by its name).
const GPU_LAYERS: &str = "the runtime's GPU layers setting (llama-server: -ngl all; Ollama: the num_gpu parameter; \
                          LM Studio: GPU Offload at its maximum)";
/// AI.membw (T4-01): the title when the model ran on the processor, without a discrete GPU.
pub const MODEL_ON_PROCESSOR_TITLE: &str = "Model runs on the processor from system memory";
/// AI token-rate limits (T4-04, T4-05, T4-16): "one token reads every weight once" holds for a dense model only.
const MOE_NOTE: &str =
    "A mixture-of-experts model reads only part of its weights per token and can run faster.";
/// AI purchases: the selection criterion, whatever the GPU vendor (H1-19: CUDA, ROCm and Vulkan each fit some
/// runtimes and some vendors).
pub const AI_GPU_CRITERION: &str = "choose one that the inference runtime you use supports";
/// AI: VRAM classes, GB (§6.2).
pub const VRAM_CLASSES_GB: [u64; 3] = [24, 32, 48];
/// The hold of the reliability report's §6 (2026-11-22, BC-3159): GAME.vram and RENDER.vram give no graphics card
/// purchase and no graphics memory size. The spill onset of their condition (the `spill` gate of the VRAM score,
/// `crate::score::SPILL_S`) has not been compared with a measurement of the graphics memory limiting on its own, so a
/// size drawn from it is not supported yet; GAME.vram's gaming classes (249, D-16: 12 to 32 GB) and RENDER.vram's
/// "more than the current card" rested on it. The free steps stay.
pub const VRAM_SIZE_HELD: &str = "No graphics card purchase or graphics memory size is given: the spill Perfy reads \
     has not been checked yet against a measurement showing that the graphics memory alone was the limit, and no size \
     is given until a measurement supports it.";
/// Cross-workload: MEM ON share of a workload's time (§6.2: ≥ 5 %).
pub const MEM_SHARE: f64 = 0.05;
/// The RAM need is this × the typical daily peak of memory use [P].
pub const MEM_MARGIN: f64 = 1.15;
/// Cross-workload: COMMIT ON share, and MEM below this share for "commit only" [P].
pub const COMMIT_SHARE: f64 = 0.05;
pub const MEM_OFF_SHARE: f64 = 0.01;
/// Cross-workload: `thermal_limit` share of CPU-bound (CPU_ALL ON) time (§6.2: ≥ 20 %).
pub const THERMAL_SHARE: f64 = 0.20;
/// Cross-workload: NVMe episodes tagged `nvme_thermal` (§6.2: ≥ 3).
pub const NVME_THERMAL_EPISODES: usize = 3;
/// Cross-workload: NET episodes tagged `wifi_degraded` (D7: ≥ 3).
pub const WIFI_DEGRADED_EPISODES: usize = 3;
/// Cross-workload: seconds a workload needs (without stress-tool seconds) before its share counts for the memory and
/// commit items (H1-05: as DEC-143's 10 minutes) [P].
pub const CROSS_MIN_SECONDS: u64 = 600;
/// Cross-workload episode items (NVMe heat, hard-disk write slowdown, weak Wi-Fi): days with episodes needed before
/// the item is normal advice; below, an early signal with confidence Low (H1-05) [P].
pub const EPISODE_DAYS: usize = 2;
/// Cross-workload: hard-disk write-slowdown episodes before the item fires (H1-20: one episode is not a pattern) [P].
pub const HDD_CLIFF_EPISODES: usize = 2;
/// AI: share of AI seconds with `wrong_gpu`, `vram_taken`, `kv_growth` or `cpu_split` for its item
/// (ai-inference.md §4.5) [P].
pub const AI_TAG_SHARE: f64 = 0.05;

/// The storage medium of a DISK resource (the classifier's disk class).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Media {
    Hdd,
    /// A solid-state drive that is not known to be NVMe.
    Ssd,
    /// 249 (AR-08): an NVMe drive (the inventory's class, or its NVMe health series).
    Nvme,
}

/// A resource as the advice names it: its kind and an identifier-free label (`GPU 1002:7550`,
/// `DISK WDC WD60EZAZ`, `NET Wi-Fi`); `media` for disks.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceRef {
    pub kind: ResourceKind,
    pub name: String,
    pub media: Option<Media>,
}

impl ResourceRef {
    pub fn new(kind: ResourceKind, name: &str) -> ResourceRef {
        ResourceRef {
            kind,
            name: name.to_owned(),
            media: None,
        }
    }

    pub fn disk(name: &str, media: Option<Media>) -> ResourceRef {
        ResourceRef {
            kind: ResourceKind::Disk,
            name: name.to_owned(),
            media,
        }
    }
}

/// One stored workload session (analytics.md §11.2), with identifier-free resource labels.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSummary {
    pub workload: Workload,
    pub start: Timestamp,
    pub end: Timestamp,
    pub seconds: u32,
    /// Seconds per dominant resource.
    pub limiters: Vec<(ResourceRef, u32)>,
    /// Highest S̃ per resource.
    pub peaks: Vec<(ResourceRef, f64)>,
    /// Mean S̃ per resource over its ON seconds, and those seconds (empty for sessions stored before the format
    /// freeze).
    pub means: Vec<(ResourceRef, f64, u32)>,
    /// Image names with their share of the session's CPU time.
    pub top: Vec<(String, f64)>,
    pub fps_p50: Option<f64>,
    pub fps_p1: Option<f64>,
    /// GAME: the image of the process the GAME label named in most of the session's seconds (GAME-TARGET, 274);
    /// `None` for sessions stored before it, sessions of Game Mode alone and the other workloads. Use
    /// [`SessionSummary::game_image`] to name the game.
    pub game: Option<String>,
    /// GAME (D-15): the frame rate of the session's CAPPED seconds; `None` for the other workloads and for sessions
    /// stored before it (not measured).
    pub fps_capped: Option<CappedFps>,
}

impl SessionSummary {
    /// GAME-TARGET (274): the game of a GAME session: the stored game; for a session stored without one, its busiest
    /// program by CPU time that the classifier's seed lists do not give to another workload
    /// ([`crate::workload::seeds_another_workload`]: compilers, linkers, inference runtimes and `python*`, browsers,
    /// virtual machines, Perfy's window); `None` when no program qualifies. Not sanitised. The busiest program alone
    /// named compilers and Python as games when a build ran beside a game (BC-2954).
    pub fn game_image(&self) -> Option<&str> {
        if let Some(game) = self.game.as_deref().filter(|g| !g.is_empty()) {
            return Some(game);
        }
        self.top
            .iter()
            .filter(|(image, share)| {
                share.is_finite()
                    && !image.is_empty()
                    && !crate::workload::seeds_another_workload(image)
            })
            .max_by(|x, y| x.1.total_cmp(&y.1).then_with(|| y.0.cmp(&x.0)))
            .map(|(image, _)| image.as_str())
    }
}

/// One stored limiter episode.
#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeSummary {
    pub resource: ResourceRef,
    pub start: Timestamp,
    pub end: Timestamp,
    pub sustained: bool,
    pub tags: Tags,
    pub workload: Option<Workload>,
    /// The images with 5 % or more of the resource over the episode and their share (0-1), highest first: private
    /// bytes for MEM and COMMIT, CPU time for CPU_ALL, the busiest thread for CPU_1T, I/O for DISK, GPU time and GPU
    /// memory for GPU and VRAM (analytics.md §10); empty without process data. The item's cause (DEC-206,
    /// [`super::cause`]).
    pub top: Vec<(String, f64)>,
}

/// The label rollup of one workload on one UTC day: seconds labelled with it and, among them, seconds per
/// state, per dominant resource, ON-seconds per resource and seconds per tag. The rollups store tags and
/// ON-seconds per bucket, not per workload: the collector shares a bucket's among its workloads in proportion
/// to their seconds (L1 buckets of 60 s).
#[derive(Debug, Clone, PartialEq)]
pub struct DayAggregate {
    pub workload: Workload,
    pub day: Date,
    pub seconds: u64,
    pub confidence_sum: f64,
    pub confidence_n: u64,
    pub states: Vec<(State, u64)>,
    pub dominant: Vec<(ResourceRef, u64)>,
    pub on: Vec<(ResourceRef, u64)>,
    pub tags: Vec<(Tag, u64)>,
    /// D-17: the seconds in which two conditions of an item held together, shared as the tags are; `None` for a day
    /// whose label rollup was stored before the rollups counted them (not measured, not zero).
    pub overlaps: Option<Overlaps>,
}

/// D-17: the overlaps of two item conditions that the label rollups count (`perfy_store::label_rollup::OVERLAPS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Overlaps {
    /// VR.airlink: `air_link` (the PC sent the VR stream over its own Wi-Fi) while a network interface was ON (busy
    /// near its capacity).
    pub air_link_net: u64,
    /// GAME.ecores: `ecore_misplaced` (the game's busy threads on the E-cores) while CPU_1T or CPU_ALL was dominant
    /// (the processor limited the frames).
    pub ecore_cpu: u64,
}

impl Overlaps {
    fn add(self, o: Overlaps) -> Overlaps {
        Overlaps {
            air_link_net: self.air_link_net.saturating_add(o.air_link_net),
            ecore_cpu: self.ecore_cpu.saturating_add(o.ecore_cpu),
        }
    }
}

/// The stress-tool and thermal seconds of one workload on one UTC day, from the per-second records and the process
/// rows of the hours whose label buckets hold MEM ON, COMMIT ON or `thermal_limit` seconds (H1-04, BC-990). The
/// cross rules X.memory, X.commit and X.cooling leave out the seconds in which a known stress or burn-in tool
/// (`crate::workload::is_stress_tool`) ran: Perfy's own stability-test advice must not lead to a purchase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossDay {
    pub workload: Workload,
    pub day: Date,
    /// Seconds with a stress tool in the process rows, and among them MEM ON, COMMIT ON, CPU_ALL ON and
    /// `thermal_limit` seconds.
    pub stress_seconds: u64,
    pub stress_mem_on: u64,
    pub stress_commit_on: u64,
    pub stress_cpu_on: u64,
    pub stress_thermal: u64,
    /// Item 463 (review 447, B2-03): the stress seconds with `clock_deficit`; the day's `clock_deficit` loses them
    /// as CPU_ALL ON loses the stress seconds, so that X.cooling without the temperature
    /// (`checks::cooling_unread`) compares a loss and a CPU-bound time that both leave the stress tool out.
    pub stress_deficit: u64,
    /// `thermal_limit` seconds read (stress seconds included), and among the seconds without a stress tool those
    /// that also had `clock_deficit`. N4-F01R-06: the rules read only `thermal_deficit` (X.cooling's lost clock speed
    /// of the hours read); `thermal_read` is a count of the scan, kept for its tests.
    pub thermal_read: u64,
    pub thermal_deficit: u64,
    /// N3A-F02 (BC-990): the stress seconds at each of X.power's limits, in the order of [`POWER_TAGS`]; X.power leaves
    /// them out of its counts as the CPU_ALL ON-seconds of those seconds leave its denominator.
    pub stress_power: [u64; 4],
    /// N3A-F01 (BC-1600): seconds read without a stress tool at one or more of X.power's limits ([`POWER_TAGS`]), each
    /// second once.
    pub power_read: u64,
    /// The same for the hours the scan did not read, from their minute buckets: per bucket the larger of its PL1 and
    /// PL2 seconds plus its PPT and inferred seconds, at most the bucket's length, a lower bound of their union (the
    /// PPT and inferred tags never hold in one second, nor with PL1 or PL2; PL1 and PL2 often do).
    pub power_unread: u64,
    /// N3A-F07 (BC-1600): the `thermal_limit` seconds with `clock_deficit` of the hours not read that a measured power
    /// or current limit ([`MEASURED_POWER_LIMITS`]) may explain: per minute bucket the smallest of its thermal-limit,
    /// clock-deficit and largest single-limit seconds (a second at several limits counts once, and only within the
    /// bucket's thermal seconds).
    pub thermal_power_unread: u64,
    /// N3A-F03 (BC-1610): read seconds without a stress tool at `probable_power_limit` whose package clock and
    /// temperature series were read (the plateau rule treats a missing temperature as below the limit), and among
    /// them those with a package temperature reading (`cpu.tctl` or `cpu.temp.package`) and its limit (N3V-F05: a
    /// stored `cpu.temp.limit` or `cpu.htc.limit`, or the CPU facts table's TjMax), as the rule needs both.
    pub probable_read: u64,
    pub probable_temp: u64,
    /// N4-DSR-F-01 (BC-2730): what the hours the collector did not read hold, which no stress-tool check covered.
    pub unchecked: Unchecked,
}

/// N4-DSR-F-01 (BC-2730): the seconds of one workload on one UTC day that no stress-tool check covered, from the
/// minute buckets of the hours the collector did not read (beyond its bound of hours, refused by the evaluation's
/// bound of process-row reads, or whose labels or process rows did not read), shared among a bucket's workloads as
/// the day aggregates share them. Their power-limit seconds are [`CrossDay::power_unread`]. A cross item whose verdict
/// these seconds could change does not conclude from them: a stress tool may have run in them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Unchecked {
    /// MEM ON and COMMIT ON seconds of those hours.
    pub mem_on: u64,
    pub commit_on: u64,
    /// N4-F01R-01 (BC-2730): the lost-clock seconds of those hours, per minute bucket the smaller of its
    /// `thermal_limit` and `clock_deficit` seconds (an upper bound of the seconds with both), shared as the day
    /// aggregates share their tags; X.cooling counts them as lost clock speed. The hours read count theirs from their
    /// labels ([`CrossDay::thermal_deficit`]); neither borrows the other's seconds (N4-F01-02: not the day's share
    /// less the label count; N4-F01R-01: not up to the day's `clock_deficit`, which holds the read hours' seconds).
    pub lost_clock: u64,
    /// The hours of the day (bit h: the hour from h:00 UTC) with MEM ON, COMMIT ON, lost-clock ([`Unchecked::
    /// lost_clock`]) and power-limit seconds ([`POWER_TAGS`]), for the items to name.
    pub mem_hours: u32,
    pub commit_hours: u32,
    pub thermal_hours: u32,
    pub power_hours: u32,
}

/// Peaks of a window, one per UTC day or per session: their count, the highest with its time, and the
/// second-highest, the typical peak a purchase is sized from (H1-01 to H1-03, BC-950): a one-off day or session (a
/// model tried once, a stress test) does not set the size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peaks {
    pub n: u32,
    pub highest: u64,
    pub highest_at: Timestamp,
    pub second: Option<u64>,
}

impl Peaks {
    /// The peaks of `(time, value)`; `None` when empty.
    pub fn of(values: &[(Timestamp, u64)]) -> Option<Peaks> {
        let mut v: Vec<(Timestamp, u64)> = values.to_vec();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let (highest_at, highest) = *v.first()?;
        Some(Peaks {
            n: u32::try_from(v.len()).unwrap_or(u32::MAX),
            highest,
            highest_at,
            second: v.get(1).map(|p| p.1),
        })
    }

    /// The second-highest peak, the highest when there is one only.
    pub fn typical(&self) -> u64 {
        self.second.unwrap_or(self.highest)
    }
}

/// What the telemetry rules read, over the window `[from, to)`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkloadTelemetry {
    pub from: Timestamp,
    pub to: Timestamp,
    pub days: Vec<DayAggregate>,
    pub sessions: Vec<SessionSummary>,
    pub episodes: Vec<EpisodeSummary>,
    /// Median headroom H over the CAPPED seconds of a workload (`label.headroom`; raw data, 30 days).
    pub headroom: Vec<(Workload, f64)>,
    /// The same median per UTC day, oldest first, for the headroom trend (D25, DEC-135).
    pub headroom_days: Vec<HeadroomDay>,
    /// Highest dedicated VRAM use of the discrete GPU during AI sessions (adapter level).
    pub ai_vram_peak_bytes: Option<u64>,
    /// The same per AI session (H1-03), for the adapter-level fallback of AI.vram.
    pub ai_vram_sessions: Option<Peaks>,
    /// The AI model's GPU memory from the per-process series (AI.1), when stored.
    pub ai_placement: Option<AiPlacement>,
    /// Classifier versions seen in the window.
    pub versions: Vec<u32>,
    /// Stress-tool and thermal seconds per day and workload (H1-04), with what the hours not read hold
    /// ([`CrossDay::unchecked`]); a day without a row holds none of the seconds the collector scans for.
    pub cross_days: Vec<CrossDay>,
    /// The stress tools seen in those seconds (image names, at most [`MAX_STRESS_TOOLS`]).
    pub stress_tools: Vec<String>,
    /// Per UTC day, the highest minute of memory use (the larger of commit and in-use memory) without the minutes in
    /// which a stress tool ran (H1-01): X.memory sizes the RAM kit from it.
    pub memory_need: Option<Peaks>,
    /// Items 611 and 559 (BC-3494, BC-820): the UTC days, oldest first, that H1-01 left out of
    /// [`WorkloadTelemetry::memory_need`] because their memory data could not be read, when they decide it: the need
    /// is sized from the other days (and may be too low), or not sized because every day that could give a peak was
    /// left out. Empty when no day was left out or the need was not sized for another reason (a peak minute not
    /// checked for a stress tool, which its own Inputs line names). X.memory states them in its own item, since the
    /// reply's cap of Inputs lines may cut the line that names them. BOUND: at most one per day of the window.
    pub memory_need_days_left_out: Vec<Date>,
    /// Item 611 (review 611-robustness-1, BC-820): the minutes that H1-01's walk down each day's minutes skipped,
    /// above the day's peak or on a day that gave none, because their process rows did not read (whether a stress tool
    /// ran then is not known), when [`WorkloadTelemetry::memory_need`] is sized: the typical daily peak may then be too
    /// low. 0 otherwise. X.memory states them in its own item, as it does the days left out.
    pub memory_need_minutes_unread: u64,
    /// Per game (the game of its GAME sessions, [`SessionSummary::game_image`]), the session peaks of its own GPU memory, local +
    /// non-local (H1-02): GAME.vram sizes the GPU class from it.
    pub game_vram: Vec<GameVram>,
    /// H1-10: the other programs that held at least 2 GiB of GPU memory during the GAME seconds read for
    /// [`WorkloadTelemetry::game_vram`], highest first; `None` when the per-process series were not read.
    pub game_vram_holders: Option<Vec<VramHolder>>,
    /// The measured clocks of the `thermal_limit` seconds with `clock_deficit` (COOLING-REF, DEC-152), read with the
    /// cross scan; `None` when none of those seconds had a clock and an episode reference.
    pub cooling: Option<CoolingClocks>,
    /// 247 (AR-05): whether the graphics driver's board power limit (`gpu.power.limit`) has a sample in the window:
    /// without it the GPU `power` tag rests on the card model's typical limit (#79), so GAME.gpupower and
    /// VR.gpupower are at most Medium. `None`: not checked.
    pub gpu_power_limit_read: Option<bool>,
    /// 249 (AR-08): per NVMe drive (its model), the highest composite temperature (`disk.temp`, °C) in its
    /// `nvme_thermal` episodes; empty when not read.
    pub nvme_temp_peaks: Vec<(String, f64)>,
    /// Item 454: per NVMe `nvme_thermal` episode read (its start and its drive's model), the seconds its drive's
    /// thermal-management counters counted in it (`disk.throttle.time`); an episode not read is not listed.
    pub nvme_throttle: Vec<(Timestamp, String, u64)>,
    /// Item 408: what the collector read of the GAME seconds besides the labels and summaries: the refresh rate Windows
    /// ran the display at per session (RD-08), the power source of the CAPPED, `ecore_misplaced` and GPU power-limit
    /// seconds (G-08) and the headroom of each game (BC-3155). Default: not read.
    pub game_seconds: GameSeconds,
    /// Item 411 (G-04): whether a reading of the processor's temperature against its limit (`cpu.tctl`,
    /// `cpu.temp.package` or `cpu.throttle`, what the `thermal_limit` tag reads) has a sample in the window: without
    /// one X.cooling cannot tell a temperature limit from another cause of a clock loss. `None`: not checked.
    pub cpu_temperature_read: Option<bool>,
}

/// The clocks of the `thermal_limit` seconds that also had `clock_deficit`, without the stress-tool seconds
/// (COOLING-REF, DEC-152): medians over the seconds whose package actual frequency and episode reference (the median
/// of the first 10 s of the same CPU_ALL episode, rebuilt from the stored labels as the classifier computes it) were
/// read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoolingClocks {
    pub seconds: u64,
    /// Median package actual frequency at the limit, MHz.
    pub clock_mhz: f64,
    /// Median episode reference, MHz.
    pub reference_mhz: f64,
    /// Median package temperature (Tctl, or Intel's package temperature), °C; `None` without one.
    pub temp_c: Option<f64>,
    /// The learned cool-start clock (DEC-152), when enough cool starts were read; the counted seconds are those
    /// below 0.9 × max(their episode reference, this clock).
    pub learned: Option<LearnedClock>,
}

/// X.cooling's learned cool-start clock (DEC-152): the 90th percentile of the first-10-s median clocks of the CPU_ALL
/// episodes that started at least 15 °C below the temperature limit, over the last 30 days or since the last CPU or
/// BIOS change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LearnedClock {
    pub mhz: f64,
    /// Cool starts it was learned from (at least 5).
    pub starts: u32,
    /// Days of data the window covers.
    pub days: u32,
}

/// A program other than the game that held GPU memory while the user played (H1-10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VramHolder {
    pub image: String,
    /// Its highest local + non-local GPU memory in one second.
    pub peak_bytes: u64,
    /// GAME sessions in which it held at least 2 GiB.
    pub sessions: u32,
}

/// The GPU memory of one game over its GAME sessions: the session peaks of its main process's local + non-local
/// memory (`gpu.proc.*`, AI.1), which a spill does not cap at the installed VRAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameVram {
    pub image: String,
    pub peaks: Peaks,
}

/// Stress tools named at most.
pub const MAX_STRESS_TOOLS: usize = 4;

/// The median headroom H over one UTC day's CAPPED seconds of a workload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeadroomDay {
    pub workload: Workload,
    pub day: Date,
    pub median: f64,
    /// CAPPED seconds of the day with a headroom value.
    pub seconds: u64,
}

/// The AI model's GPU memory during the AI sessions: the process holding the most GPU memory on the discrete
/// GPU (`gpu.proc.first.*`; ai-inference.md §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiPlacement {
    /// Highest local + non-local memory: the model with its KV cache.
    pub peak_bytes: u64,
    /// The same per AI session (H1-03): AI.vram sizes from the second-highest session; `None`: not read.
    pub sessions: Option<Peaks>,
    /// Median local and non-local memory over the AI seconds tagged `offload` (the ceiling's VRAM and
    /// system-memory parts); `None` without such seconds.
    pub offload: Option<(u64, u64)>,
}

impl WorkloadTelemetry {
    /// No data over `[from, to)`.
    pub fn empty(from: Timestamp, to: Timestamp) -> WorkloadTelemetry {
        WorkloadTelemetry {
            from,
            to,
            days: Vec::new(),
            sessions: Vec::new(),
            episodes: Vec::new(),
            headroom: Vec::new(),
            headroom_days: Vec::new(),
            ai_vram_peak_bytes: None,
            ai_vram_sessions: None,
            ai_placement: None,
            versions: Vec::new(),
            cross_days: Vec::new(),
            stress_tools: Vec::new(),
            memory_need: None,
            memory_need_days_left_out: Vec::new(),
            memory_need_minutes_unread: 0,
            game_vram: Vec::new(),
            game_vram_holders: None,
            cooling: None,
            gpu_power_limit_read: None,
            nvme_temp_peaks: Vec::new(),
            nvme_throttle: Vec::new(),
            game_seconds: GameSeconds::default(),
            cpu_temperature_read: None,
        }
    }
}

/// A clock in MHz as GHz with one decimal: "4.9 GHz".
fn ghz(mhz: f64) -> String {
    format!("{:.1} GHz", mhz / 1000.0)
}

/// Everything one evaluation reads.
#[derive(Debug, Clone, Copy)]
pub struct WorkloadInputs<'a> {
    pub now: Timestamp,
    pub telemetry: &'a WorkloadTelemetry,
    /// The day-0 advice (its D2, D4, D5 and D7 items decide whether free fixes are done).
    pub day0: Option<&'a Advice>,
    pub inventory: Option<&'a Snapshot>,
    pub facts: &'a PlatformFacts,
    /// What the collector read besides the label summaries (VRAM peaks per main or AI process); `None`: nothing.
    pub history: Option<&'a super::workload_history::StoredHistory>,
    /// The Intel power limits the broker read (`CpuTelemetry::power_limits`, as D14 reads them); `None`: not read.
    /// X.power names a higher limit only below Intel's figure for the model (N3A-F08).
    pub power_limits: Option<&'a super::inputs::PowerLimitSummary>,
}

/// The evidence minimum of a workload (§6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Minimum {
    pub sessions: usize,
    pub hours: u64,
    /// `true`: both are needed; `false`: either is enough.
    pub both: bool,
    /// UTC days the sessions must span at least (248, DEC-205).
    pub days: usize,
}

impl Minimum {
    /// The minimum of a workload with workload-specific rules.
    pub fn of(w: Workload) -> Option<Minimum> {
        // 248 (DEC-205, AR-04): GAME's minimum needs 2 days, so that one evening of 3 sessions cannot meet it.
        let (sessions, hours, both, days) = match w {
            Workload::Game => (3, 3, true, 2),
            Workload::Build => (10, 2, false, 1),
            Workload::Ai => (3, 1, true, 1),
            Workload::Vr => (2, 1, true, 1),
            Workload::Render => (3, 2, false, 1),
            Workload::Vm | Workload::Media | Workload::Other => return None,
        };
        Some(Minimum {
            sessions,
            hours,
            both,
            days,
        })
    }

    /// Whether `sessions` sessions of `seconds` in all, on `days` UTC days, meet the minimum.
    pub fn met(self, sessions: usize, seconds: u64, days: usize) -> bool {
        let s = sessions >= self.sessions;
        let h = seconds >= self.hours.saturating_mul(HOUR);
        (if self.both { s && h } else { s || h }) && days >= self.days
    }

    /// The sessions and hours of the minimum ("≥ 3 sessions and ≥ 3 h"), as services before 249 sent it (the window
    /// still reads this form); [`Minimum::full_text`] adds the days and is what the wire carries since 249.
    pub fn text(self, w: Workload) -> String {
        let unit = match w {
            Workload::Build => "builds",
            Workload::Render => "renders",
            _ => "sessions",
        };
        format!(
            "≥ {} {unit} {} ≥ {} h",
            self.sessions,
            if self.both { "and" } else { "or" },
            self.hours
        )
    }

    /// 248: [`Minimum::text`] with the days the sessions must span when more than one ("≥ 3 sessions and ≥ 3 h on ≥ 2
    /// days").
    pub fn full_text(self, w: Workload) -> String {
        if self.days > 1 {
            format!("{} on ≥ {} days", self.text(w), self.days)
        } else {
            self.text(w)
        }
    }
}

/// Whether an item rests on enough evidence for normal advice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Advised,
    /// The evidence is present and nothing needs doing (GAME.cpu1t when the V-Cache driver placed the game).
    Ok,
    /// Before the workload's minimum: free fixes only, confidence Low.
    EarlySignal,
    /// 247: an input the rule needs to conclude was not measured (GAME.display without the GPU's idle share).
    InsufficientEvidence,
}

/// The state of an item's purchase part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PurchaseStatus {
    /// Queued behind day-0 items that are still advised (their codes, for example `D2`).
    Queued { behind: Vec<String> },
    /// The free fixes are settings Perfy cannot observe: buy only if the limit remains after them.
    AfterFreeFixes,
    /// The item has no free fix: the purchase is the advice.
    Advised,
}

/// A purchase at category and specification level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Purchase {
    pub text: String,
    pub cost: Cost,
    pub status: PurchaseStatus,
}

/// The telemetry rules (stable identifiers; `GAME.display` and so on).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleKey {
    GameDisplay,
    GameVsync,
    GameVram,
    GameGpu,
    GameCpu1t,
    GameDisk,
    VrEncoder,
    VrGpu,
    VrAirLink,
    BuildDefender,
    BuildLink,
    BuildCpu,
    BuildVmCap,
    AiMemBw,
    AiVram,
    AiBandwidth,
    AiWrongGpu,
    AiVramTaken,
    AiKvGrowth,
    AiCpuSplit,
    CrossMemory,
    CrossCommit,
    CrossCooling,
    CrossNvme,
    CrossHdd,
    CrossNetwork,
    GameEcores,
    CrossPower,
    CrossVrm,
    GameGpuPower,
    VrGpuPower,
    RenderCpu,
    RenderGpu,
    RenderVram,
    /// Item 411 (G-05): the graphics card at its temperature limit, slowed by overheating, or with a stopped fan.
    CrossGpuCooling,
    /// Item 411 (G-12): the graphics card's PCIe link below what the card and the system allow, under load.
    CrossPcie,
}

impl RuleKey {
    pub fn id(self) -> &'static str {
        match self {
            RuleKey::GameDisplay => "GAME.display",
            RuleKey::GameVsync => "GAME.vsync",
            RuleKey::GameVram => "GAME.vram",
            RuleKey::GameGpu => "GAME.gpu",
            RuleKey::GameCpu1t => "GAME.cpu1t",
            RuleKey::GameDisk => "GAME.disk",
            RuleKey::VrEncoder => "VR.encoder",
            RuleKey::VrGpu => "VR.gpu",
            RuleKey::VrAirLink => "VR.airlink",
            RuleKey::BuildDefender => "BUILD.defender",
            RuleKey::BuildLink => "BUILD.link",
            RuleKey::BuildCpu => "BUILD.cpu",
            RuleKey::BuildVmCap => "BUILD.vmcap",
            RuleKey::AiMemBw => "AI.membw",
            RuleKey::AiVram => "AI.vram",
            RuleKey::AiBandwidth => "AI.bandwidth",
            RuleKey::AiWrongGpu => "AI.wronggpu",
            RuleKey::AiVramTaken => "AI.vramtaken",
            RuleKey::AiKvGrowth => "AI.kvgrowth",
            RuleKey::AiCpuSplit => "AI.cpusplit",
            RuleKey::CrossMemory => "X.memory",
            RuleKey::CrossCommit => "X.commit",
            RuleKey::CrossCooling => "X.cooling",
            RuleKey::CrossNvme => "X.nvme",
            RuleKey::CrossHdd => "X.hdd",
            RuleKey::CrossNetwork => "X.network",
            RuleKey::GameEcores => "GAME.ecores",
            RuleKey::CrossPower => "X.power",
            RuleKey::CrossVrm => "X.vrm",
            RuleKey::GameGpuPower => "GAME.gpupower",
            RuleKey::VrGpuPower => "VR.gpupower",
            RuleKey::RenderCpu => "RENDER.cpu",
            RuleKey::RenderGpu => "RENDER.gpu",
            RuleKey::RenderVram => "RENDER.vram",
            RuleKey::CrossGpuCooling => "X.gpucooling",
            RuleKey::CrossPcie => "X.pcie",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            RuleKey::GameDisplay => "Frame rate is capped",
            RuleKey::GameVsync => "Frame rate drops in steps with vsync",
            RuleKey::GameVram => "VRAM spill",
            RuleKey::GameGpu => "GPU-bound",
            RuleKey::GameCpu1t => "Main thread limits the game",
            RuleKey::GameDisk => "Game data on a hard disk",
            RuleKey::VrEncoder => "VR streaming encoder-bound",
            RuleKey::VrGpu => "GPU-bound in VR",
            RuleKey::VrAirLink => "Wireless VR streaming over a constrained network",
            RuleKey::BuildDefender => "Defender scanning during builds",
            RuleKey::BuildLink => "Single-threaded link phase",
            RuleKey::BuildCpu => "All-core CPU-bound builds",
            RuleKey::BuildVmCap => "WSL memory cap reached",
            RuleKey::AiMemBw => "Part of the model runs from system memory",
            RuleKey::AiVram => "Model larger than VRAM",
            RuleKey::AiBandwidth => "Model fits in VRAM: VRAM bandwidth-bound",
            RuleKey::AiWrongGpu => "Model on the integrated GPU",
            RuleKey::AiVramTaken => "Other programs hold the VRAM the model needs",
            RuleKey::AiKvGrowth => "Model memory grows out of VRAM",
            RuleKey::AiCpuSplit => "CPU threads while part of the model is in system memory",
            RuleKey::CrossMemory => "Physical memory pressure",
            RuleKey::CrossCommit => "Commit limit nearly reached while RAM was free",
            RuleKey::CrossCooling => "CPU thermal limit",
            RuleKey::CrossNvme => "NVMe thermal throttling",
            RuleKey::CrossHdd => "Hard disk write slowdown",
            RuleKey::CrossNetwork => "Weak Wi-Fi link",
            RuleKey::GameEcores => "Game threads ran on the E-cores",
            RuleKey::CrossPower => "Power limit sets the all-core clock",
            RuleKey::CrossVrm => "The board slowed the processor",
            RuleKey::GameGpuPower | RuleKey::VrGpuPower => "Board power limit sets the GPU clock",
            RuleKey::RenderCpu => "All-core CPU-bound renders",
            RuleKey::RenderGpu => "GPU-bound renders",
            RuleKey::RenderVram => "VRAM spill during renders",
            RuleKey::CrossGpuCooling => "Graphics card at its temperature limit",
            RuleKey::CrossPcie => "Graphics card link below its capability",
        }
    }
}

/// One telemetry advice item.
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryItem {
    pub rule: RuleKey,
    pub workload: Option<Workload>,
    pub phase: Phase,
    /// Time share of the item's condition in the workload's seconds (cross-workload: the highest share).
    pub share: f64,
    pub score: f64,
    pub confidence: ConfidenceClass,
    pub summary: String,
    pub evidence: Vec<Evidence>,
    pub missing: Vec<String>,
    /// Free fixes, in order.
    pub actions: Vec<String>,
    pub purchase: Option<Purchase>,
    pub ceiling: Option<String>,
    /// Platform facts used, with their provenance and as-of dates.
    pub sources: Vec<String>,
    /// Day-0 items or telemetry rules that come first.
    pub after: Vec<String>,
    pub notes: Vec<String>,
    /// 249: the card's title when the finding differs from the rule's name (BUILD.link without linking shown:
    /// "Single-threaded build steps"); `None`: [`RuleKey::title`].
    pub title: Option<&'static str>,
}

impl TelemetryItem {
    /// The item's title for a card: its own when set, else the rule's.
    pub fn title(&self) -> &'static str {
        self.title.unwrap_or_else(|| self.rule.title())
    }

    /// Whether the item is advised and gives nothing to do ([`settle_steps`] shows it as information).
    pub fn advised_without_step(&self) -> bool {
        self.phase == Phase::Advised
            && self.actions.is_empty()
            && self.purchase.is_none()
            && self.after.is_empty()
    }

    fn new(
        rule: RuleKey,
        workload: Option<Workload>,
        share: f64,
        summary: String,
    ) -> TelemetryItem {
        TelemetryItem {
            rule,
            workload,
            phase: Phase::Advised,
            share,
            score: 0.0,
            confidence: ConfidenceClass::Low,
            summary,
            evidence: Vec::new(),
            missing: Vec::new(),
            actions: Vec::new(),
            purchase: None,
            ceiling: None,
            sources: Vec::new(),
            after: Vec::new(),
            notes: Vec::new(),
            title: None,
        }
    }

    /// The cost class of the item: free when it has free fixes, else its purchase's; `None` for an early
    /// signal that has neither (its purchase waits for the evidence minimum).
    pub fn cost(&self) -> Option<Cost> {
        if self.actions.is_empty() {
            self.purchase.as_ref().map(|p| p.cost)
        } else {
            Some(Cost::Free)
        }
    }

    /// The ranking key of the cost: free first, items without a cost last.
    pub fn cost_rank(&self) -> u8 {
        self.cost().map_or(u8::MAX, |c| c as u8)
    }
}

/// The advice of one workload.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkloadSection {
    pub workload: Workload,
    pub sessions: usize,
    pub seconds: u64,
    /// The days the workload's sessions ran on (LE-27); without a stored session, the days with seconds of the
    /// workload.
    pub days: usize,
    pub confidence: Option<f64>,
    /// `None`: no workload-specific rules (MEDIA, VM, OTHER).
    pub minimum: Option<Minimum>,
    pub minimum_met: bool,
    /// Shares of the workload's seconds per state (LIMITED, UNCONSTRAINED, CAPPED).
    pub states: Vec<(State, f64)>,
    /// Shares of the workload's seconds per dominant resource, highest first.
    pub limiters: Vec<(ResourceRef, f64)>,
    /// GAME: median of the sessions' fps p50 and lowest fps p1.
    pub fps: Option<(f64, f64)>,
    pub items: Vec<TelemetryItem>,
}

/// The telemetry advice: one section per workload with data, then the cross-workload items.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkloadAdvice {
    pub as_of: Date,
    pub from: Timestamp,
    pub to: Timestamp,
    pub versions: Vec<u32>,
    pub sections: Vec<WorkloadSection>,
    pub cross: Vec<TelemetryItem>,
}

/// `1 / ((1 − x) + x / k)`: the Amdahl ceiling for a component limiting a share x of the time, made k times
/// faster (§6.3).
pub fn amdahl(x: f64, k: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let d = (1.0 - x) + x / k.max(1e-9);
    if d > 0.0 { 1.0 / d } else { f64::INFINITY }
}

fn hours(seconds: u64) -> String {
    format!("{:.1} h", seconds as f64 / HOUR as f64)
}

/// Aggregates of one workload over the window.
#[derive(Debug, Clone, Default)]
struct Agg {
    seconds: u64,
    confidence_sum: f64,
    confidence_n: u64,
    states: Vec<(State, u64)>,
    dominant: Vec<(ResourceRef, u64)>,
    on: Vec<(ResourceRef, u64)>,
    tags: Vec<(Tag, u64)>,
    /// The days with seconds of the workload; after `Agg::on_session_days`, the days its sessions ran on (the
    /// "over N days" of the shares).
    days: BTreeSet<Date>,
    /// D-17: the overlaps of the window's days; `None` when a day's label rollup did not count them.
    overlaps: Option<Overlaps>,
}

fn add<K: PartialEq + Clone>(list: &mut Vec<(K, u64)>, key: &K, n: u64) {
    match list.iter_mut().find(|(k, _)| k == key) {
        Some((_, v)) => *v = v.saturating_add(n),
        None => list.push((key.clone(), n)),
    }
}

impl Agg {
    /// LE-27 (BC-2641): the days the workload's sessions ran on replace the labelled days, so that a share's "over N
    /// days" names the same days as the data period and the section next to the session count (BC-322); stray
    /// labelled seconds of a day without a session do not add a day. Without a stored session the labelled days stay.
    fn on_session_days(mut self, sessions: &[&SessionSummary]) -> Agg {
        if !sessions.is_empty() {
            self.days = super::workload_history::session_days(sessions);
        }
        self
    }

    /// [`Agg::on_session_days`] for an aggregate of the days without the stress-tool seconds (the cross items, H1-04):
    /// only the session days on which the workload has seconds left, so a day whose sessions ran a stress tool only
    /// adds no day to time that leaves it out (N4-ANL-04, BC-2641). When no session day has seconds left (every
    /// session ran a stress tool only, or the sessions lie on other days than the seconds left), the days with seconds
    /// left stay, as without a stored session, so that the time left is never "over 0 days" (N4-DSR-D-04).
    fn on_clean_session_days(self, sessions: &[&SessionSummary]) -> Agg {
        let with_seconds = self.days.clone();
        let mut a = self.on_session_days(sessions);
        a.days.retain(|d| with_seconds.contains(d));
        if a.days.is_empty() {
            a.days = with_seconds;
        }
        a
    }

    fn of(days: &[DayAggregate], w: Workload) -> Agg {
        let mut a = Agg {
            overlaps: Some(Overlaps::default()),
            ..Agg::default()
        };
        for d in days.iter().filter(|d| d.workload == w) {
            // D-17: measured only when every day of the window counted them.
            a.overlaps = a.overlaps.zip(d.overlaps).map(|(x, y)| x.add(y));
            a.seconds = a.seconds.saturating_add(d.seconds);
            a.confidence_sum += d.confidence_sum;
            a.confidence_n = a.confidence_n.saturating_add(d.confidence_n);
            for (s, n) in &d.states {
                add(&mut a.states, s, *n);
            }
            for (r, n) in &d.dominant {
                add(&mut a.dominant, r, *n);
            }
            for (r, n) in &d.on {
                add(&mut a.on, r, *n);
            }
            for (t, n) in &d.tags {
                add(&mut a.tags, t, *n);
            }
            if d.seconds > 0 {
                a.days.insert(d.day);
            }
        }
        a
    }

    fn share(&self, n: u64) -> f64 {
        if self.seconds == 0 {
            0.0
        } else {
            (n as f64 / self.seconds as f64).clamp(0.0, 1.0)
        }
    }

    fn state_seconds(&self, s: State) -> u64 {
        self.states
            .iter()
            .filter(|(k, _)| *k == s)
            .map(|(_, n)| *n)
            .sum()
    }

    fn dominant_seconds(&self, f: impl Fn(&ResourceRef) -> bool) -> u64 {
        self.dominant
            .iter()
            .filter(|(r, _)| f(r))
            .fold(0u64, |a, (_, n)| a.saturating_add(*n))
    }

    fn on_seconds(&self, f: impl Fn(&ResourceRef) -> bool) -> u64 {
        self.on
            .iter()
            .filter(|(r, _)| f(r))
            .fold(0u64, |a, (_, n)| a.saturating_add(*n))
    }

    /// The ON-seconds of the busiest resource that `f` selects: a lower bound of the seconds in which any of them was
    /// ON, for the kinds with several entities (two GPUs' VRAM ON in one second count once; N3A-F01, BC-1600). The
    /// sum of [`Agg::on_seconds`] serves the kinds with one resource (CPU_ALL, MEM, COMMIT, MEM_BW).
    fn on_max(&self, f: impl Fn(&ResourceRef) -> bool) -> u64 {
        self.on
            .iter()
            .filter(|(r, _)| f(r))
            .map(|(_, n)| *n)
            .max()
            .unwrap_or(0)
    }

    fn tag_seconds(&self, t: Tag) -> u64 {
        self.tags
            .iter()
            .filter(|(k, _)| *k == t)
            .fold(0u64, |a, (_, n)| a.saturating_add(*n))
    }

    fn confidence(&self) -> Option<f64> {
        (self.confidence_n > 0).then(|| self.confidence_sum / self.confidence_n as f64)
    }
}

fn kind(k: ResourceKind) -> impl Fn(&ResourceRef) -> bool {
    move |r| r.kind == k
}

fn hdd(r: &ResourceRef) -> bool {
    r.kind == ResourceKind::Disk && r.media == Some(Media::Hdd)
}

/// 249 (AR-08): an NVMe drive, the device X.nvme's episodes must be of.
fn is_nvme(r: &ResourceRef) -> bool {
    r.kind == ResourceKind::Disk && r.media == Some(Media::Nvme)
}

/// An episode X.nvme counts: an NVMe drive's, tagged `nvme_thermal` (249: the tag set is per second, not per device,
/// so an HDD episode in the same second carries the tag too).
fn nvme_throttled(e: &EpisodeSummary) -> bool {
    is_nvme(&e.resource) && e.tags.contains(Tag::NvmeThermal)
}

/// An episode X.hdd counts: a hard disk's, tagged `smr_cliff` (249: an NVMe episode in a second another disk tagged is
/// not this one).
fn hdd_slowed(e: &EpisodeSummary) -> bool {
    hdd(&e.resource) && e.tags.contains(Tag::SmrCliff)
}

/// The UTC days whose seconds, summed over the day's rows, reached [`RECURRENCE_SECONDS`]. DEC-213 (278, BC-2956): a
/// cross item's day is the PC's day, so 6 min of compiling and 6 min of gaming make a day with 12 min; before, each
/// workload's row had to reach the minimum alone.
fn days_reaching(rows: impl IntoIterator<Item = (Date, u64)>) -> usize {
    dates_reaching(rows).len()
}

/// The UTC days of [`days_reaching`], in date order.
fn dates_reaching(rows: impl IntoIterator<Item = (Date, u64)>) -> Vec<Date> {
    let mut per_day: std::collections::BTreeMap<Date, u64> = std::collections::BTreeMap::new();
    for (day, n) in rows {
        let e = per_day.entry(day).or_default();
        *e = e.saturating_add(n);
    }
    per_day
        .into_iter()
        .filter(|(_, n)| *n >= RECURRENCE_SECONDS)
        .map(|(day, _)| day)
        .collect()
}

/// Days on which `f(row)`, summed over the day's rows, reached [`RECURRENCE_SECONDS`] ([`days_reaching`]).
fn recurrence(days: &[DayAggregate], f: impl Fn(&DayAggregate) -> u64) -> usize {
    days_reaching(days.iter().map(|d| (d.day, f(d))))
}

/// D-11 (T4-35): of `days` (the days of a cross item's recurrence, in date order), the day on which the item first met
/// its recurrence (its [`RECURRENCE_DAYS`]-th day) and how many of them came after it; `None` below its recurrence.
/// From the days read alone: no stored state, so a day older than the window no longer counts.
fn after_first_met(days: &[Date]) -> Option<(Date, usize)> {
    let first = *days.get(RECURRENCE_DAYS.checked_sub(1)?)?;
    Some((first, days.len().saturating_sub(RECURRENCE_DAYS)))
}

/// [`recurrence`] of the day aggregates with what of each no stress-tool check covered (in the order of `days`).
fn recurrence_with(
    days: &[DayAggregate],
    unchecked: &[UncheckedDay],
    f: impl Fn(&DayAggregate, &UncheckedDay) -> u64,
) -> usize {
    days_reaching(days.iter().zip(unchecked).map(|(d, u)| (d.day, f(d, u))))
}

/// DEC-213 (278, BC-2956): whether an episode's workload label is one of the workloads whose seconds a cross item's
/// finding counts, so that its cause and when lines cover the same seconds as the finding; an episode without a label
/// (seconds no workload holds) is none of them.
fn of_workloads(aggs: &[(Workload, Agg)], w: Option<Workload>) -> bool {
    w.is_some_and(|w| aggs.iter().any(|(x, _)| *x == w))
}

/// DEC-213 (278): the use that X.memory and X.commit count: every workload's labelled seconds without the stress-tool
/// seconds (H1-04), whatever its length; the days with seconds left are the labelled days, as the whole use of the
/// data period (`workload_history::annotate_cross`) counts them.
struct WholeUse {
    /// Every workload with seconds left, in the order of the sections.
    workloads: Vec<(Workload, Agg)>,
    seconds: u64,
    days: BTreeSet<Date>,
}

impl WholeUse {
    fn of(days: &[DayAggregate], aggs: &[(Workload, Agg)]) -> WholeUse {
        let workloads: Vec<(Workload, Agg)> = aggs
            .iter()
            .map(|(w, _)| (*w, Agg::of(days, *w)))
            .filter(|(_, a)| a.seconds > 0)
            .collect();
        let seconds = workloads
            .iter()
            .fold(0u64, |s, (_, a)| s.saturating_add(a.seconds));
        let days = workloads
            .iter()
            .flat_map(|(_, a)| a.days.iter().copied())
            .collect();
        WholeUse {
            workloads,
            seconds,
            days,
        }
    }

    /// ON-seconds of `k` over the whole use.
    fn on(&self, k: ResourceKind) -> u64 {
        self.workloads
            .iter()
            .fold(0u64, |s, (_, a)| s.saturating_add(a.on_seconds(kind(k))))
    }

    /// `n` seconds as a share (0-1) of `of` seconds: 0 without seconds.
    fn share_of(n: u64, of: u64) -> f64 {
        if of == 0 {
            0.0
        } else {
            (n as f64 / of as f64).clamp(0.0, 1.0)
        }
    }

    /// "128 h of use over 20 days".
    fn text(&self) -> String {
        words::use_of(self.seconds, self.days.len())
    }

    /// " from 2026-10-04 to 2026-11-03", " on 2026-10-19", or nothing without a day.
    fn range(&self) -> String {
        match (self.days.first(), self.days.last()) {
            (Some(first), Some(last)) if first == last => format!(" on {first}"),
            (Some(first), Some(last)) => format!(" from {first} to {last}"),
            _ => String::new(),
        }
    }
}

/// DEC-213 (278): whether the ON-seconds of `k` reach `threshold` of the whole use, or of the time of one workload of
/// `clean` (each with [`CROSS_MIN_SECONDS`] or more, H1-05): the thresholds keep their meaning (§6.2: a share of a
/// workload's time), so a condition confined to one workload is not hidden by long hours of other use, while the item
/// states the whole use and the recurrence over the PC's days decides advice (DEC-205). N4-DSR-F-01: `not_checked(w)`
/// gives a workload's seconds of `k` to leave out of both sides of its share, `whole_not_checked` those of the whole
/// use.
fn reaches(
    whole: &WholeUse,
    clean: &[(Workload, Agg)],
    (k, threshold): (ResourceKind, f64),
    not_checked: impl Fn(Workload) -> u64,
    whole_not_checked: u64,
) -> bool {
    let at = |on: u64, seconds: u64| {
        seconds >= CROSS_MIN_SECONDS && on > 0 && on as f64 >= threshold * seconds as f64
    };
    at(
        whole.on(k).saturating_sub(whole_not_checked),
        whole.seconds.saturating_sub(whole_not_checked),
    ) || clean.iter().any(|(w, a)| {
        let u = not_checked(*w);
        at(
            a.on_seconds(kind(k)).saturating_sub(u),
            a.seconds.saturating_sub(u),
        )
    })
}

/// Subtracts up to `n` seconds from the ON-seconds of the resources of `k`.
fn take_on(on: &mut [(ResourceRef, u64)], k: ResourceKind, mut n: u64) {
    for (_, v) in on.iter_mut().filter(|(r, _)| r.kind == k) {
        let d = n.min(*v);
        *v = v.saturating_sub(d);
        n = n.saturating_sub(d);
    }
}

/// Subtracts up to `n` seconds from the seconds tagged `t`.
fn take_tag(tags: &mut [(Tag, u64)], t: Tag, mut n: u64) {
    for (_, v) in tags.iter_mut().filter(|(x, _)| *x == t) {
        let d = n.min(*v);
        *v = v.saturating_sub(d);
        n = n.saturating_sub(d);
    }
}

/// Seconds of a day aggregate tagged `k`.
fn day_tag(d: &DayAggregate, k: Tag) -> u64 {
    d.tags
        .iter()
        .filter(|(x, _)| *x == k)
        .fold(0u64, |a, (_, n)| a.saturating_add(*n))
}

/// The measured power and current limits (N3C-F03, BC-1400): a second in which one holds lost its clock to that
/// limit, not to the cooler, so it never counts as X.cooling's lost clock speed.
pub const MEASURED_POWER_LIMITS: [Tag; 6] = [
    Tag::PptLimit,
    Tag::TdcLimit,
    Tag::EdcLimit,
    Tag::Pl1Limit,
    Tag::Pl2Limit,
    Tag::CurrentLimit,
];

/// The power limits of X.power (cpu-support.md §7.3): a second at one or more of them counts once (N3A-F01, BC-1600).
pub const POWER_TAGS: [Tag; 4] = [
    Tag::Pl1Limit,
    Tag::Pl2Limit,
    Tag::PptLimit,
    Tag::ProbablePowerLimit,
];

/// A lower bound of the seconds at one or more of X.power's limits from per-tag counts: the larger of PL1 and PL2
/// (both often hold in one second, PL1 = PL2 on Intel's default profile) plus PPT and the inferred limit, which never
/// hold in one second with another of them (N3A-F01, BC-1600).
pub fn power_union_bound(pl1: u64, pl2: u64, ppt: u64, probable: u64) -> u64 {
    pl1.max(pl2).saturating_add(ppt).saturating_add(probable)
}

/// The days as X.memory, X.commit, X.cooling and X.power read them ([`cross_days`]).
struct CrossRead {
    days: Vec<DayAggregate>,
    /// Per day aggregate, in the order of `days`: X.power's seconds at one or more of its limits, each second once
    /// (N3A-F01, BC-1600).
    power: Vec<u64>,
    /// The stress-tool seconds left out.
    stress: u64,
    /// Per day aggregate, in the order of `days`: what of it no stress-tool check covered (N4-DSR-F-01).
    unchecked: Vec<UncheckedDay>,
    /// REL-F15 (BC-3154): per day aggregate, in the order of `days`, its `thermal_limit` seconds without the stress
    /// tool's, lost clock or not and at a power limit or not (`days` keeps only X.cooling's count of them).
    thermal: Vec<u64>,
}

/// N4-DSR-F-01 (BC-2730): the seconds of one day aggregate that no stress-tool check covered, as the cross items
/// count them: MEM ON and COMMIT ON, the `thermal_limit` seconds with lost clock speed that X.cooling counts, and the
/// seconds at X.power's limits, of the hours the collector did not read; with the row's hours, to name them.
#[derive(Debug, Clone, Copy, Default)]
struct UncheckedDay {
    mem: u64,
    commit: u64,
    lost_clock: u64,
    power: u64,
    row: Unchecked,
}

/// The verdict of a cross item: whether it holds (its share reaches the threshold) and whether it is met (its
/// recurrence days).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Verdict {
    holds: bool,
    met: bool,
}

/// N4-DSR-F-01 (BC-2730): the seconds of a cross item that no stress-tool check covered, and in how many hours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NotChecked {
    seconds: u64,
    hours: usize,
}

/// The distinct hours of the day aggregates of `days` (with `unchecked` in their order) that `keep` accepts whose
/// bits `mask` sets.
fn unchecked_hours(
    days: &[DayAggregate],
    unchecked: &[UncheckedDay],
    keep: impl Fn(&DayAggregate) -> bool,
    mask: impl Fn(&Unchecked) -> u32,
) -> usize {
    let mut by_day: std::collections::BTreeMap<Date, u32> = std::collections::BTreeMap::new();
    for (d, u) in days.iter().zip(unchecked) {
        if keep(d) {
            *by_day.entry(d.day).or_default() |= mask(&u.row);
        }
    }
    by_day.values().map(|m| m.count_ones() as usize).sum()
}

/// N4-DSR-F-01 (BC-2730): `actual` is an item's verdict counting the seconds that no stress-tool check covered as
/// normal use, `without` its verdict with them left out as stress-tool seconds would be. When they differ (the item
/// holds, or is met, only with those seconds), the item does not conclude: an early signal with confidence Low and no
/// purchase, whose evidence, missing inputs and note name the seconds and the hours (N4-F01-02: the hours only when
/// there are some, never "0 hours"). Returns whether it did so.
fn settle_unchecked(
    item: &mut TelemetryItem,
    (actual, without): (Verdict, Verdict),
    not_checked: NotChecked,
    (series, what): (&str, &str),
) -> bool {
    if not_checked.seconds == 0 || actual == without || !actual.holds {
        return false;
    }
    withhold_unchecked(item, not_checked, (series, what));
    true
}

/// N4-DSR-F-01 (BC-2730): names in the evidence and the missing inputs of `item` the seconds that no stress-tool check
/// covered and their hours (only when there are some, N4-F01-02), and withholds its purchase with a note that says
/// why.
fn withhold_unchecked(
    item: &mut TelemetryItem,
    not_checked: NotChecked,
    (series, what): (&str, &str),
) {
    let time = words::duration(not_checked.seconds);
    let hours = (not_checked.hours > 0).then(|| words::count(not_checked.hours, "hour", "hours"));
    item.evidence.push(ev(
        series,
        match &hours {
            Some(h) => format!("{what} {time} in {h} not checked for a stress tool"),
            None => format!("{what} {time} not checked for a stress tool"),
        },
    ));
    item.missing.push(format!(
        "process rows{} (not read within the bounds of one evaluation, or not readable)",
        hours
            .as_ref()
            .map_or_else(String::new, |h| format!(" of {h}"))
    ));
    if item.purchase.take().is_some() {
        item.notes.push(match &hours {
            Some(h) => format!(
                "No purchase: a stress tool may have run in the {h} not checked, and without their {time} the \
                 evidence does not suffice."
            ),
            None => format!(
                "No purchase: a stress tool may have run in the {time} not checked, and without that time the \
                 evidence does not suffice."
            ),
        });
    }
}

/// The reason of [`sure`] for an item that [`settle_unchecked`] settled: `reason` and the time not checked (its hours
/// only when there are some, N4-F01-02).
fn unchecked_reason(reason: &str, not_checked: NotChecked) -> String {
    let time = words::duration(not_checked.seconds);
    if not_checked.hours == 0 {
        return format!("{reason}; {time} of that time was not checked for a stress tool");
    }
    format!(
        "{reason}; {time} of that time lies in {} not checked for a stress tool",
        words::count(not_checked.hours, "hour", "hours")
    )
}

/// The days as X.memory, X.commit, X.cooling and X.power read them (H1-04, BC-990): without the seconds in which a
/// stress tool ran (seconds, MEM, COMMIT and CPU_ALL ON-seconds, `thermal_limit` seconds, X.power's tags, N3A-F02:
/// a stress test reaches the power limit by design), and with `thermal_limit`
/// counting only the seconds that also had `clock_deficit` (Tctl at its limit under all-core load is designed
/// behaviour on boosting CPUs; a lost clock is the symptom of a cooler at its limit) and no measured power or
/// current limit ([`MEASURED_POWER_LIMITS`], N3C-F03: the collector leaves them out of the seconds it read). The
/// hours the collector did not read count their own buckets' lost-clock seconds ([`Unchecked::lost_clock`],
/// N4-F01-02, N4-F01R-01; a day without a row, which holds none of the scanned seconds: `min(thermal_limit,
/// clock_deficit)` of the day), less the seconds of them that a measured limit may explain, counted once and only within those seconds (N3A-F07, BC-1600): the collector's per
/// minute bound (`CrossDay::thermal_power_unread`), else the largest single limit of the day. X.power's seconds at a
/// power limit count each second once: the collector's count of the seconds it read and its bound for the others,
/// else [`power_union_bound`] of the day's tags (N3A-F01). N4-DSR-F-01 (BC-2730): with, per day aggregate, the part
/// of those seconds that comes from hours the collector did not read ([`UncheckedDay`]). REL-F15 (BC-3154): and its
/// `thermal_limit` seconds without the stress tool's, for X.power's cause.
fn cross_days(t: &WorkloadTelemetry) -> CrossRead {
    let mut stress = 0u64;
    let mut power_days = Vec::with_capacity(t.days.len());
    let mut unchecked = Vec::with_capacity(t.days.len());
    let mut thermal_days = Vec::with_capacity(t.days.len());
    let days = t
        .days
        .iter()
        .map(|d| {
            let mut d = d.clone();
            let thermal = day_tag(&d, Tag::ThermalLimit);
            let deficit = day_tag(&d, Tag::ClockDeficit);
            let row = t
                .cross_days
                .iter()
                .find(|c| c.day == d.day && c.workload == d.workload);
            let counted = match row {
                Some(c) => {
                    stress = stress.saturating_add(c.stress_seconds);
                    d.seconds = d.seconds.saturating_sub(c.stress_seconds);
                    take_on(&mut d.on, ResourceKind::Mem, c.stress_mem_on);
                    take_on(&mut d.on, ResourceKind::Commit, c.stress_commit_on);
                    take_on(&mut d.on, ResourceKind::CpuAll, c.stress_cpu_on);
                    // N3A-F02: X.power's tags lose their stress seconds as CPU_ALL ON does.
                    for (tag, n) in POWER_TAGS.iter().zip(c.stress_power) {
                        take_tag(&mut d.tags, *tag, n);
                    }
                    // Item 463 (review 447, B2-03): and the clock deficit its stress seconds; before, a stress run's
                    // lost clock counted against a CPU-bound time without it.
                    take_tag(&mut d.tags, Tag::ClockDeficit, c.stress_deficit);
                    // N4-F01-02, N4-F01R-01 (BC-2730): the hours read count from their labels, the hours not read
                    // from their own minute buckets; neither borrows the other's thermal-limit or deficit seconds.
                    let counted = c.thermal_deficit.saturating_add(
                        c.unchecked
                            .lost_clock
                            .saturating_sub(c.thermal_power_unread),
                    );
                    // N4-DSR-F-01: what is counted beyond the seconds read comes from the hours not read.
                    let on = |k: ResourceKind, n: u64| {
                        d.on.iter()
                            .filter(|(r, _)| r.kind == k)
                            .fold(0u64, |a, (_, v)| a.saturating_add(*v))
                            .min(n)
                    };
                    unchecked.push(UncheckedDay {
                        mem: on(ResourceKind::Mem, c.unchecked.mem_on),
                        commit: on(ResourceKind::Commit, c.unchecked.commit_on),
                        lost_clock: counted.saturating_sub(c.thermal_deficit.min(counted)),
                        power: c.power_unread,
                        row: c.unchecked,
                    });
                    counted
                }
                None => {
                    unchecked.push(UncheckedDay::default());
                    let lost = thermal.min(deficit);
                    let largest = MEASURED_POWER_LIMITS
                        .iter()
                        .map(|t| day_tag(&d, *t))
                        .max()
                        .unwrap_or(0);
                    lost.saturating_sub(largest.min(lost))
                }
            };
            power_days.push(match row {
                Some(c) => c.power_read.saturating_add(c.power_unread),
                None => power_union_bound(
                    day_tag(&d, Tag::Pl1Limit),
                    day_tag(&d, Tag::Pl2Limit),
                    day_tag(&d, Tag::PptLimit),
                    day_tag(&d, Tag::ProbablePowerLimit),
                ),
            });
            thermal_days.push(thermal.saturating_sub(row.map_or(0, |c| c.stress_thermal)));
            d.tags.retain(|(x, _)| *x != Tag::ThermalLimit);
            if counted > 0 {
                d.tags.push((Tag::ThermalLimit, counted));
            }
            d
        })
        .collect();
    CrossRead {
        days,
        power: power_days,
        stress,
        unchecked,
        thermal: thermal_days,
    }
}

/// The note of a cross item whose shares leave stress-tool seconds out.
fn stress_note(t: &WorkloadTelemetry, seconds: u64) -> Option<String> {
    (seconds > 0).then(|| {
        let tools = if t.stress_tools.is_empty() {
            String::new()
        } else {
            format!(" ({})", t.stress_tools.join(", "))
        };
        format!(
            "{} with a stress tool running{tools} left out: a stress test is not normal use.",
            hours(seconds)
        )
    })
}

/// Context shared by the rules of one evaluation.
struct Ctx<'a> {
    inputs: &'a WorkloadInputs<'a>,
    today: Date,
}

impl Ctx<'_> {
    fn sessions(&self, w: Workload) -> Vec<&SessionSummary> {
        self.inputs
            .telemetry
            .sessions
            .iter()
            .filter(|s| s.workload == w)
            .collect()
    }

    /// The mean S̃ of resources of `k` over their ON seconds in the sessions (DEC-99 item 5), each ON second
    /// weighing the same; without a stored mean (sessions stored before the format freeze), the mean of the
    /// sessions' peak S̃ over the sessions in which it reached the ON onset (a session where the resource never
    /// limited says nothing about how hard it limits); else [`DEFAULT_SEVERITY`].
    fn severity(&self, w: Option<Workload>, k: ResourceKind) -> f64 {
        let sessions = || {
            self.inputs
                .telemetry
                .sessions
                .iter()
                .filter(move |s| w.is_none_or(|w| s.workload == w))
        };
        let (sum, n) = sessions()
            .flat_map(|s| s.means.iter())
            .filter(|(r, m, n)| r.kind == k && m.is_finite() && *n > 0)
            .fold((0.0, 0u64), |(sum, total), (_, m, n)| {
                (
                    sum + m.clamp(0.0, 1.0) * f64::from(*n),
                    total.saturating_add(u64::from(*n)),
                )
            });
        if n > 0 {
            return (sum / n as f64).clamp(0.0, 1.0);
        }
        let peaks: Vec<f64> = sessions()
            .filter_map(|s| {
                s.peaks
                    .iter()
                    .filter(|(r, _)| r.kind == k)
                    .map(|(_, p)| *p)
                    .reduce(f64::max)
            })
            .filter(|p| p.is_finite() && *p >= DEFAULT_SEVERITY)
            .collect();
        if peaks.is_empty() {
            DEFAULT_SEVERITY
        } else {
            (peaks.iter().sum::<f64>() / peaks.len() as f64).clamp(0.0, 1.0)
        }
    }

    fn day0(&self, rule: RuleId) -> Option<Day0State> {
        self.day0_item(rule).map(|i| i.state)
    }

    /// BC-3135: the day-0 item itself, so that a chain names the step it shows, not only its state.
    fn day0_item(&self, rule: RuleId) -> Option<&super::Item> {
        self.inputs.day0.and_then(|a| a.item(rule, Check::DayZero))
    }

    fn inv(&self) -> Inv<'_> {
        Inv(self.inputs.inventory)
    }

    /// The discrete GPU's inventory index, device and VRAM.
    fn discrete_gpu(&self) -> Option<(String, Option<u64>)> {
        let inv = self.inv();
        let indices = inv.indices("gpu");
        let mut best: Option<(String, Option<u64>)> = None;
        let mut best_vram = 0u64;
        for i in &indices {
            let kind = inv.get(&format!("gpu.{i}.kind"));
            let device = inv.get(&format!("gpu.{i}.device")).unwrap_or("").to_owned();
            let vram = inv.get(&format!("gpu.{i}.vram")).and_then(value::bytes);
            if kind == Some("discrete") {
                return Some((device, vram));
            }
            if kind.is_none() && vram.unwrap_or(0) > best_vram {
                best_vram = vram.unwrap_or(0);
                best = Some((device, vram));
            }
        }
        best
    }

    /// REL-F07 (BC-3150): the GPU an item is about, by the device id its device line names (`device`, `1002:7550`;
    /// [`device::card_device`]): the inventory's GPU with that id when it is discrete, or of no stated kind, as
    /// [`Ctx::discrete_gpu`] reads them; else, and without a device, [`Ctx::discrete_gpu`]. With two discrete cards the
    /// first one by index sized a model that ran on the other.
    fn gpu_named(&self, device: Option<&str>) -> Option<(String, Option<u64>)> {
        let inv = self.inv();
        if let Some(d) = device.map(str::trim).filter(|d| !d.is_empty()) {
            for i in inv.indices("gpu") {
                let id = inv.get(&format!("gpu.{i}.device")).unwrap_or("").trim();
                let kind = inv.get(&format!("gpu.{i}.kind"));
                if id.eq_ignore_ascii_case(d) && matches!(kind, Some("discrete") | None) {
                    let vram = inv.get(&format!("gpu.{i}.vram")).and_then(value::bytes);
                    return Some((id.to_owned(), vram));
                }
            }
        }
        self.discrete_gpu()
    }

    /// The valid GPU fact of the GPU `device` names ([`Ctx::gpu_named`]).
    fn gpu_fact_of(
        &self,
        device: Option<&str>,
    ) -> Option<&super::facts::Fact<super::facts::GpuSpec>> {
        let (device, _) = self.gpu_named(device)?;
        self.inputs
            .facts
            .gpus
            .iter()
            .find(|f| f.value.matches(&device) && f.valid_on(self.today))
    }

    /// Memory speed (MT/s) as configured, from the first module.
    fn memory_speed(&self) -> Option<(String, u32)> {
        let inv = self.inv();
        inv.indices("memory").iter().find_map(|i| {
            let key = format!("memory.{i}.configured_speed");
            inv.get(&key).and_then(value::mts).map(|m| (key, m))
        })
    }

    /// T4-15 (BC-3110): system memory at its configured speed, with the channels its modules use.
    fn dram(&self) -> Option<Dram> {
        let (key, mts) = self.memory_speed()?;
        Some(Dram {
            key,
            mts,
            channels: value::memory_channels(self.inv()),
        })
    }

    /// T4-03 (BC-3111): the speeds the Memory profile check compares, read as it reads them: the modules' lowest
    /// configured speed, and the speed it advises, the modules' lowest rated speed, with two modules on a channel
    /// (item 387, BC-3110: from the channels they use, else more than two modules) at most the processor's official
    /// speed for that population. `None` when a module's speed or rated profile is not read, or when the advised
    /// speed is not above the configured one.
    fn profile_speeds(&self) -> Option<(u32, u32)> {
        let inv = self.inv();
        let modules: Vec<String> = inv
            .indices("memory")
            .into_iter()
            .filter(|i| {
                inv.get(&format!("memory.{i}.part_number")).is_some()
                    || inv.get(&format!("memory.{i}.configured_speed")).is_some()
            })
            .collect();
        let mut configured: Option<u32> = None;
        let mut rated: Option<u32> = None;
        for i in &modules {
            let c = inv
                .get(&format!("memory.{i}.configured_speed"))
                .and_then(value::mts)?;
            let r = inv
                .get(&format!("memory.{i}.part_number"))
                .and_then(super::part::decode)?
                .rated_mts;
            configured = Some(configured.map_or(c, |m| m.min(c)));
            rated = Some(rated.map_or(r, |m| m.min(r)));
        }
        let (configured, rated) = (configured?, rated?);
        let target = if super::rules::two_per_channel(inv, modules.len()) {
            let name = inv.get("cpu.name")?;
            let official = self
                .inputs
                .facts
                .memory
                .iter()
                .find(|f| f.valid_on(self.today) && name.contains(&f.value.cpu))?;
            rated.min(official.value.two_dimms_per_channel_mts)
        } else {
            rated
        };
        (target > configured).then_some((configured, target))
    }
}

/// System memory as the AI and memory texts state it (T4-15): its configured speed (the first module's, `key`) and the
/// channels its modules use (`None`: not told, two assumed and said).
struct Dram {
    key: String,
    mts: u32,
    channels: Option<u32>,
}

impl Dram {
    /// The theoretical bandwidth, bytes/s.
    fn bandwidth(&self) -> f64 {
        value::dram_bandwidth_on(
            self.mts,
            self.channels.unwrap_or(value::DRAM_CHANNELS_ASSUMED),
        )
    }

    /// "4800 MT/s, two channels", "4800 MT/s, two channels assumed".
    fn text(&self) -> String {
        match self.channels {
            Some(n) => format!("{} MT/s, {}", self.mts, value::channels_text(n)),
            None => format!(
                "{} MT/s, {} assumed",
                self.mts,
                value::channels_text(value::DRAM_CHANNELS_ASSUMED)
            ),
        }
    }
}

/// Fills the score and confidence of `item` and sets its phase; `cap_medium`: the limit is inferred, so the item is
/// at most Medium and says so ([`finish_as`]).
fn finish(
    item: TelemetryItem,
    severity: f64,
    confidence: Option<f64>,
    cap_medium: bool,
    met: bool,
) -> TelemetryItem {
    finish_as(
        item, severity, confidence, cap_medium, cap_medium, None, met,
    )
}

/// [`finish`] with the Medium cap and the "inferred" certainty sentence apart (N4-ANL-06): an item capped at Medium
/// as every item of its workload, whose limit is read rather than inferred (VR.gpupower: the driver's power limit or
/// the card model's prior), ends with the sentence of its class. `cap_reason`: why a cap that is no inference applies,
/// for the certainty sentence of an item it lowered (T5-22, item 387).
fn finish_as(
    mut item: TelemetryItem,
    severity: f64,
    confidence: Option<f64>,
    cap_medium: bool,
    inferred: bool,
    cap_reason: Option<&str>,
    met: bool,
) -> TelemetryItem {
    if let Some(p) = &mut item.purchase
        && item.actions.is_empty()
        && p.status == PurchaseStatus::AfterFreeFixes
    {
        p.status = PurchaseStatus::Advised;
    }
    let mut c = confidence.unwrap_or(0.0).clamp(0.0, 1.0);
    // T5-22: whether the Medium cap, not the readings, makes the item Medium.
    let lowered_by_cap = cap_medium && crate::label::class(c) == ConfidenceClass::High;
    if cap_medium {
        c = c.min(crate::label::MEDIUM_CAP);
    }
    // DEC-203 (AR-03): an item below its evidence minimum is scored as a Low item, never above an advised one with
    // the same share for the confidence of its few readings.
    if !met {
        c = c.min(LOW_SCORE_CAP);
    }
    // T5-01 (BC-3121): an item that `recur` held back (its workload's minimum met, its finding not on enough days)
    // has enough data; its texts name the missing recurrence instead.
    let held_back = !met && item.notes.iter().any(|n| n.starts_with(NOT_ADVISED_YET));
    if met {
        item.confidence = crate::label::class(c);
    } else {
        item.phase = Phase::EarlySignal;
        item.confidence = ConfidenceClass::Low;
        if item.purchase.take().is_some() {
            item.notes.push(
                match (held_back, item.workload) {
                    (true, _) => PURCHASE_WAITS_RECURRENCE,
                    (false, Some(_)) => PURCHASE_WAITS,
                    (false, None) => PURCHASE_WAITS_EVIDENCE,
                }
                .to_owned(),
            );
        }
    }
    // Writing rule d (advisor.md §12.7): how sure Perfy is, and why. The cross-workload items give their own
    // reason (`sure`: the days or episodes behind them). T5-22: an item made Medium by a cap that is no inference
    // says so.
    if item.workload.is_some() {
        let sentence = if held_back {
            words::NOT_RECURRED.to_owned()
        } else if met && !inferred && lowered_by_cap {
            cap_reason.map_or_else(|| words::CAPPED.to_owned(), words::capped)
        } else {
            words::certainty(met, inferred, item.confidence).to_owned()
        };
        item.summary.push(' ');
        item.summary.push_str(&sentence);
    }
    let cost = f64::from(item.cost().map_or(0, |c| c as u8));
    item.score = item.share * severity * c / (1.0 + cost);
    item
}

/// DEC-203, DEC-204: [`finish_as`] for an information item (designed behaviour, or a measured state with nothing to
/// change): it stays information whatever its evidence, never an early signal, since weaker evidence never makes an
/// item more prominent; below its evidence minimum its confidence and score are a Low item's.
fn finish_info(
    item: TelemetryItem,
    severity: f64,
    confidence: Option<f64>,
    cap_medium: bool,
    inferred: bool,
    met: bool,
) -> TelemetryItem {
    let mut item = item;
    purchase_as_option(&mut item);
    let mut item = finish_as(item, severity, confidence, cap_medium, inferred, None, met);
    item.phase = Phase::Ok;
    item
}

/// [`finish_info`] for an information item capped at Medium for `reason`, which is no inference (T5-22, item 387):
/// with clear readings its certainty sentence names the reason ("Perfy is fairly sure at most: {reason}.").
fn finish_info_capped(
    item: TelemetryItem,
    severity: f64,
    confidence: Option<f64>,
    reason: &str,
    met: bool,
) -> TelemetryItem {
    let mut item = item;
    purchase_as_option(&mut item);
    let mut item = finish_as(item, severity, confidence, true, false, Some(reason), met);
    item.phase = Phase::Ok;
    item
}

/// DEC-204: an information item gives no purchase; a purchase it would name is kept as an option in a note.
fn purchase_as_option(item: &mut TelemetryItem) {
    if let Some(p) = item.purchase.take() {
        item.notes.push(format!(
            "An option, not advice: {}.",
            p.text.trim_end_matches('.')
        ));
    }
}

/// The note of an early signal below its workload's evidence minimum whose purchase waits (DEC-203).
pub const PURCHASE_WAITS: &str =
    "Purchase advice waits until Perfy has enough data on this workload.";
/// The note of an early signal whose workload met its minimum but whose finding did not recur (DEC-205), whose
/// purchase waits.
pub const PURCHASE_WAITS_RECURRENCE: &str =
    "Purchase advice waits until this comes back on enough days.";
/// The note of a cross-workload item below its own evidence (its days or episodes), whose purchase waits.
pub const PURCHASE_WAITS_EVIDENCE: &str = "Purchase advice waits for more evidence.";

/// The start of the note [`recur`] gives a finding that did not recur on the days its advice needs while its
/// workload's minimum is met (DEC-205).
const NOT_ADVISED_YET: &str = "Not advised yet: ";

/// The evidence minimum of `w` in words, without signs (T5-17): "10 builds or 2 h of compiling", "3 sessions and 3 h
/// of gaming on 2 days".
fn minimum_words(m: Minimum, w: Workload) -> String {
    let unit = match w {
        Workload::Build => "builds",
        Workload::Render => "renders",
        _ => "sessions",
    };
    let days = if m.days > 1 {
        format!(" on {} days", m.days)
    } else {
        String::new()
    };
    format!(
        "{} {unit} {} {} h of {}{days}",
        m.sessions,
        if m.both { "and" } else { "or" },
        m.hours,
        words::activity(w)
    )
}

/// DEC-203: the note of an early signal: what it waits for, the workload's evidence minimum in words (`minimum`,
/// while it is not met) or the recurrence. Its dates are its data period line, which the page shows on its row
/// (T5-17). Meeting the minimum is necessary, not sufficient (the finding must also recur, DEC-205): "at least until".
fn early_signal_note(item: &mut TelemetryItem, minimum: Option<Minimum>) {
    if item.phase != Phase::EarlySignal {
        return;
    }
    item.notes.push(match (minimum, item.workload) {
        (Some(m), Some(w)) => format!(
            "Early signal: shown as information at least until Perfy has {}.",
            minimum_words(m, w)
        ),
        _ => "Early signal: shown as information until it recurs.".to_owned(),
    });
}

/// DEC-203 (AR-03): the items of a workload whose last session ended on `last`, more than [`STALE_DAYS`] days before
/// the evaluation: information only, without steps or purchase, "last seen" with the date. The rules ran with the
/// minimum taken as not met, so their confidence and score are already a Low item's.
fn age_out(items: &mut [TelemetryItem], last: Date) {
    let waits = [PURCHASE_WAITS, PURCHASE_WAITS_RECURRENCE];
    let unsure = words::certainty(false, false, ConfidenceClass::Low);
    for i in items {
        // The rules ran as below the minimum; the reason here is the age of the data, not its amount.
        i.summary = i.summary.replace(
            unsure,
            "Perfy no longer advises on it: its data is older than two weeks.",
        );
        i.phase = Phase::Ok;
        i.confidence = ConfidenceClass::Low;
        i.actions.clear();
        i.after.clear();
        i.purchase = None;
        i.notes.retain(|n| !waits.contains(&n.as_str()));
        i.notes.push(format!(
            "Last seen on {last}, more than {STALE_DAYS} days ago: shown as information only; Perfy advises again \
             when it recurs."
        ));
    }
}

fn ev(series: &str, value: String) -> Evidence {
    Evidence::telemetry(series, value)
}

/// DEC-206 (AR-01, AR-02): puts the cause and the episodes of an episode-based item first among its evidence: the
/// stored episodes of resources of `kind` that `keep` selects, cut to the telemetry window (I4), their top lists
/// measured in `kind`'s quantity.
fn with_cause(
    item: &mut TelemetryItem,
    t: &WorkloadTelemetry,
    kind: ResourceKind,
    keep: impl Fn(&EpisodeSummary) -> bool,
) {
    let lines = super::cause::of_episodes(
        t.episodes
            .iter()
            .filter(|e| e.resource.kind == kind && keep(e)),
        super::cause::Quantity::of(kind),
        (t.from, t.to),
    );
    super::cause::put_first(&mut item.evidence, lines);
}

/// DEC-205 (AR-04): a workload rule's recurrence: the UTC days on which its condition held for at least
/// `min_seconds`, against the `need` days its advice requires; or, where the rule allows it, one session in which the
/// condition held for `sustained` seconds or more. Below, the item is an early signal (information) whose note names
/// the thresholds and the days found.
#[derive(Debug, Clone)]
struct Recurrence {
    /// The condition as the texts name it ("the GPU limited the game").
    what: &'static str,
    min_seconds: u64,
    need: usize,
    /// The days that reached `min_seconds`, oldest first.
    days: Vec<Date>,
    /// One session's seconds of the condition and the threshold that makes it sustained, when the rule allows it.
    sustained: Option<(u64, u64)>,
}

impl Recurrence {
    /// The days of `w` on which `of(day)` (summed over the day's rows) reached `min_seconds`.
    fn of(
        days: &[DayAggregate],
        w: Workload,
        what: &'static str,
        (min_seconds, need): (u64, usize),
        of: impl Fn(&DayAggregate) -> u64,
    ) -> Recurrence {
        let mut per_day: std::collections::BTreeMap<Date, u64> = std::collections::BTreeMap::new();
        for d in days.iter().filter(|d| d.workload == w) {
            let e = per_day.entry(d.day).or_default();
            *e = e.saturating_add(of(d));
        }
        Recurrence {
            what,
            min_seconds,
            need,
            days: per_day
                .into_iter()
                .filter(|(_, n)| *n >= min_seconds)
                .map(|(d, _)| d)
                .collect(),
            sustained: None,
        }
    }

    /// The days on which the sessions that `keep` selects ran for at least `min_seconds` in all (BUILD.defender, whose
    /// condition is a share of the sessions' CPU time).
    fn of_sessions(
        sessions: &[&SessionSummary],
        what: &'static str,
        (min_seconds, need): (u64, usize),
        keep: impl Fn(&SessionSummary) -> bool,
    ) -> Recurrence {
        let mut per_day: std::collections::BTreeMap<Date, u64> = std::collections::BTreeMap::new();
        for s in sessions.iter().filter(|s| keep(s)) {
            let e = per_day.entry(Date::of(s.start)).or_default();
            *e = e.saturating_add(u64::from(s.seconds));
        }
        Recurrence {
            what,
            min_seconds,
            need,
            days: per_day
                .into_iter()
                .filter(|(_, n)| *n >= min_seconds)
                .map(|(d, _)| d)
                .collect(),
            sustained: None,
        }
    }

    /// With the alternative of one session whose `seconds` of the condition reach `threshold`.
    fn or_sustained(mut self, seconds: u64, threshold: u64) -> Recurrence {
        self.sustained = Some((seconds, threshold));
        self
    }

    fn met(&self) -> bool {
        self.days.len() >= self.need || self.sustained.is_some_and(|(s, t)| s >= t)
    }

    /// "the GPU limited the game for 10 min or more on 3 days (2026-10-02, 2026-10-03, 2026-10-04); advice needs 3"
    fn text(&self) -> String {
        let dates = if self.days.is_empty() {
            String::new()
        } else {
            let shown: Vec<String> = self
                .days
                .iter()
                .rev()
                .take(5)
                .rev()
                .map(Date::to_string)
                .collect();
            format!(
                " ({}{})",
                if self.days.len() > 5 { "last: " } else { "" },
                shown.join(", ")
            )
        };
        let sustained = self.sustained.map_or(String::new(), |(s, t)| {
            format!(
                ", or one session with {} of it (longest {})",
                words::duration(t),
                words::duration(s)
            )
        });
        format!(
            "{} for {} or more on {}{dates}; advice needs {} days{sustained}",
            self.what,
            words::duration(self.min_seconds),
            words::count(self.days.len(), "day", "days"),
            self.need
        )
    }
}

/// Seconds of a day aggregate in `s`.
fn day_state(d: &DayAggregate, s: State) -> u64 {
    d.states
        .iter()
        .filter(|(k, _)| *k == s)
        .fold(0u64, |a, (_, n)| a.saturating_add(*n))
}

/// Seconds of a day aggregate with a resource of `k` dominant.
fn day_dominant(d: &DayAggregate, k: ResourceKind) -> u64 {
    d.dominant
        .iter()
        .filter(|(r, _)| r.kind == k)
        .fold(0u64, |a, (_, n)| a.saturating_add(*n))
}

/// Seconds of a day aggregate with a hard disk dominant.
fn day_hdd(d: &DayAggregate) -> u64 {
    d.dominant
        .iter()
        .filter(|(r, _)| hdd(r))
        .fold(0u64, |a, (_, n)| a.saturating_add(*n))
}

/// ON-seconds of a day aggregate's resources of `k` (one resource per kind: CPU_ALL, MEM, COMMIT, MEM_BW).
fn day_on(d: &DayAggregate, k: ResourceKind) -> u64 {
    d.on.iter()
        .filter(|(r, _)| r.kind == k)
        .fold(0u64, |a, (_, n)| a.saturating_add(*n))
}

/// ON-seconds of the busiest resource of `k` in a day aggregate (kinds with several entities).
fn day_on_max(d: &DayAggregate, k: ResourceKind) -> u64 {
    d.on.iter()
        .filter(|(r, _)| r.kind == k)
        .map(|(_, n)| *n)
        .max()
        .unwrap_or(0)
}

/// The condition of an AI tag item as its recurrence names it.
fn tag_text(tag: Tag) -> &'static str {
    match tag {
        Tag::WrongGpu => "the model ran on the integrated GPU",
        Tag::VramTaken => "other programs held the graphics memory the model needed",
        Tag::KvGrowth => "the model's graphics memory grew out of VRAM",
        Tag::CpuSplit => "the model's threads kept half of the logical processors busy",
        _ => "the condition held",
    }
}

/// DEC-205: states the recurrence of `item` (an evidence line naming the thresholds) and returns whether the item is
/// met: the workload's evidence minimum (`met`) and the recurrence. A finding that does not recur gets a note and is an
/// early signal.
fn recur(item: &mut TelemetryItem, r: &Recurrence, met: bool) -> bool {
    item.evidence.push(ev("recurrence", r.text()));
    if met && !r.met() {
        item.notes.push(format!(
            "Not advised yet: {}. A single evening or burst is not a pattern.",
            r.text()
        ));
    }
    met && r.met()
}

/// The longest seconds of resources of `kind` limiting one session of `w` (the sustained alternative of RENDER).
fn longest_session(sessions: &[&SessionSummary], kind: ResourceKind) -> u64 {
    sessions
        .iter()
        .map(|s| {
            s.limiters
                .iter()
                .filter(|(r, _)| r.kind == kind)
                .fold(0u64, |a, (_, n)| a.saturating_add(u64::from(*n)))
        })
        .max()
        .unwrap_or(0)
}

/// DEC-206: [`with_cause`] only when a stored episode of the item's kind is selected: an item without episodes keeps
/// its evidence as it is.
fn with_cause_if_any(
    item: &mut TelemetryItem,
    t: &WorkloadTelemetry,
    kind: ResourceKind,
    keep: impl Fn(&EpisodeSummary) -> bool,
) {
    if t.episodes
        .iter()
        .any(|e| e.resource.kind == kind && keep(e) && e.end > t.from && e.start < t.to)
    {
        with_cause(item, t, kind, keep);
    }
}
/// The fact `display.<n>.<field>` of inventory display `n` (item 466: the display that showed the game,
/// [`refresh::GameRate::display`]); `None` without it, and for every field when `n` is `None` (item 483: the monitor
/// that showed the game is not listed now, so no display's EDID facts stand for it).
fn display_fact<'a>(inv: Inv<'a>, n: Option<usize>, field: &str) -> Option<&'a str> {
    inv.get(&format!("display.{}.{field}", n?))
}

/// Item 466: the evidence line of the fact `display.<n>.<field>` of the display that showed the game, under its key (a
/// decline of the item holds per display, `decline.rs`); none without the fact or the display (item 483).
fn display_evidence(inv: Inv<'_>, n: Option<usize>, field: &str) -> Option<Evidence> {
    let key = format!("display.{}.{field}", n?);
    inv.get(&key).map(|v| Evidence::inventory(&key, v))
}

/// The refresh rate (Hz), resolution and VRR state of inventory display `n` (`display.<n>.*`; item 466: the display
/// that showed the game, [`refresh::GameRate::display`]; item 483: none of them without one).
fn display(inv: Inv<'_>, n: Option<usize>) -> (Option<f64>, Option<String>, Option<bool>) {
    let mode = display_fact(inv, n, "mode");
    let hz = mode.and_then(|m| {
        m.split_whitespace()
            .nth(1)
            .and_then(|h| h.parse::<f64>().ok())
            .and_then(plausible_hz)
    });
    let res = mode
        .and_then(|m| m.split_whitespace().next())
        .map(str::to_owned);
    // The collector writes the VRR range (`48-144 Hz`) when the display advertises one, else `not advertised`;
    // the classifier's `MachineFacts` reads it the same way.
    let vrr = display_fact(inv, n, "vrr").map(|v| v.trim().ends_with(" Hz"));
    (hz, res, vrr)
}

/// A refresh rate from an inventory value: finite, positive and at most 1000 Hz (EDID values are external input).
fn plausible_hz(h: f64) -> Option<f64> {
    (h.is_finite() && h > 0.0 && h <= 1000.0).then_some(h)
}

/// 247 (DEC-204, AR-06): the highest refresh rate the monitor of inventory display `n` advertises in its EDID: the
/// largest of its detailed timings (`display.<n>.refresh_rates`, "60.00, 144.00 Hz") and the upper bound of its VRR
/// range (`display.<n>.vrr`, "48-144 Hz"); `None` when neither was read. The vertical range limits are not used: they
/// bound the timings, they are not a mode. Item 466: `n` is the display that showed the game (item 483: none without
/// one).
fn display_max_hz(inv: Inv<'_>, n: Option<usize>) -> Option<f64> {
    advertised_max_hz(|key| inv.get(key), n?)
}

/// [`display_max_hz`] over any inventory: `get` gives the value of a key. The window's Frames tile takes it as its top
/// (DEC-251, item 479).
pub fn advertised_max_hz<'a>(get: impl Fn(&str) -> Option<&'a str>, n: usize) -> Option<f64> {
    let rates = get(&format!("display.{n}.refresh_rates"))
        .into_iter()
        .flat_map(|v| {
            v.trim()
                .trim_end_matches("Hz")
                .split(',')
                .filter_map(|r| r.trim().parse::<f64>().ok().and_then(plausible_hz))
        });
    let vrr = get(&format!("display.{n}.vrr"))
        .and_then(|v| v.trim().strip_suffix(" Hz"))
        .and_then(|r| r.split_once('-'))
        .and_then(|(_, hi)| hi.trim().parse::<f64>().ok())
        .and_then(plausible_hz);
    rates.chain(vrr).reduce(f64::max)
}

/// 249: the VRR range the monitor of inventory display `n` advertises (`display.<n>.vrr`, "48-144 Hz"), as (low, high)
/// Hz; `None` without one or for a range that is not one (EDID values are external input), and without a display
/// (item 483).
fn vrr_range(inv: Inv<'_>, n: Option<usize>) -> Option<(f64, f64)> {
    let (lo, hi) = display_fact(inv, n, "vrr")?
        .trim()
        .strip_suffix(" Hz")?
        .split_once('-')?;
    let lo = lo.trim().parse::<f64>().ok().and_then(plausible_hz)?;
    let hi = hi.trim().parse::<f64>().ok().and_then(plausible_hz)?;
    (lo < hi).then_some((lo, hi))
}

/// D-15: the evidence key of the capped seconds' frame rate (the session summary's field).
const CAPPED_FPS_SERIES: &str = "workload_session.fps_capped";

/// D-15: the median of the sessions' median frame rates over their CAPPED seconds, with the number of sessions that
/// have one; `None` when a session was stored before the figure (not measured) or no session has capped seconds with
/// a frame rate.
fn capped_fps(sessions: &[&SessionSummary]) -> Option<(f64, usize)> {
    if sessions.iter().any(|s| s.fps_capped.is_none()) {
        return None;
    }
    let mut p50: Vec<f64> = sessions
        .iter()
        .filter_map(|s| s.fps_capped.and_then(|c| c.p50))
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    p50.sort_by(f64::total_cmp);
    p50.get(p50.len() / 2).copied().map(|f| (f, p50.len()))
}

/// The median of the sessions' median frame rates (`fps_p50`), with the number of sessions that have one.
fn median_fps(sessions: &[&SessionSummary]) -> Option<(f64, usize)> {
    let mut p50: Vec<f64> = sessions
        .iter()
        .filter_map(|s| s.fps_p50)
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    p50.sort_by(f64::total_cmp);
    p50.get(p50.len() / 2).copied().map(|f| (f, p50.len()))
}

/// The game of a GAME session ([`SessionSummary::game_image`], GAME-TARGET 274: the stored game, not the busiest
/// program), sanitised.
fn game_name(s: &SessionSummary) -> Option<String> {
    s.game_image().map(sanitize_image)
}

/// 247 (AR-05): the games of the GAME sessions that `keep` selects ([`game_name`]), at most [`GAMES_LISTED_SHOWN`], by
/// name.
fn session_games(
    sessions: &[&SessionSummary],
    keep: impl Fn(&SessionSummary) -> bool,
) -> Vec<String> {
    let names: BTreeSet<String> = sessions
        .iter()
        .filter(|s| keep(s))
        .filter_map(|s| game_name(s))
        .collect();
    names.into_iter().take(GAMES_LISTED_SHOWN).collect()
}

/// 247 (AR-05): the workloads whose seconds hold a condition, largest share first: "compiling 70 %, gaming 30 %";
/// `None` without one. `of` gives the condition's seconds in a workload's aggregate.
fn workloads_text(aggs: &[(Workload, Agg)], of: impl Fn(&Agg) -> u64) -> Option<String> {
    let mut v: Vec<(Workload, u64)> = aggs
        .iter()
        .map(|(w, a)| (*w, of(a)))
        .filter(|(_, n)| *n > 0)
        .collect();
    let total = v.iter().fold(0u64, |s, (_, n)| s.saturating_add(*n));
    if total == 0 {
        return None;
    }
    v.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
    Some(
        v.iter()
            .map(|(w, n)| {
                format!(
                    "{} {}",
                    words::activity(*w),
                    words::pct(*n as f64 / total as f64)
                )
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

fn display_purchase(res: Option<&str>) -> String {
    match res {
        Some(r) => format!("a display of 120 Hz or more with variable refresh at {r}"),
        None => {
            "a display of 120 Hz or more with variable refresh at the current resolution".to_owned()
        }
    }
}

/// GAME.display when the median headroom `h` of the capped time gives less than [`DISPLAY_GAIN_MIN`] (SPIN-CAP,
/// DEC-150): the PC is close to its own limit (H is the idle share of the busier of the GPU and the processor,
/// analytics.md §7.2), so neither a higher-refresh display nor a higher frame cap would give a gain worth a step; the
/// item says so with state ok. `rate` is the median frame rate and the display rate, when both are known: the median
/// of the capped seconds when `of_capped` (D-15), else the sessions' whole median. `h` is the headroom that decided
/// (BC-3155, item 408: the highest of the games' own medians of their capped time when `per_game`).
#[allow(clippy::too_many_arguments)]
fn display_near_card_limit(
    ctx: &Ctx<'_>,
    a: &Agg,
    capped: f64,
    (h, per_game): (f64, bool),
    rate: Option<(f64, refresh::Rate)>,
    of_capped: bool,
    conf: Option<f64>,
    met: bool,
) -> TelemetryItem {
    let w = Workload::Game;
    let at = rate.map_or(String::new(), |(f, r)| {
        format!(", at about {f:.0} frames per second {}", r.on())
    });
    let idle = if per_game {
        format!(
            "in each game the busier of the graphics card and the processor was idle at most about {} of each frame \
             (the median of that game's capped time)",
            words::pct(h.clamp(0.0, 1.0))
        )
    } else {
        format!(
            "the busier of the graphics card and the processor was idle only about {} of each frame",
            words::pct(h.clamp(0.0, 1.0))
        )
    };
    let mut item = TelemetryItem::new(
        RuleKey::GameDisplay,
        Some(w),
        capped,
        format!(
            "The frame rate was capped in {} of {}{at}, while {idle}: the PC is close to its own limit, so a \
             higher-refresh display or a higher frame cap would give less than {} more frames per second.",
            words::pct(capped),
            words::time_of(w, a.seconds, a.days.len()),
            words::pct(DISPLAY_GAIN_MIN - 1.0)
        ),
    );
    item.evidence.push(ev(
        "label.state",
        format!("frame rate capped {} of gaming time", words::pct(capped)),
    ));
    item.evidence.push(ev(
        "label.headroom",
        if per_game {
            format!(
                "the busier of the GPU and the processor idle at most about {} of each frame (the highest of the \
                 games' medians of their capped time)",
                words::pct(h)
            )
        } else {
            format!(
                "the busier of the GPU and the processor idle about {} of each frame (median of the capped time)",
                words::pct(h)
            )
        },
    ));
    let gr = refresh::game_rate(ctx);
    if let Some((_, r)) = rate
        && let Some(e) = r.evidence(gr.sessions.len())
    {
        item.evidence.push(e);
    }
    if let Some((f, _)) = rate {
        item.evidence.push(if of_capped {
            ev(
                CAPPED_FPS_SERIES,
                format!("median {f:.0} frames per second in the capped time of the sessions"),
            )
        } else {
            ev(
                "workload_session.fps_p50",
                format!("median {f:.0} frames per second over the sessions"),
            )
        });
    }
    // Item 466: the mode of the display that showed the game.
    item.evidence
        .extend(display_evidence(ctx.inv(), gr.display, "mode"));
    item.notes.push(
        "Nothing to change: the frame cap and the display already match what the PC can deliver."
            .to_owned(),
    );
    // DEC-203: information, whatever the evidence.
    finish_info(
        item,
        ctx.severity(Some(w), ResourceKind::Gpu).max(h),
        conf,
        false,
        false,
        met,
    )
}

/// H1-02 (BC-950): the GPU memory of the game that held the most of it in a typical session (the second-highest
/// session peak of its main process, with at least [`VRAM_SIZING_SESSIONS`] sessions), as measured evidence. The hold
/// of 2026-11-22 ([`VRAM_SIZE_HELD`], BC-3159): no size and no purchase are drawn from it.
fn game_vram_evidence(ctx: &Ctx<'_>, item: &mut TelemetryItem) {
    let Some(g) = ctx
        .inputs
        .telemetry
        .game_vram
        .iter()
        .filter(|g| g.peaks.n >= VRAM_SIZING_SESSIONS)
        .max_by_key(|g| (g.peaks.typical(), std::cmp::Reverse(g.image.clone())))
    else {
        return;
    };
    item.evidence.push(ev(
        "gpu.proc.first.local",
        format!(
            "{}: GPU memory {} in a typical session (second-highest of {} sessions; highest {})",
            sanitize_image(&g.image),
            value::gib_text(g.peaks.typical()),
            g.peaks.n,
            value::gib_text(g.peaks.highest)
        ),
    ));
}

/// REL-F03 (BC-3147): whether the PC is a laptop by the shared test ([`crate::advice::rules::is_laptop`], as the
/// processor and cooler purchases read it): its graphics chip is part of its board, so a GPU or VRAM item gives no
/// graphics card purchase and no graphics memory size, and says why ([`LAPTOP_NO_GPU_PURCHASE`]).
fn gpu_on_laptop(ctx: &Ctx<'_>) -> bool {
    super::rules::is_laptop(ctx.inv())
}

/// REL-F03 (BC-3147): the note of a GPU or VRAM item on a laptop, in place of its purchase.
pub const LAPTOP_NO_GPU_PURCHASE: &str = "This PC is a laptop: its graphics chip is part of the laptop's board and \
     cannot be replaced, so Perfy gives no graphics card purchase and no graphics memory size.";

/// 249, 384 (BC-3100): the state GAME.vram and RENDER.vram name for their share of VRAM ON time: "full" with
/// `vram_full` seconds, "under pressure" when only the spill grew; the summary, the evidence and the recurrence line
/// use the same one. The second value is the recurrence's condition.
fn vram_state(a: &Agg) -> (&'static str, &'static str) {
    if a.tag_seconds(Tag::VramFull) > 0 {
        ("full", "the graphics memory was full")
    } else {
        ("under pressure", "the graphics memory was under pressure")
    }
}

/// The sentence a move to a faster drive adds on a PC whose disks are all hard disks (the hard disk write slowdown).
const HARD_DISKS_ONLY: &str = "The PC has only hard disks, so this needs one first: an NVMe drive if the board has a \
                               free M.2 slot, else a SATA SSD.";
/// D-14: GAME.disk's purchase on a PC whose disks are all hard disks, instead of a move step.
pub const GAME_SSD_PURCHASE: &str =
    "an SSD for the games (an NVMe drive if the board has a free M.2 slot)";

/// 384, item 387 (BC-3101): where a move to a faster drive goes, from the inventory's disk classes: an NVMe drive,
/// else an SSD ("with room for {room}"); with every disk classed as a hard disk the PC has no SSD, and the second
/// value is the sentence that says one is needed first. GAME.disk and the hard disk write slowdown word the target
/// alike; with hard disks only GAME.disk gives its purchase instead of the step (D-14).
fn move_target(inv: super::rules::Inv<'_>, room: &str) -> (String, Option<&'static str>) {
    let classes: Vec<Option<&str>> = inv
        .indices("disk")
        .iter()
        .map(|i| inv.get(&format!("disk.{i}.class")))
        .collect();
    let has_class = |c: &str| classes.contains(&Some(c));
    if has_class("nvme") {
        (format!("to an NVMe drive with room for {room}"), None)
    } else if has_class("ssd") {
        (format!("to an SSD with room for {room}"), None)
    } else if !classes.is_empty() && classes.iter().all(|c| *c == Some("hdd")) {
        ("to an SSD".to_owned(), Some(HARD_DISKS_ONLY))
    } else {
        (
            format!("to an SSD with room for {room}, if the PC has one"),
            None,
        )
    }
}

/// An image name from the store for an item text: printable characters, at most 64.
fn sanitize_image(image: &str) -> String {
    image.chars().filter(|c| !c.is_control()).take(64).collect()
}

/// GAME.cpu1t (ADVICE-ACTION, RD-08): the games of the main-thread-bound sessions at the running rate whose own median
/// frame rate is at least this multiple of the rate Windows ran the display at get the frame-cap step [P].
pub const FPS_OVER_REFRESH: f64 = 1.05;

/// GAME.cpu1t's frame-cap step (ADVICE-ACTION; RD-08, item 408, BC-3146): only with the rate Windows ran the display at
/// (`session.display.refresh`), never with the preferred EDID mode. The games of the sessions at that rate whose main
/// thread limited them and whose own median frame rate (BC-3155) is at least [`FPS_OVER_REFRESH`] times the rate: a cap
/// at the rate (a few frames per second below it on a VRR display, 384), or, when the monitor advertises a rate at least
/// [`REFRESH_ABOVE_MODE`] times higher, the refresh raised to that rate first; the next evaluation at the new rate
/// decides the cap. `None` otherwise.
fn frame_cap_step(ctx: &Ctx<'_>, gr: &refresh::GameRate<'_>, vrr: bool) -> Option<String> {
    let r = gr.rate.filter(|r| r.running())?;
    let faster: Vec<refresh::GameFigures> =
        refresh::per_game(&gr.sessions, refresh::main_thread_bound)
            .into_iter()
            .filter(|g| {
                g.fps
                    .is_some_and(|f| f.is_finite() && f >= FPS_OVER_REFRESH * r.hz)
            })
            .collect();
    let lowest = faster.iter().filter_map(|g| g.fps).reduce(f64::min)?;
    let names: Vec<&str> = faster.iter().filter_map(|g| g.game.as_deref()).collect();
    let ran = match (names.as_slice(), faster.len()) {
        ([one], 1) => format!("{one} ran at a median {lowest:.0} frames per second"),
        ([], 1) => format!("the game ran at a median {lowest:.0} frames per second"),
        _ if !names.is_empty() => format!(
            "{} ran at a median {lowest:.0} frames per second or more",
            names.join(", ")
        ),
        _ => format!("the games ran at a median {lowest:.0} frames per second or more"),
    };
    let hz = r.hz;
    let laptop = super::rules::is_laptop(ctx.inv());
    if let Some(m) = display_max_hz(ctx.inv(), gr.display).filter(|m| *m >= REFRESH_ABOVE_MODE * hz)
    {
        return Some(format!(
            "{} the refresh rate to {m:.0} Hz in Settings, System, Display, Advanced display, where Windows offers \
             that rate at your resolution: {ran}, above the {hz:.0} Hz Windows ran the display at, and the monitor \
             advertises up to {m:.0} Hz.",
            if laptop {
                "When the laptop is plugged in, set"
            } else {
                "Set"
            }
        ));
    }
    Some(if vrr {
        format!(
            "Cap the frame rate a few frames per second below {hz:.0} Hz, the rate Windows ran the display at, in the \
             game or in the graphics driver, which keeps it in the display's VRR range: {ran}, and the frames the \
             display cannot show still load the main thread."
        )
    } else {
        format!(
            "Cap the frame rate at {hz:.0} Hz, the rate Windows ran the display at, in the game or in the graphics \
             driver: {ran}, and the frames the display cannot show still load the main thread."
        )
    })
}

/// GAME.gpu's upscaling step for the vendor of the primary GPU (PG-10, CS-C6's vendor naming): the vendor's own
/// upscaler with FSR, which runs on any card; a generic step for another vendor or an unknown GPU.
pub fn upscaling_step(vendor: Option<super::rules::GpuVendor>) -> &'static str {
    use super::rules::GpuVendor;
    match vendor {
        Some(GpuVendor::Amd) => "Enable FSR (upscaling) in the games that support it.",
        Some(GpuVendor::Nvidia) => "Enable DLSS or FSR (upscaling) in the games that support them.",
        Some(GpuVendor::Intel) => "Enable XeSS or FSR (upscaling) in the games that support them.",
        None => "Enable upscaling (FSR, DLSS or XeSS) in the games that support it.",
    }
}

fn game(ctx: &Ctx<'_>, a: &Agg, met: bool, out: &mut Vec<TelemetryItem>) {
    let w = Workload::Game;
    let conf = a.confidence();
    let inv = ctx.inv();
    let capped = a.share(a.state_seconds(State::Capped));
    let headroom = ctx
        .inputs
        .telemetry
        .headroom
        .iter()
        .find(|(x, _)| *x == w)
        .map(|(_, h)| *h);
    // RD-08 (item 408, BC-3146): the rate Windows ran the display at, else the monitor's preferred mode, and the
    // sessions whose frame rates are compared with it (G-08: on a laptop those mostly on mains power). Item 466: the
    // facts are those of the display that showed the game (`gr.display`), not always the primary display's.
    let gr = refresh::game_rate(ctx);
    let shown = gr.display;
    let (_, res, vrr) = display(inv, shown);
    let hz = gr.rate.map(|r| r.hz);
    let mut display_holds = false;
    if capped >= DISPLAY_CAPPED_SHARE {
        match headroom {
            Some(h) => 'display: {
                let fast_vrr = hz.is_some_and(|hz| hz >= 120.0) && vrr == Some(true);
                // H1-12 (BC-1014): the median frame rate against the refresh rate tells a display at its refresh from
                // a frame cap below it. D-15: the median of the CAPPED seconds, the frame rate the cap held, when every
                // session carries it; for sessions stored before it, the sessions' whole median, which mixes in
                // their uncapped time, with the conditional texts of 384.
                let sessions = &gr.sessions;
                let capped_rate = capped_fps(sessions);
                let of_capped = capped_rate.is_some();
                let rate = capped_rate.or_else(|| median_fps(sessions));
                let fps = rate.map(|(f, _)| f);
                let refresh = gr.rate;
                let at_refresh = fps.zip(refresh).map(|(f, r)| f >= AT_REFRESH * r.hz);
                // H1-11 (BC-1015): the idle share of a frame (of the busier of the GPU and the processor, analytics.md
                // §7.2) bounds the gain, and at most twice the frame rate is claimed ([`DISPLAY_GAIN_MAX`]).
                let gain = |h: f64| (1.0 / (1.0 - h.clamp(0.0, 0.99))).min(DISPLAY_GAIN_MAX);
                // SPIN-CAP (DEC-150): below the minimum gain the PC is close to its own limit. BC-3155 (item 408): the
                // gain of each game, from its own capped time: the highest of the games' medians decides.
                if let Some((hd, per_game)) = refresh::deciding_headroom(ctx, h)
                    && gain(hd) < DISPLAY_GAIN_MIN
                {
                    out.push(display_near_card_limit(
                        ctx,
                        a,
                        capped,
                        (hd, per_game),
                        fps.zip(refresh),
                        of_capped,
                        conf,
                        met,
                    ));
                    break 'display;
                }
                display_holds = true;
                // 384: the sessions' whole median covers their time capped or not, so below the refresh the summary
                // does not say that a frame cap held it there; D-15: the capped seconds' median does. REL-F16
                // (BC-3155): H is one median over every game's capped time, not a game's own, so no text gives the
                // frame rate it would allow ("at most about N frames per second") or a gain from it; the steps stay.
                // RD-08: "the display's refresh" is the rate the next sentence gives.
                let held = match (at_refresh, fps, refresh) {
                    (Some(true), Some(f), Some(r)) => format!(
                        ": the game is held at about {f:.0} frames per second by a frame cap or vsync at {}.",
                        r.refresh_word()
                    ),
                    (Some(false), Some(f), Some(r)) if of_capped => format!(
                        ": in that time a frame cap or vsync held the game at a median {f:.0} frames per second, below \
                         {}.",
                        r.refresh_word()
                    ),
                    (Some(false), Some(f), Some(r)) => format!(
                        ": the sessions ran at a median {f:.0} frames per second, below {}.",
                        r.refresh_word()
                    ),
                    _ => ": the display refresh or a frame cap set the pace, not the graphics card or the processor."
                        .to_owned(),
                };
                // 247 (DEC-204, AR-06): the monitor's highest advertised refresh, when it is above the rate: the step
                // is a setting, not a purchase.
                let edid_max = display_max_hz(inv, shown);
                let rates = refresh::rates_sentence(refresh, edid_max);
                let mut item = TelemetryItem::new(
                    RuleKey::GameDisplay,
                    Some(w),
                    capped,
                    format!(
                        "The frame rate was capped in {} of {}, while the busier of the graphics card and the \
                         processor was idle about {} of each frame{held}{rates}",
                        words::pct(capped),
                        words::time_of(w, a.seconds, a.days.len()),
                        words::pct(h)
                    ),
                );
                item.evidence.push(ev(
                    "label.state",
                    format!("frame rate capped {} of gaming time", words::pct(capped)),
                ));
                item.evidence.push(ev(
                    "label.headroom",
                    format!(
                        "the busier of the GPU and the processor idle about {} of each frame (median of the capped \
                         time)",
                        words::pct(h)
                    ),
                ));
                if let Some((f, n)) = rate {
                    let sessions = words::count(n, "session", "sessions");
                    item.evidence.push(if of_capped {
                        ev(
                            CAPPED_FPS_SERIES,
                            format!(
                                "median {f:.0} frames per second in the capped time of {sessions}"
                            ),
                        )
                    } else {
                        ev(
                            "workload_session.fps_p50",
                            format!("median {f:.0} frames per second over {sessions}"),
                        )
                    });
                }
                if let Some(e) = refresh.and_then(|r| r.evidence(gr.sessions.len())) {
                    item.evidence.push(e);
                }
                if gr.left_out > 0 {
                    item.evidence.push(ev(
                        "session.display.refresh",
                        format!(
                            "{} left out of the frame rates: run at another refresh rate or mostly on battery",
                            words::count(gr.left_out, "gaming session", "gaming sessions")
                        ),
                    ));
                }
                // Item 466: the facts of the display that showed the game.
                for field in ["mode", "vrr", "refresh_rates"] {
                    item.evidence.extend(display_evidence(inv, shown, field));
                }
                let no_gpu =
                    "No GPU purchase is advised: the GPU is not what limits the frame rate.";
                let higher = edid_max
                    .zip(refresh)
                    .filter(|(m, r)| *m >= REFRESH_ABOVE_MODE * r.hz)
                    .map(|(m, _)| m);
                // 384: with VRR the cap stays a few frames per second below the highest refresh, inside the VRR range
                // (at the top of the range the display falls back to vsync or tearing); without VRR it can go.
                let vrr_display = vrr == Some(true);
                // REL-F20 (BC-3157): on a laptop a frame cap can be the one Windows or the graphics driver sets on
                // battery: the steps that raise a cap apply to the time plugged in and leave a battery cap alone.
                let laptop = super::rules::is_laptop(inv);
                let battery = if laptop {
                    " A cap that Windows or the graphics driver sets on battery saves the battery: leave that one."
                } else {
                    ""
                };
                // G-08 (item 408, BC-3157): with the power source of the capped seconds read, a cap is raised only
                // for the capped time on mains power, which must hold the item's own share of the gaming time.
                let power =
                    refresh::laptop_power(ctx, ctx.inputs.telemetry.game_seconds.capped_power);
                if let Some(p) = power {
                    item.evidence
                        .push(refresh::power_evidence("frame rate capped", p));
                }
                let raise_allowed =
                    power.is_none_or(|p| p.mains as f64 >= DISPLAY_CAPPED_SHARE * a.seconds as f64);
                let battery_cap = |item: &mut TelemetryItem| {
                    if let Some(p) = power {
                        item.notes.push(format!(
                            "The frame rate was capped on battery in {} of the capped time with a power reading: {}, \
                             so Perfy gives no step to raise a cap there, and the capped time on mains power is too \
                             short for one.",
                            words::pct(p.battery_share().unwrap_or(0.0)),
                            refresh::BATTERY_BY_DESIGN
                        ));
                    }
                };
                // RD-08 (item 408): with the rate Windows ran the display at, the step sets the monitor's highest rate
                // when Windows ran it below; with the preferred mode only (no reading), the step is a check that
                // claims no running rate (REL-F02), and no gain is given against that mode either way (REL-F16).
                let set_refresh = |item: &mut TelemetryItem, m: f64| {
                    item.actions.push(match refresh {
                        Some(r) if r.running() => format!(
                            "{} the refresh rate to {m:.0} Hz in Settings, System, Display, Advanced display, where \
                             Windows offers that rate at your resolution: Windows ran the display at {:.0} Hz, and the \
                             monitor advertises up to {m:.0} Hz.",
                            if laptop {
                                "When the laptop is plugged in, set"
                            } else {
                                "Set"
                            },
                            r.hz
                        ),
                        _ => format!(
                            "If Windows runs the display below {m:.0} Hz, set it to {m:.0} Hz in Settings, System, \
                             Display, Advanced display, where Windows offers that rate at your resolution: the \
                             monitor advertises up to {m:.0} Hz."
                        ),
                    });
                    item.notes.push(if vrr_display {
                        format!(
                            "At the higher refresh rate, raise the game's frame cap to a few frames per second below \
                             it, so that the frame rate stays in the display's VRR range.{battery}"
                        )
                    } else {
                        format!(
                            "At the higher refresh rate, raise the game's frame cap to it or remove the cap: the cap \
                             holds the frame rate otherwise.{battery}"
                        )
                    });
                };
                // 384: the cap step for a frame rate below the refresh, worded as a condition when the frame rate is
                // the sessions' whole median (sessions stored before D-15): it covers their uncapped time too, so a
                // cap below the refresh is not shown. RD-08: the target is the rate Windows ran the display at; with
                // the preferred mode only, the rate Windows runs, which the step tells where to read.
                let plugged = if laptop {
                    " while the laptop is plugged in"
                } else {
                    ""
                };
                let target = match refresh {
                    Some(r) if r.running() => format!("{:.0} Hz", r.hz),
                    _ => "the refresh rate Windows runs the display at (Settings, System, Display, Advanced display)"
                        .to_owned(),
                };
                let raise_cap = || match refresh {
                    Some(r) if r.running() => {
                        // Item 458 (g): a cap is a frame rate, the display's refresh a rate in Hz.
                        let below =
                            format!("the display's {:.0} Hz, the rate Windows ran it at", r.hz);
                        if vrr_display {
                            format!(
                                "If the game or the graphics driver caps the frame rate below {below}{plugged}, raise \
                                 that cap to a few frames per second below {:.0} frames per second, which keeps the \
                                 frame rate in the display's VRR range",
                                r.hz
                            )
                        } else {
                            format!(
                                "If the game or the graphics driver caps the frame rate below {below}{plugged}, raise \
                                 that cap to {:.0} frames per second or remove it",
                                r.hz
                            )
                        }
                    }
                    _ => {
                        if vrr_display {
                            format!(
                                "If the game or the graphics driver caps the frame rate below {target}{plugged}, raise \
                                 that cap to a few frames per second below that rate, which keeps the frame rate in \
                                 the display's VRR range"
                            )
                        } else {
                            format!(
                                "If the game or the graphics driver caps the frame rate below {target}{plugged}, raise \
                                 that cap to that rate or remove it"
                            )
                        }
                    }
                };
                // The display purchase is an option of an information item, never advice (DEC-204); REL-F16: without
                // a frame rate drawn from the headroom.
                let display_option = |item: &mut TelemetryItem| {
                    if hz.is_some_and(|hz| hz >= 120.0) {
                        return;
                    }
                    item.notes.push(format!(
                        "An option, not advice: {}.",
                        display_purchase(res.as_deref())
                    ));
                    if edid_max.is_none() {
                        item.notes.push(
                            "Perfy did not read the highest refresh rate the monitor supports: check whether Windows \
                             offers a higher one (Settings, System, Display, Advanced display)."
                                .to_owned(),
                        );
                    }
                };
                let mut information = false;
                match (at_refresh, fps, refresh) {
                    (Some(true), Some(f), Some(r)) if fast_vrr && higher.is_none() => {
                        // The recommended VRR setup: nothing to change, nothing to buy. RD-08: unless Windows ran the
                        // display below the highest rate the monitor advertises (the next arm sets it).
                        item.notes.push(format!(
                            "The game already runs at {} (about {f:.0} frames per second {}), and the display has \
                             VRR: nothing to change.",
                            r.refresh_word(),
                            r.on()
                        ));
                        item.notes.push(no_gpu.to_owned());
                        information = true;
                    }
                    (Some(true), Some(f), Some(r)) => {
                        item.notes.push(no_gpu.to_owned());
                        match higher {
                            Some(m) => set_refresh(&mut item, m),
                            None => {
                                // 247 (DEC-204): vsync at the display's refresh is designed behaviour.
                                item.notes.push(format!(
                                    "The game runs at {} (about {f:.0} frames per second {}): this is how a frame cap \
                                     or vsync is meant to work.",
                                    r.refresh_word(),
                                    r.on()
                                ));
                                display_option(&mut item);
                                information = true;
                            }
                        }
                    }
                    (Some(false), Some(f), Some(_)) if of_capped => {
                        // D-15: the capped seconds' median is the frame rate the cap held: the step names it.
                        if raise_allowed {
                            let raise = if laptop {
                                "When the laptop is plugged in, raise"
                            } else {
                                "Raise"
                            };
                            item.actions.push(if vrr_display {
                                format!(
                                    "{raise} the frame cap that held the game at about {f:.0} frames per second, in \
                                     the game or the graphics driver, to a few frames per second below {target}, which \
                                     keeps the frame rate in the display's VRR range.{battery}"
                                )
                            } else {
                                format!(
                                    "{raise} the frame cap that held the game at about {f:.0} frames per second, in \
                                     the game or the graphics driver, to {target}, or remove it.{battery}"
                                )
                            });
                        } else {
                            battery_cap(&mut item);
                        }
                        item.notes.push(no_gpu.to_owned());
                    }
                    (Some(false), Some(f), Some(_)) => {
                        if raise_allowed {
                            item.actions.push(format!(
                                "{}: the sessions ran at a median {f:.0} frames per second.{battery}",
                                raise_cap()
                            ));
                        } else {
                            battery_cap(&mut item);
                        }
                        item.notes.push(no_gpu.to_owned());
                    }
                    _ => {
                        // The frame rate or the refresh rate is not known: the steps are worded as conditions.
                        item.notes.push(no_gpu.to_owned());
                        match higher {
                            Some(m) => set_refresh(&mut item, m),
                            None => {
                                if raise_allowed {
                                    item.actions.push(format!("{}.{battery}", raise_cap()));
                                } else {
                                    battery_cap(&mut item);
                                }
                                if !fast_vrr {
                                    display_option(&mut item);
                                }
                            }
                        }
                    }
                }
                // G-08: a cap withheld on battery can leave no step: the item is then information.
                information |= item.actions.is_empty();
                let item = if information {
                    finish_info(
                        item,
                        ctx.severity(Some(w), ResourceKind::Gpu).max(h),
                        conf,
                        false,
                        false,
                        met,
                    )
                } else {
                    // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
                    let recurred = recur(
                        &mut item,
                        &Recurrence::of(
                            &ctx.inputs.telemetry.days,
                            w,
                            "the frame rate was capped",
                            (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                            |d| day_state(d, State::Capped),
                        ),
                        met,
                    );
                    finish(
                        item,
                        ctx.severity(Some(w), ResourceKind::Gpu).max(h),
                        conf,
                        false,
                        recurred,
                    )
                };
                out.push(item);
            }
            None => {
                let mut item = TelemetryItem::new(
                    RuleKey::GameDisplay,
                    Some(w),
                    capped,
                    format!(
                        "The frame rate was capped in {} of {}, but the idle time in each frame was not measured, \
                         so Perfy cannot tell how much faster the game could run without the cap.",
                        words::pct(capped),
                        words::time_of(w, a.seconds, a.days.len())
                    ),
                );
                item.evidence.push(ev(
                    "label.state",
                    format!("frame rate capped {} of gaming time", words::pct(capped)),
                ));
                item.missing
                    .push("telemetry label.headroom (frame timing)".to_owned());
                // 247: a missing input is insufficient evidence, not an early signal that can never mature.
                let mut item = finish(item, DEFAULT_SEVERITY, conf, false, false);
                item.phase = Phase::InsufficientEvidence;
                item.notes
                    .retain(|n| n != PURCHASE_WAITS && n != PURCHASE_WAITS_RECURRENCE);
                item.summary = item.summary.replace(
                    words::certainty(false, false, ConfidenceClass::Low),
                    "Perfy cannot conclude without that measurement.",
                );
                out.push(item);
            }
        }
    }
    let vsync = a.share(a.tag_seconds(Tag::VsyncQuantised));
    // 249: inside a VRR display's range the display follows the frame rate, so a frame time near two refresh
    // periods (72 fps on a 144 Hz display) is not a vsync step: no item. RD-08: the sessions at the rate Windows ran.
    let in_vrr_range = vrr_range(inv, shown)
        .zip(median_fps(&gr.sessions).map(|(f, _)| f))
        .is_some_and(|((lo, hi), f)| f >= lo && f <= hi);
    if vsync >= VSYNC_SHARE && !in_vrr_range {
        let mut item = TelemetryItem::new(
            RuleKey::GameVsync,
            Some(w),
            vsync,
            format!(
                "Frames missed the display refresh and waited for the next one in {} of {}: with vsync on, a \
                 frame that is a little late is shown a whole refresh later, so the frame rate drops in steps.",
                words::pct(vsync),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.tags",
            format!(
                "frames held to the next refresh {} of gaming time",
                words::pct(vsync)
            ),
        ));
        // 249: the step follows what limited the frames: the GPU (graphics settings) or the processor (the settings
        // that load the main thread); a VRR display is turned on first.
        if vrr == Some(true) {
            item.actions.push(
                "Turn on variable refresh (FreeSync, G-SYNC Compatible or Adaptive-Sync) in the graphics driver's \
                 settings and in the display's menu: the display advertises it, and with it a late frame is shown \
                 when ready instead of a whole refresh later."
                    .to_owned(),
            );
        }
        let gpu_limited = a.dominant_seconds(kind(ResourceKind::Gpu));
        let cpu_limited = a
            .dominant_seconds(kind(ResourceKind::Cpu1T))
            .saturating_add(a.dominant_seconds(kind(ResourceKind::CpuAll)));
        item.evidence.push(ev(
            "label.role",
            format!(
                "GPU limited {}, processor limited {} of gaming time",
                words::pct(a.share(gpu_limited)),
                words::pct(a.share(cpu_limited))
            ),
        ));
        if gpu_limited >= cpu_limited || cpu_limited == 0 {
            item.actions.push(
                "Lower the graphics settings until frames stay within one refresh period."
                    .to_owned(),
            );
        }
        if a.share(cpu_limited) >= VSYNC_SHARE {
            // RD-08 (item 408): with the rate Windows ran the display at, the half rate is a number.
            let half = match gr.rate {
                Some(r) if r.running() => format!(
                    "at {:.0} frames per second, half the {:.0} Hz Windows ran the display at,",
                    r.hz / 2.0,
                    r.hz
                ),
                _ => "at half the refresh rate,".to_owned(),
            };
            item.actions.push(format!(
                "Where the processor limited the frames, lowering the resolution does not help. \
                 {CPU_SETTINGS_STEP} You can also cap the frame rate {half} which vsync then holds steadily."
            ));
        }
        if vrr != Some(true) {
            item.purchase = Some(Purchase {
                text: display_purchase(res.as_deref()),
                cost: Cost::Medium,
                status: PurchaseStatus::AfterFreeFixes,
            });
        }
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "frames were held to the next refresh",
                (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                |d| day_tag(d, Tag::VsyncQuantised),
            ),
            met,
        );
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Gpu),
            conf,
            false,
            recurred,
        ));
    }
    let vram_on = a.share(a.on_max(kind(ResourceKind::Vram)));
    let spill = a.share(a.tag_seconds(Tag::Spill));
    if vram_on >= VRAM_SHARE && spill >= SPILL_SHARE {
        let (state, recurring) = vram_state(a);
        let mut item = TelemetryItem::new(
            RuleKey::GameVram,
            Some(w),
            vram_on,
            format!(
                "Graphics memory (VRAM) was {state} in {} of {}, and the game's data spilled to system memory in {}: \
                 the GPU then waits for the slower system memory, which shows as stutter.",
                words::pct(vram_on),
                words::time_of(w, a.seconds, a.days.len()),
                words::pct(spill)
            ),
        );
        item.evidence.push(ev(
            "label.role.vram",
            format!(
                "graphics memory {state} {} of gaming time",
                words::pct(vram_on)
            ),
        ));
        item.evidence.push(ev(
            "label.tags",
            format!(
                "spilled to system memory {} of gaming time",
                words::pct(spill)
            ),
        ));
        // H1-10 (BC-1014): the background holders Perfy saw are named; nothing generic when it saw none.
        let ai_images: BTreeSet<String> = ctx
            .sessions(w)
            .iter()
            .flat_map(|s| s.top.iter())
            .filter(|(img, _)| crate::workload::is_inference_runtime(img))
            .map(|(img, _)| sanitize_image(img))
            .collect();
        match &ctx.inputs.telemetry.game_vram_holders {
            Some(holders) if !holders.is_empty() => {
                let shown: Vec<String> = holders
                    .iter()
                    .take(VRAM_HOLDERS_SHOWN)
                    .map(|h| {
                        format!(
                            "{} (up to {})",
                            sanitize_image(&h.image),
                            value::gib_text(h.peak_bytes)
                        )
                    })
                    .collect();
                item.actions.push(format!(
                    "Close the other programs that held graphics memory while you played, before starting the \
                     game: {}.",
                    shown.join(", ")
                ));
                for h in holders.iter().take(VRAM_HOLDERS_SHOWN) {
                    item.evidence.push(ev(
                        "gpu.proc.second.local",
                        format!(
                            "{} held up to {} of GPU memory in {} while you played",
                            sanitize_image(&h.image),
                            value::gib_text(h.peak_bytes),
                            words::count(h.sessions as usize, "session", "sessions")
                        ),
                    ));
                }
            }
            Some(_) => item.notes.push(
                "No other program held 2 GiB of graphics memory or more while you played: the game itself fills it."
                    .to_owned(),
            ),
            None if !ai_images.is_empty() => item.actions.push(format!(
                "Unload the local AI models before playing ({} ran during your games): {}; close other AI programs.",
                ai_images.into_iter().collect::<Vec<_>>().join(", "),
                words::UNLOAD_MODELS
            )),
            None => item.actions.push(
                "Close programs that hold graphics memory before playing (a browser with many tabs, a second game \
                 or launcher overlay, a local AI model)."
                    .to_owned(),
            ),
        }
        item.actions
            .push("Lower the texture quality or the resolution.".to_owned());
        // The hold (BC-3159) and REL-F03 (BC-3147): the game's measured GPU memory as evidence, no size and no
        // purchase; on a laptop the note says that its graphics chip cannot be replaced.
        game_vram_evidence(ctx, &mut item);
        item.notes.push(
            if gpu_on_laptop(ctx) {
                LAPTOP_NO_GPU_PURCHASE
            } else {
                VRAM_SIZE_HELD
            }
            .to_owned(),
        );
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                recurring,
                (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                |d| day_on_max(d, ResourceKind::Vram),
            ),
            met,
        );
        // DEC-206: the cause and the episodes, where the workload's episodes of the resource exist.
        with_cause_if_any(&mut item, ctx.inputs.telemetry, ResourceKind::Vram, |e| {
            e.workload == Some(w)
        });
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Vram),
            conf,
            false,
            recurred,
        ));
    }
    let gpu = a.share(a.dominant_seconds(kind(ResourceKind::Gpu)));
    if gpu >= GPU_SHARE && !display_holds && capped < DISPLAY_CAPPED_SHARE {
        // RD-08 (item 408): the sessions at the rate Windows ran the display at.
        let sessions = &gr.sessions;
        // 247 (AR-05), GAME-TARGET (274): the games of the GPU-bound sessions, by their stored game.
        let games = session_games(sessions, refresh::gpu_bound);
        let fps = median_fps(sessions);
        // RD-08 (BC-3146): the rate Windows ran the display at; without it the monitor's highest rate (the top of its
        // VRR range included), which bounds any rate Windows can run it at, else its preferred mode.
        let refresh = refresh::bound_rate(ctx, &gr);
        let rate = fps.map(|(f, _)| f).zip(refresh);
        // BC-3155 (item 408): each GPU-bound game's own median frame rate and GPU-bound share, not one median over
        // every game: a game below the median would be promised less than it can gain.
        let figures = refresh::per_game(sessions, refresh::gpu_bound);
        let at_refresh = refresh
            .and_then(|r| refresh::every_game_at(&figures, GPU_AT_REFRESH, r.hz))
            .is_some();
        let named = if games.is_empty() {
            String::new()
        } else {
            format!(" ({})", games.join(", "))
        };
        let outside = if capped > 0.0 {
            format!(", outside the {} of capped time", words::pct(capped))
        } else {
            String::new()
        };
        let pace = rate.map_or(String::new(), |(f, r)| {
            format!(", at a median {f:.0} frames per second {}", r.on())
        });
        // 384: from GPU_AT_REFRESH (90 %) of the refresh, not at it: a faster card still adds a few frames the
        // display can show, mostly in the heavier scenes below the median.
        let what = if at_refresh {
            format!(
                "the frame rate of each game is close to {} (at least {} of it), so a faster graphics card would \
                 add few frames the display can show, mostly in the heavier scenes",
                refresh.map_or("the display's refresh", |r| r.refresh_word()),
                words::pct(GPU_AT_REFRESH)
            )
        } else {
            "it was busy all of each frame, so the frame rate is what the GPU can draw at these settings".to_owned()
        };
        let mut item = TelemetryItem::new(
            RuleKey::GameGpu,
            Some(w),
            gpu,
            format!(
                "The GPU limited the game{named} in {} of {}{outside}{pace}: {what}.",
                words::pct(gpu),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.role.gpu",
            format!("GPU limited {} of gaming time", words::pct(gpu)),
        ));
        item.evidence.push(ev(
            "label.state",
            format!("frame rate capped {} of gaming time", words::pct(capped)),
        ));
        if let Some((f, n)) = fps {
            item.evidence.push(ev(
                "workload_session.fps_p50",
                format!(
                    "median {f:.0} frames per second over {}",
                    words::count(n, "session", "sessions")
                ),
            ));
        }
        if let Some(e) = refresh.and_then(|r| r.evidence(sessions.len())) {
            item.evidence.push(e);
        }
        item.evidence.extend(display_evidence(inv, shown, "mode"));
        if !games.is_empty() {
            item.evidence.push(ev(
                "workload_session.game",
                format!(
                    "{} of the GPU-bound sessions: {}",
                    if games.len() == 1 { "game" } else { "games" },
                    games.join(", ")
                ),
            ));
        }
        // REL-F03 (BC-3147): a laptop's graphics chip cannot be replaced: no purchase and no gain of a faster card.
        let laptop = gpu_on_laptop(ctx);
        if laptop {
            item.notes.push(LAPTOP_NO_GPU_PURCHASE.to_owned());
        }
        let item = if at_refresh {
            // 247 (DEC-204): a GPU-bound game close to the display's refresh is the GPU working as designed.
            item.notes.push(
                "Little to gain: the graphics card draws nearly every frame the display shows, and a faster one would \
                 mainly speed up the heavier scenes."
                    .to_owned(),
            );
            finish_info(
                item,
                ctx.severity(Some(w), ResourceKind::Gpu),
                conf,
                false,
                false,
                met,
            )
        } else {
            // BC-3150: the upscaler of the card that limited the game, not of the primary GPU.
            item.actions
                .push(upscaling_step(device::card_vendor(ctx, a, ResourceKind::Gpu)).to_owned());
            item.actions
                .push("Lower the most expensive graphics settings.".to_owned());
            // 247 (DEC-204): any faster card speeds up only the GPU-bound share of the time, and the display shows at
            // most its refresh rate: the gain is bounded by both, from measured data only. BC-3155 (item 408): per
            // game, from its own GPU-bound share and median frame rate; the largest bound, the game with the most to
            // gain, holds for every game.
            let best = refresh.and_then(|r| {
                figures
                    .iter()
                    .filter_map(|g| {
                        let f = g.fps.filter(|f| f.is_finite() && *f > 0.0)?;
                        let bound = (1.0 / (1.0 - g.gpu_share.clamp(0.0, 0.99)))
                            .min(r.hz / f)
                            .max(1.0);
                        Some((g, bound))
                    })
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(g, bound)| (g, bound, r))
            });
            match best {
                _ if laptop => {}
                Some((g, bound, r)) => {
                    let hz = r.hz;
                    let (whose, of) = match (&g.game, figures.len() > 1) {
                        (Some(name), true) => (
                            format!(" for the game with the most to gain, {name}"),
                            "of its time",
                        ),
                        (None, true) => (
                            " for the sessions with the most to gain".to_owned(),
                            "of their time",
                        ),
                        _ => (String::new(), "of the time"),
                    };
                    item.ceiling = words::gain(bound, bound, "frames per second").map(|gain| {
                        format!(
                            "With any faster graphics card: {gain}, an upper bound{whose}: the GPU limited {} {of} \
                             and the rest does not speed up, and {} shows at most {hz:.0} frames per second; the \
                             processor may limit sooner.",
                            words::pct(g.gpu_share),
                            r.display_shows()
                        )
                    });
                    if bound >= DISPLAY_GAIN_MIN {
                        item.purchase = Some(Purchase {
                            text: "a higher GPU tier".to_owned(),
                            cost: Cost::High,
                            status: PurchaseStatus::AfterFreeFixes,
                        });
                    } else {
                        item.notes.push(format!(
                            "No GPU purchase: a faster graphics card would give less than {} more frames per second.",
                            words::pct(DISPLAY_GAIN_MIN - 1.0)
                        ));
                    }
                }
                None => {
                    item.notes.push(
                        "No GPU purchase: without the games' frame rate or the display's refresh rate, Perfy \
                         cannot estimate the gain of a faster graphics card."
                            .to_owned(),
                    );
                    // Item 483: without a listed display for the game's monitor, its EDID cannot give the rate.
                    item.missing.push(format!(
                        "the sessions' frame rate (frame timing) or the display's refresh rate (agent \
                         session.display.refresh{})",
                        shown.map_or_else(String::new, |n| format!(
                            ", inventory display.{n}.mode"
                        ))
                    ));
                }
            }
            // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
            let recurred = recur(
                &mut item,
                &Recurrence::of(
                    &ctx.inputs.telemetry.days,
                    w,
                    "the GPU limited the game",
                    (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                    |d| day_dominant(d, ResourceKind::Gpu),
                ),
                met,
            );
            // DEC-206: the cause and the episodes, where the workload's episodes of the resource exist.
            with_cause_if_any(&mut item, ctx.inputs.telemetry, ResourceKind::Gpu, |e| {
                e.workload == Some(w)
            });
            finish(
                item,
                ctx.severity(Some(w), ResourceKind::Gpu),
                conf,
                false,
                recurred,
            )
        };
        out.push(item);
    }
    let cpu1t = a.share(a.dominant_seconds(kind(ResourceKind::Cpu1T)));
    if cpu1t >= CPU_1T_SHARE {
        let mis = a.share(a.tag_seconds(Tag::X3dMisplaced));
        let history = ctx.inputs.history;
        let parked = history
            .and_then(|h| h.x3d.as_ref())
            .and_then(|p| p.parked_share().map(|s| (p.other_ccd.clone(), s)));
        // M2: per misplaced game, over the seconds it had the foreground.
        let games = history
            .and_then(|h| h.game_listed.as_deref())
            .unwrap_or(&[]);
        let listed = listed_verdict(games);
        let d5 = ctx.day0(RuleId::D5);
        // H1-09 (BC-1014): the X3D steps only on a processor with V-Cache on one of two CCDs (D5 applies), or when
        // the placement data shows such a part.
        let x3d = matches!(
            d5,
            Some(Day0State::Advised | Day0State::Ok | Day0State::Watching { .. })
        ) || parked.is_some()
            || mis > 0.0
            || (d5 != Some(Day0State::NotApplicable)
                && ctx
                    .inv()
                    .get("cpu.name")
                    .is_some_and(|n| n.to_ascii_uppercase().contains("X3D")));
        let mut item = TelemetryItem::new(
            RuleKey::GameCpu1t,
            Some(w),
            cpu1t,
            format!(
                "One CPU thread limited the game in {} of {}: the game waited for its main thread while the other \
                 cores had time to spare.",
                words::pct(cpu1t),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.role.cpu_1t",
            format!("one thread limited {} of gaming time", words::pct(cpu1t)),
        ));
        if x3d {
            item.evidence.push(ev(
                "label.tags",
                format!(
                    "the game ran on the cores without V-Cache {} of gaming time",
                    words::pct(mis)
                ),
            ));
        }
        if let Some((ccd, share)) = &parked {
            item.evidence.push(ev(
                "cpu.parked",
                format!(
                    "{ccd} parked {} of the measured gaming time",
                    words::pct(*share)
                ),
            ));
        }
        for g in games.iter().take(GAMES_LISTED_SHOWN) {
            item.evidence.push(ev(
                "session.game_listed",
                format!(
                    "Windows listed {} as a game for {} and not for {} while it had the foreground",
                    sanitize::text(&g.image, 64),
                    words::duration(g.listed),
                    words::duration(g.not_listed)
                ),
            ));
        }
        let placed = parked
            .as_ref()
            .filter(|(_, share)| mis == 0.0 && *share >= X3D_PARKED_SHARE);
        if let Some((ccd, share)) = placed {
            // The V-Cache driver parked the other CCD and no second was misplaced: nothing to do.
            item.notes.push(format!(
                "The V-Cache CCD ran the game: {ccd} was parked {} of the game's time.",
                words::pct(*share)
            ));
        } else if !x3d {
            item.actions.push(CPU_SETTINGS_STEP.to_owned());
            item.notes.push(
                "Lowering the settings that load the main thread reduces its work; lowering the resolution or the \
                 other settings that load the graphics card does not. Beyond that, a CPU with faster cores or a larger \
                 cache raises this limit, and faster memory can help."
                    .to_owned(),
            );
        } else if mis > 0.0 {
            match listed {
                Listed::No => item.actions.push(GAME_BAR_STEP.to_owned()),
                Listed::Unknown => item.actions.push(GAME_BAR_CHECK.to_owned()),
                Listed::Yes => {}
            }
            // BC-3135 (item 411): the chain names what X3D configuration shows: its steps while it is advised, a check
            // while it has no conclusion; nothing when it found the configuration in place or does not apply.
            match d5 {
                Some(Day0State::Advised) => item.actions.push(D5_STEP.to_owned()),
                Some(Day0State::InsufficientEvidence) | None => {
                    item.actions.push(D5_CHECK.to_owned())
                }
                _ => {}
            }
            if item.actions.is_empty() {
                // BC-3135: "in place" only when X3D configuration says so.
                item.notes.push(
                    if matches!(d5, Some(Day0State::Ok | Day0State::Watching { .. })) {
                        "Windows lists the game as a game and the X3D configuration is in place, yet the cores \
                         without V-Cache ran the game."
                    } else {
                        "Windows lists the game as a game, yet the cores without V-Cache ran the game."
                    }
                    .to_owned(),
                );
            }
        } else {
            // BC-3135: while X3D configuration is advised, its steps; otherwise the check, as before.
            item.actions.push(if d5 == Some(Day0State::Advised) {
                D5_STEP.to_owned()
            } else {
                D5_CHECK.to_owned()
            });
            item.actions.push(GAME_BAR_CHECK.to_owned());
            // 384: no parking reading, or one below X3D_PARKED_SHARE: the note says which.
            item.notes.push(match &parked {
                Some((ccd, share)) => format!(
                    "Where the game ran is not known: the cores without V-Cache ({ccd}) were parked (put to sleep) in \
                     {} of the measured gaming time, and Perfy needs at least {} to tell that the V-Cache driver \
                     placed the game.",
                    words::pct(*share),
                    words::pct(X3D_PARKED_SHARE)
                ),
                None => "Where the game ran is not known: Perfy did not read which cores have the V-Cache, or whether \
                         the others were parked (put to sleep) while the game ran."
                    .to_owned(),
            });
        }
        if x3d && placed.is_none() {
            // ADVICE-ACTION: whatever the placement, the settings that load the main thread are a step of their own
            // (the X3D steps above come first).
            item.actions.push(CPU_SETTINGS_STEP.to_owned());
        }
        if !x3d {
            // CS-C5: the E-core step first on a hybrid part, the CCD-split note on two CCDs without V-Cache.
            cpu::cpu1t_family(ctx, a, &mut item);
        }
        // ADVICE-ACTION, REL-F02 and RD-08 (item 408, BC-3146): frames above the display's refresh are never shown
        // and still load the main thread, so a game that ran faster gets a frame cap at the rate Windows ran the
        // display at, never at the monitor's preferred mode (a 144 Hz monitor that prefers 60 Hz got "cap at 60 Hz"
        // for a game at 100 fps); when the monitor advertises a higher rate, the step raises the refresh first.
        if placed.is_none()
            && let Some(step) = frame_cap_step(ctx, &gr, vrr == Some(true))
        {
            item.actions.push(step);
        }
        if placed.is_none() && x3d {
            match d5 {
                Some(Day0State::Advised) => item.after.push("D5".to_owned()),
                Some(Day0State::InsufficientEvidence) | None => item.notes.push(
                    "The X3D configuration check has too little evidence; the configuration is not confirmed."
                        .to_owned(),
                ),
                _ => {}
            }
        }
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "one CPU thread limited the game",
                (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                |d| day_dominant(d, ResourceKind::Cpu1T),
            ),
            met,
        );
        let mut item = finish(
            item,
            ctx.severity(Some(w), ResourceKind::Cpu1T),
            conf,
            false,
            recurred,
        );
        if placed.is_some() {
            item.phase = Phase::Ok;
        }
        // DEC-206: the main-thread episodes of the game.
        with_cause(&mut item, ctx.inputs.telemetry, ResourceKind::Cpu1T, |e| {
            e.workload == Some(w)
        });
        out.push(item);
    }
    // CS-C4: the game on the E-cores of a hybrid processor.
    cpu::game_ecores(ctx, a, met, out);
    // #80: the graphics card at its board power limit (information).
    gpu::gpu_power(ctx, a, w, met, out);
    // H1-23 (BC-1010, BC-1014): a hard disk that limits ≥ 5 % of gaming, or a minute of stutter; the step names the
    // games and an NVMe drive only when the inventory has one.
    let hdd_seconds = a.dominant_seconds(hdd);
    let hdd_share = a.share(hdd_seconds);
    let stutter_disk = a.tag_seconds(Tag::StutterDisk);
    // 249: stutter while loading counts only when a hard disk limited some gaming seconds, or the game's own reads
    // were on a hard disk (a stored disk episode of a hard disk during GAME whose busiest programs include a game):
    // a hard disk elsewhere in the PC is not the game's. GAME-TARGET (274): the games are the sessions' stored games,
    // so a compiler's reads during a game are not the game's.
    let game_images: BTreeSet<String> = ctx
        .sessions(w)
        .iter()
        .filter_map(|s| game_name(s))
        .map(|i| i.to_ascii_lowercase())
        .collect();
    let game_reads = ctx.inputs.telemetry.episodes.iter().any(|e| {
        hdd(&e.resource)
            && e.workload == Some(w)
            && e.top
                .iter()
                .any(|(i, _)| game_images.contains(&sanitize_image(i).to_ascii_lowercase()))
    });
    let session_hdd = ctx
        .sessions(w)
        .iter()
        .any(|s| s.limiters.iter().any(|(r, n)| hdd(r) && *n > 0));
    if hdd_share >= HDD_SHARE
        || (stutter_disk >= STUTTER_DISK_SECONDS && (hdd_seconds > 0 || session_hdd || game_reads))
    {
        let names: BTreeSet<String> = a
            .dominant
            .iter()
            .filter(|(r, _)| hdd(r))
            .map(|(r, _)| r.name.clone())
            .collect();
        // GAME-TARGET (274): the games of the sessions the hard disk limited, by their stored game.
        let games: BTreeSet<String> = session_games(&ctx.sessions(w), |s| {
            s.limiters.iter().any(|(r, n)| hdd(r) && *n > 0)
        })
        .into_iter()
        .collect();
        let inv = ctx.inv();
        let disk = if names.is_empty() {
            "A hard disk".to_owned()
        } else {
            format!(
                "The hard disk {}",
                names.iter().cloned().collect::<Vec<_>>().join(", ")
            )
        };
        let mut item = TelemetryItem::new(
            RuleKey::GameDisk,
            Some(w),
            hdd_share.max(a.share(stutter_disk)),
            // 249: no "limited 0 %": a game that only stuttered while it read from the hard disk is told so.
            if hdd_seconds > 0 {
                format!(
                    "{disk} limited the game in {} of {}{}: the game waited for the disk.",
                    words::pct(hdd_share),
                    words::time_of(w, a.seconds, a.days.len()),
                    if stutter_disk > 0 {
                        format!(
                            ", with {} of stutter while it loaded data",
                            words::duration(stutter_disk)
                        )
                    } else {
                        String::new()
                    }
                )
            } else {
                format!(
                    "The game stuttered for {} while it loaded data during {}, and it read its data from a hard \
                     disk: the game waited for the disk.",
                    words::duration(stutter_disk),
                    words::time_of(w, a.seconds, a.days.len())
                )
            },
        );
        item.evidence.push(ev(
            "label.role.disk",
            format!("hard disk limited {} of gaming time", words::pct(hdd_share)),
        ));
        item.evidence.push(ev(
            "label.tags",
            format!(
                "stutter while loading from the disk {} while gaming",
                words::duration(stutter_disk)
            ),
        ));
        // 384: the games are named by their program file; the step moves their install folders, through the
        // launcher where it can (a folder moved by hand loses the launcher's registration).
        let what = if games.is_empty() {
            "Move the games installed on the hard disk".to_owned()
        } else {
            format!(
                "Move the install folders of these games ({})",
                games.into_iter().collect::<Vec<_>>().join(", ")
            )
        };
        let (target, first) = move_target(inv, "them");
        let launcher = "Use the launcher's own move option where it offers one (Steam does, in the game's \
                        Properties), so that the launcher still finds the game.";
        match first {
            // D-14: with every disk a hard disk there is no free step: the move needs a drive the PC does not have, so
            // the item's step is that purchase, and it stays advised through it (ADVICE-ACTION).
            Some(_) => {
                item.purchase = Some(Purchase {
                    text: GAME_SSD_PURCHASE.to_owned(),
                    cost: Cost::Medium,
                    status: PurchaseStatus::Advised,
                });
            }
            None => item.actions.push(format!("{what} {target}. {launcher}")),
        }
        // DEC-206: the game's episodes of a hard disk, or of a disk with stutter while loading.
        with_cause(&mut item, ctx.inputs.telemetry, ResourceKind::Disk, |e| {
            e.workload == Some(w) && (hdd(&e.resource) || e.tags.contains(Tag::StutterDisk))
        });
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "a hard disk limited the game or it stuttered while loading",
                (EVENT_DAY_SECONDS, RECURRENCE_DAYS),
                |d| day_hdd(d).max(day_tag(d, Tag::StutterDisk)),
            ),
            met,
        );
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Disk),
            conf,
            false,
            recurred,
        ));
    }
}

fn vr(ctx: &Ctx<'_>, a: &Agg, met: bool, out: &mut Vec<TelemetryItem>) {
    let w = Workload::Vr;
    let conf = a.confidence();
    let encoder = a.share(a.tag_seconds(Tag::EncoderBound));
    if encoder >= ENCODER_SHARE {
        let mut item = TelemetryItem::new(
            RuleKey::VrEncoder,
            Some(w),
            encoder,
            format!(
                "The GPU's video encoder limited VR streaming in {} of {}: the headset waited for the encoded \
                 frames, not for the GPU's drawing.",
                words::pct(encoder),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.tags",
            format!("video encoder limited {} of VR time", words::pct(encoder)),
        ));
        item.actions.push(
            "Lower the encode resolution or the bitrate in the streaming software (Meta Quest Link, Virtual Desktop \
             or Steam Link, for example), or choose another codec it offers."
                .to_owned(),
        );
        item.notes.push(
            "A faster GPU is not advised for an encoder limit: the encoder, not the drawing, sets the pace."
                .to_owned(),
        );
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "the video encoder limited VR streaming",
                (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                |d| day_tag(d, Tag::EncoderBound),
            ),
            met,
        );
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Gpu),
            conf,
            true,
            recurred,
        ));
    }
    let gpu = a.share(a.dominant_seconds(kind(ResourceKind::Gpu)));
    if gpu >= GPU_SHARE {
        let mut item = TelemetryItem::new(
            RuleKey::VrGpu,
            Some(w),
            gpu,
            format!(
                "The GPU limited VR in {} of {}: it was busy all of each frame, so the game renders only as many \
                 frames as the GPU can draw at this render resolution, and the VR runtime fills in the missing ones.",
                words::pct(gpu),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.role.gpu",
            format!("GPU limited {} of VR time", words::pct(gpu)),
        ));
        item.actions
            .push("Lower the VR render resolution or the headset refresh rate.".to_owned());
        // REL-F12 (BC-3152): no ceiling. It illustrated a GPU tier assumed 1.5 times as fast, an assumption and not a
        // measurement, which DEC-204 removed from GAME.gpu; VR has no frame rate to bound a gain with.
        if gpu_on_laptop(ctx) {
            // REL-F03 (BC-3147).
            item.notes.push(LAPTOP_NO_GPU_PURCHASE.to_owned());
        } else if encoder < ENCODER_SHARE {
            item.purchase = Some(Purchase {
                text: "a higher GPU tier".to_owned(),
                cost: Cost::High,
                status: PurchaseStatus::AfterFreeFixes,
            });
        } else {
            item.notes.push(
                "No GPU purchase while the video encoder limits streaming (see VR streaming encoder-bound).".to_owned(),
            );
        }
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "the GPU limited VR",
                (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                |d| day_dominant(d, ResourceKind::Gpu),
            ),
            met,
        );
        // DEC-206: the cause and the episodes, where the workload's episodes of the resource exist.
        with_cause_if_any(&mut item, ctx.inputs.telemetry, ResourceKind::Gpu, |e| {
            e.workload == Some(w)
        });
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Gpu),
            conf,
            true,
            recurred,
        ));
    }
    // #80: the graphics card at its board power limit (information).
    gpu::gpu_power(ctx, a, w, met, out);
    let air = a.tag_seconds(Tag::AirLink);
    let net = a.share(a.on_max(kind(ResourceKind::Net)));
    // D-17: the label rollups count the seconds in which the PC sent the stream over its own Wi-Fi while its network
    // link was busy near its capacity; the item fires on them. Rollups stored before (`None`) give two shares of the
    // whole VR time only, and the item keeps its former condition and wording (384, BC-3102).
    let both = a.overlaps.map(|o| o.air_link_net);
    let fires = match both {
        Some(n) => a.share(n) >= AIR_LINK_NET_SHARE,
        None => air > 0 && net >= AIR_LINK_NET_SHARE,
    };
    if fires {
        let mut item = match both {
            Some(n) => TelemetryItem::new(
                RuleKey::VrAirLink,
                Some(w),
                a.share(n),
                format!(
                    "The PC sent the VR stream over its own Wi-Fi for {} during {}, and its network link was busy \
                     near its capacity in {} of that time: with both the PC and the headset on Wi-Fi, each frame \
                     crosses the radio link twice and reaches the headset late.",
                    words::duration(air),
                    words::time_of(w, a.seconds, a.days.len()),
                    words::pct(WholeUse::share_of(n, air))
                ),
            ),
            None => TelemetryItem::new(
                RuleKey::VrAirLink,
                Some(w),
                net,
                format!(
                    "The PC sent the VR stream over its own Wi-Fi for {} during {}, and its network link was busy \
                     near its capacity in {} of the VR time: with both the PC and the headset on Wi-Fi, each frame \
                     crosses the radio link twice and reaches the headset late.",
                    words::duration(air),
                    words::time_of(w, a.seconds, a.days.len()),
                    words::pct(net)
                ),
            ),
        };
        item.evidence.push(ev(
            "label.tags",
            format!(
                "VR stream sent over the PC's Wi-Fi {} during VR",
                words::duration(air)
            ),
        ));
        item.evidence.push(ev(
            "label.role.net",
            format!("network link busy {} of VR time", words::pct(net)),
        ));
        if let Some(n) = both {
            item.evidence.push(ev(
                "label.tags",
                format!(
                    "VR stream sent over the PC's Wi-Fi while the network link was busy {} during VR ({} of VR time)",
                    words::duration(n),
                    words::pct(a.share(n))
                ),
            ));
        }
        item.actions.push(
            "Connect the PC to the router by cable, so that only the headset uses Wi-Fi."
                .to_owned(),
        );
        item.actions.push(
            "Connect the headset to the router's 5 GHz band, or to 6 GHz if both the headset and the router support \
             Wi-Fi 6E, with the router in the same room as the headset."
                .to_owned(),
        );
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "the network link was busy while the PC streamed VR over Wi-Fi",
                (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                // D-17: the counted overlap; before it, the smaller of the two counts (an upper bound of it).
                |d| match (both, d.overlaps) {
                    (Some(_), Some(o)) => o.air_link_net,
                    _ => day_on_max(d, ResourceKind::Net).min(day_tag(d, Tag::AirLink)),
                },
            ),
            met,
        );
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Net),
            conf,
            true,
            recurred,
        ));
    }
}

/// Seconds-weighted share of `image` in the CPU time of the sessions.
fn image_share(sessions: &[&SessionSummary], image: &str) -> f64 {
    let total: f64 = sessions.iter().map(|s| f64::from(s.seconds)).sum();
    if total <= 0.0 {
        return 0.0;
    }
    sessions
        .iter()
        .map(|s| {
            f64::from(s.seconds)
                * s.top
                    .iter()
                    .filter(|(i, _)| i.eq_ignore_ascii_case(image))
                    .map(|(_, v)| *v)
                    .sum::<f64>()
        })
        .sum::<f64>()
        / total
}

/// The CPU purchase of an all-core item (BUILD.cpu, RENDER.cpu): the CPU line-up fact when it is valid, else the
/// purchase category of the processor's family (CS-F03, N3A-F04).
fn cpu_line_up(ctx: &Ctx<'_>, item: &mut TelemetryItem, x: f64, limited: bool) {
    let name = ctx.inv().get("cpu.name").unwrap_or("");
    match ctx
        .inputs
        .facts
        .cpus
        .iter()
        .find(|f| !f.value.cpu.is_empty() && name.contains(&f.value.cpu))
    {
        Some(f) if f.valid_on(ctx.today) => {
            item.notes
                .push(format!("{} {}", f.value.line_up, f.value.socket));
            item.notes.push(
                "No CPU purchase is advised: wait for the next generation on the same socket."
                    .to_owned(),
            );
            item.sources
                .push(format!("fact cpu line-up: {}", f.provenance()));
        }
        Some(f) => {
            // T4-31: "fact" is Perfy's word for its data file, not the user's.
            item.notes.push(format!(
                "Perfy's processor line-up data for this socket expired on {}, so no CPU purchase is advised from it.",
                f.expires()
            ));
        }
        None => {
            item.missing
                .push("fact: CPU line-up for this CPU".to_owned());
            // CS-F03, N3A-F04: the purchase category of the processor's family, never a model, and only when a
            // processor with more cores fits the same socket.
            cpu::build_purchase(ctx, item, x, limited);
        }
    }
}

fn build(ctx: &Ctx<'_>, a: &Agg, met: bool, out: &mut Vec<TelemetryItem>) {
    let w = Workload::Build;
    let conf = a.confidence();
    let sessions = ctx.sessions(w);
    let defender = image_share(&sessions, "MsMpEng.exe");
    if defender >= DEFENDER_SHARE {
        let mut item = TelemetryItem::new(
            RuleKey::BuildDefender,
            Some(w),
            defender,
            format!(
                "Defender (MsMpEng.exe) used {} of the CPU time during {}: likely the scans of each file the compiler \
                 reads or writes, which the build waits for.",
                words::pct(defender),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "workload_session.top",
            format!(
                "MsMpEng.exe {} of CPU time over {}",
                words::pct(defender),
                words::count(sessions.len(), "build session", "build sessions")
            ),
        ));
        // 249 (AR-09): the Dev Drive first, with the package caches; exclusions only when a Dev Drive is not possible,
        // scoped, with what they cost and how to undo them.
        // T4-32: the preconditions that decide whether a Dev Drive is possible (Microsoft Learn, "Set up a Dev Drive
        // on Windows 11").
        item.actions.push(
            "Create a Dev Drive (Settings, System, Storage, Advanced storage settings, Disks & volumes, Create Dev \
             Drive; it needs administrator rights and at least 50 GB of free space, and an existing drive cannot be \
             converted) and put the source trees, the build outputs and the package caches on it: the Cargo registry, \
             the NuGet packages folder and the npm cache, each moved with its tool's cache setting. Defender scans a \
             Dev Drive in performance mode, after a file is opened instead of before."
                .to_owned(),
        );
        item.actions.push(
            "Only if a Dev Drive is not possible: add Defender folder exclusions for the project folders only \
             (Windows Security, Virus & threat protection, Manage settings, Exclusions), never a drive root, %TEMP%, \
             Downloads or a process. Files in an excluded folder are not scanned at all, so exclude only folders \
             whose content you trust; to undo, remove the exclusion from the same list."
                .to_owned(),
        );
        item.notes
            .push("Perfy never advises disabling Defender: it protects the PC.".to_owned());
        item.notes.push(
            "Defender's time is likely the scans of the files the builds read and write; a scheduled scan that ran \
             during a build counts too, and Perfy does not tell them apart."
                .to_owned(),
        );
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of_sessions(
                &sessions,
                "builds ran with Defender at 10 % of their CPU time or more",
                (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                |s| image_share(&[s], "MsMpEng.exe") >= DEFENDER_SHARE,
            ),
            met,
        );
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::CpuAll),
            conf,
            false,
            recurred,
        ));
    }
    let cpu1t_seconds = a.dominant_seconds(kind(ResourceKind::Cpu1T));
    let cpu1t = a.share(cpu1t_seconds);
    if cpu1t >= CPU_1T_SHARE {
        let is_linker = |i: &str| LINKERS.iter().any(|l| i.eq_ignore_ascii_case(l));
        let linkers: BTreeSet<String> = sessions
            .iter()
            .flat_map(|s| s.top.iter())
            .filter(|(i, _)| is_linker(i))
            .map(|(i, _)| i.clone())
            .collect();
        // 249 (AR-06): the single-thread seconds belong to the busiest thread's program, from the CPU_1T episodes'
        // top lists (the busiest thread's image); linking only when linkers hold most of them.
        let t = ctx.inputs.telemetry;
        let (mut linked, mut attributed) = (0.0f64, 0.0f64);
        let mut images: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
        for e in t.episodes.iter().filter(|e| {
            e.resource.kind == ResourceKind::Cpu1T && e.workload == Some(w) && !e.top.is_empty()
        }) {
            let secs = (e.end.micros_since(e.start).max(0) / 1_000_000) as f64;
            for (image, share) in e.top.iter().filter(|(_, s)| s.is_finite()) {
                let s = secs * share.clamp(0.0, 1.0);
                attributed += s;
                if is_linker(image) {
                    linked += s;
                }
                *images.entry(sanitize_image(image)).or_default() += s;
            }
        }
        let link_phase = attributed > 0.0 && linked >= LINK_ATTRIBUTED_SHARE * attributed;
        let mut busiest: Vec<(String, f64)> = images.into_iter().collect();
        busiest.sort_by(|x, y| y.1.total_cmp(&x.1).then_with(|| x.0.cmp(&y.0)));
        let named: Vec<String> = busiest
            .iter()
            .take(3)
            .map(|(i, s)| {
                format!(
                    "{i} {}",
                    words::pct((s / attributed.max(1.0)).clamp(0.0, 1.0))
                )
            })
            .collect();
        let builds = sessions.len().max(1);
        let per_build = cpu1t_seconds
            .checked_div(u64::try_from(builds).unwrap_or(u64::MAX).max(1))
            .unwrap_or(0);
        let mut item = TelemetryItem::new(
            RuleKey::BuildLink,
            Some(w),
            cpu1t,
            format!(
                "One CPU thread limited compiling in {} of {}, about {} per build on average over {}: {} ran on one \
                 core while the others waited.",
                words::pct(cpu1t),
                words::time_of(w, a.seconds, a.days.len()),
                words::duration(per_build),
                words::count(builds, "build", "builds"),
                if link_phase {
                    "the link step"
                } else {
                    "serial steps"
                }
            ),
        );
        if !link_phase {
            item.title = Some(SERIAL_STEPS_TITLE);
        }
        item.evidence.push(ev(
            "label.role.cpu_1t",
            format!("one thread limited {} of compiling time", words::pct(cpu1t)),
        ));
        if attributed > 0.0 {
            item.evidence.push(ev(
                "episode.top",
                format!(
                    "busiest thread's program in the single-thread episodes: {}",
                    named.join(", ")
                ),
            ));
        } else {
            item.notes.push(
                "Which program ran the single thread is not recorded for these builds: the step cannot be named \
                 as linking."
                    .to_owned(),
            );
        }
        // T4-27: a sentence with its verb, so that the bound bounds something. REL-F04 (BC-3148): its kind first.
        item.ceiling = Some(format!(
            "An upper bound: a faster serial step saves at most the single-thread time of each build, measured at \
             about {} on average; the rest of the build does not change.",
            words::duration(per_build)
        ));
        // H1-17 (BC-1014): lld is advised only when the builds do not use it already.
        let lld: Vec<&String> = linkers
            .iter()
            .filter(|l| !l.eq_ignore_ascii_case("link.exe"))
            .collect();
        if !linkers.is_empty() {
            item.evidence.push(ev(
                "workload_session.top",
                format!(
                    "linkers among the busiest programs: {}",
                    linkers.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
            ));
        }
        // 249: no linker step when the single thread is not shown to be the linker's.
        if link_phase && lld.is_empty() {
            // T4-28: where each linker is set. Names with an underscore and "=" in TOML are refused by the wording
            // check (`words::problems`), so the settings are named in words.
            item.actions.push(
                "Link with lld-link (C/C++; CMake 3.29 or later: the linker type LLD) or rust-lld (Rust: rust-lld.exe \
                 as the linker of the target in Cargo's configuration file)."
                    .to_owned(),
            );
        } else if link_phase {
            item.notes.push(format!(
                "The builds already link with {}: the linker is already a fast one.",
                lld.iter()
                    .map(|l| l.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        // 272: the steps follow a measured Rust workspace (PROGRESS row 270): development builds already had no LTO
        // and 256 codegen units, and the serial time was single crates compiling in one rustc each; less debug
        // information cut a full build by a third. So the timing report comes first, then the settings that shorten
        // each serial step; LTO is named only as a setting to keep off.
        let rustc_leads = busiest
            .first()
            .is_some_and(|(i, _)| i.eq_ignore_ascii_case("rustc.exe"));
        if rustc_leads {
            item.actions.push(
                "Run cargo build --timings: its report shows which crates the other cores wait for.".to_owned(),
            );
            // BC-3116: `words::problems` reads " = " as a formula and "profile.dev" as a key; the setting in words.
            item.actions.push(
                "For development builds, set debug to \"line-tables-only\" in the dev profile of Cargo.toml and keep \
                 LTO off: each serial step then generates and links less."
                    .to_owned(),
            );
            // T4-29: unit-test modules are compiled by cargo test only.
            item.actions.push(
                "A crate compiles in one rustc process: splitting a crate the others wait for lets its parts compile \
                 in parallel; for test builds (cargo test), moving its large test modules into integration tests \
                 does the same."
                    .to_owned(),
            );
        } else {
            item.actions.push(
                "Find the step the other cores wait for in the build tool's timing report (for example cargo build \
                 --timings, or the build log of Ninja or MSBuild)."
                    .to_owned(),
            );
            item.actions.push(
                "For development builds, keep link-time optimisation off and the debug information minimal."
                    .to_owned(),
            );
        }
        // 272: the scanner on the busiest thread points at the Defender item's Dev Drive step.
        if let Some((_, s)) = busiest
            .iter()
            .find(|(i, _)| i.eq_ignore_ascii_case("MsMpEng.exe"))
        {
            let share = (s / attributed.max(1.0)).clamp(0.0, 1.0);
            if share >= DEFENDER_THREAD_SHARE {
                item.notes.push(format!(
                    "Microsoft Defender's scanner (MsMpEng.exe) ran {} of the single-thread time: a Dev Drive for \
                     the sources and the build output lets it scan less (see Defender scanning during builds).",
                    words::pct(share)
                ));
            }
        }
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "one CPU thread limited compiling",
                (LINK_DAY_SECONDS, RECURRENCE_DAYS),
                |d| day_dominant(d, ResourceKind::Cpu1T),
            ),
            met,
        );
        // DEC-206: the cause and the episodes, where the workload's episodes of the resource exist.
        with_cause_if_any(&mut item, ctx.inputs.telemetry, ResourceKind::Cpu1T, |e| {
            e.workload == Some(w)
        });
        // 249: at most medium: which build step ran the thread is inferred from the busiest programs.
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Cpu1T),
            conf,
            true,
            recurred,
        ));
    }
    let cpu = a.share(a.dominant_seconds(kind(ResourceKind::CpuAll)));
    if cpu >= BUILD_CPU_SHARE {
        let mut item = TelemetryItem::new(
            RuleKey::BuildCpu,
            Some(w),
            cpu,
            format!(
                "All CPU cores were busy and limited compiling in {} of {}: the build used the whole processor, as \
                 a parallel build is designed to.",
                words::pct(cpu),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.role.cpu_all",
            format!("all cores limited {} of compiling time", words::pct(cpu)),
        ));
        // 247 (DEC-204, AR-06): the compiler-cache step only when a compiler and no cache are among the busiest
        // programs of the builds; otherwise an all-core build is designed behaviour, information.
        let top: BTreeSet<String> = sessions
            .iter()
            .flat_map(|s| s.top.iter())
            .map(|(i, _)| sanitize_image(&i.to_ascii_lowercase()))
            .collect();
        let compilers: Vec<&str> = COMPILERS
            .iter()
            .copied()
            .filter(|c| top.contains(*c))
            .collect();
        let caches: Vec<&str> = COMPILER_CACHES
            .iter()
            .copied()
            .filter(|c| top.contains(*c))
            .collect();
        if !caches.is_empty() {
            item.notes.push(format!(
                "A compiler cache already runs during the builds: {}.",
                caches.join(", ")
            ));
        } else if !compilers.is_empty() {
            item.evidence.push(ev(
                "workload_session.top",
                format!(
                    "compilers among the busiest programs, no compiler cache among them: {}",
                    compilers.join(", ")
                ),
            ));
            // T4-08 (BC-3117): the busiest programs keep only those with 5 % or more of a session's CPU time, which a
            // cache's own process rarely reaches, so its absence there is not a reading; and the caches named follow
            // the compilers (only sccache wraps rustc).
            item.actions.push(format!(
                "Use a compiler cache for repeated builds ({}): none was among the programs with 5 % or more of the \
                 builds' CPU time, so Perfy cannot tell whether one is in use; skip this step if it is.",
                compiler_caches(&compilers)
            ));
        }
        // The processor's own limits in the build time reduce what more cores give.
        let limited = [
            Tag::ThermalLimit,
            Tag::Pl1Limit,
            Tag::Pl2Limit,
            Tag::PptLimit,
            Tag::ProbablePowerLimit,
        ]
        .iter()
        .any(|t| a.tag_seconds(*t) > 0);
        cpu_line_up(ctx, &mut item, cpu, limited);
        let item = if item.actions.is_empty() {
            finish_info(
                item,
                ctx.severity(Some(w), ResourceKind::CpuAll),
                conf,
                false,
                false,
                met,
            )
        } else {
            // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
            let recurred = recur(
                &mut item,
                &Recurrence::of(
                    &ctx.inputs.telemetry.days,
                    w,
                    "every core limited compiling",
                    (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                    |d| day_dominant(d, ResourceKind::CpuAll),
                ),
                met,
            );
            // DEC-206: the cause and the episodes, where the workload's episodes of the resource exist.
            with_cause_if_any(&mut item, ctx.inputs.telemetry, ResourceKind::CpuAll, |e| {
                e.workload == Some(w)
            });
            finish(
                item,
                ctx.severity(Some(w), ResourceKind::CpuAll),
                conf,
                false,
                recurred,
            )
        };
        out.push(item);
    }
    let vm_cap = a.tag_seconds(Tag::VmAtCap);
    if vm_cap >= VM_AT_CAP_SECONDS {
        // 249 (AR-06): vmmemwsl is WSL's virtual machine; vmmem is a Hyper-V one (Windows Sandbox, Docker, another
        // VM, or WSL on Windows builds before vmmemwsl). The cap compared with is WSL's default, half of the RAM:
        // the service reads the hash of .wslconfig, not its memory line. T4-09 (BC-3118): the tag adds up the working
        // sets of every virtual machine, so the texts name the one seen among the busiest programs, or none.
        let wsl = image_share(&sessions, "vmmemwsl.exe");
        let vmmem = image_share(&sessions, "vmmem.exe");
        let vm_kind = if wsl > 0.0 {
            VmKind::Wsl
        } else if vmmem > 0.0 {
            VmKind::Other
        } else {
            VmKind::Unknown
        };
        // T4-10 (BC-3118): the builds ran in a virtual machine only when it held at least WSL_BUILD_SHARE of their CPU
        // time; otherwise they ran on Windows, and the machine's memory matters only as memory the build cannot use.
        let native = wsl.max(vmmem) < WSL_BUILD_SHARE;
        // The host itself short of memory: a higher cap would take more from it, and a native build waits for it.
        let host_pressure = a.share(
            a.on_seconds(kind(ResourceKind::Mem))
                .max(a.on_seconds(kind(ResourceKind::Commit))),
        );
        let what = match vm_kind {
            VmKind::Wsl if vmmem > 0.0 => {
                "The WSL virtual machine and a Hyper-V one (vmmem) together"
            }
            VmKind::Wsl => "The WSL virtual machine",
            VmKind::Other => {
                "A Hyper-V virtual machine (vmmem: Windows Sandbox, Docker or another)"
            }
            VmKind::Unknown => "Virtual machines",
        };
        let dur = words::duration(vm_cap);
        let summary = match vm_kind {
            VmKind::Unknown if native => format!(
                "{what} held about half of the RAM together for {dur} while a Windows build ran (which one is not \
                 recorded): memory they hold is not available to the build."
            ),
            VmKind::Wsl | VmKind::Unknown if native => format!(
                "{what} held about half of the RAM for {dur} while a Windows build ran: memory {} not \
                 available to the build.",
                // Item 447: two virtual machines hold it together.
                if vmmem > 0.0 {
                    "they hold is"
                } else {
                    "it holds is"
                }
            ),
            // REL-F19 (BC-3156): half of the RAM is WSL's cap only without a memory line in .wslconfig, which Perfy
            // does not read: the summary says so instead of calling it the cap.
            VmKind::Wsl | VmKind::Unknown => format!(
                "{what} used about half of the RAM for {dur} while compiling: half of the RAM is WSL's memory cap \
                 unless .wslconfig sets another, and at its cap WSL frees memory or swaps, which slows what runs in it."
            ),
            VmKind::Other => {
                format!("{what} used about half of the RAM for {dur} while compiling.")
            }
        };
        let mut item = TelemetryItem::new(RuleKey::BuildVmCap, Some(w), a.share(vm_cap), summary);
        if vm_kind != VmKind::Wsl {
            item.title = Some(VM_HALF_RAM_TITLE);
        }
        item.evidence.push(ev(
            "label.tags",
            format!("virtual machines at half of the RAM {dur} while compiling"),
        ));
        item.evidence.push(ev(
            "workload_session.top",
            format!(
                "vmmemwsl.exe {} and vmmem.exe {} of the builds' CPU time",
                words::pct(wsl),
                words::pct(vmmem)
            ),
        ));
        item.notes.push(
            "Perfy adds up the memory of every virtual machine (vmmemwsl.exe and vmmem.exe) and compares the total \
             with half of the RAM."
                .to_owned(),
        );
        // The cap matters only to a build that runs in WSL; a Windows build is told to shut WSL down.
        if vm_kind != VmKind::Other && !native {
            item.notes.push(
                "Perfy does not read the memory line of .wslconfig (only the file's hash): the cap it compares with \
                 is WSL's default, half of the RAM."
                    .to_owned(),
            );
        }
        let config = ctx.inv().get("wsl.config");
        if let Some(c) = config {
            item.evidence.push(Evidence::inventory("wsl.config", c));
        }
        let info = |mut item: TelemetryItem, note: String, out: &mut Vec<TelemetryItem>| {
            item.notes.push(note);
            out.push(finish_info(
                item,
                ctx.severity(Some(w), ResourceKind::Commit),
                conf,
                false,
                false,
                met,
            ));
        };
        if vm_kind == VmKind::Other {
            info(
                item,
                "WSL's cap does not apply to this virtual machine: its memory is set in its own settings (Hyper-V \
                 Manager, Docker's or Windows Sandbox's configuration)."
                    .to_owned(),
                out,
            );
            return;
        }
        if native {
            // T4-10: memory the machine holds slows a Windows build only when Windows was short of memory.
            if host_pressure < MEM_SHARE {
                info(
                    item,
                    "Windows was not short of memory while compiling, so the virtual machine's memory did not slow \
                     the build."
                        .to_owned(),
                    out,
                );
                return;
            }
            item.evidence.push(ev(
                "label.role.mem",
                format!(
                    "Windows short of memory {} of the compiling time",
                    words::pct(host_pressure)
                ),
            ));
            // A native build gains nothing from a higher cap: it takes memory from the build.
            item.actions.push(if vm_kind == VmKind::Wsl {
                "Shut WSL down when you are not using it (wsl --shutdown in a terminal): its memory then returns to \
                 Windows for the build. Do not raise its cap: that would take memory from the build."
                    .to_owned()
            } else {
                "Shut down the virtual machines you are not using while compiling (WSL: wsl --shutdown in a \
                 terminal; Windows Sandbox or Docker Desktop: close them): their memory then returns to Windows for \
                 the build."
                    .to_owned()
            });
        } else if host_pressure >= MEM_SHARE {
            info(
                item,
                format!(
                    "Windows itself was short of memory in {} of the compiling time: a higher cap would take more \
                     memory from it.",
                    words::pct(host_pressure)
                ),
                out,
            );
            return;
        }
        // H1-07 (BC-1011): the step follows the file's state, and gives a size when the RAM is known. T4-33: WSL reads
        // the file when its virtual machine starts.
        const RESTART: &str =
            " Then run wsl --shutdown in a terminal: WSL reads the file when it starts again.";
        let ram = installed_memory(ctx.inv()).map(|m| m.bytes / GIB);
        item.actions.extend((!native).then(|| {
            let step = match (config, ram) {
                (Some("absent"), Some(r)) if r >= 8 => format!(
                    "Create %USERPROFILE%\\.wslconfig with a [wsl2] section and the line memory={}GB: without the \
                     file the cap is half of the RAM ({} GiB); this raises it and leaves a quarter of the RAM to \
                     Windows.",
                    r.saturating_mul(3) / 4,
                    r / 2
                ),
                (Some("absent"), _) => "Create %USERPROFILE%\\.wslconfig with a [wsl2] section and a memory line \
                                        above half of the RAM: without the file the cap is half of the RAM."
                    .to_owned(),
                // OEM-SR-02 (BC-2880): "Raise" only when the value shows a file; any other value (not checked, no
                // user profile, a network profile, no value) shows neither, so the step covers both cases. REL-F19
                // (BC-3156): Perfy does not read the file's memory line, so the step holds whether the file sets one
                // or not, and never lowers a higher one.
                (Some(c), Some(r)) if wslconfig_shows_file(c) && r >= 8 => format!(
                    "Check the [wsl2] section of %USERPROFILE%\\.wslconfig (Perfy reads only the file's hash, not its \
                     value): without a memory line WSL's cap is half of the RAM ({} GiB). If the builds in WSL need \
                     more and the line is missing or lower, set memory={}GB, which leaves a quarter of the RAM to \
                     Windows.",
                    r / 2,
                    r.saturating_mul(3) / 4
                ),
                (Some(c), _) if wslconfig_shows_file(c) => "Check the [wsl2] section of %USERPROFILE%\\.wslconfig \
                    (Perfy reads only the file's hash, not its value): without a memory line WSL's cap is half of the \
                    RAM. If the builds in WSL need more and the line is missing or lower than three quarters of the \
                    RAM, set it to three quarters, which leaves a quarter of the RAM to Windows."
                    .to_owned(),
                (_, Some(r)) if r >= 8 => format!(
                    "Create or edit %USERPROFILE%\\.wslconfig so that its [wsl2] section has the line memory={}GB, \
                     unless it already sets that much or more (Perfy did not check whether the file exists or what it \
                     sets): without a memory line WSL's cap is half of the RAM ({} GiB), and this line leaves a quarter \
                     of the RAM to Windows.",
                    r.saturating_mul(3) / 4,
                    r / 2
                ),
                _ => "Create or edit %USERPROFILE%\\.wslconfig so that its [wsl2] section has a memory line of three \
                      quarters of the RAM, unless it already sets that much or more (Perfy did not check whether the \
                      file exists or what it sets): without a memory line WSL's cap is half of the RAM, and that line \
                      leaves a quarter of the RAM to Windows."
                    .to_owned(),
            };
            format!("{step}{RESTART}")
        }));
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "the virtual machines held about half of the RAM",
                (EVENT_DAY_SECONDS, RECURRENCE_DAYS),
                |d| day_tag(d, Tag::VmAtCap),
            ),
            met,
        );
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Commit),
            conf,
            false,
            recurred,
        ));
    }
}

// BUILD.cpu (T4-08): the compiler caches that wrap the compilers found ([`COMPILERS`]): sccache, ccache and buildcache
/// for C and C++, sccache alone for rustc, sccache or ccache for nvcc (each tool's documentation): "sccache, ccache or
/// buildcache", "sccache for rustc.exe", "sccache, ccache or buildcache for C and C++; sccache for rustc.exe".
fn compiler_caches(compilers: &[&str]) -> String {
    let c_like = compilers
        .iter()
        .any(|c| *c != "rustc.exe" && *c != "nvcc.exe");
    let groups: Vec<(&str, &str)> = [
        (c_like, "sccache, ccache or buildcache", "C and C++"),
        (compilers.contains(&"rustc.exe"), "sccache", "rustc.exe"),
        (
            compilers.contains(&"nvcc.exe"),
            "sccache or ccache",
            "nvcc.exe",
        ),
    ]
    .into_iter()
    .filter(|(found, _, _)| *found)
    .map(|(_, caches, what)| (caches, what))
    .collect();
    match groups.as_slice() {
        [(caches, "C and C++")] => (*caches).to_owned(),
        _ => groups
            .iter()
            .map(|(caches, what)| format!("{caches} for {what}"))
            .collect::<Vec<_>>()
            .join("; "),
    }
}

/// BUILD.vmcap (249): the virtual machine the `vm_at_cap` seconds come from, by the builds' busiest programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VmKind {
    /// `vmmemwsl`: WSL's virtual machine.
    Wsl,
    /// `vmmem` only: a Hyper-V virtual machine (Windows Sandbox, Docker, another), or WSL on an older Windows build.
    Other,
    /// Neither among the busiest programs.
    Unknown,
}

/// BUILD.vmcap (249): a virtual machine with at least this share of the builds' CPU time runs the builds [P].
pub const WSL_BUILD_SHARE: f64 = 0.10;

/// Whether a `wsl.config` value shows that a `.wslconfig` file exists: its hash, or a file Perfy found but did not
/// read (`unreadable`, `too large`). `absent`, `not checked`, `no user profile`, `network path: not checked` and any
/// other value do not (sensors.md, inventory keys).
fn wslconfig_shows_file(value: &str) -> bool {
    value.starts_with("sha256:") || value == "unreadable" || value == "too large"
}

/// The smallest VRAM class (GB) holding `bytes`, else `None` (larger than 48 GB).
pub fn vram_class_gb(bytes: f64) -> Option<u64> {
    VRAM_CLASSES_GB
        .iter()
        .copied()
        .find(|gb| bytes <= *gb as f64 * GIB as f64)
}

fn ai(ctx: &Ctx<'_>, a: &Agg, met: bool, out: &mut Vec<TelemetryItem>) {
    let w = Workload::Ai;
    let conf = a.confidence();
    let membw = a.share(a.on_seconds(kind(ResourceKind::MemBw)));
    let vram_on = a.share(a.on_max(kind(ResourceKind::Vram)));
    let vram_dom = a.share(a.dominant_seconds(kind(ResourceKind::Vram)));
    let gpu = a.share(a.dominant_seconds(kind(ResourceKind::Gpu)));
    let d2 = ctx.day0(RuleId::D2);
    let dram = ctx.dram();
    let placement = ctx.inputs.telemetry.ai_placement;
    let offload = a.share(a.tag_seconds(Tag::Offload));
    // REL-F07 (BC-3150): the card that held the model, as AI.vram's device line names it (its graphics memory first);
    // AI.membw and AI.vramtaken size and estimate against it too, not against the first discrete card.
    let model_card = device::card_device(a, ResourceKind::Vram);
    let installed = ctx.gpu_named(model_card).and_then(|(_, v)| v);
    let laptop = gpu_on_laptop(ctx);
    let bw_vram = ctx
        .gpu_fact_of(model_card)
        .map(|f| value::vram_bandwidth(f.value.vram_bandwidth_gbps));
    // T4-02 (BC-3112): the AI process's GPU memory is the whole model only when no layer ran on the processor. MEM_BW
    // needs the process's threads at full load (rule (i): layers on the processor beside a full VRAM; rule (ii):
    // inference on the processor), and an offload with less than the offload tag's 0.5 GB of non-local memory is one
    // of threads; in both cases the layers kept on the processor are in the process's own memory, which Perfy does
    // not count as the model's.
    let cpu_part = membw >= MEM_BW_FITS
        || placement
            .and_then(|p| p.offload)
            .is_some_and(|(_, r)| r < crate::ai::OFFLOAD_SHARED_BYTES);
    // 249 (AR-09): a partial offload limits the tokens whether or not MEM_BW was labelled (free VRAM with layers left
    // on the processor), so the offload share triggers the item as well.
    if membw >= MEM_BW_SHARE || offload >= MEM_BW_SHARE {
        let share = membw.max(offload);
        // T4-01 (BC-3112): an inventory that lists graphics adapters, none of them discrete, and no offload: MEM_BW is
        // inference on the processor (rule (ii)), the whole model ran from system memory, and no graphics card
        // setting applies. Without the adapters (no inventory, or none read) the general text stays.
        let on_processor = !ctx.inv().indices("gpu").is_empty()
            && ctx.discrete_gpu().is_none()
            && offload < OFFLOAD_NONE_SHARE;
        let mut item = TelemetryItem::new(
            RuleKey::AiMemBw,
            Some(w),
            share,
            if on_processor {
                format!(
                    "The local AI model ran on the processor from system memory in {} of {}: each token reads the \
                     model's weights from system memory, so the memory's speed sets the token rate.",
                    words::pct(share),
                    words::time_of(w, a.seconds, a.days.len())
                )
            } else {
                format!(
                    "Part of the local AI model ran from system memory in {} of {}: system memory is several times \
                     slower than graphics memory, so each token waits for it.",
                    words::pct(share),
                    words::time_of(w, a.seconds, a.days.len())
                )
            },
        );
        if on_processor {
            item.title = Some(MODEL_ON_PROCESSOR_TITLE);
        }
        item.evidence.push(ev(
            "label.role.mem_bw",
            format!(
                "memory speed limited {} of local AI time (inferred)",
                words::pct(membw)
            ),
        ));
        if offload > 0.0 {
            item.evidence.push(ev(
                "label.tags",
                format!(
                    "part of the model in system memory {} of local AI time",
                    words::pct(offload)
                ),
            ));
        }
        if let Some((v, r)) = placement.and_then(|p| p.offload) {
            item.evidence.push(ev(
                "gpu.proc.first.local",
                format!(
                    "median {} in VRAM and {} in system memory while offloaded",
                    value::gib_text(v),
                    value::gib_text(r)
                ),
            ));
        }
        if let Some(d) = &dram {
            item.evidence.push(Evidence::inventory(
                &d.key,
                format!(
                    "{}: about {:.1} GB/s of memory bandwidth",
                    d.text(),
                    d.bandwidth() / 1e9
                ),
            ));
        }
        // Free fixes first (ai-inference.md §5), then EXPO (D2), then hardware. 249 (AR-09): the model's need is
        // compared with the installed VRAM (REL-F07: of the card that held the model): a model that fits is told to
        // put every layer on the GPU, one that does not to shrink.
        let need = placement.map(|p| {
            let typical = p.sessions.map_or(p.peak_bytes, |s| s.typical());
            VRAM_MARGIN * typical as f64
        });
        match (need, installed) {
            _ if on_processor => item
                .actions
                .push("Use a smaller quantisation: each token then reads less memory.".to_owned()),
            // T4-02: with layers on the processor, the AI process's GPU memory is not the model's size: a part that
            // fits says nothing of the whole (one that does not fit still does not).
            (Some(n), Some(v)) if cpu_part && n <= v as f64 => {
                if let Some(p) = placement {
                    item.evidence.push(ev(
                        "gpu.proc.first.local",
                        format!(
                            "the AI process held about {} in graphics memory; layers kept on the processor are not \
                             counted, so the model's full size is not known",
                            value::gib_text(p.sessions.map_or(p.peak_bytes, |s| s.typical()))
                        ),
                    ));
                }
                item.actions.push(format!(
                    "Raise {GPU_LAYERS} until the graphics memory is nearly full; if the model does not fit, use a \
                     smaller quantisation or a shorter context."
                ));
            }
            (Some(n), Some(v)) if n <= v as f64 => {
                item.evidence.push(ev(
                    "gpu.proc.first.local",
                    format!(
                        "the model needs about {:.1} GiB with its context, which fits in the installed {}",
                        n / GIB as f64,
                        value::gib_text(v)
                    ),
                ));
                item.actions.push(format!(
                    "Put every layer of the model on the graphics card with {GPU_LAYERS}: the model fits in VRAM, \
                     yet part of it ran from system memory."
                ));
            }
            (Some(n), Some(v)) => {
                // T4-02: with layers on the processor the need is a lower bound.
                let more = if cpu_part { "more than " } else { "" };
                item.evidence.push(ev(
                    "gpu.proc.first.local",
                    format!(
                        "the model needs {more}about {:.1} GiB with its context, more than the installed {}",
                        n / GIB as f64,
                        value::gib_text(v)
                    ),
                ));
                item.actions.push(format!(
                    "Use a smaller quantisation or a shorter context so that the model fits in the {} of VRAM \
                     (it needs {more}about {:.1} GiB), then raise {GPU_LAYERS}.",
                    value::gib_text(v),
                    n / GIB as f64
                ));
            }
            _ => item.actions.push(format!(
                "Raise {GPU_LAYERS}; if the model does not fit in VRAM, use a smaller quantisation or a shorter \
                 context (Perfy did not compare the model's size with the VRAM: one of them was not read)."
            )),
        }
        // BC-3135 (item 411): the chain names the step Memory profile shows (a profile, a speed set by hand, or the
        // stability watch's lower speed), and the BIOS update only when that item waits for it.
        let d2_item = ctx.day0_item(RuleId::D2);
        let d2_step = d2_item.and_then(|i| super::rules::d2_step(ctx.inv(), i));
        let bios_first = d2_item.is_some_and(|i| i.after.contains(&RuleId::D1));
        // T4-03 (BC-3111): the memory profile's gain from the speeds the Memory profile check compares, not a fixed
        // DDR5-4800 to 6000 ratio. BC-3135: not after the stability watch's alert, whose speed is below the one that
        // logged the errors.
        let profile = (d2 == Some(Day0State::Advised)
            && d2_step != Some(super::rules::D2Step::AfterWatch))
        .then(|| ctx.profile_speeds())
        .flatten();
        let expo = profile.map(|(from, to)| f64::from(to) / f64::from(from.max(1)));
        match d2 {
            Some(Day0State::Advised) => {
                // H1-18 (BC-1011): the BIOS update is named only while Memory profile waits for it (BC-3135).
                let after_bios = if bios_first {
                    ", after the BIOS update"
                } else {
                    ""
                };
                item.actions.push(match d2_step {
                    Some(super::rules::D2Step::Profile) => format!(
                        "Then enable the memory profile ({}see Memory profile){after_bios}.",
                        // #113 (BC-2881): no profile named when the platform does not tell it.
                        cpu::profile_name(ctx)
                            .map(|n| format!("{n}, "))
                            .unwrap_or_default(),
                    ),
                    Some(super::rules::D2Step::Speed) => format!(
                        "Then set the memory speed that Memory profile gives (see Memory profile){after_bios}."
                    ),
                    Some(super::rules::D2Step::AfterWatch) | None => format!(
                        "Then follow the step of Memory profile (see Memory profile){after_bios}."
                    ),
                });
                item.after.push("D2".to_owned());
                if let (Some((from, to)), Some(k)) = (profile, expo) {
                    let r = amdahl(share, k);
                    // BC-3135: the change the step makes, a profile or a speed set by hand.
                    let with = if d2_step == Some(super::rules::D2Step::Profile) {
                        "With the memory profile"
                    } else {
                        "With the memory speed of Memory profile"
                    };
                    // REL-F04 (BC-3148): the kind of the figure, in its text.
                    item.ceiling = words::gain(r, r, "tokens per second").map(|g| {
                        format!(
                            "{with} (memory from {from} to {to} MT/s, about {k:.2} times as fast): {g}, an upper \
                             bound: system memory limited {} of the time, at most that part speeds up with the \
                             memory, and the rest does not.",
                            words::pct(share)
                        )
                    });
                }
            }
            Some(Day0State::Ok) | Some(Day0State::NotApplicable) => {}
            // T4-12: what the missing conclusion means for this item; the check runs by itself.
            Some(_) => item.notes.push(
                "The Memory profile check has no conclusion yet (see Memory profile for what it is missing), so no \
                 gain from the memory profile is given."
                    .to_owned(),
            ),
            None => item.notes.push(
                "The Memory profile check was not evaluated with this advice, so no gain from the memory profile is \
                 given."
                    .to_owned(),
            ),
        }
        if let Some(text) = placement_ceiling(placement, bw_vram, dram.as_ref(), expo) {
            item.ceiling = Some(text);
        }
        // N3A-F05 (BC-1630): the card's title on this processor's family ("Memory profile (XMP)" on Intel).
        let behind: Vec<String> = (d2 == Some(Day0State::Advised))
            .then(|| super::family_title(RuleId::D2, ctx.inv()).to_owned())
            .into_iter()
            .collect();
        // 249 (AR-09): the purchase refers to AI.vram's size only when AI.vram gives one (a model that needs more than
        // the installed VRAM, sized from at least two sessions).
        let mut scratch = TelemetryItem::new(RuleKey::AiVram, Some(w), 0.0, String::new());
        let sized = !on_processor
            && ai_vram_purchase(
                ctx,
                placement,
                cpu_part,
                None,
                (installed, false),
                &mut scratch,
            )
            .is_some();
        if sized && laptop {
            // REL-F03 (BC-3147): the size AI.vram would give is no purchase on a laptop.
            item.notes.push(LAPTOP_NO_GPU_PURCHASE.to_owned());
        } else if sized {
            item.purchase = Some(Purchase {
                // T4-14: a card, not its memory alone, is what one buys.
                text: format!(
                    "a graphics card with enough memory for the model, of the size given under Model larger than \
                     VRAM; {AI_GPU_CRITERION}"
                ),
                cost: Cost::High,
                status: if behind.is_empty() {
                    PurchaseStatus::AfterFreeFixes
                } else {
                    PurchaseStatus::Queued { behind }
                },
            });
        }
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "part of the model ran from system memory",
                (AI_DAY_SECONDS, RECURRENCE_DAYS),
                |d| day_on(d, ResourceKind::MemBw).max(day_tag(d, Tag::Offload)),
            ),
            met,
        );
        // DEC-206: the cause and the episodes, where the workload's episodes of the resource exist.
        with_cause_if_any(&mut item, ctx.inputs.telemetry, ResourceKind::MemBw, |e| {
            e.workload == Some(w)
        });
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::MemBw),
            conf,
            true,
            recurred,
        ));
    }
    if vram_on >= MEM_BW_SHARE || vram_dom >= MEM_BW_SHARE {
        let share = vram_on.max(vram_dom);
        // Item 387 (BC-3100): the state as GAME.vram and RENDER.vram name it: "full" only with `vram_full` seconds.
        let (state, recurring) = vram_state(a);
        let (used, waited) = if state == "full" {
            ("all", "likely waited")
        } else {
            ("nearly all", "may have waited")
        };
        let mut item = TelemetryItem::new(
            RuleKey::AiVram,
            Some(w),
            share,
            // T4-18: the VRAM state is the measurement; what filled it is inferred.
            format!(
                "Graphics memory (VRAM) was {state} in {} of {}: the model, its context or other programs used \
                 {used} of it, so part of the model {waited} in the slower system memory.",
                words::pct(share),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.role.vram",
            format!(
                "graphics memory {state} {} of local AI time",
                words::pct(vram_on)
            ),
        ));
        item.actions
            .push("Use a smaller quantisation or a shorter context.".to_owned());
        // T4-07, T4-19: the items its notes point to, only those that are shown.
        let shown: Vec<&str> = ai_tag_items(ctx, a)
            .into_iter()
            .filter(|r| matches!(r, RuleKey::AiVramTaken | RuleKey::AiKvGrowth))
            .map(RuleKey::title)
            .collect();
        item.purchase = ai_vram_purchase(
            ctx,
            placement,
            cpu_part,
            Some(&shown),
            (installed, laptop),
            &mut item,
        );
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                recurring,
                (AI_DAY_SECONDS, RECURRENCE_DAYS),
                |d| day_on_max(d, ResourceKind::Vram).max(day_dominant(d, ResourceKind::Vram)),
            ),
            met,
        );
        // DEC-206: the cause and the episodes, where the workload's episodes of the resource exist.
        with_cause_if_any(&mut item, ctx.inputs.telemetry, ResourceKind::Vram, |e| {
            e.workload == Some(w)
        });
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Vram),
            conf,
            true,
            recurred,
        ));
    }
    // 247 (DEC-204, AR-05; ai-inference.md §4): generation bound by the graphics memory's bandwidth is how token
    // generation works: information, only when `vram_bw` holds in half of the generation seconds and nothing is
    // offloaded.
    let generate = a.tag_seconds(Tag::Generate);
    let vram_bw = a.tag_seconds(Tag::VramBw);
    if gpu >= GPU_SHARE
        && membw < MEM_BW_FITS
        && vram_on < VRAM_SHARE
        && offload < OFFLOAD_NONE_SHARE
        && generate > 0
        && vram_bw as f64 >= VRAM_BW_GENERATE_SHARE * generate as f64
    {
        let mut item = TelemetryItem::new(
            RuleKey::AiBandwidth,
            Some(w),
            gpu,
            format!(
                "The GPU limited the local AI model in {} of {} with the whole model in graphics memory: each \
                 token reads the model's weights from graphics memory, so that memory's speed sets the token rate. \
                 This is how token generation works on a graphics card: nothing to change.",
                words::pct(gpu),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.role.gpu",
            format!("GPU limited {} of local AI time", words::pct(gpu)),
        ));
        item.evidence.push(ev(
            "label.tags",
            format!(
                "graphics memory bandwidth-bound in {} of the generation time",
                words::pct(vram_bw as f64 / generate as f64)
            ),
        ));
        item.evidence.push(ev(
            "label.role.mem_bw",
            format!(
                "system memory speed limited {} of local AI time",
                words::pct(membw)
            ),
        ));
        // REL-F07 (BC-3150): the card its device line names (the GPU that limited first), not the first discrete card.
        let bw = ctx.gpu_fact_of(device::card_device(a, ResourceKind::Gpu));
        let current = bw.map(|f| f.value.vram_bandwidth_gbps);
        let bw_card = bw.map(|f| value::vram_bandwidth(f.value.vram_bandwidth_gbps));
        // REL-F04 (BC-3148): each form says it is an estimate.
        item.ceiling = Some(
            match (
                current,
                placement.and_then(|p| {
                    value::token_ceiling(p.peak_bytes, 0, bw_card?, 0.0).map(|c| (p, c))
                }),
            ) {
                // T4-05 (BC-3113): the AI process's whole memory stands in for the weights, so the figure is below
                // the true limit, and a mixture-of-experts model reads only part of its weights per token.
                (Some(gbps), Some((p, c))) => format!(
                    "Estimated limit: about {c:.0} tokens per second at this GPU's {gbps} GB/s for the {} the AI \
                     process held; that memory includes the context buffers, so the real limit is somewhat higher. \
                     {MOE_NOTE} A GPU with faster graphics memory raises the limit in proportion.",
                    value::gib_text(p.peak_bytes)
                ),
                (Some(gbps), None) => format!(
                    "An estimate: the token rate is limited to about this GPU's {gbps} GB/s divided by the size of the \
                     weights read for each token (the whole model, or the active part of a mixture-of-experts model); \
                     a GPU with faster graphics memory raises it in proportion."
                ),
                (None, _) => "An estimate: the token rate is limited to about the graphics memory's speed divided by \
                              the size of the weights read for each token (the whole model, or the active part of a \
                              mixture-of-experts model)."
                    .to_owned(),
            },
        );
        if let Some(f) = bw {
            item.sources
                .push(format!("fact gpu {}: {}", f.value.name, f.provenance()));
        } else {
            item.missing
                .push("fact: VRAM bandwidth of the discrete GPU".to_owned());
        }
        out.push(finish_info(
            item,
            ctx.severity(Some(w), ResourceKind::Gpu),
            conf,
            false,
            false,
            met,
        ));
    }
    ai_tags(ctx, a, met, out);
}

/// H1-03 (BC-950, BC-991): the AI.vram purchase, sized from the AI process's GPU memory in a typical session
/// ([`VRAM_MARGIN`] × the second-highest session peak, at least [`VRAM_SIZING_SESSIONS`] sessions), compared with
/// the installed VRAM; `None` with a note when the need fits (other VRAM holders or the context limit instead) or
/// cannot be sized. A session far above the typical one is named as a one-off. Without the per-process series the
/// adapter's dedicated memory is reported, which cannot exceed the installed VRAM: a lower bound, never a size.
/// `cpu_part` (T4-02): layers ran on the processor, outside the GPU memory the size is read from, so the need is a
/// lower bound: neither a fit nor a class is concluded (D-12: a class above the measured part can still be too small,
/// and Perfy does not measure the processor's part), only that a part above every class leaves nothing to buy.
/// `shown`: the titles of the AI items the notes may point to (T4-07, T4-19); `None` when the notes are not shown
/// (AI.membw's check of the size). `installed` (REL-F07, BC-3150): the graphics memory of the card the item is about;
/// `laptop` (REL-F03, BC-3147): the PC is a laptop, so after the measured evidence the item gives no size and says
/// why.
fn ai_vram_purchase(
    ctx: &Ctx<'_>,
    placement: Option<AiPlacement>,
    cpu_part: bool,
    shown: Option<&[&str]>,
    (installed, laptop): (Option<u64>, bool),
    item: &mut TelemetryItem,
) -> Option<Purchase> {
    let gib = GIB as f64;
    let Some(p) = placement else {
        let t = ctx.inputs.telemetry;
        match t
            .ai_vram_sessions
            .or(t.ai_vram_peak_bytes.and_then(|b| Peaks::of(&[(t.from, b)])))
        {
            Some(peaks) => {
                item.evidence.push(ev(
                    "gpu.vram.dedicated",
                    format!(
                        "{} in a typical local AI session, highest {} (adapter level)",
                        value::gib_text(peaks.typical()),
                        value::gib_text(peaks.highest)
                    ),
                ));
                // T4-19: in the words of the card.
                if !laptop {
                    item.notes.push(
                        "No graphics card size is given: the card's memory in use cannot exceed its installed memory, \
                         so it shows only that the model needs at least that much; a size needs the AI process's own \
                         graphics memory, which Perfy did not read in these sessions."
                            .to_owned(),
                    );
                }
            }
            None if !laptop => item.missing.push(
                "telemetry gpu.vram.dedicated during local AI sessions (VRAM sizing)".to_owned(),
            ),
            None => {}
        }
        if laptop {
            item.notes.push(LAPTOP_NO_GPU_PURCHASE.to_owned());
        }
        return None;
    };
    let peaks = p.sessions.unwrap_or(Peaks {
        n: 1,
        highest: p.peak_bytes,
        highest_at: ctx.inputs.telemetry.from,
        second: None,
    });
    let typical = peaks.typical();
    let need = VRAM_MARGIN * typical as f64;
    item.evidence.push(ev(
        "gpu.proc.first.local",
        format!(
            "{} of the AI process in VRAM and in system memory through the GPU in a typical session \
             (second-highest of {}; highest {})",
            value::gib_text(typical),
            super::plural(peaks.n as usize, "session", "sessions"),
            value::gib_text(peaks.highest)
        ),
    ));
    if laptop {
        item.notes.push(LAPTOP_NO_GPU_PURCHASE.to_owned());
        return None;
    }
    if peaks.n < VRAM_SIZING_SESSIONS {
        item.notes.push(format!(
            "No GPU size yet: a size needs at least {VRAM_SIZING_SESSIONS} local AI sessions in which Perfy saw the \
             AI process's own GPU memory ({} so far).",
            peaks.n
        ));
        return None;
    }
    if peaks.highest as f64 > need {
        item.notes.push(format!(
            "The session of {} peaked at {}, above the typical {}: a one-off (a larger model tried once) does \
             not set the size.",
            Date::of(peaks.highest_at),
            value::gib_text(peaks.highest),
            value::gib_text(typical)
        ));
    }
    // T4-02 (BC-3112): with layers on the processor, the GPU memory is only part of the model: no fit is concluded.
    // D-12: nor a card size, since a class above the measured part can still be too small; only a part that exceeds
    // every class keeps its note below (nothing to buy).
    let class = vram_class_gb(need);
    if cpu_part && (class.is_some() || installed.is_some_and(|v| need <= v as f64)) {
        item.notes.push(format!(
            "No graphics card size is given: the AI process held {} of graphics memory in a typical session, but \
             part of the model ran on the processor, and Perfy does not measure that part.",
            value::gib_text(typical)
        ));
        return None;
    }
    if let Some(v) = installed.filter(|v| need <= *v as f64) {
        // T4-19: one statement per sentence; T4-07: "see" only the items that are shown.
        item.notes.push(format!(
            "No GPU purchase: the model needs about {:.1} GiB in a typical session (its peak of {} plus 15 %), \
             which fits in the installed {}. Other programs holding graphics memory, or the model's memory growing \
             during replies, likely filled it instead{}.",
            need / gib,
            value::gib_text(typical),
            value::gib_text(v),
            see_titles(shown)
        ));
        return None;
    }
    let now = installed.map_or(String::new(), |v| format!("; now {}", value::gib_text(v)));
    let Some(gb) = class else {
        // T4-20: above the largest class there is nothing to buy; a note, not a purchase line that advises against
        // buying. Physical memory pressure is not named: it is shown only when memory ran short, which this rule
        // does not know.
        item.notes.push(format!(
            "No GPU purchase: the model needs {}about {:.1} GiB, more than the {} GB class Perfy sizes for{}; keep \
             part of the model in system memory instead.",
            if cpu_part { "more than " } else { "" },
            need / gib,
            VRAM_CLASSES_GB.last().copied().unwrap_or_default(),
            installed.map_or(String::new(), |v| format!(
                " (the installed card has {})",
                value::gib_text(v)
            ))
        ));
        return None;
    };
    // D-12: reached only without layers on the processor (`cpu_part` returned above), so the size is the model's.
    Some(Purchase {
        text: format!(
            "a GPU of the {gb} GB VRAM class: the model needs about {:.1} GiB, its typical session peak of {} plus \
             15 %{now}; {AI_GPU_CRITERION}",
            need / gib,
            value::gib_text(typical)
        ),
        cost: Cost::High,
        status: PurchaseStatus::AfterFreeFixes,
    })
}

/// " (see A)", " (see A, and B)" for the titles that are shown (T4-07); empty without one, or when the notes are
/// not shown.
fn see_titles(shown: Option<&[&str]>) -> String {
    match shown.unwrap_or_default() {
        [] => String::new(),
        [one] => format!(" (see {one})"),
        [init @ .., last] => format!(" (see {}, and {last})", init.join(", ")),
    }
}

/// The ceiling of the stored offload placement (ai-inference.md §4.4, AI-D1): now, all in VRAM and, when the memory
/// profile is advised, with its speed ratio `expo` (T4-03); `None` without the placement or a bandwidth. T4-04
/// (BC-3113): the AI process's whole memory stands in for the weights, which puts the figures below the true limits,
/// so they are estimates, not "at most" bounds, and a mixture-of-experts model can exceed them.
fn placement_ceiling(
    placement: Option<AiPlacement>,
    bw_vram: Option<f64>,
    dram: Option<&Dram>,
    expo: Option<f64>,
) -> Option<String> {
    let (v, r) = placement?.offload?;
    let dram = dram?;
    let bw_dram = dram.bandwidth();
    let g = value::ceiling_gains(v, r, bw_vram?, bw_dram, expo.unwrap_or(1.0))?;
    let mut text = format!(
        "Estimated token-rate limits, with {} of the model in graphics memory and {} in system memory at about {:.1} \
         GB/s ({}): about {:.0} tokens per second as the model is placed now",
        value::gib_text(v),
        value::gib_text(r),
        bw_dram / 1e9,
        dram.text(),
        g.now
    );
    if let Some(all) = g.all_in_vram {
        text.push_str(&format!(
            "; about {all:.0} with the whole model in graphics memory"
        ));
    }
    if let (Some(e), Some(_)) = (g.expo, expo) {
        text.push_str(&format!("; about {e:.0} with the memory profile"));
    }
    text.push_str(&format!(
        ". Perfy counts the AI process's whole memory as the model, so the real limits are somewhat higher; their \
         ratios still show what each change gains. {MOE_NOTE}"
    ));
    Some(text)
}

/// 249 (AR-09): whether the others' graphics memory explains the offload: the installed VRAM less the model's part in
/// it (medians while offloaded) is at least the model's part in system memory. `None` when Perfy cannot compare (the
/// installed VRAM or the placement was not read). REL-F07 (BC-3150): the VRAM of the card AI.vramtaken's device line
/// names (the AI workload's card, its graphics memory first), not the first discrete card's.
fn others_cover_spill(ctx: &Ctx<'_>, a: &Agg) -> Option<bool> {
    let installed = ctx
        .gpu_named(device::card_device(a, ResourceKind::Vram))
        .and_then(|(_, v)| v)?;
    let (local, spilled) = ctx.inputs.telemetry.ai_placement.and_then(|p| p.offload)?;
    Some(installed.saturating_sub(local) >= spilled)
}

/// The AI tag items [`ai_tags`] gives, in its order (T4-07: AI.vram names only these).
fn ai_tag_items(ctx: &Ctx<'_>, a: &Agg) -> Vec<RuleKey> {
    [
        (RuleKey::AiWrongGpu, Tag::WrongGpu),
        (RuleKey::AiVramTaken, Tag::VramTaken),
        (RuleKey::AiKvGrowth, Tag::KvGrowth),
        (RuleKey::AiCpuSplit, Tag::CpuSplit),
    ]
    .into_iter()
    .filter(|(rule, tag)| {
        a.share(a.tag_seconds(*tag)) >= AI_TAG_SHARE
            && (*rule != RuleKey::AiVramTaken || others_cover_spill(ctx, a) == Some(true))
    })
    .map(|(rule, _)| rule)
    .collect()
}

/// The AI tags of ai-inference.md §4.5 with their free fixes; no purchase.
fn ai_tags(ctx: &Ctx<'_>, a: &Agg, met: bool, out: &mut Vec<TelemetryItem>) {
    let w = Workload::Ai;
    let conf = a.confidence();
    // T4-17: the tag's threshold (1 GB) in the GiB the other memory amounts use.
    let taken = format!(
        "Other programs held at least {:.1} GiB of VRAM while part of the model was in system memory",
        (crate::ai::VRAM_TAKEN_BYTES as f64 / GIB as f64 * 10.0).floor() / 10.0
    );
    // T4-25: where the names are; item 387: the runtimes' unload controls in the one wording every item uses.
    let close_or_unload = format!(
        "Close the programs that hold VRAM (a browser, a game, a second model; the item's Cause line names them), or \
         unload the other model ({}), before loading the model.",
        words::UNLOAD_MODELS
    );
    let rules: [(RuleKey, Tag, ResourceKind, &str, &str, &str); 4] = [
        (
            RuleKey::AiWrongGpu,
            Tag::WrongGpu,
            ResourceKind::Gpu,
            "The model ran on the integrated GPU while a discrete GPU exists",
            // T4-23: what the user would notice, and the setting's names.
            "the integrated GPU uses the slower system memory, so tokens are generated several times more slowly",
            "Select the discrete GPU in the runtime's GPU or device setting (llama-server: --device, with \
             --list-devices to show the names), then reload the model.",
        ),
        (
            RuleKey::AiVramTaken,
            Tag::VramTaken,
            ResourceKind::Vram,
            &taken,
            // T4-24: the comparison is of medians and counts all memory the model did not use.
            "the graphics memory the model did not use was at least as large as its part in system memory, so \
             without the other programs the model would likely fit; that part slows each token",
            &close_or_unload,
        ),
        (
            RuleKey::AiKvGrowth,
            Tag::KvGrowth,
            ResourceKind::Vram,
            "The model's graphics memory grew during replies until part of it moved to system memory",
            "that part slows each token",
            // T4-06 (BC-3114): llama-server's --flash-attn takes a value (on, off or auto); without one it reads the
            // next option as its value and does not start. Item 387 (BC-3116): Ollama's names, which the wording
            // check now allows.
            "Use a shorter context (llama-server: -c; Ollama: num_ctx; LM Studio: the context length setting), or a \
             smaller KV cache type such as q8_0, so that the model stays in VRAM. A q8_0 V cache needs flash \
             attention on (llama-server: --flash-attn on --cache-type-k q8_0 --cache-type-v q8_0; Ollama: \
             OLLAMA_FLASH_ATTENTION=1 and OLLAMA_KV_CACHE_TYPE=q8_0).",
        ),
        (
            RuleKey::AiCpuSplit,
            Tag::CpuSplit,
            ResourceKind::MemBw,
            "The model's threads kept at least half of the logical processors busy while part of the model was in \
             system memory",
            // T4-26: an inference, not a fact; the settings named.
            "when the part in system memory sets the token rate, more threads mostly wait for that memory and add \
             little speed",
            "Compare the runtime's tokens per second with fewer threads (llama-server: -t; Ollama: num_thread): \
             when the part in system memory sets the pace, fewer threads can be as fast.",
        ),
    ];
    for (rule, tag, kind, what, why, action) in rules {
        let share = a.share(a.tag_seconds(tag));
        if share < AI_TAG_SHARE {
            continue;
        }
        // 249 (AR-09): the others' graphics memory explains the offload only when it is at least the part of the model
        // in system memory (a 27 GiB model on a 16 GiB card does not fit whatever the others hold). Otherwise, or
        // when Perfy cannot compare, their names are a note under the AI.vram item.
        if rule == RuleKey::AiVramTaken {
            let cover = others_cover_spill(ctx, a);
            if cover != Some(true) {
                // DEC-213 (BC-2956): the AI workload's episodes, as the share counts its seconds.
                let holders = super::cause::of_episodes(
                    ctx.inputs.telemetry.episodes.iter().filter(|e| {
                        e.resource.kind == ResourceKind::Vram
                            && e.tags.contains(Tag::VramTaken)
                            && e.workload == Some(w)
                    }),
                    super::cause::Quantity::of(ResourceKind::Vram),
                    (ctx.inputs.telemetry.from, ctx.inputs.telemetry.to),
                );
                let named = holders
                    .first()
                    .map(|e| e.value.clone())
                    .unwrap_or_else(|| "the programs were not recorded".to_owned());
                // T4-07 (BC-3115): a conclusion only from a comparison; without one, the note says so.
                if let Some(v) = out.iter_mut().find(|i| i.rule == RuleKey::AiVram) {
                    v.notes.push(if cover == Some(false) {
                        format!(
                            "Other programs held graphics memory while part of the model was in system memory, but \
                             less than that part, so closing them alone does not make the model fit: {named}."
                        )
                    } else {
                        format!(
                            "Other programs held graphics memory while part of the model was in system memory: \
                             {named}. Perfy could not compare the amounts (the installed VRAM or the model's \
                             placement was not read), so it cannot tell whether closing them makes the model fit."
                        )
                    });
                }
                continue;
            }
        }
        let mut item = TelemetryItem::new(
            rule,
            Some(w),
            share,
            format!(
                "{what} in {} of {}: {why}.",
                words::pct(share),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.tags",
            format!("{} {} of local AI time", tag.name(), words::pct(share)),
        ));
        // 249 (AR-09): the growth as measured, without claiming that the context caused it (llama.cpp-based runtimes
        // allocate the KV cache when they load the model). T4-17, T4-21: in GiB, the peak and the median while
        // offloaded told apart.
        if rule == RuleKey::AiKvGrowth
            && let Some(p) = ctx.inputs.telemetry.ai_placement
        {
            let moved = p.offload.map_or(String::new(), |(_, r)| {
                format!(
                    "; while offloaded, a median {} of it was in system memory",
                    value::gib_text(r)
                )
            });
            item.summary = item.summary.replacen(
                ": that part slows",
                &format!(
                    " (the AI process peaked at {}{moved}): that part slows",
                    value::gib_text(p.peak_bytes)
                ),
                1,
            );
        }
        if rule == RuleKey::AiCpuSplit {
            // 247 (DEC-204, AR-05): the tag tests half of the logical processors, which is the physical core count
            // only on an SMT processor without E-cores; a runtime's default thread count can set it. Information,
            // with the comparison as a note, and the core count only when the processor table gives it.
            item.notes.push(action.to_owned());
            if let Some(m) = super::rules::cpu_row(ctx.inv()) {
                item.notes.push(format!(
                    "The {} has {} physical cores and {} hardware threads.",
                    m.name(),
                    u32::from(m.spec.p_cores).saturating_add(u32::from(m.spec.e_cores)),
                    m.spec.threads
                ));
            }
            out.push(finish_info(
                item,
                ctx.severity(Some(w), kind),
                conf,
                true,
                true,
                met,
            ));
            continue;
        }
        item.actions.push(action.to_owned());
        if rule == RuleKey::AiVramTaken {
            // DEC-206 (AR-01): the programs that held the graphics memory in the tagged episodes, the model's
            // runtime among them; DEC-213 (BC-2956): the AI workload's episodes, as the finding counts its seconds.
            with_cause(&mut item, ctx.inputs.telemetry, ResourceKind::Vram, |e| {
                e.tags.contains(Tag::VramTaken) && e.workload == Some(w)
            });
        }
        // DEC-205 (AR-04): advice needs the condition on several days; one evening is information.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                tag_text(tag),
                (AI_DAY_SECONDS, RECURRENCE_DAYS),
                |d| day_tag(d, tag),
            ),
            met,
        );
        out.push(finish(
            item,
            ctx.severity(Some(w), kind),
            conf,
            true,
            recurred,
        ));
    }
}

/// The share of the window's labelled seconds that `episodes` cover (the share of an episode-count rule).
fn episode_share(episodes: &[&EpisodeSummary], aggs: &[(Workload, Agg)]) -> f64 {
    let total = aggs
        .iter()
        .fold(0u64, |s, (_, a)| s.saturating_add(a.seconds));
    let covered: i64 = episodes.iter().fold(0i64, |s, e| {
        s.saturating_add(e.end.micros_since(e.start).max(0) / 1_000_000)
    });
    if total == 0 {
        0.0
    } else {
        (covered as f64 / total as f64).clamp(0.0, 1.0)
    }
}

/// The installed memory from the inventory.
struct Installed {
    modules: u64,
    kind: Option<String>,
    bytes: u64,
}

/// The installed memory: `None` without a module size.
fn installed_memory(inv: Inv<'_>) -> Option<Installed> {
    let indices = inv.indices("memory");
    let sizes: Vec<u64> = indices
        .iter()
        .filter_map(|i| inv.get(&format!("memory.{i}.size")).and_then(value::bytes))
        .collect();
    if sizes.is_empty() {
        return None;
    }
    Some(Installed {
        modules: inv
            .get("memory.count")
            .and_then(value::count)
            .unwrap_or(sizes.len() as u64),
        kind: indices
            .iter()
            .find_map(|i| inv.get(&format!("memory.{i}.type")))
            .map(|t| {
                t.chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .take(8)
                    .collect()
            }),
        bytes: sizes.iter().fold(0u64, |a, b| a.saturating_add(*b)),
    })
}

/// REL-F06 (BC-3151): why X.memory names no RAM size.
pub const RAM_SIZE_NOT_GIVEN: &str = "No RAM size is given: the commit peak overstates what programs need (it counts \
     memory they reserved and may never use), and the memory in use cannot exceed the installed RAM, so neither shows \
     how much more is needed.";

/// The caveats of X.memory's typical daily peak (items 611 and 559, BC-3494, BC-820): the days H1-01 left out of the
/// need ([`WorkloadTelemetry::memory_need_days_left_out`]) and the minutes its walk skipped because their process rows
/// did not read ([`WorkloadTelemetry::memory_need_minutes_unread`], review 611-robustness-1). [`cross`] puts them
/// right after the item's first line of memory shortage, ahead of the per-workload lines, so that neither the reply's
/// cap of 16 Inputs lines, which may cut the Inputs lines that name them, nor the wire's cap of 16 evidence lines,
/// which keeps the first 15 of a longer list (review 611-correctness-1: X.memory can hold 17 or more), leaves a peak
/// or a "No RAM purchase" without its caveat.
fn memory_need_caveats(t: &WorkloadTelemetry) -> Vec<Evidence> {
    let mut out = Vec::new();
    let left_out = &t.memory_need_days_left_out;
    if !left_out.is_empty() {
        let whose = if left_out.len() == 1 { "its" } else { "their" };
        let so = if t.memory_need.is_some() {
            "may be too low"
        } else {
            "is not known"
        };
        out.push(ev(
            "mem.commit",
            format!(
                "daily peaks of memory use: {} because {whose} memory data could not be read, so the typical daily \
                 peak {so}",
                words::days_left_out(left_out)
            ),
        ));
    }
    if t.memory_need.is_some() && t.memory_need_minutes_unread > 0 {
        let n = t.memory_need_minutes_unread;
        out.push(ev(
            "mem.commit",
            format!(
                "daily peaks of memory use: {n} of the days' highest {} left out because {} process rows could not \
                 be read to tell whether a stress tool ran, so the typical daily peak may be too low",
                if n == 1 { "minute" } else { "minutes" },
                if n == 1 { "its" } else { "their" }
            ),
        ));
    }
    out
}

/// X.memory's RAM purchase, `None` with a note when nothing should be bought. REL-F06 (BC-3151): without a size. H1-01
/// sized a kit from [`MEM_MARGIN`] × the typical daily peak of memory use, the larger of commit and the memory in use
/// without stress-tool minutes ([`WorkloadTelemetry::memory_need`]); commit overstates the need and the memory in use
/// cannot exceed the RAM, so neither measures how much more is needed ([`RAM_SIZE_NOT_GIVEN`]). That peak still
/// decides whether the RAM step is given: below the installed RAM with the margin, the RAM was not full at the typical
/// daily peak (an overstated peak that fits leaves the conclusion true), and the pressure comes from programs holding
/// memory together. Nothing either when the memory is soldered (LPDDR). The caveats of the peak are
/// [`memory_need_caveats`].
fn memory_purchase(
    ctx: &Ctx<'_>,
    need: Option<Peaks>,
    board_max_gb: Option<u64>,
    item: &mut TelemetryItem,
) -> Option<String> {
    let Some(peaks) = need else {
        item.missing.push(
            "daily peaks of mem.commit and mem.available (to compare with the installed RAM)"
                .to_owned(),
        );
        return None;
    };
    let typical = peaks.typical();
    item.evidence.push(ev(
        "mem.commit",
        format!(
            "typical daily peak of memory use, the larger of commit and the memory in use: {} ({} of {})",
            value::gib_text(typical),
            if peaks.second.is_some() {
                "second-highest"
            } else {
                "highest"
            },
            super::plural(peaks.n as usize, "day", "days"),
        ),
    ));
    let Some(m) = installed_memory(ctx.inv()) else {
        item.missing
            .push("inventory memory.N.size (installed RAM)".to_owned());
        return None;
    };
    let kind = m.kind.as_deref().unwrap_or("memory of the installed type");
    let installed = format!(
        "{} {kind} in {}",
        value::gib_text(m.bytes),
        super::plural(m.modules as usize, "module", "modules")
    );
    if m.kind.as_deref().is_some_and(|k| k.starts_with("LPDDR")) {
        item.notes.push(format!(
            "No RAM purchase: the {installed} is soldered to the board."
        ));
        return None;
    }
    if MEM_MARGIN * typical as f64 <= m.bytes as f64 {
        item.notes.push(format!(
            "No RAM purchase: memory use peaked at {} on a typical day, below the installed {installed}; the pressure \
             comes from programs holding memory at the same time, which the free fixes address.",
            value::gib_text(typical)
        ));
        return None;
    }
    // Without a size, the board's maximum leaves room for more only above the installed RAM (the facts give GiB).
    if let Some(max) = board_max_gb.filter(|max| m.bytes >= max.saturating_mul(GIB)) {
        item.notes.push(format!(
            "No RAM purchase: the installed {installed} already reaches the board's maximum of {max} GiB."
        ));
        return None;
    }
    item.notes.push(RAM_SIZE_NOT_GIVEN.to_owned());
    let kit = match m.kind.as_deref() {
        Some(k) => format!("a {k} kit of matching modules"),
        None => "a kit of matching modules of the installed type".to_owned(),
    };
    let mut text = format!(
        "more RAM: {kit} with more than the installed {installed}; two modules keep a higher official speed than \
         four"
    );
    if let Some(max) = board_max_gb {
        text.push_str(&format!("; the board takes at most {max} GiB"));
    }
    Some(text)
}

/// Distinct UTC days on which the episodes started.
fn episode_days(episodes: &[&EpisodeSummary]) -> usize {
    let days: BTreeSet<Date> = episodes.iter().map(|e| Date::of(e.start)).collect();
    days.len()
}

/// Appends the confidence sentence to an item's summary: its class and why ("Confidence medium: 4 episodes on 1
/// day."), so that the class never stands without its reason.
fn sure(item: &mut TelemetryItem, reason: &str) {
    let _ = write!(
        item.summary,
        " Confidence {}: {reason}.",
        words::confidence(item.confidence)
    );
}

/// The confidence reason of an episode item (X.nvme, X.hdd, X.network): its episodes and days; below its recurrence,
/// the recurrence's own text, which states them (T4-50: the count was given twice in one sentence).
fn episode_reason(
    episodes: usize,
    days: usize,
    recurrence: &super::inputs::EpisodeDays,
    met: bool,
) -> String {
    if met {
        format!(
            "{} on {}",
            words::count(episodes, "episode", "episodes"),
            words::count(days, "day", "days")
        )
    } else {
        format!("not enough for advice: {}", recurrence.text())
    }
}

/// Cross-workload rules (§6.2): their own recurrence conditions instead of a per-workload minimum. A workload counts
/// for the memory and commit shares only with at least [`CROSS_MIN_SECONDS`] of clean seconds (H1-05, BC-1010): a
/// share of a 20 s workload says nothing.
fn cross(ctx: &Ctx<'_>, aggs: &[(Workload, Agg)], out: &mut Vec<TelemetryItem>) {
    let t = ctx.inputs.telemetry;
    let mean_conf = {
        let (s, n) = aggs.iter().fold((0.0, 0u64), |(s, n), (_, a)| {
            (s + a.confidence_sum, n.saturating_add(a.confidence_n))
        });
        (n > 0).then(|| s / n as f64)
    };
    // H1-04: memory, commit, cooling and power read the days without the stress-tool seconds.
    let CrossRead {
        days: clean_days,
        power: power_days,
        stress,
        unchecked,
        thermal: thermal_days,
    } = cross_days(t);
    let clean: Vec<(Workload, Agg)> = aggs
        .iter()
        .map(|(w, _)| {
            (
                *w,
                Agg::of(&clean_days, *w).on_clean_session_days(&ctx.sessions(*w)),
            )
        })
        .filter(|(_, a)| a.seconds >= CROSS_MIN_SECONDS)
        .collect();
    // N4-DSR-F-01 (BC-2730): the seconds of a workload that no stress-tool check covered.
    let unchecked_of = |w: Workload, f: fn(&UncheckedDay) -> u64| {
        clean_days
            .iter()
            .zip(&unchecked)
            .filter(|(d, _)| d.workload == w)
            .fold(0u64, |a, (_, u)| a.saturating_add(f(u)))
    };
    let in_clean = |d: &DayAggregate| clean.iter().any(|(w, _)| *w == d.workload);
    let note = stress_note(t, stress);
    let d4 = ctx.day0(RuleId::D4);
    // DEC-213 (278, BC-2956): X.memory and X.commit are whole-PC rules, as X.power is: their share is of the whole use
    // (every workload's seconds without the stress-tool seconds), the sentence splits the condition by workload, the
    // recurrence counts the PC's days, and the cause and when lines take the episodes of the same workloads.
    let whole = WholeUse::of(&clean_days, aggs);
    let whole_unchecked =
        |f: fn(&UncheckedDay) -> u64| unchecked.iter().fold(0u64, |a, u| a.saturating_add(f(u)));
    // Memory: MEM ON ≥ 5 % of the whole use or of one workload's time, advised on ≥ 3 days with ≥ 10 min.
    let mem_of = |d: &DayAggregate| day_on(d, ResourceKind::Mem);
    let mem_on = whole.on(ResourceKind::Mem);
    if mem_on > 0 && reaches(&whole, &clean, (ResourceKind::Mem, MEM_SHARE), |_| 0, 0) {
        let share = WholeUse::share_of(mem_on, whole.seconds);
        let mem_dates = dates_reaching(clean_days.iter().map(|d| (d.day, mem_of(d))));
        let mem_days = mem_dates.len();
        let met = mem_days >= RECURRENCE_DAYS;
        // D-11 (T4-35): the day the item first met its recurrence (its free steps first advised) and the days of
        // memory shortage after it, which its RAM purchase waits for.
        let first_met = after_first_met(&mem_dates);
        let mem_not_checked = NotChecked {
            seconds: whole_unchecked(|u| u.mem),
            hours: unchecked_hours(&clean_days, &unchecked, |_| true, |r| r.mem_hours),
        };
        // N4-DSR-F-01: the verdict with the MEM ON seconds not checked for a stress tool left out of both sides of
        // the share and out of their days, as a stress tool's seconds are.
        let mem_days_without = recurrence_with(&clean_days, &unchecked, |d, u| {
            mem_of(d).saturating_sub(u.mem)
        });
        let without = Verdict {
            holds: reaches(
                &whole,
                &clean,
                (ResourceKind::Mem, MEM_SHARE),
                |w| unchecked_of(w, |u| u.mem),
                mem_not_checked.seconds,
            ),
            met: mem_days_without >= RECURRENCE_DAYS,
        };
        let during = workloads_text(&whole.workloads, |a| a.on_seconds(kind(ResourceKind::Mem)))
            .map_or(String::new(), |t| format!(" (by workload: {t})"));
        let mut item = TelemetryItem::new(
            RuleKey::CrossMemory,
            None,
            share,
            // T4-34: compression does not use the disk, and the disk wait is likely, not measured per second.
            format!(
                "Memory ran short in {} of {}{during}: with little memory free, Windows pages memory to the disk or \
                 compresses it, so programs wait.",
                words::duration(mem_on),
                whole.text()
            ),
        );
        item.evidence.push(ev(
            "label.role.mem",
            format!(
                "memory short {} of {} of use ({})",
                words::duration(mem_on),
                words::duration(whole.seconds),
                words::pct(share)
            ),
        ));
        // Items 611 and 559 (review 611-correctness-1): the caveats of the typical daily peak, early in the list.
        item.evidence.extend(memory_need_caveats(t));
        for (w, a) in &whole.workloads {
            let s = a.share(a.on_seconds(kind(ResourceKind::Mem)));
            if s > 0.0 {
                item.evidence.push(ev(
                    "label.role.mem",
                    format!(
                        "memory short {} of {} time",
                        words::pct(s),
                        words::activity(*w)
                    ),
                ));
            }
        }
        item.evidence.push(ev(
            "label.role.mem",
            format!(
                "{} with at least 10 min of it",
                words::count(mem_days, "day", "days")
            ),
        ));
        if let Some((first, after)) = first_met {
            item.evidence.push(ev(
                "label.role.mem",
                format!(
                    "{} with at least 10 min of it after {first}, the third such day",
                    words::count(after, "day", "days")
                ),
            ));
        }
        // LV-12 (BC-2883): the data period is the whole use the share is of.
        item.evidence.extend(super::workload_history::use_period(
            whole.seconds,
            &whole.days,
        ));
        // T4-35: a whole-PC item: where the largest users are shown, background programs and those that start with
        // Windows, whatever the workload.
        item.actions.push(
            "Close the programs that use the most memory, or limit them, when memory runs short: the item's Cause line \
             names those Perfy recorded, and Task Manager (Ctrl+Shift+Esc, Processes, sorted by Memory) shows them at \
             any time."
                .to_owned(),
        );
        item.actions.push(
            "Close the browser tabs and background programs you are not using, and turn off the programs you do not \
             need at startup (Task Manager, Startup apps): each holds memory while it runs."
                .to_owned(),
        );
        item.notes.extend(note.clone());
        // BC-3135 (item 411): the chain and the purchase's wait need a step of the Commit pressure check that frees
        // memory (a WSL memory cap, unloading models); its page file steps free none, so an advised check without
        // them is not waited for.
        let d4_frees = ctx
            .day0_item(RuleId::D4)
            .is_some_and(super::rules::d4_frees_memory);
        if d4_frees {
            // T4-36: the item's order already puts it after the Commit pressure check, and a page file frees no
            // memory.
            item.actions.push(
                "Apply the steps of the Commit pressure check that free memory (a WSL memory cap, unloading models); \
                 its page file size frees none."
                    .to_owned(),
            );
            item.after.push("D4".to_owned());
        }
        let board_max = ctx.inv().get("board.product").and_then(|product| {
            let id = boards::BoardId {
                manufacturer: ctx.inv().get("board.manufacturer"),
                product,
                bios_version: None,
            };
            boards::find_memory(&ctx.inputs.facts.boards, &id)
                .filter(|f| f.valid_on(ctx.today) && f.value.max_gib.is_some())
        });
        let max = board_max.and_then(|f| f.value.max_gib.map(|m| (f, m)));
        if let Some((f, _)) = max {
            item.sources
                .push(format!("fact board memory: {}", f.provenance()));
        }
        let kit = memory_purchase(
            ctx,
            t.memory_need,
            max.map(|(_, m)| u64::from(m)),
            &mut item,
        );
        if let Some(f) = ctx.inputs.facts.memory.iter().find(|f| {
            f.valid_on(ctx.today)
                && ctx
                    .inv()
                    .get("cpu.name")
                    .is_some_and(|n| n.contains(&f.value.cpu))
        }) {
            item.notes.push(format!(
                "Official speeds: DDR5-{} with one DIMM per channel, DDR5-{} with two.",
                f.value.one_dimm_per_channel_mts, f.value.two_dimms_per_channel_mts
            ));
            item.sources
                .push(format!("fact memory: {}", f.provenance()));
        }
        // T4-16: what the fixes give a local model: an end to the paging, not a token rate above the memory's speed;
        // T4-15: the channels the modules use. REL-F04 (BC-3148): the token rate is an estimate from the memory's
        // theoretical speed, and says so.
        if let (Some(d), true) = (
            ctx.dram(),
            whole
                .workloads
                .iter()
                .any(|(w, a)| *w == Workload::Ai && a.on_seconds(kind(ResourceKind::Mem)) > 0),
        ) {
            item.ceiling = Some(format!(
                "Enough free memory stops the paging, but a local model that runs partly from system memory gets no \
                 faster than that memory: each token reads that part, so at about {:.1} GB/s ({}) every 10 GB of it \
                 limits the rate to about {:.0} tokens per second, an estimate from the memory's theoretical speed. \
                 {MOE_NOTE}",
                d.bandwidth() / 1e9,
                d.text(),
                d.bandwidth() / 1e10
            ));
        }
        item.purchase = kit.map(|text| Purchase {
            text,
            cost: Cost::Medium,
            status: if d4_frees {
                PurchaseStatus::Queued {
                    behind: vec![super::family_title(RuleId::D4, ctx.inv()).to_owned()],
                }
            } else {
                PurchaseStatus::AfterFreeFixes
            },
        });
        if !met {
            // D-11: the purchase also waits for the days after the free steps are advised.
            item.notes.push(format!(
                "A RAM purchase needs memory running short on at least {RECURRENCE_DAYS} days with 10 min or more \
                 ({mem_days} so far), and then on {RAM_PURCHASE_DAYS_AFTER} more days after the free steps are first \
                 advised."
            ));
        }
        let unsure = settle_unchecked(
            &mut item,
            (Verdict { holds: true, met }, without),
            mem_not_checked,
            ("label.role.mem", "memory short"),
        );
        // D-11 (T4-35, report-style.md §5: a purchase only after the free fixes): the RAM purchase waits until memory
        // still ran short on RAM_PURCHASE_DAYS_AFTER days after the day the free steps were first advised, from the
        // days read alone (no stored state, no user action). N4-DSR-F-01: a purchase that has those days only with the
        // seconds no stress-tool check covered is withheld as settle_unchecked withholds one.
        if let (false, true, Some((_, after))) = (unsure, item.purchase.is_some(), first_met) {
            let after_without = mem_days_without.saturating_sub(RECURRENCE_DAYS);
            if after < RAM_PURCHASE_DAYS_AFTER {
                item.purchase = None;
                item.notes.push(format!(
                    "A RAM purchase waits until memory still runs short, 10 min or more a day, on \
                     {RAM_PURCHASE_DAYS_AFTER} days after the free steps were first advised ({after} so far)."
                ));
            } else if after_without < RAM_PURCHASE_DAYS_AFTER {
                withhold_unchecked(
                    &mut item,
                    mem_not_checked,
                    ("label.role.mem", "memory short"),
                );
            }
        }
        let mut item = finish(
            item,
            ctx.severity(None, ResourceKind::Mem),
            mean_conf,
            false,
            met && !unsure,
        );
        let reason = if met {
            format!(
                "memory ran short on {} with at least 10 min",
                words::count(mem_days, "day", "days")
            )
        } else {
            format!(
                "memory ran short on {} with at least 10 min, fewer than the {RECURRENCE_DAYS} needed",
                words::count(mem_days, "day", "days")
            )
        };
        sure(
            &mut item,
            &if unsure {
                unchecked_reason(&reason, mem_not_checked)
            } else {
                reason
            },
        );
        // DEC-206, DEC-213: the memory episodes of the workloads the finding counts.
        with_cause(&mut item, t, ResourceKind::Mem, |e| {
            of_workloads(&whole.workloads, e.workload)
        });
        out.push(item);
    }
    // Commit only: COMMIT ON while MEM is (nearly) OFF → the pagefile (D4), never a RAM purchase. MEM is read over the
    // time of the workloads in which commit neared its limit: memory short in other workloads says nothing of the
    // seconds near the limit.
    let commit_of = |d: &DayAggregate| day_on(d, ResourceKind::Commit);
    let commit_on = whole.on(ResourceKind::Commit);
    let with_commit: Vec<&(Workload, Agg)> = whole
        .workloads
        .iter()
        .filter(|(_, a)| a.on_seconds(kind(ResourceKind::Commit)) > 0)
        .collect();
    let (their_seconds, their_mem) = with_commit.iter().fold((0u64, 0u64), |(s, m), (_, a)| {
        (
            s.saturating_add(a.seconds),
            m.saturating_add(a.on_seconds(kind(ResourceKind::Mem))),
        )
    });
    let m = WholeUse::share_of(their_mem, their_seconds);
    if commit_on > 0
        && m < MEM_OFF_SHARE
        && reaches(
            &whole,
            &clean,
            (ResourceKind::Commit, COMMIT_SHARE),
            |_| 0,
            0,
        )
    {
        let c = WholeUse::share_of(commit_on, whole.seconds);
        let commit_days = recurrence(&clean_days, commit_of);
        let met = commit_days >= RECURRENCE_DAYS;
        let commit_not_checked = NotChecked {
            seconds: whole_unchecked(|u| u.commit),
            hours: unchecked_hours(&clean_days, &unchecked, |_| true, |r| r.commit_hours),
        };
        // N4-DSR-F-01: the verdict with the COMMIT ON seconds not checked for a stress tool left out, as a stress
        // tool's seconds are.
        let without = Verdict {
            holds: reaches(
                &whole,
                &clean,
                (ResourceKind::Commit, COMMIT_SHARE),
                |w| unchecked_of(w, |u| u.commit),
                commit_not_checked.seconds,
            ),
            met: recurrence_with(&clean_days, &unchecked, |d, u| {
                commit_of(d).saturating_sub(u.commit)
            }) >= RECURRENCE_DAYS,
        };
        let during = workloads_text(&whole.workloads, |a| {
            a.on_seconds(kind(ResourceKind::Commit))
        })
        .map_or(String::new(), |t| format!(" (by workload: {t})"));
        // 245: the sentence is scoped to its data and dates.
        let mut item = TelemetryItem::new(
            RuleKey::CrossCommit,
            None,
            c,
            format!(
                "Windows' commit limit (RAM plus the page file) was nearly reached in {} of {}{}{during}; {}. When \
                 the limit is reached, programs can fail to get memory although the RAM is not full.",
                words::duration(commit_on),
                whole.text(),
                whole.range(),
                // T4-37: the RAM, a word the user knows, not "memory itself".
                if their_mem == 0 {
                    "during that time the RAM itself did not run short".to_owned()
                } else {
                    format!(
                        "the RAM itself ran short in only {} of the time of {}",
                        words::pct(m),
                        if with_commit.len() == 1 {
                            "that workload"
                        } else {
                            "those workloads"
                        }
                    )
                }
            ),
        );
        item.evidence.push(ev(
            "label.role.commit",
            format!(
                "commit near its limit {} of {} of use ({})",
                words::duration(commit_on),
                words::duration(whole.seconds),
                words::pct(c)
            ),
        ));
        for (w, a) in &with_commit {
            item.evidence.push(ev(
                "label.role.commit",
                format!(
                    "commit near its limit {} of {} time",
                    words::pct(a.share(a.on_seconds(kind(ResourceKind::Commit)))),
                    words::activity(*w)
                ),
            ));
            item.evidence.push(ev(
                "label.role.mem",
                format!(
                    "memory short {} of {} time",
                    words::pct(a.share(a.on_seconds(kind(ResourceKind::Mem)))),
                    words::activity(*w)
                ),
            ));
        }
        // LV-12 (BC-2883): the data period is the whole use the share is of.
        item.evidence.extend(super::workload_history::use_period(
            whole.seconds,
            &whole.days,
        ));
        // H1-06 (BC-1011): the fix depends on what the Commit pressure check found over its own 7 days. 245 (DEC-204):
        // a page file Windows manages grows when commit nears the limit, designed behaviour: information, unless the
        // check advises a change; its information is never chained to.
        let system_managed = matches!(
            ctx.inv().get("pagefile.mode"),
            Some("automatic" | "system managed")
        );
        let information = system_managed && d4 != Some(Day0State::Advised);
        // REL-F01 (BC-3135): the chained step names the check's page file size step, so it is given only while the
        // check shows that step; a check that found that no page file size clears its finding gets no page file step
        // here either.
        let d4_item = ctx
            .inputs
            .day0
            .and_then(|a| a.item(RuleId::D4, Check::DayZero));
        let d4_sizes = d4_item.is_some_and(super::rules::d4_sizes_page_file);
        let d4_no_size = d4_item.is_some_and(super::rules::d4_no_page_file_size);
        match d4 {
            Some(Day0State::Advised) if d4_sizes => {
                item.actions.push(format!(
                    "Apply the page file fix of the Commit pressure check: it sizes the page file from the last \
                     {MEMORY_DAYS} days."
                ));
                item.after.push("D4".to_owned());
            }
            _ if d4_no_size => item.notes.push(format!(
                "The Commit pressure check gives no page file size: by its last {MEMORY_DAYS} days, a larger page \
                 file would not clear this."
            )),
            _ if information => item.notes.push(
                "Windows manages the page file and enlarges it when commit nears the limit; the Commit pressure \
                 check advises a change only when the limit stayed unchanged with commit at it."
                    .to_owned(),
            ),
            _ => {
                // T4-39: the dialog's path as the Commit pressure check gives it.
                item.actions.push(
                    "Check that the page file is not turned off or capped small (Win+R, SystemPropertiesPerformance, \
                     Advanced, Virtual memory, Change): let Windows manage it, or give it a custom size."
                        .to_owned(),
                );
                if d4 == Some(Day0State::Ok) {
                    item.notes.push(format!(
                        "The Commit pressure check advises no change for the last {MEMORY_DAYS} days, so it gives \
                         no page file size."
                    ));
                }
            }
        }
        // T4-39: freeing commit is free and immediate; an advised item only (information gives no step).
        if !information {
            item.actions.push(
                "When commit nears the limit, close or restart the programs that hold the most of it (the item's \
                 Cause line names them); for a local AI runtime, unload the models you are not using."
                    .to_owned(),
            );
        }
        // T4-38: more RAM raises the limit too; the page file does it for free. REL-F01: not where the Commit pressure
        // check found that a larger page file would not clear this.
        item.notes.push(
            if d4_no_size {
                "No RAM purchase: more RAM would also raise the commit limit, but commit near its limit alone does \
                 not show that the RAM is short."
            } else {
                "No RAM purchase: more RAM would also raise the commit limit, but a larger page file raises it for \
                 free while the RAM is not full."
            }
            .to_owned(),
        );
        item.notes.extend(note.clone());
        let unsure = settle_unchecked(
            &mut item,
            (Verdict { holds: true, met }, without),
            commit_not_checked,
            ("label.role.commit", "commit near its limit"),
        );
        let mut item = finish(
            item,
            ctx.severity(None, ResourceKind::Commit),
            mean_conf,
            false,
            met && !unsure,
        );
        if information {
            item.phase = Phase::Ok;
        }
        let reason = format!(
            "{} with at least 10 min near the limit{}",
            words::count(commit_days, "day", "days"),
            if met {
                String::new()
            } else {
                format!(", fewer than the {RECURRENCE_DAYS} needed")
            }
        );
        sure(
            &mut item,
            &if unsure {
                unchecked_reason(&reason, commit_not_checked)
            } else {
                reason
            },
        );
        // DEC-206, DEC-213: the commit episodes of the workloads the finding counts.
        with_cause(&mut item, t, ResourceKind::Commit, |e| {
            of_workloads(&whole.workloads, e.workload)
        });
        out.push(item);
    }
    // CPU cooling: thermal_limit with clock_deficit ≥ 20 % of CPU-bound time on ≥ 3 days.
    let (thermal, cpu_on) = clean.iter().fold((0u64, 0u64), |(t0, c0), (_, a)| {
        (
            t0.saturating_add(a.tag_seconds(Tag::ThermalLimit)),
            c0.saturating_add(a.on_seconds(kind(ResourceKind::CpuAll))),
        )
    });
    if cpu_on > 0 {
        let share = thermal as f64 / cpu_on as f64;
        // DEC-213 (BC-2956): the days of the workloads the share counts, as its seconds.
        let thermal_of = |d: &DayAggregate| {
            if !in_clean(d) {
                return 0;
            }
            d.tags
                .iter()
                .filter(|(tag, _)| *tag == Tag::ThermalLimit)
                .fold(0u64, |a, (_, n)| a.saturating_add(*n))
        };
        let days = recurrence(&clean_days, thermal_of);
        if share >= THERMAL_SHARE {
            let met = days >= RECURRENCE_DAYS;
            // N4-DSR-F-01: the verdict with the lost-clock seconds not checked for a stress tool left out of the
            // share's two sides (a stress tool loads every core) and out of their days, as a stress tool's are.
            let lost_not_checked = NotChecked {
                seconds: clean_days
                    .iter()
                    .zip(&unchecked)
                    .filter(|(d, _)| in_clean(d))
                    .fold(0u64, |a, (_, u)| a.saturating_add(u.lost_clock)),
                hours: unchecked_hours(&clean_days, &unchecked, in_clean, |r| r.thermal_hours),
            };
            let (thermal_left, cpu_on_left) = (
                thermal.saturating_sub(lost_not_checked.seconds),
                cpu_on.saturating_sub(lost_not_checked.seconds),
            );
            let without = Verdict {
                holds: cpu_on_left > 0 && thermal_left as f64 >= THERMAL_SHARE * cpu_on_left as f64,
                met: recurrence_with(&clean_days, &unchecked, |d, u| {
                    thermal_of(d).saturating_sub(u.lost_clock)
                }) >= RECURRENCE_DAYS,
            };
            // COOLING-REF (DEC-152): the measured clocks, when the cross scan read them.
            let clocks = t.cooling.filter(|c| {
                c.seconds > 0 && c.clock_mhz.is_finite() && c.reference_mhz.is_finite()
            });
            let learned = clocks
                .and_then(|c| c.learned)
                .filter(|l| l.mhz.is_finite() && l.mhz > 0.0);
            let held = clocks.map_or_else(String::new, |c| {
                let temp = c.temp_c.filter(|t| t.is_finite());
                match learned {
                    // DEC-152: the learned cool-start clock when it is above the runs' own first seconds.
                    // N3C-F12: a 90th percentile is what it reaches, not what it usually runs at.
                    Some(l) if l.mhz > c.reference_mhz => {
                        let held = temp.map_or_else(
                            || "at the temperature limit it ran at".to_owned(),
                            |t| format!("held at {t:.0} °C, it ran at"),
                        );
                        format!(
                            " From a cool start it reaches about {} (the 90th percentile of {} all-core runs that \
                             started cool over {}); {held} {}.",
                            ghz(l.mhz),
                            l.starts,
                            words::count(l.days as usize, "day", "days"),
                            ghz(c.clock_mhz)
                        )
                    }
                    _ => {
                        let at = temp.map_or_else(String::new, |t| format!(" {t:.0} °C at"));
                        format!(
                            " At the limit it held{at} {}, against {} in the first seconds of the same all-core \
                             runs.",
                            ghz(c.clock_mhz),
                            ghz(c.reference_mhz)
                        )
                    }
                }
            });
            // 247 (DEC-204, AR-05): the clock lost against the first seconds of the runs (or the cool-start clock when
            // higher), measured; on a processor that boosts to its temperature limit by design, a loss under
            // COOLING_DEFICIT_ADVISED is information.
            // A clock that is not finite gives no deficit (clamp keeps NaN): no bound, so no purchase.
            let deficit = clocks
                .map(|c| {
                    let reference = learned.map_or(c.reference_mhz, |l| l.mhz.max(c.reference_mhz));
                    if reference > 0.0 {
                        (1.0 - c.clock_mhz / reference).clamp(0.0, 0.99)
                    } else {
                        0.0
                    }
                })
                .filter(|d| d.is_finite());
            let designed = cpu::boosts_to_limit(ctx);
            // REL-F08 (BC-3153): the CPU facts table knows the processors that boost until their temperature limit
            // by design (AMD Zen 4 and Zen 5, Intel); for any other (AMD before Zen 4, a processor outside the table,
            // no processor name) that behaviour is not known, and the lost clock may be designed: information without
            // the cooler purchase and without the gain of a better cooler.
            let unknown_boost = !designed;
            let information = unknown_boost || deficit.is_none_or(|d| d < COOLING_DEFICIT_ADVISED);
            let during = workloads_text(&clean, |a| a.tag_seconds(Tag::ThermalLimit))
                .map_or(String::new(), |t| format!(" (by workload: {t})"));
            // T4-41: the clock the loss is measured against, as `deficit` takes it.
            let reference =
                if learned.is_some_and(|l| clocks.is_some_and(|c| l.mhz > c.reference_mhz)) {
                    "the clock of the runs that started cool"
                } else {
                    "the clock of the first seconds"
                };
            let summary = if unknown_boost {
                format!(
                    "The CPU reached its temperature limit and lost clock speed in {} of the {} during which all \
                     its cores were busy{during}.{held} Perfy does not know whether this processor boosts until its \
                     temperature limit by design, so it does not advise on cooling from this.",
                    words::pct(share.min(1.0)),
                    words::duration(cpu_on)
                )
            } else if information {
                // T4-40: both thresholds named, each against its clock.
                format!(
                    "The CPU reached its temperature limit and ran at least {:.0} % below {reference} in {} of the {} \
                     during which all its cores were busy{during}.{held} This processor boosts until its temperature \
                     limit by design; Perfy advises on cooling only when the clock at the limit is {} or more below \
                     {reference}{}.",
                    // 1 - 0.9 is 0.0999... in binary: rounded, as the threshold is a whole percent.
                    ((1.0 - crate::tags::CLOCK_DEFICIT_RATIO) * 100.0).round(),
                    words::pct(share.min(1.0)),
                    words::duration(cpu_on),
                    words::pct(COOLING_DEFICIT_ADVISED),
                    deficit.map_or(String::new(), |d| format!(
                        ", and it was {} below",
                        words::pct(d)
                    ))
                )
            } else {
                format!(
                    "The CPU reached its temperature limit and lost clock speed in {} of the {} during which all \
                     its cores were busy{during}: the cooler could not remove the heat fast enough.{held}",
                    words::pct(share.min(1.0)),
                    words::duration(cpu_on)
                )
            };
            let mut item = TelemetryItem::new(RuleKey::CrossCooling, None, share.min(1.0), summary);
            // 221c (cpu-support.md §1.2), BC-2947: a laptop's cooler is part of the laptop (the shared laptop test).
            let laptop = cpu::laptop(ctx).is_some();
            // DEC-204: the gain of a better cooler, bounded by the measured loss. REL-F08: none while the boost
            // behaviour is not known. REL-F04 (BC-3148): an upper bound of a loss measured on this PC, and it says so.
            // T4-41: one bound, against the clock the loss is measured from.
            if let Some(d) = deficit.filter(|_| !unknown_boost) {
                let r = 1.0 / (1.0 - d);
                // T5-21, item 387: a loss of the whole clock gives no bound, and no ceiling.
                item.ceiling = words::gain(r, r, "clock speed").map(|g| {
                    format!(
                        "{} can give back the clock lost at the limit, measured on this PC against {reference}: {g}, \
                         an upper bound. Long all-core work speeds up less than the clock.",
                        if laptop {
                            "Cooling that removes more heat (clean vents and fans, a stronger fan mode)"
                        } else {
                            "A cooler that removes more heat"
                        }
                    )
                });
            }
            if let Some(c) = clocks {
                let temp = c
                    .temp_c
                    .filter(|t| t.is_finite())
                    .map_or_else(String::new, |t| format!(", package temperature {t:.0} °C"));
                item.evidence.push(ev(
                    "cpu.freq.actual",
                    format!(
                        "median {} over {} at the temperature limit with lost clock speed{temp}; {} in the first \
                         10 s of the same all-core runs",
                        ghz(c.clock_mhz),
                        words::duration(c.seconds),
                        ghz(c.reference_mhz)
                    ),
                ));
                if let Some(l) = learned {
                    item.evidence.push(ev(
                        "cpu.freq.actual",
                        format!(
                            "cool-start clock {}: the 90th percentile of the first-10-s clocks of {} all-core runs \
                             that started at least 15 °C below the temperature limit, over {}",
                            ghz(l.mhz),
                            l.starts,
                            words::count(l.days as usize, "day", "days")
                        ),
                    ));
                }
            }
            item.evidence.push(ev(
                "label.tags",
                format!(
                    "at the temperature limit with lost clock speed {} of {} with all cores busy",
                    words::duration(thermal),
                    words::duration(cpu_on)
                ),
            ));
            item.notes.push(
                "Only seconds with a clock deficit count: a CPU at its temperature limit under all-core load is \
                 normal on CPUs that boost to it."
                    .to_owned(),
            );
            item.notes.push(
                if learned.is_some() {
                    "The lost clock speed is measured against the first 10 s of each all-core run, or against the \
                     clock of the runs that started cool when it is higher."
                } else {
                    "The lost clock speed is measured against the first 10 s of each all-core run: a run that starts \
                     with the CPU already hot shows a smaller loss."
                }
                .to_owned(),
            );
            item.notes.extend(cpu::cooling_notes(ctx));
            item.notes.extend(note.clone());
            if information {
                // Designed behaviour: no step; the ceiling tells what a better cooler could give at most.
            } else if laptop {
                // No cooler purchase on a laptop.
                item.actions.push(
                    "Clean dust from the air vents and fans, and keep the vents free: use the laptop on a hard, \
                     flat surface."
                        .to_owned(),
                );
                item.actions.push(
                    "If the PC maker's app offers a cooling or fan mode, try its strongest one."
                        .to_owned(),
                );
            } else {
                // T4-42: dust first, as on a laptop; where the fan curves are set.
                item.actions.push(
                    "Clean dust from the cooler's fins, the fans and the case filters.".to_owned(),
                );
                item.actions
                    .push("Check the cooler mounting and the thermal paste.".to_owned());
                item.actions.push(
                    "Check the fan curves (in the BIOS or the board maker's app) and the case airflow."
                        .to_owned(),
                );
                // DEC-204: a cooler purchase only with a measured bound of at least DISPLAY_GAIN_MIN, as GAME.gpu and
                // the CPU purchase require (review L2: a deficit of 0 gave a purchase whose gain was "at most 0 %").
                if deficit.is_some_and(|d| 1.0 / (1.0 - d) >= DISPLAY_GAIN_MIN) {
                    item.purchase = Some(Purchase {
                        text: "a cooler of a higher heat-dissipation class".to_owned(),
                        cost: Cost::Medium,
                        status: PurchaseStatus::AfterFreeFixes,
                    });
                } else if deficit.is_some() {
                    item.notes.push(format!(
                        "No cooler purchase: the clock lost at the limit is under {} of {reference}, so a better \
                         cooler would gain little.",
                        words::pct(1.0 - 1.0 / DISPLAY_GAIN_MIN)
                    ));
                } else {
                    item.notes.push(
                        "No cooler purchase: the clocks at the limit were not read, so Perfy cannot estimate the gain \
                         of a better cooler."
                            .to_owned(),
                    );
                }
            }
            let unsure = settle_unchecked(
                &mut item,
                (Verdict { holds: true, met }, without),
                lost_not_checked,
                (
                    "label.tags",
                    "at the temperature limit with lost clock speed",
                ),
            );
            let mut item = if information {
                finish_info(
                    item,
                    ctx.severity(None, ResourceKind::CpuAll),
                    mean_conf,
                    false,
                    false,
                    met && !unsure,
                )
            } else {
                finish(
                    item,
                    ctx.severity(None, ResourceKind::CpuAll),
                    mean_conf,
                    false,
                    met && !unsure,
                )
            };
            let reason = format!(
                "{} with at least 10 min at the limit{}",
                words::count(days, "day", "days"),
                if met {
                    String::new()
                } else {
                    format!(", fewer than the {RECURRENCE_DAYS} needed")
                }
            );
            sure(
                &mut item,
                &if unsure {
                    unchecked_reason(&reason, lost_not_checked)
                } else {
                    reason
                },
            );
            // DEC-206: the all-core episodes at the temperature limit, of the workloads the share counts (DEC-213).
            with_cause(&mut item, t, ResourceKind::CpuAll, |e| {
                e.tags.contains(Tag::ThermalLimit) && of_workloads(&clean, e.workload)
            });
            out.push(item);
        } else {
            // Item 411 (G-04): without the processor's temperature, the clock lost that no power limit explains.
            checks::cooling_unread(
                ctx,
                &clean,
                (&clean_days, &power_days),
                cpu_on,
                mean_conf,
                out,
            );
        }
    }
    // CS-C5: a power limit set the all-core clock; the board slowed the processor.
    cpu::cross_power(
        ctx,
        &clean,
        (&clean_days, &power_days, &unchecked, &thermal_days),
        mean_conf,
        note.as_ref(),
        out,
    );
    cpu::cross_vrm(ctx, aggs, mean_conf, out);
    // Item 411 (G-05, G-12): the graphics card's cooling and its PCIe link.
    checks::gpu_cooling(ctx, aggs, mean_conf, out);
    checks::pcie_link(ctx, aggs, mean_conf, out);
    // NVMe thermal: ≥ 3 NVMe episodes tagged nvme_thermal, on ≥ 2 days for normal advice (H1-05).
    // 249 (AR-08): the tag set is per second, not per device, so only the episodes of an NVMe drive count (an HDD
    // episode in the same second carries the tag too).
    let nvme: Vec<&EpisodeSummary> = t.episodes.iter().filter(|e| nvme_throttled(e)).collect();
    if nvme.len() >= NVME_THERMAL_EPISODES {
        let names: BTreeSet<&str> = nvme.iter().map(|e| e.resource.name.as_str()).collect();
        let days = episode_days(&nvme);
        // Item 454 (review 447, B2-01): the drives' own thermal-management seconds in each episode (the counters the tag
        // reads), not the episode's length: a 12-min install with 4 s of throttling read "slowed itself once for 12
        // min" and met the recurrence on its own. 248 (DEC-205, AR-04): 3 days with 60 s or more, or one of 10 min.
        let read: Vec<Option<u64>> = nvme
            .iter()
            .map(|e| {
                t.nvme_throttle
                    .iter()
                    .find(|(s, m, _)| *s == e.start && *m == e.resource.name)
                    .map(|(_, _, n)| *n)
            })
            .collect();
        let counted: Vec<(Timestamp, u64)> = nvme
            .iter()
            .zip(&read)
            .filter_map(|(e, n)| n.map(|n| (e.start, n)))
            .collect();
        // Review R472, finding 2: an episode whose counters were not read (the collector reads the newest 32; a
        // drive without the series) counts by its length, as without the counters; the episodes read count by
        // their own thermal-management time, so 32 episodes read at 0 s are no recurrence.
        let unread: Vec<(Timestamp, u64)> = nvme
            .iter()
            .zip(&read)
            .filter(|(_, n)| n.is_none())
            .map(|(e, _)| {
                (
                    e.start,
                    u64::try_from(e.end.micros_since(e.start).max(0) / 1_000_000).unwrap_or(0),
                )
            })
            .collect();
        let counted_s = counted.iter().fold(0u64, |s, (_, n)| s.saturating_add(*n));
        let span_s = nvme.iter().fold(0u64, |s, e| {
            s.saturating_add(
                u64::try_from(e.end.micros_since(e.start).max(0) / 1_000_000).unwrap_or(0),
            )
        });
        let throttling: Vec<(Timestamp, u64)> =
            counted.iter().copied().filter(|(_, n)| *n > 0).collect();
        // The counters were read and never rose: the tag came from the temperature alone, which is no slowdown. Only
        // when every episode was read (review R472, finding 4: the collector reads the newest 32, and the others
        // may have throttled).
        let temperature_only = counted_s == 0 && !counted.is_empty() && unread.is_empty();
        let recurrence = super::inputs::EpisodeDays::of_seconds(
            throttling.iter().copied().chain(unread.iter().copied()),
        );
        let met = !temperature_only && recurrence.recurs();
        let peak = t
            .nvme_temp_peaks
            .iter()
            .filter(|(m, _)| names.contains(m.as_str()))
            .map(|(_, c)| *c)
            .filter(|c| c.is_finite())
            .reduce(f64::max);
        let peak_text = peak.map_or(String::new(), |c| format!(", up to {c:.0} °C"));
        // T4-47: one drive or several, and what the counters show in plain words.
        let several = names.len() > 1;
        let (drive, itself, its) = if several {
            ("drives", "themselves", "their")
        } else {
            ("drive", "itself", "its")
        };
        let named = names.into_iter().collect::<Vec<_>>().join(", ");
        let summary = if counted_s > 0 {
            format!(
                "The NVMe {drive} {named} slowed {itself} to lower {its} temperature {} for {} in all{peak_text}, as \
                 {its} thermal-management counters show: while a drive does this, its reads and writes may be \
                 slower.",
                words::count(throttling.len(), "time", "times"),
                words::duration(counted_s)
            )
        } else if temperature_only {
            format!(
                "The NVMe {drive} {named} ran within {:.0} °C of {its} warning temperature in {}{peak_text}, without \
                 slowing {itself}: {its} thermal-management counters did not rise.",
                crate::tags::NVME_THERMAL_MARGIN_C,
                words::count(nvme.len(), "disk episode", "disk episodes")
            )
        } else {
            format!(
                "The NVMe {drive} {named} neared {its} warning temperature or slowed {itself} to lower it in {} of \
                 {} of disk activity in all{peak_text}: while a drive slows itself, its reads and writes may be \
                 slower.",
                words::count(nvme.len(), "disk episode", "disk episodes"),
                words::duration(span_s)
            )
        };
        let mut item = TelemetryItem::new(
            RuleKey::CrossNvme,
            None,
            episode_share(&nvme, aggs),
            summary,
        );
        item.evidence.push(if counted_s > 0 {
            ev(
                "disk.throttle.time",
                format!(
                    "thermal-management time {} in {}{} on {}",
                    words::duration(counted_s),
                    words::count(counted.len(), "disk episode", "disk episodes"),
                    // Review R472, finding 4: the time is of the episodes read, not of all of them.
                    if counted.len() < nvme.len() {
                        format!(" read of {}", nvme.len())
                    } else {
                        String::new()
                    },
                    words::count(days, "day", "days")
                ),
            )
        } else {
            ev(
                "episode.tags",
                format!(
                    "near the warning temperature or slowing itself in {} on {}, {} of disk activity in all{}",
                    words::count(nvme.len(), "disk episode", "disk episodes"),
                    words::count(days, "day", "days"),
                    words::duration(span_s),
                    if temperature_only {
                        "; the thermal-management counters did not rise"
                    } else {
                        ""
                    }
                ),
            )
        });
        match peak {
            Some(c) => item.evidence.push(ev(
                "disk.temp",
                format!("composite temperature peak {c:.0} °C in those episodes"),
            )),
            None => item
                .missing
                .push("telemetry disk.temp of the drive during those episodes".to_owned()),
        }
        // T4-47: no acronym, and the temperature only when it was read.
        item.notes.push(
            "Perfy does not read the drive's own warning and critical temperatures; it reads the drive's \
             thermal-management counters and, when available, its temperature."
                .to_owned(),
        );
        // T4-48: the step does not assume a heatsink is fitted; many boards ship one for each M.2 slot.
        item.actions.push(
            "Check that the drive sits under a heatsink (many boards ship one for each M.2 slot: fit it if it is \
             unused), that its thermal pad touches the drive, and that air flows over it."
                .to_owned(),
        );
        // D-13 (T4-48): the usual remedy for a drive that throttles, at a low cost, after the free step. BC-2947: not
        // on a laptop (the shared laptop test), whose case seldom has room above the drive for one.
        if !super::rules::is_laptop(ctx.inv()) {
            item.purchase = Some(Purchase {
                text: if several {
                    "an M.2 heatsink for each drive that has none (many boards include one for each M.2 slot)"
                } else {
                    "an M.2 heatsink for the drive, if it has none (many boards include one for each M.2 slot)"
                }
                .to_owned(),
                cost: Cost::Low,
                status: PurchaseStatus::AfterFreeFixes,
            });
        }
        let mut item = finish(
            item,
            ctx.severity(None, ResourceKind::Disk),
            mean_conf,
            false,
            met,
        );
        let reason = episode_reason(nvme.len(), days, &recurrence, met);
        sure(&mut item, &reason);
        // DEC-206: the programs whose I/O the throttled episodes carried.
        with_cause(&mut item, t, ResourceKind::Disk, nvme_throttled);
        out.push(item);
    }
    // Hard disk write cliff: ≥ 2 smr_cliff episodes (H1-20); "SMR" only when the facts file says the model is.
    // 249 (AR-08): the episodes of a hard disk only: an NVMe episode in a second another disk tagged is not this one.
    let smr: Vec<&EpisodeSummary> = t.episodes.iter().filter(|e| hdd_slowed(e)).collect();
    if smr.len() >= HDD_CLIFF_EPISODES {
        let names: BTreeSet<&str> = smr.iter().map(|e| e.resource.name.as_str()).collect();
        let days = episode_days(&smr);
        // 248 (DEC-205, AR-04): 3 days with 60 s or more of these episodes, or one of 10 min.
        let recurrence = super::inputs::EpisodeDays::of(smr.iter().map(|e| (e.start, e.end)));
        let met = recurrence.recurs();
        let fact = ctx
            .inputs
            .facts
            .smr
            .iter()
            .find(|f| f.valid_on(ctx.today) && names.iter().any(|n| f.value.matches(n)));
        let why = if fact.is_some() {
            "it is an SMR (shingled) disk, which slows down sharply once its write cache is full"
        } else {
            "a hard disk slows down like this when its write cache fills or other reads compete"
        };
        let mut item = TelemetryItem::new(
            RuleKey::CrossHdd,
            None,
            episode_share(&smr, aggs),
            format!(
                "Long writes to the hard disk {} slowed down sharply {}: {why}.",
                names.iter().copied().collect::<Vec<_>>().join(", "),
                words::count(smr.len(), "time", "times")
            ),
        );
        item.evidence.push(ev(
            "episode.tags",
            format!(
                "write throughput collapse in {} on {}",
                words::count(smr.len(), "disk episode", "disk episodes"),
                words::count(days, "day", "days")
            ),
        ));
        // Item 387 (BC-3101): the target from the inventory's disk classes, as GAME.disk words it.
        let (target, first) = move_target(ctx.inv(), "it");
        item.actions.push(match first {
            Some(first) => {
                format!("Move data that is written often or in long runs {target}. {first}")
            }
            None => format!("Move data that is written often or in long runs {target}."),
        });
        // 249 (AR-08): a purchase only when the facts file names the model SMR; otherwise the cause is not known.
        if fact.is_some() {
            // T4-49: the acronym explained.
            item.purchase = Some(Purchase {
                text: "an SSD, or a CMR (conventional, not shingled) hard disk, for data written in long runs"
                    .to_owned(),
                cost: Cost::Medium,
                status: PurchaseStatus::AfterFreeFixes,
            });
        }
        if let Some(f) = fact {
            // T4-11: the maker's workload rating counts the data read and written, not the writes alone.
            if let Some(tb) = f.value.rated_tb_per_year {
                item.notes.push(format!(
                    "Compare the data the disk reads and writes in a year with its rated workload of {tb} TB per \
                     year: the maker's rating counts both."
                ));
            }
            item.sources
                .push(format!("fact SMR drive: {}", f.provenance()));
        } else {
            // T4-49: Perfy's list, not "the facts file"; the summary names a likely cause, which this cannot confirm.
            item.notes.push(
                "Perfy's list of drives does not say whether this disk uses SMR (shingled) recording, so the cause \
                 cannot be confirmed."
                    .to_owned(),
            );
        }
        item.missing.push(
            "how busy the hard disk was during interactive use (the agent does not report it yet)"
                .to_owned(),
        );
        let mut item = finish(
            item,
            ctx.severity(None, ResourceKind::Disk),
            mean_conf,
            false,
            met,
        );
        let reason = episode_reason(smr.len(), days, &recurrence, met);
        sure(&mut item, &reason);
        // 249 (AR-08): without the SMR fact the cause is not known: information, the step an option.
        if fact.is_none() {
            item.phase = Phase::Ok;
            let steps = std::mem::take(&mut item.actions);
            item.notes
                .extend(steps.into_iter().map(|s| format!("An option: {s}")));
        }
        // DEC-206: the programs that wrote in the slowed episodes.
        with_cause(&mut item, t, ResourceKind::Disk, hdd_slowed);
        out.push(item);
    }
    // Network (H1-21): only a Wi-Fi link that was weak at least 3 times gives an item (a wired link, D7); a slow
    // Internet connection alone gives none, and is told only next to the Wi-Fi item.
    let net = |tag: Tag| -> Vec<&EpisodeSummary> {
        t.episodes
            .iter()
            .filter(|e| e.resource.kind == ResourceKind::Net && e.tags.contains(tag))
            .collect()
    };
    let (degraded_eps, wan_eps) = (net(Tag::WifiDegraded), net(Tag::WanBound));
    // 249: an episode the Internet connection bounded is not a weak radio link, even with a weak-link second in it.
    let degraded_eps: Vec<&EpisodeSummary> = degraded_eps
        .into_iter()
        .filter(|e| !e.tags.contains(Tag::WanBound))
        .collect();
    let (degraded, wan) = (degraded_eps.len(), wan_eps.len());
    if degraded >= WIFI_DEGRADED_EPISODES {
        let days = episode_days(&degraded_eps);
        // 248 (DEC-205, AR-04): 3 days with 60 s or more of these episodes, or one of 10 min.
        let recurrence =
            super::inputs::EpisodeDays::of(degraded_eps.iter().map(|e| (e.start, e.end)));
        let met = recurrence.recurs();
        let mut item = TelemetryItem::new(
            RuleKey::CrossNetwork,
            None,
            episode_share(&degraded_eps, aggs),
            format!(
                "The Wi-Fi link was weak {} (a low signal, or a link speed under half its usual value) while the \
                 network limited the PC: transfers waited for the radio link.",
                words::count(degraded, "time", "times")
            ),
        );
        item.evidence.push(ev(
            "episode.tags",
            format!(
                "weak Wi-Fi in {} on {}",
                words::count(degraded, "network episode", "network episodes"),
                words::count(days, "day", "days")
            ),
        ));
        // 249: the free steps before a cable: the router's place, the band, the driver.
        item.actions.extend([
            "Move the router or the PC so that fewer walls and floors lie between them, and keep the router in the \
             open, away from metal and other radios."
                .to_owned(),
            "If the Wi-Fi adapter and the router support it, connect on the 5 GHz or 6 GHz band (Perfy does not read \
             which bands the adapter supports)."
                .to_owned(),
            "Update the Wi-Fi adapter's driver from the PC's or the adapter's maker.".to_owned(),
        ]);
        // BC-3135 (item 411): the chain to Network link only while that check advises the wired link; otherwise the
        // step stands on its own (it waited for that check and pointed to it whatever it showed).
        if ctx.day0(RuleId::D7) == Some(Day0State::Advised) {
            item.actions.push(
                "Then, if the link stays weak, use a wired Ethernet link to the router for the affected workloads \
                 (see Network link)."
                    .to_owned(),
            );
            item.after.push("D7".to_owned());
        } else {
            item.actions.push(
                "Then, if the link stays weak, use a wired Ethernet link to the router for the affected workloads."
                    .to_owned(),
            );
        }
        if wan > 0 {
            item.evidence.push(ev(
                "episode.tags",
                format!(
                    "Internet connection at its rate in {}",
                    words::count(wan, "network episode", "network episodes")
                ),
            ));
            item.notes.push(format!(
                "The Internet connection itself was the limit {}: a cable does not raise that.",
                words::count(wan, "time", "times")
            ));
        }
        let mut item = finish(
            item,
            ctx.severity(None, ResourceKind::Net),
            mean_conf,
            false,
            met,
        );
        let reason = episode_reason(degraded, days, &recurrence, met);
        sure(&mut item, &reason);
        // DEC-206: the dates of the weak-link episodes (traffic is not measured per program).
        with_cause_if_any(&mut item, t, ResourceKind::Net, |e| {
            e.tags.contains(Tag::WifiDegraded)
        });
        out.push(item);
    }
}

// Order of presentation: free fixes before purchases, then score (highest first), then rule.
/// ADVICE-ACTION: an advised item with no free fix, no purchase and no item whose steps come first is an
/// observation, not advice: it is shown as information (`ok`) with its finding kept.
fn settle_steps(items: &mut [TelemetryItem]) {
    for i in items {
        if i.advised_without_step() {
            i.phase = Phase::Ok;
            i.notes.push(super::NO_STEP_NOTE.to_owned());
        }
    }
}

fn rank(items: &mut [TelemetryItem]) {
    items.sort_by(|a, b| {
        a.cost_rank()
            .cmp(&b.cost_rank())
            .then(b.score.total_cmp(&a.score))
            .then(a.rule.cmp(&b.rule))
    });
}

/// Evaluates the telemetry rules; deterministic and free of side effects.
pub fn evaluate(inputs: &WorkloadInputs<'_>) -> WorkloadAdvice {
    let ctx = Ctx {
        inputs,
        today: Date::of(inputs.now),
    };
    let t = inputs.telemetry;
    let mut aggs: Vec<(Workload, Agg)> = Vec::new();
    let mut sections = Vec::new();
    for &w in Workload::all() {
        let sessions = ctx.sessions(w);
        let a = Agg::of(&t.days, w).on_session_days(&sessions);
        if a.seconds == 0 && sessions.is_empty() {
            continue;
        }
        let minimum = Minimum::of(w);
        let session_seconds: u64 = sessions
            .iter()
            .fold(0u64, |s, x| s.saturating_add(u64::from(x.seconds)));
        let seconds = a.seconds.max(session_seconds);
        let met = minimum.is_some_and(|m| m.met(sessions.len(), seconds, a.days.len()));
        // DEC-203 (AR-03): the last day of the workload's data, its last session's end, else its last labelled day.
        let last = sessions
            .iter()
            .map(|s| Date::of(s.end.max(s.start)))
            .max()
            .or_else(|| a.days.last().copied());
        let stale = last.filter(|l| ctx.today.days_since(*l) > STALE_DAYS);
        // A stale workload's rules run as below the minimum: their confidence and score are a Low item's.
        let rules_met = met && stale.is_none();
        let mut items = Vec::new();
        match w {
            Workload::Game => game(&ctx, &a, rules_met, &mut items),
            Workload::Vr => vr(&ctx, &a, rules_met, &mut items),
            Workload::Build => build(&ctx, &a, rules_met, &mut items),
            Workload::Ai => ai(&ctx, &a, rules_met, &mut items),
            Workload::Render => render::render(&ctx, &a, rules_met, &mut items),
            Workload::Vm | Workload::Media | Workload::Other => {}
        }
        // D-18 (item 396): the graphics card or drives each item is about, for the window's declines.
        device::identify(&ctx, Some((w, &a)), &mut items);
        settle_steps(&mut items);
        rank(&mut items);
        super::workload_history::annotate(
            &mut items,
            w,
            &t.days,
            &t.headroom_days,
            &sessions,
            seconds,
            inputs.history,
        );
        if let Some(l) = stale {
            age_out(&mut items, l);
        }
        for i in &mut items {
            early_signal_note(i, minimum.filter(|_| !met));
        }
        let mut states: Vec<(State, f64)> = [State::Limited, State::Unconstrained, State::Capped]
            .into_iter()
            .map(|s| (s, a.share(a.state_seconds(s))))
            .filter(|(_, x)| *x > 0.0)
            .collect();
        states.sort_by(|x, y| y.1.total_cmp(&x.1));
        let mut limiters: Vec<(ResourceRef, f64)> = a
            .dominant
            .iter()
            .map(|(r, n)| (r.clone(), a.share(*n)))
            .collect();
        limiters.sort_by(|x, y| y.1.total_cmp(&x.1).then(x.0.cmp(&y.0)));
        let fps = (w == Workload::Game)
            .then(|| {
                let mut p50: Vec<f64> = sessions.iter().filter_map(|s| s.fps_p50).collect();
                let p1 = sessions.iter().filter_map(|s| s.fps_p1).reduce(f64::min)?;
                p50.sort_by(f64::total_cmp);
                let mid = p50.get(p50.len() / 2).copied()?;
                Some((mid, p1))
            })
            .flatten();
        sections.push(WorkloadSection {
            workload: w,
            sessions: sessions.len(),
            seconds,
            // LE-27 (BC-2641): the days its sessions ran on, next to the session count.
            days: a.days.len(),
            confidence: a.confidence(),
            minimum,
            minimum_met: met,
            states,
            limiters,
            fps,
            items,
        });
        aggs.push((w, a));
    }
    let mut cross_items = Vec::new();
    cross(&ctx, &aggs, &mut cross_items);
    device::identify(&ctx, None, &mut cross_items);
    settle_steps(&mut cross_items);
    rank(&mut cross_items);
    super::workload_history::annotate_cross(&mut cross_items, &t.days);
    for i in &mut cross_items {
        early_signal_note(i, None);
    }
    let mut versions = t.versions.clone();
    versions.sort_unstable();
    versions.dedup();
    WorkloadAdvice {
        as_of: ctx.today,
        from: t.from,
        to: t.to,
        versions,
        sections,
        cross: cross_items,
    }
}

impl Phase {
    pub fn text(self) -> &'static str {
        match self {
            Phase::Advised => "advised",
            Phase::Ok => "ok",
            Phase::EarlySignal => "early signal",
            Phase::InsufficientEvidence => "insufficient evidence",
        }
    }
}

impl PurchaseStatus {
    pub fn text(&self) -> String {
        match self {
            // T5-13: the items to act on first, by title ("after Memory profile (EXPO)").
            PurchaseStatus::Queued { behind } => format!("after {}", behind.join(", ")),
            PurchaseStatus::AfterFreeFixes => {
                "only if the limit remains after the free fixes".to_owned()
            }
            PurchaseStatus::Advised => "advised".to_owned(),
        }
    }
}

/// The resource label as rendered (`GPU 1002:7550`).
pub fn resource_text(r: &ResourceRef) -> String {
    if r.name.is_empty() {
        r.kind.name().to_owned()
    } else {
        format!("{} {}", r.kind.name(), r.name)
    }
}

fn render_item(out: &mut String, item: &TelemetryItem) {
    let s = |t: &str| sanitize::text(t, MAX_TEXT);
    // Item 387 (BC-3122): an item that concludes nothing shows no confidence, as on the wire and the page.
    let confidence = if item.phase == Phase::InsufficientEvidence {
        String::new()
    } else {
        format!(", confidence {:?}", item.confidence)
    };
    let _ = writeln!(
        out,
        "  {} {}: {} (cost {}, score {:.3}{confidence})",
        item.rule.id(),
        item.title(),
        item.phase.text(),
        item.cost().map_or("-", Cost::text),
        item.score,
    );
    let _ = writeln!(out, "    {}", s(&item.summary));
    if !item.evidence.is_empty() {
        out.push_str("    Evidence:\n");
        for e in &item.evidence {
            let _ = writeln!(out, "      - {}: {}", s(&e.source.text()), s(&e.value));
        }
    }
    if !item.missing.is_empty() {
        out.push_str("    Missing:\n");
        for m in &item.missing {
            let _ = writeln!(out, "      - {}", s(m));
        }
    }
    if !item.after.is_empty() {
        let _ = writeln!(out, "    After: {}", s(&item.after.join(", ")));
    }
    if !item.actions.is_empty() {
        out.push_str("    Free fixes:\n");
        for (n, a) in item.actions.iter().enumerate() {
            let _ = writeln!(out, "      {}. {}", n.saturating_add(1), s(a));
        }
    }
    if let Some(p) = &item.purchase {
        let _ = writeln!(
            out,
            "    Purchase ({}, cost {}): {}",
            p.status.text(),
            p.cost.text(),
            s(&p.text)
        );
    }
    if let Some(c) = &item.ceiling {
        let _ = writeln!(out, "    Ceiling: {}", s(c));
    }
    if !item.sources.is_empty() {
        out.push_str("    Sources:\n");
        for x in &item.sources {
            let _ = writeln!(out, "      - {}", s(x));
        }
    }
    if !item.notes.is_empty() {
        out.push_str("    Notes:\n");
        for n in &item.notes {
            let _ = writeln!(out, "      - {}", s(n));
        }
    }
}

impl TelemetryItem {
    /// The texts of the item the user reads on its card (advisor.md §12.7): the title, the summary, the data
    /// period, the steps, the purchase with the titles it is queued behind (N3A-F05), the ceiling and the notes. The
    /// evidence, missing-input and source lists are the technical detail and may name series and keys.
    pub fn user_texts(&self) -> Vec<&str> {
        let period = super::workload_history::DATA_PERIOD;
        let mut out = vec![self.title(), self.summary.as_str()];
        out.extend(
            self.evidence
                .iter()
                .filter(|e| matches!(&e.source, super::Source::Telemetry(s) if s == period))
                .map(|e| e.value.as_str()),
        );
        out.extend(self.actions.iter().map(String::as_str));
        if let Some(p) = &self.purchase {
            out.push(p.text.as_str());
            if let PurchaseStatus::Queued { behind } = &p.status {
                out.extend(behind.iter().map(String::as_str));
            }
        }
        out.extend(self.ceiling.as_deref());
        out.extend(self.notes.iter().map(String::as_str));
        out
    }
}

impl WorkloadAdvice {
    /// The rule ids of the items that are advised and offer no step ([`TelemetryItem::advised_without_step`]);
    /// always empty after [`evaluate`].
    pub fn without_step(&self) -> Vec<String> {
        self.sections
            .iter()
            .flat_map(|s| s.items.iter())
            .chain(self.cross.iter())
            .filter(|i| i.advised_without_step())
            .map(|i| i.rule.id().to_owned())
            .collect()
    }

    /// What [`words::problems`] finds in the texts of every item ([`TelemetryItem::user_texts`]), one line per
    /// problem: "GAME.vram: code ON in \"...\"". Empty when every text is plain language.
    pub fn wording_problems(&self) -> Vec<String> {
        let items = self
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .chain(self.cross.iter());
        let mut out = Vec::new();
        for item in items {
            for text in item.user_texts() {
                for p in words::problems(text) {
                    out.push(format!("{}: {p} in {text:?}", item.rule.id()));
                }
            }
        }
        out
    }

    /// Plain text for the terminal and goldens; every string is sanitised.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Telemetry advice as of {}; data {} to {}; classifier version {}",
            self.as_of,
            utc_text(self.from),
            utc_text(self.to),
            if self.versions.is_empty() {
                "none".to_owned()
            } else {
                self.versions
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        );
        out.push_str(
            "Per workload: free fixes first (by score), then purchases; purchases only once the evidence minimum is \
             met.\n",
        );
        if self.sections.is_empty() {
            // Item 374: the dates, not "the window".
            let _ = writeln!(
                out,
                "\nNo labelled workload data from {} to {}.",
                utc_text(self.from),
                utc_text(self.to)
            );
        }
        for sec in &self.sections {
            out.push('\n');
            let w = sec.workload.name();
            let _ = write!(
                out,
                "{w}: {}, {} on {}",
                super::plural(sec.sessions, "session", "sessions"),
                hours(sec.seconds),
                super::plural(sec.days, "day", "days")
            );
            if let Some(c) = sec.confidence {
                let _ = write!(
                    out,
                    ", mean confidence {c:.2} ({:?})",
                    crate::label::class(c)
                );
            }
            out.push('\n');
            match sec.minimum {
                Some(m) if sec.minimum_met => {
                    let _ = writeln!(out, "  Evidence minimum {}: met", m.full_text(sec.workload));
                }
                Some(m) => {
                    let _ = writeln!(
                        out,
                        "  Evidence minimum {}: not met; early signals (Low, {})",
                        m.full_text(sec.workload),
                        super::plural(sec.sessions, "session", "sessions")
                    );
                }
                None => out.push_str("  No workload-specific rules in v1; the time counts in the cross-workload rules.\n"),
            }
            // Item 623 (A-08): the shares of the window's Advice page and of `perfy report`.
            let shares = split(
                &sec.states.iter().map(|s| s.1).collect::<Vec<_>>(),
                sec.states.iter().position(|s| s.0 == State::Limited),
                &sec.limiters.iter().map(|l| l.1).collect::<Vec<_>>(),
                1.0,
                Digits::Tenth,
            );
            let st: Vec<String> = sec
                .states
                .iter()
                .zip(shares.states)
                .filter(|(_, share)| !share.is_zero())
                .map(|((s, _), share)| format!("{} {share}", s.name()))
                .collect();
            if !st.is_empty() {
                let _ = writeln!(out, "  States: {}", st.join(", "));
            }
            let li: Vec<String> = sec
                .limiters
                .iter()
                .zip(shares.limiters)
                .filter(|(_, share)| !share.is_zero())
                .map(|((r, _), share)| {
                    format!("{} {share}", sanitize::text(&resource_text(r), 128))
                })
                .collect();
            if !li.is_empty() {
                let _ = writeln!(out, "  Limiters (dominant share): {}", li.join(", "));
            }
            if let Some((p50, p1)) = sec.fps {
                let _ = writeln!(
                    out,
                    "  Frame rate: median session p50 {p50:.1} fps, lowest p1 {p1:.1} fps"
                );
            }
            if sec.items.is_empty() && sec.minimum.is_some() {
                out.push_str("  No rule fired.\n");
            }
            for item in &sec.items {
                render_item(&mut out, item);
            }
        }
        out.push_str("\nCross-workload:\n");
        if self.cross.is_empty() {
            out.push_str("  No rule fired.\n");
        }
        for item in &self.cross {
            render_item(&mut out, item);
        }
        out
    }
}

/// The CPU-family rules and wording (cpu-support.md §7.3).
#[path = "workload_cpu.rs"]
mod cpu;

/// The GPU rules that read the card's own limits (#80).
#[path = "workload_gpu.rs"]
mod gpu;

/// The RENDER rules (DEC-172).
#[path = "workload_render.rs"]
mod render;

/// The graphics card or drives an item is about (D-18, item 396).
#[path = "workload_device.rs"]
mod device;
pub use device::{DEVICE, MAX_DEVICES, is_device};

/// The display rate, the power source and the per-game figures of the GAME items (item 408).
#[path = "workload_refresh.rs"]
mod refresh;
pub use refresh::{GameHeadroom, GameSeconds, PowerSplit, SAME_RATE, SessionReadings, ShownOn};

#[cfg(test)]
#[path = "workload_rules_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "workload_policy_tests.rs"]
mod policy_tests;

#[cfg(test)]
#[path = "workload_config_tests.rs"]
mod config_tests;

#[cfg(test)]
#[path = "workload_reliability_tests.rs"]
mod reliability_tests;

/// The checks of item 411: the graphics card's cooling and PCIe link, X.cooling without the processor's temperature.
#[path = "workload_checks.rs"]
mod checks;
pub use checks::{
    GPU_COOLING_SHARE, GPU_FAULT_DAY_SECONDS, GPU_FAULT_DAYS, GPU_FAULT_SECONDS, PCIE_DAY_SECONDS,
    PCIE_DAYS, PCIE_SLOW_SHARE,
};
