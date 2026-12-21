//! The mutation and arbitrary-bytes campaigns of the event payload decoder (`Event::decode`, item 520), as the other
//! store blobs have them (testing.md, "Store blob and process-name decoders"): 10^5 cases each in the default tier,
//! 10^6 in `slow`, over the payloads of every kind.

use super::*;
use perfy_testkit::{Rng, check};

/// Every event kind, in code order: a kind added to [`EventKind::from_code`] joins the campaigns, and the match of
/// [`valid_event`] must then build its events.
fn kinds() -> Vec<EventKind> {
    (0..=i64::from(u8::MAX))
        .filter_map(EventKind::from_code)
        .collect()
}

/// Kind codes that no build knows, read in place of a row's kind by the mutation campaign.
const UNKNOWN_CODES: [i64; 6] = [0, -1, 255, 256, i64::MIN, i64::MAX];

/// A `u64` that favours the edges (0, 1, the largest, small and large values): the bits of an edgy `i64`.
fn edgy_u64(rng: &mut Rng) -> u64 {
    rng.edgy_i64() as u64
}

/// A text of at most `max` bytes: empty, at its limit or of a length between, of ASCII letters mostly, with spaces,
/// characters of 2, 3 and 4 bytes, and C0 control characters where `controls` holds (the decoder reads the texts of
/// annotations, marks and SIDs as any UTF-8; inventory values have no control character).
fn any_text(rng: &mut Rng, max: usize, controls: bool) -> String {
    let len = match rng.below(4) {
        0 => 0,
        1 => max,
        _ => rng.below(max as u64 + 1) as usize,
    };
    let mut text = String::with_capacity(len);
    while text.len() < len {
        let c = match rng.below(10) {
            0 => ['\u{e9}', '\u{20ac}', '\u{1f600}'][rng.below(3) as usize],
            1 if controls => char::from(rng.below(0x20) as u8),
            1 => ' ',
            _ => char::from(b'a' + rng.below(26) as u8),
        };
        // A character longer than the bytes left gives way to a one-byte one.
        text.push(if text.len() + c.len_utf8() <= len {
            c
        } else {
            'x'
        });
    }
    text
}

/// A valid inventory key: dotted words of `a-z`, `0-9` and `_`, of 1 to `MAX_KEY` bytes (the two limits more often).
fn any_key(rng: &mut Rng) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    let len = match rng.below(4) {
        0 => 1,
        1 => inventory::MAX_KEY,
        _ => 1 + rng.below(inventory::MAX_KEY as u64) as usize,
    };
    let mut key = String::with_capacity(len);
    while key.len() < len {
        // A dot only between two characters of words.
        if key.len() + 1 < len && !key.is_empty() && !key.ends_with('.') && rng.chance(0.15) {
            key.push('.');
        } else {
            key.push(char::from(CHARS[rng.below(CHARS.len() as u64) as usize]));
        }
    }
    key
}

/// A history choice: one of the Settings codes 1-7 in 8 cases in 10, else any code from 1 to 255, as the decoder
/// reads them.
fn choice(rng: &mut Rng) -> u8 {
    let top = if rng.chance(0.8) { 7 } else { 255 };
    1 + rng.below(top) as u8
}

/// A valid event of `kind`: times, counts and codes that favour the edges, optional parts present or not, texts empty,
/// at their limits or between.
fn valid_event(rng: &mut Rng, kind: EventKind) -> Event {
    let ts = Timestamp::from_micros(rng.edgy_i64());
    match kind {
        EventKind::TimeStep => Event::TimeStep {
            ts,
            group: rng.chance(0.5).then(|| GroupId(rng.edgy_i64() as u16)),
            delta_us: rng.edgy_i64(),
        },
        EventKind::DiskFull => Event::DiskFull {
            ts,
            until: Timestamp::from_micros(rng.edgy_i64()),
            dropped_frames: edgy_u64(rng),
        },
        EventKind::Quarantine => Event::Quarantine {
            ts,
            quarantine_id: rng.edgy_i64(),
        },
        EventKind::Suspend => Event::Suspend { ts },
        EventKind::Resume => Event::Resume {
            ts,
            suspended_at: rng
                .chance(0.5)
                .then(|| Timestamp::from_micros(rng.edgy_i64())),
            assumed: rng.chance(0.5),
        },
        EventKind::InventoryChange => {
            let key = any_key(rng);
            // Bit 0: an old value; bit 1: a new value; never neither.
            let present = 1 + rng.below(3);
            let old = (present & 1 != 0).then(|| any_text(rng, inventory::MAX_VALUE, false));
            let new = (present & 2 != 0).then(|| any_text(rng, inventory::MAX_VALUE, false));
            Event::InventoryChange { ts, key, old, new }
        }
        EventKind::Annotation => Event::Annotation {
            ts,
            // At or after its start: 0 to the largest distance.
            to: Timestamp::from_micros(ts.micros().saturating_add(rng.edgy_i64() & i64::MAX)),
            kind: rng.below(256) as u8,
            text: any_text(rng, MAX_ANNOTATION_BYTES, true),
            sid: any_text(rng, MAX_SID_BYTES, true),
        },
        EventKind::Mark => {
            let stop = rng.chance(0.5);
            // A run result only on a stop, a CPU time only with a run.
            let run = (stop && rng.chance(0.6)).then(|| RunRecord {
                wall_us: edgy_u64(rng),
                exit_code: rng.edgy_i64() as u32,
                cpu_us: rng.chance(0.5).then(|| edgy_u64(rng)),
            });
            let root = rng.chance(0.5).then(|| RunRoot {
                pid: edgy_u64(rng),
                create_time: rng.edgy_i64(),
            });
            Event::Mark {
                ts,
                stop,
                label: any_text(rng, MAX_LABEL_BYTES, true),
                sid: any_text(rng, MAX_SID_BYTES, true),
                run,
                root,
            }
        }
        EventKind::RecordingChange => Event::RecordingChange {
            ts,
            on: rng.chance(0.5),
            sid: any_text(rng, MAX_SID_BYTES, true),
        },
        EventKind::RetentionChange => Event::RetentionChange {
            ts,
            old: choice(rng),
            new: choice(rng),
            sid: any_text(rng, MAX_SID_BYTES, true),
        },
    }
}

/// Whether `event`, decoded from the row `(ts, kind, payload)`, is valid: it has the row's time and kind; its texts
/// are within their limits; an inventory change has a valid key and one or two valid values; an annotation ends at
/// or after its start; a mark has a run result only on a stop; a history change has no choice 0; and `payload` is
/// its own encoding (conventions.md §2.4: `encode(decode(b)) == b` for every accepted input).
fn check_valid(event: &Event, ts: i64, kind: i64, payload: &[u8]) -> Result<(), String> {
    let sid_fits = |sid: &str| sid.len() <= MAX_SID_BYTES;
    let rules = match event {
        Event::InventoryChange { key, old, new, .. } => {
            inventory::is_valid_key(key)
                && (old.is_some() || new.is_some())
                && [old, new]
                    .into_iter()
                    .flatten()
                    .all(|v| inventory::is_valid_value(v))
        }
        Event::Annotation {
            ts: start,
            to,
            text,
            sid,
            ..
        } => to >= start && text.len() <= MAX_ANNOTATION_BYTES && sid_fits(sid),
        Event::Mark {
            stop,
            label,
            sid,
            run,
            ..
        } => (*stop || run.is_none()) && label.len() <= MAX_LABEL_BYTES && sid_fits(sid),
        Event::RecordingChange { sid, .. } => sid_fits(sid),
        Event::RetentionChange { old, new, sid, .. } => *old != 0 && *new != 0 && sid_fits(sid),
        Event::TimeStep { .. }
        | Event::DiskFull { .. }
        | Event::Quarantine { .. }
        | Event::Suspend { .. }
        | Event::Resume { .. } => true,
    };
    let valid = rules
        && event.ts().micros() == ts
        && event.kind() as i64 == kind
        && event.payload() == payload;
    valid.then_some(()).ok_or_else(|| {
        format!("accepted {event:?} from the row of kind {kind} at {ts}: {payload:02x?}")
    })
}

/// The refusals of a field that comes after the first field of a payload, whatever its kind: a text (its length or
/// its bytes), the kind code of an annotation, the exit code of a run. A history choice is not one of them (it is the
/// first field or the second).
const LATER_FIELDS: [&str; 7] = [
    "inventory key",
    "inventory value",
    "annotation kind",
    "annotation text",
    "caller SID",
    "mark label",
    "exit code above u32",
];

/// Whether `outcome` shows that a kind's decoder read its payload past the first field (the bits, the state, the
/// first value or time), and so past the kind code and the payload's length check: it decoded the payload, found bytes
/// after its last field, or refused a later field ([`LATER_FIELDS`]). A lower bound: a varint or a text cut short and
/// an overlong varint are not counted, wherever they are.
fn past_first_field(outcome: &Result<Event, DecodeError>) -> bool {
    match outcome {
        Ok(_) | Err(DecodeError::TrailingBytes) => true,
        Err(DecodeError::Invalid(what) | DecodeError::TooLarge { what, .. }) => {
            LATER_FIELDS.contains(what)
        }
        Err(_) => false,
    }
}

/// How a campaign forms the payload of a case from a valid payload of its kind ([`valid_event`]).
#[derive(Debug, Clone, Copy)]
enum Form {
    /// Mutated by [`crate::procs::tests::mutate`] (bit flips, edge bytes, extreme varints inserted or written over a
    /// varint, truncation; one case in twenty unchanged), with 1 to 3 arbitrary bytes inserted anywhere in half the
    /// cases; a tenth of the rows read as another kind or as a kind no build knows.
    Mutated,
    /// A start of the payload (in half the cases at most its first 4 bytes, else any length, none or all), then
    /// arbitrary bytes: up to 64, or in half the cases as many as the rest of the payload and up to 64 more, so that
    /// they stand in for its later fields. Each of the first 3 is kept below 8 in 7 cases in 10, so that the bits,
    /// states and lengths they land on stay small often enough to reach the fields after them. One case in 50 has
    /// arbitrary bytes beyond the cap.
    ArbitraryTail,
}

/// What the cases of one kind came to.
#[derive(Debug, Default, Clone, Copy)]
struct Tally {
    cases: u64,
    decoded: u64,
    refused: u64,
    /// Decoded, or refused past the payload's first field ([`past_first_field`]).
    reached: u64,
}

/// Runs `cases` cases of `form` over the payloads of every kind; returns, per kind in code order, what the rows of
/// that kind came to, and the count of rows of an unknown kind. A case fails, with its replay seed, when the decoder
/// panics, accepts a payload into an event that is not valid ([`check_valid`]), or refuses a payload longer than the
/// cap, or else a row of an unknown kind, for another reason than the refusal `Event::decode` makes first.
fn campaign(name: &str, cases: u64, form: Form) -> (Vec<(EventKind, Tally)>, u64) {
    let kinds = kinds();
    let mut tallies: Vec<(EventKind, Tally)> =
        kinds.iter().map(|k| (*k, Tally::default())).collect();
    let mut unknown = 0u64;
    check(name, cases, |rng, _| {
        let kind = kinds[rng.below(kinds.len() as u64) as usize];
        let event = valid_event(rng, kind);
        let valid = event.payload();
        let (code, payload) = match form {
            Form::Mutated => {
                let mut payload = crate::procs::tests::mutate(rng, &valid);
                if rng.chance(0.5) {
                    let at = rng.below(payload.len() as u64 + 1) as usize;
                    let n = 1 + rng.below(3) as usize;
                    payload.splice(at..at, rng.bytes(n));
                }
                let code = if !rng.chance(0.1) {
                    kind as i64
                } else if rng.chance(0.5) {
                    // A payload of one kind read as another's.
                    kinds[rng.below(kinds.len() as u64) as usize] as i64
                } else {
                    UNKNOWN_CODES[rng.below(UNKNOWN_CODES.len() as u64) as usize]
                };
                (code, payload)
            }
            Form::ArbitraryTail => {
                let start = if rng.chance(0.5) {
                    valid.len().min(4)
                } else {
                    valid.len()
                };
                let cut = rng.below(start as u64 + 1) as usize;
                let rest = valid.len() - cut;
                let len = if rng.chance(0.02) {
                    (MAX_PAYLOAD + 1).saturating_sub(cut) + rng.below(16) as usize
                } else if rng.chance(0.5) {
                    rest + rng.below(65) as usize
                } else {
                    rng.below(65) as usize
                };
                let mut tail = rng.bytes(len);
                for b in tail.iter_mut().take(3) {
                    if rng.chance(0.7) {
                        *b %= 8;
                    }
                }
                let mut payload = valid;
                payload.truncate(cut);
                payload.extend_from_slice(&tail);
                (kind as i64, payload)
            }
        };
        let ts = event.ts().micros();
        let outcome = std::panic::catch_unwind(|| Event::decode(ts, code, &payload))
            .map_err(|_| format!("the decoder panicked on kind {code} at {ts}: {payload:02x?}"))?;
        let row_kind = EventKind::from_code(code);
        // The refusals before any kind's decoder, in the order `Event::decode` makes them.
        let first = if payload.len() > MAX_PAYLOAD {
            Some(TOO_LONG)
        } else if row_kind.is_none() {
            Some(DecodeError::Invalid("unknown event kind"))
        } else {
            None
        };
        if let Some(want) = first
            && outcome.as_ref().err() != Some(&want)
        {
            return Err(format!(
                "{outcome:?} instead of {want:?} for kind {code}, {} bytes",
                payload.len()
            ));
        }
        if let Ok(decoded) = &outcome {
            check_valid(decoded, ts, code, &payload)?;
        }
        match row_kind.and_then(|k| tallies.iter_mut().find(|(t, _)| *t == k)) {
            Some((_, t)) => {
                t.cases += 1;
                t.decoded += u64::from(outcome.is_ok());
                t.refused += u64::from(outcome.is_err());
                t.reached += u64::from(past_first_field(&outcome));
            }
            None => unknown += 1,
        }
        Ok(())
    });
    (tallies, unknown)
}

/// The least shares of each kind's cases that a campaign's guard asks for, each from 0 to 1.
#[derive(Debug, Clone, Copy)]
struct Least {
    /// Reached the kind's decoder past the payload's first field ([`past_first_field`]).
    reached: f64,
    decoded: f64,
    refused: f64,
}

/// The kinds whose cases fall short of `least`, with their tallies: none when every kind has cases and meets it.
fn short_of(tallies: &[(EventKind, Tally)], least: Least) -> Vec<(EventKind, Tally)> {
    tallies
        .iter()
        .copied()
        .filter(|(_, t)| {
            let share = |n: u64| n as f64 / t.cases.max(1) as f64;
            t.cases == 0
                || share(t.reached) < least.reached
                || share(t.decoded) < least.decoded
                || share(t.refused) < least.refused
        })
        .collect()
}

/// The guard of the mutation campaigns: in every kind, at least 30 % of the cases reach its decoder past the payload's
/// first field, at least 2 % decode and at least 50 % are refused (both accepted and refused inputs occur). Measured
/// on 2026-12-21, in the 10^5 cases of the default tier and the 10^6 of `slow` alike: 43 % (Resume) to 100 %
/// (Suspend) reached, 3.8 % (InventoryChange) to 18 % (Quarantine) decoded, 82 % (Quarantine) to 96 %
/// (InventoryChange) refused.
const MUTATED_LEAST: Least = Least {
    reached: 0.3,
    decoded: 0.02,
    refused: 0.5,
};

/// The guard of the arbitrary-bytes campaigns: in every kind, at least 40 % of the cases reach its decoder past the
/// payload's first field; arbitrary bytes seldom decode. Measured on 2026-12-21, in the 10^5 cases of the default tier
/// and the 10^6 of `slow` alike: 55 % (Annotation) to 98 % (Suspend, whose cases beyond the cap are the rest).
const ARBITRARY_LEAST: Least = Least {
    reached: 0.4,
    decoded: 0.0,
    refused: 0.0,
};

/// The events the campaigns start from: each decodes from its payload, of at most `MAX_PAYLOAD` bytes, to itself and is
/// valid ([`check_valid`]), so that the campaigns mutate valid payloads and their check of what the decoder accepts
/// holds on the unchanged ones.
#[test]
fn the_campaigns_start_from_valid_payloads() {
    let kinds = kinds();
    check("event-payload-valid", 10_000, |rng, _| {
        let kind = kinds[rng.below(kinds.len() as u64) as usize];
        let event = valid_event(rng, kind);
        let payload = event.payload();
        let back = Event::decode(event.ts().micros(), kind as i64, &payload);
        if back.as_ref() != Ok(&event) || payload.len() > MAX_PAYLOAD {
            return Err(format!("{event:?}: {back:?} from {} bytes", payload.len()));
        }
        check_valid(&event, event.ts().micros(), kind as i64, &payload)
    });
}

/// Item 520: mutated payloads of every kind (garbage inserted, extreme varints, truncations, a payload read as another
/// kind or an unknown one) never make the decoder panic, and what it accepts is a valid event of the row's kind whose
/// encoding is the payload. The guard ([`MUTATED_LEAST`]) keeps the campaign from stopping at the first byte.
#[test]
fn mutated_payloads_never_panic() {
    let (tallies, unknown) = campaign("event-payload-mutation", 100_000, Form::Mutated);
    // BC-3412: one replayed case gathers one kind's outcome.
    if perfy_testkit::prop::whole_campaigns() {
        let short = short_of(&tallies, MUTATED_LEAST);
        assert!(
            short.is_empty(),
            "short of {MUTATED_LEAST:?}: {short:?}; every kind: {tallies:?}; unknown kinds: {unknown}"
        );
    }
}

/// The parser campaign of conventions.md §2.4 for the event payloads: [`mutated_payloads_never_panic`] in 10^6 cases.
#[test]
fn slow_mutated_payloads_never_panic_in_a_million_cases() {
    let (tallies, unknown) = campaign("event-payload-mutation-slow", 1_000_000, Form::Mutated);
    if perfy_testkit::prop::whole_campaigns() {
        let short = short_of(&tallies, MUTATED_LEAST);
        assert!(
            short.is_empty(),
            "short of {MUTATED_LEAST:?}: {short:?}; every kind: {tallies:?}; unknown kinds: {unknown}"
        );
    }
}

/// Item 520: arbitrary bytes after a valid start of every kind's payload never make the decoder panic, and what it
/// accepts is a valid event of the row's kind whose encoding is the payload. The guard ([`ARBITRARY_LEAST`]) keeps
/// the campaign from stopping at the first byte.
#[test]
fn payloads_with_arbitrary_bytes_never_panic() {
    let (tallies, _) = campaign("event-payload-arbitrary", 100_000, Form::ArbitraryTail);
    // BC-3412: one replayed case gathers one kind's outcome.
    if perfy_testkit::prop::whole_campaigns() {
        let short = short_of(&tallies, ARBITRARY_LEAST);
        assert!(
            short.is_empty(),
            "short of {ARBITRARY_LEAST:?}: {short:?}; every kind: {tallies:?}"
        );
    }
}

/// The arbitrary-bytes campaign of conventions.md §2.4 for the event payloads:
/// [`payloads_with_arbitrary_bytes_never_panic`] in 10^6 cases.
#[test]
fn slow_payloads_with_arbitrary_bytes_never_panic_in_a_million_cases() {
    let (tallies, _) = campaign(
        "event-payload-arbitrary-slow",
        1_000_000,
        Form::ArbitraryTail,
    );
    if perfy_testkit::prop::whole_campaigns() {
        let short = short_of(&tallies, ARBITRARY_LEAST);
        assert!(
            short.is_empty(),
            "short of {ARBITRARY_LEAST:?}: {short:?}; every kind: {tallies:?}"
        );
    }
}
