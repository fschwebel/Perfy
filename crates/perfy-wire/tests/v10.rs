//! Protocol 10 of the UI pipe (item 531): `TimelineNotRead` and its reply, the `Timeline` reply followed by the spans
//! of its range whose stored labels were not read; their layout, caps and rules in both directions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_model::time::Timestamp;
use perfy_testkit::check;
use perfy_wire::codec::{DecodeError, EncodeError, Wire, Writer, to_bytes};
use perfy_wire::timeline::*;
use perfy_wire::ui::*;

fn t(s: i64) -> Timestamp {
    Timestamp::from_secs(1_790_000_000 + s)
}

/// A Timeline reply of `[t(0), t(600))` with one run, `[t(0), t(60))`.
fn timeline() -> TimelineReply {
    TimelineReply {
        from: t(0),
        to: t(600),
        per: TimelinePer::Second,
        workload: None,
        runs: vec![TimelineRun {
            from: t(0),
            to: t(60),
            seconds: 60,
            state: LabelState::Idle,
            limiter: None,
            also_on: Vec::new(),
            workload: None,
            confidence: None,
            reason: None,
            tags: Vec::new(),
        }],
        runs_left_out: 0,
        episodes: Vec::new(),
        episodes_left_out: 0,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    }
}

fn span(from: i64, to: i64, cause: NotReadCause) -> NotReadSpan {
    NotReadSpan {
        from: t(from),
        to: t(to),
        cause,
    }
}

fn reply(not_read: Vec<NotReadSpan>, not_read_left_out: u32) -> ServerMessage {
    ServerMessage::Reply {
        req_id: 7,
        reply: Reply::TimelineNotRead(Box::new(TimelineNotRead {
            reply: timeline(),
            not_read,
            not_read_left_out,
        })),
    }
}

/// A reply's payload written field by field: tag, req_id, the `Timeline` reply's body as tag 0x8C carries it, the spans
/// (from and to as zigzag timestamps in µs, the cause code) and the count left out.
fn raw_reply(spans: &[(i64, i64, u8)], left_out: u32) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(0x96);
    w.varint(7);
    w.bytes(&to_bytes(&timeline()).expect("encodes"));
    w.varint(spans.len() as u64);
    for (from, to, cause) in spans {
        from.encode(&mut w).expect("time");
        to.encode(&mut w).expect("time");
        w.u8(*cause);
    }
    left_out.encode(&mut w).expect("count");
    w.into_vec()
}

fn us(s: i64) -> i64 {
    t(s).micros()
}

/// A hostile reply: its name, its spans (from and to in µs, the cause code), the count left out and the error.
type Case = (&'static str, Vec<(i64, i64, u8)>, u32, DecodeError);

fn refused(bytes: &[u8]) -> DecodeError {
    ServerMessage::from_payload(bytes).expect_err("refused")
}

#[test]
fn the_request_is_a_timeline_request_under_tag_0x1b() {
    let query = TimelineRequest {
        from: t(0),
        to: t(600),
        per: TimelinePer::Minute,
        workload: Some(2),
    };
    let new = ClientMessage {
        req_id: 7,
        request: Request::TimelineNotRead(query),
    }
    .to_payload()
    .expect("encodes");
    let old = ClientMessage {
        req_id: 7,
        request: Request::Timeline(query),
    }
    .to_payload()
    .expect("encodes");
    assert_eq!(new.first(), Some(&0x1B));
    assert_eq!(old.first(), Some(&0x0F));
    assert_eq!(new.get(1..), old.get(1..), "the same body");
    assert_eq!(
        ClientMessage::from_payload(&new).map(|m| m.request),
        Ok(Request::TimelineNotRead(query))
    );
}

#[test]
fn the_reply_has_the_documented_layout_and_round_trips() {
    let r = reply(
        vec![
            span(60, 120, NotReadCause::Undecodable),
            span(120, 300, NotReadCause::Quarantined),
        ],
        0,
    );
    let bytes = r.to_payload().expect("encodes");
    assert_eq!(
        bytes,
        raw_reply(&[(us(60), us(120), 1), (us(120), us(300), 2)], 0)
    );
    assert_eq!(ServerMessage::from_payload(&bytes), Ok(r));
    // Without a span: the Timeline reply and two zeros.
    let empty = reply(Vec::new(), 0);
    let bytes = empty.to_payload().expect("encodes");
    assert_eq!(bytes, raw_reply(&[], 0));
    assert_eq!(ServerMessage::from_payload(&bytes), Ok(empty));
}

#[test]
fn timeline_not_read_replies_round_trip_on_random_values() {
    check("wire-v10-round-trip", 2_000, |rng, _| {
        let q = ClientMessage {
            req_id: fixtures::u64v(rng),
            request: Request::TimelineNotRead(fixtures::timeline_request(rng)),
        };
        let bytes = q.to_payload().map_err(|e| e.to_string())?;
        if ClientMessage::from_payload(&bytes).as_ref() != Ok(&q) {
            return Err(format!("{q:?} did not round-trip"));
        }
        let r = ServerMessage::Reply {
            req_id: fixtures::u64v(rng),
            reply: Reply::TimelineNotRead(Box::new(fixtures::timeline_not_read(rng))),
        };
        let bytes = r.to_payload().map_err(|e| e.to_string())?;
        if ServerMessage::from_payload(&bytes).as_ref() != Ok(&r) {
            return Err("a TimelineNotRead reply did not round-trip".to_owned());
        }
        Ok(())
    });
}

/// Hostile spans are refused on decode with an exact error each, never a panic: reversed or empty, outside the range,
/// overlapping or out of order, an unknown cause, more than the cap, a count left out of a list that is not full.
#[test]
fn hostile_spans_are_refused_with_an_exact_error() {
    let invalid = |what| DecodeError::Invalid(what);
    let cases: [Case; 9] = [
        (
            "reversed",
            vec![(us(120), us(60), 1)],
            0,
            invalid("a not-read span does not end after it starts"),
        ),
        (
            "empty",
            vec![(us(60), us(60), 1)],
            0,
            invalid("a not-read span does not end after it starts"),
        ),
        (
            "before the range",
            vec![(us(-1), us(60), 1)],
            0,
            invalid("a not-read span lies outside the range"),
        ),
        (
            "after the range",
            vec![(us(500), us(601), 2)],
            0,
            invalid("a not-read span lies outside the range"),
        ),
        (
            "absurd times",
            vec![(i64::MIN, i64::MAX, 1)],
            0,
            invalid("a not-read span lies outside the range"),
        ),
        (
            "overlapping",
            vec![(us(60), us(120), 1), (us(119), us(200), 1)],
            0,
            invalid("not-read spans overlap or are out of order"),
        ),
        (
            "out of order",
            vec![(us(200), us(300), 1), (us(60), us(120), 1)],
            0,
            invalid("not-read spans overlap or are out of order"),
        ),
        (
            "an unknown cause",
            vec![(us(60), us(120), 3)],
            0,
            DecodeError::UnknownTag {
                what: "not-read cause",
                tag: 3,
            },
        ),
        (
            "left out of a list that is not full",
            vec![(us(60), us(120), 1)],
            5,
            invalid("not-read spans are left out of a list that is not full"),
        ),
    ];
    for (name, spans, left, error) in cases {
        assert_eq!(refused(&raw_reply(&spans, left)), error, "{name}");
    }
    // A cause code of 0 is unknown too.
    assert_eq!(
        refused(&raw_reply(&[(us(60), us(120), 0)], 0)),
        DecodeError::UnknownTag {
            what: "not-read cause",
            tag: 0
        }
    );
}

/// The cap: 256 spans decode, with a count of the rest; 257 are refused before any is read.
#[test]
fn more_spans_than_the_cap_are_refused_with_an_exact_error() {
    let full: Vec<(i64, i64, u8)> = (0..MAX_NOT_READ as i64)
        .map(|i| (us(i * 2), us(i * 2 + 1), 1))
        .collect();
    assert!(ServerMessage::from_payload(&raw_reply(&full, u32::MAX)).is_ok());
    let mut over = full.clone();
    over.push((us(590), us(591), 1));
    assert_eq!(
        refused(&raw_reply(&over, 0)),
        DecodeError::TooLarge {
            what: "not-read spans",
            max: MAX_NOT_READ as u64,
        }
    );
    // A count past the cap with no span behind it: refused on the count, before any allocation.
    let mut w = Writer::new();
    w.u8(0x96);
    w.varint(7);
    w.bytes(&to_bytes(&timeline()).expect("encodes"));
    w.varint(u64::MAX);
    assert_eq!(
        refused(&w.into_vec()),
        DecodeError::TooLarge {
            what: "not-read spans",
            max: MAX_NOT_READ as u64,
        }
    );
    // Trailing bytes after the count.
    let mut long = raw_reply(&[], 0);
    long.push(0);
    assert_eq!(refused(&long), DecodeError::TrailingBytes);
}

/// The encoder refuses what the decoder refuses, with the same words.
#[test]
fn the_encoder_refuses_hostile_spans() {
    let invalid = |what| Err(EncodeError::Invalid(what));
    let cases = [
        (
            vec![span(120, 60, NotReadCause::Undecodable)],
            0,
            invalid("a not-read span does not end after it starts"),
        ),
        (
            vec![span(-1, 60, NotReadCause::Undecodable)],
            0,
            invalid("a not-read span lies outside the range"),
        ),
        (
            vec![
                span(60, 120, NotReadCause::Undecodable),
                span(100, 200, NotReadCause::Quarantined),
            ],
            0,
            invalid("not-read spans overlap or are out of order"),
        ),
        (
            vec![span(60, 120, NotReadCause::Undecodable)],
            1,
            invalid("not-read spans are left out of a list that is not full"),
        ),
    ];
    for (spans, left, error) in cases {
        assert_eq!(reply(spans, left).to_payload().map(|_| ()), error);
    }
    let over: Vec<NotReadSpan> = (0..=MAX_NOT_READ as i64)
        .map(|i| span(i * 2, i * 2 + 1, NotReadCause::Quarantined))
        .collect();
    assert_eq!(
        reply(over, 0).to_payload().map(|_| ()),
        Err(EncodeError::TooLarge {
            what: "not-read spans",
            max: MAX_NOT_READ as u64,
        })
    );
}

/// The cause codes are stable (append-only).
#[test]
fn the_not_read_cause_codes_are_stable() {
    assert_eq!(
        NotReadCause::ALL
            .iter()
            .map(|c| c.code())
            .collect::<Vec<_>>(),
        [1, 2]
    );
}
