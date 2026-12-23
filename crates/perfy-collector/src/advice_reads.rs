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
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnreadSpan {
    /// µs, `[from, to)`, inside the read's range.
    pub from: i64,
    pub to: i64,
    /// The series, the block and why: "label.tags: the block of 2026-10-04T00:00:00Z does not decode (...)".
    pub cause: String,
    /// Item 531: the block was moved to quarantine (item 529), not met in place by the read.
    pub quarantined: bool,
    /// Item 531 (BC-3577): the block's whole extent, µs, `[start, end)`, not cut to the read's range: a reader learns
    /// whether the block holds ticks from it (`timeline::block_ticks`), and a note counts blocks by it.
    pub block: (i64, i64),
}

impl UnreadSpan {
    /// Whether the tick `t` (µs) lies in the span.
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
pub(crate) fn unread_spans(
    view: &StoreView,
    e: &SeriesEntry,
    corrupt: &[CorruptRow],
    range: (Timestamp, Timestamp),
) -> Result<Vec<UnreadSpan>, ViewError> {
    spans(view, e, corrupt, range, Moved::All)
}

/// Which raw rows moved to quarantine [`spans`] gives a span.
#[derive(Clone, Copy)]
enum Moved<'a> {
    /// Each one over the whole read's range (a raw read, [`unread_spans`]).
    All,
    /// Item 584 (BC-977): those of an envelope ([`query_known`]), over the part of its range read from raw data, and
    /// over the part read from stored rollups where the rollups hold no sample of the row's block.
    Envelope(&'a QueryResult),
}

/// How [`spans`] words a block moved to quarantine.
const MOVED: &str = "does not decode and was moved to quarantine";

/// [`unread_spans`], with the spans of the raw rows of `e` moved to quarantine that `moved` selects.
fn spans(
    view: &StoreView,
    e: &SeriesEntry,
    corrupt: &[CorruptRow],
    (from, to): (Timestamp, Timestamp),
    moved: Moved<'_>,
) -> Result<Vec<UnreadSpan>, ViewError> {
    let mut out: Vec<UnreadSpan> = Vec::new();
    // `[a, b)` (µs) of the block `[start, end)`, cut to the range; a span already held, or (an envelope) a part that
    // a held span covers, is not added again.
    let add = |out: &mut Vec<UnreadSpan>,
               (a, b): (i64, i64),
               (start, end): (Timestamp, Timestamp),
               (what, how, reason): (&str, &str, &str)| {
        let (a, b) = (a.max(from.micros()), b.min(to.micros()));
        let held = out.iter().any(|u| match moved {
            Moved::Envelope(_) if how != IN_PLACE => u.from <= a && b <= u.to,
            _ => u.from == a && u.to == b,
        });
        if a < b && !held {
            out.push(UnreadSpan {
                from: a,
                to: b,
                cause: format!(
                    "{}: {what} of {} {how} ({reason})",
                    e.metric,
                    crate::format::utc(start),
                ),
                quarantined: how != IN_PLACE,
                block: (start.micros(), end.micros()),
            });
        }
    };
    for c in corrupt {
        let (end, what) = match c.origin {
            Origin::Rollup => (
                Timestamp::from_micros(c.ts.micros().saturating_add(DAY_US)),
                "the rollup of the day",
            ),
            _ => (view.block_end(e.group, c.ts)?, "the block"),
        };
        add(
            &mut out,
            (c.ts.micros(), end.micros()),
            (c.ts, end),
            (what, IN_PLACE, &c.reason),
        );
    }
    // Item 529 (BC-977): a row the daily job or an upgrade's blob rewrite moved to quarantine is no longer read: its
    // chunk's ticks read as samples without a value, its ticks row's seconds as seconds without a tick.
    for q in view.quarantined_blocks(e.group, e.id, from, to)? {
        let (start, end) = (q.ts.micros(), q.end.micros());
        let why = ("the block", MOVED, q.reason.as_str());
        match moved {
            Moved::All => add(&mut out, (start, end), (q.ts, q.end), why),
            Moved::Envelope(r) => {
                // Item 584 (BC-977): where the query read raw data, the moved row reads as a gap, as the row left in
                // place reads as one that does not decode.
                let raw = (start.max(r.raw_from.micros()), end);
                add(&mut out, raw, (q.ts, q.end), why);
                // A rolled-up day reads its stored rollup: written while the row decoded, it holds the block's samples
                // (as for the row left in place); written once the row no longer decoded (the daily job's rollup step
                // meets such a row, then the job moves it) or after the move, none of them, and its buckets over the
                // block read as a gap.
                let rolled = (
                    start.max(r.rolled_from.micros()).max(from.micros()),
                    end.min(r.raw_from.micros()).min(to.micros()),
                );
                if rolled.0 < rolled.1 && gap_over(r, rolled) {
                    add(&mut out, rolled, (q.ts, q.end), why);
                }
            }
        }
    }
    out.sort_by_key(|u| u.from);
    Ok(out)
}

/// Item 584 (BC-977): whether one gap of `r` covers `[a, b)` (µs): on a rollup tier, every bucket of `[a, b)` holds no
/// sample (or its day no stored rollup).
fn gap_over(r: &QueryResult, (a, b): (i64, i64)) -> bool {
    r.gaps
        .iter()
        .any(|g| g.from.micros() <= a && b <= g.to.micros())
}

/// Item 529 (BC-977): whether the block of the tick `t` of `e` was moved to quarantine (its chunk or its group's ticks
/// row), for the readers of a series' newest sample (`view.latest`), which read such a block as holding no sample.
pub(crate) fn quarantined_at(
    view: &StoreView,
    e: &SeriesEntry,
    t: Timestamp,
) -> Result<Option<perfy_store::quarantine::QuarantinedBlock>, ViewError> {
    let next = Timestamp::from_micros(t.micros().saturating_add(1));
    Ok(view
        .quarantined_blocks(e.group, e.id, t, next)?
        .into_iter()
        .next())
}

/// µs in a UTC day: the span of a stored rollup row.
const DAY_US: i64 = 86_400_000_000;

/// Item 557 (BC-977): an envelope of `e` over `[from, to)` in `px` columns (`StoreView::query_series`) with the spans of
/// the range whose data is unknown: those of the stored rows the query could not decode (`QueryResult::corrupt`: a
/// rollup row, or a sealed block read for a day without one), whose data the query returns as a gap. A reader of an
/// envelope takes those spans as not read, never as time without data.
///
/// Item 584 (BC-977): the raw rows of `e` moved to quarantine (item 529). Where the query read raw data
/// (`QueryResult::raw_from` on: the raw tier, and the days not rolled up yet on a rollup tier), such a row reads as a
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
pub(crate) fn query_known(
    view: &StoreView,
    e: &SeriesEntry,
    (from, to): (Timestamp, Timestamp),
    px: u32,
) -> Result<(QueryResult, Vec<UnreadSpan>), ViewError> {
    let result = view.query_series(e.id, from, to, px)?;
    let unread = spans(
        view,
        e,
        &result.corrupt,
        (from, to),
        Moved::Envelope(&result),
    )?;
    Ok((result, unread))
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

/// Item 530 (BC-977): the spans of `unread` that end after the tick `t` (µs): those that may hold a sample newer than
/// one at `t`.
pub(crate) fn unread_after(unread: &[UnreadSpan], t: i64) -> Vec<UnreadSpan> {
    unread
        .iter()
        .filter(|u| u.to > t.saturating_add(1))
        .cloned()
        .collect()
}

/// Item 530 (BC-977): the series of a reader whose samples did not all read, each with the spans of its blocks that do
/// not decode within the windows it read, for the day-0 rules ([`perfy_analyze::advice::inputs::NotRead`]) and for the
/// reader's Inputs line. BOUND: one span per block read that did not decode, and a span already held is not added again
/// (a block read for two ranges).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct NotReadSeries {
    series: Vec<NotReadOf>,
}

/// One series of [`NotReadSeries`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct NotReadOf {
    metric: String,
    /// As the rules name it: a disk's model (never its serial), `mem`, `sys`, `cpu/pkg0`, or empty.
    entity: String,
    spans: Vec<UnreadSpan>,
}

impl NotReadSeries {
    /// Adds the spans of the series `metric` of `entity` (nothing when there is none).
    pub(crate) fn add(&mut self, metric: &str, entity: &str, spans: &[UnreadSpan]) {
        if spans.is_empty() {
            return;
        }
        let i = match self
            .series
            .iter()
            .position(|s| s.metric == metric && s.entity == entity)
        {
            Some(i) => i,
            None => {
                self.series.push(NotReadOf {
                    metric: metric.to_owned(),
                    entity: entity.to_owned(),
                    spans: Vec::new(),
                });
                self.series.len().saturating_sub(1)
            }
        };
        if let Some(s) = self.series.get_mut(i) {
            for span in spans {
                if !s.spans.contains(span) {
                    s.spans.push(span.clone());
                }
            }
        }
    }

    /// Whether every series read.
    pub(crate) fn is_empty(&self) -> bool {
        self.series.is_empty()
    }

    /// Every span held, of every series.
    pub(crate) fn spans(&self) -> impl Iterator<Item = &UnreadSpan> {
        self.series.iter().flat_map(|s| s.spans.iter())
    }

    /// The entries of the rules, one per series. The entity is passed as the reader names it, as the rules' other
    /// inputs carry it (a disk's model in `DiskSummary::model` and `DriveHealth::model`), so that a rule finds the
    /// entry of its disk: review 530-correctness-4, a model cut at 64 bytes or with an escaped character matched no
    /// disk, which was then judged as fully read. The rules' texts are sanitised where they are written; the cause is
    /// cut here, as it holds the reason a store read gave.
    pub(crate) fn entries(&self) -> Vec<perfy_analyze::advice::inputs::NotRead> {
        self.series
            .iter()
            .map(|s| perfy_analyze::advice::inputs::NotRead {
                metric: s.metric.clone(),
                entity: s.entity.clone(),
                seconds: span_seconds(&s.spans),
                cause: s
                    .spans
                    .first()
                    .map(|u| perfy_model::sanitize::text(&u.cause, 240))
                    .unwrap_or_default(),
                oldest: false,
            })
            .collect()
    }

    /// The seconds of the windows read that some series did not read (the union of every series' spans) and the
    /// first cause, for an Inputs line ([`UnreadSeconds::suffix`]).
    pub(crate) fn seconds(&self) -> UnreadSeconds {
        let all: Vec<UnreadSpan> = self.series.iter().flat_map(|s| s.spans.clone()).collect();
        let mut out = UnreadSeconds::default();
        out.add(
            span_seconds(&all),
            self.series
                .first()
                .and_then(|s| s.spans.first())
                .map(|u| u.cause.as_str()),
        );
        out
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
                self.cause = Some(s.cause.clone());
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
    let mut sorted: Vec<(i64, i64)> = spans.iter().map(|s| (s.from, s.to)).collect();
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
    u64::try_from(total.saturating_add(999_999).div_euclid(1_000_000)).unwrap_or(0)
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
            self.cause = cause.map(str::to_owned);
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
}

impl SeriesReads {
    fn with(kept: Option<DecodedBlocks>) -> SeriesReads {
        SeriesReads {
            kept,
            #[cfg(test)]
            every_label: false,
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
        let unread = unread_spans(view, e, &read.corrupt, (from, to))?;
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
