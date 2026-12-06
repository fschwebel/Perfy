//! CPU power provider (docs/design/sensors.md section 3.3): the Energy Meter Interface (EMI) of AmdPPM, read with
//! `IOCTL_EMI_GET_MEASUREMENT` on every `GUID_DEVICE_ENERGY_METER` interface (no privilege needed).
//!
//! Channels `RAPL_Package<P>_PKG` and `RAPL_Package<P>_Core<N>_CORE` give `cpu.power.package` / `cpu.power.core`
//! (W, gauge, ΔE / Δt with Δt from the meter's AbsoluteTime) and `cpu.energy.package` / `cpu.energy.core` (J per
//! tick, delta series over a 64-bit counter). Derived: `cpu.power.cores` (sum of the core channels) per CCD and per
//! package, and `cpu.power.noncore` (package − Σ cores) per package. RAPL package power is not PPT.
//!
//! Intel names (cpu-support.md §4.1; tester check T1, 2026-11-11: a Core i5-8250U laptop exposed `_PKG`, `_PP0`,
//! `_PP1` and `_DRAM`): `RAPL_Package<P>_PP0` (all cores) gives `cpu.power.cores` of the package when no core
//! channel of that package exists, and then `cpu.power.noncore` = package − PP0; `RAPL_Package<P>_PP1` (integrated
//! graphics) gives `cpu.power.graphics` and `cpu.energy.graphics`; `RAPL_Package<P>_DRAM` (the memory, item 221)
//! gives `cpu.power.dram` and `cpu.energy.dram`. Any other name (`_PSYS`, another driver's naming) gets no series
//! and is listed by [`unknown_channels`] (the inventory's `emi.unknown_channels`).
//!
//! The first sample after construction or resume has no previous reading and is invalid with RESET; so is a
//! sample whose energy or time went backwards (counter reset). A failed measurement drops the previous reading,
//! so a delta never spans more than one tick.

use super::cpu::Layout;
use super::{Slots, desc, res, sum_all, unavailable};
use crate::provider::{Cadence, FrameWriter, Lane, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesKind};
use perfy_model::status::ReasonCode;
use perfy_model::units::Unit;
use perfy_win::{cpu, emi};

/// Source name of every series of this provider.
pub const SOURCE: &str = "emi";

/// What an EMI channel measures, from its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelKind {
    Package(u16),
    Core {
        package: u16,
        core: u16,
    },
    /// `RAPL_Package<P>_PP0`: every core of the package (Intel).
    Cores(u16),
    /// `RAPL_Package<P>_PP1`: the integrated graphics (Intel).
    Graphics(u16),
    /// `RAPL_Package<P>_DRAM`: the memory (Intel, item 221).
    Dram(u16),
    Other,
}

pub(crate) fn parse_channel(name: &str) -> ChannelKind {
    let number = |s: &str| -> Option<u16> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    let Some(rest) = name.strip_prefix("RAPL_Package") else {
        return ChannelKind::Other;
    };
    if let Some(p) = rest.strip_suffix("_PKG").and_then(number) {
        return ChannelKind::Package(p);
    }
    if let Some(p) = rest.strip_suffix("_PP0").and_then(number) {
        return ChannelKind::Cores(p);
    }
    if let Some(p) = rest.strip_suffix("_PP1").and_then(number) {
        return ChannelKind::Graphics(p);
    }
    if let Some(p) = rest.strip_suffix("_DRAM").and_then(number) {
        return ChannelKind::Dram(p);
    }
    if let Some(inner) = rest.strip_suffix("_CORE")
        && let Some((p, c)) = inner.split_once("_Core")
        && let (Some(package), Some(core)) = (number(p), number(c))
    {
        return ChannelKind::Core { package, core };
    }
    ChannelKind::Other
}

/// The channel names Perfy does not know ([`ChannelKind::Other`]), sorted and without duplicates: they get no
/// series (cpu-support.md §4.5, "EMI, unknown channel names").
pub fn unknown_channels(names: &[Vec<String>]) -> Vec<String> {
    let mut v: Vec<String> = names
        .iter()
        .flatten()
        .filter(|n| parse_channel(n) == ChannelKind::Other)
        .cloned()
        .collect();
    v.sort();
    v.dedup();
    v
}

/// One channel's reading against the previous one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Outcome {
    Valid {
        watts: f64,
        joules: f64,
    },
    /// No previous reading, or the counter or its clock went backwards.
    Reset,
    /// The measurement failed this tick.
    Error,
}

pub(crate) fn step(prev: Option<emi::Measurement>, cur: emi::Measurement) -> Outcome {
    let Some(prev) = prev else {
        return Outcome::Reset;
    };
    let Some(de) = cur.energy_pwh.checked_sub(prev.energy_pwh) else {
        return Outcome::Reset;
    };
    match emi::power_watts(prev, cur) {
        Some(watts) => Outcome::Valid {
            watts,
            joules: de as f64 * 3.6e-9,
        },
        None => Outcome::Reset,
    }
}

/// A channel with series: where its reading is and where its values go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mapped {
    pub meter: usize,
    /// Position of the channel in the meter's measurement.
    pub position: usize,
    pub kind: ChannelKind,
    pub power: usize,
    /// No energy series for PP0 (`cpu.power.cores` has no energy counterpart).
    pub energy: Option<usize>,
}

/// A derived sum: series index, the core channels it adds (positions in `Plan::channels`) and, for
/// `cpu.power.noncore`, the package channel the sum is subtracted from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Derived {
    pub series: usize,
    pub cores: Vec<usize>,
    pub minus_from: Option<usize>,
}

/// Series of the provider and how readings map onto them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Plan {
    pub series: Vec<SeriesDesc>,
    pub channels: Vec<Mapped>,
    pub derived: Vec<Derived>,
}

fn energy_desc(metric: &str, entity: EntityKey) -> Result<SeriesDesc, ProviderError> {
    let mut d = desc(
        metric,
        entity,
        SOURCE,
        Unit::Joule,
        SeriesKind::Delta,
        res::ENERGY_J,
    )?;
    d.counter_bits = Some(64);
    Ok(d)
}

impl Plan {
    /// Maps the channels of every meter (`names[meter][position]`) onto the CPU layout. RAPL core N of package P
    /// is the N-th core of that package in layout order (core N = logical processors 2N and 2N+1 here,
    /// sensors.md section 3.3). PP0 gives `cpu.power.cores` of its package only when no core channel of that
    /// package is mapped (Intel has no per-core channel; cpu-support.md §4.1); PP1 gives `cpu.power.graphics` and
    /// `cpu.energy.graphics`, DRAM `cpu.power.dram` and `cpu.energy.dram`. Channels that match nothing get no series ([`unknown_channels`] lists the names
    /// Perfy does not know).
    pub(crate) fn new(layout: &Layout, names: &[Vec<String>]) -> Result<Plan, ProviderError> {
        let mut series = Vec::new();
        let mut channels = Vec::new();
        let mut core_channel = vec![None; layout.cores.len()];
        let mut package_channel: Vec<(u16, usize)> = Vec::new();
        let mut graphics_channel: Vec<u16> = Vec::new();
        let mut dram_channel: Vec<u16> = Vec::new();
        let mut pp0: Vec<(usize, usize, u16)> = Vec::new();
        let has_package = |p: u16| {
            layout
                .packages
                .iter()
                .any(|g| g.entity == EntityKey::cpu_package(p))
        };
        for (meter, list) in names.iter().enumerate() {
            for (position, name) in list.iter().enumerate() {
                let kind = parse_channel(name);
                let (power_metric, energy_metric, entity) = match kind {
                    ChannelKind::Package(p) => {
                        if !has_package(p) || package_channel.iter().any(|(q, _)| *q == p) {
                            continue;
                        }
                        package_channel.push((p, channels.len()));
                        (
                            "cpu.power.package",
                            "cpu.energy.package",
                            EntityKey::cpu_package(p),
                        )
                    }
                    ChannelKind::Core { package, core } => {
                        let Some(k) = layout
                            .cores
                            .iter()
                            .enumerate()
                            .filter(|(_, c)| c.package == package)
                            .nth(usize::from(core))
                            .map(|(k, _)| k)
                        else {
                            continue;
                        };
                        if core_channel.get(k).copied().flatten().is_some() {
                            continue;
                        }
                        let Some(entity) = layout.core_entity(k) else {
                            continue;
                        };
                        if let Some(slot) = core_channel.get_mut(k) {
                            *slot = Some(channels.len());
                        }
                        ("cpu.power.core", "cpu.energy.core", entity)
                    }
                    ChannelKind::Graphics(p) => {
                        if !has_package(p) || graphics_channel.contains(&p) {
                            continue;
                        }
                        graphics_channel.push(p);
                        (
                            "cpu.power.graphics",
                            "cpu.energy.graphics",
                            EntityKey::cpu_package(p),
                        )
                    }
                    ChannelKind::Dram(p) => {
                        if !has_package(p) || dram_channel.contains(&p) {
                            continue;
                        }
                        dram_channel.push(p);
                        (
                            "cpu.power.dram",
                            "cpu.energy.dram",
                            EntityKey::cpu_package(p),
                        )
                    }
                    ChannelKind::Cores(p) => {
                        if has_package(p) && !pp0.iter().any(|(_, _, q)| *q == p) {
                            pp0.push((meter, position, p));
                        }
                        continue;
                    }
                    ChannelKind::Other => continue,
                };
                let power = series.len();
                series.push(desc(
                    power_metric,
                    entity.clone(),
                    SOURCE,
                    Unit::Watt,
                    SeriesKind::Gauge,
                    res::POWER_W,
                )?);
                let energy = series.len();
                series.push(energy_desc(energy_metric, entity)?);
                channels.push(Mapped {
                    meter,
                    position,
                    kind,
                    power,
                    energy: Some(energy),
                });
            }
        }
        // PP0 of a package none of whose cores has a channel: its cores' power, no energy series.
        let mut cores_channel: Vec<(u16, usize)> = Vec::new();
        for (meter, position, p) in pp0 {
            let entity = EntityKey::cpu_package(p);
            let has_core_channel =
                layout.cores.iter().enumerate().any(|(k, c)| {
                    c.package == p && core_channel.get(k).copied().flatten().is_some()
                });
            if has_core_channel {
                continue;
            }
            cores_channel.push((p, channels.len()));
            let power = series.len();
            series.push(desc(
                "cpu.power.cores",
                entity,
                SOURCE,
                Unit::Watt,
                SeriesKind::Gauge,
                res::POWER_W,
            )?);
            channels.push(Mapped {
                meter,
                position,
                kind: ChannelKind::Cores(p),
                power,
                energy: None,
            });
        }
        if channels.is_empty() {
            return Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "no RAPL package, core, PP0, PP1 or DRAM channel on the energy meters"
                    .to_owned(),
            });
        }
        let cores_of = |group_cores: &[usize]| -> Option<Vec<usize>> {
            group_cores
                .iter()
                .map(|&k| core_channel.get(k).copied().flatten())
                .collect()
        };
        let mut derived = Vec::new();
        for g in &layout.ccds {
            if let Some(cores) = cores_of(&g.cores).filter(|c| !c.is_empty()) {
                derived.push(Derived {
                    series: series.len(),
                    cores,
                    minus_from: None,
                });
                series.push(desc(
                    "cpu.power.cores",
                    g.entity.clone(),
                    SOURCE,
                    Unit::Watt,
                    SeriesKind::Gauge,
                    res::POWER_W,
                )?);
            }
        }
        for g in &layout.packages {
            let pkg = package_channel
                .iter()
                .find(|(p, _)| EntityKey::cpu_package(*p) == g.entity)
                .map(|(_, c)| *c);
            let cores = match cores_of(&g.cores).filter(|c| !c.is_empty()) {
                Some(cores) => {
                    derived.push(Derived {
                        series: series.len(),
                        cores: cores.clone(),
                        minus_from: None,
                    });
                    series.push(desc(
                        "cpu.power.cores",
                        g.entity.clone(),
                        SOURCE,
                        Unit::Watt,
                        SeriesKind::Gauge,
                        res::POWER_W,
                    )?);
                    cores
                }
                // The PP0 channel stands for the sum of the cores.
                None => match cores_channel
                    .iter()
                    .find(|(p, _)| EntityKey::cpu_package(*p) == g.entity)
                {
                    Some(&(_, c)) => vec![c],
                    None => continue,
                },
            };
            if let Some(pkg) = pkg {
                derived.push(Derived {
                    series: series.len(),
                    cores,
                    minus_from: Some(pkg),
                });
                series.push(desc(
                    "cpu.power.noncore",
                    g.entity.clone(),
                    SOURCE,
                    Unit::Watt,
                    SeriesKind::Gauge,
                    res::POWER_W,
                )?);
            }
        }
        Ok(Plan {
            series,
            channels,
            derived,
        })
    }

    /// Fills the slots from one outcome per channel (in `channels` order). A derived value needs every input
    /// valid; if one of them is a reset, the derived sample is a reset too.
    pub(crate) fn apply(&self, outcomes: &[Outcome], slots: &mut Slots) {
        for (c, o) in self.channels.iter().zip(outcomes) {
            match *o {
                Outcome::Valid { watts, joules } => {
                    slots.put(c.power, watts);
                    if let Some(e) = c.energy {
                        slots.put(e, joules);
                    }
                }
                Outcome::Reset => {
                    slots.invalid(c.power, SampleFlags::RESET);
                    if let Some(e) = c.energy {
                        slots.invalid(e, SampleFlags::RESET);
                    }
                }
                Outcome::Error => {
                    slots.invalid(c.power, SampleFlags::SOURCE_ERROR);
                    if let Some(e) = c.energy {
                        slots.invalid(e, SampleFlags::SOURCE_ERROR);
                    }
                }
            }
        }
        let watts = |i: usize| match outcomes.get(i) {
            Some(Outcome::Valid { watts, .. }) => Some(*watts),
            _ => None,
        };
        for d in &self.derived {
            let inputs: Vec<usize> = d.cores.iter().copied().chain(d.minus_from).collect();
            let sum = sum_all(d.cores.iter().map(|&i| watts(i)));
            let value = match d.minus_from {
                Some(p) => sum.zip(watts(p)).map(|(s, p)| p - s),
                None => sum,
            };
            match value {
                Some(v) => slots.put(d.series, v),
                None if inputs
                    .iter()
                    .any(|&i| outcomes.get(i) == Some(&Outcome::Reset)) =>
                {
                    slots.invalid(d.series, SampleFlags::RESET);
                }
                None => slots.invalid(d.series, SampleFlags::SOURCE_ERROR),
            }
        }
    }
}

pub struct PowerProvider {
    meters: Vec<emi::Meter>,
    plan: Plan,
    /// Previous reading per mapped channel.
    previous: Vec<Option<emi::Measurement>>,
}

impl PowerProvider {
    pub fn new() -> Result<PowerProvider, ProviderError> {
        let paths = emi::meter_paths().map_err(|e| unavailable("energy meter interfaces", &e))?;
        if paths.is_empty() {
            return Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "no energy meter interface".to_owned(),
            });
        }
        let mut meters = Vec::with_capacity(paths.len());
        let mut first_error = None;
        for p in &paths {
            match emi::Meter::open(p) {
                Ok(m) => meters.push(m),
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        if meters.is_empty()
            && let Some(e) = first_error
        {
            return Err(unavailable("energy meter", &e));
        }
        let topology = cpu::topology().map_err(|e| unavailable("CPU topology", &e))?;
        let layout =
            Layout::from_topology(&topology).map_err(|detail| ProviderError::Unavailable {
                reason: ReasonCode::NotSupported,
                detail,
            })?;
        let names: Vec<Vec<String>> = meters
            .iter()
            .map(|m| m.metadata.channels.iter().map(|c| c.name.clone()).collect())
            .collect();
        let plan = Plan::new(&layout, &names)?;
        let previous = vec![None; plan.channels.len()];
        Ok(PowerProvider {
            meters,
            plan,
            previous,
        })
    }
}

impl Provider for PowerProvider {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.plan.series.clone()
    }

    /// 1 s on a lane of its own: a read of the 16 meters stalls for 8-214 ms under load (sensors.md 3.3).
    fn cadence(&self) -> Cadence {
        Cadence {
            period_us: 1_000_000,
            lane: Lane::Slow,
        }
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let readings: Vec<Option<Vec<emi::Measurement>>> =
            self.meters.iter().map(|m| m.measure().ok()).collect();
        let mut outcomes = Vec::with_capacity(self.plan.channels.len());
        for (c, prev) in self.plan.channels.iter().zip(self.previous.iter_mut()) {
            let cur = readings
                .get(c.meter)
                .and_then(Option::as_ref)
                .and_then(|r| r.get(c.position))
                .copied();
            match cur {
                Some(cur) => {
                    outcomes.push(step(*prev, cur));
                    *prev = Some(cur);
                }
                None => {
                    outcomes.push(Outcome::Error);
                    *prev = None;
                }
            }
        }
        if outcomes.iter().all(|o| *o == Outcome::Error) {
            return Err(ProviderError::Transient(
                "every energy meter measurement failed".to_owned(),
            ));
        }
        let mut slots = Slots::new(self.plan.series.len());
        self.plan.apply(&outcomes, &mut slots);
        slots.write(out, SampleFlags::SOURCE_ERROR);
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        if matches!(event, RuntimeEvent::Resume) {
            self.previous.fill(None);
        }
    }
}

/// `crate::provider::Factory` for the CPU power provider.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(PowerProvider::new()?))
}

#[cfg(test)]
#[path = "power_tests.rs"]
mod tests;
