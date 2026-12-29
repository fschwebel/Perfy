//! Daily job tests: rollups against an oracle of accepted frames, idempotence, retention, 40 simulated
//! days under a manual clock across the DST change of 2026-10-25, and crashes at the job failpoints.

use super::*;
use crate::db::{Access, open};
use crate::reader::read_series;
use crate::rollup::{Rollup, RollupParams};
use crate::testutil::{
    BASE, DAY, HOUR, Oracle, SECOND, desc, dump, fixture, no_flush, random_frame, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::time::{Clock, ManualClock};
use perfy_model::units::Resolution;
use perfy_testkit::{Rng, TestDir, check};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

const MINUTE: i64 = 60 * SECOND;

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).expect("count")
}

/// Random frames of the three fixture groups over `days` days from BASE, with gaps of minutes to hours
/// (a gap after a frame with probability `jumps`); with `procs`, the frames of group 1 carry the process
/// rows of `daily_rows`.
fn fill(
    rng: &mut Rng,
    w: &mut Writer,
    series: &BTreeMap<GroupId, Vec<SeriesId>>,
    days: i64,
    jumps: f64,
    procs: bool,
) -> Oracle {
    let mut oracle = Oracle::default();
    let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
    let end = BASE + days * DAY;
    loop {
        let (g, period) = crate::testutil::GROUPS[rng.below(3) as usize];
        let group = GroupId(g);
        let t = clock.entry(group).or_insert(BASE - period);
        *t += if rng.chance(jumps) {
            rng.range_i64(1, 8 * 60) * MINUTE
        } else {
            period
        };
        if *t >= end {
            if clock.len() == 3 && clock.values().all(|t| *t >= end) {
                break;
            }
            continue;
        }
        let f = random_frame(rng, group, *t, &series[&group]);
        oracle.accept(&f);
        let section = (procs && g == 1)
            .then(|| crate::testutil::proc_section(group, *t, &crate::testutil::daily_rows(*t)));
        w.accept_with_processes(&f, section.as_ref())
            .expect("accept");
    }
    oracle
}

/// The valid samples of `s` in `[day, day + 1 day)` according to the oracle.
fn oracle_samples(oracle: &Oracle, s: SeriesId, day: i64) -> Vec<(Timestamp, i64)> {
    oracle
        .data
        .values()
        .flatten()
        .filter(|(t, _)| t.micros() >= day && t.micros() < day + DAY)
        .filter_map(|(t, samples)| samples.get(&s).and_then(|x| x.value).map(|v| (*t, v)))
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .collect()
}

#[test]
fn rollups_of_completed_days_equal_the_oracle_and_a_second_run_changes_nothing() {
    check("jobs-rollup-oracle", 3, |rng, case| {
        let dir = TestDir::new("jobs-oracle");
        let stage = StagePolicy {
            interval_us: HOUR,
            ..StagePolicy::default()
        };
        let (mut w, series) = fixture(dir.path(), stage);
        no_flush(&w);
        let params = RollupParams {
            hot_threshold: Some(5.0),
            edges: vec![-10.0, 0.0, 10.0],
        };
        crate::catalogue::set_rollup_params(w.connection(), "g1.s0", &params)
            .map_err(|e| e.to_string())?;
        let oracle = fill(rng, &mut w, &series, 4, 0.01, false);
        // Mid-afternoon of day 3: days 0-2 are complete, day 3 is not.
        let now = ts(BASE + 3 * DAY + 15 * HOUR);
        let policy = JobPolicy {
            rollup_batch: 1 + rng.below(4) as usize,
            ..JobPolicy::default()
        };
        let report = w.run_daily(now, &policy).map_err(|e| e.to_string())?;
        if report.days_rolled_up != [ts(BASE), ts(BASE + DAY), ts(BASE + 2 * DAY)] {
            return Err(format!(
                "case {case}: rolled up {:?}",
                report.days_rolled_up
            ));
        }
        let conn = w.connection();
        for ids in series.values() {
            for s in ids {
                let p = rollup::series_params(conn, *s)
                    .map_err(|e| e.to_string())?
                    .map(|p| p.1)
                    .unwrap_or_default();
                for d in 0..3 {
                    let day = BASE + d * DAY;
                    let samples = oracle_samples(&oracle, *s, day);
                    for level in Level::ALL {
                        let stored = rollup::load(conn, *s, level, ts(day), ts(day + DAY))
                            .map_err(|e| e.to_string())?;
                        let expected: Rollup = rollup::compute(
                            level,
                            ts(day),
                            &samples,
                            Resolution::new(1.0).expect("lsb"),
                            &p,
                        );
                        if stored.days.len() != 1 || stored.days[0].1 != expected {
                            return Err(format!(
                                "case {case}: series {} day {d} {level:?} differs",
                                s.0
                            ));
                        }
                    }
                }
            }
        }
        if count(
            conn,
            "SELECT count(*) FROM rollup WHERE day >= 20003 * 86400000000",
        ) != 0
        {
            return Err("the incomplete day was rolled up".to_owned());
        }
        let before = dump(conn);
        let again = w.run_daily(now, &policy).map_err(|e| e.to_string())?;
        if again != JobReport::default() || dump(w.connection()) != before {
            return Err(format!(
                "case {case}: a second run changed something: {again:?}"
            ));
        }
        Ok(())
    });
}

/// One sample per day for `days` days: retention keeps raw data 30 days, L1 365 days, L2 forever.
#[test]
fn retention_keeps_raw_30_days_l1_365_days_and_l2_forever() {
    let dir = TestDir::new("jobs-retention");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    let days = 400;
    for d in 0..days {
        let f = crate::testutil::frame(
            GroupId(1),
            BASE + d * DAY + 12 * HOUR,
            &[(s, Some(d as f64), SampleFlags::NONE)],
        );
        w.accept(&f).expect("accept");
    }
    let today = BASE + days * DAY;
    // Without rollups, retention deletes nothing.
    let mut report = JobReport::default();
    let done = retain(
        w.connection(),
        ts(today + HOUR),
        &JobPolicy::default(),
        &Keep::default(),
        &mut report,
        &Deadline::none(),
    )
    .expect("retain");
    assert!(done);
    assert_eq!(report, JobReport::default());
    let report = w
        .run_daily(ts(today + HOUR), &JobPolicy::default())
        .expect("run");
    assert_eq!(report.days_rolled_up.len() as i64, days);
    assert_eq!(report.raw_days_deleted, (days - 30) as u64);
    assert_eq!(report.l1_rows_deleted, (days - 365) as u64);
    let conn = w.connection();
    let first = |sql: &str| count(conn, sql);
    assert_eq!(
        first("SELECT min(block_start) FROM raw_ticks"),
        today - 30 * DAY + 12 * HOUR,
        "a day of one 4 h block is not moved (a day block would not be smaller)"
    );
    assert_eq!(first("SELECT count(*) FROM raw_chunk"), 30);
    assert_eq!(
        first("SELECT min(day) FROM rollup WHERE level = 60"),
        today - 365 * DAY
    );
    assert_eq!(
        first("SELECT count(*) FROM rollup WHERE level = 3600"),
        days
    );
    assert_eq!(
        first("SELECT min(day) FROM rollup WHERE level = 3600"),
        BASE
    );
    // The next day moves every window by one day.
    let f = crate::testutil::frame(
        GroupId(1),
        today + 12 * HOUR,
        &[(s, Some(0.0), SampleFlags::NONE)],
    );
    w.accept(&f).expect("accept");
    let next = w
        .run_daily(ts(today + DAY + HOUR), &JobPolicy::default())
        .expect("run");
    assert_eq!(
        (
            next.series_days,
            next.raw_days_deleted,
            next.l1_rows_deleted
        ),
        (1, 1, 1)
    );
}

/// Berlin local time in 2026: CEST (UTC+2) from 2026-03-29T01:00Z to 2026-10-25T01:00Z, else CET (UTC+1).
fn paris_local(t: i64) -> i64 {
    let cest_from = 20_541 * DAY + HOUR;
    let cest_to = 20_751 * DAY + HOUR;
    t + if (cest_from..cest_to).contains(&t) {
        2 * HOUR
    } else {
        HOUR
    }
}

const SIM_DAYS: i64 = 40;
/// The day index of 2026-10-25 in the October simulation.
const DST_INDEX: i64 = 24;

/// What a simulation produced, relative to its first day (so two simulations can be compared).
#[derive(Debug, PartialEq)]
struct SimOutcome {
    /// Per run: (day index, offset after UTC midnight, rolled-up day indices, series-days, raw days
    /// deleted, L1 rows deleted).
    runs: Vec<(i64, i64, Vec<i64>, u64, u64, u64)>,
    /// Per series and day index, the decoded L1 and L2 rollups.
    rollups: BTreeMap<(u32, i64), (Rollup, Rollup)>,
    /// Raw days left (indices).
    raw_days: Vec<i64>,
}

/// 40 days under a manual clock from `start` (a UTC midnight), stepping one minute at a time: a 60 s
/// group (temperature, power), a 1 Hz group sampled 12:00-12:10 UTC each day and 00:00-02:00 UTC on day
/// [`DST_INDEX`]; the scheduler asks [`is_due`] every minute and runs the job when due. Values depend on
/// the time since `start` only. Before the start, L1 and L2 rollups 400 days old exist.
fn simulate(label: &str, start: i64) -> (SimOutcome, TestDir) {
    let dir = TestDir::new(label);
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    let mut w = Writer::new(conn, policy);
    crate::testutil::no_flush(&w);
    let (slow, fast) = (GroupId(1), GroupId(2));
    w.register_group(slow, "1 min", MINUTE).expect("group");
    w.register_group(fast, "1 Hz", SECOND).expect("group");
    let temp = w
        .register_series(&desc("temp", 0.1), slow, ts(start))
        .expect("series");
    let power = w
        .register_series(&desc("power", 0.1), slow, ts(start))
        .expect("series");
    let busy = w
        .register_series(&desc("busy", 0.1), fast, ts(start))
        .expect("series");
    let params = RollupParams {
        hot_threshold: Some(80.0),
        edges: vec![40.0, 60.0, 80.0],
    };
    crate::catalogue::set_rollup_params(w.connection(), "temp", &params).expect("params");
    let old = rollup::compute(
        Level::L1,
        ts(start - 400 * DAY),
        &[],
        Resolution::new(0.1).expect("lsb"),
        &params,
    );
    let old2 = rollup::compute(
        Level::L2,
        ts(start - 400 * DAY),
        &[],
        Resolution::new(0.1).expect("lsb"),
        &params,
    );
    rollup::store(w.connection(), temp, ts(start - 400 * DAY), &old).expect("old L1");
    rollup::store(w.connection(), temp, ts(start - 400 * DAY), &old2).expect("old L2");

    let value = |t: i64, k: i64| (((t - start) / SECOND + 7 * k).rem_euclid(1000)) as f64 / 10.0;
    let frame = |group: GroupId, t: i64, samples: &[(SeriesId, f64)]| GroupFrame {
        group,
        tick: ts(t),
        samples: samples
            .iter()
            .map(|(id, v)| {
                (
                    *id,
                    Sample {
                        value: Some(*v),
                        flags: SampleFlags::NONE,
                    },
                )
            })
            .collect(),
    };
    let clock = ManualClock::new(ts(start));
    let job = JobPolicy::default();
    let mut runs = Vec::new();
    let end = start + SIM_DAYS * DAY + 10 * MINUTE;
    while clock.now_utc().micros() <= end {
        let now = clock.now_utc().micros();
        let index = (now - start).div_euclid(DAY);
        let minute_of_day = (now - start).rem_euclid(DAY) / MINUTE;
        let burst =
            (720..730).contains(&minute_of_day) || (index == DST_INDEX && minute_of_day < 120);
        if burst {
            for s in 0..60 {
                let t = now + s * SECOND;
                w.accept(&frame(fast, t, &[(busy, value(t, 2))]))
                    .expect("1 Hz frame");
            }
        }
        w.accept(&frame(
            slow,
            now,
            &[(temp, value(now, 0)), (power, value(now, 1))],
        ))
        .expect("frame");
        if is_due(w.connection(), clock.now_utc()).expect("due") {
            let r = w.run_daily(clock.now_utc(), &job).expect("daily job");
            runs.push((
                index,
                (now - start).rem_euclid(DAY),
                r.days_rolled_up
                    .iter()
                    .map(|d| (d.micros() - start) / DAY)
                    .collect(),
                r.series_days,
                r.raw_days_deleted,
                r.l1_rows_deleted,
            ));
        }
        clock.advance_micros(MINUTE);
    }
    let conn = w.connection();
    let mut rollups = BTreeMap::new();
    for s in [temp, power, busy] {
        let l1 = rollup::load(conn, s, Level::L1, ts(start), ts(end)).expect("L1");
        let l2 = rollup::load(conn, s, Level::L2, ts(start), ts(end)).expect("L2");
        assert_eq!(l1.days.len(), l2.days.len());
        for ((d1, r1), (d2, r2)) in l1.days.into_iter().zip(l2.days) {
            assert_eq!(d1, d2);
            rollups.insert((s.0, (d1.micros() - start) / DAY), (r1, r2));
        }
    }
    let mut st = conn
        .prepare(
            "SELECT DISTINCT block_start / 86400000000 * 86400000000 FROM raw_ticks ORDER BY 1",
        )
        .expect("prepare");
    let raw_days = st
        .query_map([], |r| r.get::<_, i64>(0))
        .expect("query")
        .map(|d| (d.expect("day") - start) / DAY)
        .collect();
    drop(st);
    if start == 20_727 * DAY {
        dst_checks(&w, busy, temp, start);
    }
    (
        SimOutcome {
            runs,
            rollups,
            raw_days,
        },
        dir,
    )
}

/// On 2026-10-25 the local hour 02:00-03:00 occurs twice in Berlin; UTC storage keeps both hours apart.
fn dst_checks(w: &Writer, busy: SeriesId, temp: SeriesId, start: i64) {
    let dst_day = start + DST_INDEX * DAY;
    assert_eq!(dst_day, 20_751 * DAY, "2026-10-25");
    // The raw data of that day was deleted by retention (30 days); the rollups keep it.
    let l2 = rollup::load(
        w.connection(),
        busy,
        Level::L2,
        ts(dst_day),
        ts(dst_day + DAY),
    )
    .expect("L2");
    let rows = &l2.days[0].1.rows;
    assert_eq!(
        rows.len(),
        24,
        "a UTC day has 24 hours, also on a DST change"
    );
    assert_eq!(
        (rows[0].count, rows[1].count, rows[2].count),
        (3600, 3600, 0)
    );
    let l1 = rollup::load(
        w.connection(),
        busy,
        Level::L1,
        ts(dst_day),
        ts(dst_day + DAY),
    )
    .expect("L1");
    assert_eq!(l1.days[0].1.rows.len(), 1440);
    assert!(l1.days[0].1.rows[..120].iter().all(|r| r.count == 60));
    // The local axis: in the stored timeline (strictly increasing UTC), the Berlin local hour 02 holds
    // two hours of samples and local time steps back once.
    let utc: Vec<i64> = (0..7200).map(|i| dst_day + i * SECOND).collect();
    let local: Vec<i64> = utc.iter().map(|t| paris_local(*t)).collect();
    let local_hour_2 = local
        .iter()
        .filter(|l| l.rem_euclid(DAY) / HOUR == 2)
        .count();
    assert_eq!(local_hour_2, 7200, "the repeated local hour");
    assert_eq!(
        local.windows(2).filter(|w| w[1] < w[0]).count(),
        1,
        "local time steps back once"
    );
    assert!(utc.windows(2).all(|w| w[0] < w[1]));
    // Raw data of the last 30 days is still readable; the temperature series is complete on its last day.
    let last = start + (SIM_DAYS - 1) * DAY;
    let points = read_series(
        w.connection(),
        Some(w.block()),
        temp,
        ts(last),
        ts(last + DAY),
    )
    .expect("read");
    assert_eq!(points.points.len(), 1440);
    assert!(points.points.windows(2).all(|p| p[0].ts < p[1].ts));
}

/// 40 simulated days that include the DST change of 2026-10-25 give exactly the same jobs, rollups and
/// retention as 40 days without a DST change (from 2026-08-06, same weekday): storage and jobs are UTC
/// only. The job runs once per UTC day, at 00:05 UTC, and rolls up each completed day exactly once.
#[test]
fn forty_days_across_the_dst_change_equal_forty_days_without_one() {
    let (october, _dir) = simulate("jobs-dst-october", 20_727 * DAY);
    let (august, _dir2) = simulate("jobs-dst-august", 20_671 * DAY);
    assert_eq!(october, august, "a DST change makes no difference");
    let o = &october;
    assert_eq!(o.runs.len() as i64, SIM_DAYS + 1, "one run per UTC day");
    for (i, run) in o.runs.iter().enumerate() {
        let i = i as i64;
        assert_eq!(
            (run.0, run.1),
            (i, 5 * MINUTE),
            "day {i} runs once, at 00:05 UTC"
        );
        let expected: Vec<i64> = if i == 0 { vec![] } else { vec![i - 1] };
        assert_eq!(run.2, expected, "day {i} rolls up the previous day");
        assert_eq!(run.3, if i == 0 { 0 } else { 3 });
        assert_eq!(run.4, u64::from(i > 30), "raw kept 30 days");
        assert_eq!(
            run.5,
            u64::from(i == 0),
            "the 400-day-old L1 row goes at the first run"
        );
    }
    assert_eq!(
        o.rollups.len() as i64,
        3 * SIM_DAYS,
        "every series-day once"
    );
    assert_eq!(
        o.raw_days,
        (SIM_DAYS - 30..SIM_DAYS).collect::<Vec<_>>(),
        "the open day is not sealed"
    );
}

const CHILD_DIR: &str = "PERFY_STORE_JOBS_DIR";
const CHILD_NOW: &str = "PERFY_STORE_JOBS_NOW";
const CHILD_TEST: &str = "jobs::tests::jobs_child";

fn crash_policy() -> JobPolicy {
    JobPolicy {
        rollup_batch: 2,
        vacuum_step_pages: 4,
        ..JobPolicy::default()
    }
}

/// The child of the crash tests: runs the daily job on the database in `PERFY_STORE_JOBS_DIR`.
#[test]
fn jobs_child() {
    let (Ok(dir), Ok(now)) = (std::env::var(CHILD_DIR), std::env::var(CHILD_NOW)) else {
        return; // Only a crash test runs this as its child.
    };
    let conn = open(&Path::new(&dir).join("perfy.db"), Access::ReadWrite).expect("open");
    let now = ts(now.parse().expect("now"));
    run_daily(&conn, now, &crash_policy()).expect("daily job");
}

/// A database with 40 days of sealed random data (the same for every call).
fn crash_fixture(dir: &Path) {
    sealed_fixture(dir, 40);
}

/// A database with `days` days of sealed random data with process rows and label series (the same for every
/// call).
fn sealed_fixture(dir: &Path, days: i64) {
    let policy = StagePolicy {
        interval_us: HOUR,
        ..StagePolicy::default()
    };
    // keeps FULL: the crash matrix's template, written with the production durability.
    let (mut w, mut series) = fixture(dir, policy);
    // Label series (M6b) in group 1, so the label rollups are part of the crash runs.
    for m in [
        "label.state",
        "label.workload",
        "label.tags",
        "label.role.cpu_all",
    ] {
        let id = w
            .register_series(&desc(m, 1.0), GroupId(1), ts(BASE))
            .expect("label series");
        series.entry(GroupId(1)).or_default().push(id);
    }
    let mut rng = Rng::new(0x4a4f_4253);
    fill(&mut rng, &mut w, &series, days, 0.05, true);
    w.seal_due(ts(BASE + days * DAY)).expect("seal");
}

/// Copies the database files of `from` into `to` (the writer of `from` is closed).
fn copy_db(from: &Path, to: &Path) {
    for name in ["perfy.db", "perfy.db-wal"] {
        if from.join(name).exists() {
            std::fs::copy(from.join(name), to.join(name)).expect("copy");
        }
    }
}

fn run_child(dir: &Path, now: i64, point: &str) -> Option<i32> {
    let exe = std::env::current_exe().expect("test binary");
    Command::new(exe)
        .args([CHILD_TEST, "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD_DIR, dir)
        .env(CHILD_NOW, now.to_string())
        .env(crate::failpoint::ENV, point)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("child")
        .code()
}

/// A crash at each job failpoint leaves a consistent database; the next run resumes exactly where the
/// last commit left off (no series-day rolled up twice) and ends in the same state as a run that never
/// crashed.
#[test]
fn a_crash_in_the_daily_job_resumes_exactly() {
    let now = BASE + 40 * DAY + 5 * MINUTE;
    let template = TestDir::new("jobs-crash-template");
    crash_fixture(template.path());
    let reference = TestDir::new("jobs-crash-reference");
    copy_db(template.path(), reference.path());
    let expected = {
        let conn = open(&reference.join("perfy.db"), Access::ReadWrite).expect("open");
        let report = run_daily(&conn, ts(now), &crash_policy()).expect("run");
        assert_eq!(report.raw_days_deleted, 10);
        assert!(report.compact.group_days > 40, "{report:?}");
        assert!(report.vacuumed_pages > 12, "{report:?}");
        (
            dump(&conn),
            count(&conn, "SELECT count(*) FROM rollup") as u64 / 2,
        )
    };
    let (expected, total) = expected;
    let mut rng = Rng::new(0x4352_4153);
    for point in crate::failpoint::JOBS {
        for _ in 0..2 {
            let hits = match point {
                crate::failpoint::ROLLUP_MID => 150,
                crate::failpoint::COMPACT_MID => 40,
                crate::failpoint::PROC_DAY_MID => 40,
                crate::failpoint::LABEL_ROLLUP_MID => 40,
                crate::failpoint::RETENTION_MID => 9,
                _ => 3,
            };
            let at = 1 + rng.below(hits);
            let dir = TestDir::new("jobs-crash");
            copy_db(template.path(), dir.path());
            assert_eq!(
                run_child(dir.path(), now, &format!("{point}@{at}")),
                Some(crate::failpoint::EXIT_CODE),
                "{point}@{at}"
            );
            let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
            let check: String = conn
                .query_row("PRAGMA integrity_check", [], |r| r.get(0))
                .expect("check");
            assert_eq!(check, "ok");
            let stored = count(&conn, "SELECT count(*) FROM rollup") as u64 / 2;
            let report = run_daily(&conn, ts(now), &crash_policy()).expect("resume");
            if point == crate::failpoint::ROLLUP_MID {
                assert!(
                    stored > 0 && stored < total,
                    "{point}@{at}: stopped mid-rollup"
                );
            }
            assert_eq!(
                report.series_days,
                total - stored,
                "{point}@{at}: resumed exactly"
            );
            assert_eq!(dump(&conn), expected, "{point}@{at}: same end state");
            assert_eq!(crate::compact::free_pages(&conn).expect("free"), 0);
        }
    }
}

/// DB-FREE: the nightly job with the default policy returns the pages freed since the previous night (stage
/// rows deleted by sealing, replaced blocks, retention) to the file system, every night and not once a week.
#[test]
fn the_nightly_job_returns_the_free_pages_of_each_day() {
    let dir = TestDir::new("jobs-nightly-vacuum");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let policy = JobPolicy::default();
    let churn = |conn: &Connection| {
        conn.execute_batch(
            "BEGIN; \
             WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 999) \
             INSERT INTO event (ts, kind, data) SELECT i, 99, zeroblob(2000) FROM n; \
             DELETE FROM event; COMMIT;",
        )
        .expect("churn");
        count(conn, "PRAGMA freelist_count")
    };
    run_daily(&conn, ts(BASE + DAY + 6 * MINUTE), &policy).expect("first night");
    for night in 2..4 {
        let free = churn(&conn);
        assert!(free > 400, "{free} free pages");
        let pages = count(&conn, "PRAGMA page_count");
        let report =
            run_daily(&conn, ts(BASE + night * DAY + 6 * MINUTE), &policy).expect("nightly job");
        assert_eq!(
            (
                report.vacuumed_pages,
                count(&conn, "PRAGMA freelist_count"),
                count(&conn, "PRAGMA page_count")
            ),
            (free as u64, 0, pages - free),
            "night {night}"
        );
    }
}

/// Frees about 1 000 pages: rows of 2 000-byte blobs inserted then deleted.
fn churn(conn: &Connection) -> i64 {
    conn.execute_batch(
        "BEGIN; \
         WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 999) \
         INSERT INTO event (ts, kind, data) SELECT i, 99, zeroblob(2000) FROM n; \
         DELETE FROM event; COMMIT;",
    )
    .expect("churn");
    count(conn, "PRAGMA freelist_count")
}

/// T4-F04: a vacuum that fails is reported, the daily job is still done for the day (it does not rerun at
/// every maintenance pass), and the vacuum mark is unchanged, so the next night retries it.
#[test]
fn a_failed_vacuum_is_reported_and_retried_the_next_night() {
    let dir = TestDir::new("jobs-vacuum-fails");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let policy = JobPolicy::default();
    run_daily(&conn, ts(BASE + DAY + 6 * MINUTE), &policy).expect("first night");
    let vacuumed = mark(&conn, compact::VACUUM_KEY).expect("mark");
    let free = churn(&conn);
    assert!(free > 400, "{free} free pages");
    let night = ts(BASE + 2 * DAY + 6 * MINUTE);
    compact::FAIL_VACUUM_STEP.with(|c| c.set(Some(1)));
    let report = run_daily(&conn, night, &policy);
    compact::FAIL_VACUUM_STEP.with(|c| c.set(None));
    let report = report.expect("a failed vacuum does not fail the daily job");
    assert!(
        report
            .vacuum_error
            .as_deref()
            .is_some_and(|e| e.contains("readonly")),
        "{report:?}"
    );
    assert_eq!(
        (
            is_due(&conn, ts(BASE + 2 * DAY + 7 * MINUTE)).expect("due"),
            mark(&conn, compact::VACUUM_KEY).expect("mark")
        ),
        (false, vacuumed),
        "the job is done for the day; the vacuum mark is unchanged"
    );
    let report = run_daily(&conn, ts(BASE + 3 * DAY + 6 * MINUTE), &policy).expect("next night");
    assert_eq!(
        (report.vacuum_error, count(&conn, "PRAGMA freelist_count")),
        (None, 0),
        "the next night vacuums"
    );
}

/// T4-F05: a free list larger than the budget is released over the maintenance passes after the daily job.
#[test]
fn the_writer_continues_a_vacuum_that_stopped_at_its_budget() {
    let dir = TestDir::new("jobs-vacuum-continue");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let policy = JobPolicy {
        vacuum_step_pages: 64,
        vacuum_budget_pages: 200,
        ..JobPolicy::default()
    };
    let free = churn(w.connection());
    assert!(free > 400, "{free} free pages");
    let now = ts(BASE + DAY + 6 * MINUTE);
    let report = w.run_daily(now, &policy).expect("daily");
    assert_eq!(
        (
            report.vacuumed_pages,
            report.vacuum_pending,
            w.vacuum_pending()
        ),
        (200, true, true)
    );
    let mut released = report.vacuumed_pages;
    for _ in 0..10 {
        released += w.continue_vacuum(now, &policy).expect("continue");
    }
    assert_eq!(
        (
            released,
            w.vacuum_pending(),
            count(w.connection(), "PRAGMA freelist_count"),
            mark(w.connection(), compact::VACUUM_KEY).expect("mark")
        ),
        (free as u64, false, 0, Some(ts(BASE + DAY)))
    );
}

/// Track S follow-up 6: a writer started after the daily job's vacuum stopped at its budget continues it at its
/// maintenance passes; the flag is read from the marks, not only from the daily job this writer ran.
#[test]
fn a_restarted_writer_continues_a_vacuum_that_stopped_at_its_budget() {
    let dir = TestDir::new("jobs-vacuum-restart");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let policy = JobPolicy {
        vacuum_step_pages: 64,
        vacuum_budget_pages: 200,
        ..JobPolicy::default()
    };
    let free = churn(w.connection());
    let now = ts(BASE + DAY + 6 * MINUTE);
    assert!(w.run_daily(now, &policy).expect("daily").vacuum_pending);
    drop(w);
    let mut w = Writer::resume(
        open(&dir.join("perfy.db"), Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    crate::testutil::no_flush(&w);
    let pending_at_start = w.vacuum_pending();
    let mut released = 0;
    for _ in 0..10 {
        released += w.continue_vacuum(now, &policy).expect("continue");
    }
    assert_eq!(
        (
            pending_at_start,
            released,
            w.vacuum_pending(),
            count(w.connection(), "PRAGMA freelist_count")
        ),
        (true, free as u64 - 200, false, 0)
    );
    drop(w);
    let w = Writer::resume(
        open(&dir.join("perfy.db"), Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    crate::testutil::no_flush(&w);
    assert!(
        !w.vacuum_pending(),
        "the vacuum mark is set: nothing to continue"
    );
}
/// T4-F04: the daily job on a full disk skips the vacuum, leaves its mark and reports it pending.
#[test]
fn the_daily_job_on_a_full_disk_leaves_the_vacuum_pending() {
    let dir = TestDir::new("jobs-vacuum-full");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let free = churn(&conn);
    let now = ts(BASE + DAY + 6 * MINUTE);
    let report = run_daily_keeping(&conn, now, &JobPolicy::default(), &Keep::default(), true)
        .expect("daily");
    assert_eq!(
        (
            report.vacuumed_pages,
            report.vacuum_pending,
            count(&conn, "PRAGMA freelist_count"),
            mark(&conn, compact::VACUUM_KEY).expect("mark"),
            is_due(&conn, now).expect("due")
        ),
        (0, true, free, None, false)
    );
}

/// P-F19 of the 0.2.4 audit: a daily job with a time budget stops between two transactions and goes on at the
/// next call. Five days of sealed random data with process rows and label series, under a policy that deletes in
/// every tier. With a budget of zero each call does one unit of work of the first step that is not done; the
/// `daily` mark is set by the last call only; and the calls together do what one call without a budget does:
/// the same series-days and raw days, the same rows.
#[test]
fn a_daily_job_with_a_budget_goes_on_from_call_to_call() {
    let now = BASE + 5 * DAY + 5 * MINUTE;
    let policy = JobPolicy {
        raw_days: Some(2),
        l1_days: Some(3),
        history_days: Some(4),
        ..crash_policy()
    };
    let template = TestDir::new("jobs-budget-template");
    sealed_fixture(template.path(), 5);
    let reference = TestDir::new("jobs-budget-reference");
    copy_db(template.path(), reference.path());
    let (expected, whole) = {
        let conn = open(&reference.join("perfy.db"), Access::ReadWrite).expect("open");
        let report = run_daily(&conn, ts(now), &policy).expect("run");
        assert!(!report.pending);
        assert!(
            report.raw_days_deleted > 0
                && report.l1_rows_deleted > 0
                && report.history.history_days_deleted > 0
                && report.compact.group_days > 0,
            "{report:?}"
        );
        (dump(&conn), report)
    };
    let dir = TestDir::new("jobs-budget");
    copy_db(template.path(), dir.path());
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let budgeted = JobPolicy {
        pass_budget: Some(std::time::Duration::ZERO),
        ..policy
    };
    let (mut calls, mut series_days, mut raw_days) = (0u32, 0u64, 0u64);
    loop {
        let report = run_daily(&conn, ts(now), &budgeted).expect("pass");
        calls += 1;
        series_days += report.series_days;
        raw_days += report.raw_days_deleted;
        let marked = mark(&conn, DAILY_KEY).expect("mark").is_some();
        assert_eq!(marked, !report.pending, "call {calls}: the daily mark");
        if !report.pending {
            break;
        }
        assert!(calls < 10_000, "the job does not end");
    }
    assert!(calls > 20, "{calls} calls");
    assert_eq!(
        (series_days, raw_days),
        (whole.series_days, whole.raw_days_deleted)
    );
    assert_eq!(dump(&conn), expected);
}

/// The deadline of a call is shared by the steps of the job: a call stops before its next unit of work once it
/// did one and the deadline passed, whichever step did it; without a budget it never stops.
#[test]
fn a_deadline_stops_a_call_only_after_one_unit_of_work() {
    let spent = Deadline::after(Some(std::time::Duration::ZERO));
    assert!(!spent.stop(), "the first unit of a call is always done");
    spent.worked();
    assert!(spent.stop());
    let none = Deadline::none();
    none.worked();
    assert!(!none.stop());
    let far = Deadline::after(Some(std::time::Duration::from_secs(3600)));
    far.worked();
    assert!(!far.stop());
}

/// S-F06 of the 0.2.4 audit (BC-700): a step of the daily job that fails does not hold the steps after it.
/// Compaction fails at the second chunk read of a group-day (the test seam of CR-R5-F03; an interrupt before the
/// first read is dropped by SQLite, no statement running yet); the process aggregates, the label
/// rollups and retention still run, the job returns the error and is not marked done, and the next run completes
/// it to what one run without the failure leaves.
#[test]
fn retention_runs_when_an_earlier_step_fails_and_the_next_run_completes_the_job() {
    let now = BASE + 5 * DAY + 5 * MINUTE;
    let policy = JobPolicy {
        raw_days: Some(2),
        l1_days: Some(3),
        history_days: Some(4),
        ..crash_policy()
    };
    let template = TestDir::new("jobs-step-fails-template");
    sealed_fixture(template.path(), 5);
    let reference = TestDir::new("jobs-step-fails-reference");
    copy_db(template.path(), reference.path());
    let expected = {
        let conn = open(&reference.join("perfy.db"), Access::ReadWrite).expect("open");
        let report = run_daily(&conn, ts(now), &policy).expect("run");
        assert!(
            report.raw_days_deleted > 0 && report.compact.group_days > 0,
            "{report:?}"
        );
        dump(&conn)
    };
    let dir = TestDir::new("jobs-step-fails");
    copy_db(template.path(), dir.path());
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    crate::compact::INTERRUPT_CHUNK_READ.with(|c| c.set(Some(1)));
    let failed = run_daily(&conn, ts(now), &policy);
    crate::compact::INTERRUPT_CHUNK_READ.with(|c| c.set(None));
    assert!(
        matches!(&failed, Err(JobError::Sqlite(rusqlite::Error::SqliteFailure(e, _))) if e.code == rusqlite::ErrorCode::OperationInterrupted),
        "{failed:?}"
    );
    assert_eq!(
        mark(&conn, DAILY_KEY).expect("mark"),
        None,
        "the job is not done"
    );
    let count = |sql: &str| -> i64 {
        conn.query_row(sql, [BASE + 3 * DAY], |r| r.get(0))
            .expect("count")
    };
    assert_eq!(
        count("SELECT count(*) FROM raw_ticks WHERE block_start < ?1"),
        0,
        "raw retention ran"
    );
    assert!(
        mark(&conn, crate::proc_jobs::PROC_DAY_KEY)
            .expect("mark")
            .is_some_and(|m| m.micros() >= BASE + 5 * DAY),
        "the process aggregates ran"
    );
    let report = run_daily(&conn, ts(now), &policy).expect("second run");
    assert!(report.compact.group_days > 0, "{report:?}");
    assert_eq!(dump(&conn), expected);
}

/// S-F06 (BC-700): retention that runs after a failed step deletes nothing that step still needs. The rollups
/// stop in the middle of a day (a budget of zero), then fail (an interrupted job scope ends their reads): the raw
/// days from the rollup mark on stay, and so do the L1 rollups of the day in progress, which a later rollup of
/// its other series would otherwise follow with rows that retention has passed for good. The next run completes
/// the job to what runs without the failure leave.
#[test]
fn retention_after_a_failed_rollup_keeps_what_the_rollup_still_needs() {
    let first = BASE + 3 * DAY + 5 * MINUTE;
    let now = BASE + 6 * DAY + 5 * MINUTE;
    let policy = JobPolicy {
        raw_days: Some(1),
        l1_days: Some(1),
        history_days: Some(2),
        ..crash_policy()
    };
    let template = TestDir::new("jobs-rollup-fails-template");
    sealed_fixture(template.path(), 6);
    {
        let conn = open(&template.join("perfy.db"), Access::ReadWrite).expect("open");
        run_daily(&conn, ts(first), &policy).expect("first run");
    }
    let reference = TestDir::new("jobs-rollup-fails-reference");
    copy_db(template.path(), reference.path());
    let expected = {
        let conn = open(&reference.join("perfy.db"), Access::ReadWrite).expect("open");
        run_daily(&conn, ts(now), &policy).expect("run");
        dump(&conn)
    };
    let dir = TestDir::new("jobs-rollup-fails");
    copy_db(template.path(), dir.path());
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let budgeted = JobPolicy {
        pass_budget: Some(std::time::Duration::ZERO),
        ..policy
    };
    let started = run_daily(&conn, ts(now), &budgeted).expect("one batch");
    assert!(started.pending && started.series_days > 0, "{started:?}");
    let rolled = mark(&conn, ROLLUP_KEY).expect("mark");
    assert_eq!(rolled, Some(ts(BASE + 3 * DAY)), "in the middle of the day");
    let count = |sql: &str| -> i64 {
        conn.query_row(sql, [BASE + 3 * DAY], |r| r.get(0))
            .expect("count")
    };
    // Days with raw ticks (compaction may merge a day's blocks meanwhile), and L1 rows, from the mark on.
    let raw_days = format!(
        "SELECT count(DISTINCT (block_start - ?1) / {DAY}) FROM raw_ticks WHERE block_start >= ?1"
    );
    let l1 = format!(
        "SELECT count(*) FROM rollup WHERE level = {} AND day >= ?1",
        Level::L1.seconds()
    );
    let (days_before, l1_before) = (count(&raw_days), count(&l1));
    assert_eq!(days_before, 3);
    assert!(l1_before > 0);
    let interrupt = crate::interrupt::Interrupt::new();
    interrupt.interrupt();
    let failed = crate::interrupt::scope(&interrupt, || run_daily(&conn, ts(now), &policy));
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(mark(&conn, ROLLUP_KEY).expect("mark"), rolled);
    assert_eq!(
        (count(&raw_days), count(&l1)),
        (days_before, l1_before),
        "nothing from the rollup mark on is deleted"
    );
    assert_eq!(
        count("SELECT count(*) FROM raw_ticks WHERE block_start < ?1"),
        0,
        "the raw day before the mark is deleted"
    );
    run_daily(&conn, ts(now), &policy).expect("next run");
    assert_eq!(dump(&conn), expected);
}

/// BC-2509: the corrupt rows that the steps of a daily job found are quarantined also when a later step fails. A
/// chunk of the first day is corrupted and compaction is interrupted (the CR-R5-F03 seam): the rollup has moved its
/// mark past the chunk, so a job that dropped its report with the error left the chunk unquarantined, reported by
/// every read until retention deleted its day.
#[test]
fn a_failed_daily_job_quarantines_the_corrupt_rows_its_steps_found() {
    let dir = TestDir::new("jobs-fail-quarantine");
    sealed_fixture(dir.path(), 3);
    let mut w = Writer::resume(
        open(&dir.join("perfy.db"), Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    crate::testutil::no_flush(&w);
    w.connection()
        .execute(
            "UPDATE raw_chunk SET data = CAST(substr(data, 1, length(data) - 1) || x'00' AS BLOB) \
             WHERE id = (SELECT min(id) FROM raw_chunk)",
            [],
        )
        .expect("corrupt");
    crate::compact::INTERRUPT_CHUNK_READ.with(|c| c.set(Some(1)));
    let failed = w.run_daily(ts(BASE + 3 * DAY + 5 * MINUTE), &crash_policy());
    crate::compact::INTERRUPT_CHUNK_READ.with(|c| c.set(None));
    let quarantined = count(
        w.connection(),
        "SELECT count(*) FROM quarantine WHERE origin = 'raw_chunk'",
    );
    assert_eq!((failed.is_err(), quarantined), (true, 1));
}

/// Item 643 (BC-3890): the minute retention deletes whole UTC days, also from L1 rows stored at a `day` that is not a
/// midnight (which no writer stores): with the oldest row at the first day minus 24 h plus 5 µs and another at the
/// second day plus 5 µs, a retention of one day deletes every L1 row before its cutoff and leaves its mark at the
/// cutoff. Before, the mark moved 24 h past the oldest row, to the first day plus 5 µs, and the first day's midnight
/// row was kept for good, as was the row off the second day's midnight.
#[test]
fn the_minute_retention_deletes_whole_days_from_rows_off_midnight() {
    let dir = TestDir::new("jobs-retention-off-midnight");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    let days = 5;
    for d in 0..days {
        let f = crate::testutil::frame(
            GroupId(1),
            BASE + d * DAY + 12 * HOUR,
            &[(s, Some(d as f64), SampleFlags::NONE)],
        );
        w.accept(&f).expect("accept");
    }
    let now = ts(BASE + days * DAY + HOUR);
    w.run_daily(now, &JobPolicy::default()).expect("rollups");
    let conn = w.connection();
    for day in [BASE - DAY + 5, BASE + DAY + 5] {
        conn.execute(
            "INSERT INTO rollup (level, series, day, data) \
             SELECT level, series, ?1, data FROM rollup WHERE level = 60 AND day = ?2",
            (day, BASE),
        )
        .expect("row off midnight");
    }
    let policy = JobPolicy {
        l1_days: Some(1),
        ..JobPolicy::default()
    };
    w.run_daily(now, &policy).expect("retention");
    let conn = w.connection();
    let cutoff = BASE + (days - 1) * DAY;
    assert_eq!(
        (
            count(
                conn,
                &format!("SELECT count(*) FROM rollup WHERE level = 60 AND day < {cutoff}")
            ),
            mark(conn, RETENTION_L1_KEY).expect("mark")
        ),
        (0, Some(ts(cutoff)))
    );
}
