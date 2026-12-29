//! Protocol 7 of the UI pipe (#87, #88): the settings requests and reply, their caps and rules in both directions,
//! the new values of existing enums, and the version constants.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_model::retention::Choice;
use perfy_model::time::Timestamp;
use perfy_testkit::check;
use perfy_wire::advice::EventKind;
use perfy_wire::agent::{self, CollectorMessage, ShutdownReason};
use perfy_wire::codec::{DecodeError, EncodeError, Wire, Writer, to_bytes};
use perfy_wire::frame::{MAX_REQUEST_PAYLOAD, MAX_RESPONSE_PAYLOAD};
use perfy_wire::settings::*;
use perfy_wire::ui::*;

fn t(us: i64) -> Timestamp {
    Timestamp::from_micros(us)
}

fn reply_msg(reply: SettingsReply) -> ServerMessage {
    ServerMessage::Reply {
        req_id: 1,
        reply: Reply::Settings(Box::new(reply)),
    }
}

/// A valid reply: 1 year kept after Keep summaries (a pending change), stopped, with a full profile.
fn valid_reply() -> SettingsReply {
    SettingsReply {
        choice: Choice::OneYear,
        pending: Some(PendingChange {
            kept: Choice::KeepSummaries,
            not_before: t(100),
            at: t(200),
            raw_before: None,
            minute_before: Some(t(50)),
            history_before: Some(t(200)),
        }),
        recording: Recording::Stopped { since: t(10) },
        error: Some("bad".to_owned()),
        profile: MeasuredProfile {
            raw_bytes_per_day: Some(1),
            minute_bytes_per_day: Some(2),
            hour_bytes_per_day: None,
            rest_bytes_per_day: Some(3),
            overhead_permille: Some(1130),
            recording_permille: Some(PERMILLE_ONE),
            observed_days: 4,
        },
    }
}

/// A `Settings` reply's payload written field by field with raw codes: the decoder's rules are tested on bytes that
/// no encoder of this crate would write.
struct RawReply {
    choice: u8,
    /// kept, not_before, at, raw, minute, history.
    pending: Option<(u8, i64, i64, [Option<i64>; 3])>,
    /// tag, since.
    recording: (u8, Option<i64>),
    error: Option<Vec<u8>>,
    share: Option<u32>,
}

impl RawReply {
    fn valid() -> RawReply {
        RawReply {
            choice: 4,
            pending: Some((6, 100, 200, [None, Some(50), Some(200)])),
            recording: (2, Some(10)),
            error: Some(b"bad".to_vec()),
            share: Some(1000),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u8(0x93);
        w.varint(1);
        w.u8(self.choice);
        match self.pending {
            None => w.u8(0),
            Some((kept, not_before, at, before)) => {
                w.u8(1);
                w.u8(kept);
                t(not_before).encode(&mut w).unwrap();
                t(at).encode(&mut w).unwrap();
                for b in before {
                    b.map(t).encode(&mut w).unwrap();
                }
            }
        }
        w.u8(self.recording.0);
        if let Some(since) = self.recording.1 {
            t(since).encode(&mut w).unwrap();
        }
        match &self.error {
            None => w.u8(0),
            Some(text) => {
                w.u8(1);
                w.varint(text.len() as u64);
                w.bytes(text);
            }
        }
        for v in [Some(1u64), Some(2), None, Some(3)] {
            v.encode(&mut w).unwrap();
        }
        Some(1130u32).encode(&mut w).unwrap();
        self.share.encode(&mut w).unwrap();
        w.varint(4);
        w.into_vec()
    }
}

#[test]
fn the_raw_reply_helper_writes_the_encoders_bytes() {
    assert_eq!(
        RawReply::valid().bytes(),
        reply_msg(valid_reply()).to_payload().expect("encodes")
    );
}

#[test]
fn the_settings_reply_filled_to_every_cap_fits_in_a_response_frame() {
    let full = SettingsReply {
        choice: Choice::OneDay,
        pending: Some(PendingChange {
            kept: Choice::KeepSummaries,
            not_before: t(i64::MIN),
            at: t(i64::MAX),
            raw_before: Some(t(i64::MIN)),
            minute_before: Some(t(i64::MIN)),
            history_before: Some(t(i64::MIN)),
        }),
        recording: Recording::Stopped { since: t(i64::MIN) },
        error: Some("\u{1D11E}".repeat(MAX_SETTINGS_ERROR / 4)),
        profile: MeasuredProfile {
            raw_bytes_per_day: Some(u64::MAX),
            minute_bytes_per_day: Some(u64::MAX),
            hour_bytes_per_day: Some(u64::MAX),
            rest_bytes_per_day: Some(u64::MAX),
            overhead_permille: Some(u32::MAX),
            recording_permille: Some(PERMILLE_ONE),
            observed_days: u32::MAX,
        },
    };
    let msg = ServerMessage::Reply {
        req_id: u64::MAX,
        reply: Reply::Settings(Box::new(full)),
    };
    let frame = msg.to_frame().expect("a cap-valid reply encodes");
    // Far below the 16 MiB frame and even below a request frame: the reply is a fixed set of bounded fields.
    assert_eq!(frame.len(), 4 + 395, "the payload size ipc.md §6.4 states");
    assert!(frame.len() <= MAX_RESPONSE_PAYLOAD + 4);
    assert_eq!(ServerMessage::from_frame(&frame), Ok(msg));
}

#[test]
fn the_settings_requests_filled_to_every_cap_fit_in_a_request_frame() {
    for request in [
        Request::Settings,
        Request::SetRetention {
            choice: Choice::KeepSummaries,
        },
        Request::SetRecording { on: true },
    ] {
        let msg = ClientMessage {
            req_id: u64::MAX,
            request,
        };
        let frame = msg.to_frame().expect("fits");
        assert!(frame.len() <= 4 + 12, "{} bytes", frame.len());
        assert!(frame.len() <= MAX_REQUEST_PAYLOAD + 4);
        assert_eq!(ClientMessage::from_frame(&frame), Ok(msg));
    }
}

/// Property: the settings messages round-trip canonically (value and bytes).
#[test]
fn the_settings_messages_round_trip_canonically() {
    check("wire-v7-round-trip", 5_000, |rng, _| {
        let reply = reply_msg(fixtures::settings_reply(rng));
        let bytes = reply.to_payload().map_err(|e| format!("{reply:?}: {e}"))?;
        let back = ServerMessage::from_payload(&bytes).map_err(|e| format!("{reply:?}: {e}"))?;
        if back != reply || back.to_payload().ok().as_deref() != Some(bytes.as_slice()) {
            return Err(format!("{reply:?} does not round-trip"));
        }
        for request in [
            Request::Settings,
            Request::SetRetention {
                choice: fixtures::choice(rng),
            },
            Request::SetRecording {
                on: rng.chance(0.5),
            },
        ] {
            let msg = ClientMessage {
                req_id: fixtures::u64v(rng),
                request,
            };
            let bytes = msg.to_payload().map_err(|e| e.to_string())?;
            if ClientMessage::from_payload(&bytes).as_ref() != Ok(&msg) {
                return Err(format!("{msg:?} does not round-trip"));
            }
        }
        Ok(())
    });
}

#[test]
fn the_settings_messages_have_the_next_tags() {
    let tag = |request| {
        ClientMessage { req_id: 0, request }
            .to_payload()
            .expect("encodes")[0]
    };
    assert_eq!(tag(Request::Settings), 0x16);
    assert_eq!(
        tag(Request::SetRetention {
            choice: Choice::KeepSummaries
        }),
        0x17
    );
    assert_eq!(tag(Request::SetRecording { on: false }), 0x18);
    assert_eq!(
        reply_msg(valid_reply()).to_payload().expect("encodes")[0],
        0x93
    );
}

#[test]
fn set_retention_takes_the_seven_choice_codes_only() {
    for code in 0..=u8::MAX {
        let decoded = ClientMessage::from_payload(&[0x17, 0, code]);
        match Choice::from_code(code) {
            Some(choice) => assert_eq!(
                decoded.map(|m| m.request),
                Ok(Request::SetRetention { choice }),
                "{code}"
            ),
            None => assert_eq!(
                decoded,
                Err(DecodeError::UnknownTag {
                    what: "retention choice",
                    tag: u64::from(code),
                }),
                "{code}"
            ),
        }
    }
    assert_eq!(
        (1..=u8::MAX).filter_map(Choice::from_code).count(),
        7,
        "codes 1 to 7"
    );
}

/// Keep everything (DEC-193) travels as code 7 in a request, as a reply's choice and as a pending change's kept
/// choice (a shortening from it), and decodes back unchanged.
#[test]
fn keep_everything_is_code_7_both_ways() {
    let request = ClientMessage {
        req_id: 3,
        request: Request::SetRetention {
            choice: Choice::KeepEverything,
        },
    };
    let bytes = request.to_payload().expect("encodes");
    assert_eq!(bytes.last(), Some(&7));
    assert_eq!(ClientMessage::from_payload(&bytes), Ok(request));
    for reply in [
        SettingsReply {
            choice: Choice::KeepEverything,
            pending: None,
            ..valid_reply()
        },
        SettingsReply {
            choice: Choice::KeepSummaries,
            pending: Some(PendingChange {
                kept: Choice::KeepEverything,
                ..valid_reply().pending.expect("pending")
            }),
            ..valid_reply()
        },
    ] {
        let msg = reply_msg(reply);
        let bytes = msg.to_payload().expect("encodes");
        assert_eq!(ServerMessage::from_payload(&bytes), Ok(msg));
    }
}

#[test]
fn set_recording_takes_a_boolean_only() {
    assert_eq!(
        ClientMessage::from_payload(&[0x18, 0, 1]).map(|m| m.request),
        Ok(Request::SetRecording { on: true })
    );
    for b in [2, 0x80, 0xFF] {
        assert_eq!(
            ClientMessage::from_payload(&[0x18, 0, b]),
            Err(DecodeError::UnknownTag {
                what: "boolean",
                tag: u64::from(b),
            })
        );
    }
}

#[test]
fn the_settings_request_has_no_body() {
    assert_eq!(
        ClientMessage::from_payload(&[0x16, 0]).map(|m| m.request),
        Ok(Request::Settings)
    );
    assert_eq!(
        ClientMessage::from_payload(&[0x16, 0, 0]),
        Err(DecodeError::TrailingBytes)
    );
}

#[test]
fn every_strict_prefix_of_a_settings_message_is_refused() {
    let client: Vec<Vec<u8>> = [
        Request::Settings,
        Request::SetRetention {
            choice: Choice::OneWeek,
        },
        Request::SetRecording { on: true },
    ]
    .into_iter()
    .map(|request| {
        ClientMessage {
            req_id: 300,
            request,
        }
        .to_payload()
        .expect("encodes")
    })
    .collect();
    for bytes in &client {
        for cut in 0..bytes.len() {
            assert!(
                ClientMessage::from_payload(&bytes[..cut]).is_err(),
                "prefix {cut} of {bytes:02x?}"
            );
        }
    }
    let default = SettingsReply {
        choice: Choice::KeepSummaries,
        pending: None,
        recording: Recording::On,
        error: None,
        profile: MeasuredProfile::default(),
    };
    for reply in [valid_reply(), default] {
        let bytes = reply_msg(reply).to_payload().expect("encodes");
        for cut in 0..bytes.len() {
            assert_eq!(
                ServerMessage::from_payload(&bytes[..cut]),
                Err(DecodeError::Truncated),
                "prefix {cut} of {bytes:02x?}"
            );
        }
    }
}

#[test]
fn the_reply_refuses_an_unknown_choice_code() {
    for code in [0, 8, 0xFF] {
        let raw = RawReply {
            choice: code,
            pending: None,
            ..RawReply::valid()
        };
        assert_eq!(
            ServerMessage::from_payload(&raw.bytes()),
            Err(DecodeError::UnknownTag {
                what: "retention choice",
                tag: u64::from(code),
            })
        );
    }
    let kept = RawReply {
        pending: Some((8, 100, 200, [None; 3])),
        ..RawReply::valid()
    };
    assert_eq!(
        ServerMessage::from_payload(&kept.bytes()),
        Err(DecodeError::UnknownTag {
            what: "retention choice",
            tag: 8,
        })
    );
}

#[test]
fn the_recording_state_is_one_tagged_value() {
    let on = RawReply {
        recording: (1, None),
        ..RawReply::valid()
    };
    assert!(ServerMessage::from_payload(&on.bytes()).is_ok());
    for tag in [0, 3] {
        let raw = RawReply {
            recording: (tag, None),
            ..RawReply::valid()
        };
        assert_eq!(
            ServerMessage::from_payload(&raw.bytes()),
            Err(DecodeError::UnknownTag {
                what: "recording state",
                tag: u64::from(tag),
            })
        );
    }
    // A stop without its time: the error marker is read as the time, and the reply ends early.
    let stopped = RawReply {
        recording: (2, None),
        ..RawReply::valid()
    };
    assert!(ServerMessage::from_payload(&stopped.bytes()).is_err());
}

/// A pending change keeps more than the reply's choice, and runs after its grace with every boundary at or before
/// the run: refused by both sides.
#[test]
fn a_pending_change_shortens_and_deletes_before_its_run() {
    let refused = |raw: RawReply, why: &'static str| {
        assert_eq!(
            ServerMessage::from_payload(&raw.bytes()),
            Err(DecodeError::Invalid(why))
        );
    };
    for kept in [1, 4] {
        refused(
            RawReply {
                pending: Some((kept, 100, 200, [None; 3])),
                ..RawReply::valid()
            },
            "a pending change that does not shorten",
        );
    }
    refused(
        RawReply {
            pending: Some((6, 201, 200, [None; 3])),
            ..RawReply::valid()
        },
        "a pending change runs before its grace ends",
    );
    for i in 0..3 {
        let mut before = [None; 3];
        before[i] = Some(201);
        refused(
            RawReply {
                pending: Some((6, 100, 200, before)),
                ..RawReply::valid()
            },
            "a deletion boundary lies after its run",
        );
    }
    let mut same = valid_reply();
    same.pending.as_mut().unwrap().kept = Choice::OneYear;
    assert_eq!(
        to_bytes(&same),
        Err(EncodeError::Invalid(
            "a pending change that does not shorten"
        ))
    );
    let mut early = valid_reply();
    early.pending.as_mut().unwrap().not_before = t(201);
    assert_eq!(
        to_bytes(&early),
        Err(EncodeError::Invalid(
            "a pending change runs before its grace ends"
        ))
    );
    let mut late = valid_reply();
    late.pending.as_mut().unwrap().raw_before = Some(t(201));
    assert_eq!(
        to_bytes(&late),
        Err(EncodeError::Invalid(
            "a deletion boundary lies after its run"
        ))
    );
}

#[test]
fn the_settings_error_is_1_to_256_bytes() {
    for (len, ok) in [(1, true), (MAX_SETTINGS_ERROR, true)] {
        let raw = RawReply {
            error: Some(vec![b'x'; len]),
            ..RawReply::valid()
        };
        assert_eq!(
            ServerMessage::from_payload(&raw.bytes()).is_ok(),
            ok,
            "{len}"
        );
    }
    let long = RawReply {
        error: Some(vec![b'x'; MAX_SETTINGS_ERROR + 1]),
        ..RawReply::valid()
    };
    assert_eq!(
        ServerMessage::from_payload(&long.bytes()),
        Err(DecodeError::TooLarge {
            what: "settings error",
            max: MAX_SETTINGS_ERROR as u64,
        })
    );
    let empty = RawReply {
        error: Some(Vec::new()),
        ..RawReply::valid()
    };
    assert_eq!(
        ServerMessage::from_payload(&empty.bytes()),
        Err(DecodeError::Invalid("an empty settings error"))
    );
    let not_utf8 = RawReply {
        error: Some(vec![0xC3]),
        ..RawReply::valid()
    };
    assert_eq!(
        ServerMessage::from_payload(&not_utf8.bytes()),
        Err(DecodeError::Invalid("text is not UTF-8"))
    );
    let mut encoder = valid_reply();
    encoder.error = Some("x".repeat(MAX_SETTINGS_ERROR + 1));
    assert!(matches!(
        to_bytes(&encoder),
        Err(EncodeError::TooLarge { .. })
    ));
    encoder.error = Some(String::new());
    assert_eq!(
        to_bytes(&encoder),
        Err(EncodeError::Invalid("an empty settings error"))
    );
    // Free text other than empty travels as is: clients sanitize it before display.
    encoder.error = Some("\u{202E}\u{0}\r\n".to_owned());
    let back = ServerMessage::from_payload(&reply_msg(encoder.clone()).to_payload().unwrap());
    assert_eq!(back, Ok(reply_msg(encoder)));
}

#[test]
fn the_recording_share_is_at_most_1000_permille() {
    let over = RawReply {
        share: Some(PERMILLE_ONE + 1),
        ..RawReply::valid()
    };
    assert_eq!(
        ServerMessage::from_payload(&over.bytes()),
        Err(DecodeError::Invalid(
            "a recording share above 1000 permille"
        ))
    );
    let unknown = RawReply {
        share: None,
        ..RawReply::valid()
    };
    assert!(ServerMessage::from_payload(&unknown.bytes()).is_ok());
    let mut encoder = valid_reply();
    encoder.profile.recording_permille = Some(PERMILLE_ONE + 1);
    assert_eq!(
        to_bytes(&encoder),
        Err(EncodeError::Invalid(
            "a recording share above 1000 permille"
        ))
    );
}

/// The collector's conversions of the store's `HistoryProfile`: unknown, negative and non-finite values are
/// unknown, sizes round to whole bytes and saturate, ratios to permille and a share at 1000.
#[test]
fn measured_values_convert_to_whole_bytes_and_permille() {
    for bad in [None, Some(f64::NAN), Some(-1.0), Some(f64::INFINITY)] {
        assert_eq!(bytes_per_day(bad), None, "{bad:?}");
        assert_eq!(ratio_permille(bad), None, "{bad:?}");
        assert_eq!(share_permille(bad), None, "{bad:?}");
    }
    assert_eq!(bytes_per_day(Some(27_050_000.4)), Some(27_050_000));
    assert_eq!(bytes_per_day(Some(2.5)), Some(3));
    assert_eq!(bytes_per_day(Some(1e30)), Some(u64::MAX));
    assert_eq!(ratio_permille(Some(1.13)), Some(1130));
    assert_eq!(ratio_permille(Some(1e12)), Some(u32::MAX));
    assert_eq!(share_permille(Some(0.4123)), Some(412));
    assert_eq!(share_permille(Some(1.2)), Some(PERMILLE_ONE));
    assert_eq!(share_permille(Some(0.0)), Some(0));
}

/// The new values of existing enums take the next free codes; the code after each is still refused.
#[test]
fn new_enum_values_take_the_next_codes() {
    assert_eq!(GapReason::RecordingStopped.code(), 7);
    assert_eq!(GapReason::from_code(8), None);
    assert_eq!(ErrorCode::NotAllowed.code(), 13);
    assert_eq!(ErrorCode::from_code(14), None);
    assert_eq!(EventKind::RecordingChange.code(), 10);
    assert_eq!(EventKind::RetentionChange.code(), 11);
    assert_eq!(EventKind::from_code(12), None);
    assert_eq!(ShutdownReason::RecordingStopped.code(), 4);
    assert_eq!(ShutdownReason::from_code(5), None);
    assert_eq!(
        CollectorMessage::from_payload(&[0xA1, 4]),
        Ok(CollectorMessage::Shutdown(ShutdownReason::RecordingStopped))
    );
    assert_eq!(
        CollectorMessage::from_payload(&[0xA1, 5]),
        Err(DecodeError::UnknownTag {
            what: "shutdown reason",
            tag: 5,
        })
    );
}

/// A new shutdown reason is a new value, not a new agent protocol (ipc.md §2.3, §7.2); items 222 and 223's
/// `WslConfig` and `Displays` messages are new tags, protocol 4 (no release used protocol 4 before both); item 395's
/// `GameBar` is a new tag after releases of protocol 4, protocol 5; item 406's `ForegroundRefresh` is a new tag,
/// protocol 6 (every wire change bumps the version, ipc.md §2.3, so that an agent and a collector built on either side
/// of it refuse each other at the `Hello` with a reply naming both versions); item 466's `ForegroundDisplay` is a new
/// tag after releases of protocol 6, protocol 7.
#[test]
fn the_agent_protocol_is_7() {
    assert_eq!(agent::PROTO_VERSION, 7);
}

/// Protocol 11 (previous 10, oldest 2). The service accepts its own version only: a window of protocol 10 is refused
/// by a service of protocol 11, and the reverse, with `ProtocolMismatch`; only a window of this build falls back to
/// an older protocol stated with the same build id (ipc.md §2.3).
#[test]
fn protocol_11_refuses_10_and_10_refuses_11() {
    // Item 585: protocol 11 adds QuerySeriesNotRead and QuerySeriesCoverageNotRead; a v11 client falls back to 10.
    assert_eq!(PROTO_VERSION, 11);
    assert_eq!(PREVIOUS_PROTO_VERSION, 10);
    assert_eq!(OLDEST_PROTO_VERSION, 2);
    let build = fixtures::examples::build();
    let hello = |proto_version| Hello {
        proto_version,
        build_id: build.clone(),
        client_kind: ClientKind::Ui,
    };
    let ui = [ClientKind::Ui, ClientKind::Cli];
    assert_eq!(hello(11).check(11, &build, &ui), Ok(()));
    assert_eq!(
        hello(10).check(11, &build, &ui),
        Err(ErrorCode::ProtocolMismatch)
    );
    assert_eq!(
        hello(11).check(10, &build, &ui),
        Err(ErrorCode::ProtocolMismatch)
    );
}
