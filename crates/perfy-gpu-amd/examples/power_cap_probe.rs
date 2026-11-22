//! GP-R1 probe (#79): read the manual power limit of every GPU through ADLX, read-only, and relate it
//! to the board-power sensor's range: prints, per GPU, whether manual power tuning is supported, the
//! slider range and current value in %, the `GPUTotalBoardPower` sensor range in W, and the conversion
//! the design proposes (default = range maximum / (1 + range.max % / 100), current = default *
//! (1 + current % / 100)). Run once as the user, never elevated; no `Set*` call exists in the library.
//!
//! usage: `power_cap_probe` (standard output only). Exit code 0 also when ADLX is missing or refused.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![forbid(unsafe_code)]

use perfy_gpu_amd::dump::Options;
use perfy_gpu_amd::monitor::Monitor;
use std::process::ExitCode;

fn main() -> ExitCode {
    perfy_win::errormode::turn_off_dialogs();
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        eprintln!("power_cap_probe: cannot restrict the DLL search path: {e}");
        return ExitCode::FAILURE;
    }
    let opts = match Options::for_this_process() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("power_cap_probe: {e}");
            return ExitCode::FAILURE;
        }
    };
    let monitor = match Monitor::open(&opts) {
        Ok(m) => m,
        Err(e) => {
            println!("ADLX unavailable: {e}");
            return ExitCode::SUCCESS;
        }
    };
    println!(
        "ADLX version: {}",
        monitor.version().unwrap_or_else(|| "?".into())
    );
    let facts = monitor.gpus();
    let limits = monitor.power_limits();
    match (facts, limits) {
        (Ok(facts), Ok(limits)) => {
            for (fact, limit) in facts.iter().zip(limits.iter()) {
                let range_w = fact
                    .support
                    .iter()
                    .find(|m| m.metric == "GPUTotalBoardPower")
                    .and_then(|m| m.range.as_ref())
                    .and_then(|r| r.as_ref().ok())
                    .map(|(lo, hi)| (*lo, *hi));
                println!("GPU {}", fact.pnp);
                match &limit.limit {
                    Ok(Some(l)) => {
                        println!(
                            "  manual power tuning: supported, range {}..={} % step {}, current {} %",
                            l.range.min, l.range.max, l.range.step, l.current_pct
                        );
                        match range_w {
                            Some((lo, hi)) => {
                                let default_w =
                                    f64::from(hi) / (1.0 + f64::from(l.range.max) / 100.0);
                                let current_w =
                                    default_w * (1.0 + f64::from(l.current_pct) / 100.0);
                                println!(
                                    "  board power sensor range: {lo}..={hi} W; inferred default limit {default_w:.1} W, current limit {current_w:.1} W"
                                );
                            }
                            None => println!("  board power sensor range: unknown"),
                        }
                    }
                    Ok(None) => println!("  manual power tuning: not supported"),
                    Err(code) => println!("  manual power tuning: ADLX error {code}"),
                }
            }
        }
        (Err(code), _) => println!("GPU list failed: ADLX error {code}"),
        (_, Err(code)) => println!("tuning services failed: ADLX error {code}"),
    }
    ExitCode::SUCCESS
}
