//! Process rows in traces (format version 2, GPU use from version 3): the processes record before its frame,
//! its rules on both sides, the streaming reader's entries, and version 1 and 2 traces that still read.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use fixtures::*;
use perfy_model::process::{Activity, MAX_ROWS, ProcessSection};
use perfy_replay::replay::ReplaySource;
use perfy_replay::trace::*;
use perfy_wire::codec::DecodeError;

fn decode_error(bytes: &[u8]) -> DecodeError {
    match Trace::from_bytes(bytes) {
        Err(TraceError::Decode { error, .. }) => error,
        other => panic!("expected a decode error, got {other:?}"),
    }
}

fn invalid(bytes: &[u8]) -> &'static str {
    match decode_error(bytes) {
        DecodeError::Invalid(what) => what,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

fn writer_refuses(trace: &Trace) -> String {
    match trace.to_bytes() {
        Err(TraceError::Encode(e)) => e.to_string(),
        other => panic!("expected an encode error, got {other:?}"),
    }
}

/// The file of [`with_processes`] built record by record, with `edit` applied to the record list
/// (header first, end record last).
fn raw_with(edit: impl FnOnce(&mut Vec<Vec<u8>>)) -> Vec<u8> {
    let t = with_processes();
    let mut payloads = vec![raw_header(FORMAT_VERSION, &t.header)];
    for f in &t.frames {
        if let Some(s) = t
            .processes
            .iter()
            .find(|s| (s.group, s.tick) == (f.group, f.tick))
        {
            payloads.push(raw_processes(s));
        }
        payloads.push(raw_frame(f));
    }
    payloads.push(raw_end(t.frames.len() as u64));
    edit(&mut payloads);
    raw_file(&payloads)
}

#[test]
fn process_rows_round_trip_with_their_frames() {
    let t = with_processes();
    let bytes = t.to_bytes().expect("encodes");
    assert_eq!(bytes, raw_with(|_| {}), "the writer follows the layout");
    assert_eq!(Trace::from_bytes(&bytes).expect("decodes"), t);
}

#[test]
fn the_streaming_reader_gives_each_frame_with_its_process_rows() {
    let t = with_processes();
    let bytes = t.to_bytes().expect("encodes");
    let mut reader = TraceReader::new(&bytes[..]).expect("header");
    assert_eq!(reader.version(), FORMAT_VERSION);
    let mut entries = Vec::new();
    while let Some(e) = reader.next_entry().expect("entry") {
        entries.push(e);
    }
    let with_rows: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.processes.is_some())
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        with_rows,
        [0, 2],
        "frames 0 and 2 are the 1 s frames at 0 s and 1 s"
    );
    assert_eq!(entries[0].processes.as_ref(), Some(&t.processes[0]));
    let frames: Vec<_> = TraceReader::new(&bytes[..])
        .expect("header")
        .map(|f| f.expect("frame"))
        .collect();
    assert_eq!(frames, t.frames, "next_frame skips the process rows");
}

#[test]
fn replay_ticks_carry_the_process_rows() {
    let t = with_processes();
    let ticks: Vec<_> = ReplaySource::from_trace(&t)
        .expect("replay")
        .map(|tick| tick.expect("tick"))
        .collect();
    let rows: Vec<usize> = ticks.iter().map(|tick| tick.processes.len()).collect();
    assert_eq!(rows, [1, 1, 0]);
    assert_eq!(ticks[1].processes[0].activity, Activity::Active);
}

#[test]
fn version_1_traces_still_read_and_refuse_processes_records() {
    let t = small();
    let v1 = raw_trace_v1(&t.header, &t.frames);
    let reader = TraceReader::new(&v1[..]).expect("header");
    assert_eq!(reader.version(), 1);
    assert_eq!(Trace::from_bytes(&v1).expect("decodes"), t);
    let mut with_rows = raw_trace_version(1, &t.header, &t.frames, &with_processes().processes);
    assert!(matches!(
        decode_error(&with_rows),
        DecodeError::UnknownTag { tag: 4, .. }
    ));
    with_rows[VERSION_OFFSET] = 2;
    assert!(
        Trace::from_bytes(&with_rows).is_ok(),
        "the same records as version 2"
    );
}

#[test]
fn unknown_record_tags_are_refused_in_version_2() {
    let bytes = raw_with(|p| p.insert(1, vec![0x05, 0x00]));
    assert!(matches!(
        decode_error(&bytes),
        DecodeError::UnknownTag { tag: 5, .. }
    ));
}

#[test]
fn a_processes_record_must_come_just_before_its_frame() {
    let t = with_processes();
    // The section of tick 0 placed before the frame of tick 2.
    let misplaced = raw_with(|p| {
        let section = p.remove(1);
        p.insert(5, section);
    });
    assert_eq!(
        invalid(&misplaced),
        "processes record not followed by the frame of its group and tick"
    );
    // Before the 30 s frame of the same tick: another group.
    let other_group = raw_with(|p| p.swap(2, 3));
    assert_eq!(
        invalid(&other_group),
        "processes record not followed by the frame of its group and tick"
    );
    let twice = raw_with(|p| {
        let copy = p[1].clone();
        p.insert(1, copy);
    });
    assert_eq!(invalid(&twice), "two processes records for one frame");
    let dangling = raw_with(|p| {
        let end = p.len() - 1;
        p.insert(end, raw_processes(&section(1, at(3), vec![])));
    });
    assert_eq!(invalid(&dangling), "processes record without its frame");

    let mut writer_side = t.clone();
    writer_side.processes.swap(0, 1);
    assert!(writer_refuses(&writer_side).contains("without a frame"));
    let mut no_frame = t.clone();
    no_frame.processes.push(section(1, at(9), vec![]));
    assert!(writer_refuses(&no_frame).contains("without a frame"));
}

#[test]
fn rows_are_bounded_and_instances_unique_on_both_sides() {
    let many = section(
        1,
        at(0),
        (0..=MAX_ROWS as u64)
            .map(|pid| process_row(pid, 1, "a.exe"))
            .collect(),
    );
    let bytes = raw_with(|p| p[1] = raw_processes(&many));
    assert!(matches!(decode_error(&bytes), DecodeError::TooLarge { .. }));
    let mut t = with_processes();
    t.processes[0] = many;
    assert!(writer_refuses(&t).contains("MAX_ROWS"));

    let twice = section(
        1,
        at(0),
        vec![process_row(7, 1, "a.exe"), process_row(7, 1, "b.exe")],
    );
    let bytes = raw_with(|p| p[1] = raw_processes(&twice));
    assert_eq!(
        invalid(&bytes),
        "a process instance appears twice in one tick"
    );
    let mut t = with_processes();
    t.processes[0] = twice;
    assert!(writer_refuses(&t).contains("twice"));

    let reused_pid = section(
        1,
        at(0),
        vec![process_row(7, 1, "a.exe"), process_row(7, 2, "a.exe")],
    );
    let mut t = with_processes();
    t.processes[0] = reused_pid;
    let bytes = t.to_bytes().expect("a reused PID is another instance");
    assert_eq!(Trace::from_bytes(&bytes).expect("decodes"), t);
}

#[test]
fn image_names_are_names_never_paths() {
    for image in [r"C:\Windows\explorer.exe", "bin/sh", "a\u{7}.exe", "a\nb"] {
        let s = section(1, at(0), vec![process_row(9, 1, image)]);
        let bytes = raw_with(|p| p[1] = raw_processes(&s));
        assert_eq!(
            invalid(&bytes),
            "process image name with a control character or a path separator",
            "{image:?}"
        );
        let mut t = with_processes();
        t.processes[0] = s;
        assert!(writer_refuses(&t).contains("path separator"), "{image:?}");
    }
    assert!(is_image_name(""));
    assert!(is_image_name(&"é".repeat(MAX_IMAGE_BYTES / 2)));
    let long = "x".repeat(MAX_IMAGE_BYTES + 1);
    assert!(!is_image_name(&long));
    let s = section(1, at(0), vec![process_row(9, 1, &long)]);
    let bytes = raw_with(|p| p[1] = raw_processes(&s));
    assert!(matches!(decode_error(&bytes), DecodeError::TooLarge { .. }));
}

#[test]
fn unknown_activity_codes_are_refused() {
    let bytes = raw_with(|p| {
        // Tag, group 1, tick: the activity byte follows.
        let tick = perfy_wire::codec::to_bytes(&at(0)).expect("tick").len();
        let at_activity = 1 + 1 + tick;
        assert_eq!(p[1][at_activity], 0, "activity Unknown");
        p[1][at_activity] = 3;
    });
    assert!(matches!(
        decode_error(&bytes),
        DecodeError::UnknownTag { tag: 3, .. }
    ));
}

#[test]
fn a_full_section_of_maximal_image_names_fits_in_a_record() {
    let rows = (0..MAX_ROWS as u64)
        .map(|pid| {
            let mut r = process_row(u64::MAX - pid, i64::MIN, &"é".repeat(MAX_IMAGE_BYTES / 2));
            r.cpu_time = Some(i64::MIN);
            r.max_thread_busy = Some(f64::MAX);
            r
        })
        .collect();
    let mut t = with_processes();
    t.processes[0] = section(1, at(0), rows);
    let bytes = t.to_bytes().expect("a full section encodes");
    assert_eq!(Trace::from_bytes(&bytes).expect("decodes"), t);
}

#[test]
fn entry_len_is_what_the_writer_adds() {
    let t = with_processes();
    let mut w = TraceWriter::new(Vec::new(), &t.header).expect("header");
    for f in &t.frames {
        let s: Option<&ProcessSection> = t
            .processes
            .iter()
            .find(|s| (s.group, s.tick) == (f.group, f.tick));
        let before = w.bytes_written();
        w.write_entry(f, s).expect("entry");
        assert_eq!(w.bytes_written() - before, entry_len(f, s));
    }
    let total = w.bytes_written() + w.end_record_bytes();
    assert_eq!(w.frames(), t.frames.len() as u64);
    let bytes = w.finish().expect("finish");
    assert_eq!(bytes.len() as u64, total);
}

#[test]
fn gpu_use_round_trips_and_version_2_rows_have_none() {
    let t = with_gpu();
    let bytes = t.to_bytes().expect("encodes");
    assert_eq!(Trace::from_bytes(&bytes).expect("decodes"), t);
    let v2 = raw_trace_version(2, &t.header, &t.frames, &t.processes);
    let read = Trace::from_bytes(&v2).expect("a version 2 file");
    assert!(
        read.processes
            .iter()
            .flat_map(|s| &s.data.rows)
            .all(|r| r.gpu.is_none()),
        "version 2 rows carry no GPU field"
    );
}

#[test]
fn gpu_use_outside_0_to_1_and_unknown_markers_are_refused() {
    let mut t = with_gpu();
    t.processes[0].data.rows[0]
        .gpu
        .as_mut()
        .expect("gpu")
        .util_3d = 1.5;
    assert!(writer_refuses(&t).contains("GPU"));
    let bytes = raw_trace_version(FORMAT_VERSION, &t.header, &t.frames, &t.processes);
    assert_eq!(invalid(&bytes), "process GPU use outside 0 to 1");
    let mut t = with_gpu();
    t.processes[0].data.rows[0]
        .gpu
        .as_mut()
        .expect("gpu")
        .util_compute = -0.25;
    let bytes = raw_trace_version(FORMAT_VERSION, &t.header, &t.frames, &t.processes);
    assert_eq!(invalid(&bytes), "process GPU use outside 0 to 1");
    // The absent marker 0 of the one row of the second section turned into 2: version 3 inserts it after the
    // row, so it is the one byte whose removal gives the version 2 layout (later versions add only after the
    // rows).
    let section = &with_processes().processes[1];
    let (v2, v3) = (
        raw_processes_version(section, 2),
        raw_processes_version(section, 3),
    );
    let at: Vec<usize> = (0..=v2.len())
        .filter(|&i| v3[..i] == v2[..i] && v3[i + 1..] == v2[i..])
        .collect();
    assert_eq!(at.len(), 1, "one insertion point");
    let current = raw_processes(section);
    let bytes = raw_with(|p| {
        let record = p.iter_mut().find(|r| **r == current).expect("the record");
        assert_eq!(record[at[0]], 0);
        record[at[0]] = 2;
    });
    assert!(matches!(
        decode_error(&bytes),
        DecodeError::UnknownTag { tag: 2, .. }
    ));
}

#[test]
fn the_foreground_round_trips_and_must_name_a_row() {
    let t = with_foreground();
    let bytes = t.to_bytes().expect("encodes");
    assert_eq!(Trace::from_bytes(&bytes).expect("decodes"), t);
    let v3 = raw_trace_version(3, &t.header, &t.frames, &t.processes);
    let read = Trace::from_bytes(&v3).expect("a version 3 file");
    assert_eq!(
        read.processes[0].data.foreground, None,
        "version 3 has none"
    );
    let mut stray = with_foreground();
    stray.processes[0].data.foreground = Some((424_242, 1));
    assert!(writer_refuses(&stray).contains("foreground"));
    let bytes = raw_trace_version(
        FORMAT_VERSION,
        &stray.header,
        &stray.frames,
        &stray.processes,
    );
    assert_eq!(
        invalid(&bytes),
        "the foreground is not one of the process rows"
    );
}
