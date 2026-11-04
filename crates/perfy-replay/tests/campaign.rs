//! Arbitrary-bytes campaigns for the trace reader (docs/dev/conventions.md §2.4).
//!
//! Inputs are random bytes (half of them starting with the magic, some followed by a plausible record
//! prefix) and mutations of valid traces (bit flips, byte changes, insertions, deletions, truncations,
//! duplicated spans), with and without process rows. Properties: the reader never panics, and every
//! accepted input is written back to exactly the same bytes (an input of an older version is the canonical
//! layout of that version, and is written as the canonical layout of the current one). The default tier runs 100 000 cases; the `slow_` campaign runs
//! 1 000 000 cases, multiplied by `PERFY_TEST_CASES_SCALE`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_replay::trace::{FORMAT_VERSION, MAGIC, Trace, TraceReader};
use perfy_testkit::check;
use perfy_testkit::rng::Rng;
use std::panic::{AssertUnwindSafe, catch_unwind};

fn random_input(rng: &mut Rng) -> Vec<u8> {
    let len = if rng.chance(0.9) {
        rng.below(64) as usize
    } else {
        rng.below(2048) as usize
    };
    let mut bytes = Vec::new();
    if rng.chance(0.5) {
        bytes.extend_from_slice(&MAGIC);
        if rng.chance(0.5) {
            let record = rng.below(len as u64 + 1) as u32;
            bytes.extend_from_slice(&record.to_le_bytes());
            bytes.push(fixtures::pick(rng, &[0x01, 0x02, 0x03, 0x04]));
        }
    }
    let mut tail = rng.bytes(len);
    // Small values make short, valid-looking varints, counts and markers more likely.
    for b in tail.iter_mut() {
        if rng.chance(0.5) {
            *b &= 0x03;
        }
    }
    bytes.extend_from_slice(&tail);
    bytes
}

fn mutate(rng: &mut Rng, mut bytes: Vec<u8>) -> Vec<u8> {
    let rounds = 1 + rng.below(4);
    for _ in 0..rounds {
        let len = bytes.len() as u64;
        match rng.below(7) {
            0 if len > 0 => {
                let i = rng.below(len) as usize;
                bytes[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len) as usize;
                bytes[i] = fixtures::pick(rng, &[0x00, 0x01, 0x02, 0x03, 0x7f, 0x80, 0xff]);
            }
            2 => {
                let i = rng.below(len + 1) as usize;
                bytes.insert(i, rng.next_u64() as u8);
            }
            3 if len > 0 => {
                let i = rng.below(len) as usize;
                bytes.remove(i);
            }
            4 => bytes.truncate(rng.below(len + 1) as usize),
            5 if len > 0 => {
                let start = rng.below(len) as usize;
                let end = start + rng.below(len - start as u64 + 1) as usize;
                let span = bytes[start..end].to_vec();
                bytes.splice(end..end, span);
            }
            _ => bytes.push(rng.next_u64() as u8),
        }
    }
    bytes
}

fn input(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.5) {
        random_input(rng)
    } else {
        let valid = fixtures::trace(rng)
            .to_bytes()
            .expect("generated traces encode");
        mutate(rng, valid)
    }
}

fn property(rng: &mut Rng) -> Result<(), String> {
    let bytes = input(rng);
    let decoded = catch_unwind(AssertUnwindSafe(|| Trace::from_bytes(&bytes)))
        .map_err(|_| format!("reader panicked on {bytes:02x?}"))?;
    if let Ok(trace) = decoded {
        let again = trace
            .to_bytes()
            .map_err(|e| format!("accepted {bytes:02x?} but cannot write it again: {e}"))?;
        let version = TraceReader::new(&bytes[..])
            .map_err(|e| format!("accepted, but the header does not read again: {e}"))?
            .version();
        if version == FORMAT_VERSION {
            if again != bytes {
                return Err(format!("accepted a non-canonical input {bytes:02x?}"));
            }
        } else {
            let layout =
                |v| fixtures::raw_trace_version(v, &trace.header, &trace.frames, &trace.processes);
            if bytes != layout(version) || again != layout(FORMAT_VERSION) {
                return Err(format!(
                    "accepted a non-canonical version {version} input {bytes:02x?}"
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn reader_survives_arbitrary_bytes() {
    check("trace-reader-campaign", 100_000, |rng, _| property(rng));
}

#[test]
fn slow_reader_survives_a_million_arbitrary_inputs() {
    check("trace-reader-campaign-slow", 1_000_000, |rng, _| {
        property(rng)
    });
}

#[test]
fn campaign_produces_accepted_inputs() {
    // Guards the campaign itself: inputs must sometimes be accepted, or the canonical-form property
    // would hold vacuously.
    let mut accepted = 0u32;
    let mut with_rows = 0u32;
    let mut rng = Rng::new(7);
    for _ in 0..20_000 {
        if let Ok(t) = Trace::from_bytes(&input(&mut rng)) {
            accepted += 1;
            with_rows += u32::from(!t.processes.is_empty());
        }
    }
    assert!(
        with_rows > 20,
        "only {with_rows} accepted inputs hold process rows"
    );
    // About 1 % of the inputs are accepted (196 of 20 000 when written); most mutations break a rule.
    assert!(accepted > 100, "only {accepted} accepted inputs");
}
