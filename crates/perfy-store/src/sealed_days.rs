//! The readers' cache of the sealed part of the days a tiered query computes from raw samples (P-F14 of the
//! 0.2.4 audit, storage.md §11).
//!
//! A query on a rollup tier reads the stored rollups of the days the daily job rolled up and computes the later
//! days (today, and yesterday until the job ran) from raw samples: up to six sealed 4 h blocks per series and
//! day, fetched and decoded for every series of every request. The sealed part of such a day changes only at a
//! seal, so its buckets (count, minimum, maximum and mean: what a query reads of a bucket) are kept here per
//! series, level and day, for every view opened with the same [`crate::shared_open::SharedOpenBlock`]. The open
//! block's part of the day is computed for each request; a range that starts after the sealed part does not read it
//! (`query::live_day`).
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
//! Bound: [`MAX_BUCKETS`] buckets in all (4 MiB at 32 bytes each); an entry larger than the bound is not kept. To
//! make room, the entries of the oldest data leave first: by day, then by the end of their sealed part (an entry
//! computed before a seal, which no later snapshot uses, leaves before one computed after it), then the one used
//! least recently. A new entry is not kept when its data is older than that of every kept entry, nor when it is as old
//! as the oldest kept and each kept entry of that age was used within [`IDLE`]. So a round of queries over more
//! buckets than the bound, asked again in the same order, finds the entries it kept the time before (BC-3323); when
//! the entries stored first left first, each entry of such a round left before the round asked for it again, and
//! every round computed every series. Such rounds exist: the series picker of Measurements in the 15 minutes after a
//! seal (every series of the catalogue in one column, the minute tier over the 15-minute preset: on the development
//! PC's catalogue, 504 000 buckets of today after the 20:00 seal, of which the bound keeps 109 entries), and a layout
//! of more than about a hundred series on the minute tier. storage.md §11 gives the measurement.
//! Concurrency: the mutex guards the map only; the buckets are read through an `Arc`, and two requests that
//! compute the same entry both store it.

use crate::rollup::{BucketEnvelope, Level};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Buckets kept at most, over every entry: 131 072 (91 series-days of minute buckets).
pub const MAX_BUCKETS: usize = 1 << 17;

/// How long an entry no request used keeps its place against a new entry of data as old (see the module
/// documentation): a minute, six times the shortest interval between two queries of a range that the window follows
/// live (`LIVE_MIN_S` in its `range.rs`, 10 s; the series picker over the 15-minute preset asks every 15 s), so that
/// such a round keeps what it kept, and the entries of a round no longer asked give way to the next round a minute
/// after their last use. A longer time held back the rounds that came next: with 15 minutes, the charts asked after
/// the picker closed found only the entries the picker had kept, and stored none of theirs, for a quarter of an hour
/// (BC-3323). A round asked less often than every minute (the 24 h preset, every 10 minutes) keeps what it kept while
/// it asks in the same order: its kept entries come first in it, and each is used again before a new entry asks for
/// room.
pub const IDLE: Duration = Duration::from_secs(60);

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
    /// When a request last stored or used the entry.
    used: Instant,
    /// The turn of that use: the cache's uses in order, which tells apart the uses of one instant.
    turn: u64,
}

/// The order in which entries leave (the smallest first): their day, the end of their sealed part, their last use.
type Rank = (Timestamp, Timestamp, Instant, u64);

impl Entry {
    fn rank(&self, key: &Key) -> Rank {
        (key.day, self.rows.sealed_end, self.used, self.turn)
    }
}

#[derive(Debug, Default)]
struct Inner {
    entries: HashMap<Key, Entry>,
    /// Buckets held by every entry.
    held: usize,
    /// The turn of the latest use.
    turn: u64,
}

impl Inner {
    fn next_turn(&mut self) -> u64 {
        self.turn = self.turn.saturating_add(1);
        self.turn
    }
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
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The buckets of `key` if they were computed from `rows`.
    pub(crate) fn get(&self, key: Key, rows: Rows) -> Option<Arc<[BucketEnvelope]>> {
        self.get_at(key, rows, Instant::now())
    }

    /// [`SealedDays::get`] at `now`.
    fn get_at(&self, key: Key, rows: Rows, now: Instant) -> Option<Arc<[BucketEnvelope]>> {
        let found = {
            let mut inner = self.lock();
            let turn = inner.next_turn();
            inner
                .entries
                .get_mut(&key)
                .filter(|e| e.rows == rows)
                .map(|e| {
                    e.used = e.used.max(now);
                    e.turn = turn;
                    Arc::clone(&e.buckets)
                })
        };
        let counter = if found.is_some() {
            &self.hits
        } else {
            &self.misses
        };
        counter.fetch_add(1, Ordering::Relaxed);
        found
    }

    /// Keeps the buckets of `key`, computed from `rows`, in place of the entry there, when the bound leaves room (see
    /// the module documentation). A snapshot with an older sealed-until mark does not replace what a newer one stored.
    pub(crate) fn put(&self, key: Key, rows: Rows, buckets: Arc<[BucketEnvelope]>) {
        self.put_at(key, rows, buckets, Instant::now());
    }

    /// [`SealedDays::put`] at `now`.
    fn put_at(&self, key: Key, rows: Rows, buckets: Arc<[BucketEnvelope]>, now: Instant) {
        let added = buckets.len();
        if added > MAX_BUCKETS {
            return;
        }
        let mut inner = self.lock();
        if inner
            .entries
            .get(&key)
            .is_some_and(|e| e.rows.sealed_end > rows.sealed_end)
        {
            return;
        }
        // The entry there was computed from other rows (a seal, a compaction, a quarantine or a retention pass changed
        // them since): this one replaces it, or nothing does.
        if let Some(old) = inner.entries.remove(&key) {
            inner.held = inner.held.saturating_sub(old.buckets.len());
        }
        let data = (key.day, rows.sealed_end);
        while inner.held.saturating_add(added) > MAX_BUCKETS {
            let Some((first, (day, end, used, _))) = inner
                .entries
                .iter()
                .map(|(k, e)| (*k, e.rank(k)))
                .min_by_key(|(_, rank)| *rank)
            else {
                break;
            };
            let idle = now.saturating_duration_since(used) >= IDLE;
            if (day, end) > data || ((day, end) == data && !idle) {
                return;
            }
            if let Some(gone) = inner.entries.remove(&first) {
                inner.held = inner.held.saturating_sub(gone.buckets.len());
            }
        }
        let turn = inner.next_turn();
        inner.entries.insert(
            key,
            Entry {
                rows,
                buckets,
                used: now,
                turn,
            },
        );
        inner.held = inner.held.saturating_add(added);
    }

    /// How the cache answered so far, and what it holds.
    pub fn stats(&self) -> SealedDayStats {
        SealedDayStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            buckets: self.lock().held,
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

    const HOUR: i64 = 3_600_000_000;
    const DAY: i64 = 24 * HOUR;

    /// A quarter of the bound.
    const QUARTER: usize = MAX_BUCKETS / 4;

    /// The key of `series` on day `day`.
    fn on(series: u32, day: i64) -> Key {
        Key {
            day: Timestamp::from_micros(day * DAY),
            ..key(series)
        }
    }

    /// The series of the entries held, in order.
    fn held(cache: &SealedDays) -> Vec<u32> {
        let mut series: Vec<u32> = cache.lock().entries.keys().map(|k| k.series.0).collect();
        series.sort_unstable();
        series
    }

    /// A round of more entries than the bound holds, all of one day and mark, asked again in the same order (the
    /// series picker of Measurements asks every series of the catalogue so, every 15 s over the 15-minute preset, in
    /// the 15 minutes after a seal): the second round finds the four entries the first one kept, and the other two are
    /// not kept. Evicted in the order they were stored, each entry left before the round asked for it again, and the
    /// second round found none.
    #[test]
    fn a_round_of_more_entries_than_the_bound_finds_what_it_kept() {
        let cache = SealedDays::default();
        let start = Instant::now();
        let round = |at: Instant| -> Vec<u32> {
            (0..6)
                .filter(|s| {
                    let hit = cache.get_at(key(*s), rows(1, 1), at).is_some();
                    if !hit {
                        cache.put_at(key(*s), rows(1, 1), buckets(QUARTER, 1), at);
                    }
                    hit
                })
                .collect()
        };
        assert_eq!(
            round(start),
            Vec::<u32>::new(),
            "the first round computes every entry"
        );
        assert_eq!(
            round(start + Duration::from_secs(15)),
            [0, 1, 2, 3],
            "the second finds the entries kept"
        );
        assert_eq!(cache.stats().buckets, MAX_BUCKETS);
    }

    /// To make room, the entries of the oldest data leave first: an earlier day's, then today's computed before a
    /// seal (an older sealed-until mark), whatever the order they were stored in; a new entry of data older than
    /// that of every kept entry is not kept.
    #[test]
    fn the_entries_of_the_oldest_data_leave_first() {
        let cache = SealedDays::default();
        let at = Instant::now();
        let today = |series: u32, mark: i64| {
            cache.put_at(
                on(series, 1),
                rows(DAY + mark * HOUR, 1),
                buckets(QUARTER, 1),
                at,
            );
        };
        today(1, 20);
        today(2, 16);
        cache.put_at(on(3, 0), rows(DAY, 1), buckets(QUARTER, 1), at);
        today(4, 20);
        assert_eq!(held(&cache), [1, 2, 3, 4]);
        today(5, 20);
        assert_eq!(held(&cache), [1, 2, 4, 5], "the earlier day left");
        today(6, 20);
        assert_eq!(
            held(&cache),
            [1, 4, 5, 6],
            "the entry of the older mark left"
        );
        cache.put_at(on(7, 0), rows(DAY, 1), buckets(QUARTER, 1), at);
        today(8, 16);
        assert_eq!(held(&cache), [1, 4, 5, 6], "older than every kept entry");
        assert_eq!(cache.stats().buckets, MAX_BUCKETS);
    }

    /// Of the entries of data as old as a new entry's, one that no request used for `IDLE` gives way to it, the one
    /// used least recently first; while each was used within `IDLE`, the new entry is not kept.
    #[test]
    fn an_entry_unused_for_idle_gives_way_to_a_new_one_of_data_as_old() {
        let cache = SealedDays::default();
        let start = Instant::now();
        let put = |series: u32, at: Instant| {
            cache.put_at(key(series), rows(1, 1), buckets(QUARTER, 1), at);
        };
        for series in 0..4 {
            put(series, start);
        }
        assert!(
            cache
                .get_at(key(1), rows(1, 1), start + Duration::from_secs(60))
                .is_some()
        );
        put(4, start + IDLE - Duration::from_secs(1));
        assert_eq!(held(&cache), [0, 1, 2, 3], "every entry used within IDLE");
        let later = start + IDLE;
        put(4, later);
        assert_eq!(
            held(&cache),
            [1, 2, 3, 4],
            "the first entry unused for IDLE"
        );
        put(5, later);
        put(6, later);
        assert_eq!(held(&cache), [1, 4, 5, 6], "then the next ones");
        put(7, later);
        assert_eq!(held(&cache), [1, 4, 5, 6], "the entry used later is kept");
    }

    /// A round no longer asked gives way a minute after its last use: the series picker asked six entries every 15 s
    /// and kept four; the entries of the charts asked after it closed, of data as old, are not kept while the
    /// picker's were used within the minute, and take their place from then on. With 15 minutes, the charts found no
    /// room for a quarter of an hour after the picker closed.
    #[test]
    fn a_round_no_longer_asked_gives_way_a_minute_after_its_last_use() {
        let cache = SealedDays::default();
        let start = Instant::now();
        let ask = |series: u32, s: u64| -> bool {
            let at = start + Duration::from_secs(s);
            let hit = cache.get_at(key(series), rows(1, 1), at).is_some();
            if !hit {
                cache.put_at(key(series), rows(1, 1), buckets(QUARTER, 1), at);
            }
            hit
        };
        for s in [0, 15, 30, 45] {
            for series in 0..6 {
                ask(series, s);
            }
        }
        let charts = |s: u64| -> Vec<u32> { [10, 11].into_iter().filter(|c| ask(*c, s)).collect() };
        assert_eq!(charts(75), Vec::<u32>::new(), "the first ask computes");
        assert_eq!(
            charts(90),
            Vec::<u32>::new(),
            "not kept 45 s after the picker's last use"
        );
        charts(105);
        assert_eq!(charts(120), [10, 11], "kept from a minute after it");
    }

    /// The cache holds at most `MAX_BUCKETS` buckets: an entry larger than the bound is not kept, even in an empty
    /// cache, and an entry stored again for its key replaces the one there, which then counts no more, even when every
    /// other kept entry is as new and in use.
    #[test]
    fn the_cache_holds_at_most_max_buckets() {
        let cache = SealedDays::default();
        let at = Instant::now();
        cache.put_at(key(9), rows(1, 1), buckets(MAX_BUCKETS + 1, 1), at);
        assert!(
            cache.get_at(key(9), rows(1, 1), at).is_none(),
            "too large to keep"
        );
        assert_eq!(cache.stats().buckets, 0);
        for series in 0..4 {
            cache.put_at(key(series), rows(1, 1), buckets(QUARTER, 1), at);
        }
        cache.put_at(key(2), rows(1, 2), buckets(QUARTER, 5), at);
        assert_eq!(
            cache.get_at(key(2), rows(1, 2), at).map(|b| b[0].count),
            Some(5),
            "replaced"
        );
        assert_eq!(held(&cache), [0, 1, 2, 3]);
        assert_eq!(cache.stats().buckets, MAX_BUCKETS);
    }
}
