//! The `adlx` provider (M4a.3, sensors.md §5.4 and §5.6): the GPU values the console session's agent reads through
//! ADLX, on `gpu/<PnP instance id>`, every second. The `adl` (M4a.7) and `nvml` (CP.1, NVIDIA GPUs, sensors.md §5.7)
//! providers write the agent's metrics of their sources the same way and follow the `adlx` provider's verdicts; the
//! judge takes an NVIDIA GPU's NVML die temperature where an AMD GPU has its ADLX edge temperature.
//!
//! - Series: one per (GPU, metric) the active agent declared supported, for GPUs the collector knows from D3DKMT
//!   (the hub refuses others). When the declaration changes (a new agent, a resume, `[vendors] adlx` toggled) the
//!   provider reports it (`description_changed`) and the runtime registers the new series before the next tick.
//! - Values: the latest reading, written once, at the first tick that finds it; the next ticks write nothing for the
//!   series while the reading is at most one GPU interval plus 0.8 s old (QPC of the agent's read against the tick's
//!   QPC); after that STALE (item 309, ING-12, DEC-223; before, the reading was written again for two intervals and
//!   0.5 s). The agent sends no values of a GPU whose ADLX sample did not advance (ING-07).
//! - Status: no agent in the console session is `Absent{NoAgentInSession}`; the agent's own GPU status (a refused
//!   runtime: `HashNotAllowListed`, `SignatureInvalid`, ...; `DisabledByConfig`; `NotPresent`) is reported as
//!   `Absent` with its reason, so the source shows why and recovers by itself.
//! - Cross-check (SG3a-03): the edge temperature is compared with D3DKMT's `ADAPTERPERFDATA` temperature of the same
//!   GPU; after [`DISAGREE_TICKS`] consecutive seconds more than [`DISAGREE_C`] apart, every value of that GPU is
//!   written invalid with SOURCE_ERROR (so analytics and advice never use it) until they agree again, and from the
//!   first disagreeing second until then it is written invalid with STALE (item 309, ING-07: those seconds were
//!   written as readings). When D3DKMT
//!   has a temperature for the GPU, a missing or stale agent edge temperature counts as a disagreement
//!   (SG3A-F02): an agent cannot pass the check by leaving the temperature out. The `adlx` provider judges every
//!   GPU of the declaration, whatever metrics it declares (SG3AR-F01: a GPU declared with the ADL metric only is
//!   judged too), and keeps the verdicts in the hub ([`AgentHub::set_gpu_verdicts`]). A provider without a
//!   reference of its own (`adl`) follows them (from the previous tick when it samples first), and every provider
//!   writes the values of a GPU without a recent verdict invalid with SOURCE_ERROR, so no value is used unjudged.
//!   A GPU without a D3DKMT temperature has nothing to compare: its verdict is "not excluded". A GPU that was
//!   compared keeps its verdict for [`HOLD_TICKS`] ticks while its reference cannot be read (a settle time of the
//!   D3DKMT calls, adapters that wait to be opened again), so an exclusion does not end with the reference; a GPU
//!   the declaration drops keeps its state the same way (ticks it is not judged count as ticks without a
//!   reference), so dropping and declaring it again does not end it either (review R2 L1). The PDH
//!   engine-utilisation cross-check of SG3a-03 is deferred (DEC-100 item 6).

use crate::agent_hub::{AgentHub, Verdict};
use perfy_collect::provider::{Cadence, FrameWriter, Provider, ProviderError, TickCtx};
use perfy_collect::providers::gpu_settle::{Gate, SLOW_READ};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::{QpcInstant, qpc_micros_between};
use perfy_wire::agent::AgentMetric;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The source name of the ADLX series.
pub const SOURCE: &str = "adlx";
/// The source name of the ADL PMLog series.
pub const SOURCE_ADL: &str = "adl";
/// The source name of the NVML series (CP.1): written like `adl`'s, following the `adlx` provider's verdicts.
pub const SOURCE_NVML: &str = "nvml";
/// Largest edge-temperature difference to D3DKMT that still agrees, in °C.
pub const DISAGREE_C: f64 = 10.0;
/// Consecutive disagreeing seconds after which a GPU's values are not used.
pub const DISAGREE_TICKS: u32 = 10;
/// Ticks without a reference for which a compared GPU keeps its verdict: longer than the longest settle time of
/// the D3DKMT calls (60 s) plus the wait before stale adapters are opened again (30 s).
pub const HOLD_TICKS: u32 = 120;
/// Most GPUs the cross-check keeps a state for. A state exists only for a GPU that was compared with its D3DKMT
/// reference, so for a hardware adapter of this PC with a D3DKMT temperature, whatever the agent declares; no PC
/// has 64 of them, so the cap is never reached in practice and only bounds the map (AGENTS.md section 15). Past it,
/// states that are not excluded go first, so an excluded state goes only when more than 64 GPUs are excluded.
pub const MAX_COMPARED: usize = 64;

/// The reference temperature of a GPU (D3DKMT), if it has one now.
pub type Reference = Box<dyn FnMut(&EntityKey) -> Option<f64> + Send>;

/// How long after the last enumeration a read that failed, or a GPU the kept list does not have, opens the adapters
/// again (a handle may predate a driver reset or a device change; as the temperature provider, at most every 30 s).
pub const REOPEN_AFTER: Duration = Duration::from_secs(30);

/// The answer of a D3DKMT call through the settle gate: `None` when a settle time runs and nothing was called.
type Gated<T> = Option<Result<T, perfy_win::Error>>;

/// The D3DKMT calls of the reference, each through the settle gate of the collector's D3DKMT calls (sensors.md
/// §5.3, item 261): `None` when a settle time runs and nothing was called.
trait ReferenceSource: Send {
    type Adapter: Send;
    /// The hardware GPUs and their adapters.
    fn enumerate(&mut self) -> Gated<Vec<(EntityKey, Self::Adapter)>>;
    /// The `ADAPTERPERFDATA` temperature of `adapter`, in tenths of a degree Celsius.
    fn read(&mut self, adapter: &Self::Adapter) -> Gated<u32>;
}

/// The collector's D3DKMT calls behind [`Gate::global`].
struct D3dkmt;

impl ReferenceSource for D3dkmt {
    type Adapter = perfy_win::d3dkmt::Adapter;

    fn enumerate(&mut self) -> Gated<Vec<(EntityKey, Self::Adapter)>> {
        perfy_collect::providers::gpu::inventory_gated().map(|result| {
            result.map(|inv| {
                inv.gpus
                    .into_iter()
                    .map(|g| (g.entity, g.adapter))
                    .collect()
            })
        })
    }

    fn read(&mut self, adapter: &Self::Adapter) -> Gated<u32> {
        Gate::global().call_timed(SLOW_READ, || {
            adapter.perf_data(0).map(|p| p.temperature_deci_c)
        })
    }
}

/// The adapters of the reference. The list is kept only from an enumeration that succeeded (BC-784): until one
/// does, the reference answers nothing and asks again at its next call (the gate paces the calls). A read that
/// fails or a GPU the list does not have opens the adapters again, [`REOPEN_AFTER`] after the last enumeration;
/// the kept list stays meanwhile and when that enumeration is not made or fails.
struct Adapters<S: ReferenceSource> {
    source: S,
    list: Option<Vec<(EntityKey, S::Adapter)>>,
    /// When the last enumeration was asked for.
    asked: Option<Instant>,
    /// A read failed, or a GPU was not in the list, since the list was taken.
    reopen: bool,
}

impl<S: ReferenceSource> Adapters<S> {
    fn new(source: S) -> Adapters<S> {
        Adapters {
            source,
            list: None,
            asked: None,
            reopen: false,
        }
    }

    /// The D3DKMT temperature of `entity` at `now`, in °C, if it has a plausible one.
    fn temperature(&mut self, entity: &EntityKey, now: Instant) -> Option<f64> {
        let due = self.list.is_none()
            || (self.reopen
                && self
                    .asked
                    .is_none_or(|at| now.saturating_duration_since(at) >= REOPEN_AFTER));
        if due {
            self.asked = Some(now);
            if let Some(Ok(list)) = self.source.enumerate() {
                self.list = Some(list);
                self.reopen = false;
            }
        }
        let list = self.list.as_ref()?;
        let Some((_, adapter)) = list.iter().find(|(e, _)| e == entity) else {
            self.reopen = true;
            return None;
        };
        let deci = match self.source.read(adapter)? {
            Ok(deci) => deci,
            Err(_) => {
                self.reopen = true;
                return None;
            }
        };
        // An implausible reference (DEC-125) is no reference: it cannot judge the agent's values.
        let range = perfy_model::metrics::plausible_range("gpu.temp");
        perfy_collect::providers::gpu::temperature_celsius(deci)
            .ok()
            .filter(|c| range.is_none_or(|r| r.contains(*c)))
    }
}

/// The D3DKMT reference: `ADAPTERPERFDATA` temperature of the hardware GPUs, every call through the settle gate.
pub fn d3dkmt_reference() -> Reference {
    let mut adapters = Adapters::new(D3dkmt);
    Box::new(move |entity| adapters.temperature(entity, Instant::now()))
}

/// The `adlx` provider, the `adl` provider for the ADL PMLog metric (memory activity, M4a.7) and the `nvml`
/// provider (CP.1): one provider per source, each writing the agent's metrics of its source
/// ([`AgentMetric::source`]). [`crate::agent_hub::providers`] lists them for both hosts.
pub struct GpuProvider {
    hub: Arc<AgentHub>,
    source: &'static str,
    generation: Option<u64>,
    series: Vec<(EntityKey, AgentMetric)>,
    /// Every GPU of the declaration, whatever its metrics: the GPUs the judge judges (SG3AR-F01).
    declared: Vec<EntityKey>,
    /// The D3DKMT reference of the judge (`adlx`); `None` for a provider that follows the hub's verdicts (`adl`,
    /// `nvml`).
    reference: Option<Reference>,
    disagree: HashMap<EntityKey, Compared>,
    /// Per series, the QPC time of the reading written last (item 309, ING-12, DEC-223): a later tick that finds
    /// the same reading writes nothing.
    written: HashMap<(EntityKey, AgentMetric), u64>,
}

/// The cross-check state of a GPU that was compared with its reference.
#[derive(Debug, Default, Clone, Copy)]
struct Compared {
    /// Consecutive ticks that disagreed.
    count: u32,
    /// Consecutive ticks without a reference since the last comparison.
    without: u32,
}

impl GpuProvider {
    /// The provider of `source` (`adlx`, `adl` or `nvml`). With a `reference` (the D3DKMT temperature of a GPU) it judges
    /// every declared GPU at each tick; without one it follows the judge's verdicts in the hub.
    pub fn new(
        hub: Arc<AgentHub>,
        source: &'static str,
        reference: Option<Reference>,
    ) -> GpuProvider {
        let mut p = GpuProvider {
            hub,
            source,
            generation: None,
            series: Vec::new(),
            declared: Vec::new(),
            reference,
            disagree: HashMap::new(),
            written: HashMap::new(),
        };
        p.refresh();
        p
    }

    /// Takes the active agent's declaration; true when it differs from the one described.
    fn refresh(&mut self) -> bool {
        let (generation, gpus) = match self.hub.gpus() {
            Some((generation, gpus)) => (Some(generation), gpus),
            None => (None, Vec::new()),
        };
        let mut declared: Vec<EntityKey> = gpus.iter().map(|g| g.entity.clone()).collect();
        declared.dedup();
        let series: Vec<(EntityKey, AgentMetric)> = gpus
            .into_iter()
            .flat_map(|g| {
                let entity = g.entity;
                g.supported.into_iter().map(move |m| (entity.clone(), m))
            })
            .filter(|(_, m)| m.source() == self.source)
            .collect();
        let changed = series != self.series;
        self.written.retain(|key, _| series.contains(key));
        self.generation = generation;
        self.series = series;
        self.declared = declared;
        changed
    }

    fn interval(&self) -> Duration {
        Duration::from_millis(u64::from(self.hub.configure().gpu_interval_ms))
    }

    /// How old the edge temperature the judge compares, and a verdict, may be: two GPU intervals and 0.5 s, so a
    /// single read the agent missed or left out (ING-07) does not count as a disagreement.
    fn max_age(&self) -> Duration {
        self.interval() * 2 + Duration::from_millis(500)
    }

    /// How long a reading is carried (item 309, ING-12, DEC-223): one GPU interval and 0.8 s. A reading is written
    /// once, at the first tick that finds it; within the carry the next ticks write nothing for the series; after
    /// it the series is STALE. It was two intervals and 0.5 s of repeated values. The agent reads every interval and
    /// stamps the read when it ends, about 0.1 s late at most, so 0.8 s leaves 0.7 s to spare; the slack is the
    /// broker's ([`crate::broker_client::CARRY_SLACK`]), one rule for every source.
    fn carry(&self) -> Duration {
        self.interval() + crate::broker_client::CARRY_SLACK
    }

    /// The verdict on the GPU `entity` against `reference` (its D3DKMT temperature, if it has one now): excluded
    /// after [`DISAGREE_TICKS`] disagreeing ticks in a row, suspect while fewer disagreed in a row (item 309,
    /// ING-07: its values are not used from the first disagreeing tick on, where they were used for 9 s), agreeing
    /// otherwise. With a reference, a missing or stale edge temperature (`edge` `None`) disagrees. Without one there
    /// is nothing to compare: a GPU that was never compared agrees, and a GPU that was keeps its count and, when it is
    /// excluded, its exclusion for [`HOLD_TICKS`] ticks (the reference is not read during a settle time of the D3DKMT
    /// calls or before stale adapters are opened again, and an exclusion must not end for that), then counts as a GPU
    /// without a D3DKMT temperature. A count below [`DISAGREE_TICKS`] is not held as Suspect without a reference: a
    /// settle time of up to a minute would keep the GPU's values STALE for nothing compared (security review of item
    /// 309, L1); it agrees until the reference is read again, which then goes on from the kept count.
    fn judge(&mut self, entity: &EntityKey, reference: Option<f64>, edge: Option<f64>) -> Verdict {
        let of = |count: u32| match count {
            0 => Verdict::Agrees,
            c if c >= DISAGREE_TICKS => Verdict::Excluded,
            _ => Verdict::Suspect,
        };
        let Some(reference) = reference else {
            let Some(compared) = self.disagree.get_mut(entity) else {
                return Verdict::Agrees;
            };
            compared.without = compared.without.saturating_add(1);
            if compared.without > HOLD_TICKS {
                self.disagree.remove(entity);
                return Verdict::Agrees;
            }
            return if compared.count >= DISAGREE_TICKS {
                Verdict::Excluded
            } else {
                Verdict::Agrees
            };
        };
        let compared = self.disagree.entry(entity.clone()).or_default();
        compared.without = 0;
        match edge {
            Some(a) if (a - reference).abs() <= DISAGREE_C => compared.count = 0,
            _ => compared.count = compared.count.saturating_add(1),
        }
        of(compared.count)
    }

    /// After the verdicts of a tick: the state of a compared GPU the declaration no longer lists is kept as for a
    /// declared GPU without a reference (review R2 L1, BC-2983). Each tick it is not judged counts as one without a
    /// comparison, and the state goes after [`HOLD_TICKS`] such ticks, so an agent that drops a GPU and declares it
    /// again meets its count and its verdict instead of a GPU never compared. Past [`MAX_COMPARED`] states, the
    /// states that are not excluded go before the excluded ones (an agent must not evict an exclusion by declaring
    /// other GPUs, review R2-b finding 2), undeclared GPUs before declared ones within each group, and those closest
    /// to the end of their hold first.
    fn hold_undeclared(&mut self) {
        let declared = &self.declared;
        self.disagree.retain(|entity, compared| {
            if declared.contains(entity) {
                return true;
            }
            compared.without = compared.without.saturating_add(1);
            compared.without <= HOLD_TICKS
        });
        while self.disagree.len() > MAX_COMPARED {
            let last = self
                .disagree
                .iter()
                .max_by_key(|(entity, compared)| {
                    (
                        compared.count < DISAGREE_TICKS,
                        !declared.contains(entity),
                        compared.without,
                    )
                })
                .map(|(entity, _)| entity.clone());
            let Some(last) = last else {
                break;
            };
            self.disagree.remove(&last);
        }
    }
}

impl Provider for GpuProvider {
    fn source(&self) -> &str {
        self.source
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.series
            .iter()
            .filter_map(|(entity, m)| {
                perfy_model::metrics::desc(m.metric(), entity.clone(), self.source).ok()
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn description_changed(&mut self) -> bool {
        let generation = self.hub.gpus().map(|(g, _)| g);
        generation != self.generation && self.refresh()
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        if self.hub.no_agent_in_session() {
            return Err(ProviderError::Absent {
                reason: ReasonCode::NoAgentInSession,
                detail: "no agent in the console session".to_owned(),
            });
        }
        // L-1 (security review of #120): the agent's reason as received, never one only the collector derives.
        match self.hub.gpu_status() {
            Some(SourceStatus::Unavailable { reason, detail }) => {
                return Err(ProviderError::Absent {
                    reason: reason.received(),
                    detail: perfy_model::sanitize::text(&detail, perfy_model::sanitize::MAX_DETAIL),
                });
            }
            Some(SourceStatus::Disabled { reason }) => {
                return Err(ProviderError::Absent {
                    reason: reason.received(),
                    detail: "the agent's GPU source is off".to_owned(),
                });
            }
            // Security review of item 309 (M2): the agent sends values but works in part (a GPU whose ADLX timestamp
            // the driver does not advance, or whose sample is frozen): the values are written and the source is
            // Degraded with the agent's reason as received.
            Some(SourceStatus::Degraded { reason, detail }) => out.degraded(
                reason.received(),
                perfy_model::sanitize::text(&detail, perfy_model::sanitize::MAX_DETAIL),
            ),
            Some(SourceStatus::Ok) | None => {}
        }
        let max_age = i64::try_from(self.max_age().as_micros()).unwrap_or(i64::MAX);
        let fresh = |hub: &AgentHub, entity: &EntityKey, metric| {
            hub.reading(entity, metric).filter(|r| {
                qpc_micros_between(QpcInstant(r.qpc), ctx.qpc, ctx.qpc_frequency) <= max_age
            })
        };
        if self.reference.is_some() {
            let mut verdicts = Vec::with_capacity(self.declared.len());
            for entity in self.declared.clone() {
                let reference = self.reference.as_mut().and_then(|r| r(&entity));
                // ADLX's edge temperature, or NVML's die temperature for an NVIDIA GPU (CP.1).
                let edge = fresh(&self.hub, &entity, AgentMetric::Temperature)
                    .or_else(|| fresh(&self.hub, &entity, AgentMetric::NvmlTemperature))
                    .map(|r| r.value);
                let verdict = self.judge(&entity, reference, edge);
                verdicts.push((entity, verdict));
            }
            self.hold_undeclared();
            self.hub.set_gpu_verdicts(ctx.qpc.0, verdicts);
        }
        // A GPU's values are used only with a recent verdict that it agrees: without one (no judge, or a judge that
        // stopped) they cannot be cross-checked (SG3AR-F01).
        let verdict = |entity: &EntityKey| match self.hub.gpu_verdict(entity) {
            Some((qpc, verdict))
                if qpc_micros_between(QpcInstant(qpc), ctx.qpc, ctx.qpc_frequency).abs()
                    <= max_age =>
            {
                Some(verdict)
            }
            _ => None,
        };
        let carry = i64::try_from(self.carry().as_micros()).unwrap_or(i64::MAX);
        for (i, (entity, metric)) in self.series.iter().enumerate() {
            match verdict(entity) {
                None | Some(Verdict::Excluded) => out.invalid(i, SampleFlags::SOURCE_ERROR),
                // Item 309 (ING-07): while the GPU's edge temperature disagrees with D3DKMT's, its values are not
                // readings that can be used: no value, STALE, from the first disagreeing tick.
                Some(Verdict::Suspect) => out.invalid(i, SampleFlags::STALE),
                Some(Verdict::Agrees) => {
                    let reading = self.hub.reading(entity, *metric).filter(|r| {
                        qpc_micros_between(QpcInstant(r.qpc), ctx.qpc, ctx.qpc_frequency) <= carry
                    });
                    let key = (entity.clone(), *metric);
                    match reading {
                        // Item 309 (ING-12): written at an earlier tick; nothing again.
                        Some(r) if self.written.get(&key) == Some(&r.qpc) => {}
                        Some(r) => {
                            out.put(i, r.value);
                            self.written.insert(key, r.qpc);
                        }
                        None => out.invalid(i, SampleFlags::STALE),
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "agent_gpu_tests.rs"]
mod tests;
