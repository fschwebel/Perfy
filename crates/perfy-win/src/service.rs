//! Service mode (SG1-F17, M3b.1): runs one body as the only service of the process
//! (`SERVICE_WIN32_OWN_PROCESS`) through `StartServiceCtrlDispatcherW`, registers a control handler with
//! `RegisterServiceCtrlHandlerExW` and reports the status to the SCM (START_PENDING, RUNNING,
//! STOP_PENDING with advancing checkpoints, STOPPED with the exit code). The body reports RUNNING itself
//! ([`Core::running`]) once its start checks passed, so a refused start goes from START_PENDING to STOPPED and
//! `StartService` callers see the refusal (SG2 B2-F06).
//!
//! The status logic is [`Core`], a state machine without FFI: it takes decoded [`Control`]s, refuses every
//! control the service did not accept and every unknown or user-defined code (128 and above, threat model
//! TM-34), records stop requests, reports through a [`Reporter`] and forwards the accepted controls to the
//! service's [`ControlHandler`]. The SCM adapter ([`run_with`]) only decodes the raw control (event type,
//! session id) and feeds the core, so tests drive the same core with a recording reporter (a fake
//! dispatcher).
//!
//! The control handler must not block; a [`ControlHandler`] may wait a bounded time where Windows allows it
//! (about 2 s for a suspend). After a stop request a thread advances the STOP_PENDING checkpoint every
//! [`STOP_PULSE`] until STOPPED is reported or [`STOP_PULSES`] were sent, so a clean stop that takes longer
//! than one wait hint is not taken for a hang. Panics in the body or in the handler are caught at the FFI
//! boundary (BC-18): a panic in the body stops the service with [`EXIT_PANIC`].

use crate::error::{Error, Result};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_PARAMCHANGE, SERVICE_ACCEPT_POWEREVENT,
    SERVICE_ACCEPT_PRESHUTDOWN, SERVICE_ACCEPT_SESSIONCHANGE, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_PARAMCHANGE,
    SERVICE_CONTROL_POWEREVENT, SERVICE_CONTROL_PRESHUTDOWN, SERVICE_CONTROL_SESSIONCHANGE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_TABLE_ENTRYW,
    SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
};

pub use windows_sys::Win32::System::Services::{
    SERVICE_ACCEPT_PARAMCHANGE as ACCEPT_PARAMCHANGE,
    SERVICE_ACCEPT_POWEREVENT as ACCEPT_POWEREVENT,
    SERVICE_ACCEPT_PRESHUTDOWN as ACCEPT_PRESHUTDOWN,
    SERVICE_ACCEPT_SESSIONCHANGE as ACCEPT_SESSIONCHANGE,
    SERVICE_ACCEPT_SHUTDOWN as ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP as ACCEPT_STOP,
};
/// The status record and the states a [`Reporter`] sees.
pub use windows_sys::Win32::System::Services::{
    SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOP_PENDING, SERVICE_STOPPED,
};

/// `NO_ERROR`: the control was handled.
pub const NO_ERROR: u32 = 0;
/// `ERROR_CALL_NOT_IMPLEMENTED`: the answer to a control the service does not handle.
pub const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
/// `ERROR_SERVICE_SPECIFIC_ERROR`: the Win32 exit code when the service-specific code is not zero.
pub const ERROR_SERVICE_SPECIFIC_ERROR: u32 = 1066;
/// `ERROR_FAILED_SERVICE_CONTROLLER_CONNECT`: the process was not started by the SCM.
pub const ERROR_FAILED_SERVICE_CONTROLLER_CONNECT: u32 = 1063;
/// `ERROR_SERVICE_ALREADY_RUNNING`: the dispatcher was started twice in this process.
pub const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
/// Service-specific exit code reported when the service body panicked.
pub const EXIT_PANIC: u32 = 0xDEAD;
/// Wait hint of START_PENDING and STOP_PENDING (equal to the collector's preshutdown timeout, architecture.md
/// §3.1).
pub const WAIT_HINT_MS: u32 = 10_000;
/// Interval of the STOP_PENDING checkpoint pulse.
pub const STOP_PULSE: Duration = Duration::from_secs(2);
/// Most checkpoint pulses after a stop request (60 s): a stop that takes longer is left to the SCM's timeout.
pub const STOP_PULSES: u32 = 30;

/// `PBT_APMSUSPEND`: the system is about to sleep or hibernate.
pub const PBT_APMSUSPEND: u32 = 4;
/// `PBT_APMRESUMESUSPEND`: resumed with a user present (follows `PBT_APMRESUMEAUTOMATIC`).
pub const PBT_APMRESUMESUSPEND: u32 = 7;
/// `PBT_APMRESUMEAUTOMATIC`: resumed (sent on every resume).
pub const PBT_APMRESUMEAUTOMATIC: u32 = 0x12;

/// The controls the probe service accepts (SG1-F17): STOP and SHUTDOWN.
pub const ACCEPT_STOP_SHUTDOWN: u32 = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;

/// The function a simple service runs; it returns the service-specific exit code (0 = success). It should
/// check [`StopRequest::requested`] between steps of long work.
pub type ServiceFn = fn(&StopRequest) -> u32;

/// The body of a service run by [`run_with`]: it gets the core and returns the service-specific exit code.
pub type Body = Box<dyn FnOnce(&Core) -> u32 + Send>;

/// Set when the SCM asked the service to stop (STOP, SHUTDOWN or PRESHUTDOWN).
#[derive(Debug, Default)]
pub struct StopRequest(AtomicBool);

impl StopRequest {
    pub fn requested(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// A decoded service control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Stop,
    Shutdown,
    /// SERVICE_CONTROL_PRESHUTDOWN: the system shuts down; the SCM waits up to the preshutdown timeout.
    Preshutdown,
    Interrogate,
    /// SERVICE_CONTROL_PARAMCHANGE: the service's parameters (its configuration file) changed.
    ParamChange,
    /// SERVICE_CONTROL_POWEREVENT with its `PBT_*` event type.
    Power {
        event: u32,
    },
    /// SERVICE_CONTROL_SESSIONCHANGE with its `WTS_*` event type and the session id (`None` when the
    /// event data was missing or malformed).
    SessionChange {
        event: u32,
        session: Option<u32>,
    },
    /// Any other code, user-defined codes (128-255) included: never handled.
    Other(u32),
}

impl Control {
    /// Decodes a raw control; `session` is the session id read from the event data of a session change.
    pub fn decode(control: u32, event_type: u32, session: Option<u32>) -> Control {
        match control {
            SERVICE_CONTROL_STOP => Control::Stop,
            SERVICE_CONTROL_SHUTDOWN => Control::Shutdown,
            SERVICE_CONTROL_PRESHUTDOWN => Control::Preshutdown,
            SERVICE_CONTROL_INTERROGATE => Control::Interrogate,
            SERVICE_CONTROL_PARAMCHANGE => Control::ParamChange,
            SERVICE_CONTROL_POWEREVENT => Control::Power { event: event_type },
            SERVICE_CONTROL_SESSIONCHANGE => Control::SessionChange {
                event: event_type,
                session,
            },
            other => Control::Other(other),
        }
    }

    /// The `SERVICE_ACCEPT_*` bit the service must have announced to receive this control (`None`:
    /// INTERROGATE, always answered; `Some(0)`: never handled).
    pub fn accept_bit(self) -> Option<u32> {
        match self {
            Control::Stop => Some(SERVICE_ACCEPT_STOP),
            Control::Shutdown => Some(SERVICE_ACCEPT_SHUTDOWN),
            Control::Preshutdown => Some(SERVICE_ACCEPT_PRESHUTDOWN),
            Control::Interrogate => None,
            Control::ParamChange => Some(SERVICE_ACCEPT_PARAMCHANGE),
            Control::Power { .. } => Some(SERVICE_ACCEPT_POWEREVENT),
            Control::SessionChange { .. } => Some(SERVICE_ACCEPT_SESSIONCHANGE),
            Control::Other(_) => Some(0),
        }
    }

    /// STOP, SHUTDOWN and PRESHUTDOWN: the service must stop.
    pub fn is_stop(self) -> bool {
        matches!(
            self,
            Control::Stop | Control::Shutdown | Control::Preshutdown
        )
    }
}

/// The service's reaction to the controls it accepted. Called on the SCM's handler thread: it must return
/// quickly (a bounded wait is allowed for a suspend); a panic is caught and answered with
/// ERROR_CALL_NOT_IMPLEMENTED.
pub trait ControlHandler: Send + Sync {
    /// Handles `control` (already filtered by the accepted set); returns NO_ERROR or a Win32 error.
    fn control(&self, control: Control) -> u32;
}

/// A handler for services that react to stop requests only (through [`StopRequest`]).
#[derive(Debug, Default, Clone, Copy)]
pub struct StopOnly;

impl ControlHandler for StopOnly {
    fn control(&self, _control: Control) -> u32 {
        NO_ERROR
    }
}

/// Where status reports go: `SetServiceStatus` under the SCM, a recorder in tests.
pub trait Reporter: Send + Sync {
    fn report(&self, status: &SERVICE_STATUS);
}

/// The status of `state`. While running, the `accepted` controls are announced (none in the pending states);
/// in STOPPED a non-zero `exit_code` is reported as a service-specific error; pending states carry
/// [`WAIT_HINT_MS`].
pub fn status(state: u32, accepted: u32, exit_code: u32, checkpoint: u32) -> SERVICE_STATUS {
    let accepted = if state == SERVICE_RUNNING {
        accepted
    } else {
        0
    };
    let (win32, specific) = if state == SERVICE_STOPPED && exit_code != 0 {
        (ERROR_SERVICE_SPECIFIC_ERROR, exit_code)
    } else {
        (0, 0)
    };
    let wait_hint = if state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING {
        WAIT_HINT_MS
    } else {
        0
    };
    SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: win32,
        dwServiceSpecificExitCode: specific,
        dwCheckPoint: checkpoint,
        dwWaitHint: wait_hint,
    }
}

#[derive(Debug, Default)]
struct Progress {
    /// STOPPED was reported: nothing more is reported (SG1A-F17).
    stopped: bool,
    /// The last checkpoint of the current pending state.
    checkpoint: u32,
}

/// The service status state machine (see the module documentation).
pub struct Core {
    accepted: u32,
    handler: Arc<dyn ControlHandler>,
    reporter: Arc<dyn Reporter>,
    stop: StopRequest,
    progress: Mutex<Progress>,
}

impl Core {
    /// A core announcing `accepted` (`SERVICE_ACCEPT_*` bits) while running.
    pub fn new(
        accepted: u32,
        handler: Arc<dyn ControlHandler>,
        reporter: Arc<dyn Reporter>,
    ) -> Core {
        Core {
            accepted,
            handler,
            reporter,
            stop: StopRequest::default(),
            progress: Mutex::new(Progress::default()),
        }
    }

    /// Runs `f` under the progress lock unless STOPPED was reported.
    fn unless_stopped(&self, f: impl FnOnce(&mut Progress)) {
        let mut p = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        if !p.stopped {
            f(&mut p);
        }
    }

    /// Reports START_PENDING (checkpoint 1).
    pub fn starting(&self) {
        self.unless_stopped(|p| {
            p.checkpoint = 1;
            self.reporter
                .report(&status(SERVICE_START_PENDING, self.accepted, 0, 1));
        });
    }

    /// Reports RUNNING with the accepted controls, unless a stop was requested meanwhile.
    pub fn running(&self) {
        self.unless_stopped(|p| {
            if self.stop.requested() {
                return;
            }
            p.checkpoint = 0;
            self.reporter
                .report(&status(SERVICE_RUNNING, self.accepted, 0, 0));
        });
    }

    /// Reports STOP_PENDING with the next checkpoint, unless STOPPED was reported already.
    pub fn stop_pending(&self) {
        self.unless_stopped(|p| {
            p.checkpoint = p.checkpoint.saturating_add(1);
            self.reporter.report(&status(
                SERVICE_STOP_PENDING,
                self.accepted,
                0,
                p.checkpoint,
            ));
        });
    }

    /// Reports STOPPED with `exit_code`; nothing is reported after it.
    pub fn stopped(&self, exit_code: u32) {
        self.unless_stopped(|p| {
            p.stopped = true;
            self.reporter
                .report(&status(SERVICE_STOPPED, self.accepted, exit_code, 0));
        });
    }

    pub fn is_stopped(&self) -> bool {
        self.progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stopped
    }

    /// The stop request the body polls.
    pub fn stop_request(&self) -> &StopRequest {
        &self.stop
    }

    /// The answer to `control`: INTERROGATE is answered here; a control outside the accepted set and every
    /// unknown or user-defined code get ERROR_CALL_NOT_IMPLEMENTED without reaching the handler; a stop
    /// control records the request and reports STOP_PENDING before the handler sees it.
    pub fn control(&self, control: Control) -> u32 {
        match control.accept_bit() {
            None => return NO_ERROR,
            Some(bit) if bit == 0 || self.accepted & bit == 0 => {
                return ERROR_CALL_NOT_IMPLEMENTED;
            }
            Some(_) => {}
        }
        if control.is_stop() {
            self.stop.0.store(true, Ordering::SeqCst);
            self.stop_pending();
        }
        self.handler.control(control)
    }

    /// Advances the STOP_PENDING checkpoint every `every` until STOPPED is reported or `max` pulses were
    /// sent (the SCM adapter runs it on a thread after the first stop request).
    pub fn pulse_until_stopped(&self, every: Duration, max: u32) {
        for _ in 0..max {
            std::thread::sleep(every);
            if self.is_stopped() {
                return;
            }
            self.stop_pending();
        }
    }
}

/// `SetServiceStatus` on the handle that `RegisterServiceCtrlHandlerExW` returned.
#[derive(Default)]
struct ScmReporter(AtomicPtr<c_void>);

impl Reporter for ScmReporter {
    fn report(&self, s: &SERVICE_STATUS) {
        let handle = self.0.load(Ordering::SeqCst);
        if handle.is_null() {
            return;
        }
        // SAFETY: `handle` came from RegisterServiceCtrlHandlerExW and is valid for the service's lifetime;
        // `s` is a valid SERVICE_STATUS that outlives the call. A failure cannot be reported anywhere else.
        unsafe { SetServiceStatus(handle, s) };
    }
}

struct Service {
    name: Vec<u16>,
    reporter: Arc<ScmReporter>,
    core: Arc<Core>,
    body: Mutex<Option<Body>>,
    exit_code: AtomicU32,
    started: AtomicBool,
    pulsing: AtomicBool,
}

static SERVICE: OnceLock<Service> = OnceLock::new();

/// The `WTSSESSION_NOTIFICATION` of a session change (declared here to avoid the RemoteDesktop bindings).
#[repr(C)]
struct WtsSessionNotification {
    cb_size: u32,
    session_id: u32,
}

/// The session id in the event data of SERVICE_CONTROL_SESSIONCHANGE.
///
/// # Safety
///
/// `data` is null or points to the `WTSSESSION_NOTIFICATION` the SCM passed with the control.
unsafe fn session_of(data: *mut c_void) -> Option<u32> {
    if data.is_null() {
        return None;
    }
    // SAFETY: the caller passes the SCM's event data of a session change, whose first field is its size (a
    // u32, at least 4 readable bytes); the read does not assume alignment.
    let cb_size = unsafe { std::ptr::read_unaligned(data.cast::<u32>()) };
    let size = u32::try_from(std::mem::size_of::<WtsSessionNotification>()).unwrap_or(u32::MAX);
    if cb_size < size {
        return None;
    }
    // SAFETY: the size field says the notification holds at least `size` bytes, so the whole structure is
    // readable; the read does not assume alignment.
    let n = unsafe { std::ptr::read_unaligned(data.cast::<WtsSessionNotification>()) };
    Some(n.session_id)
}

/// The control handler: decodes the control and feeds the core; starts the checkpoint pulse once.
unsafe extern "system" fn handler(
    control: u32,
    event_type: u32,
    event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(service) = SERVICE.get() else {
            return ERROR_CALL_NOT_IMPLEMENTED;
        };
        let session = if control == SERVICE_CONTROL_SESSIONCHANGE {
            // SAFETY: for SERVICE_CONTROL_SESSIONCHANGE the SCM passes a WTSSESSION_NOTIFICATION (or null).
            unsafe { session_of(event_data) }
        } else {
            None
        };
        let decoded = Control::decode(control, event_type, session);
        let answer = service.core.control(decoded);
        if decoded.is_stop()
            && service.core.stop_request().requested()
            && !service.pulsing.swap(true, Ordering::SeqCst)
        {
            let core = Arc::clone(&service.core);
            // A failed spawn only loses the pulse: the first STOP_PENDING was reported.
            let _ = std::thread::Builder::new()
                .name("perfy-svc-pulse".to_owned())
                .spawn(move || core.pulse_until_stopped(STOP_PULSE, STOP_PULSES));
        }
        answer
    }))
    .unwrap_or(ERROR_CALL_NOT_IMPLEMENTED)
}

/// `ServiceMain`: registers the handler, reports START_PENDING, runs the body (which reports RUNNING once its
/// start checks passed), reports STOPPED.
unsafe extern "system" fn service_main(_argc: u32, _argv: *mut windows_sys::core::PWSTR) {
    let _ = catch_unwind(|| {
        let Some(service) = SERVICE.get() else {
            return;
        };
        // SAFETY: `name` is a NUL-terminated UTF-16 string owned by the static service record; the
        // handler is a valid `extern "system"` function for the life of the process; no context.
        let handle = unsafe {
            RegisterServiceCtrlHandlerExW(service.name.as_ptr(), Some(handler), std::ptr::null())
        };
        if handle.is_null() {
            return;
        }
        service.reporter.0.store(handle, Ordering::SeqCst);
        service.started.store(true, Ordering::SeqCst);
        let core = &service.core;
        core.starting();
        let body = service
            .body
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let code = match body {
            Some(body) => catch_unwind(AssertUnwindSafe(|| body(core))).unwrap_or(EXIT_PANIC),
            None => EXIT_PANIC,
        };
        service.exit_code.store(code, Ordering::SeqCst);
        core.stopped(code);
    });
}

/// Runs `body` as the service `name` of this process, announcing the `accepted` controls and forwarding them
/// to `handler`; returns the body's exit code once the service stopped. The body gets the core: it polls
/// [`Core::stop_request`] or learns of the stop through its handler.
///
/// Fails with `ERROR_FAILED_SERVICE_CONTROLLER_CONNECT` (1063) when the process was not started by the
/// service control manager, and with `ERROR_SERVICE_ALREADY_RUNNING` (1056) when called twice.
pub fn run_with(
    name: &str,
    accepted: u32,
    handler: Arc<dyn ControlHandler>,
    body: Body,
) -> Result<u32> {
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    wide.push(0);
    let reporter = Arc::new(ScmReporter::default());
    let core = Arc::new(Core::new(
        accepted,
        handler,
        Arc::clone(&reporter) as Arc<dyn Reporter>,
    ));
    let record = Service {
        name: wide,
        reporter,
        core,
        body: Mutex::new(Some(body)),
        exit_code: AtomicU32::new(0),
        started: AtomicBool::new(false),
        pulsing: AtomicBool::new(false),
    };
    let already = Error::win32("StartServiceCtrlDispatcherW", ERROR_SERVICE_ALREADY_RUNNING);
    if SERVICE.set(record).is_err() {
        return Err(already);
    }
    let service = SERVICE.get().ok_or(already)?;
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: service.name.as_ptr().cast_mut(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: `table` is a valid, null-terminated SERVICE_TABLE_ENTRYW array that outlives the call
    // (the call returns only after the service stopped); the name points into the static record.
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        return Err(Error::last("StartServiceCtrlDispatcherW"));
    }
    if !service.started.load(Ordering::SeqCst) {
        return Err(Error::win32("RegisterServiceCtrlHandlerExW", 0));
    }
    Ok(service.exit_code.load(Ordering::SeqCst))
}

/// Runs `run` as the service `name`, accepting STOP and SHUTDOWN only (the probe service, SG1-F17).
pub fn run(name: &str, run: ServiceFn) -> Result<u32> {
    run_with(
        name,
        ACCEPT_STOP_SHUTDOWN,
        Arc::new(StopOnly),
        Box::new(move |core: &Core| {
            core.running();
            run(core.stop_request())
        }),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn body(_: &StopRequest) -> u32 {
        0
    }

    /// Outside the SCM the dispatcher refuses to connect (nextest runs each test in its own process,
    /// so the static service record is fresh).
    #[test]
    fn outside_the_scm_the_dispatcher_does_not_connect() {
        assert_eq!(
            run("PerfyTest", body),
            Err(Error::win32(
                "StartServiceCtrlDispatcherW",
                ERROR_FAILED_SERVICE_CONTROLLER_CONNECT
            ))
        );
        assert_eq!(
            run("PerfyTest", body),
            Err(Error::win32(
                "StartServiceCtrlDispatcherW",
                ERROR_SERVICE_ALREADY_RUNNING
            )),
            "a second dispatcher is refused"
        );
    }

    type Report = (u32, u32, u32, u32, u32);

    /// Records the reports as (state, accepted, checkpoint, win32 exit, specific exit).
    #[derive(Default)]
    struct Recorder(Mutex<Vec<Report>>);

    impl Recorder {
        fn reports(&self) -> Vec<Report> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Reporter for Recorder {
        fn report(&self, s: &SERVICE_STATUS) {
            assert_eq!(s.dwServiceType, SERVICE_WIN32_OWN_PROCESS);
            self.0.lock().unwrap().push((
                s.dwCurrentState,
                s.dwControlsAccepted,
                s.dwCheckPoint,
                s.dwWin32ExitCode,
                s.dwServiceSpecificExitCode,
            ));
        }
    }

    /// Records the controls that reach the service's handler.
    #[derive(Default)]
    struct Seen(Mutex<Vec<Control>>);

    impl ControlHandler for Seen {
        fn control(&self, control: Control) -> u32 {
            self.0.lock().unwrap().push(control);
            NO_ERROR
        }
    }

    const ALL: u32 = SERVICE_ACCEPT_STOP
        | SERVICE_ACCEPT_SHUTDOWN
        | SERVICE_ACCEPT_PRESHUTDOWN
        | SERVICE_ACCEPT_PARAMCHANGE
        | SERVICE_ACCEPT_POWEREVENT
        | SERVICE_ACCEPT_SESSIONCHANGE;

    fn core(accepted: u32) -> (Core, Arc<Recorder>, Arc<Seen>) {
        let rec = Arc::new(Recorder::default());
        let seen = Arc::new(Seen::default());
        let core = Core::new(
            accepted,
            Arc::clone(&seen) as Arc<dyn ControlHandler>,
            Arc::clone(&rec) as Arc<dyn Reporter>,
        );
        (core, rec, seen)
    }

    #[test]
    fn raw_controls_decode_with_their_event_data() {
        assert_eq!(Control::decode(1, 0, None), Control::Stop);
        assert_eq!(Control::decode(5, 0, None), Control::Shutdown);
        assert_eq!(Control::decode(0xF, 0, None), Control::Preshutdown);
        assert_eq!(Control::decode(4, 0, None), Control::Interrogate);
        assert_eq!(Control::decode(6, 0, None), Control::ParamChange);
        assert_eq!(
            Control::decode(0xD, PBT_APMSUSPEND, None),
            Control::Power {
                event: PBT_APMSUSPEND
            }
        );
        assert_eq!(
            Control::decode(0xE, 5, Some(3)),
            Control::SessionChange {
                event: 5,
                session: Some(3)
            }
        );
        for code in [2, 3, 7, 0x10, 128, 200, 255] {
            assert_eq!(Control::decode(code, 0, None), Control::Other(code));
        }
    }

    /// The session id is read only from a notification of the right size.
    #[test]
    fn the_session_id_comes_from_a_well_sized_notification() {
        let mut ok = WtsSessionNotification {
            cb_size: 8,
            session_id: 7,
        };
        let mut short = WtsSessionNotification {
            cb_size: 4,
            session_id: 7,
        };
        // SAFETY: points to a live notification.
        let full = unsafe { session_of(std::ptr::from_mut(&mut ok).cast()) };
        // SAFETY: points to a live notification.
        let cut = unsafe { session_of(std::ptr::from_mut(&mut short).cast()) };
        // SAFETY: null is allowed.
        let none = unsafe { session_of(std::ptr::null_mut()) };
        assert_eq!((full, cut, none), (Some(7), None, None));
    }

    /// TM-34: user-defined codes, unknown codes and controls outside the accepted set never reach the
    /// service's handler and record no stop.
    #[test]
    fn only_accepted_controls_reach_the_handler() {
        let (probe, _rec, seen) = core(ACCEPT_STOP_SHUTDOWN);
        assert_eq!(probe.control(Control::Interrogate), NO_ERROR);
        for c in [
            Control::Other(128),
            Control::Other(255),
            Control::Other(2),
            Control::ParamChange,
            Control::Preshutdown,
            Control::Power { event: 4 },
            Control::SessionChange {
                event: 5,
                session: Some(1),
            },
        ] {
            assert_eq!(probe.control(c), ERROR_CALL_NOT_IMPLEMENTED, "{c:?}");
        }
        assert!(seen.0.lock().unwrap().is_empty());
        assert!(!probe.stop_request().requested());
        let (full, _rec, seen) = core(ALL);
        assert_eq!(full.control(Control::ParamChange), NO_ERROR);
        assert_eq!(
            full.control(Control::Other(130)),
            ERROR_CALL_NOT_IMPLEMENTED
        );
        assert_eq!(*seen.0.lock().unwrap(), [Control::ParamChange]);
    }

    /// The SCM contract: START_PENDING (checkpoint 1, nothing accepted), RUNNING (the accepted set), on a
    /// stop STOP_PENDING with advancing checkpoints and nothing accepted, then STOPPED with the exit code as a
    /// service-specific error; nothing after STOPPED (SG1A-F17).
    #[test]
    fn the_status_sequence_follows_the_scm_contract() {
        let (core, rec, seen) = core(ALL);
        core.starting();
        core.running();
        assert_eq!(core.control(Control::Preshutdown), NO_ERROR);
        assert!(core.stop_request().requested());
        core.stop_pending();
        core.stopped(7);
        core.stop_pending();
        assert_eq!(core.control(Control::Stop), NO_ERROR);
        core.stopped(0);
        assert_eq!(
            rec.reports(),
            [
                (SERVICE_START_PENDING, 0, 1, 0, 0),
                (SERVICE_RUNNING, ALL, 0, 0, 0),
                (SERVICE_STOP_PENDING, 0, 1, 0, 0),
                (SERVICE_STOP_PENDING, 0, 2, 0, 0),
                (SERVICE_STOPPED, 0, 0, ERROR_SERVICE_SPECIFIC_ERROR, 7),
            ]
        );
        assert_eq!(
            *seen.0.lock().unwrap(),
            [Control::Preshutdown, Control::Stop]
        );
    }

    #[test]
    fn pending_states_carry_the_wait_hint_and_a_clean_stop_no_error() {
        assert_eq!(
            status(SERVICE_START_PENDING, ALL, 0, 1).dwWaitHint,
            WAIT_HINT_MS
        );
        assert_eq!(
            status(SERVICE_STOP_PENDING, ALL, 0, 1).dwWaitHint,
            WAIT_HINT_MS
        );
        assert_eq!(status(SERVICE_RUNNING, ALL, 0, 0).dwWaitHint, 0);
        let ok = status(SERVICE_STOPPED, ALL, 0, 0);
        assert_eq!((ok.dwWin32ExitCode, ok.dwServiceSpecificExitCode), (0, 0));
    }

    /// Regression (SG1A-F17, BC-37): a STOP arriving after STOPPED was reported reports no STOP_PENDING, and
    /// a pulse after STOPPED reports nothing either.
    #[test]
    fn no_stop_pending_after_stopped() {
        let (core, rec, _seen) = core(ACCEPT_STOP_SHUTDOWN);
        core.running();
        core.stopped(0);
        assert_eq!(core.control(Control::Stop), NO_ERROR);
        core.pulse_until_stopped(Duration::from_millis(1), 3);
        let states: Vec<u32> = rec.reports().iter().map(|r| r.0).collect();
        assert_eq!(states, [SERVICE_RUNNING, SERVICE_STOPPED]);
    }

    /// A stop requested while starting leaves RUNNING unreported.
    #[test]
    fn a_stop_during_start_skips_running() {
        let (core, rec, _seen) = core(ALL);
        core.starting();
        core.control(Control::Stop);
        core.running();
        let states: Vec<u32> = rec.reports().iter().map(|r| r.0).collect();
        assert_eq!(states, [SERVICE_START_PENDING, SERVICE_STOP_PENDING]);
    }

    /// The pulse advances the checkpoint while stopping, ends once STOPPED is reported, and is bounded.
    #[test]
    fn the_stop_pulse_advances_until_stopped() {
        let (core, rec, _seen) = core(ALL);
        let core = Arc::new(core);
        core.running();
        core.control(Control::Stop);
        let pulse = {
            let core = Arc::clone(&core);
            std::thread::spawn(move || core.pulse_until_stopped(Duration::from_millis(20), 1000))
        };
        while rec.reports().len() < 5 {
            std::thread::sleep(Duration::from_millis(5));
        }
        core.stopped(0);
        pulse.join().unwrap();
        let r = rec.reports();
        let checkpoints: Vec<u32> = r
            .iter()
            .filter(|s| s.0 == SERVICE_STOP_PENDING)
            .map(|s| s.2)
            .collect();
        assert!(checkpoints.len() >= 4, "{r:?}");
        assert!(checkpoints.windows(2).all(|w| w[1] == w[0] + 1), "{r:?}");
        assert_eq!(r.last().unwrap().0, SERVICE_STOPPED);
        let (bounded, rec, _seen) = core_with_stop();
        bounded.pulse_until_stopped(Duration::from_millis(1), 3);
        assert_eq!(rec.reports().len(), 4, "the stop and 3 pulses");
    }

    fn core_with_stop() -> (Core, Arc<Recorder>, Arc<Seen>) {
        let (c, rec, seen) = core(ALL);
        c.control(Control::Stop);
        (c, rec, seen)
    }
}
