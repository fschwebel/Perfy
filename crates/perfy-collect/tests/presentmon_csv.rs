//! The PresentMon parser on captured output and under arbitrary input (M8, SG4-02, TM-63).
//!
//! Fixtures (`tests/fixtures/presentmon/`), captured 2026-10-04 on the development machine with the pinned
//! PresentMon 2.5.1, non-elevated, `--output_stdout --qpc_time` and a `perfy-test-<uuid>` session name:
//!
//! - `wpf-window-2.5.1.utf16.bin`: the raw bytes of the redirected standard output (byte-order mark, UTF-16LE,
//!   CRLF), header and the first 120 frames of a WPF test window animating at 60 Hz (D3D9, "Composed: Copy
//!   with GPU GDI"), process `pwsh.exe`;
//! - `dwm-2.5.1.utf8.csv`: 17 frames of the desktop window manager (another account's process: PresentMon names
//!   it `<unknown>`), decoded to UTF-8 by PowerShell when it was saved.
//!
//! They hold no machine or user identifier (process IDs, QPC values and swap-chain addresses only).
//!
//! PresentMon 2.6.0 (pinned since item 357) writes the same format for the collector's arguments: its header
//! writer adds columns only behind the new `--write_display_metadata`, which Perfy does not pass, and its
//! `Console.cpp` (output encoding) is unchanged. `InitConsole` there writes a byte-order mark and UTF-16LE to a file
//! and single bytes to a pipe (the collector's case); measured on 2026-11-19 with `--help` of 2.5.1 and 2.6.0,
//! whose standard error goes through the same function. The 2.6.0 tests below use the captured rows in both
//! encodings, with and without the display metadata columns.
//!
//! Campaigns: random bytes, captured rows with mutations (bit flips, byte changes, insertions, deletions,
//! commas, digits and `NA` spliced in) in both encodings and random read splits. Properties: the parser never
//! panics; every row it accepts has the values the parser promises (positive PID, times within 0-60 000 ms,
//! sync interval -1 to 4); its counters add up; its rows, counters and encoding equal those of the parser before
//! V5.19 (`support/csv_reference.rs`) fed the same reads. Default tier 100 000 cases, `slow_` 1 000 000 (times
//! `PERFY_TEST_CASES_SCALE`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_collect::frametiming::csv::{Counters, Encoding, MAX_MS, PresentMode, Row, Stream};
use perfy_collect::frametiming::reduce::reduce;
use perfy_testkit::check;
use perfy_testkit::rng::Rng;

#[path = "support/csv_reference.rs"]
mod reference;

const WPF: &[u8] = include_bytes!("fixtures/presentmon/wpf-window-2.5.1.utf16.bin");
const DWM: &str = include_str!("fixtures/presentmon/dwm-2.5.1.utf8.csv");

fn parse(bytes: &[u8]) -> (Vec<Row>, Counters, Option<Encoding>) {
    let mut s = Stream::new();
    let mut rows = Vec::new();
    s.push(bytes, |r| rows.push(r));
    (rows, s.counters, s.encoding())
}

#[test]
fn the_captured_utf16_output_parses_without_a_dropped_row() {
    let (rows, c, enc) = parse(WPF);
    assert_eq!(enc, Some(Encoding::Utf16Le));
    assert_eq!(rows.len(), 120, "{c:?}");
    assert_eq!(c.dropped() + c.overlong + c.headers_refused, 0, "{c:?}");
    assert!(rows.iter().all(|r| r.pid == rows[0].pid));
    assert!(
        rows.iter()
            .all(|r| r.present_mode == PresentMode::ComposedCopyGpuGdi)
    );
    assert!(rows.windows(2).all(|w| w[0].qpc < w[1].qpc), "QPC order");
    let second = reduce(&rows[60..120]).expect("frames");
    assert!(
        (55.0..=65.0).contains(&second.fps.unwrap()),
        "{:?}",
        second.fps
    );
    assert!((15.0..=18.5).contains(&second.frame_ms_p50), "{second:?}");
}

#[test]
fn the_captured_output_of_another_accounts_process_parses_too() {
    let (rows, c, enc) = parse(DWM.as_bytes());
    assert_eq!(enc, Some(Encoding::Bytes));
    assert_eq!(rows.len(), 17, "{c:?}");
    assert_eq!(c.dropped(), 0);
    assert!(rows.iter().all(|r| r.sync_interval == -1));
}

/// PresentMon 2.6.0's header for the collector's arguments (`--process_id`, `--output_stdout`,
/// `--session_name`, `--stop_existing_session`, `--qpc_time`: default metrics, QPC times), as
/// `WriteCsvHeader<FrameMetrics>` in `PresentMon/CsvOutput.cpp` at tag `v2.6.0` writes it.
const HEADER_2_6_0: &str = "Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,\
AllowsTearing,PresentMode,TimeInQPC,MsBetweenSimulationStart,MsBetweenPresents,MsBetweenDisplayChange,\
MsInPresentAPI,MsRenderPresentLatency,MsUntilDisplayed,CPUStartQPC,MsBetweenAppStart,MsCPUBusy,MsCPUWait,\
MsGPULatency,MsGPUTime,MsGPUBusy,MsGPUWait,MsAnimationError,AnimationTime,MsFlipDelay,MsAllInputToPhotonLatency,\
MsClickToPhotonLatency";

#[test]
fn the_2_6_0_header_for_the_collectors_arguments_is_the_captured_2_5_1_header() {
    assert_eq!(captured_lines()[0], HEADER_2_6_0);
    assert_eq!(DWM.lines().next(), Some(HEADER_2_6_0));
}

/// `line` with the columns of `--write_display_metadata` (new in 2.6.0): `VidPnSourceId` and `LayerIndex` after
/// `PresentFlags` (the sixth column), `PresentId` last, where `WriteCsvHeader` and `WriteCsvRow` of tag `v2.6.0`
/// put them (`%u,%u` and `%llu`).
fn with_display_metadata(line: &str, source: &str, layer: &str, present: &str) -> String {
    let mut fields: Vec<&str> = line.split(',').collect();
    fields.insert(6, layer);
    fields.insert(6, source);
    fields.push(present);
    fields.join(",")
}

/// `text` as PresentMon writes it to a file (byte-order mark, UTF-16LE) or to a pipe (single bytes).
fn encode(text: &str, utf16: bool) -> Vec<u8> {
    if utf16 {
        let mut out = vec![0xFF, 0xFE];
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        out
    } else {
        text.as_bytes().to_vec()
    }
}

#[test]
fn rows_with_the_2_6_0_display_metadata_columns_give_the_same_frames() {
    let lines = captured_lines();
    let (expected, ..) = parse(WPF);
    let mut text = with_display_metadata(&lines[0], "VidPnSourceId", "LayerIndex", "PresentId");
    text.push_str("\r\n");
    for (i, row) in lines[1..].iter().enumerate() {
        let present = (u64::from(u32::MAX) + i as u64).to_string();
        text.push_str(&with_display_metadata(row, "65535", "3", &present));
        text.push_str("\r\n");
    }
    for (utf16, encoding) in [(true, Encoding::Utf16Le), (false, Encoding::Bytes)] {
        let (rows, c, enc) = parse(&encode(&text, utf16));
        assert_eq!(enc, Some(encoding));
        assert_eq!(c.dropped() + c.overlong + c.headers_refused, 0, "{c:?}");
        assert_eq!(rows, expected, "{encoding:?}");
    }
}

#[test]
fn the_captured_rows_through_a_pipe_give_the_same_frames() {
    // The collector reads PresentMon through a pipe, where it writes single bytes, not the file's UTF-16LE.
    let lines = captured_lines();
    let (expected, ..) = parse(WPF);
    let text: String = lines.iter().map(|l| format!("{l}\r\n")).collect();
    let (rows, c, enc) = parse(&encode(&text, false));
    assert_eq!(enc, Some(Encoding::Bytes));
    assert_eq!(c.dropped() + c.overlong + c.headers_refused, 0, "{c:?}");
    assert_eq!(rows, expected);
}

/// The captured lines, decoded (header first).
fn captured_lines() -> Vec<String> {
    let units: Vec<u16> = WPF[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|u| u16::from_le_bytes(*u))
        .collect();
    let text = String::from_utf16(&units).expect("captured text");
    text.lines().map(str::to_owned).collect()
}

fn pick<'a>(rng: &mut Rng, items: &'a [&'a [u8]]) -> &'a [u8] {
    items[rng.below(items.len() as u64) as usize]
}

fn mutate(rng: &mut Rng, mut line: Vec<u8>) -> Vec<u8> {
    let rounds = rng.below(4);
    for _ in 0..rounds {
        let len = line.len() as u64;
        match rng.below(6) {
            0 if len > 0 => {
                let i = rng.below(len) as usize;
                line[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len) as usize;
                line.remove(i);
            }
            2 => {
                let i = rng.below(len + 1) as usize;
                let splice = pick(
                    rng,
                    &[
                        b",", b"NA", b"-1", b"0", b"9", b".", b"1e9", b"\r", b"\n", b"\xff",
                    ],
                );
                line.splice(i..i, splice.iter().copied());
            }
            3 if len > 0 => {
                let i = rng.below(len) as usize;
                line[i] = pick(rng, &[b",", b"0", b"9", b".", b"-", b"A"])[0];
            }
            4 => {
                let keep = rng.below(len + 1) as usize;
                line.truncate(keep);
            }
            _ => {
                let i = rng.below(len + 1) as usize;
                let n = rng.below(8) as usize;
                let extra = rng.bytes(n);
                line.splice(i..i, extra);
            }
        }
    }
    line
}

/// One stream: random bytes, or the captured header and mutated rows, in either encoding, pushed in random
/// splits.
fn input(rng: &mut Rng, lines: &[String]) -> Vec<u8> {
    if rng.chance(0.2) {
        let len = rng.below(600) as usize;
        return rng.bytes(len);
    }
    let mut text: Vec<u8> = Vec::new();
    let mut header = lines[0].clone().into_bytes();
    if rng.chance(0.1) {
        header = mutate(rng, header);
    }
    text.extend(header);
    text.extend(b"\r\n");
    for _ in 0..rng.below(6) {
        let row = lines[1 + rng.below((lines.len() - 1) as u64) as usize].clone();
        let row = if rng.chance(0.7) {
            mutate(rng, row.into_bytes())
        } else {
            row.into_bytes()
        };
        text.extend(row);
        text.extend(if rng.chance(0.5) { &b"\r\n"[..] } else { b"\n" });
    }
    if rng.chance(0.5) {
        let mut out = if rng.chance(0.8) {
            vec![0xFF, 0xFE]
        } else {
            Vec::new()
        };
        // Bytes above 0x7F become arbitrary code units, as in a hostile UTF-16 stream.
        for b in text {
            let hi = if b > 0x7F { rng.below(256) as u8 } else { 0 };
            out.extend([b, hi]);
        }
        out
    } else {
        text
    }
}

fn property(rng: &mut Rng, lines: &[String]) -> Result<(), String> {
    let bytes = input(rng, lines);
    let mut s = Stream::new();
    let mut old = reference::Stream::new();
    let mut rows = Vec::new();
    let mut old_rows = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let n = 1 + rng.below(64) as usize;
        let end = (at + n).min(bytes.len());
        s.push(&bytes[at..end], |r| rows.push(r));
        old.push(&bytes[at..end], |r| old_rows.push(r));
        at = end;
    }
    let c = s.counters;
    if rows != old_rows || c != old.counters || s.encoding() != old.encoding() {
        return Err(format!(
            "differs from the parser before V5.19: {} rows {c:?} {:?}, before {} rows {:?} {:?}",
            rows.len(),
            s.encoding(),
            old_rows.len(),
            old.counters,
            old.encoding()
        ));
    }
    if c.rows != rows.len() as u64 {
        return Err(format!("{} rows emitted, counter {}", rows.len(), c.rows));
    }
    if c.bytes != bytes.len() as u64 {
        return Err(format!("{} bytes pushed, counter {}", bytes.len(), c.bytes));
    }
    if c.headers_refused > 1 || (c.headers_refused == 1 && c.rows + c.dropped() > 0) {
        return Err(format!("rows after a refused header: {c:?}"));
    }
    for r in &rows {
        let times = [
            Some(r.between_presents_ms),
            r.between_display_ms,
            r.until_displayed_ms,
            Some(r.cpu_busy_ms),
            Some(r.cpu_wait_ms),
            r.gpu_busy_ms,
            r.input_latency_ms,
        ];
        let ok = r.pid != 0
            && (-1..=4).contains(&r.sync_interval)
            && times
                .iter()
                .flatten()
                .all(|t| t.is_finite() && (0.0..=MAX_MS).contains(t));
        if !ok {
            return Err(format!("accepted an out-of-contract row {r:?}"));
        }
    }
    if let Some(second) = reduce(&rows)
        && !(second.frame_ms_p50.is_finite() && second.fps.is_none_or(f64::is_finite))
    {
        return Err(format!("non-finite reduction {second:?}"));
    }
    Ok(())
}

#[test]
fn the_parser_survives_arbitrary_input() {
    let lines = captured_lines();
    check("presentmon-csv-campaign", 100_000, |rng, _| {
        property(rng, &lines)
    });
}

#[test]
fn slow_the_parser_survives_a_million_arbitrary_inputs() {
    let lines = captured_lines();
    check("presentmon-csv-campaign-slow", 1_000_000, |rng, _| {
        property(rng, &lines)
    });
}

#[test]
fn the_campaign_produces_accepted_and_dropped_rows() {
    // Guards the campaign itself: some rows must be accepted and some dropped, or the properties would hold
    // vacuously.
    let lines = captured_lines();
    let (mut accepted, mut dropped) = (0u64, 0u64);
    check("presentmon-csv-campaign-coverage", 2_000, |rng, _| {
        let bytes = input(rng, &lines);
        let mut s = Stream::new();
        s.push(&bytes, |_| accepted += 1);
        dropped += s.counters.dropped();
        Ok(())
    });
    // BC-3412: one replayed case holds a few rows.
    if perfy_testkit::prop::whole_campaigns() {
        assert!(accepted > 1_000, "{accepted}");
        assert!(dropped > 1_000, "{dropped}");
    }
}
