//! Behaviour of the trace writer and reader: round trips, every rule of the format, caps and streaming.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use fixtures::*;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_replay::trace::*;
use perfy_testkit::check;
use perfy_wire::codec::DecodeError;
use std::io::{self, Read};

fn decode_error(result: Result<Trace, TraceError>) -> DecodeError {
    match result {
        Err(TraceError::Decode { error, .. }) => error,
        other => panic!("expected a decode error, got {other:?}"),
    }
}

fn invalid(result: Result<Trace, TraceError>) -> &'static str {
    match decode_error(result) {
        DecodeError::Invalid(what) => what,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

fn refused_by_writer(result: Result<Vec<u8>, TraceError>) -> String {
    match result {
        Err(TraceError::Encode(e)) => e.to_string(),
        other => panic!("expected an encode error, got {other:?}"),
    }
}

#[test]
fn examples_round_trip() {
    for trace in [empty(), small()] {
        let bytes = trace.to_bytes().expect("encodes");
        assert_eq!(Trace::from_bytes(&bytes).expect("decodes"), trace);
    }
}

#[test]
fn generated_traces_round_trip_and_match_the_unchecked_encoding() {
    check("trace-round-trip", 10_000, |rng, _| {
        let trace = trace(rng);
        let bytes = trace.to_bytes().map_err(|e| format!("{e}: {trace:?}"))?;
        if bytes
            != raw_trace_version(
                FORMAT_VERSION,
                &trace.header,
                &trace.frames,
                &trace.processes,
            )
        {
            return Err(format!("writer output differs from the layout: {trace:?}"));
        }
        let back = Trace::from_bytes(&bytes).map_err(|e| format!("{e}: {trace:?}"))?;
        if back != trace {
            return Err(format!("round trip changed {trace:?} into {back:?}"));
        }
        Ok(())
    });
}

#[test]
fn input_without_the_magic_is_refused() {
    let mut bytes = small().to_bytes().expect("encodes");
    bytes[0] = b'X';
    assert!(matches!(
        Trace::from_bytes(&bytes),
        Err(TraceError::BadMagic)
    ));
    assert!(matches!(
        Trace::from_bytes(b"PERF"),
        Err(TraceError::BadMagic)
    ));
    assert!(matches!(Trace::from_bytes(b""), Err(TraceError::BadMagic)));
}

#[test]
fn unknown_format_versions_are_refused() {
    for version in [0, FORMAT_VERSION + 1, u16::MAX] {
        let bytes = raw_file(&[raw_header(version, &small().header), raw_end(0)]);
        assert!(
            matches!(
                Trace::from_bytes(&bytes),
                Err(TraceError::UnsupportedVersion(v)) if v == version
            ),
            "version {version}"
        );
    }
}

#[test]
fn every_truncation_is_refused() {
    let bytes = small().to_bytes().expect("encodes");
    for len in 0..bytes.len() {
        assert!(
            Trace::from_bytes(&bytes[..len]).is_err(),
            "a prefix of {len} bytes was accepted"
        );
    }
}

#[test]
fn a_missing_end_record_is_truncation() {
    let t = small();
    let mut payloads = vec![raw_header(1, &t.header)];
    payloads.extend(t.frames.iter().map(raw_frame));
    assert_eq!(
        decode_error(Trace::from_bytes(&raw_file(&payloads))),
        DecodeError::Truncated
    );
}

#[test]
fn bytes_after_the_end_record_are_refused() {
    let mut bytes = small().to_bytes().expect("encodes");
    bytes.push(0);
    assert_eq!(
        decode_error(Trace::from_bytes(&bytes)),
        DecodeError::TrailingBytes
    );
}

#[test]
fn trailing_bytes_inside_a_record_are_refused() {
    let t = small();
    let mut frame = raw_frame(&t.frames[0]);
    frame.push(0);
    let bytes = raw_file(&[raw_header(1, &t.header), frame, raw_end(1)]);
    assert_eq!(
        decode_error(Trace::from_bytes(&bytes)),
        DecodeError::TrailingBytes
    );
}

#[test]
fn end_record_count_must_match_the_frames() {
    let t = small();
    let bytes = raw_file(&[
        raw_header(1, &t.header),
        raw_frame(&t.frames[0]),
        raw_end(2),
    ]);
    assert_eq!(
        invalid(Trace::from_bytes(&bytes)),
        "end record frame count does not match"
    );
}

#[test]
fn unknown_record_tags_are_refused() {
    let t = small();
    let bytes = raw_file(&[raw_header(1, &t.header), vec![0x04, 0x00], raw_end(0)]);
    assert!(matches!(
        decode_error(Trace::from_bytes(&bytes)),
        DecodeError::UnknownTag { tag: 4, .. }
    ));
    let header_as_frame = raw_file(&[raw_header(1, &t.header), raw_header(1, &t.header)]);
    assert!(matches!(
        decode_error(Trace::from_bytes(&header_as_frame)),
        DecodeError::UnknownTag { tag: 1, .. }
    ));
    let frame_first = raw_file(&[raw_frame(&t.frames[0])]);
    assert!(matches!(
        decode_error(Trace::from_bytes(&frame_first)),
        DecodeError::UnknownTag { tag: 2, .. }
    ));
}

#[test]
fn frames_out_of_tick_order_are_refused_by_both_sides() {
    let t = small();
    let swapped = vec![t.frames[2].clone(), t.frames[0].clone()];
    assert_eq!(
        invalid(Trace::from_bytes(&raw_trace(&t.header, &swapped))),
        "frames not in strictly increasing (tick, group) order"
    );
    let writer = Trace {
        header: t.header.clone(),
        frames: swapped,
        processes: vec![],
    };
    assert!(refused_by_writer(writer.to_bytes()).contains("order"));
}

#[test]
fn groups_sharing_a_tick_must_come_in_id_order() {
    let t = small();
    let reversed = vec![t.frames[1].clone(), t.frames[0].clone()];
    assert_eq!(
        invalid(Trace::from_bytes(&raw_trace(&t.header, &reversed))),
        "frames not in strictly increasing (tick, group) order"
    );
}

#[test]
fn a_repeated_frame_is_refused() {
    let t = small();
    let repeated = vec![t.frames[0].clone(), t.frames[0].clone()];
    assert_eq!(
        invalid(Trace::from_bytes(&raw_trace(&t.header, &repeated))),
        "frames not in strictly increasing (tick, group) order"
    );
}

#[test]
fn off_grid_ticks_are_refused() {
    let t = small();
    let off = frame(2, at(1), &[]);
    assert_eq!(
        invalid(Trace::from_bytes(&raw_trace(&t.header, &[off]))),
        "frame tick is not on its group's grid"
    );
}

#[test]
fn frames_of_undeclared_groups_are_refused() {
    let t = small();
    let stray = frame(3, at(0), &[]);
    assert_eq!(
        invalid(Trace::from_bytes(&raw_trace(&t.header, &[stray]))),
        "frame of an undeclared group"
    );
}

#[test]
fn samples_must_belong_to_the_frames_group() {
    let t = small();
    let other_group = frame(1, at(0), &[(7, Some(1.0), SampleFlags::NONE)]);
    assert_eq!(
        invalid(Trace::from_bytes(&raw_trace(&t.header, &[other_group]))),
        "sample of a series outside the frame's group"
    );
    let undeclared = frame(1, at(0), &[(3, Some(1.0), SampleFlags::NONE)]);
    assert_eq!(
        invalid(Trace::from_bytes(&raw_trace(&t.header, &[undeclared]))),
        "sample of a series outside the frame's group"
    );
}

#[test]
fn header_rules_are_enforced_by_both_sides() {
    let base = small().header;
    let mut cases: Vec<(&str, TraceHeader)> = Vec::new();

    let mut h = base.clone();
    h.note = String::new();
    cases.push(("trace note is not 1-256 printable ASCII characters", h));
    let mut h = base.clone();
    h.note = "line\nbreak".into();
    cases.push(("trace note is not 1-256 printable ASCII characters", h));
    let mut h = base.clone();
    h.note = "température".into();
    cases.push(("trace note is not 1-256 printable ASCII characters", h));
    let mut h = base.clone();
    h.groups.reverse();
    cases.push(("group ids not strictly increasing", h));
    let mut h = base.clone();
    h.series.swap(0, 1);
    cases.push(("series ids not strictly increasing", h));
    let mut h = base.clone();
    h.series[2].group = GroupId(9);
    cases.push(("series in an undeclared group", h));
    let mut h = base.clone();
    h.series[1].desc = h.series[0].desc.clone();
    cases.push(("duplicate series key", h));

    for (expected, header) in cases {
        let bytes = raw_file(&[raw_header(1, &header), raw_end(0)]);
        assert_eq!(invalid(Trace::from_bytes(&bytes)), expected);
        let trace = Trace {
            header,
            frames: vec![],
            processes: vec![],
        };
        assert!(
            refused_by_writer(trace.to_bytes()).contains(expected),
            "{expected}"
        );
    }
}

#[test]
fn group_periods_are_limited_to_one_day() {
    assert!(TraceGroup::new(GroupId(1), 0).is_none());
    assert!(TraceGroup::new(GroupId(1), -1).is_none());
    assert!(TraceGroup::new(GroupId(1), MAX_PERIOD_US as i64 + 1).is_none());
    assert!(TraceGroup::new(GroupId(1), MAX_PERIOD_US as i64).is_some());

    // A raw header carrying a period of 0 (patched after the group id).
    let header = TraceHeader {
        groups: vec![group(5, 1)],
        series: vec![],
        ..small().header
    };
    let mut payload = raw_header(1, &header);
    let last = payload.len() - 2; // [.., group id 5, period 1, series count 0]
    assert_eq!(&payload[last - 1..], &[5, 1, 0]);
    payload[last] = 0;
    assert_eq!(
        invalid(Trace::from_bytes(&raw_file(&[payload, raw_end(0)]))),
        "group period outside 1 µs to 1 day"
    );
}

#[test]
fn record_lengths_above_the_caps_are_refused_before_reading() {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(
        decode_error(Trace::from_bytes(&bytes)),
        DecodeError::TooLarge { .. }
    ));

    let mut bytes = raw_file(&[raw_header(1, &small().header)]);
    bytes.extend_from_slice(&(MAX_FRAME_RECORD as u32 + 1).to_le_bytes());
    assert!(matches!(
        decode_error(Trace::from_bytes(&bytes)),
        DecodeError::TooLarge { .. }
    ));

    let mut bytes = raw_file(&[raw_header(1, &small().header)]);
    bytes.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        decode_error(Trace::from_bytes(&bytes)),
        DecodeError::Invalid("empty frame")
    );
}

#[test]
fn a_claimed_length_beyond_the_input_is_truncation() {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&(MAX_HEADER_RECORD as u32).to_le_bytes());
    bytes.extend_from_slice(&[0x01, 0x01]);
    assert_eq!(
        decode_error(Trace::from_bytes(&bytes)),
        DecodeError::Truncated
    );
}

#[test]
fn a_full_frame_fits_in_a_frame_record() {
    let n = perfy_wire::model::MAX_FRAME_SAMPLES as u32;
    let header = TraceHeader {
        origin: Origin::Synthetic,
        note: "full frame".into(),
        groups: vec![group(u16::MAX, SECOND)],
        series: (0..n)
            .map(|i| {
                let entity = EntityKey::cpu_logical(0, 0, 0, i as u16);
                series(
                    u32::MAX - n + i,
                    u16::MAX,
                    desc("cpu.busy", entity, "pdh-cpu", Unit::Ratio, 1e-3),
                )
            })
            .collect(),
    };
    let samples: Vec<(SeriesId, Sample)> = header
        .series
        .iter()
        .map(|s| {
            let sample = Sample {
                value: Some(f64::MIN),
                flags: SampleFlags::from_bits(0x3f).expect("bits"),
            };
            (s.id, sample)
        })
        .collect();
    let trace = Trace {
        header,
        frames: vec![GroupFrame {
            group: GroupId(u16::MAX),
            tick: Timestamp::from_secs(i64::MIN / 1_000_000),
            samples,
        }],
        processes: vec![],
    };
    let bytes = trace.to_bytes().expect("a full frame encodes");
    assert_eq!(Trace::from_bytes(&bytes).expect("decodes"), trace);
}

#[test]
fn a_full_catalogue_of_maximal_keys_fits_in_the_header_record() {
    let metric = format!("{}.{}", "m".repeat(47), "n".repeat(48));
    let source = "s".repeat(32);
    let groups: Vec<TraceGroup> = (0..MAX_GROUPS as u16)
        .map(|i| group(u16::MAX - 63 + i, MAX_PERIOD_US as i64))
        .collect();
    let series: Vec<TraceSeries> = (0..MAX_SERIES as u32)
        .map(|i| {
            let name = format!("{i:05}{}", "x".repeat(507 - 5));
            let entity = EntityKey::chip(&name).expect("chip key of 512 bytes");
            assert_eq!(entity.as_str().len(), 512);
            let mut d = desc(&metric, entity, &source, Unit::Ratio, f64::MAX);
            d.counter_bits = Some(64);
            series(u32::MAX - MAX_SERIES as u32 + 1 + i, u16::MAX, d)
        })
        .collect();
    let trace = Trace {
        header: TraceHeader {
            origin: Origin::Recorded,
            note: "~".repeat(MAX_NOTE),
            groups,
            series,
        },
        frames: vec![],
        processes: vec![],
    };
    let bytes = trace.to_bytes().expect("a full header encodes");
    assert!(bytes.len() < MAX_HEADER_RECORD, "{} bytes", bytes.len());
    assert_eq!(Trace::from_bytes(&bytes).expect("decodes"), trace);
}

#[test]
fn caps_on_groups_series_and_note_are_enforced_by_the_writer() {
    let mut h = small().header;
    h.note = "n".repeat(MAX_NOTE + 1);
    let t = Trace {
        header: h,
        frames: vec![],
        processes: vec![],
    };
    assert!(t.to_bytes().is_err());

    let groups: Vec<TraceGroup> = (0..=MAX_GROUPS as u16).map(|i| group(i, SECOND)).collect();
    let t = Trace {
        header: TraceHeader {
            groups,
            series: vec![],
            ..small().header
        },
        frames: vec![],
        processes: vec![],
    };
    assert!(t.to_bytes().is_err());
}

/// A reader that returns at most `chunk` bytes per call and an `Interrupted` error before every read.
struct Trickle<'a> {
    data: &'a [u8],
    chunk: usize,
    interrupt: bool,
}

impl Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = self.chunk.min(buf.len()).min(self.data.len());
        buf[..n].copy_from_slice(&self.data[..n]);
        self.data = &self.data[n..];
        Ok(n)
    }
}

#[test]
fn streaming_in_small_chunks_gives_the_same_trace() {
    check("trace-trickle", 2_000, |rng, _| {
        let trace = trace(rng);
        let bytes = trace.to_bytes().map_err(|e| e.to_string())?;
        let chunk = 1 + rng.below(7) as usize;
        let reader = Trickle {
            data: &bytes,
            chunk,
            interrupt: false,
        };
        let back = Trace::read(reader).map_err(|e| format!("chunk {chunk}: {e}"))?;
        if back != trace {
            return Err(format!("chunk {chunk}: trace changed"));
        }
        Ok(())
    });
}

#[test]
fn the_streaming_reader_yields_frames_then_stops() {
    let t = small();
    let bytes = t.to_bytes().expect("encodes");
    let reader = TraceReader::new(bytes.as_slice()).expect("header");
    assert_eq!(reader.header(), &t.header);
    let frames: Vec<GroupFrame> = reader.map(|f| f.expect("frame")).collect();
    assert_eq!(frames, t.frames);
}

#[test]
fn the_streaming_reader_stops_for_good_after_an_error() {
    let t = small();
    let bytes = raw_file(&[
        raw_header(1, &t.header),
        raw_frame(&t.frames[2]),
        raw_frame(&t.frames[0]),
    ]);
    let mut reader = TraceReader::new(bytes.as_slice()).expect("header");
    assert!(reader.next_frame().expect("first frame").is_some());
    assert!(reader.next_frame().is_err());
    assert!(reader.next_frame().is_err());
    assert!(reader.next().is_none());
}

#[test]
fn a_refused_frame_leaves_the_writer_usable() {
    let t = small();
    let mut w = TraceWriter::new(Vec::new(), &t.header).expect("header");
    w.write_frame(&t.frames[0]).expect("first");
    assert!(
        w.write_frame(&frame(1, at(0), &[])).is_err(),
        "repeat of tick 0"
    );
    assert!(
        w.write_frame(&frame(1, at(0).checked_add_micros(1).expect("t"), &[]))
            .is_err()
    );
    for f in &t.frames[1..] {
        w.write_frame(f).expect("later frames");
    }
    let bytes = w.finish().expect("finish");
    assert_eq!(bytes, t.to_bytes().expect("encodes"));
}

struct FailingWriter;

impl io::Write for FailingWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_writer_io_error_is_reported() {
    assert!(matches!(
        TraceWriter::new(FailingWriter, &small().header),
        Err(TraceError::Io(_))
    ));
}

/// Collects the bytes that reach it, shared with the test.
#[derive(Clone, Default)]
struct Shared(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

impl io::Write for Shared {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A file cut after a flush (a killed recorder) streams every frame written before the flush, then reports
/// the missing end record.
#[test]
fn a_flush_makes_the_frames_written_so_far_readable() {
    let t = small();
    let out = Shared::default();
    let mut w = TraceWriter::new(io::BufWriter::new(out.clone()), &t.header).expect("header");
    for f in &t.frames {
        w.write_frame(f).expect("frame");
    }
    assert!(out.0.borrow().is_empty(), "the frames wait in the buffer");
    w.flush().expect("flush");
    let bytes = out.0.borrow().clone();
    let mut reader = TraceReader::new(bytes.as_slice()).expect("header");
    for f in &t.frames {
        assert_eq!(reader.next_frame().expect("frame").as_ref(), Some(f));
    }
    assert!(matches!(
        reader.next_frame(),
        Err(TraceError::Decode {
            error: DecodeError::Truncated,
            ..
        })
    ));
}

struct FailingFlush;

impl io::Write for FailingFlush {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn a_failed_flush_fails_the_writer() {
    let t = small();
    let mut w = TraceWriter::new(FailingFlush, &t.header).expect("header");
    assert!(matches!(w.flush(), Err(TraceError::Io(_))));
    assert!(matches!(
        w.write_frame(&t.frames[0]),
        Err(TraceError::WriterFailed)
    ));
}

#[test]
fn header_lookups_find_series_and_groups() {
    let h = small().header;
    assert_eq!(h.series(SeriesId(7)).map(|s| s.group), Some(GroupId(2)));
    assert!(h.series(SeriesId(3)).is_none());
    assert_eq!(
        h.group(GroupId(2)).map(|g| g.grid.period_micros()),
        Some(30 * SECOND)
    );
    assert!(h.group(GroupId(3)).is_none());
}
