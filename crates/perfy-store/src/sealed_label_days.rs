//! The readers' kept part of the label rollups of the days computed from raw data: the buckets of their sealed rows
//! (item 507, storage.md §11).
//!
//! A label rollup of a day without a stored rollup (today, and yesterday until the daily job ran) is computed from
//! the per-second records at each read ([`crate::label_rollup::load`]): the Timeline per minute, Bottlenecks,
//! Measurements' lanes and the Sessions detail over more than 6 h, and the Advice's telemetry. The part of such a day
//! that comes from sealed rows changes only when those rows change: a seal adds a block; the relabel writes a block's
//! label chunks again (its label-version rule; `relabel::apply` deletes and inserts each one, and SQLite gives the
//! inserted row the deleted one's id when that id was the largest); the writer moves a corrupt row aside; the
//! compaction and the retention replace or delete rows. So its buckets are kept here, per day and level, for every
//! view opened with the same [`crate::shared_open::SharedOpenBlock`], with what they were computed from: the series
//! the rollup reads (each one's id, group, resolution and field, and the resources the roles name;
//! `label_rollup::Inputs`) and, per sealed block of the day, its start, its tick count, the bytes of its ticks row and
//! the bytes of the chunk of each of those series (`label_rollup::BlockRows`). A read uses an entry only when its
//! snapshot holds the same series and the same rows byte for byte, so a chunk written again under the same row id
//! and with the same length is not mistaken for the one the entry read (BC-2986; BC-3300: every input of a kept
//! result is in its key). The open block's part of the day is computed at each read. Item 543 (BC-3496): a read
//! compares an entry's rows with its snapshot's one row at a time and stops at the first difference
//! (`label_rollup::rows_unchanged`), and a read that computes a day copies the rows as it reads them, at most
//! [`MAX_BYTES`] counted as `Entry` counts its rows (the copy is dropped beyond it, as such an entry is not kept;
//! BC-3497: the list and the chunk slots are counted with the blobs), so that no read holds every row of its day at
//! once.
//!
//! A read that met a corrupt row is not kept, so every read reports the row until the writer moves it aside; nor is a
//! day without a sealed row, such as a day to come, which any request can ask for.
//!
//! Bound: [`MAX_BYTES`] counted (the rows' bytes, the buckets with their lists, the inputs). The entries of the oldest
//! days leave first, an entry older than every day kept is not kept once the bound is reached, and an entry larger
//! than the bound is not kept. In normal operation a read keeps today and, until the daily job ran, yesterday; when the
//! `label_rollup` mark lags, a 31-day read keeps the newest days that fit (about 10 full days of minute buckets),
//! today and yesterday among them, and computes the older ones at each read. A read also drops the entries of the days
//! before the mark, which it reads from their stored rollups. Concurrency: the mutex guards the list only; an
//! entry is shared through an `Arc` and compared outside the lock. Two reads that compute the same day both store it,
//! the later one stays; a read of an older snapshot may replace a newer entry, and the next read computes it again.

use crate::label_rollup::{BlockRows, Inputs, LabelBucket};
use crate::rollup::Level;
use perfy_model::time::Timestamp;
use std::collections::VecDeque;
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Bytes kept at most, over every entry: 8 MiB. The minute buckets of 20 h of the classifier's labels in five sealed
/// blocks, with the rows they came from, take 0.62 MiB (`slow_bench_label_rollups_of_a_timeline_per_minute`,
/// overhead.md §4.5); a read keeps today's and, until the daily job, yesterday's, at the levels it reads.
pub const MAX_BYTES: usize = 8 << 20;

/// What the sealed part of one day was computed from, and its buckets.
#[derive(Debug)]
pub(crate) struct Entry {
    inputs: Inputs,
    rows: Vec<BlockRows>,
    pub(crate) buckets: Arc<[LabelBucket]>,
    /// The last sealed tick of the day (`None`: none).
    pub(crate) last_tick: Option<Timestamp>,
    /// The bytes counted toward [`MAX_BYTES`].
    bytes: usize,
}

impl Entry {
    pub(crate) fn new(
        inputs: Inputs,
        rows: Vec<BlockRows>,
        buckets: Arc<[LabelBucket]>,
        last_tick: Option<Timestamp>,
    ) -> Entry {
        let bytes = size_of::<Entry>()
            + inputs.heap_bytes()
            + rows.capacity() * size_of::<BlockRows>()
            + rows.iter().map(BlockRows::heap_bytes).sum::<usize>()
            + buckets.len() * size_of::<LabelBucket>()
            + buckets.iter().map(LabelBucket::heap_bytes).sum::<usize>();
        Entry {
            inputs,
            rows,
            buckets,
            last_tick,
            bytes,
        }
    }
}

#[derive(Debug, Default)]
struct Inner {
    /// One entry per day and level, in the order they were stored.
    entries: VecDeque<((Timestamp, Level), Arc<Entry>)>,
    /// Bytes counted over every entry.
    held: usize,
}

/// How the kept days answered (for tests and measurements).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SealedLabelDayStats {
    /// Days whose sealed part came from an entry.
    pub hits: u64,
    /// Days whose sealed part was computed.
    pub misses: u64,
    /// Entries held now.
    pub entries: usize,
    /// Bytes counted now.
    pub bytes: usize,
}

/// The kept days (see the module documentation).
#[derive(Debug, Default)]
pub struct SealedLabelDays {
    inner: Mutex<Inner>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl SealedLabelDays {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The entry of `(day, level)` if it was computed from `inputs` and from rows that `unchanged` finds the same as
    /// the snapshot's, byte for byte (`label_rollup::rows_unchanged`, which reads the snapshot's rows one at a time
    /// and compares them with the entry's, item 543). The comparison runs outside the lock; its error is returned.
    pub(crate) fn get<E>(
        &self,
        key: (Timestamp, Level),
        inputs: &Inputs,
        unchanged: impl FnOnce(&[BlockRows]) -> Result<bool, E>,
    ) -> Result<Option<Arc<Entry>>, E> {
        let entry = self
            .lock()
            .entries
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, e)| Arc::clone(e))
            .filter(|e| e.inputs == *inputs);
        let found = match entry {
            Some(e) if unchanged(&e.rows)? => Some(e),
            _ => None,
        };
        let counter = if found.is_some() {
            &self.hits
        } else {
            &self.misses
        };
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(found)
    }

    /// Keeps `entry` for `(day, level)`, in place of the one there. While the bytes held would exceed [`MAX_BYTES`],
    /// the entries of the oldest days leave (of one day, the one stored first); an entry older than every day then
    /// kept is not kept, nor is an entry larger than the bound. A read of more days than the bound holds keeps the
    /// newest ones, instead of each read evicting what the next read asks for first.
    pub(crate) fn put(&self, key: (Timestamp, Level), entry: Entry) {
        if entry.bytes > MAX_BYTES {
            return;
        }
        let mut inner = self.lock();
        if let Some(i) = inner.entries.iter().position(|(k, _)| *k == key)
            && let Some((_, old)) = inner.entries.remove(i)
        {
            inner.held = inner.held.saturating_sub(old.bytes);
        }
        while inner.held.saturating_add(entry.bytes) > MAX_BYTES {
            let Some((i, oldest)) = inner
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(i, (k, _))| (k.0, *i))
                .map(|(i, (k, _))| (i, k.0))
            else {
                break;
            };
            if oldest > key.0 {
                return;
            }
            if let Some((_, gone)) = inner.entries.remove(i) {
                inner.held = inner.held.saturating_sub(gone.bytes);
            }
        }
        inner.held = inner.held.saturating_add(entry.bytes);
        inner.entries.push_back((key, Arc::new(entry)));
    }

    /// Drops the entries of the days before `day`.
    pub(crate) fn forget_before(&self, day: Timestamp) {
        let mut inner = self.lock();
        let before = inner.entries.len();
        inner.entries.retain(|((d, _), _)| *d >= day);
        if inner.entries.len() != before {
            inner.held = inner.entries.iter().map(|(_, e)| e.bytes).sum();
        }
    }

    /// How the kept days answered so far, and what they hold.
    pub fn stats(&self) -> SealedLabelDayStats {
        let inner = self.lock();
        SealedLabelDayStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            entries: inner.entries.len(),
            bytes: inner.held,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000_000;

    fn day(n: i64) -> Timestamp {
        Timestamp::from_micros(n * DAY)
    }

    /// An entry whose rows hold `mib` MiB.
    fn entry(mib: usize) -> Entry {
        Entry::new(
            Inputs::default(),
            vec![BlockRows::of_size(0, mib << 20)],
            Vec::new().into(),
            None,
        )
    }

    /// The entry of `key` if it was computed from `inputs` and `rows`, compared as `label_rollup::rows_unchanged`
    /// compares the rows of a snapshot (byte for byte, row ids aside), here over rows in memory.
    fn found(
        kept: &SealedLabelDays,
        key: (Timestamp, Level),
        inputs: &Inputs,
        rows: &[BlockRows],
    ) -> Option<Arc<Entry>> {
        let same = |e: &[BlockRows]| {
            Ok::<_, std::convert::Infallible>(
                e.len() == rows.len() && e.iter().zip(rows).all(|(a, b)| a.same_bytes(b)),
            )
        };
        match kept.get(key, inputs, same) {
            Ok(e) => e,
            Err(never) => match never {},
        }
    }

    fn held(kept: &SealedLabelDays) -> Vec<i64> {
        kept.lock()
            .entries
            .iter()
            .map(|((d, _), _)| d.micros() / DAY)
            .collect()
    }

    /// A read of more days than the bound holds, made in day order as a 31-day read makes it when the `label_rollup`
    /// mark lags, keeps the newest days: the entries of the oldest days leave first and an entry older than every day
    /// kept is not kept, so the next read finds the newest days, today among them. Evicted in the order they were
    /// stored, the entries of each read left before the next read asked for them, and it found none.
    #[test]
    fn a_read_of_more_days_than_the_bound_keeps_the_newest() {
        let kept = SealedLabelDays::default();
        let rows = vec![BlockRows::of_size(0, 1 << 20)];
        let read = || -> Vec<i64> {
            (1..=31)
                .filter(|d| {
                    let key = (day(*d), Level::L1);
                    let hit = found(&kept, key, &Inputs::default(), &rows).is_some();
                    if !hit {
                        kept.put(key, entry(1));
                    }
                    hit
                })
                .collect()
        };
        assert_eq!(
            read(),
            Vec::<i64>::new(),
            "the first read computes every day"
        );
        assert_eq!(
            read(),
            (25..=31).collect::<Vec<i64>>(),
            "the second finds the newest days"
        );
        assert!(kept.stats().bytes <= MAX_BYTES, "{:?}", kept.stats());
    }

    /// The kept days hold at most `MAX_BYTES`: the entries of the oldest days leave first, an entry larger than the
    /// bound is not kept, an entry stored again for its day and level replaces the one there, and the days before a
    /// mark are dropped.
    #[test]
    fn the_kept_days_hold_at_most_max_bytes() {
        let kept = SealedLabelDays::default();
        for d in 1..=3 {
            kept.put((day(d), Level::L1), entry(3));
        }
        assert_eq!(held(&kept), [2, 3], "the first one left");
        assert!(kept.stats().bytes <= MAX_BYTES, "{:?}", kept.stats());
        kept.put((day(4), Level::L1), entry(9));
        assert_eq!(held(&kept), [2, 3], "too large to keep");
        kept.put((day(2), Level::L1), entry(1));
        assert_eq!(held(&kept), [3, 2], "replaced, and stored last");
        kept.put((day(2), Level::L2), entry(1));
        assert_eq!(held(&kept), [3, 2, 2], "one entry per day and level");
        let bytes = kept.stats().bytes;
        assert!(
            ((5 << 20)..(5 << 20) + 4096).contains(&bytes),
            "the rows' bytes and the entries' own: {bytes}"
        );
        kept.forget_before(day(3));
        assert_eq!(held(&kept), [3]);
        assert!(((3 << 20)..(3 << 20) + 4096).contains(&kept.stats().bytes));
    }

    /// An entry answers only the rows it was computed from, byte for byte, and only for its day and level: other
    /// ticks bytes under the same row ids, another block or a block less are other rows.
    #[test]
    fn an_entry_answers_only_the_bytes_it_was_computed_from() {
        let kept = SealedLabelDays::default();
        let rows = vec![BlockRows::of_size(0, 16)];
        kept.put(
            (day(1), Level::L1),
            Entry::new(Inputs::default(), rows.clone(), Vec::new().into(), None),
        );
        let get = |rows: &[BlockRows]| {
            found(&kept, (day(1), Level::L1), &Inputs::default(), rows).is_some()
        };
        assert!(get(&rows));
        assert!(!get(&[BlockRows::of_size(0, 17)]), "other bytes");
        assert!(!get(&[BlockRows::of_size(1, 16)]), "another block");
        assert!(!get(&[]), "a block less");
        assert!(
            found(&kept, (day(1), Level::L2), &Inputs::default(), &rows).is_none(),
            "another level"
        );
        assert_eq!((kept.stats().hits, kept.stats().misses), (1, 4));
    }

    /// An entry answers only the series it was computed from: the same rows read for other series (here another list
    /// of resources, whose indexes the buckets hold) are not its rows.
    #[test]
    fn an_entry_answers_only_the_series_it_was_computed_from() {
        let kept = SealedLabelDays::default();
        let rows = vec![BlockRows::of_size(0, 16)];
        let inputs = Inputs::naming(&[("disk", "disk/a")]);
        kept.put(
            (day(1), Level::L1),
            Entry::new(inputs.clone(), rows.clone(), Vec::new().into(), None),
        );
        let other = Inputs::naming(&[("disk", "disk/a"), ("disk", "disk/b")]);
        assert_eq!(
            (
                found(&kept, (day(1), Level::L1), &other, &rows).is_some(),
                found(&kept, (day(1), Level::L1), &inputs, &rows).is_some()
            ),
            (false, true)
        );
    }
}
