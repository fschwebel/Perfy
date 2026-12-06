//! Protocol 9 of the UI pipe (item 479, DEC-251): `QueryRecords` and its `Records` reply, their layout, caps and rules
//! in both directions, and the version constants.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_testkit::check;
use perfy_wire::codec::{DecodeError, EncodeError, Wire, Writer};
use perfy_wire::frame::{MAX_REQUEST_PAYLOAD, MAX_RESPONSE_PAYLOAD};
use perfy_wire::records::*;
use perfy_wire::ui::*;

fn ids(list: &[u32]) -> Vec<SeriesId> {
    list.iter().copied().map(SeriesId).collect()
}

fn query(groups: Vec<RecordGroup>) -> ClientMessage {
    ClientMessage {
        req_id: 7,
        request: Request::QueryRecords(RecordsQuery { groups }),
    }
}

fn group(component: Component, list: &[u32]) -> RecordGroup {
    RecordGroup {
        component,
        ids: ids(list),
    }
}

fn reply(groups: Vec<GroupRecord>) -> ServerMessage {
    ServerMessage::Reply {
        req_id: 7,
        reply: Reply::Records(Records { groups }),
    }
}

/// A request's payload written field by field: tag, req_id, then per group the component code and the ids.
fn raw_query(groups: &[(u8, &[u32])]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(0x1A);
    w.varint(7);
    w.varint(groups.len() as u64);
    for (component, list) in groups {
        w.u8(*component);
        w.varint(list.len() as u64);
        for id in *list {
            w.varint(u64::from(*id));
        }
    }
    w.into_vec()
}

/// One group of a raw reply: `since` (µs) and the record (`at` in µs and the mean's f32 bits).
type RawRecord = (Option<i64>, Option<(i64, u32)>);

/// A reply's payload written field by field: per group `since` (option of a zigzag timestamp) and the record (option
/// of `at` and the mean's f32 bits).
fn raw_reply(groups: &[RawRecord]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(0x95);
    w.varint(7);
    w.varint(groups.len() as u64);
    for (since, record) in groups {
        match since {
            None => w.u8(0),
            Some(t) => {
                w.u8(1);
                t.encode(&mut w).expect("time");
            }
        }
        match record {
            None => w.u8(0),
            Some((at, bits)) => {
                w.u8(1);
                at.encode(&mut w).expect("time");
                w.bytes(&bits.to_le_bytes());
            }
        }
    }
    w.into_vec()
}

#[test]
fn the_records_messages_have_the_documented_layout_and_round_trip() {
    let q = query(vec![
        group(Component::Drives, &[12, 13]),
        group(Component::NetworkAdapters, &[40]),
        group(Component::ProcessorAndGraphics, &[2, 300]),
    ]);
    let bytes = q.to_payload().expect("encodes");
    assert_eq!(
        bytes,
        raw_query(&[(1, &[12, 13]), (2, &[40]), (3, &[2, 300])])
    );
    assert_eq!(ClientMessage::from_payload(&bytes), Ok(q));
    let r = reply(vec![
        GroupRecord {
            since: Some(Timestamp::from_micros(1_000)),
            record: Some(MinuteRecord {
                at: Timestamp::from_micros(60_000_000),
                mean: 2.8e8,
            }),
        },
        GroupRecord {
            since: None,
            record: None,
        },
    ]);
    let bytes = r.to_payload().expect("encodes");
    assert_eq!(
        bytes,
        raw_reply(&[
            (Some(1_000), Some((60_000_000, 2.8e8f32.to_bits()))),
            (None, None)
        ])
    );
    assert_eq!(ServerMessage::from_payload(&bytes), Ok(r));
    // A reply without groups is a reply (the service answers each group it was asked).
    let empty = reply(Vec::new());
    let bytes = empty.to_payload().expect("encodes");
    assert_eq!(ServerMessage::from_payload(&bytes), Ok(empty));
}

#[test]
fn records_messages_round_trip_on_random_values() {
    check("wire-v9-round-trip", 2_000, |rng, _| {
        let q = ClientMessage {
            req_id: fixtures::u64v(rng),
            request: Request::QueryRecords(fixtures::records_query(rng)),
        };
        let bytes = q.to_payload().map_err(|e| e.to_string())?;
        if ClientMessage::from_payload(&bytes).as_ref() != Ok(&q) {
            return Err(format!("{q:?} did not round-trip"));
        }
        let r = ServerMessage::Reply {
            req_id: fixtures::u64v(rng),
            reply: Reply::Records(fixtures::records(rng)),
        };
        let bytes = r.to_payload().map_err(|e| e.to_string())?;
        if ServerMessage::from_payload(&bytes).as_ref() != Ok(&r) {
            return Err(format!("{r:?} did not round-trip"));
        }
        Ok(())
    });
}

fn refused(bytes: &[u8]) -> DecodeError {
    ClientMessage::from_payload(bytes).expect_err("refused")
}

/// Every rule of a query is checked on decode (bytes no encoder writes) and on encode.
#[test]
fn malformed_queries_are_refused_both_ways() {
    let sixteen: Vec<u32> = (1..=16).collect();
    let seventeen: Vec<u32> = (1..=17).collect();
    let eleven: Vec<u32> = (100..=110).collect();
    // No group, a group without a series, ids not strictly increasing or twice.
    assert!(matches!(refused(&raw_query(&[])), DecodeError::Invalid(_)));
    assert!(matches!(
        refused(&raw_query(&[(1, &[])])),
        DecodeError::Invalid(_)
    ));
    assert!(matches!(
        refused(&raw_query(&[(1, &[5, 4])])),
        DecodeError::Invalid(_)
    ));
    assert!(matches!(
        refused(&raw_query(&[(1, &[5, 5])])),
        DecodeError::Invalid(_)
    ));
    // An unknown component.
    for code in [0u8, 4, 255] {
        assert!(
            matches!(
                refused(&raw_query(&[(code, &[1])])),
                DecodeError::UnknownTag { .. }
            ),
            "component {code}"
        );
    }
    // 16 ids per group, 4 groups and 32 ids in all are the caps.
    assert!(ClientMessage::from_payload(&raw_query(&[(1, &sixteen), (2, &sixteen)])).is_ok());
    assert!(matches!(
        refused(&raw_query(&[(1, &seventeen)])),
        DecodeError::TooLarge { .. }
    ));
    let five: Vec<(u8, &[u32])> = (0..5).map(|_| (1u8, &[1u32][..])).collect();
    assert!(matches!(
        refused(&raw_query(&five)),
        DecodeError::TooLarge { .. }
    ));
    assert!(matches!(
        refused(&raw_query(&[(1, &sixteen), (2, &sixteen), (3, &[1])])),
        DecodeError::Invalid(_)
    ));
    assert!(matches!(
        refused(&raw_query(&[(1, &eleven), (2, &eleven), (3, &eleven)])),
        DecodeError::Invalid(_)
    ));
    // Trailing bytes.
    let mut long = raw_query(&[(1, &[1])]);
    long.push(0);
    assert!(ClientMessage::from_payload(&long).is_err());
    // The encoder refuses the same.
    for groups in [
        vec![],
        vec![group(Component::Drives, &[])],
        vec![group(Component::Drives, &[3, 2])],
        vec![group(Component::Drives, &[3, 3])],
        vec![group(Component::Drives, &seventeen)],
        vec![
            group(Component::Drives, &sixteen),
            group(Component::NetworkAdapters, &sixteen),
            group(Component::ProcessorAndGraphics, &[1]),
        ],
        (0..5).map(|_| group(Component::Drives, &[1])).collect(),
    ] {
        let n = groups.len();
        assert!(
            matches!(
                query(groups).to_payload(),
                Err(EncodeError::Invalid(_) | EncodeError::TooLarge { .. })
            ),
            "{n} groups"
        );
    }
}

/// A record before the change it follows, a mean that is not finite, more than 4 groups and trailing bytes are
/// refused; the encoder refuses the same.
#[test]
fn malformed_replies_are_refused_both_ways() {
    let ok = |groups: &[RawRecord]| ServerMessage::from_payload(&raw_reply(groups)).is_ok();
    assert!(ok(&[(Some(60), Some((60, 1.0f32.to_bits())))]));
    assert!(!ok(&[(Some(61), Some((60, 1.0f32.to_bits())))]));
    for bits in [
        f32::NAN.to_bits(),
        f32::INFINITY.to_bits(),
        f32::NEG_INFINITY.to_bits(),
    ] {
        assert!(!ok(&[(None, Some((60, bits)))]), "{bits:#x}");
    }
    let five: Vec<RawRecord> = vec![(None, None); 5];
    assert!(!ok(&five));
    let mut long = raw_reply(&[(None, None)]);
    long.push(0);
    assert!(ServerMessage::from_payload(&long).is_err());
    let before = GroupRecord {
        since: Some(Timestamp::from_micros(61)),
        record: Some(MinuteRecord {
            at: Timestamp::from_micros(60),
            mean: 1.0,
        }),
    };
    assert!(reply(vec![before]).to_payload().is_err());
    let nan = GroupRecord {
        since: None,
        record: Some(MinuteRecord {
            at: Timestamp::from_micros(60),
            mean: f32::NAN,
        }),
    };
    assert!(reply(vec![nan]).to_payload().is_err());
    let none = GroupRecord {
        since: None,
        record: None,
    };
    assert!(reply(vec![none; 5]).to_payload().is_err());
}

/// The largest query and reply fit their frames by far (ipc.md §6.4: at most 180 and 116 bytes).
#[test]
fn a_query_and_a_reply_at_every_cap_fit_their_frames() {
    // 4 groups of 8 ids of the largest values: the most groups and ids a query carries.
    let full: Vec<RecordGroup> = (0..4)
        .map(|g| RecordGroup {
            component: Component::Drives,
            ids: (0..8)
                .map(|i| SeriesId(u32::MAX - 64 + g * 8 + i))
                .collect(),
        })
        .collect();
    let bytes = ClientMessage {
        req_id: u64::MAX,
        request: Request::QueryRecords(RecordsQuery { groups: full }),
    }
    .to_payload()
    .expect("encodes");
    assert!(bytes.len() <= MAX_REQUEST_PAYLOAD);
    assert_eq!(bytes.len(), 180);
    let record = GroupRecord {
        since: Some(Timestamp::from_micros(i64::MIN)),
        record: Some(MinuteRecord {
            at: Timestamp::from_micros(i64::MAX),
            mean: f32::MAX,
        }),
    };
    let bytes = ServerMessage::Reply {
        req_id: u64::MAX,
        reply: Reply::Records(Records {
            groups: vec![record; MAX_RECORD_GROUPS],
        }),
    }
    .to_payload()
    .expect("encodes");
    assert!(bytes.len() <= MAX_RESPONSE_PAYLOAD);
    assert_eq!(bytes.len(), 116);
}

/// Each component code is stable (append-only).
#[test]
fn the_component_codes_are_stable() {
    assert_eq!(
        Component::ALL.iter().map(|c| c.code()).collect::<Vec<_>>(),
        [1, 2, 3]
    );
}
