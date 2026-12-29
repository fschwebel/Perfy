//! Drives a [`DataSource`]: connects, subscribes to every live series, sends the initial requests (Catalog, Status,
//! Diagnostics, Inventory, the process top-N; a time-out there keeps the pipe and the subscription, LE-24), forwards
//! live pushes, refreshes status every [`REFRESH`], answers the UI's
//! commands, and reconnects with exponential backoff (1 s to [`MAX_BACKOFF`]) after any connection failure. Of
//! several queued Timeline, Explain, Sessions or SessionDetail commands only the newest of each kind is sent (UIR-40:
//! one Explain in flight; a newer click replaces an older one that has not left yet), and each one not sent is
//! answered with [`Event::Superseded`] (BC-2963).
//!
//! [`ThreadFeed`] runs a session on a worker thread (production: rendering never waits on the pipe, ui.md §1); a
//! panic in one of its rounds is caught there and reported as a lost connection, which the session opens again on the
//! backoff, after a wait that doubles with each panic in a row until a connection stays open for [`MAX_BACKOFF`]
//! (item 289, BC-522, BC-91, [`Session::panicked`]). [`InlineFeed`] runs it on the caller's thread (tests and
//! screenshots: deterministic, no sleeping).

use super::{Command, DataSource, ErrorKind, Event, SourceError};
use perfy_model::time::{Clock, Timestamp};
use perfy_wire::ui::{CatalogReply, Push, SeriesSelection};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// Period of the status, diagnostics, catalogue and process refresh.
pub const REFRESH: Duration = Duration::from_secs(5);
/// How much before its time the refresh is asked when a live frame arrives then, and how long after its time it
/// waits for one before it is asked alone (P-F05 of the 0.2.4 audit). The service sends live frames every second,
/// so one arrives in this window, and the refresh is asked in the round after that frame's: its snapshots reach the
/// window while it waits to draw the frame (`ui::LIVE_REPAINT_DELAY`), and one pass draws both. Asked at its own
/// time, the refresh fell between two frames four times out of five, and its snapshots had a pass of their own.
pub const REFRESH_WITH_FRAME: Duration = Duration::from_millis(500);
/// How long after its time a refresh without a live frame is asked alone.
pub const REFRESH_ALONE_AFTER: Duration = Duration::from_secs(1);
/// First reconnection delay.
pub const MIN_BACKOFF: Duration = Duration::from_secs(1);
/// Longest reconnection delay.
pub const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Delay before trying again after an error that waiting cannot fix (a version mismatch, a denied account): the
/// user's "Reconnect now" retries at once (UIR-06).
pub const PERMANENT_RETRY: Duration = Duration::from_secs(60);
/// Most pushes forwarded per pump, so that one pump stays short.
const MAX_PUSHES_PER_PUMP: usize = 4096;
/// How many times a query that timed out is asked again (on the backoff) before its page is told (BUSY-BANNER).
pub const MAX_QUERY_RETRIES: u32 = 3;
/// How long the service may stay "busy" (every request timing out) before it is declared lost: a service that
/// answers nothing for this long is not slow, it is stuck or gone.
pub const BUSY_LIMIT: Duration = Duration::from_secs(120);

/// A session over one source.
pub struct Session<S: DataSource> {
    source: S,
    connected: bool,
    next_attempt: Duration,
    backoff: Duration,
    last_refresh: Duration,
    epoch: u64,
    commands: VecDeque<Command>,
    /// When the service began to time out, until a request is answered again (BUSY-BANNER).
    busy_since: Option<Duration>,
    /// The latest time-out of that spell: a spell with no time-out for [`BUSY_LIMIT`] is over.
    busy_last: Duration,
    /// Consecutive busy or time-out replies per request kind ([`kind_of`]; `"refresh"` for the status refresh), for
    /// [`MAX_QUERY_RETRIES`] (BOUND: one kind's answers never reset another's count).
    busy_replies: HashMap<&'static str, u32>,
    /// A live frame arrived in the last round while the refresh was due ([`REFRESH_WITH_FRAME`]): this round asks
    /// the refresh first and does not wait for a push.
    refresh_with_frame: bool,
    /// The command being served, while it is (item 289): after a panic in its round, its page is answered with the
    /// error ([`Session::panicked`]) instead of waiting for an answer that never comes.
    serving: Option<Command>,
    /// Panics in a row (item 289, BC-91): the attempt after one waits [`MIN_BACKOFF`] doubled for each panic before it
    /// in the run, at most [`MAX_BACKOFF`] ([`panic_wait`]). A connection that stays open for [`MAX_BACKOFF`] without
    /// one ends the run; a connection that opens does not, unlike the backoff of a lost pipe: a panic that comes back
    /// on the same data (a push decoded after each subscription, a query a page asks again each round) follows every
    /// open, and reconnected every second.
    panics: u32,
    /// When the connection was last opened, in the session's time.
    opened_at: Duration,
}

/// What a timed-out query leads to.
enum Timeout {
    /// The result is not a timeout.
    No,
    /// The query is asked again after the backoff; nothing is answered yet.
    Again,
    /// The retries are used up: the page is told, the service stays "busy".
    GaveUp,
}

impl<S: DataSource> Session<S> {
    pub fn new(source: S) -> Session<S> {
        Session {
            source,
            connected: false,
            next_attempt: Duration::ZERO,
            backoff: MIN_BACKOFF,
            last_refresh: Duration::ZERO,
            epoch: 0,
            commands: VecDeque::new(),
            busy_since: None,
            busy_last: Duration::ZERO,
            busy_replies: HashMap::new(),
            refresh_with_frame: false,
            serving: None,
            panics: 0,
            opened_at: Duration::ZERO,
        }
    }

    pub fn source(&self) -> &S {
        &self.source
    }

    pub fn push_command(&mut self, command: Command) {
        self.commands.push_back(command);
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// One round of work at time `now` (time since the session started). `wait` bounds how long it may block
    /// on a live push. Returns how long the caller may sleep before the next round when nothing is pending.
    pub fn pump(&mut self, now: Duration, wait: Duration, out: &mut Vec<Event>) -> Duration {
        self.serving = None;
        if !self.connected {
            if now < self.next_attempt {
                // Commands wait for the connection, except a reconnection request.
                if self.commands.iter().any(|c| *c == Command::Reconnect) {
                    self.commands.retain(|c| *c != Command::Reconnect);
                    self.next_attempt = now;
                } else {
                    return self.next_attempt - now;
                }
            }
            self.open(now, out);
            if !self.connected {
                return self.next_attempt.saturating_sub(now);
            }
        }
        // BC-91: a connection open for MAX_BACKOFF without a panic ends a run of panics.
        if now.saturating_sub(self.opened_at) >= MAX_BACKOFF {
            self.panics = 0;
        }
        // BUSY-BANNER: after a time-out the pipe stays open and only the live frames are read until the backoff is
        // over; a "Reconnect now" ends the wait at once.
        let mut held = self.busy_since.is_some() && now < self.next_attempt;
        if held && self.commands.iter().any(|c| *c == Command::Reconnect) {
            held = false;
        }
        while !held && let Some(command) = self.commands.pop_front() {
            self.serving = Some(command.clone());
            match command {
                Command::Query { request, query } => {
                    // Item 585: with the spans not read from a service of protocol 11, none from an older one.
                    let mut answer = self.source.query_series_not_read(&query);
                    let retry = Command::Query {
                        request,
                        query: query.clone(),
                    };
                    let timeout = self.timed_out(now, &retry, &mut answer, out);
                    let (result, not_read) = match answer {
                        Ok(a) => (Ok(a.data), a.not_read.series),
                        Err(e) => (Err(e), Vec::new()),
                    };
                    match timeout {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::Series {
                                request,
                                result,
                                not_read,
                            });
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    let lost = result.as_ref().err().is_some_and(is_connection_loss);
                    out.push(Event::Series {
                        request,
                        result: result.clone(),
                        not_read,
                    });
                    if lost {
                        if let Err(e) = result {
                            self.lose(now, e, out);
                        }
                        return Duration::ZERO;
                    }
                }
                Command::QueryMeans { request, query } => {
                    // POWER-COVERAGE: up to twice the wire's columns, asked in parts.
                    let mut result =
                        super::query_means_in_parts(&query, |q| self.source.query_series_means(q));
                    let retry = Command::QueryMeans {
                        request,
                        query: query.clone(),
                    };
                    match self.timed_out(now, &retry, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::SeriesMeans { request, result });
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(
                        now,
                        result,
                        |result| Event::SeriesMeans { request, result },
                        out,
                    ) {
                        return Duration::ZERO;
                    }
                }
                Command::Advice { request, at } => {
                    let mut result = self.source.advice(at);
                    match self.timed_out(now, &Command::Advice { request, at }, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::Advice { request, result });
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if let Some(e) = result.as_ref().err().filter(|e| is_connection_loss(e)) {
                        let e = e.clone();
                        out.push(Event::Advice { request, result });
                        self.lose(now, e, out);
                        return Duration::ZERO;
                    }
                    out.push(Event::Advice { request, result });
                }
                Command::Compare { request, query } => {
                    let mut result = self.source.compare(&query);
                    let retry = Command::Compare {
                        request,
                        query: query.clone(),
                    };
                    match self.timed_out(now, &retry, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::Compare { request, result });
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if let Some(e) = result.as_ref().err().filter(|e| is_connection_loss(e)) {
                        let e = e.clone();
                        out.push(Event::Compare { request, result });
                        self.lose(now, e, out);
                        return Duration::ZERO;
                    }
                    out.push(Event::Compare { request, result });
                }
                Command::Timeline { request, query } => {
                    if self.superseded(request, |c| matches!(c, Command::Timeline { .. }), out) {
                        continue;
                    }
                    let mut result = self.source.timeline_not_read(&query);
                    let retry = Command::Timeline { request, query };
                    match self.timed_out(now, &retry, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::Timeline { request, result });
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(
                        now,
                        result,
                        |result| Event::Timeline { request, result },
                        out,
                    ) {
                        return Duration::ZERO;
                    }
                }
                Command::Explain { request, at } => {
                    if self.superseded(request, |c| matches!(c, Command::Explain { .. }), out) {
                        continue;
                    }
                    let mut result = self.source.explain(at);
                    match self.timed_out(now, &Command::Explain { request, at }, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::Explain { request, result });
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(
                        now,
                        result,
                        |result| Event::Explain { request, result },
                        out,
                    ) {
                        return Duration::ZERO;
                    }
                }
                Command::Sessions { request, query } => {
                    if self.superseded(request, |c| matches!(c, Command::Sessions { .. }), out) {
                        continue;
                    }
                    let mut result = self.source.sessions(&query);
                    let retry = Command::Sessions { request, query };
                    match self.timed_out(now, &retry, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::Sessions { request, result });
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(
                        now,
                        result,
                        |result| Event::Sessions { request, result },
                        out,
                    ) {
                        return Duration::ZERO;
                    }
                }
                Command::SessionDetail { request, query } => {
                    let newer = |c: &Command| matches!(c, Command::SessionDetail { .. });
                    if self.superseded(request, newer, out) {
                        continue;
                    }
                    let mut result = self.source.timeline(&query);
                    let retry = Command::SessionDetail { request, query };
                    match self.timed_out(now, &retry, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::SessionDetail { request, result });
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(
                        now,
                        result,
                        |result| Event::SessionDetail { request, result },
                        out,
                    ) {
                        return Duration::ZERO;
                    }
                }
                Command::Health => {
                    let mut result = self.source.health();
                    match self.timed_out(now, &Command::Health, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::Health(result));
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(now, result, Event::Health, out) {
                        return Duration::ZERO;
                    }
                }
                Command::AdviceStatus => {
                    let mut result = self.source.advice_status();
                    match self.timed_out(now, &Command::AdviceStatus, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::AdviceStatus(result));
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(now, result, Event::AdviceStatus, out) {
                        return Duration::ZERO;
                    }
                }
                Command::Settings => {
                    // The newer request's answer names no request: it answers this one too.
                    if self.commands.iter().any(|c| matches!(c, Command::Settings)) {
                        continue;
                    }
                    let mut result = self.source.settings();
                    match self.timed_out(now, &Command::Settings, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::Settings(result));
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(now, result, Event::Settings, out) {
                        return Duration::ZERO;
                    }
                }
                Command::HistorySpan => {
                    // As for Settings: the newer answer answers this one too.
                    if self
                        .commands
                        .iter()
                        .any(|c| matches!(c, Command::HistorySpan))
                    {
                        continue;
                    }
                    let mut result = self.source.history_span();
                    match self.timed_out(now, &Command::HistorySpan, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::HistorySpan(result));
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(now, result, Event::HistorySpan, out) {
                        return Duration::ZERO;
                    }
                }
                Command::Records(query) => {
                    if self
                        .commands
                        .iter()
                        .any(|c| matches!(c, Command::Records(_)))
                    {
                        continue;
                    }
                    // Item 479: a decoration of Now's tiles; a time-out is answered as it is (no retry, no busy
                    // state), and the window asks again at its next refresh.
                    let result = self.source.records(&query);
                    if self.answer(now, result, |result| Event::Records { query, result }, out) {
                        return Duration::ZERO;
                    }
                }
                Command::ChangeSettings(change) => {
                    // A change is asked again after a time-out like a query: both requests set a state, so a
                    // repeated one changes nothing more.
                    let mut result = match change {
                        super::SettingsChange::Retention(choice) => {
                            self.source.set_retention(choice)
                        }
                        super::SettingsChange::Recording(on) => self.source.set_recording(on),
                    };
                    let retry = Command::ChangeSettings(change);
                    match self.timed_out(now, &retry, &mut result, out) {
                        Timeout::Again => return Duration::ZERO,
                        Timeout::GaveUp => {
                            out.push(Event::SettingsChanged { change, result });
                            return Duration::ZERO;
                        }
                        Timeout::No => {}
                    }
                    if self.answer(
                        now,
                        result,
                        |result| Event::SettingsChanged { change, result },
                        out,
                    ) {
                        return Duration::ZERO;
                    }
                }
                Command::Refresh => {
                    if let Err(e) = self.refresh(now, out) {
                        self.refresh_failed(now, e, out);
                        return Duration::ZERO;
                    }
                }
                Command::Reconnect => {
                    self.source.disconnect();
                    self.connected = false;
                    self.next_attempt = now;
                    return Duration::ZERO;
                }
            }
        }
        self.serving = None;
        // Once the wait is over with nothing to ask, the status is asked as the probe of a busy service.
        let probe = self.busy_since.is_some();
        // P-F05: the periodic refresh is asked in the round after a live frame's ([`REFRESH_WITH_FRAME`]), and alone
        // only when no frame arrived for [`REFRESH_ALONE_AFTER`] past its time.
        let since_refresh = now.saturating_sub(self.last_refresh);
        // Not after a refresh asked since the frame (a new connection, a "Refresh" of the window).
        let with_frame = std::mem::take(&mut self.refresh_with_frame)
            && since_refresh >= REFRESH.saturating_sub(REFRESH_WITH_FRAME);
        let overdue = since_refresh >= REFRESH.saturating_add(REFRESH_ALONE_AFTER);
        if !held && (probe || with_frame || overdue) {
            match self.refresh(now, out) {
                Ok(()) => self.recovered(out),
                Err(e) => {
                    self.refresh_failed(now, e, out);
                    return Duration::ZERO;
                }
            }
        }
        // After a refresh asked with a frame the round does not wait for a push: its snapshots are handed over at
        // once, while the window still waits to draw that frame.
        let mut timeout = if with_frame { Duration::ZERO } else { wait };
        let mut frames = false;
        for _ in 0..MAX_PUSHES_PER_PUMP {
            match self.source.next_push(timeout) {
                Ok(Some((_, Push::Frame(frame)))) => {
                    frames = true;
                    out.push(Event::Frame(frame));
                }
                Ok(Some((_, Push::Lagged { dropped }))) => out.push(Event::Lagged { dropped }),
                Ok(None) => break,
                Err(e) => {
                    self.fail(now, e, out);
                    break;
                }
            }
            timeout = Duration::ZERO;
        }
        self.refresh_with_frame = frames
            && self.connected
            && self.busy_since.is_none()
            && now.saturating_sub(self.last_refresh) >= REFRESH.saturating_sub(REFRESH_WITH_FRAME);
        Duration::ZERO
    }

    /// Whether a command matching `newer` waits behind `request`, the one being served, which it replaces: only the
    /// newest Timeline, Explain, Sessions and SessionDetail requests are sent. A request replaced is answered with
    /// [`Event::Superseded`] (BC-2963): two pages ask the Timeline, and a page whose request was replaced by the other
    /// page's would otherwise wait for its answer until the window restarts.
    fn superseded(
        &self,
        request: u64,
        newer: impl Fn(&Command) -> bool,
        out: &mut Vec<Event>,
    ) -> bool {
        let replaced = self.commands.iter().any(newer);
        if replaced {
            out.push(Event::Superseded { request });
        }
        replaced
    }

    /// Pushes the answer to a request; after an error that ends the connection, drops it too and returns `true`.
    fn answer<T>(
        &mut self,
        now: Duration,
        result: Result<T, SourceError>,
        event: impl FnOnce(Result<T, SourceError>) -> Event,
        out: &mut Vec<Event>,
    ) -> bool {
        let lost = result
            .as_ref()
            .err()
            .filter(|e| is_connection_loss(e))
            .cloned();
        out.push(event(result));
        match lost {
            Some(e) => {
                self.lose(now, e, out);
                true
            }
            None => false,
        }
    }

    fn open(&mut self, now: Duration, out: &mut Vec<Event>) {
        out.push(Event::Connecting);
        // LE-24: the live pushes are asked for right after the Hello, before the status refresh. Under load the
        // refresh can time out (its diagnostics read the stored totals), and the pipe it closed then brought no live
        // value until a later round's refresh answered. Once subscribed the pipe is open: a refresh that times out
        // makes the service busy and keeps the pipe and the subscription (BUSY-BANNER), as for a connected session.
        let opened = self.source.connect().and_then(|ack| {
            out.push(Event::Connected {
                ack,
                description: self.source.describe(),
            });
            self.epoch = 0;
            self.source.subscribe(SeriesSelection::All)
        });
        if let Err(e) = opened {
            self.refresh_failed(now, e, out);
            return;
        }
        self.connected = true;
        self.opened_at = now;
        match self.refresh(now, out) {
            Ok(()) => {
                // Within a busy spell the backoff goes on doubling: a query that times out again is asked less often.
                if self.busy_since.is_none() {
                    self.backoff = MIN_BACKOFF;
                }
            }
            Err(e) => self.refresh_failed(now, e, out),
        }
    }

    /// After a failed status refresh: a busy or time-out reply is counted, and from the [`MAX_QUERY_RETRIES`]th one in
    /// a row the busy notice shows the error (BOUND: never retried silently); then as [`Session::fail`].
    fn refresh_failed(&mut self, now: Duration, mut error: SourceError, out: &mut Vec<Event>) {
        if error.kind == ErrorKind::Timeout {
            let replies = self.busy_replies.entry(REFRESH_KIND).or_insert(0);
            *replies = replies.saturating_add(1);
            if *replies >= MAX_QUERY_RETRIES {
                error.attempts = *replies;
            }
        }
        self.fail(now, error, out);
    }

    /// Status, diagnostics, a catalogue update, the inventory and the process rows.
    fn refresh(&mut self, now: Duration, out: &mut Vec<Event>) -> Result<(), SourceError> {
        let result = self.refresh_all(now, out);
        if result.is_ok() {
            self.busy_replies.remove(REFRESH_KIND);
        }
        result
    }

    fn refresh_all(&mut self, now: Duration, out: &mut Vec<Event>) -> Result<(), SourceError> {
        self.last_refresh = now;
        let catalog = self.source.catalog(self.epoch)?;
        match &catalog {
            CatalogReply::Unchanged { epoch } | CatalogReply::Full { epoch, .. } => {
                self.epoch = *epoch;
            }
        }
        if matches!(catalog, CatalogReply::Full { .. }) {
            out.push(Event::Catalog(catalog));
        }
        out.push(Event::Status(self.source.status()?));
        out.push(Event::Diagnostics(self.source.diagnostics()?));
        out.push(Event::Inventory(self.source.inventory()?));
        match self.source.top_processes() {
            Err(e) if is_connection_loss(&e) || e.kind == ErrorKind::Timeout => return Err(e),
            other => out.push(Event::Processes(other)),
        }
        Ok(())
    }

    /// What a timed-out query leads to (BUSY-BANNER): a time-out is not a lost connection, the service is slow (a
    /// machine at full load). The query is asked again on the backoff, up to [`MAX_QUERY_RETRIES`] times, while the
    /// window says the service is busy and keeps its values; the pipe stays open, as the client skips a reply that
    /// comes late (STALE-REPLY).
    fn timed_out<T>(
        &mut self,
        now: Duration,
        command: &Command,
        result: &mut Result<T, SourceError>,
        out: &mut Vec<Event>,
    ) -> Timeout {
        let kind = kind_of(command);
        let Some(error) = result
            .as_mut()
            .err()
            .filter(|e| e.kind == ErrorKind::Timeout)
        else {
            self.busy_replies.remove(kind);
            self.recovered(out);
            return Timeout::No;
        };
        let replies = self.busy_replies.entry(kind).or_insert(0);
        *replies = replies.saturating_add(1);
        let replies = *replies;
        let again = replies <= MAX_QUERY_RETRIES;
        if again {
            self.commands.push_front(command.clone());
        } else {
            // BOUND: the page gets the error with the busy wording ("did not answer N times in a row").
            self.busy_replies.remove(kind);
            error.attempts = replies;
        }
        self.fail(now, error.clone(), out);
        if again {
            Timeout::Again
        } else {
            Timeout::GaveUp
        }
    }

    /// After a failed request or connection: a time-out makes the service "busy" (until [`BUSY_LIMIT`]), any other
    /// error loses the connection.
    fn fail(&mut self, now: Duration, error: SourceError, out: &mut Vec<Event>) {
        if error.kind == ErrorKind::Timeout {
            if now.saturating_sub(self.busy_last) >= BUSY_LIMIT {
                self.busy_since = None;
            }
            self.busy_last = now;
            let since = *self.busy_since.get_or_insert(now);
            if now.saturating_sub(since) < BUSY_LIMIT {
                self.busy(now, error, out);
                return;
            }
        }
        self.lose(now, error, out);
    }

    /// The service answers: a busy spell ends (the window is told only when the pipe stayed open; a pipe opened
    /// again says `Connected`).
    fn recovered(&mut self, out: &mut Vec<Event>) {
        if self.busy_since.take().is_some() {
            self.backoff = MIN_BACKOFF;
            if self.connected {
                out.push(Event::Recovered);
            }
        }
    }

    /// After a time-out, tries again on the backoff without declaring the service lost. A pipe that was open stays
    /// open (the late reply is skipped by the client, STALE-REPLY, and the live subscription goes on); a time-out
    /// while opening leaves no pipe to keep.
    fn busy(&mut self, now: Duration, error: SourceError, out: &mut Vec<Event>) {
        if !self.connected {
            self.source.disconnect();
        }
        let delay = self.backoff;
        self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
        self.next_attempt = now + delay;
        out.push(Event::Busy {
            error,
            retry_in: delay,
        });
    }

    /// After a panic in a round of [`Session::pump`] (a bug in the source's code or in the session's; AGENTS.md
    /// section 15, BC-522): the command being served is answered with the error, so that its page does not wait for
    /// an answer that never comes, and the connection is dropped and reported lost with `message`, to be opened again
    /// on the backoff, as after a lost pipe, and at least [`panic_wait`] later (BC-91: a panic that comes back after
    /// each open waits longer each time). The source's own cleanup is guarded too.
    pub fn panicked(&mut self, now: Duration, message: &str, out: &mut Vec<Event>) {
        let error = SourceError::new(ErrorKind::Internal, message);
        if let Some(answer) = self.serving.take().and_then(|c| failed(c, &error)) {
            out.push(answer);
        }
        // A cleanup that panics as well leaves the source as it is: the next attempt connects it again.
        let source = &mut self.source;
        let _ = crate::ui::guard::catch(|| source.disconnect());
        self.backoff = self.backoff.max(panic_wait(self.panics));
        self.panics = self.panics.saturating_add(1);
        self.dropped(now, error, out);
    }

    /// Drops the connection after `error`: the next attempt follows the backoff, or [`PERMANENT_RETRY`] when
    /// waiting cannot fix the error.
    fn lose(&mut self, now: Duration, error: SourceError, out: &mut Vec<Event>) {
        self.source.disconnect();
        self.dropped(now, error, out);
    }

    /// The connection is closed: the state of a lost connection, the next attempt and the `Disconnected` event.
    fn dropped(&mut self, now: Duration, error: SourceError, out: &mut Vec<Event>) {
        self.connected = false;
        self.busy_since = None;
        self.busy_replies.clear();
        let delay = if error.is_permanent() {
            PERMANENT_RETRY
        } else {
            let delay = self.backoff;
            self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
            delay
        };
        self.next_attempt = now + delay;
        out.push(Event::Disconnected {
            error,
            retry_in: delay,
        });
    }
}

/// The least wait before the attempt after a panic that follows `before` panics in a row (item 289, BC-91):
/// [`MIN_BACKOFF`] doubled `before` times, at most [`MAX_BACKOFF`].
fn panic_wait(before: u32) -> Duration {
    MIN_BACKOFF
        .saturating_mul(1_u32 << before.min(16))
        .min(MAX_BACKOFF)
}

/// The request kind of the status refresh in [`Session::busy_replies`].
const REFRESH_KIND: &str = "refresh";

/// The request kind of a command, for counting its busy replies.
fn kind_of(command: &Command) -> &'static str {
    match command {
        Command::Query { .. } => "query",
        Command::QueryMeans { .. } => "query means",
        Command::Advice { .. } => "advice",
        Command::Compare { .. } => "compare",
        Command::Timeline { .. } => "timeline",
        Command::Explain { .. } => "explain",
        Command::Sessions { .. } => "sessions",
        Command::SessionDetail { .. } => "session detail",
        Command::Health => "health",
        Command::AdviceStatus => "advice status",
        Command::Settings => "settings",
        Command::HistorySpan => "history span",
        Command::Records(_) => "records",
        Command::ChangeSettings(_) => "settings change",
        Command::Refresh | Command::Reconnect => REFRESH_KIND,
    }
}

/// The answer of `command` failed with `error`, for the page that sent it ([`Session::panicked`]); `None` for the
/// commands no page waits on (a refresh, a reconnection).
fn failed(command: Command, error: &SourceError) -> Option<Event> {
    fn e<T>(error: &SourceError) -> Result<T, SourceError> {
        Err(error.clone())
    }
    Some(match command {
        Command::Query { request, .. } => Event::Series {
            request,
            result: e(error),
            not_read: Vec::new(),
        },
        Command::QueryMeans { request, .. } => Event::SeriesMeans {
            request,
            result: e(error),
        },
        Command::Advice { request, .. } => Event::Advice {
            request,
            result: e(error),
        },
        Command::Compare { request, .. } => Event::Compare {
            request,
            result: e(error),
        },
        Command::Timeline { request, .. } => Event::Timeline {
            request,
            result: e(error),
        },
        Command::Explain { request, .. } => Event::Explain {
            request,
            result: e(error),
        },
        Command::Sessions { request, .. } => Event::Sessions {
            request,
            result: e(error),
        },
        Command::SessionDetail { request, .. } => Event::SessionDetail {
            request,
            result: e(error),
        },
        Command::Health => Event::Health(e(error)),
        Command::AdviceStatus => Event::AdviceStatus(e(error)),
        Command::Settings => Event::Settings(e(error)),
        Command::HistorySpan => Event::HistorySpan(e(error)),
        Command::Records(query) => Event::Records {
            query,
            result: e(error),
        },
        Command::ChangeSettings(change) => Event::SettingsChanged {
            change,
            result: e(error),
        },
        Command::Refresh | Command::Reconnect => return None,
    })
}

/// Whether an error ends the connection (anything but a refused request, an unsupported one or a time-out, which
/// makes the service busy: [`Session::timed_out`]).
fn is_connection_loss(e: &SourceError) -> bool {
    !matches!(
        e.kind,
        ErrorKind::Server | ErrorKind::Unsupported | ErrorKind::Timeout | ErrorKind::Preparing
    )
}

/// What the UI talks to: commands in, events out.
pub trait Feed {
    fn send(&mut self, command: Command);
    /// The events since the last call.
    fn poll(&mut self) -> Vec<Event>;
}

/// A session run on the UI thread at each poll. With [`InlineFeed::new`] time does not pass, so it connects once
/// and never retries on its own (tests trigger [`Command::Reconnect`]); with [`InlineFeed::with_clock`] the
/// session's time follows an injected clock, so tests can advance it through backoffs and holds.
pub struct InlineFeed<S: DataSource> {
    session: Session<S>,
    clock: Option<(Arc<dyn Clock>, Timestamp)>,
}

impl<S: DataSource> InlineFeed<S> {
    pub fn new(source: S) -> InlineFeed<S> {
        InlineFeed {
            session: Session::new(source),
            clock: None,
        }
    }

    /// A feed whose session time is the time `clock` advanced since this call.
    pub fn with_clock(source: S, clock: Arc<dyn Clock>) -> InlineFeed<S> {
        let start = clock.now_utc();
        InlineFeed {
            session: Session::new(source),
            clock: Some((clock, start)),
        }
    }
}

impl<S: DataSource> Feed for InlineFeed<S> {
    fn send(&mut self, command: Command) {
        self.session.push_command(command);
    }

    fn poll(&mut self) -> Vec<Event> {
        let now = self
            .clock
            .as_ref()
            .map_or(Duration::ZERO, |(clock, start)| {
                Duration::from_micros(clock.now_utc().micros_since(*start).max(0).unsigned_abs())
            });
        let mut out = Vec::new();
        self.session.pump(now, Duration::ZERO, &mut out);
        out
    }
}

/// A session on a worker thread. Dropping the feed stops the thread at its next round.
pub struct ThreadFeed {
    commands: Sender<Command>,
    events: Inbox,
    stop: Arc<AtomicBool>,
}

/// Longest blocking wait for a push, so that commands are served promptly.
const PUSH_WAIT: Duration = Duration::from_millis(100);

/// The weight the live data may reach in the queue of a UI thread that does not take its events (BC-2944), counted
/// in samples: twice what the service's live ring replays at a connection (2^20 samples), so that a replay is never
/// cut. Beyond it the periodic events are dropped until the UI thread takes the queue, and the dropped frames are
/// counted and reported ([`Event::Lagged`]). A sample of a queued frame takes 32 bytes, so the queue stays at about
/// 64 MiB; with 300 samples a second and the 5 s snapshots it is reached after about 50 minutes without one event
/// taken, and a window that takes its events at each repaint request holds about a second of them.
pub const MAX_QUEUED_SAMPLES: usize = 2 << 20;

/// What one of the snapshots asked every [`REFRESH`] (status, diagnostics, inventory, process rows) counts for in
/// [`MAX_QUEUED_SAMPLES`]: an estimate of its size in samples, from the growth of a queue that was not taken (17 kB
/// a second on a host of 283 series, about half of it frames).
const SNAPSHOT_WEIGHT: usize = 512;

/// The weight of a periodic event, which the next one of its kind replaces or follows: a live frame by its samples,
/// a snapshot by [`SNAPSHOT_WEIGHT`]. `None` for the others, which are few and always reach the UI: the connection's
/// changes, a new catalogue, and the answers to the UI's own requests.
fn weight(event: &Event) -> Option<usize> {
    match event {
        Event::Frame(f) => Some(f.samples.len().max(1)),
        Event::Status(_) | Event::Diagnostics(_) | Event::Inventory(_) | Event::Processes(_) => {
            Some(SNAPSHOT_WEIGHT)
        }
        _ => None,
    }
}

/// The UI thread dropped its end.
#[derive(Debug)]
struct Closed;

/// The worker's end of the hand-off to the UI thread. The periodic events ([`weight`]) are queued only while the
/// queue weighs less than its limit; every other event is always queued (BC-2944).
struct Outbox {
    tx: Sender<Event>,
    /// The weight of the periodic events queued and not taken yet.
    queued: Arc<AtomicUsize>,
    limit: usize,
    /// Live frames dropped since the last [`Event::Lagged`].
    dropped: u64,
}

impl Outbox {
    /// Queues `event`, or drops it when it is periodic and the queue is full.
    fn offer(&mut self, event: Event) -> Result<(), Closed> {
        if let Some(w) = weight(&event) {
            let queued = self.queued.load(Ordering::Relaxed);
            // An empty queue takes any event: one that outweighs the limit alone is not refused for ever.
            if queued > 0 && queued.saturating_add(w) > self.limit {
                if matches!(event, Event::Frame(_)) {
                    self.dropped = self.dropped.saturating_add(1);
                }
                return Ok(());
            }
            // The frames dropped before this event are reported where they are missing.
            self.report()?;
            self.queued.fetch_add(w, Ordering::Relaxed);
        }
        self.tx.send(event).map_err(|_| Closed)
    }

    /// Queues the count of the frames dropped, if any. `Ok(true)`: queued.
    fn report(&mut self) -> Result<bool, Closed> {
        if self.dropped == 0 {
            return Ok(false);
        }
        let dropped = std::mem::take(&mut self.dropped);
        self.tx
            .send(Event::Lagged { dropped })
            .map_err(|_| Closed)?;
        Ok(true)
    }

    /// Reports the dropped frames once the UI thread took the whole queue, without waiting for the next frame.
    /// While the queue stays full the count is kept here: a UI thread that takes nothing is sent nothing more.
    fn settle(&mut self) -> Result<bool, Closed> {
        if self.queued.load(Ordering::Relaxed) == 0 {
            self.report()
        } else {
            Ok(false)
        }
    }

    /// Hands over the events of one round of the session. `Ok(Some(_))`: the UI thread has something to take, or
    /// events it did not take were dropped, and is to be woken, at once when one of the events is not periodic.
    fn forward(&mut self, events: &mut Vec<Event>) -> Result<Option<Wake>, Closed> {
        let mut wake = None;
        for event in events.drain(..) {
            let urgency = match weight(&event) {
                Some(_) => Wake::Soon,
                None => Wake::Now,
            };
            wake = wake.max(Some(urgency));
            self.offer(event)?;
        }
        if self.settle()? {
            wake = wake.max(Some(Wake::Soon));
        }
        Ok(wake)
    }
}

/// How soon the UI thread is to take what a round of the session queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Wake {
    /// Periodic data only (live frames, the snapshots of a refresh, a count of dropped frames): the window may wait
    /// for the rest of the second's data and draw once for all of it.
    Soon,
    /// A change of the connection, a new catalogue or an answer to a request of the UI: the window draws at once.
    Now,
}

/// The UI thread's end of the hand-off.
struct Inbox {
    rx: Receiver<Event>,
    queued: Arc<AtomicUsize>,
}

impl Inbox {
    /// The events queued since the last call, in the order they were queued.
    fn take(&mut self) -> Vec<Event> {
        let events: Vec<Event> = self.rx.try_iter().collect();
        let taken = events
            .iter()
            .filter_map(weight)
            .fold(0_usize, usize::saturating_add);
        // An event's weight is added before the event is sent, so the count holds at least what was taken.
        self.queued
            .update(Ordering::Relaxed, Ordering::Relaxed, |q| {
                q.saturating_sub(taken)
            });
        events
    }
}

/// A hand-off whose queued periodic events weigh at most `limit` in all (or one event, when it weighs more).
fn hand_off(limit: usize) -> (Outbox, Inbox) {
    let (tx, rx) = mpsc::channel::<Event>();
    let queued = Arc::new(AtomicUsize::new(0));
    (
        Outbox {
            tx,
            queued: Arc::clone(&queued),
            limit,
            dropped: 0,
        },
        Inbox { rx, queued },
    )
}

impl ThreadFeed {
    /// Starts the worker; `wake` is called after events were queued, or dropped from a full queue (eframe: request
    /// a repaint, which makes a window take its events even while it is minimized), with how soon they are to be
    /// taken.
    pub fn spawn<S: DataSource + 'static>(
        source: S,
        wake: impl Fn(Wake) + Send + 'static,
    ) -> std::io::Result<ThreadFeed> {
        let (command_tx, command_rx) = mpsc::channel::<Command>();
        let (mut outbox, inbox) = hand_off(MAX_QUEUED_SAMPLES);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("perfy-ui-source".to_owned())
            .spawn(move || {
                let start = Instant::now();
                let mut session = Session::new(source);
                let mut out = Vec::new();
                while !stopped.load(Ordering::Relaxed) {
                    let now = start.elapsed();
                    // Item 289 (BC-522, AGENTS.md section 15): a panic in a round (the source's decoding, the
                    // handling of a command) is caught here. Before, it ended the worker without an event, and every
                    // page waited for answers that never came; now the connection is reported lost and opened again
                    // on the backoff.
                    let idle =
                        match crate::ui::guard::catch(|| session.pump(now, PUSH_WAIT, &mut out)) {
                            Ok(idle) => idle,
                            Err(caught) => {
                                session.panicked(now, &caught.message, &mut out);
                                Duration::ZERO
                            }
                        };
                    match outbox.forward(&mut out) {
                        Ok(Some(urgency)) => wake(urgency),
                        Ok(None) => {}
                        Err(Closed) => return,
                    }
                    // Sleep until the next attempt or a command, whichever comes first.
                    let first = if idle.is_zero() {
                        command_rx.try_recv().map_err(|e| match e {
                            mpsc::TryRecvError::Empty => RecvTimeoutError::Timeout,
                            mpsc::TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
                        })
                    } else {
                        command_rx.recv_timeout(idle.min(PUSH_WAIT * 5))
                    };
                    match first {
                        Ok(c) => {
                            session.push_command(c);
                            while let Ok(c) = command_rx.try_recv() {
                                session.push_command(c);
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            })?;
        Ok(ThreadFeed {
            commands: command_tx,
            events: inbox,
            stop,
        })
    }
}

impl Feed for ThreadFeed {
    fn send(&mut self, command: Command) {
        let _ = self.commands.send(command);
    }

    fn poll(&mut self) -> Vec<Event> {
        self.events.take()
    }
}

impl Drop for ThreadFeed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::source::trace::TraceSource;

    const E2E: &[u8] =
        include_bytes!("../../../../../tests/fixtures/traces/e2e-native-20261004.ptrace");

    #[test]
    fn the_first_pump_connects_and_streams_the_backlog() {
        let source = TraceSource::from_bytes(E2E).expect("reads");
        let frames = source.trace().frames.len();
        let mut session = Session::new(source);
        let mut out = Vec::new();
        session.pump(Duration::ZERO, Duration::ZERO, &mut out);
        assert!(session.is_connected());
        assert!(matches!(out[0], Event::Connecting));
        assert!(matches!(out[1], Event::Connected { .. }));
        assert!(out.iter().any(|e| matches!(e, Event::Catalog(_))));
        assert!(out.iter().any(|e| matches!(e, Event::Status(_))));
        assert_eq!(
            out.iter().filter(|e| matches!(e, Event::Frame(_))).count(),
            frames
        );
    }

    #[test]
    fn a_failed_connection_backs_off_and_doubles_up_to_the_limit() {
        let endpoint = crate::ui::source::pipe::Endpoint::console(&perfy_ipc::name::test_name())
            .expect("valid");
        let mut session = Session::new(crate::ui::source::pipe::PipeSource::new(endpoint));
        let mut delays = Vec::new();
        let mut now = Duration::ZERO;
        for _ in 0..7 {
            let mut out = Vec::new();
            session.pump(now, Duration::ZERO, &mut out);
            let Some(Event::Disconnected { error, retry_in }) = out.last() else {
                panic!("{out:?}")
            };
            assert_eq!(error.kind, ErrorKind::NotRunning);
            delays.push(retry_in.as_secs());
            now += *retry_in;
        }
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30]);
    }

    /// A source that refuses every connection with one error, and counts the attempts.
    struct Refusing {
        error: SourceError,
        attempts: usize,
    }

    fn closed<T>() -> Result<T, SourceError> {
        Err(SourceError::new(ErrorKind::Closed, "not connected"))
    }

    impl DataSource for Refusing {
        fn describe(&self) -> String {
            "refusing".to_owned()
        }
        fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, SourceError> {
            self.attempts += 1;
            Err(self.error.clone())
        }
        fn disconnect(&mut self) {}
        fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, SourceError> {
            closed()
        }
        fn diagnostics(&mut self) -> Result<perfy_wire::ui::DiagnosticsReply, SourceError> {
            closed()
        }
        fn catalog(&mut self, _: u64) -> Result<CatalogReply, SourceError> {
            closed()
        }
        fn inventory(&mut self) -> Result<Option<perfy_wire::ui::InventorySnapshot>, SourceError> {
            closed()
        }
        fn query_series(
            &mut self,
            _: &perfy_wire::ui::SeriesQuery,
        ) -> Result<perfy_wire::ui::SeriesData, SourceError> {
            closed()
        }
        fn subscribe(&mut self, _: SeriesSelection) -> Result<u64, SourceError> {
            closed()
        }
        fn next_push(&mut self, _: Duration) -> Result<Option<(u64, Push)>, SourceError> {
            closed()
        }
        fn top_processes(
            &mut self,
        ) -> Result<Option<crate::ui::source::TopProcesses>, SourceError> {
            closed()
        }
        fn advice(
            &mut self,
            _: Option<Timestamp>,
        ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
            closed()
        }
        fn compare(
            &mut self,
            _: &perfy_wire::advice::CompareRequest,
        ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
            closed()
        }
    }

    /// The committed trace, answering Explain (recording the seconds asked) and refusing Health with `health`.
    struct Explaining {
        inner: TraceSource,
        asked: Vec<Timestamp>,
        health: SourceError,
    }

    impl DataSource for Explaining {
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, SourceError> {
            self.inner.connect()
        }
        fn disconnect(&mut self) {
            self.inner.disconnect();
        }
        fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, SourceError> {
            self.inner.status()
        }
        fn diagnostics(&mut self) -> Result<perfy_wire::ui::DiagnosticsReply, SourceError> {
            self.inner.diagnostics()
        }
        fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
            self.inner.catalog(epoch)
        }
        fn inventory(&mut self) -> Result<Option<perfy_wire::ui::InventorySnapshot>, SourceError> {
            self.inner.inventory()
        }
        fn query_series(
            &mut self,
            q: &perfy_wire::ui::SeriesQuery,
        ) -> Result<perfy_wire::ui::SeriesData, SourceError> {
            self.inner.query_series(q)
        }
        fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
            self.inner.subscribe(s)
        }
        fn next_push(&mut self, t: Duration) -> Result<Option<(u64, Push)>, SourceError> {
            self.inner.next_push(t)
        }
        fn top_processes(
            &mut self,
        ) -> Result<Option<crate::ui::source::TopProcesses>, SourceError> {
            self.inner.top_processes()
        }
        fn advice(
            &mut self,
            at: Option<Timestamp>,
        ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
            self.inner.advice(at)
        }
        fn compare(
            &mut self,
            r: &perfy_wire::advice::CompareRequest,
        ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
            self.inner.compare(r)
        }
        fn explain(
            &mut self,
            at: Timestamp,
        ) -> Result<perfy_wire::timeline::ExplainReply, SourceError> {
            self.asked.push(at);
            Ok(perfy_wire::timeline::ExplainReply {
                at,
                from: at,
                lines: Vec::new(),
            })
        }
        fn health(&mut self) -> Result<perfy_wire::health::HealthReply, SourceError> {
            Err(self.health.clone())
        }
    }

    fn explaining(health: ErrorKind) -> Session<Explaining> {
        let mut session = Session::new(Explaining {
            inner: TraceSource::from_bytes(E2E).expect("reads"),
            asked: Vec::new(),
            health: SourceError::new(health, "health"),
        });
        session.pump(Duration::ZERO, Duration::ZERO, &mut Vec::new());
        assert!(session.is_connected());
        session
    }

    /// UIR-40: one Explain in flight. Of three clicks queued before the session runs, only the newest is sent and
    /// answered.
    #[test]
    fn only_the_newest_queued_explain_is_sent() {
        let mut session = explaining(ErrorKind::Server);
        let at = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        for (request, s) in [(1, 10), (2, 20), (3, 30)] {
            session.push_command(Command::Explain { request, at: at(s) });
        }
        let mut out = Vec::new();
        session.pump(Duration::ZERO, Duration::ZERO, &mut out);
        assert_eq!(session.source().asked, [at(30)]);
        let answered: Vec<u64> = out
            .iter()
            .filter_map(|e| match e {
                Event::Explain { request, result } => {
                    assert!(result.is_ok());
                    Some(*request)
                }
                _ => None,
            })
            .collect();
        assert_eq!(answered, [3]);
    }

    /// What each request was answered with, in order: "superseded", or the kind of its answer and whether it is Ok.
    fn answers(out: &[Event]) -> Vec<(u64, String)> {
        out.iter()
            .filter_map(|e| match e {
                Event::Superseded { request } => Some((*request, "superseded".to_owned())),
                Event::Timeline { request, result } => {
                    Some((*request, format!("timeline {}", result.is_ok())))
                }
                Event::Explain { request, result } => {
                    Some((*request, format!("explain {}", result.is_ok())))
                }
                Event::Sessions { request, result } => {
                    Some((*request, format!("sessions {}", result.is_ok())))
                }
                Event::SessionDetail { request, result } => {
                    Some((*request, format!("detail {}", result.is_ok())))
                }
                _ => None,
            })
            .collect()
    }

    /// D1 (item 289), BC-2963: Measurements and Bottlenecks both ask the Timeline. When the second
    /// page's request is queued behind the first's, only the newest is sent, and both pages hear back: the first
    /// with `Superseded`, the second with its reply.
    #[test]
    fn a_timeline_replaced_by_another_pages_newer_one_is_answered_as_superseded() {
        use perfy_wire::timeline::{TimelinePer, TimelineReply, TimelineRequest};
        let at = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let reply = TimelineReply {
            from: at(0),
            to: at(3_600),
            per: TimelinePer::Second,
            workload: None,
            runs: Vec::new(),
            runs_left_out: 0,
            episodes: Vec::new(),
            episodes_left_out: 0,
            sessions: Vec::new(),
            sessions_left_out: 0,
            events: Vec::new(),
            notes: Vec::new(),
        };
        let source = TraceSource::from_bytes(E2E)
            .expect("reads")
            .with_timeline(reply);
        let mut session = Session::new(source);
        session.pump(Duration::ZERO, Duration::ZERO, &mut Vec::new());
        assert!(session.is_connected());
        for (request, from) in [(1, 2_700), (2, 0)] {
            session.push_command(Command::Timeline {
                request,
                query: TimelineRequest {
                    from: at(from),
                    to: at(3_600),
                    per: TimelinePer::Second,
                    workload: None,
                },
            });
        }
        let mut out = Vec::new();
        session.pump(Duration::ZERO, Duration::ZERO, &mut out);
        assert_eq!(
            answers(&out),
            [
                (1, "superseded".to_owned()),
                (2, "timeline true".to_owned())
            ]
        );
    }

    /// BC-2963: Explain, Sessions and SessionDetail replace an older request of their kind too; every request not
    /// sent is answered with `Superseded` and the newest with its answer. Settings name no request: the newest
    /// answer answers every Settings request queued.
    #[test]
    fn every_request_replaced_in_the_queue_is_answered() {
        let mut session = explaining(ErrorKind::Server);
        let at = |s: i64| Timestamp::from_secs(1_790_000_000 + s);
        let sessions = perfy_wire::sessions::SessionsRequest {
            from: at(0),
            to: at(3_600),
            workload: None,
        };
        let detail = perfy_wire::timeline::TimelineRequest {
            from: at(0),
            to: at(3_600),
            per: perfy_wire::timeline::TimelinePer::Minute,
            workload: None,
        };
        for command in [
            Command::Explain {
                request: 1,
                at: at(10),
            },
            Command::Explain {
                request: 2,
                at: at(20),
            },
            Command::Sessions {
                request: 3,
                query: sessions,
            },
            Command::Sessions {
                request: 4,
                query: sessions,
            },
            Command::SessionDetail {
                request: 5,
                query: detail,
            },
            Command::SessionDetail {
                request: 6,
                query: detail,
            },
            Command::Settings,
            Command::Settings,
        ] {
            session.push_command(command);
        }
        let mut out = Vec::new();
        session.pump(Duration::ZERO, Duration::ZERO, &mut out);
        assert_eq!(
            answers(&out),
            [
                (1, "superseded".to_owned()),
                (2, "explain true".to_owned()),
                (3, "superseded".to_owned()),
                (4, "sessions false".to_owned()),
                (5, "superseded".to_owned()),
                (6, "detail false".to_owned()),
            ]
        );
        let settings = out
            .iter()
            .filter(|e| matches!(e, Event::Settings(_)))
            .count();
        assert_eq!(settings, 1);
    }

    /// A source without Timeline answers Unsupported and keeps the connection; a Health request that loses the
    /// connection is answered, then the session reconnects.
    #[test]
    fn an_unsupported_timeline_keeps_the_connection_and_a_lost_one_drops_it() {
        let mut session = explaining(ErrorKind::Closed);
        let query = perfy_wire::timeline::TimelineRequest {
            from: Timestamp::from_secs(1_790_000_000),
            to: Timestamp::from_secs(1_790_000_600),
            per: perfy_wire::timeline::TimelinePer::Second,
            workload: None,
        };
        session.push_command(Command::Timeline { request: 7, query });
        let mut out = Vec::new();
        session.pump(Duration::ZERO, Duration::ZERO, &mut out);
        assert!(matches!(
            out.as_slice(),
            [Event::Timeline { request: 7, result: Err(e) }, ..] if e.kind == ErrorKind::Unsupported
        ));
        assert!(session.is_connected());
        session.push_command(Command::Health);
        let mut out = Vec::new();
        session.pump(Duration::ZERO, Duration::ZERO, &mut out);
        assert!(matches!(
            out.as_slice(),
            [Event::Health(Err(_)), Event::Disconnected { .. }]
        ));
        assert!(!session.is_connected());
    }

    /// Bug class BC-91: retry without backoff on a condition that can persist. A version mismatch was retried on
    /// the 1-30 s backoff although no retry can fix it; it is now retried every minute or on "Reconnect now".
    #[test]
    fn a_version_mismatch_is_retried_every_minute_or_on_request() {
        let error = SourceError::new(
            ErrorKind::ProtocolMismatch,
            "server error ProtocolMismatch: the server speaks protocol 1, build 0.0.1",
        );
        let mut session = Session::new(Refusing { error, attempts: 0 });
        let mut out = Vec::new();
        session.pump(Duration::ZERO, Duration::ZERO, &mut out);
        let Some(Event::Disconnected { retry_in, .. }) = out.last() else {
            panic!("{out:?}")
        };
        assert_eq!(*retry_in, PERMANENT_RETRY);
        for s in 1..60 {
            session.pump(Duration::from_secs(s), Duration::ZERO, &mut out);
        }
        assert_eq!(session.source().attempts, 1, "no attempt within 59 s");
        session.pump(Duration::from_secs(60), Duration::ZERO, &mut out);
        assert_eq!(session.source().attempts, 2);
        session.push_command(Command::Reconnect);
        session.pump(Duration::from_secs(61), Duration::ZERO, &mut out);
        assert_eq!(session.source().attempts, 3, "Reconnect now tries at once");
    }
    /// The committed trace whose series queries time out `queries` times and whose connections time out `connects`
    /// times (a machine at full load), counting what it was asked.
    struct Sluggish {
        inner: TraceSource,
        queries: usize,
        connects: usize,
        asked: usize,
        /// Connections made and closed.
        opened: usize,
        closed: usize,
    }

    fn timeout<T>() -> Result<T, SourceError> {
        Err(SourceError::new(ErrorKind::Timeout, "no answer in time"))
    }

    impl DataSource for Sluggish {
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, SourceError> {
            if self.connects > 0 {
                self.connects -= 1;
                return timeout();
            }
            self.opened += 1;
            self.inner.connect()
        }
        fn disconnect(&mut self) {
            self.closed += 1;
            self.inner.disconnect();
        }
        fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, SourceError> {
            self.inner.status()
        }
        fn diagnostics(&mut self) -> Result<perfy_wire::ui::DiagnosticsReply, SourceError> {
            self.inner.diagnostics()
        }
        fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
            self.inner.catalog(epoch)
        }
        fn inventory(&mut self) -> Result<Option<perfy_wire::ui::InventorySnapshot>, SourceError> {
            self.inner.inventory()
        }
        fn query_series(
            &mut self,
            q: &perfy_wire::ui::SeriesQuery,
        ) -> Result<perfy_wire::ui::SeriesData, SourceError> {
            self.asked += 1;
            if self.queries > 0 {
                self.queries -= 1;
                return timeout();
            }
            self.inner.query_series(q)
        }
        fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
            self.inner.subscribe(s)
        }
        fn next_push(&mut self, t: Duration) -> Result<Option<(u64, Push)>, SourceError> {
            self.inner.next_push(t)
        }
        fn top_processes(
            &mut self,
        ) -> Result<Option<crate::ui::source::TopProcesses>, SourceError> {
            self.inner.top_processes()
        }
        fn advice(
            &mut self,
            at: Option<Timestamp>,
        ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
            self.inner.advice(at)
        }
        fn compare(
            &mut self,
            r: &perfy_wire::advice::CompareRequest,
        ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
            self.inner.compare(r)
        }
        fn records(
            &mut self,
            q: &perfy_wire::records::RecordsQuery,
        ) -> Result<perfy_wire::records::Records, SourceError> {
            self.asked += 1;
            if self.queries > 0 {
                self.queries -= 1;
                return timeout();
            }
            self.inner.records(q)
        }
    }

    fn sluggish(queries: usize, connects: usize) -> Session<Sluggish> {
        let mut session = Session::new(Sluggish {
            inner: TraceSource::from_bytes(E2E).expect("reads"),
            queries,
            connects,
            asked: 0,
            opened: 0,
            closed: 0,
        });
        session.pump(Duration::ZERO, Duration::ZERO, &mut Vec::new());
        assert!(session.is_connected(), "the first connection is quick");
        session
    }

    fn a_query(request: u64) -> Command {
        Command::Query {
            request,
            query: perfy_wire::ui::SeriesQuery {
                ids: Vec::new(),
                from: Timestamp::from_secs(1_790_000_000),
                to: Timestamp::from_secs(1_790_000_100),
                px: 100,
            },
        }
    }

    fn events(session: &mut Session<Sluggish>, now: Duration) -> Vec<Event> {
        let mut out = Vec::new();
        session.pump(now, Duration::ZERO, &mut out);
        out
    }

    /// Item 479: a records query that times out is answered as it is: not asked again, the service not made busy and
    /// the pipe kept; the window asks again at its next refresh.
    #[test]
    fn a_records_query_that_times_out_is_not_retried_and_does_not_make_the_service_busy() {
        let mut session = sluggish(1, 0);
        let query = perfy_wire::records::RecordsQuery {
            groups: vec![perfy_wire::records::RecordGroup {
                component: perfy_wire::records::Component::NetworkAdapters,
                ids: vec![perfy_model::identity::SeriesId(1)],
            }],
        };
        session.push_command(Command::Records(query.clone()));
        let out = events(&mut session, Duration::from_secs(10));
        assert!(
            out.iter().any(|e| matches!(
                e,
                Event::Records { query: q, result: Err(err) } if *q == query && err.kind == ErrorKind::Timeout
            )),
            "{out:?}"
        );
        assert!(
            !out.iter()
                .any(|e| matches!(e, Event::Busy { .. } | Event::Disconnected { .. })),
            "{out:?}"
        );
        assert!(session.is_connected());
        let later = events(&mut session, Duration::from_secs(20));
        assert!(
            !later.iter().any(|e| matches!(e, Event::Records { .. })),
            "{later:?}"
        );
        assert_eq!(session.source().asked, 1, "asked once");
    }

    /// BUSY-BANNER: a query that times out is not a lost connection. The session says the service is busy, keeps the
    /// pipe open (the client skips the late reply, STALE-REPLY) and asks again on the backoff; the page gets the
    /// answer, never an error, no `Disconnected` event is sent, the pipe is neither closed nor opened again, and the
    /// live frames go on meanwhile.
    #[test]
    fn a_query_that_times_out_is_asked_again_on_the_backoff_without_losing_the_connection() {
        let mut session = sluggish(2, 0);
        session.push_command(a_query(5));
        let first = events(&mut session, Duration::from_secs(10));
        assert!(
            matches!(first.as_slice(), [Event::Busy { retry_in, .. }] if *retry_in == Duration::from_secs(1)),
            "{first:?}"
        );
        assert!(session.is_connected(), "the pipe stays open");
        // Not before the backoff: nothing but the live frames.
        assert!(
            events(&mut session, Duration::from_millis(10_500))
                .iter()
                .all(|e| matches!(e, Event::Frame(_))),
        );
        let second = events(&mut session, Duration::from_secs(11));
        assert!(
            second.iter().any(
                |e| matches!(e, Event::Busy { retry_in, .. } if *retry_in == Duration::from_secs(2))
            ),
            "the second time-out doubles the delay: {second:?}"
        );
        let third = events(&mut session, Duration::from_secs(13));
        assert!(
            third.iter().any(|e| matches!(
                e,
                Event::Series {
                    request: 5,
                    result: Ok(_),
                    ..
                }
            )),
            "{third:?}"
        );
        assert!(
            third.iter().any(|e| matches!(e, Event::Recovered)),
            "the window is told the service answers again: {third:?}"
        );
        assert!(session.is_connected());
        assert_eq!(session.source().asked, 3);
        assert_eq!(
            (session.source().opened, session.source().closed),
            (1, 0),
            "the pipe was opened once and never closed"
        );
        for e in first.iter().chain(&second).chain(&third) {
            assert!(
                !matches!(
                    e,
                    Event::Disconnected { .. } | Event::Connecting | Event::Connected { .. }
                ),
                "{e:?}"
            );
        }
    }

    /// After the retries the page is told (a time-out error), the service stays busy, and the connection is still not
    /// declared lost.
    #[test]
    fn a_query_that_keeps_timing_out_is_given_up_with_the_error_and_no_disconnection() {
        let mut session = sluggish(usize::MAX, 0);
        session.push_command(a_query(9));
        let mut all = Vec::new();
        let mut now = Duration::from_secs(10);
        for _ in 0..12 {
            all.extend(events(&mut session, now));
            now += Duration::from_secs(8);
        }
        let answers: Vec<_> = all
            .iter()
            .filter_map(|e| match e {
                Event::Series {
                    request, result, ..
                } => Some((*request, result.is_err())),
                _ => None,
            })
            .collect();
        assert_eq!(answers, [(9, true)], "{all:?}");
        assert!(
            !all.iter().any(|e| matches!(e, Event::Disconnected { .. })),
            "{all:?}"
        );
        assert_eq!(
            session.source().asked,
            usize::try_from(MAX_QUERY_RETRIES + 1).unwrap_or(0)
        );
    }

    /// A service that answers nothing for [`BUSY_LIMIT`] is not slow: it is declared lost.
    #[test]
    fn a_service_that_stays_silent_for_two_minutes_is_declared_lost() {
        let mut session = Session::new(Sluggish {
            inner: TraceSource::from_bytes(E2E).expect("reads"),
            queries: 0,
            connects: usize::MAX,
            asked: 0,
            opened: 0,
            closed: 0,
        });
        let mut all = Vec::new();
        let mut now = Duration::ZERO;
        for _ in 0..40 {
            all.extend(events(&mut session, now));
            now += Duration::from_secs(10);
        }
        let first_busy = all.iter().position(|e| matches!(e, Event::Busy { .. }));
        let first_lost = all
            .iter()
            .position(|e| matches!(e, Event::Disconnected { .. }));
        assert!(
            first_busy.is_some_and(|b| first_lost.is_some_and(|l| b < l)),
            "{all:?}"
        );
        let Some(Event::Disconnected { error, .. }) = all.get(first_lost.unwrap_or(0)) else {
            panic!("{all:?}")
        };
        assert_eq!(error.kind, ErrorKind::Timeout);
    }

    /// A connection that times out while opening is also a busy service, not a stopped one.
    #[test]
    fn a_hello_that_times_out_makes_the_service_busy_not_stopped() {
        let mut session = Session::new(Sluggish {
            inner: TraceSource::from_bytes(E2E).expect("reads"),
            queries: 0,
            connects: 1,
            asked: 0,
            opened: 0,
            closed: 0,
        });
        let first = events(&mut session, Duration::ZERO);
        assert!(
            first.iter().any(|e| matches!(e, Event::Busy { .. }))
                && !first
                    .iter()
                    .any(|e| matches!(e, Event::Disconnected { .. })),
            "{first:?}"
        );
        let second = events(&mut session, Duration::from_secs(1));
        assert!(session.is_connected(), "{second:?}");
    }

    /// A refusal of the service as the pipe client reports it: an `ErrorReply` to request 1.
    fn refusal(code: perfy_wire::ui::ErrorCode, detail: &str) -> SourceError {
        SourceError::from(perfy_ipc::client::ClientError::Server(
            perfy_wire::ui::ErrorReply {
                req_id: Some(1),
                code,
                detail: detail.to_owned(),
            },
        ))
    }

    /// A service that refuses `diagnostics` (the status refresh) and `query_series` with `error` `refusals` times.
    struct ServerRefusing {
        inner: TraceSource,
        error: SourceError,
        refusals: usize,
        closed: usize,
        /// Set by the process rows that end the first status refresh: refusals start after the pipe is open and
        /// refreshed once.
        armed: bool,
    }

    impl ServerRefusing {
        fn refuse<T>(
            &mut self,
            then: impl FnOnce(&mut TraceSource) -> Result<T, SourceError>,
        ) -> Result<T, SourceError> {
            if self.armed && self.refusals > 0 {
                self.refusals -= 1;
                return Err(self.error.clone());
            }
            then(&mut self.inner)
        }
    }

    impl DataSource for ServerRefusing {
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, SourceError> {
            self.inner.connect()
        }
        fn disconnect(&mut self) {
            self.closed += 1;
            self.inner.disconnect();
        }
        fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, SourceError> {
            self.inner.status()
        }
        fn diagnostics(&mut self) -> Result<perfy_wire::ui::DiagnosticsReply, SourceError> {
            self.refuse(|s| s.diagnostics())
        }
        fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
            self.inner.catalog(epoch)
        }
        fn inventory(&mut self) -> Result<Option<perfy_wire::ui::InventorySnapshot>, SourceError> {
            self.inner.inventory()
        }
        fn query_series(
            &mut self,
            q: &perfy_wire::ui::SeriesQuery,
        ) -> Result<perfy_wire::ui::SeriesData, SourceError> {
            self.refuse(|s| s.query_series(q))
        }
        fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
            self.inner.subscribe(s)
        }
        fn next_push(&mut self, t: Duration) -> Result<Option<(u64, Push)>, SourceError> {
            self.inner.next_push(t)
        }
        fn top_processes(
            &mut self,
        ) -> Result<Option<crate::ui::source::TopProcesses>, SourceError> {
            self.armed = true;
            self.inner.top_processes()
        }
        fn advice(
            &mut self,
            at: Option<Timestamp>,
        ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
            self.inner.advice(at)
        }
        fn compare(
            &mut self,
            r: &perfy_wire::advice::CompareRequest,
        ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
            self.inner.compare(r)
        }
    }

    /// The service's own refusals that clear by themselves (H3-03, BC-992).
    fn busy_refusals() -> [SourceError; 4] {
        use perfy_wire::ui::ErrorCode;
        [
            refusal(ErrorCode::Timeout, "the query timed out"),
            refusal(
                ErrorCode::Unavailable,
                "every query thread is busy; retry later",
            ),
            refusal(
                ErrorCode::Unavailable,
                "2 store queries of this account are still running; retry later",
            ),
            refusal(
                ErrorCode::QuotaExceeded,
                "one Explain at a time per account; retry later",
            ),
        ]
    }

    fn busy_refusing(error: SourceError, refusals: usize) -> Session<ServerRefusing> {
        let mut session = Session::new(ServerRefusing {
            inner: TraceSource::from_bytes(E2E).expect("reads"),
            error,
            refusals,
            closed: 0,
            armed: false,
        });
        session.pump(Duration::ZERO, Duration::ZERO, &mut Vec::new());
        assert!(session.is_connected(), "the first connection is quick");
        session
    }

    /// H3-03 (BC-992): a service-side time-out or a "retry later" refusal of the status refresh is a busy service:
    /// the window gets the busy notice, keeps its values and the pipe, and the refresh is asked again.
    #[test]
    fn a_refused_status_refresh_makes_the_service_busy_without_a_disconnection() {
        for error in busy_refusals() {
            let mut session = busy_refusing(error.clone(), 1);
            let mut out = Vec::new();
            session.pump(REFRESH + Duration::from_secs(1), Duration::ZERO, &mut out);
            assert!(
                out.iter().any(|e| matches!(e, Event::Busy { .. })),
                "{error:?}: {out:?}"
            );
            let later = REFRESH + Duration::from_secs(3);
            session.pump(later, Duration::ZERO, &mut out);
            assert!(
                out.iter().any(|e| matches!(e, Event::Recovered)),
                "{error:?}: {out:?}"
            );
            assert!(
                !out.iter().any(|e| matches!(e, Event::Disconnected { .. })),
                "{error:?}: {out:?}"
            );
            assert!(session.is_connected());
            assert_eq!(session.source().closed, 0, "{error:?}");
        }
    }

    /// H3-03 (BC-992): a query the service refuses as busy is asked again and answered, not reported as an error.
    #[test]
    fn a_query_the_service_refuses_as_busy_is_asked_again_and_answered() {
        for error in busy_refusals() {
            let mut session = busy_refusing(error.clone(), 1);
            session.push_command(a_query(7));
            let mut out = Vec::new();
            session.pump(Duration::from_secs(10), Duration::ZERO, &mut out);
            session.pump(Duration::from_secs(12), Duration::ZERO, &mut out);
            let answers: Vec<bool> = out
                .iter()
                .filter_map(|e| match e {
                    Event::Series {
                        request: 7, result, ..
                    } => Some(result.is_ok()),
                    _ => None,
                })
                .collect();
            assert_eq!(answers, [true], "{error:?}: {out:?}");
            assert!(
                !out.iter().any(|e| matches!(e, Event::Disconnected { .. })),
                "{error:?}: {out:?}"
            );
        }
    }

    /// Other refusals keep their meaning: a bad request is an error of the page, a refusal without a request (the
    /// service closing an idle pipe) is a lost connection.
    #[test]
    fn other_refusals_are_not_a_busy_service() {
        use perfy_wire::ui::ErrorCode;
        assert_eq!(
            refusal(ErrorCode::BadRequest, "from > to").kind,
            ErrorKind::Server
        );
        assert_eq!(
            refusal(ErrorCode::Unavailable, "the server is stopping").kind,
            ErrorKind::Server
        );
        let idle = SourceError::from(perfy_ipc::client::ClientError::Server(
            perfy_wire::ui::ErrorReply {
                req_id: None,
                code: ErrorCode::Timeout,
                detail: "idle for too long".to_owned(),
            },
        ));
        assert_eq!(idle.kind, ErrorKind::Server);
    }

    /// BOUND: a query the service always refuses as busy is asked again `MAX_QUERY_RETRIES` times on the backoff, then
    /// the page gets the error with the busy wording (how many replies in a row) and it is not asked again.
    #[test]
    fn a_query_that_stays_busy_is_answered_with_its_error_and_not_asked_forever() {
        let mut session = busy_refusing(busy_refusals()[1].clone(), usize::MAX);
        session.push_command(a_query(7));
        let mut out = Vec::new();
        for t in 10..600 {
            session.pump(Duration::from_secs(t), Duration::ZERO, &mut out);
        }
        let answers: Vec<&Result<perfy_wire::ui::SeriesData, SourceError>> = out
            .iter()
            .filter_map(|e| match e {
                Event::Series {
                    request: 7, result, ..
                } => Some(result),
                _ => None,
            })
            .collect();
        let [Err(e)] = answers.as_slice() else {
            panic!("one answer, an error: {answers:?}");
        };
        assert_eq!(e.attempts, MAX_QUERY_RETRIES + 1, "{e:?}");
        assert_eq!(e.headline(), "The service stayed busy");
        assert!(
            e.cause()
                .contains("did not answer this request 4 times in a row"),
            "{}",
            e.cause()
        );
    }

    /// BOUND: a status refresh the service keeps refusing as busy is not retried silently: from the third busy reply
    /// in a row its busy notice carries the error, which the window shows.
    #[test]
    fn a_status_refresh_that_stays_busy_shows_its_error() {
        let mut session = busy_refusing(busy_refusals()[0].clone(), usize::MAX);
        let mut out = Vec::new();
        for t in 1..60 {
            session.pump(REFRESH + Duration::from_secs(t), Duration::ZERO, &mut out);
        }
        let attempts: Vec<u32> = out
            .iter()
            .filter_map(|e| match e {
                Event::Busy { error, .. } => Some(error.attempts),
                _ => None,
            })
            .collect();
        assert!(attempts.len() >= 4, "{attempts:?}");
        assert_eq!(attempts.get(..4), Some(&[0, 0, 3, 4][..]), "{attempts:?}");
        let mut model = crate::ui::model::Model::default();
        for e in out {
            model.apply(e);
        }
        let shown = model.busy.and_then(|b| b.repeated);
        assert!(
            shown.is_some_and(|e| e.cause().contains("times in a row")),
            "the busy notice names the error"
        );
    }

    /// The committed trace whose `diagnostics` (part of the status refresh) time out `left` times: the stored totals
    /// it reads are slow while the disk is at full load (LE-24).
    struct SlowDiagnostics {
        inner: TraceSource,
        left: usize,
        closed: usize,
    }

    impl DataSource for SlowDiagnostics {
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, SourceError> {
            self.inner.connect()
        }
        fn disconnect(&mut self) {
            self.closed += 1;
            self.inner.disconnect();
        }
        fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, SourceError> {
            self.inner.status()
        }
        fn diagnostics(&mut self) -> Result<perfy_wire::ui::DiagnosticsReply, SourceError> {
            if self.left > 0 {
                self.left -= 1;
                return timeout();
            }
            self.inner.diagnostics()
        }
        fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
            self.inner.catalog(epoch)
        }
        fn inventory(&mut self) -> Result<Option<perfy_wire::ui::InventorySnapshot>, SourceError> {
            self.inner.inventory()
        }
        fn query_series(
            &mut self,
            q: &perfy_wire::ui::SeriesQuery,
        ) -> Result<perfy_wire::ui::SeriesData, SourceError> {
            self.inner.query_series(q)
        }
        fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
            self.inner.subscribe(s)
        }
        fn next_push(&mut self, t: Duration) -> Result<Option<(u64, Push)>, SourceError> {
            self.inner.next_push(t)
        }
        fn top_processes(
            &mut self,
        ) -> Result<Option<crate::ui::source::TopProcesses>, SourceError> {
            self.inner.top_processes()
        }
        fn advice(
            &mut self,
            at: Option<Timestamp>,
        ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
            self.inner.advice(at)
        }
        fn compare(
            &mut self,
            r: &perfy_wire::advice::CompareRequest,
        ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
            self.inner.compare(r)
        }
    }

    /// LE-24: a status refresh that times out while the pipe opens keeps the pipe and the live subscription: the live
    /// frames arrive with the busy notice in the first round, the pipe is not closed, and the refresh asked again on
    /// the backoff ends the busy spell. The session subscribed only after the refresh, so a refresh that timed out
    /// closed the pipe and no live value came until a later round's refresh answered.
    #[test]
    fn live_frames_flow_while_the_first_status_refresh_times_out() {
        let mut session = Session::new(SlowDiagnostics {
            inner: TraceSource::from_bytes(E2E).expect("reads"),
            left: 1,
            closed: 0,
        });
        let mut first = Vec::new();
        session.pump(Duration::ZERO, Duration::ZERO, &mut first);
        assert!(session.is_connected(), "{first:?}");
        assert!(
            first.iter().any(|e| matches!(e, Event::Busy { .. })),
            "{first:?}"
        );
        assert!(
            first.iter().any(|e| matches!(e, Event::Frame(_))),
            "{first:?}"
        );
        assert!(
            !first
                .iter()
                .any(|e| matches!(e, Event::Disconnected { .. })),
            "{first:?}"
        );
        assert_eq!(session.source().closed, 0);
        let mut later = Vec::new();
        session.pump(Duration::from_secs(2), Duration::ZERO, &mut later);
        assert!(
            later.iter().any(|e| matches!(e, Event::Recovered)),
            "{later:?}"
        );
        assert!(
            later.iter().any(|e| matches!(e, Event::Diagnostics(_))),
            "{later:?}"
        );
        assert_eq!(session.source().closed, 0, "the pipe stays open");
        assert!(session.is_connected());
    }

    /// A live frame of `samples` samples.
    fn frame(samples: u32) -> Event {
        Event::Frame(perfy_model::frame::GroupFrame {
            group: perfy_model::frame::GroupId(0),
            tick: Timestamp::from_micros(0),
            samples: (0..samples)
                .map(|i| {
                    (
                        perfy_model::identity::SeriesId(i),
                        perfy_model::frame::Sample {
                            value: Some(1.0),
                            flags: perfy_model::frame::SampleFlags::NONE,
                        },
                    )
                })
                .collect(),
        })
    }

    fn frames(events: &[Event]) -> usize {
        events
            .iter()
            .filter(|e| matches!(e, Event::Frame(_)))
            .count()
    }

    /// A hand-off of at most 10 samples that was offered 100 frames of 4 samples with none taken.
    fn flooded() -> (Outbox, Inbox) {
        let (mut outbox, inbox) = hand_off(10);
        for _ in 0..100 {
            outbox.offer(frame(4)).expect("open");
        }
        (outbox, inbox)
    }

    /// BC-2944: the live frames of a UI thread that takes nothing are queued up to the limit, not for ever (a
    /// minimized window queued 17 kB a second).
    #[test]
    fn live_frames_beyond_the_limit_are_not_queued() {
        let (_outbox, mut inbox) = flooded();
        assert_eq!(frames(&inbox.take()), 2);
    }

    /// The frames dropped are counted for the window's "live frames dropped" line, once the queue was taken.
    #[test]
    fn the_dropped_frames_are_reported_once_the_queue_was_taken() {
        let (mut outbox, mut inbox) = flooded();
        inbox.take();
        outbox.forward(&mut Vec::new()).expect("open");
        let after = inbox.take();
        assert!(
            matches!(after.as_slice(), [Event::Lagged { dropped: 98 }]),
            "{after:?}"
        );
    }

    /// A UI thread that takes nothing is sent nothing more: the count of the dropped frames waits with the worker.
    #[test]
    fn nothing_is_reported_while_the_queue_stays_full() {
        let (mut outbox, _inbox) = flooded();
        assert_eq!(outbox.forward(&mut Vec::new()).expect("open"), None);
    }

    /// P-F05: a round of periodic data alone lets the window wait for the rest of the second's data and draw once.
    #[test]
    fn a_round_of_live_data_wakes_the_window_soon() {
        let (mut outbox, _inbox) = hand_off(MAX_QUEUED_SAMPLES);
        let mut round = vec![frame(4), Event::Inventory(None), frame(4)];
        assert_eq!(outbox.forward(&mut round).expect("open"), Some(Wake::Soon));
    }

    /// A change of the connection or an answer is drawn at once, also when live data came in the same round.
    #[test]
    fn a_round_with_an_event_that_is_not_periodic_wakes_the_window_now() {
        let (mut outbox, _inbox) = hand_off(MAX_QUEUED_SAMPLES);
        let mut round = vec![frame(4), Event::Recovered, frame(4)];
        assert_eq!(outbox.forward(&mut round).expect("open"), Some(Wake::Now));
    }

    /// The count of the frames a full queue dropped is periodic data too.
    #[test]
    fn the_count_of_dropped_frames_wakes_the_window_soon() {
        let (mut outbox, mut inbox) = flooded();
        inbox.take();
        assert_eq!(
            outbox.forward(&mut Vec::new()).expect("open"),
            Some(Wake::Soon)
        );
    }

    /// A round whose periodic events were all dropped by a full queue still wakes the window, which is to take
    /// the queue.
    #[test]
    fn a_round_dropped_by_a_full_queue_still_wakes_the_window() {
        let (mut outbox, _inbox) = flooded();
        assert_eq!(
            outbox.forward(&mut vec![frame(4)]).expect("open"),
            Some(Wake::Soon)
        );
    }

    /// The count comes before the first frame kept after the gap.
    #[test]
    fn the_dropped_frames_are_reported_before_the_next_frame_kept() {
        let (mut outbox, mut inbox) = flooded();
        inbox.take();
        outbox.offer(frame(4)).expect("open");
        let after = inbox.take();
        assert!(
            matches!(
                after.as_slice(),
                [Event::Lagged { dropped: 98 }, Event::Frame(_)]
            ),
            "{after:?}"
        );
    }

    /// The connection's changes and the answers to the UI's requests are few and must arrive: a full queue takes
    /// them.
    #[test]
    fn an_event_that_is_not_periodic_is_queued_by_a_full_queue() {
        let (mut outbox, mut inbox) = flooded();
        outbox.offer(Event::Connecting).expect("open");
        outbox.offer(Event::Recovered).expect("open");
        let taken = inbox.take();
        assert!(
            matches!(
                taken.as_slice(),
                [
                    Event::Frame(_),
                    Event::Frame(_),
                    Event::Connecting,
                    Event::Recovered
                ]
            ),
            "{taken:?}"
        );
    }

    /// A snapshot is replaced by the next refresh: a full queue drops it, and it is not counted as a live frame.
    #[test]
    fn a_snapshot_dropped_by_a_full_queue_counts_no_frame() {
        let (mut outbox, mut inbox) = hand_off(SNAPSHOT_WEIGHT);
        outbox.offer(Event::Inventory(None)).expect("open");
        outbox.offer(Event::Processes(Ok(None))).expect("open");
        let taken = inbox.take();
        outbox.forward(&mut Vec::new()).expect("open");
        let after = inbox.take();
        assert!(
            matches!(taken.as_slice(), [Event::Inventory(None)]) && after.is_empty(),
            "{taken:?} {after:?}"
        );
    }

    /// An event that outweighs the limit alone is still handed over, when nothing else waits.
    #[test]
    fn an_empty_queue_takes_a_frame_heavier_than_the_limit() {
        let (mut outbox, mut inbox) = hand_off(10);
        outbox.offer(frame(11)).expect("open");
        assert_eq!(frames(&inbox.take()), 1);
    }

    /// The taken events free the queue: frames go on being handed over to a UI thread that takes them.
    #[test]
    fn a_queue_that_is_taken_at_each_round_drops_nothing() {
        let (mut outbox, mut inbox) = hand_off(10);
        let mut taken = 0;
        for _ in 0..100 {
            outbox.forward(&mut vec![frame(4), frame(4)]).expect("open");
            taken += frames(&inbox.take());
        }
        assert_eq!(taken, 200);
    }

    /// BC-2944 over the committed trace: with a queue smaller than the session's first round, every live frame is
    /// either handed over or counted as dropped.
    #[test]
    fn every_frame_of_a_session_is_handed_over_or_counted() {
        let source = TraceSource::from_bytes(E2E).expect("reads");
        let total = source.trace().frames.len();
        let samples: usize = source.trace().frames.iter().map(|f| f.samples.len()).sum();
        let mut session = Session::new(source);
        // Room for the first refresh's four snapshots and half of the live samples.
        let (mut outbox, mut inbox) = hand_off(4 * SNAPSHOT_WEIGHT + samples / 2);
        let mut out = Vec::new();
        session.pump(Duration::ZERO, Duration::ZERO, &mut out);
        outbox.forward(&mut out).expect("open");
        // A small frame still fits after a larger one was dropped, so counts are queued between the frames too.
        let mut taken = inbox.take();
        outbox.forward(&mut out).expect("open");
        taken.extend(inbox.take());
        let kept = frames(&taken);
        let dropped: u64 = taken
            .iter()
            .map(|e| match e {
                Event::Lagged { dropped } => *dropped,
                _ => 0,
            })
            .sum();
        assert_eq!(
            (kept > 0, dropped > 0, kept as u64 + dropped),
            (true, true, total as u64)
        );
    }

    /// The committed trace, pushing after its own frames the live frames a test queues.
    struct Paced {
        inner: TraceSource,
        queued: VecDeque<perfy_model::frame::GroupFrame>,
    }

    impl DataSource for Paced {
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, SourceError> {
            self.inner.connect()
        }
        fn disconnect(&mut self) {
            self.inner.disconnect();
        }
        fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, SourceError> {
            self.inner.status()
        }
        fn diagnostics(&mut self) -> Result<perfy_wire::ui::DiagnosticsReply, SourceError> {
            self.inner.diagnostics()
        }
        fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
            self.inner.catalog(epoch)
        }
        fn inventory(&mut self) -> Result<Option<perfy_wire::ui::InventorySnapshot>, SourceError> {
            self.inner.inventory()
        }
        fn query_series(
            &mut self,
            q: &perfy_wire::ui::SeriesQuery,
        ) -> Result<perfy_wire::ui::SeriesData, SourceError> {
            self.inner.query_series(q)
        }
        fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
            self.inner.subscribe(s)
        }
        fn next_push(&mut self, t: Duration) -> Result<Option<(u64, Push)>, SourceError> {
            match self.inner.next_push(t)? {
                Some(push) => Ok(Some(push)),
                None => Ok(self.queued.pop_front().map(|f| (0, Push::Frame(f)))),
            }
        }
        fn top_processes(
            &mut self,
        ) -> Result<Option<crate::ui::source::TopProcesses>, SourceError> {
            self.inner.top_processes()
        }
        fn advice(
            &mut self,
            at: Option<Timestamp>,
        ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
            self.inner.advice(at)
        }
        fn compare(
            &mut self,
            r: &perfy_wire::advice::CompareRequest,
        ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
            self.inner.compare(r)
        }
        fn explain(
            &mut self,
            at: Timestamp,
        ) -> Result<perfy_wire::timeline::ExplainReply, SourceError> {
            self.inner.explain(at)
        }
    }

    /// A connected session over [`Paced`], its first round (the connection's refresh and the trace's frames) done.
    fn paced() -> Session<Paced> {
        let mut session = Session::new(Paced {
            inner: TraceSource::from_bytes(E2E).expect("reads"),
            queued: VecDeque::new(),
        });
        session.pump(Duration::ZERO, Duration::ZERO, &mut Vec::new());
        assert!(session.is_connected());
        session
    }

    /// One round at `at` after `live` frames arrived: (live frames handed over, status snapshots handed over).
    fn round(session: &mut Session<Paced>, at: Duration, live: usize) -> (usize, usize) {
        for _ in 0..live {
            let Event::Frame(frame) = frame(1) else {
                unreachable!("a frame")
            };
            session.source.queued.push_back(frame);
        }
        let mut out = Vec::new();
        session.pump(at, Duration::ZERO, &mut out);
        let statuses = out.iter().filter(|e| matches!(e, Event::Status(_))).count();
        (frames(&out), statuses)
    }

    /// P-F05: the refresh is asked in the round after the live frame nearest to its time, so that the window draws
    /// the frame and the snapshots in one pass; the round of the frame hands the frame over first.
    #[test]
    fn a_due_refresh_is_asked_right_after_a_live_frame() {
        let mut session = paced();
        let second = Duration::from_secs(1);
        // A frame a second, the fifth one 10 ms early: none of the first four brings a refresh.
        for k in 1..5 {
            assert_eq!(round(&mut session, second * k, 1), (1, 0), "second {k}");
            assert_eq!(
                round(&mut session, second * k, 0),
                (0, 0),
                "after second {k}"
            );
        }
        let fifth = REFRESH - Duration::from_millis(10);
        assert_eq!(round(&mut session, fifth, 1), (1, 0), "the frame first");
        assert_eq!(round(&mut session, fifth, 0), (0, 1), "then the refresh");
        assert_eq!(round(&mut session, fifth, 0), (0, 0), "once");
        // The next one is five frames later.
        for k in 1..5 {
            assert_eq!(round(&mut session, fifth + second * k, 1), (1, 0));
            assert_eq!(round(&mut session, fifth + second * k, 0), (0, 0));
        }
        assert_eq!(round(&mut session, fifth + second * 5, 1), (1, 0));
        assert_eq!(round(&mut session, fifth + second * 5, 0), (0, 1));
    }

    /// Without a live frame the refresh is asked alone, a second after its time: the status of a source that sends
    /// nothing is still read.
    #[test]
    fn a_refresh_without_a_live_frame_is_asked_a_second_late() {
        let mut session = paced();
        let late = REFRESH + REFRESH_ALONE_AFTER;
        assert_eq!(
            round(&mut session, late - Duration::from_millis(1), 0),
            (0, 0)
        );
        assert_eq!(round(&mut session, late, 0), (0, 1));
        // A frame that arrives after that refresh does not bring another one.
        assert_eq!(
            round(&mut session, late + Duration::from_millis(100), 1),
            (1, 0)
        );
        assert_eq!(
            round(&mut session, late + Duration::from_millis(100), 0),
            (0, 0)
        );
    }

    /// A source over the E2E trace whose first series query panics, as a bug in its decoding would; with `every_push`,
    /// every read of a live push panics too, as a bug in the decoding of the first push after a subscription would.
    struct Panicking {
        inner: TraceSource,
        panicked: bool,
        every_push: bool,
    }

    impl DataSource for Panicking {
        fn describe(&self) -> String {
            self.inner.describe()
        }
        fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, SourceError> {
            self.inner.connect()
        }
        fn disconnect(&mut self) {
            self.inner.disconnect();
        }
        fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, SourceError> {
            self.inner.status()
        }
        fn diagnostics(&mut self) -> Result<perfy_wire::ui::DiagnosticsReply, SourceError> {
            self.inner.diagnostics()
        }
        fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
            self.inner.catalog(epoch)
        }
        fn inventory(&mut self) -> Result<Option<perfy_wire::ui::InventorySnapshot>, SourceError> {
            self.inner.inventory()
        }
        fn query_series(
            &mut self,
            q: &perfy_wire::ui::SeriesQuery,
        ) -> Result<perfy_wire::ui::SeriesData, SourceError> {
            if !self.panicked {
                self.panicked = true;
                panic!(
                    r"a bug in the source's decoding of C:\Users\Someone\AppData\Local\Perfy\trace.bin"
                );
            }
            self.inner.query_series(q)
        }
        fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
            self.inner.subscribe(s)
        }
        fn next_push(&mut self, t: Duration) -> Result<Option<(u64, Push)>, SourceError> {
            if self.every_push {
                panic!("a bug in the decoding of a push");
            }
            self.inner.next_push(t)
        }
        fn top_processes(
            &mut self,
        ) -> Result<Option<crate::ui::source::TopProcesses>, SourceError> {
            self.inner.top_processes()
        }
        fn advice(
            &mut self,
            at: Option<Timestamp>,
        ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
            self.inner.advice(at)
        }
        fn compare(
            &mut self,
            r: &perfy_wire::advice::CompareRequest,
        ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
            self.inner.compare(r)
        }
    }

    /// The events `feed` hands over until one matches `until` or `limit` passes.
    fn events_until(
        feed: &mut ThreadFeed,
        limit: Duration,
        until: impl Fn(&Event) -> bool,
    ) -> Vec<Event> {
        let deadline = Instant::now() + limit;
        let mut events = Vec::new();
        while Instant::now() < deadline {
            let taken = feed.poll();
            let done = taken.iter().any(&until);
            events.extend(taken);
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        events
    }

    /// Item 289 (BC-522, AGENTS.md section 15): a panic in the source ends a round of the worker, not the worker: the
    /// query being served is answered with the error, the connection is reported lost with the panic's message, it is
    /// opened again after the backoff, and the next query is answered. Before, the panic ended the worker's thread
    /// without an event, and every page waited for answers that never came.
    #[test]
    fn a_panic_in_the_source_is_reported_as_a_lost_connection_and_the_session_starts_again() {
        let inner = TraceSource::from_bytes(E2E).expect("reads");
        let (from, to) = inner.span().expect("a span");
        let id = inner.trace().header.series.first().expect("a series").id;
        let query = |request| Command::Query {
            request,
            query: perfy_wire::ui::SeriesQuery {
                ids: vec![id],
                from,
                to,
                px: 10,
            },
        };
        let source = Panicking {
            inner,
            panicked: false,
            every_push: false,
        };
        let mut feed = ThreadFeed::spawn(source, |_| {}).expect("worker");
        feed.send(query(1));
        let limit = Duration::from_secs(30);
        let lost = events_until(&mut feed, limit, |e| {
            matches!(e, Event::Disconnected { .. })
        });
        let answer = lost.iter().find_map(|e| match e {
            Event::Series {
                request: 1,
                result: Err(e),
                ..
            } => Some(e.kind),
            _ => None,
        });
        assert_eq!(answer, Some(ErrorKind::Internal), "{lost:?}");
        let Some(Event::Disconnected { error, .. }) = lost.last() else {
            panic!("no lost connection: {lost:?}");
        };
        assert_eq!(error.kind, ErrorKind::Internal);
        assert!(
            error.detail.contains("a bug in the source's decoding"),
            "{error:?}"
        );
        let again = events_until(&mut feed, limit, |e| matches!(e, Event::Connected { .. }));
        assert!(
            again.iter().any(|e| matches!(e, Event::Connected { .. })),
            "{again:?}"
        );
        feed.send(query(2));
        let answered = events_until(&mut feed, limit, |e| {
            matches!(e, Event::Series { request: 2, .. })
        });
        assert!(
            answered.iter().any(|e| matches!(
                e,
                Event::Series {
                    request: 2,
                    result: Ok(_),
                    ..
                }
            )),
            "{answered:?}"
        );
    }

    /// Item 580 (BC-3597): the lost connection that a panic in the source causes carries the panic's message with the
    /// user profile folder redacted, as a page's notice does, and without the place of the panic (docs/design/ui.md
    /// section 2), although the window's panic hook recorded it on the worker's thread.
    #[test]
    fn a_panic_in_the_source_is_reported_redacted_and_without_its_place() {
        crate::ui::start::record_panics();
        let inner = TraceSource::from_bytes(E2E).expect("reads");
        let (from, to) = inner.span().expect("a span");
        let id = inner.trace().header.series.first().expect("a series").id;
        let source = Panicking {
            inner,
            panicked: false,
            every_push: false,
        };
        let mut feed = ThreadFeed::spawn(source, |_| {}).expect("worker");
        feed.send(Command::Query {
            request: 1,
            query: perfy_wire::ui::SeriesQuery {
                ids: vec![id],
                from,
                to,
                px: 10,
            },
        });
        let lost = events_until(&mut feed, Duration::from_secs(30), |e| {
            matches!(e, Event::Disconnected { .. })
        });
        let Some(Event::Disconnected { error, .. }) = lost.last() else {
            panic!("no lost connection: {lost:?}");
        };
        assert_eq!(
            error.detail,
            r"a bug in the source's decoding of %USERPROFILE%\AppData\Local\Perfy\trace.bin"
        );
    }

    /// Item 289 (BC-91): a source that panics at each connection, as a bug in the decoding of the first push after the
    /// subscription would, is opened again after waits that double (1 s, 2 s, 4 s), although each attempt connects.
    /// Before, each connection reset the backoff, so the window opened the connection again every second for as long
    /// as it ran, sending Catalog, Status, Diagnostics, Inventory and the subscription each time.
    #[test]
    fn a_source_that_panics_at_each_connection_is_opened_again_less_and_less_often() {
        let source = Panicking {
            inner: TraceSource::from_bytes(E2E).expect("reads"),
            panicked: false,
            every_push: true,
        };
        let started = Instant::now();
        let mut feed = ThreadFeed::spawn(source, |_| {}).expect("worker");
        let deadline = started + Duration::from_secs(30);
        let mut waits = Vec::new();
        while waits.len() < 3 && Instant::now() < deadline {
            for event in feed.poll() {
                if let Event::Disconnected { error, retry_in } = event {
                    assert_eq!(error.kind, ErrorKind::Internal, "{error:?}");
                    waits.push(retry_in);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let first: Vec<u64> = waits.iter().take(3).map(Duration::as_secs).collect();
        assert_eq!(first, [1, 2, 4]);
        // The third loss comes after the first two waits.
        assert!(
            started.elapsed() >= Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    /// Item 289 (BC-91), on the session's own clock: panics in a row wait 1, 2, 4, 8 and 16 s, then 30 s, before the
    /// next attempt, though each attempt opens the connection, and no attempt comes before its wait is over; a
    /// connection that stays open for `MAX_BACKOFF` without a panic ends the run, and the next panic waits 1 s again.
    /// Before, each open reset the wait to 1 s.
    #[test]
    fn panics_in_a_row_wait_longer_until_a_connection_stays_open() {
        let mut session = Session::new(TraceSource::from_bytes(E2E).expect("reads"));
        let mut now = Duration::ZERO;
        let mut waits = Vec::new();
        let mut out = Vec::new();
        for _ in 0..7 {
            session.pump(now, Duration::ZERO, &mut out);
            assert!(session.is_connected(), "not opened at {now:?}");
            out.clear();
            session.panicked(now, "a bug in the source's decoding", &mut out);
            let Some(&Event::Disconnected { retry_in, .. }) = out.last() else {
                panic!("no lost connection: {out:?}");
            };
            waits.push(retry_in.as_secs());
            session.pump(
                now + retry_in - Duration::from_millis(1),
                Duration::ZERO,
                &mut out,
            );
            assert!(!session.is_connected(), "opened before {retry_in:?}");
            now += retry_in;
            out.clear();
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
        session.pump(now, Duration::ZERO, &mut out);
        session.pump(now + MAX_BACKOFF, Duration::ZERO, &mut out);
        assert!(session.is_connected());
        out.clear();
        session.panicked(
            now + MAX_BACKOFF,
            "a bug in the source's decoding",
            &mut out,
        );
        assert!(
            matches!(out.last(), Some(Event::Disconnected { retry_in, .. }) if *retry_in == MIN_BACKOFF),
            "{out:?}"
        );
    }
}
