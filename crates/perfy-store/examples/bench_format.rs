//! `bench-format` (M2c, docs/design/storage.md §13): replays lossless trace files through the real writer into
//! scratch stores, one per configuration, and writes a Markdown report of what the format costs against the
//! storage.md §9 targets. Run it through `cargo xtask bench-format`, which builds it optimized.
//!
//! ```text
//! cargo run --release -p perfy-store --example bench_format -- --out <dir> <trace or folder>...
//! ```
//!
//! Folders are read for `*.ptrace` files; all files are replayed in name order (the capture names them by start
//! time). A file that ends early (a killed host) is replayed up to its last complete record. The scratch stores
//! `<out>/<config>.db` are replaced; the report is `<out>/bench-format.md` and is also printed. The report holds
//! aggregates only: no image name, series key or device name, so it can be committed.
//!
//! Idle thinning needs the keep hint of each process section (storage.md §5). A section recorded without one
//! (the recorder writes the sections before the online classifier sets it) gets the verdict of the analytics
//! idle gate (`perfy_analyze::pipeline::is_active`) computed here as the collector computes it: the 1 s frame
//! quantized at the series resolution, mapped with the slow-group window and the stored form of the rows,
//! default classifier settings and machine facts. Every configuration sees the same hints.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![forbid(unsafe_code)]

use perfy_analyze::mapper::{Layout, MachineFacts, Mapper, stored_second};
use perfy_analyze::pipeline::is_active;
use perfy_analyze::{ClassifierConfig, Inventory};
use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::SeriesDesc;
use perfy_model::identity::SeriesId;
use perfy_model::process::{Activity, ProcessSection};
use perfy_model::units::{Quantized, Resolution};
use perfy_replay::trace::TraceReader;
use perfy_store::bench_replay::{BenchConfig, BenchReplay, ReplayCounts, ReplayTimes};
use perfy_store::db::{Access, open};
use perfy_store::format_stats::{Cost, FormatStats, format_stats};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: bench_format --out <dir> <trace or folder>...";
const DAY_S: f64 = 86_400.0;
const MB: f64 = 1e6;
/// storage.md §9 targets.
const TARGET_B_PER_SAMPLE: f64 = 1.0;
const TARGET_MB_PER_DAY: f64 = 100.0;
const TARGET_GB_PER_YEAR: f64 = 5.0;
/// Raw data and process blocks are kept 30 days; L1 365 days, L2 and label rollups forever.
const RAW_DAYS: f64 = 30.0;
const ROLLUP_DAYS: f64 = 365.0;

const CONFIGS: [(&str, &str, BenchConfig); 3] = [
    (
        "default",
        "resolution table, idle thinning (the service)",
        BenchConfig::DEFAULT,
    ),
    (
        "fine",
        "every LSB / 10, idle thinning",
        BenchConfig {
            lsb_divisor: 10.0,
            idle_thinning: true,
        },
    ),
    (
        "all-rows",
        "resolution table, every process section kept",
        BenchConfig {
            lsb_divisor: 1.0,
            idle_thinning: false,
        },
    ),
];

/// The idle gate of the collector's online classifier, for sections recorded without a keep hint.
struct Gate {
    mapper: Mapper,
    inventory: Inventory,
    config: ClassifierConfig,
    resolutions: HashMap<SeriesId, Resolution>,
    periods: HashMap<GroupId, i64>,
    /// Sections whose hint the gate set: active, idle.
    verdicts: [u64; 2],
}

impl Gate {
    fn new() -> Gate {
        let layout = Layout::new(std::iter::empty());
        Gate {
            inventory: layout.inventory(&MachineFacts::default()),
            mapper: Mapper::new(layout),
            config: ClassifierConfig::default(),
            resolutions: HashMap::new(),
            periods: HashMap::new(),
            verdicts: [0; 2],
        }
    }

    /// A new run: its series and groups.
    fn begin_run(&mut self, groups: &[(GroupId, i64)], series: &[(SeriesId, GroupId, SeriesDesc)]) {
        let layout = Layout::new(series.iter().map(|(id, _, d)| (*id, &d.key)));
        self.inventory = layout.inventory(&MachineFacts::default());
        self.mapper = Mapper::new(layout);
        self.resolutions = series
            .iter()
            .map(|(id, _, d)| (*id, d.resolution))
            .collect();
        self.periods = groups.iter().copied().collect();
    }

    /// The value the store returns for a live value (the collector's `Online::stored`).
    fn stored(&self, id: SeriesId, value: Option<f64>) -> Option<f64> {
        let v = value?;
        match self.resolutions.get(&id) {
            Some(r) => match r.quantize(v) {
                Quantized::Value(q) | Quantized::Clamped(q) => Some(r.dequantize(q)),
                Quantized::Invalid => None,
            },
            None => Some(v),
        }
    }

    /// Sets the keep hint of a section recorded without one, as the collector would have (1 s group only).
    fn hint(&mut self, frame: &GroupFrame, section: Option<&mut ProcessSection>) {
        let samples: Vec<(SeriesId, Option<f64>)> = frame
            .samples
            .iter()
            .map(|(id, s)| (*id, self.stored(*id, s.value)))
            .collect();
        let period = self.periods.get(&frame.group).copied().unwrap_or(0);
        if period > 1_000_000 {
            self.mapper.slow(frame.tick, period, &samples);
            return;
        }
        if period != 1_000_000 {
            return;
        }
        let mapped = self.mapper.map(frame.tick, &samples);
        let Some(section) = section else { return };
        if section.activity != Activity::Unknown {
            return;
        }
        let rows = stored_second(&section.data);
        let active = is_active(&mapped.with(Some(&rows)), &self.inventory, &self.config);
        section.activity = if active {
            Activity::Active
        } else {
            Activity::Idle
        };
        self.verdicts[if active { 0 } else { 1 }] += 1;
    }
}

/// One configuration's outcome.
struct Outcome {
    name: &'static str,
    what: &'static str,
    counts: ReplayCounts,
    times: ReplayTimes,
    /// Keep hints set by the idle gate: active, idle.
    verdicts: [u64; 2],
    truncated: Vec<String>,
    /// After sealing (4 h blocks) and after the daily job (day blocks, rollups).
    sealed: FormatStats,
    compacted: FormatStats,
}

fn traces(args: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for a in args {
        let p = PathBuf::from(a);
        if p.is_dir() {
            let entries = std::fs::read_dir(&p).map_err(|e| format!("{a}: {e}"))?;
            for e in entries {
                let path = e.map_err(|e| format!("{a}: {e}"))?.path();
                if path.extension().is_some_and(|x| x == "ptrace") {
                    files.push(path);
                }
            }
        } else {
            files.push(p);
        }
    }
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    if files.is_empty() {
        return Err("no trace file".to_owned());
    }
    Ok(files)
}

/// Replays every file into a new store `<out>/<name>.db`.
fn run(
    out: &Path,
    files: &[PathBuf],
    name: &'static str,
    what: &'static str,
    config: BenchConfig,
) -> Result<Outcome, String> {
    let db = out.join(format!("{name}.db"));
    for suffix in ["", "-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{suffix}", db.display()));
        if p.exists() {
            std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        }
    }
    let conn = open(&db, Access::ReadWrite).map_err(|e| format!("{}: {e}", db.display()))?;
    let mut replay = BenchReplay::new(conn, config);
    let mut gate = Gate::new();
    let mut truncated = Vec::new();
    for file in files {
        let label = file
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let f = std::fs::File::open(file).map_err(|e| format!("{label}: {e}"))?;
        let mut reader = TraceReader::new(BufReader::with_capacity(1 << 20, f))
            .map_err(|e| format!("{label}: {e}"))?;
        let header = reader.header().clone();
        let groups: Vec<(GroupId, i64)> = header
            .groups
            .iter()
            .map(|g| (g.id, g.grid.period_micros()))
            .collect();
        let series: Vec<(SeriesId, GroupId, SeriesDesc)> = header
            .series
            .iter()
            .map(|s| (s.id, s.group, s.desc.clone()))
            .collect();
        let mut started = false;
        gate.begin_run(&groups, &series);
        loop {
            match reader.next_entry() {
                Ok(Some(mut e)) => {
                    if !started {
                        replay
                            .begin_run(&groups, &series, e.frame.tick)
                            .map_err(|e| format!("{label}: {e}"))?;
                        started = true;
                    }
                    gate.hint(&e.frame, e.processes.as_mut());
                    replay
                        .entry(&e.frame, e.processes.as_ref())
                        .map_err(|e| format!("{label}: {e}"))?;
                }
                Ok(None) => break,
                Err(e) => {
                    truncated.push(format!("{label}: {e}"));
                    break;
                }
            }
        }
    }
    let now = replay.after_last_day().ok_or("the traces hold no frame")?;
    replay.seal_until(now).map_err(|e| e.to_string())?;
    let sealed = format_stats(replay.connection()).map_err(|e| e.to_string())?;
    replay.run_daily(now).map_err(|e| e.to_string())?;
    let compacted = format_stats(replay.connection()).map_err(|e| e.to_string())?;
    Ok(Outcome {
        name,
        what,
        counts: replay.counts(),
        times: replay.times(),
        verdicts: gate.verdicts,
        truncated,
        sealed,
        compacted,
    })
}

fn f3(v: Option<f64>) -> String {
    v.map_or_else(|| "-".to_owned(), |v| format!("{v:.3}"))
}

fn pass(ok: bool) -> &'static str {
    if ok { "pass" } else { "FAIL" }
}

/// Bytes per 24 h of covered time.
fn per_day(bytes: u64, covered_s: u64) -> f64 {
    if covered_s == 0 {
        0.0
    } else {
        bytes as f64 * DAY_S / covered_s as f64
    }
}

struct Projection {
    raw_mb_day: f64,
    proc_mb_day: f64,
    rollup_mb_day: f64,
    year_gb: f64,
    year_file_gb: f64,
}

fn project(s: &FormatStats) -> Projection {
    let c = s.covered_seconds;
    let raw = per_day(s.chunk_bytes() + s.ticks.bytes, c);
    let proc = per_day(s.processes.bytes, c);
    let rollups = per_day(s.l1.bytes + s.l2.bytes + s.label_rollups.bytes, c);
    let year = RAW_DAYS * (raw + proc) + ROLLUP_DAYS * rollups;
    let blobs = (s.chunk_bytes()
        + s.ticks.bytes
        + s.processes.bytes
        + s.stage.bytes
        + s.l1.bytes
        + s.l2.bytes
        + s.label_rollups.bytes
        + s.events.bytes) as f64;
    let used = s.file_bytes.saturating_sub(s.free_bytes) as f64;
    let ratio = if blobs > 0.0 { used / blobs } else { 1.0 };
    Projection {
        raw_mb_day: raw / MB,
        proc_mb_day: proc / MB,
        rollup_mb_day: rollups / MB,
        year_gb: year / 1e9,
        year_file_gb: year * ratio / 1e9,
    }
}

fn utc_text(t: Option<perfy_model::time::Timestamp>) -> String {
    let Some(t) = t else {
        return "-".to_owned();
    };
    let secs = t.micros().div_euclid(1_000_000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

fn report(files: &[PathBuf], outcomes: &[Outcome]) -> String {
    let mut r = String::new();
    let base = &outcomes[0];
    let c = base.counts;
    let s = &base.compacted;
    let _ = writeln!(r, "# bench-format report\n");
    let _ = writeln!(
        r,
        "Input: {} trace file(s), {} run(s), {} frames, {} samples, ticks {} to {}, {:.2} h of 1 s ticks covered; \
         process sections by keep hint: {} unknown, {} active, {} idle ({} rows).",
        files.len(),
        c.runs,
        c.frames,
        c.samples,
        utc_text(c.first_tick),
        utc_text(c.last_tick),
        s.covered_seconds as f64 / 3600.0,
        c.sections[0],
        c.sections[1],
        c.sections[2],
        c.rows
    );
    let series: u64 = s.by_class.values().map(|k| k.series).sum();
    let _ = writeln!(
        r,
        "Keep hints set by the idle gate for sections recorded without one: {} active, {} idle.",
        base.verdicts[0], base.verdicts[1]
    );
    let _ = writeln!(
        r,
        "Series with stored chunks: {series}. Refused frames: {}; samples of undeclared series: {}.",
        c.refused, c.unknown_samples
    );
    for o in outcomes {
        for t in &o.truncated {
            let _ = writeln!(r, "Ended early ({}): {t}.", o.name);
        }
    }
    let _ = writeln!(
        r,
        "\nPer-day values are scaled to 24 h of covered time; the one-year projection is 30 days of raw and process \
         data plus 365 days of rollups (storage.md §9). Rollups of partial days are scaled like the rest, which \
         overstates them (a day's rollup rows exist whatever its coverage).\n"
    );
    let _ = writeln!(r, "## Configurations against the targets\n");
    let _ = writeln!(
        r,
        "| Configuration | Raw B/sample, 4 h blocks | Raw B/sample, day blocks | Raw MB/day | Process MB/day | Rollup MB/day | Day total MB | One year GB (blobs) | One year GB (file) | ≤ 1.0 B/sample | ≤ 100 MB/day | ≤ 5 GB/year |"
    );
    let _ = writeln!(r, "|---|---|---|---|---|---|---|---|---|---|---|---|");
    for o in outcomes {
        let p = project(&o.compacted);
        let bps = o.compacted.raw_bytes_per_sample();
        let day = p.raw_mb_day + p.proc_mb_day + p.rollup_mb_day;
        let _ = writeln!(
            r,
            "| {} ({}) | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {} | {} | {} |",
            o.name,
            o.what,
            f3(o.sealed.raw_bytes_per_sample()),
            f3(bps),
            p.raw_mb_day,
            p.proc_mb_day,
            p.rollup_mb_day,
            day,
            p.year_gb,
            p.year_file_gb,
            pass(bps.is_some_and(|b| b <= TARGET_B_PER_SAMPLE)),
            pass(day <= TARGET_MB_PER_DAY),
            pass(p.year_file_gb <= TARGET_GB_PER_YEAR),
        );
    }
    let p = project(s);
    if series > 0 {
        // Raw data and rollups grow with the series; process rows do not.
        let k = 1000.0 / series as f64;
        let day = (p.raw_mb_day + p.rollup_mb_day) * k + p.proc_mb_day;
        let year_blobs =
            RAW_DAYS * (p.raw_mb_day * k + p.proc_mb_day) + ROLLUP_DAYS * p.rollup_mb_day * k;
        let file_ratio = if p.year_gb > 0.0 {
            p.year_file_gb / p.year_gb
        } else {
            1.0
        };
        let _ = writeln!(
            r,
            "\nScaled to 1 000 series of the same mix ({}): {day:.1} MB/day, {:.2} GB after one year (file). \
             The service stores more series than a non-elevated console capture (broker and agent sources), in \
             another mix.",
            base.name,
            year_blobs / 1e3 * file_ratio
        );
    }
    let _ = writeln!(
        r,
        "\n## Raw chunks by value codec ({}, day blocks)\n",
        base.name
    );
    let _ = writeln!(
        r,
        "| Codec | Chunks | Samples | Share of samples | Bytes | B/sample |"
    );
    let _ = writeln!(r, "|---|---|---|---|---|---|");
    let total: u64 = s.by_codec.iter().map(|c| c.samples).sum();
    for (name, cost) in ["EMPTY", "CONST", "RLE", "FOR64"]
        .iter()
        .zip(s.by_codec.iter())
    {
        let share = if total > 0 {
            100.0 * cost.samples as f64 / total as f64
        } else {
            0.0
        };
        let _ = writeln!(
            r,
            "| {name} | {} | {} | {share:.1} % | {} | {} |",
            cost.chunks,
            cost.samples,
            cost.bytes,
            f3(cost.bytes_per_sample())
        );
    }
    let _ = writeln!(
        r,
        "\n## Raw chunks by series class and resolution (day blocks)\n"
    );
    let mut head = String::from("| Class | Series | Resolution | Samples |");
    let mut rule = String::from("|---|---|---|---|");
    for o in outcomes.iter().filter(|o| o.name != "all-rows") {
        let _ = write!(head, " B/sample {} | B per series-day {} |", o.name, o.name);
        rule.push_str("---|---|");
    }
    let _ = writeln!(r, "{head}\n{rule}");
    let classes: BTreeSet<&str> = outcomes
        .iter()
        .flat_map(|o| o.compacted.by_class.keys().copied())
        .collect();
    for class in classes {
        let k = s.by_class.get(class).cloned().unwrap_or_default();
        let res: Vec<String> = k.resolutions.iter().map(|v| format!("{v}")).collect();
        let _ = write!(
            r,
            "| {class} | {} | {} | {} |",
            k.series,
            res.join(", "),
            k.cost.samples
        );
        for o in outcomes.iter().filter(|o| o.name != "all-rows") {
            let kc = o.compacted.by_class.get(class).cloned().unwrap_or_default();
            let per_series_day = if kc.series > 0 {
                Some(per_day(kc.cost.bytes, o.compacted.covered_seconds) / kc.series as f64)
            } else {
                None
            };
            let _ = write!(
                r,
                " {} | {} |",
                f3(kc.cost.bytes_per_sample()),
                per_series_day.map_or_else(|| "-".to_owned(), |v| format!("{v:.0}"))
            );
        }
        let _ = writeln!(r);
    }
    let _ = writeln!(r, "\n## Other parts ({}, after the daily job)\n", base.name);
    let _ = writeln!(r, "| Part | Rows | Items | Bytes | Per 24 h |");
    let _ = writeln!(r, "|---|---|---|---|---|");
    let parts: [(&str, Cost, &str); 6] = [
        ("ticks", s.ticks, "ticks"),
        ("process blocks", s.processes, "rows"),
        ("L1 rollups", s.l1, "buckets"),
        ("L2 rollups", s.l2, "buckets"),
        ("stage rows (unsealed)", s.stage, "-"),
        ("events, episodes, sessions, inventory", s.events, "-"),
    ];
    for (name, cost, items) in parts {
        let _ = writeln!(
            r,
            "| {name} | {} | {} {items} | {} | {:.0} B |",
            cost.chunks,
            cost.samples,
            cost.bytes,
            per_day(cost.bytes, s.covered_seconds)
        );
    }
    let bytes_per_row = if s.processes.samples > 0 {
        s.processes.bytes as f64 / s.processes.samples as f64
    } else {
        0.0
    };
    let _ = writeln!(
        r,
        "\nProcess rows: {:.2} B per stored row; file {} bytes ({} free).",
        bytes_per_row, s.file_bytes, s.free_bytes
    );
    let _ = writeln!(r, "\n## Time\n");
    let _ = writeln!(
        r,
        "| Configuration | Frames (write path) | Seals | Daily jobs | Decode of every sealed blob | Samples per second written |"
    );
    let _ = writeln!(r, "|---|---|---|---|---|---|");
    for o in outcomes {
        let secs = o.times.frames.as_secs_f64();
        let rate = if secs > 0.0 {
            o.counts.samples as f64 / secs
        } else {
            0.0
        };
        let _ = writeln!(
            r,
            "| {} | {:.1} s | {:.1} s | {:.1} s | {:.2} s | {:.0} |",
            o.name,
            secs,
            o.times.seal.as_secs_f64(),
            o.times.daily.as_secs_f64(),
            o.compacted.decode_time.as_secs_f64(),
            rate
        );
    }
    let _ = writeln!(
        r,
        "\nNot measured here: the classifier's label series (a trace holds the recorded frames only; the label \
         rollups above are empty), seal spans other than 4 h (day compaction rewrites every completed day into one \
         block, so the span only affects the current day), and pco (storage.md §8)."
    );
    r
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = (|| -> Result<String, String> {
        let mut out = None;
        let mut inputs = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if a == "--out" {
                out = Some(PathBuf::from(it.next().ok_or("--out needs a folder")?));
            } else if a.starts_with("--") {
                return Err(format!("unknown option {a:?}\n{USAGE}"));
            } else {
                inputs.push(a.clone());
            }
        }
        let out = out.ok_or(USAGE)?;
        std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        let files = traces(&inputs)?;
        let mut outcomes = Vec::new();
        for (name, what, config) in CONFIGS {
            eprintln!("bench-format: replaying {} file(s) as {name}", files.len());
            outcomes.push(run(&out, &files, name, what, config)?);
        }
        let text = report(&files, &outcomes);
        let path = out.join("bench-format.md");
        std::fs::write(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
        eprintln!("bench-format: report written to {}", path.display());
        Ok(text)
    })();
    match result {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("bench-format: {e}");
            ExitCode::FAILURE
        }
    }
}
