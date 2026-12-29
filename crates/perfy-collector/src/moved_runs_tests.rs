//! Item 609 (MOVED-RUNS-BOUND, BC-3710, BC-3711, BC-3712, BC-3570): the spans that the raw rows moved to quarantine
//! give a reader of a series (`advice_reads::unread_spans`, `SeriesReads::read_known`) are bounded whatever the store
//! holds. Each test writes one 1 s series into its own store, then inserts quarantine rows that name its chunks (the
//! chunks stay stored, as a relabel writes a moved chunk's place again), as a damaged or tampered file can hold them.
//! Reviews 609-robustness-1 and 609-tests-2: the label readers do not read a series over the span past the bound of
//! moved blocks (a store of the label group), and the cut listings of `quarantined_at` and `timeline::ticks_row_moved`
//! keep a moved block unknown. The bounds are checked by counts (spans, cause bytes, moved blocks computed), never by timings.
//! Item 633 (BC-3745): the cut reads of every group's moved ticks rows (`timeline::ticks_row_moved`) and of the moved
//! process blocks (`recompute::undecodable_blocks`) keep what they leave out unknown.

use crate::advice_reads::{
    self, MAX_MOVED_BLOCKS, MAX_RUNS_PER_BLOCK, MAX_RUNS_PER_READ, SeriesReads, UnreadSpan,
};
use perfy_collect::groups::LABEL_GROUP;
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

/// A range that meets more than `MAX_MOVED_BLOCKS` moved rows (distinct blocks here) is unknown whole: one span over the range,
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
        .map(|u| (u.from / US, u.to / US, u.quarantined, u.cause.to_string()))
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
                    "mem.commit: more than {MAX_MOVED_BLOCKS} stored rows of the range do not decode and were moved \
                     to quarantine"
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

/// A store of the label group's `label.state`, written at the ticks `T0` to `T0 + 9` s and at `T0 + 1 d + 1 h`, every
/// block of the first two days sealed (review 609-robustness-1 and 609-tests-2).
struct LabelStore {
    db: PathBuf,
    entries: Vec<SeriesEntry>,
    _dir: TestDir,
}

impl LabelStore {
    fn build(name: &str) -> LabelStore {
        let dir = TestDir::new(name);
        let db = dir.join("perfy.db");
        let mut w = Writer::new(
            open(&db, Access::ReadWrite).expect("open"),
            StagePolicy::default(),
        );
        crate::analytics::tests::no_flush(&w);
        let gl = LABEL_GROUP.id;
        w.register_group(gl, LABEL_GROUP.name, LABEL_GROUP.period_us)
            .expect("label group");
        let d = metrics::desc("label.state", EntityKey::system(), "analytics").expect("desc");
        let state = w.register_series(&d, gl, ts(T0)).expect("series");
        for t in (T0..T0 + 10).chain([T0 + DAY + H]) {
            w.accept(&GroupFrame {
                group: gl,
                tick: ts(t),
                samples: vec![(
                    state,
                    Sample {
                        value: Some(1.0),
                        flags: SampleFlags::NONE,
                    },
                )],
            })
            .expect("accept");
        }
        w.stage().expect("stage");
        w.seal_due(ts(T0 + 2 * DAY)).expect("seal");
        w.stage().expect("stage");
        drop(w);
        let entries = StoreView::open(&db)
            .expect("view")
            .series()
            .expect("catalogue");
        LabelStore {
            db,
            entries,
            _dir: dir,
        }
    }

    /// Inserts one `raw_ticks` quarantine row of the label group over each block `[start, end)` (s) of `blocks`.
    fn ticks_moved(&self, blocks: &[(i64, i64)]) {
        self.rows_moved("raw_ticks", LABEL_GROUP.id, None, blocks);
    }

    /// Inserts one quarantine row of `origin`, of the sample group `group` and `series` (a chunk's), over each block
    /// `[start, end)` (s) of `blocks`.
    fn rows_moved(
        &self,
        origin: &str,
        group: GroupId,
        series: Option<perfy_model::identity::SeriesId>,
        blocks: &[(i64, i64)],
    ) {
        let conn = open(&self.db, Access::ReadWrite).expect("open");
        conn.execute_batch("BEGIN").expect("begin");
        for (start, end) in blocks {
            conn.execute(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                 VALUES (?1, ?2, 0, 'spoiled', x'', ?3, ?4, ?5)",
                (
                    start * US,
                    origin,
                    i64::from(group.0),
                    series.map(|s| i64::from(s.0)),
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

    /// The label series, the state first (`timeline::block_ticks` reads them in this order).
    fn series(&self) -> Vec<&SeriesEntry> {
        self.entries
            .iter()
            .filter(|e| e.group == LABEL_GROUP.id)
            .collect()
    }
}

/// `count` blocks of the label group of 30 s, one a minute, from `T0 + day` days (s).
fn label_blocks(day: i64, count: i64) -> Vec<(i64, i64)> {
    (0..count)
        .map(|k| (T0 + day * DAY + k * 60, T0 + day * DAY + k * 60 + 30))
        .collect()
}

/// A per-minute range of 31 days that meets more moved ticks rows of the label group than `MAX_MOVED_BLOCKS` gives one
/// span over the range, whose ticks are unknown: every minute without a second in the rollups is left out (one piece),
/// and no label series is read over more than one UTC day. Before (review 609-robustness-1), `timeline::block_ticks`
/// read `label.state` over the whole 31 days and the span kept only the minutes of its ticks.
#[test]
fn a_label_range_past_the_bound_is_left_out_without_a_read_over_it() {
    let store = LabelStore::build("moved-runs-609-minutes");
    let bound = i64::try_from(MAX_MOVED_BLOCKS).expect("bound");
    store.ticks_moved(&label_blocks(2, bound + 1));
    crate::timeline::seam::WIDEST_BLOCK_READ.with(|w| w.set(0));
    let spans = crate::timeline::minute_unread(
        &store.view(),
        &perfy_store::label_rollup::LabelRead::default(),
        (ts(T0), ts(T0 + 31 * DAY)),
    )
    .expect("spans");
    let widest = crate::timeline::seam::WIDEST_BLOCK_READ.with(std::cell::Cell::get);
    assert_eq!(
        (extents(&spans), widest <= DAY * US),
        (vec![(T0, T0 + 31 * DAY)], true)
    );
}

/// The cross scan's left-out hours of a 31-day window that meets more moved ticks rows of the label group than
/// `MAX_MOVED_BLOCKS` are every hour of the window without a second in the rollups (744), without a read of the window.
/// Before (review 609-robustness-1), the window was read whole and only the hours of its two ticks counted.
#[test]
fn the_cross_scan_takes_every_hour_of_a_label_window_past_the_bound_as_left_out() {
    let store = LabelStore::build("moved-runs-609-hours");
    let bound = i64::try_from(MAX_MOVED_BLOCKS).expect("bound");
    store.ticks_moved(&label_blocks(2, bound + 1));
    let rollups: Vec<perfy_store::label_rollup::LabelRollup> = (0..31)
        .map(|d| perfy_store::label_rollup::LabelRollup {
            level: perfy_store::rollup::Level::L1,
            day: ts(T0 + d * DAY),
            resources: Vec::new(),
            buckets: Vec::new(),
            overlaps_counted: true,
        })
        .collect();
    let left = crate::workload_cmd::quarantined_label_hours(
        &store.view(),
        &store.entries,
        &rollups,
        |_| true,
    )
    .expect("hours");
    assert_eq!(left.len(), 31 * 24);
}

/// The per-second timeline leaves a span past the bound out whole, without asking for its block's ticks (its `block`
/// is the read's range, not a stored block).
#[test]
fn the_per_second_timeline_leaves_a_span_past_the_bound_out_whole_without_reading_its_ticks() {
    let span = UnreadSpan {
        from: T0 * US,
        to: (T0 + 6 * H) * US,
        cause: "label.state: more than 1024 stored rows of the range do not decode".into(),
        quarantined: true,
        block: (T0 * US, (T0 + 6 * H) * US),
        past_bound: true,
    };
    let read = crate::timeline::StoredRead {
        unread: vec![span],
        ..crate::timeline::StoredRead::default()
    };
    let mut asked = 0usize;
    let out = read
        .left_out_with(|_| {
            asked += 1;
            Ok(crate::timeline::BlockTicks::None)
        })
        .expect("left out");
    assert_eq!((extents(&out), asked), (vec![(T0, T0 + 6 * H)], 0));
}

/// A label span of the read's six hours past the bound of moved blocks, with the stored ticks every 2 s that the read's
/// series skipped (`StoredRead::skipped`).
fn past_bound_read(skipped: Vec<i64>) -> crate::timeline::StoredRead {
    crate::timeline::StoredRead {
        unread: vec![UnreadSpan {
            from: T0 * US,
            to: (T0 + 6 * H) * US,
            cause: "label.state: more than 1024 stored rows of the range do not decode".into(),
            quarantined: true,
            block: (T0 * US, (T0 + 6 * H) * US),
            past_bound: true,
        }],
        skipped,
        ..crate::timeline::StoredRead::default()
    }
}

/// Item 625 (review timeline-1): a span past the bound that holds ticks a series read gave is left out whole: its
/// moved blocks were not read, so any second of it may hold a label. Before, it was cut to the stretches of those ticks
/// (two seconds here) and the rest of the six hours read as time without labels.
#[test]
fn a_span_past_the_bound_holding_read_ticks_is_left_out_whole() {
    let read = past_bound_read(vec![(T0 + 10) * US, (T0 + 11) * US]);
    let out = read
        .left_out_with(|_| Ok(crate::timeline::BlockTicks::None))
        .expect("left out");
    assert_eq!(extents(&out), vec![(T0, T0 + 6 * H)]);
}

/// Item 625 (review timeline-2, BC-3710): 64 spans that overlap (six hours each, one second apart, as the moved rows of
/// a tampered store give) over ticks 2 s apart leave out one piece per tick of their union (10,832), each that tick's
/// second, disjoint and in time order. Before, each span was cut into its own stretches: 64 times as many pieces, each
/// with a copy of its cause (about 11 million for 1,024 spans, which aborted the service at the failed allocation).
#[test]
fn overlapping_spans_leave_out_the_stretches_of_their_union_once() {
    let spans: Vec<UnreadSpan> = (0..64)
        .map(|k| UnreadSpan {
            from: (T0 + k) * US,
            to: (T0 + 6 * H + k) * US,
            cause: format!("label.state: the block of row {k} was moved to quarantine").into(),
            quarantined: true,
            block: ((T0 + k) * US, (T0 + 6 * H + k) * US),
            past_bound: false,
        })
        .collect();
    let ticks: Vec<i64> = (0..6 * H + 63).step_by(2).map(|s| T0 + s).collect();
    let read = crate::timeline::StoredRead {
        unread: spans,
        skipped: ticks.iter().map(|s| s * US).collect(),
        ..crate::timeline::StoredRead::default()
    };
    let out = read
        .left_out_with(|_| Ok(crate::timeline::BlockTicks::None))
        .expect("left out");
    let want: Vec<(i64, i64)> = ticks.iter().map(|s| (*s, s + 1)).collect();
    assert_eq!((out.len(), extents(&out)), (10_832, want));
}

/// Item 625: the cut of the seconds left out stops at the job's interrupt (the pipe's timeout), as it runs no SQL a
/// statement interrupt could stop. Before, it ran to its end.
#[test]
fn the_seconds_left_out_stop_at_the_jobs_interrupt() {
    let read = past_bound_read(Vec::new());
    let interrupt = perfy_store::interrupt::Interrupt::new();
    interrupt.interrupt();
    let out = perfy_store::interrupt::scope(&interrupt, || {
        read.left_out_with(|_| Ok(crate::timeline::BlockTicks::None))
    });
    assert!(out.is_err_and(|e| e.contains("interrupted")));
}

/// A span of the read that is not past the bound, `[from, to)` (s), of the block `block` (s).
fn span_of(from: i64, to: i64, block: (i64, i64)) -> UnreadSpan {
    UnreadSpan {
        from: from * US,
        to: to * US,
        cause: format!("label.state: the block of {} does not decode", block.0).into(),
        quarantined: false,
        block: (block.0 * US, block.1 * US),
        past_bound: false,
    }
}

/// The union (µs) of the extents of `spans`, touching ones joined.
fn union_us(spans: &[UnreadSpan]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    let mut sorted: Vec<(i64, i64)> = spans.iter().map(|u| (u.from, u.to)).collect();
    sorted.sort_unstable();
    for (a, b) in sorted {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Review 625-correctness-1: a span past the bound is left out whole, under its own cause, when another span starts
/// at the range's start too and ends earlier (an in-place block that holds the range's start, cut to the range). Before,
/// the shorter span came first and was cut to the read's skipped ticks, and the span past the bound gave only its part
/// after it: the rest of the shorter span read as time without labels.
#[test]
fn a_span_past_the_bound_is_left_out_whole_past_a_shorter_span_at_its_start() {
    let mut read = past_bound_read(vec![(T0 + 10) * US, (T0 + 11) * US]);
    read.unread.push(span_of(T0, T0 + 100, (T0 - 50, T0 + 100)));
    let out = read
        .left_out_with(|_| Ok(crate::timeline::BlockTicks::None))
        .expect("left out");
    assert_eq!(
        (extents(&out), out.iter().all(|u| u.past_bound)),
        (vec![(T0, T0 + 6 * H)], true)
    );
}

/// Review 625-correctness-2: two overlapping spans of different blocks give the union of their own pieces: the first
/// its stretch of skipped ticks, the second (whose block's ticks row does not decode) its whole extent. Before, the
/// second gave only its part after the first span's end, and `[T0 + 50, T0 + 100)` read as time without labels.
#[test]
fn overlapping_spans_of_different_ticks_leave_out_the_union_of_their_pieces() {
    let read = crate::timeline::StoredRead {
        unread: vec![
            span_of(T0, T0 + 100, (T0, T0 + 100)),
            span_of(T0 + 50, T0 + 150, (T0 + 50, T0 + 150)),
        ],
        skipped: vec![(T0 + 10) * US],
        ..crate::timeline::StoredRead::default()
    };
    let out = read
        .left_out_with(|_| Ok(crate::timeline::BlockTicks::Unreadable))
        .expect("left out");
    assert_eq!(extents(&out), vec![(T0 + 10, T0 + 11), (T0 + 50, T0 + 150)]);
}

/// Review 625-tests-1: a span cut to its block's ticks (ticks 2 s apart, none skipped in it) leaves out its ticks also
/// inside an earlier span of the block cut to the skipped ticks: 2 s from the first span and 45 from the second. Before,
/// the second span gave only its part after the first span's end (27 s in all).
#[test]
fn a_span_cut_to_its_block_ticks_leaves_out_its_ticks_inside_an_earlier_span() {
    let block = (T0, T0 + 100);
    let read = crate::timeline::StoredRead {
        unread: vec![
            span_of(T0, T0 + 50, block),
            span_of(T0 + 10, T0 + 100, block),
        ],
        skipped: vec![(T0 + 1) * US, (T0 + 2) * US],
        ..crate::timeline::StoredRead::default()
    };
    let ticks: Vec<i64> = (0..100).step_by(2).map(|s| (T0 + s) * US).collect();
    let out = read
        .left_out_with(|_| Ok(crate::timeline::BlockTicks::Known(ticks.clone())))
        .expect("left out");
    let seconds: i64 = out.iter().map(|u| (u.to - u.from) / US).sum();
    assert_eq!(seconds, 47);
}

/// Review 625-correctness-2 (bound): 64 overlapping spans of distinct blocks over six hours, each block's ticks 2 s
/// apart at its own offset, give at most `2 × MAX_LEFT_OUT_PIECES + 1` plus two per span pieces, and every second of
/// each block's ticks is left out (past the bound of pieces, the rest of each part whole). Before, either each span
/// was cut into its own stretches (691,200 pieces) or, from item 625's first fix, the spans after the first gave
/// nothing and the ticks of 63 blocks read as time without labels.
#[test]
fn overlapping_spans_of_distinct_blocks_stay_within_the_bound_of_pieces() {
    let blocks: Vec<(i64, i64)> = (0..64).map(|k| (T0 - k, T0 + 6 * H)).collect();
    let read = crate::timeline::StoredRead {
        unread: blocks.iter().map(|b| span_of(T0, T0 + 6 * H, *b)).collect(),
        ..crate::timeline::StoredRead::default()
    };
    let ticks_of = |block: (i64, i64)| -> Vec<i64> {
        let k = T0 - block.0 / US;
        (0..6 * H)
            .step_by(2)
            .map(|s| (T0 + s) * US + k * 31_250)
            .collect()
    };
    let out = read
        .left_out_with(|block| Ok(crate::timeline::BlockTicks::Known(ticks_of(block))))
        .expect("left out");
    let union = union_us(&out);
    let held = |t: i64| {
        let end = (t + US).min((T0 + 6 * H) * US);
        union.iter().any(|(a, b)| *a <= t && end <= *b)
    };
    let all_held = blocks
        .iter()
        .all(|b| ticks_of((b.0 * US, b.1 * US)).into_iter().all(held));
    let bound = 2 * crate::timeline::MAX_LEFT_OUT_PIECES + 1 + 2 * blocks.len();
    assert_eq!((out.len() <= bound, all_held), (true, true));
}

/// Review 625-robustness-1: the ticks of each block are asked once though its spans alternate with another block's.
#[test]
fn the_ticks_of_each_block_are_asked_once_per_read() {
    let (a, b) = ((T0, T0 + 40), (T0 + 5, T0 + 45));
    let read = crate::timeline::StoredRead {
        unread: vec![
            span_of(T0, T0 + 10, a),
            span_of(T0 + 5, T0 + 15, b),
            span_of(T0 + 20, T0 + 30, a),
            span_of(T0 + 25, T0 + 35, b),
        ],
        ..crate::timeline::StoredRead::default()
    };
    let mut asked = Vec::new();
    read.left_out_with(|block| {
        asked.push(block);
        Ok(crate::timeline::BlockTicks::Unreadable)
    })
    .expect("left out");
    assert_eq!(asked, vec![(a.0 * US, a.1 * US), (b.0 * US, b.1 * US)]);
}

/// The newest sample at a tick held by more moved chunks than `MAX_MOVED_BLOCKS` reads as moved though a read gives a
/// value there: one of the rows not read may be the group's ticks row. With exactly the bound, the value is read
/// (review 609-tests-2: the `!more` of `advice_reads::quarantined_at` had no test).
#[test]
fn a_tick_held_by_more_moved_chunks_than_the_bound_reads_as_moved() {
    let store = Store::build("moved-runs-609-latest", &[4]);
    let bound = i64::try_from(MAX_MOVED_BLOCKS).expect("bound");
    // Chunks of one start whose stored ends differ: distinct rows of the table, each meeting `T0 + 1`.
    let chunks: Vec<(i64, i64)> = (0..=bound).map(|k| (T0, T0 + H + k)).collect();
    let (at_bound, past) = chunks.split_at(MAX_MOVED_BLOCKS);
    let moved_at = || {
        advice_reads::quarantined_at(&store.view(), &store.entry, ts(T0 + 1))
            .expect("latest")
            .is_some()
    };
    store.moved("raw_chunk", at_bound, 1, "spoiled");
    let with_bound = moved_at();
    store.moved("raw_chunk", past, 1, "spoiled");
    assert_eq!((with_bound, moved_at()), (false, true));
}

/// A label block whose ticks row was moved reads its ticks as unknown when the label series' listing of moved blocks
/// is cut at `MAX_MOVED_BLOCKS` before its start (more moved rows of earlier starts meet the block). Without the
/// `more` check of `timeline::ticks_row_moved` the cut listing left its start out and the block read as holding no
/// tick (review 609-tests-2).
#[test]
fn a_label_block_whose_moved_ticks_row_lies_past_the_bound_reads_its_ticks_as_unknown() {
    let store = LabelStore::build("moved-runs-609-ticks-row");
    let bound = i64::try_from(MAX_MOVED_BLOCKS).expect("bound");
    let (from, to) = (T0 + DAY + 12 * H, T0 + DAY + 16 * H);
    // `bound + 1` damaged rows that start before the block and end with it, then the block's own ticks row.
    let mut rows: Vec<(i64, i64)> = (1..=bound + 1).map(|k| (from - k, to)).collect();
    rows.push((from, to));
    store.ticks_moved(&rows);
    let ticks = crate::timeline::block_ticks(&store.view(), &store.series(), (from * US, to * US))
        .expect("ticks");
    assert_eq!(ticks, crate::timeline::BlockTicks::Unreadable);
}

/// Item 608 (BC-3763): a label block whose every label chunk was moved, at the start of another group's moved ticks
/// row, holds no known tick (its label ticks row was not moved), and reads its ticks as unknown once the label group's
/// own ticks row of that start is moved too. Before, the other group's ticks row and the chunks listed at its start
/// were taken as the label ticks row moved, and the block's whole extent read as not read.
#[test]
fn moved_label_chunks_at_another_groups_moved_ticks_row_leave_the_label_ticks_known() {
    let store = LabelStore::build("moved-runs-608-ticks-row-chunk");
    let block = (T0 + DAY + 12 * H, T0 + DAY + 16 * H);
    for e in store.series() {
        store.rows_moved("raw_chunk", LABEL_GROUP.id, Some(e.id), &[block]);
    }
    store.rows_moved("raw_ticks", G, None, &[block]);
    let ticks = || {
        crate::timeline::block_ticks(&store.view(), &store.series(), (block.0 * US, block.1 * US))
            .expect("ticks")
    };
    let with_other_group = ticks();
    store.ticks_moved(&[block]);
    assert_eq!(
        (with_other_group, ticks()),
        (
            crate::timeline::BlockTicks::None,
            crate::timeline::BlockTicks::Unreadable
        )
    );
}

/// Item 646 (BC-3893): the test of a moved label ticks row asks only whether a ticks row of any group starts in the
/// block, and then the label series' listings decide: more moved ticks rows of another group than
/// `MAX_MOVED_BLOCKS` + 1 starting in a block whose every label chunk was moved leave it without a known tick (the
/// label series' listings, read whole, hold no label ticks row), and the label group's own ticks row moved makes its
/// ticks unknown. A bounded read of the moved ticks rows of every group, cut at its bound, would have taken the first
/// block as of unknown ticks. This pins the answers; the full read that the existence test replaced gives the same
/// answers, and the next test pins its cost.
#[test]
fn many_moved_ticks_rows_of_other_groups_leave_the_label_block_ticks_known() {
    let store = LabelStore::build("moved-runs-646-other-groups");
    let block = (T0 + DAY + 12 * H, T0 + DAY + 16 * H);
    for e in store.series() {
        store.rows_moved("raw_chunk", LABEL_GROUP.id, Some(e.id), &[block]);
    }
    let bound = i64::try_from(MAX_MOVED_BLOCKS).expect("bound");
    let others: Vec<(i64, i64)> = (0..bound + 2).map(|k| (block.0 + k, block.1)).collect();
    store.rows_moved("raw_ticks", G, None, &others);
    let ticks = || {
        crate::timeline::block_ticks(&store.view(), &store.series(), (block.0 * US, block.1 * US))
            .expect("ticks")
    };
    let with_other_groups = ticks();
    store.ticks_moved(&[block]);
    assert_eq!(
        (with_other_groups, ticks()),
        (
            crate::timeline::BlockTicks::None,
            crate::timeline::BlockTicks::Unreadable
        )
    );
}

/// Item 646 (review 646-tests-1, BC-3893): the ticks of a label block in which 10^5 moved ticks rows of another group
/// start, each with a reason of 240 characters, are read gaining less than 8 MiB of private bytes
/// (`advice_measure_tests::peak_private_bytes`; nextest runs the test in a process of its own): the test of a moved
/// ticks row holds none of those rows. Measured on 2026-12-29 (test profile, two runs each): 0.36 and 0.47 MB, and 34.6
/// and 37.6 MB with the full read that it replaced (`view.quarantined(Origin::RawTicks, ..)` tested for emptiness).
#[test]
fn the_moved_ticks_rows_of_other_groups_are_not_held_by_a_label_block_read() {
    let store = LabelStore::build("moved-runs-646-existence-memory");
    let block = (T0 + DAY + 12 * H, T0 + DAY + 16 * H);
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    conn.execute(
        "WITH RECURSIVE n(k) AS (SELECT 0 UNION ALL SELECT k + 1 FROM n WHERE k < 99999) \
         INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
         SELECT ?1 + k, 'raw_ticks', k, printf('%.*c', 240, 'x'), x'', ?2, NULL, ?3 FROM n",
        (block.0 * US, i64::from(G.0), block.1 * US),
    )
    .expect("moved rows");
    drop(conn);
    let (view, series) = (store.view(), store.series());
    let (ticks, gained) = crate::advice_measure_tests::peak_private_bytes(|| {
        crate::timeline::block_ticks(&view, &series, (block.0 * US, block.1 * US))
    });
    assert_eq!(
        (ticks, gained < 8 << 20),
        (Ok(crate::timeline::BlockTicks::None), true),
        "+{gained} bytes of private bytes"
    );
}

/// Item 643 (BC-3890): the ticks of a label block without raw rows come from its day's rollup row of each label series,
/// read by the day's midnight key, whatever rows the store holds at a `day` inside the day (D + k µs, which no writer
/// stores). With 2,000 such L1 rows of `label.state`, each holding a sample at 13:00, and its midnight row holding one
/// at 14:00, the block keeps the minute of 14:00 only and one read of the day holds one row. Before, every row of the
/// range was decoded and held (2,001 rows), and the minute of 13:00 counted as holding a tick.
#[test]
fn rollup_rows_off_the_midnight_of_a_label_day_are_not_read() {
    use perfy_store::rollup::{Level, RollupParams, compute, store};
    let store_ = LabelStore::build("moved-runs-643-rollup-day-key");
    let day = T0 + DAY;
    let block = (day + 12 * H, day + 16 * H);
    let state = store_.series()[0].id;
    let resolution = perfy_model::units::Resolution::new(1.0).expect("lsb");
    let rollup_at = |t: i64| {
        compute(
            Level::L1,
            ts(day),
            &[(ts(t), 1)],
            resolution,
            &RollupParams::default(),
        )
    };
    let conn = open(&store_.db, Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    store(&conn, state, ts(day), &rollup_at(day + 14 * H)).expect("midnight row");
    let off = rollup_at(day + 13 * H);
    for k in 1..=2_000 {
        store(&conn, state, Timestamp::from_micros(day * US + k), &off).expect("row off midnight");
    }
    conn.execute_batch("COMMIT").expect("commit");
    drop(conn);
    crate::timeline::seam::MOST_ROLLUP_ROWS.with(|m| m.set(0));
    let ticks = crate::timeline::block_ticks(
        &store_.view(),
        &store_.series(),
        (block.0 * US, block.1 * US),
    )
    .expect("ticks");
    let most = crate::timeline::seam::MOST_ROLLUP_ROWS.with(std::cell::Cell::get);
    assert_eq!(
        (ticks, most),
        (
            crate::timeline::BlockTicks::Buckets(vec![(
                (day + 14 * H) * US,
                (day + 14 * H + 60) * US
            )]),
            1
        )
    );
}

/// Item 633 (BC-3745): a label block whose ticks row was moved reads its ticks as unknown when `MAX_MOVED_BLOCKS + 1`
/// ticks rows of another group start with the block and the label group's a minute later, past the first
/// `MAX_MOVED_BLOCKS` rows of a listing of every group's ticks rows: `timeline::ticks_row_moved` asks only whether a
/// ticks row starts in the block (item 646), and the label series' listings, each read whole, find the label group's
/// row. A listing of every group's moved ticks rows cut at its bound and read as one in which no ticks row moved
/// would make the block read as holding no tick; item 646's existence test replaced that listing.
#[test]
fn a_label_block_whose_ticks_row_lies_past_the_cut_of_the_moved_ticks_rows_reads_its_ticks_as_unknown()
 {
    let store = LabelStore::build("moved-runs-633-ticks-rows");
    let (from, to) = (T0 + DAY + 12 * H, T0 + DAY + 16 * H);
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    for _ in 0..=MAX_MOVED_BLOCKS {
        conn.execute(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
             VALUES (?1, 'raw_ticks', 0, 'spoiled', x'', 7, NULL, ?2)",
            (from * US, to * US),
        )
        .expect("insert");
    }
    conn.execute_batch("COMMIT").expect("commit");
    store.ticks_moved(&[(from + 60, to)]);
    let ticks = crate::timeline::block_ticks(&store.view(), &store.series(), (from * US, to * US))
        .expect("ticks");
    assert_eq!(ticks, crate::timeline::BlockTicks::Unreadable);
}

/// Item 633 (BC-3745): when more process blocks moved to quarantine meet a read than
/// `recompute::MAX_QUARANTINED_PROCESS_BLOCKS`, the seconds from the last block read to the end of the range are one
/// unknown block, which names the bound: the rows not read start there or later, and one of them may hold the range's
/// seconds. `MAX_QUARANTINED_PROCESS_BLOCKS + 1` moved blocks of the day before the range (none reaches it), then one
/// within it. Without the bound every row was held; with a bound and no such block, the block within the range was
/// left out and its seconds read as seconds without process rows.
#[test]
fn process_blocks_moved_past_the_bound_leave_the_rest_of_the_range_unknown() {
    use crate::recompute::{MAX_QUARANTINED_PROCESS_BLOCKS, Unread, UnreadBlock};
    let store = Store::build("moved-runs-633-process-blocks", &[4]);
    let (from, to) = (T0 + DAY, T0 + DAY + H);
    let conn = open(&store.db, Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    let earlier = i64::try_from(MAX_QUARANTINED_PROCESS_BLOCKS).expect("bound") + 1;
    for start in (0..earlier).map(|k| T0 + k).chain([from + 60]) {
        conn.execute(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data) \
             VALUES (?1, 'proc_block', 0, 'spoiled', x'')",
            [start * US],
        )
        .expect("insert");
    }
    conn.execute_batch("COMMIT").expect("commit");
    let blocks =
        crate::recompute::undecodable_blocks(&store.view(), &[], ts(from), ts(to)).expect("blocks");
    let last_read = ts(T0 + earlier - 2);
    assert_eq!(
        blocks,
        [UnreadBlock {
            start: last_read,
            end: ts(to),
            cause: Unread::Quarantined(format!(
                "more than {MAX_QUARANTINED_PROCESS_BLOCKS} process blocks of {} to {} were moved to quarantine; \
                 those from this one on were not read",
                crate::format::utc(ts(T0)),
                crate::format::utc(ts(to))
            )),
        }]
    );
}
