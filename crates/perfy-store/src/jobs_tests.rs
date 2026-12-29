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
/// every tier. With a budget of zero each call does one unit of work of the first step that is not done (the check of
/// the keys, whose state the caller keeps as the writer does, before them); the `daily` mark is set by the last call
/// only; and the calls together do what one call without a budget does: the same series-days and raw days, the same rows.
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
    let mut keys = KeyCheck::default();
    loop {
        let mut report = JobReport::default();
        let keep = Keep::default();
        run_daily_into(
            &conn,
            ts(now),
            &budgeted,
            &keep,
            false,
            &mut keys,
            &mut report,
        )
        .expect("pass");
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

/// Item 635: the label group of [`damaged_daily_job`].
const DAMAGE_LABELS: GroupId = GroupId(10);

/// What the daily job of [`damaged_daily_job`] did: whether it rolled up `BASE`'s day, the days of its label
/// rollups and of its process aggregates, and the raw days it deleted.
type DamagedRun = (bool, Vec<Timestamp>, Vec<Timestamp>, u64);

/// A damage of [`damaged_daily_job`]: the table, the definition pair of `testutil::loosened` (none: the statement runs
/// as it is) and the statement.
type Damage<'a> = (&'a str, Option<(&'a str, &'a str)>, String);

/// Item 635 (BC-3804, BC-3747): nine hours of samples on `BASE`'s day (three 4 h blocks) of group 1, with process rows,
/// and of two label series, sealed; then, on the closed store, `damage` (each statement through
/// `testutil::loosened` on its table when a definition pair is given, else run as it is: SQLite checks neither the
/// types of a STRICT table nor UTF-8 on read); then, when `marked`, a first daily job the next day, so that the marks
/// exist; then the daily job 40 days later under the default policy (raw data kept 30 days).
fn damaged_daily_job(
    name: &str,
    marked: bool,
    damage: &[Damage<'_>],
) -> Result<DamagedRun, String> {
    damaged_daily_run(name, marked, damage).map(|(run, _)| run)
}

/// The stored `proc_day` rows (day, image id, instances, rows, CPU time and its largest row, largest private bytes
/// and working set, I/O bytes) in day and image order, and the process blocks the daily job reported corrupt (it
/// moves them to quarantine after its steps, so 40 days later the raw retention has already deleted them).
type ProcDays = (Vec<[i64; 9]>, usize);

/// [`damaged_daily_job`], with the process aggregates the daily job 40 days later left and the corrupt process
/// blocks it reported.
fn damaged_daily_run(
    name: &str,
    marked: bool,
    damage: &[Damage<'_>],
) -> Result<(DamagedRun, ProcDays), String> {
    let (_dir, mut w) = damaged_writer(name, marked, damage);
    let report = w
        .run_daily(ts(BASE + 40 * DAY + 10 * MINUTE), &JobPolicy::default())
        .map_err(|e| e.to_string())?;
    let run = (
        report.days_rolled_up.contains(&ts(BASE)),
        report.labels.days,
        report.procs.days_aggregated,
        report.raw_days_deleted,
    );
    let corrupt = report
        .corrupt
        .iter()
        .filter(|row| row.origin == crate::quarantine::Origin::ProcBlock)
        .count();
    let conn = w.connection();
    let days = conn
        .prepare(
            "SELECT day, image, instances, rows, cpu_time, cpu_time_max, private_max, working_set_max, \
             io_bytes FROM proc_day ORDER BY day, image",
        )
        .expect("prepare")
        .query_map([], |r| {
            let mut row = [0; 9];
            for (i, v) in row.iter_mut().enumerate() {
                *v = r.get(i)?;
            }
            Ok(row)
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("proc_day rows");
    Ok((run, (days, corrupt)))
}

/// The store of [`damaged_daily_job`] after its damage, and the writer started on it before the daily job 40 days
/// later.
fn damaged_writer(name: &str, marked: bool, damage: &[Damage<'_>]) -> (TestDir, Writer) {
    let dir = TestDir::new(name);
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    w.register_group(DAMAGE_LABELS, "labels", SECOND)
        .expect("group");
    let labels: Vec<SeriesId> = ["label.state", "label.role.cpu_all"]
        .into_iter()
        .map(|m| {
            w.register_series(&desc(m, 1.0), DAMAGE_LABELS, ts(BASE))
                .expect("series")
        })
        .collect();
    let g1 = GroupId(1);
    let mut t = BASE;
    while t < BASE + 9 * HOUR {
        let samples: Vec<_> = series[&g1]
            .iter()
            .map(|s| (*s, Some(1.0), SampleFlags::NONE))
            .collect();
        let section = crate::testutil::proc_section(g1, t, &crate::testutil::daily_rows(t));
        assert!(
            w.accept_with_processes(&crate::testutil::frame(g1, t, &samples), Some(&section))
                .expect("accept")
        );
        let labelled: Vec<_> = labels
            .iter()
            .map(|s| (*s, Some(2.0), SampleFlags::NONE))
            .collect();
        w.accept(&crate::testutil::frame(DAMAGE_LABELS, t, &labelled))
            .expect("labels");
        t += MINUTE;
    }
    w.seal_due(ts(BASE + DAY)).expect("seal");
    let path = dir.join("perfy.db");
    if marked {
        w.run_daily(ts(BASE + DAY + HOUR), &JobPolicy::default())
            .expect("first daily job");
    }
    drop(w);
    for (table, definition, sql) in damage {
        let changed = match definition {
            Some(pair) => crate::testutil::loosened(&path, table, *pair, sql),
            None => rusqlite::Connection::open(&path)
                .expect("raw")
                .execute(sql, [])
                .expect("damage"),
        };
        assert!(changed > 0, "{sql}");
    }
    let w = Writer::resume(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    (dir, w)
}

/// Item 635 (BC-3807, review 635-robustness-1): group 1's ticks row (the first daily job compacted its day into one row
/// at `BASE`), a chunk row and a process block, each with its block start as one flipped serial-type bit leaves it (a
/// real of about 8.8e-309, below every day's range), on a store whose raw retention has a mark. Every step selects
/// these rows by range and the retention starts from its mark, so no step met them: they were never reported corrupt
/// nor moved, their samples were missing from every read, and they stayed for good. The daily job now finds them by
/// type and moves them to quarantine: the ticks row at its first tick with the end of that tick's day, the others at 0
/// without an end (no read range meets that time).
#[test]
fn rows_whose_start_no_range_meets_are_found_and_quarantined_by_the_daily_job() {
    let flipped = "8.84e-309";
    let start = BASE;
    let loose = ("data BLOB NOT NULL", "data BLOB NOT NULL");
    let ticks = format!(
        "UPDATE raw_ticks SET block_start = {flipped} WHERE sample_group = 1 AND block_start = {start}"
    );
    let chunk = format!(
        "UPDATE raw_chunk SET block_start = {flipped} WHERE id = (SELECT min(id) FROM raw_chunk)"
    );
    let procs = format!(
        "UPDATE proc_block SET block_start = {flipped} WHERE id = (SELECT min(id) FROM proc_block)"
    );
    // A store older than its raw retention has the retention's mark: the retention then never reaches 1970.
    let mark = format!(
        "INSERT OR REPLACE INTO job_state (name, done_until) VALUES ('{RETENTION_RAW_KEY}', {BASE})"
    );
    let (_dir, mut w) = damaged_writer(
        "jobs-635-stray",
        true,
        &[
            ("raw_ticks", Some(loose), ticks),
            ("raw_chunk", Some(loose), chunk),
            ("proc_block", Some(loose), procs),
            ("job_state", None, mark),
        ],
    );
    w.run_daily(ts(BASE + 40 * DAY + 10 * MINUTE), &JobPolicy::default())
        .expect("daily job");
    let conn = w.connection();
    let moved: Vec<(String, i64, Option<i64>)> = conn
        .prepare("SELECT origin, ts, block_end FROM quarantine ORDER BY origin")
        .expect("prepare")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    let left = count(
        conn,
        "SELECT (SELECT count(*) FROM raw_ticks WHERE typeof(block_start) <> 'integer') \
         + (SELECT count(*) FROM raw_chunk WHERE typeof(block_start) <> 'integer') \
         + (SELECT count(*) FROM proc_block WHERE typeof(block_start) <> 'integer')",
    );
    assert_eq!(
        (moved, left),
        (
            vec![
                ("proc_block".to_owned(), 0, None),
                ("raw_chunk".to_owned(), 0, None),
                ("raw_ticks".to_owned(), start, Some(BASE + DAY)),
            ],
            0
        )
    );
}

/// What [`damaged_daily_job`] gives when the damage leaves every daily step going.
fn going() -> Result<DamagedRun, String> {
    Ok((true, vec![ts(BASE)], vec![ts(BASE)], 1))
}

/// Item 635 (BC-3804): the first ticks row of group 1 and of the label group stored with a real block start (one
/// flipped bit of its serial type). Read with `get::<i64>`, it failed the rollup (`reader::block_rows`), the
/// compaction and the label rollups of its day on every daily run, and the raw retention, which waits for their
/// marks, kept every raw day from then on; the row is now corrupt, left out and quarantined.
#[test]
fn a_ticks_row_start_stored_as_a_real_leaves_the_daily_job_and_the_raw_retention_going() {
    let sql = format!(
        "UPDATE raw_ticks SET block_start = block_start + 0.5 WHERE block_start = {BASE} \
         AND sample_group IN (1, {})",
        DAMAGE_LABELS.0
    );
    let strict = ("data BLOB NOT NULL", "data BLOB NOT NULL");
    assert_eq!(
        damaged_daily_job(
            "jobs-635-ticks-real",
            false,
            &[("raw_ticks", Some(strict), sql)]
        ),
        going()
    );
}

/// Item 635 (BC-3804): the chunk rows of the first block stored with a real block start. Read with `get::<i64>`,
/// they failed the compaction and the label rollups of their day on every daily run, and with them the raw
/// retention.
#[test]
fn chunk_row_starts_stored_as_reals_leave_the_daily_job_and_the_raw_retention_going() {
    let sql =
        format!("UPDATE raw_chunk SET block_start = block_start + 0.5 WHERE block_start = {BASE}");
    let strict = ("data BLOB NOT NULL", "data BLOB NOT NULL");
    assert_eq!(
        damaged_daily_job(
            "jobs-635-chunk-real",
            false,
            &[("raw_chunk", Some(strict), sql)]
        ),
        going()
    );
}

/// Item 635 (BC-3804, BC-3426): the first process block stored with a real block start, and the second with data
/// that is no blob. Read with `get`, either failed the day's process aggregates (`proc_query::for_each_sealed`) on
/// every daily run, and the raw retention with them; both are now corrupt, left out and quarantined.
#[test]
fn damaged_process_blocks_leave_the_daily_job_and_the_raw_retention_going() {
    let strict = ("data BLOB NOT NULL", "data BLOB NOT NULL");
    let real =
        format!("UPDATE proc_block SET block_start = block_start + 0.5 WHERE block_start = {BASE}");
    let text = format!(
        "UPDATE proc_block SET data = 'no blob' WHERE block_start = {}",
        BASE + 4 * HOUR
    );
    assert_eq!(
        damaged_daily_job(
            "jobs-635-proc",
            false,
            &[
                ("proc_block", Some(strict), real),
                ("proc_block", Some(strict), text)
            ],
        ),
        going()
    );
}

/// The daily run of [`damaged_daily_run`] on an undamaged store, with the process aggregates and quarantine it left.
fn undamaged(name: &str) -> Result<(DamagedRun, ProcDays), String> {
    let reference = damaged_daily_run(name, false, &[]);
    assert!(
        reference
            .as_ref()
            .is_ok_and(|(_, (days, _))| !days.is_empty()),
        "{reference:?}"
    );
    reference
}

/// Item 635 (BC-3747): every process image name not UTF-8 ('e' turned into 0xE5). Read as a Rust `String` by
/// `proc_query::instances`, it failed the day's process aggregates on every daily run, and the raw retention with
/// them; decoded lossily (review proc-1 of item 635), it matched no stored name, so the day's `proc_day` rows were
/// never written while the mark moved past the day and the raw retention deleted the process blocks. The aggregates
/// are now keyed by the image id: the stored rows are those of the undamaged store.
#[test]
fn an_image_name_that_is_not_utf8_leaves_the_daily_job_and_the_raw_retention_going() {
    let sql = "UPDATE proc_image SET name = CAST(x'e5' AS TEXT) || name".to_owned();
    let damaged = damaged_daily_run("jobs-635-image", false, &[("proc_image", None, sql)]);
    assert_eq!(damaged, undamaged("jobs-635-image-reference"));
}

/// Item 635 (BC-3804), review proc-1: the creation time of `cargo.exe`'s instance stored as a real and its parent pid
/// as a text. `proc_query::instances` left such an instance out, and the daily job its rows with it: the day's
/// `proc_day` row of the image was never written, the mark moved past the day and the raw retention deleted the
/// process blocks. The aggregate reads only an instance's image: the stored rows are those of the undamaged store.
/// (The damaged instance is one the run deletes, never updates: SQLite checks every column of a STRICT row it
/// rewrites, so an update of a damaged instance fails, an open residual of storage.md section 10.)
#[test]
fn damaged_instance_columns_leave_the_process_aggregates_whole() {
    let loose = ("first_ts INTEGER NOT NULL", "first_ts INTEGER NOT NULL");
    let real =
        "UPDATE proc_instance SET create_time = create_time + 0.5 WHERE pid = 500".to_owned();
    let text = "UPDATE proc_instance SET parent_pid = 'damaged' WHERE pid = 500".to_owned();
    let damaged = damaged_daily_run(
        "jobs-635-instance",
        false,
        &[
            ("proc_instance", Some(loose), real),
            ("proc_instance", Some(loose), text),
        ],
    );
    assert_eq!(damaged, undamaged("jobs-635-instance-reference"));
}

/// Item 635 (BC-3804, BC-3426), review proc-1: the second process block's group stored as a real. Skipped
/// unreported by `proc_query::for_each_sealed`, the block was neither aggregated nor moved to quarantine, and the
/// raw retention deleted it with its day; it is now a corrupt row the daily job reports (and moves to quarantine
/// while its day is kept: here the same run's raw retention deletes the day first), and the day's `proc_day` rows are
/// those of the store without the block.
#[test]
fn a_process_block_whose_group_is_not_an_integer_is_reported_corrupt() {
    // Without its foreign key while the group is written: SQLite would refuse a group that names no sample group.
    let strict = (
        "sample_group INTEGER NOT NULL REFERENCES sample_group (id)",
        "sample_group INTEGER NOT NULL",
    );
    let second = BASE + 4 * HOUR;
    let real = format!("UPDATE proc_block SET sample_group = 1.5 WHERE block_start = {second}");
    let damaged = damaged_daily_run(
        "jobs-635-proc-group",
        false,
        &[("proc_block", Some(strict), real)],
    );
    let deleted = format!("DELETE FROM proc_block WHERE block_start = {second}");
    let without = damaged_daily_run(
        "jobs-635-proc-group-reference",
        false,
        &[("proc_block", None, deleted)],
    )
    .map(|(run, (days, _))| (run, (days, 1)));
    assert_eq!(damaged, without);
}

/// The marks of the daily job, with the raw retention's.
const MARKS: [&str; 6] = [
    ROLLUP_KEY,
    crate::compact::COMPACT_KEY,
    crate::proc_jobs::PROC_DAY_KEY,
    crate::label_rollup::LABEL_ROLLUP_KEY,
    RETENTION_RAW_KEY,
    DAILY_KEY,
];

/// The store of [`damaged_writer`] after its first daily job, bit `bit` of the serial type of each mark of `names` changed,
/// then a job 40 days later: whether it ended without an error, and the marks that it moved.
fn job_after_damaged_marks(names: &[&str], bit: u32) -> (bool, Vec<&'static str>) {
    use crate::testutil::{KeyPart, flip_mark_bit};
    let (dir, w) = damaged_writer("jobs-635-marks", true, &[]);
    drop(w);
    let path = dir.join("perfy.db");
    for name in names {
        assert!(flip_mark_bit(&path, name, KeyPart::Type, bit), "{name}");
    }
    let mut w = Writer::resume(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    let done = w
        .run_daily(ts(BASE + 40 * DAY + 10 * MINUTE), &JobPolicy::default())
        .is_ok();
    let moved = |name: &&str| {
        let mark = mark(w.connection(), name).ok().flatten();
        // The raw retention has no mark before it deletes the only day of the store.
        let from = if *name == RETENTION_RAW_KEY { 1 } else { 2 };
        mark.is_some_and(|m| m >= ts(BASE + from * DAY))
    };
    (done, MARKS.into_iter().filter(moved).collect())
}

/// Item 635 (BC-3804): one flipped bit of the serial type makes each mark of the daily job a real. Read with `get::<i64>`,
/// it failed its step, or the whole job, at every run; it is now no mark, so that its step starts again from the data and
/// sets it anew.
#[test]
fn marks_that_became_reals_are_set_anew() {
    let written: Vec<&str> = MARKS
        .into_iter()
        .filter(|name| *name != RETENTION_RAW_KEY)
        .collect();
    assert_eq!(job_after_damaged_marks(&written, 0), (true, MARKS.to_vec()));
}

/// Finding operation-1 (BC-3966): another flipped bit makes the record of the `rollup` or of the `compact` mark unreadable:
/// the step that owns it fails, as before item 635, and with the rollups the raw retention, which waits for them; every
/// other step does its work.
#[test]
fn a_mark_that_does_not_read_stops_its_own_step_only() {
    let compact = crate::compact::COMPACT_KEY;
    let others = |left_out: &[&str]| -> Vec<&'static str> {
        MARKS
            .into_iter()
            .filter(|name| !left_out.contains(name) && *name != DAILY_KEY)
            .collect()
    };
    assert_eq!(
        [
            job_after_damaged_marks(&[ROLLUP_KEY], 2),
            job_after_damaged_marks(&[compact], 2)
        ],
        [
            (false, others(&[ROLLUP_KEY, RETENTION_RAW_KEY])),
            (false, others(&[compact]))
        ]
    );
}

/// Finding repair-final-1 (BC-3967): a store of three days, rolled up and compacted, with one flipped bit in the key of a
/// row of its first day (the series of a record becomes one without a row at that time), and the job past every retention
/// (30 days each) in calls of one unit of work: whether it ended without an error within 400 calls (`None`: still
/// pending), and the days of level 60, of level 3600 and of raw ticks still stored.
fn job_past_a_damaged_key(select: &str) -> (Option<bool>, [i64; 3]) {
    use crate::key_damage_tests::{resumed, store};
    use crate::testutil::{KeyPart, flip_key_bit};
    let store = store("jobs-635-expired-key", false);
    let path = store.db();
    let mut w = resumed(&path).expect("writer");
    w.run_daily(ts(BASE + 3 * DAY + HOUR), &JobPolicy::default())
        .expect("first job");
    drop(w);
    let (table, condition) = select.split_once(' ').expect("table and condition");
    let id = store.id(&format!("SELECT id FROM {table} WHERE {condition}"));
    let column = if table == "rollup" { 2 } else { 1 };
    assert!(flip_key_bit(&path, table, id, column, KeyPart::Value, 4));
    let mut w = resumed(&path).expect("writer");
    let policy = JobPolicy {
        raw_days: Some(30),
        l1_days: Some(30),
        history_days: Some(30),
        pass_budget: Some(std::time::Duration::ZERO),
        ..JobPolicy::default()
    };
    let ended =
        (0..400).find_map(
            |_| match w.run_daily(ts(BASE + 40 * DAY + 10 * MINUTE), &policy) {
                Ok(report) => (!report.pending).then_some(true),
                Err(_) => Some(false),
            },
        );
    let days = |sql: &str| one_id(w.connection(), &format!("SELECT count(DISTINCT {sql}"));
    let stored = [
        days("day) FROM rollup NOT INDEXED WHERE level = 60"),
        days("day) FROM rollup NOT INDEXED WHERE level = 3600"),
        days("block_start / 86400000000) FROM raw_ticks NOT INDEXED"),
    ];
    (ended, stored)
}

/// The history passes list their days from the stored rows, so a row left in place put its day first in every call: with
/// a budget, the job never ended. A damaged key of a minute or of an hour rollup ends its pass with the error, as before
/// item 635, with that day, the later ones and the tiers after it kept. The raw retention goes by its mark: the damaged row
/// stays alone, the later days go and the job ends.
#[test]
fn a_damaged_key_of_an_expired_row_lets_the_job_end_in_every_tier() {
    let day = format!("series = 2 AND day = {BASE}");
    assert_eq!(
        [
            job_past_a_damaged_key(&format!("rollup level = 3600 AND {day}")),
            job_past_a_damaged_key(&format!("rollup level = 60 AND {day}")),
            job_past_a_damaged_key(&format!("raw_chunk series = 2 AND block_start = {BASE}")),
        ],
        [
            (Some(false), [0, 3, 0]),
            (Some(false), [3, 3, 0]),
            (Some(true), [0, 0, 0]),
        ]
    );
}

/// Finding repair-final-2 (BC-3966): a quarantine row that does not read leaves the process aggregates of a new day as they
/// were before item 635: the step does not read that table for a day without stored aggregates.
#[test]
fn a_quarantine_that_does_not_read_leaves_the_process_aggregates_going() {
    let (dir, w) = damaged_writer("jobs-635-quarantine-unread", false, &[]);
    w.connection()
        .execute(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES (?1, 'proc_block', 1, 'moved', x'00')",
            [BASE - DAY],
        )
        .expect("moved row");
    drop(w);
    let path = dir.join("perfy.db");
    crate::testutil::break_record_header(&path, "quarantine", 1);
    let conn = open(&path, Access::ReadWrite).expect("open");
    let (mut report, mut corrupt) = (crate::proc_jobs::ProcJobReport::default(), Vec::new());
    let done = crate::proc_jobs::aggregate_days(&conn, ts(BASE + DAY), &mut report, &mut corrupt)
        .map_err(|e| e.to_string());
    let read = conn.query_row("SELECT count(ts) FROM quarantine", [], |_| Ok(()));
    assert_eq!(
        (read.is_err(), done, report.days_aggregated),
        (true, Ok(()), vec![ts(BASE)])
    );
}

/// One integer of a test query.
fn one_id(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).expect(sql)
}

/// Item 635 (reviews stray-1 and delete-1, BC-3931): the store of [`damaged_writer`] after its first daily job, with
/// one copy of one key damaged on the closed store (`testutil::flip_serial_type` on the b-tree, row and column that
/// `pick` gives), as one flipped bit on disk leaves it; then the writer started on it.
fn one_copy_writer(
    name: &str,
    pick: impl FnOnce(&Connection) -> (&'static str, i64, usize),
) -> (TestDir, Writer) {
    let (dir, w) = damaged_writer(name, true, &[]);
    let (btree, rowid, column) = pick(w.connection());
    drop(w);
    let path = dir.join("perfy.db");
    crate::testutil::flip_serial_type(&path, btree, rowid, column);
    let w = Writer::resume(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    (dir, w)
}

/// Whether the raw retention of the daily job of [`one_copy_writer`] 40 days later passed `BASE`'s day (its mark), and
/// the rows a damaged key kept in place, by table and id.
type OneCopyRun = (bool, Vec<(&'static str, i64)>);

/// [`OneCopyRun`] of the store of [`one_copy_writer`], its damaged key not repaired before the steps.
fn retention_of_one_copy(
    name: &str,
    pick: impl FnOnce(&Connection) -> (&'static str, i64, usize),
) -> Result<OneCopyRun, String> {
    let (_dir, mut w) = one_copy_writer(name, pick);
    let now = ts(BASE + 40 * DAY + 10 * MINUTE);
    w.without_key_check(now);
    let report = w
        .run_daily(now, &JobPolicy::default())
        .map_err(|e| e.to_string())?;
    // A row may stay for two reasons: its key keeps it from being deleted, and its index entry made it look corrupt.
    let left: BTreeSet<_> = report.left.rows().collect();
    let left = left.into_iter().collect();
    let passed = mark(w.connection(), RETENTION_RAW_KEY)
        .expect("mark")
        .is_some_and(|m| m >= ts(BASE + DAY));
    Ok((passed, left))
}

/// Item 635 (BC-3931): the block start of group 1's ticks row is a real in its index entry only (the table's record holds
/// the integer; `PRAGMA quick_check` does not see it). The raw retention's delete of the day built the index key from
/// the record, did not find it, and failed with SQLITE_CORRUPT_INDEX: the retention stopped at that day at every daily
/// pass. The day's other rows are now deleted, and the row stays and is reported.
#[test]
fn a_ticks_row_whose_index_entry_alone_is_damaged_leaves_the_raw_retention_going() {
    let ticks = std::cell::Cell::new(0);
    let pick = |c: &Connection| {
        ticks.set(one_id(
            c,
            &format!("SELECT id FROM raw_ticks WHERE sample_group = 1 AND block_start = {BASE}"),
        ));
        ("sqlite_autoindex_raw_ticks_1", ticks.get(), 1)
    };
    assert_eq!(
        retention_of_one_copy("jobs-635-ticks-index", pick),
        Ok((true, vec![("raw_ticks", ticks.get())]))
    );
}

/// Item 635 (BC-3931): the block start of a chunk row is a real in the table's record only. The raw retention's delete
/// found the row through the index and failed with SQLITE_CORRUPT_INDEX when it removed the index entry built from the
/// record. The day's other rows are now deleted, and the row stays and is reported.
#[test]
fn a_chunk_row_whose_record_alone_is_damaged_leaves_the_raw_retention_going() {
    let chunk = std::cell::Cell::new(0);
    let pick = |c: &Connection| {
        chunk.set(one_id(c, "SELECT min(id) FROM raw_chunk"));
        ("raw_chunk", chunk.get(), 2)
    };
    assert_eq!(
        retention_of_one_copy("jobs-635-chunk-record", pick),
        Ok((true, vec![("raw_chunk", chunk.get())]))
    );
}

/// Item 635 (BC-3931): the group of a process block is 0 in the table's record (serial type 9 to 8: still an integer).
/// The delete of the day's process blocks failed with SQLITE_CORRUPT_INDEX at every daily pass; the others are now
/// deleted, and the block stays and is reported.
#[test]
fn a_process_block_whose_record_alone_is_damaged_leaves_the_raw_retention_going() {
    let block = std::cell::Cell::new(0);
    let pick = |c: &Connection| {
        block.set(one_id(
            c,
            "SELECT min(id) FROM proc_block WHERE sample_group = 1",
        ));
        ("proc_block", block.get(), 1)
    };
    assert_eq!(
        retention_of_one_copy("jobs-635-proc-record", pick),
        Ok((true, vec![("proc_block", block.get())]))
    );
}

/// Item 635 (BC-3931): the image of a process instance is 0 in its `proc_instance_image` entry only. `DELETE FROM
/// proc_instance WHERE id = ?1` failed with SQLITE_CORRUPT_INDEX, and with it the raw retention's day at every daily
/// pass; the instance now stays, whole (its entries in the other indexes too), and the day goes.
#[test]
fn an_instance_whose_image_index_entry_alone_is_damaged_leaves_the_raw_retention_going() {
    let instance = std::cell::Cell::new(0);
    let pick = |c: &Connection| {
        instance.set(one_id(
            c,
            "SELECT min(id) FROM proc_instance WHERE image = 1",
        ));
        ("proc_instance_image", instance.get(), 0)
    };
    assert_eq!(
        retention_of_one_copy("jobs-635-instance-index", pick),
        Ok((true, vec![("proc_instance", instance.get())]))
    );
}

/// Item 635 (reviews stray-1 and 635-correctness-1, BC-3931): group 1's ticks row has a real block start in its index entry
/// only, so the search by type (which reads the index) reports it, and a chunk row has a real start in both copies. The
/// move of the ticks row failed with SQLITE_CORRUPT_INDEX, and the moves stopped at it: no corrupt row of the daily job
/// was moved, at every daily pass. The chunk row is now moved, and the ticks row, whose record is intact, stays.
#[test]
fn a_row_whose_index_entry_alone_is_damaged_stays_and_the_other_corrupt_rows_are_moved() {
    let loose = ("data BLOB NOT NULL", "data BLOB NOT NULL");
    let chunk =
        "UPDATE raw_chunk SET block_start = 8.84e-309 WHERE id = (SELECT min(id) FROM raw_chunk)"
            .to_owned();
    // A store older than its raw retention has the retention's mark: the retention then never reaches 1970, where
    // the chunk row's start lies.
    let mark = format!(
        "INSERT OR REPLACE INTO job_state (name, done_until) VALUES ('{RETENTION_RAW_KEY}', {BASE})"
    );
    let (dir, w) = damaged_writer(
        "jobs-635-move-index",
        true,
        &[("raw_chunk", Some(loose), chunk), ("job_state", None, mark)],
    );
    let conn = w.connection();
    let ticks = one_id(
        conn,
        &format!("SELECT id FROM raw_ticks WHERE sample_group = 1 AND block_start = {BASE}"),
    );
    let chunk = one_id(
        conn,
        "SELECT id FROM raw_chunk WHERE typeof(block_start) <> 'integer'",
    );
    drop(w);
    let path = dir.join("perfy.db");
    crate::testutil::flip_serial_type(&path, "sqlite_autoindex_raw_ticks_1", ticks, 1);
    let mut w = Writer::resume(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    w.without_key_check(ts(BASE + 2 * DAY));
    let left = w
        .run_daily(ts(BASE + 2 * DAY + 10 * MINUTE), &JobPolicy::default())
        .map(|report| report.left.rows().collect::<Vec<_>>())
        .map_err(|e| e.to_string());
    let moved: Vec<(String, i64)> = w
        .connection()
        .prepare("SELECT origin, origin_id FROM quarantine ORDER BY origin")
        .expect("prepare")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    let stored = one_id(
        w.connection(),
        &format!("SELECT count(*) FROM raw_ticks NOT INDEXED WHERE id = {ticks}"),
    );
    assert_eq!(
        (left, moved, stored),
        (
            Ok(vec![("raw_ticks", ticks)]),
            vec![("raw_chunk".to_owned(), chunk)],
            1
        )
    );
}

/// Item 635 (BC-3931): the record copy of a ticks row's block start is the damaged one (a real; the index holds the
/// integer). The move of the row, reported not an integer, fails with SQLITE_CORRUPT_INDEX: the row stays, found by its
/// key as before (a rebuild of the index lost it to every read).
#[test]
fn a_row_whose_record_alone_is_damaged_stays_and_reads() {
    let (dir, w) = damaged_writer("jobs-635-move-record", true, &[]);
    let ticks = one_id(
        w.connection(),
        &format!("SELECT id FROM raw_ticks WHERE sample_group = 1 AND block_start = {BASE}"),
    );
    drop(w);
    let path = dir.join("perfy.db");
    crate::testutil::flip_serial_type(&path, "raw_ticks", ticks, 2);
    let mut w = Writer::resume(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    let row = crate::typed::not_integer(crate::quarantine::Origin::RawTicks, ticks, None, ts(BASE));
    let moved = w.quarantine(&[row]).map_err(|e| e.to_string());
    let found = one_id(
        w.connection(),
        &format!("SELECT id FROM raw_ticks WHERE sample_group = 1 AND block_start = {BASE}"),
    );
    assert_eq!((moved, found), (Ok(0), ticks));
}

/// Item 635 (BC-3931): the rows that a damaged key keeps in place give one line per UTC day, also when a second daily job
/// of the day meets them again; the next day's job gives the line again (the search by type reports the row each day).
#[test]
fn the_rows_left_are_reported_once_per_utc_day() {
    let pick = |c: &Connection| {
        let id = one_id(
            c,
            &format!("SELECT id FROM raw_ticks WHERE sample_group = 1 AND block_start = {BASE}"),
        );
        ("sqlite_autoindex_raw_ticks_1", id, 1)
    };
    let (_dir, mut w) = one_copy_writer("jobs-635-left-daily", pick);
    let mut lines = Vec::new();
    for at in [2 * DAY, 2 * DAY + HOUR, 3 * DAY] {
        w.without_key_check(ts(BASE + at));
        w.run_daily(ts(BASE + at + 10 * MINUTE), &JobPolicy::default())
            .expect("job");
        lines.push(w.rows_left().map(|(day, line)| {
            let named = line.contains("1 stored row(s)") && line.contains("raw_ticks ");
            ((day - BASE) / DAY, named)
        }));
    }
    assert_eq!(lines, [Some((2, true)), Some((2, true)), Some((3, true))]);
}

/// The writer started on the store at `path` (closed after its damage).
fn resumed_writer(path: &Path) -> Writer {
    let w = Writer::resume(
        open(path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    w
}

/// The store of [`damaged_writer`] after its first daily job, with two chunk rows whose block start is a real in both
/// copies (found by the search by type; the raw retention's mark keeps it from 1970, where their starts lie), the
/// second one's record made unreadable (its move fails with SQLITE_CORRUPT); then a writer started on it. Returns the
/// ids of the movable and of the unmovable row.
fn unmovable_writer(name: &str) -> (TestDir, Writer, i64, i64) {
    let loose = ("data BLOB NOT NULL", "data BLOB NOT NULL");
    let reals = "UPDATE raw_chunk SET block_start = CASE id WHEN (SELECT min(id) FROM raw_chunk) THEN 8.84e-309 \
                 ELSE 8.85e-309 END WHERE id IN ((SELECT min(id) FROM raw_chunk), (SELECT max(id) FROM raw_chunk))"
        .to_owned();
    let mark = format!(
        "INSERT OR REPLACE INTO job_state (name, done_until) VALUES ('{RETENTION_RAW_KEY}', {BASE})"
    );
    let (dir, w) = damaged_writer(
        name,
        true,
        &[("raw_chunk", Some(loose), reals), ("job_state", None, mark)],
    );
    let movable = one_id(w.connection(), "SELECT min(id) FROM raw_chunk");
    let unmovable = one_id(w.connection(), "SELECT max(id) FROM raw_chunk");
    drop(w);
    let path = dir.join("perfy.db");
    crate::testutil::break_record_header(&path, "raw_chunk", unmovable);
    let w = Writer::resume(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    (dir, w, movable, unmovable)
}

/// Review 635-tests-2 (BC-3930): a daily job whose corrupt rows include one that cannot be moved moves the others,
/// reports the row left with its reason and the error, and still succeeds (its vacuum and grace updates run); a failed
/// move failed the job.
#[test]
fn a_daily_job_with_a_row_that_cannot_be_moved_reports_it_and_succeeds() {
    let (_dir, mut w, movable, unmovable) = unmovable_writer("jobs-635-daily-unmoved");
    let report = w.run_daily(ts(BASE + 2 * DAY + 10 * MINUTE), &JobPolicy::default());
    let reported = report.map(|r| {
        (
            r.left.rows().collect::<Vec<_>>(),
            r.left.to_string().contains("a move to quarantine failed ("),
            r.corrupt.iter().any(|c| c.id == movable),
        )
    });
    let moved = one_id(
        w.connection(),
        "SELECT CASE count(*) WHEN 1 THEN max(origin_id) ELSE -count(*) END FROM quarantine",
    );
    assert_eq!(
        (reported.map_err(|e| e.to_string()), moved),
        (Ok((vec![("raw_chunk", unmovable)], true, true)), movable)
    );
}

/// The chunk rows of group 1's series.
const GROUP_1_CHUNKS: &str =
    "SELECT count(*) FROM raw_chunk c JOIN series s ON s.id = c.series WHERE s.sample_group = 1";

/// Review 635-correctness-2 (BC-3931): the block start of a chunk row of an uncompacted day is a real in the table's record
/// only, and the daily check could not repair it. The compaction's delete of the group-day failed with
/// SQLITE_CORRUPT_INDEX, and with it the daily job on every run. Nothing is compacted now, the note says so, and the job
/// is done.
#[test]
fn a_chunk_row_whose_damaged_key_stays_keeps_the_days_in_their_blocks_and_ends_no_job() {
    let (dir, w) = damaged_writer("jobs-635-compact-record", false, &[]);
    let chunk = one_id(
        w.connection(),
        "SELECT min(c.id) FROM raw_chunk c JOIN series s ON s.id = c.series WHERE s.sample_group = 1",
    );
    let chunks = one_id(w.connection(), GROUP_1_CHUNKS);
    drop(w);
    let path = dir.join("perfy.db");
    crate::testutil::flip_serial_type(&path, "raw_chunk", chunk, 2);
    let mut w = Writer::resume(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    let now = ts(BASE + DAY + HOUR);
    w.without_key_check(now);
    let noted = w
        .run_daily(now, &JobPolicy::default())
        .map(|r| r.left.to_string().contains(crate::compact::NOT_COMPACTED))
        .map_err(|e| e.to_string());
    let conn = w.connection();
    let compacted = mark(conn, crate::compact::COMPACT_KEY).expect("mark");
    assert_eq!(
        (noted, compacted, one_id(conn, GROUP_1_CHUNKS)),
        (Ok(true), None, chunks)
    );
}

/// Item 635 (BC-3931): the blob rewrite of older formats goes past an undecodable chunk whose block start is a real in
/// its record only: the move failed with SQLITE_CORRUPT_INDEX and ended the rewrite at every start of the service. The
/// chunk stays and is reported.
#[test]
fn the_blob_rewrite_goes_past_a_row_whose_record_alone_is_damaged() {
    let (dir, w) = damaged_writer("jobs-635-rewrite-left", true, &[]);
    let chunk = one_id(w.connection(), "SELECT min(id) FROM raw_chunk");
    drop(w);
    let path = dir.join("perfy.db");
    let raw = rusqlite::Connection::open(&path).expect("raw");
    raw.execute(
        "UPDATE raw_chunk SET data = x'ff00ff00' WHERE id = ?1",
        [chunk],
    )
    .expect("damage the blob");
    raw.execute(
        "DELETE FROM job_state WHERE name = ?1",
        [crate::migrate::REWRITE_KEY],
    )
    .expect("rewrite due");
    drop(raw);
    crate::testutil::flip_serial_type(&path, "raw_chunk", chunk, 2);
    let mut w = Writer::resume(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    let report = w
        .continue_rewrite(crate::migrate::Budget::UNLIMITED)
        .map(|r| r.left.rows().collect::<Vec<_>>())
        .map_err(|e| e.to_string());
    assert_eq!(
        (report, w.rewrite_pending()),
        (Ok(vec![("raw_chunk", chunk)]), false)
    );
}

/// Item 635 (review stray-1, BC-3930): the first of two corrupt rows cannot be moved (its record does not read, so
/// the move fails with SQLITE_CORRUPT, which no rebuild repairs). The moves stopped at the first failure, so the
/// second row stayed in place too; it is now moved, and the first failure is returned once every row was tried.
#[test]
fn a_row_that_cannot_be_moved_leaves_the_other_corrupt_rows_moved() {
    let (dir, w) = damaged_writer("jobs-635-move-continue", true, &[]);
    let first = one_id(w.connection(), "SELECT min(id) FROM raw_chunk");
    let second = one_id(w.connection(), "SELECT max(id) FROM raw_chunk");
    drop(w);
    let path = dir.join("perfy.db");
    crate::testutil::break_record_header(&path, "raw_chunk", first);
    let mut w = Writer::resume(
        open(&path, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    let row = |id| CorruptRow {
        origin: crate::quarantine::Origin::RawChunk,
        id,
        ts: ts(BASE),
        reason: "test".to_owned(),
    };
    let result = w.quarantine(&[row(first), row(second)]);
    let moved: Vec<i64> = w
        .connection()
        .prepare("SELECT origin_id FROM quarantine ORDER BY id")
        .expect("prepare")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!((result.is_err(), moved), (true, vec![second]));
}

/// The store of [`damaged_writer`] with its day sealed and not compacted yet, closed: its folder and the ids of group 1's
/// series, each with 540 samples (240 in each of the blocks at 0 h and 4 h, 60 in the one at 8 h).
fn sealed_day(name: &str) -> (TestDir, Vec<u32>) {
    let (dir, w) = damaged_writer(name, false, &[]);
    let series = w
        .connection()
        .prepare("SELECT id FROM series WHERE sample_group = 1 ORDER BY id")
        .expect("prepare")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("series");
    (dir, series)
}

/// The id of the chunk of `series` (or of group 1's ticks row, for `None`) of the block at `start`.
fn block_row(path: &Path, series: Option<u32>, start: i64) -> i64 {
    let conn = rusqlite::Connection::open(path).expect("open");
    match series {
        Some(s) => one_id(
            &conn,
            &format!("SELECT id FROM raw_chunk WHERE series = {s} AND block_start = {start}"),
        ),
        None => one_id(
            &conn,
            &format!("SELECT id FROM raw_ticks WHERE sample_group = 1 AND block_start = {start}"),
        ),
    }
}

/// Item 635 (BC-3931): a chunk whose own record is wrong (its blob holds 60 samples for a block of 240 ticks, its start is
/// no block's in both copies, or its blob does not decode) is moved to quarantine: the records, which decide the move,
/// say so too.
#[test]
fn a_chunk_whose_record_is_wrong_is_moved() {
    let (dir, series) = sealed_day("jobs-r2e-wrong-record");
    let source = dir.join("perfy.db");
    let wrong = block_row(&source, Some(series[0]), BASE + 4 * HOUR);
    let short = format!(
        "UPDATE raw_chunk SET data = (SELECT data FROM raw_chunk WHERE id = {}) WHERE id = {wrong}",
        block_row(&source, Some(series[0]), BASE + 8 * HOUR)
    );
    let start =
        format!("UPDATE raw_chunk SET block_start = block_start + 1048576 WHERE id = {wrong}");
    let blob = format!("UPDATE raw_chunk SET data = x'ff00ff00' WHERE id = {wrong}");
    let moved: Vec<_> = [&short, &start, &blob]
        .map(|damage| {
            let copy = TestDir::new("jobs-r2e-wrong-record-case");
            let path = copy.join("perfy.db");
            std::fs::copy(&source, &path).expect("copy");
            rusqlite::Connection::open(&path)
                .expect("raw")
                .execute(damage, [])
                .expect("damage");
            let mut w = resumed_writer(&path);
            let left = w
                .run_daily(ts(BASE + DAY + HOUR), &JobPolicy::default())
                .map(|r| r.left.rows().count())
                .map_err(|e| e.to_string());
            let (ids, reason): (String, String) = w
                .connection()
                .query_row(
                    "SELECT coalesce(group_concat(origin_id), ''), coalesce(max(reason), '') FROM quarantine",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .expect("quarantine");
            (left, ids, reason)
        })
        .into_iter()
        .collect();
    let undecodable = crate::chunk::decode_chunk(&[0xff, 0x00, 0xff, 0x00])
        .err()
        .map(|e| e.to_string())
        .expect("an undecodable chunk");
    let expected = |reason: &str| (Ok(0), wrong.to_string(), reason.to_owned());
    assert_eq!(
        moved,
        [
            expected("60 samples for 240 ticks"),
            expected(crate::quarantine::CHUNK_WITHOUT_TICKS),
            expected(&undecodable)
        ]
    );
}

/// Reviews 635-correctness-1, 635-robustness-1 and rebuild-2 (BC-3931): an intact chunk reported without ticks, or with a
/// sample count that does not match them, because the entry of its block's ticks row holds another start. The move
/// decides from the records of both rows: the chunk stays (it was moved, its samples lost to every read).
#[test]
fn an_intact_chunk_whose_ticks_entry_is_damaged_is_not_moved() {
    let (dir, series) = sealed_day("jobs-r2e-ticks-entry");
    let path = dir.join("perfy.db");
    let start = BASE + 4 * HOUR;
    let chunk = block_row(&path, Some(series[0]), start);
    let ticks = block_row(&path, None, start);
    crate::testutil::flip_integer_bit(&path, "sqlite_autoindex_raw_ticks_1", ticks, 1, 20);
    let mut w = resumed_writer(&path);
    let row = |reason: String| CorruptRow {
        origin: crate::quarantine::Origin::RawChunk,
        id: chunk,
        ts: ts(start),
        reason,
    };
    let moved = w
        .quarantine(&[
            row(crate::quarantine::CHUNK_WITHOUT_TICKS.to_owned()),
            row(crate::quarantine::count_mismatch(240, 60)),
        ])
        .map_err(|e| e.to_string());
    let stored = one_id(
        w.connection(),
        &format!("SELECT count(*) FROM raw_chunk WHERE id = {chunk}"),
    );
    assert_eq!((moved, stored), (Ok(0), 1));
}

/// Security review stage-1's class (BC-3746): one flipped bit in one row number of the `series` table, so that a series
/// row has the number of another series. The rollups of a day took the series in batches, each by a search for the
/// numbers from the last one on: the series up to a number far above the others got no rollup of the day, which was
/// then done, or the same batch came back in every pass. Every series that a search by its number still finds now has
/// its rollups, and the day is done in one pass.
///
/// Security review stagewalk-4: in about half of the cases the damage hides sound series from the search by their
/// number. The read of the first one failed the step at every pass, so no later day got rollups and the raw retention
/// waited for good. They are now counted and left out, and the retention deletes the day.
#[test]
fn one_damaged_series_number_leaves_no_other_series_without_its_rollups() {
    use crate::testutil::{RowNumber, row_numbers, set_row_number};
    let dir = TestDir::new("jobs-series-number");
    {
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let g1 = GroupId(1);
        let mut ids = series[&g1].clone();
        for i in 0..100 {
            let d = desc(&format!("many.s{i}"), 1.0);
            ids.push(w.register_series(&d, g1, ts(BASE)).expect("series"));
        }
        for i in 0..3 {
            let samples: Vec<_> = ids
                .iter()
                .map(|s| (*s, Some(1.0), SampleFlags::NONE))
                .collect();
            let f = crate::testutil::frame(g1, BASE + i * SECOND, &samples);
            w.accept(&f).expect("accept");
        }
        w.seal_due(ts(BASE + DAY)).expect("seal");
    }
    let numbers: Vec<RowNumber> = row_numbers(&dir.join("perfy.db"), "series")
        .into_iter()
        .filter(|n| !n.interior)
        .collect();
    let policy = JobPolicy {
        rollup_batch: 2,
        ..JobPolicy::default()
    };
    let mut wrong = Vec::new();
    // The cases in which every other series is found, and those in which one is not.
    let mut cases = (0, 0);
    for n in numbers.iter().filter(|n| n.number > 9).step_by(3) {
        for bit in 0..6 {
            let to = n.number ^ (1 << bit);
            // The number of another series with samples: the damaged row is then in a batch.
            if !(10..=109).contains(&to) {
                continue;
            }
            let copy = TestDir::new("jobs-series-number-case");
            let path = copy.join("perfy.db");
            std::fs::copy(dir.join("perfy.db"), &path).expect("copy");
            set_row_number(&path, n, to);
            let conn = open(&path, Access::ReadWrite).expect("open");
            crate::testutil::no_flush_conn(&conn);
            let found = |id: i64| {
                conn.query_row("SELECT 1 FROM series WHERE id = ?1", [id], |_| Ok(()))
                    .is_ok()
            };
            let hidden = (10..=109)
                .filter(|id| *id != n.number && !found(*id))
                .count() as u64;
            if hidden == 0 {
                cases.0 += 1;
            } else {
                cases.1 += 1;
            }
            // Past the raw retention, which waits for the rollups of the day.
            let report = run_daily(&conn, ts(BASE + 40 * DAY + HOUR), &policy);
            let rolled = count(&conn, "SELECT count(DISTINCT series) FROM rollup") as u64;
            let left = count(&conn, "SELECT count(*) FROM raw_ticks");
            let done = report.is_ok_and(|r| {
                !r.pending
                    && r.series_days == rolled
                    && r.series_not_found.map_or(0, |(met, ..)| met) == hidden
            });
            if (rolled, left, done) != (102 - hidden, 0, true) {
                wrong.push((n.number, to, hidden, rolled, left, done));
            }
        }
    }
    assert_eq!(
        (wrong, cases.0 > 30, cases.1 > 30),
        (Vec::new(), true, true),
        "{cases:?} cases"
    );
}
