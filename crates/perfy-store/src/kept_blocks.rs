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
//! BOUND: the bytes kept (the blobs, the decoded ticks at 8 bytes each and the samples packed as in the open
//! block, [`crate::open_column::PackedColumn`]: one or two bytes per sample for a sensor's usual steps) never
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
use std::collections::HashMap;
use std::sync::Arc;

/// The decoded ticks of one block, with the bytes they were decoded from.
#[derive(Debug)]
pub(crate) struct KeptTicks {
    pub(crate) blob: Vec<u8>,
    pub(crate) tick_count: i64,
    pub(crate) ticks: Vec<Timestamp>,
}

impl KeptTicks {
    fn bytes(&self) -> usize {
        self.blob.capacity() + self.ticks.capacity() * std::mem::size_of::<Timestamp>()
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
        self.chunk.capacity() + self.samples.heap_bytes()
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
        if !self.fits(chunk.len().saturating_add(samples.len())) {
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
