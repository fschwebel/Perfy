//! Golden byte snapshots: one complete frame (length prefix and payload) per message type, in
//! `tests/golden/ui-<name>.hex`. `PERFY_BLESS=1` rewrites them; any change is a wire change (ipc.md §2.3).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use perfy_testkit::golden;
use perfy_wire::ui::{ClientMessage, ServerMessage};
use std::path::{Path, PathBuf};

fn golden_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/ui-{name}.hex"))
}

#[test]
fn client_messages_match_their_golden_frames() {
    for (name, msg) in fixtures::examples::client() {
        let frame = msg.to_frame().expect("encodes");
        golden::assert_bytes(&golden_path(name), &frame);
        assert_eq!(
            ClientMessage::from_frame(&frame).as_ref(),
            Ok(&msg),
            "{name}"
        );
    }
}

#[test]
fn server_messages_match_their_golden_frames() {
    for (name, msg) in fixtures::examples::server() {
        let frame = msg.to_frame().expect("encodes");
        golden::assert_bytes(&golden_path(name), &frame);
        assert_eq!(
            ServerMessage::from_frame(&frame).as_ref(),
            Ok(&msg),
            "{name}"
        );
    }
}

#[test]
fn every_message_type_has_a_golden_example() {
    use perfy_wire::ui::{Push, Reply, Request};
    let client: Vec<u8> = fixtures::examples::client()
        .iter()
        .map(|(_, m)| match m.request {
            Request::Hello(_) => 1,
            Request::Status => 2,
            Request::Diagnostics { .. } => 3,
            Request::Catalog { .. } => 4,
            Request::Inventory => 5,
            Request::QuerySeries(_) => 6,
            Request::Subscribe(_) => 7,
            Request::Unsubscribe { .. } => 8,
            Request::Cancel { .. } => 9,
            Request::Annotate(_) => 10,
            Request::Mark(_) => 11,
            Request::Advice { .. } => 12,
            Request::Compare(_) => 13,
            Request::Processes => 14,
            Request::Timeline(_) => 15,
            Request::Explain { .. } => 16,
            Request::Health => 17,
            Request::QuerySeriesMeans(_) => 18,
            Request::Sessions(_) => 19,
            Request::AdviceStatus => 20,
            Request::QuerySeriesCoverage(_) => 21,
            Request::Settings => 22,
            Request::SetRetention { .. } => 23,
            Request::SetRecording { .. } => 24,
            Request::HistorySpan => 25,
            Request::QueryRecords(_) => 26,
            Request::TimelineNotRead(_) => 27,
            Request::QuerySeriesNotRead(_) => 28,
            Request::QuerySeriesCoverageNotRead(_) => 29,
        })
        .collect();
    for kind in 1..=29 {
        assert!(client.contains(&kind), "request kind {kind} has no golden");
    }
    let server: Vec<u8> = fixtures::examples::server()
        .iter()
        .map(|(_, m)| match m {
            ServerMessage::Reply { reply, .. } => match reply {
                Reply::HelloAck(_) => 1,
                Reply::Status(_) => 2,
                Reply::Diagnostics(_) => 3,
                Reply::Catalog(_) => 4,
                Reply::Inventory(_) => 5,
                Reply::SeriesData(_) => 6,
                Reply::Subscribed { .. } => 7,
                Reply::Ack => 8,
                Reply::Advice(_) => 12,
                Reply::Compare(_) => 13,
                Reply::Processes(_) => 14,
                Reply::Timeline(_) => 15,
                Reply::Explain(_) => 16,
                Reply::Health(_) => 17,
                Reply::SeriesMeans(_) => 18,
                Reply::Sessions(_) => 19,
                Reply::AdviceStatus(_) => 20,
                Reply::SeriesCoverage(_) => 21,
                Reply::Settings(_) => 22,
                Reply::HistorySpan(_) => 23,
                Reply::Records(_) => 24,
                Reply::TimelineNotRead(_) => 25,
                Reply::SeriesDataNotRead(_) => 26,
                Reply::SeriesCoverageNotRead(_) => 27,
            },
            ServerMessage::Push { push, .. } => match push {
                Push::Frame(_) => 9,
                Push::Lagged { .. } => 10,
            },
            ServerMessage::Error(_) => 11,
        })
        .collect();
    for kind in 1..=27 {
        assert!(
            server.contains(&kind),
            "server message kind {kind} has no golden"
        );
    }
}

/// The series of the golden `Catalog` replies are named as the providers name them
/// (docs/design/metrics.md).
#[test]
fn example_catalog_entries_are_in_the_catalogue() {
    use perfy_wire::ui::{CatalogReply, Reply, ServerMessage};
    let mut checked = 0;
    for (name, msg) in fixtures::examples::server() {
        if let ServerMessage::Reply {
            reply: Reply::Catalog(CatalogReply::Full { series, .. }),
            ..
        } = msg
        {
            for entry in series {
                if let Err(e) = perfy_model::metrics::check(&entry.desc) {
                    panic!("{name}: {e}");
                }
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "a golden Catalog reply lists series");
}
