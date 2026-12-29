//! Decoded sealed blocks kept between the reads of one scan (item 260, P-F20 of the 0.2.4 audit).
//!
//! The relabel reads its inputs in 30-minute slices, one read view each (analytics.md §11.3); a sealed block
//! holds 4 h of a series, or a day once compacted, and each read decoded it whole, so every block was decoded 8
//! times per 4 h block and 48 times per compacted day, for each series. A [`DecodedBlocks`] passed to the reads
//! ([`crate::view::StoreView::read_series_kept`]) keeps the decoded blocks of each series' last read and
//! the decoded ticks of each group's blocks, and a later read uses them instead of decoding again.
//!
//! Identity: a kept block is used only when the rows the read fetched hold the same bytes as the rows it was
//! decoded from (the ticks blob and its tick count, and the chunk blob); decoding is a function of those bytes,
//! so the result is the one a decode would give, whatever happened between the reads (a compaction, a
//! retention pass, a relabel of the block, another view's snapshot). The rows are fetched as before; only
//! their decode is saved. A block that fails to decode is never kept.
//!
//! BOUND: the bytes kept (the blobs, the decoded ticks at 8 bytes each, the samples packed as in the open
//! block, [`crate::open_column::PackedColumn`]: one or two bytes per sample for a sensor's usual steps, and what each
//! entry takes besides, [`TICKS_ENTRY`] and [`COLUMN_ENTRY`]) never
//! exceed the budget given to [`DecodedBlocks::new`]; a block that does not fit is decoded for its read and not
//! kept, and its samples are not packed when its chunk bytes and one byte per sample already pass the budget (item
//! 506). Each series keeps only the blocks of its last read that reached the sealed blocks (one, two across a block
//! boundary; a read that starts in the open block leaves them as they were), and a group's ticks only while a kept
//! block or the last read uses them. Everything is freed when the value is dropped.

use crate::chunk::ChunkSample;
use crate::open_column::PackedColumn;
use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::Arc;

/// What a heap allocation takes beside its bytes, about.
const ALLOCATION: usize = 16;

/// The bytes of a kept ticks entry beside its blob and ticks: the struct behind its `Arc` with the two counts, its
/// three allocations, and its slot of the map (a table keeps between 1/8 and 9/16 of its slots free). A store that was
/// tampered with can hold a block per microsecond, each with a tick or none (security review queries-2: the entries of
/// 16 MiB of such blobs and ticks took about ten times that).
const TICKS_ENTRY: usize = size_of::<KeptTicks>()
    + 2 * size_of::<usize>()
    + 3 * ALLOCATION
    + 2 * (size_of::<((GroupId, i64), Arc<KeptTicks>)>() + 1);

/// The bytes of a kept column beside its chunk and samples: its place in the list of its series (which grows by
/// doubling) and its two allocations.
const COLUMN_ENTRY: usize = 2 * size_of::<KeptColumn>() + 2 * ALLOCATION;

/// The blocks a read touched, looked up once per kept ticks entry when it ends. An ordinary read touches a few, which a
/// walk of the list finds at once. One of a tampered store can touch as many as the budget holds entries, so that
/// walking the list for each of them took tens of seconds (security review queries-2): more than [`LISTED`] go into a
/// set.
enum Touched<'a> {
    List(&'a [(GroupId, i64)]),
    Set(HashSet<(GroupId, i64)>),
}

const LISTED: usize = 16;

impl<'a> Touched<'a> {
    fn new(touched: &'a [(GroupId, i64)]) -> Touched<'a> {
        if touched.len() > LISTED {
            Touched::Set(touched.iter().copied().collect())
        } else {
            Touched::List(touched)
        }
    }

    fn contains(&self, key: &(GroupId, i64)) -> bool {
        match self {
            Touched::List(list) => list.contains(key),
            Touched::Set(set) => set.contains(key),
        }
    }
}

/// The decoded ticks of one block, with the bytes they were decoded from.
#[derive(Debug)]
pub(crate) struct KeptTicks {
    pub(crate) blob: Vec<u8>,
    pub(crate) tick_count: i64,
    pub(crate) ticks: Vec<Timestamp>,
}

impl KeptTicks {
    fn bytes(&self) -> usize {
        TICKS_ENTRY + self.blob.capacity() + self.ticks.capacity() * size_of::<Timestamp>()
    }
}

/// The decoded samples of one block of a series, with the chunk bytes they were decoded from and the ticks
/// they were checked against.
#[derive(Debug)]
pub(crate) struct KeptColumn {
    pub(crate) start: i64,
    pub(crate) ticks: Arc<KeptTicks>,
    pub(crate) chunk: Vec<u8>,
    pub(crate) samples: PackedColumn,
}

impl KeptColumn {
    fn bytes(&self) -> usize {
        COLUMN_ENTRY + self.chunk.capacity() + self.samples.heap_bytes()
    }
}

/// Decoded sealed blocks kept between reads (see the module documentation).
#[derive(Debug)]
pub struct DecodedBlocks {
    budget: usize,
    bytes: usize,
    /// Of `bytes`, the columns taken by the read under way, and those it made.
    taken: usize,
    fresh: usize,
    peak: usize,
    decodes: u64,
    /// The sealed blocks the reads fetched (decoded or kept).
    blocks_read: u64,
    /// The columns packed to be kept (a test seam).
    #[cfg(test)]
    packed: u64,
    ticks: HashMap<(GroupId, i64), Arc<KeptTicks>>,
    columns: HashMap<SeriesId, Vec<KeptColumn>>,
}

impl DecodedBlocks {
    /// Keeps at most `budget` bytes of decoded blocks.
    pub fn new(budget: usize) -> DecodedBlocks {
        DecodedBlocks {
            budget,
            bytes: 0,
            taken: 0,
            fresh: 0,
            peak: 0,
            decodes: 0,
            blocks_read: 0,
            #[cfg(test)]
            packed: 0,
            ticks: HashMap::new(),
            columns: HashMap::new(),
        }
    }

    /// The bytes kept now.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The most bytes kept at any time.
    pub fn peak_bytes(&self) -> usize {
        self.peak
    }

    /// The ticks and chunk blobs decoded by the reads that used this value (a test and measurement seam).
    pub fn decodes(&self) -> u64 {
        self.decodes
    }

    pub(crate) fn count_decode(&mut self) {
        self.decodes = self.decodes.saturating_add(1);
    }

    /// The sealed blocks fetched by the reads that used this value, decoded or taken from what it kept (item 506: a
    /// pipe connection keeps its blocks while its requests read sealed blocks through them).
    pub fn blocks_read(&self) -> u64 {
        self.blocks_read
    }

    /// The columns packed to be kept so far (a test seam).
    #[cfg(test)]
    pub(crate) fn packed(&self) -> u64 {
        self.packed
    }

    /// The bytes of what is kept now, counted again from the kept ticks and columns (a test seam: it equals
    /// [`DecodedBlocks::bytes`] between reads).
    #[cfg(test)]
    pub(crate) fn recount(&self) -> usize {
        self.ticks.values().map(|t| t.bytes()).sum::<usize>()
            + self
                .columns
                .values()
                .flatten()
                .map(KeptColumn::bytes)
                .sum::<usize>()
    }

    /// The kept columns: series, block start, and the first and last tick of the block (µs), sorted (a test seam).
    #[cfg(test)]
    pub(crate) fn kept_columns(&self) -> Vec<(SeriesId, i64, i64, i64)> {
        let mut kept: Vec<(SeriesId, i64, i64, i64)> = self
            .columns
            .iter()
            .flat_map(|(s, columns)| {
                columns.iter().map(|c| {
                    let first = c.ticks.ticks.first().map_or(c.start, |t| t.micros());
                    let last = c.ticks.ticks.last().map_or(c.start, |t| t.micros());
                    (*s, c.start, first, last)
                })
            })
            .collect();
        kept.sort_unstable();
        kept
    }

    fn grow(&mut self, n: usize) {
        self.bytes = self.bytes.saturating_add(n);
        self.peak = self.peak.max(self.bytes);
    }

    fn fits(&self, n: usize) -> bool {
        self.bytes.checked_add(n).is_some_and(|b| b <= self.budget)
    }

    /// The kept ticks of a block, when they were decoded from `blob` with `tick_count`.
    pub(crate) fn same_ticks(
        &self,
        group: GroupId,
        start: i64,
        blob: &[u8],
        tick_count: i64,
    ) -> Option<&Arc<KeptTicks>> {
        self.ticks
            .get(&(group, start))
            .filter(|t| t.tick_count == tick_count && t.blob == blob)
    }

    /// Keeps `ticks` for the block at `start` of `group`, in place of the ticks kept for it (and of the columns
    /// decoded against those), if they fit; returns them either way.
    pub(crate) fn keep_ticks(
        &mut self,
        group: GroupId,
        start: i64,
        ticks: KeptTicks,
    ) -> Arc<KeptTicks> {
        if let Some(old) = self.ticks.remove(&(group, start)) {
            self.bytes = self.bytes.saturating_sub(old.bytes());
            let mut freed = 0;
            for columns in self.columns.values_mut() {
                columns.retain(|c| {
                    let other = !Arc::ptr_eq(&c.ticks, &old);
                    if !other {
                        freed += c.bytes();
                    }
                    other
                });
            }
            self.bytes = self.bytes.saturating_sub(freed);
        }
        let n = ticks.bytes();
        let ticks = Arc::new(ticks);
        if self.fits(n) {
            self.ticks.insert((group, start), Arc::clone(&ticks));
            self.grow(n);
        }
        ticks
    }

    /// Whether `ticks` are the kept ticks of the block at `start` of `group`.
    pub(crate) fn holds_ticks(&self, group: GroupId, start: i64, ticks: &Arc<KeptTicks>) -> bool {
        self.ticks
            .get(&(group, start))
            .is_some_and(|t| Arc::ptr_eq(t, ticks))
    }

    /// Takes the columns of `series` kept by its last read, for the read under way; they stay counted until
    /// [`DecodedBlocks::put_columns`] ends the read.
    pub(crate) fn take_columns(&mut self, series: SeriesId) -> Vec<KeptColumn> {
        let taken = self.columns.remove(&series).unwrap_or_default();
        self.taken = taken.iter().map(KeptColumn::bytes).sum();
        self.fresh = 0;
        taken
    }

    /// A column for the read under way, if it fits beside what is kept (the columns taken included).
    pub(crate) fn column(
        &mut self,
        start: i64,
        ticks: Arc<KeptTicks>,
        chunk: Vec<u8>,
        samples: &[ChunkSample],
    ) -> Option<KeptColumn> {
        // Item 506 (BC-3415): a packed column holds its chunk bytes and at least one byte per sample, so a column
        // that cannot fit even so is not packed. Packing a compacted day costs about as much as decoding it, and
        // once the budget was full every later read packed its columns to throw them away: `perfy export`'s windows
        // through 16 MiB took as long as reads that keep nothing.
        let least = COLUMN_ENTRY.saturating_add(chunk.len());
        if !self.fits(least.saturating_add(samples.len())) {
            return None;
        }
        #[cfg(test)]
        {
            self.packed = self.packed.saturating_add(1);
        }
        let column = KeptColumn {
            start,
            ticks,
            chunk,
            samples: PackedColumn::from_samples(samples),
        };
        let n = column.bytes();
        self.fits(n).then(|| {
            self.fresh = self.fresh.saturating_add(n);
            self.grow(n);
            column
        })
    }

    /// Ends the read of `series` under way, whether it succeeded or not: its kept columns are now `columns` (the
    /// taken ones it used again and the ones [`DecodedBlocks::column`] made); every other column taken is dropped,
    /// and so are the ticks that no kept column uses and that the read did not touch.
    pub(crate) fn put_columns(
        &mut self,
        series: SeriesId,
        columns: Vec<KeptColumn>,
        touched: &[(GroupId, i64)],
    ) {
        let now: usize = columns.iter().map(KeptColumn::bytes).sum();
        self.blocks_read = self
            .blocks_read
            .saturating_add(u64::try_from(touched.len()).unwrap_or(u64::MAX));
        // Saturating: the accounting holds `bytes >= taken + fresh`, and a slip must never panic (AGENTS.md §15).
        self.bytes = self
            .bytes
            .saturating_sub(self.taken.saturating_add(self.fresh))
            .saturating_add(now);
        (self.taken, self.fresh) = (0, 0);
        if !columns.is_empty() {
            self.columns.insert(series, columns);
        }
        let touched = Touched::new(touched);
        let mut freed = 0;
        self.ticks.retain(|key, t| {
            let keep = Arc::strong_count(t) > 1 || touched.contains(key);
            if !keep {
                freed += t.bytes();
            }
            keep
        });
        self.bytes = self.bytes.saturating_sub(freed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: GroupId = GroupId(1);

    /// Ends a read of a series without a chunk that touched `n` blocks of one tick, as only a tampered store holds, over
    /// `kept`.
    fn read_blocks(kept: &mut DecodedBlocks, n: i64) {
        let touched: Vec<(GroupId, i64)> = (0..n).map(|start| (G, start)).collect();
        drop(kept.take_columns(SeriesId(1)));
        for (group, start) in &touched {
            let ticks = KeptTicks {
                blob: vec![0; 12],
                tick_count: 1,
                ticks: vec![Timestamp::from_micros(*start)],
            };
            drop(kept.keep_ticks(*group, *start, ticks));
        }
        kept.put_columns(SeriesId(1), Vec::new(), &touched);
    }

    /// Security review queries-2: the budget counts what an entry takes beside its blob and its ticks, so 1 MiB holds
    /// a few thousand blocks of one tick; counted as 20 bytes each, it held 52,000 of them, about ten times its bytes.
    /// The next read of fewer blocks leaves only its own.
    #[test]
    fn the_budget_counts_what_each_entry_takes() {
        let mut kept = DecodedBlocks::new(1 << 20);
        read_blocks(&mut kept, 60_000);
        let held = kept.ticks.len();
        let counted = (kept.bytes(), kept.recount());
        read_blocks(&mut kept, 3);
        assert_eq!(
            (
                (4_000..8_000).contains(&held),
                counted.0 == counted.1 && counted.0 <= 1 << 20,
                kept.ticks.len(),
                kept.bytes() == kept.recount()
            ),
            (true, true, 3, true),
            "{held} entries, {counted:?} bytes"
        );
    }

    /// The blocks a read touched are looked up in a set when they are many, so that ending it costs one lookup per kept
    /// entry and not a walk of the list for each.
    #[test]
    fn many_touched_blocks_are_looked_up_in_a_set() {
        let touched: Vec<(GroupId, i64)> = (0..=LISTED as i64).map(|k| (G, k)).collect();
        let few = Touched::new(&touched[..LISTED]);
        let many = Touched::new(&touched);
        assert_eq!(
            (
                matches!(few, Touched::List(_)),
                matches!(many, Touched::Set(_)),
                [&few, &many].map(|t| [3, LISTED as i64, 99].map(|k| t.contains(&(G, k))))
            ),
            (true, true, [[true, false, false], [true, true, false]])
        );
    }
}
