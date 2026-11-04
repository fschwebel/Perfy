//! The CPU-family telemetry of the day-0 rules D12 and D14 (cpu-support.md §7.2, advisor.md §3; next step 60,
//! CPU-TELEMETRY), read from the store over the last [`CPU_DAYS`] days in 24 h slices ending now (at most 86 400
//! points of a 1 s series per read; `read_series` has no cap of its own, N3F-F06), folded as they are read:
//!
//! - D12, per integrated GPU of the inventory (`gpu.<i>.kind` `integrated`, matched to its `gpu.util.3d` series by
//!   the PCI vendor and device `gpu.<i>.device`): its 3D use in the seconds the classifier labelled in use
//!   (`label.state` LIMITED, UNCONSTRAINED or CAPPED, not IDLE), each sample clamped to 0 to 1. Without the labels
//!   the use while in use is not known, and nothing is passed (D12: "not recorded yet").
//! - D14: the latest `cpu.pl1.limit`, `cpu.pl2.limit` and `cpu.pl1.time` of the broker (source `pawnio`, entity
//!   `cpu/pkg0`) and the seconds with a `cpu.throttle` sample that is a mask (an exact integer below 2^24,
//!   `perfy_model::board::intel_msr::throttle::from_value`, N3B-F09). Without any of these series the summary is
//!   absent (D14 not applicable, CS-D7).
//!
//! An IMPLAUSIBLE or invalid sample is not used (`usable`). An interrupted read ends the evaluation (BC-975).

use crate::advice_cmd::checkpoint;
use perfy_analyze::advice::CpuTelemetry;
use perfy_analyze::advice::inputs::{IgpuUse, PowerLimitSummary};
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
        let gpus: Vec<&SeriesEntry> = entries
            .iter()
            .filter(|e| e.metric == "gpu.util.3d")
            .filter(|e| {
                EntityKey::parse(&e.entity)
                    .ok()
                    .and_then(|k| gpu_device(&k))
                    .is_some_and(|d| d == device)
            })
            .collect();
        if gpus.is_empty() {
            continue;
        }
        let (mut seconds, mut sum, mut span) = (0u64, 0.0f64, Span::default());
        for (from, to) in days(now) {
            let mut in_use = vec![false; SECONDS_PER_DAY];
            for (t, v) in read(view, labels, from, to)? {
                if IN_USE.iter().any(|s| v == f64::from(s.code()))
                    && let Some(slot) = second(t, from).and_then(|s| in_use.get_mut(s))
                {
                    *slot = true;
                }
            }
            for e in &gpus {
                for (t, v) in read(view, e, from, to)? {
                    // A second counts once (the first GPU series that has it).
                    let Some(slot) = second(t, from).and_then(|s| in_use.get_mut(s)) else {
                        continue;
                    };
                    if !std::mem::replace(slot, false) {
                        continue;
                    }
                    seconds = seconds.saturating_add(1);
                    sum += v.clamp(0.0, 1.0);
                    span.note(t);
                }
            }
        }
        let (Some(first), Some(last)) = (span.first, span.last) else {
            continue;
        };
        // At most 7 days of seconds: exact in f64.
        #[allow(clippy::cast_precision_loss)]
        let mean_3d = sum / seconds as f64;
        out.push(IgpuUse {
            gpu: index,
            from: Timestamp::from_micros(first),
            to: Timestamp::from_micros(last),
            active_seconds: seconds,
            mean_3d,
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

/// D12 and D14 together.
pub fn cpu_telemetry(
    view: &StoreView,
    entries: &[SeriesEntry],
    inventory: Option<&Snapshot>,
    now: Timestamp,
) -> Result<CpuTelemetry, String> {
    Ok(CpuTelemetry {
        igpu_use: igpu_use(view, entries, inventory, now)?,
        power_limits: power_limits(view, entries, now)?,
    })
}

#[cfg(test)]
#[path = "advice_cpu_tests.rs"]
mod tests;
