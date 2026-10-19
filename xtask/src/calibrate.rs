//! `cargo xtask calibrate` (M10.5, docs/design/analytics.md §14, docs/dev/testing.md §12): reads the result files of
//! the scenario runs (`scripts/dev/scenarios.ps1`: one JSON and one `perfy export` CSV per run) and
//!
//! - for run A, writes a proposal for the [P] thresholds: per threshold, the signal it is compared with, measured
//!   per second from the exported series in the scenarios that must reach it (positives, with the share the plan
//!   requires) and in those that must stay below it (negatives, with the share they may reach), the interval of
//!   values that satisfies all of them, and a decision: keep the current value, move it into the interval (a
//!   suggestion, with the shifted ramp), a conflict between scenarios, or no evidence. The proposal is a file for
//!   review: this tool never changes a default; a change is a reviewed commit followed by run B;
//! - with `--accept`, checks run B against run A: B meets every expectation of its result file, and every label
//!   share (state, dominant resource, tag) present in 5 % of the seconds of either run is within 10 points.
//!
//! Signals come from the stored series as `perfy export` writes them, by the classifier's definitions (§5): `u`
//! (`cpu.busy` of the package), `u_core` (per core the busier logical processor, then the mean), `g` (the dGPU's
//! busier of 3D and Compute; the dGPU is the GPU with the most dedicated memory in use), `rb` (frame GPU busy over
//! frame time), `c` (commit over its limit), `h` (hard page-ins), `s` and `v` (non-local growth and dedicated use
//! over `--vram-gib`, default 16), the PPT and RAPL ratios, Tctl and the frame quantisation. Process rows are not
//! exported, so signals that need them (CPU_1T's thread, MEM_BW) give no evidence here.

use crate::json::{self, Value};
use crate::perfycsv::{self, Row, quantile, utc_text};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
usage: cargo xtask calibrate [--runs <dir>] [--run A] [--vram-gib <n>] [--out <proposal.md>]
       cargo xtask calibrate --accept [--runs <dir>] [--out <acceptance.md>]
  --runs     the folder of the scenario results (default target\\scenarios)
  --run      the run to calibrate from (default A)
  --accept   check the latest run B of each scenario against its latest run A";

/// A label expectation of a scenario (the `expected` entries of a result file).
#[derive(Debug, Clone, PartialEq)]
pub struct Expect {
    pub kind: String,
    pub labels: Vec<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub active: bool,
    pub source: String,
}

/// One scenario run (a result file of `scenarios.ps1`).
#[derive(Debug, Clone, PartialEq)]
pub struct RunFile {
    pub path: PathBuf,
    pub scenario: String,
    pub run: String,
    pub label: String,
    pub from: i64,
    pub to: i64,
    pub csv: Option<PathBuf>,
    pub expected: Vec<Expect>,
}

/// Reads a result file; `None` for a `-WhatIf` plan or a run without a window.
pub fn read_run(path: &Path, text: &str) -> Result<Option<RunFile>, String> {
    let v = json::parse(text).map_err(|e| format!("{}: {e}", path.display()))?;
    if v.get("script").and_then(Value::str) != Some("scenarios.ps1") {
        return Err(format!("{}: not a scenarios.ps1 result", path.display()));
    }
    if v.get("whatIf").and_then(Value::bool) == Some(true) {
        return Ok(None);
    }
    let time = |key: &str| {
        v.get(key)
            .and_then(Value::str)
            .and_then(perfycsv::parse_utc)
    };
    let (Some(from), Some(to)) = (time("startUtc"), time("endUtc")) else {
        return Ok(None);
    };
    let text_of = |key: &str| {
        v.get(key)
            .and_then(Value::str)
            .unwrap_or_default()
            .to_owned()
    };
    let mut expected = Vec::new();
    for e in v.get("expected").map(Value::items).unwrap_or_default() {
        expected.push(Expect {
            kind: e
                .get("kind")
                .and_then(Value::str)
                .unwrap_or_default()
                .to_owned(),
            labels: e
                .get("labels")
                .map(Value::items)
                .unwrap_or_default()
                .iter()
                .filter_map(|l| l.str().map(str::to_owned))
                .collect(),
            min: e.get("min").and_then(Value::num),
            max: e.get("max").and_then(Value::num),
            active: e.get("of").and_then(Value::str) == Some("active"),
            source: e
                .get("source")
                .and_then(Value::str)
                .unwrap_or_default()
                .to_owned(),
        });
    }
    // The CSV next to the result file, by name, so that the folder can be moved.
    let csv = v.get("csv").and_then(Value::str).and_then(|p| {
        let name = Path::new(p).file_name()?;
        let local = path.with_file_name(name);
        Some(if local.is_file() {
            local
        } else {
            PathBuf::from(p)
        })
    });
    Ok(Some(RunFile {
        path: path.to_path_buf(),
        scenario: text_of("scenario"),
        run: text_of("run"),
        label: text_of("label"),
        from,
        to,
        csv,
        expected,
    }))
}

/// The classifier's record of one second, from the `label.*` rows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Second {
    pub state: Option<String>,
    /// Resource kinds whose role is dominant (`CPU_ALL`, `GPU`, ...).
    pub dominant: BTreeSet<String>,
    pub tags: BTreeSet<String>,
}

impl Second {
    fn active(&self) -> bool {
        self.state.as_deref().is_some_and(|s| s != "IDLE")
    }
}

/// The stored labels of `[from, to)`, by second.
pub fn seconds(rows: &[Row], from: i64, to: i64) -> BTreeMap<i64, Second> {
    let mut out: BTreeMap<i64, Second> = BTreeMap::new();
    for r in rows
        .iter()
        .filter(|r| (from..to).contains(&r.t) && r.metric.starts_with("label."))
    {
        let s = out.entry(r.t).or_default();
        if r.metric == "label.state" && !r.text.is_empty() {
            s.state = Some(r.text.clone());
        } else if let Some(kind) = r.metric.strip_prefix("label.role.") {
            if r.text == "dominant" {
                s.dominant.insert(kind.to_uppercase());
            }
        } else if r.metric == "label.tags" {
            s.tags.extend(
                r.text
                    .split('+')
                    .filter(|t| !t.is_empty() && *t != "?")
                    .map(str::to_owned),
            );
        }
    }
    out.retain(|_, s| s.state.is_some());
    out
}

/// The share of the seconds (all, or the active ones) that carry one of the labels of `e`, and the count.
pub fn share(secs: &BTreeMap<i64, Second>, e: &Expect) -> (f64, usize) {
    let pool: Vec<&Second> = secs.values().filter(|s| !e.active || s.active()).collect();
    if pool.is_empty() {
        return (0.0, 0);
    }
    let hits = pool
        .iter()
        .filter(|s| match e.kind.as_str() {
            "state" => s.state.as_ref().is_some_and(|x| e.labels.contains(x)),
            "dominant" => e.labels.iter().any(|l| s.dominant.contains(l)),
            "tag" => e.labels.iter().any(|l| s.tags.contains(l)),
            _ => false,
        })
        .count();
    (hits as f64 / pool.len() as f64, pool.len())
}

/// Whether a share meets an expectation.
pub fn meets(e: &Expect, share: f64) -> bool {
    e.min.is_none_or(|m| share + 1e-9 >= m) && e.max.is_none_or(|m| share <= m + 1e-9)
}

/// Shares of every state, dominant resource (`none` when nothing dominates) and tag over all seconds.
pub fn label_shares(secs: &BTreeMap<i64, Second>) -> BTreeMap<String, f64> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for s in secs.values() {
        if let Some(st) = &s.state {
            *counts.entry(format!("state {st}")).or_default() += 1;
        }
        if s.dominant.is_empty() {
            *counts.entry("dominant none".to_owned()).or_default() += 1;
        }
        for d in &s.dominant {
            *counts.entry(format!("dominant {d}")).or_default() += 1;
        }
        for t in &s.tags {
            *counts.entry(format!("tag {t}")).or_default() += 1;
        }
    }
    let n = secs.len().max(1) as f64;
    counts.into_iter().map(|(k, c)| (k, c as f64 / n)).collect()
}

/// Values of `metric` on `entity` (any source when `source` is `None`) by second within `[from, to)`.
fn series(
    rows: &[Row],
    metric: &str,
    entity: &str,
    source: Option<&str>,
    from: i64,
    to: i64,
) -> BTreeMap<i64, f64> {
    rows.iter()
        .filter(|r| r.metric == metric && r.entity == entity && (from..to).contains(&r.t))
        .filter(|r| source.is_none_or(|s| r.source == s))
        .map(|r| (r.t, r.value))
        .collect()
}

/// The source of `metric` on `entity` preferred in this order, else any.
fn preferred<'a>(
    rows: &'a [Row],
    metric: &str,
    entity: &str,
    order: &[&'a str],
) -> Option<&'a str> {
    order.iter().copied().find(|s| {
        rows.iter()
            .any(|r| r.metric == metric && r.entity == entity && r.source == *s)
    })
}

fn ratio(a: &BTreeMap<i64, f64>, b: &BTreeMap<i64, f64>) -> BTreeMap<i64, f64> {
    a.iter()
        .filter_map(|(t, x)| b.get(t).filter(|y| **y > 0.0).map(|y| (*t, x / y)))
        .collect()
}

/// The dGPU: the GPU entity with the most dedicated memory in use in the rows.
fn dgpu(rows: &[Row]) -> Option<String> {
    let mut best: Option<(f64, &str)> = None;
    for r in rows.iter().filter(|r| r.metric == "gpu.vram.dedicated") {
        if best.is_none_or(|(v, _)| r.value > v) {
            best = Some((r.value, &r.entity));
        }
    }
    best.map(|(_, e)| e.to_owned())
}

/// A per-second signal over `[from, to)`; see the module documentation.
pub fn signal(name: &str, rows: &[Row], from: i64, to: i64, vram_bytes: f64) -> BTreeMap<i64, f64> {
    let pkg = "cpu/pkg0";
    match name {
        "u" => series(rows, "cpu.busy", pkg, None, from, to),
        "u_core" => {
            // cpu/pkg0/ccdC/coreK/lpN: the core's busier logical processor, then the mean over cores.
            let mut by: BTreeMap<i64, BTreeMap<String, f64>> = BTreeMap::new();
            for r in rows
                .iter()
                .filter(|r| r.metric == "cpu.busy" && (from..to).contains(&r.t))
            {
                if let Some((core, _)) = r
                    .entity
                    .rsplit_once("/lp")
                    .filter(|(c, _)| c.contains("/core"))
                {
                    let slot = by
                        .entry(r.t)
                        .or_default()
                        .entry(core.to_owned())
                        .or_insert(0.0);
                    *slot = slot.max(r.value);
                }
            }
            by.into_iter()
                .map(|(t, cores)| (t, cores.values().sum::<f64>() / cores.len() as f64))
                .collect()
        }
        "g" => {
            let Some(gpu) = dgpu(rows) else {
                return BTreeMap::new();
            };
            // g as the classifier computes it (#83): the highest of the overall utilisation (itself the
            // highest of its sources that second) and the 3D and Compute engines.
            let a = series(rows, "gpu.util.3d", &gpu, None, from, to);
            let b = series(rows, "gpu.util.compute", &gpu, None, from, to);
            // `gpu.util` has several sources per second; as in the mapper, the highest counts.
            let mut c: BTreeMap<i64, f64> = BTreeMap::new();
            for r in rows
                .iter()
                .filter(|r| r.metric == "gpu.util" && r.entity == gpu && (from..to).contains(&r.t))
            {
                let e = c.entry(r.t).or_insert(r.value);
                *e = e.max(r.value);
            }
            let mut out = a.clone();
            for (t, v) in b.into_iter().chain(c) {
                let e = out.entry(t).or_insert(v);
                *e = e.max(v);
            }
            out
        }
        "rb" => ratio(
            &series(rows, "frame.gpu.busy", "sys", None, from, to),
            &series(rows, "frame.time.p50", "sys", None, from, to),
        ),
        "c" => ratio(
            &series(rows, "mem.commit", "mem", None, from, to),
            &series(rows, "mem.commit.limit", "mem", None, from, to),
        ),
        "h" => series(rows, "mem.pages_input", "mem", None, from, to),
        "v" | "s" => {
            let Some(gpu) = dgpu(rows) else {
                return BTreeMap::new();
            };
            if name == "v" {
                return series(rows, "gpu.vram.dedicated", &gpu, None, from, to)
                    .into_iter()
                    .map(|(t, b)| (t, b / vram_bytes))
                    .collect();
            }
            let shared = series(rows, "gpu.vram.shared", &gpu, None, from, to);
            let base = shared
                .range(from..from + 30)
                .map(|(_, v)| *v)
                .fold(f64::INFINITY, f64::min);
            if !base.is_finite() {
                return BTreeMap::new();
            }
            shared
                .into_iter()
                .map(|(t, b)| (t, (b - base) / vram_bytes))
                .collect()
        }
        "ppt_ratio" => {
            let src = preferred(rows, "cpu.ppt", pkg, &["rmsdk"]);
            ratio(
                &series(rows, "cpu.ppt", pkg, src, from, to),
                &series(rows, "cpu.ppt.limit", pkg, src, from, to),
            )
        }
        "rapl_ratio" => {
            let limit = series(rows, "cpu.ppt.limit", pkg, None, from, to);
            series(rows, "cpu.power.package", pkg, None, from, to)
                .into_iter()
                .map(|(t, w)| {
                    (
                        t,
                        w / limit.get(&t).copied().filter(|l| *l > 0.0).unwrap_or(200.0),
                    )
                })
                .collect()
        }
        "tctl_margin" => {
            let src = preferred(rows, "cpu.tctl", pkg, &["rmsdk", "pawnio"]);
            let limit = series(rows, "cpu.htc.limit", pkg, None, from, to);
            series(rows, "cpu.tctl", pkg, src, from, to)
                .into_iter()
                .map(|(t, c)| (t, limit.get(&t).copied().unwrap_or(95.0) - c))
                .collect()
        }
        "frame_quant" => {
            let f = series(rows, "frame.time.p50", "sys", None, from, to);
            let values: Vec<f64> = f.values().copied().collect();
            let Some(period) = quantile(&values, 0.5).filter(|p| *p > 0.0) else {
                return BTreeMap::new();
            };
            f.into_iter()
                .map(|(t, x)| {
                    let k = (x / period).round().max(1.0);
                    (t, (x / period - k).abs() / k)
                })
                .collect()
        }
        "smr_ratio" => {
            // Write rate of the busiest-writing disk over B0, the P90 of its first 60 s.
            let mut by: BTreeMap<&str, Vec<(i64, f64)>> = BTreeMap::new();
            for r in rows
                .iter()
                .filter(|r| r.metric == "disk.write.bytes" && (from..to).contains(&r.t))
            {
                by.entry(&r.entity).or_default().push((r.t, r.value));
            }
            let Some((_, w)) = by.into_iter().max_by(|a, b| {
                a.1.iter()
                    .map(|x| x.1)
                    .sum::<f64>()
                    .total_cmp(&b.1.iter().map(|x| x.1).sum())
            }) else {
                return BTreeMap::new();
            };
            let first: Vec<f64> = w
                .iter()
                .filter(|(t, _)| *t < from + 60)
                .map(|x| x.1)
                .collect();
            let Some(b0) = quantile(&first, 0.9).filter(|b| *b > 0.0) else {
                return BTreeMap::new();
            };
            w.into_iter()
                .filter(|(t, _)| *t >= from + 60)
                .map(|(t, x)| (t, x / b0))
                .collect()
        }
        _ => BTreeMap::new(),
    }
}

/// How a scenario constrains a threshold: the share of its seconds (all, or the active ones) on the positive side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Constraint {
    pub scenario: &'static str,
    pub share: f64,
    pub active: bool,
}

const fn c(scenario: &'static str, share: f64, active: bool) -> Constraint {
    Constraint {
        scenario,
        share,
        active,
    }
}

/// A [P] threshold and its evidence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Param {
    pub id: &'static str,
    pub name: &'static str,
    /// Source file and the exact text that holds the current value (checked by a test).
    pub file: &'static str,
    pub snippet: &'static str,
    /// The value placed: the threshold, or the onset of a ramp (where S reaches 0.6).
    pub current: f64,
    pub ramp: Option<(f64, f64)>,
    pub signal: &'static str,
    /// The positive side is below the threshold (idle gate, quantisation), not at or above it.
    pub below: bool,
    /// Scenarios that must reach the positive side in at least `share` of their seconds.
    pub positives: &'static [Constraint],
    /// Scenarios that may reach it in at most `share` of their seconds.
    pub negatives: &'static [Constraint],
    pub note: &'static str,
}

/// The onset of `ramp(x, lo, hi)`: S = 0.6 (`ONSET`, score.rs).
const fn onset(lo: f64, hi: f64) -> f64 {
    lo + 0.6 * (hi - lo)
}

/// The [P] thresholds that S1-S7 give evidence for (analytics.md §5, §6, §7, §8 a).
pub const PARAMS: [Param; 13] = [
    Param {
        id: "P1",
        name: "IDLE_BUSY (idle gate: u below it)",
        file: "crates/perfy-analyze/src/pipeline.rs",
        snippet: "pub const IDLE_BUSY: f64 = 0.10;",
        current: 0.10,
        ramp: None,
        signal: "u",
        below: true,
        positives: &[c("S1", 0.90, false)],
        negatives: &[c("S2", 0.05, false), c("S7", 0.05, false)],
        note: "S1 IDLE >= 90 %; the build and the stress must not read as idle",
    },
    Param {
        id: "P2",
        name: "IDLE_GPU (idle gate: g below it)",
        file: "crates/perfy-analyze/src/pipeline.rs",
        snippet: "pub const IDLE_GPU: f64 = 0.15;",
        current: 0.15,
        ramp: None,
        signal: "g",
        below: true,
        positives: &[c("S1", 0.90, false)],
        negatives: &[c("S3a", 0.05, false), c("S4", 0.05, false)],
        note: "the GPU benchmark and the LLM must not read as idle",
    },
    Param {
        id: "P3",
        name: "CPU_ALL ramp(u_core, .90, .98) onset",
        file: "crates/perfy-analyze/src/score.rs",
        snippet: "u_core.map(|v| ramp(v, 0.90, 0.98))",
        current: onset(0.90, 0.98),
        ramp: Some((0.90, 0.98)),
        signal: "u_core",
        below: false,
        positives: &[c("S2", 0.60, true), c("S7", 0.70, true)],
        negatives: &[
            c("S1", 0.01, false),
            c("S4", 0.05, true),
            c("S6", 0.05, true),
        ],
        note: "u's ramp(.80, .97) is [PAL] and stays; u_core is the [P] term",
    },
    Param {
        id: "P4",
        name: "GPU ramp(rb, .80, .95) onset",
        file: "crates/perfy-analyze/src/score.rs",
        snippet: "rb.map(|rb| ramp(rb, 0.80, 0.95))",
        current: onset(0.80, 0.95),
        ramp: Some((0.80, 0.95)),
        signal: "rb",
        below: false,
        positives: &[c("S3a", 0.70, false)],
        negatives: &[c("S3b", 0.30, false)],
        note: "rb = frame GPU busy / frame time; with vsync on (S3b) the GPU has headroom",
    },
    Param {
        id: "P5",
        name: "COMMIT ramp(c, .90, .98) onset",
        file: "crates/perfy-analyze/src/score.rs",
        snippet: "c.map(|c| ramp(c, 0.90, 0.98))",
        current: onset(0.90, 0.98),
        ramp: Some((0.90, 0.98)),
        signal: "c",
        below: false,
        positives: &[],
        negatives: &[
            c("S1", 0.01, false),
            c("S2", 0.01, false),
            c("S3a", 0.01, false),
            c("S4", 0.01, false),
        ],
        note: "S5 needs COMMIT only if commit exceeds 90 %, so it is no positive",
    },
    Param {
        id: "P6",
        name: "VRAM ramp(s, SPILL_S .02, .10) onset",
        file: "crates/perfy-analyze/src/score.rs",
        snippet: "s.map(|s| gate * ramp(s, SPILL_S, 0.10))",
        current: onset(0.02, 0.10),
        ramp: Some((0.02, 0.10)),
        signal: "s",
        below: false,
        positives: &[c("S4", 0.50, false)],
        negatives: &[c("S4c", 0.0, false), c("S3a", 0.05, false)],
        note: "s is the adapter's shared (non-local) memory growth over --vram-gib; the classifier uses the top process's",
    },
    Param {
        id: "P7",
        name: "VRAM ramp(v, VRAM_FULL .90, .98) onset",
        file: "crates/perfy-analyze/src/score.rs",
        snippet: "pub const VRAM_FULL: f64 = 0.90;",
        current: onset(0.90, 0.98),
        ramp: Some((0.90, 0.98)),
        signal: "v",
        below: false,
        positives: &[],
        negatives: &[],
        note: "gated by spill: evidence only (S4 should fill VRAM)",
    },
    Param {
        id: "P8",
        name: "POWER_LIMIT_RATIO (ppt_limit: PPT / limit)",
        file: "crates/perfy-analyze/src/tags.rs",
        snippet: "pub const POWER_LIMIT_RATIO: f64 = 0.97;",
        current: 0.97,
        ramp: None,
        signal: "ppt_ratio",
        below: false,
        positives: &[c("S7", 0.50, true)],
        negatives: &[c("S3a", 0.05, false)],
        note: "the same constant serves probable_power_limit (P9)",
    },
    Param {
        id: "P9",
        name: "POWER_LIMIT_RATIO (probable_power_limit: RAPL / cap)",
        file: "crates/perfy-analyze/src/tags.rs",
        snippet: "pub const POWER_LIMIT_RATIO: f64 = 0.97;",
        current: 0.97,
        ramp: None,
        signal: "rapl_ratio",
        below: false,
        positives: &[c("S7", 0.50, true)],
        negatives: &[],
        note: "used without the SDK; cap = SDK PPT limit, else 200 W",
    },
    Param {
        id: "P10",
        name: "PAGING_PAGES_PER_S (paging tag; MEM's h ramp starts here)",
        file: "crates/perfy-analyze/src/score.rs",
        snippet: "pub const PAGING_PAGES_PER_S: f64 = 250.0;",
        current: 250.0,
        ramp: None,
        signal: "h",
        below: false,
        positives: &[],
        negatives: &[c("S1", 0.01, false), c("S2", 0.05, false)],
        note: "S5's paging is evidence only (the plan does not require the tag)",
    },
    Param {
        id: "P11",
        name: "QUANTISATION_TOLERANCE (CAPPED: distance of F to a multiple of T, relative, below it)",
        file: "crates/perfy-analyze/src/label.rs",
        snippet: "pub const QUANTISATION_TOLERANCE: f64 = 0.03;",
        current: 0.03,
        ramp: None,
        signal: "frame_quant",
        below: true,
        positives: &[c("S3b", 0.70, false)],
        negatives: &[],
        note: "T is the window's median frame time (the refresh period is not exported)",
    },
    Param {
        id: "P12",
        name: "SMR_DROP_RATIO (smr_cliff: W / B0 below it)",
        file: "crates/perfy-analyze/src/tags.rs",
        snippet: "pub const SMR_DROP_RATIO: f64 = 0.3;",
        current: 0.3,
        ramp: None,
        signal: "smr_ratio",
        below: true,
        positives: &[],
        negatives: &[],
        note: "evidence only: the tag is expected only if the cliff appears",
    },
    Param {
        id: "P13",
        name: "THERMAL_MARGIN_C (thermal_limit: limit - Tctl below it)",
        file: "crates/perfy-analyze/src/tags.rs",
        snippet: "pub const THERMAL_MARGIN_C: f64 = 2.0;",
        current: 2.0,
        ramp: None,
        signal: "tctl_margin",
        below: true,
        positives: &[],
        negatives: &[],
        note: "evidence only: S7 is a power-limit scenario",
    },
];

/// [P] values that S1-S7 cannot inform (recorded in the proposal so that they are not forgotten).
pub const NO_EVIDENCE: &str = "MEDIA_VIDEO_CODEC_BUSY (4K60 video session, PA-1), LOW_COVERAGE_CUTOFF, the NET ramp \
(no network scenario), the CPU_1T ramp and its weight (no single-thread scenario; process rows are not exported), \
MEM_BW rules (process rows), the encoder, stutter and x3d tags (VR and game sessions)";

/// The evidence of one scenario for one threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    pub scenario: String,
    pub positive: bool,
    pub share: f64,
    pub seconds: usize,
    pub q05: f64,
    pub q50: f64,
    pub q95: f64,
    /// The bound this scenario puts on the threshold: (value, is a lower bound).
    pub bound: (f64, bool),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Keep,
    Move(f64),
    Conflict,
    NoEvidence,
    EvidenceOnly,
}

/// The decision for a threshold from its evidence: the interval (lower, upper] that every bound allows.
pub fn decide(p: &Param, evidence: &[Evidence]) -> (Option<f64>, Option<f64>, Decision) {
    let constraints: Vec<&Evidence> = evidence.iter().filter(|e| e.seconds > 0).collect();
    if p.positives.is_empty() && p.negatives.is_empty() {
        return (
            None,
            None,
            if constraints.is_empty() {
                Decision::NoEvidence
            } else {
                Decision::EvidenceOnly
            },
        );
    }
    if constraints.is_empty() {
        return (None, None, Decision::NoEvidence);
    }
    let lower = constraints
        .iter()
        .filter(|e| e.bound.1)
        .map(|e| e.bound.0)
        .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))));
    let upper = constraints
        .iter()
        .filter(|e| !e.bound.1)
        .map(|e| e.bound.0)
        .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.min(x))));
    let fits = |x: f64| lower.is_none_or(|l| x > l) && upper.is_none_or(|u| x <= u);
    let decision = match (lower, upper) {
        (Some(l), Some(u)) if l >= u => Decision::Conflict,
        _ if fits(p.current) => Decision::Keep,
        (Some(l), Some(u)) => Decision::Move(round3((l + u) / 2.0)),
        (None, Some(u)) => Decision::Move(round3(u)),
        (Some(l), None) => Decision::Move(round3(l + l.abs().max(1e-3) * 0.05)),
        (None, None) => Decision::NoEvidence,
    };
    (lower, upper, decision)
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// The evidence of `p` in one scenario: the signal over the scenario's seconds (all, or the active ones) and the
/// bound its constraint puts on the threshold.
pub fn evidence(
    p: &Param,
    constraint: Option<(&Constraint, bool)>,
    scenario: &str,
    values: &[f64],
) -> Evidence {
    let q = |x: f64| quantile(values, x).unwrap_or(f64::NAN);
    let (share, positive) = constraint.map_or((0.5, true), |(c, positive)| (c.share, positive));
    // Above-threshold positives: a positive needs thr <= Q(1 - r) (upper bound); a negative needs thr > Q(1 - a)
    // (lower bound). Below-threshold positives mirror it: a positive needs thr > Q(r), a negative thr <= Q(a).
    let bound = match (p.below, positive) {
        (false, true) => (q(1.0 - share), false),
        (false, false) => (q(1.0 - share), true),
        (true, true) => (q(share), true),
        (true, false) => (q(share), false),
    };
    Evidence {
        scenario: scenario.to_owned(),
        positive,
        share,
        seconds: values.len(),
        q05: q(0.05),
        q50: q(0.5),
        q95: q(0.95),
        bound,
    }
}

/// A run with its CSV rows and labels.
struct Loaded {
    run: RunFile,
    rows: Vec<Row>,
    secs: BTreeMap<i64, Second>,
}

fn load(run: &RunFile) -> Result<Loaded, String> {
    let csv = run.csv.as_ref().ok_or_else(|| {
        format!(
            "{}: no CSV (repeat the export the result file names)",
            run.path.display()
        )
    })?;
    let rows = perfycsv::read(csv)?;
    let secs = seconds(&rows, run.from, run.to);
    Ok(Loaded {
        run: run.clone(),
        rows,
        secs,
    })
}

/// Every run of the folder, the latest per scenario and run letter.
fn latest_runs(dir: &Path) -> Result<BTreeMap<(String, String), RunFile>, String> {
    let mut out: BTreeMap<(String, String), RunFile> = BTreeMap::new();
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let Ok(Some(run)) = read_run(&path, &text) else {
            continue;
        };
        let key = (run.scenario.clone(), run.run.clone());
        if out.get(&key).is_none_or(|r| r.from < run.from) {
            out.insert(key, run);
        }
    }
    Ok(out)
}

fn pct(x: f64) -> String {
    if x.is_finite() {
        format!("{:.1} %", x * 100.0)
    } else {
        "-".to_owned()
    }
}

fn val(x: f64) -> String {
    if !x.is_finite() {
        "-".to_owned()
    } else if x.abs() >= 100.0 {
        format!("{x:.0}")
    } else {
        format!("{x:.3}")
    }
}

fn expectation_text(e: &Expect) -> String {
    let bound = match (e.min, e.max) {
        (Some(m), _) => format!(">= {}", pct(m)),
        (None, Some(m)) => format!("<= {}", pct(m)),
        _ => "-".to_owned(),
    };
    format!(
        "{} {} {bound} of {} seconds",
        e.kind,
        e.labels.join(" or "),
        if e.active { "active" } else { "all" }
    )
}

/// The run-A proposal (Markdown).
fn proposal(loaded: &BTreeMap<String, Loaded>, vram_bytes: f64, repo: &Path, run: &str) -> String {
    let mut out = format!(
        "# Calibration proposal from run {run}\n\nGenerated by `cargo xtask calibrate` (M10.5). A proposal for review: no default \
         changes by itself. A change is a reviewed commit to the file named, then run B (`cargo xtask calibrate --accept`).\n\n## Runs\n\n\
         | Scenario | Label | Window (UTC) | Seconds (active) | Expectation | Share | Met |\n|---|---|---|---|---|---|---|\n"
    );
    for (id, l) in loaded {
        let active = l.secs.values().filter(|s| s.active()).count();
        for (i, e) in l.run.expected.iter().enumerate() {
            let (s, _) = share(&l.secs, e);
            out.push_str(&format!(
                "| {} | {} | {} to {} | {} ({active}) | {} | {} | {} |\n",
                if i == 0 { id.as_str() } else { "" },
                if i == 0 { l.run.label.as_str() } else { "" },
                utc_text(l.run.from),
                utc_text(l.run.to),
                l.secs.len(),
                expectation_text(e),
                pct(s),
                if meets(e, s) { "yes" } else { "**no**" }
            ));
        }
    }
    out.push_str("\n## Thresholds\n\n| Id | Threshold | Current | Allowed interval | Decision | Suggested ramp |\n|---|---|---|---|---|---|\n");
    let mut details = String::from(
        "\n## Evidence\n\nPer scenario: the signal's 5, 50 and 95 % quantiles over the seconds used, the share the plan requires (positive) or allows (negative), and the bound it puts on the threshold.\n",
    );
    for p in &PARAMS {
        let source = std::fs::read_to_string(repo.join(p.file)).unwrap_or_default();
        let current_ok = source.contains(p.snippet);
        let mut ev = Vec::new();
        let scenarios: Vec<(&Constraint, bool)> = p
            .positives
            .iter()
            .map(|c| (c, true))
            .chain(p.negatives.iter().map(|c| (c, false)))
            .collect();
        for (cst, positive) in &scenarios {
            let Some(l) = loaded.get(cst.scenario) else {
                continue;
            };
            let values = values_of(p, l, vram_bytes, cst.active);
            ev.push(evidence(p, Some((cst, *positive)), cst.scenario, &values));
        }
        if scenarios.is_empty() {
            for (id, l) in loaded {
                let values = values_of(p, l, vram_bytes, false);
                if !values.is_empty() {
                    ev.push(evidence(p, None, id, &values));
                }
            }
        }
        let (lower, upper, decision) = decide(p, &ev);
        let interval = match (lower, upper) {
            (None, None) => "-".to_owned(),
            (l, u) => format!(
                "({}, {}]",
                l.map_or("-inf".to_owned(), val),
                u.map_or("+inf".to_owned(), val)
            ),
        };
        let (decision_text, ramp_text) = match decision {
            Decision::Keep => ("keep".to_owned(), "-".to_owned()),
            Decision::Move(x) => (
                format!("**suggest {}**", val(x)),
                p.ramp.map_or("-".to_owned(), |(lo, hi)| {
                    let d = x - p.current;
                    format!("ramp({}, {})", val(lo + d), val(hi + d))
                }),
            ),
            Decision::Conflict => ("**conflict** between scenarios".to_owned(), "-".to_owned()),
            Decision::NoEvidence => (
                "no evidence (scenario not run or signal not exported)".to_owned(),
                "-".to_owned(),
            ),
            Decision::EvidenceOnly => ("evidence only".to_owned(), "-".to_owned()),
        };
        out.push_str(&format!(
            "| {} | {} (`{}`){} | {} | {interval} | {decision_text} | {ramp_text} |\n",
            p.id,
            p.name,
            p.file,
            if current_ok {
                ""
            } else {
                " **current value not found in the file: the table is out of date**"
            },
            val(p.current),
        ));
        details.push_str(&format!(
            "\n### {} {}\n\nSignal `{}`; {}.\n\n",
            p.id, p.name, p.signal, p.note
        ));
        if ev.is_empty() {
            details.push_str("No run gives this signal.\n");
            continue;
        }
        details.push_str("| Scenario | Role | Seconds | q05 | q50 | q95 | Share | Bound |\n|---|---|---|---|---|---|---|---|\n");
        for e in &ev {
            let has_constraint = !(p.positives.is_empty() && p.negatives.is_empty());
            details.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                e.scenario,
                if !has_constraint {
                    "evidence"
                } else if e.positive {
                    "positive"
                } else {
                    "negative"
                },
                e.seconds,
                val(e.q05),
                val(e.q50),
                val(e.q95),
                if has_constraint {
                    pct(e.share)
                } else {
                    "-".to_owned()
                },
                if has_constraint {
                    format!("{} {}", if e.bound.1 { ">" } else { "<=" }, val(e.bound.0))
                } else {
                    "-".to_owned()
                }
            ));
        }
    }
    out.push_str(&details);
    out.push_str(&format!("\n## Not informed by S1-S7\n\n{NO_EVIDENCE}.\n"));
    out
}

fn values_of(p: &Param, l: &Loaded, vram_bytes: f64, active: bool) -> Vec<f64> {
    signal(p.signal, &l.rows, l.run.from, l.run.to, vram_bytes)
        .into_iter()
        .filter(|(t, _)| !active || l.secs.get(t).is_some_and(Second::active))
        .map(|(_, v)| v)
        .collect()
}

/// The run-B acceptance (Markdown) and whether every scenario with a run B passed.
fn acceptance(pairs: &[(String, Option<Loaded>, Loaded)]) -> (String, bool) {
    let mut ok = true;
    let mut out = String::from(
        "# Acceptance of run B\n\nGenerated by `cargo xtask calibrate --accept` (M10.5): run B meets its expectations, and every \
         label share present in 5 % of either run's seconds is within 10 points of run A.\n\n",
    );
    for (id, a, b) in pairs {
        out.push_str(&format!(
            "## {id}\n\n- Run B: {} ({} s)\n",
            b.run.label,
            b.secs.len()
        ));
        let mut pass = true;
        for e in &b.run.expected {
            let (s, _) = share(&b.secs, e);
            let m = meets(e, s);
            pass &= m;
            out.push_str(&format!(
                "- {}: {} {}\n",
                expectation_text(e),
                pct(s),
                if m { "met" } else { "**not met**" }
            ));
        }
        match a {
            None => {
                pass = false;
                out.push_str("- **no run A** to compare with\n");
            }
            Some(a) => {
                out.push_str(&format!("- Run A: {} ({} s)\n\n| Label | Run A | Run B | Difference |\n|---|---|---|---|\n", a.run.label, a.secs.len()));
                let (sa, sb) = (label_shares(&a.secs), label_shares(&b.secs));
                let keys: BTreeSet<&String> = sa.keys().chain(sb.keys()).collect();
                for k in keys {
                    let (x, y) = (
                        sa.get(k).copied().unwrap_or(0.0),
                        sb.get(k).copied().unwrap_or(0.0),
                    );
                    if x < 0.05 && y < 0.05 {
                        continue;
                    }
                    let within = (y - x).abs() <= 0.10 + 1e-9;
                    pass &= within;
                    out.push_str(&format!(
                        "| {k} | {} | {} | {:+.1} points{} |\n",
                        pct(x),
                        pct(y),
                        (y - x) * 100.0,
                        if within { "" } else { " **over 10**" }
                    ));
                }
            }
        }
        out.push_str(&format!(
            "\nResult: {}\n\n",
            if pass { "accepted" } else { "**not accepted**" }
        ));
        ok &= pass;
    }
    if pairs.is_empty() {
        out.push_str("No run B found.\n");
        ok = false;
    }
    (out, ok)
}

struct Options {
    runs: PathBuf,
    run: String,
    accept: bool,
    vram_gib: f64,
    out: Option<PathBuf>,
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        runs: crate::repo_root().join("target").join("scenarios"),
        run: "A".to_owned(),
        accept: false,
        vram_gib: 16.0,
        out: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or(format!("{what} needs a value"));
        match a.as_str() {
            "--runs" => o.runs = PathBuf::from(value("--runs")?),
            "--run" => {
                o.run = value("--run")?;
                if o.run != "A" && o.run != "B" {
                    return Err("--run: A or B".to_owned());
                }
            }
            "--accept" => o.accept = true,
            "--vram-gib" => {
                o.vram_gib = value("--vram-gib")?
                    .parse()
                    .ok()
                    .filter(|v: &f64| (1.0..=256.0).contains(v))
                    .ok_or("--vram-gib: 1 to 256")?;
            }
            "--out" => o.out = Some(PathBuf::from(value("--out")?)),
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    Ok(o)
}

fn write_new(path: &Path, text: &str) -> Result<(), String> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    std::io::Write::write_all(&mut f, text.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn now_stamp() -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    utc_text(t).replace([':', '-'], "")
}

/// Runs the command; the exit code (0 done or accepted, 1 not accepted, 2 usage or input error).
pub fn run(args: &[String]) -> u8 {
    let o = match parse_args(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("calibrate: {e}\n{USAGE}");
            return 2;
        }
    };
    match execute(&o) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            eprintln!("calibrate: {e}");
            2
        }
    }
}

fn execute(o: &Options) -> Result<bool, String> {
    let runs = latest_runs(&o.runs)?;
    if o.accept {
        let mut pairs = Vec::new();
        for ((id, letter), b) in &runs {
            if letter != "B" {
                continue;
            }
            let a = runs
                .get(&(id.clone(), "A".to_owned()))
                .map(load)
                .transpose()?;
            pairs.push((id.clone(), a, load(b)?));
        }
        let (text, ok) = acceptance(&pairs);
        let out = o
            .out
            .clone()
            .unwrap_or_else(|| o.runs.join(format!("acceptance-{}.md", now_stamp())));
        write_new(&out, &text)?;
        println!("{text}");
        eprintln!("calibrate: acceptance written to {}", out.display());
        return Ok(ok);
    }
    let mut loaded = BTreeMap::new();
    for ((id, letter), r) in &runs {
        if *letter == o.run {
            loaded.insert(id.clone(), load(r)?);
        }
    }
    if loaded.is_empty() {
        return Err(format!(
            "no run {} with a window in {}",
            o.run,
            o.runs.display()
        ));
    }
    let text = proposal(
        &loaded,
        o.vram_gib * 1_073_741_824.0,
        &crate::repo_root(),
        &o.run,
    );
    let out = o
        .out
        .clone()
        .unwrap_or_else(|| o.runs.join(format!("calibration-{}.md", now_stamp())));
    write_new(&out, &text)?;
    println!("{text}");
    eprintln!("calibrate: proposal written to {}", out.display());
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_791_230_400;

    fn row(t: i64, metric: &str, entity: &str, value: f64, text: &str) -> Row {
        Row {
            t: T0 + t,
            metric: metric.to_owned(),
            entity: entity.to_owned(),
            source: "test".to_owned(),
            unit: String::new(),
            value,
            text: text.to_owned(),
        }
    }

    fn labelled(
        n: i64,
        label: impl Fn(i64) -> (&'static str, Option<&'static str>, &'static str),
    ) -> Vec<Row> {
        let mut rows = Vec::new();
        for t in 0..n {
            let (state, dominant, tags) = label(t);
            rows.push(row(t, "label.state", "sys", 0.0, state));
            for kind in ["cpu_all", "gpu", "vram"] {
                let role = if dominant == Some(kind) {
                    "dominant"
                } else {
                    "off"
                };
                rows.push(row(t, &format!("label.role.{kind}"), "x", 0.0, role));
            }
            rows.push(row(t, "label.tags", "sys", 0.0, tags));
        }
        rows
    }

    fn expect(
        kind: &str,
        labels: &[&str],
        min: Option<f64>,
        max: Option<f64>,
        active: bool,
    ) -> Expect {
        Expect {
            kind: kind.to_owned(),
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
            min,
            max,
            active,
            source: String::new(),
        }
    }

    #[test]
    fn shares_follow_states_dominant_resources_tags_and_active_seconds() {
        // 100 s: 20 idle, then 80 limited by CPU_ALL, 40 of them with ppt_limit.
        let rows = labelled(100, |t| {
            if t < 20 {
                ("IDLE", None, "")
            } else {
                (
                    "LIMITED",
                    Some("cpu_all"),
                    if t < 60 { "ppt_limit+thread_pool" } else { "" },
                )
            }
        });
        let secs = seconds(&rows, T0, T0 + 100);
        assert_eq!(secs.len(), 100);
        let (s, n) = share(
            &secs,
            &expect("dominant", &["CPU_ALL"], Some(0.6), None, true),
        );
        assert_eq!((s, n), (1.0, 80));
        assert_eq!(
            share(&secs, &expect("dominant", &["CPU_ALL"], None, None, false)).0,
            0.8
        );
        assert_eq!(
            share(&secs, &expect("state", &["IDLE"], None, None, false)).0,
            0.2
        );
        assert_eq!(
            share(
                &secs,
                &expect(
                    "tag",
                    &["ppt_limit", "probable_power_limit"],
                    None,
                    None,
                    true
                )
            )
            .0,
            0.5
        );
        assert!(meets(
            &expect("state", &["IDLE"], Some(0.2), None, false),
            0.2
        ));
        assert!(!meets(
            &expect("dominant", &["GPU"], None, Some(0.05), false),
            0.06
        ));
        let shares = label_shares(&secs);
        assert_eq!(shares.get("state IDLE"), Some(&0.2));
        assert_eq!(shares.get("dominant none"), Some(&0.2));
        assert_eq!(shares.get("tag thread_pool"), Some(&0.4));
        // A window cuts the seconds.
        assert_eq!(seconds(&rows, T0 + 10, T0 + 30).len(), 20);
    }

    #[test]
    fn u_core_takes_the_busier_sibling_per_core() {
        let mut rows = Vec::new();
        for (lp, v) in [(0, 1.0), (1, 0.0), (2, 0.5), (3, 0.7)] {
            rows.push(row(
                0,
                "cpu.busy",
                &format!("cpu/pkg0/ccd0/core{}/lp{lp}", lp / 2),
                v,
                "",
            ));
        }
        rows.push(row(0, "cpu.busy", "cpu/pkg0", 0.55, ""));
        rows.push(row(0, "cpu.busy", "cpu/pkg0/ccd0", 0.55, ""));
        let u_core = signal("u_core", &rows, T0, T0 + 1, 1.0);
        assert_eq!(u_core.get(&T0), Some(&0.85), "(1.0 + 0.7) / 2");
        assert_eq!(signal("u", &rows, T0, T0 + 1, 1.0).get(&T0), Some(&0.55));
    }

    #[test]
    fn the_dgpu_is_the_gpu_with_the_most_dedicated_memory() {
        let rows = vec![
            row(0, "gpu.vram.dedicated", "gpu/1002:13C0", 0.5e9, ""),
            row(0, "gpu.vram.dedicated", "gpu/1002:7550", 9e9, ""),
            row(0, "gpu.util.3d", "gpu/1002:13C0", 0.9, ""),
            row(0, "gpu.util.3d", "gpu/1002:7550", 0.4, ""),
            row(0, "gpu.util.compute", "gpu/1002:7550", 0.95, ""),
        ];
        assert_eq!(signal("g", &rows, T0, T0 + 1, 1.0).get(&T0), Some(&0.95));
        let v = signal("v", &rows, T0, T0 + 1, 16.0 * 1_073_741_824.0);
        assert!((v[&T0] - 9e9 / 17_179_869_184.0).abs() < 1e-12);
    }

    fn param(
        below: bool,
        positives: &'static [Constraint],
        negatives: &'static [Constraint],
    ) -> Param {
        Param {
            id: "T",
            name: "test",
            file: "",
            snippet: "",
            current: 0.10,
            ramp: None,
            signal: "u",
            below,
            positives,
            negatives,
            note: "",
        }
    }

    #[test]
    fn bounds_come_from_the_required_and_allowed_shares() {
        // Idle-gate style (positive below): S1 must be under the threshold 90 % of the time, S2 at most 5 %.
        const POS: &[Constraint] = &[c("S1", 0.9, false)];
        const NEG: &[Constraint] = &[c("S2", 0.05, false)];
        let p = param(true, POS, NEG);
        let idle: Vec<f64> = (0..100).map(|i| f64::from(i) / 1000.0).collect(); // 0 .. 0.099
        let build: Vec<f64> = (0..100).map(|i| 0.5 + f64::from(i) / 200.0).collect(); // 0.5 .. 0.995
        let e1 = evidence(&p, Some((&p.positives[0], true)), "S1", &idle);
        let e2 = evidence(&p, Some((&p.negatives[0], false)), "S2", &build);
        assert!(e1.bound.1, "a lower bound");
        assert!((e1.bound.0 - 0.0891).abs() < 1e-9, "{:?}", e1.bound);
        assert!(!e2.bound.1, "an upper bound");
        let (lower, upper, d) = decide(&p, &[e1.clone(), e2.clone()]);
        assert_eq!(d, Decision::Keep, "0.10 lies in ({lower:?}, {upper:?}]");
        // An idle desktop busier than expected: 0.10 is too low; the middle of the interval is suggested.
        let busy_idle: Vec<f64> = (0..100).map(|i| 0.05 + f64::from(i) / 1000.0).collect();
        let e1 = evidence(&p, Some((&p.positives[0], true)), "S1", &busy_idle);
        let (lower, upper, d) = decide(&p, &[e1, e2]);
        let (l, u) = (lower.unwrap(), upper.unwrap());
        assert!(l > 0.10 && u > l);
        assert_eq!(d, Decision::Move(round3((l + u) / 2.0)));
        // A build that is mostly idle contradicts S1: conflict.
        let lazy: Vec<f64> = (0..100).map(|i| f64::from(i) / 2000.0).collect();
        let e1 = evidence(&p, Some((&p.positives[0], true)), "S1", &busy_idle);
        let e2 = evidence(&p, Some((&p.negatives[0], false)), "S2", &lazy);
        assert_eq!(decide(&p, &[e1, e2]).2, Decision::Conflict);
    }

    #[test]
    fn above_threshold_positives_bound_from_above_and_missing_runs_give_no_evidence() {
        const POS: &[Constraint] = &[c("S3a", 0.7, false)];
        const NEG: &[Constraint] = &[c("S3b", 0.3, false)];
        let p = param(false, POS, NEG);
        let busy: Vec<f64> = (0..100).map(|i| 0.8 + f64::from(i) / 1000.0).collect(); // 0.8 .. 0.899
        let e = evidence(&p, Some((&p.positives[0], true)), "S3a", &busy);
        assert!(!e.bound.1);
        assert!((e.bound.0 - quantile(&busy, 0.3).unwrap()).abs() < 1e-12);
        let p2 = Param { current: 0.89, ..p };
        let (_, upper, d) = decide(&p2, &[e]);
        assert!(upper.unwrap() < 0.89);
        assert_eq!(d, Decision::Move(round3(upper.unwrap())));
        assert_eq!(decide(&p2, &[]).2, Decision::NoEvidence);
        let none = param(false, &[], &[]);
        assert_eq!(decide(&none, &[]).2, Decision::NoEvidence);
    }

    #[test]
    fn every_current_value_is_where_the_table_says() {
        let repo = crate::repo_root();
        for p in &PARAMS {
            let text = std::fs::read_to_string(repo.join(p.file))
                .unwrap_or_else(|e| panic!("{}: {e}", p.file));
            assert!(
                text.contains(p.snippet),
                "{} {}: {:?} not in {}",
                p.id,
                p.name,
                p.snippet,
                p.file
            );
            if let Some((lo, hi)) = p.ramp {
                assert!((p.current - onset(lo, hi)).abs() < 1e-12, "{}", p.id);
            }
            // Names and notes go into Markdown tables.
            assert!(!p.name.contains('|') && !p.note.contains('|'), "{}", p.id);
        }
        // The onset matches the classifier's ONSET.
        let score = std::fs::read_to_string(repo.join("crates/perfy-analyze/src/score.rs"))
            .expect("score.rs");
        assert!(score.contains("pub const ONSET: f64 = 0.6;"));
    }

    #[test]
    fn a_result_file_reads_and_plans_are_skipped() {
        let dir = std::env::temp_dir().join(format!("perfy-calibrate-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let json = r#"{ "schema": 1, "script": "scenarios.ps1", "scenario": "S2", "run": "A",
            "label": "M10 S2 A 20261005T200000", "whatIf": false, "startUtc": "2026-10-05T20:00:00Z",
            "endUtc": "2026-10-05T20:05:00Z", "csv": "C:\\elsewhere\\S2-A.csv",
            "expected": [ { "kind": "dominant", "labels": [ "CPU_ALL" ], "min": 0.6, "of": "active", "source": "testing.md" },
                          { "kind": "dominant", "labels": "GPU", "max": 0.05, "of": "active" } ] }"#;
        let path = dir.join("S2-A.json");
        std::fs::write(dir.join("S2-A.csv"), format!("{}\n", perfycsv::HEADER)).expect("csv");
        let run = read_run(&path, json).expect("parses").expect("a run");
        assert_eq!((run.scenario.as_str(), run.run.as_str()), ("S2", "A"));
        assert_eq!(run.to - run.from, 300);
        assert_eq!(
            run.csv.as_deref(),
            Some(dir.join("S2-A.csv").as_path()),
            "the CSV next to the file wins"
        );
        assert_eq!(run.expected.len(), 2);
        assert!(run.expected[0].active);
        assert_eq!(
            run.expected[1].labels,
            ["GPU"],
            "a single label reads as a list"
        );
        assert_eq!(run.expected[1].max, Some(0.05));
        let plan = json.replace("\"whatIf\": false", "\"whatIf\": true");
        assert_eq!(read_run(&path, &plan).expect("parses"), None);
        assert!(read_run(&path, "{\"script\": \"other.ps1\"}").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_b_within_ten_points_is_accepted_and_a_drift_is_not() {
        let mk = |idle: i64, label: &str| {
            let rows = labelled(100, move |t| {
                if t < idle {
                    ("IDLE", None, "")
                } else {
                    ("LIMITED", Some("cpu_all"), "")
                }
            });
            Loaded {
                run: RunFile {
                    path: PathBuf::new(),
                    scenario: "S2".to_owned(),
                    run: label.to_owned(),
                    label: format!("M10 S2 {label}"),
                    from: T0,
                    to: T0 + 100,
                    csv: None,
                    expected: vec![expect("dominant", &["CPU_ALL"], Some(0.6), None, true)],
                },
                secs: seconds(&rows, T0, T0 + 100),
                rows,
            }
        };
        let (text, ok) = acceptance(&[("S2".to_owned(), Some(mk(10, "A")), mk(18, "B"))]);
        assert!(ok, "{text}");
        assert!(text.contains("accepted"));
        let (text, ok) = acceptance(&[("S2".to_owned(), Some(mk(10, "A")), mk(25, "B"))]);
        assert!(!ok, "15 points apart: {text}");
        assert!(text.contains("**over 10**"));
        let (_, ok) = acceptance(&[("S2".to_owned(), None, mk(10, "B"))]);
        assert!(!ok, "no run A");
        assert!(!acceptance(&[]).1);
    }

    /// Writes a scenario run as `scenarios.ps1` and `perfy export` would: a result JSON and its CSV.
    fn write_run(
        dir: &Path,
        scenario: &str,
        run: &str,
        start: i64,
        n: i64,
        expected: &str,
        rows: &[Row],
    ) {
        let base = format!("{scenario}-{run}-{start}");
        let mut csv = format!("{}\n", perfycsv::HEADER);
        for r in rows {
            csv.push_str(&format!(
                "{},{},{},{},{},{},{}\n",
                utc_text(r.t + start - T0),
                r.metric,
                r.entity,
                r.source,
                r.unit,
                r.value,
                r.text
            ));
        }
        std::fs::write(dir.join(format!("{base}.csv")), csv).expect("csv");
        let json = format!(
            r#"{{ "schema": 1, "script": "scenarios.ps1", "scenario": "{scenario}", "run": "{run}", "label": "M10 {scenario} {run}",
                "whatIf": false, "startUtc": "{}", "endUtc": "{}", "csv": "{base}.csv", "expected": [ {expected} ] }}"#,
            utc_text(start),
            utc_text(start + n)
        );
        std::fs::write(dir.join(format!("{base}.json")), json).expect("json");
    }

    #[test]
    fn a_folder_of_runs_gives_a_proposal_and_an_acceptance() {
        let dir =
            std::env::temp_dir().join(format!("perfy-calibrate-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        // S1: idle at u = 0.02-0.05; S2: a build at u_core 0.99 dominated by CPU_ALL, except 5 idle seconds (2.5 %, within the 5 % the idle gate may give it).
        let s1 = |offset: i64| {
            let mut rows = labelled(120, |_| ("IDLE", None, ""));
            rows.extend((0..120).map(|t| {
                row(
                    t,
                    "cpu.busy",
                    "cpu/pkg0",
                    0.02 + 0.03 * ((t + offset) % 4) as f64 / 3.0,
                    "",
                )
            }));
            rows
        };
        let s2 = |idle: i64| {
            let mut rows = labelled(200, |t| {
                if t < idle {
                    ("IDLE", None, "")
                } else {
                    ("LIMITED", Some("cpu_all"), "")
                }
            });
            for t in 0..200 {
                let busy = if t < idle { 0.05 } else { 0.99 };
                rows.push(row(t, "cpu.busy", "cpu/pkg0", busy, ""));
                for lp in 0..4 {
                    rows.push(row(
                        t,
                        "cpu.busy",
                        &format!("cpu/pkg0/ccd0/core{}/lp{lp}", lp / 2),
                        busy,
                        "",
                    ));
                }
            }
            rows
        };
        let idle = r#"{ "kind": "state", "labels": [ "IDLE" ], "min": 0.9, "of": "all" }"#;
        let build =
            r#"{ "kind": "dominant", "labels": [ "CPU_ALL" ], "min": 0.6, "of": "active" }"#;
        write_run(&dir, "S1", "A", T0, 120, idle, &s1(0));
        write_run(&dir, "S2", "A", T0 + 1000, 200, build, &s2(5));
        // A -WhatIf plan is ignored.
        std::fs::write(
            dir.join("S2-A-plan.json"),
            r#"{ "script": "scenarios.ps1", "whatIf": true }"#,
        )
        .expect("plan");
        let proposal_path = dir.join("proposal.md");
        let args = |extra: &[&str]| {
            let mut a = vec!["--runs".to_owned(), dir.display().to_string()];
            a.extend(extra.iter().map(|s| (*s).to_owned()));
            a
        };
        assert_eq!(
            run(&args(&["--out", &proposal_path.display().to_string()])),
            0
        );
        let text = std::fs::read_to_string(&proposal_path).expect("proposal");
        assert!(text.contains("| S1 | M10 S1 A |"), "{text}");
        assert!(
            text.contains("| 100.0 % | yes |"),
            "S1 is idle throughout and S2's active seconds are CPU_ALL"
        );
        let p1 = text
            .lines()
            .find(|l| l.starts_with("| P1 |"))
            .expect("P1 row");
        assert!(p1.contains("| keep |"), "{p1}");
        let p3 = text
            .lines()
            .find(|l| l.starts_with("| P3 |"))
            .expect("P3 row");
        assert!(
            p3.contains("| keep |"),
            "u_core 0.99 in S2 keeps the onset: {p3}"
        );
        let p4 = text
            .lines()
            .find(|l| l.starts_with("| P4 |"))
            .expect("P4 row");
        assert!(p4.contains("no evidence"), "{p4}");
        assert!(text.contains("Not informed by S1-S7"));
        // The file is never replaced.
        assert_eq!(
            run(&args(&["--out", &proposal_path.display().to_string()])),
            2
        );
        // Run B: S2 with 15 idle seconds (state IDLE 2.5 % to 7.5 %: within 10 points) is accepted.
        write_run(&dir, "S2", "B", T0 + 5000, 200, build, &s2(15));
        let acceptance_path = dir.join("acceptance.md");
        assert_eq!(
            run(&args(&[
                "--accept",
                "--out",
                &acceptance_path.display().to_string()
            ])),
            0
        );
        let text = std::fs::read_to_string(&acceptance_path).expect("acceptance");
        assert!(text.contains("Result: accepted"), "{text}");
        // A later run B with 40 idle seconds (20 %) drifts by 17.5 points.
        write_run(&dir, "S2", "B", T0 + 9000, 200, build, &s2(40));
        let drift_path = dir.join("drift.md");
        assert_eq!(
            run(&args(&[
                "--accept",
                "--out",
                &drift_path.display().to_string()
            ])),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
