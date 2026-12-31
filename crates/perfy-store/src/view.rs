//! A read-only view of the store for queries outside the writer thread: the console host's `query`
//! commands and the pipe server's query pool, among others (storage.md §11).
//!
//! The view owns a connection opened with [`Access::ReadOnly`] and answers through store functions, so a
//! caller never names a SQLite type. The writer's open block is rebuilt from the committed stage rows on
//! first use ([`reader::open_block_from_stage`]), so reads and queries include every sample up to the last
//! stage commit; catalogue and statistics queries do not need it. A view opened with
//! [`StoreView::open_shared`] takes it from the readers' shared copy instead, brought up to date with the
//! stage rows committed since the previous request ([`SharedOpenBlock`], V5.11): one copy for every view
//! and milliseconds per request instead of a rebuild.
//!
//! One snapshot (BC-99): the view holds one read transaction from [`StoreView::open`] until it is dropped, so
//! every answer, the stage replay and the sealed blocks alike, comes from the database as it was when the view
//! opened. Read separately, a seal committed between the stage replay and a block read would show the sealed
//! ticks twice (out of time order). Open a new view to see later commits, and drop a view promptly: an open
//! read transaction keeps the WAL from being checkpointed past it.

/// What a read of every row of a table refused (item 519): the inventory's and the events' for the store's health
/// report ([`StoreView::inventory_refused_rows`], [`StoreView::event_refused_rows`]).
pub use crate::capped::RowsRefused;
use crate::catalogue::{self, CatalogueError, GroupEntry, SeriesEntry};
use crate::db::{self, Access, DbError};
use crate::event::{self, Event, GapCauses, GapPart, GapSlack};
use crate::open_block::OpenBlock;
use crate::proc_query::{self, ProcRead, TopBy, TopProcesses};
use crate::query::{self, Gap, QueryError, QueryResult};
use crate::reader::{self, RawRead, ReadError};
use crate::shared_open::{OpenRead, SharedOpenBlock};
use crate::stats::{self, Efficiency};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use rusqlite::Connection;
use std::cell::{OnceCell, RefCell};
use std::fmt;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug)]
pub enum ViewError {
    Db(DbError),
    Catalogue(CatalogueError),
    Read(ReadError),
    Query(QueryError),
    Job(crate::jobs::JobError),
    /// The job's caller gave up ([`crate::interrupt`]).
    Interrupted,
    /// A label block of the relabel that does not decode ([`crate::relabel`]).
    Relabel(crate::relabel::RelabelError),
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ViewError::Db(e) => write!(f, "{e}"),
            ViewError::Catalogue(e) => write!(f, "{e}"),
            ViewError::Read(e) => write!(f, "{e}"),
            ViewError::Query(e) => write!(f, "{e}"),
            ViewError::Job(e) => write!(f, "{e}"),
            ViewError::Interrupted => write!(f, "the read was interrupted: its caller timed out"),
            ViewError::Relabel(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ViewError {}

impl ViewError {
    /// Whether the read stopped because its job's caller gave up ([`crate::interrupt`]): the job's interrupt is set, or
    /// the error is that of an interrupted statement.
    pub fn is_interrupt(&self) -> bool {
        let sqlite = match self {
            ViewError::Interrupted => return true,
            ViewError::Db(DbError::Sqlite(e))
            | ViewError::Read(ReadError::Sqlite(e))
            | ViewError::Query(QueryError::Sqlite(e))
            | ViewError::Query(QueryError::Read(ReadError::Sqlite(e))) => Some(e),
            _ => None,
        };
        crate::interrupt::interrupted() || sqlite.is_some_and(crate::interrupt::is_interrupt)
    }
}

impl From<DbError> for ViewError {
    fn from(e: DbError) -> Self {
        ViewError::Db(e)
    }
}

impl From<CatalogueError> for ViewError {
    fn from(e: CatalogueError) -> Self {
        ViewError::Catalogue(e)
    }
}

impl From<ReadError> for ViewError {
    fn from(e: ReadError) -> Self {
        ViewError::Read(e)
    }
}

impl From<QueryError> for ViewError {
    fn from(e: QueryError) -> Self {
        ViewError::Query(e)
    }
}

impl From<rusqlite::Error> for ViewError {
    fn from(e: rusqlite::Error) -> Self {
        ViewError::Db(DbError::Sqlite(e))
    }
}

impl From<crate::relabel::RelabelError> for ViewError {
    fn from(e: crate::relabel::RelabelError) -> Self {
        ViewError::Relabel(e)
    }
}

/// The page counts of the database file ([`StoreView::pages`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pages {
    /// Bytes per page.
    pub page_size: u64,
    /// Pages of the database, free pages included.
    pub page_count: u64,
    /// Free pages (kept by incremental auto-vacuum until a vacuum step).
    pub freelist_count: u64,
}

/// A read-only view of one database.
pub struct StoreView {
    conn: Connection,
    /// The readers' shared copy of the open block (`None`: the view rebuilds its own).
    shared: Option<Arc<SharedOpenBlock>>,
    replay: OnceCell<OpenRead>,
    /// What the queries of this snapshot share: the marks they read and the readers' cache of sealed days.
    memo: query::SnapshotMemo,
    /// The events the gap parts were named from (see [`StoreView::gap_parts`]).
    gap_events: RefCell<Option<GapEvents>>,
    /// Reads of the events by [`StoreView::gap_parts`] (test seam).
    #[cfg(test)]
    gap_reads: std::cell::Cell<u32>,
}

/// The events of `[from, to]` as the gap parts read them: the last recording change at or before `from`, then the
/// events of the range.
struct GapEvents {
    from: Timestamp,
    to: Timestamp,
    causes: GapCauses,
}

impl StoreView {
    /// Opens the database at `path` read-only (it must exist and be a Perfy database of this schema).
    pub fn open(path: &Path) -> Result<StoreView, ViewError> {
        StoreView::open_with(path, None)
    }

    /// Opens the database at `path` read-only; the open block comes from `shared`, the copy that every
    /// view of this database opened this way uses (the collector keeps one for its pipe requests).
    pub fn open_shared(path: &Path, shared: &Arc<SharedOpenBlock>) -> Result<StoreView, ViewError> {
        StoreView::open_with(path, Some(Arc::clone(shared)))
    }

    /// Opens the database at `path` read-only without the open block: every read sees the sealed data only, and
    /// no stage row is replayed (the relabel's views, RELABEL, which read sealed blocks).
    pub fn open_sealed(path: &Path) -> Result<StoreView, ViewError> {
        let view = StoreView::open_with(path, None)?;
        let _ = view
            .replay
            .set(OpenRead::Own(reader::StageReplay::default()));
        Ok(view)
    }

    fn open_with(
        path: &Path,
        shared: Option<Arc<SharedOpenBlock>>,
    ) -> Result<StoreView, ViewError> {
        let conn = db::open(path, Access::ReadOnly)?;
        // Inside a job's interrupt scope, the job's caller can stop this view's statements (T3-F01).
        if !crate::interrupt::register(&conn) {
            return Err(ViewError::Interrupted);
        }
        // A deferred transaction takes its snapshot at its first read: read now, so that the snapshot is the
        // database at opening, whatever is asked first.
        conn.execute_batch("BEGIN")?;
        conn.query_row("SELECT count(*) FROM sample_group", [], |r| {
            r.get::<_, i64>(0)
        })?;
        let memo = match &shared {
            Some(shared) => query::SnapshotMemo::with_sealed_days(shared.sealed_days()),
            None => query::SnapshotMemo::default(),
        };
        Ok(StoreView {
            conn,
            shared,
            replay: OnceCell::new(),
            memo,
            gap_events: RefCell::new(None),
            #[cfg(test)]
            gap_reads: std::cell::Cell::new(0),
        })
    }

    /// Every series of the catalogue, by id.
    pub fn series(&self) -> Result<Vec<SeriesEntry>, ViewError> {
        Ok(catalogue::load(&self.conn)?)
    }

    /// Every sample group, by id.
    pub fn groups(&self) -> Result<Vec<GroupEntry>, ViewError> {
        Ok(catalogue::load_groups(&self.conn)?)
    }

    /// Row, byte and sample counts per tier.
    pub fn efficiency(&self) -> Result<Efficiency, ViewError> {
        Ok(stats::efficiency(&self.conn)?)
    }

    /// The oldest row of each retention tier (item 219).
    pub fn tier_span(&self) -> Result<stats::TierSpan, ViewError> {
        Ok(stats::tier_span(&self.conn)?)
    }

    /// The bytes of a recorded day per retention tier and the recording share at `now` (#87).
    pub fn history_profile(&self, now: Timestamp) -> Result<stats::HistoryProfile, ViewError> {
        Ok(stats::history_profile(&self.conn, now)?)
    }

    /// [`StoreView::efficiency`] and [`StoreView::history_profile`] from one walk of the chunk table
    /// ([`stats::totals`]): for a caller that shows both (Diagnostics and the Settings page).
    pub fn totals(&self, now: Timestamp) -> Result<stats::Totals, ViewError> {
        Ok(stats::totals(&self.conn, now)?)
    }

    /// The open block as of the view's snapshot (at the first call): from the shared copy, or rebuilt from
    /// the stage rows.
    fn replay(&self) -> Result<&OpenRead, ViewError> {
        if let Some(replay) = self.replay.get() {
            return Ok(replay);
        }
        let replay = match &self.shared {
            Some(shared) => shared.read(&self.conn)?,
            None => OpenRead::Own(reader::open_block_from_stage(&self.conn)?),
        };
        Ok(self.replay.get_or_init(|| replay))
    }

    /// The open block as of the view's snapshot.
    fn block(&self) -> Result<&OpenBlock, ViewError> {
        Ok(self.replay()?.block())
    }

    /// Stage rows that could not be replayed into the open block (the writer quarantines them at its
    /// next start).
    pub fn skipped_stage_rows(&self) -> Result<usize, ViewError> {
        Ok(self.replay()?.skipped())
    }

    /// The latest sample of a series that is valid or flagged ([`reader::latest`]).
    pub fn latest(&self, series: SeriesId) -> Result<RawRead, ViewError> {
        let block = self.block()?;
        Ok(reader::latest(&self.conn, Some(block), series)?)
    }

    /// The samples of a series over `[from, to)` ([`reader::read_series`]).
    pub fn read_series(
        &self,
        series: SeriesId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<RawRead, ViewError> {
        let block = self.block()?;
        Ok(reader::read_series(
            &self.conn,
            Some(block),
            series,
            from,
            to,
        )?)
    }

    /// [`StoreView::read_series`], keeping the decoded sealed blocks in `kept` for the next reads, also those of
    /// other views (item 260, [`crate::kept_blocks::DecodedBlocks`]; the relabel's slices): the same result.
    pub fn read_series_kept(
        &self,
        series: SeriesId,
        from: Timestamp,
        to: Timestamp,
        kept: &mut crate::kept_blocks::DecodedBlocks,
    ) -> Result<RawRead, ViewError> {
        let block = self.block()?;
        Ok(reader::read_series_kept(
            &self.conn,
            Some(block),
            series,
            from,
            to,
            kept,
        )?)
    }

    /// The images with the most CPU time, private bytes or I/O over `[from, to)`, at most `limit`
    /// ([`proc_query::top`]).
    pub fn top_processes(
        &self,
        from: Timestamp,
        to: Timestamp,
        by: TopBy,
        limit: usize,
    ) -> Result<TopProcesses, ViewError> {
        let block = self.block()?;
        Ok(proc_query::top(
            &self.conn,
            Some(block),
            from,
            to,
            by,
            limit,
        )?)
    }

    /// `PRAGMA quick_check`: the rows SQLite reports, `["ok"]` for a healthy database. In a store that keeps a damaged
    /// quarantine table ([`StoreView::quarantine_set_aside`]), those of every other table, checked by itself: the check
    /// of the whole file ends at the damaged table, or fills its 100 messages with it, and would hide any other damage.
    pub fn quick_check(&self) -> Result<Vec<String>, ViewError> {
        if !self.quarantine_set_aside()? {
            let mut st = self.conn.prepare("PRAGMA quick_check")?;
            let rows = st
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(rows);
        }
        let tables = self
            .conn
            .prepare(
                "SELECT name FROM sqlite_schema WHERE type = 'table' AND name <> ?1 AND name NOT LIKE 'sqlite\\_%' \
                 ESCAPE '\\' ORDER BY name",
            )?
            .query_map([crate::quarantine_step::SET_ASIDE], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        let mut found = Vec::new();
        let mut st = self
            .conn
            .prepare("SELECT quick_check FROM pragma_quick_check(?1)")?;
        for table in tables {
            let mut rows = st.query([&table])?;
            loop {
                match rows.next() {
                    Ok(Some(r)) => match r.get::<_, String>(0)? {
                        ok if ok == "ok" => {}
                        message => found.push(message),
                    },
                    Ok(None) => break,
                    // The rows read before it stay, and so does the check of the other tables.
                    Err(e) => {
                        found.push(format!("{table}: {e}"));
                        break;
                    }
                }
            }
        }
        if found.is_empty() {
            found.push("ok".to_owned());
        }
        Ok(found)
    }

    /// Whether the store keeps a damaged quarantine table that the step to schema v3 set aside
    /// ([`crate::quarantine_step::SET_ASIDE`], BC-3976).
    pub fn quarantine_set_aside(&self) -> Result<bool, ViewError> {
        Ok(crate::quarantine_step::is_present(&self.conn)?)
    }

    /// `PRAGMA page_size`, `page_count` and `freelist_count` in the view's snapshot (pages still in the WAL
    /// included).
    pub fn pages(&self) -> Result<Pages, ViewError> {
        let pragma = |name: &str| -> Result<u64, ViewError> {
            let v = self
                .conn
                .pragma_query_value(None, name, |r| r.get::<_, i64>(0))?;
            Ok(u64::try_from(v).unwrap_or(0))
        };
        Ok(Pages {
            page_size: pragma("page_size")?,
            page_count: pragma("page_count")?,
            freelist_count: pragma("freelist_count")?,
        })
    }

    /// The last stored inventory snapshot ([`crate::inventory::latest`]).
    pub fn latest_inventory(&self) -> Result<Option<perfy_model::inventory::Snapshot>, ViewError> {
        Ok(crate::inventory::latest(&self.conn)?)
    }

    /// The last stored inventory snapshot with the newer rows refused and why ([`crate::inventory::latest_read`]).
    pub fn latest_inventory_read(&self) -> Result<crate::inventory::LatestRead, ViewError> {
        Ok(crate::inventory::latest_read(&self.conn)?)
    }

    /// The last names of the devices `latest` no longer lists ([`crate::last_names::last_names`], LE-11), read until
    /// `deadline`.
    pub fn last_names(
        &self,
        latest: &perfy_model::inventory::Snapshot,
        deadline: std::time::Instant,
    ) -> Result<crate::last_names::LastNames, ViewError> {
        Ok(crate::last_names::last_names(&self.conn, latest, deadline)?)
    }

    /// The inventory snapshots in effect over `[from, to)`, each mapped by `f` as it is decoded, and what the read left
    /// out ([`crate::inventory::history_with`]). No read keeps the decoded snapshots of a range (item 517: up to
    /// 1 001 of about 4.8 MB each at the item limits); a caller keeps what it maps them to.
    pub fn inventory_history_with<T>(
        &self,
        from: Timestamp,
        to: Timestamp,
        f: impl FnMut(perfy_model::inventory::Snapshot) -> T,
    ) -> Result<crate::inventory::HistoryRead<T>, ViewError> {
        Ok(crate::inventory::history_with(&self.conn, from, to, f)?)
    }

    /// [`StoreView::inventory_history_with`] with each row the read left out, by time, and the time of the first row
    /// within the range that it did not read ([`crate::inventory::history_with_left_out`], item 517).
    pub fn inventory_history_with_left_out<T>(
        &self,
        from: Timestamp,
        to: Timestamp,
        f: impl FnMut(perfy_model::inventory::Snapshot) -> T,
    ) -> Result<
        (
            crate::inventory::HistoryRead<T>,
            crate::inventory::LeftOutRows,
        ),
        ViewError,
    > {
        Ok(crate::inventory::history_with_left_out(
            &self.conn, from, to, f,
        )?)
    }

    /// [`StoreView::inventory_history_with`] that keeps the newest rows of a range with more than
    /// `MAX_HISTORY` of them ([`crate::inventory::history_newest_with`], R483-F3).
    pub fn inventory_history_newest_with<T>(
        &self,
        from: Timestamp,
        to: Timestamp,
        f: impl FnMut(perfy_model::inventory::Snapshot) -> T,
    ) -> Result<crate::inventory::HistoryRead<T>, ViewError> {
        Ok(crate::inventory::history_newest_with(
            &self.conn, from, to, f,
        )?)
    }

    /// The number of stored inventory snapshots and the time of the last one (reads every row; reports).
    pub fn inventory_summary(&self) -> Result<(u64, Option<Timestamp>), ViewError> {
        Ok(crate::inventory::summary(&self.conn)?)
    }

    /// The inventory rows that the reads of the table refuse (item 519, [`crate::inventory::refused_rows`]; reads and
    /// decodes every row; reports).
    pub fn inventory_refused_rows(&self) -> Result<RowsRefused, ViewError> {
        Ok(crate::inventory::refused_rows(&self.conn)?)
    }

    /// The event rows that the reads of the table refuse (item 519, [`event::refused_rows`]; reads and decodes every
    /// row; reports).
    pub fn event_refused_rows(&self) -> Result<RowsRefused, ViewError> {
        Ok(event::refused_rows(&self.conn)?)
    }

    /// The identity of the stored inventory snapshots: the id and time of the newest row
    /// ([`crate::inventory::identity`], R476-B2).
    pub fn inventory_identity(&self) -> Result<Option<(i64, Timestamp)>, ViewError> {
        Ok(crate::inventory::identity(&self.conn)?)
    }

    /// The events of `[from, to]` ([`event::load_range`]).
    pub fn events(&self, from: Timestamp, to: Timestamp) -> Result<Vec<Event>, ViewError> {
        Ok(event::load_range(&self.conn, from, to)?)
    }

    /// The System-log events of `[from, to)` per UTC day and kind, inside what the reader covered (G-01,
    /// [`crate::system_event::window`]); `None` when it covered nothing of the window.
    pub fn system_log(
        &self,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Option<crate::system_event::Window>, ViewError> {
        Ok(crate::system_event::window(&self.conn, from, to)?)
    }

    /// The events of `[from, to]` with the count of older rows left out beyond [`event::MAX_EVENT_ROWS`]
    /// ([`event::load_range_capped`]).
    pub fn events_read(
        &self,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<event::EventRead, ViewError> {
        Ok(event::load_range_capped(
            &self.conn,
            from,
            to,
            event::MAX_EVENT_ROWS,
        )?)
    }

    /// The parts of each gap of `gaps`, in order, each named by what happened in it ([`event::GapCauses::parts`] with
    /// `slack`, [`crate::query::QueryResult::gap_slack`]), from the events within `slack.window_us` of the gaps and
    /// the last recording change before the first gap's window (whether recording was stopped then), looked for among
    /// the [`event::LOOKBACK_ROWS`] newest rows before it (R476-B3).
    ///
    /// The events are read once for every range asked so far (P-F14 of the 0.2.4 audit): the series of one
    /// request ask for ranges that differ only by their first and last gap, and each call read the event table
    /// twice. A call whose gaps' windows lie within the range already read reads nothing; another one reads the
    /// range that covers both. More events than a gap's own window change no part: a part depends on the events
    /// within the window, on the disk-full episodes that overlap it and on the last recording change at or before
    /// its start.
    ///
    /// A raw read of a store that was tampered with can hold a gap per pair of ticks, some 200,000 of them, so the
    /// job's interrupt is asked at each gap (security review queries-1): no SQL runs in the loop, which SQLite's own
    /// interrupt would end.
    pub fn gap_parts(&self, gaps: &[Gap], slack: GapSlack) -> Result<Vec<GapPart>, ViewError> {
        let reach = slack.window_us.max(0);
        let (Some(from), Some(to)) = (
            gaps.iter().map(|g| g.from).min(),
            gaps.iter().map(|g| g.to).max(),
        ) else {
            return Ok(Vec::new());
        };
        // The gaps' windows.
        let from = Timestamp::from_micros(from.micros().saturating_sub(reach));
        let to = Timestamp::from_micros(to.micros().saturating_add(reach));
        let mut kept = self.gap_events.borrow_mut();
        let read = match kept.take() {
            Some(read) if read.from <= from && to <= read.to => read,
            previous => {
                #[cfg(test)]
                self.gap_reads.set(self.gap_reads.get() + 1);
                let (from, to) = previous.map_or((from, to), |r| (r.from.min(from), r.to.max(to)));
                // R476-B3: among the newest rows before the first window, not every older row. The rows it and the
                // event read refuse are not counted here (item 519): the replies that name the gaps show no count, and
                // `perfy-collector doctor` reports every refused event row (`event::refused_rows`).
                let mut events: Vec<Event> =
                    event::last_recording_change_within(&self.conn, from, event::LOOKBACK_ROWS)?
                        .event
                        .into_iter()
                        .collect();
                events.extend(self.events(from, to)?);
                GapEvents {
                    from,
                    to,
                    causes: GapCauses::new(&events),
                }
            }
        };
        let mut parts = Vec::with_capacity(gaps.len());
        let mut stopped = Ok(());
        for g in gaps {
            stopped = crate::interrupt::check();
            if stopped.is_err() {
                break;
            }
            parts.extend(read.causes.parts(g.from, g.to, slack));
        }
        *kept = Some(read);
        stopped?;
        Ok(parts)
    }

    /// The episodes overlapping `[from, to)` ([`crate::labels::episodes`]).
    pub fn episodes(
        &self,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<crate::labels::Read<crate::labels::EpisodeRow>, ViewError> {
        Ok(crate::labels::episodes(&self.conn, from, to)?)
    }

    /// The workload sessions overlapping `[from, to)` ([`crate::labels::sessions`]).
    pub fn sessions(
        &self,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<crate::labels::Read<crate::labels::SessionRow>, ViewError> {
        Ok(crate::labels::sessions(&self.conn, from, to)?)
    }

    /// The longest `cap` sessions of `[from, to)` among `workloads`, ranked over every row of the range
    /// ([`crate::labels::longest_sessions`]).
    pub fn longest_sessions(
        &self,
        from: Timestamp,
        to: Timestamp,
        workloads: &[u8],
        cap: usize,
    ) -> Result<crate::labels::Ranked, ViewError> {
        Ok(crate::labels::longest_sessions(
            &self.conn, from, to, workloads, cap,
        )?)
    }

    /// The label rollups of the UTC days overlapping `[from, to)` ([`crate::label_rollup::load`]). A view opened with
    /// [`StoreView::open_shared`] takes the part of the computed days that comes from sealed rows from the readers'
    /// shared state when it holds them, and keeps it there otherwise ([`crate::sealed_label_days`], item 507): the
    /// same result.
    pub fn label_rollups(
        &self,
        level: crate::rollup::Level,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<crate::label_rollup::LabelRead, ViewError> {
        let block = self.block()?;
        let kept = self
            .shared
            .as_deref()
            .map(SharedOpenBlock::sealed_label_days);
        crate::label_rollup::load_in(&self.conn, Some(block), kept, level, (from, to))
            .map_err(ViewError::Job)
    }

    /// The stored numeric rollup of `series` at `level` for the UTC day that starts at `day`, read by its key, a row
    /// that does not decode reported ([`crate::rollup::load_day`]; item 592, the ticks of a label block once its raw
    /// rows are deleted). Item 643 (review 643-correctness-1): before, a range read over the day
    /// ([`crate::rollup::load`]), whose time grew with the rows of a crafted store inside the day.
    pub fn rollup_day(
        &self,
        series: SeriesId,
        level: crate::rollup::Level,
        day: Timestamp,
    ) -> Result<crate::rollup::StoredRollups, ViewError> {
        Ok(crate::rollup::load_day(&self.conn, series, level, day)?)
    }

    /// The process instances of `ids` ([`proc_query::instances`]).
    pub fn instances(
        &self,
        ids: impl IntoIterator<Item = i64>,
    ) -> Result<std::collections::BTreeMap<i64, proc_query::InstanceInfo>, ViewError> {
        Ok(proc_query::instances(&self.conn, ids)?)
    }

    /// The stored instances of `pid` with a stored row around `at` ([`proc_query::instances_at`]).
    pub fn instances_at(
        &self,
        pid: i64,
        at: Timestamp,
    ) -> Result<Vec<proc_query::InstanceInfo>, ViewError> {
        Ok(proc_query::instances_at(&self.conn, pid, at)?)
    }

    /// The identities of the sealed process blocks of `group` that a read of `[from, to)` decodes, without decoding
    /// them ([`proc_query::sealed_blocks`]).
    pub fn proc_blocks(
        &self,
        group: perfy_model::frame::GroupId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Vec<proc_query::ProcBlockId>, ViewError> {
        Ok(proc_query::sealed_blocks(&self.conn, group, from, to)?)
    }

    /// The rows of `origin` moved to quarantine whose data starts in `[from, to)`, at most `max` of them
    /// ([`crate::quarantine::rows_in`], item 633).
    pub fn quarantined(
        &self,
        origin: crate::quarantine::Origin,
        from: Timestamp,
        to: Timestamp,
        max: usize,
    ) -> Result<crate::quarantine::QuarantinedRead, ViewError> {
        Ok(crate::quarantine::rows_in(
            &self.conn, origin, from, to, max,
        )?)
    }

    /// Whether a row of `origin` moved to quarantine starts in `[from, to)`, without reading the rows
    /// ([`crate::quarantine::starts_in`], item 646).
    pub fn quarantined_any(
        &self,
        origin: crate::quarantine::Origin,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<bool, ViewError> {
        Ok(crate::quarantine::starts_in(&self.conn, origin, from, to)?)
    }

    /// The raw rows moved to quarantine whose block meets `[from, to)` and held samples of `series` of `group`, each
    /// block once and at most `max` blocks ([`crate::quarantine::raw_blocks_of`], items 529 and 609).
    pub fn quarantined_blocks(
        &self,
        group: perfy_model::frame::GroupId,
        series: SeriesId,
        from: Timestamp,
        to: Timestamp,
        max: usize,
    ) -> Result<crate::quarantine::QuarantinedBlocks, ViewError> {
        Ok(crate::quarantine::raw_blocks_of(
            &self.conn, group, series, from, to, max,
        )?)
    }

    /// The raw rows of `groups` moved to quarantine whose block meets `[from, to)`, at most `max`
    /// ([`crate::quarantine::raw_rows_of_groups`], item 528).
    pub fn quarantined_raw(
        &self,
        groups: &[perfy_model::frame::GroupId],
        from: Timestamp,
        to: Timestamp,
        max: usize,
    ) -> Result<crate::quarantine::QuarantinedRawRead, ViewError> {
        Ok(crate::quarantine::raw_rows_of_groups(
            &self.conn, groups, from, to, max,
        )?)
    }

    /// The stored process rows over `[from, to)` ([`proc_query::read_procs`]).
    pub fn read_procs(&self, from: Timestamp, to: Timestamp) -> Result<ProcRead, ViewError> {
        let block = self.block()?;
        Ok(proc_query::read_procs(&self.conn, Some(block), from, to)?)
    }

    /// The envelope of a series over `[from, to)` in `px` columns ([`query::query_series`]).
    pub fn query_series(
        &self,
        series: SeriesId,
        from: Timestamp,
        to: Timestamp,
        px: u32,
    ) -> Result<QueryResult, ViewError> {
        let block = self.block()?;
        Ok(query::query_series_in(
            &self.conn,
            Some(block),
            &self.memo,
            series,
            from,
            to,
            px,
        )?)
    }

    /// [`StoreView::query_series`], the raw tier reading the sealed blocks through `kept`, kept there for the next
    /// queries, also those of other views (item 506, [`crate::kept_blocks::DecodedBlocks`]; a pipe connection's
    /// `QuerySeries` requests): the same result. A block is used again only when this view's snapshot holds the
    /// bytes it was decoded from.
    pub fn query_series_kept(
        &self,
        series: SeriesId,
        (from, to): (Timestamp, Timestamp),
        px: u32,
        kept: &mut crate::kept_blocks::DecodedBlocks,
    ) -> Result<QueryResult, ViewError> {
        let block = self.block()?;
        Ok(query::query_series_kept_in(
            &self.conn,
            Some(block),
            &self.memo,
            series,
            (from, to),
            px,
            Some(kept),
        )?)
    }

    /// For each set of inventory fields, the time of its newest change event at or before `at`
    /// ([`crate::record::last_changes`], DEC-251).
    pub fn last_changes(
        &self,
        sets: &[&[&str]],
        at: Timestamp,
    ) -> Result<Vec<Option<Timestamp>>, ViewError> {
        Ok(crate::record::last_changes(&self.conn, sets, at)?)
    }

    /// The minute of `[from, to)` whose summed mean of `ids` is the highest ([`crate::record::minute_record`],
    /// DEC-251).
    pub fn minute_record(
        &self,
        ids: &[SeriesId],
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Option<crate::record::MinuteRecord>, ViewError> {
        let block = self.block()?;
        Ok(crate::record::minute_record(
            &self.conn,
            Some(block),
            &self.memo,
            ids,
            from,
            to,
        )?)
    }

    /// The label series of the store (RELABEL; `None` before the online classifier registered them).
    pub fn label_series(&self) -> Result<Option<crate::relabel::LabelSeries>, ViewError> {
        Ok(crate::relabel::label_series(&self.conn)?)
    }

    /// The sealed label blocks with seconds of a version below `version`, newest first
    /// ([`crate::relabel::pending_blocks`]).
    pub fn pending_relabel(
        &self,
        labels: &crate::relabel::LabelSeries,
        version: u32,
    ) -> Result<Vec<crate::relabel::PendingBlock>, ViewError> {
        Ok(crate::relabel::pending_blocks(&self.conn, labels, version)?)
    }

    /// The ticks of every sealed label block ([`crate::relabel::label_seconds`]).
    pub fn label_seconds(&self, labels: &crate::relabel::LabelSeries) -> Result<u64, ViewError> {
        Ok(crate::relabel::label_seconds(&self.conn, labels)?)
    }

    /// A sealed label block as the relabel reads it ([`crate::relabel::read_label_block`]).
    pub fn label_block(
        &self,
        labels: &crate::relabel::LabelSeries,
        start: Timestamp,
    ) -> Result<Option<crate::relabel::LabelBlock>, ViewError> {
        Ok(crate::relabel::read_label_block(&self.conn, labels, start)?)
    }

    /// The chunk blob of a series in the block starting at `start` (`None`: no chunk); a blob refused by its size cap
    /// is [`crate::relabel::RelabelError::Corrupt`] ([`crate::relabel::label_chunk`], item 518).
    pub fn label_chunk(
        &self,
        series: SeriesId,
        start: Timestamp,
    ) -> Result<Option<Vec<u8>>, ViewError> {
        Ok(crate::relabel::label_chunk(&self.conn, series, start)?)
    }

    /// The chunk of a series in the block starting at `start` as a rewrite's identity of the labels its plan read
    /// ([`crate::relabel::chunk_read`]: a blob refused by its size cap is known by its row and length, item 518).
    pub fn chunk_read(
        &self,
        series: SeriesId,
        start: Timestamp,
    ) -> Result<crate::relabel::ChunkRead, ViewError> {
        Ok(crate::relabel::chunk_read(&self.conn, series, start)?)
    }

    /// The ticks row of a sealed block: its blob and tick count; a blob refused by its size cap is
    /// [`crate::relabel::RelabelError::Corrupt`] ([`crate::relabel::ticks_row`], item 518).
    pub fn ticks_row(
        &self,
        group: perfy_model::frame::GroupId,
        start: Timestamp,
    ) -> Result<Option<(Vec<u8>, u64)>, ViewError> {
        Ok(crate::relabel::ticks_row(&self.conn, group, start)?)
    }

    /// The repairs of damaged keys the store has had ([`crate::relabel::Rewrite::repairs`]).
    pub fn key_repairs(&self) -> Result<Option<i64>, ViewError> {
        Ok(crate::key_repair::repairs(&self.conn)?)
    }

    /// The end of a sealed block ([`crate::relabel::block_end`]).
    pub fn block_end(
        &self,
        group: perfy_model::frame::GroupId,
        start: Timestamp,
    ) -> Result<Timestamp, ViewError> {
        Ok(crate::relabel::block_end(&self.conn, group, start)?)
    }

    /// The stored episodes and sessions that overlap `[from, to)`, as the relabel's restart rule reads them
    /// ([`crate::relabel::row_spans`]).
    pub fn row_spans(
        &self,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Vec<crate::relabel::RowSpan>, ViewError> {
        Ok(crate::relabel::row_spans(&self.conn, from, to)?)
    }

    /// A group's sealed-until mark: every tick before it is sealed.
    pub fn sealed_until(
        &self,
        group: perfy_model::frame::GroupId,
    ) -> Result<Option<Timestamp>, ViewError> {
        Ok(crate::seal::sealed_until(&self.conn, group)?)
    }

    /// The labelled seconds of `[from, to)` by version, the open block included
    /// ([`crate::relabel::version_counts`]).
    pub fn version_counts(
        &self,
        labels: &crate::relabel::LabelSeries,
        from: Timestamp,
        to: Timestamp,
        version: u32,
    ) -> Result<crate::relabel::VersionCounts, ViewError> {
        let block = self.block()?;
        Ok(crate::relabel::version_counts(
            &self.conn,
            Some(block),
            labels,
            from,
            to,
            version,
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::GapCause;
    use crate::testutil::{BASE, HOUR, SECOND, desc, fixture, frame, no_flush, ts};
    use crate::writer::StagePolicy;
    use perfy_model::frame::{GroupId, SampleFlags};
    use perfy_testkit::TestDir;

    const G1: GroupId = GroupId(1);

    /// Answers equal the writer's own reads once everything is staged, across a sealed block and the
    /// stage rows.
    #[test]
    fn the_view_answers_like_the_writer() {
        let dir = TestDir::new("view-answers");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let boundary = BASE + 4 * HOUR;
        for i in -30..30 {
            let f = frame(
                G1,
                boundary + i * SECOND,
                &[(s, Some(i as f64), SampleFlags::NONE)],
            );
            w.accept(&f).expect("accept");
        }
        w.stage().expect("flush");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        assert_eq!(view.series().expect("series").len(), 9);
        assert_eq!(view.groups().expect("groups").len(), 3);
        assert_eq!(view.skipped_stage_rows().expect("replay"), 0);
        let (from, to) = (ts(boundary - 20 * SECOND), ts(boundary + 20 * SECOND));
        assert_eq!(
            view.read_series(s, from, to).expect("read"),
            reader::read_series(w.connection(), Some(w.block()), s, from, to).expect("read")
        );
        assert_eq!(
            view.query_series(s, from, to, 8).expect("query").columns,
            query::query_series(w.connection(), Some(w.block()), s, from, to, 8)
                .expect("query")
                .columns
        );
        let latest = view.latest(s).expect("latest");
        assert_eq!(
            latest.points.iter().map(|p| p.ts).collect::<Vec<_>>(),
            [ts(boundary + 29 * SECOND)]
        );
        assert_eq!(
            view.efficiency().expect("stats").raw_ticks.rows,
            1,
            "one sealed block"
        );
    }

    /// R479-F3: an interrupted read is told from any other failure, however it is wrapped, and every error of a job
    /// whose caller gave up is one.
    #[test]
    fn an_interrupted_read_is_told_from_other_failures() {
        let interrupted = || {
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
                None,
            )
        };
        for e in [
            ViewError::Interrupted,
            ViewError::Db(DbError::Sqlite(interrupted())),
            ViewError::Read(ReadError::Sqlite(interrupted())),
            ViewError::Query(QueryError::Sqlite(interrupted())),
            ViewError::Query(QueryError::Read(ReadError::Sqlite(interrupted()))),
        ] {
            assert!(e.is_interrupt(), "{e}");
        }
        let unknown = || ViewError::Read(ReadError::UnknownSeries(SeriesId(9)));
        let busy = ViewError::Db(DbError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        )));
        assert!(!unknown().is_interrupt());
        assert!(!busy.is_interrupt());
        let job = crate::interrupt::Interrupt::new();
        job.interrupt();
        assert!(crate::interrupt::scope(&job, || unknown().is_interrupt()));
    }

    /// T3-F01: inside an interrupt scope, an interrupt from another thread stops the view's running
    /// statement (an endless recursive query here) within a second, and a later view of the job is refused.
    #[test]
    fn an_interrupt_stops_the_running_statement_of_a_scoped_view() {
        use crate::interrupt::{self, Interrupt};
        let dir = TestDir::new("view-interrupt");
        let (mut w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        w.stage().expect("flush");
        let db = dir.join("perfy.db");
        let job = Interrupt::new();
        // BC-2511: the stopper interrupts once the view is open, not after a fixed sleep: under load the open can
        // take longer than any such sleep, and the job then refuses the open itself instead of the statement. It
        // keeps interrupting until the scope ends: a SQLite interrupt is not latched, so one fired between the open
        // and the statement's start would be lost and the endless statement would never stop.
        let (opened_tx, opened_rx) = std::sync::mpsc::channel::<()>();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopper = {
            let job = Arc::clone(&job);
            let done = std::sync::Arc::clone(&done);
            std::thread::spawn(move || {
                let _ = opened_rx.recv();
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    job.interrupt();
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            })
        };
        let started = std::time::Instant::now();
        let (endless, again) = interrupt::scope(&job, || {
            let view = StoreView::open(&db).expect("view");
            let _ = opened_tx.send(());
            let endless = view.conn.query_row(
                "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) \
                 SELECT count(*) FROM c WHERE x < 0",
                [],
                |r| r.get::<_, i64>(0),
            );
            (endless, StoreView::open(&db).err())
        });
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        stopper.join().expect("stopper");
        assert_eq!(
            (
                endless.map_err(|e| e.sqlite_error_code()),
                started.elapsed() < std::time::Duration::from_secs(10),
                matches!(again, Some(ViewError::Interrupted)),
            ),
            (
                Err(Some(rusqlite::ErrorCode::OperationInterrupted)),
                true,
                true
            )
        );
    }

    /// The open block is rebuilt only when a read needs it: a stage row that cannot be replayed does not
    /// disturb catalogue queries, and is counted once a read runs.
    #[test]
    fn the_open_block_is_rebuilt_on_first_use() {
        let dir = TestDir::new("view-lazy");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        w.accept(&frame(G1, BASE, &[(s, Some(1.0), SampleFlags::NONE)]))
            .expect("accept");
        w.stage().expect("flush");
        w.connection()
            .execute(
                "INSERT INTO stage (t0, t1, data) VALUES (?1, ?1, ?2)",
                (BASE + HOUR, vec![0xffu8; 12]),
            )
            .expect("insert a broken row");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        assert_eq!(view.series().expect("series").len(), 9);
        assert!(view.replay.get().is_none());
        assert_eq!(view.latest(s).expect("latest").points.len(), 1);
        assert_eq!(view.skipped_stage_rows().expect("replay"), 1);
    }

    /// The causes of the parts of `result`'s gaps, with its slack.
    fn causes(view: &StoreView, result: &QueryResult) -> Vec<GapCause> {
        view.gap_parts(&result.gaps, result.gap_slack())
            .expect("parts")
            .into_iter()
            .map(|p| p.cause)
            .collect()
    }

    /// A gap with a Suspend and a Resume record is a suspend gap; a gap without a record is unexplained.
    #[test]
    fn gaps_are_labelled_from_the_lifecycle_events() {
        let dir = TestDir::new("view-gaps");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let one = |t: i64| frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]);
        for i in 0..10 {
            w.accept(&one(BASE + i * SECOND)).expect("accept");
        }
        // Asleep from 9.4 s to 300.2 s.
        w.record(Event::Suspend {
            ts: ts(BASE + 9_400_000),
        });
        w.stage().expect("flush before the sleep");
        w.record(Event::Resume {
            ts: ts(BASE + 300_200_000),
            suspended_at: Some(ts(BASE + 9_400_000)),
            assumed: false,
        });
        for i in 301..310 {
            w.accept(&one(BASE + i * SECOND)).expect("accept");
        }
        // The collector was stopped from 310 s to 600 s.
        for i in 600..610 {
            w.accept(&one(BASE + i * SECOND)).expect("accept");
        }
        w.stage().expect("flush");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let result = view
            .query_series(s, ts(BASE), ts(BASE + 610 * SECOND), 61)
            .expect("query");
        assert_eq!(result.gaps.len(), 2, "{:?}", result.gaps);
        assert_eq!(
            causes(&view, &result),
            [GapCause::Suspend, GapCause::Unknown]
        );
        assert_eq!(
            view.events(ts(BASE), ts(BASE + HOUR))
                .expect("events")
                .len(),
            2
        );
        assert!(
            view.gap_parts(&[], GapSlack::default())
                .expect("none")
                .is_empty()
        );
    }

    /// Item 548: a series whose first tick after a resume comes 19.4 s after the Resume and whose next one comes
    /// 109.4 s after it gives, on the raw tier, a sleep up to that tick (the 19.4 s join it) and no data from it to the
    /// next one: the tick's sample lies in no part. Before, the two raw gaps were merged into one, whose parts were the
    /// sleep up to the Resume and 109.4 s of no data over the sample.
    #[test]
    fn a_lone_tick_after_a_resume_ends_the_sleep_and_starts_the_next_gap() {
        let dir = TestDir::new("view-lone-tick");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let one = |t: i64| frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]);
        for i in 0..10 {
            w.accept(&one(BASE + i * SECOND)).expect("accept");
        }
        let (suspend, resume) = (BASE + 9_400_000, BASE + 300_200_000);
        w.record(Event::Suspend { ts: ts(suspend) });
        w.stage().expect("flush before the sleep");
        w.record(Event::Resume {
            ts: ts(resume),
            suspended_at: Some(ts(suspend)),
            assumed: false,
        });
        let (lone, next) = (resume + 19_400_000, resume + 109_400_000);
        w.accept(&one(lone)).expect("accept");
        for i in 0..10 {
            w.accept(&one(next + i * SECOND)).expect("accept");
        }
        w.stage().expect("flush");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let result = view
            .query_series(s, ts(BASE), ts(next + 10 * SECOND), 42)
            .expect("query");
        let parts: Vec<(Timestamp, Timestamp, GapCause)> = view
            .gap_parts(&result.gaps, result.gap_slack())
            .expect("parts")
            .into_iter()
            .map(|p| (p.from, p.to, p.cause))
            .collect();
        assert_eq!(
            parts,
            [
                (ts(BASE + 9 * SECOND), ts(lone), GapCause::Suspend),
                (ts(lone), ts(next), GapCause::Unknown),
            ]
        );
    }

    /// Item 311: a hole of 20 minutes in one series around a sleep of a minute is, on the minute tier, no data, the
    /// sleep and no data; the other series' gap there, whose Suspend and Resume lie in the partly filled minutes
    /// beside it, is the sleep (it was no data); on the raw tier, where a gap is the group's missing ticks, the sleep
    /// is one part with the ticks around it. The hour tier:
    /// [`a_hole_around_a_sleep_is_split_at_the_sleep_on_the_hour_tier`].
    #[test]
    fn a_hole_around_a_sleep_is_split_at_the_sleep_on_the_minute_and_raw_tiers() {
        let dir = TestDir::new("view-gap-parts");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let (holed, whole) = (series[&G1][0], series[&G1][1]);
        let minute = 60 * SECOND;
        // Asleep from 14:55 to 16:02: the last tick before at 14:50, the first after at 16:10. No sample of the
        // first series from 5:00 to 25:00.
        let (suspended, resumed) = (14 * minute + 55 * SECOND, 16 * minute + 2 * SECOND);
        for i in 0..1_800 {
            let t = i * SECOND;
            if t > 14 * minute + 50 * SECOND && t < 16 * minute + 10 * SECOND {
                continue;
            }
            let both = [
                (holed, Some(1.0), SampleFlags::NONE),
                (whole, Some(1.0), SampleFlags::NONE),
            ];
            let samples = if (5 * minute..25 * minute).contains(&t) {
                &both[1..]
            } else {
                &both[..]
            };
            w.accept(&frame(G1, BASE + t, samples)).expect("accept");
        }
        w.record(Event::Suspend {
            ts: ts(BASE + suspended),
        });
        w.record(Event::Resume {
            ts: ts(BASE + resumed),
            suspended_at: Some(ts(BASE + suspended)),
            assumed: false,
        });
        w.stage().expect("flush");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        // 1 800 ticks in 10 columns: more than 50 per column, so minute buckets; 600 in 100 columns: raw.
        let half_hour = (0, 30 * minute);
        assert_eq!(
            [
                tier_parts(&view, holed, half_hour, 10),
                tier_parts(&view, whole, half_hour, 10),
                tier_parts(&view, holed, (10 * minute, 20 * minute), 100)
            ],
            [
                (
                    query::Tier::L1,
                    vec![
                        (5 * minute, suspended, GapCause::Unknown),
                        (suspended, resumed, GapCause::Suspend),
                        (resumed, 25 * minute, GapCause::Unknown)
                    ]
                ),
                (
                    query::Tier::L1,
                    vec![(15 * minute, 16 * minute, GapCause::Suspend)]
                ),
                (
                    query::Tier::Raw,
                    vec![(
                        14 * minute + 50 * SECOND,
                        16 * minute + 10 * SECOND,
                        GapCause::Suspend
                    )]
                )
            ]
        );
    }

    /// The tier of `series`' answer over `[from, to)` (µs after [`BASE`]) in `px` columns, and the parts of its gaps
    /// with the answer's slack (µs after [`BASE`]).
    fn tier_parts(
        view: &StoreView,
        series: SeriesId,
        (from, to): (i64, i64),
        px: u32,
    ) -> (query::Tier, Vec<(i64, i64, GapCause)>) {
        let r = view
            .query_series(series, ts(BASE + from), ts(BASE + to), px)
            .expect("query");
        let parts = view
            .gap_parts(&r.gaps, r.gap_slack())
            .expect("parts")
            .into_iter()
            .map(|p| (p.from.micros() - BASE, p.to.micros() - BASE, p.cause))
            .collect();
        (r.tier, parts)
    }

    /// Item 311, a group of a 60 s period. On the hour tier, a hole of 2 hours in one series around a sleep of 10 s is
    /// no data, the sleep and no data: a series' own time without data joins a sleep within the join (2.5 periods, at
    /// least a minute), not within the hour of a bucket, which named the 2 hours a sleep; and the empty hour inside a
    /// sleep from 01:20 to 03:50, whose Suspend and Resume lie 40 and 50 minutes from it, is the sleep: the window
    /// reaches a bucket. On the raw tier, the 70 s from a Resume to the group's first tick join the sleep: more than a
    /// minute, within 2.5 periods.
    #[test]
    fn a_hole_around_a_sleep_is_split_at_the_sleep_on_the_hour_tier() {
        let dir = TestDir::new("view-gap-parts-hour");
        let (mut w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let minute = 60 * SECOND;
        let slow = GroupId(4);
        w.register_group(slow, "g4", minute).expect("group");
        let [holed, whole] = ["g4.s0", "g4.s1"].map(|m| {
            w.register_series(&desc(m, 1.0), slow, ts(BASE))
                .expect("series")
        });
        // Asleep from 01:20:30 to 03:48:50 (the last tick at 01:20, the first after it at 03:50) and from 04:59:50 to
        // 05:00; no sample of the first series from 04:00 to 06:00.
        let (asleep, awake) = (
            HOUR + 20 * minute + 30 * SECOND,
            3 * HOUR + 48 * minute + 50 * SECOND,
        );
        let (nap, woke) = (5 * HOUR - 10 * SECOND, 5 * HOUR);
        for i in 0..420 {
            let t = i * minute;
            if t > asleep && t < 3 * HOUR + 50 * minute {
                continue;
            }
            let both = [
                (holed, Some(1.0), SampleFlags::NONE),
                (whole, Some(1.0), SampleFlags::NONE),
            ];
            let samples = if (4 * HOUR..6 * HOUR).contains(&t) {
                &both[1..]
            } else {
                &both[..]
            };
            w.accept(&frame(slow, BASE + t, samples)).expect("accept");
        }
        for (suspended, resumed) in [(asleep, awake), (nap, woke)] {
            w.record(Event::Suspend {
                ts: ts(BASE + suspended),
            });
            w.record(Event::Resume {
                ts: ts(BASE + resumed),
                suspended_at: Some(ts(BASE + suspended)),
                assumed: false,
            });
        }
        w.stage().expect("flush");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        // 420 ticks in 2 columns: more than 50 minutes per column, so hour buckets; 210 in 100 columns: raw.
        let seven_hours = (0, 7 * HOUR);
        assert_eq!(
            [
                tier_parts(&view, holed, seven_hours, 2),
                tier_parts(&view, whole, seven_hours, 2),
                tier_parts(&view, whole, (HOUR, 4 * HOUR + 30 * minute), 100)
            ],
            [
                (
                    query::Tier::L2,
                    vec![
                        (2 * HOUR, 3 * HOUR, GapCause::Suspend),
                        (4 * HOUR, nap, GapCause::Unknown),
                        (nap, woke, GapCause::Suspend),
                        (woke, 6 * HOUR, GapCause::Unknown)
                    ]
                ),
                (
                    query::Tier::L2,
                    vec![(2 * HOUR, 3 * HOUR, GapCause::Suspend)]
                ),
                (
                    query::Tier::Raw,
                    vec![(
                        HOUR + 20 * minute,
                        3 * HOUR + 50 * minute,
                        GapCause::Suspend
                    )]
                )
            ]
        );
    }

    /// Item 311: on the raw tier of a 1 s group, the time from a Resume to the group's first tick joins the sleep up
    /// to a minute ([`query::MIN_GAP_SLACK_US`]): 50 s do, 70 s are a part of their own, no data.
    #[test]
    fn the_time_from_a_resume_to_the_first_tick_joins_the_sleep_up_to_a_minute() {
        let dir = TestDir::new("view-gap-join");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        // (Suspend, Resume, first tick after it), seconds.
        let sleeps = [(100, 200, 250), (400, 500, 570)];
        for i in 0..700 {
            if sleeps.iter().any(|&(a, _, first)| i > a && i < first) {
                continue;
            }
            w.accept(&frame(
                G1,
                BASE + i * SECOND,
                &[(s, Some(1.0), SampleFlags::NONE)],
            ))
            .expect("accept");
        }
        for (suspended, resumed, _) in sleeps {
            w.record(Event::Suspend {
                ts: ts(BASE + suspended * SECOND),
            });
            w.record(Event::Resume {
                ts: ts(BASE + resumed * SECOND),
                suspended_at: Some(ts(BASE + suspended * SECOND)),
                assumed: false,
            });
        }
        w.stage().expect("flush");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        assert_eq!(
            tier_parts(&view, s, (0, 700 * SECOND), 70),
            (
                query::Tier::Raw,
                vec![
                    (100 * SECOND, 250 * SECOND, GapCause::Suspend),
                    (400 * SECOND, 500 * SECOND, GapCause::Suspend),
                    (500 * SECOND, 570 * SECOND, GapCause::Unknown)
                ]
            )
        );
    }

    /// P-F14 of the 0.2.4 audit: a view reads the events of its gaps once per range. A stop of recording, a
    /// sleep and a stretch without a record give three gaps. Asked one by one in any order, in pairs and all at
    /// once, one view gives each gap the cause a new view gives it, and it reads the events only when a gap lies
    /// outside the range it has read.
    #[test]
    fn gap_causes_are_read_once_for_the_range_they_cover() {
        let dir = TestDir::new("view-gap-reads");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let one = |t: i64| frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]);
        let sid = "S-1-5-21-1-2-3-1001".to_owned();
        for i in 0..10 {
            w.accept(&one(BASE + i * SECOND)).expect("accept");
        }
        // Recording stopped from 10 s to 100 s.
        w.record(Event::RecordingChange {
            ts: ts(BASE + 10 * SECOND),
            on: false,
            sid: sid.clone(),
        });
        w.record(Event::RecordingChange {
            ts: ts(BASE + 100 * SECOND),
            on: true,
            sid,
        });
        for i in 100..110 {
            w.accept(&one(BASE + i * SECOND)).expect("accept");
        }
        // Asleep from 110.4 s to 200.2 s.
        w.record(Event::Suspend {
            ts: ts(BASE + 110_400_000),
        });
        w.stage().expect("flush before the sleep");
        w.record(Event::Resume {
            ts: ts(BASE + 200_200_000),
            suspended_at: Some(ts(BASE + 110_400_000)),
            assumed: false,
        });
        // No record from 210 s to 300 s.
        for i in (201..210).chain(300..310) {
            w.accept(&one(BASE + i * SECOND)).expect("accept");
        }
        w.stage().expect("flush");
        let path = dir.join("perfy.db");
        let view = StoreView::open(&path).expect("view");
        let result = view
            .query_series(s, ts(BASE), ts(BASE + 310 * SECOND), 31)
            .expect("query");
        let (gaps, slack) = (&result.gaps, result.gap_slack());
        let cause_of = |view: &StoreView, gaps: &[Gap]| -> Vec<GapCause> {
            view.gap_parts(gaps, slack)
                .expect("parts")
                .into_iter()
                .map(|p| p.cause)
                .collect()
        };
        let expected = [
            GapCause::RecordingStopped,
            GapCause::Suspend,
            GapCause::Unknown,
        ];
        assert_eq!(gaps.len(), 3, "{gaps:?}");
        // A new view per gap: the cause of each gap read on its own.
        for (gap, cause) in gaps.iter().zip(expected) {
            let alone = StoreView::open(&path).expect("view");
            assert_eq!(cause_of(&alone, &[*gap]), [cause]);
        }
        // Security review queries-1: with the events read already, no SQL runs in the loop over the gaps, and it ends
        // at the job's interrupt. The view answers the next call from the same events.
        let stopped = StoreView::open(&path).expect("view");
        cause_of(&stopped, gaps);
        let job = crate::interrupt::Interrupt::new();
        job.interrupt();
        let ended = crate::interrupt::scope(&job, || stopped.gap_parts(gaps, slack));
        assert!(ended.is_err_and(|e| e.is_interrupt()));
        assert_eq!(cause_of(&stopped, gaps), expected);
        // One view, the middle gap first; (gaps asked, reads of the events so far).
        let asks: [(&[usize], u32); 6] = [
            (&[1], 1),
            (&[1], 1),
            (&[0], 2),
            (&[0, 1], 2),
            (&[2], 3),
            (&[0, 1, 2], 3),
        ];
        for (asked, reads) in asks {
            let these: Vec<Gap> = asked.iter().map(|i| gaps[*i]).collect();
            let causes: Vec<GapCause> = asked.iter().map(|i| expected[*i]).collect();
            assert_eq!(cause_of(&view, &these), causes, "{asked:?}");
            assert_eq!(view.gap_reads.get(), reads, "{asked:?}");
        }
    }

    /// #88: a gap inside a range viewed while recording was stopped is "recording stopped", though the stop was
    /// stored before the range; the gap after the restart and a later unexplained gap are not.
    #[test]
    fn gaps_while_recording_is_stopped_are_labelled_from_the_stop_before_them() {
        let dir = TestDir::new("view-recording");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let one = |t: i64| frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]);
        let sid = "S-1-5-21-1-2-3-1001".to_owned();
        for i in 0..10 {
            w.accept(&one(BASE + i * SECOND)).expect("accept");
        }
        // Stopped at 10 s, started again at 600 s; the collector was stopped from 610 s to 900 s.
        w.record(Event::RecordingChange {
            ts: ts(BASE + 10 * SECOND),
            on: false,
            sid: sid.clone(),
        });
        w.record(Event::RecordingChange {
            ts: ts(BASE + 600 * SECOND),
            on: true,
            sid,
        });
        for i in (600..610).chain(900..910) {
            w.accept(&one(BASE + i * SECOND)).expect("accept");
        }
        w.stage().expect("flush");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let while_stopped = view
            .query_series(s, ts(BASE + 100 * SECOND), ts(BASE + 200 * SECOND), 10)
            .expect("query");
        let around = view
            .query_series(s, ts(BASE), ts(BASE + 910 * SECOND), 91)
            .expect("query");
        assert_eq!(
            (causes(&view, &while_stopped), causes(&view, &around)),
            (
                vec![GapCause::RecordingStopped],
                vec![GapCause::RecordingStopped, GapCause::Unknown]
            )
        );
    }

    /// Process queries of a view equal the writer's own, across a sealed block and the stage rows.
    #[test]
    fn the_view_answers_process_queries_like_the_writer() {
        let dir = TestDir::new("view-procs");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let boundary = BASE + 4 * HOUR;
        for i in -30..30 {
            let tick = boundary + i * SECOND;
            let rows = crate::testutil::daily_rows(tick);
            let f = frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
            let section = crate::testutil::proc_section(G1, tick, &rows);
            w.accept_with_processes(&f, Some(&section)).expect("accept");
        }
        w.stage().expect("flush");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let (from, to) = (ts(boundary - 20 * SECOND), ts(boundary + 20 * SECOND));
        let mine = proc_query::read_procs(w.connection(), Some(w.block()), from, to).expect("read");
        assert_eq!(view.read_procs(from, to).expect("read"), mine);
        assert_eq!(mine.ticks.len(), 40);
        let top = view.top_processes(from, to, TopBy::Cpu, 5).expect("top");
        assert_eq!(
            top,
            proc_query::top(w.connection(), Some(w.block()), from, to, TopBy::Cpu, 5).expect("top")
        );
        assert_eq!(
            top.entries
                .iter()
                .map(|e| e.image.as_str())
                .collect::<Vec<_>>(),
            ["rustc.exe", "cargo.exe"]
        );
    }

    #[test]
    fn a_missing_database_is_an_error() {
        let dir = TestDir::new("view-missing");
        assert!(matches!(
            StoreView::open(&dir.join("absent.db")),
            Err(ViewError::Db(_))
        ));
    }

    /// BC-99: a seal committed while a view is open must not show the sealed ticks twice (once from the stage
    /// rows the view replayed, once from the sealed block): the whole view reads one snapshot, taken when it
    /// opens. Before the fix, the query failed with "items are not in time order".
    #[test]
    fn a_seal_during_the_life_of_a_view_is_not_seen_twice() {
        for replay_first in [true, false] {
            let dir = TestDir::new("view-one-snapshot");
            let (mut w, series) = fixture(dir.path(), StagePolicy::default());
            no_flush(&w);
            let s = series[&G1][0];
            let boundary = BASE + 4 * HOUR;
            for i in -30..0 {
                let f = frame(
                    G1,
                    boundary + i * SECOND,
                    &[(s, Some(i as f64), SampleFlags::NONE)],
                );
                w.accept(&f).expect("accept");
            }
            w.stage().expect("flush");
            let (from, to) = (ts(boundary - 40 * SECOND), ts(boundary + 10 * SECOND));
            let view = StoreView::open(&dir.join("perfy.db")).expect("view");
            if replay_first {
                assert_eq!(view.skipped_stage_rows().expect("replay"), 0);
            }
            // A tick of the next block seals the first one and deletes its stage rows.
            let f = frame(G1, boundary, &[(s, Some(0.0), SampleFlags::NONE)]);
            w.accept(&f).expect("accept");
            w.stage().expect("flush");
            assert_eq!(w.sealed_blocks(), 1);
            let read = view.read_series(s, from, to).expect("read");
            let mut ticks: Vec<Timestamp> = read.points.iter().map(|p| p.ts).collect();
            assert_eq!(
                ticks.len(),
                30,
                "replay first {replay_first}: the snapshot before the seal"
            );
            ticks.dedup();
            assert_eq!(ticks.len(), 30, "no tick twice");
            view.query_series(s, from, to, 8).expect("query");
            drop(view);
            let after = StoreView::open(&dir.join("perfy.db")).expect("view");
            assert_eq!(
                after.read_series(s, from, to).expect("read").points.len(),
                31,
                "a view opened after the seal sees it"
            );
        }
    }

    /// BC-99 with the shared open block (V5.11): a view opened before a seal reads the block of its own
    /// snapshot, whether it took the shared copy before the seal, after the seal without a newer view, or
    /// after a newer view brought the shared copy past the seal.
    #[test]
    fn a_seal_during_the_life_of_a_shared_view_is_not_seen_twice() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Order {
            BeforeTheSeal,
            AfterTheSeal,
            AfterANewerView,
        }
        for order in [
            Order::BeforeTheSeal,
            Order::AfterTheSeal,
            Order::AfterANewerView,
        ] {
            let dir = TestDir::new("view-shared-snapshot");
            let db = dir.join("perfy.db");
            let (mut w, series) = fixture(dir.path(), StagePolicy::default());
            no_flush(&w);
            let s = series[&G1][0];
            let boundary = BASE + 4 * HOUR;
            for i in -30..0 {
                let f = frame(
                    G1,
                    boundary + i * SECOND,
                    &[(s, Some(i as f64), SampleFlags::NONE)],
                );
                w.accept(&f).expect("accept");
            }
            w.stage().expect("flush");
            let (from, to) = (ts(boundary - 40 * SECOND), ts(boundary + 10 * SECOND));
            let shared = Arc::new(SharedOpenBlock::new());
            let view = StoreView::open_shared(&db, &shared).expect("view");
            if order == Order::BeforeTheSeal {
                assert_eq!(view.skipped_stage_rows().expect("replay"), 0);
            }
            let f = frame(G1, boundary, &[(s, Some(0.0), SampleFlags::NONE)]);
            w.accept(&f).expect("accept");
            w.stage().expect("flush");
            assert_eq!(w.sealed_blocks(), 1);
            if order == Order::AfterANewerView {
                let newer = StoreView::open_shared(&db, &shared).expect("view");
                assert_eq!(
                    newer.read_series(s, from, to).expect("read").points.len(),
                    31
                );
            }
            let read = view.read_series(s, from, to).expect("read");
            let mut ticks: Vec<Timestamp> = read.points.iter().map(|p| p.ts).collect();
            assert_eq!(ticks.len(), 30, "{order:?}: the snapshot before the seal");
            ticks.dedup();
            assert_eq!(ticks.len(), 30, "{order:?}: no tick twice");
            view.query_series(s, from, to, 8).expect("query");
            drop(view);
            let after = StoreView::open_shared(&db, &shared).expect("view");
            assert_eq!(
                after.read_series(s, from, to).expect("read").points.len(),
                31,
                "{order:?}: a view opened after the seal sees it"
            );
        }
    }
}
