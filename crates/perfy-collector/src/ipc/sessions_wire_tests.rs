//! `Sessions` against real stores: the compile session of `timeline_tests` with its summary, the caps ranked by
//! importance (BC-820), every stored event kind worded, the range rules, and absurd stored rows.

use super::*;
use crate::analytics::tests::{Harness, T0, second};
use perfy_store::db::{Access, open};
use perfy_store::event::{RunRecord, insert as insert_event};
use perfy_store::labels::insert_session;
use perfy_testkit::TestDir;
use perfy_wire::codec::{from_bytes, to_bytes};
use perfy_wire::timeline::Name;

fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

fn request(from: i64, to: i64, workload: Option<u8>) -> SessionsRequest {
    SessionsRequest {
        from: at(from),
        to: at(to),
        workload,
    }
}

fn ask(db: &Path, req: &SessionsRequest) -> Result<SessionsReply, Refusal> {
    sessions(db, &Arc::new(SharedOpenBlock::new()), req)
}

/// The reply passes the wire's checks in both directions.
fn round_trips(reply: &SessionsReply) {
    let bytes = to_bytes(reply).expect("encodes");
    assert_eq!(from_bytes::<SessionsReply>(&bytes).as_ref(), Ok(reply));
}

fn row(workload: u8, start: i64, seconds: u32) -> SessionRow {
    SessionRow {
        workload,
        start: at(start),
        end: at(start + i64::from(seconds)),
        seconds,
        version: 2,
        states: vec![(2, seconds)],
        limiters: vec![(1, "cpu".to_owned(), seconds)],
        peaks: vec![(1, "cpu".to_owned(), 0.5)],
        means: Vec::new(),
        top: vec![("game.exe".to_owned(), 0.5)],
        fps_p50: Some(120.0),
        fps_p1: Some(60.0),
        game: None,
        fps_capped: None,
    }
}

/// A fresh store holding `sessions` and `events`.
fn store(name: &str, sessions: &[SessionRow], events: &[Event]) -> TestDir {
    let dir = TestDir::new(name);
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    for s in sessions {
        insert_session(&conn, s).expect("session");
    }
    for e in events {
        insert_event(&conn, e).expect("event");
    }
    drop(conn);
    dir
}

/// The two minutes of an all-core compile of `timeline_tests` are one BUILD session limited by CPU_ALL, with its
/// states, its peak and its top image.
#[test]
fn a_stored_compile_is_one_session_with_its_summary() {
    let mut h = Harness::new("sessions-wire-compile", true);
    for t in 0..240 {
        let busy_from = if t < 180 { 60 } else { i64::MAX };
        h.feed(&second(t, busy_from));
    }
    h.stop();
    let reply = ask(&h.dir.join("perfy.db"), &request(0, 240, None)).expect("sessions");
    assert_eq!(reply.sessions.len(), 1, "{reply:?}");
    let s = &reply.sessions[0];
    assert_eq!(s.workload, 3);
    assert_eq!(s.limiters[0].name.as_str(), "CPU_ALL");
    assert!(s.states.iter().any(|st| st.state == LabelState::Limited));
    assert!(s.peaks.first().is_some_and(|p| p.score > 0.0));
    assert_eq!(reply.sessions_left_out, 0);
    round_trips(&reply);
    let other = ask(&h.dir.join("perfy.db"), &request(0, 240, Some(2))).expect("sessions");
    assert!(other.sessions.is_empty());
}

/// BC-820 (class prevention): over the cap the longest sessions are kept, so one long game session older
/// than many short builds is still sent; the reply is in start order and counts the shorter ones left out.
#[test]
fn a_long_session_older_than_the_cap_of_short_ones_is_still_sent() {
    let short = MAX_SESSIONS + 40;
    let rows: Vec<SessionRow> = std::iter::once(row(2, 0, 7_200))
        .chain((0..short).map(|n| row(3, 10_000 + n as i64 * 100, 30)))
        .collect();
    let dir = store("sessions-wire-cap", &rows, &[]);
    let reply = ask(&dir.join("perfy.db"), &request(0, 30 * 86_400, None)).expect("sessions");
    assert_eq!(reply.sessions.len(), MAX_SESSIONS);
    assert_eq!(reply.sessions_left_out, 41);
    assert_eq!(
        reply.sessions[0].workload, 2,
        "the long game session is kept"
    );
    assert_eq!(reply.sessions[0].seconds, 7_200);
    round_trips(&reply);
}

/// A fresh store holding `sessions` and `events`, written in one transaction (tens of thousands of rows).
fn big_store(name: &str, sessions: &[SessionRow], events: &[Event]) -> TestDir {
    let dir = TestDir::new(name);
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    for s in sessions {
        insert_session(&conn, s).expect("session");
    }
    for e in events {
        insert_event(&conn, e).expect("event");
    }
    conn.execute_batch("COMMIT").expect("commit");
    drop(conn);
    dir
}

/// Sessions review Info item: the longest sessions are ranked over every row of the range, so a long game
/// session that starts after the store's first 10 000 sessions of the range is still sent.
#[test]
fn the_ranking_covers_every_session_of_the_range_not_the_first_rows() {
    let short = perfy_store::labels::MAX_ROWS + 10;
    let rows: Vec<SessionRow> = (0..short)
        .map(|n| row(3, n as i64 * 100, 30))
        .chain(std::iter::once(row(2, 1_100_000, 7_200)))
        .collect();
    let dir = big_store("sessions-wire-all-rows", &rows, &[]);
    let reply = ask(&dir.join("perfy.db"), &request(0, 30 * 86_400, None)).expect("sessions");
    assert_eq!(
        (
            reply.sessions.len(),
            reply.sessions_left_out,
            reply
                .sessions
                .iter()
                .any(|s| s.workload == 2 && s.seconds == 7_200),
            reply.notes.clone(),
        ),
        (
            MAX_SESSIONS,
            u32::try_from(short + 1 - MAX_SESSIONS).expect("fits"),
            true,
            Vec::new(),
        )
    );
    let game = ask(&dir.join("perfy.db"), &request(0, 30 * 86_400, Some(2))).expect("game");
    assert_eq!((game.sessions.len(), game.sessions_left_out), (1, 0));
    round_trips(&reply);
}

/// Sessions review Info item: the event read stops at `MAX_EVENT_ROWS` rows (the newest) and the reply says how
/// many older ones it left out.
#[test]
fn an_event_read_over_its_row_cap_keeps_the_newest_and_says_so() {
    let n = perfy_store::event::MAX_EVENT_ROWS + 3;
    let events: Vec<Event> = (0..n)
        .map(|k| Event::Suspend {
            ts: at(i64::try_from(k).expect("fits")),
        })
        .collect();
    let dir = big_store("sessions-wire-event-cap", &[], &events);
    let reply = ask(&dir.join("perfy.db"), &request(0, 30 * 86_400, None)).expect("sessions");
    assert_eq!(
        reply
            .notes
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect::<Vec<_>>(),
        [format!(
            "the range holds more than {} events: the newest were read, 3 older one(s) were not",
            perfy_store::event::MAX_EVENT_ROWS
        )]
    );
    assert_eq!(
        reply.events.last().map(|e| e.at),
        Some(at(i64::try_from(n - 1).expect("fits")))
    );
    round_trips(&reply);
}

/// Item 519 (BC-3329, 519-correctness-2): the event rows the read refused are named in the notes with the newest one's
/// reason, as the session rows that could not be read are: a mark of the range whose bits do not decode, and apart a
/// disk-full row before the range that does not decode, which the read looks up for an episode reaching into it. The
/// run that decodes is still sent; before the damage, the reply had no note.
#[test]
fn refused_event_rows_are_named_in_the_notes() {
    let run = Event::Mark {
        ts: at(100),
        stop: true,
        label: "build".to_owned(),
        sid: "S-1-5-21-1-2-3-1001".to_owned(),
        run: Some(RunRecord {
            wall_us: 60_000_000,
            exit_code: 0,
            cpu_us: None,
        }),
        root: None,
    };
    let dir = store("sessions-wire-refused-events", &[], &[run]);
    let db = dir.join("perfy.db");
    let notes = |reply: &SessionsReply| -> Vec<String> {
        reply.notes.iter().map(|n| n.as_str().to_owned()).collect()
    };
    let clean = ask(&db, &request(0, 86_400, None)).expect("sessions");
    let conn = open(&db, Access::ReadWrite).expect("open");
    // Bit 2 (a CPU time) without bit 1 (a run result).
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, 8, x'04')",
        [at(200).micros()],
    )
    .expect("mark");
    // The payload stops inside the varint of the episode's end.
    conn.execute(
        "INSERT INTO event (ts, kind, data) VALUES (?1, 2, x'80')",
        [at(-3 * 86_400).micros()],
    )
    .expect("disk-full row");
    drop(conn);
    let reply = ask(&db, &request(0, 86_400, None)).expect("sessions");
    assert_eq!(
        (notes(&clean), notes(&reply), reply.events.len()),
        (
            Vec::<String>::new(),
            vec![
                "1 event row(s) of the range could not be read (the newest: invalid data: mark bits): they are not \
                 listed"
                    .to_owned(),
                "1 disk-full event row(s) from before the range could not be read (the newest: truncated data): a \
                 disk-full episode that reaches into the range may be missing"
                    .to_owned(),
            ],
            1
        )
    );
    // Item 554: the window counts the refused rows back from the note, and not the disk-full rows before the range.
    assert_eq!(
        notes(&reply)
            .iter()
            .map(|n| perfy_wire::advice::refused_events_in_note(n))
            .collect::<Vec<_>>(),
        vec![1, 0]
    );
    round_trips(&reply);
}

/// Every stored event kind is worded and kept in time order, and under the cap a BIOS change and an annotation
/// older than hundreds of sleeps and wakes are still sent, with the count left out.
#[test]
fn every_event_kind_is_worded_and_setting_changes_survive_the_cap() {
    let wakes = MAX_SESSION_EVENTS + 100;
    let mut events = vec![
        Event::InventoryChange {
            ts: at(1),
            key: "bios.version".to_owned(),
            old: Some("1".to_owned()),
            new: Some("2".to_owned()),
        },
        Event::Annotation {
            ts: at(2),
            to: at(3),
            kind: 1,
            text: "new cooler".to_owned(),
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
        },
        Event::Mark {
            ts: at(4),
            stop: false,
            label: "bench".to_owned(),
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
            run: None,
            root: None,
        },
        Event::Mark {
            ts: at(5),
            stop: true,
            label: "bench".to_owned(),
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
            run: Some(RunRecord {
                wall_us: 2_000_000,
                exit_code: 0,
                cpu_us: None,
            }),
            root: None,
        },
        Event::TimeStep {
            ts: at(6),
            group: None,
            delta_us: 3_600_000_000,
        },
        Event::DiskFull {
            ts: at(7),
            until: at(127),
            dropped_frames: 3,
        },
        Event::Quarantine {
            ts: at(8),
            quarantine_id: 1,
        },
    ];
    for n in 0..wakes {
        let ts = at(100 + n as i64 * 60);
        events.push(if n % 2 == 0 {
            Event::Suspend { ts }
        } else {
            Event::Resume {
                ts,
                suspended_at: None,
                assumed: n == 1,
            }
        });
    }
    let dir = store("sessions-wire-events", &[], &events);
    let reply = ask(&dir.join("perfy.db"), &request(0, 30 * 86_400, None)).expect("sessions");
    assert_eq!(reply.events.len(), MAX_SESSION_EVENTS);
    assert_eq!(
        reply.events_left_out as usize,
        7 + wakes - MAX_SESSION_EVENTS
    );
    let kinds: Vec<EventKind> = reply.events.iter().take(7).map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::Change,
            EventKind::Annotation,
            EventKind::Mark,
            EventKind::Run,
            EventKind::ClockStep,
            EventKind::DiskFull,
            EventKind::SetAside,
        ]
    );
    let texts: Vec<&str> = reply
        .events
        .iter()
        .take(7)
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(texts[2], "start: bench");
    assert_eq!(texts[4], "the clock moved forward by 1 h 00 min");
    assert_eq!(
        texts[5],
        "the disk was full for 2 min; 3 frame(s) of samples were dropped"
    );
    assert!(
        reply
            .events
            .last()
            .is_some_and(|e| e.kind == EventKind::Wake),
        "the newest wakes fill the rest"
    );
    round_trips(&reply);
}

/// Protocol 7 (#87, #88): the recording and history size changes are worded with their own kinds, a choice code
/// this build does not know by its number, and the caller's SID is never sent.
#[test]
fn settings_changes_are_worded_without_the_callers_sid() {
    let sid = "S-1-5-21-1-2-3-1001";
    let events = [
        Event::RecordingChange {
            ts: at(1),
            on: false,
            sid: sid.to_owned(),
        },
        Event::RecordingChange {
            ts: at(2),
            on: true,
            sid: sid.to_owned(),
        },
        Event::RetentionChange {
            ts: at(3),
            old: 6,
            new: 4,
            sid: sid.to_owned(),
        },
        Event::RetentionChange {
            ts: at(4),
            old: 1,
            new: 200,
            sid: sid.to_owned(),
        },
        Event::RetentionChange {
            ts: at(5),
            old: 7,
            new: 6,
            sid: sid.to_owned(),
        },
    ];
    let dir = store("sessions-wire-settings-events", &[], &events);
    let reply = ask(&dir.join("perfy.db"), &request(0, 60, None)).expect("sessions");
    let lines: Vec<(EventKind, &str)> = reply
        .events
        .iter()
        .map(|e| (e.kind, e.text.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            (
                EventKind::RecordingChange,
                "recording was stopped from Settings"
            ),
            (
                EventKind::RecordingChange,
                "recording was restarted from Settings"
            ),
            (
                EventKind::RetentionChange,
                "the history size was changed from 1 year + summaries forever to 1 year"
            ),
            (
                EventKind::RetentionChange,
                "the history size was changed from 1 day to choice 200"
            ),
            (
                EventKind::RetentionChange,
                "the history size was changed from Everything forever to 1 year + summaries forever"
            ),
        ]
    );
    assert!(lines.iter().all(|(_, text)| !text.contains("S-1-")));
    round_trips(&reply);
}

/// Items 189 and 192: a change the collector recorded on its own at start says so: a start for a rejected or
/// missing settings file, a stop for a file that says stopped without naming who stopped it. Its SID is the null
/// SID, or the service's own account `NT SERVICE\Perfy` as the service stored it before item 189 (SYSTEM never
/// changes the settings either). A reader's changes still name Settings.
#[test]
fn a_change_the_collector_recorded_itself_does_not_name_settings() {
    let reader = "S-1-5-21-1-2-3-1001";
    let service = perfy_model::accounts::COLLECTOR_SERVICE_SID;
    let null = crate::settings_control::COLLECTOR_SID;
    let change = |t: i64, on: bool, sid: &str| Event::RecordingChange {
        ts: at(t),
        on,
        sid: sid.to_owned(),
    };
    let events = [
        change(1, false, reader),
        change(2, true, null),
        change(3, false, reader),
        change(4, true, service),
        change(5, false, reader),
        change(6, true, perfy_win::token::SYSTEM),
        change(7, false, null),
        change(8, true, reader),
        change(9, false, service),
    ];
    let dir = store("sessions-wire-collector-start", &[], &events);
    let reply = ask(&dir.join("perfy.db"), &request(0, 60, None)).expect("sessions");
    let texts: Vec<&str> = reply.events.iter().map(|e| e.text.as_str()).collect();
    let started = "recording was restarted by the collector: the settings file was rejected or missing, so the \
                   defaults apply";
    let stopped =
        "recording was stopped by the collector: the settings file says recording is stopped";
    let reader_stop = "recording was stopped from Settings";
    assert_eq!(
        texts,
        [
            reader_stop,
            started,
            reader_stop,
            started,
            reader_stop,
            started,
            stopped,
            "recording was restarted from Settings",
            stopped,
        ]
    );
    round_trips(&reply);
}

/// 208b (Info-3): a history change the collector recorded at start (`host::retention_record`, the null SID) says
/// that the collector recorded it, not that it was changed; a reader's change still reads as a change.
#[test]
fn a_history_change_the_collector_recorded_itself_says_so() {
    let change = |t: i64, sid: &str| Event::RetentionChange {
        ts: at(t),
        old: 6,
        new: 7,
        sid: sid.to_owned(),
    };
    let events = [
        change(1, "S-1-5-21-1-2-3-1001"),
        change(2, crate::settings_control::COLLECTOR_SID),
    ];
    let dir = store("sessions-wire-collector-history", &[], &events);
    let reply = ask(&dir.join("perfy.db"), &request(0, 60, None)).expect("sessions");
    let texts: Vec<&str> = reply.events.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "the history size was changed from 1 year + summaries forever to Everything forever",
            "the collector recorded the history size change from 1 year + summaries forever to Everything forever that the \
             settings file holds and the store had missed",
        ]
    );
    round_trips(&reply);
}

/// Ranges are refused before any read: backwards, longer than 31 days, outside 2000-2200 UTC, an unknown
/// workload; a 31-day range is answered.
#[test]
fn ranges_beyond_their_limits_are_refused() {
    let dir = store("sessions-wire-ranges", &[], &[]);
    let db = dir.join("perfy.db");
    let bad_request = |r: SessionsRequest| {
        assert!(
            matches!(
                ask(&db, &r),
                Err((perfy_wire::ui::ErrorCode::BadRequest, _))
            ),
            "{r:?}"
        );
    };
    bad_request(request(10, 10, None));
    bad_request(request(0, MAX_SESSIONS_RANGE_S + 1, None));
    bad_request(SessionsRequest {
        from: Timestamp::from_micros(i64::MIN),
        to: at(0),
        workload: None,
    });
    bad_request(request(0, 10, Some(0)));
    bad_request(request(0, 10, Some(9)));
    let ok = ask(&db, &request(0, MAX_SESSIONS_RANGE_S, None)).expect("31 days");
    assert!(ok.sessions.is_empty() && ok.events.is_empty());
}

/// Stored rows with absurd values (the store's own checks bypassed) give a reply that still encodes: unknown
/// workloads and states are left out, states merged, peaks within 0-1, frame rates not negative.
#[test]
fn absurd_stored_sessions_still_give_a_valid_reply() {
    let mut r = row(2, 0, 60);
    r.states = vec![(0, 5), (9, 5), (2, u32::MAX), (2, 7)];
    r.peaks = vec![(1, "cpu".to_owned(), 1.0), (99, "?".to_owned(), 0.0)];
    r.fps_p50 = Some(-3.0);
    r.limiters = (0..40).map(|i| (1, format!("cpu{i}"), i)).collect();
    let dir = store("sessions-wire-absurd", &[r, row(200, 10, 60)], &[]);
    let reply = ask(&dir.join("perfy.db"), &request(0, 3_600, None)).expect("sessions");
    assert_eq!(reply.sessions.len(), 1);
    let s = &reply.sessions[0];
    assert_eq!(
        s.states,
        [StateSeconds {
            state: LabelState::Limited,
            seconds: u32::MAX
        }]
    );
    assert_eq!(s.limiters.len(), MAX_SESSION_LIMITERS);
    assert!(s.fps_p50.is_none_or(|f| f >= 0.0), "{:?}", s.fps_p50);
    assert!(s.peaks.iter().all(|p| (0.0..=1.0).contains(&p.score)));
    assert!(
        s.peaks
            .iter()
            .any(|p| p.name == Name::cut("?").expect("name"))
    );
    round_trips(&reply);
}

/// Item 387 (BC-3120): a duration rounds each unit and chooses its form after rounding; it cut them before ("12 min"
/// for 779 s, "59 min" for 3,590 s).
#[test]
fn a_span_rounds_and_chooses_its_form_after_rounding() {
    let s = |secs: u64| span(secs * 1_000_000);
    assert_eq!(s(45), "45 s");
    assert_eq!(span(59_600_000), "1 min");
    assert_eq!(s(779), "13 min");
    assert_eq!(s(3_590), "1 h 00 min");
    assert_eq!(s(7_470), "2 h 05 min");
    assert_eq!(s(86_369), "23 h 59 min");
    assert_eq!(s(86_370), "1 d 0 h");
    assert_eq!(s(273_600), "3 d 4 h");
    assert!(span(u64::MAX).ends_with(" h"));
}
