//! One collection of `\GPU Engine(*)\Utilization Percentage` per tick for every reader of the process
//! (item 259, finding P-F08; docs/design/sensors.md sections 4.2 and 5.2).
//!
//! The GPU provider ([`super::gpu`]) and the process provider ([`super::process_gpu`]) both need this counter,
//! each second, and each kept a PDH query of its own: the `GPU Engine` object (470 to 900 instances on the
//! development PC) was collected and its array read twice per tick. They now read through an [`EngineReader`] of
//! one [`EngineShare`]: the first reader of a tick collects, the other one takes the same instances.
//!
//! - A reader never takes a collection twice, and takes another reader's collection only while it is younger than
//!   [`REUSE`]. A reader that is alone (the other provider absent, unavailable or late) therefore collects on
//!   each of its reads, as it did with its own query, and the values of a collection are always the share of
//!   each engine's time since the collection before it.
//! - The first collection of a share has no rate yet ([`Read::Baseline`]). Each reader still drops the first
//!   collection it sees after a resume (its own `primed` flag), as before.
//! - Failure isolation (AGENTS.md §15): a failed collection is [`Read::Failed`] for the readers of that tick and
//!   the next one is tried normally. The share is locked while one reader is in PDH; a reader that finds it
//!   locked waits at most [`BUSY_WAIT`], then goes on without engine data for this tick ([`Read::Busy`]) and does
//!   not wait again while the lock stays held, so a call that hangs in PDH hangs one provider, not both. A panic
//!   inside a collection leaves the share usable (the lock's poison is cleared).
//! - A collection that hangs holds the share for as long as it hangs, and the runtime does not rebuild a provider
//!   (BC-2979): a reader that finds the same collection in progress at [`STUCK_READS`] of its reads in a row
//!   leaves that share to the thread that hangs in it (nothing waits on it or frees what it uses) and takes the
//!   pool's next share, a new query that the other readers of the pool join; the reader that hung joins it too
//!   once its call returns.
//! - The query accepts provider-free objects only (`GPU Engine` loads no Perflib provider DLL).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use perfy_win::pdh;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use std::time::{Duration, Instant};

/// The counter read per engine instance.
pub const ENGINE_PATH: &str = "\\GPU Engine(*)\\Utilization Percentage";

/// A reader takes another reader's collection only while it is younger than this: half of the 1 s period, so
/// the collection is the one of the reader's own tick and never the tick before.
pub const REUSE: Duration = Duration::from_millis(500);

/// The longest wait for a share that another thread holds (a collection takes about 1 ms).
pub const BUSY_WAIT: Duration = Duration::from_millis(50);

/// Reads in a row that find one and the same collection in progress, after which a reader leaves the share. The
/// readers read once per second, so the collection has then run for at least 2 s and [`BUSY_WAIT`]: about 2 500
/// times a normal collection (0.5 to 0.8 ms), and the hang limit of the fast lane (2 s), so its thread has been
/// judged hung by then. Short collections that happen to be in progress at a read are different collections and
/// do not count; one or two reads would leave on a single collection slowed by a loaded PC.
pub const STUCK_READS: u32 = 3;

/// The engine instances of one collection.
pub type Engines = Arc<pdh::Samples>;

/// What a reader gets from [`EngineReader::read`].
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    /// The instances of the collection: each value is the engine's busy share, in percent, over the interval
    /// since the previous collection.
    Engines(Engines),
    /// The collection is the share's first: a rate has no value yet.
    Baseline,
    /// PDH refused the collection or the array.
    Failed,
    /// Another thread holds the share (it collects for the same tick, or its call hangs).
    Busy,
}

/// Where the instances come from: PDH, or a script in tests.
pub trait EngineSource: Send {
    /// Collects the counter (`PdhCollectQueryData`).
    fn collect(&mut self) -> Result<(), perfy_win::Error>;
    /// The instances of the last collection.
    fn read(&mut self) -> Result<pdh::Samples, perfy_win::Error>;
}

struct PdhEngines {
    query: pdh::Query,
    counter: pdh::CounterId,
    /// Items and name bytes of the last read, the capacity of the next one (P-F16: two allocations per read
    /// instead of one per instance).
    sizes: (usize, usize),
}

impl PdhEngines {
    fn open() -> Result<PdhEngines, perfy_win::Error> {
        let mut query = pdh::Query::open_without_provider_dlls()?;
        let counter = query.add_english(ENGINE_PATH)?;
        Ok(PdhEngines {
            query,
            counter,
            sizes: (0, 0),
        })
    }
}

impl EngineSource for PdhEngines {
    fn collect(&mut self) -> Result<(), perfy_win::Error> {
        self.query.collect()
    }

    fn read(&mut self) -> Result<pdh::Samples, perfy_win::Error> {
        let (items, names) = self.sizes;
        let mut out = pdh::Samples::with_capacity(items, names);
        self.query.read_array_into(self.counter, &mut out)?;
        self.sizes = out.sizes();
        Ok(out)
    }
}

struct State {
    source: Box<dyn EngineSource>,
    /// Collections tried so far; the number of the one in `last`.
    seq: u64,
    /// The last collection, with the time it was made.
    last: Option<(Instant, Read)>,
    /// A collection succeeded before: the next one has a rate.
    collected: bool,
    /// Collections started so far (also those that panicked); never 0 once one started.
    started: u64,
}

impl State {
    fn collect(&mut self) -> Read {
        if self.source.collect().is_err() {
            return Read::Failed;
        }
        if !std::mem::replace(&mut self.collected, true) {
            return Read::Baseline;
        }
        match self.source.read() {
            Ok(items) => Read::Engines(Arc::new(items)),
            Err(_) => Read::Failed,
        }
    }
}

/// The collections of one `GPU Engine` query, shared by its readers.
pub struct EngineShare {
    state: Mutex<State>,
    /// The number of the collection in progress (never 0), or 0: read without the lock by a reader that finds
    /// the share held, to tell a collection that hangs from several short ones.
    collecting: AtomicU64,
}

/// Opens the source of a new share.
type Open = dyn Fn() -> Result<Box<dyn EngineSource>, perfy_win::Error> + Sync;

/// Where the readers of one process find their share, and how a new one is opened.
struct Pool {
    /// The pool's share; dropped with the last of its readers.
    current: Mutex<Weak<EngineShare>>,
    open: &'static Open,
}

fn open_pdh() -> Result<Box<dyn EngineSource>, perfy_win::Error> {
    Ok(Box::new(PdhEngines::open()?))
}

/// The pool of the readers made by [`EngineReader::shared`].
static SHARED: Pool = Pool {
    current: Mutex::new(Weak::new()),
    open: &open_pdh,
};

impl Pool {
    /// The pool's slot; without `wait`, `None` while another thread holds it (it opens a query, which may hang).
    fn slot(&self, wait: bool) -> Option<MutexGuard<'_, Weak<EngineShare>>> {
        if wait {
            return Some(self.current.lock().unwrap_or_else(PoisonError::into_inner));
        }
        match self.current.try_lock() {
            Ok(slot) => Some(slot),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// The pool's share; a new one when none is live or when the live one is `stuck`. Another reader that left
    /// the same stuck share before finds the new one here, so the readers stay on one share. Without `wait`, an
    /// error at once while another thread opens a share.
    fn share(
        &self,
        stuck: Option<&Arc<EngineShare>>,
        wait: bool,
    ) -> Result<Arc<EngineShare>, perfy_win::Error> {
        const HELD: perfy_win::Error = perfy_win::Error::Timeout {
            api: "GPU Engine share",
        };
        let mut current = self.slot(wait).ok_or(HELD)?;
        if let Some(share) = current.upgrade()
            && !stuck.is_some_and(|s| Arc::ptr_eq(s, &share))
        {
            return Ok(share);
        }
        let share = EngineShare::new((self.open)()?);
        *current = Arc::downgrade(&share);
        Ok(share)
    }

    /// The pool's share, if one is live and no other thread holds the slot (a read never waits for it).
    fn live(&self) -> Option<Arc<EngineShare>> {
        self.slot(false)?.upgrade()
    }
}

impl EngineShare {
    fn new(source: Box<dyn EngineSource>) -> Arc<EngineShare> {
        Arc::new(EngineShare {
            state: Mutex::new(State {
                source,
                seq: 0,
                last: None,
                collected: false,
                started: 0,
            }),
            collecting: AtomicU64::new(0),
        })
    }

    /// The state, or `None` when another thread still holds it after [`BUSY_WAIT`] (at once when `patient` is
    /// false). A poisoned lock (a panic inside a collection) is taken as it is: the state stays consistent,
    /// since a collection changes it only once it has returned.
    fn lock(&self, patient: bool) -> Option<MutexGuard<'_, State>> {
        let start = Instant::now();
        loop {
            match self.state.try_lock() {
                Ok(state) => return Some(state),
                Err(TryLockError::Poisoned(poisoned)) => {
                    self.state.clear_poison();
                    return Some(poisoned.into_inner());
                }
                Err(TryLockError::WouldBlock) => {}
            }
            if !patient || start.elapsed() >= BUSY_WAIT {
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// One reader of an [`EngineShare`]: a provider holds one.
pub struct EngineReader {
    share: Arc<EngineShare>,
    /// The pool the share comes from; `None`: a share of its own, never left.
    pool: Option<&'static Pool>,
    /// The number of the last collection this reader took.
    seen: u64,
    /// The last read found the share held by another thread: the next one does not wait for it.
    was_busy: bool,
    /// The collection in progress at this reader's last reads that found the share held, and how many in a row.
    stuck: (u64, u32),
}

impl EngineReader {
    /// A reader of the process's share, which is opened when no reader holds it yet. An error when PDH does not
    /// accept the counter.
    pub fn shared() -> Result<EngineReader, perfy_win::Error> {
        EngineReader::of_pool(&SHARED)
    }

    fn of_pool(pool: &'static Pool) -> Result<EngineReader, perfy_win::Error> {
        Ok(EngineReader {
            pool: Some(pool),
            ..EngineReader::of(pool.share(None, true)?)
        })
    }

    /// A reader with a share of its own: it always collects (measurements that compare readers, and tests).
    pub fn private() -> Result<EngineReader, perfy_win::Error> {
        Ok(EngineReader::of(EngineShare::new(Box::new(
            PdhEngines::open()?,
        ))))
    }

    fn of(share: Arc<EngineShare>) -> EngineReader {
        EngineReader {
            share,
            pool: None,
            seen: 0,
            was_busy: false,
            stuck: (0, 0),
        }
    }

    /// Takes `share` in place of the one read so far.
    fn take(&mut self, share: Arc<EngineShare>) {
        self.share = share;
        self.seen = 0;
        self.was_busy = false;
        self.stuck = (0, 0);
    }

    /// After a read that found the share held: whether the same collection has been in progress at
    /// [`STUCK_READS`] reads in a row.
    fn held_by_a_hang(&mut self) -> bool {
        let collecting = self.share.collecting.load(Ordering::Acquire);
        self.stuck = match self.stuck {
            (seen, n) if collecting != 0 && seen == collecting => (seen, n.saturating_add(1)),
            _ => (collecting, u32::from(collecting != 0)),
        };
        self.stuck.1 >= STUCK_READS
    }

    /// The engine instances for this reader's tick: another reader's collection of the same tick, or a new one.
    pub fn read(&mut self) -> Read {
        self.read_at(Instant::now())
    }

    fn read_at(&mut self, now: Instant) -> Read {
        // A reader that left a stuck share, or that hung in it itself, joins the share the pool holds now.
        if let Some(live) = self.pool.and_then(Pool::live)
            && !Arc::ptr_eq(&live, &self.share)
        {
            self.take(live);
        }
        let Some(mut state) = self.share.lock(!self.was_busy) else {
            self.was_busy = true;
            // The share stays with the thread that hangs in it; the next read is made on the pool's next share.
            // When it cannot be opened, the reader stays and tries again at its next read.
            if self.held_by_a_hang()
                && let Some(pool) = self.pool
                && let Ok(next) = pool.share(Some(&self.share), false)
            {
                self.take(next);
            }
            return Read::Busy;
        };
        self.was_busy = false;
        self.stuck = (0, 0);
        // Not in progress (a collection that panicked left its number).
        self.share.collecting.store(0, Ordering::Release);
        if state.seq != self.seen
            && let Some((at, read)) = &state.last
            && now.saturating_duration_since(*at) <= REUSE
        {
            self.seen = state.seq;
            return read.clone();
        }
        // Counted apart from `seq`, which a collection that panics leaves as it was.
        state.started = state.started.wrapping_add(1).max(1);
        self.share
            .collecting
            .store(state.started, Ordering::Release);
        let read = state.collect();
        self.share.collecting.store(0, Ordering::Release);
        state.seq = state.seq.wrapping_add(1);
        state.last = Some((now, read.clone()));
        self.seen = state.seq;
        read
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    /// What a scripted collection does.
    #[derive(Clone, Copy, PartialEq)]
    enum Step {
        Ok,
        FailCollect,
        FailRead,
        Panic,
    }

    /// A source whose collections are counted and follow `steps` in turn (the last one repeats); with `gate`,
    /// each collection waits for one message before it returns.
    struct Scripted {
        collections: Arc<AtomicUsize>,
        steps: Vec<Step>,
        entered: Option<mpsc::Sender<()>>,
        gate: Option<mpsc::Receiver<()>>,
    }

    impl Scripted {
        fn step(&self) -> Step {
            let n = self.collections.load(Ordering::SeqCst);
            *self
                .steps
                .get(n.saturating_sub(1))
                .or(self.steps.last())
                .unwrap_or(&Step::Ok)
        }
    }

    impl EngineSource for Scripted {
        #[allow(clippy::panic)]
        fn collect(&mut self) -> Result<(), perfy_win::Error> {
            self.collections.fetch_add(1, Ordering::SeqCst);
            if let Some(entered) = &self.entered {
                let _ = entered.send(());
            }
            if let Some(gate) = &self.gate {
                let _ = gate.recv();
            }
            match self.step() {
                Step::FailCollect => Err(perfy_win::Error::Timeout { api: "collect" }),
                Step::Panic => panic!("injected fault: collect"),
                Step::Ok | Step::FailRead => Ok(()),
            }
        }

        fn read(&mut self) -> Result<pdh::Samples, perfy_win::Error> {
            if self.step() == Step::FailRead {
                return Err(perfy_win::Error::Timeout { api: "read" });
            }
            // The number of the collection, so that a test tells collections apart.
            let mut items = pdh::Samples::new();
            items.push(
                "pid_1_luid_0x00000000_0x00000001_phys_0_eng_0_engtype_3D",
                self.collections.load(Ordering::SeqCst) as f64,
                0,
            );
            Ok(items)
        }
    }

    /// Two readers of one share over a scripted source, and the count of its collections.
    fn pair(steps: &[Step]) -> (EngineReader, EngineReader, Arc<AtomicUsize>) {
        let collections = Arc::new(AtomicUsize::new(0));
        let share = EngineShare::new(Box::new(Scripted {
            collections: Arc::clone(&collections),
            steps: steps.to_vec(),
            entered: None,
            gate: None,
        }));
        (
            EngineReader::of(Arc::clone(&share)),
            EngineReader::of(share),
            collections,
        )
    }

    fn value(read: &Read) -> Option<f64> {
        match read {
            Read::Engines(items) => items.first().map(|i| i.value),
            _ => None,
        }
    }

    const TICK: Duration = Duration::from_secs(1);

    #[test]
    fn the_second_reader_of_a_tick_takes_the_collection_of_the_first() {
        let (mut a, mut b, collections) = pair(&[Step::Ok]);
        let t0 = Instant::now();
        a.read_at(t0);
        b.read_at(t0);
        let t1 = t0 + TICK;
        let first = a.read_at(t1);
        let second = b.read_at(t1 + Duration::from_millis(6));
        assert_eq!(collections.load(Ordering::SeqCst), 2, "one per tick");
        assert_eq!((value(&first), value(&second)), (Some(2.0), Some(2.0)));
    }

    #[test]
    fn either_reader_may_come_first() {
        let (mut a, mut b, collections) = pair(&[Step::Ok]);
        let t0 = Instant::now();
        a.read_at(t0);
        b.read_at(t0);
        b.read_at(t0 + TICK);
        a.read_at(t0 + TICK);
        a.read_at(t0 + 2 * TICK);
        b.read_at(t0 + 2 * TICK);
        assert_eq!(collections.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn the_first_collection_of_a_share_is_a_baseline_for_both_readers() {
        let (mut a, mut b, collections) = pair(&[Step::Ok]);
        let t0 = Instant::now();
        assert_eq!(
            (a.read_at(t0), b.read_at(t0)),
            (Read::Baseline, Read::Baseline)
        );
        assert_eq!(collections.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_reader_that_is_alone_collects_at_each_read() {
        // Also with the same instant twice (tests and measurements call a provider in a loop).
        let (mut a, _b, collections) = pair(&[Step::Ok]);
        let t0 = Instant::now();
        let reads = [a.read_at(t0), a.read_at(t0), a.read_at(t0 + TICK)];
        assert_eq!(collections.load(Ordering::SeqCst), 3);
        assert_eq!(
            reads.iter().map(value).collect::<Vec<_>>(),
            [None, Some(2.0), Some(3.0)]
        );
    }

    #[test]
    fn a_collection_of_an_earlier_tick_is_not_taken() {
        // b missed a tick: it finds a's collection of that tick, older than the reuse time, and collects.
        let (mut a, mut b, collections) = pair(&[Step::Ok]);
        let t0 = Instant::now();
        a.read_at(t0);
        b.read_at(t0);
        a.read_at(t0 + TICK);
        let late = b.read_at(t0 + 2 * TICK);
        assert_eq!(collections.load(Ordering::SeqCst), 3);
        assert_eq!(value(&late), Some(3.0), "its own collection");
    }

    #[test]
    fn a_collection_is_taken_up_to_the_reuse_time_and_not_after() {
        let (mut a, mut b, collections) = pair(&[Step::Ok]);
        let t0 = Instant::now();
        a.read_at(t0);
        b.read_at(t0);
        a.read_at(t0 + TICK);
        b.read_at(t0 + TICK + REUSE);
        assert_eq!(collections.load(Ordering::SeqCst), 2, "at the reuse time");
        a.read_at(t0 + 2 * TICK);
        b.read_at(t0 + 2 * TICK + REUSE + Duration::from_millis(1));
        assert_eq!(collections.load(Ordering::SeqCst), 4, "after it");
    }

    #[test]
    fn a_failed_collection_fails_the_readers_of_its_tick_only() {
        let (mut a, mut b, collections) = pair(&[Step::Ok, Step::FailCollect, Step::Ok]);
        let t0 = Instant::now();
        a.read_at(t0);
        b.read_at(t0);
        let failed = (a.read_at(t0 + TICK), b.read_at(t0 + TICK));
        assert_eq!(failed, (Read::Failed, Read::Failed));
        assert_eq!(
            collections.load(Ordering::SeqCst),
            2,
            "not tried twice in a tick"
        );
        let next = (a.read_at(t0 + 2 * TICK), b.read_at(t0 + 2 * TICK));
        assert_eq!((value(&next.0), value(&next.1)), (Some(3.0), Some(3.0)));
    }

    #[test]
    fn an_array_that_cannot_be_read_fails_the_tick() {
        let (mut a, _b, _) = pair(&[Step::Ok, Step::FailRead, Step::Ok]);
        let t0 = Instant::now();
        a.read_at(t0);
        assert_eq!(a.read_at(t0 + TICK), Read::Failed);
        assert_eq!(value(&a.read_at(t0 + 2 * TICK)), Some(3.0));
    }

    #[test]
    fn a_panic_inside_a_collection_leaves_the_share_to_the_other_reader() {
        let (mut a, mut b, _) = pair(&[Step::Ok, Step::Panic, Step::Ok]);
        let t0 = Instant::now();
        a.read_at(t0);
        b.read_at(t0);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            a.read_at(t0 + TICK);
        }));
        assert!(panicked.is_err());
        assert_eq!(value(&b.read_at(t0 + TICK)), Some(3.0), "b collects itself");
        assert_eq!(
            value(&a.read_at(t0 + 2 * TICK)),
            Some(4.0),
            "and a works again"
        );
    }

    #[test]
    fn a_reader_does_not_wait_for_a_collection_that_hangs() {
        let collections = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let share = EngineShare::new(Box::new(Scripted {
            collections: Arc::clone(&collections),
            steps: vec![Step::Ok],
            entered: Some(entered_tx),
            gate: Some(gate),
        }));
        let mut hung = EngineReader::of(Arc::clone(&share));
        let mut other = EngineReader::of(share);
        let hanging = std::thread::spawn(move || hung.read());
        entered
            .recv_timeout(Duration::from_secs(20))
            .expect("the collection started");
        let start = Instant::now();
        assert_eq!(other.read(), Read::Busy);
        let first = start.elapsed();
        assert!(first >= BUSY_WAIT, "it waited once: {first:?}");
        let start = Instant::now();
        assert_eq!(other.read(), Read::Busy);
        assert!(
            start.elapsed() < BUSY_WAIT,
            "and not again while the share stays held: {:?}",
            start.elapsed()
        );
        release.send(()).expect("release");
        assert_eq!(hanging.join().expect("join"), Read::Baseline);
        // The share is free again: the other reader takes the collection just made.
        assert_eq!(other.read(), Read::Baseline);
        assert_eq!(collections.load(Ordering::SeqCst), 1);
    }

    /// A pool whose first share collects from `first` and every later one from a plain scripted source counting
    /// into `collections`, and the count of the shares it opened.
    fn pool(first: Scripted, collections: Arc<AtomicUsize>) -> (&'static Pool, Arc<AtomicUsize>) {
        let opened = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&opened);
        let first = Mutex::new(Some(first));
        let open: &'static Open = Box::leak(Box::new(
            move || -> Result<Box<dyn EngineSource>, perfy_win::Error> {
                count.fetch_add(1, Ordering::SeqCst);
                let next = first.lock().unwrap().take().unwrap_or_else(|| Scripted {
                    collections: Arc::clone(&collections),
                    steps: vec![Step::Ok],
                    entered: None,
                    gate: None,
                });
                Ok(Box::new(next))
            },
        ));
        let pool = Box::leak(Box::new(Pool {
            current: Mutex::new(Weak::new()),
            open,
        }));
        (pool, opened)
    }

    /// Fault battery, "hang" (BC-2979): a collection that hangs on another thread holds its share for good; the
    /// other reader leaves it after [`STUCK_READS`] reads, gets engine data again from a new query of the pool,
    /// which a reader made later joins, and the reader that hung joins it once its call returns.
    #[test]
    fn a_reader_leaves_a_share_whose_collection_hangs_and_reads_again() {
        let collections = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let hanging = Scripted {
            collections: Arc::clone(&collections),
            steps: vec![Step::Ok],
            entered: Some(entered_tx),
            gate: Some(gate),
        };
        let (pool, opened) = pool(hanging, Arc::clone(&collections));
        let mut hung = EngineReader::of_pool(pool).unwrap();
        let mut other = EngineReader::of_pool(pool).unwrap();
        let stuck = Arc::clone(&hung.share);
        let thread = std::thread::spawn(move || {
            let read = hung.read();
            (read, hung)
        });
        entered
            .recv_timeout(Duration::from_secs(20))
            .expect("the collection started");
        let busy: Vec<Read> = (0..STUCK_READS).map(|_| other.read()).collect();
        assert!(busy.iter().all(|r| *r == Read::Busy), "{busy:?}");
        assert_eq!(other.read(), Read::Baseline, "a new query");
        assert!(
            matches!(other.read(), Read::Engines(_)),
            "engine data again"
        );
        assert!(!Arc::ptr_eq(&other.share, &stuck));
        assert_eq!(opened.load(Ordering::SeqCst), 2, "one new share");
        let late = EngineReader::of_pool(pool).unwrap();
        assert!(
            Arc::ptr_eq(&late.share, &other.share),
            "a later reader joins the new share"
        );
        release.send(()).expect("release");
        let (first, mut hung) = thread.join().expect("join");
        assert_eq!(
            first,
            Read::Baseline,
            "the hung call returns its collection"
        );
        hung.read();
        assert!(
            Arc::ptr_eq(&hung.share, &other.share),
            "the reader that hung joins the new share"
        );
        assert_eq!(opened.load(Ordering::SeqCst), 2);
    }

    /// Short collections that are in progress at a reader's reads in a row are different collections: the reader
    /// stays on the share.
    #[test]
    fn different_collections_in_progress_at_reads_in_a_row_keep_the_reader_on_its_share() {
        let collections = Arc::new(AtomicUsize::new(0));
        let plain = Scripted {
            collections: Arc::clone(&collections),
            steps: vec![Step::Ok],
            entered: None,
            gate: None,
        };
        let (pool, opened) = pool(plain, collections);
        let mut reader = EngineReader::of_pool(pool).unwrap();
        let share = Arc::clone(&reader.share);
        for k in 1..=u64::from(2 * STUCK_READS) {
            // The test holds the share as another reader's collection number k would.
            let _held = share.state.lock().unwrap();
            share.collecting.store(k, Ordering::SeqCst);
            assert_eq!(reader.read(), Read::Busy);
        }
        assert!(Arc::ptr_eq(&reader.share, &share));
        assert_eq!(opened.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn os_two_shared_readers_take_one_collection_of_the_counter() {
        // Valid on any Windows 11 PC: the object exists without a GPU too (no instance then), so a reader that does
        // not open fails the test (R477-F12).
        let mut a =
            EngineReader::shared().expect("the GPU Engine counters open on any Windows 11 PC");
        let mut b = EngineReader::shared().expect("the share is open");
        assert!(Arc::ptr_eq(&a.share, &b.share), "one share");
        assert_eq!((a.read(), b.read()), (Read::Baseline, Read::Baseline));
        std::thread::sleep(Duration::from_millis(300));
        match (a.read(), b.read()) {
            (Read::Engines(first), Read::Engines(second)) => {
                assert!(Arc::ptr_eq(&first, &second), "the same instances")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn os_the_share_is_closed_with_its_last_reader_and_opened_again() {
        let a = EngineReader::shared().expect("the GPU Engine counters open on any Windows 11 PC");
        let first = Arc::downgrade(&a.share);
        drop(a);
        assert!(first.upgrade().is_none(), "closed");
        let mut again = EngineReader::shared().expect("opened again");
        assert_eq!(again.read(), Read::Baseline, "a new query");
    }

    #[test]
    fn os_a_private_reader_shares_with_nobody() {
        let mut a =
            EngineReader::private().expect("the GPU Engine counters open on any Windows 11 PC");
        let mut b = EngineReader::private().expect("a second query");
        assert!(!Arc::ptr_eq(&a.share, &b.share));
        assert_eq!((a.read(), b.read()), (Read::Baseline, Read::Baseline));
    }
}
