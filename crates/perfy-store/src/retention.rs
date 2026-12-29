//! The history tier of the retention (#87, DEC-183, DEC-185 RS-1 and RS-2), and the grace of a retention change.
//!
//! With a bounded [`JobPolicy::history_days`], the daily job deletes after its raw and L1 retention
//! ([`crate::jobs`]), each pass one UTC day per transaction with its progress mark:
//! - `retention/label_l1`: label rollups of level 60 older than `l1_days` (they follow the minute tier; without a
//!   bounded history tier they are kept forever, as before #87). Failpoint `retention.before_commit`.
//! - `retention/l2`: hour rollups, numeric (`rollup` level 3600) and label (`label_rollup` level 3600). Failpoint
//!   `retention.l2.before_commit`.
//! - `retention/history`: the rest of the history, by the UTC day of its time: process aggregates (`proc_day`, by
//!   day), episodes and workload sessions (by their end), events other than inventory changes (annotations, marks,
//!   sleeps, clock steps, disk-full and quarantine records, recording and retention changes), boot sessions (by
//!   their end), quarantined rows (by their data's time) and the System-log events (`system_event`, by their time;
//!   G-01). Failpoint `retention.history.before_commit`.
//!   Except the recording change in force at the cutoff (#88: the latest one before it that decodes): a stop older
//!   than the history still explains the gaps of the ongoing stop ([`crate::event::gap_parts`]) and stays the
//!   host's record of the recording state at start; the changes it supersedes go. At most one such row is kept.
//! - then, in one transaction, the image names (`proc_image`) that no instance and no process aggregate names any
//!   more, except those of instances the writer has not committed yet.
//!
//! Always kept (RS-2): inventory snapshots and inventory change events (kind 6), and the catalogue (`unit`,
//! `metric`, `entity`, `sample_group`, `series`), `job_state` and the stage rows of the open block. Kept until a
//! later one is older than the cutoff: the recording change in force at the cutoff (kind 9).
//!
//! A pass deletes only days before both its cutoff and the `rollup`, `proc_day` and `label_rollup` marks (a later
//! rollup would otherwise write again what the pass deleted). It finds the days to delete from the rows themselves,
//! not from its mark, so a row written later with an older time (an annotation of a past range) still goes; the mark
//! records how far the pass went (the end of the last day it deleted) and lets queries treat older hour rollups as
//! deleted ([`crate::query`]). A crash leaves whole days deleted with their mark; the next run continues, and a
//! second run changes nothing.
//!
//! Grace (RS-1): a policy change takes effect at the first daily run scheduled at or after its `not_before` (the
//! collector sets it from its own clock, the change time plus 12 h; the pipe carries no time); until then each tier
//! keeps what the longer of the old and the new policy keeps ([`Grace`], [`policy_in_force`]). An Undo, a change
//! back before `not_before`, therefore deletes nothing that the old policy keeps. [`pending_deletion`] tells the window what a change will delete and when.

use crate::damaged_key::{LeftRows, whole_or_by_row};
use crate::event::EventKind;
use crate::failpoint;
use crate::jobs::{JobError, JobPolicy, START_AFTER_MIDNIGHT_US, mark, set_mark};
use crate::quarantine::column_data;
use crate::rollup::{DAY_US, Level, day_start};
use crate::typed::time_data;
use perfy_model::time::Timestamp;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Statement, TransactionBehavior};
use std::collections::BTreeSet;

pub const RETENTION_LABEL_L1_KEY: &str = "retention/label_l1";
pub const RETENTION_L2_KEY: &str = "retention/l2";
pub const RETENTION_HISTORY_KEY: &str = "retention/history";

/// What the history-tier retention deleted in one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HistoryReport {
    /// Label rollup rows of level 60.
    pub label_l1_rows_deleted: u64,
    /// UTC days whose hour rollups were deleted, and the numeric and label hour rollup rows deleted.
    pub l2_days_deleted: u64,
    pub l2_rows_deleted: u64,
    /// UTC days of the rest of the history deleted, and its rows (process aggregates, episodes, sessions, events,
    /// boot sessions, quarantined rows).
    pub history_days_deleted: u64,
    pub history_rows_deleted: u64,
    /// Image names no longer named by anything.
    pub images_deleted: u64,
}

/// The cutoffs (µs UTC, exclusive) of one run, already limited by the rollup, aggregate and label marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cutoffs {
    pub label_l1: i64,
    pub history: i64,
}

/// One retention pass: the statements that list the times of its rows before the cutoff (`?1`), and those that
/// delete one day `[?1, ?2)`. With `keeps_recording_state`, a statement may also name the id of the recording
/// change in force at the cutoff by the parameter [`KEEP`] (NULL when there is none), which it keeps.
struct Pass {
    key: &'static str,
    point: &'static str,
    times: &'static [&'static str],
    delete: &'static [&'static str],
    keeps_recording_state: bool,
}

const LABEL_L1: Pass = Pass {
    key: RETENTION_LABEL_L1_KEY,
    point: failpoint::RETENTION_MID,
    times: &["SELECT day FROM label_rollup WHERE level = 60 AND day < ?1"],
    delete: &["DELETE FROM label_rollup WHERE level = 60 AND day >= ?1 AND day < ?2"],
    keeps_recording_state: false,
};

/// The numeric rollups are deleted through the series list, so that each day is found from the
/// `UNIQUE (level, series, day)` index instead of a scan of every hour rollup.
const L2: Pass = Pass {
    key: RETENTION_L2_KEY,
    point: failpoint::RETENTION_L2_MID,
    times: &[
        "SELECT DISTINCT day FROM rollup WHERE level = 3600 AND day < ?1",
        "SELECT day FROM label_rollup WHERE level = 3600 AND day < ?1",
    ],
    delete: &[
        "DELETE FROM rollup WHERE level = 3600 AND series IN (SELECT id FROM series) \
         AND day >= ?1 AND day < ?2",
        "DELETE FROM label_rollup WHERE level = 3600 AND day >= ?1 AND day < ?2",
    ],
    keeps_recording_state: false,
};

const HISTORY: Pass = Pass {
    key: RETENTION_HISTORY_KEY,
    point: failpoint::RETENTION_HISTORY_MID,
    times: &[
        "SELECT DISTINCT day FROM proc_day WHERE day < ?1",
        "SELECT end_ts FROM episode WHERE end_ts < ?1",
        "SELECT end_ts FROM workload_session WHERE end_ts < ?1",
        "SELECT ts FROM event WHERE ts < ?1 AND kind <> 6 AND id IS NOT :keep",
        // Review 633-robustness-2 (BC-3812): the session end, which no index orders, through `time_data!`: a text
        // there was read whole.
        concat!(
            "SELECT end_ts FROM session WHERE ",
            time_data!("end_ts"),
            " < ?1"
        ),
        // Item 633 (BC-3745): the quarantine's time through `column_data!`, which reads no long text.
        concat!(
            "SELECT ",
            column_data!("ts"),
            " FROM quarantine WHERE ",
            column_data!("ts"),
            " < ?1"
        ),
        "SELECT ts FROM system_event WHERE ts < ?1",
    ],
    delete: &[
        "DELETE FROM proc_day WHERE day >= ?1 AND day < ?2",
        "DELETE FROM episode WHERE end_ts >= ?1 AND end_ts < ?2",
        "DELETE FROM workload_session WHERE end_ts >= ?1 AND end_ts < ?2",
        "DELETE FROM event WHERE ts >= ?1 AND ts < ?2 AND kind <> 6 AND id IS NOT :keep",
        concat!(
            "DELETE FROM session WHERE ",
            time_data!("end_ts"),
            " >= ?1 AND ",
            time_data!("end_ts"),
            " < ?2"
        ),
        concat!(
            "DELETE FROM quarantine WHERE ",
            column_data!("ts"),
            " >= ?1 AND ",
            column_data!("ts"),
            " < ?2"
        ),
        "DELETE FROM system_event WHERE ts >= ?1 AND ts < ?2",
    ],
    keeps_recording_state: true,
};

// The statements above name inventory changes by their code.
const _: () = assert!(EventKind::InventoryChange as u8 == 6);
const _: () = assert!(Level::L1.seconds() == 60 && Level::L2.seconds() == 3600);

/// The id of the recording change in force at `cutoff` (#88): the latest one before it (the later row on equal
/// times) that decodes, as [`crate::event::last_recording_change`] reads them. The newer rows it refuses are not
/// counted (item 519): they lie before the cutoff, in the days this pass deletes, and `perfy-collector doctor` reports
/// every refused event row while it is stored (`event::refused_rows`).
fn recording_in_force(conn: &Connection, cutoff: i64) -> rusqlite::Result<Option<i64>> {
    let kind = EventKind::RecordingChange as i64;
    let mut st = conn.prepare(concat!(
        "SELECT id, ts, ",
        crate::event::event_data!(),
        " FROM event WHERE ts < ?1 AND kind = ?2 ORDER BY ts DESC, id DESC"
    ))?;
    let mut rows = st.query((cutoff, kind))?;
    while let Some(r) = rows.next()? {
        // A row whose time is not an integer, which only a damaged file holds, is no change in force (item 635,
        // BC-3804): read with `get::<i64>`, it failed the history pass on every daily run.
        let ValueRef::Integer(ts) = r.get_ref(1)? else {
            continue;
        };
        if crate::event::stored(ts, kind, r.get_ref(2)?).is_ok() {
            return r.get(0).map(Some);
        }
    }
    Ok(None)
}

/// The deletes of every pass, for the test of their row by row form ([`crate::damaged_key`]).
#[cfg(test)]
pub(crate) fn deletes() -> impl Iterator<Item = &'static str> {
    [LABEL_L1, L2, HISTORY]
        .into_iter()
        .flat_map(|pass| pass.delete.iter().copied())
}

/// The named parameter by which a statement of a pass names the row it keeps (item 192: by name, not by the
/// statement's parameter count).
const KEEP: &str = ":keep";

/// Binds the positional `values` (`?1`, `?2`, ...) of `st` and, when it names [`KEEP`], `keep`. A statement with
/// any other parameter is refused (`InvalidParameterCount`) rather than run with a NULL in it.
fn bind(st: &mut Statement<'_>, values: &[i64], keep: Option<i64>) -> rusqlite::Result<()> {
    let keep_at = st.parameter_index(KEEP)?;
    let expected = values.len().saturating_add(usize::from(keep_at.is_some()));
    if st.parameter_count() != expected {
        return Err(rusqlite::Error::InvalidParameterCount(
            st.parameter_count(),
            expected,
        ));
    }
    for (i, v) in values.iter().enumerate() {
        st.raw_bind_parameter(i.saturating_add(1), v)?;
    }
    if let Some(i) = keep_at {
        st.raw_bind_parameter(i, keep)?;
    }
    Ok(())
}

/// The UTC days of the rows of `pass` before `cutoff`, without the row `keep`.
fn days_before(
    conn: &Connection,
    pass: &Pass,
    cutoff: i64,
    keep: Option<i64>,
) -> rusqlite::Result<BTreeSet<i64>> {
    let mut days = BTreeSet::new();
    for sql in pass.times {
        let mut st = conn.prepare(sql)?;
        bind(&mut st, &[cutoff], keep)?;
        let mut rows = st.raw_query();
        while let Some(r) = rows.next()? {
            // Item 635 (BC-3804): a real, which only a damaged file holds (about 8.8e-309 after one flipped bit of a
            // time's serial type), names no day: the time may be read from the index entry of an intact row of any
            // day, and the delete of 1970-01-01 would remove that row, since a delete of a table without foreign
            // keys does not compare the entry with the record. The row stays. A text, a blob or NULL is never below
            // the cutoff in SQLite's order.
            if let Some(t) = crate::typed::integer_at(r, 0)? {
                days.insert(day_start(Timestamp::from_micros(t)).micros());
            }
        }
    }
    Ok(days)
}

/// Runs `pass` up to `cutoff`: one transaction per UTC day with rows, committed with the mark, until `deadline`
/// (asked before each day). Returns the days and the rows deleted, and false when the deadline passed before the
/// last day (the next call lists the days that are left from the rows). A row whose delete meets an index entry that
/// does not match it stays and goes to `left` (item 635, BC-3931, [`crate::damaged_key`]).
fn run_pass(
    conn: &Connection,
    pass: &Pass,
    cutoff: i64,
    left: &mut LeftRows,
    deadline: &crate::jobs::Deadline,
) -> Result<(u64, u64, bool), JobError> {
    let (mut days, mut rows) = (0u64, 0u64);
    let keep = if pass.keeps_recording_state {
        recording_in_force(conn, cutoff)?
    } else {
        None
    };
    for day in days_before(conn, pass, cutoff, keep)? {
        if deadline.stop() {
            return Ok((days, rows, false));
        }
        let end = day.saturating_add(DAY_US);
        let (deleted, kept, done) = whole_or_by_row(deadline, |by_row| {
            let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let mut deleted = 0u64;
            for sql in pass.delete {
                let n = by_row.delete(&tx, sql, |st| bind(st, &[day, end], keep))?;
                deleted = deleted.saturating_add(n);
            }
            if !by_row.stopped() {
                let done = mark(&tx, pass.key)?.map_or(end, |m| m.micros().max(end));
                set_mark(&tx, pass.key, Timestamp::from_micros(done))?;
            }
            failpoint::hit(pass.point);
            tx.commit()?;
            Ok(deleted)
        })?;
        left.append(&kept);
        rows = rows.saturating_add(deleted);
        if !done {
            return Ok((days, rows, false));
        }
        days = days.saturating_add(1);
        deadline.worked();
    }
    Ok((days, rows, true))
}

/// Deletes the image names that no instance and no process aggregate names, except `keep`; one whose delete meets an
/// index entry that does not match it stays and goes to `left` (item 635, BC-3931).
fn delete_unnamed_images(
    conn: &Connection,
    keep: &BTreeSet<i64>,
    left: &mut LeftRows,
) -> rusqlite::Result<u64> {
    let (deleted, kept, _) = whole_or_by_row(&crate::jobs::Deadline::none(), |pass| {
        let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let unnamed: Vec<i64> = {
            let mut st = tx.prepare(
                "SELECT id FROM proc_image WHERE id NOT IN (SELECT image FROM proc_instance) \
                 AND id NOT IN (SELECT image FROM proc_day)",
            )?;
            st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
        };
        let mut deleted = 0u64;
        {
            let mut delete = tx.prepare("DELETE FROM proc_image WHERE id = ?1")?;
            for id in unnamed.into_iter().filter(|id| !keep.contains(id)) {
                let n = pass.delete_id(&tx, "proc_image", &mut delete, id)?;
                deleted = deleted.saturating_add(n);
            }
        }
        tx.commit()?;
        Ok(deleted)
    })?;
    left.append(&kept);
    Ok(deleted)
}

/// The history-tier passes of one daily run (the caller checked that the tier is bounded), until `deadline`:
/// false when it passed before they were done.
pub(crate) fn retain_history(
    conn: &Connection,
    cutoffs: &Cutoffs,
    keep_images: &BTreeSet<i64>,
    left: &mut LeftRows,
    report: &mut HistoryReport,
    deadline: &crate::jobs::Deadline,
) -> Result<bool, JobError> {
    let (_, rows, done) = run_pass(conn, &LABEL_L1, cutoffs.label_l1, left, deadline)?;
    report.label_l1_rows_deleted = report.label_l1_rows_deleted.saturating_add(rows);
    if !done {
        return Ok(false);
    }
    let (days, rows, done) = run_pass(conn, &L2, cutoffs.history, left, deadline)?;
    report.l2_days_deleted = report.l2_days_deleted.saturating_add(days);
    report.l2_rows_deleted = report.l2_rows_deleted.saturating_add(rows);
    if !done {
        return Ok(false);
    }
    let (days, rows, done) = run_pass(conn, &HISTORY, cutoffs.history, left, deadline)?;
    report.history_days_deleted = report.history_days_deleted.saturating_add(days);
    report.history_rows_deleted = report.history_rows_deleted.saturating_add(rows);
    if !done {
        return Ok(false);
    }
    report.images_deleted =
        report
            .images_deleted
            .saturating_add(delete_unnamed_images(conn, keep_images, left)?);
    Ok(true)
}

/// Whether `a` keeps at least `b` days (`None`: forever).
fn at_least(a: Option<i64>, b: Option<i64>) -> bool {
    match (a, b) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(a), Some(b)) => a >= b,
    }
}

/// The longer of two retentions (`None`: forever). Not `Option::max`, which orders `None` first.
fn longer(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        _ => None,
    }
}

impl JobPolicy {
    /// Each tier kept as long as the longer of `self` and `other` keeps it (forever is the longest); the batch
    /// and vacuum settings of `self`.
    pub fn keeping_also(&self, other: &JobPolicy) -> JobPolicy {
        JobPolicy {
            raw_days: longer(self.raw_days, other.raw_days),
            l1_days: longer(self.l1_days, other.l1_days),
            history_days: longer(self.history_days, other.history_days),
            ..*self
        }
    }

    /// Whether `self` keeps every tier at least as long as `other` (so it deletes nothing that `other` keeps).
    pub fn keeps_at_least(&self, other: &JobPolicy) -> bool {
        at_least(self.raw_days, other.raw_days)
            && at_least(self.l1_days, other.l1_days)
            && at_least(self.history_days, other.history_days)
    }
}

/// The daily run scheduled on the UTC day of `now`: 00:05 UTC ([`crate::jobs::is_due`]).
pub fn scheduled_run(now: Timestamp) -> Timestamp {
    Timestamp::from_micros(
        day_start(now)
            .micros()
            .saturating_add(START_AFTER_MIDNIGHT_US),
    )
}

/// The first daily run scheduled at or after `t`.
pub fn first_run_at_or_after(t: Timestamp) -> Timestamp {
    let run = scheduled_run(t);
    if run >= t {
        run
    } else {
        Timestamp::from_micros(run.micros().saturating_add(DAY_US))
    }
}

/// A retention change in its grace (RS-1): until the first daily run scheduled at or after `not_before`, each tier
/// keeps at least what `kept` keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grace {
    pub kept: JobPolicy,
    pub not_before: Timestamp,
}

impl Grace {
    /// Whether the daily run of the UTC day of `now` is still within the grace.
    pub fn holds_at(&self, now: Timestamp) -> bool {
        scheduled_run(now) < self.not_before
    }
}

/// The policy the daily run of the UTC day of `now` applies: `policy`, kept at least as long as the grace's policy
/// while the grace holds.
pub fn policy_in_force(policy: &JobPolicy, grace: Option<&Grace>, now: Timestamp) -> JobPolicy {
    match grace {
        Some(g) if g.holds_at(now) => policy.keeping_also(&g.kept),
        _ => *policy,
    }
}

/// The grace after a change at `now` from `policy` (under `grace`) to `new`, effective from the first daily run
/// scheduled at or after `not_before`: what the current state keeps stays kept until then (and until the end of
/// a grace still running, if later). `None` when `new` keeps everything the current state keeps (a lengthening, or
/// an Undo back to the policy the grace keeps): nothing waits.
pub fn grace_after_change(
    policy: &JobPolicy,
    grace: Option<&Grace>,
    new: &JobPolicy,
    not_before: Timestamp,
    now: Timestamp,
) -> Option<Grace> {
    let kept = policy_in_force(policy, grace, now);
    if new.keeps_at_least(&kept) {
        return None;
    }
    let not_before = match grace {
        Some(g) if g.holds_at(now) => not_before.max(g.not_before),
        _ => not_before,
    };
    Some(Grace { kept, not_before })
}

/// What a change from `old` to `new` will delete that `old` keeps: per tier, the UTC midnight before which the
/// data goes at the daily run `at` (the first one scheduled at or after the end of the grace). A tier whose
/// retention is not shortened deletes nothing (`None`). This is an upper bound: a day is deleted only once it is
/// rolled up, and a tier without data before the date deletes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingDeletion {
    pub at: Timestamp,
    /// Raw samples and process data.
    pub raw_before: Option<Timestamp>,
    /// Minute rollups (and, once the history tier is bounded, the label rollups of level 60).
    pub minute_before: Option<Timestamp>,
    /// Hour rollups, events, episodes, sessions, process aggregates.
    pub history_before: Option<Timestamp>,
}

impl PendingDeletion {
    /// Whether the change deletes nothing that `old` keeps.
    pub fn is_empty(&self) -> bool {
        self.raw_before.is_none() && self.minute_before.is_none() && self.history_before.is_none()
    }
}

/// [`PendingDeletion`] of a change from `old` to `new` whose grace ends at `not_before` (pure: no store access).
pub fn pending_deletion(
    old: &JobPolicy,
    new: &JobPolicy,
    not_before: Timestamp,
) -> PendingDeletion {
    let at = first_run_at_or_after(not_before);
    let today = day_start(at).micros();
    let cut = |days: i64| Timestamp::from_micros(today.saturating_sub(days.saturating_mul(DAY_US)));
    // The days of a tier `new` keeps less long than `old` (a tier kept forever is never shortened).
    let shorter = |new: Option<i64>, old: Option<i64>| new.filter(|_| !at_least(new, old));
    let label_l1_starts = old.history_days.is_none() && new.history_days.is_some();
    PendingDeletion {
        at,
        raw_before: shorter(new.raw_days, old.raw_days).map(cut),
        minute_before: match new.l1_days {
            Some(n) if label_l1_starts || !at_least(Some(n), old.l1_days) => Some(cut(n)),
            _ => None,
        },
        history_before: shorter(new.history_days, old.history_days).map(cut),
    }
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
