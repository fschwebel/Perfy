//! GPU providers (docs/design/sensors.md sections 5.1-5.3).
//!
//! - [`factory`]: PDH `GPU Engine` and `GPU Adapter Memory` (source `pdh`): utilisation per engine class and
//!   dedicated and shared memory in use, per physical GPU; and from `GPU Process Memory` the two processes with
//!   the most GPU memory resident (local + non-local) on each GPU, as PID, local and non-local bytes
//!   (`gpu.proc.{first,second}.*`, ai-inference.md §3, AI.1). `Local Usage` is read rather than `Dedicated
//!   Usage`, which counts more than is resident (here the desktop window manager: 2.35 GB dedicated, 1.16 GB
//!   local, with 1.34 GB in use on the whole adapter). The PIDs are joined with the process rows of the
//!   same second by the classifier's mapper; no image name or other process text is read here.
//! - [`temperature_factory`]: D3DKMT `ADAPTERPERFDATA` temperature (source `d3dkmt`), the native fallback until
//!   the agent's ADLX data exists (M4a).
//!
//! Identity: GPUs come from the D3DKMT inventory, filtered to hardware render adapters (no Microsoft Basic Render
//! Driver, no indirect-display virtual monitors, which alias a real GPU's data), and are keyed
//! `gpu/<PnP instance id>`. A compute-only (MCDM) adapter such as an NPU is never a GPU, whatever RenderSupported
//! says, except a PCI display controller that sets RenderSupported (a GPU in MCDM mode, [`place`]); its LUID is
//! ignored like the filtered ones (NPU-EXCLUDE). The LUID is only a per-boot join key with the PDH instance names: it is remapped when
//! an unknown LUID appears (driver restart, TDR) or a D3DKMT query fails, at most once every
//! [`REINVENTORY_TICKS`] ticks.
//!
//! Engine classes: PDH engine type names differ per vendor (AMD: `3D`, `High Priority 3D`, `Compute 0`, `Copy`,
//! `Video Codec 0`, `Video Decode 1`, `Video JPEG 0`, `Security 1`, `Timer 0`, ...). Utilisation is summed over
//! processes per engine and clamped to 1, each class is its busiest engine, and `gpu.util` is the busiest engine
//! of the adapter (Task Manager rule). Video decode and encode share one class, `video_codec`, because AMD's VCN
//! engines (`Video Codec N`) do both.
//!
//! Classes described: only those with at least one engine on the adapter, from the `GPU Engine` instance names
//! at construction and after `DeviceChange` (a class without an engine used to read 0 forever). An adapter
//! without any engine instance then (no process uses it) gets every class.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::gpu_engine::{EngineReader, Read};
use super::gpu_settle::{Gate, SLOW_INVENTORY, SLOW_READ, Settle};
use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::status::ReasonCode;
use perfy_model::units::{Resolution, Unit, deci_celsius_to_celsius};
use perfy_win::{d3dkmt, pci, pdh};
use std::collections::HashMap;
use std::time::Instant;

/// Source name of the PDH provider.
pub const SOURCE_PDH: &str = "pdh";
/// Source name of the D3DKMT temperature provider.
pub const SOURCE_D3DKMT: &str = "d3dkmt";

/// Fewest ticks between two re-enumerations of the adapters.
pub const REINVENTORY_TICKS: u32 = 30;

/// Utilisation resolution: 0.1 % (storage.md section 9).
const RATIO_LSB: f64 = 0.001;
/// Memory resolution: 1 MiB (storage.md section 9).
const MIB: f64 = 1_048_576.0;
/// Temperature resolution: 0.1 °C (the D3DKMT LSB).
const TEMP_LSB: f64 = 0.1;
/// Tolerance before a utilisation outside 0-1 is flagged CLAMPED (PDH reads up to 101.5 %).
const CLAMP_TOLERANCE: f64 = 0.02;

const DEDICATED_PATH: &str = "\\GPU Adapter Memory(*)\\Dedicated Usage";
const SHARED_PATH: &str = "\\GPU Adapter Memory(*)\\Shared Usage";
/// A raw counter, valid after one collection: used only to list the engine instances.
const ENGINE_LIST_PATH: &str = "\\GPU Engine(*)\\Running Time";
const PROCESS_LOCAL_PATH: &str = "\\GPU Process Memory(*)\\Local Usage";
const PROCESS_NON_LOCAL_PATH: &str = "\\GPU Process Memory(*)\\Non Local Usage";
/// The dedicated memory of every process, the figure comparable to the adapter's `Dedicated Usage` (item 434).
const PROCESS_DEDICATED_PATH: &str = "\\GPU Process Memory(*)\\Dedicated Usage";
/// Longest `GPU Process Memory` instance name accepted, in UTF-8 bytes (`pid_<pid>_luid_0x<8>_0x<8>_phys_<n>` is
/// at most about 60).
pub const MAX_PROCESS_MEMORY_NAME_BYTES: usize = 128;
/// Most (adapter, process) pairs kept from one collection (about 40 are seen here); the rest are ignored.
pub const MAX_PROCESS_MEMORY_ITEMS: usize = 8192;

/// A class of GPU engines, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EngineClass {
    ThreeD,
    Compute,
    Copy,
    VideoCodec,
    Other,
}

impl EngineClass {
    pub const ALL: [EngineClass; 5] = [
        EngineClass::ThreeD,
        EngineClass::Compute,
        EngineClass::Copy,
        EngineClass::VideoCodec,
        EngineClass::Other,
    ];

    pub const fn metric(self) -> &'static str {
        match self {
            EngineClass::ThreeD => "gpu.util.3d",
            EngineClass::Compute => "gpu.util.compute",
            EngineClass::Copy => "gpu.util.copy",
            EngineClass::VideoCodec => "gpu.util.video_codec",
            EngineClass::Other => "gpu.util.other",
        }
    }

    const fn position(self) -> usize {
        match self {
            EngineClass::ThreeD => 0,
            EngineClass::Compute => 1,
            EngineClass::Copy => 2,
            EngineClass::VideoCodec => 3,
            EngineClass::Other => 4,
        }
    }

    /// Classifies a PDH engine type name (the text after `_engtype_`), ignoring case, spaces, underscores and
    /// instance digits: `High Priority 3D` and `Graphics_1` are 3D, `Compute 0` and `Cuda` are compute,
    /// `Video Decode 1`, `VideoEncode` and `Video Codec 0` are video.
    pub fn classify(engtype: &str) -> EngineClass {
        let n: String = engtype
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let n = n.trim_end_matches(|c: char| c.is_ascii_digit());
        let n = n.strip_prefix("highpriority").unwrap_or(n);
        if n == "3d" || n == "graphics" {
            EngineClass::ThreeD
        } else if n.starts_with("compute") || n == "cuda" {
            EngineClass::Compute
        } else if n.starts_with("copy") {
            EngineClass::Copy
        } else if n.starts_with("video")
            && (n.contains("decode") || n.contains("encode") || n.contains("codec"))
        {
            EngineClass::VideoCodec
        } else {
            EngineClass::Other
        }
    }
}

/// A parsed `GPU Engine` instance name:
/// `pid_<pid>_luid_0x<High:08X>_0x<Low:08X>_phys_<idx>_eng_<ordinal>_engtype_<name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInstance {
    pub pid: u32,
    pub luid: u64,
    pub phys: u32,
    pub engine: u32,
    /// Everything after `_engtype_` (may contain spaces and digits).
    pub engtype: String,
}

fn parse_hex_u32(s: &str) -> Option<u32> {
    let digits = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    if digits.is_empty() || digits.len() > 8 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

fn parse_dec_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `0x<High>_0x<Low>` as one 64-bit LUID (`High << 32 | Low`, as `Adapter::luid_u64`).
pub fn parse_luid(s: &str) -> Option<u64> {
    let (high, low) = s.split_once('_')?;
    Some((u64::from(parse_hex_u32(high)?) << 32) | u64::from(parse_hex_u32(low)?))
}

/// [`EngineInstance`] borrowing its engine type from the name (no allocation; the per-process path parses
/// every instance every second).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineName<'a> {
    pub pid: u32,
    pub luid: u64,
    pub phys: u32,
    pub engine: u32,
    pub engtype: &'a str,
}

pub fn parse_engine_name(name: &str) -> Option<EngineName<'_>> {
    let rest = name.strip_prefix("pid_")?;
    let (pid, rest) = rest.split_once("_luid_")?;
    let (luid, rest) = rest.split_once("_phys_")?;
    let (phys, rest) = rest.split_once("_eng_")?;
    let (engine, engtype) = rest.split_once("_engtype_")?;
    Some(EngineName {
        pid: parse_dec_u32(pid)?,
        luid: parse_luid(luid)?,
        phys: parse_dec_u32(phys)?,
        engine: parse_dec_u32(engine)?,
        engtype,
    })
}

pub fn parse_engine_instance(name: &str) -> Option<EngineInstance> {
    parse_engine_name(name).map(|n| EngineInstance {
        pid: n.pid,
        luid: n.luid,
        phys: n.phys,
        engine: n.engine,
        engtype: n.engtype.to_owned(),
    })
}

/// A `GPU Adapter Memory` instance name, `luid_0x<High>_0x<Low>_phys_<idx>`, as (LUID, physical index).
pub fn parse_adapter_instance(name: &str) -> Option<(u64, u32)> {
    let rest = name.strip_prefix("luid_")?;
    let (luid, phys) = rest.split_once("_phys_")?;
    Some((parse_luid(luid)?, parse_dec_u32(phys)?))
}

/// Engine classes present per adapter LUID (physical adapter 0), in [`EngineClass::ALL`] order, from `GPU
/// Engine` instance names (process and status do not matter).
pub fn classes_present<'a>(names: impl IntoIterator<Item = &'a str>) -> HashMap<u64, [bool; 5]> {
    let mut out: HashMap<u64, [bool; 5]> = HashMap::new();
    for name in names {
        let Some(inst) = parse_engine_instance(name) else {
            continue;
        };
        if inst.phys != 0 {
            continue;
        }
        let present = out.entry(inst.luid).or_default();
        if let Some(p) = present.get_mut(EngineClass::classify(&inst.engtype).position()) {
            *p = true;
        }
    }
    out
}

/// Engine classes per adapter from a one-off query on a raw counter (valid after one collection); `None` when
/// PDH fails, in which case every class is described.
fn discover_classes() -> Option<HashMap<u64, [bool; 5]>> {
    let mut q = pdh::Query::open().ok()?;
    let c = q.add_english(ENGINE_LIST_PATH).ok()?;
    q.collect().ok()?;
    let items = q.read_raw_array(c).ok()?;
    Some(classes_present(items.iter().map(|i| i.instance.as_str())))
}

/// Utilisation of one adapter in one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AdapterUtil {
    /// At least one valid engine item: the busiest engine and the busiest engine per class (ratios, unclamped
    /// sums over processes).
    ///
    /// `units` is, per class, the number of engines' time that the class's busiest engine may legitimately add up
    /// to (item 433, BC-3242): the processes that contributed to it, or 1 when one of them alone reads above one
    /// engine's maximum. 0 for a class without an engine.
    Value {
        busiest: f64,
        classes: [f64; 5],
        units: [u32; 5],
    },
    /// Items were present but none had a valid status (first collection, or instances churning).
    Invalid,
}

/// The most one process's reading of one engine of `class` may be: the metric's plausible maximum of one engine's
/// time, and for the video codec class [`VIDEO_CODEC_UNITS_MAX`] units' time above 1 (BC-3144). `None` without a
/// range.
fn engine_ceiling(class: EngineClass) -> Option<f64> {
    let r = perfy_model::metrics::plausible_range("gpu.util")?;
    Some(if class == EngineClass::VideoCodec {
        VIDEO_CODEC_UNITS_MAX + (r.max - 1.0)
    } else {
        r.max
    })
}

/// Sums engine items over processes per (LUID, engine ordinal) on physical adapter 0, skipping items with a
/// non-valid status (BC-03) and unparsable names, and reduces them per adapter. Adapters without any item are
/// absent: no process uses them, so they are idle.
pub fn aggregate_engines(items: &pdh::Samples) -> HashMap<u64, AdapterUtil> {
    struct Engine {
        class: EngineClass,
        sum: f64,
        /// The process instances that contributed to the sum.
        contributors: u32,
        /// The highest single contribution.
        largest: f64,
    }
    let mut engines: HashMap<(u64, u32), Engine> = HashMap::new();
    let mut seen: HashMap<u64, bool> = HashMap::new();
    for item in items {
        let Some(inst) = parse_engine_instance(item.instance) else {
            continue;
        };
        if inst.phys != 0 {
            continue;
        }
        let valid = item.is_valid() && item.value.is_finite();
        let any_valid = seen.entry(inst.luid).or_insert(false);
        if !valid {
            continue;
        }
        *any_valid = true;
        let e = engines.entry((inst.luid, inst.engine)).or_insert(Engine {
            class: EngineClass::classify(&inst.engtype),
            sum: 0.0,
            contributors: 0,
            largest: f64::NEG_INFINITY,
        });
        let v = item.value / 100.0;
        e.sum += v;
        e.contributors = e.contributors.saturating_add(1);
        e.largest = e.largest.max(v);
    }
    let mut out: HashMap<u64, AdapterUtil> = seen
        .iter()
        .map(|(&luid, &valid)| {
            let util = if valid {
                AdapterUtil::Value {
                    busiest: 0.0,
                    classes: [0.0; 5],
                    units: [0; 5],
                }
            } else {
                AdapterUtil::Invalid
            };
            (luid, util)
        })
        .collect();
    for ((luid, _), e) in &engines {
        if let Some(AdapterUtil::Value {
            busiest,
            classes,
            units,
        }) = out.get_mut(luid)
        {
            *busiest = busiest.max(e.sum);
            // Processes running on one engine at once (concurrent contexts) add up above 1: that is a saturated
            // engine, up to one engine's time per contributor; one process alone above one engine's maximum is not.
            let alone_too_high = engine_ceiling(e.class).is_none_or(|m| e.largest > m);
            let engine_units = if alone_too_high { 1 } else { e.contributors };
            let at = e.class.position();
            if let (Some(c), Some(u)) = (classes.get_mut(at), units.get_mut(at)) {
                // On a tie the smaller unit count keeps the stricter judgement, whatever the map's order.
                if e.sum > *c || *u == 0 || (e.sum == *c && engine_units < *u) {
                    *c = c.max(e.sum);
                    *u = engine_units;
                }
            }
        }
    }
    out
}

/// Clamps a utilisation inside the metric's plausible range to 0-1, flagged CLAMPED when it was outside by more
/// than the tolerance (PDH reads up to 101.5 %); a value outside the plausible range is returned as read, for the
/// runtime's plausibility check (DEC-125: kept, flagged IMPLAUSIBLE; R27-F02).
pub fn clamp_ratio(v: f64) -> (f64, SampleFlags) {
    if !perfy_model::metrics::plausible_range("gpu.util").is_some_and(|r| r.contains(v)) {
        (v, SampleFlags::NONE)
    } else if v > 1.0 + CLAMP_TOLERANCE || v < -CLAMP_TOLERANCE {
        (v.clamp(0.0, 1.0), SampleFlags::CLAMPED)
    } else {
        (v.clamp(0.0, 1.0), SampleFlags::NONE)
    }
}

/// BC-3144: the most hardware units whose busy time one PDH `GPU Engine` node of the video codec class is taken to add
/// up. PDH gives a node's running time over the second, so a node whose work runs on several units at once reads
/// more than 100 %: the video codec node of an AMD card with two media units read 195.5 to 196.6 % for one process
/// under a saturated HEVC encode (item 404's measurement, 2026-11-22), and the series was flagged IMPLAUSIBLE in
/// exactly the seconds the encoder was saturated. Windows gives no count of the units behind a node (the node
/// metadata of D3DKMT names its engine type only), so the reading is not divided by such a count: a reading up to
/// this many units' time is a saturated engine, clamped to 1 and flagged CLAMPED, and one above it stays implausible.
/// The other classes keep the range of one engine's time.
pub const VIDEO_CODEC_UNITS_MAX: f64 = 4.0;

/// [`clamp_ratio`] for a reading of engine class `class` (the adapter's busiest engine: the class of that engine),
/// summed over `units` contributing processes (item 433, BC-3242; 0 counts as 1). A sum is plausible up to `units`
/// times one engine's time ([`engine_ceiling`]: `gpu.util`'s range, and for the video codec class
/// [`VIDEO_CODEC_UNITS_MAX`] engines' time, BC-3144). Processes that run on one engine at once add up above 1, and
/// that is a saturated engine, clamped to 1 and flagged CLAMPED as Task Manager caps an engine at 100 %. A sum above
/// the bound, a NaN, an infinity and a negative value are returned as read, for the runtime's plausibility check
/// (DEC-125).
pub fn clamp_engine_ratio(class: EngineClass, v: f64, units: u32) -> (f64, SampleFlags) {
    let plausible = match (
        perfy_model::metrics::plausible_range("gpu.util"),
        engine_ceiling(class),
    ) {
        (Some(r), Some(one)) => v.is_finite() && r.min <= v && v <= one * f64::from(units.max(1)),
        _ => false,
    };
    if !plausible {
        (v, SampleFlags::NONE)
    } else if v > 1.0 + CLAMP_TOLERANCE || v < -CLAMP_TOLERANCE {
        (v.clamp(0.0, 1.0), SampleFlags::CLAMPED)
    } else {
        (v.clamp(0.0, 1.0), SampleFlags::NONE)
    }
}

/// BC-3144: the class of an adapter's busiest engine, from its busiest engine per class (`classes`, in
/// [`EngineClass::ALL`] order): the first class whose busiest engine reads `busiest`; 3D when none does (no engine).
fn busiest_class(busiest: f64, classes: &[f64; 5]) -> EngineClass {
    EngineClass::ALL
        .iter()
        .zip(classes.iter())
        .find(|(_, c)| **c >= busiest)
        .map_or(EngineClass::ThreeD, |(k, _)| *k)
}

/// The adapter's busiest engine (`gpu.util`), judged as an engine of its class for the processes that contributed to
/// it (BC-3144, BC-3242).
pub fn judge_busiest(busiest: f64, classes: &[f64; 5], units: &[u32; 5]) -> (f64, SampleFlags) {
    let class = busiest_class(busiest, classes);
    let n = units.get(class.position()).copied().unwrap_or(1);
    clamp_engine_ratio(class, busiest, n)
}

/// A `GPU Process Memory` instance name, `pid_<pid>_luid_0x<High>_0x<Low>_phys_<idx>`, as (PID, LUID, physical
/// index).
pub fn parse_process_memory_instance(name: &str) -> Option<(u32, u64, u32)> {
    let rest = name.strip_prefix("pid_")?;
    let (pid, rest) = rest.split_once("_luid_")?;
    let (luid, phys) = rest.split_once("_phys_")?;
    Some((parse_dec_u32(pid)?, parse_luid(luid)?, parse_dec_u32(phys)?))
}

/// GPU memory of one process on one adapter, bytes: resident in the adapter's local memory (VRAM on a discrete
/// GPU) and in system memory reached through the GPU (non-local).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProcessMemory {
    pub pid: u32,
    pub local: f64,
    pub non_local: f64,
}

impl ProcessMemory {
    fn total(&self) -> f64 {
        self.local + self.non_local
    }
}

/// Per adapter LUID (physical adapter 0), the processes holding GPU memory there, most memory (local +
/// non-local) first, ties by the lower PID, at most `keep` of them, from the `GPU Process Memory` arrays. Items
/// with a non-valid status, a value that is negative or not finite, a name that is too long or outside the
/// grammar, PID 0 or another physical adapter are skipped; a process with no memory is left out. At most
/// [`MAX_PROCESS_MEMORY_ITEMS`] pairs are considered.
pub fn top_process_memory(
    local: &pdh::Samples,
    non_local: &pdh::Samples,
    keep: usize,
) -> HashMap<u64, Vec<ProcessMemory>> {
    let mut pairs: HashMap<(u64, u32), ProcessMemory> = HashMap::new();
    for (items, is_local) in [(local, true), (non_local, false)] {
        for item in items {
            if !(item.is_valid() && item.value.is_finite() && item.value >= 0.0)
                || item.instance.len() > MAX_PROCESS_MEMORY_NAME_BYTES
            {
                continue;
            }
            let Some((pid, luid, 0)) = parse_process_memory_instance(item.instance) else {
                continue;
            };
            if pid == 0
                || (pairs.len() >= MAX_PROCESS_MEMORY_ITEMS && !pairs.contains_key(&(luid, pid)))
            {
                continue;
            }
            let p = pairs.entry((luid, pid)).or_insert(ProcessMemory {
                pid,
                local: 0.0,
                non_local: 0.0,
            });
            if is_local {
                p.local = item.value;
            } else {
                p.non_local = item.value;
            }
        }
    }
    let mut out: HashMap<u64, Vec<ProcessMemory>> = HashMap::new();
    for ((luid, _), p) in pairs {
        if p.total() > 0.0 {
            out.entry(luid).or_default().push(p);
        }
    }
    for list in out.values_mut() {
        list.sort_by(|a, b| b.total().total_cmp(&a.total()).then(a.pid.cmp(&b.pid)));
        list.truncate(keep);
    }
    out
}

/// Item 434 (BC-3243): per adapter LUID, the dedicated memory that no Windows process holds: the adapter's dedicated
/// usage (`adapter`, see [`adapter_bytes`]) minus the sum of the `GPU Process Memory` `Dedicated Usage` of every
/// process instance of that adapter (`process_dedicated`, all of them, not only the largest two), at least 0. The
/// adapter counts memory that a WSL or VM workload or the driver holds and that no Windows process lists, and a
/// memory shared between processes is counted in each of them, which the floor absorbs. An adapter without a process
/// instance holds none: its whole usage is unattributed. Items with a non-valid status, a negative or non-finite
/// value, a name that is too long or outside the grammar and other physical adapters are skipped. The result is empty
/// when no process instance was read at all: the counters gave nothing, which is not "no process holds any".
pub fn unattributed_bytes(
    adapter: &HashMap<u64, f64>,
    process_dedicated: &pdh::Samples,
) -> HashMap<u64, f64> {
    let mut held: HashMap<u64, f64> = HashMap::new();
    let mut any = false;
    for item in process_dedicated {
        if !(item.is_valid() && item.value.is_finite() && item.value >= 0.0)
            || item.instance.len() > MAX_PROCESS_MEMORY_NAME_BYTES
        {
            continue;
        }
        let Some((_, luid, 0)) = parse_process_memory_instance(item.instance) else {
            continue;
        };
        any = true;
        let sum = held.entry(luid).or_insert(0.0);
        *sum = (*sum + item.value).min(f64::MAX);
    }
    if !any {
        return HashMap::new();
    }
    adapter
        .iter()
        .map(|(&luid, &used)| {
            let held = held.get(&luid).copied().unwrap_or(0.0);
            (luid, (used - held).max(0.0))
        })
        .collect()
}

/// Bytes per adapter LUID (physical adapter 0) from a `GPU Adapter Memory` array; invalid items are skipped.
pub fn adapter_bytes(items: &pdh::Samples) -> HashMap<u64, f64> {
    items
        .iter()
        .filter(|s| s.is_valid() && s.value.is_finite() && s.value >= 0.0)
        .filter_map(|s| match parse_adapter_instance(s.instance) {
            Some((luid, 0)) => Some((luid, s.value)),
            _ => None,
        })
        .collect()
}

/// D3DKMT temperature (0.1 °C) to °C: 0 is the "not reported" sentinel (BC-08, absent); any other value is
/// returned as read, and the runtime's plausibility check flags one outside the metric's range IMPLAUSIBLE
/// (DEC-125; it was a source error above 150 °C).
pub fn temperature_celsius(deci: u32) -> Result<f64, SampleFlags> {
    match deci {
        0 => Err(SampleFlags::NONE),
        d => Ok(deci_celsius_to_celsius(i64::from(d))),
    }
}

/// One hardware GPU from the D3DKMT inventory.
pub struct Gpu {
    pub entity: EntityKey,
    pub luid: u64,
    pub adapter: d3dkmt::Adapter,
}

/// The adapters of one D3DKMT enumeration, placed by [`place`]: the GPUs (deduplicated by entity), the compute-only
/// adapters (NPUs and other accelerators, never a GPU: NPU-EXCLUDE) and the LUIDs of the adapters filtered out.
pub struct Inventory {
    pub gpus: Vec<Gpu>,
    /// Compute-only adapters: the key of the PnP instance id in the GPU form (an identity for diagnostics only:
    /// no series and no `gpu.N` fact is ever written for it) and the LUID.
    pub compute: Vec<(EntityKey, u64)>,
    pub ignored_luids: Vec<u64>,
}

impl Inventory {
    /// The LUIDs of every adapter that is not a GPU, compute-only ones included: a PDH item of one of them belongs
    /// to no GPU, and it is known, so it never asks for a re-enumeration (`GpuPdh`, `process_gpu`).
    pub fn non_gpu_luids(&self) -> Vec<u64> {
        self.ignored_luids
            .iter()
            .copied()
            .chain(self.compute.iter().map(|&(_, luid)| luid))
            .collect()
    }
}

/// PCI base class of a display controller (PCI-SIG class codes; `perfy_win::pci::base_class`).
pub const PCI_DISPLAY_CONTROLLER: u8 = 0x03;

/// What decides where one D3DKMT adapter goes ([`place`]); read by [`inventory`], built from fixtures in tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterFacts {
    pub luid: u64,
    /// `D3DKMT_ADAPTERTYPE` bits; `None` when the query failed.
    pub flags: Option<u32>,
    /// The PnP instance id of the adapter's PnP key (`PCI\VEN_...\...`); `None` when it was not read or could not
    /// be.
    pub instance: Option<String>,
    /// The PCI base class (read for compute-only adapters only); `None` when not read, absent or unreadable.
    pub pci_base_class: Option<u8>,
}

/// Where an adapter goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// A GPU: a `gpu/` entity with its series and `gpu.N` facts.
    Gpu(EntityKey),
    /// A compute-only adapter (an NPU): never a GPU; its LUID is ignored by the PDH sources.
    Compute(EntityKey),
    /// Not a GPU, or not readable: its LUID is ignored by the PDH sources.
    Ignored,
}

/// Places each adapter, in order (NPU-EXCLUDE, sensors.md section 5.1), by its class
/// ([`d3dkmt::classify`]):
/// - [`d3dkmt::AdapterClass::Gpu`]: a GPU.
/// - [`d3dkmt::AdapterClass::Compute`]: compute-only, never a GPU, except a PCI display controller (base class
///   0x03) that also sets RenderSupported: a GPU running an MCDM driver (a datacenter card), which stays a GPU so
///   that its vendor library's series stay matched.
/// - every other class, unreadable flags, a missing instance id, an entity that cannot be built, or an entity that
///   an earlier adapter of the list took already (the first one keeps it): ignored.
pub fn place(adapters: &[AdapterFacts]) -> Vec<Placement> {
    let mut taken: Vec<EntityKey> = Vec::new();
    adapters
        .iter()
        .map(|a| {
            let Some(flags) = a.flags else {
                return Placement::Ignored;
            };
            let gpu = match d3dkmt::classify(flags) {
                d3dkmt::AdapterClass::Gpu => true,
                d3dkmt::AdapterClass::Compute => {
                    a.pci_base_class == Some(PCI_DISPLAY_CONTROLLER)
                        && flags & d3dkmt::adapter_type::RENDER_SUPPORTED != 0
                }
                d3dkmt::AdapterClass::Software
                | d3dkmt::AdapterClass::IndirectDisplay
                | d3dkmt::AdapterClass::DisplayOnly => return Placement::Ignored,
            };
            let entity = a.instance.as_deref().and_then(|id| EntityKey::gpu(id).ok());
            match entity {
                Some(e) if !taken.contains(&e) => {
                    taken.push(e.clone());
                    if gpu {
                        Placement::Gpu(e)
                    } else {
                        Placement::Compute(e)
                    }
                }
                _ => Placement::Ignored,
            }
        })
        .collect()
}

/// The facts [`place`] needs of one open adapter: its PnP key only for the GPU and compute classes, its PCI base
/// class only for a compute-only adapter (one configuration-manager read per compute adapter per enumeration,
/// never per tick).
fn adapter_facts(adapter: &d3dkmt::Adapter) -> AdapterFacts {
    let flags = adapter.adapter_type().ok();
    let class = flags.map(d3dkmt::classify);
    let instance = matches!(
        class,
        Some(d3dkmt::AdapterClass::Gpu | d3dkmt::AdapterClass::Compute)
    )
    .then(|| adapter.pnp_key(0).ok())
    .flatten()
    .map(|key| d3dkmt::instance_id_from_key(&key).to_owned());
    let pci_base_class = match (class, instance.as_deref()) {
        (Some(d3dkmt::AdapterClass::Compute), Some(id)) => pci::locate(id)
            .ok()
            .and_then(|node| pci::base_class(node).ok().flatten()),
        _ => None,
    };
    AdapterFacts {
        luid: adapter.luid_u64(),
        flags,
        instance,
        pci_base_class,
    }
}

/// The status detail of a GPU source whose adapters wait for the settle time of the D3DKMT calls (item 261).
pub const SETTLING: &str =
    "not enumerated yet: the D3DKMT calls settle after a slow or failed call; enumerated after it";

/// [`inventory`] through the settle gate of the D3DKMT calls ([`Gate::global`], item 261): `None` without a call
/// while a settle time runs; an enumeration that fails or takes longer than [`SLOW_INVENTORY`] starts one. The
/// caller asks again after it (every enumeration of the collector goes through here or through the gate).
pub fn inventory_gated() -> Option<Result<Inventory, perfy_win::Error>> {
    Gate::global().call(SLOW_INVENTORY, inventory)
}

/// Enumerates the adapters and places them ([`place`]): hardware render adapters with a PnP instance id are the
/// GPUs, compute-only adapters are listed apart (sensors.md section 5.1).
pub fn inventory() -> Result<Inventory, perfy_win::Error> {
    let adapters = d3dkmt::adapters()?;
    let facts: Vec<AdapterFacts> = adapters.iter().map(adapter_facts).collect();
    let mut inv = Inventory {
        gpus: Vec::new(),
        compute: Vec::new(),
        ignored_luids: Vec::new(),
    };
    for ((adapter, facts), placement) in adapters.into_iter().zip(&facts).zip(place(&facts)) {
        match placement {
            Placement::Gpu(entity) => inv.gpus.push(Gpu {
                entity,
                luid: facts.luid,
                adapter,
            }),
            Placement::Compute(entity) => inv.compute.push((entity, facts.luid)),
            Placement::Ignored => inv.ignored_luids.push(facts.luid),
        }
    }
    Ok(inv)
}

// --- adapter rows for doctor (ADAPTER-DOCTOR) ----------------------------------------------------------------

/// Most engine type names listed per adapter ([`engine_names`]).
pub const MAX_ENGINE_NAMES: usize = 16;
/// Longest engine type name listed, in bytes after escaping.
pub const MAX_ENGINE_NAME_TEXT: usize = 32;
/// Most distinct engine type names kept per adapter while reading (a bound on hostile instance lists).
const ENGINE_NAMES_READ: usize = 256;

/// The engine type names of each adapter LUID (physical adapter 0) in `GPU Engine` instance names: escaped
/// (`perfy_model::sanitize::text`) and cut to [`MAX_ENGINE_NAME_TEXT`] bytes, deduplicated, sorted, at most
/// [`MAX_ENGINE_NAMES`] per adapter (the first in that order). Names outside the instance grammar are skipped.
pub fn engine_names<'a>(names: impl IntoIterator<Item = &'a str>) -> HashMap<u64, Vec<String>> {
    let mut by_luid: HashMap<u64, std::collections::BTreeSet<String>> = HashMap::new();
    for name in names {
        let Some(inst) = parse_engine_name(name) else {
            continue;
        };
        if inst.phys != 0 {
            continue;
        }
        let set = by_luid.entry(inst.luid).or_default();
        if set.len() < ENGINE_NAMES_READ {
            set.insert(perfy_model::sanitize::text(
                inst.engtype,
                MAX_ENGINE_NAME_TEXT,
            ));
        }
    }
    by_luid
        .into_iter()
        .map(|(luid, set)| (luid, set.into_iter().take(MAX_ENGINE_NAMES).collect()))
        .collect()
}

/// One D3DKMT adapter as `perfy-collector doctor` lists it for testers (ADAPTER-DOCTOR, npu.md section 5.2): what
/// decides its placement and what a tester's capture confirms or corrects. It holds no LUID, no PnP instance part
/// beyond the PCI vendor and device ids, and no serial number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterRow {
    /// PCI vendor and device ids from the PnP instance id; `None` for a non-PCI adapter or a key that cannot be
    /// read.
    pub ven_dev: Option<(u16, u16)>,
    /// `D3DKMT_ADAPTERTYPE` bits; `None` when the query failed.
    pub flags: Option<u32>,
    /// Perfy's placement ([`place`]): `gpu`, `compute` or `ignored`.
    pub placed: &'static str,
    /// The PCI base class; `None` when absent or unreadable.
    pub pci_base_class: Option<u8>,
    /// The most recent device power state (`DEVPKEY_Device_PowerData`); `None` when absent or unreadable.
    pub power: Option<pci::DevicePower>,
    /// The engine type names of its LUID in PDH ([`engine_names`]).
    pub engines: Vec<String>,
}

/// The name of a placement, for [`AdapterRow::placed`].
pub fn placement_name(p: &Placement) -> &'static str {
    match p {
        Placement::Gpu(_) => "gpu",
        Placement::Compute(_) => "compute",
        Placement::Ignored => "ignored",
    }
}

/// The engine type names of every adapter now, from one `GPU Engine(*)\Running Time` query (as
/// `discover_classes`); `None` when PDH fails.
fn engine_names_now() -> Option<HashMap<u64, Vec<String>>> {
    let mut q = pdh::Query::open().ok()?;
    let c = q.add_english(ENGINE_LIST_PATH).ok()?;
    q.collect().ok()?;
    let items = q.read_raw_array(c).ok()?;
    Some(engine_names(items.iter().map(|i| i.instance.as_str())))
}

/// Every D3DKMT adapter now, in enumeration order, as [`AdapterRow`]s (`perfy-collector doctor`, a one-off read by
/// the user: the PCI base class and the power state are read for every adapter with a PnP key). A query that fails
/// leaves its field unknown.
pub fn adapter_rows() -> Result<Vec<AdapterRow>, perfy_win::Error> {
    let adapters = d3dkmt::adapters()?;
    let engines = engine_names_now().unwrap_or_default();
    let mut facts = Vec::with_capacity(adapters.len());
    let mut rest = Vec::with_capacity(adapters.len());
    for a in &adapters {
        let instance = a
            .pnp_key(0)
            .ok()
            .map(|key| d3dkmt::instance_id_from_key(&key).to_owned())
            .filter(|id| !id.is_empty());
        let node = instance.as_deref().and_then(|id| pci::locate(id).ok());
        let power = node.and_then(|n| pci::power_state(n).ok().flatten());
        let ven_dev = instance.as_deref().and_then(pci::parse_ven_dev);
        let luid = a.luid_u64();
        facts.push(AdapterFacts {
            luid,
            flags: a.adapter_type().ok(),
            instance,
            pci_base_class: node.and_then(|n| pci::base_class(n).ok().flatten()),
        });
        rest.push((
            ven_dev,
            power,
            engines.get(&luid).cloned().unwrap_or_default(),
        ));
    }
    Ok(place(&facts)
        .iter()
        .zip(facts)
        .zip(rest)
        .map(|((p, f), (ven_dev, power, engines))| AdapterRow {
            ven_dev,
            flags: f.flags,
            placed: placement_name(p),
            pci_base_class: f.pci_base_class,
            power,
            engines,
        })
        .collect())
}

/// New LUID of each described entity after a re-enumeration (`None` when the GPU is gone). Matching is by
/// entity, so a GPU whose LUID changed (TDR, driver restart) keeps its series (BC-04).
pub fn remap_luids(described: &[EntityKey], found: &[(EntityKey, u64)]) -> Vec<Option<u64>> {
    described
        .iter()
        .map(|e| found.iter().find(|(f, _)| f == e).map(|&(_, luid)| luid))
        .collect()
}

fn desc(
    metric: &str,
    entity: &EntityKey,
    source: &str,
    unit: Unit,
    lsb: f64,
) -> Option<SeriesDesc> {
    desc_of_kind(metric, entity, source, unit, SeriesKind::Gauge, lsb)
}

fn desc_of_kind(
    metric: &str,
    entity: &EntityKey,
    source: &str,
    unit: Unit,
    kind: SeriesKind,
    lsb: f64,
) -> Option<SeriesDesc> {
    Some(SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).ok()?,
            entity: entity.clone(),
            source: SourceName::new(source).ok()?,
        },
        unit,
        kind,
        resolution: Resolution::new(lsb)?,
        counter_bits: None,
    })
}

fn unavailable(reason: ReasonCode, detail: String) -> ProviderError {
    ProviderError::Unavailable { reason, detail }
}

// --- PDH provider ------------------------------------------------------------------------------------------

/// Series per GPU, in this order: `gpu.util`, the five classes, `gpu.vram.dedicated`, `gpu.vram.shared`, then
/// PID, local and non-local bytes of the first and of the second process by GPU memory ([`PROCESS_SERIES`]), then
/// `gpu.vram.unattributed` (item 434).
const PER_GPU: usize = 15;
const UTIL: usize = 0;
const CLASS0: usize = 1;
const DEDICATED: usize = 6;
const SHARED: usize = 7;
const PROCESS0: usize = 8;
/// Processes stored per GPU.
const PROCESSES_KEPT: usize = 2;
/// The position after the per-process series: `gpu.vram.unattributed`.
const UNATTRIBUTED: usize = PROCESS0 + PROCESSES_KEPT * PROCESS_SERIES.len();
/// The per-process series of one rank: metric suffix, unit, kind, resolution.
const PROCESS_SERIES: [(&str, Unit, SeriesKind, f64); 3] = [
    ("pid", Unit::Count, SeriesKind::State, 1.0),
    ("local", Unit::Byte, SeriesKind::Gauge, MIB),
    ("non_local", Unit::Byte, SeriesKind::Gauge, MIB),
];
const PROCESS_RANKS: [&str; PROCESSES_KEPT] = ["first", "second"];

/// Series index of each of the per-GPU positions (`None`: an engine class the GPU does not have), for
/// GPUs with the given classes, numbered in order.
pub fn layout(classes: &[[bool; 5]]) -> Vec<[Option<usize>; PER_GPU]> {
    let mut next = 0usize;
    classes
        .iter()
        .map(|present| {
            let mut index = [None; PER_GPU];
            for (k, slot) in index.iter_mut().enumerate() {
                let described = match k.checked_sub(CLASS0) {
                    Some(c) if c < 5 => present.get(c).copied().unwrap_or(false),
                    _ => true,
                };
                if described {
                    *slot = Some(next);
                    next = next.saturating_add(1);
                }
            }
            index
        })
        .collect()
}

struct Slot {
    entity: EntityKey,
    luid: Option<u64>,
    /// Series index per position (see [`layout`]).
    index: [Option<usize>; PER_GPU],
}

impl Slot {
    fn at(&self, k: usize) -> Option<usize> {
        self.index.get(k).copied().flatten()
    }
}

fn put(out: &mut FrameWriter, index: Option<usize>, v: f64, flags: SampleFlags) {
    if let Some(i) = index {
        out.put_flagged(i, v, flags);
    }
}

fn invalid(out: &mut FrameWriter, index: Option<usize>, flags: SampleFlags) {
    if let Some(i) = index {
        out.invalid(i, flags);
    }
}

/// Whether PDH accepts both `GPU Process Memory` counters, on a throwaway query.
fn process_memory_accepted() -> bool {
    pdh::Query::open().is_ok_and(|mut q| {
        q.add_english(PROCESS_LOCAL_PATH).is_ok() && q.add_english(PROCESS_NON_LOCAL_PATH).is_ok()
    })
}

/// Adds the `GPU Process Memory` local and non-local counters to `query` as a pair, or neither (R24-F04): PDH
/// has no counter removal here, so the pair is first tried on a throwaway query, and a counter that would never be
/// read is not collected every second.
fn process_memory_counters(query: &mut pdh::Query) -> Option<(pdh::CounterId, pdh::CounterId)> {
    if !process_memory_accepted() {
        return None;
    }
    let local = query.add_english(PROCESS_LOCAL_PATH).ok()?;
    Some((local, query.add_english(PROCESS_NON_LOCAL_PATH).ok()?))
}

/// Adds the `GPU Process Memory` `Dedicated Usage` counter to `query`, or nothing (item 434): on its own, so that a
/// PC whose PDH refuses it keeps the per-process series, and tried first on a throwaway query like the pair above.
fn process_dedicated_counter(query: &mut pdh::Query) -> Option<pdh::CounterId> {
    if !pdh::Query::open().is_ok_and(|mut q| q.add_english(PROCESS_DEDICATED_PATH).is_ok()) {
        return None;
    }
    query.add_english(PROCESS_DEDICATED_PATH).ok()
}

/// GPU utilisation and memory from PDH.
pub struct GpuPdh {
    gpus: Vec<Slot>,
    ignored: Vec<u64>,
    /// The memory counters. The `GPU Engine` counter is read through `engines`.
    query: pdh::Query,
    /// The collection of `GPU Engine` of this tick, which the process provider reads too (item 259).
    engines: EngineReader,
    dedicated: pdh::CounterId,
    shared: pdh::CounterId,
    /// `GPU Process Memory` local and non-local usage (`None`: PDH refused the counters; the per-process series
    /// are then source errors).
    process_memory: Option<(pdh::CounterId, pdh::CounterId)>,
    /// `GPU Process Memory` dedicated usage, for `gpu.vram.unattributed` (`None`: PDH refused the counter; the series
    /// is then a source error).
    process_dedicated: Option<pdh::CounterId>,
    /// The arrays read each tick, kept so that a read allocates nothing per instance (P-F16): adapter memory,
    /// then process memory local and non-local, then process dedicated memory.
    arrays: [pdh::Samples; 4],
    /// False until the first collection after construction or resume: rate counters need two (BC-02).
    primed: bool,
    since_inventory: u32,
    /// The set was rebuilt after a re-enumeration found an adapter not described (BC-460).
    changed: bool,
    /// A device change came during a settle time of the D3DKMT calls, or its enumeration failed (item 261,
    /// [`super::gpu_settle`]): the adapters are taken again once the settle time is over.
    adopt_due: bool,
}

impl GpuPdh {
    pub fn new() -> Result<GpuPdh, ProviderError> {
        GpuPdh::build(true, EngineReader::shared)
    }

    /// The provider with or without the `GPU Process Memory` counters (without: the per-process series are source
    /// errors; the overhead measurement compares both, R24-F01), reading the `GPU Engine` counter through the
    /// reader that `engines` opens (the process's shared one, or a private one for such a comparison). The
    /// reader is opened after the inventory, so a PC without a GPU opens no query.
    fn build(
        process_memory: bool,
        engines: fn() -> Result<EngineReader, perfy_win::Error>,
    ) -> Result<GpuPdh, ProviderError> {
        // Through the settle gate (item 261): during a settle time, or after an enumeration that failed or was
        // slow (it started one), the GPUs are taken once it is over (`adopt_deferred`).
        let inv = match inventory_gated() {
            Some(Ok(inv)) if inv.gpus.is_empty() => {
                return Err(unavailable(
                    ReasonCode::NotPresent,
                    "no hardware render adapter".to_owned(),
                ));
            }
            Some(Ok(inv)) => Some(inv),
            Some(Err(_)) | None => None,
        };
        let pdh_error = |e: perfy_win::Error| {
            unavailable(ReasonCode::NotSupported, format!("PDH GPU counters: {e}"))
        };
        let mut query = pdh::Query::open().map_err(pdh_error)?;
        let engines = engines().map_err(pdh_error)?;
        let dedicated = query.add_english(DEDICATED_PATH).map_err(pdh_error)?;
        let shared = query.add_english(SHARED_PATH).map_err(pdh_error)?;
        let (process_dedicated, process_memory) = if process_memory {
            (
                process_dedicated_counter(&mut query),
                process_memory_counters(&mut query),
            )
        } else {
            (None, None)
        };
        let mut provider = GpuPdh {
            gpus: Vec::new(),
            ignored: Vec::new(),
            query,
            engines,
            dedicated,
            shared,
            process_memory,
            process_dedicated,
            arrays: Default::default(),
            primed: false,
            since_inventory: 0,
            changed: false,
            adopt_due: inv.is_none(),
        };
        if let Some(inv) = inv {
            provider.adopt(inv);
        }
        Ok(provider)
    }

    /// The status of a provider without a described GPU: its enumeration waits for the settle time of the D3DKMT
    /// calls, or the last one found no GPU.
    fn not_described(&self) -> ProviderError {
        if self.adopt_due {
            ProviderError::Absent {
                reason: ReasonCode::Transient,
                detail: SETTLING.to_owned(),
            }
        } else {
            ProviderError::Absent {
                reason: ReasonCode::NotPresent,
                detail: "no hardware render adapter".to_owned(),
            }
        }
    }

    /// Replaces the described GPUs and their engine classes (construction and device change); every other adapter's
    /// LUID, compute-only ones included (NPU-EXCLUDE), is ignored.
    fn adopt(&mut self, inv: Inventory) {
        self.ignored = inv.non_gpu_luids();
        let present = discover_classes().unwrap_or_default();
        let classes: Vec<[bool; 5]> = inv
            .gpus
            .iter()
            .map(|g| present.get(&g.luid).copied().unwrap_or([true; 5]))
            .collect();
        self.gpus = inv
            .gpus
            .into_iter()
            .zip(layout(&classes))
            .map(|(g, index)| Slot {
                entity: g.entity,
                luid: Some(g.luid),
                index,
            })
            .collect();
        self.since_inventory = 0;
    }

    /// Re-enumerates and maps the described GPUs to their current LUIDs (rate-limited). An adapter found but not
    /// described (added after the last device change was handled, BC-460) rebuilds the set, which the runtime
    /// describes again before the next tick. LUIDs seen in PDH that still match no adapter afterwards
    /// (adapters D3DKMTEnumAdapters2 does not list) are ignored from then on, so they do not trigger a
    /// re-enumeration every time.
    fn remap(&mut self, unknown: &[u64]) {
        if self.since_inventory < REINVENTORY_TICKS {
            return;
        }
        // No enumeration during a settle time of the D3DKMT calls (item 261): asked again at the next tick that
        // needs it.
        let Some(taken) = inventory_gated() else {
            return;
        };
        self.since_inventory = 0;
        let Ok(inv) = taken else {
            return;
        };
        let found: Vec<(EntityKey, u64)> = inv
            .gpus
            .iter()
            .map(|g| (g.entity.clone(), g.luid))
            .collect();
        let described: Vec<EntityKey> = self.gpus.iter().map(|s| s.entity.clone()).collect();
        if super::adds_entity(&described, found.iter().map(|(e, _)| e)) {
            self.adopt(inv);
            self.primed = false;
            self.changed = true;
        } else {
            for (slot, luid) in self.gpus.iter_mut().zip(remap_luids(&described, &found)) {
                slot.luid = luid;
            }
            self.ignored = inv.non_gpu_luids();
        }
        for &luid in unknown {
            if !self.known(luid) {
                self.ignored.push(luid);
            }
        }
    }

    fn known(&self, luid: u64) -> bool {
        self.ignored.contains(&luid) || self.gpus.iter().any(|g| g.luid == Some(luid))
    }

    /// Writes the adapter memory series `k` read from `counter`; returns the bytes per adapter LUID, `None` when the
    /// counter could not be read.
    fn write_memory(
        &mut self,
        out: &mut FrameWriter,
        k: usize,
        counter: pdh::CounterId,
    ) -> Option<HashMap<u64, f64>> {
        let [items, ..] = &mut self.arrays;
        match self.query.read_array_into(counter, items) {
            Ok(()) => {
                let bytes = adapter_bytes(items);
                for g in &self.gpus {
                    match g.luid.and_then(|l| bytes.get(&l)) {
                        Some(&v) => put(out, g.at(k), v, SampleFlags::NONE),
                        None => invalid(out, g.at(k), SampleFlags::SOURCE_ERROR),
                    }
                }
                Some(bytes)
            }
            Err(_) => {
                for g in &self.gpus {
                    invalid(out, g.at(k), SampleFlags::SOURCE_ERROR);
                }
                None
            }
        }
    }

    /// `gpu.vram.unattributed` (item 434): the adapter's dedicated usage minus that of every process. A counter that
    /// is absent or could not be read, an adapter without a dedicated usage this tick and a collection without any
    /// process instance give no value for the series, never the whole usage; the dedicated series itself is
    /// written whatever happens here.
    fn write_unattributed(&mut self, out: &mut FrameWriter, adapter: Option<&HashMap<u64, f64>>) {
        let [_, _, _, process] = &mut self.arrays;
        let unattributed = match (adapter, self.process_dedicated) {
            (Some(adapter), Some(counter))
                if self.query.read_array_into(counter, process).is_ok() =>
            {
                Some(unattributed_bytes(adapter, process))
            }
            _ => None,
        };
        for g in &self.gpus {
            match unattributed
                .as_ref()
                .zip(g.luid)
                .and_then(|(u, luid)| u.get(&luid))
            {
                Some(&v) => put(out, g.at(UNATTRIBUTED), v, SampleFlags::NONE),
                None => invalid(out, g.at(UNATTRIBUTED), SampleFlags::SOURCE_ERROR),
            }
        }
    }

    /// The first and second process by GPU memory on each GPU; a rank without a process has no value.
    fn write_processes(&mut self, out: &mut FrameWriter) {
        let [_, local, non_local, _] = &mut self.arrays;
        let read = self.process_memory.is_some_and(|(d, s)| {
            self.query.read_array_into(d, local).is_ok()
                && self.query.read_array_into(s, non_local).is_ok()
        });
        if !read {
            for g in &self.gpus {
                for k in PROCESS0..UNATTRIBUTED {
                    invalid(out, g.at(k), SampleFlags::SOURCE_ERROR);
                }
            }
            return;
        }
        let top = top_process_memory(local, non_local, PROCESSES_KEPT);
        for g in &self.gpus {
            let Some(luid) = g.luid else {
                for k in PROCESS0..UNATTRIBUTED {
                    invalid(out, g.at(k), SampleFlags::SOURCE_ERROR);
                }
                continue;
            };
            let list = top.get(&luid);
            for rank in 0..PROCESSES_KEPT {
                let base = PROCESS0.saturating_add(rank.saturating_mul(PROCESS_SERIES.len()));
                let at = |i: usize| g.at(base.saturating_add(i));
                match list.and_then(|l| l.get(rank)) {
                    Some(p) => {
                        put(out, at(0), f64::from(p.pid), SampleFlags::NONE);
                        put(out, at(1), p.local, SampleFlags::NONE);
                        put(out, at(2), p.non_local, SampleFlags::NONE);
                    }
                    None => {
                        for i in 0..PROCESS_SERIES.len() {
                            invalid(out, at(i), SampleFlags::NONE);
                        }
                    }
                }
            }
        }
    }

    fn invalid_util(&self, out: &mut FrameWriter, gpu: usize, flags: SampleFlags) {
        if let Some(g) = self.gpus.get(gpu) {
            for k in UTIL..DEDICATED {
                invalid(out, g.at(k), flags);
            }
        }
    }
}

impl Provider for GpuPdh {
    fn source(&self) -> &str {
        SOURCE_PDH
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        let mut out = Vec::with_capacity(self.gpus.len().saturating_mul(PER_GPU));
        for g in &self.gpus {
            let e = &g.entity;
            for k in (0..PER_GPU).filter(|&k| g.at(k).is_some()) {
                let d = match k {
                    UTIL => desc("gpu.util", e, SOURCE_PDH, Unit::Ratio, RATIO_LSB),
                    DEDICATED => desc("gpu.vram.dedicated", e, SOURCE_PDH, Unit::Byte, MIB),
                    SHARED => desc("gpu.vram.shared", e, SOURCE_PDH, Unit::Byte, MIB),
                    UNATTRIBUTED => desc("gpu.vram.unattributed", e, SOURCE_PDH, Unit::Byte, MIB),
                    _ if k >= PROCESS0 => {
                        let i = k.saturating_sub(PROCESS0);
                        let n = PROCESS_SERIES.len();
                        let rank = i.checked_div(n).and_then(|r| PROCESS_RANKS.get(r));
                        let series = i.checked_rem(n).and_then(|j| PROCESS_SERIES.get(j));
                        rank.zip(series)
                            .and_then(|(rank, &(name, unit, kind, lsb))| {
                                let metric = format!("gpu.proc.{rank}.{name}");
                                desc_of_kind(&metric, e, SOURCE_PDH, unit, kind, lsb)
                            })
                    }
                    _ => k
                        .checked_sub(CLASS0)
                        .and_then(|c| EngineClass::ALL.get(c))
                        .and_then(|c| desc(c.metric(), e, SOURCE_PDH, Unit::Ratio, RATIO_LSB)),
                };
                out.extend(d);
            }
        }
        out
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        if self.gpus.is_empty() {
            // Constructed during a settle time of the D3DKMT calls (item 261): the GPUs are taken after it and
            // described before the next tick.
            self.adopt_deferred();
            return if self.gpus.is_empty() {
                Err(self.not_described())
            } else {
                Ok(())
            };
        }
        let written = self.write_tick(out);
        // After the tick is written for the set described so far (BC-460).
        self.adopt_deferred();
        written
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        self.handle_event(event);
    }

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

impl GpuPdh {
    fn write_tick(&mut self, out: &mut FrameWriter) -> Result<(), ProviderError> {
        self.since_inventory = self.since_inventory.saturating_add(1);
        self.query
            .collect()
            .map_err(|e| ProviderError::Transient(format!("PDH GPU collection: {e}")))?;
        let dedicated = self.write_memory(out, DEDICATED, self.dedicated);
        self.write_memory(out, SHARED, self.shared);
        self.write_processes(out);
        self.write_unattributed(out, dedicated.as_ref());
        // The engine instances of this tick: the collection the process provider made a moment ago, or a new
        // one. A rate has no value in the first collection after construction or resume (of this provider: it
        // drops one collection then, as it did with a query of its own).
        let items = match self.engines.read() {
            Read::Engines(items) if self.primed => items,
            Read::Engines(_) | Read::Baseline => {
                self.primed = true;
                for i in 0..self.gpus.len() {
                    self.invalid_util(out, i, SampleFlags::RESET);
                }
                return Ok(());
            }
            // PDH refused the collection, or another thread holds it: no utilisation this tick; the memory
            // series above are written.
            Read::Failed | Read::Busy => {
                let flags = if self.primed {
                    SampleFlags::SOURCE_ERROR
                } else {
                    SampleFlags::RESET
                };
                for i in 0..self.gpus.len() {
                    self.invalid_util(out, i, flags);
                }
                return Ok(());
            }
        };
        let per_adapter = aggregate_engines(&items);
        for (i, g) in self.gpus.iter().enumerate() {
            let Some(luid) = g.luid else {
                self.invalid_util(out, i, SampleFlags::SOURCE_ERROR);
                continue;
            };
            match per_adapter.get(&luid) {
                // No engine instance: no process uses this GPU, so every engine is idle.
                None => {
                    for k in UTIL..DEDICATED {
                        put(out, g.at(k), 0.0, SampleFlags::NONE);
                    }
                }
                Some(AdapterUtil::Invalid) => self.invalid_util(out, i, SampleFlags::NONE),
                Some(AdapterUtil::Value {
                    busiest,
                    classes,
                    units,
                }) => {
                    // BC-3144, BC-3242: each reading is judged against the range of its engine's class, for the
                    // processes that contributed to it.
                    let (v, f) = judge_busiest(*busiest, classes, units);
                    put(out, g.at(UTIL), v, f);
                    for (c, ((&value, &class), &n)) in classes
                        .iter()
                        .zip(EngineClass::ALL.iter())
                        .zip(units.iter())
                        .enumerate()
                    {
                        let (v, f) = clamp_engine_ratio(class, value, n);
                        put(out, g.at(CLASS0.saturating_add(c)), v, f);
                    }
                }
            }
        }
        let unknown: Vec<u64> = per_adapter
            .keys()
            .copied()
            .filter(|&l| !self.known(l))
            .collect();
        if !unknown.is_empty() || self.gpus.iter().any(|g| g.luid.is_none()) {
            self.remap(&unknown);
        }
        Ok(())
    }

    fn handle_event(&mut self, event: &RuntimeEvent) {
        match event {
            RuntimeEvent::Resume => self.primed = false,
            RuntimeEvent::DeviceChange => {
                match inventory_gated() {
                    Some(Ok(inv)) if !inv.gpus.is_empty() => {
                        self.adopt(inv);
                        self.changed = false;
                        self.adopt_due = false;
                    }
                    Some(Ok(_)) => {}
                    // A settle time of the D3DKMT calls runs, or this enumeration failed and started one: taken
                    // again once it is over.
                    Some(Err(_)) | None => self.adopt_due = true,
                }
                self.primed = false;
            }
            _ => {}
        }
    }

    /// Takes the adapters again for a device change that came during a settle time of the D3DKMT calls, once it
    /// is over; the runtime describes the provider again before the next tick.
    fn adopt_deferred(&mut self) {
        if !self.adopt_due {
            return;
        }
        // During a settle time, or after an enumeration that failed (it started one): asked again.
        let Some(Ok(inv)) = inventory_gated() else {
            return;
        };
        self.adopt_due = false;
        if !inv.gpus.is_empty() {
            self.adopt(inv);
            self.primed = false;
            self.changed = true;
        }
    }
}

/// Builds the PDH GPU provider.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(GpuPdh::new()?))
}

// --- D3DKMT temperature provider ---------------------------------------------------------------------------

/// Where the temperature provider reads from: D3DKMT, or a script in the tests.
trait TempSource: Send {
    /// Enumerates the adapters: the hardware GPUs, in inventory order. The reads that follow use the handles of
    /// this enumeration.
    fn enumerate(&mut self) -> Result<Vec<EntityKey>, perfy_win::Error>;
    /// The temperature of GPU `index` of the last enumeration, in tenths of a degree Celsius.
    fn read(&mut self, index: usize) -> Result<u32, perfy_win::Error>;
}

/// The adapters of the last D3DKMT enumeration.
#[derive(Default)]
struct D3dkmtTemps {
    adapters: Vec<d3dkmt::Adapter>,
}

impl TempSource for D3dkmtTemps {
    fn enumerate(&mut self) -> Result<Vec<EntityKey>, perfy_win::Error> {
        let inv = inventory()?;
        let (entities, adapters) = inv.gpus.into_iter().map(|g| (g.entity, g.adapter)).unzip();
        self.adapters = adapters;
        Ok(entities)
    }

    fn read(&mut self, index: usize) -> Result<u32, perfy_win::Error> {
        const GONE: perfy_win::Error = perfy_win::Error::Malformed {
            api: "D3DKMTQueryAdapterInfo(ADAPTERPERFDATA)",
            what: "no such adapter in the last enumeration",
        };
        let adapter = self.adapters.get(index).ok_or(GONE)?;
        Ok(adapter.perf_data(0)?.temperature_deci_c)
    }
}

struct TempSlot {
    entity: EntityKey,
    /// Its position in the source's last enumeration; `None`: it was not in it.
    adapter: Option<usize>,
    /// The settle time of this GPU's reads after one failed ([`super::gpu_settle`]).
    settle: Settle,
    /// Its last read failed: its handle may predate a driver reset.
    failed: bool,
    /// Failed reads in a row of a GPU not described yet ([`GpuTemperature::candidates`]).
    tries: u32,
}

/// Reads of a GPU not described yet whose reads fail (a driver that is not up yet, or one that does not answer
/// ADAPTERPERFDATA): the first one and four more, each after its own settle time (10, 20, 40 and 60 s, about two
/// minutes in all, longer than a driver takes to start after its device change), before it is left out as a GPU
/// that does not answer, as one that fails at the start was before item 261.
const CANDIDATE_TRIES: u32 = 5;

impl TempSlot {
    fn new(entity: EntityKey, adapter: usize) -> TempSlot {
        TempSlot {
            entity,
            adapter: Some(adapter),
            settle: Settle::default(),
            failed: false,
            tries: 0,
        }
    }

    /// Its handle is to be taken again: its last read failed, or it was not in the last enumeration.
    fn needs_handle(&self) -> bool {
        self.failed || self.adapter.is_none()
    }
}

/// What of the temperature provider's view of the adapters is out of date (the later variant includes the
/// earlier one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stale {
    No,
    /// A read failed, or a described GPU was not in the last enumeration: the handles may predate a driver
    /// reset. The adapters are enumerated again, at most every [`REINVENTORY_TICKS`] ticks; the described GPUs
    /// stay.
    Handles,
    /// A device change: the adapters are enumerated again and the set of GPUs whose driver answers is taken
    /// again.
    Set,
}

/// GPU temperature from D3DKMT `ADAPTERPERFDATA` (fallback until ADLX, sensors.md section 5.3).
///
/// Settle time (item 261, S-F01; [`super::gpu_settle`]): after a call that was slow or an enumeration that
/// failed, no D3DKMT call is made until the gate's settle time is over; after a read that failed, that GPU is not
/// read until its own settle time is over, and the other GPUs are read as before. The series not read are source
/// errors; the enumeration that was due, after the failed read or for a device change that came meanwhile, is
/// made first, before the reads, once the gate's settle time is over and no GPU settles or one that needs a new
/// handle is out of its own ([`GpuTemperature::refresh`]). A read that succeeded within its limit changes nothing:
/// the period stays 1 s.
///
/// The enumeration and the first reads at the start go through the gate as well: a provider constructed during
/// a settle time, or whose enumeration fails or is slow, describes no GPU and takes the set at the first tick
/// after the settle time. A GPU whose read fails when the set is taken (at the start or at a device change) is
/// read again under its own settle time: a described one stays described, a new one joins the set once it answers
/// ([`CANDIDATE_TRIES`]).
pub struct GpuTemperature {
    gpus: Vec<TempSlot>,
    /// GPUs of the last enumeration, not described, whose reads failed so far: read again after their own settle
    /// time, described once one answers.
    candidates: Vec<TempSlot>,
    since_inventory: u32,
    source: Box<dyn TempSource>,
    gate: &'static Gate,
    stale: Stale,
    /// The set of GPUs was taken again in a tick, after a settle time (BC-460): described again before the next.
    changed: bool,
    /// GPUs listed by the last enumeration made.
    listed: usize,
}

impl GpuTemperature {
    pub fn new() -> Result<GpuTemperature, ProviderError> {
        GpuTemperature::with(Box::<D3dkmtTemps>::default(), Gate::global())
    }

    /// The provider over `source`, with the settle time of `gate`, and the set of GPUs taken now if the gate
    /// allows it (else at the first tick after its settle time). `Unavailable` only when the enumeration was made
    /// and lists no GPU.
    fn with(
        source: Box<dyn TempSource>,
        gate: &'static Gate,
    ) -> Result<GpuTemperature, ProviderError> {
        let mut p = GpuTemperature {
            gpus: Vec::new(),
            candidates: Vec::new(),
            since_inventory: 0,
            source,
            gate,
            stale: Stale::Set,
            changed: false,
            listed: 0,
        };
        if let Some(gpus) = p.refresh() {
            p.gpus = gpus;
        } else if p.stale == Stale::No && p.listed == 0 {
            return Err(unavailable(
                ReasonCode::NotPresent,
                "no hardware render adapter".to_owned(),
            ));
        }
        Ok(p)
    }

    /// `Ok` with a described GPU; otherwise why none is described, as `Absent` (the provider is called again).
    fn status(&self) -> Result<(), ProviderError> {
        if !self.gpus.is_empty() {
            return Ok(());
        }
        let (reason, detail) = if self.stale != Stale::No {
            (ReasonCode::Transient, SETTLING.to_owned())
        } else if !self.candidates.is_empty() {
            (
                ReasonCode::Transient,
                "no GPU has answered ADAPTERPERFDATA yet; asked again after its settle time"
                    .to_owned(),
            )
        } else if self.listed == 0 {
            (
                ReasonCode::NotPresent,
                "no hardware render adapter".to_owned(),
            )
        } else {
            (
                ReasonCode::NotSupported,
                "no adapter answers ADAPTERPERFDATA".to_owned(),
            )
        };
        Err(ProviderError::Absent { reason, detail })
    }

    /// Reads the candidates out of their settle time (none once `held`: a slow call started the gate's), and
    /// returns those that answered, to be described. One that fails [`CANDIDATE_TRIES`] times in a row is left
    /// out.
    ///
    /// The candidates are read in place and sorted out after the reads: a read that panics leaves every
    /// candidate in the provider, which the runtime keeps and calls again (BC-2984).
    fn try_candidates(&mut self, held: &mut bool) -> Vec<TempSlot> {
        let (gate, source) = (self.gate, &mut self.source);
        for c in &mut self.candidates {
            let reading = match c.adapter {
                Some(adapter) if !*held && !c.settle.settling(Instant::now()) => {
                    gate.call_timed(SLOW_READ, || source.read(adapter))
                }
                _ => None,
            };
            match reading {
                Some(Ok(_)) => {
                    // A candidate is `failed` until it answers ([`GpuTemperature::refresh`]).
                    c.settle.observe(Instant::now(), true);
                    c.failed = false;
                    c.tries = 0;
                }
                Some(Err(_)) => {
                    c.settle.observe(Instant::now(), false);
                    c.tries = c.tries.saturating_add(1);
                }
                None => {}
            }
            *held = *held || gate.settling();
        }
        let joined = self.candidates.extract_if(.., |c| !c.failed).collect();
        self.candidates.retain(|c| c.tries < CANDIDATE_TRIES);
        joined
    }

    /// Enumerates the adapters again when that is due ([`Stale`]), the gate's settle time is over, and either no
    /// described GPU settles or one whose handle is to be taken again ([`TempSlot::needs_handle`]) is out of its
    /// settle time: the described GPUs then have the handles of the driver that is up now, and after a device
    /// change the set of GPUs whose driver answers is taken again. Returns that set when it differs from the
    /// described one. An enumeration that cannot be made, or fails, stays due; so does a device change whose GPUs
    /// could not all be asked (a slow call started the gate's settle time).
    ///
    /// Waiting for every GPU's settle time to be over at once could wait for good: two GPUs whose reads fail with
    /// stale handles one tick apart settle in turn, each failing again when its settle time ends, since the
    /// enumeration that would renew the handles waits for the other (BC-2978). A GPU still settling is not read
    /// by this enumeration; it takes the new handle and is read once its own settle time is over.
    fn refresh(&mut self) -> Option<Vec<TempSlot>> {
        let retake = match self.stale {
            Stale::No => return None,
            Stale::Handles if self.since_inventory < REINVENTORY_TICKS => return None,
            Stale::Handles => false,
            Stale::Set => true,
        };
        let now = Instant::now();
        let settling = |g: &TempSlot| g.settle.settling(now);
        if self.gpus.iter().any(settling)
            && !self.gpus.iter().any(|g| g.needs_handle() && !settling(g))
        {
            return None;
        }
        let (gate, source) = (self.gate, &mut self.source);
        let entities = gate.call(SLOW_INVENTORY, || source.enumerate())?.ok()?;
        self.since_inventory = 0;
        self.stale = Stale::No;
        self.listed = entities.len();
        let position = |entity: &EntityKey| entities.iter().position(|e| e == entity);
        for slot in &mut self.gpus {
            slot.adapter = position(&slot.entity);
        }
        for c in &mut self.candidates {
            c.adapter = position(&c.entity);
        }
        self.candidates.retain(|c| c.adapter.is_some());
        if !retake {
            return None;
        }
        // GPUs whose driver answers the performance-data query. One whose read fails (a driver that still
        // recovers or starts) is read again after its own settle time: a described one stays described, another
        // one is a candidate (item 261).
        let mut answering = Vec::new();
        let mut candidates = Vec::new();
        for (i, entity) in entities.into_iter().enumerate() {
            let described = self.gpus.iter().find(|g| g.entity == entity);
            let candidate = self.candidates.iter().find(|c| c.entity == entity);
            // A GPU that still settles keeps its state with its new handle, without a read.
            if let Some(held) = described.filter(|g| settling(g)) {
                answering.push(TempSlot {
                    settle: held.settle.clone(),
                    failed: held.failed,
                    ..TempSlot::new(entity, i)
                });
                continue;
            }
            if let Some(held) = candidate.filter(|c| settling(c)) {
                candidates.push(TempSlot {
                    settle: held.settle.clone(),
                    failed: true,
                    tries: held.tries,
                    ..TempSlot::new(entity, i)
                });
                continue;
            }
            // A GPU known already keeps its settle state (its back-off).
            let mut settle = described
                .or(candidate)
                .map_or_else(Settle::default, |g| g.settle.clone());
            match gate.call_timed(SLOW_READ, || source.read(i)) {
                Some(Ok(_)) => answering.push(TempSlot {
                    settle,
                    ..TempSlot::new(entity, i)
                }),
                Some(Err(_)) => {
                    settle.observe(Instant::now(), false);
                    let slot = TempSlot {
                        settle,
                        failed: true,
                        ..TempSlot::new(entity, i)
                    };
                    let tries = candidate.map_or(0, |c| c.tries).saturating_add(1);
                    if described.is_some() {
                        answering.push(slot);
                    } else if tries < CANDIDATE_TRIES {
                        candidates.push(TempSlot { tries, ..slot });
                    }
                }
                None => {
                    // The read before this one was slow: the set is taken after the settle time.
                    self.stale = Stale::Set;
                    return None;
                }
            }
        }
        self.candidates = candidates;
        let same = answering.len() == self.gpus.len()
            && answering
                .iter()
                .zip(&self.gpus)
                .all(|(new, old)| new.entity == old.entity);
        if same {
            // The same series: the GPUs take their new state (a read that failed starts its settle time).
            self.gpus = answering;
            return None;
        }
        (!answering.is_empty()).then_some(answering)
    }
}

impl Provider for GpuTemperature {
    fn source(&self) -> &str {
        SOURCE_D3DKMT
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.gpus
            .iter()
            .filter_map(|g| {
                desc(
                    "gpu.temp",
                    &g.entity,
                    SOURCE_D3DKMT,
                    Unit::Celsius,
                    TEMP_LSB,
                )
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        self.since_inventory = self.since_inventory.saturating_add(1);
        if self.gate.settling() {
            // No D3DKMT call during the settle time.
            for i in 0..self.gpus.len() {
                out.invalid(i, SampleFlags::SOURCE_ERROR);
            }
            return self.status();
        }
        // Before the reads, which then use the handles of the driver that is up now.
        let retaken = self.refresh();
        let (gate, source) = (self.gate, &mut self.source);
        // A slow call started the gate's settle time: no further call in this tick.
        let mut held = false;
        for (i, g) in self.gpus.iter_mut().enumerate() {
            let reading = match g.adapter {
                Some(adapter) if !held && !g.settle.settling(Instant::now()) => {
                    gate.call_timed(SLOW_READ, || source.read(adapter))
                }
                _ => None,
            };
            match reading {
                Some(Ok(deci)) => {
                    g.settle.observe(Instant::now(), true);
                    g.failed = false;
                    match temperature_celsius(deci) {
                        Ok(c) => out.put(i, c),
                        Err(flags) => out.invalid(i, flags),
                    }
                }
                Some(Err(_)) => {
                    // This GPU's reads stop for its settle time; the other GPUs are read.
                    g.settle.observe(Instant::now(), false);
                    g.failed = true;
                    self.stale = self.stale.max(Stale::Handles);
                    out.invalid(i, SampleFlags::SOURCE_ERROR);
                }
                None => {
                    if g.adapter.is_none() {
                        self.stale = self.stale.max(Stale::Handles);
                    }
                    out.invalid(i, SampleFlags::SOURCE_ERROR);
                }
            }
            held = held || gate.settling();
        }
        let joined = self.try_candidates(&mut held);
        // This tick was written for the set described so far; the new one is described before the next tick.
        if let Some(gpus) = retaken {
            self.gpus = gpus;
            self.changed = true;
        }
        if !joined.is_empty() {
            // After the GPUs described so far, whose series keep their positions.
            self.gpus.extend(joined);
            self.changed = true;
        }
        self.status()
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        if *event == RuntimeEvent::DeviceChange {
            // Now, or after the settle time that runs. The runtime describes again after a device change.
            self.stale = Stale::Set;
            if let Some(gpus) = self.refresh() {
                self.gpus = gpus;
            }
        }
    }

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// Builds the D3DKMT GPU temperature provider.
pub fn temperature_factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(GpuTemperature::new()?))
}

#[cfg(test)]
#[path = "gpu_place_tests.rs"]
mod place_tests;

#[cfg(test)]
#[path = "gpu_temperature_tests.rs"]
mod temperature_tests;

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_model::time::{QpcInstant, Timestamp};
    use perfy_testkit::check;
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    const VALID: u32 = 0; // PDH_CSTATUS_VALID_DATA

    fn samples(items: &[pdh::Sample]) -> pdh::Samples {
        items.iter().cloned().collect()
    }

    fn item(instance: &str, value: f64, status: u32) -> pdh::Sample {
        pdh::Sample {
            instance: instance.to_owned(),
            value,
            status,
        }
    }

    fn engine(pid: u32, luid_low: u32, eng: u32, engtype: &str) -> String {
        format!("pid_{pid}_luid_0x00000000_0x{luid_low:08X}_phys_0_eng_{eng}_engtype_{engtype}")
    }

    #[test]
    fn engine_instance_names_parse_with_spaces_in_the_type() {
        let i = parse_engine_instance(
            "pid_1234_luid_0x00000001_0x0000D1A2_phys_0_eng_12_engtype_Video Codec 0",
        )
        .unwrap();
        assert_eq!(
            i,
            EngineInstance {
                pid: 1234,
                luid: 0x0000_0001_0000_D1A2,
                phys: 0,
                engine: 12,
                engtype: "Video Codec 0".to_owned(),
            }
        );
    }

    #[test]
    fn malformed_engine_instance_names_are_rejected() {
        for bad in [
            "",
            "_Total",
            "pid_x_luid_0x0_0x1_phys_0_eng_0_engtype_3D",
            "pid_1_luid_0x0_phys_0_eng_0_engtype_3D",
            "pid_1_luid_0x0_0x1_phys_0_eng__engtype_3D",
            "pid_1_luid_00_0x1_phys_0_eng_0_engtype_3D",
            "pid_1_luid_0x123456789_0x1_phys_0_eng_0_engtype_3D",
            "pid_1_luid_0x0_0x1_phys_0_eng_0",
        ] {
            assert_eq!(parse_engine_instance(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn adapter_memory_instances_parse_and_partitions_are_rejected() {
        assert_eq!(
            parse_adapter_instance("luid_0x00000000_0x0000D1A2_phys_0"),
            Some((0xD1A2, 0))
        );
        assert_eq!(
            parse_adapter_instance("luid_0x00000000_0x0000D1A2_phys_0_part_1"),
            None
        );
        assert_eq!(parse_adapter_instance("_Total"), None);
    }

    #[test]
    fn instance_parsers_never_panic_on_arbitrary_text() {
        check("gpu-instance-names", 20_000, |rng, _| {
            let alphabet = b"pid_luxhysengtyp0123456789abcdefABCDEFX ";
            let len = rng.below(80) as usize;
            let s: String = (0..len)
                .map(|_| char::from(alphabet[rng.below(alphabet.len() as u64) as usize]))
                .collect();
            let _ = parse_engine_instance(&s);
            let _ = parse_adapter_instance(&s);
            let _ = parse_process_memory_instance(&s);
            Ok(())
        });
    }

    /// Pieces inserted into the mutated `GPU Process Memory` names: grammar words, number edges past `u32` and the
    /// 8 hexadecimal digits, signs, a partition suffix and non-ASCII text.
    const MEMORY_PIECES: &[&str] = &[
        "pid_",
        "_luid_",
        "_phys_",
        "_",
        "0x",
        "0X",
        "0x00000000",
        "0xFFFFFFFF",
        "0x100000000",
        "4294967295",
        "4294967296",
        "18446744073709551616",
        "-1",
        "+1",
        "_part_1",
        " ",
        "\u{FFFD}",
        "\u{e9}",
        "",
    ];

    /// A valid `GPU Process Memory` instance name, then zero to four mutations: a character replaced, removed or
    /// doubled, a piece inserted, or a cut.
    fn process_memory_name(g: &mut perfy_testkit::Rng) -> String {
        let mut name: Vec<char> = format!(
            "pid_{}_luid_0x{:08X}_0x{:08X}_phys_{}",
            g.below(70_000),
            u32::from(g.chance(0.1)),
            g.below(1 << 32),
            u32::from(g.chance(0.1))
        )
        .chars()
        .collect();
        for _ in 0..g.below(5) {
            let at = g.below(name.len() as u64 + 1) as usize;
            match g.below(5) {
                0 if at < name.len() => {
                    name[at] = char::from(b"0_x9AFz -"[g.below(9) as usize]);
                }
                1 if at < name.len() => {
                    name.remove(at);
                }
                2 if at < name.len() => {
                    let c = name[at];
                    name.insert(at, c);
                }
                3 => {
                    let piece = MEMORY_PIECES[g.below(MEMORY_PIECES.len() as u64) as usize];
                    for (k, c) in piece.chars().enumerate() {
                        name.insert(at + k, c);
                    }
                }
                _ => name.truncate(at),
            }
        }
        name.into_iter().collect()
    }

    /// SG6D-F03 (TM-15): runs the `GPU Process Memory` name campaign; returns the names accepted and refused. A
    /// panic of the parser or of `top_process_memory`, an accepted name outside the grammar or that does not
    /// parse back to the same fields from its canonical form, or a kept process with PID 0, no memory or beyond
    /// the cut fails the case with its replay seed.
    fn process_memory_campaign(label: &str, cases: u64) -> (u64, u64) {
        let (mut accepted, mut refused) = (0u64, 0u64);
        check(label, cases, |g, _| {
            let name = process_memory_name(g);
            let parsed = std::panic::catch_unwind(|| parse_process_memory_instance(&name))
                .map_err(|_| format!("the parser panicked on {name:?}"))?;
            match parsed {
                Some((pid, luid, phys)) => {
                    accepted += 1;
                    if !(name.starts_with("pid_")
                        && name.contains("_luid_")
                        && name.contains("_phys_"))
                    {
                        return Err(format!("{name:?} is outside the grammar"));
                    }
                    let canonical = format!(
                        "pid_{pid}_luid_0x{:08X}_0x{:08X}_phys_{phys}",
                        luid >> 32,
                        luid & 0xFFFF_FFFF
                    );
                    if parse_process_memory_instance(&canonical) != Some((pid, luid, phys)) {
                        return Err(format!("{name:?} and {canonical:?} differ"));
                    }
                }
                None => refused += 1,
            }
            let items = [item(&name, g.unit_f64() * 2e10 - 1e9, VALID)];
            let top = std::panic::catch_unwind(|| {
                top_process_memory(&samples(&items), &samples(&items), 2)
            })
            .map_err(|_| format!("top_process_memory panicked on {name:?}"))?;
            match top
                .values()
                .find(|list| list.len() > 2 || list.iter().any(|p| p.pid == 0 || p.total() <= 0.0))
            {
                Some(list) => Err(format!("{name:?} kept {list:?}")),
                None => Ok(()),
            }
        });
        (accepted, refused)
    }

    /// SG6D-F03: mutated process-memory instance names never panic and are accepted only in the grammar; the guard
    /// keeps the campaign from holding vacuously (names are accepted and names are refused).
    #[test]
    fn mutated_process_memory_names_never_panic() {
        let (accepted, refused) = process_memory_campaign("gpu_process_memory_names", 50_000);
        assert!(accepted > 5_000 && refused > 5_000, "{accepted} {refused}");
    }

    /// SG6D-F03 (TM-15, testing.md: at least 10^6 cases per parser in the slow tier).
    #[test]
    fn slow_process_memory_names_never_panic_in_a_million_cases() {
        let (accepted, refused) =
            process_memory_campaign("gpu_process_memory_names_slow", 1_000_000);
        assert!(
            accepted > 100_000 && refused > 100_000,
            "{accepted} {refused}"
        );
    }

    #[test]
    fn engine_types_of_three_vendors_map_to_classes() {
        use EngineClass::*;
        for (name, class) in [
            ("3D", ThreeD),
            ("High Priority 3D", ThreeD),
            ("Graphics_1", ThreeD),
            ("Compute 0", Compute),
            ("Compute_1", Compute),
            ("High Priority Compute", Compute),
            ("Cuda", Compute),
            ("Copy", Copy),
            ("Video Codec 0", VideoCodec),
            ("Video Codec Engine", VideoCodec),
            ("Video Decode 1", VideoCodec),
            ("VideoDecode", VideoCodec),
            ("VideoEncode", VideoCodec),
            ("Video Encode", VideoCodec),
            ("Video JPEG 0", Other),
            ("Video Processing", Other),
            ("Security 1", Other),
            ("Timer 0", Other),
            ("", Other),
        ] {
            assert_eq!(EngineClass::classify(name), class, "{name:?}");
        }
    }

    #[test]
    fn engines_are_summed_over_processes_and_reduced_to_the_busiest_per_class() {
        let items = [
            item(&engine(10, 1, 0, "3D"), 30.0, VALID),
            item(&engine(11, 1, 0, "3D"), 25.0, VALID),
            item(&engine(10, 1, 1, "High Priority 3D"), 5.0, VALID),
            item(&engine(10, 1, 4, "Compute 0"), 20.0, VALID),
            item(&engine(10, 1, 5, "Compute 1"), 70.0, VALID),
            item(&engine(12, 1, 9, "Video Decode 1"), 12.0, VALID),
            item(&engine(12, 1, 10, "Timer 0"), 1.0, VALID),
        ];
        let agg = aggregate_engines(&samples(&items));
        let AdapterUtil::Value {
            busiest, classes, ..
        } = agg[&1]
        else {
            panic!("expected a value");
        };
        assert!((busiest - 0.70).abs() < 1e-12);
        let expected = [0.55, 0.70, 0.0, 0.12, 0.01];
        for (got, want) in classes.iter().zip(expected) {
            assert!((got - want).abs() < 1e-12, "{classes:?}");
        }
    }

    #[test]
    fn invalid_items_are_skipped_and_an_adapter_without_valid_items_is_invalid() {
        let invalid = pdh::PDH_CSTATUS_INVALID_DATA;
        let items = [
            item(&engine(10, 1, 0, "3D"), 99.0, invalid),
            item(&engine(11, 1, 0, "3D"), 10.0, VALID),
            item(&engine(10, 2, 0, "3D"), 50.0, invalid),
            item(&engine(10, 3, 0, "3D"), f64::NAN, VALID),
            item("_Total", 100.0, VALID),
        ];
        let agg = aggregate_engines(&samples(&items));
        let AdapterUtil::Value { busiest, .. } = agg[&1] else {
            panic!("expected a value");
        };
        assert!(
            (busiest - 0.10).abs() < 1e-12,
            "the invalid 99 % is ignored"
        );
        assert_eq!(agg[&2], AdapterUtil::Invalid);
        assert_eq!(agg[&3], AdapterUtil::Invalid);
        assert_eq!(agg.len(), 3);
    }

    #[test]
    fn other_physical_adapters_are_not_counted() {
        let items = [item(
            "pid_1_luid_0x00000000_0x00000001_phys_1_eng_0_engtype_3D",
            40.0,
            VALID,
        )];
        assert!(aggregate_engines(&samples(&items)).is_empty());
    }

    #[test]
    fn utilisation_is_clamped_and_flagged_only_beyond_the_tolerance() {
        assert_eq!(clamp_ratio(1.015), (1.0, SampleFlags::NONE));
        // Beyond the tolerance but plausible: clamped and flagged, as before DEC-125 (R27-F02).
        assert_eq!(clamp_ratio(1.04), (1.0, SampleFlags::CLAMPED));
        assert_eq!(clamp_ratio(-0.04), (0.0, SampleFlags::CLAMPED));
        // Outside the plausible range: kept for the runtime's plausibility check.
        assert_eq!(clamp_ratio(1.5), (1.5, SampleFlags::NONE));
        assert_eq!(clamp_ratio(-0.5), (-0.5, SampleFlags::NONE));
        assert_eq!(clamp_ratio(0.25), (0.25, SampleFlags::NONE));
    }

    /// Regression (BC-3144): the video codec node of an AMD card with two media units read 196 % for one process under
    /// a saturated encode, and the reading was kept as read for the runtime, which flags it IMPLAUSIBLE: the classifier
    /// lost `gpu.util.video_codec` and PDH's `gpu.util` in exactly those seconds. It is a saturated engine: clamped to 1
    /// and flagged CLAMPED, for the class and for the adapter's busiest engine; the other classes keep one engine's
    /// range, and a reading above the codec's bound, a NaN or an infinity stays implausible.
    #[test]
    fn a_video_codec_node_above_one_engines_time_is_a_saturated_engine() {
        let codec = EngineClass::VideoCodec;
        assert_eq!(
            clamp_engine_ratio(codec, 1.966, 1),
            (1.0, SampleFlags::CLAMPED)
        );
        assert_eq!(
            clamp_engine_ratio(codec, 0.88, 1),
            (0.88, SampleFlags::NONE)
        );
        assert_eq!(
            clamp_engine_ratio(codec, 4.05, 1),
            (1.0, SampleFlags::CLAMPED)
        );
        assert_eq!(clamp_engine_ratio(codec, 4.2, 1), (4.2, SampleFlags::NONE));
        assert_eq!(
            clamp_engine_ratio(codec, -0.5, 1),
            (-0.5, SampleFlags::NONE)
        );
        assert!(clamp_engine_ratio(codec, f64::NAN, 1).0.is_nan());
        assert_eq!(
            clamp_engine_ratio(codec, f64::INFINITY, 1),
            (f64::INFINITY, SampleFlags::NONE)
        );
        for other in [
            EngineClass::ThreeD,
            EngineClass::Compute,
            EngineClass::Copy,
            EngineClass::Other,
        ] {
            assert_eq!(
                clamp_engine_ratio(other, 1.966, 1),
                (1.966, SampleFlags::NONE)
            );
            assert_eq!(
                clamp_engine_ratio(other, 1.04, 1),
                (1.0, SampleFlags::CLAMPED)
            );
            assert_eq!(clamp_engine_ratio(other, 0.5, 1), (0.5, SampleFlags::NONE));
        }
        // The adapter's busiest engine is the codec node: judged by the codec's range.
        let encode = [
            item(&engine(4, 0x10, 0, "3D"), 1.3, VALID),
            item(&engine(4, 0x10, 7, "Video Codec Engine"), 196.6, VALID),
        ];
        let Some(AdapterUtil::Value {
            busiest,
            classes,
            units,
        }) = aggregate_engines(&samples(&encode)).get(&0x10).copied()
        else {
            panic!("one adapter");
        };
        assert_eq!(busiest_class(busiest, &classes), EngineClass::VideoCodec);
        assert_eq!(
            judge_busiest(busiest, &classes, &units),
            (1.0, SampleFlags::CLAMPED)
        );
        // A 3D engine at 150 % is not a codec node: still implausible as the busiest engine.
        let garbage = [
            item(&engine(4, 0x10, 0, "3D"), 150.0, VALID),
            item(&engine(4, 0x10, 7, "Video Codec Engine"), 120.0, VALID),
        ];
        let Some(AdapterUtil::Value {
            busiest,
            classes,
            units,
        }) = aggregate_engines(&samples(&garbage)).get(&0x10).copied()
        else {
            panic!("one adapter");
        };
        assert_eq!(busiest_class(busiest, &classes), EngineClass::ThreeD);
        assert_eq!(
            judge_busiest(busiest, &classes, &units),
            (1.5, SampleFlags::NONE)
        );
        assert_eq!(busiest_class(0.0, &[0.0; 5]), EngineClass::ThreeD);
    }

    /// The adapter's `gpu.util` and per-class readings for `items`, as `write_tick` judges them.
    fn judged(items: &[pdh::Sample], luid: u64) -> ((f64, SampleFlags), Vec<(f64, SampleFlags)>) {
        let Some(AdapterUtil::Value {
            busiest,
            classes,
            units,
        }) = aggregate_engines(&samples(items)).get(&luid).copied()
        else {
            panic!("one adapter");
        };
        let per_class = classes
            .iter()
            .zip(EngineClass::ALL)
            .zip(units)
            .map(|((&v, class), n)| clamp_engine_ratio(class, v, n))
            .collect();
        (judge_busiest(busiest, &classes, &units), per_class)
    }

    /// Regression (BC-3242): two processes on one 3D engine at once, 90 % and 74 %, summed to 164 %, which was left
    /// implausible (a test PC read GPU Load 163.9 %). The engine is saturated: 100 % flagged CLAMPED, as Task Manager
    /// caps an engine at 100 %. Before item 433 the sum was judged against one engine's range and kept as read.
    #[test]
    fn processes_sharing_one_engine_saturate_it_instead_of_reading_above_100_percent() {
        let items = [
            item(&engine(10, 0x20, 0, "3D"), 90.0, VALID),
            item(&engine(11, 0x20, 0, "3D"), 73.9, VALID),
        ];
        let (util, classes) = judged(&items, 0x20);
        assert_eq!(util, (1.0, SampleFlags::CLAMPED));
        assert_eq!(classes[0], (1.0, SampleFlags::CLAMPED));
        // Two processes that do not saturate the engine are read as they are.
        let items = [
            item(&engine(10, 0x20, 0, "3D"), 30.0, VALID),
            item(&engine(11, 0x20, 0, "3D"), 25.0, VALID),
        ];
        let (util, _) = judged(&items, 0x20);
        assert!((util.0 - 0.55).abs() < 1e-12);
        assert_eq!(util.1, SampleFlags::NONE);
    }

    #[test]
    fn a_sum_above_the_contributors_one_engine_maxima_or_one_process_above_one_engine_stays_implausible()
     {
        // One process alone at 163 %.
        let alone = [item(&engine(10, 0x20, 0, "3D"), 163.0, VALID)];
        assert_eq!(judged(&alone, 0x20).0, (1.63, SampleFlags::NONE));
        // A second, idle process does not make it plausible: the one reading is above one engine's maximum.
        let with_idle = [
            item(&engine(10, 0x20, 0, "3D"), 163.0, VALID),
            item(&engine(11, 0x20, 0, "3D"), 1.0, VALID),
        ];
        let (util, classes) = judged(&with_idle, 0x20);
        assert_eq!(util.1, SampleFlags::NONE);
        assert!(util.0 > 1.6, "kept as read: {util:?}");
        assert_eq!(classes[0].1, SampleFlags::NONE);
        // Two processes above two engines' time.
        let over = [
            item(&engine(10, 0x20, 0, "3D"), 104.0, VALID),
            item(&engine(11, 0x20, 0, "3D"), 105.0, VALID),
        ];
        let (util, _) = judged(&over, 0x20);
        assert_eq!(
            util.1,
            SampleFlags::CLAMPED,
            "just inside two engines of time"
        );
        let over = [
            item(&engine(10, 0x20, 0, "3D"), 104.0, VALID),
            item(&engine(11, 0x20, 0, "3D"), 107.0, VALID),
        ];
        let (v, f) = judged(&over, 0x20).0;
        assert!(
            (v - 2.11).abs() < 1e-9 && f == SampleFlags::NONE,
            "{v} {f:?}"
        );
        // Processes on different engines are not summed: each engine has its own contributors.
        let apart = [
            item(&engine(10, 0x20, 0, "3D"), 90.0, VALID),
            item(&engine(11, 0x20, 1, "3D"), 74.0, VALID),
        ];
        assert_eq!(judged(&apart, 0x20).0, (0.9, SampleFlags::NONE));
    }

    /// BC-3144 inside the same rule: the codec node of one process keeps its bound of 4 units' time, and processes
    /// sharing the node add up to that bound per contributor.
    #[test]
    fn the_video_codec_rule_holds_for_one_and_for_several_contributors() {
        let one = [item(
            &engine(4, 0x30, 7, "Video Codec Engine"),
            196.6,
            VALID,
        )];
        assert_eq!(judged(&one, 0x30).0, (1.0, SampleFlags::CLAMPED));
        let over = [item(
            &engine(4, 0x30, 7, "Video Codec Engine"),
            420.0,
            VALID,
        )];
        assert_eq!(judged(&over, 0x30).0.1, SampleFlags::NONE);
        let two = [
            item(&engine(4, 0x30, 7, "Video Codec Engine"), 300.0, VALID),
            item(&engine(5, 0x30, 7, "Video Codec Engine"), 300.0, VALID),
        ];
        assert_eq!(judged(&two, 0x30).0, (1.0, SampleFlags::CLAMPED));
    }

    #[test]
    fn every_class_is_judged_by_its_own_contributors() {
        let items = [
            item(&engine(10, 0x40, 0, "3D"), 60.0, VALID),
            item(&engine(11, 0x40, 0, "3D"), 60.0, VALID),
            item(&engine(10, 0x40, 4, "Compute 0"), 160.0, VALID),
            item(&engine(12, 0x40, 9, "Copy 0"), 40.0, VALID),
            item(&engine(13, 0x40, 9, "Copy 0"), 50.0, VALID),
        ];
        let (util, classes) = judged(&items, 0x40);
        assert_eq!(classes[0], (1.0, SampleFlags::CLAMPED), "3D, two processes");
        assert_eq!(classes[1], (1.6, SampleFlags::NONE), "compute, one process");
        assert_eq!(classes[2].1, SampleFlags::NONE);
        assert!((classes[2].0 - 0.9).abs() < 1e-12);
        // The busiest engine is the compute one: one contributor above one engine's time.
        assert_eq!(util, (1.6, SampleFlags::NONE));
    }

    #[test]
    fn adapter_memory_skips_invalid_negative_and_partition_items() {
        let items = [
            item("luid_0x00000000_0x00000001_phys_0", 2.0e9, VALID),
            item("luid_0x00000000_0x00000002_phys_0", -1.0, VALID),
            item("luid_0x00000000_0x00000003_phys_0", 5.0, 0xC000_0BBA),
            item("luid_0x00000000_0x00000004_phys_0_part_0", 5.0, VALID),
        ];
        let b = adapter_bytes(&samples(&items));
        assert_eq!(b.len(), 1);
        assert_eq!(b[&1], 2.0e9);
    }

    #[test]
    fn temperature_sentinel_and_implausible_values_are_not_measurements() {
        assert_eq!(temperature_celsius(0), Err(SampleFlags::NONE));
        assert_eq!(temperature_celsius(2000), Ok(200.0));
        assert_eq!(
            temperature_celsius(65_535),
            Ok(6553.5),
            "kept for the plausibility check"
        );
        assert_eq!(temperature_celsius(456), Ok(45.6));
    }

    /// Regression (BC-04): a new LUID with the same PnP key maps to the same entity; a vanished GPU maps to
    /// nothing, and a new GPU is not adopted silently.
    #[test]
    fn a_new_luid_with_the_same_pnp_key_keeps_the_entity() {
        let a = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550\6&1&0&0").unwrap();
        let b = EntityKey::gpu(r"PCI\VEN_1002&DEV_13C0\3&2&0&0").unwrap();
        let c = EntityKey::gpu(r"PCI\VEN_10DE&DEV_2684\4&3&0&0").unwrap();
        let found = [(c, 0x77), (a.clone(), 0x99)];
        assert_eq!(remap_luids(&[a, b], &found), vec![Some(0x99), None]);
    }

    /// Regression (BC-08): engine classes an adapter does not have read 0 forever. Only classes with an engine
    /// instance on physical adapter 0 are described.
    #[test]
    fn classes_present_come_from_engine_instance_names() {
        let names = [
            engine(4, 0x10, 0, "3D"),
            engine(8, 0x10, 1, "Copy"),
            engine(8, 0x10, 2, "Video Decode 1"),
            engine(4, 0x20, 0, "3D"),
            "pid_4_luid_0x00000000_0x00000030_phys_1_eng_0_engtype_Compute 0".to_owned(),
            "garbage".to_owned(),
        ];
        let c = classes_present(names.iter().map(String::as_str));
        assert_eq!(c[&0x10], [true, false, true, true, false]);
        assert_eq!(c[&0x20], [true, false, false, false, false]);
        assert!(!c.contains_key(&0x30), "physical adapter 1 is not counted");
    }

    #[test]
    fn layout_skips_absent_classes_and_numbers_series_in_order() {
        let l = layout(&[[true, false, true, true, false], [true; 5]]);
        assert_eq!(
            l[0],
            [
                Some(0),
                Some(1),
                None,
                Some(2),
                Some(3),
                None,
                Some(4),
                Some(5),
                Some(6),
                Some(7),
                Some(8),
                Some(9),
                Some(10),
                Some(11),
                Some(12)
            ]
        );
        assert_eq!(l[1][UTIL], Some(13));
        assert_eq!(l[1][SHARED], Some(20));
        assert_eq!(l[1][PER_GPU - 1], Some(27));
        assert_eq!(l[1][UNATTRIBUTED], l[1][PER_GPU - 1]);
    }

    fn process_memory(pid: u32, luid_low: u32) -> String {
        format!("pid_{pid}_luid_0x00000000_0x{luid_low:08X}_phys_0")
    }

    #[test]
    fn process_memory_instance_names_parse() {
        assert_eq!(
            parse_process_memory_instance("pid_11868_luid_0x00000000_0x00016E98_phys_0"),
            Some((11868, 0x16E98, 0))
        );
        for bad in [
            "",
            "_Total",
            "pid__luid_0x0_0x1_phys_0",
            "pid_1_luid_0x0_phys_0",
            "pid_1_luid_0x0_0x1",
            "pid_1_luid_0x0_0x1_phys_x",
            "luid_0x00000000_0x00000001_phys_0",
        ] {
            assert_eq!(parse_process_memory_instance(bad), None, "{bad:?}");
        }
    }

    /// AI.1: the two processes with the most GPU memory per adapter, local and non-local joined per PID.
    #[test]
    fn the_two_processes_with_the_most_gpu_memory_are_kept_per_adapter() {
        let invalid = pdh::PDH_CSTATUS_INVALID_DATA;
        let dedicated = [
            item(&process_memory(40, 1), 15.1e9, VALID),
            item(&process_memory(41, 1), 2.0e9, VALID),
            item(&process_memory(42, 1), 0.5e9, VALID),
            item(&process_memory(43, 1), 99e9, invalid),
            item(&process_memory(0, 1), 9e9, VALID),
            item(&process_memory(44, 2), 0.1e9, VALID),
            item(&process_memory(45, 2), 0.0, VALID),
            item("pid_46_luid_0x00000000_0x00000001_phys_1", 50e9, VALID),
            item("garbage", 1.0, VALID),
        ];
        let shared = [
            item(&process_memory(40, 1), 6.3e9, VALID),
            item(&process_memory(42, 1), 2.0e9, VALID),
            item(&process_memory(44, 2), 1.5e9, VALID),
            item(&process_memory(41, 1), f64::NAN, VALID),
            item(&process_memory(41, 1), -1.0, VALID),
        ];
        let top = top_process_memory(&samples(&dedicated), &samples(&shared), 2);
        let pm = |pid, local, non_local| ProcessMemory {
            pid,
            local,
            non_local,
        };
        assert_eq!(top[&1], [pm(40, 15.1e9, 6.3e9), pm(42, 0.5e9, 2.0e9)]);
        assert_eq!(
            top[&2],
            [pm(44, 0.1e9, 1.5e9)],
            "a process without memory is left out"
        );
        assert_eq!(top.len(), 2);
    }

    #[test]
    fn process_memory_ties_go_to_the_lower_pid_and_long_names_are_skipped() {
        // Valid in the grammar (leading zeros), but longer than the cap.
        let long = format!("pid_{}7_luid_0x00000000_0x00000001_phys_0", "0".repeat(200));
        let dedicated = [
            item(&process_memory(9, 1), 1e9, VALID),
            item(&process_memory(8, 1), 1e9, VALID),
            item(&long, 5e9, VALID),
        ];
        let top = top_process_memory(&samples(&dedicated), &pdh::Samples::new(), 2);
        let pids: Vec<u32> = top[&1].iter().map(|p| p.pid).collect();
        assert_eq!(pids, [8, 9]);
    }

    fn adapters(pairs: &[(u64, f64)]) -> HashMap<u64, f64> {
        pairs.iter().copied().collect()
    }

    /// Item 434 (BC-3243): the remainder is the adapter's dedicated usage minus the dedicated usage of every process,
    /// not of the two largest, and each adapter has its own.
    #[test]
    fn the_unattributed_bytes_are_the_adapter_usage_minus_every_process() {
        let procs = [
            item(&process_memory(40, 1), 4.0e9, VALID),
            item(&process_memory(41, 1), 3.0e9, VALID),
            item(&process_memory(42, 1), 2.0e9, VALID),
            item(&process_memory(43, 1), 1.0e9, VALID),
            item(&process_memory(44, 2), 0.5e9, VALID),
        ];
        let rest = unattributed_bytes(&adapters(&[(1, 23.5e9), (2, 1.0e9)]), &samples(&procs));
        assert_eq!(
            rest[&1], 13.5e9,
            "10 GB held by four processes, not 7 GB by the top two"
        );
        assert_eq!(rest[&2], 0.5e9);
        assert_eq!(rest.len(), 2);
    }

    #[test]
    fn the_unattributed_bytes_are_floored_at_zero() {
        // Memory shared between processes is counted in each of them: the processes can hold more than the adapter.
        let procs = [
            item(&process_memory(40, 1), 3.0e9, VALID),
            item(&process_memory(41, 1), 3.0e9, VALID),
        ];
        let rest = unattributed_bytes(&adapters(&[(1, 4.0e9)]), &samples(&procs));
        assert_eq!(rest[&1], 0.0);
        let rest = unattributed_bytes(&adapters(&[(1, 0.0)]), &samples(&procs));
        assert_eq!(rest[&1], 0.0);
    }

    /// Failure isolation: a collection without any process instance is no reading of the processes, so no value is
    /// written (the series gets a source error), not the whole usage of the adapter.
    #[test]
    fn no_process_instance_gives_no_unattributed_value() {
        let none = pdh::Samples::new();
        assert!(unattributed_bytes(&adapters(&[(1, 23.5e9)]), &none).is_empty());
        // Instances that are all unusable are no reading either.
        let invalid = pdh::PDH_CSTATUS_INVALID_DATA;
        let unusable = [
            item(&process_memory(40, 1), 1.0e9, invalid),
            item(&process_memory(41, 1), f64::NAN, VALID),
            item(&process_memory(42, 1), -1.0, VALID),
            item("_Total", 1.0e9, VALID),
            item("pid_43_luid_0x00000000_0x00000001_phys_1", 1.0e9, VALID),
        ];
        assert!(unattributed_bytes(&adapters(&[(1, 23.5e9)]), &samples(&unusable)).is_empty());
    }

    /// An adapter that no process instance names holds all of its usage unattributed while other adapters have
    /// instances; an adapter missing from the adapter memory counter has no value.
    #[test]
    fn an_adapter_absent_from_the_process_counters_has_all_its_usage_unattributed() {
        let procs = [item(&process_memory(44, 2), 0.5e9, VALID)];
        let rest = unattributed_bytes(&adapters(&[(1, 2.0e9), (2, 1.0e9)]), &samples(&procs));
        assert_eq!(rest[&1], 2.0e9);
        assert_eq!(rest[&2], 0.5e9);
        assert!(
            !unattributed_bytes(&adapters(&[(2, 1.0e9)]), &samples(&procs)).contains_key(&1),
            "an adapter without a dedicated usage has no value"
        );
    }

    #[test]
    fn the_unattributed_sum_never_overflows_or_panics() {
        let procs = [
            item(&process_memory(40, 1), f64::MAX, VALID),
            item(&process_memory(41, 1), f64::MAX, VALID),
        ];
        let rest = unattributed_bytes(&adapters(&[(1, 1.0e9)]), &samples(&procs));
        assert_eq!(rest[&1], 0.0);
    }

    // --- os and hw tests -------------------------------------------------------------------------------

    fn ctx(start: Instant) -> TickCtx {
        TickCtx {
            tick: Timestamp::from_secs(0),
            qpc: QpcInstant(start.elapsed().as_nanos() as u64),
            qpc_frequency: 1_000_000_000,
        }
    }

    fn check_entries(p: &dyn Provider, out: &FrameWriter) {
        let n = p.describe().len();
        let mut seen = HashSet::new();
        for &(i, v, _) in out.entries() {
            assert!(i < n, "index {i} outside describe()");
            assert!(seen.insert(i), "index {i} written twice");
            if let Some(v) = v {
                assert!(v.is_finite());
            }
        }
        assert_eq!(seen.len(), n, "every series gets an entry");
    }

    fn unique_keys(descs: &[SeriesDesc]) {
        let keys: HashSet<_> = descs.iter().map(|d| d.key.clone()).collect();
        assert_eq!(keys.len(), descs.len());
    }

    /// R24-F04: both `GPU Process Memory` counters are accepted here, so the provider reads the pair.
    #[test]
    fn os_the_process_memory_counters_are_added_as_a_pair() {
        assert!(process_memory_accepted());
        let mut q = pdh::Query::open().unwrap();
        assert!(process_memory_counters(&mut q).is_some());
    }

    /// The entries of `metric` (one per GPU) in a frame of `p`.
    fn entries_of(p: &GpuPdh, out: &FrameWriter, metric: &str) -> Vec<(Option<f64>, SampleFlags)> {
        p.describe()
            .iter()
            .enumerate()
            .filter(|(_, d)| d.key.metric.as_str() == metric)
            .filter_map(|(n, _)| out.entries().iter().find(|e| e.0 == n))
            .map(|&(_, v, f)| (v, f))
            .collect()
    }

    /// Item 434, failure isolation: with the dedicated counter of the processes (or all the process counters) absent,
    /// `gpu.vram.unattributed` has no value (a source error) and the adapter's dedicated usage, the shared usage and
    /// the per-process series are still written; with them, the remainder never exceeds the adapter's usage.
    #[test]
    fn os_the_unattributed_series_has_no_value_without_its_counter_and_the_rest_is_written() {
        let Ok(mut full) = GpuPdh::build(true, EngineReader::private) else {
            return; // No hardware GPU.
        };
        let Ok(mut without_dedicated) = GpuPdh::build(true, EngineReader::private) else {
            return;
        };
        if full.process_dedicated.is_none() {
            return; // PDH of this Windows has no such counter: the series is a source error everywhere.
        }
        without_dedicated.process_dedicated = None;
        let Ok(mut without_any) = GpuPdh::build(false, EngineReader::private) else {
            return;
        };
        let start = Instant::now();
        let mut frames = Vec::new();
        for p in [&mut full, &mut without_dedicated, &mut without_any] {
            let mut out = FrameWriter::new();
            p.sample(&ctx(start), &mut out).unwrap();
            std::thread::sleep(Duration::from_millis(250));
            out.clear();
            p.sample(&ctx(start), &mut out).unwrap();
            check_entries(p, &out);
            frames.push(out);
        }
        let [a, b, c] = &frames[..] else { return };
        for (p, out, has_counter) in [
            (&full, a, true),
            (&without_dedicated, b, false),
            (&without_any, c, false),
        ] {
            let dedicated = entries_of(p, out, "gpu.vram.dedicated");
            let rest = entries_of(p, out, "gpu.vram.unattributed");
            assert_eq!(rest.len(), dedicated.len(), "one remainder per GPU");
            assert!(
                dedicated.iter().all(|(v, _)| v.is_some()),
                "the usage is written"
            );
            assert!(
                entries_of(p, out, "gpu.vram.shared")
                    .iter()
                    .all(|(v, _)| v.is_some())
            );
            for ((d, _), (r, flags)) in dedicated.iter().zip(&rest) {
                if has_counter {
                    // The counter is accepted on this PC and processes exist: a value, at most the adapter usage.
                    let (Some(d), Some(r)) = (d, r) else {
                        panic!("no remainder: {d:?} {r:?} {flags:?}");
                    };
                    assert!(*r >= 0.0 && r <= d, "{r} of {d}");
                } else {
                    assert!(r.is_none() && *flags == SampleFlags::SOURCE_ERROR);
                }
            }
        }
        assert!(
            without_any.process_memory.is_none() && without_dedicated.process_memory.is_some(),
            "the per-process counters are independent of the dedicated one"
        );
    }

    /// Item 261: a device change that comes during a settle time of the D3DKMT calls makes no enumeration, in
    /// the event and in the ticks within the settle time; it stays to be taken.
    #[test]
    fn os_the_pdh_provider_defers_a_device_change_during_a_settle_time() {
        let Ok(mut p) = GpuPdh::new() else {
            return; // No hardware GPU.
        };
        // Starts a settle time of the process's gate (this test runs in a process of its own).
        let started: Option<Result<(), perfy_win::Error>> = Gate::global()
            .call(SLOW_INVENTORY, || {
                Err(perfy_win::Error::Timeout { api: "test" })
            });
        assert!(started.is_some() && Gate::global().settling());
        p.on_event(&RuntimeEvent::DeviceChange);
        let after_event = p.adopt_due;
        let mut out = FrameWriter::new();
        p.sample(&ctx(Instant::now()), &mut out).unwrap();
        assert_eq!(
            (after_event, p.adopt_due),
            (true, true),
            "no enumeration in the event nor in a tick within the settle time"
        );
    }

    #[test]
    fn os_pdh_provider_samples_twice_with_an_invalid_first_rate() {
        let mut p = match GpuPdh::new() {
            Ok(p) => p,
            // A PC with only the Basic Render Driver (VM) has no hardware GPU.
            Err(ProviderError::Unavailable { reason, .. }) => {
                assert_eq!(reason, ReasonCode::NotPresent);
                return;
            }
            Err(e) => panic!("{e}"),
        };
        let descs = p.describe();
        let positions = |ks: std::ops::Range<usize>| -> HashSet<usize> {
            p.gpus
                .iter()
                .flat_map(|g| ks.clone().filter_map(|k| g.at(k)))
                .collect()
        };
        let rates = positions(UTIL..DEDICATED);
        assert_eq!(descs.len(), positions(0..PER_GPU).len());
        assert!(descs.iter().all(|d| d.key.entity.kind() == "gpu"));
        unique_keys(&descs);
        let start = Instant::now();
        let mut out = FrameWriter::new();
        p.sample(&ctx(start), &mut out).unwrap();
        check_entries(&p, &out);
        for &(i, v, f) in out.entries() {
            if rates.contains(&i) {
                assert!(
                    v.is_none() && f == SampleFlags::RESET,
                    "first rate is invalid"
                );
            }
        }
        std::thread::sleep(Duration::from_millis(250));
        out.clear();
        p.sample(&ctx(start), &mut out).unwrap();
        check_entries(&p, &out);
        for &(i, v, _) in out.entries() {
            if let Some(v) = v {
                if rates.contains(&i) {
                    // DEC-125: a reading outside the plausible range is kept as read for the runtime's
                    // plausibility check (PDH can exceed it over a short interval under load; BC-1160).
                    let implausible = !perfy_model::metrics::plausible_range("gpu.util")
                        .is_some_and(|r| r.contains(v));
                    assert!((0.0..=1.0).contains(&v) || implausible, "{v}");
                } else {
                    assert!(v >= 0.0);
                }
            }
        }
    }

    #[test]
    fn os_temperature_provider_reports_plausible_values_or_is_unavailable() {
        let mut p = match GpuTemperature::new() {
            Ok(p) => p,
            Err(ProviderError::Unavailable { .. }) => return,
            Err(e) => panic!("{e}"),
        };
        unique_keys(&p.describe());
        let start = Instant::now();
        for _ in 0..2 {
            let mut out = FrameWriter::new();
            p.sample(&ctx(start), &mut out).unwrap();
            check_entries(&p, &out);
            for &(_, v, _) in out.entries() {
                if let Some(v) = v {
                    assert!((0.0..=150.0).contains(&v));
                }
            }
        }
    }

    /// Regression (BC-04): both GPU providers key a GPU by its bare PnP instance id (enumerator, device
    /// id, instance id; sensors.md section 15), never by the registry subkey the PnP key query returns,
    /// and the temperature provider's entities are a subset of the PDH provider's.
    #[test]
    fn os_both_gpu_providers_use_the_same_pnp_instance_id_entities() {
        let Ok(pdh) = GpuPdh::new() else { return };
        let pdh_entities: HashSet<EntityKey> =
            pdh.describe().into_iter().map(|d| d.key.entity).collect();
        for e in &pdh_entities {
            let id = e.as_str().strip_prefix("gpu/").unwrap();
            assert_eq!(id.split('\\').count(), 3, "PnP instance id form");
            assert_eq!(id, id.to_ascii_uppercase(), "upper case");
            assert!(!id.contains('%'), "no escaped character (no subkey name)");
        }
        let Ok(temp) = GpuTemperature::new() else {
            return;
        };
        let temp_entities: HashSet<EntityKey> =
            temp.describe().into_iter().map(|d| d.key.entity).collect();
        assert!(!temp_entities.is_empty());
        assert!(temp_entities.is_subset(&pdh_entities));
    }

    fn mean_sample_ms(p: &mut dyn Provider, n: u32) -> f64 {
        let start = Instant::now();
        let mut out = FrameWriter::new();
        p.sample(&ctx(start), &mut out).unwrap();
        let mut total = Duration::ZERO;
        for _ in 0..n {
            std::thread::sleep(Duration::from_millis(100));
            out.clear();
            let t = Instant::now();
            p.sample(&ctx(start), &mut out).unwrap();
            total += t.elapsed();
        }
        total.as_secs_f64() * 1000.0 / f64::from(n)
    }

    /// R24-F01 (DEC-81): the CPU time of one `sample()` of the PDH GPU provider with and without the two `GPU
    /// Process Memory` counters (process cycle time around the call over the TSC frequency calibrated against
    /// QPC, as `slow_native_providers_cpu_per_sample`), 60 samples of each, interleaved 0.5 s apart after a first
    /// one. Prints the medians and means; slow tier (about 60 s). Run with `--cargo-profile release` for
    /// docs/dev/overhead.md.
    #[test]
    fn slow_process_memory_counters_cpu_per_sample() {
        use perfy_win::selfproc;
        let me = selfproc::current();
        let qpc_hz = perfy_win::clock::qpc_frequency();
        let (tsc0, qpc0) = (selfproc::tsc(), perfy_win::clock::qpc_now());
        // Each with an engine query of its own, so that both pay for the engine collection.
        let mut with = GpuPdh::build(true, EngineReader::private).unwrap();
        let mut without = GpuPdh::build(false, EngineReader::private).unwrap();
        assert!(with.process_memory.is_some() && without.process_memory.is_none());
        let start = Instant::now();
        let mut out = FrameWriter::new();
        let cost = |p: &mut GpuPdh, out: &mut FrameWriter| {
            out.clear();
            let c0 = selfproc::cycle_time(me).unwrap();
            p.sample(&ctx(start), out).unwrap();
            selfproc::cycle_time(me).unwrap() - c0
        };
        cost(&mut with, &mut out);
        cost(&mut without, &mut out);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(500));
            a.push(cost(&mut with, &mut out));
            b.push(cost(&mut without, &mut out));
        }
        let (tsc1, qpc1) = (selfproc::tsc(), perfy_win::clock::qpc_now());
        let tsc_hz = (tsc1 - tsc0) as f64 * qpc_hz as f64 / (qpc1 - qpc0) as f64;
        let stats = |v: &mut Vec<u64>| {
            v.sort_unstable();
            let ms = |c: u64| c as f64 / tsc_hz * 1e3;
            let mean = v.iter().map(|c| ms(*c)).sum::<f64>() / v.len() as f64;
            (ms(v[v.len() / 2]), mean)
        };
        let ((wm, wa), (om, oa)) = (stats(&mut a), stats(&mut b));
        println!(
            "gpu pdh with the process memory counters: median {wm:.3} ms, mean {wa:.3} ms per sample"
        );
        println!(
            "gpu pdh without them:                     median {om:.3} ms, mean {oa:.3} ms per sample"
        );
        println!(
            "difference: median {:.3} ms, mean {:.3} ms per sample",
            wm - om,
            wa - oa
        );
        assert!(wm.is_finite() && om.is_finite());
    }

    /// Item 259 (P-F08): the CPU time of the two `GPU Engine` readers of one tick, the process provider's and
    /// then the GPU provider's whole `sample()`, with the shared collection and with a collection each (process
    /// cycle time around both calls over the TSC frequency calibrated against QPC), 40 rounds of each,
    /// interleaved 0.5 s apart after a first one. Prints the medians and their difference; slow tier (about
    /// 45 s). Run with `--cargo-profile release` for docs/dev/overhead.md.
    #[test]
    fn slow_one_engine_collection_per_tick_cpu() {
        use super::super::process_gpu::ProcessGpu;
        use perfy_win::selfproc;
        let Ok(gpu_shared) = GpuPdh::new() else {
            return; // No hardware GPU: nothing to measure.
        };
        let me = selfproc::current();
        let qpc_hz = perfy_win::clock::qpc_frequency();
        let (tsc0, qpc0) = (selfproc::tsc(), perfy_win::clock::qpc_now());
        let mut shared = (ProcessGpu::new().unwrap(), gpu_shared);
        let mut private = (
            ProcessGpu::with_reader(EngineReader::private().unwrap()),
            GpuPdh::build(true, EngineReader::private).unwrap(),
        );
        let start = Instant::now();
        let mut out = FrameWriter::new();
        // CPU cycles of the process and elapsed time of both calls.
        let cost = |pair: &mut (ProcessGpu, GpuPdh), out: &mut FrameWriter| {
            out.clear();
            let (c0, t0) = (selfproc::cycle_time(me).unwrap(), Instant::now());
            let _ = pair.0.sample();
            pair.1.sample(&ctx(start), out).unwrap();
            (selfproc::cycle_time(me).unwrap() - c0, t0.elapsed())
        };
        cost(&mut shared, &mut out);
        cost(&mut private, &mut out);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(500));
            a.push(cost(&mut shared, &mut out));
            b.push(cost(&mut private, &mut out));
        }
        let (tsc1, qpc1) = (selfproc::tsc(), perfy_win::clock::qpc_now());
        let tsc_hz = (tsc1 - tsc0) as f64 * qpc_hz as f64 / (qpc1 - qpc0) as f64;
        // The medians of the CPU time and of the elapsed time, in ms.
        let medians = |v: &[(u64, Duration)]| {
            let mut cycles: Vec<u64> = v.iter().map(|c| c.0).collect();
            let mut elapsed: Vec<Duration> = v.iter().map(|c| c.1).collect();
            cycles.sort_unstable();
            elapsed.sort_unstable();
            (
                cycles[cycles.len() / 2] as f64 / tsc_hz * 1e3,
                elapsed[elapsed.len() / 2].as_secs_f64() * 1e3,
            )
        };
        let ((one, one_wall), (two, two_wall)) = (medians(&a), medians(&b));
        println!(
            "engine readers of one tick, one shared collection: median {one:.3} ms of CPU, {one_wall:.3} ms elapsed"
        );
        println!(
            "engine readers of one tick, a collection each:     median {two:.3} ms of CPU, {two_wall:.3} ms elapsed"
        );
        println!(
            "difference: {:.3} ms of CPU, {:.3} ms elapsed per tick",
            two - one,
            two_wall - one_wall
        );
        assert!(one.is_finite() && two.is_finite());
    }

    /// This machine: an AMD GPU with dedicated VRAM in use below its 16 GiB segment, a plausible temperature,
    /// and a sample cost within the fast-lane budget.
    #[test]
    fn hw_amd_gpu_reports_vram_temperature_and_fits_the_budget() {
        let mut p = GpuPdh::new().unwrap();
        assert!(
            p.gpus
                .iter()
                .any(|g| g.entity.as_str().starts_with(r"gpu/PCI\VEN_1002&"))
        );
        let ms = mean_sample_ms(&mut p, 5);
        eprintln!("gpu pdh: {} GPUs, sample {ms:.3} ms", p.gpus.len());
        assert!(ms < 20.0);
        std::thread::sleep(Duration::from_millis(500));
        let mut out = FrameWriter::new();
        p.sample(&ctx(Instant::now()), &mut out).unwrap();
        let dedicated: Vec<f64> = out
            .entries()
            .iter()
            .filter(|(i, _, _)| p.gpus.iter().any(|g| g.at(DEDICATED) == Some(*i)))
            .filter_map(|(_, v, _)| *v)
            .collect();
        let values: Vec<String> = out
            .entries()
            .iter()
            .map(|(i, v, _)| format!("{}:{}", i, v.map_or("-".to_owned(), |v| format!("{v:.3e}"))))
            .collect();
        eprintln!("gpu pdh values (series:value): {}", values.join(" "));
        assert!(dedicated.iter().any(|&v| v > 64.0 * MIB && v < 17.1e9));
        // AI.1: some process (at least the desktop window manager) holds GPU memory on a GPU, and the first
        // process holds no more VRAM than the adapter has in use.
        let at = |g: &Slot, k: usize| {
            out.entries()
                .iter()
                .find(|(i, _, _)| g.at(k) == Some(*i))
                .and_then(|(_, v, _)| *v)
        };
        let firsts: Vec<(f64, f64, f64)> = p
            .gpus
            .iter()
            .filter_map(|g| Some((at(g, PROCESS0)?, at(g, PROCESS0 + 1)?, at(g, DEDICATED)?)))
            .collect();
        eprintln!("gpu pdh first processes (pid, local, adapter dedicated): {firsts:?}");
        assert!(!firsts.is_empty());
        assert!(
            firsts
                .iter()
                .all(|&(pid, d, total)| pid >= 1.0 && d <= total + 64.0 * MIB)
        );

        let mut t = GpuTemperature::new().unwrap();
        let ms = mean_sample_ms(&mut t, 5);
        eprintln!("gpu d3dkmt temperature sample: {ms:.3} ms");
        assert!(ms < 20.0);
        let mut out = FrameWriter::new();
        t.sample(&ctx(Instant::now()), &mut out).unwrap();
        assert!(
            out.entries()
                .iter()
                .filter_map(|(_, v, _)| *v)
                .any(|c| (15.0..=110.0).contains(&c))
        );
    }
}
