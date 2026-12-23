//! Item 609 (MOVED-RUNS-BOUND, BC-3710, BC-3711, BC-3712, BC-3570): the spans that the raw rows moved to quarantine
//! give a reader of a series (`advice_reads::unread_spans`, `SeriesReads::read_known`) are bounded whatever the store
//! holds. Each test writes one 1 s series into its own store, then inserts quarantine rows that name its chunks (the
//! chunks stay stored, as a relabel writes a moved chunk's place again), as a damaged or tampered file can hold them.
//! The bounds are checked by counts (spans, cause bytes, moved blocks computed), never by timings.

use crate::advice_reads::{
    self, MAX_MOVED_BLOCKS, MAX_RUNS_PER_BLOCK, MAX_RUNS_PER_READ, SeriesReads, UnreadSpan,
};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesKind};
use perfy_model::metrics;
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::db::{Access, open};
use perfy_store::view::StoreView;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;
use std::path::PathBuf;

const G: GroupId = GroupId(1);
/// 2026-10-03 00:00 UTC (s).
const T0: i64 = 1_790_985_600;
const H: i64 = 3_600;
const DAY: i64 = 86_400;
const US: i64 = 1_000_000;

/// A store of one 1 s series (`mem.commit`) and its catalogue entry.
struct Store {
    db: PathBuf,
    entry: SeriesEntry,
    _dir: TestDir,
}

impl Store {
    /// The store whose series holds, in the 4 h block `b` of the first day, the ticks `T0 + 4 h * b + k` s for `k`
    /// below `ticks[b]`: a value at odd `k`, none at even `k`, so `ticks[b] / 2` stretches without a sample (the
    /// first from the block's start). Every block is sealed.
    fn build(name: &str, ticks: &[i64]) -> Store {
        let dir = TestDir::new(name);
        let db = dir.join("perfy.db");
        let mut w = Writer::new(
            open(&db, Access::ReadWrite).expect("open"),
            // One stage commit per 4 h of ticks: the store is written in a few commits, not one per default interval.
            StagePolicy {
                interval_us: 4 * H * US,
                max_pending_samples: 1 << 18,
                ..StagePolicy::default()
            },
        );
        crate::analytics::tests::no_flush(&w);
        w.register_group(G, "1s", US).expect("group");
        let mut d = metrics::desc("mem.commit", EntityKey::memory(), "pdh-mem").expect("series");
        if d.kind == SeriesKind::Delta {
            d.counter_bits = Some(64);
        }
        let id = w.register_series(&d, G, ts(T0)).expect("register");
        let sample = |value: Option<f64>| {
            vec![(
                id,
                Sample {
                    value,
                    flags: SampleFlags::NONE,
                },
            )]
        };
        let block_ticks = ticks.iter().enumerate().flat_map(|(b, n)| {
            let start = T0 + 4 * H * i64::try_from(b).expect("block");
            (0..*n).map(move |k| (start + k, (k % 2 == 1).then_some(1.0)))
        });
        // A tick of the next day, which seals the first day's blocks.
        for (t, value) in block_ticks.chain([(T0 + DAY + H, Some(1.0))]) {
            w.accept(&GroupFrame {
                group: G,
                tick: ts(t),
                samples: sample(value),
            })
            .expect("accept");
        }
        w.stage().expect("stage");
        w.seal_due(ts(T0 + 2 * DAY)).expect("seal");
        w.stage().expect("stage");
        drop(w);
        let entry = StoreView::open(&db)
            .expect("view")
            .series()
            .expect("catalogue")
            .into_iter()
            .find(|e| e.metric == "mem.commit")
            .expect("series");
        Store {
            db,
            entry,
            _dir: dir,
        }
    }

    /// Inserts, in one transaction, `copies` quarantine rows of `origin` (`raw_chunk` of the series, or `raw_ticks` of
    /// its group) over each block `[start, end)` (s) of `blocks`, each with `reason`.
    fn moved(&self, origin: &str, blocks: &[(i64, i64)], copies: usize, reason: &str) {
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        let series = (origin == "raw_chunk").then_some(i64::from(self.entry.id.0));
        conn.execute_batch("BEGIN").expect("begin");
        for (start, end) in blocks.iter().flat_map(|b| std::iter::repeat_n(*b, copies)) {
            conn.execute(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                 VALUES (?1, ?2, 0, ?3, x'', ?4, ?5, ?6)",
                (
                    start * US,
                    origin,
                    reason,
                    i64::from(G.0),
                    series,
                    end * US,
                ),
            )
            .expect("insert");
        }
        conn.execute_batch("COMMIT").expect("commit");
    }

    fn view(&self) -> StoreView {
        StoreView::open(&self.db).expect("view")
    }

    /// `unread_spans` of the series over the first day, without a read of the caller (each moved chunk's block read).
    fn unread_spans(&self) -> Vec<UnreadSpan> {
        advice_reads::unread_spans(&self.view(), &self.entry, &[], (ts(T0), ts(T0 + DAY)))
            .expect("spans")
    }

    /// The spans of a read of the series over the first day (`SeriesReads::read_known`, the moved chunks' ticks taken
    /// from the read).
    fn read_known(&self) -> Result<Vec<UnreadSpan>, perfy_store::view::ViewError> {
        SeriesReads::plain()
            .read_known(&self.view(), &self.entry, ts(T0), ts(T0 + DAY))
            .map(|r| r.unread)
    }
}

fn ts(s: i64) -> Timestamp {
    Timestamp::from_micros(s * US)
}

/// The extents (s) of `spans`.
fn extents(spans: &[UnreadSpan]) -> Vec<(i64, i64)> {
    spans.iter().map(|u| (u.from / US, u.to / US)).collect()
}

/// The 4 h block `b` of the first day (s).
fn block(b: i64) -> (i64, i64) {
    (T0 + 4 * H * b, T0 + 4 * H * (b + 1))
}

/// The moved blocks `advice_reads::spans` came to on this thread.
fn moved_blocks_computed() -> usize {
    advice_reads::seam::MOVED_BLOCKS.with(std::cell::Cell::get)
}

/// A moved chunk with one stretch more than the bound gives its block's part of the range whole, one span, and one
/// with exactly the bound gives its stretches, through both readers (a read of each block, the caller's read). Before
/// item 609 the first gave 1,025 spans; on the tampered store of the review (2^20 ticks a microsecond apart) about
/// 524,288.
#[test]
fn a_moved_chunk_with_more_stretches_than_the_bound_is_unknown_over_its_cut_whole() {
    let per_block = i64::try_from(MAX_RUNS_PER_BLOCK).expect("bound") * 2;
    let store = Store::build("moved-runs-609-cap", &[per_block + 2, per_block]);
    store.moved("raw_chunk", &[block(0), block(1)], 1, "spoiled");
    let spans = store.unread_spans();
    let read = store.read_known().expect("read");
    let first = T0 + 4 * H;
    let mut expected = vec![block(0)];
    // Each tick without a sample (even `k`) up to the next tick, which holds one.
    expected.extend(
        (0..i64::try_from(MAX_RUNS_PER_BLOCK).expect("bound"))
            .map(|k| (first + 2 * k, first + 2 * k + 1)),
    );
    assert_eq!(
        (extents(&spans), extents(&read)),
        (expected.clone(), expected)
    );
}

/// The stretches of the moved chunks of one read stop at `MAX_RUNS_PER_READ` in all: five chunks of 1,000 stretches
/// each give 4,000 stretches and the fifth block whole, and every cause holds the quarantine row's reason cut at 240
/// characters, so that the read holds at most about 1 KB per span. Before item 609, 5,000 spans, each holding the
/// reason of 1 MiB (about 5 GB of causes).
#[test]
fn the_stretches_of_one_read_stop_at_their_bound_in_all_and_each_cause_is_short() {
    let store = Store::build("moved-runs-609-read-bound", &[2_000; 5]);
    let reason = "x".repeat(1 << 20);
    let blocks: Vec<(i64, i64)> = (0..5).map(block).collect();
    store.moved("raw_chunk", &blocks, 1, &reason);
    let spans = store.read_known().expect("read");
    let longest = spans.iter().map(|u| u.cause.len()).max().unwrap_or(0);
    let whole = spans
        .iter()
        .filter(|u| (u.from / US, u.to / US) == block(4))
        .count();
    assert_eq!(
        (
            spans.len(),
            whole,
            longest <= 400,
            spans.len() <= MAX_RUNS_PER_READ + 5
        ),
        (4_001, 1, true, true)
    );
}

/// 1,000 copies of one quarantine row (a table without a unique key) give the spans of one row (the block's 50
/// stretches) and one moved block computed, so one read of the block. Before item 609, the block was read and its
/// stretches computed 1,000 times, each checked against every span held.
#[test]
fn duplicated_quarantine_rows_give_one_span_and_one_read() {
    let store = Store::build("moved-runs-609-copies", &[100]);
    store.moved("raw_chunk", &[block(0)], 1_000, "spoiled");
    let before = moved_blocks_computed();
    let spans = store.unread_spans();
    assert_eq!((spans.len(), moved_blocks_computed() - before), (50, 1));
}

/// A range that meets more than `MAX_MOVED_BLOCKS` distinct moved blocks is unknown whole: one span over the range,
/// named as such. One that meets exactly the bound gives one span per block.
#[test]
fn a_range_with_more_moved_blocks_than_the_bound_is_unknown_whole() {
    let store = Store::build("moved-runs-609-blocks", &[2]);
    let bound = i64::try_from(MAX_MOVED_BLOCKS).expect("bound");
    // The group's ticks rows of blocks of 30 s, one a minute: `bound` on the second day, one more on the third.
    let blocks = |day: i64, n: i64| -> Vec<(i64, i64)> {
        (0..n)
            .map(|k| (T0 + day * DAY + k * 60, T0 + day * DAY + k * 60 + 30))
            .collect()
    };
    store.moved("raw_ticks", &blocks(1, bound), 1, "spoiled");
    store.moved("raw_ticks", &blocks(2, bound + 1), 1, "spoiled");
    let view = store.view();
    let spans = |day: i64| {
        advice_reads::unread_spans(
            &view,
            &store.entry,
            &[],
            (ts(T0 + day * DAY), ts(T0 + (day + 1) * DAY)),
        )
        .expect("spans")
    };
    let (at_bound, past) = (spans(1), spans(2));
    let past: Vec<(i64, i64, bool, String)> = past
        .iter()
        .map(|u| (u.from / US, u.to / US, u.quarantined, u.cause.clone()))
        .collect();
    assert_eq!(
        (at_bound.len(), past),
        (
            MAX_MOVED_BLOCKS,
            vec![(
                T0 + 2 * DAY,
                T0 + 3 * DAY,
                true,
                format!(
                    "mem.commit: more than {MAX_MOVED_BLOCKS} blocks of the range do not decode and were moved to \
                     quarantine"
                )
            )]
        )
    );
}

/// An interrupt raised while the read goes through its moved blocks ends it at the next block, with the error of an
/// interrupted statement, though no statement runs between the blocks of a read that gives its own points. Before
/// item 609 the read went through every block and returned its spans.
#[test]
fn an_interrupt_during_the_moved_blocks_stops_the_read() {
    let store = Store::build("moved-runs-609-interrupt", &[10, 10, 10]);
    store.moved("raw_chunk", &[block(0), block(1), block(2)], 1, "spoiled");
    let interrupt = perfy_store::interrupt::Interrupt::new();
    advice_reads::seam::INTERRUPT_AT.with(|i| *i.borrow_mut() = Some((1, interrupt.clone())));
    let before = moved_blocks_computed();
    let read = perfy_store::interrupt::scope(&interrupt, || store.read_known());
    advice_reads::seam::INTERRUPT_AT.with(|i| *i.borrow_mut() = None);
    assert_eq!(
        (
            read.as_ref()
                .err()
                .map(perfy_store::view::ViewError::is_interrupt),
            moved_blocks_computed() - before
        ),
        (Some(true), 2)
    );
}
