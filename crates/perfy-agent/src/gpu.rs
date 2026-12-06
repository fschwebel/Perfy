//! The agent's GPU source: ADLX (sensors.md §5.4, M4a.3), through `perfy_gpu_amd::monitor`.
//!
//! - Opened when the collector's settings allow it (`Configure.gpu`, from `[vendors] adlx`): verified loader with
//!   the driver-store link rule (DEC-93) and the catalog signer and version window (SG3a D1; a build that is not
//!   the audited one is logged), ADLX initialised once per session. A refusal is reported as the source
//!   status with its `ReasonCode` (`GpuStatus`) and retried after 10 minutes; a failed read reopens after 5 s.
//! - After a resume (`WM_POWERBROADCAST`, `PBT_APMRESUMEAUTOMATIC`) the session is closed and reopened.
//! - A read whose GPU list (PnP ids, in order) differs from the one at open closes both sessions and reopens them
//!   after [`REOPEN`]: 1 s, doubling to 60 s while the mismatch persists (SG3AR-F03).
//! - Module audit: at open (after loading and initialising each runtime) and then every [`AUDIT_EVERY`] while open
//!   (SG3A-F06); a foreign module closes both sessions with its reason.
//! - Declaration (`Gpus`): each GPU by its ADLX PnP instance id, the metrics of the closed [`AgentMetric`] set it
//!   supports (`IsSupported*` true; a supported metric may have no range), and the others with `NotSupported`.
//!   ADLX metrics outside the set (chip power, intake temperature, NPU, shared memory) are only logged.
//! - Reads: `GetCurrentGPUMetrics` every `Configure.gpu_interval_ms` (1 s by default); values converted to SI
//!   ([`to_si`]: % to ratio, MHz to Hz, MiB to bytes since ADLX "MB" is MiB (M0b.6), mV to V) and sent with the
//!   QPC time of the read. A value the GPU failed to read is left out (the collector marks it STALE), and so are
//!   all the ADLX values of a GPU whose sample's ADLX timestamp did not advance since its previous read: the same
//!   sample again, which the agent's QPC stamp would make a new reading (item 309, ING-07, [`advanced`]). A timestamp
//!   the driver does not keep is ignored for that GPU after [`STAMP_READS`] reads whose values change, until the
//!   session reopens, and a frozen sample stops its values ([`UNKEPT_FROZEN_READS`] repeats without a kept
//!   timestamp); either makes the source Degraded with a reason ([`stamp_status`], reviews M2 and N2).
//! - Limits (#79): the board power cap (the ADLX manual power tuning getters, a percentage converted with the
//!   board-power sensor range) and the hotspot limit (the hotspot sensor range maximum), sent with every read. The
//!   tuning is read at open and again every [`CAPS_EVERY`] with a read; a cap first known at a re-read is declared
//!   then (a new `Gpus` before that read's `Samples`), and after a failed re-read no cap is sent until a good one
//!   (the collector marks it STALE). The hotspot limit needs no tuning read (N4-GPUCAP-02).

use crate::link::{Backoff, Source};
use perfy_gpu_amd::adlx::MetricValue;
use perfy_gpu_amd::dump::Options;
use perfy_gpu_amd::monitor::{
    self, AdlGpu, AdlMonitor, GpuFacts, GpuPowerLimit, GpuRead, Monitor, PMLOG_ACTIVITY_MEM,
    Unavailable,
};
use perfy_model::log::Logger;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_win::vendor::Build;
use perfy_wire::agent::{
    AgentMessage, AgentMetric, Configure, GpuDecl, GpuInstance, GpuValue, Samples, Unsupported,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Each [`AgentMetric`] with its ADLX metric name and the factor from the ADLX unit to SI.
pub const MAP: [(AgentMetric, &str, f64); 11] = [
    (AgentMetric::Usage, "GPUUsage", 0.01),
    (AgentMetric::Clock, "GPUClockSpeed", 1e6),
    (AgentMetric::MemoryClock, "GPUVRAMClockSpeed", 1e6),
    (AgentMetric::Temperature, "GPUTemperature", 1.0),
    (
        AgentMetric::HotspotTemperature,
        "GPUHotspotTemperature",
        1.0,
    ),
    (AgentMetric::MemoryTemperature, "GPUMemoryTemperature", 1.0),
    (AgentMetric::BoardPower, "GPUTotalBoardPower", 1.0),
    (AgentMetric::FanSpeed, "GPUFanSpeed", 1.0),
    (AgentMetric::FanDuty, "GPUFanDuty", 0.01),
    (AgentMetric::VramUsed, "GPUVRAM", 1_048_576.0),
    (AgentMetric::Voltage, "GPUVoltage", 1e-3),
];

/// Retry after a refusal of the runtime (a driver update or a fix needs time).
pub const RETRY_REFUSED: Duration = Duration::from_secs(600);
/// Retry after a failed read.
pub const RETRY_FAILED: Duration = Duration::from_secs(5);
/// Waits before reopening ADLX and ADL after a read whose GPU list differs from the one at open (SG3AR-F03): 1 s,
/// doubling at each mismatch in a row to 60 s, back to 1 s after a read whose list matches. A list that keeps
/// differing (an unstable order, a PnP id that fails at reads) does not reload both runtimes at every poll.
pub const REOPEN: Backoff = Backoff {
    first: Duration::from_secs(1),
    max: Duration::from_secs(60),
};
/// Module audit while the sessions are open (SG3A-F06): ADLX, ADL and the shell property read of the BitLocker
/// source (every 10 minutes, on the same thread) can load modules after the audits at open.
pub const AUDIT_EVERY: Duration = Duration::from_secs(600);

/// A value of `adlx_name` in ADLX units as (metric, SI value), if the metric is in the set.
pub fn to_si(adlx_name: &str, value: f64) -> Option<(AgentMetric, f64)> {
    MAP.iter()
        .find(|(_, name, _)| *name == adlx_name)
        .map(|&(metric, _, factor)| (metric, value * factor))
}

/// The declaration of the GPUs and, per ADLX GPU index, its position in it (`None`: no valid instance id).
pub fn declare(gpus: &[GpuFacts]) -> (Vec<GpuDecl>, Vec<Option<u8>>) {
    let mut decls: Vec<GpuDecl> = Vec::new();
    let mut slots = Vec::with_capacity(gpus.len());
    for g in gpus {
        let instance = match GpuInstance::new(&g.pnp) {
            Ok(i)
                if decls.len() < perfy_wire::agent::MAX_GPUS
                    && decls.iter().all(|d| d.instance != i) =>
            {
                i
            }
            _ => {
                slots.push(None);
                continue;
            }
        };
        let (mut supported, mut unsupported) = (Vec::new(), Vec::new());
        for &(metric, name, _) in &MAP {
            if g.supports(name) {
                supported.push(metric);
            } else {
                unsupported.push(Unsupported {
                    metric,
                    reason: ReasonCode::NotSupported,
                });
            }
        }
        supported.sort_by_key(|m| m.code());
        unsupported.sort_by_key(|u| u.metric.code());
        slots.push(u8::try_from(decls.len()).ok());
        decls.push(GpuDecl {
            instance,
            supported,
            unsupported,
        });
    }
    (decls, slots)
}

/// Whether a read's GPUs are, in order, the GPUs of the declaration (their PnP ids at open): a GPU list that
/// changed (hot plug, driver restart) would put values under the wrong GPU (SG3A-F14).
pub fn same_gpus(sample: &[GpuRead], at_open: &[String]) -> bool {
    sample.len() == at_open.len()
        && sample
            .iter()
            .zip(at_open)
            .all(|(r, p)| r.pnp.as_deref() == Some(p.as_str()))
}

/// The GPU values of one read, for the declared GPUs and their supported metrics (the read's GPU order checked
/// with [`same_gpus`] first), of the GPUs whose sample is new (`fresh`, by position: [`advanced`]; item 309,
/// ING-07).
pub fn values(
    sample: &[GpuRead],
    fresh: &[bool],
    slots: &[Option<u8>],
    decls: &[GpuDecl],
) -> Vec<GpuValue> {
    let mut out = Vec::new();
    for (i, (read, slot)) in sample.iter().zip(slots).enumerate() {
        let (Ok(read), Some(gpu), Some(true)) = (&read.values, slot, fresh.get(i).copied()) else {
            continue;
        };
        let Some(decl) = decls.get(usize::from(*gpu)) else {
            continue;
        };
        for v in read {
            let Ok(raw) = v.value else { continue };
            if let Some((metric, value)) = to_si(v.metric, raw)
                && decl.supported.contains(&metric)
                && value.is_finite()
            {
                out.push(GpuValue {
                    gpu: *gpu,
                    metric,
                    value,
                });
            }
        }
    }
    out
}

/// Adds the ADL metric (memory activity, M4a.7) to each declared GPU: supported when the ADL GPU with the same
/// PnP instance id has the PMLog sensor `INFO_ACTIVITY_MEM`, otherwise unsupported with `NotSupported` (or the reason
/// ADL did not open). Returns, per declaration, the ADL adapter index to read.
pub fn add_adl(decls: &mut [GpuDecl], adl: &Result<Vec<AdlGpu>, ReasonCode>) -> Vec<Option<i32>> {
    decls
        .iter_mut()
        .map(|d| {
            let found = match adl {
                Ok(gpus) => gpus.iter().find(|g| {
                    g.pnp == d.instance.as_str() && g.supported.contains(&PMLOG_ACTIVITY_MEM)
                }),
                Err(_) => None,
            };
            match found {
                Some(g) => {
                    d.supported.push(AgentMetric::MemoryActivity);
                    Some(g.index)
                }
                None => {
                    d.unsupported.push(Unsupported {
                        metric: AgentMetric::MemoryActivity,
                        reason: *adl.as_ref().err().unwrap_or(&ReasonCode::NotSupported),
                    });
                    None
                }
            }
        })
        .collect()
}

/// The memory activity of the declared GPUs that have it (PMLog percent to a ratio), as read: a value outside
/// 0-100 % is sent too (DEC-125: the collector judges plausibility).
fn adl_values(adl: &AdlMonitor, adl_index: &[Option<i32>]) -> Vec<GpuValue> {
    adl_index
        .iter()
        .enumerate()
        .filter_map(|(gpu, index)| {
            let value = f64::from(adl.read((*index)?, PMLOG_ACTIVITY_MEM).ok()??) * 0.01;
            Some(GpuValue {
                gpu: u8::try_from(gpu).ok()?,
                metric: AgentMetric::MemoryActivity,
                value,
            })
        })
        .collect()
}

/// How often the power limit is re-read while open (#79): the slider can move at any time; the getters
/// are two calls per GPU, so a minute costs nothing measurable.
pub const CAPS_EVERY: Duration = Duration::from_secs(60);

/// The maximum of a metric's ADLX range, when the support map has one and it read cleanly.
fn sensor_max(facts: &GpuFacts, metric: &str) -> Option<f64> {
    facts
        .support
        .iter()
        .find(|m| m.metric == metric)
        .and_then(|m| m.range.as_ref())
        .and_then(|r| r.as_ref().ok())
        .map(|(_, hi)| f64::from(*hi))
}

/// Per ADLX GPU at open (same order as `pnps` and `ranges`): the board power cap in W and the hotspot
/// limit in °C, each `None` when unknown (tuning unsupported, a failed read, an implausible conversion:
/// the collector then has no measured limit, GP-01/GP-04). `ranges` holds per GPU the board-power and hotspot
/// sensor range maxima ([`sensor_max`]). The cap comes from the tuning read `limits` and is used only when its
/// PnP id is the one of the GPU at the same position at open (SG3A-F14): a GPU list that changed order or length
/// since gives no cap rather than another card's. The hotspot limit comes from its sensor range only, whatever
/// the tuning read gave (empty after a failed read; N4-GPUCAP-02).
pub fn caps_of(
    pnps: &[String],
    ranges: &[(Option<f64>, Option<f64>)],
    limits: &[GpuPowerLimit],
) -> Vec<(Option<f64>, Option<f64>)> {
    pnps.iter()
        .zip(ranges)
        .enumerate()
        .map(|(i, (pnp, (max_w, max_c)))| {
            let cap = limits
                .get(i)
                .filter(|l| l.pnp.as_deref() == Some(pnp.as_str()))
                .and_then(|l| l.limit.as_ref().ok().copied().flatten())
                .zip(*max_w)
                .and_then(|(limit, max_w)| monitor::power_cap_w(&limit, max_w));
            let hotspot = max_c.and_then(monitor::hotspot_limit_c);
            (cap, hotspot)
        })
        .collect()
}

/// Declares the power limit and hotspot limit of each declared GPU (#79, like [`add_adl`]): supported
/// when its value is known at open, else unsupported with `NotSupported` (a limit first known at a re-read is
/// declared then, [`declare_known_caps`]). Returns the values per declaration.
pub fn add_caps(
    decls: &mut [GpuDecl],
    slots: &[Option<u8>],
    caps: &[(Option<f64>, Option<f64>)],
) -> Vec<(Option<f64>, Option<f64>)> {
    let mut out = vec![(None, None); decls.len()];
    for (slot, cap) in slots.iter().zip(caps) {
        let Some(i) = slot.map(usize::from) else {
            continue;
        };
        if let Some(o) = out.get_mut(i) {
            *o = *cap;
        }
        let Some(decl) = decls.get_mut(i) else {
            continue;
        };
        for (metric, value) in [
            (AgentMetric::PowerLimit, cap.0),
            (AgentMetric::HotspotLimit, cap.1),
        ] {
            if value.is_some() {
                decl.supported.push(metric);
            } else {
                decl.unsupported.push(Unsupported {
                    metric,
                    reason: ReasonCode::NotSupported,
                });
            }
        }
    }
    for decl in decls.iter_mut() {
        decl.supported.sort_by_key(|m| m.code());
        decl.unsupported.sort_by_key(|u| u.metric.code());
    }
    out
}

/// The caps per declaration after a re-read (#79): the converted limits of a successful read, matched by PnP id
/// ([`caps_of`]); no power cap at all after a failed read, so a cap that may be stale (the slider can have moved)
/// is never sent, while the hotspot limits (sensor ranges) stay. An absent, unsupported or garbage limit gives no
/// cap for that GPU only; a cap that a GPU declared without it at open now has is declared by
/// [`declare_known_caps`] before [`cap_values`] sends it.
pub fn recaps(
    pnps: &[String],
    ranges: &[(Option<f64>, Option<f64>)],
    slots: &[Option<u8>],
    decls: usize,
    read: Result<Vec<GpuPowerLimit>, i32>,
) -> Vec<(Option<f64>, Option<f64>)> {
    let mut next = vec![(None, None); decls];
    let limits = read.unwrap_or_default();
    for (slot, cap) in slots.iter().zip(caps_of(pnps, ranges, &limits)) {
        if let Some(o) = slot.and_then(|s| next.get_mut(usize::from(s))) {
            *o = cap;
        }
    }
    next
}

/// Declares each limit of `caps` that its GPU's declaration lists unsupported (a tuning read that failed or gave
/// nothing at open, N4-GPUCAP-02): the metric moves to `supported`, in canonical order. Returns whether a
/// declaration changed; the caller then sends the new declaration before the values. A declared limit is never
/// withdrawn (a failed or unsupported re-read sends no value and the collector marks it STALE), so a GPU's
/// declaration changes at most twice per open.
pub fn declare_known_caps(decls: &mut [GpuDecl], caps: &[(Option<f64>, Option<f64>)]) -> bool {
    let mut changed = false;
    for (decl, cap) in decls.iter_mut().zip(caps) {
        for (metric, value) in [
            (AgentMetric::PowerLimit, cap.0),
            (AgentMetric::HotspotLimit, cap.1),
        ] {
            if value.is_some() && !decl.supported.contains(&metric) {
                decl.unsupported.retain(|u| u.metric != metric);
                decl.supported.push(metric);
                decl.supported.sort_by_key(|m| m.code());
                changed = true;
            }
        }
    }
    changed
}

/// The power limit and hotspot limit values of one read (constants between re-reads, sent each read so
/// the series have no gap while the agent runs).
fn cap_values(caps: &[(Option<f64>, Option<f64>)], decls: &[GpuDecl]) -> Vec<GpuValue> {
    let mut out = Vec::new();
    for (gpu, (decl, cap)) in decls.iter().zip(caps).enumerate() {
        let Ok(gpu) = u8::try_from(gpu) else { continue };
        for (metric, value) in [
            (AgentMetric::PowerLimit, cap.0),
            (AgentMetric::HotspotLimit, cap.1),
        ] {
            if let Some(value) = value.filter(|_| decl.supported.contains(&metric)) {
                out.push(GpuValue { gpu, metric, value });
            }
        }
    }
    out
}

/// Logs a runtime accepted by its signer and version window whose build is not the audited one (SG3a D1).
fn unaudited(log: &Logger, key: &str, name: &str, build: Build) {
    if let Build::Unaudited { version, sha256 } = build {
        log.warn(
            key,
            &format!(
                "{name} {version} (SHA-256 {}): accepted by signer and version window, not an audited build",
                perfy_win::sha256::hex(&sha256)
            ),
        );
    }
}

struct Open {
    monitor: Monitor,
    /// The PnP ids of ADLX's GPU list at open, in its order.
    pnps: Vec<String>,
    decls: Vec<GpuDecl>,
    slots: Vec<Option<u8>>,
    adl: Option<AdlMonitor>,
    /// Per declaration, the ADL adapter index of its memory activity.
    adl_index: Vec<Option<i32>>,
    /// Per ADLX GPU, the sensor range maxima the caps convert from (board power W, hotspot °C).
    ranges: Vec<(Option<f64>, Option<f64>)>,
    /// Per declaration, the power cap (W) and hotspot limit (°C) last read (#79).
    caps: Vec<(Option<f64>, Option<f64>)>,
    /// Per ADLX GPU, the timestamp of its last read sample and what it tells (item 309, ING-07, [`advanced`]).
    stamps: Vec<Stamp>,
}

/// Reads in a row that decide what a GPU's ADLX timestamp tells (security review of item 309, M2; [`advanced`]):
/// three reads, 3 s at the default interval. A sample ADLX gives again repeats its values exactly, so values that
/// change three reads in a row while the timestamp stays are new samples with a timestamp the driver does not keep;
/// values and timestamp that stay three reads in a row are a frozen sample. One read that lands within ADLX's own
/// refresh does not decide (it repeats once), and a GPU loses at most 3 s of values before its state is known. On
/// the development PC the timestamp advances about 1 000 ms between reads a second apart, so neither happens in
/// normal operation (hw test `hw_adlx_timestamps_advance_between_reads_a_second_apart`).
pub const STAMP_READS: u32 = 3;

/// Reads in a row that repeat the previous read's values, bit for bit, after which the sample of a GPU whose
/// timestamp the driver does not keep is frozen (security review of item 309, N2; [`advanced`]): 60 reads, 1 min at
/// the default interval. Without a timestamp, a frozen sample and an idle GPU differ only by how long the values
/// stay: on the development PC on 2026-11-16 the RX 9070's 13 stored ADLX values stayed the same, while its
/// timestamp advanced, for up to 14 reads in a row at idle (13 repeats; 5 runs of 10 repeats or more in 86,371 s).
/// 60 is more than four times that run; a frozen sample is then reported a minute late, its values sent meanwhile.
pub const UNKEPT_FROZEN_READS: u32 = 60;

/// What a GPU's ADLX timestamp tells ([`advanced`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StampState {
    /// The timestamp advances with each new sample: a read whose timestamp did not advance is not sent.
    #[default]
    Kept,
    /// The timestamp stayed for [`STAMP_READS`] reads in a row while the values changed: the driver does not keep
    /// it, and every read of the GPU is sent (a repeat cannot be told from an idle GPU's reading).
    Unkept,
    /// Neither the timestamp nor the values changed for [`STAMP_READS`] reads in a row ([`UNKEPT_FROZEN_READS`]
    /// when the driver does not keep the timestamp): the sample is frozen and nothing is sent.
    Frozen,
}

/// The ADLX timestamp of a GPU's last read sample, the values of that read, and what the timestamp tells.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stamp {
    pub last: Option<i64>,
    /// The values of the GPU's previous read, which tell a sample given again from a timestamp the driver does not
    /// keep.
    pub values: Option<Vec<MetricValue>>,
    /// Reads in a row whose timestamp did not advance while the values changed.
    pub moving: u32,
    /// Reads in a row whose timestamp did not advance and whose values repeated the previous read's.
    pub repeated: u32,
    /// The driver does not keep the GPU's timestamp: set at [`STAMP_READS`] moving reads, and kept while the session
    /// is open, through a freeze, an idle stretch or a later advance, so the state does not flip with the GPU's load
    /// (security review of item 309, N2).
    pub unkept: bool,
    pub state: StampState,
}

impl Stamp {
    /// The repeated reads after which this GPU's sample is frozen.
    pub fn frozen_reads(&self) -> u32 {
        if self.unkept {
            UNKEPT_FROZEN_READS
        } else {
            STAMP_READS
        }
    }
}

/// Whether two reads of a GPU have the same values, bit for bit (a NaN repeats as itself; security review N2).
fn same_values(a: &[MetricValue], b: &[MetricValue]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.metric == y.metric
                && match (&x.value, &y.value) {
                    (Ok(p), Ok(q)) => p.to_bits() == q.to_bits(),
                    (Err(p), Err(q)) => p == q,
                    _ => false,
                }
        })
}

/// Item 309 (ING-07, BC-3047): which GPUs of a read (in the order of ADLX's GPU list, checked with [`same_gpus`])
/// carry a new sample: those whose ADLX timestamp advanced since the GPU's previous read, or that have none before.
/// A sample whose timestamp did not advance is the one ADLX gave before (or its clock went back, which starts the
/// comparison again from it): its values are not sent, since the agent stamps each read with its own QPC time and
/// the collector would take them as a new reading. A failed read has no values. Security review M2: a driver that
/// does not keep the timestamp would silence the GPU for good, so after [`STAMP_READS`] reads in a row whose values
/// change while the timestamp stays the driver is taken not to keep it ([`StampState::Unkept`]) for as long as the
/// session is open: every read of the GPU is sent, and only [`UNKEPT_FROZEN_READS`] reads in a row that repeat the
/// values without an advance are a frozen sample (review N2: an idle GPU repeats its values for seconds). With a
/// timestamp that is kept, [`STAMP_READS`] reads that repeat the timestamp and the values are a frozen sample
/// ([`StampState::Frozen`]), which an advance or new values end. Values compare bit for bit. `stamps` keeps each
/// GPU's state; the GPUs whose state changed are returned with it, for the log.
pub fn advanced(
    sample: &[GpuRead],
    stamps: &mut Vec<Stamp>,
) -> (Vec<bool>, Vec<(usize, StampState)>) {
    stamps.resize(sample.len(), Stamp::default());
    let mut fresh = Vec::with_capacity(sample.len());
    let mut changed = Vec::new();
    for (i, (read, stamp)) in sample.iter().zip(stamps.iter_mut()).enumerate() {
        let (Some(now), Ok(values)) = (read.stamp, &read.values) else {
            fresh.push(false);
            continue;
        };
        let before = stamp.state;
        let new = stamp.last.is_none_or(|last| now > last);
        let repeats = stamp
            .values
            .as_deref()
            .is_some_and(|v| same_values(v, values));
        stamp.last = Some(now);
        stamp.values = Some(values.clone());
        let send = if stamp.unkept {
            stamp.repeated = if repeats && !new {
                stamp.repeated.saturating_add(1)
            } else {
                0
            };
            stamp.state = if stamp.repeated >= UNKEPT_FROZEN_READS {
                StampState::Frozen
            } else {
                StampState::Unkept
            };
            stamp.state == StampState::Unkept
        } else if new {
            stamp.moving = 0;
            stamp.repeated = 0;
            stamp.state = StampState::Kept;
            true
        } else if repeats {
            stamp.moving = 0;
            stamp.repeated = stamp.repeated.saturating_add(1);
            if stamp.repeated >= STAMP_READS {
                stamp.state = StampState::Frozen;
            }
            false
        } else {
            stamp.repeated = 0;
            stamp.moving = stamp.moving.saturating_add(1);
            if stamp.moving >= STAMP_READS {
                stamp.unkept = true;
                stamp.state = StampState::Unkept;
            } else if stamp.state == StampState::Frozen {
                stamp.state = StampState::Kept;
            }
            stamp.state == StampState::Unkept
        };
        if stamp.state != before {
            changed.push((i, stamp.state));
        }
        fresh.push(send);
    }
    (fresh, changed)
}

/// The GPU source's status from its GPUs' timestamps ([`advanced`]): Degraded `Hung` naming a GPU whose sample is
/// frozen, else Degraded `NotSupported` naming a GPU whose timestamp the driver does not keep, else none (Ok).
pub fn stamp_status(stamps: &[Stamp]) -> Option<SourceStatus> {
    let first = |state: StampState| stamps.iter().position(|s| s.state == state);
    if let Some(gpu) = first(StampState::Frozen) {
        let reads = stamps.get(gpu).map_or(STAMP_READS, Stamp::frozen_reads);
        return Some(SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: format!(
                "the ADLX sample of GPU {gpu} is frozen: neither its timestamp nor its values changed for \
                 {reads} reads in a row; its values are not sent"
            ),
        });
    }
    first(StampState::Unkept).map(|gpu| SourceStatus::Degraded {
        reason: ReasonCode::NotSupported,
        detail: format!(
            "the driver does not advance the ADLX timestamp of GPU {gpu} while its values change; its values are \
             sent without that check until the session reopens"
        ),
    })
}

/// The GPU source.
pub struct GpuSource {
    opts: Options,
    resumed: Arc<AtomicBool>,
    log: Arc<Logger>,
    enabled: bool,
    interval: Duration,
    open: Option<Open>,
    status: SourceStatus,
    sent_status: Option<SourceStatus>,
    declared: bool,
    /// The last declaration sent on this connection names GPUs. A session dropped without [`Self::close`] (a
    /// failed read, a GPU-list change, a resume) leaves that declaration in force until the reopen; when the
    /// reopen is refused, `close` must still withdraw it (item 447: the collector kept describing the GPUs'
    /// series as supported and wrote them stale every second while the source was Unavailable).
    gpus_declared: bool,
    next_open: Instant,
    next_read: Instant,
    next_audit: Instant,
    next_caps: Instant,
    /// The last wait after a GPU-list mismatch, while mismatches follow each other ([`REOPEN`]).
    mismatch_wait: Option<Duration>,
}

impl GpuSource {
    /// A source reading ADLX from `opts.system32`; `resumed` is set by the session window after a resume.
    pub fn new(opts: Options, resumed: Arc<AtomicBool>, log: Arc<Logger>) -> GpuSource {
        let now = Instant::now();
        GpuSource {
            opts,
            resumed,
            log,
            enabled: false,
            interval: Duration::from_millis(1000),
            open: None,
            status: SourceStatus::Disabled {
                reason: ReasonCode::DisabledByConfig,
            },
            sent_status: None,
            declared: false,
            gpus_declared: false,
            next_open: now,
            next_read: now,
            next_audit: now + AUDIT_EVERY,
            next_caps: now + CAPS_EVERY,
            mismatch_wait: None,
        }
    }

    /// A read's GPU list differs from the one at open: closes and reopens after the next [`REOPEN`] wait.
    fn gpu_list_changed(&mut self, now: Instant) {
        let wait = REOPEN.next(self.mismatch_wait);
        self.mismatch_wait = Some(wait);
        self.open = None;
        self.next_open = now + wait;
    }

    /// The periodic module audit: a foreign module closes the ADLX and ADL sessions, reports why, and retries
    /// after [`RETRY_REFUSED`] (the audits at open refuse while the module stays).
    fn audit_if_due(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        if self.open.is_none() || now < self.next_audit {
            return;
        }
        self.next_audit = now + AUDIT_EVERY;
        if let Err(u) = monitor::audit(&self.opts) {
            self.log
                .error("adlx", &format!("closing ADLX and ADL: {u}"));
            self.status = SourceStatus::Unavailable {
                reason: u.reason,
                detail: u.detail,
            };
            self.next_open = now + RETRY_REFUSED;
            self.close(out);
        }
    }

    fn close(&mut self, out: &mut Vec<AgentMessage>) {
        if self.open.take().is_some() || self.gpus_declared || !self.declared {
            out.push(AgentMessage::Gpus(Vec::new()));
            self.declared = true;
            self.gpus_declared = false;
        }
    }

    fn try_open(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        let opened = Monitor::open(&self.opts).and_then(|m| {
            let gpus = m.gpus().map_err(|code| Unavailable {
                reason: ReasonCode::Transient,
                detail: format!("the GPU list failed with ADLX_RESULT {code}"),
            })?;
            Ok((m, gpus))
        });
        match opened {
            Ok((monitor, gpus)) => {
                unaudited(
                    &self.log,
                    "adlx",
                    perfy_gpu_amd::pins::ADLX_DLL,
                    monitor.build(),
                );
                for g in &gpus {
                    let supported: Vec<&str> = g
                        .support
                        .iter()
                        .filter(|m| matches!(m.supported, Some(Ok(true))))
                        .map(|m| m.metric)
                        .collect();
                    self.log.info(
                        "adlx",
                        &format!(
                            "GPU {}: ADLX {} supports {}",
                            monitor::hardware_id(&g.pnp),
                            monitor.version().unwrap_or_default(),
                            supported.join(", ")
                        ),
                    );
                }
                let (mut decls, slots) = declare(&gpus);
                let (adl, adl_gpus) = match AdlMonitor::open(&self.opts) {
                    Ok(m) => match m.gpus().inspect(|_| {
                        unaudited(&self.log, "adl", perfy_gpu_amd::pins::ADL_DLL, m.build());
                    }) {
                        Ok(g) => (Some(m), Ok(g)),
                        Err(code) => {
                            self.log.warn(
                                "adl",
                                &format!("the ADL GPU list failed with ADL status {code}"),
                            );
                            (None, Err(ReasonCode::Transient))
                        }
                    },
                    Err(u) => {
                        self.log.warn("adl", &format!("ADL is not available: {u}"));
                        (None, Err(u.reason))
                    }
                };
                let adl_index = add_adl(&mut decls, &adl_gpus);
                let ranges: Vec<(Option<f64>, Option<f64>)> = gpus
                    .iter()
                    .map(|g| {
                        (
                            sensor_max(g, "GPUTotalBoardPower"),
                            sensor_max(g, "GPUHotspotTemperature"),
                        )
                    })
                    .collect();
                let pnps: Vec<String> = gpus.iter().map(|g| g.pnp.clone()).collect();
                // A failed tuning read gives no power cap (one read later is declared then); the hotspot limits are
                // the sensor ranges' all the same (N4-GPUCAP-02).
                let limits = monitor.power_limits().unwrap_or_else(|code| {
                    self.log.warn(
                        "adlx",
                        &format!("the power limit read failed with ADLX_RESULT {code}"),
                    );
                    Vec::new()
                });
                let caps = add_caps(&mut decls, &slots, &caps_of(&pnps, &ranges, &limits));
                out.push(AgentMessage::Gpus(decls.clone()));
                self.declared = true;
                self.gpus_declared = !decls.is_empty();
                self.status = SourceStatus::Ok;
                self.next_read = now;
                self.next_caps = now + CAPS_EVERY;
                self.open = Some(Open {
                    monitor,
                    pnps,
                    decls,
                    slots,
                    adl,
                    adl_index,
                    ranges,
                    caps,
                    stamps: Vec::new(),
                });
            }
            Err(u) => {
                self.log
                    .warn("adlx", &format!("ADLX is not available: {u}"));
                self.status = SourceStatus::Unavailable {
                    reason: u.reason,
                    detail: u.detail,
                };
                self.next_open = now + RETRY_REFUSED;
                self.close(out);
            }
        }
    }
}

impl Source for GpuSource {
    fn poll(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        if self.resumed.swap(false, Ordering::SeqCst) && self.open.is_some() {
            self.log.info("adlx", "resumed: ADLX is reopened");
            self.open = None;
            self.next_open = now;
        }
        if !self.enabled {
            self.status = SourceStatus::Disabled {
                reason: ReasonCode::DisabledByConfig,
            };
            self.close(out);
        } else if self.open.is_none() && now >= self.next_open {
            self.try_open(now, out);
            self.next_audit = now + AUDIT_EVERY;
        } else if !self.declared
            && let Some(open) = &self.open
        {
            out.push(AgentMessage::Gpus(open.decls.clone()));
            self.declared = true;
            self.gpus_declared = !open.decls.is_empty();
        }
        self.audit_if_due(now, out);
        if self.sent_status.as_ref() != Some(&self.status) {
            out.push(AgentMessage::GpuStatus(self.status.clone()));
            self.sent_status = Some(self.status.clone());
        }
        let Some(open) = &mut self.open else { return };
        if now < self.next_read {
            return;
        }
        self.next_read = (self.next_read + self.interval).max(now);
        match open.monitor.sample() {
            Ok(sample) if !same_gpus(&sample, &open.pnps) => {
                self.log.warn(
                    "adlx",
                    "the GPU list changed since ADLX was opened; reopening",
                );
                self.gpu_list_changed(now);
            }
            Ok(sample) => {
                self.mismatch_wait = None;
                let qpc = perfy_win::clock::qpc_now();
                // The minute re-read of the limits, with a read whose GPU list matched the one at open: a limit
                // first known now is declared right before this read's values, which carry it (N4-GPUCAP-02).
                if now >= self.next_caps {
                    self.next_caps = now + CAPS_EVERY;
                    let read = open.monitor.power_limits();
                    if let Err(code) = &read {
                        self.log.warn(
                            "adlx",
                            &format!("the power limit re-read failed with ADLX_RESULT {code}"),
                        );
                    }
                    open.caps = recaps(
                        &open.pnps,
                        &open.ranges,
                        &open.slots,
                        open.decls.len(),
                        read,
                    );
                    if declare_known_caps(&mut open.decls, &open.caps) {
                        self.log.info(
                            "adlx",
                            "a GPU limit is known since the re-read: the GPUs are declared again",
                        );
                        out.push(AgentMessage::Gpus(open.decls.clone()));
                    }
                }
                // Item 309 (ING-07): a GPU whose ADLX sample did not advance sends no values for this read; a
                // timestamp the driver does not keep, or a frozen sample, makes the source Degraded (review M2).
                let (fresh, changed) = advanced(&sample, &mut open.stamps);
                for (gpu, state) in changed {
                    let what = match state {
                        StampState::Kept => "tells a new sample again: values are sent per sample".to_owned(),
                        StampState::Unkept => {
                            "does not advance while the values change: values are sent without that check until \
                             the session reopens"
                                .to_owned()
                        }
                        StampState::Frozen => {
                            let reads = open.stamps.get(gpu).map_or(STAMP_READS, Stamp::frozen_reads);
                            format!(
                                "and the values have not changed for {reads} reads in a row: the sample is frozen, \
                                 nothing is sent"
                            )
                        }
                    };
                    self.log
                        .warn("adlx", &format!("the ADLX timestamp of GPU {gpu} {what}"));
                }
                if matches!(
                    self.status,
                    SourceStatus::Ok | SourceStatus::Degraded { .. }
                ) {
                    self.status = stamp_status(&open.stamps).unwrap_or(SourceStatus::Ok);
                    if self.sent_status.as_ref() != Some(&self.status) {
                        out.push(AgentMessage::GpuStatus(self.status.clone()));
                        self.sent_status = Some(self.status.clone());
                    }
                }
                let mut values = values(&sample, &fresh, &open.slots, &open.decls);
                values.extend(cap_values(&open.caps, &open.decls));
                if let Some(adl) = &open.adl {
                    values.extend(adl_values(adl, &open.adl_index));
                }
                if !values.is_empty() {
                    out.push(AgentMessage::Samples(Samples { qpc, values }));
                }
            }
            Err(code) => {
                self.log.warn(
                    "adlx",
                    &format!("the ADLX read failed with ADLX_RESULT {code}; reopening"),
                );
                self.open = None;
                self.status = SourceStatus::Unavailable {
                    reason: ReasonCode::Transient,
                    detail: format!("the ADLX read failed with ADLX_RESULT {code}"),
                };
                self.next_open = now + RETRY_FAILED;
            }
        }
    }

    fn connected(&mut self) {
        self.sent_status = None;
        self.declared = false;
        self.gpus_declared = false;
    }

    fn configure(&mut self, settings: &Configure) {
        self.enabled = settings.gpu;
        self.interval = Duration::from_millis(u64::from(settings.gpu_interval_ms));
    }

    /// Item 255: disabled, nothing until the settings change; closed, the next open; open, the next read or module
    /// audit (the limits are re-read with a read). A resume is handled at the next poll, before any read.
    fn next_due(&self, _now: Instant) -> Option<Instant> {
        if !self.enabled {
            None
        } else if self.open.is_none() {
            Some(self.next_open)
        } else {
            Some(self.next_read.min(self.next_audit))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_gpu_amd::adlx::{MetricSupport, MetricValue};

    fn facts(pnp: &str, supported: &[&'static str]) -> GpuFacts {
        GpuFacts {
            pnp: pnp.to_owned(),
            support: perfy_gpu_amd::adlx::METRICS
                .iter()
                .map(|(name, _)| MetricSupport {
                    metric: name,
                    supported: Some(Ok(supported.contains(name))),
                    range: None,
                })
                .collect(),
        }
    }

    #[test]
    fn every_metric_maps_to_a_catalogue_row_and_a_known_adlx_name() {
        for (metric, name, _) in MAP {
            assert!(
                perfy_model::metrics::spec(metric.metric(), "adlx").is_some(),
                "{}",
                metric.metric()
            );
            assert!(perfy_gpu_amd::adlx::METRICS.iter().any(|(n, _)| *n == name));
        }
        // Memory activity comes from ADL (add_adl), the power and hotspot limits from the tuning
        // getters and sensor ranges (add_caps); the NVML metrics from the NVIDIA source.
        let amd = AgentMetric::ALL
            .iter()
            .filter(|m| m.source() != "nvml")
            .count();
        assert_eq!(MAP.len() + 3, amd);
        assert!(perfy_model::metrics::spec(AgentMetric::PowerLimit.metric(), "adlx").is_some());
        assert!(perfy_model::metrics::spec(AgentMetric::HotspotLimit.metric(), "adlx").is_some());
        assert_eq!(AgentMetric::MemoryActivity.source(), "adl");
        assert!(perfy_model::metrics::spec("gpu.util.memory", "adl").is_some());
    }

    #[test]
    fn adlx_units_become_si() {
        assert_eq!(to_si("GPUUsage", 50.0), Some((AgentMetric::Usage, 0.5)));
        assert_eq!(
            to_si("GPUClockSpeed", 2400.0),
            Some((AgentMetric::Clock, 2.4e9))
        );
        assert_eq!(
            to_si("GPUVRAM", 1898.0),
            Some((AgentMetric::VramUsed, 1898.0 * 1_048_576.0))
        );
        assert_eq!(
            to_si("GPUVoltage", 1200.0),
            Some((AgentMetric::Voltage, 1.2))
        );
        assert_eq!(to_si("GPUPower", 57.0), None, "chip power is not collected");
    }

    #[test]
    fn the_declaration_lists_supported_and_unsupported_metrics_per_gpu() {
        let gpus = [
            facts(
                r"PCI\VEN_1002&DEV_7550\4&1&0&0",
                &["GPUUsage", "GPUTemperature", "GPUPower"],
            ),
            facts("bad\u{1}id", &["GPUUsage"]),
            facts(r"PCI\VEN_1002&DEV_13C0\3&2&0&0", &[]),
        ];
        let (decls, slots) = declare(&gpus);
        assert_eq!(slots, [Some(0), None, Some(1)]);
        assert_eq!(
            decls[0].supported,
            [AgentMetric::Usage, AgentMetric::Temperature]
        );
        assert_eq!(decls[0].unsupported.len(), MAP.len() - 2);
        assert!(decls[1].supported.is_empty());
        assert!(AgentMessage::Gpus(decls).to_payload().is_ok(), "canonical");
    }

    #[test]
    fn memory_activity_is_declared_from_the_adl_gpu_of_the_same_instance() {
        let pnp = r"PCI\VEN_1002&DEV_7550\4&1&0&0";
        let gpus = [
            facts(pnp, &["GPUUsage"]),
            facts(r"PCI\VEN_1002&DEV_13C0\3&2&0&0", &[]),
        ];
        let adl = Ok(vec![AdlGpu {
            pnp: pnp.to_owned(),
            index: 5,
            supported: vec![2, PMLOG_ACTIVITY_MEM],
        }]);
        let (mut decls, _) = declare(&gpus);
        assert_eq!(add_adl(&mut decls, &adl), [Some(5), None]);
        assert_eq!(
            decls[0].supported.last(),
            Some(&AgentMetric::MemoryActivity)
        );
        assert!(decls[1].unsupported.iter().any(
            |u| u.metric == AgentMetric::MemoryActivity && u.reason == ReasonCode::NotSupported
        ));
        assert!(
            AgentMessage::Gpus(decls).to_payload().is_ok(),
            "canonical order"
        );
        let (mut decls, _) = declare(&gpus);
        assert_eq!(
            add_adl(&mut decls, &Err(ReasonCode::HashNotAllowListed)),
            [None, None]
        );
        assert!(
            decls[0]
                .unsupported
                .iter()
                .any(|u| u.metric == AgentMetric::MemoryActivity
                    && u.reason == ReasonCode::HashNotAllowListed)
        );
    }

    /// #79: the caps are declared per GPU from the tuning read and the sensor ranges, converted to
    /// watts and °C, and sent with every read; a GPU without tuning support (or with a failed read)
    /// declares the power limit unsupported and sends none, and keeps the hotspot limit of its sensor range
    /// (N4-GPUCAP-02).
    #[test]
    fn the_power_and_hotspot_limits_are_declared_and_sent() {
        use perfy_gpu_amd::adlx::{IntRange, PowerLimit};
        let pnp = r"PCI\VEN_1002&DEV_7550\4&1&0&0";
        let gpus = [
            facts(pnp, &["GPUUsage"]),
            facts(r"PCI\VEN_1002&DEV_13C0\3&2&0&0", &[]),
        ];
        let (mut decls, slots) = declare(&gpus);
        let pnps: Vec<String> = gpus.iter().map(|g| g.pnp.clone()).collect();
        let ranges = [(Some(242.0), Some(110.0)), (None, None)];
        let tuned = PowerLimit {
            range: IntRange {
                min: -30,
                max: 10,
                step: 1,
            },
            current_pct: 0,
        };
        let limits = [
            GpuPowerLimit {
                pnp: Some(pnp.to_owned()),
                limit: Ok(Some(tuned)),
            },
            GpuPowerLimit {
                pnp: None,
                limit: Ok(None),
            },
        ];
        let caps = caps_of(&pnps, &ranges, &limits);
        let per_decl = add_caps(&mut decls, &slots, &caps);
        assert!(decls[0].supported.contains(&AgentMetric::PowerLimit));
        assert!(decls[0].supported.contains(&AgentMetric::HotspotLimit));
        assert!(decls[1].unsupported.iter().any(|u| {
            u.metric == AgentMetric::PowerLimit && u.reason == ReasonCode::NotSupported
        }));
        let values = cap_values(&per_decl, &decls);
        assert_eq!(values.len(), 2, "{values:?}");
        let cap = values
            .iter()
            .find(|v| v.metric == AgentMetric::PowerLimit)
            .expect("cap value");
        assert_eq!(cap.gpu, 0);
        assert!((cap.value - 220.0).abs() < 0.1, "{}", cap.value);
        assert!(AgentMessage::Gpus(decls).to_payload().is_ok(), "canonical");
        // A failed tuning read at open, for each GPU or as a whole (no list): no power limit; the hotspot limit is
        // the sensor range's, so it is declared and sent all the same (N4-GPUCAP-02).
        let failed = [
            GpuPowerLimit {
                pnp: None,
                limit: Err(7),
            },
            GpuPowerLimit {
                pnp: None,
                limit: Err(7),
            },
        ];
        for read in [&failed[..], &[]] {
            let (mut decls, slots) = declare(&gpus);
            let per_decl = add_caps(&mut decls, &slots, &caps_of(&pnps, &ranges, read));
            assert!(!decls[0].supported.contains(&AgentMetric::PowerLimit));
            assert!(decls[0].supported.contains(&AgentMetric::HotspotLimit));
            assert_eq!(
                cap_values(&per_decl, &decls),
                [GpuValue {
                    gpu: 0,
                    metric: AgentMetric::HotspotLimit,
                    value: 110.0
                }],
                "{read:?}"
            );
        }
        // SG3A-F14: a GPU list whose order changed since open gives no cap, never another card's.
        let swapped = [
            GpuPowerLimit {
                pnp: Some(gpus[1].pnp.clone()),
                limit: Ok(Some(tuned)),
            },
            GpuPowerLimit {
                pnp: Some(pnp.to_owned()),
                limit: Ok(Some(tuned)),
            },
        ];
        let caps = caps_of(&pnps, &ranges, &swapped);
        assert!(caps.iter().all(|(w, _)| w.is_none()), "{caps:?}");
        // A shorter list than at open: only the matching prefix gives caps; every GPU keeps its hotspot limit.
        let short = caps_of(&pnps, &ranges, &limits[..1]);
        assert!(
            short.len() == 2 && short[0].0.is_some() && short[1] == (None, None),
            "{short:?}"
        );
    }

    /// #79 fault battery for the minute re-read (AGENTS.md §15): a failed read clears every power cap (no stale
    /// value) and keeps the hotspot limits of the sensor ranges (N4-GPUCAP-02), an unsupported, absent or garbage
    /// limit clears that GPU's cap only, a GPU without a slot is skipped, and the other GPU keeps its cap. Panics
    /// and hangs in the read are the source boundary's (`contain.rs`, its own tests).
    #[test]
    fn a_failed_or_garbage_power_limit_re_read_never_sends_a_stale_or_wrong_cap() {
        use perfy_gpu_amd::adlx::{IntRange, PowerLimit};
        let a = r"PCI\VEN_1002&DEV_7550\4&1&0&0";
        let b = r"PCI\VEN_1002&DEV_7550\4&2&0&0";
        let gpus = [facts(a, &["GPUUsage"]), facts(b, &["GPUUsage"])];
        let (mut decls, slots) = declare(&gpus);
        let pnps: Vec<String> = gpus.iter().map(|g| g.pnp.clone()).collect();
        let ranges = [(Some(242.0), Some(110.0)), (Some(242.0), Some(110.0))];
        let at = |current_pct: i32| {
            Ok(Some(PowerLimit {
                range: IntRange {
                    min: -30,
                    max: 10,
                    step: 1,
                },
                current_pct,
            }))
        };
        let lim = |pnp: &str, limit| GpuPowerLimit {
            pnp: Some(pnp.to_owned()),
            limit,
        };
        // At open: both GPUs have a cap.
        let open = recaps(
            &pnps,
            &ranges,
            &slots,
            decls.len(),
            Ok(vec![lim(a, at(0)), lim(b, at(0))]),
        );
        let per_decl = add_caps(
            &mut decls,
            &slots,
            &caps_of(&pnps, &ranges, &[lim(a, at(0)), lim(b, at(0))]),
        );
        assert_eq!(open, per_decl);
        assert_eq!(cap_values(&open, &decls).len(), 4);
        // The slider moved to +10 % on A: the re-read follows it.
        let moved = recaps(
            &pnps,
            &ranges,
            &slots,
            decls.len(),
            Ok(vec![lim(a, at(10)), lim(b, at(0))]),
        );
        assert!((moved[0].0.expect("A") - 242.0).abs() < 0.1, "{moved:?}");
        // A failed read: no power cap at all, never the last value; the hotspot limits stay (sensor ranges).
        let failed = recaps(&pnps, &ranges, &slots, decls.len(), Err(-1));
        assert_eq!(failed, [(None, Some(110.0)), (None, Some(110.0))]);
        let sent = cap_values(&failed, &decls);
        assert!(
            sent.len() == 2 && sent.iter().all(|v| v.metric == AgentMetric::HotspotLimit),
            "{sent:?}"
        );
        // Per GPU: an error, unsupported, out of range (garbage) or a list one shorter clears that GPU only.
        for bad in [
            vec![lim(a, Err(7)), lim(b, at(0))],
            vec![lim(a, Ok(None)), lim(b, at(0))],
            vec![lim(a, at(55)), lim(b, at(0))],
            vec![lim(a, at(i32::MIN)), lim(b, at(0))],
        ] {
            let c = recaps(&pnps, &ranges, &slots, decls.len(), Ok(bad.clone()));
            assert_eq!(c[0].0, None, "{bad:?}");
            assert!(c[1].0.is_some(), "the other GPU keeps its cap: {bad:?}");
            assert_eq!(
                c[0].1,
                Some(110.0),
                "the hotspot limit is the sensor range's: {bad:?}"
            );
        }
        let short = recaps(&pnps, &ranges, &slots, decls.len(), Ok(vec![lim(a, at(0))]));
        assert!(
            short[0].0.is_some() && short[1] == (None, Some(110.0)),
            "{short:?}"
        );
        assert_eq!(
            recaps(&pnps, &ranges, &slots, decls.len(), Ok(Vec::new())),
            failed
        );
        // A GPU without a slot (no valid PnP id) and slots pointing past the declarations are skipped.
        let none = recaps(
            &pnps,
            &ranges,
            &[None, Some(9)],
            decls.len(),
            Ok(vec![lim(a, at(0)), lim(b, at(0))]),
        );
        assert_eq!(none, [(None, None); 2]);
    }

    /// N4-GPUCAP-02: a power limit unknown at open (the tuning read failed then) is declared at the first re-read
    /// that gives it, once, and then sent with every read; the GPU without tuning keeps it unsupported; a later
    /// failed re-read withdraws nothing from the declaration and sends only the hotspot limit.
    #[test]
    fn a_power_limit_first_known_at_a_re_read_is_declared_then_sent() {
        use perfy_gpu_amd::adlx::{IntRange, PowerLimit};
        let a = r"PCI\VEN_1002&DEV_7550\4&1&0&0";
        let b = r"PCI\VEN_1002&DEV_13C0\3&2&0&0";
        let gpus = [facts(a, &["GPUUsage"]), facts(b, &["GPUUsage"])];
        let (mut decls, slots) = declare(&gpus);
        let pnps: Vec<String> = gpus.iter().map(|g| g.pnp.clone()).collect();
        let ranges = [(Some(242.0), Some(110.0)), (None, None)];
        // At open the tuning read failed: the hotspot limit only.
        let caps = add_caps(&mut decls, &slots, &caps_of(&pnps, &ranges, &[]));
        assert!(
            !declare_known_caps(&mut decls, &caps),
            "nothing new at open"
        );
        assert!(!decls[0].supported.contains(&AgentMetric::PowerLimit));
        assert!(decls[0].supported.contains(&AgentMetric::HotspotLimit));
        let tuned = Ok(Some(PowerLimit {
            range: IntRange {
                min: -30,
                max: 10,
                step: 1,
            },
            current_pct: 0,
        }));
        let good = || {
            Ok(vec![
                GpuPowerLimit {
                    pnp: Some(a.to_owned()),
                    limit: tuned,
                },
                GpuPowerLimit {
                    pnp: Some(b.to_owned()),
                    limit: Ok(None),
                },
            ])
        };
        // The first good re-read: declared, in canonical order, then sent.
        let caps = recaps(&pnps, &ranges, &slots, decls.len(), good());
        assert!(declare_known_caps(&mut decls, &caps));
        assert!(decls[0].supported.contains(&AgentMetric::PowerLimit));
        assert!(
            decls[0]
                .unsupported
                .iter()
                .all(|u| u.metric != AgentMetric::PowerLimit)
        );
        assert!(
            decls[1]
                .unsupported
                .iter()
                .any(|u| u.metric == AgentMetric::PowerLimit),
            "the GPU without tuning has none"
        );
        assert!(
            AgentMessage::Gpus(decls.clone()).to_payload().is_ok(),
            "canonical"
        );
        let sent = cap_values(&caps, &decls);
        assert!(
            sent.iter().any(|v| v.gpu == 0
                && v.metric == AgentMetric::PowerLimit
                && (v.value - 220.0).abs() < 0.1),
            "{sent:?}"
        );
        // The same answer again: no new declaration.
        let caps = recaps(&pnps, &ranges, &slots, decls.len(), good());
        assert!(!declare_known_caps(&mut decls, &caps));
        // A failed re-read later: the declaration stays; only the hotspot limit is sent (the collector marks the
        // power limit STALE until a good re-read).
        let caps = recaps(&pnps, &ranges, &slots, decls.len(), Err(-1));
        assert!(!declare_known_caps(&mut decls, &caps));
        assert!(decls[0].supported.contains(&AgentMetric::PowerLimit));
        assert_eq!(
            cap_values(&caps, &decls),
            [GpuValue {
                gpu: 0,
                metric: AgentMetric::HotspotLimit,
                value: 110.0
            }]
        );
    }

    /// SG3A-F14: a read whose GPUs differ from the declaration's, in number or order, is not used.
    #[test]
    fn a_changed_gpu_list_is_detected() {
        let read = |pnp: &str| GpuRead {
            pnp: Some(pnp.to_owned()),
            stamp: Some(1),
            values: Ok(Vec::new()),
        };
        let at_open = ["A".to_owned(), "B".to_owned()];
        assert!(same_gpus(&[read("A"), read("B")], &at_open));
        assert!(!same_gpus(&[read("B"), read("A")], &at_open), "swapped");
        assert!(!same_gpus(&[read("A")], &at_open), "one gone");
        assert!(
            !same_gpus(&[read("A"), read("B"), read("C")], &at_open),
            "one more"
        );
        let unknown = GpuRead {
            pnp: None,
            stamp: Some(1),
            values: Ok(Vec::new()),
        };
        assert!(!same_gpus(&[read("A"), unknown], &at_open), "an unread id");
    }

    /// SG3AR-F03: GPU-list mismatches in a row reopen after 1 s, 2 s, 4 s, ... up to 60 s, and a read whose list
    /// matches resets the wait.
    #[test]
    fn gpu_list_mismatches_in_a_row_back_off_to_a_minute() {
        let mut source = GpuSource::new(
            Options::for_this_process().unwrap(),
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
        );
        let now = Instant::now();
        let waits: Vec<u64> = (0..8)
            .map(|_| {
                source.gpu_list_changed(now);
                (source.next_open - now).as_secs()
            })
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert!(source.open.is_none());
        source.mismatch_wait = None;
        source.gpu_list_changed(now);
        assert_eq!(source.next_open - now, Duration::from_secs(1));
    }

    /// Item 447: a session dropped after its GPUs were declared (a failed read, a GPU-list change, a resume) and a
    /// reopen that is refused withdraws the declaration; before, `close` sent nothing once `open` was gone, and
    /// the collector kept the GPUs' series as supported, stale every second.
    #[test]
    fn a_refused_reopen_after_a_dropped_session_withdraws_the_declaration() {
        let mut source = GpuSource::new(
            Options {
                system32: r"C:\nowhere".to_owned(),
                install_dir: String::new(),
                settle_ms: 0,
            },
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
        );
        source.configure(&Configure {
            gpu: true,
            gpu_interval_ms: 1000,
        });
        // The state after a declaration with GPUs and a failed read: declared, no session, reopen due.
        source.declared = true;
        source.gpus_declared = true;
        source.sent_status = Some(SourceStatus::Ok);
        let now = Instant::now();
        source.next_open = now;
        let mut out = Vec::new();
        source.poll(now, &mut out);
        assert!(
            out.contains(&AgentMessage::Gpus(Vec::new())),
            "the declaration is withdrawn: {out:?}"
        );
        // Withdrawn once: the next refused reopen sends no second empty declaration.
        let mut again = Vec::new();
        source.next_open = now;
        source.poll(now, &mut again);
        assert!(
            !again.contains(&AgentMessage::Gpus(Vec::new())),
            "{again:?}"
        );
    }

    #[test]
    fn values_keep_declared_supported_readable_metrics_only() {
        let gpus = [facts(
            r"PCI\VEN_1002&DEV_7550\4&1&0&0",
            &["GPUUsage", "GPUFanSpeed"],
        )];
        let (decls, slots) = declare(&gpus);
        let v = |metric, value| MetricValue { metric, value };
        let sample = vec![GpuRead {
            pnp: Some(r"PCI\VEN_1002&DEV_7550\4&1&0&0".to_owned()),
            stamp: Some(1),
            values: Ok(vec![
                v("GPUUsage", Ok(25.0)),
                v("GPUFanSpeed", Err(12)),
                v("GPUTemperature", Ok(40.0)),
                v("GPUPower", Ok(57.0)),
            ]),
        }];
        assert_eq!(
            values(&sample, &[true], &slots, &decls),
            [GpuValue {
                gpu: 0,
                metric: AgentMetric::Usage,
                value: 0.25
            }]
        );
        assert_eq!(
            values(&sample, &[false], &slots, &decls),
            [],
            "a sample that did not advance sends nothing"
        );
    }

    /// One read of two GPUs with these ADLX timestamps (`None`: the read failed), each with its usage.
    fn stamped(stamps: [Option<i64>; 2]) -> Vec<GpuRead> {
        stamps
            .iter()
            .enumerate()
            .map(|(i, &stamp)| GpuRead {
                pnp: Some(format!("GPU{i}")),
                stamp,
                values: match stamp {
                    Some(_) => Ok(vec![MetricValue {
                        metric: "GPUUsage",
                        value: Ok(25.0),
                    }]),
                    None => Err(-1),
                },
            })
            .collect()
    }

    /// Item 309 (ING-07, BC-3047): a GPU's read whose ADLX timestamp did not advance since its previous read is not
    /// a new reading and sends no values, while the other GPU's read that advanced does; a timestamp that went back
    /// starts the comparison again from it; a failed read has none.
    #[test]
    fn a_read_whose_adlx_timestamp_did_not_advance_is_not_a_new_reading() {
        let mut stamps = Vec::new();
        let mut run = |s: [Option<i64>; 2]| advanced(&stamped(s), &mut stamps);
        assert_eq!(run([Some(1000), Some(5000)]), (vec![true, true], vec![]));
        assert_eq!(
            run([Some(2000), Some(5000)]),
            (vec![true, false], vec![]),
            "GPU 1 gave the same sample again"
        );
        assert_eq!(run([Some(3000), Some(5000)]), (vec![true, false], vec![]));
        assert_eq!(run([Some(3000), Some(6000)]), (vec![false, true], vec![]));
        assert_eq!(
            run([Some(500), Some(7000)]),
            (vec![false, true], vec![]),
            "a clock that went back"
        );
        assert_eq!(run([Some(1500), None]), (vec![true, false], vec![]));
        assert_eq!(
            run([Some(2500), Some(6500)]),
            (vec![true, false], vec![]),
            "a failed read keeps the GPU's last timestamp"
        );
        assert_eq!(run([Some(3500), Some(7500)]), (vec![true, true], vec![]));
    }

    /// One read of one GPU with the ADLX timestamp `stamp` and the usage `usage`, through [`advanced`].
    fn step(
        stamps: &mut Vec<Stamp>,
        stamp: i64,
        usage: f64,
    ) -> (Vec<bool>, Vec<(usize, StampState)>) {
        let read = vec![GpuRead {
            pnp: Some("GPU0".to_owned()),
            stamp: Some(stamp),
            values: Ok(vec![MetricValue {
                metric: "GPUUsage",
                value: Ok(usage),
            }]),
        }];
        advanced(&read, stamps)
    }

    /// Security review of item 309 (M2): a timestamp the driver does not keep (it stays while the values change)
    /// silenced the GPU for good, with no status. After three reads in a row whose values change while the timestamp
    /// stays, every read is sent without the check and the source is Degraded `NotSupported` naming the GPU, for as
    /// long as the session is open (N2: a later advance does not make the state flip back).
    #[test]
    fn a_timestamp_the_driver_does_not_keep_is_ignored_after_three_reads_and_reported() {
        let mut stamps = Vec::new();
        assert_eq!(step(&mut stamps, 1000, 0.10).0, [true]);
        assert_eq!(step(&mut stamps, 1000, 0.20).0, [false]);
        assert_eq!(step(&mut stamps, 1000, 0.30).0, [false]);
        assert_eq!(
            step(&mut stamps, 1000, 0.40),
            (vec![true], vec![(0, StampState::Unkept)])
        );
        assert_eq!(step(&mut stamps, 1000, 0.50).0, [true]);
        assert_eq!(
            step(&mut stamps, 1000, 0.50).0,
            [true],
            "a repeat cannot be told from an idle GPU's reading"
        );
        assert_eq!(step(&mut stamps, 2000, 0.60), (vec![true], vec![]));
        match stamp_status(&stamps) {
            Some(SourceStatus::Degraded {
                reason: ReasonCode::NotSupported,
                detail,
            }) => assert!(detail.contains("GPU 0"), "{detail}"),
            other => panic!("{other:?}"),
        }
    }

    /// Reads of one GPU at the ADLX timestamp 1000 until the driver is taken not to keep it (the usage 0.10 to 0.40).
    fn unkept() -> Vec<Stamp> {
        let mut stamps = Vec::new();
        for usage in [0.10, 0.20, 0.30, 0.40] {
            step(&mut stamps, 1000, usage);
        }
        assert!(stamps[0].unkept);
        stamps
    }

    /// Security review of item 309 (N2): without a kept timestamp an idle GPU repeated its values three reads in a
    /// row, was judged frozen, then flipped back with its next change and needed three more reads, so the status
    /// went from Hung to Ok to NotSupported with the load, a warning each time. An idle stretch shorter than
    /// [`UNKEPT_FROZEN_READS`] now keeps the GPU's state and sends every read.
    #[test]
    fn an_idle_gpu_whose_timestamp_is_not_kept_keeps_its_state_and_values() {
        let mut stamps = unkept();
        let mut sent = 0;
        let mut changes = Vec::new();
        for _ in 1..UNKEPT_FROZEN_READS {
            let (fresh, changed) = step(&mut stamps, 1000, 0.40);
            sent += fresh.iter().filter(|&&f| f).count();
            changes.extend(changed);
        }
        let (fresh, changed) = step(&mut stamps, 1000, 0.45);
        sent += fresh.iter().filter(|&&f| f).count();
        changes.extend(changed);
        assert_eq!(
            (sent, changes),
            (usize::try_from(UNKEPT_FROZEN_READS).unwrap(), vec![])
        );
    }

    /// Security review of item 309 (N2): without a kept timestamp, a sample is frozen only after
    /// [`UNKEPT_FROZEN_READS`] reads in a row that repeat its values; Degraded `Hung` names the count, and the next
    /// change goes back to the state of a timestamp that is not kept (not to a kept one).
    #[test]
    fn a_sample_without_a_kept_timestamp_is_frozen_after_sixty_repeats() {
        let mut stamps = unkept();
        for _ in 1..UNKEPT_FROZEN_READS {
            step(&mut stamps, 1000, 0.40);
        }
        assert_eq!(
            step(&mut stamps, 1000, 0.40),
            (vec![false], vec![(0, StampState::Frozen)])
        );
        match stamp_status(&stamps) {
            Some(SourceStatus::Degraded {
                reason: ReasonCode::Hung,
                detail,
            }) => assert!(detail.contains("for 60 reads in a row"), "{detail}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            step(&mut stamps, 1000, 0.50),
            (vec![true], vec![(0, StampState::Unkept)])
        );
    }

    /// Security review of item 309 (N2): values compare bit for bit, so a NaN repeats as itself: three reads that
    /// repeat the timestamp and a NaN are a frozen sample, not values that change under a timestamp the driver
    /// does not keep.
    #[test]
    fn a_nan_that_repeats_is_a_repeat() {
        let mut stamps = Vec::new();
        assert_eq!(step(&mut stamps, 1000, f64::NAN).0, [true]);
        step(&mut stamps, 1000, f64::NAN);
        step(&mut stamps, 1000, f64::NAN);
        assert_eq!(
            step(&mut stamps, 1000, f64::NAN),
            (vec![false], vec![(0, StampState::Frozen)])
        );
    }

    /// Security review of item 309 (M2): a sample whose timestamp and values both stay for three reads in a row is
    /// frozen: nothing is sent and the source is Degraded `Hung` naming the GPU; values that change again end it.
    #[test]
    fn a_frozen_sample_is_not_sent_and_reported_after_three_reads() {
        let mut stamps = Vec::new();
        assert_eq!(step(&mut stamps, 1000, 0.10).0, [true]);
        assert_eq!(step(&mut stamps, 1000, 0.10).0, [false]);
        assert_eq!(step(&mut stamps, 1000, 0.10).0, [false]);
        assert_eq!(
            step(&mut stamps, 1000, 0.10),
            (vec![false], vec![(0, StampState::Frozen)])
        );
        match stamp_status(&stamps) {
            Some(SourceStatus::Degraded {
                reason: ReasonCode::Hung,
                detail,
            }) => assert!(detail.contains("GPU 0 is frozen"), "{detail}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            step(&mut stamps, 1000, 0.20),
            (vec![false], vec![(0, StampState::Kept)])
        );
        assert_eq!(stamp_status(&stamps), None);
    }

    /// Item 309 (ING-07): the values of a read are those of the GPUs whose sample advanced.
    #[test]
    fn only_the_gpus_whose_sample_advanced_send_values() {
        let gpus = [
            facts(r"PCI\VEN_1002&DEV_7550\4&1&0&0", &["GPUUsage"]),
            facts(r"PCI\VEN_1002&DEV_13C0\4&2&0&0", &["GPUUsage"]),
        ];
        let (decls, slots) = declare(&gpus);
        let mut stamps = Vec::new();
        let first = stamped([Some(1000), Some(1000)]);
        let (fresh, _) = advanced(&first, &mut stamps);
        assert_eq!(values(&first, &fresh, &slots, &decls).len(), 2);
        let second = stamped([Some(2000), Some(1000)]);
        let (fresh, _) = advanced(&second, &mut stamps);
        assert_eq!(
            values(&second, &fresh, &slots, &decls),
            [GpuValue {
                gpu: 0,
                metric: AgentMetric::Usage,
                value: 0.25
            }]
        );
    }
}

/// The `hw` tier (testing.md §3): this machine's ADLX values against its known ranges (capabilities.md §6, the
/// support ranges ADLX reports here) and the used VRAM against D3DKMT's resident local bytes.
#[cfg(test)]
mod hw_tests {
    use super::*;
    use perfy_win::d3dkmt;

    const RX_9070: &str = "DEV_7550";
    const IGPU: &str = "DEV_13C0";

    /// This machine's profile (`tests/machines/profile.rs`, read at run time): whether the integrated GPU is on, and
    /// the discrete GPU's board-power sensor maximum.
    #[path = "../../../../../tests/machines/profile.rs"]
    mod machine_profile;

    /// One GPU's read: PnP id, declared metrics, SI values.
    type GpuRead = (String, Vec<AgentMetric>, Vec<(AgentMetric, f64)>);

    /// Opens ADLX, waits for the driver's first period, and reads every GPU once.
    fn read_once() -> Vec<GpuRead> {
        let m = Monitor::open(&Options::for_this_process().unwrap()).unwrap();
        let gpus = m.gpus().unwrap();
        let (decls, slots) = declare(&gpus);
        std::thread::sleep(Duration::from_millis(1100));
        let sample = m.sample().unwrap();
        let values = values(&sample, &vec![true; sample.len()], &slots, &decls);
        gpus.iter()
            .zip(&slots)
            .filter_map(|(g, slot)| {
                let i = (*slot)?;
                let decl = decls.get(usize::from(i))?;
                let v = values
                    .iter()
                    .filter(|v| v.gpu == i)
                    .map(|v| (v.metric, v.value))
                    .collect();
                Some((g.pnp.clone(), decl.supported.clone(), v))
            })
            .collect()
    }

    fn range_of(gpu: &str, metric: AgentMetric) -> (f64, f64) {
        const MIB: f64 = 1_048_576.0;
        match (gpu, metric) {
            (_, AgentMetric::Usage | AgentMetric::FanDuty) => (0.0, 1.0),
            (RX_9070, AgentMetric::Clock) => (0.0, 4450e6),
            (RX_9070, AgentMetric::MemoryClock) => (0.0, 3000e6),
            (RX_9070, AgentMetric::BoardPower) => (
                0.0,
                machine_profile::this_machine().discrete_gpu_number("board_power_w_max"),
            ),
            (RX_9070, AgentMetric::FanSpeed) => (0.0, 6600.0),
            (RX_9070, AgentMetric::VramUsed) => (0.0, 16_304.0 * MIB),
            (RX_9070, AgentMetric::Voltage) => (0.0, 1.2),
            (IGPU, AgentMetric::VramUsed) => (0.0, 2048.0 * MIB),
            (IGPU, AgentMetric::Clock | AgentMetric::MemoryClock) => (0.0, 4000e6),
            (IGPU, AgentMetric::Voltage) => (0.0, 1.55),
            (_, AgentMetric::Temperature) => (15.0, 100.0),
            (_, AgentMetric::HotspotTemperature | AgentMetric::MemoryTemperature) => (15.0, 110.0),
            _ => metric.range(),
        }
    }

    /// SG3AR-F03, on the real read path: after a read whose GPU list differs from the one at open (an id the
    /// reads never return is added to the list at open), the source does not reopen ADLX before 1 s.
    #[test]
    fn hw_a_gpu_list_mismatch_does_not_reopen_at_the_next_poll() {
        let mut source = GpuSource::new(
            Options::for_this_process().unwrap(),
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
        );
        source.configure(&perfy_wire::agent::Configure {
            gpu: true,
            gpu_interval_ms: 1000,
        });
        let mut out = Vec::new();
        let t0 = Instant::now();
        source.poll(t0, &mut out);
        let open = source.open.as_mut().expect("ADLX opens");
        open.pnps.push(r"PCI\VEN_0000&DEV_0000\0".to_owned());
        let read_at = source.next_read.max(t0);
        source.poll(read_at, &mut out);
        assert!(source.open.is_none(), "closed after the mismatch");
        source.poll(read_at + Duration::from_millis(100), &mut out);
        source.poll(read_at + Duration::from_millis(900), &mut out);
        assert!(source.open.is_none(), "reopened within 1 s of the mismatch");
        source.poll(read_at + Duration::from_secs(1), &mut out);
        assert!(source.open.is_some(), "reopened after 1 s");
    }

    /// Every declared metric of the RX 9070, and of the integrated GPU while the machine profile says it is on,
    /// reads within this machine's ranges (while the profile says the integrated GPU is switched off, ADLX does not
    /// list it); the RX 9070 declares the eleven metrics of capabilities.md §6 and its hotspot is not below its
    /// edge temperature (2 °C slack).
    #[test]
    fn hw_adlx_values_are_in_this_machines_ranges() {
        let read = read_once();
        for (pnp, _, values) in &read {
            eprintln!("{}: {values:?}", monitor::hardware_id(pnp));
        }
        let find = |id: &str| {
            read.iter()
                .find(|(pnp, _, _)| pnp.contains(id))
                .unwrap_or_else(|| panic!("no {id} in {read:?}"))
        };
        let (_, dgpu_declared, dgpu) = find(RX_9070);
        assert_eq!(dgpu_declared.len(), 11, "{dgpu_declared:?}");
        let checked = if machine_profile::this_machine().integrated_gpu_on() {
            vec![RX_9070, IGPU]
        } else {
            assert!(
                read.iter().all(|(pnp, _, _)| !pnp.contains(IGPU)),
                "the machine profile says the integrated GPU is switched off, but ADLX lists it: set `enabled` in {}",
                machine_profile::path().display()
            );
            vec![RX_9070]
        };
        for id in checked {
            let (_, declared, values) = find(id);
            for m in declared {
                let v = values
                    .iter()
                    .find(|(x, _)| x == m)
                    .unwrap_or_else(|| panic!("{id} {m:?} did not read"))
                    .1;
                let (lo, hi) = range_of(id, *m);
                assert!(
                    (lo..=hi).contains(&v),
                    "{id} {m:?} = {v} outside {lo}..={hi}"
                );
            }
        }
        let get = |m| dgpu.iter().find(|(x, _)| *x == m).map(|(_, v)| *v);
        let (edge, hotspot) = (
            get(AgentMetric::Temperature),
            get(AgentMetric::HotspotTemperature),
        );
        assert!(
            hotspot.unwrap() + 2.0 >= edge.unwrap(),
            "{hotspot:?} {edge:?}"
        );
    }

    /// D3DKMT bytes resident in the local (non-aperture) segments of the hardware GPU `id`.
    fn resident_local(id: &str) -> u64 {
        let adapter = d3dkmt::adapters()
            .unwrap()
            .into_iter()
            .find(|a| {
                a.adapter_type().is_ok_and(d3dkmt::is_hardware_render)
                    && a.pnp_key(0)
                        .is_ok_and(|k| k.to_ascii_uppercase().contains(id))
            })
            .unwrap_or_else(|| panic!("no D3DKMT adapter {id}"));
        let stats = adapter.statistics().unwrap();
        (0..stats.segments)
            .filter_map(|i| adapter.segment_statistics(i).ok())
            .filter(|s| !s.aperture)
            .map(|s| s.bytes_resident)
            .sum()
    }

    /// ADLX "MB" are MiB (M0b.6): the RX 9070's used VRAM as MiB × 2^20 is within 1 % of the bytes D3DKMT
    /// reports resident in its local segments at the same moment (the median of five reads, so that an
    /// allocation between the two reads does not decide).
    #[test]
    fn hw_adlx_used_vram_agrees_with_d3dkmt_within_1_percent() {
        let m = Monitor::open(&Options::for_this_process().unwrap()).unwrap();
        let gpus = m.gpus().unwrap();
        let (decls, slots) = declare(&gpus);
        let i = gpus
            .iter()
            .position(|g| g.pnp.contains(RX_9070))
            .and_then(|p| slots[p])
            .expect("the RX 9070");
        std::thread::sleep(Duration::from_millis(1100));
        let mut errors = Vec::new();
        for _ in 0..5 {
            let sample = m.sample().unwrap();
            let reference = resident_local(RX_9070);
            let used = values(&sample, &vec![true; sample.len()], &slots, &decls)
                .into_iter()
                .find(|v| v.gpu == i && v.metric == AgentMetric::VramUsed)
                .expect("used VRAM")
                .value;
            errors.push((used - reference as f64).abs() / reference as f64);
            std::thread::sleep(Duration::from_millis(1000));
        }
        errors.sort_by(f64::total_cmp);
        eprintln!("used VRAM relative errors against D3DKMT: {errors:?}");
        assert!(errors[2] <= 0.01, "{errors:?}");
    }

    /// Item 309 (ING-07): on this machine, reads a second apart (the agent's interval) carry samples whose ADLX
    /// timestamp advanced on every GPU, so the rule that leaves out a sample that did not advance drops nothing in
    /// normal operation; the timestamp counts milliseconds: a second's sleep advances it by 500 to 10 000, a bound
    /// that a loaded PC's longer sleeps cannot break (security review of item 309, I2: 800 to 1 500 could) and that
    /// microseconds (about 1 000 000) or seconds (1) would fail.
    #[test]
    fn hw_adlx_timestamps_advance_between_reads_a_second_apart() {
        let m = Monitor::open(&Options::for_this_process().unwrap()).unwrap();
        let mut stamps = Vec::new();
        let mut last = Vec::new();
        for read in 0..5 {
            let sample = m.sample().unwrap();
            let (fresh, _) = advanced(&sample, &mut stamps);
            assert!(
                fresh.iter().all(|f| *f),
                "read {read}: {fresh:?} {stamps:?}"
            );
            let now: Vec<i64> = sample.iter().filter_map(|r| r.stamp).collect();
            if read > 0 {
                for (a, b) in last.iter().zip(&now) {
                    assert!((500..=10_000).contains(&(b - a)), "{a} -> {b}");
                }
            }
            last = now;
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}
