//! Crash recovery: the ack-based kill harness and the failpoint tests (storage.md §14, testing.md §6).
//!
//! The child is this test binary re-invoked on [`recovery_child`] with `PERFY_STORE_CHILD_DIR` set: it
//! resumes the database, feeds frames of a fixed timeline to the writer thread and prints `ACK <clock>`
//! after each acknowledged flush (every frame up to that clock is committed). The parent kills it at seeded
//! random points (`Child::kill` is `TerminateProcess`; `wait` then waits for the exit), or arms a
//! failpoint, then reopens the database and checks: `integrity_check` is ok, the stored ticks of each group
//! are exactly a prefix of the timeline that reaches every acknowledged tick (every acknowledged sample is
//! present exactly once, nothing else is), every value is the timeline's value, each series' stored span
//! (`first_ts`, `last_ts`) matches the committed samples, and a second restart gives the same data. `PERFY_TEST_SEED` replays a run.
//!
//! Process data (M1b.20): every frame of group 1 comes with a process section of its tick (three instances
//! that restart every 90 minutes, so PIDs are reused with a new CreateTime, two of them children of the
//! first). The checks also require that every stored tick of group 1 has exactly the timeline's rows, that
//! the stored instances are exactly those the rows name, with `first_ts` and `last_ts` at their first and
//! last stored row, and the parents of the rule.
//!
//! Analytics rows (M6b): before the frame of group 1 at every whole minute the child queues an episode, and at
//! every tenth minute a session, ending at that tick. They are committed with the stage row that commits that
//! frame, so the stored episodes and sessions must be exactly those of the stored ticks of group 1.

use crate::db::{Access, open};
use crate::failpoint;
use crate::labels::{EpisodeRow, SessionRow, episodes, sessions};
use crate::proc_query::{instances, read_procs};
use crate::procs::{ProcTick, quantize_other, quantize_row};
use crate::testutil::{BASE, HOUR, SECOND, Stored, fixture, frame, spans_of, stored, stored_spans};
use crate::writer::StagePolicy;
use crate::writer_thread::{self, ThreadConfig};
use perfy_model::frame::{GroupFrame, GroupId, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
use perfy_model::time::{ManualClock, Timestamp};
use perfy_testkit::{Rng, TestDir};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};

const CHILD_DIR: &str = "PERFY_STORE_CHILD_DIR";
const CHILD_TEST: &str = "recovery_tests::recovery_child";
/// Seed of the timeline (fixed: every run of the child must see the same timeline).
const TIMELINE_SEED: u64 = 0x5045_5246_5954_4c31;
/// The child stops on its own after this many clock steps.
const CHILD_STEPS: usize = 4000;

const G1: GroupId = GroupId(1);
const G2: GroupId = GroupId(2);

/// The fixed timeline: clock steps of one second with jumps of 1 to 6 hours (so blocks are sealed often).
/// Group 1 has a frame at every step, group 2 at even seconds.
fn timeline() -> impl Iterator<Item = i64> {
    let mut rng = Rng::new(TIMELINE_SEED);
    let mut clock = BASE + 4 * HOUR - 20 * SECOND;
    std::iter::from_fn(move || {
        clock += if rng.chance(0.01) {
            rng.range_i64(1, 6) * HOUR
        } else {
            SECOND
        };
        Some(clock)
    })
}

fn in_group(group: GroupId, clock: i64) -> bool {
    group == G1 || (clock / SECOND) % 2 == 0
}

/// The value of series `index` at `clock`.
fn value(index: usize, clock: i64) -> i64 {
    (clock / SECOND).rem_euclid(2000) - 1000 + 7 * index as i64
}

fn timeline_frame(group: GroupId, clock: i64, series: &[SeriesId]) -> GroupFrame {
    let samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = series
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, Some(value(i, clock) as f64), SampleFlags::NONE))
        .collect();
    frame(group, clock, &samples)
}

/// Instances restart (new CreateTime, same PID) every this many microseconds.
const RESTART_EVERY: i64 = 90 * 60 * SECOND;

/// The process section of group 1 at `clock`: PIDs 100 (parent 4), 101 and 102 (children of 100).
fn timeline_section(clock: i64) -> ProcessSection {
    let s = clock / SECOND;
    let epoch = clock.div_euclid(RESTART_EVERY);
    let rows = (0..3u64)
        .map(|k| ProcessRow {
            pid: 100 + k,
            create_time: epoch * 10 + k as i64,
            parent_pid: if k == 0 { 4 } else { 100 },
            image: std::sync::Arc::from(["cargo.exe", "rustc.exe", "link.exe"][k as usize]),
            cpu_time: (s % 13 != 0).then_some(s.rem_euclid(1000) * 10_000 + k as i64),
            working_set: (s.rem_euclid(50) as u64 + k) << 20,
            private_bytes: (s.rem_euclid(7) as u64 + 3 * k) << 20,
            io_read_bytes: Some(k * 3000 + s.rem_euclid(5) as u64 * 1024),
            io_write_bytes: (s % 3 != 0).then_some(2048),
            threads: 4,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        })
        .collect();
    ProcessSection {
        group: G1,
        tick: Timestamp::from_micros(clock),
        activity: Activity::Unknown,
        data: ProcessTick {
            rows,
            other: OtherBucket {
                processes: 300 + s.rem_euclid(7) as u32,
                cpu_time: s.rem_euclid(100) * 1000,
                private_bytes: 5 << 30,
                io_bytes: 4096,
            },
            foreground: None,
        },
    }
}

/// Group 1 ticks that carry an episode (every minute) and a session (every tenth minute).
fn has_episode(clock: i64) -> bool {
    (clock / SECOND) % 60 == 0
}

fn has_session(clock: i64) -> bool {
    (clock / SECOND) % 600 == 0
}

/// The episode queued before the frame of group 1 at `clock`.
fn timeline_episode(clock: i64) -> EpisodeRow {
    let s = clock / SECOND;
    EpisodeRow {
        resource: 0x10 + (s.rem_euclid(9) as u8),
        entity: format!("disk/model/{}", s.rem_euclid(3)),
        start: Timestamp::from_micros(clock - 45 * SECOND),
        end: Timestamp::from_micros(clock),
        sustained: s % 2 == 0,
        tags: s.rem_euclid(1 << 20) as u64,
        confidence: s.rem_euclid(101) as f64 / 100.0,
        workload: (s % 3 != 0).then_some(3),
        version: 1,
        top: vec![("cargo.exe".into(), 0.5), ("rustc.exe".into(), 0.25)],
    }
}

/// The session queued before the frame of group 1 at `clock`.
fn timeline_session(clock: i64) -> SessionRow {
    let s = clock / SECOND;
    SessionRow {
        workload: 3,
        start: Timestamp::from_micros(clock - 500 * SECOND),
        end: Timestamp::from_micros(clock),
        seconds: 480,
        version: 1,
        states: vec![(2, 400), (3, 80)],
        limiters: vec![(0x10, "cpu/pkg0".into(), s.rem_euclid(400) as u32)],
        peaks: vec![(0x10, "cpu/pkg0".into(), 0.75)],
        means: vec![(0x10, "cpu/pkg0".into(), 0.625, 400)],
        top: vec![("cargo.exe".into(), 0.5)],
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
    }
}

/// The stored episodes and sessions are exactly those of the stored ticks of group 1.
fn verify_labels(w: &crate::writer::Writer, data: &Stored) -> Result<(), String> {
    let all = (
        Timestamp::from_micros(i64::MIN),
        Timestamp::from_micros(i64::MAX),
    );
    let ticks: Vec<i64> = data
        .get(&G1)
        .map_or(Vec::new(), |t| t.iter().map(|(t, _)| t.micros()).collect());
    let mut stored = episodes(w.connection(), all.0, all.1).map_err(|e| e.to_string())?;
    stored.rows.sort_by_key(|e| e.end);
    let expected: Vec<EpisodeRow> = ticks
        .iter()
        .filter(|c| has_episode(**c))
        .map(|c| timeline_episode(*c))
        .collect();
    if stored.rows != expected || !stored.corrupt.is_empty() {
        return Err(format!(
            "{} episodes stored, {} expected from the ticks of group 1",
            stored.rows.len(),
            expected.len()
        ));
    }
    let mut stored = sessions(w.connection(), all.0, all.1).map_err(|e| e.to_string())?;
    stored.rows.sort_by_key(|s| s.end);
    let expected: Vec<SessionRow> = ticks
        .iter()
        .filter(|c| has_session(**c))
        .map(|c| timeline_session(*c))
        .collect();
    if stored.rows != expected || !stored.corrupt.is_empty() {
        return Err(format!(
            "{} sessions stored, {} expected from the ticks of group 1",
            stored.rows.len(),
            expected.len()
        ));
    }
    Ok(())
}

/// BC-2500 (FLAKY-LOAD): a frame in a later block seals the ticks of the block before it, staged or not. The episode
/// and the session queued with such a tick commit with the seal, so a writer killed right after it (here: dropped
/// without a flush) keeps them with their tick. Before the fix they stayed pending and were lost: the kill harness
/// found it once in 200 kills under load ("56 episodes stored, 57 expected").
#[test]
fn a_seal_keeps_the_labels_queued_with_the_ticks_it_seals() {
    let dir = TestDir::new("seal-labels");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    // A whole tenth minute, ten minutes before the end of its 4 h block: an episode and a session.
    let t = BASE + 3 * HOUR + 50 * 60 * SECOND;
    assert!(has_episode(t) && has_session(t));
    assert!(w.record_episode(timeline_episode(t)));
    assert!(w.record_session(timeline_session(t)));
    let accept = |w: &mut crate::writer::Writer, clock: i64| {
        w.accept_with_processes(&timeline_frame(G1, clock, &series[&G1]), None)
            .expect("accept")
    };
    assert!(accept(&mut w, t));
    // The first tick of the next block seals the block of `t` (its tick was never staged: 1 s of 5 s); the labels
    // are pending, so both ticks are staged first.
    assert!(accept(&mut w, BASE + 4 * HOUR + SECOND));
    drop(w);
    let (w, _) = fixture(dir.path(), StagePolicy::default());
    let data = stored(&w);
    assert_eq!(
        data.get(&G1).map(Vec::len),
        Some(2),
        "the sealed tick and the staged one are stored"
    );
    assert_eq!(verify_labels(&w, &data), Ok(()));
}

/// A stored process row keyed by its instance: (PID, CreateTime) and the quantized values.
type KeyedRow = (i64, i64, Option<i64>, i64, i64, Option<i64>, Option<i64>);

fn expected_rows(clock: i64) -> (crate::procs::ProcOther, Vec<KeyedRow>) {
    let section = timeline_section(clock);
    let rows = section
        .data
        .rows
        .iter()
        .map(|r| {
            let q = quantize_row(r, 0);
            (
                r.pid as i64,
                r.create_time,
                q.cpu_time,
                q.working_set,
                q.private_bytes,
                q.io_read,
                q.io_write,
            )
        })
        .collect();
    (quantize_other(&section.data.other), rows)
}

/// Checks the stored process data against the timeline and the stored ticks of group 1.
fn verify_procs(w: &crate::writer::Writer, data: &Stored) -> Result<(), String> {
    let conn = w.connection();
    let read = read_procs(
        conn,
        Some(w.block()),
        Timestamp::from_micros(i64::MIN),
        Timestamp::from_micros(i64::MAX),
    )
    .map_err(|e| e.to_string())?;
    if !read.corrupt.is_empty() {
        return Err(format!("corrupt process blocks: {:?}", read.corrupt));
    }
    let ticks: Vec<Timestamp> = data
        .get(&G1)
        .map_or(Vec::new(), |t| t.iter().map(|(t, _)| *t).collect());
    let proc_ticks: Vec<Timestamp> = read.ticks.iter().map(|(_, t)| t.tick).collect();
    if proc_ticks != ticks || read.ticks.iter().any(|(g, _)| *g != G1) {
        return Err(format!(
            "process ticks differ from the ticks of group 1 ({} against {})",
            proc_ticks.len(),
            ticks.len()
        ));
    }
    let ids = read
        .ticks
        .iter()
        .flat_map(|(_, t)| t.rows.iter().map(|r| r.instance));
    let known = instances(conn, ids).map_err(|e| e.to_string())?;
    let mut spans: BTreeMap<i64, (Timestamp, Timestamp)> = BTreeMap::new();
    for (_, t) in &read.ticks {
        let ProcTick {
            tick, other, rows, ..
        } = t;
        let mut keyed: Vec<KeyedRow> = Vec::with_capacity(rows.len());
        for r in rows {
            let i = known.get(&r.instance).ok_or_else(|| {
                format!(
                    "row of unknown instance {} at {}",
                    r.instance,
                    tick.micros()
                )
            })?;
            keyed.push((
                i.pid,
                i.create_time,
                r.cpu_time,
                r.working_set,
                r.private_bytes,
                r.io_read,
                r.io_write,
            ));
            spans
                .entry(r.instance)
                .and_modify(|(_, last)| *last = *tick)
                .or_insert((*tick, *tick));
        }
        keyed.sort_unstable();
        if (*other, keyed) != expected_rows(tick.micros()) {
            return Err(format!("wrong process rows at {}", tick.micros()));
        }
    }
    let stored: i64 = conn
        .query_row("SELECT count(*) FROM proc_instance", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if stored != known.len() as i64 {
        return Err(format!(
            "{stored} instances stored, {} named by rows",
            known.len()
        ));
    }
    for (id, (first, last)) in spans {
        let i = &known[&id];
        if (i.first_ts, i.last_ts) != (first, last) {
            return Err(format!(
                "instance {id}: span {:?} instead of {:?}",
                (i.first_ts, i.last_ts),
                (first, last)
            ));
        }
        let parent = i
            .parent
            .and_then(|p| known.get(&p))
            .map(|p| (p.pid, p.create_time));
        let wanted = (i.pid != 100).then_some((100, i.create_time - (i.pid - 100)));
        if parent != wanted {
            return Err(format!(
                "instance {id}: parent {parent:?} instead of {wanted:?}"
            ));
        }
    }
    Ok(())
}

fn last_ticks(data: &Stored) -> BTreeMap<GroupId, i64> {
    data.iter()
        .filter_map(|(g, ticks)| Some((*g, ticks.last()?.0.micros())))
        .collect()
}

/// The child process: continues the timeline after what the database holds, acknowledging flushes.
#[test]
fn recovery_child() {
    let Ok(dir) = std::env::var(CHILD_DIR) else {
        return; // Only a recovery test runs this as its child.
    };
    let policy = StagePolicy::default();
    let (w, series) = fixture(Path::new(&dir), policy);
    let last = last_ticks(&stored(&w));
    // No maintenance: the timeline seals its blocks itself (a clock far from it would seal everything).
    let config = ThreadConfig {
        capacity: 64,
        maintenance_every: None,
        ..ThreadConfig::new(Arc::new(ManualClock::new(Timestamp::from_micros(0))))
    };
    let handle = writer_thread::spawn(w, config).expect("spawn");
    let sender = handle.sender();
    let mut out = std::io::stdout().lock();
    // Clocks every group already holds are skipped, so each run writes new data from its first step.
    let stored_until = [G1, G2]
        .iter()
        .map(|g| last.get(g).copied().unwrap_or(i64::MIN))
        .min()
        .unwrap_or(i64::MIN);
    let fresh = timeline().skip_while(|c| *c <= stored_until);
    for (step, clock) in fresh.take(CHILD_STEPS).enumerate() {
        for group in [G1, G2] {
            if in_group(group, clock) && last.get(&group).is_none_or(|l| clock > *l) {
                if group == G1 {
                    if has_episode(clock) {
                        sender.episode(timeline_episode(clock)).expect("episode");
                    }
                    if has_session(clock) {
                        sender.session(timeline_session(clock)).expect("session");
                    }
                    handle
                        .send_processes(timeline_section(clock))
                        .expect("send processes");
                }
                handle
                    .send(timeline_frame(group, clock, &series[&group]))
                    .expect("send");
            }
        }
        if step % 7 == 6 {
            handle.flush().expect("flush");
            writeln!(out, "ACK {clock}").expect("ack");
            out.flush().expect("ack");
        }
    }
    handle.shutdown().expect("shutdown");
}

/// How a child run ends.
enum Stop {
    /// Kill after this many acknowledgements and a short random spin.
    Kill { acks: usize, spin: u64 },
    /// Wait for the armed failpoint to stop the child.
    Failpoint(String),
}

/// Runs one child; returns the last acknowledged clock and the child's exit code.
fn run_child(dir: &Path, stop: &Stop) -> (Option<i64>, Option<i32>) {
    let exe = std::env::current_exe().expect("test binary");
    let mut command = Command::new(exe);
    command
        .args([CHILD_TEST, "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD_DIR, dir)
        .env_remove(failpoint::ENV)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Stop::Failpoint(point) = stop {
        command.env(failpoint::ENV, point);
    }
    let mut child = command.spawn().expect("spawn the child");
    let stdout = child.stdout.take().expect("stdout");
    let (sender, acks) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Some(clock) = line
                .strip_prefix("ACK ")
                .and_then(|c| c.trim().parse::<i64>().ok())
            {
                let _ = sender.send(clock);
            }
        }
    });
    let mut last = None;
    if let Stop::Kill { acks: wanted, spin } = stop {
        for _ in 0..*wanted {
            match acks.recv() {
                Ok(clock) => last = Some(clock),
                Err(_) => break, // the child ended on its own
            }
        }
        for _ in 0..*spin {
            std::hint::spin_loop();
        }
        let _ = child.kill();
    }
    let status = child.wait().expect("wait for the child");
    reader.join().expect("reader thread");
    // Acknowledgements printed before the kill count too.
    if let Some(clock) = acks.try_iter().last() {
        last = Some(clock);
    }
    (last, status.code())
}

/// Reopens the database after a child run and checks every recovery property.
fn verify(dir: &Path, acked: Option<i64>) -> Result<Stored, String> {
    {
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).map_err(|e| e.to_string())?;
        let check: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if check != "ok" {
            return Err(format!("integrity_check: {check}"));
        }
    }
    let (w, series) = fixture(dir, StagePolicy::default());
    let data = stored(&w);
    if stored_spans(w.connection()) != spans_of(&data) {
        return Err("series.first_ts and last_ts differ from the committed samples".to_owned());
    }
    verify_procs(&w, &data)?;
    verify_labels(&w, &data)?;
    drop(w);
    for (group, ticks) in &data {
        let expected = timeline().filter(|c| in_group(*group, *c));
        for (i, ((t, samples), clock)) in ticks.iter().zip(expected).enumerate() {
            if t.micros() != clock {
                return Err(format!(
                    "group {}: tick {i} is {} instead of {clock} (lost or duplicated)",
                    group.0,
                    t.micros()
                ));
            }
            let values: BTreeMap<SeriesId, Option<i64>> =
                samples.iter().map(|(id, s)| (*id, s.value)).collect();
            let wanted: BTreeMap<SeriesId, Option<i64>> = series[group]
                .iter()
                .enumerate()
                .map(|(k, id)| (*id, Some(value(k, clock))))
                .collect();
            if values != wanted {
                return Err(format!("group {}: wrong values at {clock}", group.0));
            }
        }
    }
    if let Some(acked) = acked {
        for group in [G1, G2] {
            let needed = timeline()
                .take_while(|c| *c <= acked)
                .filter(|c| in_group(group, *c))
                .count();
            let have = data.get(&group).map_or(0, Vec::len);
            if have < needed {
                return Err(format!(
                    "group {}: {have} ticks stored, {needed} acknowledged (up to {acked})",
                    group.0
                ));
            }
        }
    }
    let (w, _) = fixture(dir, StagePolicy::default());
    if stored(&w) != data {
        return Err("a second restart changed the data".to_owned());
    }
    Ok(data)
}

fn base_seed() -> u64 {
    std::env::var("PERFY_TEST_SEED")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0x4b49_4c4c)
}

/// Kills the child `iterations` times at seeded random points on one database.
fn kill_harness(label: &str, iterations: usize) {
    let seed = base_seed();
    let mut rng = Rng::new(seed);
    let dir = TestDir::new(label);
    let mut max_acked: Option<i64> = None;
    for iteration in 0..iterations {
        let stop = Stop::Kill {
            acks: rng.below(25) as usize,
            spin: rng.below(200_000),
        };
        let (acked, _) = run_child(dir.path(), &stop);
        max_acked = max_acked.max(acked);
        if let Err(message) = verify(dir.path(), max_acked) {
            panic!("{message}\nat iteration {iteration}; replay: PERFY_TEST_SEED={seed}");
        }
    }
    let data = verify(dir.path(), max_acked).expect("final check");
    assert!(
        data.get(&G1).is_some_and(|t| !t.is_empty()),
        "the children stored data (seed {seed})"
    );
}

#[test]
fn killed_writers_keep_every_acknowledged_sample_exactly_once() {
    kill_harness("kill-default", 20);
}

#[test]
fn slow_kill_harness_200_iterations() {
    kill_harness("kill-slow", 200);
}

/// Each failpoint stops the child mid-write; recovery keeps every acknowledged sample exactly once, and a
/// later run continues from the recovered state.
#[test]
fn every_failpoint_recovers_without_loss_or_duplicates() {
    let mut rng = Rng::new(base_seed());
    for point in failpoint::WRITE_PATH {
        let dir = TestDir::new("failpoint");
        let at = 1 + rng.below(4);
        let (acked, code) = run_child(dir.path(), &Stop::Failpoint(format!("{point}@{at}")));
        assert_eq!(code, Some(failpoint::EXIT_CODE), "{point}@{at} fired");
        let before = verify(dir.path(), acked).unwrap_or_else(|e| panic!("{point}@{at}: {e}"));
        let (acked_again, _) = run_child(dir.path(), &Stop::Kill { acks: 3, spin: 0 });
        let after = verify(dir.path(), acked_again.max(acked))
            .unwrap_or_else(|e| panic!("{point}@{at}, second run: {e}"));
        assert!(
            after[&G1].len() >= before.get(&G1).map_or(0, Vec::len),
            "{point}: the second run continues"
        );
    }
}
