//! Protocols 3 and 4 of the UI pipe: the new messages filled to every cap fit their frames, their rules hold in
//! both directions, and earlier messages keep their bytes (a client of protocol 4 decodes a protocol 2 or 3
//! server).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::process::{GpuUse, MAX_ROWS, OtherBucket, ProcessRow, ProcessTick};
use perfy_model::time::Timestamp;
use perfy_testkit::check;
use perfy_wire::advice::{EventKind, EventLine, Line, MAX_EVENTS, MAX_LINE, Share};
use perfy_wire::codec::{DecodeError, from_bytes, to_bytes};
use perfy_wire::frame::{MAX_REQUEST_PAYLOAD, MAX_RESPONSE_PAYLOAD};
use perfy_wire::health::{AnalyticsCounters, FrameTimingCounters, HealthReply, PageCounts};
use perfy_wire::processes::{MAX_IMAGE, MAX_INTERVAL_US, ProcessSnapshot};
use perfy_wire::timeline::*;
use perfy_wire::ui::*;
use std::sync::Arc;

fn long(len: usize) -> String {
    "\u{10FFFF}".repeat(len / 4) + &"x".repeat(len % 4)
}

fn max_name() -> Name {
    Name::cut(&"N".repeat(MAX_NAME)).expect("name")
}

fn max_line() -> Line {
    Line(long(MAX_LINE))
}

fn max_shares(n: usize) -> Vec<Share> {
    vec![
        Share {
            name: max_line(),
            share: 1.0,
        };
        n
    ]
}

fn max_timeline() -> TimelineReply {
    let t = |s: i64| Timestamp::from_micros(s * 1_000_000);
    TimelineReply {
        from: t(0),
        to: t(i64::MAX / 1_000_000),
        per: TimelinePer::Second,
        workload: Some(MAX_WORKLOAD),
        runs: (0..MAX_RUNS as i64)
            .map(|i| TimelineRun {
                from: t(i * 100_000),
                to: t(i * 100_000 + 99_999),
                seconds: 99_999,
                state: LabelState::Capped,
                limiter: Some(max_name()),
                also_on: vec![max_name(); MAX_ALSO_ON],
                workload: Some(MAX_WORKLOAD),
                confidence: Some(1.0),
                reason: Some(max_name()),
                tags: vec![max_name(); MAX_TAGS],
            })
            .collect(),
        runs_left_out: u32::MAX,
        episodes: vec![
            EpisodeLine {
                start: Timestamp::from_micros(i64::MIN),
                end: Timestamp::from_micros(i64::MAX),
                resource: max_name(),
                sustained: true,
                confidence: 1.0,
                workload: Some(MAX_WORKLOAD),
                tags: vec![max_name(); MAX_TAGS],
                top: max_shares(MAX_TOP),
            };
            MAX_EPISODES
        ],
        episodes_left_out: u32::MAX,
        sessions: vec![
            SessionLine {
                start: Timestamp::from_micros(i64::MIN),
                end: Timestamp::from_micros(i64::MAX),
                workload: MAX_WORKLOAD,
                seconds: u32::MAX,
                limiters: vec![
                    NameSeconds {
                        name: max_name(),
                        seconds: u32::MAX,
                    };
                    MAX_SESSION_LIMITERS
                ],
                top: max_shares(MAX_TOP),
                fps_p50: Some(f32::MAX),
                fps_p1: Some(f32::MIN),
            };
            MAX_EPISODES
        ],
        sessions_left_out: u32::MAX,
        events: vec![
            EventLine {
                at: Timestamp::from_micros(i64::MIN),
                kind: EventKind::Run,
                text: max_line(),
            };
            MAX_EVENTS
        ],
        notes: vec![max_line(); MAX_TIMELINE_NOTES],
    }
}

fn max_sessions() -> perfy_wire::sessions::SessionsReply {
    use perfy_wire::sessions::*;
    let min = Timestamp::from_micros(i64::MIN);
    let max = Timestamp::from_micros(i64::MAX);
    SessionsReply {
        from: min,
        to: max,
        workload: Some(MAX_WORKLOAD),
        sessions: vec![
            SessionSummary {
                start: min,
                end: max,
                workload: MAX_WORKLOAD,
                seconds: u32::MAX,
                states: LabelState::ALL
                    .iter()
                    .map(|&state| StateSeconds {
                        state,
                        seconds: u32::MAX,
                    })
                    .collect(),
                limiters: vec![
                    NameSeconds {
                        name: max_name(),
                        seconds: u32::MAX,
                    };
                    MAX_SESSION_LIMITERS
                ],
                peaks: vec![
                    Peak {
                        name: max_name(),
                        score: 1.0,
                    };
                    MAX_PEAKS
                ],
                top: max_shares(MAX_TOP),
                fps_p50: Some(f32::MAX),
                fps_p1: Some(f32::MAX),
            };
            MAX_SESSIONS
        ],
        sessions_left_out: u32::MAX,
        events: vec![
            EventLine {
                at: max,
                kind: EventKind::SetAside,
                text: max_line(),
            };
            MAX_SESSION_EVENTS
        ],
        events_left_out: u32::MAX,
        notes: vec![max_line(); MAX_SESSIONS_NOTES],
    }
}

fn max_row(pid: u64) -> ProcessRow {
    ProcessRow {
        pid,
        create_time: i64::MIN,
        parent_pid: u64::MAX,
        image: Arc::from(long(MAX_IMAGE).as_str()),
        cpu_time: Some(i64::MAX),
        working_set: u64::MAX,
        private_bytes: u64::MAX,
        io_read_bytes: Some(u64::MAX),
        io_write_bytes: Some(u64::MAX),
        threads: u32::MAX,
        max_thread_busy: Some(f64::MAX),
        busiest_thread_id: Some(u64::MAX),
        saturated_threads: u32::MAX,
        session: None,
        in_run: true,
        run_render: false,
        gpu: Some(GpuUse {
            util_3d: f64::MAX,
            util_compute: f64::MAX,
            util_video_codec: f64::MAX,
        }),
    }
}

fn max_v3_replies() -> Vec<Reply> {
    let means = SeriesMeans {
        tier: Tier::Hour,
        series: vec![
            MeanEnvelope {
                id: SeriesId(u32::MAX),
                columns: (0..MAX_QUERY_PX)
                    .map(|index| MeanColumn {
                        column: Column {
                            index,
                            first: f32::MAX,
                            min: f32::MIN,
                            max: f32::MAX,
                            last: f32::MIN,
                        },
                        mean: f32::MIN,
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
    };
    let coverage = SeriesCoverage {
        tier: means.tier,
        series: means
            .series
            .iter()
            .map(|e| CountEnvelope {
                id: e.id,
                period_us: MAX_PERIOD_US,
                columns: e
                    .columns
                    .iter()
                    .map(|mean| CountColumn {
                        mean: *mean,
                        samples: u32::MAX,
                    })
                    .collect(),
                gaps: e.gaps.clone(),
            })
            .collect(),
    };
    vec![
        Reply::SeriesCoverage(coverage),
        Reply::Processes(Some(Box::new(ProcessSnapshot {
            group: GroupId(u16::MAX),
            tick: Timestamp::from_micros(i64::MIN),
            interval_us: MAX_INTERVAL_US,
            data: ProcessTick {
                rows: (0..MAX_ROWS as u64)
                    .map(|p| max_row(u64::MAX - p))
                    .collect(),
                other: OtherBucket {
                    processes: u32::MAX,
                    cpu_time: i64::MAX,
                    private_bytes: u64::MAX,
                    io_bytes: u64::MAX,
                },
                foreground: Some((u64::MAX, i64::MIN)),
            },
        }))),
        Reply::Timeline(Box::new(max_timeline())),
        Reply::Explain(Box::new(ExplainReply {
            at: Timestamp::from_micros(i64::MAX),
            from: Timestamp::from_micros(i64::MIN),
            lines: vec![max_line(); MAX_EXPLAIN_LINES],
        })),
        Reply::Health(HealthReply {
            pages: Some(PageCounts {
                page_size: u64::MAX,
                page_count: u64::MAX,
                freelist_count: u64::MAX,
            }),
            analytics: Some(AnalyticsCounters {
                queued: u64::MAX,
                dropped: u64::MAX,
                written: u64::MAX,
                errors: u64::MAX,
                foreground_refused: u64::MAX,
                targets_refused: u64::MAX,
            }),
            frame_timing: Some(FrameTimingCounters {
                targets_gone: u64::MAX,
                unconfirmed: u64::MAX,
                session_stop_failures: u64::MAX,
            }),
            disk_full: true,
            store_error: true,
        }),
        Reply::SeriesMeans(means),
        Reply::Sessions(Box::new(max_sessions())),
        Reply::AdviceStatus(Box::new(perfy_wire::advice::AdviceStatusReply {
            computed_at: Some(Timestamp::from_micros(i64::MAX)),
            running: true,
            evaluations: u32::MAX,
            last: Some(perfy_wire::advice::EvaluationLine {
                started: Timestamp::from_micros(i64::MIN),
                total_us: u64::MAX,
                outcome: perfy_wire::advice::EvaluationOutcome::DeadlinePassed,
                parts: vec![
                    perfy_wire::advice::PartTime {
                        name: max_line(),
                        us: u64::MAX,
                    };
                    perfy_wire::advice::MAX_PARTS
                ],
                error: Some(max_line()),
            }),
        })),
    ]
}

#[test]
fn v3_replies_filled_to_every_cap_fit_in_a_response_frame() {
    for reply in max_v3_replies() {
        let msg = ServerMessage::Reply {
            req_id: u64::MAX,
            reply,
        };
        let frame = msg
            .to_frame()
            .expect("a cap-valid reply fits the 16 MiB frame");
        assert!(frame.len() <= MAX_RESPONSE_PAYLOAD + 4);
        assert!(ServerMessage::from_frame(&frame).is_ok_and(|back| back == msg));
    }
}

/// Item 531: the protocol 10 reply filled to every cap (the largest `Timeline` reply and 256 not-read spans of the
/// widest times) fits the 16 MiB frame and decodes to itself.
#[test]
fn the_timeline_not_read_reply_filled_to_every_cap_fits_in_a_response_frame() {
    let timeline = max_timeline();
    let (from, to) = (timeline.from.micros(), timeline.to.micros());
    let step = (to - from) / MAX_NOT_READ as i64;
    let msg = ServerMessage::Reply {
        req_id: u64::MAX,
        reply: Reply::TimelineNotRead(Box::new(TimelineNotRead {
            reply: timeline,
            not_read: (0..MAX_NOT_READ as i64)
                .map(|i| NotReadSpan {
                    from: Timestamp::from_micros(from + i * step),
                    to: Timestamp::from_micros(from + (i + 1) * step),
                    cause: NotReadCause::Quarantined,
                })
                .collect(),
            not_read_left_out: u32::MAX,
        })),
    };
    let frame = msg
        .to_frame()
        .expect("a cap-valid reply fits the 16 MiB frame");
    assert!(frame.len() <= MAX_RESPONSE_PAYLOAD + 4);
    assert!(ServerMessage::from_frame(&frame).is_ok_and(|back| back == msg));
}

#[test]
fn v3_requests_filled_to_every_cap_fit_in_a_request_frame() {
    for request in [
        Request::Processes,
        Request::Health,
        Request::AdviceStatus,
        Request::Explain {
            at: Timestamp::from_micros(i64::MIN),
        },
        Request::Timeline(TimelineRequest {
            from: Timestamp::from_micros(i64::MIN),
            to: Timestamp::from_micros(i64::MAX),
            per: TimelinePer::Minute,
            workload: Some(MAX_WORKLOAD),
        }),
        Request::QuerySeriesMeans(SeriesQuery {
            ids: vec![SeriesId(u32::MAX); MAX_QUERY_IDS],
            from: Timestamp::from_micros(i64::MIN),
            to: Timestamp::from_micros(i64::MAX),
            px: MAX_QUERY_PX,
        }),
        Request::QuerySeriesCoverage(SeriesQuery {
            ids: vec![SeriesId(u32::MAX); MAX_QUERY_IDS],
            from: Timestamp::from_micros(i64::MIN),
            to: Timestamp::from_micros(i64::MAX),
            px: MAX_QUERY_PX,
        }),
        Request::Sessions(perfy_wire::sessions::SessionsRequest {
            from: Timestamp::from_micros(i64::MIN),
            to: Timestamp::from_micros(i64::MAX),
            workload: Some(MAX_WORKLOAD),
        }),
    ] {
        let msg = ClientMessage {
            req_id: u64::MAX,
            request,
        };
        let frame = msg.to_frame().expect("fits");
        assert!(frame.len() <= MAX_REQUEST_PAYLOAD + 4);
        assert_eq!(ClientMessage::from_frame(&frame), Ok(msg));
    }
}

/// Property: the v3 messages round-trip canonically (value and bytes).
#[test]
fn v3_messages_round_trip_canonically() {
    check("wire-v3-round-trip", 5_000, |rng, _| {
        let replies = [
            Reply::Processes(Some(Box::new(fixtures::process_snapshot(rng)))),
            Reply::Timeline(Box::new(fixtures::timeline_reply(rng))),
            Reply::Explain(Box::new(fixtures::explain_reply(rng))),
            Reply::Health(fixtures::health(rng)),
            Reply::SeriesMeans(fixtures::series_means(rng)),
            Reply::Sessions(Box::new(fixtures::sessions_reply(rng))),
            Reply::SeriesCoverage(fixtures::series_coverage(rng)),
        ];
        for reply in replies {
            let msg = ServerMessage::Reply { req_id: 1, reply };
            let bytes = msg.to_payload().map_err(|e| format!("{msg:?}: {e}"))?;
            let back = ServerMessage::from_payload(&bytes).map_err(|e| format!("{e}"))?;
            if back != msg || back.to_payload().ok().as_deref() != Some(bytes.as_slice()) {
                return Err(format!("{msg:?} does not round-trip"));
            }
        }
        Ok(())
    });
}

/// UIR-D16 (i): a mean outside its column's extremes is refused by both sides; `split` gives the envelopes of
/// `QuerySeries` and the means in column order.
#[test]
fn column_means_lie_within_their_extremes() {
    let column = Column {
        index: 3,
        first: 1.0,
        min: 1.0,
        max: 2.0,
        last: 2.0,
    };
    for (mean, ok) in [
        (1.0, true),
        (2.0, true),
        (1.5, true),
        (0.5, false),
        (2.5, false),
    ] {
        let c = MeanColumn { column, mean };
        assert_eq!(to_bytes(&c).is_ok(), ok, "{mean}");
    }
    let mut bytes = to_bytes(&MeanColumn { column, mean: 1.5 }).expect("encodes");
    let n = bytes.len();
    bytes[n - 4..].copy_from_slice(&3.0f32.to_le_bytes());
    assert_eq!(
        from_bytes::<MeanColumn>(&bytes),
        Err(DecodeError::Invalid(
            "a column mean lies outside its extremes"
        ))
    );
    let means = SeriesMeans {
        tier: Tier::Raw,
        series: vec![MeanEnvelope {
            id: SeriesId(9),
            columns: vec![MeanColumn { column, mean: 1.25 }],
            gaps: Vec::new(),
        }],
    };
    let (data, m) = means.split();
    assert_eq!(data.series[0].columns, vec![column]);
    assert_eq!(m, vec![vec![1.25]]);
}

/// POWER-COVERAGE (v6): a column without samples and a period outside 1 µs to 1 h are refused by both sides;
/// `into_means` gives the `QuerySeriesMeans` reply and `split` the counts beside the means.
#[test]
fn sample_counts_and_periods_are_bounded() {
    let mean = MeanColumn {
        column: Column {
            index: 2,
            first: 1.0,
            min: 1.0,
            max: 2.0,
            last: 2.0,
        },
        mean: 1.5,
    };
    for (samples, ok) in [(0, false), (1, true), (u32::MAX, true)] {
        let c = CountColumn { mean, samples };
        assert_eq!(to_bytes(&c).is_ok(), ok, "{samples}");
    }
    let mut bytes = to_bytes(&CountColumn { mean, samples: 1 }).expect("encodes");
    let n = bytes.len();
    bytes[n - 1] = 0;
    assert_eq!(
        from_bytes::<CountColumn>(&bytes),
        Err(DecodeError::Invalid("a column without samples"))
    );
    let envelope = |period_us| CountEnvelope {
        id: SeriesId(9),
        period_us,
        columns: vec![CountColumn { mean, samples: 60 }],
        gaps: Vec::new(),
    };
    for (period, ok) in [
        (0, false),
        (1, true),
        (MAX_PERIOD_US, true),
        (MAX_PERIOD_US + 1, false),
    ] {
        assert_eq!(to_bytes(&envelope(period)).is_ok(), ok, "{period}");
    }
    // The period follows the id (one varint byte): a zero there is refused on decode.
    let mut bytes = to_bytes(&envelope(1)).expect("encodes");
    bytes[1] = 0;
    assert_eq!(
        from_bytes::<CountEnvelope>(&bytes),
        Err(DecodeError::Invalid(
            "sampling period not within 1 µs to 1 h"
        ))
    );
    let coverage = SeriesCoverage {
        tier: Tier::Minute,
        series: vec![envelope(1_000_000)],
    };
    let (data, means, counts) = coverage.clone().split();
    assert_eq!(
        (data, means),
        coverage.clone().into_means().split(),
        "the means reply of the same query"
    );
    assert_eq!(
        counts,
        vec![SampleCounts {
            period_us: 1_000_000,
            samples: vec![60]
        }]
    );
}

/// A client of protocol 11 decodes every message a protocol 2 to 10 server sends: the earlier tags keep their
/// layouts (the golden frames of `golden.rs` hold the bytes), and each version's tags follow the earlier ones.
#[test]
fn protocols_3_to_11_only_add_tags() {
    assert_eq!(PROTO_VERSION, 11);
    assert_eq!(PREVIOUS_PROTO_VERSION, PROTO_VERSION - 1);
    assert_eq!(OLDEST_PROTO_VERSION, 2);
    let mut rng = perfy_testkit::rng::Rng::new(3);
    for _ in 0..2_000 {
        let reply = fixtures::reply(&mut rng);
        let v3 = matches!(
            reply,
            Reply::Processes(_)
                | Reply::Timeline(_)
                | Reply::Explain(_)
                | Reply::Health(_)
                | Reply::SeriesMeans(_)
        );
        let v4 = matches!(reply, Reply::Sessions(_));
        let v5 = matches!(reply, Reply::AdviceStatus(_));
        let v6 = matches!(reply, Reply::SeriesCoverage(_));
        let v7 = matches!(reply, Reply::Settings(_));
        let v8 = matches!(reply, Reply::HistorySpan(_));
        let v9 = matches!(reply, Reply::Records(_));
        let v10 = matches!(reply, Reply::TimelineNotRead(_));
        let v11 = matches!(
            reply,
            Reply::SeriesDataNotRead(_) | Reply::SeriesCoverageNotRead(_)
        );
        let tag = ServerMessage::Reply { req_id: 0, reply }
            .to_payload()
            .expect("encodes")[0];
        assert_eq!(v3, (0x8B..=0x8F).contains(&tag), "tag {tag:#04x}");
        assert_eq!(v4, tag == 0x90, "tag {tag:#04x}");
        assert_eq!(v5, tag == 0x91, "tag {tag:#04x}");
        assert_eq!(v6, tag == 0x92, "tag {tag:#04x}");
        assert_eq!(v7, tag == 0x93, "tag {tag:#04x}");
        assert_eq!(v8, tag == 0x94, "tag {tag:#04x}");
        assert_eq!(v9, tag == 0x95, "tag {tag:#04x}");
        assert_eq!(v10, tag == 0x96, "tag {tag:#04x}");
        assert_eq!(v11, (0x97..=0x98).contains(&tag), "tag {tag:#04x}");
    }
}
