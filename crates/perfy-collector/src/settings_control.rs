//! The history size and the recording switch of a running host (#87, #88; DEC-183 to DEC-185; plan step S6 of
//! docs/design/review-notes/history-and-recording-plan-2026-11-08.md): the state behind the pipe's `Settings`,
//! `SetRetention` and `SetRecording` requests (ipc.md §6.2-§6.4).
//!
//! - State: the settings read at start ([`crate::settings_file::load`]; a rejected file gives RS-4's defaults with
//!   the reason, a file kept although the clock is behind it is logged) and every accepted change since. Changes
//!   are applied one at a time under one lock, which also covers every write of the settings file (the file is
//!   opened sharing reads only; its reads and writes never overlap, plan review §3.2). The settings in effect and
//!   the store requests a full queue refused each have a lock of their own, never held across a wait (S6-M1,
//!   S6-R2), so replies and the host loop's `set_frames_config` and [`Control::retry_pending`] never wait behind a
//!   change; no step of a change waits for room in the writer's queue (BC-2203): what a full queue refused is sent
//!   again by [`Control::retry_pending`].
//! - Who: only a configured reader SID ([`may_change`]); SYSTEM, LocalService, NetworkService and Administrators
//!   never, even if listed. The pipe session checks this and the per-SID quota before calling [`Control`].
//! - A change is first written to the settings file; a failed write changes nothing and is answered with the error
//!   (never silent). Then it is applied and stored as a store event with the caller's SID (kinds 9 and 10), and
//!   logged.
//! - Stop recording ([`Control::set_recording`] with `false`): the stop event is queued, the runtime is held
//!   (`RuntimeEvent::Hold`: the pending frames are stored and flushed, no provider is called), the store is flushed,
//!   and the parts that run outside the runtime stop (plan review §3.1): the broker client's subscription
//!   ([`RecordingSwitch`]; the broker then idles its helpers, RS-3), the agents (`Shutdown{RecordingStopped}`
//!   through [`AgentHub::set_recording_stopped`]) and the frame-timing capture (the PresentMon child and its ETW
//!   session: no target, and the classifier names none while stopped). Start: the same in reverse; the runtime's
//!   Release makes the providers restart their deltas.
//! - History size ([`Control::set_retention`]): the grace of a shortening is computed here, from this host's clock
//!   (`not_before` = the change time plus [`GRACE_US`]), never from a pipe value, with
//!   `perfy_store::retention::grace_after_change`; it is stored in the settings file before the writer thread
//!   takes the new policy (`FrameSender::set_policy`), so a restart within the grace keeps it (the store starts
//!   from [`crate::settings_file::Settings::grace`]). A choice that keeps at least what the grace keeps (Undo)
//!   cancels it.
//! - Replies ([`Control::reply`]): the stored choice, the pending deletion until its daily run, the recording
//!   state, the reason the file was rejected (redacted and cut to the reply's 256 bytes at a character boundary,
//!   plan review §3.2; cleared by the next successful write) and the measured history profile.
//!
//! Nothing here panics on a file, pipe or store value (AGENTS.md §15).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::agent_hub::AgentHub;
use crate::settings_file::{self, LastChange, Loaded, PendingGrace, Recording, Settings};
use perfy_collect::frametiming::supervisor::FrameTiming;
use perfy_collect::provider::RuntimeEvent;
use perfy_collect::runtime::RuntimeEvents;
use perfy_model::log::{Level, Logger};
use perfy_model::retention::Choice;
use perfy_model::sanitize::{self, Redaction};
use perfy_model::time::{Clock, Timestamp};
use perfy_store::event::Event;
use perfy_store::retention;
use perfy_store::writer_thread::{FrameSender, QUEUE_FULL};
use perfy_wire::settings::{
    self as wire, MAX_SETTINGS_ERROR, MeasuredProfile, PendingChange, SettingsReply,
};
use perfy_wire::ui::ErrorCode;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A refused request: the error code and its detail.
pub type Refusal = (ErrorCode, String);

/// How long a shortening deletes nothing (RS-1): the first daily run at least this long after the change deletes.
pub const GRACE_US: i64 = 12 * 3_600_000_000;
/// How long a stop waits for the runtime to hold (its pending frames stored and flushed).
pub const HOLD_WAIT: Duration = Duration::from_secs(2);
/// How long a stop waits for the store's flush of the stop event.
pub const FLUSH_WAIT: Duration = Duration::from_millis(1_200);
/// How long a history size change waits for the writer thread to take the new policy (it may be in its daily
/// job: the command stays queued and is taken later; the settings file holds the change meanwhile).
pub const SET_POLICY_WAIT: Duration = Duration::from_secs(2);
/// How long a measured history profile is reused before it is read again.
pub const PROFILE_MAX_AGE: Duration = Duration::from_secs(600);

/// SIDs that never change the settings, even when configured as readers: SYSTEM, LocalService, NetworkService and
/// Administrators (ipc.md §6.2), the collector service's own account `NT SERVICE\Perfy`, and [`COLLECTOR_SID`],
/// the mark of the changes the collector records on its own (item 192).
const NEVER: [&str; 6] = [
    perfy_win::token::SYSTEM,
    "S-1-5-19",
    "S-1-5-20",
    perfy_win::token::ADMINISTRATORS,
    perfy_model::accounts::COLLECTOR_SERVICE_SID,
    COLLECTOR_SID,
];

/// Whether `sid` may change the settings: a configured reader, and none of the service accounts or groups of
/// [`NEVER`].
pub fn may_change(readers: &[String], sid: &str) -> bool {
    !NEVER.iter().any(|n| n.eq_ignore_ascii_case(sid))
        && readers.iter().any(|r| r.eq_ignore_ascii_case(sid))
}

/// The SID of a recording change the collector records on its own at start, with no caller
/// (`host::recording_record`, a rejected or missing settings file): the null SID, which no pipe caller has. A
/// console host runs as the reader itself, so its own SID would not tell the two apart.
pub const COLLECTOR_SID: &str = "S-1-0-0";

/// Whether a stored settings change was recorded by the collector on its own rather than asked for by a reader: a
/// SID that may never change the settings ([`NEVER`]), among them [`COLLECTOR_SID`] and the service's own account
/// `NT SERVICE\Perfy`, which the builds before item 189 stored for such a change (their `process_user_sid`).
pub fn recorded_by_collector(sid: &str) -> bool {
    NEVER.iter().any(|n| n.eq_ignore_ascii_case(sid))
}

/// The refusal of a change from a SID that may not make it ([`may_change`]).
pub fn not_allowed() -> Refusal {
    (
        ErrorCode::NotAllowed,
        "only the account Perfy was installed for may change the history and recording settings"
            .to_owned(),
    )
}

/// Whether recording is stopped from Settings, shared by the parts that run outside the runtime (#88): the broker
/// client holds no connection and the inventory thread reads nothing while it is set; a restart calls the hook of
/// [`RecordingSwitch::on_restart`] (the inventory snapshot taken at once, S6-INFO I5). Clones share the switch.
#[derive(Clone, Default)]
pub struct RecordingSwitch(Arc<SwitchInner>);

#[derive(Default)]
struct SwitchInner {
    stopped: AtomicBool,
    on_restart: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// Called at every change of the switch ([`RecordingSwitch::on_change`]).
    on_change: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
}

impl std::fmt::Debug for RecordingSwitch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordingSwitch")
            .field("stopped", &self.stopped())
            .finish_non_exhaustive()
    }
}

impl RecordingSwitch {
    /// A switch whose state is not known yet (S6-L1): stopped, so that the broker client makes no connection (and
    /// the broker starts no helper, no hardware read) before the host has read the settings file and applied it
    /// ([`apply_at_start`]; a replay host opens it). The service and the console host build their providers with
    /// it.
    pub fn until_known() -> RecordingSwitch {
        let switch = RecordingSwitch::default();
        switch.0.stopped.store(true, Ordering::Release);
        switch
    }

    pub fn stopped(&self) -> bool {
        self.0.stopped.load(Ordering::Acquire)
    }

    /// Sets the switch; a change calls the change hooks, and one from stopped to recording the restart hook.
    pub fn set_stopped(&self, stopped: bool) {
        let was = self.0.stopped.swap(stopped, Ordering::AcqRel);
        if was != stopped {
            for hook in lock(&self.0.on_change).iter() {
                hook();
            }
        }
        if was
            && !stopped
            && let Some(hook) = lock(&self.0.on_restart).as_ref()
        {
            hook();
        }
    }

    /// Calls `hook` at each change of the switch, in either direction, besides the hooks set before (it must not
    /// block: it runs on the thread that changes the switch). Item 255 (P-F03): the broker client's thread waits
    /// parked while recording is stopped and between two connection attempts, and its hook unparks it.
    pub fn on_change(&self, hook: Box<dyn Fn() + Send + Sync>) {
        lock(&self.0.on_change).push(hook);
    }

    /// Calls `hook` at each restart of recording (it must not block: it runs on the thread that restarts).
    pub fn on_restart(&self, hook: Box<dyn Fn() + Send + Sync>) {
        *lock(&self.0.on_restart) = Some(hook);
    }
}

/// What stops and starts with recording; `None` for a part the host does not run.
#[derive(Default)]
pub struct Parts {
    /// The writer thread: the policy, the change events and the flush.
    pub store: Option<FrameSender>,
    /// The runtime's lanes: `Hold` and `Release`.
    pub runtime: Option<RuntimeEvents>,
    /// The agents' registry.
    pub agents: Option<Arc<AgentHub>>,
    /// The PresentMon capture whose target the classifier names.
    pub frame_timing: Option<Arc<FrameTiming>>,
    /// The classifier's frame-timing switch (`[vendors] presentmon` and the recording state).
    pub frames_switch: Option<Arc<AtomicBool>>,
    /// The broker client's switch.
    pub switch: RecordingSwitch,
    /// Whether recording can be stopped: not in a replay, whose host ends when its trace is played.
    pub can_stop: bool,
}

/// Applies a stopped recording at start, before the pipe serves agents and before the broker client connects.
pub fn apply_at_start(settings: &Settings, switch: &RecordingSwitch, agents: Option<&AgentHub>) {
    let stopped = !settings.is_recording();
    switch.set_stopped(stopped);
    if let Some(hub) = agents {
        hub.set_recording_stopped(stopped);
    }
}

struct State {
    settings: Settings,
    /// Why the file read at start was rejected, as the reply carries it; cleared by the next successful write.
    error: Option<String>,
    /// Writes are validated as of the later of now and this time (a file kept although the clock is behind it).
    valid_as_of: Timestamp,
    /// `[vendors] presentmon` of the configuration: frame timing runs when it is on and recording is on.
    frames_config: bool,
    /// After a rejected or unreadable file (206b): the longer choice the store keeps until the next write
    /// ([`settings_file::Loaded::kept_after_rejection`]); the next change turns it into a grace.
    kept_after_rejection: Option<Choice>,
}

/// The settings of a running host.
pub struct Control {
    data_dir: PathBuf,
    clock: Arc<dyn Clock>,
    log: Arc<Logger>,
    redaction: Redaction,
    parts: Parts,
    /// Serializes the changes (and so every write of the settings file); held across a change's waits.
    change: Mutex<()>,
    /// The settings in effect; held only to read or replace them, never across a wait (S6-M1), so `Settings`
    /// replies and the host loop's `set_frames_config` never wait behind a change.
    state: Mutex<State>,
    /// What the writer's full queue refused, retried by [`Control::retry_pending`] (S6-M1).
    pending: Mutex<Pending>,
    profile: Mutex<Option<(Instant, MeasuredProfile)>>,
    reading_profile: AtomicBool,
}

/// The store requests a full writer queue refused: the change events in their order (S6-INFO I1: a lost stop or
/// start would leave the gap causes wrong until the next start), and the newest policy and the end of its grace.
#[derive(Default)]
struct Pending {
    events: std::collections::VecDeque<Event>,
    policy: Option<(perfy_store::jobs::JobPolicy, Timestamp)>,
}

/// The most change events kept for a retry (changes are rate-limited to 100 per caller and day); beyond it the
/// oldest is dropped and logged (the next start records the recording state again, `host::recording_record`, and
/// a history size longer than the defaults, `host::retention_record`).
pub const MAX_PENDING_EVENTS: usize = 256;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `text` redacted (data directory and profile paths) and made display-safe within `max` bytes, cut at a
/// character boundary; never empty.
pub fn bounded(text: &str, redaction: &Redaction, max: usize) -> String {
    let out = sanitize::redacted(text, redaction, max);
    if out.is_empty() {
        "the settings file was rejected".to_owned()
    } else {
        out
    }
}

/// The pending deletion of `settings` as the reply carries it: the grace of a shortening until its daily run.
pub fn pending(settings: &Settings, now: Timestamp) -> Option<PendingChange> {
    let g = settings.grace?;
    if g.kept.code() <= settings.retention.code() {
        return None;
    }
    let d = retention::pending_deletion(
        &settings_file::policy_for(g.kept),
        &settings_file::policy_for(settings.retention),
        g.not_before,
    );
    (now < d.at).then_some(PendingChange {
        kept: g.kept,
        not_before: g.not_before,
        at: d.at,
        raw_before: d.raw_before,
        minute_before: d.minute_before,
        history_before: d.history_before,
    })
}

/// The `Settings` reply of `settings` at `now`.
pub fn reply_of(
    settings: &Settings,
    error: Option<&str>,
    now: Timestamp,
    profile: MeasuredProfile,
) -> SettingsReply {
    SettingsReply {
        choice: settings.retention,
        pending: pending(settings, now),
        recording: match settings.recording {
            Recording::On => wire::Recording::On,
            Recording::Stopped { since } => wire::Recording::Stopped { since },
        },
        error: error.map(str::to_owned),
        profile,
    }
}

/// The measured history profile of the store at `db` as of `now` (`perfy_store::stats::history_profile`), with the
/// UTC days it is measured over (the most days of the raw, minute and hour tiers).
pub fn read_profile(db: &Path, now: Timestamp) -> Result<MeasuredProfile, Refusal> {
    let view = perfy_store::view::StoreView::open(db)
        .map_err(|e| crate::ipc::handlers::unavailable(db, e))?;
    let internal = |e: perfy_store::view::ViewError| (ErrorCode::Internal, e.to_string());
    let p = view.history_profile(now).map_err(internal)?;
    let e = view.efficiency().map_err(internal)?;
    let days = e.raw_ticks.days.max(e.l1.days).max(e.l2.days);
    Ok(MeasuredProfile {
        raw_bytes_per_day: wire::bytes_per_day(p.raw_bytes_per_day),
        minute_bytes_per_day: wire::bytes_per_day(p.minute_bytes_per_day),
        hour_bytes_per_day: wire::bytes_per_day(p.hour_bytes_per_day),
        rest_bytes_per_day: wire::bytes_per_day(p.rest_bytes_per_day),
        overhead_permille: wire::ratio_permille(p.overhead_ratio),
        recording_permille: wire::share_permille(p.recording_share),
        observed_days: u32::try_from(days).unwrap_or(u32::MAX),
    })
}

/// A profile read in flight ([`Control::begin_profile_read`]): ends when dropped, whether the read ran or not.
pub struct ProfileRead(Arc<Control>);

impl ProfileRead {
    /// Keeps the profile read for the next replies.
    pub fn done(&self, profile: MeasuredProfile) {
        *lock(&self.0.profile) = Some((Instant::now(), profile));
    }
}

impl Drop for ProfileRead {
    fn drop(&mut self) {
        self.0.reading_profile.store(false, Ordering::Release);
    }
}

impl Control {
    /// The control of a host whose settings file in `data_dir` gave `loaded`; `frames_config` is
    /// `[vendors] presentmon` of the configuration.
    pub fn new(
        data_dir: &Path,
        loaded: &Loaded,
        clock: Arc<dyn Clock>,
        log: Arc<Logger>,
        parts: Parts,
        frames_config: bool,
    ) -> Control {
        let redaction = Redaction::from_env(Some(data_dir));
        let error = loaded
            .rejected
            .as_deref()
            .map(|e| bounded(e, &redaction, MAX_SETTINGS_ERROR));
        let valid_as_of = loaded.valid_as_of(clock.now_utc());
        Control {
            data_dir: data_dir.to_path_buf(),
            clock,
            log,
            redaction,
            parts,
            change: Mutex::new(()),
            state: Mutex::new(State {
                settings: loaded.settings.clone(),
                error,
                valid_as_of,
                frames_config,
                kept_after_rejection: loaded.kept_after_rejection,
            }),
            pending: Mutex::new(Pending::default()),
            profile: Mutex::new(None),
            reading_profile: AtomicBool::new(false),
        }
    }

    /// Whether recording is stopped.
    #[cfg(test)]
    pub fn stopped(&self) -> bool {
        !lock(&self.state).settings.is_recording()
    }

    /// The settings in effect.
    #[cfg(test)]
    pub fn settings(&self) -> Settings {
        lock(&self.state).settings.clone()
    }

    /// The `Settings` reply now, with `profile`.
    pub fn reply(&self, profile: MeasuredProfile) -> SettingsReply {
        let now = self.clock.now_utc();
        let st = lock(&self.state);
        reply_of(&st.settings, st.error.as_deref(), now, profile)
    }

    /// The last profile read, if it is at most [`PROFILE_MAX_AGE`] old.
    pub fn fresh_profile(&self) -> Option<MeasuredProfile> {
        let last = *lock(&self.profile);
        last.filter(|(at, _)| at.elapsed() <= PROFILE_MAX_AGE)
            .map(|(_, p)| p)
    }

    /// The last profile read, however old.
    pub fn last_profile(&self) -> Option<MeasuredProfile> {
        let last = *lock(&self.profile);
        last.map(|(_, p)| p)
    }

    /// Starts a profile read, unless one is in flight: the read keeps its result with [`ProfileRead::done`].
    pub fn begin_profile_read(self: &Arc<Self>) -> Option<ProfileRead> {
        (!self.reading_profile.swap(true, Ordering::AcqRel)).then(|| ProfileRead(Arc::clone(self)))
    }

    /// `[vendors] presentmon` changed (a reload): frame timing follows it while recording is on.
    pub fn set_frames_config(&self, on: bool) {
        let mut st = lock(&self.state);
        st.frames_config = on;
        if let Some(switch) = &self.parts.frames_switch {
            switch.store(on && st.settings.is_recording(), Ordering::Release);
        }
    }

    /// Writes `next`, validated as of `as_of`; a failed write changes nothing and is logged and answered.
    fn save(&self, next: &Settings, as_of: Timestamp) -> Result<(), Refusal> {
        if let Err(e) = settings_file::write(&self.data_dir, next, as_of) {
            let text = bounded(&e, &self.redaction, sanitize::MAX_LOG_FIELD);
            self.log.event(
                Level::Error,
                "settings",
                &format!("a settings change was not saved, nothing changed: {text}"),
                &[],
            );
            return Err((
                ErrorCode::Unavailable,
                format!("the change was not saved, nothing changed: {e}"),
            ));
        }
        Ok(())
    }

    /// Makes `next` the settings in effect (after it was saved).
    fn adopt(&self, next: Settings) {
        let mut st = lock(&self.state);
        st.settings = next;
        st.error = None;
        st.kept_after_rejection = None;
    }

    /// The settings after a change by `sid` at `now`: the last change set (dated as of the later of now and the
    /// state's `valid_as_of`, so that a file kept although the clock is behind it is still kept after a restart
    /// with the clock as far behind), a grace whose daily run has passed dropped. After a rejected file, what the
    /// store keeps beyond the defaults ([`State::kept_after_rejection`]) becomes the grace of a shortening ending
    /// 12 h from now (RS-1, 206b): the first saved file deletes nothing earlier than a shortening from that choice
    /// would, and Settings shows it as pending with Undo.
    fn changed(st: &State, sid: &str, now: Timestamp) -> Settings {
        let current = &st.settings;
        let mut next = current.clone();
        next.grace = next
            .grace
            .filter(|g| now < retention::first_run_at_or_after(g.not_before));
        if let Some(kept) = st.kept_after_rejection
            && next.grace.is_none()
        {
            next.grace = Some(PendingGrace {
                kept,
                not_before: Timestamp::from_micros(now.micros().saturating_add(GRACE_US)),
            });
        }
        next.last_change = Some(LastChange {
            at: now.max(st.valid_as_of),
            sid: sid.to_owned(),
        });
        next
    }

    /// Queues a change event without waiting for room in the writer's queue: after the events still pending, and
    /// kept for [`Control::retry_pending`] while the queue is full.
    fn event(&self, event: Event) {
        if self.parts.store.is_none() {
            return;
        }
        let mut pending = lock(&self.pending);
        if pending.events.len() >= MAX_PENDING_EVENTS {
            pending.events.pop_front();
            self.log.error(
                "settings",
                "a settings change event was dropped: the writer's queue stayed full",
            );
        }
        pending.events.push_back(event);
        self.send_events(&mut pending, false);
    }

    /// Sends the pending events in order until the queue is full; with `flush`, then queues a flush (not waited
    /// for) so that they are committed while recording is held (no stage row comes then).
    fn send_events(&self, pending: &mut Pending, flush: bool) {
        let Some(store) = &self.parts.store else {
            return;
        };
        let mut sent = false;
        while let Some(event) = pending.events.pop_front() {
            match store.try_event(event.clone()) {
                Ok(()) => sent = true,
                Err(e) if e == QUEUE_FULL => {
                    pending.events.push_front(event);
                    break;
                }
                Err(e) => {
                    self.log
                        .error("settings", &format!("the change event was not stored: {e}"));
                    pending.events.clear();
                }
            }
        }
        if sent && flush {
            let _ = store.try_flush(Duration::ZERO);
        }
    }

    /// Hands the writer the policy `policy` effective from `not_before` without waiting for room in its queue
    /// (BC-2203): a full queue keeps it for [`Control::retry_pending`] (the settings file holds it too, for a
    /// restart). Returns the writer's grace when it answered within `wait`.
    fn send_policy(
        &self,
        policy: perfy_store::jobs::JobPolicy,
        not_before: Timestamp,
        wait: Duration,
    ) -> Result<Option<retention::Grace>, String> {
        let Some(store) = &self.parts.store else {
            return Err("no store".to_owned());
        };
        // S6-R2: `pending` is never held across the wait (the host loop takes it on every pass); an older refused
        // policy is dropped first, and changes stay ordered by the `change` lock.
        lock(&self.pending).policy = None;
        let sent = store.try_set_policy(policy, not_before, wait);
        if let Err(e) = &sent
            && e.as_str() == QUEUE_FULL
        {
            lock(&self.pending).policy = Some((policy, not_before));
        }
        sent
    }

    /// Sends again what a full writer queue refused (the host loop calls it on every pass): the change events, then
    /// a flush, and the newest history size policy. Never waits for room in the queue or for an answer, and never
    /// waits behind a change: no change holds `pending` across a wait (S6-R2).
    pub fn retry_pending(&self) {
        let Some(store) = &self.parts.store else {
            return;
        };
        let mut pending = lock(&self.pending);
        self.send_events(&mut pending, true);
        if let Some((policy, not_before)) = pending.policy {
            // Queued (its answer is not awaited) or the writer has stopped: either way no longer kept.
            match store.try_set_policy(policy, not_before, Duration::ZERO) {
                Err(e) if e == QUEUE_FULL => {}
                _ => pending.policy = None,
            }
        }
    }

    /// Stops (`on` false) or restarts recording for the reader `sid`. Nothing changes when the state is already
    /// the one asked for.
    pub fn set_recording(&self, sid: &str, on: bool) -> Result<(), Refusal> {
        let _change = lock(&self.change);
        let (next, now, as_of) = {
            let st = lock(&self.state);
            if st.settings.is_recording() == on {
                return Ok(());
            }
            if !self.parts.can_stop {
                return Err((
                    ErrorCode::BadRequest,
                    "a replay cannot stop or restart recording".to_owned(),
                ));
            }
            let now = self.clock.now_utc();
            let mut next = Control::changed(&st, sid, now);
            next.recording = if on {
                Recording::On
            } else {
                Recording::Stopped { since: now }
            };
            (next, now, now.max(st.valid_as_of))
        };
        // 206b: the first file saved after a rejected one holds the defaults with the grace of what the store kept
        // (`changed`); the writer takes the same policy, so it computes that grace too and deletes nothing before
        // it ends. 208 (BC-2932): the store records that change of the history size (from the kept choice to the
        // defaults), so a rejection during the grace keeps the kept choice again.
        let after_rejection = lock(&self.state)
            .kept_after_rejection
            .zip(next.grace)
            .map(|(kept, g)| (kept, next.retention, g.not_before));
        self.save(&next, as_of)?;
        self.adopt(next);
        if let Some((kept, retention, not_before)) = after_rejection {
            if self.parts.store.is_some()
                && let Err(e) = self.send_policy(
                    settings_file::policy_for(retention),
                    not_before,
                    SET_POLICY_WAIT,
                )
            {
                self.log.warn(
                    "settings",
                    &format!(
                        "the writer did not take the default history size yet ({e}); it is sent again, and the \
                         settings file holds it for the next start"
                    ),
                );
            }
            self.event(Event::RetentionChange {
                ts: now,
                old: kept.code(),
                new: retention.code(),
                sid: sid.to_owned(),
            });
        }
        let event = Event::RecordingChange {
            ts: now,
            on,
            sid: sid.to_owned(),
        };
        if on {
            self.start_parts(event);
        } else {
            self.stop_parts(event);
        }
        self.log.event(
            Level::Info,
            "settings",
            if on {
                "recording restarted from Settings"
            } else {
                "recording stopped from Settings"
            },
            &[("sid", sid)],
        );
        Ok(())
    }

    /// The stop in order: the event (committed by the Hold's flush), the runtime held, the store flushed, then
    /// the parts outside the runtime. No step waits for room in the writer's queue (BC-2203).
    fn stop_parts(&self, event: Event) {
        self.event(event);
        if let Some(rt) = &self.parts.runtime
            && !rt.send_and_wait(RuntimeEvent::Hold, HOLD_WAIT)
        {
            self.log.warn(
                "settings",
                "the runtime did not confirm the hold in time; it holds when it reads it",
            );
        }
        if let Some(store) = &self.parts.store
            && let Err(e) = store.try_flush(FLUSH_WAIT)
        {
            self.log
                .warn("settings", &format!("the flush after the stop failed: {e}"));
        }
        self.parts.switch.set_stopped(true);
        if let Some(hub) = &self.parts.agents {
            hub.set_recording_stopped(true);
        }
        if let Some(switch) = &self.parts.frames_switch {
            switch.store(false, Ordering::Release);
        }
        if let Some(timing) = &self.parts.frame_timing {
            timing.set_target_because(None, "recording is stopped in Settings");
        }
    }

    /// The start in the reverse order of [`Control::stop_parts`]; the event is committed with the next frames.
    fn start_parts(&self, event: Event) {
        if let Some(switch) = &self.parts.frames_switch {
            let st = lock(&self.state);
            switch.store(
                st.frames_config && st.settings.is_recording(),
                Ordering::Release,
            );
        }
        if let Some(hub) = &self.parts.agents {
            hub.set_recording_stopped(false);
        }
        self.parts.switch.set_stopped(false);
        self.event(event);
        if let Some(rt) = &self.parts.runtime {
            rt.send(RuntimeEvent::Release);
        }
    }

    /// Changes how much history is kept for the reader `sid` (#87). A shortening waits its grace (RS-1); a choice
    /// that keeps at least what the grace keeps cancels it. Nothing changes when `choice` is the current one.
    pub fn set_retention(&self, sid: &str, choice: Choice) -> Result<(), Refusal> {
        // DEC-198: the retired 2 years is taken as the listed choice that keeps at least as much.
        let choice = choice.listed_equivalent();
        let _change = lock(&self.change);
        let now = self.clock.now_utc();
        let not_before = Timestamp::from_micros(now.micros().saturating_add(GRACE_US));
        let new_policy = settings_file::policy_for(choice);
        let (old, grace, kept, next, as_of) = {
            let st = lock(&self.state);
            let old = st.settings.retention;
            if old == choice {
                return Ok(());
            }
            // The grace in effect: the file's (one whose run has passed changes nothing), or after a rejected file
            // what the store keeps beyond the defaults (206b), as the writer computes it from its own policy.
            let mut next = Control::changed(&st, sid, now);
            let grace = retention::grace_after_change(
                &settings_file::policy_for(old),
                next.grace.map(PendingGrace::to_grace).as_ref(),
                &new_policy,
                not_before,
                now,
            );
            let kept = match &grace {
                None => None,
                Some(g) => Some(PendingGrace::from_grace(g).ok_or_else(|| {
                    (
                        ErrorCode::Internal,
                        "the grace of this change is not a history size; nothing changed"
                            .to_owned(),
                    )
                })?),
            };
            next.retention = choice;
            next.grace = kept;
            // 208 (BC-2932): the change is recorded from what the store kept, not from the defaults the reply
            // showed after a rejected file, so a rejection during its grace keeps that choice again.
            let recorded_old = st.kept_after_rejection.unwrap_or(old);
            (recorded_old, grace, kept, next, now.max(st.valid_as_of))
        };
        self.save(&next, as_of)?;
        self.adopt(next);
        if self.parts.store.is_some() {
            match self.send_policy(new_policy, not_before, SET_POLICY_WAIT) {
                Ok(taken) if taken == grace => {}
                Ok(taken) => self.log.warn(
                    "settings",
                    &format!(
                        "the writer computed another grace ({taken:?}) than the settings file holds ({grace:?}); \
                         the file's applies after a restart"
                    ),
                ),
                Err(e) => self.log.warn(
                    "settings",
                    &format!(
                        "the writer did not take the new history size yet ({e}); it is sent again, and the \
                         settings file holds it for the next start"
                    ),
                ),
            }
        }
        self.event(Event::RetentionChange {
            ts: now,
            old: old.code(),
            new: choice.code(),
            sid: sid.to_owned(),
        });
        self.log.event(
            Level::Info,
            "settings",
            &format!(
                "history size changed from Settings: {} to {}{}",
                old.code(),
                choice.code(),
                kept.map_or_else(String::new, |g| format!(
                    "; nothing is deleted before the daily run after {}",
                    crate::format::utc(g.not_before)
                ))
            ),
            &[("sid", sid)],
        );
        Ok(())
    }
}

#[cfg(test)]
#[path = "settings_control_tests.rs"]
mod tests;
