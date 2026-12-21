//! Offline recompute (docs/design/analytics.md §3.1, §11.3, §12; M6b): rebuilds the classifier input of stored
//! seconds from the store and runs the label engine over it, as the online classifier did.
//!
//! The same rules as online: the series bound are the stored series of the range (outside the `labels`
//! group), mapped by `perfy_analyze::mapper` from their stored values; process rows come in their stored form
//! (an IDLE second thinned away has none), and the seconds of a process block of the analysed group that does not
//! decode, stored or moved to quarantine, are left out, as unknown ([`NotRead`], L3, BC-977); slow-group samples
//! enter the mapper's slow window in tick order;
//! inventory snapshots apply by the label engine's rule (the last one taken before the range, then those taken
//! within it). A recompute from the first stored second of a run gives the stored labels exactly; one that
//! starts later warms the classifier up from its own start (Explain reads at least [`WARM_UP_SECONDS`]
//! before the explained second). A CPU_ALL run under way when the range starts has its first seconds before it:
//! its reference clock comes from the stored labels (`label.clock.reference`, N3C-F01), which hold the value
//! the online classifier used.
//!
//! [`InputStream`] reads the same inputs slice by slice, the mapper carried from one slice to the next, so that
//! a long range (the relabel's replay of a day, RELABEL) never holds more than one slice of values; [`read`] is
//! one slice over the whole range.

use crate::analytics::ANALYSED_GROUP;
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
use perfy_store::quarantine::{CorruptRow, Origin};
use perfy_store::reader::RawRead;
use perfy_store::seal::{BLOCK_DAY_US, block_span_us};
use perfy_store::view::StoreView;
use std::collections::{BTreeMap, HashMap, HashSet};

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
    /// The ticks (µs) with a stored label (`label.version`), which Explain's recompute steps by the relabel's rule
    /// (`label_feed`); `None` without the series: every second is stepped.
    pub labelled: Option<HashSet<i64>>,
    /// The stored seconds left out of `inputs` because the process block that holds them was not read, one entry per
    /// such block, in time order ([`InputStream::next`]).
    pub not_read: Vec<NotRead>,
    /// The ticks (µs) of those seconds, at most one per second of the range, as `inputs` ([`Stored::not_read_at`]).
    pub left_out: HashSet<i64>,
    /// The inventory snapshots the read of the facts left out ([`Facts::left_out`]), which Explain names.
    pub facts_left_out: FactsLeftOut,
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

/// Stored seconds of the analysed group that a recompute leaves out (L3, BC-977, item 513): those of one process
/// block of the group whose rows are unknown ([`UnreadBlock`]). They get no input, never one without process rows:
/// the relabel keeps their labels (a second of an older version without inputs) and Explain names them as not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotRead {
    /// The start of the process block.
    pub block: Timestamp,
    pub cause: Unread,
    /// The first and the last second left out: every stored second between them is left out too.
    pub first: Timestamp,
    pub last: Timestamp,
    /// The stored seconds left out.
    pub seconds: u64,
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
    let quarantined = view
        .quarantined(Origin::ProcBlock, lower, to)
        .map_err(ctx("quarantined process rows"))?;
    if corrupt.is_empty() && quarantined.is_empty() {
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
    let mut out: Vec<UnreadBlock> = corrupt
        .iter()
        .filter(|c| stored.iter().any(|b| b.id == c.id))
        .map(|c| block(c.ts, Unread::Undecodable(c.reason.clone())))
        .collect();
    out.extend(
        quarantined
            .into_iter()
            .filter(|q| q.ts.micros().saturating_add(span) > from.micros())
            .filter(|q| !stored.iter().any(|b| b.block_start == q.ts.micros()))
            .map(|q| block(q.ts, Unread::Quarantined(q.reason))),
    );
    out.sort_by_key(|b| b.start);
    // Two quarantined blocks at one start (groups the quarantine does not tell apart): one block of seconds.
    out.dedup_by_key(|b| b.start);
    Ok(out)
}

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

/// The CPU_ALL reference clock stored with the labels of `[from, to)` (`label.clock.reference` of the layout's
/// package), MHz by tick (µs), and the first tick (µs) from which the series exists. Labels from that tick on that
/// have no value in the map were written without a reference; labels before it, or all labels without the series
/// (older builds), say nothing about it (N3C-F01, N3K-F01).
fn stored_references(
    view: &StoreView,
    entries: &[SeriesEntry],
    from: Timestamp,
    to: Timestamp,
) -> Result<(HashMap<i64, f64>, Option<i64>), String> {
    let mut out = HashMap::new();
    let mut since: Option<i64> = None;
    for e in entries {
        if let Some(first) = e.first_ts {
            since = Some(since.map_or(first.micros(), |s| s.min(first.micros())));
        }
        for p in view
            .read_series(e.id, from, to)
            .map_err(ctx("reference clock"))?
            .points
        {
            if let Some(mhz) = perfy_analyze::signals::clock_mhz(p.usable().map(|hz| hz / 1e6)) {
                out.insert(p.ts.micros(), mhz);
            }
        }
    }
    Ok((out, since))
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

/// The stored inputs of a range, read slice by slice in time order ([`InputStream::next`]): the same inputs as
/// one [`read`] over the whole range, the mapper and the slow samples not fed yet carried from one slice to the
/// next.
pub struct InputStream {
    layout: Layout,
    /// The series the mapper reads: id, group and period (µs), in catalogue order.
    reads: Vec<(SeriesId, GroupId, i64)>,
    periods: HashMap<GroupId, i64>,
    mapper: Mapper,
    /// Slow-group values read but not fed yet (their tick is after the last second of the slice).
    slow: BTreeMap<(i64, u16), Values>,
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
    /// The seconds the slices read so far left out, in time order ([`InputStream::next`]): one entry per process
    /// block of the analysed group whose rows are unknown, so at most one per block of the range the stream reads (14
    /// for the relabel's longest replay of 1 h + 1 day + 24 h over 4 h blocks).
    not_read: Vec<NotRead>,
    /// The ticks (µs) of those seconds, kept only when [`InputStream::keep_left_out`] asked for them: at most one per
    /// second the stream reads.
    left_out: Option<HashSet<i64>>,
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
        let reads = entries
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
                periods,
                slow: BTreeMap::new(),
                next: from,
                first: true,
                references,
                idle_labels,
                version_labels,
                kept: None,
                not_read: Vec::new(),
                left_out: None,
            },
            facts,
        ))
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

    /// The ticks (µs) of `[from, to)` with a stored label; `None` without the `label.version` series.
    pub fn labelled(
        &mut self,
        view: &StoreView,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Option<HashSet<i64>>, String> {
        let Some(id) = self.version_labels else {
            return Ok(None);
        };
        Ok(Some(
            self.read_series(view, id, from, to)
                .map_err(ctx("stored label versions"))?
                .points
                .iter()
                .map(|p| p.ts.micros())
                .collect(),
        ))
    }

    /// The inputs of the stored seconds of the analysed group in `[position, to)`, in tick order. A second of a
    /// process block of the analysed group that does not decode, stored or moved to quarantine, gets no input (L3,
    /// BC-977, item 513; [`undecodable_blocks`]): its process rows are unknown, and an input without them would read
    /// as a second without processes. The replay steps over it as over a gap, and the stream records it
    /// ([`NotRead`]; [`read`] passes them on to Explain); its stored samples still count for the sources Explain names
    /// missing (`Mapper::note_flagged`, item 116).
    pub fn next(&mut self, view: &StoreView, to: Timestamp) -> Result<Vec<SecondInput>, String> {
        let from = self.next;
        if to <= from {
            return Ok(Vec::new());
        }
        // Values by tick of the analysed group.
        let mut fast: BTreeMap<i64, Values> = BTreeMap::new();
        for k in 0..self.reads.len() {
            let Some(&(id, group, period)) = self.reads.get(k) else {
                break;
            };
            // Slow samples are used up to three periods after their tick.
            let start = if group == ANALYSED_GROUP || !self.first {
                from
            } else {
                Timestamp::from_micros(from.micros().saturating_sub(period.saturating_mul(3)))
            };
            let read = self
                .read_series(view, id, start, to)
                .map_err(ctx("series"))?;
            for p in read.points {
                if group == ANALYSED_GROUP {
                    let second = fast.entry(p.ts.micros()).or_default();
                    // Item 309 (DEC-223): a tick without a sample of the series (an invalid sample without a flag) is
                    // left out, as the live path leaves it out (`Online::analysed_values`): the mapper holds a
                    // written-once series' last value through it.
                    if p.value.is_some() || !p.flags.is_empty() {
                        second.push((id, p.usable(), p.flags));
                    }
                } else if period > 1_000_000 {
                    self.slow
                        .entry((p.ts.micros(), group.0))
                        .or_default()
                        .push((id, p.usable(), p.flags));
                }
            }
        }
        let procs = view.read_procs(from, to).map_err(ctx("process rows"))?;
        let unread = undecodable_blocks(view, &procs.corrupt, from, to)?;
        let rows = analysed_seconds(view, &procs)?;
        let thinned = self.thinned_seconds(view, from, to)?;
        let (references, references_since) = match &self.references {
            Some(entries) => stored_references(view, entries, from, to)?,
            None => (HashMap::new(), None),
        };
        // Replay the mapper in tick order, the slow frames first up to each second.
        let mut inputs = Vec::with_capacity(fast.len());
        for (t, samples) in fast {
            // Also up to a second left out (513-robustness-2): the mapper keeps the last `SLOW_KEPT` of each series,
            // so the stream holds no more than one slice of slow values over a block that is not read, and the
            // mapper's state at the next second read is the same.
            while let Some(entry) = self.slow.first_entry()
                && entry.key().0 <= t
            {
                let ((st, g), values) = entry.remove_entry();
                let period = self.periods.get(&GroupId(g)).copied().unwrap_or(1_000_000);
                self.mapper
                    .slow_flagged(Timestamp::from_micros(st), period, &values);
            }
            if let Some(block) = unread
                .iter()
                .find(|b| t >= b.start.micros() && t < b.end.micros())
            {
                // Item 116 (116-correctness-3): the second's readings are stored and decode; they count for Explain's
                // missing sources, which say "no usable reading in the last 300 s" of the stored data.
                self.mapper
                    .note_flagged(Timestamp::from_micros(t), &samples);
                self.leave_out(block, Timestamp::from_micros(t));
                continue;
            }
            let mut input = self
                .mapper
                .map_flagged(Timestamp::from_micros(t), &samples)
                .with(rows.get(&t));
            input.processes_thinned = !rows.contains_key(&t) && thinned.contains(&t);
            input.cpu.stored_reference_mhz = references_since
                .filter(|since| t >= *since)
                .map(|_| references.get(&t).copied());
            inputs.push(input);
        }
        self.next = to;
        self.first = false;
        Ok(inputs)
    }

    /// Records the second `t` of the process block `block`, whose rows are unknown, as left out. Seconds come in time
    /// order and the blocks of one group do not overlap, so a block's seconds extend the last entry.
    fn leave_out(&mut self, block: &UnreadBlock, t: Timestamp) {
        if let Some(ticks) = &mut self.left_out {
            ticks.insert(t.micros());
        }
        match self.not_read.last_mut() {
            Some(n) if n.block == block.start => {
                n.last = t;
                n.seconds = n.seconds.saturating_add(1);
            }
            _ => self.not_read.push(NotRead {
                block: block.start,
                cause: block.cause.clone(),
                first: t,
                last: t,
                seconds: 1,
            }),
        }
    }

    /// The ticks (µs) of `[from, to)` off the IDLE process grid whose stored label is IDLE with a confidence above 0:
    /// the online gate judged them IDLE and the store thinned their process rows (`SecondInput::processes_thinned`,
    /// RND-SR-01). A stall second has no stored label, and one an older build stored as IDLE at confidence 0 (before
    /// LV-03) is no such second.
    fn thinned_seconds(
        &mut self,
        view: &StoreView,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<HashSet<i64>, String> {
        let (Some(state), Some(confidence)) = self.idle_labels else {
            return Ok(HashSet::new());
        };
        let idle = f64::from(perfy_analyze::label::State::Idle.code());
        let off_grid = |t: i64| t.rem_euclid(perfy_analyze::pipeline::PROCESS_IDLE_GRID_US) != 0;
        let idle_ticks: HashSet<i64> = self
            .read_series(view, state, from, to)
            .map_err(ctx("stored label states"))?
            .points
            .into_iter()
            .filter(|p| p.usable() == Some(idle) && off_grid(p.ts.micros()))
            .map(|p| p.ts.micros())
            .collect();
        if idle_ticks.is_empty() {
            return Ok(idle_ticks);
        }
        Ok(self
            .read_series(view, confidence, from, to)
            .map_err(ctx("stored label confidences"))?
            .points
            .into_iter()
            .filter(|p| p.usable().is_some_and(|c| c > 0.0) && idle_ticks.contains(&p.ts.micros()))
            .map(|p| p.ts.micros())
            .collect())
    }
}

/// Reads the stored input of `[from, to)`.
pub fn read(view: &StoreView, from: Timestamp, to: Timestamp) -> Result<Stored, String> {
    let (mut stream, facts) = InputStream::open(view, from, to, to, References::Read)?;
    stream.keep_left_out();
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
    })
}

impl Stored {
    /// The same data classified with `cfg` (the configuration the collector runs with).
    pub fn with_config(mut self, cfg: ClassifierConfig) -> Stored {
        self.cfg = cfg;
        self
    }

    /// The block whose rows are unknown that left the stored second `at` out of `inputs` (L3, BC-977, item 513);
    /// `None` for a second that was read, and for one that is not stored, also between two left-out seconds
    /// (513-correctness-2: a gap there is no data, not data that was not read).
    pub fn not_read_at(&self, at: Timestamp) -> Option<&NotRead> {
        if !self.left_out.contains(&at.micros()) {
            return None;
        }
        self.not_read.iter().find(|n| n.first <= at && at <= n.last)
    }

    fn engine(&self) -> LabelEngine {
        let mut engine =
            LabelEngine::new(self.layout.clone(), self.facts.clone(), self.cfg.clone());
        for (at, f) in &self.snapshots {
            engine.snapshot(*at, f.clone());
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
    /// look-ahead; `at` itself is stepped whether or not it has a stored label.
    pub fn explain(&self, at: Timestamp) -> Option<Explanation> {
        if !self.inputs.iter().any(|i| i.t == at) {
            return None;
        }
        let mut engine = self.engine();
        let mut feed = crate::label_feed::LabelFeed::new();
        let mut fed = Vec::new();
        let mut warm = Vec::new();
        let mut out = Vec::new();
        for i in &self.inputs {
            let labelled = i.t == at
                || !perfy_analyze::pipeline::judged(i)
                || self
                    .labelled
                    .as_ref()
                    .is_none_or(|s| s.contains(&i.t.micros()));
            feed.take(i.clone(), labelled, &mut fed);
            if let Some(e) = explain_fed(&mut engine, &mut fed, at, &mut warm, &mut out) {
                return Some(e);
            }
        }
        feed.end(&mut fed);
        if let Some(e) = explain_fed(&mut engine, &mut fed, at, &mut warm, &mut out) {
            return Some(e);
        }
        engine.flush_explained(&mut out);
        out.into_iter().find(|e| e.label.t == at)
    }
}

/// Steps the seconds `fed` (a second is settled by its own push or a later one, so the pushes before `at` need no
/// trace); returns the trace of `at` once it is settled.
fn explain_fed(
    engine: &mut LabelEngine,
    fed: &mut Vec<crate::label_feed::Fed>,
    at: Timestamp,
    warm: &mut Vec<perfy_analyze::pipeline::Settled>,
    out: &mut Vec<Explanation>,
) -> Option<Explanation> {
    for f in fed.drain(..) {
        if f.input.t < at {
            engine.push(f.input, warm);
            warm.clear();
            continue;
        }
        engine.push_explained(f.input, out);
        if let Some(found) = out.iter().position(|e| e.label.t == at) {
            return Some(out.swap_remove(found));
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
