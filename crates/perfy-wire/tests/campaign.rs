//! Arbitrary-bytes campaigns for the client and server decoders (docs/design/ipc.md §2.2).
//!
//! Inputs are random bytes (half of them starting with a valid tag) and mutations of valid messages
//! (bit flips, byte changes, insertions, deletions, truncations, duplicated spans). Properties: the
//! decoder never panics, and every accepted input re-encodes to exactly the same bytes. The default
//! tier runs 100 000 cases per decoder; the `slow_` campaigns run 1 000 000 cases per decoder, multiplied
//! by `PERFY_TEST_CASES_SCALE`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_testkit::check;
use perfy_testkit::rng::Rng;
use perfy_wire::ui::{ClientMessage, ServerMessage};
use std::panic::{AssertUnwindSafe, catch_unwind};

const CLIENT_TAGS: [u8; 29] = [
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10,
    0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D,
];
const SERVER_TAGS: [u8; 27] = [
    0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x8D, 0x8E, 0x8F, 0x90,
    0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0xC0, 0xC1, 0xFF,
];
/// The protocol 7 to 11 messages (#87, #88, items 219, 479, 531 and 585): Settings, SetRetention, SetRecording,
/// HistorySpan, QueryRecords, TimelineNotRead, QuerySeriesNotRead and QuerySeriesCoverageNotRead requests; the
/// Settings, HistorySpan, Records, TimelineNotRead, SeriesDataNotRead and SeriesCoverageNotRead replies.
const CLIENT_V7_TAGS: [u8; 8] = [0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D];
const SERVER_V7_TAGS: [u8; 6] = [0x93, 0x94, 0x95, 0x96, 0x97, 0x98];
/// The protocol 3 to 6 messages: Processes, Timeline, Explain, Health, QuerySeriesMeans (v3), Sessions (v4),
/// AdviceStatus (v5) and QuerySeriesCoverage (v6) requests and their replies.
const CLIENT_V3_TAGS: [u8; 8] = [0x0E, 0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15];
const SERVER_V3_TAGS: [u8; 8] = [0x8B, 0x8C, 0x8D, 0x8E, 0x8F, 0x90, 0x91, 0x92];
/// The protocol 2 messages (M7b): Annotate, Mark, Advice and Compare requests; Advice and Compare replies.
const CLIENT_V2_TAGS: [u8; 4] = [0x0A, 0x0B, 0x0C, 0x0D];
const SERVER_V2_TAGS: [u8; 2] = [0x89, 0x8A];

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
        *first = fixtures::pick(rng, tags);
    }
    // Small values make short, valid-looking varints, counts and markers more likely.
    for b in bytes.iter_mut().skip(1) {
        if rng.chance(0.5) {
            *b &= 0x03;
        }
    }
    bytes
}

fn mutate(rng: &mut Rng, mut bytes: Vec<u8>) -> Vec<u8> {
    let rounds = 1 + rng.below(4);
    for _ in 0..rounds {
        let len = bytes.len() as u64;
        match rng.below(7) {
            0 if len > 0 => {
                let i = rng.below(len) as usize;
                bytes[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len) as usize;
                bytes[i] = fixtures::pick(rng, &[0x00, 0x01, 0x02, 0x7f, 0x80, 0xff]);
            }
            2 => {
                let i = rng.below(len + 1) as usize;
                bytes.insert(i, rng.next_u64() as u8);
            }
            3 if len > 0 => {
                let i = rng.below(len) as usize;
                bytes.remove(i);
            }
            4 => bytes.truncate(rng.below(len + 1) as usize),
            5 if len > 0 => {
                let start = rng.below(len) as usize;
                let end = start + rng.below(len - start as u64 + 1) as usize;
                let span = bytes[start..end].to_vec();
                bytes.splice(end..end, span);
            }
            _ => bytes.push(rng.next_u64() as u8),
        }
    }
    bytes
}

fn client_input(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.5) {
        random_input(rng, &CLIENT_TAGS)
    } else {
        let valid = fixtures::client_message(rng)
            .to_payload()
            .expect("generated messages encode");
        mutate(rng, valid)
    }
}

fn server_input(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.5) {
        random_input(rng, &SERVER_TAGS)
    } else {
        let valid = fixtures::server_message(rng)
            .to_payload()
            .expect("generated messages encode");
        mutate(rng, valid)
    }
}

fn client_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = client_input(rng);
    let decoded = catch_unwind(AssertUnwindSafe(|| ClientMessage::from_payload(&bytes)))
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

fn server_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = server_input(rng);
    let decoded = catch_unwind(AssertUnwindSafe(|| ServerMessage::from_payload(&bytes)))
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
fn client_decoder_survives_arbitrary_bytes() {
    check("wire-client-campaign", 100_000, |rng, _| {
        client_property(rng)
    });
}

#[test]
fn server_decoder_survives_arbitrary_bytes() {
    check("wire-server-campaign", 100_000, |rng, _| {
        server_property(rng)
    });
}

#[test]
fn slow_client_decoder_survives_a_million_arbitrary_inputs() {
    check("wire-client-campaign-slow", 1_000_000, |rng, _| {
        client_property(rng)
    });
}

#[test]
fn slow_server_decoder_survives_a_million_arbitrary_inputs() {
    check("wire-server-campaign-slow", 1_000_000, |rng, _| {
        server_property(rng)
    });
}

/// A valid message whose tag is one of `tags` (generated until one is), as payload bytes.
fn valid_with_tag(rng: &mut Rng, tags: &[u8], make: impl Fn(&mut Rng) -> Vec<u8>) -> Vec<u8> {
    loop {
        let bytes = make(rng);
        if bytes.first().is_some_and(|t| tags.contains(t)) {
            return bytes;
        }
    }
}

/// SG3A-F08: inputs of the protocol 2 messages only, random after a v2 tag or mutated from a valid v2 message.
fn client_v2_input(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.5) {
        random_input(rng, &CLIENT_V2_TAGS)
    } else {
        let valid = valid_with_tag(rng, &CLIENT_V2_TAGS, |r| {
            fixtures::client_message(r).to_payload().expect("encodes")
        });
        mutate(rng, valid)
    }
}

fn server_v2_input(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.5) {
        random_input(rng, &SERVER_V2_TAGS)
    } else {
        let valid = valid_with_tag(rng, &SERVER_V2_TAGS, |r| {
            fixtures::server_message(r).to_payload().expect("encodes")
        });
        mutate(rng, valid)
    }
}

fn client_v2_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = client_v2_input(rng);
    let decoded = catch_unwind(AssertUnwindSafe(|| ClientMessage::from_payload(&bytes)))
        .map_err(|_| format!("decoder panicked on {bytes:02x?}"))?;
    if let Ok(msg) = decoded
        && msg.to_payload().ok().as_deref() != Some(bytes.as_slice())
    {
        return Err(format!("accepted a non-canonical input {bytes:02x?}"));
    }
    Ok(())
}

fn server_v2_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = server_v2_input(rng);
    let decoded = catch_unwind(AssertUnwindSafe(|| ServerMessage::from_payload(&bytes)))
        .map_err(|_| format!("decoder panicked on {bytes:02x?}"))?;
    if let Ok(msg) = decoded
        && msg.to_payload().ok().as_deref() != Some(bytes.as_slice())
    {
        return Err(format!("accepted a non-canonical input {bytes:02x?}"));
    }
    Ok(())
}

#[test]
fn client_v2_decoders_survive_arbitrary_bytes() {
    check("wire-client-v2-campaign", 100_000, |rng, _| {
        client_v2_property(rng)
    });
}

#[test]
fn server_v2_decoders_survive_arbitrary_bytes() {
    check("wire-server-v2-campaign", 100_000, |rng, _| {
        server_v2_property(rng)
    });
}

#[test]
fn slow_client_v2_decoders_survive_a_million_arbitrary_inputs() {
    check("wire-client-v2-campaign-slow", 1_000_000, |rng, _| {
        client_v2_property(rng)
    });
}

#[test]
fn slow_server_v2_decoders_survive_a_million_arbitrary_inputs() {
    check("wire-server-v2-campaign-slow", 1_000_000, |rng, _| {
        server_v2_property(rng)
    });
}

/// Inputs of the protocol 3 messages only, random after a v3 tag or mutated from a valid v3 message.
fn client_v3_input(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.5) {
        random_input(rng, &CLIENT_V3_TAGS)
    } else {
        let valid = valid_with_tag(rng, &CLIENT_V3_TAGS, |r| {
            fixtures::client_message(r).to_payload().expect("encodes")
        });
        mutate(rng, valid)
    }
}

fn server_v3_input(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.5) {
        random_input(rng, &SERVER_V3_TAGS)
    } else {
        let valid = valid_with_tag(rng, &SERVER_V3_TAGS, |r| {
            fixtures::server_message(r).to_payload().expect("encodes")
        });
        mutate(rng, valid)
    }
}

fn client_v3_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = client_v3_input(rng);
    let decoded = catch_unwind(AssertUnwindSafe(|| ClientMessage::from_payload(&bytes)))
        .map_err(|_| format!("decoder panicked on {bytes:02x?}"))?;
    if let Ok(msg) = decoded
        && msg.to_payload().ok().as_deref() != Some(bytes.as_slice())
    {
        return Err(format!("accepted a non-canonical input {bytes:02x?}"));
    }
    Ok(())
}

fn server_v3_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = server_v3_input(rng);
    let decoded = catch_unwind(AssertUnwindSafe(|| ServerMessage::from_payload(&bytes)))
        .map_err(|_| format!("decoder panicked on {bytes:02x?}"))?;
    if let Ok(msg) = decoded
        && msg.to_payload().ok().as_deref() != Some(bytes.as_slice())
    {
        return Err(format!("accepted a non-canonical input {bytes:02x?}"));
    }
    Ok(())
}

#[test]
fn client_v3_decoders_survive_arbitrary_bytes() {
    check("wire-client-v3-campaign", 100_000, |rng, _| {
        client_v3_property(rng)
    });
}

#[test]
fn server_v3_decoders_survive_arbitrary_bytes() {
    check("wire-server-v3-campaign", 100_000, |rng, _| {
        server_v3_property(rng)
    });
}

#[test]
fn slow_client_v3_decoders_survive_a_million_arbitrary_inputs() {
    check("wire-client-v3-campaign-slow", 1_000_000, |rng, _| {
        client_v3_property(rng)
    });
}

#[test]
fn slow_server_v3_decoders_survive_a_million_arbitrary_inputs() {
    check("wire-server-v3-campaign-slow", 1_000_000, |rng, _| {
        server_v3_property(rng)
    });
}

/// Every protocol 3 tag gets accepted inputs in its own campaign, so the canonical-form property is not vacuous.
#[test]
fn every_v3_tag_is_accepted_in_its_campaign() {
    let mut rng = Rng::new(13);
    let mut accepted = std::collections::BTreeMap::<u8, u32>::new();
    for _ in 0..40_000 {
        let c = client_v3_input(&mut rng);
        if ClientMessage::from_payload(&c).is_ok() {
            *accepted.entry(c[0]).or_default() += 1;
        }
        let s = server_v3_input(&mut rng);
        if ServerMessage::from_payload(&s).is_ok() {
            *accepted.entry(s[0]).or_default() += 1;
        }
    }
    for tag in CLIENT_V3_TAGS.iter().chain(&SERVER_V3_TAGS) {
        let n = accepted.get(tag).copied().unwrap_or(0);
        assert!(n >= 100, "tag {tag:#04x}: only {n} accepted inputs");
    }
}

/// Inputs of the protocol 7 messages only: random after a v7 tag, or mutated from a valid v7 message (generated
/// directly: drawing whole messages until one has a v7 tag would mostly build large replies to throw away).
fn client_v7_input(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.5) {
        random_input(rng, &CLIENT_V7_TAGS)
    } else {
        let request = match rng.below(8) {
            7 => perfy_wire::ui::Request::QuerySeriesCoverageNotRead(fixtures::series_query(rng)),
            6 => perfy_wire::ui::Request::QuerySeriesNotRead(fixtures::series_query(rng)),
            5 => perfy_wire::ui::Request::TimelineNotRead(fixtures::timeline_request(rng)),
            4 => perfy_wire::ui::Request::QueryRecords(fixtures::records_query(rng)),
            0 => perfy_wire::ui::Request::Settings,
            1 => perfy_wire::ui::Request::SetRetention {
                choice: fixtures::choice(rng),
            },
            2 => perfy_wire::ui::Request::HistorySpan,
            _ => perfy_wire::ui::Request::SetRecording {
                on: rng.chance(0.5),
            },
        };
        let valid = ClientMessage {
            req_id: fixtures::u64v(rng),
            request,
        }
        .to_payload()
        .expect("encodes");
        mutate(rng, valid)
    }
}

fn server_v7_input(rng: &mut Rng) -> Vec<u8> {
    if rng.chance(0.5) {
        random_input(rng, &SERVER_V7_TAGS)
    } else {
        let valid = ServerMessage::Reply {
            req_id: fixtures::u64v(rng),
            reply: match rng.below(6) {
                5 => perfy_wire::ui::Reply::SeriesCoverageNotRead(Box::new(
                    fixtures::series_coverage_not_read(rng),
                )),
                4 => perfy_wire::ui::Reply::SeriesDataNotRead(Box::new(
                    fixtures::series_data_not_read(rng),
                )),
                0 => perfy_wire::ui::Reply::Settings(Box::new(fixtures::settings_reply(rng))),
                1 => perfy_wire::ui::Reply::HistorySpan(fixtures::history_span(rng)),
                2 => perfy_wire::ui::Reply::TimelineNotRead(Box::new(fixtures::timeline_not_read(
                    rng,
                ))),
                _ => perfy_wire::ui::Reply::Records(fixtures::records(rng)),
            },
        }
        .to_payload()
        .expect("encodes");
        mutate(rng, valid)
    }
}

fn client_v7_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = client_v7_input(rng);
    let decoded = catch_unwind(AssertUnwindSafe(|| ClientMessage::from_payload(&bytes)))
        .map_err(|_| format!("decoder panicked on {bytes:02x?}"))?;
    if let Ok(msg) = decoded
        && msg.to_payload().ok().as_deref() != Some(bytes.as_slice())
    {
        return Err(format!("accepted a non-canonical input {bytes:02x?}"));
    }
    Ok(())
}

fn server_v7_property(rng: &mut Rng) -> Result<(), String> {
    let bytes = server_v7_input(rng);
    let decoded = catch_unwind(AssertUnwindSafe(|| ServerMessage::from_payload(&bytes)))
        .map_err(|_| format!("decoder panicked on {bytes:02x?}"))?;
    if let Ok(msg) = decoded
        && msg.to_payload().ok().as_deref() != Some(bytes.as_slice())
    {
        return Err(format!("accepted a non-canonical input {bytes:02x?}"));
    }
    Ok(())
}

#[test]
fn client_v7_decoders_survive_arbitrary_bytes() {
    check("wire-client-v7-campaign", 100_000, |rng, _| {
        client_v7_property(rng)
    });
}

#[test]
fn server_v7_decoders_survive_arbitrary_bytes() {
    check("wire-server-v7-campaign", 100_000, |rng, _| {
        server_v7_property(rng)
    });
}

#[test]
fn slow_client_v7_decoders_survive_a_million_arbitrary_inputs() {
    check("wire-client-v7-campaign-slow", 1_000_000, |rng, _| {
        client_v7_property(rng)
    });
}

#[test]
fn slow_server_v7_decoders_survive_a_million_arbitrary_inputs() {
    check("wire-server-v7-campaign-slow", 1_000_000, |rng, _| {
        server_v7_property(rng)
    });
}

/// Every protocol 7 to 11 tag gets accepted inputs in its own campaign, so the canonical-form property is not vacuous
/// (30,000 draws since item 585 added two tags of each kind: 20,000 left a tag 96 accepted inputs).
#[test]
fn every_v7_tag_is_accepted_in_its_campaign() {
    let mut rng = Rng::new(17);
    let mut accepted = std::collections::BTreeMap::<u8, u32>::new();
    for _ in 0..30_000 {
        let c = client_v7_input(&mut rng);
        if ClientMessage::from_payload(&c).is_ok() {
            *accepted.entry(c[0]).or_default() += 1;
        }
        let s = server_v7_input(&mut rng);
        if ServerMessage::from_payload(&s).is_ok() {
            *accepted.entry(s[0]).or_default() += 1;
        }
    }
    for tag in CLIENT_V7_TAGS.iter().chain(&SERVER_V7_TAGS) {
        let n = accepted.get(tag).copied().unwrap_or(0);
        assert!(n >= 100, "tag {tag:#04x}: only {n} accepted inputs");
    }
}

/// SG3A-F08: the random half of the campaigns starts with every tag the fixtures produce (a new message must be
/// added to the tag lists), and every protocol 2 tag gets accepted inputs in its own campaign.
#[test]
fn every_message_tag_is_seeded_and_every_v2_tag_is_accepted() {
    let mut rng = Rng::new(11);
    for _ in 0..20_000 {
        let c = fixtures::client_message(&mut rng)
            .to_payload()
            .expect("encodes");
        let s = fixtures::server_message(&mut rng)
            .to_payload()
            .expect("encodes");
        assert!(
            CLIENT_TAGS.contains(&c[0]),
            "client tag {:#04x} not seeded",
            c[0]
        );
        assert!(
            SERVER_TAGS.contains(&s[0]),
            "server tag {:#04x} not seeded",
            s[0]
        );
    }
    let mut accepted = std::collections::BTreeMap::<u8, u32>::new();
    // 30 000 rounds: with 20 000 the Annotate tag got about 100 accepted inputs, at the bound.
    for _ in 0..30_000 {
        let c = client_v2_input(&mut rng);
        if ClientMessage::from_payload(&c).is_ok() {
            *accepted.entry(c[0]).or_default() += 1;
        }
        let s = server_v2_input(&mut rng);
        if ServerMessage::from_payload(&s).is_ok() {
            *accepted.entry(s[0]).or_default() += 1;
        }
    }
    for tag in CLIENT_V2_TAGS.iter().chain(&SERVER_V2_TAGS) {
        let n = accepted.get(tag).copied().unwrap_or(0);
        assert!(n >= 100, "tag {tag:#04x}: only {n} accepted inputs");
    }
}

#[test]
fn campaigns_produce_accepted_inputs() {
    // Guards the campaign itself: inputs must sometimes be accepted, or the canonical-form property
    // would hold vacuously.
    let mut accepted = 0u32;
    let mut rng = Rng::new(7);
    for _ in 0..20_000 {
        if ClientMessage::from_payload(&client_input(&mut rng)).is_ok() {
            accepted += 1;
        }
        if ServerMessage::from_payload(&server_input(&mut rng)).is_ok() {
            accepted += 1;
        }
    }
    assert!(accepted > 1_000, "only {accepted} accepted inputs");
}
