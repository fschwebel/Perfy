//! What the advisor reads: the latest inventory snapshot, its change events, summary telemetry from the store,
//! the platform facts and "now". The caller builds these from the store (`InventoryChange` events, kind 6;
//! series of docs/design/metrics.md); the advisor never reads the clock or the store itself.

use super::facts::PlatformFacts;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;

/// One inventory change event (`InventoryChange`): a key added (`old` empty), removed (`new` empty) or changed;
/// `at` is when the newer snapshot was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeEvent {
    pub at: Timestamp,
    pub key: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// A process and the private bytes it held (`ProcessRow::private_bytes`, stored in MiB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitHolder {
    /// Image name only (no path).
    pub image: String,
    pub bytes: u64,
}

/// The seconds of the window in which a known stress tool ran (`perfy_analyze::workload::is_stress_tool`:
/// OCCT, Prime95 and the like). They are left out of the typical peak and of `commit_high_seconds`: a stress
/// test commits memory on purpose (DEC-142).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StressCommit {
    /// The highest commit of such a second.
    pub commit_bytes: u64,
    /// Such seconds with commit at 90 % of the limit or more.
    pub high_seconds: u64,
    /// The stress-tool process that held the most private bytes in the second of `commit_bytes`.
    pub tool: CommitHolder,
}

/// Memory and commit statistics over a window of stored seconds (series `mem.total`, `mem.available`,
/// `mem.commit`, `mem.commit.limit`, `mem.pagefile.usage`; process rows for the stress-tool seconds).
#[derive(Debug, Clone, PartialEq)]
pub struct MemorySummary {
    pub from: Timestamp,
    pub to: Timestamp,
    /// Seconds with memory data in the window.
    pub seconds: u64,
    /// Physical memory visible to Windows: the latest `mem.total` reading of the window (LC-07).
    pub ram_bytes: u64,
    /// The typical commit peak (DEC-142): the second-highest of the daily (UTC) peaks of the window, the
    /// highest when only one day has data, with seconds of a running stress tool left out; and the
    /// `mem.commit.limit` of the same second. 0 when every second had a stress tool running.
    pub commit_peak_bytes: u64,
    pub commit_limit_at_peak_bytes: u64,
    /// Days that gave a peak (with data, and no stress tool for the whole day).
    pub peak_days: u32,
    /// Days with data whose peak is not known (N4-COL-01, BC-2686): a bound of process-row reads left a peak
    /// candidate unchecked, so whether a stress tool ran then is not known. The typical peak of two or more other
    /// days is then a lower bound: it can show that the pressure recurs, never that it does not. With one other day
    /// it is that day's peak, which may be the one extreme day (N4-DSR-F-02, BC-950), so it shows neither.
    pub peak_days_not_checked: u32,
    /// The process with the most private bytes in the second of the typical peak, when process rows exist.
    pub peak_holder: Option<CommitHolder>,
    /// Seconds with commit ≥ 90 % of the limit (`commit_high`, [PAL]), stress-tool seconds left out.
    pub commit_high_seconds: u64,
    /// Of [`MemorySummary::commit_high_seconds`], those whose hour no stress-tool check covered (a bound of
    /// process-row reads; N4-DSR-F-01, BC-2730): whether a stress tool ran then is not known, so D4's 60 s do not
    /// rest on them.
    pub commit_high_not_checked: u64,
    /// The stress-tool seconds that were left out; `None` when no stress tool ran.
    pub stress: Option<StressCommit>,
    /// Lowest `mem.available`; `None` without a usable sample (H1-15: no data is not "plenty available").
    pub available_min_bytes: Option<u64>,
    /// Seconds with available memory below 10 % of RAM (physical pressure, advisor.md §6.2).
    pub physical_pressure_seconds: u64,
    /// Highest `mem.pagefile.usage` (0 to 1).
    pub pagefile_usage_peak: Option<f64>,
}

/// The health protocol a disk's counters come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiskProtocol {
    Ata,
    Nvme,
}

/// The first and the latest value of a lifetime counter in the stored window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterSpan {
    pub first: u64,
    pub first_at: Timestamp,
    pub last: u64,
    pub last_at: Timestamp,
}

/// One physical disk: its model (from the entity key `disk/<model>/<serial>`; the serial is never passed) and
/// its link-error counter (`disk.crc_errors`, ATA only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskSummary {
    pub model: String,
    pub protocol: DiskProtocol,
    pub crc_errors: Option<CounterSpan>,
}

/// The kind of the interface that carried most traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkKind {
    WiFi,
    Ethernet,
    Other,
}

/// Network statistics over a window (`net.rx`, `net.tx`, `net.wifi.rssi`; classifier tags `wifi_degraded` and
/// `wan_bound`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetworkSummary {
    pub from: Timestamp,
    pub to: Timestamp,
    pub primary: LinkKind,
    /// Median RSSI of the Wi-Fi interface, dBm.
    pub wifi_rssi_median_dbm: Option<i32>,
    /// NET episodes tagged `wifi_degraded` and `wan_bound`; `None` while classifier episodes are not stored.
    pub wifi_degraded_episodes: Option<u32>,
    pub wan_bound_episodes: Option<u32>,
}

/// The System-log providers the stability watch reads (advisor.md §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogProvider {
    /// `Microsoft-Windows-WHEA-Logger`: events 17, 18, 19 and 47.
    WheaLogger,
    /// `Microsoft-Windows-Kernel-Power`: event 41.
    KernelPower,
    /// `BugCheck`: event 1001.
    BugCheck,
}

impl LogProvider {
    pub fn name(self) -> &'static str {
        match self {
            LogProvider::WheaLogger => "WHEA-Logger",
            LogProvider::KernelPower => "Kernel-Power",
            LogProvider::BugCheck => "BugCheck",
        }
    }

    /// Whether event `id` of this provider counts for the stability watch.
    pub fn counts(self, id: u32) -> bool {
        match self {
            LogProvider::WheaLogger => matches!(id, 17 | 18 | 19 | 47),
            LogProvider::KernelPower => id == 41,
            LogProvider::BugCheck => id == 1001,
        }
    }
}

/// One System-log event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SystemLogEvent {
    pub at: Timestamp,
    pub provider: LogProvider,
    pub id: u32,
}

/// The SoC voltage over a window of stored seconds (series `cpu.voltage.soc` of the `rmsdk` source), usable
/// samples only (BC-591).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SocVoltageSummary {
    pub from: Timestamp,
    pub to: Timestamp,
    /// Seconds with a usable sample in the window.
    pub seconds: u64,
    /// Highest usable value, in volts.
    pub peak_volts: f64,
    /// When the highest usable value was read.
    pub peak_at: Timestamp,
    /// Highest usable value over the last [`SOC_RECENT_HOURS`] hours of the window; `None` without a usable
    /// sample there (the current state is then unknown).
    pub recent_peak_volts: Option<f64>,
}

/// Hours at the end of the window that tell whether a SoC voltage peak is still current (BC-590).
pub const SOC_RECENT_HOURS: i64 = 24;

/// One UTC day of one drive for the SSD fill rule (D11, SSD-FILL): how full it was and how fast its long writes ran.
#[derive(Debug, Clone, PartialEq)]
pub struct DriveDay {
    /// The start of the UTC day.
    pub day: Timestamp,
    /// The highest used share of the drive's volumes that day (0 to 1); `None` when not recorded.
    pub fill: Option<f64>,
    /// The mean write rate, in B/s, of each minute of the day's long writes (`disk.write.bytes`: every second of
    /// the minute at [`LONG_WRITE_MIN_BPS`] or more, in a run of at least [`LONG_WRITE_RUN_MINUTES`] such minutes).
    pub long_write_rates: Vec<f64>,
}

/// D11: a minute is part of a long write when every second of it wrote at least this rate (B/s) [P].
pub const LONG_WRITE_MIN_BPS: f64 = 50e6;
/// D11: a long write lasts at least this many consecutive such minutes [P].
pub const LONG_WRITE_RUN_MINUTES: u32 = 2;

/// The write history of one physical disk with a `disk.write.bytes` series: its model (from the entity key
/// `disk/<model>/<serial>`; the serial is never passed) and its days, in any order. One per disk entity: two disks
/// of one model are two entries.
#[derive(Debug, Clone, PartialEq)]
pub struct DriveWrites {
    pub model: String,
    pub days: Vec<DriveDay>,
}

/// Summary telemetry; `None` (or empty) where the store has no data or the source does not exist yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Telemetry {
    pub memory: Option<MemorySummary>,
    pub soc_voltage: Option<SocVoltageSummary>,
    pub disks: Vec<DiskSummary>,
    /// The drives with a stored write rate (D11); empty when none.
    pub drive_writes: Vec<DriveWrites>,
    pub network: Option<NetworkSummary>,
    /// `None`: the System log is not read (no source); `Some(vec![])`: read, no event.
    pub system_log: Option<Vec<SystemLogEvent>>,
    /// What the stored labels say about the workloads that day-0 steps name (H1-22); `None`: no labels read.
    pub workload_use: Option<WorkloadUse>,
}

/// Labelled seconds of the telemetry window that tell whether a day-0 step applies (H1-07, H1-22): D4 names WSL and
/// local language models only for a user who runs them, and never advises a lower WSL cap while the VM is at its cap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkloadUse {
    /// Seconds labelled with the AI workload (an inference runtime ran).
    pub ai_seconds: u64,
    /// Seconds labelled with the VM workload (`vmmem`: the WSL2 or another Hyper-V virtual machine).
    pub vm_seconds: u64,
    /// Seconds tagged `vm_at_cap` (the VM's working set at its memory cap).
    pub vm_at_cap_seconds: u64,
}

/// The integrated GPU's 3D use over the telemetry window (D12, cpu-support.md §7.2): the `gpu.util.3d` samples of
/// the adapter whose `gpu.<i>.kind` is `integrated`, taken while the machine was in use (not idle).
#[derive(Debug, Clone, PartialEq)]
pub struct IgpuUse {
    /// The adapter's inventory index (`gpu.<i>`), as written.
    pub gpu: String,
    pub from: Timestamp,
    pub to: Timestamp,
    /// Seconds of the window with a sample of the adapter while the machine was in use.
    pub active_seconds: u64,
    /// The mean of those samples (0 to 1).
    pub mean_3d: f64,
}

impl IgpuUse {
    /// Whether the summary can be a reading: a share from 0 to 1 over a window that does not run backwards.
    pub fn usable(&self) -> bool {
        self.mean_3d.is_finite() && (0.0..=1.0).contains(&self.mean_3d) && self.from <= self.to
    }

    /// The window in whole days, rounded up (at least 1).
    pub fn days(&self) -> usize {
        let span = self.to.micros().saturating_sub(self.from.micros()).max(0);
        let days = u64::try_from(span)
            .unwrap_or(0)
            .div_ceil(86_400_000_000)
            .max(1);
        usize::try_from(days).unwrap_or(usize::MAX)
    }
}

/// Intel power limits read through the broker (D14, cpu-support.md §4.3): the latest `cpu.pl1.limit`,
/// `cpu.pl2.limit` and `cpu.pl1.time` of the window and the seconds with a `cpu.throttle` sample (the broker read
/// the processor's package registers). A limit is absent when it was not read or when the processor reports it
/// disabled; the two cannot be told apart, so an absent limit is never read as "no limit".
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PowerLimitSummary {
    pub from: Timestamp,
    pub to: Timestamp,
    pub throttle_seconds: u64,
    pub pl1_w: Option<f64>,
    pub pl2_w: Option<f64>,
    pub tau_s: Option<f64>,
}

impl PowerLimitSummary {
    /// Whether the broker recorded anything in the window.
    pub fn has_data(&self) -> bool {
        self.throttle_seconds > 0 || self.pl1_w.is_some() || self.pl2_w.is_some()
    }
}

/// The CPU-family telemetry of the day-0 rules D12 and D14 (CS-C3), passed with [`super::evaluate_with`] (the
/// collector reads it from the store, `perfy-collector` `advice_cpu`); empty: not recorded.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CpuTelemetry {
    pub igpu_use: Vec<IgpuUse>,
    pub power_limits: Option<PowerLimitSummary>,
}

/// Everything one evaluation reads.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub now: Timestamp,
    pub inventory: Option<&'a Snapshot>,
    pub changes: &'a [ChangeEvent],
    pub telemetry: &'a Telemetry,
    pub facts: &'a PlatformFacts,
}
