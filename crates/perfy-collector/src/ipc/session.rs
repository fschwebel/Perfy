//! One UI-pipe connection (ipc.md §2.3, §6.2-§6.4), on its own thread.
//!
//! 0. A connection counts against its client's Windows session from its start ([`super::Limits::per_session`] per
//!    pipe, R476-B5); beyond, it is answered `QuotaExceeded` and closed at once, before the `Hello` wait.
//! 1. The first frame must arrive within [`super::Limits::hello_timeout`]. The caller's SID comes from its
//!    token (checked impersonation at identification level); a connection whose token cannot be read is
//!    dropped without an answer.
//! 2. The first message must be `Hello` with this build's `proto_version` and `build_id` and a UI or CLI
//!    client kind; the caller may hold at most [`super::Limits::per_caller`] connections. Any failure is
//!    answered with `Error` and the connection is closed. A `Hello` of the agent kind on the agent pipe or on a
//!    console pipe of a host with an agent hub continues in [`super::agent_session::serve`]; the agent pipe
//!    refuses every other kind, the UI pipe the agent kind.
//! 3. Requests are answered in order. A frame above 64 KiB (refused at its prefix), an undecodable message or
//!    a second `Hello` closes the connection after an `Error`; `BadRequest`, `UnknownSeries`, `Timeout` and
//!    the other request errors keep it open.
//! 4. Subscriptions read the live ring from its oldest frame on (the store holds everything older), then
//!    follow it; a subscriber that fell behind the ring receives `Lagged` with the count of lost frames. The frames
//!    read for the pushes take from the caller's request budget, one token per [`FRAMES_PER_TOKEN`] (R476-B4), and
//!    leave [`super::budget::PUSH_RESERVE`] tokens to the caller's requests (R476b2).
//! 5. A reply or push the client does not read within the write timeout, or 10 minutes without a request and
//!    without a subscription, closes the connection.
//! 6. Stop (BC-67): the session checks the server's stop flag before every write; once it is set, a write
//!    waits at most [`super::STOP_WRITE`]. One round of pushes sends at most [`ROUND`] ring batches per
//!    subscription, so requests and the stop flag are checked between rounds.
//! 7. Waits (item 255, BC-2975): between two turns the thread waits for a request frame, the stop event or its
//!    wake-up event, and for nothing else: the live ring raises the wake-up after each frame it takes in while
//!    the connection has a subscription ([`super::ring::LiveRing::watch`]), and the thread reads the ring after
//!    every wake-up and before every wait. Its only deadlines are the idle time-out while it has no subscription,
//!    [`POLL`] between two rounds while the ring holds more than one round for a subscription (the pace of
//!    the catch-up after a `Subscribe`, as before), and the end of the decoded blocks kept for its `QuerySeries`
//!    while it keeps some (item 506, [`super::kept_reads`]: `Limits::kept_idle` after the last one that read sealed
//!    blocks through them). Without a wake-up event (its creation failed) the thread reads with the [`POLL`]
//!    deadline as before item 255.

use super::budget::Priority;
use super::handlers::{self, Refusal};
use super::kept_reads::ConnectionKept;
use super::pool::PoolError;
use super::{Context, PipeRole};
use perfy_ipc::conn::{Awaited, ConnError, Incoming};
use perfy_ipc::server::Connection;
use perfy_model::frame::GroupFrame;
use perfy_model::identity::SeriesId;
use perfy_model::log::{Level, Logger};
use perfy_model::sanitize::{self, Redaction};
use perfy_model::time::Timestamp;
use perfy_store::kept_blocks::DecodedBlocks;
use perfy_win::pipe::WakeEvent;
use perfy_wire::codec::DecodeError;
use perfy_wire::frame::MAX_RESPONSE_PAYLOAD;
use perfy_wire::model::{MAX_DETAIL, MAX_FRAME_SAMPLES};
use perfy_wire::ui::{
    ADVICE_PREPARING, ClientKind, ClientMessage, ErrorCode, ErrorReply, HelloAck, PROTO_VERSION,
    Push, RETRY_LATER, Reply, Request, SeriesSelection, ServerMessage,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Client kinds allowed on the UI pipe.
const ALLOWED: [ClientKind; 2] = [ClientKind::Ui, ClientKind::Cli];
/// The pause between two rounds of pushes while a subscription has more than one round to catch up, and the
/// longest wait of a session without a wake-up event.
const POLL: Duration = Duration::from_millis(50);
/// Ring frames read per batch.
const BATCH: usize = 64;
/// Batches per subscription and round.
const ROUND: usize = 4;
/// Ring frames read for the pushes per token of the caller's request budget (R476-B4): a `Subscribe` replays the
/// whole ring (up to 16 384 frames) above normal priority, and the budget counted only the request, so a caller that
/// subscribed again and again had the replays served above normal. Charged by frames read, also those an empty
/// selection pushes nothing of. Live frames come about ten a second, so the window's subscription costs a token every
/// few seconds.
const FRAMES_PER_TOKEN: usize = 64;

struct Subscription {
    id: u64,
    /// Sorted ids, or `None` for all series.
    ids: Option<Vec<SeriesId>>,
    cursor: u64,
}

/// The write side of a connection, with the write timeout. Every error detail passes through it, redacted
/// (data directory and user-profile paths) and sanitized within the wire's 256 bytes.
pub(super) struct Out<'a> {
    pub(super) c: &'a mut Connection,
    pub(super) timeout: Duration,
    pub(super) redaction: &'a Redaction,
    pub(super) log: &'a Logger,
}

impl Out<'_> {
    /// Sends one message; an error means the connection is unusable.
    fn send(&mut self, m: &ServerMessage) -> Result<(), ()> {
        let frame = encode(m, self.redaction)?;
        self.write(frame)
    }

    /// Writes one frame from [`Out::encode`], handing its buffer to the pipe (item 539: not copied into the pipe's
    /// write slot).
    fn write(&mut self, frame: Vec<u8>) -> Result<(), ()> {
        let mib = u32::try_from(frame.len() >> 20).unwrap_or(u32::MAX);
        let mut timeout = self.timeout + Duration::from_secs(1) * mib;
        if self.c.stopping() {
            timeout = timeout.min(super::STOP_WRITE);
        }
        self.c
            .conn
            .write_frame(frame, MAX_RESPONSE_PAYLOAD, timeout)
            .map_err(|_| ())
    }

    pub(super) fn error(
        &mut self,
        req_id: Option<u64>,
        code: ErrorCode,
        detail: &str,
    ) -> Result<(), ()> {
        self.log.log(
            Level::Debug,
            "ipc",
            "error answered",
            &[("code", &format!("{code:?}")), ("detail", detail)],
        );
        self.send(&ServerMessage::Error(ErrorReply {
            req_id,
            code,
            detail: sanitize::redacted(detail, self.redaction, MAX_DETAIL),
        }))
    }

    /// Sends a reply; the reply is dropped once encoded, before its frame is written (item 539: a `QuerySeries`
    /// reply of 8 MB is not held while its frame of 8 MB waits for the client). The message is a temporary of the
    /// statement that encodes it, so nothing can hold it past that statement.
    fn reply(&mut self, req_id: u64, reply: Reply) -> Result<(), ()> {
        let frame = encode(&ServerMessage::Reply { req_id, reply }, self.redaction)?;
        self.write(frame)
    }
}

/// One message as a frame ([`ServerMessage::to_frame`]); one that does not encode (a cap exceeded) becomes an
/// `Internal` error for the same request, its detail redacted. `Err` only when that error does not encode either.
pub(super) fn encode(m: &ServerMessage, redaction: &Redaction) -> Result<Vec<u8>, ()> {
    m.to_frame().or_else(|e| {
        let req_id = match m {
            ServerMessage::Reply { req_id, .. } => Some(*req_id),
            _ => None,
        };
        let fallback = ServerMessage::Error(ErrorReply {
            req_id,
            code: ErrorCode::Internal,
            detail: sanitize::redacted(
                &format!("the answer could not be encoded: {e}"),
                redaction,
                MAX_DETAIL,
            ),
        });
        fallback.to_frame().map_err(|_| ())
    })
}

/// The error answer to a refused frame prefix.
fn prefix_error(e: &DecodeError) -> (ErrorCode, String) {
    match e {
        DecodeError::TooLarge { .. } => (
            ErrorCode::TooLarge,
            "request frame larger than 64 KiB".to_owned(),
        ),
        other => (ErrorCode::Malformed, format!("bad frame: {other}")),
    }
}

/// Serves one connection of a listener of `role` until it ends.
pub fn serve(mut c: Connection, ctx: &Arc<Context>, role: PipeRole) {
    let limits = ctx.limits;
    // R476-B5: counted from its start, by the client's Windows session (from the pipe, no byte needed), before the
    // `Hello` wait; held until the connection ends.
    let session = c.conn.pipe().client_session_id().ok();
    let Some(_session_slot) = ctx.acquire_session(role, session) else {
        // A warning, as the per-caller refusal below (R476b2); the logger limits each key's rate.
        ctx.log.warn(
            "ipc",
            &format!(
                "a connection was refused: its Windows session holds {} already",
                limits.per_session
            ),
        );
        let _ = Out {
            c: &mut c,
            timeout: super::STOP_WRITE,
            redaction: &ctx.redaction,
            log: &ctx.log,
        }
        .error(
            None,
            ErrorCode::QuotaExceeded,
            &format!(
                "at most {} connections of one Windows session",
                limits.per_session
            ),
        );
        return;
    };
    let first = match c.conn.read_frame(Instant::now() + limits.hello_timeout) {
        Ok(Incoming::Frame(p)) => p,
        Ok(Incoming::TimedOut) => {
            let mut out = Out {
                c: &mut c,
                timeout: Duration::from_millis(200),
                redaction: &ctx.redaction,
                log: &ctx.log,
            };
            let _ = out.error(None, ErrorCode::Timeout, "no Hello within 2 s");
            return;
        }
        Ok(Incoming::Closed) | Err(ConnError::Os(_) | ConnError::WriteTimeout) => return,
        Err(ConnError::BadPrefix(e)) => {
            let (code, detail) = prefix_error(&e);
            let _ = Out {
                c: &mut c,
                timeout: limits.write_timeout,
                redaction: &ctx.redaction,
                log: &ctx.log,
            }
            .error(None, code, &detail);
            return;
        }
    };
    // The caller's identity: from its token only (ipc.md §3 rule 5).
    let Ok(sid) = c.conn.pipe().client_token().and_then(|t| t.user_sid()) else {
        return;
    };
    let mut out = Out {
        c: &mut c,
        timeout: limits.write_timeout,
        redaction: &ctx.redaction,
        log: &ctx.log,
    };
    let hello = match ClientMessage::from_payload(&first) {
        Ok(ClientMessage {
            req_id,
            request: Request::Hello(h),
        }) => (req_id, h),
        Ok(m) => {
            let _ = out.error(
                Some(m.req_id),
                ErrorCode::HelloRequired,
                "the first message must be Hello",
            );
            return;
        }
        Err(e) => {
            let _ = out.error(None, ErrorCode::Malformed, &format!("bad Hello: {e}"));
            return;
        }
    };
    let (req_id, hello) = hello;
    if hello.client_kind == ClientKind::Agent
        && role != PipeRole::Ui
        && let Some(hub) = &ctx.agents
    {
        let hub = Arc::clone(hub);
        super::agent_session::serve(&mut out, ctx, &hub, &sid, req_id, &hello);
        return;
    }
    if role == PipeRole::Agent {
        let _ = out.error(
            Some(req_id),
            ErrorCode::ClientKindNotAllowed,
            "only the agent may connect to the agent pipe",
        );
        return;
    }
    // The agent speaks its own protocol version (perfy_wire::agent), so its kind is refused before the UI version
    // is compared: the answer names the real reason.
    if hello.client_kind == ClientKind::Agent {
        let _ = out.error(
            Some(req_id),
            ErrorCode::ClientKindNotAllowed,
            "this client kind is not allowed on the UI pipe",
        );
        return;
    }
    let Some(slot) = ctx.acquire(&sid) else {
        ctx.log.warn(
            "ipc",
            &format!(
                "a connection was refused: the caller holds {} already",
                limits.per_caller
            ),
        );
        let _ = out.error(
            Some(req_id),
            ErrorCode::QuotaExceeded,
            &format!("at most {} connections per caller", limits.per_caller),
        );
        return;
    };
    let build = perfy_ipc::client::build_id();
    if let Err(code) = hello.check(PROTO_VERSION, &build, &ALLOWED) {
        let detail = match code {
            ErrorCode::ClientKindNotAllowed => {
                "this client kind is not allowed on the UI pipe".to_owned()
            }
            _ => format!(
                "the server speaks protocol {PROTO_VERSION}, build {}",
                build.as_str()
            ),
        };
        let _ = out.error(Some(req_id), code, &detail);
        return;
    }
    let ack = HelloAck {
        proto_version: PROTO_VERSION,
        build_id: build,
    };
    if out.reply(req_id, Reply::HelloAck(ack)).is_err() {
        return;
    }
    let _ = run(&mut out, ctx, &sid, &slot);
}

/// The request loop after an accepted `Hello`.
fn run(
    out: &mut Out<'_>,
    ctx: &Arc<Context>,
    sid: &str,
    slot: &super::CallerSlot,
) -> Result<(), ()> {
    let limits = ctx.limits;
    let mut subs: Vec<Subscription> = Vec::new();
    let mut next_sub = 1u64;
    let mut last_request = Instant::now();
    // The listener raised this thread above normal; requests beyond the caller's budget run at normal (T3-F02;
    // the budget is the caller SID's, shared by its connections and kept across reconnects, R2-F01).
    let mut level = Priority::AboveNormal;
    // Item 255: raised by the ring while this connection has a subscription; `None` (creation failed): the
    // waits keep the POLL deadline of before.
    let wake = WakeEvent::new().ok().map(Arc::new);
    let stop = out.c.stop_event();
    let mut watch = None;
    // A subscription has more than one round to catch up.
    let mut behind = false;
    // Ring frames read for the pushes and not charged to the budget yet (R476-B4).
    let mut uncharged = 0usize;
    // Item 506: the decoded sealed blocks of the connection's `QuerySeries` requests, dropped `kept_idle` after the
    // last one that read sealed blocks through them, when a request leaves them empty, and when the connection ends.
    let mut kept = ConnectionKept::default();
    loop {
        ctx.session_turns
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if out.c.stopping() {
            return Ok(());
        }
        let now = Instant::now();
        let deadline = if subs.is_empty() {
            last_request.checked_add(limits.idle_timeout)
        } else if behind || wake.is_none() {
            now.checked_add(POLL)
        } else {
            None
        };
        let deadline = earliest(deadline, kept.expiry(limits.kept_idle));
        match out
            .c
            .conn
            .read_frame_or_wake(deadline, &stop, wake.as_deref())
        {
            Ok(Awaited::Frame(payload)) => {
                last_request = Instant::now();
                serve_at(slot.take(last_request), &mut level, &ctx.log);
                handle(out, ctx, sid, &payload, &mut subs, &mut next_sub, &mut kept)?;
            }
            Ok(Awaited::TimedOut | Awaited::Woken) => {}
            // The flag is set before the event: the next turn ends the session.
            Ok(Awaited::Stopped) => continue,
            Ok(Awaited::Closed) | Err(ConnError::Os(_) | ConnError::WriteTimeout) => return Ok(()),
            Err(ConnError::BadPrefix(e)) => {
                let (code, detail) = prefix_error(&e);
                let _ = out.error(None, code, &detail);
                return Ok(());
            }
        }
        kept.expire(Instant::now(), limits.kept_idle);
        if subs.is_empty() && last_request.elapsed() >= limits.idle_timeout {
            let _ = out.error(None, ErrorCode::Timeout, "idle for too long");
            return Ok(());
        }
        // Registered before the ring is read below, so a frame taken in after that read wakes the next wait.
        if subs.is_empty() {
            watch = None;
        } else if watch.is_none()
            && let Some(wake) = &wake
        {
            watch = Some(ctx.ring.watch(Arc::clone(wake)));
        }
        behind = false;
        for sub in &mut subs {
            behind |= push(out, ctx, sub, &mut uncharged)?;
        }
        // The pushes are the caller's work too: beyond its budget the next ones run at normal priority, and they
        // leave the budget's reserve to the caller's requests (R476b2), which a request takes back above normal.
        while uncharged >= FRAMES_PER_TOKEN {
            uncharged -= FRAMES_PER_TOKEN;
            serve_at(slot.take_for_pushes(Instant::now()), &mut level, &ctx.log);
        }
    }
}

/// The earlier of two deadlines (`None`: none).
fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Sets the connection thread to `wanted` when it is not there yet; a failure leaves the level as it was
/// (logged: the request is still answered).
fn serve_at(wanted: Priority, current: &mut Priority, log: &Logger) {
    if wanted == *current {
        return;
    }
    let set = match wanted {
        Priority::AboveNormal => perfy_win::sched::above_normal_priority(),
        Priority::Normal => perfy_win::sched::normal_priority(),
    };
    match set {
        Ok(()) => *current = wanted,
        Err(e) => log.warn("ipc", &format!("connection thread priority unchanged: {e}")),
    }
}

/// Answers one request; an `Err` closes the connection.
fn handle(
    out: &mut Out<'_>,
    ctx: &Arc<Context>,
    sid: &str,
    payload: &[u8],
    subs: &mut Vec<Subscription>,
    next_sub: &mut u64,
    kept: &mut ConnectionKept,
) -> Result<(), ()> {
    let ClientMessage { req_id, request } = match ClientMessage::from_payload(payload) {
        Ok(m) => m,
        Err(e) => {
            let _ = out.error(None, ErrorCode::Malformed, &format!("bad message: {e}"));
            return Err(());
        }
    };
    let with_spans = matches!(request, Request::QuerySeriesNotRead(_));
    let answer: Result<Reply, Refusal> = match request {
        Request::Hello(_) => {
            let _ = out.error(Some(req_id), ErrorCode::HelloRequired, "Hello came twice");
            return Err(());
        }
        Request::Status => {
            let host = ctx.host();
            let no_agent = ctx
                .agents
                .as_ref()
                .is_none_or(|hub| hub.no_agent_in_session());
            Ok(Reply::Status(handlers::status(
                host.state,
                &host.providers,
                host.config_error,
                no_agent,
                &ctx.redaction,
            )))
        }
        Request::Diagnostics { quick_check: _ } => {
            let (db, uptime, host) = (ctx.db_path.clone(), ctx.uptime(), ctx.host());
            let (redaction, totals) = (ctx.redaction.clone(), Arc::clone(&ctx.stored_totals));
            on_pool(ctx, move || {
                handlers::diagnostics(&db, uptime, &host, &redaction, &totals, Instant::now())
                    .map(Reply::Diagnostics)
            })
        }
        Request::Catalog { epoch } => {
            let (db, kept) = (ctx.db_path.clone(), Arc::clone(&ctx.kept_catalog));
            let revision = super::lock(&ctx.store)
                .as_ref()
                .map(|s| s.catalogue.clone());
            on_pool(ctx, move || {
                handlers::catalog(&db, epoch, &kept, revision.as_ref()).map(Reply::Catalog)
            })
        }
        Request::Inventory => {
            let (db, names) = (ctx.db_path.clone(), Arc::clone(&ctx.last_names));
            let kept = Arc::clone(&ctx.kept_inventory);
            on_pool(ctx, move || {
                Ok(Reply::Inventory(handlers::inventory(&db, &names, &kept)))
            })
        }
        Request::Annotate(a) => handlers::annotate(ctx, sid, &a).map(|()| Reply::Ack),
        Request::Mark(m) => {
            let client = out.c.conn.pipe().client_process_id().ok();
            handlers::mark(ctx, sid, client, &m).map(|()| Reply::Ack)
        }
        // ADVICE-BG: the advice without a time is the worker's kept result, answered at once (item 254: the request
        // keeps it current, and the first one after a pause waits for an evaluation when it is out of date);
        // ADVICE-PARTS: the advice as of a given time is evaluated by the worker as well, refused as being prepared
        // until it is ready.
        Request::Advice { at } if ctx.worker.get().is_some() => {
            let answer = match at {
                None => ctx.worker.get().map(super::advice_bg::Worker::kept),
                Some(at) => match super::advice_wire::check_at(at) {
                    Err(refusal) => Some(Err(refusal)),
                    Ok(()) => ctx.worker.get().map(|w| w.timed(at, ctx.now())),
                },
            };
            match answer {
                Some(Ok(r)) => Ok(Reply::Advice(Box::new((*r).clone()))),
                Some(Err(refusal)) => Err(refusal),
                None => Err((ErrorCode::Unavailable, ADVICE_PREPARING.to_owned())),
            }
        }
        Request::Advice { at } => advice_on_pool(ctx, sid, at),
        Request::AdviceStatus => Ok(Reply::AdviceStatus(Box::new(ctx.advice.status()))),
        // Protocol 7 (#87, #88): the history and recording settings; the changes from configured readers only,
        // rate-limited (ipc.md §6.2).
        Request::Settings => super::settings_wire::settings(ctx),
        Request::SetRetention { choice } => super::settings_wire::set_retention(ctx, sid, choice),
        Request::SetRecording { on } => super::settings_wire::set_recording(ctx, sid, on),
        // Protocol 8 (item 219): the oldest data per retention tier, for the window's shortening question.
        Request::HistorySpan => super::settings_wire::history_span(ctx, sid),
        // Protocol 9 (item 479, DEC-251): the records of Now's tiles, as of the store's clock.
        Request::QueryRecords(q) => {
            let (db, shared, now) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block), ctx.now());
            let log = Arc::clone(&ctx.log);
            on_pool_capped(ctx, sid, move || {
                super::records_wire::records(&db, &shared, &q, now, &log).map(Reply::Records)
            })
        }
        Request::Compare(c) => {
            let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
            let log = Arc::clone(&ctx.log);
            on_pool_capped(ctx, sid, move || {
                super::advice_wire::compare(&db, &shared, &c, &log)
                    .map(|r| Reply::Compare(Box::new(r)))
            })
        }
        // Protocol 11 (item 585): `QuerySeriesNotRead` is `QuerySeries` from the same reads, kept blocks included, with
        // the spans of each series whose stored data were not read.
        Request::QuerySeries(q) | Request::QuerySeriesNotRead(q) => match handlers::check_query(&q)
        {
            Err(r) => Err(r),
            Ok(()) => {
                let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
                // Item 506: through the connection's decoded blocks, kept for its next `QuerySeries`.
                let limits = (ctx.limits.kept_connections, ctx.limits.kept_bytes);
                let held = kept.for_request(&ctx.kept, limits, Instant::now());
                let answer = on_pool_capped(ctx, sid, move || {
                    let read = |blocks: Option<&mut DecodedBlocks>| {
                        if with_spans {
                            handlers::query_series_not_read(&db, &shared, &q, blocks)
                                .map(|r| Reply::SeriesDataNotRead(Box::new(r)))
                        } else {
                            handlers::query_series(&db, &shared, &q, blocks).map(Reply::SeriesData)
                        }
                    };
                    match held.as_deref() {
                        Some(held) => held.read(read),
                        None => read(None),
                    }
                });
                kept.after_request(Instant::now());
                answer
            }
        },
        Request::Subscribe(selection) => {
            if subs.len() >= ctx.limits.subscriptions {
                Err((
                    ErrorCode::QuotaExceeded,
                    format!(
                        "at most {} subscriptions per connection",
                        ctx.limits.subscriptions
                    ),
                ))
            } else {
                let sub_id = *next_sub;
                *next_sub = next_sub.wrapping_add(1);
                let ids = match selection {
                    SeriesSelection::All => None,
                    SeriesSelection::Ids(mut ids) => {
                        ids.sort_unstable();
                        ids.dedup();
                        Some(ids)
                    }
                };
                subs.push(Subscription {
                    id: sub_id,
                    ids,
                    cursor: ctx.ring.oldest(),
                });
                Ok(Reply::Subscribed { sub_id })
            }
        }
        Request::Unsubscribe { sub_id } => {
            let before = subs.len();
            subs.retain(|s| s.id != sub_id);
            if subs.len() < before {
                Ok(Reply::Ack)
            } else {
                Err((ErrorCode::BadRequest, format!("no subscription {sub_id}")))
            }
        }
        // Requests run one at a time, so the request to cancel has already been answered.
        Request::Cancel { .. } => Ok(Reply::Ack),
        Request::Processes => Ok(Reply::Processes(handlers::processes(&ctx.ring))),
        Request::Health => {
            let (db, host) = (ctx.db_path.clone(), ctx.host());
            on_pool(ctx, move || Ok(Reply::Health(handlers::health(&db, &host))))
        }
        Request::QuerySeriesMeans(q) => match handlers::check_query(&q) {
            Err(r) => Err(r),
            Ok(()) => {
                let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
                on_pool_capped(ctx, sid, move || {
                    handlers::query_means(&db, &shared, &q).map(Reply::SeriesMeans)
                })
            }
        },
        Request::QuerySeriesCoverage(q) => match handlers::check_query(&q) {
            Err(r) => Err(r),
            Ok(()) => {
                let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
                on_pool_capped(ctx, sid, move || {
                    handlers::query_coverage(&db, &shared, &q).map(Reply::SeriesCoverage)
                })
            }
        },
        // Protocol 11 (item 585): the same reads, with the spans of each series whose stored data were not read.
        Request::QuerySeriesCoverageNotRead(q) => match handlers::check_query(&q) {
            Err(r) => Err(r),
            Ok(()) => {
                let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
                on_pool_capped(ctx, sid, move || {
                    handlers::query_coverage_not_read(&db, &shared, &q)
                        .map(|r| Reply::SeriesCoverageNotRead(Box::new(r)))
                })
            }
        },
        Request::Timeline(t) => {
            let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
            on_pool_capped(ctx, sid, move || {
                super::timeline_wire::timeline(&db, &shared, &t)
                    .map(|r| Reply::Timeline(Box::new(r)))
            })
        }
        // Protocol 10 (item 531): the same reads, with the spans whose stored labels were not read.
        Request::TimelineNotRead(t) => {
            let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
            on_pool_capped(ctx, sid, move || {
                super::timeline_wire::timeline_not_read(&db, &shared, &t)
                    .map(|r| Reply::TimelineNotRead(Box::new(r)))
            })
        }
        Request::Sessions(q) => match super::sessions_wire::check(&q) {
            Err(r) => Err(r),
            Ok(()) => {
                let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
                on_pool_capped(ctx, sid, move || {
                    super::sessions_wire::sessions(&db, &shared, &q)
                        .map(|r| Reply::Sessions(Box::new(r)))
                })
            }
        },
        Request::Explain { at } => explain(ctx, sid, at),
    };
    match answer {
        Ok(reply) => out.reply(req_id, reply),
        Err((code, detail)) => out.error(Some(req_id), code, &detail),
    }
}

/// `Explain` of the second of `at` for caller `sid`: one at a time per caller (its slot), on the query pool in its read
/// turn (item 572, [`crate::read_turns`]): after the Advice evaluation, another caller's Explain or the relabel's step
/// that reads now, so that the machine facts of its range (up to 54 MB at the caps of `MachineFacts::from_items`) are
/// held once in the process. Past the request's deadline (the query timeout) its caller has had the timeout's answer,
/// and the job does not read.
pub(super) fn explain(ctx: &Arc<Context>, sid: &str, at: Timestamp) -> Result<Reply, Refusal> {
    let Some(slot) = ctx.begin_explain(sid) else {
        return Err((
            ErrorCode::QuotaExceeded,
            format!("one Explain at a time per account; {RETRY_LATER}"),
        ));
    };
    let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
    let turns = Arc::clone(&ctx.turns);
    let deadline = Instant::now()
        .checked_add(ctx.limits.query_timeout)
        .unwrap_or_else(Instant::now);
    on_pool_capped(ctx, sid, move || {
        let _slot = slot;
        explain_in_turn(&turns, deadline, || {
            super::timeline_wire::explain(&db, &shared, at).map(|r| Reply::Explain(Box::new(r)))
        })
    })
}

/// The pool job of an `Explain` (item 572): `read` runs while the job holds its Explain turn, and not at all when
/// the turn is not free at `deadline` or `deadline` has passed (the request's `Timeout`, which its caller has had).
pub(super) fn explain_in_turn(
    turns: &crate::read_turns::ReadTurns,
    deadline: Instant,
    read: impl FnOnce() -> Result<Reply, Refusal>,
) -> Result<Reply, Refusal> {
    let Some(turn) = turns.explain(deadline) else {
        return Err((ErrorCode::Timeout, "the query timed out".to_owned()));
    };
    let reply = read();
    drop(turn);
    reply
}

/// `Advice` for caller `sid` when the background worker did not start: evaluated on the query pool, one of the
/// caller's costly store reads, in the Advice evaluation's read turn (item 572, BC-3625), so that its peak does not
/// add to an Explain's or a relabel step's. Its job waits for that turn until the request's deadline (the query
/// timeout, item 602) and, past it, neither takes the turn nor evaluates: its caller has had the timeout's answer, and
/// the job leaves its query thread and its caller's job slot.
pub(super) fn advice_on_pool(
    ctx: &Arc<Context>,
    sid: &str,
    at: Option<Timestamp>,
) -> Result<Reply, Refusal> {
    let (db, shared) = (ctx.db_path.clone(), Arc::clone(&ctx.open_block));
    let (log, record) = (Arc::clone(&ctx.log), Arc::clone(&ctx.advice));
    let started = ctx.now();
    let for_time = at.is_some();
    let at = at.unwrap_or(started);
    let refresh = super::advice_bg::live_refresh(ctx.refresh.get(), at, started);
    let turns = Arc::clone(&ctx.turns);
    let deadline = Instant::now()
        .checked_add(ctx.limits.query_timeout)
        .unwrap_or_else(Instant::now);
    on_pool_capped(ctx, sid, move || {
        let Some(turn) = turns.advice_by(crate::read_turns::ADVICE_WAIT, deadline) else {
            return Err((ErrorCode::Timeout, "the query timed out".to_owned()));
        };
        let reply = super::advice_bg::evaluate_timed(
            (&db, &shared),
            at,
            started,
            for_time,
            &log,
            &record,
            refresh.as_deref(),
        )
        .map(|r| Reply::Advice(Box::new(r)));
        drop(turn);
        reply
    })
}

/// Runs a store read on the query pool with the query timeout.
fn on_pool(
    ctx: &Arc<Context>,
    f: impl FnOnce() -> Result<Reply, Refusal> + Send + 'static,
) -> Result<Reply, Refusal> {
    match ctx.pool.run(ctx.limits.query_timeout, f) {
        Ok(answer) => answer,
        Err(PoolError::Timeout) => Err((ErrorCode::Timeout, "the query timed out".to_owned())),
        Err(PoolError::Busy) => Err((
            ErrorCode::Unavailable,
            format!("every query thread is busy; {RETRY_LATER}"),
        )),
        Err(PoolError::Gone) => Err((ErrorCode::Unavailable, "the server is stopping".to_owned())),
        Err(PoolError::Panicked) => Err((
            ErrorCode::Internal,
            "the request failed; the service log has the details".to_owned(),
        )),
    }
}

/// [`on_pool`] for a costly store read, within the caller's running jobs ([`Context::begin_job`], CR-R10-F02):
/// the slot travels with the job and is released when the job ends, also after the request timed out.
pub(super) fn on_pool_capped(
    ctx: &Arc<Context>,
    sid: &str,
    f: impl FnOnce() -> Result<Reply, Refusal> + Send + 'static,
) -> Result<Reply, Refusal> {
    let Some(slot) = ctx.begin_job(sid) else {
        return Err((
            ErrorCode::Unavailable,
            format!(
                "{} store queries of this account are still running; {RETRY_LATER}",
                ctx.limits.jobs_per_caller
            ),
        ));
    };
    on_pool(ctx, move || {
        let _slot = slot;
        f()
    })
}

/// The samples of `frame` that `ids` selects, in parts of at most 4096 samples (same group and tick).
fn select(frame: &GroupFrame, ids: Option<&[SeriesId]>) -> Vec<GroupFrame> {
    let samples: Vec<_> = match ids {
        None => frame.samples.clone(),
        Some(ids) => frame
            .samples
            .iter()
            .filter(|(id, _)| ids.binary_search(id).is_ok())
            .copied()
            .collect(),
    };
    samples
        .chunks(MAX_FRAME_SAMPLES)
        .map(|part| GroupFrame {
            group: frame.group,
            tick: frame.tick,
            samples: part.to_vec(),
        })
        .collect()
}

/// Sends what the ring holds beyond the subscription's cursor, at most [`ROUND`] batches, and adds the frames read
/// to `read_frames`; stops early once the server is stopping (an `Err` then ends the session). `Ok(true)`: the
/// round ended with full batches, so the ring may hold more for this subscription.
fn push(
    out: &mut Out<'_>,
    ctx: &Context,
    sub: &mut Subscription,
    read_frames: &mut usize,
) -> Result<bool, ()> {
    for _ in 0..ROUND {
        if out.c.stopping() {
            return Err(());
        }
        let read = ctx.ring.read_from(sub.cursor, BATCH);
        *read_frames = read_frames.saturating_add(read.frames.len());
        if read.dropped > 0 {
            out.send(&ServerMessage::Push {
                sub_id: sub.id,
                push: Push::Lagged {
                    dropped: read.dropped,
                },
            })?;
        }
        let done = read.frames.len() < BATCH;
        for (_, frame) in &read.frames {
            for part in select(frame, sub.ids.as_deref()) {
                if out.c.stopping() {
                    return Err(());
                }
                out.send(&ServerMessage::Push {
                    sub_id: sub.id,
                    push: Push::Frame(part),
                })?;
            }
        }
        sub.cursor = read.next;
        if done {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::super::budget::Budget;
    use super::*;
    use perfy_win::sched::{ThreadPriority, current_thread_priority};

    /// T3-F02: a connection thread beyond its request budget drops to normal priority, and goes back above
    /// normal once a request is within the budget again.
    #[test]
    fn os_a_connection_beyond_its_budget_is_served_at_normal_priority() {
        let levels = std::thread::spawn(|| {
            perfy_win::sched::above_normal_priority().expect("raise");
            let log = crate::logging::null();
            let start = Instant::now();
            let mut budget = Budget::new(start);
            let mut level = Priority::AboveNormal;
            let mut seen = Vec::new();
            for _ in 0..super::super::budget::BURST + 1 {
                serve_at(budget.take(start), &mut level, &log);
            }
            seen.push(current_thread_priority().ok());
            serve_at(
                budget.take(start + super::super::budget::REFILL_ONE),
                &mut level,
                &log,
            );
            seen.push(current_thread_priority().ok());
            seen
        })
        .join()
        .expect("thread");
        assert_eq!(
            levels,
            [
                Some(ThreadPriority::Normal),
                Some(ThreadPriority::AboveNormal)
            ]
        );
    }
}
