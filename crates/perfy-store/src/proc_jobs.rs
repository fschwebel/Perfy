//! The process part of the daily job (storage.md §10): `proc_day` aggregates of every completed UTC day, and
//! the retention of process blobs and instances with the raw data.
//!
//! Aggregates: per UTC day and image, the instances seen, the stored rows, the CPU time (sum and largest row,
//! 100 ns), the largest private bytes and working set (bytes) and the I/O bytes read and written (sum). They
//! sum the stored rows: while IDLE thinning keeps one tick in ten, a row stands for one second, not ten. One
//! transaction per day, committed with the mark `proc_day` (every day before it is aggregated); a re-run
//! replaces a day's rows with the same values. Aggregates are kept forever, like L2 rollups.
//!
//! Retention: the process blobs of a day are deleted in the raw retention transaction of that day, once the
//! day is aggregated; instances whose last row is before the end of that day go with them (their children keep
//! the parent PID; the link becomes NULL), except the instances the writer still holds rows of. Image names
//! are kept (a few kilobytes; `proc_day` names them).

use crate::damaged_key::Pass;
use crate::failpoint;
use crate::jobs::{mark, set_mark};
use crate::proc_query::{for_each_sealed, instance_images};
use crate::procs::{IO_LSB_B, MEMORY_LSB_B};
use crate::quarantine::CorruptRow;
use crate::rollup::{DAY_US, day_start};
use perfy_model::time::Timestamp;
use rusqlite::{Connection, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};

/// Every day before this mark has its `proc_day` rows.
pub const PROC_DAY_KEY: &str = "proc_day";

/// One `proc_day` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DayAggregate {
    pub instances: u64,
    pub rows: u64,
    /// 100 ns units.
    pub cpu_time: i64,
    pub cpu_time_max: i64,
    pub private_max: i64,
    pub working_set_max: i64,
    pub io_bytes: i64,
}

/// The UTC day of the first process blob at or after `from`.
fn next_proc_day(
    conn: &Connection,
    from: Option<Timestamp>,
) -> rusqlite::Result<Option<Timestamp>> {
    let first = conn.query_row(
        concat!(
            "SELECT min(block_start) FROM proc_block WHERE block_start >= ?1 AND ",
            crate::typed::is_time!("block_start")
        ),
        [from.map_or(i64::MIN, Timestamp::micros)],
        |r| crate::typed::integer_at(r, 0),
    )?;
    Ok(first.map(|t| day_start(Timestamp::from_micros(t))))
}

/// The aggregates of one day by image id (`proc_image.id`), and the corrupt blobs met. Item 635 (BC-3747, BC-3804):
/// keyed by the id, not by the image name, which a damaged file can hold as bytes that are not UTF-8 (decoded
/// lossily, the name matched no stored image and the day's aggregates of the image were never written), and each
/// instance read for its image only, so that a damaged pid, creation time or time of an instance leaves its rows in
/// the aggregate.
pub fn aggregate_day(
    conn: &Connection,
    day: Timestamp,
) -> rusqlite::Result<(BTreeMap<i64, DayAggregate>, Vec<CorruptRow>)> {
    let end = Timestamp::from_micros(day.micros().saturating_add(DAY_US));
    // V5 (docs/dev/overhead.md): one process block decoded at a time; a day of ticks unpacked at once took
    // up to about 200 MB (24 rows per second).
    let mut corrupt = Vec::new();
    // Instance id -> image id.
    let mut known: BTreeMap<i64, i64> = BTreeMap::new();
    let mut out: BTreeMap<i64, (BTreeSet<i64>, DayAggregate)> = BTreeMap::new();
    let scale = |v: i64, lsb: u64| v.saturating_mul(i64::try_from(lsb).unwrap_or(i64::MAX));
    let mut failed: Option<rusqlite::Error> = None;
    for_each_sealed(conn, day, end, &mut corrupt, |_, ticks| {
        if failed.is_some() {
            return;
        }
        let new: BTreeSet<i64> = ticks
            .iter()
            .flat_map(|t| t.rows.iter().map(|r| r.instance))
            .filter(|id| !known.contains_key(id))
            .collect();
        match instance_images(conn, new) {
            Ok(found) => known.extend(found),
            Err(e) => {
                failed = Some(e);
                return;
            }
        }
        for t in &ticks {
            for r in &t.rows {
                let Some(image) = known.get(&r.instance) else {
                    continue;
                };
                let (seen, a) = out.entry(*image).or_default();
                seen.insert(r.instance);
                a.rows += 1;
                let cpu = r.cpu_time.unwrap_or(0);
                a.cpu_time = a.cpu_time.saturating_add(cpu);
                a.cpu_time_max = a.cpu_time_max.max(cpu);
                a.private_max = a.private_max.max(scale(r.private_bytes, MEMORY_LSB_B));
                a.working_set_max = a.working_set_max.max(scale(r.working_set, MEMORY_LSB_B));
                let io = r
                    .io_read
                    .unwrap_or(0)
                    .saturating_add(r.io_write.unwrap_or(0));
                a.io_bytes = a.io_bytes.saturating_add(scale(io, IO_LSB_B));
            }
        }
    })?;
    if let Some(e) = failed {
        return Err(e);
    }
    let days = out
        .into_iter()
        .map(|(image, (seen, mut a))| {
            a.instances = seen.len() as u64;
            (image, a)
        })
        .collect();
    Ok((days, corrupt))
}

/// What the process part of one daily run did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcJobReport {
    /// Days whose `proc_day` rows were written.
    pub days_aggregated: Vec<Timestamp>,
    /// `proc_day` rows written.
    pub day_rows: u64,
    /// Process blobs and instances deleted by retention.
    pub blocks_deleted: u64,
    pub instances_deleted: u64,
}

/// Writes the `proc_day` rows of every completed day not yet aggregated (the caller sealed every block before
/// `today`). Corrupt blobs are added to `corrupt`.
pub fn aggregate_days(
    conn: &Connection,
    today: Timestamp,
    report: &mut ProcJobReport,
    corrupt: &mut Vec<CorruptRow>,
) -> rusqlite::Result<()> {
    aggregate_days_within(conn, today, report, corrupt, &crate::jobs::Deadline::none()).map(|_| ())
}

/// [`aggregate_days`] until `deadline`, asked before each day: false when it passed before every day was done
/// (the `proc_day` mark says where the next call goes on).
pub(crate) fn aggregate_days_within(
    conn: &Connection,
    today: Timestamp,
    report: &mut ProcJobReport,
    corrupt: &mut Vec<CorruptRow>,
    deadline: &crate::jobs::Deadline,
) -> rusqlite::Result<bool> {
    loop {
        let day = match mark(conn, PROC_DAY_KEY)? {
            Some(day) => day,
            None => match next_proc_day(conn, None)? {
                Some(first) => first,
                None => return Ok(true),
            },
        };
        if day >= today {
            return Ok(true);
        }
        if deadline.stop() {
            return Ok(false);
        }
        let (aggregates, mut bad) = aggregate_day(conn, day)?;
        let following = Timestamp::from_micros(day.micros() + DAY_US);
        // Item 635 (review damage-3): a day that has its aggregates already (the mark was lost) keeps them unless every
        // block of the day is still there: fewer blocks give smaller sums. A quarantine that does not read may hold one.
        let stored = conn
            .prepare("SELECT 1 FROM proc_day WHERE day = ?1")?
            .exists([day.micros()])
            .unwrap_or(false);
        let moved = || {
            let origin = crate::quarantine::Origin::ProcBlock;
            crate::quarantine::starts_in(conn, origin, day, following).unwrap_or(true)
        };
        let kept = stored && (!bad.is_empty() || moved());
        let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        corrupt.append(&mut bad);
        if !kept {
            // Item 635: `proc_day.image` is written from the image id, which `instance_images` took from a stored
            // `proc_image` row, so each aggregate writes its row (the name is for display only).
            let mut upsert = tx.prepare(
                "INSERT INTO proc_day (day, image, instances, rows, cpu_time, cpu_time_max, private_max, \
                 working_set_max, io_bytes) SELECT ?1, id, ?3, ?4, ?5, ?6, ?7, ?8, ?9 FROM proc_image \
                 WHERE id = ?2 ON CONFLICT (day, image) DO UPDATE SET instances = excluded.instances, \
                 rows = excluded.rows, cpu_time = excluded.cpu_time, cpu_time_max = excluded.cpu_time_max, \
                 private_max = excluded.private_max, working_set_max = excluded.working_set_max, \
                 io_bytes = excluded.io_bytes",
            )?;
            for (image, a) in &aggregates {
                report.day_rows += upsert.execute((
                    day.micros(),
                    image,
                    a.instances as i64,
                    a.rows as i64,
                    a.cpu_time,
                    a.cpu_time_max,
                    a.private_max,
                    a.working_set_max,
                    a.io_bytes,
                ))? as u64;
            }
        }
        let target = next_proc_day(&tx, Some(following))?.map_or(today, |d| d.min(today));
        set_mark(&tx, PROC_DAY_KEY, target.max(following))?;
        failpoint::hit(failpoint::PROC_DAY_MID);
        tx.commit()?;
        report.days_aggregated.push(day);
        deadline.worked();
    }
}

/// The end of the last day whose process data may be deleted: every day before the `proc_day` mark is
/// aggregated (no mark and no blob before `today`: nothing restricts).
pub fn aggregated_until(conn: &Connection, today: Timestamp) -> rusqlite::Result<i64> {
    if let Some(m) = mark(conn, PROC_DAY_KEY)? {
        return Ok(m.micros());
    }
    let pending = next_proc_day(conn, None)?.is_some_and(|d| d < today);
    Ok(if pending { i64::MIN } else { i64::MAX })
}

/// Deletes, inside the caller's retention transaction of the day `[day, end)`, the process blobs of the day
/// and the instances whose last row is before `end`, except `keep`; a row whose delete meets an index entry that does not
/// match it stays when `pass` goes row by row (item 635, BC-3931, [`crate::damaged_key`]).
pub(crate) fn delete_day(
    conn: &Connection,
    day: i64,
    end: i64,
    keep: &BTreeSet<i64>,
    pass: &mut Pass<'_>,
    report: &mut ProcJobReport,
) -> rusqlite::Result<()> {
    report.blocks_deleted += pass.delete(
        conn,
        "DELETE FROM proc_block WHERE block_start >= ?1 AND block_start < ?2",
        |st| {
            st.raw_bind_parameter(1, day)?;
            st.raw_bind_parameter(2, end)
        },
    )?;
    if pass.stopped() {
        return Ok(());
    }
    let old: Vec<i64> = {
        let mut st = conn.prepare("SELECT id FROM proc_instance WHERE last_ts < ?1")?;
        st.query_map([end], |r| r.get(0))?
            .collect::<Result<_, _>>()?
    };
    let mut delete = conn.prepare("DELETE FROM proc_instance WHERE id = ?1")?;
    for id in old.into_iter().filter(|id| !keep.contains(id)) {
        report.instances_deleted += pass.delete_id(conn, "proc_instance", &mut delete, id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobPolicy;
    use crate::testutil::{
        BASE, DAY, HOUR, SECOND, daily_rows, dump, fixture, frame, no_flush, proc_section, ts,
    };
    use crate::writer::StagePolicy;
    use perfy_model::frame::{GroupId, SampleFlags};
    use perfy_testkit::TestDir;

    const G1: GroupId = GroupId(1);
    const STEP: i64 = 60 * SECOND;

    /// The aggregates of `daily_rows` over the ticks of one day, computed naively.
    fn oracle(day: i64) -> BTreeMap<String, DayAggregate> {
        let mut out: BTreeMap<String, (BTreeSet<(u64, i64)>, DayAggregate)> = BTreeMap::new();
        let mut t = day;
        while t < day + DAY {
            for (pid, ct, _, image, cpu, private, read) in daily_rows(t) {
                let (seen, a) = out.entry(image.to_owned()).or_default();
                seen.insert((pid, ct));
                a.rows += 1;
                a.cpu_time += cpu;
                a.cpu_time_max = a.cpu_time_max.max(cpu);
                a.private_max = a.private_max.max(private as i64);
                a.working_set_max = a.working_set_max.max(private as i64);
                a.io_bytes += read as i64;
            }
            t += STEP;
        }
        out.into_iter()
            .map(|(image, (seen, mut a))| {
                a.instances = seen.len() as u64;
                (image, a)
            })
            .collect()
    }

    fn stored(conn: &Connection, day: i64) -> BTreeMap<String, DayAggregate> {
        let mut st = conn
            .prepare(
                "SELECT g.name, d.instances, d.rows, d.cpu_time, d.cpu_time_max, d.private_max, \
                 d.working_set_max, d.io_bytes FROM proc_day d JOIN proc_image g ON g.id = d.image \
                 WHERE d.day = ?1",
            )
            .expect("prepare");
        st.query_map([day], |r| {
            Ok((
                r.get(0)?,
                DayAggregate {
                    instances: r.get::<_, i64>(1)? as u64,
                    rows: r.get::<_, i64>(2)? as u64,
                    cpu_time: r.get(3)?,
                    cpu_time_max: r.get(4)?,
                    private_max: r.get(5)?,
                    working_set_max: r.get(6)?,
                    io_bytes: r.get(7)?,
                },
            ))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).expect("count")
    }

    /// Three days of process rows every minute: each completed day gets the aggregates of a naive oracle, a
    /// second run changes nothing, and retention deletes the process blobs and the instances of the days it
    /// deletes, after their aggregates, keeping the aggregates.
    #[test]
    fn process_days_are_aggregated_once_and_retained_like_raw_data() {
        let dir = TestDir::new("proc-jobs");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        let mut t = BASE;
        while t < BASE + 3 * DAY {
            let f = frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]);
            let section = proc_section(G1, t, &daily_rows(t));
            assert!(w.accept_with_processes(&f, Some(&section)).expect("accept"));
            t += STEP;
        }
        let now = ts(BASE + 3 * DAY + HOUR);
        let report = w.run_daily(now, &JobPolicy::default()).expect("daily");
        assert_eq!(
            report.procs.days_aggregated,
            [ts(BASE), ts(BASE + DAY), ts(BASE + 2 * DAY)]
        );
        for day in 0..3 {
            let day = BASE + day * DAY;
            assert_eq!(stored(w.connection(), day), oracle(day), "day {day}");
        }
        let before = dump(w.connection());
        let again = w.run_daily(now, &JobPolicy::default()).expect("again");
        assert_eq!(again.procs, ProcJobReport::default());
        assert_eq!(dump(w.connection()), before, "a second run changes nothing");
        // Keep one day of raw data: days 0 and 1 go.
        let policy = JobPolicy {
            raw_days: Some(1),
            ..JobPolicy::default()
        };
        let report = w
            .run_daily(ts(BASE + 3 * DAY + 2 * HOUR), &policy)
            .expect("retention");
        assert_eq!(report.raw_days_deleted, 2);
        let conn = w.connection();
        assert_eq!(
            count(conn, "SELECT min(block_start) FROM proc_block") / DAY,
            BASE / DAY + 2,
            "{report:?}"
        );
        // cargo.exe of days 0 and 1 are gone; rustc.exe (one instance over days 0-4) stays, without its parent.
        let left: Vec<(i64, i64, Option<i64>)> = conn
            .prepare("SELECT pid, create_time, parent FROM proc_instance ORDER BY pid, create_time")
            .expect("prepare")
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("rows");
        let day0 = BASE / DAY;
        assert_eq!(
            left,
            [(500, day0 * 10 + 20, None), (501, day0 / 5 * 50 + 1, None)]
        );
        assert_eq!(report.procs.instances_deleted, 2);
        assert_eq!(
            count(conn, "SELECT count(DISTINCT day) FROM proc_day"),
            3,
            "aggregates stay"
        );
        assert_eq!(
            count(conn, "SELECT count(*) FROM proc_image"),
            2,
            "image names stay"
        );
    }
}
