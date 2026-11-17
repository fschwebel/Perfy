//! The open block: the samples of the current block held in memory, per sample group (one tick column) and
//! per series (one sample per tick of its group), plus the part not yet written to a stage row.
//!
//! Frames arrive with SI values; each value is quantized with its series' resolution (out-of-range values
//! are clamped and flagged CLAMPED, non-finite ones become invalid). A frame is applied entirely or not at
//! all. Ticks must be strictly increasing per group: a frame whose tick is not after the group's last tick
//! is dropped and counted (clock steps are handled before the writer, M1a.17). A series that first appears
//! in the middle of a block gets invalid samples for the earlier ticks; a series missing from a frame gets
//! an invalid sample for that tick.
//!
//! Process data (M1b.20): a group's ticks may carry the stored process rows of that tick
//! ([`crate::procs::ProcTick`]), attached right after the frame of the tick; they are staged, restored,
//! sealed and removed with their ticks.
//!
//! Memory (V5): each column is a [`PackedColumn`] (about 1-2 bytes per sample instead of 24), staged process
//! ticks are packed ([`OpenProcs`], about 10-15 bytes per row instead of 104), and the memory of sealed ticks
//! is released when they are removed ([`OpenBlock::take_front`]).
//!
//! A clone shares the packed data (V5.10): full intervals of a column and packed process segments are held
//! through an `Arc`, so a clone costs the ticks, the open intervals and the unpacked process tail (well under
//! 1 MB for a 4 h block of a few hundred series) instead of the block ([`OpenBlock::shared_bytes`]).

use crate::bytes::DecodeError;
use crate::chunk::ChunkSample;
use crate::open_column::PackedColumn;
use crate::open_procs::OpenProcs;
use crate::procs::ProcTick;
use crate::stage::{StageGroup, StageSeries, decode_stage};
use perfy_model::frame::{GroupFrame, GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::{Quantized, Resolution};
use std::collections::{BTreeMap, HashMap};
use std::fmt;

/// What the open block needs to know about a registered series.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesInfo {
    pub group: GroupId,
    pub resolution: Resolution,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockError {
    /// The frame names a series that was not registered.
    UnknownSeries(SeriesId),
    /// The frame names a series of another sample group.
    WrongGroup(SeriesId),
    /// Restored ticks do not come after the group's ticks already in the block.
    TicksNotIncreasing(GroupId),
    /// Process rows for a tick that is not the group's last tick, or a second time for the same tick.
    ProcessTick(GroupId),
    /// A restored series does not hold one sample per tick of its group, or comes twice or out of id order.
    MisalignedSeries(SeriesId),
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlockError::UnknownSeries(s) => write!(f, "series {} is not registered", s.0),
            BlockError::WrongGroup(s) => write!(f, "series {} belongs to another group", s.0),
            BlockError::TicksNotIncreasing(g) => {
                write!(
                    f,
                    "restored ticks of group {} are not after the open block",
                    g.0
                )
            }
            BlockError::MisalignedSeries(s) => write!(
                f,
                "restored series {} is not aligned with the ticks of its group",
                s.0
            ),
            BlockError::ProcessTick(g) => {
                write!(
                    f,
                    "process rows of group {} do not belong to its last tick",
                    g.0
                )
            }
        }
    }
}

impl std::error::Error for BlockError {}

#[derive(Debug, Clone, Default)]
struct GroupState {
    ticks: Vec<Timestamp>,
    columns: OpenColumns,
    /// Ticks already written to a stage row.
    staged: usize,
    /// Process data of some of the ticks, in tick order (staged ones packed).
    procs: OpenProcs,
}

impl GroupState {
    /// The index of the first tick after `since` or not yet staged.
    fn first_since(&self, since: Timestamp) -> usize {
        self.ticks.partition_point(|t| *t <= since).min(self.staged)
    }
}

/// The stored form of a frame's sample at a series' resolution: an out-of-range value is clamped and flagged
/// CLAMPED, a non-finite one is invalid and flagged IMPLAUSIBLE (DEC-125: nonsense, not a failed read), a missing
/// one is invalid with its flags. The relabel (RELABEL) stores its labels the same way.
pub fn quantize_sample(
    resolution: Resolution,
    value: Option<f64>,
    flags: SampleFlags,
) -> ChunkSample {
    match value.map(|v| resolution.quantize(v)) {
        Some(Quantized::Value(q)) => ChunkSample {
            value: Some(q),
            flags,
        },
        Some(Quantized::Clamped(q)) => ChunkSample {
            value: Some(q),
            flags: flags.with(SampleFlags::CLAMPED),
        },
        Some(Quantized::Invalid) => ChunkSample {
            value: None,
            flags: flags.with(SampleFlags::IMPLAUSIBLE),
        },
        None => ChunkSample { value: None, flags },
    }
}

/// Series columns by series id, one sample per tick (the decoded form sealing and compaction encode).
pub type Columns = BTreeMap<SeriesId, Vec<ChunkSample>>;

/// The series columns of one group in the open block, by series id.
pub type OpenColumns = BTreeMap<SeriesId, PackedColumn>;

const INVALID: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

#[derive(Debug, Clone, Default)]
pub struct OpenBlock {
    series: HashMap<SeriesId, SeriesInfo>,
    groups: BTreeMap<GroupId, GroupState>,
    dropped: u64,
}

impl OpenBlock {
    pub fn new() -> OpenBlock {
        OpenBlock::default()
    }

    /// Makes a series known (its group and resolution).
    pub fn register(&mut self, id: SeriesId, info: SeriesInfo) {
        self.series.insert(id, info);
    }

    /// Applies one frame. Returns `Ok(false)` if the frame was dropped because its tick is not after the
    /// group's last tick.
    pub fn push(&mut self, frame: &GroupFrame) -> Result<bool, BlockError> {
        let mut quantized = Vec::with_capacity(frame.samples.len());
        for (id, sample) in &frame.samples {
            let info = self.series.get(id).ok_or(BlockError::UnknownSeries(*id))?;
            if info.group != frame.group {
                return Err(BlockError::WrongGroup(*id));
            }
            quantized.push((
                *id,
                quantize_sample(info.resolution, sample.value, sample.flags),
            ));
        }
        let group = self.groups.entry(frame.group).or_default();
        if group.ticks.last().is_some_and(|last| *last >= frame.tick) {
            self.dropped += 1;
            return Ok(false);
        }
        // By series id; a series given twice keeps its last sample.
        quantized.sort_by_key(|(id, _)| *id);
        let mut samples: Vec<(SeriesId, ChunkSample)> = Vec::with_capacity(quantized.len());
        for (id, sample) in quantized {
            match samples.last_mut() {
                Some(last) if last.0 == id => last.1 = sample,
                _ => samples.push((id, sample)),
            }
        }
        let earlier = group.ticks.len();
        group.ticks.push(frame.tick);
        for (id, column) in group.columns.iter_mut() {
            let sample = samples
                .binary_search_by_key(id, |(sid, _)| *sid)
                .map_or(INVALID, |k| samples[k].1);
            column.push(sample);
        }
        for (id, sample) in samples {
            group.columns.entry(id).or_insert_with(|| {
                let mut column = PackedColumn::unset(earlier);
                column.push(sample);
                column
            });
        }
        Ok(true)
    }

    /// Attaches the process rows of the group's last tick (call right after [`OpenBlock::push`] accepted
    /// its frame).
    pub fn attach_procs(&mut self, group: GroupId, procs: ProcTick) -> Result<(), BlockError> {
        let g = self
            .groups
            .get_mut(&group)
            .ok_or(BlockError::ProcessTick(group))?;
        let last = g.ticks.last().copied();
        if last != Some(procs.tick) || g.procs.last_tick().is_some_and(|t| t >= procs.tick) {
            return Err(BlockError::ProcessTick(group));
        }
        g.procs.push(procs);
        Ok(())
    }

    /// The process ticks of a group in `[from, to)`, in tick order (an error: a packed segment does not
    /// decode).
    pub fn procs(
        &self,
        group: GroupId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Vec<ProcTick>, DecodeError> {
        self.groups
            .get(&group)
            .map_or_else(|| Ok(Vec::new()), |g| g.procs.range(from, to))
    }

    /// The process ticks of a group in `[from, to)`, walked one packed segment at a time (`None`: the block
    /// holds no tick of the group).
    pub fn proc_range(
        &self,
        group: GroupId,
        from: Timestamp,
        to: Timestamp,
    ) -> Option<crate::open_procs::ProcRange<'_>> {
        Some(self.groups.get(&group)?.procs.between(from, to))
    }

    /// Calls `f` with every process tick of a group, in tick order (one packed segment decoded at a time;
    /// an error: a packed segment does not decode).
    pub fn for_each_proc(
        &self,
        group: GroupId,
        f: impl FnMut(&ProcTick),
    ) -> Result<(), DecodeError> {
        match self.groups.get(&group) {
            Some(g) => g.procs.for_each(f),
            None => Ok(()),
        }
    }

    /// The first process tick of a group.
    pub fn first_proc_tick(&self, group: GroupId) -> Option<Timestamp> {
        self.groups.get(&group)?.procs.first_tick()
    }

    /// Process rows not yet staged (a tick without rows counts as one).
    pub fn pending_proc_rows(&self) -> usize {
        self.groups
            .values()
            .flat_map(|g| g.procs.pending().iter())
            .map(|p| p.rows.len().max(1))
            .sum()
    }

    /// Frames dropped because their tick was not after the group's last tick.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The samples not yet written to a stage row, in stage-blob form.
    pub fn pending(&self) -> Vec<StageGroup> {
        self.groups
            .iter()
            .filter(|(_, g)| g.ticks.len() > g.staged)
            .map(|(id, g)| StageGroup {
                group: *id,
                ticks: g.ticks[g.staged..].to_vec(),
                series: g
                    .columns
                    .iter()
                    .map(|(sid, column)| StageSeries {
                        id: *sid,
                        samples: column.range_vec(g.staged, column.len()),
                    })
                    .collect(),
                procs: g.procs.pending().to_vec(),
            })
            .collect()
    }

    /// Number of samples (ticks times series) not yet staged.
    pub fn pending_samples(&self) -> usize {
        self.groups
            .values()
            .map(|g| (g.ticks.len() - g.staged) * g.columns.len().max(1))
            .sum()
    }

    /// Number of ticks of a group not yet staged.
    pub fn pending_ticks(&self, id: GroupId) -> usize {
        self.groups.get(&id).map_or(0, |g| g.ticks.len() - g.staged)
    }

    /// Number of samples (ticks times series) of the ticks after `since` or not yet staged: what the writer took
    /// in since an episode of failing commits began at `since`, staged or not (BC-790).
    pub fn samples_since(&self, since: Timestamp) -> usize {
        self.groups
            .values()
            .map(|g| {
                let held = g.ticks.len() - g.first_since(since);
                held.saturating_mul(g.columns.len().max(1))
            })
            .fold(0, usize::saturating_add)
    }

    /// Number of ticks of a group after `since` or not yet staged.
    pub fn ticks_since(&self, id: GroupId, since: Timestamp) -> usize {
        self.groups
            .get(&id)
            .map_or(0, |g| g.ticks.len() - g.first_since(since))
    }

    /// Process rows (a tick without rows counts as one) of the ticks after `since` or not yet staged, counted
    /// without a decode (a packed segment that ends after `since` counts whole).
    pub fn proc_rows_since(&self, since: Timestamp) -> usize {
        self.groups
            .values()
            .map(|g| g.procs.rows_since(since))
            .fold(0, usize::saturating_add)
    }

    /// Marks everything returned by [`OpenBlock::pending`] as staged.
    pub fn mark_staged(&mut self) {
        for g in self.groups.values_mut() {
            g.staged = g.ticks.len();
            g.procs.mark_staged();
            for column in g.columns.values_mut() {
                column.mark_tail();
            }
        }
    }

    /// Restores samples that are already committed in stage rows (crash recovery): they are appended
    /// exactly as stored and count as staged. Applied entirely or not at all: the shape is checked here
    /// rather than left to the stage decoder (CR-R5-F02, BC-153), so ticks must increase (after the block's
    /// and after an earlier group of the same call), and each series must hold one sample per tick and come
    /// once, in id order.
    pub fn restore(&mut self, groups: &[StageGroup]) -> Result<(), BlockError> {
        let mut last_ticks: BTreeMap<GroupId, Timestamp> = BTreeMap::new();
        for g in groups {
            let mut previous: Option<SeriesId> = None;
            for s in &g.series {
                let info = self
                    .series
                    .get(&s.id)
                    .ok_or(BlockError::UnknownSeries(s.id))?;
                if info.group != g.group {
                    return Err(BlockError::WrongGroup(s.id));
                }
                if s.samples.len() != g.ticks.len() || previous.is_some_and(|p| p >= s.id) {
                    return Err(BlockError::MisalignedSeries(s.id));
                }
                previous = Some(s.id);
            }
            let last = last_ticks.get(&g.group).copied().or_else(|| {
                self.groups
                    .get(&g.group)
                    .and_then(|state| state.ticks.last().copied())
            });
            if g.ticks.windows(2).any(|w| w[0] >= w[1])
                || g.ticks
                    .first()
                    .zip(last)
                    .is_some_and(|(first, last)| last >= *first)
            {
                return Err(BlockError::TicksNotIncreasing(g.group));
            }
            if let Some(l) = g.ticks.last() {
                last_ticks.insert(g.group, *l);
            }
            if g.procs
                .iter()
                .any(|p| g.ticks.binary_search(&p.tick).is_err())
                || g.procs.windows(2).any(|w| w[0].tick >= w[1].tick)
            {
                return Err(BlockError::ProcessTick(g.group));
            }
        }
        for g in groups {
            let state = self.groups.entry(g.group).or_default();
            let before = state.ticks.len();
            let n = g.ticks.len();
            state.ticks.extend_from_slice(&g.ticks);
            for s in &g.series {
                let column = state
                    .columns
                    .entry(s.id)
                    .or_insert_with(|| PackedColumn::unset(before));
                // One sample per tick of the group (checked above).
                column.extend(s.samples.iter().copied());
            }
            for column in state.columns.values_mut() {
                column.extend_unset((before + n).saturating_sub(column.len()));
                column.mark_tail();
            }
            state.staged = state.ticks.len();
            state.procs.restore(&g.procs);
        }
        Ok(())
    }

    /// Replays one committed stage row (crash recovery, or a reader rebuilding the writer's open block):
    /// each group's ticks before its sealed-until mark are skipped, the rest is restored all or nothing.
    /// `sealed_until` gives a group's mark (`None`: the group is not registered, which refuses the row).
    /// Returns the last tick of each group in the row, or why the row cannot be replayed.
    pub fn replay_stage_row(
        &mut self,
        blob: &[u8],
        sealed_until: impl Fn(GroupId) -> Option<Option<Timestamp>>,
    ) -> Result<Vec<(GroupId, Timestamp)>, String> {
        let groups = decode_stage(blob).map_err(|e| e.to_string())?;
        let mut kept = Vec::with_capacity(groups.len());
        for g in &groups {
            let mark = sealed_until(g.group)
                .ok_or_else(|| format!("sample group {} is not registered", g.group.0))?;
            if let Some(rest) = unsealed_part(g, mark) {
                kept.push(rest);
            }
        }
        self.restore(&kept).map_err(|e| e.to_string())?;
        Ok(last_ticks(&groups))
    }

    /// The ticks and series columns of one group (for queries over the open window and for sealing).
    pub fn group(&self, id: GroupId) -> Option<(&[Timestamp], &OpenColumns)> {
        self.groups
            .get(&id)
            .map(|g| (g.ticks.as_slice(), &g.columns))
    }

    /// The groups that hold at least one tick.
    pub fn group_ids(&self) -> Vec<GroupId> {
        self.groups
            .iter()
            .filter(|(_, g)| !g.ticks.is_empty())
            .map(|(id, _)| *id)
            .collect()
    }

    /// The first and the last tick of a group in the block.
    pub fn tick_range(&self, id: GroupId) -> Option<(Timestamp, Timestamp)> {
        let g = self.groups.get(&id)?;
        Some((*g.ticks.first()?, *g.ticks.last()?))
    }

    /// The first pending tick and the last pending tick over every group (`None`: nothing pending).
    pub fn pending_span(&self) -> Option<(Timestamp, Timestamp)> {
        self.groups
            .values()
            .filter_map(|g| Some((*g.ticks.get(g.staged)?, *g.ticks.last()?)))
            .reduce(|(a0, a1), (b0, b1)| (a0.min(b0), a1.max(b1)))
    }

    /// Removes the first `n` ticks of a group and their samples (they were sealed) and releases their
    /// memory. Removed ticks no longer count as pending: the seal made them durable. Columns left with only
    /// invalid, unflagged samples are dropped; a series that reappears is back-filled as usual.
    pub fn take_front(&mut self, id: GroupId, n: usize) {
        let Some(g) = self.groups.get_mut(&id) else {
            return;
        };
        let n = n.min(g.ticks.len());
        let last = n.checked_sub(1).and_then(|i| g.ticks.get(i)).copied();
        g.ticks.drain(..n);
        g.ticks.shrink_to_fit();
        for column in g.columns.values_mut() {
            *column = column.without_front(n);
        }
        g.columns.retain(|_, column| column.any_set());
        g.staged = g.staged.saturating_sub(n);
        if let Some(last) = last {
            g.procs.remove_through(last);
        }
    }

    /// Bytes the block holds on the heap for its ticks, columns and process rows (capacities; the nodes of
    /// the maps are left out).
    pub fn heap_bytes(&self) -> usize {
        self.groups
            .values()
            .map(|g| {
                g.ticks.capacity() * std::mem::size_of::<Timestamp>()
                    + g.columns
                        .values()
                        .map(PackedColumn::heap_bytes)
                        .sum::<usize>()
                    + g.procs.heap_bytes()
            })
            .sum()
    }

    /// The part of [`OpenBlock::heap_bytes`] that the block's clones share (the full intervals of its
    /// columns and its packed process segments).
    pub fn shared_bytes(&self) -> usize {
        self.groups
            .values()
            .map(|g| {
                g.columns
                    .values()
                    .map(PackedColumn::shared_bytes)
                    .sum::<usize>()
                    + g.procs.shared_bytes()
            })
            .sum()
    }

    /// Test seam (CR-R5-F01): corrupts the first packed process segment of a group
    /// ([`OpenProcs::corrupt_first_segment`]).
    #[cfg(test)]
    pub(crate) fn corrupt_packed_procs(&mut self, group: GroupId) -> bool {
        self.groups
            .get_mut(&group)
            .is_some_and(|g| g.procs.corrupt_first_segment())
    }
}

/// The last tick of each group in a stage row.
pub(crate) fn last_ticks(groups: &[StageGroup]) -> Vec<(GroupId, Timestamp)> {
    groups
        .iter()
        .filter_map(|g| Some((g.group, *g.ticks.last()?)))
        .collect()
}

/// The ticks of a stage group at or after the sealed-until mark (`None`: nothing left).
fn unsealed_part(g: &StageGroup, sealed_until: Option<Timestamp>) -> Option<StageGroup> {
    let skip = sealed_until.map_or(0, |s| g.ticks.partition_point(|t| *t < s));
    if skip == g.ticks.len() {
        return None;
    }
    Some(StageGroup {
        group: g.group,
        ticks: g.ticks[skip..].to_vec(),
        series: g
            .series
            .iter()
            .map(|s| StageSeries {
                id: s.id,
                samples: s.samples.get(skip..).unwrap_or_default().to_vec(),
            })
            .collect(),
        procs: g
            .procs
            .iter()
            .filter(|p| sealed_until.is_none_or(|s| p.tick >= s))
            .cloned()
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::frame::Sample;

    fn info(group: u16, lsb: f64) -> SeriesInfo {
        SeriesInfo {
            group: GroupId(group),
            resolution: Resolution::new(lsb).expect("resolution"),
        }
    }

    fn frame(group: u16, tick: i64, samples: &[(u32, Option<f64>)]) -> GroupFrame {
        GroupFrame {
            group: GroupId(group),
            tick: Timestamp::from_micros(tick),
            samples: samples
                .iter()
                .map(|(id, v)| {
                    (
                        SeriesId(*id),
                        Sample {
                            value: *v,
                            flags: SampleFlags::NONE,
                        },
                    )
                })
                .collect(),
        }
    }

    fn block() -> OpenBlock {
        let mut b = OpenBlock::new();
        b.register(SeriesId(1), info(1, 0.1));
        b.register(SeriesId(2), info(1, 1.0));
        b.register(SeriesId(3), info(2, 1.0));
        b
    }

    #[test]
    fn values_are_quantized_and_columns_stay_aligned() {
        let mut b = block();
        assert!(
            b.push(&frame(1, 1_000_000, &[(1, Some(42.04))]))
                .expect("first")
        );
        assert!(
            b.push(&frame(1, 2_000_000, &[(1, Some(f64::NAN)), (2, Some(7.4))]))
                .expect("second")
        );
        let (ticks, columns) = b.group(GroupId(1)).expect("group");
        assert_eq!(ticks.len(), 2);
        assert_eq!(
            columns[&SeriesId(1)]
                .iter()
                .map(|s| s.value)
                .collect::<Vec<_>>(),
            [Some(420), None]
        );
        // Series 2 appeared at the second tick: invalid before.
        assert_eq!(
            columns[&SeriesId(2)]
                .iter()
                .map(|s| s.value)
                .collect::<Vec<_>>(),
            [None, Some(7)]
        );
        assert!(
            b.push(&frame(1, 3_000_000, &[(2, Some(1e300))]))
                .expect("third")
        );
        let (_, columns) = b.group(GroupId(1)).expect("group");
        assert!(
            columns[&SeriesId(2)]
                .get(2)
                .expect("third")
                .flags
                .contains(SampleFlags::CLAMPED)
        );
        assert_eq!(
            columns[&SeriesId(1)].get(2).expect("third").value,
            None,
            "missing from the frame"
        );
        assert_eq!(
            columns[&SeriesId(1)].get(1).expect("second").flags,
            SampleFlags::IMPLAUSIBLE,
            "a NaN is nonsense, not a failed read"
        );
    }

    /// DEC-125: an IMPLAUSIBLE sample keeps its value and its flag in the open block.
    #[test]
    fn implausible_samples_keep_their_value_and_flag() {
        let mut b = block();
        let mut f = frame(1, 1_000_000, &[(1, Some(6553.5))]);
        f.samples[0].1.flags = SampleFlags::IMPLAUSIBLE;
        assert!(b.push(&f).expect("pushed"));
        let (_, columns) = b.group(GroupId(1)).expect("group");
        let s = columns[&SeriesId(1)].get(0).expect("first");
        assert_eq!((s.value, s.flags), (Some(65_535), SampleFlags::IMPLAUSIBLE));
    }

    #[test]
    fn bad_frames_change_nothing() {
        let mut b = block();
        b.push(&frame(1, 1_000_000, &[(1, Some(1.0))]))
            .expect("first");
        assert_eq!(
            b.push(&frame(1, 2_000_000, &[(1, Some(1.0)), (9, Some(1.0))])),
            Err(BlockError::UnknownSeries(SeriesId(9)))
        );
        assert_eq!(
            b.push(&frame(1, 2_000_000, &[(3, Some(1.0))])),
            Err(BlockError::WrongGroup(SeriesId(3)))
        );
        assert_eq!(b.push(&frame(1, 1_000_000, &[(1, Some(2.0))])), Ok(false));
        assert_eq!(b.push(&frame(1, 500_000, &[(1, Some(2.0))])), Ok(false));
        assert_eq!(b.dropped(), 2);
        assert_eq!(b.group(GroupId(1)).expect("group").0.len(), 1);
    }

    #[test]
    fn restored_stage_groups_rebuild_the_block_as_staged() {
        let mut live = block();
        for (t, v) in [(1, 1.0), (2, 2.0), (3, 3.0)] {
            live.push(&frame(1, t * 1_000_000, &[(1, Some(v)), (2, Some(v))]))
                .expect("push");
        }
        let staged = live.pending();
        let mut restored = block();
        restored.restore(&staged).expect("restore");
        assert_eq!(restored.group(GroupId(1)), live.group(GroupId(1)));
        assert!(
            restored.pending().is_empty(),
            "restored samples count as staged"
        );
        restored
            .push(&frame(1, 4_000_000, &[(1, Some(4.0))]))
            .expect("continue");
        assert_eq!(restored.pending()[0].ticks.len(), 1);
        assert_eq!(
            restored.restore(&staged),
            Err(BlockError::TicksNotIncreasing(GroupId(1)))
        );
        let mut unknown = OpenBlock::new();
        assert!(unknown.restore(&staged).is_err());
        assert!(unknown.group(GroupId(1)).is_none(), "nothing applied");
    }

    /// CR-R5-F02 (BC-153): restore refuses a series that does not hold one sample per tick, a series given
    /// twice or out of id order, and ticks that do not increase (within a group or across two groups of the
    /// same call), and applies nothing.
    #[test]
    fn restore_refuses_misaligned_series() {
        let ts = Timestamp::from_micros;
        let sample = ChunkSample {
            value: Some(1),
            flags: SampleFlags::NONE,
        };
        let series = |id: u32, n: usize| StageSeries {
            id: SeriesId(id),
            samples: vec![sample; n],
        };
        let group = |ticks: &[i64], series: Vec<StageSeries>| StageGroup {
            group: GroupId(1),
            ticks: ticks.iter().map(|t| ts(*t)).collect(),
            series,
            procs: Vec::new(),
        };
        let valid = group(&[1, 2, 3], vec![series(1, 3), series(2, 3)]);
        let cases = [
            (
                "short",
                vec![group(&[1, 2, 3], vec![series(1, 2)])],
                BlockError::MisalignedSeries(SeriesId(1)),
            ),
            (
                "long",
                vec![group(&[1, 2, 3], vec![series(1, 4)])],
                BlockError::MisalignedSeries(SeriesId(1)),
            ),
            (
                "twice",
                vec![group(&[1, 2, 3], vec![series(1, 3), series(1, 3)])],
                BlockError::MisalignedSeries(SeriesId(1)),
            ),
            (
                "out of order",
                vec![group(&[1, 2, 3], vec![series(2, 3), series(1, 3)])],
                BlockError::MisalignedSeries(SeriesId(1)),
            ),
            (
                "after a valid group",
                vec![valid.clone(), group(&[4, 5], vec![series(2, 1)])],
                BlockError::MisalignedSeries(SeriesId(2)),
            ),
            (
                "ticks not increasing",
                vec![group(&[1, 3, 2], vec![series(1, 3)])],
                BlockError::TicksNotIncreasing(GroupId(1)),
            ),
            (
                "the same group twice",
                vec![valid.clone(), group(&[3, 4], vec![series(1, 2)])],
                BlockError::TicksNotIncreasing(GroupId(1)),
            ),
        ];
        for (what, groups, error) in cases {
            let mut b = block();
            assert_eq!(b.restore(&groups), Err(error), "{what}");
            assert!(b.group(GroupId(1)).is_none(), "{what}: nothing applied");
        }
        let mut b = block();
        b.restore(&[valid.clone(), group(&[4, 5], vec![series(2, 2)])])
            .expect("aligned groups");
        let (ticks, columns) = b.group(GroupId(1)).expect("group");
        assert_eq!(ticks.len(), 5);
        assert!(columns.values().all(|c| c.len() == 5));
    }

    #[test]
    fn pending_covers_only_what_was_not_staged() {
        let mut b = block();
        b.push(&frame(1, 1_000_000, &[(1, Some(1.0))])).expect("a");
        b.push(&frame(2, 5_000_000, &[(3, Some(3.0))])).expect("b");
        let first = b.pending();
        assert_eq!(first.len(), 2);
        assert_eq!(b.pending_samples(), 2);
        b.mark_staged();
        assert!(b.pending().is_empty());
        b.push(&frame(1, 2_000_000, &[(1, Some(2.0))])).expect("c");
        let second = b.pending();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].ticks, [Timestamp::from_micros(2_000_000)]);
        assert_eq!(second[0].series[0].samples[0].value, Some(20));
        // The stage blob format accepts what the block produces.
        crate::stage::encode_stage(&second).expect("encodable");
    }

    /// BC-790: the samples and ticks since a time count the ticks after it, staged or not, and every tick not
    /// staged, also one before it.
    #[test]
    fn samples_since_count_the_ticks_after_a_time_or_not_staged() {
        let mut b = block();
        for tick in 1..=4 {
            b.push(&frame(
                1,
                tick * 1_000_000,
                &[(1, Some(1.0)), (2, Some(2.0))],
            ))
            .expect("group 1");
        }
        b.mark_staged();
        b.push(&frame(1, 5_000_000, &[(1, Some(1.0))]))
            .expect("group 1 pending");
        b.push(&frame(2, 1_000_000, &[(3, Some(3.0))]))
            .expect("group 2 pending, before the time");
        let since = Timestamp::from_micros(2_000_000);
        assert_eq!(
            (
                b.samples_since(since),
                b.ticks_since(GroupId(1), since),
                b.ticks_since(GroupId(2), since),
                b.samples_since(Timestamp::from_micros(10_000_000)),
            ),
            // Group 1: ticks 3, 4 (staged) and 5 (pending), two series; group 2: its pending tick.
            (3 * 2 + 1, 3, 1, 2 + 1)
        );
    }

    /// CR-R5-F03: after a seal re-packs the columns ([`OpenBlock::take_front`]), `pending()` still starts at
    /// the first tick not staged (through the re-based tail mark of each column), whether the seal ends before
    /// that tick or after it.
    #[test]
    fn pending_after_a_seal_is_the_part_not_staged() {
        let mut rng = perfy_testkit::Rng::new(11);
        let mut b = block();
        for t in 0..1_500i64 {
            let v = rng.range_i64(-100_000, 100_000) as f64;
            let samples = [(1, Some(v)), (2, (t % 7 != 0).then_some(v))];
            b.push(&frame(1, (t + 1) * 1_000_000, &samples))
                .expect("push");
            if t == 1_299 {
                b.mark_staged();
            }
        }
        let before = b.pending();
        assert_eq!(before[0].ticks.len(), 200);
        b.take_front(GroupId(1), 1_100);
        assert_eq!(
            b.pending(),
            before,
            "sealed before the first tick not staged"
        );
        b.take_front(GroupId(1), 300);
        let rest = StageGroup {
            group: GroupId(1),
            ticks: before[0].ticks[100..].to_vec(),
            series: before[0]
                .series
                .iter()
                .map(|s| StageSeries {
                    id: s.id,
                    samples: s.samples[100..].to_vec(),
                })
                .collect(),
            procs: Vec::new(),
        };
        assert_eq!(b.pending(), [rest], "sealed past the first tick not staged");
    }

    /// V5 (docs/dev/overhead.md): an hour of 300 series at 1 Hz, a third nearly constant, a third moving by
    /// up to 100 LSBs and a third jumping anywhere in 0-1,000 LSBs, holds at most 3 bytes per sample (24 as
    /// `Vec<ChunkSample>`), and sealing all but the last ticks releases their memory.
    #[test]
    fn the_block_holds_about_two_bytes_per_sample_and_releases_sealed_ticks() {
        const SERIES: u32 = 300;
        const TICKS: i64 = 3_600;
        let mut b = OpenBlock::new();
        for id in 0..SERIES {
            b.register(SeriesId(id), info(1, 1.0));
        }
        let mut rng = perfy_testkit::Rng::new(5);
        let mut values = vec![500.0f64; SERIES as usize];
        for t in 0..TICKS {
            for (id, v) in values.iter_mut().enumerate() {
                *v = match id % 3 {
                    0 => (*v + rng.range_i64(-1, 1) as f64).clamp(0.0, 1_000.0),
                    1 => (*v + rng.range_i64(-100, 100) as f64).clamp(0.0, 1_000.0),
                    _ => rng.range_i64(0, 1_000) as f64,
                };
            }
            let samples: Vec<(u32, Option<f64>)> = values
                .iter()
                .enumerate()
                .map(|(id, v)| (id as u32, Some(*v)))
                .collect();
            assert!(
                b.push(&frame(1, (t + 1) * 1_000_000, &samples))
                    .expect("push")
            );
            if t % 5 == 4 {
                b.mark_staged();
            }
        }
        let samples = (SERIES as usize) * (TICKS as usize);
        assert!(
            b.heap_bytes() <= 3 * samples,
            "{} bytes for {samples} samples",
            b.heap_bytes()
        );
        // V5.10: a clone shares the full intervals: it copies the ticks (8 bytes each) and the open interval
        // of each column (at most 1,024 samples).
        let copy = b.clone();
        let copied = copy.heap_bytes() - copy.shared_bytes();
        assert!(
            copied <= 8 * TICKS as usize + 2 * 1_024 * SERIES as usize,
            "a clone copies {copied} of {} bytes",
            copy.heap_bytes()
        );
        b.take_front(GroupId(1), TICKS as usize - 10);
        assert_eq!(copy.group(GroupId(1)).expect("group").0.len(), 3_600);
        assert!(b.heap_bytes() < 64 * 1024, "{} bytes left", b.heap_bytes());
        assert_eq!(b.group(GroupId(1)).expect("group").0.len(), 10);
    }
}
