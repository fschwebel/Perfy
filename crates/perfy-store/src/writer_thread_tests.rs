//! The writer thread: acknowledged flushes, status counters, maintenance at start, on its interval and on
//! request, and a full disk seen through the status.

use super::*;
use crate::testutil::{BASE, DAY, HOUR, SECOND, fixture, frame, no_flush, ts};
use crate::writer::StagePolicy;
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::time::ManualClock;
use perfy_testkit::TestDir;

const G1: GroupId = GroupId(1);
const STATUS_WAIT: Duration = Duration::from_secs(10);

fn one(series: SeriesId, tick: i64) -> GroupFrame {
    frame(G1, tick, &[(series, Some(1.0), SampleFlags::NONE)])
}

fn config(clock: &Arc<ManualClock>, every: Option<Duration>) -> ThreadConfig {
    let clock: Arc<dyn Clock> = Arc::clone(clock) as Arc<dyn Clock>;
    ThreadConfig {
        maintenance_every: every,
        ..ThreadConfig::new(clock)
    }
}

fn clock_at(t: i64) -> Arc<ManualClock> {
    Arc::new(ManualClock::new(ts(t)))
}

fn stage_rows(dir: &TestDir) -> i64 {
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly).expect("open");
    conn.query_row("SELECT count(*) FROM stage", [], |r| r.get(0))
        .expect("count")
}

#[test]
fn flushes_are_acknowledged_and_the_shutdown_stages_what_is_pending() {
    let dir = TestDir::new("thread-flush");
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let handle = spawn(w, config(&clock_at(BASE), None)).expect("spawn");
    for i in 0..3 {
        handle.send(one(s, BASE + i * SECOND)).expect("send");
    }
    handle
        .sender()
        .send(one(s, BASE + SECOND))
        .expect("send a stale tick");
    let report = handle.flush().expect("flush");
    assert_eq!((report.written, report.rejected_frames), (3, 1));
    handle.send(one(s, BASE + 3 * SECOND)).expect("send");
    assert_eq!(handle.shutdown().expect("shutdown").written, 1);
    assert_eq!(stage_rows(&dir), 2);
}

/// The status gives the thread's clock time of the last stage commit: none before it, then the time of the
/// flush that committed, unchanged by a flush with nothing pending, then the time of a commit made by the stage
/// policy while frames arrive.
#[test]
fn the_status_gives_the_time_of_the_last_stage_commit() {
    let dir = TestDir::new("thread-last-stage");
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let clock = clock_at(BASE);
    let handle = spawn(w, config(&clock, None)).expect("spawn");
    handle.send(one(s, BASE)).expect("send");
    let at = |h: &WriterHandle| h.status(STATUS_WAIT).expect("status").last_stage_commit;
    assert_eq!(at(&handle), None);
    clock.advance_micros(7 * SECOND);
    handle.flush().expect("flush");
    assert_eq!(at(&handle), Some(ts(BASE + 7 * SECOND)));
    clock.advance_micros(SECOND);
    handle.flush().expect("nothing pending");
    assert_eq!(at(&handle), Some(ts(BASE + 7 * SECOND)));
    // The policy commits once the pending ticks span 5 s.
    clock.advance_micros(SECOND);
    for i in 1..=6 {
        handle.send(one(s, BASE + i * SECOND)).expect("send");
    }
    assert_eq!(at(&handle), Some(ts(BASE + 9 * SECOND)));
    handle.shutdown().expect("shutdown");
}

/// A sampler thread registers a series described after start, writes it and flushes, all through its sender.
#[test]
fn a_sender_registers_new_series_and_flushes() {
    let dir = TestDir::new("thread-register");
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let known = series[&G1][0];
    let handle = spawn(w, config(&clock_at(BASE), None)).expect("spawn");
    let sender = handle.sender();
    let wait = Duration::from_secs(10);
    let new = sender
        .register_series(&crate::testutil::desc("test.added", 0.1), G1, wait)
        .expect("register");
    assert_ne!(new, known);
    let again = sender
        .register_series(&crate::testutil::desc("test.added", 0.1), G1, wait)
        .expect("register again");
    assert_eq!(again, new, "the same key keeps its id");
    sender
        .send(frame(
            G1,
            BASE,
            &[
                (known, Some(1.0), SampleFlags::NONE),
                (new, Some(2.0), SampleFlags::NONE),
            ],
        ))
        .expect("send");
    let report = sender.flush(wait).expect("flush");
    assert_eq!(report.written, 2);
    assert_eq!(stage_rows(&dir), 1);
    handle.shutdown().expect("shutdown");
}

/// Seals on a new block's first tick count as well as maintenance seals (one status for every seal). The stale
/// frame's time-step event is pending, so the seal stages everything first (BC-2500): nothing stays pending.
#[test]
fn the_status_counts_frames_pending_samples_and_every_seal() {
    let dir = TestDir::new("thread-status");
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let boundary = BASE + 4 * HOUR;
    let handle = spawn(w, config(&clock_at(BASE), None)).expect("spawn");
    for i in (1..=3).rev() {
        handle.send(one(s, boundary - i * SECOND)).expect("send");
    }
    handle.send(one(s, boundary - 2 * SECOND)).expect("stale");
    handle.send(one(s, boundary)).expect("new block");
    let status = handle.status(STATUS_WAIT).expect("status");
    assert_eq!(
        status,
        WriterStatus {
            frames_accepted: 4,
            frames_rejected: 1,
            series: 9,
            pending_samples: 0,
            blocks_sealed: 1,
            daily_done: None,
            disk_full_since: None,
            last_error: None,
            last_stage_commit: Some(ts(BASE)),
            processes: Default::default(),
            repair: None,
            rows_left: None,
            quarantine_unread: None,
            series_not_found: None,
            keys_repaired: None,
            statistics: None,
        }
    );
    handle.shutdown().expect("shutdown");
}

fn section(tick: i64, pids: &[u64]) -> perfy_model::process::ProcessSection {
    perfy_model::process::ProcessSection {
        group: G1,
        tick: crate::testutil::ts(tick),
        activity: perfy_model::process::Activity::Unknown,
        data: perfy_model::process::ProcessTick {
            rows: pids
                .iter()
                .map(|&pid| perfy_model::process::ProcessRow {
                    pid,
                    create_time: 1,
                    parent_pid: 4,
                    image: std::sync::Arc::from("cargo.exe"),
                    cpu_time: Some(5),
                    working_set: 1 << 20,
                    private_bytes: 1 << 20,
                    io_read_bytes: None,
                    io_write_bytes: None,
                    threads: 1,
                    max_thread_busy: None,
                    busiest_thread_id: None,
                    saturated_threads: 0,
                    gpu: None,
                    session: None,
                    in_run: false,
                    run_render: false,
                })
                .collect(),
            other: perfy_model::process::OtherBucket::default(),
            foreground: None,
        },
    }
}

/// A process section sent before its frame is stored with it; one that never meets its frame (another
/// tick, or followed by another section) is dropped and counted.
#[test]
fn process_sections_are_stored_with_the_next_frame_of_their_tick() {
    let dir = TestDir::new("writer-thread-procs");
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let handle = spawn(w, config(&clock_at(BASE), None)).expect("spawn");
    let sender = handle.sender();
    sender
        .send_processes(section(BASE, &[10, 11]))
        .expect("section");
    sender.send(one(s, BASE)).expect("frame");
    sender
        .send_processes(section(BASE + 5 * SECOND, &[10]))
        .expect("other tick");
    sender.send(one(s, BASE + SECOND)).expect("frame");
    sender
        .send_processes(section(BASE + 2 * SECOND, &[10]))
        .expect("replaced");
    sender
        .send_processes(section(BASE + 2 * SECOND, &[10, 12]))
        .expect("section");
    sender.send(one(s, BASE + 2 * SECOND)).expect("frame");
    let status = handle.status(STATUS_WAIT).expect("status");
    assert_eq!(
        status.processes,
        crate::writer::ProcStats {
            sections: 2,
            rows: 4,
            dropped_sections: 2,
            unstored_rows: 0,
            thinned_sections: 0,
        }
    );
    handle.shutdown().expect("shutdown");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let read = crate::proc_query::read_procs(
        w.connection(),
        Some(w.block()),
        crate::testutil::ts(BASE),
        crate::testutil::ts(BASE + HOUR),
    )
    .expect("read");
    let ticks: Vec<(i64, usize)> = read
        .ticks
        .iter()
        .map(|(_, t)| (t.tick.micros() - BASE, t.rows.len()))
        .collect();
    assert_eq!(ticks, [(0, 2), (2 * SECOND, 2)]);
}

/// Regression: a frame of another group sent by another thread between a section and its frame (the label
/// frames of the online classifier, M6b) must not take the section away from its frame.
#[test]
fn a_frame_of_another_group_between_a_section_and_its_frame_keeps_the_section() {
    let dir = TestDir::new("writer-thread-procs-interleaved");
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s1 = series[&G1][0];
    let g2 = GroupId(2);
    let s2 = series[&g2][0];
    let handle = spawn(w, config(&clock_at(BASE), None)).expect("spawn");
    let sender = handle.sender();
    sender
        .send_processes(section(BASE, &[10, 11]))
        .expect("section");
    sender
        .send(frame(g2, BASE, &[(s2, Some(1.0), SampleFlags::NONE)]))
        .expect("other group");
    sender.send(one(s1, BASE)).expect("frame");
    let status = handle.status(STATUS_WAIT).expect("status");
    assert_eq!(
        (status.processes.sections, status.processes.dropped_sections),
        (1, 0)
    );
    handle.shutdown().expect("shutdown");
}

/// Samples of the previous day (accepted before the thread starts) are sealed by the pass at start, the
/// daily job runs, and a frame in the sealed block is refused. The job has no time budget here, so the pass at
/// start ends it before the first command: with the budget of a timed pass (item 260) a loaded PC left the job
/// to later passes, which run after the queued frames, and the status then showed a job still to end and the
/// frame of today staged by it (`a_timed_pass_gives_the_daily_job_its_budget_and_goes_on_at_once` covers the
/// budget).
#[test]
fn maintenance_at_start_seals_idle_groups_and_runs_the_daily_job() {
    let dir = TestDir::new("thread-start");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let day_before = BASE + DAY - 2 * HOUR;
    for i in 0..10 {
        assert!(w.accept(&one(s, day_before + i * SECOND)).expect("accept"));
    }
    let clock = clock_at(BASE + DAY + HOUR);
    let config = ThreadConfig {
        daily_pass_budget: None,
        ..config(&clock, Some(Duration::from_secs(3600)))
    };
    let handle = spawn(w, config).expect("spawn");
    handle
        .send(one(s, day_before + 20 * SECOND))
        .expect("sealed");
    handle.send(one(s, BASE + DAY + HOUR)).expect("today");
    let status = handle.status(STATUS_WAIT).expect("status");
    assert_eq!(status.blocks_sealed, 1, "{status:?}");
    assert_eq!((status.frames_accepted, status.frames_rejected), (1, 1));
    assert_eq!(status.pending_samples, 1, "sealed samples are durable");
    assert_eq!(status.daily_done, Some(ts(BASE + DAY)));
    assert_eq!(status.last_error, None);
    assert_eq!(handle.shutdown().expect("shutdown").written, 1);
}

/// Maintenance repeats while no command arrives: once the clock leaves the block, the next pass seals it.
#[test]
fn maintenance_repeats_on_its_interval() {
    let dir = TestDir::new("thread-interval");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let block_end = BASE + 4 * HOUR;
    assert!(w.accept(&one(s, block_end - 120 * SECOND)).expect("accept"));
    let clock = clock_at(block_end - 60 * SECOND);
    let handle = spawn(w, config(&clock, Some(Duration::from_millis(20)))).expect("spawn");
    assert_eq!(handle.status(STATUS_WAIT).expect("status").blocks_sealed, 0);
    clock.advance_micros(90 * SECOND);
    let deadline = Instant::now() + STATUS_WAIT;
    let mut status = handle.status(STATUS_WAIT).expect("status");
    while status.blocks_sealed == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        status = handle.status(STATUS_WAIT).expect("status");
    }
    assert_eq!(status.blocks_sealed, 1);
    assert_eq!(status.last_error, None);
    assert_eq!(handle.shutdown().expect("shutdown").written, 0);
}

/// Security reviews quarantine-readers-1 (BC-3980) and stagewalk-4 (BC-3746): a store whose `quarantine` table has a
/// damaged page, and one damaged number of the `series` table that hides others from the search by number. The daily
/// job is done, and the status gives a line on each, with the job's UTC day, and no last error.
#[test]
fn the_status_says_what_the_daily_job_did_without() {
    use crate::testutil::{desc, row_numbers, set_row_number};
    let dir = TestDir::new("thread-done-without");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let labels = GroupId(10);
    w.register_group(labels, "labels", SECOND).expect("group");
    let state = w
        .register_series(&desc("label.state", 1.0), labels, ts(BASE))
        .expect("series");
    let mut all: Vec<(GroupId, SeriesId)> = vec![(labels, state)];
    all.extend(
        series
            .iter()
            .flat_map(|(g, ids)| ids.iter().map(|s| (*g, *s))),
    );
    let groups: std::collections::BTreeSet<GroupId> = all.iter().map(|(g, _)| *g).collect();
    for g in groups {
        let samples: Vec<_> = all
            .iter()
            .filter(|(of, _)| *of == g)
            .map(|(_, s)| (*s, Some(1.0), SampleFlags::NONE))
            .collect();
        w.accept(&frame(g, BASE, &samples)).expect("accept");
    }
    w.seal_due(ts(BASE + DAY)).expect("seal");
    drop(w);
    let db = dir.join("perfy.db");
    crate::testutil::break_last_leaf(&db, "quarantine");
    let numbers = row_numbers(&db, "series");
    // SQLite compares the middle cell of a page first: with 100 there, it finds none of the higher numbers.
    let middle = &numbers[(numbers.len() - 1) / 2];
    set_row_number(&db, middle, 100);
    let conn = crate::db::open(&db, crate::db::Access::ReadWrite).expect("open");
    let w = Writer::resume(conn, StagePolicy::default()).expect("resume");
    no_flush(&w);
    let handle = spawn(w, config(&clock_at(BASE + DAY + 600 * SECOND), None)).expect("spawn");
    handle.maintain().expect("maintain");
    let status = handle.status(STATUS_WAIT).expect("status");
    handle.shutdown().expect("shutdown");
    let lines = [status.quarantine_unread, status.series_not_found].map(|line| {
        line.map(|(day, line)| {
            (
                day == BASE + DAY,
                line.contains("(`quarantine`) does not read"),
                line.contains("stored series could not be found by number"),
            )
        })
    });
    assert_eq!(
        (lines, status.last_error, status.daily_done),
        (
            [Some((true, true, false)), Some((true, false, true))],
            None,
            Some(ts(BASE + DAY))
        )
    );
}

/// Before 00:05 UTC the daily job is not due; a pass on request seals the previous day's block.
#[test]
fn maintenance_on_request_reports_what_it_did() {
    let dir = TestDir::new("thread-request");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    assert!(w.accept(&one(s, BASE + DAY - 60 * SECOND)).expect("accept"));
    let clock = clock_at(BASE + DAY + 60 * SECOND);
    let handle = spawn(w, config(&clock, None)).expect("spawn");
    assert_eq!(
        handle.maintain().expect("maintain"),
        Maintenance {
            blocks_sealed: 1,
            daily: None,
            vacuumed_pages: 0,
            rewrite: Default::default(),
        }
    );
    clock.advance_micros(5 * 60 * SECOND);
    let pass = handle.maintain().expect("maintain");
    assert_eq!(pass.blocks_sealed, 0);
    assert_eq!(
        pass.daily.map(|d| d.days_rolled_up),
        Some(vec![ts(BASE)]),
        "from 00:05 UTC the daily job rolls up the previous day"
    );
    assert_eq!(
        handle.maintain().expect("maintain").daily,
        None,
        "once a day"
    );
    handle.shutdown().expect("shutdown");
}

/// Item 632 (BC-3800): planner statistics written into the store while the writer thread runs (an administrator's
/// `ANALYZE`) stay there, are reported once per UTC day with their line, and change neither the recording nor what a
/// reader opens; no write failed.
#[test]
fn planner_statistics_are_reported_once_per_day_and_left_in_the_store() {
    let dir = TestDir::new("thread-statistics");
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let path = dir.join("perfy.db");
    rusqlite::Connection::open(&path)
        .expect("open")
        .execute_batch("ANALYZE")
        .expect("analyze");
    let clock = clock_at(BASE);
    let handle = spawn(w, config(&clock, None)).expect("spawn");
    let mut days = Vec::new();
    for step in [0, HOUR, DAY - HOUR] {
        clock.advance_micros(step);
        handle.maintain().expect("maintain");
        let st = handle.status(STATUS_WAIT).expect("status");
        days.push((
            st.statistics
                .map(|(day, line)| (day, line.contains("(sqlite_stat1, sqlite_stat4)"))),
            st.last_error,
        ));
    }
    handle.send(one(series[&G1][0], BASE + DAY)).expect("frame");
    handle.shutdown().expect("shutdown");
    let reads = crate::view::StoreView::open(&path)
        .map(|_| ())
        .map_err(|e| e.to_string());
    let kept = crate::db::planner_statistics(
        &crate::db::open(&path, crate::db::Access::ReadWrite).expect("writing open"),
    )
    .expect("statistics");
    assert_eq!(
        (days, reads, kept.len()),
        (
            vec![
                (Some((BASE, true)), None),
                (Some((BASE, true)), None),
                (Some((BASE + DAY, true)), None)
            ],
            Ok(()),
            2
        )
    );
}

/// Item 301 review F5: a failed pass of the Ryzen Master records' repair stops the repair until the next start and
/// shows in the status's repair progress, which the host logs once at Warn; it is not a failed write, so the writer's
/// last error, which the Health page reads as "Writes failed" until the next start, stays clear.
#[test]
fn a_failed_repair_shows_in_its_progress_and_not_as_a_failed_write() {
    let dir = TestDir::new("thread-repair-failed");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    // The repair's marks cannot be written: a temporary trigger of the writer's connection.
    w.connection()
        .execute_batch(
            "CREATE TEMP TRIGGER refuse_repair_marks BEFORE INSERT ON main.job_state \
             WHEN NEW.name LIKE 'repair/%' BEGIN SELECT RAISE(ABORT, 'no repair mark'); END;",
        )
        .expect("trigger");
    let handle = spawn(w, config(&clock_at(BASE), Some(Duration::from_secs(3600)))).expect("spawn");
    // The pass at start scans for older blobs (a new store has no rewrite mark), and the repair takes a pass of its
    // own (BC-2990): the next one.
    handle.maintain().expect("maintain");
    let status = handle.status(STATUS_WAIT).expect("status");
    assert!(
        matches!(
            &status.repair,
            Some(crate::rmsdk_repair::Progress::Failed { error }) if error.contains("no repair mark")
        ),
        "{status:?}"
    );
    assert_eq!(status.last_error, None);
    handle.shutdown().expect("shutdown");
}

/// Item 301 integration (BC-2990): the repair of the stored Ryzen Master records takes a maintenance pass of its own,
/// never one that ran the daily job, so that a pass still spends one budget besides its seals. After 00:05 UTC the
/// first pass runs the daily job and leaves the repair; the next pass, the job done for the day, runs it (here it
/// ends at once: the store holds no `rmsdk` sample).
#[test]
fn the_repair_takes_a_pass_without_the_daily_job() {
    let dir = TestDir::new("thread-repair-after-daily");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let handle = spawn(w, config(&clock_at(BASE + DAY + HOUR), None)).expect("spawn");
    let first = handle.maintain().expect("maintain");
    assert!(first.daily.is_some(), "the daily job is due");
    let status = handle.status(STATUS_WAIT).expect("status");
    assert_eq!(
        status.repair, None,
        "the pass of the daily job leaves the repair"
    );
    let second = handle.maintain().expect("maintain");
    assert!(second.daily.is_none(), "the job is done for the day");
    let status = handle.status(STATUS_WAIT).expect("status");
    assert!(
        matches!(
            &status.repair,
            Some(crate::rmsdk_repair::Progress::Done { cover: None, .. })
        ),
        "{status:?}"
    );
    handle.shutdown().expect("shutdown");
}

/// While the disk is full, the status says so and a flush is an error (nothing unwritten is acknowledged).
#[test]
fn a_full_disk_shows_in_the_status_and_fails_flushes() {
    let dir = TestDir::new("thread-full");
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let pages: i64 = w
        .connection()
        .pragma_query_value(None, "page_count", |r| r.get(0))
        .expect("page_count");
    w.connection()
        .pragma_update(None, "max_page_count", pages)
        .expect("max_page_count");
    let handle = spawn(w, config(&clock_at(BASE), None)).expect("spawn");
    let mut tick = BASE;
    let full = loop {
        for _ in 0..50 {
            tick += SECOND;
            handle.send(one(s, tick)).expect("send");
        }
        let status = handle.status(STATUS_WAIT).expect("status");
        if status.disk_full_since.is_some() || tick > BASE + 20_000 * SECOND {
            break status;
        }
    };
    assert!(full.disk_full_since.is_some(), "SQLITE_FULL never came");
    assert_eq!(full.frames_rejected, 0, "samples are kept in memory");
    let e = handle.flush().expect_err("a flush cannot commit");
    assert!(e.contains("full"), "{e}");
    let status = handle.status(STATUS_WAIT).expect("status");
    assert!(
        status
            .last_error
            .as_deref()
            .is_some_and(|l| l.starts_with("flush: ")),
        "{status:?}"
    );
    assert!(handle.shutdown().is_err());
}

/// S-F06 of the 0.2.4 audit: a commit that fails with another error than SQLITE_FULL (here SQLITE_READONLY,
/// from `query_only`) is reported in the status with its reason; the frames are kept in memory, not rejected,
/// and the status does not report a full disk.
#[test]
fn a_failing_commit_shows_its_reason_in_the_status() {
    let dir = TestDir::new("thread-commit-fails");
    let (w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    w.connection()
        .pragma_update(None, "query_only", true)
        .expect("query_only");
    let handle = spawn(w, config(&clock_at(BASE), None)).expect("spawn");
    for i in 1..=20 {
        handle.send(one(s, BASE + i * SECOND)).expect("send");
    }
    let status = handle.status(STATUS_WAIT).expect("status");
    assert_eq!(
        (
            status.frames_accepted,
            status.frames_rejected,
            status.pending_samples,
            status.disk_full_since
        ),
        (20, 0, 20, None)
    );
    let error = status.last_error.unwrap_or_default();
    assert!(
        error.starts_with("commits are failing since ") && error.contains("readonly"),
        "{error}"
    );
    assert!(handle.flush().is_err(), "nothing unwritten is acknowledged");
}

/// A sampler sends inventory snapshots through its sender: the writer stores a changed one with its change
/// event and skips an unchanged one (M2b.10).
#[test]
fn inventory_snapshots_sent_to_the_thread_are_stored_when_they_change() {
    use perfy_model::inventory::{Item, Snapshot};
    let dir = TestDir::new("thread-inventory");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let handle = spawn(w, config(&clock_at(BASE), None)).expect("spawn");
    let snap = |t: i64, v: &str| {
        Snapshot::new(ts(t), vec![Item::new("pagefile.mode", v).expect("item")]).expect("snapshot")
    };
    let sender = handle.sender();
    sender.inventory(snap(BASE, "fixed")).expect("send");
    sender.inventory(snap(BASE + HOUR, "fixed")).expect("send");
    sender
        .inventory(snap(BASE + 2 * HOUR, "system managed"))
        .expect("send");
    handle.shutdown().expect("shutdown");
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly).expect("open");
    assert_eq!(
        crate::inventory::summary(&conn).expect("summary"),
        (2, Some(ts(BASE + 2 * HOUR)))
    );
    let events = crate::event::load_range(&conn, ts(BASE), ts(BASE + DAY)).expect("events");
    assert_eq!(events.len(), 1, "{events:?}");
}

/// N3L-F04: a reading of some families is queued without waiting: on a full queue it is refused at once (and not
/// queued), and once the writer is gone it is refused as stopped.
#[test]
fn a_families_reading_on_a_full_queue_is_refused_without_waiting() {
    use perfy_model::inventory::{Item, Snapshot};
    let reading = || crate::inventory::FamiliesReading {
        families: vec!["power"],
        reading: Snapshot::new(
            ts(BASE),
            vec![Item::new("power.plan", "Balanced").expect("item")],
        )
        .expect("snapshot"),
    };
    let (sender, queue) = unread(1);
    let first = sender.try_inventory_families(reading());
    let started = Instant::now();
    let full = sender.try_inventory_families(reading());
    let waited = started.elapsed();
    let queued = queue.drain();
    drop(queue);
    let stopped = sender.try_inventory_families(reading());
    assert_eq!(
        (first, full, queued, stopped),
        (
            Ok(()),
            Err("the writer queue is full".to_owned()),
            1,
            Err(STOPPED.to_owned())
        )
    );
    assert!(waited < Duration::from_secs(1), "waited {waited:?}");
}

/// S6-R2: every `try_` request refused by a full queue answers exactly [`QUEUE_FULL`], the text callers compare with
/// to keep a request for a retry.
#[test]
fn every_try_request_on_a_full_queue_answers_queue_full() {
    let (sender, queue) = unread(1);
    sender
        .try_event(Event::Suspend { ts: ts(BASE) })
        .expect("the queue is filled");
    let families = crate::inventory::FamiliesReading {
        families: vec!["power"],
        reading: perfy_model::inventory::Snapshot::new(ts(BASE), Vec::new()).expect("snapshot"),
    };
    let answers = [
        sender.try_event(Event::Suspend { ts: ts(BASE) }),
        sender.try_inventory_families(families),
        sender.try_flush(Duration::ZERO).map(|_| ()),
        sender
            .try_set_policy(JobPolicy::default(), ts(BASE), Duration::ZERO)
            .map(|_| ()),
        sender
            .try_system_events(system_batch(), Duration::ZERO)
            .map(|_| ()),
        sender.try_status(Duration::ZERO).map(|_| ()),
        sender
            .try_register_series(&crate::testutil::desc("try", 1.0), G1, Duration::ZERO)
            .map(|_| ()),
    ];
    drop(queue);
    assert_eq!(
        answers,
        [0, 1, 2, 3, 4, 5, 6].map(|_| Err(QUEUE_FULL.to_owned()))
    );
}

fn system_batch() -> crate::system_event::Batch {
    crate::system_event::Batch {
        events: vec![crate::system_event::EventRow {
            ts: ts(BASE + HOUR),
            kind: 5,
            record: 3,
        }],
        from: ts(BASE),
        until: ts(BASE + 2 * HOUR),
        position: Some(crate::system_event::Position {
            record: 9,
            time: ts(BASE + 2 * HOUR),
        }),
    }
}

/// G-01: a batch of the System-log reader is stored at once and answered after its commit; the same batch again
/// stores nothing new, and the coverage and the position are in the store.
#[test]
fn a_system_log_batch_is_stored_and_answered() {
    let dir = TestDir::new("thread-system-events");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let handle = spawn(w, config(&clock_at(BASE), None)).expect("spawn");
    let sender = handle.sender();
    let first = sender
        .try_system_events(system_batch(), STATUS_WAIT)
        .expect("stored");
    let again = sender
        .try_system_events(system_batch(), STATUS_WAIT)
        .expect("stored again");
    handle.shutdown().expect("shutdown");
    assert_eq!((first.stored, again.stored, again.duplicates), (1, 0, 1));
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly).expect("open");
    let state = crate::system_event::reader_state(&conn).expect("state");
    assert_eq!(
        (state.from, state.until, state.position.map(|p| p.record)),
        (Some(ts(BASE)), Some(ts(BASE + 2 * HOUR)), Some(9))
    );
}

/// BC-2203 (S6-M1): a flush or a policy change from a pipe request is refused at once on a full queue (a stalled
/// writer), never waiting for room; a queued one that is not answered in time times out.
#[test]
fn a_flush_or_policy_on_a_full_queue_is_refused_without_waiting() {
    let (sender, queue) = unread(1);
    let started = Instant::now();
    let queued = sender.try_flush(Duration::from_millis(50));
    let full_flush = sender.try_flush(Duration::from_secs(30));
    let full_policy =
        sender.try_set_policy(JobPolicy::default(), ts(BASE), Duration::from_secs(30));
    let waited = started.elapsed();
    drop(queue);
    assert_eq!(
        (
            queued.map(|_| ()),
            full_flush.map(|_| ()),
            full_policy.map(|_| ())
        ),
        (
            Err("the writer thread did not answer in time".to_owned()),
            Err("the writer queue is full".to_owned()),
            Err("the writer queue is full".to_owned())
        )
    );
    assert!(waited < Duration::from_secs(1), "waited {waited:?}");
}

/// P-F19 of the 0.2.4 audit: a timed pass gives the daily job its budget, and the job goes on at the next pass,
/// which follows at once after the commands that wait. Three days of hourly samples, a budget of zero (one
/// unit of work per pass) and an interval of one hour: the job is done within seconds, not after the hours its
/// passes would take at that interval, and the frame sent meanwhile is stored.
#[test]
fn a_timed_pass_gives_the_daily_job_its_budget_and_goes_on_at_once() {
    let dir = TestDir::new("thread-budget");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    for hour in 0..3 * 24 {
        assert!(w.accept(&one(s, BASE + hour * HOUR)).expect("accept"));
    }
    let now = BASE + 3 * DAY + HOUR;
    let clock = clock_at(now);
    let config = ThreadConfig {
        daily_pass_budget: Some(Duration::ZERO),
        ..config(&clock, Some(Duration::from_secs(3600)))
    };
    let handle = spawn(w, config).expect("spawn");
    handle.send(one(s, now)).expect("today");
    let deadline = Instant::now() + STATUS_WAIT;
    let mut status = handle.status(STATUS_WAIT).expect("status");
    while status.daily_done.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        status = handle.status(STATUS_WAIT).expect("status");
    }
    assert_eq!(status.daily_done, Some(ts(BASE + 3 * DAY)), "{status:?}");
    assert_eq!((status.frames_accepted, status.frames_rejected), (1, 0));
    assert_eq!(status.last_error, None);
    handle.shutdown().expect("shutdown");
    // The three days are rolled up (one row per day and level for the series), and the frame of today is
    // staged, by a pass of the job or by the shutdown.
    let conn = crate::db::open(&dir.join("perfy.db"), crate::db::Access::ReadOnly).expect("open");
    let rows = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .expect("count")
    };
    assert_eq!((rows("rollup"), rows("stage")), (6, 1));
}

/// BC-2981: the drain before a timed pass handles at most the queue's capacity of commands (what can have been
/// queued when it began), so that commands arriving at least as fast as the writer handles them (here an endless
/// supply, cut at 1,000 so that the test ends) never hold the pass, its seals and its daily job.
#[test]
fn the_drain_before_a_timed_pass_is_bounded_by_the_queue_capacity() {
    let dir = TestDir::new("thread-drain-bound");
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let clock = clock_at(BASE);
    let mut config = config(&clock, None);
    config.capacity = 8;
    let mut state = State::new(w, config);
    let mut taken = 0;
    let stopped = state.drain_queued(|| {
        taken += 1;
        (taken <= 1000).then(|| Command::Status(mpsc::channel().0))
    });
    assert_eq!((stopped, taken), (false, 8));
}

/// Item 635 (findings 635-tests-2 and damage-7, BC-3930): a corrupt row that cannot be moved (a chunk row whose block start
/// is a real, found by the search by type, with its record made unreadable) is named in the status with the day and the
/// reason, and the daily job is done. No write of a reading failed, so the last error, which the Health page reads as
/// "Writes failed", stays clear.
#[test]
fn a_corrupt_row_that_cannot_be_moved_is_named_and_is_no_failed_write() {
    let dir = TestDir::new("thread-quarantine-unmoved");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    for i in 0..10 {
        assert!(w.accept(&one(s, BASE + i * HOUR)).expect("accept"));
    }
    w.seal_due(ts(BASE + DAY)).expect("seal");
    let chunk: i64 = w
        .connection()
        .query_row("SELECT min(id) FROM raw_chunk", [], |r| r.get(0))
        .expect("chunk");
    drop(w);
    let path = dir.join("perfy.db");
    crate::testutil::loosened(
        &path,
        "raw_chunk",
        ("data BLOB NOT NULL", "data BLOB NOT NULL"),
        &format!("UPDATE raw_chunk SET block_start = 8.84e-309 WHERE id = {chunk}"),
    );
    // The raw retention's mark keeps it from 1970, where the row's start lies; the blob rewrite's mark keeps the
    // rewrite, which would read the unreadable record too, out of the pass.
    let raw = rusqlite::Connection::open(&path).expect("raw");
    for (name, value) in [
        (crate::jobs::RETENTION_RAW_KEY, BASE),
        (crate::migrate::REWRITE_KEY, crate::migrate::versions_mark()),
    ] {
        raw.execute(
            "INSERT OR REPLACE INTO job_state (name, done_until) VALUES (?1, ?2)",
            (name, value),
        )
        .expect("mark");
    }
    drop(raw);
    crate::testutil::break_record_header(&path, "raw_chunk", chunk);
    let w = crate::writer::Writer::resume(
        crate::db::open(&path, crate::db::Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    no_flush(&w);
    let clock = clock_at(BASE + 2 * DAY + 10 * 60 * SECOND);
    let config = ThreadConfig {
        daily_pass_budget: None,
        ..config(&clock, None)
    };
    let handle = spawn(w, config).expect("spawn");
    let daily = handle.maintain().map(|m| m.daily.is_some());
    let status = handle.status(STATUS_WAIT).expect("status");
    handle.shutdown().expect("shutdown");
    let named = status.rows_left.as_ref().is_some_and(|(day, line)| {
        *day == BASE + 2 * DAY
            && line.contains(&format!(
                "their move to quarantine failed: raw_chunk {chunk}"
            ))
    });
    assert_eq!(
        (daily, status.daily_done, named, status.last_error),
        (Ok(true), Some(ts(BASE + 2 * DAY)), true, None),
        "{:?}",
        status.rows_left
    );
}
