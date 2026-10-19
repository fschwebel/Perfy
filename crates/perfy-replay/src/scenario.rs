//! `ScenarioBuilder`: deterministic synthetic traces for states that are unsafe or impractical to produce
//! on this machine (docs/dev/testing.md §5). Every scenario carries a one-line reason, stored in the trace
//! note next to its name, and its trace has the origin `Synthetic`.
//!
//! A scenario is a set of sample groups and series, each series driven by a [`Signal`]: a shape over the
//! seconds since the scenario start, optional deterministic jitter, a clamp range and dropout windows. The
//! same builder always gives the same bytes: jitter comes from a hash of the scenario name, the series id
//! and the tick index, never from a clock or a global generator.
//!
//! [`scenarios`] holds the named scenarios used by tests and analytics fixtures.

use crate::trace::{MAX_NOTE, Origin, Trace, TraceError, TraceGroup, TraceHeader, TraceSeries};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::time::Timestamp;
use std::fmt;

/// Longest scenario: one day.
pub const MAX_DURATION_S: u32 = 86_400;
/// Most series in one scenario.
pub const MAX_SCENARIO_SERIES: usize = 256;

/// Why a scenario could not be built.
#[derive(Debug)]
pub enum ScenarioError {
    /// A rule of the builder was broken; the text names it.
    Invalid(&'static str),
    /// The resulting trace breaks a rule of the trace format.
    Trace(TraceError),
}

impl fmt::Display for ScenarioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScenarioError::Invalid(what) => write!(f, "invalid scenario: {what}"),
            ScenarioError::Trace(e) => write!(f, "invalid scenario trace: {e}"),
        }
    }
}

impl std::error::Error for ScenarioError {}

/// The deterministic part of a signal, as a function of the seconds since the scenario start.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Constant(f64),
    /// `from` until `start_s`, then linear to `to` at `end_s`, then `to`.
    Ramp {
        from: f64,
        to: f64,
        start_s: f64,
        end_s: f64,
    },
    /// Piecewise constant: each `(second, value)` holds from that second on; the first value also holds
    /// before its second. Seconds must increase.
    Steps(Vec<(f64, f64)>),
    /// From `start_s` on, `high` for `high_s` seconds then `low` for `low_s` seconds, repeated; `low`
    /// before `start_s`.
    Square {
        low: f64,
        high: f64,
        high_s: f64,
        low_s: f64,
        start_s: f64,
    },
}

impl Shape {
    fn check(&self) -> Result<(), &'static str> {
        let finite = |vs: &[f64]| vs.iter().all(|v| v.is_finite());
        match self {
            Shape::Constant(v) if finite(&[*v]) => Ok(()),
            Shape::Ramp {
                from,
                to,
                start_s,
                end_s,
            } if finite(&[*from, *to, *start_s, *end_s]) && start_s < end_s => Ok(()),
            Shape::Steps(steps)
                if !steps.is_empty()
                    && steps.iter().all(|(s, v)| finite(&[*s, *v]))
                    && steps.is_sorted_by(|a, b| a.0 < b.0) =>
            {
                Ok(())
            }
            Shape::Square {
                low,
                high,
                high_s,
                low_s,
                start_s,
            } if finite(&[*low, *high, *high_s, *low_s, *start_s])
                && *high_s > 0.0
                && *low_s > 0.0 =>
            {
                Ok(())
            }
            _ => Err(
                "signal shape with non-finite values, an empty or unsorted step list, or an empty period",
            ),
        }
    }

    fn at(&self, t: f64) -> f64 {
        match self {
            Shape::Constant(v) => *v,
            Shape::Ramp {
                from,
                to,
                start_s,
                end_s,
            } => {
                if t <= *start_s {
                    *from
                } else if t >= *end_s {
                    *to
                } else {
                    from + (to - from) * ((t - start_s) / (end_s - start_s))
                }
            }
            Shape::Steps(steps) => {
                let first = steps.first().map_or(0.0, |s| s.1);
                steps
                    .iter()
                    .take_while(|(s, _)| *s <= t)
                    .last()
                    .map_or(first, |s| s.1)
            }
            Shape::Square {
                low,
                high,
                high_s,
                low_s,
                start_s,
            } => {
                if t < *start_s {
                    return *low;
                }
                let phase = (t - start_s).rem_euclid(high_s + low_s);
                if phase < *high_s { *high } else { *low }
            }
        }
    }
}

/// A window of seconds `[from_s, to_s)` in which the series has no value and carries `flags`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dropout {
    pub from_s: f64,
    pub to_s: f64,
    pub flags: SampleFlags,
}

/// What a series reports at each tick.
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    pub shape: Shape,
    /// Half-width of the uniform deterministic jitter added to the shape (0 = none).
    pub jitter: f64,
    /// Values are clamped to this range after the jitter.
    pub clamp: Option<(f64, f64)>,
    pub dropouts: Vec<Dropout>,
}

impl Signal {
    pub fn new(shape: Shape) -> Signal {
        Signal {
            shape,
            jitter: 0.0,
            clamp: None,
            dropouts: Vec::new(),
        }
    }

    pub fn constant(v: f64) -> Signal {
        Signal::new(Shape::Constant(v))
    }

    pub fn ramp(from: f64, to: f64, start_s: f64, end_s: f64) -> Signal {
        Signal::new(Shape::Ramp {
            from,
            to,
            start_s,
            end_s,
        })
    }

    pub fn steps(steps: &[(f64, f64)]) -> Signal {
        Signal::new(Shape::Steps(steps.to_vec()))
    }

    pub fn square(low: f64, high: f64, high_s: f64, low_s: f64, start_s: f64) -> Signal {
        Signal::new(Shape::Square {
            low,
            high,
            high_s,
            low_s,
            start_s,
        })
    }

    #[must_use]
    pub fn jitter(mut self, half_width: f64) -> Signal {
        self.jitter = half_width;
        self
    }

    #[must_use]
    pub fn clamp(mut self, min: f64, max: f64) -> Signal {
        self.clamp = Some((min, max));
        self
    }

    /// No value in `[from_s, to_s)`; those samples carry `flags` (for example `STALE` or `SOURCE_ERROR`).
    #[must_use]
    pub fn dropout(mut self, from_s: f64, to_s: f64, flags: SampleFlags) -> Signal {
        self.dropouts.push(Dropout {
            from_s,
            to_s,
            flags,
        });
        self
    }

    fn check(&self) -> Result<(), &'static str> {
        self.shape.check()?;
        if !(self.jitter.is_finite() && self.jitter >= 0.0) {
            return Err("jitter must be finite and not negative");
        }
        if self
            .clamp
            .is_some_and(|(lo, hi)| !(lo.is_finite() && hi.is_finite() && lo <= hi))
        {
            return Err("clamp range must be finite and ordered");
        }
        if self
            .dropouts
            .iter()
            .any(|d| !(d.from_s.is_finite() && d.to_s.is_finite() && d.from_s < d.to_s))
        {
            return Err("dropout windows must be finite and not empty");
        }
        Ok(())
    }

    /// The sample at `t` seconds; `noise` is a uniform value in [-1, 1).
    fn sample(&self, t: f64, noise: f64) -> Sample {
        if let Some(d) = self.dropouts.iter().find(|d| d.from_s <= t && t < d.to_s) {
            return Sample {
                value: None,
                flags: d.flags,
            };
        }
        let mut v = self.shape.at(t) + self.jitter * noise;
        if let Some((lo, hi)) = self.clamp {
            v = v.clamp(lo, hi);
        }
        // A non-finite value is nonsense, not a failed read (DEC-125).
        Sample {
            value: v.is_finite().then_some(v),
            flags: if v.is_finite() {
                SampleFlags::NONE
            } else {
                SampleFlags::IMPLAUSIBLE
            },
        }
    }
}

/// SplitMix64 finaliser: a well-mixed 64-bit hash of `x`.
fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ x.wrapping_shr(30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ x.wrapping_shr(27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ x.wrapping_shr(31)
}

/// FNV-1a 64-bit hash of a name, the jitter seed of a scenario.
fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Uniform value in [-1, 1) from a hash.
fn noise(seed: u64, series: SeriesId, index: u64) -> f64 {
    let h = mix(seed ^ mix(u64::from(series.0) ^ mix(index)));
    // 53 random bits mapped to [0, 2), then shifted.
    (h.wrapping_shr(11) as f64) * (2.0 / (1u64 << 53) as f64) - 1.0
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn is_reason(reason: &str) -> bool {
    !reason.trim().is_empty() && reason.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

/// Builds a synthetic trace. See the module documentation.
#[derive(Debug, Clone)]
pub struct ScenarioBuilder {
    name: &'static str,
    reason: &'static str,
    start: Timestamp,
    duration_s: u32,
    groups: Vec<TraceGroup>,
    series: Vec<(TraceSeries, Signal)>,
}

impl ScenarioBuilder {
    /// A scenario of `duration_s` seconds from `start` (a whole UTC second). `name` is a lower-case word
    /// (letters, digits, `_`, at most 32 bytes); `reason` is one line of printable ASCII saying why the
    /// state is unsafe or impractical to produce. The note `"<name>: <reason>"` must fit in a trace note.
    pub fn new(
        name: &'static str,
        reason: &'static str,
        start: Timestamp,
        duration_s: u32,
    ) -> Result<ScenarioBuilder, ScenarioError> {
        if !is_name(name) {
            return Err(ScenarioError::Invalid(
                "scenario name is not a lower-case word",
            ));
        }
        if !is_reason(reason) {
            return Err(ScenarioError::Invalid(
                "scenario reason is not one line of printable ASCII",
            ));
        }
        if name.len().saturating_add(2).saturating_add(reason.len()) > MAX_NOTE {
            return Err(ScenarioError::Invalid("scenario name and reason too long"));
        }
        if !(1..=MAX_DURATION_S).contains(&duration_s) {
            return Err(ScenarioError::Invalid("duration outside 1 s to 1 day"));
        }
        if start.micros().rem_euclid(1_000_000) != 0 {
            return Err(ScenarioError::Invalid("start is not a whole second"));
        }
        if start
            .checked_add_micros(i64::from(duration_s).saturating_mul(1_000_000))
            .is_none()
        {
            return Err(ScenarioError::Invalid(
                "scenario ends after the last timestamp",
            ));
        }
        Ok(ScenarioBuilder {
            name,
            reason,
            start,
            duration_s,
            groups: Vec::new(),
            series: Vec::new(),
        })
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn reason(&self) -> &'static str {
        self.reason
    }

    /// Declares a sample group. Its period must divide one second or be a whole number of seconds, so
    /// the scenario start is on its grid. Groups are declared in increasing id order.
    pub fn group(&mut self, id: GroupId, period_us: i64) -> Result<&mut Self, ScenarioError> {
        let group = TraceGroup::new(id, period_us)
            .ok_or(ScenarioError::Invalid("group period outside 1 µs to 1 day"))?;
        if !group.grid.is_on_grid(self.start) {
            return Err(ScenarioError::Invalid(
                "scenario start is not on the group's grid",
            ));
        }
        if self.groups.last().is_some_and(|g| g.id >= id) {
            return Err(ScenarioError::Invalid(
                "groups not declared in increasing id order",
            ));
        }
        self.groups.push(group);
        Ok(self)
    }

    /// Adds a series to a declared group and returns its id (1, 2, ... in declaration order).
    pub fn series(
        &mut self,
        group: GroupId,
        desc: SeriesDesc,
        signal: Signal,
    ) -> Result<SeriesId, ScenarioError> {
        if !self.groups.iter().any(|g| g.id == group) {
            return Err(ScenarioError::Invalid("series of an undeclared group"));
        }
        if self.series.len() >= MAX_SCENARIO_SERIES {
            return Err(ScenarioError::Invalid("too many series"));
        }
        if self.series.iter().any(|(s, _)| s.desc.key == desc.key) {
            return Err(ScenarioError::Invalid("duplicate series key"));
        }
        signal.check().map_err(ScenarioError::Invalid)?;
        let n = u32::try_from(self.series.len())
            .map_err(|_| ScenarioError::Invalid("too many series"))?;
        let id = SeriesId(n.saturating_add(1));
        self.series.push((TraceSeries { id, group, desc }, signal));
        Ok(id)
    }

    /// The trace: one frame per group tick in `[start, start + duration)`, every series of the group in
    /// every frame.
    pub fn build(&self) -> Result<Trace, ScenarioError> {
        let header = TraceHeader {
            origin: Origin::Synthetic,
            note: format!("{}: {}", self.name, self.reason),
            groups: self.groups.clone(),
            series: self.series.iter().map(|(s, _)| s.clone()).collect(),
        };
        let seed = fnv1a(self.name);
        let span_us = i64::from(self.duration_s).saturating_mul(1_000_000);
        let mut ticks: Vec<(Timestamp, GroupId, u64)> = Vec::new();
        for g in &self.groups {
            let period = g.grid.period_micros();
            let count = span_us.checked_div(period).unwrap_or(0);
            for k in 0..count {
                let offset = k.saturating_mul(period);
                let tick = self
                    .start
                    .checked_add_micros(offset)
                    .ok_or(ScenarioError::Invalid("tick out of range"))?;
                ticks.push((tick, g.id, k.unsigned_abs()));
            }
        }
        ticks.sort_by_key(|&(tick, group, _)| (tick, group));
        let mut frames = Vec::with_capacity(ticks.len());
        for (tick, group, index) in ticks {
            let t = tick.micros_since(self.start) as f64 / 1e6;
            let samples = self
                .series
                .iter()
                .filter(|(s, _)| s.group == group)
                .map(|(s, signal)| (s.id, signal.sample(t, noise(seed, s.id, index))))
                .collect();
            frames.push(GroupFrame {
                group,
                tick,
                samples,
            });
        }
        let trace = Trace {
            header,
            frames,
            processes: Vec::new(),
        };
        // Checks every rule of the format, so a built scenario is always a valid trace.
        trace.to_bytes().map_err(ScenarioError::Trace)?;
        Ok(trace)
    }
}

/// The named synthetic scenarios (docs/dev/testing.md §5, docs/design/analytics.md §13).
///
/// Every series is built from the metric catalogue (`perfy_model::metrics`, docs/design/metrics.md), so its
/// name, unit, kind and resolution are the ones a provider writes; the GPU, disk and network identities are
/// placeholders, never real device identifiers.
pub mod scenarios {
    use super::{ScenarioBuilder, ScenarioError, Signal};
    use perfy_model::frame::{GroupId, SampleFlags};
    use perfy_model::identity::{EntityKey, SeriesDesc};
    use perfy_model::metrics;
    use perfy_model::time::Timestamp;

    /// Start of every named scenario: 2026-09-23T10:00:00Z.
    pub const START: Timestamp = Timestamp::from_secs(1_790_157_600);
    /// The 1 Hz fast-lane group.
    pub const FAST: GroupId = GroupId(1);
    /// A 30 s slow-lane group (NVMe health).
    pub const SLOW: GroupId = GroupId(2);
    const SECOND: i64 = 1_000_000;
    /// D3DKMT dedicated segment size of the reference GPU (docs/design/analytics.md §3).
    pub const DGPU_BYTES: f64 = 16_974_905_344.0;
    /// Placeholder PnP instance id of the GPU in synthetic scenarios.
    pub const GPU_ID: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\0&0&0&00000000";
    /// Placeholder interface GUID of the network adapter in synthetic scenarios.
    pub const NET_ID: &str = "{00000000-0000-0000-0000-000000000001}";

    fn invalid(what: &'static str) -> ScenarioError {
        ScenarioError::Invalid(what)
    }

    /// The catalogue description of (`metric`, `source`) on `entity`.
    fn catalogued(
        metric: &str,
        entity: EntityKey,
        source: &str,
    ) -> Result<SeriesDesc, ScenarioError> {
        metrics::desc(metric, entity, source)
            .map_err(|_| invalid("series not in the metric catalogue"))
    }

    fn gpu() -> Result<EntityKey, ScenarioError> {
        EntityKey::gpu(GPU_ID).map_err(|_| invalid("gpu key"))
    }

    fn fast(
        name: &'static str,
        reason: &'static str,
        seconds: u32,
    ) -> Result<ScenarioBuilder, ScenarioError> {
        let mut b = ScenarioBuilder::new(name, reason, START, seconds)?;
        b.group(FAST, SECOND)?;
        Ok(b)
    }

    /// F8: Tctl at 95 °C for 120 s (60-180 s) under full load, PPT 170 of 200 W, clock 5.2 → 4.6 GHz.
    pub fn tctl_95c() -> Result<ScenarioBuilder, ScenarioError> {
        let mut b = fast(
            "tctl_95c",
            "unsafe: holding Tctl at 95 deg C for minutes needs a disabled or failing cooler",
            300,
        )?;
        let pkg = EntityKey::cpu_package(0);
        b.series(
            FAST,
            catalogued("cpu.busy", pkg.clone(), "pdh-cpu")?,
            Signal::steps(&[(0.0, 0.04), (60.0, 1.0), (180.0, 0.04)])
                .jitter(0.01)
                .clamp(0.0, 1.0),
        )?;
        b.series(
            FAST,
            catalogued("cpu.tctl", pkg.clone(), "rmsdk")?,
            Signal::steps(&[
                (0.0, 45.0),
                (50.0, 80.0),
                (60.0, 95.0),
                (180.0, 70.0),
                (190.0, 50.0),
            ]),
        )?;
        b.series(
            FAST,
            catalogued("cpu.ppt", pkg.clone(), "rmsdk")?,
            Signal::steps(&[(0.0, 35.0), (60.0, 170.0), (180.0, 35.0)]).jitter(0.5),
        )?;
        b.series(
            FAST,
            catalogued("cpu.ppt.limit", pkg.clone(), "rmsdk")?,
            Signal::constant(200.0),
        )?;
        b.series(
            FAST,
            catalogued("cpu.freq.actual", pkg, "pdh-cpu")?,
            Signal::steps(&[
                (0.0, 5.2e9),
                (75.0, 5.0e9),
                (90.0, 4.8e9),
                (105.0, 4.6e9),
                (180.0, 5.2e9),
            ])
            .jitter(1e7)
            .clamp(4.6e9, 5.2e9),
        )?;
        Ok(b)
    }

    /// F9: VRAM spill inside a game: dedicated VRAM in use at 98.7 % of the dedicated segment, shared (system)
    /// memory used by the GPU growing 0.4 → 2.6 GB, 3D at .80, frame time p99/p50 at 3.2.
    pub fn vram_spill_game() -> Result<ScenarioBuilder, ScenarioError> {
        let mut b = fast(
            "vram_spill_game",
            "impractical: needs a game that overcommits 16 GiB of VRAM at a reproducible point",
            300,
        )?;
        let sys = EntityKey::system();
        b.series(
            FAST,
            catalogued("gpu.vram.dedicated", gpu()?, "pdh")?,
            Signal::ramp(0.62 * DGPU_BYTES, 0.987 * DGPU_BYTES, 0.0, 60.0),
        )?;
        b.series(
            FAST,
            catalogued("gpu.vram.shared", gpu()?, "pdh")?,
            Signal::ramp(0.4e9, 2.6e9, 60.0, 240.0),
        )?;
        b.series(
            FAST,
            catalogued("gpu.util.3d", gpu()?, "pdh")?,
            Signal::constant(0.80).jitter(0.03).clamp(0.0, 1.0),
        )?;
        b.series(
            FAST,
            catalogued("gpu.vram.evicted", gpu()?, "d3dkmt")?,
            Signal::steps(&[(0.0, 0.0), (60.0, 64e6)])
                .jitter(16e6)
                .clamp(0.0, 1e9),
        )?;
        b.series(
            FAST,
            catalogued("frame.time.p50", sys.clone(), "presentmon")?,
            Signal::steps(&[(0.0, 0.0125)]).jitter(0.0003),
        )?;
        b.series(
            FAST,
            catalogued("frame.time.p99", sys, "presentmon")?,
            Signal::steps(&[(0.0, 0.0150), (60.0, 0.040)]).jitter(0.001),
        )?;
        Ok(b)
    }

    /// A TCP retransmit storm of about 1500/s for 60 s (60-120 s) while receive throughput collapses.
    pub fn retransmit_storm() -> Result<ScenarioBuilder, ScenarioError> {
        let mut b = fast(
            "retransmit_storm",
            "impractical: needs a lossy network path; Perfy never injects packet loss",
            180,
        )?;
        let net = EntityKey::net(NET_ID).map_err(|_| invalid("net key"))?;
        b.series(
            FAST,
            catalogued("net.tcp.retransmits", EntityKey::system(), "iphlp")?,
            Signal::steps(&[(0.0, 2.0), (60.0, 1500.0), (120.0, 2.0)])
                .jitter(2.0)
                .clamp(0.0, 1e6),
        )?;
        b.series(
            FAST,
            catalogued("net.rx", net.clone(), "iphlp")?,
            Signal::steps(&[(0.0, 50e6), (60.0, 2e6), (120.0, 50e6)]).jitter(1e6),
        )?;
        b.series(
            FAST,
            catalogued("net.tx", net, "iphlp")?,
            Signal::constant(1e6).jitter(1e5),
        )?;
        Ok(b)
    }

    /// Sensor dropouts: a GPU sensor failing (SOURCE_ERROR, 60-90 s) and going silent (STALE, 150-155 s),
    /// CPU package power missing for 5 s, and NVMe temperature missing on two 30 s slow-lane ticks.
    pub fn sensor_dropout() -> Result<ScenarioBuilder, ScenarioError> {
        let mut b = fast(
            "sensor_dropout",
            "impractical: sensors cannot be made to fail on demand without fault injection in vendor code",
            300,
        )?;
        b.group(SLOW, 30 * SECOND)?;
        b.series(
            FAST,
            catalogued("gpu.temp.hotspot", gpu()?, "adlx")?,
            Signal::constant(68.0)
                .jitter(1.5)
                .dropout(60.0, 90.0, SampleFlags::SOURCE_ERROR)
                .dropout(150.0, 155.0, SampleFlags::STALE),
        )?;
        b.series(
            FAST,
            catalogued("cpu.power.package", EntityKey::cpu_package(0), "emi")?,
            Signal::constant(48.0)
                .jitter(4.0)
                .dropout(200.0, 205.0, SampleFlags::STALE),
        )?;
        let disk = EntityKey::disk("Example NVMe 4TB", "SERIAL-PLACEHOLDER")
            .map_err(|_| invalid("disk key"))?;
        b.series(
            SLOW,
            catalogued("disk.temp", disk, "nvme")?,
            Signal::constant(41.0).dropout(90.0, 150.0, SampleFlags::STALE),
        )?;
        Ok(b)
    }

    /// Signals flapping at thresholds: CPU busy alternating .55/.65 every 4 s, GPU 3D utilisation
    /// alternating .88/.92 every 3 s.
    pub fn threshold_flapping() -> Result<ScenarioBuilder, ScenarioError> {
        let mut b = fast(
            "threshold_flapping",
            "impractical: a real load cannot hold a signal crossing a threshold every few seconds",
            300,
        )?;
        b.series(
            FAST,
            catalogued("cpu.busy", EntityKey::cpu_package(0), "pdh-cpu")?,
            Signal::square(0.55, 0.65, 4.0, 4.0, 0.0),
        )?;
        b.series(
            FAST,
            catalogued("gpu.util.3d", gpu()?, "pdh")?,
            Signal::square(0.88, 0.92, 3.0, 3.0, 0.0),
        )?;
        Ok(b)
    }

    /// Every named scenario, in a stable order.
    pub fn all() -> Result<Vec<ScenarioBuilder>, ScenarioError> {
        Ok(vec![
            tctl_95c()?,
            vram_spill_game()?,
            retransmit_storm()?,
            sensor_dropout()?,
            threshold_flapping()?,
        ])
    }
}
