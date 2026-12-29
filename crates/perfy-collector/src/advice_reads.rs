//! Item 504 (ADVICE-READS, F4 of `docs/design/review-notes/performance-hunt-2026-12-20.md`): the readers of the Advice
//! evaluation that read their series in many short ranges keep the decoded sealed blocks of each series' last read
//! for the next one (`perfy_store::kept_blocks::DecodedBlocks`, item 260):
//!
//! - the readers of one-hour slices of the game and AI sessions (the game VRAM, the AI placement, the X3D placement,
//!   the Windows game list) and the VRAM history read per session: they go back in time slice by slice, so a 4 h
//!   block, or a day once compacted, is decoded once for its slices instead of once per slice;
//! - the cross scan, which reads the label series, clocks and temperature limits of its blocks: the blocks of the
//!   same day that it reads one after the other are decoded once. It goes through its blocks in the rank of their
//!   hours, not in time order, so a day it comes back to after another day is decoded again, as before. Keeping
//!   more than each series' last read was measured on the 14-day measure store (`docs/dev/overhead.md` section 8.7):
//!   keeping every block that fits in the bound made more decodes (ticks and chunk blobs) than the last read once
//!   the bound was full (240 against 132), and keeping all of them (25 MiB) the same 132.
//!
//! The result is that of plain reads: the store uses a kept block only for the same stored bytes
//! (`StoreView::read_series_kept`, property-tested in perfy-store
//! `reader::tests::kept_reads_equal_reads_as_the_rows_change`; differential tests against plain reads in
//! `advice_reads_tests`).
//!
//! Bound: a reader keeps at most [`KEPT_BYTES`] of decoded blocks, in a value it owns for its own reads and drops when
//! it ends. The readers of an evaluation run one after the other, so an evaluation holds at most [`KEPT_BYTES`] of
//! them at a time (test `advice_reads_tests::each_reader_keeps_at_most_its_bound_of_decoded_blocks`); nothing is kept
//! from one evaluation to the next.
//!
//! Item 514 (LABEL-UNDECODABLE, BC-977): a sealed block of a series that does not decode gives none of its ticks to a
//! read (`RawRead::corrupt` names it), so its seconds would read as seconds without a sample of the series: "no tag",
//! "no GAME second", "no GPU memory". [`SeriesReads::read_known`] gives the spans of the read's range whose samples are
//! unknown ([`UnreadSpan`]), and each reader treats them through its existing path for what it could not read: the
//! cross scan counts their hours as unreadable, the GAME seconds leave their day out (a read error of the whole window
//! until item 529, `workload_cmd::GameFold::read_day`), the slice readers and the VRAM
//! history leave their seconds out and count them ([`UnreadSeconds`], named in the Inputs paragraph; the AI
//! placement's `label.tags` only from its offload medians, BC-3404), the cross scan's clock reads fail as a read
//! error does, the cool-start clock leaves out the runs they hold (BC-2509); the headroom leaves their seconds out, as
//! a second counts there only with its three label values. A reader reads only the series it uses (BC-3321), so that a
//! block of another one changes nothing.
//!
//! Item 529 (QUARANTINE-CHUNKS, BC-977): the spans also come from the raw rows moved to quarantine. The daily job moves
//! the undecodable rows its steps meet to quarantine (`Writer::quarantine`), and so does an upgrade's blob rewrite; a
//! moved chunk reads as samples without a value, with no corrupt row, so that from the next night on its seconds read
//! as seconds without the series again. Since schema v3 the quarantine row keeps the group, the series and the block
//! end, and [`unread_spans`] adds the span of each such row of the series read (its chunks and its group's ticks rows),
//! so every reader above treats it as a block that does not decode. A row moved before schema v3 keeps no series and
//! still reads as samples without a value (advisor.md §12.5a).
//!
//! Item 530 (POINTS-READERS, BC-977): the other readers of a raw series (the day-0 memory, SoC voltage, disks, network
//! and drive health reads, the newest readings of D16, D18 and D19, the CPU telemetry, the AI sessions' and NVMe
//! episodes' reads, Compare's means and the doctor's self-cost) read through [`read_known`] too, and each leaves out
//! what an unknown span would decide; [`NotReadSeries`] keeps the spans per series for the day-0 rules
//! (`perfy_analyze::advice::inputs::NotRead`) and the Inputs lines (advisor.md §12.5a).
//!
//! Item 557 (ROLLUP-READERS, BC-977): the readers of envelopes (`StoreView::query_series`: D11's fill levels and long
//! writes, D17's free space, D16's envelope before its window, H1-01's daily memory peaks and the doctor's gap list)
//! read through [`query_known`], whose spans come from `QueryResult::corrupt`, the stored rows the query could not
//! decode and returned as a gap (a rollup row's span is its UTC day).
//!
//! Item 584 (ENVELOPE-MOVED-ROWS, BC-977): a raw row moved to quarantine gives an envelope a span over the part of the
//! range the query read from raw data (`QueryResult::raw_from`), as the same row left undecodable in place does. Over a
//! rolled-up day it gives one only where the day's stored rollup holds no sample of the row's block (the daily job
//! wrote it once the row no longer decoded); a rollup written while the row decoded holds them, and the block gives
//! no span there. On such a day the moved row differs from the row left in place, which reads as a gap (the query
//! reads no raw row of a rolled-up day, so it meets no undecodable one): its seconds are unknown, not time without
//! data, and the quarantine row names the block, so it is reported as not read (review 584-tests-2). The row left in
//! place over such a rollup lasts only until the same daily job moves it ([`query_known`]).
//!
//! Item 581 (MOVED-LABEL-REWRITTEN, BC-3571): a quarantine row stays until retention, while the relabel writes every
//! label series of a block it relabels again (a moved `label.version` chunk makes its block pending). A moved chunk's
//! samples are therefore unknown only at the ticks where the read has neither a value nor a flag ([`unread_spans`],
//! [`quarantined_at`]), as in the recompute (`recompute::moved_chunk_ticks`); a moved ticks row leaves no tick known and
//! keeps its whole block. Before, the rewritten seconds read as not read until retention deleted the quarantine row.
//!
//! Item 609 (MOVED-RUNS-BOUND, BC-3710, BC-3711, BC-3712, BC-3570): the spans of the rows moved to quarantine are
//! bounded whatever the store holds. A read takes at most [`MAX_MOVED_BLOCKS`] moved rows of its series, distinct by
//! block start, stored end and origin (each block once, however many quarantine rows name it), and a range that meets
//! more is unknown whole, one span that no reader reads the series over ([`UnreadSpan::past_bound`]); a moved chunk
//! gives at most [`MAX_RUNS_PER_BLOCK`] stretches, and the moved chunks of one read at most [`MAX_RUNS_PER_READ`]
//! together, a chunk past either giving its block's part of the range whole, as before item 581; a quarantine row's
//! reason is read cut at `perfy_store::quarantine::REASON_CHARS` characters. So one read gives at most its corrupt rows
//! plus [`MAX_MOVED_BLOCKS`] plus [`MAX_RUNS_PER_READ`] spans (two per moved block for an envelope), each cause at most
//! about 1 KB, and the spans are added without checking each against every span held (a set of their extents). Before,
//! a tampered store (a block of 2^20 ticks a microsecond apart whose chunk alternated a value and none, one quarantine
//! row naming it with a reason of 1 MiB) gave about 524,288 spans, about 1.4e11 comparisons and about 512 GiB of
//! causes, and 100,000 copies of one quarantine row computed the block's spans 100,000 times; the read checks the job's
//! interrupt at each moved block.
//!
//! Item 616 (EVAL-SPANS-BOUND, BC-3769, BC-3770, BC-3771): what an evaluation holds across its reads is bounded too.
//! A span's cause is shared (`Arc<str>`) by the spans of one row of a read and by every copy of a span; a
//! [`NotReadSeries`] keeps each series' extents once and its first cause, at most [`MAX_HELD_SPANS`] extents in all,
//! a full holder halving the extents of the series that holds the most (merging its smallest gaps, whose seconds it
//! leaves out of the series' seconds: review 616-correctness-1 and 616-correctness-2); and the readers that gathered
//! the spans of many reads before adding them (the RAM's days, a drive's reads, the VRAM history's GPUs, and H1-01's
//! days, the AI sessions' GPUs and the NVMe episodes' drives of `workload_cmd`: review 616-robustness-1) add each
//! read's spans to a holder as they read.
//!
//! Item 638 (HOLDER-SERIES-SCAN, BC-3770): a holder finds a series by its metric and entity in a map, and the series
//! that holds the most extents in an ordered set kept in step with the extents, so an add costs a few steps whatever
//! the number of series ([`NotReadSeries::make_room`] states the cost past the bound).

use std::collections::BTreeSet;
use std::sync::Arc;

use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::kept_blocks::DecodedBlocks;
use perfy_store::quarantine::{CorruptRow, Origin};
use perfy_store::query::QueryResult;
use perfy_store::reader::{RawPoint, RawRead};
use perfy_store::view::{StoreView, ViewError};

/// Item 514 (BC-977): a span of a read's range whose samples are unknown: that of a sealed block of the series that does
/// not decode, from the block's start to its end ([`StoreView::block_end`]: the next block's start, the end of its UTC
/// day or the group's sealed-until mark, whichever comes first), within the read's range. A tick of the span has no
/// sample in the read; it is never a tick without a sample.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct UnreadSpan {
    /// µs, `[from, to)`, inside the read's range.
    pub from: i64,
    pub to: i64,
    /// The series, the block and why: "label.tags: the block of 2026-10-04T00:00:00Z does not decode (...)". Item 616
    /// (BC-3769): shared by the spans of one row of a read and by every copy of a span, never copied with each.
    pub cause: Arc<str>,
    /// Item 531: the block was moved to quarantine (item 529), not met in place by the read.
    pub quarantined: bool,
    /// Item 531 (BC-3577): the block's whole extent, µs, `[start, end)`, not cut to the read's range: a reader learns
    /// whether the block holds ticks from it (`timeline::block_ticks`), and a note counts blocks by it.
    pub block: (i64, i64),
    /// Item 609 (review 609-robustness-1, BC-3710): the span stands for the moved blocks past
    /// [`MAX_MOVED_BLOCKS`], which were not read: `block` is the read's whole range, not a stored block. A reader takes
    /// its ticks as unknown without reading the series over it (`timeline::minute_unread`,
    /// `StoredRead::left_out`, `workload_cmd::quarantined_label_hours`), as a read over the whole range broke their
    /// bound of one read per block of at most one UTC day.
    pub past_bound: bool,
}

impl UnreadSpan {
    /// Whether the tick `t` (µs) lies in the span (the tests; a reader looks ticks up in a [`SpanUnion`]).
    #[cfg(test)]
    pub(crate) fn holds(&self, t: i64) -> bool {
        self.from <= t && t < self.to
    }

    /// Whether the span meets `[from, to)` (µs).
    pub(crate) fn meets(&self, from: i64, to: i64) -> bool {
        self.from < to && from < self.to
    }
}

/// How [`unread_spans`] words a block that does not decode where it is stored.
const IN_PLACE: &str = "does not decode";

/// The spans of `[from, to)` whose samples of `e` are unknown: those of the blocks of `corrupt`, the rows a read of that
/// range could not decode, and (item 529) those of the raw rows of `e` moved to quarantine, its chunks and its group's
/// ticks rows ([`StoreView::quarantined_blocks`]), each over its block as it was at the move. A block the reader
/// fetched that ends before `from` (it starts before the range, and the group has no block after it up to `from`)
/// gives no span. A block both stored and moved (a ticks row and a chunk of one block) gives one span. Item 557
/// (BC-977): a stored rollup row that does not decode (an envelope read, [`query_known`]) holds the series' buckets of
/// one UTC day at one level, so its span is that day. In time order.
///
/// Item 581 (BC-3571): a moved chunk's samples are unknown only at the ticks where a read of the series has neither a
/// value nor a flag, the samples the reader gives for a chunk no longer stored ([`moved_chunk_runs`], the rule of
/// `recompute::moved_chunk_ticks`). The relabel writes every label series of a block it relabels, and a moved
/// `label.version` chunk makes its block pending, so the ticks it wrote again hold samples and are read; a block whose
/// ticks are all unknown keeps its one span, and one with some ticks written again gives the stretches of the others.
/// A moved ticks row leaves no tick known and keeps its whole span. This function reads the series over each moved
/// chunk's block to tell them; [`SeriesReads::read_known`] gives its own read instead. Residual (review
/// 581-correctness-2): a tick the relabel wrote without a value or a flag (the workload of an IDLE second, every label
/// series of an unlabelled second) cannot be told from one of a chunk no longer stored, and stays unknown (BC-977). The
/// readers of the label rollups take [`unread_blocks`] instead.
pub(crate) fn unread_spans(
    view: &StoreView,
    e: &SeriesEntry,
    corrupt: &[CorruptRow],
    range: (Timestamp, Timestamp),
) -> Result<Vec<UnreadSpan>, ViewError> {
    spans(view, e, corrupt, range, Moved::Raw(None))
}

/// [`unread_spans`] for the readers that set its spans against the stored label rollups (the per-minute timeline's
/// blocks, `timeline::minute_unread`, and the cross scan's left-out hours, `workload_cmd::quarantined_label_hours`):
/// every raw row of `e` moved to quarantine gives its whole block, chunk or ticks row, as before item 581. The label
/// rollups leave out the whole block of a moved chunk of a series that places seconds for as long as its quarantine
/// row stays (perfy-store `label_rollup::quarantined_spans`, no tick rule), and a day with a row in quarantine keeps
/// its stored rollups (`label_rollup::write_day_if_whole`), so the seconds a relabel wrote again over such a block are
/// in no rollup: the block stays named as not read there (review 581-correctness-1, BC-3571).
pub(crate) fn unread_blocks(
    view: &StoreView,
    e: &SeriesEntry,
    corrupt: &[CorruptRow],
    range: (Timestamp, Timestamp),
) -> Result<Vec<UnreadSpan>, ViewError> {
    spans(view, e, corrupt, range, Moved::Block)
}

/// Which raw rows moved to quarantine [`spans`] gives a span.
#[derive(Clone, Copy)]
enum Moved<'a> {
    /// Each one over the whole read's range (a raw read, [`unread_spans`]); a moved chunk over the stretches of its
    /// ticks that hold no sample ([`moved_chunk_runs`]), in the points of the read of the whole range when given, else
    /// in a read of the chunk's block.
    Raw(Option<&'a [RawPoint]>),
    /// Each one over its whole block ([`unread_blocks`]): the readers of the label rollups.
    Block,
    /// Item 584 (BC-977): those of an envelope ([`query_known`]), over the part of its range read from raw data, and
    /// over the part read from stored rollups where the rollups hold no sample of the row's block.
    Envelope(&'a QueryResult),
}

/// How [`spans`] words a block moved to quarantine.
const MOVED: &str = "does not decode and was moved to quarantine";

/// Item 609 (BC-3570, BC-3712): the rows of a series moved to quarantine, distinct by block start, stored end and origin,
/// that one read takes at most (`StoreView::quarantined_blocks`, `QuarantinedBlocks::more`); a range that meets more is
/// unknown whole, one span over the range ([`UnreadSpan::past_bound`]). Rows whose damaged ends are cut to the same
/// day end count apart against the bound and give one block (review 609-tests-1). With both its
/// chunk and its group's ticks row moved, each block of 4 h counts twice, so 1,024 blocks are about 85 days of moved
/// blocks: a store holds more of one series in one range only when damaged or tampered.
pub(crate) const MAX_MOVED_BLOCKS: usize = 1_024;

/// Item 609 (BC-3710): the stretches of ticks without a sample that one moved chunk gives at most
/// ([`moved_chunk_runs`]); a chunk with more gives its block's part of the range whole, as before item 581. A relabel
/// writes a block's label series again at each tick it relabels, so an ordinary block gives a few stretches; a block
/// whose ticks alternate a sample and none gives one per two ticks (43,200 for a compacted day at 1 Hz).
pub(crate) const MAX_RUNS_PER_BLOCK: usize = 1_024;

/// Item 609 (BC-3710): the stretches that the moved chunks of one read give at most, all chunks together; a chunk whose
/// stretches do not fit in what is left gives its block's part of the range whole.
pub(crate) const MAX_RUNS_PER_READ: usize = 4_096;

/// Item 585 (review 585-correctness-1, BC-3546): the ticks rows of its group that one envelope's spans read at most
/// ([`TickCut`]): past them, a raw block that does not decode or whose chunk was moved gives its whole extent, as before
/// the cut. A chart of 31 days of 4 h blocks meets at most 186 blocks of a series; a damaged store holds a few.
pub(crate) const MAX_TICK_ROWS: usize = 64;

/// Item 585 (review 585-correctness-1, BC-3546): the cut of an envelope's spans of raw blocks to the time their group's
/// ticks row holds ticks, so that a chart names as not read only the time the block stored samples in, and the time
/// after the block's last tick (the PC off until its day's end, the block's extent running to midnight) stays a gap of
/// its own cause, as on the Timeline (`timeline::StoredRead::left_out`, items 531 and 592).
struct TickCut {
    /// The join of the envelope's gaps (`QueryResult::gap_slack`), µs: each tick holds this much time after it, so that
    /// ticks less than this apart make one stretch, and a hole that the query's gap parts join to their neighbour
    /// joins it here too.
    join: i64,
    /// Ticks rows that may still be read ([`MAX_TICK_ROWS`]).
    rows_left: usize,
}

impl TickCut {
    /// The stretches of `[a, b)` (µs) in which the group's ticks row of the block of `group` starting at `start` holds
    /// ticks, each tick holding [`TickCut::join`] after it, in time order and disjoint; `None` when its ticks are
    /// unknown: the row is not found (it was moved to quarantine, or the block was compacted into another since), its
    /// size cap refuses it, it does not decode, more than `max` stretches, or [`MAX_TICK_ROWS`] rows were read already.
    /// BOUND: one row of at most `perfy_store::ticks::MAX_BLOB` bytes, decoded once, and at most `max` stretches.
    fn stretches(
        &mut self,
        view: &StoreView,
        (group, start): (perfy_model::frame::GroupId, Timestamp),
        (a, b): (i64, i64),
        max: usize,
    ) -> Result<Option<Vec<(i64, i64)>>, ViewError> {
        use perfy_store::relabel::RelabelError;
        if a >= b || self.rows_left == 0 {
            return Ok(None);
        }
        self.rows_left -= 1;
        let blob = match view.ticks_row(group, start) {
            Ok(Some((blob, _))) => blob,
            Ok(None) | Err(ViewError::Relabel(RelabelError::Corrupt(_))) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Ok(ticks) = perfy_store::ticks::decode_ticks(&blob) else {
            return Ok(None);
        };
        let join = self.join.max(1);
        let mut out: Vec<(i64, i64)> = Vec::new();
        for t in ticks.into_iter().map(Timestamp::micros) {
            let (x, y) = (t.max(a), t.saturating_add(join).min(b));
            if x >= y {
                continue;
            }
            match out.last_mut() {
                Some(last) if x <= last.1 => last.1 = last.1.max(y),
                _ => {
                    if out.len() >= max {
                        return Ok(None);
                    }
                    out.push((x, y));
                }
            }
        }
        Ok(Some(out))
    }
}

/// Item 585 (review 585-robustness-1): the spans of the rows met in place (`corrupt`), for the check of an envelope's
/// moved parts against them: sorted by start, with the greatest end so far, so that whether one of them covers a part
/// is one binary search.
#[derive(Default)]
struct InPlace(Vec<(i64, i64)>);

impl InPlace {
    fn of(out: &[UnreadSpan]) -> InPlace {
        let mut spans: Vec<(i64, i64)> = out.iter().map(|u| (u.from, u.to)).collect();
        spans.sort_unstable();
        let mut end = i64::MIN;
        for s in &mut spans {
            end = end.max(s.1);
            s.1 = end;
        }
        InPlace(spans)
    }

    /// Whether a span that starts at or before `a` reaches `b`. The spans held all lie in one read's range, and the
    /// ones that overlap come from one row's block and the day of its rollup row, so a part two of them cover only
    /// together is not left out (review 584-tests-1 covers one row's span).
    fn covers(&self, (a, b): (i64, i64)) -> bool {
        let n = self.0.partition_point(|s| s.0 <= a);
        n.checked_sub(1)
            .and_then(|i| self.0.get(i))
            .is_some_and(|s| b <= s.1)
    }
}

/// [`unread_spans`], with the spans of the raw rows of `e` moved to quarantine that `moved` selects.
///
/// Item 609: BOUND: the spans of `corrupt` (at most one per row), one span per moved block (two for an envelope) for
/// at most [`MAX_MOVED_BLOCKS`] blocks, and at most [`MAX_RUNS_PER_READ`] stretches of moved chunks; or, for a range
/// that meets more than [`MAX_MOVED_BLOCKS`] moved rows, the spans of `corrupt` and one span over the range
/// ([`UnreadSpan::past_bound`]). Work:
/// the ticks of `points` sorted once, one binary search per moved chunk, and one set lookup per span. Item 585: an
/// envelope's moved part is checked against the spans of `corrupt` by one binary search ([`InPlace`]), and whether a
/// rolled-up day's buckets over it are a gap by one binary search of the result's gaps ([`gap_over`]); before (review
/// 585-robustness-1), both were linear scans, up to `corrupt` plus twice [`MAX_MOVED_BLOCKS`] spans and every gap of
/// the result for each moved block. An envelope's raw block that does not decode or whose chunk was moved is cut to its
/// group's ticks ([`TickCut`]: at most [`MAX_TICK_ROWS`] ticks rows read, and its stretches within
/// [`MAX_RUNS_PER_BLOCK`] per block and [`MAX_RUNS_PER_READ`] in all, as for the moved chunks of a raw read). The job's
/// interrupt is checked at each moved block.
fn spans(
    view: &StoreView,
    e: &SeriesEntry,
    corrupt: &[CorruptRow],
    (from, to): (Timestamp, Timestamp),
    moved: Moved<'_>,
) -> Result<Vec<UnreadSpan>, ViewError> {
    let mut out: Vec<UnreadSpan> = Vec::new();
    // Item 609 (BC-3710): the extents of the spans held, so that a span already held is found without checking every
    // span (a linear check made a read of S spans cost S^2 comparisons).
    let mut held: std::collections::HashSet<(i64, i64)> = std::collections::HashSet::new();
    // Item 585: an envelope's spans of raw blocks are cut to their group's ticks.
    let mut tick_cut = match moved {
        Moved::Envelope(r) => Some(TickCut {
            join: r.gap_slack().join_us,
            rows_left: MAX_TICK_ROWS,
        }),
        Moved::Raw(_) | Moved::Block => None,
    };
    let mut runs_left = MAX_RUNS_PER_READ;
    // `[a, b)` (µs) of the block `[start, end)`, cut to the range; a span already held, or (an envelope's moved part)
    // a part that a span of the rows met in place covers, is not added again.
    let add = |out: &mut Vec<UnreadSpan>,
               held: &mut std::collections::HashSet<(i64, i64)>,
               in_place: Option<&InPlace>,
               (a, b): (i64, i64),
               (start, end): (Timestamp, Timestamp),
               cause: &Arc<str>,
               quarantined: bool| {
        let (a, b) = (a.max(from.micros()), b.min(to.micros()));
        if a >= b {
            return;
        }
        let covered = held.contains(&(a, b)) || in_place.is_some_and(|p| p.covers((a, b)));
        if !covered {
            held.insert((a, b));
            out.push(UnreadSpan {
                from: a,
                to: b,
                cause: Arc::clone(cause),
                quarantined,
                block: (start.micros(), end.micros()),
                past_bound: false,
            });
        }
    };
    // Item 616 (BC-3769): formatted once per row and shared by the spans it gives.
    // Item 559 (finding inputs-2, BC-3821): the reason and the metric are stored text, escaped ([`said`]).
    let cause_of = |what: &str, start: Timestamp, how: &str, reason: &str| -> Arc<str> {
        said(&format!(
            "{}: {what} of {} {how} ({reason})",
            e.metric,
            crate::format::utc(start)
        ))
        .into()
    };
    for c in corrupt {
        let (end, what) = match c.origin {
            Origin::Rollup => (
                Timestamp::from_micros(c.ts.micros().saturating_add(DAY_US)),
                "the rollup of the day",
            ),
            _ => (view.block_end(e.group, c.ts)?, "the block"),
        };
        let cause = cause_of(what, c.ts, IN_PLACE, &c.reason);
        let whole = (c.ts.micros(), end.micros());
        // Item 585: an envelope's chunk that does not decode, over the time its group's ticks row holds ticks.
        let parts = match c.origin {
            Origin::RawChunk => ticks_of_block(
                view,
                (e.group, c.ts),
                (&mut tick_cut, &mut runs_left),
                whole,
                (from, to),
            )?,
            _ => vec![whole],
        };
        for part in parts {
            add(&mut out, &mut held, None, part, (c.ts, end), &cause, false);
        }
    }
    let in_place = match moved {
        Moved::Envelope(_) => Some(InPlace::of(&out)),
        Moved::Raw(_) | Moved::Block => None,
    };
    // Item 529 (BC-977): a row the daily job or an upgrade's blob rewrite moved to quarantine is no longer read: its
    // chunk's ticks read as samples without a value, its ticks row's seconds as seconds without a tick.
    let rows = view.quarantined_blocks(e.group, e.id, from, to, MAX_MOVED_BLOCKS)?;
    if rows.more {
        // Item 609 (BC-3570): the blocks past the bound were not read, so the whole range may hold their samples.
        let cause = said(&format!(
            "{}: more than {MAX_MOVED_BLOCKS} stored rows of the range do not decode and were moved to quarantine",
            e.metric
        ));
        let (a, b) = (from.micros(), to.micros());
        if a < b {
            out.push(UnreadSpan {
                from: a,
                to: b,
                cause: cause.into(),
                quarantined: true,
                block: (a, b),
                past_bound: true,
            });
        }
        out.sort_by_key(|u| u.from);
        return Ok(out);
    }
    // Item 609 (BC-3710): the ticks of the caller's read, sorted once for every moved chunk.
    let mut ticks_read: Option<Vec<(i64, bool)>> = None;
    for (n, q) in rows.blocks.iter().enumerate() {
        #[cfg(test)]
        seam::on_moved_block(n);
        #[cfg(not(test))]
        let _ = n;
        perfy_store::interrupt::check()?;
        let (start, end) = (q.ts.micros(), q.end.micros());
        let block = (q.ts, q.end);
        let cause = cause_of("the block", q.ts, MOVED, &q.reason);
        match moved {
            Moved::Block => add(&mut out, &mut held, None, (start, end), block, &cause, true),
            Moved::Raw(_) if !q.chunk => {
                add(&mut out, &mut held, None, (start, end), block, &cause, true)
            }
            Moved::Raw(points) => {
                // Item 581 (BC-3571): the ticks the store wrote again since the move hold samples and are read.
                let cut = (start.max(from.micros()), end.min(to.micros()));
                if cut.0 >= cut.1 {
                    continue;
                }
                let own: Vec<(i64, bool)>;
                let ticks: &[(i64, bool)] = match points {
                    Some(points) => ticks_read.get_or_insert_with(|| tick_samples(points)),
                    None => {
                        let read = view.read_series(
                            e.id,
                            Timestamp::from_micros(cut.0),
                            Timestamp::from_micros(cut.1),
                        )?;
                        own = tick_samples(&read.points);
                        &own
                    }
                };
                match moved_chunk_runs(ticks, cut, MAX_RUNS_PER_BLOCK.min(runs_left)) {
                    Some(runs) => {
                        runs_left = runs_left.saturating_sub(runs.len());
                        for run in runs {
                            add(&mut out, &mut held, None, run, block, &cause, true);
                        }
                    }
                    // Item 609 (BC-3710): past the bound, the block's part of the range whole, as before item 581.
                    None => add(&mut out, &mut held, None, cut, block, &cause, true),
                }
            }
            Moved::Envelope(r) => {
                // Item 584 (BC-977): where the query read raw data, the moved row reads as a gap, as the row left in
                // place reads as one that does not decode.
                // Item 585: a moved chunk over the time its group's ticks row holds ticks; a moved ticks row leaves
                // no tick known, and gives its block whole.
                let parts = if q.chunk {
                    ticks_of_block(
                        view,
                        (e.group, q.ts),
                        (&mut tick_cut, &mut runs_left),
                        (start, end),
                        (from, to),
                    )?
                } else {
                    vec![(start, end)]
                };
                let in_place = in_place.as_ref();
                for &(a, b) in &parts {
                    let raw = (a.max(r.raw_from.micros()), b);
                    add(&mut out, &mut held, in_place, raw, block, &cause, true);
                }
                // A rolled-up day reads its stored rollup: written while the row decoded, it holds the block's samples
                // (as for the row left in place); written once the row no longer decoded (the daily job's rollup step
                // meets such a row, then the job moves it) or after the move, none of them, and its buckets over the
                // block read as a gap.
                let rolled = (
                    start.max(r.rolled_from.micros()).max(from.micros()),
                    end.min(r.raw_from.micros()).min(to.micros()),
                );
                if rolled.0 < rolled.1 && gap_over(r, rolled) {
                    for &(a, b) in &parts {
                        let piece = (a.max(rolled.0), b.min(rolled.1));
                        add(&mut out, &mut held, in_place, piece, block, &cause, true);
                    }
                }
            }
        }
    }
    out.sort_by_key(|u| u.from);
    Ok(out)
}

/// Test seams of [`spans`] (item 609): the moved blocks it computes, and an interrupt raised at one of them.
#[cfg(test)]
pub(crate) mod seam {
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;

    thread_local! {
        /// The moved blocks [`super::spans`] came to on this thread.
        pub(crate) static MOVED_BLOCKS: Cell<usize> = const { Cell::new(0) };
        /// The interrupt raised as [`super::spans`] comes to the moved block of this index.
        pub(crate) static INTERRUPT_AT: RefCell<Option<(usize, Arc<perfy_store::interrupt::Interrupt>)>> =
            const { RefCell::new(None) };
    }

    pub(super) fn on_moved_block(n: usize) {
        MOVED_BLOCKS.with(|c| c.set(c.get().saturating_add(1)));
        INTERRUPT_AT.with(|i| {
            if let Some((at, interrupt)) = i.borrow().as_ref()
                && *at == n
            {
                interrupt.interrupt();
            }
        });
    }
}

/// Item 584 (BC-977): whether one gap of `r` covers `[a, b)` (µs): on a rollup tier, every bucket of `[a, b)` holds no
/// sample (or its day no stored rollup).
///
/// Item 585 (review 585-robustness-1): one binary search. The gaps are in time order without overlap (rollup gaps that
/// touch are merged; raw-tier gaps touch only at a tick, perfy-store `query`), so the only gap that can hold `a` is the
/// last one starting at or before it.
fn gap_over(r: &QueryResult, (a, b): (i64, i64)) -> bool {
    let n = r.gaps.partition_point(|g| g.from.micros() <= a);
    n.checked_sub(1)
        .and_then(|i| r.gaps.get(i))
        .is_some_and(|g| b <= g.to.micros())
}

/// Item 585 (review 585-correctness-1, BC-3546): the parts of `whole` (µs, the extent of the raw block of `group` that
/// starts at `start`) that an envelope's span takes, cut to `[from, to)`: with a [`TickCut`] (an envelope's spans), the
/// stretches in which the group's ticks row holds ticks ([`TickCut::stretches`], within what is left of
/// [`MAX_RUNS_PER_READ`] and at most [`MAX_RUNS_PER_BLOCK`]); the part whole when those ticks are unknown or past the
/// bounds, and without a [`TickCut`] (the other readers keep their own rules).
fn ticks_of_block(
    view: &StoreView,
    (group, start): (perfy_model::frame::GroupId, Timestamp),
    (tick_cut, runs_left): (&mut Option<TickCut>, &mut usize),
    whole: (i64, i64),
    (from, to): (Timestamp, Timestamp),
) -> Result<Vec<(i64, i64)>, ViewError> {
    let part = (whole.0.max(from.micros()), whole.1.min(to.micros()));
    if part.0 >= part.1 {
        return Ok(Vec::new());
    }
    let Some(cut) = tick_cut.as_mut() else {
        return Ok(vec![part]);
    };
    let max = MAX_RUNS_PER_BLOCK.min(*runs_left);
    Ok(match cut.stretches(view, (group, start), part, max)? {
        Some(stretches) => {
            *runs_left = runs_left.saturating_sub(stretches.len());
            stretches
        }
        None => vec![part],
    })
}

/// Item 609 (BC-3710): the ticks of `points` (µs) in time order, each once, with whether a read of it holds a value
/// or a flag: a tick read twice (an open block over a sealed one) holds one when either read does.
fn tick_samples(points: &[RawPoint]) -> Vec<(i64, bool)> {
    let mut ticks: Vec<(i64, bool)> = points
        .iter()
        .map(|p| (p.ts.micros(), p.value.is_some() || !p.flags.is_empty()))
        .collect();
    ticks.sort_unstable_by_key(|t| t.0);
    ticks.dedup_by(|later, kept| {
        let same = later.0 == kept.0;
        if same {
            kept.1 |= later.1;
        }
        same
    });
    ticks
}

/// Item 581 (BC-3571): the stretches of `[a, b)` (µs), within the block of a chunk moved to quarantine, whose ticks
/// hold neither a value nor a flag in `ticks` (those of a read of the series over at least `[a, b)`,
/// [`tick_samples`]): the samples the reader gives for a chunk that is no longer stored. A tick that holds a sample is
/// one the store wrote again after the move (the relabel), and is read; one the relabel wrote without a value or a flag
/// reads as one no longer stored, and stays unknown (review 581-correctness-2). A stretch runs from its first such tick
/// (from `a` when it is the first tick of `[a, b)`) to the next tick that holds a sample (to `b` after the last tick),
/// so that a block whose ticks all hold none gives `[a, b)` whole, as before item 581, and one whose ticks all hold one
/// gives nothing. In time order.
///
/// Item 609 (BC-3710): `None` when there are more than `max` stretches, so that the caller takes `[a, b)` whole; the
/// ticks of `[a, b)` are found by binary search, and no more than `max` stretches are held.
fn moved_chunk_runs(
    ticks: &[(i64, bool)],
    (a, b): (i64, i64),
    max: usize,
) -> Option<Vec<(i64, i64)>> {
    let first = ticks.partition_point(|t| t.0 < a);
    let last = ticks.partition_point(|t| t.0 < b);
    let mut out = Vec::new();
    let mut run: Option<i64> = None;
    for (n, &(t, held)) in ticks
        .get(first..last.max(first))
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        match (held, run) {
            (false, None) => run = Some(if n == 0 { a } else { t }),
            (true, Some(s)) => {
                if out.len() >= max {
                    return None;
                }
                out.push((s, t));
                run = None;
            }
            _ => {}
        }
    }
    if let Some(s) = run {
        if out.len() >= max {
            return None;
        }
        out.push((s, b));
    }
    Some(out)
}

/// Item 529 (BC-977): whether the block of the tick `t` of `e` was moved to quarantine (its chunk or its group's ticks
/// row), for the readers of a series' newest sample (`view.latest`), which read such a block as holding no sample.
/// Item 581 (BC-3571): a moved chunk counts only when a read of `t` has neither a value nor a flag there, as in
/// [`moved_chunk_runs`]: a sample at `t` is one the store wrote again after the move. A moved ticks row counts first.
/// Item 609 (BC-3570): when more than [`MAX_MOVED_BLOCKS`] moved rows hold `t` (only a damaged or tampered file
/// holds them), one of those not read may be a ticks row, so the first block counts.
pub(crate) fn quarantined_at(
    view: &StoreView,
    e: &SeriesEntry,
    t: Timestamp,
) -> Result<Option<perfy_store::quarantine::QuarantinedBlock>, ViewError> {
    let next = Timestamp::from_micros(t.micros().saturating_add(1));
    let read = view.quarantined_blocks(e.group, e.id, t, next, MAX_MOVED_BLOCKS)?;
    let (mut moved, more) = (read.blocks, read.more);
    if let Some(i) = moved.iter().position(|q| !q.chunk) {
        return Ok(Some(moved.swap_remove(i)));
    }
    if moved.is_empty() {
        return Ok(None);
    }
    let read = view.read_series(e.id, t, next)?;
    let held = read
        .points
        .iter()
        .any(|p| p.ts == t && (p.value.is_some() || !p.flags.is_empty()));
    Ok(if held && !more {
        None
    } else {
        Some(moved.swap_remove(0))
    })
}

/// µs in a UTC day: the span of a stored rollup row.
const DAY_US: i64 = 86_400_000_000;

/// Item 557 (BC-977): an envelope of `e` over `[from, to)` in `px` columns (`StoreView::query_series`) with the spans of
/// the range whose data is unknown: those of the stored rows the query could not decode (`QueryResult::corrupt`: a
/// rollup row, or a sealed block read for a day without one), whose data the query returns as a gap. A reader of an
/// envelope takes those spans as not read, never as time without data.
///
/// Item 584 (BC-977): the raw rows of `e` moved to quarantine (item 529). Where the query read raw data
/// (`QueryResult::raw_from` on: the raw tier, and on a rollup tier the days that start at or after the rollup mark,
/// `raw_from` being the first such day's start, item 610), such a row reads as a
/// gap, so its block gives a span, as the same row left undecodable in place does. A rolled-up day reads its stored
/// rollup: one written while the row decoded holds the block's samples, as for the row left in place, and the block
/// gives no span; one written once the row no longer decoded (the daily job's rollup step meets such a row, then the
/// job moves it) or after the move holds none of them, and the block gives a span where every bucket of the rollup
/// over it holds no sample (a gap of the result). There the moved row is reported as not read, while the same row left
/// in place reads as a gap, the query reading no raw row of a rolled-up day (review 584-tests-2): the block's seconds
/// are unknown, not time without data, and the row left in place over such a rollup lasts only until the same daily
/// job moves it. Residual: a block whose samples were all unusable (the rollup's buckets over it count none either),
/// moved after its day's rollup was written, also reads as not read. A moved part that a span already held covers (a
/// rollup row of the day that does not decode) is not added again (review 584-tests-1). A rollup row moved to
/// quarantine reads as a gap on every tier: it keeps no series (advisor.md §12.5a).
///
/// What a span costs depends on the reader. Item 611 (BC-3494): H1-01's memory need (`workload_cmd::memory_need`)
/// leaves out the UTC day of a span, names it in the Inputs paragraph, and sizes the need from the other days (no need
/// when every day with memory data is left out); a span counts there when it comes from a series it reads (a
/// `mem.commit` block, or a `mem.total` or `mem.available` block of a day with `mem.commit` minutes; or a ticks row of
/// the memory group, which this function lists for each series of the group). Before item 611, one such span withheld
/// the need for the whole 30-day window.
pub(crate) fn query_known(
    view: &StoreView,
    e: &SeriesEntry,
    (from, to): (Timestamp, Timestamp),
    px: u32,
) -> Result<(QueryResult, Vec<UnreadSpan>), ViewError> {
    let result = view.query_series(e.id, from, to, px)?;
    let unread = envelope_unread(view, e, &result, (from, to))?;
    Ok((result, unread))
}

/// Item 585 (BC-977): the spans of [`query_known`] for `result`, a query of `e` over `[from, to)` read another way: the
/// chart replies of the UI pipe (`ipc::handlers::query_envelopes`), whose `QuerySeries` reads the raw tier through a
/// connection's kept blocks. BOUND and work: [`spans`].
///
/// Review 585-correctness-1 (BC-3546): a raw block that does not decode in place, or whose chunk was moved to
/// quarantine, gives the time its group's ticks row holds ticks ([`TickCut`]), not its whole extent, which runs to the
/// next block's start or to its UTC day's end: the time after the block's last tick, with no tick stored, is a gap of
/// its own cause. This holds for every reader of [`query_known`] (the readers of envelopes of item 557), which took the
/// extent before.
pub(crate) fn envelope_unread(
    view: &StoreView,
    e: &SeriesEntry,
    result: &QueryResult,
    (from, to): (Timestamp, Timestamp),
) -> Result<Vec<UnreadSpan>, ViewError> {
    spans(
        view,
        e,
        &result.corrupt,
        (from, to),
        Moved::Envelope(result),
    )
}

/// A read of a series ([`SeriesReads::read_known`]): its points and the spans of its range whose samples are unknown.
#[derive(Debug, Default)]
pub(crate) struct KnownRead {
    pub points: Vec<RawPoint>,
    pub unread: Vec<UnreadSpan>,
}

impl KnownRead {
    /// The usable values by tick (µs), in time order.
    pub(crate) fn usable(&self) -> Vec<(i64, f64)> {
        let mut v: Vec<(i64, f64)> = self
            .points
            .iter()
            .filter_map(|p| p.usable().map(|x| (p.ts.micros(), x)))
            .collect();
        v.sort_by_key(|p| p.0);
        v
    }
}

/// Item 530 (BC-977): a plain read of `e` over `[from, to)` with the spans of the range whose samples are unknown
/// ([`SeriesReads::read_known`] without kept blocks), for the readers that read each range once.
pub(crate) fn read_known(
    view: &StoreView,
    e: &SeriesEntry,
    from: Timestamp,
    to: Timestamp,
) -> Result<KnownRead, ViewError> {
    SeriesReads::plain().read_known(view, e, from, to)
}

/// Item 587 (BC-3573): the first multiple of `n` at or after `x`, `None` when none lies within `i64` or `n` is not
/// positive. Before, the readers of Advice rounded up through `x.saturating_add(n - 1).div_euclid(n) * n`, which for an
/// `x` within `n` of `i64::MAX` gives a multiple below `x`.
pub(crate) fn round_up(x: i64, n: i64) -> Option<i64> {
    if n <= 0 {
        return None;
    }
    // `rem_euclid` lies in [0, n), so `n - offset` lies in (0, n].
    let offset = x.rem_euclid(n);
    if offset == 0 {
        Some(x)
    } else {
        x.checked_add(n - offset)
    }
}

/// Item 530 (BC-977): the spans of `unread` that end after the tick `t` (µs): those that may hold a sample newer than
/// one at `t`.
pub(crate) fn unread_after(unread: &[UnreadSpan], t: i64) -> Vec<UnreadSpan> {
    unread
        .iter()
        .filter(|u| u.to > t.saturating_add(1))
        .cloned()
        .collect()
}

// Item 638 (BC-3770): the work of a [`NotReadSeries`] in the tests, counted in units (a series or an extent visited, a
// map or set operation), so that a test bounds it by counts and not by timings. The counter is the thread's own.
#[cfg(test)]
thread_local! {
    static WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts `n` units of work (tests only).
#[cfg(test)]
fn count_work(n: usize) {
    WORK.with(|w| w.set(w.get().saturating_add(u64::try_from(n).unwrap_or(u64::MAX))));
}

/// Counts nothing outside the tests.
#[cfg(not(test))]
#[inline(always)]
fn count_work(_n: usize) {}

/// The units of work counted on this thread so far (tests only).
#[cfg(test)]
pub(crate) fn work_done() -> u64 {
    WORK.with(std::cell::Cell::get)
}

/// Item 616 (BC-3770): the extents that one [`NotReadSeries`] holds at most, all its series together, or one per
/// series when it holds more series (plus the one being added). An extent that finds the holder full first makes room
/// in the series that holds the most extents, the one that filled it (review 616-correctness-2): its overlapping or
/// touching extents are merged, then the smallest gaps between its neighbouring extents, until it holds half as many.
/// The seconds of a gap merged are recorded and left out of the series' seconds, so its seconds stay those of its spans
/// (review 616-correctness-1), its cause stays that of its first span, and a window that meets a merged gap reads as
/// meeting a span ([`NotReadSeries::meets`]). One read gives at most its corrupt rows plus 5,120 spans (item 609), and
/// the readers of an evaluation add many reads to one holder (the memory reader 5 series over 8 UTC days, the SoC
/// voltage 31 days per series, a read per disk, interface, adapter or drive series of the catalogue, up to 180 day
/// reads of drive writes, H1-01's 3 series over 31 days), so the sum had no bound: the memory reader's 40 reads could
/// hold about 205,000 spans, each twice and with its own copy of a cause of up to about 1 KB. A stored block reads as
/// one span per window, so an ordinary store holds a few spans per series; a holder reaches the bound only with
/// thousands of damaged or moved blocks in its windows. The holders of one evaluation: advisor.md §12.5a.
///
/// Residuals past the bound: a span added later inside a merged gap is taken as counted already; a holder absorbed
/// into another ([`NotReadSeries::absorb`], item 644) gives each series at least the larger of the two counts and at
/// most the union of its extents; and a series that holds an extent counts at least 1 s ([`NotReadSeries::entries`]).
pub(crate) const MAX_HELD_SPANS: usize = 4_096;

/// Item 530 (BC-977): the series of a reader whose samples did not all read, each with the spans of its blocks that do
/// not decode within the windows it read, for the day-0 rules ([`perfy_analyze::advice::inputs::NotRead`]) and for the
/// reader's Inputs line.
///
/// Item 616 (BC-3770): BOUND: at most [`MAX_HELD_SPANS`] extents, every series together, or one per series with more
/// series, plus the one being added; a series keeps its extents (`[from, to)` µs, each once: a block read for two
/// ranges is held once), the seconds of the gaps merged into them and the cause of its first span, which is all its
/// readers use (the seconds, the first cause, whether a window meets a span), not the spans with a cause each: 16
/// bytes per extent and the set's nodes, and one cause per series.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct NotReadSeries {
    /// The series, in the order of their first add. Review 638-tests-1: these three structures are reached only through
    /// the accessors of [`counted`], which count every element they visit, so that a scan of every series brought back
    /// into an add counts its visits and fails the work tests.
    series: counted::SeriesList,
    /// Item 638 (BC-3770): the index in `series` of each series, by metric then entity, so that an add finds its
    /// series by two hash lookups, not by a scan of every series. Memory: a copy of each series' entity and its index
    /// (an 8-byte `usize`), and per distinct metric a copy of the metric and a hash map of its own (its table
    /// allocated at its first series).
    index: counted::Index,
    /// Item 638 (BC-3770): `(extents held, Reverse(index))` of every series, kept in step with `series` at each extent
    /// added or removed, so that the series that holds the most extents (the first of those) is the last element,
    /// found without a scan of every series. Memory: a 16-byte key per series (`Reverse` adds nothing to a `usize`),
    /// in B-tree nodes shared by up to 11 keys.
    by_extents: counted::ByExtents,
    /// The extents held, every series together.
    held: usize,
}

/// One series of [`NotReadSeries`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct NotReadOf {
    metric: String,
    /// As the rules name it: a disk's model (never its serial), `mem`, `sys`, `cpu/pkg0`, or empty.
    entity: String,
    /// The cause of the first span added.
    cause: Arc<str>,
    /// The extents of the spans added, µs `[from, to)`, each once, in time order (a set, so that one already held is
    /// found without checking every extent: item 609, BC-3710).
    extents: BTreeSet<(i64, i64)>,
    /// µs of the gaps between spans that [`NotReadOf::halve`] merged into one extent (none below
    /// [`MAX_HELD_SPANS`]): seconds that were read, left out of the series' seconds. Residual: a span added later that
    /// falls in such a gap is taken as counted already.
    gaps: i64,
}

impl NotReadOf {
    /// µs that the series' spans hold: the union of its extents less the gaps merged into them.
    fn micros(&self) -> i64 {
        extent_micros(self.extents.iter().copied())
            .saturating_sub(self.gaps)
            .max(0)
    }

    /// Merges the extents until at most `target` (at least one) are left: first those that overlap or touch, which
    /// counts no second more, then the smallest gaps between neighbours (the earliest first among equal gaps), whose
    /// seconds are added to [`NotReadOf::gaps`].
    fn halve(&mut self, target: usize) {
        count_work(self.extents.len());
        let mut union: Vec<(i64, i64)> = Vec::with_capacity(self.extents.len());
        for &(a, b) in &self.extents {
            match union.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => union.push((a, b)),
            }
        }
        let excess = union.len().saturating_sub(target.max(1));
        if excess > 0 {
            let mut gaps: Vec<(i64, usize)> = union
                .windows(2)
                .enumerate()
                .filter_map(|(k, w)| match w {
                    [x, y] => Some((y.0.saturating_sub(x.1), k)),
                    _ => None,
                })
                .collect();
            gaps.sort_unstable();
            // `join[k]`: the extent `k` is merged with the next one.
            let mut join = vec![false; union.len()];
            for &(gap, k) in gaps.iter().take(excess) {
                if let Some(j) = join.get_mut(k) {
                    *j = true;
                    self.gaps = self.gaps.saturating_add(gap.max(0));
                }
            }
            let mut merged: Vec<(i64, i64)> = Vec::with_capacity(target);
            let mut joining = false;
            for (k, &(a, b)) in union.iter().enumerate() {
                match merged.last_mut() {
                    Some(last) if joining => last.1 = last.1.max(b),
                    _ => merged.push((a, b)),
                }
                joining = join.get(k).copied().unwrap_or(false);
            }
            union = merged;
        }
        self.extents = union.into_iter().collect();
    }
}

impl NotReadSeries {
    /// Adds the spans of the series `metric` of `entity` (nothing when there is none).
    pub(crate) fn add(&mut self, metric: &str, entity: &str, spans: &[UnreadSpan]) {
        let Some(first) = spans.first() else {
            return;
        };
        let i = self.series_of(metric, entity, &first.cause);
        for span in spans {
            self.hold(i, (span.from, span.to));
        }
    }

    /// Adds every series of `other` with its extents, its merged gaps and its cause (a drive's own reads to those of
    /// every drive).
    ///
    /// Item 644 (BC-3770): the gaps of `other` are added only up to a floor: a series absorbed never counts fewer
    /// seconds than the larger of its own count before and the count of `other`'s series, both exact up to the
    /// residuals of [`MAX_HELD_SPANS`] (its gaps are limited to the union of its extents less that count). Before, the
    /// other holder's gaps were added whole even where the series already held those extents or where its spans or
    /// gaps overlapped them, so its seconds dropped below those of its spans, down to 0, which the rules read as a read
    /// error ([`perfy_analyze::advice::inputs::NotRead::is_read_error`]): two drives of one model past the bound
    /// (`advice_drive`, review finding spans-2). Residual: where the two holders' spans differ, the series counts at
    /// least the larger count and at most the union of its extents, not the exact union of both holders' spans.
    pub(crate) fn absorb(&mut self, other: &NotReadSeries) {
        for s in other.series.iter() {
            let i = self.series_of(&s.metric, &s.entity, &s.cause);
            let before = self.series.get(i).map_or(0, NotReadOf::micros);
            for &x in &s.extents {
                self.hold(i, x);
            }
            if let Some(own) = self.series.get_mut(i) {
                // A halving keeps a series' count (it adds a gap's µs to both its union and its gaps) and an extent
                // held adds to the union, so `before` stays below the union; the series' extents cover those of `s`,
                // so `s`'s count does too.
                let floor = before.max(s.micros());
                let room = extent_micros(own.extents.iter().copied())
                    .saturating_sub(floor)
                    .max(0);
                own.gaps = own.gaps.saturating_add(s.gaps).min(room);
            }
        }
    }

    /// The index of the series `metric` of `entity`, added with `cause` when it is not held yet.
    fn series_of(&mut self, metric: &str, entity: &str, cause: &Arc<str>) -> usize {
        if let Some(i) = self.index.get(metric, entity) {
            return i;
        }
        let i = self.series.push(NotReadOf {
            metric: metric.to_owned(),
            entity: entity.to_owned(),
            cause: Arc::clone(cause),
            extents: BTreeSet::new(),
            gaps: 0,
        });
        self.index.insert(metric, entity, i);
        self.by_extents.insert(0, i);
        i
    }

    /// Holds the extent `x` (µs `[from, to)`) of the series of index `i`, once; a holder full first makes room
    /// ([`NotReadSeries::make_room`]).
    fn hold(&mut self, i: usize, x: (i64, i64)) {
        if self.series.get(i).is_none_or(|s| s.extents.contains(&x)) {
            return;
        }
        if self.held >= MAX_HELD_SPANS {
            self.make_room();
        }
        let Some(s) = self.series.get_mut(i) else {
            return;
        };
        let before = s.extents.len();
        if s.extents.insert(x) {
            let after = s.extents.len();
            self.held = self.held.saturating_add(1);
            self.set_count(i, before, after);
        }
    }

    /// Moves the series of index `i` from `before` extents to `after` in the order of [`NotReadSeries::by_extents`].
    fn set_count(&mut self, i: usize, before: usize, after: usize) {
        self.by_extents.remove(before, i);
        self.by_extents.insert(after, i);
    }

    /// Halves the extents of the series that holds the most (the first of those), the one that filled the holder
    /// (review 616-correctness-2: a series with one or two spans stays exact). Nothing when every series holds one.
    ///
    /// Item 638 (BC-3770): the cost of an add past the bound. The series that holds the most is the last of
    /// [`NotReadSeries::by_extents`], found by one step of the set (logarithmic in the number of series) where each
    /// add scanned every series twice (a crafted store of 20,000 series of two extents made 595,853,646 visits for
    /// 40,000 extents added; 375,899 units now, counted by the tests through the accessors of [`counted`]). When every
    /// series holds one extent nothing is freed and the call costs that one step. A halving of a series of `k` extents
    /// reads its `k` extents, sorts its gaps and frees `k / 2` of them, so the halvings cost about two extents read per
    /// extent freed, and an add past the bound costs a few steps whatever the number of series (the log factor of the
    /// sets and of the sort left aside): `eval_spans_tests::the_work_of_many_adds_with_many_series_stays_a_few_units_per_extent`
    /// and `the_work_of_halvings_stays_a_few_units_per_extent` count it.
    fn make_room(&mut self) {
        let Some((before, i)) = self.by_extents.last() else {
            return;
        };
        if before < 2 {
            return;
        }
        let Some(s) = self.series.get_mut(i) else {
            return;
        };
        s.halve(before / 2);
        let after = s.extents.len();
        self.held = self.held.saturating_sub(before).saturating_add(after);
        self.set_count(i, before, after);
    }

    /// Whether every series read.
    pub(crate) fn is_empty(&self) -> bool {
        self.series.is_empty()
    }

    /// Whether a span of a series meets `[from, to)` (µs); past [`MAX_HELD_SPANS`], also a window that meets only a gap
    /// merged between two spans ([`NotReadOf::halve`]), never less than the spans meet.
    pub(crate) fn meets(&self, from: i64, to: i64) -> bool {
        self.series
            .iter()
            .flat_map(|s| s.extents.iter())
            .any(|&(a, b)| a < to && from < b)
    }

    /// The extents held, every series together (the tests of the bound).
    #[cfg(test)]
    pub(crate) fn extents(&self) -> usize {
        self.series.iter().map(|s| s.extents.len()).sum()
    }

    /// The extents of the series `metric` (any entity; the tests of the bound).
    #[cfg(test)]
    pub(crate) fn extents_of(&self, metric: &str) -> usize {
        self.series
            .iter()
            .filter(|s| s.metric == metric)
            .map(|s| s.extents.len())
            .sum()
    }

    /// Whether the count of the extents held is the sum of the series', the order by extents holds every series once
    /// with its count of extents, and the index maps every series, and only them, to its position (the tests of the
    /// bound and of the lookups).
    #[cfg(test)]
    pub(crate) fn is_consistent(&self) -> bool {
        let mut by_extents: Vec<(usize, usize)> = self
            .series
            .iter()
            .enumerate()
            .map(|(i, s)| (s.extents.len(), i))
            .collect();
        // The order of the set: fewest extents first, the later series first among equal counts.
        by_extents.sort_unstable_by_key(|&(n, i)| (n, std::cmp::Reverse(i)));
        self.held == self.extents()
            && by_extents == self.by_extents.iter().collect::<Vec<_>>()
            && self.index.iter().count() == self.series.len()
            && self
                .series
                .iter()
                .enumerate()
                .all(|(i, s)| self.index.get(&s.metric, &s.entity) == Some(i))
    }

    /// The entries of the rules, one per series. The entity is passed as the reader names it, as the rules' other
    /// inputs carry it (a disk's model in `DiskSummary::model` and `DriveHealth::model`), so that a rule finds the
    /// entry of its disk: review 530-correctness-4, a model cut at 64 bytes or with an escaped character matched no
    /// disk, which was then judged as fully read. The rules' texts are sanitised where they are written; the cause is
    /// cut here, as it holds the reason a store read gave.
    ///
    /// Item 644 (BC-3770): a series that holds an extent counts at least 1 s, as 0 s reads as a read error
    /// ([`perfy_analyze::advice::inputs::NotRead::is_read_error`]) and a read error is never held here.
    pub(crate) fn entries(&self) -> Vec<perfy_analyze::advice::inputs::NotRead> {
        self.series
            .iter()
            .map(|s| perfy_analyze::advice::inputs::NotRead {
                metric: s.metric.clone(),
                entity: s.entity.clone(),
                seconds: micros_to_seconds(s.micros()).max(u64::from(!s.extents.is_empty())),
                cause: perfy_model::sanitize::text(&s.cause, 240),
                oldest: false,
            })
            .collect()
    }

    /// The seconds of the windows read that some series did not read (the union of every series' spans) and the
    /// first cause, for an Inputs line ([`UnreadSeconds::suffix`]). Past [`MAX_HELD_SPANS`], the gaps merged into a
    /// series' extents are left out, also where another series' span covers them; never fewer seconds than the series
    /// with the most hold, never more than the union of the extents.
    pub(crate) fn seconds(&self) -> UnreadSeconds {
        let union = extent_micros(self.series.iter().flat_map(|s| s.extents.iter().copied()));
        let gaps = self
            .series
            .iter()
            .fold(0_i64, |sum, s| sum.saturating_add(s.gaps));
        let most = self.series.iter().map(NotReadOf::micros).max().unwrap_or(0);
        // Item 644: at least 1 s when a series holds an extent, as [`NotReadSeries::entries`] counts it.
        let held = self.series.iter().any(|s| !s.extents.is_empty());
        let mut out = UnreadSeconds::default();
        out.add(
            micros_to_seconds(union.saturating_sub(gaps).max(most).min(union)).max(u64::from(held)),
            self.series.first().map(|s| &*s.cause),
        );
        out
    }
}

/// Item 638 (BC-3770, BC-3884): the structures of a [`NotReadSeries`], each behind an accessor that counts every
/// element it visits ([`count_work`]: one unit per lookup, insert or removal, one per element an iterator yields). Their
/// fields are private to this module, so the holder cannot walk them without counting: review 638-tests-1, a scan of
/// every series brought back into `series_of` or `make_room` would have kept the hand-placed counts of the work tests
/// unchanged. Outside the tests the counter does nothing.
mod counted {
    use super::{NotReadOf, count_work};
    use std::cmp::Reverse;
    use std::collections::{BTreeSet, HashMap};

    /// The series of a holder, in the order of their first add.
    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub(super) struct SeriesList(Vec<NotReadOf>);

    impl SeriesList {
        /// The number of series (no element visited).
        #[cfg(test)]
        pub(super) fn len(&self) -> usize {
            self.0.len()
        }

        /// Whether no series is held (no element visited).
        pub(super) fn is_empty(&self) -> bool {
            self.0.is_empty()
        }

        /// The series of index `i`.
        pub(super) fn get(&self, i: usize) -> Option<&NotReadOf> {
            count_work(1);
            self.0.get(i)
        }

        /// The series of index `i`, to change it.
        pub(super) fn get_mut(&mut self, i: usize) -> Option<&mut NotReadOf> {
            count_work(1);
            self.0.get_mut(i)
        }

        /// The first series added.
        pub(super) fn first(&self) -> Option<&NotReadOf> {
            self.get(0)
        }

        /// Adds `s` last and gives its index.
        pub(super) fn push(&mut self, s: NotReadOf) -> usize {
            count_work(1);
            self.0.push(s);
            self.0.len().saturating_sub(1)
        }

        /// Every series, in the order of their first add, one unit per series visited.
        pub(super) fn iter(&self) -> impl Iterator<Item = &NotReadOf> {
            self.0.iter().inspect(|_| count_work(1))
        }
    }

    /// The index of each series by metric, then entity.
    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub(super) struct Index(HashMap<String, HashMap<String, usize>>);

    impl Index {
        /// The index of the series `metric` of `entity` (two hash lookups, no allocation).
        pub(super) fn get(&self, metric: &str, entity: &str) -> Option<usize> {
            count_work(1);
            self.0.get(metric).and_then(|m| m.get(entity)).copied()
        }

        /// Records `i` as the index of the series `metric` of `entity`.
        pub(super) fn insert(&mut self, metric: &str, entity: &str, i: usize) {
            count_work(1);
            self.0
                .entry(metric.to_owned())
                .or_default()
                .insert(entity.to_owned(), i);
        }

        /// Every `(metric, entity, index)`, in no order, one unit per entry visited.
        #[cfg(test)]
        pub(super) fn iter(&self) -> impl Iterator<Item = (&str, &str, usize)> {
            self.0
                .iter()
                .flat_map(|(m, es)| es.iter().map(move |(e, &i)| (m.as_str(), e.as_str(), i)))
                .inspect(|_| count_work(1))
        }
    }

    /// `(extents held, Reverse(index))` of every series: the last element is the series that holds the most extents,
    /// the first of those.
    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub(super) struct ByExtents(BTreeSet<(usize, Reverse<usize>)>);

    impl ByExtents {
        /// Records the series of index `i` as holding `n` extents.
        pub(super) fn insert(&mut self, n: usize, i: usize) {
            count_work(1);
            self.0.insert((n, Reverse(i)));
        }

        /// Forgets that the series of index `i` holds `n` extents.
        pub(super) fn remove(&mut self, n: usize, i: usize) {
            count_work(1);
            self.0.remove(&(n, Reverse(i)));
        }

        /// `(extents held, index)` of the series that holds the most extents, the first of those.
        pub(super) fn last(&self) -> Option<(usize, usize)> {
            count_work(1);
            self.0.last().map(|&(n, Reverse(i))| (n, i))
        }

        /// Every `(extents held, index)` in the order of the set, one unit per entry visited.
        #[cfg(test)]
        pub(super) fn iter(&self) -> impl Iterator<Item = (usize, usize)> {
            self.0
                .iter()
                .map(|&(n, Reverse(i))| (n, i))
                .inspect(|_| count_work(1))
        }
    }
}

/// Item 514 (BC-977): the seconds of one slice whose samples are unknown in a series read for it, one slot per second of
/// the slice (`advice_cmd::slot`), and the first cause.
#[derive(Debug)]
pub(crate) struct UnreadSlots {
    slots: Vec<bool>,
    cause: Option<String>,
}

impl UnreadSlots {
    /// No unknown second among `n` slots.
    pub(crate) fn new(n: usize) -> UnreadSlots {
        UnreadSlots {
            slots: vec![false; n],
            cause: None,
        }
    }

    /// No unknown second, for the next slice.
    pub(crate) fn clear(&mut self) {
        self.slots.fill(false);
        self.cause = None;
    }

    /// Marks the seconds of `spans` in a slice that starts at `from` µs.
    pub(crate) fn mark(&mut self, spans: &[UnreadSpan], from: i64) {
        for s in spans {
            let first = s.from.saturating_sub(from).max(0).div_euclid(1_000_000);
            // The slot of the span's last tick.
            let last =
                s.to.saturating_sub(1)
                    .saturating_sub(from)
                    .div_euclid(1_000_000);
            let (Ok(first), Ok(last)) = (usize::try_from(first), usize::try_from(last)) else {
                continue;
            };
            let end = last.saturating_add(1).min(self.slots.len());
            if let Some(slots) = self.slots.get_mut(first.min(end)..end) {
                slots.fill(true);
            }
            if self.cause.is_none() {
                self.cause = Some(s.cause.to_string());
            }
        }
    }

    /// Whether the second of `slot` is unknown.
    pub(crate) fn holds(&self, slot: usize) -> bool {
        self.slots.get(slot).is_some_and(|u| *u)
    }

    /// The unknown seconds.
    pub(crate) fn count(&self) -> u64 {
        u64::try_from(self.slots.iter().filter(|u| **u).count()).unwrap_or(u64::MAX)
    }

    /// The first cause marked.
    pub(crate) fn cause(&self) -> Option<&str> {
        self.cause.as_deref()
    }
}

/// The seconds of the union of `spans`, the last one counted whole.
pub(crate) fn span_seconds(spans: &[UnreadSpan]) -> u64 {
    micros_to_seconds(extent_micros(spans.iter().map(|s| (s.from, s.to))))
}

/// µs rounded up to whole seconds (none below zero).
fn micros_to_seconds(us: i64) -> u64 {
    u64::try_from(us.saturating_add(999_999).div_euclid(1_000_000)).unwrap_or(0)
}

/// The µs of the union of extents `[from, to)` (µs).
fn extent_micros(extents: impl Iterator<Item = (i64, i64)>) -> i64 {
    let mut sorted: Vec<(i64, i64)> = extents.collect();
    sorted.sort_unstable();
    let mut total: i64 = 0;
    let mut reached = i64::MIN;
    for (a, b) in sorted {
        let a = a.max(reached);
        if b > a {
            total = total.saturating_add(b.saturating_sub(a));
            reached = b;
        }
    }
    total
}

/// Item 609 (BC-3710): the union of some spans as disjoint stretches in time order, so that a reader that walks many
/// ticks looks each up by binary search instead of checking it against every span (`timeline::stored_labels`: T ticks
/// against S spans cost T times S comparisons). BOUND: at most one stretch per span.
#[derive(Debug, Default)]
pub(crate) struct SpanUnion {
    /// `[from, to)` (µs), disjoint, in time order.
    stretches: Vec<(i64, i64)>,
}

impl SpanUnion {
    /// The union of `spans`.
    pub(crate) fn of(spans: &[UnreadSpan]) -> SpanUnion {
        let mut sorted: Vec<(i64, i64)> = spans
            .iter()
            .filter(|s| s.from < s.to)
            .map(|s| (s.from, s.to))
            .collect();
        sorted.sort_unstable();
        let mut stretches: Vec<(i64, i64)> = Vec::with_capacity(sorted.len());
        for (a, b) in sorted {
            match stretches.last_mut() {
                Some((_, end)) if a <= *end => *end = (*end).max(b),
                _ => stretches.push((a, b)),
            }
        }
        SpanUnion { stretches }
    }

    /// Whether a span holds the tick `t` (µs): `from <= t < to`.
    pub(crate) fn holds(&self, t: i64) -> bool {
        let after = self.stretches.partition_point(|(a, _)| *a <= t);
        after
            .checked_sub(1)
            .and_then(|i| self.stretches.get(i))
            .is_some_and(|(_, b)| t < *b)
    }
}

/// Bytes of a cause or an error text written into the Advice evaluation's Inputs paragraph at most ([`said`]): the
/// about 1 KB of a span's cause (a reason read cut at `perfy_store::quarantine::REASON_CHARS` characters) and the
/// wire's 1024 B of a line.
pub(crate) const SAID_BYTES: usize = 1024;

/// Item 559 (finding inputs-2, BC-3821): stored text (a quarantine reason, a metric's name) or a read error (an SQLite
/// message can quote the store's schema), escaped by `perfy_model::sanitize::text` (line breaks included) and cut to
/// [`SAID_BYTES`], as the Advice evaluation writes it into its Inputs paragraph and as a span's cause holds it.
/// `ipc::advice_wire::inputs_lines` splits the paragraph at its line breaks, so a line break in such a text started
/// Inputs lines of its own: copies of the platform facts line or of a line the window reads back, which the cap keeps
/// in place. Escaping twice gives the same text, so a cause escaped where it is made is escaped again where it is
/// written without change.
pub(crate) fn said(text: &(impl std::fmt::Display + ?Sized)) -> String {
    perfy_model::sanitize::text(&text.to_string(), SAID_BYTES)
}

/// Item 514 (BC-977): the seconds a reader left out because a block of a series it reads does not decode, and the
/// first cause, for the Inputs paragraph.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct UnreadSeconds {
    pub seconds: u64,
    pub cause: Option<String>,
}

impl UnreadSeconds {
    /// Counts `seconds` left out for `cause`; the first cause counted is kept.
    pub(crate) fn add(&mut self, seconds: u64, cause: Option<&str>) {
        if seconds == 0 {
            return;
        }
        self.seconds = self.seconds.saturating_add(seconds);
        if self.cause.is_none() {
            // Item 559 (BC-3821): escaped, as [`UnreadSeconds::suffix`] writes it into an Inputs line.
            self.cause = cause.map(said);
        }
    }

    /// "; N s not read, left out (cause)" for an Inputs line, empty when nothing was left out.
    pub(crate) fn suffix(&self) -> String {
        match &self.cause {
            Some(cause) if self.seconds > 0 => {
                format!("; {} s not read, left out ({cause})", self.seconds)
            }
            _ => String::new(),
        }
    }
}

/// Bytes of decoded blocks one reader keeps at most [P]: each series keeps the blocks of its last read, one or two
/// (a range across a block's end), and a compacted day of a 1 Hz series takes about 0.1 to 0.3 MB (its blob and its
/// samples packed at one or two bytes each), the day's ticks of its group 0.7 MB (8 bytes each). The cross scan's 6
/// label series (that store has no all-core CPU labels; at most 8) and 3 clock series kept 3.5 MiB at most on the
/// 14-day measure store; a block past the bound is decoded at each read, as before.
pub(crate) const KEPT_BYTES: usize = 16 << 20;

/// How a reader reads its series: plainly, or keeping the decoded blocks of each series' last read for its next read
/// (see the module documentation).
pub(crate) struct SeriesReads {
    kept: Option<DecodedBlocks>,
    /// The reference of the tests: the cross scan reads every label series of the catalogue, as before item 504.
    #[cfg(test)]
    every_label: bool,
    /// The series reads made (the tests of item 637's bound).
    #[cfg(test)]
    pub(crate) made: usize,
}

impl SeriesReads {
    fn with(kept: Option<DecodedBlocks>) -> SeriesReads {
        SeriesReads {
            kept,
            #[cfg(test)]
            every_label: false,
            #[cfg(test)]
            made: 0,
        }
    }

    /// Plain reads: each decodes the blocks it reads.
    pub(crate) fn plain() -> SeriesReads {
        SeriesReads::with(None)
    }

    /// Reads that keep the decoded blocks of each series' last read, at most [`KEPT_BYTES`].
    pub(crate) fn last_read() -> SeriesReads {
        SeriesReads::with(Some(DecodedBlocks::new(KEPT_BYTES)))
    }

    /// The readers as before item 504, the reference of the differential tests: plain reads, and the cross scan
    /// reads every label series.
    #[cfg(test)]
    pub(crate) fn reference() -> SeriesReads {
        SeriesReads {
            kept: None,
            every_label: true,
            made: 0,
        }
    }

    /// Reads through `kept`, whatever its budget (the tests of the bound).
    #[cfg(test)]
    pub(crate) fn keeping(kept: DecodedBlocks) -> SeriesReads {
        SeriesReads::with(Some(kept))
    }

    /// [`SeriesReads::reference`] counting its decodes: through decoded blocks with no room, which keep nothing, so
    /// that each read decodes its blocks as a plain read does (the measurements).
    #[cfg(test)]
    pub(crate) fn counted_reference() -> SeriesReads {
        SeriesReads {
            kept: Some(DecodedBlocks::new(0)),
            every_label: true,
            made: 0,
        }
    }

    /// The samples of `id` over `[from, to)`, as `StoreView::read_series` gives them.
    pub(crate) fn read(
        &mut self,
        view: &StoreView,
        id: SeriesId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<RawRead, ViewError> {
        #[cfg(test)]
        {
            self.made = self.made.saturating_add(1);
        }
        match &mut self.kept {
            Some(kept) => view.read_series_kept(id, from, to, kept),
            None => view.read_series(id, from, to),
        }
    }

    /// The samples of `e` over `[from, to)`, as [`SeriesReads::read`] gives them, with the spans of the range whose
    /// samples are unknown (item 514, [`unread_spans`]).
    pub(crate) fn read_known(
        &mut self,
        view: &StoreView,
        e: &SeriesEntry,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<KnownRead, ViewError> {
        let read = self.read(view, e.id, from, to)?;
        let unread = spans(
            view,
            e,
            &read.corrupt,
            (from, to),
            Moved::Raw(Some(&read.points)),
        )?;
        Ok(KnownRead {
            points: read.points,
            unread,
        })
    }

    /// Whether the cross scan reads every label series of the catalogue (the tests' reference) rather than those it
    /// uses.
    pub(crate) fn every_label(&self) -> bool {
        #[cfg(test)]
        {
            self.every_label
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// The ticks and chunk blobs these reads decoded while keeping blocks (0 for plain reads).
    #[cfg(test)]
    pub(crate) fn decodes(&self) -> u64 {
        self.kept.as_ref().map_or(0, DecodedBlocks::decodes)
    }

    /// The most bytes of decoded blocks these reads kept at any time.
    #[cfg(test)]
    pub(crate) fn peak_bytes(&self) -> usize {
        self.kept.as_ref().map_or(0, DecodedBlocks::peak_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::{SpanUnion, UnreadSpan, moved_chunk_runs, round_up, tick_samples};

    /// Item 587 (BC-3573): a round-up gives the first multiple at or after its input, a negative one included, and
    /// none at the top of the range, where the next multiple lies beyond `i64::MAX`. Before, the saturating sum gave
    /// `i64::MAX` rounded down, a multiple below the input.
    #[test]
    fn a_round_up_never_lies_below_its_input() {
        const DAY: i64 = 86_400_000_000;
        let top = i64::MAX - i64::MAX.rem_euclid(DAY);
        assert_eq!(
            [
                round_up(0, DAY),
                round_up(1, DAY),
                round_up(DAY, DAY),
                round_up(-1, DAY),
                round_up(-DAY - 1, DAY),
                round_up(top, DAY),
                round_up(top + 1, DAY),
                round_up(i64::MAX, DAY),
                round_up(i64::MIN, DAY),
                round_up(5, 0),
            ],
            [
                Some(0),
                Some(DAY),
                Some(DAY),
                Some(0),
                Some(-DAY),
                Some(top),
                None,
                None,
                Some(i64::MIN + (DAY - i64::MIN.rem_euclid(DAY))),
                None,
            ]
        );
    }
    use perfy_model::frame::SampleFlags;
    use perfy_model::time::Timestamp;
    use perfy_store::reader::RawPoint;

    /// A point at `t` µs.
    fn point(t: i64, value: Option<f64>, flags: SampleFlags) -> RawPoint {
        RawPoint {
            ts: Timestamp::from_micros(t),
            value,
            flags,
        }
    }

    /// Ticks 10, 20, 30, 40 and 50 of the block `[0, 100)`, `held` telling which hold a sample (a value).
    fn block(held: [bool; 5]) -> Vec<RawPoint> {
        held.iter()
            .zip([10, 20, 30, 40, 50])
            .map(|(h, t)| point(t, h.then_some(1.0), SampleFlags::NONE))
            .collect()
    }

    /// [`moved_chunk_runs`] of `points` over `cut`, with no bound that matters.
    fn runs(points: &[RawPoint], cut: (i64, i64)) -> Vec<(i64, i64)> {
        moved_chunk_runs(&tick_samples(points), cut, usize::MAX).unwrap_or_default()
    }

    /// Item 581 (BC-3571): a moved chunk whose ticks all hold no sample is unknown over its whole block cut to the
    /// range, one whose ticks all hold one (the relabel wrote it again) over nothing, and one with some written again
    /// over the stretches of the others, each up to the next tick that holds a sample (from the range's start when the
    /// range's first tick holds none).
    #[test]
    fn a_moved_chunk_is_unknown_only_over_its_ticks_without_a_sample() {
        assert_eq!(
            (
                runs(&block([false; 5]), (0, 100)),
                runs(&block([true; 5]), (0, 100)),
                runs(&block([true, false, false, true, false]), (0, 100)),
                runs(&block([true, false, true, true, true]), (15, 100)),
                runs(&[], (0, 100)),
            ),
            (
                vec![(0, 100)],
                Vec::new(),
                vec![(20, 40), (50, 100)],
                vec![(15, 30)],
                Vec::new(),
            )
        );
    }

    /// Item 581: a flagged sample without a value is a sample the store holds (an invalid reading), and a tick read
    /// twice holds a sample when either read does.
    #[test]
    fn a_flag_or_a_second_read_of_a_tick_holds_a_sample() {
        let points = vec![
            point(10, None, SampleFlags::SOURCE_ERROR),
            point(20, None, SampleFlags::NONE),
            point(20, Some(2.0), SampleFlags::NONE),
            point(30, None, SampleFlags::NONE),
        ];
        assert_eq!(runs(&points, (0, 100)), vec![(30, 100)]);
    }

    /// Item 609 (BC-3710): a moved chunk with more stretches than the bound gives none (its caller takes the cut
    /// whole), one with as many as the bound gives them all, and the ticks out of order are taken in time order.
    #[test]
    fn a_moved_chunk_with_more_stretches_than_its_bound_gives_none() {
        // Ticks 0, 10, ... 90 of `[0, 100)`, alternating no sample and a sample: 5 stretches.
        let mut points: Vec<RawPoint> = (0..10)
            .map(|k| point(k * 10, (k % 2 == 1).then_some(1.0), SampleFlags::NONE))
            .collect();
        points.reverse();
        let ticks = tick_samples(&points);
        let five = vec![(0, 10), (20, 30), (40, 50), (60, 70), (80, 90)];
        assert_eq!(
            (
                moved_chunk_runs(&ticks, (0, 100), 4),
                moved_chunk_runs(&ticks, (0, 100), 5),
                moved_chunk_runs(&ticks, (0, 100), 0),
                moved_chunk_runs(&ticks, (10, 20), 0),
            ),
            (None, Some(five), None, Some(Vec::new()))
        );
    }

    /// A span over `[from, to)` µs.
    fn span(from: i64, to: i64) -> UnreadSpan {
        UnreadSpan {
            from,
            to,
            cause: "".into(),
            quarantined: false,
            block: (from, to),
            past_bound: false,
        }
    }

    /// Item 609 (BC-3710): the union of spans holds a tick exactly when one of the spans holds it: overlapping, nested,
    /// touching and empty spans, given out of order, at their edges and between them.
    #[test]
    fn the_union_of_spans_holds_a_tick_when_a_span_holds_it() {
        let spans = vec![
            span(50, 60),
            span(0, 10),
            span(5, 20),
            span(7, 8),
            span(20, 30),
            span(40, 40),
            span(45, 44),
        ];
        let union = SpanUnion::of(&spans);
        let ticks: Vec<i64> = (-5..70).collect();
        let by_union: Vec<i64> = ticks.iter().copied().filter(|t| union.holds(*t)).collect();
        let by_spans: Vec<i64> = ticks
            .iter()
            .copied()
            .filter(|t| spans.iter().any(|s| s.holds(*t)))
            .collect();
        assert_eq!((by_union.len(), by_union), (40, by_spans));
    }
}
