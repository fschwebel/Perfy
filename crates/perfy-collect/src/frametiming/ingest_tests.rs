//! Frame ingestion through the collector's real path, without PresentMon: a deterministic synthetic PresentMon
//! stream in the captured file format of 2.5.1 and 2.6.0 (byte-order mark, UTF-16LE, CRLF, one row per read as a
//! child writing at its frame rate gives) goes through the reader loop ([`read_rows`]: decoder, parser, the
//! per-second collection under the lock), and once per simulated second the provider takes the rows
//! ([`FrameTiming::take`], with its target check) and reduces them ([`FrameProvider::sample`]).
//!
//! - `the_reduced_seconds_match_the_golden_records`: the provider's values of every simulated second at 60, 240
//!   and 500 fps, as f64 bits, against `tests/golden/frame-ingest.txt` (any change of parsing or reduction shows).
//! - `slow_frame_ingestion_cpu_per_simulated_second`: the same stream as fast as possible, with the production
//!   target check (a class-5 snapshot, the bench process as the target), measuring the bench thread's CPU cycles
//!   per simulated second (everything above runs on it) (docs/dev/overhead.md section 5).

use super::*;
use crate::frametiming::check::{CheckError, SnapshotCheck, TargetCheck};
use crate::frametiming::provider::{FrameProvider, SERIES, START_HOLD_TICKS};
use crate::provider::{FrameWriter, Provider, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::time::{QpcInstant, Timestamp};
use perfy_win::selfproc;
use std::fmt::Write as _;
use std::time::Duration;

const HEADER: &str = "Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,AllowsTearing,PresentMode,TimeInQPC,MsBetweenSimulationStart,MsBetweenPresents,MsBetweenDisplayChange,MsInPresentAPI,MsRenderPresentLatency,MsUntilDisplayed,CPUStartQPC,MsBetweenAppStart,MsCPUBusy,MsCPUWait,MsGPULatency,MsGPUTime,MsGPUBusy,MsGPUWait,MsAnimationError,AnimationTime,MsFlipDelay,MsAllInputToPhotonLatency,MsClickToPhotonLatency";

/// The simulated frame rates and duration.
const RATES: [u32; 3] = [60, 240, 500];
const SECONDS: usize = 60;

/// A check that confirms every target (the golden test does not depend on the machine's processes).
struct Pass;

impl TargetCheck for Pass {
    fn check(&mut self, _: &Target) -> Result<(), CheckError> {
        Ok(())
    }
}

/// xorshift64*: the same stream on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// One frame of PresentMon's default metrics (2.5.1 and 2.6.0) with `--qpc_time`: jittered intervals around the
/// rate, 1 % stutters, 2 % dropped frames, 10 % with an input latency, 5 % composed frames, 1 % of another process.
fn row(rng: &mut Rng, pid: u32, qpc: &mut u64, fps: u32) -> String {
    let base = 1000.0 / f64::from(fps);
    let mut interval = base * (0.8 + 0.4 * rng.unit());
    if rng.chance(0.01) {
        interval *= 4.0;
    }
    *qpc += (interval * 10_000.0) as u64;
    let pid = if rng.chance(0.01) { pid + 1 } else { pid };
    let tearing = rng.chance(0.9);
    let sync = if tearing { 0 } else { 1 };
    let mode = if rng.chance(0.05) {
        "Composed: Flip"
    } else {
        "Hardware: Independent Flip"
    };
    let busy = interval * (0.3 + 0.4 * rng.unit());
    let wait = interval - busy;
    let gpu = interval * (0.5 + 0.4 * rng.unit());
    let dropped = rng.chance(0.02);
    let display = if dropped {
        "NA".to_owned()
    } else {
        format!("{:.14}", interval * (0.9 + 0.2 * rng.unit()))
    };
    let until = if dropped {
        "NA".to_owned()
    } else {
        format!("{:.4}", interval * (1.0 + rng.unit()))
    };
    let gpu_busy = if rng.chance(0.01) {
        "NA".to_owned()
    } else {
        format!("{gpu:.4}")
    };
    let input = if rng.chance(0.1) {
        format!("{:.4}", 2.0 * interval + 5.0 * rng.unit())
    } else {
        "NA".to_owned()
    };
    let q = *qpc;
    let in_present = 0.1 + 0.2 * rng.unit();
    format!(
        "game.exe,{pid},0x24B43E1EC38,DXGI,{sync},0,{},{mode},{q},NA,{interval:.14},{display},{in_present:.14},\
         {:.14},{until},{},{:.4},{busy:.4},{wait:.4},{:.4},{:.4},{gpu_busy},{:.4},NA,{:.4},NA,{input},NA\r\n",
        u8::from(tearing),
        busy + in_present,
        q.saturating_sub(20_000),
        interval,
        0.5 * rng.unit(),
        gpu,
        (interval - gpu).max(0.0),
        f64::from(u32::try_from(q % 1_000_000).unwrap_or(0)) / 100.0,
    )
}

/// The stream of one rate: the byte-order mark and header, then `SECONDS` seconds of `fps` rows, each row one
/// read (UTF-16LE).
fn stream(fps: u32, pid: u32) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ u64::from(fps));
    let mut qpc = 1_000_000_000u64;
    let mut head = vec![0xFF, 0xFE];
    head.extend(utf16(&format!("{HEADER}\r\n")));
    let rows = (0..SECONDS * fps as usize)
        .map(|_| utf16(&row(&mut rng, pid, &mut qpc, fps)))
        .collect();
    (head, rows)
}

/// A capture of `target` that never started a child: the reader loop and the provider run on the calling
/// thread (no supervisor thread, no limits).
fn capture(target: Target, check: Box<dyn TargetCheck>) -> Arc<FrameTiming> {
    capture_hooked(target, check, None)
}

/// [`capture`] with the output reader's [`RowsHook`].
fn capture_hooked(
    target: Target,
    check: Box<dyn TargetCheck>,
    rows_hook: Option<RowsHook>,
) -> Arc<FrameTiming> {
    Arc::new(FrameTiming {
        shared: Arc::new(Shared {
            inner: Mutex::new(Inner {
                desired: Some(target),
                running: Some(target),
                rows_of: Some(target),
                ..Inner::default()
            }),
            wake: Condvar::new(),
            window_bytes: AtomicU64::new(0),
            check: Mutex::new(check),
            rows_hook,
        }),
        thread: None,
    })
}

/// Feeds the stream of `fps` through the reader loop; after each simulated second's rows, calls `tick` (the
/// providers that sample before the frame provider in the fast lane), then the provider, then `second` with the
/// second's index and the provider's values. Returns the totals.
fn run(
    fps: u32,
    (head, rows): &(Vec<u8>, Vec<Vec<u8>>),
    target: Target,
    check: Box<dyn TargetCheck>,
    mut tick: impl FnMut(),
    mut second: impl FnMut(usize, &FrameWriter),
) -> Totals {
    let timing = capture(target, check);
    let mut provider = FrameProvider::new(Arc::clone(&timing));
    let ctx = TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(0),
        qpc_frequency: perfy_win::clock::qpc_frequency(),
    };
    let per_second = fps as usize;
    let mut header_sent = false;
    let mut i = 0usize;
    let mut out = FrameWriter::new();
    read_rows(&timing.shared, target.pid, Duration::ZERO, |buf| {
        if !header_sent {
            header_sent = true;
            return give(buf, head);
        }
        // A whole second read: the provider samples it before the next second's first row (or the end).
        if i > 0 && i.is_multiple_of(per_second) {
            tick();
            out.clear();
            provider
                .sample(&ctx, &mut out)
                .expect("the provider samples");
            second(i / per_second - 1, &out);
        }
        match rows.get(i) {
            Some(r) => {
                i += 1;
                give(buf, r)
            }
            None => 0,
        }
    });
    timing.totals()
}

/// Copies one read into the reader's buffer.
fn give(buf: &mut [u8], bytes: &[u8]) -> usize {
    let n = bytes.len().min(buf.len());
    buf[..n].copy_from_slice(&bytes[..n]);
    n
}

/// The provider's values, by metric name, as f64 bits (the capture's own CPU use is left out: it is measured).
fn record(fps: u32, s: usize, w: &FrameWriter) -> String {
    let mut line = format!("{fps} fps s{s:02}:");
    for (i, v, flags) in w.entries() {
        let name = SERIES.get(*i).copied().unwrap_or("?");
        if name == "frame.capture.cpu" {
            continue;
        }
        let _ = match v {
            Some(v) => write!(line, " {name}={:016x}", v.to_bits()),
            None => write!(line, " {name}=none/{flags:?}"),
        };
    }
    line
}

fn bench_target() -> Target {
    Target {
        pid: std::process::id(),
        create_time: selfproc::creation_time(selfproc::current()).expect("own creation time"),
        session: perfy_win::session::current_session().expect("own session"),
    }
}

#[test]
fn the_reduced_seconds_match_the_golden_records() {
    let target = Target {
        pid: 4242,
        create_time: 1,
        session: 1,
    };
    let mut text = String::new();
    for fps in RATES {
        let mut n = 0;
        let totals = run(
            fps,
            &stream(fps, target.pid),
            target,
            Box::new(Pass),
            || {},
            |s, w| {
                n += 1;
                text.push_str(&record(fps, s, w));
                text.push('\n');
            },
        );
        assert_eq!(n, SECONDS, "{fps} fps");
        let p = totals.parsed;
        let _ = writeln!(
            text,
            "{fps} fps totals: rows {} columns {} values {} overlong {} headers_refused {} bytes {} foreign {} \
             overflow {} unconfirmed {}",
            p.rows,
            p.columns,
            p.values,
            p.overlong,
            p.headers_refused,
            p.bytes,
            totals.foreign,
            totals.overflow,
            totals.unconfirmed
        );
    }
    perfy_testkit::golden::assert_text(
        std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/golden/frame-ingest.txt"
        )),
        &text,
    );
}

/// How the bench confirms the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    /// No check ([`Pass`]): parsing, collection and reduction only.
    None,
    /// The production check without a process provider: a class-5 snapshot of its own at every handover.
    Own,
    /// The production check with the process provider sampled before each handover, as in the fast lane: the
    /// provider's sighting confirms the rows. The provider's own cycles are not counted (it samples anyway).
    Shared,
}

/// CPU of this thread (cycles over the calibrated TSC frequency), ms, per simulated second: mean, p95, max.
fn measure(fps: u32, how: Check, tsc_hz: f64) -> (f64, f64, f64) {
    let target = bench_target();
    let input = stream(fps, target.pid);
    let check: Box<dyn TargetCheck> = match how {
        Check::None => Box::new(Pass),
        Check::Own | Check::Shared => Box::new(SnapshotCheck::new().expect("process reader")),
    };
    let mut processes = (how == Check::Shared).then(|| {
        crate::frametiming::check::watch(Some(target.pid));
        crate::providers::process::ProcessProvider::new().expect("process provider")
    });
    let ctx = TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(0),
        qpc_frequency: perfy_win::clock::qpc_frequency(),
    };
    let excluded = std::cell::Cell::new(0u64);
    let mut per_second = Vec::with_capacity(SECONDS);
    let mut last = selfproc::thread_cycle_time().expect("cycles");
    let totals = run(
        fps,
        &input,
        target,
        check,
        || {
            if let Some(p) = &mut processes {
                let before = selfproc::thread_cycle_time().expect("cycles");
                p.sample(&ctx, &mut FrameWriter::new())
                    .expect("the process provider samples");
                let spent = selfproc::thread_cycle_time()
                    .expect("cycles")
                    .saturating_sub(before);
                excluded.set(excluded.get() + spent);
            }
        },
        |_, _| {
            let now = selfproc::thread_cycle_time().expect("cycles");
            let spent = now.saturating_sub(last).saturating_sub(excluded.take());
            per_second.push(spent as f64 / tsc_hz * 1000.0);
            last = now;
        },
    );
    crate::frametiming::check::unwatch(target.pid);
    assert_eq!(per_second.len(), SECONDS);
    assert_eq!(totals.unconfirmed, 0, "the bench process passes the check");
    per_second.sort_by(f64::total_cmp);
    let mean = per_second.iter().sum::<f64>() / per_second.len() as f64;
    let p95 = per_second[(per_second.len() * 95).div_ceil(100) - 1];
    (mean, p95, per_second[per_second.len() - 1])
}

/// TSC ticks per second, against QPC over 300 ms.
fn tsc_hz() -> f64 {
    let qpc_hz = perfy_win::clock::qpc_frequency() as f64;
    let (t0, q0) = (selfproc::tsc(), perfy_win::clock::qpc_now());
    std::thread::sleep(std::time::Duration::from_millis(300));
    let (t1, q1) = (selfproc::tsc(), perfy_win::clock::qpc_now());
    (t1 - t0) as f64 * qpc_hz / (q1 - q0) as f64
}

#[test]
fn slow_frame_ingestion_cpu_per_simulated_second() {
    let hz = tsc_hz();
    println!(
        "frame ingestion, {SECONDS} simulated seconds per rate, one row per read, TSC {:.4} GHz \
         (ms of CPU per simulated second: mean, p95, max)",
        hz / 1e9
    );
    for fps in RATES {
        // Warm-up (page faults of the first run, the snapshot reader's buffer).
        let _ = measure(fps, Check::None, hz);
        let mut line = format!("{fps:>4} fps:");
        for how in [Check::Shared, Check::Own, Check::None] {
            let (mean, p95, max) = measure(fps, how, hz);
            line.push_str(&format!(" {how:?} {mean:.3} / {p95:.3} / {max:.3};"));
        }
        println!("{line}");
    }
}

/// Confirms every target up to the QPC time the test sets.
struct Until(Arc<AtomicU64>);

impl TargetCheck for Until {
    fn check(&mut self, _: &Target) -> Result<(), CheckError> {
        Ok(())
    }

    fn confirm(&mut self, _: &Target, _: u64) -> Result<u64, CheckError> {
        Ok(self.0.load(Ordering::Relaxed))
    }
}

/// SG4-F02 with the process provider's snapshot: the rows read after the confirming snapshot are handed over at
/// the next handover, not dropped and not handed over unconfirmed.
#[test]
fn rows_read_after_the_confirming_snapshot_wait_for_the_next_handover() {
    let target = Target {
        pid: 4242,
        create_time: 1,
        session: 1,
    };
    let (head, rows) = stream(60, target.pid);
    let until = Arc::new(AtomicU64::new(0));
    let timing = capture(target, Box::new(Until(Arc::clone(&until))));
    let feed = |batch: &[Vec<u8>]| {
        let mut reads = std::iter::once(&head).chain(batch);
        read_rows(&timing.shared, target.pid, Duration::ZERO, |buf| {
            reads.next().map_or(0, |r| give(buf, r))
        });
        let t = timing.totals();
        t.parsed.rows - t.foreign
    };
    let first = feed(&rows[..30]);
    until.store(perfy_win::clock::qpc_now(), Ordering::Relaxed);
    let both = feed(&rows[30..50]);
    let r = timing.take();
    assert_eq!(
        r.rows.len() as u64,
        first,
        "the rows read before the snapshot"
    );
    until.store(u64::MAX, Ordering::Relaxed);
    let r = timing.take();
    assert_eq!(
        r.rows.len() as u64,
        both - first,
        "the later rows, one handover later"
    );
    assert_eq!(r.totals.unconfirmed, 0);
}

/// Item 600: the rows hook signals each read that left rows of the target pending, and no read of the header or
/// of another process's rows alone.
#[test]
fn the_rows_hook_signals_each_read_that_leaves_rows_of_the_target_pending() {
    let target = Target {
        pid: 4242,
        create_time: 1,
        session: 1,
    };
    let (head, rows) = stream(60, target.pid);
    let (_, foreign) = stream(60, 4343);
    let signals = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&signals);
    let timing = capture_hooked(
        target,
        Box::new(Pass),
        Some(Box::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        })),
    );
    // Header, two foreign reads, three of the target, one foreign.
    let mut reads = std::iter::once(&head)
        .chain(&foreign[..2])
        .chain(&rows[..3])
        .chain(&foreign[2..3]);
    read_rows(&timing.shared, target.pid, Duration::ZERO, |buf| {
        reads.next().map_or(0, |r| give(buf, r))
    });
    assert_eq!(signals.load(Ordering::Relaxed), 3, "{:?}", timing.totals());
}

#[test]
fn a_short_read_waits_the_pause_and_a_full_one_does_not() {
    let pause = Duration::from_millis(50);
    assert_eq!(pause_after(100, READ_CHUNK, pause), Some(pause));
    assert_eq!(pause_after(READ_CHUNK, READ_CHUNK, pause), None);
    assert_eq!(pause_after(1, READ_CHUNK, Duration::ZERO), None);
    // Through the reader loop: three short reads are at least two pauses apart.
    let target = Target {
        pid: 4242,
        create_time: 1,
        session: 1,
    };
    let (head, rows) = stream(60, target.pid);
    let timing = capture(target, Box::new(Pass));
    let mut reads = std::iter::once(&head).chain(&rows[..2]);
    let start = std::time::Instant::now();
    read_rows(&timing.shared, target.pid, pause, |buf| {
        reads.next().map_or(0, |r| give(buf, r))
    });
    assert!(start.elapsed() >= 3 * pause, "{:?}", start.elapsed());
}

/// A check that runs `between` once inside its confirmation (between `take`'s two looks at the shared state) and
/// then confirms everything.
struct Interleave(Between);

/// The action an [`Interleave`] check runs once.
type Between = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

impl TargetCheck for Interleave {
    fn check(&mut self, _: &Target) -> Result<(), CheckError> {
        Ok(())
    }

    fn confirm(&mut self, _: &Target, _: u64) -> Result<u64, CheckError> {
        let between = self.0.lock().expect("interleave").take();
        if let Some(f) = between {
            f();
        }
        Ok(u64::MAX)
    }
}

/// SG4-F02: rows of a child started for another target while `take` checked the previous one are not handed over
/// on that check; the next `take` checks them for their own target.
#[test]
fn rows_of_a_new_target_are_not_handed_over_on_the_previous_targets_check() {
    let a = Target {
        pid: 4242,
        create_time: 1,
        session: 1,
    };
    let b = Target {
        pid: 4343,
        create_time: 2,
        session: 1,
    };
    let between: Between = Arc::new(Mutex::new(None));
    let timing = capture(a, Box::new(Interleave(Arc::clone(&between))));
    let (head, rows) = stream(60, a.pid);
    let mut reads = std::iter::once(&head).chain(&rows[..5]);
    read_rows(&timing.shared, a.pid, Duration::ZERO, |buf| {
        reads.next().map_or(0, |r| give(buf, r))
    });
    let shared = Arc::downgrade(&timing.shared);
    *between.lock().expect("interleave") = Some(Box::new(move || {
        // What `adopt` does for a new target, then one row of it.
        let s = shared.upgrade().expect("capture");
        let mut g = lock(&s);
        g.running = Some(b);
        g.rows_of = Some(b);
        g.second.take();
        let row = crate::frametiming::csv::Row {
            pid: b.pid,
            sync_interval: 0,
            allows_tearing: true,
            present_mode: crate::frametiming::csv::PresentMode::HardwareIndependentFlip,
            qpc: 1,
            between_presents_ms: 10.0,
            between_display_ms: Some(10.0),
            until_displayed_ms: Some(12.0),
            cpu_busy_ms: 4.0,
            cpu_wait_ms: 6.0,
            gpu_busy_ms: Some(8.0),
            input_latency_ms: None,
        };
        g.second.add(row, perfy_win::clock::qpc_now());
    }));
    let r = timing.take();
    assert!(
        r.rows.is_empty(),
        "{} rows handed over on A's check",
        r.rows.len()
    );
    let r = timing.take();
    assert_eq!(r.rows.len(), 1, "B's row, on B's own check");
    assert_eq!(r.rows[0].pid, b.pid);
}

/// Item 461 (review 447, D2-02): the rows of a capture's last second that reach the hand-over after its child
/// stopped are dropped and counted, and the provider writes the count in that second (before: the provider had no
/// target to write them with and dropped them without a count); the rows a capture leaves when the next starts
/// are counted too.
#[test]
fn rows_of_a_capture_that_stopped_are_dropped_and_counted() {
    let a = Target {
        pid: 4242,
        create_time: 1,
        session: 1,
    };
    let timing = capture(a, Box::new(Pass));
    let mut provider = FrameProvider::new(Arc::clone(&timing));
    let (head, rows) = stream(60, a.pid);
    let mut reads = std::iter::once(&head).chain(&rows[..5]);
    read_rows(&timing.shared, a.pid, Duration::ZERO, |buf| {
        reads.next().map_or(0, |r| give(buf, r))
    });
    // The child stopped (a game switch): no capture runs.
    lock(&timing.shared).running = None;
    let ctx = TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(0),
        qpc_frequency: perfy_win::clock::qpc_frequency(),
    };
    let mut out = FrameWriter::new();
    provider
        .sample(&ctx, &mut out)
        .expect("the provider samples");
    let written: Vec<(&str, Option<f64>)> = out
        .entries()
        .iter()
        .map(|(i, v, _)| (SERIES.get(*i).copied().unwrap_or("?"), *v))
        .collect();
    assert_eq!(written, [("frame.capture.rejected", Some(5.0))]);
    assert_eq!(timing.totals().after_stop, 5);
    // Rows still waiting when the next capture starts are counted as well.
    let mut reads = std::iter::once(&head).chain(&rows[5..8]);
    lock(&timing.shared).running = Some(a);
    read_rows(&timing.shared, a.pid, Duration::ZERO, |buf| {
        reads.next().map_or(0, |r| give(buf, r))
    });
    lock(&timing.shared).discard_pending();
    assert_eq!(timing.totals().after_stop, 8);
}

/// One fast-lane tick of [`ticks`]: the stream rows read before it, and whether a new child started before
/// those reads (the supervisor's `adopt`: the start count goes up and the pending rows are discarded).
#[derive(Clone, Copy)]
struct Tick {
    rows: usize,
    restart: bool,
}

const fn rows(rows: usize) -> Tick {
    Tick {
        rows,
        restart: false,
    }
}

const EMPTY: Tick = rows(0);

/// A tick in which no row arrives, after a new child started.
const RESTART: Tick = Tick {
    rows: 0,
    restart: true,
};

/// What the provider wrote in one tick, by metric name (the capture's own CPU use is left out: it is measured).
type Written = Vec<(&'static str, Option<f64>, SampleFlags)>;

/// Feeds the synthetic 60 fps stream through the reader loop in the bursts of `schedule` and samples the
/// provider once per tick; returns what it wrote in each tick.
fn ticks(schedule: &[Tick]) -> Vec<Written> {
    let target = Target {
        pid: 4242,
        create_time: 1,
        session: 1,
    };
    let (head, stream_rows) = stream(60, target.pid);
    let timing = capture(target, Box::new(Pass));
    let mut provider = FrameProvider::new(Arc::clone(&timing));
    let ctx = TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(0),
        qpc_frequency: perfy_win::clock::qpc_frequency(),
    };
    let ends: Vec<usize> = schedule
        .iter()
        .scan(0, |end, t| {
            *end += t.rows;
            Some(*end)
        })
        .collect();
    let mut written = Vec::new();
    let mut header_sent = false;
    let mut tick = 0usize;
    let mut restarted = 0usize;
    let mut next = 0usize;
    let mut out = FrameWriter::new();
    read_rows(&timing.shared, target.pid, Duration::ZERO, |buf| {
        if !header_sent {
            header_sent = true;
            return give(buf, &head);
        }
        while let (Some(t), Some(&end)) = (schedule.get(tick), ends.get(tick)) {
            if t.restart && restarted <= tick {
                restarted = tick + 1;
                let mut g = lock(&timing.shared);
                g.totals.starts += 1;
                g.second.take();
            }
            if next < end {
                break;
            }
            out.clear();
            provider
                .sample(&ctx, &mut out)
                .expect("the provider samples");
            written.push(
                out.entries()
                    .iter()
                    .map(|(i, v, f)| (SERIES.get(*i).copied().unwrap_or("?"), *v, *f))
                    .filter(|(name, _, _)| *name != "frame.capture.cpu")
                    .collect(),
            );
            tick += 1;
        }
        match (schedule.get(tick), stream_rows.get(next)) {
            (Some(_), Some(r)) => {
                next += 1;
                give(buf, r)
            }
            _ => 0,
        }
    });
    assert_eq!(written.len(), schedule.len(), "every tick sampled");
    written
}

/// `frame.fps` of each tick: `Some(value)`, or `None` for no value (then flagged STALE).
fn fps_of(written: &[Written]) -> Vec<Option<f64>> {
    written
        .iter()
        .map(|w| {
            let (_, v, flags) = w
                .iter()
                .find(|(name, _, _)| *name == "frame.fps")
                .copied()
                .expect("frame.fps written in every tick of a running capture");
            assert_eq!(
                flags,
                if v.is_some() {
                    SampleFlags::NONE
                } else {
                    SampleFlags::STALE
                },
                "{w:?}"
            );
            v
        })
        .collect()
}

/// About 60 fps (the synthetic stream's intervals are jittered by ±20 % with 1 % stutters).
fn sixty(v: Option<f64>) -> bool {
    v.is_some_and(|f| (50.0..=70.0).contains(&f))
}

/// FPS-GAP, BC-2733: PresentMon's redirected output arrives in bursts (sensors.md §8: 0-112 rows per second at a
/// steady 60 fps). A tick that falls between two bursts reads no row although the game presented about 60 frames
/// in that second; the next tick reads about two seconds of rows. That second has no value, never 0
/// (0.1.760: five single 0 s in 13 min of a game at a 60 fps cap). Failed before the fix: `Some(0.0)`.
#[test]
fn a_tick_between_two_output_bursts_of_a_steady_game_writes_no_zero_rate() {
    let fps = fps_of(&ticks(&[rows(60), EMPTY, rows(120), rows(60)]));
    assert!(sixty(fps[0]) && sixty(fps[2]) && sixty(fps[3]), "{fps:?}");
    assert_eq!(fps[1], None, "{fps:?}");
}

/// A real stall of 2 s (or a capture whose output stops): the first empty tick is held, the second one reads 0.
#[test]
fn a_two_second_stall_reads_no_value_then_zero() {
    let fps = fps_of(&ticks(&[rows(60), EMPTY, EMPTY, rows(60)]));
    assert_eq!(fps[1..3], [None, Some(0.0)], "{fps:?}");
    assert!(sixty(fps[3]), "{fps:?}");
}

/// The game exits (the export's 09:44:02-04): no value, then 0 for every further empty tick.
#[test]
fn a_game_that_stops_presenting_reads_no_value_then_zero() {
    let fps = fps_of(&ticks(&[rows(60), rows(60), EMPTY, EMPTY, EMPTY, EMPTY]));
    assert_eq!(fps[2..], [None, Some(0.0), Some(0.0), Some(0.0)], "{fps:?}");
}

/// The start-up allowance is bounded: a child whose PresentMon writes no row reads no value for
/// `START_HOLD_TICKS` ticks, then 0; first frames within the allowance read their rate.
#[test]
fn the_start_up_allowance_is_bounded_then_reads_zero() {
    let never = fps_of(&ticks(&[EMPTY; 6]));
    let hold = START_HOLD_TICKS as usize;
    assert!(never[..hold].iter().all(Option::is_none), "{never:?}");
    assert!(never[hold..].iter().all(|v| *v == Some(0.0)), "{never:?}");
    let late = fps_of(&ticks(&[EMPTY, EMPTY, rows(60), rows(60)]));
    assert_eq!(late[..2], [None, None], "{late:?}");
    assert!(sixty(late[2]) && sixty(late[3]), "{late:?}");
}

/// A restart mid-capture (the child ended and a new one started for the same target) gets the start-up
/// allowance again, not the one-tick hold of the child before it.
#[test]
fn a_restart_mid_capture_gets_the_start_up_allowance_again() {
    let mut schedule = vec![rows(60), rows(60), RESTART];
    schedule.extend([EMPTY; 4]);
    let fps = fps_of(&ticks(&schedule));
    let hold = START_HOLD_TICKS as usize;
    assert!(fps[2..2 + hold].iter().all(Option::is_none), "{fps:?}");
    assert!(fps[2 + hold..].iter().all(|v| *v == Some(0.0)), "{fps:?}");
}

/// A held tick writes no other frame value: only the target's PID, the rejected rows and `frame.fps` without a
/// value (flagged STALE).
#[test]
fn a_held_tick_invents_no_frame_value() {
    let written = ticks(&[rows(60), EMPTY]);
    let held: Vec<_> = written[1].iter().map(|(name, v, _)| (*name, *v)).collect();
    assert_eq!(
        held,
        [
            ("frame.pid", Some(4242.0)),
            ("frame.capture.rejected", Some(0.0)),
            ("frame.fps", None),
        ],
        "{:?}",
        written[1]
    );
    assert!(
        written[0].len() > held.len(),
        "the tick with frames writes their values: {:?}",
        written[0]
    );
}
