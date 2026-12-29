//! The read side of the classifier's labels (analytics.md §11, §12; M6b): `query timeline` and
//! `query explain`.
//!
//! - `timeline` prints the labels of the last minutes: per second (runs of seconds with the same state,
//!   limiter, workload, reason and tags, from the `label.*` series) or per minute (from the label rollups),
//!   then the limiter episodes and workload sessions that overlap the range.
//! - `explain <utc>` recomputes the classifier over the stored data before that second
//!   ([`crate::recompute`], [`crate::recompute::WARM_UP_SECONDS`]) and prints the Explain trace of the second,
//!   with the stored record for comparison. Raw data is kept as long as the history size says (1 day to
//!   forever, #87); an older second has no trace.
//!
//! Resources are named by kind and a short entity label (GPU vendor and device id, disk model, the first
//! group of an interface GUID), never a serial number. Image names go through `perfy_model::sanitize`.

use crate::advice_reads::UnreadSpan;
use crate::format::{self, Table};
use crate::recompute;
use perfy_analyze::explain;
use perfy_analyze::label::{State, Tag, Tags};
use perfy_analyze::mapper::{disk_model, gpu_device};
use perfy_analyze::record::{self, Role, StoredLabel};
use perfy_analyze::score::{ResourceId, ResourceKind};
use perfy_analyze::shares::{Digits, listed};
use perfy_analyze::workload::Workload;
use perfy_collect::groups::LABEL_GROUP;
use perfy_model::identity::EntityKey;
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_store::label_rollup::{Combo, LabelRollup};
use perfy_store::rollup::Level;
use perfy_store::view::StoreView;
use perfy_wire::timeline::{MAX_SESSION_LIMITERS, MAX_TOP};
use std::collections::BTreeMap;

/// Up to this many minutes, a timeline is printed per second by default.
pub const PER_SECOND_MINUTES: u64 = 10;
/// Rows of a timeline at most (the rest is counted).
const MAX_ROWS: usize = 500;
/// Episodes and sessions listed at most.
const MAX_LISTED: usize = 50;

fn ctx<E: std::fmt::Display>(what: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// The stored per-second records of a range, by second, and the spans of the range whose records are unknown.
#[derive(Debug, Default)]
pub(crate) struct StoredRead {
    pub labels: Vec<StoredLabel>,
    /// Item 514 (BC-977): the spans in which a sealed block of a label series read does not decode, one per block and
    /// series (they can overlap): their seconds are left out of `labels`, as a record with a field that did not read
    /// is not the stored record (a `label.tags` block read as "no tag", a `label.state` block as no label).
    pub unread: Vec<UnreadSpan>,
    /// Item 531: the ticks (µs, in time order) left out of `labels` because a span of `unread` holds them: those for
    /// which a series read gave a point.
    pub skipped: Vec<i64>,
}

impl StoredRead {
    /// Item 531 (BC-977, BC-3577): the seconds this read leaves out, as spans of [`StoredRead::unread`] cut to the
    /// block's ticks: each stretch of skipped ticks ([`stretches`]) within its span; for a span that holds no skipped
    /// tick, the stretches of the block's ticks read over its whole extent ([`block_ticks`]: none when the block holds
    /// ticks only outside the span or holds no known tick, the span whole only when the block's ticks row does not
    /// decode or was moved to quarantine; item 592: the buckets of its day's numeric rollups that held a tick once its
    /// raw rows are deleted). Each keeps its span's cause and block. Item 609 (BC-3710): a span past the
    /// bound of moved blocks ([`UnreadSpan::past_bound`]) reads nothing and is left out whole, also where it holds
    /// skipped ticks (item 625).
    ///
    /// Item 625 (BC-3710): the output is the union of the spans' pieces, as disjoint pieces in time order. The spans
    /// are taken in groups that share their ticks ([`TickGroup`]): the spans past the bound first, then the spans that
    /// hold skipped ticks and the spans of each block, in the order of each group's first span. In a group, the spans
    /// are taken in time order and each is cut only over its part after the spans of the group before it (their ticks
    /// are the same there); each piece fills only the seconds no piece holds yet ([`Cover`]). So a second left out by
    /// several spans keeps the cause and block of the first group that leaves it out (a span past the bound names the
    /// whole range), and a span whose seconds the pieces before it hold gives nothing, nor is its block counted by
    /// [`unread_text`].
    ///
    /// BOUND: in each group a tick is visited once, as the parts are disjoint; once the pieces reach
    /// [`MAX_LEFT_OUT_PIECES`], the rest of every part is taken whole (its ticks then count as unknown, as for a span
    /// past the bound), so the pieces are at most `2 × MAX_LEFT_OUT_PIECES + 1` plus two per span ([`Cover::fill`])
    /// (before item 625, one per stretch of each span, cause included: spans times stretches with overlapping spans);
    /// one interrupt check per group, per span and per [`CONVERT_CHECK_EVERY`] stretches; for each block of a group,
    /// one read of a label series over the block (at most one UTC day), more only while a series gives no point there,
    /// then the quarantine queries of [`ticks_row_moved`] (one existence test, and only when it finds a moved ticks
    /// row, up to one listing of at most [`crate::advice_reads::MAX_MOVED_BLOCKS`] + 1 rows per label series, item
    /// 646) and at most one ticks row or two rollup rows per label series and UTC day ([`block_ticks`]), the ticks of
    /// one block held at a time (review 625-robustness-1: before, every block's ticks were kept until the end of the
    /// call).
    pub(crate) fn left_out(&self, view: &StoreView) -> Result<Vec<UnreadSpan>, String> {
        let mut ticks = BlockTickReads::new(view);
        self.left_out_with(|block| ticks.of(block))
    }

    /// [`StoredRead::left_out`] with the ticks of a block from `ticks_of` (the tests give them).
    pub(crate) fn left_out_with(
        &self,
        mut ticks_of: impl FnMut((i64, i64)) -> Result<BlockTicks, String>,
    ) -> Result<Vec<UnreadSpan>, String> {
        let mut spans: Vec<&UnreadSpan> = self.unread.iter().collect();
        spans.sort_by_key(|u| (u.from, u.to));
        let mut order: Vec<TickGroup> = Vec::new();
        let mut members: BTreeMap<TickGroup, Vec<usize>> = BTreeMap::new();
        for (i, u) in spans.iter().enumerate() {
            let group = if u.past_bound {
                TickGroup::PastBound
            } else if ticks_in(&self.skipped, u.from, u.to).is_empty() {
                TickGroup::Block(u.block)
            } else {
                TickGroup::Skipped
            };
            members
                .entry(group)
                .or_insert_with(|| {
                    order.push(group);
                    Vec::new()
                })
                .push(i);
        }
        // Review 625-correctness-1: the spans past the bound first, so that the range they stand for is named whole.
        order.sort_by_key(|g| *g != TickGroup::PastBound);
        let mut cover = Cover::default();
        let mut cut = 0usize;
        for group in order {
            crate::advice_cmd::checkpoint()?;
            let ticks = match group {
                TickGroup::Block(block) => Some(ticks_of(block)?),
                TickGroup::PastBound | TickGroup::Skipped => None,
            };
            // The end of the group's spans taken so far: a span is cut only over its part from there.
            let mut done = i64::MIN;
            for i in members.remove(&group).unwrap_or_default() {
                crate::advice_cmd::checkpoint()?;
                let Some(u) = spans.get(i) else { continue };
                let start = u.from.max(done);
                if start >= u.to {
                    continue;
                }
                done = u.to;
                let pieces = match (group, &ticks) {
                    _ if cover.full() => vec![(start, u.to)],
                    // Item 609 (review 609-robustness-1), item 625: a span past the bound of moved blocks stands for
                    // the whole range, not a block: its ticks are unknown, without a read over it, whatever ticks the
                    // read skipped.
                    (TickGroup::PastBound, _) => vec![(start, u.to)],
                    (TickGroup::Skipped, _) => {
                        stretches_from(ticks_in(&self.skipped, u.from, u.to), start, u.to)
                    }
                    (TickGroup::Block(_), Some(BlockTicks::Known(t))) => {
                        stretches_from(ticks_in(t, u.from, u.to), start, u.to)
                    }
                    (TickGroup::Block(_), Some(BlockTicks::Buckets(b))) => {
                        buckets_in(b, start, u.to)
                    }
                    (TickGroup::Block(_), Some(BlockTicks::Unreadable) | None) => {
                        vec![(start, u.to)]
                    }
                    (TickGroup::Block(_), Some(BlockTicks::None)) => Vec::new(),
                };
                for (a, b) in pieces {
                    cut += 1;
                    if cut.is_multiple_of(CONVERT_CHECK_EVERY) {
                        crate::advice_cmd::checkpoint()?;
                    }
                    if cover.full() {
                        // The rest of the part whole: its ticks count as unknown past the bound of pieces.
                        cover.fill(a, u.to, i);
                        break;
                    }
                    cover.fill(a, b, i);
                }
            }
        }
        Ok(cover
            .into_pieces()
            .into_iter()
            .filter_map(|(a, b, i)| {
                spans.get(i).map(|u| UnreadSpan {
                    from: a,
                    to: b,
                    ..(*u).clone()
                })
            })
            .collect())
    }
}

/// Item 625: the spans of a per-second read whose pieces come from the same ticks ([`StoredRead::left_out_with`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TickGroup {
    /// The spans past the bound of moved blocks ([`UnreadSpan::past_bound`]): left out whole.
    PastBound,
    /// The spans that hold skipped ticks ([`StoredRead::skipped`], one list for the read): cut to their stretches.
    Skipped,
    /// The spans of a block (its whole extent) that hold no skipped tick: cut to the block's ticks ([`block_ticks`]).
    Block((i64, i64)),
}

/// Item 625: pieces left out of a per-second read, at most this many before the rest of each span's part is taken
/// whole ([`StoredRead::left_out_with`]). A store's ticks one second apart make one stretch per run of ticks; ticks
/// 2 s apart over the longest per-second range (six hours) make 10,800.
pub(crate) const MAX_LEFT_OUT_PIECES: usize = 16_384;

/// Item 625 (review 625-correctness-2): the seconds left out so far, as disjoint pieces each naming the span that gave
/// it, and their union: a piece added fills only the seconds of the union's gaps, so that the pieces stay disjoint and
/// a second keeps the span that left it out first.
#[derive(Debug, Default)]
struct Cover {
    /// The union of the pieces: disjoint stretches `start → end` (µs), touching ones joined.
    union: BTreeMap<i64, i64>,
    /// The pieces: `[from, to)` (µs) and the index of their span.
    pieces: Vec<(i64, i64, usize)>,
}

impl Cover {
    /// Whether the pieces reached [`MAX_LEFT_OUT_PIECES`].
    fn full(&self) -> bool {
        self.pieces.len() >= MAX_LEFT_OUT_PIECES
    }

    /// Adds the seconds of `[a, b)` that no piece holds, as pieces of the span `who`. BOUND: the `k` stretches of the
    /// union it meets are joined into one and it adds at most `k + 1` pieces, so each call raises the count of pieces
    /// plus the count of the union's stretches by at most two, and each stretch of the union is met at most once (it is
    /// then joined).
    fn fill(&mut self, a: i64, b: i64, who: usize) {
        if a >= b {
            return;
        }
        let mut met: Vec<(i64, i64)> = Vec::new();
        for (&s, &e) in self.union.range(..=b).rev() {
            if e < a {
                break;
            }
            met.push((s, e));
        }
        met.reverse();
        let mut cur = a;
        for &(s, e) in &met {
            if s > cur {
                self.pieces.push((cur, s, who));
            }
            cur = cur.max(e);
        }
        if cur < b {
            self.pieces.push((cur, b, who));
        }
        let lo = met.first().map_or(a, |m| m.0.min(a));
        let hi = met.last().map_or(b, |m| m.1.max(b));
        for (s, _) in &met {
            self.union.remove(s);
        }
        self.union.insert(lo, hi);
    }

    /// The pieces in time order, those of one span that touch joined.
    fn into_pieces(mut self) -> Vec<(i64, i64, usize)> {
        self.pieces.sort_unstable_by_key(|p| p.0);
        let mut out: Vec<(i64, i64, usize)> = Vec::with_capacity(self.pieces.len());
        for p in self.pieces {
            match out.last_mut() {
                Some(last) if last.2 == p.2 && last.1 == p.0 => last.1 = p.1,
                _ => out.push(p),
            }
        }
        out
    }
}

/// Item 625: the stretches of `ticks` (in time order, all before `end`) cut to `[start, end)`: the stretches of the
/// ticks from `start` on, the first of them starting at `start` when the tick before `start` joins it ([`stretches`]),
/// or a stretch from `start` to that tick's second's end when it ends after `start`. The same seconds as
/// [`stretches`] of all of `ticks` cut to `[start, end)`, visiting only the ticks from `start` on.
fn stretches_from(ticks: &[i64], start: i64, end: i64) -> Vec<(i64, i64)> {
    let from = ticks.partition_point(|t| *t < start);
    let mut out = stretches(ticks.get(from..).unwrap_or_default(), end);
    let before = from.checked_sub(1).and_then(|i| ticks.get(i));
    if let Some(&t) = before {
        let to = t.saturating_add(1_000_000).min(end);
        match out.first_mut() {
            Some((a, _)) if a.saturating_sub(to) < TICK_JOIN_US => *a = start,
            _ if to > start => out.insert(0, (start, to)),
            _ => {}
        }
    }
    out
}

/// Item 592: the stretches of `buckets` ([`BlockTicks::Buckets`]: in time order, disjoint) cut to `[start, end)`.
/// BOUND: at most one per bucket.
fn buckets_in(buckets: &[(i64, i64)], start: i64, end: i64) -> Vec<(i64, i64)> {
    buckets
        .iter()
        .map(|&(a, b)| (a.max(start), b.min(end)))
        .filter(|(a, b)| a < b)
        .collect()
}

/// The ticks of `ticks` (in time order) in `[from, to)`.
fn ticks_in(ticks: &[i64], from: i64, to: i64) -> &[i64] {
    let a = ticks.partition_point(|t| *t < from);
    let b = ticks.partition_point(|t| *t < to);
    ticks.get(a..b.max(a)).unwrap_or_default()
}

/// Item 531: the stretches of `ticks` (in time order), each to its last tick's second and at most to `end`: a tick that
/// comes less than [`TICK_JOIN_US`] after the end of the stretch before joins it. BOUND: at most one per tick.
fn stretches(ticks: &[i64], end: i64) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = Vec::new();
    for &t in ticks {
        let to = t.saturating_add(1_000_000).min(end);
        match out.last_mut() {
            Some((_, b)) if t.saturating_sub(*b) < TICK_JOIN_US => *b = to.max(*b),
            _ => out.push((t, to)),
        }
    }
    out.retain(|(a, b)| a < b);
    out
}

/// Item 531 (BC-3577): what a reader knows of the ticks of a label block, read over the block's whole extent
/// ([`block_ticks`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BlockTicks {
    /// Its ticks (µs, in time order), from the first label series whose read gives a point in the block.
    Known(Vec<i64>),
    /// Item 592 (BC-3766): the block's raw rows are gone (the raw retention deleted its day) and its ticks are known
    /// only by the buckets of its day's numeric rollups of the label series ([`rollup_ticks`]): stretches (µs, in time
    /// order, disjoint, within the block) each of which held at least one tick, a minute each while the minute
    /// rollups are kept, an hour each once only the hour rollups are.
    Buckets(Vec<(i64, i64)>),
    /// No series gives a point and the label group's ticks row of the block does not decode or was moved to
    /// quarantine, or a rollup of a label series of its day does not decode: its ticks are unknown, so every second of
    /// the block may have held one.
    Unreadable,
    /// No series gives a point, no ticks row of the block is known to be unread, and no stored rollup of a label series
    /// holds a sample in the block: the block holds no known tick (its raw rows and its day's rollups were deleted, or
    /// it held none).
    ///
    /// Item 646, residual (finding timeline-4): a block whose chunk of every label series failed to decode, or was
    /// moved to quarantine, before its day's first daily job is counted by no numeric rollup of the label series (the
    /// job rolls the day up before the writer moves the rows it met). Once the raw retention has deleted its day, it
    /// gives `None`, and its minutes read as Not recorded instead of Not read. It could be told apart in most cases:
    /// its day still holds rollup rows of a label series (those of the day's other blocks; [`day_buckets`] sees them)
    /// with no bucket in the block, and the label series' listings of moved blocks name its chunks, whereas a moved
    /// block whose day's rollups are gone, for which `None` is the answer
    /// (`advice_reads_tests::a_moved_label_block_without_raw_rows_or_rollups_has_no_not_read_span`), finds no rollup
    /// row; the two match only when every label block of the day failed before the job. It is left as it is (review
    /// 646-tests-2): the test would add one listing per label series to every such block read from the rollups, and
    /// only a damaged store makes the chunk of every label series of a block fail.
    None,
}

/// Item 531 (BC-3577): the ticks of the label block `[from, to)` (µs, its whole extent): those of the first of `series`
/// (the label group's, the state first) whose read gives a point there; a chunk moved to quarantine reads as samples
/// without a value at its ticks, a chunk that does not decode gives none and the next series is read. When none gives
/// one, [`BlockTicks::Unreadable`] if a read met the group's ticks row not decoding, or the ticks row of a block
/// starting in the range was moved to quarantine ([`ticks_row_moved`]). Item 592 (BC-3767): else, when a read met a
/// chunk that does not decode in place (every label series' chunk of the block then failed), the ticks of the group's
/// ticks row of the block ([`ticks_of_row`]); before, such a block gave [`BlockTicks::None`] while its ticks row
/// decoded. Item 592 (BC-3766): else the buckets of the block's day's numeric rollups of the label series
/// ([`rollup_ticks`]), which outlive the raw rows: before, a block moved to quarantine gave [`BlockTicks::None`] once
/// the raw retention had deleted its day, while its quarantine row and its day's label rollups stayed.
///
/// BOUND: one read of a series over the block while the reads give no point, at most one per label series; then
/// (item 646) the quarantine queries of [`ticks_row_moved`]: one existence test of a moved ticks row starting in the
/// block, and only when it finds one, at most one listing per label series of at most
/// [`crate::advice_reads::MAX_MOVED_BLOCKS`] + 1 moved blocks; then one ticks row of at most
/// [`perfy_store::ticks::MAX_BLOB`] bytes, or at most two rollup reads per label series and UTC day of the block, each
/// one search of the key (level, series, midnight) holding at most one row, whatever else the store holds
/// ([`rollup_ticks`], item 643).
pub(crate) fn block_ticks(
    view: &StoreView,
    series: &[&perfy_store::catalogue::SeriesEntry],
    (from, to): (i64, i64),
) -> Result<BlockTicks, String> {
    let (a, b) = (Timestamp::from_micros(from), Timestamp::from_micros(to));
    #[cfg(test)]
    seam::WIDEST_BLOCK_READ.with(|w| w.set(w.get().max(to.saturating_sub(from))));
    let mut chunk_unread = false;
    for e in series {
        crate::advice_cmd::checkpoint()?;
        let read = view.read_series(e.id, a, b).map_err(ctx("labels"))?;
        if !read.points.is_empty() {
            let mut t: Vec<i64> = read.points.iter().map(|p| p.ts.micros()).collect();
            t.sort_unstable();
            t.dedup();
            return Ok(BlockTicks::Known(t));
        }
        if read
            .corrupt
            .iter()
            .any(|c| c.origin == perfy_store::quarantine::Origin::RawTicks)
        {
            return Ok(BlockTicks::Unreadable);
        }
        chunk_unread |= read
            .corrupt
            .iter()
            .any(|c| c.origin == perfy_store::quarantine::Origin::RawChunk);
    }
    if ticks_row_moved(view, series, (a, b))? {
        return Ok(BlockTicks::Unreadable);
    }
    if chunk_unread {
        return ticks_of_row(view, (from, to));
    }
    rollup_ticks(view, series, (from, to))
}

/// Item 592 (BC-3767): the ticks in `[from, to)` (µs) of the label group's ticks row of the block that starts at
/// `from`, read when every label series' chunk of the block failed to decode in place: [`BlockTicks::Known`], or
/// [`BlockTicks::Unreadable`] when the row is not found (the block was compacted into another), is refused by its size
/// cap or does not decode. BOUND: one row of at most [`perfy_store::ticks::MAX_BLOB`] bytes, decoded once.
fn ticks_of_row(view: &StoreView, (from, to): (i64, i64)) -> Result<BlockTicks, String> {
    use perfy_store::relabel::RelabelError;
    use perfy_store::view::ViewError;
    let blob = match view.ticks_row(LABEL_GROUP.id, Timestamp::from_micros(from)) {
        Ok(Some((blob, _))) => blob,
        Ok(None) | Err(ViewError::Relabel(RelabelError::Corrupt(_))) => {
            return Ok(BlockTicks::Unreadable);
        }
        Err(e) => return Err(format!("labels: {e}")),
    };
    Ok(match perfy_store::ticks::decode_ticks(&blob) {
        Ok(ticks) => BlockTicks::Known(
            ticks
                .into_iter()
                .map(Timestamp::micros)
                .filter(|t| (from..to).contains(t))
                .collect(),
        ),
        Err(_) => BlockTicks::Unreadable,
    })
}

/// Item 592 (BC-3766): the ticks of the label block `[from, to)` (µs) as the numeric rollups of its UTC days keep them,
/// once the raw retention deleted its raw rows: for each day, the buckets in which a series of `series` (the label
/// group's) holds a valid sample, from the minute rollups (L1) when the day holds one of them, else from the hour
/// rollups (L2, once the minute retention deleted the day's L1 rows), cut to the block and merged where they touch
/// ([`BlockTicks::Buckets`]). Every label series shares the group's ticks, so a bucket counted by any of them held a
/// tick; a series whose chunk was moved before the day's rollups counts none there, the others do.
/// [`BlockTicks::Unreadable`] when a rollup row of the level read does not decode (the ticks it held are unknown);
/// [`BlockTicks::None`] without any bucket, also for a block whose chunk of every label series failed or was moved
/// before its day's first daily job, which no rollup counts (item 646, a residual stated at [`BlockTicks::None`]).
///
/// BOUND: per UTC day of the block (one: a block never crosses midnight), at most two rollup rows per label series
/// (L1, then L2 when the day holds no L1 row), each decoded and dropped before the next, of at most
/// [`perfy_store::rollup::MAX_BLOB`] bytes; one flag per bucket of the level (1,440 at most) for the day; out, at most
/// one stretch per bucket of the block. Item 643 (BC-3890): each read is that of the day's key (level, series, day)
/// ([`StoreView::rollup_day`]), one search of the key's index and one row at most, whatever rows the store holds at a
/// `day` inside the day (D + k µs, which no writer stores); before, a range read over `[day, day + 24 h)` decoded and
/// held every such row, and once it kept only the midnight row, it still stepped through each of them (review
/// 643-correctness-1).
fn rollup_ticks(
    view: &StoreView,
    series: &[&perfy_store::catalogue::SeriesEntry],
    (from, to): (i64, i64),
) -> Result<BlockTicks, String> {
    use perfy_store::rollup::{DAY_US, day_start};
    let mut out: Vec<(i64, i64)> = Vec::new();
    let mut day = day_start(Timestamp::from_micros(from)).micros();
    while day < to {
        let next = day.saturating_add(DAY_US);
        if next <= day {
            break;
        }
        let Some((bucket, held)) = day_buckets(view, series, day)? else {
            return Ok(BlockTicks::Unreadable);
        };
        let mut start = day;
        for h in held {
            let end = start.saturating_add(bucket);
            let (a, b) = (start.max(from), end.min(to));
            if h && a < b {
                match out.last_mut() {
                    Some((_, last)) if *last == a => *last = b,
                    _ => out.push((a, b)),
                }
            }
            start = end;
        }
        day = next;
    }
    Ok(if out.is_empty() {
        BlockTicks::None
    } else {
        BlockTicks::Buckets(out)
    })
}

/// [`rollup_ticks`] of the UTC day that starts at `day` (µs): the bucket length of the level read (µs) and, for each
/// bucket of the day, whether a label series holds a valid sample there (no bucket held when the day has no rollup row
/// of either level); `None` when a rollup row of the level read does not decode.
fn day_buckets(
    view: &StoreView,
    series: &[&perfy_store::catalogue::SeriesEntry],
    day: i64,
) -> Result<Option<(i64, Vec<bool>)>, String> {
    let a = Timestamp::from_micros(day);
    for level in Level::ALL {
        let mut held = vec![false; level.rows()];
        let mut stored = false;
        for e in series {
            crate::advice_cmd::checkpoint()?;
            let read = view
                .rollup_day(e.id, level, a)
                .map_err(ctx("label rollups"))?;
            #[cfg(test)]
            seam::MOST_ROLLUP_ROWS.with(|m| {
                m.set(
                    m.get()
                        .max(read.days.len().saturating_add(read.corrupt.len())),
                );
            });
            if !read.corrupt.is_empty() {
                return Ok(None);
            }
            for (_, rollup) in &read.days {
                stored = true;
                for (h, row) in held.iter_mut().zip(&rollup.rows) {
                    *h |= row.count > 0;
                }
            }
        }
        if stored {
            return Ok(Some((level.bucket_us(), held)));
        }
    }
    Ok(Some((Level::L1.bucket_us(), Vec::new())))
}

/// Test seam of [`block_ticks`] (item 609, review 609-robustness-1): the widest extent it read over on this thread;
/// item 643: the most rollup rows one read of a label series' day held.
#[cfg(test)]
pub(crate) mod seam {
    use std::cell::Cell;

    thread_local! {
        /// The widest `[from, to)` (µs) [`super::block_ticks`] read the label series over on this thread.
        pub(crate) static WIDEST_BLOCK_READ: Cell<i64> = const { Cell::new(0) };
        /// The most rollup rows, decoded or reported as corrupt, that one read of a label series at one level over a
        /// UTC day ([`super::day_buckets`]) held on this thread.
        pub(crate) static MOST_ROLLUP_ROWS: Cell<usize> = const { Cell::new(0) };
    }
}

/// Whether the label group's ticks row of a block that starts in `[from, to)` was moved to quarantine: a label series
/// of `series` lists, among its quarantined blocks, one that starts there and is not a chunk
/// ([`perfy_store::quarantine::QuarantinedBlock::chunk`] false: a `raw_ticks` row of the label group, which every label
/// series' listing holds). Item 608 (BC-3763): a chunk listed at the start of another group's moved ticks row is not
/// the label group's ticks row; before, a start was taken where any group's ticks row moved
/// ([`StoreView::quarantined`] names no group) and every label series listed a row, chunk or not, so a block whose
/// label chunks were all moved read as without known ticks. False without a series or without any ticks row moved
/// there.
///
/// Item 646 (BC-3893): the first step asks only whether a ticks row of any group starts in the block
/// ([`StoreView::quarantined_any`], an `EXISTS` that stops at the first such row); before, it read every such row with
/// its reason ([`StoreView::quarantined`]) only to test whether the list was empty, about 1 GB for 10^6 crafted rows
/// (estimated) within the pool's 5 s time-out. When one starts there, the label series' listings decide, whatever
/// the number of other groups' ticks rows: those never make the block's ticks unknown.
///
/// BOUND: one existence test (no row held; without an index on the start, a test that finds no row visits every
/// quarantine row), then, only when it finds one, at most one listing per label series of at most
/// [`crate::advice_reads::MAX_MOVED_BLOCKS`] + 1 rows, the first listing read whole deciding.
fn ticks_row_moved(
    view: &StoreView,
    series: &[&perfy_store::catalogue::SeriesEntry],
    (from, to): (Timestamp, Timestamp),
) -> Result<bool, String> {
    if series.is_empty() {
        return Ok(false);
    }
    let moved = view
        .quarantined_any(perfy_store::quarantine::Origin::RawTicks, from, to)
        .map_err(ctx("quarantine"))?;
    if !moved {
        return Ok(false);
    }
    for e in series {
        let listed = view
            .quarantined_blocks(
                LABEL_GROUP.id,
                e.id,
                from,
                to,
                crate::advice_reads::MAX_MOVED_BLOCKS,
            )
            .map_err(ctx("quarantine"))?;
        if listed
            .blocks
            .iter()
            .any(|q| !q.chunk && from <= q.ts && q.ts < to)
        {
            return Ok(true);
        }
        // Every label series lists the group's ticks rows, so one listing read whole that holds none decides.
        if !listed.more {
            return Ok(false);
        }
        // Item 609 (BC-3570): a listing cut at its bound may leave out the row sought; the next series' listing may be
        // whole (another series has other chunks), else the block's ticks are taken as unknown rather than as none.
    }
    Ok(true)
}

/// The label group's series of `entries`, the state first ([`block_ticks`] reads the first that gives a point).
fn label_series(
    entries: &[perfy_store::catalogue::SeriesEntry],
) -> Vec<&perfy_store::catalogue::SeriesEntry> {
    let mut out: Vec<&perfy_store::catalogue::SeriesEntry> = entries
        .iter()
        .filter(|e| e.group == LABEL_GROUP.id)
        .collect();
    out.sort_by_key(|e| e.metric != "label.state");
    out
}

/// Item 531: the ticks of the blocks of a per-second read ([`block_ticks`]), the catalogue read once;
/// [`StoredRead::left_out_with`] asks each block once and holds one block's ticks at a time (item 625: before, a copy
/// of a block's ticks per span).
struct BlockTickReads<'v> {
    view: &'v StoreView,
    entries: Option<Vec<perfy_store::catalogue::SeriesEntry>>,
}

impl<'v> BlockTickReads<'v> {
    fn new(view: &'v StoreView) -> Self {
        BlockTickReads {
            view,
            entries: None,
        }
    }

    fn of(&mut self, block: (i64, i64)) -> Result<BlockTicks, String> {
        if self.entries.is_none() {
            self.entries = Some(self.view.series().map_err(ctx("catalogue"))?);
        }
        let series = label_series(self.entries.as_deref().unwrap_or_default());
        block_ticks(self.view, &series, block)
    }
}

/// Item 531: a skipped tick that comes less than this after the end of the stretch before (µs; its last tick's second)
/// joins it, so that ticks a little more than a second apart make one stretch; a whole second without a tick ends it.
const TICK_JOIN_US: i64 = 1_000_000;

/// The stored per-second records of `[from, to)`, by second, from every label series (the tests' whole records).
#[cfg(test)]
pub(crate) fn stored(
    view: &StoreView,
    from: Timestamp,
    to: Timestamp,
) -> Result<StoredRead, String> {
    stored_fields(view, (from, to), |_| true)
}

/// The stored per-second records of `[from, to)`, by second, from the label series of the fields `field` accepts (by
/// metric): those a reader uses. Item 514 (BC-3321): a block of the series of another field that does not decode
/// changes nothing, that field being unset as it is not read; one of a field read leaves its seconds out
/// ([`StoredRead::unread`]).
pub(crate) fn stored_fields(
    view: &StoreView,
    (from, to): (Timestamp, Timestamp),
    field: impl Fn(&str) -> bool,
) -> Result<StoredRead, String> {
    let entries = view.series().map_err(ctx("catalogue"))?;
    stored_labels(
        view,
        &entries,
        (from, to),
        field,
        &mut crate::advice_reads::SeriesReads::plain(),
    )
}

/// Whether `metric` is a resource's role series (`label.role.*`): the dominant resource and the resources ON.
pub(crate) fn role_field(metric: &str) -> bool {
    record::resource_metric(metric).is_some_and(|(_, role)| role)
}

/// The label series of a per-second run's fields ([`key_of`], [`per_second`], the pipe's runs): the state, the
/// workload, the reason, the confidence, the tags and the roles (the limiter and the resources also on).
pub(crate) fn run_field(metric: &str) -> bool {
    matches!(
        metric,
        "label.state" | "label.workload" | "label.reason" | "label.confidence" | "label.tags"
    ) || role_field(metric)
}

/// The label series of Explain's stored record ([`stored_record_line`]): the state, the workload, the confidence, the
/// tags, the version and the roles (the dominant resource).
fn record_field(metric: &str) -> bool {
    matches!(
        metric,
        "label.state" | "label.workload" | "label.confidence" | "label.tags" | "label.version"
    ) || role_field(metric)
}

/// Item 637 (review 637-robustness-1, BC-3771, BC-3875): the spans not read that one [`stored_labels`] call holds at
/// most, every label series read together. A stored block gives one span per series and window, so an ordinary range
/// holds a few per series; this many needs thousands of damaged or moved label blocks in one range.
pub(crate) const LABEL_SPANS_MAX: usize = 16_384;

/// The stored records of `[from, to)` from the label series whose metric `wanted` accepts, read through `reads`
/// (item 504: the Advice cross scan reads only the series it uses and keeps their decoded blocks for its next blocks).
/// A label's fields of the series not read are unset. ADVICE-PARTS (BC-1111): each point names its series by index
/// instead of a copy of the series' metric and entity (two allocations per label point; with the per-tick map, about
/// half of the cross scan's label time on the 14-day measure store, docs/dev/overhead.md §8). Item 514 (BC-977): the
/// seconds of a block of a series read that does not decode are left out and their span is returned
/// ([`StoredRead::unread`]).
///
/// Item 637 (BC-3771, BC-3875): BOUND of the spans returned: at most [`LABEL_SPANS_MAX`]; a read whose spans would take
/// the call past it ends the call with an error (the cross scan takes the block as unreadable, a timeline, Explain or
/// Compare request refuses with it), so the call holds at most [`LABEL_SPANS_MAX`] spans plus those of the read in
/// hand (its corrupt rows plus 5,120, item 609). Review 637-robustness-1: before, the bound was a read's bound times
/// the label series read, whose number the catalogue sets without a cap (one `label.clock.reference` series per CPU
/// package entity); 10,000 such series with 1,024 moved rows of the label group each in one cross-scan block gave
/// 10,240,000 spans (computed). The callers keep the spans for one range at a time (a Compare piece, a cross-scan block
/// of at most 4 h 15 min, a timeline or Explain request) and need each span's block, cause and kind, so no holder
/// replaces them. The range's label points are held beside them (`by_tick`), one per sample a series read returns.
pub(crate) fn stored_labels(
    view: &StoreView,
    entries: &[perfy_store::catalogue::SeriesEntry],
    (from, to): (Timestamp, Timestamp),
    wanted: impl Fn(&str) -> bool,
    reads: &mut crate::advice_reads::SeriesReads,
) -> Result<StoredRead, String> {
    let labels: Vec<(&perfy_store::catalogue::SeriesEntry, EntityKey)> = entries
        .iter()
        .filter(|e| e.group == LABEL_GROUP.id && wanted(&e.metric))
        .filter_map(|e| Some((e, EntityKey::parse(&e.entity).ok()?)))
        .collect();
    let mut by_tick: BTreeMap<i64, Vec<(usize, Option<f64>)>> = BTreeMap::new();
    let mut unread: Vec<UnreadSpan> = Vec::new();
    for (k, (e, _)) in labels.iter().enumerate() {
        crate::advice_cmd::checkpoint()?;
        let read = reads.read_known(view, e, from, to).map_err(ctx("labels"))?;
        if unread.len().saturating_add(read.unread.len()) > LABEL_SPANS_MAX {
            return Err(format!(
                "labels: more than {LABEL_SPANS_MAX} stored label blocks in the range could not be read"
            ));
        }
        unread.extend(read.unread);
        for p in read.points {
            by_tick
                .entry(p.ts.micros())
                .or_default()
                .push((k, p.usable()));
        }
    }
    // R476-B1: the conversion of a long range takes as long as its reads, so it stops at the job's interrupt too.
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    // Item 609 (BC-3710): each tick is looked up in the union of the spans, not checked against every span.
    let unknown = crate::advice_reads::SpanUnion::of(&unread);
    for (n, (t, values)) in by_tick.into_iter().enumerate() {
        if n % CONVERT_CHECK_EVERY == 0 {
            crate::advice_cmd::checkpoint()?;
        }
        if unknown.holds(t) {
            skipped.push(t);
            continue;
        }
        let l = StoredLabel::from_values(
            Timestamp::from_micros(t),
            values.iter().filter_map(|(k, v)| {
                labels
                    .get(*k)
                    .map(|(e, entity)| (e.metric.as_str(), entity, *v))
            }),
        );
        if l.state.is_some() {
            out.push(l);
        }
    }
    Ok(StoredRead {
        labels: out,
        unread,
        skipped,
    })
}

/// Item 514 (BC-977): what a timeline or an Explain says of labels left out because their stored block does not decode:
/// the earliest block's seconds left out (from its first span's start to its last span's end) and its cause, and how
/// many other blocks; `None` without one. Item 531 (BC-3577): a block cut into several spans (the stretches of its
/// ticks) is one block, counted by its whole extent ([`UnreadSpan::block`]).
pub(crate) fn unread_text(unread: &[UnreadSpan]) -> Option<String> {
    let mut spans: Vec<&UnreadSpan> = unread.iter().collect();
    spans.sort_by_key(|u| (u.from, u.to));
    let first = *spans.first()?;
    let to = spans
        .iter()
        .filter(|u| u.block == first.block)
        .map(|u| u.to)
        .max()
        .unwrap_or(first.to);
    let mut blocks: Vec<(i64, i64)> = spans.iter().map(|u| u.block).collect();
    blocks.sort_unstable();
    blocks.dedup();
    let more = match blocks.len().saturating_sub(1) {
        0 => String::new(),
        1 => "; 1 more stored label block not read".to_owned(),
        n => format!("; {n} more stored label blocks not read"),
    };
    Some(sanitize::text(
        &format!(
            "labels from {} to {} not read, left out ({}){more}",
            format::utc(Timestamp::from_micros(first.from)),
            format::utc(Timestamp::from_micros(to)),
            first.cause,
        ),
        sanitize::MAX_LINE,
    ))
}

/// One minute, µs: the bucket of the L1 label rollups.
const MINUTE_US: i64 = 60_000_000;

/// Item 531 (BC-977, BC-3492): the spans of `[from, to)` whose seconds the per-minute timeline leaves out for a label
/// block whose samples are unknown, from the label rollups `read` of that range. The rollups leave out the seconds of a
/// block of a series that places a second in them (`label_rollup::leaves_seconds_out`) moved to quarantine (the whole
/// block, also once a relabel wrote it again: [`crate::advice_reads::unread_blocks`], review 581-correctness-1), and a
/// day computed from raw data has no second where a block it read does not decode in place and the seconds hold no
/// state (`read.corrupt`). A span is one of those blocks cut to the minutes of the rollups that hold no second (a
/// block moved after its day's rollups were written left them whole, and its minutes are read) and that hold a tick of
/// the block read over its whole extent ([`block_ticks`], BC-3577): all of them when the block's ticks row does not
/// decode or was moved to quarantine, item 592 (BC-3766) those that meet a bucket of the block's day's numeric rollups
/// of the label series that held a tick once the raw retention deleted its day's rows (a minute while the minute
/// rollups are kept, an hour once only the hour rollups are), none when the block holds no known tick, so that the time
/// without ticks inside a block (the service stopped) stays a gap whatever the range asked.
/// The cause names the block (an in-place row by its group's labels, as `LabelRead::corrupt` does not name the
/// series). In time order, without overlap: each block gives only its part after the end of the blocks before it (in
/// time order of their starts), so where blocks of different extents overlap, a minute of the overlap that the earlier
/// block leaves in (it holds none of its ticks) and the later one would leave out (its ticks are unknown, or it holds
/// one of them) is not named (review 625-tests-1, the cut that [`StoredRead::left_out`] no longer makes; such
/// overlapping blocks come from a damaged store).
///
/// BOUND: one quarantine query per label series; for each block, one read of a label series over its whole extent (at
/// most one UTC day), more only while a series gives no point there, then the quarantine queries of
/// [`ticks_row_moved`] (one existence test, and only when it finds a moved ticks row, up to one listing of at most
/// [`crate::advice_reads::MAX_MOVED_BLOCKS`] + 1 rows per label series, item 646) and at most one ticks row or two
/// rollup rows per label series and UTC day ([`block_ticks`]); each minute of the range visited at most once.
/// Item 609 (review 609-robustness-1): a range that meets more moved blocks of a series than
/// [`crate::advice_reads::MAX_MOVED_BLOCKS`] gives one span over the range ([`UnreadSpan::past_bound`]), whose ticks
/// are taken as unknown without a read: every minute of it that holds no second in the rollups is left out.
pub(crate) fn minute_unread(
    view: &StoreView,
    read: &perfy_store::label_rollup::LabelRead,
    (from, to): (Timestamp, Timestamp),
) -> Result<Vec<UnreadSpan>, String> {
    let minutes: std::collections::BTreeSet<i64> = read
        .days
        .iter()
        .flat_map(|r| {
            r.buckets
                .iter()
                .filter(|b| b.seconds > 0)
                .map(move |b| r.bucket_start(b).micros())
        })
        .collect();
    let mut blocks: Vec<UnreadSpan> = Vec::new();
    for c in &read.corrupt {
        let end = view
            .block_end(LABEL_GROUP.id, c.ts)
            .map_err(ctx("labels"))?;
        let (a, b) = (
            c.ts.micros().max(from.micros()),
            end.micros().min(to.micros()),
        );
        if a < b {
            blocks.push(UnreadSpan {
                from: a,
                to: b,
                cause: format!(
                    "labels: the block of {} does not decode ({})",
                    format::utc(c.ts),
                    c.reason
                )
                .into(),
                quarantined: false,
                block: (c.ts.micros(), end.micros()),
                past_bound: false,
            });
        }
    }
    let entries = view.series().map_err(ctx("catalogue"))?;
    let inputs: Vec<&perfy_store::catalogue::SeriesEntry> = entries
        .iter()
        .filter(|e| {
            e.group == LABEL_GROUP.id && perfy_store::label_rollup::leaves_seconds_out(&e.metric)
        })
        .collect();
    for e in &inputs {
        crate::advice_cmd::checkpoint()?;
        blocks.extend(
            crate::advice_reads::unread_blocks(view, e, &[], (from, to)).map_err(ctx("labels"))?,
        );
    }
    blocks.sort_by_key(|u| (u.from, u.to));
    let series = label_series(&entries);
    let mut out: Vec<UnreadSpan> = Vec::new();
    let mut done = i64::MIN;
    let mut visited = 0usize;
    for u in blocks {
        let start = u.from.max(done);
        if start >= u.to {
            continue;
        }
        done = done.max(u.to);
        // The minutes of the block's ticks; `None`: its ticks are unknown, every minute may hold one. Item 609 (review
        // 609-robustness-1): a span past the bound of moved blocks stands for the whole range, not a block, and is not
        // read over.
        let known = if u.past_bound {
            BlockTicks::Unreadable
        } else {
            block_ticks(view, &series, u.block)?
        };
        let ticks: Option<std::collections::BTreeSet<i64>> = match known {
            BlockTicks::Known(t) => Some(
                ticks_in(&t, start, u.to)
                    .iter()
                    .map(|p| p.div_euclid(MINUTE_US).saturating_mul(MINUTE_US))
                    .collect(),
            ),
            BlockTicks::Buckets(b) => Some(bucket_minutes(&b, start, u.to)),
            BlockTicks::Unreadable => None,
            BlockTicks::None => continue,
        };
        let mut piece: Option<(i64, i64)> = None;
        let flush = |piece: &mut Option<(i64, i64)>, out: &mut Vec<UnreadSpan>| {
            if let Some((a, b)) = piece.take() {
                out.push(UnreadSpan {
                    from: a,
                    to: b,
                    ..u.clone()
                });
            }
        };
        let mut m = start.div_euclid(MINUTE_US).saturating_mul(MINUTE_US);
        while m < u.to {
            visited += 1;
            if visited.is_multiple_of(CONVERT_CHECK_EVERY) {
                crate::advice_cmd::checkpoint()?;
            }
            let next = m.saturating_add(MINUTE_US);
            let (a, b) = (m.max(start), next.min(u.to));
            let left = !minutes.contains(&m) && ticks.as_ref().is_none_or(|t| t.contains(&m));
            if !left {
                flush(&mut piece, &mut out);
            } else {
                match &mut piece {
                    Some((_, end)) => *end = b,
                    None => piece = Some((a, b)),
                }
            }
            if next <= m {
                break;
            }
            m = next;
        }
        flush(&mut piece, &mut out);
    }
    Ok(out)
}

/// Item 592: the starts (µs) of the minutes that meet a stretch of `buckets` ([`BlockTicks::Buckets`]: in time order,
/// disjoint) cut to `[start, end)`. BOUND: the buckets being disjoint, at most one per minute of `[start, end)` plus
/// one per bucket.
fn bucket_minutes(buckets: &[(i64, i64)], start: i64, end: i64) -> std::collections::BTreeSet<i64> {
    let mut out = std::collections::BTreeSet::new();
    for (a, b) in buckets_in(buckets, start, end) {
        let mut m = a.div_euclid(MINUTE_US).saturating_mul(MINUTE_US);
        while m < b {
            out.insert(m);
            let next = m.saturating_add(MINUTE_US);
            if next <= m {
                break;
            }
            m = next;
        }
    }
    out
}

/// Seconds converted by [`stored_labels`] between two checks of the job's interrupt.
const CONVERT_CHECK_EVERY: usize = 4096;

/// A short, identifier-free label of an entity.
pub fn entity_label(e: &EntityKey) -> String {
    match e.kind() {
        "gpu" => gpu_device(e).unwrap_or_else(|| "gpu".to_owned()),
        "disk" => disk_model(e).map_or_else(|| "disk".to_owned(), |m| sanitize::text(&m, 40)),
        "net" => {
            let id = e.as_str().trim_start_matches("net/{");
            format!("{{{}...}}", id.get(..8).unwrap_or(id))
        }
        _ => String::new(),
    }
}

/// The GPU names of the latest inventory snapshot by PCI ids (`gpu.N.device` -> `gpu.N.name`, upper case ids), and
/// of the GPUs it no longer lists by their last-known names (LE-11, BC-375; a failed read of those adds none, and a
/// row it refuses names none, reported by `perfy-collector doctor`, item 519); empty without a snapshot.
fn gpu_names(view: &StoreView) -> BTreeMap<String, String> {
    let Ok(Some(snapshot)) = view.latest_inventory() else {
        return BTreeMap::new();
    };
    let mut names: BTreeMap<String, String> = (0..perfy_analyze::score::MAX_INSTANCES)
        .filter_map(|i| {
            let device = snapshot.get(&format!("gpu.{i}.device"))?;
            let name = snapshot.get(&format!("gpu.{i}.name"))?;
            Some((device.to_ascii_uppercase(), name.to_owned()))
        })
        .collect();
    let now = std::time::Instant::now();
    let deadline = now
        .checked_add(crate::ipc::last_names::READ_MAX)
        .unwrap_or(now);
    for last in view
        .last_names(&snapshot, deadline)
        .map(|read| read.names)
        .unwrap_or_default()
    {
        if last.family == perfy_store::last_names::Family::Gpu {
            names.entry(last.id).or_insert(last.name);
        }
    }
    names
}

/// [`entity_label`], with a GPU named from `gpu_names` when the inventory names its PCI ids.
fn device_label(e: &EntityKey, gpu_names: &BTreeMap<String, String>) -> String {
    let label = entity_label(e);
    match e.kind() {
        "gpu" => gpu_names
            .get(&label.to_ascii_uppercase())
            .map_or(label, |name| sanitize::text(name, 80)),
        _ => label,
    }
}

/// `CPU_ALL`, `GPU 1002:7550`, `DISK Samsung SSD ...`.
pub fn resource_label(kind: ResourceKind, entity: &EntityKey) -> String {
    let e = entity_label(entity);
    if e.is_empty() {
        kind.name().to_owned()
    } else {
        format!("{} {e}", kind.name())
    }
}

fn workload_name(w: Option<Workload>) -> &'static str {
    w.map_or("-", Workload::name)
}

fn hms(t: Timestamp) -> String {
    format::utc(t).get(11..19).unwrap_or_default().to_owned()
}

fn percent(v: Option<f64>) -> String {
    v.map_or_else(|| "-".to_owned(), |v| format!("{:.0} %", v * 100.0))
}

fn tags_text(t: Tags) -> String {
    if t.is_empty() {
        "-".to_owned()
    } else {
        t.to_string()
    }
}

/// What a run of seconds shares.
#[derive(PartialEq)]
struct RunKey {
    state: Option<State>,
    limiter: Option<(ResourceKind, EntityKey)>,
    workload: Option<Workload>,
    reason: Option<perfy_analyze::label::LabelReason>,
    tags: Tags,
}

fn key_of(l: &StoredLabel) -> RunKey {
    RunKey {
        state: l.state,
        limiter: l.dominant().map(|d| (d.kind, d.entity.clone())),
        workload: l.workload,
        reason: l.reason,
        tags: l.tags,
    }
}

/// The runs of `labels` (in time order): index ranges of consecutive seconds with the same state, limiter,
/// workload, reason and tags. The rows of `query timeline` and the runs of the pipe's `Timeline` (protocol 3).
pub(crate) fn second_runs(labels: &[StoredLabel]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < labels.len() {
        let key = key_of(&labels[i]);
        let mut j = i + 1;
        while j < labels.len()
            && labels[j].t.micros_since(labels[j - 1].t) == 1_000_000
            && key_of(&labels[j]) == key
        {
            j += 1;
        }
        out.push(i..j);
        i = j;
    }
    out
}

/// Per-second rows: runs of consecutive seconds with the same label.
fn per_second(labels: &[StoredLabel]) -> String {
    let mut t = Table::new(&[
        ("from", false),
        ("to", false),
        ("s", true),
        ("state", false),
        ("limiter", false),
        ("also on", false),
        ("workload", false),
        ("confidence", true),
        ("reason", false),
        ("tags", false),
    ]);
    let mut rows = 0;
    for range in second_runs(labels) {
        let run = &labels[range];
        let first = &run[0];
        let confidences: Vec<f64> = run.iter().filter_map(|l| l.confidence).collect();
        let mean = (!confidences.is_empty())
            .then(|| confidences.iter().sum::<f64>() / confidences.len() as f64);
        let also: Vec<String> = first
            .on()
            .filter(|r| r.role != Some(Role::Dominant))
            .map(|r| resource_label(r.kind, &r.entity))
            .collect();
        if rows < MAX_ROWS {
            t.row(vec![
                hms(first.t),
                hms(run[run.len() - 1].t),
                run.len().to_string(),
                first.state.map_or("?", State::name).to_owned(),
                first
                    .dominant()
                    .map_or_else(|| "-".to_owned(), |d| resource_label(d.kind, &d.entity)),
                if also.is_empty() {
                    "-".to_owned()
                } else {
                    also.join(", ")
                },
                workload_name(first.workload).to_owned(),
                percent(mean),
                first.reason.map_or("-", |r| r.name()).to_owned(),
                tags_text(first.tags),
            ]);
        }
        rows += 1;
    }
    let mut out = t.render();
    if rows > MAX_ROWS {
        out.push_str(&format!("... and {} more run(s)\n", rows - MAX_ROWS));
    }
    out
}

fn combo_text(r: &LabelRollup, c: &Combo) -> String {
    let state = State::from_code(c.state).map_or("?", State::name);
    let limiter = c
        .dominant
        .and_then(|i| r.resources.get(i))
        .map(|(kind, e)| {
            let kind = record::resource_metric(&format!("label.role.{kind}")).map(|(k, _)| k);
            match (kind, EntityKey::parse(e)) {
                (Some(k), Ok(e)) => resource_label(k, &e),
                _ => "?".to_owned(),
            }
        });
    let w = c.workload.and_then(Workload::from_code);
    match limiter {
        Some(l) => format!("{state} {l} {}", workload_name(w)),
        None => format!("{state} {}", workload_name(w)),
    }
}

/// Per-minute rows from the label rollups.
fn per_minute(days: &[LabelRollup], from: Timestamp, to: Timestamp) -> String {
    let mut t = Table::new(&[
        ("minute", false),
        ("s", true),
        ("main label", false),
        ("its s", true),
        ("other labels", false),
        ("confidence", true),
        ("tags (s)", false),
    ]);
    let mut rows = 0;
    for r in days {
        for b in &r.buckets {
            let start = r.bucket_start(b);
            if start < from || start >= to {
                continue;
            }
            let mut combos = b.combos.clone();
            combos.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let Some((main, n)) = combos.first() else {
                continue;
            };
            let others: Vec<String> = combos
                .iter()
                .skip(1)
                .take(2)
                .map(|(c, n)| format!("{} {n} s", combo_text(r, c)))
                .collect();
            let mut tags = b.tags.clone();
            tags.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let tag_text: Vec<String> = tags
                .iter()
                .take(3)
                .filter_map(|(bit, n)| {
                    let tag = Tag::all().iter().find(|t| **t as u8 == *bit)?;
                    Some(format!("{} {n}", tag.name()))
                })
                .collect();
            if rows < MAX_ROWS {
                t.row(vec![
                    format::utc(start)
                        .get(11..16)
                        .unwrap_or_default()
                        .to_owned(),
                    b.seconds.to_string(),
                    combo_text(r, main),
                    n.to_string(),
                    if others.is_empty() {
                        "-".to_owned()
                    } else {
                        others.join(", ")
                    },
                    percent(b.mean_confidence()),
                    if tag_text.is_empty() {
                        "-".to_owned()
                    } else {
                        tag_text.join(", ")
                    },
                ]);
            }
            rows += 1;
        }
    }
    let mut out = t.render();
    if rows > MAX_ROWS {
        out.push_str(&format!("... and {} more minute(s)\n", rows - MAX_ROWS));
    }
    out
}

fn kind_of(code: u8) -> Option<ResourceKind> {
    record::kind_of_code(code)
}

/// Item 597 (BC-911): the episode or session rows of a range that a read left out: the older ones past
/// `labels::MAX_ROWS` (the store reads the newest) and those whose blob did not decode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RowsLeftOut {
    pub older: u64,
    pub corrupt: usize,
}

impl RowsLeftOut {
    pub(crate) fn of<T>(read: &perfy_store::labels::Read<T>) -> Self {
        RowsLeftOut {
            older: read.left_out,
            corrupt: read.corrupt.len(),
        }
    }
}

/// Item 597 (BC-911): the note of an episode or session read that reached `labels::MAX_ROWS` (`what`: "episodes" or
/// "sessions"; the Timeline reply and `query timeline`), in the words of the event read's note
/// (`ipc::sessions_wire::events_note`).
pub(crate) fn rows_cap_note(what: &str, older: u64) -> String {
    format!(
        "the range holds more than {} {what}: the newest were read, {older} older one(s) were not",
        perfy_store::labels::MAX_ROWS
    )
}

/// "cl.exe 27 %, link.exe under 1 %": the first images of an episode or a session, those the window receives, with
/// their shares by its rounding rule (item 623, A-08): the others are part of the rest; "-" without one.
fn top_images(top: &[(String, f64)]) -> String {
    let named = top.get(..MAX_TOP).unwrap_or(top);
    let parts: Vec<f64> = named.iter().map(|(_, share)| *share).collect();
    let images: Vec<String> = named
        .iter()
        .zip(listed(&parts, 1.0, Digits::Whole))
        .map(|((image, _), share)| format!("{} {share}", sanitize::text(image, sanitize::MAX_NAME)))
        .collect();
    if images.is_empty() {
        "-".to_owned()
    } else {
        images.join(", ")
    }
}

fn episodes_text(view: &StoreView, from: Timestamp, to: Timestamp) -> Result<String, String> {
    let read = view.episodes(from, to).map_err(ctx("episodes"))?;
    let mut t = Table::new(&[
        ("start", false),
        ("end", false),
        ("s", true),
        ("resource", false),
        ("sustained", false),
        ("confidence", true),
        ("workload", false),
        ("tags", false),
        ("top images", false),
    ]);
    for e in read.rows.iter().take(MAX_LISTED) {
        let resource = match (kind_of(e.resource), EntityKey::parse(&e.entity)) {
            (Some(k), Ok(entity)) => resource_label(k, &entity),
            _ => "?".to_owned(),
        };
        t.row(vec![
            format::utc(e.start),
            format::utc(e.end),
            (e.end.micros_since(e.start) / 1_000_000).to_string(),
            resource,
            if e.sustained { "yes" } else { "no" }.to_owned(),
            percent(Some(e.confidence)),
            workload_name(e.workload.and_then(Workload::from_code)).to_owned(),
            tags_text(Tags::from_bits(e.tags)),
            top_images(&e.top),
        ]);
    }
    let mut out = format!("episodes ({}):\n", read.rows.len());
    if !read.rows.is_empty() {
        out.push_str(&t.render());
    }
    if read.rows.len() > MAX_LISTED {
        out.push_str(&format!("... and {} more\n", read.rows.len() - MAX_LISTED));
    }
    if read.left_out > 0 {
        out.push_str(&format!(
            "note: {}\n",
            rows_cap_note("episodes", read.left_out)
        ));
    }
    if !read.corrupt.is_empty() {
        out.push_str(&format!(
            "note: {} episode row(s) could not be read\n",
            read.corrupt.len()
        ));
    }
    Ok(out)
}

fn sessions_text(view: &StoreView, from: Timestamp, to: Timestamp) -> Result<String, String> {
    let read = view.sessions(from, to).map_err(ctx("sessions"))?;
    let mut t = Table::new(&[
        ("start", false),
        ("end", false),
        ("workload", false),
        ("s", true),
        ("limiters (share of its seconds)", false),
        ("top images", false),
        ("fps p50/p1", false),
    ]);
    for s in read.rows.iter().take(MAX_LISTED) {
        let mut limiters = s.limiters.clone();
        limiters.sort_by_key(|l| std::cmp::Reverse(l.2));
        // Item 623 (A-08): the window's rounding rule, over the limiters the window receives.
        limiters.truncate(MAX_SESSION_LIMITERS);
        let parts: Vec<f64> = limiters.iter().map(|l| f64::from(l.2)).collect();
        let limiters: Vec<String> = limiters
            .iter()
            .zip(listed(&parts, f64::from(s.seconds), Digits::Whole))
            .filter(|(_, share)| !share.is_zero())
            .take(3)
            .map(|((k, e, _), share)| {
                let name = match (kind_of(*k), EntityKey::parse(e)) {
                    (Some(k), Ok(e)) => resource_label(k, &e),
                    _ => "?".to_owned(),
                };
                format!("{name} {share}")
            })
            .collect();
        let fps = match (s.fps_p50, s.fps_p1) {
            (None, None) => "-".to_owned(),
            (a, b) => format!(
                "{}/{}",
                a.map_or("-".to_owned(), |v| format!("{v:.1}")),
                b.map_or("-".to_owned(), |v| format!("{v:.1}"))
            ),
        };
        t.row(vec![
            format::utc(s.start),
            format::utc(s.end),
            workload_name(Workload::from_code(s.workload)).to_owned(),
            s.seconds.to_string(),
            if limiters.is_empty() {
                "-".to_owned()
            } else {
                limiters.join(", ")
            },
            top_images(&s.top),
            fps,
        ]);
    }
    let mut out = format!("sessions ({}):\n", read.rows.len());
    if !read.rows.is_empty() {
        out.push_str(&t.render());
    }
    if read.rows.len() > MAX_LISTED {
        out.push_str(&format!("... and {} more\n", read.rows.len() - MAX_LISTED));
    }
    if read.left_out > 0 {
        out.push_str(&format!(
            "note: {}\n",
            rows_cap_note("sessions", read.left_out)
        ));
    }
    // Item 597 (BC-911): as for the episodes, the rows left out are said.
    if !read.corrupt.is_empty() {
        out.push_str(&format!(
            "note: {} session row(s) could not be read\n",
            read.corrupt.len()
        ));
    }
    Ok(out)
}

/// How a timeline is printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Per {
    Second,
    Minute,
}

/// `query timeline`: the labels of `[end - minutes, end)`.
pub fn render_timeline(
    view: &StoreView,
    minutes: u64,
    end: Timestamp,
    per: Option<Per>,
) -> Result<String, String> {
    let span = i64::try_from(minutes)
        .unwrap_or(i64::MAX)
        .saturating_mul(60_000_000);
    // Whole seconds: the range ends after the last complete second before `end`.
    let end = Timestamp::from_micros(end.micros().div_euclid(1_000_000).saturating_mul(1_000_000));
    let from = Timestamp::from_micros(end.micros().saturating_sub(span));
    let per = per.unwrap_or(if minutes <= PER_SECOND_MINUTES {
        Per::Second
    } else {
        Per::Minute
    });
    let mut out = format!(
        "labels from {} to {} ({minutes} min, per {})\n",
        format::utc(from),
        format::utc(end),
        match per {
            Per::Second => "second",
            Per::Minute => "minute",
        }
    );
    match per {
        Per::Second => {
            // Item 514 (BC-3321): the runs' fields and the version of the count line, not every label series.
            let read = stored_fields(view, (from, end), |m| run_field(m) || m == "label.version")?;
            // Item 531 (BC-3577): the seconds left out, cut to the ticks of their blocks.
            let left = read.left_out(view)?;
            let labels = read.labels;
            if labels.is_empty() {
                // Item 514 (BC-132): labels stored but not read say nothing of the classifier's source.
                out.push_str(if left.is_empty() {
                    "no label in the range (the online classifier runs with the native source)\n"
                } else {
                    "no label read in the range\n"
                });
            } else {
                let versions: Vec<u32> = {
                    let mut v: Vec<u32> = labels.iter().filter_map(|l| l.version).collect();
                    v.sort_unstable();
                    v.dedup();
                    v
                };
                out.push_str(&format!(
                    "{} second(s) labelled; classifier version {}\n",
                    labels.len(),
                    versions
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                out.push_str(&per_second(&labels));
            }
            // Item 514 (BC-977): seconds whose stored label block does not decode are unknown, not unlabelled; item 531:
            // the note names the seconds left out (the ticks of the block), not the block's extent.
            if let Some(text) = unread_text(&left) {
                out.push_str(&format!("note: {text}\n"));
            }
        }
        Per::Minute => {
            let read = view
                .label_rollups(Level::L1, from, end)
                .map_err(ctx("label rollups"))?;
            let seconds: u32 = read
                .days
                .iter()
                .flat_map(|d| d.buckets.iter())
                .map(|b| b.seconds)
                .sum();
            // Item 531 (BC-3492): the minutes the rollups leave out for a label block whose samples are unknown.
            let unread = minute_unread(view, &read, (from, end))?;
            if seconds == 0 {
                out.push_str(if unread.is_empty() {
                    "no label in the range (the online classifier runs with the native source)\n"
                } else {
                    "no label read in the range\n"
                });
            } else {
                out.push_str(&per_minute(&read.days, from, end));
            }
            if !read.corrupt_days.is_empty() {
                out.push_str(&format!(
                    "note: {} stored day(s) of label rollups could not be read and were recomputed\n",
                    read.corrupt_days.len()
                ));
            }
            if let Some(text) = unread_text(&unread) {
                out.push_str(&format!("note: {text}\n"));
            }
        }
    }
    out.push_str(&episodes_text(view, from, end)?);
    out.push_str(&sessions_text(view, from, end)?);
    Ok(out)
}

/// `query explain <utc>`: the Explain trace of one second, recomputed from the stored data with the classifier's
/// configuration `cfg` (the `[analytics]` app map the collector runs with).
pub fn render_explain(
    view: &StoreView,
    at: Timestamp,
    cfg: &perfy_analyze::ClassifierConfig,
) -> Result<String, String> {
    let at = Timestamp::from_micros(at.micros().div_euclid(1_000_000).saturating_mul(1_000_000));
    let from = Timestamp::from_micros(
        at.micros()
            .saturating_sub(recompute::WARM_UP_SECONDS.saturating_mul(1_000_000)),
    );
    // The seconds after `at` that its centred S̃ reads (DEC-224): the stored label was settled with them; and
    // those that tell whether unlabelled seconds after it end their run (`label_feed`).
    let ahead = i64::try_from(perfy_analyze::pipeline::LOOKAHEAD).unwrap_or(0);
    let after = ahead
        .saturating_add(1)
        .saturating_add(crate::label_feed::RUN_END_SECONDS)
        .saturating_add(1);
    let to = Timestamp::from_micros(at.micros().saturating_add(after.saturating_mul(1_000_000)));
    let mut data = recompute::read(view, from, to)?.with_config(cfg.clone());
    let Some(explanation) = data.explain(at) else {
        // L3 (BC-977, items 513 and 528): the second's input could not be read (its process block or the label that
        // tells whether its process rows were thinned does not decode; since item 571 Explain reads a second of a
        // block of its samples that does not decode from the series that decode). Its data is stored: "no stored
        // data", which the window shows as raw data expired, would be wrong. A second that is not stored
        // stays "no stored data", also between two seconds that were not read. Each cause has its own words, which the
        // window says in its own sentence (BC-132: the thinning label's answer read as the process block's).
        if let Some(n) = data.not_read_at(at) {
            let what = match n.cause {
                recompute::Cause::Processes(_) => NOT_READ,
                recompute::Cause::Samples { .. } => MEASUREMENTS_NOT_READ,
                recompute::Cause::Thinning { .. } => LABELS_NOT_READ,
            };
            let text = format!("{what} at {}: {}", format::utc(at), not_read_cause(n));
            return Err(sanitize::text(&text, sanitize::MAX_LINE));
        }
        // Item 528 (BC-3453): a time of a block whose ticks do not decode: the store cannot tell whether it holds it.
        if let Some(u) = data.unplaced_at(at) {
            let text = format!(
                "{MEASUREMENTS_NOT_READ} at {}: {}",
                format::utc(at),
                unplaced_cause(u)
            );
            return Err(sanitize::text(&text, sanitize::MAX_LINE));
        }
        return Err(format!(
            // Item 447: raw data is kept as long as the history size says (#87), not always 30 days.
            "no stored data at {} (raw data is kept as long as the history size in Settings says; the second \
             must be one of the 1 s group)",
            format::utc(at)
        ));
    };
    let mut out = format!(
        "explain {} (recomputed from the stored data since {}; {} s of warm-up)\n",
        format::utc(at),
        format::utc(from),
        data.inputs.iter().filter(|i| i.t < at).count()
    );
    // The seconds of the recomputed range that were not read: the classifier stepped over them as over a gap.
    for n in &data.not_read {
        out.push_str(&format!(
            "not read: {} s from {} to {}, which the recompute skips as a gap: {}\n",
            n.seconds,
            format::utc(n.first),
            format::utc(n.last),
            not_read_cause(n)
        ));
    }
    // Item 571 (BC-3454): the seconds read without the undecodable samples of their block (the relabel leaves them
    // out).
    for n in &data.read_without {
        out.push_str(&format!(
            "read without: {} s from {} to {}, which the recompute reads from the series that decode: {}\n",
            n.seconds,
            format::utc(n.first),
            format::utc(n.last),
            not_read_cause(n)
        ));
    }
    // Item 571: the second itself, which the window says in a note beside the trace. The line names no writer of the
    // stored label (571-tests-1): the relabel writes labels too, and a block it relabelled can be damaged later.
    if let Some(n) = data.read_without_at(at) {
        out.push_str(&format!(
            "{EXPLAINED_WITHOUT} {}: {}; this second is recomputed from the series that decode, so the explanation \
             can differ from the label stored for it, which Perfy computed with them\n",
            unread_series(&n.cause),
            not_read_cause(n)
        ));
    }
    // Item 528 (BC-3453): the blocks whose ticks do not decode, of which the recompute has no second.
    for u in data
        .unplaced
        .iter()
        .filter(|u| u.start < to && u.end > from)
    {
        out.push_str(&format!(
            "not read: {} to {}, which the recompute skips as a gap: {}\n",
            format::utc(u.start),
            format::utc(u.end),
            unplaced_cause(u)
        ));
    }
    // Item 528 (BC-3404): the series no label depends on whose block holding the second does not decode.
    for b in data.series_unread.iter().filter(|b| b.holds(at.micros())) {
        out.push_str(&format!(
            "measurements not read: {}: the block of {} does not decode ({}); the recompute reads its seconds without \
             it, as no label depends on it\n",
            b.metric,
            format::utc(b.start),
            b.reason
        ));
    }
    // Item 528: the stored label versions that do not decode, whose seconds the recompute steps as labelled ones.
    for b in data
        .labelled
        .iter()
        .flat_map(|l| &l.unread)
        .filter(|b| b.touches(from, to))
    {
        out.push_str(&format!(
            "labels not read: {}: the block of {} does not decode ({}); the recompute steps its seconds as seconds \
             the online classifier labelled\n",
            b.metric,
            format::utc(b.start),
            b.reason
        ));
    }
    // Item 528: the stored reference clocks that do not decode, which the recompute rebuilds from the run it reads.
    for b in data
        .references_unread
        .iter()
        .filter(|b| b.touches(from, to))
    {
        out.push_str(&format!(
            "labels not read: {}: the block of {} does not decode ({}); the recompute takes the reference clock of an \
             all-core run under way at its start from the seconds it reads\n",
            b.metric,
            format::utc(b.start),
            b.reason
        ));
    }
    // Item 517 (BC-3329): the inventory snapshots the recompute's read of the machine facts refused or did not reach.
    if let Some(text) = data.facts_left_out.text() {
        out.push_str(&format!("note: {text}\n"));
    }
    // Resource names: the classifier's indexes ("GPU 0", the trace's words) and their devices; a GPU by the name
    // its driver registers (inventory `gpu.N.name`), else its PCI ids.
    let gpu_names = gpu_names(view);
    let names: Vec<String> = data
        .layout
        .gpus
        .iter()
        .enumerate()
        .map(|(i, e)| format!("GPU {i} = {}", device_label(e, &gpu_names)))
        .chain(
            data.layout
                .disks
                .iter()
                .enumerate()
                .map(|(i, e)| format!("Disk {i} = {}", entity_label(e))),
        )
        .chain(
            data.layout
                .nets
                .iter()
                .enumerate()
                .map(|(i, e)| format!("Network {i} = {}", entity_label(e))),
        )
        .collect();
    if !names.is_empty() {
        out.push_str(&format!("resources: {}\n", names.join(", ")));
    }
    out.push_str(&explanation.render());
    // Item 528 (BC-3421): the stored seconds of the range the recompute could not read, which the online classifier
    // read, are a cause of a difference too, and so are the samples it read them without (item 571).
    let unread = !data.not_read.is_empty()
        || !data.read_without.is_empty()
        || data.unplaced.iter().any(|u| u.start < to && u.end > from);
    out.push_str(&stored_record_line(
        view,
        &explanation,
        at,
        &gpu_names,
        unread,
    )?);
    // Explain notes carry image names: every line goes through sanitize.
    Ok(out
        .lines()
        .map(|l| sanitize::text(l, sanitize::MAX_LINE) + "\n")
        .collect())
}

/// The start of Explain's error for a stored second whose process rows could not be read (L3, BC-977, items 513 and
/// 528): the pipe sends it as `BadRequest` (`timeline_wire::explain`), and the window, which matches these words, says
/// it in its own sentence.
pub const NOT_READ: &str = "process rows not read";

/// The start of Explain's error for a time of a block of the analysed group whose ticks do not decode (item 528), sent
/// and matched as [`NOT_READ`]. A stored second whose samples of a series that can change its label do not decode got
/// it too, until item 571 explained such a second from the series that decode ([`EXPLAINED_WITHOUT`]); the window
/// still matches it from an older service.
pub const MEASUREMENTS_NOT_READ: &str = "measurements not read";

/// The start of Explain's error for a stored second without stored process rows whose stored label, which tells
/// whether the store thinned them, could not be read (item 528), sent and matched as [`NOT_READ`].
pub const LABELS_NOT_READ: &str = "labels not read";

/// The start of the line of Explain's answer for a second recomputed without the samples of a series that can change
/// its label, whose stored block does not decode (item 571, BC-3454): "explained without <series>[ and N more series]:
/// <why>; ...". The window matches these words and says it in a note of its own beside the trace, naming the series
/// between them and the first ": ".
pub const EXPLAINED_WITHOUT: &str = "explained without";

/// The series a [`recompute::Cause::Samples`] names, as the line [`EXPLAINED_WITHOUT`] starts with them: the first
/// one's metric, and the count of the others.
fn unread_series(cause: &recompute::Cause) -> String {
    match cause {
        recompute::Cause::Samples {
            metric, more: 0, ..
        } => metric.clone(),
        recompute::Cause::Samples { metric, more, .. } => {
            format!("{metric} and {more} more series")
        }
        // Only samples are read without; another cause names no series.
        recompute::Cause::Processes(_) | recompute::Cause::Thinning { .. } => {
            "some stored data".to_owned()
        }
    }
}

/// Why the seconds of the block `u` were not read (item 528, BC-3453).
fn unplaced_cause(u: &recompute::UnplacedBlock) -> String {
    format!(
        "the ticks of the block of {} do not decode ({}), so the store cannot tell which of its seconds it holds",
        format::utc(u.start),
        u.reason
    )
}

/// Why the seconds of `n` were not read (L3, BC-977, items 513 and 528).
fn not_read_cause(n: &recompute::NotRead) -> String {
    let block = format::utc(n.block);
    match &n.cause {
        // The process block that holds them does not decode, stored or moved to quarantine.
        recompute::Cause::Processes(cause) => format!("the process block of {block} {cause}"),
        recompute::Cause::Samples {
            metric,
            reason,
            more: 0,
        } => format!("the samples of {metric} in the block of {block} do not decode ({reason})"),
        recompute::Cause::Samples {
            metric,
            reason,
            more,
        } => format!(
            "the samples of {metric} and of {more} more series in the block of {block} do not decode ({metric}: \
             {reason})"
        ),
        // 528-tests-1: the confidence does not tell whether a second was idle (its state does), but whether the store
        // thinned the rows of an idle one.
        recompute::Cause::Thinning { metric, reason } => format!(
            "the stored labels of the block of {block}, which tell whether the store thinned the process rows of its \
             seconds, do not decode ({metric}: {reason})"
        ),
    }
}

/// The stored record line of the second `at` under its explanation, with a note when they differ. N3C-F01: the
/// tags count too (a tag whose state outlasts the recomputed range differed without a note); differing stored tags
/// are printed. `unread`: the recompute could not read some stored seconds of its range ([`difference_cause`]).
pub(crate) fn stored_record_line(
    view: &StoreView,
    explanation: &perfy_analyze::explain::Explanation,
    at: Timestamp,
    gpu_names: &BTreeMap<String, String>,
    unread: bool,
) -> Result<String, String> {
    let to = Timestamp::from_micros(at.micros().saturating_add(1_000_000));
    // Item 514 (BC-3321): the fields of the line, not every label series.
    let stored = stored_fields(view, (at, to), record_field)?;
    // Item 514 (BC-977): a record whose stored label block does not decode is unknown, never "none".
    if let Some(u) = stored.unread.first() {
        return Ok(format!(
            "stored record: not read ({})\n",
            sanitize::text(&u.cause, sanitize::MAX_LINE)
        ));
    }
    let Some(s) = stored.labels.first() else {
        return Ok("stored record: none\n".to_owned());
    };
    let same_tags = s.tags == explanation.label.tags;
    let same = s.state == Some(explanation.label.state)
        && s.dominant().map(|d| d.kind) == explanation.label.dominant.map(|d: ResourceId| d.kind)
        && s.workload == explanation.label.workload
        && same_tags;
    Ok(format!(
        "stored record: {}, dominant {}, workload {}, confidence {}{}{}\n",
        s.state.map_or("?", explain::state_text),
        s.dominant().map_or_else(
            || "-".to_owned(),
            |d| {
                let device = device_label(&d.entity, gpu_names);
                if device.is_empty() {
                    explain::kind_text(d.kind).to_owned()
                } else {
                    format!("{} {device}", explain::kind_text(d.kind))
                }
            }
        ),
        s.workload.map_or("-", explain::workload_text),
        percent(s.confidence),
        if same_tags {
            String::new()
        } else if s.tags.is_empty() {
            ", tags -".to_owned()
        } else {
            format!(", tags {}", s.tags)
        },
        if same {
            String::new()
        } else {
            difference_cause(
                s.version,
                &missing_agent_tags(s.tags, explanation.label.tags),
                unread,
            )
        }
    ))
}

/// The tags that need the GPU readings of Perfy's agent (board power, hotspot, memory activity: the ADLX, ADL and
/// NVML series): no other source sets them.
const AGENT_GPU_TAGS: [Tag; 3] = [Tag::Power, Tag::Thermal, Tag::VramBw];

/// The tags of `recomputed` that need the agent's GPU readings and that `stored` lacks (LE-02).
pub(crate) fn missing_agent_tags(stored: Tags, recomputed: Tags) -> Vec<Tag> {
    AGENT_GPU_TAGS
        .into_iter()
        .filter(|t| recomputed.contains(*t) && !stored.contains(*t))
        .collect()
}

/// H4-04 (BC-1053): why the stored record of a second differs from the explanation, which uses this build's rules
/// ([`record::CLASSIFIER_VERSION`]). A record written by another classifier version differs because the rules
/// changed, not because of the warm-up history. A record of this version, or of no stated version, that lacks a
/// tag the explanation draws from the agent's GPU readings (`missing`) was labelled without those readings: until
/// LE-02 was fixed the online classifier read only the series registered before it started, and the agent always
/// declares its series later. Any other difference of such a record comes from the online classifier's longer
/// history, and when the recompute could not read some stored seconds of its range (`unread`: the "not read" lines
/// above the explanation), from those seconds too, which the online classifier read (item 528, BC-3421: the note put
/// the difference down to the earlier start alone).
pub(crate) fn difference_cause(
    stored_version: Option<u32>,
    missing: &[Tag],
    unread: bool,
) -> String {
    let current = record::CLASSIFIER_VERSION;
    match stored_version {
        Some(v) if v < current => format!(
            " (differs: this second was labelled by an older version of Perfy's classifier (version {v}); \
             the explanation uses the current rules (version {current}))"
        ),
        Some(v) if v > current => format!(
            " (differs: this second was labelled by a newer version of Perfy's classifier (version {v}); \
             the explanation uses the rules of this build (version {current}))"
        ),
        _ if !missing.is_empty() => format!(
            " (differs: the stored record lacks {}, from the GPU readings of Perfy's agent, which the online \
             classifier did not have for this second; earlier builds of Perfy did not read the series registered \
             after the classifier started)",
            missing
                .iter()
                .map(|t| t.name())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ if unread => " (differs: the stored record had more history; the online classifier started earlier, and it \
                         read the stored data that the recompute could not read, named above)"
            .to_owned(),
        _ => {
            " (differs: the stored record had more history; the online classifier started earlier)"
                .to_owned()
        }
    }
}

#[cfg(test)]
#[path = "timeline_tests.rs"]
pub(crate) mod tests;
