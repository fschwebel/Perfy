//! The CPU-family telemetry of the day-0 rules D12 and D14 (cpu-support.md §7.2, advisor.md §3; next step 60,
//! CPU-TELEMETRY), read from the store over the last [`CPU_DAYS`] days in 24 h slices ending now (at most 86 400
//! points of a 1 s series per read; `read_series` has no cap of its own, N3F-F06), folded as they are read:
//!
//! - D12, per integrated GPU of the inventory (`gpu.<i>.kind` `integrated`, matched to its `gpu.util.3d` series by
//!   the PCI vendor and device `gpu.<i>.device`): its 3D use in the seconds the classifier labelled in use
//!   (`label.state` LIMITED, UNCONSTRAINED or CAPPED, not IDLE), each sample clamped to 0 to 1. Without the labels
//!   the use while in use is not known, and nothing is passed (D12: "not recorded yet"). Since 249 the adapter's
//!   `gpu.util.video_codec` and `gpu.util.compute` of the same seconds too, and the days with a minute of any engine
//!   busy.
//! - D13 (249): the seconds on AC power and on battery (`power.ac`).
//! - D14: the latest `cpu.pl1.limit`, `cpu.pl2.limit` and `cpu.pl1.time` of the broker (source `pawnio`, entity
//!   `cpu/pkg0`) and the seconds with a `cpu.throttle` sample that is a mask (an exact integer below 2^24,
//!   `perfy_model::board::intel_msr::throttle::from_value`, N3B-F09). Without any of these series the summary is
//!   absent (D14 not applicable, CS-D7).
//!
//! An IMPLAUSIBLE or invalid sample is not used (`usable`). An interrupted read ends the evaluation (BC-975).
//!
//! Item 530 (BC-977): the samples of a stored block that does not decode are not known ([`read`] gives their spans), so
//! each reader leaves out what they would decide and names them in the Inputs paragraph ([`CpuRead`]); before, their
//! seconds read as seconds without a sample. D12: a second whose `label.state` is not known is no second in use, so it
//! counts for no engine; one in which a series of an engine is not known is left out of that engine (of the active
//! seconds for the 3D engine), whatever another series of the engine holds (BC-3404), and is never a busy second. D13:
//! those seconds are on neither power source. D14: a limit whose newest reading may be in such a block is not passed
//! (`None`: not read, which D14 never takes for "no limit"), and the throttle seconds are those of the samples read.
//! The evaluation passes the three readers' spans to the rules (`Telemetry::not_read`), which state no absence from
//! them (review 530-correctness-2, 530-robustness-2: D13 and D14 did not read them at first).

use crate::advice_cmd::checkpoint;
use crate::advice_reads::{NotReadSeries, UnreadSlots, UnreadSpan};
use perfy_analyze::advice::CpuTelemetry;
use perfy_analyze::advice::inputs::{
    AC_WINDOW_ENTITY, AcPower, IGPU_BUSY_DAY_SECONDS, IGPU_BUSY_SHARE, IgpuUse, PowerLimitSummary,
};
use perfy_analyze::advice::rules::Inv;
use perfy_analyze::label::State;
use perfy_analyze::mapper::gpu_device;
use perfy_model::board::intel_msr::throttle;
use perfy_model::identity::EntityKey;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::view::StoreView;

/// Days of telemetry read for D12 and D14 (the 7 days of cpu-support.md §7.2).
pub const CPU_DAYS: i64 = 7;
const DAY_US: i64 = 86_400_000_000;
const SECONDS_PER_DAY: usize = 86_400;
/// The broker's package entity of the Intel series.
const PACKAGE: &str = "cpu/pkg0";
/// The `label.state` codes of a second in use (every state but IDLE).
const IN_USE: [State; 3] = [State::Limited, State::Unconstrained, State::Capped];

fn ctx<E: std::fmt::Display>(context: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{context}: {e}")
}

/// The day slices `[from, to)` of the window `[now - CPU_DAYS days, now]`, oldest first.
fn days(now: Timestamp) -> Vec<(i64, i64)> {
    let end = now.micros().saturating_add(1);
    let mut from = now.micros().saturating_sub(CPU_DAYS.saturating_mul(DAY_US));
    let mut out = Vec::new();
    while from < end {
        let to = from.saturating_add(DAY_US).min(end);
        out.push((from, to));
        from = to;
    }
    out
}

/// The second of `t` in the day slice that starts at `from`.
fn second(t: i64, from: i64) -> Option<usize> {
    usize::try_from(t.saturating_sub(from).div_euclid(1_000_000))
        .ok()
        .filter(|s| *s < SECONDS_PER_DAY)
}

/// The usable samples of a read, each with its time in µs, and the spans of its range whose samples are not known.
type KnownValues = (Vec<(i64, f64)>, Vec<UnreadSpan>);

/// The usable samples of `e` over `[from, to)`, each with its time in µs, and the spans of the range whose samples are
/// not known (item 530: a stored block that does not decode).
fn read(view: &StoreView, e: &SeriesEntry, from: i64, to: i64) -> Result<KnownValues, String> {
    checkpoint()?;
    let read = crate::advice_reads::read_known(
        view,
        e,
        Timestamp::from_micros(from),
        Timestamp::from_micros(to),
    )
    .map_err(ctx("read"))?;
    let values = read
        .points
        .iter()
        .filter_map(|p| {
            p.usable()
                .filter(|v| v.is_finite())
                .map(|v| (p.ts.micros(), v))
        })
        .collect();
    Ok((values, read.unread))
}

/// What [`cpu_telemetry`] read, and per reader the samples it could not read (item 530), for the Inputs lines.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct CpuRead {
    pub telemetry: CpuTelemetry,
    /// D12: `label.state` and the integrated GPUs' engines.
    pub igpu_not_read: NotReadSeries,
    /// D14: the broker's limits and throttle mask.
    pub limits_not_read: NotReadSeries,
    /// D13: `power.ac`.
    pub ac_not_read: NotReadSeries,
    /// Review 558-correctness-1: the error of each reader whose read failed whole (its part of `telemetry` is then
    /// empty); the others are read whatever it is.
    pub errors: CpuReadErrors,
}

/// The read errors of the readers of [`cpu_telemetry`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CpuReadErrors {
    /// D12's [`igpu_use`].
    pub igpu: Option<String>,
    /// D14's [`power_limits`].
    pub limits: Option<String>,
    /// D13's [`ac_power`].
    pub ac: Option<String>,
}

/// The first and last time of what was read.
#[derive(Debug, Clone, Copy, Default)]
struct Span {
    first: Option<i64>,
    last: Option<i64>,
}

impl Span {
    fn note(&mut self, t: i64) {
        self.first = Some(self.first.map_or(t, |f| f.min(t)));
        self.last = Some(self.last.map_or(t, |l| l.max(t)));
    }
}

/// D12: the 3D use of each integrated GPU of the inventory while the machine was in use; a GPU without a sample in
/// such a second is left out. Item 530: with the samples it could not read (see the module documentation).
pub(crate) fn igpu_use(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&Snapshot>,
    now: Timestamp,
) -> Result<(Vec<IgpuUse>, NotReadSeries), String> {
    let inv = Inv(inventory);
    let integrated: Vec<(String, String)> = inv
        .indices("gpu")
        .into_iter()
        .filter(|i| inv.get(&format!("gpu.{i}.kind")) == Some("integrated"))
        .filter_map(|i| {
            let device = inv.get(&format!("gpu.{i}.device"))?.to_ascii_uppercase();
            Some((i, device))
        })
        .collect();
    let mut not_read = NotReadSeries::default();
    let labels = entries.iter().find(|e| e.metric == "label.state");
    let (Some(labels), false) = (labels, integrated.is_empty()) else {
        return Ok((Vec::new(), not_read));
    };
    let mut out = Vec::new();
    // Item 530: per day, the seconds in which a series of an engine is not known. A second whose label is not known
    // has no label read, so it is not in use: it counts for no engine without a check of its own.
    let mut engine_unknown = UnreadSlots::new(SECONDS_PER_DAY);
    for (index, device) in integrated {
        let of = |metric: &str| -> Vec<&SeriesEntry> {
            entries
                .iter()
                .filter(|e| e.metric == metric)
                .filter(|e| {
                    EntityKey::parse(&e.entity)
                        .ok()
                        .and_then(|k| gpu_device(&k))
                        .is_some_and(|d| d == device)
                })
                .collect()
        };
        // 249 (AR-09): the 3D engine decides the in-use seconds counted; the video codec and compute engines of the
        // same seconds are read too, since encoding, decoding and compute also use the integrated graphics.
        let engines = [
            of("gpu.util.3d"),
            of("gpu.util.video_codec"),
            of("gpu.util.compute"),
        ];
        if engines[0].is_empty() {
            continue;
        }
        let mut span = Span::default();
        let mut seconds = 0u64;
        let mut sums = [0.0f64; 3];
        let mut counts = [0u64; 3];
        let mut busy_days = 0u32;
        for (from, to) in days(now) {
            let mut in_use = vec![false; SECONDS_PER_DAY];
            let (states, unread) = read(view, labels, from, to)?;
            not_read.add(&labels.metric, &labels.entity, &unread);
            for (t, v) in states {
                if IN_USE.iter().any(|s| v == f64::from(s.code()))
                    && let Some(slot) = second(t, from).and_then(|s| in_use.get_mut(s))
                {
                    *slot = true;
                }
            }
            // Per engine, the second's value (the first series that has it); NaN: no sample.
            let mut busy = vec![false; SECONDS_PER_DAY];
            for (n, series) in engines.iter().enumerate() {
                let mut seen = vec![false; SECONDS_PER_DAY];
                // Item 530: every series of the engine is read before any of its seconds counts, so that a second whose
                // sample one of them could not read is left out whatever another series holds (BC-3404).
                let mut reads = Vec::with_capacity(series.len());
                engine_unknown.clear();
                for e in series {
                    let (v, unread) = read(view, e, from, to)?;
                    engine_unknown.mark(&unread, from);
                    not_read.add(&e.metric, &format!("gpu.{index}"), &unread);
                    reads.push(v);
                }
                for (t, v) in reads.into_iter().flatten() {
                    let Some(s) = second(t, from) else { continue };
                    if engine_unknown.holds(s) {
                        continue;
                    }
                    let Some(seen_s) = seen.get_mut(s) else {
                        continue;
                    };
                    if !in_use.get(s).copied().unwrap_or(false) || std::mem::replace(seen_s, true) {
                        continue;
                    }
                    let v = v.clamp(0.0, 1.0);
                    if let (Some(sum), Some(count)) = (sums.get_mut(n), counts.get_mut(n)) {
                        *sum += v;
                        *count = count.saturating_add(1);
                    }
                    if v >= IGPU_BUSY_SHARE
                        && let Some(b) = busy.get_mut(s)
                    {
                        *b = true;
                    }
                    // The 3D engine's seconds are the active seconds and the window.
                    if n == 0 {
                        seconds = seconds.saturating_add(1);
                        span.note(t);
                    }
                }
            }
            let busy_seconds = busy.iter().filter(|b| **b).count();
            if u64::try_from(busy_seconds).unwrap_or(u64::MAX) >= IGPU_BUSY_DAY_SECONDS {
                busy_days = busy_days.saturating_add(1);
            }
        }
        let (Some(first), Some(last)) = (span.first, span.last) else {
            continue;
        };
        // At most 7 days of seconds: exact in f64.
        #[allow(clippy::cast_precision_loss)]
        let mean = |n: usize| {
            let count = counts.get(n).copied().unwrap_or(0);
            (count > 0).then(|| sums.get(n).copied().unwrap_or(0.0) / count as f64)
        };
        out.push(IgpuUse {
            gpu: index,
            from: Timestamp::from_micros(first),
            to: Timestamp::from_micros(last),
            active_seconds: seconds,
            mean_3d: mean(0).unwrap_or(0.0),
            mean_video: mean(1),
            mean_compute: mean(2),
            busy_days,
        });
    }
    Ok((out, not_read))
}

/// The latest usable value of `e` in the window, read from the newest day back. Item 530: `None` as well when a stored
/// block after the latest value read, or of a newer day without a value, does not decode (it may hold the latest one);
/// its spans are added to `not_read`.
fn latest(
    view: &StoreView,
    e: Option<&SeriesEntry>,
    slices: &[(i64, i64)],
    (span, not_read): (&mut Span, &mut NotReadSeries),
) -> Result<Option<f64>, String> {
    let Some(e) = e else { return Ok(None) };
    for &(from, to) in slices.iter().rev() {
        let (values, unread) = read(view, e, from, to)?;
        match values.iter().max_by_key(|(t, _)| *t) {
            Some(&(t, v)) => {
                let after = crate::advice_reads::unread_after(&unread, t);
                if !after.is_empty() {
                    not_read.add(&e.metric, &e.entity, &after);
                    return Ok(None);
                }
                span.note(t);
                return Ok(Some(v));
            }
            None if !unread.is_empty() => {
                not_read.add(&e.metric, &e.entity, &unread);
                return Ok(None);
            }
            None => {}
        }
    }
    Ok(None)
}

/// D14: the broker's Intel power limits and throttle seconds; `None` without any of their series. Item 530: with the
/// samples it could not read (see the module documentation).
pub(crate) fn power_limits(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<(Option<PowerLimitSummary>, NotReadSeries), String> {
    let series = |metric: &str| {
        entries
            .iter()
            .find(|e| e.metric == metric && e.source == "pawnio" && e.entity == PACKAGE)
    };
    let (pl1, pl2, tau, mask) = (
        series("cpu.pl1.limit"),
        series("cpu.pl2.limit"),
        series("cpu.pl1.time"),
        series("cpu.throttle"),
    );
    let mut not_read = NotReadSeries::default();
    if pl1.is_none() && pl2.is_none() && tau.is_none() && mask.is_none() {
        return Ok((None, not_read));
    }
    let slices = days(now);
    let mut span = Span::default();
    let pl1_w = latest(view, pl1, &slices, (&mut span, &mut not_read))?;
    let pl2_w = latest(view, pl2, &slices, (&mut span, &mut not_read))?;
    let tau_s = latest(view, tau, &slices, (&mut span, &mut not_read))?;
    let mut throttle_seconds = 0u64;
    if let Some(e) = mask {
        for &(from, to) in &slices {
            let (values, unread) = read(view, e, from, to)?;
            not_read.add(&e.metric, &e.entity, &unread);
            for (t, v) in values {
                if throttle::from_value(v).is_some() {
                    throttle_seconds = throttle_seconds.saturating_add(1);
                    span.note(t);
                }
            }
        }
    }
    let summary = PowerLimitSummary {
        from: span.first.map_or(now, Timestamp::from_micros),
        to: span.last.map_or(now, Timestamp::from_micros),
        throttle_seconds,
        pl1_w,
        pl2_w,
        tau_s,
    };
    Ok((Some(summary), not_read))
}

/// D13 (249, AR-06): the seconds of the window on AC power and on battery, from `power.ac` (source `battery`, the
/// system entity; 1 on AC, 0 on battery, written only while a system battery is present); `None` without the series
/// or a sample. Item 530: with the samples it could not read, on neither power source.
pub(crate) fn ac_power(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<(Option<AcPower>, NotReadSeries), String> {
    let mut not_read = NotReadSeries::default();
    let Some(e) = entries
        .iter()
        .find(|e| e.metric == "power.ac" && e.source == "battery")
    else {
        return Ok((None, not_read));
    };
    // Item 447 (BC-3255): a sample stands for its source's period (5 s for `battery`), not one second; counted
    // as one, every duration was a fifth of the real one and the one-hour minimum was in effect five hours.
    let per = perfy_model::metrics::slow_period_us(&e.source)
        .map_or(1, |us| u64::try_from(us / 1_000_000).unwrap_or(1).max(1));
    let mut ac = AcPower::default();
    for (from, to) in days(now) {
        let (values, unread) = read(view, e, from, to)?;
        // Item 645 (BC-3881): named apart from D18's entry of the same metric (`power_state`).
        not_read.add(&e.metric, AC_WINDOW_ENTITY, &unread);
        for (_, v) in values {
            if v == 1.0 {
                ac.on_ac_seconds = ac.on_ac_seconds.saturating_add(per);
            } else if v == 0.0 {
                ac.on_battery_seconds = ac.on_battery_seconds.saturating_add(per);
            }
        }
    }
    Ok(((ac != AcPower::default()).then_some(ac), not_read))
}

/// D12, D13's power source and D14 together, with what each could not read (item 530). Review 558-correctness-1: each
/// reader is optional on its own (`advice_cmd::optional`): one that fails gives its part nothing and its error
/// ([`CpuRead::errors`]), and the others keep what they read. Before, the first error failed all three, and the error
/// entries of D12 and D14 were passed whichever reader failed: D14 then said that the power-limit registers could not
/// be read on a PC that stores none. Only an interrupted read ends the read (and the evaluation).
pub(crate) fn cpu_telemetry(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&Snapshot>,
    now: Timestamp,
) -> Result<CpuRead, String> {
    use crate::advice_cmd::{injected, optional};
    let mut errors = CpuReadErrors::default();
    let (igpu_use, igpu_not_read) = match optional(injected(
        "igpu_use",
        igpu_use(view, entries, inventory, now),
    ))? {
        Ok(r) => r,
        Err(e) => {
            errors.igpu = Some(e);
            Default::default()
        }
    };
    let (power_limits, limits_not_read) =
        match optional(injected("power_limits", power_limits(view, entries, now)))? {
            Ok(r) => r,
            Err(e) => {
                errors.limits = Some(e);
                Default::default()
            }
        };
    let (ac, ac_not_read) = match optional(injected("ac_power", ac_power(view, entries, now)))? {
        Ok(r) => r,
        Err(e) => {
            errors.ac = Some(e);
            Default::default()
        }
    };
    Ok(CpuRead {
        telemetry: CpuTelemetry {
            igpu_use,
            power_limits,
            ac,
        },
        igpu_not_read,
        limits_not_read,
        ac_not_read,
        errors,
    })
}

#[cfg(test)]
#[path = "advice_cpu_tests.rs"]
mod tests;
