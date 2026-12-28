//! The service entry point: `perfy-collector --service` (architecture.md §3.1, §3.1.1).
//!
//! - Only the service control manager starts it, as the installed service `Perfy`. Started any other way the
//!   dispatcher fails with ERROR_FAILED_SERVICE_CONTROLLER_CONNECT and the process exits with code 1063 and a
//!   message pointing to the console host ([`outside_scm_message`]).
//! - The SCM adapter is `perfy_win::service` (status state machine, decoding, refusal of controls outside
//!   [`ACCEPTED`] and of codes 128 and above). [`ScmCommands`] maps the accepted controls to the console host's
//!   standard-input commands ([`command_for`]) and sends them to the same host code ([`crate::host::run_with`]):
//!   STOP is `q`, PRESHUTDOWN (and SHUTDOWN) is `preshutdown`, PARAMCHANGE is `reload`, a session change is
//!   `session-change`, the power events `PBT_APMSUSPEND` and `PBT_APMRESUMEAUTOMATIC` are `suspend` and
//!   `resume` (`perfy_win::suspend::event_for`, as for the console host's notifications). The handler holds a
//!   suspend until the host flushed, at most [`SUSPEND_HOLD`] (Windows allows about 2 s).
//! - The body runs the host on the service layout ([`crate::layout::Layout::service`]): data in
//!   `C:\ProgramData\Perfy\data`, `config.toml` and `logs` in `C:\ProgramData\Perfy`; nothing is created. The
//!   stop path is the console host's (runtime, then the writer's final commit), reported as STOP_PENDING with
//!   advancing checkpoints until STOPPED.
//! - Before anything else the body checks the token's privileges and the image path ([`start_checks`],
//!   [`crate::startcheck`]), then verifies `C:\ProgramData\Perfy`, `data` and `logs` ([`verify_tree`],
//!   [`crate::programdata`]: exact descriptors, no reparse point, never repaired); a failure is an event and a
//!   service-specific exit code. The reader SIDs come from `HKLM\SOFTWARE\Perfy` ([`readers`]); the host then
//!   serves `\\.\pipe\Perfy.Ui.v1` with the production descriptor ([`crate::ipc::PipeSpec::Service`]).
//! - Exit codes reported to the SCM as service-specific errors: [`exit`].

use crate::cli::{ConsoleArgs, Source};
use crate::host::{self, HostCommand};
use crate::ipc::PipeSpec;
use crate::layout::{Layout, ServicePaths, SuspendAck};
use crate::programdata::{self, Trust, VerifiedTree};
use crate::{logging, runtime, startcheck};
use perfy_collect::provider::Provider;
use perfy_model::log::{Level, Logger};
use perfy_win::service::{self as scm, Control, ControlHandler, Core, NO_ERROR};
use perfy_win::suspend::PowerEvent;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

/// The service name (architecture.md §3.1).
pub const SERVICE_NAME: &str = "Perfy";

/// The controls the collector service accepts while running.
pub const ACCEPTED: u32 = scm::ACCEPT_STOP
    | scm::ACCEPT_SHUTDOWN
    | scm::ACCEPT_PRESHUTDOWN
    | scm::ACCEPT_PARAMCHANGE
    | scm::ACCEPT_POWEREVENT
    | scm::ACCEPT_SESSIONCHANGE;

/// How long the control handler holds a suspend for the host's flush.
pub const SUSPEND_HOLD: Duration = Duration::from_millis(1_800);

/// Seconds between two status lines of the service host (they go nowhere; the log has the events).
const STATUS_INTERVAL_S: u64 = 3600;

/// Service-specific exit codes (reported with ERROR_SERVICE_SPECIFIC_ERROR, 1066).
pub mod exit {
    /// The host failed to start or stopped with an error (logged).
    pub const HOST_FAILED: u32 = 1;
    /// The token holds a privilege other than SeChangeNotifyPrivilege (TM-33).
    pub const PRIVILEGES: u32 = 2;
    /// The image is not the installed `C:\Program Files\Perfy\perfy-collector.exe`, or fails the file and
    /// ancestor checks (TM-35).
    pub const IMAGE: u32 = 3;
    /// `C:\ProgramData\Perfy`, `data` or `logs` differs from the installed descriptors or is a reparse point
    /// (`UnsafeDirectoryAcl`, TM-40).
    pub const UNSAFE_DIRECTORY: u32 = 4;
    /// No valid reader SID in `HKLM\SOFTWARE\Perfy` (`ReaderSid`, written by the installer): the UI pipe would
    /// have no reader.
    pub const NO_READER: u32 = 5;
    /// A process mitigation of `perfy_win::process::COLLECTOR_MITIGATIONS` could not be set or did not read
    /// back (SG2-16).
    pub const MITIGATIONS: u32 = 6;
    /// `HKLM\SOFTWARE\Perfy` is not owned by SYSTEM or Administrators, or another trustee may write it (SG2
    /// B1-F03).
    pub const UNSAFE_SETTINGS: u32 = 7;
}

/// The admin-only settings key the installer writes (architecture.md §4; exact layout fixed with the MSI).
pub const SETTINGS_KEY: &str = r"SOFTWARE\Perfy";
/// The value holding the reader SIDs (`REG_SZ` or `REG_MULTI_SZ`; MSI property `READER_SID`).
pub const READER_VALUE: &str = "ReaderSid";

/// Most reader SIDs (the installer writes one).
pub const MAX_READERS: usize = 4;

/// The settings key as `perfy_win::reg::hklm_key_strings` read it (descriptor and `ReaderSid` through one
/// handle), checked like `config.toml` (SG2 B1-F03): the owner is one of `trusted` (SYSTEM, Administrators) and
/// no other trustee holds a write right on the key; then the value. A missing key is a missing value.
pub fn settings_key(
    found: Result<Option<perfy_win::reg::KeyStrings>, String>,
    trusted: &[&str],
) -> Result<Option<Vec<String>>, (u32, String)> {
    let found = found.map_err(|e| (exit::NO_READER, format!(r"HKLM\{SETTINGS_KEY}: {e}")))?;
    let Some(perfy_win::reg::KeyStrings { descriptor, value }) = found else {
        return Ok(None);
    };
    let unsafe_key = |why: String| {
        (
            exit::UNSAFE_SETTINGS,
            format!(r"HKLM\{SETTINGS_KEY}: {why}"),
        )
    };
    let parsed = perfy_win::secdesc::parse(&descriptor)
        .ok_or_else(|| unsafe_key("malformed security descriptor".to_owned()))?;
    perfy_win::secdesc::key_writable_only_by(&parsed, trusted)
        .map_err(|problem| unsafe_key(problem.to_string()))?;
    Ok(value)
}

/// The reader SIDs read from the settings key: at least one and at most [`MAX_READERS`], no duplicate, each a
/// user account SID (ipc.md §6.1). `kind_of` resolves a SID to its `SID_NAME_USE` (`LookupAccountSidW`): a SID
/// that resolves to anything but a user (a group or alias such as `...-513`) is refused (SG2 B1-F03); a SID that
/// does not resolve is accepted (the installer checked it; a domain account may not resolve while offline).
pub fn readers(
    found: Result<Option<Vec<String>>, String>,
    kind_of: &dyn Fn(&str) -> Result<Option<i32>, String>,
) -> Result<Vec<String>, (u32, String)> {
    let missing = || {
        (
            exit::NO_READER,
            format!(
                r"no reader: HKLM\{SETTINGS_KEY} {READER_VALUE} is missing or empty (written by the installer)"
            ),
        )
    };
    let list: Vec<String> = found
        .map_err(|e| {
            (
                exit::NO_READER,
                format!(r"HKLM\{SETTINGS_KEY} {READER_VALUE}: {e}"),
            )
        })?
        .ok_or_else(missing)?
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if list.is_empty() {
        return Err(missing());
    }
    let refs: Vec<&str> = list.iter().map(String::as_str).collect();
    let refused = |why: String| {
        (
            exit::NO_READER,
            format!(r"HKLM\{SETTINGS_KEY} {READER_VALUE}: {why}"),
        )
    };
    perfy_ipc::sddl::ui_pipe(perfy_ipc::sddl::PERFY_SERVICE, &refs)
        .map_err(|e| refused(e.to_string()))?;
    if list.len() > MAX_READERS {
        return Err(refused(format!(
            "{} readers, at most {MAX_READERS}",
            list.len()
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    for sid in &list {
        if !seen.insert(sid.to_ascii_uppercase()) {
            return Err(refused(format!("{sid} is listed twice")));
        }
        if let Ok(Some(kind)) = kind_of(sid)
            && kind != perfy_win::account::SID_TYPE_USER
        {
            return Err(refused(format!(
                "{sid} is not a user account (SID type {kind})"
            )));
        }
    }
    Ok(list)
}

/// The console host's command for an SCM control, if the control has one.
pub fn command_for(control: Control) -> Option<HostCommand> {
    match control {
        Control::Stop => Some(HostCommand::Stop),
        Control::Shutdown | Control::Preshutdown => Some(HostCommand::Preshutdown),
        Control::ParamChange => Some(HostCommand::Reload),
        Control::SessionChange { .. } => Some(HostCommand::SessionChange),
        Control::Power { event } => match perfy_win::suspend::event_for(event)? {
            PowerEvent::Suspend => Some(HostCommand::Suspend),
            PowerEvent::Resume => Some(HostCommand::Resume),
        },
        Control::Interrogate | Control::Other(_) => None,
    }
}

/// The service's control handler: forwards the accepted controls to the host as commands.
pub struct ScmCommands {
    send: Mutex<mpsc::Sender<HostCommand>>,
    ack: Arc<SuspendAck>,
    hold: Duration,
}

impl ScmCommands {
    /// The handler, the receiving end for the host, and the suspend acknowledgement the host signals.
    pub fn new(hold: Duration) -> (ScmCommands, mpsc::Receiver<HostCommand>, Arc<SuspendAck>) {
        let (send, receive) = mpsc::channel();
        let ack = Arc::new(SuspendAck::default());
        (
            ScmCommands {
                send: Mutex::new(send),
                ack: Arc::clone(&ack),
                hold,
            },
            receive,
            ack,
        )
    }
}

impl ControlHandler for ScmCommands {
    fn control(&self, control: Control) -> u32 {
        let Some(command) = command_for(control) else {
            return NO_ERROR;
        };
        let seen = self.ack.count();
        let sent = self
            .send
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(command)
            .is_ok();
        if sent && command == HostCommand::Suspend {
            // A suspend not acknowledged in time is let through: the host logs it.
            self.ack.wait_beyond(seen, self.hold);
        }
        NO_ERROR
    }
}

/// The host arguments of the service on `paths`.
pub fn service_args(paths: &ServicePaths, source: Source) -> ConsoleArgs {
    ConsoleArgs {
        data_dir: paths.data(),
        pipe: None,
        broker_pipe: None,
        source,
        // The service never records traces (`--record` is a console-host option).
        record: None,
        // Nor uses the capture options (`--lossless`, `--until`, `--min-free-gb`: console host only).
        capture: crate::capture::CaptureArgs::default(),
        interval_s: STATUS_INTERVAL_S,
        duration_s: None,
        frame_target: None,
    }
}

/// The service body: runs the host on `layout` until a stop command; returns the service-specific exit code.
pub fn serve(
    layout: &Layout,
    args: &ConsoleArgs,
    providers: Vec<Box<dyn Provider>>,
    commands: &mpsc::Receiver<HostCommand>,
    log: &Arc<Logger>,
) -> u32 {
    match host::run_with(
        layout,
        args,
        providers,
        &|| false,
        commands,
        &mut std::io::sink(),
        log,
    ) {
        Ok(()) => 0,
        Err(e) => {
            if !e.is_empty() {
                log.event(Level::Error, "service", &e, &[]);
            }
            exit::HOST_FAILED
        }
    }
}

/// The checks before anything runs ([`crate::startcheck`]): the token's privileges, then the image.
pub fn start_checks(
    privileges: Result<Vec<(String, u32)>, String>,
    image: &std::path::Path,
) -> Result<(), (u32, String)> {
    privileges
        .and_then(|p| startcheck::privileges(&p))
        .map_err(|e| (exit::PRIVILEGES, e))?;
    startcheck::image(image, startcheck::INSTALL_DIR, startcheck::IMAGE_NAME)
        .map_err(|e| (exit::IMAGE, e))
}

/// Verifies the service's tree ([`crate::programdata`]); the folders stay held while the result lives.
pub fn verify_tree(paths: &ServicePaths, trust: &Trust) -> Result<VerifiedTree, (u32, String)> {
    programdata::verify(paths, trust)
        .map_err(|why| (exit::UNSAFE_DIRECTORY, format!("UnsafeDirectoryAcl: {why}")))
}

/// The service body around its start checks (SG2 B2-F06): RUNNING is reported only once `checks` passed, so a
/// refused start goes from START_PENDING to STOPPED with its exit code and `StartService` (the installer's
/// `ServiceControl Start`) sees it; a refusal is one `Error` event.
pub fn start_then_serve<T>(
    core: &Core,
    log: &Logger,
    checks: impl FnOnce() -> Result<T, (u32, String)>,
    serve: impl FnOnce(T) -> u32,
) -> u32 {
    match checks() {
        Ok(passed) => {
            core.running();
            serve(passed)
        }
        Err((code, why)) => {
            log.event(
                Level::Error,
                "service",
                &format!("start refused: {why}"),
                &[],
            );
            code
        }
    }
}

/// The production body: the start checks, then the installed tree with the native providers. `unmitigated` is
/// the reason the process mitigations failed in `main`, if they did: the start is then refused.
fn production(
    core: &Core,
    commands: &mpsc::Receiver<HostCommand>,
    ack: Arc<SuspendAck>,
    unmitigated: Option<String>,
) -> u32 {
    let paths = ServicePaths::production();
    let log = logging::service(&paths.data());
    logging::install_panic_hook(Arc::clone(&log));
    // First, so that a refused start reaches the event log (when the installer registered the source).
    // #145: the source names .NET's message file in the Windows folder (TM-39); not used when it cannot be named.
    logging::attach_event_log(
        &log,
        SERVICE_NAME,
        &perfy_win::eventlog::expected_message_file().unwrap_or_default(),
    );
    let checks = || {
        if let Some(why) = unmitigated {
            return Err((exit::MITIGATIONS, format!("process mitigations: {why}")));
        }
        let privileges = perfy_win::process::token_dump()
            .map(|t| t.privileges)
            .map_err(|e| format!("the service token cannot be read: {e}"));
        let image = std::env::current_exe().unwrap_or_default();
        let tree = start_checks(privileges, &image)
            .and_then(|()| verify_tree(&paths, &Trust::production()))?;
        let key =
            perfy_win::reg::hklm_key_strings(SETTINGS_KEY, READER_VALUE).map_err(|e| e.to_string());
        let found = settings_key(
            key,
            &[
                perfy_win::secdesc::SYSTEM,
                perfy_win::secdesc::ADMINISTRATORS,
            ],
        )?;
        let kind_of = |sid: &str| {
            perfy_win::account::lookup_sid(sid)
                .map(|a| a.map(|a| a.kind))
                .map_err(|e| e.to_string())
        };
        readers(Ok(found), &kind_of).map(|r| (tree, r))
    };
    start_then_serve(core, &log, checks, |(_tree, readers)| {
        let mut layout = Layout::service(&paths, ack);
        layout.pipe = Some(PipeSpec::Service { readers });
        // The agent pipe `Perfy.Agent.v1` (M4a, ipc.md §7), with the UI pipe's descriptor and readers.
        let agents = Arc::new(crate::agent_hub::AgentHub::new(
            crate::agent_hub::DEFAULT_CONFIGURE,
        ));
        layout.agents = Some(Arc::clone(&agents));
        let mut skipped = Vec::new();
        let mut providers = runtime::providers(&Source::Native, &mut skipped);
        // The same list as the console host's (BC-2926: this one lacked `nvml`).
        providers.extend(crate::agent_hub::providers(&agents));
        // G-01: the System log's hardware-error and crash events, read as NT SERVICE\Perfy (the channel's access
        // list admits the SERVICE group, S-1-5-6, to read; a refusal leaves the source Unavailable with its reason).
        let system_log = crate::system_log::Link::default();
        providers.push(crate::system_log::provider(&system_log));
        layout.system_log = Some(system_log);
        // The broker's Ryzen Master and PawnIO values, when the Broker feature installed the broker service (M4b,
        // M9.7).
        // SIDE-01: without the broker service the two sources get no status entry, as before: BrokerNotRunning is
        // a failure in the window's Sources table, and the Broker feature is optional (a decision for the user).
        // Item 619: a failed query of the service manager lists both, with that failure as their detail.
        match crate::broker_client::service_providers(&layout.recording, &mut skipped) {
            Ok(p) => providers.extend(p),
            Err(e) => skipped.push(format!("providers rmsdk and pawnio not started: {e}")),
        }
        // TM-59, SG5-01: the PawnIO device must not open for this non-admin account.
        if let Some(warning) = crate::broker_client::pawnio_exposure_warning(
            perfy_win::exposure::check(perfy_win::exposure::PAWNIO_DEVICE),
        ) {
            skipped.push(warning);
        }
        // Frame timing, when the FrameTiming feature installed PresentMon (M8): the classifier names the target.
        match crate::frametiming::service_capture() {
            Ok((timing, provider)) => {
                crate::frametiming::log_notes(&timing, &log);
                providers.push(provider);
                layout.frame_timing = Some(timing);
            }
            Err(e) => {
                skipped.push(format!("provider presentmon not started: {e}"));
                providers.push(Box::new(perfy_collect::provider::Unstarted::new(
                    perfy_collect::frametiming::provider::SOURCE,
                    &e,
                )));
            }
        }
        for line in &skipped {
            log.warn("provider", line);
        }
        // 487 (R475-F3): a data tree setup set aside (Perfy.quarantine-*) is named at each start, so the history
        // it holds is not lost silently; the window names it too (About, Perfy health).
        if let Some(line) = programdata::set_aside_warning(&paths) {
            log.warn("data", &line);
        }
        serve(
            &layout,
            &service_args(&paths, Source::Native),
            providers,
            commands,
            &log,
        )
    })
}

/// The message for a dispatcher that did not start.
pub fn outside_scm_message(e: &perfy_win::Error) -> String {
    if e.code().map(|(_, c)| c) == Some(scm::ERROR_FAILED_SERVICE_CONTROLLER_CONNECT) {
        "perfy-collector --service: not started by the service control manager (error 1063, \
         ERROR_FAILED_SERVICE_CONTROLLER_CONNECT). --service runs only as the installed service Perfy; for \
         development use --console --data-dir <dir>"
            .to_owned()
    } else {
        format!("perfy-collector --service: the service dispatcher failed: {e}")
    }
}

/// `perfy-collector --service`: returns the process exit code (0 after the service stopped; 1063 outside the
/// SCM; 1 for another dispatcher failure). `unmitigated`: why the process mitigations failed, if they did.
pub fn run(unmitigated: Option<String>) -> i32 {
    let (handler, commands, ack) = ScmCommands::new(SUSPEND_HOLD);
    let body: scm::Body =
        Box::new(move |core: &Core| production(core, &commands, ack, unmitigated));
    match scm::run_with(SERVICE_NAME, ACCEPTED, Arc::new(handler), body) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("{}", outside_scm_message(&e));
            match e.code() {
                Some((_, scm::ERROR_FAILED_SERVICE_CONTROLLER_CONNECT)) => 1063,
                _ => 1,
            }
        }
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
