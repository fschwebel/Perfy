//! End-to-end tests of the history and recording settings (#87, #88, plan step S6) against the console host as a
//! child process: `perfy-collector --console --data-dir <TestDir> --pipe perfy-test-<uuid> --source synthetic`,
//! non-elevated. A stop holds sampling and storage, sends the agent away and survives a restart; a start resumes;
//! a corrupt settings file gives the defaults with the reason; a write that fails is answered and changes nothing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Host, WAIT, code};
use perfy_ipc::client::Client;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::Timestamp;
use perfy_store::event::Event;
use perfy_store::view::StoreView;
use perfy_wire::settings::{Recording, SettingsReply};
use perfy_wire::ui::{ErrorCode, Push, Reply, Request, SeriesSelection};
use std::time::{Duration, Instant};

fn settings(c: &mut Client, request: Request) -> SettingsReply {
    match c.request(request, WAIT).expect("a Settings reply") {
        Reply::Settings(s) => *s,
        other => panic!("not a Settings reply: {other:?}"),
    }
}

fn statuses(c: &mut Client) -> Vec<SourceStatus> {
    match c.request(Request::Status, WAIT).expect("status") {
        Reply::Status(s) => s.sources.into_iter().map(|e| e.status).collect(),
        other => panic!("{other:?}"),
    }
}

/// Waits until every source reports `Disabled{RecordingStopped}` (`stopped`) or none does.
fn wait_sources(c: &mut Client, stopped: bool) -> Vec<SourceStatus> {
    let held = SourceStatus::Disabled {
        reason: ReasonCode::RecordingStopped,
    };
    let start = Instant::now();
    loop {
        let all = statuses(c);
        if !all.is_empty() && all.iter().all(|s| (*s == held) == stopped) {
            return all;
        }
        assert!(start.elapsed() < WAIT, "sources {all:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The PC's time, as the host stamps its ticks.
fn now() -> Timestamp {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970");
    Timestamp::from_micros(i64::try_from(now.as_micros()).expect("a time in range"))
}

/// The ticks of the frames a new subscription receives within `window` (the ring's backlog, then live frames).
fn ticks_within(c: &mut Client, window: Duration) -> Vec<Timestamp> {
    let sub = match c
        .request(Request::Subscribe(SeriesSelection::All), WAIT)
        .expect("subscribe")
    {
        Reply::Subscribed { sub_id } => sub_id,
        other => panic!("{other:?}"),
    };
    let end = Instant::now() + window;
    let mut ticks = Vec::new();
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match c.next_push(left).expect("push") {
            Some((_, Push::Frame(f))) => ticks.push(f.tick),
            Some((_, Push::Lagged { .. })) => {}
            None => break,
        }
    }
    let _ = c.request(Request::Unsubscribe { sub_id: sub }, WAIT);
    ticks
}

/// Waits for a live frame whose tick is after `after`.
fn frame_after(c: &mut Client, after: Timestamp) -> bool {
    ticks_within(c, Duration::from_secs(5))
        .iter()
        .any(|t| *t > after)
}

fn agent_is_sent_away(host: &Host) -> bool {
    use perfy_wire::agent::{AgentMessage, CollectorMessage, PROTO_VERSION, ShutdownReason};
    let mut conn = common::raw(host);
    let hello = AgentMessage::Hello {
        req_id: 1,
        hello: perfy_wire::ui::Hello {
            proto_version: PROTO_VERSION,
            build_id: perfy_ipc::client::build_id(),
            client_kind: perfy_wire::ui::ClientKind::Agent,
        },
    };
    conn.write_payload(
        &hello.to_payload().unwrap(),
        perfy_wire::frame::MAX_REQUEST_PAYLOAD,
        WAIT,
    )
    .unwrap();
    match conn.read_frame(Instant::now() + WAIT).unwrap() {
        perfy_ipc::conn::Incoming::Frame(p) => {
            CollectorMessage::from_payload(&p).unwrap()
                == CollectorMessage::Shutdown(ShutdownReason::RecordingStopped)
        }
        _ => false,
    }
}

/// #88 (DEC-184): a stop holds sampling and storage and sends the agent away; the host started again stays
/// stopped; a start resumes. Both changes are stored with the caller's SID.
#[test]
fn os_a_stop_survives_a_restart_and_a_start_resumes_recording() {
    let mut host = Host::start("settings-stop-restart");
    let mut c = host.client();
    let first = settings(&mut c, Request::Settings);
    assert_eq!((first.recording, first.error), (Recording::On, None));
    assert!(
        frame_after(&mut c, Timestamp::from_micros(0)),
        "frames before the stop"
    );

    let stopped = settings(&mut c, Request::SetRecording { on: false });
    let Recording::Stopped { since } = stopped.recording else {
        panic!("not stopped: {stopped:?}");
    };
    wait_sources(&mut c, true);
    let reported = now();
    assert!(agent_is_sent_away(&host), "the agent is sent away");
    // Only the backlog of the ring. The runtime handles the stop after the request's answer, and the sources read as
    // stopped only once it has: nothing ticks after that, nor later than the second after the stop when the runtime
    // is that quick (a busy PC took 1.8 s, item 601, BC-87).
    let held = ticks_within(&mut c, Duration::from_secs(3));
    let last = held.iter().max().copied().unwrap_or(since);
    assert!(
        last.micros() <= reported.micros().max(since.micros() + 1_000_000),
        "a frame at {last:?} after the stop at {since:?}, reported at {reported:?}"
    );
    let file = std::fs::read_to_string(host.dir.join("data").join("settings.toml")).unwrap();
    assert!(file.contains("recording = false"), "{file}");

    drop(c);
    host.restart();
    let mut c = host.client();
    let after_restart = settings(&mut c, Request::Settings);
    assert_eq!(after_restart.recording, Recording::Stopped { since });
    wait_sources(&mut c, true);
    assert!(
        ticks_within(&mut c, Duration::from_secs(3)).is_empty(),
        "a host started stopped samples nothing"
    );
    assert!(
        agent_is_sent_away(&host),
        "the agent is sent away after the restart"
    );

    let restarted_at = now();
    let on = settings(&mut c, Request::SetRecording { on: true });
    assert_eq!(on.recording, Recording::On);
    wait_sources(&mut c, false);
    assert!(frame_after(&mut c, restarted_at), "frames after the start");
    drop(c);
    host.stop();

    let me = perfy_win::token::process_user_sid().unwrap();
    let view = StoreView::open(&host.db()).unwrap();
    let changes: Vec<(bool, String)> = view
        .events(Timestamp::from_secs(0), Timestamp::from_secs(7_258_118_399))
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Event::RecordingChange { on, sid, .. } => Some((on, sid)),
            _ => None,
        })
        .collect();
    assert_eq!(changes, [(false, me.clone()), (true, me)]);
}

/// Item 189 (RS-4): after a stop, a settings file that is rejected at the next start turns recording back on; the
/// store's start carries the collector's own mark (the null SID), not the reader's SID, so Sessions does not say
/// that someone restarted recording from Settings.
#[test]
fn os_a_start_after_a_rejected_settings_file_is_recorded_as_the_collectors() {
    let mut host = Host::start("settings-rejected-restart");
    let mut c = host.client();
    let stopped = settings(&mut c, Request::SetRecording { on: false });
    assert!(
        matches!(stopped.recording, Recording::Stopped { .. }),
        "{stopped:?}"
    );
    drop(c);
    // The host reads the file only at start: a corrupt file is rejected at the restart.
    std::fs::write(
        host.dir.join("data").join("settings.toml"),
        "settings_version = 99\n",
    )
    .unwrap();
    host.restart();
    let mut c = host.client();
    let after = settings(&mut c, Request::Settings);
    assert_eq!(after.recording, Recording::On);
    assert!(after.error.is_some(), "the reason is shown");
    wait_sources(&mut c, false);
    drop(c);
    host.stop();

    let me = perfy_win::token::process_user_sid().unwrap();
    let view = StoreView::open(&host.db()).unwrap();
    let changes: Vec<(bool, String)> = view
        .events(Timestamp::from_secs(0), Timestamp::from_secs(7_258_118_399))
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Event::RecordingChange { on, sid, .. } => Some((on, sid)),
            _ => None,
        })
        .collect();
    assert_eq!(changes, [(false, me), (true, "S-1-0-0".to_owned())]);
}

/// RS-4: a corrupt settings file gives recording on and all history, with the reason in the reply (redacted:
/// the data directory is `<data>`, within 256 bytes).
#[test]
fn os_a_corrupt_settings_file_records_with_the_defaults_and_says_why() {
    let host = Host::start_prepared("settings-corrupt", |data| {
        std::fs::write(data.join("settings.toml"), "retention = \"\u{1F4A5}\n").unwrap();
    });
    let mut c = host.client();
    let s = settings(&mut c, Request::Settings);
    let error = s.error.clone().expect("the reason");
    assert_eq!(
        (s.choice, s.recording, s.pending),
        (
            perfy_model::retention::Choice::KeepSummaries,
            Recording::On,
            None
        )
    );
    assert!(error.len() <= 256, "{error}");
    assert!(error.contains("<data>"), "{error}");
    assert!(
        !error.contains(&host.dir.path().display().to_string()),
        "{error}"
    );
    wait_sources(&mut c, false);
}

/// A change whose settings file cannot be written is answered with the error and changes nothing: recording goes
/// on.
#[test]
fn os_a_change_that_cannot_be_saved_is_refused_and_recording_goes_on() {
    let host = Host::start_prepared("settings-unwritable", |data| {
        // A folder with content in place of the write's temporary file: it cannot be removed, so no write succeeds.
        std::fs::create_dir(data.join("settings.toml.new")).unwrap();
        std::fs::write(data.join("settings.toml.new").join("x"), "x").unwrap();
    });
    let mut c = host.client();
    let refused = c
        .request(Request::SetRecording { on: false }, WAIT)
        .map(|_| ());
    assert_eq!(refused.map_err(code), Err(ErrorCode::Unavailable));
    let s = settings(&mut c, Request::Settings);
    assert_eq!(s.recording, Recording::On);
    wait_sources(&mut c, false);
    assert!(
        frame_after(&mut c, Timestamp::from_micros(0)),
        "frames after the refused stop"
    );
}
