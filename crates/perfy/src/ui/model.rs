//! The UI's view of the collector: the series catalogue with display labels and domains, the latest value and a
//! 15-minute ring of every series (Now sparklines), and the last status, diagnostics, inventory and process rows.
//! It is updated only from session [`Event`]s, so the same pages render pipe and trace data. Ages are measured
//! against the wall clock (UIR-07): the shell sets the clock's reading with [`Model::set_now`] before each frame,
//! and `age` and `current_label` take it as an argument. Ring statistics come from one function (`ring_stats`).

use crate::ui::kept::{Kept, Tracked};
use crate::ui::source::{Event, SourceError, TopProcesses};
use perfy_analyze::label::{LabelReason, State};
use perfy_analyze::score::ResourceKind;
use perfy_analyze::workload::Workload;
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesId, unescape_part};
use perfy_model::time::Timestamp;
use perfy_wire::ui::{CatalogReply, DiagnosticsReply, HelloAck, InventorySnapshot, StatusReply};
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

/// Span of the live ring kept per series (the collector's live ring holds 15 minutes, ipc.md §6.5).
pub const LIVE_SPAN_US: i64 = 15 * 60 * 1_000_000;

/// How much less than [`LIVE_SPAN_US`] the rings may cover and still count as the whole 15 minutes
/// ([`Model::ring_start`]): the service's ring keeps the frames of the last 15 minutes by tick, so a full replay
/// starts a second or so after the 15 minutes before the latest tick.
pub const RING_FULL_SLACK_US: i64 = 5_000_000;

/// How long a named fan header must read 0 rpm before Now says no fan is detected on it (BC-286): one minute, so
/// that a fan that just stopped still reads "0 rpm".
pub const EMPTY_FAN_SPAN_US: i64 = 60 * 1_000_000;

/// The words that name one of several AMD GPUs in a sentence of the agent's GPU status ([`Model::adlx_gpu_words`]).
pub const ONE_GPU: &str = "one GPU";

/// The sampling period of a source not listed as slow, in µs: one second (BC-2901, [`Model::judged_period`]).
pub const PER_SECOND_US: i64 = 1_000_000;

/// How many of a series' latest intervals between two samples its period is the median of ([`Live::period_us`],
/// BC-3048): a few irregular intervals (fewer than 5 of the last 9) leave the period as it was, and a series whose
/// cadence changes for good takes its new period at the fifth interval.
pub const PERIOD_GAPS: usize = 9;

/// The Now page's sections, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Domain {
    Cpu,
    Memory,
    Gpu,
    Board,
    Cooling,
    Frames,
    Disk,
    Network,
    /// The power source, Energy saver, the effective power mode and the battery (LAP-06): a Measurements
    /// section, no Now card (LAP-D2).
    Power,
    Process,
    /// The console session's values from the agent (shown in the Now page's session line, not as a card).
    Session,
    Other,
}

impl Domain {
    pub const ALL: [Domain; 12] = [
        Domain::Cpu,
        Domain::Memory,
        Domain::Gpu,
        Domain::Board,
        Domain::Cooling,
        Domain::Frames,
        Domain::Disk,
        Domain::Network,
        Domain::Power,
        Domain::Process,
        Domain::Session,
        Domain::Other,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Domain::Cpu => "CPU",
            Domain::Memory => "Memory",
            Domain::Gpu => "GPU",
            Domain::Board => "Board and fans",
            Domain::Cooling => "Cooler",
            Domain::Frames => "Frame timing",
            Domain::Disk => "Disks",
            Domain::Network => "Network",
            Domain::Power => "Power and battery",
            Domain::Process => "Processes",
            Domain::Session => "Session",
            Domain::Other => "Other",
        }
    }

    /// The section of a metric, by its domain (the first word of its name).
    pub fn of_metric(metric: &str) -> Domain {
        match metric.split('.').next().unwrap_or_default() {
            "cpu" => Domain::Cpu,
            "mem" => Domain::Memory,
            "gpu" => Domain::Gpu,
            "board" => Domain::Board,
            "cooler" => Domain::Cooling,
            "frame" => Domain::Frames,
            "disk" => Domain::Disk,
            "net" => Domain::Network,
            "power" | "battery" => Domain::Power,
            "proc" => Domain::Process,
            "session" => Domain::Session,
            _ => Domain::Other,
        }
    }
}

/// Display labels of the metrics the UI knows (docs/design/metrics.md); others show their name. Every key is a
/// catalogue metric (`labels_name_catalogue_metrics`).
const METRIC_LABELS: &[(&str, &str)] = &[
    ("cpu.busy", "Load"),
    ("cpu.utility", "Utility"),
    ("cpu.privileged", "Privileged time"),
    ("cpu.dpc", "DPC time"),
    ("cpu.interrupt", "Interrupt time"),
    ("cpu.performance", "Performance"),
    ("cpu.parked", "Parked"),
    ("cpu.freq.actual", "Clock"),
    ("cpu.freq.effective", "Effective clock"),
    ("cpu.power.package", "Package power"),
    ("cpu.power.cores", "Cores power"),
    ("cpu.power.core", "Core power"),
    ("cpu.power.noncore", "Non-core power"),
    ("cpu.energy.package", "Package energy"),
    ("cpu.energy.core", "Core energy"),
    ("cpu.tctl", "Tctl"),
    ("cpu.temp.ccd", "Temperature"),
    ("cpu.ppt", "PPT"),
    ("cpu.ppt.limit", "PPT limit"),
    ("cpu.tdc", "TDC"),
    ("cpu.tdc.limit", "TDC limit"),
    ("cpu.edc", "EDC"),
    ("cpu.edc.limit", "EDC limit"),
    ("cpu.htc.limit", "HTC limit"),
    ("cpu.voltage.core", "Core voltage"),
    ("cpu.voltage.soc", "SoC voltage"),
    ("cpu.temp.package", "Package temperature"),
    ("cpu.temp.core", "Core temperature"),
    ("cpu.temp.limit", "Temperature limit"),
    ("cpu.throttle", "Throttle reasons"),
    ("cpu.pl1.limit", "PL1"),
    ("cpu.pl2.limit", "PL2"),
    ("cpu.pl1.time", "PL1 time window"),
    ("cpu.power.graphics", "Graphics power"),
    ("cpu.energy.graphics", "Graphics energy"),
    ("cpu.power.dram", "Memory power"),
    ("cpu.energy.dram", "Memory energy"),
    ("cpu.performance.limit", "Performance limit"),
    ("cpu.performance.limit.flags", "Performance limit flags"),
    ("cpu.queue.ready", "Ready threads"),
    ("cpu.context_switches", "Context switches"),
    ("cpu.system_calls", "System calls"),
    ("cpu.thread.max_busy", "Busiest thread"),
    ("cpu.thread.saturated", "Saturated threads"),
    ("mem.used", "Used"),
    ("mem.available", "Available"),
    ("mem.commit", "Committed"),
    ("mem.commit.limit", "Commit limit"),
    ("mem.dimm.temp", "Temperature"),
    ("mem.total", "Total"),
    ("mem.standby", "Standby cache"),
    ("mem.modified", "Modified"),
    ("mem.free", "Free"),
    ("mem.standby.lifetime", "Standby cache lifetime"),
    ("mem.compressed", "Compressed"),
    ("mem.pagefile.usage", "Page file usage"),
    ("mem.page_faults", "Page faults"),
    ("mem.pages_input", "Pages read"),
    ("mem.pages_output", "Pages written"),
    ("mem.repurposed", "Repurposed pages"),
    ("gpu.util", "Load"),
    ("gpu.util.3d", "3D load"),
    ("gpu.util.compute", "Compute load"),
    ("gpu.util.copy", "Copy load"),
    ("gpu.util.video_codec", "Video codec load"),
    ("gpu.util.other", "Other engines load"),
    ("gpu.util.memory", "Memory controller load"),
    ("gpu.vram.dedicated", "Dedicated VRAM"),
    ("gpu.vram.shared", "Shared memory"),
    // Item 434: the series is being withdrawn (per-process dedicated usage counts shared memory once per process,
    // so it cannot be subtracted from the adapter's). The label stays while the catalogue holds the series
    // (`every_catalogue_metric_has_a_label`) and goes with it.
    ("gpu.vram.used", "VRAM used"),
    ("gpu.vram.evicted", "Evicted VRAM"),
    // Item 434: the row shows the program's image name, or "process <id>" (`gpu_users`), not an ID alone.
    ("gpu.proc.first.pid", "Largest GPU memory user"),
    ("gpu.proc.first.local", "Largest user's VRAM"),
    ("gpu.proc.first.non_local", "Largest user's shared memory"),
    ("gpu.proc.second.pid", "Second GPU memory user"),
    ("gpu.proc.second.local", "Second user's VRAM"),
    ("gpu.proc.second.non_local", "Second user's shared memory"),
    ("gpu.temp", "Temperature"),
    ("gpu.temp.hotspot", "Hotspot temperature"),
    ("gpu.temp.memory", "Memory temperature"),
    ("gpu.power.board", "Board power"),
    ("gpu.power.limit", "Board power limit"),
    ("gpu.temp.hotspot.limit", "Hotspot limit"),
    ("gpu.clock", "Clock"),
    ("gpu.clock.memory", "Memory clock"),
    ("gpu.clock.reasons", "Clock limit reasons"),
    ("gpu.pstate", "Performance state"),
    ("gpu.pcie.tx", "PCIe sent"),
    ("gpu.pcie.rx", "PCIe received"),
    ("gpu.pcie.gen", "PCIe generation"),
    ("gpu.pcie.width", "PCIe lanes"),
    ("gpu.pcie.gen.max", "PCIe generation, highest allowed"),
    ("gpu.pcie.width.max", "PCIe lanes, highest allowed"),
    ("gpu.fan.speed", "Fan"),
    ("gpu.fan.duty", "Fan duty"),
    ("gpu.voltage", "Voltage"),
    ("board.temp", "Temperature"),
    ("board.temp.zone", "Temperature"),
    ("board.voltage", "Voltage"),
    ("board.fan.speed", "Speed"),
    ("board.fan.duty", "Duty"),
    ("cooler.temp.coolant", "Coolant"),
    ("cooler.pump.speed", "Pump"),
    ("cooler.pump.duty", "Pump duty"),
    ("cooler.fan.speed", "Fan"),
    ("cooler.fan.duty", "Fan duty"),
    ("frame.fps", "Frame rate"),
    ("frame.time.p50", "Frame time p50"),
    ("frame.time.p99", "Frame time p99"),
    ("frame.cpu.busy", "CPU busy per frame"),
    ("frame.cpu.wait", "CPU wait per frame"),
    ("frame.gpu.busy", "GPU busy per frame"),
    ("frame.latency.display", "Display latency"),
    ("frame.latency.input", "Input latency"),
    ("frame.dropped", "Dropped frames"),
    ("frame.present_mode", "Present mode"),
    ("frame.sync_interval", "Vsync"),
    ("frame.pid", "Target PID"),
    ("frame.capture.cpu", "Capture CPU"),
    ("frame.capture.rejected", "Rejected rows"),
    ("session.interactive", "Interactive"),
    ("session.game_mode", "Game Mode"),
    ("session.game_listed", "Listed as a game"),
    ("session.display.refresh", "Display refresh rate"),
    ("session.display.index", "Display of the foreground window"),
    ("label.state", "State"),
    ("label.reason", "State reason"),
    ("label.workload", "Workload"),
    ("label.confidence", "Confidence"),
    ("label.headroom", "Frame headroom"),
    ("label.tags", "Tags"),
    ("label.version", "Classifier version"),
    ("label.score.cpu_all", "CPU (all cores) score"),
    ("label.score.cpu_1t", "CPU (single thread) score"),
    ("label.score.mem", "Memory score"),
    ("label.score.commit", "Commit charge score"),
    ("label.score.mem_bw", "Memory bandwidth score"),
    ("label.score.gpu", "GPU score"),
    ("label.score.vram", "VRAM score"),
    ("label.score.disk", "Disk score"),
    ("label.score.net", "Network score"),
    ("label.role.cpu_all", "CPU (all cores) role"),
    ("label.role.cpu_1t", "CPU (single thread) role"),
    ("label.role.mem", "Memory role"),
    ("label.role.commit", "Commit charge role"),
    ("label.role.mem_bw", "Memory bandwidth role"),
    ("label.role.gpu", "GPU role"),
    ("label.role.vram", "VRAM role"),
    ("label.role.disk", "Disk role"),
    ("label.role.net", "Network role"),
    ("label.clock.reference", "CPU (all cores) reference clock"),
    ("disk.busy", "Active time"),
    ("disk.read.bytes", "Read"),
    ("disk.write.bytes", "Write"),
    ("disk.read.latency", "Read latency"),
    ("disk.write.latency", "Write latency"),
    ("disk.read.ops", "Reads"),
    ("disk.write.ops", "Writes"),
    ("disk.queue", "Queue length"),
    ("disk.temp", "Temperature"),
    ("disk.wear", "Wear"),
    ("disk.spare", "Available spare"),
    ("disk.critical_warning", "Critical warning"),
    ("disk.media_errors", "Media errors"),
    ("disk.unsafe_shutdowns", "Unsafe shutdowns"),
    ("disk.written", "Written"),
    ("disk.throttle.time", "Thermal throttling time"),
    ("disk.reallocated", "Reallocated sectors"),
    ("disk.pending", "Pending sectors"),
    ("disk.uncorrectable", "Uncorrectable sectors"),
    ("disk.crc_errors", "CRC errors"),
    ("disk.fill", "Fill level"),
    ("disk.free", "Free space"),
    ("net.rx", "Received"),
    ("net.tx", "Sent"),
    ("net.rx.errors", "Receive errors"),
    ("net.tx.errors", "Send errors"),
    ("net.rx.discards", "Receive discards"),
    ("net.tx.discards", "Send discards"),
    ("net.link.rx", "Receive link speed"),
    ("net.link.tx", "Send link speed"),
    ("net.wifi.rssi", "Wi-Fi signal"),
    ("net.tcp.retransmits", "TCP retransmits"),
    ("proc.count", "Processes"),
    ("proc.threads", "Threads"),
    ("proc.handles", "Handles"),
    ("self.cpu.time", "Collector CPU time"),
    ("self.mem.working_set", "Collector working set"),
    ("self.mem.private", "Collector private bytes"),
    ("self.handles", "Collector handles"),
    ("self.threads", "Collector threads"),
    ("self.relabel.busy", "Collector relabel busy time"),
    ("self.relabel.done", "Collector relabel stored data done"),
    ("self.relabel.pending", "Collector relabel stored data left"),
    ("self.relabel.pause", "Collector relabel pause"),
    ("self.relabel.time_left", "Collector relabel time left"),
    // Power state and batteries (catalogue rows of LAP-02; the labels of laptop.md LAP-06).
    ("power.effective_mode", "Effective power mode"),
    ("power.saver", "Energy saver"),
    ("power.ac", "Power source"),
    ("battery.charge", "Battery charge"),
    ("battery.energy", "Battery energy"),
    ("battery.rate", "Battery charge rate"),
    ("battery.capacity.full", "Full-charge capacity"),
    ("battery.capacity.design", "Design capacity"),
    ("battery.cycles", "Charge cycles"),
];

/// Labels that depend on the source: ADLX's `gpu.temp` is the edge temperature, NVML's the die temperature (D3DKMT's
/// is not specified).
const SOURCE_LABELS: &[(&str, &str, &str)] = &[
    ("gpu.temp", "adlx", "Edge temperature"),
    ("gpu.temp", "nvml", "Die temperature"),
];

/// The display label of a metric written by `source`.
pub fn metric_label(metric: &str, source: &str) -> String {
    if let Some((_, _, l)) = SOURCE_LABELS
        .iter()
        .find(|(m, s, _)| *m == metric && *s == source)
    {
        return (*l).to_owned();
    }
    METRIC_LABELS
        .iter()
        .find(|(m, _)| *m == metric)
        .map_or_else(|| metric.to_owned(), |(_, l)| (*l).to_owned())
}

/// A Super I/O input of a chip entity name (`nct6687d-r.temp4`): the input (`temp4`) and its probable board name
/// from the profile, `None` for an input without a checked name.
fn board_input(name: &str) -> Option<(&str, Option<&'static str>)> {
    let input = name.strip_prefix("nct6687d-r.")?;
    let split = input
        .find(|c: char| c.is_ascii_digit())
        .unwrap_or(input.len());
    let (kind, number) = input.split_at(split);
    // The names of the MSI profile, from its table (BC-276: one table, no copy here); an input number it does not
    // read (a gap) has no name.
    let profile = &perfy_model::board::nct6687::MSI;
    let probable = number.parse::<usize>().ok().and_then(|n| match kind {
        "temp" => (*profile.temperatures.get(n)?)?.label,
        "vin" => (*profile.voltages.get(n)?)?.label,
        "fan" => (*profile.fans.get(n)?)?.label,
        _ => None,
    });
    Some((input, probable))
}

/// The label of a chip entity (`chip/<name>`): Super I/O inputs with their probable board name, DDR5 hubs by
/// SMBus address, the Kraken.
fn chip_label(name: &str) -> String {
    if let Some((input, probable)) = board_input(name) {
        return match probable {
            Some(p) => format!("Board {input} ({p})"),
            None => format!("Board {input}"),
        };
    }
    if let Some(address) = name.strip_prefix("spd5118-") {
        return format!("DIMM 0x{address}");
    }
    if name == "kraken" {
        return "Kraken".to_owned();
    }
    if let Some(zone) = name.strip_prefix(THERMAL_ZONE_CHIP) {
        return thermal_zone_label(zone);
    }
    name.to_owned()
}

/// The prefix of an ACPI thermal zone's chip name (`chip/acpitz:\_tz.thm0`, item 241).
const THERMAL_ZONE_CHIP: &str = "acpitz:";

/// The label of an ACPI thermal zone by its path: `Thermal zone THM0` for `\_tz.thm0` (the last name of the path, in
/// upper case as ACPI writes it); `Thermal zone` for an empty one.
fn thermal_zone_label(path: &str) -> String {
    let last = path
        .rsplit(['.', '\\'])
        .find(|p| !p.is_empty())
        .unwrap_or_default();
    if last.is_empty() {
        "Thermal zone".to_owned()
    } else {
        format!("Thermal zone {}", last.to_ascii_uppercase())
    }
}

/// The metric of the ACPI thermal zones (item 241).
pub const THERMAL_ZONE: &str = "board.temp.zone";

/// The CPU temperatures: while one is read, the ACPI thermal zones are not shown by default (DEC-202), since which
/// sensor a zone reads is the firmware's choice.
pub const CPU_TEMPERATURES: [&str; 3] = ["cpu.tctl", "cpu.temp.ccd", "cpu.temp.package"];

/// The label of a core group or core entity (`cpu/pkg0/ccd1` → `CPU CCD 1`, `cpu/pkg0/ccd0/core3` → `CPU CCD 0 core
/// 3`); by the inventory's CPU facts ([`CpuFacts`], cpu-support.md §5.3) the same entities read `CPU P-cores`,
/// `CPU E-cores 2`, `CPU P-core 3`, `CPU All cores`; the V-Cache group (`vcache`, the relative rule when the facts
/// name no vendor) reads `CPU CCD 0 (V-Cache)`. On a machine with several processors (DEC-190) a package reads
/// `Processor 2`, and groups and cores carry the processor's mark: `CPU All cores (P2)`, `CPU core 24 (P2)`. `None`
/// for any other key.
fn cpu_group_label(
    key: &str,
    facts: &crate::ui::cpu_view::CpuFacts,
    vcache: Option<u16>,
) -> Option<String> {
    use crate::ui::cpu_view::{CpuEntity, GroupKind, parse_entity};
    match parse_entity(key)? {
        CpuEntity::Ccd { package, ccd } => {
            Some(format!("CPU {}", facts.group_label(package, ccd, vcache)))
        }
        CpuEntity::Core { package, ccd, core } => Some(match facts.kind(package, ccd) {
            GroupKind::PCores | GroupKind::ECluster => {
                format!("CPU {}", facts.core_label(package, ccd, core))
            }
            GroupKind::Cores => facts.processor_marked(package, format!("CPU core {core}")),
            GroupKind::Ccd | GroupKind::Unknown => format!(
                "CPU {} core {core}",
                facts.group_label(package, ccd, vcache)
            ),
        }),
        CpuEntity::Package { package } if facts.several_packages() => {
            Some(crate::ui::cpu_view::processor_label(package))
        }
        CpuEntity::Package { .. } | CpuEntity::Logical { .. } => None,
    }
}

/// The display label of an entity key (`cpu/pkg0` → `CPU package 0`; disks show their model; GPUs their PCI vendor
/// and device ids; network adapters their position in the catalogue). `ordinal` is an adapter's position in the
/// catalogue, and a drive's number among the catalogue's drives of its model when it shares it with another
/// (`device_names::drive_numbers`, BC-3041: "WD_BLACK SN850X 4000GB #2"; 0 for a drive without a number).
fn entity_label(key: &str, ordinal: usize) -> String {
    let mut parts = key.split('/');
    let kind = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    let num = |p: &str, prefix: &str| p.strip_prefix(prefix).unwrap_or(p).to_owned();
    match (kind, rest.as_slice()) {
        ("sys", _) => "System".to_owned(),
        ("mem", _) => "Memory".to_owned(),
        ("cpu", [pkg]) => format!("CPU package {}", num(pkg, "pkg")),
        ("cpu", [_, _] | [_, _, _]) => {
            cpu_group_label(key, &Default::default(), None).unwrap_or_else(|| key.to_owned())
        }
        ("cpu", [_, _, core, lp]) => {
            format!("CPU core {} thread {}", num(core, "core"), num(lp, "lp"))
        }
        ("gpu", [id]) => {
            let id = unescape_part(id).unwrap_or_default().to_ascii_uppercase();
            let field = |name: &str| {
                id.split(['\\', '&'])
                    .find_map(|f| f.strip_prefix(name))
                    .map(|v| v.chars().take(4).collect::<String>())
            };
            match (field("VEN_"), field("DEV_")) {
                (Some(v), Some(d)) => format!("GPU {v}:{d}"),
                _ => "GPU".to_owned(),
            }
        }
        ("disk", [model, _]) => {
            let model = unescape_part(model).unwrap_or_else(|| "Disk".to_owned());
            match ordinal {
                0 => model,
                n => format!("{model} #{n}"),
            }
        }
        ("net", _) => format!("Network adapter {ordinal}"),
        ("chip", [name]) => {
            unescape_part(name).map_or_else(|| "Chip".to_owned(), |n| chip_label(&n))
        }
        _ => key.to_owned(),
    }
}

/// One catalogue entry with its display names.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesInfo {
    pub id: SeriesId,
    pub desc: SeriesDesc,
    pub domain: Domain,
    pub metric_label: String,
    pub entity_label: String,
}

impl SeriesInfo {
    /// `<entity>: <metric>`, unique per series on a page; also the accessible name of its value.
    pub fn caption(&self) -> String {
        format!("{}: {}", self.entity_label, self.metric_label)
    }

    pub fn metric(&self) -> &str {
        self.desc.key.metric.as_str()
    }

    /// The Super I/O input of the series (`temp0`, `vin4`, `fan1`) and its board name from the profile (`CPU`,
    /// `Vcore`, `PUMP_SYS1`; `None` for an input without a checked name); `None` on other entities.
    pub fn board_input(&self) -> Option<(String, Option<&'static str>)> {
        let name = unescape_part(self.desc.key.entity.as_str().strip_prefix("chip/")?)?;
        board_input(&name).map(|(input, probable)| (input.to_owned(), probable))
    }

    /// Whether the series belongs to a Super I/O input without a board name in the profile (BC-286): such an
    /// input may be unconnected on this board.
    pub fn is_unnamed_board_input(&self) -> bool {
        self.desc
            .key
            .entity
            .as_str()
            .strip_prefix("chip/")
            .and_then(unescape_part)
            .and_then(|n| board_input(&n).map(|(_, name)| name.is_none()))
            .unwrap_or(false)
    }

    /// Whether the series is one of the classifier's `label.*` series (UIR-08: Now shows them through the limiter
    /// line and its hover text instead of rows of the Other card).
    pub fn is_classifier(&self) -> bool {
        self.metric().starts_with("label.")
    }
}

/// Latest value and the 15-minute ring of one series.
#[derive(Debug, Clone, Default)]
pub struct Live {
    pub last: Option<(Timestamp, Option<f64>, SampleFlags)>,
    /// (tick µs, value) of valid samples, oldest first.
    pub ring: VecDeque<(i64, f64)>,
    /// The series' period in µs: the median of its latest [`PERIOD_GAPS`] intervals between two samples (the lower
    /// one of an even count: 1 s and 600 s give 1 s, not a 600 s period that keeps a lost value current for 25
    /// minutes, BC-2901), `None` before its second sample (BC-3048). A source written once per reading (DEC-223)
    /// leaves its series out of the ticks between two readings, and one reading found a tick late is followed by one
    /// found a tick early: the shortest interval made a 2 s series a 1 s one for the whole connection, and its value
    /// then read as old at every cycle without a sample (a fan step pending its confirmation, a busy bus).
    pub period_us: Option<i64>,
    /// The latest intervals between two samples, in µs, oldest first: at most [`PERIOD_GAPS`].
    pub gaps: VecDeque<i64>,
}

impl Live {
    /// Notes the interval `gap` (µs, positive) before a new sample and takes the period again ([`Live::period_us`]).
    pub fn note_gap(&mut self, gap: i64) {
        while self.gaps.len() >= PERIOD_GAPS {
            self.gaps.pop_front();
        }
        self.gaps.push_back(gap);
        let mut sorted = [0i64; PERIOD_GAPS];
        for (slot, g) in sorted.iter_mut().zip(&self.gaps) {
            *slot = *g;
        }
        let n = self.gaps.len().min(PERIOD_GAPS);
        // The lower median: the middle one of an odd count, the shorter middle one of an even count.
        self.period_us = sorted.get_mut(..n).and_then(|held| {
            held.sort_unstable();
            held.get(n.saturating_sub(1) / 2).copied()
        });
    }
}

/// How current the latest sample of a series is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// A value from the latest sample due.
    Fresh,
    /// The latest sample has no value; its flags say why (STALE, SOURCE_ERROR).
    NoValue(SampleFlags),
    /// No sample for more than two and a half periods before the clock's reading.
    Old { age_us: i64 },
    /// A value flagged ESTIMATED (R19-F02): derived from part of its inputs, shown weak, as an old value. The CPU
    /// provider's (`pdh-cpu`, `processors`) is the mean or maximum of a CCD, package or core over the logical
    /// processors that had a reading when one had none (sensors.md §3.1), the flag's only writer since item 309
    /// (DEC-223: no source carries a reading through a busy bus any more; a held reading is not written again). A
    /// value of another source flagged so is said in general words ([`estimated_text`]).
    Estimated { processors: bool },
    /// The latest sample is flagged IMPLAUSIBLE (DEC-125): kept as read (or without a value) and shown tagged,
    /// never as a normal reading and never in statistics.
    Implausible,
}

impl Freshness {
    pub fn is_fresh(self) -> bool {
        self == Freshness::Fresh
    }

    /// The text shown next to a value.
    pub fn text(self) -> String {
        match self {
            Freshness::Fresh => "fresh".to_owned(),
            Freshness::NoValue(f) if f.contains(SampleFlags::SOURCE_ERROR) => {
                "source error".to_owned()
            }
            Freshness::NoValue(f) if f.contains(SampleFlags::STALE) => {
                "stale: no reading".to_owned()
            }
            Freshness::NoValue(_) => "no value".to_owned(),
            Freshness::Estimated { processors } => estimated_text(processors).to_owned(),
            Freshness::Implausible => IMPLAUSIBLE_TAG.to_owned(),
            Freshness::Old { age_us } => {
                // BC-225: no line break between the number and its unit. Item 447 (BC-3254): a minute or more reads
                // in minutes and seconds (ui.md section 5), as the value's own "12 min 34 s old" (it read "754 s").
                format!(
                    "stale: no sample for {}",
                    crate::ui::format::FormatProfile::en_us().duration(age_us as f64 / 1e6)
                )
            }
        }
    }
}

/// The tag shown with a value flagged IMPLAUSIBLE (DEC-125).
pub const IMPLAUSIBLE_TAG: &str = "implausible";

/// What a value cell, a tile's headline and a range cell of Now say for a value flagged IMPLAUSIBLE (item 433): one
/// wording in all three places, the value as read in the hover text ([`crate::ui::pages::now::cards::implausible_hover`]).
/// A tile once showed a dash with no reason, a row the cut-off "163.9 %, implausible" and a range cell the valid
/// samples as if the value were among them.
pub const IMPLAUSIBLE_READING: &str = "implausible reading";

/// The freshness text of a value of the CPU provider flagged ESTIMATED ([`Freshness::Estimated`]).
pub const ESTIMATED_TEXT: &str = "estimated: from the logical processors that had a reading";

/// The freshness text of a value of another source flagged ESTIMATED: no other source writes the flag now, so the
/// window says no more than what the flag means (review of item 309, minor 4).
pub const ESTIMATED_PART_TEXT: &str = "estimated: from part of its inputs";

/// The source whose ESTIMATED values [`ESTIMATED_TEXT`] describes.
pub const ESTIMATED_PROCESSORS_SOURCE: &str = "pdh-cpu";

/// The freshness text of an ESTIMATED value: [`ESTIMATED_TEXT`] for the CPU provider's (`processors`), else
/// [`ESTIMATED_PART_TEXT`].
pub const fn estimated_text(processors: bool) -> &'static str {
    if processors {
        ESTIMATED_TEXT
    } else {
        ESTIMATED_PART_TEXT
    }
}

/// The role metrics of the live label (`label.role.<kind>`, analytics.md §11.1) and their resource kinds, in
/// catalogue order.
pub const ROLE_METRICS: [(&str, ResourceKind); 9] = [
    ("label.role.cpu_all", ResourceKind::CpuAll),
    ("label.role.cpu_1t", ResourceKind::Cpu1T),
    ("label.role.mem", ResourceKind::Mem),
    ("label.role.commit", ResourceKind::Commit),
    ("label.role.mem_bw", ResourceKind::MemBw),
    ("label.role.gpu", ResourceKind::Gpu),
    ("label.role.vram", ResourceKind::Vram),
    ("label.role.disk", ResourceKind::Disk),
    ("label.role.net", ResourceKind::Net),
];

/// The role code of the dominant resource (`label.role.*` = 3).
pub const ROLE_DOMINANT: f64 = 3.0;

/// The latest live label of the collector's classifier (UIR-08).
#[derive(Debug, Clone, PartialEq)]
pub struct LiveLabel {
    pub state: State,
    /// The dominant resource and its entity; ties go to the first in catalogue order.
    pub dominant: Option<(ResourceKind, EntityKey)>,
    pub workload: Option<Workload>,
    /// 0-1.
    pub confidence: Option<f64>,
    pub reason: Option<LabelReason>,
    /// Age of the `label.state` sample against the clock, in µs.
    pub age_us: i64,
}

/// Minimum, maximum and mean of the valid samples of a live ring (UIR-26).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RingStats {
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    /// Number of valid samples.
    pub count: usize,
}

impl RingStats {
    /// The statistics of the finite values of `values`; `None` without one.
    pub fn of(values: impl IntoIterator<Item = f64>) -> Option<RingStats> {
        let (min, max, sum, count) = values.into_iter().filter(|v| v.is_finite()).fold(
            (f64::INFINITY, f64::NEG_INFINITY, 0.0, 0usize),
            |(min, max, sum, n), v| (min.min(v), max.max(v), sum + v, n + 1),
        );
        (count > 0).then(|| RingStats {
            min,
            max,
            mean: sum / count as f64,
            count,
        })
    }
}

/// The connection state shown in the status line.
#[derive(Debug, Clone, PartialEq)]
pub enum Connection {
    Connecting,
    Connected {
        ack: HelloAck,
        description: String,
    },
    Disconnected {
        error: SourceError,
        /// When the session tries again, on the UI clock: the reported delay added to the clock's reading when the
        /// event arrived, so that the countdown moves (UIR-07).
        retry_at: Timestamp,
    },
}

/// The service is slow, not gone (BUSY-BANNER): a request timed out and the session tries again. The connection state
/// stays what it was and the live values stay shown, with their age.
#[derive(Debug, Clone, PartialEq)]
pub struct Busy {
    /// When the session tries again, on the UI clock.
    pub retry_at: Timestamp,
    /// BOUND: the error of a request that stayed busy several times in a row (`SourceError::attempts`), shown in the
    /// busy notice instead of retrying silently.
    pub repeated: Option<SourceError>,
}

/// Everything the pages show.
#[derive(Debug, Clone)]
pub struct Model {
    pub connection: Connection,
    /// Set while the service is busy (a request timed out); cleared when the connection is made again or lost.
    pub busy: Option<Busy>,
    /// The catalogue. Like the live rings, the status and the inventory, a part with a revision ([`Tracked`]): what
    /// the model and the pages keep between passes is computed again when a revision changed (BC-2976).
    pub series: Tracked<BTreeMap<SeriesId, SeriesInfo>>,
    pub live: Tracked<BTreeMap<SeriesId, Live>>,
    pub latest_tick: Option<Timestamp>,
    /// The oldest tick received on this connection: the start of the replayed live ring, so the start of what the
    /// window knows (LD-02, LD-03).
    first_tick: Option<Timestamp>,
    pub status: Tracked<Option<StatusReply>>,
    /// The state of each of the agent's GPU sources whose own state differs from the agent's merged status it is
    /// listed with (`source_names::own_status`, decided 2026-11-18), taken with each new status; read through
    /// [`Model::source_status`].
    own_status: BTreeMap<String, perfy_model::status::SourceStatus>,
    pub diagnostics: Option<DiagnosticsReply>,
    /// The service's uptime and the collector's CPU time (µs) of the `Diagnostics` answer from which the collector's
    /// CPU share is measured: the first of the current stretch of awake time on this connection (LE-21).
    cpu_since: Option<(u64, u64)>,
    /// `None` until the first reply; `Some(None)` when the collector has no snapshot.
    pub inventory: Tracked<Option<Option<InventorySnapshot>>>,
    pub processes: Option<Result<Option<TopProcesses>, SourceError>>,
    /// The names of the programs that hold GPU memory, read in the window (item 434, [`crate::ui::gpu_users`]).
    pub gpu_users: crate::ui::gpu_users::GpuUsers,
    /// The last `Health` answer (UIR-34) and when it arrived on the UI clock; cleared by a new connection.
    pub health: Option<(
        Result<perfy_wire::health::HealthReply, SourceError>,
        Option<Timestamp>,
    )>,
    /// The last `AdviceStatus` answer (v5, ADVICE-BG); cleared by a new connection.
    pub advice_status: Option<Result<perfy_wire::advice::AdviceStatusReply, SourceError>>,
    /// The last `Settings` answer, or the settings after the last change (v7, #87, #88); cleared by a new
    /// connection.
    pub settings: Option<Result<perfy_wire::settings::SettingsReply, SourceError>>,
    /// The latest answer to [`Command::HistorySpan`] (v8, item 219): the oldest data per retention tier.
    pub history_span: Option<Result<perfy_wire::settings::HistorySpan, SourceError>>,
    /// The latest answer to [`Command::Records`] with the query it answers (v9, item 479, DEC-251): the records that
    /// set the top of Now's tiles (`pages::now::tops`); cleared by a new connection. A part with a revision, which the
    /// tiles kept between passes are keyed on (item 509).
    pub records: Tracked<
        Option<(
            perfy_wire::records::RecordsQuery,
            Result<perfy_wire::records::Records, SourceError>,
        )>,
    >,
    pub lagged_frames: u64,
    /// The UI clock's reading for this frame ([`Model::set_now`]); `None` until the shell sets it.
    now: Option<Timestamp>,
    /// When the current connection was established, on the UI clock.
    pub connected_at: Option<Timestamp>,
    /// A connection was made and is being made again ([`Event::Connecting`] while connected): the values of the
    /// previous connection are not current any more and not yet replaced.
    reconnecting: bool,
    /// The shortest period ([`Live::period_us`]) any series had on this connection, µs.
    fastest_period_us: Option<i64>,
    /// The drive the Storage tile follows on this connection ([`Model::followed_disk`]).
    followed_disk: Option<SeriesId>,
    /// Whether [`Model::followed_disk`] was chosen by throughput ([`Model::follows_disk_by_rate`], DEC-182).
    followed_by_rate: bool,
    /// The sources this window saw in Perfy's safety stop and not Ok since (DEC-166).
    off_seen: std::collections::BTreeSet<String>,
    /// The sources that came back from a safety stop, with when on the UI clock (DEC-166, `ui::off::back_text`).
    pub off_back: BTreeMap<String, Timestamp>,
    /// What is computed from the catalogue and the inventory and asked several times per pass (P-F06), kept until
    /// one of them changes.
    kept: KeptFacts,
    /// The network adapters' entity keys in the catalogue's order ([`Model::adapter_order`]), set with the catalogue
    /// (so its revision covers them).
    adapters: Vec<String>,
    /// The drives' entity keys in the catalogue's order ([`Model::drive_order`]), set with the catalogue.
    drives: Vec<String>,
    /// The numbers of the drives whose names carry one ([`Model::drive_numbers`]), with their own revision, which
    /// [`Model::device_names_key`] folds in.
    drive_numbers: Tracked<BTreeMap<String, usize>>,
    /// Whether this window's session is the one whose agent the collector counts (item 565): set by the app at
    /// start, at each connection, at each status reply and before each start of the agent, and read by the sentences
    /// that say no agent runs.
    pub agent_session: crate::ui::agent_session::AgentSession,
}

/// The values the model keeps between passes, each with the revisions of the parts it is computed from.
#[derive(Debug, Clone, Default)]
struct KeptFacts {
    /// [`Model::cpu_facts`]: the catalogue and the inventory.
    cpu_facts: Kept<(u64, u64), crate::ui::cpu_view::CpuFacts>,
    /// [`Model::device_names`]: the inventory, and the catalogue for the adapters' order (item 302).
    device_names: Kept<(u64, u64), std::sync::Arc<crate::ui::device_names::DeviceNames>>,
    /// [`Model::support`]: the status, the catalogue, the inventory, the adapters connected now and the current values
    /// of the Degraded sources.
    support: Kept<SupportKey, std::sync::Arc<crate::ui::support::Support>>,
}

/// The revisions of the status, the catalogue and the inventory, the adapters connected now, the current values of the
/// Degraded sources, and the session of the window (the words of "no agent", item 565).
type SupportKey = (
    u64,
    u64,
    u64,
    Option<std::collections::BTreeSet<String>>,
    std::collections::BTreeSet<(String, String)>,
    crate::ui::agent_session::AgentSession,
);

/// The revisions of every part of the model that has one ([`Model::revisions`]): two models with the same revisions
/// hold the same catalogue, live rings and latest samples, status, inventory, drive numbers and records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Revisions {
    pub series: u64,
    pub live: u64,
    pub status: u64,
    pub inventory: u64,
    pub drive_numbers: u64,
    pub records: u64,
}

/// What the clock's reading decides in the model ([`Model::clock_key`], item 509): a value computed from the model
/// and kept under this key, the model's [`Revisions`] and the plain values it reads stays equal to a fresh one while
/// the clock moves (BC-2976). Two readings with the same key give the same answers to [`Model::freshness`] (but for
/// the age of an old sample), [`Model::recently_valid`], [`Model::first_sample_late`], [`Model::waiting_for_data`]
/// and the answers it gates ([`Model::last_value`], [`Model::recent_value`], ...), and [`crate::ui::tone::starting`];
/// and the same whole seconds ([`whole_seconds`], as [`crate::ui::format::FormatProfile::duration`] writes an age)
/// in the age of each series' latest sample and latest valid sample and of the connection. A value that writes such an
/// age in a finer unit, or reads the clock otherwise (a countdown, the time since the Pause click or a safety stop
/// ended), is not covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockKey {
    waiting: bool,
    starting: bool,
    /// For each series of the catalogue, in its order: its freshness, an old sample's age left out (in `ages`),
    /// whether it is recently valid and whether its first sample is late.
    series: Vec<(Option<Freshness>, bool, bool)>,
    /// Each instant whose age a page may write (µs), once, with that age in whole seconds.
    ages: Vec<(i64, i64)>,
}

/// An age of `age_us` in whole seconds as [`crate::ui::format::FormatProfile::duration`] writes it (rounded to the
/// nearest second, halves up; a negative age is 0).
pub fn whole_seconds(age_us: i64) -> i64 {
    (age_us.max(0) as f64 / 1e6).round() as i64
}

/// How much higher another drive's mean active time (among SSDs its mean throughput, DEC-182) must be than the
/// followed drive's before the Storage tile follows the other one (TILE-DRIVE): a chart that changed drive at every crossing of two means would change
/// completely.
pub const FOLLOW_SWITCH_FACTOR: f64 = 1.25;

/// The longest step of the service's uptime between two `Diagnostics` answers that still counts as awake time (the
/// window asks every 5 s): a longer step is a sleep or a stall, and the collector's CPU share is measured again from
/// the later answer (LE-21: the uptime counts a sleep, the CPU time does not).
pub const MAX_DIAGNOSTICS_STEP_US: u64 = 60_000_000;

/// The awake time over which the collector's CPU share is first stated ([`Model::collector_cpu`]).
pub const CPU_SHARE_AFTER_US: u64 = 30_000_000;

impl Default for Model {
    fn default() -> Self {
        Model {
            connection: Connection::Connecting,
            busy: None,
            series: Tracked::default(),
            live: Tracked::default(),
            latest_tick: None,
            first_tick: None,
            status: Tracked::default(),
            own_status: BTreeMap::new(),
            diagnostics: None,
            cpu_since: None,
            inventory: Tracked::default(),
            processes: None,
            gpu_users: crate::ui::gpu_users::GpuUsers::default(),
            health: None,
            advice_status: None,
            settings: None,
            history_span: None,
            records: Tracked::default(),
            lagged_frames: 0,
            now: None,
            connected_at: None,
            reconnecting: false,
            fastest_period_us: None,
            followed_disk: None,
            followed_by_rate: false,
            off_seen: std::collections::BTreeSet::new(),
            off_back: BTreeMap::new(),
            kept: KeptFacts::default(),
            adapters: Vec::new(),
            drives: Vec::new(),
            drive_numbers: Tracked::default(),
            agent_session: crate::ui::agent_session::AgentSession::default(),
        }
    }
}

impl Model {
    /// An empty model of a window in `agent_session` (item 565).
    pub fn in_session(agent_session: crate::ui::agent_session::AgentSession) -> Model {
        Model {
            agent_session,
            ..Model::default()
        }
    }

    /// Where the collector's CPU share is measured from after the answer `d`: kept while the uptime and the CPU time
    /// grow, the uptime by steps of at most [`MAX_DIAGNOSTICS_STEP_US`]; else `d` itself (the first answer, a service
    /// restarted, a sleep or a stall, figures that go back).
    fn next_cpu_since(&self, d: &DiagnosticsReply) -> Option<(u64, u64)> {
        let restart = Some((d.uptime_us, d.process_cpu_time_us));
        let (Some((up, cpu)), Some(prev)) = (self.cpu_since, self.diagnostics.as_ref()) else {
            return restart;
        };
        let awake = d
            .uptime_us
            .checked_sub(prev.uptime_us)
            .is_some_and(|step| step <= MAX_DIAGNOSTICS_STEP_US)
            && d.uptime_us >= up
            && d.process_cpu_time_us >= cpu
            && d.process_cpu_time_us >= prev.process_cpu_time_us;
        if awake { self.cpu_since } else { restart }
    }

    /// The collector's CPU time per second of awake time on this connection (LE-21), as a fraction of one logical
    /// processor, and the awake time it was measured over (µs); `None` before [`CPU_SHARE_AFTER_US`] of it, and for a
    /// source that sends no CPU time (a trace). It replaces the share since the service started, whose uptime counts
    /// every sleep (after a 12-day sleep it read "below 0.01 %").
    pub fn collector_cpu(&self) -> Option<(f64, u64)> {
        let d = self.diagnostics.as_ref()?;
        let (up, cpu) = self.cpu_since?;
        let over = d.uptime_us.checked_sub(up)?;
        let used = d.process_cpu_time_us.checked_sub(cpu)?;
        (over >= CPU_SHARE_AFTER_US && d.process_cpu_time_us > 0)
            .then(|| (used as f64 / over as f64, over))
    }

    /// Sets the UI clock's reading (the injected `App::clock`), against which freshness, ages and the reconnect
    /// countdown are measured. The shell calls it before applying events and drawing a frame.
    pub fn set_now(&mut self, now: Timestamp) {
        self.now = Some(now);
    }

    /// The UI clock's reading set by [`Model::set_now`]; the latest tick before the first call.
    pub fn now(&self) -> Option<Timestamp> {
        self.now.or(self.latest_tick)
    }

    /// When recording was stopped from Settings (#88), while connected to a service that says it is stopped; `None`
    /// while it records, before the first answer, over a service without the settings and while disconnected.
    pub fn recording_stopped(&self) -> Option<Timestamp> {
        if !self.is_connected() {
            return None;
        }
        match self.settings.as_ref()? {
            Ok(s) => match s.recording {
                perfy_wire::settings::Recording::Stopped { since } => Some(since),
                perfy_wire::settings::Recording::On => None,
            },
            Err(_) => None,
        }
    }

    /// Applies one session event. Returns the events the model does not handle (query answers).
    pub fn apply(&mut self, event: Event) -> Option<Event> {
        match event {
            Event::Connecting => {
                // A busy service is not reconnecting in the user's eyes: the state stays as it was.
                if self.busy.is_none()
                    && !matches!(self.connection, Connection::Disconnected { .. })
                {
                    self.reconnecting = matches!(self.connection, Connection::Connected { .. });
                    self.connection = Connection::Connecting;
                }
            }
            Event::Connected { ack, description } => {
                let was_busy = self.busy.take().is_some();
                self.reconnecting = false;
                self.connection = Connection::Connected { ack, description };
                // Dropped frames are counted per connection (UIR-09); the health counters belong to the service.
                self.lagged_frames = 0;
                self.health = None;
                self.advice_status = None;
                // The service may have changed (another build, another protocol): the window asks again.
                self.settings = None;
                // Security review of 219, L1: a span of another connection's store never judges a shortening.
                self.history_span = None;
                // Item 479: the records of another connection's store never set a tile's top.
                if self.records.is_some() {
                    *self.records = None;
                }
                // A new connection replays the live ring from its start, except after a busy spell, where the
                // values received so far stay (the replay adds only the frames after the latest).
                if !was_busy {
                    self.connected_at = self.now();
                    self.cpu_since = None;
                    self.live.clear();
                    self.latest_tick = None;
                    self.first_tick = None;
                    self.fastest_period_us = None;
                    self.followed_disk = None;
                }
            }
            Event::Busy { error, retry_in } => {
                let now = self.now().unwrap_or(Timestamp::from_micros(0));
                let delay = i64::try_from(retry_in.as_micros()).unwrap_or(i64::MAX);
                self.busy = Some(Busy {
                    retry_at: now.checked_add_micros(delay).unwrap_or(now),
                    repeated: (error.attempts > 0).then(|| error.clone()),
                });
            }
            Event::Recovered => self.busy = None,
            Event::Disconnected { error, retry_in } => {
                self.busy = None;
                self.reconnecting = false;
                let now = self.now().unwrap_or(Timestamp::from_micros(0));
                let delay = i64::try_from(retry_in.as_micros()).unwrap_or(i64::MAX);
                self.connection = Connection::Disconnected {
                    error,
                    retry_at: now.checked_add_micros(delay).unwrap_or(now),
                };
                self.connected_at = None;
            }
            Event::Status(s) => {
                self.note_safety_stops(&s);
                // An answer equal to the one before leaves the status and its revision (every refresh sends one).
                if self.status.as_ref() != Some(&s) {
                    self.own_status = s
                        .sources
                        .iter()
                        .filter_map(|e| {
                            let id = e.source.as_str();
                            crate::ui::source_names::own_status(id, &e.status)
                                .map(|o| (id.to_owned(), o))
                        })
                        .collect();
                    *self.status = Some(s);
                }
            }
            Event::Diagnostics(d) => {
                self.cpu_since = self.next_cpu_since(&d);
                self.diagnostics = Some(d);
            }
            Event::Inventory(i) => {
                // The same snapshot again (every refresh sends it) leaves the inventory and its revision.
                if self.inventory.as_ref() != Some(&i) {
                    *self.inventory = Some(i);
                }
                self.name_devices();
                self.mark_vcache();
                // DEC-182: the drive classes decide how the Storage tile compares drives.
                self.update_followed_disk();
            }
            Event::Processes(p) => self.processes = Some(p),
            Event::Health(h) => self.health = Some((h, self.now())),
            Event::AdviceStatus(a) => self.advice_status = Some(a),
            Event::Settings(s) => self.settings = Some(s),
            Event::HistorySpan(s) => self.history_span = Some(s),
            Event::Records { query, result } => *self.records = Some((query, result)),
            // A change answers with the settings after it; a refused change leaves the last answer (the window says
            // why under the card, `App::poll`).
            Event::SettingsChanged { change, result } => {
                if let Ok(s) = &result {
                    self.settings = Some(Ok(s.clone()));
                }
                return Some(Event::SettingsChanged { change, result });
            }
            Event::Catalog(c) => self.set_catalog(c),
            Event::Lagged { dropped } => {
                self.lagged_frames = self.lagged_frames.saturating_add(dropped);
            }
            Event::Frame(frame) => {
                let tick = frame.tick;
                if self.latest_tick.is_none_or(|t| tick > t) {
                    self.latest_tick = Some(tick);
                }
                if self.first_tick.is_none_or(|t| tick < t) {
                    self.first_tick = Some(tick);
                }
                let horizon = tick.micros().saturating_sub(LIVE_SPAN_US);
                for (id, sample) in frame.samples {
                    let live = self.live.entry(id).or_default();
                    if let Some((t, _, _)) = live.last
                        && tick > t
                    {
                        live.note_gap(tick.micros_since(t));
                        if let Some(period) = live.period_us {
                            self.fastest_period_us =
                                Some(self.fastest_period_us.map_or(period, |p| p.min(period)));
                        }
                    }
                    if live.last.is_none_or(|(t, _, _)| tick >= t) {
                        live.last = Some((tick, sample.value, sample.flags));
                    }
                    // DEC-125: statistics and sparklines hold usable values only.
                    if let Some(v) = sample.usable()
                        && live.ring.back().is_none_or(|(t, _)| tick.micros() > *t)
                    {
                        live.ring.push_back((tick.micros(), v));
                    }
                    while live.ring.front().is_some_and(|(t, _)| *t < horizon) {
                        live.ring.pop_front();
                    }
                }
                self.update_followed_disk();
            }
            other @ (Event::Series { .. }
            | Event::SeriesMeans { .. }
            | Event::Advice { .. }
            | Event::Compare { .. }
            | Event::Timeline { .. }
            | Event::Explain { .. }
            | Event::Sessions { .. }
            | Event::SessionDetail { .. }
            | Event::Superseded { .. }) => {
                return Some(other);
            }
        }
        None
    }

    fn set_catalog(&mut self, catalog: CatalogReply) {
        let CatalogReply::Full { series, .. } = catalog else {
            return;
        };
        let mut nets: Vec<String> = Vec::new();
        // The adapters' ordinals by key, so that each series finds its adapter's at once (BC-3041 m5).
        let mut net_at: BTreeMap<String, usize> = BTreeMap::new();
        // BC-3041: the drives first, so that each drive of a model two drives share has its number; whether the
        // inventory's one disk of a model is one of them is told by `name_devices`, which knows what is collected.
        let mut drives: Vec<String> = Vec::new();
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for e in &series {
            let key = e.desc.key.entity.as_str();
            if key.starts_with("disk/") && seen.insert(key.to_owned()) {
                drives.push(key.to_owned());
            }
        }
        let numbers =
            crate::ui::device_names::drive_numbers(&drives, &self.inventory_names(), |_| false);
        let mut infos: Vec<SeriesInfo> = series
            .into_iter()
            .map(|e| {
                let key = e.desc.key.entity.as_str().to_owned();
                if key.starts_with("net/") && !net_at.contains_key(&key) {
                    net_at.insert(key.clone(), nets.len().saturating_add(1));
                    nets.push(key.clone());
                }
                let ordinal = if key.starts_with("disk/") {
                    numbers.get(&key).copied().unwrap_or(0)
                } else {
                    net_at.get(&key).copied().unwrap_or(0)
                };
                let metric = e.desc.key.metric.as_str();
                SeriesInfo {
                    id: e.id,
                    domain: Domain::of_metric(metric),
                    metric_label: metric_label(metric, e.desc.key.source.as_str()),
                    entity_label: entity_label(&key, ordinal),
                    desc: e.desc,
                }
            })
            .collect();
        // Two sources of one metric on one entity (Tctl from rmsdk and pawnio, GPU load from pdh and adlx):
        // the label names the source by its display name (LA-16: "Tctl, Ryzen Master SDK", not "Tctl (rmsdk)"), so
        // that every caption stays unique.
        let captions: Vec<String> = infos.iter().map(SeriesInfo::caption).collect();
        // Counted once (BC-3041 m5: counted per series, a catalogue of thousands of series took seconds).
        let mut count: BTreeMap<&String, usize> = BTreeMap::new();
        for caption in &captions {
            let n = count.entry(caption).or_insert(0);
            *n = n.saturating_add(1);
        }
        let shared: Vec<bool> = captions
            .iter()
            .map(|c| count.get(c).is_some_and(|n| *n > 1))
            .collect();
        for (i, info) in infos.iter_mut().enumerate() {
            if shared.get(i).copied().unwrap_or(false) {
                info.metric_label = format!(
                    "{}, {}",
                    info.metric_label,
                    crate::ui::source_names::display_name(info.desc.key.source.as_str())
                );
            }
        }
        // The adapters and drives change only here, together with the catalogue, so the catalogue's revision, which
        // keys what is kept from them (`Model::device_names_key`), covers them; the order of the assignments does not
        // matter.
        self.adapters = nets;
        self.drives = drives;
        if *self.drive_numbers != numbers {
            *self.drive_numbers = numbers;
        }
        *self.series = infos.into_iter().map(|i| (i.id, i)).collect();
        self.name_devices();
        self.mark_vcache();
    }

    /// The device names of the inventory alone, without the catalogue's numbers: what [`device_names::drive_numbers`]
    /// counts the listed disks of a model from.
    ///
    /// [`device_names::drive_numbers`]: crate::ui::device_names::drive_numbers
    fn inventory_names(&self) -> crate::ui::device_names::DeviceNames {
        crate::ui::device_names::DeviceNames::from_snapshot(
            self.inventory.as_ref().and_then(Option::as_ref),
        )
    }

    /// The numbers of the catalogue's drives whose names carry one (BC-3041, `device_names::drive_numbers`), set with
    /// the catalogue and, with what is collected now, at each inventory: Measurements' labels and every name of a
    /// drive ([`Model::device_names`]) take them.
    pub fn drive_numbers(&self) -> &BTreeMap<String, usize> {
        &self.drive_numbers
    }

    /// The network adapters' entity keys in the catalogue's order, which numbers an adapter without a name of its own
    /// ("Network adapter 2", from 1): Measurements' labels, and through [`Model::device_names`]
    /// (`DeviceNames::with_adapters`) the lanes, the score lanes and the Explain rows of Bottlenecks (item 302).
    pub fn adapter_order(&self) -> &[String] {
        &self.adapters
    }

    /// The drives' entity keys in the catalogue's order, which numbers two drives of one model ("WD_BLACK SN850X
    /// 4000GB #2", [`Model::drive_numbers`], BC-3041).
    pub fn drive_order(&self) -> &[String] {
        &self.drives
    }

    /// Names the core groups and cores in the label of every CCD and core entity (`CPU CCD 0 (V-Cache)`, `CPU
    /// P-cores`), from the inventory's CPU facts; a catalogue or inventory that arrives later relabels them, and
    /// labels carry no mark when the facts are absent or symmetric.
    fn mark_vcache(&mut self) {
        let vcache = self.vcache_ccd();
        let facts = self.cpu_facts();
        let changes = self
            .series
            .values()
            .filter_map(|info| {
                let label = cpu_group_label(info.desc.key.entity.as_str(), &facts, vcache)?;
                (label != info.entity_label).then_some((info.id, label))
            })
            .collect();
        self.relabel(changes);
    }

    /// Gives the series of `changes` their new entity label. Without a change the catalogue is not touched and
    /// keeps its revision: the labels are computed again at every inventory, every 5 s, and are the same nearly
    /// every time.
    fn relabel(&mut self, changes: Vec<(SeriesId, String)>) {
        if changes.is_empty() {
            return;
        }
        let series = &mut *self.series;
        for (id, label) in changes {
            if let Some(info) = series.get_mut(&id) {
                info.entity_label = label;
            }
        }
    }

    /// The V-Cache CCD of the inventory's L3 facts ([`crate::ui::cpu_view::vcache_ccd`]): the relative rule, the
    /// label fallback when the facts name no vendor.
    pub fn vcache_ccd(&self) -> Option<u16> {
        let snapshot = self.inventory.as_ref().and_then(Option::as_ref)?;
        crate::ui::cpu_view::vcache_ccd(
            snapshot
                .items
                .iter()
                .map(|i| (i.key.as_str(), i.value.as_str())),
        )
    }

    /// The inventory's CPU facts for the labels (cpu-support.md §5.2), with the packages of the catalogue's CPU
    /// entities (DEC-190: two processors are known without an inventory); without an inventory the labels read as
    /// those of a CPU with several CCDs.
    pub fn cpu_facts(&self) -> crate::ui::cpu_view::CpuFacts {
        // P-F06: asked 13 times in a pass of Now; kept until the catalogue or the inventory changes.
        self.kept
            .cpu_facts
            .get((self.series.revision(), self.inventory.revision()), || {
                self.fresh_cpu_facts()
            })
    }

    fn fresh_cpu_facts(&self) -> crate::ui::cpu_view::CpuFacts {
        use crate::ui::cpu_view::{CpuEntity, parse_entity};
        let snapshot = self.inventory.as_ref().and_then(Option::as_ref);
        let packages: std::collections::BTreeSet<u16> = self
            .series
            .values()
            .filter(|s| s.domain == Domain::Cpu)
            .filter_map(|s| match parse_entity(s.desc.key.entity.as_str())? {
                CpuEntity::Package { package }
                | CpuEntity::Ccd { package, .. }
                | CpuEntity::Core { package, .. }
                | CpuEntity::Logical { package, .. } => Some(package),
            })
            .collect();
        crate::ui::cpu_view::CpuFacts::from_items(
            snapshot
                .into_iter()
                .flat_map(|s| &s.items)
                .map(|i| (i.key.as_str(), i.value.as_str())),
        )
        .with_packages(packages)
    }

    /// The devices the inventory names (BC-375), for texts that name a device by its entity key, with the catalogue's
    /// adapters in its order, which numbers an adapter without an alias as Measurements labels it
    /// (`DeviceNames::adapter_number`, item 302). Kept until the inventory or the catalogue changes (P-F06: built about
    /// ten times in a pass of Now).
    pub fn device_names(&self) -> std::sync::Arc<crate::ui::device_names::DeviceNames> {
        self.kept.device_names.get(self.device_names_key(), || {
            std::sync::Arc::new(
                crate::ui::device_names::DeviceNames::from_snapshot(
                    self.inventory.as_ref().and_then(Option::as_ref),
                )
                .with_adapters(self.adapters.clone())
                .with_drive_numbers((*self.drive_numbers).clone()),
            )
        })
    }

    /// The words that name the GPU at `position` in ADLX's list in a sentence, the position by which the agent's AMD
    /// source names a GPU in its status (item 309, `source_names::VendorPart::gpu_sample`): the window's label of the
    /// one GPU the catalogue's ADLX series are of, when the inventory lists it and no other AMD GPU (or lists no GPU
    /// ids) and `position` is 0; "one GPU" when the inventory lists several AMD GPUs, or the ADLX series are of
    /// several: ADLX's order of them is not one the window knows (BC-3041). `None` when nothing is known.
    pub fn adlx_gpu_words(&self, position: u32) -> Option<String> {
        let names = self.device_names();
        let listed: std::collections::BTreeSet<(&str, &String)> = self
            .series
            .values()
            .filter(|s| s.desc.key.source.as_str() == "adlx")
            .map(|s| (s.desc.key.entity.as_str(), &s.entity_label))
            .filter(|(key, _)| key.starts_with("gpu/") && names.lists_device(key))
            .collect();
        let entities: std::collections::BTreeSet<&str> = listed.iter().map(|(k, _)| *k).collect();
        match (names.gpu_count_of_vendor("1002"), entities.len()) {
            (Some(n), _) if n > 1 => Some(ONE_GPU.to_owned()),
            (None, n) if n > 1 => Some(ONE_GPU.to_owned()),
            (_, 1) if position == 0 => listed.iter().next().map(|(_, label)| (*label).clone()),
            _ => None,
        }
    }

    /// The key [`Model::device_names`] are kept under, the revisions of the inventory and of the catalogue, the
    /// latter folded with that of the drives' numbers (revisions only grow, so the larger of two changes when either
    /// does): a page that keeps what it built from the device names keys it on this too (item 298, Measurements'
    /// lanes item).
    pub fn device_names_key(&self) -> (u64, u64) {
        (
            self.inventory.revision(),
            self.series.revision().max(self.drive_numbers.revision()),
        )
    }

    /// The revisions of the model's parts that have one.
    pub fn revisions(&self) -> Revisions {
        Revisions {
            series: self.series.revision(),
            live: self.live.revision(),
            status: self.status.revision(),
            inventory: self.inventory.revision(),
            drive_numbers: self.drive_numbers.revision(),
            records: self.records.revision(),
        }
    }

    /// What the clock's reading decides in the model now ([`ClockKey`]). It changes when a series' state crosses one
    /// of its thresholds, and at each whole second of an age; between those, a kept value need not be built again.
    pub fn clock_key(&self) -> ClockKey {
        let series = self
            .series
            .values()
            .map(|s| {
                let fresh = self.freshness(s.id).map(|f| match f {
                    Freshness::Old { .. } => Freshness::Old { age_us: 0 },
                    other => other,
                });
                (fresh, self.recently_valid(s.id), self.first_sample_late(s))
            })
            .collect();
        let mut instants: Vec<i64> = self
            .live
            .values()
            .flat_map(|l| {
                [
                    l.last.map(|(t, _, _)| t.micros()),
                    l.ring.back().map(|(t, _)| *t),
                ]
            })
            .flatten()
            .chain(self.connected_at.map(Timestamp::micros))
            .collect();
        instants.sort_unstable();
        instants.dedup();
        let now = self.now().map(Timestamp::micros);
        let ages = instants
            .into_iter()
            .map(|t| (t, now.map_or(0, |n| whole_seconds(n.saturating_sub(t)))))
            .collect();
        ClockKey {
            waiting: self.waiting_for_data(),
            starting: crate::ui::tone::starting(self),
            series,
            ages,
        }
    }

    /// How well Perfy supports each component of this PC (`support::assess` of [`support::Input::from_model`]), for
    /// Now's line and the card of Sensors & coverage. Kept until the status, the catalogue, the inventory, the set of
    /// connected adapters or that of a Degraded source's current values changes (P-F06: assessed at every pass of Now).
    ///
    /// [`support::Input::from_model`]: crate::ui::support::Input::from_model
    pub fn support(&self) -> std::sync::Arc<crate::ui::support::Support> {
        use crate::ui::support;
        let key = (
            self.status.revision(),
            self.series.revision(),
            self.inventory.revision(),
            support::connected_nets(self),
            support::degraded_values(self),
            self.agent_session,
        );
        self.kept.support.get(key, || {
            std::sync::Arc::new(support::assess(&support::Input::from_model(self)))
        })
    }

    /// Names the GPUs, drives and network adapters of the catalogue from the inventory (PA-03, LUI-07): "AMD
    /// Radeon RX 9070" for `GPU 1002:7550`, "C: WD_BLACK SN850X 4000GB (NVMe)" for a drive, the adapter's alias
    /// for "Network adapter 1". A name two entities would share, or one the inventory does not give, keeps the
    /// catalogue label; a GPU or adapter the inventory no longer lists says so while the service collects none of
    /// its series ([`Model::not_collected`], N4-UI-03: a snapshot taken before a GPU arrived, or without its PCI id,
    /// does not make a GPU that reports absent): by the last-known name the service sends, "AMD Radeon 780M Graphics
    /// (integrated, not present)" (LE-11, DEC-173), else a GPU by its PCI ids, "AMD GPU 1002:13C0 (not present)"; one
    /// whose series still report has its last-known name without the mark. It runs at each inventory (every refresh)
    /// and catalogue, so a label follows that state; a GPU or adapter without a name of its own has its catalogue
    /// label again. BC-3041 (review M1): first the drives' numbers, with which key of a model the inventory lists
    /// once is collected now (`device_names::drive_numbers`), so that the labels and every other name of a drive
    /// (the limiter line, Explain, the lanes, through [`Model::device_names`]) follow one rule; the labels numbered
    /// such a key while the other names gave it the listed disk's letters.
    fn name_devices(&mut self) {
        let numbers =
            crate::ui::device_names::drive_numbers(&self.drives, &self.inventory_names(), |key| {
                self.collects_nothing_of(key)
            });
        if *self.drive_numbers != numbers {
            *self.drive_numbers = numbers;
        }
        let devices = self.device_names();
        if devices.is_empty() {
            return;
        }
        let mut names: BTreeMap<String, String> = BTreeMap::new();
        // The adapters' catalogue ordinals ([`Model::adapter_order`]), which every page numbers them by.
        let nets = self.adapters.clone();
        for info in self.series.values() {
            let key = info.desc.key.entity.as_str();
            if names.contains_key(key) {
                continue;
            }
            // A listed device has no `gone` name; one that still reports has its last-known name from `entity`.
            let name = devices
                .gone(key)
                .filter(|_| self.collects_nothing_of(key))
                .or_else(|| devices.entity(key));
            if let Some(name) = name {
                names.insert(key.to_owned(), name);
            }
        }
        // How many entities share each name, and each adapter's ordinal, counted once (BC-3041 m5: counted per series,
        // a catalogue of thousands of drives took seconds).
        let mut shared: BTreeMap<&String, usize> = BTreeMap::new();
        for name in names.values() {
            let n = shared.entry(name).or_insert(0);
            *n = n.saturating_add(1);
        }
        let net_at: BTreeMap<&str, usize> = nets
            .iter()
            .enumerate()
            .map(|(i, k)| (k.as_str(), i.saturating_add(1)))
            .collect();
        let changes = self
            .series
            .values()
            .filter_map(|info| {
                let key = info.desc.key.entity.as_str();
                let label = match names.get(key) {
                    Some(name) if shared.get(name) == Some(&1) => name.clone(),
                    // N4-UI-03: also after an earlier snapshot named it ("(not present)" while nothing of it
                    // reported).
                    _ if key.starts_with("gpu/") => entity_label(key, 0),
                    _ if key.starts_with("net/") => {
                        entity_label(key, net_at.get(key).copied().unwrap_or(0))
                    }
                    _ => return None,
                };
                (label != info.entity_label).then_some((info.id, label))
            })
            .collect();
        self.relabel(changes);
    }

    /// Whether the service collects none of the series of entity `key` now ([`Model::not_collected`] for each).
    fn collects_nothing_of(&self, key: &str) -> bool {
        let mut of = self
            .series
            .values()
            .filter(|s| s.desc.key.entity.as_str() == key)
            .peekable();
        of.peek().is_some() && of.all(|s| self.not_collected(s))
    }

    /// How current the latest sample of `id` is at the UI clock's reading ([`Model::set_now`]); `None` before its
    /// first sample. A series becomes `Old` when no sample arrived for 2.5 of its periods ([`Model::judged_period`]),
    /// also while no frame arrives at all (a stalled or lost collector, UIR-07).
    pub fn freshness(&self, id: SeriesId) -> Option<Freshness> {
        let live = self.current(id)?;
        let (t, value, flags) = live.last?;
        if flags.contains(SampleFlags::IMPLAUSIBLE) {
            return Some(Freshness::Implausible);
        }
        if value.is_none() {
            return Some(Freshness::NoValue(flags));
        }
        let age = self.now().map_or(0, |n| n.micros_since(t).max(0));
        if age.saturating_mul(2) > self.judged_period(id).saturating_mul(5) {
            Some(Freshness::Old { age_us: age })
        } else if flags.contains(SampleFlags::ESTIMATED) {
            let processors = self
                .series
                .get(&id)
                .is_some_and(|s| s.desc.key.source.as_str() == ESTIMATED_PROCESSORS_SOURCE);
            Some(Freshness::Estimated { processors })
        } else {
            Some(Freshness::Fresh)
        }
    }

    /// Whether a CPU temperature ([`CPU_TEMPERATURES`]) has a recent valid reading (DEC-202: Now then leaves the
    /// ACPI thermal zones out).
    pub fn reads_cpu_temperature(&self) -> bool {
        self.series
            .values()
            .any(|s| CPU_TEMPERATURES.contains(&s.metric()) && self.recently_valid(s.id))
    }

    /// Whether the catalogue holds a CPU temperature the service still collects (DEC-202: History's default charts
    /// then leave the ACPI thermal zones out).
    pub fn has_cpu_temperature(&self) -> bool {
        self.series
            .values()
            .any(|s| CPU_TEMPERATURES.contains(&s.metric()) && !self.not_collected(s))
    }

    /// Whether `id` had a valid value within 2.5 of its periods ([`Model::judged_period`]) before the clock's reading
    /// (BC-331): a source that misses one sample between valid ones still delivers.
    pub fn recently_valid(&self, id: SeriesId) -> bool {
        let Some(live) = self.current(id) else {
            return false;
        };
        let Some(&(t, _)) = live.ring.back() else {
            return false;
        };
        let age = self
            .now()
            .map_or(0, |n| n.micros().saturating_sub(t).max(0));
        age.saturating_mul(2) <= self.judged_period(id).saturating_mul(5)
    }

    /// The period a series' age is judged by (BC-2901): [`Model::period_of`], else one second, the period of every
    /// source not listed as slow ([`perfy_model::metrics::SLOW_SOURCES`]). A series with a single sample so far (a
    /// USB drive's read latency read once before it was unplugged) has no measured period; without this it stayed
    /// fresh for hours and its drive was never seen as gone.
    pub fn judged_period(&self, id: SeriesId) -> i64 {
        self.period_of(id).unwrap_or(PER_SECOND_US)
    }

    /// The sampling period of `id` in µs: the median of its latest intervals between two samples on this connection
    /// ([`Live::period_us`], BC-3048), else, for a source that samples less often than once a second, its period
    /// ([`perfy_model::metrics::slow_period_us`]: SMART every 10 min), so that a slow series is judged by its own
    /// period from its first sample on (LD-02, BC-2300); `None` before two samples of any other series.
    pub fn period_of(&self, id: SeriesId) -> Option<i64> {
        self.live.get(&id).and_then(|l| l.period_us).or_else(|| {
            self.series
                .get(&id)
                .and_then(|s| perfy_model::metrics::slow_period_us(s.desc.key.source.as_str()))
        })
    }

    /// Whether the first sample of `info`, which has none on this connection, is late (LD-02, BC-2300): the
    /// window's data (the replayed ring and what came after it, [`Model::first_tick`]) holds no sample of it over
    /// more than 2.5 of its periods ([`Model::period_of`]), or holds one of another series of its source and device
    /// ([`Model::device_sampled`], BC-3078); a series of a source that samples each second is late once the first
    /// seconds of the connection are over ([`crate::ui::tone::starting`]). A SMART series, read every 10 minutes, is
    /// not late in a window opened 8 minutes after its last reading. `false` once it has a sample.
    pub fn first_sample_late(&self, info: &SeriesInfo) -> bool {
        if self.live.get(&info.id).is_some_and(|l| l.last.is_some())
            || crate::ui::tone::starting(self)
        {
            return false;
        }
        let Some(period) = self.period_of(info.id) else {
            return true;
        };
        if self.device_sampled(info) {
            return true;
        }
        let since = match (self.first_tick, self.connected_at) {
            (Some(f), Some(c)) => f.min(c),
            (Some(t), None) | (None, Some(t)) => t,
            (None, None) => return false,
        };
        self.now()
            .is_some_and(|now| now.micros_since(since).saturating_mul(2) > period.saturating_mul(5))
    }

    /// Whether another series of `info`'s source and device has a sample on this connection (BC-3078). A provider
    /// writes every series it describes for a device at each of its readings (SMART, NVMe health, a drive's fill),
    /// so a series without a sample beside one that has is not written now: one an earlier build described, which the
    /// append-only catalogue keeps (the `disk.wear` of a SATA hard disk, LV-01). Only a series of a slow source
    /// ([`perfy_model::metrics::SLOW_SOURCES`]) asks: any other is late once the first seconds are over.
    fn device_sampled(&self, info: &SeriesInfo) -> bool {
        let key = &info.desc.key;
        perfy_model::metrics::slow_period_us(key.source.as_str()).is_some()
            && self.series.values().any(|s| {
                s.id != info.id
                    && s.desc.key.source == key.source
                    && s.desc.key.entity == key.entity
                    && self.live.get(&s.id).is_some_and(|l| l.last.is_some())
            })
    }

    /// The oldest tick received on this connection (the start of the replayed live ring); `None` before a frame.
    pub fn first_tick(&self) -> Option<Timestamp> {
        self.first_tick
    }

    /// Where the window's live rings start while they cover less than [`LIVE_SPAN_US`] (LD-03, BC-2301): the oldest
    /// tick received on this connection. A window just opened holds the minutes the service replays (about 10 on a
    /// machine with many sample groups), not 15. `None` once the rings cover the 15 minutes (within
    /// [`RING_FULL_SLACK_US`]), or before a frame.
    pub fn ring_start(&self) -> Option<Timestamp> {
        let (first, latest) = (self.first_tick?, self.latest_tick?);
        (latest.micros_since(first) < LIVE_SPAN_US - RING_FULL_SLACK_US).then_some(first)
    }

    /// The latest valid value of `id` while it is [`Model::recently_valid`]; `None` otherwise.
    pub fn recent_value(&self, id: SeriesId) -> Option<f64> {
        if !self.recently_valid(id) {
            return None;
        }
        self.current(id)?.ring.back().map(|(_, v)| *v)
    }

    /// The current frame rate (the latest recent `frame.fps`), for the capped label (DEC-128).
    pub fn current_fps(&self) -> Option<f64> {
        self.series_of("frame.fps")
            .find_map(|s| self.recent_value(s.id))
    }

    /// The tick of the latest valid value of `id` in its 15-minute ring; `None` without one since the connection.
    pub fn last_valid_tick(&self, id: SeriesId) -> Option<i64> {
        self.live.get(&id)?.ring.back().map(|(t, _)| *t)
    }

    /// The series of `metric` on any entity, in catalogue order.
    pub fn series_of<'a>(&'a self, metric: &'a str) -> impl Iterator<Item = &'a SeriesInfo> + 'a {
        self.series.values().filter(move |s| s.metric() == metric)
    }

    /// The collector's status of `source`; `None` when the status does not list it (or none arrived yet).
    /// Records the sources of `status` in Perfy's safety stop, and when one seen before is Ok again (DEC-166): a
    /// source passes through other states while it starts again, so only Ok counts as back. Bounded by the
    /// status's sources.
    fn note_safety_stops(&mut self, status: &StatusReply) {
        let entries = crate::ui::pages::sensors::merged_sources(&status.sources);
        for e in &entries {
            let id = e.source.as_str();
            if crate::ui::tone::safety_stop(&e.status) {
                self.off_seen.insert(id.to_owned());
                self.off_back.remove(id);
            } else if e.status.is_ok() && self.off_seen.remove(id) {
                let at = self.now.unwrap_or(Timestamp::from_micros(0));
                self.off_back.insert(id.to_owned(), at);
            }
        }
    }

    /// The sources that came back from a safety stop less than [`crate::ui::off::BACK_FOR_US`] ago and are still
    /// Ok.
    pub fn recently_back(&self) -> Vec<&str> {
        let now = self.now.unwrap_or(Timestamp::from_micros(0));
        self.off_back
            .iter()
            .filter(|(id, at)| {
                now.micros_since(**at) < crate::ui::off::BACK_FOR_US
                    && self.source_status(id).is_some_and(|s| s.is_ok())
            })
            .map(|(id, _)| id.as_str())
            .collect()
    }

    /// The status of `source` as its word and dot show it: the collector's, except for the agent's GPU sources, each
    /// of which shows its own state rather than the agent's merged status (`source_names::own_status`: a timestamp
    /// the driver does not keep is Ok, another vendor's state leaves it Ok; decided 2026-11-18). `None` when the
    /// status does not list it or none arrived yet.
    pub fn source_status(&self, source: &str) -> Option<&perfy_model::status::SourceStatus> {
        let status = self.status.as_ref()?;
        self.own_status.get(source).or_else(|| {
            status
                .sources
                .iter()
                .find(|e| e.source.as_str() == source)
                .map(|e| &e.status)
        })
    }

    /// The latest valid value of a series; `None` while disconnected ([`Model::live_values_shown`]).
    /// A value flagged IMPLAUSIBLE is not one (DEC-125): see [`Model::implausible_reading`].
    pub fn last_value(&self, id: SeriesId) -> Option<f64> {
        self.current(id)
            .and_then(|l| l.last)
            .and_then(|(_, v, f)| f.usable(v))
    }

    /// `Some(value as read)` when the latest sample of `id` is flagged IMPLAUSIBLE (`Some(None)`: it has no value,
    /// a NaN or an infinity), for the tagged display (DEC-125); `None` otherwise.
    pub fn implausible_reading(&self, id: SeriesId) -> Option<Option<f64>> {
        let (_, v, f) = self.current(id)?.last?;
        f.contains(SampleFlags::IMPLAUSIBLE).then_some(v)
    }

    /// Series of a domain grouped by entity label, in catalogue order.
    pub fn by_domain(&self, domain: Domain) -> Vec<(String, Vec<&SeriesInfo>)> {
        let mut groups: Vec<(String, Vec<&SeriesInfo>)> = Vec::new();
        for info in self.series.values().filter(|s| s.domain == domain) {
            match groups.iter_mut().find(|(e, _)| *e == info.entity_label) {
                Some((_, v)) => v.push(info),
                None => groups.push((info.entity_label.clone(), vec![info])),
            }
        }
        groups
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.connection, Connection::Connected { .. })
    }

    /// Whether the live values are shown (DEC-119): not while disconnected, from the moment the connection is lost,
    /// so that the last values received never look current. [`Model::last_value`], [`Model::recent_value`],
    /// [`Model::recently_valid`], [`Model::freshness`], [`Model::age`] and so [`Model::current_label`] then answer
    /// as without a sample; the 15-minute rings ([`Model::ring_stats`], the sparklines) stay, as dated history.
    pub fn live_values_shown(&self) -> bool {
        !matches!(self.connection, Connection::Disconnected { .. })
    }

    /// Whether the window waits for the current data of a connection just made (RECONNECT-STALE, BC-1210): from
    /// the click on "Reconnect" until the connection is made ([`Event::Connecting`] after a connection), and while
    /// the service replays its 15-minute live ring from the oldest frame, that is while the newest frame held is
    /// older than the connection by more than the staleness of the fastest series (2.5 periods, at least
    /// [`crate::ui::app::LABEL_STALE_US`]), for the first
    /// [`crate::ui::tone::FIRST_READING_US`] of the connection. The ages of that data are the previous minutes', not
    /// a delay of the service: the live values answer as without a sample ("no sample yet"), and the callers that
    /// print an age say "waiting" instead. If the stream has not caught up when the start-up window is over, the
    /// real age shows. A stall that begins after the replay reached the connection's start shows as stale at once.
    pub fn waiting_for_data(&self) -> bool {
        if self.reconnecting {
            return true;
        }
        let Connection::Connected { .. } = self.connection else {
            return false;
        };
        let (Some(at), Some(now), Some(latest)) = (self.connected_at, self.now(), self.latest_tick)
        else {
            return false;
        };
        // Behind the connection by more than the fastest series' staleness (2.5 periods, at least the label's 5 s):
        // the newest frame would read as old whatever its series. A catalogue of slow groups only is never behind.
        let behind = self
            .fastest_period_us
            .map_or(0, |p| p.saturating_mul(5) / 2)
            .max(crate::ui::app::LABEL_STALE_US);
        now.micros_since(at) < crate::ui::tone::FIRST_READING_US && at.micros_since(latest) > behind
    }

    /// The live state of `id` while [`Model::live_values_shown`] and not [`Model::waiting_for_data`].
    fn current(&self, id: SeriesId) -> Option<&Live> {
        self.live
            .get(&id)
            .filter(|_| self.live_values_shown() && !self.waiting_for_data())
    }

    /// The age of the latest tick at the UI clock's reading, in µs and at least 0 ("As of ..., 10 s ago");
    /// `None` before the first frame.
    pub fn data_age(&self) -> Option<i64> {
        let latest = self.latest_tick?;
        Some(self.now()?.micros_since(latest).max(0))
    }

    /// The time left until the session asks again while the service is busy (zero once it is due).
    pub fn busy_retry_in(&self) -> Option<Duration> {
        let busy = self.busy.as_ref()?;
        let left = self
            .now()
            .map_or(0, |n| busy.retry_at.micros_since(n))
            .max(0);
        Some(Duration::from_micros(left.unsigned_abs()))
    }

    /// The time left until the next connection attempt while disconnected (zero once it is due).
    pub fn retry_in(&self) -> Option<Duration> {
        let Connection::Disconnected { retry_at, .. } = &self.connection else {
            return None;
        };
        let left = self.now().map_or(0, |n| retry_at.micros_since(n)).max(0);
        Some(Duration::from_micros(left.unsigned_abs()))
    }

    /// The age at `now` (the injected clock, UIR-07) of the latest sample of `id`, in µs and at least 0; `None`
    /// before its first sample. Unlike [`Model::freshness`], it keeps growing while no frame arrives.
    pub fn age(&self, id: SeriesId, now: Timestamp) -> Option<i64> {
        let (t, _, _) = self.current(id)?.last?;
        Some(now.micros_since(t).max(0))
    }

    /// The latest live label (UIR-08) from `label.state`, `label.reason`, `label.workload` and `label.confidence` on
    /// `sys`, and the `label.role.<kind>` series (3 = dominant; ties go to the first in catalogue order); its age is
    /// measured at `now`. `None` until a `label.state` value arrives.
    pub fn current_label(&self, now: Timestamp) -> Option<LiveLabel> {
        let on_sys = |metric: &str| {
            self.series
                .values()
                .find(|s| s.metric() == metric && s.desc.key.entity.as_str() == "sys")
        };
        let code = |metric: &str| {
            on_sys(metric)
                .and_then(|s| self.last_value(s.id))
                .and_then(|v| u8::try_from(v.round() as i64).ok())
        };
        let state_series = on_sys("label.state")?;
        let state = code("label.state").and_then(State::from_code)?;
        let dominant = self.series.values().find_map(|s| {
            let (_, kind) = ROLE_METRICS.iter().find(|(m, _)| *m == s.metric())?;
            (self.last_value(s.id) == Some(ROLE_DOMINANT))
                .then(|| (*kind, s.desc.key.entity.clone()))
        });
        Some(LiveLabel {
            state,
            dominant,
            workload: code("label.workload").and_then(Workload::from_code),
            confidence: on_sys("label.confidence").and_then(|s| self.last_value(s.id)),
            reason: code("label.reason").and_then(LabelReason::from_code),
            age_us: self.age(state_series.id, now)?,
        })
    }

    /// Item 618: the 15-minute ring of the classifier's live label (`label.state` on `sys`): the ticks of the seconds
    /// it labelled, oldest first, since the connection (the service replays its ring at a connection). `None` when the
    /// catalogue has no live label or none arrived. Not hidden while disconnected: the Timeline cache reads it only
    /// with an answer or a request, over a connection.
    pub fn label_ring(&self) -> Option<&VecDeque<(i64, f64)>> {
        let series = self
            .series_of("label.state")
            .find(|s| s.desc.key.entity.as_str() == "sys")?;
        self.live.get(&series.id).map(|l| &l.ring)
    }

    /// Whether the catalogue holds the classifier's live label (`label.state` on `sys`).
    pub fn has_label_series(&self) -> bool {
        self.series_of("label.state")
            .any(|s| s.desc.key.entity.as_str() == "sys")
    }

    /// Whether the inventory lists the disk `entity` as an NVMe or SATA SSD (DEC-182): the Storage tile then shows
    /// its throughput, and the disk card names its active time "Requests outstanding". `false` for a hard disk, an
    /// unknown class and without an inventory, which keep active time.
    pub fn is_solid_state_disk(&self, entity: &str) -> bool {
        self.device_names().is_solid_state_disk(entity)
    }

    /// The inventory class (`disk.N.class`: `nvme`, `ssd`, `hdd`, `unknown`) of the disk `entity`; `None` without an
    /// inventory or a class for it.
    pub fn disk_class(&self, entity: &str) -> Option<String> {
        self.device_names().disk_class_of(entity).map(str::to_owned)
    }

    /// The read and write rate series (`disk.read.bytes`, `disk.write.bytes`) of the disk `entity`.
    pub fn disk_rate_series(&self, entity: &EntityKey) -> Vec<SeriesId> {
        ["disk.read.bytes", "disk.write.bytes"]
            .into_iter()
            .flat_map(|metric| self.series_of(metric))
            .filter(|s| s.desc.key.entity == *entity)
            .map(|s| s.id)
            .collect()
    }

    /// Whether the Storage tile compares drives by their throughput (DEC-182): when the inventory lists at least
    /// one drive with a current active time as an NVMe or SATA SSD, whose active time reads 100 % far below what it
    /// can do. Otherwise by active time, as before the inventory arrives. In a mix of hard disks and SSDs every drive
    /// is compared by throughput, the one unit they share.
    pub fn follows_disk_by_rate(&self) -> bool {
        let devices = self.device_names();
        self.series_of("disk.busy")
            .filter(|s| self.last_value(s.id).is_some())
            .any(|s| devices.is_solid_state_disk(s.desc.key.entity.as_str()))
    }

    /// How the drive of the active-time series `id` ranks for the Storage tile: its mean active time over the
    /// 15-minute ring or, `by_rate`, its mean read plus write rate; `None` without a valid sample, or for a mean that
    /// is not a number (absurd values).
    fn disk_score(&self, id: SeriesId, by_rate: bool) -> Option<f64> {
        let mean = if by_rate {
            let entity = &self.series.get(&id)?.desc.key.entity;
            let means: Vec<f64> = self
                .disk_rate_series(entity)
                .into_iter()
                .filter_map(|r| self.ring_stats(r).map(|s| s.mean))
                .collect();
            (!means.is_empty()).then(|| means.iter().sum())
        } else {
            self.ring_stats(id).map(|r| r.mean)
        };
        mean.filter(|m| !m.is_nan())
    }

    /// The drive's value now, for a tie between two means: its active time `busy` or, `by_rate`, its read plus write
    /// rate.
    fn disk_now(&self, id: SeriesId, busy: f64, by_rate: bool) -> f64 {
        if !by_rate {
            return busy;
        }
        let Some(info) = self.series.get(&id) else {
            return f64::NEG_INFINITY;
        };
        let sum: f64 = self
            .disk_rate_series(&info.desc.key.entity)
            .into_iter()
            .filter_map(|r| self.last_value(r))
            .filter(|v| v.is_finite())
            .sum();
        if sum.is_nan() { f64::NEG_INFINITY } else { sum }
    }

    /// The drive with the highest mean over its 15-minute ring ([`Model::disk_score`]), among the drives with a
    /// current active time; ties go to the drive busiest now. Its mean is the second value.
    fn busiest_disk(&self, by_rate: bool) -> Option<(SeriesId, f64)> {
        let mean = |id: SeriesId| self.disk_score(id, by_rate).unwrap_or(f64::NEG_INFINITY);
        self.series_of("disk.busy")
            .filter_map(|s| {
                self.last_value(s.id)
                    .map(|v| (s.id, self.disk_now(s.id, v, by_rate)))
            })
            .max_by(|a, b| mean(a.0).total_cmp(&mean(b.0)).then(a.1.total_cmp(&b.1)))
            .map(|(id, _)| (id, mean(id)))
    }

    /// The drive the Storage tile follows (TILE-CHART, TILE-DRIVE): the one with the highest mean active time over the
    /// 15-minute ring, kept until another drive's mean exceeds its own by [`FOLLOW_SWITCH_FACTOR`] or it has no current
    /// value any more, so that the tile's chart is one drive's history and does not change drive each time two means
    /// cross. Chosen as frames arrive and inventories, reset by a new connection; before any frame it is the best
    /// drive now. When an SSD is among the drives the mean is that of the read plus write rate (DEC-182,
    /// [`Model::follows_disk_by_rate`]). The drive is given by its active-time series (`disk.busy`).
    pub fn followed_disk(&self) -> Option<SeriesId> {
        self.followed_disk
            .filter(|id| self.series.contains_key(id) && self.last_value(*id).is_some())
            .or_else(|| {
                self.busiest_disk(self.follows_disk_by_rate())
                    .map(|(id, _)| id)
            })
    }

    /// The drive chosen as frames and inventories arrived, before the checks of [`Model::followed_disk`]: for the key
    /// of a value kept from the followed drive (item 509), which this choice, the catalogue, the live rings and the
    /// clock decide.
    pub fn followed_disk_choice(&self) -> Option<SeriesId> {
        self.followed_disk
    }

    /// Keeps [`Model::followed_disk`] up to date after a frame or an inventory.
    fn update_followed_disk(&mut self) {
        let by_rate = self.follows_disk_by_rate();
        // A change of basis chooses again: the two means are in different units.
        let same_basis = by_rate == self.followed_by_rate;
        self.followed_by_rate = by_rate;
        let Some((best, best_mean)) = self.busiest_disk(by_rate) else {
            self.followed_disk = None;
            return;
        };
        let current = self
            .followed_disk
            .filter(|_| same_basis)
            .filter(|id| self.series.contains_key(id) && self.last_value(*id).is_some())
            .and_then(|id| {
                self.disk_score(id, by_rate)
                    .filter(|m| m.is_finite())
                    .map(|m| (id, m))
            });
        self.followed_disk = Some(match current {
            Some((id, mean)) if id != best && best_mean <= mean * FOLLOW_SWITCH_FACTOR => id,
            _ => best,
        });
    }

    /// The minimum, maximum and mean of the valid samples of `id` in its 15-minute ring (UIR-26).
    pub fn ring_stats(&self, id: SeriesId) -> Option<RingStats> {
        RingStats::of(self.live.get(&id)?.ring.iter().map(|(_, v)| *v))
    }

    /// Whether `info` is the speed of a named board fan header that read exactly 0 rpm over at least
    /// [`EMPTY_FAN_SPAN_US`] of its ring (BC-286): most likely no fan on the header (CPU_FAN1 beside an AIO pump on
    /// PUMP_SYS1), which "0 rpm" next to a duty of 100 % made read as a failed fan.
    pub fn is_empty_fan_header(&self, info: &SeriesInfo) -> bool {
        if info.metric() != "board.fan.speed" || info.is_unnamed_board_input() {
            return false;
        }
        let Some(live) = self.live.get(&info.id) else {
            return false;
        };
        let (Some((first, _)), Some((last, _))) = (live.ring.front(), live.ring.back()) else {
            return false;
        };
        last - first >= EMPTY_FAN_SPAN_US && live.ring.iter().all(|(_, v)| *v == 0.0)
    }

    /// Whether `info` waits for a current reading in the first seconds of a connection ([`crate::ui::tone::starting`]
    /// or no data yet): none, or only an old one (BC-2924). A device or a default chart waiting so is left out until
    /// it reads or the start ends, when [`Model::not_collected`] can judge: a USB stick seen earlier showed its rows
    /// and its charts for those seconds and then disappeared (2026-11-09). Not while disconnected.
    pub fn awaiting_first_reading(&self, info: &SeriesInfo) -> bool {
        self.is_connected()
            && (self.waiting_for_data() || crate::ui::tone::starting(self))
            && !self
                .freshness(info.id)
                .is_some_and(|f| !matches!(f, Freshness::Old { .. }))
    }

    /// Whether the service collects nothing for `info` now (LC-01, BC-2000). The catalogue is append-only: it keeps
    /// the series of every device the service ever read (a USB stick or a memory card removed since, a virtual disk
    /// no longer attached, an adapter or a GPU taken out). A series the service collects gets a sample on every tick
    /// of its group, flagged STALE when its provider is late, and the connection replays the last 15 minutes; so a
    /// series without any sample since the connection, once its first seconds are over, is not collected now. That
    /// holds only while its source runs: listed as Ok with a valid value of another of its series since the
    /// connection, or not listed by the service's status at all (a source an earlier build had). A source that is
    /// not Ok, or Ok without delivering anything, keeps its rows and their reason.
    pub fn not_collected(&self, info: &SeriesInfo) -> bool {
        if !self.is_connected() || self.waiting_for_data() || crate::ui::tone::starting(self) {
            return false;
        }
        if self.live.get(&info.id).is_some_and(|l| l.last.is_some()) {
            return false;
        }
        // LD-02 (BC-2300): the first sample of a slow series may not be due yet.
        if !self.first_sample_late(info) {
            return false;
        }
        let source = &info.desc.key.source;
        match self.source_status(source.as_str()) {
            Some(perfy_model::status::SourceStatus::Ok) => self
                .series
                .values()
                .filter(|s| s.desc.key.source == *source)
                .any(|s| self.last_valid_tick(s.id).is_some()),
            Some(_) => false,
            None => self.status.is_some(),
        }
    }

    /// Whether `info` is a Super I/O input without a board name that read exactly 0 over its whole 15-minute ring
    /// (BC-286): an unconnected input (temperatures 4-10 on the MSI board the NCT6687D tables were checked on), which Now does not show. A named input that
    /// reads 0 (a stopped fan) is shown.
    pub fn is_unconnected(&self, info: &SeriesInfo) -> bool {
        info.is_unnamed_board_input()
            && self
                .ring_stats(info.id)
                .is_some_and(|r| r.min >= 0.0 && r.max <= 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 447: a stale row's age reads in minutes and seconds from a minute on, as its value's "12 min 34 s old"
    /// (it read "stale: no sample for 754 s"); under a minute it stays in seconds.
    #[test]
    fn a_stale_age_reads_in_minutes_and_seconds() {
        assert_eq!(
            Freshness::Old {
                age_us: 754_000_000
            }
            .text(),
            "stale: no sample for 12\u{a0}min\u{a0}34\u{a0}s"
        );
        assert_eq!(
            Freshness::Old { age_us: 6_000_000 }.text(),
            "stale: no sample for 6\u{a0}s"
        );
    }

    /// LAP-06: the power source, Energy saver, the effective mode and the battery are one Measurements section, after
    /// Network, and never a Now card.
    #[test]
    fn power_and_battery_series_are_their_own_section() {
        for m in [
            "power.ac",
            "power.saver",
            "power.effective_mode",
            "battery.charge",
            "battery.capacity.full",
        ] {
            assert_eq!(Domain::of_metric(m), Domain::Power, "{m}");
        }
        assert_eq!(Domain::Power.title(), "Power and battery");
        let at = |d: Domain| Domain::ALL.iter().position(|x| *x == d);
        assert_eq!(at(Domain::Power), at(Domain::Network).map(|i| i + 1));
    }

    #[test]
    fn entity_keys_get_readable_labels() {
        assert_eq!(entity_label("cpu/pkg0", 0), "CPU package 0");
        assert_eq!(entity_label("cpu/pkg0/ccd1", 0), "CPU CCD 1");
        assert_eq!(entity_label("mem", 0), "Memory");
        assert_eq!(
            entity_label(
                r"gpu/PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0&0&0&00000002",
                0
            ),
            "GPU 1002:7550"
        );
        assert_eq!(
            entity_label("disk/WD_BLACK%20SN850X%204000GB/SERIAL-2", 0),
            "WD_BLACK SN850X 4000GB"
        );
        assert_eq!(
            entity_label("net/{00000000-0000-0000-0000-000000000001}", 2),
            "Network adapter 2"
        );
    }

    /// Item 241: a thermal zone is named by the last name of its ACPI path, in upper case.
    #[test]
    fn thermal_zones_are_named_by_their_zone() {
        let key = |zone: &str| {
            perfy_model::identity::EntityKey::chip(&format!("acpitz:{zone}"))
                .expect("key")
                .as_str()
                .to_owned()
        };
        assert_eq!(entity_label(&key(r"\_TZ.THM0"), 0), "Thermal zone THM0");
        assert_eq!(
            entity_label(&key(r"\_SB.PCI0.LPCB.EC0.TZ01"), 0),
            "Thermal zone TZ01"
        );
        assert_eq!(entity_label(&key("CPUZ"), 0), "Thermal zone CPUZ");
        assert_eq!(entity_label(&key(r"\."), 0), "Thermal zone");
    }

    #[test]
    fn unknown_metrics_keep_their_name() {
        assert_eq!(metric_label("cpu.busy", "pdh-cpu"), "Load");
        assert_eq!(metric_label("gpu.temp", "adlx"), "Edge temperature");
        assert_eq!(metric_label("gpu.temp", "nvml"), "Die temperature");
        assert_eq!(metric_label("gpu.temp", "d3dkmt"), "Temperature");
        assert_eq!(metric_label("frame.time", "presentmon"), "frame.time");
    }

    /// Bug class: a label written for a metric name that no provider uses (the M5 table had `cpu.temp`,
    /// `gpu.power`, `cpu.clock.effective`, `disk.active` and `disk.latency`) is never shown.
    /// BC-262: every catalogue metric has a display label; a metric without one showed its raw name
    /// (`gpu.util.compute` on the Now GPU card).
    #[test]
    fn every_catalogue_metric_has_a_label() {
        let missing: Vec<&str> = perfy_model::metrics::METRICS
            .iter()
            .filter(|m| metric_label(m.metric, m.source) == m.metric)
            .map(|m| m.metric)
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn labels_name_catalogue_metrics() {
        for (metric, _) in METRIC_LABELS {
            assert!(
                perfy_model::metrics::rows(metric).next().is_some(),
                "{metric}"
            );
        }
        for (metric, source, _) in SOURCE_LABELS {
            assert!(
                perfy_model::metrics::spec(metric, source).is_some(),
                "{metric} {source}"
            );
        }
    }

    /// A model with the catalogue `series` (metric, entity key, source) and one frame per `(tick s, values)`.
    fn model_with(series: &[(&str, &str, &str)], frames: &[(i64, &[Option<f64>])]) -> Model {
        let entries = series
            .iter()
            .enumerate()
            .map(
                |(i, (metric, entity, source))| perfy_wire::ui::CatalogEntry {
                    id: SeriesId(i as u32 + 1),
                    desc: perfy_model::metrics::desc(
                        metric,
                        perfy_model::identity::EntityKey::parse(entity).expect("entity key"),
                        source,
                    )
                    .expect("catalogued"),
                },
            )
            .collect();
        let mut model = Model::default();
        model.apply(Event::Catalog(CatalogReply::Full {
            epoch: 1,
            series: entries,
        }));
        for (tick, values) in frames {
            model.apply(Event::Frame(perfy_model::frame::GroupFrame {
                group: perfy_model::frame::GroupId(0),
                tick: Timestamp::from_micros(tick * 1_000_000),
                samples: values
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        (
                            SeriesId(i as u32 + 1),
                            perfy_model::frame::Sample {
                                value: *v,
                                flags: SampleFlags::NONE,
                            },
                        )
                    })
                    .collect(),
            }));
        }
        model
    }

    /// Bug class BC-375 (PA-03): History named its series by the catalogue label ("GPU 1002:7550: Temperature",
    /// "Network adapter 1: Received") although the inventory names the devices; every view now takes the
    /// inventory's name (GPU name, drive letters and model with its medium, adapter alias), and a name two entities
    /// would share keeps the catalogue label. BC-3041 (item 307): two drives of one model are numbered by their places
    /// among the catalogue's drives of that model ("Twin HDD #1", "Twin HDD #2"); both read "Twin HDD".
    #[test]
    fn devices_take_their_inventory_names() {
        use perfy_model::identity::EntityKey;
        let gpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0").expect("gpu");
        let disk = EntityKey::disk("WD_BLACK SN850X 4000GB", "0001").expect("disk");
        let twin_a = EntityKey::disk("Twin HDD", "0002").expect("disk");
        let twin_b = EntityKey::disk("Twin HDD", "0003").expect("disk");
        let net = EntityKey::net("{90d4b67a-7e60-48e3-81de-72c9b142a576}").expect("net");
        let mut m = model_with(
            &[
                ("gpu.temp", gpu.as_str(), "d3dkmt"),
                ("disk.busy", disk.as_str(), "pdh"),
                ("disk.busy", twin_a.as_str(), "pdh"),
                ("disk.busy", twin_b.as_str(), "pdh"),
                ("net.rx", net.as_str(), "iphlp"),
            ],
            &[],
        );
        assert_eq!(m.series[&SeriesId(1)].entity_label, "GPU 1002:7550");
        // Without an inventory, the twins are numbered too.
        assert_eq!(m.series[&SeriesId(3)].entity_label, "Twin HDD #1");
        assert_eq!(m.series[&SeriesId(4)].entity_label, "Twin HDD #2");
        assert_eq!(
            m.series[&SeriesId(2)].entity_label,
            "WD_BLACK SN850X 4000GB"
        );
        let items = [
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
            ("disk.0.model", "WD_BLACK SN850X 4000GB"),
            ("disk.0.class", "nvme"),
            ("disk.0.volumes", "C:"),
            ("disk.1.model", "Twin HDD"),
            ("disk.2.model", "Twin HDD"),
            ("net.0.entity", net.as_str()),
            ("net.0.alias", "Ethernet"),
        ];
        m.apply(Event::Inventory(Some(perfy_wire::ui::InventorySnapshot {
            taken_at: Timestamp::from_micros(0),
            items: items
                .iter()
                .map(|(k, v)| perfy_wire::ui::InventoryItem {
                    key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                    value: (*v).to_owned(),
                })
                .collect(),
        })));
        let label = |id: u32| m.series[&SeriesId(id)].entity_label.clone();
        assert_eq!(label(1), "AMD Radeon RX 9070");
        assert_eq!(label(2), "C: WD_BLACK SN850X 4000GB (NVMe)");
        assert_eq!(label(3), "Twin HDD #1");
        assert_eq!(label(4), "Twin HDD #2");
        assert_eq!(label(5), "Ethernet");
    }

    /// A frame at `tick` s with a sample of each series of `ids`.
    fn frame_of(tick: i64, ids: &[u32]) -> Event {
        Event::Frame(perfy_model::frame::GroupFrame {
            group: perfy_model::frame::GroupId(0),
            tick: at(tick),
            samples: ids
                .iter()
                .map(|id| {
                    (
                        SeriesId(*id),
                        perfy_model::frame::Sample {
                            value: Some(50.0),
                            flags: SampleFlags::NONE,
                        },
                    )
                })
                .collect(),
        })
    }

    /// The discrete GPU (series 1) and the integrated GPU (series 2) of review probe P3, `gpu.temp` each, connected 12
    /// s ago (past the first seconds), with `adlx` Ok and a sample each second of the series of `reporting`.
    fn two_gpus(reporting: &[u32]) -> Model {
        use perfy_model::identity::EntityKey;
        let dgpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0").expect("gpu");
        let igpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_13C0&SUBSYS_00000000&REV_00\0").expect("gpu");
        let mut m = model_with(
            &[
                ("gpu.temp", dgpu.as_str(), "adlx"),
                ("gpu.temp", igpu.as_str(), "adlx"),
            ],
            &[],
        );
        m.set_now(at(1000));
        connect(&mut m);
        m.apply(Event::Status(perfy_wire::ui::StatusReply {
            state: perfy_wire::ui::ServiceState::Running,
            config_error: false,
            no_agent_in_session: false,
            sources: vec![perfy_wire::ui::SourceEntry {
                source: perfy_model::identity::SourceName::new("adlx").expect("source"),
                status: perfy_model::status::SourceStatus::Ok,
            }],
        }));
        for tick in 1000..=1012 {
            m.set_now(at(tick));
            m.apply(frame_of(tick, reporting));
        }
        m
    }

    /// A snapshot that lists the discrete GPU only: taken before the integrated GPU arrived, or after it was turned
    /// off.
    fn discrete_gpu_only() -> Event {
        let items = [
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
            ("gpu.count", "1"),
        ];
        Event::Inventory(Some(perfy_wire::ui::InventorySnapshot {
            taken_at: at(1012),
            items: items
                .iter()
                .map(|(k, v)| perfy_wire::ui::InventoryItem {
                    key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                    value: (*v).to_owned(),
                })
                .collect(),
        }))
    }

    /// N4-UI-03 (BC-2000): a GPU whose series report keeps its catalogue label when a snapshot does not list it (one
    /// taken before the GPU arrived); review probe P3 named it "AMD GPU 1002:13C0 (not present)".
    #[test]
    fn a_gpu_whose_series_report_is_not_named_not_present() {
        let mut m = two_gpus(&[1, 2]);
        m.apply(discrete_gpu_only());
        assert_eq!(m.series[&SeriesId(2)].entity_label, "GPU 1002:13C0");
    }

    /// LE-11, N4-UI-03: a GPU the service collects nothing for, past the first seconds, is named "(not present)"; it
    /// takes its catalogue label back at the next snapshot once its series report.
    #[test]
    fn a_gpu_is_named_not_present_while_none_of_its_series_reports() {
        let mut m = two_gpus(&[1]);
        m.apply(discrete_gpu_only());
        let label = |m: &Model| m.series[&SeriesId(2)].entity_label.clone();
        assert_eq!(label(&m), "AMD GPU 1002:13C0 (not present)");
        m.set_now(at(1013));
        m.apply(frame_of(1013, &[1, 2]));
        m.apply(discrete_gpu_only());
        assert_eq!(label(&m), "GPU 1002:13C0");
    }

    /// [`discrete_gpu_only`] with the integrated GPU's last-known name the service appends (LE-11, DEC-173).
    fn discrete_gpu_only_with_last_name() -> Event {
        let Event::Inventory(Some(mut snapshot)) = discrete_gpu_only() else {
            unreachable!("an inventory")
        };
        for (k, v) in [
            ("gone.gpu.0.device", "1002:13C0"),
            ("gone.gpu.0.name", "AMD Radeon(TM) 780M Graphics"),
            ("gone.gpu.0.kind", "integrated"),
        ] {
            snapshot.items.push(perfy_wire::ui::InventoryItem {
                key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                value: v.to_owned(),
            });
        }
        Event::Inventory(Some(snapshot))
    }

    /// LE-11 (DEC-173): with the last-known name, a GPU the service collects nothing for is named by its model and
    /// marked; once its series report again, by its model alone.
    #[test]
    fn a_gone_gpu_is_named_by_its_last_known_model() {
        let mut m = two_gpus(&[1]);
        m.apply(discrete_gpu_only_with_last_name());
        let label = |m: &Model| m.series[&SeriesId(2)].entity_label.clone();
        assert_eq!(
            label(&m),
            "AMD Radeon 780M Graphics (integrated, not present)"
        );
        m.set_now(at(1013));
        m.apply(frame_of(1013, &[1, 2]));
        m.apply(discrete_gpu_only_with_last_name());
        assert_eq!(label(&m), "AMD Radeon 780M Graphics (integrated)");
    }

    /// BC-3041 (item 307, review M1): a drive the inventory lists once while the catalogue holds it under two keys
    /// (an old key the collector no longer reads, series 1, and the one it reads, series 2): the label of each key,
    /// which Now's heading and Measurements' captions show, and the names of the limiter line and Explain follow one
    /// rule. The collected key is the listed disk, with its letters; the old key is numbered, without letters. The
    /// labels numbered both keys while the limiter line gave both "Disk D: (HDD)". Before the second key reports,
    /// which one is the listed disk cannot be told and both are numbered.
    #[test]
    fn a_drive_listed_once_under_two_keys_has_one_name_on_every_page() {
        use perfy_analyze::score::ResourceKind as K;
        use perfy_model::identity::EntityKey;
        let old = EntityKey::disk("Twin HDD", "OLD-0001").expect("disk");
        let now = EntityKey::disk("Twin HDD", "NEW-0002").expect("disk");
        let mut m = model_with(
            &[
                ("disk.busy", old.as_str(), "pdh"),
                ("disk.busy", now.as_str(), "pdh"),
            ],
            &[],
        );
        m.set_now(at(1000));
        connect(&mut m);
        m.apply(Event::Status(perfy_wire::ui::StatusReply {
            state: perfy_wire::ui::ServiceState::Running,
            config_error: false,
            no_agent_in_session: false,
            sources: vec![perfy_wire::ui::SourceEntry {
                source: perfy_model::identity::SourceName::new("pdh").expect("source"),
                status: perfy_model::status::SourceStatus::Ok,
            }],
        }));
        let inventory = || {
            Event::Inventory(Some(perfy_wire::ui::InventorySnapshot {
                taken_at: at(1012),
                items: [
                    ("disk.count", "1"),
                    ("disk.0.model", "Twin HDD"),
                    ("disk.0.class", "hdd"),
                    ("disk.0.volumes", "D:"),
                ]
                .iter()
                .map(|(k, v)| perfy_wire::ui::InventoryItem {
                    key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                    value: (*v).to_owned(),
                })
                .collect(),
            }))
        };
        m.apply(inventory());
        let label = |m: &Model, id: u32| m.series[&SeriesId(id)].entity_label.clone();
        // Nothing reported yet: which key is the listed disk is not known.
        assert_eq!(label(&m, 1), "Twin HDD #1 (HDD)");
        assert_eq!(label(&m, 2), "Twin HDD #2 (HDD)");
        assert_eq!(
            m.device_names()
                .entity_short(now.as_str(), K::Disk)
                .as_deref(),
            Some("Disk Twin HDD #2 (HDD)")
        );
        for tick in 1000..=1012 {
            m.set_now(at(tick));
            m.apply(frame_of(tick, &[2]));
        }
        m.apply(inventory());
        assert_eq!(label(&m, 2), "D: Twin HDD (HDD)");
        assert_eq!(label(&m, 1), "Twin HDD #1 (HDD)");
        let devices = m.device_names();
        assert_eq!(
            devices.entity_short(now.as_str(), K::Disk).as_deref(),
            Some("Disk D: (HDD)")
        );
        assert_eq!(
            devices.resource_device(K::Disk, now.as_str()).as_deref(),
            Some("D: Twin HDD (HDD)")
        );
        assert_eq!(
            devices.entity_short(old.as_str(), K::Disk).as_deref(),
            Some("Disk Twin HDD #1 (HDD)")
        );
        assert_eq!(
            devices.resource_device(K::Disk, old.as_str()).as_deref(),
            Some("Twin HDD #1 (HDD)")
        );
        assert_eq!(devices.disk_label(old.as_str()), None);
    }

    /// BC-3041 (review m5): a catalogue at its largest, 16 384 series of drives of one model, is labelled in a bounded
    /// time; the numbers were looked up by scanning the catalogue for each series.
    #[test]
    fn a_catalogue_of_many_drives_of_one_model_is_labelled_at_once() {
        use perfy_model::identity::EntityKey;
        let keys: Vec<String> = (0..16_384)
            .map(|i| {
                EntityKey::disk("Twin HDD", &format!("S{i:05}"))
                    .expect("disk")
                    .as_str()
                    .to_owned()
            })
            .collect();
        let series: Vec<(&str, &str, &str)> = keys
            .iter()
            .map(|k| ("disk.busy", k.as_str(), "pdh"))
            .collect();
        let started = std::time::Instant::now();
        let m = model_with(&series, &[]);
        let took = started.elapsed();
        assert_eq!(m.series[&SeriesId(16_384)].entity_label, "Twin HDD #16384");
        assert!(took < std::time::Duration::from_secs(10), "{took:?}");
    }

    /// LE-11: an adapter the snapshot no longer lists takes its last-known alias (it read "Network adapter 2"), and
    /// its catalogue label again once no snapshot names it.
    #[test]
    fn a_gone_adapter_takes_its_last_known_alias_and_its_catalogue_label_back() {
        use perfy_model::identity::EntityKey;
        let wifi = EntityKey::net("{0000000b-0000-0000-0000-000000000000}").expect("net");
        let usb = EntityKey::net("{0000000a-0000-0000-0000-000000000000}").expect("net");
        let mut m = model_with(
            &[
                ("net.rx", wifi.as_str(), "iphlp"),
                ("net.rx", usb.as_str(), "iphlp"),
            ],
            &[],
        );
        let inventory = |items: &[(&str, &str)]| {
            Event::Inventory(Some(perfy_wire::ui::InventorySnapshot {
                taken_at: Timestamp::from_micros(0),
                items: items
                    .iter()
                    .map(|(k, v)| perfy_wire::ui::InventoryItem {
                        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                        value: (*v).to_owned(),
                    })
                    .collect(),
            }))
        };
        let listed = [("net.0.entity", wifi.as_str()), ("net.0.alias", "Wi-Fi")];
        let mut with_gone = listed.to_vec();
        with_gone.extend([
            ("gone.net.0.entity", usb.as_str()),
            ("gone.net.0.alias", "USB Ethernet"),
        ]);
        m.apply(inventory(&with_gone));
        let label = |m: &Model, id: u32| m.series[&SeriesId(id)].entity_label.clone();
        assert_eq!(
            (label(&m, 1), label(&m, 2)),
            ("Wi-Fi".into(), "USB Ethernet".into())
        );
        m.apply(inventory(&listed));
        assert_eq!(label(&m, 2), "Network adapter 2");
    }

    /// Item 302: the adapters have one numbering, the catalogue's order (not the GUIDs'): Measurements' labels and
    /// the order Bottlenecks numbers its lanes and rows by (the model's kept `device_names`, through
    /// `DeviceNames::with_adapters`) give each the same number, also after a catalogue in another order (BC-2976:
    /// the kept names follow the catalogue).
    #[test]
    fn adapters_are_numbered_by_one_catalogue_order() {
        use perfy_model::identity::EntityKey;
        let net = |hex: &str| {
            EntityKey::net(&format!("{{{hex}-0000-0000-0000-000000000000}}")).expect("net")
        };
        let (c, a, b) = (net("0000000c"), net("0000000a"), net("0000000b"));
        let mut m = model_with(
            &[
                ("net.rx", c.as_str(), "iphlp"),
                ("net.rx", a.as_str(), "iphlp"),
                ("cpu.busy", "cpu/pkg0", "pdh-cpu"),
                ("net.rx", b.as_str(), "iphlp"),
            ],
            &[],
        );
        let devices = m.device_names();
        for (id, key, n) in [(1, &c, 1), (2, &a, 2), (4, &b, 3)] {
            assert_eq!(
                m.series[&SeriesId(id)].entity_label,
                format!("Network adapter {n}")
            );
            assert_eq!(devices.adapter_number(key.as_str()), Some(n));
        }
        // A catalogue that lists the adapters in another order renumbers them on every list.
        let other = model_with(
            &[
                ("net.rx", b.as_str(), "iphlp"),
                ("net.rx", c.as_str(), "iphlp"),
                ("net.rx", a.as_str(), "iphlp"),
            ],
            &[],
        );
        m.apply(Event::Catalog(CatalogReply::Full {
            epoch: 2,
            series: other
                .series
                .values()
                .map(|info| perfy_wire::ui::CatalogEntry {
                    id: info.id,
                    desc: info.desc.clone(),
                })
                .collect(),
        }));
        let devices = m.device_names();
        for (id, key, n) in [(1, &b, 1), (2, &c, 2), (3, &a, 3)] {
            assert_eq!(
                m.series[&SeriesId(id)].entity_label,
                format!("Network adapter {n}")
            );
            assert_eq!(devices.adapter_number(key.as_str()), Some(n));
        }
    }

    /// DEC-119: from the moment the connection is lost, no live value is answered (the pages show a dash), while the
    /// 15-minute ring stays as dated history.
    #[test]
    fn a_lost_connection_hides_the_live_values_at_once() {
        let mut m = model_with(
            &[("cpu.busy", "cpu/pkg0", "pdh-cpu")],
            &[(100, &[Some(0.5)]), (101, &[Some(0.6)])],
        );
        m.set_now(Timestamp::from_micros(101_000_000));
        assert!(m.live_values_shown());
        assert_eq!(m.last_value(SeriesId(1)), Some(0.6));
        m.apply(Event::Disconnected {
            error: SourceError::new(crate::ui::source::ErrorKind::NotRunning, "os error 2"),
            retry_in: Duration::from_secs(1),
        });
        assert!(!m.live_values_shown());
        assert_eq!(m.last_value(SeriesId(1)), None);
        assert_eq!(m.recent_value(SeriesId(1)), None);
        assert!(!m.recently_valid(SeriesId(1)));
        assert_eq!(m.freshness(SeriesId(1)), None);
        assert_eq!(
            m.age(SeriesId(1), Timestamp::from_micros(101_000_000)),
            None
        );
        assert!(m.ring_stats(SeriesId(1)).is_some(), "the ring stays");
        // Reconnecting (the session reports Connecting first) keeps them hidden until the connection is made.
        m.apply(Event::Connecting);
        assert!(!m.live_values_shown());
    }

    #[test]
    fn the_age_follows_the_clock_not_the_latest_tick() {
        let m = model_with(
            &[("cpu.busy", "cpu/pkg0", "pdh-cpu")],
            &[(100, &[Some(0.5)]), (101, &[Some(0.6)])],
        );
        let at = |s: i64| Timestamp::from_micros(s * 1_000_000);
        assert_eq!(m.age(SeriesId(1), at(101)), Some(0));
        assert_eq!(m.age(SeriesId(1), at(111)), Some(10_000_000));
        // A clock behind the samples gives 0, not a negative age.
        assert_eq!(m.age(SeriesId(1), at(90)), Some(0));
        assert_eq!(m.age(SeriesId(9), at(111)), None);
    }

    /// Bug class BC-155: freshness measured against the newest data instead of the clock. Before UIR-07, a series
    /// stayed "fresh" for as long as no frame arrived, because its age was taken against the latest tick.
    #[test]
    fn a_series_goes_stale_when_the_clock_advances_without_frames() {
        let mut m = model_with(
            &[("cpu.busy", "cpu/pkg0", "pdh-cpu")],
            &[(100, &[Some(0.5)]), (101, &[Some(0.6)])],
        );
        let at = |s: i64| Timestamp::from_micros(s * 1_000_000);
        m.set_now(at(102));
        assert_eq!(m.freshness(SeriesId(1)), Some(Freshness::Fresh));
        m.set_now(at(111));
        assert_eq!(
            m.freshness(SeriesId(1)),
            Some(Freshness::Old { age_us: 10_000_000 })
        );
        assert_eq!(m.data_age(), Some(10_000_000));
    }

    /// LD-02 (BC-2300): a series of a slow source is judged by its own period from its first sample on: one SMART
    /// sample (read every 10 minutes) stays fresh for 25 minutes; a second's series with one sample keeps its
    /// former rule (no period yet).
    #[test]
    fn a_slow_series_is_old_only_after_its_own_period() {
        let disk = "disk/Test%20HDD/S0";
        let mut m = model_with(
            &[("disk.temp", disk, "ata"), ("disk.busy", disk, "pdh")],
            &[(100, &[Some(34.0), Some(0.1)])],
        );
        let at = |s: i64| Timestamp::from_micros(s * 1_000_000);
        assert_eq!(m.period_of(SeriesId(1)), Some(600_000_000));
        assert_eq!(m.period_of(SeriesId(2)), None);
        m.set_now(at(100 + 24 * 60));
        assert_eq!(m.freshness(SeriesId(1)), Some(Freshness::Fresh));
        assert!(m.recently_valid(SeriesId(1)));
        m.set_now(at(100 + 26 * 60));
        assert!(matches!(
            m.freshness(SeriesId(1)),
            Some(Freshness::Old { .. })
        ));
        assert!(!m.recently_valid(SeriesId(1)));
    }

    /// Bug class BC-2751 (item 309): an ESTIMATED value read "estimated: last reading carried through a busy bus",
    /// which no source does since item 309 (DEC-223: a held reading is not written again). The only writer of the
    /// flag is the CPU provider (a mean or maximum over the logical processors that had a reading); the text says
    /// that, and the providers that hold a received reading (the broker's helpers, the agent's GPU and cooler) do
    /// not flag it.
    #[test]
    fn the_estimated_text_says_what_the_flag_means_now() {
        assert_eq!(
            Freshness::Estimated { processors: true }.text(),
            ESTIMATED_TEXT
        );
        assert!(
            ESTIMATED_TEXT.contains("logical processors") && !ESTIMATED_TEXT.contains("bus"),
            "{ESTIMATED_TEXT}"
        );
        let flag = "SampleFlags::ESTIMATED";
        assert!(include_str!("../../../perfy-collect/src/providers/cpu.rs").contains(flag));
        for (name, source) in [
            (
                "broker_client",
                include_str!("../../../perfy-collector/src/broker_client.rs"),
            ),
            (
                "agent_gpu",
                include_str!("../../../perfy-collector/src/agent_gpu.rs"),
            ),
            (
                "agent_cooler",
                include_str!("../../../perfy-collector/src/agent_cooler.rs"),
            ),
        ] {
            assert!(!source.contains(flag), "{name}");
        }
    }

    /// Review of item 309 (minor 4): the CPU provider's ESTIMATED value says it comes from the logical processors
    /// that had a reading; another source's (none writes the flag now) says no more than the flag means. Both read
    /// the CPU provider's text before.
    #[test]
    fn an_estimated_value_of_another_source_has_the_general_text() {
        let mut m = model_with(
            &[
                ("cpu.busy", "cpu/pkg0", "pdh-cpu"),
                ("mem.dimm.temp", "chip/spd5118-51", "pawnio"),
            ],
            &[(100, &[Some(0.5), Some(40.0)])],
        );
        let estimated = |v: f64| perfy_model::frame::Sample {
            value: Some(v),
            flags: SampleFlags::ESTIMATED,
        };
        m.apply(Event::Frame(perfy_model::frame::GroupFrame {
            group: perfy_model::frame::GroupId(0),
            tick: Timestamp::from_micros(101_000_000),
            samples: vec![
                (SeriesId(1), estimated(0.5)),
                (SeriesId(2), estimated(40.0)),
            ],
        }));
        m.set_now(Timestamp::from_micros(101_000_000));
        let text = |id: u32| m.freshness(SeriesId(id)).map(Freshness::text);
        assert_eq!(text(1).as_deref(), Some(ESTIMATED_TEXT));
        assert_eq!(text(2).as_deref(), Some(ESTIMATED_PART_TEXT));
    }

    /// A model with one series (metric, entity key, source) sampled at the ticks `at`, in seconds.
    fn sampled_at(series: (&str, &str, &str), at: &[i64]) -> Model {
        let value = [Some(1.0)];
        let frames: Vec<(i64, &[Option<f64>])> = at.iter().map(|t| (*t, &value[..])).collect();
        model_with(&[series], &frames)
    }

    /// Bug class BC-3048 (item 309, DEC-223): a Super I/O series is written once per 2 s reading. One reading found a
    /// tick late (23) and the next on time (24) left a 1 s interval, which as the shortest interval seen made the
    /// series' period 1 s, so that its value read as old 2.5 s after a reading: across a fan step pending its
    /// confirmation (no sample at 30) it read "stale" at 32.3 s. The median of its latest intervals keeps 2 s: the
    /// value is current for 5 s and old after.
    #[test]
    fn a_late_reading_then_an_early_one_keep_a_2_s_period_across_a_pending_cycle() {
        let fan = ("board.fan.speed", "chip/nct6687d-r.fan1", "pawnio");
        let mut ticks: Vec<i64> = (0..=20).step_by(2).collect();
        ticks.extend([23, 24, 26, 28]);
        let mut m = sampled_at(fan, &ticks);
        assert_eq!(m.period_of(SeriesId(1)), Some(2_000_000));
        let at = |ms: i64| Timestamp::from_micros(ms * 1_000);
        m.set_now(at(32_300));
        assert_eq!(m.freshness(SeriesId(1)), Some(Freshness::Fresh));
        assert!(m.recently_valid(SeriesId(1)));
        m.set_now(at(33_100));
        assert_eq!(
            m.freshness(SeriesId(1)),
            Some(Freshness::Old { age_us: 5_100_000 })
        );
        assert!(!m.recently_valid(SeriesId(1)));
    }

    /// BC-3048: a series that slows down for good is old by its former period until most of its latest intervals are
    /// the new ones: a 1 s series sampled every 4 s from 20 on reads old 3 s after each of its first four slow
    /// samples, and from the fifth on is judged by 4 s (old after 10 s).
    #[test]
    fn a_series_that_slows_down_is_old_until_its_new_cadence_is_most_of_its_intervals() {
        let busy = ("cpu.busy", "cpu/pkg0", "pdh-cpu");
        let at = |s: i64| Timestamp::from_micros(s * 1_000_000);
        let mut ticks: Vec<i64> = (0..=20).collect();
        let old = |m: &Model| matches!(m.freshness(SeriesId(1)), Some(Freshness::Old { .. }));
        for slow in [24, 28, 32, 36] {
            let mut m = sampled_at(busy, &ticks);
            m.set_now(at(slow - 1));
            assert!(old(&m), "3 s after the sample before {slow}");
            ticks.push(slow);
        }
        let mut m = sampled_at(busy, &ticks);
        m.set_now(at(39));
        assert!(old(&m), "four slow intervals of nine");
        ticks.push(40);
        let mut m = sampled_at(busy, &ticks);
        assert_eq!(m.period_of(SeriesId(1)), Some(4_000_000));
        m.set_now(at(49));
        assert!(!old(&m), "9 s after a sample of a 4 s series");
        m.set_now(at(51));
        assert!(old(&m), "11 s after a sample of a 4 s series");
    }

    /// BC-3048: the period of a series' first intervals is their median, the shorter of two, and a series with one
    /// sample has none. BC-2901: a 1 s series with one 600 s interval (a drive unplugged and plugged in again) keeps
    /// 1 s; the longer of two made it a 600 s series whose last value read current for 25 minutes.
    #[test]
    fn the_period_of_few_intervals_is_their_lower_median() {
        let fan = ("board.fan.speed", "chip/nct6687d-r.fan1", "pawnio");
        let period = |ticks: &[i64]| sampled_at(fan, ticks).period_of(SeriesId(1));
        assert_eq!(period(&[10]), None);
        assert_eq!(period(&[10, 13]), Some(3_000_000));
        assert_eq!(period(&[10, 13, 14]), Some(1_000_000));
        assert_eq!(period(&[10, 13, 14, 16]), Some(2_000_000));
        let busy = ("disk.busy", "disk/USB%20DISK/S0", "pdh");
        let mut m = sampled_at(busy, &[10, 11, 611]);
        assert_eq!(m.period_of(SeriesId(1)), Some(1_000_000));
        m.set_now(Timestamp::from_micros(615_000_000));
        assert!(matches!(
            m.freshness(SeriesId(1)),
            Some(Freshness::Old { .. })
        ));
    }

    /// BC-3048: the period is taken from the newest `PERIOD_GAPS` intervals, also when more are held (the field is
    /// public): the interval noted last is in, the oldest ones are out.
    #[test]
    fn the_period_is_the_median_of_the_newest_intervals_only() {
        let mut live = Live {
            gaps: std::iter::repeat_n(5_000_000, 12).collect(),
            ..Default::default()
        };
        for _ in 0..5 {
            live.note_gap(1_000_000);
        }
        assert_eq!(live.gaps.len(), PERIOD_GAPS);
        assert_eq!(live.period_us, Some(1_000_000));
    }

    /// LD-03 (BC-2301): the rings start at the connection's oldest tick while they cover less than 15 minutes, and
    /// count as the whole 15 minutes once they do.
    #[test]
    fn the_rings_start_at_the_oldest_tick_until_they_cover_15_minutes() {
        let series = [("cpu.busy", "cpu/pkg0", "pdh-cpu")];
        let at = |s: i64| Timestamp::from_micros(s * 1_000_000);
        let m = model_with(&series, &[(100, &[Some(0.5)]), (700, &[Some(0.6)])]);
        assert_eq!(m.ring_start(), Some(at(100)));
        let m = model_with(&series, &[(100, &[Some(0.5)]), (999, &[Some(0.6)])]);
        assert_eq!(m.ring_start(), None, "14 min 59 s: a full ring");
        assert_eq!(Model::default().ring_start(), None);
    }

    #[test]
    fn the_reconnect_countdown_follows_the_clock() {
        let mut m = Model::default();
        let at = |s: i64| Timestamp::from_micros(s * 1_000_000);
        m.set_now(at(50));
        assert_eq!(m.retry_in(), None);
        m.apply(Event::Disconnected {
            error: SourceError::new(crate::ui::source::ErrorKind::NotRunning, "os error 2"),
            retry_in: Duration::from_secs(8),
        });
        assert_eq!(m.retry_in(), Some(Duration::from_secs(8)));
        m.set_now(at(53));
        assert_eq!(m.retry_in(), Some(Duration::from_secs(5)));
        m.set_now(at(70));
        assert_eq!(m.retry_in(), Some(Duration::ZERO));
    }

    #[test]
    fn the_live_label_names_the_first_dominant_resource_in_catalogue_order() {
        let series = [
            ("label.state", "sys", "analytics"),
            ("label.workload", "sys", "analytics"),
            ("label.confidence", "sys", "analytics"),
            ("label.role.cpu_all", "cpu/pkg0", "analytics"),
            ("label.role.mem", "mem", "analytics"),
        ];
        // LIMITED (2), GAME (2), two dominant roles: the first in catalogue order wins.
        let m = model_with(
            &series,
            &[(50, &[Some(2.0), Some(2.0), Some(0.8), Some(3.0), Some(3.0)])],
        );
        let label = m
            .current_label(Timestamp::from_micros(53_000_000))
            .expect("a label");
        assert_eq!(label.state, State::Limited);
        assert_eq!(label.workload, Some(Workload::Game));
        assert_eq!(label.confidence, Some(0.8));
        assert_eq!(label.reason, None);
        assert_eq!(label.age_us, 3_000_000);
        let (kind, entity) = label.dominant.expect("a dominant resource");
        assert_eq!((kind, entity.as_str()), (ResourceKind::CpuAll, "cpu/pkg0"));
        assert!(
            Model::default()
                .current_label(Timestamp::from_micros(0))
                .is_none()
        );
    }

    #[test]
    fn role_metrics_are_catalogue_rows() {
        for (metric, _) in ROLE_METRICS {
            assert!(
                perfy_model::metrics::rows(metric).next().is_some(),
                "{metric}"
            );
        }
    }

    #[test]
    fn ring_statistics_cover_the_valid_samples_only() {
        let m = model_with(
            &[("cpu.busy", "cpu/pkg0", "pdh-cpu")],
            &[
                (1, &[Some(0.2)]),
                (2, &[None]),
                (3, &[Some(0.6)]),
                (4, &[Some(0.4)]),
            ],
        );
        let s = m.ring_stats(SeriesId(1)).expect("statistics");
        assert_eq!((s.min, s.max, s.count), (0.2, 0.6, 3));
        assert!((s.mean - 0.4).abs() < 1e-12, "{}", s.mean);
        assert_eq!(RingStats::of([f64::NAN]), None);
    }

    /// UIR-34: the health answer is kept with its arrival time and cleared by a new connection, which may be
    /// another service.
    #[test]
    fn health_is_kept_until_the_next_connection() {
        let mut m = Model::default();
        m.set_now(Timestamp::from_secs(1_790_000_000));
        let reply = perfy_wire::health::HealthReply {
            pages: None,
            analytics: None,
            frame_timing: None,
            disk_full: true,
            store_error: false,
        };
        assert!(m.apply(Event::Health(Ok(reply))).is_none());
        assert_eq!(
            m.health,
            Some((Ok(reply), Some(Timestamp::from_secs(1_790_000_000))))
        );
        m.apply(Event::Connected {
            ack: HelloAck {
                proto_version: perfy_wire::ui::PROTO_VERSION,
                build_id: perfy_wire::ui::BuildId::new(perfy_wire::BUILD_ID).expect("valid"),
            },
            description: "test".to_owned(),
        });
        assert_eq!(m.health, None);
    }

    #[test]
    fn chip_entities_get_board_names() {
        assert_eq!(
            entity_label("chip/nct6687d-r.temp0", 0),
            "Board temp0 (CPU)"
        );
        assert_eq!(
            entity_label("chip/nct6687d-r.fan1", 0),
            "Board fan1 (PUMP_SYS1)"
        );
        assert_eq!(
            entity_label("chip/nct6687d-r.vin0", 0),
            "Board vin0 (+12 V)"
        );
        assert_eq!(
            entity_label("chip/nct6687d-r.vin4", 0),
            "Board vin4 (Vcore)",
            "the profile's names (BC-276)"
        );
        assert_eq!(entity_label("chip/nct6687d-r.temp9", 0), "Board temp9");
        assert_eq!(entity_label("chip/spd5118-51", 0), "DIMM 0x51");
        assert_eq!(entity_label("chip/kraken", 0), "Kraken");
    }
    fn hello() -> Connection {
        Connection::Connected {
            ack: perfy_wire::ui::HelloAck {
                proto_version: perfy_wire::ui::PROTO_VERSION,
                build_id: perfy_wire::ui::BuildId::new(perfy_wire::BUILD_ID).expect("a build id"),
            },
            description: "pipe".to_owned(),
        }
    }

    fn frame_at(tick: i64, v: f64) -> Event {
        Event::Frame(perfy_model::frame::GroupFrame {
            group: perfy_model::frame::GroupId(0),
            tick: Timestamp::from_micros(tick * 1_000_000),
            samples: vec![(
                SeriesId(1),
                perfy_model::frame::Sample {
                    value: Some(v),
                    flags: SampleFlags::NONE,
                },
            )],
        })
    }

    /// BUSY-BANNER: a time-out is not a lost connection. The state stays connected, the live values stay (they age),
    /// the countdown runs; the connection made again after the busy spell keeps the values and takes only the frames
    /// after the latest from the replay of the live ring; a lost connection ends the busy state and hides the values.
    #[test]
    fn a_busy_service_keeps_the_connection_and_the_values_and_the_reconnection_adds_only_new_frames()
     {
        let mut m = model_with(
            &[("cpu.busy", "cpu/pkg0", "pdh-cpu")],
            &[(100, &[Some(0.5)]), (101, &[Some(0.6)])],
        );
        m.connection = hello();
        m.set_now(Timestamp::from_micros(110_000_000));
        let ring = |m: &Model| m.live.get(&SeriesId(1)).map_or(0, |l| l.ring.len());
        assert_eq!(ring(&m), 2);
        m.apply(Event::Busy {
            error: SourceError::new(crate::ui::source::ErrorKind::Timeout, "no answer"),
            retry_in: Duration::from_secs(2),
        });
        assert!(m.busy.is_some());
        assert!(m.is_connected() && m.live_values_shown());
        assert_eq!(m.last_value(SeriesId(1)), Some(0.6));
        assert_eq!(m.busy_retry_in(), Some(Duration::from_secs(2)));
        m.set_now(Timestamp::from_micros(111_500_000));
        assert_eq!(m.busy_retry_in(), Some(Duration::from_millis(500)));
        m.apply(Event::Connecting);
        assert!(m.is_connected(), "not shown as reconnecting");
        let before = m.connected_at;
        m.apply(Event::Connected {
            ack: match hello() {
                Connection::Connected { ack, .. } => ack,
                _ => unreachable!(),
            },
            description: "pipe".to_owned(),
        });
        assert!(m.busy.is_none());
        assert_eq!(m.connected_at, before);
        assert_eq!(m.last_value(SeriesId(1)), Some(0.6));
        // The new subscription replays the live ring from its start.
        m.apply(frame_at(100, 0.5));
        m.apply(frame_at(101, 0.6));
        assert_eq!(ring(&m), 2, "the replay adds nothing twice");
        m.apply(frame_at(102, 0.7));
        assert_eq!(ring(&m), 3);
        assert_eq!(m.last_value(SeriesId(1)), Some(0.7));
        // Busy, then lost: the banner of a stopped service takes over.
        m.apply(Event::Busy {
            error: SourceError::new(crate::ui::source::ErrorKind::Timeout, "no answer"),
            retry_in: Duration::from_secs(1),
        });
        m.apply(Event::Disconnected {
            error: SourceError::new(crate::ui::source::ErrorKind::NotRunning, "os error 2"),
            retry_in: Duration::from_secs(1),
        });
        assert!(m.busy.is_none() && !m.live_values_shown());
    }

    /// Keep the pipe on a time-out: when the connection stayed open, `Recovered` ends the busy notice and the values,
    /// the connection and the live frames are as they were; no reconnection replay is needed.
    #[test]
    fn a_recovered_service_ends_the_busy_notice_on_the_same_connection() {
        let mut m = model_with(
            &[("cpu.busy", "cpu/pkg0", "pdh-cpu")],
            &[(100, &[Some(0.5)]), (101, &[Some(0.6)])],
        );
        m.connection = hello();
        m.set_now(Timestamp::from_micros(110_000_000));
        let connected_at = m.connected_at;
        m.apply(Event::Busy {
            error: SourceError::new(crate::ui::source::ErrorKind::Timeout, "no answer"),
            retry_in: Duration::from_secs(2),
        });
        m.apply(frame_at(102, 0.7));
        assert!(m.busy.is_some(), "frames do not end the busy notice");
        m.apply(Event::Recovered);
        assert!(m.busy.is_none());
        assert!(m.is_connected() && m.live_values_shown());
        assert_eq!(m.connected_at, connected_at);
        assert_eq!(m.last_value(SeriesId(1)), Some(0.7));
    }

    fn connect(m: &mut Model) {
        let Connection::Connected { ack, description } = hello() else {
            unreachable!()
        };
        m.apply(Event::Connected { ack, description });
    }

    fn at(s: i64) -> Timestamp {
        Timestamp::from_micros(s * 1_000_000)
    }

    /// BC-1210 (RECONNECT-STALE): a new connection replays the live ring from its oldest frame; while the newest
    /// frame is older than the connection, the values and ages read as without a sample, not as minutes old.
    #[test]
    fn the_replay_of_the_ring_after_a_connection_reads_as_waiting_not_as_old() {
        let mut m = model_with(&[("cpu.busy", "cpu/pkg0", "pdh-cpu")], &[]);
        m.set_now(at(1000));
        connect(&mut m);
        m.apply(frame_at(565, 0.5));
        assert!(m.waiting_for_data());
        assert_eq!(m.freshness(SeriesId(1)), None);
        assert_eq!(m.last_value(SeriesId(1)), None);
        assert_eq!(m.age(SeriesId(1), at(1000)), None);
        m.apply(frame_at(566, 0.6));
        assert!(m.waiting_for_data());
        // The replay reaches the connection's start: the values are current.
        m.apply(frame_at(999, 0.7));
        assert!(!m.waiting_for_data());
        assert_eq!(m.last_value(SeriesId(1)), Some(0.7));
        assert_eq!(m.freshness(SeriesId(1)), Some(Freshness::Fresh));
    }

    /// The wait ends with the start-up window: a stream that stayed behind is then reported with its real age.
    #[test]
    fn a_replay_that_stays_behind_reads_old_once_the_start_up_window_is_over() {
        let mut m = model_with(&[("cpu.busy", "cpu/pkg0", "pdh-cpu")], &[]);
        m.set_now(at(1000));
        connect(&mut m);
        m.apply(frame_at(565, 0.5));
        m.apply(frame_at(566, 0.5));
        m.set_now(at(1009));
        assert!(m.waiting_for_data());
        m.set_now(at(1011));
        assert!(!m.waiting_for_data());
        assert_eq!(m.age(SeriesId(1), at(1011)), Some(445_000_000));
    }

    /// A stall that begins after the data reached the connection is stale at once.
    #[test]
    fn a_stall_after_a_current_frame_is_not_a_wait() {
        let mut m = model_with(&[("cpu.busy", "cpu/pkg0", "pdh-cpu")], &[]);
        m.set_now(at(1000));
        connect(&mut m);
        m.apply(frame_at(999, 0.5));
        m.set_now(at(1005));
        assert!(!m.waiting_for_data());
        assert_eq!(m.age(SeriesId(1), at(1005)), Some(6_000_000));
    }

    /// Between the click on Reconnect and the connection, the previous connection's values do not age on screen;
    /// a lost connection or a new one ends the state.
    #[test]
    fn the_values_of_the_previous_connection_are_not_current_while_reconnecting() {
        let mut m = model_with(&[("cpu.busy", "cpu/pkg0", "pdh-cpu")], &[]);
        m.set_now(at(1000));
        connect(&mut m);
        m.apply(frame_at(999, 0.5));
        assert!(!m.waiting_for_data());
        m.set_now(at(1020));
        m.apply(Event::Connecting);
        assert!(m.waiting_for_data());
        assert_eq!(m.last_value(SeriesId(1)), None);
        assert_eq!(m.freshness(SeriesId(1)), None);
        connect(&mut m);
        assert!(!m.waiting_for_data(), "no frame yet: nothing to wait out");
        m.apply(Event::Connecting);
        m.apply(Event::Disconnected {
            error: SourceError::new(crate::ui::source::ErrorKind::NotRunning, "gone"),
            retry_in: Duration::from_secs(1),
        });
        assert!(!m.waiting_for_data(), "disconnected has its own wording");
    }

    /// The first connection (Connecting from the start) is not a reconnection.
    #[test]
    fn the_first_connecting_is_not_a_reconnection() {
        let mut m = Model::default();
        m.apply(Event::Connecting);
        assert!(!m.waiting_for_data());
    }

    /// TILE-CHART: a connection made again, with the replay of the ring, leaves a ring of the values received on it,
    /// each tick once and in order; neither a reconnection nor a replay puts a constant run into a sparkline.
    #[test]
    fn a_reconnection_and_its_replay_leave_a_ring_without_repeats() {
        let mut m = model_with(&[("cpu.busy", "cpu/pkg0", "pdh-cpu")], &[]);
        m.set_now(at(1000));
        connect(&mut m);
        for t in 900..=999 {
            m.apply(frame_at(t, (t % 7) as f64 / 10.0));
        }
        m.set_now(at(1010));
        m.apply(Event::Connecting);
        connect(&mut m);
        assert!(
            m.live.get(&SeriesId(1)).is_none_or(|l| l.ring.is_empty()),
            "the previous connection's ring is dropped"
        );
        // The service replays its ring from the oldest frame, then follows; a frame sent twice changes nothing.
        for t in (990..=1009).chain(1005..=1010) {
            m.apply(frame_at(t, (t % 7) as f64 / 10.0));
        }
        let ring = &m.live.get(&SeriesId(1)).expect("series").ring;
        let ticks: Vec<i64> = ring.iter().map(|(t, _)| *t).collect();
        assert!(ticks.windows(2).all(|w| w[0] < w[1]), "{ticks:?}");
        assert_eq!(ring.len(), 21, "990 to 1010, each once");
        let distinct: std::collections::BTreeSet<u64> =
            ring.iter().map(|(_, v)| v.to_bits()).collect();
        assert!(
            distinct.len() > 1,
            "the values are the ones sent, not a held one"
        );
    }

    /// TILE-DRIVE: the Storage tile keeps its drive until another drive's mean active time is at least 25 % higher, or
    /// the drive is gone, and starts again with a new connection.
    #[test]
    fn the_followed_drive_switches_only_for_a_clearly_busier_one_or_a_lost_one() {
        use perfy_model::identity::EntityKey;
        let alpha = EntityKey::disk("Drive Alpha", "0001").expect("disk");
        let bravo = EntityKey::disk("Drive Bravo", "0002").expect("disk");
        let mut m = model_with(
            &[
                ("disk.busy", alpha.as_str(), "pdh"),
                ("disk.busy", bravo.as_str(), "pdh"),
            ],
            &[],
        );
        let (a, b) = (SeriesId(1), SeriesId(2));
        let push = |m: &mut Model, tick: i64, va: f64, vb: f64| {
            m.apply(Event::Frame(perfy_model::frame::GroupFrame {
                group: perfy_model::frame::GroupId(0),
                tick: Timestamp::from_micros(tick * 1_000_000),
                samples: [(a, va), (b, vb)]
                    .into_iter()
                    .map(|(id, value)| {
                        (
                            id,
                            perfy_model::frame::Sample {
                                value: Some(value),
                                flags: SampleFlags::NONE,
                            },
                        )
                    })
                    .collect(),
            }));
        };
        // Alpha at 50 % for 100 s, Bravo idle: Alpha.
        for t in 1..=100 {
            push(&mut m, t, 0.5, 0.0);
        }
        assert_eq!(m.followed_disk(), Some(a));
        // Bravo at 100 %: its mean passes Alpha's (0.5) at once, but not 1.25 times it (0.625) before 167 s more.
        for t in 101..=260 {
            push(&mut m, t, 0.5, 1.0);
            assert_eq!(m.followed_disk(), Some(a), "tick {t}");
        }
        for t in 261..=280 {
            push(&mut m, t, 0.5, 1.0);
        }
        assert_eq!(
            m.followed_disk(),
            Some(b),
            "Bravo's mean is more than 25 % above"
        );
        // Bravo stays followed while Alpha is a little busier than it again.
        for t in 281..=300 {
            push(&mut m, t, 1.0, 0.9);
        }
        assert_eq!(m.followed_disk(), Some(b));
        // A drive that is gone is not followed: the other one is.
        m.series.remove(&b);
        push(&mut m, 301, 1.0, 0.9);
        assert_eq!(m.followed_disk(), Some(a));
        // A new connection starts again, from the best drive.
        m.apply(Event::Connected {
            ack: HelloAck {
                proto_version: perfy_wire::ui::PROTO_VERSION,
                build_id: perfy_wire::ui::BuildId::new(perfy_wire::BUILD_ID).expect("valid"),
            },
            description: "test".to_owned(),
        });
        assert_eq!(m.followed_disk(), None);
    }

    /// Two drives, each with its active time, read rate and write rate: Alpha (series 1 to 3), Bravo (4 to 6).
    fn two_drives() -> Model {
        use perfy_model::identity::EntityKey;
        let alpha = EntityKey::disk("Drive Alpha", "0001").expect("disk");
        let bravo = EntityKey::disk("Drive Bravo", "0002").expect("disk");
        let mut series = Vec::new();
        for d in [&alpha, &bravo] {
            for metric in ["disk.busy", "disk.read.bytes", "disk.write.bytes"] {
                series.push((metric, d.as_str(), "pdh"));
            }
        }
        model_with(&series, &[])
    }

    /// One frame at `tick` s with Alpha's and Bravo's (active time, read rate, write rate).
    fn drives_at(m: &mut Model, tick: i64, alpha: [f64; 3], bravo: [f64; 3]) {
        m.apply(Event::Frame(perfy_model::frame::GroupFrame {
            group: perfy_model::frame::GroupId(0),
            tick: Timestamp::from_micros(tick * 1_000_000),
            samples: alpha
                .into_iter()
                .chain(bravo)
                .enumerate()
                .map(|(i, value)| {
                    (
                        SeriesId(i as u32 + 1),
                        perfy_model::frame::Sample {
                            value: Some(value),
                            flags: SampleFlags::NONE,
                        },
                    )
                })
                .collect(),
        }));
    }

    /// An inventory that lists Alpha and Bravo with these classes (`None`: listed without a class).
    fn drive_classes(m: &mut Model, alpha: Option<&str>, bravo: Option<&str>) {
        let mut items = vec![
            ("disk.0.model", "Drive Alpha"),
            ("disk.1.model", "Drive Bravo"),
        ];
        if let Some(c) = alpha {
            items.push(("disk.0.class", c));
        }
        if let Some(c) = bravo {
            items.push(("disk.1.class", c));
        }
        m.apply(Event::Inventory(Some(perfy_wire::ui::InventorySnapshot {
            taken_at: Timestamp::from_micros(0),
            items: items
                .iter()
                .map(|(k, v)| perfy_wire::ui::InventoryItem {
                    key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                    value: (*v).to_owned(),
                })
                .collect(),
        })));
    }

    /// Alpha 100 % active at 1 MB/s (an NVMe drive with one request outstanding), Bravo 30 % at 300 MB/s.
    const ALPHA: [f64; 3] = [1.0, 1.0e6, 0.0];
    const BRAVO: [f64; 3] = [0.3, 2.0e8, 1.0e8];

    /// A drive's class in a test inventory: `None` without an inventory, `Some(None)` listed without a class.
    type ClassCase<'a> = Option<Option<&'a str>>;

    /// DEC-182 (NVME-TILE): among SSDs the Storage tile follows the drive with the highest mean throughput, not
    /// the one active the longest; hard disks and drives of unknown class (no inventory, an unknown or garbage
    /// code, no class) keep the mean active time, and a mix of both compares throughput.
    #[test]
    fn ssds_are_followed_by_throughput_and_other_drives_by_active_time() {
        let (a, b) = (SeriesId(1), SeriesId(4));
        let cases: [(ClassCase, ClassCase, SeriesId); 8] = [
            (None, None, a),
            (Some(Some("nvme")), Some(Some("nvme")), b),
            (Some(Some("ssd")), Some(Some("ssd")), b),
            (Some(Some("hdd")), Some(Some("hdd")), a),
            (Some(Some("unknown")), Some(Some("unknown")), a),
            (Some(Some("NVMe drive")), Some(Some("\u{fffd}")), a),
            (Some(None), Some(None), a),
            (Some(Some("hdd")), Some(Some("nvme")), b),
        ];
        for (alpha, bravo, expected) in cases {
            let mut m = two_drives();
            if let (Some(alpha), Some(bravo)) = (alpha, bravo) {
                drive_classes(&mut m, alpha, bravo);
            }
            for t in 1..=60 {
                drives_at(&mut m, t, ALPHA, BRAVO);
            }
            assert_eq!(m.followed_disk(), Some(expected), "{alpha:?} {bravo:?}");
        }
    }

    /// DEC-182: an inventory that arrives after the frames chooses again at once, without the switch margin (the
    /// means were in another unit).
    #[test]
    fn an_inventory_of_ssds_chooses_the_followed_drive_again() {
        let mut m = two_drives();
        for t in 1..=60 {
            drives_at(&mut m, t, ALPHA, BRAVO);
        }
        assert_eq!(m.followed_disk(), Some(SeriesId(1)), "by active time");
        drive_classes(&mut m, Some("nvme"), Some("nvme"));
        assert_eq!(m.followed_disk(), Some(SeriesId(4)), "by throughput");
    }

    /// DEC-182, TILE-DRIVE: among SSDs the followed drive changes only for a mean throughput at least 25 % higher.
    #[test]
    fn the_followed_ssd_switches_only_for_a_clearly_higher_throughput() {
        let (a, b) = (SeriesId(1), SeriesId(4));
        let mut m = two_drives();
        drive_classes(&mut m, Some("nvme"), Some("ssd"));
        // Alpha at 100 MB/s, Bravo idle but 100 % active: Alpha.
        for t in 1..=100 {
            drives_at(&mut m, t, [0.2, 1.0e8, 0.0], [1.0, 0.0, 0.0]);
        }
        assert_eq!(m.followed_disk(), Some(a));
        // Bravo at 200 MB/s: its mean passes Alpha's (100 MB/s) after 100 s, 1.25 times it after 167 s.
        for t in 101..=260 {
            drives_at(&mut m, t, [0.2, 1.0e8, 0.0], [1.0, 2.0e8, 0.0]);
            assert_eq!(m.followed_disk(), Some(a), "tick {t}");
        }
        for t in 261..=280 {
            drives_at(&mut m, t, [0.2, 1.0e8, 0.0], [1.0, 2.0e8, 0.0]);
        }
        assert_eq!(m.followed_disk(), Some(b));
    }

    /// Section 15: absurd rates (NaN, infinities, negatives, huge numbers) rank a drive without a panic; a drive
    /// without any valid rate ranks last, a negative rate below an idle drive.
    #[test]
    fn absurd_drive_rates_rank_without_a_panic() {
        let (a, b) = (SeriesId(1), SeriesId(4));
        let cases: [([f64; 3], SeriesId); 6] = [
            ([0.3, f64::NAN, f64::NAN], a),
            ([0.3, f64::NEG_INFINITY, f64::NEG_INFINITY], a),
            ([0.3, -1.0e9, 0.0], a),
            ([0.3, f64::INFINITY, 1.0], b),
            ([0.3, 1.0e308, 1.0e308], b),
            ([0.3, f64::MAX, f64::NEG_INFINITY], b),
        ];
        for (bravo, expected) in cases {
            let mut m = two_drives();
            drive_classes(&mut m, Some("nvme"), Some("nvme"));
            for t in 1..=30 {
                drives_at(&mut m, t, [1.0, 0.0, 0.0], bravo);
            }
            assert_eq!(m.followed_disk(), Some(expected), "{bravo:?}");
        }
    }

    /// An inventory of `items`.
    fn inventory_of(items: &[(&str, &str)]) -> Event {
        Event::Inventory(Some(perfy_wire::ui::InventorySnapshot {
            taken_at: at(0),
            items: items
                .iter()
                .map(|(k, v)| perfy_wire::ui::InventoryItem {
                    key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                    value: (*v).to_owned(),
                })
                .collect(),
        }))
    }

    /// BC-2976: the CPU facts and the device names the model keeps (P-F06) are those of the inventory and the
    /// catalogue as they are now, whether an event changed them or the fields were written directly.
    #[test]
    fn the_kept_cpu_facts_and_device_names_follow_the_inventory_and_the_catalogue() {
        use crate::ui::cpu_view::Vendor;
        let mut m = model_with(&[("cpu.busy", "cpu/pkg0", "pdh-cpu")], &[]);
        assert_eq!(m.cpu_facts().vendor(), Vendor::Unknown);
        assert!(m.device_names().is_empty());
        m.apply(inventory_of(&[
            ("cpu.vendor", "AuthenticAMD"),
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
        ]));
        assert_eq!(m.cpu_facts().vendor(), Vendor::Amd);
        assert!(!m.device_names().is_empty());
        // Another inventory.
        m.apply(inventory_of(&[("cpu.vendor", "GenuineIntel")]));
        assert_eq!(m.cpu_facts().vendor(), Vendor::Intel);
        assert!(m.device_names().is_empty());
        // A field written directly, as some tests do.
        *m.inventory = None;
        assert_eq!(m.cpu_facts().vendor(), Vendor::Unknown);
        // A second processor in the catalogue: the facts count its package.
        let one = m.cpu_facts();
        let two = model_with(
            &[
                ("cpu.busy", "cpu/pkg0", "pdh-cpu"),
                ("cpu.busy", "cpu/pkg1", "pdh-cpu"),
            ],
            &[],
        );
        *m.series = (*two.series).clone();
        assert_ne!(m.cpu_facts(), one, "the packages of the new catalogue");
        assert_eq!(m.cpu_facts(), two.cpu_facts());
    }

    /// BC-2976: the kept assessment of the hardware support is the one of the model as it is now, after a change of
    /// each of its inputs: the status, the inventory, the catalogue, and the adapters with a current reading.
    #[test]
    fn the_kept_support_assessment_follows_each_of_its_inputs() {
        use crate::ui::support::{Input, assess, connected_nets};
        let net = perfy_model::identity::EntityKey::net("00000000-0000-0000-0000-000000000001")
            .expect("net");
        let series = [
            ("cpu.busy", "cpu/pkg0", "pdh-cpu"),
            ("net.rx", net.as_str(), "iphlp"),
        ];
        let mut m = model_with(&series, &[]);
        m.set_now(at(1000));
        connect(&mut m);
        let fresh = |m: &Model| assess(&Input::from_model(m));
        assert_eq!(*m.support(), fresh(&m), "no status yet");
        let status = |source: &str, status: perfy_model::status::SourceStatus| {
            Event::Status(perfy_wire::ui::StatusReply {
                state: perfy_wire::ui::ServiceState::Running,
                config_error: false,
                no_agent_in_session: false,
                sources: vec![perfy_wire::ui::SourceEntry {
                    source: perfy_model::identity::SourceName::new(source).expect("source"),
                    status,
                }],
            })
        };
        let before = m.support();
        m.apply(status("pdh-cpu", perfy_model::status::SourceStatus::Ok));
        let with_status = m.support();
        assert_eq!(*with_status, fresh(&m), "a status");
        assert_ne!(*with_status, *before, "the status changes the assessment");
        m.apply(inventory_of(&[("cpu.vendor", "AuthenticAMD")]));
        assert_eq!(*m.support(), fresh(&m), "an inventory");
        assert_ne!(
            *m.support(),
            *with_status,
            "the inventory changes the assessment"
        );
        m.apply(status(
            "pdh-cpu",
            perfy_model::status::SourceStatus::Unavailable {
                reason: perfy_model::status::ReasonCode::NotPresent,
                detail: String::new(),
            },
        ));
        assert_eq!(*m.support(), fresh(&m), "another status");
        m.apply(inventory_of(&[("cpu.vendor", "GenuineIntel")]));
        assert_eq!(*m.support(), fresh(&m), "another inventory");
        // The adapter gets a reading, then none for a minute: the set of connected adapters changes twice.
        assert_eq!(connected_nets(&m), None);
        m.apply(frame_of(1000, &[2]));
        assert_eq!(connected_nets(&m).map(|n| n.len()), Some(1));
        assert_eq!(*m.support(), fresh(&m), "a connected adapter");
        m.set_now(at(1060));
        assert_eq!(connected_nets(&m).map(|n| n.len()), Some(0));
        assert_eq!(*m.support(), fresh(&m), "no connected adapter");
        // Review of item 623: a Degraded source gives a value, then none for a minute.
        m.apply(status(
            "pdh-cpu",
            perfy_model::status::SourceStatus::Degraded {
                reason: perfy_model::status::ReasonCode::Transient,
                detail: String::new(),
            },
        ));
        m.apply(frame_of(1060, &[1]));
        let given = m.support();
        assert_eq!(*given, fresh(&m), "a value of a Degraded source");
        m.set_now(at(1120));
        assert_eq!(*m.support(), fresh(&m), "no value of a Degraded source");
        assert_ne!(*m.support(), *given, "its value changes the assessment");
        // Another catalogue.
        let other = model_with(&[("cpu.busy", "cpu/pkg0", "pdh-cpu")], &[]);
        *m.series = (*other.series).clone();
        assert_eq!(*m.support(), fresh(&m), "a catalogue");
    }

    /// The refresh sends the status and the inventory every 5 s: an answer equal to the one before leaves the parts
    /// and their revisions, so that what is kept from them is not computed again (P-F06).
    #[test]
    fn an_equal_inventory_or_status_keeps_the_revisions() {
        let gpu = perfy_model::identity::EntityKey::gpu(
            r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0",
        )
        .expect("gpu");
        let mut m = model_with(&[("gpu.temp", gpu.as_str(), "adlx")], &[]);
        let items = [
            ("cpu.vendor", "AuthenticAMD"),
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
        ];
        let status = || {
            Event::Status(perfy_wire::ui::StatusReply {
                state: perfy_wire::ui::ServiceState::Running,
                config_error: false,
                no_agent_in_session: false,
                sources: Vec::new(),
            })
        };
        m.apply(inventory_of(&items));
        m.apply(status());
        assert_eq!(m.series[&SeriesId(1)].entity_label, "AMD Radeon RX 9070");
        let revisions = |m: &Model| {
            (
                m.series.revision(),
                m.inventory.revision(),
                m.status.revision(),
            )
        };
        let before = revisions(&m);
        m.apply(inventory_of(&items));
        m.apply(status());
        assert_eq!(revisions(&m), before, "the same answers again");
        // A changed answer takes new revisions, and the labels follow.
        m.apply(inventory_of(&[
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070 XT"),
        ]));
        let after = revisions(&m);
        assert_ne!(after.0, before.0, "the catalogue's labels changed");
        assert_ne!(after.1, before.1, "the inventory changed");
        assert_eq!(after.2, before.2, "the status did not");
        assert_eq!(m.series[&SeriesId(1)].entity_label, "AMD Radeon RX 9070 XT");
    }
}
