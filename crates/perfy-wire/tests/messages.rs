//! UI message set: round trips, canonical form, caps and the rules each decoder enforces.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SourceName};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_testkit::check;
use perfy_wire::advice::{AdviceItem, AdviceReply, CompareReply, CompareRequest, Line};
use perfy_wire::codec::{DecodeError, EncodeError, Writer, from_bytes, to_bytes};
use perfy_wire::frame::{MAX_REQUEST_PAYLOAD, MAX_RESPONSE_PAYLOAD};
use perfy_wire::model::{MAX_DETAIL, MAX_ENTITY_KEY, MAX_FRAME_SAMPLES, MAX_SOURCE_NAME};
use perfy_wire::ui::*;

#[test]
fn client_messages_round_trip_canonically() {
    check("wire-client-round-trip", 20_000, |rng, _| {
        let msg = fixtures::client_message(rng);
        let bytes = msg.to_payload().map_err(|e| format!("{msg:?}: {e}"))?;
        let back = ClientMessage::from_payload(&bytes).map_err(|e| format!("{msg:?}: {e}"))?;
        if back != msg {
            return Err(format!("{msg:?} came back as {back:?}"));
        }
        let again = back.to_payload().map_err(|e| e.to_string())?;
        (again == bytes)
            .then_some(())
            .ok_or_else(|| format!("re-encoding differs for {msg:?}"))
    });
}

#[test]
fn server_messages_round_trip_canonically() {
    check("wire-server-round-trip", 20_000, |rng, _| {
        let msg = fixtures::server_message(rng);
        let bytes = msg.to_payload().map_err(|e| format!("{msg:?}: {e}"))?;
        let back = ServerMessage::from_payload(&bytes).map_err(|e| format!("{msg:?}: {e}"))?;
        if back != msg {
            return Err(format!("{msg:?} came back as {back:?}"));
        }
        let again = back.to_payload().map_err(|e| e.to_string())?;
        (again == bytes)
            .then_some(())
            .ok_or_else(|| format!("re-encoding differs for {msg:?}"))
    });
}

/// Item 539: `to_frame` builds the payload after its prefix in one buffer: the same bytes as the payload framed.
#[test]
fn a_server_frame_is_the_framed_payload() {
    check("wire-server-frame", 20_000, |rng, _| {
        let msg = fixtures::server_message(rng);
        let payload = msg.to_payload().map_err(|e| format!("{msg:?}: {e}"))?;
        let framed =
            perfy_wire::frame::frame(&payload, MAX_RESPONSE_PAYLOAD).map_err(|e| e.to_string())?;
        let frame = msg.to_frame().map_err(|e| format!("{msg:?}: {e}"))?;
        (frame == framed)
            .then_some(())
            .ok_or_else(|| format!("the frame of {msg:?} differs"))
    });
}

/// Item 539: a `SeriesData` reply's `encoded_len` is its encoded length, and its frame is built in a buffer of exactly
/// its size (the buffer doubling as it grew held up to twice a reply of 8 MB).
#[test]
fn a_series_data_frame_is_built_at_its_size() {
    check("wire-series-data-frame-size", 5_000, |rng, _| {
        let data = SeriesData {
            tier: fixtures::pick(rng, Tier::ALL),
            series: (0..fixtures::size(rng, MAX_QUERY_IDS))
                .map(|_| fixtures::envelope(rng))
                .collect(),
        };
        let len = to_bytes(&data).map_err(|e| e.to_string())?.len();
        let msg = ServerMessage::Reply {
            req_id: fixtures::u64v(rng),
            reply: Reply::SeriesData(data.clone()),
        };
        let frame = msg.to_frame().map_err(|e| e.to_string())?;
        (data.encoded_len() == len && frame.capacity() == frame.len())
            .then_some(())
            .ok_or_else(|| {
                format!(
                    "{} bytes counted for {len}; frame of {} in {}",
                    data.encoded_len(),
                    frame.len(),
                    frame.capacity()
                )
            })
    });
}

/// Item 539: the `SeriesMeans` and `SeriesCoverage` replies' `encoded_len` is their encoded length, and their frames
/// are built in buffers of exactly their size, as a `SeriesData` reply's (the window asks up to 7,200 columns).
#[test]
fn means_and_coverage_frames_are_built_at_their_size() {
    check("wire-means-coverage-frame-size", 5_000, |rng, _| {
        let (reply, counted, len) = if rng.chance(0.5) {
            let m = fixtures::series_means(rng);
            let len = to_bytes(&m).map_err(|e| e.to_string())?.len();
            (Reply::SeriesMeans(m.clone()), m.encoded_len(), len)
        } else {
            let c = fixtures::series_coverage(rng);
            let len = to_bytes(&c).map_err(|e| e.to_string())?.len();
            (Reply::SeriesCoverage(c.clone()), c.encoded_len(), len)
        };
        let msg = ServerMessage::Reply {
            req_id: fixtures::u64v(rng),
            reply,
        };
        let frame = msg.to_frame().map_err(|e| e.to_string())?;
        (counted == len && frame.capacity() == frame.len())
            .then_some(())
            .ok_or_else(|| {
                format!(
                    "{counted} bytes counted for {len}; frame of {} in {}",
                    frame.len(),
                    frame.capacity()
                )
            })
    });
}

/// Item 539: the largest `SeriesData` reply of `perfy export` (64 series of 7,200 columns, each with 1,024 gaps) is
/// framed in a buffer of its size. Per series: the id (1 byte), the column count (2), 128 columns of 17 bytes and
/// 7,072 of 18 (indexes from 128 take two bytes), the gap count (2) and 1,024 gaps of 17 bytes: 146,885 bytes; with
/// the prefix (4), the tag (1), `u64::MAX` as req_id (10), the tier (1) and the series count (1): 9,400,657.
#[test]
fn the_largest_export_reply_is_framed_at_its_size() {
    let envelope = |id| SeriesEnvelope {
        id: SeriesId(id),
        columns: (0..7_200)
            .map(|index| Column {
                index,
                first: 1.0,
                min: 0.5,
                max: 2.0,
                last: 1.5,
            })
            .collect(),
        gaps: (0..MAX_GAPS as i64)
            .map(|k| Gap {
                from: Timestamp::from_micros(1_800_000_000_000_000 + k * 2_000_000),
                to: Timestamp::from_micros(1_800_000_000_000_000 + k * 2_000_000 + 1_000_000),
                reason: GapReason::Suspend,
            })
            .collect(),
    };
    let msg = ServerMessage::Reply {
        req_id: u64::MAX,
        reply: Reply::SeriesData(SeriesData {
            tier: Tier::Raw,
            series: (0..64).map(envelope).collect(),
        }),
    };
    let frame = msg.to_frame().expect("fits");
    assert_eq!(
        (frame.len(), frame.capacity()),
        (9_400_657, 9_400_657),
        "the frame's length and its buffer's capacity"
    );
}

#[test]
fn every_strict_prefix_of_a_message_is_refused() {
    // Every cut point of messages up to 256 bytes, and 256 random cut points of longer ones.
    fn cuts(rng: &mut perfy_testkit::rng::Rng, len: usize) -> Vec<usize> {
        if len <= 256 {
            (0..len).collect()
        } else {
            (0..256).map(|_| rng.below(len as u64) as usize).collect()
        }
    }
    check("wire-prefixes-refused", 2_000, |rng, _| {
        let client = fixtures::client_message(rng)
            .to_payload()
            .map_err(|e| e.to_string())?;
        let server = fixtures::server_message(rng)
            .to_payload()
            .map_err(|e| e.to_string())?;
        for cut in cuts(rng, client.len()) {
            if ClientMessage::from_payload(&client[..cut]).is_ok() {
                return Err(format!("prefix {cut} of {client:02x?} accepted"));
            }
        }
        for cut in cuts(rng, server.len()) {
            if ServerMessage::from_payload(&server[..cut]).is_ok() {
                return Err(format!("prefix {cut} of {server:02x?} accepted"));
            }
        }
        Ok(())
    });
}

#[test]
fn a_trailing_byte_is_refused_after_every_message() {
    for (name, msg) in fixtures::examples::client() {
        let mut bytes = msg.to_payload().expect("encodes");
        bytes.push(0);
        assert_eq!(
            ClientMessage::from_payload(&bytes),
            Err(DecodeError::TrailingBytes),
            "{name}"
        );
    }
    for (name, msg) in fixtures::examples::server() {
        let mut bytes = msg.to_payload().expect("encodes");
        bytes.push(0);
        assert_eq!(
            ServerMessage::from_payload(&bytes),
            Err(DecodeError::TrailingBytes),
            "{name}"
        );
    }
}

#[test]
fn messages_sent_in_the_wrong_direction_are_refused() {
    for (name, msg) in fixtures::examples::client() {
        let bytes = msg.to_payload().expect("encodes");
        assert!(
            matches!(
                ServerMessage::from_payload(&bytes),
                Err(DecodeError::UnknownTag { .. })
            ),
            "{name}"
        );
    }
    for (name, msg) in fixtures::examples::server() {
        let bytes = msg.to_payload().expect("encodes");
        assert!(
            matches!(
                ClientMessage::from_payload(&bytes),
                Err(DecodeError::UnknownTag { .. })
            ),
            "{name}"
        );
    }
}

#[test]
fn hello_has_its_frozen_layout() {
    let msg = ClientMessage {
        req_id: 1,
        request: Request::Hello(Hello {
            proto_version: 1,
            build_id: BuildId::new("b1").expect("valid"),
            client_kind: ClientKind::Cli,
        }),
    };
    assert_eq!(
        msg.to_frame().expect("encodes"),
        [7, 0, 0, 0, 0x01, 1, 1, 2, b'b', b'1', 2]
    );
}

#[test]
fn hello_check_requires_exact_version_build_and_an_allowed_kind() {
    let build = BuildId::new("0.1.0+abc").expect("valid");
    let hello = Hello {
        proto_version: PROTO_VERSION,
        build_id: build.clone(),
        client_kind: ClientKind::Ui,
    };
    let ui_pipe = [ClientKind::Ui, ClientKind::Cli];
    assert_eq!(hello.check(PROTO_VERSION, &build, &ui_pipe), Ok(()));
    assert_eq!(
        hello.check(PROTO_VERSION + 1, &build, &ui_pipe),
        Err(ErrorCode::ProtocolMismatch)
    );
    let other = BuildId::new("0.1.0+abd").expect("valid");
    assert_eq!(
        hello.check(PROTO_VERSION, &other, &ui_pipe),
        Err(ErrorCode::ProtocolMismatch)
    );
    assert_eq!(
        hello.check(PROTO_VERSION, &build, &[ClientKind::Agent]),
        Err(ErrorCode::ClientKindNotAllowed)
    );
}

#[test]
fn build_ids_are_short_printable_ascii() {
    assert!(BuildId::new("0.1.0+88b614f").is_ok());
    assert!(BuildId::new("").is_err());
    assert!(BuildId::new("a b").is_err());
    assert!(BuildId::new("é").is_err());
    assert!(BuildId::new(&"x".repeat(MAX_BUILD_ID)).is_ok());
    assert!(BuildId::new(&"x".repeat(MAX_BUILD_ID + 1)).is_err());
    // Bytes on the wire that are not a valid build id are refused.
    let bytes = [0x01, 0x00, 0x01, 0x01, b' ', 0x01];
    assert_eq!(
        ClientMessage::from_payload(&bytes),
        Err(DecodeError::Invalid("build id"))
    );
}

fn long_text(len: usize) -> String {
    "é".repeat(len / 2) + &"x".repeat(len % 2)
}

fn max_status() -> SourceStatus {
    SourceStatus::Unavailable {
        reason: ReasonCode::ExposedToNonAdmins,
        detail: long_text(MAX_DETAIL),
    }
}

fn max_source() -> SourceName {
    SourceName::new(&"z".repeat(MAX_SOURCE_NAME)).expect("valid")
}

fn max_desc() -> SeriesDesc {
    let entity = EntityKey::chip(&"q".repeat(MAX_ENTITY_KEY - 5)).expect("valid");
    assert_eq!(entity.as_str().len(), MAX_ENTITY_KEY);
    SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(&"m".repeat(96)).expect("valid"),
            entity,
            source: max_source(),
        },
        unit: Unit::DecibelMilliwatt,
        kind: perfy_model::identity::SeriesKind::State,
        resolution: Resolution::new(f64::MAX).expect("valid"),
        counter_bits: Some(64),
    }
}

/// Every reply and push filled to every cap, with the largest field values.
fn max_server_messages() -> Vec<ServerMessage> {
    let reply = |reply| ServerMessage::Reply {
        req_id: u64::MAX,
        reply,
    };
    let build = BuildId::new(&"~".repeat(MAX_BUILD_ID)).expect("valid");
    vec![
        reply(Reply::Status(StatusReply {
            state: ServiceState::Stopping,
            config_error: true,
            no_agent_in_session: true,
            sources: vec![
                SourceEntry {
                    source: max_source(),
                    status: max_status(),
                };
                MAX_SOURCES
            ],
        })),
        reply(Reply::Diagnostics(DiagnosticsReply {
            proto_version: u32::MAX,
            build_id: build,
            uptime_us: u64::MAX,
            last_stage_commit: Some(Timestamp::from_micros(i64::MIN)),
            db_bytes: u64::MAX,
            wal_bytes: u64::MAX,
            quick_check: QuickCheck::Failed {
                detail: long_text(MAX_DETAIL),
            },
            providers: vec![
                ProviderDiag {
                    source: max_source(),
                    status: max_status(),
                    samples: u64::MAX,
                    cpu_time_us: u64::MAX,
                };
                MAX_SOURCES
            ],
            process_cpu_time_us: u64::MAX,
            working_set_bytes: u64::MAX,
            private_bytes: u64::MAX,
            stored_samples: u64::MAX,
            stored_sample_bytes: u64::MAX,
        })),
        reply(Reply::Catalog(CatalogReply::Full {
            epoch: u64::MAX,
            series: (0..MAX_CATALOG_SERIES)
                .map(|i| CatalogEntry {
                    id: SeriesId(u32::MAX - (MAX_CATALOG_SERIES - 1 - i) as u32),
                    desc: max_desc(),
                })
                .collect(),
        })),
        reply(Reply::Inventory(Some(InventorySnapshot {
            taken_at: Timestamp::from_micros(i64::MIN),
            items: vec![
                InventoryItem {
                    key: InventoryKey::new(&"k".repeat(MAX_INVENTORY_KEY)).expect("valid"),
                    value: long_text(MAX_INVENTORY_VALUE),
                };
                MAX_INVENTORY_ITEMS
            ],
        }))),
        reply(Reply::SeriesData(SeriesData {
            tier: Tier::Hour,
            series: vec![
                SeriesEnvelope {
                    id: SeriesId(u32::MAX),
                    columns: (0..MAX_QUERY_PX)
                        .map(|index| Column {
                            index,
                            first: f32::MAX,
                            min: f32::MIN,
                            max: f32::MAX,
                            last: f32::MIN,
                        })
                        .collect(),
                    gaps: vec![
                        Gap {
                            from: Timestamp::from_micros(i64::MIN),
                            to: Timestamp::from_micros(i64::MAX),
                            reason: GapReason::TimeStep,
                        };
                        MAX_GAPS
                    ],
                };
                MAX_QUERY_IDS
            ],
        })),
        ServerMessage::Push {
            sub_id: u64::MAX,
            push: Push::Frame(GroupFrame {
                group: GroupId(u16::MAX),
                tick: Timestamp::from_micros(i64::MIN),
                samples: (0..MAX_FRAME_SAMPLES)
                    .map(|i| {
                        (
                            SeriesId(u32::MAX - (MAX_FRAME_SAMPLES - 1 - i) as u32),
                            Sample {
                                value: Some(f64::MIN),
                                flags: SampleFlags::from_bits(63).expect("known"),
                            },
                        )
                    })
                    .collect(),
            }),
        },
        ServerMessage::Error(ErrorReply {
            req_id: Some(u64::MAX),
            code: ErrorCode::Internal,
            detail: long_text(MAX_DETAIL),
        }),
        reply(Reply::Advice(Box::new(max_advice()))),
        reply(Reply::Compare(Box::new(max_compare()))),
    ]
}

fn max_line() -> Line {
    Line(long_text(perfy_wire::advice::MAX_LINE))
}

fn max_lines(n: usize) -> Vec<Line> {
    vec![max_line(); n]
}

fn max_item() -> AdviceItem {
    use perfy_wire::advice::*;
    AdviceItem {
        id: max_line(),
        title: max_line(),
        state: ItemState::InsufficientEvidence,
        state_text: max_line(),
        severity: Some(ItemSeverity::Critical),
        cost: Some(ItemCost::High),
        confidence: Some(ItemConfidence::High),
        score: Some(f32::MAX),
        summary: max_line(),
        evidence: vec![
            EvidenceLine {
                source: max_line(),
                value: max_line(),
            };
            MAX_EVIDENCE
        ],
        missing: max_lines(MAX_MISSING),
        after: max_lines(MAX_AFTER),
        actions: max_lines(MAX_ACTIONS),
        purchase: Some(max_line()),
        ceiling: Some(max_line()),
        sources: max_lines(perfy_wire::advice::MAX_SOURCES),
        notes: max_lines(MAX_NOTES),
    }
}

fn max_advice() -> AdviceReply {
    use perfy_wire::advice::*;
    let t = Timestamp::from_micros(i64::MIN);
    AdviceReply {
        at: t,
        inventory_at: Some(t),
        from: t,
        to: t,
        versions: vec![u32::MAX; MAX_VERSIONS],
        inputs: max_lines(MAX_INPUTS),
        day0: vec![max_item(); MAX_DAY0_ITEMS],
        workloads: vec![
            WorkloadBlock {
                workload: u8::MAX,
                sessions: u32::MAX,
                seconds: u64::MAX,
                days: u32::MAX,
                confidence: Some(f32::MAX),
                minimum: Some(max_line()),
                minimum_met: true,
                states: vec![
                    Share {
                        name: max_line(),
                        share: f32::MAX,
                    };
                    MAX_STATES
                ],
                limiters: vec![
                    Share {
                        name: max_line(),
                        share: f32::MAX,
                    };
                    MAX_LIMITERS
                ],
                fps_p50: Some(f32::MAX),
                fps_p1: Some(f32::MAX),
                items: vec![max_item(); MAX_WORKLOAD_ITEMS],
            };
            MAX_WORKLOADS
        ],
        cross: vec![max_item(); MAX_CROSS_ITEMS],
        events: vec![
            EventLine {
                at: t,
                kind: perfy_wire::advice::EventKind::Run,
                text: max_line(),
            };
            MAX_EVENTS
        ],
    }
}

fn max_compare() -> CompareReply {
    use perfy_wire::advice::*;
    let est = Some(EstimateLine {
        n: u32::MAX,
        mean: f64::MAX,
        lo: Some(f64::MIN),
        hi: Some(f64::MAX),
    });
    let side = SideLine {
        name: max_line(),
        from: Timestamp::from_micros(i64::MIN),
        to: Timestamp::from_micros(i64::MAX),
        units: u32::MAX,
        seconds: u64::MAX,
    };
    CompareReply {
        filter: max_line(),
        a: side.clone(),
        b: side,
        metrics: vec![
            MetricLine {
                name: max_line(),
                unit: max_line(),
                higher_better: Some(true),
                a: est,
                b: est,
                diff: est,
            };
            MAX_METRICS
        ],
        limiters: vec![
            LimiterPair {
                name: max_line(),
                a: f32::MAX,
                b: f32::MAX,
            };
            perfy_wire::advice::MAX_LIMITERS
        ],
        warnings: max_lines(MAX_WARNINGS),
        not_checked: max_lines(MAX_WARNINGS),
    }
}

#[test]
fn replies_filled_to_every_cap_fit_in_a_response_frame() {
    for msg in max_server_messages() {
        let frame = msg
            .to_frame()
            .expect("a cap-valid reply fits the 16 MiB frame");
        assert!(frame.len() <= MAX_RESPONSE_PAYLOAD + 4);
        assert!(ServerMessage::from_frame(&frame).is_ok_and(|back| back == msg));
    }
}

#[test]
fn requests_filled_to_every_cap_fit_in_a_request_frame() {
    let requests = [
        Request::QuerySeries(SeriesQuery {
            ids: vec![SeriesId(u32::MAX); MAX_QUERY_IDS],
            from: Timestamp::from_micros(i64::MIN),
            to: Timestamp::from_micros(i64::MAX),
            px: MAX_QUERY_PX,
        }),
        Request::Subscribe(SeriesSelection::Ids(vec![
            SeriesId(u32::MAX);
            MAX_SUBSCRIBE_IDS
        ])),
        Request::Hello(Hello {
            proto_version: u32::MAX,
            build_id: BuildId::new(&"~".repeat(MAX_BUILD_ID)).expect("valid"),
            client_kind: ClientKind::Agent,
        }),
        Request::Annotate(Annotation {
            from: Timestamp::from_micros(i64::MIN),
            to: Timestamp::from_micros(i64::MAX),
            kind: AnnotationKind::Change,
            text: AnnotationText::new(&"\u{1D11E}".repeat(MAX_ANNOTATION_CHARS)).expect("valid"),
        }),
        Request::Advice {
            at: Some(Timestamp::from_micros(i64::MIN)),
        },
        Request::Compare(CompareRequest {
            a_from: Timestamp::from_micros(i64::MIN),
            a_to: Timestamp::from_micros(i64::MAX),
            b_from: Timestamp::from_micros(i64::MIN),
            b_to: Timestamp::from_micros(i64::MAX),
            workload: None,
            label: Some(MarkLabel::new(&"a".repeat(MAX_LABEL)).expect("valid")),
        }),
        Request::Mark(Mark {
            action: MarkAction::Stop,
            label: MarkLabel::new(&"a".repeat(MAX_LABEL)).expect("valid"),
            run: Some(RunResult {
                wall_us: u64::MAX,
                exit_code: u32::MAX,
                cpu_us: Some(u64::MAX),
            }),
            root: Some(RunRoot {
                pid: u32::MAX,
                create_time: i64::MIN,
            }),
            workload: None,
        }),
    ];
    for request in requests {
        let msg = ClientMessage {
            req_id: u64::MAX,
            request,
        };
        let frame = msg.to_frame().expect("fits");
        assert!(frame.len() <= MAX_REQUEST_PAYLOAD + 4);
        assert_eq!(ClientMessage::from_frame(&frame), Ok(msg));
    }
}

/// Encodes a request header (tag and req_id 0) followed by `body`.
fn raw_request(tag: u8, body: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(tag);
    w.varint(0);
    body(&mut w);
    w.into_vec()
}

#[test]
fn query_series_caps_are_enforced_by_the_decoder() {
    let too_many_ids = raw_request(0x06, |w| {
        w.varint(MAX_QUERY_IDS as u64 + 1);
        for _ in 0..=MAX_QUERY_IDS {
            w.varint(1);
        }
        w.bytes(&[0, 0, 1]);
    });
    assert!(matches!(
        ClientMessage::from_payload(&too_many_ids),
        Err(DecodeError::TooLarge { max: 64, .. })
    ));
    for px in [0u64, u64::from(MAX_QUERY_PX) + 1] {
        let bad_px = raw_request(0x06, |w| {
            w.bytes(&[0, 0, 0]);
            w.varint(px);
        });
        assert!(
            matches!(
                ClientMessage::from_payload(&bad_px),
                Err(DecodeError::TooLarge { max: 8192, .. })
            ),
            "px {px}"
        );
    }
}

#[test]
fn query_series_caps_are_enforced_by_the_encoder() {
    let query = |ids: usize, px: u16| ClientMessage {
        req_id: 0,
        request: Request::QuerySeries(SeriesQuery {
            ids: vec![SeriesId(1); ids],
            from: Timestamp::from_micros(0),
            to: Timestamp::from_micros(1),
            px,
        }),
    };
    assert!(query(MAX_QUERY_IDS + 1, 1).to_payload().is_err());
    assert!(query(1, 0).to_payload().is_err());
    assert!(query(1, MAX_QUERY_PX + 1).to_payload().is_err());
    assert!(query(MAX_QUERY_IDS, MAX_QUERY_PX).to_payload().is_ok());
}

#[test]
fn a_subscribe_list_above_its_cap_is_refused() {
    let bytes = raw_request(0x07, |w| {
        w.u8(2);
        w.varint(MAX_SUBSCRIBE_IDS as u64 + 1);
        for _ in 0..=MAX_SUBSCRIBE_IDS {
            w.varint(1);
        }
    });
    assert!(matches!(
        ClientMessage::from_payload(&bytes),
        Err(DecodeError::TooLarge { max: 1024, .. })
    ));
}

#[test]
fn an_oversized_request_payload_is_refused_before_decoding() {
    let bytes = vec![0x02; MAX_REQUEST_PAYLOAD + 1];
    assert!(matches!(
        ClientMessage::from_payload(&bytes),
        Err(DecodeError::TooLarge {
            what: "request",
            ..
        })
    ));
}

fn frame_push(samples: Vec<(SeriesId, Sample)>) -> ServerMessage {
    ServerMessage::Push {
        sub_id: 1,
        push: Push::Frame(GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_micros(0),
            samples,
        }),
    }
}

fn sample(value: Option<f64>) -> Sample {
    Sample {
        value,
        flags: SampleFlags::NONE,
    }
}

#[test]
fn live_frames_need_strictly_increasing_series_ids() {
    let unsorted = frame_push(vec![
        (SeriesId(2), sample(None)),
        (SeriesId(1), sample(None)),
    ]);
    assert!(matches!(
        unsorted.to_payload(),
        Err(EncodeError::Invalid(_))
    ));
    let duplicate = vec![0xC0, 1, 1, 0, 2, 5, 0, 0, 5, 0, 0];
    assert_eq!(
        ServerMessage::from_payload(&duplicate),
        Err(DecodeError::Invalid(
            "frame series ids not strictly increasing"
        ))
    );
    let increasing = vec![0xC0, 1, 1, 0, 2, 5, 0, 0, 6, 0, 0];
    assert!(ServerMessage::from_payload(&increasing).is_ok());
}

#[test]
fn live_frames_refuse_non_finite_values_and_unknown_flags() {
    let nan = frame_push(vec![(SeriesId(1), sample(Some(f64::NAN)))]);
    assert!(nan.to_payload().is_err());
    let unknown_flag = vec![0xC0, 1, 1, 0, 1, 5, 0x80, 0];
    assert_eq!(
        ServerMessage::from_payload(&unknown_flag),
        Err(DecodeError::Invalid("unknown sample flag bits"))
    );
}

/// DEC-125: IMPLAUSIBLE (bit 6) travels to the UI with the kept value, so the UI can tag it.
#[test]
fn live_frames_carry_implausible_samples_with_their_value() {
    let flags = SampleFlags::IMPLAUSIBLE.with(SampleFlags::LATE);
    let msg = frame_push(vec![(
        SeriesId(1),
        Sample {
            value: Some(6553.5),
            flags,
        },
    )]);
    let back = ServerMessage::from_payload(&msg.to_payload().expect("encodes")).expect("decodes");
    assert_eq!(back, msg);
}

#[test]
fn unknown_codes_are_refused() {
    // Status reply with one source whose reason code does not exist.
    let mut w = Writer::new();
    w.bytes(&[0x82, 0, 2, 0, 0, 1, 3, b'p', b'd', b'h', 4]);
    w.varint(999);
    assert!(matches!(
        ServerMessage::from_payload(&w.into_vec()),
        Err(DecodeError::UnknownTag {
            what: "reason code",
            tag: 999
        })
    ));
    // Error with an unknown error code.
    assert!(matches!(
        ServerMessage::from_payload(&[0xFF, 0, 0x63, 0]),
        Err(DecodeError::UnknownTag {
            what: "error code",
            ..
        })
    ));
    // Hello with an unknown client kind.
    assert!(matches!(
        ClientMessage::from_payload(&[0x01, 0, 1, 1, b'b', 9]),
        Err(DecodeError::UnknownTag {
            what: "client kind",
            ..
        })
    ));
}

fn catalog_bytes(entity: &str) -> Vec<u8> {
    let entry = CatalogEntry {
        id: SeriesId(1),
        desc: max_desc(),
    };
    let msg = ServerMessage::Reply {
        req_id: 0,
        reply: Reply::Catalog(CatalogReply::Full {
            epoch: 0,
            series: vec![entry],
        }),
    };
    let bytes = msg.to_payload().expect("encodes");
    let canonical = max_desc().key.entity.as_str().to_owned();
    // Replace the entity key text (same length) to test the decoder's validation.
    assert_eq!(entity.len(), canonical.len());
    let pos = bytes
        .windows(canonical.len())
        .position(|w| w == canonical.as_bytes())
        .expect("entity key present");
    let mut out = bytes.clone();
    out[pos..pos + entity.len()].copy_from_slice(entity.as_bytes());
    out
}

#[test]
fn catalogue_entity_keys_must_be_canonical() {
    let canonical = max_desc().key.entity.as_str().to_owned();
    assert!(ServerMessage::from_payload(&catalog_bytes(&canonical)).is_ok());
    let upper = canonical.replacen('q', "Q", 1);
    assert_eq!(
        ServerMessage::from_payload(&catalog_bytes(&upper)),
        Err(DecodeError::Invalid("entity key"))
    );
}

#[test]
fn catalogue_ids_must_be_strictly_increasing() {
    let entry = |id| CatalogEntry {
        id: SeriesId(id),
        desc: max_desc(),
    };
    let msg = ServerMessage::Reply {
        req_id: 0,
        reply: Reply::Catalog(CatalogReply::Full {
            epoch: 0,
            series: vec![entry(2), entry(2)],
        }),
    };
    assert!(matches!(msg.to_payload(), Err(EncodeError::Invalid(_))));
}

#[test]
fn counter_widths_outside_1_to_64_are_refused() {
    let mut desc = max_desc();
    desc.counter_bits = Some(0);
    assert!(to_bytes(&desc).is_err());
    desc.counter_bits = Some(64);
    let mut bytes = to_bytes(&desc).expect("valid");
    *bytes.last_mut().expect("counter bits byte") = 65;
    assert_eq!(
        from_bytes::<SeriesDesc>(&bytes),
        Err(DecodeError::Invalid("counter bits outside 1..=64"))
    );
}

#[test]
fn resolutions_must_be_positive() {
    let mut bytes = to_bytes(&max_desc()).expect("valid");
    let len = bytes.len();
    // The resolution is the 8 bytes before the 2-byte counter-width option.
    bytes[len - 10..len - 2].copy_from_slice(&(-1.0f64).to_le_bytes());
    assert_eq!(
        from_bytes::<SeriesDesc>(&bytes),
        Err(DecodeError::Invalid("resolution"))
    );
}

#[test]
fn gaps_must_end_after_they_start() {
    let gap = Gap {
        from: Timestamp::from_micros(5),
        to: Timestamp::from_micros(5),
        reason: GapReason::Unknown,
    };
    assert!(to_bytes(&gap).is_err());
    assert_eq!(
        from_bytes::<Gap>(&[10, 10, 1]),
        Err(DecodeError::Invalid("gap does not end after it starts"))
    );
    assert!(from_bytes::<Gap>(&[10, 12, 1]).is_ok());
}

#[test]
fn columns_must_be_increasing_and_below_the_pixel_cap() {
    let column = |index| Column {
        index,
        first: 0.0,
        min: 0.0,
        max: 0.0,
        last: 0.0,
    };
    let envelope = |columns| SeriesEnvelope {
        id: SeriesId(1),
        columns,
        gaps: Vec::new(),
    };
    assert!(to_bytes(&envelope(vec![column(3), column(3)])).is_err());
    assert!(to_bytes(&envelope(vec![column(MAX_QUERY_PX)])).is_err());
    assert!(to_bytes(&envelope(vec![column(0), column(MAX_QUERY_PX - 1)])).is_ok());
}

#[test]
fn details_above_their_cap_are_refused() {
    let error = ServerMessage::Error(ErrorReply {
        req_id: None,
        code: ErrorCode::Internal,
        detail: "x".repeat(MAX_DETAIL + 1),
    });
    assert!(matches!(
        error.to_payload(),
        Err(EncodeError::TooLarge { max: 256, .. })
    ));
}

#[test]
fn inventory_keys_are_lower_case_dotted_words() {
    assert!(InventoryKey::new("bios.version").is_ok());
    assert!(InventoryKey::new("Bios.version").is_err());
    assert!(InventoryKey::new("bios..version").is_err());
    assert!(InventoryKey::new("").is_err());
    assert!(InventoryKey::new(&"k".repeat(MAX_INVENTORY_KEY + 1)).is_err());
}

#[test]
fn error_codes_are_append_only() {
    let table: String = ErrorCode::ALL
        .iter()
        .map(|c| format!("{} {:?}\n", c.code(), c))
        .collect();
    let golden =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/error-codes.txt");
    perfy_testkit::golden::assert_text(&golden, &table);
}

/// An `Annotate` body: from, to, kind, then the text bytes as given.
fn raw_annotate(from: i64, to: i64, kind: u8, text: &[u8]) -> Vec<u8> {
    use perfy_wire::codec::Wire;
    raw_request(0x0A, |w| {
        Timestamp::from_micros(from).encode(w).expect("encodes");
        Timestamp::from_micros(to).encode(w).expect("encodes");
        w.u8(kind);
        w.varint(text.len() as u64);
        w.bytes(text);
    })
}

#[test]
fn annotations_are_short_visible_texts_on_a_forward_range() {
    assert!(ClientMessage::from_payload(&raw_annotate(5, 5, 1, b"ok")).is_ok());
    for (what, payload) in [
        ("ends before it starts", raw_annotate(10, 5, 1, b"ok")),
        ("unknown kind", raw_annotate(5, 5, 3, b"ok")),
        ("empty", raw_annotate(5, 5, 1, b"")),
        ("blank", raw_annotate(5, 5, 1, b"   ")),
        ("line feed", raw_annotate(5, 5, 1, b"a\nb")),
        (
            "bidi override",
            raw_annotate(5, 5, 1, "a\u{202e}b".as_bytes()),
        ),
        (
            "121 characters",
            raw_annotate(5, 5, 1, "a".repeat(121).as_bytes()),
        ),
        ("invalid UTF-8", raw_annotate(5, 5, 1, &[0xFF])),
        // SG3A-F09: variation selectors are invisible, and a blank glyph is not a visible character.
        (
            "variation selectors",
            raw_annotate(5, 5, 1, "\u{fe0f}".repeat(120).as_bytes()),
        ),
        (
            "one selector",
            raw_annotate(5, 5, 1, "a\u{fe00}".as_bytes()),
        ),
        (
            "Braille blank",
            raw_annotate(5, 5, 1, "\u{2800}".as_bytes()),
        ),
        (
            "blank glyphs and spaces",
            raw_annotate(5, 5, 1, "\u{2800} \u{3000}".as_bytes()),
        ),
    ] {
        // Each payload breaks one rule only, and the refusal names it.
        let refusal = match what {
            "ends before it starts" => DecodeError::Invalid("annotation ends before it starts"),
            "unknown kind" => DecodeError::UnknownTag {
                what: "annotation kind",
                tag: 3,
            },
            "invalid UTF-8" => DecodeError::Invalid("text is not UTF-8"),
            _ => DecodeError::Invalid("annotation text"),
        };
        assert_eq!(
            ClientMessage::from_payload(&payload),
            Err(refusal),
            "{what} is refused"
        );
    }
    assert!(
        AnnotationText::new(&"é".repeat(MAX_ANNOTATION_CHARS)).is_ok(),
        "characters, not bytes"
    );
    assert!(
        AnnotationText::new(" a ").is_ok(),
        "one visible character is enough"
    );
}

#[test]
fn labels_are_plain_ascii_and_a_run_result_belongs_to_a_stop() {
    for good in ["cargo build -r", "llama:7b+q4", "a"] {
        assert!(MarkLabel::new(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        " lead",
        "trail ",
        "tab\there",
        "semi;colon",
        "é",
        &"a".repeat(65),
    ] {
        assert!(MarkLabel::new(bad).is_err(), "{bad:?}");
    }
    let start_with_run = raw_request(0x0B, |w| {
        w.u8(1);
        w.varint(1);
        w.bytes(b"a");
        w.u8(1);
        w.varint(1);
        w.varint(0);
        w.u8(0);
    });
    assert_eq!(
        ClientMessage::from_payload(&start_with_run),
        Err(DecodeError::Invalid("a run result belongs to a stop mark"))
    );
    let mark = Mark {
        action: MarkAction::Start,
        label: MarkLabel::new("a").expect("valid"),
        run: Some(RunResult {
            wall_us: 1,
            exit_code: 0,
            cpu_us: None,
        }),
        root: None,
        workload: None,
    };
    assert_eq!(
        ClientMessage {
            req_id: 1,
            request: Request::Mark(mark)
        }
        .to_payload(),
        Err(EncodeError::Invalid("a run result belongs to a stop mark")),
        "the encoder refuses it too"
    );
}

#[test]
fn compare_windows_end_after_they_start_and_take_one_filter() {
    let t = Timestamp::from_micros;
    let ok = CompareRequest {
        a_from: t(1),
        a_to: t(2),
        b_from: t(3),
        b_to: t(4),
        workload: Some(3),
        label: None,
    };
    let msg = |c: CompareRequest| ClientMessage {
        req_id: 1,
        request: Request::Compare(c),
    };
    let payload = msg(ok.clone()).to_payload().expect("valid");
    assert_eq!(ClientMessage::from_payload(&payload), Ok(msg(ok.clone())));
    let empty_window = CompareRequest {
        b_to: t(3),
        ..ok.clone()
    };
    let both = CompareRequest {
        label: Some(MarkLabel::new("x").expect("valid")),
        ..ok.clone()
    };
    for (rule, bad) in [
        (
            "a compare window does not end after it starts",
            empty_window,
        ),
        ("a workload and a label cannot be combined", both),
    ] {
        assert_eq!(
            msg(bad.clone()).to_payload(),
            Err(EncodeError::Invalid(rule)),
            "{bad:?}"
        );
        let raw = raw_request(0x0D, |w| {
            use perfy_wire::codec::Wire;
            for ts in [bad.a_from, bad.a_to, bad.b_from, bad.b_to] {
                ts.encode(w).expect("encodes");
            }
            bad.workload.encode(w).expect("encodes");
            bad.label.encode(w).expect("encodes");
        });
        assert_eq!(
            ClientMessage::from_payload(&raw),
            Err(DecodeError::Invalid(rule)),
            "{bad:?}"
        );
    }
}

#[test]
fn advice_texts_above_their_cap_are_refused() {
    let mut w = Writer::new();
    w.varint((perfy_wire::advice::MAX_LINE + 1) as u64);
    w.bytes(&vec![b'a'; perfy_wire::advice::MAX_LINE + 1]);
    assert_eq!(
        from_bytes::<Line>(&w.into_vec()),
        Err(DecodeError::TooLarge {
            what: "advice text",
            max: perfy_wire::advice::MAX_LINE as u64
        })
    );
    let item = AdviceItem {
        id: Line::cut(&"x".repeat(5000)),
        ..max_item()
    };
    assert!(item.id.as_str().len() <= perfy_wire::advice::MAX_LINE);
    assert_eq!(
        to_bytes(&AdviceReply {
            day0: vec![item; perfy_wire::advice::MAX_DAY0_ITEMS + 1],
            ..max_advice()
        }),
        Err(EncodeError::TooLarge {
            what: "day-0 items",
            max: perfy_wire::advice::MAX_DAY0_ITEMS as u64
        }),
        "a list above its cap is refused by the encoder"
    );
}

/// DEC-99 item 4: a mark carries the root of a `perfy run` tree behind action codes 3 and 4, so the marks of M7b
/// (codes 1 and 2) keep their bytes and a partial root is refused.
#[test]
fn the_run_root_follows_its_own_action_codes() {
    let mark = |action, root| ClientMessage {
        req_id: 3,
        request: Request::Mark(Mark {
            action,
            label: MarkLabel::new("build").expect("valid"),
            run: None,
            root,
            workload: None,
        }),
    };
    let root = RunRoot {
        pid: 4242,
        create_time: 134_041_368_000_000_000,
    };
    let without = mark(MarkAction::Start, None).to_payload().expect("encodes");
    let with = mark(MarkAction::Start, Some(root))
        .to_payload()
        .expect("encodes");
    // Tag, request id, then the action code.
    assert_eq!((without[2], with[2]), (1, 3));
    assert_eq!(with[3..without.len()], without[3..]);
    assert_eq!(
        ClientMessage::from_payload(&with),
        Ok(mark(MarkAction::Start, Some(root)))
    );
    let stop = mark(MarkAction::Stop, Some(root))
        .to_payload()
        .expect("encodes");
    assert_eq!(stop[2], 4);
    for cut in without.len()..with.len() {
        assert_eq!(
            ClientMessage::from_payload(&with[..cut]),
            Err(DecodeError::Truncated),
            "a root cut after {cut} bytes"
        );
    }
    let mut unknown = without.clone();
    unknown[2] = 6;
    assert!(ClientMessage::from_payload(&unknown).is_err());
    // DEC-172: code 5 is a start with its root and a workload byte; the other codes are unchanged.
    let render = |action, root| ClientMessage {
        req_id: 3,
        request: Request::Mark(Mark {
            action,
            label: MarkLabel::new("build").expect("valid"),
            run: None,
            root,
            workload: Some(RunWorkload::Render),
        }),
    };
    let r = render(MarkAction::Start, Some(root))
        .to_payload()
        .expect("encodes");
    assert_eq!(r[2], 5);
    assert_eq!(
        r[3..with.len()],
        with[3..],
        "the layout of code 3, then the workload"
    );
    assert_eq!(r.len(), with.len() + 1);
    assert_eq!(r.last(), Some(&8), "the workload code of RENDER");
    assert_eq!(
        ClientMessage::from_payload(&r),
        Ok(render(MarkAction::Start, Some(root)))
    );
    let needs_a_start_with_a_root =
        EncodeError::Invalid("a run workload belongs to a start mark with a root");
    assert_eq!(
        render(MarkAction::Start, None).to_payload(),
        Err(needs_a_start_with_a_root.clone()),
        "a workload needs a root"
    );
    assert_eq!(
        render(MarkAction::Stop, Some(root)).to_payload(),
        Err(needs_a_start_with_a_root),
        "a workload belongs to a start"
    );
    let mut build = r.clone();
    if let Some(last) = build.last_mut() {
        *last = 3;
    }
    assert_eq!(
        ClientMessage::from_payload(&build),
        Err(DecodeError::UnknownTag {
            what: "run workload",
            tag: 3
        }),
        "BUILD is the mark without a workload, so 3 is no run workload"
    );
    assert_eq!(
        ClientMessage::from_payload(&r[..r.len() - 1]),
        Err(DecodeError::Truncated),
        "the workload cut"
    );
}

/// ADVICE-BG: the "being prepared" refusal of `Advice` is a busy reply for every client and is told apart only by
/// its exact detail, on a request's answer.
#[test]
fn the_advice_preparing_refusal_is_busy_and_recognised() {
    let reply = |req_id, code, detail: &str| ErrorReply {
        req_id,
        code,
        detail: detail.to_owned(),
    };
    let preparing = reply(Some(1), ErrorCode::Unavailable, ADVICE_PREPARING);
    assert!(preparing.is_preparing() && preparing.is_busy());
    let others = [
        reply(None, ErrorCode::Unavailable, ADVICE_PREPARING),
        reply(Some(1), ErrorCode::Internal, ADVICE_PREPARING),
        reply(
            Some(1),
            ErrorCode::Unavailable,
            "every query thread is busy; retry later",
        ),
    ];
    assert!(others.iter().all(|r| !r.is_preparing()), "{others:?}");
}

/// LE-11 (DEC-173): the last-known device names travel as `gone.*` items of the `Inventory` reply, in its unchanged
/// layout: a reply with them round-trips, and its bytes are those of the reply without them with the items appended
/// (the list count aside), so a client of the same protocol decodes either.
#[test]
fn an_inventory_reply_carries_last_known_names_in_its_unchanged_layout() {
    let item = |k: &str, v: &str| InventoryItem {
        key: InventoryKey::new(k).expect("valid"),
        value: v.to_owned(),
    };
    let latest = vec![
        item("gpu.0.device", "1002:7550"),
        item("gpu.0.name", "AMD Radeon RX 9070"),
    ];
    let gone = vec![
        item("gone.gpu.0.device", "1002:13C0"),
        item("gone.gpu.0.name", "AMD Radeon 780M Graphics"),
        item("gone.gpu.0.kind", "integrated"),
        item(
            "gone.net.0.entity",
            "net/{0000000a-0000-0000-0000-000000000000}",
        ),
        item("gone.net.0.alias", "USB Ethernet"),
    ];
    let message = |items: Vec<InventoryItem>| ServerMessage::Reply {
        req_id: 6,
        reply: Reply::Inventory(Some(InventorySnapshot {
            taken_at: Timestamp::from_secs(1_800_000_000),
            items,
        })),
    };
    let without = message(latest.clone()).to_payload().expect("encode");
    let with_msg = message([latest, gone].concat());
    let with = with_msg.to_payload().expect("encode");
    assert_eq!(ServerMessage::from_payload(&with).as_ref(), Ok(&with_msg));
    // Tag, req_id, option and time are equal; the count (2, then 7) is one byte; the latest items follow unchanged.
    // The two latest items: two keys and two values, each a one-byte length and its bytes.
    let items_len: usize = [
        "gpu.0.device",
        "1002:7550",
        "gpu.0.name",
        "AMD Radeon RX 9070",
    ]
    .iter()
    .map(|t| 1 + t.len())
    .sum();
    let count_at = without.len() - items_len - 1;
    assert_eq!(with.get(..count_at), without.get(..count_at));
    assert_eq!(
        (without.get(count_at), with.get(count_at)),
        (Some(&2), Some(&7))
    );
    let latest_items = without.get(count_at + 1..).expect("items");
    assert!(
        with.get(count_at + 1..)
            .is_some_and(|rest| rest.starts_with(latest_items))
    );
}
