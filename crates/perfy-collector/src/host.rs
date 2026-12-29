//! The development console host (architecture.md §5): `perfy-collector --console --data-dir <dir>`.
//!
//! Non-elevated, in the user's session. It opens or creates the database (read-write), resumes the
//! writer (replaying the stage rows of an earlier run), registers the providers' series, starts the writer
//! thread ([`crate::store_thread`]) and the runtime ([`crate::runtime`], the integration point), prints a
//! status line every interval, and stops cleanly on request: the runtime stops first, then the writer
//! commits what is pending. Stop requests come from the caller (Ctrl+C and the other console events
//! through `perfy_win::console`, the line `q` on standard input) or from `--duration-s`.
//!
//! Lifecycle test commands arrive on standard input (architecture.md §5, testing.md): `suspend` (the runtime
//! flushes and stops ticking; acknowledged within 1.5 s), `resume` (providers re-baseline, ticks re-align),
//! `preshutdown` (the stop path, as the service runs it at system shutdown) and `session-change` (no
//! session-dependent provider before the agent, M3). They are never exposed on a pipe; under the SCM the
//! service's controls send the same commands ([`crate::service`], [`run_with`] on the service layout). `reload` reads `<data-dir>\config.toml` again ([`crate::config_file`]), as SERVICE_CONTROL_PARAMCHANGE
//! does for the service: a changed configuration reaches the runtime as `ConfigChanged`, a rejected file keeps
//! the previous configuration and sets the `ConfigError` status of the pipe's `Status` reply.
//!
//! With `--pipe <name>` the host serves the UI pipe ([`crate::ipc`]) from before the runtime starts until the
//! stop begins: a name that is already taken stops the host before anything runs ("pipe in use"), and a
//! squatter that takes the name's instances while it runs stops the host with an error naming its PID. The stop
//! (BC-67) sets the pipe's stop flag, stops the runtime, flushes the store, and only then waits at most
//! [`Layout::stop_wait`] for the pipe's connections and queries: a client that reads slowly cannot delay the final
//! flush, and the service stops within its preshutdown time.
//!
//! With `--source replay:<trace>` ([`crate::replay`]) the providers, the lanes' clock and the store's clock come
//! from the trace, the data directory must hold no data at or after the trace start, and the host stops once the
//! trace is played ("replay finished"); a corrupt trace is an error after the frames before the bad record. At
//! maximum speed the writer thread runs its maintenance at start only (BC-2890, [`store_thread::Cadence::AtStart`]),
//! so that the replay stores the same data however long it takes. With
//! `--pipe` as well, the host keeps serving the pipe after the replay (the store and the live ring's backlog of
//! the replayed frames) until it is stopped or `--duration-s` ends; the online classifier's input then ends with
//! the trace's last second of the 1 s group, as at a stop (item 332: the last seconds are labelled, and the writer
//! commits them with the episodes and session they end, while the pipe is served).
//!
//! The online classifier ([`crate::analytics`], analytics.md §8) runs with the native source (console host and
//! service) and with replays, so a replayed trace exercises the online path; not with the synthetic source.
//!
//! Long unattended runs ([`crate::capture`], M2c): `--lossless` adds a rotating trace of every frame, `--until`,
//! `--min-free-gb` and `--lossless-max-gb` end the run (and keep a later start from running), and the console host
//! stops when `<data-dir>\stop` appears. Every host, the service too, holds `<data-dir>\perfy.lock` (R2-F02). A planned end (stop file, end time)
//! returns `Ok`; a guard (free space, size) returns an error after the clean stop.
//!
//! Not yet: the owner-only DACL of the data directory (the directory gets the user's default ACL).

use crate::capture::{self, CaptureArgs};
use crate::cli::ConsoleArgs;
use crate::config_file::{ConfigFile, Reload};
use crate::datadir;
use crate::exits;
use crate::format;
use crate::ipc::{HostView, IpcServer, Limits, PipeSpec, ring::LiveRing};
use crate::layout::{HostKind, Layout};
use crate::logging;
use crate::runtime;
use crate::store_thread::{self, STATUS_TIMEOUT};
use perfy_collect::assembler::ProviderStatus;
use perfy_collect::provider::Lane;
use perfy_collect::provider::{Provider, RuntimeEvent};
use perfy_collect::schedule::StdClock;
use perfy_model::log::{Level, Logger};
use perfy_model::status::SourceStatus;
use perfy_store::db::{self, Access};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_wire::ui::ServiceState;
use std::io::{BufRead, Write};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// How often a host whose stop is a flag it can only read looks at it ([`crate::layout::Layout::stop_poll`] of the
/// console host: Ctrl+C, a replay's end). Item 255 (P-F03): the host loop waits for a command or for the next
/// thing that is due, where it slept 50 ms between two turns (20 wake-ups a second); the service, whose stop is a
/// command, wakes for its deadlines only (the publication every [`PUBLISH_EVERY`]).
pub const STOP_POLL: Duration = Duration::from_millis(250);
/// The longest wait of the host loop when nothing is due sooner.
const WAIT_MAX: Duration = Duration::from_secs(5);
/// The shortest: a deadline that is already past is served by the next turn, never by a loop without a wait.
const WAIT_MIN: Duration = Duration::from_millis(10);

/// How long the host loop waits for a command at `now`: until the earliest of `due`, at most `stop_poll` when the
/// host has something it can only poll, within [`WAIT_MIN`] and [`WAIT_MAX`].
fn next_wait(now: Instant, due: &[Option<Instant>], stop_poll: Option<Duration>) -> Duration {
    let next = due
        .iter()
        .flatten()
        .min()
        .map_or(WAIT_MAX, |at| at.saturating_duration_since(now));
    next.min(stop_poll.unwrap_or(WAIT_MAX))
        .clamp(WAIT_MIN, WAIT_MAX)
}
/// How long `suspend` waits for the runtime's acknowledgement (its flush included).
const SUSPEND_WAIT: Duration = Duration::from_millis(1_500);
/// How often the provider statuses are published to the pipe server.
const PUBLISH_EVERY: Duration = Duration::from_millis(500);
/// How often the writer thread's error and disk-full state are checked for the log.
const STORE_CHECK_EVERY: Duration = Duration::from_secs(5);

/// A command line on standard input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostCommand {
    Stop,
    Suspend,
    Resume,
    Preshutdown,
    SessionChange,
    Reload,
}

/// Parses one line of standard input: `None` for an empty line, an error naming the commands otherwise.
pub fn parse_command(line: &str) -> Result<Option<HostCommand>, String> {
    Ok(Some(match line.trim() {
        "" => return Ok(None),
        "q" | "quit" | "stop" => HostCommand::Stop,
        "suspend" => HostCommand::Suspend,
        "resume" => HostCommand::Resume,
        "preshutdown" => HostCommand::Preshutdown,
        "session-change" => HostCommand::SessionChange,
        "reload" => HostCommand::Reload,
        other => {
            return Err(format!(
                "unknown command {other:?}; q stops the host, reload reads the configuration again (test \
                 commands: suspend, resume, preshutdown, session-change)"
            ));
        }
    }))
}

/// Writes one line, sanitized (provider and store text reach it); a closed standard output does not stop the
/// host.
fn say(out: &mut dyn Write, text: &str) {
    let line = perfy_model::sanitize::text(text, perfy_model::sanitize::MAX_LINE);
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// How long the stop path waits for the writer thread's last counters. The request is queued just before the
/// shutdown, which waits for the writer without a bound and is applied after it, so a wait longer than the status
/// line's [`STATUS_TIMEOUT`] does not make the stop longer: it keeps the counts of a writer that a loaded PC or a
/// last commit delays on the stop line (item 588's review, BC-3654).
const STOP_STATUS_WAIT: Duration = Duration::from_secs(60);

/// The stop line: the frames the writer thread accepted and rejected, or, when it did not give its counters, that
/// they are unknown and why (never 0 frames for counts that were not read).
fn stop_line(
    reason: &str,
    uptime_s: u64,
    last: Result<&perfy_store::writer_thread::WriterStatus, &str>,
    written: usize,
) -> String {
    let frames = match last {
        Ok(st) => format!(
            "{} frame(s) accepted, {} rejected",
            st.frames_accepted, st.frames_rejected
        ),
        Err(e) => format!("frame counts unknown ({e})"),
    };
    format!(
        "stopped ({reason}) after {}: {frames}; the final stage row holds {written} sample(s)",
        format::clock(uptime_s)
    )
}

/// Runs the console host until `should_stop` returns true, a stop command arrives on `commands` or the
/// duration ends (tests; `main` runs [`run_with`] on the console layout with its agent hub).
#[cfg(test)]
pub fn run(
    args: &ConsoleArgs,
    providers: Vec<Box<dyn Provider>>,
    should_stop: &dyn Fn() -> bool,
    commands: &mpsc::Receiver<HostCommand>,
    out: &mut dyn Write,
    log: &Arc<Logger>,
) -> Result<(), String> {
    run_with(
        &Layout::console(),
        args,
        providers,
        should_stop,
        commands,
        out,
        log,
    )
}

/// The stable code of a failed schema step at start (R2-F05), in the log record, the event log message and
/// `doctor`'s report.
pub const MIGRATE_FAILED: &str = "store-migrate-failed";

/// The stable code of a failed move of `perfy.v0.db` to `perfy.db` at start (FZ-6).
pub const RENAME_FAILED: &str = "store-rename-failed";

/// FZ-6: gives an existing development store (`perfy.v0.db`) its v1 name before anything opens the store
/// ([`datadir::adopt_legacy_store`]) and logs what it did. A failed move stops the start with a clear reason
/// and the store untouched under its old name, logged with the stable code [`RENAME_FAILED`] (to the event log
/// too) and recorded as an exit of cause [`exits::Cause::Rename`] (H4-02: its own cause, so that `doctor` names the
/// rename instead of a schema migration).
fn adopt_legacy_store(
    data_dir: &std::path::Path,
    db_path: &std::path::Path,
    log: &Logger,
) -> Result<(), String> {
    match datadir::adopt_legacy_store(data_dir, db_path) {
        Ok(datadir::Adoption::Nothing) => Ok(()),
        Ok(datadir::Adoption::Moved { leftovers }) => {
            log.info(
                "store",
                &format!(
                    "the store {} was renamed to {}",
                    datadir::LEGACY_DB_FILE,
                    datadir::DB_FILE
                ),
            );
            for note in leftovers {
                log.warn("store", &note);
            }
            Ok(())
        }
        Ok(datadir::Adoption::LeftInPlace) => {
            log.warn(
                "store",
                &format!(
                    "both {legacy} and {db} exist: {db} is used and {legacy} was left in place",
                    legacy = datadir::LEGACY_DB_FILE,
                    db = datadir::DB_FILE
                ),
            );
            Ok(())
        }
        Err(e) => {
            let text = format!("{RENAME_FAILED}: {e}");
            log.event(Level::Error, "store", &text, &[("code", RENAME_FAILED)]);
            if let Err(w) = exits::record(data_dir, exits::Cause::Rename, format::utc_now()) {
                log.warn("host", &w);
            }
            Err(text)
        }
    }
}

/// T4-F01, R2-F02: moves the store at `db_path` to this build's schema version when [`db::probe`] reports a Perfy
/// file of an older schema version that has a migration step ([`perfy_store::migrate`]), and logs what it did.
/// Only the schema steps run here (one short transaction each): every build decodes every older blob version,
/// so the writer rewrites the older blobs later, in its maintenance passes, within a budget per pass, and the
/// host serves at once. The caller holds the data directory's lock, so no other host or `perfy-collector
/// migrate` runs on it. Any other state (no file, a current or newer version, a foreign file, a version without
/// a step, a probe error) is left to [`db::open`], which refuses it with its own reason. A failed step stops
/// the start: the file keeps the steps committed before it (each in its own transaction), and the next start
/// continues.
///
/// R2-F05: a failed step is logged, to the event log too, with the stable code [`MIGRATE_FAILED`], and recorded
/// as an exit of cause [`exits::Cause::Migrate`] in the data directory, which `doctor` reports.
fn migrate_older_store(
    data_dir: &std::path::Path,
    db_path: &std::path::Path,
    log: &Logger,
) -> Result<(), String> {
    use perfy_store::migrate;
    if !db_path.exists() {
        return Ok(());
    }
    let Ok((app, version)) = db::probe(db_path) else {
        return Ok(());
    };
    if app != db::APPLICATION_ID
        || version >= db::SCHEMA_VERSION
        || migrate::schema_steps(version, db::SCHEMA_VERSION).is_err()
    {
        return Ok(());
    }
    let started = Instant::now();
    let done = migrate::migrate_schema(db_path).map_err(|e| {
        let text = format!(
            "{MIGRATE_FAILED}: cannot migrate the database from schema version {version}: {e}"
        );
        log.event(Level::Error, "store", &text, &[("code", MIGRATE_FAILED)]);
        if let Err(w) = exits::record(data_dir, exits::Cause::Migrate, format::utc_now()) {
            log.warn("host", &w);
        }
        text
    })?;
    log.info(
        "store",
        &format!(
            "database migrated from schema version {version} to {} in {:.2} s ({} schema step(s)); the \
             writer rewrites the older blobs in its maintenance passes",
            db::SCHEMA_VERSION,
            started.elapsed().as_secs_f64(),
            done.steps.len()
        ),
    );
    // BC-3976: a damaged quarantine does not stop the start; the log says what became of it.
    if let Some(damage) = &done.quarantine {
        log.warn("store", &format!("schema step to v3: {damage}"));
    }
    Ok(())
}

/// BC-2917: a start that fails after the pipe started stops the pipe in order before it returns `error`, as the
/// stop path does: a client already connected reads `Stopping`, the Advice worker is joined and one bounded wait
/// ([`crate::ipc::STOP_WAIT`]) covers the connections, the query pool and the worker. The drops of the server's
/// parts would release them too, but one after the other, each with its own wait.
fn stop_pipe_on_error(ipc: Option<IpcServer>, error: String) -> String {
    if let Some(ipc) = ipc {
        ipc.stop();
    }
    error
}

/// Runs a host on `layout` (the console host's or the service's, [`crate::layout`]): the same start, command
/// handling and stop path for both.
pub fn run_with(
    layout: &Layout,
    args: &ConsoleArgs,
    providers: Vec<Box<dyn Provider>>,
    should_stop: &dyn Fn() -> bool,
    commands: &mpsc::Receiver<HostCommand>,
    out: &mut dyn Write,
    log: &Arc<Logger>,
) -> Result<(), String> {
    let db_path = datadir::prepare(&args.data_dir, layout.data_mode)?;
    let console = layout.kind == HostKind::Console;
    // Every host (console or service, R2-F02) holds the lock until it returns, so `migrate` and a second host
    // refuse the data directory meanwhile; the stop file and the capture options are watched when the console
    // host runs or when any capture option is set.
    let _lock = capture::lock(&args.data_dir)?;
    let watch = console || args.capture != CaptureArgs::default();
    let run_log = match &args.capture.lossless {
        Some(_) => Some(capture::RunLog::open(&args.data_dir)?),
        None => None,
    };
    let started_utc = format::utc_now();
    if watch {
        let mut seen = capture::observe(&args.data_dir, &args.capture, started_utc, true);
        seen.stop_file &= console;
        if let Some(end) = capture::check(&args.capture, &seen) {
            let text = format!("not started: {}", end.describe(&args.data_dir));
            say(out, &text);
            if let Some(runs) = &run_log
                && let Err(e) = runs.append(
                    "refused",
                    started_utc,
                    &[("reason", end.reason().to_owned())],
                )
            {
                say(out, &e);
            }
            return if end.planned() { Ok(()) } else { Err(text) };
        }
    }
    let mut replay = match &args.source {
        crate::cli::Source::Replay(r) => Some(crate::replay::open(r)?),
        _ => None,
    };
    let providers = match &mut replay {
        Some(r) => r.take_providers(),
        None => providers,
    };
    let mut config =
        ConfigFile::load_with(&layout.config_path(&db_path), layout.config_access.clone());
    log.set_level(config.current().log.level);
    if let Some(hub) = &layout.agents {
        hub.set_configure(crate::agent_hub::configure_for(config.current()));
    }
    if let Err(e) = logging::attach_dir(log, &layout.log_dir(&db_path), layout.create_log_dir) {
        log.warn("host", &format!("{e}; the log stays on standard error"));
    }
    match config.error() {
        Some(_) => log.event(Level::Error, "config", &config.describe(), &[]),
        None => log.info("config", &config.describe()),
    }
    // T4-F01, R2-F02: an older store with a migration step is moved to this build's schema before the writer
    // opens it (the data directory's lock is held), so an upgraded host starts and serves; the writer rewrites
    // its older blobs later, in its maintenance passes.
    adopt_legacy_store(&args.data_dir, &db_path, log)?;
    migrate_older_store(&args.data_dir, &db_path, log)?;
    if let Some(r) = &replay {
        r.check_store(&db_path)?;
    }
    // #87, #88 (S6): the history size and the recording switch, before the pipe serves agents and before the
    // writer thread and the runtime start (a stopped recording starts held; the store keeps the file's history and
    // its grace). A replay is never held: it ends when its trace is played.
    let mut loaded = load_settings(&args.data_dir, log);
    let can_stop = replay.is_none();
    let start_held = can_stop && !loaded.settings.is_recording();
    if can_stop {
        crate::settings_control::apply_at_start(
            &loaded.settings,
            &layout.recording,
            layout.agents.as_deref(),
        );
    } else {
        // S6-L1: the switch starts not yet known (stopped); a replay never stops.
        layout.recording.set_stopped(false);
    }
    let conn = db::open(&db_path, Access::ReadWrite)
        .map_err(|e| format!("cannot open the database: {e}"))?;
    let mut writer = Writer::resume(conn, StagePolicy::default())
        .map_err(|e| format!("cannot resume the writer: {e}"))?;
    if let Some(left) = writer.stage_rows_left() {
        log.warn("store", &left);
    }
    // The pipe comes first: a taken name stops the host before the runtime or the writer thread runs.
    let pipe = layout
        .pipe
        .clone()
        .or_else(|| args.pipe.clone().map(PipeSpec::Console));
    let ring = pipe.as_ref().map(|_| LiveRing::default());
    let ipc = match (&pipe, &ring) {
        (Some(spec), Some(ring)) => Some(IpcServer::start_spec(
            spec,
            db_path.clone(),
            ring.clone(),
            Limits::default(),
            Arc::clone(log),
            layout.agents.clone(),
        )?),
        _ => None,
    };
    let provider_count = providers.len();
    let registered_at = replay.as_ref().map_or_else(
        format::utc_now,
        crate::replay::ReplayHost::registration_time,
    );
    let registration = match runtime::register(&mut writer, providers, registered_at) {
        Ok(r) => r,
        Err(e) => return Err(stop_pipe_on_error(ipc, e)),
    };
    let series = registration
        .providers()
        .iter()
        .map(|p| p.series.iter().flatten().count())
        .sum::<usize>();
    let mut remarks: Vec<String> = replay
        .as_ref()
        .map(crate::replay::ReplayHost::remarks)
        .unwrap_or_default();
    remarks.extend(registration.notes.iter().cloned());
    let lanes = usize::from(
        registration
            .providers()
            .iter()
            .any(|p| p.schedulable() && p.cadence.lane == Lane::Fast),
    ) + registration
        .providers()
        .iter()
        .filter(|p| p.schedulable() && p.cadence.lane == Lane::Slow)
        .count();
    remarks.extend(
        registration
            .providers()
            .iter()
            .filter(|p| !p.status.is_ok())
            .map(|p| format!("provider {} not started: {:?}", p.source, p.status)),
    );
    let record = args.record.clone().or_else(|| {
        args.capture
            .lossless
            .map(|l| capture::record_args(&args.data_dir, &l, started_utc))
    });
    let recorder = match &record {
        Some(r) => {
            let source = match &args.source {
                crate::cli::Source::Native => "native",
                crate::cli::Source::None => "none",
                crate::cli::Source::Synthetic => "synthetic",
                crate::cli::Source::Replay(_) => "replay",
            };
            let lossless = if args.capture.lossless.is_some() {
                ", lossless capture"
            } else {
                ""
            };
            let note = format!(
                "recorded by perfy-collector {}, source {source}{lossless}",
                perfy_model::build::version_text()
            );
            let header = crate::replay::record::header(&registration, note);
            match crate::replay::record::Recorder::create(r, &header) {
                Ok(recorder) => Some(recorder),
                Err(e) => return Err(stop_pipe_on_error(ipc, e)),
            }
        }
        None => None,
    };
    if let (Some(runs), Some(r)) = (&run_log, &record) {
        let exe = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|p| capture::file_sha256(&p));
        let trace = crate::replay::record::part_path(&r.path, 1);
        let fields = [
            ("pid", std::process::id().to_string()),
            ("version", perfy_model::build::version_text()),
            (
                "exe_sha256",
                exe.unwrap_or_else(|e| format!("unknown({e})")),
            ),
            (
                "until",
                args.capture
                    .until
                    .map_or_else(|| "-".to_owned(), format::utc),
            ),
            (
                "trace",
                trace
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            ),
        ];
        if let Err(e) = runs.append("start", started_utc, &fields) {
            log.warn("capture", &e);
        }
    }
    let store_clock: Arc<dyn perfy_model::time::Clock> = match &replay {
        Some(r) => r.clock(),
        None => Arc::new(StdClock::new()),
    };
    let inventory = args.source == crate::cli::Source::Native;
    // The online classifier runs on the native series (console host and service) and on replays (so replayed
    // traces exercise the online path); it registers its label series before the writer thread starts.
    // M8.15: the `[analytics]` app map; a reload changes it through this tap.
    let mut config_tap: Option<crate::analytics::ConfigTap> = None;
    // SG4-F13: `[vendors] presentmon`, read at start and on every reload.
    let mut frames_switch: Option<Arc<std::sync::atomic::AtomicBool>> = None;
    // RELABEL: the live labels the relabel pauses on; a DISK bottleneck counts on the disk of the store, by the last
    // stored inventory snapshot (none on a first start, when nothing is to be relabelled: any disk counts).
    let store_disk = perfy_store::inventory::latest(writer.connection())
        .ok()
        .flatten()
        .and_then(|s| crate::relabel_worker::store_disk_model(&s, &db_path));
    // Item 626's fourth review (BC-3861): the open rows the relabel counts start after the stored data the process
    // starts with, read here, before the writer thread takes the writer.
    let relabel_live = Arc::new(
        crate::relabel_worker::LiveLoad::new(store_disk)
            .with_floor(crate::relabel_worker::stored_floor(&writer)),
    );
    let analytics = match &args.source {
        crate::cli::Source::Native | crate::cli::Source::Replay(_) => {
            match crate::analytics::prepare(&mut writer, &registration, registered_at) {
                Ok(mut p) => {
                    config_tap = Some(p.set_classifier_config(
                        crate::analytics::classifier_config(&config.current().analytics),
                    ));
                    p.set_live_load(Arc::clone(&relabel_live));
                    // M8.11, M8.14: the foreground image comes from the active session's agent; the sink
                    // stores the foreground row with the second's process rows.
                    if let Some(hub) = &layout.agents {
                        let hub = Arc::clone(hub);
                        p.set_foreground(Arc::new(move || hub.foreground()));
                    }
                    // M8: the classifier names the PresentMon target, unless config.toml turns it off (also
                    // after a reload, SG4-F13).
                    if let Some(timing) = &layout.frame_timing {
                        p.set_frame_timing(Arc::clone(timing));
                        let on = frame_timing_on(config.current());
                        if !on {
                            remarks.push("frame timing disabled by config.toml ([vendors] presentmon = \"off\")".to_owned());
                        }
                        let switch = p.frame_timing_switch();
                        switch.store(on && !start_held, std::sync::atomic::Ordering::Release);
                        frames_switch = Some(switch);
                    }
                    Some(p)
                }
                Err(e) => {
                    log.warn("analytics", &format!("online classifier not started: {e}"));
                    None
                }
            }
        }
        crate::cli::Source::Synthetic | crate::cli::Source::None => None,
    };
    let classifying = analytics.is_some();
    // LUI-08: the agent's facts of the last stored snapshot are kept until the agent reports again.
    let inventory_seed = if inventory && layout.agents.is_some() {
        perfy_store::inventory::latest(writer.connection()).unwrap_or_else(|e| {
            log.warn("inventory", &format!("last snapshot not read: {e}"));
            None
        })
    } else {
        None
    };
    // G-01: the System-log source resumes where the store says it stopped; a state that does not read starts it
    // again from 30 days back (the store keeps an event read twice once).
    let system_log_state = layout.system_log.as_ref().map(|_| {
        perfy_store::system_event::reader_state(writer.connection()).unwrap_or_else(|e| {
            log.warn(
                crate::system_log::SOURCE,
                &format!("the System-log reader's position was not read: {e}"),
            );
            perfy_store::system_event::ReaderState::default()
        })
    });
    let note_clock = Arc::clone(&store_clock);
    // ADVICE-BG: inventory and settings changes ask the Advice worker for a new evaluation.
    let advice_trigger = ipc.as_ref().and_then(IpcServer::advice_trigger);
    // Item 254: so do the sessions and the episodes the classifier ends (the stored telemetry the Advice reads),
    // at most one evaluation per 10 minutes and only while a client asks for the advice.
    let mut analytics = analytics;
    if let (Some(p), Some(t)) = (analytics.as_mut(), &advice_trigger) {
        let t = t.clone();
        p.set_ended_listener(Arc::new(move |what| t.telemetry(what)));
    }
    // BC-2890: a replay at maximum speed runs the maintenance at start only (`store_thread::Cadence::AtStart`).
    let cadence = match &replay {
        Some(r) if r.at_max_speed() => store_thread::Cadence::AtStart,
        _ => store_thread::Cadence::Every(layout.maintenance_every),
    };
    // #88: the store's record of the recording state follows the settings file (its gap causes read it).
    let reconcile = if can_stop {
        recording_record(&writer, &loaded.settings, format::utc_now(), log)
    } else {
        None
    };
    // 206b (DEC-193): a rejected or unreadable file (not a missing one) keeps, until the settings are saved again,
    // at least what the history choice recorded in the store keeps; the reply still shows RS-4's defaults. 208: with
    // an accepted file, the store's record of the history choice is brought in line with it first.
    let retention_reconcile = if loaded.rejected.is_some() {
        loaded.kept_after_rejection =
            kept_after_rejection(&writer, loaded.settings.retention, format::utc_now(), log);
        None
    } else {
        retention_record(&writer, &loaded.settings, format::utc_now(), log)
    };
    let retention = store_thread::Retention {
        jobs: loaded.kept_after_rejection.map_or_else(
            || loaded.settings.policy(),
            crate::settings_file::policy_for,
        ),
        grace: loaded.settings.grace(),
    };
    // Item 258: the `Catalog` reply is kept while this writer's catalogue revision does not advance.
    let catalogue = writer.catalogue_revision();
    let store = match (layout.store_spawn)(writer, Arc::clone(&store_clock), cadence, retention) {
        Ok(store) => store,
        Err(e) => {
            return Err(stop_pipe_on_error(
                ipc,
                format!("cannot start the writer thread: {e}"),
            ));
        }
    };
    // BC-2203: never waits for room in the writer's queue; a drop is logged and the next start records it again.
    for (event, what) in [
        (retention_reconcile, "history size"),
        (reconcile, "recording state"),
    ] {
        if let Some(event) = event
            && let Err(e) = store.sender().try_event(event)
        {
            log.error(
                "settings",
                &format!("the {what} was not recorded in the store: {e}"),
            );
        }
    }
    // G-01: the System-log source stores its events through the writer from its first poll on.
    if let (Some(link), Some(state)) = (&layout.system_log, system_log_state) {
        link.attach(store.sender(), state);
    }
    if let Some(ipc) = &ipc {
        ipc.set_store(crate::ipc::StoreLink {
            sender: store.sender(),
            clock: Arc::clone(&note_clock),
            catalogue,
        });
        // LC-06: with native sources every evaluation of the advice as of now reads the volatile facts again.
        if inventory {
            ipc.set_refresh(crate::advice_refresh::make(
                crate::advice_refresh::live_read(),
                layout.agents.clone(),
                Some(store.sender()),
                note_clock,
                crate::advice_refresh::LIMITS,
                Arc::clone(log),
                layout.recording.clone(),
            ));
        }
    }
    let timebase = replay
        .as_ref()
        .map_or(runtime::Timebase::Live, crate::replay::ReplayHost::timebase);
    // SG4-F07: the classifier's refusal counters for the status line.
    let analytics_counters = analytics.as_ref().map(crate::analytics::Prepared::counters);
    let runtime::Started {
        runtime: rt,
        inventory: inventory_trigger,
        mut classifier_end,
    } = match runtime::start(
        registration,
        store.sender(),
        log,
        runtime::StartOptions {
            ring,
            inventory: inventory.then_some(layout.inventory_read),
            os_power: layout.os_power,
            timebase,
            recorder,
            analytics,
            agents: layout.agents.clone(),
            inventory_seed,
            held: start_held,
            recording: layout.recording.clone(),
            on_inventory: advice_trigger.clone().map(|t| {
                let watch = crate::ipc::advice_bg::InventoryWatch::new(t);
                Box::new(move |s: &perfy_model::inventory::Snapshot| watch.seen(s))
                    as runtime::InventoryListener
            }),
            // Item 502: the console host's resume notification wakes the Advice worker, as the `Resume` command
            // does below.
            on_resume: advice_trigger
                .clone()
                .map(|t| Box::new(move || t.resumed()) as runtime::ResumeListener),
        },
    )
    .and_then(|started| match &mut replay {
        Some(r) => r.start(lanes).map(|()| started),
        None => Ok(started),
    }) {
        Ok(started) => started,
        Err(e) => {
            if let Some(ipc) = ipc {
                ipc.stop();
            }
            let _ = store.shutdown();
            return Err(format!("cannot start the runtime: {e}"));
        }
    };
    // #87, #88 (S6): the pipe's settings requests change the history size and the recording switch from here on.
    let settings = Arc::new(crate::settings_control::Control::new(
        &args.data_dir,
        &loaded,
        Arc::clone(&store_clock),
        Arc::clone(log),
        crate::settings_control::Parts {
            store: Some(store.sender()),
            runtime: Some(rt.events()),
            agents: layout.agents.clone(),
            frame_timing: layout.frame_timing.clone(),
            frames_switch: frames_switch.clone(),
            switch: layout.recording.clone(),
            can_stop,
        },
        frame_timing_on(config.current()),
    ));
    if let Some(ipc) = &ipc {
        ipc.set_settings(Arc::clone(&settings));
    }
    say(
        out,
        &format!(
            "perfy-collector {} {}: data directory {}, {provider_count} provider(s), {series} series; \
             status every {} s; stop with Ctrl+C or q and Enter",
            perfy_model::build::version_text(),
            layout.kind.label(),
            args.data_dir.display(),
            args.interval_s
        ),
    );
    say(out, &config.describe());
    if start_held {
        let line = held_line(&loaded.settings);
        say(out, &line);
        log.info("settings", &line);
    }
    for remark in &remarks {
        say(out, remark);
        log.warn("provider", remark);
    }
    log.event(
        Level::Info,
        "host",
        &format!("{} started", layout.kind.label()),
        &[
            ("version", &perfy_model::build::version_text()),
            ("providers", &provider_count.to_string()),
            ("series", &series.to_string()),
        ],
    );
    if let Some(spec) = &pipe {
        say(out, &format!(r"pipe \\.\pipe\{}: listening", spec.name()));
    }
    // RELABEL (DEC-153): with the online classifier, the stored seconds of an older classifier version are labelled
    // again in the background; a thread that does not start leaves everything else running (AGENTS.md §15).
    let mut relabel = if classifying {
        let tap = config_tap.clone();
        let spawned = crate::relabel_worker::Worker::spawn(crate::relabel_worker::Options {
            db: db_path.clone(),
            sender: Arc::new(store.sender()),
            config: Arc::new(move || tap.as_ref().map(|t| t.get().1).unwrap_or_default()),
            live: Arc::clone(&relabel_live),
            on_battery: Arc::new(|| {
                perfy_win::power::on_battery()
                    .ok()
                    .flatten()
                    .unwrap_or(false)
            }),
            log: Arc::clone(log),
            budget: crate::relabel_worker::BUDGET,
            version: perfy_analyze::record::CLASSIFIER_VERSION,
            on_pass_end: advice_trigger
                .clone()
                .map(|t| Box::new(move || t.changed("relabel")) as Box<dyn Fn() + Send>),
            idle_wait: crate::relabel_worker::IDLE_WAIT,
            // The relabel does not read while an Advice evaluation or an Explain runs: their memory peaks do not add up.
            turns: ipc.as_ref().map(IpcServer::read_turns),
        });
        match spawned {
            Ok(w) => Some(w),
            Err(e) => {
                log.warn("relabel", &format!("the relabel did not start: {e}"));
                None
            }
        }
    } else {
        None
    };
    // `[vendors] presentmon` as last read, to log its changes (the switch itself follows the recording state too).
    let mut frames_config = frame_timing_on(config.current());
    let mut fatal = None;
    // The broken parts the host stays up without (R28-F02).
    let mut degraded: Vec<(exits::Cause, String)> = Vec::new();
    let mut replay_served = false;
    let mut next_publish = Instant::now();
    let mut store_watch = StoreWatch::default();
    let mut next_store_check = Instant::now() + STORE_CHECK_EVERY;
    let mut refusal_log = RefusalLog::default();
    let started = Instant::now();
    let interval = Duration::from_secs(args.interval_s);
    let deadline = args.duration_s.map(|d| started + Duration::from_secs(d));
    let mut next_status = started + interval;
    let mut next_watch = started + capture::STOP_FILE_EVERY;
    let mut next_space = started + capture::SPACE_EVERY;
    let mut capture_end = None;
    let events = rt.events();
    // The command that ended the wait of the previous turn (item 255).
    let mut woken: Option<HostCommand> = None;
    let reason = 'host: loop {
        if should_stop() {
            break "stop requested";
        }
        if !replay_served && replay.as_ref().is_some_and(crate::replay::ReplayHost::done) {
            if ipc.is_none() {
                break "replay finished";
            }
            say(
                out,
                "replay finished: the pipe is served until the host is stopped",
            );
            replay_served = true;
            // Item 332: no second follows the trace's last one, so the classifier's input ends there, as at a stop:
            // the last seconds are labelled, the open episodes and session end, and the writer commits them, while
            // the pipe is served.
            if let (Some(end), Some(last)) = (
                classifier_end.as_mut(),
                replay
                    .as_ref()
                    .and_then(|r| r.last_tick(crate::analytics::ANALYSED_GROUP)),
            ) {
                end.name(last);
            }
        }
        // Item 332: the classifier's queue takes the named end after the seconds queued before it; a full queue takes
        // it at a later turn (`EndTap::poll` keeps it), so that the host never waits for the classifier.
        if let Some(end) = classifier_end.as_mut() {
            end.poll();
        }
        // AGENTS.md §15: a host that can no longer sample or store exits with an error, so that the service
        // manager restarts it (its failure actions; sensors.md §14); after repeated exits for the same cause
        // within an hour it stays up degraded instead, with the failed part in its status (R28-F02).
        // A degraded part is tried again once the oldest exit for its cause leaves the hour: the host then exits
        // (recorded) and the service manager restarts it (R28b-F01, BC-682).
        let mut exit_for = None;
        for (cause, message) in broken(&rt, &store) {
            let now = format::utc_now();
            let already = degraded.iter().any(|(c, _)| *c == cause);
            match (exits::action(&args.data_dir, cause, now), already) {
                (exits::Action::StayUp, true) => {}
                (exits::Action::StayUp, false) => {
                    let text = format!(
                        "{message}; the host stays up degraded after {} exits for this cause within an hour",
                        exits::MAX_REPEATS
                    );
                    log.event(Level::Error, "host", &text, &[]);
                    degraded.push((cause, text));
                }
                (exits::Action::Exit, already) => {
                    let message = if already {
                        format!(
                            "{message}; the hour of degraded mode is over: the host exits to be restarted"
                        )
                    } else {
                        message
                    };
                    if let Err(e) = exits::record(&args.data_dir, cause, now) {
                        log.warn("host", &e);
                    }
                    log.event(Level::Error, "host", &message, &[]);
                    exit_for = Some(message);
                    break;
                }
            }
        }
        if let Some(message) = exit_for {
            fatal = Some(message);
            break "a part of the host stopped";
        }
        if let Some(ipc) = &ipc {
            if let Some(message) = ipc.fatal() {
                log.event(Level::Error, "ipc", &message, &[]);
                fatal = Some(message);
                break "pipe squatted";
            }
            if Instant::now() >= next_publish {
                ipc.set_host(HostView {
                    state: ServiceState::Running,
                    providers: published(rt.statuses(), rt.is_held())
                        .into_iter()
                        .chain(degraded.iter().map(|(c, d)| part_status(*c, d)))
                        .collect(),
                    config_error: config.error().is_some(),
                    last_stage_commit: store_watch.last_stage_commit,
                    analytics: analytics_counters.as_deref().map(health_analytics),
                    frame_timing: layout
                        .frame_timing
                        .as_ref()
                        .map(|t| health_frame_timing(&t.totals())),
                    disk_full: store_watch.disk_full,
                    store_error: store_watch.last_error.is_some(),
                });
                next_publish = Instant::now() + PUBLISH_EVERY;
            }
        }
        while let Some(command) = woken.take().or_else(|| commands.try_recv().ok()) {
            match command {
                HostCommand::Stop => break 'host "stop requested",
                HostCommand::Preshutdown => break 'host "preshutdown",
                HostCommand::Suspend => {
                    let done = events.send_and_wait(RuntimeEvent::Suspend, SUSPEND_WAIT);
                    if let Some(ack) = &layout.suspend_ack {
                        ack.ack();
                    }
                    // BC-129: the service writes `out` nowhere; a suspend without its flush is logged.
                    if !done {
                        log.warn("host", "suspend: not acknowledged within 1.5 s");
                    }
                    say(
                        out,
                        if done {
                            "suspend: flushed, sampling paused until resume"
                        } else {
                            "suspend: not acknowledged within 1.5 s"
                        },
                    );
                }
                HostCommand::Resume => {
                    events.send(RuntimeEvent::Resume);
                    // Item 462: the service learns of a resume only through this command (sensors.md §12: an
                    // inventory snapshot at resume); the console host's own notification requests one as well.
                    if let Some(trigger) = &inventory_trigger {
                        trigger.request();
                    }
                    // Item 502: the Advice worker's timed wait did not count the sleep; what fell due during it (the
                    // facts reading, a fallback, a retry) runs now rather than up to 10 minutes later.
                    if let Some(t) = &advice_trigger {
                        t.resumed();
                    }
                    say(out, "resume: providers re-baseline, sampling restarts");
                }
                HostCommand::SessionChange => say(
                    out,
                    &format!(
                        "session-change: {}",
                        layout.agents.as_ref().map_or_else(
                            || "no agent hub".to_owned(),
                            |hub| match hub.active_identity() {
                                Some(a) => format!("the console session's agent is PID {}", a.pid),
                                None => "no agent in the console session".to_owned(),
                            }
                        )
                    ),
                ),
                HostCommand::Reload => match config.reload() {
                    Reload::Changed { .. } => {
                        log.set_level(config.current().log.level);
                        if let Some(tap) = &config_tap {
                            tap.set(crate::analytics::classifier_config(
                                &config.current().analytics,
                            ));
                        }
                        if let Some(hub) = &layout.agents {
                            hub.set_configure(crate::agent_hub::configure_for(config.current()));
                        }
                        if frames_switch.is_some() {
                            // #88: frame timing stays off while recording is stopped, whatever the file says.
                            let on = frame_timing_on(config.current());
                            if std::mem::replace(&mut frames_config, on) != on {
                                settings.set_frames_config(on);
                                log.info(
                                    "presentmon",
                                    if on {
                                        "frame timing turned on by config.toml"
                                    } else {
                                        "frame timing turned off by config.toml ([vendors] presentmon = \"off\")"
                                    },
                                );
                            }
                        }
                        events.send(RuntimeEvent::ConfigChanged);
                        if let Some(t) = &advice_trigger {
                            t.changed("settings change");
                        }
                        log.info("config", &format!("reloaded: {}", config.describe()));
                        say(out, &format!("reload: changed; {}", config.describe()));
                    }
                    Reload::Unchanged => say(out, "reload: configuration unchanged"),
                    Reload::Rejected(e) => {
                        let text =
                            format!("reload: rejected, the previous configuration stays: {e}");
                        log.event(Level::Error, "config", &text, &[]);
                        say(out, &text);
                    }
                },
            }
        }
        let now = Instant::now();
        if deadline.is_some_and(|d| now >= d) {
            break "duration reached";
        }
        if watch && now >= next_watch {
            let space = now >= next_space;
            if space {
                next_space = now + capture::SPACE_EVERY;
            }
            let mut seen =
                capture::observe(&args.data_dir, &args.capture, format::utc_now(), space);
            seen.stop_file &= console;
            if let Some(end) = capture::check(&args.capture, &seen) {
                let reason = end.reason();
                capture_end = Some(end);
                break reason;
            }
            next_watch = now + capture::STOP_FILE_EVERY;
        }
        if now >= next_store_check {
            if let Ok(st) = store.status(STATUS_TIMEOUT) {
                // Item 254: the daily job compacts and deletes what the Advice reads; item 301: the repair of the
                // stored Ryzen Master records flags samples it reads (the SoC voltage, Tctl).
                let changes = store_watch.check(&st, log);
                if let Some(t) = &advice_trigger {
                    for reason in changes.reasons() {
                        t.telemetry(reason);
                    }
                }
            }
            next_store_check = now + STORE_CHECK_EVERY;
        }
        // S6-M1: what a full writer queue refused to a settings change is sent again.
        settings.retry_pending();
        // SG4-F05, SG4-F07: the capture's notes (a session stop that failed) reach the log at once.
        if let Some(timing) = &layout.frame_timing {
            crate::frametiming::log_notes(timing, log);
        }
        // R2-F01: the refusal counters reach the log too (the service's status line goes nowhere), when they
        // changed and at most once per REFUSAL_LOG_EVERY.
        if refusal_log.is_due(now) {
            let summary = refusal_summary(
                analytics_counters.as_deref(),
                layout.frame_timing.as_ref().map(|t| t.totals()),
            );
            if let Some(line) = refusal_log.changed(summary, now) {
                log.info("host", &line);
            }
        }
        if now >= next_status {
            // Whole seconds are enough for a status line.
            let utc = format::utc_now();
            let utc = perfy_model::time::Timestamp::from_secs(utc.micros().div_euclid(1_000_000));
            let line = match store.status(STATUS_TIMEOUT) {
                Ok(st) => store_thread::status_line(&st, utc, started.elapsed().as_secs()),
                Err(e) => format!("{} {e}", format::utc(utc)),
            };
            let clients = ipc.as_ref().map_or_else(String::new, |i| {
                format!(" | pipe {} client(s)", i.connections())
            });
            let refusals = refusal_summary(
                analytics_counters.as_deref(),
                layout.frame_timing.as_ref().map(|t| t.totals()),
            );
            say(
                out,
                &format!(
                    "{line}{}{clients}{refusals}{}",
                    provider_summary(&published(rt.statuses(), rt.is_held())),
                    relabel.as_ref().map_or_else(String::new, |r| {
                        crate::relabel_worker::status_text(&r.status())
                    })
                ),
            );
            next_status = (next_status + interval).max(now);
        }
        // Item 255 (P-F03): the turn ends with a wait for a command, at most until the next thing is due (the
        // publication for the pipe, the store check, the status line, the end of the run, the capture's watch)
        // and, on a host whose stop is a flag, until its next look at it. A command ends the wait at once and is
        // handled by the next turn; before, every turn slept 50 ms and a command waited for the sleep to end.
        let wait = next_wait(
            Instant::now(),
            &[
                ipc.as_ref().map(|_| next_publish),
                Some(next_store_check),
                Some(next_status),
                deadline,
                watch.then_some(next_watch),
            ],
            layout.stop_poll,
        );
        match commands.recv_timeout(wait) {
            Ok(command) => woken = Some(command),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // No sender is left (standard input was closed): no command can come any more, and the wait still
            // paces the loop.
            Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(wait),
        }
    };
    // The flush comes first: the pipe's sessions only see the stop flag here, and are waited for (bounded) after
    // the store is shut down.
    if let Some(ipc) = &ipc {
        ipc.begin_stop();
    }
    let replayed = replay.map(crate::replay::ReplayHost::finish);
    let mut stopped = rt.stop();
    if let Ok(s) = &mut stopped {
        s.sink.stop_online();
    }
    // The relabel ends between two steps (a commit under way is answered by the writer first).
    if let Some(r) = &mut relabel
        && !r.stop_within(crate::relabel_worker::STOP_WAIT)
    {
        log.warn(
            "relabel",
            "the relabel thread did not end in time; the writer's stop ends it",
        );
    }
    let last = store.status(STOP_STATUS_WAIT);
    // A writer that has stopped already does not keep the rest of the stop path from running.
    let written = match store.shutdown() {
        Ok(report) => report.written,
        Err(e) => {
            log.event(Level::Error, "store", &e, &[]);
            fatal = fatal.or(Some(e));
            0
        }
    };
    say(
        out,
        &stop_line(
            reason,
            started.elapsed().as_secs(),
            last.as_ref().map_err(String::as_str),
            written,
        ),
    );
    if let Ok(st) = &last {
        let _ = store_watch.check(st, log);
    }
    if let Some(ipc) = ipc {
        let left = ipc.stop_within(layout.stop_wait);
        if left > 0 {
            log.warn(
                "ipc",
                &format!(
                    "{left} pipe connection, query, Advice, inventory reading or totals scan thread(s) still \
                     running {} ms after the stop; not waited for",
                    layout.stop_wait.as_millis()
                ),
            );
        }
    }
    match &replayed {
        Some(Ok(line)) => {
            say(out, line);
            log.info("replay", line);
        }
        Some(Err(e)) => say(out, e),
        None => {}
    }
    log.event(
        Level::Info,
        "host",
        &format!("{} stopped ({reason})", layout.kind.label()),
        &[
            ("written", &written.to_string()),
            // BC-129: the stop line on `out` is not written by the service.
            (
                "frames_accepted",
                &last.as_ref().map_or(0, |s| s.frames_accepted).to_string(),
            ),
            (
                "frames_rejected",
                &last.as_ref().map_or(0, |s| s.frames_rejected).to_string(),
            ),
        ],
    );
    let recorded = stopped
        .as_mut()
        .ok()
        .and_then(|s| s.sink.finish_recording());
    match &recorded {
        Some(Ok(line)) => {
            say(out, line);
            log.info("record", line);
        }
        Some(Err(e)) => say(out, e),
        None => {}
    }
    if let Some(end) = &capture_end {
        let text = end.describe(&args.data_dir);
        say(out, &text);
        if end.planned() {
            log.info("capture", &text);
        } else {
            log.event(Level::Error, "capture", &text, &[]);
            fatal = fatal.or(Some(text));
        }
    }
    if let Some(runs) = &run_log {
        let fields = [
            ("reason", reason.to_owned()),
            ("uptime_s", started.elapsed().as_secs().to_string()),
            (
                "data_bytes",
                capture::data_bytes(&args.data_dir).to_string(),
            ),
        ];
        if let Err(e) = runs.append("stop", format::utc_now(), &fields) {
            log.warn("capture", &e);
        }
    }
    match stopped {
        Ok(s) => {
            for p in s.statuses.iter().filter(|p| !p.status.is_ok()) {
                let line = format!("provider {}: {:?}", p.source, p.status);
                log.warn("provider", &line);
                say(out, &line);
            }
            match (fatal, replayed, recorded) {
                (Some(e), _, _) | (None, Some(Err(e)), _) | (None, _, Some(Err(e))) => Err(e),
                _ => Ok(()),
            }
        }
        Err(e) => Err(format!("the runtime did not stop cleanly: {e}")),
    }
}

/// Why the host can no longer work, if so: its runtime's supervisor has ended, more provider threads hung than
/// allowed ([`RuntimeHandle::too_many_abandoned`]), or the store's writer thread has ended.
fn broken<S>(
    rt: &perfy_collect::runtime::RuntimeHandle<S>,
    store: &perfy_store::writer_thread::WriterHandle,
) -> Vec<(exits::Cause, String)> {
    let mut out = Vec::new();
    if !rt.is_running() {
        out.push((
            exits::Cause::Runtime,
            "the runtime's supervisor thread has ended: nothing is sampled".to_owned(),
        ));
    }
    if rt.too_many_abandoned() {
        out.push((
            exits::Cause::Hung,
            format!(
                "{} provider thread(s) hung and were abandoned: the host restarts",
                rt.stats().abandoned_threads
            ),
        ));
    }
    if rt.sink_given_up() {
        out.push((
            exits::Cause::Sink,
            "the frame sink panicked on every frame and was given up: nothing is stored".to_owned(),
        ));
    }
    if store.is_stopped() {
        out.push((
            exits::Cause::Writer,
            "the store's writer thread has ended: nothing is stored".to_owned(),
        ));
    }
    out
}

/// The status entry of a part the host stays up without (R28-F02): `Unavailable{PartRestarting}` with the cause
/// (D30, DEC-136; the part is retried when the oldest of its exits leaves the hour, `exits::action`).
fn part_status(cause: exits::Cause, detail: &str) -> perfy_collect::assembler::ProviderStatus {
    perfy_collect::assembler::ProviderStatus {
        source: cause.part().to_owned(),
        lane: perfy_collect::provider::Lane::Slow,
        period_us: 0,
        group: None,
        status: perfy_model::status::SourceStatus::Unavailable {
            reason: perfy_model::status::ReasonCode::PartRestarting,
            detail: detail.to_owned(),
        },
        series: 0,
        last_tick: None,
        ok_calls: 0,
        transient_errors: 0,
        late_calls: 0,
        stale_frames: 0,
        over_budget: 0,
        last_duration_us: 0,
        max_duration_us: 0,
        invalid_entries: 0,
    }
}

/// Reads `<data dir>\settings.toml` (#87, #88, [`crate::settings_file`]) and logs what it found: a rejected file
/// (the defaults of RS-4 are in effect) and a file kept although the clock is behind it go to the log and the event
/// log, a leftover of an interrupted write to the log. Every text is redacted (data directory and profile paths)
/// first.
fn load_settings(data_dir: &std::path::Path, log: &Logger) -> crate::settings_file::Loaded {
    let loaded = crate::settings_file::load(data_dir, format::utc_now());
    let redaction = perfy_model::sanitize::Redaction::from_env(Some(data_dir));
    let shown = |text: &str| {
        crate::settings_control::bounded(text, &redaction, perfy_model::sanitize::MAX_LOG_FIELD)
    };
    if let Some(e) = &loaded.rejected {
        log.event(
            Level::Error,
            "settings",
            &format!(
                "the settings file was rejected; until the settings are saved again recording is on and the \
                 default history size applies, without deleting what the last recorded choice keeps: {}",
                shown(e)
            ),
            &[],
        );
    }
    if let Some(e) = &loaded.clock_behind {
        log.event(Level::Warn, "settings", &shown(e), &[]);
    }
    match &loaded.leftover {
        crate::settings_file::Leftover::None => {}
        crate::settings_file::Leftover::Removed => log.info(
            "settings",
            "the leftover of an interrupted settings write was removed",
        ),
        crate::settings_file::Leftover::NotRemoved(e) => log.warn(
            "settings",
            &format!(
                "the leftover of an interrupted settings write cannot be removed; settings changes fail until \
                 it is: {}",
                shown(e)
            ),
        ),
    }
    loaded
}

/// How far back a history change may still be in its grace (RS-1: the first daily run at least 12 h after it).
const GRACE_LOOKBACK_US: i64 = 2 * 86_400_000_000;

/// After a rejected or unreadable settings file (206b, DEC-193): the choice longer than the defaults that the store
/// keeps until the settings are saved again, from the history changes the store recorded (the newest one's choice,
/// and both choices of the changes of the last two days, which may be in their grace). A store that cannot be read
/// keeps everything: a transient failure must not delete what the last saved choice keeps.
pub(crate) fn kept_after_rejection(
    writer: &Writer,
    defaults: perfy_model::retention::Choice,
    now: perfy_model::time::Timestamp,
    log: &Logger,
) -> Option<perfy_model::retention::Choice> {
    let since =
        perfy_model::time::Timestamp::from_micros(now.micros().saturating_sub(GRACE_LOOKBACK_US));
    let kept = match perfy_store::event::retention_codes_to_keep(writer.connection(), since) {
        Ok(read) => {
            log_refused_history_changes(log, read.refused, read.reason.as_ref());
            crate::settings_file::kept_after_rejection(defaults, &read.codes)
        }
        Err(e) => {
            log.warn(
                "settings",
                &format!("the stored history choices were not read, so every tier is kept: {e}"),
            );
            Some(perfy_model::retention::Choice::KeepEverything)
        }
    };
    if let Some(choice) = kept {
        log.event(
            Level::Warn,
            "settings",
            &format!(
                "until the settings are saved again, the history is kept as the choice {} keeps it (code {}), the \
                 longest recorded in the store",
                crate::ipc::sessions_wire::choice_name(choice.code()),
                choice.code()
            ),
            &[],
        );
    }
    kept
}

/// Why the newest of the rows a read refused was refused, for a log line (item 519).
fn newest_reason(reason: Option<&perfy_store::bytes::DecodeError>) -> String {
    reason.map_or_else(|| "no reason kept".to_owned(), ToString::to_string)
}

/// Item 519 (BC-3329): logs the stored history size changes that the start's read of them refused (a payload that
/// does not decode, longer than any event's, or no blob), and what is read without them; nothing when it refused none.
/// The read takes every stored change, so its count covers those the read of the newest change met.
fn log_refused_history_changes(
    log: &Logger,
    refused: u32,
    reason: Option<&perfy_store::bytes::DecodeError>,
) {
    if refused > 0 {
        log.warn(
            "settings",
            &format!(
                "{refused} stored history size change(s) refused (the newest: {}): the history size the store \
                 records and the choices kept after a rejected settings file are read without them",
                newest_reason(reason)
            ),
        );
    }
}

/// Item 519 (BC-3329): logs the stored recording changes that the start's read of the recording state refused before
/// the one it took (every one it read when none decodes), and which state that read gives; nothing when it refused
/// none.
fn log_refused_recording_changes(log: &Logger, read: &perfy_store::event::LastEvent) {
    if read.refused == 0 {
        return;
    }
    let state = if read.event.is_some() {
        "the recording state is read from the change stored before them"
    } else {
        "no stored change is readable, so the store is taken to record recording as on"
    };
    log.warn(
        "settings",
        &format!(
            "{} stored recording change(s) refused (the newest: {}): {state}",
            read.refused,
            newest_reason(read.reason.as_ref())
        ),
    );
}

/// The store event that brings the store's record of the history choice in line with an accepted settings file at
/// start (208, BC-2932), so that a later rejected file keeps what this one keeps ([`kept_after_rejection`]): needed
/// when the file's choice keeps more than the defaults and the newest stored history change does not keep as much
/// (its event was lost: queued but not committed before a crash, or dropped from a full queue), or when the file's
/// grace keeps more than the defaults and the history changes a rejection reads until the grace ends (those of the
/// two days before its end) do not. The event goes from the
/// grace's kept choice (or the stored one) to the file's choice, so a rejection during the grace keeps the grace's
/// choice. A choice the defaults already keep needs no record: a rejection gives the defaults. It is dated now,
/// during a grace not before the start of the changes a rejection reads (a clock more than a day behind would
/// otherwise date it out of them, and every start would record it again), and never before the newest stored
/// change (BC-1920). Its SID is [`crate::settings_control::COLLECTOR_SID`] (208b): no reader asked for it, and
/// Sessions says the collector recorded it.
fn retention_record(
    writer: &Writer,
    settings: &crate::settings_file::Settings,
    now: perfy_model::time::Timestamp,
    log: &Logger,
) -> Option<perfy_store::event::Event> {
    use crate::settings_file::{kept_after_rejection as longer, policy_for};
    use perfy_model::retention::Choice;
    let defaults = Choice::default();
    let durable = longer(defaults, &[settings.retention.code()]);
    // The grace's kept choice, while its daily run is ahead, and the end of that run.
    let in_grace = settings.grace.and_then(|g| {
        let end = perfy_store::retention::first_run_at_or_after(g.not_before);
        longer(defaults, &[g.kept.code()])
            .filter(|_| now < end)
            .map(|k| (k, end))
    });
    if durable.is_none() && in_grace.is_none() {
        return None;
    }
    // A rejection up to the grace's end reads the history changes from two days before it.
    let since = in_grace.map_or(now, |(_, end)| {
        perfy_model::time::Timestamp::from_micros(end.micros().saturating_sub(GRACE_LOOKBACK_US))
    });
    let conn = writer.connection();
    let read = perfy_store::event::last_retention_change(conn).and_then(|last| {
        perfy_store::event::retention_codes_to_keep(conn, since).map(|codes| (last, codes))
    });
    let (last, codes) = match read {
        Ok((last, read)) => {
            // Item 519: the codes' read takes every stored change, the newer ones `last` passed over included.
            log_refused_history_changes(log, read.refused, read.reason.as_ref());
            (last.event, read.codes)
        }
        Err(e) => {
            log.warn(
                "settings",
                &format!("the stored history choices were not read: {e}"),
            );
            return None;
        }
    };
    let (stored, stored_at) = match last {
        Some(perfy_store::event::Event::RetentionChange { new, ts, .. }) => (Some(new), Some(ts)),
        _ => (None, None),
    };
    let keeps = |codes: &[u8], needed: Choice| {
        longer(defaults, codes).is_some_and(|k| policy_for(k).keeps_at_least(&policy_for(needed)))
    };
    let durable_kept = durable.is_none_or(|d| keeps(stored.as_slice(), d));
    let grace_kept = in_grace.is_none_or(|(k, _)| keeps(&codes, k));
    if durable_kept && grace_kept {
        return None;
    }
    log.warn(
        "settings",
        &format!(
            "the store does not record the history size of the settings ({}): it is recorded now",
            crate::ipc::sessions_wire::choice_name(settings.retention.code())
        ),
    );
    let floor = in_grace.map_or(now, |_| now.max(since));
    let ts = match stored_at {
        Some(at) if at >= floor => {
            perfy_model::time::Timestamp::from_micros(at.micros().saturating_add(1))
        }
        _ => floor,
    };
    Some(perfy_store::event::Event::RetentionChange {
        ts,
        old: in_grace
            .map(|(k, _)| k.code())
            .or(stored)
            .unwrap_or(defaults.code()),
        new: settings.retention.code(),
        sid: crate::settings_control::COLLECTOR_SID.to_owned(),
    })
}

/// The store event that brings the store's record of the recording state (its last `RecordingChange`, read by the
/// gap causes) in line with the settings file at start, if they differ: a stop the store did not record (its event
/// was lost) is recorded at its time; a stopped record while the file says recording is on (a rejected or removed
/// file: RS-4) is ended now, so later gaps are not labelled "recording stopped". The SID is the file's last
/// changer (a reader turned recording on from Settings and the event was lost), or, without one (the file was
/// rejected or missing, so the defaults apply), [`crate::settings_control::COLLECTOR_SID`]: Sessions then says that
/// the collector restarted recording, not that someone did from Settings (item 189). A stop is never stored
/// before the stored last change (item 192, L2: a start recorded after a rejected file, then a valid file again
/// whose stop is older): it would not become the last change, and every start would store it again; it is stored
/// just after that change instead.
fn recording_record(
    writer: &Writer,
    settings: &crate::settings_file::Settings,
    now: perfy_model::time::Timestamp,
    log: &Logger,
) -> Option<perfy_store::event::Event> {
    let last = match perfy_store::event::last_recording_change_read(writer.connection(), now) {
        Ok(read) => {
            log_refused_recording_changes(log, &read);
            read.event
        }
        Err(e) => {
            log.warn(
                "settings",
                &format!("the stored recording state was not read: {e}"),
            );
            return None;
        }
    };
    let (stored_on, stored_at) = match last {
        Some(perfy_store::event::Event::RecordingChange { on, ts, .. }) => (on, Some(ts)),
        _ => (true, None),
    };
    let changer = settings.last_change.as_ref().map(|c| c.sid.clone());
    match (settings.recording, stored_on) {
        (crate::settings_file::Recording::Stopped { since }, true) => {
            let ts = match stored_at {
                Some(at) if at >= since => {
                    perfy_model::time::Timestamp::from_micros(at.micros().saturating_add(1))
                }
                _ => since,
            };
            Some(perfy_store::event::Event::RecordingChange {
                ts,
                on: false,
                sid: changer.unwrap_or_else(|| crate::settings_control::COLLECTOR_SID.to_owned()),
            })
        }
        (crate::settings_file::Recording::On, false) => {
            let sid = match changer {
                Some(sid) => {
                    log.warn(
                        "settings",
                        "the store records recording as stopped but the settings say it was turned on: the start \
                         is recorded now",
                    );
                    sid
                }
                None => {
                    log.warn(
                        "settings",
                        "the store records recording as stopped but the settings file was rejected or is missing: \
                         recording restarts with the defaults",
                    );
                    crate::settings_control::COLLECTOR_SID.to_owned()
                }
            };
            Some(perfy_store::event::Event::RecordingChange {
                ts: now,
                on: true,
                sid,
            })
        }
        _ => None,
    }
}

/// The line that says a host starts with recording stopped.
fn held_line(settings: &crate::settings_file::Settings) -> String {
    match settings.recording {
        crate::settings_file::Recording::Stopped { since } => format!(
            "recording is stopped in Settings since {}: nothing is sampled or stored until it is started again",
            format::utc(since)
        ),
        crate::settings_file::Recording::On => "recording is on".to_owned(),
    }
}

/// The provider statuses as the pipe and the status line show them: while recording is stopped (#88) every source
/// is `Disabled{RecordingStopped}` (the runtime keeps each provider's last status for the restart).
fn published(statuses: Vec<ProviderStatus>, held: bool) -> Vec<ProviderStatus> {
    if !held {
        return statuses;
    }
    statuses
        .into_iter()
        .map(|p| ProviderStatus {
            status: SourceStatus::Disabled {
                reason: perfy_model::status::ReasonCode::RecordingStopped,
            },
            ..p
        })
        .collect()
}

/// Logs the writer thread's errors and disk-full transitions once each, and each state of the repair of the stored
/// Ryzen Master records (the store thread itself has no logger; its status carries them).
#[derive(Default)]
struct StoreWatch {
    last_error: Option<String>,
    /// The last line on a quarantine that does not read (`WriterStatus::quarantine_unread`).
    quarantine_unread: Option<(i64, String)>,
    /// The last line on series that are not found by their number (`WriterStatus::series_not_found`).
    series_not_found: Option<(i64, String)>,
    disk_full: bool,
    /// For `Diagnostics`.
    last_stage_commit: Option<perfy_model::time::Timestamp>,
    /// The day of the last daily job seen; `None` until the first status (a job done before it is not a change).
    daily_done: Option<Option<perfy_model::time::Timestamp>>,
    /// Item 301: the repair's state last logged.
    repair: Option<perfy_store::rmsdk_repair::Progress>,
    /// Item 635: the writer's line on the rows that a damaged key keeps in place, last seen.
    rows_left: Option<(i64, String)>,
    /// Item 635: the writer's line on damaged keys repaired or not, last seen.
    keys_repaired: Option<(i64, String)>,
    /// Item 632: the writer's line on planner statistics in the store, last seen.
    statistics: Option<(i64, String)>,
}

/// What a writer status says changed in the stored telemetry the Advice reads, since the previous status (item 254:
/// the Advice worker is told).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct TelemetryChanges {
    /// A daily job ended: it compacts and deletes what the Advice reads.
    daily: bool,
    /// The repair of the stored Ryzen Master records ended with samples flagged (item 301): the Advice reads the SoC
    /// voltage and Tctl it flagged.
    repaired: bool,
}

impl TelemetryChanges {
    /// The reasons to give the Advice worker's trigger, one per change.
    fn reasons(self) -> impl Iterator<Item = &'static str> {
        [(self.daily, "daily job"), (self.repaired, "rmsdk repair")]
            .into_iter()
            .filter_map(|(changed, reason)| changed.then_some(reason))
    }
}

impl StoreWatch {
    /// Logs what changed in the writer's status; returns the changes of the stored telemetry since the previous
    /// status (item 254: the Advice worker is told).
    fn check(
        &mut self,
        st: &perfy_store::writer_thread::WriterStatus,
        log: &Logger,
    ) -> TelemetryChanges {
        let mut changes = TelemetryChanges {
            daily: self
                .daily_done
                .replace(st.daily_done)
                .is_some_and(|before| before != st.daily_done && st.daily_done.is_some()),
            repaired: false,
        };
        if let Some(e) = &st.last_error
            && st.last_error != self.last_error
        {
            log.error("store", e);
        }
        self.last_error.clone_from(&st.last_error);
        // Item 635 (BC-3931): one line per UTC day on the rows that a damaged key keeps in place.
        if let Some((_, line)) = &st.rows_left
            && st.rows_left != self.rows_left
        {
            log.warn("store", line);
        }
        self.rows_left.clone_from(&st.rows_left);
        // Item 635: the damaged keys the daily check met, once per line and UTC day (a table more makes a new line).
        if let Some((_, line)) = &st.keys_repaired
            && st.keys_repaired != self.keys_repaired
        {
            log.warn("store", line);
        }
        self.keys_repaired.clone_from(&st.keys_repaired);
        // Security review quarantine-readers-1 (BC-3980): one line per UTC day while the quarantine does not read.
        if let Some((_, line)) = &st.quarantine_unread
            && st.quarantine_unread != self.quarantine_unread
        {
            log.warn("store", line);
        }
        self.quarantine_unread.clone_from(&st.quarantine_unread);
        // Security review stagewalk-4 (BC-3746): one line per UTC day while the search by number misses a series.
        if let Some((_, line)) = &st.series_not_found
            && st.series_not_found != self.series_not_found
        {
            log.warn("store", line);
        }
        self.series_not_found.clone_from(&st.series_not_found);
        // Item 632 (BC-3800): one line per UTC day on planner statistics in the store.
        if let Some((_, line)) = &st.statistics
            && st.statistics != self.statistics
        {
            log.warn("store", line);
        }
        self.statistics.clone_from(&st.statistics);
        self.last_stage_commit = st.last_stage_commit;
        let full = st.disk_full_since.is_some();
        if full != self.disk_full {
            if full {
                log.error(
                    "store",
                    "disk full: samples are kept in memory until space is free",
                );
            } else {
                log.warn("store", "disk space is back: samples are written again");
            }
            self.disk_full = full;
        }
        if st.repair != self.repair {
            if let Some(progress) = &st.repair {
                log_repair(progress, log);
            }
            changes.repaired = matches!(
                &st.repair,
                Some(perfy_store::rmsdk_repair::Progress::Done { done, .. }) if done.samples > 0
            );
            self.repair.clone_from(&st.repair);
        }
        changes
    }
}

/// The log record of a state of the one-time repair of the stored Ryzen Master records (item 301, storage.md §10):
/// its dry run, one maintenance pass before it changes anything, then what it changed, with the span of the records
/// it refused.
fn log_repair(progress: &perfy_store::rmsdk_repair::Progress, log: &Logger) {
    use perfy_store::rmsdk_repair::{Counts, Progress};
    let time =
        |t: Option<perfy_model::time::Timestamp>| t.map_or_else(|| "none".to_owned(), format::utc);
    let counts = |c: &Counts| {
        vec![
            ("refused", c.refused().to_string()),
            ("every_reading_0", c.unfilled.to_string()),
            ("low_limit", c.low_limit.to_string()),
            ("high_limit", c.high_limit.to_string()),
            ("out_of_range", c.out_of_range.to_string()),
            ("negative_limit", c.negative_limit.to_string()),
            ("reported_zero", c.reported_zero.to_string()),
            ("dropped", c.dropped.to_string()),
            ("samples", c.samples.to_string()),
            ("chunks", c.chunks.to_string()),
            ("days", c.days.to_string()),
            ("corrupt_days", c.corrupt_days.to_string()),
            ("first", time(c.first)),
            ("last", time(c.last)),
            ("judged", c.judged.to_string()),
            ("days_over_half", c.days_over_half.to_string()),
            // Item 304: the fields the store's samples report, by their metric (a reading of 0 in them refuses).
            (
                "reported",
                c.reported
                    .fields()
                    .filter_map(perfy_model::rmsdk::Field::metric)
                    .collect::<Vec<_>>()
                    .join(","),
            ),
        ]
    };
    let (message, fields): (&str, Vec<(&str, String)>) = match progress {
        Progress::Capped { cover, latest } => (
            "rmsdk repair: the cover is capped at the writer's clock, since a stored tick lies after it",
            vec![
                ("cover", format::utc(*cover)),
                ("latest", format::utc(*latest)),
            ],
        ),
        Progress::ClockBehind { latest } => (
            "rmsdk repair: the writer's clock is behind the stored records; nothing is judged until it passes them",
            vec![("latest", format::utc(*latest))],
        ),
        Progress::Waiting { cover } => (
            "rmsdk repair: waiting until the records stored before the cover are sealed",
            vec![("cover", format::utc(*cover))],
        ),
        Progress::Planned { cover, plan } => {
            let mut fields = counts(plan);
            fields.push(("cover", format::utc(*cover)));
            (
                "rmsdk repair, dry run: stored records to refuse and samples to flag IMPLAUSIBLE",
                fields,
            )
        }
        Progress::Held { cover, plan } => {
            let mut fields = counts(plan);
            fields.push(("cover", format::utc(*cover)));
            (
                "rmsdk repair held: the dry run refuses more of the stored records than its guard allows (a quarter \
                 of those judged, or half of them on more than three days); nothing was changed",
                fields,
            )
        }
        Progress::Done {
            cover,
            plan,
            done,
            peak_bytes,
        } => {
            let mut fields = counts(done);
            fields.extend([
                ("planned_samples", plan.samples.to_string()),
                ("rollups", done.rollups.to_string()),
                ("rollups_kept", done.rollups_kept.to_string()),
                ("peak_bytes", peak_bytes.to_string()),
                ("cover", time(*cover)),
            ]);
            ("rmsdk repair done: samples flagged IMPLAUSIBLE", fields)
        }
        Progress::Failed { error } => (
            "rmsdk repair stopped until the next start",
            vec![("error", error.clone())],
        ),
    };
    let level = if matches!(
        progress,
        Progress::Failed { .. }
            | Progress::Held { .. }
            | Progress::Capped { .. }
            | Progress::ClockBehind { .. }
    ) {
        Level::Warn
    } else {
        Level::Info
    };
    let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
    log.log(level, "store", message, &fields);
}

/// Whether `[vendors] presentmon` lets the classifier name frame targets (SG4-F13).
fn frame_timing_on(config: &perfy_model::config::Config) -> bool {
    config.vendors.presentmon != perfy_model::config::VendorMode::Off
}

/// The classifier's counters for the pipe's `Health` reply (SG4-F07, R2-F01).
fn health_analytics(c: &crate::analytics::Counters) -> perfy_wire::health::AnalyticsCounters {
    use std::sync::atomic::Ordering::Relaxed;
    perfy_wire::health::AnalyticsCounters {
        queued: c.queued.load(Relaxed),
        dropped: c.dropped.load(Relaxed),
        written: c.written.load(Relaxed),
        errors: c.errors.load(Relaxed),
        foreground_refused: c.foreground_refused.load(Relaxed),
        targets_refused: c.targets_refused.load(Relaxed),
    }
}

/// The frame-timing capture's counters for the pipe's `Health` reply (SG4-F07, R2-F01).
fn health_frame_timing(
    t: &perfy_collect::frametiming::supervisor::Totals,
) -> perfy_wire::health::FrameTimingCounters {
    perfy_wire::health::FrameTimingCounters {
        targets_gone: t.targets_gone,
        unconfirmed: t.unconfirmed,
        session_stop_failures: t.session_stop_failures,
    }
}

/// The refusal part of a status line (SG4-F07): the classifier's refused foreground reports and frame targets,
/// the capture's gone targets, unconfirmed rows and failed session stops; empty while all are 0.
fn refusal_summary(
    counters: Option<&crate::analytics::Counters>,
    frames: Option<perfy_collect::frametiming::supervisor::Totals>,
) -> String {
    let mut text = String::new();
    if let Some(r) = counters.and_then(crate::analytics::Counters::refusals) {
        text.push_str(&format!(" | analytics {r}"));
    }
    if let Some(t) = frames
        && (t.targets_gone > 0
            || t.unconfirmed > 0
            || t.after_stop > 0
            || t.session_stop_failures > 0)
    {
        // Review R462 (F6) of item 461: the rows of a capture that stopped are counted here too.
        text.push_str(&format!(
            " | presentmon {} target(s) gone, {} row(s) unconfirmed, {} row(s) after their capture stopped, {} \
             session stop(s) failed",
            t.targets_gone, t.unconfirmed, t.after_stop, t.session_stop_failures
        ));
    }
    text
}

/// How often, at most, a changed refusal summary is logged (R2-F01).
const REFUSAL_LOG_EVERY: Duration = Duration::from_secs(60);
/// How often an unchanged refusal summary is looked at again.
const REFUSAL_CHECK_EVERY: Duration = Duration::from_secs(1);

/// The refusal summary's log line (R2-F01): the service writes its status line nowhere, so the counters are
/// logged when they changed, at most once per [`REFUSAL_LOG_EVERY`]; nothing while they are all 0.
#[derive(Debug, Default)]
struct RefusalLog {
    logged: String,
    next: Option<Instant>,
}

impl RefusalLog {
    /// Whether the summary should be looked at, at `now`.
    fn is_due(&self, now: Instant) -> bool {
        self.next.is_none_or(|t| now >= t)
    }

    /// The line to log for `summary` at `now`, if it changed since the last line; `None` otherwise.
    fn changed(&mut self, summary: String, now: Instant) -> Option<String> {
        if summary == self.logged {
            self.next = Some(now + REFUSAL_CHECK_EVERY);
            return None;
        }
        self.next = Some(now + REFUSAL_LOG_EVERY);
        let line = format!("counters{summary}");
        self.logged = summary;
        Some(line)
    }
}

/// The provider part of a status line: how many providers are healthy, and which are not.
fn provider_summary(statuses: &[ProviderStatus]) -> String {
    let ok = statuses.iter().filter(|p| p.status.is_ok()).count();
    let mut text = format!(" | providers {ok} ok");
    for p in statuses.iter().filter(|p| !p.status.is_ok()) {
        let state = match &p.status {
            SourceStatus::Degraded { .. } => "degraded",
            SourceStatus::Unavailable { .. } => "unavailable",
            SourceStatus::Disabled { .. } | SourceStatus::Ok => "disabled",
        };
        text.push_str(&format!(", {} {state}", p.source));
    }
    text
}

/// Reads commands from standard input on a thread of its own ([`parse_command`]). Unknown lines are
/// reported; the end of input is ignored (a host started without a console keeps running).
pub fn watch_stdin() -> mpsc::Receiver<HostCommand> {
    let (send, receive) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("perfy-stdin".to_owned())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { return };
                match parse_command(&line) {
                    Ok(Some(command)) => {
                        if send.send(command).is_err() || command == HostCommand::Stop {
                            return;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("perfy-collector: {e}"),
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("perfy-collector: standard input is not watched: {e}");
    }
    receive
}

#[cfg(test)]
mod store_watch_tests {
    use super::StoreWatch;
    use perfy_model::log::Level;
    use perfy_model::time::Timestamp;
    use perfy_store::writer_thread::WriterStatus;

    /// Item 254: the store watch reports each daily job that ended since the previous status (the Advice worker is
    /// told that the stored telemetry changed), once: not the job a first status shows, nor a status without one.
    #[test]
    fn the_store_watch_reports_each_daily_job_once() {
        let log = crate::logging::null();
        let done = |day: i64| WriterStatus {
            daily_done: Some(Timestamp::from_secs(1_791_072_000 + day * 86_400)),
            ..WriterStatus::default()
        };
        let mut watch = StoreWatch::default();
        assert!(
            !watch.check(&WriterStatus::default(), &log).daily,
            "no job yet"
        );
        assert!(watch.check(&done(0), &log).daily, "the first job");
        assert!(!watch.check(&done(0), &log).daily, "the same job");
        assert!(watch.check(&done(1), &log).daily, "the next day's job");
        let mut restarted = StoreWatch::default();
        assert!(
            !restarted.check(&done(1), &log).daily,
            "a job done before the first status is no change"
        );
        assert_eq!(
            watch.check(&done(2), &log).reasons().collect::<Vec<_>>(),
            ["daily job"]
        );
    }

    /// Item 301 (with item 254): when the repair of the stored Ryzen Master records reaches its end with samples
    /// flagged, the store watch reports a change of the stored telemetry once, so that the Advice worker evaluates
    /// again from the flagged SoC voltages and Tctl; its other states, an end that flagged nothing and the same end
    /// seen again report none. Before, a kept Advice result went on from the refused values until its next trigger.
    #[test]
    fn the_store_watch_reports_the_end_of_a_repair_that_flagged_samples_once() {
        use perfy_store::rmsdk_repair::{Counts, Progress};
        let log = crate::logging::null();
        let cover = Timestamp::from_secs(1_794_000_000);
        let plan = Counts {
            unfilled: 1_239,
            samples: 11_152,
            ..Counts::default()
        };
        let status = |repair: Progress| WriterStatus {
            repair: Some(repair),
            ..WriterStatus::default()
        };
        let done = |samples: u64| Progress::Done {
            cover: Some(cover),
            plan,
            done: Counts { samples, ..plan },
            peak_bytes: 1,
        };
        let mut watch = StoreWatch::default();
        let mut reports = Vec::new();
        for st in [
            status(Progress::Waiting { cover }),
            status(Progress::Planned { cover, plan }),
            status(done(11_152)),
            status(done(11_152)),
        ] {
            reports.push(watch.check(&st, &log).repaired);
        }
        assert_eq!(reports, [false, false, true, false]);
        assert_eq!(
            StoreWatch::default()
                .check(&status(done(11_152)), &log)
                .reasons()
                .collect::<Vec<_>>(),
            ["rmsdk repair"]
        );
        for nothing in [
            done(0),
            Progress::Failed {
                error: "SQLite: disk I/O error".to_owned(),
            },
        ] {
            assert!(
                !StoreWatch::default().check(&status(nothing), &log).repaired,
                "nothing flagged"
            );
        }
    }

    /// Item 635 (BC-3931): the rows that damage in the store keeps in place are logged at Warn once per UTC day, however many
    /// statuses repeat the line.
    #[test]
    fn the_store_watch_logs_the_rows_left_once_per_day() {
        let memory = perfy_model::log::Memory::default();
        let log = crate::logging::null();
        log.set_level(Level::Warn);
        log.add_target(Box::new(memory.clone()), Level::Warn, false);
        let left = |day: i64| WriterStatus {
            rows_left: Some((day, "raw_chunk 3".to_owned())),
            ..WriterStatus::default()
        };
        let mut watch = StoreWatch::default();
        for st in [left(1), left(1), left(2)] {
            watch.check(&st, &log);
        }
        let levels: Vec<String> = memory
            .lines()
            .iter()
            .map(|l| l.split_whitespace().nth(1).unwrap_or_default().to_owned())
            .collect();
        assert_eq!(levels, vec!["WARN".to_owned(); 2]);
    }

    /// Security reviews quarantine-readers-1 (BC-3980) and stagewalk-4 (BC-3746): a quarantine that does not read and
    /// series that are not found are each logged at Warn once per UTC day, and at no other level: the daily job did its
    /// work.
    #[test]
    fn the_store_watch_logs_what_the_daily_job_did_without_once_per_day() {
        let memory = perfy_model::log::Memory::default();
        let log = crate::logging::null();
        log.set_level(Level::Warn);
        log.add_target(Box::new(memory.clone()), Level::Warn, false);
        let without = |quarantine: i64, series: Option<i64>| WriterStatus {
            quarantine_unread: Some((quarantine, "quarantine".to_owned())),
            series_not_found: series.map(|day| (day, "series 36".to_owned())),
            ..WriterStatus::default()
        };
        let mut watch = StoreWatch::default();
        for st in [
            without(1, None),
            without(1, Some(1)),
            without(1, Some(1)),
            without(2, Some(1)),
        ] {
            watch.check(&st, &log);
        }
        let logged: Vec<(bool, bool, bool)> = memory
            .lines()
            .iter()
            .map(|l| {
                (
                    l.split_whitespace().nth(1) == Some("WARN"),
                    l.contains("quarantine"),
                    l.contains("series 36"),
                )
            })
            .collect();
        assert_eq!(
            logged,
            [
                (true, true, false),
                (true, false, true),
                (true, true, false)
            ]
        );
    }

    /// Item 635 (finding operation-4): what the daily check of the keys repaired, or could not, is logged at Warn once per
    /// line, a line that changes (another table of the day) again, and the same line on a later day again.
    #[test]
    fn the_store_watch_logs_the_key_repairs_once_per_line_and_day() {
        let memory = perfy_model::log::Memory::default();
        let log = crate::logging::null();
        log.set_level(Level::Warn);
        log.add_target(Box::new(memory.clone()), Level::Warn, false);
        let mut watch = StoreWatch::default();
        for line in [
            None,
            Some((1, "raw_ticks")),
            Some((1, "raw_ticks")),
            Some((1, "raw_ticks; raw_chunk")),
            Some((2, "raw_ticks; raw_chunk")),
        ] {
            let st = WriterStatus {
                keys_repaired: line.map(|(day, line)| (day, line.to_owned())),
                ..WriterStatus::default()
            };
            watch.check(&st, &log);
        }
        assert_eq!(memory.lines().len(), 3, "{:?}", memory.lines());
    }
}

#[cfg(test)]
mod stop_line_tests {
    use super::stop_line;
    use perfy_store::writer_thread::WriterStatus;

    /// Item 588's review (BC-3654): a writer thread that did not give its counters at the stop is said to have unknown
    /// counts, with the reason, and not 0 frames accepted and 0 rejected.
    #[test]
    fn a_stop_without_the_writers_counters_says_they_are_unknown() {
        let line = stop_line("duration reached", 3, Err("the writer thread is busy"), 5);
        assert_eq!(
            line,
            "stopped (duration reached) after 00:00:03: frame counts unknown (the writer thread is busy); \
             the final stage row holds 5 sample(s)"
        );
    }

    /// The writer's counters, when it gave them, are on the stop line.
    #[test]
    fn a_stop_with_the_writers_counters_gives_them() {
        let st = WriterStatus {
            frames_accepted: 7,
            frames_rejected: 1,
            ..WriterStatus::default()
        };
        assert_eq!(
            stop_line("stop requested", 3, Ok(&st), 0),
            "stopped (stop requested) after 00:00:03: 7 frame(s) accepted, 1 rejected; \
             the final stage row holds 0 sample(s)"
        );
    }
}

#[cfg(test)]
#[path = "host_stop_tests.rs"]
mod stop_tests;

#[cfg(test)]
#[path = "host_fault_tests.rs"]
mod fault_tests;

#[cfg(test)]
mod retention_record_tests {
    use super::retention_record;
    use crate::settings_control::COLLECTOR_SID;
    use crate::settings_file::{LastChange, PendingGrace, Settings};
    use perfy_model::retention::Choice;
    use perfy_model::time::Timestamp;
    use perfy_store::db::{Access, open};
    use perfy_store::event::{self, Event};
    use perfy_store::writer::{StagePolicy, Writer};

    const READER: &str = "S-1-5-21-1-2-3-1001";
    const T0: i64 = 1_790_000_000_000_000;
    const SECOND: i64 = 1_000_000;

    fn at(s: i64) -> Timestamp {
        Timestamp::from_micros(T0 + s * SECOND)
    }

    fn writer_with(label: &str, stored: &[Event]) -> (perfy_testkit::TestDir, Writer) {
        let dir = perfy_testkit::TestDir::new(label);
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let writer = Writer::new(conn, StagePolicy::default());
        crate::analytics::tests::no_flush(&writer);
        for e in stored {
            event::insert(writer.connection(), e).expect("event");
        }
        (dir, writer)
    }

    fn change(s: i64, old: Choice, new: Choice) -> Event {
        Event::RetentionChange {
            ts: at(s),
            old: old.code(),
            new: new.code(),
            sid: READER.to_owned(),
        }
    }

    /// A history change the collector recorded at start.
    fn recorded(ts: Timestamp, old: Choice, new: Choice) -> Event {
        Event::RetentionChange {
            ts,
            old: old.code(),
            new: new.code(),
            sid: COLLECTOR_SID.to_owned(),
        }
    }

    fn file(retention: Choice, grace: Option<PendingGrace>) -> Settings {
        Settings {
            retention,
            grace,
            last_change: Some(LastChange {
                at: at(100),
                sid: READER.to_owned(),
            }),
            ..Settings::default()
        }
    }

    /// 208 (L-1): Keep everything was stored three days ago; the shortening to 1 day that opened a grace keeping
    /// everything was lost (dropped from a full queue), and the change from 1 day to 1 week within that grace was
    /// stored. No stored change in the two days before the grace's end keeps everything, so the start records the
    /// file's choice from the grace's kept choice (a rejection during the grace keeps everything again), and the
    /// next start records nothing more. The record names the collector, not the file's last changer (208b).
    #[test]
    fn a_lost_change_within_its_grace_is_recorded_from_the_kept_choice_once() {
        let (_dir, writer) = writer_with(
            "host-retention-grace",
            &[
                change(-3 * 86_400, Choice::KeepSummaries, Choice::KeepEverything),
                change(150, Choice::OneDay, Choice::OneWeek),
            ],
        );
        let settings = file(
            Choice::OneWeek,
            Some(PendingGrace {
                kept: Choice::KeepEverything,
                not_before: at(100 + 12 * 3600),
            }),
        );
        let log = crate::logging::null();
        let first = retention_record(&writer, &settings, at(200), &log).expect("a change");
        event::insert(writer.connection(), &first).expect("change");
        let second = retention_record(&writer, &settings, at(300), &log);
        assert_eq!(
            (first, second),
            (
                recorded(at(200), Choice::KeepEverything, Choice::OneWeek),
                None
            )
        );
    }

    /// 208b (Info-1): the same lost change with the clock more than a day behind the grace (its daily run three
    /// days ahead): the record is dated at the start of the changes a rejection reads until the grace ends (two
    /// days before that run), not now, so the next start finds it and records nothing more.
    #[test]
    fn a_clock_behind_the_grace_records_the_lost_change_once() {
        let (_dir, writer) = writer_with(
            "host-retention-behind",
            &[
                change(-10 * 86_400, Choice::KeepSummaries, Choice::KeepEverything),
                change(-9 * 86_400, Choice::OneDay, Choice::OneWeek),
            ],
        );
        let not_before = at(3 * 86_400);
        let settings = file(
            Choice::OneWeek,
            Some(PendingGrace {
                kept: Choice::KeepEverything,
                not_before,
            }),
        );
        let since = Timestamp::from_micros(
            perfy_store::retention::first_run_at_or_after(not_before).micros()
                - 2 * 86_400 * SECOND,
        );
        let log = crate::logging::null();
        let first = retention_record(&writer, &settings, at(0), &log).expect("a change");
        event::insert(writer.connection(), &first).expect("change");
        let second = retention_record(&writer, &settings, at(100), &log);
        assert_eq!(
            (first, second),
            (
                recorded(since, Choice::KeepEverything, Choice::OneWeek),
                None
            )
        );
    }

    /// 208 (L-1, BC-1920): a lost change to Keep everything after a stored change dated later than now (the clock
    /// went back) is dated just after it, and names the collector.
    #[test]
    fn a_lost_change_is_never_dated_before_the_newest_stored_one() {
        let (_dir, writer) = writer_with(
            "host-retention-later",
            &[change(500, Choice::KeepEverything, Choice::KeepSummaries)],
        );
        let settings = Settings {
            retention: Choice::KeepEverything,
            ..Settings::default()
        };
        let log = crate::logging::null();
        assert_eq!(
            retention_record(&writer, &settings, at(300), &log),
            Some(recorded(
                Timestamp::from_micros(at(500).micros() + 1),
                Choice::KeepSummaries,
                Choice::KeepEverything
            ))
        );
    }

    /// A logger whose warnings are kept in memory.
    pub(super) fn captured() -> (
        std::sync::Arc<perfy_model::log::Logger>,
        perfy_model::log::Memory,
    ) {
        let memory = perfy_model::log::Memory::default();
        let log = crate::logging::null();
        log.set_level(perfy_model::log::Level::Warn);
        log.add_target(
            Box::new(memory.clone()),
            perfy_model::log::Level::Warn,
            false,
        );
        (log, memory)
    }

    /// The lines of `memory` that hold `text`.
    pub(super) fn holding(memory: &perfy_model::log::Memory, text: &str) -> usize {
        memory.lines().iter().filter(|l| l.contains(text)).count()
    }

    /// Item 519 (BC-3329): the start's reads of the stored history changes log the changes they refused, one that does
    /// not decode and a newer one over the payload cap, with the newest one's reason, once per read of them (the
    /// record of an accepted file, then the choices kept after a rejected one), and go on with the change that decodes
    /// before them: Keep everything is recorded, so nothing is recorded again, and it is kept. A store without a
    /// refused change logs nothing.
    #[test]
    fn refused_history_changes_are_logged_with_the_newest_reason() {
        let stored = [change(0, Choice::KeepSummaries, Choice::KeepEverything)];
        let (_dir, writer) = writer_with("host-retention-refused", &stored);
        let conn = writer.connection();
        conn.execute(
            "INSERT INTO event (ts, kind, data) VALUES (?1, 10, x'00')",
            [at(10).micros()],
        )
        .expect("undecodable change");
        conn.execute(
            "INSERT INTO event (ts, kind, data) VALUES (?1, 10, zeroblob(?2))",
            (at(20).micros(), perfy_store::event::MAX_PAYLOAD as i64 + 1),
        )
        .expect("change over the cap");
        let (_clean_dir, clean) = writer_with("host-retention-refused-clean", &stored);
        let line = "2 stored history size change(s) refused (the newest: event payload size in bytes exceeds the \
                    limit of 2150): the history size the store records and the choices kept after a rejected \
                    settings file are read without them";
        let start = |writer: &Writer| {
            let (log, memory) = captured();
            let recorded =
                retention_record(writer, &file(Choice::KeepEverything, None), at(200), &log);
            let kept = super::kept_after_rejection(writer, Choice::default(), at(200), &log);
            (recorded, kept, holding(&memory, line))
        };
        assert_eq!(
            (start(&writer), start(&clean)),
            (
                (None, Some(Choice::KeepEverything), 2),
                (None, Some(Choice::KeepEverything), 0)
            )
        );
    }

    /// 208: a choice the defaults keep at least as long needs no record (a rejection gives the defaults), nor a
    /// stored Keep everything, nor a grace whose daily run has passed.
    #[test]
    fn a_choice_a_rejection_keeps_anyway_records_nothing() {
        let (_dir, empty) = writer_with("host-retention-none", &[]);
        let (_dir2, everything) = writer_with(
            "host-retention-stored",
            &[change(0, Choice::KeepSummaries, Choice::KeepEverything)],
        );
        let log = crate::logging::null();
        let ended = file(
            Choice::OneDay,
            Some(PendingGrace {
                kept: Choice::KeepEverything,
                not_before: at(100),
            }),
        );
        assert_eq!(
            [
                retention_record(&empty, &file(Choice::OneDay, None), at(200), &log),
                retention_record(&empty, &file(Choice::KeepSummaries, None), at(200), &log),
                retention_record(
                    &everything,
                    &file(Choice::KeepEverything, None),
                    at(200),
                    &log
                ),
                retention_record(&empty, &ended, at(3 * 86_400), &log),
            ],
            [None, None, None, None]
        );
    }
}

#[cfg(test)]
mod recording_record_tests {
    use super::recording_record;
    use crate::settings_control::COLLECTOR_SID;
    use crate::settings_file::{LastChange, Recording, Settings};
    use perfy_model::time::Timestamp;
    use perfy_store::db::{Access, open};
    use perfy_store::event::{self, Event};
    use perfy_store::writer::{StagePolicy, Writer};

    const READER: &str = "S-1-5-21-1-2-3-1001";
    const T0: i64 = 1_790_000_000_000_000;
    const SECOND: i64 = 1_000_000;

    fn at(s: i64) -> Timestamp {
        Timestamp::from_micros(T0 + s * SECOND)
    }

    fn change(s: i64, on: bool, sid: &str) -> Event {
        Event::RecordingChange {
            ts: at(s),
            on,
            sid: sid.to_owned(),
        }
    }

    /// Item 192 (L2): stopped at 0 s; a rejected file at the start of 200 s turned recording on (the collector's
    /// start); the file is valid again and says stopped since 100 s. The stop is stored just after that start, so
    /// it is the last change (gaps read "recording stopped") and the next start stores nothing more.
    #[test]
    fn a_stop_older_than_the_stored_start_is_stored_after_it_once() {
        let dir = perfy_testkit::TestDir::new("host-recording-record");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let writer = Writer::new(conn, StagePolicy::default());
        crate::analytics::tests::no_flush(&writer);
        for e in [change(0, false, READER), change(200, true, COLLECTOR_SID)] {
            event::insert(writer.connection(), &e).expect("event");
        }
        let settings = Settings {
            recording: Recording::Stopped { since: at(100) },
            last_change: Some(LastChange {
                at: at(100),
                sid: READER.to_owned(),
            }),
            ..Settings::default()
        };
        let log = crate::logging::null();
        let first = recording_record(&writer, &settings, at(300), &log).expect("a stop");
        event::insert(writer.connection(), &first).expect("stop");
        let second = recording_record(&writer, &settings, at(400), &log);
        assert_eq!(
            (
                first,
                event::last_recording_change(writer.connection(), at(400)).expect("last"),
                second
            ),
            (
                Event::RecordingChange {
                    ts: Timestamp::from_micros(at(200).micros() + 1),
                    on: false,
                    sid: READER.to_owned(),
                },
                Some(Event::RecordingChange {
                    ts: Timestamp::from_micros(at(200).micros() + 1),
                    on: false,
                    sid: READER.to_owned(),
                }),
                None
            )
        );
    }

    /// Item 519 (BC-3329): the start's read of the recording state logs the newer recording changes it refused, one
    /// over the payload cap and a newer one that does not decode, with the newest one's reason, and reads the state
    /// from the stop stored before them: the file's stop is recorded already, so nothing is recorded. With no change
    /// that decodes, it says that recording is taken as on, which the file (recording on) agrees with.
    #[test]
    fn refused_recording_changes_are_logged_with_the_state_read() {
        let refused = |writer: &Writer| {
            let conn = writer.connection();
            conn.execute(
                "INSERT INTO event (ts, kind, data) VALUES (?1, 9, zeroblob(?2))",
                (at(100).micros(), perfy_store::event::MAX_PAYLOAD as i64 + 1),
            )
            .expect("change over the cap");
            // State 7 is neither a start nor a stop.
            conn.execute(
                "INSERT INTO event (ts, kind, data) VALUES (?1, 9, x'07')",
                [at(200).micros()],
            )
            .expect("undecodable change");
        };
        let start = |label: &str, stop: bool, settings: &Settings| {
            let dir = perfy_testkit::TestDir::new(label);
            let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
            let writer = Writer::new(conn, StagePolicy::default());
            crate::analytics::tests::no_flush(&writer);
            if stop {
                event::insert(writer.connection(), &change(0, false, READER)).expect("stop");
            }
            refused(&writer);
            let (log, memory) = super::retention_record_tests::captured();
            let recorded = recording_record(&writer, settings, at(300), &log);
            let lines: Vec<String> = memory
                .lines()
                .into_iter()
                .filter(|l| l.contains("stored recording change(s) refused"))
                .collect();
            (recorded, lines)
        };
        let stopped = Settings {
            recording: Recording::Stopped { since: at(0) },
            last_change: Some(LastChange {
                at: at(0),
                sid: READER.to_owned(),
            }),
            ..Settings::default()
        };
        let (older, none) = (
            start("host-recording-refused", true, &stopped),
            start("host-recording-refused-all", false, &Settings::default()),
        );
        let says = |lines: &[String], text: &str| lines.len() == 1 && lines[0].contains(text);
        let why = "2 stored recording change(s) refused (the newest: invalid data: recording change state): ";
        let shown = format!("{older:?} {none:?}");
        assert_eq!(
            (
                older.0,
                says(
                    &older.1,
                    &format!("{why}the recording state is read from the change stored before them")
                ),
                none.0,
                says(
                    &none.1,
                    &format!(
                        "{why}no stored change is readable, so the store is taken to record recording as on"
                    )
                )
            ),
            (None, true, None, true),
            "{shown}"
        );
    }
}

#[cfg(test)]
mod replay_maintenance_tests {
    use super::*;
    use crate::analytics::tests::{T0, second, stored_labels, write_trace};
    use perfy_model::time::Timestamp;
    use perfy_store::view::StoreView;
    use perfy_testkit::TestDir;

    const DAY: i64 = 86_400;

    /// BC-2890 (LOAD-TESTS): a replay at maximum speed runs the writer's maintenance at start only, whatever the
    /// layout's wall-clock interval. Here the interval is 1 ms, as for a replay that outlasts the 60 s interval
    /// under load: before the fix the passes sealed the blocks and ran the daily job as of the replay clock, ahead
    /// of the label frames still queued, and the stored labels missed days. Every replayed second keeps its label.
    #[test]
    fn a_replay_at_maximum_speed_keeps_every_label_with_a_maintenance_interval_of_1_ms() {
        let dir = TestDir::new("host-replay-maintenance");
        let (days, seconds) = (4i64, 120i64);
        let inputs: Vec<_> = (0..days)
            .flat_map(|d| (0..seconds).map(move |t| second(d * DAY + 3600 + t, 0)))
            .collect();
        let trace = write_trace(&dir, &inputs);
        let args = ConsoleArgs {
            data_dir: dir.join("data"),
            pipe: None,
            broker_pipe: None,
            source: crate::cli::Source::Replay(crate::cli::ReplayArgs {
                trace,
                speed: crate::cli::ReplaySpeed::Max,
            }),
            interval_s: 3600,
            duration_s: None,
            record: None,
            capture: CaptureArgs::default(),
            frame_target: None,
        };
        let layout = Layout {
            maintenance_every: Duration::from_millis(1),
            ..Layout::console()
        };
        let (_keep, commands) = mpsc::channel();
        let mut out = Vec::new();
        run_with(
            &layout,
            &args,
            Vec::new(),
            &|| false,
            &commands,
            &mut out,
            &crate::logging::null(),
        )
        .unwrap_or_else(|e| panic!("replay: {e}\n{}", String::from_utf8_lossy(&out)));
        let view = StoreView::open(&dir.join("data").join(datadir::DB_FILE)).expect("view");
        let stored = stored_labels(
            &view,
            Timestamp::from_secs(T0),
            Timestamp::from_secs(T0 + days * DAY),
        );
        assert_eq!(
            stored.len(),
            usize::try_from(days * seconds).unwrap_or(usize::MAX),
            "one label per replayed second\n{}",
            String::from_utf8_lossy(&out)
        );
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;
    use std::sync::atomic::Ordering;

    /// SG4-F07: the status line names the refusal counters once one is not 0, and nothing before.
    #[test]
    fn the_status_line_shows_refusals_and_failed_session_stops() {
        let counters = crate::analytics::Counters::default();
        assert_eq!(refusal_summary(Some(&counters), None), "");
        counters.targets_refused.fetch_add(2, Ordering::Relaxed);
        counters.foreground_refused.fetch_add(1, Ordering::Relaxed);
        let frames = perfy_collect::frametiming::supervisor::Totals {
            targets_gone: 3,
            session_stop_failures: 1,
            ..Default::default()
        };
        assert_eq!(
            refusal_summary(Some(&counters), Some(frames)),
            " | analytics refused: 1 foreground report(s), 2 frame target(s) | presentmon 3 target(s) gone, 0 row(s) unconfirmed, 0 row(s) after their capture stopped, 1 session stop(s) failed"
        );
    }

    /// R2-F01: the counters reach the log once they are not 0, again when they change but at most once a
    /// minute, and never twice with the same values.
    #[test]
    fn the_refusal_counters_are_logged_on_change_at_a_bounded_rate() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut log = RefusalLog::default();
        let mut logged = Vec::new();
        for (s, summary) in [
            (0, ""),
            (1, " | presentmon 1 target(s) gone"),
            (2, " | presentmon 1 target(s) gone"),
            (3, " | presentmon 2 target(s) gone"),
            (30, " | presentmon 3 target(s) gone"),
            (61, " | presentmon 3 target(s) gone"),
            (62, " | presentmon 3 target(s) gone"),
            (125, " | presentmon 3 target(s) gone"),
        ] {
            if log.is_due(at(s))
                && let Some(line) = log.changed(summary.to_owned(), at(s))
            {
                logged.push((s, line));
            }
        }
        assert_eq!(
            logged,
            [
                (1, "counters | presentmon 1 target(s) gone".to_owned()),
                (61, "counters | presentmon 3 target(s) gone".to_owned()),
            ]
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cli::Query;
    use crate::config_file;
    use perfy_collect::provider::{Cadence, FrameWriter, Lane, ProviderError, TickCtx};
    use perfy_model::identity::{
        EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName,
    };
    use perfy_model::status::ReasonCode;
    use perfy_model::units::{Resolution, Unit};
    use perfy_testkit::TestDir;

    #[derive(Clone, Copy)]
    enum Behaviour {
        Values,
        Transient,
        Unavailable,
    }

    struct Fake {
        source: &'static str,
        behaviour: Behaviour,
    }

    fn desc(source: &str, metric: &str, unit: Unit, lsb: f64) -> SeriesDesc {
        SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new(metric).expect("metric"),
                entity: EntityKey::system(),
                source: SourceName::new(source).expect("source"),
            },
            unit,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(lsb).expect("lsb"),
            counter_bits: None,
        }
    }

    impl Provider for Fake {
        fn source(&self) -> &str {
            self.source
        }

        fn describe(&self) -> Vec<SeriesDesc> {
            vec![
                desc(self.source, "test.load", Unit::Ratio, 0.001),
                desc(self.source, "test.temperature", Unit::Celsius, 0.1),
            ]
        }

        fn cadence(&self) -> Cadence {
            Cadence {
                period_us: 1_000_000,
                lane: Lane::Fast,
            }
        }

        fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
            match self.behaviour {
                Behaviour::Values => {
                    out.put(0, 0.5);
                    out.put(1, 42.0);
                    out.put(1, 99.0); // a duplicate: the first value wins
                    out.put(7, 1.0); // an index outside describe(): dropped
                    Ok(())
                }
                Behaviour::Transient => Err(ProviderError::Transient("busy".to_owned())),
                Behaviour::Unavailable => Err(ProviderError::Unavailable {
                    reason: ReasonCode::NotPresent,
                    detail: "no such device".to_owned(),
                }),
            }
        }
    }

    fn fake(source: &'static str, behaviour: Behaviour) -> Box<dyn Provider> {
        Box::new(Fake { source, behaviour })
    }

    /// A stop condition that becomes true `run_for` after its first call: the host calls it first when its loop
    /// starts, so the run lasts `run_for` whatever the setup before took (opening the store and registering the
    /// series take seconds under load; a window counted from before the setup left the loop less than a second
    /// and the test failed, BC-87).
    pub(crate) fn stop_after_loop_start(run_for: Duration) -> impl Fn() -> bool {
        let first = std::cell::Cell::new(None::<Instant>);
        move || {
            let start = first.get().unwrap_or_else(|| {
                let now = Instant::now();
                first.set(Some(now));
                now
            });
            start.elapsed() >= run_for
        }
    }

    /// Runs the host on `dir` for `run_for` from its loop start, with a status line every second.
    fn run_host(dir: &TestDir, providers: Vec<Box<dyn Provider>>, run_for: Duration) -> String {
        let args = ConsoleArgs {
            data_dir: dir.join("data"),
            pipe: None,
            broker_pipe: None,
            source: crate::cli::Source::None,
            interval_s: 1,
            duration_s: None,
            record: None,
            capture: crate::capture::CaptureArgs::default(),
            frame_target: None,
        };
        let stop = stop_after_loop_start(run_for);
        let mut out = Vec::new();
        let (_keep, commands) = mpsc::channel();
        run(
            &args,
            providers,
            &stop,
            &commands,
            &mut out,
            &crate::logging::null(),
        )
        .expect("host runs");
        String::from_utf8(out).expect("UTF-8")
    }

    fn query(dir: &TestDir, q: Query) -> String {
        let db = dir.join("data").join(datadir::DB_FILE);
        crate::query::run(&db, &q, format::utc_now()).expect("query")
    }

    /// Item 255 (P-F03): the wait of the host loop ends at the earliest thing due, or at the stop poll of a host
    /// that has one; it is never under 10 ms (a deadline already past) and never over 5 s.
    #[test]
    fn the_host_loop_waits_until_the_next_thing_due() {
        let now = Instant::now();
        let at = |ms: u64| Some(now + Duration::from_millis(ms));
        let ms = Duration::from_millis;
        assert_eq!(next_wait(now, &[at(500), None, at(3_000)], None), ms(500));
        assert_eq!(
            next_wait(now, &[at(500), at(3_000)], Some(STOP_POLL)),
            STOP_POLL
        );
        assert_eq!(next_wait(now, &[at(100)], Some(STOP_POLL)), ms(100));
        assert_eq!(next_wait(now, &[None, None], None), WAIT_MAX);
        assert_eq!(next_wait(now, &[at(60_000)], None), WAIT_MAX);
        assert_eq!(next_wait(now, &[Some(now)], None), WAIT_MIN, "due now");
        assert_eq!(
            next_wait(now + ms(700), &[at(500)], None),
            WAIT_MIN,
            "already past"
        );
    }

    /// Item 255 (P-F03): a host whose stop comes as a command (no flag to poll, as the service) takes a turn for
    /// its deadlines and its commands only: over 1.2 s without a pipe a handful of turns, where the sleep of 50 ms
    /// between two turns gave 24; the stop command ends its wait at once.
    #[test]
    fn a_host_without_a_stop_flag_wakes_for_its_deadlines_and_commands_only() {
        let dir = TestDir::new("host-waits");
        let args = ConsoleArgs {
            data_dir: dir.join("data"),
            pipe: None,
            broker_pipe: None,
            source: crate::cli::Source::None,
            interval_s: 10,
            duration_s: None,
            record: None,
            capture: crate::capture::CaptureArgs::default(),
            frame_target: None,
        };
        let layout = Layout {
            stop_poll: None,
            ..Layout::console()
        };
        let turns = std::sync::atomic::AtomicU32::new(0);
        let stop = || {
            turns.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            false
        };
        let (send, commands) = mpsc::channel();
        let sent = std::thread::scope(|s| {
            let sender = s.spawn(move || {
                std::thread::sleep(Duration::from_millis(1_200));
                let at = Instant::now();
                send.send(HostCommand::Stop).expect("send");
                at
            });
            run_with(
                &layout,
                &args,
                Vec::new(),
                &stop,
                &commands,
                &mut Vec::new(),
                &crate::logging::null(),
            )
            .expect("host runs");
            sender.join().expect("sender")
        });
        let stopped = sent.elapsed();
        let turns = turns.load(std::sync::atomic::Ordering::Relaxed);
        assert!((1..=8).contains(&turns), "{turns} turns of the host loop");
        assert!(
            stopped < Duration::from_secs(3),
            "stopped {stopped:?} after the command"
        );
    }

    #[test]
    fn the_host_samples_providers_into_the_store_and_stops_cleanly() {
        let dir = TestDir::new("host-values");
        let out = run_host(
            &dir,
            vec![fake("fake", Behaviour::Values)],
            Duration::from_millis(2500),
        );
        assert!(out.contains("1 provider(s), 2 series"), "{out}");
        // BC-2891, BC-3654: a status line within the run, whatever its uptime; the line waits for the writer thread
        // at most the service's 2 s, and says so when a loaded PC delays the thread past it (the series are counted
        // by the query below).
        assert!(
            out.lines().any(
                |l| (l.contains(" up 00:00:0") && l.contains(" | series 2 | frames "))
                    || l.contains(" the writer thread is busy")
            ),
            "{out}"
        );
        assert!(out.contains("stopped (stop requested)"), "{out}");
        let now = query(&dir, Query::Now);
        let rows: Vec<&str> = now.lines().skip(1).collect();
        assert_eq!(rows.len(), 2, "{now}");
        assert!(
            rows[0].contains("test.load") && rows[0].contains("50.0 %"),
            "{now}"
        );
        assert!(rows[1].contains("42.0 °C"), "{now}");
        let series = query(&dir, Query::Series);
        assert!(
            series.starts_with("2 series in 1 sample group(s)"),
            "{series}"
        );
        assert!(series.contains("1 1s (1 s)"), "{series}");
    }

    #[test]
    fn a_restart_resumes_the_same_catalogue() {
        let dir = TestDir::new("host-restart");
        for _ in 0..2 {
            run_host(
                &dir,
                vec![fake("fake", Behaviour::Values)],
                Duration::from_millis(1600),
            );
        }
        let series = query(&dir, Query::Series);
        assert!(
            series.starts_with("2 series in 1 sample group(s)"),
            "{series}"
        );
        let db = dir.join("data").join(datadir::DB_FILE);
        let conn = db::open(&db, Access::ReadOnly).expect("open");
        let stats = perfy_store::stats::efficiency(&conn).expect("stats");
        assert!(
            stats.stage.rows >= 2,
            "each run commits its samples: {stats:?}"
        );
    }

    #[test]
    fn provider_errors_become_invalid_samples_or_stop_the_provider() {
        let dir = TestDir::new("host-errors");
        let out = run_host(
            &dir,
            vec![
                fake("flaky", Behaviour::Transient),
                fake("gone", Behaviour::Unavailable),
            ],
            Duration::from_millis(2200),
        );
        assert!(out.contains("2 provider(s), 4 series"), "{out}");
        let now = query(&dir, Query::Now);
        let flaky: Vec<&str> = now.lines().filter(|l| l.contains("flaky")).collect();
        assert_eq!(flaky.len(), 2, "{now}");
        assert!(
            flaky.iter().all(|l| l.contains("invalid  source-error")),
            "{now}"
        );
        // A provider that cannot run is no longer called; its series stay in the group's frames as
        // invalid samples without a value.
        let gone: Vec<&str> = now.lines().filter(|l| l.contains("gone")).collect();
        assert_eq!(gone.len(), 2, "{now}");
        assert!(
            gone.iter()
                .all(|l| (l.contains("invalid") || l.contains("no data"))
                    && !l.contains("source-error")),
            "{now}"
        );
    }

    #[test]
    fn a_refused_data_directory_stops_before_anything_starts() {
        let args = ConsoleArgs {
            data_dir: "relative".into(),
            pipe: None,
            broker_pipe: None,
            source: crate::cli::Source::None,
            interval_s: 1,
            duration_s: None,
            record: None,
            capture: crate::capture::CaptureArgs::default(),
            frame_target: None,
        };
        let mut out = Vec::new();
        let (_keep, commands) = mpsc::channel();
        let e = run(
            &args,
            Vec::new(),
            &|| true,
            &commands,
            &mut out,
            &crate::logging::null(),
        )
        .expect_err("refused");
        assert!(e.contains("absolute path"), "{e}");
        assert!(out.is_empty());
    }

    #[test]
    fn standard_input_commands_parse_and_unknown_lines_name_the_commands() {
        for (line, command) in [
            ("q", HostCommand::Stop),
            (" stop ", HostCommand::Stop),
            ("suspend", HostCommand::Suspend),
            ("resume", HostCommand::Resume),
            ("preshutdown", HostCommand::Preshutdown),
            ("session-change", HostCommand::SessionChange),
            ("reload", HostCommand::Reload),
        ] {
            assert_eq!(parse_command(line), Ok(Some(command)), "{line}");
        }
        assert_eq!(parse_command("  "), Ok(None));
        let e = parse_command("hibernate").expect_err("unknown");
        assert!(e.contains("suspend, resume, preshutdown"), "{e}");
    }

    /// `reload` reads `config.toml` again: a change reaches the providers as ConfigChanged; an unchanged file and a
    /// rejected file do not, and a rejected file names its line and column.
    #[test]
    fn reload_forwards_a_changed_configuration_and_keeps_it_when_rejected() {
        let dir = TestDir::new("host-reload");
        let data = dir.join("data");
        std::fs::create_dir(&data).expect("data dir");
        let file = data.join(config_file::FILE_NAME);
        std::fs::write(&file, "config_version = 1\n").expect("config");
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let args = ConsoleArgs {
            data_dir: data,
            pipe: None,
            broker_pipe: None,
            source: crate::cli::Source::None,
            interval_s: 3600,
            // Longer than the script takes, so that its stop ends the run.
            duration_s: Some(100),
            record: None,
            capture: crate::capture::CaptureArgs::default(),
            frame_target: None,
        };
        let (send, commands) = mpsc::channel();
        let shared = SharedOut::default();
        let host_out = shared.clone();
        let forwarded = {
            let seen = Arc::clone(&seen);
            move || {
                seen.lock()
                    .expect("lock")
                    .iter()
                    .filter(|s| **s == Seen::Event(RuntimeEvent::ConfigChanged))
                    .count()
            }
        };
        let changes = forwarded.clone();
        let script = std::thread::spawn(move || {
            let steps: [(&str, HostCommand); 4] = [
                ("config_version = 1\n", HostCommand::Reload),
                (
                    "config_version = 1\n[log]\nlevel = \"debug\"\n",
                    HostCommand::Reload,
                ),
                (
                    "config_version = 1\n[log]\nlevel = \"debug\"\nsize = 1\n",
                    HostCommand::Reload,
                ),
                ("", HostCommand::Stop),
            ];
            // Each file is written only after the host answered the reload before it (BC-2511: with a fixed pause,
            // a host slowed by a loaded PC read the third file for the second reload).
            assert!(
                shared.wait_for("loaded; log level", 1, Duration::from_secs(20)),
                "the host did not load its configuration: {}",
                shared.text()
            );
            for (answered, (text, command)) in steps.into_iter().enumerate() {
                assert!(
                    shared.wait_for("reload: ", answered, Duration::from_secs(20)),
                    "no answer to reload {answered}: {}",
                    shared.text()
                );
                if text.is_empty() {
                    // Item 601 (BC-87): the provider's thread takes the change after the host's answer, and a stop
                    // drops an event it has not taken. Without one within 20 s, the count below fails.
                    let asked = std::time::Instant::now();
                    while changes() == 0 && asked.elapsed() < Duration::from_secs(20) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                } else {
                    std::fs::write(&file, text).expect("config");
                }
                send.send(command).expect("send");
            }
        });
        let mut out = host_out.clone();
        run(
            &args,
            vec![Box::new(Recorder(Arc::clone(&seen)))],
            &|| false,
            &commands,
            &mut out,
            &crate::logging::null(),
        )
        .expect("host runs");
        script.join().expect("script");
        let out = host_out.text();
        assert!(out.contains("config.toml: loaded; log level info"), "{out}");
        assert!(out.contains("reload: configuration unchanged"), "{out}");
        assert!(out.contains("reload: changed; configuration "), "{out}");
        assert!(out.contains("loaded; log level debug"), "{out}");
        assert!(
            out.contains("reload: rejected, the previous configuration stays: ")
                && out.contains("line 4, column 1: unknown key `size` in [log]"),
            "{out}"
        );
        assert_eq!(forwarded(), 1, "only the changed file is forwarded: {out}");
    }

    /// The host logs to `<data-dir>\logs`: the start and stop events, the configuration, and a provider that
    /// stopped, with its detail sanitized; `[log] level = "warn"` leaves the info records out.
    #[test]
    fn the_host_logs_to_the_data_directory() {
        let dir = TestDir::new("host-logging");
        let data = dir.join("data");
        std::fs::create_dir(&data).expect("data dir");
        let args = ConsoleArgs {
            data_dir: data.clone(),
            pipe: None,
            broker_pipe: None,
            source: crate::cli::Source::None,
            interval_s: 3600,
            duration_s: None,
            record: None,
            capture: crate::capture::CaptureArgs::default(),
            frame_target: None,
        };
        let stop = stop_after_loop_start(Duration::from_millis(1600));
        let (_keep, commands) = mpsc::channel();
        let log = logging::console(&data);
        run(
            &args,
            vec![fake("gone", Behaviour::Unavailable)],
            &stop,
            &commands,
            &mut Vec::new(),
            &log,
        )
        .expect("host runs");
        let logs = data.join(logging::LOG_DIR);
        let text: String = std::fs::read_dir(&logs)
            .expect("log folder")
            .map(|e| std::fs::read_to_string(e.expect("entry").path()).expect("read"))
            .collect();
        assert!(
            text.contains(r"INFO  config: configuration <data>\config.toml: not present"),
            "{text}"
        );
        assert!(
            text.contains("INFO  host: console host started version="),
            "{text}"
        );
        assert!(
            text.contains("WARN  provider: provider gone: Unavailable"),
            "{text}"
        );
        assert!(
            text.contains("INFO  host: console host stopped (stop requested)"),
            "{text}"
        );
        // BC-129: the frame counts of the stop line reach the log (the service writes no stop line).
        assert!(
            text.contains("frames_accepted=") && text.contains("frames_rejected="),
            "{text}"
        );
        assert!(
            !text.contains(&data.display().to_string()),
            "the data directory is redacted"
        );

        std::fs::write(
            data.join(config_file::FILE_NAME),
            "config_version = 1\n[log]\nlevel = \"warn\"\n",
        )
        .expect("config");
        std::fs::remove_dir_all(&logs).expect("clear logs");
        let stop = stop_after_loop_start(Duration::from_millis(300));
        let log = logging::console(&data);
        run(&args, Vec::new(), &stop, &commands, &mut Vec::new(), &log).expect("host runs");
        let text: String = std::fs::read_dir(&logs)
            .expect("log folder")
            .map(|e| std::fs::read_to_string(e.expect("entry").path()).expect("read"))
            .collect();
        // Records before the level was read are kept for the file; the later info records are not written.
        assert!(!text.contains("console host started"), "{text}");
    }

    /// The writer thread's errors and disk-full transitions are logged once each.
    #[test]
    fn store_errors_are_logged_once_per_change() {
        let memory = perfy_model::log::Memory::default();
        let log = crate::logging::null();
        log.set_level(Level::Debug);
        log.add_target(Box::new(memory.clone()), Level::Debug, false);
        let mut watch = StoreWatch::default();
        let mut st = perfy_store::writer_thread::WriterStatus::default();
        watch.check(&st, &log);
        st.last_error = Some("database is locked".to_owned());
        watch.check(&st, &log);
        watch.check(&st, &log);
        st.disk_full_since = Some(perfy_model::time::Timestamp::from_secs(0));
        watch.check(&st, &log);
        st.disk_full_since = None;
        st.last_error = Some("disk I/O error".to_owned());
        watch.check(&st, &log);
        let lines: Vec<String> = memory
            .lines()
            .iter()
            .map(|l| {
                l.split_once(' ')
                    .map(|(_, r)| r.to_owned())
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(
            lines,
            [
                "ERROR store: database is locked",
                "ERROR store: disk full: samples are kept in memory until space is free",
                "ERROR store: disk I/O error",
                "WARN  store: disk space is back: samples are written again",
            ]
        );
    }

    /// Item 301: each state of the repair of the stored Ryzen Master records is logged once, the dry run with its
    /// counts and span before the record of what was changed.
    #[test]
    fn the_rmsdk_repair_is_logged_once_per_state() {
        use perfy_model::time::Timestamp;
        use perfy_store::rmsdk_repair::{Counts, Progress};
        let memory = perfy_model::log::Memory::default();
        let log = crate::logging::null();
        log.set_level(Level::Debug);
        log.add_target(Box::new(memory.clone()), Level::Debug, false);
        let mut watch = StoreWatch::default();
        let mut st = perfy_store::writer_thread::WriterStatus::default();
        let cover = Timestamp::from_secs(1_794_000_000);
        let plan = Counts {
            unfilled: 1_239,
            high_limit: 1,
            samples: 11_152,
            chunks: 9,
            days: 1,
            first: Some(Timestamp::from_secs(1_793_900_000)),
            last: Some(Timestamp::from_secs(1_793_901_239)),
            reported: perfy_model::rmsdk::FIELDS.into_iter().fold(
                perfy_model::rmsdk::Reported::NONE,
                perfy_model::rmsdk::Reported::with,
            ),
            ..Counts::default()
        };
        for progress in [
            Progress::Waiting { cover },
            Progress::Planned { cover, plan },
            Progress::Done {
                cover: Some(cover),
                plan,
                done: Counts { rollups: 9, ..plan },
                peak_bytes: 9_926_806,
            },
            Progress::Failed {
                error: "SQLite: disk I/O error".to_owned(),
            },
            // Review L1: a plan the guard holds is logged at Warn with its counts.
            Progress::Held {
                cover,
                plan: Counts {
                    judged: 2_000,
                    days_over_half: 1,
                    ..plan
                },
            },
            // Review I5: a cover capped at the writer's clock is logged at Warn with the stored tick after it.
            Progress::Capped {
                cover,
                latest: Timestamp::from_secs(1_820_000_000),
            },
            // Integration security review I2: a clock behind the stored records, at Warn with the latest stored tick.
            Progress::ClockBehind { latest: cover },
        ] {
            st.repair = Some(progress);
            watch.check(&st, &log);
            watch.check(&st, &log);
        }
        let lines: Vec<String> = memory
            .lines()
            .iter()
            .map(|l| {
                l.split_once(' ')
                    .map(|(_, r)| r.to_owned())
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(lines.len(), 7, "{lines:#?}");
        assert!(
            lines[0].starts_with("INFO  store: rmsdk repair: waiting")
                && lines[0].ends_with("cover=2026-11-06T21:20:00Z"),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].starts_with("INFO  store: rmsdk repair, dry run")
                && lines[1].contains(" refused=1240 every_reading_0=1239 ")
                && lines[1].contains(" samples=11152 chunks=9 days=1 ")
                && lines[1].contains(" first=2026-11-05T17:33:20Z last=2026-11-05T17:53:59Z")
                // Item 305: the refusals for a single limit below 0; item 304: for a reading of 0 in a reported
                // field, and those fields.
                && lines[1].contains(" out_of_range=0 negative_limit=0 reported_zero=0 dropped=0 ")
                && lines[1].contains(
                    " reported=cpu.tctl,cpu.ppt,cpu.tdc,cpu.edc,cpu.voltage.core,cpu.voltage.soc"
                ),
            "{}",
            lines[1]
        );
        assert!(
            lines[2].starts_with("INFO  store: rmsdk repair done")
                && lines[2].contains(" samples=11152 ")
                && lines[2].contains(
                    " planned_samples=11152 rollups=9 rollups_kept=0 peak_bytes=9926806 "
                ),
            "{}",
            lines[2]
        );
        assert!(
            lines[3].starts_with("WARN  store: rmsdk repair stopped until the next start")
                && lines[3].contains("error=\"SQLite: disk I/O error\""),
            "{}",
            lines[3]
        );
        assert!(
            lines[4].starts_with("WARN  store: rmsdk repair held")
                && lines[4].contains(" refused=1240 ")
                && lines[4].contains(" judged=2000 days_over_half=1 "),
            "{}",
            lines[4]
        );
        assert!(
            lines[5].starts_with("WARN  store: rmsdk repair: the cover is capped")
                && lines[5].contains("cover=2026-11-06T21:20:00Z latest=2027-09-03T"),
            "{}",
            lines[5]
        );
        assert!(
            lines[6].starts_with(
                "WARN  store: rmsdk repair: the writer's clock is behind the stored records"
            ) && lines[6].ends_with("latest=2026-11-06T21:20:00Z"),
            "{}",
            lines[6]
        );
    }

    /// What the recording provider saw, in order.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Seen {
        Tick,
        Event(RuntimeEvent),
    }

    struct Recorder(Arc<std::sync::Mutex<Vec<Seen>>>);

    /// The host's output, readable by a test script while the host runs.
    #[derive(Clone, Default)]
    struct SharedOut(Arc<std::sync::Mutex<Vec<u8>>>);

    impl SharedOut {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("lock")).into_owned()
        }

        /// Waits until the output holds `count` occurrences of `marker`, at most `limit`.
        fn wait_for(&self, marker: &str, count: usize, limit: Duration) -> bool {
            let start = std::time::Instant::now();
            while self.text().matches(marker).count() < count {
                if start.elapsed() > limit {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            true
        }
    }

    impl Write for SharedOut {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("lock").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Provider for Recorder {
        fn source(&self) -> &str {
            "rec"
        }

        fn describe(&self) -> Vec<SeriesDesc> {
            vec![desc("rec", "test.load", Unit::Ratio, 0.001)]
        }

        fn cadence(&self) -> Cadence {
            Cadence::FAST_1S
        }

        fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
            self.0.lock().expect("lock").push(Seen::Tick);
            out.put(0, 0.25);
            Ok(())
        }

        fn on_event(&mut self, event: &RuntimeEvent) {
            self.0.lock().expect("lock").push(Seen::Event(*event));
        }
    }

    /// testing.md "Lifecycle via stdin": suspend is acknowledged after the flush and pauses sampling; resume
    /// reaches the provider (its re-baseline) before sampling restarts; preshutdown stops through the clean
    /// stop path.
    #[test]
    fn suspend_resume_and_preshutdown_commands_drive_the_runtime() {
        let dir = TestDir::new("host-lifecycle");
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let args = ConsoleArgs {
            data_dir: dir.join("data"),
            pipe: None,
            broker_pipe: None,
            source: crate::cli::Source::None,
            interval_s: 3600,
            duration_s: Some(30),
            record: None,
            capture: crate::capture::CaptureArgs::default(),
            frame_target: None,
        };
        let (send, commands) = mpsc::channel();
        // The script follows what the provider saw, not fixed delays from before the host's setup (BC-87: under
        // load the setup took longer than the first delay, and Suspend came before any tick).
        let script = {
            let seen = Arc::clone(&seen);
            std::thread::spawn(move || {
                let wait_for = |what: &dyn Fn(&[Seen]) -> bool| {
                    let end = Instant::now() + Duration::from_secs(30);
                    while !what(&seen.lock().expect("lock")) && Instant::now() < end {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                };
                wait_for(&|s| s.contains(&Seen::Tick));
                send.send(HostCommand::Suspend).expect("send");
                // Suspended for 2.5 s: no tick may reach the provider.
                std::thread::sleep(Duration::from_millis(2_500));
                send.send(HostCommand::SessionChange).expect("send");
                send.send(HostCommand::Resume).expect("send");
                wait_for(&|s| {
                    s.iter()
                        .position(|x| *x == Seen::Event(RuntimeEvent::Resume))
                        .is_some_and(|r| s[r..].contains(&Seen::Tick))
                });
                send.send(HostCommand::Preshutdown).expect("send");
            })
        };
        let mut out = Vec::new();
        run(
            &args,
            vec![Box::new(Recorder(Arc::clone(&seen)))],
            &|| false,
            &commands,
            &mut out,
            &crate::logging::null(),
        )
        .expect("host runs");
        script.join().expect("script");
        let out = String::from_utf8(out).expect("UTF-8");
        assert!(out.contains("suspend: flushed, sampling paused"), "{out}");
        assert!(out.contains("session-change: no agent hub"), "{out}");
        assert!(out.contains("stopped (preshutdown)"), "{out}");
        let seen = seen.lock().expect("lock").clone();
        let suspend = seen
            .iter()
            .position(|s| *s == Seen::Event(RuntimeEvent::Suspend))
            .unwrap_or_else(|| panic!("no Suspend reached the provider: {seen:?}"));
        let resume = seen
            .iter()
            .position(|s| *s == Seen::Event(RuntimeEvent::Resume))
            .unwrap_or_else(|| panic!("no Resume reached the provider: {seen:?}"));
        assert!(suspend < resume, "{seen:?}");
        assert!(
            !seen[suspend..resume].contains(&Seen::Tick),
            "no tick while suspended: {seen:?}"
        );
        let ticks_before = seen[..resume].iter().filter(|s| **s == Seen::Tick).count();
        let ticks_after = seen[resume..].iter().filter(|s| **s == Seen::Tick).count();
        assert!(ticks_before >= 1 && ticks_after >= 1, "{seen:?}");
    }
}
