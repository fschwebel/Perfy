//! `eventlog` source (G-01, REL-F10; docs/design/sensors.md section 20): the hardware-error, crash and low
//! virtual memory events of the Windows System log (`perfy_model::syslog::SystemEvent`, by provider and event ID
//! only), read every [`PERIOD_US`] on a slow lane of its own and stored once each in the `system_event` table
//! (`perfy_store::system_event`). It describes no series.
//!
//! Each poll reads the newest record of the log, then the events of the seven kinds written after the record the
//! previous read stopped at (`perfy_win::systemlog::read` after that record ID: the event log service scans only the
//! records written since). The position is that record's ID with its time created, kept in the store, so a service
//! restart resumes there. Before the read, the record at the position is read again: when it is missing or has another
//! time (the log was cleared, or it wrapped past it while the collector did not run), the read starts from the oldest
//! record with a time condition instead, from the end of the covered time less [`MARGIN_US`] (the store keeps an event
//! read twice once). The first read ever covers the last [`FIRST_READ_DAYS`] days, or the log's oldest record when
//! it is younger.
//!
//! Period (5 min, sample group 5): the Advice reads these events per UTC day, and the stability watch and the setup
//! check over 14 and 30 days, so minutes of delay change no conclusion; after an unexpected restart the events reach
//! the store within 5 minutes of the collector's start. A poll costs the event log service about 1 to 20 ms (the seek
//! past the position, measured on the development PC: [`perfy_win::systemlog`]); only the first read, or one after a
//! cleared log, scans the whole log (0.2 s on that PC's 48 MB log). A shorter period would add nothing the Advice
//! uses.
//!
//! A read is bounded ([`MAX_PER_READ`] events, [`READ_BUDGET`]); a flood is read [`MAX_PER_READ`] events a poll from
//! the position, and the store keeps at most `MAX_PER_KIND_DAY` events of one kind per UTC day. An event whose time is
//! before 2000 or more than a day after the tick is refused as absurd. A hang is the lane watchdog's: the call is
//! given up after 60 s (`Unavailable{Hung}`), and the other sources keep sampling on their lanes.
//!
//! Failures (AGENTS.md section 15): a refused read (the System log's access list does not admit the account) makes
//! the source `Unavailable{NeedsElevation}`, an absent channel `Unavailable{NotPresent}`, a filter the event log
//! service refuses `Unavailable{NotSupported}`; a service that cannot be reached, a time-out or a store that does not
//! take the batch is `Transient`, and the batch is sent again at the next poll. Nothing stops the collector's start.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use perfy_collect::provider::{Cadence, FrameWriter, Lane, Provider, ProviderError, TickCtx};
use perfy_model::identity::SeriesDesc;
use perfy_model::status::ReasonCode;
use perfy_model::syslog::SystemEvent;
use perfy_model::time::Timestamp;
use perfy_store::system_event::{Batch, EventRow, Position, ReaderState, Stored};
use perfy_store::writer_thread::FrameSender;
use perfy_win::systemlog::{self, Read, Record};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Source name of the System-log reader.
pub const SOURCE: &str = "eventlog";
/// The polling period: 5 minutes (sample group 5), on a slow lane of its own (see the module documentation).
pub const PERIOD_US: i64 = 300_000_000;
/// Days the first read covers.
pub const FIRST_READ_DAYS: i64 = 30;
/// Most events looked at per poll.
pub const MAX_PER_READ: usize = 2048;
/// The time one call into the event log may take: below the lane's 30 s soft budget and its 60 s hard limit.
pub const READ_BUDGET: Duration = Duration::from_secs(20);
/// How long a poll waits for the store's commit of its batch.
pub const STORE_WAIT: Duration = Duration::from_secs(10);
/// The time read again before the end of the covered time when the position is lost (an event logged with a time
/// slightly before the end of the previous read).
pub const MARGIN_US: i64 = 600_000_000;

const DAY_US: i64 = 86_400_000_000;
/// 2000-01-01T00:00:00Z: an event time before it is absurd.
const EARLIEST_US: i64 = 946_684_800_000_000;

/// The event log reads of [`SystemLogProvider`]: the System log on Windows ([`WinLog`]), or a script in tests.
pub trait LogOs: Send {
    /// The newest record of the log (`None`: the log holds none).
    fn newest(&mut self) -> Result<Option<Record>, perfy_win::Error>;
    /// The records matching `query` after the record ID `after` (0: from the oldest), at most `max`.
    fn read(&mut self, query: &str, after: u64, max: usize) -> Result<Read, perfy_win::Error>;
}

/// [`LogOs`] on this PC's System log.
pub struct WinLog;

impl LogOs for WinLog {
    fn newest(&mut self) -> Result<Option<Record>, perfy_win::Error> {
        systemlog::newest(systemlog::SYSTEM, READ_BUDGET)
    }

    fn read(&mut self, query: &str, after: u64, max: usize) -> Result<Read, perfy_win::Error> {
        systemlog::read(systemlog::SYSTEM, query, after, max, READ_BUDGET)
    }
}

/// What the host gives the source once the writer thread runs: its sender and the reader's state in the store.
pub struct Attachment {
    pub sender: FrameSender,
    pub state: ReaderState,
}

/// The link between the host and the source: the source is built before the writer thread exists
/// ([`crate::runtime`]'s order), so the host attaches the writer to it afterwards ([`Link::attach`]).
#[derive(Clone, Default)]
pub struct Link(Arc<Mutex<Option<Attachment>>>);

impl Link {
    /// Hands the writer's sender and the stored state to the source, which takes them at its next poll.
    pub fn attach(&self, sender: FrameSender, state: ReaderState) {
        let mut slot = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(Attachment { sender, state });
    }

    fn take(&self) -> Option<Attachment> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let waiting = self.0.lock().is_ok_and(|slot| slot.is_some());
        f.debug_struct("Link")
            .field("attachment_waiting", &waiting)
            .finish()
    }
}

/// The XPath filter of the seven events (each provider name with its event ID), with, when `within_ms` is given, the
/// condition that the event was created at most that many milliseconds before the query runs.
pub fn filter(within_ms: Option<u64>) -> String {
    let kinds: Vec<String> = SystemEvent::ALL
        .iter()
        .map(|k| {
            let names: Vec<String> = k
                .providers()
                .iter()
                .map(|p| format!("Provider[@Name='{p}']"))
                .collect();
            format!("(({}) and EventID={})", names.join(" or "), k.event_id())
        })
        .collect();
    let kinds = kinds.join(" or ");
    match within_ms {
        Some(ms) => {
            format!("*[System[({kinds}) and TimeCreated[timediff(@SystemTime) <= {ms}]]]")
        }
        None => format!("*[System[{kinds}]]"),
    }
}

/// A FILETIME (100 ns since 1601) in µs since the Unix epoch.
fn micros_of(filetime: u64) -> i64 {
    let high = u32::try_from(filetime >> 32).unwrap_or(u32::MAX);
    let low = u32::try_from(filetime & 0xFFFF_FFFF).unwrap_or(0);
    perfy_win::clock::filetime_to_unix_micros(high, low)
}

/// The source's status for a failed event log call (module documentation).
pub fn error_status(what: &str, e: &perfy_win::Error) -> ProviderError {
    let unavailable = |reason| ProviderError::Unavailable {
        reason,
        detail: format!("System log, {what}: {e}"),
    };
    if e.is_access_denied() {
        unavailable(ReasonCode::NeedsElevation)
    } else if systemlog::is_channel_absent(e) {
        unavailable(ReasonCode::NotPresent)
    } else if systemlog::is_query_refused(e) {
        unavailable(ReasonCode::NotSupported)
    } else {
        ProviderError::Transient(format!("System log, {what}: {e}"))
    }
}

/// The events of a read as the store keeps them: the seven kinds only, with a time from 2000 to a day after `now`.
/// Returns the rows and the count of records left out (another event, or an absurd time).
pub fn rows_of(records: &[Record], now: Timestamp) -> (Vec<EventRow>, u32) {
    let latest = now.micros().saturating_add(DAY_US);
    let mut left_out = 0u32;
    let mut rows = Vec::new();
    for r in records {
        let ts = micros_of(r.time_created);
        match SystemEvent::classify(&r.provider, r.event_id) {
            Some(kind) if (EARLIEST_US..=latest).contains(&ts) => rows.push(EventRow {
                ts: Timestamp::from_micros(ts),
                kind: kind.code(),
                record: r.record_id,
            }),
            _ => left_out = left_out.saturating_add(1),
        }
    }
    (rows, left_out)
}

/// What one poll counted (kept for the tests and the source's detail).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Polls whose batch the store took.
    pub batches: u32,
    /// Reads that started from the oldest record (the first read, or a lost position).
    pub full_reads: u32,
    /// Records left out by the last read (another event, an absurd time) and malformed renders.
    pub left_out: u32,
    /// What the store did with the last batch.
    pub stored: Stored,
}

/// The System-log reader (module documentation).
pub struct SystemLogProvider {
    os: Box<dyn LogOs>,
    link: Link,
    sender: Option<FrameSender>,
    state: ReaderState,
    /// A batch the store did not take, sent again at the next poll before any read.
    pending: Option<Batch>,
    store_wait: Duration,
    counts: Counts,
}

/// The source on this PC's System log, attached through `link`.
pub fn provider(link: &Link) -> Box<dyn Provider> {
    Box::new(SystemLogProvider::with_os(Box::new(WinLog), link.clone()))
}

impl SystemLogProvider {
    pub fn with_os(os: Box<dyn LogOs>, link: Link) -> SystemLogProvider {
        SystemLogProvider {
            os,
            link,
            sender: None,
            state: ReaderState::default(),
            pending: None,
            store_wait: STORE_WAIT,
            counts: Counts::default(),
        }
    }

    /// The same with another wait for the store's commit (the tests' stalled writer).
    #[cfg(test)]
    pub fn with_store_wait(mut self, wait: Duration) -> SystemLogProvider {
        self.store_wait = wait;
        self
    }

    #[cfg(test)]
    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Sends `batch` to the store; on success the state follows it, on failure it is kept for the next poll.
    fn send(&mut self, sender: &FrameSender, batch: Batch) -> Result<(), ProviderError> {
        match sender.try_system_events(batch.clone(), self.store_wait) {
            Ok(stored) => {
                self.state.from = Some(self.state.from.map_or(batch.from, |f| f.min(batch.from)));
                self.state.until =
                    Some(self.state.until.map_or(batch.until, |u| u.max(batch.until)));
                if batch.position.is_some() {
                    self.state.position = batch.position;
                }
                self.counts.batches = self.counts.batches.saturating_add(1);
                self.counts.stored = stored;
                Ok(())
            }
            Err(e) => {
                self.pending = Some(batch);
                Err(ProviderError::Transient(format!(
                    "System log: the store did not take the events read ({e}); they are sent again"
                )))
            }
        }
    }

    /// Whether the record at `position` is still the one read (same ID, same time): the log was neither cleared nor
    /// overwritten past it.
    fn continuous(
        &mut self,
        position: Position,
        newest: Option<&Record>,
    ) -> Result<bool, ProviderError> {
        if position.record == 0 || newest.is_none_or(|n| n.record_id < position.record) {
            return Ok(false);
        }
        let at = self
            .os
            .read("*", position.record.saturating_sub(1), 1)
            .map_err(|e| error_status("the record of the last read", &e))?;
        Ok(at.records.first().is_some_and(|r| {
            r.record_id == position.record && micros_of(r.time_created) == position.time.micros()
        }))
    }

    /// One poll at `now` (see the module documentation).
    fn poll(&mut self, sender: &FrameSender, now: Timestamp) -> Result<(), ProviderError> {
        let newest = self
            .os
            .newest()
            .map_err(|e| error_status("the newest record", &e))?;
        let first_cover = Timestamp::from_micros(
            now.micros()
                .saturating_sub(FIRST_READ_DAYS.saturating_mul(DAY_US)),
        );
        let continuous = match self.state.position {
            Some(p) => self.continuous(p, newest.as_ref())?,
            None => false,
        };
        let mut from = first_cover;
        let read = if let (true, Some(p)) = (continuous, self.state.position) {
            self.os
                .read(&filter(None), p.record, MAX_PER_READ)
                .map_err(|e| error_status("the new events", &e))?
        } else {
            self.counts.full_reads = self.counts.full_reads.saturating_add(1);
            // From the end of what was covered (less the margin), or the first read's days; never more than those.
            let since = self
                .state
                .until
                .map_or(first_cover, |u| {
                    Timestamp::from_micros(u.micros().saturating_sub(MARGIN_US))
                })
                .max(first_cover);
            if self.state.from.is_none() {
                // The first read covers the log's oldest record at the earliest.
                let oldest = self
                    .os
                    .read("*", 0, 1)
                    .map_err(|e| error_status("the oldest record", &e))?;
                if let Some(o) = oldest.records.first() {
                    from = from.max(Timestamp::from_micros(micros_of(o.time_created)));
                }
            }
            let within_ms =
                u64::try_from(now.micros().saturating_sub(since.micros()) / 1000).unwrap_or(0);
            self.os
                .read(&filter(Some(within_ms)), 0, MAX_PER_READ)
                .map_err(|e| error_status("the events", &e))?
        };
        let (events, left_out) = rows_of(&read.records, now);
        self.counts.left_out = left_out.saturating_add(read.malformed);
        // The position: after the last record read when the read stopped at its bound, else the newest record (or
        // the last record read, when it was written after the newest was read).
        let last = read.records.last();
        let (position, until) = match (read.more, last, newest.as_ref()) {
            (true, Some(l), _) => (
                Some(l),
                Timestamp::from_micros(micros_of(l.time_created)).min(now),
            ),
            (_, Some(l), Some(n)) if l.record_id > n.record_id => (Some(l), now),
            (_, _, Some(n)) => (Some(n), now),
            (_, Some(l), None) => (Some(l), now),
            (_, None, None) => (None, now),
        };
        let batch = Batch {
            events,
            from: self.state.from.unwrap_or(from).min(until),
            until,
            position: position.map(|r| Position {
                record: r.record_id,
                time: Timestamp::from_micros(micros_of(r.time_created)),
            }),
        };
        self.send(sender, batch)
    }
}

impl Provider for SystemLogProvider {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        Vec::new()
    }

    fn cadence(&self) -> Cadence {
        Cadence {
            period_us: PERIOD_US,
            lane: Lane::Slow,
        }
    }

    fn sample(&mut self, ctx: &TickCtx, _out: &mut FrameWriter) -> Result<(), ProviderError> {
        if let Some(a) = self.link.take() {
            self.sender = Some(a.sender);
            self.state = a.state;
        }
        let Some(sender) = self.sender.clone() else {
            return Err(ProviderError::Transient(
                "System log: the store is not ready yet".to_owned(),
            ));
        };
        if let Some(batch) = self.pending.take() {
            self.send(&sender, batch)?;
        }
        self.poll(&sender, ctx.tick)
    }
}

#[cfg(test)]
#[path = "system_log_tests.rs"]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests;
