//! The readers' cache of the sealed part of the days a tiered query computes from raw samples (P-F14 of the
//! 0.2.4 audit, storage.md §11).
//!
//! A query on a rollup tier reads the stored rollups of the days the daily job rolled up and computes the later
//! days (today, and yesterday until the job ran) from raw samples: up to six sealed 4 h blocks per series and
//! day, fetched and decoded for every series of every request. The sealed part of such a day changes only at a
//! seal, so its buckets (count, minimum, maximum and mean: what a query reads of a bucket) are kept here per
//! series, level and day, for every view opened with the same [`crate::shared_open::SharedOpenBlock`]. The open
//! block's part of the day is computed for each request.
//!
//! An entry is used only by a snapshot that holds the sealed rows it was computed from ([`Rows`]): the same
//! sealed-until mark of the series' group, and the same count and newest row id of the day's ticks rows of the
//! group and of the day's chunk rows of the series. A seal moves the mark; a day compaction, a quarantined row
//! and a retention pass change a count. The relabel writes the chunks of the label group again (it deletes each one
//! and inserts its new bytes; SQLite gives the inserted row the deleted one's id when that id was the largest), so its
//! rewrite can leave the count and the newest id as they were, and the caller never asks for a series of that group
//! ([`crate::relabel::LABEL_GROUP_ID`]; the label rollups keep their sealed part by its bytes,
//! [`crate::sealed_label_days`]). The
//! one-time repair of the Ryzen Master records ([`crate::rmsdk_repair`]) rewrites chunks under new row ids, each
//! above every other, so the newest id of a day it rewrote changes and an entry computed before it is not used
//! after it (BC-2986). A
//! read that met a corrupt row is not kept, so every request reports the row until the writer moves it aside.
//! An entry outlives a row that became corrupt after it was computed, until the next seal or until the writer
//! moves the row aside (other readers of the row report it).
//!
//! Bound: [`MAX_BUCKETS`] buckets in all (4 MiB at 32 bytes each); the entries stored first leave first.
//! Concurrency: the mutex guards the map only; the buckets are read through an `Arc`, and two requests that
//! compute the same entry both store it.

use crate::rollup::{BucketEnvelope, Level};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Buckets kept at most, over every entry: 131 072 (91 series-days of minute buckets).
pub const MAX_BUCKETS: usize = 1 << 17;

/// One series, level and UTC day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    pub series: SeriesId,
    pub level: Level,
    pub day: Timestamp,
}

/// What identifies the sealed rows a day's buckets were computed from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rows {
    /// The end of the sealed part: the group's sealed-until mark, within the day.
    pub sealed_end: Timestamp,
    /// Count and newest id of the day's ticks rows of the group.
    pub ticks: (i64, i64),
    /// Count and newest id of the day's chunk rows of the series.
    pub chunks: (i64, i64),
}

#[derive(Debug)]
struct Entry {
    rows: Rows,
    buckets: Arc<[BucketEnvelope]>,
}

#[derive(Debug, Default)]
struct Inner {
    entries: HashMap<Key, Entry>,
    /// The keys in the order they were first stored.
    order: VecDeque<Key>,
    /// Buckets held by every entry.
    held: usize,
}

/// How the cache answered (for tests and measurements).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SealedDayStats {
    /// Days answered from an entry.
    pub hits: u64,
    /// Days computed from the sealed blocks.
    pub misses: u64,
    /// Buckets held now.
    pub buckets: usize,
}

/// The cache (see the module documentation).
#[derive(Debug, Default)]
pub struct SealedDays {
    inner: Mutex<Inner>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl SealedDays {
    /// The buckets of `key` if they were computed from `rows`.
    pub(crate) fn get(&self, key: Key, rows: Rows) -> Option<Arc<[BucketEnvelope]>> {
        let found = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner
                .entries
                .get(&key)
                .filter(|e| e.rows == rows)
                .map(|e| Arc::clone(&e.buckets))
        };
        let counter = if found.is_some() {
            &self.hits
        } else {
            &self.misses
        };
        counter.fetch_add(1, Ordering::Relaxed);
        found
    }

    /// Keeps the buckets of `key`, computed from `rows`. A snapshot with an older sealed-until mark does not
    /// replace what a newer one stored.
    pub(crate) fn put(&self, key: Key, rows: Rows, buckets: Arc<[BucketEnvelope]>) {
        if buckets.len() > MAX_BUCKETS {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner
            .entries
            .get(&key)
            .is_some_and(|e| e.rows.sealed_end > rows.sealed_end)
        {
            return;
        }
        let added = buckets.len();
        match inner.entries.insert(key, Entry { rows, buckets }) {
            Some(old) => inner.held = inner.held.saturating_sub(old.buckets.len()),
            None => inner.order.push_back(key),
        }
        inner.held = inner.held.saturating_add(added);
        while inner.held > MAX_BUCKETS {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(gone) = inner.entries.remove(&oldest) {
                inner.held = inner.held.saturating_sub(gone.buckets.len());
            }
        }
    }

    /// How the cache answered so far, and what it holds.
    pub fn stats(&self) -> SealedDayStats {
        SealedDayStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            buckets: self
                .inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .held,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(series: u32) -> Key {
        Key {
            series: SeriesId(series),
            level: Level::L1,
            day: Timestamp::from_micros(0),
        }
    }

    fn rows(sealed_end: i64, chunks: i64) -> Rows {
        Rows {
            sealed_end: Timestamp::from_micros(sealed_end),
            ticks: (1, 1),
            chunks: (chunks, chunks),
        }
    }

    fn buckets(n: usize, count: u32) -> Arc<[BucketEnvelope]> {
        vec![
            BucketEnvelope {
                count,
                ..BucketEnvelope::default()
            };
            n
        ]
        .into()
    }

    /// An entry answers only the rows it was computed from; a put of an older sealed-until mark is dropped, a
    /// put of the same or a newer one replaces the entry.
    #[test]
    fn an_entry_answers_only_the_rows_it_was_computed_from() {
        let cache = SealedDays::default();
        assert!(cache.get(key(1), rows(10, 1)).is_none());
        cache.put(key(1), rows(10, 1), buckets(4, 7));
        assert_eq!(cache.get(key(1), rows(10, 1)).map(|b| b[0].count), Some(7));
        assert!(
            cache.get(key(1), rows(10, 2)).is_none(),
            "another chunk row"
        );
        assert!(cache.get(key(1), rows(20, 1)).is_none(), "another mark");
        assert!(cache.get(key(2), rows(10, 1)).is_none(), "another series");
        cache.put(key(1), rows(5, 1), buckets(4, 1));
        assert_eq!(
            cache.get(key(1), rows(10, 1)).map(|b| b[0].count),
            Some(7),
            "the older snapshot's entry is not kept"
        );
        cache.put(key(1), rows(20, 1), buckets(8, 9));
        assert_eq!(cache.get(key(1), rows(20, 1)).map(|b| b.len()), Some(8));
        assert_eq!(
            cache.stats(),
            SealedDayStats {
                hits: 3,
                misses: 4,
                buckets: 8
            }
        );
    }

    /// The cache holds at most `MAX_BUCKETS` buckets: the entries stored first leave first, and an entry larger
    /// than the bound is not kept.
    #[test]
    fn the_oldest_entries_leave_at_the_bound() {
        let cache = SealedDays::default();
        let day = MAX_BUCKETS / 4;
        for series in 0..5 {
            cache.put(key(series), rows(1, 1), buckets(day, 1));
        }
        assert_eq!(cache.stats().buckets, MAX_BUCKETS);
        assert!(
            cache.get(key(0), rows(1, 1)).is_none(),
            "the first one left"
        );
        assert!((1..5).all(|s| cache.get(key(s), rows(1, 1)).is_some()));
        cache.put(key(9), rows(1, 1), buckets(MAX_BUCKETS + 1, 1));
        assert!(cache.get(key(9), rows(1, 1)).is_none(), "too large to keep");
        assert_eq!(cache.stats().buckets, MAX_BUCKETS);
    }
}
