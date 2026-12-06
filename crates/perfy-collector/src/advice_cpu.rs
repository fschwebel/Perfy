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

use crate::advice_cmd::checkpoint;
use perfy_analyze::advice::CpuTelemetry;
use perfy_analyze::advice::inputs::{
    AcPower, IGPU_BUSY_DAY_SECONDS, IGPU_BUSY_SHARE, IgpuUse, PowerLimitSummary,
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

/// The usable samples of `e` over `[from, to)`, each with its time in µs.
fn read(view: &StoreView, e: &SeriesEntry, from: i64, to: i64) -> Result<Vec<(i64, f64)>, String> {
    checkpoint()?;
    let read = view
        .read_series(
            e.id,
            Timestamp::from_micros(from),
            Timestamp::from_micros(to),
        )
        .map_err(ctx("read"))?;
    Ok(read
        .points
        .iter()
        .filter_map(|p| {
            p.usable()
                .filter(|v| v.is_finite())
                .map(|v| (p.ts.micros(), v))
        })
        .collect())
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
/// such a second is left out.
pub fn igpu_use(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&Snapshot>,
    now: Timestamp,
) -> Result<Vec<IgpuUse>, String> {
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
    let labels = entries.iter().find(|e| e.metric == "label.state");
    let (Some(labels), false) = (labels, integrated.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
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
            for (t, v) in read(view, labels, from, to)? {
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
                for e in series {
                    for (t, v) in read(view, e, from, to)? {
                        let Some(s) = second(t, from) else { continue };
                        let Some(seen_s) = seen.get_mut(s) else {
                            continue;
                        };
                        if !in_use.get(s).copied().unwrap_or(false)
                            || std::mem::replace(seen_s, true)
                        {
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
    Ok(out)
}

/// The latest usable value of `e` in the window, read from the newest day back.
fn latest(
    view: &StoreView,
    e: Option<&SeriesEntry>,
    slices: &[(i64, i64)],
    span: &mut Span,
) -> Result<Option<f64>, String> {
    let Some(e) = e else { return Ok(None) };
    for &(from, to) in slices.iter().rev() {
        if let Some(&(t, v)) = read(view, e, from, to)?.iter().max_by_key(|(t, _)| *t) {
            span.note(t);
            return Ok(Some(v));
        }
    }
    Ok(None)
}

/// D14: the broker's Intel power limits and throttle seconds; `None` without any of their series.
pub fn power_limits(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<Option<PowerLimitSummary>, String> {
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
    if pl1.is_none() && pl2.is_none() && tau.is_none() && mask.is_none() {
        return Ok(None);
    }
    let slices = days(now);
    let mut span = Span::default();
    let pl1_w = latest(view, pl1, &slices, &mut span)?;
    let pl2_w = latest(view, pl2, &slices, &mut span)?;
    let tau_s = latest(view, tau, &slices, &mut span)?;
    let mut throttle_seconds = 0u64;
    if let Some(e) = mask {
        for &(from, to) in &slices {
            for (t, v) in read(view, e, from, to)? {
                if throttle::from_value(v).is_some() {
                    throttle_seconds = throttle_seconds.saturating_add(1);
                    span.note(t);
                }
            }
        }
    }
    Ok(Some(PowerLimitSummary {
        from: span.first.map_or(now, Timestamp::from_micros),
        to: span.last.map_or(now, Timestamp::from_micros),
        throttle_seconds,
        pl1_w,
        pl2_w,
        tau_s,
    }))
}

/// D13 (249, AR-06): the seconds of the window on AC power and on battery, from `power.ac` (source `battery`, the
/// system entity; 1 on AC, 0 on battery, written only while a system battery is present); `None` without the series
/// or a sample.
pub fn ac_power(
    view: &StoreView,
    entries: &[SeriesEntry],
    now: Timestamp,
) -> Result<Option<AcPower>, String> {
    let Some(e) = entries
        .iter()
        .find(|e| e.metric == "power.ac" && e.source == "battery")
    else {
        return Ok(None);
    };
    // Item 447 (BC-3255): a sample stands for its source's period (5 s for `battery`), not one second; counted
    // as one, every duration was a fifth of the real one and the one-hour minimum was in effect five hours.
    let per = perfy_model::metrics::slow_period_us(&e.source)
        .map_or(1, |us| u64::try_from(us / 1_000_000).unwrap_or(1).max(1));
    let mut ac = AcPower::default();
    for (from, to) in days(now) {
        for (_, v) in read(view, e, from, to)? {
            if v == 1.0 {
                ac.on_ac_seconds = ac.on_ac_seconds.saturating_add(per);
            } else if v == 0.0 {
                ac.on_battery_seconds = ac.on_battery_seconds.saturating_add(per);
            }
        }
    }
    Ok((ac != AcPower::default()).then_some(ac))
}

/// D12, D13's power source and D14 together.
pub fn cpu_telemetry(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&Snapshot>,
    now: Timestamp,
) -> Result<CpuTelemetry, String> {
    Ok(CpuTelemetry {
        igpu_use: igpu_use(view, entries, inventory, now)?,
        power_limits: power_limits(view, entries, now)?,
        ac: ac_power(view, entries, now)?,
    })
}

#[cfg(test)]
#[path = "advice_cpu_tests.rs"]
mod tests;
