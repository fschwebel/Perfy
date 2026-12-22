//! Agent message set (ipc.md §7): round trips, canonical form, the handshake layouts shared with the UI set,
//! caps and rejections, golden frames (`tests/golden/agent-<name>.hex`, rewritten with `PERFY_BLESS=1`) and the
//! arbitrary-bytes campaigns (100 000 cases per decoder by default, 10^6 in the `slow_` tier).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_testkit::rng::Rng;
use perfy_testkit::{check, golden};
use perfy_wire::agent::*;
use perfy_wire::codec::{DecodeError, EncodeError};
use perfy_wire::ui::{
    BuildId, ClientKind, ClientMessage, ErrorCode, ErrorReply, Hello, HelloAck, Reply, Request,
    ServerMessage,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

const AGENT_TAGS: [u8; 17] = [
    0x01, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2E,
    0x2F,
];
const COLLECTOR_TAGS: [u8; 4] = [0x81, 0xFF, 0xA0, 0xA1];

fn pick<T: Clone>(rng: &mut Rng, items: &[T]) -> T {
    items[rng.below(items.len() as u64) as usize].clone()
}

fn size(rng: &mut Rng, max: usize) -> usize {
    let limit = if rng.chance(0.75) { 3 } else { 40 };
    rng.below(limit.min(max) as u64 + 1) as usize
}

fn build() -> BuildId {
    BuildId::new("0.1.0+88b614f").expect("valid")
}

fn instance(rng: &mut Rng) -> GpuInstance {
    let text = pick(
        rng,
        &[
            r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1A2B3C&0&0019",
            r"PCI\VEN_1002&DEV_13C0\3&2&0&0",
            "X",
        ],
    );
    GpuInstance::new(&format!("{text}{}", rng.below(4))).expect("valid")
}

fn metrics_split(rng: &mut Rng) -> (Vec<AgentMetric>, Vec<Unsupported>) {
    let (mut supported, mut unsupported) = (Vec::new(), Vec::new());
    for &m in AgentMetric::ALL {
        match rng.below(3) {
            0 => supported.push(m),
            1 => unsupported.push(Unsupported {
                metric: m,
                reason: pick(rng, ReasonCode::all()),
            }),
            _ => {}
        }
    }
    (supported, unsupported)
}

fn gpus(rng: &mut Rng) -> Vec<GpuDecl> {
    let mut out: Vec<GpuDecl> = Vec::new();
    for _ in 0..size(rng, MAX_GPUS) {
        let instance = instance(rng);
        if out.iter().any(|g| g.instance == instance) {
            continue;
        }
        let (supported, unsupported) = metrics_split(rng);
        out.push(GpuDecl {
            instance,
            supported,
            unsupported,
        });
    }
    out
}

fn value(rng: &mut Rng) -> f64 {
    pick(
        rng,
        &[0.0, -1.5, 1.0, 37.5, 1e9, f64::MAX, f64::MIN_POSITIVE],
    )
}

fn status(rng: &mut Rng) -> SourceStatus {
    let reason = pick(rng, ReasonCode::all());
    match rng.below(4) {
        0 => SourceStatus::Ok,
        1 => SourceStatus::Degraded {
            reason,
            detail: "d".to_owned(),
        },
        2 => SourceStatus::Unavailable {
            reason,
            detail: String::new(),
        },
        _ => SourceStatus::Disabled { reason },
    }
}

fn agent_message(rng: &mut Rng) -> AgentMessage {
    match rng.below(17) {
        // Item 466: any index the codec carries, or none.
        16 => AgentMessage::ForegroundDisplay(
            (rng.below(5) != 0).then(|| rng.below(u64::from(MAX_DISPLAY_INDEX) + 1) as u8),
        ),
        // Item 406: any finite rate, the absurd ones included (the collector judges them), or none.
        15 => AgentMessage::ForegroundRefresh((rng.below(5) != 0).then(|| {
            let any = value(rng);
            pick(rng, &[any, 59.94, 143.856, 1e-300])
        })),
        14 => AgentMessage::GameBar(pick(rng, GameBar::ALL)),
        13 => {
            let mut displays = Vec::new();
            for i in 0..size(rng, MAX_DISPLAYS) {
                displays.push(ConnectedDisplay {
                    monitor: (rng.below(4) != 0).then(|| {
                        MonitorId::new(&format!("DISPLAY\\ABC1234\\4&1A2B3C4D&0&UID{i}")).unwrap()
                    }),
                    connection: pick(rng, &DisplayConnection::ALL),
                    primary: i == 0,
                });
            }
            AgentMessage::Displays(displays)
        }
        12 => AgentMessage::WslConfig(match rng.below(5) {
            0 => WslConfig::Absent,
            1 => {
                let mut hash = [0u8; 32];
                for b in &mut hash {
                    *b = rng.next_u64() as u8;
                }
                WslConfig::Present(hash)
            }
            2 => WslConfig::TooLarge,
            3 => WslConfig::Unreadable,
            _ => WslConfig::NotChecked,
        }),
        11 => AgentMessage::GameListed(GameListed {
            pid: rng.next_u64() as u32,
            create_time: rng.edgy_i64(),
            listed: pick(rng, GameListing::ALL),
        }),
        9 => {
            let mut values: Vec<CoolerValue> = Vec::new();
            for &metric in CoolerMetric::ALL {
                if rng.chance(0.7) {
                    values.push(CoolerValue {
                        metric,
                        value: value(rng),
                    });
                }
            }
            AgentMessage::Cooler(CoolerSample {
                qpc: rng.next_u64(),
                values,
            })
        }
        10 => AgentMessage::CoolerStatus(status(rng)),
        0 => AgentMessage::Hello {
            req_id: rng.next_u64(),
            hello: Hello {
                proto_version: rng.next_u64() as u32,
                build_id: build(),
                client_kind: pick(rng, ClientKind::ALL),
            },
        },
        1 => AgentMessage::Heartbeat,
        2 => AgentMessage::Gpus(gpus(rng)),
        3 => AgentMessage::Samples(Samples {
            qpc: rng.next_u64(),
            values: (0..size(rng, MAX_SERIES))
                .map(|_| GpuValue {
                    gpu: rng.next_u64() as u8,
                    metric: pick(rng, AgentMetric::ALL),
                    value: value(rng),
                })
                .collect(),
        }),
        4 => AgentMessage::Foreground(if rng.chance(0.3) {
            None
        } else {
            Some(ForegroundProcess {
                pid: rng.next_u64() as u32,
                create_time: rng.edgy_i64(),
                image: ImageName::new(pick(rng, &["cargo.exe", "a", "Game Name.exe", "é.exe"]))
                    .unwrap(),
            })
        }),
        5 => AgentMessage::InputIdle {
            idle_ms: rng.next_u64() as u32,
        },
        6 => AgentMessage::GameMode(pick(rng, GameMode::ALL)),
        7 => {
            let mut volumes = Vec::new();
            for letter in b'A'..=b'Z' {
                if rng.chance(0.1) {
                    volumes.push(Volume {
                        letter,
                        protection: rng.next_u64() as u8,
                    });
                }
            }
            AgentMessage::BitLocker(volumes)
        }
        _ => AgentMessage::GpuStatus(status(rng)),
    }
}

fn collector_message(rng: &mut Rng) -> CollectorMessage {
    match rng.below(4) {
        0 => CollectorMessage::HelloAck {
            req_id: rng.next_u64(),
            ack: HelloAck {
                proto_version: rng.next_u64() as u32,
                build_id: build(),
            },
        },
        1 => CollectorMessage::Error(ErrorReply {
            req_id: rng.chance(0.5).then(|| rng.next_u64()),
            code: pick(rng, ErrorCode::ALL),
            detail: "detail".to_owned(),
        }),
        2 => CollectorMessage::Configure(Configure {
            gpu: rng.chance(0.5),
            gpu_interval_ms: 250 * (1 + rng.below(20) as u16),
        }),
        _ => CollectorMessage::Shutdown(pick(rng, ShutdownReason::ALL)),
    }
}

#[test]
fn agent_messages_round_trip_canonically() {
    check("agent-round-trip", 20_000, |rng, _| {
        let msg = agent_message(rng);
        let bytes = msg.to_payload().map_err(|e| format!("{msg:?}: {e}"))?;
        let back = AgentMessage::from_payload(&bytes).map_err(|e| format!("{msg:?}: {e}"))?;
        if back != msg {
            return Err(format!("{msg:?} came back as {back:?}"));
        }
        (back.to_payload().map_err(|e| e.to_string())? == bytes)
            .then_some(())
            .ok_or_else(|| format!("re-encoding differs for {msg:?}"))
    });
}

#[test]
fn collector_messages_round_trip_canonically() {
    check("collector-round-trip", 5_000, |rng, _| {
        let msg = collector_message(rng);
        let bytes = msg.to_payload().map_err(|e| format!("{msg:?}: {e}"))?;
        let back = CollectorMessage::from_payload(&bytes).map_err(|e| format!("{msg:?}: {e}"))?;
        (back == msg)
            .then_some(())
            .ok_or_else(|| format!("{msg:?} came back as {back:?}"))
    });
}

/// ipc.md §2.3: the handshake keeps the frozen UI layouts, so a UI decoder reads the agent's `Hello` and the
/// collector's `HelloAck` and `Error`, byte for byte.
#[test]
fn the_handshake_uses_the_frozen_ui_layouts() {
    let hello = Hello {
        proto_version: PROTO_VERSION,
        build_id: build(),
        client_kind: ClientKind::Agent,
    };
    let agent = AgentMessage::Hello {
        req_id: 7,
        hello: hello.clone(),
    };
    let ui = ClientMessage {
        req_id: 7,
        request: Request::Hello(hello),
    };
    assert_eq!(agent.to_payload().unwrap(), ui.to_payload().unwrap());
    let ack = HelloAck {
        proto_version: PROTO_VERSION,
        build_id: build(),
    };
    assert_eq!(
        CollectorMessage::HelloAck {
            req_id: 7,
            ack: ack.clone()
        }
        .to_payload()
        .unwrap(),
        ServerMessage::Reply {
            req_id: 7,
            reply: Reply::HelloAck(ack)
        }
        .to_payload()
        .unwrap()
    );
    let error = ErrorReply {
        req_id: None,
        code: ErrorCode::QuotaExceeded,
        detail: "too fast".to_owned(),
    };
    assert_eq!(
        CollectorMessage::Error(error.clone()).to_payload().unwrap(),
        ServerMessage::Error(error).to_payload().unwrap()
    );
}

#[test]
fn image_names_are_file_names_only() {
    for bad in ["", &"x".repeat(261)] {
        assert_eq!(
            ImageName::new(bad),
            Err(InvalidText("image names are 1 to 260 bytes")),
            "{bad:?}"
        );
    }
    for bad in [
        r"C:\Windows\explorer.exe",
        "a/b.exe",
        "c:x.exe",
        "file.exe:stream",
        "tab\t.exe",
        // SG3A-F15: bidirectional, format and invisible characters, as in every sanitised text.
        "evil\u{202e}exe.txt",
        "a\u{200b}.exe",
        "a\u{fe0f}.exe",
        "a\u{e0041}.exe",
    ] {
        assert_eq!(
            ImageName::new(bad),
            Err(InvalidText(
                "an image name is a file name: no path separator, colon, control or invisible character"
            )),
            "{bad:?}"
        );
    }
    assert_eq!(ImageName::new("cargo.exe").unwrap().as_str(), "cargo.exe");
    assert!(ImageName::new(&"x".repeat(260)).is_ok());
}

#[test]
fn gpu_instances_are_upper_case_entity_parts() {
    let ok = GpuInstance::new(r"PCI\VEN_1002&DEV_7550\4&1&0&0").unwrap();
    assert_eq!(ok.entity().as_str(), r"gpu/PCI\VEN_1002&DEV_7550\4&1&0&0");
    for (bad, rule) in [
        ("", "GPU instance ids are 1 to 200 bytes"),
        (&"A".repeat(201), "GPU instance ids are 1 to 200 bytes"),
        (r"pci\ven_1002", "GPU instance ids are upper-case ASCII"),
        ("\u{e9}", "GPU instance ids are upper-case ASCII"),
        ("A\u{1}B", "control character in key text"),
        ("...", "key text made of dots only"),
    ] {
        assert_eq!(GpuInstance::new(bad), Err(InvalidText(rule)), "{bad:?}");
    }
}

fn encode_err(msg: &AgentMessage) -> EncodeError {
    msg.to_payload().expect_err("refused")
}

#[test]
fn caps_and_canonical_order_are_enforced_in_both_directions() {
    let gpu = |i: usize, supported: Vec<AgentMetric>| GpuDecl {
        instance: GpuInstance::new(&format!("GPU{i}")).unwrap(),
        supported,
        unsupported: Vec::new(),
    };
    // Unsorted, duplicated and overlapping metric lists.
    for decl in [
        GpuDecl {
            supported: vec![AgentMetric::Clock, AgentMetric::Usage],
            ..gpu(0, Vec::new())
        },
        GpuDecl {
            supported: vec![AgentMetric::Usage, AgentMetric::Usage],
            ..gpu(0, Vec::new())
        },
        GpuDecl {
            supported: vec![AgentMetric::Usage],
            unsupported: vec![Unsupported {
                metric: AgentMetric::Usage,
                reason: ReasonCode::NotSupported,
            }],
            ..gpu(0, Vec::new())
        },
    ] {
        assert!(matches!(
            encode_err(&AgentMessage::Gpus(vec![decl])),
            EncodeError::Invalid(_)
        ));
    }
    // A duplicated GPU; more than 8 GPUs.
    assert!(matches!(
        encode_err(&AgentMessage::Gpus(vec![gpu(0, vec![]), gpu(0, vec![])])),
        EncodeError::Invalid(_)
    ));
    assert!(matches!(
        encode_err(&AgentMessage::Gpus(
            (0..9).map(|i| gpu(i, vec![])).collect()
        )),
        EncodeError::TooLarge { .. }
    ));
    // 8 GPUs with every metric is 88 series: within the 256 cap, and accepted.
    let full = AgentMessage::Gpus((0..8).map(|i| gpu(i, AgentMetric::ALL.to_vec())).collect());
    assert_eq!(
        AgentMessage::from_payload(&full.to_payload().unwrap()).unwrap(),
        full
    );
    // Volumes out of order or with a bad letter.
    let vol = |letter| Volume {
        letter,
        protection: 1,
    };
    assert!(matches!(
        encode_err(&AgentMessage::BitLocker(vec![vol(b'D'), vol(b'C')])),
        EncodeError::Invalid(_)
    ));
    assert!(matches!(
        encode_err(&AgentMessage::BitLocker(vec![vol(b'c')])),
        EncodeError::Invalid(_)
    ));
    // Samples: 256 values at most; non-finite values refused.
    let samples = |n: usize, value: f64| {
        AgentMessage::Samples(Samples {
            qpc: 1,
            values: vec![
                GpuValue {
                    gpu: 0,
                    metric: AgentMetric::Usage,
                    value
                };
                n
            ],
        })
    };
    assert!(samples(256, 0.5).to_payload().is_ok());
    assert!(matches!(
        encode_err(&samples(257, 0.5)),
        EncodeError::TooLarge { .. }
    ));
    assert!(samples(1, f64::NAN).to_payload().is_err());
    // Configure: the interval must be a multiple of 250 in 250-5000.
    for ms in [0, 249, 260, 5250] {
        let c = CollectorMessage::Configure(Configure {
            gpu: true,
            gpu_interval_ms: ms,
        });
        assert_eq!(
            c.to_payload(),
            Err(EncodeError::Invalid(
                "GPU interval not a multiple of 250 ms in 250-5000"
            )),
            "{ms}"
        );
    }
}

/// Item 395 (protocol 5): `GameBar` carries one of three codes; another code, a missing or longer body are refused.
#[test]
fn the_game_bar_message_takes_three_codes_only() {
    for (code, state) in [
        (1, GameBar::Installed),
        (2, GameBar::NotInstalled),
        (3, GameBar::Unknown),
    ] {
        assert_eq!(
            AgentMessage::from_payload(&[0x2D, code]),
            Ok(AgentMessage::GameBar(state))
        );
    }
    let unknown = |tag| DecodeError::UnknownTag {
        what: "game bar",
        tag,
    };
    for (bad, refusal) in [
        (&[0x2D, 0][..], unknown(0)),
        (&[0x2D, 4], unknown(4)),
        (&[0x2D, 0xFF], unknown(255)),
        (&[0x2D], DecodeError::Truncated),
        (&[0x2D, 1, 0], DecodeError::TrailingBytes),
    ] {
        assert_eq!(AgentMessage::from_payload(bad), Err(refusal), "{bad:?}");
    }
    assert_eq!(
        [GameBar::Installed, GameBar::NotInstalled, GameBar::Unknown].map(GameBar::inventory_value),
        ["present", "absent", "unknown"]
    );
}

/// Item 406 (protocol 6): `ForegroundRefresh` is an option marker, then for a rate its IEEE 754 double (little
/// endian). Every finite value travels, the absurd ones too (the collector judges them); NaN and the infinities are
/// refused in both directions, as are another marker, a short or a longer body.
#[test]
fn the_foreground_refresh_carries_a_finite_rate_or_none() {
    let with = |marker: u8, value: f64| {
        let mut bytes = vec![0x2E, marker];
        bytes.extend_from_slice(&value.to_le_bytes());
        bytes
    };
    assert_eq!(
        AgentMessage::from_payload(&[0x2E, 0]),
        Ok(AgentMessage::ForegroundRefresh(None))
    );
    for hz in [
        60_000.0 / 1_001.0,
        144.0,
        0.0,
        -0.0,
        -60.0,
        1e-300,
        f64::MAX,
    ] {
        let message = AgentMessage::ForegroundRefresh(Some(hz));
        assert_eq!(
            message.to_payload().as_deref(),
            Ok(&with(1, hz)[..]),
            "{hz}"
        );
        assert_eq!(
            AgentMessage::from_payload(&with(1, hz)),
            Ok(message),
            "{hz}"
        );
    }
    for hz in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            AgentMessage::ForegroundRefresh(Some(hz)).to_payload(),
            Err(EncodeError::Invalid("non-finite float")),
            "{hz} encoded"
        );
        assert_eq!(
            AgentMessage::from_payload(&with(1, hz)),
            Err(DecodeError::Invalid("non-finite float")),
            "{hz} decoded"
        );
    }
    let mut longer = with(1, 144.0);
    longer.push(0);
    for (bad, refusal) in [
        (
            &with(2, 144.0)[..],
            DecodeError::UnknownTag {
                what: "option marker",
                tag: 2,
            },
        ),
        (&with(1, 144.0)[..9], DecodeError::Truncated),
        (&[0x2E], DecodeError::Truncated),
        (&[0x2E, 0, 0], DecodeError::TrailingBytes),
        (&longer, DecodeError::TrailingBytes),
    ] {
        assert_eq!(AgentMessage::from_payload(bad), Err(refusal), "{bad:?}");
    }
}

/// Item 466 (protocol 7): `ForegroundDisplay` is an option marker, then for an index one byte, at most
/// `MAX_DISPLAY_INDEX` (15: the last of the 16 displays a `Displays` report lists). A higher index is refused in both
/// directions, as are another marker, a short or a longer body, and the next tag (0x30, not in this protocol). The
/// protocol 6 messages keep their layout: a `ForegroundRefresh` decodes as before.
#[test]
fn the_foreground_display_carries_an_index_of_the_display_list_or_none() {
    assert_eq!(MAX_DISPLAY_INDEX, 15);
    assert_eq!(usize::from(MAX_DISPLAY_INDEX) + 1, MAX_DISPLAYS);
    assert_eq!(
        f64::from(MAX_DISPLAY_INDEX),
        perfy_model::metrics::DISPLAY_INDEX_RANGE.max
    );
    assert_eq!(
        AgentMessage::from_payload(&[0x2F, 0]),
        Ok(AgentMessage::ForegroundDisplay(None))
    );
    assert_eq!(
        AgentMessage::ForegroundDisplay(None).to_payload(),
        Ok(vec![0x2F, 0])
    );
    for index in [0, 1, 7, MAX_DISPLAY_INDEX] {
        let message = AgentMessage::ForegroundDisplay(Some(index));
        assert_eq!(message.to_payload(), Ok(vec![0x2F, 1, index]), "{index}");
        assert_eq!(
            AgentMessage::from_payload(&[0x2F, 1, index]),
            Ok(message),
            "{index}"
        );
    }
    for index in [MAX_DISPLAY_INDEX + 1, 0x80, u8::MAX] {
        assert!(matches!(
            AgentMessage::ForegroundDisplay(Some(index)).to_payload(),
            Err(EncodeError::TooLarge { max: 15, .. })
        ));
        assert!(matches!(
            AgentMessage::from_payload(&[0x2F, 1, index]),
            Err(DecodeError::TooLarge { max: 15, .. })
        ));
    }
    for (bad, refusal) in [
        (&[0x2F][..], DecodeError::Truncated),
        (&[0x2F, 1], DecodeError::Truncated),
        (
            &[0x2F, 2, 0],
            DecodeError::UnknownTag {
                what: "option marker",
                tag: 2,
            },
        ),
        (&[0x2F, 0, 0], DecodeError::TrailingBytes),
        (&[0x2F, 1, 0, 0], DecodeError::TrailingBytes),
        (
            &[0x30, 0],
            DecodeError::UnknownTag {
                what: "agent message tag",
                tag: 0x30,
            },
        ),
    ] {
        assert_eq!(AgentMessage::from_payload(bad), Err(refusal), "{bad:?}");
    }
    // A protocol 6 report, byte for byte.
    let mut refresh = vec![0x2E, 1];
    refresh.extend_from_slice(&144.0f64.to_le_bytes());
    assert_eq!(
        AgentMessage::from_payload(&refresh),
        Ok(AgentMessage::ForegroundRefresh(Some(144.0)))
    );
}

/// Item 466: a display's inventory index is its place among the report's displays that are not virtual (the
/// inventory leaves virtual monitors out); a virtual display and a position outside the report have none.
#[test]
fn the_inventory_index_skips_virtual_displays() {
    let display = |connection, primary| ConnectedDisplay {
        monitor: None,
        connection,
        primary,
    };
    let report = [
        display(DisplayConnection::DisplayPort, true),
        display(DisplayConnection::Virtual, false),
        display(DisplayConnection::Hdmi, false),
        display(DisplayConnection::BuiltIn, false),
    ];
    let indices: Vec<Option<u8>> = (0..6).map(|p| inventory_index(&report, p)).collect();
    assert_eq!(indices, [Some(0), None, Some(1), Some(2), None, None]);
    assert_eq!(inventory_index(&[], 0), None);
    // A virtual display first (a streaming tool's monitor made primary): the first real display is still index 0.
    let report = [
        display(DisplayConnection::Virtual, true),
        display(DisplayConnection::Hdmi, false),
    ];
    assert_eq!(inventory_index(&report, 1), Some(0));
    // The last of the 16 displays a report lists is index 15.
    let full = vec![display(DisplayConnection::DisplayPort, false); MAX_DISPLAYS];
    assert_eq!(
        inventory_index(&full, MAX_DISPLAYS - 1),
        Some(MAX_DISPLAY_INDEX)
    );
}

#[test]
fn decoders_refuse_what_encoders_refuse() {
    // Hand-built payloads: tag, then the body.
    let refused = |bytes: &[u8]| AgentMessage::from_payload(bytes).is_err();
    // Volumes D then C.
    assert!(refused(&[0x26, 2, b'D', 1, b'C', 1]));
    // Lower-case drive letter.
    assert!(refused(&[0x26, 1, b'c', 1]));
    // Game mode 3; unknown tag; trailing byte after a heartbeat.
    assert!(refused(&[0x25, 3]));
    assert!(refused(&[0x28]));
    assert!(refused(&[0x20, 0]));
    // A collector tag in the agent direction and the reverse.
    assert!(refused(&[0xA1, 1]));
    assert!(CollectorMessage::from_payload(&[0x20]).is_err());
    // Configure with 260 ms (varint 260 = 0x84 0x02).
    assert!(CollectorMessage::from_payload(&[0xA0, 1, 0x84, 0x02]).is_err());
    assert_eq!(
        CollectorMessage::from_payload(&[0xA0, 1, 0xFA, 0x01]),
        Ok(CollectorMessage::Configure(Configure {
            gpu: true,
            gpu_interval_ms: 250
        }))
    );
    // Image name with a backslash.
    assert!(refused(&[0x23, 1, 3, b'a', b'\\', b'b']));
    // Payload caps.
    assert!(matches!(
        AgentMessage::from_payload(&vec![0x20; MAX_AGENT_PAYLOAD + 1]),
        Err(DecodeError::TooLarge { .. })
    ));
    assert!(matches!(
        CollectorMessage::from_payload(&vec![0xA1; MAX_COLLECTOR_PAYLOAD + 1]),
        Err(DecodeError::TooLarge { .. })
    ));
}

// --- Golden frames ---------------------------------------------------------------------------------------

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/agent-{name}.hex"))
}

fn agent_examples() -> Vec<(&'static str, AgentMessage)> {
    let gpu = GpuInstance::new(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1&0&0").unwrap();
    vec![
        (
            "hello",
            AgentMessage::Hello {
                req_id: 1,
                hello: Hello {
                    proto_version: PROTO_VERSION,
                    build_id: build(),
                    client_kind: ClientKind::Agent,
                },
            },
        ),
        ("heartbeat", AgentMessage::Heartbeat),
        (
            "gpus",
            AgentMessage::Gpus(vec![GpuDecl {
                instance: gpu,
                supported: vec![
                    AgentMetric::Usage,
                    AgentMetric::Temperature,
                    AgentMetric::VramUsed,
                ],
                unsupported: vec![Unsupported {
                    metric: AgentMetric::MemoryTemperature,
                    reason: ReasonCode::NotSupported,
                }],
            }]),
        ),
        (
            "samples",
            AgentMessage::Samples(Samples {
                qpc: 123_456_789,
                values: vec![
                    GpuValue {
                        gpu: 0,
                        metric: AgentMetric::Usage,
                        value: 0.25,
                    },
                    GpuValue {
                        gpu: 0,
                        metric: AgentMetric::Temperature,
                        value: 34.0,
                    },
                ],
            }),
        ),
        (
            "foreground",
            AgentMessage::Foreground(Some(ForegroundProcess {
                pid: 4242,
                create_time: 134_356_982_547_289_068,
                image: ImageName::new("cargo.exe").unwrap(),
            })),
        ),
        ("foreground-none", AgentMessage::Foreground(None)),
        ("input-idle", AgentMessage::InputIdle { idle_ms: 1500 }),
        ("game-mode", AgentMessage::GameMode(GameMode::On)),
        (
            "game-listed",
            AgentMessage::GameListed(GameListed {
                pid: 4242,
                create_time: 134_356_982_547_289_068,
                listed: GameListing::No,
            }),
        ),
        (
            "bitlocker",
            AgentMessage::BitLocker(vec![
                Volume {
                    letter: b'C',
                    protection: 1,
                },
                Volume {
                    letter: b'D',
                    protection: 2,
                },
            ]),
        ),
        (
            "wsl-config-absent",
            AgentMessage::WslConfig(WslConfig::Absent),
        ),
        (
            "wsl-config-present",
            AgentMessage::WslConfig(WslConfig::Present([0xA5; 32])),
        ),
        (
            "displays",
            AgentMessage::Displays(vec![
                ConnectedDisplay {
                    monitor: Some(
                        MonitorId::new("DISPLAY\\LEN40A0\\4&1A2B3C4D&0&UID8388688").unwrap(),
                    ),
                    connection: DisplayConnection::BuiltIn,
                    primary: true,
                },
                ConnectedDisplay {
                    monitor: None,
                    connection: DisplayConnection::Hdmi,
                    primary: false,
                },
            ]),
        ),
        ("game-bar", AgentMessage::GameBar(GameBar::NotInstalled)),
        (
            "foreground-refresh",
            AgentMessage::ForegroundRefresh(Some(60_000.0 / 1_001.0)),
        ),
        (
            "foreground-refresh-none",
            AgentMessage::ForegroundRefresh(None),
        ),
        (
            "foreground-display",
            AgentMessage::ForegroundDisplay(Some(1)),
        ),
        (
            "foreground-display-none",
            AgentMessage::ForegroundDisplay(None),
        ),
        (
            "gpu-status",
            AgentMessage::GpuStatus(SourceStatus::Unavailable {
                reason: ReasonCode::HashNotAllowListed,
                detail: "amdadlx64.dll".to_owned(),
            }),
        ),
        (
            "cooler",
            AgentMessage::Cooler(CoolerSample {
                qpc: 987_654_321,
                values: vec![
                    CoolerValue {
                        metric: CoolerMetric::CoolantTemperature,
                        value: 38.6,
                    },
                    CoolerValue {
                        metric: CoolerMetric::PumpSpeed,
                        value: 1560.0,
                    },
                    CoolerValue {
                        metric: CoolerMetric::FanDuty,
                        value: 0.35,
                    },
                ],
            }),
        ),
        (
            "cooler-status",
            AgentMessage::CoolerStatus(SourceStatus::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "no NZXT Kraken 2024 Elite RGB".to_owned(),
            }),
        ),
    ]
}

/// M9.9: a cooler message names each metric at most once, in both directions, and holds at most five values.
#[test]
fn cooler_messages_name_each_metric_once() {
    let twice = AgentMessage::Cooler(CoolerSample {
        qpc: 1,
        values: vec![
            CoolerValue {
                metric: CoolerMetric::PumpSpeed,
                value: 1.0,
            },
            CoolerValue {
                metric: CoolerMetric::PumpSpeed,
                value: 2.0,
            },
        ],
    });
    assert!(twice.to_payload().is_err());
    // Two distinct metrics, then the second metric's code patched to the first's: tag, qpc (1 byte), count, then
    // per value the metric code (1 byte) and the f64 (8 bytes).
    let two = AgentMessage::Cooler(CoolerSample {
        qpc: 1,
        values: vec![
            CoolerValue {
                metric: CoolerMetric::PumpSpeed,
                value: 1.0,
            },
            CoolerValue {
                metric: CoolerMetric::FanSpeed,
                value: 2.0,
            },
        ],
    });
    let mut bytes = two.to_payload().unwrap();
    assert_eq!(bytes.len(), 3 + 2 * 9, "{bytes:02x?}");
    bytes[12] = bytes[3];
    assert_eq!(
        AgentMessage::from_payload(&bytes),
        Err(DecodeError::Invalid("a cooler metric twice")),
        "{bytes:02x?}"
    );
    for m in CoolerMetric::ALL {
        assert!(m.metric().starts_with("cooler."));
        assert!(m.in_range(m.range().1) && !m.in_range(f64::NAN));
    }
}

fn collector_examples() -> Vec<(&'static str, CollectorMessage)> {
    vec![
        (
            "hello-ack",
            CollectorMessage::HelloAck {
                req_id: 1,
                ack: HelloAck {
                    proto_version: PROTO_VERSION,
                    build_id: build(),
                },
            },
        ),
        (
            "error",
            CollectorMessage::Error(ErrorReply {
                req_id: None,
                code: ErrorCode::QuotaExceeded,
                detail: "more than 64 KiB/s".to_owned(),
            }),
        ),
        (
            "configure",
            CollectorMessage::Configure(Configure {
                gpu: true,
                gpu_interval_ms: 1000,
            }),
        ),
        ("shutdown", CollectorMessage::Shutdown(ShutdownReason::Stop)),
        (
            "shutdown-recording-stopped",
            CollectorMessage::Shutdown(ShutdownReason::RecordingStopped),
        ),
    ]
}

#[test]
fn agent_messages_match_their_golden_frames() {
    let mut tags = Vec::new();
    for (name, msg) in agent_examples() {
        let frame = msg.to_frame().expect("encodes");
        golden::assert_bytes(&golden_path(name), &frame);
        assert_eq!(
            AgentMessage::from_frame(&frame).as_ref(),
            Ok(&msg),
            "{name}"
        );
        tags.push(frame[4]);
    }
    for tag in AGENT_TAGS {
        assert!(tags.contains(&tag), "agent tag {tag:#x} has no golden");
    }
}

#[test]
fn collector_messages_match_their_golden_frames() {
    let mut tags = Vec::new();
    for (name, msg) in collector_examples() {
        let frame = msg.to_frame().expect("encodes");
        golden::assert_bytes(&golden_path(name), &frame);
        assert_eq!(
            CollectorMessage::from_frame(&frame).as_ref(),
            Ok(&msg),
            "{name}"
        );
        tags.push(frame[4]);
    }
    for tag in COLLECTOR_TAGS {
        assert!(tags.contains(&tag), "collector tag {tag:#x} has no golden");
    }
}

// --- Campaigns -------------------------------------------------------------------------------------------

fn random_input(rng: &mut Rng, tags: &[u8]) -> Vec<u8> {
    let len = if rng.chance(0.9) {
        rng.below(48) as usize
    } else {
        rng.below(1024) as usize
    };
    let mut bytes = rng.bytes(len);
    if rng.chance(0.5)
        && let Some(first) = bytes.first_mut()
    {
        *first = pick(rng, tags);
    }
    for b in bytes.iter_mut().skip(1) {
        if rng.chance(0.5) {
            *b &= 0x03;
        }
    }
    bytes
}

fn mutate(rng: &mut Rng, mut bytes: Vec<u8>) -> Vec<u8> {
    for _ in 0..1 + rng.below(4) {
        let len = bytes.len() as u64;
        match rng.below(6) {
            0 if len > 0 => {
                let i = rng.below(len) as usize;
                bytes[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len) as usize;
                bytes[i] = pick(rng, &[0x00, 0x01, 0x02, 0x41, 0x7f, 0x80, 0xff]);
            }
            2 => {
                let i = rng.below(len + 1) as usize;
                bytes.insert(i, rng.next_u64() as u8);
            }
            3 if len > 0 => {
                bytes.remove(rng.below(len) as usize);
            }
            4 => bytes.truncate(rng.below(len + 1) as usize),
            _ => bytes.push(rng.next_u64() as u8),
        }
    }
    bytes
}

fn agent_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = if rng.chance(0.5) {
        random_input(rng, &AGENT_TAGS)
    } else {
        {
            let valid = agent_message(rng).to_payload().expect("encodes");
            mutate(rng, valid)
        }
    };
    let decoded = catch_unwind(AssertUnwindSafe(|| AgentMessage::from_payload(&bytes)))
        .map_err(|_| format!("decoder panicked on {bytes:02x?}"))?;
    if let Ok(msg) = decoded {
        let again = msg
            .to_payload()
            .map_err(|e| format!("accepted {bytes:02x?} but cannot re-encode it: {e}"))?;
        if again != bytes {
            return Err(format!("accepted a non-canonical input {bytes:02x?}"));
        }
    }
    Ok(())
}

fn collector_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = if rng.chance(0.5) {
        random_input(rng, &COLLECTOR_TAGS)
    } else {
        {
            let valid = collector_message(rng).to_payload().expect("encodes");
            mutate(rng, valid)
        }
    };
    let decoded = catch_unwind(AssertUnwindSafe(|| CollectorMessage::from_payload(&bytes)))
        .map_err(|_| format!("decoder panicked on {bytes:02x?}"))?;
    if let Ok(msg) = decoded {
        let again = msg
            .to_payload()
            .map_err(|e| format!("accepted {bytes:02x?} but cannot re-encode it: {e}"))?;
        if again != bytes {
            return Err(format!("accepted a non-canonical input {bytes:02x?}"));
        }
    }
    Ok(())
}

#[test]
fn agent_decoder_survives_arbitrary_bytes() {
    check("agent-campaign", 100_000, |rng, _| agent_property(rng));
}

#[test]
fn collector_decoder_survives_arbitrary_bytes() {
    check("collector-campaign", 100_000, |rng, _| {
        collector_property(rng)
    });
}

#[test]
fn slow_agent_decoder_survives_a_million_arbitrary_inputs() {
    check("agent-campaign-slow", 1_000_000, |rng, _| {
        agent_property(rng)
    });
}

#[test]
fn slow_collector_decoder_survives_a_million_arbitrary_inputs() {
    check("collector-campaign-slow", 1_000_000, |rng, _| {
        collector_property(rng)
    });
}

#[test]
fn campaigns_produce_accepted_inputs() {
    let mut rng = Rng::new(11);
    let (mut agent, mut collector) = (0u32, 0u32);
    for _ in 0..20_000 {
        let a = if rng.chance(0.5) {
            random_input(&mut rng, &AGENT_TAGS)
        } else {
            {
                let valid = agent_message(&mut rng).to_payload().unwrap();
                mutate(&mut rng, valid)
            }
        };
        agent += u32::from(AgentMessage::from_payload(&a).is_ok());
        let c = if rng.chance(0.5) {
            random_input(&mut rng, &COLLECTOR_TAGS)
        } else {
            {
                let valid = collector_message(&mut rng).to_payload().unwrap();
                mutate(&mut rng, valid)
            }
        };
        collector += u32::from(CollectorMessage::from_payload(&c).is_ok());
    }
    assert!(
        agent > 500 && collector > 500,
        "{agent} / {collector} accepted"
    );
}
