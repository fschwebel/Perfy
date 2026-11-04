//! Developer tool for replay traces (docs/dev/testing.md §5): show what a trace holds, and scrub a recording
//! before it is committed.
//!
//! ```text
//! cargo run -p perfy-replay --example trace -- info <trace>
//! cargo run -p perfy-replay --example trace -- scrub <in> <out> --note <text>
//!     [--keep <metric>[@<entity>],...] [--seconds <n>]
//! ```
//!
//! `scrub` writes a new file (never an existing one); see `perfy_replay::scrub` for what it replaces. Run
//! `cargo xtask leakcheck` on the staged result before committing it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![forbid(unsafe_code)]

use perfy_replay::scrub::{ScrubOptions, scrub};
use perfy_replay::trace::TraceReader;
use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter};
use std::process::ExitCode;

const USAGE: &str = "usage: trace info <trace>
       trace scrub <in> <out> --note <text> [--keep <metric>[@<entity>],...] [--seconds <n>]";

/// `YYYY-MM-DDTHH:MM:SSZ` of a UTC time in microseconds (H. Hinnant's `civil_from_days`).
fn utc(micros: i64) -> String {
    let secs = micros.div_euclid(1_000_000);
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

fn info(path: &str) -> Result<(), String> {
    let bytes = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut reader = TraceReader::new(BufReader::new(file)).map_err(|e| e.to_string())?;
    let h = reader.header().clone();
    println!(
        "format version {}, origin {:?}, {bytes} bytes",
        reader.version(),
        h.origin
    );
    println!("note: {}", h.note);
    for g in &h.groups {
        let n = h.series.iter().filter(|s| s.group == g.id).count();
        println!(
            "group {}: period {} us, {n} series",
            g.id.0,
            g.grid.period_micros()
        );
    }
    let mut metrics: BTreeMap<&str, usize> = BTreeMap::new();
    for s in &h.series {
        *metrics.entry(s.desc.key.metric.as_str()).or_default() += 1;
    }
    for (metric, n) in metrics {
        println!("  {metric}: {n} series");
    }
    let (mut frames, mut sections, mut first, mut last) = (0u64, 0u64, None, None);
    while let Some(e) = reader.next_entry().map_err(|e| e.to_string())? {
        frames += 1;
        sections += u64::from(e.processes.is_some());
        first.get_or_insert(e.frame.tick.micros());
        last = Some(e.frame.tick.micros());
    }
    println!("{frames} frame(s), {sections} process section(s)");
    if let (Some(a), Some(b)) = (first, last) {
        println!("ticks {} to {}", utc(a), utc(b));
    }
    Ok(())
}

fn scrub_command(args: &[String]) -> Result<(), String> {
    let [input, output, rest @ ..] = args else {
        return Err(USAGE.to_owned());
    };
    let mut options = ScrubOptions {
        note: String::new(),
        keep: Vec::new(),
        seconds: None,
    };
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--note" => options.note.clone_from(value),
            "--keep" => {
                for item in value.split(',').filter(|i| !i.is_empty()) {
                    options.keep.push(match item.split_once('@') {
                        Some((m, e)) => (m.to_owned(), Some(e.to_owned())),
                        None => (item.to_owned(), None),
                    });
                }
            }
            "--seconds" => {
                options.seconds = Some(value.parse().map_err(|_| "--seconds needs a number")?);
            }
            other => return Err(format!("unknown option {other:?}\n{USAGE}")),
        }
    }
    if options.note.is_empty() {
        return Err("--note <text> is required".to_owned());
    }
    let file = std::fs::File::open(input).map_err(|e| format!("{input}: {e}"))?;
    let out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|e| format!("{output}: {e}"))?;
    let (report, out) =
        scrub(BufReader::new(file), BufWriter::new(out), &options).map_err(|e| e.to_string())?;
    out.into_inner()
        .map_err(|e| e.to_string())?
        .sync_all()
        .map_err(|e| e.to_string())?;
    println!("{report:?}");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.split_first() {
        Some((cmd, [path])) if cmd == "info" => info(path),
        Some((cmd, rest)) if cmd == "scrub" => scrub_command(rest),
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("trace: {e}");
            ExitCode::FAILURE
        }
    }
}
