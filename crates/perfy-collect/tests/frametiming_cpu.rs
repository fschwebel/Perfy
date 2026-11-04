//! The collector's CPU for a frame capture at real pace (docs/dev/overhead.md section 5): the production
//! supervisor (reader threads, limits, 10 Hz poll), the production target check (this process is the target)
//! and, once per second as in the fast lane, the process provider then the frame provider, with
//! `perfy-fake-presentmon --fake paced` writing and flushing each row of a 60, 240 or 500 fps capture when it is
//! due. Measured: this process's CPU cycles (every thread: the readers, the supervisor and the sampling thread)
//! per second of wall time, less the process provider's own cycles (it samples with or without a capture). The
//! child's own CPU is not counted (another process).
//!
//! Slow tier. `PERFY_FRAME_CPU_S` (default 20) sets the window per rate, after 3 s of warm-up.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_collect::frametiming::check::SnapshotCheck;
use perfy_collect::frametiming::child::{self, Child, LaunchError, Launcher};
use perfy_collect::frametiming::provider::FrameProvider;
use perfy_collect::frametiming::supervisor::{FrameTiming, Limits, Target};
use perfy_collect::provider::{FrameWriter, Provider, TickCtx};
use perfy_collect::providers::process::ProcessProvider;
use perfy_model::time::{QpcInstant, Timestamp};
use perfy_win::selfproc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const FAKE: &str = env!("CARGO_BIN_EXE_perfy-fake-presentmon");

struct Paced {
    fps: u32,
    session: String,
}

impl Launcher for Paced {
    fn session(&self) -> &str {
        &self.session
    }

    fn launch(&mut self, pid: u32) -> Result<Child, LaunchError> {
        let me = perfy_win::token::process_user_sid().map_err(LaunchError::Spawn)?;
        let root = perfy_win::oscheck::system_root().map_err(LaunchError::Spawn)?;
        let mut args = child::arguments(pid, &self.session);
        args.extend([
            "--fake".to_owned(),
            "paced".to_owned(),
            "--fps".to_owned(),
            self.fps.to_string(),
        ]);
        child::spawn_unverified_for_tests(
            FAKE,
            &args,
            &format!("{root}\\System32"),
            &child::environment().map_err(LaunchError::Spawn)?,
            child::mitigation_policy(),
            &format!("O:{me}D:P(A;;FA;;;{me})"),
        )
        .map_err(LaunchError::Spawn)
    }
}

fn session(fps: u32) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    format!("perfy-test-{}-{fps}-{nanos:x}", std::process::id())
}

/// Mean and p95 of the process's CPU per wall second, ms/s, and the frames handed over per second.
fn measure(fps: u32, window: u64) -> (f64, f64, f64) {
    let target = Target {
        pid: std::process::id(),
        create_time: selfproc::creation_time(selfproc::current()).expect("own creation time"),
        session: perfy_win::session::current_session().expect("own session"),
    };
    let launcher = Paced {
        fps,
        session: session(fps),
    };
    let timing = Arc::new(
        FrameTiming::start(
            Box::new(launcher),
            Box::new(SnapshotCheck::new().expect("process reader")),
            Limits::default(),
        )
        .expect("the supervisor starts"),
    );
    timing.set_target(Some(target));
    let mut provider = FrameProvider::new(Arc::clone(&timing));
    let mut processes = ProcessProvider::new().expect("process provider");
    let qpc_hz = perfy_win::clock::qpc_frequency();
    let mut out = FrameWriter::new();
    // One fast-lane tick; returns the process provider's own cycles.
    let mut sample = || {
        let ctx = TickCtx {
            tick: Timestamp::from_secs(1),
            qpc: QpcInstant(perfy_win::clock::qpc_now()),
            qpc_frequency: qpc_hz,
        };
        let before = selfproc::thread_cycle_time().expect("cycles");
        out.clear();
        processes
            .sample(&ctx, &mut out)
            .expect("the process provider samples");
        let spent = selfproc::thread_cycle_time()
            .expect("cycles")
            .saturating_sub(before);
        out.clear();
        provider
            .sample(&ctx, &mut out)
            .expect("the provider samples");
        spent
    };
    let start = Instant::now();
    for s in 1..=3 {
        std::thread::sleep(Duration::from_secs(s).saturating_sub(start.elapsed()));
        let _ = sample();
    }
    let rows0 = timing.totals().parsed.rows;
    let (tsc0, qpc0) = (selfproc::tsc(), perfy_win::clock::qpc_now());
    let mut last = selfproc::cycle_time(selfproc::current()).expect("cycles");
    let mut per_second = Vec::new();
    let begin = Instant::now();
    for s in 1..=window {
        std::thread::sleep(Duration::from_secs(s).saturating_sub(begin.elapsed()));
        let excluded = sample();
        let c = selfproc::cycle_time(selfproc::current()).expect("cycles");
        per_second.push(c.saturating_sub(last).saturating_sub(excluded) as f64);
        last = c;
    }
    let (tsc1, qpc1) = (selfproc::tsc(), perfy_win::clock::qpc_now());
    let rows = timing.totals().parsed.rows - rows0;
    let report = timing.take();
    assert!(report.running, "the paced child runs: {:?}", report.problem);
    assert_eq!(report.totals.unconfirmed, 0, "the target passes the check");
    drop(provider);
    if let Ok(t) = Arc::try_unwrap(timing) {
        t.stop();
    }
    let tsc_hz = (tsc1 - tsc0) as f64 * qpc_hz as f64 / (qpc1 - qpc0) as f64;
    let mut ms: Vec<f64> = per_second.iter().map(|c| c / tsc_hz * 1000.0).collect();
    ms.sort_by(f64::total_cmp);
    let mean = ms.iter().sum::<f64>() / ms.len() as f64;
    let p95 = ms[(ms.len() * 95).div_ceil(100) - 1];
    (mean, p95, rows as f64 / window as f64)
}

#[test]
fn slow_frame_capture_cpu_at_real_pace() {
    let window = std::env::var("PERFY_FRAME_CPU_S")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20u64);
    println!("frame capture at real pace, {window} s per rate (this process, every thread)");
    for fps in [60, 240, 500] {
        let (mean, p95, rows) = measure(fps, window);
        println!("{fps:>4} fps: {mean:.3} ms/s mean, {p95:.3} ms/s p95, {rows:.1} rows/s parsed");
        assert!(
            rows > f64::from(fps) * 0.9,
            "{fps} fps: only {rows:.1} rows/s reached the parser"
        );
    }
}
