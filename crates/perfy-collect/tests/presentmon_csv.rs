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
    assert!(accepted > 1_000, "{accepted}");
    assert!(dropped > 1_000, "{dropped}");
}
