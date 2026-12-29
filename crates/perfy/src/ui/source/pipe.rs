//! The production [`DataSource`]: the UI pipe through `perfy_ipc::client::Client`, which opens the pipe with
//! identification-level SQOS and authenticates the server (owner SID, and for the installed service the PID of the
//! running `Perfy` service) before it writes `Hello` (ipc.md §4).
//!
//! Endpoints: the installed service (`Perfy.Ui.v1`, [`ServerCheck::collector_service`]) or, in debug builds only, a
//! console host (`perfy-dev-*` / `perfy-test-*`, owned by the current user, [`ServerCheck::console_host`]).
//!
//! Protocol (ipc.md §2.3): the source sends this build's `Hello` (`PROTO_VERSION`). A server that refuses it and
//! states an older protocol from `OLDEST_PROTO_VERSION` on with this build's id is the older service between an
//! upgrade of the files and its restart: the source connects again with a `Hello` of that protocol and keeps working
//! with its requests; the newer requests (v3: process rows, Timeline, Explain, Health, column means; v4: Sessions;
//! v5: the Advice evaluation times; v7: the history and recording settings) then answer `Unsupported` with
//! [`super::older_service`]'s sentence, and nothing is sent. The Timeline is asked as `TimelineNotRead` over protocol 10
//! and as `Timeline`, without the not-read spans, over protocol 3 to 9 (item 531). The column means come with their sample counts over protocol 6 and later (`QuerySeriesCoverage`) and
//! without them over protocol 3 to 5 (`QuerySeriesMeans`). Over protocol 11 (item 585) the series and the column means
//! are asked as `QuerySeriesNotRead` and `QuerySeriesCoverageNotRead`, with the spans whose stored data were not read;
//! over protocol 2 to 10 as before, without a span.

use super::{DataSource, ErrorKind, SourceError, TopProcesses};
use perfy_ipc::client::{Client, ServerCheck};
use perfy_ipc::name::{UI_PIPE, check_console_name};
use perfy_model::process::{Activity, ProcessSection};
use perfy_model::retention::Choice;
use perfy_wire::settings::SettingsReply;
use perfy_wire::ui::{
    CatalogReply, ClientKind, DiagnosticsReply, Hello, HelloAck, InventorySnapshot,
    OLDEST_PROTO_VERSION, PROTO_VERSION, Push, Reply, Request, SeriesData, SeriesQuery,
    SeriesSelection, StatusReply,
};
use std::time::Duration;

/// Time allowed for opening the pipe, `Hello` and each request (the server answers `Hello` within 2 s and
/// times out queries after 5 s).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

/// Which pipe the UI connects to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub name: String,
    pub check: ServerCheck,
}

impl Endpoint {
    /// The installed collector service's UI pipe.
    pub fn service() -> Endpoint {
        Endpoint {
            name: UI_PIPE.to_owned(),
            check: ServerCheck::collector_service(),
        }
    }

    /// A console host's pipe (`perfy-dev-<pid>-<random>` or `perfy-test-<uuid>`); production names are refused.
    pub fn console(name: &str) -> Result<Endpoint, String> {
        check_console_name(name).map_err(|e| e.to_string())?;
        Ok(Endpoint {
            name: name.to_owned(),
            check: ServerCheck::console_host(),
        })
    }
}

/// The pipe client as a [`DataSource`].
pub struct PipeSource {
    endpoint: Endpoint,
    hello: Option<Hello>,
    client: Option<Client>,
    timeout: Duration,
}

impl PipeSource {
    pub fn new(endpoint: Endpoint) -> PipeSource {
        PipeSource {
            endpoint,
            hello: None,
            client: None,
            timeout: REQUEST_TIMEOUT,
        }
    }

    /// Sends this `Hello` instead of the build's own, without the fallback to an older protocol (tests of the
    /// protocol-mismatch state).
    pub fn with_hello(mut self, hello: Hello) -> PipeSource {
        self.hello = Some(hello);
        self
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The protocol of the connection: this build's, or an older one (from [`OLDEST_PROTO_VERSION`]) with an older
    /// service; `None` while not connected.
    pub fn protocol(&self) -> Option<u32> {
        self.client.as_ref().map(|c| c.hello_ack().proto_version)
    }

    fn client(&mut self) -> Result<&mut Client, SourceError> {
        self.client
            .as_mut()
            .ok_or_else(|| SourceError::new(ErrorKind::Closed, "not connected"))
    }

    fn request(&mut self, request: Request) -> Result<Reply, SourceError> {
        let timeout = self.timeout;
        let result = self.client()?.request(request, timeout);
        result.map_err(|e| self.fail(e.into()))
    }

    /// A request of protocol `since` or later: `Unsupported` over an older connection, with the sentence that names
    /// the older service; nothing is sent (the service would close the connection as malformed).
    fn request_since(
        &mut self,
        since: u32,
        request: Request,
        what: &str,
    ) -> Result<Reply, SourceError> {
        let ack = self.client()?.hello_ack().clone();
        if ack.proto_version < since {
            return Err(SourceError::new(
                ErrorKind::Unsupported,
                &super::older_service(&ack, since, what).unwrap_or_default(),
            ));
        }
        self.request(request)
    }

    /// A protocol 3 request ([`Self::request_since`]).
    fn request_v3(&mut self, request: Request, what: &str) -> Result<Reply, SourceError> {
        self.request_since(3, request, what)
    }

    /// Drops the connection after a transport failure, so that the session reconnects. A time-out is not one: the
    /// service is slow, the connection is sound, and the client skips the late reply of a timed-out request
    /// (`Client::request`), so the next request is answered on the same connection and the live subscription goes on.
    fn fail(&mut self, e: SourceError) -> SourceError {
        if matches!(e.kind, ErrorKind::Closed | ErrorKind::NotRunning) {
            self.client = None;
        }
        e
    }

    fn connect_with(&self, hello: Hello) -> Result<Client, SourceError> {
        Client::connect_with(
            &self.endpoint.name,
            &self.endpoint.check,
            hello,
            self.timeout,
        )
        .map_err(SourceError::from)
    }
}

/// The `Hello` to send again after `refusal`: the server's protocol with this build's id when the server states an
/// older protocol this build still speaks (`OLDEST_PROTO_VERSION` to `PROTO_VERSION` - 1) and this build's id (an
/// older service of the same release), else `None`.
pub fn fallback_hello(refusal: &SourceError) -> Option<Hello> {
    if refusal.kind != ErrorKind::ProtocolMismatch {
        return None;
    }
    let (proto, build) = super::server_version(&refusal.detail)?;
    ((OLDEST_PROTO_VERSION..PROTO_VERSION).contains(&proto) && build == perfy_wire::BUILD_ID).then(
        || Hello {
            proto_version: proto,
            ..perfy_ipc::client::hello(ClientKind::Ui)
        },
    )
}

fn unexpected(what: &str, reply: &Reply) -> SourceError {
    let name = match reply {
        Reply::HelloAck(_) => "HelloAck",
        Reply::Status(_) => "Status",
        Reply::Diagnostics(_) => "Diagnostics",
        Reply::Catalog(_) => "Catalog",
        Reply::Inventory(_) => "Inventory",
        Reply::SeriesData(_) => "SeriesData",
        Reply::Subscribed { .. } => "Subscribed",
        Reply::Ack => "Ack",
        Reply::Advice(_) => "Advice",
        Reply::Compare(_) => "Compare",
        Reply::Processes(_) => "Processes",
        Reply::Timeline(_) => "Timeline",
        Reply::Explain(_) => "Explain",
        Reply::Health(_) => "Health",
        Reply::SeriesMeans(_) => "SeriesMeans",
        Reply::Sessions(_) => "Sessions",
        Reply::AdviceStatus(_) => "AdviceStatus",
        Reply::SeriesCoverage(_) => "SeriesCoverage",
        Reply::Settings(_) => "Settings",
        Reply::HistorySpan(_) => "HistorySpan",
        Reply::Records(_) => "Records",
        Reply::TimelineNotRead(_) => "TimelineNotRead",
        Reply::SeriesDataNotRead(_) => "SeriesDataNotRead",
        Reply::SeriesCoverageNotRead(_) => "SeriesCoverageNotRead",
    };
    SourceError::new(ErrorKind::Server, &format!("{name} in reply to {what}"))
}

impl DataSource for PipeSource {
    fn describe(&self) -> String {
        format!("pipe {}", self.endpoint.name)
    }

    fn connect(&mut self) -> Result<HelloAck, SourceError> {
        self.client = None;
        let client = match &self.hello {
            Some(hello) => self.connect_with(hello.clone())?,
            None => match self.connect_with(perfy_ipc::client::hello(ClientKind::Ui)) {
                Ok(c) => c,
                Err(refusal) => match fallback_hello(&refusal) {
                    Some(hello) => self.connect_with(hello)?,
                    None => return Err(refusal),
                },
            },
        };
        let ack = client.hello_ack().clone();
        self.client = Some(client);
        Ok(ack)
    }

    fn disconnect(&mut self) {
        self.client = None;
    }

    fn status(&mut self) -> Result<StatusReply, SourceError> {
        match self.request(Request::Status)? {
            Reply::Status(s) => Ok(s),
            other => Err(unexpected("Status", &other)),
        }
    }

    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError> {
        match self.request(Request::Diagnostics { quick_check: false })? {
            Reply::Diagnostics(d) => Ok(d),
            other => Err(unexpected("Diagnostics", &other)),
        }
    }

    fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
        match self.request(Request::Catalog { epoch })? {
            Reply::Catalog(c) => Ok(c),
            other => Err(unexpected("Catalog", &other)),
        }
    }

    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError> {
        match self.request(Request::Inventory)? {
            Reply::Inventory(i) => Ok(i),
            other => Err(unexpected("Inventory", &other)),
        }
    }

    fn query_series(&mut self, query: &SeriesQuery) -> Result<SeriesData, SourceError> {
        match self.request(Request::QuerySeries(query.clone()))? {
            Reply::SeriesData(d) => Ok(d),
            other => Err(unexpected("QuerySeries", &other)),
        }
    }

    /// `QuerySeriesNotRead` over protocol 11 (item 585); over protocol 2 to 10, `QuerySeries` without a span, so that
    /// the window keeps drawing those times as gaps and shows no error (UIR-06, BC-870: decided by the protocol that
    /// brought the connection).
    fn query_series_not_read(
        &mut self,
        query: &SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesDataNotRead, SourceError> {
        if self.protocol().is_some_and(|p| p >= 11) {
            return match self.request(Request::QuerySeriesNotRead(query.clone()))? {
                Reply::SeriesDataNotRead(d) => Ok(*d),
                other => Err(unexpected("QuerySeriesNotRead", &other)),
            };
        }
        self.query_series(query)
            .map(|data| super::without_not_read(query, data))
    }

    fn subscribe(&mut self, selection: SeriesSelection) -> Result<u64, SourceError> {
        match self.request(Request::Subscribe(selection))? {
            Reply::Subscribed { sub_id } => Ok(sub_id),
            other => Err(unexpected("Subscribe", &other)),
        }
    }

    fn next_push(&mut self, timeout: Duration) -> Result<Option<(u64, Push)>, SourceError> {
        let result = self.client()?.next_push(timeout);
        result.map_err(|e| self.fail(e.into()))
    }

    /// The `Processes` request of protocol 3 (UIR-39); `Unsupported` over protocol 2, which hides the Processes
    /// card and the foreground item (UIR-D8).
    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError> {
        match self.request_v3(Request::Processes, "process rows")? {
            Reply::Processes(p) => Ok(p.map(|p| TopProcesses {
                section: ProcessSection {
                    group: p.group,
                    tick: p.tick,
                    activity: Activity::Unknown,
                    data: p.data,
                },
                interval_us: i64::try_from(p.interval_us).unwrap_or(i64::MAX),
            })),
            other => Err(unexpected("Processes", &other)),
        }
    }

    fn advice(
        &mut self,
        at: Option<perfy_model::time::Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
        match self.request(Request::Advice { at })? {
            Reply::Advice(a) => Ok(*a),
            other => Err(unexpected("Advice", &other)),
        }
    }

    fn compare(
        &mut self,
        request: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        match self.request(Request::Compare(request.clone()))? {
            Reply::Compare(c) => Ok(*c),
            other => Err(unexpected("Compare", &other)),
        }
    }

    fn timeline(
        &mut self,
        request: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineReply, SourceError> {
        match self.request_v3(Request::Timeline(*request), "the Bottlenecks page")? {
            Reply::Timeline(t) => Ok(*t),
            other => Err(unexpected("Timeline", &other)),
        }
    }

    /// `TimelineNotRead` over protocol 10 (item 531); over protocol 3 to 9, `Timeline` without a span, so that the window
    /// keeps the gap's words and shows no error (UIR-06, BC-870: decided by the protocol that brought the connection).
    fn timeline_not_read(
        &mut self,
        request: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineNotRead, SourceError> {
        if self.protocol().is_some_and(|p| p >= 10) {
            return match self.request(Request::TimelineNotRead(*request))? {
                Reply::TimelineNotRead(t) => Ok(*t),
                other => Err(unexpected("TimelineNotRead", &other)),
            };
        }
        self.timeline(request)
            .map(|reply| perfy_wire::timeline::TimelineNotRead {
                reply,
                not_read: Vec::new(),
                not_read_left_out: 0,
            })
    }

    fn explain(
        &mut self,
        at: perfy_model::time::Timestamp,
    ) -> Result<perfy_wire::timeline::ExplainReply, SourceError> {
        match self.request_v3(Request::Explain { at }, "Explain")? {
            Reply::Explain(e) => Ok(*e),
            other => Err(unexpected("Explain", &other)),
        }
    }

    fn health(&mut self) -> Result<perfy_wire::health::HealthReply, SourceError> {
        match self.request_v3(Request::Health, "the health counters")? {
            Reply::Health(h) => Ok(h),
            other => Err(unexpected("Health", &other)),
        }
    }

    /// `QuerySeriesCoverageNotRead` over protocol 11 (item 585: with the spans not read); `QuerySeriesCoverage` over
    /// protocol 6 to 10; over protocol 3 to 5, `QuerySeriesMeans` without the sample counts (the window then marks the
    /// energies of minute and hour columns as approximate).
    fn query_series_means(
        &mut self,
        query: &SeriesQuery,
    ) -> Result<(SeriesData, super::ColumnMeans), SourceError> {
        if self.protocol().is_some_and(|p| p >= 11) {
            return match self.request(Request::QuerySeriesCoverageNotRead(query.clone()))? {
                Reply::SeriesCoverageNotRead(c) => Ok(super::split_coverage_not_read(*c)),
                other => Err(unexpected("QuerySeriesCoverageNotRead", &other)),
            };
        }
        if self.protocol().is_some_and(|p| p >= 6) {
            return match self.request(Request::QuerySeriesCoverage(query.clone()))? {
                Reply::SeriesCoverage(c) => Ok(super::split_coverage(c)),
                other => Err(unexpected("QuerySeriesCoverage", &other)),
            };
        }
        match self.request_v3(Request::QuerySeriesMeans(query.clone()), "column means")? {
            Reply::SeriesMeans(m) => Ok(super::split_means(m)),
            other => Err(unexpected("QuerySeriesMeans", &other)),
        }
    }

    fn sessions(
        &mut self,
        request: &perfy_wire::sessions::SessionsRequest,
    ) -> Result<perfy_wire::sessions::SessionsReply, SourceError> {
        match self.request_since(4, Request::Sessions(*request), "the Sessions page")? {
            Reply::Sessions(s) => Ok(*s),
            other => Err(unexpected("Sessions", &other)),
        }
    }

    fn advice_status(&mut self) -> Result<perfy_wire::advice::AdviceStatusReply, SourceError> {
        match self.request_since(5, Request::AdviceStatus, "the Advice evaluation times")? {
            Reply::AdviceStatus(s) => Ok(*s),
            other => Err(unexpected("AdviceStatus", &other)),
        }
    }

    fn settings(&mut self) -> Result<SettingsReply, SourceError> {
        self.settings_request(Request::Settings, "Settings")
    }

    fn set_retention(&mut self, choice: Choice) -> Result<SettingsReply, SourceError> {
        self.settings_request(Request::SetRetention { choice }, "SetRetention")
    }

    fn history_span(&mut self) -> Result<perfy_wire::settings::HistorySpan, SourceError> {
        match self.request_since(8, Request::HistorySpan, "the age of the stored history")? {
            Reply::HistorySpan(s) => Ok(s),
            other => Err(unexpected("HistorySpan", &other)),
        }
    }

    fn set_recording(&mut self, on: bool) -> Result<SettingsReply, SourceError> {
        self.settings_request(Request::SetRecording { on }, "SetRecording")
    }

    fn records(
        &mut self,
        query: &perfy_wire::records::RecordsQuery,
    ) -> Result<perfy_wire::records::Records, SourceError> {
        let request = Request::QueryRecords(query.clone());
        match self.request_since(9, request, "the tops of the summary tiles")? {
            Reply::Records(r) => Ok(r),
            other => Err(unexpected("QueryRecords", &other)),
        }
    }
}

impl PipeSource {
    /// A protocol 7 settings request, answered with `Settings` (#87, #88).
    fn settings_request(
        &mut self,
        request: Request,
        name: &str,
    ) -> Result<SettingsReply, SourceError> {
        match self.request_since(7, request, "the history and recording settings")? {
            Reply::Settings(s) => Ok(*s),
            other => Err(unexpected(name, &other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_ipc::conn::Incoming;
    use perfy_ipc::server::{Connection, Handler, Listener, ListenerConfig};
    use perfy_wire::ui::{
        BuildId, ClientMessage, ErrorCode, ErrorReply, ServerMessage, ServiceState,
    };
    use std::sync::Arc;
    use std::time::Instant;

    /// A protocol 2 server of build `build` ([`old_server`]).
    fn v2_server(name: &str, build: &'static str) -> Listener {
        old_server(name, build, 2)
    }

    /// A server of protocol `proto` and build `build`: it refuses every other `Hello` as the collector does, then
    /// answers `Status` and refuses the rest.
    fn old_server(name: &str, build: &'static str, proto: u32) -> Listener {
        let user = perfy_win::token::process_user_sid().expect("user");
        let sddl = perfy_ipc::sddl::console_host(&user).expect("sddl");
        let handler: Handler = Arc::new(move |mut c: Connection| {
            loop {
                let Ok(Incoming::Frame(p)) =
                    c.conn.read_frame(Instant::now() + Duration::from_secs(5))
                else {
                    return;
                };
                let Ok(ClientMessage { req_id, request }) = ClientMessage::from_payload(&p) else {
                    return;
                };
                let (answer, end) = match request {
                    Request::Hello(h)
                        if h.proto_version == proto && h.build_id.as_str() == build =>
                    {
                        (
                            ServerMessage::Reply {
                                req_id,
                                reply: Reply::HelloAck(HelloAck {
                                    proto_version: proto,
                                    build_id: BuildId::new(build).expect("valid"),
                                }),
                            },
                            false,
                        )
                    }
                    Request::Hello(_) => (
                        ServerMessage::Error(ErrorReply {
                            req_id: Some(req_id),
                            code: ErrorCode::ProtocolMismatch,
                            detail: format!("the server speaks protocol {proto}, build {build}"),
                        }),
                        true,
                    ),
                    Request::Status => (
                        ServerMessage::Reply {
                            req_id,
                            reply: Reply::Status(StatusReply {
                                state: ServiceState::Running,
                                config_error: false,
                                no_agent_in_session: false,
                                sources: Vec::new(),
                            }),
                        },
                        false,
                    ),
                    Request::QuerySeriesMeans(_) if proto >= 3 => (
                        ServerMessage::Reply {
                            req_id,
                            reply: Reply::SeriesMeans(perfy_wire::ui::SeriesMeans {
                                tier: perfy_wire::ui::Tier::Minute,
                                series: Vec::new(),
                            }),
                        },
                        false,
                    ),
                    Request::Timeline(t) if proto >= 3 => (
                        ServerMessage::Reply {
                            req_id,
                            reply: Reply::Timeline(Box::new(empty_timeline(&t))),
                        },
                        false,
                    ),
                    // Item 531: the protocol 10 reply, with one not-read span over the range's first minute.
                    Request::TimelineNotRead(t) if proto >= 10 => (
                        ServerMessage::Reply {
                            req_id,
                            reply: Reply::TimelineNotRead(Box::new(
                                perfy_wire::timeline::TimelineNotRead {
                                    reply: empty_timeline(&t),
                                    not_read: vec![perfy_wire::timeline::NotReadSpan {
                                        from: t.from,
                                        to: t.to.min(perfy_model::time::Timestamp::from_micros(
                                            t.from.micros().saturating_add(60_000_000),
                                        )),
                                        cause: perfy_wire::timeline::NotReadCause::Quarantined,
                                    }],
                                    not_read_left_out: 0,
                                },
                            )),
                        },
                        false,
                    ),
                    // Item 585: the series of a query with no column, then, from protocol 11, one not-read span over
                    // the range's first minute for each.
                    Request::QuerySeries(q) => (
                        ServerMessage::Reply {
                            req_id,
                            reply: Reply::SeriesData(empty_series(&q)),
                        },
                        false,
                    ),
                    Request::QuerySeriesNotRead(q) if proto >= 11 => (
                        ServerMessage::Reply {
                            req_id,
                            reply: Reply::SeriesDataNotRead(Box::new(
                                perfy_wire::ui::SeriesDataNotRead {
                                    data: empty_series(&q),
                                    not_read: first_minute_not_read(&q),
                                },
                            )),
                        },
                        false,
                    ),
                    Request::QuerySeriesCoverage(q) if proto >= 6 => (
                        ServerMessage::Reply {
                            req_id,
                            reply: Reply::SeriesCoverage(empty_coverage(&q)),
                        },
                        false,
                    ),
                    Request::QuerySeriesCoverageNotRead(q) if proto >= 11 => (
                        ServerMessage::Reply {
                            req_id,
                            reply: Reply::SeriesCoverageNotRead(Box::new(
                                perfy_wire::ui::SeriesCoverageNotRead {
                                    data: empty_coverage(&q),
                                    not_read: first_minute_not_read(&q),
                                },
                            )),
                        },
                        false,
                    ),
                    // The protocol 7 collector before the settings step (S6) refuses the settings requests so.
                    Request::Settings
                    | Request::SetRetention { .. }
                    | Request::SetRecording { .. }
                        if proto >= 7 =>
                    {
                        (
                            ServerMessage::Error(ErrorReply {
                                req_id: Some(req_id),
                                code: ErrorCode::Unavailable,
                                detail: "this service does not serve the settings yet".to_owned(),
                            }),
                            false,
                        )
                    }
                    _ => (
                        ServerMessage::Error(ErrorReply {
                            req_id: Some(req_id),
                            code: ErrorCode::Malformed,
                            detail: "unknown request tag".to_owned(),
                        }),
                        true,
                    ),
                };
                let payload = answer.to_payload().expect("encodes");
                if c.conn
                    .write_payload(
                        &payload,
                        perfy_wire::frame::MAX_RESPONSE_PAYLOAD,
                        Duration::from_secs(5),
                    )
                    .is_err()
                    || end
                {
                    return;
                }
            }
        });
        Listener::start(ListenerConfig::new(name, sddl), handler).expect("listener")
    }

    /// A Timeline reply of the range of `t` without a run.
    fn empty_timeline(
        t: &perfy_wire::timeline::TimelineRequest,
    ) -> perfy_wire::timeline::TimelineReply {
        perfy_wire::timeline::TimelineReply {
            from: t.from,
            to: t.to,
            per: t.per,
            workload: t.workload,
            runs: Vec::new(),
            runs_left_out: 0,
            episodes: Vec::new(),
            episodes_left_out: 0,
            sessions: Vec::new(),
            sessions_left_out: 0,
            events: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn timeline_request() -> perfy_wire::timeline::TimelineRequest {
        perfy_wire::timeline::TimelineRequest {
            from: perfy_model::time::Timestamp::from_secs(1_790_000_000),
            to: perfy_model::time::Timestamp::from_secs(1_790_000_600),
            per: perfy_wire::timeline::TimelinePer::Second,
            workload: None,
        }
    }

    /// A `QuerySeries` reply of `q`'s series without a column or a gap.
    fn empty_series(q: &SeriesQuery) -> SeriesData {
        SeriesData {
            tier: perfy_wire::ui::Tier::Raw,
            series: q
                .ids
                .iter()
                .map(|id| perfy_wire::ui::SeriesEnvelope {
                    id: *id,
                    columns: Vec::new(),
                    gaps: Vec::new(),
                })
                .collect(),
        }
    }

    /// A `QuerySeriesCoverage` reply of `q`'s series without a column or a gap.
    fn empty_coverage(q: &SeriesQuery) -> perfy_wire::ui::SeriesCoverage {
        perfy_wire::ui::SeriesCoverage {
            tier: perfy_wire::ui::Tier::Raw,
            series: q
                .ids
                .iter()
                .map(|id| perfy_wire::ui::CountEnvelope {
                    id: *id,
                    period_us: 1_000_000,
                    columns: Vec::new(),
                    gaps: Vec::new(),
                })
                .collect(),
        }
    }

    /// Item 585: one not-read span over the first minute of `q`'s range for each of its series.
    fn first_minute_not_read(q: &SeriesQuery) -> perfy_wire::ui::ChartNotRead {
        let span = perfy_wire::timeline::NotReadSpan {
            from: q.from,
            to: q.to.min(perfy_model::time::Timestamp::from_micros(
                q.from.micros().saturating_add(60_000_000),
            )),
            cause: perfy_wire::timeline::NotReadCause::Undecodable,
        };
        perfy_wire::ui::ChartNotRead {
            from: q.from,
            to: q.to,
            series: q
                .ids
                .iter()
                .map(|_| perfy_wire::ui::SeriesNotRead {
                    spans: vec![span],
                    left_out: 0,
                })
                .collect(),
        }
    }

    fn series_query() -> SeriesQuery {
        SeriesQuery {
            ids: vec![
                perfy_model::identity::SeriesId(3),
                perfy_model::identity::SeriesId(4),
            ],
            from: perfy_model::time::Timestamp::from_secs(1_790_000_000),
            to: perfy_model::time::Timestamp::from_secs(1_790_003_600),
            px: 60,
        }
    }

    /// Item 585 (UIR-06, BC-870): over protocol 10 the window asks `QuerySeries` and `QuerySeriesCoverage`, which the
    /// older service answers, and gets no not-read span and no error (the service would close the connection on the
    /// protocol 11 requests); over protocol 11 it asks `QuerySeriesNotRead` and `QuerySeriesCoverageNotRead` and gets
    /// the spans of each series.
    #[test]
    fn os_the_series_come_without_not_read_spans_from_an_older_service() {
        let spans = |s: &mut PipeSource| {
            let series = s
                .query_series_not_read(&series_query())
                .expect("series")
                .not_read;
            let (_, means) = s.query_series_means(&series_query()).expect("means");
            (
                series
                    .series
                    .iter()
                    .map(|n| n.spans.len())
                    .collect::<Vec<_>>(),
                means
                    .not_read
                    .iter()
                    .map(|n| n.spans.len())
                    .collect::<Vec<_>>(),
            )
        };
        let name = perfy_ipc::name::test_name();
        let server = old_server(&name, perfy_wire::BUILD_ID, 10);
        let mut s = source(&name);
        assert_eq!(s.connect().expect("connects").proto_version, 10);
        assert_eq!(spans(&mut s), (vec![0, 0], Vec::new()));
        assert_eq!(
            s.status().expect("still connected").state,
            ServiceState::Running
        );
        drop(s);
        server.stop();
        let name = perfy_ipc::name::test_name();
        let server = old_server(&name, perfy_wire::BUILD_ID, PROTO_VERSION);
        let mut s = source(&name);
        assert_eq!(s.connect().expect("connects").proto_version, PROTO_VERSION);
        assert_eq!(spans(&mut s), (vec![1, 1], vec![1, 1]));
        drop(s);
        server.stop();
    }

    /// Item 531 (UIR-06, BC-870): over protocol 9 the window asks `Timeline`, which the older service answers, and gets
    /// no not-read span and no error (the service would close the connection on `TimelineNotRead`); over protocol 10 it
    /// asks `TimelineNotRead` and gets the spans.
    #[test]
    fn os_the_timeline_comes_without_not_read_spans_from_an_older_service() {
        let name = perfy_ipc::name::test_name();
        let server = old_server(&name, perfy_wire::BUILD_ID, 9);
        let mut s = source(&name);
        assert_eq!(s.connect().expect("connects").proto_version, 9);
        let old = s
            .timeline_not_read(&timeline_request())
            .expect("a timeline");
        assert_eq!(
            (old.not_read.len(), old.not_read_left_out, old.reply.from),
            (0, 0, timeline_request().from)
        );
        assert_eq!(
            s.status().expect("still connected").state,
            ServiceState::Running
        );
        drop(s);
        server.stop();
        let name = perfy_ipc::name::test_name();
        let server = old_server(&name, perfy_wire::BUILD_ID, PROTO_VERSION);
        let mut s = source(&name);
        assert_eq!(s.connect().expect("connects").proto_version, PROTO_VERSION);
        let new = s
            .timeline_not_read(&timeline_request())
            .expect("a timeline");
        assert_eq!(new.not_read.len(), 1);
        drop(s);
        server.stop();
    }

    /// A server of this build that answers its first `Status` after `delay` and the others at once, as a service
    /// under full load answers late.
    fn slow_server(name: &str, delay: Duration) -> Listener {
        let user = perfy_win::token::process_user_sid().expect("user");
        let sddl = perfy_ipc::sddl::console_host(&user).expect("sddl");
        let handler: Handler = Arc::new(move |mut c: Connection| {
            let mut first_status = true;
            loop {
                let Ok(Incoming::Frame(p)) =
                    c.conn.read_frame(Instant::now() + Duration::from_secs(5))
                else {
                    return;
                };
                let Ok(ClientMessage { req_id, request }) = ClientMessage::from_payload(&p) else {
                    return;
                };
                let reply = match request {
                    Request::Hello(_) => Reply::HelloAck(HelloAck {
                        proto_version: PROTO_VERSION,
                        build_id: BuildId::new(perfy_wire::BUILD_ID).expect("valid"),
                    }),
                    Request::Status => {
                        if std::mem::take(&mut first_status) {
                            std::thread::sleep(delay);
                        }
                        Reply::Status(StatusReply {
                            state: ServiceState::Running,
                            config_error: false,
                            no_agent_in_session: false,
                            sources: Vec::new(),
                        })
                    }
                    _ => return,
                };
                let payload = ServerMessage::Reply { req_id, reply }
                    .to_payload()
                    .expect("encodes");
                if c.conn
                    .write_payload(
                        &payload,
                        perfy_wire::frame::MAX_RESPONSE_PAYLOAD,
                        Duration::from_secs(5),
                    )
                    .is_err()
                {
                    return;
                }
            }
        });
        Listener::start(ListenerConfig::new(name, sddl), handler).expect("listener")
    }

    /// Keep the pipe on a time-out: a late answer does not mean a lost connection, and the client skips the late
    /// reply (N1 STALE-REPLY), so the next request gets its own answer on the same connection.
    #[test]
    fn os_a_time_out_keeps_the_connection_and_the_next_request_is_answered() {
        let name = perfy_ipc::name::test_name();
        let server = slow_server(&name, Duration::from_millis(700));
        let mut s = source(&name);
        s.timeout = Duration::from_millis(250);
        s.connect().expect("connects");
        let e = s.status().expect_err("the first status is late");
        assert_eq!(e.kind, ErrorKind::Timeout);
        assert!(s.protocol().is_some(), "the connection is kept");
        s.timeout = Duration::from_secs(5);
        assert_eq!(
            s.status().expect("answered on the same connection").state,
            ServiceState::Running
        );
        drop(s);
        server.stop();
    }

    fn source(name: &str) -> PipeSource {
        PipeSource::new(Endpoint::console(name).expect("console name"))
    }

    /// ipc.md §2.3: a protocol 2 service of this build is used with the v2 requests, and the v3 requests say that
    /// the service is older; no v3 request reaches it (it would close the connection as malformed).
    #[test]
    fn os_an_older_service_of_this_build_is_used_over_protocol_2() {
        let name = perfy_ipc::name::test_name();
        let server = v2_server(&name, perfy_wire::BUILD_ID);
        let mut s = source(&name);
        let ack = s.connect().expect("connects with protocol 2");
        assert_eq!(ack.proto_version, 2);
        assert_eq!(s.protocol(), Some(2));
        assert_eq!(s.status().expect("status").state, ServiceState::Running);
        let e = s
            .top_processes()
            .expect_err("no process rows over protocol 2");
        assert_eq!(e.kind, ErrorKind::Unsupported);
        assert!(
            e.detail
                .starts_with("The Perfy service is older than this window"),
            "{}",
            e.detail
        );
        assert!(
            e.detail.contains("process rows needs the upgraded service"),
            "{}",
            e.detail
        );
        assert_eq!(s.health().expect_err("v3").kind, ErrorKind::Unsupported);
        assert_eq!(
            s.explain(perfy_model::time::Timestamp::from_secs(0))
                .expect_err("v3")
                .kind,
            ErrorKind::Unsupported
        );
        assert_eq!(
            s.status().expect("still connected").state,
            ServiceState::Running
        );
        drop(s);
        server.stop();
    }

    fn sessions_request() -> perfy_wire::sessions::SessionsRequest {
        perfy_wire::sessions::SessionsRequest {
            from: perfy_model::time::Timestamp::from_secs(0),
            to: perfy_model::time::Timestamp::from_secs(60),
            workload: None,
        }
    }

    /// The fallback of the previous protocol (ipc.md §2.3): a protocol 3 service of this build is used with the
    /// v3 requests, and the v4 Sessions request says that the service is older without reaching it.
    #[test]
    fn os_an_older_service_of_this_build_is_used_over_protocol_3() {
        let name = perfy_ipc::name::test_name();
        let server = old_server(&name, perfy_wire::BUILD_ID, 3);
        let mut s = source(&name);
        let ack = s.connect().expect("connects with protocol 3");
        assert_eq!(ack.proto_version, 3);
        assert_eq!(s.protocol(), Some(3));
        let e = s
            .sessions(&sessions_request())
            .expect_err("no sessions over protocol 3");
        assert_eq!(e.kind, ErrorKind::Unsupported);
        assert!(
            e.detail
                .contains("the Sessions page needs the upgraded service"),
            "{}",
            e.detail
        );
        assert_eq!(
            s.status().expect("still connected").state,
            ServiceState::Running
        );
        drop(s);
        server.stop();
    }

    /// POWER-COVERAGE: over protocol 5 the column means are asked with `QuerySeriesMeans` (the old service would
    /// close the connection on `QuerySeriesCoverage`) and come without sample counts.
    #[test]
    fn os_an_older_service_answers_the_column_means_without_counts() {
        let name = perfy_ipc::name::test_name();
        let server = old_server(&name, perfy_wire::BUILD_ID, 5);
        let mut s = source(&name);
        assert_eq!(s.connect().expect("connects").proto_version, 5);
        let query = SeriesQuery {
            ids: vec![perfy_model::identity::SeriesId(1)],
            from: perfy_model::time::Timestamp::from_secs(1_790_000_000),
            to: perfy_model::time::Timestamp::from_secs(1_790_003_600),
            px: 60,
        };
        let (data, means) = s.query_series_means(&query).expect("means");
        assert_eq!(data.tier, perfy_wire::ui::Tier::Minute);
        assert_eq!(means.counts, None);
        assert_eq!(
            s.status().expect("still connected").state,
            ServiceState::Running
        );
        drop(s);
        server.stop();
    }

    /// #87, #88: over protocol 6 the settings requests say that the service is older without reaching it (the
    /// service would close the connection as malformed); the connection stays usable.
    #[test]
    fn os_an_older_service_is_sent_no_settings_request() {
        let name = perfy_ipc::name::test_name();
        let server = old_server(&name, perfy_wire::BUILD_ID, 6);
        let mut s = source(&name);
        assert_eq!(s.connect().expect("connects").proto_version, 6);
        let errors = [
            s.settings().expect_err("no settings over protocol 6"),
            s.set_retention(Choice::OneWeek)
                .expect_err("no change over protocol 6"),
            s.set_recording(false)
                .expect_err("no change over protocol 6"),
        ];
        for e in errors {
            assert_eq!(e.kind, ErrorKind::Unsupported);
            assert!(
                e.detail
                    .contains("the history and recording settings needs the upgraded service"),
                "{}",
                e.detail
            );
        }
        assert_eq!(
            s.status().expect("still connected").state,
            ServiceState::Running
        );
        drop(s);
        server.stop();
    }

    /// Item 479: over protocol 8 the records request says that the service is older without reaching it; the
    /// connection stays usable (the tiles keep their stepped top).
    #[test]
    fn os_an_older_service_is_sent_no_records_request() {
        let name = perfy_ipc::name::test_name();
        let server = old_server(&name, perfy_wire::BUILD_ID, 8);
        let mut s = source(&name);
        assert_eq!(s.connect().expect("connects").proto_version, 8);
        let query = perfy_wire::records::RecordsQuery {
            groups: vec![perfy_wire::records::RecordGroup {
                component: perfy_wire::records::Component::NetworkAdapters,
                ids: vec![perfy_model::identity::SeriesId(1)],
            }],
        };
        let e = s.records(&query).expect_err("no records over protocol 8");
        assert_eq!(e.kind, ErrorKind::Unsupported);
        assert!(
            e.detail.contains("the tops of the summary tiles"),
            "{}",
            e.detail
        );
        assert_eq!(
            s.status().expect("still connected").state,
            ServiceState::Running
        );
        drop(s);
        server.stop();
    }

    /// #87, #88: a protocol 7 service that does not serve the settings yet refuses them with `Unavailable`; the
    /// window reads that as "not served", not as a busy service, and the connection stays.
    #[test]
    fn os_a_service_that_does_not_serve_the_settings_says_so() {
        let name = perfy_ipc::name::test_name();
        let server = old_server(&name, perfy_wire::BUILD_ID, PROTO_VERSION);
        let mut s = source(&name);
        assert_eq!(s.connect().expect("connects").proto_version, PROTO_VERSION);
        let e = s.settings().expect_err("not served");
        assert!(e.not_served(), "{e:?}");
        assert!(
            e.detail.contains("does not serve the settings yet"),
            "{}",
            e.detail
        );
        assert!(s.set_recording(false).expect_err("not served").not_served());
        assert_eq!(
            s.status().expect("still connected").state,
            ServiceState::Running
        );
        drop(s);
        server.stop();
    }

    /// Another build of protocol 2 is a mismatch (UIR-06 sentences), as is an explicit `Hello`.
    #[test]
    fn os_an_older_service_of_another_build_is_a_mismatch() {
        let name = perfy_ipc::name::test_name();
        let server = v2_server(&name, "0.0.9");
        let e = source(&name).connect().expect_err("refused");
        assert_eq!(e.kind, ErrorKind::ProtocolMismatch);
        assert!(
            matches!(
                e.mismatch(),
                Some(super::super::Mismatch::ServiceOlder { .. })
            ),
            "{e:?}"
        );
        server.stop();
        let name = perfy_ipc::name::test_name();
        let server = v2_server(&name, perfy_wire::BUILD_ID);
        let e = source(&name)
            .with_hello(perfy_ipc::client::hello(ClientKind::Ui))
            .connect()
            .expect_err("no fallback with an explicit Hello");
        assert_eq!(e.kind, ErrorKind::ProtocolMismatch);
        server.stop();
    }

    #[test]
    fn only_an_older_known_protocol_of_this_build_falls_back() {
        let refusal = |proto: u32, build: &str| {
            SourceError::new(
                ErrorKind::ProtocolMismatch,
                &format!(
                    "server error ProtocolMismatch: the server speaks protocol {proto}, build {build}"
                ),
            )
        };
        for proto in [2, 3, perfy_wire::ui::PREVIOUS_PROTO_VERSION] {
            let hello = fallback_hello(&refusal(proto, perfy_wire::BUILD_ID)).expect("falls back");
            assert_eq!(hello.proto_version, proto);
            assert_eq!(hello.build_id.as_str(), perfy_wire::BUILD_ID);
            assert_eq!(hello.client_kind, ClientKind::Ui);
        }
        assert_eq!(fallback_hello(&refusal(1, perfy_wire::BUILD_ID)), None);
        assert_eq!(
            fallback_hello(&refusal(PROTO_VERSION, perfy_wire::BUILD_ID)),
            None
        );
        assert_eq!(
            fallback_hello(&refusal(PROTO_VERSION + 1, perfy_wire::BUILD_ID)),
            None
        );
        assert_eq!(fallback_hello(&refusal(2, "0.0.9")), None);
        assert_eq!(
            fallback_hello(&SourceError::new(ErrorKind::Closed, "x")),
            None
        );
    }
}
