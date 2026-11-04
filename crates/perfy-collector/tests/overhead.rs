//! V5 overhead (docs/dev/testing.md section 13): the console host with every native provider, non-elevated,
//! measured from outside every second: CPU time = the increase of the child's `QueryProcessCycleTime` over the
//! time-stamp-counter frequency calibrated against QPC, cross-checked with `GetProcessTimes` over the window;
//! private bytes and working set from `K32GetProcessMemoryInfo`. Pass: mean <= 15 ms of CPU per second of wall
//! time, p95 <= 20 ms/s, private bytes < 100 MB.
//!
//! Slow tier. `PERFY_V5_WARMUP_S` (default 60) and `PERFY_V5_WINDOW_S` (default 600) set the durations;
//! `PERFY_V5_EXE` measures another build of `perfy-collector.exe` (the recorded numbers come from a release
//! build, docs/dev/overhead.md). `PERFY_V5_LOSSLESS=1` adds `--lossless` (the M2c capture) and reports the growth of
//! the data directory over the window (database, WAL and traces), per hour and projected to 7 days.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_win::selfproc;
use std::os::windows::io::AsHandle;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn env_secs(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Bytes of every file under `dir` (the data directory: database, WAL, logs, traces).
fn tree_bytes(dir: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => tree_bytes(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

fn percentile(sorted: &[f64], p: usize) -> f64 {
    let rank = (sorted.len() * p).div_ceil(100).max(1);
    sorted[rank - 1]
}

#[test]
fn slow_v5_overhead_of_the_console_host() {
    let warmup = env_secs("PERFY_V5_WARMUP_S", 60);
    let window = env_secs("PERFY_V5_WINDOW_S", 600);
    let exe = std::env::var("PERFY_V5_EXE")
        .unwrap_or_else(|_| env!("CARGO_BIN_EXE_perfy-collector").to_owned());
    let lossless = std::env::var("PERFY_V5_LOSSLESS").is_ok_and(|v| v == "1");
    let dir = perfy_testkit::TestDir::new("collector-v5");
    let data = dir.join("data");
    let mut child = Command::new(&exe)
        .arg("--console")
        .arg("--data-dir")
        .arg(&data)
        .args(if lossless { &["--lossless"][..] } else { &[] })
        .args(["--interval-s", "3600"])
        .args(["--duration-s", &(warmup + window + 30).to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the console host starts");
    std::thread::sleep(Duration::from_secs(warmup));
    let bytes0 = tree_bytes(&data);
    let handle = child.as_handle();
    let qpc_hz = perfy_win::clock::qpc_frequency() as f64;
    let (tsc0, qpc0) = (selfproc::tsc(), perfy_win::clock::qpc_now());
    let cycles0 = selfproc::cycle_time(handle).expect("cycles");
    let (k0, u0) = selfproc::cpu_times(handle).expect("times");
    let start = Instant::now();
    let mut per_second_cycles = Vec::new();
    let mut last = cycles0;
    let mut max_private = 0u64;
    let mut max_working_set = 0u64;
    for s in 1..=window {
        std::thread::sleep(Duration::from_secs(s).saturating_sub(start.elapsed()));
        let c = selfproc::cycle_time(handle).expect("cycles");
        per_second_cycles.push(c.saturating_sub(last) as f64);
        last = c;
        let m = selfproc::memory(handle).expect("memory");
        max_private = max_private.max(m.private_bytes);
        max_working_set = max_working_set.max(m.working_set);
    }
    let wall = start.elapsed().as_secs_f64();
    let bytes1 = tree_bytes(&data);
    let (tsc1, qpc1) = (selfproc::tsc(), perfy_win::clock::qpc_now());
    let (k1, u1) = selfproc::cpu_times(handle).expect("times");
    let still_running = child.try_wait().expect("try_wait").is_none();
    let _ = child.kill();
    let _ = child.wait();
    assert!(still_running, "the console host stopped during the window");
    let tsc_hz = (tsc1 - tsc0) as f64 * qpc_hz / (qpc1 - qpc0) as f64;
    let mut ms: Vec<f64> = per_second_cycles.iter().map(|c| c / tsc_hz * 1e3).collect();
    let mean = (last - cycles0) as f64 / tsc_hz * 1e3 / wall;
    let times_mean = ((k1 + u1) - (k0 + u0)) as f64 / 1e4 / wall;
    ms.sort_by(f64::total_cmp);
    let (p50, p95, max) = (percentile(&ms, 50), percentile(&ms, 95), ms[ms.len() - 1]);
    println!(
        "V5: {window} s window after {warmup} s warm-up, TSC {:.4} GHz; CPU mean {mean:.2} ms/s (GetProcessTimes \
         {times_mean:.2} ms/s), p50 {p50:.2}, p95 {p95:.2}, max {max:.2} ms/s; private bytes max {:.1} MB, working \
         set max {:.1} MB",
        tsc_hz / 1e9,
        max_private as f64 / 1e6,
        max_working_set as f64 / 1e6
    );
    let per_hour = bytes1.saturating_sub(bytes0) as f64 / wall * 3600.0;
    println!(
        "V5 data directory{}: {bytes0} bytes after the warm-up, {bytes1} after the window (traces {} bytes); \
         growth {:.1} MB/h, {:.2} GB in 7 days",
        if lossless { " (--lossless)" } else { "" },
        tree_bytes(&data.join("traces")),
        per_hour / 1e6,
        per_hour * 24.0 * 7.0 / 1e9
    );
    assert!(
        mean <= 15.0,
        "mean {mean:.2} ms/s above the budget (DEC-81)"
    );
    assert!(p95 <= 20.0, "p95 {p95:.2} ms/s above the budget");
    assert!(max_private < 100_000_000, "private bytes {max_private}");
}
