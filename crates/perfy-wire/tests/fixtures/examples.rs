//! One fixed, representative message per message type (golden snapshots and rejection tests).
//! Synthetic values: the wire layout, not the data, is under test.

use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::retention::Choice;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_wire::advice::*;
use perfy_wire::records::{
    Component, GroupRecord, MinuteRecord, RecordGroup, Records, RecordsQuery,
};
use perfy_wire::settings::{HistorySpan, MeasuredProfile, PendingChange, Recording, SettingsReply};
use perfy_wire::ui::*;

pub fn build() -> BuildId {
    BuildId::new("0.1.0+88b614f").expect("valid")
}

fn source(name: &str) -> SourceName {
    SourceName::new(name).expect("valid")
}

/// 2026-10-03T12:00:00Z.
fn t0() -> Timestamp {
    Timestamp::from_secs(1_791_028_800)
}

/// The `Timeline` reply of the golden frames, also the reply part of the `TimelineNotRead` golden (item 531).
fn timeline_example() -> perfy_wire::timeline::TimelineReply {
    perfy_wire::timeline::TimelineReply {
        from: at(-240),
        to: t0(),
        per: perfy_wire::timeline::TimelinePer::Second,
        workload: None,
        runs: vec![
            perfy_wire::timeline::TimelineRun {
                from: at(-240),
                to: at(-180),
                seconds: 60,
                state: perfy_wire::timeline::LabelState::Idle,
                limiter: None,
                also_on: Vec::new(),
                workload: None,
                confidence: Some(0.75),
                reason: None,
                tags: Vec::new(),
            },
            perfy_wire::timeline::TimelineRun {
                from: at(-176),
                to: at(-60),
                seconds: 116,
                state: perfy_wire::timeline::LabelState::Limited,
                limiter: perfy_wire::timeline::Name::cut("CPU_ALL"),
                also_on: Vec::new(),
                workload: Some(3),
                confidence: Some(0.8),
                reason: perfy_wire::timeline::Name::cut("DOMINANT_MAX"),
                tags: vec![perfy_wire::timeline::Name::cut("thermal_limit").expect("name")],
            },
        ],
        runs_left_out: 0,
        episodes: vec![perfy_wire::timeline::EpisodeLine {
            start: at(-180),
            end: at(-60),
            resource: perfy_wire::timeline::Name::cut("CPU_ALL").expect("name"),
            sustained: true,
            confidence: 0.75,
            workload: Some(3),
            tags: Vec::new(),
            top: vec![Share {
                name: Line("cl.exe".to_owned()),
                share: 0.25,
            }],
        }],
        episodes_left_out: 0,
        sessions: vec![perfy_wire::timeline::SessionLine {
            start: at(-180),
            end: at(-60),
            workload: 3,
            seconds: 120,
            limiters: vec![perfy_wire::timeline::NameSeconds {
                name: perfy_wire::timeline::Name::cut("CPU_ALL").expect("name"),
                seconds: 116,
            }],
            top: vec![Share {
                name: Line("cl.exe".to_owned()),
                share: 0.25,
            }],
            fps_p50: None,
            fps_p1: None,
        }],
        sessions_left_out: 0,
        events: vec![EventLine {
            at: at(-200),
            kind: EventKind::Annotation,
            text: Line("note: build start".to_owned()),
        }],
        notes: Vec::new(),
    }
}

fn at(offset_s: i64) -> Timestamp {
    t0().checked_add_micros(offset_s * 1_000_000)
        .expect("in range")
}

pub fn client() -> Vec<(&'static str, ClientMessage)> {
    let msg = |req_id, request| ClientMessage { req_id, request };
    vec![
        (
            "hello",
            msg(
                1,
                Request::Hello(Hello {
                    proto_version: PROTO_VERSION,
                    build_id: build(),
                    client_kind: ClientKind::Ui,
                }),
            ),
        ),
        ("status", msg(2, Request::Status)),
        (
            "diagnostics",
            msg(3, Request::Diagnostics { quick_check: true }),
        ),
        ("catalog", msg(4, Request::Catalog { epoch: 7 })),
        ("inventory", msg(5, Request::Inventory)),
        (
            "query-series",
            msg(
                6,
                Request::QuerySeries(SeriesQuery {
                    ids: vec![SeriesId(1), SeriesId(300)],
                    from: t0(),
                    to: at(3600),
                    px: 1920,
                }),
            ),
        ),
        (
            "subscribe-ids",
            msg(
                7,
                Request::Subscribe(SeriesSelection::Ids(vec![SeriesId(1), SeriesId(2)])),
            ),
        ),
        (
            "subscribe-all",
            msg(8, Request::Subscribe(SeriesSelection::All)),
        ),
        ("unsubscribe", msg(9, Request::Unsubscribe { sub_id: 1 })),
        ("cancel", msg(10, Request::Cancel { req_id: 6 })),
        (
            "annotate",
            msg(
                11,
                Request::Annotate(Annotation {
                    from: t0(),
                    to: at(600),
                    kind: AnnotationKind::Change,
                    text: AnnotationText::new("EXPO enabled (DDR5-6000)").expect("valid"),
                }),
            ),
        ),
        (
            "mark-start",
            msg(
                12,
                Request::Mark(Mark {
                    action: MarkAction::Start,
                    label: MarkLabel::new("cargo build -r").expect("valid"),
                    run: None,
                    root: None,
                    workload: None,
                }),
            ),
        ),
        (
            "mark-start-root",
            msg(
                17,
                Request::Mark(Mark {
                    action: MarkAction::Start,
                    label: MarkLabel::new("cargo build -r").expect("valid"),
                    run: None,
                    root: Some(RunRoot {
                        pid: 18_220,
                        create_time: 134_041_368_000_000_000,
                    }),
                    workload: None,
                }),
            ),
        ),
        (
            "mark-start-render",
            msg(
                18,
                Request::Mark(Mark {
                    action: MarkAction::Start,
                    label: MarkLabel::new("blender -b scene.blend -a").expect("valid"),
                    run: None,
                    root: Some(RunRoot {
                        pid: 18_221,
                        create_time: 134_041_368_000_000_000,
                    }),
                    workload: Some(RunWorkload::Render),
                }),
            ),
        ),
        ("advice", msg(14, Request::Advice { at: Some(at(60)) })),
        ("advice-now", msg(15, Request::Advice { at: None })),
        (
            "compare",
            msg(
                16,
                Request::Compare(CompareRequest {
                    a_from: at(-86_400),
                    a_to: t0(),
                    b_from: t0(),
                    b_to: at(86_400),
                    workload: None,
                    label: Some(MarkLabel::new("cargo build -r").expect("valid")),
                }),
            ),
        ),
        ("processes", msg(17, Request::Processes)),
        (
            "timeline",
            msg(
                18,
                Request::Timeline(perfy_wire::timeline::TimelineRequest {
                    from: at(-3600),
                    to: t0(),
                    per: perfy_wire::timeline::TimelinePer::Minute,
                    workload: Some(2),
                }),
            ),
        ),
        ("explain", msg(19, Request::Explain { at: at(-90) })),
        (
            "timeline-not-read",
            msg(
                31,
                Request::TimelineNotRead(perfy_wire::timeline::TimelineRequest {
                    from: at(-240),
                    to: t0(),
                    per: perfy_wire::timeline::TimelinePer::Second,
                    workload: None,
                }),
            ),
        ),
        (
            "query-series-not-read",
            msg(
                32,
                Request::QuerySeriesNotRead(SeriesQuery {
                    ids: vec![SeriesId(1), SeriesId(7)],
                    from: at(-3600),
                    to: t0(),
                    px: 1920,
                }),
            ),
        ),
        (
            "query-series-coverage-not-read",
            msg(
                33,
                Request::QuerySeriesCoverageNotRead(SeriesQuery {
                    ids: vec![SeriesId(1)],
                    from: at(-86_400),
                    to: t0(),
                    px: 720,
                }),
            ),
        ),
        (
            "sessions",
            msg(
                22,
                Request::Sessions(perfy_wire::sessions::SessionsRequest {
                    from: at(-86_400),
                    to: t0(),
                    workload: Some(2),
                }),
            ),
        ),
        ("health", msg(20, Request::Health)),
        ("advice-status", msg(23, Request::AdviceStatus)),
        ("settings", msg(25, Request::Settings)),
        ("history-span", msg(29, Request::HistorySpan)),
        (
            "query-records",
            msg(
                30,
                Request::QueryRecords(RecordsQuery {
                    groups: vec![
                        RecordGroup {
                            component: Component::Drives,
                            ids: vec![SeriesId(12), SeriesId(13)],
                        },
                        RecordGroup {
                            component: Component::NetworkAdapters,
                            ids: vec![SeriesId(40)],
                        },
                        RecordGroup {
                            component: Component::ProcessorAndGraphics,
                            ids: vec![SeriesId(2), SeriesId(300)],
                        },
                    ],
                }),
            ),
        ),
        (
            "set-retention",
            msg(
                26,
                Request::SetRetention {
                    choice: Choice::OneYear,
                },
            ),
        ),
        (
            "set-recording-off",
            msg(27, Request::SetRecording { on: false }),
        ),
        (
            "set-recording-on",
            msg(28, Request::SetRecording { on: true }),
        ),
        (
            "query-series-coverage",
            msg(
                24,
                Request::QuerySeriesCoverage(SeriesQuery {
                    ids: vec![SeriesId(1), SeriesId(7)],
                    from: at(-86_400),
                    to: t0(),
                    px: 720,
                }),
            ),
        ),
        (
            "query-series-means",
            msg(
                21,
                Request::QuerySeriesMeans(SeriesQuery {
                    ids: vec![SeriesId(1), SeriesId(7)],
                    from: at(-3600),
                    to: t0(),
                    px: 1920,
                }),
            ),
        ),
        (
            "mark-stop-run",
            msg(
                13,
                Request::Mark(Mark {
                    action: MarkAction::Stop,
                    label: MarkLabel::new("cargo build -r").expect("valid"),
                    run: Some(RunResult {
                        wall_us: 93_500_000,
                        exit_code: 0,
                        cpu_us: Some(2_400_000_000),
                    }),
                    root: None,
                    workload: None,
                }),
            ),
        ),
    ]
}

fn desc(metric: &str, entity: EntityKey, src: &str, unit: Unit, lsb: f64) -> SeriesDesc {
    SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).expect("valid"),
            entity,
            source: source(src),
        },
        unit,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(lsb).expect("valid"),
        counter_bits: None,
    }
}

pub fn server() -> Vec<(&'static str, ServerMessage)> {
    let reply = |req_id, reply| ServerMessage::Reply { req_id, reply };
    let mut energy = desc(
        "cpu.energy.package",
        EntityKey::cpu_package(0),
        "emi",
        Unit::Joule,
        0.001,
    );
    energy.kind = SeriesKind::Delta;
    energy.counter_bits = Some(64);
    vec![
        (
            "hello-ack",
            reply(
                1,
                Reply::HelloAck(HelloAck {
                    proto_version: PROTO_VERSION,
                    build_id: build(),
                }),
            ),
        ),
        (
            "status-reply",
            reply(
                2,
                Reply::Status(StatusReply {
                    state: ServiceState::Running,
                    config_error: false,
                    no_agent_in_session: true,
                    sources: vec![
                        SourceEntry {
                            source: source("pdh"),
                            status: SourceStatus::Ok,
                        },
                        SourceEntry {
                            source: source("rmsdk"),
                            status: SourceStatus::Unavailable {
                                reason: ReasonCode::BrokerNotRunning,
                                detail: "PerfyBroker stopped".to_owned(),
                            },
                        },
                        SourceEntry {
                            source: source("adlx"),
                            status: SourceStatus::Disabled {
                                reason: ReasonCode::DisabledByConfig,
                            },
                        },
                    ],
                }),
            ),
        ),
        (
            "diagnostics-reply",
            reply(
                3,
                Reply::Diagnostics(DiagnosticsReply {
                    proto_version: PROTO_VERSION,
                    build_id: build(),
                    uptime_us: 3_600_000_000,
                    last_stage_commit: Some(at(-1)),
                    db_bytes: 52_428_800,
                    wal_bytes: 4_194_304,
                    quick_check: QuickCheck::Ok,
                    providers: vec![ProviderDiag {
                        source: source("pdh"),
                        status: SourceStatus::Degraded {
                            reason: ReasonCode::Transient,
                            detail: "late".to_owned(),
                        },
                        samples: 3600,
                        cpu_time_us: 1_250_000,
                    }],
                    process_cpu_time_us: 9_000_000,
                    working_set_bytes: 41_943_040,
                    private_bytes: 31_457_280,
                    stored_samples: 1_000_000,
                    stored_sample_bytes: 1_500_000,
                }),
            ),
        ),
        (
            "catalog-full",
            reply(
                4,
                Reply::Catalog(CatalogReply::Full {
                    epoch: 8,
                    series: vec![
                        CatalogEntry {
                            id: SeriesId(1),
                            desc: desc(
                                "cpu.busy",
                                EntityKey::cpu_logical(0, 1, 9, 19),
                                "pdh-cpu",
                                Unit::Ratio,
                                0.001,
                            ),
                        },
                        CatalogEntry {
                            id: SeriesId(2),
                            desc: energy,
                        },
                    ],
                }),
            ),
        ),
        (
            "catalog-unchanged",
            reply(5, Reply::Catalog(CatalogReply::Unchanged { epoch: 8 })),
        ),
        (
            "inventory-reply",
            reply(
                6,
                Reply::Inventory(Some(InventorySnapshot {
                    taken_at: t0(),
                    items: vec![
                        InventoryItem {
                            key: InventoryKey::new("bios.version").expect("valid"),
                            value: "1.A0".to_owned(),
                        },
                        InventoryItem {
                            key: InventoryKey::new("memory.speed_mts").expect("valid"),
                            value: "6000".to_owned(),
                        },
                    ],
                })),
            ),
        ),
        ("inventory-none", reply(7, Reply::Inventory(None))),
        (
            "series-data",
            reply(
                8,
                Reply::SeriesData(SeriesData {
                    tier: Tier::Raw,
                    series: vec![SeriesEnvelope {
                        id: SeriesId(1),
                        columns: vec![
                            Column {
                                index: 0,
                                first: 0.25,
                                min: 0.125,
                                max: 0.75,
                                last: 0.5,
                            },
                            Column {
                                index: 1919,
                                first: 1.0,
                                min: 1.0,
                                max: 1.0,
                                last: 1.0,
                            },
                        ],
                        gaps: vec![Gap {
                            from: at(600),
                            to: at(900),
                            reason: GapReason::Suspend,
                        }],
                    }],
                }),
            ),
        ),
        ("subscribed", reply(9, Reply::Subscribed { sub_id: 1 })),
        ("processes-none", reply(17, Reply::Processes(None))),
        (
            "processes-reply",
            reply(
                17,
                Reply::Processes(Some(Box::new(perfy_wire::processes::ProcessSnapshot {
                    group: GroupId(2),
                    tick: t0(),
                    interval_us: 1_000_000,
                    data: perfy_model::process::ProcessTick {
                        rows: vec![perfy_model::process::ProcessRow {
                            pid: 4242,
                            create_time: 134_041_536_000_000_000,
                            parent_pid: 4100,
                            image: std::sync::Arc::from("game.exe"),
                            cpu_time: Some(9_500_000),
                            working_set: 3 << 30,
                            private_bytes: 4 << 30,
                            io_read_bytes: Some(1 << 20),
                            io_write_bytes: Some(0),
                            threads: 96,
                            max_thread_busy: Some(0.75),
                            busiest_thread_id: Some(4300),
                            saturated_threads: 1,
                            session: None,
                            in_run: false,
                            run_render: false,
                            gpu: Some(perfy_model::process::GpuUse {
                                util_3d: 0.875,
                                util_compute: 0.0,
                                util_video_codec: 0.125,
                            }),
                        }],
                        other: perfy_model::process::OtherBucket {
                            processes: 331,
                            cpu_time: 2_500_000,
                            private_bytes: 6 << 30,
                            io_bytes: 4096,
                        },
                        foreground: Some((4242, 134_041_536_000_000_000)),
                    },
                }))),
            ),
        ),
        (
            "timeline-reply",
            reply(18, Reply::Timeline(Box::new(timeline_example()))),
        ),
        (
            "advice-status-reply",
            reply(
                23,
                Reply::AdviceStatus(Box::new(AdviceStatusReply {
                    computed_at: Some(at(-180)),
                    running: false,
                    evaluations: 3,
                    last: Some(EvaluationLine {
                        started: at(-185),
                        total_us: 4_210_000,
                        outcome: EvaluationOutcome::Done,
                        parts: vec![
                            PartTime {
                                name: Line("memory (D4)".to_owned()),
                                us: 2_100_000,
                            },
                            PartTime {
                                name: Line("cross scan".to_owned()),
                                us: 1_500_000,
                            },
                        ],
                        error: None,
                    }),
                })),
            ),
        ),
        (
            "sessions-reply",
            reply(
                22,
                Reply::Sessions(Box::new(perfy_wire::sessions::SessionsReply {
                    from: at(-86_400),
                    to: t0(),
                    workload: None,
                    sessions: vec![perfy_wire::sessions::SessionSummary {
                        start: at(-7_200),
                        end: at(-3_600),
                        workload: 2,
                        seconds: 3_540,
                        states: vec![
                            perfy_wire::sessions::StateSeconds {
                                state: perfy_wire::timeline::LabelState::Limited,
                                seconds: 3_000,
                            },
                            perfy_wire::sessions::StateSeconds {
                                state: perfy_wire::timeline::LabelState::Capped,
                                seconds: 540,
                            },
                        ],
                        limiters: vec![perfy_wire::timeline::NameSeconds {
                            name: perfy_wire::timeline::Name::cut("GPU 1002:7550").expect("name"),
                            seconds: 3_000,
                        }],
                        peaks: vec![perfy_wire::sessions::Peak {
                            name: perfy_wire::timeline::Name::cut("GPU 1002:7550").expect("name"),
                            score: 0.875,
                        }],
                        top: vec![Share {
                            name: Line("game.exe".to_owned()),
                            share: 0.75,
                        }],
                        fps_p50: Some(144.0),
                        fps_p1: Some(62.5),
                    }],
                    sessions_left_out: 0,
                    events: vec![
                        EventLine {
                            at: at(-9_000),
                            kind: EventKind::Sleep,
                            text: Line("the PC went to sleep".to_owned()),
                        },
                        EventLine {
                            at: at(-8_000),
                            kind: EventKind::Wake,
                            text: Line("the PC woke up".to_owned()),
                        },
                    ],
                    events_left_out: 3,
                    notes: Vec::new(),
                })),
            ),
        ),
        (
            "explain-reply",
            reply(
                19,
                Reply::Explain(Box::new(perfy_wire::timeline::ExplainReply {
                    at: at(-90),
                    from: at(-390),
                    lines: vec![
                        Line("explain 2026-10-03T11:58:30Z".to_owned()),
                        Line("state LIMITED, dominant CPU_ALL".to_owned()),
                    ],
                })),
            ),
        ),
        (
            "health-reply",
            reply(
                20,
                Reply::Health(perfy_wire::health::HealthReply {
                    pages: Some(perfy_wire::health::PageCounts {
                        page_size: 4096,
                        page_count: 301_408,
                        freelist_count: 3,
                    }),
                    analytics: Some(perfy_wire::health::AnalyticsCounters {
                        queued: 86_400,
                        dropped: 2,
                        written: 86_398,
                        errors: 0,
                        foreground_refused: 1,
                        targets_refused: 0,
                    }),
                    frame_timing: Some(perfy_wire::health::FrameTimingCounters {
                        targets_gone: 3,
                        unconfirmed: 0,
                        session_stop_failures: 1,
                    }),
                    disk_full: false,
                    store_error: false,
                }),
            ),
        ),
        (
            "series-means",
            reply(
                21,
                Reply::SeriesMeans(SeriesMeans {
                    tier: Tier::Minute,
                    series: vec![MeanEnvelope {
                        id: SeriesId(1),
                        columns: vec![MeanColumn {
                            column: Column {
                                index: 0,
                                first: 0.25,
                                min: 0.125,
                                max: 0.75,
                                last: 0.5,
                            },
                            mean: 0.375,
                        }],
                        gaps: Vec::new(),
                    }],
                }),
            ),
        ),
        (
            "series-coverage",
            reply(
                24,
                Reply::SeriesCoverage(SeriesCoverage {
                    tier: Tier::Hour,
                    series: vec![CountEnvelope {
                        id: SeriesId(1),
                        period_us: 1_000_000,
                        columns: vec![CountColumn {
                            mean: MeanColumn {
                                column: Column {
                                    index: 3,
                                    first: 0.25,
                                    min: 0.125,
                                    max: 0.75,
                                    last: 0.5,
                                },
                                mean: 0.375,
                            },
                            samples: 2_400,
                        }],
                        gaps: vec![Gap {
                            from: at(-3600),
                            to: at(-1800),
                            reason: GapReason::Unknown,
                        }],
                    }],
                }),
            ),
        ),
        (
            "settings-reply",
            reply(
                25,
                Reply::Settings(Box::new(SettingsReply {
                    choice: Choice::OneYear,
                    pending: Some(PendingChange {
                        kept: Choice::KeepSummaries,
                        not_before: at(43_200),
                        at: at(54_000),
                        raw_before: None,
                        minute_before: None,
                        history_before: Some(at(-31_492_800)),
                    }),
                    recording: Recording::Stopped { since: at(-600) },
                    error: None,
                    profile: MeasuredProfile {
                        raw_bytes_per_day: Some(27_050_000),
                        minute_bytes_per_day: Some(1_800_000),
                        hour_bytes_per_day: Some(90_000),
                        rest_bytes_per_day: Some(60_000),
                        overhead_permille: Some(1_130),
                        recording_permille: Some(412),
                        observed_days: 41,
                    },
                })),
            ),
        ),
        (
            "timeline-not-read-reply",
            reply(
                31,
                Reply::TimelineNotRead(Box::new(perfy_wire::timeline::TimelineNotRead {
                    reply: timeline_example(),
                    not_read: vec![
                        perfy_wire::timeline::NotReadSpan {
                            from: at(-180),
                            to: at(-176),
                            cause: perfy_wire::timeline::NotReadCause::Undecodable,
                        },
                        perfy_wire::timeline::NotReadSpan {
                            from: at(-60),
                            to: t0(),
                            cause: perfy_wire::timeline::NotReadCause::Quarantined,
                        },
                    ],
                    not_read_left_out: 0,
                })),
            ),
        ),
        (
            "series-data-not-read-reply",
            reply(
                32,
                Reply::SeriesDataNotRead(Box::new(SeriesDataNotRead {
                    data: SeriesData {
                        tier: Tier::Raw,
                        series: vec![
                            SeriesEnvelope {
                                id: SeriesId(1),
                                columns: vec![Column {
                                    index: 0,
                                    first: 0.25,
                                    min: 0.125,
                                    max: 0.75,
                                    last: 0.5,
                                }],
                                gaps: vec![Gap {
                                    from: at(-1800),
                                    to: at(-900),
                                    reason: GapReason::Unknown,
                                }],
                            },
                            SeriesEnvelope {
                                id: SeriesId(7),
                                columns: Vec::new(),
                                gaps: Vec::new(),
                            },
                        ],
                    },
                    not_read: ChartNotRead {
                        from: at(-3600),
                        to: t0(),
                        series: vec![
                            SeriesNotRead {
                                spans: vec![perfy_wire::timeline::NotReadSpan {
                                    from: at(-1800),
                                    to: at(-900),
                                    cause: perfy_wire::timeline::NotReadCause::Undecodable,
                                }],
                                left_out: 0,
                            },
                            SeriesNotRead::default(),
                        ],
                    },
                })),
            ),
        ),
        (
            "series-coverage-not-read-reply",
            reply(
                33,
                Reply::SeriesCoverageNotRead(Box::new(SeriesCoverageNotRead {
                    data: SeriesCoverage {
                        tier: Tier::Minute,
                        series: vec![CountEnvelope {
                            id: SeriesId(1),
                            period_us: 1_000_000,
                            columns: vec![CountColumn {
                                mean: MeanColumn {
                                    column: Column {
                                        index: 3,
                                        first: 0.25,
                                        min: 0.125,
                                        max: 0.75,
                                        last: 0.5,
                                    },
                                    mean: 0.375,
                                },
                                samples: 60,
                            }],
                            gaps: vec![Gap {
                                from: at(-7200),
                                to: at(-3600),
                                reason: GapReason::Unknown,
                            }],
                        }],
                    },
                    not_read: ChartNotRead {
                        from: at(-86_400),
                        to: t0(),
                        series: vec![SeriesNotRead {
                            spans: vec![perfy_wire::timeline::NotReadSpan {
                                from: at(-7200),
                                to: at(-3600),
                                cause: perfy_wire::timeline::NotReadCause::Quarantined,
                            }],
                            left_out: 0,
                        }],
                    },
                })),
            ),
        ),
        (
            "records-reply",
            reply(
                30,
                Reply::Records(Records {
                    groups: vec![
                        GroupRecord {
                            since: Some(at(-86_400)),
                            record: Some(MinuteRecord {
                                at: at(-3_600),
                                mean: 2.8e8,
                            }),
                        },
                        GroupRecord {
                            since: None,
                            record: Some(MinuteRecord {
                                at: at(-600),
                                mean: 1.25e6,
                            }),
                        },
                        GroupRecord {
                            since: Some(at(-60)),
                            record: None,
                        },
                    ],
                }),
            ),
        ),
        (
            "history-span-reply",
            reply(
                29,
                Reply::HistorySpan(HistorySpan {
                    now: at(0),
                    raw: Some(at(-864_000)),
                    minute: Some(at(-1_728_000)),
                    history: None,
                }),
            ),
        ),
        (
            "settings-reply-default",
            reply(
                26,
                Reply::Settings(Box::new(SettingsReply {
                    choice: Choice::KeepSummaries,
                    pending: None,
                    recording: Recording::On,
                    error: Some("settings.toml: unknown key `history`".to_owned()),
                    profile: MeasuredProfile::default(),
                })),
            ),
        ),
        (
            "series-data-recording-stopped",
            reply(
                8,
                Reply::SeriesData(SeriesData {
                    tier: Tier::Minute,
                    series: vec![SeriesEnvelope {
                        id: SeriesId(1),
                        columns: Vec::new(),
                        gaps: vec![Gap {
                            from: at(-600),
                            to: t0(),
                            reason: GapReason::RecordingStopped,
                        }],
                    }],
                }),
            ),
        ),
        (
            "sessions-reply-settings-events",
            reply(
                22,
                Reply::Sessions(Box::new(perfy_wire::sessions::SessionsReply {
                    from: at(-86_400),
                    to: t0(),
                    workload: None,
                    sessions: Vec::new(),
                    sessions_left_out: 0,
                    events: vec![
                        EventLine {
                            at: at(-9_000),
                            kind: EventKind::RetentionChange,
                            text: Line(
                                "the history size was changed from All to 1 year".to_owned(),
                            ),
                        },
                        EventLine {
                            at: at(-600),
                            kind: EventKind::RecordingChange,
                            text: Line("recording was stopped from Settings".to_owned()),
                        },
                    ],
                    events_left_out: 0,
                    notes: Vec::new(),
                })),
            ),
        ),
        (
            "error-not-allowed",
            ServerMessage::Error(ErrorReply {
                req_id: Some(27),
                code: ErrorCode::NotAllowed,
                detail: "only the configured reader may change the settings".to_owned(),
            }),
        ),
        ("ack", reply(10, Reply::Ack)),
        (
            "live-frame",
            ServerMessage::Push {
                sub_id: 1,
                push: Push::Frame(GroupFrame {
                    group: GroupId(1),
                    tick: t0(),
                    samples: vec![
                        (
                            SeriesId(1),
                            Sample {
                                value: Some(0.375),
                                flags: SampleFlags::NONE,
                            },
                        ),
                        (
                            SeriesId(2),
                            Sample {
                                value: None,
                                flags: SampleFlags::STALE,
                            },
                        ),
                    ],
                }),
            },
        ),
        (
            "lagged",
            ServerMessage::Push {
                sub_id: 1,
                push: Push::Lagged { dropped: 12 },
            },
        ),
        (
            "error",
            ServerMessage::Error(ErrorReply {
                req_id: Some(1),
                code: ErrorCode::ProtocolMismatch,
                detail: "server build 0.1.0+88b614f".to_owned(),
            }),
        ),
        (
            "advice-reply",
            reply(
                17,
                Reply::Advice(Box::new(AdviceReply {
                    at: at(60),
                    inventory_at: Some(t0()),
                    from: at(-2_592_000),
                    to: at(60),
                    versions: vec![1],
                    inputs: vec![Line("labels over the last 30 days: 3600 s".to_owned())],
                    day0: vec![AdviceItem {
                        id: Line("D3".to_owned()),
                        title: Line("Smart Access Memory (Resizable BAR)".to_owned()),
                        state: ItemState::Advised,
                        state_text: Line("advised".to_owned()),
                        severity: Some(ItemSeverity::Warning),
                        cost: Some(ItemCost::Free),
                        confidence: Some(ItemConfidence::High),
                        score: None,
                        summary: Line("Resizable BAR is off.".to_owned()),
                        evidence: vec![EvidenceLine {
                            source: Line("inventory gpu.1.bar_max".to_owned()),
                            value: Line("256 MiB".to_owned()),
                        }],
                        missing: Vec::new(),
                        after: vec![Line("D1".to_owned())],
                        actions: vec![Line("Enable Re-Size BAR in the BIOS.".to_owned())],
                        purchase: None,
                        ceiling: None,
                        sources: Vec::new(),
                        notes: Vec::new(),
                    }],
                    workloads: vec![WorkloadBlock {
                        workload: 3,
                        sessions: 12,
                        seconds: 10_800,
                        days: 6,
                        confidence: Some(0.82),
                        minimum: Some(Line("≥ 10 builds or ≥ 2 h".to_owned())),
                        minimum_met: true,
                        states: vec![Share {
                            name: Line("LIMITED".to_owned()),
                            share: 0.92,
                        }],
                        limiters: vec![Share {
                            name: Line("CPU_ALL".to_owned()),
                            share: 0.7,
                        }],
                        fps_p50: None,
                        fps_p1: None,
                        items: Vec::new(),
                    }],
                    cross: Vec::new(),
                    events: vec![EventLine {
                        at: at(-3600),
                        kind: perfy_wire::advice::EventKind::Change,
                        text: Line("gpu.1.resizable_bar: off -> on".to_owned()),
                    }],
                })),
            ),
        ),
        (
            "compare-reply",
            reply(
                18,
                Reply::Compare(Box::new(CompareReply {
                    filter: Line("perfy run label \"build\"".to_owned()),
                    a: SideLine {
                        name: Line("before".to_owned()),
                        from: at(-86_400),
                        to: t0(),
                        units: 4,
                        seconds: 1200,
                    },
                    b: SideLine {
                        name: Line("after".to_owned()),
                        from: t0(),
                        to: at(86_400),
                        units: 4,
                        seconds: 1200,
                    },
                    metrics: vec![MetricLine {
                        name: Line("wall time".to_owned()),
                        unit: Line("s".to_owned()),
                        higher_better: Some(false),
                        a: Some(EstimateLine {
                            n: 4,
                            mean: 301.5,
                            lo: Some(300.5),
                            hi: Some(302.5),
                        }),
                        b: Some(EstimateLine {
                            n: 4,
                            mean: 275.5,
                            lo: Some(274.5),
                            hi: Some(276.5),
                        }),
                        diff: Some(EstimateLine {
                            n: 0,
                            mean: -26.0,
                            lo: Some(-27.5),
                            hi: Some(-24.5),
                        }),
                    }],
                    limiters: vec![LimiterPair {
                        name: Line("CPU_ALL".to_owned()),
                        a: 0.987,
                        b: 0.987,
                    }],
                    warnings: Vec::new(),
                    not_checked: vec![Line("coolant temperature (not measured)".to_owned())],
                })),
            ),
        ),
        (
            "error-no-request",
            ServerMessage::Error(ErrorReply {
                req_id: None,
                code: ErrorCode::Malformed,
                detail: String::new(),
            }),
        ),
    ]
}
