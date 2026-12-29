//! History-tier retention (#87): 400 simulated days under each of the seven Settings choices, inventory always kept,
//! a crash at each retention failpoint, idempotence, queries over deleted days, the grace of a change (RS-1) and
//! its Undo, and the pure policy functions.
//!
//! A 400-day run commits a few thousand transactions; with `synchronous=FULL` each waits for the disk (10 s and
//! more per run). These tests check which rows the jobs keep, not durability, so their connections commit without
//! a flush ([`no_flush_conn`]); a crashed child process loses nothing it wrote either way (the operating system keeps
//! the written pages), only a power loss would.

use super::*;
use crate::db::{Access, open};
use crate::event::{self, Event};
use crate::jobs::{JobReport, Keep, run_daily, run_daily_keeping};
use crate::labels::{EpisodeRow, SessionRow, insert_episode, insert_session};
use crate::query::{Gap, Tier, query_series};
use crate::testutil::{
    BASE, DAY, HOUR, SECOND, TestRow, daily_rows, desc, dump, dump_history, fixture, frame,
    no_flush_conn, proc_section, ts,
};
use crate::writer::{StagePolicy, Writer};
use crate::writer_thread::{ThreadConfig, spawn};
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::{Clock, ManualClock};
use perfy_testkit::{Rng, TestDir};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

const G1: GroupId = GroupId(1);
const MINUTE: i64 = 60 * SECOND;
/// Simulated days; the daily job runs on the day after the last one.
const DAYS: i64 = 400;
const TODAY: i64 = BASE + DAYS * DAY;
const SID: &str = "S-1-5-21-1-2-3-1001";
const WAIT: Duration = Duration::from_secs(30);

/// A policy of the Settings choices: days of raw data, of minute rollups and of the rest (`None`: forever).
fn policy(raw: i64, minute: i64, history: Option<i64>) -> JobPolicy {
    JobPolicy {
        raw_days: Some(raw),
        l1_days: Some(minute),
        history_days: history,
        ..JobPolicy::default()
    }
}

fn one_week() -> JobPolicy {
    policy(7, 7, Some(7))
}

fn one_month() -> JobPolicy {
    policy(30, 30, Some(30))
}

fn one_year() -> JobPolicy {
    policy(30, 365, Some(365))
}

/// "Keep everything" (DEC-193): every tier forever.
fn everything() -> JobPolicy {
    JobPolicy {
        raw_days: None,
        l1_days: None,
        history_days: None,
        ..JobPolicy::default()
    }
}

fn episode(d: i64) -> EpisodeRow {
    EpisodeRow {
        resource: 1,
        entity: "cpu/0".to_owned(),
        start: ts(BASE + d * DAY + 10 * HOUR),
        end: ts(BASE + d * DAY + 11 * HOUR),
        sustained: true,
        tags: 0,
        confidence: 0.5,
        workload: None,
        version: 1,
        top: vec![("cargo.exe".to_owned(), 0.5)],
    }
}

fn session(d: i64) -> SessionRow {
    SessionRow {
        workload: 2,
        start: ts(BASE + d * DAY + 10 * HOUR),
        end: ts(BASE + d * DAY + 11 * HOUR),
        seconds: 3600,
        version: 1,
        states: vec![(1, 3600)],
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
    }
}

/// 400 days from BASE: at 12:00 UTC each day one sample of a numeric series and of `label.state`, with the
/// process rows of `daily_rows` (and of `old.exe` on days 0-4 only); at 13:00 a suspend, an annotation, a mark and
/// a recording change; an episode and a workload session ending at 11:00; every tenth day an inventory snapshot,
/// an inventory change and a quarantined row. Returns the writer and the numeric series.
fn fill(dir: &Path) -> (Writer, SeriesId) {
    let (mut w, series) = fixture(dir, StagePolicy::default());
    no_flush_conn(w.connection());
    let s = series[&G1][0];
    let state = w
        .register_series(&desc("label.state", 1.0), G1, ts(BASE))
        .expect("label series");
    for d in 0..DAYS {
        let t = BASE + d * DAY + 12 * HOUR;
        let mut rows: Vec<TestRow> = daily_rows(t).to_vec();
        if d < 5 {
            rows.push((900, 7, 4, "old.exe", 0, 1 << 20, 0));
        }
        let f = frame(
            G1,
            t,
            &[
                (s, Some(d as f64), SampleFlags::NONE),
                (state, Some(1.0), SampleFlags::NONE),
            ],
        );
        assert!(
            w.accept_with_processes(&f, Some(&proc_section(G1, t, &rows)))
                .expect("accept")
        );
    }
    // The other rows in one transaction (one commit instead of thousands).
    let conn = w.connection();
    conn.execute_batch("BEGIN").expect("begin");
    for d in 0..DAYS {
        let t = BASE + d * DAY + 12 * HOUR;
        let at = ts(t + HOUR);
        for e in [
            Event::Suspend { ts: at },
            Event::Annotation {
                ts: at,
                to: at,
                kind: 1,
                text: format!("day {d}"),
                sid: SID.to_owned(),
            },
            Event::Mark {
                ts: at,
                stop: false,
                label: "build".to_owned(),
                sid: SID.to_owned(),
                run: None,
                root: None,
            },
            Event::RecordingChange {
                ts: at,
                on: true,
                sid: SID.to_owned(),
            },
        ] {
            event::insert(conn, &e).expect("event");
        }
        insert_episode(conn, &episode(d)).expect("episode");
        insert_session(conn, &session(d)).expect("session");
        // G-01: one System-log event a day, kept with the history tier.
        conn.execute(
            "INSERT INTO system_event (ts, kind, record) VALUES (?1, 4, ?2)",
            (at.micros(), d + 1),
        )
        .expect("system event");
        if d % 10 == 0 {
            event::insert(
                conn,
                &Event::InventoryChange {
                    ts: at,
                    key: "cpu.0.name".to_owned(),
                    old: Some(format!("cpu {d}")),
                    new: Some(format!("cpu {}", d + 1)),
                },
            )
            .expect("inventory change");
            conn.execute(
                "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, x'01')",
                [at.micros()],
            )
            .expect("snapshot");
            conn.execute(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data) \
                 VALUES (?1, 'raw_chunk', ?2, 'test', x'00')",
                (t, d),
            )
            .expect("quarantine");
        }
    }
    conn.execute_batch("COMMIT").expect("commit");
    (w, s)
}

/// The distinct day indices (from BASE) of the times the statement lists.
fn days(conn: &Connection, sql: &str) -> Vec<i64> {
    let mut st = conn.prepare(sql).expect("prepare");
    let set: BTreeSet<i64> = st
        .query_map([], |r| r.get::<_, i64>(0))
        .expect("query")
        .map(|t| (t.expect("time") - BASE).div_euclid(DAY))
        .collect();
    set.into_iter().collect()
}

/// The days of each kind of row the history tables hold, and whether `old.exe` is still named.
fn kept(conn: &Connection) -> BTreeMap<&'static str, Vec<i64>> {
    let mut out = BTreeMap::new();
    for (name, sql) in [
        ("raw ticks", "SELECT block_start FROM raw_ticks"),
        ("process blocks", "SELECT block_start FROM proc_block"),
        ("minute rollups", "SELECT day FROM rollup WHERE level = 60"),
        ("hour rollups", "SELECT day FROM rollup WHERE level = 3600"),
        (
            "label minute rollups",
            "SELECT day FROM label_rollup WHERE level = 60",
        ),
        (
            "label hour rollups",
            "SELECT day FROM label_rollup WHERE level = 3600",
        ),
        ("process aggregates", "SELECT day FROM proc_day"),
        ("events", "SELECT ts FROM event WHERE kind <> 6"),
        ("inventory changes", "SELECT ts FROM event WHERE kind = 6"),
        ("inventory snapshots", "SELECT ts FROM inventory_snapshot"),
        ("episodes", "SELECT end_ts FROM episode"),
        ("sessions", "SELECT end_ts FROM workload_session"),
        ("quarantine", "SELECT ts FROM quarantine"),
        ("system events", "SELECT ts FROM system_event"),
    ] {
        out.insert(name, days(conn, sql));
    }
    let old: i64 = conn
        .query_row(
            "SELECT count(*) FROM proc_image WHERE name = 'old.exe'",
            [],
            |r| r.get(0),
        )
        .expect("image");
    out.insert("old.exe named", (0..old).collect());
    out
}

/// What `p` keeps of [`fill`] after the run of TODAY.
fn expected(p: &JobPolicy) -> BTreeMap<&'static str, Vec<i64>> {
    let span = |keep: Option<i64>| -> Vec<i64> {
        let from = keep.map_or(0, |k| (DAYS - k).max(0));
        (from..DAYS).collect()
    };
    let tenth = |v: Vec<i64>| -> Vec<i64> { v.into_iter().filter(|d| d % 10 == 0).collect() };
    let history = span(p.history_days);
    let label_minute = span(p.history_days.and(p.l1_days));
    let mut out = BTreeMap::new();
    out.insert("raw ticks", span(p.raw_days));
    out.insert("process blocks", span(p.raw_days));
    out.insert("minute rollups", span(p.l1_days));
    out.insert("hour rollups", history.clone());
    out.insert("label minute rollups", label_minute);
    out.insert("label hour rollups", history.clone());
    out.insert("process aggregates", history.clone());
    // #88: the recording change in force at the cutoff (that of the day before the history) stays.
    let in_force = history.first().filter(|d| **d > 0).map(|d| d - 1);
    out.insert(
        "events",
        in_force.into_iter().chain(history.clone()).collect(),
    );
    out.insert("inventory changes", tenth(span(None)));
    out.insert("inventory snapshots", tenth(span(None)));
    out.insert("episodes", history.clone());
    out.insert("sessions", history.clone());
    out.insert("quarantine", tenth(history.clone()));
    out.insert("system events", history.clone());
    // old.exe ran on days 0-4: named while their process aggregates are kept.
    out.insert(
        "old.exe named",
        if history.first().is_some_and(|d| *d < 5) {
            vec![0]
        } else {
            Vec::new()
        },
    );
    out
}

/// Fills 400 days, runs the job under `p` and checks what is kept, then that a second run changes nothing.
fn check_choice(label: &str, p: JobPolicy) {
    let dir = TestDir::new(label);
    let (mut w, _) = fill(dir.path());
    w.run_daily(ts(TODAY + HOUR), &p).expect("daily job");
    assert_eq!(kept(w.connection()), expected(&p), "{label}");
    let before = (dump(w.connection()), dump_history(w.connection()));
    let again = w.run_daily(ts(TODAY + HOUR), &p).expect("again");
    assert_eq!(
        (again, dump(w.connection()), dump_history(w.connection())),
        (JobReport::default(), before.0, before.1),
        "{label}: a second run changes nothing"
    );
}

#[test]
fn one_day_keeps_every_tier_one_day() {
    check_choice("retention-1-day", policy(1, 1, Some(1)));
}

#[test]
fn one_week_keeps_every_tier_one_week() {
    check_choice("retention-1-week", one_week());
}

#[test]
fn one_month_keeps_every_tier_one_month() {
    check_choice("retention-1-month", one_month());
}

#[test]
fn one_year_keeps_raw_30_days_and_the_rest_a_year() {
    check_choice("retention-1-year", one_year());
}

#[test]
fn two_years_keep_raw_30_days_minutes_a_year_and_the_rest_two_years() {
    check_choice("retention-2-years", policy(30, 365, Some(730)));
}

/// Keep summaries: the policy before #87, so its expectation is that of the default policy; label rollups of
/// level 60 stay too.
#[test]
fn keep_summaries_keeps_the_history_forever_like_the_default_policy() {
    assert_eq!(policy(30, 365, None), JobPolicy::default());
    check_choice("retention-summaries", JobPolicy::default());
}

/// Keep everything (DEC-193): the run deletes nothing of the 400 days, raw samples and process rows included, and
/// a second run changes nothing.
#[test]
fn keep_everything_deletes_nothing() {
    check_choice("retention-everything", everything());
}

/// After a run under Keep everything, a run under Keep summaries (its grace over) deletes the raw days before 30
/// days and the minute rollups before a year, as if Keep summaries had always been in force.
#[test]
fn a_run_after_keep_everything_deletes_per_tier_of_the_shorter_choice() {
    let dir = TestDir::new("retention-everything-then-summaries");
    let (mut w, _) = fill(dir.path());
    let report = w
        .run_daily(ts(TODAY + HOUR), &everything())
        .expect("daily job");
    assert_eq!(
        (
            report.raw_days_deleted,
            report.raw_rows_deleted,
            report.l1_rows_deleted,
            report.history,
        ),
        (0, 0, 0, HistoryReport::default()),
        "Keep everything deletes nothing"
    );
    let report = w
        .run_daily(ts(TODAY + HOUR), &JobPolicy::default())
        .expect("daily job");
    assert_eq!(report.raw_days_deleted, (DAYS - 30) as u64);
    assert_eq!(
        kept(w.connection()),
        expected(&JobPolicy::default()),
        "then Keep summaries"
    );
}

/// A shortening from Keep everything keeps every tier forever during its grace, then deletes the raw and minute
/// data the shorter choice does not keep.
#[test]
fn a_shortening_from_keep_everything_keeps_everything_during_its_grace() {
    let not_before = ts(BASE + 13 * HOUR);
    let grace = grace_after_change(
        &everything(),
        None,
        &JobPolicy::default(),
        not_before,
        ts(BASE + HOUR),
    )
    .expect("a shortening has a grace");
    assert_eq!(grace.kept, everything());
    assert_eq!(
        [
            policy_in_force(&JobPolicy::default(), Some(&grace), ts(BASE + 2 * HOUR)),
            policy_in_force(&JobPolicy::default(), Some(&grace), ts(BASE + DAY + HOUR)),
        ],
        [everything(), JobPolicy::default()]
    );
    assert!(everything().keeps_at_least(&JobPolicy::default()));
    assert!(!JobPolicy::default().keeps_at_least(&everything()));
    assert_eq!(
        JobPolicy::default().keeping_also(&everything()),
        everything()
    );
    // Back to Keep everything within the grace (Undo): nothing waits.
    assert_eq!(
        grace_after_change(
            &JobPolicy::default(),
            Some(&grace),
            &everything(),
            not_before,
            ts(BASE + 2 * HOUR)
        ),
        None
    );
}

/// The history pass lists its days from the rows, not from its mark: an annotation stored later for a range older
/// than the mark goes at the next run.
#[test]
fn a_row_stored_later_with_an_older_time_goes_at_the_next_run() {
    let dir = TestDir::new("retention-late-row");
    let (mut w, _) = fill(dir.path());
    let p = one_month();
    w.run_daily(ts(TODAY + HOUR), &p).expect("daily job");
    let late = Event::Annotation {
        ts: ts(BASE + 3 * DAY),
        to: ts(BASE + 4 * DAY),
        kind: 1,
        text: "late".to_owned(),
        sid: SID.to_owned(),
    };
    event::insert(w.connection(), &late).expect("late annotation");
    w.run_daily(ts(TODAY + DAY + HOUR), &p).expect("next run");
    assert_eq!(
        days(
            w.connection(),
            "SELECT ts FROM event WHERE kind NOT IN (6, 9)"
        )
        .first(),
        Some(&(DAYS - 30 + 1)),
        "the late annotation of day 3 and the events of day 370 are gone"
    );
}

/// #88: a stop older than the history stays while it is the recording change in force at the cutoff, so the gaps
/// of the ongoing stop still read "recording stopped" and a restarted host finds the stop; the changes it
/// supersedes go, and so does the stop once a later change is older than the cutoff. A second run changes nothing.
#[test]
fn the_recording_change_in_force_survives_the_history_pass() {
    let dir = TestDir::new("retention-recording-stop");
    let (mut w, _) = fill(dir.path());
    let p = one_week();
    let stopped_at = ts(BASE + 380 * DAY + 18 * HOUR);
    let stop = Event::RecordingChange {
        ts: stopped_at,
        on: false,
        sid: SID.to_owned(),
    };
    // Recording stopped on day 380 and was not started again: fill's later starts are removed.
    w.connection()
        .execute(
            "DELETE FROM event WHERE kind = 9 AND ts > ?1",
            [stopped_at.micros()],
        )
        .expect("later changes");
    event::insert(w.connection(), &stop).expect("stop");
    w.run_daily(ts(TODAY + HOUR), &p).expect("daily job");
    let changes = "SELECT ts FROM event WHERE kind = 9";
    assert_eq!(
        days(w.connection(), changes),
        [380],
        "only the stop is left"
    );
    let gap = Gap {
        from: ts(BASE + 395 * DAY + 12 * HOUR),
        to: ts(BASE + 396 * DAY + 12 * HOUR),
    };
    let parts = crate::view::StoreView::open(&dir.join("perfy.db"))
        .expect("view")
        .gap_parts(
            &[gap],
            event::GapSlack {
                window_us: crate::query::MIN_GAP_SLACK_US,
                join_us: crate::query::MIN_GAP_SLACK_US,
            },
        )
        .expect("parts");
    assert_eq!(
        (
            parts,
            event::last_recording_change(w.connection(), ts(TODAY + HOUR)).expect("last")
        ),
        (
            vec![event::GapPart {
                from: gap.from,
                to: gap.to,
                cause: event::GapCause::RecordingStopped
            }],
            Some(stop)
        )
    );
    let again = w.run_daily(ts(TODAY + HOUR), &p).expect("again");
    assert_eq!(again, JobReport::default(), "a second run changes nothing");
    // A start on day 390, before the cutoff, supersedes the stop: the next run deletes the stop and keeps it.
    let start = Event::RecordingChange {
        ts: ts(BASE + 390 * DAY + 14 * HOUR),
        on: true,
        sid: SID.to_owned(),
    };
    event::insert(w.connection(), &start).expect("start");
    w.run_daily(ts(TODAY + HOUR), &p).expect("next run");
    assert_eq!(
        (
            days(w.connection(), changes),
            event::last_recording_change(w.connection(), ts(TODAY + HOUR)).expect("last")
        ),
        (vec![390], Some(start))
    );
}

/// Item 192 (I3): the kept recording change is the latest one that decodes, as `last_recording_change` reads
/// them: a newer row of kind 9 before the cutoff that does not decode is deleted, the older stop is kept.
#[test]
fn an_undecodable_recording_change_is_not_the_one_kept() {
    let dir = TestDir::new("retention-recording-undecodable");
    let (mut w, _) = fill(dir.path());
    let p = one_week();
    let stopped_at = ts(BASE + 380 * DAY + 18 * HOUR);
    let stop = Event::RecordingChange {
        ts: stopped_at,
        on: false,
        sid: SID.to_owned(),
    };
    let conn = w.connection();
    conn.execute(
        "DELETE FROM event WHERE kind = 9 AND ts > ?1",
        [stopped_at.micros()],
    )
    .expect("later changes");
    event::insert(conn, &stop).expect("stop");
    // State 7 is neither a start nor a stop: the row does not decode.
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, 9, x'07')",
        [BASE + 385 * DAY],
    )
    .expect("undecodable change");
    w.run_daily(ts(TODAY + HOUR), &p).expect("daily job");
    assert_eq!(
        (
            days(w.connection(), "SELECT ts FROM event WHERE kind = 9"),
            event::last_recording_change(w.connection(), ts(TODAY + HOUR)).expect("last")
        ),
        (vec![380], Some(stop))
    );
}

/// Item 635 (BC-3804): times stored as reals in the history tier (a quarantine row on day 100, and the newest recording
/// change before the cutoff, on day 392: one flipped bit of an integer's serial type, which SQLite does not check on
/// read) leave the history pass going: the daily job ends without an error, and both go with the other rows of
/// their days (a real alone names no day to delete).
/// Read with `get::<i64>`, either row failed the pass (`retention::days_before`, `recording_in_force`) on every daily
/// run, and the history tier was kept from then on.
#[test]
fn times_stored_as_reals_leave_the_history_pass_going() {
    let dir = TestDir::new("retention-real-times");
    let (w, _) = fill(dir.path());
    drop(w);
    let path = dir.join("perfy.db");
    // Only STRICT goes: the INTEGER column keeps a real as it is.
    let strict = ("ts INTEGER NOT NULL", "ts INTEGER NOT NULL");
    let inserted = (
        crate::testutil::loosened(
            &path,
            "quarantine",
            strict,
            &format!(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data) \
                 VALUES ({}.5, 'proc_block', 1, 'real time', x'')",
                BASE + 100 * DAY + 12 * HOUR
            ),
        ),
        crate::testutil::loosened(
            &path,
            "event",
            strict,
            &format!(
                "INSERT INTO event (ts, kind, data) VALUES ({}.5, 9, x'01')",
                BASE + 392 * DAY + 20 * HOUR
            ),
        ),
    );
    let conn = open(&path, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
    crate::testutil::no_flush(&w);
    let ran = w
        .run_daily(ts(TODAY + HOUR), &one_week())
        .map(|_| ())
        .map_err(|e| e.to_string());
    let reals: i64 = w
        .connection()
        .query_row(
            "SELECT (SELECT count(*) FROM quarantine WHERE typeof(ts) = 'real') \
             + (SELECT count(*) FROM event WHERE typeof(ts) = 'real')",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!((inserted, ran, reals), ((1, 1), Ok(()), 0));
}

/// Item 633 (BC-3745): the history pass reads the quarantine's time through `column_data!` (its listing and its
/// delete): a TEXT of 9 MiB in a time, as a damaged or tampered file holds it (STRICT checks a type only on write), is
/// not read under a SQLite heap limit of 8 MiB, where both statements loaded it whole. The pass deletes the row of
/// the old day, keeps the row with the text, and ends without an error. In a process of its own, as the heap limit
/// is the process's.
#[test]
fn the_history_pass_reads_no_long_text_of_the_quarantine() {
    use crate::inventory::tests::fresh;
    const NAME: &str = "retention::tests::the_history_pass_reads_no_long_text_of_the_quarantine";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    const LIMIT: i64 = 8 << 20;
    let dir = TestDir::new("retention-long-text");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush_conn(w.connection());
    drop(w);
    let path = dir.join("perfy.db");
    let inserted = crate::testutil::loosened(
        &path,
        "quarantine",
        ("ts INTEGER NOT NULL", "ts INTEGER NOT NULL"),
        &format!(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data) VALUES \
             (printf('%.*c', 9437184, 'x'), 'proc_block', 1, 'text', x''), \
             ({}, 'proc_block', 2, 'old', x'')",
            BASE + DAY
        ),
    );
    let conn = open(&path, Access::ReadWrite).expect("open");
    let limit = crate::testutil::heap_limit(&conn, LIMIT);
    let ran = run_pass(
        &conn,
        &HISTORY,
        BASE + 10 * DAY,
        &mut LeftRows::default(),
        &crate::jobs::Deadline::none(),
    )
    .map_err(|e| e.to_string());
    let left: i64 = conn
        .query_row(
            "SELECT count(*) FROM quarantine WHERE typeof(ts) = 'text'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(
        (limit, inserted, ran, left),
        (LIMIT, 2, Ok((1, 1, true)), 1)
    );
}

/// Review 633-robustness-2 (BC-3812): the history pass reads the session end, which no index orders, through
/// `typed::time_data!` (its listing and its delete): a TEXT of 9 MiB there is not read under a SQLite heap limit of
/// 8 MiB, where both statements loaded it whole and failed the pass on every daily run. The pass deletes the session
/// of the old day, keeps the one with the text, and ends without an error. In a process of its own, as the heap limit
/// is the process's.
#[test]
fn the_history_pass_reads_no_long_text_in_a_session_end() {
    use crate::inventory::tests::fresh;
    const NAME: &str = "retention::tests::the_history_pass_reads_no_long_text_in_a_session_end";
    if !fresh::is_child(NAME) {
        return fresh::run(NAME);
    }
    const LIMIT: i64 = 8 << 20;
    let dir = TestDir::new("retention-long-session-end");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush_conn(w.connection());
    drop(w);
    let path = dir.join("perfy.db");
    let inserted = crate::testutil::loosened(
        &path,
        "session",
        ("end_ts INTEGER", "end_ts INTEGER"),
        &format!(
            "INSERT INTO session (boot, start_ts, end_ts) VALUES \
             (1, 1, printf('%.*c', 9437184, 'x')), (2, 1, {})",
            BASE + DAY
        ),
    );
    let conn = open(&path, Access::ReadWrite).expect("open");
    let limit = crate::testutil::heap_limit(&conn, LIMIT);
    let ran = run_pass(
        &conn,
        &HISTORY,
        BASE + 10 * DAY,
        &mut LeftRows::default(),
        &crate::jobs::Deadline::none(),
    )
    .map_err(|e| e.to_string());
    let left: i64 = conn
        .query_row(
            "SELECT count(*) FROM session WHERE typeof(end_ts) = 'text'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(
        (limit, inserted, ran, left),
        (LIMIT, 2, Ok((1, 1, true)), 1)
    );
}

/// Item 192 (I3): a pass binds the kept row by its name `:keep`, whatever the statement's other parameters, and
/// refuses a statement with a parameter it does not bind instead of running it with a NULL.
#[test]
fn the_kept_row_is_bound_by_name() {
    let dir = TestDir::new("retention-bind");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    conn.execute_batch("CREATE TEMP TABLE t (id INTEGER PRIMARY KEY, v INTEGER); INSERT INTO t VALUES (1, 5), (2, 5), (3, 9);")
        .expect("table");
    let count = |sql: &str, values: &[i64], keep: Option<i64>| -> rusqlite::Result<i64> {
        let mut st = conn.prepare(sql)?;
        bind(&mut st, values, keep)?;
        let mut rows = st.raw_query();
        rows.next()?.map_or(Ok(-1), |r| r.get(0))
    };
    let named = "SELECT count(*) FROM t WHERE v = ?1 AND id IS NOT :keep";
    assert_eq!(
        (
            count(named, &[5], Some(2)).expect("named"),
            count(named, &[5], None).expect("none kept"),
            count("SELECT count(*) FROM t WHERE v = ?1", &[5], Some(2)).expect("unnamed"),
            count(
                "SELECT count(*) FROM t WHERE v = ?1 AND id <> ?2",
                &[5],
                Some(2)
            )
            .is_err()
        ),
        (1, 2, 2, true)
    );
}

/// The image of an instance the writer has not committed yet is kept, though nothing stored names it.
#[test]
fn the_images_of_uncommitted_instances_are_kept() {
    let dir = TestDir::new("retention-keep-images");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    conn.execute_batch("INSERT INTO proc_image (id, name) VALUES (1, 'a.exe'), (2, 'b.exe');")
        .expect("images");
    let keep = Keep {
        images: [2].into(),
        ..Keep::default()
    };
    let report =
        run_daily_keeping(&conn, ts(TODAY + HOUR), &one_week(), &keep, false).expect("daily job");
    let names: Vec<String> = conn
        .prepare("SELECT name FROM proc_image")
        .expect("prepare")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("names");
    assert_eq!(
        (report.history.images_deleted, names),
        (1, vec!["b.exe".to_owned()])
    );
}

/// After the hour rollups of a range are deleted, a query over it gives the L2 tier and one gap, no value.
#[test]
fn a_query_over_deleted_hour_rollups_is_a_gap() {
    let dir = TestDir::new("retention-query");
    let (mut w, s) = fill(dir.path());
    w.run_daily(ts(TODAY + HOUR), &one_week())
        .expect("daily job");
    let (from, to) = (ts(BASE + 100 * DAY), ts(BASE + 200 * DAY));
    let result = query_series(w.connection(), None, s, from, to, 100).expect("query");
    assert_eq!(
        (result.tier, result.columns.len(), result.gaps),
        (Tier::L2, 0, vec![Gap { from, to }])
    );
}

/// Days before the `retention/l2` mark read as gaps whatever rows are left of them (here the mark is moved over
/// rows the pass did not delete).
#[test]
fn a_query_ignores_hour_rollups_left_before_the_mark() {
    let dir = TestDir::new("retention-query-mark");
    let (mut w, s) = fill(dir.path());
    w.run_daily(ts(TODAY + HOUR), &JobPolicy::default())
        .expect("daily job");
    let conn = w.connection();
    crate::jobs::set_mark(conn, RETENTION_L2_KEY, ts(BASE + 300 * DAY)).expect("mark");
    let (from, to) = (ts(BASE + 100 * DAY), ts(BASE + 200 * DAY));
    let result = query_series(conn, None, s, from, to, 100).expect("query");
    assert_eq!(
        (result.tier, result.columns.len(), result.gaps),
        (Tier::L2, 0, vec![Gap { from, to }])
    );
}

const CHILD_DIR: &str = "PERFY_STORE_RETENTION_DIR";
const CHILD_TEST: &str = "retention::tests::retention_child";
const CRASH_NOW: i64 = TODAY + 5 * MINUTE;

/// The child of the crash test: runs the daily job under the one-month policy on the database in
/// `PERFY_STORE_RETENTION_DIR`.
#[test]
fn retention_child() {
    let Ok(dir) = std::env::var(CHILD_DIR) else {
        return; // Only the crash test runs this as its child.
    };
    let conn = open(&Path::new(&dir).join("perfy.db"), Access::ReadWrite).expect("open");
    no_flush_conn(&conn);
    run_daily(&conn, ts(CRASH_NOW), &one_month()).expect("daily job");
}

fn copy_db(from: &Path, to: &Path) {
    for name in ["perfy.db", "perfy.db-wal"] {
        if from.join(name).exists() {
            std::fs::copy(from.join(name), to.join(name)).expect("copy");
        }
    }
}

/// A crash at each failpoint of the retention (raw, minute and label minute, hour rollups, the rest) under the
/// one-month policy: the next run ends in the same state as a run that never crashed.
#[test]
fn a_crash_in_the_history_retention_ends_like_an_uninterrupted_run() {
    let template = TestDir::new("retention-crash-template");
    {
        let (mut w, _) = fill(template.path());
        w.seal_due(ts(TODAY)).expect("seal");
    }
    let reference = TestDir::new("retention-crash-reference");
    copy_db(template.path(), reference.path());
    let expected = {
        let conn = open(&reference.join("perfy.db"), Access::ReadWrite).expect("open");
        no_flush_conn(&conn);
        let report = run_daily(&conn, ts(CRASH_NOW), &one_month()).expect("run");
        assert_eq!(
            (
                report.history.l2_days_deleted,
                report.history.history_days_deleted
            ),
            (370, 370)
        );
        (dump(&conn), dump_history(&conn))
    };
    let mut rng = Rng::new(0x5245_5445);
    for (point, hits) in [
        (failpoint::RETENTION_MID, 3 * 370),
        (failpoint::RETENTION_L2_MID, 370),
        (failpoint::RETENTION_HISTORY_MID, 370),
    ] {
        for _ in 0..2 {
            let at = 1 + rng.below(hits);
            let dir = TestDir::new("retention-crash");
            copy_db(template.path(), dir.path());
            let exe = std::env::current_exe().expect("test binary");
            let code = Command::new(exe)
                .args([CHILD_TEST, "--exact", "--nocapture", "--test-threads", "1"])
                .env(CHILD_DIR, dir.path())
                .env(failpoint::ENV, format!("{point}@{at}"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("child")
                .code();
            assert_eq!(code, Some(failpoint::EXIT_CODE), "{point}@{at}");
            let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
            no_flush_conn(&conn);
            run_daily(&conn, ts(CRASH_NOW), &one_month()).expect("resume");
            assert_eq!(
                (dump(&conn), dump_history(&conn)),
                expected,
                "{point}@{at}: same end state"
            );
        }
    }
}

/// A writer thread over [`fill`] under the default policy, its daily job of TODAY done; the clock at TODAY 13:00.
fn grace_fixture(dir: &TestDir) -> (crate::writer_thread::WriterHandle, Arc<ManualClock>) {
    let (w, _) = fill(dir.path());
    let clock = Arc::new(ManualClock::new(ts(TODAY + HOUR)));
    let config = ThreadConfig {
        maintenance_every: None,
        ..ThreadConfig::new(Arc::clone(&clock) as Arc<dyn Clock>)
    };
    let handle = spawn(w, config).expect("spawn");
    assert!(handle.maintain().expect("first run").daily.is_some());
    clock.advance_micros(12 * HOUR);
    (handle, clock)
}

/// Runs the maintenance at `t` and returns the hour rollup days and the other days of the history tier (without
/// the recording change in force at the cutoff, which the pass keeps).
fn run_at(
    handle: &crate::writer_thread::WriterHandle,
    clock: &ManualClock,
    dir: &TestDir,
    t: i64,
) -> (Vec<i64>, Vec<i64>) {
    clock.advance_micros(t - clock.now_utc().micros());
    assert!(handle.maintain().expect("maintain").daily.is_some(), "due");
    let conn = open(&dir.join("perfy.db"), Access::ReadOnly).expect("open");
    (
        days(&conn, "SELECT day FROM rollup WHERE level = 3600"),
        days(&conn, "SELECT ts FROM event WHERE kind NOT IN (6, 9)"),
    )
}

/// RS-1: a shortening at 13:00 with a grace of 12 h deletes nothing at the next night's run (scheduled before
/// the end of the grace), and applies at the run after.
#[test]
fn a_shortening_waits_for_the_first_run_after_its_grace() {
    let dir = TestDir::new("retention-grace");
    let (handle, clock) = grace_fixture(&dir);
    let not_before = ts(TODAY + 13 * HOUR + 12 * HOUR);
    let grace = handle
        .sender()
        .set_policy(one_week(), not_before, WAIT)
        .expect("set policy");
    assert_eq!(
        grace,
        Some(Grace {
            kept: JobPolicy::default(),
            not_before
        })
    );
    let all: Vec<i64> = (0..DAYS).collect();
    let night = run_at(&handle, &clock, &dir, TODAY + DAY + 5 * MINUTE);
    assert_eq!(
        night,
        (all.clone(), all),
        "nothing deleted within the grace"
    );
    let after = run_at(&handle, &clock, &dir, TODAY + 2 * DAY + 5 * MINUTE);
    let week: Vec<i64> = (DAYS + 2 - 7..DAYS).collect();
    assert_eq!(after, (week.clone(), week), "the new policy applies");
    handle.shutdown().expect("shutdown");
}

/// 206b: a writer thread started under Keep everything keeps all 400 raw and minute days; a shortening to Keep
/// summaries at 13:00 keeps them at the night's run within its grace, then the run after deletes the raw days
/// before 30 days and the minute rollups before 365 days, and the history tier stays whole.
#[test]
fn a_shortening_from_keep_everything_in_the_writer_thread_waits_for_its_grace() {
    let dir = TestDir::new("retention-everything-thread");
    let (w, _) = fill(dir.path());
    let clock = Arc::new(ManualClock::new(ts(TODAY + HOUR)));
    let config = ThreadConfig {
        maintenance_every: None,
        jobs: everything(),
        ..ThreadConfig::new(Arc::clone(&clock) as Arc<dyn Clock>)
    };
    let handle = spawn(w, config).expect("spawn");
    let tiers_at = |t: i64| {
        clock.advance_micros(t - clock.now_utc().micros());
        assert!(handle.maintain().expect("maintain").daily.is_some(), "due");
        let conn = open(&dir.join("perfy.db"), Access::ReadOnly).expect("open");
        (
            days(&conn, "SELECT block_start FROM raw_ticks"),
            days(&conn, "SELECT day FROM rollup WHERE level = 60"),
            days(&conn, "SELECT day FROM rollup WHERE level = 3600"),
        )
    };
    let all: Vec<i64> = (0..DAYS).collect();
    assert_eq!(
        tiers_at(TODAY + HOUR),
        (all.clone(), all.clone(), all.clone()),
        "Keep everything deletes nothing"
    );
    clock.advance_micros(12 * HOUR);
    let not_before = ts(TODAY + 13 * HOUR + 12 * HOUR);
    let grace = handle
        .sender()
        .set_policy(JobPolicy::default(), not_before, WAIT)
        .expect("set policy");
    assert_eq!(
        grace,
        Some(Grace {
            kept: everything(),
            not_before
        })
    );
    assert_eq!(
        tiers_at(TODAY + DAY + 5 * MINUTE),
        (all.clone(), all.clone(), all.clone()),
        "nothing deleted within the grace"
    );
    // The run of TODAY + 2 days keeps the 30 and 365 days before that day: days 372.. and 37.. of the fill.
    let raw: Vec<i64> = (DAYS + 2 - 30..DAYS).collect();
    let minute: Vec<i64> = (DAYS + 2 - 365..DAYS).collect();
    assert_eq!(
        tiers_at(TODAY + 2 * DAY + 5 * MINUTE),
        (raw, minute, all),
        "Keep summaries applies after the grace"
    );
    handle.shutdown().expect("shutdown");
}

/// RS-1: an Undo (the old policy sent again before the grace ends, here after a night's run) deletes nothing, at
/// the run within the grace nor at the run after it.
#[test]
fn an_undo_within_the_grace_deletes_nothing() {
    let dir = TestDir::new("retention-undo");
    let (handle, clock) = grace_fixture(&dir);
    let not_before = ts(TODAY + 13 * HOUR + 12 * HOUR);
    let sender = handle.sender();
    assert!(
        sender
            .set_policy(one_week(), not_before, WAIT)
            .expect("shorten")
            .is_some()
    );
    // The night's run falls within the grace; the Undo comes at 00:30, before the grace ends at 01:00.
    let night = run_at(&handle, &clock, &dir, TODAY + DAY + 5 * MINUTE);
    clock.advance_micros(25 * MINUTE);
    let undo = sender
        .set_policy(
            JobPolicy::default(),
            ts(TODAY + DAY + 30 * MINUTE + 12 * HOUR),
            WAIT,
        )
        .expect("undo");
    let next = run_at(&handle, &clock, &dir, TODAY + 2 * DAY + 5 * MINUTE);
    let all: Vec<i64> = (0..DAYS).collect();
    assert_eq!(
        (night, undo, next),
        ((all.clone(), all.clone()), None, (all.clone(), all))
    );
    handle.shutdown().expect("shutdown");
}

/// A change within a running grace keeps what the first grace protects until the later of the two ends.
#[test]
fn a_second_shortening_within_a_grace_keeps_the_first_policy() {
    let t0 = ts(BASE + 13 * HOUR);
    let first = grace_after_change(
        &JobPolicy::default(),
        None,
        &one_month(),
        ts(BASE + DAY + HOUR),
        t0,
    );
    let second = grace_after_change(
        &one_month(),
        first.as_ref(),
        &one_week(),
        ts(BASE + DAY + 2 * HOUR),
        ts(BASE + 14 * HOUR),
    );
    assert_eq!(
        second,
        Some(Grace {
            kept: JobPolicy::default(),
            not_before: ts(BASE + DAY + 2 * HOUR)
        })
    );
}

/// The policy in force is the more conservative one per tier while the grace holds, then the new one.
#[test]
fn the_policy_in_force_follows_the_grace() {
    let grace = Grace {
        kept: one_year(),
        not_before: ts(BASE + DAY + HOUR),
    };
    let new = one_week();
    assert_eq!(
        [
            policy_in_force(&new, Some(&grace), ts(BASE + DAY + 3 * HOUR)),
            policy_in_force(&new, Some(&grace), ts(BASE + 2 * DAY)),
            policy_in_force(&new, None, ts(BASE)),
        ],
        [policy(30, 365, Some(365)), new, new]
    );
}

#[test]
fn the_first_run_is_at_00_05_utc_on_or_after_the_time() {
    let run = BASE + 5 * MINUTE;
    assert_eq!(
        [
            first_run_at_or_after(ts(BASE)),
            first_run_at_or_after(ts(run)),
            first_run_at_or_after(ts(run + 1)),
        ],
        [ts(run), ts(run), ts(run + DAY)]
    );
}

/// The window's preview: per tier the day before which a change deletes, at the first run after the grace.
#[test]
fn the_pending_deletion_names_each_shortened_tier() {
    let not_before = ts(BASE + 13 * HOUR);
    let at = BASE + DAY + 5 * MINUTE;
    let before = |days: i64| Some(ts(BASE + DAY - days * DAY));
    assert_eq!(
        [
            pending_deletion(&JobPolicy::default(), &one_week(), not_before),
            pending_deletion(
                &JobPolicy::default(),
                &policy(30, 365, Some(730)),
                not_before
            ),
            pending_deletion(&one_week(), &JobPolicy::default(), not_before),
            pending_deletion(&one_month(), &one_year(), not_before),
        ],
        [
            PendingDeletion {
                at: ts(at),
                raw_before: before(7),
                minute_before: before(7),
                history_before: before(7),
            },
            PendingDeletion {
                at: ts(at),
                raw_before: None,
                // The label rollups of level 60 follow the minute tier once the history is bounded.
                minute_before: before(365),
                history_before: before(730),
            },
            PendingDeletion {
                at: ts(at),
                raw_before: None,
                minute_before: None,
                history_before: None,
            },
            PendingDeletion {
                at: ts(at),
                raw_before: None,
                minute_before: None,
                history_before: None,
            },
        ]
    );
    assert!(pending_deletion(&one_week(), &JobPolicy::default(), not_before).is_empty());
}

/// From Keep everything (DEC-193): a shorter choice names the raw and minute tiers it now bounds; nothing that
/// keeps every tier forever deletes anything.
#[test]
fn the_pending_deletion_from_keep_everything_names_raw_and_minute_data() {
    let not_before = ts(BASE + 13 * HOUR);
    let at = ts(BASE + DAY + 5 * MINUTE);
    let before = |days: i64| Some(ts(BASE + DAY - days * DAY));
    assert_eq!(
        [
            pending_deletion(&everything(), &JobPolicy::default(), not_before),
            pending_deletion(&everything(), &one_week(), not_before),
        ],
        [
            PendingDeletion {
                at,
                raw_before: before(30),
                minute_before: before(365),
                history_before: None,
            },
            PendingDeletion {
                at,
                raw_before: before(7),
                minute_before: before(7),
                history_before: before(7),
            },
        ]
    );
    for old in [everything(), JobPolicy::default(), one_week()] {
        assert!(
            pending_deletion(&old, &everything(), not_before).is_empty(),
            "{old:?}"
        );
    }
}

/// Item 635 (BC-3931): the end of a recent episode is a real in its index entry
/// only (about 8.8e-309, below every cutoff; the record is intact). A delete of 1970-01-01, the day of the real's floor,
/// would remove the row: SQLite does not compare the entry with the record when the table has no foreign key. The
/// history pass names no day for such an entry, ends without an error and keeps the row.
#[test]
fn a_recent_row_whose_index_entry_is_a_real_is_not_deleted_by_the_history_pass() {
    let dir = TestDir::new("retention-real-entry");
    let path = dir.join("perfy.db");
    let conn = open(&path, Access::ReadWrite).expect("open");
    let recent = BASE + 20 * DAY;
    conn.execute(
        "INSERT INTO episode (resource, entity, start_ts, end_ts, sustained, tags, confidence, version, top) \
         VALUES (1, 'e', ?1, ?1 + 1000000, 0, 0, 0.5, 1, x'')",
        [recent],
    )
    .expect("episode");
    let episode = conn.last_insert_rowid();
    drop(conn);
    crate::testutil::flip_serial_type(&path, "episode_end", episode, 0);
    let conn = open(&path, Access::ReadWrite).expect("open");
    let ran = run_pass(
        &conn,
        &HISTORY,
        BASE + 10 * DAY,
        &mut LeftRows::default(),
        &crate::jobs::Deadline::none(),
    )
    .map_err(|e| e.to_string());
    let stored: i64 = conn
        .query_row("SELECT count(*) FROM episode NOT INDEXED", [], |r| r.get(0))
        .expect("count");
    assert_eq!((ran, stored), (Ok((0, 0, true)), 1));
}
