//! Protocol 11 of the UI pipe (item 585): `QuerySeriesNotRead` and `QuerySeriesCoverageNotRead` and their replies, the
//! `QuerySeries` and `QuerySeriesCoverage` replies followed by the query's range and, per series, the spans whose
//! stored data were not read; their layout, caps and rules in both directions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_testkit::check;
use perfy_wire::codec::{DecodeError, EncodeError, Wire, Writer, to_bytes};
use perfy_wire::frame::MAX_RESPONSE_PAYLOAD;
use perfy_wire::timeline::{NotReadCause, NotReadSpan};
use perfy_wire::ui::*;

fn t(s: i64) -> Timestamp {
    Timestamp::from_secs(1_790_000_000 + s)
}

fn us(s: i64) -> i64 {
    t(s).micros()
}

fn query() -> SeriesQuery {
    SeriesQuery {
        ids: vec![SeriesId(1), SeriesId(2)],
        from: t(0),
        to: t(3600),
        px: 600,
    }
}

/// A `QuerySeries` reply of two series over `[t(0), t(3600))`: series 1 with one column and a gap `[t(600), t(1200))`,
/// series 2 empty.
fn data() -> SeriesData {
    SeriesData {
        tier: Tier::Raw,
        series: vec![
            SeriesEnvelope {
                id: SeriesId(1),
                columns: vec![Column {
                    index: 0,
                    first: 1.0,
                    min: 1.0,
                    max: 1.0,
                    last: 1.0,
                }],
                gaps: vec![Gap {
                    from: t(600),
                    to: t(1200),
                    reason: GapReason::Unknown,
                }],
            },
            SeriesEnvelope {
                id: SeriesId(2),
                columns: Vec::new(),
                gaps: Vec::new(),
            },
        ],
    }
}

fn span(from: i64, to: i64, cause: NotReadCause) -> NotReadSpan {
    NotReadSpan {
        from: t(from),
        to: t(to),
        cause,
    }
}

/// A `SeriesDataNotRead` reply of [`data`] with `first`'s spans for series 1 and none for series 2.
fn reply(first: Vec<NotReadSpan>, left_out: u32) -> ServerMessage {
    ServerMessage::Reply {
        req_id: 7,
        reply: Reply::SeriesDataNotRead(Box::new(SeriesDataNotRead {
            data: data(),
            not_read: ChartNotRead {
                from: t(0),
                to: t(3600),
                series: vec![
                    SeriesNotRead {
                        spans: first,
                        left_out,
                    },
                    SeriesNotRead::default(),
                ],
            },
        })),
    }
}

/// A reply's payload written field by field: tag 0x97, req_id, the `QuerySeries` reply's body as tag 0x86 carries
/// it, the range (zigzag timestamps in µs), the count of series, then per series its spans (from and to as zigzag
/// timestamps in µs, the cause code) and its count left out; series 2 has neither.
fn raw_reply(range: (i64, i64), spans: &[(i64, i64, u8)], left_out: u32) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(0x97);
    w.varint(7);
    w.bytes(&to_bytes(&data()).expect("encodes"));
    range.0.encode(&mut w).expect("time");
    range.1.encode(&mut w).expect("time");
    w.varint(2);
    w.varint(spans.len() as u64);
    for (from, to, cause) in spans {
        from.encode(&mut w).expect("time");
        to.encode(&mut w).expect("time");
        w.u8(*cause);
    }
    left_out.encode(&mut w).expect("count");
    w.varint(0);
    w.varint(0);
    w.into_vec()
}

fn whole() -> (i64, i64) {
    (us(0), us(3600))
}

fn refused(bytes: &[u8]) -> DecodeError {
    ServerMessage::from_payload(bytes).expect_err("refused")
}

#[test]
fn the_requests_are_series_queries_under_tags_0x1c_and_0x1d() {
    let body = |request| {
        ClientMessage { req_id: 7, request }
            .to_payload()
            .expect("encodes")
    };
    let old = body(Request::QuerySeries(query()));
    for (request, tag) in [
        (Request::QuerySeriesNotRead(query()), 0x1C),
        (Request::QuerySeriesCoverageNotRead(query()), 0x1D),
    ] {
        let new = body(request.clone());
        assert_eq!(new.first(), Some(&tag));
        assert_eq!(new.get(1..), old.get(1..), "the same body as QuerySeries");
        assert_eq!(
            ClientMessage::from_payload(&new).map(|m| m.request),
            Ok(request)
        );
    }
}

#[test]
fn the_reply_has_the_documented_layout_and_round_trips() {
    let r = reply(
        vec![
            span(600, 900, NotReadCause::Undecodable),
            span(900, 1200, NotReadCause::Quarantined),
        ],
        0,
    );
    let bytes = r.to_payload().expect("encodes");
    assert_eq!(
        bytes,
        raw_reply(whole(), &[(us(600), us(900), 1), (us(900), us(1200), 2)], 0)
    );
    assert_eq!(ServerMessage::from_payload(&bytes), Ok(r));
    // Without a span: the QuerySeries reply, the range and an empty list per series.
    let empty = reply(Vec::new(), 0);
    let bytes = empty.to_payload().expect("encodes");
    assert_eq!(bytes, raw_reply(whole(), &[], 0));
    assert_eq!(ServerMessage::from_payload(&bytes), Ok(empty));
}

/// The coverage form is the `QuerySeriesCoverage` reply's body byte for byte under tag 0x98, then the same part.
#[test]
fn the_coverage_reply_is_the_coverage_body_then_the_spans() {
    let coverage = SeriesCoverage {
        tier: Tier::Minute,
        series: vec![CountEnvelope {
            id: SeriesId(1),
            period_us: 1_000_000,
            columns: Vec::new(),
            gaps: Vec::new(),
        }],
    };
    let not_read = ChartNotRead {
        from: t(0),
        to: t(3600),
        series: vec![SeriesNotRead {
            spans: vec![span(0, 60, NotReadCause::Undecodable)],
            left_out: 0,
        }],
    };
    let msg = ServerMessage::Reply {
        req_id: 7,
        reply: Reply::SeriesCoverageNotRead(Box::new(SeriesCoverageNotRead {
            data: coverage.clone(),
            not_read: not_read.clone(),
        })),
    };
    let bytes = msg.to_payload().expect("encodes");
    let mut w = Writer::new();
    w.u8(0x98);
    w.varint(7);
    w.bytes(&to_bytes(&coverage).expect("encodes"));
    us(0).encode(&mut w).expect("time");
    us(3600).encode(&mut w).expect("time");
    w.varint(1);
    w.varint(1);
    us(0).encode(&mut w).expect("time");
    us(60).encode(&mut w).expect("time");
    w.u8(1);
    w.varint(0);
    assert_eq!(bytes, w.into_vec());
    assert_eq!(ServerMessage::from_payload(&bytes), Ok(msg));
}

#[test]
fn chart_not_read_replies_round_trip_on_random_values() {
    check("wire-v11-round-trip", 300, |rng, _| {
        let q = ClientMessage {
            req_id: fixtures::u64v(rng),
            request: if rng.chance(0.5) {
                Request::QuerySeriesNotRead(fixtures::series_query(rng))
            } else {
                Request::QuerySeriesCoverageNotRead(fixtures::series_query(rng))
            },
        };
        let bytes = q.to_payload().map_err(|e| e.to_string())?;
        if ClientMessage::from_payload(&bytes).as_ref() != Ok(&q) {
            return Err(format!("{q:?} did not round-trip"));
        }
        let r = ServerMessage::Reply {
            req_id: fixtures::u64v(rng),
            reply: if rng.chance(0.5) {
                Reply::SeriesDataNotRead(Box::new(fixtures::series_data_not_read(rng)))
            } else {
                Reply::SeriesCoverageNotRead(Box::new(fixtures::series_coverage_not_read(rng)))
            },
        };
        let bytes = r.to_payload().map_err(|e| e.to_string())?;
        if ServerMessage::from_payload(&bytes).as_ref() != Ok(&r) {
            return Err("a chart reply with its not-read spans did not round-trip".to_owned());
        }
        // Item 539: the frame is built in a buffer of its final size.
        let frame = r.to_frame().map_err(|e| e.to_string())?;
        if frame.capacity() != frame.len() {
            return Err(format!(
                "a frame of {} bytes was built in a buffer of {}",
                frame.len(),
                frame.capacity()
            ));
        }
        Ok(())
    });
}

/// A hostile reply: its name, its range (µs), the spans of series 1 (from and to in µs, the cause code), its count left
/// out and the error.
type Case = (
    &'static str,
    (i64, i64),
    Vec<(i64, i64, u8)>,
    u32,
    DecodeError,
);

/// Hostile spans are refused on decode with an exact error each, never a panic: reversed or empty, outside the range,
/// overlapping or out of order, an unknown cause, a count left out of a list that is not full, a range that does not
/// end after it starts.
#[test]
fn hostile_spans_are_refused_with_an_exact_error() {
    let invalid = |what| DecodeError::Invalid(what);
    let cases: [Case; 11] = [
        (
            "reversed",
            whole(),
            vec![(us(120), us(60), 1)],
            0,
            invalid("a not-read span does not end after it starts"),
        ),
        (
            "empty",
            whole(),
            vec![(us(60), us(60), 1)],
            0,
            invalid("a not-read span does not end after it starts"),
        ),
        (
            "before the range",
            whole(),
            vec![(us(-1), us(60), 1)],
            0,
            invalid("a not-read span lies outside the range"),
        ),
        (
            "after the range",
            whole(),
            vec![(us(3500), us(3601), 2)],
            0,
            invalid("a not-read span lies outside the range"),
        ),
        (
            "absurd times",
            whole(),
            vec![(i64::MIN, i64::MAX, 1)],
            0,
            invalid("a not-read span lies outside the range"),
        ),
        (
            "overlapping",
            whole(),
            vec![(us(60), us(120), 1), (us(119), us(200), 1)],
            0,
            invalid("not-read spans overlap or are out of order"),
        ),
        (
            "out of order",
            whole(),
            vec![(us(200), us(300), 1), (us(60), us(120), 1)],
            0,
            invalid("not-read spans overlap or are out of order"),
        ),
        (
            "an unknown cause",
            whole(),
            vec![(us(60), us(120), 3)],
            0,
            DecodeError::UnknownTag {
                what: "not-read cause",
                tag: 3,
            },
        ),
        (
            "left out of a list that is not full",
            whole(),
            vec![(us(60), us(120), 1)],
            5,
            invalid("not-read spans are left out of a list that is not full"),
        ),
        (
            "an empty range",
            (us(0), us(0)),
            Vec::new(),
            0,
            invalid("the not-read range does not end after it starts"),
        ),
        (
            "a reversed range",
            (us(3600), us(0)),
            Vec::new(),
            0,
            invalid("the not-read range does not end after it starts"),
        ),
    ];
    for (name, range, spans, left, error) in cases {
        assert_eq!(refused(&raw_reply(range, &spans, left)), error, "{name}");
    }
}

/// The spans are given once for each envelope: one entry too few or too many is refused.
#[test]
fn spans_not_given_once_per_envelope_are_refused() {
    let invalid =
        DecodeError::Invalid("not-read spans are not given once for each series envelope");
    for count in [0_u64, 1, 3] {
        let mut w = Writer::new();
        w.u8(0x97);
        w.varint(7);
        w.bytes(&to_bytes(&data()).expect("encodes"));
        us(0).encode(&mut w).expect("time");
        us(3600).encode(&mut w).expect("time");
        w.varint(count);
        for _ in 0..count {
            w.varint(0);
            w.varint(0);
        }
        assert_eq!(refused(&w.into_vec()), invalid, "{count} entries");
    }
    let mut short = reply(Vec::new(), 0);
    if let ServerMessage::Reply {
        reply: Reply::SeriesDataNotRead(r),
        ..
    } = &mut short
    {
        r.not_read.series.pop();
    }
    assert_eq!(
        short.to_payload().map(|_| ()),
        Err(EncodeError::Invalid(
            "not-read spans are not given once for each series envelope"
        ))
    );
}

/// The caps: 256 spans per series decode, with a count of the rest; 257 are refused before any is read, and so is a
/// count of series past 64.
#[test]
fn more_spans_than_the_caps_are_refused_with_an_exact_error() {
    let full: Vec<(i64, i64, u8)> = (0..MAX_SERIES_NOT_READ as i64)
        .map(|i| (us(i * 2), us(i * 2 + 1), 1))
        .collect();
    assert!(ServerMessage::from_payload(&raw_reply(whole(), &full, u32::MAX)).is_ok());
    let mut over = full.clone();
    over.push((us(3500), us(3501), 1));
    assert_eq!(
        refused(&raw_reply(whole(), &over, 0)),
        DecodeError::TooLarge {
            what: "not-read spans",
            max: MAX_SERIES_NOT_READ as u64,
        }
    );
    // Counts past the caps with nothing behind them: refused on the count, before any allocation.
    let head = || {
        let mut w = Writer::new();
        w.u8(0x97);
        w.varint(7);
        w.bytes(&to_bytes(&data()).expect("encodes"));
        us(0).encode(&mut w).expect("time");
        us(3600).encode(&mut w).expect("time");
        w
    };
    let mut w = head();
    w.varint(u64::MAX);
    assert_eq!(
        refused(&w.into_vec()),
        DecodeError::TooLarge {
            what: "not-read series",
            max: MAX_QUERY_IDS as u64,
        }
    );
    let mut w = head();
    w.varint(2);
    w.varint(u64::MAX);
    assert_eq!(
        refused(&w.into_vec()),
        DecodeError::TooLarge {
            what: "not-read spans",
            max: MAX_SERIES_NOT_READ as u64,
        }
    );
    // Trailing bytes after the last count.
    let mut long = raw_reply(whole(), &[], 0);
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
    let over: Vec<NotReadSpan> = (0..=MAX_SERIES_NOT_READ as i64)
        .map(|i| span(i * 2, i * 2 + 1, NotReadCause::Quarantined))
        .collect();
    assert_eq!(
        reply(over, 0).to_payload().map(|_| ()),
        Err(EncodeError::TooLarge {
            what: "not-read spans",
            max: MAX_SERIES_NOT_READ as u64,
        })
    );
}

/// Both replies filled to every cap (64 series of 8,192 columns and 1,024 gaps of the widest values, and 256 spans
/// per series of the widest times, each with the widest count left out) fit the 16 MiB frame, decode to themselves and
/// are built in a buffer of their final size.
#[test]
fn the_replies_filled_to_every_cap_fit_in_a_response_frame() {
    let (from, to) = (i64::MIN / 2, i64::MAX / 2);
    let step = (to - from) / MAX_SERIES_NOT_READ as i64;
    let spans = || SeriesNotRead {
        spans: (0..MAX_SERIES_NOT_READ as i64)
            .map(|i| NotReadSpan {
                from: Timestamp::from_micros(from + i * step),
                to: Timestamp::from_micros(from + (i + 1) * step),
                cause: NotReadCause::Quarantined,
            })
            .collect(),
        left_out: u32::MAX,
    };
    let not_read = ChartNotRead {
        from: Timestamp::from_micros(from),
        to: Timestamp::from_micros(to),
        series: (0..MAX_QUERY_IDS).map(|_| spans()).collect(),
    };
    let gaps: Vec<Gap> = (0..MAX_GAPS as i64)
        .map(|i| Gap {
            from: Timestamp::from_micros(i64::MIN + 2 * i),
            to: Timestamp::from_micros(i64::MAX - 2 * i),
            reason: GapReason::Unknown,
        })
        .collect();
    let column = |index| Column {
        index,
        first: f32::MAX,
        min: f32::MIN,
        max: f32::MAX,
        last: f32::MAX,
    };
    let coverage = SeriesCoverage {
        tier: Tier::Hour,
        series: (0..MAX_QUERY_IDS as u32)
            .map(|i| CountEnvelope {
                id: SeriesId(u32::MAX - i),
                period_us: MAX_PERIOD_US,
                columns: (0..MAX_QUERY_PX)
                    .map(|index| CountColumn {
                        mean: MeanColumn {
                            column: column(index),
                            mean: 0.0,
                        },
                        samples: u32::MAX,
                    })
                    .collect(),
                gaps: gaps.clone(),
            })
            .collect(),
    };
    let (data, _, _) = coverage.clone().split();
    for reply in [
        Reply::SeriesDataNotRead(Box::new(SeriesDataNotRead {
            data,
            not_read: not_read.clone(),
        })),
        Reply::SeriesCoverageNotRead(Box::new(SeriesCoverageNotRead {
            data: coverage,
            not_read,
        })),
    ] {
        let msg = ServerMessage::Reply {
            req_id: u64::MAX,
            reply,
        };
        let frame = msg
            .to_frame()
            .expect("a cap-valid reply fits the 16 MiB frame");
        assert!(frame.len() <= MAX_RESPONSE_PAYLOAD + 4);
        assert_eq!(frame.capacity(), frame.len());
        assert!(ServerMessage::from_frame(&frame).is_ok_and(|back| back == msg));
    }
}
