//! Offline recompute (docs/design/analytics.md §3.1, §11.3, §12; M6b): rebuilds the classifier input of stored
//! seconds from the store and runs the label engine over it, as the online classifier did.
//!
//! The same rules as online: the series bound are the stored series of the range (outside the `labels`
//! group), mapped by `perfy_analyze::mapper` from their stored values; process rows come in their stored form
//! (an IDLE second thinned away has none), and the seconds whose input the store cannot give are left out, as unknown
//! ([`NotRead`], L3, BC-977): those of a process block of the analysed group that does not decode, stored or moved
//! to quarantine, those of a stored block of the analysed group in which a series whose values can change the labels
//! does not decode (a series no label depends on is read as missing there, BC-3404; Explain reads them from the series
//! that decode and names them, [`InputStream::read_from_what_decodes`], item 571), and the seconds off the IDLE
//! grid without stored process rows whose stored label, which tells whether the store thinned their rows, does not
//! decode (item 528); a block of the analysed group whose ticks do not decode has no second to read
//! ([`UnplacedBlock`]); slow-group samples enter the mapper's slow window in tick order, and those of a stored block of
//! a slower group that do not decode, stored or moved to quarantine, enter it as samples not read
//! (`Mapper::slow_unread`, item 571, BC-3454): a second that would use one of a series that can change the labels is
//! left out of the relabel and read without it by Explain, as for the analysed group;
//! inventory snapshots apply by the label engine's rule (the last one taken before the range, then those taken
//! within it). A recompute from the first stored second of a run gives the stored labels exactly; one that
//! starts later warms the classifier up from its own start (Explain reads at least [`WARM_UP_SECONDS`]
//! before the explained second). A CPU_ALL run under way when the range starts has its first seconds before it:
//! its reference clock comes from the stored labels (`label.clock.reference`, N3C-F01), which hold the value
//! the online classifier used; a block of them that does not decode says nothing about it, as older labels (item 528).
//! A raw row moved to quarantine since schema v3 is one that does not decode, over the block it had at the move
//! ([`quarantined_rows`], item 528's second part, BC-3490); one moved before keeps no series and reads as samples
//! without a value.
//!
//! [`InputStream`] reads the same inputs slice by slice, the mapper carried from one slice to the next, so that
//! a long range (the relabel's replay of a day, RELABEL) never holds more than one slice of values; [`read`] is
//! one slice over the whole range.

use crate::analytics::ANALYSED_GROUP;
use crate::recompute_moved::{MovedRows, SlowBlocks, SlowUnread, union};
use perfy_analyze::ClassifierConfig;
use perfy_analyze::engine::LabelEngine;
use perfy_analyze::explain::Explanation;
use perfy_analyze::mapper::{Layout, MachineFacts, Mapper, OtherIn, ProcRowIn, ProcSecond};
#[cfg(test)]
use perfy_analyze::pipeline::TickLabel;
use perfy_analyze::signals::SecondInput;
use perfy_collect::groups::LABEL_GROUP;
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::{EntityKey, MetricName, SeriesId, SeriesKey, SourceName};
use perfy_model::time::Timestamp;
use perfy_store::bytes::DecodeError;
use perfy_store::catalogue::SeriesEntry;
use perfy_store::inventory::{LeftOutRow, MAX_HISTORY};
use perfy_store::kept_blocks::DecodedBlocks;
use perfy_store::proc_query::ProcRead;
use perfy_store::quarantine::{CorruptRow, Origin, QuarantinedRaw};
use perfy_store::reader::RawRead;
use perfy_store::seal::{BLOCK_DAY_US, block_span_us};
use perfy_store::view::StoreView;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Seconds read before an explained second, so that smoothing, hysteresis and the 60 s windows are warm.
pub const WARM_UP_SECONDS: i64 = 300;

/// Stored samples of one tick, as the mapper takes them (`Mapper::map_flagged`): the usable value and the flags, from
/// which Explain names a source that gave no usable value (item 116).
type Values = Vec<(SeriesId, Option<f64>, SampleFlags)>;

/// The stored input of a range, ready to replay.
pub struct Stored {
    pub layout: Layout,
    /// Facts in effect at the start of the range.
    pub facts: MachineFacts,
    /// Snapshots taken within the range.
    pub snapshots: Vec<(Timestamp, MachineFacts)>,
    /// One input per stored second of the analysed group.
    pub inputs: Vec<SecondInput>,
    /// The classifier's configuration (the `[analytics]` app map, M8.15); the compiled defaults unless
    /// [`Stored::with_config`] sets it.
    pub cfg: ClassifierConfig,
    /// The ticks with a stored label (`label.version`), which Explain's recompute steps by the relabel's rule
    /// (`label_feed`); `None` without the series: every second is stepped.
    pub labelled: Option<Labelled>,
    /// The stored seconds left out of `inputs` because their input could not be read, one entry per run of them with
    /// one block and one cause, in time order ([`InputStream::next`]).
    pub not_read: Vec<NotRead>,
    /// The ticks (µs) of those seconds, at most one per second of the range, as `inputs` ([`Stored::not_read_at`]).
    pub left_out: HashSet<i64>,
    /// The inventory snapshots the read of the facts left out ([`Facts::left_out`]), which Explain names: over the
    /// whole range, then, once [`Stored::explain`] explained a second, those taken before the last second it stepped
    /// (item 564).
    pub facts_left_out: FactsLeftOut,
    /// Item 528 (BC-977): the blocks of the stored CPU_ALL reference clocks (`label.clock.reference`) of the range that
    /// do not decode, whose seconds the recompute reads as labels that say nothing about the reference (it rebuilds
    /// it from the run, as for older builds); at most one per block of the range.
    pub references_unread: Vec<CorruptBlock>,
    /// Item 528 (BC-3404): the blocks of the analysed group whose chunk of a series no label depends on does not decode
    /// (`Layout::feeds_labels`), whose seconds were read without it; one per metric and block of the range.
    pub series_unread: Vec<CorruptBlock>,
    /// Item 528 (BC-3453): the blocks of the analysed group whose ticks row does not decode, none of whose seconds the
    /// range holds ([`Stored::unplaced_at`]); one per block of the range.
    pub unplaced: Vec<UnplacedBlock>,
    /// Item 571 (BC-3454): the stored seconds that Explain's recompute read from the series that decode, without those
    /// of their block of the analysed group whose samples do not decode and can change the labels ([`Cause::Samples`]),
    /// one entry per run of them with one block, in time order; the relabel leaves such seconds out instead
    /// ([`Stored::not_read`]). Empty but for [`read`] ([`InputStream::read_from_what_decodes`]).
    pub read_without: Vec<NotRead>,
    /// Item 562 (BC-3476): whether [`Stored::explain`] moved `facts` and `snapshots` into its engine. Explain holds one
    /// copy of the facts, so they are empty afterwards and a second explanation is refused.
    facts_moved: bool,
}

/// Why the process rows of a block of the analysed group are unknown (L3, BC-977).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unread {
    /// The stored block does not decode (the reason).
    Undecodable(String),
    /// The block did not decode and was moved to quarantine, by the daily job's process step or an upgrade's blob
    /// rewrite (the reason recorded with it; item 513, BC-3401).
    Quarantined(String),
}

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unread::Undecodable(why) => write!(f, "does not decode ({why})"),
            Unread::Quarantined(why) => {
                write!(f, "does not decode and was moved to quarantine ({why})")
            }
        }
    }
}

/// A process block of the analysed group whose rows are unknown: its seconds `[start, end)` are never seconds without
/// process rows (L3, BC-977).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadBlock {
    pub start: Timestamp,
    /// `start` plus the group's block span (`seal::block_span_us`).
    pub end: Timestamp,
    pub cause: Unread,
}

/// Why the stored seconds of a block get no input from the recompute (L3, BC-977): what of their input is unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// Their process rows: the analysed group's process block that holds them does not decode, stored or moved to
    /// quarantine ([`UnreadBlock`], item 513).
    Processes(Unread),
    /// Item 528: their samples of a series whose values can change the labels (`Layout::feeds_labels`, BC-3404): the
    /// stored block of the analysed group that holds them does not decode for that series (`metric`, the first such
    /// series of the block in catalogue order, and `reason`), nor for `more` other series of the block.
    Samples {
        metric: String,
        reason: String,
        more: usize,
    },
    /// Item 528: whether their process rows were thinned (RND-SR-01): no process row of theirs is stored, they lie off
    /// the IDLE grid, and the stored label that tells whether the store thinned their rows does not decode (the label
    /// series' `metric` and `reason`): their `label.state`, or their `label.confidence` while their state is IDLE.
    Thinning { metric: String, reason: String },
}

/// Stored seconds of the analysed group that a recompute leaves out (L3, BC-977, items 513 and 528): a run of seconds
/// of one block whose input is unknown for one cause ([`Cause`]). They get no input, never one from a part of their
/// stored data: the relabel keeps their labels (a second of an older version without inputs) and Explain names them as
/// not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotRead {
    /// The start of the block that does not decode: the process block, or the block of the samples or of the label.
    pub block: Timestamp,
    pub cause: Cause,
    /// The first and the last second left out. A stored second between them can be one that was read, when the cause
    /// does not reach every second of the block ([`Cause::Thinning`]); [`Stored::not_read_at`] tells them apart.
    pub first: Timestamp,
    pub last: Timestamp,
    /// The stored seconds left out.
    pub seconds: u64,
}

/// A stored block of one series that a read could not decode (item 528, BC-977): the series' samples at the block's
/// seconds are unknown, never absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptBlock {
    pub start: Timestamp,
    /// The end of the block ([`StoreView::block_end`]: the group's next block, the end of the block's UTC day or the
    /// group's sealed-until mark, whichever comes first).
    pub end: Timestamp,
    /// The series' metric.
    pub metric: String,
    /// Why it does not decode.
    pub reason: String,
    /// The block's ticks (µs) within the range read, from its group's ticks row, when only a chunk of the series does
    /// not decode ([`corrupt_blocks`]): the seconds whose value is unknown. `None` when the ticks row does not decode
    /// either: any time of `[start, end)` may be one of them. Item 528 (BC-3403): the span also covered the seconds
    /// without a tick (dropped by the online queue, or after the block's last tick), which the replay stepped as
    /// labelled ones.
    ticks: Option<HashSet<i64>>,
}

impl CorruptBlock {
    /// Whether the block holds the second `t` (µs): one of its ticks, or a time of its span when they are unknown.
    pub fn holds(&self, t: i64) -> bool {
        holds(self.start, self.end, self.ticks.as_ref(), t)
    }

    /// Whether the block holds a second of `[from, to)`, a range within the one read.
    pub fn touches(&self, from: Timestamp, to: Timestamp) -> bool {
        match &self.ticks {
            Some(ticks) => ticks
                .iter()
                .any(|t| from.micros() <= *t && *t < to.micros()),
            None => self.start < to && self.end > from,
        }
    }
}

/// Whether the second `t` (µs) is one of `ticks`, or a time of `[start, end)` when they are unknown.
fn holds(start: Timestamp, end: Timestamp, ticks: Option<&HashSet<i64>>, t: i64) -> bool {
    match ticks {
        Some(ticks) => ticks.contains(&t),
        None => start.micros() <= t && t < end.micros(),
    }
}

/// The blocks of the series `series` of `group`, named `metric`, whose samples a read of `range` (`read`) could not
/// read, with their ends and, for a chunk, their ticks within `range` ([`CorruptBlock::ticks`]) (item 528, BC-977):
/// the rows of `read.corrupt`, which do not decode, in their order, then the raw rows moved to quarantine of
/// `quarantined` ([`quarantined_rows`] of the range): the series' chunks and the group's ticks rows, each over its
/// block as it was at the move (BC-3490: the stored end, never the block that a later compaction made around it). The
/// reader reads a moved chunk's ticks as samples without a value, which are the block's ticks here
/// ([`moved_chunk_ticks`]: those the relabel wrote again since are read), unless the group's ticks row of the block
/// was moved too; a moved ticks row leaves the block without ticks.
pub(crate) fn corrupt_blocks(
    view: &StoreView,
    (group, series): (GroupId, SeriesId),
    metric: &str,
    read: &RawRead,
    quarantined: &MovedRows,
    range: (Timestamp, Timestamp),
) -> Result<Vec<CorruptBlock>, String> {
    let mut out = read
        .corrupt
        .iter()
        .map(|c| {
            let ticks = match c.origin {
                Origin::RawChunk => block_ticks(view, group, c.ts, range)?,
                _ => None,
            };
            Ok(CorruptBlock {
                start: c.ts,
                end: view.block_end(group, c.ts).map_err(ctx("block end"))?,
                metric: metric.to_owned(),
                reason: c.reason.clone(),
                ticks,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    // At most two rows per block of the bound (`recompute_moved::MAX_MOVED_BLOCKS`), so at most as many tick sets.
    let mut held: HashSet<(Timestamp, Timestamp)> = out.iter().map(|b| (b.start, b.end)).collect();
    for q in quarantined.of_series(group, series) {
        let (start, end) = (q.block.ts, q.block.end);
        if !held.insert((start, end)) {
            continue;
        }
        crate::advice_cmd::checkpoint()?;
        let ticks = (q.series.is_some() && !quarantined.ticks_moved(group, start, end))
            .then(|| moved_chunk_ticks(read, start, end));
        // 528-correctness-1: every tick of a moved chunk holds a sample again (the relabel rewrote its label block).
        if ticks.as_ref().is_some_and(HashSet::is_empty) {
            continue;
        }
        out.push(CorruptBlock {
            start,
            end,
            metric: metric.to_owned(),
            reason: q.block.reason.clone(),
            ticks,
        });
    }
    Ok(out)
}

/// The ticks (µs) within `[start, end)`, the block of a chunk moved to quarantine, at which `read` has neither a value
/// nor a flag: the samples the reader gives for a chunk that is no longer stored. A tick that holds a sample is one
/// the store wrote again after the move, as the relabel rewrites each label series of the blocks it relabels (a
/// `label.version` chunk moved to quarantine makes its block pending, `perfy_store::relabel::pending_blocks`), so its
/// sample is read (528-correctness-1: the moved row was taken as unread until retention deleted it, and Explain named
/// the rewritten block as one whose labels it could not read). The seconds a relabel kept hold no sample there either,
/// and stay unread.
fn moved_chunk_ticks(read: &RawRead, start: Timestamp, end: Timestamp) -> HashSet<i64> {
    read.points
        .iter()
        .filter(|p| p.value.is_none() && p.flags.is_empty())
        .map(|p| p.ts.micros())
        .filter(|t| start.micros() <= *t && *t < end.micros())
        .collect()
}

/// The most raw rows moved to quarantine that one read of the recompute takes ([`quarantined_rows`], item 528). A read
/// covers at most a slice of the relabel's replay (`relabel::SLICE`, 30 min) or Explain's range (380 s), shorter than a
/// 4 h block, so it meets at most two blocks of each series and of each ticks row, and a third once a day was compacted
/// after a move: 8 192 rows hold the analysed group's and the label group's rows of a whole block for a few thousand
/// series, about 1.5 MB at 200 bytes a row. The read of the slower groups (item 571) is a separate read under the same
/// bound: their blocks are daily, and a slice with the three periods before it (at most 3 h) meets at most two of each
/// series.
pub(crate) const MAX_QUARANTINED_READ: usize = 8_192;

/// The raw rows of the analysed group and of the label group moved to quarantine since schema v3 whose block meets
/// `[from, to)` (item 528, BC-977; `perfy_store::quarantine::raw_rows_of_groups`), at most
/// [`MAX_QUARANTINED_READ`]. More than that is an error: the seconds of the rows left unread would read as samples
/// without a value, which the recompute reads as seconds without the series. A row moved before v3 keeps no series and
/// is not among them: its block still reads as samples without a value (TM-91). Each block is held once, and at most
/// [`crate::recompute_moved::MAX_MOVED_BLOCKS`] of a series ([`MovedRows`]).
pub(crate) fn quarantined_rows(
    view: &StoreView,
    from: Timestamp,
    to: Timestamp,
) -> Result<MovedRows, String> {
    quarantined_rows_of(view, &[ANALYSED_GROUP, LABEL_GROUP.id], from, to)
}

/// [`quarantined_rows`] of the sample groups `groups` (item 571: the slower groups a stream reads, over its slice and
/// the three periods before it whose samples its seconds use).
fn quarantined_rows_of(
    view: &StoreView,
    groups: &[GroupId],
    from: Timestamp,
    to: Timestamp,
) -> Result<MovedRows, String> {
    let read = view
        .quarantined_raw(groups, from, to, MAX_QUARANTINED_READ)
        .map_err(ctx("quarantined rows"))?;
    if read.more {
        return Err(format!(
            "quarantined rows: more than {MAX_QUARANTINED_READ} rows moved to quarantine meet {} to {}, so the \
             recompute cannot tell which of its seconds it reads",
            crate::format::utc(from),
            crate::format::utc(to)
        ));
    }
    Ok(MovedRows::new(read.rows, (from, to)))
}

/// The ticks (µs) within `[from, to)` of the sealed block of `group` that starts at `start`, from its ticks row; `None`
/// when the row is gone, refused by its size cap or does not decode (item 528).
fn block_ticks(
    view: &StoreView,
    group: GroupId,
    start: Timestamp,
    (from, to): (Timestamp, Timestamp),
) -> Result<Option<HashSet<i64>>, String> {
    let row = match view.ticks_row(group, start) {
        Ok(row) => row,
        Err(perfy_store::view::ViewError::Relabel(
            perfy_store::relabel::RelabelError::Corrupt(_),
        )) => {
            return Ok(None);
        }
        Err(e) => return Err(format!("ticks row: {e}")),
    };
    Ok(row.and_then(|(blob, count)| {
        let ticks = perfy_store::ticks::decode_ticks(&blob).ok()?;
        (u64::try_from(ticks.len()).ok() == Some(count)).then(|| {
            ticks
                .iter()
                .map(|t| t.micros())
                .filter(|t| from.micros() <= *t && *t < to.micros())
                .collect()
        })
    }))
}

/// A stored block of the analysed group whose ticks row does not decode (item 528, BC-3453): none of its samples can be
/// placed, so the store cannot tell which seconds of `[start, end)` it holds; the recompute has none of them. A second
/// of the span is not read, never one without stored data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnplacedBlock {
    pub start: Timestamp,
    /// The end of the block ([`StoreView::block_end`]).
    pub end: Timestamp,
    /// Why its ticks row does not decode.
    pub reason: String,
}

impl UnplacedBlock {
    /// Whether the time `t` lies in the block's span.
    pub fn holds(&self, t: Timestamp) -> bool {
        self.start <= t && t < self.end
    }
}

/// The ticks of a range with a stored label (`label.version`), which Explain's recompute steps by the relabel's rule
/// (`label_feed`), and the blocks of the series that do not decode (item 528, BC-977). The version of a second such a
/// block holds is unknown, and the second is stepped, as every second is without the series: the block's ticks are
/// the seconds the online classifier settled and so stepped (labelled, or unlabelled by LV-03), and when they do not
/// decode either, every time of the block is stepped ([`CorruptBlock::holds`]). Such a second is never taken as one
/// without a label, which the step rule reads as one the online queue dropped (a gap) or a crash's tail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Labelled {
    /// The ticks (µs) with a stored label.
    pub ticks: HashSet<i64>,
    pub unread: Vec<CorruptBlock>,
}

impl Labelled {
    /// Whether the stored second `t` is stepped as one with a stored label: it has one, or its block does not decode.
    pub fn steps(&self, t: Timestamp) -> bool {
        self.ticks.contains(&t.micros()) || self.unread.iter().any(|b| b.holds(t.micros()))
    }
}

/// Stored seconds of the analysed group whose input is unknown for `cause` (L3, BC-977): those of `[start, end)`, or of
/// `ticks` when known ([`CorruptBlock::ticks`]); `start` is the start of the block that does not decode.
#[derive(Debug, Clone)]
struct Unknown {
    start: Timestamp,
    end: Timestamp,
    ticks: Option<HashSet<i64>>,
    cause: Cause,
}

impl Unknown {
    fn holds(&self, t: i64) -> bool {
        holds(self.start, self.end, self.ticks.as_ref(), t)
    }
}

/// A stored block of the analysed group in which the samples of some series the mapper reads do not decode (item
/// 528, BC-977).
#[derive(Debug, Clone)]
struct SampleBlock {
    start: Timestamp,
    end: Timestamp,
    /// The series whose chunk of the block does not decode, in catalogue order: their sources' readings there are
    /// unknown (`Mapper::note_unread`, BC-3421).
    series: Vec<SeriesId>,
    /// Why the block's seconds get no input: `None` when none of `series` can change the labels
    /// (`Layout::feeds_labels`, BC-3404), so they are read without them.
    cause: Option<Cause>,
}

impl SampleBlock {
    fn holds(&self, t: i64) -> bool {
        self.start.micros() <= t && t < self.end.micros()
    }
}

/// The most blocks that [`InputStream::sample_blocks`] gives a slice: every second of the slice is looked up among
/// them. A slice of 30 min meets two or three.
const MAX_SAMPLE_BLOCKS: usize = 4 * crate::recompute_moved::MAX_MOVED_BLOCKS;

/// Whether the tick `t` (µs) lies off the IDLE process grid, where the store thins the process rows of an IDLE second
/// (RND-SR-01).
fn off_grid(t: i64) -> bool {
    t.rem_euclid(perfy_analyze::pipeline::PROCESS_IDLE_GRID_US) != 0
}

/// What the stored labels of a slice say of its seconds without stored process rows (RND-SR-01,
/// [`InputStream::thinned_seconds`]).
#[derive(Debug, Default)]
struct Thinned {
    /// The ticks (µs) off the IDLE grid whose stored label is IDLE with a confidence above 0: the store thinned their
    /// process rows.
    ticks: HashSet<i64>,
    /// The ticks (µs) off the IDLE grid whose stored label is IDLE.
    idle: HashSet<i64>,
    /// Item 528 (BC-977): the `label.state` blocks that do not decode: whether a labelled second of theirs was IDLE is
    /// unknown.
    state: Vec<Unknown>,
    /// Item 528: the `label.confidence` blocks that do not decode: whether an IDLE second of theirs was thinned is
    /// unknown (an IDLE label at confidence 0 is an older build's, LV-03, whose rows the store kept).
    confidence: Vec<Unknown>,
}

impl Thinned {
    /// The label block that does not decode and leaves unknown whether the second `t` (µs), off the IDLE grid and
    /// without stored process rows, was thinned (item 528): its `label.state` block, or its `label.confidence` block
    /// while its state reads IDLE (BC-3404: a state that reads another state is a second the store kept the rows of).
    fn unknown(&self, t: i64) -> Option<&Unknown> {
        self.state.iter().find(|b| b.holds(t)).or_else(|| {
            self.idle
                .contains(&t)
                .then(|| self.confidence.iter().find(|b| b.holds(t)))
                .flatten()
        })
    }
}

/// The label blocks that do not decode as seconds whose thinning is unknown ([`Cause::Thinning`]): the block's labelled
/// seconds when its ticks decode, else its span.
fn thinning(blocks: Vec<CorruptBlock>) -> Vec<Unknown> {
    blocks
        .into_iter()
        .map(|b| Unknown {
            start: b.start,
            end: b.end,
            ticks: b.ticks,
            cause: Cause::Thinning {
                metric: b.metric,
                reason: b.reason,
            },
        })
        .collect()
}

fn ctx<E: std::fmt::Display>(what: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// The block span of the analysed group: `seal::block_span_us` of its period, the widest without its row (as the
/// store reads its blocks, `proc_query::for_each_sealed`).
fn analysed_span(view: &StoreView) -> Result<i64, String> {
    Ok(view
        .groups()
        .map_err(ctx("catalogue"))?
        .iter()
        .find(|g| g.id == ANALYSED_GROUP)
        .map_or(BLOCK_DAY_US, |g| block_span_us(g.period_us)))
}

/// L3 (BC-977): the process blocks of the analysed group over `[from, to)` whose rows are unknown, in time order: the
/// rows of `corrupt` (the stored blocks that a read of the range could not decode, [`ProcRead::corrupt`]) that are
/// the group's, and the blocks moved to quarantine (item 513, BC-3401: the daily job's process step quarantines a
/// block that does not decode, an upgrade's blob rewrite one it cannot rewrite). Another group's block does not
/// count, as only the analysed group's rows are used. The quarantine keeps no group: a quarantined block at a start
/// where the group has a stored block is another group's, one at another start counts as the group's (process rows
/// come from the 1 s group alone), so that its seconds stay unknown. The Advice readers fail their read
/// (`advice_cmd::undecodable_block`) and the recompute leaves the seconds out ([`InputStream::next`]).
pub(crate) fn undecodable_blocks(
    view: &StoreView,
    corrupt: &[CorruptRow],
    from: Timestamp,
    to: Timestamp,
) -> Result<Vec<UnreadBlock>, String> {
    // The widest span first: the group's span needs the catalogue, read only when something is found.
    let lower = Timestamp::from_micros(from.micros().saturating_sub(BLOCK_DAY_US));
    let read = view
        .quarantined(Origin::ProcBlock, lower, to, MAX_QUARANTINED_PROCESS_BLOCKS)
        .map_err(ctx("quarantined process rows"))?;
    // Item 633 (BC-3745): the blocks not read start at or after the last one read, so their seconds are unknown from
    // there to the end of the range.
    let rest = read.more.then(|| {
        let start = read.rows.last().map_or(lower, |q| q.ts);
        UnreadBlock {
            start,
            end: to.max(start),
            cause: Unread::Quarantined(format!(
                "more than {MAX_QUARANTINED_PROCESS_BLOCKS} process blocks of {} to {} were moved to quarantine; \
                 those from this one on were not read",
                crate::format::utc(lower),
                crate::format::utc(to)
            )),
        }
    });
    let quarantined = read.rows;
    if corrupt.is_empty() && quarantined.is_empty() && rest.is_none() {
        return Ok(Vec::new());
    }
    let span = analysed_span(view)?;
    let stored = view
        .proc_blocks(ANALYSED_GROUP, from, to)
        .map_err(ctx("process rows"))?;
    let block = |start: Timestamp, cause: Unread| UnreadBlock {
        start,
        end: Timestamp::from_micros(start.micros().saturating_add(span)),
        cause,
    };
    let ids: HashSet<i64> = stored.iter().map(|b| b.id).collect();
    let starts: HashSet<i64> = stored.iter().map(|b| b.block_start).collect();
    let mut out: Vec<UnreadBlock> = corrupt
        .iter()
        .filter(|c| ids.contains(&c.id))
        .map(|c| block(c.ts, Unread::Undecodable(c.reason.clone())))
        .collect();
    out.extend(
        quarantined
            .into_iter()
            .filter(|q| q.ts.micros().saturating_add(span) > from.micros())
            .filter(|q| !starts.contains(&q.ts.micros()))
            .map(|q| block(q.ts, Unread::Quarantined(q.reason))),
    );
    out.sort_by_key(|b| b.start);
    // Two quarantined blocks at one start (groups the quarantine does not tell apart): one block of seconds.
    out.dedup_by_key(|b| b.start);
    // The seconds not read replace the blocks they cover from their start on.
    if let Some(rest) = rest {
        out.retain(|b| b.start < rest.start);
        out.push(rest);
    }
    Ok(out)
}

/// The most process blocks moved to quarantine that one read of [`undecodable_blocks`] takes (item 633, BC-3745). The
/// quarantine keeps no group, so it counts the blocks of every group. A read covers its range and the day before it
/// (the recompute's slices of at most 30 min, Advice's reads of at most 4 h, `advice_cmd::STRESS_BLOCK_HOURS`), so
/// with blocks of at least 4 h, each moved once, it meets at most 8 blocks of each group. Each row read holds at
/// most about 1 KB (a reason of at most `perfy_store::quarantine::REASON_CHARS` characters), about 1 MB for the read.
/// Past it, the seconds from the last block read to the end of the range are one unknown block. Only a damaged or
/// tampered file holds more.
pub(crate) const MAX_QUARANTINED_PROCESS_BLOCKS: usize = 1_024;

/// The stored process rows of the analysed group over `[from, to)`, by tick (µs), in the form the mapper takes. A
/// block whose rows are unknown gives no rows here; [`InputStream`] leaves its seconds out
/// ([`undecodable_blocks`]).
pub(crate) fn proc_seconds(
    view: &StoreView,
    from: Timestamp,
    to: Timestamp,
) -> Result<HashMap<i64, ProcSecond>, String> {
    let procs = view.read_procs(from, to).map_err(ctx("process rows"))?;
    analysed_seconds(view, &procs)
}

/// The process rows of the analysed group in `procs`, by tick (µs), in the form the mapper takes.
fn analysed_seconds(
    view: &StoreView,
    procs: &ProcRead,
) -> Result<HashMap<i64, ProcSecond>, String> {
    let ids = procs
        .ticks
        .iter()
        .flat_map(|(_, t)| t.rows.iter().map(|r| r.instance));
    let known = view.instances(ids).map_err(ctx("process instances"))?;
    let mut rows: HashMap<i64, ProcSecond> = HashMap::new();
    for (g, t) in &procs.ticks {
        if *g != ANALYSED_GROUP {
            continue;
        }
        let second = ProcSecond {
            rows: t
                .rows
                .iter()
                .filter_map(|r| {
                    let i = known.get(&r.instance)?;
                    Some(ProcRowIn {
                        pid: u64::try_from(i.pid).ok()?,
                        create_time: i.create_time,
                        parent_pid: u64::try_from(i.parent_pid).unwrap_or(0),
                        image: i.image.clone(),
                        cpu_time: r.cpu_time,
                        working_set: r.working_set,
                        private_bytes: r.private_bytes,
                        io_read: r.io_read,
                        io_write: r.io_write,
                        gpu: r.gpu,
                        in_run: r.in_run,
                        run_render: r.run_render,
                    })
                })
                .collect(),
            foreground: t.foreground.and_then(|f| {
                let i = known.get(&f)?;
                Some((u64::try_from(i.pid).ok()?, i.create_time))
            }),
            other: OtherIn {
                processes: t.other.processes,
                cpu_time: t.other.cpu_time,
                private_bytes: t.other.private_bytes,
                io_bytes: t.other.io_bytes,
            },
        };
        rows.insert(t.tick.micros(), second);
    }
    Ok(rows)
}

/// The CPU_ALL reference clocks stored with the labels of a range (N3C-F01, N3K-F01; [`stored_references`]).
#[derive(Debug, Default)]
struct StoredReferences {
    /// MHz by tick (µs).
    mhz: HashMap<i64, f64>,
    /// The first tick (µs) from which the series exists. Labels from that tick on that have no value in `mhz` were
    /// written without a reference; labels before it, or all labels without the series (older builds), say nothing
    /// about it.
    since: Option<i64>,
    /// Item 528 (BC-977): the blocks of the series that do not decode, whose labels say nothing about it either, as
    /// those of older builds, never labels written without a reference: at most one per block of the range read.
    unread: Vec<CorruptBlock>,
}

impl StoredReferences {
    /// The stored reference of the second `t` (µs) as `SecondInput::stored_reference_mhz` takes it.
    fn at(&self, t: i64) -> Option<Option<f64>> {
        self.since
            .filter(|since| t >= *since && !self.unread.iter().any(|b| b.holds(t)))
            .map(|_| self.mhz.get(&t).copied())
    }
}

/// The most blocks that [`StoredReferences::unread`] holds, over the reference series of every catalogue source (item
/// 615: the catalogue sets their number without a cap). A PC has one source, which gives a block or two.
const MAX_REFERENCES_UNREAD: usize = 4 * crate::recompute_moved::MAX_MOVED_BLOCKS;

/// The CPU_ALL reference clock stored with the labels of `[from, to)` (`label.clock.reference` of the layout's
/// package, `entries`; [`StoredReferences`]), with the raw rows moved to quarantine of the range (`quarantined`). With
/// more than [`MAX_REFERENCES_UNREAD`] blocks that do not decode, the whole range is one: no reference of it is taken
/// for one the labels were written without.
fn stored_references(
    view: &StoreView,
    entries: &[SeriesEntry],
    (from, to): (Timestamp, Timestamp),
    quarantined: &MovedRows,
) -> Result<StoredReferences, String> {
    let mut out = StoredReferences::default();
    for e in entries {
        if let Some(first) = e.first_ts {
            out.since = Some(out.since.map_or(first.micros(), |s| s.min(first.micros())));
        }
        let read = view
            .read_series(e.id, from, to)
            .map_err(ctx("reference clock"))?;
        out.unread.extend(corrupt_blocks(
            view,
            (e.group, e.id),
            &e.metric,
            &read,
            quarantined,
            (from, to),
        )?);
        if out.unread.len() > MAX_REFERENCES_UNREAD {
            out.unread = vec![CorruptBlock {
                start: from,
                end: to,
                metric: e.metric.clone(),
                reason: format!(
                    "one of more than {MAX_REFERENCES_UNREAD} blocks of the reference clocks that do not decode"
                ),
                ticks: None,
            }];
            break;
        }
        for p in read.points {
            if let Some(mhz) = perfy_analyze::signals::clock_mhz(p.usable().map(|hz| hz / 1e6)) {
                out.mhz.insert(p.ts.micros(), mhz);
            }
        }
    }
    Ok(out)
}

/// The facts of a range: those in effect at its start and the snapshots taken within it.
pub struct Facts {
    pub facts: MachineFacts,
    pub snapshots: Vec<(Timestamp, MachineFacts)>,
    /// The snapshots the read left out, whose facts the replay does not apply.
    pub left_out: FactsLeftOut,
}

/// The inventory snapshots that the read of a range's facts left out (item 517, BC-3329). The replay applies the facts
/// of the snapshots it read: where a snapshot left out would have applied, the facts in effect before it stay. At the
/// start of the range those are the facts of the newest snapshot before it that decodes among the 16 newest rows
/// before it (`perfy_store::inventory::HistoryRead::before`), or no facts at all when none of those rows decodes
/// ([`FactsLeftOut::start_unread`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FactsLeftOut {
    /// The rows refused (a blob over its size cap, one that does not decode, a value that is no blob; `None`: a row
    /// gone before its blob was read), by time, with why: those within the range, and those before it newer than the
    /// snapshot in effect at its start (`perfy_store::inventory::LeftOutRows::rows`, at most 1 016).
    pub rows: Vec<LeftOutRow>,
    /// Rows before the range were refused and none of the rows the read examined there decodes (at most the 16 newest):
    /// the replay starts from no facts (`MachineFacts::default`), where the snapshot in effect would have applied.
    pub start_unread: bool,
    /// More than `inventory::MAX_HISTORY` rows within the range: the time of the first one that was not read
    /// (`LeftOutRows::unread_from`); it and those after it were not applied.
    pub unread_from: Option<Timestamp>,
}

impl FactsLeftOut {
    /// What was left out that a replay which stepped the seconds up to `last` (`None`: none) could have applied: a
    /// snapshot taken at `t` applies from the first second stepped after `t` (analytics.md §3.1), so the rows taken at
    /// or after `last` change nothing that it stepped. The relabel's facts read reaches 24 h past its block, its replay
    /// only as far as what began in the block stays open (517-correctness-1).
    pub fn stepped_until(self, last: Option<Timestamp>) -> FactsLeftOut {
        let Some(last) = last else {
            return FactsLeftOut::default();
        };
        FactsLeftOut {
            rows: self.rows.into_iter().filter(|(t, _)| *t < last).collect(),
            start_unread: self.start_unread,
            unread_from: self.unread_from.filter(|t| *t < last),
        }
    }

    /// Why the newest of the refused rows was refused.
    fn newest(&self) -> Option<&DecodeError> {
        self.rows.iter().rev().find_map(|(_, why)| why.as_ref())
    }

    /// What was left out, in the words of Explain's note and of the relabel's log line; `None` when nothing was.
    pub fn text(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.rows.is_empty() {
            let newest = self
                .newest()
                .map_or_else(String::new, |why| format!(" (the newest: {why})"));
            parts.push(format!(
                "{} stored inventory snapshot(s) could not be read{newest}: their machine facts were not applied",
                self.rows.len()
            ));
        }
        if self.start_unread {
            parts.push(
                "no row read before the range decodes (at most the 16 newest are read), so the recompute started \
                 without machine facts"
                    .to_owned(),
            );
        }
        if self.unread_from.is_some() {
            parts.push(format!(
                "more than {MAX_HISTORY} inventory snapshots are stored in the range: the machine facts of those after \
                 the first {MAX_HISTORY} were not applied"
            ));
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

/// The facts of the inventory snapshots in effect over `[from, to)`, each snapshot mapped to its facts as the store
/// decodes it, with the rows the read left out (BC-3329: they were dropped without a word).
///
/// BOUND (item 517): one decoded snapshot at a time (up to about 4.8 MB at the item limits), and the facts of at most
/// `MAX_HISTORY` + 1, each at most about 54 KB (`MachineFacts::from_items`): 54 MB in all, with at most 1 016 rows
/// left out. The snapshots of the range were all decoded and held before they were mapped: up to 4.8 GB.
fn facts_of(view: &StoreView, from: Timestamp, to: Timestamp) -> Result<Facts, String> {
    let (read, left) = view
        .inventory_history_with_left_out(from, to, |s| {
            (s.taken_at, MachineFacts::from_items(s.items()))
        })
        .map_err(ctx("inventory"))?;
    let start_unread = read.before.is_none() && left.rows.iter().any(|(t, _)| *t < from);
    Ok(Facts {
        facts: read.before.map(|(_, facts)| facts).unwrap_or_default(),
        snapshots: read.within,
        left_out: FactsLeftOut {
            rows: left.rows,
            start_unread,
            unread_from: left.unread_from,
        },
    })
}

/// Whether the stored reference clocks of the labels are read ([`read`], Explain) or not (the relabel, whose
/// stored labels come from an older build).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum References {
    Read,
    Ignore,
}

/// The samples of one tick of a slower group, as the stream feeds them to the mapper.
#[derive(Debug, Default)]
struct SlowTick {
    /// The samples read.
    values: Values,
    /// Item 571 (BC-3454): the series whose stored sample of the tick could not be read ([`SlowUnread`]).
    unread: Vec<SeriesId>,
}

/// The ticks (µs) of the grid of `period` (µs) within `[from, to)`: those of a slower group's block whose ticks are
/// unknown (its ticks row does not decode), each a time at which a sample may be stored. At most
/// `(to - from) / period + 1`. The first is the first multiple of `period` at or after `from` (571-tests-1: rounded up
/// through a saturating sum, a `from` within a period of `i64::MAX` gave a tick before it).
fn grid_ticks(period: i64, from: i64, to: i64) -> Vec<i64> {
    let mut out = Vec::new();
    if period <= 0 {
        return out;
    }
    // `rem_euclid` lies in [0, period), so `period - offset` lies in (0, period].
    let offset = from.rem_euclid(period);
    let first = if offset == 0 {
        Some(from)
    } else {
        from.checked_add(period - offset)
    };
    let Some(mut t) = first else {
        return out;
    };
    while t < to {
        out.push(t);
        let Some(next) = t.checked_add(period) else {
            break;
        };
        t = next;
    }
    out
}

/// The stored inputs of a range, read slice by slice in time order ([`InputStream::next`]): the same inputs as
/// one [`read`] over the whole range, the mapper and the slow samples not fed yet carried from one slice to the
/// next.
pub struct InputStream {
    layout: Layout,
    /// The series the mapper reads: id, group and period (µs), in catalogue order.
    reads: Vec<(SeriesId, GroupId, i64)>,
    /// The group and the metric of each series of `reads` of a slower group (item 571: the cause names it).
    slow_series: HashMap<SeriesId, (GroupId, String)>,
    periods: HashMap<GroupId, i64>,
    mapper: Mapper,
    /// Slow-group samples read but not fed yet (their tick is after the last second of the slice).
    slow: BTreeMap<(i64, u16), SlowTick>,
    /// Item 571 (BC-3454): the blocks of the slower groups whose samples could not be read and whose samples
    /// the slices to come can still use (a block is dropped three periods after its end), within bounds
    /// ([`SlowBlocks`]): its chunk does not decode, the group's ticks row of the block does not, or one of them was
    /// moved to quarantine (over the block it had at the move, BC-3490).
    slow_unread: SlowBlocks,
    /// The start of the next slice.
    next: Timestamp,
    first: bool,
    /// The reference clock series of the layout's package, when they are read.
    references: Option<Vec<SeriesEntry>>,
    /// The stored `label.state` and `label.confidence` series of the system (RND-SR-01): a second without stored
    /// process rows whose stored label is IDLE with a confidence above 0 was thinned by the store's IDLE grid.
    idle_labels: (Option<SeriesId>, Option<SeriesId>),
    /// The stored `label.version` series of the system: a tick with a stored label.
    version_labels: Option<SeriesId>,
    /// The decoded sealed blocks kept from one slice to the next ([`InputStream::keep_blocks`], item 260); `None`:
    /// each read decodes its blocks.
    kept: Option<DecodedBlocks>,
    /// The budget of `kept` ([`InputStream::keep_blocks`]): blocks freed while lent ([`InputStream::return_kept`]) are
    /// kept again from the next read on.
    keep: Option<usize>,
    /// The seconds the slices read so far left out, in time order ([`InputStream::next`]): one entry per run of them
    /// with one block and one cause. A block of one kind (process rows, the analysed group's samples, the labels)
    /// gives its cause to a run of seconds that a block of another kind can split once, where it starts or ends, so
    /// there are at most a few entries per block of the range the stream reads (14 blocks of each kind for the
    /// relabel's longest replay of 1 h + 1 day + 24 h over 4 h blocks).
    not_read: Vec<NotRead>,
    /// The ticks (µs) of those seconds, kept only when [`InputStream::keep_left_out`] asked for them: at most one per
    /// second the stream reads.
    left_out: Option<HashSet<i64>>,
    /// The stretches of those seconds (µs, the first and the last), in time order: consecutive seconds left out make
    /// one ([`InputStream::left_out_at`]). At most one per block that does not decode and hole in its ticks, or, for
    /// seconds whose thinning is unknown ([`Cause::Thinning`]), one per second the stream reads.
    left_out_runs: Vec<(i64, i64)>,
    /// Item 528 (BC-3404): the analysed group's blocks whose chunk of a series no label depends on does not decode
    /// (`Layout::feeds_labels`), read without it, which Explain names. One per metric and block start, in the order
    /// found: at most the metrics `feeds_labels` leaves out (three) per block the stream reads.
    series_unread: Vec<CorruptBlock>,
    /// Item 528 (BC-3453): the analysed group's blocks whose ticks row does not decode or was moved to quarantine, one
    /// per block start, in the order of their ends (the slices read forward, [`InputStream::sample_blocks`]): at most
    /// one per block the stream reads, and one per ticks row moved.
    unplaced: Vec<UnplacedBlock>,
    /// How many of `unplaced` the mapper's source tracking has taken (`Mapper::note_unread` at their last second, once
    /// the replay passed them).
    unplaced_noted: usize,
    /// Item 528 (BC-977): the blocks of the stored reference clocks that do not decode ([`StoredReferences::unread`]),
    /// one per block start, in the order found, for Explain's notes (528-tests-5: [`read`] read the series a second
    /// time for them): at most one per block the stream reads.
    references_unread: Vec<CorruptBlock>,
    /// Item 571 (BC-3454): `Some` when the seconds of a block whose samples of a series that can change the labels do
    /// not decode are read from the series that decode ([`InputStream::read_from_what_decodes`], Explain), with the
    /// runs of them read so far, in time order, as [`InputStream::not_read`]: at most a few per block the stream
    /// reads. `None` (the relabel): they are left out.
    read_without: Option<Vec<NotRead>>,
}

/// Records the second `t` of the block that starts at `block`, of `cause`, in `runs` (in time order): a second of the
/// same block and cause as the last run extends it.
fn add_to_runs(runs: &mut Vec<NotRead>, block: Timestamp, cause: &Cause, t: Timestamp) {
    match runs.last_mut() {
        Some(n) if n.block == block && n.cause == *cause => {
            n.last = t;
            n.seconds = n.seconds.saturating_add(1);
        }
        _ => runs.push(NotRead {
            block,
            cause: cause.clone(),
            first: t,
            last: t,
            seconds: 1,
        }),
    }
}

impl InputStream {
    /// Prepares the stream from `from`: the layout of the series stored over `[from, layout_to)`, with the series
    /// stored outside that span noted for the missing-source list ([`Layout::note_stored_outside`]), the facts in
    /// effect at `from` and the snapshots taken within `[from, facts_to)`, with the rows their read left out
    /// ([`facts_of`]).
    pub fn open(
        view: &StoreView,
        from: Timestamp,
        layout_to: Timestamp,
        facts_to: Timestamp,
        references: References,
    ) -> Result<(InputStream, Facts), String> {
        let entries = view.series().map_err(ctx("catalogue"))?;
        let periods: HashMap<GroupId, i64> = view
            .groups()
            .map_err(ctx("catalogue"))?
            .into_iter()
            .map(|g| (g.id, g.period_us))
            .collect();
        let mut keys: Vec<(SeriesId, SeriesKey)> = Vec::new();
        // At most one per entry of the catalogue, which `entries` already holds.
        let mut outside: Vec<SeriesKey> = Vec::new();
        for e in entries.iter().filter(|e| e.group != LABEL_GROUP.id) {
            let (Ok(metric), Ok(entity), Ok(source)) = (
                MetricName::new(&e.metric),
                EntityKey::parse(&e.entity),
                SourceName::new(&e.source),
            ) else {
                continue;
            };
            let key = SeriesKey {
                metric,
                entity,
                source,
            };
            if e.last_ts.is_some_and(|l| l < from) || e.first_ts.is_some_and(|f| f >= layout_to) {
                outside.push(key);
            } else {
                keys.push((e.id, key));
            }
        }
        let mut layout = Layout::new(keys.iter().map(|(id, k)| (*id, k)));
        // Item 546 (546-correctness-1, BC-3419): PresentMon's series, which its provider writes only while it has a
        // frame target, left the span 300 s after the last game, and Explain named PresentMon on every such second.
        layout.note_stored_outside(&outside);
        let reads: Vec<(SeriesId, GroupId, i64)> = entries
            .iter()
            .filter(|e| layout.reads(e.id))
            .map(|e| {
                (
                    e.id,
                    e.group,
                    periods.get(&e.group).copied().unwrap_or(1_000_000),
                )
            })
            .collect();
        let slower: HashSet<SeriesId> = reads
            .iter()
            .filter(|(_, g, p)| *g != ANALYSED_GROUP && *p > 1_000_000)
            .map(|(id, _, _)| *id)
            .collect();
        let slow_series = entries
            .iter()
            .filter(|e| slower.contains(&e.id))
            .map(|e| (e.id, (e.group, e.metric.clone())))
            .collect();
        let references = (references == References::Read).then(|| {
            let package = layout
                .package
                .clone()
                .unwrap_or_else(|| EntityKey::cpu_package(0));
            entries
                .iter()
                .filter(|e| {
                    e.group == LABEL_GROUP.id
                        && e.metric == perfy_analyze::record::REFERENCE_METRIC
                        && EntityKey::parse(&e.entity).is_ok_and(|k| k == package)
                })
                .cloned()
                .collect()
        });
        let label_series = |metric: &str| {
            entries
                .iter()
                .find(|e| {
                    e.group == LABEL_GROUP.id
                        && e.metric == metric
                        && EntityKey::parse(&e.entity).is_ok_and(|k| k == EntityKey::system())
                })
                .map(|e| e.id)
        };
        let idle_labels = (
            label_series("label.state"),
            label_series("label.confidence"),
        );
        let version_labels = label_series("label.version");
        let facts = facts_of(view, from, facts_to)?;
        Ok((
            InputStream {
                mapper: Mapper::new(layout.clone()),
                layout,
                reads,
                slow_series,
                periods,
                slow: BTreeMap::new(),
                slow_unread: SlowBlocks::default(),
                next: from,
                first: true,
                references,
                idle_labels,
                version_labels,
                kept: None,
                keep: None,
                not_read: Vec::new(),
                left_out: None,
                left_out_runs: Vec::new(),
                series_unread: Vec::new(),
                unplaced: Vec::new(),
                unplaced_noted: 0,
                references_unread: Vec::new(),
                read_without: None,
            },
            facts,
        ))
    }

    /// Item 571 (BC-3454): reads the seconds of a stored block of the analysed group in which the samples of a series
    /// that can change the labels do not decode ([`Cause::Samples`]) from the series that decode, where the stream
    /// leaves them out, and records them ([`Stored::read_without`]). Such a series has no sample over those seconds and
    /// no value held from before them (`Mapper::drop_held`): nothing is made up for it, and its source is not named
    /// missing there (`Mapper::note_unread`). For Explain only: the unit is the stored block, a whole UTC day once the
    /// day is compacted, and one chunk that does not decode left each second of that day without an explanation; the
    /// relabel keeps leaving them out, so that their labels, given with the series, stay.
    pub fn read_from_what_decodes(&mut self) {
        self.read_without = Some(Vec::new());
    }

    /// Keeps the ticks of the seconds left out ([`NotRead`]), so that a stored second that was not read can be told
    /// from a gap between two left-out seconds ([`read`], Explain's few hundred seconds; the relabel does not ask).
    pub fn keep_left_out(&mut self) {
        self.left_out = Some(HashSet::new());
    }

    /// Keeps the decoded sealed blocks of the stream's reads from one slice to the next, at most `budget` bytes
    /// (item 260, P-F20 of the 0.2.4 audit; [`DecodedBlocks`]): a block that several slices read is decoded once
    /// while its rows do not change. The inputs are the same.
    pub fn keep_blocks(&mut self, budget: usize) {
        self.kept = Some(DecodedBlocks::new(budget));
        self.keep = Some(budget);
    }

    /// Lends the kept blocks ([`InputStream::keep_blocks`]; `None` when the stream keeps none) to a caller that may
    /// free them before [`InputStream::return_kept`] (item 563: the relabel's read turn, while an Advice evaluation
    /// reads).
    pub fn lend_kept(&mut self) -> Option<DecodedBlocks> {
        self.kept.take()
    }

    /// Takes back the blocks lent by [`InputStream::lend_kept`]; when they were freed, the stream keeps new ones from
    /// its next read on, within the same budget. The inputs are the same: a block not kept is decoded at its read.
    pub fn return_kept(&mut self, kept: Option<DecodedBlocks>) {
        self.kept = kept.or_else(|| self.keep.map(DecodedBlocks::new));
    }

    /// The samples of `id` over `[from, to)` in `view`, through the kept blocks when the stream keeps them.
    pub fn read_series(
        &mut self,
        view: &StoreView,
        id: SeriesId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<RawRead, perfy_store::view::ViewError> {
        match &mut self.kept {
            Some(kept) => view.read_series_kept(id, from, to, kept),
            None => view.read_series(id, from, to),
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The ticks of `[from, to)` with a stored label, and the blocks of `label.version` that do not decode (item 528:
    /// their seconds are stepped, [`Labelled`]); `None` without the `label.version` series.
    pub fn labelled(
        &mut self,
        view: &StoreView,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Option<Labelled>, String> {
        let Some(id) = self.version_labels else {
            return Ok(None);
        };
        let read = self
            .read_series(view, id, from, to)
            .map_err(ctx("stored label versions"))?;
        let quarantined = quarantined_rows(view, from, to)?;
        Ok(Some(Labelled {
            ticks: read.points.iter().map(|p| p.ts.micros()).collect(),
            unread: corrupt_blocks(
                view,
                (LABEL_GROUP.id, id),
                "label.version",
                &read,
                &quarantined,
                (from, to),
            )?,
        }))
    }

    /// The inputs of the stored seconds of the analysed group in `[position, to)`, in tick order. A second whose input
    /// the store cannot give gets no input (L3, BC-977): an input from the part that reads would read as a second
    /// without the rest. These are the seconds of a process block of the analysed group that does not decode, stored
    /// or moved to quarantine (item 513, [`undecodable_blocks`]: their process rows are unknown); those of a stored
    /// block of the analysed group in which the samples of a series whose values can change the labels do not decode
    /// (item 528, [`InputStream::sample_blocks`]: that series would read as missing), or that would use a sample of
    /// such a series of a slower group whose stored block does not decode (item 571, [`InputStream::slow_cause`]: a
    /// slower group's block is a UTC day, so this is about a day of seconds for one block), unless the stream reads them
    /// from the series that decode (item 571, [`InputStream::read_from_what_decodes`], Explain); and a second off the IDLE
    /// grid without stored process rows whose stored `label.state`, or `label.confidence` while its state is IDLE, does
    /// not decode (item 528: whether its rows were thinned is unknown, [`InputStream::thinned_seconds`]). The replay
    /// steps over such a second as over a gap, and the stream records it ([`NotRead`]; [`read`] passes them on to
    /// Explain). Its stored samples that decode still count for the sources Explain names missing
    /// (`Mapper::note_flagged`, item 116), and those that do not leave their sources unknown there
    /// (`Mapper::note_unread`, item 528, BC-3421). A block whose undecodable series feed no label is read without them
    /// (BC-3404), and one whose ticks row does not decode has no second to read ([`UnplacedBlock`], BC-3453); the
    /// stream records both for Explain.
    pub fn next(&mut self, view: &StoreView, to: Timestamp) -> Result<Vec<SecondInput>, String> {
        let from = self.next;
        if to <= from {
            return Ok(Vec::new());
        }
        // Values by tick of the analysed group.
        let mut fast: BTreeMap<i64, Values> = BTreeMap::new();
        // Item 528: the rows of the analysed group's series that the reads could not decode.
        let mut corrupt: Vec<(SeriesId, CorruptRow)> = Vec::new();
        // Item 571 (BC-3454): the raw rows of the slower groups moved to quarantine, over the slice and the three
        // periods before it on the first slice (the later slices met the earlier ones), and the blocks whose samples
        // no second from this slice on can use.
        let slow_moved = self.slow_quarantined(view, from, to)?;
        self.slow_unread.drop_before(from);
        for k in 0..self.reads.len() {
            let Some(&(id, group, period)) = self.reads.get(k) else {
                break;
            };
            let slow = group != ANALYSED_GROUP && period > 1_000_000;
            // Slow samples are used up to three periods after their tick.
            let start = if group == ANALYSED_GROUP || !self.first {
                from
            } else {
                Timestamp::from_micros(from.micros().saturating_sub(period.saturating_mul(3)))
            };
            let read = self
                .read_series(view, id, start, to)
                .map_err(ctx("series"))?;
            // Item 571: the ticks of the series' samples that could not be read, which the stream feeds as such.
            let unread = if slow {
                self.slow_unread_ticks(view, (id, group, period), &read, &slow_moved, (start, to))?
            } else {
                BTreeSet::new()
            };
            if group == ANALYSED_GROUP {
                corrupt.extend(read.corrupt.into_iter().map(|c| (id, c)));
            }
            for p in read.points {
                if group == ANALYSED_GROUP {
                    let second = fast.entry(p.ts.micros()).or_default();
                    // Item 309 (DEC-223): a tick without a sample of the series (an invalid sample without a flag) is
                    // left out, as the live path leaves it out (`Online::analysed_values`): the mapper holds a
                    // written-once series' last value through it.
                    if p.value.is_some() || !p.flags.is_empty() {
                        second.push((id, p.usable(), p.flags));
                    }
                } else if slow && !unread.contains(&p.ts.micros()) {
                    // A tick of a chunk moved to quarantine reads as a sample without a value: it is one not read.
                    self.slow
                        .entry((p.ts.micros(), group.0))
                        .or_default()
                        .values
                        .push((id, p.usable(), p.flags));
                }
            }
            for tick in unread {
                self.slow
                    .entry((tick, group.0))
                    .or_default()
                    .unread
                    .push(id);
            }
        }
        let procs = view.read_procs(from, to).map_err(ctx("process rows"))?;
        // The process blocks whose seconds get no input.
        let procs_unread: Vec<Unknown> = undecodable_blocks(view, &procs.corrupt, from, to)?
            .into_iter()
            .map(|b| Unknown {
                start: b.start,
                end: b.end,
                ticks: None,
                cause: Cause::Processes(b.cause),
            })
            .collect();
        // Item 528 (BC-977): the raw rows moved to quarantine read as the same rows that do not decode in place.
        let quarantined = quarantined_rows(view, from, to)?;
        let samples_unread = self.sample_blocks(view, corrupt, &quarantined, (from, to))?;
        let rows = analysed_seconds(view, &procs)?;
        let thinned = self.thinned_seconds(view, (from, to), &quarantined)?;
        let references = match &self.references {
            Some(entries) => stored_references(view, entries, (from, to), &quarantined)?,
            None => StoredReferences::default(),
        };
        for b in &references.unread {
            if !self.references_unread.iter().any(|r| r.start == b.start) {
                self.references_unread.push(b.clone());
            }
        }
        // BC-3453: the analysed group's series, whose readings a block that cannot be placed leaves unknown.
        let analysed: Vec<SeriesId> = if self.unplaced.is_empty() {
            Vec::new()
        } else {
            self.reads
                .iter()
                .filter(|(_, g, _)| *g == ANALYSED_GROUP)
                .map(|(id, _, _)| *id)
                .collect()
        };
        // Replay the mapper in tick order, the slow frames first up to each second.
        let mut inputs = Vec::with_capacity(fast.len());
        for (t, samples) in fast {
            crate::advice_cmd::checkpoint()?;
            // Also up to a second left out (513-robustness-2): the mapper keeps the last `SLOW_KEPT` of each series,
            // so the stream holds no more than one slice of slow values over a block that is not read, and the
            // mapper's state at the next second read is the same.
            while let Some(entry) = self.slow.first_entry()
                && entry.key().0 <= t
            {
                let ((st, g), tick) = entry.remove_entry();
                let period = self.periods.get(&GroupId(g)).copied().unwrap_or(1_000_000);
                let st = Timestamp::from_micros(st);
                self.mapper.slow_flagged(st, period, &tick.values);
                if !tick.unread.is_empty() {
                    self.mapper.slow_unread(st, period, &tick.unread);
                }
            }
            let at = Timestamp::from_micros(t);
            // Item 528 (BC-3421): the stored readings that do not decode leave their sources unknown, so that "no
            // usable reading in the last 300 s" rests on no reading the store holds: those of a block that cannot be
            // placed, up to its last second (noted once, at the first second after it), and those of this second.
            while let Some(u) = self.unplaced.get(self.unplaced_noted)
                && u.end.micros() <= t
            {
                let last = Timestamp::from_micros(u.end.micros().saturating_sub(1_000_000));
                self.mapper.note_unread(last, &analysed);
                self.unplaced_noted += 1;
            }
            // The blocks of this second whose samples are unknown: a block moved to quarantine keeps the span it had at
            // the move, so one can lie within a block stored around it later (a compacted day). The first that can
            // change the labels names the cause.
            let mut block: Option<&SampleBlock> = None;
            for b in samples_unread.iter().filter(|b| b.holds(t)) {
                self.mapper.note_unread(at, &b.series);
                if block.is_none_or(|k| k.cause.is_none() && b.cause.is_some()) {
                    block = Some(b);
                }
            }
            let no_rows = !rows.contains_key(&t);
            // Item 571 (BC-3454): the samples of a slower group that this second would use and that could not be read
            // (the mapper gives their series no value and leaves their sources unknown).
            let slow_cause = self.slow_cause(at);
            // Item 571: the block's cause, which leaves the second out, or which Explain reads it without.
            let samples_cause = block
                .and_then(|b| Some((b.start, b.cause.as_ref()?)))
                .or_else(|| slow_cause.as_ref().map(|(start, c)| (*start, c)));
            let without = samples_cause.filter(|_| self.read_without.is_some());
            // In order of start, and every end past `t` after those that are not (`undecodable_blocks`: one span each,
            // the last one at least to the end of the slice).
            let left_out = procs_unread
                .get(procs_unread.partition_point(|b| b.end.micros() <= t))
                .filter(|b| b.holds(t))
                .map(|b| (b.start, &b.cause))
                .or_else(|| samples_cause.filter(|_| without.is_none()))
                // Item 528: whether the rows of a second the store may have thinned were thinned.
                .or_else(|| {
                    (no_rows && off_grid(t))
                        .then(|| thinned.unknown(t))
                        .flatten()
                        .map(|b| (b.start, &b.cause))
                });
            if let Some((start, cause)) = left_out {
                // Item 116 (116-correctness-3): the second's readings that are stored and decode count for Explain's
                // missing sources, which say "no usable reading in the last 300 s" of the stored data.
                self.mapper.note_flagged(at, &samples);
                self.leave_out(start, cause, at);
                continue;
            }
            if let (Some((start, cause)), Some(runs)) = (without, self.read_without.as_mut()) {
                // Item 571: the undecodable series get no value here, not even one held from the seconds before.
                for b in samples_unread
                    .iter()
                    .filter(|b| b.cause.is_some() && b.holds(t))
                {
                    self.mapper.drop_held(&b.series);
                }
                add_to_runs(runs, start, cause, at);
            }
            let mut input = self.mapper.map_flagged(at, &samples).with(rows.get(&t));
            input.processes_thinned = no_rows && thinned.ticks.contains(&t);
            input.cpu.stored_reference_mhz = references.at(t);
            inputs.push(input);
        }
        self.next = to;
        self.first = false;
        Ok(inputs)
    }

    /// Item 528 (BC-977): the stored blocks of the analysed group in which the reads of a slice could not decode the
    /// samples of series the mapper reads (`corrupt`: each series and the rows its read could not decode, in catalogue
    /// order).
    ///
    /// - A chunk row makes its series' samples unknown over its block ([`SampleBlock`], one per block start, in time
    ///   order). The first series whose values can change the labels (`Layout::feeds_labels`) names the cause that
    ///   leaves the block's seconds out, the others are counted. A block whose series feed no label is read without
    ///   them (BC-3404: leaving its seconds out lost the labels the other series decide), each such series recorded
    ///   once per block for Explain ([`InputStream::series_unread`]).
    /// - A ticks row, which every series of its block reports, places none of its samples: the block is recorded once
    ///   ([`UnplacedBlock`], BC-3453).
    ///
    /// Item 528 (BC-977, BC-3490): the raw rows of the analysed group moved to quarantine (`quarantined`, of the slice)
    /// count as the same rows that do not decode in place, a chunk of a series the mapper reads for its series and a
    /// ticks row for its block, each over the block it had at the move (the stored end, never the block a later
    /// compaction made around it).
    ///
    /// The catalogue is read only when a row does not decode or was moved. At most [`MAX_SAMPLE_BLOCKS`] blocks: with
    /// more, the slice `[from, to)` is one block, whose samples of all their series are unknown.
    fn sample_blocks(
        &mut self,
        view: &StoreView,
        corrupt: Vec<(SeriesId, CorruptRow)>,
        quarantined: &MovedRows,
        (from, to): (Timestamp, Timestamp),
    ) -> Result<Vec<SampleBlock>, String> {
        let mut out = Vec::new();
        if corrupt.is_empty() && quarantined.is_empty() {
            return Ok(out);
        }
        let order: HashMap<SeriesId, usize> = self
            .reads
            .iter()
            .enumerate()
            .filter(|(_, (_, g, _))| *g == ANALYSED_GROUP)
            .map(|(i, (id, _, _))| (*id, i))
            .collect();
        let reads = |id: SeriesId| order.get(&id).copied();
        let moved: Vec<&QuarantinedRaw> = quarantined
            .iter()
            .filter(|q| q.group == ANALYSED_GROUP && q.series.is_none_or(|s| reads(s).is_some()))
            .collect();
        if corrupt.is_empty() && moved.is_empty() {
            return Ok(out);
        }
        let entries = view.series().map_err(ctx("catalogue"))?;
        let metric = |id: SeriesId| {
            entries
                .iter()
                .find(|e| e.id == id)
                .map_or_else(|| format!("series {}", id.0), |e| e.metric.clone())
        };
        // The chunks by block (start and end, µs), each block's with their reasons.
        let mut chunks: BTreeMap<(i64, i64), Vec<(SeriesId, String)>> = BTreeMap::new();
        // The ticks rows: start, end and reason.
        let mut ticks: Vec<(Timestamp, Timestamp, String)> = Vec::new();
        // The end of each block start of `corrupt` (its rows share it).
        let mut ends: HashMap<i64, Timestamp> = HashMap::new();
        for (id, c) in corrupt {
            let end = match ends.get(&c.ts.micros()) {
                Some(end) => *end,
                None => {
                    let end = view
                        .block_end(ANALYSED_GROUP, c.ts)
                        .map_err(ctx("block end"))?;
                    ends.insert(c.ts.micros(), end);
                    end
                }
            };
            if c.origin != Origin::RawTicks {
                chunks
                    .entry((c.ts.micros(), end.micros()))
                    .or_default()
                    .push((id, c.reason));
            } else {
                ticks.push((c.ts, end, c.reason));
            }
        }
        for q in moved {
            let (start, end) = (q.block.ts, q.block.end);
            match q.series {
                Some(id) => chunks
                    .entry((start.micros(), end.micros()))
                    .or_default()
                    .push((id, q.block.reason.clone())),
                None => ticks.push((start, end, q.block.reason.clone())),
            }
        }
        let mut placed: HashSet<Timestamp> = self.unplaced.iter().map(|u| u.start).collect();
        for (start, end, reason) in ticks {
            if placed.insert(start) {
                self.unplaced.push(UnplacedBlock { start, end, reason });
            }
        }
        if chunks.len() > MAX_SAMPLE_BLOCKS {
            let rows = std::mem::take(&mut chunks)
                .into_values()
                .flatten()
                .collect();
            chunks.insert((from.micros(), to.micros()), rows);
        }
        // The blocks not noted yet end after every block noted (their seconds come after the last one replayed), so
        // they are put in the order of their ends, in which the replay notes them.
        if let Some(fresh) = self.unplaced.get_mut(self.unplaced_noted..) {
            fresh.sort_by_key(|u| (u.end, u.start));
        }
        for ((start, end), mut rows) in chunks {
            let (start, end) = (Timestamp::from_micros(start), Timestamp::from_micros(end));
            // Catalogue order, one row per series.
            rows.sort_by_key(|(id, _)| reads(*id));
            rows.dedup_by_key(|(id, _)| *id);
            let cause = rows
                .iter()
                .find(|(id, _)| self.layout.feeds_labels(*id))
                .map(|(id, reason)| Cause::Samples {
                    metric: metric(*id),
                    reason: reason.clone(),
                    more: rows.len().saturating_sub(1),
                });
            if cause.is_none() {
                for (id, reason) in &rows {
                    let metric = metric(*id);
                    if !self
                        .series_unread
                        .iter()
                        .any(|b| b.start == start && b.metric == metric)
                    {
                        self.series_unread.push(CorruptBlock {
                            start,
                            end,
                            metric,
                            reason: reason.clone(),
                            ticks: None,
                        });
                    }
                }
            }
            out.push(SampleBlock {
                start,
                end,
                series: rows.iter().map(|(id, _)| *id).collect(),
                cause,
            });
        }
        Ok(out)
    }

    /// Item 571 (BC-3454): the raw rows of the slower groups the stream reads that were moved to quarantine since
    /// schema v3, whose block meets the slice `[from, to)` or, on the first slice, the three periods before it whose
    /// samples its seconds use ([`quarantined_rows`]'s bound). Empty without such a group.
    fn slow_quarantined(
        &self,
        view: &StoreView,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<MovedRows, String> {
        let mut groups: Vec<GroupId> = Vec::new();
        let mut longest = 0i64;
        for (_, g, p) in &self.reads {
            if *g != ANALYSED_GROUP && *p > 1_000_000 {
                if !groups.contains(g) {
                    groups.push(*g);
                }
                longest = longest.max(*p);
            }
        }
        if groups.is_empty() {
            return Ok(MovedRows::default());
        }
        let lower = if self.first {
            Timestamp::from_micros(from.micros().saturating_sub(longest.saturating_mul(3)))
        } else {
            from
        };
        quarantined_rows_of(view, &groups, lower, to)
    }

    /// Item 571 (BC-3454): the ticks (µs) within `[from, to)` (the range of `read`) of the samples of the series `id`
    /// of the slower group `group` (period `period`) that are stored but could not be read, each block recorded once
    /// ([`InputStream::slow_unread`]):
    ///
    /// - the rows of `read.corrupt`: a chunk that does not decode over the ticks of its block, from the group's ticks
    ///   row; a ticks row that does not decode (or a chunk whose ticks row cannot be read) over the group's tick grid,
    ///   as any time of the block may hold a sample;
    /// - the rows of `moved` (the slower groups' rows moved to quarantine): the series' chunk over the ticks at which
    ///   the reader gives samples without a value, or over the grid when the group's ticks row of the block was moved
    ///   too; the group's ticks row over the grid. Each over the block it had at the move (BC-3490).
    fn slow_unread_ticks(
        &mut self,
        view: &StoreView,
        (id, group, period): (SeriesId, GroupId, i64),
        read: &RawRead,
        moved: &MovedRows,
        (from, to): (Timestamp, Timestamp),
    ) -> Result<BTreeSet<i64>, String> {
        let mut out = BTreeSet::new();
        // The parts of the range whose ticks are unknown, and the blocks taken.
        let mut unknown: Vec<(i64, i64)> = Vec::new();
        let mut taken: HashSet<(Timestamp, Timestamp)> = HashSet::new();
        let owner = (group, id, period);
        let mut take = |blocks: &mut SlowBlocks,
                        (start, end): (Timestamp, Timestamp),
                        chunk: bool,
                        reason: &str,
                        ticks: Option<HashSet<i64>>| {
            let lo = start.micros().max(from.micros());
            let hi = end.micros().min(to.micros());
            match ticks {
                Some(ticks) => out.extend(ticks.into_iter().filter(|t| lo <= *t && *t < hi)),
                None => unknown.push((lo, hi)),
            }
            let reason = reason.into();
            blocks.add(owner, chunk, SlowUnread { start, end, reason });
        };
        for c in &read.corrupt {
            crate::advice_cmd::checkpoint()?;
            let end = view.block_end(group, c.ts).map_err(ctx("block end"))?;
            if !taken.insert((c.ts, end)) {
                continue;
            }
            let chunk = c.origin == Origin::RawChunk;
            let ticks = if chunk {
                block_ticks(view, group, c.ts, (from, to))?
            } else {
                None
            };
            take(&mut self.slow_unread, (c.ts, end), chunk, &c.reason, ticks);
        }
        for q in moved.of_series(group, id) {
            crate::advice_cmd::checkpoint()?;
            let (start, end) = (q.block.ts, q.block.end);
            if !taken.insert((start, end)) {
                continue;
            }
            let chunk = q.series.is_some();
            let ticks = (chunk && !moved.ticks_moved(group, start, end))
                .then(|| moved_chunk_ticks(read, start, end));
            take(
                &mut self.slow_unread,
                (start, end),
                chunk,
                &q.block.reason,
                ticks,
            );
        }
        // Each part once: 64 blocks over one slice would give its ticks 64 times.
        for (lo, hi) in union(unknown) {
            out.extend(grid_ticks(period, lo, hi));
        }
        Ok(out)
    }

    /// Item 571 (BC-3454): why the second `at` is read without samples of a slower group that it would use and that
    /// could not be read (`Mapper::unread_due`): the first such series that can change the labels
    /// (`Layout::feeds_labels`) names the cause, with its block, and the others are counted; `None` when none of them
    /// can. A series no label depends on is read without, as in the analysed group (BC-3404), and Explain names it
    /// ([`InputStream::series_unread`], the seconds it holds, at most those Explain reads).
    fn slow_cause(&mut self, at: Timestamp) -> Option<(Timestamp, Cause)> {
        let due = self.mapper.unread_due(at);
        if due.is_empty() {
            return None;
        }
        let mut cause: Option<(Timestamp, Cause)> = None;
        for (id, tick) in &due {
            let series = self.slow_series.get(id);
            // The mapper says that the sample was not read. Without a block that holds it (security review
            // recompute-4), the second is one of an unknown sample all the same, never one without the series.
            let u = series
                .and_then(|(group, _)| self.slow_unread.holding((*group, *id), *tick))
                .unwrap_or_else(|| SlowUnread {
                    start: *tick,
                    end: Timestamp::from_micros(tick.micros().saturating_add(1)),
                    reason: "its stored sample was not read".into(),
                });
            let metric = series.map_or_else(|| format!("series {}", id.0), |(_, m)| m.clone());
            if self.layout.feeds_labels(*id) {
                if cause.is_none() {
                    cause = Some((
                        u.start,
                        Cause::Samples {
                            metric,
                            reason: u.reason.to_string(),
                            more: due.len().saturating_sub(1),
                        },
                    ));
                }
                continue;
            }
            if self.read_without.is_none() {
                continue;
            }
            match self
                .series_unread
                .iter_mut()
                .find(|b| b.start == u.start && b.metric == metric)
            {
                Some(b) => {
                    if let Some(ticks) = &mut b.ticks {
                        ticks.insert(at.micros());
                    }
                }
                None => self.series_unread.push(CorruptBlock {
                    start: u.start,
                    end: u.end,
                    metric,
                    reason: u.reason.to_string(),
                    ticks: Some(HashSet::from([at.micros()])),
                }),
            }
        }
        cause
    }

    /// Records the second `t` of the block that starts at `block`, whose input is unknown for `cause`, as left out.
    /// Seconds come in time order, so a second of the same block and cause as the last entry extends it.
    fn leave_out(&mut self, block: Timestamp, cause: &Cause, t: Timestamp) {
        if let Some(ticks) = &mut self.left_out {
            ticks.insert(t.micros());
        }
        match self.left_out_runs.last_mut() {
            Some(run) if run.1.saturating_add(1_000_000) == t.micros() => run.1 = t.micros(),
            _ => self.left_out_runs.push((t.micros(), t.micros())),
        }
        add_to_runs(&mut self.not_read, block, cause, t);
    }

    /// Whether the second `t` is one the slices read so far left out ([`InputStream::next`]).
    pub(crate) fn left_out_at(&self, t: Timestamp) -> bool {
        let runs = &self.left_out_runs;
        let after = runs.partition_point(|(first, _)| *first <= t.micros());
        after
            .checked_sub(1)
            .and_then(|i| runs.get(i))
            .is_some_and(|(_, last)| t.micros() <= *last)
    }

    /// The seconds the slices read so far left out, one entry per run of them with one block and one cause.
    pub(crate) fn not_read(&self) -> &[NotRead] {
        &self.not_read
    }

    /// The ticks (µs) of `[from, to)` off the IDLE process grid whose stored label is IDLE with a confidence above 0:
    /// the online gate judged them IDLE and the store thinned their process rows (`SecondInput::processes_thinned`,
    /// RND-SR-01). A stall second has no stored label, and one an older build stored as IDLE at confidence 0 (before
    /// LV-03) is no such second. Item 528 (BC-977): with the blocks of the two label series that do not decode, where
    /// it is unknown whether a second was thinned ([`Thinned::unknown`]), never taken as a second whose rows were not.
    fn thinned_seconds(
        &mut self,
        view: &StoreView,
        (from, to): (Timestamp, Timestamp),
        quarantined: &MovedRows,
    ) -> Result<Thinned, String> {
        let (Some(state), Some(confidence)) = self.idle_labels else {
            return Ok(Thinned::default());
        };
        let idle = f64::from(perfy_analyze::label::State::Idle.code());
        let states = self
            .read_series(view, state, from, to)
            .map_err(ctx("stored label states"))?;
        let mut out = Thinned {
            state: thinning(corrupt_blocks(
                view,
                (LABEL_GROUP.id, state),
                "label.state",
                &states,
                quarantined,
                (from, to),
            )?),
            idle: states
                .points
                .into_iter()
                .filter(|p| p.usable() == Some(idle) && off_grid(p.ts.micros()))
                .map(|p| p.ts.micros())
                .collect(),
            ..Thinned::default()
        };
        if out.idle.is_empty() {
            return Ok(out);
        }
        let confidences = self
            .read_series(view, confidence, from, to)
            .map_err(ctx("stored label confidences"))?;
        out.confidence = thinning(corrupt_blocks(
            view,
            (LABEL_GROUP.id, confidence),
            "label.confidence",
            &confidences,
            quarantined,
            (from, to),
        )?);
        out.ticks = confidences
            .points
            .into_iter()
            .filter(|p| p.usable().is_some_and(|c| c > 0.0) && out.idle.contains(&p.ts.micros()))
            .map(|p| p.ts.micros())
            .collect();
        Ok(out)
    }
}

/// Reads the stored input of `[from, to)`.
pub fn read(view: &StoreView, from: Timestamp, to: Timestamp) -> Result<Stored, String> {
    let (mut stream, facts) = InputStream::open(view, from, to, to, References::Read)?;
    stream.keep_left_out();
    stream.read_from_what_decodes();
    let inputs = stream.next(view, to)?;
    let labelled = stream.labelled(view, from, to)?;
    Ok(Stored {
        layout: stream.layout,
        facts: facts.facts,
        snapshots: facts.snapshots,
        inputs,
        cfg: ClassifierConfig::default(),
        labelled,
        not_read: stream.not_read,
        left_out: stream.left_out.unwrap_or_default(),
        facts_left_out: facts.left_out,
        references_unread: stream.references_unread,
        series_unread: stream.series_unread,
        unplaced: stream.unplaced,
        read_without: stream.read_without.unwrap_or_default(),
        facts_moved: false,
    })
}

impl Stored {
    /// The same data classified with `cfg` (the configuration the collector runs with).
    pub fn with_config(mut self, cfg: ClassifierConfig) -> Stored {
        self.cfg = cfg;
        self
    }

    /// The run of seconds whose input is unknown that left the stored second `at` out of `inputs` (L3, BC-977, items
    /// 513 and 528); `None` for a second that was read, and for one that is not stored, also between two left-out
    /// seconds (513-correctness-2: a gap there is no data, not data that was not read).
    pub fn not_read_at(&self, at: Timestamp) -> Option<&NotRead> {
        if !self.left_out.contains(&at.micros()) {
            return None;
        }
        self.not_read.iter().find(|n| n.first <= at && at <= n.last)
    }

    /// The block of the analysed group whose ticks row does not decode and whose span holds `at` (item 528, BC-3453):
    /// whether the store holds the second is unknown, so it is not read, never without stored data.
    pub fn unplaced_at(&self, at: Timestamp) -> Option<&UnplacedBlock> {
        self.unplaced.iter().find(|u| u.holds(at))
    }

    /// The run of seconds read without the undecodable samples of their block ([`Stored::read_without`], item 571)
    /// that holds the second `at` read; `None` for a second read whole. Every second of the inputs between the first
    /// and the last of a run lies in its block, which holds the samples that do not decode, so a second read there was
    /// read without them.
    pub fn read_without_at(&self, at: Timestamp) -> Option<&NotRead> {
        if !self.inputs.iter().any(|i| i.t == at) {
            return None;
        }
        self.read_without
            .iter()
            .find(|n| n.first <= at && at <= n.last)
    }

    /// The label engine over a copy of the facts, so that the data can be replayed again (tests).
    #[cfg(test)]
    fn engine(&self) -> LabelEngine {
        let mut engine =
            LabelEngine::new(self.layout.clone(), self.facts.clone(), self.cfg.clone());
        for (at, f) in &self.snapshots {
            engine.snapshot(*at, f.clone());
        }
        engine
    }

    /// The label engine over the facts themselves (item 562, BC-3476): `facts` and `snapshots` move into it and stay
    /// empty here, so that a recompute holds one copy (up to about 54 MB at the caps of `MachineFacts::from_items`,
    /// 108 MB with a clone). The layout is cloned: the caller reads it afterwards.
    fn engine_taking_facts(&mut self) -> LabelEngine {
        self.facts_moved = true;
        let mut engine = LabelEngine::new(
            self.layout.clone(),
            std::mem::take(&mut self.facts),
            self.cfg.clone(),
        );
        for (at, f) in std::mem::take(&mut self.snapshots) {
            engine.snapshot(at, f);
        }
        engine
    }

    /// The labels of every second, with the engine's resource binding at each (the offline = online test).
    #[cfg(test)]
    pub fn labels(
        &self,
    ) -> Vec<(
        TickLabel,
        Vec<(perfy_analyze::score::ResourceId, EntityKey)>,
    )> {
        let mut engine = self.engine();
        let mut out = Vec::new();
        let mut settled = Vec::new();
        let mut take = |settled: &mut Vec<perfy_analyze::pipeline::Settled>,
                        engine: &LabelEngine| {
            for s in settled.drain(..) {
                out.push((s.label, engine.labels_bound().to_vec()));
            }
        };
        for i in &self.inputs {
            engine.push(i.clone(), &mut settled);
            take(&mut settled, &engine);
        }
        engine.finish(&mut settled);
        take(&mut settled, &engine);
        out
    }

    /// The Explain trace of the second `at`: the seconds before it warm the classifier up, and the two after it
    /// (when the input has them) complete its S̃, as online. The stored seconds are stepped by the relabel's rule
    /// (`label_feed`, analytics.md §11.3): a second the online queue dropped is a gap, a crash's tail is
    /// look-ahead; `at` itself is stepped whether or not it has a stored label, and so is a second whose stored label
    /// version does not decode (item 528, [`Labelled::steps`]).
    ///
    /// It moves the machine facts into the engine (item 562): it explains once, and the facts of a `Stored` that was
    /// explained are empty, so a second call returns `None` instead of explaining from no facts. The seconds' lookups
    /// ([`Stored::not_read_at`], [`Stored::unplaced_at`], [`Stored::read_without_at`]) and the other fields stay.
    ///
    /// Item 564 (BC-3457): it bounds [`Stored::facts_left_out`] by the last second it stepped, whose push settled the
    /// trace ([`FactsLeftOut::stepped_until`]). The range read reaches `LOOKAHEAD` + 1 + `RUN_END_SECONDS` + 1 seconds
    /// past `at` (80 s), while the trace is settled 2 s after `at` when the seconds after it are consecutive; a
    /// snapshot taken at or after the last second stepped changed nothing in the trace.
    pub fn explain(&mut self, at: Timestamp) -> Option<Explanation> {
        if self.facts_moved || !self.inputs.iter().any(|i| i.t == at) {
            return None;
        }
        let engine = self.engine_taking_facts();
        let (explanation, last) = self.explain_with(engine, at)?;
        self.facts_left_out = std::mem::take(&mut self.facts_left_out).stepped_until(Some(last));
        Some(explanation)
    }

    /// [`Stored::explain`] over a copy of the facts, which any number of seconds can use (tests).
    #[cfg(test)]
    pub fn explain_kept(&self, at: Timestamp) -> Option<Explanation> {
        if !self.inputs.iter().any(|i| i.t == at) {
            return None;
        }
        self.explain_with(self.engine(), at).map(|(e, _)| e)
    }

    /// The trace of `at` with the last second stepped: the one whose push settled it, or at the end of the stored
    /// seconds the last one before the engine's flush settled it.
    fn explain_with(
        &self,
        mut engine: LabelEngine,
        at: Timestamp,
    ) -> Option<(Explanation, Timestamp)> {
        let mut feed = crate::label_feed::LabelFeed::new();
        let mut fed = Vec::new();
        let mut warm = Vec::new();
        let mut out = Vec::new();
        let mut last = None;
        for i in &self.inputs {
            let labelled = i.t == at
                || !perfy_analyze::pipeline::judged(i)
                || self.labelled.as_ref().is_none_or(|s| s.steps(i.t));
            feed.take(i.clone(), labelled, &mut fed);
            if let Some(e) = explain_fed(&mut engine, &mut fed, at, &mut warm, &mut out, &mut last)
            {
                return Some(e);
            }
        }
        feed.end(&mut fed);
        if let Some(e) = explain_fed(&mut engine, &mut fed, at, &mut warm, &mut out, &mut last) {
            return Some(e);
        }
        engine.flush_explained(&mut out);
        let found = out.into_iter().find(|e| e.label.t == at)?;
        Some((found, last?))
    }
}

/// Steps the seconds `fed` (a second is settled by its own push or a later one, so the pushes before `at` need no
/// trace), `last` set to the last second stepped; returns the trace of `at` once it is settled, with the second whose
/// push settled it.
fn explain_fed(
    engine: &mut LabelEngine,
    fed: &mut Vec<crate::label_feed::Fed>,
    at: Timestamp,
    warm: &mut Vec<perfy_analyze::pipeline::Settled>,
    out: &mut Vec<Explanation>,
    last: &mut Option<Timestamp>,
) -> Option<(Explanation, Timestamp)> {
    for f in fed.drain(..) {
        let t = f.input.t;
        *last = Some(t);
        if t < at {
            engine.push(f.input, warm);
            warm.clear();
            continue;
        }
        engine.push_explained(f.input, out);
        if let Some(found) = out.iter().position(|e| e.label.t == at) {
            return Some((out.swap_remove(found), t));
        }
        out.clear();
    }
    None
}

#[cfg(test)]
#[path = "recompute_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "recompute_facts_tests.rs"]
mod facts_tests;
