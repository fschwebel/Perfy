//! Item 506: the decoded blocks a connection keeps for its `QuerySeries` requests. Through the handler: the export's
//! windows of a compacted day decode it once per series, and the answers equal those of reads that keep nothing.
//! Through the pipe: the same decodes through the session's blocks; answers equal fresh ones across a compaction, a
//! seal and retention between requests; the blocks are dropped when the connection ends and once it has been idle,
//! and at most `kept_connections` connections keep some. Without a pipe: the bounds of `Held` and `Holders`, the
//! blocks' life counted from the last request that read sealed blocks, and the place given back by a request that
//! keeps nothing.

use super::super::ring::LiveRing;
use super::super::tests::{client, start};
use super::super::{Limits, handlers};
use super::*;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_store::db::{Access, open};
use perfy_store::jobs::JobPolicy;
use perfy_store::shared_open::SharedOpenBlock;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use perfy_wire::ui::{Reply, Request, SeriesData, SeriesQuery};
use std::path::Path;

const WAIT: Duration = Duration::from_secs(5);
/// A UTC midnight (2026-10-04).
const T0: i64 = 1_791_158_400;
const DAY: i64 = 86_400;
const WINDOW: i64 = 7_200;
/// The group's sampling period, s: sealed in 4 h blocks, compacted into one block per day by the daily job.
const PERIOD: i64 = 1;
/// Series of the store.
const SERIES: u32 = 4;

/// A writer on a new store in `dir` with [`SERIES`] series in one group sampled every [`PERIOD`] s, staged every hour
/// of ticks.
fn writer(dir: &TestDir) -> (Writer, Vec<SeriesId>) {
    let db = dir.join("perfy.db");
    let policy = StagePolicy {
        interval_us: 3_600_000_000,
        max_pending_samples: 1 << 20,
        ..StagePolicy::default()
    };
    let mut w =
        Writer::resume(open(&db, Access::ReadWrite).expect("open"), policy).expect("writer");
    crate::analytics::tests::no_flush(&w);
    w.register_group(GroupId(1), "1s", PERIOD * 1_000_000)
        .expect("group");
    let ids = (0..SERIES)
        .map(|i| {
            let desc = SeriesDesc {
                key: SeriesKey {
                    metric: MetricName::new(&format!("test.s{i}")).expect("metric"),
                    entity: EntityKey::system(),
                    source: SourceName::new("synthetic").expect("source"),
                },
                unit: Unit::Count,
                kind: SeriesKind::Gauge,
                resolution: Resolution::new(1.0).expect("lsb"),
                counter_bits: None,
            };
            w.register_series(&desc, GroupId(1), Timestamp::from_secs(T0))
                .expect("series")
        })
        .collect();
    (w, ids)
}

/// Frames of every series over `[from, to)` (s since [`T0`]), staged: series `k` holds a walk of its own, and every
/// thirteenth sample of series 1 is invalid.
fn fill(w: &mut Writer, ids: &[SeriesId], from: i64, to: i64) {
    let mut t = from;
    while t < to {
        let samples = ids
            .iter()
            .zip(0i64..)
            .map(|(id, k)| {
                let n = t / PERIOD;
                let value = (k != 1 || n % 13 != 0).then(|| ((n * (k + 1)) % 97) as f64);
                (
                    *id,
                    Sample {
                        value,
                        flags: SampleFlags::NONE,
                    },
                )
            })
            .collect();
        w.accept(&GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_secs(T0 + t),
            samples,
        })
        .expect("accept");
        t += PERIOD;
    }
    w.stage().expect("stage");
}

/// The export's request for the 2 h window that starts `from` s after [`T0`], one column per second.
fn window(ids: &[SeriesId], from: i64) -> SeriesQuery {
    SeriesQuery {
        ids: ids.to_vec(),
        from: Timestamp::from_secs(T0 + from),
        to: Timestamp::from_secs(T0 + from + WINDOW),
        px: u16::try_from(WINDOW).expect("columns"),
    }
}

/// The answer of a request that keeps nothing, on readers' state of its own.
fn fresh(db: &Path, q: &SeriesQuery) -> SeriesData {
    let shared = Arc::new(SharedOpenBlock::new());
    handlers::query_series(db, &shared, q, None).expect("fresh answer")
}

/// The answer of `q` over the pipe.
fn asked(c: &mut perfy_ipc::client::Client, q: &SeriesQuery) -> SeriesData {
    match c
        .request(Request::QuerySeries(q.clone()), WAIT)
        .expect("answer")
    {
        Reply::SeriesData(data) => data,
        other => panic!("{other:?}"),
    }
}

/// Waits up to 20 s for `holders` to count `n`; the count reached.
fn count_reaches(holders: &Holders, n: usize) -> usize {
    let start = Instant::now();
    while holders.count() != n && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(20));
    }
    holders.count()
}

/// The export's twelve 2 h windows of a compacted day decode its ticks once and each series' chunk once through kept
/// blocks, where reads that keep nothing decode both for every series and window; every answer equals the answer of
/// a read that keeps nothing.
#[test]
fn the_windows_of_a_compacted_day_decode_its_blocks_once() {
    let dir = TestDir::new("kept-reads-windows");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, DAY + 600);
    w.run_daily(Timestamp::from_secs(T0 + DAY + 600), &JobPolicy::default())
        .expect("daily job");
    let shared = Arc::new(SharedOpenBlock::new());
    let mut kept = DecodedBlocks::new(KEPT_BYTES);
    let mut nothing_kept = DecodedBlocks::new(0);
    let mut same = true;
    for k in 0..12 {
        let q = window(&ids, k * WINDOW);
        let through_kept =
            handlers::query_series(&db, &shared, &q, Some(&mut kept)).expect("answer");
        let counted =
            handlers::query_series(&db, &shared, &q, Some(&mut nothing_kept)).expect("answer");
        let expected = fresh(&db, &q);
        same &= through_kept == expected && counted == expected;
    }
    let series = u64::from(SERIES);
    assert_eq!(
        (same, kept.decodes(), nothing_kept.decodes()),
        (true, 1 + series, 12 * 2 * series)
    );
}

/// Over the pipe, one connection's requests for the export's twelve 2 h windows of a compacted day, each in two
/// requests of half the series, decode the day's ticks once and each series' chunk once through the blocks the session
/// keeps, and answer as fresh reads do.
#[test]
fn os_a_connections_windows_of_a_compacted_day_decode_each_blob_once() {
    let dir = TestDir::new("kept-reads-pipe-decodes");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, DAY + 600);
    w.run_daily(Timestamp::from_secs(T0 + DAY + 600), &JobPolicy::default())
        .expect("daily job");
    let (server, name) = start(Limits::default(), LiveRing::default(), db.clone());
    let mut c = client(&name);
    let mut same = true;
    for k in 0..12 {
        for half in [&ids[..2], &ids[2..]] {
            let q = window(half, k * WINDOW);
            same &= asked(&mut c, &q) == fresh(&db, &q);
        }
    }
    let decodes = server.ctx.kept.decodes();
    server.stop();
    assert_eq!((same, decodes), (true, 1 + u64::from(SERIES)));
}

/// A connection's answers through its kept blocks equal fresh answers while the store changes between its requests:
/// the export's windows of a day of 4 h blocks with the daily job compacting the day after the first two windows (the
/// day block starts where the kept 00:00 block did, with other bytes), the windows of the next day across a seal and
/// into the open block, then the first day again once retention deleted its raw data (answered from the minute
/// rollups). Every request reads through the connection's blocks, which it keeps while it is open and drops when it
/// ends.
#[test]
fn os_answers_through_kept_blocks_equal_fresh_ones_as_the_store_changes() {
    let dir = TestDir::new("kept-reads-pipe");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, DAY + 3 * 3_600);
    let (server, name) = start(Limits::default(), LiveRing::default(), db.clone());
    let mut c = client(&name);
    let halves = [&ids[..2], &ids[2..]];
    let mut differ = Vec::new();
    let mut ask = |c: &mut perfy_ipc::client::Client, from: i64| {
        for half in halves {
            let q = window(half, from);
            if asked(c, &q) != fresh(&db, &q) {
                differ.push(from);
            }
        }
    };
    for k in 0..12 {
        if k == 2 {
            w.run_daily(
                Timestamp::from_secs(T0 + DAY + 3 * 3_600),
                &JobPolicy::default(),
            )
            .expect("daily job");
        }
        ask(&mut c, k * WINDOW);
    }
    let held = server.ctx.kept.count();
    for k in 0..4 {
        if k == 2 {
            // The 04:00 block of the second day is sealed.
            fill(&mut w, &ids, DAY + 3 * 3_600, DAY + 5 * 3_600);
        }
        ask(&mut c, DAY + k * WINDOW);
    }
    let policy = JobPolicy {
        raw_days: Some(0),
        ..JobPolicy::default()
    };
    w.run_daily(Timestamp::from_secs(T0 + DAY + 5 * 3_600), &policy)
        .expect("retention");
    for k in 0..12 {
        ask(&mut c, k * WINDOW);
    }
    drop(c);
    let after = count_reaches(&server.ctx.kept, 0);
    let lent = server.ctx.kept.lent();
    server.stop();
    // Two requests per window: 12 windows, 4, then 12 again.
    assert_eq!(
        (differ, held, after, lent),
        (Vec::<i64>::new(), 1, 0, 2 * 28)
    );
}

/// A connection drops its kept blocks `kept_idle` after its last `QuerySeries`, with no other request or push to wake
/// it, while it stays open; its next `QuerySeries` reads through new ones.
#[test]
fn os_a_connection_drops_its_blocks_once_idle() {
    let dir = TestDir::new("kept-reads-idle");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, 6 * 3_600);
    let limits = Limits {
        kept_idle: Duration::from_millis(300),
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), db);
    let mut c = client(&name);
    let mut held = Vec::new();
    for _ in 0..2 {
        asked(&mut c, &window(&ids, 0));
        held.push(count_reaches(&server.ctx.kept, 0));
    }
    // Both requests read through blocks of their own, each dropped once idle.
    let lent = server.ctx.kept.lent();
    server.stop();
    assert_eq!((held, lent), (vec![0, 0], 2));
}

/// `q` asked at `at` as the session asks it: through the connection's blocks when it gets some, then the request's end.
fn ask_at(
    kept: &mut ConnectionKept,
    holders: &Arc<Holders>,
    db: &Path,
    q: &SeriesQuery,
    at: Instant,
) -> SeriesData {
    let shared = Arc::new(SharedOpenBlock::new());
    let read = |blocks: Option<&mut DecodedBlocks>| handlers::query_series(db, &shared, q, blocks);
    let answer = match kept.for_request(holders, (1, KEPT_BYTES), at) {
        Some(held) => held.read(read),
        None => read(None),
    };
    kept.after_request(at);
    answer.expect("answer")
}

/// The blocks stay `kept_idle` after the last request that read sealed blocks through them, not after the first: a
/// second request 30 s after the first keeps them past the first one's `kept_idle`, until its own has passed.
#[test]
fn the_blocks_last_kept_idle_after_the_last_request_that_read_sealed_blocks() {
    let dir = TestDir::new("kept-reads-last");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, 6 * 3_600);
    let holders = Arc::new(Holders::default());
    let mut kept = ConnectionKept::default();
    let (t0, later) = (Instant::now(), Duration::from_secs(30));
    ask_at(&mut kept, &holders, &db, &window(&ids, 0), t0);
    ask_at(&mut kept, &holders, &db, &window(&ids, 0), t0 + later);
    kept.expire(t0 + KEPT_IDLE, KEPT_IDLE);
    let past_the_first = holders.count();
    kept.expire(t0 + later + KEPT_IDLE, KEPT_IDLE);
    assert_eq!((past_the_first, holders.count()), (1, 0));
}

/// A request that reads only the open block (a chart that follows the live end) keeps nothing: it gives its place back
/// at once, and it does not keep the blocks of an earlier request of sealed blocks past that one's `kept_idle`, though
/// it comes every 15 s as the History page's default range does.
#[test]
fn requests_of_the_open_block_keep_no_place_and_do_not_extend_the_blocks() {
    let dir = TestDir::new("kept-reads-open-place");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, 6 * 3_600);
    let holders = Arc::new(Holders::default());
    let live = SeriesQuery {
        from: Timestamp::from_secs(T0 + 5 * 3_600),
        to: Timestamp::from_secs(T0 + 5 * 3_600 + 900),
        px: 900,
        ..window(&ids, 0)
    };
    let t0 = Instant::now();
    let mut live_only = ConnectionKept::default();
    ask_at(&mut live_only, &holders, &db, &live, t0);
    let after_a_live_request = holders.count();
    drop(live_only);
    let mut kept = ConnectionKept::default();
    ask_at(&mut kept, &holders, &db, &window(&ids, 0), t0);
    for k in 1..=4 {
        ask_at(
            &mut kept,
            &holders,
            &db,
            &live,
            t0 + Duration::from_secs(15 * k),
        );
    }
    let while_following = holders.count();
    kept.expire(t0 + KEPT_IDLE, KEPT_IDLE);
    assert_eq!(
        (after_a_live_request, while_following, holders.count()),
        (0, 1, 0)
    );
}

/// With `kept_connections` 1, a second connection reads without kept blocks while the first keeps some, with the same
/// answers, and keeps blocks once the first one ended.
#[test]
fn os_at_most_kept_connections_keep_blocks() {
    let dir = TestDir::new("kept-reads-holders");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, 6 * 3_600);
    let limits = Limits {
        kept_connections: 1,
        ..Limits::default()
    };
    let (server, name) = start(limits, LiveRing::default(), db.clone());
    let (mut first, mut second) = (client(&name), client(&name));
    let q = window(&ids, 0);
    let mut same = asked(&mut first, &q) == fresh(&db, &q);
    let mut counts = vec![server.ctx.kept.count()];
    same &= asked(&mut second, &q) == fresh(&db, &q);
    counts.push(server.ctx.kept.count());
    drop(first);
    counts.push(count_reaches(&server.ctx.kept, 0));
    same &= asked(&mut second, &q) == fresh(&db, &q);
    counts.push(server.ctx.kept.count());
    // The first connection's request and the second's once the first had ended; its first one read without blocks.
    let lent = server.ctx.kept.lent();
    server.stop();
    assert_eq!((same, counts, lent), (true, vec![1, 1, 0, 1], 2));
}

/// A server that holds `kept_connections` places: at most that many `Held` exist; a request still running keeps its
/// place after its connection dropped the blocks, and frees it when it ends.
#[test]
fn held_blocks_take_a_place_until_the_last_holder_drops_them() {
    let holders = Arc::new(Holders::default());
    let (mut a, mut b) = (ConnectionKept::default(), ConnectionKept::default());
    let now = Instant::now();
    let first = a.for_request(&holders, (1, KEPT_BYTES), now);
    let refused = b.for_request(&holders, (1, KEPT_BYTES), now).is_none();
    let running = first.clone();
    drop(first);
    a.expire(now + KEPT_IDLE, KEPT_IDLE);
    let while_running = holders.count();
    drop(running);
    let after = holders.count();
    let taken = b.for_request(&holders, (1, KEPT_BYTES), now).is_some();
    assert_eq!(
        (refused, while_running, after, taken, holders.count()),
        (true, 1, 0, true, 1)
    );
}

/// The blocks are lent to one request at a time: a read that starts while another one reads through them reads
/// without them.
#[test]
fn a_request_that_overlaps_the_previous_one_reads_without_the_blocks() {
    let holders = Arc::new(Holders::default());
    let held = ConnectionKept::default()
        .for_request(&holders, (1, KEPT_BYTES), Instant::now())
        .expect("held");
    let nested = held.read(|outer| (outer.is_some(), held.read(|inner| inner.is_none())));
    assert_eq!(nested, (true, true));
}

/// Blocks left by a request that panicked while it read through them are emptied before the next request reads
/// through them, and that request reads and keeps blocks again.
#[test]
fn blocks_left_by_a_panicking_request_are_emptied() {
    let dir = TestDir::new("kept-reads-panic");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, 6 * 3_600);
    let holders = Arc::new(Holders::default());
    let held = ConnectionKept::default()
        .for_request(&holders, (1, KEPT_BYTES), Instant::now())
        .expect("held");
    let shared = Arc::new(SharedOpenBlock::new());
    let q = window(&ids, 0);
    let read = |blocks: Option<&mut DecodedBlocks>| {
        handlers::query_series(&db, &shared, &q, blocks).expect("answer")
    };
    held.read(read);
    let filled = held.bytes();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        held.read(|_| panic!("a request that panics"))
    }))
    .is_err();
    let emptied = held.read(|blocks| blocks.map(|b| (b.bytes(), b.decodes())));
    held.read(read);
    let again = held.bytes();
    assert_eq!(
        (filled > 0, panicked, emptied, again == filled),
        (true, true, Some((0, 0)), true)
    );
}

/// The bytes a connection keeps never pass its budget: with room for one byte less than what the export's windows
/// of a compacted day keep (the day's ticks, 8 bytes each, and the samples of every series), they keep at most the
/// budget, and answer as fresh reads do.
#[test]
fn a_connection_keeps_at_most_its_bytes() {
    let dir = TestDir::new("kept-reads-bound");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, DAY + 600);
    w.run_daily(Timestamp::from_secs(T0 + DAY + 600), &JobPolicy::default())
        .expect("daily job");
    let shared = Arc::new(SharedOpenBlock::new());
    // The windows of the day through blocks of `budget`: the most bytes kept, and whether every answer was fresh.
    let windows = |budget: usize| {
        let holders = Arc::new(Holders::default());
        let held = ConnectionKept::default()
            .for_request(&holders, (1, budget), Instant::now())
            .expect("held");
        let mut same = true;
        for k in 0..12 {
            let q = window(&ids, k * WINDOW);
            let answer = held.read(|blocks| handlers::query_series(&db, &shared, &q, blocks));
            same &= answer.expect("answer") == fresh(&db, &q);
        }
        (
            held.read(|blocks| blocks.map_or(0, |b| b.peak_bytes())),
            same,
        )
    };
    let (all, _) = windows(KEPT_BYTES);
    let budget = all.saturating_sub(1);
    let (peak, same) = windows(budget);
    assert!(
        same && peak > 0 && peak <= budget,
        "same answers {same}, peak {peak} for a budget of {budget} ({all} without a bound)"
    );
}

/// The open block is not kept: windows inside it keep nothing, and answer as fresh reads do.
#[test]
fn windows_inside_the_open_block_keep_nothing() {
    let dir = TestDir::new("kept-reads-open");
    let db = dir.join("perfy.db");
    let (mut w, ids) = writer(&dir);
    fill(&mut w, &ids, 0, 4 * 3_600 + 2 * WINDOW);
    let holders = Arc::new(Holders::default());
    let held = ConnectionKept::default()
        .for_request(&holders, (1, KEPT_BYTES), Instant::now())
        .expect("held");
    let shared = Arc::new(SharedOpenBlock::new());
    let mut same = true;
    for from in [4 * 3_600, 4 * 3_600 + WINDOW] {
        let q = window(&ids, from);
        let answer = held.read(|blocks| handlers::query_series(&db, &shared, &q, blocks));
        same &= answer.expect("answer") == fresh(&db, &q);
    }
    assert_eq!((same, held.bytes()), (true, 0));
}
