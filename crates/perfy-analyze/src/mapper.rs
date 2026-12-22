//! Input mapping (docs/design/analytics.md §3.1, M6b): one [`SecondInput`] per second from the stored series of
//! the catalogue (`perfy_model::metrics`) and the stored process rows.
//!
//! The online classifier in the collector and the offline recompute (Explain, `query explain`, a replay) build
//! their input with the same [`Mapper`], from the same data: the online path quantizes live values at the
//! series resolution before mapping them (exactly what the store returns), and process rows are given in their
//! stored form ([`ProcRowIn`]: CPU time in 100 ns, memory in MiB, I/O in KiB). The mapper reads only what the
//! store keeps, so recomputing a stored second gives the label the collector stored (offline = online).
//!
//! - [`READS`] lists every (metric, entity form) the mapper reads; a test checks that each is in the catalogue.
//! - [`Layout`] binds the entities of the series to the classifier's instance indexes (GPUs, disks and
//!   interfaces in entity-key order, logical processors and CCDs in topology order) and builds the
//!   [`Inventory`] from them and the [`MachineFacts`] of the inventory snapshot.
//! - The busiest thread: per-thread values are not stored per process (storage.md §5), so `t` and `k` come from
//!   the system series `cpu.thread.max_busy` and `cpu.thread.saturated` and are attached to the row with the
//!   most CPU time among those using at least `t` CPUs (the owner of a thread at `t` uses at least `t`); when
//!   no row qualifies, or the second has no stored rows (IDLE thinning), to a placeholder process with PID 0,
//!   which is never attributed. The thread ID is not stored: it is 0.
//! - Parents are resolved among the rows of the same second (the parent PID's instance created last at or
//!   before the child), so the trees do not depend on which instances the store knew.
//! - Slow groups (a period longer than 1 s, for example the NVMe health log every 30 s): a sample of tick `T`
//!   and period `P` is used for the seconds in `[T + P, T + 3P)`, the newest first. The delay makes the use
//!   independent of when the slow frame reached the collector, as long as it arrives within one period.
//! - Frame timing (M8): the `frame.*` series of the PresentMon provider give [`FrameSignals`] (times in ms); the
//!   presenting process is `frame.pid`, joined with the second's process rows (the instance of that PID created
//!   last), so the classifier sees the same (PID, CreateTime) key as the workload rules. Without a row for that
//!   PID the key keeps CreateTime 0, which no workload contains (the frames are then unusable, never wrongly
//!   attributed). A sync interval of -1 (PresentMon could not tell) is no signal.
//! - Per-process GPU memory (AI.1): `gpu.proc.{first,second}.{pid,local,non_local}` name the two processes with
//!   the most GPU memory on each adapter; each PID is joined with the second's rows like `frame.pid` (the
//!   instance created last) and becomes that row's [`ProcessSample::gpu_memory`] on the adapter. A PID without
//!   a row gives nothing.
//! - Counters the classifier compares between seconds are accumulated from the stored per-tick deltas:
//!   `gpu.vram.evicted` (evicted bytes) and `disk.throttle.time` (NVMe thermal management, whole seconds).
//! - Agent session (DEC-100 item 5): `session.interactive` gives [`SessionSignals::interactive`].
//!   `session.display.refresh` (item 406) gives [`SessionSignals::refresh_hz`], the refresh rate Windows ran the
//!   display of the foreground window at, when the second has a value inside `perfy_model::metrics::REFRESH_RANGE`
//!   (the collector stores no value once the agent's report is older than 15 s); the CAPPED tests read it before the
//!   EDID preferred mode (RD-08, item 408, classifier version 18). `session.display.index` (item 466) gives
//!   [`SessionSignals::display`], the display of the foreground window as its index in the inventory's display list
//!   ([`display_index`]); the CAPPED tests read that display's preferred mode and VRR flag (`display.<n>.mode`,
//!   `display.<n>.vrr` of the snapshot in effect), `display.0`'s without an index and none for an index the snapshot
//!   does not list (item 482, classifier version 20, [`Inventory::display_of`]).
//!   `session.game_mode` is the user's Game Mode *setting* (DEC-100 item 8), not Game Mode being active, which
//!   is what [`SessionSignals::game_mode`] means: a setting that is off gives `Some(false)` (Game Mode cannot be
//!   active), a setting that is on gives `None` (it may or may not be active), so the setting never makes a
//!   second GAME by itself.
//! - GPU values of the agent (DEC-100 item 5): `gpu.power.board` (ADLX) gives the board power,
//!   `gpu.util.memory` (ADL PMLog, memory controller activity) the memory activity of the `vram_bw` tag, and
//!   `gpu.vram.used` (ADLX) the local memory in use when the adapter has no `gpu.vram.dedicated` value that
//!   second. `gpu.temp.hotspot` (ADLX) was read before. Item 411 (G-04, G-05, G-12): `gpu.clock.reasons` (NVML's
//!   clock-event reasons: SW Power Cap, SW and HW Thermal Slowdown, [`NVML_POWER_CAP`]) gives the driver's throttle
//!   status of the `power` and `thermal` tags, and `gpu.temp` (the edge or die temperature), `gpu.fan.speed`,
//!   `gpu.fan.duty` and NVML's current and maximum PCIe link the cooling and link tags; none of them alone is a
//!   reading of the adapter. The other ADLX values (clocks, memory temperature, voltage) have no classifier signal.
//! - Overall GPU utilisation (#83): `gpu.util` is read from every source that offers it (ADLX, NVML, PDH)
//!   and the highest value of the second is kept ([`GpuSignals::util`]): a source whose counters miss the load
//!   (PDH engines read 0 under Vulkan compute) must not mask a source that sees it. The vendor libraries'
//!   readings ([`VENDOR_UTIL_SOURCES`]) are also kept apart ([`GpuSignals::util_vendor`]): they leave the video
//!   codec and copy engines out, PDH's overall reading (the busiest engine of any class) does not, so only they
//!   count in the load `g` beside the engine classes (REL-F05, [`GpuSignals::load`]). [`GpuSignals::busy`] (the idle
//!   gate) reads the overall value of every source.
//! - Several processor packages (#184, #193, cpu-support.md §1.1): each package-level series is read per package.
//!   With one package the classifier gets its values exactly as before. With several it gets each package's own
//!   readings ([`PackageSignals`]), which the tag rules judge against that package's own limits, and as the single
//!   values the clock package's ([`busiest_clock`]: the busiest package with a clock reading), each value and its
//!   limit from that one package, the OR of the throttle bits and the highest DPC and interrupt time.
//! - Readings written once (item 309, DEC-223): the providers of [`WRITTEN_ONCE`] write each reading of their
//!   source once and leave the series out of the next seconds while the reading is carried (a second without a sample:
//!   left out of the live frame, stored as an invalid sample without a flag). The mapper holds such a series' last
//!   value through those seconds, at most [`CARRY_US`] after it, so a second the source's helper skipped on a busy bus
//!   keeps the value and its limit (the PPT, TDC and EDC tags) and a thermal run, as when the provider wrote the
//!   value again. A sample without a value but with a flag (STALE, SOURCE_ERROR, IMPLAUSIBLE) ends the hold; the
//!   callers leave the seconds without a sample out of the samples they pass ([`Mapper::map`]).
//!
//! Missing inputs follow §3: a signal without a series is `None` (never zero load). [`SecondInput::unavailable`]
//! lists the sources the second lacks (Explain's missing sources). The agent, the CPU's limit sources (the Ryzen Master
//! SDK and the IntelMSR reads; Explain keeps the CPU vendor's, N3C-F10) and AMD's GPU library (ADLX or its ADL) on a PC
//! with an AMD GPU are listed when none of their own series had a sample, with a value or a flag, over the
//! [`SOURCE_WINDOW_US`] up to the second (item 567, BC-3470: a series bound for the recomputed range counted for every
//! second of it; item 547, BC-3465: a series counts for its own source only, never for another source of its metric),
//! with a reason ([`Missing::Unavailable`]), or as
//! [`Missing::NotStored`] when the stored series do not tell why (a limit source beside series of the broker's other
//! sources, AMD's GPU library while the agent reads). PresentMon is listed as [`Missing::NotStored`] only when the
//! store holds none of its series ([`Layout::note_stored_outside`]: its provider writes nothing while it has no frame
//! target). From their samples' flags (item 116, BC-3419), each source of a bound series ([`Source`]) is listed when
//! the samples of it that the classifier used over the [`SOURCE_WINDOW_US`] up to the second had no usable value and at
//! least one flagged SOURCE_ERROR, STALE or IMPLAUSIBLE, with those flags ([`Missing::NoReading`]), except the agent
//! whose samples there carried SOURCE_ERROR alone, the flag its provider writes for no agent in the session, which is
//! listed as [`Missing::Unavailable`] with [`ReasonCode::NoAgentInSession`], in the AMD GPU library's words for the same
//! cause (item 569, BC-3482, `no_reading`): a 1 s sample counts at its second, a slower group's at each second it is
//! used. Such a source was counted present because its series exist: PawnIO turned off wrote SOURCE_ERROR every
//! second, and Explain said "missing sources: none". The online path
//! and the recompute give the flags with the values ([`Mapper::map_flagged`], [`Mapper::slow_flagged`];
//! [`Mapper::note_flagged`] for a second the recompute does not map); a source whose series have no sample at all (left
//! out of the frames: PresentMon without a target, a reading carried) is not named from flags; the sources listed
//! without series (above) are then without series.

use crate::advice::cpus::{self, CpuVendor};
use crate::inventory::{
    CcdInfo, CpuFacts, DiskClass, DiskInfo, DisplayInfo, GpuInfo, GpuKind, GroupKind, Inventory,
    NetInfo, NetKind,
};
use crate::signals::{
    ANY_ADAPTER, CpuSignals, DiskSignals, FrameSignals, GpuSignals, MemSignals, Missing,
    MsrSignals, NetSignals, OtherProcesses, PackageSignals, ProcessGpu, ProcessGpuMemory,
    ProcessKey, ProcessSample, SdkSignals, SecondInput, SessionSignals, Source, ThreadSample,
    busiest_clock, throttle_bits,
};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesId, SeriesKey};
use perfy_model::inventory::Item;
use perfy_model::metrics::EntityForm;
use perfy_model::process::{ProcessRow, ProcessTick};
use perfy_model::status::ReasonCode;
use perfy_model::time::Timestamp;
use std::collections::{BTreeMap, BTreeSet, HashMap};

const SECOND_US: i64 = 1_000_000;
/// 100 ns units per second (process CPU time).
const HUNDRED_NS_PER_S: f64 = 1e7;
const MIB: u64 = 1 << 20;
const KIB: f64 = 1024.0;
/// Source of the NVMe health log series (`disk_health`): a disk with one is flash storage.
const NVME_SOURCE: &str = "nvme";
/// Source of the Ryzen Master SDK series: its `cpu.tctl` counts over PawnIO's in the same second (FPS-F01).
const RMSDK_SOURCE: &str = "rmsdk";
/// The sources whose providers write each reading once and leave the series out of the seconds that carry it
/// (item 309, DEC-223): the broker's helpers and the agent's GPU sources. Their 1 s series are held by the mapper
/// ([`CARRY_US`]).
pub const WRITTEN_ONCE: [&str; 5] = ["rmsdk", "pawnio", "adlx", "adl", "nvml"];
/// The sources whose `gpu.util` is the vendor library's reading ([`GpuSignals::util_vendor`], REL-F05): ADLX
/// `GPUUsage` and NVML `utilization.gpu`, which count the graphics and compute work without the video codec and copy
/// engines. Any other source of `gpu.util` (PDH: the busiest engine of any class) counts in the overall value only.
pub const VENDOR_UTIL_SOURCES: [&str; 2] = ["adlx", "nvml"];
/// How long after its second the mapper holds the last value of a series of [`WRITTEN_ONCE`] through the seconds
/// that have no sample of it: two periods of 1 s and the providers' slack of 0.8 s, the longest such a provider
/// leaves a 1 s series out (PawnIO's measurement carried over one cycle skipped on a busy bus; a reading of any of
/// them is carried at most one period and the slack). Two seconds at most are held.
pub const CARRY_US: i64 = 2_800_000;
/// The span up to a second over which a source of a bound series must give a usable value not to be named missing for
/// that second (item 116, BC-3419; [`SecondInput::unavailable`]): the 300 s that Explain recomputes before the second
/// it explains (`perfy-collector` `recompute::WARM_UP_SECONDS`). A 1 s sample counts at its second, and a slower
/// group's sample at each second the classifier uses it (`[tick + period, tick + 3·period)`, which can be longer than
/// the window: SATA SMART reads every 600 s), so that a source is named when none of the readings of it that the
/// explanation was computed from had a usable value over that span.
pub const SOURCE_WINDOW_US: i64 = 300 * SECOND_US;
/// The flags of a sample without a usable value that name a fault of its source ([`Missing::NoReading`]), in the order
/// Explain words them. A sample without a value and without any of them (a counter RESET) names none.
pub const SOURCE_FAULTS: [SampleFlags; 3] = [
    SampleFlags::SOURCE_ERROR,
    SampleFlags::STALE,
    SampleFlags::IMPLAUSIBLE,
];

/// Item 411 (G-04, G-05): the NVML clock-event reasons the GPU tags read, as NVIDIA documents them (NVML API Reference,
/// `nvmlClocksEventReasons`, R550, read 2026-11-23): 0x4 SW Power Cap, "the clocks have been optimized to ensure not to
/// exceed currently set power limits" (the `power` tag); 0x20 SW Thermal Slowdown, the clocks kept so that the GPU and
/// memory stay below their maximum operating temperatures, and 0x40 HW Thermal Slowdown, "reducing the core clocks by a
/// factor of 2 or more", an indicator that the temperature is too high (the `thermal` tag; 0x40 alone the
/// `gpu_hw_thermal` tag). 0x8 HW Slowdown is not read: NVIDIA lists heat, an external power brake, a power draw too
/// high and a performance-state change among its causes, so it names none of them.
pub const NVML_POWER_CAP: u64 = 0x4;
pub const NVML_SW_THERMAL: u64 = 0x20;
pub const NVML_HW_THERMAL: u64 = 0x40;

use EntityForm::{CpuCcd, CpuLogical, CpuPackage, Disk, Gpu, Mem, Net, Sys};

/// Every (metric, entity form) the mapper reads (analytics.md §3.1). Each pair is in the catalogue
/// (`every_metric_the_mapper_reads_is_in_the_catalogue`).
pub const READS: &[(&str, EntityForm)] = &[
    ("cpu.busy", CpuLogical),
    ("cpu.busy", CpuCcd),
    ("cpu.busy", CpuPackage),
    ("cpu.parked", CpuLogical),
    ("cpu.freq.actual", CpuPackage),
    ("cpu.power.package", CpuPackage),
    ("cpu.dpc", CpuPackage),
    ("cpu.interrupt", CpuPackage),
    ("cpu.tctl", CpuPackage),
    ("cpu.ppt", CpuPackage),
    ("cpu.ppt.limit", CpuPackage),
    ("cpu.htc.limit", CpuPackage),
    ("cpu.temp.package", CpuPackage),
    ("cpu.temp.limit", CpuPackage),
    ("cpu.throttle", CpuPackage),
    ("cpu.pl1.limit", CpuPackage),
    ("cpu.pl2.limit", CpuPackage),
    ("cpu.pl1.time", CpuPackage),
    ("cpu.queue.ready", Sys),
    ("cpu.thread.max_busy", Sys),
    ("cpu.thread.saturated", Sys),
    ("mem.total", Mem),
    ("mem.available", Mem),
    ("mem.commit", Mem),
    ("mem.commit.limit", Mem),
    ("mem.standby", Mem),
    ("mem.pages_input", Mem),
    ("mem.compressed", Mem),
    ("gpu.util.3d", Gpu),
    ("gpu.util.compute", Gpu),
    ("gpu.util.copy", Gpu),
    ("gpu.util.video_codec", Gpu),
    ("gpu.util.other", Gpu),
    ("gpu.util", Gpu),
    ("gpu.vram.dedicated", Gpu),
    ("gpu.vram.evicted", Gpu),
    ("gpu.temp.hotspot", Gpu),
    ("gpu.power.board", Gpu),
    ("gpu.util.memory", Gpu),
    ("gpu.vram.used", Gpu),
    ("gpu.proc.first.pid", Gpu),
    ("gpu.proc.first.local", Gpu),
    ("gpu.proc.first.non_local", Gpu),
    ("gpu.proc.second.pid", Gpu),
    ("gpu.proc.second.local", Gpu),
    ("gpu.proc.second.non_local", Gpu),
    ("gpu.power.limit", Gpu),
    ("gpu.temp.hotspot.limit", Gpu),
    ("gpu.clock.reasons", Gpu),
    ("gpu.temp", Gpu),
    ("gpu.fan.speed", Gpu),
    ("gpu.fan.duty", Gpu),
    ("gpu.pcie.gen", Gpu),
    ("gpu.pcie.width", Gpu),
    ("gpu.pcie.gen.max", Gpu),
    ("gpu.pcie.width.max", Gpu),
    ("disk.busy", Disk),
    ("disk.read.bytes", Disk),
    ("disk.write.bytes", Disk),
    ("disk.read.ops", Disk),
    ("disk.write.ops", Disk),
    ("disk.read.latency", Disk),
    ("disk.write.latency", Disk),
    ("disk.queue", Disk),
    ("disk.temp", Disk),
    ("disk.throttle.time", Disk),
    ("net.rx", Net),
    ("net.tx", Net),
    ("net.link.rx", Net),
    ("net.link.tx", Net),
    ("net.wifi.rssi", Net),
    ("net.rx.errors", Net),
    ("net.tx.errors", Net),
    ("net.rx.discards", Net),
    ("net.tx.discards", Net),
    ("frame.time.p50", Sys),
    ("frame.time.p99", Sys),
    ("frame.fps", Sys),
    ("frame.cpu.busy", Sys),
    ("frame.cpu.wait", Sys),
    ("frame.gpu.busy", Sys),
    ("frame.sync_interval", Sys),
    ("frame.present_mode", Sys),
    ("frame.dropped", Sys),
    ("frame.pid", Sys),
    ("session.game_mode", Sys),
    ("session.interactive", Sys),
    ("session.display.refresh", Sys),
    ("session.display.index", Sys),
];

/// The metrics of [`READS`] that only an Intel CPU stores (the broker's IntelMSR reads, cpu-support.md §4.3).
pub const INTEL_READS: [&str; 6] = [
    "cpu.temp.package",
    "cpu.temp.limit",
    "cpu.throttle",
    "cpu.pl1.limit",
    "cpu.pl2.limit",
    "cpu.pl1.time",
];

/// What a series feeds, before the instance index is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    LpBusy,
    LpParked,
    CcdBusy,
    Cpu(CpuField),
    Mem(MemField),
    Gpu(GpuField),
    Disk(DiskField),
    Net(NetField),
    Session(SessionField),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CpuField {
    Freq,
    PackagePower,
    Dpc,
    Interrupt,
    Tctl,
    Ppt,
    PptLimit,
    Ready,
    ThreadMax,
    ThreadSaturated,
    FrameP50,
    FrameP99,
    FrameFps,
    FrameCpuBusy,
    FrameCpuWait,
    FrameGpuBusy,
    FrameSync,
    FrameMode,
    FramePid,
    FrameDropped,
    // Intel IntelMSR reads through the broker (cpu-support.md §4.3).
    PackageTemp,
    TempLimit,
    Throttle,
    Pl1,
    Pl2,
    Pl1Time,
    /// The SDK's cHTC limit (`cpu.htc.limit`).
    HtcLimit,
    /// A package's `cpu.busy` (#193: which package's clock is the package clock).
    PackageBusy,
}
const CPU_FIELDS: usize = 28;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemField {
    Total,
    Available,
    Commit,
    CommitLimit,
    Standby,
    PagesInput,
    Compressed,
}
const MEM_FIELDS: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GpuField {
    Util3d,
    Compute,
    Copy,
    VideoCodec,
    Other,
    Dedicated,
    Evicted,
    Hotspot,
    BoardPower,
    MemActivity,
    VramUsed,
    /// `gpu.util` of every source other than [`VENDOR_UTIL_SOURCES`] (PDH's busiest engine).
    Util,
    /// `gpu.util` of [`VENDOR_UTIL_SOURCES`] (REL-F05).
    UtilVendor,
    // The two processes with the most GPU memory on the adapter (AI.1): PID, local and non-local bytes.
    FirstPid,
    FirstLocal,
    FirstNonLocal,
    SecondPid,
    SecondLocal,
    SecondNonLocal,
    // The limits the agent reads (#79): after the measured fields, so that limits alone are no reading of the
    // adapter (`GPU_ADAPTER_FIELDS`).
    PowerLimit,
    HotspotLimit,
    // Item 411 (G-04, G-05, G-12): the cooling and link readings the GPU tags read; after the limits, so that they
    // alone are no reading of the adapter either.
    /// `gpu.clock.reasons` (NVML clock-event reasons, a bit mask).
    ClockReasons,
    /// `gpu.temp`: the edge temperature (D3DKMT, ADLX) or the die temperature (NVML).
    EdgeTemp,
    /// `gpu.fan.speed` (ADLX, rpm) and `gpu.fan.duty` (ADLX or NVML's intended speed, ratio).
    FanSpeed,
    FanDuty,
    /// `gpu.pcie.gen`, `gpu.pcie.width` (NVML, the current link) and their maxima with this card and system.
    PcieGen,
    PcieWidth,
    PcieGenMax,
    PcieWidthMax,
}
const GPU_FIELDS: usize = GpuField::PcieWidthMax as usize + 1;
/// The adapter's own measured fields, before the per-process ones and the limits.
const GPU_ADAPTER_FIELDS: usize = GpuField::FirstPid as usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionField {
    GameModeSetting,
    Interactive,
    /// `session.display.refresh` (item 406, RD-08).
    DisplayRefresh,
    /// `session.display.index` (item 466, item 482).
    DisplayIndex,
}
const SESSION_FIELDS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiskField {
    Busy,
    ReadBytes,
    WriteBytes,
    ReadOps,
    WriteOps,
    ReadLatency,
    WriteLatency,
    Queue,
    Temp,
    ThrottleTime,
}
const DISK_FIELDS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetField {
    Rx,
    Tx,
    LinkRx,
    LinkTx,
    Rssi,
    RxErrors,
    TxErrors,
    RxDiscards,
    TxDiscards,
}
const NET_FIELDS: usize = 9;

/// The field a (metric, entity form) feeds; `None` for what the mapper does not read. Agrees with [`READS`].
fn field(metric: &str, form: EntityForm) -> Option<Field> {
    use CpuField as C;
    use DiskField as D;
    use GpuField as G;
    use MemField as M;
    use NetField as N;
    use SessionField as S;
    Some(match (metric, form) {
        ("cpu.busy", CpuLogical) => Field::LpBusy,
        ("cpu.busy", CpuCcd) => Field::CcdBusy,
        ("cpu.busy", CpuPackage) => Field::Cpu(C::PackageBusy),
        ("cpu.parked", CpuLogical) => Field::LpParked,
        ("cpu.freq.actual", CpuPackage) => Field::Cpu(C::Freq),
        ("cpu.power.package", CpuPackage) => Field::Cpu(C::PackagePower),
        ("cpu.dpc", CpuPackage) => Field::Cpu(C::Dpc),
        ("cpu.interrupt", CpuPackage) => Field::Cpu(C::Interrupt),
        ("cpu.tctl", CpuPackage) => Field::Cpu(C::Tctl),
        ("cpu.ppt", CpuPackage) => Field::Cpu(C::Ppt),
        ("cpu.ppt.limit", CpuPackage) => Field::Cpu(C::PptLimit),
        ("cpu.htc.limit", CpuPackage) => Field::Cpu(C::HtcLimit),
        ("cpu.temp.package", CpuPackage) => Field::Cpu(C::PackageTemp),
        ("cpu.temp.limit", CpuPackage) => Field::Cpu(C::TempLimit),
        ("cpu.throttle", CpuPackage) => Field::Cpu(C::Throttle),
        ("cpu.pl1.limit", CpuPackage) => Field::Cpu(C::Pl1),
        ("cpu.pl2.limit", CpuPackage) => Field::Cpu(C::Pl2),
        ("cpu.pl1.time", CpuPackage) => Field::Cpu(C::Pl1Time),
        ("cpu.queue.ready", Sys) => Field::Cpu(C::Ready),
        ("cpu.thread.max_busy", Sys) => Field::Cpu(C::ThreadMax),
        ("cpu.thread.saturated", Sys) => Field::Cpu(C::ThreadSaturated),
        ("frame.time.p50", Sys) => Field::Cpu(C::FrameP50),
        ("frame.time.p99", Sys) => Field::Cpu(C::FrameP99),
        ("frame.fps", Sys) => Field::Cpu(C::FrameFps),
        ("frame.cpu.busy", Sys) => Field::Cpu(C::FrameCpuBusy),
        ("frame.cpu.wait", Sys) => Field::Cpu(C::FrameCpuWait),
        ("frame.gpu.busy", Sys) => Field::Cpu(C::FrameGpuBusy),
        ("frame.sync_interval", Sys) => Field::Cpu(C::FrameSync),
        ("frame.present_mode", Sys) => Field::Cpu(C::FrameMode),
        ("frame.dropped", Sys) => Field::Cpu(C::FrameDropped),
        ("frame.pid", Sys) => Field::Cpu(C::FramePid),
        ("mem.total", Mem) => Field::Mem(M::Total),
        ("mem.available", Mem) => Field::Mem(M::Available),
        ("mem.commit", Mem) => Field::Mem(M::Commit),
        ("mem.commit.limit", Mem) => Field::Mem(M::CommitLimit),
        ("mem.standby", Mem) => Field::Mem(M::Standby),
        ("mem.pages_input", Mem) => Field::Mem(M::PagesInput),
        ("mem.compressed", Mem) => Field::Mem(M::Compressed),
        ("gpu.util.3d", Gpu) => Field::Gpu(G::Util3d),
        ("gpu.util.compute", Gpu) => Field::Gpu(G::Compute),
        ("gpu.util.copy", Gpu) => Field::Gpu(G::Copy),
        ("gpu.util.video_codec", Gpu) => Field::Gpu(G::VideoCodec),
        ("gpu.util.other", Gpu) => Field::Gpu(G::Other),
        ("gpu.vram.dedicated", Gpu) => Field::Gpu(G::Dedicated),
        ("gpu.vram.evicted", Gpu) => Field::Gpu(G::Evicted),
        ("gpu.temp.hotspot", Gpu) => Field::Gpu(G::Hotspot),
        ("gpu.power.board", Gpu) => Field::Gpu(G::BoardPower),
        ("gpu.util.memory", Gpu) => Field::Gpu(G::MemActivity),
        ("gpu.vram.used", Gpu) => Field::Gpu(G::VramUsed),
        ("gpu.util", Gpu) => Field::Gpu(G::Util),
        ("gpu.proc.first.pid", Gpu) => Field::Gpu(G::FirstPid),
        ("gpu.proc.first.local", Gpu) => Field::Gpu(G::FirstLocal),
        ("gpu.proc.first.non_local", Gpu) => Field::Gpu(G::FirstNonLocal),
        ("gpu.proc.second.pid", Gpu) => Field::Gpu(G::SecondPid),
        ("gpu.proc.second.local", Gpu) => Field::Gpu(G::SecondLocal),
        ("gpu.proc.second.non_local", Gpu) => Field::Gpu(G::SecondNonLocal),
        ("gpu.power.limit", Gpu) => Field::Gpu(G::PowerLimit),
        ("gpu.temp.hotspot.limit", Gpu) => Field::Gpu(G::HotspotLimit),
        ("gpu.clock.reasons", Gpu) => Field::Gpu(G::ClockReasons),
        ("gpu.temp", Gpu) => Field::Gpu(G::EdgeTemp),
        ("gpu.fan.speed", Gpu) => Field::Gpu(G::FanSpeed),
        ("gpu.fan.duty", Gpu) => Field::Gpu(G::FanDuty),
        ("gpu.pcie.gen", Gpu) => Field::Gpu(G::PcieGen),
        ("gpu.pcie.width", Gpu) => Field::Gpu(G::PcieWidth),
        ("gpu.pcie.gen.max", Gpu) => Field::Gpu(G::PcieGenMax),
        ("gpu.pcie.width.max", Gpu) => Field::Gpu(G::PcieWidthMax),
        ("disk.busy", Disk) => Field::Disk(D::Busy),
        ("disk.read.bytes", Disk) => Field::Disk(D::ReadBytes),
        ("disk.write.bytes", Disk) => Field::Disk(D::WriteBytes),
        ("disk.read.ops", Disk) => Field::Disk(D::ReadOps),
        ("disk.write.ops", Disk) => Field::Disk(D::WriteOps),
        ("disk.read.latency", Disk) => Field::Disk(D::ReadLatency),
        ("disk.write.latency", Disk) => Field::Disk(D::WriteLatency),
        ("disk.queue", Disk) => Field::Disk(D::Queue),
        ("disk.temp", Disk) => Field::Disk(D::Temp),
        ("disk.throttle.time", Disk) => Field::Disk(D::ThrottleTime),
        ("net.rx", Net) => Field::Net(N::Rx),
        ("net.tx", Net) => Field::Net(N::Tx),
        ("net.link.rx", Net) => Field::Net(N::LinkRx),
        ("net.link.tx", Net) => Field::Net(N::LinkTx),
        ("net.wifi.rssi", Net) => Field::Net(N::Rssi),
        ("net.rx.errors", Net) => Field::Net(N::RxErrors),
        ("net.tx.errors", Net) => Field::Net(N::TxErrors),
        ("net.rx.discards", Net) => Field::Net(N::RxDiscards),
        ("net.tx.discards", Net) => Field::Net(N::TxDiscards),
        ("session.game_mode", Sys) => Field::Session(S::GameModeSetting),
        ("session.interactive", Sys) => Field::Session(S::Interactive),
        ("session.display.refresh", Sys) => Field::Session(S::DisplayRefresh),
        ("session.display.index", Sys) => Field::Session(S::DisplayIndex),
        _ => return None,
    })
}

/// Where one series' value goes: the field and the instance index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slot {
    field: Field,
    index: usize,
    /// A present value of this series counts over those of the other sources of a CPU field in the same second,
    /// in any feed order (FPS-F01: the Ryzen Master SDK's `cpu.tctl` over PawnIO's).
    preferred: bool,
    /// The series' source writes each reading once ([`WRITTEN_ONCE`]): its last value is held through the seconds
    /// without a sample ([`CARRY_US`]).
    carried: bool,
    /// The index in [`Layout::sources`] of the data source Explain names for the series ([`source_of`]); `None` for a
    /// source name it does not know.
    source: Option<usize>,
}

/// The data source of a series the mapper reads, from its source name (item 116, BC-3419): the source Explain names
/// when the series' samples give no usable value ([`SecondInput::unavailable`]), whose catalogue id is that name
/// ([`Source::id`], the id of its About, Sources row, item 546). A source name that two providers write is split by
/// field, so that the values of one never hide the other's failure (116-robustness-3): PDH's GPU counters (provider
/// `gpu`) and its disk counters (provider `disk`). PawnIO's Intel package series are its IntelMSR reads, its other
/// series it reads (the AMD Tctl) its SMN reads. `None` for a name the catalogue gives no metric of [`READS`]
/// (`every_source_of_a_read_metric_is_named`, `each_named_source_has_one_provider`).
fn source_of(name: &str, field: Field) -> Option<Source> {
    let msr = matches!(
        field,
        Field::Cpu(
            CpuField::PackageTemp
                | CpuField::TempLimit
                | CpuField::Throttle
                | CpuField::Pl1
                | CpuField::Pl2
                | CpuField::Pl1Time
        )
    );
    Source::ALL.into_iter().find(|s| {
        s.id() == name
            && match s {
                Source::PdhGpu => matches!(field, Field::Gpu(_)),
                Source::PdhDisk => matches!(field, Field::Disk(_)),
                Source::IntelMsr => msr,
                Source::AmdSmn => !msr,
                _ => true,
            }
    })
}

/// Topology numbers of a CPU entity key (`cpu/pkgP[/ccdC[/coreK[/lpN]]]`), canonical decimals only as the keys are
/// written (#193: `+1` or `01` is no number).
fn cpu_numbers(key: &EntityKey) -> Option<Vec<u32>> {
    let mut parts = key.as_str().split('/');
    if parts.next() != Some("cpu") {
        return None;
    }
    let prefixes = ["pkg", "ccd", "core", "lp"];
    parts
        .zip(prefixes)
        .map(|(p, prefix)| canonical(p.strip_prefix(prefix)?)?.parse().ok())
        .collect()
}

/// The entity of a logical processor's core (`cpu/pkgP/ccdC/coreK`).
fn core_of(numbers: &[u32]) -> Option<(u32, u32, u32)> {
    match numbers {
        [p, c, k, _] => Some((*p, *c, *k)),
        _ => None,
    }
}

/// The binding of series to classifier inputs, and of entities to instance indexes.
#[derive(Debug, Clone, Default)]
pub struct Layout {
    slots: HashMap<SeriesId, Slot>,
    /// Logical processors in topology order, with the index of their core.
    lp_core: Vec<usize>,
    /// The position in `ccds` of each logical processor's CCD.
    lp_ccd: Vec<Option<usize>>,
    cores: usize,
    /// CCD entities in topology order (`CpuSignals::ccd_busy`, `Inventory::ccds`).
    pub ccds: Vec<EntityKey>,
    /// The CPU package the CPU labels are stored on (the lowest package number).
    pub package: Option<EntityKey>,
    /// Every CPU package in topology order: the instance index of a package-level series (#184).
    pub packages: Vec<EntityKey>,
    /// GPU, disk and interface entities in key order: the instance indexes of the classifier.
    pub gpus: Vec<EntityKey>,
    pub disks: Vec<EntityKey>,
    pub nets: Vec<EntityKey>,
    /// Disks with a series of the NVMe health log.
    nvme: BTreeSet<usize>,
    /// Interfaces with a Wi-Fi signal series.
    wifi: BTreeSet<usize>,
    /// The sources of the bound series ([`source_of`]), each once, in [`Source`] order: [`Slot::source`] indexes it,
    /// and the mapper keeps what each one's samples gave (item 116, [`Seen`]).
    sources: Vec<Source>,
    /// The sources of the series the mapper reads that are stored outside the range the layout binds
    /// ([`Layout::note_stored_outside`]), at most one entry per [`Source`]: PresentMon's entry of the missing-source
    /// list reads them (item 546).
    stored_outside: BTreeSet<Source>,
}

impl Layout {
    /// Binds the series (id and key) the mapper reads; others are ignored. Each entity gets the index of its
    /// rank among the entities of its kind, so the same series set always gives the same layout.
    pub fn new<'a>(series: impl IntoIterator<Item = (SeriesId, &'a SeriesKey)>) -> Layout {
        let read: Vec<(SeriesId, &SeriesKey, EntityForm, Field)> = series
            .into_iter()
            .filter_map(|(id, key)| {
                let form = EntityForm::of(&key.entity)?;
                Some((id, key, form, field(key.metric.as_str(), form)?))
            })
            .collect();
        let mut lps: BTreeMap<Vec<u32>, EntityKey> = BTreeMap::new();
        let mut ccds: BTreeMap<Vec<u32>, EntityKey> = BTreeMap::new();
        let mut packages: BTreeMap<Vec<u32>, EntityKey> = BTreeMap::new();
        let mut gpus = BTreeSet::new();
        let mut disks = BTreeSet::new();
        let mut nets = BTreeSet::new();
        for (_, key, form, _) in &read {
            let e = key.entity.clone();
            match form {
                CpuLogical => {
                    if let Some(n) = cpu_numbers(&e) {
                        lps.insert(n, e);
                    }
                }
                CpuCcd => {
                    if let Some(n) = cpu_numbers(&e) {
                        ccds.insert(n, e);
                    }
                }
                CpuPackage => {
                    if let Some(n) = cpu_numbers(&e) {
                        packages.insert(n, e);
                    }
                }
                Gpu => {
                    gpus.insert(e);
                }
                Disk => {
                    disks.insert(e);
                }
                Net => {
                    nets.insert(e);
                }
                _ => {}
            }
        }
        let ccd_rank: BTreeMap<&[u32], usize> = ccds
            .keys()
            .enumerate()
            .map(|(i, n)| (n.as_slice(), i))
            .collect();
        let lp_ccd: Vec<Option<usize>> = lps
            .keys()
            .map(|n| n.get(..2).and_then(|pc| ccd_rank.get(pc).copied()))
            .collect();
        let packages: Vec<EntityKey> = packages.into_values().collect();
        let sources: BTreeSet<Source> = read
            .iter()
            .filter_map(|(_, key, _, f)| source_of(key.source.as_str(), *f))
            .collect();
        let mut layout = Layout {
            lp_ccd,
            package: packages.first().cloned(),
            packages,
            ccds: ccds.into_values().collect(),
            gpus: gpus.into_iter().collect(),
            disks: disks.into_iter().collect(),
            nets: nets.into_iter().collect(),
            sources: sources.into_iter().collect(),
            ..Layout::default()
        };
        let mut core_index: BTreeMap<(u32, u32, u32), usize> = BTreeMap::new();
        for n in lps.keys() {
            if let Some(c) = core_of(n) {
                let next = core_index.len();
                core_index.entry(c).or_insert(next);
            }
        }
        layout.cores = core_index.len();
        let lp_index: BTreeMap<&EntityKey, usize> =
            lps.values().enumerate().map(|(i, e)| (e, i)).collect();
        layout.lp_core = lps
            .keys()
            .map(|n| {
                core_of(n)
                    .and_then(|c| core_index.get(&c).copied())
                    .unwrap_or(0)
            })
            .collect();
        let rank = |list: &[EntityKey], e: &EntityKey| list.iter().position(|x| x == e);
        for (id, key, form, f) in read {
            let e = &key.entity;
            let index = match form {
                CpuLogical => lp_index.get(e).copied(),
                CpuCcd => rank(&layout.ccds, e),
                CpuPackage => rank(&layout.packages, e),
                Gpu => rank(&layout.gpus, e),
                Disk => rank(&layout.disks, e),
                Net => rank(&layout.nets, e),
                _ => Some(0),
            };
            let Some(index) = index else { continue };
            // Item 547 (BC-3465): a source is present for the missing-source list from its own series ([`Source`],
            // `Layout::sources`), never from a field that other sources write too. The hotspot temperature, board power
            // and VRAM use counted AMD's GPU library present, and the memory controller load its ADL, whatever their
            // provider: NVIDIA's NVML writes three of them, so an NVIDIA GPU hid an AMD GPU's library without series.
            match f {
                Field::Disk(_) if key.source.as_str() == NVME_SOURCE => {
                    layout.nvme.insert(index);
                }
                Field::Net(NetField::Rssi) => {
                    layout.wifi.insert(index);
                }
                _ => {}
            }
            let preferred = f == Field::Cpu(CpuField::Tctl) && key.source.as_str() == RMSDK_SOURCE;
            let carried = WRITTEN_ONCE.contains(&key.source.as_str());
            let source = source_of(key.source.as_str(), f)
                .and_then(|s| layout.sources.binary_search(&s).ok());
            // REL-F05: the vendor libraries' overall reading has its own field (it counts in `g`, PDH's does not).
            let f = if f == Field::Gpu(GpuField::Util)
                && VENDOR_UTIL_SOURCES.contains(&key.source.as_str())
            {
                Field::Gpu(GpuField::UtilVendor)
            } else {
                f
            };
            layout.slots.insert(
                id,
                Slot {
                    field: f,
                    index,
                    preferred,
                    carried,
                    source,
                },
            );
        }
        layout
    }

    /// Notes the sources of `series`, stored outside the range the layout binds, for PresentMon's entry of the
    /// missing-source list (item 546, BC-3419): PresentMon counts present when any of its series is stored. Its
    /// provider describes them when the capture starts and writes them only while it has a frame target, so a replay
    /// that binds only the series with a sample in or after its range (`perfy-collector`
    /// `recompute::InputStream::open`) left them out from 300 s after the last game on, and Explain named PresentMon on
    /// every such second while the capture ran without a target. With none of its series in the store, its capture
    /// never started. PresentMon only: of the sources listed without series, it is the one whose provider writes
    /// nothing for long spans while it works. Each series counts for its own source ([`source_of`]; item 547, BC-3465),
    /// and a series the mapper does not read for none.
    pub fn note_stored_outside<'a>(&mut self, series: impl IntoIterator<Item = &'a SeriesKey>) {
        for key in series {
            if let Some(source) = EntityForm::of(&key.entity)
                .and_then(|form| field(key.metric.as_str(), form))
                .and_then(|f| source_of(key.source.as_str(), f))
            {
                self.stored_outside.insert(source);
            }
        }
    }

    /// Number of logical processors bound.
    pub fn logical_processors(&self) -> usize {
        self.lp_core.len()
    }

    /// Whether the series feeds the classifier.
    pub fn reads(&self, id: SeriesId) -> bool {
        self.slots.contains_key(&id)
    }

    /// Whether the series' values can change the classifier's labels: every series it reads ([`Layout::reads`]) but
    /// `cpu.dpc` and `cpu.interrupt`, which only Explain's error lines read (`CpuSignals::dpc_time`, `interrupt_time`),
    /// and `session.interactive`, which nothing reads (`SessionSignals::interactive`). Item 528 (BC-3404): a stored
    /// block of such a series that does not decode leaves the labels of its seconds as they are, so a recompute reads
    /// those seconds without it instead of leaving them out.
    pub fn feeds_labels(&self, id: SeriesId) -> bool {
        self.slots.get(&id).is_some_and(|s| {
            !matches!(
                s.field,
                Field::Cpu(CpuField::Dpc | CpuField::Interrupt)
                    | Field::Session(SessionField::Interactive)
            )
        })
    }

    /// The classifier's inventory: entities from the series, facts from the inventory snapshot. A GPU without
    /// a fact is taken as discrete, with unknown dedicated memory; a disk without a fact is flash when it has
    /// NVMe health series, else of unknown class (scored with the HDD formula, §5); an interface with a Wi-Fi
    /// signal series is Wi-Fi. The V-Cache CCD is the CCD with the strictly largest L3 fact, none without the
    /// facts, with symmetric L3s or when a group's kind fact is not `ccd` (two core types, PG-05:
    /// [`crate::inventory::vcache_group`]). Each group carries its kind and EfficiencyClass facts (none in snapshots
    /// before them) and its logical processors in the layout; the CPU facts are the vendor and the facts table's
    /// TjMax; each GPU's board power cap and hotspot limit priors by PCI device id (`inventory::GPU_PRIORS`, #79;
    /// the measured `gpu.power.limit` and `gpu.temp.hotspot.limit` of the second take precedence). Not collected
    /// yet (analytics.md §3.1): the pagefile disk, rated and learned disk and network throughput.
    pub fn inventory(&self, facts: &MachineFacts) -> Inventory {
        let gpu_fact = |e: &EntityKey| {
            let device = gpu_device(e)?;
            facts.gpus.iter().find(|g| g.device == device)
        };
        // BC-2952 (item 308): the key's model has the whitespace runs of the inventory's collapsed.
        let disk_fact = |e: &EntityKey| facts.disk(&disk_model(e)?);
        Inventory {
            logical_processors: u32::try_from(self.lp_core.len()).unwrap_or(u32::MAX),
            ccds: {
                let kinds: Vec<Option<GroupKind>> = self
                    .ccds
                    .iter()
                    .map(|e| facts.ccd_groups.get(e).and_then(|g| g.0))
                    .collect();
                let vcache = crate::inventory::vcache_group(&facts.l3_of(&self.ccds), &kinds);
                self.ccds
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let (kind, efficiency_class) =
                            facts.ccd_groups.get(e).copied().unwrap_or((None, None));
                        CcdInfo {
                            vcache: vcache == Some(i),
                            kind,
                            efficiency_class,
                            lps: u32::try_from(
                                self.lp_ccd.iter().filter(|c| **c == Some(i)).count(),
                            )
                            .unwrap_or(u32::MAX),
                        }
                    })
                    .collect()
            },
            ram_bytes: 0,
            gpus: self
                .gpus
                .iter()
                .map(|e| {
                    let f = gpu_fact(e);
                    // #79: the per-model prior from the entity key's PCI ids, a fallback for the measured limits.
                    let prior = gpu_device(e)
                        .as_deref()
                        .and_then(crate::inventory::gpu_prior);
                    GpuInfo {
                        kind: f.and_then(|f| f.kind).unwrap_or(GpuKind::Discrete),
                        dedicated_bytes: f.and_then(|f| f.dedicated_bytes).unwrap_or(0),
                        hags: f.and_then(|f| f.hags).unwrap_or(false),
                        power_cap_w: prior.map_or(0.0, |p| p.power_cap_w),
                        hotspot_limit_c: prior.map(|p| p.hotspot_limit_c),
                    }
                })
                .collect(),
            disks: self
                .disks
                .iter()
                .enumerate()
                .map(|(i, e)| DiskInfo {
                    class: disk_fact(e).map_or(
                        if self.nvme.contains(&i) {
                            DiskClass::Nvme
                        } else {
                            DiskClass::Unknown
                        },
                        |f| f.class,
                    ),
                    pagefile: false,
                    rated_bytes_per_s: None,
                    observed_p999_bytes_per_s: None,
                })
                .collect(),
            nets: (0..self.nets.len())
                .map(|i| NetInfo {
                    kind: if self.wifi.contains(&i) {
                        NetKind::Wifi
                    } else {
                        NetKind::Ethernet
                    },
                    learned_p999_bps: None,
                    phy_median_7d_bps: None,
                })
                .collect(),
            displays: facts.displays.clone(),
            cpu: facts.cpu(),
        }
    }
}

/// The most displays the inventory's display list holds: the indices of `perfy_model::metrics::DISPLAY_INDEX_RANGE`
/// (0 to 15), as the agent's report lists at most 16 connected displays.
pub const MAX_DISPLAYS: usize = 16;

/// The displays an inventory snapshot lists, from its `display.count` value: a decimal in the canonical form the
/// collector writes (no sign, no leading zero, no space), at most [`MAX_DISPLAYS`] counted; `None` for any other text.
/// The classifier's facts, the collector's monitors of the GAME seconds and the GAME advice read the count with this
/// one function (review R483-F5: three readings accepted `+2`, `02` or ` 2 ` differently).
pub fn listed_displays(count: &str) -> Option<usize> {
    canonical(count)
        .and_then(|d| d.parse::<usize>().ok())
        .map(|n| n.min(MAX_DISPLAYS))
}

/// The GPUs whose facts [`MachineFacts::from_items`] reads (item 517): `gpu.0` to `gpu.63`. The collector lists at
/// most 64 adapters, numbered from 0 (`perfy_win::d3dkmt` enumerates at most 64;
/// `perfy_collect::inventory::gpu_facts`).
pub const MAX_GPU_FACTS: u32 = 64;

/// The disks whose facts [`MachineFacts::from_items`] reads (item 517): `disk.0` to `disk.63`. The collector probes
/// `\\.\PhysicalDrive0` to `63` (`perfy_collect::providers::disk::MAX_DISK_NUMBER`) and lists each disk once,
/// numbered from 0.
pub const MAX_DISK_FACTS: u32 = 64;

/// The core groups whose L3 size, and whose kind and EfficiencyClass, [`MachineFacts::from_items`] reads, each the
/// first ones in key order (item 517). The collector lists one group per L3 cache of a package and per E-core
/// cluster of a hybrid one (`perfy_collect::providers::cpu`, cpu-support.md §5.2). On the largest processors of 2026 a
/// package holds at most 16 CCDs of one or two L3 caches each, and such processors are built for two packages at most:
/// 64 groups (an estimate from the vendors' specifications; a group beyond it is classified without its facts).
pub const MAX_GROUP_FACTS: usize = 64;

/// The longest `gpu.N.device` that [`MachineFacts::from_items`] keeps, in bytes (item 517). The collector writes
/// `VVVV:DDDD` (9 bytes), the only form a GPU's entity key gives ([`gpu_device`]): a longer value matches no GPU, and
/// cut at a character boundary it keeps at least 13 bytes, so it still matches none.
pub const MAX_GPU_DEVICE: usize = 16;

/// The longest `disk.N.model` that [`MachineFacts::from_items`] keeps, in bytes (item 517): the collector writes the
/// vendor id and the product id of the disk's device descriptor with a space between them
/// (`perfy_collect::providers::disk::model_name`), two ASCII texts that it reads through at most 256 bytes each
/// (`perfy_win::storage::parse_device_descriptor`). A longer model comes only from bytes that are not ASCII.
pub const MAX_DISK_MODEL: usize = 513;

/// `text` cut to at most `max` bytes, at a character boundary.
fn cut(text: &str, max: usize) -> &str {
    text.get(..text.floor_char_boundary(max))
        .unwrap_or_default()
}

/// Machine facts of the inventory snapshot (sensors.md §12) that the classifier needs.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MachineFacts {
    pub gpus: Vec<GpuFact>,
    pub disks: Vec<DiskFact>,
    /// Item 482: each listed display's preferred refresh rate (its EDID preferred timing, not the rate Windows runs it
    /// at, which the second's [`SessionSignals::refresh_hz`] gives) and VRR support, by index (`display.<n>.mode`,
    /// `display.<n>.vrr`); `None` for a display without a preferred mode that parses. As many as `display.count` says
    /// (at most [`MAX_DISPLAYS`]), and display 0 also without a count, as before item 482 ([`Inventory::displays`]).
    pub displays: Vec<Option<DisplayInfo>>,
    /// The L3 size of each CCD entity (`cpu.pkgP.ccdC.l3_bytes`), bytes: the V-Cache CCD is the one with the
    /// strictly largest ([`crate::inventory::vcache_ccd`]).
    pub ccd_l3: Vec<(EntityKey, u64)>,
    /// `cpu.vendor` (`AuthenticAMD`, `GenuineIntel`); `None` for another or no value.
    pub cpu_vendor: Option<CpuVendor>,
    /// `cpu.name` (SMBIOS processor version).
    pub cpu_name: Option<String>,
    /// The kind and EfficiencyClass facts of each core group entity (`cpu.pkgP.ccdC.kind`, `.efficiency_class`).
    pub ccd_groups: BTreeMap<EntityKey, (Option<GroupKind>, Option<u8>)>,
}

impl MachineFacts {
    /// The CPU facts: the vendor from `cpu.vendor`, else from the name; TjMax from the facts table row of the name.
    pub fn cpu(&self) -> CpuFacts {
        let name = self.cpu_name.as_deref();
        CpuFacts {
            vendor: self.cpu_vendor.or_else(|| name.and_then(cpus::name_vendor)),
            tjmax_c: name
                .and_then(cpus::find)
                .and_then(|m| m.spec.tjmax_c)
                .map(f64::from),
        }
    }

    /// The L3 size of each CCD entity of `ccds`, in that order (`None` without a fact).
    pub fn l3_of(&self, ccds: &[EntityKey]) -> Vec<Option<u64>> {
        ccds.iter()
            .map(|e| self.ccd_l3.iter().find(|(k, _)| k == e).map(|(_, b)| *b))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpuFact {
    /// PCI vendor and device id, `VVVV:DDDD` in upper-case hex (`gpu.N.device`): matched against the
    /// `VEN_` and `DEV_` fields of the GPU's entity key. Two GPUs of one model share their facts.
    pub device: String,
    pub kind: Option<GpuKind>,
    /// D3DKMT dedicated segment size, bytes.
    pub dedicated_bytes: Option<u64>,
    pub hags: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiskFact {
    /// The inventory's `disk.N.model`, matched against the model of the disk's entity key (`disk/<model>/<serial>`;
    /// no serial number is kept in the inventory) word by word ([`MachineFacts::disk`]): it keeps the whitespace runs
    /// the key collapses. Two disks of one model share their class.
    pub model: String,
    pub class: DiskClass,
}

/// `VVVV:DDDD` of a GPU entity key (`gpu/PCI\VEN_VVVV&DEV_DDDD&...`).
pub fn gpu_device(entity: &EntityKey) -> Option<String> {
    let id = entity.as_str().strip_prefix("gpu/")?;
    let hardware = id.split('\\').nth(1)?;
    let field = |prefix: &str| {
        hardware
            .split('&')
            .find_map(|p| p.strip_prefix(prefix))
            .and_then(|hex| hex.get(..4))
            .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_ascii_uppercase)
    };
    Some(format!("{}:{}", field("VEN_")?, field("DEV_")?))
}

/// The model text of a disk entity key (`disk/<model>/<serial>`).
pub fn disk_model(entity: &EntityKey) -> Option<String> {
    let mut parts = entity.as_str().split('/');
    (parts.next() == Some("disk")).then_some(())?;
    perfy_model::identity::unescape_part(parts.next()?)
}

/// Whether the inventory's model of a disk (`disk.N.model`, `listed`) is `model`, the model of an entity key
/// ([`disk_model`]) or of a code built from one. The key collapses each run of whitespace to one space and trims
/// (`perfy_model::identity::escape_part`), the inventory keeps the runs (the descriptor's vendor and product ids,
/// trimmed at their ends only), so the two are compared word by word: compared whole, a drive whose ids hold a
/// double space was taken as absent from the inventory (BC-2952).
pub fn same_disk_model(listed: &str, model: &str) -> bool {
    listed.split_whitespace().eq(model.split_whitespace())
}

impl MachineFacts {
    /// The facts of the first disk the inventory lists with the model `model`, the model of an entity key
    /// ([`disk_model`]), compared word by word ([`same_disk_model`]). Compared whole, a drive whose ids hold a double
    /// space had no facts: the classifier scored it without its class and the tags that need one (BC-2952, item 308).
    pub fn disk(&self, model: &str) -> Option<&DiskFact> {
        self.disks.iter().find(|d| same_disk_model(&d.model, model))
    }

    /// Whether a disk fact's model differs from its whitespace-collapsed form, the form the models of entity keys
    /// take (`perfy_model::identity::escape_part`, canonical keys only): the only facts that [`MachineFacts::disk`]
    /// finds and the whole comparison of classifier versions before 14 did not. Without one, both find the same
    /// facts for every drive, so raise 14 changed none of the machine's labels (Compare, item 308).
    pub fn has_disk_model_with_whitespace_run(&self) -> bool {
        self.disks
            .iter()
            .any(|d| !d.model.split(' ').eq(d.model.split_whitespace()))
    }

    /// Reads the facts from snapshot items: `gpu.N.device` (`VVVV:DDDD`), `gpu.N.kind` (`discrete`,
    /// `integrated`), `gpu.N.dedicated_bytes` (decimal), `gpu.N.hags` (`on`, `off`), `disk.N.model`,
    /// `disk.N.class` (`nvme`, `ssd`, `hdd`), `display.count` (decimal), `display.N.mode` (`<w>x<h> <rate> Hz`),
    /// `display.N.vrr`, `cpu.pkgP.ccdC.l3_bytes` (decimal), `cpu.vendor`, `cpu.name` and `cpu.pkgP.ccdC.kind` and
    /// `.efficiency_class` (cpu-support.md §5.2). Unknown or malformed values are left out.
    ///
    /// BOUND (item 517): the facts of the devices the collector lists and no more, so that a replay that holds the
    /// facts of up to 1 001 snapshots (`recompute::InputStream::open`) holds no more than they take: the GPUs below
    /// [`MAX_GPU_FACTS`], the disks below [`MAX_DISK_FACTS`] and the first [`MAX_GROUP_FACTS`] core groups of each
    /// list, a device cut to [`MAX_GPU_DEVICE`] bytes and a disk model to [`MAX_DISK_MODEL`] bytes, each at a character
    /// boundary. The displays are at most [`MAX_DISPLAYS`], and `cpu.name` is kept whole: SMBIOS sets no length to the
    /// processor version string, and the item's own cap of 1 024 bytes (`perfy_model::inventory::MAX_VALUE`) holds one
    /// per snapshot. The facts of a snapshot at these caps take about 54 KB; those of a snapshot at the item limits
    /// took up to 4.6 MB (4 096 GPUs of 1 024-byte device ids). Measured on 2026-12-21 (test profile, six runs):
    /// 1 001 of them 54.0 to 54.2 MB of private bytes, a test bound of 60 MB that a raised cap exceeds (85.0 MB with
    /// 256 core groups; perfy-collector
    /// `recompute::facts_tests::slow_the_facts_of_1001_snapshots_at_the_caps_take_less_than_60_mb`).
    pub fn from_items(items: &[Item]) -> MachineFacts {
        let mut gpus: BTreeMap<u32, GpuFact> = BTreeMap::new();
        let mut disks: BTreeMap<u32, (Option<String>, Option<DiskClass>)> = BTreeMap::new();
        let mut display_count: Option<usize> = None;
        // Per display index below MAX_DISPLAYS: the preferred refresh rate and the VRR flag.
        let mut refresh: BTreeMap<usize, f64> = BTreeMap::new();
        let mut vrr: BTreeMap<usize, bool> = BTreeMap::new();
        let mut ccd_l3: Vec<(EntityKey, u64)> = Vec::new();
        let mut cpu_vendor = None;
        let mut cpu_name = None;
        let mut ccd_groups: BTreeMap<EntityKey, (Option<GroupKind>, Option<u8>)> = BTreeMap::new();
        for item in items {
            let parts: Vec<&str> = item.key.split('.').collect();
            let v = item.value.as_str();
            match parts.as_slice() {
                ["gpu", n, name] => {
                    let Some(n) = n.parse::<u32>().ok().filter(|n| *n < MAX_GPU_FACTS) else {
                        continue;
                    };
                    let g = gpus.entry(n).or_insert_with(|| GpuFact {
                        device: String::new(),
                        kind: None,
                        dedicated_bytes: None,
                        hags: None,
                    });
                    match *name {
                        "device" => g.device = cut(v, MAX_GPU_DEVICE).to_ascii_uppercase(),
                        "kind" => {
                            g.kind = match v {
                                "discrete" => Some(GpuKind::Discrete),
                                "integrated" => Some(GpuKind::Integrated),
                                _ => None,
                            }
                        }
                        "dedicated_bytes" => g.dedicated_bytes = v.parse().ok(),
                        "hags" => {
                            g.hags = match v {
                                "on" => Some(true),
                                "off" => Some(false),
                                _ => None,
                            }
                        }
                        _ => {}
                    }
                }
                ["disk", n, name] => {
                    let Some(n) = n.parse::<u32>().ok().filter(|n| *n < MAX_DISK_FACTS) else {
                        continue;
                    };
                    let d = disks.entry(n).or_default();
                    match *name {
                        "model" => d.0 = Some(cut(v, MAX_DISK_MODEL).to_owned()),
                        "class" => {
                            d.1 = match v {
                                "nvme" | "ssd" => Some(DiskClass::Nvme),
                                "hdd" => Some(DiskClass::Hdd),
                                _ => None,
                            }
                        }
                        _ => {}
                    }
                }
                ["display", "count"] => display_count = listed_displays(v),
                ["display", n, name @ ("mode" | "vrr")] => {
                    let Some(n) = canonical(n)
                        .and_then(|d| d.parse::<usize>().ok())
                        .filter(|n| *n < MAX_DISPLAYS)
                    else {
                        continue;
                    };
                    if *name == "vrr" {
                        vrr.insert(n, v.ends_with(" Hz"));
                    } else if let Some(hz) = parse_refresh(v) {
                        refresh.insert(n, hz);
                    }
                }
                ["cpu", pkg, ccd, "l3_bytes"] => {
                    let (Some(entity), Ok(bytes)) = (group_entity(pkg, ccd), v.parse::<u64>())
                    else {
                        continue;
                    };
                    if bytes > 0
                        && ccd_l3.len() < MAX_GROUP_FACTS
                        && !ccd_l3.iter().any(|(e, _)| *e == entity)
                    {
                        ccd_l3.push((entity, bytes));
                    }
                }
                ["cpu", pkg, ccd, name @ ("kind" | "efficiency_class")] => {
                    let Some(entity) = group_entity(pkg, ccd) else {
                        continue;
                    };
                    if ccd_groups.len() >= MAX_GROUP_FACTS && !ccd_groups.contains_key(&entity) {
                        continue;
                    }
                    let g = ccd_groups.entry(entity).or_insert((None, None));
                    if *name == "kind" {
                        g.0 = g.0.or(GroupKind::parse(v));
                    } else {
                        g.1 = g.1.or(canonical(v).and_then(|d| d.parse().ok()));
                    }
                }
                ["cpu", "vendor"] => {
                    cpu_vendor = match v {
                        "AuthenticAMD" => Some(CpuVendor::Amd),
                        "GenuineIntel" => Some(CpuVendor::Intel),
                        _ => None,
                    }
                }
                // Whole: one value per snapshot, at most the item's 1 024 bytes (item 517).
                ["cpu", "name"] => cpu_name = Some(v.to_owned()),
                _ => {}
            }
        }
        MachineFacts {
            gpus: gpus
                .into_values()
                .filter(|g| !g.device.is_empty())
                .collect(),
            disks: disks
                .into_values()
                .filter_map(|(m, c)| {
                    Some(DiskFact {
                        model: m?,
                        class: c?,
                    })
                })
                .collect(),
            // The listed displays: `display.count` of them (at most MAX_DISPLAYS), and display 0 also without a count
            // when it has a preferred mode, as the classifier read `display.0.mode` before item 482.
            displays: (0..display_count
                .unwrap_or(0)
                .max(usize::from(refresh.contains_key(&0))))
                .map(|n| {
                    refresh.get(&n).map(|&refresh_hz| DisplayInfo {
                        refresh_hz,
                        vrr: vrr.get(&n).copied().unwrap_or(false),
                    })
                })
                .collect(),
            ccd_l3,
            cpu_vendor,
            cpu_name,
            ccd_groups,
        }
    }
}

/// A decimal written in canonical form (no sign, no leading zero), as the collector writes numbers.
fn canonical(digits: &str) -> Option<&str> {
    (!digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0')))
    .then_some(digits)
}

/// The group entity `cpu/pkgP/ccdC` of the key parts `pkgP` and `ccdC` (canonical decimals only, as the entity
/// keys are written).
fn group_entity(pkg: &str, ccd: &str) -> Option<EntityKey> {
    let number = |part: &str, prefix: &str| -> Option<u16> {
        canonical(part.strip_prefix(prefix)?)?.parse().ok()
    };
    Some(EntityKey::cpu_ccd(number(pkg, "pkg")?, number(ccd, "ccd")?))
}

/// The refresh rate of a mode text `<w>x<h> <rate> Hz` (invariant decimal point).
fn parse_refresh(mode: &str) -> Option<f64> {
    let rate = mode.strip_suffix(" Hz")?.rsplit(' ').next()?;
    rate.parse::<f64>()
        .ok()
        .filter(|r| r.is_finite() && *r > 0.0)
}

/// One process row in its stored form (storage.md §5): the quantization of `perfy_store::procs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcRowIn {
    pub pid: u64,
    /// CreateTime, 100 ns since 1601.
    pub create_time: i64,
    pub parent_pid: u64,
    /// Image name only (DEC-80).
    pub image: String,
    /// CPU time over the tick, 100 ns; `None` without a delta (RESET).
    pub cpu_time: Option<i64>,
    /// MiB.
    pub working_set: i64,
    /// MiB.
    pub private_bytes: i64,
    /// KiB; `None` without a delta.
    pub io_read: Option<i64>,
    pub io_write: Option<i64>,
    /// GPU engine use: 3D, Compute and Video Codec in 0.1 % (M8.13); `None` without GPU data.
    pub gpu: Option<[i64; 3]>,
    /// In the process tree of an open `perfy run` (DEC-99 item 4): labelled BUILD, or RENDER with `run_render`.
    pub in_run: bool,
    /// That run is a `perfy run --workload render` (DEC-172): labelled RENDER.
    pub run_render: bool,
}

/// The processes outside the rows, in stored form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OtherIn {
    pub processes: i64,
    /// 100 ns.
    pub cpu_time: i64,
    /// MiB.
    pub private_bytes: i64,
    /// KiB.
    pub io_bytes: i64,
}

/// The stored process data of one second.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcSecond {
    pub rows: Vec<ProcRowIn>,
    pub other: OtherIn,
    /// The foreground row's (PID, CreateTime) (M8.13).
    pub foreground: Option<(u64, i64)>,
}

/// One LSB of stored working set and private bytes (MiB) and of stored I/O bytes (KiB), storage.md §9.
const MEMORY_LSB: u64 = 1 << 20;
const IO_LSB: u64 = 1 << 10;
/// Stored GPU engine use: LSBs per busy engine (0.1 %, `perfy_store::procs::GPU_LSB_PER_UNIT`).
const GPU_LSB_PER_UNIT: f64 = 1000.0;

/// A fraction in stored GPU LSBs (the store's `quantize_ratio`).
fn quantize_ratio(v: f64) -> i64 {
    if v.is_nan() {
        return 0;
    }
    (v.clamp(0.0, 1.0) * GPU_LSB_PER_UNIT).round() as i64
}
/// Longest stored image name in UTF-8 bytes (`perfy_store::procs::MAX_IMAGE_BYTES`).
const MAX_IMAGE_BYTES: usize = 1024;

/// Bytes to LSBs, rounded half up and saturating (the store's `quantize_bytes`).
fn quantize_bytes(bytes: u64, lsb: u64) -> i64 {
    let q = bytes / lsb + u64::from(bytes % lsb >= lsb.div_ceil(2));
    i64::try_from(q).unwrap_or(i64::MAX)
}

/// The stored form of a live process row: the store's quantization (`perfy_store::procs::quantize_row`; the
/// collector's tests check that both agree) and image bound.
pub fn stored_row(row: &ProcessRow) -> ProcRowIn {
    let mut end = row.image.len().min(MAX_IMAGE_BYTES);
    while !row.image.is_char_boundary(end) {
        end -= 1;
    }
    ProcRowIn {
        pid: row.pid,
        create_time: row.create_time,
        parent_pid: row.parent_pid,
        image: row.image.get(..end).unwrap_or_default().to_owned(),
        cpu_time: row.cpu_time.filter(|t| *t >= 0),
        working_set: quantize_bytes(row.working_set, MEMORY_LSB),
        private_bytes: quantize_bytes(row.private_bytes, MEMORY_LSB),
        io_read: row.io_read_bytes.map(|b| quantize_bytes(b, IO_LSB)),
        io_write: row.io_write_bytes.map(|b| quantize_bytes(b, IO_LSB)),
        gpu: row.gpu.map(|g| {
            [
                quantize_ratio(g.util_3d),
                quantize_ratio(g.util_compute),
                quantize_ratio(g.util_video_codec),
            ]
        }),
        in_run: row.in_run,
        run_render: row.in_run && row.run_render,
    }
}

/// The stored form of a live process tick: rows bounded as the store bounds them (repeated instances
/// dropped, rows beyond the maximum and rows whose PID does not fit an `i64` folded into "other").
pub fn stored_second(tick: &ProcessTick) -> ProcSecond {
    let mut data = tick.clone();
    data.bound();
    let mut other = data.other;
    let mut rows = Vec::with_capacity(data.rows.len());
    for row in &data.rows {
        if i64::try_from(row.pid).is_ok() {
            rows.push(stored_row(row));
        } else {
            other.absorb(row);
        }
    }
    let foreground = data
        .foreground
        .filter(|&(pid, ct)| rows.iter().any(|r| (r.pid, r.create_time) == (pid, ct)));
    ProcSecond {
        rows,
        foreground,
        other: OtherIn {
            processes: i64::from(other.processes),
            cpu_time: other.cpu_time.max(0),
            private_bytes: quantize_bytes(other.private_bytes, MEMORY_LSB),
            io_bytes: quantize_bytes(other.io_bytes, IO_LSB),
        },
    }
}

/// Slow samples kept per series: a sample stays usable for three periods, so up to three overlap.
const SLOW_KEPT: usize = 4;

/// A slow-group sample waiting to be used.
#[derive(Debug, Clone, Copy)]
struct Slow {
    tick: Timestamp,
    period_us: i64,
    value: Option<f64>,
    /// The sample's flags: what it gives its source's tracking at each second it is used (item 116, [`Seen`]).
    flags: SampleFlags,
    /// Item 571 (BC-3454): a stored sample that could not be read ([`Mapper::slow_unread`]): at the seconds it would
    /// be used, the series has no value, none held from an older sample either, and its source is unknown.
    unread: bool,
}

/// Values of one second, by field and index.
struct Values {
    lp_busy: Vec<Option<f64>>,
    lp_parked: Vec<Option<f64>>,
    ccd_busy: Vec<Option<f64>>,
    /// The CPU fields per package (#184), in [`Layout::packages`] order, the system-wide fields at index 0; at
    /// least one entry.
    cpu: Vec<[Option<f64>; CPU_FIELDS]>,
    /// Whether the CPU field holds a present value of a preferred series ([`Slot::preferred`]), per package.
    cpu_preferred: Vec<[bool; CPU_FIELDS]>,
    mem: [Option<f64>; MEM_FIELDS],
    gpu: Vec<[Option<f64>; GPU_FIELDS]>,
    disk: Vec<[Option<f64>; DISK_FIELDS]>,
    net: Vec<[Option<f64>; NET_FIELDS]>,
    session: [Option<f64>; SESSION_FIELDS],
}

impl Values {
    fn new(l: &Layout) -> Values {
        Values {
            lp_busy: vec![None; l.lp_core.len()],
            lp_parked: vec![None; l.lp_core.len()],
            ccd_busy: vec![None; l.ccds.len()],
            cpu: vec![[None; CPU_FIELDS]; l.packages.len().max(1)],
            cpu_preferred: vec![[false; CPU_FIELDS]; l.packages.len().max(1)],
            mem: [None; MEM_FIELDS],
            gpu: vec![[None; GPU_FIELDS]; l.gpus.len()],
            disk: vec![[None; DISK_FIELDS]; l.disks.len()],
            net: vec![[None; NET_FIELDS]; l.nets.len()],
            session: [None; SESSION_FIELDS],
        }
    }

    fn put(&mut self, slot: Slot, value: Option<f64>) {
        let value = value.filter(|v| v.is_finite());
        // FPS-F01: a present value of the preferred source (rmsdk's Tctl) is not replaced by another source's
        // present value of the same second, whichever series comes first.
        if let (Field::Cpu(f), Some(_)) = (slot.field, value)
            && let Some(held) = self
                .cpu_preferred
                .get_mut(slot.index)
                .and_then(|a| a.get_mut(f as usize))
        {
            if *held && !slot.preferred {
                return;
            }
            *held |= slot.preferred;
        }
        let i = slot.index;
        let cell = match slot.field {
            Field::LpBusy => self.lp_busy.get_mut(i),
            Field::LpParked => self.lp_parked.get_mut(i),
            Field::CcdBusy => self.ccd_busy.get_mut(i),
            Field::Cpu(f) => self.cpu.get_mut(i).and_then(|a| a.get_mut(f as usize)),
            Field::Mem(f) => self.mem.get_mut(f as usize),
            Field::Gpu(f) => self.gpu.get_mut(i).and_then(|a| a.get_mut(f as usize)),
            Field::Disk(f) => self.disk.get_mut(i).and_then(|a| a.get_mut(f as usize)),
            Field::Net(f) => self.net.get_mut(i).and_then(|a| a.get_mut(f as usize)),
            Field::Session(f) => self.session.get_mut(f as usize),
        };
        if let Some(c) = cell {
            // #83: several sources offer `gpu.util` for one adapter and one of them can miss the load
            // entirely; the highest reading of the second counts, in any feed order (offline = online).
            if matches!(
                slot.field,
                Field::Gpu(GpuField::Util | GpuField::UtilVendor)
            ) {
                *c = match (*c, value) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            } else {
                // TCTL (BC-2740): a metric fed by two sources (`cpu.tctl` from rmsdk and pawnio) gets a sample of
                // each; one without a value (a source off or skipping a cycle) never erases the other's reading.
                *c = value.or(*c);
            }
        }
    }

    /// A system-wide CPU field (`Sys` entity: the ready queue, the busiest thread, frame timing).
    fn cpu(&self, f: CpuField) -> Option<f64> {
        self.at(0, f)
    }

    /// Package `p`'s value of a CPU field.
    fn at(&self, p: usize, f: CpuField) -> Option<f64> {
        self.cpu
            .get(p)
            .and_then(|a| a.get(f as usize))
            .copied()
            .flatten()
    }

    /// The number of packages in [`Values::cpu`].
    fn packages(&self) -> usize {
        self.cpu.len()
    }

    /// Whether any package has a value of `f`.
    fn any(&self, f: CpuField) -> bool {
        (0..self.packages()).any(|p| self.at(p, f).is_some())
    }

    /// #184: the highest value of `f` over the packages (each value is finite, [`Values::put`]).
    fn max(&self, f: CpuField) -> Option<f64> {
        (0..self.packages())
            .filter_map(|p| self.at(p, f))
            .filter(|v| v.is_finite())
            .reduce(f64::max)
    }

    /// #184: the OR of every package's throttle bits ([`throttle_bits`]); `None` when no package has a mask.
    fn throttle(&self) -> Option<u32> {
        (0..self.packages())
            .filter_map(|p| self.at(p, CpuField::Throttle).and_then(throttle_bits))
            .reduce(|a, b| a | b)
    }

    /// #193: package `p`'s readings, package number `number`.
    fn package(&self, p: usize, number: u16) -> PackageSignals {
        let at = |f: CpuField| self.at(p, f);
        PackageSignals {
            package: number,
            busy: at(CpuField::PackageBusy),
            freq_mhz: at(CpuField::Freq).map(|hz| hz / 1e6),
            power_w: at(CpuField::PackagePower),
            ppt_w: at(CpuField::Ppt),
            ppt_limit_w: at(CpuField::PptLimit),
            tctl_c: at(CpuField::Tctl),
            chtc_limit_c: at(CpuField::HtcLimit),
            temp_c: at(CpuField::PackageTemp),
            temp_limit_c: at(CpuField::TempLimit),
            throttle: at(CpuField::Throttle).and_then(throttle_bits),
            pl1_w: at(CpuField::Pl1),
            pl2_w: at(CpuField::Pl2),
            pl1_time_s: at(CpuField::Pl1Time),
        }
    }

    fn mem(&self, f: MemField) -> Option<f64> {
        self.mem.get(f as usize).copied().flatten()
    }

    fn session(&self, f: SessionField) -> Option<f64> {
        self.session.get(f as usize).copied().flatten()
    }
}

/// Builds one [`SecondInput`] per second; keeps the state that spans seconds (slow samples, accumulated
/// counters, the previous Memory Compression size).
#[derive(Debug, Clone)]
pub struct Mapper {
    layout: Layout,
    /// The last [`SLOW_KEPT`] samples of each slow series, oldest first.
    slow: HashMap<SeriesId, Vec<Slow>>,
    /// Slow samples already added to an accumulated counter, by series: the tick of the last one.
    accumulated_slow: HashMap<SeriesId, Timestamp>,
    evicted_total: Vec<f64>,
    throttle_total: Vec<f64>,
    prev_compressed: Option<(Timestamp, f64)>,
    /// The last value of each series of [`WRITTEN_ONCE`] and its second (item 309, DEC-223): held through the seconds
    /// without a sample of it, at most [`CARRY_US`] after that second.
    carried: HashMap<SeriesId, (Timestamp, f64)>,
    /// What the samples of each source of the bound series gave (item 116, BC-3419; [`Seen`]), by its index in
    /// [`Layout::sources`]: one entry per source of the layout (at most one per [`Source`]), whatever the number of
    /// series and seconds.
    seen: Vec<Seen>,
}

/// What the samples of one source gave (item 116, BC-3419): the second of its last sample, valid or flagged (item 567),
/// the second of its last sample with a usable value, and per fault flag of [`SOURCE_FAULTS`] the second of its last
/// sample without a usable value that carried it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Seen {
    /// Item 567 (BC-3470): the last second with a sample of the source, with a value or a flag: the source has series
    /// at a second only with one over the [`SOURCE_WINDOW_US`] up to it ([`Seen::present`]).
    sample: Option<Timestamp>,
    value: Option<Timestamp>,
    faults: [Option<Timestamp>; SOURCE_FAULTS.len()],
    /// Item 528 (BC-3421): the last second whose stored samples of the source could not be read ([`Mapper::note_unread`]):
    /// whether the source gave a usable value then is unknown.
    unread: Option<Timestamp>,
}

/// Whether second `at` is in the [`SOURCE_WINDOW_US`] up to `t`, `[t - 300 s, t]`.
fn in_window(at: Option<Timestamp>, t: Timestamp) -> bool {
    at.is_some_and(|at| at <= t && t.micros_since(at) <= SOURCE_WINDOW_US)
}

impl Seen {
    /// A sample of second `t`: its usable value, or the fault flags of a sample without one. `sampled`: the caller
    /// passed the sample as one the series has at `t` (a 1 s sample: the callers leave the seconds without one out,
    /// [`Mapper::map`]); a slower group's sample in use at `t` counts as one only with a value or a flag, as the store
    /// keeps a period without a sample of the series as an invalid sample without a flag.
    fn note(&mut self, t: Timestamp, value: Option<f64>, flags: SampleFlags, sampled: bool) {
        if sampled || value.is_some() || !flags.is_empty() {
            self.sample = Some(self.sample.map_or(t, |s| s.max(t)));
        }
        if value.is_some_and(f64::is_finite) {
            self.value = Some(t);
            return;
        }
        for (fault, at) in SOURCE_FAULTS.iter().zip(&mut self.faults) {
            if flags.contains(*fault) {
                *at = Some(t);
            }
        }
    }

    /// Second `t`'s stored samples of the source could not be read (item 528, [`Mapper::note_unread`]).
    fn note_unread(&mut self, t: Timestamp) {
        self.unread = Some(self.unread.map_or(t, |u| u.max(t)));
    }

    /// Whether one of the source's samples over the [`SOURCE_WINDOW_US`] up to `t` had a usable value.
    fn reads(&self, t: Timestamp) -> bool {
        in_window(self.value, t)
    }

    /// Whether the source has series at `t` (item 567, BC-3470): one of its samples over the [`SOURCE_WINDOW_US`] up
    /// to `t` had a value or a flag, or some of its stored samples there could not be read (item 528: one of them may
    /// have been a sample).
    fn present(&self, t: Timestamp) -> bool {
        in_window(self.sample, t) || in_window(self.unread, t)
    }

    /// The fault flags of the source's samples over the [`SOURCE_WINDOW_US`] up to `t` when none of them there had a
    /// usable value; `None` when one had, when none carried a fault (a series left out of every frame there), or when
    /// some of its stored samples there could not be read (item 528: one of them may have had a value).
    fn missing(&self, t: Timestamp) -> Option<SampleFlags> {
        let within = |at: Option<Timestamp>| in_window(at, t);
        if self.reads(t) || within(self.unread) {
            return None;
        }
        let flags = SOURCE_FAULTS
            .iter()
            .zip(&self.faults)
            .filter(|(_, at)| within(**at))
            .fold(SampleFlags::NONE, |all, (fault, _)| all.with(*fault));
        (!flags.is_empty()).then_some(flags)
    }
}

/// A sample of one series as the mapper takes it: the series, its value as stored, and its flags.
trait Reading: Copy {
    fn parts(self) -> (SeriesId, Option<f64>, SampleFlags);
}

/// A value without its flags ([`Mapper::map`], [`Mapper::slow`]): a sample without a value names no fault of its
/// source.
impl Reading for (SeriesId, Option<f64>) {
    fn parts(self) -> (SeriesId, Option<f64>, SampleFlags) {
        (self.0, self.1, SampleFlags::NONE)
    }
}

/// A sample with its flags ([`Mapper::map_flagged`], [`Mapper::slow_flagged`]).
impl Reading for (SeriesId, Option<f64>, SampleFlags) {
    fn parts(self) -> (SeriesId, Option<f64>, SampleFlags) {
        self
    }
}

impl Mapper {
    pub fn new(layout: Layout) -> Mapper {
        Mapper {
            evicted_total: vec![0.0; layout.gpus.len()],
            throttle_total: vec![0.0; layout.disks.len()],
            seen: vec![Seen::default(); layout.sources.len()],
            layout,
            slow: HashMap::new(),
            accumulated_slow: HashMap::new(),
            prev_compressed: None,
            carried: HashMap::new(),
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// A frame of a slower group (period > 1 s): kept for the seconds in `[tick + period, tick + 3·period)`. The
    /// samples' flags are not given: [`Mapper::slow_flagged`].
    pub fn slow(&mut self, tick: Timestamp, period_us: i64, samples: &[(SeriesId, Option<f64>)]) {
        self.slow_samples(tick, period_us, samples);
    }

    /// [`Mapper::slow`] of samples with their flags, as the frame or the store gives them (the online path and the
    /// recompute): a sample counts for its source's tracking at each second it is used, its value or, without a usable
    /// value, its fault flags ([`SecondInput::unavailable`], item 116). It counted at its tick, and a SATA SMART read
    /// (every 600 s, used from 600 s to 1800 s after it) named its source missing while the classifier still used the
    /// read before it, and not while it used the failed one (116-correctness-2).
    pub fn slow_flagged(
        &mut self,
        tick: Timestamp,
        period_us: i64,
        samples: &[(SeriesId, Option<f64>, SampleFlags)],
    ) {
        self.slow_samples(tick, period_us, samples);
    }

    /// Item 571 (BC-3454): the samples of `series` at `tick`, of a slower group of period `period_us`, are stored but
    /// could not be read (their stored block does not decode, or was moved to quarantine). At each second that would
    /// use them (`[tick + period, tick + 3·period)`, unless a newer sample is due), the series has no value and no
    /// value held from an older sample, never a made-up one, and its source is not named missing there
    /// ([`Mapper::note_unread`]); [`Mapper::unread_due`] lists them. The recompute only: the online path reads
    /// every sample it stores.
    pub fn slow_unread(&mut self, tick: Timestamp, period_us: i64, series: &[SeriesId]) {
        for id in series {
            self.keep_slow(
                *id,
                Slow {
                    tick,
                    period_us,
                    value: None,
                    flags: SampleFlags::NONE,
                    unread: true,
                },
            );
        }
    }

    fn slow_samples<R: Reading>(&mut self, tick: Timestamp, period_us: i64, samples: &[R]) {
        for r in samples {
            let (id, value, flags) = r.parts();
            self.keep_slow(
                id,
                Slow {
                    tick,
                    period_us,
                    // DEC-125: the value of an IMPLAUSIBLE sample is never used.
                    value: flags.usable(value),
                    flags,
                    unread: false,
                },
            );
        }
    }

    /// Keeps the slow sample `s` of the series `id` (one the layout reads), after those kept, the last [`SLOW_KEPT`]
    /// only; a sample not newer than one kept is dropped (the samples come in tick order).
    fn keep_slow(&mut self, id: SeriesId, s: Slow) {
        if !self.layout.reads(id) {
            return;
        }
        let kept = self.slow.entry(id).or_default();
        if kept.iter().any(|k| k.tick >= s.tick) {
            return;
        }
        kept.push(s);
        if kept.len() > SLOW_KEPT {
            kept.remove(0);
        }
    }

    /// Item 571 (BC-3454): the slow series whose sample due at second `t` could not be read ([`Mapper::slow_unread`]),
    /// each with that sample's tick, in (tick, series) order.
    pub fn unread_due(&self, t: Timestamp) -> Vec<(SeriesId, Timestamp)> {
        self.due(t)
            .into_iter()
            .filter(|(_, s)| s.unread)
            .map(|(id, s)| (id, s.tick))
            .collect()
    }

    /// Per slow series, the newest kept sample whose window holds second `t` (`[tick + period, tick + 3·period)`), in
    /// (tick, series) order.
    fn due(&self, t: Timestamp) -> Vec<(SeriesId, Slow)> {
        let mut due: Vec<(SeriesId, Slow)> = self
            .slow
            .iter()
            .filter_map(|(id, kept)| {
                kept.iter()
                    .rev()
                    .find(|s| {
                        let from = s.tick.micros().saturating_add(s.period_us);
                        let to = s
                            .tick
                            .micros()
                            .saturating_add(s.period_us.saturating_mul(3));
                        (from..to).contains(&t.micros())
                    })
                    .map(|s| (*id, *s))
            })
            .collect();
        due.sort_by_key(|(id, s)| (s.tick, *id));
        due
    }

    /// Records second `t` for the missing-source list only, without mapping it (item 116, 116-correctness-3): its 1 s
    /// samples with their flags and the slower groups' samples in use at `t` count for their sources as in
    /// [`Mapper::map_flagged`]; nothing else of the mapper changes. The recompute does not map a second whose process
    /// block does not decode, yet the second's readings are stored: a source that gave a usable value there is not
    /// named missing for the seconds after it.
    pub fn note_flagged(&mut self, t: Timestamp, samples: &[(SeriesId, Option<f64>, SampleFlags)]) {
        let due = self.due(t);
        let l = &self.layout;
        let readings = samples
            .iter()
            .map(|&(id, value, flags)| (id, flags.usable(value), flags, true, false))
            .chain(
                due.iter()
                    .map(|(id, s)| (*id, s.value, s.flags, false, s.unread)),
            );
        for (id, value, flags, sampled, unread) in readings {
            if let Some(seen) = l
                .slots
                .get(&id)
                .and_then(|slot| slot.source)
                .and_then(|k| self.seen.get_mut(k))
            {
                if unread {
                    seen.note_unread(t);
                } else {
                    seen.note(t, value, flags, sampled);
                }
            }
        }
    }

    /// Records that the stored samples of `series` at second `t` could not be read (item 528, BC-3421: their stored
    /// block does not decode): whether their sources gave a usable value then is unknown, so none of them is named
    /// missing over the [`SOURCE_WINDOW_US`] after `t` ([`SecondInput::unavailable`]), where "no usable reading in the
    /// last 300 s" would rest on the samples read only. Nothing else of the mapper changes.
    pub fn note_unread(&mut self, t: Timestamp, series: &[SeriesId]) {
        let l = &self.layout;
        for id in series {
            if let Some(seen) = l
                .slots
                .get(id)
                .and_then(|slot| slot.source)
                .and_then(|k| self.seen.get_mut(k))
            {
                seen.note_unread(t);
            }
        }
    }

    /// Ends the hold of the written-once values of `series` (item 309, [`WRITTEN_ONCE`]) without mapping a second
    /// (item 571, BC-3454): Explain's recompute maps a second whose stored samples of `series` do not decode from the
    /// series that decode, and a value held from a second before it would be a value the store does not hold for that
    /// second. Nothing else of the mapper changes.
    pub fn drop_held(&mut self, series: &[SeriesId]) {
        for id in series {
            self.carried.remove(id);
        }
    }

    /// One second: the samples of the 1 s group at `t` (stored values) and the stored process data of `t`
    /// (`None` when the store keeps none for this second).
    pub fn second(
        &mut self,
        t: Timestamp,
        samples: &[(SeriesId, Option<f64>)],
        procs: Option<&ProcSecond>,
    ) -> SecondInput {
        self.map(t, samples).with(procs)
    }

    /// One second without its process data (the online path decides from it whether the store keeps the
    /// process rows of the second, then gives the classifier what the store keeps): see [`Mapped::with`].
    ///
    /// `samples` holds the series that have a sample this second: a value, or `None` for a sample without one
    /// (invalid or flagged); a series without a sample (left out of the frame, stored as an invalid sample without a
    /// flag) is left out. A series of [`WRITTEN_ONCE`] left out keeps its last value for [`CARRY_US`] (item 309). The
    /// samples' flags are not given ([`Mapper::map_flagged`]), so no source is named missing from them.
    pub fn map(&mut self, t: Timestamp, samples: &[(SeriesId, Option<f64>)]) -> Mapped {
        self.map_samples(t, samples)
    }

    /// [`Mapper::map`] of samples with their flags, as the frame or the store gives them (the online path and the
    /// recompute): a source whose samples have no usable value over the [`SOURCE_WINDOW_US`] up to `t`, and carry a
    /// fault flag there, is in the second's [`SecondInput::unavailable`] (item 116, BC-3419). The value of a sample
    /// flagged IMPLAUSIBLE is not used (DEC-125).
    pub fn map_flagged(
        &mut self,
        t: Timestamp,
        samples: &[(SeriesId, Option<f64>, SampleFlags)],
    ) -> Mapped {
        self.map_samples(t, samples)
    }

    fn map_samples<R: Reading>(&mut self, t: Timestamp, samples: &[R]) -> Mapped {
        let l = &self.layout;
        let mut v = Values::new(l);
        for r in samples {
            let (id, value, flags) = r.parts();
            let Some(slot) = l.slots.get(&id) else {
                continue;
            };
            let value = flags.usable(value);
            v.put(*slot, value);
            if let Some(seen) = slot.source.and_then(|k| self.seen.get_mut(k)) {
                seen.note(t, value, flags, true);
            }
            if slot.carried {
                match value.filter(|x| x.is_finite()) {
                    Some(x) => {
                        self.carried.insert(id, (t, x));
                    }
                    // A sample without a value (STALE, SOURCE_ERROR, IMPLAUSIBLE) ends the hold.
                    None => {
                        self.carried.remove(&id);
                    }
                }
            }
        }
        // Item 309 (DEC-223): a series written once and left out of this second keeps its last value while it is
        // carried, as when its provider wrote the value again.
        self.carried
            .retain(|_, (at, _)| *at <= t && t.micros_since(*at) <= CARRY_US);
        for (id, (at, value)) in &self.carried {
            if *at < t
                && !samples.iter().any(|r| r.parts().0 == *id)
                && let Some(slot) = l.slots.get(id)
            {
                v.put(*slot, Some(*value));
            }
        }
        // Per slow series, the newest sample whose window holds this second; it counts for its source at this second
        // (item 116). Item 571: one that could not be read gives no value, hides the older ones, and leaves its source
        // unknown.
        for (id, s) in &self.due(t) {
            if s.unread {
                if let Some(seen) = l
                    .slots
                    .get(id)
                    .and_then(|slot| slot.source)
                    .and_then(|k| self.seen.get_mut(k))
                {
                    seen.note_unread(t);
                }
                continue;
            }
            if let Some(slot) = l.slots.get(id) {
                let fresh = self
                    .accumulated_slow
                    .get(id)
                    .is_none_or(|last| s.tick > *last);
                if let (Field::Disk(DiskField::ThrottleTime), true) = (slot.field, fresh)
                    && let Some(total) = self.throttle_total.get_mut(slot.index)
                {
                    *total += s.value.unwrap_or(0.0).max(0.0);
                    self.accumulated_slow.insert(*id, s.tick);
                }
                v.put(*slot, s.value);
                if let Some(seen) = slot.source.and_then(|k| self.seen.get_mut(k)) {
                    seen.note(t, s.value, s.flags, false);
                }
            }
        }
        let mut input = SecondInput::empty(t);
        input.cpu = self.cpu(&v);
        input.mem = self.mem(t, &v);
        input.gpus = self.gpus(&v);
        input.disks = self.disks(&v);
        input.nets = nets(&v);
        input.frames = frames(&v);
        input.session = session(&v);
        input.unavailable = self.unavailable(t);
        Mapped {
            input,
            gpu_memory: gpu_memory(&v),
            thread: v.cpu(CpuField::ThreadMax).map(|t| t.clamp(0.0, 1.0)),
            saturated: v
                .cpu(CpuField::ThreadSaturated)
                .map(|k| k.round().clamp(0.0, f64::from(u32::MAX)) as u32),
        }
    }

    fn cpu(&self, v: &Values) -> CpuSignals {
        let l = &self.layout;
        let parked_known = v.lp_parked.iter().any(Option::is_some);
        let is_parked = |i: usize| {
            v.lp_parked
                .get(i)
                .copied()
                .flatten()
                .is_some_and(|p| p >= 0.5)
        };
        let busy: Vec<(usize, f64)> = v
            .lp_busy
            .iter()
            .enumerate()
            .filter_map(|(i, b)| b.map(|b| (i, b)))
            .collect();
        let unparked: Vec<(usize, f64)> = busy
            .iter()
            .copied()
            .filter(|(i, _)| !is_parked(*i))
            .collect();
        let mean = |xs: &[f64]| (!xs.is_empty()).then(|| xs.iter().sum::<f64>() / xs.len() as f64);
        let u = mean(&unparked.iter().map(|(_, b)| *b).collect::<Vec<_>>());
        let mut per_core: Vec<Option<f64>> = vec![None; l.cores];
        for (i, b) in &unparked {
            if let Some(c) = l.lp_core.get(*i).and_then(|c| per_core.get_mut(*c)) {
                *c = Some(c.map_or(*b, |x: f64| x.max(*b)));
            }
        }
        let u_core = mean(&per_core.iter().flatten().copied().collect::<Vec<_>>());
        let parked_busy: Vec<f64> = busy
            .iter()
            .filter(|(i, _)| is_parked(*i))
            .map(|(_, b)| *b)
            .collect();
        let ccd_busy: Vec<f64> = if v.ccd_busy.iter().all(Option::is_some) {
            v.ccd_busy.iter().flatten().copied().collect()
        } else {
            Vec::new()
        };
        // A CCD is parked when each of its logical processors is (X3D-PLACEMENT).
        let ccd_parked: Vec<bool> = if parked_known {
            (0..l.ccds.len())
                .map(|c| {
                    let mut lps =
                        (0..l.lp_ccd.len()).filter(|&i| l.lp_ccd.get(i) == Some(&Some(c)));
                    let mut any = false;
                    let all = lps.all(|i| {
                        any = true;
                        is_parked(i)
                    });
                    any && all
                })
                .collect()
        } else {
            Vec::new()
        };
        // The share of each group's logical processors that are unparked (cpu-support.md §6.1).
        let ccd_unparked: Vec<f64> = if parked_known {
            (0..l.ccds.len())
                .map(|c| {
                    let lps: Vec<usize> = (0..l.lp_ccd.len())
                        .filter(|&i| l.lp_ccd.get(i) == Some(&Some(c)))
                        .collect();
                    let unparked = lps.iter().filter(|&&i| !is_parked(i)).count();
                    if lps.is_empty() {
                        0.0
                    } else {
                        unparked as f64 / lps.len() as f64
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let msr_fields = [
            CpuField::PackageTemp,
            CpuField::TempLimit,
            CpuField::Throttle,
            CpuField::Pl1,
            CpuField::Pl2,
            CpuField::Pl1Time,
        ];
        // #184, #193: with several packages, each package's readings for the tag rules, and as the single values the
        // clock package's (the busiest with a clock reading, else the first), each value with its limit from that
        // package only. One package: its values as before.
        let packages: Vec<PackageSignals> = if l.packages.len() > 1 {
            l.packages
                .iter()
                .enumerate()
                .map(|(p, e)| {
                    let number = cpu_numbers(e)
                        .and_then(|n| n.first().copied())
                        .and_then(|n| u16::try_from(n).ok())
                        .unwrap_or(0);
                    v.package(p, number)
                })
                .collect()
        } else {
            Vec::new()
        };
        let readings: Vec<(Option<f64>, Option<f64>)> =
            packages.iter().map(|p| (p.busy, p.freq_mhz)).collect();
        let c = busiest_clock(&readings).unwrap_or(0);
        let at = |f: CpuField| v.at(c, f);
        let msr = msr_fields.iter().any(|f| v.any(*f)).then(|| MsrSignals {
            package_temp_c: at(CpuField::PackageTemp),
            temp_limit_c: at(CpuField::TempLimit),
            throttle: v.throttle(),
            pl1_w: at(CpuField::Pl1),
            pl2_w: at(CpuField::Pl2),
            pl1_time_s: at(CpuField::Pl1Time),
        });
        let sdk = [CpuField::Ppt, CpuField::PptLimit, CpuField::Tctl]
            .iter()
            .any(|f| v.any(*f))
            .then(|| SdkSignals {
                ppt_w: at(CpuField::Ppt),
                ppt_limit_w: at(CpuField::PptLimit),
                tctl_c: at(CpuField::Tctl),
                chtc_limit_c: at(CpuField::HtcLimit),
                ..SdkSignals::default()
            });
        CpuSignals {
            busy: u,
            busy_core: u_core,
            ready_threads: v.cpu(CpuField::Ready),
            unparked: parked_known
                .then(|| {
                    u32::try_from(
                        v.lp_busy.len() - (0..v.lp_busy.len()).filter(|i| is_parked(*i)).count(),
                    )
                    .ok()
                })
                .flatten(),
            parked_max_busy: parked_known.then(|| parked_busy.iter().copied().fold(0.0, f64::max)),
            max_lp_busy: busy.iter().map(|(_, b)| *b).reduce(f64::max),
            ccd_busy,
            ccd_parked,
            freq_mhz: at(CpuField::Freq).map(|hz| hz / 1e6),
            stored_reference_mhz: None,

            sdk,
            package_power_w: at(CpuField::PackagePower),
            dpc_time: v.max(CpuField::Dpc),
            interrupt_time: v.max(CpuField::Interrupt),
            whea_events: None,
            ccd_unparked,
            msr,
            packages,
        }
    }

    fn mem(&mut self, t: Timestamp, v: &Values) -> MemSignals {
        let total = v.mem(MemField::Total).filter(|x| *x > 0.0);
        let frac = |x: Option<f64>, of: Option<f64>| match (x, of) {
            (Some(x), Some(of)) if of > 0.0 => Some(x / of),
            _ => None,
        };
        let bytes = |x: Option<f64>| x.filter(|x| *x >= 0.0).map(|x| x.round() as u64);
        let compressed = v.mem(MemField::Compressed);
        let growth = match (self.prev_compressed, compressed) {
            (Some((pt, pv)), Some(c)) if t.micros_since(pt) == SECOND_US => Some(c - pv),
            _ => None,
        };
        self.prev_compressed = compressed.map(|c| (t, c));
        MemSignals {
            available: frac(v.mem(MemField::Available), total),
            commit: frac(v.mem(MemField::Commit), v.mem(MemField::CommitLimit)),
            commit_bytes: bytes(v.mem(MemField::Commit)),
            commit_limit_bytes: bytes(v.mem(MemField::CommitLimit)),
            pages_input_per_s: v.mem(MemField::PagesInput),
            standby: frac(v.mem(MemField::Standby), total),
            compression_growth_bytes_per_s: growth,
            gpu_committed_bytes: None,
            vm_commit_bytes: None,
            vm_working_set_bytes: None,
            // The `.wslconfig` cap is not read (only its hash is kept): the default cap, half the RAM.
            vm_cap_bytes: total.map(|t| (t / 2.0).round() as u64),
        }
    }

    fn gpus(&mut self, v: &Values) -> Vec<GpuSignals> {
        let mut out = Vec::new();
        for (i, a) in v.gpu.iter().enumerate() {
            let get = |f: GpuField| a.get(f as usize).copied().flatten();
            let evicted = get(GpuField::Evicted);
            if let (Some(e), Some(total)) = (evicted, self.evicted_total.get_mut(i)) {
                *total += e.max(0.0);
            }
            if a.iter().take(GPU_ADAPTER_FIELDS).all(Option::is_none) {
                continue;
            }
            // The NVML clock-event mask (low 32 bits); a value that is not a mask is no reading.
            let reasons = get(GpuField::ClockReasons)
                .filter(|r| {
                    r.is_finite() && *r >= 0.0 && *r <= f64::from(u32::MAX) && r.fract() == 0.0
                })
                .map(|r| r as u64);
            out.push(GpuSignals {
                adapter: i,
                util_3d: get(GpuField::Util3d),
                util_compute: get(GpuField::Compute),
                util_copy: get(GpuField::Copy),
                util_video_codec: get(GpuField::VideoCodec),
                util_other: get(GpuField::Other),
                // #83: the highest reading of every source; REL-F05: the vendor libraries' also on their own.
                util: match (get(GpuField::Util), get(GpuField::UtilVendor)) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                },
                util_vendor: get(GpuField::UtilVendor),
                local_bytes: get(GpuField::Dedicated)
                    .or_else(|| get(GpuField::VramUsed))
                    .filter(|b| *b >= 0.0)
                    .map(|b| b.round() as u64),
                evicted_bytes_total: evicted
                    .and_then(|_| self.evicted_total.get(i))
                    .map(|t| t.round() as u64),
                hotspot_c: get(GpuField::Hotspot),
                // #79: range-checked where they are read (`score::gpu_power_cap_w`, `gpu_hotspot_limit_c`).
                power_cap_w: get(GpuField::PowerLimit),
                hotspot_limit_c: get(GpuField::HotspotLimit),
                board_power_w: get(GpuField::BoardPower).filter(|w| *w >= 0.0),
                mem_activity: get(GpuField::MemActivity).map(|a| a.clamp(0.0, 1.0)),
                // Item 411 (G-04): NVIDIA's clock-event reasons are the driver's own throttle status.
                power_throttle: reasons.map(|r| r & NVML_POWER_CAP != 0),
                thermal_throttle: reasons.map(|r| r & (NVML_SW_THERMAL | NVML_HW_THERMAL) != 0),
                hw_thermal_slowdown: reasons.map(|r| r & NVML_HW_THERMAL != 0),
                edge_c: get(GpuField::EdgeTemp),
                fan_rpm: get(GpuField::FanSpeed),
                fan_duty: get(GpuField::FanDuty),
                pcie_gen: get(GpuField::PcieGen),
                pcie_width: get(GpuField::PcieWidth),
                pcie_gen_max: get(GpuField::PcieGenMax),
                pcie_width_max: get(GpuField::PcieWidthMax),
            });
        }
        out
    }

    fn disks(&self, v: &Values) -> Vec<DiskSignals> {
        let mut out = Vec::new();
        for (i, a) in v.disk.iter().enumerate() {
            if a.iter().all(Option::is_none) {
                continue;
            }
            let get = |f: DiskField| a.get(f as usize).copied().flatten();
            let (rb, wb) = (get(DiskField::ReadBytes), get(DiskField::WriteBytes));
            let (ro, wo) = (get(DiskField::ReadOps), get(DiskField::WriteOps));
            let (rl, wl) = (get(DiskField::ReadLatency), get(DiskField::WriteLatency));
            // Mean transfer latency: the latencies weighted by their operations.
            let mut weighted = 0.0;
            let mut ops = 0.0;
            for (lat, n) in [(rl, ro), (wl, wo)] {
                if let (Some(lat), Some(n)) = (lat, n)
                    && n > 0.0
                {
                    weighted += lat * n;
                    ops += n;
                }
            }
            let transfers = match (ro, wo) {
                (None, None) => None,
                (r, w) => Some(r.unwrap_or(0.0) + w.unwrap_or(0.0)),
            };
            let bytes = match (rb, wb) {
                (None, None) => None,
                (r, w) => Some(r.unwrap_or(0.0) + w.unwrap_or(0.0)),
            };
            out.push(DiskSignals {
                disk: i,
                busy: get(DiskField::Busy),
                latency_ms: (ops > 0.0).then(|| weighted / ops * 1000.0),
                queue: get(DiskField::Queue),
                read_bytes_per_s: rb,
                write_bytes_per_s: wb,
                avg_transfer_bytes: match (bytes, transfers) {
                    (Some(b), Some(n)) if n > 0.0 => Some(b / n),
                    _ => None,
                },
                read_latency_ms: rl.map(|s| s * 1000.0),
                write_latency_ms: wl.map(|s| s * 1000.0),
                nvme_thermal_events: get(DiskField::ThrottleTime)
                    .and_then(|_| self.throttle_total.get(i))
                    .map(|t| t.round() as u64),
                composite_c: get(DiskField::Temp),
                wctemp_c: None,
            });
        }
        out
    }

    /// The sources second `t` lacks ([`SecondInput::unavailable`]): those without series, then those whose bound series
    /// gave no usable value over the [`SOURCE_WINDOW_US`] up to `t` ([`Seen::missing`]), in [`Source`] order. A source
    /// has series at `t` when one of the bound series is its own ([`Layout::sources`]), never from a metric that other
    /// sources write too (item 547, BC-3465), and one of its own series had a sample, with a value or a flag, over the
    /// [`SOURCE_WINDOW_US`] up to `t` ([`Seen::present`], item 567, BC-3470). PresentMon has series when one of its
    /// series is bound or stored outside the range, samples or not ([`Layout::note_stored_outside`]).
    fn unavailable(&self, t: Timestamp) -> Vec<(Source, Missing)> {
        // Item 567 (BC-3470): a source counted present for every second of the recomputed range when the stored span
        // of one of its series met it (`perfy-collector` `recompute::InputStream::open` binds those series), whether
        // or not it had a sample up to the second. ADLX refused for hours and then allowed again (the agent declares
        // none of its series meanwhile) left the seconds of the gap without the library's line once it was back, while
        // the same second explained during the gap named it: the answer depended on when Explain was asked.
        let bound = |source: &Source| {
            self.layout
                .sources
                .binary_search(source)
                .ok()
                .and_then(|k| self.seen.get(k))
                .is_some_and(|seen| seen.present(t))
        };
        let mut out = Vec::new();
        if !bound(&Source::Agent) {
            out.push((
                Source::Agent,
                Missing::Unavailable(ReasonCode::NoAgentInSession),
            ));
        }
        // The CPU's limit sources, the Ryzen Master SDK and the broker's IntelMSR reads, each without series
        // ([`absent_limit_source`]); Explain keeps the one of the CPU's vendor (`explain::missing_sources`, N3C-F10).
        // Item 116 (BC-3419): one entry stood for both, and only when neither had a series (a PawnIO Tctl counted as
        // the SDK), so an Intel PC with the broker service, whose SDK series exist and give nothing there, named no
        // limit source.
        let broker_series = [Source::RyzenMasterSdk, Source::IntelMsr, Source::AmdSmn]
            .iter()
            .any(bound);
        for source in [Source::RyzenMasterSdk, Source::IntelMsr] {
            if !bound(&source) {
                out.push((
                    source,
                    absent_limit_source(
                        source,
                        perfy_model::board::intel_msr::MODULE_PINNED,
                        broker_series,
                    ),
                ));
            }
        }
        // Item 467 (review 447, B2-05): AMD's GPU library is missing only on a PC with an AMD GPU (PCI vendor 1002), or
        // whose GPUs are not known; an Intel-only or NVIDIA PC has nothing for it to read, and Explain named it
        // missing "(the Perfy agent is not running in this session)" while the agent ran. With the agent running, the
        // library itself is what is missing. Item 116 (BC-3419): the agent runs when its session series gave a usable
        // value over the window; their existence does not tell, as the collector describes them from its start, an
        // agent in the session or not, and the library read "not present" for every second without an agent. Item 546
        // (BC-3419): while the agent runs, the stored data does not tell why the library has no series, as the agent
        // declares none for ADLX refused, turned off or failing to open alike; it read "not present", also for the
        // 300 s after the agent stopped. The agent is the one of the session shown on the computer's own screen (the
        // active console session): the collector stores no other agent's values, so an agent running in a Remote
        // Desktop session counts as not running (546-tests-3, `explain::unavailable_text`). Item 547 (BC-3465): the
        // library is present from its own series, ADLX's or ADL's (the agent reads ADL only for the GPUs ADLX
        // declared), whatever metrics they hold. Its presence was read from the hotspot temperature, board power, VRAM
        // use and memory controller load of any provider: NVIDIA's NVML writes the last three, so an NVIDIA GPU beside
        // an AMD one hid the library's absence, and an AMD GPU whose ADLX declared none of the four named it while it
        // read. One source for every AMD GPU: ADLX with series of one of them is not missing.
        let amd_gpu = self.layout.gpus.is_empty()
            || self
                .layout
                .gpus
                .iter()
                .any(|g| gpu_device(g).is_some_and(|d| d.starts_with("1002:")));
        if amd_gpu && !bound(&Source::Adlx) && !bound(&Source::Adl) {
            let agent_reads = self
                .layout
                .sources
                .binary_search(&Source::Agent)
                .ok()
                .and_then(|k| self.seen.get(k))
                .is_some_and(|seen| seen.reads(t));
            out.push((
                Source::Adlx,
                if agent_reads {
                    Missing::NotStored
                } else {
                    Missing::Unavailable(ReasonCode::NoAgentInSession)
                },
            ));
        }
        // PresentMon's provider describes its series when its capture starts and writes them only while it has a frame
        // target. The store holds none of them when the capture never started (the FrameTiming feature not installed,
        // the launcher's refusal, a start that failed, a console host without a frame target), which the stored data
        // does not tell apart, so no reason is guessed (item 546, BC-3419: it read "not present"). A capture that runs
        // without a target since a game played more than 300 s before has its series outside the recomputed range,
        // which the recompute notes ([`Layout::note_stored_outside`], 546-correctness-1): it is not named. PresentMon
        // keeps this store-wide rule (item 567): a capture without a target writes no sample for hours while it works.
        if !self.layout.sources.contains(&Source::PresentMon)
            && !self.layout.stored_outside.contains(&Source::PresentMon)
        {
            out.push((Source::PresentMon, Missing::NotStored));
        }
        // Item 116 (BC-3419): a source with bound series was counted present from its series alone, so PawnIO
        // switched off, which wrote SOURCE_ERROR every second, left Explain with "missing sources: none".
        for (source, seen) in self.layout.sources.iter().zip(&self.seen) {
            if let Some(flags) = seen.missing(t)
                && !out.iter().any(|(s, _)| s == source)
            {
                out.push((*source, no_reading(*source, flags)));
            }
        }
        out
    }
}

/// What a source whose samples gave no usable value over the window is missing for (item 569, BC-3482). The agent's
/// session series carried SOURCE_ERROR alone: the collector's agent provider writes it only for an agent not in the
/// session shown on the computer's own screen (`Absent{NoAgentInSession}`), and an agent that ran writes STALE for a
/// value it did not report, so the agent's line takes the words of the AMD GPU library's line, which names the same
/// cause ([`ReasonCode::NoAgentInSession`]). It read "no usable reading in the last 300 s: it was not available or
/// reported errors" beside "no Perfy agent was running in the session shown on the computer's own screen" for one
/// cause. SOURCE_ERROR with STALE or IMPLAUSIBLE (an agent that ran, then left) keeps the flags' words, and any other
/// source keeps them whatever it carried.
fn no_reading(source: Source, flags: SampleFlags) -> Missing {
    if source == Source::Agent && flags == SampleFlags::SOURCE_ERROR {
        Missing::Unavailable(ReasonCode::NoAgentInSession)
    } else {
        Missing::NoReading(flags)
    }
}

/// Why a CPU limit source has no bound series (N3C-F10, item 116). A build whose broker does not pin PawnIO's IntelMSR
/// module (`intel_msr_pinned` false, `perfy_model::board::intel_msr::MODULE_PINNED`) does not read the IntelMSR reads,
/// whatever the broker's state: this build does not include them. Otherwise, without a series of any of the broker's
/// sources (`broker_series` false), the broker service was not installed, or the collector could not use it (its
/// connection thread did not start, or the service could not be queried; 546-robustness-1): the Ryzen Master SDK's
/// provider describes its series whenever it is installed, running or not, so the reason is never a stopped service
/// (`explain::unavailable_text` words it so). With broker series the stored samples do not tell why the source has
/// none: a stopped broker and one that runs without the source both leave the SDK's series with SOURCE_ERROR samples
/// only, so the reason is [`Missing::NotStored`] (116-correctness-1: "not present", from the broker counted as running
/// because its series exist).
fn absent_limit_source(source: Source, intel_msr_pinned: bool, broker_series: bool) -> Missing {
    if source == Source::IntelMsr && !intel_msr_pinned {
        Missing::Unavailable(ReasonCode::BuiltWithoutFeature)
    } else if broker_series {
        Missing::NotStored
    } else {
        Missing::Unavailable(ReasonCode::BrokerNotRunning)
    }
}

fn mib_bytes(mib: i64) -> u64 {
    u64::try_from(mib).unwrap_or(0).saturating_mul(MIB)
}

fn kib_bytes(kib: Option<i64>) -> Option<f64> {
    kib.map(|k| k.max(0) as f64 * KIB)
}

fn nets(v: &Values) -> Vec<NetSignals> {
    let mut out = Vec::new();
    for (i, a) in v.net.iter().enumerate() {
        if a.iter().all(Option::is_none) {
            continue;
        }
        let get = |f: NetField| a.get(f as usize).copied().flatten();
        let phy = match (get(NetField::LinkRx), get(NetField::LinkTx)) {
            (None, None) => None,
            (r, t) => Some(r.unwrap_or(0.0).max(t.unwrap_or(0.0)) * 8.0),
        };
        let errors: Vec<f64> = [
            NetField::RxErrors,
            NetField::TxErrors,
            NetField::RxDiscards,
            NetField::TxDiscards,
        ]
        .iter()
        .filter_map(|f| get(*f))
        .collect();
        out.push(NetSignals {
            interface: i,
            rx_bytes_per_s: get(NetField::Rx),
            tx_bytes_per_s: get(NetField::Tx),
            phy_bps: phy,
            rssi_dbm: get(NetField::Rssi),
            segments_sent_per_s: None,
            segments_retransmitted_per_s: None,
            errors_per_s: (!errors.is_empty()).then(|| errors.iter().sum()),
        });
    }
    out
}

/// The agent's session facts: the Game Mode setting (only "off" is a fact about Game Mode being active, see the
/// module documentation), the Interactive flag, the refresh rate Windows ran the foreground window's display at
/// (item 406; a stored value outside `REFRESH_RANGE` is no rate, as the collector's hub drops such a report) and that
/// display's index (item 466, [`display_index`]).
fn session(v: &Values) -> SessionSignals {
    SessionSignals {
        foreground: None,
        game_mode: v
            .session(SessionField::GameModeSetting)
            .filter(|s| *s < 0.5)
            .map(|_| false),
        interactive: v.session(SessionField::Interactive).map(|i| i >= 0.5),
        refresh_hz: v
            .session(SessionField::DisplayRefresh)
            .filter(|hz| perfy_model::metrics::REFRESH_RANGE.contains(*hz)),
        display: v
            .session(SessionField::DisplayIndex)
            .and_then(display_index),
    }
}

/// Item 466: a stored `session.display.index` value as an index of the inventory's display list: a whole number in
/// `perfy_model::metrics::DISPLAY_INDEX_RANGE` (0 to 15); any other value (the store keeps what was written: NaN, a
/// fraction, a negative or larger number) is none. The classifier's mapper and the collector's scan of the GAME
/// seconds read it alike.
pub fn display_index(v: f64) -> Option<u8> {
    (perfy_model::metrics::DISPLAY_INDEX_RANGE.contains(v) && v.fract() == 0.0)
        .then(|| u8::try_from(v as i64).ok())
        .flatten()
}

/// The processes holding the most GPU memory per adapter (AI.1): (adapter, PID, local bytes, non-local bytes).
/// A rank without a valid PID is skipped; a missing byte count is 0.
fn gpu_memory(v: &Values) -> Vec<(usize, u32, u64, u64)> {
    let bytes = |x: Option<f64>| x.filter(|b| *b >= 0.0).map_or(0, |b| b.round() as u64);
    let mut out = Vec::new();
    for (i, a) in v.gpu.iter().enumerate() {
        let get = |f: GpuField| a.get(f as usize).copied().flatten();
        for (pid, local, nonlocal) in [
            (
                GpuField::FirstPid,
                GpuField::FirstLocal,
                GpuField::FirstNonLocal,
            ),
            (
                GpuField::SecondPid,
                GpuField::SecondLocal,
                GpuField::SecondNonLocal,
            ),
        ] {
            let Some(pid) = get(pid).filter(|p| *p >= 1.0 && *p <= f64::from(u32::MAX)) else {
                continue;
            };
            out.push((i, pid as u32, bytes(get(local)), bytes(get(nonlocal))));
        }
    }
    out
}

fn frames(v: &Values) -> Option<FrameSignals> {
    let p50 = v.cpu(CpuField::FrameP50).filter(|f| *f > 0.0)?;
    let ms = |f: CpuField| v.cpu(f).filter(|x| *x >= 0.0).map(|x| x * 1000.0);
    let pid = v
        .cpu(CpuField::FramePid)
        .filter(|p| *p >= 1.0 && *p <= f64::from(u32::MAX))
        .map_or(0, |p| p as u32);
    Some(FrameSignals {
        // CreateTime comes from the process rows in `Mapped::with`.
        process: ProcessKey {
            pid,
            create_time: 0,
        },
        // SG4-F24: a stored rate outside 0 to MAX_FRAME_FPS, or a negative p99, is not used; nor is a fallback
        // rate from the median above MAX_FRAME_FPS (R3-F02).
        fps: v
            .cpu(CpuField::FrameFps)
            .filter(|f| (0.0..=perfy_model::metrics::MAX_FRAME_FPS).contains(f))
            .or(Some(1.0 / p50).filter(|f| *f <= perfy_model::metrics::MAX_FRAME_FPS)),
        frame_ms: Some(p50 * 1000.0),
        frame_p99_ms: ms(CpuField::FrameP99),
        cpu_busy_ms: ms(CpuField::FrameCpuBusy),
        gpu_busy_ms: ms(CpuField::FrameGpuBusy),
        cpu_wait_ms: ms(CpuField::FrameCpuWait),
        sync_interval: v
            .cpu(CpuField::FrameSync)
            .filter(|s| (0.0..=4.0).contains(s))
            .map(|s| s as u32),
        // A code outside PresentMon's 0-7 (metrics.md) or not whole is not used.
        present_mode: v
            .cpu(CpuField::FrameMode)
            .filter(|m| (0.0..=7.0).contains(m) && m.fract() == 0.0)
            .map(|m| m as u8),
        dropped: v.cpu(CpuField::FrameDropped).filter(|d| *d >= 0.0),
    })
}

/// One second mapped from its series; [`Mapped::with`] adds the process data.
#[derive(Debug, Clone, PartialEq)]
pub struct Mapped {
    input: SecondInput,
    /// `gpu.proc.*`: (adapter, PID, local bytes, non-local bytes), joined with the process rows in
    /// [`Mapped::with`].
    gpu_memory: Vec<(usize, u32, u64, u64)>,
    /// `cpu.thread.max_busy` and `cpu.thread.saturated`.
    thread: Option<f64>,
    saturated: Option<u32>,
}

impl Mapped {
    pub fn t(&self) -> Timestamp {
        self.input.t
    }

    /// The input of the second with its stored process data (`None`: the store keeps none for it, for
    /// example an IDLE second thinned away): the process list, the "other" bucket, the VM's commit and working
    /// set, and the owner of the busiest thread. Pure: it may be called twice.
    pub fn with(&self, procs: Option<&ProcSecond>) -> SecondInput {
        let mut input = self.input.clone();
        let vm: Option<(u64, u64)> = procs.map(|p| {
            p.rows
                .iter()
                .filter(|r| crate::workload::is_vm_process(&r.image))
                .fold((0u64, 0u64), |(private, ws), r| {
                    (
                        private.saturating_add(mib_bytes(r.private_bytes)),
                        ws.saturating_add(mib_bytes(r.working_set)),
                    )
                })
        });
        input.mem.vm_commit_bytes = vm.map(|(p, _)| p);
        input.mem.vm_working_set_bytes = vm.map(|(_, w)| w);
        let (mut processes, other) = processes(self.thread, self.saturated, procs);
        // GPU memory (AI.1): the instance of each `gpu.proc.*` PID created last among the second's rows.
        if let Some(list) = processes.as_mut() {
            for &(adapter, pid, local, nonlocal) in &self.gpu_memory {
                if let Some(p) = list
                    .iter_mut()
                    .filter(|p| p.key.pid == pid)
                    .max_by_key(|p| p.key.create_time)
                {
                    p.gpu_memory.push(ProcessGpuMemory {
                        adapter,
                        local_bytes: local,
                        nonlocal_bytes: nonlocal,
                    });
                }
            }
        }
        // The presenting process: the instance of `frame.pid` created last among the second's rows.
        if let Some(f) = input.frames.as_mut()
            && f.process.pid != 0
        {
            f.process.create_time = processes
                .iter()
                .flatten()
                .filter(|p| p.key.pid == f.process.pid)
                .map(|p| p.key.create_time)
                .max()
                .unwrap_or(0);
        }
        // The foreground (M8.13): the stored foreground row, when the second has its rows.
        input.session.foreground = procs.and_then(|p| p.foreground).and_then(|(pid, ct)| {
            let key = ProcessKey {
                pid: u32::try_from(pid).ok()?,
                create_time: ct,
            };
            processes
                .iter()
                .flatten()
                .any(|p| p.key == key)
                .then_some(key)
        });
        input.processes = processes;
        input.other = other;
        input
    }
}

/// The process list of a second, and the "other" bucket.
fn processes(
    t: Option<f64>,
    k: Option<u32>,
    procs: Option<&ProcSecond>,
) -> (Option<Vec<ProcessSample>>, Option<OtherProcesses>) {
    let mut list: Vec<ProcessSample> = Vec::new();
    if let Some(p) = procs {
        let mut rows: Vec<&ProcRowIn> = p.rows.iter().collect();
        rows.sort_by_key(|r| (r.pid, r.create_time));
        for r in &rows {
            let Ok(pid) = u32::try_from(r.pid) else {
                continue;
            };
            // The parent: the parent PID's row created last at or before the child.
            let parent = rows
                .iter()
                .filter(|q| {
                    q.pid == r.parent_pid && q.create_time <= r.create_time && q.pid != r.pid
                })
                .max_by_key(|q| q.create_time)
                .and_then(|q| {
                    Some(ProcessKey {
                        pid: u32::try_from(q.pid).ok()?,
                        create_time: q.create_time,
                    })
                });
            let io = match (kib_bytes(r.io_read), kib_bytes(r.io_write)) {
                (None, None) => 0.0,
                (a, b) => a.unwrap_or(0.0) + b.unwrap_or(0.0),
            };
            list.push(ProcessSample {
                key: ProcessKey {
                    pid,
                    create_time: r.create_time,
                },
                parent,
                image: r.image.clone(),
                cpu: r
                    .cpu_time
                    .map_or(0.0, |c| c.max(0) as f64 / HUNDRED_NS_PER_S),
                saturated_threads: 0,
                top_thread: None,
                private_bytes: mib_bytes(r.private_bytes),
                io_bytes_per_s: io,
                gpu: r
                    .gpu
                    .map(|g| ProcessGpu {
                        adapter: ANY_ADAPTER,
                        util_3d: g[0].max(0) as f64 / GPU_LSB_PER_UNIT,
                        util_compute: g[1].max(0) as f64 / GPU_LSB_PER_UNIT,
                        util_video_codec: g[2].max(0) as f64 / GPU_LSB_PER_UNIT,
                        local_bytes: 0,
                        nonlocal_bytes: 0,
                    })
                    .into_iter()
                    .collect(),
                // Joined from `gpu.proc.*` in `Mapped::with`.
                gpu_memory: Vec::new(),
                // DEC-99 item 4: `perfy run` tags its process tree BUILD; DEC-172: RENDER for `--workload render`.
                label: r.in_run.then_some(if r.run_render {
                    crate::workload::Workload::Render
                } else {
                    crate::workload::Workload::Build
                }),
            });
        }
    }
    if let Some(t) = t {
        // The owner of the busiest thread: the row with the most CPU among those using at least t CPUs.
        let owner = list
            .iter_mut()
            .filter(|p| p.key.pid != 0 && p.cpu + 1e-9 >= t)
            .max_by(|a, b| a.cpu.total_cmp(&b.cpu).then(b.key.cmp(&a.key)));
        let thread = ThreadSample { tid: 0, busy: t };
        match owner {
            Some(p) => {
                p.top_thread = Some(thread);
                p.saturated_threads = k.unwrap_or(0);
            }
            None => list.push(ProcessSample {
                top_thread: Some(thread),
                saturated_threads: k.unwrap_or(0),
                ..ProcessSample::default()
            }),
        }
    }
    let other = procs.map(|p| OtherProcesses {
        processes: u32::try_from(p.other.processes.max(0)).unwrap_or(u32::MAX),
        cpu: p.other.cpu_time.max(0) as f64 / HUNDRED_NS_PER_S,
        private_bytes: mib_bytes(p.other.private_bytes),
        io_bytes_per_s: p.other.io_bytes.max(0) as f64 * KIB,
    });
    let any = procs.is_some() || t.is_some();
    (any.then_some(list), other)
}

#[cfg(test)]
#[path = "mapper_tests.rs"]
mod tests;
