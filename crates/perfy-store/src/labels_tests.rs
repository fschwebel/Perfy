//! Episodes and sessions: committed with the stage row, read back by range, blobs bounded and robust.

use super::*;
use crate::testutil::{BASE, SECOND, fixture, frame, no_flush};
use crate::writer::StagePolicy;
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_testkit::TestDir;

pub(crate) fn episode(start_s: i64, len_s: i64) -> EpisodeRow {
    EpisodeRow {
        resource: 0x10,
        entity: "cpu/pkg0".into(),
        start: Timestamp::from_micros(BASE + start_s * SECOND),
        end: Timestamp::from_micros(BASE + (start_s + len_s) * SECOND),
        sustained: len_s >= 60,
        tags: 1 << 7,
        confidence: 0.8125,
        workload: Some(3),
        version: 1,
        top: vec![("cl.exe".into(), 0.85), ("link.exe".into(), 0.0625)],
    }
}

pub(crate) fn session(start_s: i64, len_s: i64) -> SessionRow {
    SessionRow {
        workload: 3,
        start: Timestamp::from_micros(BASE + start_s * SECOND),
        end: Timestamp::from_micros(BASE + (start_s + len_s) * SECOND),
        seconds: u32::try_from(len_s).unwrap_or(1),
        version: 1,
        states: vec![(2, 250), (3, 50)],
        limiters: vec![(0x10, "cpu/pkg0".into(), 250)],
        peaks: vec![(0x10, "cpu/pkg0".into(), 0.995), (0x30, "mem".into(), 0.0)],
        means: vec![(0x10, "cpu/pkg0".into(), 0.8125, 240)],
        top: vec![("cl.exe".into(), 0.85)],
        fps_p50: None,
        fps_p1: Some(59.5),
        game: Some("game.exe".into()),
        fps_capped: Some(CappedFps {
            seconds: 40,
            p50: Some(59.5),
        }),
    }
}

/// Item 518: the largest top images and summary the writer stores (a valid row at every limit) fit under the caps, and
/// the longest ones the decoder accepts (every list at [`MAX_LIST`], every text at [`MAX_TEXT`] bytes, every share,
/// score and rate at its widest varint, every flag set) take exactly [`MAX_TOP_BLOB`] and [`MAX_SUMMARY_BLOB`] bytes
/// and decode.
#[test]
fn the_longest_label_blobs_take_the_caps() {
    let name = |c: char| c.to_string().repeat(MAX_TEXT);
    let top = vec![(name('i'), 1.0); MAX_LIST];
    let rate = Some(999_999.999);
    let largest = SessionRow {
        seconds: u32::MAX,
        states: vec![(u8::MAX, u32::MAX); MAX_LIST],
        limiters: vec![(u8::MAX, name('l'), u32::MAX); MAX_LIST],
        peaks: vec![(u8::MAX, name('p'), 1.0); MAX_LIST],
        means: vec![(u8::MAX, name('m'), 1.0, u32::MAX); MAX_LIST],
        top: top.clone(),
        fps_p50: rate,
        fps_p1: rate,
        game: Some(name('g')),
        fps_capped: Some(CappedFps {
            seconds: u32::MAX,
            p50: rate,
        }),
        ..session(0, 60)
    };
    let written = (
        largest.valid(),
        encode_top(&top).len() <= MAX_TOP_BLOB,
        encode_summary(&largest).len() <= MAX_SUMMARY_BLOB,
    );
    let shares = |w: &mut Writer, c: char| {
        w.varint(MAX_LIST as u64);
        for _ in 0..MAX_LIST {
            put_text(w, &name(c));
            w.varint(u64::MAX);
        }
    };
    let mut t = Writer::new();
    t.u8(VERSION);
    shares(&mut t, 'i');
    let longest_top = t.into_vec();
    let seconds = u64::from(u32::MAX);
    let mut s = Writer::new();
    s.u8(SUMMARY_VERSION);
    s.varint(MAX_LIST as u64);
    for _ in 0..MAX_LIST {
        s.u8(u8::MAX);
        s.varint(seconds);
    }
    for (c, values) in [
        ('l', &[seconds][..]),
        ('p', &[u64::MAX]),
        ('m', &[u64::MAX, seconds]),
    ] {
        s.varint(MAX_LIST as u64);
        for _ in 0..MAX_LIST {
            s.u8(u8::MAX);
            put_text(&mut s, &name(c));
            values.iter().for_each(|v| s.varint(*v));
        }
    }
    shares(&mut s, 'i');
    s.u8(FLAG_FPS_P50 | FLAG_FPS_P1 | FLAG_GAME | FLAG_FPS_CAPPED);
    s.varint(u64::MAX);
    s.varint(u64::MAX);
    put_text(&mut s, &name('g'));
    s.varint(seconds);
    s.varint(u64::MAX);
    let longest_summary = s.into_vec();
    let mut row = session(0, 60);
    let decoded = (
        longest_top.len(),
        decode_top(&longest_top).is_ok(),
        longest_summary.len(),
        decode_summary(&mut row, &longest_summary).is_ok(),
    );
    assert_eq!(
        (written, decoded),
        (
            (true, true, true),
            (MAX_TOP_BLOB, true, MAX_SUMMARY_BLOB, true)
        )
    );
}

#[test]
fn episodes_and_sessions_are_committed_with_the_stage_row_and_read_by_range() {
    let dir = TestDir::new("labels-rows");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    assert!(w.record_episode(episode(0, 30)));
    assert!(w.record_episode(episode(100, 600)));
    assert!(w.record_session(session(0, 700)));
    w.accept(&frame(
        GroupId(1),
        BASE,
        &[(s, Some(1.0), SampleFlags::NONE)],
    ))
    .expect("frame");
    assert_eq!(
        episodes(
            w.connection(),
            Timestamp::from_micros(0),
            Timestamp::from_micros(i64::MAX)
        )
        .expect("read")
        .rows
        .len(),
        0,
        "nothing before the stage commit"
    );
    w.stage().expect("stage");
    let all = episodes(
        w.connection(),
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .expect("read");
    assert_eq!(all.rows, [episode(0, 30), episode(100, 600)]);
    let overlapping = episodes(
        w.connection(),
        Timestamp::from_micros(BASE + 30 * SECOND),
        Timestamp::from_micros(BASE + 101 * SECOND),
    )
    .expect("read");
    assert_eq!(overlapping.rows, [episode(100, 600)], "end is exclusive");
    let sessions = sessions(
        w.connection(),
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .expect("read");
    assert_eq!(sessions.rows, [session(0, 700)]);
}

#[test]
fn rows_that_cannot_be_stored_are_refused_before_the_commit() {
    let dir = TestDir::new("labels-invalid");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let mut bad = episode(0, 10);
    bad.end = bad.start;
    assert!(!w.record_episode(bad));
    let mut bad = episode(0, 10);
    bad.confidence = f64::NAN;
    assert!(!w.record_episode(bad));
    let mut bad = episode(0, 10);
    bad.top = vec![("x".into(), 0.1); MAX_LIST + 1];
    assert!(!w.record_episode(bad));
    let mut bad = session(0, 100);
    bad.peaks.push((1, "x".repeat(MAX_TEXT + 1), 0.5));
    assert!(!w.record_session(bad));
    let mut bad = session(0, 100);
    bad.fps_p50 = Some(f64::INFINITY);
    assert!(!w.record_session(bad));
    // GAME-TARGET (274): the game is a bounded, non-empty text.
    let mut bad = session(0, 100);
    bad.game = Some("x".repeat(MAX_TEXT + 1));
    assert!(!w.record_session(bad));
    let mut bad = session(0, 100);
    bad.game = Some(String::new());
    assert!(!w.record_session(bad));
    // D-15: a median exactly when capped seconds were counted, and a finite one.
    for (seconds, p50) in [(0, Some(60.0)), (5, None), (5, Some(f64::NAN))] {
        let mut bad = session(0, 100);
        bad.fps_capped = Some(CappedFps { seconds, p50 });
        assert!(!w.record_session(bad), "{seconds} {p50:?}");
    }
    assert_eq!(w.stage().expect("stage"), 0);
    let read = episodes(
        w.connection(),
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .expect("read");
    assert!(read.rows.is_empty());
}

#[test]
fn blobs_round_trip() {
    let s = session(0, 300);
    let mut back = SessionRow {
        states: Vec::new(),
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
        ..s.clone()
    };
    decode_summary(&mut back, &encode_summary(&s)).expect("decode");
    assert_eq!(back, s);
    assert_eq!(back.game.as_deref(), Some("game.exe"));
    assert_eq!(
        back.fps_capped,
        Some(CappedFps {
            seconds: 40,
            p50: Some(59.5)
        })
    );
    let e = episode(0, 10);
    assert_eq!(decode_top(&encode_top(&e.top)).expect("decode"), e.top);
}

#[test]
fn arbitrary_bytes_never_panic_the_decoders() {
    perfy_testkit::check("labels-blob-decode", 100_000, |rng, _| {
        let len = rng.below(96) as usize;
        let mut data = rng.bytes(len);
        if rng.chance(0.5)
            && let Some(first) = data.first_mut()
        {
            // Any version the summary decoder accepts, from its range, so that a version added later is drawn too
            // (BC-3428).
            let versions: Vec<u8> = (VERSION..=SUMMARY_VERSION).collect();
            *first = versions[rng.below(versions.len() as u64) as usize];
        }
        let _ = decode_top(&data);
        let mut row = session(0, 1);
        let _ = decode_summary(&mut row, &data);
        Ok(())
    });
}

/// The session of the summary goldens.
pub(crate) fn golden_session() -> SessionRow {
    SessionRow {
        workload: 3,
        start: Timestamp::from_micros(BASE),
        end: Timestamp::from_micros(BASE + 300 * SECOND),
        seconds: 300,
        version: 1,
        states: vec![(2, 250)],
        limiters: vec![(0x10, "cpu/pkg0".into(), 250)],
        peaks: vec![(0x10, "cpu/pkg0".into(), 0.995)],
        means: vec![(0x10, "cpu/pkg0".into(), 0.8125, 240)],
        top: vec![("cl.exe".into(), 0.85)],
        fps_p50: None,
        fps_p1: Some(59.5),
        game: None,
        fps_capped: None,
    }
}

/// The session of the version 3 golden: a GAME session with its game.
pub(crate) fn golden_game_session() -> SessionRow {
    SessionRow {
        workload: 1,
        top: vec![("rustc.exe".into(), 0.6), ("game.exe".into(), 0.3)],
        fps_p50: Some(60.0),
        game: Some("game.exe".into()),
        ..golden_session()
    }
}

/// The session of the version 4 golden (D-15): a GAME session with its game and the frame rate of its CAPPED seconds.
pub(crate) fn golden_capped_session() -> SessionRow {
    SessionRow {
        fps_capped: Some(CappedFps {
            seconds: 180,
            p50: Some(59.75),
        }),
        ..golden_game_session()
    }
}

/// `row` with the summary's fields cleared, the columns kept: what the readers decode into.
fn columns_of(row: &SessionRow) -> SessionRow {
    SessionRow {
        states: Vec::new(),
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
        ..row.clone()
    }
}

fn golden(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(name)
}

/// Version 1 summaries (before DEC-99 item 5) still decode, without means.
#[test]
fn version_1_summaries_still_decode() {
    let text = std::fs::read_to_string(golden("session-summary-v1.hex")).expect("fixture");
    let mut back = SessionRow {
        states: Vec::new(),
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p1: None,
        ..golden_session()
    };
    decode_summary(&mut back, &perfy_testkit::golden::from_hex_dump(&text)).expect("decode");
    assert_eq!(
        back,
        SessionRow {
            means: Vec::new(),
            ..golden_session()
        }
    );
}

/// Version 2 summaries (before GAME-TARGET, 274) still decode, without a game.
#[test]
fn version_2_summaries_still_decode() {
    let text = std::fs::read_to_string(golden("session-summary-v2.hex")).expect("fixture");
    let mut back = columns_of(&golden_session());
    decode_summary(&mut back, &perfy_testkit::golden::from_hex_dump(&text)).expect("decode");
    assert_eq!(back, golden_session());
}

/// Version 3 summaries (before D-15) still decode, with the game and without the capped frame rate: not measured.
#[test]
fn version_3_summaries_still_decode() {
    let text = std::fs::read_to_string(golden("session-summary-v3.hex")).expect("fixture");
    let mut back = columns_of(&golden_game_session());
    decode_summary(&mut back, &perfy_testkit::golden::from_hex_dump(&text)).expect("decode");
    assert_eq!(back, golden_game_session());
    assert_eq!(back.fps_capped, None);
}

/// The version 4 layout must never change.
#[test]
fn summary_layout_is_stable() {
    let blob = encode_summary(&golden_capped_session());
    assert_eq!(blob.first(), Some(&SUMMARY_VERSION));
    perfy_testkit::golden::assert_bytes(&golden("session-summary-v4.hex"), &blob);
    let mut back = columns_of(&golden_capped_session());
    decode_summary(&mut back, &blob).expect("decode");
    assert_eq!(back, golden_capped_session());
}

/// D-15: a GAME session without CAPPED seconds keeps the count (0) and no median, so that "none capped" is told apart
/// from "not measured".
#[test]
fn a_session_without_capped_seconds_keeps_a_zero_count() {
    let row = SessionRow {
        fps_capped: Some(CappedFps {
            seconds: 0,
            p50: None,
        }),
        ..golden_game_session()
    };
    assert!(row.valid());
    let mut back = columns_of(&row);
    decode_summary(&mut back, &encode_summary(&row)).expect("decode");
    assert_eq!(back, row);
}

/// D-15: malformed capped frame rates are refused, never a panic: the bit in a version 3 summary, a count without its
/// median, bytes after it, every prefix.
#[test]
fn a_malformed_capped_rate_is_refused() {
    let good = encode_summary(&golden_capped_session());
    let decode = |bytes: &[u8]| decode_summary(&mut columns_of(&golden_capped_session()), bytes);
    assert!(decode(&good).is_ok());
    let mut as_v3 = good.clone();
    as_v3[0] = GAME_VERSION;
    assert!(decode(&as_v3).is_err(), "the capped bit in version 3");
    // The blob ends with the count (180: 2 bytes) and the median (59 750: 3 bytes).
    let mut no_median = good.clone();
    no_median.truncate(good.len() - 3);
    assert!(decode(&no_median).is_err(), "a count without its median");
    let mut trailing = good.clone();
    trailing.push(0);
    assert!(decode(&trailing).is_err(), "a byte after the median");
    for n in 0..good.len() {
        assert!(
            decode(good.get(..n).unwrap_or_default()).is_err(),
            "{n} bytes"
        );
    }
}

/// D-15: a row given to the encoder with a count but no median (which `valid` refuses) is written as no capped
/// second, so the blob decodes.
#[test]
fn a_count_without_a_median_is_written_as_none_capped() {
    let row = SessionRow {
        fps_capped: Some(CappedFps {
            seconds: 9,
            p50: None,
        }),
        ..golden_game_session()
    };
    let mut back = columns_of(&row);
    decode_summary(&mut back, &encode_summary(&row)).expect("decode");
    assert_eq!(
        back.fps_capped,
        Some(CappedFps {
            seconds: 0,
            p50: None
        })
    );
}

/// R398-F05: frame rates that `valid` refuses on write, in a row written outside this build, read as not measured,
/// and the rest of the row (the game after them) still decodes.
#[test]
fn frame_rates_out_of_range_read_as_not_measured() {
    let row = SessionRow {
        fps_p50: Some(5e6),
        fps_p1: Some(2e6),
        fps_capped: Some(CappedFps {
            seconds: 120,
            p50: Some(3e6),
        }),
        ..golden_game_session()
    };
    assert!(!row.valid());
    let mut back = columns_of(&row);
    decode_summary(&mut back, &encode_summary(&row)).expect("decode");
    assert_eq!(
        (back.fps_p50, back.fps_p1, back.fps_capped, back.game),
        (None, None, None, golden_game_session().game)
    );
}

/// BC-3133: shares above 1 (peaks, means, top images), which `valid` refuses on write, are left out on read; the
/// entries in range and the rest of the row are kept.
#[test]
fn shares_out_of_range_are_left_out_on_read() {
    let row = SessionRow {
        peaks: vec![(0x10, "cpu/pkg0".into(), 0.995), (0x30, "mem".into(), 1.5)],
        means: vec![
            (0x10, "cpu/pkg0".into(), 0.8125, 240),
            (0x31, "gpu".into(), 2.0, 10),
        ],
        top: vec![("cl.exe".into(), 0.85), ("other.exe".into(), 3.0)],
        ..golden_session()
    };
    assert!(!row.valid());
    let mut back = columns_of(&row);
    decode_summary(&mut back, &encode_summary(&row)).expect("decode");
    assert_eq!(back, golden_session());
}

/// BC-3133: an episode's confidence needs no check on read: the table's CHECK constraint refuses a value outside 0
/// to 1, and the store opens only a file of its own schema.
#[test]
fn an_episode_confidence_out_of_range_is_refused_by_the_table() {
    let dir = TestDir::new("labels-confidence");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&GroupId(1)][0];
    assert!(w.record_episode(episode(0, 30)));
    w.accept(&frame(
        GroupId(1),
        BASE,
        &[(s, Some(1.0), SampleFlags::NONE)],
    ))
    .expect("frame");
    w.stage().expect("stage");
    assert!(
        w.connection()
            .execute("UPDATE episode SET confidence = 7.5", [])
            .is_err()
    );
}

/// D-15: a database written before version 4 (its sessions hold version 3 summaries) opens and its sessions read,
/// their capped frame rate not measured (`None`), never zero.
#[test]
fn sessions_stored_before_version_4_read_as_not_measured() {
    let dir = TestDir::new("labels-v3-db");
    let conn = crate::db::open(&dir.join("l.db"), crate::db::Access::ReadWrite).expect("open");
    let text = std::fs::read_to_string(golden("session-summary-v3.hex")).expect("fixture");
    let row = golden_game_session();
    conn.execute(
        "INSERT INTO workload_session (workload, start_ts, end_ts, seconds, version, summary) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            i64::from(row.workload),
            row.start.micros(),
            row.end.micros(),
            i64::from(row.seconds),
            i64::from(row.version),
            perfy_testkit::golden::from_hex_dump(&text),
        ],
    )
    .expect("a version 3 row");
    let mut later = golden_capped_session();
    later.start = row.end;
    later.end = Timestamp::from_micros(row.end.micros() + 300 * SECOND);
    insert_session(&conn, &later).expect("a version 4 row");
    let read = sessions(
        &conn,
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .expect("read");
    assert!(read.corrupt.is_empty());
    let capped: Vec<Option<CappedFps>> = read.rows.iter().map(|r| r.fps_capped).collect();
    assert_eq!(capped, [None, later.fps_capped]);
}

/// GAME-TARGET (274), D-15: a session without a game or a capped frame rate writes the current version with those
/// bits clear, the version 2 layout otherwise.
#[test]
fn a_summary_without_a_game_differs_from_version_2_by_its_version_byte_only() {
    let text = std::fs::read_to_string(golden("session-summary-v2.hex")).expect("fixture");
    let mut v2 = perfy_testkit::golden::from_hex_dump(&text);
    if let Some(first) = v2.first_mut() {
        *first = SUMMARY_VERSION;
    }
    assert_eq!(encode_summary(&golden_session()), v2);
}

/// GAME-TARGET (274): malformed games are refused, never a panic: the game bit in a version 2 summary, an unknown
/// flag bit, an empty, oversized, truncated or non-UTF-8 game, and bytes after it.
#[test]
fn a_malformed_game_is_refused() {
    let good = encode_summary(&golden_game_session());
    let decode = |bytes: &[u8]| decode_summary(&mut columns_of(&golden_game_session()), bytes);
    assert!(decode(&good).is_ok());
    // The flags byte is right before the rates: p50 (60 000 = 3 bytes), p1 (59 500 = 3 bytes), then the game
    // ("game.exe": its length and 8 bytes).
    let flags_at = good.len() - 1 - 6 - 9;
    assert_eq!(
        good.get(flags_at),
        Some(&(FLAG_FPS_P50 | FLAG_FPS_P1 | FLAG_GAME))
    );
    let with = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut b = good.clone();
        f(&mut b);
        b
    };
    let as_v2 = with(&|b| {
        if let Some(v) = b.first_mut() {
            *v = MEANS_VERSION;
        }
    });
    assert!(decode(&as_v2).is_err(), "the game bit in version 2");
    let unknown_bit = with(&|b| {
        if let Some(f) = b.get_mut(flags_at) {
            *f |= 16;
        }
    });
    assert!(decode(&unknown_bit).is_err(), "an unknown flag bit");
    let game_at = flags_at + 1 + 6;
    let empty = with(&|b| {
        b.truncate(game_at);
        b.push(0);
    });
    assert!(decode(&empty).is_err(), "an empty game");
    let oversized = with(&|b| {
        b.truncate(game_at);
        let mut w = crate::bytes::Writer::new();
        w.varint(MAX_TEXT as u64 + 1);
        b.extend(w.into_vec());
        b.extend(std::iter::repeat_n(b'x', MAX_TEXT + 1));
    });
    assert!(decode(&oversized).is_err(), "a game longer than MAX_TEXT");
    let huge_count = with(&|b| {
        b.truncate(game_at);
        b.extend([0xFF; 10]);
    });
    assert!(decode(&huge_count).is_err(), "a length that overflows");
    let truncated = with(&|b| b.truncate(b.len() - 1));
    assert!(decode(&truncated).is_err(), "a truncated game");
    let not_utf8 = with(&|b| {
        if let Some(c) = b.last_mut() {
            *c = 0xFF;
        }
    });
    assert!(decode(&not_utf8).is_err(), "a game that is not UTF-8");
    let trailing = with(&|b| b.push(0));
    assert!(decode(&trailing).is_err(), "a byte after the game");
    // Every prefix of the blob is refused.
    for n in 0..good.len() {
        assert!(
            decode(good.get(..n).unwrap_or_default()).is_err(),
            "{n} bytes"
        );
    }
}

#[test]
fn a_mean_over_no_on_second_is_refused() {
    let mut s = golden_session();
    s.means[0].3 = 0;
    assert!(!s.valid());
    let mut back = golden_session();
    assert!(decode_summary(&mut back, &encode_summary(&s)).is_err());
}

/// SOAK-REVIEW-FIX L1 (BC-942): over a range with more matching sessions than the cap, the longest are read in
/// order and the count covers every matching session, and only those (other workloads and ranges are not counted).
#[test]
fn the_longest_sessions_and_their_count_hold_above_the_cap() {
    let dir = TestDir::new("labels-longest");
    let conn = crate::db::open(&dir.join("l.db"), crate::db::Access::ReadWrite).expect("open");
    for i in 0..40 {
        let mut s = session(i * 100, 10 + i);
        s.workload = if i % 4 == 0 { 7 } else { 3 };
        insert_session(&conn, &s).expect("insert");
    }
    insert_session(&conn, &session(100_000, 500)).expect("insert");
    let (from, to) = (
        Timestamp::from_micros(BASE),
        Timestamp::from_micros(BASE + 10_000 * SECOND),
    );
    let ranked = longest_sessions(&conn, from, to, &[3, 3, 9], 5).expect("read");
    let seconds: Vec<u32> = ranked.read.rows.iter().map(|r| r.seconds).collect();
    assert_eq!((seconds, ranked.total), (vec![49, 48, 47, 45, 44], 30));
}

/// GAME-TARGET (274): a summary of a later version (what a build before version 3 meets in a version 3 summary) is
/// left out as a row that does not decode, never misread; the other rows read.
#[test]
fn a_summary_of_a_later_version_is_left_out_and_the_others_read() {
    let dir = TestDir::new("labels-later-version");
    let conn = crate::db::open(&dir.join("l.db"), crate::db::Access::ReadWrite).expect("open");
    insert_session(&conn, &session(0, 100)).expect("insert");
    insert_session(&conn, &session(200, 100)).expect("insert");
    let mut later = encode_summary(&session(200, 100));
    if let Some(v) = later.first_mut() {
        *v = SUMMARY_VERSION + 1;
    }
    conn.execute(
        "UPDATE workload_session SET summary = ?1 WHERE id = (SELECT max(id) FROM workload_session)",
        [later],
    )
    .expect("later summary");
    let read = sessions(
        &conn,
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .expect("read");
    assert_eq!((read.rows, read.corrupt.len()), (vec![session(0, 100)], 1));
}

/// Item 628 (BC-3745): an episode whose entity is not UTF-8 (only a damaged or crafted file holds one) is left out as
/// a row that does not decode; the other rows read. Reading it as a `String` failed the whole read.
#[test]
fn an_episode_whose_entity_is_not_utf8_is_left_out_and_the_others_read() {
    let dir = TestDir::new("labels-entity-not-utf8");
    let conn = crate::db::open(&dir.join("l.db"), crate::db::Access::ReadWrite).expect("open");
    insert_episode(&conn, &episode(0, 4)).expect("insert");
    insert_episode(&conn, &episode(200, 4)).expect("insert");
    conn.execute(
        "UPDATE episode SET entity = CAST(x'ff' AS TEXT) WHERE id = (SELECT max(id) FROM episode)",
        [],
    )
    .expect("entity that is not UTF-8");
    let read = episodes(
        &conn,
        Timestamp::from_micros(0),
        Timestamp::from_micros(i64::MAX),
    )
    .map(|r| (r.rows, r.corrupt.len()))
    .map_err(|e| e.to_string());
    assert_eq!(read, Ok((vec![episode(0, 4)], 1)));
}

/// A store holding `episodes` and `sessions` of one second each, one every 10 s from `BASE`, written in one
/// transaction.
fn many_rows(name: &str, episodes: usize, sessions: usize) -> (TestDir, Connection) {
    let dir = TestDir::new(name);
    let conn = crate::db::open(&dir.join("l.db"), crate::db::Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    for n in 0..episodes {
        insert_episode(&conn, &episode(n as i64 * 10, 1)).expect("episode");
    }
    for n in 0..sessions {
        insert_session(&conn, &session(n as i64 * 10, 1)).expect("session");
    }
    conn.execute_batch("COMMIT").expect("commit");
    (dir, conn)
}

/// The whole range of [`many_rows`].
fn all_time() -> (Timestamp, Timestamp) {
    (Timestamp::from_micros(0), Timestamp::from_micros(i64::MAX))
}

/// Item 597 (BC-911): over [`MAX_ROWS`] episodes, the read keeps the newest by start, in start order, and counts the
/// older one it left out.
#[test]
fn an_episode_read_over_its_row_cap_keeps_the_newest_and_counts_the_rest() {
    let (_dir, conn) = many_rows("labels-episode-cap", MAX_ROWS + 1, 0);
    let (from, to) = all_time();
    let read = episodes(&conn, from, to).expect("read");
    assert_eq!(
        (
            read.rows.len(),
            read.rows.first().map(|e| e.start),
            read.rows.is_sorted_by_key(|e| e.start),
            read.left_out,
        ),
        (MAX_ROWS, Some(episode(10, 1).start), true, 1)
    );
}

/// Item 597 (BC-911): the same for sessions.
#[test]
fn a_session_read_over_its_row_cap_keeps_the_newest_and_counts_the_rest() {
    let (_dir, conn) = many_rows("labels-session-cap", 0, MAX_ROWS + 1);
    let (from, to) = all_time();
    let read = sessions(&conn, from, to).expect("read");
    assert_eq!(
        (
            read.rows.len(),
            read.rows.first().map(|s| s.start),
            read.rows.is_sorted_by_key(|s| s.start),
            read.left_out,
        ),
        (MAX_ROWS, Some(session(10, 1).start), true, 1)
    );
}

/// Item 597: within the cap nothing is left out, and the count covers only the range (rows outside it are not
/// counted).
#[test]
fn a_read_within_its_row_cap_leaves_nothing_out() {
    let (_dir, conn) = many_rows("labels-within-cap", 30, 30);
    let (from, to) = (
        Timestamp::from_micros(BASE),
        Timestamp::from_micros(BASE + 100 * SECOND),
    );
    let (e, s) = (
        episodes(&conn, from, to).expect("episodes"),
        sessions(&conn, from, to).expect("sessions"),
    );
    assert_eq!(
        (e.rows.len(), e.left_out, s.rows.len(), s.left_out),
        (10, 0, 10, 0)
    );
}

/// SOAK-REVIEW-FIX L1 (BC-942): no window pass over the range rows (which would hold every summary blob before
/// the limit) and no full scan of the table; the count reads the `end_ts` index.
#[test]
fn the_longest_sessions_statement_has_no_window_pass() {
    let dir = TestDir::new("labels-longest-plan");
    let conn = crate::db::open(&dir.join("l.db"), crate::db::Access::ReadWrite).expect("open");
    let plan = crate::testutil::query_plan(&conn, &longest_sql(2));
    assert!(
        !plan
            .iter()
            .any(|l| l.starts_with("SCAN") && !l.contains("INDEX")),
        "{plan:?}"
    );
    assert_eq!(
        plan.iter()
            .filter(|l| l.contains("USING INDEX workload_session_end"))
            .count(),
        2,
        "{plan:?}"
    );
}

/// Review 634-tests-1 (BC-3745): no query of the store's shipped code measures a stored column with `length(`,
/// which reads a TEXT whole (the rule in the doc of `entity_data!`): every size takes `octet_length`, from the
/// record header. The scan reads each source file of the crate up to its test module (the `*_tests.rs` files and
/// `testutil.rs` are test code); comments are skipped, and `length(?` measures a bound parameter, not a column.
#[test]
fn no_shipped_query_measures_a_stored_column_with_length() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .expect("src")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "rs"))
        .collect();
    files.sort();
    let mut found = Vec::new();
    for path in &files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if name.ends_with("_tests.rs") || name == "testutil.rs" {
            continue;
        }
        let text = std::fs::read_to_string(path).expect("source");
        found.extend(measured_lines(name, &text));
    }
    assert_eq!(found, Vec::<String>::new());
}

/// Review 633-length-scan-1: whether `line`, after the line `previous`, opens the file's test module: a
/// `#[cfg(test)]` module named `tests` (any visibility). Another `#[cfg(test)]` module (a helper inside a shipped
/// module, as in `writer.rs` and `capped.rs`) is not the end of the shipped code.
fn opens_the_test_module(previous: &str, line: &str) -> bool {
    let code = line.trim_start();
    let code = code
        .strip_prefix("pub(crate) ")
        .or_else(|| code.strip_prefix("pub "))
        .unwrap_or(code);
    previous.trim() == "#[cfg(test)]"
        && code.starts_with("mod tests")
        && code.trim_end().ends_with('{')
}

/// The `name:line` of each line of the shipped part of `text` (up to the file's test module,
/// [`opens_the_test_module`]) that measures a column with `length(`.
fn measured_lines(name: &str, text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut previous = "";
    for (n, line) in text.lines().enumerate() {
        if opens_the_test_module(previous, line) {
            break;
        }
        previous = line;
        let code = line.trim_start();
        if code.starts_with("//") {
            continue;
        }
        let mut rest = code;
        while let Some(at) = rest.find("length(") {
            let measured = !rest[..at].ends_with("octet_") && !rest[at..].starts_with("length(?");
            if measured {
                found.push(format!("{name}:{}", n + 1));
            }
            rest = &rest[at + "length(".len()..];
        }
    }
    found
}

/// Review 633-length-scan-1: the scan of shipped code goes on after a `#[cfg(test)]` helper module that is not the
/// file's test module, and stops at the test module.
#[test]
fn the_length_scan_goes_past_a_test_helper_module_and_stops_at_the_test_module() {
    let source = "\
mod held {
    #[cfg(test)]
    pub(crate) mod count {
        const A: &str = \"SELECT 1\";
    }
}
// length(commented)
const SHIPPED: &str = \"SELECT sum(length(data)) FROM t\";
const BOUND: &str = \"substr(name, 1, length(?1))\";
const HEADER: &str = \"SELECT sum(octet_length(data)) FROM t\";
#[cfg(test)]
mod tests {
    const B: &str = \"SELECT length(b)\";
}
";
    assert_eq!(measured_lines("fixture.rs", source), ["fixture.rs:8"]);
}
