//! Compare statistics (advisor.md §7, ui.md §3.5; M7b): two sides (two windows, or before and after a change
//! event), each a list of units (workload sessions or `perfy run` runs) with per-unit values, give per metric
//! the mean of each side with a 95 % confidence interval and the difference of the means with its interval,
//! the limiter shares of each side, and "not comparable" warnings.
//!
//! - Intervals come from a bootstrap over units, not seconds, because seconds are autocorrelated: units are
//!   resampled with replacement [`RESAMPLES`] times, and the 2.5th and 97.5th percentiles of the resampled
//!   means (or differences of means) bound the interval. The generator is seeded from the metric, so the same
//!   inputs always give the same numbers. With fewer than [`MIN_UNITS`] units on a side there is no interval.
//! - "Not comparable" when the sides differ in coverage (mean unit coverage more than [`COVERAGE_GAP`] apart),
//!   classifier version, workload mix (a workload's share of the labelled time, or of the compared units, more
//!   than [`MIX_GAP`] apart: the statistics weigh units, N4-COL-02), or
//!   coolant temperature (means more than [`COOLANT_GAP_C`] apart). A check whose input is missing is listed
//!   as not checked.
//!
//! Pure and deterministic; the collector builds the sides from the store.

use crate::shares::{Digits, listed};
use crate::workload::Workload;
use perfy_model::time::Timestamp;
use std::fmt::Write as _;

/// Bootstrap resamples [P].
pub const RESAMPLES: usize = 2000;
/// Units a side needs for an interval.
pub const MIN_UNITS: usize = 2;
/// Mean coverage difference that makes the sides not comparable [P].
pub const COVERAGE_GAP: f64 = 0.10;
/// Workload share difference that makes the sides not comparable [P].
pub const MIX_GAP: f64 = 0.20;
/// Coolant temperature difference that makes the sides not comparable, °C [P].
pub const COOLANT_GAP_C: f64 = 2.0;

/// A per-unit value that Compare reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Metric {
    /// GAME: the session's median frame rate (fps).
    FpsP50,
    /// GAME: the session's 1st-percentile frame rate (fps).
    FpsP1,
    /// `perfy run`: wall time (s).
    WallTime,
    /// `perfy run`: CPU time of the process tree (s).
    CpuTime,
    /// Mean Tctl over the unit (°C).
    CpuTemp,
    /// Mean GPU temperature over the unit (°C).
    GpuTemp,
    /// Mean package power over the unit (W).
    CpuPower,
    /// Unit length (s).
    Duration,
}

impl Metric {
    pub const ALL: [Metric; 8] = [
        Metric::FpsP50,
        Metric::FpsP1,
        Metric::WallTime,
        Metric::CpuTime,
        Metric::CpuTemp,
        Metric::GpuTemp,
        Metric::CpuPower,
        Metric::Duration,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Metric::FpsP50 => "frame rate p50",
            Metric::FpsP1 => "frame rate p1",
            Metric::WallTime => "wall time",
            Metric::CpuTime => "CPU time (process tree)",
            Metric::CpuTemp => "CPU temperature (Tctl)",
            Metric::GpuTemp => "GPU temperature",
            Metric::CpuPower => "CPU package power",
            Metric::Duration => "unit length",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Metric::FpsP50 | Metric::FpsP1 => "fps",
            Metric::WallTime | Metric::CpuTime | Metric::Duration => "s",
            Metric::CpuTemp | Metric::GpuTemp => "°C",
            Metric::CpuPower => "W",
        }
    }

    /// Whether a higher value is better (frame rates), lower (times), or neither (temperatures, power).
    pub fn better(self) -> Option<bool> {
        match self {
            Metric::FpsP50 | Metric::FpsP1 => Some(true),
            Metric::WallTime | Metric::CpuTime => Some(false),
            _ => None,
        }
    }
}

/// One unit of a side: a workload session or a `perfy run` run.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub start: Timestamp,
    pub end: Timestamp,
    pub workload: Option<Workload>,
    /// The `perfy run` label, for a run.
    pub label: Option<String>,
    pub values: Vec<(Metric, f64)>,
    /// Seconds per dominant resource (identifier-free names).
    pub limiters: Vec<(String, u64)>,
    /// Labelled seconds of the unit.
    pub seconds: u64,
    /// Share of the unit's seconds with stored labels (0-1).
    pub coverage: Option<f64>,
    pub versions: Vec<u32>,
}

impl Unit {
    pub fn value(&self, m: Metric) -> Option<f64> {
        self.values
            .iter()
            .find(|(k, v)| *k == m && v.is_finite())
            .map(|(_, v)| *v)
    }
}

/// One side of a comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct Side {
    pub name: String,
    pub from: Timestamp,
    pub to: Timestamp,
    pub units: Vec<Unit>,
    /// ACTIVE labelled seconds per workload of the compared units (the workload mix by time; LE-05). The mix by
    /// units comes from [`Unit::workload`] (N4-COL-02).
    pub mix: Vec<(Workload, u64)>,
    /// Mean coolant temperature over the window, °C (`None`: not measured).
    pub coolant_c: Option<f64>,
}

/// The mean of one side and its interval.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    pub n: usize,
    pub mean: f64,
    /// 95 % bootstrap interval; `None` with fewer than [`MIN_UNITS`] units.
    pub ci: Option<(f64, f64)>,
}

/// One metric across the two sides.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricComparison {
    pub metric: Metric,
    pub a: Option<Estimate>,
    pub b: Option<Estimate>,
    /// B − A with its 95 % bootstrap interval (both sides need [`MIN_UNITS`] units).
    pub diff: Option<(f64, Option<(f64, f64)>)>,
}

/// The result.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub a: SideSummary,
    pub b: SideSummary,
    pub filter: String,
    pub metrics: Vec<MetricComparison>,
    /// Limiter name with its share of the units' labelled seconds on A and on B.
    pub limiters: Vec<(String, f64, f64)>,
    pub warnings: Vec<String>,
    pub not_checked: Vec<String>,
}

impl Comparison {
    pub fn comparable(&self) -> bool {
        self.warnings.is_empty()
    }
}

/// What the result keeps of a side.
#[derive(Debug, Clone, PartialEq)]
pub struct SideSummary {
    pub name: String,
    pub from: Timestamp,
    pub to: Timestamp,
    pub units: usize,
    pub seconds: u64,
}

/// xorshift64*: a small deterministic generator for the bootstrap.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        // n is at most a few thousand units: the modulo bias is negligible for an interval estimate.
        (self.next() % (n.max(1) as u64)) as usize
    }
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

fn resampled_means(v: &[f64], rng: &mut Rng) -> Vec<f64> {
    (0..RESAMPLES)
        .map(|_| {
            let s: f64 = (0..v.len()).filter_map(|_| v.get(rng.below(v.len()))).sum();
            s / v.len() as f64
        })
        .collect()
}

/// The 2.5th and 97.5th percentiles (nearest rank).
fn interval(mut v: Vec<f64>) -> Option<(f64, f64)> {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let at = |q: f64| {
        let rank = ((q * v.len() as f64).ceil() as usize).clamp(1, v.len());
        v.get(rank.saturating_sub(1)).copied()
    };
    Some((at(0.025)?, at(0.975)?))
}

fn estimate(v: &[f64], rng: &mut Rng) -> Option<Estimate> {
    if v.is_empty() {
        return None;
    }
    Some(Estimate {
        n: v.len(),
        mean: mean(v),
        ci: (v.len() >= MIN_UNITS)
            .then(|| interval(resampled_means(v, rng)))
            .flatten(),
    })
}

fn summary(s: &Side) -> SideSummary {
    SideSummary {
        name: s.name.clone(),
        from: s.from,
        to: s.to,
        units: s.units.len(),
        seconds: s.units.iter().map(|u| u.seconds).sum(),
    }
}

fn shares(units: &[Unit]) -> Vec<(String, f64)> {
    let total: u64 = units.iter().map(|u| u.seconds).sum();
    let mut by: std::collections::BTreeMap<&str, u64> = std::collections::BTreeMap::new();
    for u in units {
        for (name, n) in &u.limiters {
            *by.entry(name.as_str()).or_default() += n;
        }
    }
    by.into_iter()
        .map(|(k, n)| {
            (
                k.to_owned(),
                if total == 0 {
                    0.0
                } else {
                    n as f64 / total as f64
                },
            )
        })
        .collect()
}

/// The share of the compared units per workload, over the units that have one (sessions; a `perfy run` unit has
/// none): the means and intervals weigh units, one value per unit (N4-COL-02, BC-2682).
fn unit_shares(s: &Side) -> Vec<(Workload, f64)> {
    let mut counts: Vec<(Workload, u64)> = Vec::new();
    for w in s.units.iter().filter_map(|u| u.workload) {
        match counts.iter_mut().find(|(k, _)| *k == w) {
            Some((_, n)) => *n = n.saturating_add(1),
            None => counts.push((w, 1)),
        }
    }
    workload_shares(&counts)
}

fn mix_shares(s: &Side) -> Vec<(Workload, f64)> {
    workload_shares(&s.mix)
}

/// One warning for the workloads whose share differs (`differs`: workload, share on A, share on B, in the window's
/// workload order), each by its display name, the sides named once: "Workload mix differs: Gaming 82 % of the
/// labelled time on A against 0 % on B, Compiling 8.3 % against 69 %." (LV-07, BC-2882). `None` when none differs.
/// Item 387 (BC-3119): the shares in the form of the advice's item texts (`words::pct`: one decimal below 10 %).
fn mix_warning(differs: &[(Workload, f64, f64)], of: &str, a: &Side, b: &Side) -> Option<String> {
    use crate::advice::words::pct;
    let parts: Vec<String> = differs
        .iter()
        .enumerate()
        .map(|(i, (w, x, y))| {
            let name = crate::advice::words::workload_name(*w);
            if i == 0 {
                format!(
                    "{name} {} {of} on {} against {} on {}",
                    pct(*x),
                    a.name,
                    pct(*y),
                    b.name
                )
            } else {
                format!("{name} {} against {}", pct(*x), pct(*y))
            }
        })
        .collect();
    (!parts.is_empty()).then(|| format!("Workload mix differs: {}.", parts.join(", ")))
}

/// Each workload's share of `counts`.
fn workload_shares(counts: &[(Workload, u64)]) -> Vec<(Workload, f64)> {
    let total: u64 = counts.iter().map(|(_, n)| n).sum();
    counts
        .iter()
        .map(|(w, n)| {
            (
                *w,
                if total == 0 {
                    0.0
                } else {
                    *n as f64 / total as f64
                },
            )
        })
        .collect()
}

/// Compares `a` with `b`; `filter` describes how the units were chosen (shown with the result).
pub fn compare(a: &Side, b: &Side, filter: &str) -> Comparison {
    let mut metrics = Vec::new();
    for (i, m) in Metric::ALL.into_iter().enumerate() {
        let va: Vec<f64> = a.units.iter().filter_map(|u| u.value(m)).collect();
        let vb: Vec<f64> = b.units.iter().filter_map(|u| u.value(m)).collect();
        if va.is_empty() && vb.is_empty() {
            continue;
        }
        let mut rng =
            Rng::new(0x5EED_0000_0000_0000 ^ (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let ea = estimate(&va, &mut rng);
        let eb = estimate(&vb, &mut rng);
        let diff = match (ea, eb) {
            (Some(x), Some(y)) => {
                let ci = (va.len() >= MIN_UNITS && vb.len() >= MIN_UNITS)
                    .then(|| {
                        let ra = resampled_means(&va, &mut rng);
                        let rb = resampled_means(&vb, &mut rng);
                        interval(rb.iter().zip(&ra).map(|(y, x)| y - x).collect())
                    })
                    .flatten();
                Some((y.mean - x.mean, ci))
            }
            _ => None,
        };
        metrics.push(MetricComparison {
            metric: m,
            a: ea,
            b: eb,
            diff,
        });
    }
    let (la, lb) = (shares(&a.units), shares(&b.units));
    let mut names: Vec<String> = la.iter().chain(&lb).map(|(n, _)| n.clone()).collect();
    names.sort();
    names.dedup();
    let get =
        |v: &[(String, f64)], n: &str| v.iter().find(|(k, _)| k == n).map_or(0.0, |(_, s)| *s);
    let mut limiters: Vec<(String, f64, f64)> = names
        .into_iter()
        .map(|n| {
            let (x, y) = (get(&la, &n), get(&lb, &n));
            (n, x, y)
        })
        .collect();
    limiters.sort_by(|x, y| (y.1 + y.2).total_cmp(&(x.1 + x.2)).then(x.0.cmp(&y.0)));

    let mut warnings = Vec::new();
    let mut not_checked = Vec::new();
    if a.units.is_empty() || b.units.is_empty() {
        warnings.push(format!(
            "No unit on {}: nothing to compare.",
            if a.units.is_empty() { &a.name } else { &b.name }
        ));
    }
    let coverage = |s: &Side| {
        let v: Vec<f64> = s.units.iter().filter_map(|u| u.coverage).collect();
        (!v.is_empty()).then(|| mean(&v))
    };
    match (coverage(a), coverage(b)) {
        // Item 387 (BC-3119): the shares as the advice writes them.
        (Some(x), Some(y)) if (x - y).abs() > COVERAGE_GAP => warnings.push(format!(
            "Coverage differs: {} of the unit seconds labelled on {} against {} on {} (more than {:.0} points).",
            crate::advice::words::pct(x),
            a.name,
            crate::advice::words::pct(y),
            b.name,
            COVERAGE_GAP * 100.0
        )),
        (Some(_), Some(_)) => {}
        _ => not_checked.push("coverage (no labelled unit on a side)".to_owned()),
    }
    let versions = |s: &Side| {
        let mut v: Vec<u32> = s
            .units
            .iter()
            .flat_map(|u| u.versions.iter().copied())
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    let (va, vb) = (versions(a), versions(b));
    if !va.is_empty() && !vb.is_empty() && va != vb {
        warnings.push(format!(
            "Classifier versions differ: {:?} on {} against {:?} on {}.",
            va, a.name, vb, b.name
        ));
    }
    let (ma, mb) = (mix_shares(a), mix_shares(b));
    // The workloads whose share of the labelled time differs: worded once, by time, in one warning that names them
    // as the window does (LV-07, BC-2882).
    let mut differs: Vec<(Workload, f64, f64)> = Vec::new();
    if ma.is_empty() || mb.is_empty() {
        not_checked.push("workload mix (no labelled time on a side)".to_owned());
    } else {
        for w in Workload::all() {
            let x = ma.iter().find(|(k, _)| k == w).map_or(0.0, |(_, s)| *s);
            let y = mb.iter().find(|(k, _)| k == w).map_or(0.0, |(_, s)| *s);
            if (x - y).abs() > MIX_GAP {
                differs.push((*w, x, y));
            }
        }
    }
    warnings.extend(mix_warning(&differs, "of the labelled time", a, b));
    // N4-COL-02 (BC-2682): the means and intervals weigh units, so each workload's share of the compared units is
    // checked as well: two long games against many short ones can match the labelled time of the builds and still
    // differ in the units averaged. Units without a workload (`perfy run`) are checked by their time only.
    let (ua, ub) = (unit_shares(a), unit_shares(b));
    let mut unit_differs: Vec<(Workload, f64, f64)> = Vec::new();
    if !ua.is_empty() && !ub.is_empty() {
        for w in Workload::all() {
            if differs.iter().any(|(d, _, _)| d == w) {
                continue;
            }
            let x = ua.iter().find(|(k, _)| k == w).map_or(0.0, |(_, s)| *s);
            let y = ub.iter().find(|(k, _)| k == w).map_or(0.0, |(_, s)| *s);
            if (x - y).abs() > MIX_GAP {
                unit_differs.push((*w, x, y));
            }
        }
    }
    warnings.extend(mix_warning(&unit_differs, "of the compared units", a, b));
    match (a.coolant_c, b.coolant_c) {
        (Some(x), Some(y)) if (x - y).abs() > COOLANT_GAP_C => warnings.push(format!(
            "Coolant temperature differs: {x:.1} °C on {} against {y:.1} °C on {}.",
            a.name, b.name
        )),
        (Some(_), Some(_)) => {}
        _ => not_checked.push("coolant temperature (not measured)".to_owned()),
    }
    Comparison {
        a: summary(a),
        b: summary(b),
        filter: filter.to_owned(),
        metrics,
        limiters,
        warnings,
        not_checked,
    }
}

fn utc(t: Timestamp) -> String {
    crate::advice::date::utc_text(t)
}

fn est(e: Option<Estimate>, unit: &str) -> String {
    match e {
        None => "-".to_owned(),
        Some(e) => match e.ci {
            Some((lo, hi)) => format!("{:.1} {unit} [{lo:.1}, {hi:.1}] (n = {})", e.mean, e.n),
            None => format!("{:.1} {unit} (n = {}, no interval)", e.mean, e.n),
        },
    }
}

impl Comparison {
    /// Plain text for the terminal and goldens (strings from the data are sanitised).
    pub fn render(&self) -> String {
        let s = |t: &str| perfy_model::sanitize::text(t, 256);
        let mut out = String::new();
        let side = |x: &SideSummary| {
            format!(
                "{}: {} to {}, {} units, {} labelled seconds",
                s(&x.name),
                utc(x.from),
                utc(x.to),
                x.units,
                x.seconds
            )
        };
        let _ = writeln!(out, "Compare ({})", s(&self.filter));
        let _ = writeln!(out, "  {}", side(&self.a));
        let _ = writeln!(out, "  {}", side(&self.b));
        if self.comparable() {
            out.push_str("Comparable: no difference in coverage, classifier version, workload mix or coolant found.\n");
        } else {
            out.push_str("Not comparable:\n");
            for w in &self.warnings {
                let _ = writeln!(out, "  - {}", s(w));
            }
        }
        for n in &self.not_checked {
            let _ = writeln!(out, "  not checked: {}", s(n));
        }
        out.push_str("Means with 95 % bootstrap intervals over units (not seconds):\n");
        if self.metrics.is_empty() {
            out.push_str("  no metric on either side\n");
        }
        for m in &self.metrics {
            let unit = m.metric.unit();
            let _ = write!(
                out,
                "  {}: {} {} | {} {}",
                m.metric.name(),
                s(&self.a.name),
                est(m.a, unit),
                s(&self.b.name),
                est(m.b, unit)
            );
            match m.diff {
                Some((d, Some((lo, hi)))) => {
                    let _ = write!(out, " | difference {d:+.1} {unit} [{lo:+.1}, {hi:+.1}]");
                }
                Some((d, None)) => {
                    let _ = write!(out, " | difference {d:+.1} {unit} (no interval)");
                }
                None => {}
            }
            out.push('\n');
        }
        if !self.limiters.is_empty() {
            out.push_str("Limiter shares of the units' labelled seconds:\n");
            let side = |of: fn(&(String, f64, f64)) -> f64| {
                let parts: Vec<f64> = self.limiters.iter().map(of).collect();
                listed(&parts, 1.0, Digits::Tenth)
            };
            let (on_a, on_b) = (side(|l| l.1), side(|l| l.2));
            for ((n, _, _), (x, y)) in self.limiters.iter().zip(on_a.iter().zip(&on_b)) {
                let _ = writeln!(
                    out,
                    "  {}: {} {x} | {} {y}",
                    s(n),
                    s(&self.a.name),
                    s(&self.b.name),
                );
            }
        }
        out.push_str(
            "Frame-time distribution: not computed (the frame rates above are medians and 1st percentiles).\n",
        );
        out
    }
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;
