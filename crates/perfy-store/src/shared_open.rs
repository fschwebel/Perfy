//! One copy of the writer's open block for every reader of a database (V5.11, docs/dev/overhead.md §4.7 P1).
//!
//! A reader on its own connection sees the writer's open block only through the committed stage rows
//! ([`reader::open_block_from_stage`]). Rebuilt for each request, that costs the whole block (10-15 MB
//! near the end of a 4 h block) and 100-300 ms, per running request (BC-150). [`SharedOpenBlock`] keeps the
//! last replay instead, as a [`Version`]: the block and, per stage row it replayed, the row's identity and
//! the last tick of each group it holds. Each request brings it up to date inside its own read
//! transaction: it reads the sealed-until marks, the series catalogue and the stage index (`id`, `t0`,
//! `t1`, `length(data)`, no blob), then
//!
//! - **same**: the index and the marks are the version's: the version is used as it is;
//! - **extend**: the marks did not move back and every row of the version that the marks do not cover is
//!   still there, unchanged, before every other row: a clone of the version (it shares the packed data,
//!   V5.10) drops the ticks the raised marks cover ([`OpenBlock::take_front`]) and replays only the other
//!   rows, read with `id >` the last row kept;
//! - otherwise (**rebuild**): a replay of every row from an empty version, as before. This is the first
//!   request, and a snapshot older than the version (its marks lower, or rows of the version missing): that
//!   request gets its own rebuilt block, and the newer version stays current (R8-F01).
//!
//! Writer epoch (R8-F02): the snapshot also holds the writer epoch (`job_state` `writer/epoch`), which every
//! writer start and every quarantined stage row increments. A version is extended only within its epoch; an
//! older epoch is an older snapshot, a newer one a rebuild that replaces the version.
//!
//! One snapshot (BC-99): every input comes from the caller's read transaction, and a version is used only
//! when it is what a full replay of that snapshot gives: the result equals
//! [`reader::open_block_from_stage`] on the same connection (property test in `shared_open_tests.rs`). The
//! argument for the row identities: within one epoch, the writer deletes a stage row only when the
//! sealed-until marks cover every tick it holds (the seal's transaction raises the mark and deletes the rows
//! it covers); a quarantine or another writer's start changes the epoch. So
//! a row of a version that the snapshot's marks do not cover cannot have been deleted, and its id still
//! names the same row (the key is checked as well); a covered row's id may name a new row (SQLite reuses
//! the largest id once its row is deleted), which is then replayed like any new row. A version is kept only
//! if every row replayed: with a row that does not, the request gets its own result (its rows counted as
//! skipped, as before) and the next request extends the same version again.
//!
//! Concurrency: the mutex guards only the pointer to the current version (no reading, decoding or copying
//! under it). A request holds its version through an `Arc` for as long as its view lives, so an update by
//! another request never changes what it reads; versions share the packed data, and each costs its ticks
//! and the open interval of its columns. Two requests that update at the same time each build their own
//! version; the first stored wins, the other is used by its request only. The writer thread never touches
//! this type.

use crate::open_block::{OpenBlock, SeriesInfo};
use crate::reader::{ReadError, StageReplay};
use crate::seal;
use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// What identifies a stage row besides its id: its tick span and its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowKey {
    t0: i64,
    t1: i64,
    len: i64,
}

/// A stage row replayed into a version.
#[derive(Debug, Clone)]
struct Applied {
    key: RowKey,
    /// The last tick of each group in the row (all of it, sealed part included).
    last: Vec<(GroupId, Timestamp)>,
}

/// The open block as one snapshot's stage rows and marks replay it.
#[derive(Debug, Default)]
pub struct Version {
    block: OpenBlock,
    rows: BTreeMap<i64, Applied>,
    /// The sealed-until mark of every group of the snapshot.
    marks: BTreeMap<GroupId, Option<Timestamp>>,
    /// The writer epoch of the snapshot ([`crate::writer::EPOCH_KEY`]).
    epoch: Option<i64>,
}

impl Version {
    pub fn block(&self) -> &OpenBlock {
        &self.block
    }
}

/// The open block a view reads: the shared version, or a replay of its own (an older snapshot, or stage
/// rows that did not replay).
#[derive(Debug)]
pub enum OpenRead {
    Shared(Arc<Version>),
    Own(StageReplay),
}

impl OpenRead {
    pub fn block(&self) -> &OpenBlock {
        match self {
            OpenRead::Shared(v) => &v.block,
            OpenRead::Own(r) => &r.block,
        }
    }

    /// Stage rows that could not be replayed (always 0 for a shared version).
    pub fn skipped(&self) -> usize {
        match self {
            OpenRead::Shared(_) => 0,
            OpenRead::Own(r) => r.skipped,
        }
    }
}

/// How the requests were answered (for tests and measurements).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SharedStats {
    /// The current version as it was.
    pub same: u64,
    /// A version extended from the current one.
    pub extended: u64,
    /// A replay of every stage row.
    pub rebuilt: u64,
    /// Results that were not kept (an older snapshot, a row that did not replay, or another request stored
    /// its version first).
    pub not_kept: u64,
}

/// The readers' shared copy of the open block of one database (see the module documentation).
#[derive(Debug, Default)]
pub struct SharedOpenBlock {
    current: Mutex<Option<Arc<Version>>>,
    /// The sealed part of the days a tiered query computes, kept for every view of this database
    /// ([`crate::sealed_days`]).
    sealed_days: Arc<crate::sealed_days::SealedDays>,
    same: AtomicU64,
    extended: AtomicU64,
    rebuilt: AtomicU64,
    not_kept: AtomicU64,
}

/// What a snapshot holds, without the stage blobs.
struct Snapshot {
    epoch: Option<i64>,
    series: Vec<(SeriesId, SeriesInfo)>,
    marks: BTreeMap<GroupId, Option<Timestamp>>,
    index: BTreeMap<i64, RowKey>,
}

impl Snapshot {
    fn read(conn: &Connection) -> Result<Snapshot, ReadError> {
        let mut series = Vec::new();
        {
            let mut st = conn.prepare("SELECT id, sample_group, scale FROM series ORDER BY id")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let (id, group, scale): (SeriesId, i64, f64) =
                    (SeriesId(r.get(0)?), r.get(1)?, r.get(2)?);
                let resolution = Resolution::new(scale).ok_or(ReadError::BadScale(id))?;
                let group = u16::try_from(group).map_err(|_| ReadError::UnknownSeries(id))?;
                series.push((
                    id,
                    SeriesInfo {
                        group: GroupId(group),
                        resolution,
                    },
                ));
            }
        }
        let mut marks = BTreeMap::new();
        let groups: Vec<i64> = {
            let mut st = conn.prepare("SELECT id FROM sample_group ORDER BY id")?;
            st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
        };
        for group in groups {
            let Ok(group) = u16::try_from(group).map(GroupId) else {
                continue;
            };
            marks.insert(group, seal::sealed_until(conn, group)?);
        }
        let mut index = BTreeMap::new();
        {
            let mut st = conn.prepare("SELECT id, t0, t1, length(data) FROM stage ORDER BY id")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                index.insert(
                    r.get::<_, i64>(0)?,
                    RowKey {
                        t0: r.get(1)?,
                        t1: r.get(2)?,
                        len: r.get(3)?,
                    },
                );
            }
        }
        Ok(Snapshot {
            epoch: crate::writer::epoch(conn)?,
            series,
            marks,
            index,
        })
    }

    fn mark(&self, group: GroupId) -> Option<Timestamp> {
        self.marks.get(&group).copied().flatten()
    }
}

/// How a snapshot relates to a version.
enum Plan {
    Same,
    /// Keep these rows of the version; replay the snapshot's rows after `after` (the last row kept).
    Extend {
        kept: BTreeSet<i64>,
        after: Option<i64>,
    },
    /// The version cannot be extended to the snapshot. `older`: the snapshot is older than the version (a
    /// mark lower, or a row the marks do not cover gone), so the rebuilt block is not kept (R8-F01);
    /// otherwise the stage rows changed in a way the writer does not change them, and the rebuild replaces
    /// the version.
    Rebuild {
        older: bool,
    },
}

fn plan(version: &Version, snap: &Snapshot) -> Plan {
    // Another writer run, or a stage row quarantined: the row identities no longer hold (R8-F02).
    if snap.epoch != version.epoch {
        return Plan::Rebuild {
            older: snap.epoch < version.epoch,
        };
    }
    for (group, mark) in &version.marks {
        // `None` (nothing sealed) is below every mark; a group never disappears.
        match snap.marks.get(group) {
            Some(now) if now >= mark => {}
            Some(_) => return Plan::Rebuild { older: true },
            None => return Plan::Rebuild { older: false },
        }
    }
    let covered = |row: &Applied| {
        row.last
            .iter()
            .all(|(g, last)| snap.mark(*g).is_some_and(|m| *last < m))
    };
    let mut kept = BTreeSet::new();
    let mut dropped = 0usize;
    for (id, row) in &version.rows {
        if covered(row) {
            dropped += 1;
            continue;
        }
        match snap.index.get(id) {
            Some(key) if *key == row.key => {
                kept.insert(*id);
            }
            // A row the marks do not cover is gone: the snapshot is older (the writer deletes only covered
            // rows, W2 of the R8 review).
            None => return Plan::Rebuild { older: true },
            Some(_) => return Plan::Rebuild { older: false },
        }
    }
    let after = kept.last().copied();
    let mut new_rows = snap.index.keys().filter(|id| !kept.contains(id));
    if let Some(after) = after
        && new_rows.clone().any(|id| *id <= after)
    {
        return Plan::Rebuild { older: false };
    }
    let marks_same = version.marks.len() == snap.marks.len()
        && version
            .marks
            .iter()
            .all(|(g, m)| snap.marks.get(g) == Some(m));
    if dropped == 0 && new_rows.next().is_none() && marks_same {
        return Plan::Same;
    }
    Plan::Extend { kept, after }
}

/// Brings a clone of `base` to the snapshot: registers the catalogue, drops the ticks the raised marks
/// cover and the rows they cover, and replays the rows after `after`. Returns the version and the number of
/// rows that did not replay.
fn extend(
    conn: &Connection,
    base: &Version,
    snap: &Snapshot,
    kept: &BTreeSet<i64>,
    after: Option<i64>,
) -> Result<(Version, usize), ReadError> {
    let mut block = base.block.clone();
    for (id, info) in &snap.series {
        block.register(*id, *info);
    }
    for (group, mark) in &snap.marks {
        let Some(mark) = mark else { continue };
        if base.marks.get(group).copied().flatten() == Some(*mark) {
            continue;
        }
        if let Some((ticks, _)) = block.group(*group) {
            let n = ticks.partition_point(|t| t < mark);
            block.take_front(*group, n);
        }
    }
    let mut rows: BTreeMap<i64, Applied> = base
        .rows
        .iter()
        .filter(|(id, _)| kept.contains(id))
        .map(|(id, row)| (*id, row.clone()))
        .collect();
    let mut skipped = 0;
    let mut st = conn.prepare("SELECT id, data FROM stage WHERE id > ?1 ORDER BY id")?;
    let mut found = st.query([after.unwrap_or(i64::MIN)])?;
    while let Some(r) = found.next()? {
        let id: i64 = r.get(0)?;
        let blob: Vec<u8> = r.get(1)?;
        let Some(key) = snap.index.get(&id).copied() else {
            // Not possible within one transaction; count it rather than trust the version.
            skipped += 1;
            continue;
        };
        match block.replay_stage_row(&blob, |g| snap.marks.get(&g).copied()) {
            Ok(last) => {
                rows.insert(id, Applied { key, last });
            }
            Err(_) => skipped += 1,
        }
    }
    Ok((
        Version {
            block,
            rows,
            marks: snap.marks.clone(),
            epoch: snap.epoch,
        },
        skipped,
    ))
}

impl SharedOpenBlock {
    pub fn new() -> SharedOpenBlock {
        SharedOpenBlock::default()
    }

    fn current(&self) -> Option<Arc<Version>> {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Keeps `version` unless another request replaced `base` in the meantime.
    fn store(&self, base: Option<&Arc<Version>>, version: &Arc<Version>) -> bool {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        let unchanged = match (current.as_ref(), base) {
            (None, _) => true,
            (Some(c), Some(b)) => Arc::ptr_eq(c, b),
            (Some(_), None) => false,
        };
        if unchanged {
            *current = Some(Arc::clone(version));
        }
        unchanged
    }

    /// The open block as the snapshot of `conn`'s read transaction holds it (the caller keeps one read
    /// transaction open around this call and every read of the result, BC-99).
    pub fn read(&self, conn: &Connection) -> Result<OpenRead, ReadError> {
        let snap = Snapshot::read(conn)?;
        let base = self.current();
        let empty = Version::default();
        let mut keep = true;
        let (from, kept, after) = match base.as_ref().map(|v| (v, plan(v, &snap))) {
            Some((v, Plan::Same)) => {
                self.same.fetch_add(1, Ordering::Relaxed);
                return Ok(OpenRead::Shared(Arc::clone(v)));
            }
            Some((v, Plan::Extend { kept, after })) => {
                self.extended.fetch_add(1, Ordering::Relaxed);
                (&**v, kept, after)
            }
            Some((_, Plan::Rebuild { older })) => {
                self.rebuilt.fetch_add(1, Ordering::Relaxed);
                keep = !older;
                (&empty, BTreeSet::new(), None)
            }
            None => {
                self.rebuilt.fetch_add(1, Ordering::Relaxed);
                (&empty, BTreeSet::new(), None)
            }
        };
        let (version, skipped) = extend(conn, from, &snap, &kept, after)?;
        if skipped > 0 {
            self.not_kept.fetch_add(1, Ordering::Relaxed);
            return Ok(OpenRead::Own(StageReplay {
                block: version.block,
                skipped,
            }));
        }
        let version = Arc::new(version);
        if !keep || !self.store(base.as_ref(), &version) {
            self.not_kept.fetch_add(1, Ordering::Relaxed);
        }
        Ok(OpenRead::Shared(version))
    }

    /// The readers' cache of sealed days of this database.
    pub(crate) fn sealed_days(&self) -> Arc<crate::sealed_days::SealedDays> {
        Arc::clone(&self.sealed_days)
    }

    /// How the cache of sealed days answered so far, and what it holds.
    pub fn sealed_day_stats(&self) -> crate::sealed_days::SealedDayStats {
        self.sealed_days.stats()
    }

    /// How the requests were answered so far.
    pub fn stats(&self) -> SharedStats {
        SharedStats {
            same: self.same.load(Ordering::Relaxed),
            extended: self.extended.load(Ordering::Relaxed),
            rebuilt: self.rebuilt.load(Ordering::Relaxed),
            not_kept: self.not_kept.load(Ordering::Relaxed),
        }
    }

    /// The heap bytes of the current version and the part of them shared with other versions (`None`:
    /// no version yet).
    pub fn held_bytes(&self) -> Option<(usize, usize)> {
        let v = self.current()?;
        Some((v.block.heap_bytes(), v.block.shared_bytes()))
    }
}

#[cfg(test)]
#[path = "shared_open_tests.rs"]
mod tests;
