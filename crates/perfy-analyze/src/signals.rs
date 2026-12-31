//! Per-second classifier input (docs/design/analytics.md §3).
//!
//! A [`SecondInput`] is one second of signals, built from plain values: the collector fills it from its
//! providers (M6b), the offline recompute from stored series, and tests from literals. It has no storage or
//! IPC dependency. Faster sources are already reduced to one value per second (mean or max) and PresentMon
//! frames to per-second medians; cumulative counters that the classifier compares between seconds (evicted
//! bytes, the commit limit, NVMe thermal counters) are passed as raw totals.
//!
//! Every signal is optional. `None` means "not measured this second" and never counts as zero load: it lowers
//! coverage and confidence (§9). Non-finite values are treated as missing ([`finite`]). Agent-supplied
//! hardware series marked Degraded are passed as `None` by the caller (§9, proposed).

use crate::workload::Workload;
use perfy_model::frame::SampleFlags;
use perfy_model::status::ReasonCode;
use perfy_model::time::Timestamp;

/// A process, keyed by (PID, CreateTime): PIDs are reused, so the PID alone never identifies a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ProcessKey {
    pub pid: u32,
    /// Process creation time (FILETIME, 100 ns units), as reported by the class 5 snapshot.
    pub create_time: i64,
}

/// One second of classifier input.
#[derive(Debug, Clone, PartialEq)]
pub struct SecondInput {
    /// Scheduled tick, UTC.
    pub t: Timestamp,
    pub cpu: CpuSignals,
    pub mem: MemSignals,
    /// One entry per adapter kept by the D3DKMT type filter (§3).
    pub gpus: Vec<GpuSignals>,
    /// PresentMon per-second medians of the presenting target process, if any.
    pub frames: Option<FrameSignals>,
    pub disks: Vec<DiskSignals>,
    pub nets: Vec<NetSignals>,
    pub session: SessionSignals,
    /// Class 5 process snapshot; `None` when the snapshot is unavailable this second.
    pub processes: Option<Vec<ProcessSample>>,
    /// What the processes outside `processes` used, when the snapshot keeps only the top processes (the
    /// collector stores the top 8 per resource and an "other" bucket, analytics.md §10). It counts in the
    /// totals that shares are computed against; `None` when `processes` holds every process.
    pub other: Option<OtherProcesses>,
    /// The store thinned this second's process section (RND-SR-01): an IDLE second off the 10 s process grid, as the
    /// online idle gate judged it, so `processes` is absent by design, not missing, and the gate may judge the second
    /// ([`crate::pipeline::judged`]). Set by the online sink when it thins the section, and by a replay of stored data
    /// when the stored label of such a second is IDLE with a confidence above 0. A stall (no process section was
    /// collected) never sets it.
    pub processes_thinned: bool,
    /// The sources the second lacks, each once, with why: a source without series (none of its series had a sample over
    /// the [`crate::mapper::SOURCE_WINDOW_US`] up to the second, item 567; PresentMon none in the store), with its
    /// reason, and a source whose samples the classifier used over that window gave no usable value, with what they
    /// carried (item 116, BC-3419). Explain lists them, of the CPU's two limit sources only the vendor's
    /// ([`crate::explain::missing_sources`]).
    pub unavailable: Vec<(Source, Missing)>,
}

/// Why a source is in Explain's missing-source list ([`SecondInput::unavailable`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// The source has no series: it is not available, for this reason.
    Unavailable(ReasonCode),
    /// Item 116 (116-correctness-1): the source has no series, and the stored data does not tell why (the Ryzen Master
    /// SDK's series are stored with SOURCE_ERROR samples alike whether the broker service is stopped or runs without
    /// the source). Item 546: so too AMD's GPU library while the agent reads (ADLX refused, turned off or failing to
    /// open declares no series alike) and PresentMon without any series in the store (its capture never started:
    /// the FrameTiming feature not installed, the launcher's refusal or a start that failed leave no series alike).
    NotStored,
    /// Item 116 (BC-3419): the source has series, and none of their samples that the classifier used over the
    /// [`crate::mapper::SOURCE_WINDOW_US`] up to the second had a usable value. The flags those samples carried:
    /// SOURCE_ERROR (the source reported an error, or was absent: a component not installed, a source turned off, a
    /// broker or agent not running), STALE (no fresh reading came), IMPLAUSIBLE (the reading was outside the metric's
    /// physical range).
    NoReading(SampleFlags),
}

/// CPU signals (§3, §5.1).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CpuSignals {
    /// `u`: mean `% Processor Time` over unparked logical processors, 0-1.
    pub busy: Option<f64>,
    /// `u_core`: mean over unparked physical cores of the busier SMT sibling, 0-1.
    pub busy_core: Option<f64>,
    /// Ready threads (all processors) from the class 5 snapshot; `q` = this / unparked processors.
    pub ready_threads: Option<f64>,
    /// Number of unparked logical processors.
    pub unparked: Option<u32>,
    /// Highest busy fraction among parked logical processors (0 when none is parked).
    pub parked_max_busy: Option<f64>,
    /// Busy fraction of the busiest single logical processor.
    pub max_lp_busy: Option<f64>,
    /// Mean busy per CCD, indexed like [`crate::Inventory::ccds`]; empty when unknown.
    pub ccd_busy: Vec<f64>,
    /// Per CCD, indexed like [`crate::Inventory::ccds`]: every logical processor of the CCD is parked (CPU sets);
    /// empty when unknown (X3D-PLACEMENT: the V-Cache driver parks the other CCD while a game runs).
    pub ccd_parked: Vec<bool>,
    /// PDH `Actual Frequency`, MHz. Its reference for `clock_deficit` is the classifier's own episode clock
    /// (`tags::EpisodeClock`, COOLING-REF, DEC-152).
    pub freq_mhz: Option<f64>,
    /// The CPU_ALL run's reference clock stored with this second's label (`label.clock.reference`), MHz. Set only
    /// by the offline recompute from the stored labels: the tag rules take it for the run already under way when
    /// the recomputed range starts, whose first seconds lie before it (N3C-F01). `None`: no such series for this
    /// second (labels of older builds), the replay rebuilds the reference; `Some(None)`: the series exists and the
    /// online classifier had no reference for this second, so the replay has none either (N3K-F01). The online
    /// classifier computes its own (`tags::EpisodeClock`).
    pub stored_reference_mhz: Option<Option<f64>>,
    /// Public Ryzen Master SDK values (broker helper), when available.
    pub sdk: Option<SdkSignals>,
    /// Windows energy meter package power (RAPL via amdppm), W. Not the PPT value.
    pub package_power_w: Option<f64>,
    /// `% DPC Time` and `% Interrupt Time`, 0-1 (Explain only).
    pub dpc_time: Option<f64>,
    pub interrupt_time: Option<f64>,
    /// WHEA-Logger events in this second (Explain only).
    pub whea_events: Option<u32>,
    /// Per core group, indexed like [`crate::Inventory::ccds`]: the share of its logical processors that are
    /// unparked, 0-1 (CPU sets); empty when unknown (cpu-support.md §6.1, `ecore_misplaced`).
    pub ccd_unparked: Vec<f64>,
    /// Intel values read through the broker's IntelMSR reads (cpu-support.md §4.3), when available.
    pub msr: Option<MsrSignals>,
    /// #184, #193: each processor package's own readings, in package order, on a machine with several packages
    /// (empty with one). The tag rules then judge each package against its own limits ([`PackageSignals`]); the
    /// fields above hold the clock package's values ([`busiest_clock`]), the OR of the throttle bits and the highest
    /// DPC and interrupt time.
    pub packages: Vec<PackageSignals>,
}

/// One processor package's readings (#193), each finite or `None`; limits are read with the classifier's own
/// plausibility rules ([`temperature_limit_c`], a power limit finite and above 0) by the tag rules.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PackageSignals {
    /// The package number (`cpu/pkgP`).
    pub package: u16,
    /// The package's `cpu.busy`, 0-1.
    pub busy: Option<f64>,
    /// `cpu.freq.actual`, MHz.
    pub freq_mhz: Option<f64>,
    /// `cpu.power.package`, W.
    pub power_w: Option<f64>,
    /// `cpu.ppt` and `cpu.ppt.limit`, W.
    pub ppt_w: Option<f64>,
    pub ppt_limit_w: Option<f64>,
    /// `cpu.tctl` and `cpu.htc.limit`, °C.
    pub tctl_c: Option<f64>,
    pub chtc_limit_c: Option<f64>,
    /// Intel `cpu.temp.package` and `cpu.temp.limit`, °C.
    pub temp_c: Option<f64>,
    pub temp_limit_c: Option<f64>,
    /// `cpu.throttle` as throttle bits ([`throttle_bits`]).
    pub throttle: Option<u32>,
    /// `cpu.pl1.limit`, `cpu.pl2.limit` (W) and `cpu.pl1.time` (s).
    pub pl1_w: Option<f64>,
    pub pl2_w: Option<f64>,
    pub pl1_time_s: Option<f64>,
}

/// #193: the index of the clock package among `(load, clock MHz)` readings of each package, in package order: of the
/// packages with a clock reading ([`clock_mhz`]), the busiest (a package without a finite load counts as the least
/// busy), the lower package on a tie; `None` without a clock reading. The classifier's package clock and the cross
/// scan's (`workload_cmd::ClockSeries`) both come from it, so a nearly idle package does not set the clock of an
/// all-core run.
pub fn busiest_clock(readings: &[(Option<f64>, Option<f64>)]) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, (load, clock)) in readings.iter().enumerate() {
        if clock_mhz(*clock).is_none() {
            continue;
        }
        let load = finite(*load).unwrap_or(f64::NEG_INFINITY);
        if best.is_none_or(|(_, b)| load > b) {
            best = Some((i, load));
        }
    }
    best.map(|(i, _)| i)
}

/// Intel package values from the broker's IntelMSR reads (cpu-support.md §4.3, series of the `pawnio` source).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MsrSignals {
    /// `cpu.temp.package`, °C.
    pub package_temp_c: Option<f64>,
    /// `cpu.temp.limit`: TjMax minus the TCC offset, °C.
    pub temp_limit_c: Option<f64>,
    /// `cpu.throttle`: Perfy's throttle bits, validated by [`throttle_bits`].
    pub throttle: Option<u32>,
    /// `cpu.pl1.limit` and `cpu.pl2.limit` (W, when enabled) and `cpu.pl1.time` (Tau, s).
    pub pl1_w: Option<f64>,
    pub pl2_w: Option<f64>,
    pub pl1_time_s: Option<f64>,
}

/// 2^24: the wire carries the throttle mask as an exact integer below it (cpu-support.md §4.3).
const THROTTLE_LIMIT: f64 = 16_777_216.0;

/// A stored `cpu.throttle` value as Perfy's throttle bits (review N3B-F09): only a finite whole number in 0 to
/// 2^24 − 1 is a mask, and bits beyond the reasons defined so far (`perfy_model::board::intel_msr::throttle::ALL`)
/// are dropped. Any other value (fraction, negative, NaN, 2^24 or more) is no reading.
pub fn throttle_bits(v: f64) -> Option<u32> {
    let whole = (0.0..THROTTLE_LIMIT).contains(&v) && v.fract() == 0.0;
    if !whole {
        return None;
    }
    // Whole and within 0..2^24: the conversion is exact.
    let bits = v as u32;
    Some(bits & perfy_model::board::intel_msr::throttle::ALL)
}

/// Ryzen Master SDK `GetCPUParameters` values.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SdkSignals {
    pub ppt_w: Option<f64>,
    pub ppt_limit_w: Option<f64>,
    pub tdc_a: Option<f64>,
    pub tdc_limit_a: Option<f64>,
    pub edc_a: Option<f64>,
    pub edc_limit_a: Option<f64>,
    /// Tctl, °C.
    pub tctl_c: Option<f64>,
    /// cHTC limit, °C. When it is absent or implausible, the classifier takes the model's TjMax of the inventory
    /// (`tags::amd_limit`), and no limit without either.
    pub chtc_limit_c: Option<f64>,
}

/// Memory and commit signals (§5.2).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MemSignals {
    /// `a`: available / visible RAM, 0-1.
    pub available: Option<f64>,
    /// `c`: commit / commit limit, 0-1.
    pub commit: Option<f64>,
    /// Committed bytes and the commit limit, bytes.
    pub commit_bytes: Option<u64>,
    pub commit_limit_bytes: Option<u64>,
    /// `h`: hard page-ins, pages/s.
    pub pages_input_per_s: Option<f64>,
    /// Standby list / visible RAM, 0-1.
    pub standby: Option<f64>,
    /// Growth of the Memory Compression working set, bytes/s (negative when it shrinks).
    pub compression_growth_bytes_per_s: Option<f64>,
    /// GPU Process Memory `Total Committed`, summed over processes, bytes.
    pub gpu_committed_bytes: Option<u64>,
    /// Commit charged to `vmmem` / `VmmemWSL`, bytes.
    pub vm_commit_bytes: Option<u64>,
    /// Working set of the WSL/Hyper-V VM and its `.wslconfig` cap, bytes.
    pub vm_working_set_bytes: Option<u64>,
    pub vm_cap_bytes: Option<u64>,
}

/// Per-adapter GPU signals (§5.3), engine utilisation 0-1 per class (PDH `GPU Engine`, each class its busiest
/// engine).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GpuSignals {
    /// Index into [`crate::Inventory::gpus`].
    pub adapter: usize,
    pub util_3d: Option<f64>,
    pub util_compute: Option<f64>,
    pub util_copy: Option<f64>,
    /// Video Codec, Encode and Decode engines.
    pub util_video_codec: Option<f64>,
    /// Every other engine (on this desktop's card `Security 1`, `Timer 0` and `Video JPEG 0`).
    pub util_other: Option<f64>,
    /// Overall utilisation, the highest reading of the second among the sources of `gpu.util`, 0-1: PDH's busiest
    /// engine of any class (the Task Manager rule, video codec and copy engines included) and the vendor library's
    /// reading ([`GpuSignals::util_vendor`]). How active the adapter is ([`GpuSignals::busy`]); the load `g` takes it
    /// only in a second without any engine class reading ([`GpuSignals::load`]).
    pub util: Option<f64>,
    /// The vendor library's overall utilisation, 0-1: `gpu.util` of the agent's `adlx` (`GPUUsage`) or `nvml`
    /// (`utilization.gpu`) source, the higher when both ([`crate::mapper::VENDOR_UTIL_SOURCES`]). It counts the
    /// graphics and compute work and leaves the video codec and copy engines out: ADLX read 0.04 to 0.08 on the
    /// RX 9070 XT of this desktop while PDH's Video Codec engine read 0.85 to 0.91 for a hardware HEVC encode and 3D
    /// 0.013 (2026-11-22), and NVIDIA defines NVML's value as the share of time with a kernel running, the encoder and
    /// decoder having their own counters. It is the only reading of a load that no PDH engine sees (#83: ADLX read
    /// 0.97 under a Vulkan compute LLM while PDH's busiest engine read 0.008, as recorded with that fix), so it
    /// counts in `g`.
    pub util_vendor: Option<f64>,
    /// Local (dedicated) memory in use on the adapter, bytes.
    pub local_bytes: Option<u64>,
    /// D3DKMT `TotalBytesEvicted` of the adapter (cumulative), bytes.
    pub evicted_bytes_total: Option<u64>,
    /// ADLX board power, W.
    pub board_power_w: Option<f64>,
    /// Board power limit in effect, W (`gpu.power.limit`: the agent's ADLX manual power tuning read, #79). The
    /// classifier takes it before the inventory's prior ([`crate::score::gpu_power_cap_w`]).
    pub power_cap_w: Option<f64>,
    /// Hotspot temperature and its limit, °C (`gpu.temp.hotspot.limit`: the ADLX hotspot range maximum, #79).
    pub hotspot_c: Option<f64>,
    pub hotspot_limit_c: Option<f64>,
    /// ADL PMLog `INFO_ACTIVITY_MEM`, 0-1.
    pub mem_activity: Option<f64>,
    /// The driver's throttle status, when available (refines the `power` and `thermal` tags): NVIDIA's clock-event
    /// reasons (item 411, G-04: SW Power Cap; SW or HW Thermal Slowdown, `mapper::NVML_POWER_CAP`). No AMD source
    /// feeds it.
    pub power_throttle: Option<bool>,
    pub thermal_throttle: Option<bool>,
    /// Item 411 (G-05): NVIDIA's HW Thermal Slowdown reason (`mapper::NVML_HW_THERMAL`): the hardware cut the clocks by
    /// half or more because the GPU was too hot.
    pub hw_thermal_slowdown: Option<bool>,
    /// Item 411 (G-05): the edge temperature (D3DKMT, ADLX) or the die temperature (NVML), °C; the card's fan speed
    /// (ADLX, rpm) and duty (ADLX, or NVML's intended speed, a ratio that may exceed 1).
    pub edge_c: Option<f64>,
    pub fan_rpm: Option<f64>,
    pub fan_duty: Option<f64>,
    /// Item 411 (G-12): the current PCIe link generation and width (NVML) and the highest this card and the system
    /// allow (NVML `MaxPcieLinkGeneration`, `MaxPcieLinkWidth`).
    pub pcie_gen: Option<f64>,
    pub pcie_width: Option<f64>,
    pub pcie_gen_max: Option<f64>,
    pub pcie_width_max: Option<f64>,
}

impl GpuSignals {
    /// How active the adapter is, for the idle gate (§8 a): the highest of the overall utilisation (every source,
    /// so every engine, the video codec and copy engines included) and the 3D and Compute readings that are present;
    /// `None` when none is (never zero load). A hardware encode or decode alone keeps the second ACTIVE, so that the
    /// workload rules see it (RENDER's hardware-encode route, MEDIA). #83: the engine counters alone called a
    /// GPU-only LLM idle (Vulkan compute is on neither PDH engine), which also thinned its process rows, so no rule
    /// downstream could see it.
    pub fn busy(&self) -> Option<f64> {
        highest([self.util, self.util_3d, self.util_compute])
    }

    /// `g`: how much graphics and compute work loads the adapter (§5.3), for the GPU score and MEM_BW rule (i). In a
    /// second with an engine class reading (any of the five), the highest of the 3D, Compute and Other engines and
    /// the vendor library's overall reading ([`GpuSignals::util_vendor`]): the video codec and copy engines are
    /// left out, and so is PDH's overall reading, their maximum with the others (REL-F05: a saturated encoder read as
    /// a GPU limit). Without any class reading (an older row, an adapter only the vendor library reads), the overall
    /// reading of every source. `None` when nothing is present (never zero load).
    pub fn load(&self) -> Option<f64> {
        if self.has_engine_classes() {
            highest([
                self.util_3d,
                self.util_compute,
                self.util_other,
                self.util_vendor,
            ])
        } else {
            highest([self.util, self.util_vendor])
        }
    }

    /// Whether the second has a reading of any engine class (3D, Compute, Copy, Video Codec, Other): PDH reads them
    /// with its overall value, so with them that value is the classes' maximum and adds nothing but the video codec
    /// and copy engines.
    pub fn has_engine_classes(&self) -> bool {
        [
            self.util_3d,
            self.util_compute,
            self.util_copy,
            self.util_video_codec,
            self.util_other,
        ]
        .into_iter()
        .any(|c| ratio(c).is_some())
    }
}

/// The highest of the readings that are present (each through [`ratio`]); `None` when none is.
fn highest<const N: usize>(readings: [Option<f64>; N]) -> Option<f64> {
    readings.into_iter().filter_map(ratio).reduce(f64::max)
}

/// PresentMon per-second medians of the presenting process (§7.2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameSignals {
    pub process: ProcessKey,
    /// Presents per second.
    pub fps: Option<f64>,
    /// F: median frame time, ms.
    pub frame_ms: Option<f64>,
    /// 99th percentile frame time, ms (stutter: p99 / p50).
    pub frame_p99_ms: Option<f64>,
    /// Median CPU busy, GPU busy and CPU wait per frame, ms.
    pub cpu_busy_ms: Option<f64>,
    pub gpu_busy_ms: Option<f64>,
    pub cpu_wait_ms: Option<f64>,
    /// PresentMon sync interval (0 = presents without vsync), when the capture reports it *(unverified, M8)*.
    pub sync_interval: Option<u32>,
    /// PresentMon presentation mode code of the second (`frame.present_mode`, metrics.md: 1-5 flip or full
    /// screen, 0 other, 6-7 composed copy).
    pub present_mode: Option<u8>,
    /// Frames of the second never displayed (`frame.dropped`; the spin-waiting limiter rule, DEC-150).
    pub dropped: Option<f64>,
}

/// Per physical disk signals (§5.5).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DiskSignals {
    /// Index into [`crate::Inventory::disks`].
    pub disk: usize,
    /// `b`: busy fraction (`% Disk Time` style, 0-1).
    pub busy: Option<f64>,
    /// `L`: mean transfer latency, ms.
    pub latency_ms: Option<f64>,
    /// `Q`: mean queue length.
    pub queue: Option<f64>,
    pub read_bytes_per_s: Option<f64>,
    pub write_bytes_per_s: Option<f64>,
    /// Mean bytes per transfer (selects `Lc` for HDDs).
    pub avg_transfer_bytes: Option<f64>,
    pub read_latency_ms: Option<f64>,
    pub write_latency_ms: Option<f64>,
    /// NVMe SMART log 0x02: thermal-management transition counts plus times (cumulative).
    pub nvme_thermal_events: Option<u64>,
    /// NVMe composite temperature and warning threshold (WCTEMP), °C.
    pub composite_c: Option<f64>,
    pub wctemp_c: Option<f64>,
}

/// Per network interface signals (§5.6).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NetSignals {
    /// Index into [`crate::Inventory::nets`].
    pub interface: usize,
    pub rx_bytes_per_s: Option<f64>,
    pub tx_bytes_per_s: Option<f64>,
    /// Current PHY rate, bit/s.
    pub phy_bps: Option<f64>,
    /// Wi-Fi RSSI, dBm.
    pub rssi_dbm: Option<f64>,
    /// TCP segments sent and retransmitted per second.
    pub segments_sent_per_s: Option<f64>,
    pub segments_retransmitted_per_s: Option<f64>,
    /// Packet errors and discards per second (Explain only).
    pub errors_per_s: Option<f64>,
}

/// User-session facts from the agent (§3).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SessionSignals {
    /// Foreground process (image name only is ever collected).
    pub foreground: Option<ProcessKey>,
    pub game_mode: Option<bool>,
    /// User input within the last 60 s (the derived flag only).
    pub interactive: Option<bool>,
    /// The refresh rate, Hz, Windows ran the display that shows the foreground window at in this second
    /// (`session.display.refresh`, item 406: the active mode, not the monitor's EDID timing); `None` when the series has
    /// no fresh plausible value (no agent, a failed read, a report older than 15 s, seconds stored before item 406).
    /// The CAPPED tests read it before the inventory's preferred mode (RD-08, item 408:
    /// [`crate::inventory::Inventory::display_of`]).
    pub refresh_hz: Option<f64>,
    /// The display that shows the foreground window in this second, as its index in the inventory's display list
    /// (`session.display.index`, item 466: 0 is `display.0`); `None` when the series has no fresh valid value (no agent,
    /// a failed read, a virtual or cloned display, a report older than 15 s, seconds stored before item 466). Item 482:
    /// [`crate::inventory::Inventory::display_of`] reads that display's facts, `display.0`'s without it.
    pub display: Option<u8>,
}

/// One process of the class 5 snapshot for this second.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProcessSample {
    pub key: ProcessKey,
    pub parent: Option<ProcessKey>,
    /// Image name (for example `cl.exe`); already sanitized by the collector.
    pub image: String,
    /// CPU time used in this second, in CPUs (2.5 = two and a half logical processors busy).
    pub cpu: f64,
    /// Threads at ≥ 0.9 of a CPU.
    pub saturated_threads: u32,
    /// The busiest thread of the process.
    pub top_thread: Option<ThreadSample>,
    pub private_bytes: u64,
    /// Read plus write bytes per second.
    pub io_bytes_per_s: f64,
    /// Per-adapter GPU use of this process.
    pub gpu: Vec<ProcessGpu>,
    /// GPU memory of this process per adapter, from the stored `gpu.proc.*` series (AI.1): the process is one
    /// of the two holding the most GPU memory on that adapter. [`ProcessSample::gpu_on`] gives it.
    pub gpu_memory: Vec<ProcessGpuMemory>,
    /// Label set by `perfy run --label` for this process tree.
    pub label: Option<Workload>,
}

/// The processes left out of [`SecondInput::processes`], summed.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct OtherProcesses {
    pub processes: u32,
    /// CPU time used in this second, in CPUs.
    pub cpu: f64,
    pub private_bytes: u64,
    /// Read plus write bytes per second.
    pub io_bytes_per_s: f64,
}

/// A thread and its CPU fraction (0-1 of one logical processor).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ThreadSample {
    pub tid: u32,
    pub busy: f64,
}

/// Adapter index of per-process GPU use that is not per adapter. The stored per-process engine use (M8.13,
/// storage.md §5) is the process's busiest engine of each class over the hardware adapters, so it stands for
/// the process's use on whichever adapter a rule asks about ([`ProcessSample::gpu_on`]).
pub const ANY_ADAPTER: usize = usize::MAX;

/// GPU use of one process on one adapter, or on [`ANY_ADAPTER`] (PDH `GPU Engine` and `GPU Process Memory`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ProcessGpu {
    pub adapter: usize,
    pub util_3d: f64,
    pub util_compute: f64,
    pub util_video_codec: f64,
    pub local_bytes: u64,
    pub nonlocal_bytes: u64,
}

/// GPU memory of one process on one adapter (PDH `GPU Process Memory` `Local Usage` and `Non Local Usage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcessGpuMemory {
    pub adapter: usize,
    /// Resident in the adapter's local memory (VRAM on a discrete GPU), bytes.
    pub local_bytes: u64,
    /// Resident in system memory reached through the GPU, bytes.
    pub nonlocal_bytes: u64,
}

/// Data sources named in Explain's missing-source list: each source of a series the classifier reads
/// (`crate::mapper`, item 116), named as the window's About, Sources table names its row ([`Source::name`], item 546).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    /// PDH's GPU engine and memory counters (source `pdh`, provider `gpu`).
    PdhGpu,
    /// PDH's disk counters (source `pdh`, provider `disk`): a provider of their own, which fails apart from the GPU
    /// counters (116-robustness-3).
    PdhDisk,
    ProcessSnapshot,
    RyzenMasterSdk,
    EnergyMeter,
    Agent,
    D3dkmt,
    Adlx,
    PresentMon,
    NvmeSmart,
    Network,
    /// The broker's IntelMSR reads through PawnIO (cpu-support.md §4.2): Intel's temperatures and power limits.
    IntelMsr,
    /// PDH's processor counters (source `pdh-cpu`).
    PdhCpu,
    /// PDH's memory counters (source `pdh-mem`).
    PdhMemory,
    /// The broker's AMD SMN reads through PawnIO (`AMDFamily17`): the Tctl.
    AmdSmn,
    /// AMD's ADL PMLog through the agent: the GPU memory controller activity.
    Adl,
    /// NVIDIA's NVML through the agent.
    Nvml,
    /// The SATA drives' health log (SMART, device statistics).
    AtaSmart,
    /// The WLAN API's Wi-Fi signal strength (source `wlan`).
    Wlan,
}

impl Source {
    /// Every source, in declaration order (`every_source_the_mapper_names_is_listed`).
    pub const ALL: [Source; 19] = [
        Source::PdhGpu,
        Source::PdhDisk,
        Source::ProcessSnapshot,
        Source::RyzenMasterSdk,
        Source::EnergyMeter,
        Source::Agent,
        Source::D3dkmt,
        Source::Adlx,
        Source::PresentMon,
        Source::NvmeSmart,
        Source::Network,
        Source::IntelMsr,
        Source::PdhCpu,
        Source::PdhMemory,
        Source::AmdSmn,
        Source::Adl,
        Source::Nvml,
        Source::AtaSmart,
        Source::Wlan,
    ];

    /// The catalogue source its series are stored under, which is the id of its row in the window's About, Sources
    /// table (`perfy_model::source_names`): `pdh` for PDH's GPU and disk counters, `pawnio` for the IntelMSR and SMN
    /// reads, the source's own name otherwise (`crate::mapper::source_of`, item 546).
    pub const fn id(self) -> &'static str {
        match self {
            Source::PdhGpu | Source::PdhDisk => "pdh",
            Source::ProcessSnapshot => "nt-proc",
            Source::RyzenMasterSdk => "rmsdk",
            Source::EnergyMeter => "emi",
            Source::Agent => "agent",
            Source::D3dkmt => "d3dkmt",
            Source::Adlx => "adlx",
            Source::PresentMon => "presentmon",
            Source::NvmeSmart => "nvme",
            Source::Network => "iphlp",
            Source::IntelMsr | Source::AmdSmn => "pawnio",
            Source::PdhCpu => "pdh-cpu",
            Source::PdhMemory => "pdh-mem",
            Source::Adl => "adl",
            Source::Nvml => "nvml",
            Source::AtaSmart => "ata",
            Source::Wlan => "wlan",
        }
    }

    /// The part of its About, Sources row that the source is, for a row that holds two of Explain's sources (one source
    /// id that two providers write, which fail apart: 116-robustness-3): PDH's GPU or disk counters, PawnIO's IntelMSR
    /// or SMN reads; `None` for a source that has its row alone. A part is named by what it reads, in the window's
    /// words, never by the registers it reads them from (546-tests-4: "AMD SMN reads" and "Intel MSR reads" named
    /// nothing the window shows): the AMD part is the Tctl, which the window calls "CPU temperature (Tctl)"; the Intel
    /// part is what Components says the IntelMSR readings are ("Temperatures, throttle reasons and power limits").
    pub const fn part(self) -> Option<&'static str> {
        match self {
            Source::PdhGpu => Some("GPU counters"),
            Source::PdhDisk => Some("disk counters"),
            Source::IntelMsr => Some("Intel CPU temperatures, throttle reasons and power limits"),
            Source::AmdSmn => Some("CPU temperature (Tctl)"),
            _ => None,
        }
    }

    /// The name Explain gives the source: the name of its row in About, Sources, where a missing-source line sends
    /// the reader ("Network adapters"), from the one table of source names that the window reads too
    /// (`perfy_model::source_names`), followed by its part for a row that holds two sources ("Board sensors
    /// (PawnIO), CPU temperature (Tctl)"). Item 546 (BC-3459): Explain kept names of its own ("IP Helper", "PDH GPU
    /// counters"), and 18 of its 19 named no row of About, Sources.
    pub fn name(self) -> String {
        let row = perfy_model::source_names::display_name(self.id());
        match self.part() {
            Some(part) => format!("{row}, {part}"),
            None => row,
        }
    }
}

/// `Some(x)` only for finite values: NaN and infinities count as missing.
pub fn finite(x: Option<f64>) -> Option<f64> {
    x.filter(|v| v.is_finite())
}

/// A finite ratio clamped to 0-1 (PDH busy counters can exceed 100 % slightly).
pub fn ratio(x: Option<f64>) -> Option<f64> {
    finite(x).map(|v| v.clamp(0.0, 1.0))
}

/// The plausible range of a device temperature limit, °C: the SDK's cHTC limit, Intel's TjMax minus the TCC
/// offset, the CPU facts table's TjMax (desktop processors have 89-105 °C), a GPU hotspot limit, an NVMe WCTEMP
/// [P]. A value outside it (0 °C or a placeholder) is no limit, so a rule falls back to the next source (N3C-F04).
pub const TEMPERATURE_LIMIT_C: std::ops::RangeInclusive<f64> = 50.0..=150.0;

/// A temperature limit within [`TEMPERATURE_LIMIT_C`], else `None` (N3C-F04). Every reader of a temperature limit
/// takes it through this (the tag rules, the cool-start read).
pub fn temperature_limit_c(x: Option<f64>) -> Option<f64> {
    finite(x).filter(|l| TEMPERATURE_LIMIT_C.contains(l))
}

/// The highest plausible package clock, MHz (the cross scan's bound since COOLING-REF).
pub const CLOCK_MAX_MHZ: f64 = 20_000.0;

/// A clock reading above 0 and at most [`CLOCK_MAX_MHZ`], else `None` (N3C-F05). Every reader of the package actual
/// frequency or of a reference clock takes it through this (the tag rules, the episode clock, the stored reference,
/// the cross scan and the cool-start read), so a 0 MHz glitch second is no reading everywhere.
pub fn clock_mhz(x: Option<f64>) -> Option<f64> {
    finite(x).filter(|f| *f > 0.0 && *f <= CLOCK_MAX_MHZ)
}

impl SecondInput {
    /// An input with every signal missing, at tick `t`.
    pub fn empty(t: Timestamp) -> SecondInput {
        SecondInput {
            t,
            cpu: CpuSignals::default(),
            mem: MemSignals::default(),
            gpus: Vec::new(),
            frames: None,
            disks: Vec::new(),
            nets: Vec::new(),
            session: SessionSignals::default(),
            processes: None,
            other: None,
            processes_thinned: false,
            unavailable: Vec::new(),
        }
    }

    pub fn process(&self, key: ProcessKey) -> Option<&ProcessSample> {
        self.processes.as_ref()?.iter().find(|p| p.key == key)
    }

    /// CPUs used by the processes outside [`SecondInput::processes`] (0 when they are all listed).
    pub fn other_cpu(&self) -> f64 {
        self.other
            .map(|o| o.cpu)
            .filter(|c| c.is_finite() && *c > 0.0)
            .unwrap_or(0.0)
    }

    pub fn gpu(&self, adapter: usize) -> Option<&GpuSignals> {
        self.gpus.iter().find(|g| g.adapter == adapter)
    }
}

impl ProcessSample {
    /// Image name in lower case, without a trailing `.exe`.
    pub fn stem(&self) -> String {
        image_stem(&self.image)
    }

    /// GPU use on one adapter (zero when the process does not use it); its memory there comes from
    /// [`ProcessSample::gpu_memory`] when that has the adapter.
    pub fn gpu_on(&self, adapter: usize) -> ProcessGpu {
        let mut g = self
            .gpu
            .iter()
            .copied()
            .find(|g| g.adapter == adapter)
            .or_else(|| self.gpu.iter().copied().find(|g| g.adapter == ANY_ADAPTER))
            .map(|g| ProcessGpu { adapter, ..g })
            .unwrap_or(ProcessGpu {
                adapter,
                ..ProcessGpu::default()
            });
        if let Some(m) = self.gpu_memory.iter().find(|m| m.adapter == adapter) {
            g.local_bytes = m.local_bytes;
            g.nonlocal_bytes = m.nonlocal_bytes;
        }
        g
    }
}

/// Lower-case image name without a trailing `.exe`.
pub fn image_stem(image: &str) -> String {
    let lower = image.to_ascii_lowercase();
    match lower.strip_suffix(".exe") {
        Some(stem) => stem.to_owned(),
        None => lower,
    }
}

#[cfg(test)]
mod throttle_tests {
    use super::*;
    use perfy_model::board::intel_msr::throttle;

    /// N3B-F09: whole values below 2^24 are masks; known bits only.
    #[test]
    fn a_throttle_mask_is_a_whole_number_below_2_pow_24() {
        assert_eq!(throttle_bits(0.0), Some(0));
        assert_eq!(throttle_bits(9.0), Some(throttle::THERMAL | throttle::PL1));
        assert_eq!(throttle_bits(511.0), Some(throttle::ALL));
        assert_eq!(
            throttle_bits(512.0 + 2.0),
            Some(throttle::PROCHOT),
            "unknown bit 9 dropped"
        );
        assert_eq!(throttle_bits(16_777_215.0), Some(throttle::ALL));
        for bad in [
            0.5,
            -1.0,
            -0.0 - 1e-9,
            16_777_216.0,
            1e300,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(throttle_bits(bad), None, "{bad}");
        }
    }

    /// Any f64 decodes without a panic, and a decoded mask holds only known bits.
    #[test]
    fn any_value_decodes_to_known_bits_or_nothing() {
        perfy_testkit::check("throttle-bits-any", 20_000, |rng, _| {
            let v = match rng.below(4) {
                0 => f64::from_bits(rng.next_u64()),
                1 => rng.below(1 << 26) as f64,
                2 => rng.below(1 << 26) as f64 + rng.unit_f64(),
                _ => -(rng.below(1 << 26) as f64),
            };
            match throttle_bits(v) {
                Some(b) if b & !throttle::ALL != 0 => Err(format!("{v}: unknown bits {b:#x}")),
                Some(_) if !(v.fract() == 0.0 && (0.0..THROTTLE_LIMIT).contains(&v)) => {
                    Err(format!("{v} accepted"))
                }
                _ => Ok(()),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// N3C-F04, N3C-F05 (BC-1501): the ranges every reader shares.
    #[test]
    fn temperature_limits_and_clocks_have_a_plausible_range() {
        for (v, want) in [
            (Some(0.0), None),
            (Some(49.9), None),
            (Some(50.0), Some(50.0)),
            (Some(95.0), Some(95.0)),
            (Some(150.0), Some(150.0)),
            (Some(200.0), None),
            (Some(f64::NAN), None),
            (None, None),
        ] {
            assert_eq!(temperature_limit_c(v), want, "{v:?}");
        }
        for (v, want) in [
            (Some(0.0), None),
            (Some(-1.0), None),
            (Some(0.5), Some(0.5)),
            (Some(5400.0), Some(5400.0)),
            (Some(20_000.0), Some(20_000.0)),
            (Some(20_000.5), None),
            (Some(f64::INFINITY), None),
            (None, None),
        ] {
            assert_eq!(clock_mhz(v), want, "{v:?}");
        }
    }

    /// REL-F05: while an engine class reads, `g` leaves the video codec and copy engines and PDH's overall value out
    /// and counts the vendor library's overall reading; without any class reading the overall value is `g`. The
    /// idle gate's activity keeps every engine.
    #[test]
    fn the_gpu_load_leaves_the_codec_and_copy_engines_out() {
        let encode = GpuSignals {
            util_3d: Some(0.03),
            util_compute: Some(0.0),
            util_copy: Some(0.01),
            util_video_codec: Some(0.98),
            util_other: Some(0.0),
            util: Some(0.98),
            util_vendor: Some(0.06),
            ..GpuSignals::default()
        };
        assert_eq!(encode.load(), Some(0.06));
        assert_eq!(encode.busy(), Some(0.98), "the idle gate sees the encoder");
        let copy = GpuSignals {
            util_copy: Some(0.98),
            util_video_codec: Some(0.0),
            util: Some(0.98),
            ..GpuSignals::default()
        };
        assert_eq!(copy.load(), None, "no 3D, Compute, Other or vendor reading");
        let other = GpuSignals {
            util_3d: Some(0.008),
            util_other: Some(0.97),
            util: Some(0.97),
            ..GpuSignals::default()
        };
        assert_eq!(other.load(), Some(0.97));
        let vendor = GpuSignals {
            util_3d: Some(0.008),
            util_compute: Some(0.0),
            util: Some(0.97),
            util_vendor: Some(0.97),
            ..GpuSignals::default()
        };
        assert_eq!(vendor.load(), Some(0.97), "#83");
        let overall = GpuSignals {
            util: Some(0.9),
            ..GpuSignals::default()
        };
        assert_eq!(overall.load(), Some(0.9));
        let nan_class = GpuSignals {
            util_3d: Some(f64::NAN),
            util: Some(0.5),
            ..GpuSignals::default()
        };
        assert_eq!(nan_class.load(), Some(0.5), "a NaN class is no reading");
        assert_eq!(GpuSignals::default().load(), None);
        assert_eq!(GpuSignals::default().busy(), None);
    }

    #[test]
    fn non_finite_values_count_as_missing() {
        assert_eq!(finite(Some(f64::NAN)), None);
        assert_eq!(finite(Some(f64::INFINITY)), None);
        assert_eq!(finite(Some(0.5)), Some(0.5));
        assert_eq!(ratio(Some(1.03)), Some(1.0));
        assert_eq!(ratio(Some(-0.2)), Some(0.0));
    }

    /// #193: on a tie, and among packages without a load reading, the lower package sets the clock.
    #[test]
    fn a_tie_for_the_busiest_clock_takes_the_lower_package() {
        let tie = [(Some(0.5), Some(4000.0)), (Some(0.5), Some(4200.0))];
        assert_eq!(busiest_clock(&tie), Some(0));
        let no_load = [(None, Some(4000.0)), (None, Some(4200.0))];
        assert_eq!(busiest_clock(&no_load), Some(0));
    }

    /// The CPUs of the unlisted processes: a negative or unreadable sum counts as none.
    #[test]
    fn the_cpu_of_unlisted_processes_is_never_negative() {
        let mut i = SecondInput::empty(perfy_model::time::Timestamp::from_secs(1));
        for (cpu, want) in [(0.5, 0.5), (-1.0, 0.0), (f64::INFINITY, 0.0)] {
            i.other = Some(OtherProcesses {
                cpu,
                ..OtherProcesses::default()
            });
            assert_eq!(i.other_cpu(), want, "{cpu}");
        }
    }

    #[test]
    fn image_stems_are_case_insensitive_without_extension() {
        assert_eq!(image_stem("CL.EXE"), "cl");
        assert_eq!(image_stem("OVRServer_x64.exe"), "ovrserver_x64");
        assert_eq!(image_stem("vmmem"), "vmmem");
    }

    #[test]
    fn missing_gpu_use_reads_as_zero_for_that_process() {
        let p = ProcessSample::default();
        assert_eq!(p.gpu_on(1).util_3d, 0.0);
        assert_eq!(p.gpu_on(1).adapter, 1);
    }

    #[test]
    fn use_on_any_adapter_answers_for_every_adapter_after_exact_entries() {
        let p = ProcessSample {
            gpu: vec![
                ProcessGpu {
                    adapter: ANY_ADAPTER,
                    util_3d: 0.6,
                    ..ProcessGpu::default()
                },
                ProcessGpu {
                    adapter: 2,
                    util_3d: 0.1,
                    ..ProcessGpu::default()
                },
            ],
            ..ProcessSample::default()
        };
        assert_eq!((p.gpu_on(0).adapter, p.gpu_on(0).util_3d), (0, 0.6));
        assert_eq!(p.gpu_on(2).util_3d, 0.1, "an exact entry wins");
    }
}
