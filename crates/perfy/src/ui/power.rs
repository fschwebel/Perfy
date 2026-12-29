//! The estimated whole-PC power in the window (DEC-144, sensors.md §17): which series feed it, the live estimate and
//! its 15-minute ring for Now, and the words of a missing input. The arithmetic is `perfy_model::power`; nothing is
//! collected for it.

use crate::ui::cpu_view::{CpuEntity, Topology, parse_entity};
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::model::{Domain, Model, SeriesInfo};
use crate::ui::pages::now::{gpu_item, pci_id};
use crate::ui::prefs::PowerSetting;
use crate::ui::source::{ColumnMeans, MAX_MEANS_PX, SourceError};
use perfy_model::identity::SeriesId;
use perfy_model::power::{self, Energy, Estimate, Input, Inputs, Missing, Psu};
use perfy_model::time::Timestamp;
use perfy_wire::ui::{SeriesData, SeriesQuery, Tier};
use std::collections::BTreeMap;

/// The label every estimated value carries.
pub const ESTIMATED: &str = "estimated";

/// The note of an energy derived from minute or hour columns without their sample counts (a service of protocol 3
/// to 5): each column then counts as covered except for its gaps, which over-counts partly filled buckets.
/// Such a service is an older one still running after an upgrade of the window (item 496, W-14: the text said
/// neither why nor whether to restart).
pub const APPROXIMATE: &str = "approximate: restart the computer to finish the Perfy upgrade";

/// One graphics card of the estimate.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub entity: String,
    /// The inventory's name, else "GPU VEN:DEV".
    pub name: String,
    /// Its `gpu.power.board` series (ADLX first, then NVML); `None`: no board power series.
    pub power: Option<SeriesId>,
    /// Its load (`gpu.util`, else `gpu.util.3d`).
    pub load: Option<SeriesId>,
}

/// The series an estimate reads.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sources {
    /// CPU power series of the first processor package, preferred first: the Ryzen Master SDK's PPT, then the energy
    /// meter's package power.
    pub cpu: Vec<SeriesId>,
    /// The package number of the first processor ([`Sources::cpu`]).
    pub cpu_package: u16,
    /// The energy meter's package power of every other processor package, with its package number (#185): the CPU
    /// power of a machine with several processors is the sum ([`cpu_power`]).
    pub more_cpus: Vec<(u16, SeriesId)>,
    /// The CPU load: the `cpu.busy` of every processor package, with its logical processors, the weight of its load
    /// in the machine's (DEC-190, [`machine_load`]).
    pub cpu_loads: Vec<(SeriesId, usize)>,
    pub cards: Vec<Card>,
    /// The inventory names an Intel CPU: a CPU power reading needs the CPU's energy meter there, the Ryzen Master
    /// SDK being AMD's (CP2-11, BC-1504).
    pub intel: bool,
}

impl Sources {
    /// The power series of the estimate (CPU then cards), without the loads.
    pub fn power_ids(&self) -> Vec<SeriesId> {
        self.cpu
            .iter()
            .copied()
            .chain(self.more_cpus.iter().map(|(_, id)| *id))
            .chain(self.cards.iter().filter_map(|c| c.power))
            .collect()
    }

    /// Every series of the estimate: the power series, then the loads.
    pub fn all_ids(&self) -> Vec<SeriesId> {
        let mut ids = self.power_ids();
        ids.extend(self.cpu_loads.iter().map(|(id, _)| *id));
        ids.extend(self.cards.iter().filter_map(|c| c.load));
        ids
    }
}

/// The series of `model` the estimate reads (sensors.md §17). A graphics card is every entity `gpu/...` with GPU
/// series, except one the inventory lists as integrated (its power is in the CPU package) and except one a present
/// inventory does not list at all: its series are history (a GPU disabled or removed since it was read, BC-2000),
/// so it draws no power now. A counted card without a board power series is kept, so that the estimate names it
/// as missing instead of leaving it out. On several processors (#185) the CPU power and load are every package's:
/// the first package's preferred series, the other packages' package power, and each package's load.
pub fn sources(model: &Model) -> Sources {
    // The first series of `metric` on each package, by package number.
    let per_package = |metric: &'static str| {
        let mut out: BTreeMap<u16, SeriesId> = BTreeMap::new();
        for s in model.series_of(metric) {
            if let Some(CpuEntity::Package { package }) = parse_entity(s.desc.key.entity.as_str()) {
                out.entry(package).or_insert(s.id);
            }
        }
        out
    };
    let mut powers = per_package("cpu.power.package").into_iter();
    let first_power = powers.next();
    let cpu = [
        model.series_of("cpu.ppt").next().map(|s| s.id),
        first_power.map(|(_, id)| id),
    ]
    .into_iter()
    .flatten()
    .collect();
    let topology = Topology::from_keys(
        model
            .series
            .values()
            .filter(|s| s.domain == Domain::Cpu)
            .map(|s| s.desc.key.entity.as_str()),
    );
    let cpu_loads = per_package("cpu.busy")
        .into_iter()
        .map(|(p, id)| (id, topology.logical().filter(|l| l.package == p).count()))
        .collect();
    let mut entities: Vec<&str> = Vec::new();
    for s in model.series.values().filter(|s| s.domain == Domain::Gpu) {
        let key = s.desc.key.entity.as_str();
        if key.starts_with("gpu/") && !entities.contains(&key) {
            entities.push(key);
        }
    }
    let cards = entities
        .into_iter()
        .filter_map(|entity| {
            let pci = pci_id(entity);
            let kind = pci.as_deref().and_then(|p| gpu_item(model, p, "kind"));
            let on = |metric: &'static str| {
                let all: Vec<&SeriesInfo> = model
                    .series_of(metric)
                    .filter(|s| s.desc.key.entity.as_str() == entity)
                    .collect();
                all.iter()
                    .find(|s| s.desc.key.source.as_str() == "adlx")
                    .or_else(|| all.iter().find(|s| s.desc.key.source.as_str() == "nvml"))
                    .or_else(|| all.first())
                    .map(|s| s.id)
            };
            let power = on("gpu.power.board");
            // Without an inventory snapshot the card counts (no guess). With one, a GPU it does not list is gone
            // (disabled or removed since its series were read, BC-2000) and is no card of the estimate; only an
            // integrated GPU that is listed is left out for its kind.
            let listed = match (model.inventory.as_ref().and_then(Option::as_ref), &pci) {
                (Some(_), Some(p)) => gpu_item(model, p, "device").is_some(),
                _ => true,
            };
            let counted = listed && kind != Some("integrated");
            counted.then(|| Card {
                entity: entity.to_owned(),
                name: pci
                    .as_deref()
                    .and_then(|p| gpu_item(model, p, "name"))
                    .map(str::to_owned)
                    .or_else(|| pci.as_ref().map(|p| format!("GPU {p}")))
                    .unwrap_or_else(|| "GPU".to_owned()),
                power,
                load: on("gpu.util").or_else(|| on("gpu.util.3d")),
            })
        })
        .collect();
    Sources {
        cpu,
        cpu_package: first_power.map_or(0, |(p, _)| p),
        more_cpus: powers.collect(),
        cpu_loads,
        cards,
        intel: model.cpu_facts().vendor() == crate::ui::cpu_view::Vendor::Intel,
    }
}

/// The load of the rest-of-PC allowance from a CPU load and the cards' loads (`power::busiest`): a PC without a
/// graphics card counts its cards as idle, and an unknown card load makes the load unknown.
fn load(cpu: Option<f64>, cards: &[Option<f64>]) -> Option<f64> {
    let gpu = if cards.is_empty() {
        Some(0.0)
    } else {
        cards
            .iter()
            .map(|v| v.filter(|v| v.is_finite()))
            .collect::<Option<Vec<f64>>>()
            .map(|v| v.into_iter().fold(0.0, f64::max))
    };
    power::busiest(cpu, gpu)
}

/// #185: the CPU power of the machine from the first processor's value and every other processor's (package number,
/// value): their sum, a processor without a finite value left out (its package number listed). One processor: its
/// value as it is (a value that is not plausible is named as before).
pub fn cpu_power(
    first: (u16, Option<f64>),
    more: &[(u16, Option<f64>)],
) -> (Option<f64>, Vec<u16>) {
    if more.is_empty() {
        return (first.1, Vec::new());
    }
    let mut sum: Option<f64> = None;
    let mut left_out = Vec::new();
    for (package, v) in std::iter::once(first).chain(more.iter().copied()) {
        match v.filter(|v| v.is_finite()) {
            Some(v) => sum = Some(sum.unwrap_or(0.0) + v),
            None => left_out.push(package),
        }
    }
    (sum, left_out)
}

/// The machine's CPU load from each processor's (load, logical processors), DEC-190: the mean of the finite loads
/// weighted by their logical processors (`cpu_view::weighted_mean`); a processor without a load is left out. One
/// processor: its load as it is.
pub fn machine_load(loads: &[(Option<f64>, usize)]) -> Option<f64> {
    match loads {
        [] => None,
        [(v, _)] => *v,
        _ => crate::ui::cpu_view::weighted_mean(
            &loads
                .iter()
                .filter_map(|(v, w)| v.map(|v| (v, *w)))
                .collect::<Vec<_>>(),
        ),
    }
}

/// #185: why the estimate leaves processors out, worded as a missing input ([`missing_reason`]): "the CPU power of
/// processor 2 has no value"; `None` when none is left out.
pub fn left_out_reason(packages: &[u16]) -> Option<String> {
    let names: Vec<String> = packages
        .iter()
        .map(|p| crate::ui::cpu_view::processor_label(*p).to_lowercase())
        .collect();
    match names.as_slice() {
        [] => None,
        [one] => Some(format!("the CPU power of {one} has no value")),
        [rest @ .., last] => Some(format!(
            "the CPU power of {} and {last} has no value",
            rest.join(", ")
        )),
    }
}

/// The CPU power of the latest values ([`cpu_power`]) and the processors it leaves out.
pub fn live_cpu(model: &Model, s: &Sources) -> (Option<f64>, Vec<u16>) {
    let more: Vec<(u16, Option<f64>)> = s
        .more_cpus
        .iter()
        .map(|(p, id)| (*p, model.recent_value(*id)))
        .collect();
    cpu_power(
        (
            s.cpu_package,
            s.cpu.iter().find_map(|id| model.recent_value(*id)),
        ),
        &more,
    )
}

/// The estimate of the latest values (`Model::recent_value`: a stale input is a missing one).
pub fn live(model: &Model, psu: &Psu, s: &Sources) -> Result<Estimate, Missing> {
    let value = |id: Option<SeriesId>| id.and_then(|id| model.recent_value(id));
    let loads: Vec<Option<f64>> = s.cards.iter().map(|c| value(c.load)).collect();
    let cpu_loads: Vec<(Option<f64>, usize)> = s
        .cpu_loads
        .iter()
        .map(|(id, w)| (value(Some(*id)), *w))
        .collect();
    let inputs = Inputs {
        cpu_w: live_cpu(model, s).0,
        gpu_w: s.cards.iter().map(|c| value(c.power)).collect(),
        load: load(machine_load(&cpu_loads), &loads),
    };
    power::estimate(psu, &inputs)
}

/// The value of `ring` (tick µs, value; oldest first) nearest to `t` within `within` µs.
fn at(ring: &[(i64, f64)], t: i64, within: i64) -> Option<f64> {
    let i = ring.partition_point(|(tick, _)| *tick < t);
    [i.checked_sub(1), Some(i)]
        .into_iter()
        .flatten()
        .filter_map(|j| ring.get(j))
        .filter(|(tick, _)| tick.abs_diff(t) <= within.unsigned_abs())
        .min_by_key(|(tick, _)| tick.abs_diff(t))
        .map(|(_, v)| *v)
}

/// The value of `ring` held at `t` the way [`Model::recent_value`] holds a series' latest value: the latest sample at
/// or before `t` while it is at most 2.5 periods old (without a known period, only a sample at `t` itself).
fn held(ring: &[(i64, f64)], period_us: Option<i64>, t: i64) -> Option<f64> {
    let i = ring.partition_point(|(tick, _)| *tick <= t);
    let &(tick, v) = ring.get(i.checked_sub(1)?)?;
    let age = t.saturating_sub(tick);
    let fresh = match period_us {
        Some(p) => age.saturating_mul(2) <= p.saturating_mul(5),
        None => age == 0,
    };
    fresh.then_some(v)
}

/// Samples (tick µs, value), oldest first.
type Points = Vec<(i64, f64)>;

/// How far from a CPU tick another series' sample may be to count for it, µs (the agent's GPU group ticks apart from
/// the collector's CPU group).
const MATCH_US: i64 = 1_500_000;

/// Ticks of the CPU series closer than this are one tick, µs (half the one-second period).
const SAME_TICK_US: i64 = 500_000;

/// How long the headline of Now averages the estimate, µs (DEC-145).
pub const LIVE_MEAN_US: i64 = 5_000_000;

/// The estimated wall power of every tick of the CPU power rings, oldest first ([`ring_estimates`]).
pub fn ring(model: &Model, psu: &Psu, s: &Sources) -> Vec<(i64, f64)> {
    ring_estimates(model, psu, s)
        .into_iter()
        .map(|(t, e)| (t, e.wall_w))
        .collect()
}

/// The estimate of every tick of the CPU power rings, oldest first. Each tick takes its CPU power the way [`live`]
/// does (N6 F4): the first CPU series (PPT, then the package power) whose value is held at that tick ([`held`]), so
/// that the ring falls back per tick as History does per column, and agrees with the live value; on several
/// processors the other processors' package power held at that tick is added ([`cpu_power`], #185). The other inputs
/// are the nearest sample within [`MATCH_US`]; ticks without an estimate are left out.
pub fn ring_estimates(model: &Model, psu: &Psu, s: &Sources) -> Vec<(i64, Estimate)> {
    let rings = Rings::read(model, s);
    rings
        .ticks()
        .into_iter()
        .filter_map(|t| rings.estimate(psu, s, t).map(|e| (t, e)))
        .collect()
}

/// The live rings an estimate of the power rings reads ([`ring_estimates`]), as read from the model.
#[derive(Debug, Clone)]
struct Rings {
    /// The first processor's CPU power series, preferred first, with their periods.
    cpus: Vec<(Points, Option<i64>)>,
    /// #185: the package power of the other processors, with their package numbers and periods.
    more: Vec<(u16, Points, Option<i64>)>,
    cpu_loads: Vec<(Points, usize)>,
    /// Each card's board power and load.
    cards: Vec<(Points, Points)>,
}

impl Rings {
    fn read(model: &Model, s: &Sources) -> Rings {
        let ring_of = |id: Option<SeriesId>| -> Points {
            id.and_then(|id| model.live.get(&id))
                .map(|l| l.ring.iter().copied().collect())
                .unwrap_or_default()
        };
        let period = |id: &SeriesId| model.live.get(id).and_then(|l| l.period_us);
        Rings {
            cpus: s
                .cpu
                .iter()
                .map(|id| (ring_of(Some(*id)), period(id)))
                .collect(),
            more: s
                .more_cpus
                .iter()
                .map(|(p, id)| (*p, ring_of(Some(*id)), period(id)))
                .collect(),
            cpu_loads: s
                .cpu_loads
                .iter()
                .map(|(id, w)| (ring_of(Some(*id)), *w))
                .collect(),
            cards: s
                .cards
                .iter()
                .map(|c| (ring_of(c.power), ring_of(c.load)))
                .collect(),
        }
    }

    /// The ticks of the CPU power rings, oldest first; ticks closer than [`SAME_TICK_US`] to the one kept before them
    /// are that tick.
    fn ticks(&self) -> Vec<i64> {
        let mut ticks: Vec<i64> = self
            .cpus
            .iter()
            .map(|(r, _)| r)
            .chain(self.more.iter().map(|(_, r, _)| r))
            .flat_map(|r| r.iter().map(|(t, _)| *t))
            .collect();
        ticks.sort_unstable();
        let mut kept: Vec<i64> = Vec::with_capacity(ticks.len());
        for t in ticks {
            if kept
                .last()
                .is_none_or(|last| t.saturating_sub(*last) > SAME_TICK_US)
            {
                kept.push(t);
            }
        }
        kept
    }

    /// The estimate at tick `t`; `None` without a CPU power held at it or without an estimate.
    fn estimate(&self, psu: &Psu, s: &Sources, t: i64) -> Option<Estimate> {
        let first = self.cpus.iter().find_map(|(r, p)| held(r, *p, t));
        let others: Vec<(u16, Option<f64>)> = self
            .more
            .iter()
            .map(|(p, r, per)| (*p, held(r, *per, t)))
            .collect();
        let cpu_w = cpu_power((s.cpu_package, first), &others).0?;
        let loads: Vec<Option<f64>> = self.cards.iter().map(|(_, l)| at(l, t, MATCH_US)).collect();
        let cpu_load: Vec<(Option<f64>, usize)> = self
            .cpu_loads
            .iter()
            .map(|(r, w)| (at(r, t, MATCH_US), *w))
            .collect();
        let inputs = Inputs {
            cpu_w: Some(cpu_w),
            gpu_w: self.cards.iter().map(|(p, _)| at(p, t, MATCH_US)).collect(),
            load: load(machine_load(&cpu_load), &loads),
        };
        power::estimate(psu, &inputs).ok()
    }

    /// Every ring, in one order.
    fn all(&self) -> impl Iterator<Item = &Points> {
        self.cpus
            .iter()
            .map(|(r, _)| r)
            .chain(self.more.iter().map(|(_, r, _)| r))
            .chain(self.cpu_loads.iter().map(|(r, _)| r))
            .chain(self.cards.iter().flat_map(|(p, l)| [p, l]))
    }

    /// What the estimates read besides the samples: the periods of the CPU power rings, the processors' numbers,
    /// the loads' weights and how many rings there are.
    fn shape(&self) -> (Vec<Option<i64>>, Vec<u16>, Vec<usize>, usize) {
        (
            self.cpus
                .iter()
                .map(|(_, p)| *p)
                .chain(self.more.iter().map(|(_, _, p)| *p))
                .collect(),
            self.more.iter().map(|(p, _, _)| *p).collect(),
            self.cpu_loads.iter().map(|(_, w)| *w).collect(),
            self.cards.len(),
        )
    }

    /// How far before a tick the samples its estimate reads may lie, µs: 2.5 periods of a CPU power ring ([`held`]),
    /// [`MATCH_US`] for the others ([`at`]).
    fn reach(&self) -> i64 {
        self.cpus
            .iter()
            .map(|(_, p)| *p)
            .chain(self.more.iter().map(|(_, _, p)| *p))
            .flatten()
            .map(|p| p.saturating_mul(5) / 2 + 1)
            .fold(MATCH_US, i64::max)
    }
}

/// Whether `new` is `old` with samples dropped from its start and others added at its end, as a live ring changes
/// between two readings: then the bounds of what did not change: the first tick of `new` when samples were dropped
/// (every one is before it), the last tick of `old` when samples were added (every one is after it), and no bound on a
/// side that did not change.
fn evolved(old: &Points, new: &Points) -> Option<(i64, i64)> {
    let front = new.first().map(|(t, _)| *t);
    let from = front.map_or(old.len(), |f| old.partition_point(|(t, _)| *t < f));
    let kept = old.get(from..).unwrap_or_default();
    let same = |a: &(i64, f64), b: &(i64, f64)| a.0 == b.0 && a.1.to_bits() == b.1.to_bits();
    let prefix = new.get(..kept.len())?;
    if !kept.iter().zip(prefix).all(|(a, b)| same(a, b)) {
        return None;
    }
    let back = old.last().map(|(t, _)| *t);
    let added = new.get(kept.len());
    if let (Some(added), Some(back)) = (added, back)
        && added.0 <= back
    {
        return None;
    }
    let lo = if from > 0 {
        front.unwrap_or(i64::MAX)
    } else {
        i64::MIN
    };
    let hi = if added.is_some() {
        back.unwrap_or(i64::MIN)
    } else {
        i64::MAX
    };
    Some((lo, hi))
}

/// The estimates of the power rings kept from one build of Now's tiles to the next (item 509): a new second of data
/// computes again only the ticks whose inputs may have changed, those within the reach of the samples dropped from
/// the rings' start or added at their end ([`Rings::reach`], [`MATCH_US`]), and takes the others from the previous
/// build; a change of the power supply, of the series read or of a CPU power ring's period computes every tick.
/// BOUND: one copy of the rings read and one estimate per tick of them, the live rings' 15 minutes. Debug builds
/// compare every result with [`ring_estimates`] (BC-2976).
#[derive(Debug, Default)]
pub struct KeptEstimates {
    last: std::cell::RefCell<Option<Estimated>>,
}

/// One computation of [`KeptEstimates`].
#[derive(Debug)]
struct Estimated {
    psu: Psu,
    sources: Sources,
    rings: Rings,
    /// Each tick of `rings` with its estimate (`None`: the tick has none), oldest first.
    ticks: Vec<(i64, Option<Estimate>)>,
    /// How many ticks this computation estimated (the others were taken from the one before).
    #[cfg(test)]
    computed: usize,
}

impl KeptEstimates {
    /// [`ring_estimates`] of `model`, `psu` and `s`, from the previous result where the inputs did not change.
    pub fn get(&self, model: &Model, psu: &Psu, s: &Sources) -> Vec<(i64, Estimate)> {
        let rings = Rings::read(model, s);
        let previous = self
            .last
            .try_borrow_mut()
            .ok()
            .and_then(|mut last| last.take());
        // The ticks whose estimates the previous computation gave, and the span of ticks whose inputs did not change.
        let reusable = previous
            .as_ref()
            .filter(|p| p.psu == *psu && p.sources == *s && p.rings.shape() == rings.shape())
            .and_then(|p| {
                let mut span = (i64::MIN, i64::MAX);
                for (old, new) in p.rings.all().zip(rings.all()) {
                    let (front, back) = evolved(old, new)?;
                    span = (span.0.max(front), span.1.min(back));
                }
                let reach = rings.reach();
                Some((
                    &p.ticks,
                    span.0.saturating_add(reach),
                    span.1.saturating_sub(MATCH_US),
                ))
            });
        #[cfg(test)]
        let mut computed = 0;
        let mut from = 0;
        let ticks: Vec<(i64, Option<Estimate>)> = rings
            .ticks()
            .into_iter()
            .map(|t| {
                if let Some((old, lo, hi)) = reusable
                    && (lo..=hi).contains(&t)
                {
                    from += old
                        .get(from..)
                        .unwrap_or_default()
                        .partition_point(|(o, _)| *o < t);
                    if let Some((o, e)) = old.get(from)
                        && *o == t
                    {
                        return (t, *e);
                    }
                }
                #[cfg(test)]
                {
                    computed += 1;
                }
                (t, rings.estimate(psu, s, t))
            })
            .collect();
        let estimates: Vec<(i64, Estimate)> = ticks
            .iter()
            .filter_map(|(t, e)| e.map(|e| (*t, e)))
            .collect();
        #[cfg(debug_assertions)]
        assert!(
            same_estimates(&estimates, &ring_estimates(model, psu, s)),
            "BC-2976: the kept estimates of the power rings differ from fresh ones"
        );
        if let Ok(mut last) = self.last.try_borrow_mut() {
            *last = Some(Estimated {
                psu: *psu,
                sources: s.clone(),
                rings,
                ticks,
                #[cfg(test)]
                computed,
            });
        }
        estimates
    }

    /// How many ticks the last [`KeptEstimates::get`] estimated, and how many it held.
    #[cfg(test)]
    fn last_counts(&self) -> Option<(usize, usize)> {
        let last = self.last.try_borrow().ok()?;
        last.as_ref().map(|l| (l.computed, l.ticks.len()))
    }
}

/// Whether two lists of estimates are the same, every number compared by its bits.
#[cfg(any(debug_assertions, test))]
fn same_estimates(a: &[(i64, Estimate)], b: &[(i64, Estimate)]) -> bool {
    let bits = |e: &Estimate| {
        (
            [
                e.cpu_w,
                e.gpu_w,
                e.rest_w,
                e.dc_w,
                e.efficiency.value,
                e.wall_w,
            ]
            .map(f64::to_bits),
            e.efficiency.bound,
        )
    };
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|((t, x), (u, y))| t == u && bits(x) == bits(y))
}

/// The side of the power supply's curve most ticks of `ring` ([`ring_estimates`]) were on (N6 F8): below its lowest
/// point or above the rated power for at least two thirds of them, else inside. A load that hovers at the lowest
/// point (about half of the ticks on each side) thus reads "inside" for minutes, where the latest tick's side would
/// change every second; the share moves by one tick a second, so the answer changes only when the load does.
pub fn ring_bound(ring: &[(i64, Estimate)]) -> power::Bound {
    let thirds = |b: power::Bound| {
        ring.iter()
            .filter(|(_, e)| e.efficiency.bound == b)
            .count()
            .saturating_mul(3)
    };
    [power::Bound::BelowFirst, power::Bound::AboveLast]
        .into_iter()
        .find(|b| !ring.is_empty() && thirds(*b) >= ring.len().saturating_mul(2))
        .unwrap_or(power::Bound::Inside)
}

/// The mean of the estimates of `ring` ([`ring_estimates`]) over the [`LIVE_MEAN_US`] up to its latest tick (DEC-145):
/// each part and the wall power averaged, the efficiency the mean DC load over the mean wall power, the side of the
/// curve the latest tick's. `None` for an empty ring.
pub fn recent_mean(ring: &[(i64, Estimate)]) -> Option<Estimate> {
    let (last, latest) = ring.last()?;
    let recent: Vec<&Estimate> = ring
        .iter()
        .filter(|(t, _)| last.saturating_sub(*t) < LIVE_MEAN_US)
        .map(|(_, e)| e)
        .collect();
    let n = recent.len().max(1) as f64;
    let mean = |f: fn(&Estimate) -> f64| recent.iter().map(|e| f(e)).sum::<f64>() / n;
    let (dc_w, wall_w) = (mean(|e| e.dc_w), mean(|e| e.wall_w));
    Some(Estimate {
        cpu_w: mean(|e| e.cpu_w),
        gpu_w: mean(|e| e.gpu_w),
        rest_w: mean(|e| e.rest_w),
        dc_w,
        efficiency: power::Efficiency {
            value: if wall_w > 0.0 {
                dc_w / wall_w
            } else {
                latest.efficiency.value
            },
            bound: latest.efficiency.bound,
        },
        wall_w,
    })
}

/// Why there is no estimate, as a sentence: "No estimate: " and [`missing_reason`].
pub fn missing_text(missing: Missing, s: &Sources) -> String {
    format!("No estimate: {}", missing_reason(missing, s))
}

/// Which input is missing and what it needs: "the board power of AMD Radeon RX 9070 has no value".
pub fn missing_reason(missing: Missing, s: &Sources) -> String {
    let card = |i: usize| {
        s.cards
            .get(i)
            .map_or_else(|| "a graphics card".to_owned(), |c| c.name.clone())
    };
    // BC-225: no line break between the number and its unit.
    const IMPLAUSIBLE: &str =
        "is not plausible (negative, not a number or above 2\u{a0}000\u{a0}W)";
    match missing {
        Missing::NoValue(Input::Cpu) if s.cpu.is_empty() && s.intel => {
            "Perfy has no CPU power reading on this PC (it needs the CPU's energy meter)".to_owned()
        }
        Missing::NoValue(Input::Cpu) if s.cpu.is_empty() => {
            "Perfy has no CPU power reading on this PC (it needs the CPU's energy meter or the Ryzen Master SDK)"
                .to_owned()
        }
        Missing::NoValue(Input::Cpu) => "the CPU power has no value".to_owned(),
        Missing::NoValue(Input::Gpu(i)) => match s.cards.get(i).and_then(|c| c.power) {
            None => format!(
                "the board power of {} is not read (the Perfy agent reads it through the AMD or NVIDIA graphics \
                 driver; About, Sources shows their state)",
                card(i)
            ),
            Some(_) => format!("the board power of {} has no value", card(i)),
        },
        Missing::Implausible(Input::Cpu) => format!("the CPU power reading {IMPLAUSIBLE}"),
        Missing::Implausible(Input::Gpu(i)) => {
            format!("the board power reading of {} {IMPLAUSIBLE}", card(i))
        }
    }
}

/// Item 620 (A-03): [`missing_reason`] in a few words, for the one line under Now's "No estimate" (the full reason,
/// with the card's name, goes to the tile's hover text). Each form, about 20 characters, takes one row of the tile
/// from a window 840 points wide at a text size of 100 % and 130 %, and wraps without being cut at the minimum window
/// width (the tile has room for about 15 characters there). `no_agent`: the collector reports no Perfy agent in this
/// session (the banner of Now, above the tiles, says so, and offers Start Perfy agent when the agent can be started
/// from this window). A graphics card's board power is read only by the agent, through ADLX for an AMD card and NVML
/// for an NVIDIA card, so the agent is what a missing one needs, whether it was never read or has stopped; a card of
/// another vendor (an Intel card: the agent has no source for it) reads "GPU power not read" instead, as starting the
/// agent would not bring its board power (BC-3828).
pub fn short_reason(missing: Missing, s: &Sources, no_agent: bool) -> &'static str {
    match missing {
        Missing::NoValue(Input::Cpu) if s.cpu.is_empty() => "CPU power not read",
        Missing::NoValue(Input::Cpu) => "No CPU power reading",
        Missing::NoValue(Input::Gpu(i))
            if no_agent && s.cards.get(i).is_none_or(agent_may_read) =>
        {
            "Needs the Perfy agent"
        }
        Missing::NoValue(Input::Gpu(i)) => match s.cards.get(i).and_then(|c| c.power) {
            None => "GPU power not read",
            Some(_) => "No GPU power reading",
        },
        Missing::Implausible(Input::Cpu) => "CPU power implausible",
        Missing::Implausible(Input::Gpu(_)) => "GPU power implausible",
    }
}

/// Whether the Perfy agent may read `card`'s board power: an AMD (PCI vendor 1002) or NVIDIA (10DE) card, or one whose
/// vendor its entity key does not give (no guess against the agent).
fn agent_may_read(card: &Card) -> bool {
    pci_id(&card.entity)
        .and_then(|id| id.split_once(':').map(|(vendor, _)| vendor.to_owned()))
        .is_none_or(|vendor| matches!(vendor.as_str(), "1002" | "10DE"))
}

/// "489 W".
pub fn watts(p: &FormatProfile, w: f64) -> String {
    with_unit(&p.number(w.clamp(-1e9, 1e9), 0), "W")
}

/// `parts` rounded to whole watts so that they add up to their sum rounded, as [`watts`] shows the total (LD-06,
/// BC-2302): each part rounded down, then the watts that leaves go to the parts with the largest remainders (the
/// first part of a tie). With a part that is not finite, every part is rounded on its own.
pub fn whole_parts(parts: &[f64]) -> Vec<f64> {
    if parts.iter().any(|p| !p.is_finite()) {
        return parts.iter().map(|p| p.round()).collect();
    }
    let floors: Vec<f64> = parts.iter().map(|p| p.floor()).collect();
    let total = parts.iter().sum::<f64>().round();
    // The difference of the two rounded sums is a whole number of watts; round it before the cast, so a
    // float just below that number does not lose a watt.
    let missing = (total - floors.iter().sum::<f64>())
        .round()
        .clamp(0.0, parts.len() as f64) as usize;
    let mut order: Vec<(usize, f64)> = parts
        .iter()
        .zip(&floors)
        .map(|(p, f)| p - f)
        .enumerate()
        .collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut out = floors;
    for (i, _) in order.into_iter().take(missing) {
        if let Some(v) = out.get_mut(i) {
            *v += 1.0;
        }
    }
    out
}

/// "0.42 kWh", "35 Wh" below 1 kWh.
pub fn energy_text(p: &FormatProfile, e: &Energy) -> String {
    let kwh = e.kwh();
    if !kwh.is_finite() {
        return "\u{2013}".to_owned();
    }
    if kwh.abs() < 1.0 {
        with_unit(&p.number(kwh * 1000.0, 0), "Wh")
    } else {
        with_unit(&p.number(kwh.clamp(-1e12, 1e12), 2), "kWh")
    }
}

/// The price unit used when the user leaves it empty: the one the Settings field shows as its hint.
pub const DEFAULT_PRICE_UNIT: &str = "EUR";

/// "0.42 kWh, about 0.13 EUR": the energy and, with a price set, its cost in the user's unit, or in
/// [`DEFAULT_PRICE_UNIT`] when none is set (a cost never shows as a bare number); "less than 0.01 EUR" for a cost
/// that rounds to nothing (LE-19: it read "12 Wh, about 0.00 EUR").
pub fn energy_and_cost(p: &FormatProfile, e: &Energy, setting: &PowerSetting) -> String {
    let energy = energy_text(p, e);
    match setting.price_per_kwh.and_then(|price| e.cost(price)) {
        Some(cost) => {
            let unit = crate::ui::prefs::price_unit(&setting.price_unit);
            let unit = if unit.is_empty() {
                DEFAULT_PRICE_UNIT
            } else {
                unit.as_str()
            };
            if cost.abs() < 0.005 {
                return format!(
                    "{energy}, less than {}",
                    with_unit(&p.number(0.01, 2), unit)
                );
            }
            let number = p.number(cost.clamp(-1e12, 1e12), 2);
            format!("{energy}, about {}", with_unit(&number, unit))
        }
        None => energy,
    }
}

/// The column widths a range may be split into within the asked columns, s. Columns are aligned on the Unix epoch,
/// so a width starts on local midnight where it divides the zone's offset: up to 900 s in every zone whose offset is
/// a whole number of quarter hours, 1 800 s for half hours, 3 600 s for whole hours (CET and CEST, for example). The
/// narrowest is 10 s: every input is sampled at least every 5 s, so a column always holds a sample of each (a
/// column narrower than an input's period would miss it and count as time without an estimate).
const WIDTHS_S: [i64; 10] = [10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600];

/// The widths of a range too long for the asked columns, s, each in up to [`MAX_MEANS_PX`] columns, which the session
/// asks in two parts (N6 F7, POWER-COVERAGE): an hour, so that the energy per day starts on local midnight in every
/// whole-hour zone, in summer and winter time (16 384 hours, 682 days: the History "All" range of 366 days), then
/// 2 h for longer ranges (local midnight only for an even-hour offset; no page asks one). No day-wide columns: they
/// would start on UTC midnight, not local midnight.
const LONG_WIDTHS_S: [i64; 2] = [3600, 7200];

/// The columns of a range for the estimate: `px` columns of `width_us` from `from` (aligned on the width).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub from: Timestamp,
    pub width_us: i64,
    pub px: u16,
}

impl Grid {
    /// The narrowest columns that cover `[from, to)` in at most `max_px` columns (at least 10 s, at most an hour), else
    /// in up to [`MAX_MEANS_PX`] columns of an hour or two ([`LONG_WIDTHS_S`]), the start rounded down to a whole
    /// column.
    pub fn of(from: Timestamp, to: Timestamp, max_px: u16) -> Grid {
        Grid::at_least(from, to, max_px, 0)
    }

    /// [`Grid::of`] with columns at least `min_width_us` wide (the bucket of a coarser tier, [`bucket_us`]).
    pub fn at_least(from: Timestamp, to: Timestamp, max_px: u16, min_width_us: i64) -> Grid {
        let span = to.micros().saturating_sub(from.micros()).max(1);
        let asked = i64::from(max_px.clamp(1, perfy_wire::ui::MAX_QUERY_PX));
        let most = i64::from(MAX_MEANS_PX);
        let fits = |w: i64, max_px: i64| {
            let w = w.saturating_mul(1_000_000);
            // One more column for the rounding of the start.
            w >= min_width_us && span.div_euclid(w).saturating_add(2) <= max_px
        };
        let (width_s, max_px) = WIDTHS_S
            .iter()
            .map(|w| (*w, asked))
            .chain(LONG_WIDTHS_S.iter().map(|w| (*w, most.max(asked))))
            .find(|(w, max_px)| fits(*w, *max_px))
            .unwrap_or((7200, most));
        let width_us = width_s.saturating_mul(1_000_000);
        // BC-3573, BC-1801: whole columns on the epoch's grid, counted without a sum that can saturate; past the last
        // multiple of the width that fits in an `i64`, they end there, short of `to`, with the same width.
        let (start, n) = crate::ui::sane::columns(from.micros(), to.micros(), width_us);
        let n = n.clamp(1, max_px);
        Grid {
            from: Timestamp::from_micros(start),
            width_us,
            px: u16::try_from(n).unwrap_or(1),
        }
    }

    pub fn to(&self) -> Timestamp {
        Timestamp::from_micros(
            self.from
                .micros()
                .saturating_add(self.width_us.saturating_mul(i64::from(self.px))),
        )
    }

    /// The column-means query of `ids` over the grid (at most the wire's 64 ids; over 8 192 columns, the session asks
    /// it in parts, [`crate::ui::source::query_means_in_parts`]).
    pub fn query(&self, ids: &[SeriesId]) -> SeriesQuery {
        SeriesQuery {
            ids: ids
                .iter()
                .copied()
                .take(perfy_wire::ui::MAX_QUERY_IDS)
                .collect(),
            from: self.from,
            to: self.to(),
            px: self.px,
        }
    }
}

/// What was asked of the store: the columns and the series.
pub type Key = (Grid, Vec<SeriesId>);

/// The column means of the inputs (with their sample counts from protocol 6), as answered.
pub type Answer = Result<(SeriesData, ColumnMeans), SourceError>;

/// The length of one bucket of `tier`, µs (0 for raw samples): an answer from that tier holds at most one bucket per
/// column on narrower columns, so most of them would be empty.
pub fn bucket_us(tier: Tier) -> i64 {
    match tier {
        Tier::Raw => 0,
        Tier::Minute => 60_000_000,
        Tier::Hour => 3_600_000_000,
    }
}

/// The column width an answer to `grid` needs (N6 F3): the bucket of its tier when that is wider than the columns
/// (the store answers from the minute or hour tier once the finer data was deleted), `None` when the columns fit.
pub fn coarser(grid: &Grid, answer: &Answer) -> Option<i64> {
    let (data, _) = answer.as_ref().ok()?;
    let bucket = bucket_us(data.tier);
    (bucket > grid.width_us).then_some(bucket)
}

/// A `QuerySeriesMeans` for the estimate and its answer: one request at a time, asked again only for another key.
/// An answer from a tier coarser than its columns is not kept: the next request asks the same range in columns at
/// least one bucket wide ([`Asked::floor_us`]).
#[derive(Debug, Clone, Default)]
pub struct Asked {
    /// The request, its key and the grid [`Grid::of`] gave for its range (before any widening).
    pending: Option<(u64, Key, Grid)>,
    /// With a revision, which a value kept from the answer is keyed on ([`Asked::answer_revision`]).
    answer: crate::ui::kept::Tracked<Option<(Key, Answer)>>,
    /// The base grid whose answers came from a coarser tier, and the least column width they need.
    floor: Option<(Grid, i64)>,
}

impl Asked {
    /// Takes the answer to the latest request; others are left for their owners.
    pub fn accept(&mut self, request: u64, result: &Answer) -> bool {
        match self.pending.take() {
            Some((id, key, base)) if id == request => {
                match coarser(&key.0, result) {
                    Some(bucket) => {
                        let least = bucket.max(self.floor_us(&base));
                        self.floor = Some((base, least));
                    }
                    None => *self.answer = Some((key, result.clone())),
                }
                true
            }
            other => {
                self.pending = other;
                false
            }
        }
    }

    /// The least column width, µs, to ask the range whose [`Grid::of`] is `base` in: 0, or the bucket of the
    /// coarser tier an earlier answer for it came from ([`Grid::at_least`]).
    pub fn floor_us(&self, base: &Grid) -> i64 {
        match self.floor {
            Some((b, least)) if b == *base => least,
            _ => 0,
        }
    }

    /// Whether `key` is neither asked nor answered.
    pub fn wants(&self, key: &Key) -> bool {
        self.pending.as_ref().is_none_or(|(_, k, _)| k != key)
            && self.answer.as_ref().is_none_or(|(k, _)| k != key)
    }

    /// Records that `key` was sent as `request`; `base` is the [`Grid::of`] of its range.
    pub fn sent(&mut self, request: u64, key: Key, base: Grid) {
        self.pending = Some((request, key, base));
    }

    /// The latest answer and the key it answers.
    pub fn answer(&self) -> Option<&(Key, Answer)> {
        self.answer.as_ref()
    }

    /// The revision of [`Asked::answer`]: it changes with every answer taken (item 509, the key of Now's tiles).
    pub fn answer_revision(&self) -> u64 {
        self.answer.revision()
    }
}

/// The columns that ask for the local day up to the latest tick (at most 1 024 of them: 120 s ones for a whole day),
/// `None` without a tick.
pub fn today_grid(profile: &FormatProfile, latest: Option<Timestamp>) -> Option<Grid> {
    today_grid_at_least(profile, latest, 0)
}

/// [`today_grid`] with columns at least `min_width_us` wide ([`Asked::floor_us`]).
pub fn today_grid_at_least(
    profile: &FormatProfile,
    latest: Option<Timestamp>,
    min_width_us: i64,
) -> Option<Grid> {
    let now = latest?;
    Some(Grid::at_least(
        profile.local_midnight(now),
        now,
        1024,
        min_width_us,
    ))
}

/// Whether an energy from `answer` is [`APPROXIMATE`]: minute or hour columns without their sample counts.
pub fn approximate(answer: &Answer) -> bool {
    answer
        .as_ref()
        .is_ok_and(|(data, means)| without_counts(data, means))
}

/// Rollup columns without sample counts: their gaps are whole buckets, so a partly filled one counts in full.
fn without_counts(data: &SeriesData, means: &ColumnMeans) -> bool {
    means.counts.is_none() && data.tier != Tier::Raw
}

/// The energy of the local day of `latest` out of an answer to [`today_grid`]'s query.
pub fn today_energy(
    profile: &FormatProfile,
    latest: Timestamp,
    psu: &Psu,
    s: &Sources,
    grid: &Grid,
    answer: &Answer,
) -> Option<Energy> {
    let (data, means) = answer.as_ref().ok()?;
    let day = profile.date(latest);
    let range = (profile.local_midnight(latest), latest);
    derive(psu, s, grid, range, data, means, profile)
        .days
        .into_iter()
        .find(|(d, _)| *d == day)
        .map(|(_, e)| e)
}

/// What the estimate of a range gives.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Derived {
    /// (column start µs, estimated wall power W) of every column with an estimate, in time order.
    pub points: Vec<(i64, f64)>,
    pub total: Energy,
    /// The energy per local day, by its date text, in time order.
    pub days: Vec<(String, Energy)>,
    /// Time with data but no estimate, µs, and the first reason.
    pub missing_us: i64,
    pub first_missing: Option<Missing>,
    /// #185: time with an estimate that left a processor's CPU power out, µs, and the processors left out
    /// ([`left_out_reason`]), by package number.
    pub left_out_us: i64,
    pub left_out: Vec<u16>,
    /// The answer came from minute or hour buckets without their sample counts ([`APPROXIMATE`]).
    pub approximate: bool,
}

impl Derived {
    /// The mean wall power over the time covered and the highest column's, W; `None` without a column with an
    /// estimate. The mean is the energy over the covered time (N6 F5), so that a column mostly in a gap weighs as
    /// little as the time it covers; `None` when no time is covered.
    pub fn wall_stats(&self) -> Option<(Option<f64>, f64)> {
        let max = self
            .points
            .iter()
            .map(|(_, w)| *w)
            .filter(|w| w.is_finite())
            .reduce(f64::max)?;
        Some((self.total.mean_w(), max))
    }
}

/// The length of `[a, b)` inside `[from, to)`, µs.
fn overlap(a: i64, b: i64, from: i64, to: i64) -> i64 {
    b.min(to).saturating_sub(a.max(from)).max(0)
}

/// `spans` sorted and merged, so that an overlap is counted once.
fn merged(mut spans: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    spans.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (a, b) in spans {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// The spans inside both `a` and `b` (each sorted and merged, as [`merged`] gives them).
fn common(a: &[(i64, i64)], b: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while let (Some(&(a0, a1)), Some(&(b0, b1))) = (a.get(i), b.get(j)) {
        let (from, to) = (a0.max(b0), a1.min(b1));
        if from < to {
            out.push((from, to));
        }
        if a1 < b1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// The time each column of `env` covers, µs, from its sample counts: count × period, at most the column width.
fn covered_of(
    env: &perfy_wire::ui::SeriesEnvelope,
    counts: &perfy_wire::ui::SampleCounts,
    width_us: i64,
) -> BTreeMap<u16, i64> {
    let period = i64::try_from(counts.period_us).unwrap_or(i64::MAX);
    env.columns
        .iter()
        .zip(&counts.samples)
        .map(|(c, n)| {
            let us = i64::from(*n).saturating_mul(period).min(width_us).max(0);
            (c.index, us)
        })
        .collect()
}

/// The estimate of every column of an answer to [`Grid::query`] for `s` (`data` and `means` in request order): the
/// column means of the inputs, each column covering its part of `range` (the range shown, N6 F6: the grid starts up
/// to one column before it and ends up to one after) less the gaps of the power inputs it used (the CPU series that
/// gave its value and the cards), and at most the time their samples cover (POWER-COVERAGE: count × period of the
/// input with the fewest, so that a partly filled minute or hour bucket, which is no gap, counts only its samples).
/// Without counts (a service of protocol 3 to 5) a rollup answer is [`Derived::approximate`]. A column without any
/// power input value adds nothing; one with some but not all is time without an estimate.
pub fn derive(
    psu: &Psu,
    s: &Sources,
    grid: &Grid,
    range: (Timestamp, Timestamp),
    data: &SeriesData,
    means: &ColumnMeans,
    profile: &FormatProfile,
) -> Derived {
    let mut by_id: BTreeMap<SeriesId, BTreeMap<u16, f64>> = BTreeMap::new();
    let mut gaps_of: BTreeMap<SeriesId, Vec<(i64, i64)>> = BTreeMap::new();
    let mut covered_by: BTreeMap<SeriesId, BTreeMap<u16, i64>> = BTreeMap::new();
    if let Some(counts) = &means.counts {
        for (env, n) in data.series.iter().zip(counts) {
            covered_by.insert(env.id, covered_of(env, n, grid.width_us));
        }
    }
    for (env, m) in data.series.iter().zip(&means.means) {
        let column: BTreeMap<u16, f64> = env
            .columns
            .iter()
            .zip(m)
            .map(|(c, v)| (c.index, f64::from(*v)))
            .collect();
        gaps_of.insert(
            env.id,
            env.gaps
                .iter()
                .map(|g| (g.from.micros(), g.to.micros()))
                .collect(),
        );
        by_id.insert(env.id, column);
    }
    let gaps = |id: &SeriesId| gaps_of.get(id).cloned().unwrap_or_default();
    // N6 F2: a column counts the gaps of the CPU series that gave its value, never those of a fallback it did not
    // use, plus the cards' gaps; a column without a CPU value counts the time every CPU series has data.
    let card_gaps: Vec<(i64, i64)> = s
        .cards
        .iter()
        .filter_map(|c| c.power)
        .flat_map(|id| gaps(&id))
        .collect();
    let with_cpu: Vec<Vec<(i64, i64)>> = s
        .cpu
        .iter()
        .map(|id| merged(card_gaps.iter().copied().chain(gaps(id)).collect()))
        .collect();
    let all_cpu_out = s
        .cpu
        .iter()
        .map(|id| merged(gaps(id)))
        .reduce(|a, b| common(&a, &b))
        .unwrap_or_default();
    let without_cpu = merged(card_gaps.iter().copied().chain(all_cpu_out).collect());
    let value = |id: Option<SeriesId>, c: u16| id.and_then(|id| by_id.get(&id)?.get(&c).copied());
    // The time the samples of an input cover in column `c`, when the answer has counts.
    let samples = |id: SeriesId, c: u16| covered_by.get(&id).and_then(|m| m.get(&c)).copied();
    let mut out = Derived {
        approximate: without_counts(data, means),
        ..Derived::default()
    };
    for c in 0..grid.px {
        let start = grid
            .from
            .micros()
            .saturating_add(grid.width_us.saturating_mul(i64::from(c)));
        let end = start.saturating_add(grid.width_us);
        let used = s.cpu.iter().position(|id| value(Some(*id), c).is_some());
        let first = used.and_then(|i| value(s.cpu.get(i).copied(), c));
        // #185: the other processors' package power; a processor without a value in the column is left out.
        let more: Vec<(u16, Option<f64>)> = s
            .more_cpus
            .iter()
            .map(|(p, id)| (*p, value(Some(*id), c)))
            .collect();
        let more_used: Vec<SeriesId> = s
            .more_cpus
            .iter()
            .filter(|(_, id)| value(Some(*id), c).is_some_and(f64::is_finite))
            .map(|(_, id)| *id)
            .collect();
        let (cpu, left_out) = cpu_power((s.cpu_package, first), &more);
        let cards: Vec<Option<f64>> = s.cards.iter().map(|k| value(k.power, c)).collect();
        if cpu.is_none() && cards.iter().all(Option::is_none) {
            continue;
        }
        let base = used.and_then(|i| with_cpu.get(i)).unwrap_or(&without_cpu);
        // #185: on several processors, the gaps of every CPU series that gave the column its value, and the cards'.
        let several: Vec<(i64, i64)>;
        let gaps = if s.more_cpus.is_empty() || (used.is_none() && more_used.is_empty()) {
            base
        } else {
            several = merged(
                card_gaps
                    .iter()
                    .copied()
                    .chain(used.and_then(|i| s.cpu.get(i)).into_iter().flat_map(&gaps))
                    .chain(more_used.iter().flat_map(&gaps))
                    .collect(),
            );
            &several
        };
        // N6 F6: only the part of the column inside the range counts.
        let (a, b) = (start.max(range.0.micros()), end.min(range.1.micros()));
        let gap: i64 = gaps.iter().map(|(g0, g1)| overlap(*g0, *g1, a, b)).sum();
        let inside = b.saturating_sub(a).max(0);
        // POWER-COVERAGE: no more than the samples of the inputs used cover (each clipped to the part in the range).
        let sampled = used
            .and_then(|i| s.cpu.get(i).copied())
            .into_iter()
            .chain(more_used.iter().copied())
            .chain(
                s.cards
                    .iter()
                    .filter_map(|k| k.power)
                    .filter(|id| value(Some(*id), c).is_some()),
            )
            .filter_map(|id| samples(id, c))
            .min()
            .map_or(inside, |us| us.min(inside));
        let covered = inside.saturating_sub(gap).min(sampled).max(0);
        let loads: Vec<Option<f64>> = s.cards.iter().map(|k| value(k.load, c)).collect();
        let cpu_loads: Vec<(Option<f64>, usize)> = s
            .cpu_loads
            .iter()
            .map(|(id, w)| (value(Some(*id), c), *w))
            .collect();
        let inputs = Inputs {
            cpu_w: cpu,
            gpu_w: cards,
            load: load(machine_load(&cpu_loads), &loads),
        };
        match power::estimate(psu, &inputs) {
            Ok(e) => {
                if !left_out.is_empty() {
                    out.left_out_us = out.left_out_us.saturating_add(covered);
                    for p in left_out {
                        if let Err(i) = out.left_out.binary_search(&p) {
                            out.left_out.insert(i, p);
                        }
                    }
                }
                out.points.push((start, e.wall_w));
                out.total.add(e.wall_w, covered);
                let day = profile.date(Timestamp::from_micros(start));
                match out.days.last_mut() {
                    Some((d, energy)) if *d == day => energy.add(e.wall_w, covered),
                    _ => {
                        let mut energy = Energy::default();
                        energy.add(e.wall_w, covered);
                        out.days.push((day, energy));
                    }
                }
            }
            Err(m) => {
                out.missing_us = out.missing_us.saturating_add(covered);
                out.first_missing.get_or_insert(m);
            }
        }
    }
    out
}

/// The desktop power supply the estimate assumes while none is chosen in Settings (item 220):
/// the most common size and tier of desktop power supplies.
pub const ASSUMED_DESKTOP_W: f64 = 750.0;

/// The power supply an estimate uses, and whether it is assumed (none chosen in Settings).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Supply {
    pub psu: Psu,
    pub assumed: bool,
}

/// Whether the inventory says this PC is a laptop: a lid (`system.lid` yes) or a system battery that is not a UPS
/// (`crate::ui::facts::laptop`).
pub fn laptop(model: &Model) -> bool {
    let Some(snapshot) = model.inventory.as_ref().and_then(Option::as_ref) else {
        return false;
    };
    crate::ui::facts::laptop(|k| {
        snapshot
            .items
            .iter()
            .find(|i| i.key.as_str() == k)
            .map(|i| i.value.as_str())
    })
}

/// The power supply of the estimate (item 220): the one chosen in Settings; while none is, an assumed one, so that the
/// estimate shows on every PC: a laptop's power adapter on a laptop ([`laptop`]), else a 750 W 80 PLUS Gold supply.
pub fn supply(choice: &crate::ui::prefs::PsuChoice, model: &Model) -> Supply {
    if let Some(psu) = choice.psu() {
        return Supply {
            psu,
            assumed: false,
        };
    }
    let psu = if laptop(model) {
        Psu::laptop_adapter()
    } else {
        Psu::tier(perfy_model::power::Tier::Gold, ASSUMED_DESKTOP_W)
            .unwrap_or_else(Psu::laptop_adapter)
    };
    Supply { psu, assumed: true }
}

/// "Assumed power supply: 750 W 80 PLUS Gold", "Assumed power supply: a laptop power adapter".
pub fn assumed_text(p: &FormatProfile, psu: &Psu) -> String {
    match psu.certification() {
        Some(c) => format!(
            "Assumed power supply: {} {}",
            watts(p, psu.rated_w()),
            c.label()
        ),
        None => format!("Assumed power supply: a {}", psu.label()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model whose inventory holds `items`.
    fn with_inventory(items: &[(&str, &str)]) -> Model {
        let mut m = Model::default();
        *m.inventory = Some(Some(perfy_wire::ui::InventorySnapshot {
            taken_at: Timestamp::from_secs(0),
            items: items
                .iter()
                .map(|(k, v)| perfy_wire::ui::InventoryItem {
                    key: perfy_wire::ui::InventoryKey::new(k).expect("a key"),
                    value: (*v).to_owned(),
                })
                .collect(),
        }));
        m
    }

    /// Item 220: without a chosen supply a desktop assumes 750 W 80 PLUS Gold, a laptop (a lid or a system battery)
    /// its power adapter with the laptop allowance; a chosen supply is used as it is.
    #[test]
    fn the_assumed_supply_follows_the_kind_of_pc() {
        use crate::ui::prefs::PsuChoice;
        use perfy_model::power::{Certification, LAPTOP, Tier as PsuTier};
        let desktop = supply(&PsuChoice::NotSet, &with_inventory(&[("system.lid", "no")]));
        assert!(desktop.assumed);
        assert_eq!(
            (desktop.psu.certification(), desktop.psu.rated_w()),
            (Some(Certification::Plus80(PsuTier::Gold)), 750.0)
        );
        assert!(!laptop(&Model::default()));
        for facts in [[("system.lid", "yes")], [("battery.count", " 1 ")]] {
            let s = supply(&PsuChoice::NotSet, &with_inventory(&facts));
            assert!(s.assumed);
            assert_eq!(s.psu.certification(), None, "{facts:?}");
            assert_eq!(s.psu.allowance(), LAPTOP);
        }
        let chosen = PsuChoice::Certified {
            certification: Certification::Plus80(PsuTier::Titanium),
            rated_w: 1000,
        };
        let s = supply(&chosen, &with_inventory(&[("system.lid", "yes")]));
        assert!(!s.assumed);
        assert_eq!(s.psu.rated_w(), 1000.0);
        assert_eq!(
            assumed_text(&FormatProfile::en_us(), &Psu::laptop_adapter()),
            "Assumed power supply: a laptop power adapter"
        );
    }
    use perfy_wire::ui::{Column, Gap, GapReason, SeriesEnvelope};

    /// LD-06: the parts round to whole watts that add up to the rounded total (the audit's 238 W read 136 + 19 + 60
    /// + 24 = 239, and 127 W read 50 + 23 + 40 + 13 = 126).
    #[test]
    fn whole_parts_add_up_to_the_rounded_total() {
        let parts = [135.7, 18.6, 60.0, 23.5];
        let total = parts.iter().sum::<f64>().round();
        assert_eq!(total, 238.0);
        let w = whole_parts(&parts);
        assert_eq!(w.iter().sum::<f64>(), total, "{w:?}");
        assert_eq!(w, vec![136.0, 19.0, 60.0, 23.0]);
        let w = whole_parts(&[50.45, 22.6, 40.4, 13.35]);
        assert_eq!(w.iter().sum::<f64>(), 127.0, "{w:?}");
        assert_eq!(w, vec![51.0, 23.0, 40.0, 13.0]);
        // Whole parts stay as they are; a part that is not finite leaves the others rounded on their own.
        assert_eq!(whole_parts(&[120.0, 60.0]), vec![120.0, 60.0]);
        assert_eq!(whole_parts(&[1.6, f64::NAN]).first(), Some(&2.0));
        assert!(whole_parts(&[]).is_empty());
    }

    #[test]
    fn the_nearest_sample_within_the_window_is_used() {
        let ring = [(0, 1.0), (1_000_000, 2.0), (2_000_000, 3.0)];
        assert_eq!(at(&ring, 1_100_000, MATCH_US), Some(2.0));
        assert_eq!(at(&ring, 1_600_000, MATCH_US), Some(3.0));
        assert_eq!(at(&ring, -1_000_000, MATCH_US), Some(1.0));
        assert_eq!(at(&ring, 9_000_000, MATCH_US), None);
        assert_eq!(at(&[], 0, MATCH_US), None);
    }

    /// A PC without a graphics card takes its CPU load alone; with cards, the busiest card counts, and an unknown or
    /// absurd card load makes the load unknown (the larger allowance).
    #[test]
    fn the_load_takes_the_busiest_card() {
        assert_eq!(load(Some(0.02), &[]), Some(0.02));
        assert_eq!(load(Some(0.02), &[Some(0.01), Some(0.5)]), Some(0.5));
        assert_eq!(load(Some(0.02), &[Some(0.01), None]), None);
        assert_eq!(load(Some(0.02), &[Some(0.01), Some(f64::NAN)]), None);
        assert_eq!(load(Some(0.02), &[Some(0.01)]), Some(0.02));
        assert_eq!(load(None, &[Some(0.01)]), None);
    }

    #[test]
    fn energy_reads_in_wh_below_1_kwh_and_the_cost_in_the_users_unit() {
        let p = FormatProfile::en_us();
        let mut e = Energy::default();
        e.add(420.0, 3_600_000_000);
        assert_eq!(energy_text(&p, &e), "420\u{a0}Wh");
        e.add(1000.0, 3_600_000_000);
        assert_eq!(energy_text(&p, &e), "1.42\u{a0}kWh");
        let setting = PowerSetting {
            price_per_kwh: Some(0.30),
            price_unit: "EUR".to_owned(),
            ..PowerSetting::default()
        };
        assert_eq!(
            energy_and_cost(&p, &e, &setting),
            "1.42\u{a0}kWh, about 0.43\u{a0}EUR"
        );
        assert_eq!(
            energy_and_cost(&p, &e, &PowerSetting::default()),
            "1.42\u{a0}kWh"
        );
        // LE-19: 12 Wh at 0.20 per kWh is 0.0024: "less than 0.01 EUR", not "about 0.00 EUR".
        let mut small = Energy::default();
        small.add(12.0, 3_600_000_000);
        let cheap = PowerSetting {
            price_per_kwh: Some(0.20),
            ..setting.clone()
        };
        assert_eq!(
            energy_and_cost(&p, &small, &cheap),
            "12\u{a0}Wh, less than 0.01\u{a0}EUR"
        );
    }

    /// BC-1180: a price without a unit showed the cost as a bare number ("about 0.43") on Now, History and
    /// Sessions; it reads in the unit the Settings field shows as its hint.
    #[test]
    fn a_price_without_a_unit_reads_in_the_default_unit() {
        let p = FormatProfile::en_us();
        let mut e = Energy::default();
        e.add(1420.0, 3_600_000_000);
        for unit in ["", "   ", "\u{7}"] {
            let setting = PowerSetting {
                price_per_kwh: Some(0.30),
                price_unit: unit.to_owned(),
                ..PowerSetting::default()
            };
            assert_eq!(
                energy_and_cost(&p, &e, &setting),
                "1.42\u{a0}kWh, about 0.43\u{a0}EUR",
                "unit {unit:?}"
            );
        }
    }

    /// A range takes the narrowest columns that fit, starting on a whole column: 15 minutes in 10 s, a week in
    /// 10-minute columns, any range in at most the asked columns, and an empty or reversed range in one.
    #[test]
    fn a_range_takes_the_narrowest_columns_that_fit() {
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let g = Grid::of(t(0), t(900), 1024);
        assert_eq!((g.width_us, g.px), (10_000_000, 90));
        let week = Grid::of(t(17), t(17 + 7 * 86_400), 1024);
        assert_eq!(week.width_us, 600_000_000);
        assert_eq!(week.from.micros() % week.width_us, 0);
        assert!(week.from <= t(17) && week.to() >= t(17 + 7 * 86_400));
        for (from, to) in [(t(0), t(0)), (t(10), t(0))] {
            let g = Grid::of(from, to, 1024);
            assert_eq!(g.px, 1, "{g:?}");
            assert!(g.width_us > 0);
        }
        let g = Grid::of(t(0), t(400 * 86_400), 1024);
        assert!((1..=MAX_MEANS_PX).contains(&g.px), "{g:?}");
        assert!(g.to() >= t(400 * 86_400), "{g:?}");
    }

    /// BC-3573, BC-1801: a range that ends within one column of `i64::MAX` gets whole columns of its width, on the
    /// epoch's grid and within the `i64` range, up to the last whole column that fits. Counted with a column past
    /// that, its end saturated at `i64::MAX` and the query's columns (`range / px`) were narrower than its width. A
    /// range over the whole `i64` keeps the most columns allowed (a guard: the count is clamped there, before item 582
    /// as after).
    #[test]
    fn a_range_at_the_top_of_the_time_scale_keeps_whole_columns_on_its_grid() {
        let (from, to) = (i64::MAX - 90_000_000, i64::MAX - 1);
        let g = Grid::of(
            Timestamp::from_micros(from),
            Timestamp::from_micros(to),
            1024,
        );
        let end = i128::from(g.from.micros()) + i128::from(g.width_us) * i128::from(g.px);
        let top = i64::MAX - i64::MAX % g.width_us;
        assert_eq!(
            (
                i128::from(g.to().micros()),
                g.from.micros() % g.width_us,
                g.from.micros() <= from
            ),
            (end, 0, true),
            "{g:?}"
        );
        assert_eq!(end, i128::from(top), "{g:?}");
        let all = Grid::of(
            Timestamp::from_micros(i64::MIN),
            Timestamp::from_micros(to),
            1024,
        );
        assert_eq!(i64::from(all.px), i64::from(MAX_MEANS_PX));
    }

    /// N6 F7, POWER-COVERAGE: a range too long for 1 024 columns of an hour (60 days, and the History "All" range of
    /// 366 days) gets up to 16 384 columns of an hour, never day or 2 h columns: every local midnight of the range,
    /// in summer (CEST) and winter (CET) time, is a column boundary, so each day's energy is the local day's.
    #[test]
    fn long_ranges_take_hour_columns_on_local_midnight() {
        let p = FormatProfile::day_first();
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        for days in [60, 366] {
            let (from, to) = (t(0), t(days * 86_400));
            let g = Grid::of(from, to, 1024);
            assert_eq!(g.width_us, 3600 * S, "{days} days");
            assert!(g.px > 1024 && g.px <= MAX_MEANS_PX, "{g:?}");
            assert!(g.from <= from && g.to() >= to);
            let mut day = p.local_midnight(Timestamp::from_micros(from.micros() + 86_400 * S));
            let mut offsets = std::collections::BTreeSet::new();
            while day < to {
                assert_eq!(
                    day.micros().saturating_sub(g.from.micros()) % g.width_us,
                    0,
                    "{}",
                    p.date_time(day)
                );
                offsets.insert(day.micros().rem_euclid(86_400 * S) / S);
                day = p.local_midnight(Timestamp::from_micros(day.micros() + 30 * 3600 * S));
            }
            assert_eq!(offsets.len(), 2, "both CEST and CET midnights: {offsets:?}");
        }
        let longer = Grid::of(t(0), t(700 * 86_400), 1024);
        assert_eq!(longer.width_us, 7200 * S);
        assert!(longer.to() >= t(700 * 86_400), "{longer:?}");
    }

    fn envelope(
        id: u32,
        columns: &[(u16, f32)],
        gaps: &[(i64, i64)],
    ) -> (SeriesEnvelope, Vec<f32>) {
        let env = SeriesEnvelope {
            id: SeriesId(id),
            columns: columns
                .iter()
                .map(|(index, v)| Column {
                    index: *index,
                    first: *v,
                    min: *v,
                    max: *v,
                    last: *v,
                })
                .collect(),
            gaps: gaps
                .iter()
                .map(|(a, b)| Gap {
                    from: Timestamp::from_secs(*a),
                    to: Timestamp::from_secs(*b),
                    reason: GapReason::Suspend,
                })
                .collect(),
        };
        let means = columns.iter().map(|(_, v)| *v).collect();
        (env, means)
    }

    /// Four columns of 60 s: two full ones, one with half of it in a sleep gap (half its energy), one where the card
    /// has no value (time without an estimate, named), and columns without any input add nothing.
    #[test]
    fn the_energy_of_a_range_counts_each_column_less_its_gaps() {
        use perfy_model::power::{Psu, Tier};
        use perfy_wire::ui::Tier as StoreTier;
        let s = Sources {
            cpu: vec![SeriesId(1)],
            cpu_package: 0,
            more_cpus: Vec::new(),
            cpu_loads: Vec::new(),
            intel: false,
            cards: vec![Card {
                entity: "gpu/x".to_owned(),
                name: "Card".to_owned(),
                power: Some(SeriesId(2)),
                load: None,
            }],
        };
        let base = 1_790_000_040;
        let grid = Grid {
            from: Timestamp::from_secs(base),
            width_us: 60_000_000,
            px: 6,
        };
        let (cpu, cpu_means) = envelope(
            1,
            &[(0, 100.0), (1, 100.0), (2, 100.0), (3, 100.0)],
            &[(base + 150, base + 180)],
        );
        let (card, card_means) = envelope(2, &[(0, 200.0), (1, 200.0), (2, 200.0)], &[]);
        let data = SeriesData {
            tier: StoreTier::Raw,
            series: vec![cpu, card],
        };
        let psu = Psu::tier(Tier::Gold, 1000.0).expect("a tier");
        let p = FormatProfile::en_us();
        let d = derive(
            &psu,
            &s,
            &grid,
            whole(&grid),
            &data,
            &ColumnMeans::means_only(vec![cpu_means, card_means]),
            &p,
        );
        // 360 W DC at 36 % of a Gold unit.
        let wall = perfy_model::power::estimate(
            &psu,
            &Inputs {
                cpu_w: Some(100.0),
                gpu_w: vec![Some(200.0)],
                load: Some(1.0),
            },
        )
        .expect("an estimate")
        .wall_w;
        assert_eq!(d.points.len(), 3);
        assert_eq!(d.total.covered_us, 150_000_000);
        assert!((d.total.joules - wall * 150.0).abs() < 1e-6);
        assert_eq!(d.missing_us, 60_000_000);
        assert_eq!(d.first_missing, Some(Missing::NoValue(Input::Gpu(0))));
        assert_eq!(d.days.len(), 1);
        assert_eq!(d.days[0].1, d.total);
    }

    /// Today's columns start on local midnight and end at the latest tick, in whole 120 s columns; the energy of
    /// today counts the columns of the local day only, from the answer to that query.
    #[test]
    fn today_is_the_local_day_up_to_the_latest_tick() {
        use perfy_model::power::{Psu, Tier};
        use perfy_wire::ui::Tier as StoreTier;
        let p = FormatProfile::day_first();
        // 2026-10-14 15:30:00 UTC is 17:30 local (UTC+2): local midnight is 2026-10-13 22:00:00 UTC.
        let latest = Timestamp::from_secs(1_791_991_800);
        let midnight = p.local_midnight(latest);
        assert_eq!(midnight.micros() % 120_000_000, 0);
        assert_eq!(latest.micros_since(midnight) / 1_000_000, 17 * 3600 + 1800);
        let grid = today_grid(&p, Some(latest)).expect("a grid");
        assert_eq!(grid.from, midnight);
        assert_eq!(grid.width_us, 120_000_000);
        assert!(grid.to() >= latest && grid.to().micros() - latest.micros() <= grid.width_us);
        assert_eq!(today_grid(&p, None), None);
        // Two columns with a CPU of 100 W and a card of 200 W at the day's start, and one at the day's end.
        let s = Sources {
            cpu: vec![SeriesId(1)],
            cpu_package: 0,
            more_cpus: Vec::new(),
            cpu_loads: Vec::new(),
            intel: false,
            cards: vec![Card {
                entity: "gpu/x".to_owned(),
                name: "Card".to_owned(),
                power: Some(SeriesId(2)),
                load: None,
            }],
        };
        let last = grid.px - 1;
        let (cpu, cpu_means) = envelope(1, &[(0, 100.0), (1, 100.0), (last, 100.0)], &[]);
        let (card, card_means) = envelope(2, &[(0, 200.0), (1, 200.0), (last, 200.0)], &[]);
        let data = SeriesData {
            tier: StoreTier::Raw,
            series: vec![cpu, card],
        };
        let answer: Answer = Ok((data, ColumnMeans::means_only(vec![cpu_means, card_means])));
        let psu = Psu::tier(Tier::Gold, 1000.0).expect("a tier");
        let wall = perfy_model::power::estimate(
            &psu,
            &Inputs {
                cpu_w: Some(100.0),
                gpu_w: vec![Some(200.0)],
                load: Some(1.0),
            },
        )
        .expect("an estimate")
        .wall_w;
        let e = today_energy(&p, latest, &psu, &s, &grid, &answer).expect("today");
        assert_eq!(e.covered_us, 3 * 120_000_000);
        assert!((e.joules - wall * 360.0).abs() < 1e-6);
        // The same answer read for the next local day holds nothing of it; an error holds nothing.
        let tomorrow = Timestamp::from_micros(latest.micros() + 86_400_000_000);
        assert_eq!(today_energy(&p, tomorrow, &psu, &s, &grid, &answer), None);
        let failed: Answer = Err(SourceError::new(
            crate::ui::source::ErrorKind::Closed,
            "gone",
        ));
        assert_eq!(today_energy(&p, latest, &psu, &s, &grid, &failed), None);
    }

    /// A request is asked once per key, taken when answered, and asked again for another key.
    #[test]
    fn a_key_is_asked_once_and_again_when_it_changes() {
        let p = FormatProfile::day_first();
        let t = Timestamp::from_secs(1_791_991_800);
        let key = |from: Timestamp| -> Key { (Grid::of(from, t, 1024), vec![SeriesId(1)]) };
        let mut asked = Asked::default();
        let (a, b) = (
            key(p.local_midnight(t)),
            key(Timestamp::from_secs(1_791_990_000)),
        );
        assert!(asked.wants(&a));
        asked.sent(7, a.clone(), a.0);
        assert!(!asked.wants(&a) && asked.wants(&b));
        let empty: Answer = Ok((
            SeriesData {
                tier: perfy_wire::ui::Tier::Raw,
                series: Vec::new(),
            },
            ColumnMeans::default(),
        ));
        assert!(!asked.accept(8, &empty));
        assert!(asked.accept(7, &empty));
        assert!(!asked.wants(&a) && asked.answer().is_some());
    }

    /// Overlapping gaps of two inputs are counted once.
    #[test]
    fn overlapping_gaps_are_merged() {
        assert_eq!(
            merged(vec![(5, 9), (0, 6), (20, 30)]),
            vec![(0, 9), (20, 30)]
        );
        assert_eq!(overlap(0, 9, 3, 60), 6);
        assert_eq!(overlap(70, 80, 0, 60), 0);
        // The time both inputs are in a gap.
        assert_eq!(
            common(&[(0, 10), (20, 30)], &[(5, 25), (28, 40)]),
            vec![(5, 10), (20, 25), (28, 30)]
        );
        assert_eq!(common(&[(0, 10)], &[]), vec![]);
    }

    // Regression tests of the N6 investigation of the power views (findings F1 to F8, DEC-145).

    use crate::ui::source::Event;
    use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
    use perfy_model::identity::EntityKey;
    use perfy_wire::ui::CatalogEntry;
    use perfy_wire::ui::CatalogReply;

    const S: i64 = 1_000_000;

    /// A 1000 W 80 PLUS Titanium power supply (its curve: the Titanium points, lowest at 10 % of 1000 W).
    fn titanium_1000() -> Psu {
        Psu::tier(power::Tier::Titanium, 1000.0).expect("a power supply")
    }

    fn gpu_entity() -> String {
        EntityKey::gpu("PCI\\VEN_1002&DEV_7550&SUBSYS_0&REV_C0\\4&0&0&0008")
            .expect("key")
            .as_str()
            .to_owned()
    }

    /// A model fed one frame per `(tick s, values)`: series 1 `cpu.ppt`, 2 `cpu.power.package`, 3 `cpu.busy`,
    /// 4 `gpu.power.board`, 5 `gpu.util` (`None`: a sample without a value).
    fn model_with(frames: &[(i64, [Option<f64>; 5])]) -> Model {
        let g = gpu_entity();
        let rows: [(&str, &str, &str); 5] = [
            ("cpu.ppt", "cpu/pkg0", "rmsdk"),
            ("cpu.power.package", "cpu/pkg0", "emi"),
            ("cpu.busy", "cpu/pkg0", "pdh-cpu"),
            ("gpu.power.board", &g, "adlx"),
            ("gpu.util", &g, "adlx"),
        ];
        let series = rows
            .iter()
            .zip(1u32..)
            .map(|((m, e, s), id)| CatalogEntry {
                id: SeriesId(id),
                desc: perfy_model::metrics::desc(m, EntityKey::parse(e).expect("entity"), s)
                    .expect("catalogued"),
            })
            .collect();
        let mut m = Model::default();
        m.apply(Event::Catalog(CatalogReply::Full { epoch: 1, series }));
        for (tick, values) in frames {
            m.apply(Event::Frame(GroupFrame {
                group: GroupId(0),
                tick: Timestamp::from_micros(tick * S),
                samples: values
                    .iter()
                    .zip(1u32..)
                    .map(|(v, id)| {
                        (
                            SeriesId(id),
                            Sample {
                                value: *v,
                                flags: SampleFlags::NONE,
                            },
                        )
                    })
                    .collect(),
            }));
        }
        m
    }

    /// F1 (DEC-145): steady CPU (40 W) and card (12 W) power, the card at 4 % and the CPU load alternating 9 % and
    /// 11 % every 3 s: the wall power moves by less than 3 W (it stepped by 21.6 W at the old 10 % threshold).
    #[test]
    fn a_load_near_ten_percent_moves_the_wall_power_a_little() {
        let base = 1_790_000_000;
        let frames: Vec<(i64, [Option<f64>; 5])> = (0..12)
            .map(|i| {
                let busy = if (i / 3) % 2 == 0 { 0.09 } else { 0.11 };
                (
                    base + i,
                    [Some(40.0), Some(41.0), Some(busy), Some(12.0), Some(0.04)],
                )
            })
            .collect();
        let m = model_with(&frames);
        let s = sources(&m);
        let walls: Vec<f64> = ring(&m, &titanium_1000(), &s)
            .iter()
            .map(|(_, w)| *w)
            .collect();
        assert_eq!(walls.len(), 12);
        let (lo, hi) = walls
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), w| (lo.min(*w), hi.max(*w)));
        assert!(hi - lo < 3.0, "{walls:?}");
    }

    /// F4: PPT (40 W) has no value at ticks 5 to 7 while the package power (60 W) has. The ring keeps every tick and
    /// takes the CPU power as the live value does: the held PPT for 2.5 periods (ticks 5 and 6), then the package
    /// power (tick 7); at each step the live estimate equals the ring's latest.
    #[test]
    fn the_ring_falls_back_per_tick_like_the_live_value() {
        let base = 1_790_000_000;
        let frames: Vec<(i64, [Option<f64>; 5])> = (0..10)
            .map(|i| {
                let ppt = if (5..8).contains(&i) {
                    None
                } else {
                    Some(40.0)
                };
                (
                    base + i,
                    [ppt, Some(60.0), Some(0.5), Some(12.0), Some(0.5)],
                )
            })
            .collect();
        let m = model_with(&frames);
        let s = sources(&m);
        let r = ring_estimates(&m, &titanium_1000(), &s);
        let ticks: Vec<i64> = r.iter().map(|(t, _)| t / S - base).collect();
        assert_eq!(ticks, (0..10).collect::<Vec<i64>>());
        let cpu: Vec<f64> = r.iter().map(|(_, e)| e.cpu_w).collect();
        assert_eq!(
            cpu,
            [40.0, 40.0, 40.0, 40.0, 40.0, 40.0, 40.0, 60.0, 40.0, 40.0]
        );
        for upto in 1..=frames.len() {
            let mut m = model_with(&frames[..upto]);
            let s = sources(&m);
            m.set_now(Timestamp::from_micros((base + upto as i64 - 1) * S));
            let live = live(&m, &titanium_1000(), &s).expect("an estimate");
            let last = ring_estimates(&m, &titanium_1000(), &s)
                .last()
                .map(|(_, e)| *e);
            assert_eq!(last, Some(live), "tick {}", upto - 1);
        }
    }

    /// DEC-145: the headline is the mean of the last 5 s of the ring (the per-second values 100, 110, ... 190 W of
    /// CPU give the mean of the last five ticks), each part averaged; an empty ring has none.
    #[test]
    fn the_headline_is_the_mean_of_the_last_five_seconds() {
        let base = 1_790_000_000;
        let frames: Vec<(i64, [Option<f64>; 5])> = (0..10)
            .map(|i| {
                let cpu = 100.0 + 10.0 * i as f64;
                (
                    base + i,
                    [Some(cpu), None, Some(0.5), Some(12.0), Some(0.5)],
                )
            })
            .collect();
        let m = model_with(&frames);
        let r = ring_estimates(&m, &titanium_1000(), &sources(&m));
        let mean = recent_mean(&r).expect("a mean");
        assert!((mean.cpu_w - 170.0).abs() < 1e-9, "{}", mean.cpu_w);
        let walls: f64 = r[5..].iter().map(|(_, e)| e.wall_w).sum::<f64>() / 5.0;
        assert!((mean.wall_w - walls).abs() < 1e-9);
        assert!((mean.cpu_w + mean.gpu_w + mean.rest_w - mean.dc_w).abs() < 1e-9);
        assert!((mean.efficiency.value - mean.dc_w / mean.wall_w).abs() < 1e-12);
        assert_eq!(recent_mean(&[]), None);
    }

    /// F8: the DC load alternates 99 W and 101 W around the lowest point of the curve (100 W, 10 % of 1000 W), so
    /// the latest tick's side changes every second; the side of the ring stays the same, and becomes "below" once
    /// two thirds of the ticks are below.
    #[test]
    fn the_side_of_the_curve_comes_from_the_ring_not_the_latest_tick() {
        use perfy_model::power::Bound;
        let base = 1_790_000_000;
        // 40 W of allowance at idle and a 12 W card: CPU 47 W or 49 W.
        let frame = |i: i64, cpu: f64| {
            (
                base + i,
                [Some(cpu), None, Some(0.0), Some(12.0), Some(0.0)],
            )
        };
        let alternating: Vec<(i64, [Option<f64>; 5])> = (0..12)
            .map(|i| frame(i, if i % 2 == 0 { 47.0 } else { 49.0 }))
            .collect();
        let mut latest = Vec::new();
        let mut sides = Vec::new();
        for upto in 4..=alternating.len() {
            let m = model_with(&alternating[..upto]);
            let r = ring_estimates(&m, &titanium_1000(), &sources(&m));
            latest.push(r.last().map(|(_, e)| e.efficiency.bound));
            sides.push(ring_bound(&r));
        }
        assert!(latest.contains(&Some(Bound::BelowFirst)) && latest.contains(&Some(Bound::Inside)));
        assert!(sides.iter().all(|b| *b == Bound::Inside), "{sides:?}");
        let mostly_below: Vec<(i64, [Option<f64>; 5])> = (0..12)
            .map(|i| frame(i, if i % 4 == 0 { 49.0 } else { 47.0 }))
            .collect();
        let m = model_with(&mostly_below);
        assert_eq!(
            ring_bound(&ring_estimates(&m, &titanium_1000(), &sources(&m))),
            Bound::BelowFirst
        );
        assert_eq!(ring_bound(&[]), Bound::Inside);
    }

    /// The frame of second `tick` with the values of [`model_with`]'s five series.
    fn frame(tick: i64, values: [Option<f64>; 5]) -> Event {
        Event::Frame(GroupFrame {
            group: GroupId(0),
            tick: Timestamp::from_micros(tick * S),
            samples: values
                .iter()
                .zip(1u32..)
                .map(|(v, id)| {
                    (
                        SeriesId(id),
                        Sample {
                            value: *v,
                            flags: SampleFlags::NONE,
                        },
                    )
                })
                .collect(),
        })
    }

    /// Second `i`'s values: CPU power moving each second, the card's power and both loads too, a PPT without a value
    /// every 97 s (the package power held instead) and a card load without one every 13 s.
    fn values(i: i64) -> [Option<f64>; 5] {
        let wave = (i % 17) as f64;
        [
            (i % 97 != 50).then_some(40.0 + 3.0 * wave),
            Some(60.0 + wave),
            Some(0.1 + wave / 40.0),
            Some(12.0 + 2.0 * wave),
            (i % 13 != 7).then_some(0.04 + wave / 50.0),
        ]
    }

    /// Item 509 (BOUND): each second of data computes only the ticks within reach of the samples dropped from the
    /// rings' start or added at their end; every result equals a fresh computation, across 18 minutes of data (the
    /// 15-minute rings dropping their oldest samples), and what is kept never exceeds the rings: one estimate per tick.
    #[test]
    fn the_kept_estimates_compute_only_the_ticks_whose_inputs_changed() {
        let base = 1_790_000_000;
        let psu = titanium_1000();
        let mut m = model_with(&[]);
        let kept = KeptEstimates::default();
        let mut most = 0;
        for i in 0..1080 {
            m.apply(frame(base + i, values(i)));
            let s = sources(&m);
            let estimates = kept.get(&m, &psu, &s);
            assert!(
                same_estimates(&estimates, &ring_estimates(&m, &psu, &s)),
                "second {i}"
            );
            let (computed, held) = kept.last_counts().expect("a computation");
            let ring = m.live.values().map(|l| l.ring.len()).max().unwrap_or(0);
            assert!(
                held <= ring,
                "second {i}: {held} ticks held for rings of {ring}"
            );
            if i > 10 {
                most = most.max(computed);
            }
        }
        // The new tick, the two before it (within 1.5 s) and the three after the start (within 2.5 periods); one more
        // after a second a ring has no sample of (7 at most on 2026-12-20), of about 900 ticks.
        assert!(most <= 8, "{most} ticks computed in one second");
        // A build again without new data (the clock's second of an age): no tick computed.
        let s = sources(&m);
        let again = kept.get(&m, &psu, &s);
        assert!(same_estimates(&again, &ring_estimates(&m, &psu, &s)));
        assert_eq!(kept.last_counts().map(|(c, _)| c), Some(0));
    }

    /// Item 509: a change of what the estimates read besides the samples computes every tick: another power supply,
    /// a new connection (the rings replayed from their start), the period of a CPU power ring.
    #[test]
    fn a_change_of_supply_connection_or_period_computes_every_tick() {
        let base = 1_790_000_000;
        let mut m = model_with(&[]);
        for i in 0..60 {
            m.apply(frame(base + i, values(i)));
        }
        let kept = KeptEstimates::default();
        let s = sources(&m);
        let titanium = titanium_1000();
        kept.get(&m, &titanium, &s);
        let gold = Psu::tier(power::Tier::Gold, 750.0).expect("a power supply");
        let check = |m: &Model, psu: &Psu, what: &str| {
            let s = sources(m);
            let estimates = kept.get(m, psu, &s);
            assert!(
                same_estimates(&estimates, &ring_estimates(m, psu, &s)),
                "{what}"
            );
            let (computed, held) = kept.last_counts().expect("a computation");
            assert_eq!(computed, held, "{what}: every tick computed");
        };
        check(&m, &gold, "another power supply");
        // Samples every 2 s from now on: the period of the CPU power rings becomes 2 s.
        for i in 0..12 {
            m.apply(frame(base + 60 + 2 * i, values(60 + 2 * i)));
        }
        check(&m, &gold, "a period of 2 s");
        m.apply(Event::Connected {
            ack: perfy_wire::ui::HelloAck {
                proto_version: perfy_wire::ui::PROTO_VERSION,
                build_id: perfy_wire::ui::BuildId::new(perfy_wire::BUILD_ID).expect("a build id"),
            },
            description: "again".to_owned(),
        });
        for i in 0..5 {
            m.apply(frame(base + 100 + i, values(100 + i)));
        }
        check(&m, &gold, "a new connection");
    }

    /// An envelope of series `id` with `cols` (index, mean) and gaps in µs, and its means.
    fn env(id: u32, cols: &[(u16, f32)], gaps: &[(i64, i64)]) -> (SeriesEnvelope, Vec<f32>) {
        (
            SeriesEnvelope {
                id: SeriesId(id),
                columns: cols
                    .iter()
                    .map(|(index, v)| Column {
                        index: *index,
                        first: *v,
                        min: *v,
                        max: *v,
                        last: *v,
                    })
                    .collect(),
                gaps: gaps
                    .iter()
                    .map(|(a, b)| Gap {
                        from: Timestamp::from_micros(*a),
                        to: Timestamp::from_micros(*b),
                        reason: GapReason::Unknown,
                    })
                    .collect(),
            },
            cols.iter().map(|(_, v)| *v).collect(),
        )
    }

    /// PPT (1), the package power (2) and one card (3), without loads.
    fn two_cpu_sources() -> Sources {
        Sources {
            cpu: vec![SeriesId(1), SeriesId(2)],
            cpu_package: 0,
            more_cpus: Vec::new(),
            cpu_loads: Vec::new(),
            intel: false,
            cards: vec![Card {
                entity: "gpu/x".to_owned(),
                name: "Card".to_owned(),
                power: Some(SeriesId(3)),
                load: None,
            }],
        }
    }

    /// F2: a column counts only the gaps of the CPU series that gave its value (and the cards'): PPT absent over the
    /// range with the package power complete covers the whole range, and so does PPT complete with the package power
    /// missing half of it.
    #[test]
    fn a_column_counts_only_the_gaps_of_the_cpu_series_it_used() {
        let from = 1_790_000_040 * S;
        let grid = Grid {
            from: Timestamp::from_micros(from),
            width_us: 60 * S,
            px: 6,
        };
        let to = grid.to().micros();
        let full: Vec<(u16, f32)> = (0..6).map(|c| (c, 100.0)).collect();
        let card: Vec<(u16, f32)> = (0..6).map(|c| (c, 50.0)).collect();
        let p = FormatProfile::en_us();
        let psu = titanium_1000();
        let run = |ppt: (SeriesEnvelope, Vec<f32>), pkg: (SeriesEnvelope, Vec<f32>)| {
            let gpu = env(3, &card, &[]);
            let data = SeriesData {
                tier: perfy_wire::ui::Tier::Raw,
                series: vec![ppt.0, pkg.0, gpu.0],
            };
            derive(
                &psu,
                &two_cpu_sources(),
                &grid,
                whole(&grid),
                &data,
                &ColumnMeans::means_only(vec![ppt.1, pkg.1, gpu.1]),
                &p,
            )
        };
        let a = run(env(1, &[], &[(from, to)]), env(2, &full, &[]));
        assert_eq!(
            (a.points.len(), a.total.covered_us),
            (6, 360 * S),
            "PPT absent"
        );
        let b = run(
            env(1, &full, &[]),
            env(2, &full[..3], &[(from + 180 * S, to)]),
        );
        assert_eq!(
            (b.points.len(), b.total.covered_us),
            (6, 360 * S),
            "package half missing"
        );
        // A card's gap still counts, and a column without any CPU value counts the time every CPU series has data.
        let c = run(
            env(1, &full[..2], &[(from + 120 * S, to)]),
            env(2, &full[..4], &[(from + 240 * S, to)]),
        );
        assert_eq!(c.points.len(), 4);
        assert_eq!(c.total.covered_us, 240 * S);
        let gpu = env(3, &card, &[(from, from + 30 * S)]);
        let data = SeriesData {
            tier: perfy_wire::ui::Tier::Raw,
            series: vec![env(1, &full, &[]).0, gpu.0],
        };
        let one = Sources {
            cpu: vec![SeriesId(1)],
            ..two_cpu_sources()
        };
        let d = derive(
            &psu,
            &one,
            &grid,
            whole(&grid),
            &data,
            &ColumnMeans::means_only(vec![full_means(), gpu.1]),
            &p,
        );
        assert_eq!(d.total.covered_us, 330 * S);
    }

    fn full_means() -> Vec<f32> {
        vec![100.0; 6]
    }

    /// F5: column 1 is 400 W DC with 54 of its 60 s in a gap, column 2 40 W: the mean shown is the energy over the
    /// covered time (about 145 W), not the plain mean of the two column values (about 296 W).
    #[test]
    fn the_mean_shown_is_the_energy_over_the_covered_time() {
        let from = 1_790_000_040 * S;
        let grid = Grid {
            from: Timestamp::from_micros(from),
            width_us: 60 * S,
            px: 2,
        };
        let s = Sources {
            cpu: vec![SeriesId(1)],
            cpu_package: 0,
            more_cpus: Vec::new(),
            cpu_loads: Vec::new(),
            cards: vec![],
            intel: false,
        };
        let (a, am) = env(
            1,
            &[(0, 400.0), (1, 40.0)],
            &[(from + 6 * S, from + 60 * S)],
        );
        let data = SeriesData {
            tier: Tier::Raw,
            series: vec![a],
        };
        let d = derive(
            &titanium_1000(),
            &s,
            &grid,
            whole(&grid),
            &data,
            &ColumnMeans::means_only(vec![am]),
            &FormatProfile::en_us(),
        );
        let (mean, max) = d.wall_stats().expect("stats");
        let mean = mean.expect("a mean");
        assert!((mean - d.total.joules / 66.0).abs() < 1e-9, "{mean}");
        assert!(mean < 150.0, "{mean}");
        assert_eq!(max, d.points[0].1);
        assert_eq!(Derived::default().wall_stats(), None);
    }

    /// The whole span of `g`, as the range shown.
    fn whole(g: &Grid) -> (Timestamp, Timestamp) {
        (g.from, g.to())
    }

    /// F6: the range [3 s, 903 s) gets the grid [0 s, 910 s) of 10 s columns; with every column filled the energy
    /// covers the range (900 s), not the grid (910 s). A day range covers the day, not the extra columns.
    #[test]
    fn the_energy_covers_the_range_not_the_grid() {
        let t = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let s = Sources {
            cpu: vec![SeriesId(1)],
            cpu_package: 0,
            more_cpus: Vec::new(),
            cpu_loads: Vec::new(),
            cards: vec![],
            intel: false,
        };
        for (from, to) in [(3, 903), (24 * 3600 + 1, 2 * 24 * 3600 + 1)] {
            let grid = Grid::of(t(from), t(to), 1024);
            assert!(grid.from < t(from) && grid.to() > t(to), "{grid:?}");
            let cols: Vec<(u16, f32)> = (0..grid.px).map(|c| (c, 100.0)).collect();
            let (e, m) = env(1, &cols, &[]);
            let data = SeriesData {
                tier: Tier::Raw,
                series: vec![e],
            };
            let d = derive(
                &titanium_1000(),
                &s,
                &grid,
                (t(from), t(to)),
                &data,
                &ColumnMeans::means_only(vec![m]),
                &FormatProfile::en_us(),
            );
            assert_eq!(d.points.len(), usize::from(grid.px));
            assert_eq!(d.total.covered_us, (to - from) * S, "[{from}, {to})");
        }
    }

    /// An answer of `tier` for series 1 with a value in every `step`-th column of `grid`.
    fn tier_answer(tier: Tier, grid: &Grid, step: usize) -> Answer {
        let cols: Vec<(u16, f32)> = (0..grid.px).step_by(step).map(|c| (c, 100.0)).collect();
        let (e, m) = env(1, &cols, &[]);
        Ok((
            SeriesData {
                tier,
                series: vec![e],
            },
            ColumnMeans::means_only(vec![m]),
        ))
    }

    /// F3: a 15-minute range past the raw retention gets 10 s columns, and the store answers from minute buckets (one
    /// column in six). That answer is not kept: the range is asked again in 60 s columns, whose minute answer covers
    /// the whole range in one connected line. An hour answer raises the columns to an hour.
    #[test]
    fn a_coarser_tier_answer_asks_again_in_wider_columns() {
        let from = Timestamp::from_secs(1_790_000_040);
        let to = Timestamp::from_secs(1_790_000_040 + 900);
        let base = Grid::of(from, to, 1024);
        assert_eq!(base.width_us, 10 * S);
        let ids = vec![SeriesId(1)];
        let mut asked = Asked::default();
        asked.sent(1, (base, ids.clone()), base);
        assert!(asked.accept(1, &tier_answer(Tier::Minute, &base, 6)));
        assert!(asked.answer().is_none(), "the coarse answer is not kept");
        assert_eq!(asked.floor_us(&base), 60 * S);
        let wider = Grid::at_least(from, to, 1024, asked.floor_us(&base));
        assert_eq!(wider.width_us, 60 * S);
        let key = (wider, ids.clone());
        assert!(asked.wants(&key));
        asked.sent(2, key.clone(), base);
        let answer = tier_answer(Tier::Minute, &wider, 1);
        assert!(asked.accept(2, &answer));
        assert!(!asked.wants(&key));
        let s = Sources {
            cpu: ids.clone(),
            cpu_package: 0,
            more_cpus: Vec::new(),
            cpu_loads: Vec::new(),
            cards: Vec::new(),
            intel: false,
        };
        let Some((_, Ok((data, means)))) = asked.answer() else {
            panic!("an answer");
        };
        let d = derive(
            &titanium_1000(),
            &s,
            &wider,
            whole(&wider),
            data,
            means,
            &FormatProfile::en_us(),
        );
        assert_eq!(d.points.len(), usize::from(wider.px));
        assert_eq!(d.total.covered_us, i64::from(wider.px) * wider.width_us);
        assert!(
            d.points
                .windows(2)
                .all(|w| w[1].0 - w[0].0 == wider.width_us)
        );
        // A raw answer fits any columns; an hour answer to minute columns raises the floor, never lowers it.
        assert_eq!(coarser(&base, &tier_answer(Tier::Raw, &base, 1)), None);
        asked.sent(3, (wider, ids.clone()), base);
        assert!(asked.accept(3, &tier_answer(Tier::Hour, &wider, 60)));
        assert_eq!(asked.floor_us(&base), 3600 * S);
        assert_eq!(asked.floor_us(&wider), 0, "another range starts at 0");
    }

    /// POWER-COVERAGE (BC-1130): two hour columns from the hour tier, no gap in either; the CPU has 3600 samples of
    /// 1 s in the first and 600 in the second, the card 3600 and 900. The first covers an hour, the second the 600 s
    /// of the input with the fewest samples, not the hour. Without counts (a service of protocol 3 to 5) both count
    /// whole, and the result says it is approximate; a raw answer without counts is not.
    #[test]
    fn rollup_columns_cover_the_time_of_their_samples() {
        use perfy_wire::ui::SampleCounts;
        let from = 1_790_002_800 * S;
        let grid = Grid {
            from: Timestamp::from_micros(from),
            width_us: 3600 * S,
            px: 2,
        };
        let s = Sources {
            cpu: vec![SeriesId(1)],
            cpu_package: 0,
            more_cpus: Vec::new(),
            cpu_loads: Vec::new(),
            intel: false,
            cards: vec![Card {
                entity: "gpu/x".to_owned(),
                name: "Card".to_owned(),
                power: Some(SeriesId(2)),
                load: None,
            }],
        };
        let cpu = env(1, &[(0, 100.0), (1, 50.0)], &[]);
        let card = env(2, &[(0, 200.0), (1, 20.0)], &[]);
        let data = SeriesData {
            tier: Tier::Hour,
            series: vec![cpu.0, card.0],
        };
        let counts = |cpu: [u32; 2], card: [u32; 2]| {
            Some(vec![
                SampleCounts {
                    period_us: 1_000_000,
                    samples: cpu.to_vec(),
                },
                SampleCounts {
                    period_us: 1_000_000,
                    samples: card.to_vec(),
                },
            ])
        };
        let p = FormatProfile::en_us();
        let run = |counts| {
            derive(
                &titanium_1000(),
                &s,
                &grid,
                whole(&grid),
                &data,
                &ColumnMeans {
                    means: vec![cpu.1.clone(), card.1.clone()],
                    counts,
                    not_read: Default::default(),
                },
                &p,
            )
        };
        let d = run(counts([3600, 600], [3600, 900]));
        assert_eq!(d.total.covered_us, 4200 * S);
        assert!(!d.approximate);
        // More samples than the column holds (a bucket started before the column) count the column only.
        let full = run(counts([3700, 9000], [3600, 9000]));
        assert_eq!(full.total.covered_us, 7200 * S);
        let old = run(None);
        assert_eq!(old.total.covered_us, 7200 * S);
        assert!(old.approximate);
        let raw = SeriesData {
            tier: Tier::Raw,
            ..data.clone()
        };
        let d = derive(
            &titanium_1000(),
            &s,
            &grid,
            whole(&grid),
            &raw,
            &ColumnMeans::means_only(vec![cpu.1.clone(), card.1.clone()]),
            &p,
        );
        assert!(!d.approximate, "raw gaps are exact");
    }

    /// CP2-11, BC-1504: without a CPU power series, the reason names the Ryzen Master SDK on AMD only; on Intel the
    /// energy meter alone brings the CPU power.
    #[test]
    fn a_missing_cpu_power_names_the_sdk_on_amd_only() {
        let amd = Sources::default();
        let intel = Sources {
            intel: true,
            ..Sources::default()
        };
        let reason = |s: &Sources| missing_reason(Missing::NoValue(Input::Cpu), s);
        assert_eq!(
            [reason(&amd), reason(&intel)],
            [
                "Perfy has no CPU power reading on this PC (it needs the CPU's energy meter or the Ryzen Master SDK)",
                "Perfy has no CPU power reading on this PC (it needs the CPU's energy meter)",
            ]
        );
    }

    /// Item 620 (BC-3828): a missing board power names the agent while the collector reports none in this session,
    /// whether the card's series was never read or is known without a value (an agent that stopped); with an agent,
    /// the two cases read apart.
    #[test]
    fn a_missing_board_power_names_the_agent_only_without_one() {
        let card = |power: Option<SeriesId>| Sources {
            cards: vec![Card {
                entity: "gpu/0".to_owned(),
                name: "GPU 1002:7550".to_owned(),
                power,
                load: None,
            }],
            ..Sources::default()
        };
        let gpu = Missing::NoValue(Input::Gpu(0));
        let lines: Vec<&str> = [
            (card(None), true),
            (card(Some(SeriesId(7))), true),
            (card(None), false),
            (card(Some(SeriesId(7))), false),
        ]
        .iter()
        .map(|(s, no_agent)| short_reason(gpu, s, *no_agent))
        .collect();
        assert_eq!(
            lines,
            [
                "Needs the Perfy agent",
                "Needs the Perfy agent",
                "GPU power not read",
                "No GPU power reading",
            ]
        );
    }

    /// Item 620 (BC-3828): without an agent, a missing board power names the agent only for a card it can read (AMD,
    /// NVIDIA, or a vendor the entity key does not give); an Intel card's reads "GPU power not read", as starting the
    /// agent would not bring it.
    #[test]
    fn a_missing_board_power_names_the_agent_only_for_a_card_it_reads() {
        let card = |pnp: &str| Sources {
            cards: vec![Card {
                entity: EntityKey::gpu(pnp).expect("key").as_str().to_owned(),
                name: "GPU".to_owned(),
                power: None,
                load: None,
            }],
            ..Sources::default()
        };
        let lines: Vec<&str> = [
            r"PCI\VEN_1002&DEV_7550&SUBSYS_0&REV_C0\4&0&0&0008",
            r"PCI\VEN_10DE&DEV_2786&SUBSYS_0&REV_A1\4&1&0&0008",
            r"PCI\VEN_8086&DEV_E20B&SUBSYS_0&REV_01\4&2&0&0008",
            "no PCI id",
        ]
        .iter()
        .map(|pnp| short_reason(Missing::NoValue(Input::Gpu(0)), &card(pnp), true))
        .collect();
        assert_eq!(
            lines,
            [
                "Needs the Perfy agent",
                "Needs the Perfy agent",
                "GPU power not read",
                "Needs the Perfy agent",
            ]
        );
    }

    /// Item 620: a card index the sources do not hold (garbage from a caller) still gives a line, never a panic.
    #[test]
    fn a_short_reason_for_an_unknown_card_is_still_a_line() {
        assert_eq!(
            short_reason(Missing::NoValue(Input::Gpu(9)), &Sources::default(), false),
            "GPU power not read"
        );
    }

    /// #185 (BC-2927): on several processors the CPU power is the sum of every processor's; a processor without a
    /// finite value is left out and named. One processor keeps its value as it is (an implausible one is named as
    /// before).
    #[test]
    fn several_processors_add_their_cpu_power_and_one_without_a_value_is_left_out() {
        assert_eq!(
            cpu_power((0, Some(60.0)), &[(1, Some(40.0))]),
            (Some(100.0), vec![])
        );
        for absent in [None, Some(f64::NAN), Some(f64::INFINITY)] {
            assert_eq!(
                cpu_power((0, Some(60.0)), &[(1, absent)]),
                (Some(60.0), vec![1])
            );
            assert_eq!(
                cpu_power((0, absent), &[(1, Some(40.0))]),
                (Some(40.0), vec![0])
            );
        }
        assert_eq!(cpu_power((0, None), &[(1, None)]), (None, vec![0, 1]));
        assert_eq!(cpu_power((0, Some(60.0)), &[]), (Some(60.0), vec![]));
        assert!(
            cpu_power((0, Some(f64::NAN)), &[])
                .0
                .is_some_and(f64::is_nan)
        );
        assert_eq!(
            [
                left_out_reason(&[1]),
                left_out_reason(&[0, 2]),
                left_out_reason(&[])
            ],
            [
                Some("the CPU power of processor 2 has no value".to_owned()),
                Some("the CPU power of processor 1 and processor 3 has no value".to_owned()),
                None
            ]
        );
    }

    /// #185 (DEC-190): the load of the allowance is the machine's, weighted by logical processors; one processor's
    /// load is taken as it is.
    #[test]
    fn the_load_of_several_processors_is_the_machines() {
        assert_eq!(machine_load(&[(Some(1.0), 8), (Some(0.0), 8)]), Some(0.5));
        assert_eq!(machine_load(&[(Some(1.0), 8), (Some(0.0), 24)]), Some(0.25));
        assert_eq!(machine_load(&[(Some(1.0), 8), (None, 8)]), Some(1.0));
        assert_eq!(machine_load(&[(Some(0.3), 0)]), Some(0.3));
        assert_eq!(machine_load(&[]), None);
    }

    /// #185: a range on two processors adds both package powers per column and takes the machine's load (processor
    /// 1 busy with 8 logical processors, processor 2 idle with 56: 12.5 %, a lower allowance than processor 1's
    /// 100 %); a column where processor 2 has no value keeps an estimate from processor 1 and counts as time with
    /// processor 2 left out.
    #[test]
    fn a_range_on_two_processors_adds_both_and_names_the_one_left_out() {
        let from = 1_790_000_040 * S;
        let grid = Grid {
            from: Timestamp::from_micros(from),
            width_us: 60 * S,
            px: 4,
        };
        let s = Sources {
            cpu: vec![SeriesId(1)],
            cpu_package: 0,
            more_cpus: vec![(1, SeriesId(2))],
            cpu_loads: vec![(SeriesId(3), 8), (SeriesId(4), 56)],
            ..Sources::default()
        };
        let all = |v: f32, n: u16| (0..n).map(|c| (c, v)).collect::<Vec<(u16, f32)>>();
        let (a, b) = (env(1, &all(100.0, 4), &[]), env(2, &all(50.0, 2), &[]));
        let (busy, idle) = (env(3, &all(1.0, 4), &[]), env(4, &all(0.0, 4), &[]));
        let data = SeriesData {
            tier: perfy_wire::ui::Tier::Raw,
            series: vec![a.0, b.0, busy.0, idle.0],
        };
        let psu = titanium_1000();
        let d = derive(
            &psu,
            &s,
            &grid,
            whole(&grid),
            &data,
            &ColumnMeans::means_only(vec![a.1, b.1, busy.1, idle.1]),
            &FormatProfile::en_us(),
        );
        let wall = |cpu: f64| {
            power::estimate(
                &psu,
                &Inputs {
                    cpu_w: Some(cpu),
                    gpu_w: vec![],
                    load: Some(0.125),
                },
            )
            .expect("an estimate")
            .wall_w
        };
        let walls: Vec<f64> = d.points.iter().map(|(_, w)| *w).collect();
        assert_eq!(
            (walls, d.left_out, d.left_out_us),
            (
                vec![wall(150.0), wall(150.0), wall(100.0), wall(100.0)],
                vec![1],
                120 * S
            )
        );
    }
}
