//! Answers to the UI requests (ipc.md §6.3, §6.4): Status from the host's state, and Diagnostics, Catalog
//! and QuerySeries from a fresh read-only [`StoreView`] (a view sees the stage rows committed when it is
//! opened). Store reads run on the query pool.

use perfy_collect::assembler::ProviderStatus;
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::sanitize::{self, Redaction};
use perfy_model::status::SourceStatus;
use perfy_model::time::{Clock, Timestamp};
use perfy_model::units::{Resolution, Unit};
use perfy_store::catalogue::SeriesEntry;
use perfy_store::event::{GapCause, GapPart};
use perfy_store::kept_blocks::DecodedBlocks;
use perfy_store::query::Tier as StoreTier;
use perfy_store::shared_open::SharedOpenBlock;
use perfy_store::view::StoreView;
use perfy_wire::health::{HealthReply, PageCounts};
use perfy_wire::model::MAX_DETAIL;
use perfy_wire::processes::{MAX_IMAGE, MAX_INTERVAL_US, ProcessSnapshot};
use perfy_wire::settings::MeasuredProfile;
use perfy_wire::ui::{
    CatalogEntry, CatalogReply, ChartNotRead, Column, CountColumn, CountEnvelope, DiagnosticsReply,
    ErrorCode, Gap, GapReason, InventoryItem, InventoryKey, InventorySnapshot, MAX_GAPS,
    MAX_INVENTORY_ITEMS, MAX_PERIOD_US, MAX_SERIES_NOT_READ, MAX_SOURCES, MeanColumn,
    PROTO_VERSION, ProviderDiag, QuickCheck, SeriesCoverage, SeriesCoverageNotRead, SeriesData,
    SeriesDataNotRead, SeriesEnvelope, SeriesMeans, SeriesNotRead, SeriesQuery, ServiceState,
    SourceEntry, StatusReply, Tier,
};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// An error answer: code and detail. The session redacts and sanitizes the detail before it is sent.
pub type Refusal = (ErrorCode, String);

/// A status with its detail (provider text: device names, OS error text) redacted and sanitized within the
/// wire's 256 bytes.
fn wire_status(status: &SourceStatus, redaction: &Redaction) -> SourceStatus {
    let detail = |d: &str| sanitize::redacted(d, redaction, MAX_DETAIL);
    match status {
        SourceStatus::Degraded { reason, detail: d } => SourceStatus::Degraded {
            reason: *reason,
            detail: detail(d),
        },
        SourceStatus::Unavailable { reason, detail: d } => SourceStatus::Unavailable {
            reason: *reason,
            detail: detail(d),
        },
        other => other.clone(),
    }
}

/// The `Status` reply. `no_agent_in_session`: the active console session has no agent connection (always true
/// for a host without an agent hub).
pub fn status(
    state: ServiceState,
    providers: &[ProviderStatus],
    config_error: bool,
    no_agent_in_session: bool,
    redaction: &Redaction,
) -> StatusReply {
    StatusReply {
        state,
        config_error,
        no_agent_in_session,
        sources: providers
            .iter()
            .filter_map(|p| {
                Some(SourceEntry {
                    source: SourceName::new(&p.source).ok()?,
                    status: wire_status(&p.status, redaction),
                })
            })
            .take(MAX_SOURCES)
            .collect(),
    }
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

/// How long the `Diagnostics` reply reuses its stored-sample totals (N3-CPU, BC-980). They come from
/// [`StoreView::efficiency`], which reads every raw chunk, raw tick block, process block and rollup of the store
/// (about 13 ms per day of data, so up to about 0.4 s at the 30 days of raw data); the UI asks for `Diagnostics`
/// every 5 s, which cost the installed service about 10 ms of CPU per second with a few days of data. The totals
/// change at a seal (every 4 h) and with the daily job, so a value up to 10 minutes old is shown instead.
pub const STORED_TOTALS_MAX_AGE: Duration = Duration::from_secs(600);

/// How long a `Diagnostics` request made while no totals were ever stored waits for the scan in progress
/// (N4-COL-05) [P]: more than twice the scan of 30 days of raw data on the development machine (about 0.4 s), well
/// within the 5 s query time-out. After it the reply has 0 totals, as before next step 45. N4-F01R-05: this holds
/// from the service start until a scan stores totals, so on a store whose scan never finishes it applies at each
/// scan attempt (at most every [`TOTALS_RETRY`] and then every 10 minutes), each request holding its query thread
/// for up to this time.
pub const FIRST_SCAN_WAIT: Duration = Duration::from_secs(1);

/// How long the totals scan may run (N4-DSR-F-03, N4-F01-04) [P]: it runs on a thread of its own, off the request
/// path, so a store whose scan takes longer than the 5 s query time-out (a large store, a slow disk) still gets its
/// totals; 75 times the scan of 30 days of raw data on the development machine (about 0.4 s). A scan still running
/// then is interrupted and stores nothing.
pub const TOTALS_SCAN_MAX: Duration = Duration::from_secs(30);

/// After a scan that stored no totals (cut short at [`TOTALS_SCAN_MAX`], failed or panicked), how long the next one
/// waits from its start (N4-F01-04) [P]; doubled after each further one, up to [`STORED_TOTALS_MAX_AGE`]. BOUND
/// (BC-980): a store whose scan never finishes is scanned for at most [`TOTALS_SCAN_MAX`] at a time, 1, 2, 4 and 8
/// minutes apart and then every 10 minutes, not on every request.
pub const TOTALS_RETRY: Duration = Duration::from_secs(60);

/// What one scan of the store yields: the stored-sample totals of the `Diagnostics` reply and the measured history
/// profile of the `Settings` reply. Both come from one read ([`StoreView::totals`]: one walk of the chunk table,
/// the largest of the store), where each reply read the store for itself, three walks per round (P-F07 of the
/// 0.2.4 audit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scanned {
    /// The stored samples.
    pub samples: u64,
    /// Their blob bytes.
    pub bytes: u64,
    /// The measured history profile ([`crate::settings_control::profile_of`]).
    pub profile: MeasuredProfile,
}

/// The store scan of the totals, as of the wall-clock time it is given.
pub(crate) type Scan = fn(&Path, Timestamp) -> Result<Scanned, Refusal>;

/// The totals of the store at `db` as of `wall` ([`StoreView::totals`]).
pub(crate) fn scan_store(db: &Path, wall: Timestamp) -> Result<Scanned, Refusal> {
    let totals = open(db)?.totals(wall).map_err(internal)?;
    Ok(Scanned {
        samples: totals.efficiency.raw_valid_samples,
        bytes: totals.efficiency.blob_bytes(),
        profile: crate::settings_control::profile_of(&totals),
    })
}

/// The totals of one store scan ([`Scanned`]: the stored samples and blob bytes of the `Diagnostics` reply and the
/// measured profile of the `Settings` reply) and when they were read, shared by the connections and by both
/// replies; read again once [`STORED_TOTALS_MAX_AGE`] has passed. N4-F01-04 (BC-980, BC-1001):
/// the scan runs on a below-normal thread of its own (`perfy-totals-scan`, as the Advice worker), one at a time,
/// started by a request that finds the totals stale when a scan is due (at once, or [`TOTALS_RETRY`] after one that
/// stored none); a request never scans, and answers at once with the last totals. While no totals were ever stored
/// (from the service start until a scan stores some) a request waits for the scan in progress, at most
/// [`FIRST_SCAN_WAIT`] (N4-COL-05), and
/// answers with its totals, or 0 and the rest of the reply: an answer of 0 is read as an empty store in the window
/// ("none sealed yet", next step 45). Under a load that starves below-normal threads the first totals come later.
/// The scan is interrupted after [`TOTALS_SCAN_MAX`] (N4-DSR-F-03); one cut short, failed (N4-F01-03: the first
/// failure of a run is logged) or panicked stores no totals, only its start. The service stop interrupts the scan
/// and starts no other ([`StoredTotals::stop_within`], N4-F01R-02). The state lock is held only to read or update
/// the state, never during a scan.
///
/// A `Settings` request that finds the totals stale waits for the scan that is due or in progress, at most the
/// query time-out ([`StoredTotals::profile`]), as it waited for its own read on the query pool before; it then
/// carries the last profile read, however old (unknown values before the first).
pub struct StoredTotals {
    shared: Arc<Shared>,
    /// The scan's bound, [`TOTALS_SCAN_MAX`] (the tests pass their own), and the scan (test seam: one that runs
    /// until it is interrupted).
    limit: Duration,
    scanner: Scan,
    /// How long a request before the first totals waits for the scan, [`FIRST_SCAN_WAIT`] (the tests pass their
    /// own).
    first_wait: Duration,
    /// The service log, for a failed scan.
    log: Arc<perfy_model::log::Logger>,
    /// The clock that dates a scan (the history profile counts the 30 days before it): the store's clock once the
    /// host connected its store ([`StoredTotals::set_clock`]; a replay's clock in a replaying console host), UTC
    /// now before that, as `Context::now`.
    clock: Mutex<Option<Arc<dyn Clock>>>,
}

/// What a request waits for when the totals are not fresh.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitFor {
    /// Nothing once totals exist (`Diagnostics`: the last totals at once); before the first totals, the scan in
    /// progress.
    First,
    /// The scan that is due or in progress (`Settings`).
    Fresh,
}

/// What the requests and the scan thread share.
#[derive(Default)]
struct Shared {
    state: Mutex<TotalsState>,
    /// Notified when a scan ends.
    ended: std::sync::Condvar,
}

#[derive(Default)]
struct TotalsState {
    last: Option<(Instant, Scanned)>,
    /// When the last scan started (the request's time), and the scans since then that stored no totals.
    attempted: Option<Instant>,
    failed: u32,
    running: bool,
    /// N4-F01R-02: the interrupt of the scan in progress, for the stop; and whether the service stops (no scan
    /// starts then).
    interrupt: Option<Arc<perfy_store::interrupt::Interrupt>>,
    stopped: bool,
    /// N4-F01-03: whether the current run of failed scans was logged (once per run).
    failure_logged: bool,
    /// Test seam: the requests that wait for the first scan.
    #[cfg(test)]
    waiting: usize,
}

/// Ends the scan when the scan thread ends, however it ends (N4-F01R-03: a panic outside the scan's `catch_unwind`
/// included): clears `running` and the interrupt, and wakes the requests that wait for it.
struct ScanEnded(Arc<Shared>);

impl Drop for ScanEnded {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.running = false;
        st.interrupt = None;
        drop(st);
        self.0.ended.notify_all();
    }
}

impl std::fmt::Debug for StoredTotals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredTotals")
            .field("first_wait", &self.first_wait)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

/// Runs `scan` of the store at `db` in an interrupt scope of its own, which a watchdog thread interrupts once `limit`
/// has passed, repeated every 2 ms (SQLite drops an interrupt that comes between two statements) for at most
/// [`super::pool::INTERRUPT_REPEAT`]; `None` when the scan was cut short (N4-DSR-F-03). It runs on the scan thread
/// of [`StoredTotals`], outside the query pool, so no query time-out applies to it: its bound alone ends it
/// (N4-F01-05). The watchdog runs at above-normal priority, as the query threads do, so that a stress test cannot
/// starve it (BC-641). When the watchdog cannot start, the scan runs bounded only by the stop, as one scan at a
/// time. `interrupt` is the scan's scope, which the service stop interrupts too (N4-F01R-02).
fn bounded_scan(
    db: &Path,
    wall: Timestamp,
    limit: Duration,
    scan: Scan,
    interrupt: &Arc<perfy_store::interrupt::Interrupt>,
) -> Option<Result<Scanned, Refusal>> {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    if interrupt.is_interrupted() {
        return None;
    }
    let (done, finished) = channel::<()>();
    let watched = Arc::clone(interrupt);
    let watchdog = std::thread::Builder::new()
        .name("perfy-totals-bound".to_owned())
        .spawn(move || {
            // A failure leaves the normal priority: the bound still holds on a machine that is not saturated.
            let _ = perfy_win::sched::above_normal_priority();
            if !matches!(finished.recv_timeout(limit), Err(RecvTimeoutError::Timeout)) {
                return;
            }
            let until = Instant::now().checked_add(super::pool::INTERRUPT_REPEAT);
            loop {
                watched.interrupt();
                match finished.recv_timeout(Duration::from_millis(2)) {
                    Err(RecvTimeoutError::Timeout) if until.is_some_and(|u| Instant::now() < u) => {
                    }
                    _ => return,
                }
            }
        });
    let out = match watchdog {
        Ok(watchdog) => {
            let out = perfy_store::interrupt::scope(interrupt, || scan(db, wall));
            drop(done);
            let _ = watchdog.join();
            out
        }
        Err(_) => perfy_store::interrupt::scope(interrupt, || scan(db, wall)),
    };
    match out {
        // A scan that ended with an error after the bound passed was cut short; one that finished keeps its totals.
        Err(_) if interrupt.is_interrupted() => None,
        out => Some(out),
    }
}

impl StoredTotals {
    /// No totals yet; a failed scan is logged to `log`.
    pub fn new(log: Arc<perfy_model::log::Logger>) -> StoredTotals {
        StoredTotals {
            shared: Arc::default(),
            limit: TOTALS_SCAN_MAX,
            scanner: scan_store,
            first_wait: FIRST_SCAN_WAIT,
            log,
            clock: Mutex::new(None),
        }
    }

    /// The clock that dates the scans from now on: the store's, when the host connects it.
    pub fn set_clock(&self, clock: Arc<dyn Clock>) {
        *self.clock.lock().unwrap_or_else(PoisonError::into_inner) = Some(clock);
    }

    /// "Now" for a scan: the store's clock, else UTC now.
    fn wall(&self) -> Timestamp {
        let clock = self
            .clock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        clock.map_or_else(crate::format::utc_now, |c| c.now_utc())
    }

    fn state(&self) -> std::sync::MutexGuard<'_, TotalsState> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The totals as of at most [`STORED_TOTALS_MAX_AGE`] before `now`, else the last ones (starting a scan when one
    /// is due); before the first totals, those of the scan in progress (waiting at most [`FIRST_SCAN_WAIT`]), or 0.
    pub fn get(&self, db: &Path, now: Instant) -> Result<(u64, u64), Refusal> {
        self.get_waiting(db, now, self.first_wait)
    }

    /// [`StoredTotals::get`] with the wait for the first scan bounded by `wait` (the tests pass their own).
    pub(crate) fn get_waiting(
        &self,
        db: &Path,
        now: Instant,
        wait: Duration,
    ) -> Result<(u64, u64), Refusal> {
        Ok(self
            .read(db, now, wait, WaitFor::First)
            .map_or((0, 0), |s| (s.samples, s.bytes)))
    }

    /// The measured history profile for a `Settings` reply: the one of the totals as of at most
    /// [`STORED_TOTALS_MAX_AGE`] before `now`; else the one of the scan that is due (started here) or in progress,
    /// waited for at most `wait` (the query time-out, as the reply waited for its own read on the query pool
    /// before); else the last one read, however old; `None` before the first. One scan serves this reply and
    /// `Diagnostics`, so a round of both walks the chunk table once.
    pub fn profile(&self, db: &Path, now: Instant, wait: Duration) -> Option<MeasuredProfile> {
        self.read(db, now, wait, WaitFor::Fresh).map(|s| s.profile)
    }

    /// The totals for a request at `now`: the fresh ones; else a scan is started when one is due, the request
    /// waits as `wait_for` says, at most `wait`, and gets the last totals stored.
    fn read(&self, db: &Path, now: Instant, wait: Duration, wait_for: WaitFor) -> Option<Scanned> {
        let mut st = self.state();
        let fresh = st
            .last
            .filter(|(at, _)| now.saturating_duration_since(*at) < STORED_TOTALS_MAX_AGE);
        if let Some((_, scanned)) = fresh {
            return Some(scanned);
        }
        // N4-F01-04: after a scan that stored nothing, the next one waits; the first scan is always due.
        let retry = 1u32
            .checked_shl(st.failed.saturating_sub(1))
            .and_then(|n| TOTALS_RETRY.checked_mul(n))
            .map_or(STORED_TOTALS_MAX_AGE, |d| d.min(STORED_TOTALS_MAX_AGE));
        let due = st
            .attempted
            .is_none_or(|at| now.saturating_duration_since(at) >= retry);
        if !st.running && due && !st.stopped {
            st.interrupt = self.start_scan(db, now);
            st.running = st.interrupt.is_some();
            st.attempted = Some(now);
        }
        if let (WaitFor::First, Some((_, scanned))) = (wait_for, st.last) {
            return Some(scanned);
        }
        let deadline = Instant::now().checked_add(wait);
        while st.running {
            let left = deadline
                .and_then(|d| d.checked_duration_since(Instant::now()))
                .filter(|d| !d.is_zero());
            let Some(left) = left else {
                break;
            };
            #[cfg(test)]
            {
                st.waiting = st.waiting.saturating_add(1);
            }
            st = match self.shared.ended.wait_timeout(st, left) {
                Ok((guard, _)) => guard,
                Err(p) => p.into_inner().0,
            };
            #[cfg(test)]
            {
                st.waiting = st.waiting.saturating_sub(1);
            }
        }
        st.last.map(|(_, scanned)| scanned)
    }

    /// Starts the scan thread, which stores the totals as of `now`; its interrupt, `None` when it cannot start (the
    /// next due request tries again).
    fn start_scan(
        &self,
        db: &Path,
        now: Instant,
    ) -> Option<Arc<perfy_store::interrupt::Interrupt>> {
        let (shared, log) = (Arc::clone(&self.shared), Arc::clone(&self.log));
        let (db, limit, scanner) = (db.to_path_buf(), self.limit, self.scanner);
        let wall = self.wall();
        let interrupt = perfy_store::interrupt::Interrupt::new();
        let scope = Arc::clone(&interrupt);
        std::thread::Builder::new()
            .name("perfy-totals-scan".to_owned())
            .spawn(move || {
                // N4-F01R-03: however the thread ends, the scan ends with it.
                let _ended = ScanEnded(Arc::clone(&shared));
                // Below normal, as the Advice worker: the totals are informational, collection comes first. A
                // failure leaves the normal priority.
                let _ = perfy_win::sched::below_normal_priority();
                // AGENTS.md section 15: a panic ends this scan only.
                let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    bounded_scan(&db, wall, limit, scanner, &scope)
                }));
                let mut st = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
                let failure = match out {
                    Ok(Some(Ok(scanned))) => {
                        st.last = Some((now, scanned));
                        st.failed = 0;
                        st.failure_logged = false;
                        None
                    }
                    Ok(None) => {
                        st.failed = st.failed.saturating_add(1);
                        None
                    }
                    Ok(Some(Err((_, error)))) => Some(error),
                    Err(_) => Some("the scan panicked".to_owned()),
                };
                let log_it = match failure {
                    Some(error) => {
                        st.failed = st.failed.saturating_add(1);
                        (!std::mem::replace(&mut st.failure_logged, true)).then_some(error)
                    }
                    None => None,
                };
                drop(st);
                // N4-F01-03 (BC-1001): the totals are informational; the first failure of a run is logged, without
                // the state lock, before the scan counts as ended.
                if let Some(error) = log_it {
                    log.warn(
                        "diagnostics",
                        &format!("the stored-sample totals could not be read: {error}"),
                    );
                }
            })
            .ok()
            .map(|_| interrupt)
    }

    /// Test seam: totals whose scan is `scanner`, interrupted after `limit`, logging to `log`; a request before the
    /// first totals waits up to 30 s for them, so that a loaded machine does not change the answer.
    #[cfg(test)]
    pub(crate) fn with_scan(
        limit: Duration,
        scanner: Scan,
        log: Arc<perfy_model::log::Logger>,
    ) -> StoredTotals {
        StoredTotals {
            limit,
            scanner,
            first_wait: Duration::from_secs(30),
            ..StoredTotals::new(log)
        }
    }

    /// N4-F01R-02: the service stops. No scan starts from now on, and the scan in progress is interrupted, every
    /// 2 ms as its bound's watchdog does (SQLite drops an interrupt between two statements), until it ends or `wait`
    /// has passed. Returns 1 when it still runs then (left to end on its own, within its bound), else 0.
    pub fn stop_within(&self, wait: Duration) -> usize {
        let deadline = Instant::now().checked_add(wait);
        let mut st = self.state();
        st.stopped = true;
        loop {
            if !st.running {
                return 0;
            }
            if let Some(interrupt) = &st.interrupt {
                interrupt.interrupt();
            }
            let left = deadline
                .and_then(|d| d.checked_duration_since(Instant::now()))
                .filter(|d| !d.is_zero());
            let Some(left) = left else {
                return 1;
            };
            st = match self
                .shared
                .ended
                .wait_timeout(st, left.min(Duration::from_millis(2)))
            {
                Ok((guard, _)) => guard,
                Err(p) => p.into_inner().0,
            };
        }
    }

    /// Test seam: whether a scan runs.
    #[cfg(test)]
    pub(crate) fn scanning(&self) -> bool {
        self.state().running
    }

    /// Test seam: the requests waiting for the first scan.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.state().waiting
    }

    /// Test seam: waits up to 30 s for the scan in progress to end; whether none runs.
    #[cfg(test)]
    pub(crate) fn wait_idle(&self) -> bool {
        let deadline = Instant::now().checked_add(Duration::from_secs(30));
        let mut st = self.state();
        while st.running {
            let Some(left) = deadline.and_then(|d| d.checked_duration_since(Instant::now())) else {
                return false;
            };
            st = match self.shared.ended.wait_timeout(st, left) {
                Ok((guard, _)) => guard,
                Err(p) => p.into_inner().0,
            };
        }
        true
    }
}

/// The `Diagnostics` reply: the last stage commit as the host last read it from the writer thread, the process's
/// CPU time, working set and private bytes. Not measured yet (0): per-provider CPU time (the runtime measures call
/// durations only); `quick_check` is never run (no store API yet).
pub fn diagnostics(
    db: &Path,
    uptime: Duration,
    host: &super::HostView,
    redaction: &Redaction,
    totals: &StoredTotals,
    now: Instant,
) -> Result<DiagnosticsReply, Refusal> {
    let providers = &host.providers;
    let memory = perfy_win::sched::process_memory().ok();
    let (stored_samples, stored_sample_bytes) = totals.get(db, now)?;
    let wal = db.with_file_name(format!(
        "{}-wal",
        db.file_name().and_then(|n| n.to_str()).unwrap_or_default()
    ));
    Ok(DiagnosticsReply {
        proto_version: PROTO_VERSION,
        build_id: perfy_ipc::client::build_id(),
        uptime_us: u64::try_from(uptime.as_micros()).unwrap_or(u64::MAX),
        last_stage_commit: host.last_stage_commit,
        db_bytes: file_len(db),
        wal_bytes: file_len(&wal),
        quick_check: QuickCheck::NotRun,
        providers: providers
            .iter()
            .filter_map(|p| {
                Some(ProviderDiag {
                    source: SourceName::new(&p.source).ok()?,
                    status: wire_status(&p.status, redaction),
                    samples: p.ok_calls,
                    cpu_time_us: 0,
                })
            })
            .take(MAX_SOURCES)
            .collect(),
        process_cpu_time_us: perfy_win::sched::process_cpu_time_us().unwrap_or(0),
        working_set_bytes: memory.map_or(0, |m| m.working_set),
        private_bytes: memory.map_or(0, |m| m.private_bytes),
        stored_samples,
        stored_sample_bytes,
    })
}

/// The identity of the store's inventory as a kept reply needs it ([`StoreView::inventory_identity`]): the id and
/// time of the newest snapshot row, `None` without one. Snapshot rows are only added, written once and never changed,
/// so two reads with the same identity found the same rows.
type InventoryOf = Option<(i64, Timestamp)>;

/// The `Inventory` reply kept for the snapshots the store holds (item 258, P-F12 of the 0.2.4 audit). The window
/// asks for the inventory every 5 s; each reply fetched the 16 newest snapshot rows, decoded the latest and built
/// its items again, while a snapshot is stored only when the hardware or a driver changes. A request now reads the
/// store's inventory identity (the newest row, through the primary key; R476-B2: the count of rows it read walked
/// the whole table) in its view and answers with the kept reply while the identity is the one that reply was built
/// for. A reply whose last-known names are not final (their read was cut short or
/// failed, [`super::last_names`]) is not kept: the next request builds it again, as before.
///
/// BOUND: one reply, at most [`MAX_INVENTORY_ITEMS`] items of a key and at most 1024 bytes of value each.
#[derive(Debug, Default)]
pub struct KeptInventory {
    kept: Mutex<Option<(InventoryOf, InventorySnapshot)>>,
}

impl KeptInventory {
    /// The reply kept for the inventory `of`.
    fn get(&self, of: InventoryOf) -> Option<InventorySnapshot> {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.as_ref()
            .filter(|(kept_of, _)| *kept_of == of)
            .map(|(_, reply)| reply.clone())
    }

    /// Keeps `reply` for the inventory `of`, in place of the reply kept before.
    fn keep(&self, of: InventoryOf, reply: &InventorySnapshot) {
        *self.kept.lock().unwrap_or_else(PoisonError::into_inner) = Some((of, reply.clone()));
    }
}

/// The `Inventory` reply (UIR-23): the last stored inventory snapshot, its keys and values as the store keeps them
/// (keys of lower-case dotted words, values of at most 1024 bytes without control characters; clients escape
/// them). `None` before the first snapshot, and also while the store cannot be read: the UI refreshes the inventory
/// every few seconds and treats an error as a lost connection. After them come the last-known names of the devices
/// the snapshot no longer lists (`gone.*`, [`super::last_names`], LE-11), kept per snapshot in `names`; a failed
/// read of them leaves them out and never fails the reply. The reply is kept in `kept` until the store holds
/// another snapshot ([`KeptInventory`]).
pub fn inventory(
    db: &Path,
    names: &super::last_names::LastNames,
    kept: &KeptInventory,
) -> Option<InventorySnapshot> {
    let view = StoreView::open(db).ok()?;
    // The identity and the snapshot are read in the view's one snapshot of the database. An identity that cannot
    // be read keeps nothing and uses nothing kept.
    let of = view.inventory_identity().ok();
    if let Some(reply) = of.and_then(|of| kept.get(of)) {
        return Some(reply);
    }
    let snapshot = view.latest_inventory().ok()??;
    let items: Vec<InventoryItem> = snapshot
        .items()
        .iter()
        .filter_map(|i| {
            Some(InventoryItem {
                key: InventoryKey::new(&i.key).ok()?,
                value: i.value.clone(),
            })
        })
        .take(MAX_INVENTORY_ITEMS)
        .collect();
    let (gone, final_names) = names.items_from(&view, &snapshot);
    let reply = InventorySnapshot {
        taken_at: snapshot.taken_at,
        items: super::last_names::with_gone(items, gone),
    };
    if let (Some(of), true) = (of, final_names) {
        kept.keep(of, &reply);
    }
    Some(reply)
}

/// The `Health` reply (UIR-34, SG4-F07, M10.9): the page counts of a fresh view (`None` when the store cannot be
/// read) and the counters the host published.
pub fn health(db: &Path, host: &super::HostView) -> HealthReply {
    let pages = StoreView::open(db)
        .ok()
        .and_then(|v| v.pages().ok())
        .map(|p| PageCounts {
            page_size: p.page_size,
            page_count: p.page_count,
            freelist_count: p.freelist_count,
        });
    HealthReply {
        pages,
        analytics: host.analytics,
        frame_timing: host.frame_timing,
        disk_full: host.disk_full,
        store_error: host.store_error,
    }
}

/// `text` cut at a character boundary to at most `max` bytes.
fn cut(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    text.get(..end).unwrap_or_default()
}

fn fraction_ok(v: f64) -> bool {
    v.is_finite() && v >= 0.0
}

/// The `Processes` reply (UIR-39): the latest tick's rows from the live ring, made to fit the wire's rules (image
/// names cut to 260 bytes, values the wire refuses dropped, no session); `None` until a group gave two ticks.
pub fn processes(ring: &super::ring::LiveRing) -> Option<Box<ProcessSnapshot>> {
    let (section, interval_us) = ring.processes()?;
    let mut data = section.data.clone();
    data.bound();
    for row in &mut data.rows {
        row.session = None;
        if row.image.len() > MAX_IMAGE {
            row.image = Arc::from(cut(&row.image, MAX_IMAGE));
        }
        row.cpu_time = row.cpu_time.filter(|c| *c >= 0);
        row.max_thread_busy = row.max_thread_busy.filter(|b| fraction_ok(*b));
        row.gpu = row.gpu.filter(|g| {
            [g.util_3d, g.util_compute, g.util_video_codec]
                .into_iter()
                .all(fraction_ok)
        });
    }
    data.other.cpu_time = data.other.cpu_time.max(0);
    Some(Box::new(ProcessSnapshot {
        group: section.group,
        tick: section.tick,
        interval_us: interval_us.min(MAX_INTERVAL_US),
        data,
    }))
}

/// Annotations and marks dated outside this range are refused (as `QuerySeries` ranges, BC-66).
const NOTE_RANGE_US: (i64, i64) = (946_684_800_000_000, 7_258_118_400_000_000);

fn in_range(t: perfy_model::time::Timestamp) -> bool {
    (NOTE_RANGE_US.0..NOTE_RANGE_US.1).contains(&t.micros())
}

/// The writer link, after the caller's rate limit.
fn note_store(ctx: &super::Context, sid: &str) -> Result<super::StoreLink, Refusal> {
    let store = ctx.store().ok_or((
        ErrorCode::Unavailable,
        "the store is not running yet".to_owned(),
    ))?;
    match ctx.admit_note(sid) {
        Ok(()) => {}
        Err(super::NoteLimit::Minute) => {
            return Err((
                ErrorCode::QuotaExceeded,
                format!(
                    "at most {} annotations and marks per minute",
                    super::NOTES_PER_MINUTE
                ),
            ));
        }
        Err(super::NoteLimit::Day) => {
            return Err((
                ErrorCode::QuotaExceeded,
                format!(
                    "at most {} annotations and marks per account per UTC day; try again tomorrow",
                    super::NOTES_PER_DAY
                ),
            ));
        }
    }
    Ok(store)
}

fn queued(r: Result<(), String>) -> Result<(), Refusal> {
    r.map_err(|e| (ErrorCode::Unavailable, e))
}

/// `Annotate` (ipc.md §6.2): stored as an `Annotation` event with the caller's SID; the text was checked by
/// the decoder (1 to 120 characters without control characters).
pub fn annotate(
    ctx: &super::Context,
    sid: &str,
    a: &perfy_wire::ui::Annotation,
) -> Result<(), Refusal> {
    if !in_range(a.from) || !in_range(a.to) {
        return Err((
            ErrorCode::BadRequest,
            "annotations lie between 2000 and 2200 UTC".to_owned(),
        ));
    }
    let store = note_store(ctx, sid)?;
    queued(
        store
            .sender
            .try_event(perfy_store::event::Event::Annotation {
                ts: a.from,
                to: a.to,
                kind: a.kind as u8,
                text: a.text.as_str().to_owned(),
                sid: sid.to_owned(),
            }),
    )
}

pub use crate::compare_cmd::MAX_RUN_WALL_US;

/// `Mark` (ipc.md §6.2): stored as a `Mark` event at the collector's time, with the caller's SID, the run
/// result of a `perfy run` stop and the root of the run's process tree (DEC-99 item 4). The root must be the
/// calling process itself (`client_pid`, from the pipe): a caller cannot name another process's tree, and a run
/// lasts at most [`MAX_RUN_WALL_US`] (R476-B1: `BadRequest` beyond, before the quota counts it). A start with a root
/// opens the tree for the process provider, which marks its rows `in_run`; the stop closes it. The tree is opened
/// only once the mark is queued (R476-B9): a mark that a full writer queue refuses leaves no run open. A stop closes
/// the caller's own tree on every answer, refusals included (R476b2): its command has ended either way. A root that
/// is not the caller's is refused first and closes nothing.
pub fn mark(
    ctx: &super::Context,
    sid: &str,
    client_pid: Option<u32>,
    m: &perfy_wire::ui::Mark,
) -> Result<(), Refusal> {
    if let Some(root) = m.root
        && client_pid != Some(root.pid)
    {
        return Err((
            ErrorCode::BadRequest,
            "the root of a run must be the calling process".to_owned(),
        ));
    }
    let stored = store_mark(ctx, sid, m);
    if let Some(root) = m.root {
        // The process provider marks the rows of the tree from the next tick (perfy_collect::runs).
        let key = (u64::from(root.pid), root.create_time);
        match m.action {
            // DEC-172: a start mark of `perfy run --workload render` opens a render run, once it is queued.
            perfy_wire::ui::MarkAction::Start if stored.is_ok() => perfy_collect::runs::open(
                key,
                m.workload == Some(perfy_wire::ui::RunWorkload::Render),
            ),
            perfy_wire::ui::MarkAction::Start => {}
            // The command has ended whether or not its stop mark is stored: its tree is closed either way.
            perfy_wire::ui::MarkAction::Stop => perfy_collect::runs::close(key),
        }
    }
    stored
}

/// The checks of a mark after its root's, and its queueing: [`mark`] opens or closes the run's tree from the outcome.
fn store_mark(ctx: &super::Context, sid: &str, m: &perfy_wire::ui::Mark) -> Result<(), Refusal> {
    if let Some(r) = m.run
        && r.wall_us > MAX_RUN_WALL_US
    {
        return Err((
            ErrorCode::BadRequest,
            "a run lasts at most 31 days".to_owned(),
        ));
    }
    let store = note_store(ctx, sid)?;
    queued(store.sender.try_event(perfy_store::event::Event::Mark {
        ts: store.clock.now_utc(),
        stop: m.action == perfy_wire::ui::MarkAction::Stop,
        label: m.label.as_str().to_owned(),
        sid: sid.to_owned(),
        run: m.run.map(|r| perfy_store::event::RunRecord {
            wall_us: r.wall_us,
            exit_code: r.exit_code,
            cpu_us: r.cpu_us,
        }),
        root: m.root.map(|r| perfy_store::event::RunRoot {
            pid: u64::from(r.pid),
            create_time: r.create_time,
        }),
    }))
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Refusal {
    (ErrorCode::Internal, e.to_string())
}

fn open(db: &Path) -> Result<StoreView, Refusal> {
    StoreView::open(db).map_err(|e| unavailable(db, e))
}

/// Opens a view whose open block comes from the readers' shared copy (V5.11): requests that read samples
/// or process rows use this, so they neither copy nor rebuild the open block.
pub(crate) fn open_shared(db: &Path, shared: &Arc<SharedOpenBlock>) -> Result<StoreView, Refusal> {
    StoreView::open_shared(db, shared).map_err(|e| unavailable(db, e))
}

pub(crate) fn unavailable(db: &Path, e: perfy_store::view::ViewError) -> Refusal {
    (
        ErrorCode::Unavailable,
        format!("the store {} cannot be read: {e}", db.display()),
    )
}

fn kind(code: u8) -> Option<SeriesKind> {
    Some(match code {
        1 => SeriesKind::Gauge,
        2 => SeriesKind::Delta,
        3 => SeriesKind::State,
        _ => return None,
    })
}

/// A catalogue row as a wire entry.
fn entry(e: &SeriesEntry) -> Option<CatalogEntry> {
    Some(CatalogEntry {
        id: e.id,
        desc: SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new(&e.metric).ok()?,
                entity: EntityKey::parse(&e.entity).ok()?,
                source: SourceName::new(&e.source).ok()?,
            },
            unit: Unit::from_code(e.unit)?,
            kind: kind(e.kind)?,
            resolution: Resolution::new(e.scale)?,
            counter_bits: e.counter_bits,
        },
    })
}

/// The catalogue as a `Catalog` reply needs it: its epoch, and its entries by id, or the refusal of a row
/// without a valid description.
struct CatalogRead {
    epoch: u64,
    series: Result<Arc<[CatalogEntry]>, Refusal>,
}

impl CatalogRead {
    /// The reply to a client that holds the catalogue of `client_epoch`.
    fn reply(&self, client_epoch: u64) -> Result<CatalogReply, Refusal> {
        let epoch = self.epoch;
        if epoch == client_epoch {
            return Ok(CatalogReply::Unchanged { epoch });
        }
        match &self.series {
            Ok(series) => Ok(CatalogReply::Full {
                epoch,
                series: series.to_vec(),
            }),
            Err(refusal) => Err(refusal.clone()),
        }
    }
}

/// The `Catalog` reply kept while the catalogue does not change (item 258, P-F12 of the 0.2.4 audit). The window
/// asks for the catalogue in its 5 s refresh; each request loaded every series row to count them, while the
/// catalogue changes only when a series is added. The reply is kept with the writer's catalogue revision
/// ([`perfy_store::catalogue::Revision`]: the revision itself and its value, read before the store read the
/// reply was built from), and a request answers from it, without a store read, while the revision is the same
/// and has the same value. A read that failed, or that found a series without a valid description, is not kept.
///
/// BOUND: one reply, at most the series of the catalogue (the wire's limit is 16 384 entries).
#[derive(Debug, Default)]
pub struct KeptCatalog {
    kept: Mutex<Option<(perfy_store::catalogue::Revision, u64, CatalogRead)>>,
    /// The store reads of the `Catalog` requests (a test seam).
    reads: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for CatalogRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CatalogRead")
            .field("epoch", &self.epoch)
            .field("series", &self.series.as_ref().map(|s| s.len()))
            .finish()
    }
}

impl KeptCatalog {
    /// The store reads of the `Catalog` requests answered with this keeper.
    #[cfg(test)]
    pub fn reads(&self) -> u64 {
        self.reads.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The reply to `client_epoch` from the read kept for `revision` at `value`.
    fn reply(
        &self,
        revision: &perfy_store::catalogue::Revision,
        value: u64,
        client_epoch: u64,
    ) -> Option<Result<CatalogReply, Refusal>> {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.as_ref()
            .filter(|(r, v, _)| r.is(revision) && *v == value)
            .map(|(_, _, read)| read.reply(client_epoch))
    }
}

/// Reads the catalogue from the store.
fn read_catalog(db: &Path) -> Result<CatalogRead, Refusal> {
    let rows = open(db)?.series().map_err(internal)?;
    let epoch = u64::try_from(rows.len()).unwrap_or(u64::MAX);
    let series = rows
        .iter()
        .map(|row| {
            entry(row)
                .ok_or_else(|| internal(format!("series {} has no valid description", row.id.0)))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|mut series| {
            series.sort_by_key(|e| e.id);
            Arc::from(series)
        });
    Ok(CatalogRead { epoch, series })
}

/// The `Catalog` reply. The catalogue is append-only, so its length is its epoch. With the writer's catalogue
/// `revision` (`None` before the writer thread runs), the reply is kept in `kept` until the revision advances
/// ([`KeptCatalog`]); its bytes are those of a reply built again.
pub fn catalog(
    db: &Path,
    client_epoch: u64,
    kept: &KeptCatalog,
    revision: Option<&perfy_store::catalogue::Revision>,
) -> Result<CatalogReply, Refusal> {
    // The value is read before the store: a change committed after it advances the revision past it, so the
    // read kept for this value is never used after that change.
    let at = revision.map(|r| (r, r.value()));
    if let Some(reply) = at.and_then(|(r, v)| kept.reply(r, v, client_epoch)) {
        return reply;
    }
    kept.reads
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let read = read_catalog(db)?;
    let reply = read.reply(client_epoch);
    if let (Some((r, v)), true) = (at, read.series.is_ok()) {
        *kept.kept.lock().unwrap_or_else(PoisonError::into_inner) = Some((r.clone(), v, read));
    }
    reply
}

fn wire_tier(t: StoreTier) -> Tier {
    match t {
        StoreTier::Raw => Tier::Raw,
        StoreTier::L1 => Tier::Minute,
        StoreTier::L2 => Tier::Hour,
    }
}

/// An f64 as a finite f32 (saturated).
fn f32_of(v: f64) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    }
}

/// Checks a `QuerySeries` before any read.
pub fn check_query(q: &SeriesQuery) -> Result<(), Refusal> {
    if q.ids.is_empty() {
        return Err((ErrorCode::BadRequest, "no series id".to_owned()));
    }
    if q.from >= q.to {
        return Err((ErrorCode::BadRequest, "from must be before to".to_owned()));
    }
    // BC-66: the store computes day and block starts from these values; refuse them before any read.
    if !perfy_store::query::range_is_valid(q.from, q.to) {
        return Err((
            ErrorCode::BadRequest,
            "the range must lie within 2000-01-01 and 2200-01-01 UTC".to_owned(),
        ));
    }
    Ok(())
}

/// The `QuerySeries` reply: one envelope per id, in request order. The wire has one tier per reply: the
/// coarsest tier among the series. With `kept`, the raw tier reads the sealed blocks through it and keeps them there
/// for the connection's next request (item 506, [`super::kept_reads`]): the same reply. Item 539: the envelopes are
/// built at their final size, without the means and counts of [`query_coverage`] (a `perfy export` request of 64
/// series of 7,200 columns held 14 MiB of them, the columns' lists grown by doubling, against 8.8 MiB).
pub fn query_series(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    q: &SeriesQuery,
    kept: Option<&mut DecodedBlocks>,
) -> Result<SeriesData, Refusal> {
    query_envelopes(db, shared, q, kept, Spans::Without, series_envelope)
        .map(|(tier, series, _)| SeriesData { tier, series })
}

/// The `QuerySeriesNotRead` reply (v11, item 585): the `QuerySeries` reply, from the same reads, with the spans of each
/// series whose stored data were not read ([`query_envelopes`]).
pub fn query_series_not_read(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    q: &SeriesQuery,
    kept: Option<&mut DecodedBlocks>,
) -> Result<SeriesDataNotRead, Refusal> {
    query_envelopes(db, shared, q, kept, Spans::With, series_envelope).map(
        |(tier, series, not_read)| SeriesDataNotRead {
            data: SeriesData { tier, series },
            not_read: ChartNotRead {
                from: q.from,
                to: q.to,
                series: not_read,
            },
        },
    )
}

/// A `QuerySeries` envelope: the stored columns' extremes, first and last values, and the gaps.
fn series_envelope(
    id: SeriesId,
    _period_us: u64,
    columns: &[perfy_store::m4::Column],
    gaps: Vec<Gap>,
) -> SeriesEnvelope {
    SeriesEnvelope {
        id,
        columns: exact(columns, |c| Some(count_column(c)?.mean.column)),
        gaps,
    }
}

/// The `QuerySeriesMeans` reply (v3, UIR-D16): the `QuerySeries` envelopes with each column's mean (an f32 within
/// the column's f32 extremes).
pub fn query_means(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    q: &SeriesQuery,
) -> Result<SeriesMeans, Refusal> {
    query_coverage(db, shared, q).map(SeriesCoverage::into_means)
}

/// The `QuerySeriesCoverage` reply (v6, POWER-COVERAGE): the `QuerySeriesMeans` envelopes with each series' sampling
/// period (clamped to 1 µs to 1 h) and each column's sample count (saturated to u32, at least one).
pub fn query_coverage(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    q: &SeriesQuery,
) -> Result<SeriesCoverage, Refusal> {
    query_envelopes(db, shared, q, None, Spans::Without, count_envelope)
        .map(|(tier, series, _)| SeriesCoverage { tier, series })
}

/// The `QuerySeriesCoverageNotRead` reply (v11, item 585): the `QuerySeriesCoverage` reply, from the same reads, with
/// the spans of each series whose stored data were not read ([`query_envelopes`]).
pub fn query_coverage_not_read(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    q: &SeriesQuery,
) -> Result<SeriesCoverageNotRead, Refusal> {
    query_envelopes(db, shared, q, None, Spans::With, count_envelope).map(
        |(tier, series, not_read)| SeriesCoverageNotRead {
            data: SeriesCoverage { tier, series },
            not_read: ChartNotRead {
                from: q.from,
                to: q.to,
                series: not_read,
            },
        },
    )
}

/// A `QuerySeriesCoverage` envelope: the sampling period, each column's extremes, mean and sample count, and the gaps.
fn count_envelope(
    id: SeriesId,
    period_us: u64,
    columns: &[perfy_store::m4::Column],
    gaps: Vec<Gap>,
) -> CountEnvelope {
    CountEnvelope {
        id,
        period_us,
        columns: exact(columns, count_column),
        gaps,
    }
}

/// Whether [`query_envelopes`] computes each series' not-read spans (protocol 11, item 585).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spans {
    Without,
    With,
}

/// The wire columns of `columns` in a list of their count's capacity (item 539: `collect` on a `filter_map` grows the
/// list by doubling, 8,192 places for 7,200 columns). A column left out leaves its place unused.
fn exact<T>(
    columns: &[perfy_store::m4::Column],
    wire: impl FnMut(&perfy_store::m4::Column) -> Option<T>,
) -> Vec<T> {
    let mut v = Vec::with_capacity(columns.len());
    v.extend(columns.iter().filter_map(wire));
    v
}

/// A stored column on the wire: its f32 extremes, first and last values, its mean within the extremes and its sample
/// count (saturated to u32, at least one); `None` for an index beyond u16, which the store never gives.
fn count_column(c: &perfy_store::m4::Column) -> Option<CountColumn> {
    let (min, max) = (f32_of(c.min), f32_of(c.max));
    Some(CountColumn {
        mean: MeanColumn {
            column: Column {
                index: u16::try_from(c.index).ok()?,
                first: f32_of(c.first),
                min,
                max,
                last: f32_of(c.last),
            },
            mean: f32_of(c.mean).clamp(min, max),
        },
        samples: u32::try_from(c.count).unwrap_or(u32::MAX).max(1),
    })
}

/// One envelope per id of `q`, in request order, each from `envelope` (the id, the sampling period clamped to 1 µs
/// to 1 h, the stored columns and the wire gaps), and the coarsest tier among the series. With `kept`, the raw tier
/// reads the sealed blocks through it ([`query_series`]).
///
/// Item 585 (BC-3546, BC-977): with [`Spans::With`], also each series' spans of the range whose stored data were not
/// read, in request order: those of the stored rows the query could not decode (`QueryResult::corrupt`) and of the raw
/// rows moved to quarantine within the part of the range the query read from raw data (`QueryResult::raw_from`, and the
/// rolled-up days whose rollup holds none of their samples), as `advice_reads::query_known` gives them
/// (`advice_reads::envelope_unread`), merged where they overlap or touch and cut to the range; the newest
/// [`MAX_SERIES_NOT_READ`] per series, with the count of the others. Their data read as gaps, which keep their causes.
/// The extra work per series: the spans of its corrupt rows (one block end each) and one bounded read of its
/// quarantine rows in the range (`StoreView::quarantined_blocks`, at most `MAX_MOVED_BLOCKS`).
fn query_envelopes<E>(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    q: &SeriesQuery,
    mut kept: Option<&mut DecodedBlocks>,
    spans: Spans,
    mut envelope: impl FnMut(SeriesId, u64, &[perfy_store::m4::Column], Vec<Gap>) -> E,
) -> Result<(Tier, Vec<E>, Vec<SeriesNotRead>), Refusal> {
    check_query(q)?;
    let view = open_shared(db, shared)?;
    let entries = view.series().map_err(internal)?;
    if let Some(unknown) = q
        .ids
        .iter()
        .find(|id| !entries.iter().any(|e| e.id == **id))
    {
        return Err((
            ErrorCode::UnknownSeries,
            format!("series {} is not in the catalogue", unknown.0),
        ));
    }
    let mut tier = Tier::Raw;
    let mut series = Vec::with_capacity(q.ids.len());
    let mut not_read = Vec::with_capacity(match spans {
        Spans::With => q.ids.len(),
        Spans::Without => 0,
    });
    for &id in &q.ids {
        let px = u32::from(q.px);
        let r = match kept.as_deref_mut() {
            Some(kept) => view.query_series_kept(id, (q.from, q.to), px, kept),
            None => view.query_series(id, q.from, q.to, px),
        }
        .map_err(internal)?;
        let t = wire_tier(r.tier);
        if (t as u8) > (tier as u8) {
            tier = t;
        }
        // S6 (#88), item 311: each gap in parts, each with its cause from the stored events (recording stopped,
        // suspend, disk full, clock step); H3-06 (BC-1054): a series with more parts than the wire carries gets them
        // merged, never a refusal of the chart.
        let gaps = merge_gaps(&gap_parts(&view, &r), MAX_GAPS)
            .iter()
            .map(|g| Gap {
                from: g.from,
                to: g.to,
                reason: gap_reason(g.cause),
            })
            .collect();
        let period_us = u64::try_from(r.period_us)
            .unwrap_or(1)
            .clamp(1, MAX_PERIOD_US);
        if spans == Spans::With {
            // Every id was found in the catalogue above; one entry per envelope whatever happens.
            let unread = match entries.iter().find(|e| e.id == id) {
                Some(e) => match crate::advice_reads::envelope_unread(&view, e, &r, (q.from, q.to))
                {
                    Ok(unread) => unread,
                    Err(err) if err.is_interrupt() => return Err(internal(err)),
                    // Review 585-robustness-2 (AGENTS.md section 15): the spans are beside the series' data, so a
                    // quarantine table or block end that does not read leaves the series without a span, its columns
                    // and gaps sent as before protocol 11, never a refusal of the chart.
                    Err(_) => Vec::new(),
                },
                None => Vec::new(),
            };
            let (spans, left_out) = super::timeline_wire::not_read_spans_at_most(
                &unread,
                (q.from, q.to),
                MAX_SERIES_NOT_READ,
            );
            not_read.push(SeriesNotRead { spans, left_out });
        }
        series.push(envelope(id, period_us, &r.columns, gaps));
    }
    Ok((tier, series, not_read))
}

/// The wire reason of a stored gap cause (`ServiceStopped` and `Crash` are not told apart from `Unknown` by the
/// store's events).
pub(crate) fn gap_reason(cause: GapCause) -> GapReason {
    match cause {
        GapCause::RecordingStopped => GapReason::RecordingStopped,
        GapCause::Suspend => GapReason::Suspend,
        GapCause::DiskFull => GapReason::DiskFull,
        GapCause::ClockStep => GapReason::TimeStep,
        GapCause::Unknown => GapReason::Unknown,
    }
}

/// The parts of `r`'s gaps, each named by what happened in it ([`StoreView::gap_parts`], item 311); when the events
/// cannot be read, each gap whole as `Unknown`.
pub(crate) fn gap_parts(view: &StoreView, r: &perfy_store::query::QueryResult) -> Vec<GapPart> {
    view.gap_parts(&r.gaps, r.gap_slack()).unwrap_or_else(|_| {
        r.gaps
            .iter()
            .map(|g| GapPart {
                from: g.from,
                to: g.to,
                cause: GapCause::Unknown,
            })
            .collect()
    })
}

/// H3-06 (BC-1054): `gaps` (in time order, not overlapping) as at most `max` gaps. Over the cap, the gaps around
/// the shortest stretches of data are joined (ties: the earlier stretch first), so every missing second stays
/// inside a gap: a chart over a year of daily sleeps shows the short stretches of data between close gaps as
/// missing, never a missing stretch as data. The parts of one gap touch (no data between them, item 311), and so do
/// two raw-tier gaps on each side of a lone tick (item 548), so they are joined first. A joined gap takes the
/// highest-priority cause of the gaps it joins ([`GapCause::priority`]). `max` of 0 gives no gap.
pub(crate) fn merge_gaps(gaps: &[GapPart], max: usize) -> Vec<GapPart> {
    if gaps.len() <= max {
        return gaps.to_vec();
    }
    if max == 0 {
        return Vec::new();
    }
    // The stretch of data after gap i (between gaps i and i + 1), shortest first.
    let mut stretches: Vec<(i64, usize)> = gaps
        .windows(2)
        .enumerate()
        .filter_map(|(i, w)| match w {
            [a, b] => Some((b.from.micros().saturating_sub(a.to.micros()), i)),
            _ => None,
        })
        .collect();
    stretches.sort_unstable();
    let mut join = vec![false; gaps.len()];
    for (_, i) in stretches.iter().take(gaps.len() - max) {
        if let Some(j) = join.get_mut(*i) {
            *j = true;
        }
    }
    let mut out: Vec<GapPart> = Vec::with_capacity(max);
    let mut joining = false;
    for (g, joined) in gaps.iter().zip(&join) {
        match out.last_mut() {
            Some(last) if joining => {
                last.to = g.to;
                if g.cause.priority() > last.cause.priority() {
                    last.cause = g.cause;
                }
            }
            _ => out.push(*g),
        }
        joining = *joined;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Provider details reach the wire redacted, escaped and within 256 bytes.
    #[test]
    fn status_details_are_redacted_and_sanitized() {
        let r = Redaction::new(Some(Path::new(r"D:\PerfyData\run")), &[]);
        let long = format!(
            "device \u{1b}[2J{} at D:\\PerfyData\\run\\x",
            "y".repeat(400)
        );
        let s = wire_status(
            &SourceStatus::Unavailable {
                reason: perfy_model::status::ReasonCode::NotPresent,
                detail: long,
            },
            &r,
        );
        let SourceStatus::Unavailable { detail, .. } = s else {
            panic!("{s:?}");
        };
        assert!(detail.len() <= MAX_DETAIL, "{detail}");
        assert!(detail.starts_with("device \\u{1b}[2Jyyy"), "{detail}");
        assert!(detail.ends_with('\u{2026}'), "{detail}");
        let short = wire_status(
            &SourceStatus::Degraded {
                reason: perfy_model::status::ReasonCode::NotPresent,
                detail: r"C:\Users\someone\x.dll: D:\PerfyData\run\perfy.db".to_owned(),
            },
            &r,
        );
        assert_eq!(
            short.to_string(),
            SourceStatus::Degraded {
                reason: perfy_model::status::ReasonCode::NotPresent,
                detail: r"%USERPROFILE%\x.dll: <data>\perfy.db".to_owned(),
            }
            .to_string()
        );
    }

    /// Review 632-text-1 (BC-3945): the refusal of a store whose planner statistics the service keeps (the file
    /// damaged) reaches the window with its steps whole: the service's prefix, its redaction of the data folder and its
    /// 256-byte cap (`Session::error`), then the client's prefix ("the service cannot answer now: ") and the window's
    /// 256-byte cap (`SourceError::new`). The steps came after the check's message, which the window's text ended
    /// inside, so no reader saw who acts or what to do.
    #[test]
    fn the_kept_statistics_refusal_reaches_the_window_with_its_steps() {
        let data = Path::new(r"C:\ProgramData\Perfy\data");
        let refused =
            perfy_store::view::ViewError::Db(perfy_store::db::DbError::DamagedStatistics {
                table: "sqlite_stat1",
                check: "*** in database main ***\nmax rootpage (86) disagrees with header (43) "
                    .repeat(4)
                    .chars()
                    .take(perfy_store::db::CHECK_MESSAGE_MAX)
                    .collect(),
            });
        let (code, detail) = unavailable(&data.join("perfy.db"), refused);
        let sent = sanitize::redacted(&detail, &Redaction::new(Some(data), &[]), MAX_DETAIL);
        let client = perfy_ipc::client::ClientError::Server(perfy_wire::ui::ErrorReply {
            req_id: Some(1),
            code,
            detail: sent,
        });
        let shown = sanitize::text(&client.to_string(), sanitize::MAX_DETAIL);
        assert!(
            shown.starts_with(
                "the service cannot answer now: the store <data>\\perfy.db cannot be read: in a terminal opened as \
                 administrator (not File Explorer), stop Perfy, move perfy.db, perfy.db-wal and perfy.db-shm out of its \
                 folder, copy any backup in as perfy.db, start Perfy"
            ),
            "{shown}"
        );
    }

    fn row(pid: u64) -> perfy_model::process::ProcessRow {
        perfy_model::process::ProcessRow {
            pid,
            create_time: 7,
            parent_pid: 4,
            image: Arc::from("game.exe"),
            cpu_time: Some(10),
            working_set: 1,
            private_bytes: 2,
            io_read_bytes: None,
            io_write_bytes: None,
            threads: 3,
            max_thread_busy: Some(0.5),
            busiest_thread_id: None,
            saturated_threads: 0,
            session: Some(1),
            in_run: false,
            run_render: false,
            gpu: None,
        }
    }

    /// UIR-39: the reply fits the wire's rules whatever the provider gave: a long image name is cut at a character
    /// boundary, values the wire refuses are left out, and the session is never sent.
    #[test]
    fn process_rows_are_made_to_fit_the_wire() {
        let ring = super::super::ring::LiveRing::default();
        let mut long = row(1);
        long.image = Arc::from(format!("{}.exe", "é".repeat(200)).as_str());
        long.cpu_time = Some(-5);
        long.max_thread_busy = Some(f64::NAN);
        long.gpu = Some(perfy_model::process::GpuUse {
            util_3d: f64::INFINITY,
            util_compute: 0.0,
            util_video_codec: 0.0,
        });
        let tick = |secs: i64, rows: Vec<perfy_model::process::ProcessRow>| {
            perfy_model::process::ProcessSection {
                group: perfy_model::frame::GroupId(3),
                tick: perfy_model::time::Timestamp::from_secs(secs),
                activity: perfy_model::process::Activity::Active,
                data: perfy_model::process::ProcessTick {
                    rows,
                    other: perfy_model::process::OtherBucket {
                        processes: 300,
                        cpu_time: -1,
                        ..Default::default()
                    },
                    foreground: Some((2, 7)),
                },
            }
        };
        ring.set_processes(tick(10, vec![row(2)]));
        assert!(processes(&ring).is_none(), "one tick");
        ring.set_processes(tick(11, vec![long, row(2)]));
        let snapshot = processes(&ring).expect("rows");
        assert_eq!(snapshot.interval_us, 1_000_000);
        let first = &snapshot.data.rows[0];
        assert!(first.image.len() <= MAX_IMAGE && first.image.ends_with('é'));
        assert_eq!(
            (
                first.cpu_time,
                first.max_thread_busy,
                first.gpu,
                first.session
            ),
            (None, None, None, None)
        );
        assert_eq!(snapshot.data.other.cpu_time, 0);
        assert_eq!(snapshot.data.foreground, Some((2, 7)));
        let reply = perfy_wire::ui::ServerMessage::Reply {
            req_id: 1,
            reply: perfy_wire::ui::Reply::Processes(Some(snapshot)),
        };
        reply.to_payload().expect("the reply encodes");
    }

    #[test]
    fn health_without_a_store_has_no_page_counts_but_the_counters() {
        let host = super::super::HostView {
            state: ServiceState::Running,
            providers: Vec::new(),
            config_error: false,
            last_stage_commit: None,
            analytics: Some(perfy_wire::health::AnalyticsCounters {
                queued: 5,
                dropped: 1,
                written: 4,
                errors: 0,
                foreground_refused: 2,
                targets_refused: 3,
            }),
            frame_timing: None,
            disk_full: true,
            store_error: false,
        };
        let h = health(
            Path::new(
                r"Z:
o\such\perfy.db",
            ),
            &host,
        );
        assert_eq!(h.pages, None);
        assert_eq!(
            h.analytics
                .map(|a| (a.foreground_refused, a.targets_refused)),
            Some((2, 3))
        );
        assert!(h.disk_full);
    }

    #[test]
    fn values_become_finite_f32() {
        assert_eq!(f32_of(1e300), f32::MAX);
        assert_eq!(f32_of(-1e300), f32::MIN);
        assert_eq!(f32_of(0.5), 0.5);
    }

    fn part(from: i64, to: i64, cause: GapCause) -> GapPart {
        GapPart {
            from: perfy_model::time::Timestamp::from_secs(from),
            to: perfy_model::time::Timestamp::from_secs(to),
            cause,
        }
    }

    fn gap(from: i64, to: i64) -> GapPart {
        part(from, to, GapCause::Unknown)
    }

    /// Item 311: over the cap, the parts of one gap (they touch) are joined before any stretch of data, with the
    /// highest-priority cause of the parts joined: a sleep inside no data names the joined gap.
    #[test]
    fn the_parts_of_a_gap_are_joined_first_over_the_cap() {
        use GapCause::{RecordingStopped, Suspend, Unknown};
        let parts = [
            part(0, 5, Unknown),
            part(5, 8, Suspend),
            part(8, 10, Unknown),
            part(20, 30, RecordingStopped),
            part(32, 40, Unknown),
        ];
        assert_eq!(merge_gaps(&parts, 5), parts.to_vec());
        assert_eq!(
            merge_gaps(&parts, 4),
            [
                part(0, 8, Suspend),
                part(8, 10, Unknown),
                part(20, 30, RecordingStopped),
                part(32, 40, Unknown)
            ]
        );
        assert_eq!(
            merge_gaps(&parts, 3),
            [
                part(0, 10, Suspend),
                part(20, 30, RecordingStopped),
                part(32, 40, Unknown)
            ]
        );
        assert_eq!(
            merge_gaps(&parts, 2),
            [part(0, 10, Suspend), part(20, 40, RecordingStopped)]
        );
    }

    /// H3-06 (BC-1054): over the cap, the gaps around the shortest stretches of data are joined; within the cap
    /// nothing changes.
    #[test]
    fn gaps_over_the_cap_are_joined_across_the_shortest_stretches_of_data() {
        // Data stretches between the gaps: 10 s, 2 s, 5 s.
        let gaps = [gap(0, 5), gap(15, 20), gap(22, 30), gap(35, 40)];
        assert_eq!(merge_gaps(&gaps, 4), gaps.to_vec());
        assert_eq!(
            merge_gaps(&gaps, 3),
            vec![gap(0, 5), gap(15, 30), gap(35, 40)]
        );
        assert_eq!(merge_gaps(&gaps, 2), vec![gap(0, 5), gap(15, 40)]);
        assert_eq!(merge_gaps(&gaps, 1), vec![gap(0, 40)]);
        assert_eq!(merge_gaps(&gaps, 0), Vec::new());
    }

    /// H3-06, item 311: 5000 gaps and parts of gaps (a third of them touch the one before) with random stretches and
    /// causes become at most the cap, in order, without overlap; every original lies inside one of them, which has
    /// the highest-priority cause of those inside it (seeded, `perfy_testkit::check`).
    #[test]
    fn merged_gaps_cover_every_missing_second_within_the_cap() {
        let causes = [
            GapCause::Unknown,
            GapCause::ClockStep,
            GapCause::DiskFull,
            GapCause::Suspend,
            GapCause::RecordingStopped,
        ];
        perfy_testkit::check("merge-gaps", 16, |rng, case| {
            let mut gaps = Vec::new();
            let mut t = 0i64;
            for _ in 0..5000 {
                if !rng.chance(0.33) {
                    t += rng.range_i64(1, 100);
                }
                let end = t + rng.range_i64(1, 100);
                let cause = causes[rng.below(causes.len() as u64) as usize];
                gaps.push(part(t, end, cause));
                t = end;
            }
            let merged = merge_gaps(&gaps, MAX_GAPS);
            let ordered = merged.iter().all(|m| m.from < m.to)
                && merged.windows(2).all(|w| match w {
                    [a, b] => a.to <= b.from,
                    _ => true,
                });
            // Each original inside a merged gap, in one walk; the highest priority inside each merged gap.
            let (mut covered, mut i) = (true, 0);
            let mut highest = vec![0u8; merged.len()];
            for g in &gaps {
                while merged.get(i).is_some_and(|m| m.to < g.to) {
                    i += 1;
                }
                match (merged.get(i), highest.get_mut(i)) {
                    (Some(m), Some(h)) if m.from <= g.from && g.to <= m.to => {
                        *h = (*h).max(g.cause.priority());
                    }
                    _ => covered = false,
                }
            }
            let named = merged
                .iter()
                .zip(&highest)
                .all(|(m, h)| m.cause.priority() == *h);
            if merged.len() == MAX_GAPS && ordered && covered && named {
                Ok(())
            } else {
                Err(format!(
                    "case {case}: {} gaps, ordered {ordered}, covered {covered}, named {named}",
                    merged.len()
                ))
            }
        });
    }
}
