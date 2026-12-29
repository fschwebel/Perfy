//! The relabel after a classifier change (RELABEL, DEC-153; docs/design/analytics.md §11.3): the stored seconds of
//! an older classifier version are labelled again from the stored measurements, in the background.
//!
//! [`plan_block`] computes the rewrite of one sealed block of the `labels` group: the replay of the offline
//! recompute's label engine ([`InputStream`]) from [`WARM_UP`] before the block, over the block and on (the tail,
//! sealed data only, at most [`MAX_TAIL`]) until the episodes and the session that began in the block have ended.
//! A change of the stored `label.version` is a restart by another build: the engine and the session end there, as
//! the online classifier's did at its stop; so do they at a stop of the same build that the stored sessions show at a
//! gap of the stepped seconds or at a gap right after a crash's tail, and the episodes alone at a restart of the
//! analytics engine that the stored episodes show there ([`Restarts`]). A second without a stored label was not
//! classified online (its queue was
//! full), so it is not stepped; one whose stored version does not decode is (item 528). The relabelled seconds take
//! the labels of this build; a second of an older version without inputs (no stored tick, or a stored second whose
//! input the store cannot give: a process block of the analysed group that does not decode, stored or moved to
//! quarantine, item 513, or a stored block of the analysed group in which a series whose values can change the labels
//! does not decode, item 528: [`crate::recompute::NotRead`]) keeps its label, and its block is recorded as kept.

use crate::analytics::{ANALYSED_GROUP, episode_row, session_row};
use crate::label_feed::{Fed, LabelFeed};
use crate::recompute::{Cause, FactsLeftOut, InputStream, References};
use crate::relabel_staying::StayingRows;
use perfy_analyze::ClassifierConfig;
use perfy_analyze::engine::LabelEngine;
use perfy_analyze::pipeline::{Episode, Settled, TickLabel};
use perfy_analyze::record;
use perfy_analyze::session::{Session, SessionTracker};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SourceName};
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use perfy_store::chunk::ChunkSample;
use perfy_store::kept_blocks::DecodedBlocks;
use perfy_store::labels::EpisodeRow;
use perfy_store::open_column::PackedColumn;
use perfy_store::relabel::{self as store, LabelSeries, Patch, Rewrite};
use perfy_store::view::StoreView;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const SECOND_US: i64 = 1_000_000;
/// The replay starts this long before the block (analytics.md §11.3).
pub const WARM_UP: i64 = 3600 * SECOND_US;
/// The replay goes on at most this long after the block, for the block's episodes and session.
pub const MAX_TAIL: i64 = 24 * 3600 * SECOND_US;
/// Inputs are read in slices of this length, one read view each.
pub const SLICE: i64 = 1800 * SECOND_US;
/// The bytes of decoded blocks a plan keeps from one slice to the next (item 260, P-F20 of the 0.2.4 audit;
/// `perfy_store::kept_blocks`): the blocks of every series' last read. Measured for 200 series of a 1 Hz group
/// (`slow_bench_relabel_reads_of_a_day`): 4.5 MiB over 4 h blocks, 25.3 MiB over a compacted day. A block past the
/// budget is decoded at each read, as before, so the budget bounds the memory and not the result. The blocks are freed
/// when an Advice evaluation takes the read turn during the replay ([`Host::pace_keeping`]) and at its end (item 563).
pub const KEPT_BLOCKS: usize = 32 << 20;
/// The bytes of old label chunks one read view gathers before the plan drops it and patches them (item 574, BC-3496):
/// a view reads the chunks of the next label series, the slots of the batch counted, until they reach this many bytes.
/// The label chunks of a 4 h block of the F10d test store take 1.5 to 1.8 KB (29 and 28 chunks), so a view reads
/// them all, as before the item; chunks grown towards their size cap in a damaged or tampered store are read in
/// several views, with the same plan.
pub const OLD_CHUNKS_READ: usize = 4 << 20;
/// The most bytes of old label chunks a plan holds at once (item 574, BC-3496): a batch below [`OLD_CHUNKS_READ`]
/// before its last chunk, that chunk, and the `label.version` chunk the rewrite keeps (N3R-F04; read with the block
/// since item 604, and compared in each view with the one the view reads before its batch), each at most
/// `chunk::MAX_BLOB` (10 706 972 bytes): 25 608 248 bytes, with fewer than 131 072 label series (32 bytes of slot each,
/// counted in the batch). Read in one view, as before the item, a block's chunks held up to the cap of each label
/// series at once: about 278 MB for 26 series.
pub const OLD_CHUNKS_HELD: usize = OLD_CHUNKS_READ + 2 * perfy_store::chunk::MAX_BLOB;
// The figures stated above.
const _: () = assert!(
    OLD_CHUNKS_HELD == 25_608_248
        && OLD_CHUNKS_READ / std::mem::size_of::<(SeriesId, Option<Vec<u8>>)>() == 131_072
);
// What a plan holds from its first view to the rewrite, through the replay and while an Advice evaluation reads
// during it (N3R-F20, TM-93; item 604): the block's ticks row, its decoded ticks and the per-tick versions, states,
// older and relabelled flags (19 bytes a tick), and the `label.version` chunk read with the block. About 0.28 MB for
// a 4 h block of 14 400 ticks; at the caps of a damaged or tampered store (2^20 ticks, the ticks row and the chunk
// at their size caps) 39 108 660 bytes.
const _: () = assert!(
    perfy_store::validity::MAX_CHUNK_SAMPLES
        * (std::mem::size_of::<Timestamp>() + std::mem::size_of::<Option<u32>>() + 3)
        + perfy_store::ticks::MAX_BLOB
        + perfy_store::chunk::MAX_BLOB
        == 39_108_660
);
/// The most label columns a plan holds through its replay (item 613, BC-3739; `Replay::columns`): one per label
/// series the replay writes, created at its first value, whatever the catalogue holds. `record::values` writes the 7
/// system series, a score and a role for each resource the engine can bind (`score::resources`: 5 single ones and 16
/// each of GPU, VRAM, disk and network, `score::MAX_INSTANCES`; each on one entity of the replay's fixed layout) and
/// the reference clock: 146 series. Before the item a plan held a column for every label series of the catalogue,
/// which nothing caps (`perfy_store::relabel::label_series`): a crafted store of 100 000 label series made the plan of
/// a 4 h block hold at least 1.44 GB.
pub(crate) const LABEL_COLUMNS: usize = 7 + 2 * (5 + 4 * perfy_analyze::score::MAX_INSTANCES) + 1;
/// The most bytes of one packed sample of a label column (`perfy_store::open_column`): an unset sample or a value
/// that repeats takes 1 byte; a value clamped at one end of the quantum range after one clamped at the other (a
/// series whose stored scale is tampered with) takes the header, the escaped 10-byte delta and the flag byte
/// (12 288 bytes of samples for 1 024 such samples, measured on 2026-12-28).
pub(crate) const COLUMN_SAMPLE_MAX: usize = 12;
/// The most heap bytes one label column of `samples` samples holds (`PackedColumn::heap_bytes`, item 613's review):
/// each full interval of `MARK_EVERY` samples frozen at its exact size with its two reference counts; the open
/// interval, whose buffer starts at the previous interval's length and doubles, so below twice an interval's largest
/// size (16 384 bytes when 12 288 follow an interval of 8 192, 24 554 when they follow one of 12 277); and the slots
/// of the frozen intervals and their delta bases, vectors that double from 4 slots.
pub(crate) const fn column_bytes_max(samples: usize) -> usize {
    use perfy_store::open_column::MARK_EVERY;
    let intervals = samples.div_ceil(MARK_EVERY);
    let frozen = intervals.saturating_sub(1);
    let interval = MARK_EVERY * COLUMN_SAMPLE_MAX;
    frozen * (interval + 2 * std::mem::size_of::<usize>())
        + 2 * interval
        + (2 * frozen + 4) * std::mem::size_of::<std::sync::Arc<[u8]>>()
        + (2 * intervals + 4) * std::mem::size_of::<i64>()
}
/// The most bytes the label columns of a plan hold for `samples` relabelled seconds: [`LABEL_COLUMNS`] columns at
/// [`column_bytes_max`] each, and 4 slots of the columns' map per column for its B-tree nodes (every node but the
/// root at least 5 of its 11 slots full, and the edges of the inner nodes).
pub(crate) const fn label_columns_bytes_max(samples: usize) -> usize {
    LABEL_COLUMNS
        * (column_bytes_max(samples) + 4 * std::mem::size_of::<(SeriesId, PackedColumn)>())
}
/// The most ticks a label block of an honest store holds (item 613, BC-3856): the label group's ticks lie on its
/// 1 s grid, strictly increasing (`perfy_collect::schedule`), and a block within one UTC day
/// (`perfy_store::relabel::block_end`; a compacted day at most). A plan refuses a block with more, from a damaged or
/// tampered store, as one that cannot be relabelled ([`PlanError::Block`]: its labels are kept), before its replay
/// holds anything for its relabelled seconds. Before, a block could hold the tick cap of a stored blob,
/// 2^20 ticks (`perfy_store::validity::MAX_CHUNK_SAMPLES`), and the plan's label columns up to 1 848 567 904 bytes.
pub(crate) const LABEL_BLOCK_TICKS: usize = 86_400;
const _: () = assert!(LABEL_PERIOD_US == SECOND_US);
// What the label columns hold beside the 39 108 660 bytes above, from the first relabelled second to the rewrite,
// through the replay and while an Advice evaluation reads during it (item 613, BC-3739): at most `LABEL_COLUMNS`
// columns of one sample per relabelled second each, at `label_columns_bytes_max`. Measured on the F10d test store
// (heap bytes, test profile, `relabel::tests::the_label_columns_of_a_plan_are_those_of_the_series_it_writes`): 30
// columns and 65 426 bytes for the 1 397 relabelled seconds of its 04:00 block, about 1.6 bytes a sample, so about
// 0.67 MB for a 4 h block of 14 400 relabelled seconds at that rate. At most 28 945 376 bytes for such a block
// (26 999 488 measured for 146 columns with every sample at its largest size,
// `relabel::tests::a_label_column_holds_at_most_its_stated_bytes_at_every_length`, which checks a column against
// `column_bytes_max` at every length up to the tick cap of a stored blob), and 155 182 816 bytes for a day block of
// [`LABEL_BLOCK_TICKS`] relabelled seconds, the most a plan replays (item 613, BC-3856). That day figure is above
// DEC-81's 100 MB: it needs most samples at 8 bytes or more, such as values clamped at alternate ends of the quantum
// range, so label series whose stored scale is tampered with. At one byte a sample (unset or repeating values) 146
// columns of a day hold 12 614 400 bytes of samples, about 20 MB at the 1.6 bytes measured, and about 26 MB with every
// sample at its widest at this build's resolutions (2 bytes for a score, a role or the confidence, 3 for the
// reference clock, 7 for the tag bitset). Item 613 stated 25 228 800 and
// 1 837 105 152 bytes, the samples alone: the open interval's spare capacity, the frozen intervals' reference counts
// and the vectors' slots were left out (item 613's review, BC-3736).
const _: () = assert!(
    LABEL_COLUMNS == 146
        && label_columns_bytes_max(14_400) == 28_945_376
        && label_columns_bytes_max(LABEL_BLOCK_TICKS) == 155_182_816
);
/// The most bytes of new label chunks a plan's rewrite holds, each chunk's slot in the rewrite counted (item 613,
/// BC-3739): the plan patches the chunk of every label series of the catalogue, which nothing caps, and holds each
/// changed one until the writer applies the rewrite. A plan whose new chunks exceed this is refused as a block that
/// cannot be relabelled ([`PlanError::Block`]: its labels are kept). An honest day block's new chunks stay below
/// about 14 MB, estimated from the chunk codec (`perfy_store::for64`) at this build's resolutions for the 146 label
/// series at their widest (a score or the confidence 11 bits a sample at 0.001, a role 3 bits, the tag bitset 45
/// bits, the reference clock 15 bits, and a validity bitmap each); the first block planned in the aged F10d test
/// store takes 2 871 bytes; with every other second of it kept at this build's version, 3 100, and 53 380 with 100
/// label series added whose new chunks alternate between unset and kept samples, 37 800 bytes of them chunks
/// (`relabel::tests::a_plan_whose_new_label_chunks_exceed_their_bound_keeps_its_labels`). Before, a crafted store of
/// 10 000 label series, each with a chunk whose samples change at the relabelled seconds, made a plan hold about
/// 110 MB of new chunks (the security review of 2026-12-28). What a plan holds per label series of the catalogue
/// beside them stays uncapped: its catalogue entry, its id and its batch slot, about 250 to 300 bytes each (estimated
/// by that review), as the catalogue itself, which every reader of the store loads whole.
pub const REWRITE_CHUNKS_HELD: usize = 32 << 20;
/// Seconds stepped between two pacing checks.
const STEPS_PER_CHECK: usize = 64;
/// The period of the label group: a run of relabelled seconds ends where the next stored label comes later
/// (N3R-F17).
const LABEL_PERIOD_US: i64 = perfy_collect::groups::LABEL_GROUP.period_us;
/// A silence after the last stored second longer than this ends every open session and episode (the session merge
/// gap and the episode merge gap, analytics.md §8 d, §11.2); the same span ends an unlabelled run (`label_feed`).
const SILENCE: i64 = crate::label_feed::RUN_END_SECONDS * SECOND_US;

const UNSET: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

fn ctx<E: std::fmt::Display>(what: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// What the planner needs from its caller.
pub trait Host {
    /// Called between steps of work; false stops the planner (the host stops).
    fn pace(&mut self) -> bool;
    /// [`Host::pace`] during the replay, with the decoded blocks the plan keeps from one slice to the next (`kept`;
    /// `None` when it keeps none). The host may free them, setting `None` (item 563: the worker's read turn frees them
    /// when an Advice evaluation takes it); the plan decodes them again at its next read, with the same result. By
    /// default, [`Host::pace`] with the blocks kept.
    fn pace_keeping(&mut self, _kept: &mut Option<DecodedBlocks>) -> bool {
        self.pace()
    }
    /// The replay's end (item 563), before the plan patches the block's chunks: the plan hands over the decoded
    /// blocks it kept (`None` when it kept none), which the host drops, and says how many snapshots' facts it
    /// dropped ([`PlanStats::facts_dropped`]). By default the blocks are dropped here.
    fn replay_ended(&mut self, _kept: Option<DecodedBlocks>, _facts_dropped: usize) {}
    /// Registers a label series the store does not have yet (a resource or a series this build adds) and
    /// returns its id.
    fn register(&mut self, desc: &SeriesDesc) -> Result<SeriesId, String>;
    /// The ticks of the block the replay has passed, at each pacing check (RELABEL-PROGRESS, DEC-170: the
    /// relabel's progress within its block); ignored by default.
    fn progress(&mut self, _ticks: u64) {}
    /// The rows the online classifier of this process holds open ([`OpenRows`]), asked before the plan opens its first
    /// read view: every row it ended before must then be committed, so that the plan reads each row of the live
    /// classifier, as stored or as open (item 626's second review, BC-3850). `Err`: they cannot be told (the writer
    /// did not commit in time), and the plan stops as at a read error; `Ok(None)`: the host stops, as when
    /// [`Host::pace`] returns false. By default none (no online classifier runs).
    fn open_rows(&mut self) -> Result<Option<OpenRows>, String> {
        Ok(Some(OpenRows::default()))
    }
}

/// The starts of the rows the online classifier holds open (item 626's second review, BC-3850): it writes an episode
/// or a session only when it ends (`analytics::Worker::emit`), so these are in no stored row yet. A row open since the
/// last stepped second before a gap, or earlier, is across that gap; one opened during the gap is not ([`Restarts`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenRows {
    /// The earliest start of an open episode run (a run under way, or one waiting for its merge gap).
    pub episode: Option<Timestamp>,
    /// The start of the open session.
    pub session: Option<Timestamp>,
}

/// What the plan of one block found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlanStats {
    /// Seconds of an older version that get the labels of this build.
    pub relabelled: u64,
    /// Seconds of an older version that keep their labels (no stored input, or stored input that does not decode).
    pub kept: u64,
    /// Seconds the replay stepped (warm-up and tail included).
    pub replayed: u64,
    /// Of the relabelled seconds, those whose new result is no label (LV-03: the idle gate cannot judge them; their
    /// label series get no value). Counted in `relabelled` too (LV-SR-10).
    pub unlabelled: u64,
    /// The inventory snapshots the replay's read of the machine facts left out, of those taken before the last second
    /// it stepped (item 517, BC-3329; [`FactsLeftOut::stepped_until`]), which the worker logs: the replay kept the
    /// facts in effect before each of them, none at its start when no row read before its range decodes.
    pub facts_left_out: FactsLeftOut,
    /// The inventory snapshots read with the facts that no stepped second applied (taken at or after the last one),
    /// whose facts the plan drops at the replay's end, before it patches the block's chunks (item 563).
    pub facts_dropped: u64,
    /// The gaps of the stepped seconds at which the replay asked what the stored rows show, and the values the
    /// searches of those questions read (item 629, [`Restarts::work`]).
    pub restart_gaps: u64,
    pub restart_reads: u64,
    /// The bytes of the rewrite's new label chunks, their slots counted (item 613: at most [`REWRITE_CHUNKS_HELD`]).
    pub rewrite_bytes: u64,
}

/// The plan of one block.
#[derive(Debug)]
pub enum Planned {
    /// The rewrite for the writer.
    Rewrite(Box<Rewrite>, PlanStats),
    /// An episode or the session of the block is still open where the sealed data ends: after the next seal.
    NotReady,
    /// The block holds no second of an older version (any more), or does not exist.
    Nothing,
    /// The block's ticks row changed while it was planned (compaction, retention): the pending blocks are listed
    /// again (N3R-F01).
    Changed,
    /// The host stopped.
    Stopped,
}

/// Why a plan failed (N3R-F01): only an error of the block's own label rows is lasting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// The block's label rows do not decode or do not fit its ticks: it cannot be relabelled, and is recorded as
    /// kept for the version.
    Block(String),
    /// Anything else (a view that does not open, a read error, a registration that timed out while the daily job
    /// holds the writer): the block stays pending for the next pass.
    Transient(String),
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlanError::Block(e) | PlanError::Transient(e) => f.write_str(e),
        }
    }
}

impl From<String> for PlanError {
    fn from(e: String) -> Self {
        PlanError::Transient(e)
    }
}

/// The label series of the store's catalogue by key, with their id and resolution.
fn label_catalogue(
    view: &StoreView,
    labels: &LabelSeries,
) -> Result<HashMap<SeriesKey, (SeriesId, Resolution)>, String> {
    Ok(view
        .series()
        .map_err(ctx("catalogue"))?
        .into_iter()
        .filter(|e| e.group == labels.group)
        .filter_map(|e| {
            let key = SeriesKey {
                metric: MetricName::new(&e.metric).ok()?,
                entity: EntityKey::parse(&e.entity).ok()?,
                source: SourceName::new(&e.source).ok()?,
            };
            Some((key, (e.id, Resolution::new(e.scale)?)))
        })
        .collect())
}

/// A read error of the block's label rows: lasting when they do not decode, transient otherwise.
fn block_error(e: perfy_store::view::ViewError) -> PlanError {
    row_error("label block")(e)
}

/// A read error of one of the block's own rows, after `what`: lasting ([`PlanError::Block`]) when the row does not
/// decode or is longer than its kind's size cap (refused unread, item 518), transient otherwise.
pub(crate) fn row_error(what: &str) -> impl Fn(perfy_store::view::ViewError) -> PlanError + '_ {
    move |e| match e {
        perfy_store::view::ViewError::Relabel(perfy_store::relabel::RelabelError::Corrupt(m)) => {
            PlanError::Block(format!("{what}: {m}"))
        }
        other => PlanError::Transient(format!("{what}: {other}")),
    }
}

/// Opens a view of the sealed data (the relabel never reads the open block).
pub(crate) fn sealed(db: &Path) -> Result<StoreView, String> {
    StoreView::open_sealed(db).map_err(ctx("store"))
}

/// The end of the sealed data the replay may read: the earlier of the analysed group's and the label group's
/// sealed-until marks.
pub(crate) fn sealed_end(
    view: &StoreView,
    labels: &LabelSeries,
) -> Result<Option<Timestamp>, String> {
    let a = view
        .sealed_until(ANALYSED_GROUP)
        .map_err(ctx("seal mark"))?;
    let b = view.sealed_until(labels.group).map_err(ctx("seal mark"))?;
    Ok(match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        _ => None,
    })
}

/// The restarts that the stored episodes and sessions show at a gap of the stepped seconds (item 607's review,
/// BC-3721; item 627, BC-3730): the live classifier merges two runs of one key (sessions: the workload; episodes: the
/// resource and the entity) separated by at most its merge gap ([`perfy_analyze::session::MERGE_GAP_SECONDS`],
/// [`perfy_analyze::pipeline::EPISODE_MERGE_GAP_SECONDS`]), except where it ends them. Two stored rows of one key, the
/// second starting after a gap in the stepped seconds and at most the merge gap after the first ends, show such an end
/// in that gap. The collector's stop ends the episodes and the session; a restart of the analytics engine (an
/// inventory snapshot that changes the facts, the LE-02 rebind, a configuration reload, the restart after a caught
/// panic) ends the episodes and keeps the session. So split sessions show a stop, and the replay ends its open rows
/// there ([`Replay::step`]), as the version-change rule does across the gap of an upgrade; split episodes alone show an
/// engine restart, and the replay ends its episodes there and keeps its session. A gap that the live classifier
/// continued (seconds it never got, a stall of the inputs) shows one row across it, or rows further apart than the
/// merge gap, and is continued by the replay too. A split shows one restart, at the first gap after the earlier row's
/// end: a later gap within the merge gap (seconds dropped after a restart, the load of a start) shows none.
///
/// Item 626 (BC-3721): a stored row across the gap (begun at or before its last second, ended after the next one)
/// shows that the live classifier went on there: an episode across it, that its engine did not restart (whatever the
/// sessions show: a short switch to another workload in the gap, or right after it, ends the session and begins a new
/// one of the same workload within the merge gap, which the replay's session tracker does too); a session across it,
/// that the collector did not stop. A crash writes no row, so no split shows it; the replay finds its tail instead
/// (`label_feed`: unlabelled seconds that end their run of ticks), and a gap right after a crash's tail shows a stop
/// unless a row is across it (a drop in the last seconds of a run reads as a crash's tail too). An unlabelled
/// run cut by its length inside a run of ticks is no crash's tail (item 626's review, BC-3730): the ticks show that
/// the collector went on, and its online classifier only saw a gap.
///
/// Item 626's second review (BC-3850): the online classifier writes a row only when it ends, so a row it still holds
/// open is in no stored row. Each table's earliest open start ([`OpenRows`], asked of this process's analytics thread
/// before the plan's first view, [`Host::open_rows`]) counts as a row across every gap whose last stepped second
/// before it is at or after that start: a drop in the last seconds of a run before a gap of the ticks, under a
/// session or an episode still open from the block, is then no stop. Before, the replay cut the session there and the
/// plan completed, and the live row, written when it ended, was deleted by the rewrite or stored beside the cut row.
///
/// Item 629 (BC-3723): each gap is answered by binary searches over arrays built once per plan, never by a scan of the
/// rows near it, so a crafted store of dense sub-second ticks (a gap at every step) beside many rows costs at most a
/// few hundred reads per gap ([`Restarts::work`]); the scan before it read every stored start up to the merge gap past
/// the gap, up to 131,072 at each one. Item 629 (BC-3736): the rows are held as three arrays of 8-byte values per
/// table, 32 bytes a row, and since item 613 (BC-3857) a bit for each of a row's two nodes of the tree, which tells a
/// node without a start from one at `i64::MIN`: 2 113 536 bytes per table at [`store::ROW_SPANS_MAX`], 4 227 072 for
/// both, for the whole replay (test `the_restart_rule_holds_32_bytes_and_two_bits_a_row`); building them takes 40
/// more bytes a row of one table at a time (2.5 MiB at the bound), freed before the replay begins.
#[derive(Debug, Default)]
pub(crate) struct Restarts {
    /// Per table (episodes, sessions).
    tables: [RowIndex; 2],
    /// Per table, the earliest start of a row the online classifier holds open, in µs ([`OpenRows`]; item 626's second
    /// review, BC-3850): such a row is across every gap whose last second is at or after it.
    open: [Option<i64>; 2],
    /// The gaps [`Restarts::between`] was asked about, for the plan's statistics (item 629).
    gaps: std::cell::Cell<u64>,
    /// The values its searches read.
    reads: std::cell::Cell<u64>,
}

/// The stored rows of one table, in the order of their ends ([`Restarts`]).
#[derive(Debug, Default)]
struct RowIndex {
    /// The rows' ends, sorted.
    ends: Vec<i64>,
    /// For each row, the earliest start of the rows from it to the last: a row across a gap is one that ends after
    /// the gap's next second and starts at or before its last one.
    earliest_start: Vec<i64>,
    /// A maximum tree over the rows (leaf `i` at `n + i`, node `j` the larger of nodes `2j` and `2j + 1`): leaf `i`
    /// holds the latest start of a row of the same key at most the merge gap after end `i`, when there is one
    /// ([`RowIndex::present`]). A gap shows a split when a row that ends in the gap's window has a later row of its
    /// key starting at the gap's next second or after: the largest leaf of the window, read in at most two nodes per
    /// level.
    latest_start: Vec<i64>,
    /// One bit per node of `latest_start` (node `j` at bit `j % 64` of word `j / 64`): set when the node holds a start,
    /// clear for a leaf whose row has no start of its key within the merge gap and for a node above such leaves only,
    /// so that a start at `i64::MIN` is told from none (item 613, BC-3857: with `i64::MIN` for none, a gap whose next
    /// second is `i64::MIN` found a split at every row of its window).
    present: Vec<u64>,
}

impl RowIndex {
    /// From the rows of one table, as (start, end, key), and its merge gap in µs.
    fn new(mut rows: Vec<(i64, i64, u64)>, gap: i64) -> RowIndex {
        // The starts of each key, sorted: the latest start of the key at most the merge gap after an end is one
        // binary search.
        let mut starts: Vec<(u64, i64)> = rows.iter().map(|(s, _, k)| (*k, *s)).collect();
        starts.sort_unstable();
        rows.sort_unstable_by_key(|(s, e, k)| (*e, *s, *k));
        let n = rows.len();
        let nodes = n.saturating_mul(2);
        let mut latest_start = vec![i64::MIN; nodes];
        let mut present = vec![0u64; nodes.div_ceil(64)];
        let set = |present: &mut Vec<u64>, j: usize| {
            if let Some(word) = present.get_mut(j / 64) {
                *word |= 1 << (j % 64);
            }
        };
        for (i, (_, end, key)) in rows.iter().enumerate() {
            let limit = (*key, end.saturating_add(gap));
            let p = starts.partition_point(|ks| *ks <= limit);
            let latest = p
                .checked_sub(1)
                .and_then(|p| starts.get(p))
                .filter(|(k, _)| k == key)
                .map(|(_, s)| *s);
            let leaf = n.saturating_add(i);
            if let (Some(latest), Some(slot)) = (latest, latest_start.get_mut(leaf)) {
                *slot = latest;
                set(&mut present, leaf);
            }
        }
        drop(starts);
        for j in (1..n).rev() {
            let children = [2 * j, 2 * j + 1].map(|c| {
                Self::bit(&present, c)
                    .then(|| latest_start.get(c).copied())
                    .flatten()
            });
            let node = match children {
                [Some(a), Some(b)] => Some(a.max(b)),
                [Some(s), None] | [None, Some(s)] => Some(s),
                [None, None] => None,
            };
            if let (Some(s), Some(slot)) = (node, latest_start.get_mut(j)) {
                *slot = s;
                set(&mut present, j);
            }
        }
        let mut earliest = i64::MAX;
        let mut earliest_start: Vec<i64> = rows
            .iter()
            .rev()
            .map(|(s, _, _)| {
                earliest = earliest.min(*s);
                earliest
            })
            .collect();
        earliest_start.reverse();
        // A new allocation of `n` ends (a collect from `rows` itself could keep its buffer, three times larger).
        let mut ends = Vec::with_capacity(n);
        ends.extend(rows.iter().map(|(_, e, _)| *e));
        RowIndex {
            ends,
            earliest_start,
            latest_start,
            present,
        }
    }

    /// Whether bit `j` of `present` is set.
    fn bit(present: &[u64], j: usize) -> bool {
        present
            .get(j / 64)
            .is_some_and(|word| word & (1 << (j % 64)) != 0)
    }

    /// Whether node `j` of the tree holds a start.
    fn present(&self, j: usize) -> bool {
        Self::bit(&self.present, j)
    }

    /// The bytes the index holds.
    #[cfg(test)]
    fn held_bytes(&self) -> usize {
        (self.ends.capacity()
            + self.earliest_start.capacity()
            + self.latest_start.capacity()
            + self.present.capacity())
        .saturating_mul(size_of::<i64>())
    }

    /// The number of rows that end at or before `t`, by a binary search whose reads are added to `reads`.
    fn ending_by(&self, t: i64, reads: &mut u64) -> usize {
        self.ends.partition_point(|e| {
            *reads += 1;
            *e <= t
        })
    }

    /// Whether a row starts at or before `last` and ends after `next` (µs).
    fn across(&self, last: i64, next: i64, reads: &mut u64) -> bool {
        let i = self.ending_by(next, reads);
        *reads += 1;
        self.earliest_start.get(i).is_some_and(|s| *s <= last)
    }

    /// Whether a row ends after `after` (`None`: from the earliest time on) and at most at `stop` with a row of its key
    /// starting at `next` or later, at most the merge gap after that end (µs).
    fn split(&self, after: Option<i64>, stop: i64, next: i64, reads: &mut u64) -> bool {
        let n = self.ends.len();
        let (mut l, mut r) = (
            after
                .map_or(0, |after| self.ending_by(after, reads))
                .saturating_add(n),
            self.ending_by(stop, reads).saturating_add(n),
        );
        let node = |j: usize, reads: &mut u64| {
            *reads += 1;
            self.present(j) && self.latest_start.get(j).is_some_and(|s| *s >= next)
        };
        while l < r {
            if l % 2 == 1 {
                if node(l, reads) {
                    return true;
                }
                l += 1;
            }
            if r % 2 == 1 {
                r -= 1;
                if node(r, reads) {
                    return true;
                }
            }
            l /= 2;
            r /= 2;
        }
        false
    }
}

impl Restarts {
    /// The merge gaps of the two tables (episodes, sessions), in µs.
    const MERGE_GAP_US: [i64; 2] = [
        perfy_analyze::pipeline::EPISODE_MERGE_GAP_SECONDS * SECOND_US,
        perfy_analyze::session::MERGE_GAP_SECONDS * SECOND_US,
    ];

    /// From the stored rows of the replay's range ([`StoreView::row_spans`]).
    pub(crate) fn new(rows: &[store::RowSpan]) -> Restarts {
        let mut r = Restarts::default();
        for (k, (index, gap)) in r.tables.iter_mut().zip(Self::MERGE_GAP_US).enumerate() {
            let table: Vec<(i64, i64, u64)> = rows
                .iter()
                .filter(|row| usize::from(row.session) == k)
                .map(|row| (row.start.micros(), row.end.micros(), row.key))
                .collect();
            *index = RowIndex::new(table, gap);
        }
        r
    }

    /// With the rows the online classifier holds open ([`Host::open_rows`]).
    pub(crate) fn with_open(mut self, open: OpenRows) -> Restarts {
        self.open = [open.episode, open.session].map(|s| s.map(Timestamp::micros));
        self
    }

    /// Whether a row of table `k` (episodes 0, sessions 1), stored or held open by the online classifier, is across
    /// the gap from `last` to `next` (µs): a row held open is across it when it opened at `last`, the stepped second
    /// before the gap, or earlier.
    fn across(&self, k: usize, last: i64, next: i64, reads: &mut u64) -> bool {
        self.open
            .get(k)
            .copied()
            .flatten()
            .is_some_and(|s| s <= last)
            || self
                .tables
                .get(k)
                .is_some_and(|t| t.across(last, next, reads))
    }

    /// The bytes the rows held for the replay take (item 629: 32 a row).
    #[cfg(test)]
    pub(crate) fn held_bytes(&self) -> usize {
        self.tables.iter().map(RowIndex::held_bytes).sum()
    }

    /// The gaps [`Restarts::between`] was asked about so far, and the values its searches read.
    pub(crate) fn work(&self) -> (u64, u64) {
        (self.gaps.get(), self.reads.get())
    }

    /// What the stored rows show between the stepped second `last` and the next one, `next`, the previous gap of the
    /// stepped seconds being after the second `before` (`None`: none since the replay began); `crash_tail`: the
    /// seconds stepped last before the gap were a crash's tail (look-ahead only). A table shows an end there when a
    /// row of some key ends after `before` + 1 s and at most at `last` + 1 s, and another of that key starts at `next`
    /// or later, at most the table's merge gap after it ends: the latest start of the key at most the merge gap after
    /// each end is computed once ([`RowIndex`]), and the gap reads the largest of those of the ends in its window
    /// (item 629). An episode across the gap shows nothing; a session across it, no stop ([`Restarts`]).
    pub(crate) fn between(
        &self,
        before: Option<Timestamp>,
        last: Timestamp,
        next: Timestamp,
        crash_tail: bool,
    ) -> Restart {
        let mut reads = 0u64;
        let shown = self.shown(before, last, next, crash_tail, &mut reads);
        self.gaps.set(self.gaps.get().saturating_add(1));
        self.reads.set(self.reads.get().saturating_add(reads));
        shown
    }

    fn shown(
        &self,
        before: Option<Timestamp>,
        last: Timestamp,
        next: Timestamp,
        crash_tail: bool,
        reads: &mut u64,
    ) -> Restart {
        let [episodes, sessions] = &self.tables;
        let (last, next) = (last.micros(), next.micros());
        if self.across(0, last, next, reads) {
            return Restart::None;
        }
        let stop = last.saturating_add(SECOND_US);
        // No gap since the replay began: the window opens at the earliest time, with a row that ends at `i64::MIN`
        // (item 613's review, BC-3857: `i64::MIN` for none left such a row out).
        let after = before.map(|b| b.micros().saturating_add(SECOND_US));
        if !self.across(1, last, next, reads)
            && (crash_tail || sessions.split(after, stop, next, reads))
        {
            Restart::Stop
        } else if episodes.split(after, stop, next, reads) {
            Restart::Engine
        } else {
            Restart::None
        }
    }
}

/// What the stored rows show at a gap of the stepped seconds ([`Restarts::between`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Restart {
    /// Nothing: the live classifier continued its rows across the gap, or the rows do not say.
    None,
    /// A restart of the analytics engine: the episodes ended, the session went on.
    Engine,
    /// A stop of the collector: the episodes and the session ended.
    Stop,
}

/// The replay of one block: the engine, the session tracker, the new samples and what was emitted.
struct Replay<'a> {
    block: &'a store::LabelBlock,
    older: Vec<bool>,
    a: Timestamp,
    b: Timestamp,
    engine: LabelEngine,
    sessions: SessionTracker,
    catalogue: HashMap<SeriesKey, (SeriesId, Resolution)>,
    /// The new samples of the relabelled ticks, in tick order, per label series the replay wrote (item 613: at most
    /// [`LABEL_COLUMNS`]; a label series of the catalogue that it never wrote has no column, and its chunk gets unset
    /// samples at the relabelled ticks, as a column of unset samples gave it).
    columns: BTreeMap<SeriesId, PackedColumn>,
    relabelled: Vec<bool>,
    count: usize,
    /// Of `count`, the seconds the new rules leave without a label.
    unlabelled: u64,
    episodes: Vec<Episode>,
    ended: Vec<Session>,
    last_version: Option<u32>,
    /// The last second stepped.
    last_t: Option<Timestamp>,
    replayed: u64,
    /// Which stored seconds are stepped (`label_feed`: a dropped second is a gap, a crash's tail is look-ahead).
    feed: LabelFeed,
    /// The seconds stepped as look-ahead only, whose labels are not recorded.
    look_ahead: Vec<Timestamp>,
    /// The restarts that the stored rows show at a gap.
    restarts: Restarts,
    /// The last second stepped before the latest gap of the stepped seconds.
    gap_after: Option<Timestamp>,
    /// Whether the last second stepped was look-ahead only, of a tail that ended its run of ticks: a crash's tail
    /// (item 626; a tail cut by its length inside a run of ticks is not one, item 626's review).
    after_tail: bool,
    /// The stored rows that start at a second the replay left out: they stay, and the replay's rows are cut to the
    /// time they do not cover.
    staying: StayingRows,
}

impl Replay<'_> {
    fn in_block(&self, t: Timestamp) -> bool {
        t >= self.a && t < self.b
    }

    /// Whether an episode run or the session that began at a relabelled second of the block is still open: only
    /// those become the block's rows ([`Replay::owns`]); a run that began at a second of the current version is
    /// not waited for (N3R-F10).
    fn open_in_block(&self) -> bool {
        self.engine.open_starts().any(|s| self.owns(s))
            || self.sessions.open_since().is_some_and(|s| self.owns(s))
            || self.waiting_in_block()
    }

    /// Whether an older second of the block still waits for its look-ahead (its label is settled 2 s after it,
    /// DEC-224): every second stepped from the oldest waiting one on waits.
    fn waiting_in_block(&self) -> bool {
        let (Some(from), Some(last)) = (self.engine.pending_since(), self.last_t) else {
            return false;
        };
        let i = self.block.ticks.partition_point(|t| *t < from);
        let ticks = self.block.ticks.get(i..).unwrap_or_default();
        let older = self.older.get(i..).unwrap_or_default();
        ticks
            .iter()
            .zip(older)
            .take_while(|(t, _)| **t <= last)
            .any(|(_, o)| *o)
    }

    /// The end of the stored data or of its run: the seconds the feed holds are a crash's tail, stepped as
    /// look-ahead; then everything open ends ([`Replay::stop`]).
    fn end(&mut self, host: &mut dyn Host) -> Result<(), String> {
        let mut fed = Vec::new();
        self.feed.end(&mut fed);
        for f in fed {
            self.step(f.input, None, f.look_ahead, f.crash, host)?;
        }
        self.stop(host)
    }

    /// Ends the open episodes and session, as at a stop of the collector: the seconds waiting for their look-ahead
    /// are labelled with the samples that exist first.
    fn stop(&mut self, host: &mut dyn Host) -> Result<(), String> {
        self.restart_engine(host)?;
        self.ended.extend(self.sessions.finish());
        Ok(())
    }

    /// Ends the open episodes and starts the engine again, as at a restart of the online analytics engine: the seconds
    /// waiting for their look-ahead are labelled with the samples that exist first; the session goes on.
    fn restart_engine(&mut self, host: &mut dyn Host) -> Result<(), String> {
        let mut settled = Vec::new();
        let episodes = self.engine.finish(&mut settled);
        self.record(settled, host)?;
        self.episodes.extend(episodes);
        Ok(())
    }

    /// Records the labels the engine settled: those of the block's older seconds become its new samples; every one
    /// goes to the session tracker with its input.
    fn record(&mut self, settled: Vec<Settled>, host: &mut dyn Host) -> Result<(), String> {
        for Settled { label, input } in settled {
            let t = label.t;
            // A crash's tail: the online classifier wrote no label for it.
            if let Some(k) = self.look_ahead.iter().position(|s| *s == t) {
                self.look_ahead.swap_remove(k);
                continue;
            }
            if self.in_block(t)
                && let Ok(i) = self.block.ticks.binary_search(&t)
                && self.older.get(i).copied().unwrap_or(false)
            {
                record_label(
                    &label,
                    self.engine.labels_bound(),
                    &mut self.catalogue,
                    &mut self.columns,
                    self.count,
                    host,
                )?;
                if let Some(r) = self.relabelled.get_mut(i) {
                    *r = true;
                }
                self.count += 1;
                if !label.is_labelled() {
                    self.unlabelled += 1;
                }
            }
            if !self.staying.is_empty()
                && let (Some(w), Some(since)) =
                    (self.sessions.open_workload(), self.sessions.open_since())
                && self
                    .staying
                    .ends_session(store::session_key(w.code()), since, t)
            {
                self.ended.extend(self.sessions.finish());
            }
            self.ended.extend(self.sessions.observe(&input, &label));
        }
        self.episodes.extend(self.engine.take_episodes());
        Ok(())
    }

    /// Takes one stored second, `labelled` when it has a stored label (with `stored` as its version), through the
    /// feed's rule.
    fn take(
        &mut self,
        input: perfy_analyze::signals::SecondInput,
        labelled: bool,
        stored: Option<u32>,
        host: &mut dyn Host,
    ) -> Result<(), String> {
        let mut fed = Vec::new();
        self.feed.take(input, labelled, &mut fed);
        for Fed {
            input,
            look_ahead,
            crash,
        } in fed
        {
            let stored = if look_ahead { None } else { stored };
            self.step(input, stored, look_ahead, crash, host)?;
        }
        Ok(())
    }

    /// Steps one stored second whose stored label has `stored` as its version; `look_ahead`: a tail's second, whose
    /// label is not recorded; `crash`: that tail ended its run of ticks ([`Fed::crash`]).
    fn step(
        &mut self,
        input: perfy_analyze::signals::SecondInput,
        stored: Option<u32>,
        look_ahead: bool,
        crash: bool,
        host: &mut dyn Host,
    ) -> Result<(), String> {
        let t = input.t;
        if look_ahead {
            self.look_ahead.push(t);
        }
        // A restart by another build: the stored version changes across a gap in the seconds (the service stopped,
        // the new build started). The online classifier ended its episodes and session at its stop. A change
        // without a gap is a block the relabel already rewrote (newest first), not a restart.
        let gap = self
            .last_t
            .filter(|last| t.micros_since(*last) != SECOND_US);
        let upgrade = matches!((stored, self.last_version), (Some(v), Some(last)) if v != last);
        // A restart that keeps the version, or one whose versions are unknown (a `label.version` chunk moved to
        // quarantine), and a restart of the analytics engine: the stored rows can show them, read only at a gap (item
        // 607's review, BC-3721; item 627, BC-3730; [`Restarts`]); a crash, by its tail (item 626).
        if let Some(last) = gap {
            let shown = if upgrade {
                Restart::Stop
            } else {
                self.restarts
                    .between(self.gap_after, last, t, self.after_tail)
            };
            self.gap_after = Some(last);
            match shown {
                Restart::Stop => self.stop(host)?,
                Restart::Engine => self.restart_engine(host)?,
                Restart::None => {}
            }
        }
        if stored.is_some() {
            self.last_version = stored;
        }
        self.last_t = Some(t);
        self.after_tail = look_ahead && crash;
        let mut settled = Vec::with_capacity(perfy_analyze::pipeline::LOOKAHEAD.saturating_add(1));
        self.engine.push(input, &mut settled);
        self.replayed += 1;
        self.record(settled, host)
    }

    /// The parts of the stored form `e` of an episode that no stored row that stays covers ([`StayingRows`]), each
    /// from a relabelled second of the block on and as long as an episode is at least. An episode beside no such row is
    /// given as it is.
    fn uncovered(&self, e: EpisodeRow) -> Vec<EpisodeRow> {
        let key = store::episode_key(e.resource, &e.entity);
        let parts = self.staying.uncovered(false, key, (e.start, e.end));
        if parts.first() == Some(&(e.start, e.end)) {
            return vec![e];
        }
        let block = self.block;
        parts
            .into_iter()
            .filter_map(|(from, end)| {
                let i = block.ticks.partition_point(|t| *t < from);
                let start = *block
                    .ticks
                    .iter()
                    .zip(&self.relabelled)
                    .skip(i)
                    .find(|(_, relabelled)| **relabelled)?
                    .0;
                let seconds = end.micros_since(start) / SECOND_US;
                (seconds >= perfy_analyze::pipeline::EPISODE_MIN_SECONDS).then(|| EpisodeRow {
                    start,
                    end,
                    sustained: e.sustained && seconds >= perfy_analyze::pipeline::SUSTAINED_SECONDS,
                    ..e.clone()
                })
            })
            .collect()
    }

    /// Whether a row that starts at `start` belongs to the block: it starts at a relabelled second.
    fn owns(&self, start: Timestamp) -> bool {
        self.block
            .ticks
            .binary_search(&start)
            .is_ok_and(|i| self.relabelled.get(i).copied().unwrap_or(false))
    }
}

/// Adds the stored form of `label` to the columns (`count` relabelled ticks before it, so a series met for the
/// first time starts with that many invalid samples), registering the label series the store does not have yet.
fn record_label(
    label: &TickLabel,
    bound: &[(perfy_analyze::score::ResourceId, EntityKey)],
    catalogue: &mut HashMap<SeriesKey, (SeriesId, Resolution)>,
    columns: &mut BTreeMap<SeriesId, PackedColumn>,
    count: usize,
    host: &mut dyn Host,
) -> Result<(), String> {
    let mut samples: HashMap<SeriesId, ChunkSample> = HashMap::new();
    for (key, value) in record::values(label, bound) {
        let (id, resolution) = match catalogue.get(&key) {
            Some(found) => *found,
            None => {
                let Some(desc) = record::series(bound).into_iter().find(|d| d.key == key) else {
                    continue;
                };
                let id = host.register(&desc)?;
                catalogue.insert(key, (id, desc.resolution));
                (id, desc.resolution)
            }
        };
        columns
            .entry(id)
            .or_insert_with(|| PackedColumn::unset(count));
        samples.insert(id, store::stored_sample(resolution, value));
    }
    for (id, column) in columns.iter_mut() {
        column.push(samples.get(id).copied().unwrap_or(UNSET));
    }
    Ok(())
}

/// Computes the rewrite of the sealed label block that starts at `start` to classifier `version` (the labels of
/// this build, configured with `cfg`).
pub fn plan_block(
    db: &Path,
    start: Timestamp,
    version: u32,
    cfg: &ClassifierConfig,
    host: &mut dyn Host,
) -> Result<Planned, PlanError> {
    plan_block_with(db, start, version, cfg, host, PlanLimits::default())
}

/// The byte budgets of a plan ([`plan_block_with`]); by default those of a shipped build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlanLimits {
    /// The most bytes of decoded blocks kept from one slice to the next (`None`: each read decodes its blocks; the
    /// plan is the same): [`KEPT_BLOCKS`].
    pub kept: Option<usize>,
    /// The bytes of old label chunks read in one view ([`each_old_chunk`]; the plan is the same): [`OLD_CHUNKS_READ`].
    pub old_read: usize,
    /// The most bytes of new label chunks the rewrite holds; a plan past it is refused: [`REWRITE_CHUNKS_HELD`].
    pub rewrite_max: usize,
}

impl Default for PlanLimits {
    fn default() -> Self {
        PlanLimits {
            kept: Some(KEPT_BLOCKS),
            old_read: OLD_CHUNKS_READ,
            rewrite_max: REWRITE_CHUNKS_HELD,
        }
    }
}

/// [`plan_block`] with the budgets of `limits`.
pub(crate) fn plan_block_with(
    db: &Path,
    start: Timestamp,
    version: u32,
    cfg: &ClassifierConfig,
    host: &mut dyn Host,
    limits: PlanLimits,
) -> Result<Planned, PlanError> {
    let PlanLimits {
        kept,
        old_read,
        rewrite_max,
    } = limits;
    // Before the first view (item 626's second review, BC-3850): the rows the online classifier ended before this are
    // committed by then, and those it still holds open are these.
    let Some(open) = host.open_rows().map_err(|e| {
        PlanError::Transient(format!("the rows the online classifier holds open: {e}"))
    })?
    else {
        return Ok(Planned::Stopped);
    };
    let view = sealed(db)?;
    let Some(labels) = view.label_series().map_err(ctx("label series"))? else {
        return Ok(Planned::Nothing);
    };
    let Some(block) = view.label_block(&labels, start).map_err(block_error)? else {
        return Ok(Planned::Nothing);
    };
    let older = block.older(version);
    if !older.iter().any(|o| *o) {
        return Ok(Planned::Nothing);
    }
    // Item 613 (BC-3856): more ticks than a day of the 1 s grid only in a damaged or tampered store.
    if block.ticks.len() > LABEL_BLOCK_TICKS {
        return Err(PlanError::Block(format!(
            "label block: {} ticks, more than the {LABEL_BLOCK_TICKS} of a day at one a second",
            block.ticks.len()
        )));
    }
    // The labels the plan reads (N3R-F04), from the view in which `older` was decoded (item 604, BC-3690): a rewrite
    // the writer applies to the block after this view (a rewrite of the same block it had not answered within the
    // commit timeout) makes this plan's rewrite `Stale`, so that its rows are never inserted beside that rewrite's.
    let labels_read = view
        .chunk_read(labels.version, start)
        .map_err(ctx("label versions"))?;
    let a = block.start;
    // The block ends at its last tick (N3R-F03): the hours of a later block gone from the day are not its own.
    let after_last = block
        .ticks
        .last()
        .map_or(a, |t| Timestamp::from_micros(t.micros().saturating_add(1)));
    let b = view
        .block_end(labels.group, a)
        .map_err(ctx("block end"))?
        .min(after_last);
    let cap = Timestamp::from_micros(b.micros().saturating_add(MAX_TAIL));
    let limit = sealed_end(&view, &labels)?.map_or(b, |s| s.max(b)).min(cap);
    let w = Timestamp::from_micros(a.micros().saturating_sub(WARM_UP));
    let (mut stream, facts) = InputStream::open(&view, w, b, limit, References::Ignore)?;
    if let Some(budget) = kept {
        stream.keep_blocks(budget);
    }
    let catalogue = label_catalogue(&view, &labels)?;
    // The rows that may show a stop of the collector in a gap of the replay: those that end in it, and those that
    // start in it or up to the session merge gap past its limit.
    let rows_to = Timestamp::from_micros(
        limit
            .micros()
            .saturating_add(perfy_analyze::session::MERGE_GAP_SECONDS * SECOND_US)
            .saturating_add(SECOND_US),
    );
    let stored_rows = view.row_spans(w, rows_to).map_err(ctx("stored rows"))?;
    let restarts = Restarts::new(&stored_rows).with_open(open);
    drop(view);

    let layout = stream.layout().clone();
    let mut engine = LabelEngine::new(layout.clone(), facts.facts, cfg.clone());
    for (at, f) in facts.snapshots {
        engine.snapshot(at, f);
    }
    let n = block.ticks.len();
    let mut r = Replay {
        block: &block,
        older,
        a,
        b,
        engine,
        sessions: SessionTracker::new(),
        catalogue,
        // Item 613 (BC-3739): a column is created at the first value of its series (`record_label`).
        columns: if columns::every_series() {
            labels
                .series
                .iter()
                .map(|(id, _)| (*id, PackedColumn::new()))
                .collect()
        } else {
            BTreeMap::new()
        },
        relabelled: vec![false; n],
        count: 0,
        unlabelled: 0,
        episodes: Vec::new(),
        ended: Vec::new(),
        last_version: None,
        last_t: None,
        replayed: 0,
        feed: LabelFeed::new(),
        look_ahead: Vec::new(),
        restarts,
        gap_after: None,
        after_tail: false,
        staying: StayingRows::new(stored_rows),
    };
    let mut steps = 0usize;
    let mut tail_done = false;
    let mut from = w;
    while from < limit && !tail_done {
        let to = Timestamp::from_micros(from.micros().saturating_add(SLICE)).min(limit);
        let view = sealed(db)?;
        let inputs = stream.next(&view, to)?;
        // The seconds before the replay's first are not read. When its first seconds were left out, so are those of
        // their block from its start on, for a cause that holds for the whole block.
        let block_left_out = (from == w)
            .then(|| stream.not_read().first())
            .flatten()
            .filter(|n| {
                !matches!(n.cause, Cause::Thinning { .. })
                    && inputs.first().is_none_or(|i| i.t > n.first)
            })
            .map(|n| n.block);
        r.staying.read_until(to, |t| {
            stream.left_out_at(t) || (t < w && block_left_out.is_some_and(|b| b <= t))
        });
        let read = stream
            .read_series(&view, labels.version, from, to)
            .map_err(ctx("label versions"))?;
        // Item 528 (BC-977): a block of the versions that does not decode holds seconds whose version is unknown, never
        // seconds without a label (the planned block's own label rows decode, or its plan fails: `read_label_block`,
        // `patch_chunk`): its ticks, or every time of it when they do not decode either (BC-3403).
        // A block moved to quarantine is one that does not decode (item 528, BC-977).
        let quarantined = crate::recompute::quarantined_rows(&view, from, to)?;
        let unread = crate::recompute::corrupt_blocks(
            &view,
            (labels.group, labels.version),
            "label.version",
            &read,
            &quarantined,
            (from, to),
        )?;
        let versions: HashMap<i64, Option<u32>> = read
            .points
            .iter()
            .map(|p| {
                let v = p
                    .usable()
                    .filter(|v| v.is_finite() && *v >= 0.0 && *v <= f64::from(u32::MAX))
                    .map(|v| v.round() as u32);
                (p.ts.micros(), v)
            })
            .collect();
        drop(view);
        for input in inputs {
            steps += 1;
            if steps.is_multiple_of(STEPS_PER_CHECK) {
                let passed = block.ticks.partition_point(|t| *t < input.t);
                host.progress(u64::try_from(passed).unwrap_or(u64::MAX));
                // Item 563: the kept blocks are lent for the pause, so that an evaluation that reads meanwhile does
                // not find them allocated beside its own reads.
                let mut kept = stream.lend_kept();
                let go = host.pace_keeping(&mut kept);
                stream.return_kept(kept);
                if !go {
                    return Ok(Planned::Stopped);
                }
            }
            // A second without a stored label was dropped online (its queue was full: a gap) or left by a crash
            // waiting for its look-ahead (`label_feed`).
            let stored = versions.get(&input.t.micros()).copied();
            let t = input.t;
            // Item 528: a second of a version block that does not decode is stepped, its version unknown (as every
            // second is in Explain without the series), as the online classifier stepped each second it settled.
            let unknown = stored.is_none() && unread.iter().any(|b| b.holds(t.micros()));
            // LV-03: a second the idle gate cannot judge has no label online either; the classifier decides
            // between a short stall and the end of the run, as online.
            let labelled = stored.is_some() || unknown || !perfy_analyze::pipeline::judged(&input);
            r.take(input, labelled, stored.flatten(), host)?;
            if t >= b && !r.open_in_block() {
                tail_done = true;
                break;
            }
        }
        // No second for longer than a session's merge gap and an episode's after the last one stepped, past the
        // block: the next second, whenever it comes, ends what is open (as the collector's stop did, if it
        // stopped), so they end here and the tail need not read on.
        if !tail_done && to >= b && r.last_t.is_none_or(|last| to.micros_since(last) > SILENCE) {
            r.end(host)?;
            tail_done = true;
        }
        from = to;
    }
    if !tail_done && r.open_in_block() {
        // At the tail's limit they end there; before it, the data that ends them is not sealed yet.
        if limit < cap {
            return Ok(Planned::NotReady);
        }
        r.end(host)?;
    }
    // The replay's end (item 563): no second is stepped any more, so the kept blocks and the facts of the snapshots
    // not applied yet (up to those of 1 001 snapshots read up to `limit`, 24 h past the block) are freed before the
    // chunks are patched, with a pacing point per label series.
    let kept = stream.lend_kept();
    drop(stream);
    let facts_dropped = r.engine.drop_snapshots();
    host.replay_ended(kept, facts_dropped);
    let facts_dropped = u64::try_from(facts_dropped).unwrap_or(u64::MAX);
    let episodes: Vec<_> = r
        .episodes
        .iter()
        .filter(|e| r.owns(e.start))
        .filter_map(|e| episode_row(e, &layout))
        .flat_map(|e| r.uncovered(e))
        .filter(EpisodeRow::valid)
        .collect();
    let sessions: Vec<_> = r
        .ended
        .iter()
        .filter(|s| r.owns(s.start))
        // The sessions of the replay end where a stored one that stays begins or ends (`Replay::record`).
        .filter(|s| {
            let key = store::session_key(s.workload.code());
            !r.staying.uncovered(true, key, (s.start, s.end)).is_empty()
        })
        .map(|s| session_row(s, &layout))
        .filter(perfy_store::labels::SessionRow::valid)
        .collect();
    let mut stats = PlanStats {
        relabelled: r.count as u64,
        kept: 0,
        replayed: r.replayed,
        unlabelled: r.unlabelled,
        // The facts were read up to `limit`, 24 h past the block at most; the replay stepped less (517-correctness-1).
        facts_left_out: facts.left_out.stepped_until(r.last_t),
        facts_dropped,
        restart_gaps: r.restarts.work().0,
        restart_reads: r.restarts.work().1,
        rewrite_bytes: 0,
    };
    // Older seconds without a new label keep theirs, with their rows: only the rows that start at relabelled
    // seconds are replaced (N3R-F03).
    stats.kept = r
        .older
        .iter()
        .zip(&r.relabelled)
        .filter(|(o, done)| **o && !**done)
        .count() as u64;
    let replace_rows_in = store::runs_of(&block.ticks, &r.relabelled, LABEL_PERIOD_US);
    // The block's new chunks, from a view in which the block is still the one planned: a block compacted or
    // deleted meanwhile is listed again, its new chunks are never read as its old ones (N3R-F01).
    // The old chunks are read in batches of at most `old_read` bytes, each in its own view, and each view is dropped
    // before any pacing: a read snapshot held across a budget sleep or a pause would keep the WAL from being
    // checkpointed (N3R-F02).
    // Every label series of the catalogue is patched, and those the replay registered: a series without a column
    // gets unset samples at the relabelled ticks (`patch_chunk`'s missing samples; item 613).
    columns::note(
        r.columns.len(),
        r.columns.values().map(PackedColumn::heap_bytes).sum(),
    );
    let mut ids: Vec<SeriesId> = labels
        .series
        .iter()
        .map(|(id, _)| *id)
        .chain(r.columns.keys().copied())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    // Item 613 (BC-3739): the new chunks are held until the writer applies the rewrite, so their bytes and the slots of
    // the rewrite's vector are counted against `rewrite_max`.
    let mut chunks: Vec<store::NewChunk> = Vec::new();
    let (mut blobs, mut rewrite_bytes) = (0usize, 0usize);
    let read = each_old_chunk(
        db,
        &labels,
        &block,
        &labels_read,
        &ids,
        old_read,
        |id, old| {
            if !host.pace() {
                return Ok(false);
            }
            let column = r.columns.get(&id);
            let new = column.into_iter().flat_map(PackedColumn::iter);
            match store::patch_chunk(id, old, &r.relabelled, new)
                .map_err(|e| PlanError::Block(format!("label chunk: {e}")))?
            {
                Patch::Unchanged => {}
                Patch::Replace(chunk, span) => {
                    let span =
                        span.and_then(|(f, l)| Some((*block.ticks.get(f)?, *block.ticks.get(l)?)));
                    blobs = blobs.saturating_add(chunk.as_ref().map_or(0, |c| c.blob.capacity()));
                    chunks.push((id, chunk, span));
                    rewrite_bytes = chunks
                        .capacity()
                        .saturating_mul(std::mem::size_of::<store::NewChunk>())
                        .saturating_add(blobs);
                    if rewrite_bytes > rewrite_max {
                        return Err(PlanError::Block(format!(
                            "label chunks: the rewrite's new chunks take {rewrite_bytes} bytes after {} series, more \
                             than the {rewrite_max} a plan holds",
                            chunks.len()
                        )));
                    }
                }
            }
            Ok(true)
        },
    )?;
    match read {
        OldChunks::Read => {}
        OldChunks::Changed => return Ok(Planned::Changed),
        OldChunks::Stopped => return Ok(Planned::Stopped),
    }
    stats.rewrite_bytes = u64::try_from(rewrite_bytes).unwrap_or(u64::MAX);
    let mut rewrite = Rewrite::new(labels.group, a, block.ticks_blob.clone(), version);
    rewrite.repairs = block.repairs;
    rewrite.chunks = chunks;
    rewrite.episodes = episodes;
    rewrite.sessions = sessions;
    rewrite.kept_for = (stats.kept > 0).then_some(version);
    rewrite.replace_rows_in = replace_rows_in;
    // The labels the plan read (N3R-F04): a second application of this rewrite, or its application after another
    // rewrite of the block, finds them changed.
    rewrite.labels_read = Some((labels.version, labels_read));
    Ok(Planned::Rewrite(Box::new(rewrite), stats))
}

/// How the read of a block's old label chunks ended ([`each_old_chunk`]).
#[derive(Debug)]
pub(crate) enum OldChunks {
    /// Every chunk was given.
    Read,
    /// The block's ticks row is no longer the one planned (compaction, retention; N3R-F01), or its `label.version`
    /// chunk is no longer the one the plan read (another rewrite of the block applied meanwhile; item 604).
    Changed,
    /// The consumer stopped.
    Stopped,
}

/// Gives `each` the old chunk of every label series of `ids`, in their order, in the label `block` (`None`: no chunk
/// stored); `each` returns false to stop. Item 574 (BC-3496): the chunks are read in batches, each in its own sealed
/// view that first finds the block's ticks row unchanged (N3R-F01) and, since item 604 (BC-3690), its `label.version`
/// chunk equal to `version`, the one the plan read with the block, so that no batch is read from the state after
/// another rewrite of the block; a batch ends once its chunks and slots reach `read` bytes, and its view is dropped
/// before `each` gets its chunks, so that no view is open while `each` paces (N3R-F02). The plan holds at most
/// [`OLD_CHUNKS_HELD`] bytes of old chunks at once with [`OLD_CHUNKS_READ`], `version` counted.
pub(crate) fn each_old_chunk(
    db: &Path,
    labels: &LabelSeries,
    block: &store::LabelBlock,
    version: &store::ChunkRead,
    ids: &[SeriesId],
    read: usize,
    mut each: impl FnMut(SeriesId, Option<&[u8]>) -> Result<bool, PlanError>,
) -> Result<OldChunks, PlanError> {
    let mut batch: Vec<(SeriesId, Option<Vec<u8>>)> = Vec::with_capacity(ids.len());
    let slots = batch
        .capacity()
        .saturating_mul(std::mem::size_of::<(SeriesId, Option<Vec<u8>>)>());
    let kept = chunk_bytes(version);
    let mut next = 0usize;
    while next < ids.len() {
        {
            let view = sealed(db)?;
            match view
                .ticks_row(labels.group, block.start)
                .map_err(ctx("ticks row"))?
            {
                Some((ticks, _)) if ticks == block.ticks_blob => {}
                _ => return Ok(OldChunks::Changed),
            }
            {
                let found = view
                    .chunk_read(labels.version, block.start)
                    .map_err(ctx("label versions"))?;
                held::note(
                    slots
                        .saturating_add(kept)
                        .saturating_add(chunk_bytes(&found)),
                );
                if found != *version {
                    return Ok(OldChunks::Changed);
                }
            }
            let mut bytes = slots;
            while let Some(id) = ids.get(next) {
                if !batch.is_empty() && bytes >= read {
                    break;
                }
                // A chunk longer than its size cap is a row of the block that does not decode (item 518).
                let old = view
                    .label_chunk(*id, block.start)
                    .map_err(row_error("label chunk"))?;
                bytes = bytes.saturating_add(old.as_ref().map_or(0, Vec::capacity));
                held::note(bytes.saturating_add(kept));
                batch.push((*id, old));
                next += 1;
            }
        }
        for (id, old) in batch.drain(..) {
            if !each(id, old.as_deref())? {
                return Ok(OldChunks::Stopped);
            }
        }
    }
    Ok(OldChunks::Read)
}

/// The bytes a chunk read holds.
fn chunk_bytes(read: &store::ChunkRead) -> usize {
    match read {
        store::ChunkRead::Blob(blob) => blob.capacity(),
        store::ChunkRead::Missing | store::ChunkRead::Refused { .. } => 0,
    }
}

/// The bytes of old label chunks [`each_old_chunk`] holds (item 574): counted on the thread in a test build, with
/// their peak since [`held::reset`]; nothing in a shipped build.
pub(crate) mod held {
    #[cfg(test)]
    thread_local! {
        static PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Records that `bytes` are held now.
    pub(crate) fn note(bytes: usize) {
        #[cfg(test)]
        PEAK.with(|p| p.set(p.get().max(bytes)));
        #[cfg(not(test))]
        let _ = bytes;
    }

    /// Forgets the peak.
    #[cfg(test)]
    pub(crate) fn reset() {
        PEAK.with(|p| p.set(0));
    }

    /// The most bytes held at once since [`reset`].
    #[cfg(test)]
    pub(crate) fn peak() -> usize {
        PEAK.with(std::cell::Cell::get)
    }
}

/// The label columns a plan holds at its replay's end, when they are complete (item 613): counted on the thread in a
/// test build, with their bytes; nothing in a shipped build. A test build can also give every label series of the
/// catalogue a column from the start, as plans did before the item, to compare the two plans.
pub(crate) mod columns {
    #[cfg(test)]
    thread_local! {
        static HELD: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
        static EVERY_SERIES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Records the columns of the last replay and their heap bytes.
    pub(crate) fn note(count: usize, bytes: usize) {
        #[cfg(test)]
        HELD.with(|h| h.set((count, bytes)));
        #[cfg(not(test))]
        let _ = (count, bytes);
    }

    /// Whether the plan gives every label series of the catalogue a column from the start (false in a shipped build).
    pub(crate) fn every_series() -> bool {
        #[cfg(test)]
        return EVERY_SERIES.with(std::cell::Cell::get);
        #[cfg(not(test))]
        false
    }

    /// Sets [`every_series`] on this thread.
    #[cfg(test)]
    pub(crate) fn set_every_series(on: bool) {
        EVERY_SERIES.with(|e| e.set(on));
    }

    /// The columns of the last replay on this thread and their heap bytes.
    #[cfg(test)]
    pub(crate) fn held() -> (usize, usize) {
        HELD.with(std::cell::Cell::get)
    }
}

/// The line of Advice's Inputs paragraph (analytics.md §11.3) while seconds of an older version remain in
/// `[from, to)`: the share of the labelled seconds that follow the current rules, and those that keep older labels.
pub fn inputs_line(view: &StoreView, from: Timestamp, to: Timestamp, days: i64) -> Option<String> {
    let labels = view.label_series().ok()??;
    let version = record::CLASSIFIER_VERSION;
    let counts = view.version_counts(&labels, from, to, version).ok()?;
    inputs_text(&counts, days, version, skipped_blocks())
}

/// The blocks the relabel worker of this process skips until it restarts (N3R-F05, N3R-F19), for the Inputs line of
/// its Advice evaluations; 0 in another process (`doctor`, `query advice`).
static SKIPPED_BLOCKS: AtomicU64 = AtomicU64::new(0);

/// Records how many blocks the relabel worker skips until the process restarts.
pub(crate) fn set_skipped_blocks(n: usize) {
    SKIPPED_BLOCKS.store(u64::try_from(n).unwrap_or(u64::MAX), Ordering::Relaxed);
}

/// The blocks the relabel worker of this process skips until it restarts.
pub(crate) fn skipped_blocks() -> u64 {
    SKIPPED_BLOCKS.load(Ordering::Relaxed)
}

/// [`inputs_line`] from the counts and the blocks skipped until a restart. The counts come from stored columns
/// (N3R-F11): no integer sum of them, the share is computed in `f64`.
pub(crate) fn inputs_text(
    counts: &store::VersionCounts,
    days: i64,
    version: u32,
    skipped: u64,
) -> Option<String> {
    if counts.older == 0 && counts.kept == 0 {
        return None;
    }
    let total = counts.current as f64 + counts.older as f64 + counts.kept as f64;
    let pct = (counts.current as f64 / total * 100.0).floor();
    // The share's words and the relabel's clause are the ones the window reads back (item 577, BC-3526).
    let mut line = format!(
        "  {}",
        perfy_wire::advice::relabel_share_line(pct, days, version, counts.older > 0)
    );
    if skipped > 0 {
        line.push_str(&format!(
            "; {skipped} block(s) of them are skipped until the service restarts (their relabel kept failing; the \
             service log names them)"
        ));
    }
    // Kept (item 613, BC-3864): the block's labels could not be redone, whatever the cause: no stored tick, stored input
    // that does not decode (a process block, item 513; the samples of a series, item 528), a label block too large to
    // replay or to rewrite (item 613), or a classifier that panicked. The measurements may be intact (the Measurements
    // page still shows them), so the line names no cause. Nor does it point to the service log (613-correctness-1,
    // BC-3866): `relabel_worker::failed` writes the cause once, when the block is recorded as kept, under the logger's
    // rate limit of 20 records per key and minute, and the log keeps at most 14 daily files, while the line counts the
    // kept seconds of the last 30 days.
    if counts.kept > 0 {
        line.push_str(&format!(
            "; {} s keep the labels of an older version (Perfy could not redo them)",
            counts.kept
        ));
    }
    line.push('\n');
    Some(line)
}

#[cfg(test)]
#[path = "relabel_tests.rs"]
pub(crate) mod tests;
