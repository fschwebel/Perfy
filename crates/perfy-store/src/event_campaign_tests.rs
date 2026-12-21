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

/// A length of `min` to `max` bytes: one of the two in half the cases, else any length between.
fn any_len(rng: &mut Rng, min: usize, max: usize) -> usize {
    match rng.below(4) {
        0 => min,
        1 => max,
        _ => min + rng.below((max - min) as u64 + 1) as usize,
    }
}

/// A text of `len` bytes, of ASCII letters mostly, with spaces, characters of 2, 3 and 4 bytes, and C0 control
/// characters where `controls` holds (the decoder reads the texts of annotations, marks and SIDs as any UTF-8;
/// inventory values have no control character).
fn text_of(rng: &mut Rng, len: usize, controls: bool) -> String {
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

/// A text of at most `max` bytes ([`any_len`], [`text_of`]): empty, at its limit or of a length between.
fn any_text(rng: &mut Rng, max: usize, controls: bool) -> String {
    let len = any_len(rng, 0, max);
    text_of(rng, len, controls)
}

/// A key of `len` bytes (at least 1) that the inventory accepts but for its length: dotted words of `a-z`, `0-9` and
/// `_`.
fn key_of(rng: &mut Rng, len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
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

/// A valid inventory key, of 1 to `MAX_KEY` bytes ([`any_len`], [`key_of`]).
fn any_key(rng: &mut Rng) -> String {
    let len = any_len(rng, 1, inventory::MAX_KEY);
    key_of(rng, len)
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

/// The text fields of the event payloads. In a share of their cases the campaigns start from an event with one of its
/// texts over its limit ([`over_limit`]), so that what the decoder accepts meets the texts' limits ([`check_valid`])
/// and its refusal of a text by its size is asserted ([`Over`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextField {
    InventoryKey,
    InventoryOld,
    InventoryNew,
    AnnotationText,
    AnnotationSid,
    MarkLabel,
    MarkSid,
    RecordingSid,
    HistorySid,
}

impl TextField {
    const ALL: [TextField; 9] = [
        TextField::InventoryKey,
        TextField::InventoryOld,
        TextField::InventoryNew,
        TextField::AnnotationText,
        TextField::AnnotationSid,
        TextField::MarkLabel,
        TextField::MarkSid,
        TextField::RecordingSid,
        TextField::HistorySid,
    ];

    /// The kind whose payload holds the text.
    fn kind(self) -> EventKind {
        match self {
            TextField::InventoryKey | TextField::InventoryOld | TextField::InventoryNew => {
                EventKind::InventoryChange
            }
            TextField::AnnotationText | TextField::AnnotationSid => EventKind::Annotation,
            TextField::MarkLabel | TextField::MarkSid => EventKind::Mark,
            TextField::RecordingSid => EventKind::RecordingChange,
            TextField::HistorySid => EventKind::RetentionChange,
        }
    }

    /// The name the decoder gives the text when it refuses its length, and its limit in bytes.
    fn limit(self) -> (&'static str, usize) {
        match self {
            TextField::InventoryKey => ("inventory key", inventory::MAX_KEY),
            TextField::InventoryOld | TextField::InventoryNew => {
                ("inventory value", inventory::MAX_VALUE)
            }
            TextField::AnnotationText => ("annotation text", MAX_ANNOTATION_BYTES),
            TextField::MarkLabel => ("mark label", MAX_LABEL_BYTES),
            TextField::AnnotationSid
            | TextField::MarkSid
            | TextField::RecordingSid
            | TextField::HistorySid => ("caller SID", MAX_SID_BYTES),
        }
    }

    /// The text's field in `event`, an event of the text's kind (none for another kind); an absent inventory value is
    /// made present.
    fn field(self, event: &mut Event) -> Option<&mut String> {
        match (self, event) {
            (TextField::InventoryKey, Event::InventoryChange { key, .. }) => Some(key),
            (TextField::InventoryOld, Event::InventoryChange { old, .. }) => {
                Some(old.get_or_insert_default())
            }
            (TextField::InventoryNew, Event::InventoryChange { new, .. }) => {
                Some(new.get_or_insert_default())
            }
            (TextField::AnnotationText, Event::Annotation { text, .. }) => Some(text),
            (TextField::MarkLabel, Event::Mark { label, .. }) => Some(label),
            (TextField::AnnotationSid, Event::Annotation { sid, .. })
            | (TextField::MarkSid, Event::Mark { sid, .. })
            | (TextField::RecordingSid, Event::RecordingChange { sid, .. })
            | (TextField::HistorySid, Event::RetentionChange { sid, .. }) => Some(sid),
            _ => None,
        }
    }

    /// A text of `len` bytes that the text's field accepts but for its length.
    fn any(self, rng: &mut Rng, len: usize) -> String {
        match self {
            TextField::InventoryKey => key_of(rng, len),
            TextField::InventoryOld | TextField::InventoryNew => text_of(rng, len, false),
            _ => text_of(rng, len, true),
        }
    }
}

/// A text over its limit in the event a case starts from. A payload that holds the bytes of that event's payload up to
/// the end of the text's length, in a row of the event's kind and within the cap, must be refused by the text's size
/// ([`Over::refusal`]) whatever follows that length: the decoder reads the fields in order and checks a length before
/// it reads the bytes (`Reader::count`).
#[derive(Debug, Clone, Copy)]
struct Over {
    text: TextField,
    /// Where the text's length ends in the event's payload.
    length_end: usize,
}

impl Over {
    fn refusal(self) -> DecodeError {
        let (what, max) = self.text.limit();
        DecodeError::TooLarge {
            what,
            max: max as u64,
        }
    }
}

/// Makes one of the texts of `event` 1 to 16 bytes longer than its limit, of characters that its field accepts, and
/// says where the text's length ends in the event's payload; none for a kind without a text.
fn over_limit(rng: &mut Rng, event: &mut Event) -> Option<Over> {
    let texts: Vec<TextField> = TextField::ALL
        .into_iter()
        .filter(|t| t.kind() == event.kind())
        .collect();
    if texts.is_empty() {
        return None;
    }
    let text = texts[rng.below(texts.len() as u64) as usize];
    let len = text.limit().1 + 1 + rng.below(16) as usize;
    *text.field(event)? = String::new();
    let empty = event.payload();
    *text.field(event)? = text.any(rng, len);
    let payload = event.payload();
    // The text's length starts where the payload first differs from the one with the text empty: a length of 0 is the
    // byte 0, a longer one starts with another byte.
    let start = empty
        .iter()
        .zip(&payload)
        .take_while(|(a, b)| a == b)
        .count();
    Some(Over {
        text,
        length_end: start + varint_len(len as u64),
    })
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

/// How a campaign forms the payload of a case from the payload of its event: a valid event of its kind
/// ([`valid_event`]), and in one case in 10 whose kind has a text, the same event with one text 1 to 16 bytes over its
/// limit ([`over_limit`]).
#[derive(Debug, Clone, Copy)]
enum Form {
    /// In one case in 10, one of the low 5 bits of the first byte flipped and the rest unchanged: the bits of a
    /// resume, an inventory change or a mark, the state of a recording change, the first history choice, or the low
    /// bits of a kind's first value. Otherwise mutated by [`crate::procs::tests::mutate`] (bit flips, edge bytes,
    /// extreme varints inserted or written over a varint, truncation; one case in twenty unchanged), with 1 to 3
    /// arbitrary bytes inserted anywhere in half the cases. A tenth of the rows read as another kind or as a kind no
    /// build knows.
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

/// What the cases whose event had one text over its limit came to, for that text.
#[derive(Debug, Default, Clone, Copy)]
struct OverTally {
    cases: u64,
    /// The cases whose payload held the text's length ([`Over`]), refused by the text's size as asserted.
    held: u64,
}

/// What a campaign's cases came to.
#[derive(Debug)]
struct Gathered {
    /// Per kind, in code order.
    kinds: Vec<(EventKind, Tally)>,
    /// Per text, in the order of [`TextField::ALL`].
    texts: Vec<(TextField, OverTally)>,
    /// The rows of a kind no build knows.
    unknown: u64,
}

/// Runs `cases` cases of `form` over the payloads of every kind and returns what they came to. A case fails, with its
/// replay seed, when the decoder panics, accepts a payload into an event that is not valid ([`check_valid`]), or
/// refuses for another reason than the refusal `Event::decode` makes first: a payload longer than the cap, else a row
/// of an unknown kind, else a payload that holds the length of a text over its limit ([`Over`]).
fn campaign(name: &str, cases: u64, form: Form) -> Gathered {
    let kinds = kinds();
    let mut gathered = Gathered {
        kinds: kinds.iter().map(|k| (*k, Tally::default())).collect(),
        texts: TextField::ALL
            .iter()
            .map(|t| (*t, OverTally::default()))
            .collect(),
        unknown: 0,
    };
    check(name, cases, |rng, _| {
        let kind = kinds[rng.below(kinds.len() as u64) as usize];
        let mut event = valid_event(rng, kind);
        // A kind without a text keeps its valid event.
        let over = if rng.chance(0.1) {
            over_limit(rng, &mut event)
        } else {
            None
        };
        let encoded = event.payload();
        let (code, payload) = match form {
            Form::Mutated => {
                let payload = if rng.chance(0.1) {
                    // The kinds' bits and states, which `mutate` reaches only where it picks the first byte.
                    let mut payload = encoded.clone();
                    if let Some(b) = payload.first_mut() {
                        *b ^= 1 << rng.below(5);
                    }
                    payload
                } else {
                    let mut payload = crate::procs::tests::mutate(rng, &encoded);
                    if rng.chance(0.5) {
                        let at = rng.below(payload.len() as u64 + 1) as usize;
                        let n = 1 + rng.below(3) as usize;
                        payload.splice(at..at, rng.bytes(n));
                    }
                    payload
                };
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
                    encoded.len().min(4)
                } else {
                    encoded.len()
                };
                let cut = rng.below(start as u64 + 1) as usize;
                let rest = encoded.len() - cut;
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
                let mut payload = encoded.clone();
                payload.truncate(cut);
                payload.extend_from_slice(&tail);
                (kind as i64, payload)
            }
        };
        let ts = event.ts().micros();
        let outcome = std::panic::catch_unwind(|| Event::decode(ts, code, &payload))
            .map_err(|_| format!("the decoder panicked on kind {code} at {ts}: {payload:02x?}"))?;
        let row_kind = EventKind::from_code(code);
        // The text over its limit when the payload holds its length, in a row of the event's kind and within the cap.
        let held = over.filter(|o| {
            code == kind as i64
                && payload.len() <= MAX_PAYLOAD
                && encoded
                    .get(..o.length_end)
                    .is_some_and(|prefix| payload.starts_with(prefix))
        });
        // The refusals before any kind's decoder, in the order `Event::decode` makes them, then the refusal of a text
        // whose length the payload holds.
        let first = if payload.len() > MAX_PAYLOAD {
            Some(TOO_LONG)
        } else if row_kind.is_none() {
            Some(DecodeError::Invalid("unknown event kind"))
        } else {
            held.map(Over::refusal)
        };
        if let Some(want) = first
            && outcome.as_ref().err() != Some(&want)
        {
            return Err(format!(
                "{outcome:?} instead of {want:?} for kind {code} at {ts}, {} bytes: {payload:02x?}",
                payload.len()
            ));
        }
        if let Ok(decoded) = &outcome {
            check_valid(decoded, ts, code, &payload)?;
        }
        match row_kind.and_then(|k| gathered.kinds.iter_mut().find(|(t, _)| *t == k)) {
            Some((_, t)) => {
                t.cases += 1;
                t.decoded += u64::from(outcome.is_ok());
                t.refused += u64::from(outcome.is_err());
                t.reached += u64::from(past_first_field(&outcome));
            }
            None => gathered.unknown += 1,
        }
        if let Some(o) = over
            && let Some((_, t)) = gathered.texts.iter_mut().find(|(t, _)| *t == o.text)
        {
            t.cases += 1;
            t.held += u64::from(held.is_some());
        }
        Ok(())
    });
    gathered
}

/// The least shares that a campaign's guard asks for, each from 0 to 1: of each kind's cases, and of the cases of each
/// text over its limit.
#[derive(Debug, Clone, Copy)]
struct Least {
    /// Reached the kind's decoder past the payload's first field ([`past_first_field`]).
    reached: f64,
    decoded: f64,
    refused: f64,
    /// Held the length of the text over its limit, so that its refusal by size was asserted ([`Over`]).
    held: f64,
}

/// Asserts that every kind and every text of `gathered` meets `least`, and has cases: only when the campaign ran whole
/// (BC-3412: one replayed case gathers one kind's outcome).
fn assert_guard(gathered: &Gathered, least: Least) {
    if !perfy_testkit::prop::whole_campaigns() {
        return;
    }
    let share = |n: u64, cases: u64| n as f64 / cases.max(1) as f64;
    let kinds: Vec<&(EventKind, Tally)> = gathered
        .kinds
        .iter()
        .filter(|(_, t)| {
            t.cases == 0
                || share(t.reached, t.cases) < least.reached
                || share(t.decoded, t.cases) < least.decoded
                || share(t.refused, t.cases) < least.refused
        })
        .collect();
    let texts: Vec<&(TextField, OverTally)> = gathered
        .texts
        .iter()
        .filter(|(_, t)| t.cases == 0 || share(t.held, t.cases) < least.held)
        .collect();
    assert!(
        kinds.is_empty() && texts.is_empty(),
        "short of {least:?}: {kinds:?} {texts:?}; every kind: {:?}; every text: {:?}; unknown kinds: {}",
        gathered.kinds,
        gathered.texts,
        gathered.unknown
    );
}

/// The guard of the mutation campaigns: in every kind, at least 30 % of the cases reach its decoder past the payload's
/// first field, at least 2 % decode and at least 50 % are refused (both accepted and refused inputs occur); of the
/// cases of every text over its limit, at least 15 % hold its length. Measured on 2026-12-21, in the 10^5 cases of the
/// default tier and the 10^6 of `slow` alike: 42 % (Resume) to 100 % (Suspend) reached, 3.1 % (InventoryChange) to
/// 26 % (Quarantine) decoded, 74 % (Quarantine) to 97 % (InventoryChange) refused, and 27 % (an annotation's SID,
/// whose length follows a text of up to 480 bytes) to 79 % (a mark's label, an inventory key) held.
const MUTATED_LEAST: Least = Least {
    reached: 0.3,
    decoded: 0.02,
    refused: 0.5,
    held: 0.15,
};

/// The guard of the arbitrary-bytes campaigns: in every kind, at least 40 % of the cases reach its decoder past the
/// payload's first field (arbitrary bytes seldom decode); of the cases of every text over its limit, at least 15 %
/// hold its length. Measured on 2026-12-21, in the 10^5 cases of the default tier and the 10^6 of `slow` alike: 56 %
/// (Annotation) to 98 % (Suspend, whose cases beyond the cap are the rest) reached, and 26 % (an annotation's SID) to
/// 78 % (a mark's label, an inventory key) held.
const ARBITRARY_LEAST: Least = Least {
    reached: 0.4,
    decoded: 0.0,
    refused: 0.0,
    held: 0.15,
};

/// The events the campaigns start from. A valid one decodes from its payload, of at most `MAX_PAYLOAD` bytes, to
/// itself and is valid ([`check_valid`]), so that the campaigns mutate valid payloads and their check of what the
/// decoder accepts holds on the unchanged ones. The same event with one text over its limit ([`over_limit`]) is
/// refused by that text's size (by the cap when its payload is longer), and so are its payload's bytes up to the end
/// of the text's length, one byte less being cut short: the campaigns' expectation of that refusal starts where the
/// length ends.
#[test]
fn the_campaigns_start_from_valid_payloads_or_a_text_over_its_limit() {
    let kinds = kinds();
    check("event-payload-valid", 10_000, |rng, _| {
        let kind = kinds[rng.below(kinds.len() as u64) as usize];
        let mut event = valid_event(rng, kind);
        let payload = event.payload();
        let ts = event.ts().micros();
        let back = Event::decode(ts, kind as i64, &payload);
        if back.as_ref() != Ok(&event) || payload.len() > MAX_PAYLOAD {
            return Err(format!("{event:?}: {back:?} from {} bytes", payload.len()));
        }
        check_valid(&event, ts, kind as i64, &payload)?;
        let Some(over) = over_limit(rng, &mut event) else {
            return Ok(());
        };
        let payload = event.payload();
        let decode = |n: usize| payload.get(..n).map(|p| Event::decode(ts, kind as i64, p));
        let whole = if payload.len() > MAX_PAYLOAD {
            TOO_LONG
        } else {
            over.refusal()
        };
        let answers = [
            decode(payload.len()),
            decode(over.length_end),
            decode(over.length_end - 1),
        ];
        let wanted = [
            Some(Err(whole)),
            Some(Err(over.refusal())),
            Some(Err(DecodeError::Truncated)),
        ];
        if answers != wanted {
            return Err(format!("{event:?} ({over:?}): {answers:?}"));
        }
        Ok(())
    });
}

/// Item 520: mutated payloads of every kind (garbage inserted, extreme varints, truncations, flipped bits and states, a
/// payload read as another kind or an unknown one, a text over its limit) never make the decoder panic, what it
/// accepts is a valid event of the row's kind whose encoding is the payload, and a payload that holds the length of a
/// text over its limit is refused by that text's size. The guard ([`MUTATED_LEAST`]) keeps the campaign from stopping
/// at the first byte.
#[test]
fn mutated_payloads_never_panic() {
    let gathered = campaign("event-payload-mutation", 100_000, Form::Mutated);
    assert_guard(&gathered, MUTATED_LEAST);
}

/// The parser campaign of conventions.md §2.4 for the event payloads: [`mutated_payloads_never_panic`] in 10^6 cases.
#[test]
fn slow_mutated_payloads_never_panic_in_a_million_cases() {
    let gathered = campaign("event-payload-mutation-slow", 1_000_000, Form::Mutated);
    assert_guard(&gathered, MUTATED_LEAST);
}

/// Item 520: arbitrary bytes after a start of every kind's payload, valid or with a text over its limit, never make
/// the decoder panic, what it accepts is a valid event of the row's kind whose encoding is the payload, and a payload
/// that holds the length of a text over its limit is refused by that text's size. The guard ([`ARBITRARY_LEAST`])
/// keeps the campaign from stopping at the first byte.
#[test]
fn payloads_with_arbitrary_bytes_never_panic() {
    let gathered = campaign("event-payload-arbitrary", 100_000, Form::ArbitraryTail);
    assert_guard(&gathered, ARBITRARY_LEAST);
}

/// The arbitrary-bytes campaign of conventions.md §2.4 for the event payloads:
/// [`payloads_with_arbitrary_bytes_never_panic`] in 10^6 cases.
#[test]
fn slow_payloads_with_arbitrary_bytes_never_panic_in_a_million_cases() {
    let gathered = campaign(
        "event-payload-arbitrary-slow",
        1_000_000,
        Form::ArbitraryTail,
    );
    assert_guard(&gathered, ARBITRARY_LEAST);
}
