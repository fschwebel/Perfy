//! The metric catalogue: every metric name Perfy stores, with its entity forms, unit, kind, resolution, source
//! and provider (docs/design/metrics.md, whose table is generated from [`METRICS`]).
//!
//! One row per (metric, source): a series is `UNIQUE(metric, entity, source)`, and two sources of one metric
//! may differ in resolution (each keeps its native LSB when it is coarser than the storage table), never in
//! unit or kind. Metric names are append-only: a row may be added or move from planned to implemented; a
//! published name, unit or kind is never changed. A series keeps its resolution too: a store refuses one whose
//! resolution differs from the stored one (`CatalogueError::Conflict` of perfy-store's catalogue, storage.md §4).
//!
//! Providers, replay scenarios and fixtures describe their series through this table ([`check`], [`desc`]),
//! so a name, unit or resolution cannot drift between them.

use crate::frame::SampleFlags;
use crate::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use crate::units::{Resolution, Unit};
use std::fmt;

/// The shape of entity key a metric is stored on (docs/design/sensors.md §15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntityForm {
    /// `sys`: the whole machine.
    Sys,
    /// `mem`: system memory.
    Mem,
    /// `cpu/pkgP`.
    CpuPackage,
    /// `cpu/pkgP/ccdC`.
    CpuCcd,
    /// `cpu/pkgP/ccdC/coreK`.
    CpuCore,
    /// `cpu/pkgP/ccdC/coreK/lpN`.
    CpuLogical,
    /// `gpu/<PnP instance id>`.
    Gpu,
    /// `disk/<model>/<serial>`.
    Disk,
    /// `net/<interface GUID>`.
    Net,
    /// `chip/<name>`.
    Chip,
}

impl EntityForm {
    /// Short label used in the catalogue table.
    pub const fn label(self) -> &'static str {
        match self {
            EntityForm::Sys => "sys",
            EntityForm::Mem => "mem",
            EntityForm::CpuPackage => "pkg",
            EntityForm::CpuCcd => "ccd",
            EntityForm::CpuCore => "core",
            EntityForm::CpuLogical => "lp",
            EntityForm::Gpu => "gpu",
            EntityForm::Disk => "disk",
            EntityForm::Net => "net",
            EntityForm::Chip => "chip",
        }
    }

    /// The key grammar of this form.
    pub const fn pattern(self) -> &'static str {
        match self {
            EntityForm::Sys => "sys",
            EntityForm::Mem => "mem",
            EntityForm::CpuPackage => "cpu/pkgP",
            EntityForm::CpuCcd => "cpu/pkgP/ccdC",
            EntityForm::CpuCore => "cpu/pkgP/ccdC/coreK",
            EntityForm::CpuLogical => "cpu/pkgP/ccdC/coreK/lpN",
            EntityForm::Gpu => "gpu/<PnP instance id>",
            EntityForm::Disk => "disk/<model>/<serial>",
            EntityForm::Net => "net/<interface GUID>",
            EntityForm::Chip => "chip/<name>",
        }
    }

    pub const ALL: [EntityForm; 10] = [
        EntityForm::Sys,
        EntityForm::Mem,
        EntityForm::CpuPackage,
        EntityForm::CpuCcd,
        EntityForm::CpuCore,
        EntityForm::CpuLogical,
        EntityForm::Gpu,
        EntityForm::Disk,
        EntityForm::Net,
        EntityForm::Chip,
    ];

    /// The form of a key (keys are canonical, so the kind and the number of parts decide it).
    pub fn of(key: &EntityKey) -> Option<EntityForm> {
        let parts = key.as_str().split('/').count();
        Some(match (key.kind(), parts) {
            ("sys", 1) => EntityForm::Sys,
            ("mem", 1) => EntityForm::Mem,
            ("cpu", 2) => EntityForm::CpuPackage,
            ("cpu", 3) => EntityForm::CpuCcd,
            ("cpu", 4) => EntityForm::CpuCore,
            ("cpu", 5) => EntityForm::CpuLogical,
            ("gpu", 2) => EntityForm::Gpu,
            ("disk", 3) => EntityForm::Disk,
            ("net", 2) => EntityForm::Net,
            ("chip", 2) => EntityForm::Chip,
            _ => return None,
        })
    }
}

/// Whether the source of a row is written by a provider today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Written by a provider since this milestone.
    Implemented(&'static str),
    /// Named ahead of its provider (used by replay scenarios and fixtures); the provider lands in this milestone.
    Planned(&'static str),
}

/// One catalogue row: a metric as written by one source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MetricSpec {
    pub metric: &'static str,
    pub entities: &'static [EntityForm],
    pub unit: Unit,
    pub kind: SeriesKind,
    /// Value of one LSB in the unit: max(sensor LSB, storage.md §9 step).
    pub resolution: f64,
    pub source: &'static str,
    /// The provider writing it (module of `perfy_collect::providers`, or the planned component).
    pub provider: &'static str,
    pub status: Status,
    /// What is measured, in a few words.
    pub meaning: &'static str,
}

use EntityForm::{Chip, CpuCcd, CpuCore, CpuLogical, CpuPackage, Disk, Gpu, Mem, Net, Sys};
use SeriesKind::{Delta, Gauge, State};
use Status::{Implemented, Planned};

/// Resolutions of storage.md §9, in the series unit.
const RATIO: f64 = 1e-3;
const CLOCK: f64 = 1e6;
const POWER: f64 = 0.1;
const ENERGY: f64 = 1e-3;
const MIB: f64 = 1_048_576.0;
const KIB_S: f64 = 1024.0;
/// Link speeds: 1 kbit/s.
const LINK: f64 = 125.0;
const TEMP: f64 = 0.1;
/// Display refresh rates (item 406): 0.01 Hz, the step of the frame rate (`frame.fps`) they are compared with; it holds
/// 59.94 Hz and 143.86 Hz to within 0.005 Hz.
const REFRESH: f64 = 0.01;

const LP_CCD_PKG: &[EntityForm] = &[CpuLogical, CpuCcd, CpuPackage];
const CCD_PKG: &[EntityForm] = &[CpuCcd, CpuPackage];
const CORE_CCD_PKG: &[EntityForm] = &[CpuCore, CpuCcd, CpuPackage];

/// A frame-timing row: entity `sys`, source `presentmon`, provider `frametiming`, implemented at M8.
const fn frame(
    metric: &'static str,
    unit: Unit,
    kind: SeriesKind,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        &[Sys],
        unit,
        kind,
        resolution,
        "presentmon",
        "frametiming",
        Implemented("M8"),
        meaning,
    )
}

#[allow(clippy::too_many_arguments)]
const fn row(
    metric: &'static str,
    entities: &'static [EntityForm],
    unit: Unit,
    kind: SeriesKind,
    resolution: f64,
    source: &'static str,
    provider: &'static str,
    status: Status,
    meaning: &'static str,
) -> MetricSpec {
    MetricSpec {
        metric,
        entities,
        unit,
        kind,
        resolution,
        source,
        provider,
        status,
        meaning,
    }
}

/// Per-second labels written by the collector's online classifier (analytics.md §11.1, M6b).
const fn label(
    metric: &'static str,
    entities: &'static [EntityForm],
    unit: Unit,
    kind: SeriesKind,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        entities,
        unit,
        kind,
        resolution,
        "analytics",
        "analytics",
        Implemented("M6b"),
        meaning,
    )
}

/// CPU load and clocks (`providers::cpu`, sensors.md §3.1).
const fn cpu(
    metric: &'static str,
    entities: &'static [EntityForm],
    unit: Unit,
    kind: SeriesKind,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        entities,
        unit,
        kind,
        resolution,
        "pdh-cpu",
        "cpu",
        Implemented("M2a"),
        meaning,
    )
}

/// CPU power (`providers::power`, sensors.md §3.3).
const fn emi(
    metric: &'static str,
    entities: &'static [EntityForm],
    unit: Unit,
    kind: SeriesKind,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        entities,
        unit,
        kind,
        resolution,
        "emi",
        "power",
        Implemented("M2a"),
        meaning,
    )
}

/// Ryzen Master SDK values on the package (the collector's broker client, M4b).
const fn rm(
    metric: &'static str,
    unit: Unit,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        &[CpuPackage],
        unit,
        Gauge,
        resolution,
        "rmsdk",
        "broker client",
        Implemented("M4b"),
        meaning,
    )
}

/// Board, CPU and DIMM sensors of the broker's PawnIO helper (the collector's broker client, M9; sensors.md §10).
/// Entities: `cpu/pkg0`, `cpu/pkg0/ccdC`, and `chip/<chip>.<input>` (`chip/nct6687d-r.temp0`,
/// `chip/spd5118-51`; sensors.md §15).
const fn pawnio(
    metric: &'static str,
    entities: &'static [EntityForm],
    unit: Unit,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        entities,
        unit,
        Gauge,
        resolution,
        "pawnio",
        "broker client",
        Implemented("M9"),
        meaning,
    )
}

/// AMD GPU sensors read by the agent through ADLX and written by the collector's `adlx` provider (M4a.3,
/// sensors.md §5.4), all on `gpu`.
const fn adlx(
    metric: &'static str,
    unit: Unit,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        &[Gpu],
        unit,
        Gauge,
        resolution,
        "adlx",
        "agent ADLX",
        Implemented("M4a"),
        meaning,
    )
}

/// NVIDIA GPU sensors read by the agent through NVML and written by the collector's `nvml` provider (CP.1,
/// sensors.md §5.7), all on `gpu`.
const fn nvml(
    metric: &'static str,
    unit: Unit,
    kind: SeriesKind,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        &[Gpu],
        unit,
        kind,
        resolution,
        "nvml",
        "agent NVML",
        Implemented("CP.1"),
        meaning,
    )
}

/// Memory (`providers::memory`, sensors.md §4.1), all on `mem`.
const fn mem(
    metric: &'static str,
    unit: Unit,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        &[Mem],
        unit,
        Gauge,
        resolution,
        "pdh-mem",
        "memory",
        Implemented("M2a"),
        meaning,
    )
}

/// System-wide values of the process snapshot (`providers::process`, sensors.md §4.2).
const fn nt(
    metric: &'static str,
    entity: EntityForm,
    unit: Unit,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    let entities: &'static [EntityForm] = match entity {
        EntityForm::Mem => &[Mem],
        _ => &[Sys],
    };
    row(
        metric,
        entities,
        unit,
        Gauge,
        resolution,
        "nt-proc",
        "process",
        Implemented("M2a"),
        meaning,
    )
}

/// GPU engines and memory (`providers::gpu::factory`, sensors.md §5.2).
const fn gpu(
    metric: &'static str,
    unit: Unit,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        &[Gpu],
        unit,
        Gauge,
        resolution,
        "pdh",
        "gpu",
        Implemented("M2b"),
        meaning,
    )
}

/// Disk throughput and latency (`providers::disk`, sensors.md §6.1).
const fn disk(
    metric: &'static str,
    unit: Unit,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        &[Disk],
        unit,
        Gauge,
        resolution,
        "pdh",
        "disk",
        Implemented("M2b"),
        meaning,
    )
}

/// Disk health (`providers::disk_health`, sensors.md §6.2).
const fn health(
    metric: &'static str,
    unit: Unit,
    resolution: f64,
    kind: SeriesKind,
    source: &'static str,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        &[Disk],
        unit,
        kind,
        resolution,
        source,
        "disk_health",
        Implemented("M2b"),
        meaning,
    )
}

/// Network interfaces (`providers::net::factory`, sensors.md §7).
const fn net(
    metric: &'static str,
    unit: Unit,
    kind: SeriesKind,
    resolution: f64,
    meaning: &'static str,
) -> MetricSpec {
    row(
        metric,
        &[Net],
        unit,
        kind,
        resolution,
        "iphlp",
        "net",
        Implemented("M2b"),
        meaning,
    )
}

/// Highest `frame.fps` kept (SG4-F24): 0.1 ms per frame, far above any display; PresentMon output that gives
/// more (crafted intervals near 0) is clamped to it, and a stored value above it is not used.
pub const MAX_FRAME_FPS: f64 = 10_000.0;

/// The plausible refresh rates of a display, Hz (item 406, `session.display.refresh`). The collector's agent hub keeps
/// the agent's report only inside this range and drops and counts any other value, as it does a GPU value it rejects.
/// Lower bound 1 Hz: 0 Hz and below are no rate, and every real mode lies far above (the slowest common video rate is
/// film's 23.976 Hz). Upper bound 10 000 Hz: ten times the fastest mode of a monitor sold in 2026 (1 000 Hz at 1080p,
/// LG UltraGear 25G590B; Notebookcheck, 2026-05-19), DEC-217's tenfold margin over the highest setting found, so a
/// faster monitor of the next years still reads; it is also [`MAX_FRAME_FPS`], the highest frame rate the store
/// keeps, against which a refresh rate is compared. A failed read's garbage lies outside (a ratio of 2^32 - 1 to 1
/// is 4.3e9 Hz).
pub const REFRESH_RANGE: Plausible = Plausible {
    min: 1.0,
    max: MAX_FRAME_FPS,
};

/// The indices a display can have in the inventory's display list (item 466, `session.display.index`): 0, the primary
/// display (`display.0`), to 15, as the agent's report lists at most 16 connected displays (`perfy_wire::agent::
/// MAX_DISPLAYS`). A stored index is a whole number in this range; any other value is no display.
pub const DISPLAY_INDEX_RANGE: Plausible = Plausible {
    min: 0.0,
    max: 15.0,
};

/// The catalogue, grouped by domain. Append-only once the format is frozen (M2c).
#[rustfmt::skip]
pub const METRICS: &[MetricSpec] = &[
    // CPU load and clocks.
    cpu("cpu.busy", LP_CCD_PKG, Unit::Ratio, Gauge, RATIO, "`% Processor Time`; CCD and package: mean of their logical processors"),
    cpu("cpu.parked", &[CpuLogical], Unit::Count, State, 1.0, "parked flag from CPU sets (0 or 1)"),
    cpu("cpu.utility", CCD_PKG, Unit::Ratio, Gauge, RATIO, "`% Processor Utility`, mean"),
    cpu("cpu.privileged", CCD_PKG, Unit::Ratio, Gauge, RATIO, "`% Privileged Time`, mean"),
    cpu("cpu.dpc", CCD_PKG, Unit::Ratio, Gauge, RATIO, "`% DPC Time`, mean"),
    cpu("cpu.interrupt", CCD_PKG, Unit::Ratio, Gauge, RATIO, "`% Interrupt Time`, mean"),
    cpu("cpu.performance", CCD_PKG, Unit::Ratio, Gauge, RATIO, "`% Processor Performance`, mean"),
    cpu("cpu.freq.actual", CORE_CCD_PKG, Unit::Hertz, Gauge, CLOCK, "`Processor Frequency` × `% Processor Performance`; core: maximum of the SMT siblings; CCD and package: mean"),
    cpu("cpu.freq.effective", &[CpuCore], Unit::Hertz, Gauge, CLOCK, "maximum over the SMT siblings of actual frequency × busy"),
    // CPU power and energy.
    emi("cpu.power.package", &[CpuPackage], Unit::Watt, Gauge, POWER, "RAPL package power (not PPT)"),
    emi("cpu.power.core", &[CpuCore], Unit::Watt, Gauge, POWER, "RAPL core power"),
    emi("cpu.power.cores", CCD_PKG, Unit::Watt, Gauge, POWER, "sum of the RAPL core channels; without core channels (Intel) the package's PP0 channel"),
    emi("cpu.power.noncore", &[CpuPackage], Unit::Watt, Gauge, POWER, "package minus the sum of the cores (or PP0)"),
    emi("cpu.energy.package", &[CpuPackage], Unit::Joule, Delta, ENERGY, "RAPL package energy per tick (64-bit counter)"),
    emi("cpu.energy.core", &[CpuCore], Unit::Joule, Delta, ENERGY, "RAPL core energy per tick (64-bit counter)"),
    // Ryzen Master Monitoring SDK through the broker (`perfy-collector` broker client, sensors.md §3.4).
    rm("cpu.tctl", Unit::Celsius, 0.125, "Tctl (`dTemperature`; native LSB 0.125 °C)"),
    rm("cpu.ppt", Unit::Watt, POWER, "package power tracking (PPT) value"),
    rm("cpu.ppt.limit", Unit::Watt, POWER, "PPT limit"),
    rm("cpu.tdc", Unit::Ampere, 0.1, "VDD thermal design current (TDC) value"),
    rm("cpu.tdc.limit", Unit::Ampere, 0.1, "VDD TDC limit"),
    rm("cpu.edc", Unit::Ampere, 0.1, "VDD electrical design current (EDC) value"),
    rm("cpu.edc.limit", Unit::Ampere, 0.1, "VDD EDC limit"),
    rm("cpu.htc.limit", Unit::Celsius, TEMP, "hardware thermal control (cHTC) limit"),
    rm("cpu.voltage.core", Unit::Volt, 1e-3, "peak core voltage (`dPeakCoreVoltage`)"),
    rm("cpu.voltage.soc", Unit::Volt, 1e-3, "SoC voltage (`dSocVoltage`)"),
    // Board, CPU and DIMM sensors through the broker's PawnIO helper (M9, sensors.md §10).
    pawnio("cpu.tctl", &[CpuPackage], Unit::Celsius, 0.125, "Tctl from SMN `THM_TCON_CUR_TMP` (AMDFamily17; native LSB 0.125 °C)"),
    pawnio("cpu.temp.ccd", &[CpuCcd], Unit::Celsius, 0.125, "CCD temperature from SMN (AMDFamily17; Zen 5 desktop layout; native LSB 0.125 °C)"),
    pawnio("board.temp", &[Chip], Unit::Celsius, 0.5, "Super I/O temperature input `chip/nct6687d-r.tempN` (native LSB 0.5 °C; names in sensors.md §10.1)"),
    pawnio("board.voltage", &[Chip], Unit::Volt, 1e-3, "Super I/O voltage input `chip/nct6687d-r.vinN`, after the board's divider (sensors.md §10.1)"),
    pawnio("board.fan.speed", &[Chip], Unit::RevolutionsPerMinute, 1.0, "fan or pump speed `chip/nct6687d-r.fanN` (0 when stopped or absent)"),
    pawnio("board.fan.duty", &[Chip], Unit::Ratio, 0.004, "fan or pump duty `chip/nct6687d-r.fanN` as read, where page 1 holds it (Perfy never sets it; native LSB 1/255)"),
    // ACPI thermal zones (`providers::thermal_zone`, sensors.md §19): the sensor a zone reads is the firmware's choice.
    row("board.temp.zone", &[Chip], Unit::Celsius, Gauge, TEMP, "pdh-tz", "thermal zone", Implemented("241"), "ACPI thermal zone temperature `chip/acpitz:<zone>` (`High Precision Temperature` of `Thermal Zone Information`, tenths of a kelvin); which sensor a zone reads is not named"),
    pawnio("mem.dimm.temp", &[Chip], Unit::Celsius, 0.25, "DDR5 SPD5118 hub temperature `chip/spd5118-5X` (X: the SMBus address; native LSB 0.25 °C)"),
    // Intel and non-X3D Ryzen support (cpu-support.md §4.3). The `pawnio` rows stay planned: the helper's IntelMSR
    // lane and the collector's mapping are built, but the IntelMSR module has no pin, so no PC writes them.
    row("cpu.temp.package", &[CpuPackage], Unit::Celsius, Gauge, 1.0, "pawnio", "broker client", Planned("CS"), "Intel package temperature: TjMax minus the `IA32_PACKAGE_THERM_STATUS` readout (native LSB 1 °C)"),
    row("cpu.temp.core", &[CpuCore], Unit::Celsius, Gauge, 1.0, "pawnio", "broker client", Planned("CS"), "Intel core temperature: TjMax minus the `IA32_THERM_STATUS` readout, when valid (native LSB 1 °C)"),
    row("cpu.temp.limit", &[CpuPackage], Unit::Celsius, Gauge, 1.0, "pawnio", "broker client", Planned("CS"), "Intel temperature limit: TjMax minus the TCC offset (`MSR_TEMPERATURE_TARGET`)"),
    row("cpu.throttle", &[CpuPackage], Unit::Count, State, 1.0, "pawnio", "broker client", Planned("CS"), "Intel throttle reasons as a Perfy bitmask (cpu-support.md §4.3), OR of the package and every core in the tick"),
    row("cpu.pl1.limit", &[CpuPackage], Unit::Watt, Gauge, 0.125, "pawnio", "broker client", Planned("CS"), "Intel PL1 from `MSR_PKG_POWER_LIMIT`, when enabled"),
    row("cpu.pl2.limit", &[CpuPackage], Unit::Watt, Gauge, 0.125, "pawnio", "broker client", Planned("CS"), "Intel PL2 from `MSR_PKG_POWER_LIMIT`, when enabled"),
    row("cpu.pl1.time", &[CpuPackage], Unit::Second, Gauge, 1e-3, "pawnio", "broker client", Planned("CS"), "Intel PL1 time window (Tau) from `MSR_PKG_POWER_LIMIT`"),
    row("cpu.voltage.core", &[CpuCore], Unit::Volt, Gauge, 1e-3, "pawnio", "broker client", Planned("CS"), "Intel core VID from `IA32_PERF_STATUS` (decoding unverified)"),
    row("cpu.power.graphics", &[CpuPackage], Unit::Watt, Gauge, POWER, "emi", "power", Implemented("CS"), "Intel RAPL PP1 (integrated graphics) power (channel seen on a Core i5-8250U, check T1)"),
    row("cpu.energy.graphics", &[CpuPackage], Unit::Joule, Delta, ENERGY, "emi", "power", Implemented("CS"), "Intel RAPL PP1 energy per tick"),
    row("cpu.power.dram", &[CpuPackage], Unit::Watt, Gauge, POWER, "emi", "power", Implemented("CS"), "Intel RAPL DRAM (memory) power (channel seen on a Core i5-8250U, check T1; laptop parts may model it)"),
    row("cpu.energy.dram", &[CpuPackage], Unit::Joule, Delta, ENERGY, "emi", "power", Implemented("CS"), "Intel RAPL DRAM energy per tick"),
    row("cpu.performance.limit", &[CpuPackage], Unit::Ratio, Gauge, RATIO, "pdh-cpu", "cpu", Implemented("CS"), "`% Performance Limit`, minimum over the logical processors"),
    row("cpu.performance.limit.flags", &[CpuPackage], Unit::Count, State, 1.0, "pdh-cpu", "cpu", Implemented("CS"), "`Performance Limit Flags`, OR over the logical processors (bits undocumented)"),
    // The NZXT Kraken cooler through the agent (M9.9, sensors.md §11): its status reports, read passively.
    row("cooler.temp.coolant", &[Chip], Unit::Celsius, Gauge, TEMP, "kraken", "agent cooler", Implemented("M9"), "coolant temperature `chip/kraken` (native LSB 0.1 °C)"),
    row("cooler.pump.speed", &[Chip], Unit::RevolutionsPerMinute, Gauge, 1.0, "kraken", "agent cooler", Implemented("M9"), "pump speed `chip/kraken`"),
    row("cooler.pump.duty", &[Chip], Unit::Ratio, Gauge, 0.01, "kraken", "agent cooler", Implemented("M9"), "pump duty `chip/kraken` as read (Perfy never sets it; native LSB 1 %)"),
    row("cooler.fan.speed", &[Chip], Unit::RevolutionsPerMinute, Gauge, 1.0, "kraken", "agent cooler", Implemented("M9"), "radiator fan speed `chip/kraken`"),
    row("cooler.fan.duty", &[Chip], Unit::Ratio, Gauge, 0.01, "kraken", "agent cooler", Implemented("M9"), "radiator fan duty `chip/kraken` as read (native LSB 1 %)"),
    // Memory.
    mem("mem.total", Unit::Byte, MIB, "physical memory visible to Windows (`GlobalMemoryStatusEx`)"),
    mem("mem.available", Unit::Byte, MIB, "`Available Bytes`"),
    mem("mem.used", Unit::Byte, MIB, "total minus available"),
    mem("mem.commit", Unit::Byte, MIB, "`Committed Bytes`"),
    mem("mem.commit.limit", Unit::Byte, MIB, "`Commit Limit`"),
    mem("mem.standby", Unit::Byte, MIB, "sum of the three Standby Cache counters"),
    mem("mem.modified", Unit::Byte, MIB, "`Modified Page List Bytes`"),
    mem("mem.free", Unit::Byte, MIB, "`Free & Zero Page List Bytes`"),
    mem("mem.standby.lifetime", Unit::Second, 1.0, "`Long-Term Average Standby Cache Lifetime (s)`"),
    mem("mem.pagefile.usage", Unit::Ratio, RATIO, "`Paging File(_Total)\\% Usage`"),
    mem("mem.page_faults", Unit::PerSecond, 1.0, "`Page Faults/sec`"),
    mem("mem.pages_input", Unit::PerSecond, 1.0, "`Pages Input/sec` (hard page-ins)"),
    mem("mem.pages_output", Unit::PerSecond, 1.0, "`Pages Output/sec`"),
    mem("mem.repurposed", Unit::PerSecond, 1.0, "`Transition Pages RePurposed/sec`"),
    // Process snapshot (NtQSI classes 2 and 5).
    nt("proc.count", Sys, Unit::Count, 1.0, "processes, without the idle process"),
    nt("proc.threads", Sys, Unit::Count, 1.0, "threads, without the idle process"),
    nt("proc.handles", Sys, Unit::Count, 1.0, "open handles"),
    nt("cpu.queue.ready", Sys, Unit::Count, 1.0, "threads in the Ready or DeferredReady state"),
    nt("cpu.context_switches", Sys, Unit::PerSecond, 1.0, "context switches per second (32-bit counter)"),
    nt("cpu.system_calls", Sys, Unit::PerSecond, 1.0, "system calls per second (32-bit counter)"),
    nt("cpu.thread.max_busy", Sys, Unit::Ratio, RATIO, "CPU share of the busiest thread (analytics `t`)"),
    nt("cpu.thread.saturated", Sys, Unit::Count, 1.0, "threads at 0.9 or more in the process owning the busiest thread (analytics `k`)"),
    nt("mem.compressed", Mem, Unit::Byte, MIB, "working set of the Memory Compression process"),
    // GPU.
    gpu("gpu.util", Unit::Ratio, RATIO, "busiest engine of the adapter"),
    gpu("gpu.util.3d", Unit::Ratio, RATIO, "busiest 3D engine"),
    gpu("gpu.util.compute", Unit::Ratio, RATIO, "busiest compute engine"),
    gpu("gpu.util.copy", Unit::Ratio, RATIO, "busiest copy engine"),
    gpu("gpu.util.video_codec", Unit::Ratio, RATIO, "busiest video decode, encode or codec engine"),
    gpu("gpu.util.other", Unit::Ratio, RATIO, "busiest other engine (JPEG, security, timer, ...)"),
    gpu("gpu.vram.dedicated", Unit::Byte, MIB, "`GPU Adapter Memory\\Dedicated Usage`"),
    gpu("gpu.vram.shared", Unit::Byte, MIB, "`GPU Adapter Memory\\Shared Usage` (system memory used by the GPU)"),
    // The two processes holding the most GPU memory on the adapter (ai-inference.md §3, AI.1), joined with the
    // process rows of the second by PID, as `frame.pid` is.
    row("gpu.proc.first.pid", &[Gpu], Unit::Count, State, 1.0, "pdh", "gpu", Implemented("AI.1"), "process ID of the process with the most GPU memory resident (local + non-local) on the adapter"),
    row("gpu.proc.first.local", &[Gpu], Unit::Byte, Gauge, MIB, "pdh", "gpu", Implemented("AI.1"), "its `GPU Process Memory\\Local Usage` (resident in VRAM on a discrete GPU)"),
    row("gpu.proc.first.non_local", &[Gpu], Unit::Byte, Gauge, MIB, "pdh", "gpu", Implemented("AI.1"), "its `GPU Process Memory\\Non Local Usage` (system memory used through the GPU)"),
    row("gpu.proc.second.pid", &[Gpu], Unit::Count, State, 1.0, "pdh", "gpu", Implemented("AI.1"), "process ID of the process with the second most GPU memory on the adapter"),
    row("gpu.proc.second.local", &[Gpu], Unit::Byte, Gauge, MIB, "pdh", "gpu", Implemented("AI.1"), "its `GPU Process Memory\\Local Usage`"),
    row("gpu.proc.second.non_local", &[Gpu], Unit::Byte, Gauge, MIB, "pdh", "gpu", Implemented("AI.1"), "its `GPU Process Memory\\Non Local Usage`"),
    row("gpu.vram.evicted", &[Gpu], Unit::Byte, Delta, MIB, "d3dkmt", "gpu statistics", Planned("M2b"), "D3DKMT `TotalBytesEvicted` per tick"),
    row("gpu.temp", &[Gpu], Unit::Celsius, Gauge, TEMP, "d3dkmt", "gpu temperature", Implemented("M2b"), "D3DKMT `ADAPTERPERFDATA` temperature"),
    // AMD GPU sensors through the agent's ADLX session (sensors.md §5.4).
    adlx("gpu.util", Unit::Ratio, RATIO, "ADLX `GPUUsage`"),
    adlx("gpu.clock", Unit::Hertz, CLOCK, "graphics clock (ADLX `GPUClockSpeed`)"),
    adlx("gpu.clock.memory", Unit::Hertz, CLOCK, "memory clock (ADLX `GPUVRAMClockSpeed`)"),
    adlx("gpu.temp", Unit::Celsius, TEMP, "edge temperature (ADLX `GPUTemperature`)"),
    adlx("gpu.temp.hotspot", Unit::Celsius, TEMP, "hotspot (junction) temperature (ADLX `GPUHotspotTemperature`)"),
    adlx("gpu.temp.memory", Unit::Celsius, TEMP, "memory temperature (ADLX `GPUMemoryTemperature`)"),
    adlx("gpu.power.board", Unit::Watt, POWER, "total board power (ADLX `GPUTotalBoardPower`)"),
    // The two limits of GPU-POWER-CAP (#79), later than the M4a rows `adlx` writes (N4-GPUCAP-06).
    row("gpu.power.limit", &[Gpu], Unit::Watt, Gauge, POWER, "adlx", "agent ADLX", Implemented("GPU-POWER-CAP"), "board power limit in effect (ADLX manual power tuning percentage converted with the board-power sensor range; #79)"),
    row("gpu.temp.hotspot.limit", &[Gpu], Unit::Celsius, Gauge, TEMP, "adlx", "agent ADLX", Implemented("GPU-POWER-CAP"), "hotspot temperature limit (maximum of the ADLX `GPUHotspotTemperature` range; #79)"),
    adlx("gpu.fan.speed", Unit::RevolutionsPerMinute, 1.0, "fan speed (ADLX `GPUFanSpeed`; 0 in zero-rpm mode)"),
    adlx("gpu.fan.duty", Unit::Ratio, 0.01, "fan duty (ADLX `GPUFanDuty`, native LSB 1 %)"),
    adlx("gpu.vram.used", Unit::Byte, MIB, "VRAM in use (ADLX `GPUVRAM`; ADLX MB are MiB)"),
    adlx("gpu.voltage", Unit::Volt, 1e-3, "graphics voltage (ADLX `GPUVoltage`)"),
    row("gpu.util.memory", &[Gpu], Unit::Ratio, Gauge, 0.01, "adl", "agent ADL", Implemented("M4a"), "memory controller activity (ADL PMLog `INFO_ACTIVITY_MEM`, native LSB 1 %)"),
    nvml("gpu.util", Unit::Ratio, Gauge, 0.01, "share of the sample period with a kernel running (NVML utilisation `gpu`, native LSB 1 %)"),
    nvml("gpu.util.memory", Unit::Ratio, Gauge, 0.01, "share of the sample period with device memory read or written (NVML utilisation `memory`, native LSB 1 %)"),
    nvml("gpu.clock", Unit::Hertz, Gauge, CLOCK, "graphics clock (NVML `NVML_CLOCK_GRAPHICS`)"),
    nvml("gpu.clock.memory", Unit::Hertz, Gauge, CLOCK, "memory clock (NVML `NVML_CLOCK_MEM`)"),
    nvml("gpu.temp", Unit::Celsius, Gauge, TEMP, "GPU die temperature (NVML `NVML_TEMPERATURE_GPU`, native LSB 1 °C)"),
    nvml("gpu.power.board", Unit::Watt, Gauge, POWER, "power of the GPU and its circuitry (NVML power usage; 1 s average from Ampere on)"),
    nvml("gpu.fan.duty", Unit::Ratio, Gauge, 0.01, "intended fan speed of the fastest fan, ratio of the maximum (NVML; may exceed 1; native LSB 1 %)"),
    nvml("gpu.vram.used", Unit::Byte, Gauge, MIB, "memory in use (NVML `nvmlMemory_t.used`)"),
    nvml("gpu.pstate", Unit::Count, State, 1.0, "performance state, 0 (P0, highest) to 15"),
    nvml("gpu.clock.reasons", Unit::Count, State, 1.0, "active clock-event (throttle) reason bits: 0x4 software power cap, 0x8 hardware slowdown, 0x20 software thermal, 0x40 hardware thermal, 0x80 power brake (low 32 bits)"),
    nvml("gpu.pcie.tx", Unit::BytePerSecond, Gauge, KIB_S, "PCIe transmit throughput over 20 ms (NVML, KB/s read as KiB/s)"),
    nvml("gpu.pcie.rx", Unit::BytePerSecond, Gauge, KIB_S, "PCIe receive throughput over 20 ms (NVML, KB/s read as KiB/s)"),
    nvml("gpu.pcie.gen", Unit::Count, State, 1.0, "current PCIe link generation (lower at idle when the link saves power)"),
    nvml("gpu.pcie.width", Unit::Count, State, 1.0, "current PCIe link width, lanes"),
    // Item 411 (G-12): what the current link is compared with under load.
    row("gpu.pcie.gen.max", &[Gpu], Unit::Count, State, 1.0, "nvml", "agent NVML", Implemented("411"), "highest PCIe link generation this card and the system allow (NVML `nvmlDeviceGetMaxPcieLinkGeneration`)"),
    row("gpu.pcie.width.max", &[Gpu], Unit::Count, State, 1.0, "nvml", "agent NVML", Implemented("411"), "widest PCIe link this card and the system allow, lanes (NVML `nvmlDeviceGetMaxPcieLinkWidth`)"),
    // Disks.
    disk("disk.busy", Unit::Ratio, RATIO, "with a seek penalty, or an unknown one: 1 - `% Idle Time`; without (SSD, NVMe): average transfers in flight, at most 1"),
    disk("disk.read.bytes", Unit::BytePerSecond, KIB_S, "`Disk Read Bytes/sec`"),
    disk("disk.write.bytes", Unit::BytePerSecond, KIB_S, "`Disk Write Bytes/sec`"),
    disk("disk.read.ops", Unit::PerSecond, 0.1, "`Disk Reads/sec`"),
    disk("disk.write.ops", Unit::PerSecond, 0.1, "`Disk Writes/sec`"),
    disk("disk.read.latency", Unit::Second, 1e-6, "`Avg. Disk sec/Read`"),
    disk("disk.write.latency", Unit::Second, 1e-6, "`Avg. Disk sec/Write`"),
    disk("disk.queue", Unit::Count, 1.0, "`Current Disk Queue Length`"),
    // Disk health (`providers::disk_health`, sensors.md §6.2): NVMe every 30 s, ATA every 10 min.
    health("disk.temp", Unit::Celsius, 1.0, Gauge, "nvme", "NVMe composite temperature (native LSB 1 K)"),
    health("disk.wear", Unit::Ratio, 0.01, Gauge, "nvme", "NVMe percentage used of the rated endurance (above 1 once used up)"),
    health("disk.spare", Unit::Ratio, 0.01, Gauge, "nvme", "NVMe available spare"),
    health("disk.critical_warning", Unit::Count, 1.0, State, "nvme", "NVMe critical warning bits (0: none)"),
    health("disk.media_errors", Unit::Count, 1.0, Gauge, "nvme", "NVMe media and data integrity errors (lifetime count)"),
    health("disk.unsafe_shutdowns", Unit::Count, 1.0, Gauge, "nvme", "NVMe unsafe shutdowns (lifetime count)"),
    health("disk.written", Unit::Byte, MIB, Delta, "nvme", "bytes written per tick (NVMe data units of 512,000 B)"),
    health("disk.throttle.time", Unit::Second, 1.0, Delta, "nvme", "time in thermal management (TMT1 + TMT2) per tick"),
    health("disk.temp", Unit::Celsius, 1.0, Gauge, "ata", "drive temperature (Device Statistics page 5, else SMART 194)"),
    health("disk.reallocated", Unit::Count, 1.0, Gauge, "ata", "reallocated sectors (SMART 5 raw)"),
    health("disk.pending", Unit::Count, 1.0, Gauge, "ata", "sectors pending reallocation (SMART 197 raw)"),
    health("disk.uncorrectable", Unit::Count, 1.0, Gauge, "ata", "offline uncorrectable sectors (SMART 198 raw)"),
    health("disk.crc_errors", Unit::Count, 1.0, Gauge, "ata", "UDMA CRC errors on the link (SMART 199 raw, lifetime count)"),
    row("disk.wear", &[Disk], Unit::Ratio, Gauge, 0.01, "ata", "disk_health", Implemented("PG-03"), "ATA Percentage Used Endurance Indicator of the rated endurance (Device Statistics page 7; above 1 once used up)"),
    // Network.
    net("net.rx", Unit::BytePerSecond, Gauge, KIB_S, "received bytes per second (octet counter deltas)"),
    net("net.tx", Unit::BytePerSecond, Gauge, KIB_S, "sent bytes per second (octet counter deltas)"),
    net("net.rx.errors", Unit::Count, Delta, 1.0, "receive errors per tick (64-bit counter)"),
    net("net.tx.errors", Unit::Count, Delta, 1.0, "send errors per tick (64-bit counter)"),
    net("net.rx.discards", Unit::Count, Delta, 1.0, "received packets discarded per tick (64-bit counter)"),
    net("net.tx.discards", Unit::Count, Delta, 1.0, "outbound packets discarded per tick (64-bit counter)"),
    net("net.link.rx", Unit::BytePerSecond, Gauge, LINK, "receive link speed"),
    net("net.link.tx", Unit::BytePerSecond, Gauge, LINK, "transmit link speed"),
    row("net.wifi.rssi", &[Net], Unit::DecibelMilliwatt, Gauge, 1.0, "wlan", "net (wi-fi)", Implemented("M2b"), "received signal strength of a connected WLAN interface"),
    row("net.tcp.retransmits", &[Sys], Unit::PerSecond, Gauge, 1.0, "iphlp", "tcp statistics", Planned("M2b"), "TCP segments retransmitted per second (IPv4 and IPv6)"),
    // Self-cost (`providers::self_cost`, sensors.md §1 and §14): one source per Perfy process.
    row("self.cpu.time", &[Sys], Unit::Second, Delta, 1e-6, "collector", "self_cost", Implemented("M2b"), "CPU time of the collector process per tick (cycles over the TSC frequency calibrated against QPC)"),
    row("self.mem.working_set", &[Sys], Unit::Byte, Gauge, MIB, "collector", "self_cost", Implemented("M2b"), "working set of the collector process"),
    row("self.mem.private", &[Sys], Unit::Byte, Gauge, MIB, "collector", "self_cost", Implemented("M2b"), "private bytes (commit charge) of the collector process"),
    row("self.handles", &[Sys], Unit::Count, Gauge, 1.0, "collector", "self_cost", Implemented("M2b"), "open handles of the collector process"),
    row("self.threads", &[Sys], Unit::Count, Gauge, 1.0, "collector", "self_cost", Implemented("M2b"), "threads of the collector process"),
    row("self.relabel.busy", &[Sys], Unit::Second, Delta, 1e-6, "collector", "self_cost", Implemented("RELABEL"), "busy time of the background relabel after a classifier upgrade per tick (the wall time of its steps, an upper bound of its CPU time, part of self.cpu.time; 0 when it does not run)"),
    row("self.relabel.done", &[Sys], Unit::Second, Gauge, 1.0, "collector", "self_cost", Implemented("RELABEL-PROGRESS"), "stored seconds of the sealed label blocks the relabel after a classifier upgrade need not do (they follow the current classifier version or keep their labels for it; DEC-170); written once the relabel has listed the store"),
    row("self.relabel.pending", &[Sys], Unit::Second, Gauge, 1.0, "collector", "self_cost", Implemented("RELABEL-PROGRESS"), "stored seconds of the sealed label blocks the relabel has still to do, the part of the current block already replayed taken off (blocks skipped until the service restarts left out); 0 when nothing is left (DEC-170)"),
    row("self.relabel.pause", &[Sys], Unit::Count, State, 1.0, "collector", "self_cost", Implemented("RELABEL-PROGRESS"), "why the relabel does not progress: 0 it runs or nothing is left, 1 a game ran in the last minute, 2 a VR app, 3 memory, commit or the store's disk saturated (a LIMITED second), 4 on battery, 5 the store's disk is full, 6 blocks wait for newer data to be sealed or for a retry (DEC-170)"),
    row("self.relabel.time_left", &[Sys], Unit::Second, Gauge, 1.0, "collector", "self_cost", Implemented("RELABEL-PROGRESS"), "running time the relabel still needs at the pace of its last 15 min of running time; 0 when nothing is left; no value before 5 min of running time, without progress, or beyond 10^10 s (DEC-170)"),
    // The console session, from its agent (the collector's `agent` provider, ipc.md §7, M4a).
    row("session.interactive", &[Sys], Unit::Count, State, 1.0, "agent", "agent session", Implemented("M4a"), "1 when the console session had keyboard or mouse input in the last 60 s, else 0 (from the agent's input idle time, never stored)"),
    row("session.game_mode", &[Sys], Unit::Count, State, 1.0, "agent", "agent session", Implemented("M4a"), "Game Mode setting of the console session's user: 1 on, 0 off"),
    row("session.game_listed", &[Sys], Unit::Count, State, 1.0, "agent", "agent session", Implemented("X3D-PLACEMENT"), "whether Windows lists the foreground image as a game (GameConfigStore, read by the agent): 1 listed, 0 not listed; no value when unknown"),
    row("session.display.refresh", &[Sys], Unit::Hertz, Gauge, REFRESH, "agent", "agent session", Implemented("REFRESH-ACTIVE"), "refresh rate Windows runs the display that shows the foreground window at (the active mode, read by the agent; not the monitor's EDID timing); no value without a foreground window on a display, when the read failed or gave a rate outside the plausible range, or when the agent's last report is older than 15 s"),
    row("session.display.index", &[Sys], Unit::Count, State, 1.0, "agent", "agent session", Implemented("TWO-DISPLAYS"), "the display that shows the foreground window, as its index in the inventory's display list (0 is display.0, the primary display; virtual monitors are not in the list); no value without a foreground window on a display, when the read failed, when the window is on a virtual display or on a source cloned to several displays, or when the agent's last report is older than 15 s"),
    // Per-second labels of the online classifier (analytics.md §11.1, sample group `labels`).
    label("label.state", &[Sys], Unit::Count, State, 1.0, "state of the second: 1 IDLE, 2 LIMITED, 3 UNCONSTRAINED, 4 CAPPED"),
    label("label.workload", &[Sys], Unit::Count, State, 1.0, "workload of an ACTIVE second (analytics.md §4 code)"),
    label("label.reason", &[Sys], Unit::Count, State, 1.0, "label reason code (analytics.md §11.1), when there is one"),
    label("label.confidence", &[Sys], Unit::Ratio, Gauge, RATIO, "confidence of the label (analytics.md §9)"),
    label("label.headroom", &[Sys], Unit::Ratio, Gauge, RATIO, "frame headroom H, when frame data exists"),
    label("label.tags", &[Sys], Unit::Count, State, 1.0, "tag bitset (bit = tag code, analytics.md §6)"),
    label("label.version", &[Sys], Unit::Count, State, 1.0, "classifier version"),
    label("label.score.cpu_all", &[CpuPackage], Unit::Ratio, Gauge, RATIO, "smoothed saturation score S~ of CPU_ALL"),
    label("label.score.cpu_1t", &[CpuPackage], Unit::Ratio, Gauge, RATIO, "S~ of CPU_1T"),
    label("label.score.mem", &[Mem], Unit::Ratio, Gauge, RATIO, "S~ of MEM"),
    label("label.score.commit", &[Mem], Unit::Ratio, Gauge, RATIO, "S~ of COMMIT"),
    label("label.score.mem_bw", &[Mem], Unit::Ratio, Gauge, RATIO, "S~ of MEM_BW (inferred: 1 while a rule holds)"),
    label("label.score.gpu", &[Gpu], Unit::Ratio, Gauge, RATIO, "S~ of the GPU"),
    label("label.score.vram", &[Gpu], Unit::Ratio, Gauge, RATIO, "S~ of the GPU's VRAM"),
    label("label.score.disk", &[Disk], Unit::Ratio, Gauge, RATIO, "S~ of the disk"),
    label("label.score.net", &[Net], Unit::Ratio, Gauge, RATIO, "S~ of the interface"),
    label("label.role.cpu_all", &[CpuPackage], Unit::Count, State, 1.0, "CPU_ALL: 0 OFF, 1 ON, 2 ON but suppressed or caused by another ON resource, 3 dominant"),
    label("label.role.cpu_1t", &[CpuPackage], Unit::Count, State, 1.0, "CPU_1T role (as label.role.cpu_all)"),
    label("label.role.mem", &[Mem], Unit::Count, State, 1.0, "MEM role"),
    label("label.role.commit", &[Mem], Unit::Count, State, 1.0, "COMMIT role"),
    label("label.role.mem_bw", &[Mem], Unit::Count, State, 1.0, "MEM_BW role"),
    label("label.role.gpu", &[Gpu], Unit::Count, State, 1.0, "GPU role"),
    label("label.role.vram", &[Gpu], Unit::Count, State, 1.0, "VRAM role"),
    label("label.role.disk", &[Disk], Unit::Count, State, 1.0, "DISK role"),
    label("label.role.net", &[Net], Unit::Count, State, 1.0, "NET role"),
    label("label.clock.reference", &[CpuPackage], Unit::Hertz, Gauge, 5e5, "reference clock of the current CPU_ALL run (S~ >= .6): the median package actual frequency over its first 10 s, from its 11th second while it lasts (`clock_deficit`, the plateau rule of `probable_power_limit`); 0.5 MHz holds the median of 1 MHz readings exactly"),
    // Frame timing (M8, sensors.md §8): the PresentMon child's frames of the target process, reduced per second.
    frame("frame.time.p50", Unit::Second, Gauge, 1e-5, "median frame time (present interval) of the target process in the second"),
    frame("frame.time.p99", Unit::Second, Gauge, 1e-5, "99th-percentile (nearest rank) frame time of the target process in the second"),
    frame("frame.fps", Unit::PerSecond, Gauge, 0.01, "presents per second of the target (frames / summed intervals; 0 while it presents nothing)"),
    frame("frame.cpu.busy", Unit::Second, Gauge, 1e-5, "median CPU busy per frame (frame start to Present())"),
    frame("frame.cpu.wait", Unit::Second, Gauge, 1e-5, "median CPU wait per frame (until the next frame starts)"),
    frame("frame.gpu.busy", Unit::Second, Gauge, 1e-5, "median GPU busy per frame, as reported (the classifier subtracts the HAGS bias)"),
    frame("frame.latency.display", Unit::Second, Gauge, 1e-5, "median estimated display latency of the displayed frames (CPU busy + Present() to display)"),
    frame("frame.latency.input", Unit::Second, Gauge, 1e-5, "median input-to-photon latency of the frames with an input"),
    frame("frame.dropped", Unit::Count, Gauge, 1.0, "frames of the second never displayed"),
    frame("frame.present_mode", Unit::Count, State, 1.0, "most frequent presentation mode code: 0 other, 1 hardware legacy flip, 2 hardware legacy copy, 3 hardware independent flip, 4 composed flip, 5 hardware composed independent flip, 6 composed copy GPU GDI, 7 composed copy CPU GDI"),
    frame("frame.sync_interval", Unit::Count, State, 1.0, "most frequent sync interval of the application (-1 unknown, 0 no vsync)"),
    frame("frame.pid", Unit::Count, State, 1.0, "process ID of the target (joined with the process rows of the second)"),
    frame("frame.capture.cpu", Unit::Ratio, Gauge, RATIO, "CPU use of the PresentMon child, in logical processors (budget 0.015)"),
    frame("frame.capture.rejected", Unit::Count, Gauge, 1.0, "PresentMon rows rejected in the second (malformed, another process, over the rate limit, not confirmed, or of a capture that stopped before they were handed over, item 461), written also in a second without a running capture"),
    // Disk fill level (`providers::disk_fill`, sensors.md §6.3, DEC-147), every 60 s.
    row("disk.fill", &[Disk], Unit::Ratio, Gauge, RATIO, "volume", "disk_fill", Implemented("SSD-FILL"), "used share of the disk's fixed volumes (size minus free bytes over size, `GetDiskFreeSpaceExW`)"),
    // Power state and system batteries (laptop support, LAP-02): Windows' power state every second (`power`,
    // `providers::power_mode`, LAP-03) and the battery every 5 s (`battery`, `providers::battery`, LAP-04), entity
    // `sys`, read through `perfy_win::power` and `perfy_win::battery`. The `battery` source writes only while a
    // system battery is present, so a desktop stores `power.effective_mode` and `power.saver` alone.
    row("power.effective_mode", &[Sys], Unit::Count, State, 1.0, "power", "power_mode", Implemented("LAP-03"), "Windows' effective power mode (`EFFECTIVE_POWER_MODE`): 0 battery saver, 1 better battery, 2 balanced, 3 high performance, 4 max performance, 5 game mode, 6 mixed reality"),
    row("power.saver", &[Sys], Unit::Count, State, 1.0, "power", "power_mode", Implemented("LAP-03"), "1 while Energy saver (battery saver) is on, else 0 (`GetSystemPowerStatus` SystemStatusFlag)"),
    row("power.ac", &[Sys], Unit::Count, State, 1.0, "battery", "battery", Implemented("LAP-04"), "1 on AC power, 0 on battery (`GetSystemPowerStatus` ACLineStatus); written only while a system battery is present"),
    row("battery.charge", &[Sys], Unit::Ratio, Gauge, 0.01, "battery", "battery", Implemented("LAP-04"), "charge of the system batteries (`GetSystemPowerStatus` BatteryLifePercent, native LSB 1 %)"),
    row("battery.energy", &[Sys], Unit::Joule, Gauge, 3.6, "battery", "battery", Implemented("LAP-04"), "remaining energy of the system batteries (`SystemBatteryState` RemainingCapacity, no documented unit, mWh assumed; 1 mWh = 3.6 J)"),
    row("battery.rate", &[Sys], Unit::Watt, Gauge, POWER, "battery", "battery", Implemented("LAP-04"), "charge (+) or discharge (-) power of the system batteries (`SystemBatteryState` Rate in mW, signed by the charging flags)"),
    row("battery.capacity.full", &[Sys], Unit::Joule, Gauge, 3.6, "battery", "battery", Implemented("LAP-04"), "full-charge capacity, sum over the system batteries (`BATTERY_INFORMATION` FullChargedCapacity in mWh)"),
    row("battery.capacity.design", &[Sys], Unit::Joule, Gauge, 3.6, "battery", "battery", Implemented("LAP-04"), "design capacity, sum over the system batteries (`BATTERY_INFORMATION` DesignedCapacity in mWh)"),
    row("battery.cycles", &[Sys], Unit::Count, Gauge, 1.0, "battery", "battery", Implemented("LAP-04"), "charge cycles of the system battery when there is exactly one (`BATTERY_INFORMATION` CycleCount)"),
    // Free space (item 419, `providers::disk_fill`, sensors.md §6.3): read with the fill level every 60 s, for the
    // free space advice on the Windows drive (advisor.md D17).
    row("disk.free", &[Disk], Unit::Byte, Gauge, MIB, "volume", "disk_fill", Implemented("CHECKS-INPUTS"), "free bytes of the disk's fixed volumes together (`GetDiskFreeSpaceExW` total free bytes, whatever the quotas)"),
];

/// The sources sampled less often than once a second, with their period in µs (sensors.md §14): the system batteries
/// every 5 s (`providers::battery`, LAP-04), the drives' health, NVMe every 30 s and SATA SMART every 10 min
/// (`providers::disk_health`), and their fill level every 60 s (`providers::disk_fill`). Every other source samples
/// each second. The window waits for a first sample of their series by this period before it calls one late (LD-02,
/// BC-2300); `perfy-collect`'s tests check the providers' cadences against this table.
pub const SLOW_SOURCES: [(&str, i64); 5] = [
    ("battery", 5_000_000),
    ("pdh-tz", 5_000_000),
    ("nvme", 30_000_000),
    ("volume", 60_000_000),
    ("ata", 600_000_000),
];

/// The sampling period of `source` in µs when it samples less often than once a second ([`SLOW_SOURCES`]).
pub fn slow_period_us(source: &str) -> Option<i64> {
    SLOW_SOURCES
        .iter()
        .find(|(s, _)| *s == source)
        .map(|(_, p)| *p)
}

/// A metric's physical range (inclusive, in its unit; DEC-125). A reading outside it, or a NaN or an infinity,
/// is stored flagged IMPLAUSIBLE ([`plausibility`]) and ignored by analytics, rollups, charts and advice.
///
/// The ranges are deliberately generous: they flag only readings that no consumer PC can produce, now or in the
/// next years, never merely unusual ones. When in doubt, a range is widened.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plausible {
    pub min: f64,
    pub max: f64,
}

impl Plausible {
    const fn new(min: f64, max: f64) -> Option<Plausible> {
        Some(Plausible { min, max })
    }

    /// Whether `value` is finite and within the range.
    pub fn contains(self, value: f64) -> bool {
        value.is_finite() && self.min <= value && value <= self.max
    }
}

/// Temperatures of any die, board thermistor, DIMM, drive or coolant: sensors with a bad offset read below
/// ambient but stay above -40 °C; silicon and drives shut down far below 200 °C.
const P_TEMP: Option<Plausible> = Plausible::new(-40.0, 200.0);
/// Shares of time and duties: counters drift a little past 0-100 % (PDH with `PDH_FMT_NOCAP100` reads up to
/// 101.5 %; providers that see more drift clamp it first), so 5 % on each side is tolerated.
const P_SHARE: Option<Plausible> = Plausible::new(-0.05, 1.05);
/// 0/1 states.
const P_BOOL: Option<Plausible> = Plausible::new(0.0, 1.0);
/// Clocks: no CPU or GPU clock (memory clocks included) reaches 15 GHz, overclocking records included.
const P_CLOCK: Option<Plausible> = Plausible::new(0.0, 15e9);
/// Power of one device: 3 000 W is above any consumer CPU or graphics card and above a desktop PSU.
const P_POWER: Option<Plausible> = Plausible::new(0.0, 3_000.0);
/// Energy per tick: 3 000 W for 10 s (a tick is 1 s; a late or resumed tick spans a few).
const P_ENERGY: Option<Plausible> = Plausible::new(0.0, 30_000.0);
/// Currents: 3 000 A (3 000 W at 1 V).
const P_CURRENT: Option<Plausible> = Plausible::new(0.0, 3_000.0);
/// Power limits, W (item 309, ING-08): configuration values, below a ceiling no firmware sets, DEC-217's 10 000 W
/// (ten times the highest setting found); Intel's 15-bit "no limit" at 1/8 W, 4 095.875 W, stays inside. The SDK
/// failures of 2026-11-06 to 2026-11-10 stored limits of 1.6e7 W and 7.8e8 W under the former bound of 1e9.
const P_POWER_LIMIT: Option<Plausible> = Plausible::new(0.0, crate::rmsdk::MAX_LIMIT_W);
/// Current limits, A (item 309, ING-08): below DEC-217's 10 000 A (the power ceiling at 1 V); the same failures
/// stored EDC limits of 1.3e7 A and 9.8e8 A and a TDC limit of 1.8e8 A.
const P_CURRENT_LIMIT: Option<Plausible> = Plausible::new(0.0, crate::rmsdk::MAX_LIMIT_A);
/// Time windows of power limits, s: configuration values ("unlimited" can read very high); only a negative one is
/// impossible.
const P_TIME_LIMIT: Option<Plausible> = Plausible::new(0.0, 1e9);
/// CPU and GPU supply voltages: silicon is destroyed long before 3 V.
const P_CORE_VOLT: Option<Plausible> = Plausible::new(0.0, 3.0);
/// SoC voltage of a running CPU (SOC-SANE, DEC-181): AMD's limits are near 1.3 V and a running SoC never reads below
/// 0.5 V. The Ryzen Master SDK read 0 V, 0.05 V, 1.52 V and 2.34 V while AMD Software blocked it (2026-11-06); a
/// healthy day of the same PC read 0.8 to 1.2 V.
const P_SOC_VOLT: Option<Plausible> = Plausible::new(0.5, 2.0);
/// Monitored board rails after their dividers: the largest is +12 V, 20 V is beyond any ATX rail.
const P_RAIL_VOLT: Option<Plausible> = Plausible::new(0.0, 20.0);
/// Fan and pump speeds.
const P_RPM: Option<Plausible> = Plausible::new(0.0, 30_000.0);
/// Byte counts and sizes: 2^60 B (1 EiB) is above any memory, VRAM or drive, and catches wrapped negative
/// 64-bit values (2^63 and above).
const P_BYTES: Option<Plausible> = Plausible::new(0.0, 1_152_921_504_606_846_976.0);
/// Byte rates: 2^50 B/s (1 PiB/s) is above any bus, drive or network link.
const P_BYTE_RATE: Option<Plausible> = Plausible::new(0.0, 1_125_899_906_842_624.0);
/// Event rates (page faults, context switches, I/O operations per second).
const P_RATE: Option<Plausible> = Plausible::new(0.0, 1e12);
/// Stored energy and capacities of batteries: 10 kWh (3.6e7 J) is above any laptop battery and a large UPS.
const P_BATTERY_ENERGY: Option<Plausible> = Plausible::new(0.0, 3.6e7);
/// Counts (processes, threads, handles, error counters, lifetime counts): non-negative and below 2^53, the
/// largest integer an f64 holds exactly.
const P_COUNT: Option<Plausible> = Plausible::new(0.0, 9_007_199_254_740_992.0);
/// Latencies and durations per second or per frame: up to a day (a hung disk or frame takes minutes, not days).
const P_LATENCY: Option<Plausible> = Plausible::new(0.0, 86_400.0);
/// Enumerated codes and derived labels: no physical range (only NaN and infinities are implausible).
const P_NONE: Option<Plausible> = None;

/// The plausible range of every catalogued metric (one entry per metric name; every source of a metric shares
/// it). Checked against [`METRICS`] by `every_metric_has_one_plausible_range`.
#[rustfmt::skip]
pub const PLAUSIBLE: &[(&str, Option<Plausible>)] = &[
    ("cpu.busy", P_SHARE),
    ("cpu.parked", P_BOOL),
    // `% Processor Utility` and `% Processor Performance` are relative to the nominal clock and exceed 100 %
    // with boost (about 6x the nominal clock at most on today's parts): 20x is impossible.
    ("cpu.utility", Plausible::new(0.0, 20.0)),
    ("cpu.privileged", P_SHARE),
    ("cpu.dpc", P_SHARE),
    ("cpu.interrupt", P_SHARE),
    ("cpu.performance", Plausible::new(0.0, 20.0)),
    ("cpu.freq.actual", P_CLOCK),
    ("cpu.freq.effective", P_CLOCK),
    ("cpu.power.package", P_POWER),
    ("cpu.power.core", P_POWER),
    ("cpu.power.cores", P_POWER),
    // Package minus the sum of the cores (item 309, ING-08): the two come from one EMI measurement (one time base),
    // so their difference over a tick departs from the non-core power only by the counters' update step (about
    // 1 ms in a 1 s tick, 0.1 % of each channel: under 1 W at a 400 W package). -5 W keeps five times that; below
    // it the cores would draw more than their package, a total below its parts (the former bound let -100 W
    // through). The development PC's stored values of 2026-10-19 to 2026-11-17 never went below 17.1 W.
    ("cpu.power.noncore", Plausible::new(-5.0, 3_000.0)),
    ("cpu.energy.package", P_ENERGY),
    ("cpu.energy.core", P_ENERGY),
    ("cpu.tctl", P_TEMP),
    ("cpu.ppt", P_POWER),
    // No CPU has a PPT limit below 1 W (a handheld's is several watts; DEC-217's floor, `rmsdk::MIN_LIMIT`).
    ("cpu.ppt.limit", Plausible::new(crate::rmsdk::MIN_LIMIT, crate::rmsdk::MAX_LIMIT_W)),
    ("cpu.tdc", P_CURRENT),
    ("cpu.tdc.limit", P_CURRENT_LIMIT),
    ("cpu.edc", P_CURRENT),
    ("cpu.edc.limit", P_CURRENT_LIMIT),
    ("cpu.htc.limit", P_TEMP),
    ("cpu.voltage.core", P_CORE_VOLT),
    ("cpu.voltage.soc", P_SOC_VOLT),
    ("cpu.temp.ccd", P_TEMP),
    ("cpu.temp.package", P_TEMP),
    ("cpu.temp.core", P_TEMP),
    ("cpu.temp.limit", P_TEMP),
    ("cpu.throttle", P_NONE),
    ("cpu.pl1.limit", P_POWER_LIMIT),
    ("cpu.pl2.limit", P_POWER_LIMIT),
    ("cpu.pl1.time", P_TIME_LIMIT),
    ("cpu.power.graphics", P_POWER),
    ("cpu.energy.graphics", P_ENERGY),
    ("cpu.power.dram", P_POWER),
    ("cpu.energy.dram", P_ENERGY),
    ("cpu.performance.limit", P_SHARE),
    ("cpu.performance.limit.flags", P_NONE),
    ("board.temp", P_TEMP),
    ("board.temp.zone", P_TEMP),
    ("board.voltage", P_RAIL_VOLT),
    ("board.fan.speed", P_RPM),
    ("board.fan.duty", P_SHARE),
    ("mem.dimm.temp", P_TEMP),
    ("cooler.temp.coolant", P_TEMP),
    ("cooler.pump.speed", P_RPM),
    ("cooler.pump.duty", P_SHARE),
    ("cooler.fan.speed", P_RPM),
    ("cooler.fan.duty", P_SHARE),
    ("mem.total", P_BYTES),
    ("mem.available", P_BYTES),
    ("mem.used", P_BYTES),
    ("mem.commit", P_BYTES),
    ("mem.commit.limit", P_BYTES),
    ("mem.standby", P_BYTES),
    ("mem.modified", P_BYTES),
    ("mem.free", P_BYTES),
    // An average lifetime of cached pages: weeks at most on a machine that is never rebooted; 30 years is not.
    ("mem.standby.lifetime", Plausible::new(0.0, 1e9)),
    ("mem.pagefile.usage", P_SHARE),
    ("mem.page_faults", P_RATE),
    ("mem.pages_input", P_RATE),
    ("mem.pages_output", P_RATE),
    ("mem.repurposed", P_RATE),
    ("proc.count", P_COUNT),
    ("proc.threads", P_COUNT),
    ("proc.handles", P_COUNT),
    ("cpu.queue.ready", P_COUNT),
    ("cpu.context_switches", P_RATE),
    ("cpu.system_calls", P_RATE),
    ("cpu.thread.max_busy", P_SHARE),
    ("cpu.thread.saturated", P_COUNT),
    ("mem.compressed", P_BYTES),
    ("gpu.util", P_SHARE),
    ("gpu.util.3d", P_SHARE),
    ("gpu.util.compute", P_SHARE),
    ("gpu.util.copy", P_SHARE),
    ("gpu.util.video_codec", P_SHARE),
    ("gpu.util.other", P_SHARE),
    ("gpu.vram.dedicated", P_BYTES),
    ("gpu.vram.shared", P_BYTES),
    ("gpu.vram.evicted", P_BYTES),
    ("gpu.temp", P_TEMP),
    ("gpu.clock", P_CLOCK),
    ("gpu.clock.memory", P_CLOCK),
    ("gpu.temp.hotspot", P_TEMP),
    ("gpu.temp.memory", P_TEMP),
    ("gpu.power.board", P_POWER),
    ("gpu.power.limit", P_POWER),
    ("gpu.temp.hotspot.limit", P_TEMP),
    ("gpu.fan.speed", P_RPM),
    // NVML reports an intended fan speed that may exceed 100 % (CP.1).
    ("gpu.fan.duty", Plausible::new(-0.05, 2.0)),
    ("gpu.vram.used", P_BYTES),
    ("gpu.proc.first.pid", P_COUNT),
    ("gpu.proc.first.local", P_BYTES),
    ("gpu.proc.first.non_local", P_BYTES),
    ("gpu.proc.second.pid", P_COUNT),
    ("gpu.proc.second.local", P_BYTES),
    ("gpu.proc.second.non_local", P_BYTES),
    ("gpu.voltage", P_CORE_VOLT),
    ("gpu.util.memory", P_SHARE),
    // NVML (CP.1): P-states run 0-15; the clock-event reasons are a bit mask (code values: only NaN and infinities are
    // flagged); PCIe generation and width get generous bounds (today gen 1-6, x1-x16).
    ("gpu.pstate", Plausible::new(0.0, 15.0)),
    ("gpu.clock.reasons", P_NONE),
    ("gpu.pcie.tx", P_BYTE_RATE),
    ("gpu.pcie.rx", P_BYTE_RATE),
    ("gpu.pcie.gen", Plausible::new(0.0, 16.0)),
    ("gpu.pcie.width", Plausible::new(0.0, 64.0)),
    ("gpu.pcie.gen.max", Plausible::new(0.0, 16.0)),
    ("gpu.pcie.width.max", Plausible::new(0.0, 64.0)),
    ("disk.busy", P_SHARE),
    ("disk.read.bytes", P_BYTE_RATE),
    ("disk.write.bytes", P_BYTE_RATE),
    ("disk.read.ops", P_RATE),
    ("disk.write.ops", P_RATE),
    ("disk.read.latency", P_LATENCY),
    ("disk.write.latency", P_LATENCY),
    ("disk.queue", P_COUNT),
    ("disk.temp", P_TEMP),
    // NVMe "percentage used" is one byte, 0-255 % (above 100 % once the rated endurance is used up).
    ("disk.wear", Plausible::new(0.0, 2.55)),
    ("disk.spare", P_SHARE),
    // NVMe critical warning: one byte of bits.
    ("disk.critical_warning", Plausible::new(0.0, 255.0)),
    ("disk.media_errors", P_COUNT),
    ("disk.unsafe_shutdowns", P_COUNT),
    ("disk.written", P_BYTES),
    ("disk.throttle.time", P_LATENCY),
    ("disk.reallocated", P_COUNT),
    ("disk.pending", P_COUNT),
    ("disk.uncorrectable", P_COUNT),
    ("disk.crc_errors", P_COUNT),
    ("net.rx", P_BYTE_RATE),
    ("net.tx", P_BYTE_RATE),
    ("net.rx.errors", P_COUNT),
    ("net.tx.errors", P_COUNT),
    ("net.rx.discards", P_COUNT),
    ("net.tx.discards", P_COUNT),
    ("net.link.rx", P_BYTE_RATE),
    ("net.link.tx", P_BYTE_RATE),
    // A received signal: -150 dBm is below any receiver's floor, +30 dBm (1 W) the strongest transmitter.
    ("net.wifi.rssi", Plausible::new(-150.0, 30.0)),
    ("net.tcp.retransmits", P_RATE),
    // CPU time per tick: at most the logical processors times the tick; 10^6 s is impossible.
    ("self.cpu.time", Plausible::new(0.0, 1e6)),
    ("self.mem.working_set", P_BYTES),
    ("self.mem.private", P_BYTES),
    ("self.handles", P_COUNT),
    ("self.threads", P_COUNT),
    ("self.relabel.busy", Plausible::new(0.0, 1e6)),
    // Stored seconds and running time: 10^10 s (317 years) is beyond any store.
    ("self.relabel.done", Plausible::new(0.0, 1e10)),
    ("self.relabel.pending", Plausible::new(0.0, 1e10)),
    ("self.relabel.pause", P_NONE),
    ("self.relabel.time_left", Plausible::new(0.0, 1e10)),
    ("session.interactive", P_BOOL),
    ("session.game_mode", P_BOOL),
    ("session.game_listed", P_BOOL),
    ("session.display.refresh", Some(REFRESH_RANGE)),
    ("session.display.index", Some(DISPLAY_INDEX_RANGE)),
    ("label.state", P_NONE),
    ("label.workload", P_NONE),
    ("label.reason", P_NONE),
    ("label.confidence", P_NONE),
    ("label.headroom", P_NONE),
    ("label.tags", P_NONE),
    ("label.version", P_NONE),
    ("label.score.cpu_all", P_NONE),
    ("label.score.cpu_1t", P_NONE),
    ("label.score.mem", P_NONE),
    ("label.score.commit", P_NONE),
    ("label.score.mem_bw", P_NONE),
    ("label.score.gpu", P_NONE),
    ("label.score.vram", P_NONE),
    ("label.score.disk", P_NONE),
    ("label.score.net", P_NONE),
    ("label.role.cpu_all", P_NONE),
    ("label.role.cpu_1t", P_NONE),
    ("label.role.mem", P_NONE),
    ("label.role.commit", P_NONE),
    ("label.role.mem_bw", P_NONE),
    ("label.role.gpu", P_NONE),
    ("label.role.vram", P_NONE),
    ("label.role.disk", P_NONE),
    ("label.role.net", P_NONE),
    ("label.clock.reference", P_CLOCK),
    ("frame.time.p50", P_LATENCY),
    ("frame.time.p99", P_LATENCY),
    ("frame.fps", Plausible::new(0.0, MAX_FRAME_FPS)),
    ("frame.cpu.busy", P_LATENCY),
    ("frame.cpu.wait", P_LATENCY),
    ("frame.gpu.busy", P_LATENCY),
    ("frame.latency.display", P_LATENCY),
    ("frame.latency.input", P_LATENCY),
    ("frame.dropped", P_COUNT),
    ("frame.present_mode", P_NONE),
    ("frame.sync_interval", P_NONE),
    ("frame.pid", P_NONE),
    // CPU use of the PresentMon child in logical processors: Windows has at most 2 048 of them.
    ("frame.capture.cpu", Plausible::new(0.0, 2_048.0)),
    ("frame.capture.rejected", P_COUNT),
    // A used share of volumes: 0 to 1 by construction.
    ("disk.fill", Plausible::new(0.0, 1.0)),
    // Power state and batteries (LAP-02): mode codes have no physical range; the charge is 0 to 100 % (BatteryLifePercent
    // above 100 is garbage); 10 kWh (3.6e7 J) covers a large UPS, +-10 kW any charger or UPS, 10^6 cycles any battery.
    ("power.effective_mode", P_NONE),
    ("power.saver", P_BOOL),
    ("power.ac", P_BOOL),
    ("battery.charge", Plausible::new(0.0, 1.0)),
    ("battery.energy", P_BATTERY_ENERGY),
    ("battery.rate", Plausible::new(-10_000.0, 10_000.0)),
    ("battery.capacity.full", P_BATTERY_ENERGY),
    ("battery.capacity.design", P_BATTERY_ENERGY),
    ("battery.cycles", Plausible::new(0.0, 1e6)),
    // Free bytes of a disk's volumes (item 419): a byte count like any size.
    ("disk.free", P_BYTES),
];

/// The plausible range of `metric` (`None`: no physical range, or not catalogued).
pub fn plausible_range(metric: &str) -> Option<Plausible> {
    PLAUSIBLE
        .iter()
        .find(|(m, _)| *m == metric)
        .and_then(|(_, p)| *p)
}

/// The shared plausibility check (DEC-125), applied by the collector runtime to every provider's readings: a
/// finite value within `range` (or with no range) is returned unchanged with no flag; a finite value outside it
/// is kept as read and flagged IMPLAUSIBLE; a NaN or an infinity has no value and is flagged IMPLAUSIBLE (the
/// store and the wire hold finite values only).
pub fn plausibility(range: Option<Plausible>, value: f64) -> (Option<f64>, SampleFlags) {
    if !value.is_finite() {
        (None, SampleFlags::IMPLAUSIBLE)
    } else if range.is_some_and(|r| !r.contains(value)) {
        (Some(value), SampleFlags::IMPLAUSIBLE)
    } else {
        (Some(value), SampleFlags::NONE)
    }
}

/// A plausible range in readable units for the catalogue table.
pub fn plausible_text(unit: Unit, range: Option<Plausible>) -> String {
    let Some(r) = range else {
        return "any finite".to_owned();
    };
    let num = |v: f64| {
        if v.abs() >= 1e7 {
            format!("{v:e}")
        } else {
            let s = format!("{v:.4}");
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
    };
    let binary = |v: f64| -> Option<&'static str> {
        [
            (1_152_921_504_606_846_976.0, "1 EiB"),
            (1_125_899_906_842_624.0, "1 PiB"),
        ]
        .iter()
        .find(|(x, _)| *x == v)
        .map(|(_, t)| *t)
    };
    let one = |v: f64| match unit {
        Unit::Ratio => format!("{} %", num(v * 100.0)),
        // Clocks in GHz; a range below 1 MHz (a display's refresh rate, item 406) in Hz, where GHz read "0 GHz".
        Unit::Hertz if r.max >= 1e6 => format!("{} GHz", num(v / 1e9)),
        Unit::Byte => binary(v).map_or_else(|| format!("{} B", num(v)), str::to_owned),
        Unit::BytePerSecond => {
            binary(v).map_or_else(|| format!("{} B/s", num(v)), |t| format!("{t}/s"))
        }
        Unit::Count => num(v),
        Unit::PerSecond => format!("{}/s", num(v)),
        _ => format!("{} {}", num(v), unit.symbol()),
    };
    format!("{} to {}", one(r.min), one(r.max))
}

impl MetricSpec {
    /// The physical range of this row's metric ([`plausible_range`]).
    pub fn plausible(&self) -> Option<Plausible> {
        plausible_range(self.metric)
    }
}

/// Every row of `metric`, in catalogue order.
pub fn rows(metric: &str) -> impl Iterator<Item = &'static MetricSpec> + '_ {
    METRICS.iter().filter(move |m| m.metric == metric)
}

/// The row of (`metric`, `source`).
pub fn spec(metric: &str, source: &str) -> Option<&'static MetricSpec> {
    METRICS
        .iter()
        .find(|m| m.metric == metric && m.source == source)
}

/// Whether `metric` is in the catalogue (from any source).
pub fn is_known(metric: &str) -> bool {
    rows(metric).next().is_some()
}

/// How a series description disagrees with the catalogue.
#[derive(Debug, Clone, PartialEq)]
pub enum Mismatch {
    UnknownMetric(String),
    UnknownSource {
        metric: String,
        source: String,
    },
    Entity {
        metric: String,
        entity: String,
    },
    Unit {
        metric: String,
        expected: Unit,
        actual: Unit,
    },
    Kind {
        metric: String,
        expected: SeriesKind,
        actual: SeriesKind,
    },
    Resolution {
        metric: String,
        expected: f64,
        actual: f64,
    },
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Mismatch::UnknownMetric(m) => write!(f, "{m}: not in the metric catalogue"),
            Mismatch::UnknownSource { metric, source } => {
                write!(f, "{metric}: source {source} not in the metric catalogue")
            }
            Mismatch::Entity { metric, entity } => {
                write!(
                    f,
                    "{metric}: entity {entity} has a form the catalogue does not list"
                )
            }
            Mismatch::Unit {
                metric,
                expected,
                actual,
            } => write!(
                f,
                "{metric}: unit {} instead of {}",
                actual.symbol(),
                expected.symbol()
            ),
            Mismatch::Kind {
                metric,
                expected,
                actual,
            } => write!(f, "{metric}: kind {actual:?} instead of {expected:?}"),
            Mismatch::Resolution {
                metric,
                expected,
                actual,
            } => write!(f, "{metric}: resolution {actual} instead of {expected}"),
        }
    }
}

impl std::error::Error for Mismatch {}

fn same_resolution(a: f64, b: f64) -> bool {
    (a - b).abs() <= a.abs().max(b.abs()) * 1e-12
}

/// Checks a series description against its catalogue row.
pub fn check(desc: &SeriesDesc) -> Result<&'static MetricSpec, Mismatch> {
    let metric = desc.key.metric.as_str();
    let source = desc.key.source.as_str();
    if !is_known(metric) {
        return Err(Mismatch::UnknownMetric(metric.to_owned()));
    }
    let spec = spec(metric, source).ok_or_else(|| Mismatch::UnknownSource {
        metric: metric.to_owned(),
        source: source.to_owned(),
    })?;
    let form = EntityForm::of(&desc.key.entity);
    if !form.is_some_and(|f| spec.entities.contains(&f)) {
        return Err(Mismatch::Entity {
            metric: metric.to_owned(),
            entity: desc.key.entity.as_str().to_owned(),
        });
    }
    if desc.unit != spec.unit {
        return Err(Mismatch::Unit {
            metric: metric.to_owned(),
            expected: spec.unit,
            actual: desc.unit,
        });
    }
    if desc.kind != spec.kind {
        return Err(Mismatch::Kind {
            metric: metric.to_owned(),
            expected: spec.kind,
            actual: desc.kind,
        });
    }
    if !same_resolution(desc.resolution.lsb(), spec.resolution) {
        return Err(Mismatch::Resolution {
            metric: metric.to_owned(),
            expected: spec.resolution,
            actual: desc.resolution.lsb(),
        });
    }
    Ok(spec)
}

/// A series description built from the catalogue row of (`metric`, `source`) on `entity` (no counter bits).
pub fn desc(metric: &str, entity: EntityKey, source: &str) -> Result<SeriesDesc, Mismatch> {
    let unknown = || {
        if is_known(metric) {
            Mismatch::UnknownSource {
                metric: metric.to_owned(),
                source: source.to_owned(),
            }
        } else {
            Mismatch::UnknownMetric(metric.to_owned())
        }
    };
    let spec = spec(metric, source).ok_or_else(unknown)?;
    let (Ok(name), Ok(src), Some(resolution)) = (
        MetricName::new(spec.metric),
        SourceName::new(spec.source),
        Resolution::new(spec.resolution),
    ) else {
        return Err(unknown());
    };
    let d = SeriesDesc {
        key: SeriesKey {
            metric: name,
            entity,
            source: src,
        },
        unit: spec.unit,
        kind: spec.kind,
        resolution,
        counter_bits: None,
    };
    check(&d)?;
    Ok(d)
}

fn kind_label(kind: SeriesKind) -> &'static str {
    match kind {
        SeriesKind::Gauge => "gauge",
        SeriesKind::Delta => "delta",
        SeriesKind::State => "state",
    }
}

/// A resolution in readable units (`0.1 %`, `1 MHz`, `1 MiB`, `1 µs`).
pub fn resolution_text(unit: Unit, lsb: f64) -> String {
    let num = |v: f64| {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    match unit {
        Unit::Ratio => format!("{} %", num(lsb * 100.0)),
        Unit::Hertz if lsb >= 1e6 => format!("{} MHz", num(lsb / 1e6)),
        Unit::Joule if lsb < 1.0 => format!("{} mJ", num(lsb * 1e3)),
        Unit::Byte if lsb >= 1_048_576.0 => format!("{} MiB", num(lsb / 1_048_576.0)),
        Unit::BytePerSecond if lsb >= 1024.0 => format!("{} KiB/s", num(lsb / 1024.0)),
        Unit::Second if lsb < 1e-3 => format!("{} µs", num(lsb * 1e6)),
        Unit::Count => num(lsb),
        Unit::PerSecond => format!("{}/s", num(lsb)),
        _ => format!("{} {}", num(lsb), unit.symbol()),
    }
}

fn status_text(status: Status) -> String {
    match status {
        Status::Implemented(m) => m.to_owned(),
        Status::Planned(m) => format!("planned {m}"),
    }
}

/// The catalogue as the Markdown table of docs/design/metrics.md.
pub fn markdown_table() -> String {
    let mut out = String::from(
        "| Metric | Entities | Unit | Resolution | Plausible | Kind | Source | Provider | Status | Meaning |\n\
         |---|---|---|---|---|---|---|---|---|---|\n",
    );
    for m in METRICS {
        let entities: Vec<&str> = m.entities.iter().map(|e| e.label()).collect();
        out.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} | `{}` | {} | {} | {} |\n",
            m.metric,
            entities.join(", "),
            m.unit.symbol(),
            resolution_text(m.unit, m.resolution),
            plausible_text(m.unit, m.plausible()),
            kind_label(m.kind),
            m.source,
            m.provider,
            status_text(m.status),
            m.meaning.replace('|', "\\|"),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn every_row_has_valid_names_and_a_positive_resolution() {
        for m in METRICS {
            assert!(MetricName::new(m.metric).is_ok(), "{}", m.metric);
            assert!(SourceName::new(m.source).is_ok(), "{}", m.source);
            assert!(Resolution::new(m.resolution).is_some(), "{}", m.metric);
            assert!(!m.entities.is_empty(), "{}", m.metric);
            assert!(!m.meaning.is_empty(), "{}", m.metric);
        }
    }

    #[test]
    fn a_metric_and_source_pair_appears_once() {
        let mut seen = BTreeSet::new();
        for m in METRICS {
            assert!(
                seen.insert((m.metric, m.source)),
                "{} / {}",
                m.metric,
                m.source
            );
        }
    }

    /// The `metric` table of the store holds one unit and one kind per name (storage.md §4).
    #[test]
    fn every_source_of_a_metric_has_the_same_unit_and_kind() {
        let mut first: BTreeMap<&str, (Unit, SeriesKind)> = BTreeMap::new();
        for m in METRICS {
            let (unit, kind) = *first.entry(m.metric).or_insert((m.unit, m.kind));
            assert_eq!((unit, kind), (m.unit, m.kind), "{}", m.metric);
        }
    }

    /// storage.md §9: resolution = max(sensor LSB, analysis step); a row may be coarser, never finer.
    #[test]
    fn resolutions_are_never_finer_than_the_storage_table() {
        for m in METRICS {
            let step = match m.unit {
                Unit::Ratio => Some(RATIO),
                Unit::Celsius => Some(TEMP),
                Unit::Watt => Some(POWER),
                Unit::Ampere => Some(0.1),
                Unit::Volt => Some(1e-3),
                // A median of clock readings stored at 1 MHz is a whole or half MHz (N3C-F01, storage.md §9).
                Unit::Hertz if m.metric == "label.clock.reference" => Some(CLOCK / 2.0),
                // A display's refresh rate is no clock: the frame rate's step (item 406, storage.md §9).
                Unit::Hertz if m.metric == "session.display.refresh" => Some(REFRESH),
                Unit::Hertz => Some(CLOCK),
                Unit::RevolutionsPerMinute => Some(1.0),
                Unit::BytePerSecond if m.metric.starts_with("net.link.") => Some(LINK),
                Unit::BytePerSecond => Some(KIB_S),
                Unit::Byte => Some(MIB),
                Unit::Joule if m.kind == Delta => Some(ENERGY),
                _ => None,
            };
            if let Some(step) = step {
                assert!(
                    m.resolution >= step * (1.0 - 1e-12),
                    "{}: {} < {step}",
                    m.metric,
                    m.resolution
                );
            }
        }
    }

    #[test]
    fn every_entity_form_is_recognised_from_its_key() {
        let keys = [
            (EntityKey::system(), EntityForm::Sys),
            (EntityKey::memory(), EntityForm::Mem),
            (EntityKey::cpu_package(0), EntityForm::CpuPackage),
            (EntityKey::cpu_ccd(0, 1), EntityForm::CpuCcd),
            (EntityKey::cpu_core(0, 1, 9), EntityForm::CpuCore),
            (EntityKey::cpu_logical(0, 1, 9, 19), EntityForm::CpuLogical),
            (
                EntityKey::gpu(r"PCI\VEN_1002&DEV_7550\4&1").expect("gpu"),
                EntityForm::Gpu,
            ),
            (
                EntityKey::disk("Model", "S0").expect("disk"),
                EntityForm::Disk,
            ),
            (
                EntityKey::net("{00000000-0000-0000-0000-000000000001}").expect("net"),
                EntityForm::Net,
            ),
            (EntityKey::chip("kraken").expect("chip"), EntityForm::Chip),
            (
                EntityKey::chip("nct6687d-r.temp3").expect("chip input"),
                EntityForm::Chip,
            ),
        ];
        for (key, form) in &keys {
            assert_eq!(EntityForm::of(key), Some(*form), "{key}");
        }
        for form in EntityForm::ALL {
            assert!(keys.iter().any(|(_, f)| *f == form), "{form:?} has no key");
        }
    }

    #[test]
    fn desc_builds_a_description_that_passes_the_check() {
        let d = desc("cpu.busy", EntityKey::cpu_package(0), "pdh-cpu").expect("catalogued");
        assert_eq!(d.unit, Unit::Ratio);
        assert_eq!(d.resolution.lsb(), RATIO);
        assert_eq!(check(&d).map(|s| s.provider), Ok("cpu"));
    }

    #[test]
    fn check_names_each_kind_of_mismatch() {
        let good = desc("mem.used", EntityKey::memory(), "pdh-mem").expect("catalogued");
        let mut d = good.clone();
        d.key.metric = MetricName::new("mem.used_bytes").expect("name");
        assert!(matches!(check(&d), Err(Mismatch::UnknownMetric(_))));
        let mut d = good.clone();
        d.key.source = SourceName::new("ntqsi").expect("name");
        assert!(matches!(check(&d), Err(Mismatch::UnknownSource { .. })));
        let mut d = good.clone();
        d.key.entity = EntityKey::system();
        assert!(matches!(check(&d), Err(Mismatch::Entity { .. })));
        let mut d = good.clone();
        d.unit = Unit::Count;
        assert!(matches!(check(&d), Err(Mismatch::Unit { .. })));
        let mut d = good.clone();
        d.kind = SeriesKind::Delta;
        assert!(matches!(check(&d), Err(Mismatch::Kind { .. })));
        let mut d = good;
        d.resolution = Resolution::new(4096.0).expect("lsb");
        assert!(matches!(check(&d), Err(Mismatch::Resolution { .. })));
        assert!(matches!(
            desc("cpu.busy", EntityKey::cpu_package(0), "pdh"),
            Err(Mismatch::UnknownSource { .. })
        ));
        assert!(matches!(
            desc("cpu.parked", EntityKey::cpu_package(0), "pdh-cpu"),
            Err(Mismatch::Entity { .. })
        ));
    }

    #[test]
    fn resolutions_read_in_the_units_of_the_storage_table() {
        assert_eq!(resolution_text(Unit::Ratio, 1e-3), "0.1 %");
        assert_eq!(resolution_text(Unit::Hertz, 1e6), "1 MHz");
        assert_eq!(resolution_text(Unit::Joule, 1e-3), "1 mJ");
        assert_eq!(resolution_text(Unit::Byte, 1_048_576.0), "1 MiB");
        assert_eq!(resolution_text(Unit::BytePerSecond, 1024.0), "1 KiB/s");
        assert_eq!(resolution_text(Unit::Second, 1e-6), "1 µs");
        assert_eq!(resolution_text(Unit::Celsius, 0.125), "0.125 °C");
        assert_eq!(resolution_text(Unit::PerSecond, 0.1), "0.1/s");
        assert_eq!(resolution_text(Unit::Count, 1.0), "1");
    }

    /// DEC-125: every catalogued metric names its range (or `None`) exactly once, and no range names an
    /// unknown metric, so a new row cannot forget it.
    #[test]
    fn every_metric_has_one_plausible_range() {
        let mut seen = BTreeSet::new();
        for (m, r) in PLAUSIBLE {
            assert!(seen.insert(*m), "{m} twice");
            assert!(is_known(m), "{m} is not catalogued");
            if let Some(r) = r {
                assert!(
                    r.min.is_finite() && r.max.is_finite() && r.min < r.max,
                    "{m}"
                );
            }
        }
        for m in METRICS {
            assert!(
                seen.contains(m.metric),
                "{} has no plausible range",
                m.metric
            );
        }
    }

    #[test]
    fn plausibility_keeps_finite_values_and_flags_the_impossible_ones() {
        let t = plausible_range("gpu.temp");
        assert_eq!(plausibility(t, 45.0), (Some(45.0), SampleFlags::NONE));
        assert_eq!(plausibility(t, 200.0), (Some(200.0), SampleFlags::NONE));
        assert_eq!(
            plausibility(t, 6553.5),
            (Some(6553.5), SampleFlags::IMPLAUSIBLE)
        );
        assert_eq!(
            plausibility(t, -273.0),
            (Some(-273.0), SampleFlags::IMPLAUSIBLE)
        );
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(plausibility(t, v), (None, SampleFlags::IMPLAUSIBLE));
            assert_eq!(plausibility(None, v), (None, SampleFlags::IMPLAUSIBLE));
        }
        assert_eq!(
            plausibility(None, -1e300),
            (Some(-1e300), SampleFlags::NONE)
        );
        // Counter drift a little past 100 % is tolerated; a negative or wrapped byte count is not.
        assert!(plausible_range("cpu.privileged").is_some_and(|r| r.contains(1.015)));
        assert!(plausible_range("mem.used").is_some_and(|r| !r.contains(-1.0)));
        assert!(plausible_range("mem.used").is_some_and(|r| !r.contains(2f64.powi(64))));
    }

    /// The ranges are generous (DEC-125): readings unusual but possible on consumer
    /// hardware stay plausible.
    #[test]
    fn unusual_but_possible_readings_stay_plausible() {
        let ok = |m: &str, v: f64| {
            assert!(
                plausible_range(m).is_none_or(|r| r.contains(v)),
                "{m} = {v}"
            );
        };
        ok("cpu.tctl", -35.0);
        ok("cpu.tctl", 115.0);
        ok("gpu.temp.hotspot", 125.0);
        ok("cpu.freq.actual", 9.1e9);
        ok("gpu.power.board", 1_200.0);
        ok("board.voltage", 12.6);
        ok("board.fan.speed", 22_000.0);
        ok("cpu.utility", 3.2);
        ok("disk.wear", 2.55);
        ok("net.wifi.rssi", -95.0);
        ok("mem.total", 2.0 * 2f64.powi(40));
    }

    /// Property (DEC-125): over random bit patterns and every metric, the check never panics, keeps every finite
    /// value unchanged, gives no value only for NaN and infinities, and flags exactly the values outside the range.
    #[test]
    fn plausibility_property_over_random_values() {
        perfy_testkit::check("plausibility", 50_000, |rng, _| {
            let v = if rng.chance(0.5) {
                f64::from_bits(rng.next_u64())
            } else {
                rng.range_i64(-100_000, 100_000) as f64 / 7.0
            };
            let (metric, range) = PLAUSIBLE[rng.below(PLAUSIBLE.len() as u64) as usize];
            let (value, flags) = plausibility(range, v);
            let expected_flag = !v.is_finite() || range.is_some_and(|r| !r.contains(v));
            let ok = flags.contains(SampleFlags::IMPLAUSIBLE) == expected_flag
                && (flags == SampleFlags::NONE || flags == SampleFlags::IMPLAUSIBLE)
                && match value {
                    Some(x) => v.is_finite() && x.to_bits() == v.to_bits(),
                    None => !v.is_finite(),
                };
            if ok {
                Ok(())
            } else {
                Err(format!("{metric}: {v:e} gave {value:?} {flags:?}"))
            }
        });
    }

    /// Item 309, ING-08: the limits and the non-core power have the bounds of configurations a CPU can have: a
    /// PPT limit from 1 W, power and current limits up to 10 000 W and 10 000 A (Intel's 4 095.875 W "no limit"
    /// inside), a non-core power from -5 W. Failed before: a PPT limit of 0, the EDC limit of 9.8e8 A and a
    /// non-core power of -100 W were not flagged.
    #[test]
    fn limits_and_the_non_core_power_have_the_bounds_of_a_running_cpu() {
        let flagged = |metric: &str, v: f64| {
            plausibility(plausible_range(metric), v).1 == SampleFlags::IMPLAUSIBLE
        };
        for (metric, v, want) in [
            ("cpu.ppt.limit", 0.0, true),
            ("cpu.ppt.limit", 0.2, true),
            ("cpu.ppt.limit", 1.0, false),
            ("cpu.ppt.limit", 200.0, false),
            ("cpu.ppt.limit", 10_000.0, false),
            ("cpu.ppt.limit", 7.81e8, true),
            ("cpu.tdc.limit", 0.0, false),
            ("cpu.tdc.limit", 3_910.9, false),
            ("cpu.tdc.limit", 1.85e8, true),
            ("cpu.edc.limit", 225.0, false),
            ("cpu.edc.limit", 9.83e8, true),
            ("cpu.pl1.limit", 4_095.875, false),
            ("cpu.pl2.limit", 4_095.875, false),
            ("cpu.pl1.limit", 10_000.5, true),
            ("cpu.pl1.time", 28.0, false),
            ("cpu.power.noncore", 17.1, false),
            ("cpu.power.noncore", -5.0, false),
            ("cpu.power.noncore", -5.1, true),
            ("cpu.power.noncore", -100.0, true),
        ] {
            assert_eq!(flagged(metric, v), want, "{metric} {v}");
        }
    }

    #[test]
    fn plausible_ranges_read_in_the_unit() {
        assert_eq!(plausible_text(Unit::Celsius, P_TEMP), "-40 °C to 200 °C");
        assert_eq!(plausible_text(Unit::Ratio, P_SHARE), "-5 % to 105 %");
        assert_eq!(plausible_text(Unit::Byte, P_BYTES), "0 B to 1 EiB");
        assert_eq!(plausible_text(Unit::Hertz, P_CLOCK), "0 GHz to 15 GHz");
        // Item 406: a refresh rate reads in Hz ("0 GHz to 0 GHz" before).
        assert_eq!(
            plausible_text(Unit::Hertz, Some(REFRESH_RANGE)),
            "1 Hz to 10000 Hz"
        );
        assert_eq!(plausible_text(Unit::Count, None), "any finite");
    }

    /// Item 406: the active refresh rate is a per-second gauge of the agent in Hz at the frame rate's 0.01 step; its
    /// plausible range keeps every real mode (24p film to the 1 000 Hz monitors of 2026, with a tenfold margin) and
    /// no garbage (0, negatives, a read's 4.3e9 Hz, NaN, infinities).
    #[test]
    fn the_display_refresh_rate_is_a_plausible_hertz_series_of_the_agent() {
        let row = spec("session.display.refresh", "agent").expect("catalogued");
        assert_eq!(
            (row.entities, row.unit, row.kind, row.resolution),
            (&[Sys][..], Unit::Hertz, Gauge, 0.01)
        );
        assert_eq!(row.plausible(), Some(REFRESH_RANGE));
        for hz in [
            1.0, 23.976, 59.94, 60.0, 143.856, 1_000.0, 1_100.0, 10_000.0,
        ] {
            assert!(REFRESH_RANGE.contains(hz), "{hz}");
        }
        for hz in [
            0.0,
            -0.0,
            -60.0,
            0.999,
            1e-300,
            10_000.01,
            4_294_967_295.0,
            f64::MAX,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert!(!REFRESH_RANGE.contains(hz), "{hz}");
        }
    }

    /// Item 466: the display that shows the foreground window is a per-second state of the agent, a whole index of the
    /// inventory's display list from 0 to 15; its plausible range holds no negative, larger or non-finite value.
    #[test]
    fn the_display_index_is_a_state_series_of_the_agent_from_0_to_15() {
        let row = spec("session.display.index", "agent").expect("catalogued");
        assert_eq!(
            (row.entities, row.unit, row.kind, row.resolution),
            (&[Sys][..], Unit::Count, State, 1.0)
        );
        assert_eq!(row.plausible(), Some(DISPLAY_INDEX_RANGE));
        for i in [0.0, 1.0, 15.0] {
            assert!(DISPLAY_INDEX_RANGE.contains(i), "{i}");
        }
        for i in [-1.0, -0.5, 15.5, 16.0, 255.0, f64::NAN, f64::INFINITY] {
            assert!(!DISPLAY_INDEX_RANGE.contains(i), "{i}");
        }
    }
}
