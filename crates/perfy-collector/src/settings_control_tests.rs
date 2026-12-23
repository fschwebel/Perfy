//! Tests of the host's settings (#87, #88, plan step S6): the reader rule, a stop and a start with every part that
//! follows them, a failed write that changes nothing, the grace of a shortening kept across a restart and computed
//! from the host's clock, Undo, the reply's error text (redacted, within 256 bytes), a clock behind the file, and a
//! replay that cannot be stopped. The store is a real writer thread; the files are real.

// The module's lints do not apply to its tests (arithmetic on constant times).
#![allow(clippy::arithmetic_side_effects)]

use super::*;
use crate::settings_file::{FILE_NAME, NEW_FILE_NAME, load};
use perfy_model::time::ManualClock;
use perfy_store::db::{Access, open};
use perfy_store::view::StoreView;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_store::writer_thread::{self, ThreadConfig, WriterHandle};
use perfy_testkit::TestDir;
use perfy_wire::ui::{Reply, ServerMessage};

/// 2026-11-08T10:00:00Z.
const NOW: Timestamp = Timestamp::from_secs(1_794_132_000);
const HOUR_US: i64 = 3_600_000_000;
const DAY_US: i64 = 24 * HOUR_US;
const READER: &str = "S-1-5-21-1-2-3-1001";

/// Fields drop in order: the store and everything that holds its sender, then the directory (BC-3079).
struct Harness {
    store: Option<WriterHandle>,
    hub: Arc<AgentHub>,
    switch: RecordingSwitch,
    frames: Arc<AtomicBool>,
    control: Arc<Control>,
    dir: TestDir,
}

impl Harness {
    fn data(&self) -> &Path {
        self.dir.path()
    }

    /// The store's events, after the writer thread committed what it holds.
    fn events(&mut self) -> Vec<Event> {
        if let Some(store) = self.store.take() {
            store.shutdown().expect("shutdown");
        }
        let view = StoreView::open(&self.data().join("perfy.db")).expect("view");
        view.events(
            Timestamp::from_micros(NOW.micros() - DAY_US),
            Timestamp::from_micros(NOW.micros() + DAY_US),
        )
        .expect("events")
    }
}

fn harness_with(label: &str, prepare: impl FnOnce(&Path), can_stop: bool) -> Harness {
    harness_kept(label, prepare, can_stop, None)
}

/// [`harness_with`] whose host found that the store keeps `kept` after a rejected file (206b): the writer thread
/// runs with that choice's policy, as the host starts it.
fn harness_kept(
    label: &str,
    prepare: impl FnOnce(&Path),
    can_stop: bool,
    kept: Option<Choice>,
) -> Harness {
    let dir = TestDir::new(label);
    prepare(dir.path());
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(NOW));
    let writer = Writer::resume(
        open(&dir.join("perfy.db"), Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&writer);
    let mut loaded = load(dir.path(), NOW);
    loaded.kept_after_rejection = kept;
    let mut config = ThreadConfig::new(Arc::clone(&clock));
    if let Some(k) = kept {
        config.jobs = settings_file::policy_for(k);
    }
    let store = writer_thread::spawn(writer, config).expect("thread");
    let hub = Arc::new(AgentHub::new(crate::agent_hub::DEFAULT_CONFIGURE));
    let switch = RecordingSwitch::default();
    let frames = Arc::new(AtomicBool::new(true));
    apply_at_start(&loaded.settings, &switch, Some(&hub));
    let control = Arc::new(Control::new(
        dir.path(),
        &loaded,
        clock,
        crate::logging::null(),
        Parts {
            store: Some(store.sender()),
            runtime: None,
            agents: Some(Arc::clone(&hub)),
            frame_timing: None,
            frames_switch: Some(Arc::clone(&frames)),
            switch: switch.clone(),
            can_stop,
        },
        true,
    ));
    Harness {
        dir,
        store: Some(store),
        hub,
        switch,
        frames,
        control,
    }
}

fn harness(label: &str) -> Harness {
    harness_with(label, |_| {}, true)
}

fn file_settings(h: &Harness, at: Timestamp) -> Settings {
    let loaded = load(h.data(), at);
    assert_eq!(loaded.rejected, None);
    loaded.settings
}

// ---- Who may change the settings

#[test]
fn only_a_configured_reader_may_change_the_settings() {
    let readers = vec![READER.to_owned()];
    assert!(may_change(&readers, READER));
    assert!(may_change(&readers, &READER.to_lowercase()));
    assert!(!may_change(&readers, "S-1-5-21-1-2-3-1002"));
    assert!(!may_change(&[], READER));
}

#[test]
fn system_and_administrators_never_change_the_settings_even_as_readers() {
    let listed: Vec<String> = NEVER.iter().map(|s| (*s).to_owned()).collect();
    for sid in NEVER {
        assert!(!may_change(&listed, sid), "{sid}");
    }
    assert_eq!(not_allowed().0, ErrorCode::NotAllowed);
}

/// Item 192 (I1, L1): the collector's own marks never change the settings, even when listed as readers: the null
/// SID it stores for its own records and its service account `NT SERVICE\Perfy`; both read as recorded by the
/// collector, a reader's SID does not.
#[test]
fn the_collectors_own_sids_never_change_the_settings_and_mark_its_records() {
    let own = [COLLECTOR_SID, perfy_model::accounts::COLLECTOR_SERVICE_SID];
    let listed: Vec<String> = own.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(
        (
            own.map(|sid| may_change(&listed, sid)),
            own.map(recorded_by_collector),
            recorded_by_collector(READER)
        ),
        ([false, false], [true, true], false)
    );
}

// ---- Stop and start

#[test]
fn a_stop_is_saved_with_the_hosts_time_and_the_callers_sid() {
    let h = harness("control-stop-file");
    h.control.set_recording(READER, false).expect("stop");
    let s = file_settings(&h, NOW);
    assert_eq!(
        (s.recording, s.last_change.map(|c| (c.at, c.sid))),
        (
            Recording::Stopped { since: NOW },
            Some((NOW, READER.to_owned()))
        )
    );
}

#[test]
fn a_stop_ends_the_broker_subscription_the_agents_and_frame_timing() {
    let h = harness("control-stop-parts");
    h.control.set_recording(READER, false).expect("stop");
    assert_eq!(
        (
            h.switch.stopped(),
            h.hub.recording_stopped(),
            h.frames.load(Ordering::Acquire)
        ),
        (true, true, false)
    );
}

#[test]
fn a_stop_and_a_start_are_stored_as_events_with_the_callers_sid() {
    let mut h = harness("control-events");
    h.control.set_recording(READER, false).expect("stop");
    h.control.set_recording(READER, true).expect("start");
    let changes: Vec<Event> = h
        .events()
        .into_iter()
        .filter(|e| matches!(e, Event::RecordingChange { .. }))
        .collect();
    assert_eq!(
        changes,
        [false, true].map(|on| Event::RecordingChange {
            ts: NOW,
            on,
            sid: READER.to_owned()
        })
    );
}

#[test]
fn a_start_restores_every_part_and_frame_timing_from_the_configuration() {
    let h = harness("control-start-parts");
    h.control.set_recording(READER, false).expect("stop");
    h.control.set_recording(READER, true).expect("start");
    assert_eq!(
        (
            h.switch.stopped(),
            h.hub.recording_stopped(),
            h.frames.load(Ordering::Acquire),
            h.control.stopped()
        ),
        (false, false, true, false)
    );
}

#[test]
fn frame_timing_stays_off_while_stopped_whatever_the_configuration() {
    let h = harness("control-frames-config");
    h.control.set_recording(READER, false).expect("stop");
    h.control.set_frames_config(true);
    assert!(!h.frames.load(Ordering::Acquire), "on while stopped");
    h.control.set_frames_config(false);
    h.control.set_recording(READER, true).expect("start");
    assert!(
        !h.frames.load(Ordering::Acquire),
        "the configuration turned it off"
    );
}

#[test]
fn a_repeated_stop_changes_nothing_and_stores_no_second_event() {
    let mut h = harness("control-stop-twice");
    h.control.set_recording(READER, false).expect("stop");
    h.control
        .set_recording("S-1-5-21-1-2-3-1003", false)
        .expect("stop again");
    let stops = h
        .events()
        .into_iter()
        .filter(|e| matches!(e, Event::RecordingChange { .. }))
        .count();
    assert_eq!(stops, 1);
}

#[test]
fn a_host_started_stopped_holds_its_parts_from_the_start() {
    let h = harness_with(
        "control-start-stopped",
        |dir| {
            let s = Settings {
                recording: Recording::Stopped {
                    since: Timestamp::from_micros(NOW.micros() - HOUR_US),
                },
                ..Settings::default()
            };
            settings_file::write(dir, &s, NOW).expect("write");
        },
        true,
    );
    assert_eq!(
        (
            h.switch.stopped(),
            h.hub.recording_stopped(),
            h.control.stopped()
        ),
        (true, true, true)
    );
}

#[test]
fn a_replay_cannot_stop_recording() {
    let h = harness_with("control-replay", |_| {}, false);
    let e = h.control.set_recording(READER, false).expect_err("refused");
    assert_eq!(e.0, ErrorCode::BadRequest);
    assert!(!h.switch.stopped());
}

// ---- A failed write changes nothing

/// A folder with content in place of `settings.toml.new` cannot be removed, so every write fails.
fn blocked(dir: &Path) {
    std::fs::create_dir(dir.join(NEW_FILE_NAME)).expect("folder");
    std::fs::write(dir.join(NEW_FILE_NAME).join("x"), "x").expect("content");
}

#[test]
fn a_stop_whose_write_fails_is_refused_and_changes_nothing() {
    let mut h = harness_with("control-failed-stop", blocked, true);
    let e = h.control.set_recording(READER, false).expect_err("refused");
    assert_eq!(e.0, ErrorCode::Unavailable);
    assert_eq!(
        (
            h.control.stopped(),
            h.switch.stopped(),
            h.hub.recording_stopped(),
            h.frames.load(Ordering::Acquire),
            h.data().join(FILE_NAME).exists()
        ),
        (false, false, false, true, false)
    );
    assert!(
        !h.events()
            .iter()
            .any(|e| matches!(e, Event::RecordingChange { .. })),
        "no event for a change that was not saved"
    );
}

#[test]
fn a_shortening_whose_write_fails_is_refused_and_keeps_the_history() {
    let mut h = harness_with("control-failed-shortening", blocked, true);
    let e = h
        .control
        .set_retention(READER, Choice::OneDay)
        .expect_err("refused");
    assert_eq!(e.0, ErrorCode::Unavailable);
    assert_eq!(h.control.settings(), Settings::default());
    assert!(
        !h.events()
            .iter()
            .any(|e| matches!(e, Event::RetentionChange { .. }))
    );
}

// ---- A stalled writer (BC-2203)

/// S6-M1 (BC-2203): with the writer's queue full (a writer in a long daily job), a stop and a history size change
/// return without waiting for room in the queue, and the policy the queue refused is sent once it has room.
#[test]
fn changes_never_wait_for_a_full_writer_queue() {
    let dir = TestDir::new("control-full-queue");
    let (sender, queue) = writer_thread::unread(1);
    sender
        .try_event(Event::Suspend { ts: NOW })
        .expect("the queue is filled");
    let control = Arc::new(Control::new(
        dir.path(),
        &load(dir.path(), NOW),
        Arc::new(ManualClock::new(NOW)),
        crate::logging::null(),
        Parts {
            store: Some(sender),
            can_stop: true,
            ..Parts::default()
        },
        true,
    ));
    let (done_tx, done) = std::sync::mpsc::channel();
    let changing = Arc::clone(&control);
    std::thread::spawn(move || {
        let stop = changing.set_recording(READER, false);
        let shorten = changing.set_retention(READER, Choice::OneWeek);
        let _ = done_tx.send((stop, shorten));
    });
    let answered = done
        .recv_timeout(Duration::from_secs(10))
        .expect("the changes return while the queue is full");
    let still_full = queue.drain();
    control.retry_pending();
    assert_eq!(
        (answered, still_full, queue.drain(), control.stopped()),
        ((Ok(()), Ok(())), 1, 1, true)
    );
}

/// S6-R2: the host loop's `retry_pending` does not wait behind a history size change that waits for the writer's
/// answer (a writer that has just entered its daily job: room in the queue, no answer for up to 2 s).
#[test]
fn retry_pending_never_waits_behind_a_change_waiting_for_the_writer() {
    let dir = TestDir::new("control-retry-no-wait");
    let (sender, queue) = writer_thread::unread(4);
    let control = Arc::new(Control::new(
        dir.path(),
        &load(dir.path(), NOW),
        Arc::new(ManualClock::new(NOW)),
        crate::logging::null(),
        Parts {
            store: Some(sender),
            can_stop: true,
            ..Parts::default()
        },
        true,
    ));
    let changing = Arc::clone(&control);
    let change = std::thread::spawn(move || changing.set_retention(READER, Choice::OneWeek));
    // The change has written the file and waits for the writer's answer to its policy, which the writer has taken
    // and does not answer (R477-F9: taken from the queue, instead of a fixed sleep that assumed it was sent).
    let held = queue
        .take_unanswered(Duration::from_secs(10))
        .expect("the change sends its policy");
    let started = std::time::Instant::now();
    control.retry_pending();
    let waited = started.elapsed();
    let changed = change.join().expect("the change thread");
    drop((held, queue));
    assert_eq!(changed, Ok(()));
    // A wait behind the change would last until its 2 s wait for the answer ends.
    assert!(waited < Duration::from_secs(1), "waited {waited:?}");
}

/// S6-INFO I1: a stop event that a full writer queue refused is kept and sent again, with a flush that commits it
/// while recording is held, so the gap causes do not wait for the next start.
#[test]
fn a_change_event_refused_by_a_full_queue_is_sent_again() {
    let dir = TestDir::new("control-event-retry");
    let (sender, queue) = writer_thread::unread(4);
    for _ in 0..4 {
        sender
            .try_event(Event::Suspend { ts: NOW })
            .expect("the queue is filled");
    }
    let control = Control::new(
        dir.path(),
        &load(dir.path(), NOW),
        Arc::new(ManualClock::new(NOW)),
        crate::logging::null(),
        Parts {
            store: Some(sender),
            can_stop: true,
            ..Parts::default()
        },
        true,
    );
    control.set_recording(READER, false).expect("stop");
    let fillers = queue.drain();
    control.retry_pending();
    let retried = queue.drain();
    control.retry_pending();
    assert_eq!((fillers, retried, queue.drain()), (4, 2, 0));
}

/// S6-INFO I5: a restart of recording calls the restart hook (the inventory snapshot) once; a repeated start or a
/// stop does not.
#[test]
fn a_restart_of_recording_calls_the_restart_hook_once() {
    let switch = RecordingSwitch::until_known();
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counted = Arc::clone(&calls);
    switch.on_restart(Box::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    switch.set_stopped(false);
    switch.set_stopped(false);
    let once = calls.load(Ordering::SeqCst);
    switch.set_stopped(true);
    switch.set_stopped(false);
    assert_eq!((once, calls.load(Ordering::SeqCst)), (1, 2));
}

// ---- History size and its grace

#[test]
fn a_shortening_waits_12_hours_from_the_hosts_clock() {
    let h = harness("control-grace");
    h.control
        .set_retention(READER, Choice::OneDay)
        .expect("shorten");
    let s = file_settings(&h, NOW);
    assert_eq!(
        (s.retention, s.grace),
        (
            Choice::OneDay,
            Some(PendingGrace {
                kept: Choice::KeepSummaries,
                not_before: Timestamp::from_micros(NOW.micros() + GRACE_US),
            })
        )
    );
}

/// Plan review §3.1 (Medium): a restart within the grace keeps it: the settings file gives the store the grace
/// back, and the reply still shows what will be deleted and when.
#[test]
fn a_restart_within_the_grace_keeps_it() {
    let h = harness("control-grace-restart");
    h.control
        .set_retention(READER, Choice::OneWeek)
        .expect("shorten");
    let later = Timestamp::from_micros(NOW.micros() + 2 * HOUR_US);
    let restarted = load(h.data(), later);
    let grace = restarted
        .settings
        .grace()
        .expect("a grace after the restart");
    assert_eq!(
        (
            grace.kept,
            grace.not_before,
            grace.holds_at(later),
            pending(&restarted.settings, later).map(|p| p.kept)
        ),
        (
            settings_file::policy_for(Choice::KeepSummaries),
            Timestamp::from_micros(NOW.micros() + GRACE_US),
            true,
            Some(Choice::KeepSummaries)
        )
    );
}

#[test]
fn a_change_back_to_the_kept_choice_cancels_the_grace() {
    let h = harness("control-undo");
    h.control
        .set_retention(READER, Choice::OneMonth)
        .expect("shorten");
    h.control
        .set_retention(READER, Choice::KeepSummaries)
        .expect("undo");
    let s = file_settings(&h, NOW);
    assert_eq!(
        (
            s.retention,
            s.grace,
            h.control.reply(MeasuredProfile::default()).pending
        ),
        (Choice::KeepSummaries, None, None)
    );
}

#[test]
fn a_shortening_is_stored_as_an_event_with_both_choices() {
    let mut h = harness("control-retention-event");
    h.control
        .set_retention(READER, Choice::OneYear)
        .expect("shorten");
    let changes: Vec<Event> = h
        .events()
        .into_iter()
        .filter(|e| matches!(e, Event::RetentionChange { .. }))
        .collect();
    assert_eq!(
        changes,
        [Event::RetentionChange {
            ts: NOW,
            old: Choice::KeepSummaries.code(),
            new: Choice::OneYear.code(),
            sid: READER.to_owned()
        }]
    );
}

#[test]
fn the_reply_shows_the_pending_deletion_until_its_daily_run() {
    let s = Settings {
        retention: Choice::OneDay,
        grace: Some(PendingGrace {
            kept: Choice::KeepSummaries,
            not_before: Timestamp::from_micros(NOW.micros() + GRACE_US),
        }),
        ..Settings::default()
    };
    let p = pending(&s, NOW).expect("pending");
    assert!(p.not_before <= p.at, "{p:?}");
    let after = Timestamp::from_micros(p.at.micros() + 1);
    assert_eq!(
        (
            p.kept,
            p.raw_before.is_some(),
            pending(&s, after),
            reply_of(&s, None, NOW, MeasuredProfile::default()).pending
        ),
        (Choice::KeepSummaries, true, None, Some(p))
    );
}

// ---- The reply's error text

/// Plan review §3.2 (Low): a rejection message holds the file path and may exceed the reply's 256 bytes: it is
/// redacted and cut at a character boundary, and the reply encodes.
#[test]
fn a_long_rejection_is_redacted_and_fits_the_reply() {
    let dir = TestDir::new("control-long-error");
    let long = format!(
        "{}: \u{e9}{} refused",
        dir.path().join(FILE_NAME).display(),
        "\u{20ac}".repeat(200)
    );
    let loaded = Loaded {
        settings: Settings::default(),
        rejected: Some(long),
        clock_behind: None,
        leftover: settings_file::Leftover::None,
        kept_after_rejection: None,
    };
    let control = Control::new(
        dir.path(),
        &loaded,
        Arc::new(ManualClock::new(NOW)),
        crate::logging::null(),
        Parts::default(),
        true,
    );
    let reply = control.reply(MeasuredProfile::default());
    let error = reply.error.clone().expect("an error");
    let data = dir.path().display().to_string();
    assert!(error.len() <= MAX_SETTINGS_ERROR, "{} bytes", error.len());
    assert!(!error.contains(&data), "{error}");
    assert!(error.starts_with(sanitize::DATA_DIR_MARK), "{error}");
    let message = ServerMessage::Reply {
        req_id: 1,
        reply: Reply::Settings(Box::new(reply)),
    };
    assert!(message.to_payload().is_ok());
}

#[test]
fn a_saved_change_clears_the_rejection() {
    let h = harness_with(
        "control-clear-error",
        |dir| std::fs::write(dir.join(FILE_NAME), "garbage").expect("write"),
        true,
    );
    assert!(h.control.reply(MeasuredProfile::default()).error.is_some());
    h.control
        .set_retention(READER, Choice::OneYear)
        .expect("change");
    assert_eq!(h.control.reply(MeasuredProfile::default()).error, None);
}

fn garbage(dir: &Path) {
    std::fs::write(dir.join(FILE_NAME), "garbage").expect("write");
}

/// 206b: after a rejected file whose store kept Keep everything, a shortening keeps everything during its grace,
/// as the writer computes it from its own policy, and Settings shows the pending deletion from Keep everything.
#[test]
fn after_a_rejected_file_a_shortening_keeps_what_the_store_kept_during_its_grace() {
    let h = harness_kept(
        "control-rejected-shorten",
        garbage,
        true,
        Some(Choice::KeepEverything),
    );
    assert_eq!(
        h.control.reply(MeasuredProfile::default()).pending,
        None,
        "nothing pending before a change"
    );
    h.control
        .set_retention(READER, Choice::OneYear)
        .expect("change");
    let stored = file_settings(&h, NOW);
    let not_before = Timestamp::from_micros(NOW.micros() + 12 * HOUR_US);
    assert_eq!(
        (stored.retention, stored.grace),
        (
            Choice::OneYear,
            Some(PendingGrace {
                kept: Choice::KeepEverything,
                not_before
            })
        )
    );
    let reply = h.control.reply(MeasuredProfile::default());
    let pending = reply.pending.expect("pending");
    assert_eq!(pending.kept, Choice::KeepEverything);
    assert!(pending.raw_before.is_some() && pending.minute_before.is_some());
}

/// 206b: after such a rejection a recording change saves the defaults with the grace of what the store kept, so
/// a restart deletes nothing before it ends; Undo (Keep everything) ends it without a grace.
#[test]
fn after_a_rejected_file_a_recording_change_saves_the_grace_of_what_the_store_kept() {
    let h = harness_kept(
        "control-rejected-recording",
        garbage,
        true,
        Some(Choice::KeepEverything),
    );
    h.control.set_recording(READER, false).expect("stop");
    let stored = file_settings(&h, NOW);
    assert_eq!(
        (stored.retention, stored.grace.map(|g| g.kept)),
        (Choice::KeepSummaries, Some(Choice::KeepEverything))
    );
    assert_eq!(
        h.control
            .reply(MeasuredProfile::default())
            .pending
            .map(|p| p.kept),
        Some(Choice::KeepEverything)
    );
    h.control
        .set_retention(READER, Choice::KeepEverything)
        .expect("undo");
    let stored = file_settings(&h, NOW);
    assert_eq!(
        (stored.retention, stored.grace),
        (Choice::KeepEverything, None)
    );
}

/// The history changes the store recorded, then what the host keeps when the settings file is rejected again an
/// hour later (`host::kept_after_rejection`, reading the same store).
fn changes_then_kept_after_a_second_rejection(h: &mut Harness) -> (Vec<Event>, Option<Choice>) {
    let changes = h
        .events()
        .into_iter()
        .filter(|e| matches!(e, Event::RetentionChange { .. }))
        .collect();
    garbage(h.data());
    let later = Timestamp::from_micros(NOW.micros() + HOUR_US);
    let loaded = load(h.data(), later);
    assert!(loaded.rejected.is_some(), "the file is rejected again");
    let writer = Writer::resume(
        open(&h.data().join("perfy.db"), Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    crate::analytics::tests::no_flush(&writer);
    let kept = crate::host::kept_after_rejection(
        &writer,
        loaded.settings.retention,
        later,
        &crate::logging::null(),
    );
    (changes, kept)
}

/// 208 (L-2): after a rejected file whose store kept Keep everything, the first history change is recorded from
/// Keep everything (not from the defaults the reply showed), so a second rejection during its grace keeps
/// everything again. Before the fix it recorded Keep summaries to 1 year and the second rejection kept the defaults.
#[test]
fn after_a_rejected_file_the_first_history_change_records_the_kept_choice() {
    let mut h = harness_kept(
        "control-rejected-record",
        garbage,
        true,
        Some(Choice::KeepEverything),
    );
    h.control
        .set_retention(READER, Choice::OneYear)
        .expect("change");
    assert_eq!(
        changes_then_kept_after_a_second_rejection(&mut h),
        (
            vec![Event::RetentionChange {
                ts: NOW,
                old: Choice::KeepEverything.code(),
                new: Choice::OneYear.code(),
                sid: READER.to_owned(),
            }],
            Some(Choice::KeepEverything)
        )
    );
}

/// 208 (L-2): after such a rejection a recording change opens the grace of Keep everything and records it as a
/// history change to the defaults, so a second rejection during the grace keeps everything again. Before the fix
/// nothing was recorded and the second rejection kept the defaults.
#[test]
fn after_a_rejected_file_a_recording_change_records_the_grace_it_opens() {
    let mut h = harness_kept(
        "control-rejected-record-stop",
        garbage,
        true,
        Some(Choice::KeepEverything),
    );
    h.control.set_recording(READER, false).expect("stop");
    assert_eq!(
        changes_then_kept_after_a_second_rejection(&mut h),
        (
            vec![Event::RetentionChange {
                ts: NOW,
                old: Choice::KeepEverything.code(),
                new: Choice::KeepSummaries.code(),
                sid: READER.to_owned(),
            }],
            Some(Choice::KeepEverything)
        )
    );
}

/// 206b: without a longer stored choice a rejection changes nothing: a change saves no grace of its own.
#[test]
fn after_a_rejected_file_without_a_longer_stored_choice_a_change_has_no_grace() {
    let h = harness_kept("control-rejected-none", garbage, true, None);
    h.control.set_recording(READER, false).expect("stop");
    assert_eq!(file_settings(&h, NOW).grace, None);
}

// ---- A clock behind the file

/// Plan review §3.2 (Info): a clock more than a day behind the stored stop keeps the stop (RS-4's defaults would
/// turn recording on) and the next change is still saved.
#[test]
fn a_clock_behind_the_file_keeps_the_stop_and_changes_are_still_saved() {
    let ahead = Timestamp::from_micros(NOW.micros() + 3 * DAY_US);
    let h = harness_with(
        "control-clock-behind",
        |dir| {
            let s = Settings {
                recording: Recording::Stopped { since: ahead },
                last_change: Some(LastChange {
                    at: ahead,
                    sid: READER.to_owned(),
                }),
                ..Settings::default()
            };
            settings_file::write(dir, &s, ahead).expect("write");
        },
        true,
    );
    assert!(h.control.stopped(), "the stop is kept");
    h.control
        .set_retention(READER, Choice::OneYear)
        .expect("a change is saved");
    // A restart with the clock still as far behind keeps the file, with the change.
    let restarted = load(h.data(), NOW);
    assert_eq!(
        (
            restarted.rejected,
            restarted.clock_behind.is_some(),
            restarted.settings.retention,
            restarted.settings.is_recording()
        ),
        (None, true, Choice::OneYear, false)
    );
}
