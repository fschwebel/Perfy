//! One copy of the writer's open block for every reader of a database (V5.11, docs/dev/overhead.md §4.7 P1).
//!
//! A reader on its own connection sees the writer's open block only through the committed stage rows
//! ([`reader::open_block_from_stage`]). Rebuilt for each request, that costs the whole block (10-15 MB
//! near the end of a 4 h block) and 100-300 ms, per running request (BC-150). [`SharedOpenBlock`] keeps the
//! last replay instead, as a [`Version`]: the block, the largest stage row id of its snapshot and, per sample
//! group, the last row whose replay restored ticks of the group. Each request brings it up to date inside its own
//! read transaction. It reads the writer epoch, the sealed-until marks, the series catalogue and the largest stage
//! row id, never the whole stage index: the rows that hold a tick of a group sealed daily stay until 00:00 UTC,
//! 720 an hour, and with 14,340 of them a request took a median of 11 to 57 ms, most of it reading their index
//! (item 505, overhead.md §4.5). Then
//!
//! - **same**: the epoch, the marks and the largest id are the version's: the version is used as it is;
//! - **extend**: no mark moved back, and a mark rose or the largest id grew: a clone of the version (it shares
//!   the packed data, V5.10) drops the ticks the raised marks cover ([`OpenBlock::take_front`]) and replays the
//!   rows after the last row of the version that the marks do not cover, read with `id >` that row;
//! - otherwise (**rebuild**): a replay of every row from an empty version. This is the first request, a change
//!   of writer epoch, and a snapshot older than the version (its epoch or a mark lower, a group missing, or with
//!   the same marks a smaller largest id): that request gets its own rebuilt block, and the newer version stays
//!   current (R8-F01).
//!
//! One snapshot (BC-99): every input comes from the caller's read transaction, and the result equals
//! [`reader::open_block_from_stage`] on the same connection (property test in `shared_open_tests.rs`). The
//! argument rests on what changes the stage rows within one writer epoch (`job_state` `writer/epoch`, R8-F02):
//!
//! 1. A stage commit inserts a row. SQLite numbers it after every row present (`id INTEGER PRIMARY KEY` without
//!    AUTOINCREMENT: the largest id plus one), so the id of a deleted row comes back once no larger id remains.
//! 2. A seal raises a group's mark and, in the same transaction, deletes the rows that the marks then cover
//!    (every tick of the row before its group's mark). A seal always raises a mark.
//! 3. The rewrite of older blob formats (`migrate::rewrite_pass`, in the writer's maintenance passes) writes a
//!    row's bytes again, with the same groups, ticks and samples.
//! 4. Everything else increments the epoch in its transaction: a writer's start
//!    ([`crate::writer::Writer::resume`]; a second writer on the file starts the same way) and the quarantine of a
//!    stage row ([`crate::quarantine::move_row`]).
//!
//! So between the version's snapshot and a snapshot of the same epoch with the same marks, only stage commits
//! were made, in one direction or the other: the snapshot with the larger largest id holds the other's rows and
//! the rows after that id, and with the same largest id both hold the same rows. With a mark raised, the snapshot
//! is the newer one: every row of the version that its marks do not cover is still there, unchanged, and every
//! row inserted since comes after the last of them, `after`. The rows after `after` are new rows and rows of the
//! version that the marks cover, which restore nothing. To find `after` without the rows, the version keeps per
//! group the last row whose replay restored ticks of the group: a replay restores only ticks at or after the mark
//! and after those the block holds ([`OpenBlock::restore`]), so the restored ticks of a group grow with the row
//! id, and a group's mark leaves a row of the group uncovered only if it leaves that last row uncovered. A version
//! names its rows that do not replay ([`Version::skipped`], counted as a rebuild counts them), since the writer's
//! start can leave one in the table for good (a damaged number, `stage_rows::number_fits`). It is kept with at most
//! [`SKIPPED_MAX`] of them.
//!
//! A damaged file can hold rows whose numbers do not increase (BC-3746), where the search for the rows after a number
//! can miss some or give held ones again. A replay that meets such numbers is done again over every row, which reads
//! them in stored order whatever their numbers. The result is kept as a version out of order
//! ([`Version::out_of_order`]). It holds every row of its snapshot, so a request finds it the same as long as the marks
//! and the largest number are, and extends it with the rows after that number, all new. Once a mark rose, its rows'
//! numbers would have to tell which rows are left: it is rebuilt.
//!
//! Not detected: a change of the stage rows within one epoch that none of 1-4 makes, that is another program
//! writing the database while the collector runs (only SYSTEM, the Administrators and the collector's service may
//! write the data folder, security-architecture.md). The shared copy may then keep the samples of a row deleted or
//! rewritten that way, or miss a row that the writer then numbers like a deleted one, until the seal that covers
//! those rows or the next writer start, which rebuilds it. The writer seals from its own memory, neither from the
//! stage rows nor from this copy. Still found: a mark that moved back, a missing group, with the same marks a
//! largest id below the version's (taken for an older snapshot) and, after a seal, a largest id below the last row
//! that the marks leave uncovered (a rebuild). Up to item 505, each request compared the version with the whole
//! stage index (ids, tick spans and sizes).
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
use crate::stage_rows::StageData;
use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Resolution;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The open block as one snapshot's stage rows and marks replay it.
#[derive(Debug, Default)]
pub struct Version {
    block: OpenBlock,
    /// The largest stage row id of the snapshot (`None`: no stage row).
    last_id: Option<i64>,
    /// Per sample group, the last stage row whose replay restored ticks of the group: its id and its last tick
    /// of the group. An entry the group's mark covers is dropped, so there is at most one entry per group.
    latest: BTreeMap<GroupId, (i64, Timestamp)>,
    /// The sealed-until mark of every group of the snapshot.
    marks: BTreeMap<GroupId, Option<Timestamp>>,
    /// The writer epoch of the snapshot ([`crate::writer::EPOCH_KEY`]).
    epoch: Option<i64>,
    /// The rows of the snapshot that did not replay, by id, at most [`SKIPPED_MAX`] in a kept version.
    skipped: Vec<i64>,
    /// The numbers of the snapshot's rows do not increase in stored order: one is damaged.
    out_of_order: bool,
}

/// The most rows that do not replay in a version kept for the next requests.
const SKIPPED_MAX: usize = 64;

impl Version {
    pub fn block(&self) -> &OpenBlock {
        &self.block
    }
}

/// The open block a view reads: the shared version, or a replay of its own (more than [`SKIPPED_MAX`] rows that did not
/// replay, or a table that changed since the snapshot).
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

    /// Stage rows that could not be replayed.
    pub fn skipped(&self) -> usize {
        match self {
            OpenRead::Shared(v) => v.skipped.len(),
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
    /// Results that were not kept (an older snapshot, too many rows that did not replay, or another request stored its
    /// version first).
    pub not_kept: u64,
}

/// The readers' shared copy of the open block of one database (see the module documentation).
#[derive(Debug, Default)]
pub struct SharedOpenBlock {
    current: Mutex<Option<Arc<Version>>>,
    /// The sealed part of the days a tiered query computes, kept for every view of this database
    /// ([`crate::sealed_days`]).
    sealed_days: Arc<crate::sealed_days::SealedDays>,
    /// The sealed part of the label rollups of the days computed from raw data, kept for every view of this
    /// database ([`crate::sealed_label_days`]).
    sealed_label_days: crate::sealed_label_days::SealedLabelDays,
    same: AtomicU64,
    extended: AtomicU64,
    rebuilt: AtomicU64,
    not_kept: AtomicU64,
}

/// What a snapshot holds, without the stage rows.
struct Snapshot {
    epoch: Option<i64>,
    series: Vec<(SeriesId, SeriesInfo)>,
    marks: BTreeMap<GroupId, Option<Timestamp>>,
    /// The largest stage row id (`None`: no stage row).
    last_id: Option<i64>,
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
        // One step down the rowid tree, whatever the number of rows.
        let last_id = conn.query_row("SELECT max(id) FROM stage", [], |r| r.get(0))?;
        Ok(Snapshot {
            epoch: crate::writer::epoch(conn)?,
            series,
            marks,
            last_id,
        })
    }

    fn mark(&self, group: GroupId) -> Option<Timestamp> {
        self.marks.get(&group).copied().flatten()
    }

    /// Whether the snapshot's mark of `group` leaves a row whose last tick of the group is `last` uncovered.
    fn leaves(&self, group: GroupId, last: Timestamp) -> bool {
        self.mark(group).is_none_or(|m| last >= m)
    }
}

/// How a snapshot relates to a version.
enum Plan {
    Same,
    /// Replay the snapshot's rows after `after` (`None`: every row) onto a clone of the version.
    Extend {
        after: Option<i64>,
    },
    /// The version cannot be extended to the snapshot. `older`: the snapshot is older than the version, so the
    /// rebuilt block is not kept (R8-F01); otherwise the stage rows are not what the writer leaves, and the
    /// rebuild replaces the version.
    Rebuild {
        older: bool,
    },
}

fn plan(version: &Version, snap: &Snapshot) -> Plan {
    // Another writer run, or a stage row quarantined: what the version replayed may have changed (R8-F02).
    if snap.epoch != version.epoch {
        return Plan::Rebuild {
            older: snap.epoch < version.epoch,
        };
    }
    let mut raised = false;
    for (group, mark) in &version.marks {
        // `None` (nothing sealed) is below every mark.
        match snap.marks.get(group) {
            Some(now) if now == mark => {}
            Some(now) if now > mark => raised = true,
            // A mark never moves back and a group is never deleted: the snapshot is older.
            _ => return Plan::Rebuild { older: true },
        }
    }
    // A group registered since the version's snapshot; one with a mark was sealed since.
    let mut added = false;
    for (group, mark) in &snap.marks {
        if !version.marks.contains_key(group) {
            added = true;
            raised |= mark.is_some();
        }
    }
    if !raised {
        // No seal between the two snapshots: only stage commits, each numbering its row after every row present.
        return match snap.last_id.cmp(&version.last_id) {
            std::cmp::Ordering::Less => Plan::Rebuild { older: true },
            std::cmp::Ordering::Equal if !added => Plan::Same,
            _ => Plan::Extend {
                after: version.last_id,
            },
        };
    }
    // A seal since: the snapshot is the newer one. The last row of the version that its marks do not cover is
    // the last row of its group among the version's entries (module documentation); damaged numbers do not tell it.
    if version.out_of_order {
        return Plan::Rebuild { older: false };
    }
    let after = version
        .latest
        .iter()
        .filter(|(group, (_, last))| snap.leaves(**group, *last))
        .map(|(_, (id, _))| *id)
        .max();
    // That row is still there, so no id is larger than the snapshot's largest (`None` is below every id).
    if after > snap.last_id {
        return Plan::Rebuild { older: false };
    }
    Plan::Extend { after }
}

/// Brings a clone of `base` to the snapshot: registers the catalogue, drops the ticks the raised marks
/// cover, and replays the rows after `after` (`None`: every row). Returns the version, and how the rows given lie.
fn extend(
    conn: &Connection,
    base: &Version,
    snap: &Snapshot,
    after: Option<i64>,
) -> Result<(Version, Given), ReadError> {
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
    let mut latest: BTreeMap<GroupId, (i64, Timestamp)> = base
        .latest
        .iter()
        .filter(|(group, (_, last))| snap.leaves(**group, *last))
        .map(|(group, entry)| (*group, *entry))
        .collect();
    // The base's rows that did not replay and that are not read again below, unless a seal deleted them since (the
    // writer may have replayed a row before it was damaged). A base out of order is extended with new rows alone and
    // no seal since (`plan`), so all of its rows count.
    let mut skipped = Vec::new();
    for id in &base.skipped {
        if base.out_of_order
            || after.is_some_and(|a| *id <= a)
                && conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM stage WHERE id = ?1)",
                    [id],
                    |r| r.get::<_, bool>(0),
                )?
        {
            skipped.push(*id);
        }
    }
    let mut ordered = true;
    let mut previous = after;
    crate::stage_rows::for_each(conn, after, |row| {
        let id = row.id;
        if previous.is_some_and(|p| id <= p) || snap.last_id.is_none_or(|last| id > last) {
            ordered = false;
        }
        previous = Some(id);
        // Item 635 (BC-3426): data that is no blob is a row that does not replay, as `reader::open_block_from_stage`
        // takes it.
        let StageData::Blob(blob) = row.data else {
            skipped.push(id);
            return;
        };
        match block.replay_stage_row(blob, |g| snap.marks.get(&g).copied()) {
            Ok(last) => {
                for (group, tick) in last {
                    // The row restored ticks of the group exactly when its last one is at or after the mark.
                    if snap.leaves(group, tick) {
                        latest.insert(group, (id, tick));
                    }
                }
            }
            Err(_) => skipped.push(id),
        }
    })?;
    let given = Given {
        ordered,
        to_the_last: previous == snap.last_id,
    };
    Ok((
        Version {
            block,
            last_id: snap.last_id,
            latest,
            marks: snap.marks.clone(),
            epoch: snap.epoch,
            skipped,
            out_of_order: !ordered || base.out_of_order,
        },
        given,
    ))
}

/// How the rows lie that a replay was given after a number ([`extend`]).
struct Given {
    /// Their numbers increase from that number on and none is above the snapshot's largest, as the writer leaves them.
    /// Otherwise one is damaged, and the search may have given rows that the base already holds (security review
    /// stage-1, BC-3746).
    ordered: bool,
    /// The last of them has the snapshot's largest number, which is that of the table's last row. Otherwise the search
    /// missed rows, or the table changed since the snapshot.
    to_the_last: bool,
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
        self.read_after(conn, &snap)
    }

    /// [`SharedOpenBlock::read`] once the snapshot's catalogue, marks, epoch and largest id are read: uses, extends
    /// or rebuilds the current version, and keeps the result when it may.
    fn read_after(&self, conn: &Connection, snap: &Snapshot) -> Result<OpenRead, ReadError> {
        let base = self.current();
        let empty = Version::default();
        let mut keep = true;
        let (from, after) = match base.as_ref().map(|v| (v, plan(v, snap))) {
            Some((v, Plan::Same)) => {
                self.same.fetch_add(1, Ordering::Relaxed);
                return Ok(OpenRead::Shared(Arc::clone(v)));
            }
            Some((v, Plan::Extend { after })) => {
                self.extended.fetch_add(1, Ordering::Relaxed);
                (&**v, after)
            }
            Some((_, Plan::Rebuild { older })) => {
                self.rebuilt.fetch_add(1, Ordering::Relaxed);
                keep = !older;
                (&empty, None)
            }
            None => {
                self.rebuilt.fetch_add(1, Ordering::Relaxed);
                (&empty, None)
            }
        };
        let (mut version, mut given) = extend(conn, from, snap, after)?;
        if !(given.ordered && given.to_the_last) && after.is_some() {
            (version, given) = extend(conn, &empty, snap, None)?;
        }
        // No version names a largest number that is not that of its last row.
        if version.skipped.len() > SKIPPED_MAX || !given.to_the_last {
            self.not_kept.fetch_add(1, Ordering::Relaxed);
            return Ok(OpenRead::Own(StageReplay {
                block: version.block,
                skipped: version.skipped.len(),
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

    /// The readers' kept sealed part of the label rollups of this database.
    pub(crate) fn sealed_label_days(&self) -> &crate::sealed_label_days::SealedLabelDays {
        &self.sealed_label_days
    }

    /// How the kept sealed part of the label rollups answered so far, and what it holds.
    pub fn sealed_label_day_stats(&self) -> crate::sealed_label_days::SealedLabelDayStats {
        self.sealed_label_days.stats()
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
