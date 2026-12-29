//! Item 506 (EXPORT-SHAPE, the collector part; F6 of `docs/design/review-notes/performance-hunt-2026-12-20.md`): the
//! `QuerySeries` requests of one connection read the raw tier through the decoded sealed blocks of each series' last
//! read of sealed blocks (`perfy_store::kept_blocks::DecodedBlocks`, item 260; `StoreView::query_series_kept`).
//! `perfy export` asks a day in windows of 2 h and 64 series, one request per window and group of series (item 506's
//! client part), and each request decoded the sealed blocks of its series again: a compacted day once per window that
//! reads it, 12 times per series for a day, and a 4 h block twice.
//!
//! Identity (BC-99, BC-3300): each request still reads its own snapshot, the rows of every block included; the store
//! uses a kept block only when the rows of that snapshot hold the bytes it was decoded from (the ticks blob and its
//! tick count, the chunk blob), so an answer is that of a request without kept blocks, whatever changed in between (a
//! seal, the daily job's compaction, a relabel, a row moved aside, retention). The open block is never kept.
//!
//! Bounds (V5: under 100 MB of private bytes per process, DEC-39, DEC-81 and DEC-108; `docs/dev/overhead.md` §4.5
//! and §4.7):
//! - per connection, at most [`super::Limits::kept_bytes`] of decoded blocks (the `DecodedBlocks` budget: a block past
//!   it is decoded for its read only, as before);
//! - at most [`super::Limits::kept_connections`] connection of a pipe server keeps blocks at a time; the requests of
//!   the others read as before, and each asks again at its next request. A connection whose request leaves its blocks
//!   empty (the request read only the open block or the rollup tiers) gives its place back at once;
//! - a connection drops them [`super::Limits::kept_idle`] after its last `QuerySeries` that read sealed blocks through
//!   them, and when it ends: the requests that read no sealed block (a chart that follows the live end reads the open
//!   block only) do not keep them longer. A request still running then (after its time-out, until its interrupt ends
//!   it) drops them when it ends;
//! - one request at a time reads through them: a request that starts while the connection's previous one still runs
//!   reads as before.
//!
//! So a pipe server keeps at most `kept_connections` times `kept_bytes` of decoded blocks: 16 MiB by default. Each
//! series keeps the blocks of its last read of sealed blocks, also when the connection no longer asks for it (a chart
//! taken off the page): those stay within the budget until the connection drops its blocks.
//! `QuerySeriesNotRead` (protocol 11, item 585) reads as `QuerySeries`, through the same blocks.
//! `QuerySeriesMeans`, `QuerySeriesCoverage` and `QuerySeriesCoverageNotRead` (the window's power charts) read as
//! before.

use perfy_store::kept_blocks::DecodedBlocks;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

/// Bytes of decoded blocks one connection keeps at most [P] (`Limits::kept_bytes`), set by V5 (private bytes under
/// 100 MB per process; `docs/dev/overhead.md` §4.5 and §4.7): a full-day `perfy export` of every series of a store of
/// 488 series (as many as the development PC's catalogue) took a console host without sources to a peak of 60.6 MiB
/// before item 506's collector part (the replies of 64 series and 7,200 columns) and 78.7 MiB with these blocks
/// (82.5 MB); 64 MiB on each of two connections took it to 134-138 MiB. A compacted day of those 488 series keeps
/// 67.5 MiB: within 16 MiB the blocks read first stay and the others are decoded at each window, and the export's store
/// reads took 2.97-3.03 s against 3.90-3.98 s without kept blocks (1.65 s with 64 MiB, release builds).
pub const KEPT_BYTES: usize = 16 << 20;
/// How long a connection keeps them after its last `QuerySeries` that read sealed blocks through them [P]
/// (`Limits::kept_idle`): `perfy export` asks its next window once it has written the rows of the previous one (139 MB
/// of CSV for 2 h of the 488 series of the store of `docs/dev/overhead.md` §4.5), so its blocks stay kept for a reader
/// of its output that takes at least 2.3 MB/s. The window's History charts ask again every sixtieth of their range
/// (every 15 s for the default 15 minutes, every minute for one hour); their requests that read only the open block
/// keep nothing and do not extend this time.
pub const KEPT_IDLE: Duration = Duration::from_secs(60);
/// Connections of a pipe server that keep decoded blocks at a time [P] (`Limits::kept_connections`): one, so that the
/// pipe server keeps at most [`KEPT_BYTES`] (V5); a second export, or the window's History charts while an export
/// keeps blocks, read as before.
pub const KEPT_CONNECTIONS: usize = 1;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The connections of a pipe server that hold decoded blocks now (see the module documentation).
#[derive(Debug, Default)]
pub struct Holders {
    held: Mutex<usize>,
    /// Requests that read through decoded blocks (a test seam).
    #[cfg(test)]
    lent: std::sync::atomic::AtomicUsize,
    /// The ticks and chunk blobs those requests decoded (a test seam).
    #[cfg(test)]
    decodes: std::sync::atomic::AtomicU64,
}

impl Holders {
    /// The connections (and the requests still running for a connection that dropped its blocks) that hold decoded
    /// blocks now (a test seam).
    #[cfg(test)]
    pub fn count(&self) -> usize {
        *lock(&self.held)
    }

    /// The requests that read through decoded blocks so far (a test seam).
    #[cfg(test)]
    pub fn lent(&self) -> usize {
        self.lent.load(Ordering::SeqCst)
    }

    /// The blobs decoded by the requests that read through decoded blocks so far (a test seam).
    #[cfg(test)]
    pub fn decodes(&self) -> u64 {
        self.decodes.load(Ordering::SeqCst)
    }

    /// New decoded blocks of at most `bytes`, counted until they are dropped, or `None` while `max` connections hold
    /// some.
    fn hold(self: &Arc<Self>, max: usize, bytes: usize) -> Option<Arc<Held>> {
        let mut held = lock(&self.held);
        if *held >= max {
            return None;
        }
        *held = held.saturating_add(1);
        Some(Arc::new(Held {
            holders: Arc::clone(self),
            budget: bytes,
            blocks: Mutex::new(DecodedBlocks::new(bytes)),
            read_sealed: AtomicBool::new(false),
        }))
    }
}

/// The decoded blocks of one connection, shared with its request while it runs.
pub struct Held {
    holders: Arc<Holders>,
    budget: usize,
    blocks: Mutex<DecodedBlocks>,
    /// Set by a request that read sealed blocks through them; taken by the connection once the request is answered.
    read_sealed: AtomicBool,
}

impl Held {
    /// Runs `read` with the blocks, or without them (`None`) while another request of the connection reads through
    /// them. Blocks left by a request that panicked while it read through them are emptied first: their accounting
    /// may count columns the panic dropped.
    pub fn read<T>(&self, read: impl FnOnce(Option<&mut DecodedBlocks>) -> T) -> T {
        let mut blocks = match self.blocks.try_lock() {
            Ok(blocks) => blocks,
            Err(TryLockError::WouldBlock) => return read(None),
            Err(TryLockError::Poisoned(poisoned)) => {
                let mut blocks = poisoned.into_inner();
                *blocks = DecodedBlocks::new(self.budget);
                self.blocks.clear_poison();
                blocks
            }
        };
        #[cfg(test)]
        self.holders.lent.fetch_add(1, Ordering::SeqCst);
        #[cfg(test)]
        let decodes = blocks.decodes();
        let blocks_read = blocks.blocks_read();
        let answer = read(Some(&mut blocks));
        if blocks.blocks_read() != blocks_read {
            self.read_sealed.store(true, Ordering::SeqCst);
        }
        #[cfg(test)]
        self.holders
            .decodes
            .fetch_add(blocks.decodes().saturating_sub(decodes), Ordering::SeqCst);
        answer
    }

    /// Whether the blocks hold nothing: no byte kept and no request reading through them. Blocks left by a panic
    /// count as empty (the next read would empty them).
    fn is_empty(&self) -> bool {
        match self.blocks.try_lock() {
            Ok(blocks) => blocks.bytes() == 0,
            Err(TryLockError::Poisoned(_)) => true,
            Err(TryLockError::WouldBlock) => false,
        }
    }

    /// The bytes kept now, 0 while a request reads through them (a test seam).
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.blocks.try_lock().map_or(0, |b| b.bytes())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut held = lock(&self.holders.held);
        *held = held.saturating_sub(1);
    }
}

/// A connection's handle on its decoded blocks (see the module documentation).
#[derive(Default)]
pub struct ConnectionKept {
    held: Option<Arc<Held>>,
    /// When the blocks were taken, or when the last `QuerySeries` that read sealed blocks through them was answered.
    used: Option<Instant>,
}

impl ConnectionKept {
    /// The blocks a `QuerySeries` received at `now` reads through: the connection's, or new ones of at most `bytes`
    /// when fewer than `max` connections of `holders` hold some; `None` otherwise.
    pub fn for_request(
        &mut self,
        holders: &Arc<Holders>,
        (max, bytes): (usize, usize),
        now: Instant,
    ) -> Option<Arc<Held>> {
        if self.held.is_none() {
            self.held = holders.hold(max, bytes);
            self.used = self.held.as_ref().map(|_| now);
        }
        self.held.clone()
    }

    /// After a `QuerySeries` was answered (or timed out) at `now`: blocks it read sealed blocks through are kept from
    /// `now` on; blocks that hold nothing (it read only the open block or the rollup tiers, or a panic left them) are
    /// dropped, and their place is free for another connection.
    pub fn after_request(&mut self, now: Instant) {
        let Some(held) = &self.held else {
            return;
        };
        if held.read_sealed.swap(false, Ordering::SeqCst) {
            self.used = Some(now);
        }
        if held.is_empty() {
            self.drop_blocks();
        }
    }

    /// When the connection drops its blocks, `idle` after its last `QuerySeries` that read sealed blocks through them
    /// (or after it took them); `None` while it holds none.
    pub fn expiry(&self, idle: Duration) -> Option<Instant> {
        self.held.as_ref()?;
        self.used?.checked_add(idle)
    }

    /// Drops the blocks at `now` once `idle` has passed since the last `QuerySeries` that read sealed blocks through
    /// them.
    pub fn expire(&mut self, now: Instant, idle: Duration) {
        if self.expiry(idle).is_some_and(|at| now >= at) {
            self.drop_blocks();
        }
    }

    fn drop_blocks(&mut self) {
        self.held = None;
        self.used = None;
    }
}

#[cfg(test)]
#[path = "kept_reads_tests.rs"]
mod tests;
