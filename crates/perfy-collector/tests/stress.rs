//! STRESS-Q and LOAD-TIMEOUT (BC-641), slow tier: under a full CPU and memory load the console host keeps
//! answering. Below normal, the query threads ran only through the scheduler's starvation boost and every
//! store query timed out (OCCT, 2026-10-10), even one minute of `cpu.busy`, while collection went on.
//!
//! The load is plain Rust: one busy thread per logical CPU at normal priority, each writing over its own
//! 64 MiB block, which keeps every CPU and the memory bus busy. This test is not run by the default profile
//! (`cargo nextest run --profile slow`), and only on a machine with nothing else running: it takes the whole
//! machine for a minute and a half.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::Host;
use perfy_ipc::client::Client;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{CatalogReply, ClientKind, Reply, Request, SeriesQuery};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long the load runs while the test measures.
const LOAD: Duration = Duration::from_secs(60);
/// Bytes each load thread writes over.
const BLOCK: usize = 64 << 20;
/// The window's own limit for opening the pipe, `Hello` and each request (`perfy` `REQUEST_TIMEOUT`).
const CLIENT_TIMEOUT: Duration = Duration::from_secs(8);
/// What each operation must stay within under load: well inside the window's limit and the server's 5 s
/// query timeout.
const BOUND: Duration = Duration::from_secs(3);

/// The first `cpu.busy` series of the catalogue, once the host has stored it.
fn cpu_busy(c: &mut Client) -> Option<SeriesId> {
    match c.request(Request::Catalog { epoch: 0 }, CLIENT_TIMEOUT) {
        Ok(Reply::Catalog(CatalogReply::Full { series, .. })) => series
            .iter()
            .find(|e| e.desc.key.metric.as_str() == "cpu.busy")
            .map(|e| e.id),
        _ => None,
    }
}

fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// One busy thread per logical CPU until `stop` is set.
fn load(stop: &Arc<AtomicBool>) -> Vec<std::thread::JoinHandle<u64>> {
    let threads = std::thread::available_parallelism().map_or(8, std::num::NonZero::get);
    (0..threads)
        .map(|i| {
            let stop = Arc::clone(stop);
            std::thread::spawn(move || {
                let mut block = vec![0u8; BLOCK];
                let mut x = u64::try_from(i).unwrap_or(0);
                let mut passes = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    for chunk in block.chunks_mut(64) {
                        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                        if let Some(b) = chunk.first_mut() {
                            *b = x.to_le_bytes()[7];
                        }
                    }
                    passes += 1;
                }
                std::hint::black_box(&block);
                passes
            })
        })
        .collect()
}

/// What one round measured: a fresh connection with `Hello`, a `Status`, and queries of the last minute and
/// the last hour of `cpu.busy`.
#[derive(Debug)]
struct Round {
    at: Duration,
    connect: Result<Duration, String>,
    status: Result<Duration, String>,
    minute: Result<Duration, String>,
    hour: Result<Duration, String>,
}

fn timed<T>(f: impl FnOnce() -> Result<T, String>) -> Result<Duration, String> {
    let t = Instant::now();
    f().map(|_| t.elapsed())
}

fn query(c: &mut Client, id: SeriesId, seconds: i64) -> Result<Duration, String> {
    let to = now_s();
    let q = SeriesQuery {
        ids: vec![id],
        from: Timestamp::from_secs(to.saturating_sub(seconds)),
        to: Timestamp::from_secs(to),
        px: 800,
    };
    timed(
        || match c.request(Request::QuerySeries(q), CLIENT_TIMEOUT) {
            Ok(Reply::SeriesData(_)) => Ok(()),
            other => Err(format!("{other:?}")),
        },
    )
}

fn round(host: &Host, id: SeriesId, at: Duration) -> Round {
    let started = Instant::now();
    let client = Client::connect(&host.name, &host.check(), ClientKind::Ui, CLIENT_TIMEOUT);
    let connect = started.elapsed();
    let mut c = match client {
        Ok(c) => c,
        Err(e) => {
            let e = format!("{e}");
            return Round {
                at,
                connect: Err(e.clone()),
                status: Err(e.clone()),
                minute: Err(e.clone()),
                hour: Err(e),
            };
        }
    };
    let status = timed(|| match c.request(Request::Status, CLIENT_TIMEOUT) {
        Ok(Reply::Status(_)) => Ok(()),
        other => Err(format!("{other:?}")),
    });
    Round {
        at,
        connect: Ok(connect),
        status,
        minute: query(&mut c, id, 60),
        hour: query(&mut c, id, 3600),
    }
}

fn within(r: &Result<Duration, String>) -> bool {
    r.as_ref().is_ok_and(|d| *d <= BOUND)
}

#[test]
fn slow_queries_and_connections_answer_under_full_cpu_and_memory_load() {
    let mut host = Host::start_native("stress-queries");
    let mut c = host.client();
    let deadline = Instant::now() + Duration::from_secs(60);
    let id = loop {
        if let Some(id) = cpu_busy(&mut c) {
            break id;
        }
        assert!(Instant::now() < deadline, "no cpu.busy series within 60 s");
        std::thread::sleep(Duration::from_millis(500));
    };
    drop(c);
    // A few seconds of data before the load.
    std::thread::sleep(Duration::from_secs(5));
    let stop = Arc::new(AtomicBool::new(false));
    let threads = load(&stop);
    let start = Instant::now();
    let mut rounds = Vec::new();
    while start.elapsed() < LOAD {
        rounds.push(round(&host, id, start.elapsed()));
        std::thread::sleep(Duration::from_secs(2));
    }
    stop.store(true, Ordering::Relaxed);
    let passes: u64 = threads.into_iter().map(|t| t.join().unwrap_or(0)).sum();
    host.stop();
    let late: Vec<String> = rounds
        .iter()
        .filter(|r| {
            !(within(&r.connect) && within(&r.status) && within(&r.minute) && within(&r.hour))
        })
        .map(|r| format!("at {} s: {r:?}", r.at.as_secs()))
        .collect();
    assert!(
        rounds.len() >= 10 && late.is_empty(),
        "{} of {} rounds over {BOUND:?} or failed (load passes {passes}): {late:#?}",
        late.len(),
        rounds.len()
    );
}
