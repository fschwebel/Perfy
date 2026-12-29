//! Writer tests of process sections: idle thinning, sections that do not match their frame, rows outside the
//! store's range, and the stored quantized values.

use super::*;
use crate::proc_query::read_procs;
use crate::testutil::{BASE, SECOND, fixture, frame, no_flush, proc_section, ts};
use perfy_model::process::Activity;
use perfy_testkit::TestDir;

const G1: GroupId = GroupId(1);

fn stored_ticks(w: &Writer) -> Vec<i64> {
    read_procs(w.connection(), Some(w.block()), ts(i64::MIN), ts(i64::MAX))
        .expect("read")
        .ticks
        .iter()
        .map(|(_, t)| (t.tick.micros() - BASE) / SECOND)
        .collect()
}

/// IDLE sections are stored on the 10 s grid only; ACTIVE and Unknown ones every second.
#[test]
fn idle_sections_are_thinned_to_the_10_s_grid() {
    let dir = TestDir::new("writer-procs-thin");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    for i in 0..40 {
        let tick = BASE + i * SECOND;
        let mut section = proc_section(G1, tick, &[(7, 1, 4, "svchost.exe", 0, 1 << 20, 0)]);
        section.activity = match i {
            0..10 => Activity::Active,
            10..30 => Activity::Idle,
            _ => Activity::Unknown,
        };
        let f = frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
        assert!(w.accept_with_processes(&f, Some(&section)).expect("accept"));
    }
    let mut expected: Vec<i64> = (0..10).collect();
    expected.extend([10, 20]);
    expected.extend(30..40);
    assert_eq!(stored_ticks(&w), expected);
    assert_eq!(w.proc_stats().thinned_sections, 18);
    assert_eq!(w.proc_stats().sections, 22);
    // Every frame is stored whatever the hint.
    assert_eq!(
        w.block()
            .tick_range(G1)
            .map(|(a, b)| (b.micros() - a.micros()) / SECOND),
        Some(39)
    );
}

/// A section for another tick or group is dropped, the frame is kept; a refused frame drops its section.
#[test]
fn sections_that_do_not_match_their_frame_are_dropped() {
    let dir = TestDir::new("writer-procs-mismatch");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let rows = [(7, 1, 4, "svchost.exe", 0, 1 << 20, 0)];
    let f = |t: i64| frame(G1, t, &[(s, Some(1.0), SampleFlags::NONE)]);
    assert!(
        w.accept_with_processes(&f(BASE), Some(&proc_section(G1, BASE + SECOND, &rows)))
            .expect("accept")
    );
    assert!(
        w.accept_with_processes(
            &f(BASE + SECOND),
            Some(&proc_section(GroupId(3), BASE + SECOND, &rows))
        )
        .expect("accept")
    );
    assert!(
        !w.accept_with_processes(&f(BASE), Some(&proc_section(G1, BASE, &rows)))
            .expect("refused frame")
    );
    assert!(stored_ticks(&w).is_empty());
    assert_eq!(w.proc_stats().dropped_sections, 3);
    assert_eq!(
        w.block().tick_range(G1).map(|(_, b)| b),
        Some(ts(BASE + SECOND))
    );
}

/// Values are quantized at the resolution table, and a PID outside the store's range goes to "other".
#[test]
fn rows_are_quantized_and_out_of_range_pids_go_to_other() {
    let dir = TestDir::new("writer-procs-values");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let mut section = proc_section(
        G1,
        BASE,
        &[
            (7, 1, 4, "svchost.exe", 156_250, (3 << 20) + 600_000, 1536),
            (u64::MAX, 1, 4, "odd.exe", 10, 5 << 20, 0),
        ],
    );
    section.data.other.private_bytes = 1 << 30;
    let f = frame(G1, BASE, &[(s, Some(1.0), SampleFlags::NONE)]);
    assert!(w.accept_with_processes(&f, Some(&section)).expect("accept"));
    let read =
        read_procs(w.connection(), Some(w.block()), ts(BASE), ts(BASE + SECOND)).expect("read");
    let (_, t) = &read.ticks[0];
    assert_eq!(t.rows.len(), 1);
    assert_eq!(
        (
            t.rows[0].cpu_time,
            t.rows[0].private_bytes,
            t.rows[0].io_read,
            t.rows[0].io_write
        ),
        (Some(156_250), 4, Some(2), None),
        "3.57 MiB rounds to 4, 1.5 KiB to 2"
    );
    assert_eq!(
        t.other,
        crate::procs::ProcOther {
            processes: 101,
            cpu_time: 10,
            private_bytes: 1024 + 5,
            io_bytes: 0,
        }
    );
    assert_eq!(w.proc_stats().unstored_rows, 1);
}

/// GPU engine use and the foreground (M8.13) are stored with their tick, staged and sealed; a foreground whose
/// row goes to "other" is not stored.
#[test]
fn gpu_use_and_the_foreground_are_stored_staged_and_sealed() {
    let dir = TestDir::new("writer-procs-gpu");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let gpu = perfy_model::process::GpuUse {
        util_3d: 0.6254,
        util_compute: 0.0,
        util_video_codec: 0.05,
    };
    for i in 0..3 {
        let tick = BASE + i * SECOND;
        let mut section = proc_section(
            G1,
            tick,
            &[
                (7, 1, 4, "game.exe", 156_250, 1 << 30, 0),
                (9, 1, 4, "svchost.exe", 0, 1 << 20, 0),
                (u64::MAX, 1, 4, "odd.exe", 10, 5 << 20, 0),
            ],
        );
        section.data.rows[0].gpu = Some(gpu);
        section.data.foreground = Some(if i == 2 { (u64::MAX, 1) } else { (7, 1) });
        let f = frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
        assert!(w.accept_with_processes(&f, Some(&section)).expect("accept"));
    }
    let check = |w: &Writer, what: &str| {
        let read = read_procs(
            w.connection(),
            Some(w.block()),
            ts(BASE),
            ts(BASE + 3 * SECOND),
        )
        .expect("read");
        let ticks: Vec<&crate::procs::ProcTick> = read.ticks.iter().map(|(_, t)| t).collect();
        assert_eq!(ticks.len(), 3, "{what}");
        let game = ticks[0]
            .rows
            .iter()
            .find(|r| r.gpu.is_some())
            .expect("game row");
        assert_eq!(game.gpu, Some([625, 0, 50]), "{what}");
        assert_eq!(ticks[0].foreground, Some(game.instance), "{what}");
        assert_eq!(ticks[1].foreground, Some(game.instance), "{what}");
        assert_eq!(ticks[2].foreground, None, "{what}: its row went to other");
        let svchost = ticks[0]
            .rows
            .iter()
            .find(|r| r.instance != game.instance)
            .expect("svchost");
        assert_eq!(svchost.gpu, None, "{what}");
    };
    check(&w, "open block");
    w.stage().expect("stage");
    let blob: Vec<u8> = w
        .connection()
        .query_row("SELECT data FROM stage ORDER BY id DESC LIMIT 1", [], |r| {
            r.get(0)
        })
        .expect("stage row");
    let staged = crate::stage::decode_stage(&blob).expect("decode");
    let procs = &staged.iter().find(|g| g.group == G1).expect("group").procs;
    assert_eq!(procs.len(), 3);
    assert!(procs[0].foreground.is_some() && procs[2].foreground.is_none());
    assert!(procs[0].rows.iter().any(|r| r.gpu == Some([625, 0, 50])));
    w.seal_due(ts(BASE + 86_400 * SECOND)).expect("seal");
    check(&w, "sealed");
}

/// CR-R5-F01 (BC-152): a packed process segment that no longer decodes fails the seal; nothing is committed
/// and the stage rows that hold those ticks stay (before the fix, the segment read as empty and the block was
/// sealed without its ticks, then their stage rows were deleted).
#[test]
fn a_packed_segment_that_does_not_decode_fails_the_seal_and_keeps_the_stage_rows() {
    use crate::testutil::HOUR;
    let dir = TestDir::new("writer-procs-corrupt-segment");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let boundary = BASE + 4 * HOUR;
    let rows = [(7, 1, 4, "svchost.exe", 0, 1 << 20, 0)];
    let accept = |w: &mut Writer, tick: i64| {
        let f = frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
        w.accept_with_processes(&f, Some(&proc_section(G1, tick, &rows)))
    };
    for i in -100..0 {
        assert!(accept(&mut w, boundary + i * SECOND).expect("accept"));
    }
    let count = |w: &Writer, table: &str| -> i64 {
        w.connection()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .expect("count")
    };
    let stage_rows = count(&w, "stage");
    assert!(stage_rows > 0);
    assert!(
        w.block_mut().corrupt_packed_procs(G1),
        "a segment is packed"
    );
    // S-F06: the frame that starts the next block is kept in memory, and the failed seal starts an episode of
    // failing commits, retried with a back-off; a seal asked directly reports the decode error.
    assert!(accept(&mut w, boundary).expect("accept"));
    assert!(
        w.commit_failure().is_some_and(|f| !f.disk_full),
        "{:?}",
        w.commit_failure()
    );
    let sealed = w.seal_due(ts(boundary + SECOND));
    assert!(
        matches!(
            sealed,
            Err(WriterError::Procs(crate::procs::ProcBlockError::Decode(_)))
        ),
        "{sealed:?}"
    );
    assert_eq!(count(&w, "stage"), stage_rows, "the stage rows stay");
    assert_eq!(
        (count(&w, "proc_block"), count(&w, "raw_ticks")),
        (0, 0),
        "nothing is sealed"
    );
}

/// Item 635 (review intern-1, BC-3804): the stored `last_ts` of an instance is a real (one flipped bit of its serial
/// type). A writer started on the store looks the instance up when a section lists it again: read with `get::<i64>`,
/// the real failed the lookup, and the whole frame (its samples too) was refused at every tick that listed the
/// process. The frame is now kept, and its commit writes `last_ts` as an integer again.
#[test]
fn an_instance_whose_stored_last_time_is_a_real_keeps_the_frames_that_list_it() {
    let dir = TestDir::new("writer-procs-real-last");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let row = (7, 1, 4, "svchost.exe", 0, 1 << 20, 0);
    let at = |tick: i64| {
        (
            frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]),
            proc_section(G1, tick, &[row]),
        )
    };
    let (f, section) = at(BASE);
    assert!(w.accept_with_processes(&f, Some(&section)).expect("accept"));
    w.stage().expect("stage");
    drop(w);
    let path = dir.join("perfy.db");
    let changed = crate::testutil::loosened(
        &path,
        "proc_instance",
        ("last_ts INTEGER NOT NULL", "last_ts INTEGER NOT NULL"),
        "UPDATE proc_instance SET last_ts = last_ts + 0.5",
    );
    assert_eq!(changed, 1);
    let mut w = Writer::resume(
        crate::db::open(&path, crate::db::Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    no_flush(&w);
    let (f, section) = at(BASE + SECOND);
    let kept = w
        .accept_with_processes(&f, Some(&section))
        .map_err(|e| e.to_string());
    w.stage().expect("stage");
    let last: (String, i64) = w
        .connection()
        .query_row(
            "SELECT typeof(last_ts), last_ts FROM proc_instance",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("last_ts");
    assert_eq!(
        (kept, last),
        (Ok(true), ("integer".to_owned(), BASE + SECOND))
    );
}

/// Item 635 (review 635-robustness-1, BC-3931): the `proc_instance_parent` entry of a committed instance holds 0
/// where its record holds its parent's id 1 (one flipped bit of the entry's serial type). A new instance of the
/// parent's pid, created between the parent and the child, adopts the child: the update of the indexed `parent`
/// failed with SQLITE_CORRUPT_INDEX, and with it every stage commit (the samples stayed in memory). The commit now goes
/// on: the damaged child keeps its parent, another child of the same parent is adopted.
#[test]
fn an_adoption_that_meets_a_damaged_parent_entry_leaves_the_commit_going() {
    let dir = TestDir::new("writer-procs-adopt-index");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    let at = |tick: i64, rows: &[crate::testutil::TestRow]| {
        (
            frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]),
            proc_section(G1, tick, rows),
        )
    };
    let (f, section) = at(
        BASE,
        &[
            (10, 20, 4, "cmd.exe", 0, 1 << 20, 0),
            (30, 50, 10, "rustc.exe", 0, 1 << 20, 0),
            (31, 51, 10, "rustc.exe", 0, 1 << 20, 0),
        ],
    );
    assert!(w.accept_with_processes(&f, Some(&section)).expect("accept"));
    w.stage().expect("stage");
    let child: i64 = w
        .connection()
        .query_row("SELECT id FROM proc_instance WHERE pid = 30", [], |r| {
            r.get(0)
        })
        .expect("child");
    drop(w);
    let path = dir.join("perfy.db");
    let flipped = crate::testutil::flip_serial_type(&path, "proc_instance_parent", child, 0);
    let mut w = Writer::resume(
        crate::db::open(&path, crate::db::Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("resume");
    no_flush(&w);
    let (f, section) = at(BASE + SECOND, &[(10, 40, 4, "svchost.exe", 0, 1 << 20, 0)]);
    assert!(w.accept_with_processes(&f, Some(&section)).expect("accept"));
    let staged = w.stage().map(|_| ()).map_err(|e| e.to_string());
    let parents: Vec<(i64, i64)> = w
        .connection()
        .prepare(
            "SELECT c.pid, p.create_time FROM proc_instance c NOT INDEXED JOIN proc_instance p ON p.id = c.parent \
             ORDER BY c.pid",
        )
        .expect("prepare")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("parents");
    assert_eq!(
        (flipped, staged, parents),
        (9, Ok(()), vec![(30, 20), (31, 40)])
    );
}
