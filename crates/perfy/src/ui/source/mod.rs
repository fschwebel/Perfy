//! `DataSource` (docs/design/ui.md §2): every page reads through one trait that mirrors the UI pipe requests of
//! wire v1 (`Hello`, `Status`, `Diagnostics`, `Catalog`, `Inventory`, `QuerySeries`, `Subscribe`), v2 (`Advice`,
//! `Compare`), v3 (`Processes`, `Timeline`, `Explain`, `Health`, `QuerySeriesMeans`), v4 (`Sessions`), v5
//! (`AdviceStatus`) and v7 (`Settings`, `SetRetention`, `SetRecording`), so the same UI code runs against the
//! collector and against test data. The v3 to v7 methods have defaults that answer `Unsupported`, so a source
//! without them (a trace, a test double) needs no change.
//!
//! - [`pipe::PipeSource`]: production; the authenticated pipe client of `perfy-ipc` (owner SID and service PID are
//!   checked before a byte is written).
//! - [`trace::TraceSource`]: an in-memory source fed from a `perfy-replay` trace, for the kittest behaviour tests and
//!   `xtask screenshots`.
//!
//! [`session::Session`] drives a source (connect, initial requests, live pushes, periodic refresh, reconnect with
//! backoff) and turns it into [`Event`]s; [`session::Feed`] runs a session on a worker thread (production: rendering
//! never waits on the pipe) or inline (tests: deterministic).

pub mod pipe;
pub mod session;
pub mod trace;
pub mod trace_settings;

use perfy_ipc::client::ClientError;
use perfy_model::frame::GroupFrame;
use perfy_model::process::ProcessSection;
use perfy_model::retention::Choice;
use perfy_wire::settings::SettingsReply;
use perfy_wire::ui::{
    CatalogReply, DiagnosticsReply, ErrorCode, HelloAck, InventorySnapshot, Push, SeriesData,
    SeriesQuery, SeriesSelection, StatusReply,
};
use std::cmp::Ordering;
use std::fmt;
use std::time::Duration;

/// What went wrong, as the UI shows it (ui.md §2: typed errors, shown on the page, never a crash).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Nothing serves the pipe: the collector is not running.
    NotRunning,
    /// The pipe server failed authentication (wrong owner or PID); nothing was sent.
    Refused,
    /// The pipe's DACL denies this account: it is not a configured reader.
    Denied,
    /// `Hello` was refused: another protocol version or build.
    ProtocolMismatch,
    /// No answer in time.
    Timeout,
    /// The connection closed.
    Closed,
    /// The server answered with an error, or something unexpected.
    Server,
    /// The request is not part of wire v1 (listed for a later protocol).
    Unsupported,
    /// The service prepares its first Advice result in the background (ADVICE-BG): not an error, asked again.
    Preparing,
    /// The window's own connection code stopped on an internal error (a panic in the source, item 289, BC-522): the
    /// connection is dropped and opened again on the backoff.
    Internal,
}

/// A typed source error with a display-safe detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    pub kind: ErrorKind,
    /// Sanitized, bounded text.
    pub detail: String,
    /// The Windows error code behind an OS failure (2 not found, 5 access denied, 109 broken pipe, 231 busy).
    pub os_code: Option<u32>,
    /// BOUND: consecutive busy or time-out replies to the same request kind, when the session stopped asking
    /// silently ([`session::MAX_QUERY_RETRIES`] or more); 0 otherwise.
    pub attempts: u32,
    /// The code of the service's refusal (an `Error` answer); `None` for any other error.
    pub server_code: Option<ErrorCode>,
}

/// Which side of a protocol mismatch is older (UIR-06).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mismatch {
    /// The service runs an older protocol or release than this window.
    ServiceOlder { service: String },
    /// The service runs a newer protocol or release than this window.
    ServiceNewer { service: String },
    /// Another build of the same release, or a refusal without the server's version.
    Other { service: Option<String> },
}

/// Windows error codes with their own cause sentence.
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_BROKEN_PIPE: u32 = 109;
const ERROR_PIPE_BUSY: u32 = 231;
const ERROR_NO_DATA: u32 = 232;

impl SourceError {
    pub fn new(kind: ErrorKind, detail: &str) -> SourceError {
        SourceError {
            kind,
            detail: perfy_model::sanitize::text(detail, perfy_model::sanitize::MAX_DETAIL),
            os_code: None,
            attempts: 0,
            server_code: None,
        }
    }

    /// Whether the service refused the request as one it cannot serve: `Unavailable` without "retry later" (which
    /// is a busy service, [`ErrorKind::Timeout`]). A protocol 7 service answers the settings requests so while it
    /// starts (#87, #88; before S6 it always did).
    pub fn not_served(&self) -> bool {
        self.kind == ErrorKind::Server && self.server_code == Some(ErrorCode::Unavailable)
    }

    /// The same error with the Windows error code behind it.
    pub fn with_os_code(mut self, code: u32) -> SourceError {
        self.os_code = Some(code);
        self
    }

    /// The short headline of the status line. The mismatch headline holds in both directions; [`Self::cause`] says
    /// which side is older.
    pub fn headline(&self) -> &'static str {
        match self.kind {
            ErrorKind::NotRunning => "Service not running",
            // Item 496 (W-10, W-11): no "pipe", "pipe server" or "reader", which the window never explains.
            ErrorKind::Refused => "Connection refused: another program poses as the Perfy service",
            ErrorKind::Denied => "Access denied: this account cannot read Perfy's data",
            ErrorKind::ProtocolMismatch => {
                "Protocol mismatch between this window and the Perfy service"
            }
            ErrorKind::Timeout if self.attempts > 0 => "The service stayed busy",
            ErrorKind::Timeout => "The service did not answer in time",
            ErrorKind::Closed => "The service closed the connection",
            ErrorKind::Server => "The service reported an error",
            ErrorKind::Unsupported => "Not available over this protocol version",
            ErrorKind::Preparing => "Advice is being prepared",
            ErrorKind::Internal => "The window's connection stopped on an internal error",
        }
    }

    /// H3-04 (BC-1057): the error as a page that could not show `subject` words it. The service's refusal already
    /// reads as a sentence with its detail ("the service did not accept this request: compare windows lie between
    /// 2000 and 2200 UTC"), so the page names what it could not do and adds that sentence: "The comparison could not
    /// be made: the service did not accept this request: ...", not "The service reported an error: ...". Other
    /// errors keep their headline and detail.
    pub fn page_text(&self, subject: &str) -> String {
        match self.kind {
            ErrorKind::Server => format!("{subject}: {}", self.detail),
            _ => self.to_string(),
        }
    }

    /// [`Self::page_text`] for a page that has written what it could not do already: the service's refusal as its
    /// own sentence, any other error with its headline.
    pub fn cause_text(&self) -> String {
        match self.kind {
            ErrorKind::Server => self.detail.clone(),
            _ => self.to_string(),
        }
    }

    /// Which side of a protocol mismatch is older, from the version the server states in its refusal ("the server
    /// speaks protocol 2, build 0.1.0") against this build's; `None` for other errors.
    pub fn mismatch(&self) -> Option<Mismatch> {
        if self.kind != ErrorKind::ProtocolMismatch {
            return None;
        }
        let Some((proto, service)) = server_version(&self.detail) else {
            return Some(Mismatch::Other { service: None });
        };
        let releases = release(&service).zip(release(perfy_wire::BUILD_ID));
        Some(
            match (proto.cmp(&perfy_wire::ui::PROTO_VERSION), releases) {
                (Ordering::Less, _) => Mismatch::ServiceOlder { service },
                (Ordering::Greater, _) => Mismatch::ServiceNewer { service },
                (_, Some((theirs, ours))) if theirs < ours => Mismatch::ServiceOlder { service },
                (_, Some((theirs, ours))) if theirs > ours => Mismatch::ServiceNewer { service },
                _ => Mismatch::Other {
                    service: Some(service),
                },
            },
        )
    }

    /// The cause as a sentence that says what to do, for the disconnected banner (UIR-06): by the direction of a
    /// protocol mismatch and by Windows error code. The raw detail is shown after it.
    pub fn cause(&self) -> String {
        let window = perfy_wire::BUILD_ID;
        if let Some(m) = self.mismatch() {
            return match m {
                Mismatch::ServiceOlder { service } => format!(
                    "The Perfy service is older than this window (service {service}, window {window}). Finish the \
                     upgrade or restart the Perfy service."
                ),
                Mismatch::ServiceNewer { service } => format!(
                    "This window is older than the Perfy service (service {service}, window {window}). Close and \
                     reopen Perfy."
                ),
                Mismatch::Other { service } => {
                    let versions = service.map_or_else(
                        || format!("window {window}"),
                        |s| format!("service {s}, window {window}"),
                    );
                    format!(
                        "This window and the Perfy service come from different builds ({versions}). Finish the \
                         upgrade, restart the Perfy service, then reopen Perfy."
                    )
                }
            };
        }
        match (self.kind, self.os_code) {
            // README, "Privacy": the service accepts the account that installed Perfy and administrators. A program
            // of another account that took the service's connection name first is refused the same way (SG3A-F01).
            (ErrorKind::Denied, _) | (_, Some(ERROR_ACCESS_DENIED)) => {
                "Perfy's service lets only the account that installed Perfy, and administrators, read its data, and \
                 this window runs as another account. Sign in with the account that installed Perfy to see the data. \
                 If you are signed in with that account, another program may have taken the name Perfy uses to \
                 reach its service: restart the computer."
                    .to_owned()
            }
            (_, Some(ERROR_PIPE_BUSY)) => {
                "The Perfy service is busy: all its connections are in use. Perfy tries again by itself."
                    .to_owned()
            }
            (_, Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA)) => {
                "The Perfy service stopped or restarted. Perfy reconnects by itself.".to_owned()
            }
            (ErrorKind::NotRunning, None | Some(ERROR_FILE_NOT_FOUND)) => {
                "The Perfy service is not running. Start it in Services (service \"Perfy\") or restart the \
                 computer; Perfy reconnects by itself."
                    .to_owned()
            }
            (ErrorKind::NotRunning, Some(code)) => format!(
                "The Perfy service cannot be reached (Windows error {code}). Perfy tries again by itself."
            ),
            (ErrorKind::Refused, _) => {
                "Another program uses the name Perfy uses to reach its service, so Perfy did not connect, to protect \
                 your data; nothing was sent to it. Restart the computer; if this message comes back, a program on \
                 this computer poses as Perfy's service."
                    .to_owned()
            }
            (ErrorKind::Timeout, _) if self.attempts > 0 => format!(
                "The Perfy service is busy: it did not answer this request {} times in a row. Ask again later.",
                self.attempts
            ),
            (ErrorKind::Timeout, _) => {
                "The Perfy service did not answer in time. Perfy tries again by itself.".to_owned()
            }
            (ErrorKind::Closed, _) => {
                "The Perfy service closed the connection. Perfy reconnects by itself.".to_owned()
            }
            (ErrorKind::Preparing, _) => {
                "The Perfy service is preparing the advice in the background; it shows here when it is ready."
                    .to_owned()
            }
            (ErrorKind::Internal, _) => {
                "Perfy's connection to its service stopped on an internal error. Perfy reconnects by itself."
                    .to_owned()
            }
            (ErrorKind::Server | ErrorKind::Unsupported | ErrorKind::ProtocolMismatch, _) => {
                format!("{}.", self.headline())
            }
        }
    }

    /// Whether waiting cannot fix the error (a version mismatch, a denied account): the session then tries again
    /// only every [`session::PERMANENT_RETRY`] or on "Reconnect now" (UIR-06, BC-91).
    pub fn is_permanent(&self) -> bool {
        matches!(self.kind, ErrorKind::ProtocolMismatch | ErrorKind::Denied)
    }

    /// Whether the error means the Perfy service is not running (DEC-119): nothing serves the pipe (Windows error 2,
    /// or no code), or the pipe broke because the service stopped or restarted (109, 232). The other errors mean
    /// that the service may run but this window cannot use it.
    pub fn service_stopped(&self) -> bool {
        matches!(
            (self.kind, self.os_code),
            (ErrorKind::NotRunning, None | Some(ERROR_FILE_NOT_FOUND))
                | (_, Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA))
        )
    }

    /// The heading of the disconnected banner (DEC-119), above the [`Self::cause`] sentence.
    pub fn banner_heading(&self) -> &'static str {
        match (self.kind, self.os_code) {
            (ErrorKind::Denied, _) | (_, Some(ERROR_ACCESS_DENIED)) => {
                "Perfy is not allowed to read its service"
            }
            (ErrorKind::ProtocolMismatch, _) => "This window and the Perfy service do not match",
            (ErrorKind::Refused, _) => "Perfy refused a program posing as its service",
            (_, Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA)) => "The Perfy service stopped",
            _ if self.service_stopped() => "The Perfy service is not running",
            _ => "Perfy cannot reach its service",
        }
    }

    /// The top bar's badge while disconnected (DEC-119).
    pub fn badge(&self) -> &'static str {
        if self.service_stopped() {
            "Service stopped"
        } else {
            "Service unreachable"
        }
    }

    /// What the window title says after "Perfy - " while disconnected (UIR-09, DEC-119); ASCII only, as Windows
    /// draws the title with its own font.
    pub fn title_problem(&self) -> &'static str {
        if self.service_stopped() {
            return "service not running";
        }
        match self.kind {
            ErrorKind::ProtocolMismatch => "version mismatch",
            ErrorKind::Denied => "access denied",
            _ => "service unreachable",
        }
    }
}

/// The sentence for a connection to a service older than protocol `since`, the one that brought what `what` needs
/// (`ack` of a `Hello` of an older protocol, ipc.md §2.3); `None` when the service speaks `since` or later (UIR-06).
/// The check is against the protocol of the request, not this build's: after a version bump a protocol 3 service
/// still serves the Timeline (BC-870).
pub fn older_service(ack: &HelloAck, since: u32, what: &str) -> Option<String> {
    (ack.proto_version < since).then(|| {
        format!(
            "The Perfy service is older than this window (service protocol {}, window protocol {}): {what} needs \
             the upgraded service. Finish the upgrade or restart the Perfy service.",
            ack.proto_version,
            perfy_wire::ui::PROTO_VERSION
        )
    })
}

fn unsupported<T>(what: &str) -> Result<T, SourceError> {
    Err(SourceError::new(
        ErrorKind::Unsupported,
        &format!("{what} is not available from this source"),
    ))
}

/// The protocol and build the server states in a mismatch refusal: "... protocol 2, build 0.1.0 ...".
fn server_version(detail: &str) -> Option<(u32, String)> {
    let after = |key: &str| {
        let at = detail.find(key)? + key.len();
        let rest = &detail[at..];
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')'))
            .unwrap_or(rest.len());
        Some(rest[..end].trim_end_matches('.').to_owned())
    };
    let proto = after("protocol ")?.parse().ok()?;
    let build = after("build ")?;
    perfy_wire::ui::BuildId::new(&build).ok()?;
    Some((proto, build))
}

/// The numeric release of a build id ("0.10.2+abc" gives [0, 10, 2]); `None` without one.
fn release(build: &str) -> Option<Vec<u64>> {
    let core = build.split(['+', '-']).next()?;
    core.split('.').map(|p| p.parse().ok()).collect()
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.headline(), self.detail)
    }
}

impl From<ClientError> for SourceError {
    fn from(e: ClientError) -> SourceError {
        let os_code = match &e {
            ClientError::Os(os) | ClientError::Conn(perfy_ipc::conn::ConnError::Os(os)) => {
                match os.code() {
                    Some((perfy_win::CodeKind::Win32, code)) => Some(code),
                    _ => None,
                }
            }
            _ => None,
        };
        let kind = match &e {
            ClientError::Os(os) if os.is_access_denied() => ErrorKind::Denied,
            ClientError::Os(_) => ErrorKind::NotRunning,
            ClientError::NotAuthenticated(_) => ErrorKind::Refused,
            ClientError::Timeout => ErrorKind::Timeout,
            ClientError::Closed | ClientError::Conn(_) => ErrorKind::Closed,
            ClientError::Server(r) if r.code == ErrorCode::ProtocolMismatch => {
                ErrorKind::ProtocolMismatch
            }
            // H3-03 (BC-992): the service's own time-out or a "retry later" refusal is a busy service, as the
            // client's time-out is (BUSY-1, DEC-134): asked again on the backoff, the values kept.
            // ADVICE-BG: the first Advice result is being prepared, which is not a busy service.
            ClientError::Server(r) if r.is_preparing() => ErrorKind::Preparing,
            ClientError::Server(r) if r.is_busy() => ErrorKind::Timeout,
            ClientError::Server(_) | ClientError::Decode(_) | ClientError::Unexpected(_) => {
                ErrorKind::Server
            }
        };
        let mut error = SourceError::new(kind, &e.to_string());
        if let ClientError::Server(r) = &e {
            error.server_code = Some(r.code);
        }
        match os_code {
            Some(code) => error.with_os_code(code),
            None => error,
        }
    }
}

/// The process rows of one tick and the interval their deltas cover.
#[derive(Debug, Clone, PartialEq)]
pub struct TopProcesses {
    pub section: ProcessSection,
    /// The sampling period of the rows' group, in µs (CPU time and I/O deltas cover it).
    pub interval_us: i64,
}

/// The requests of UI pipe v1, plus the process top-N that wire v1 does not carry yet.
pub trait DataSource: Send {
    /// A short description for the status line (`pipe Perfy.Ui.v1`, `trace <note>`).
    fn describe(&self) -> String;
    /// Opens the connection and sends `Hello`.
    fn connect(&mut self) -> Result<HelloAck, SourceError>;
    /// Drops the connection (the next request needs [`DataSource::connect`]).
    fn disconnect(&mut self);
    fn status(&mut self) -> Result<StatusReply, SourceError>;
    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError>;
    fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError>;
    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError>;
    fn query_series(&mut self, query: &SeriesQuery) -> Result<SeriesData, SourceError>;
    /// [`DataSource::query_series`] with, per series, the spans of the range whose stored data the service did not
    /// read (v11, item 585). A source that cannot tell them, a service of protocol 10 or older among them, answers the
    /// reply of [`DataSource::query_series`] without a span: the window then draws those times as gaps, as before,
    /// with no error.
    fn query_series_not_read(
        &mut self,
        query: &SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesDataNotRead, SourceError> {
        self.query_series(query)
            .map(|data| without_not_read(query, data))
    }
    /// Subscribes; returns the `sub_id`.
    fn subscribe(&mut self, selection: SeriesSelection) -> Result<u64, SourceError>;
    /// The next push, waiting up to `timeout`.
    fn next_push(&mut self, timeout: Duration) -> Result<Option<(u64, Push)>, SourceError>;
    /// The latest process top-N (wire v3 `Processes`); `Unsupported` over protocol 2, which hides the Processes
    /// card and the foreground item (UIR-D8).
    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError>;
    /// The day-0 and telemetry advice as of `at` (`None`: the collector's now) (v2).
    fn advice(
        &mut self,
        at: Option<perfy_model::time::Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError>;
    /// Compare statistics of two windows (v2).
    fn compare(
        &mut self,
        request: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError>;
    /// The runs, episodes, sessions and events of a range (v3, UIR-40).
    fn timeline(
        &mut self,
        _request: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineReply, SourceError> {
        unsupported("The Bottlenecks page")
    }
    /// [`DataSource::timeline`] with the spans of the range whose stored labels were not read (v10, item 531). A source
    /// that cannot tell them, a service of protocol 9 or older among them, answers the reply of
    /// [`DataSource::timeline`] without a span: the window then words those seconds as a gap, as before, with no error.
    fn timeline_not_read(
        &mut self,
        request: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineNotRead, SourceError> {
        self.timeline(request)
            .map(|reply| perfy_wire::timeline::TimelineNotRead {
                reply,
                not_read: Vec::new(),
                not_read_left_out: 0,
            })
    }
    /// The Explain trace of one second (v3, UIR-40).
    fn explain(
        &mut self,
        _at: perfy_model::time::Timestamp,
    ) -> Result<perfy_wire::timeline::ExplainReply, SourceError> {
        unsupported("Explain")
    }
    /// Page counts and the collector's refusal and failure counters (v3, UIR-34).
    fn health(&mut self) -> Result<perfy_wire::health::HealthReply, SourceError> {
        unsupported("The health counters")
    }
    /// `QuerySeries` with the mean of every column (v3, UIR-D16 (i)) and, from protocol 6 (`QuerySeriesCoverage`),
    /// each column's sample count and each series' period.
    fn query_series_means(
        &mut self,
        _query: &SeriesQuery,
    ) -> Result<(SeriesData, ColumnMeans), SourceError> {
        unsupported("Column means")
    }
    /// The workload sessions and events of a range (v4, SESSIONS-PAGE).
    fn sessions(
        &mut self,
        _request: &perfy_wire::sessions::SessionsRequest,
    ) -> Result<perfy_wire::sessions::SessionsReply, SourceError> {
        unsupported(crate::ui::pages::sessions::WHAT)
    }
    /// The state and part times of the service's Advice evaluation (v5, ADVICE-BG).
    fn advice_status(&mut self) -> Result<perfy_wire::advice::AdviceStatusReply, SourceError> {
        unsupported("The Advice evaluation times")
    }
    /// How much history the service keeps, whether it records, and the history profile measured on this PC (v7,
    /// #87, #88).
    fn settings(&mut self) -> Result<SettingsReply, SourceError> {
        Err(SourceError::new(ErrorKind::Unsupported, NO_SETTINGS))
    }
    /// The oldest data the store holds per retention tier (v8, item 219).
    fn history_span(&mut self) -> Result<perfy_wire::settings::HistorySpan, SourceError> {
        Err(SourceError::new(ErrorKind::Unsupported, NO_SETTINGS))
    }
    /// Changes how much history the service keeps (v7, #87); answered with the settings after the change.
    fn set_retention(&mut self, _choice: Choice) -> Result<SettingsReply, SourceError> {
        Err(SourceError::new(ErrorKind::Unsupported, NO_SETTINGS))
    }
    /// Stops (`false`) or restarts (`true`) recording (v7, #88); answered with the settings after the change.
    fn set_recording(&mut self, _on: bool) -> Result<SettingsReply, SourceError> {
        Err(SourceError::new(ErrorKind::Unsupported, NO_SETTINGS))
    }
    /// The highest 1-minute mean of each group of series since its component last changed (v9, item 479, DEC-251).
    fn records(
        &mut self,
        _query: &perfy_wire::records::RecordsQuery,
    ) -> Result<perfy_wire::records::Records, SourceError> {
        unsupported("The tiles' records")
    }
}

/// The `Unsupported` answer of a source without the settings requests (a recorded trace, a test double).
pub const NO_SETTINGS: &str = "this source has no history or recording settings";

/// A change of the service's settings asked from the window (v7, #87, #88).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsChange {
    /// `SetRetention`.
    Retention(Choice),
    /// `SetRecording`: `true` turns recording on, `false` stops it.
    Recording(bool),
}

/// The means of each series' columns, in request order, and their sample counts when the service sent them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ColumnMeans {
    pub means: Vec<Vec<f32>>,
    /// Per series, its sampling period and each column's sample count (protocol 6, POWER-COVERAGE); `None` from a
    /// service of protocol 3 to 5, which sends the means only.
    pub counts: Option<Vec<perfy_wire::ui::SampleCounts>>,
    /// Per series, in request order, the spans of the range whose stored data the service did not read (protocol 11,
    /// item 585, `QuerySeriesCoverageNotRead`); empty from an older service or a source that cannot tell them.
    pub not_read: Vec<perfy_wire::ui::SeriesNotRead>,
}

impl ColumnMeans {
    /// The means of a `QuerySeriesMeans` reply, without counts.
    pub fn means_only(means: Vec<Vec<f32>>) -> ColumnMeans {
        ColumnMeans {
            means,
            counts: None,
            not_read: Vec::new(),
        }
    }
}

/// The envelopes and means of a `QuerySeriesMeans` reply (protocol 3 to 5: no counts).
pub fn split_means(m: perfy_wire::ui::SeriesMeans) -> (SeriesData, ColumnMeans) {
    let (data, means) = m.split();
    (data, ColumnMeans::means_only(means))
}

/// The envelopes, means and counts of a `QuerySeriesCoverage` reply (protocol 6).
pub fn split_coverage(c: perfy_wire::ui::SeriesCoverage) -> (SeriesData, ColumnMeans) {
    let (data, means, counts) = c.split();
    (
        data,
        ColumnMeans {
            means,
            counts: Some(counts),
            not_read: Vec::new(),
        },
    )
}

/// The envelopes, means, counts and not-read spans of a `QuerySeriesCoverageNotRead` reply (protocol 11, item 585).
pub fn split_coverage_not_read(
    c: perfy_wire::ui::SeriesCoverageNotRead,
) -> (SeriesData, ColumnMeans) {
    let (data, mut means) = split_coverage(c.data);
    means.not_read = c.not_read.series;
    (data, means)
}

/// The `QuerySeries` reply of `data` with no not-read span for any series: what a source that cannot tell them
/// answers to [`DataSource::query_series_not_read`].
pub fn without_not_read(
    query: &SeriesQuery,
    data: SeriesData,
) -> perfy_wire::ui::SeriesDataNotRead {
    let not_read = perfy_wire::ui::ChartNotRead::none(query.from, query.to, data.series.len());
    perfy_wire::ui::SeriesDataNotRead { data, not_read }
}

/// Most columns of one [`Command::QueryMeans`]: twice the wire's, asked in parts of at most
/// [`perfy_wire::ui::MAX_QUERY_PX`] by [`query_means_in_parts`] (POWER-COVERAGE: a year in hour columns, so that every
/// local day of the History "All" range starts on a column).
pub const MAX_MEANS_PX: u16 = 2 * perfy_wire::ui::MAX_QUERY_PX;

/// The column means of `query` through `ask`, which takes queries of at most [`perfy_wire::ui::MAX_QUERY_PX`] columns:
/// a wider query of whole columns (its span a multiple of `px`, at most [`MAX_MEANS_PX`]) is split into consecutive
/// parts on its column boundaries and the answers joined in column order (indexes offset, the coarsest tier, the gaps
/// in time order, the counts only when every part has them). A narrower query is asked as it is.
pub fn query_means_in_parts(
    query: &SeriesQuery,
    mut ask: impl FnMut(&SeriesQuery) -> Result<(SeriesData, ColumnMeans), SourceError>,
) -> Result<(SeriesData, ColumnMeans), SourceError> {
    let most = perfy_wire::ui::MAX_QUERY_PX;
    if query.px <= most {
        return ask(query);
    }
    let span = query.to.micros().saturating_sub(query.from.micros());
    let px = i64::from(query.px);
    if query.px > MAX_MEANS_PX || span <= 0 || span % px != 0 {
        return Err(SourceError::new(
            ErrorKind::Server,
            &format!(
                "{} columns over {span} µs cannot be asked in parts of whole columns",
                query.px
            ),
        ));
    }
    let width = span / px;
    let mut joined: Option<(SeriesData, ColumnMeans)> = None;
    let mut first: u16 = 0;
    while first < query.px {
        let n = (query.px - first).min(most);
        let at = |c: u16| {
            perfy_model::time::Timestamp::from_micros(
                query
                    .from
                    .micros()
                    .saturating_add(width.saturating_mul(i64::from(c))),
            )
        };
        let part = SeriesQuery {
            ids: query.ids.clone(),
            from: at(first),
            to: at(first + n),
            px: n,
        };
        let (mut data, means) = ask(&part)?;
        for env in &mut data.series {
            for c in &mut env.columns {
                c.index = c.index.saturating_add(first);
            }
        }
        joined = Some(match joined {
            None => (data, means),
            Some((mut all, mut all_means)) => {
                if all.series.len() != data.series.len()
                    || all_means.means.len() != means.means.len()
                {
                    return Err(SourceError::new(
                        ErrorKind::Server,
                        "the parts of a column-means query answered other series",
                    ));
                }
                if (data.tier as u8) > (all.tier as u8) {
                    all.tier = data.tier;
                }
                for (a, b) in all.series.iter_mut().zip(data.series) {
                    a.columns.extend(b.columns);
                    a.gaps.extend(b.gaps);
                }
                for (a, b) in all_means.means.iter_mut().zip(means.means) {
                    a.extend(b);
                }
                // Item 585: each part's spans lie in its own columns, which follow the earlier parts'.
                all_means.not_read = if all_means.not_read.len() == means.not_read.len() {
                    let mut a = all_means.not_read;
                    for (x, y) in a.iter_mut().zip(means.not_read) {
                        x.spans.extend(y.spans);
                        x.left_out = x.left_out.saturating_add(y.left_out);
                    }
                    a
                } else {
                    Vec::new()
                };
                all_means.counts = match (all_means.counts, means.counts) {
                    (Some(mut a), Some(b)) if a.len() == b.len() => {
                        for (x, y) in a.iter_mut().zip(b) {
                            x.samples.extend(y.samples);
                        }
                        Some(a)
                    }
                    _ => None,
                };
                (all, all_means)
            }
        });
        first += n;
    }
    joined.ok_or_else(|| SourceError::new(ErrorKind::Server, "no columns asked"))
}

/// What the UI receives from a session.
#[derive(Debug, Clone)]
pub enum Event {
    /// A connection attempt started.
    Connecting,
    Connected {
        ack: HelloAck,
        description: String,
    },
    /// The connection failed or dropped; the next attempt is in `retry_in`.
    Disconnected {
        error: SourceError,
        retry_in: Duration,
    },
    /// A request timed out (BUSY-BANNER): the service is slow, not gone. The window keeps its values and says so; the
    /// session keeps the pipe open (or opens it again, when the time-out was in opening it) and asks again in
    /// `retry_in`.
    Busy {
        error: SourceError,
        retry_in: Duration,
    },
    /// The service answers again after [`Event::Busy`] on the connection that stayed open: the busy notice ends, the
    /// values and the subscription were never interrupted.
    Recovered,
    Status(StatusReply),
    Diagnostics(DiagnosticsReply),
    Catalog(CatalogReply),
    Inventory(Option<InventorySnapshot>),
    /// A live frame (subscription push).
    Frame(GroupFrame),
    /// `dropped` live frames were lost: the subscription fell behind the service's live ring, or the UI thread did
    /// not take its events and their queue was full ([`session::MAX_QUEUED_SAMPLES`]).
    Lagged {
        dropped: u64,
    },
    /// The answer to [`Command::Query`], with per series (in the answer's order) the spans of the range whose stored
    /// data the service did not read from a service of protocol 11, none from an older one (item 585,
    /// [`DataSource::query_series_not_read`]).
    Series {
        request: u64,
        result: Result<SeriesData, SourceError>,
        not_read: Vec<perfy_wire::ui::SeriesNotRead>,
    },
    /// The answer to [`Command::QueryMeans`]: the envelopes and, in the same order, the mean of each series' columns
    /// (with their sample counts from protocol 6).
    SeriesMeans {
        request: u64,
        result: Result<(SeriesData, ColumnMeans), SourceError>,
    },
    Processes(Result<Option<TopProcesses>, SourceError>),
    /// The answer to [`Command::Advice`].
    Advice {
        request: u64,
        result: Result<perfy_wire::advice::AdviceReply, SourceError>,
    },
    /// The answer to [`Command::Compare`].
    Compare {
        request: u64,
        result: Result<perfy_wire::advice::CompareReply, SourceError>,
    },
    /// The answer to [`Command::Timeline`] (v3, UIR-40), with the spans whose stored labels were not read from a service
    /// of protocol 10 and none from an older one (item 531, [`DataSource::timeline_not_read`]).
    Timeline {
        request: u64,
        result: Result<perfy_wire::timeline::TimelineNotRead, SourceError>,
    },
    /// The answer to [`Command::Explain`] (v3, UIR-40).
    Explain {
        request: u64,
        result: Result<perfy_wire::timeline::ExplainReply, SourceError>,
    },
    /// The answer to [`Command::Health`] (v3, UIR-34).
    Health(Result<perfy_wire::health::HealthReply, SourceError>),
    /// The answer to [`Command::AdviceStatus`] (v5, ADVICE-BG).
    AdviceStatus(Result<perfy_wire::advice::AdviceStatusReply, SourceError>),
    /// The answer to [`Command::Sessions`] (v4).
    Sessions {
        request: u64,
        result: Result<perfy_wire::sessions::SessionsReply, SourceError>,
    },
    /// The answer to [`Command::SessionDetail`]: the Timeline of one session's span (v3).
    SessionDetail {
        request: u64,
        result: Result<perfy_wire::timeline::TimelineReply, SourceError>,
    },
    /// The answer to [`Command::Settings`] (v7).
    Settings(Result<SettingsReply, SourceError>),
    /// The answer to [`Command::HistorySpan`] (v8).
    HistorySpan(Result<perfy_wire::settings::HistorySpan, SourceError>),
    /// The answer to [`Command::Records`] (v9, item 479), with the query it answers.
    Records {
        query: perfy_wire::records::RecordsQuery,
        result: Result<perfy_wire::records::Records, SourceError>,
    },
    /// The answer to [`Command::ChangeSettings`]: the settings after the change, or why it was not made (v7).
    SettingsChanged {
        change: SettingsChange,
        result: Result<SettingsReply, SourceError>,
    },
    /// `request` (a [`Command::Timeline`], [`Command::Explain`], [`Command::Sessions`] or [`Command::SessionDetail`])
    /// was not sent: a newer request of its kind waited behind it, and only the newest is sent. Not an answer and not
    /// an error: the owner of `request` stops waiting for it and asks again while it still needs the answer (BC-2963:
    /// Measurements' lanes item and Bottlenecks both ask the Timeline).
    Superseded {
        request: u64,
    },
}

/// What the UI asks a session for.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// A `QuerySeries`; the answer comes back as [`Event::Series`] with the same `request`.
    Query { request: u64, query: SeriesQuery },
    /// A `QuerySeriesMeans` (v3); the answer comes back as [`Event::SeriesMeans`] with the same `request`.
    QueryMeans { request: u64, query: SeriesQuery },
    /// Refresh status, diagnostics, inventory and processes now.
    Refresh,
    /// An `Advice` request; the answer comes back as [`Event::Advice`] with the same `request`.
    Advice {
        request: u64,
        at: Option<perfy_model::time::Timestamp>,
    },
    /// A `Compare` request; the answer comes back as [`Event::Compare`] with the same `request`.
    Compare {
        request: u64,
        query: perfy_wire::advice::CompareRequest,
    },
    /// A `Timeline` request; the answer comes back as [`Event::Timeline`] with the same `request`. A newer
    /// `Timeline` queued behind it replaces it unsent, which [`Event::Superseded`] says.
    Timeline {
        request: u64,
        query: perfy_wire::timeline::TimelineRequest,
    },
    /// An `Explain` request for the second `at`; the answer comes back as [`Event::Explain`] with the same
    /// `request`. A newer `Explain` queued behind it replaces it unsent (one Explain in flight, UIR-40), which
    /// [`Event::Superseded`] says.
    Explain {
        request: u64,
        at: perfy_model::time::Timestamp,
    },
    /// A `Health` request; the answer comes back as [`Event::Health`].
    Health,
    /// An `AdviceStatus` request (v5); the answer comes back as [`Event::AdviceStatus`].
    AdviceStatus,
    /// A `Sessions` request (v4); the answer comes back as [`Event::Sessions`]. A newer one queued behind it
    /// replaces it unsent, which [`Event::Superseded`] says.
    Sessions {
        request: u64,
        query: perfy_wire::sessions::SessionsRequest,
    },
    /// The `Timeline` of one session's span for the Sessions page's episodes; the answer comes back as
    /// [`Event::SessionDetail`], never as [`Event::Timeline`], and neither kind replaces the other in the queue. A
    /// newer one queued behind it replaces it unsent, which [`Event::Superseded`] says.
    SessionDetail {
        request: u64,
        query: perfy_wire::timeline::TimelineRequest,
    },
    /// A `Settings` request (v7); the answer comes back as [`Event::Settings`]. A newer one queued behind it
    /// replaces it unsent; its answer, which names no request, answers both.
    Settings,
    /// A `HistorySpan` request (v8, item 219); the answer comes back as [`Event::HistorySpan`]. A newer one queued
    /// behind it replaces it unsent; its answer, which names no request, answers both.
    HistorySpan,
    /// A `QueryRecords` request (v9, item 479, DEC-251); the answer comes back as [`Event::Records`] with the query. A
    /// newer one queued behind it replaces it unsent (only the newest groups matter). A time-out is not retried and
    /// does not make the service busy: the records only set the top of Now's tiles, which keep their stepped top
    /// meanwhile, and the window asks again at its next refresh.
    Records(perfy_wire::records::RecordsQuery),
    /// A `SetRetention` or `SetRecording` request (v7); the answer comes back as [`Event::SettingsChanged`].
    ChangeSettings(SettingsChange),
    /// Drop the connection and connect again at once.
    Reconnect,
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::ui::PROTO_VERSION;

    /// An answer to `q` with a value in its first and last column, a gap over its last column, and counts unless
    /// `counts` is false.
    fn part_answer(
        q: &SeriesQuery,
        counts: bool,
    ) -> Result<(SeriesData, ColumnMeans), SourceError> {
        use perfy_wire::ui::{Column, Gap, GapReason, SampleCounts, SeriesEnvelope, Tier};
        let col = |index: u16| Column {
            index,
            first: f32::from(index),
            min: f32::from(index),
            max: f32::from(index),
            last: f32::from(index),
        };
        let last = q.px - 1;
        let width = (q.to.micros() - q.from.micros()) / i64::from(q.px);
        Ok((
            SeriesData {
                tier: if q.px > 2000 {
                    Tier::Hour
                } else {
                    Tier::Minute
                },
                series: vec![SeriesEnvelope {
                    id: q.ids[0],
                    columns: vec![col(0), col(last)],
                    gaps: vec![Gap {
                        from: perfy_model::time::Timestamp::from_micros(q.to.micros() - width),
                        to: q.to,
                        reason: GapReason::Unknown,
                    }],
                }],
            },
            ColumnMeans {
                means: vec![vec![0.0, f32::from(last)]],
                counts: counts.then(|| {
                    vec![SampleCounts {
                        period_us: 1_000_000,
                        samples: vec![1, 2],
                    }]
                }),
                not_read: Vec::new(),
            },
        ))
    }

    /// POWER-COVERAGE: a query of 8 784 hour columns (366 days) is asked in two parts on column boundaries, 8 192
    /// columns then 592, and joined in column order: indexes offset, the coarsest tier, both parts' gaps, the counts
    /// of both; one part without counts leaves the whole without them. A narrow query is asked once as it is, and
    /// columns that do not divide the span are refused, not asked.
    #[test]
    fn a_query_wider_than_the_wire_is_asked_in_parts() {
        let hour = 3_600_000_000i64;
        let from =
            perfy_model::time::Timestamp::from_micros(1_790_000_000 * 1_000_000 / hour * hour);
        let query = SeriesQuery {
            ids: vec![perfy_model::identity::SeriesId(4)],
            from,
            to: perfy_model::time::Timestamp::from_micros(from.micros() + 8784 * hour),
            px: 8784,
        };
        let mut asked = Vec::new();
        let (data, means) = query_means_in_parts(&query, |q| {
            asked.push(q.clone());
            part_answer(q, true)
        })
        .expect("joined");
        assert_eq!(
            asked
                .iter()
                .map(|q| (q.px, q.from.micros()))
                .collect::<Vec<_>>(),
            [(8192, from.micros()), (592, from.micros() + 8192 * hour)]
        );
        assert_eq!(asked[1].to, query.to);
        assert_eq!(data.tier, perfy_wire::ui::Tier::Hour);
        let env = &data.series[0];
        assert_eq!(
            env.columns.iter().map(|c| c.index).collect::<Vec<_>>(),
            [0, 8191, 8192, 8783]
        );
        assert_eq!(env.gaps.len(), 2);
        assert_eq!(means.means, vec![vec![0.0, 8191.0, 0.0, 591.0]]);
        let counts = means.counts.expect("both parts have counts");
        assert_eq!(counts[0].samples, [1, 2, 1, 2]);
        let mut n = 0;
        let (_, means) = query_means_in_parts(&query, |q| {
            n += 1;
            part_answer(q, n == 1)
        })
        .expect("joined");
        assert_eq!(means.counts, None);
        let narrow = SeriesQuery {
            px: 100,
            to: perfy_model::time::Timestamp::from_micros(from.micros() + 100 * hour),
            ..query.clone()
        };
        let mut calls = 0;
        query_means_in_parts(&narrow, |q| {
            calls += 1;
            assert_eq!(q, &narrow);
            part_answer(q, true)
        })
        .expect("asked");
        assert_eq!(calls, 1);
        let odd = SeriesQuery {
            to: perfy_model::time::Timestamp::from_micros(query.to.micros() + 1),
            ..query
        };
        let e = query_means_in_parts(&odd, |_| panic!("not asked")).expect_err("refused");
        assert_eq!(e.kind, ErrorKind::Server);
    }

    /// Review 585-tests-2: a query asked in parts keeps the not-read spans of every part, in time order, and adds up the
    /// parts' counts left out; a span that crosses the parts' boundary arrives in two halves, which the window's
    /// `history::NotRead` joins into one. Before this test, no test set the spans of a query asked in parts.
    #[test]
    fn a_query_asked_in_parts_keeps_the_not_read_spans_of_every_part() {
        use perfy_wire::timeline::{NotReadCause, NotReadSpan};
        let hour = 3_600_000_000i64;
        let from =
            perfy_model::time::Timestamp::from_micros(1_790_000_000 * 1_000_000 / hour * hour);
        let id = perfy_model::identity::SeriesId(4);
        let query = SeriesQuery {
            ids: vec![id],
            from,
            to: perfy_model::time::Timestamp::from_micros(from.micros() + 8784 * hour),
            px: 8784,
        };
        let boundary = from.micros() + 8192 * hour;
        let at = perfy_model::time::Timestamp::from_micros;
        let span = |a: i64, b: i64| NotReadSpan {
            from: at(a),
            to: at(b),
            cause: NotReadCause::Undecodable,
        };
        let (_, means) = query_means_in_parts(&query, |q| {
            let (data, mut means) = part_answer(q, true)?;
            let first = q.from == from;
            means.not_read = vec![perfy_wire::ui::SeriesNotRead {
                spans: if first {
                    vec![
                        span(from.micros(), from.micros() + hour),
                        span(boundary - hour, boundary),
                    ]
                } else {
                    vec![span(boundary, boundary + hour)]
                },
                left_out: if first { 3 } else { 4 },
            }];
            Ok((data, means))
        })
        .expect("joined");
        let joined = means.not_read.first().expect("one entry per series");
        let n =
            crate::ui::pages::history::NotRead::of((query.from, query.to), [id], &means.not_read);
        assert_eq!(
            (
                joined
                    .spans
                    .iter()
                    .map(|s| (s.from.micros(), s.to.micros()))
                    .collect::<Vec<_>>(),
                joined.left_out,
                n.of_series(id).to_vec(),
            ),
            (
                vec![
                    (from.micros(), from.micros() + hour),
                    (boundary - hour, boundary),
                    (boundary, boundary + hour)
                ],
                7,
                vec![
                    (from.micros(), from.micros() + hour),
                    (boundary - hour, boundary + hour)
                ],
            )
        );
    }

    /// ADVICE-BG: the service's "being prepared" refusal is its own kind, not a lost connection or a busy
    /// service; the service's own time-out stays a busy reply (BUSY-1).
    #[test]
    fn the_preparing_refusal_is_its_own_kind_and_a_time_out_stays_busy() {
        let refusal = |code, detail: &str| {
            SourceError::from(ClientError::Server(perfy_wire::ui::ErrorReply {
                req_id: Some(3),
                code,
                detail: detail.to_owned(),
            }))
        };
        let preparing = refusal(ErrorCode::Unavailable, perfy_wire::ui::ADVICE_PREPARING);
        let timeout = refusal(ErrorCode::Timeout, "the query timed out");
        assert_eq!(
            (preparing.kind, preparing.headline(), timeout.kind),
            (
                ErrorKind::Preparing,
                "Advice is being prepared",
                ErrorKind::Timeout
            )
        );
    }

    /// A refusal as the pipe client reports it (`ClientError::Server`'s text).
    fn refusal(proto: u32, build: &str) -> SourceError {
        SourceError::new(
            ErrorKind::ProtocolMismatch,
            &format!(
                "server error ProtocolMismatch: the server speaks protocol {proto}, build {build}"
            ),
        )
    }

    /// H3-04 (BC-1057): a refusal of the service reads, on a page, as what the page could not do and the service's
    /// own sentence; never as "The service reported an error" or the protocol's code name. Other errors keep their
    /// headline.
    #[test]
    fn a_page_words_a_refusal_with_its_subject_and_the_services_sentence() {
        use perfy_wire::ui::{ErrorCode, ErrorReply};
        let refused = |code, detail: &str| {
            SourceError::from(perfy_ipc::client::ClientError::Server(ErrorReply {
                req_id: Some(4),
                code,
                detail: detail.to_owned(),
            }))
        };
        let bad = refused(
            ErrorCode::BadRequest,
            "compare windows lie between 2000 and 2200 UTC",
        );
        assert_eq!(
            bad.page_text("The comparison could not be made"),
            "The comparison could not be made: the service did not accept this request: compare windows lie \
             between 2000 and 2200 UTC"
        );
        assert_eq!(
            bad.cause_text(),
            "the service did not accept this request: compare windows lie between 2000 and 2200 UTC"
        );
        for code in [
            ErrorCode::TooLarge,
            ErrorCode::UnknownSeries,
            ErrorCode::Internal,
            ErrorCode::Malformed,
        ] {
            let text =
                refused(code, "detail").page_text("The Bottlenecks page could not be loaded");
            assert!(
                text.starts_with("The Bottlenecks page could not be loaded: ")
                    && !text.contains("reported an error")
                    && !text.contains("server error")
                    && !text.contains(&format!("{code:?}")),
                "{text}"
            );
        }
        let closed = SourceError::new(ErrorKind::Closed, "the server closed the connection");
        assert_eq!(
            closed.page_text("The Bottlenecks page could not be loaded"),
            "The service closed the connection: the server closed the connection"
        );
    }

    /// Bug class BC-132: one message for several causes. Both directions of a mismatch read "restart the UI after
    /// the upgrade", which does not help when the service is the older side.
    #[test]
    fn each_mismatch_direction_has_its_own_cause() {
        let older = refusal(PROTO_VERSION - 1, "0.0.1").cause();
        assert!(
            older
                .starts_with("The Perfy service is older than this window (service 0.0.1, window "),
            "{older}"
        );
        assert!(older.ends_with("Finish the upgrade or restart the Perfy service."));
        let newer = refusal(PROTO_VERSION + 1, "99.0.0").cause();
        assert!(
            newer.starts_with(
                "This window is older than the Perfy service (service 99.0.0, window "
            ),
            "{newer}"
        );
        assert!(newer.ends_with("Close and reopen Perfy."));
        // Same protocol: the release decides; another build of the same release names both.
        let same = |build: &str| refusal(PROTO_VERSION, build).mismatch();
        assert!(matches!(
            same("99.0.0"),
            Some(Mismatch::ServiceNewer { .. })
        ));
        assert!(matches!(same("0.0.0"), Some(Mismatch::ServiceOlder { .. })));
        let other = format!("{}+other", perfy_wire::BUILD_ID);
        assert_eq!(
            same(&other),
            Some(Mismatch::Other {
                service: Some(other.clone())
            })
        );
        let unknown = SourceError::new(ErrorKind::ProtocolMismatch, "server error").mismatch();
        assert_eq!(unknown, Some(Mismatch::Other { service: None }));
        assert_eq!(SourceError::new(ErrorKind::Closed, "x").mismatch(), None);
    }

    #[test]
    fn windows_error_codes_give_cause_sentences() {
        let os = |code: u32| {
            SourceError::from(ClientError::Os(perfy_win::Error::win32(
                "CreateFileW",
                code,
            )))
        };
        let not_running = os(2);
        assert_eq!(not_running.os_code, Some(2));
        assert!(
            not_running
                .cause()
                .starts_with("The Perfy service is not running. Start it in Services")
        );
        assert!(
            os(109)
                .cause()
                .starts_with("The Perfy service stopped or restarted.")
        );
        assert!(os(231).cause().starts_with("The Perfy service is busy"));
        let denied = os(5);
        assert_eq!(denied.kind, ErrorKind::Denied);
        assert!(
            denied
                .cause()
                .starts_with("Perfy's service lets only the account that installed Perfy")
        );
        // A broken pipe while reading arrives as a connection error.
        let read = SourceError::from(ClientError::Conn(perfy_ipc::conn::ConnError::Os(
            perfy_win::Error::win32("ReadFile", 109),
        )));
        assert_eq!(read.kind, ErrorKind::Closed);
        assert!(
            read.cause()
                .starts_with("The Perfy service stopped or restarted.")
        );
    }

    /// ipc.md §2.3: the window says when the service speaks an older protocol than the request needs and what that
    /// leaves out; nothing for a service of that protocol or later (BC-870: a protocol 3 service after the bump to 4
    /// still serves the v3 requests).
    #[test]
    fn an_older_service_is_named_with_what_it_lacks() {
        let ack = |proto| HelloAck {
            proto_version: proto,
            build_id: perfy_wire::ui::BuildId::new(perfy_wire::BUILD_ID).expect("valid"),
        };
        let text = older_service(&ack(2), 3, "process rows").expect("older");
        assert!(
            text.starts_with(&format!(
                "The Perfy service is older than this window (service protocol 2, window protocol {PROTO_VERSION})"
            )),
            "{text}"
        );
        assert!(
            text.contains("process rows needs the upgraded service"),
            "{text}"
        );
        assert!(text.ends_with("Finish the upgrade or restart the Perfy service."));
        assert_eq!(older_service(&ack(PROTO_VERSION), 3, "process rows"), None);
        assert_eq!(older_service(&ack(3), 3, "process rows"), None);
        assert!(older_service(&ack(3), 4, "the Sessions page").is_some());
    }

    /// DEC-119: a missing pipe or a broken one reads as a stopped service; every other cause as an unreachable
    /// one, with its own banner heading; the window title stays ASCII.
    #[test]
    fn a_stopped_service_is_told_apart_from_an_unreachable_one() {
        let os = |code: u32| {
            SourceError::from(ClientError::Os(perfy_win::Error::win32(
                "CreateFileW",
                code,
            )))
        };
        let stopped = [SourceError::new(ErrorKind::NotRunning, "x"), os(2), os(109)];
        for e in &stopped {
            assert!(e.service_stopped(), "{e:?}");
            assert_eq!(e.badge(), "Service stopped");
            assert_eq!(e.title_problem(), "service not running");
        }
        assert_eq!(
            stopped[0].banner_heading(),
            "The Perfy service is not running"
        );
        assert_eq!(stopped[2].banner_heading(), "The Perfy service stopped");
        let unreachable = [
            (
                os(5),
                "Perfy is not allowed to read its service",
                "access denied",
            ),
            (
                os(231),
                "Perfy cannot reach its service",
                "service unreachable",
            ),
            (
                refusal(PROTO_VERSION + 1, "99.0.0"),
                "This window and the Perfy service do not match",
                "version mismatch",
            ),
            (
                SourceError::new(ErrorKind::Refused, "x"),
                "Perfy refused a program posing as its service",
                "service unreachable",
            ),
            (
                SourceError::new(ErrorKind::Timeout, "x"),
                "Perfy cannot reach its service",
                "service unreachable",
            ),
        ];
        for (e, heading, title) in &unreachable {
            assert!(!e.service_stopped(), "{e:?}");
            assert_eq!(e.badge(), "Service unreachable");
            assert_eq!(e.banner_heading(), *heading);
            assert_eq!(e.title_problem(), *title);
        }
        for e in stopped.iter().chain(unreachable.iter().map(|(e, _, _)| e)) {
            assert!(e.title_problem().is_ascii(), "{e:?}");
        }
    }

    /// DEC-119: the connection texts use the user's word "service", as the top bar's badge does; "collector"
    /// stays in developer-facing details.
    #[test]
    fn connection_texts_name_the_service_not_the_collector() {
        let kinds = [
            ErrorKind::NotRunning,
            ErrorKind::Refused,
            ErrorKind::Denied,
            ErrorKind::ProtocolMismatch,
            ErrorKind::Timeout,
            ErrorKind::Closed,
            ErrorKind::Server,
            ErrorKind::Unsupported,
        ];
        for kind in kinds {
            for code in [None, Some(2), Some(5), Some(109), Some(231)] {
                let mut e = SourceError::new(kind, "x");
                e.os_code = code;
                for text in [
                    e.headline().to_owned(),
                    e.cause(),
                    e.banner_heading().to_owned(),
                    e.badge().to_owned(),
                    e.title_problem().to_owned(),
                ] {
                    assert!(
                        !text.to_lowercase().contains("collector"),
                        "{kind:?} {code:?}: {text}"
                    );
                }
            }
        }
        assert_eq!(
            SourceError::new(ErrorKind::NotRunning, "x").headline(),
            "Service not running"
        );
    }

    #[test]
    fn only_mismatch_and_denied_errors_are_permanent() {
        assert!(refusal(1, "0.0.1").is_permanent());
        assert!(SourceError::new(ErrorKind::Denied, "x").is_permanent());
        for kind in [
            ErrorKind::NotRunning,
            ErrorKind::Refused,
            ErrorKind::Timeout,
            ErrorKind::Closed,
            ErrorKind::Server,
            ErrorKind::Unsupported,
        ] {
            assert!(!SourceError::new(kind, "x").is_permanent(), "{kind:?}");
        }
    }
}
