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
//! - The query accepts provider-free objects only (`GPU Engine` loads no Perflib provider DLL).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use perfy_win::pdh;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use std::time::{Duration, Instant};

/// The counter read per engine instance.
pub const ENGINE_PATH: &str = "\\GPU Engine(*)\\Utilization Percentage";

/// A reader takes another reader's collection only while it is younger than this: half of the 1 s period, so
/// the collection is the one of the reader's own tick and never the tick before.
pub const REUSE: Duration = Duration::from_millis(500);

/// The longest wait for a share that another thread holds (a collection takes about 1 ms).
pub const BUSY_WAIT: Duration = Duration::from_millis(50);

/// The engine instances of one collection.
pub type Engines = Arc<Vec<pdh::Sample>>;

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
    fn read(&mut self) -> Result<Vec<pdh::Sample>, perfy_win::Error>;
}

struct PdhEngines {
    query: pdh::Query,
    counter: pdh::CounterId,
}

impl PdhEngines {
    fn open() -> Result<PdhEngines, perfy_win::Error> {
        let mut query = pdh::Query::open_without_provider_dlls()?;
        let counter = query.add_english(ENGINE_PATH)?;
        Ok(PdhEngines { query, counter })
    }
}

impl EngineSource for PdhEngines {
    fn collect(&mut self) -> Result<(), perfy_win::Error> {
        self.query.collect()
    }

    fn read(&mut self) -> Result<Vec<pdh::Sample>, perfy_win::Error> {
        self.query.read_array(self.counter)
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
}

/// The share of the readers made by [`EngineReader::shared`]; dropped with the last of them.
static SHARED: Mutex<Weak<EngineShare>> = Mutex::new(Weak::new());

impl EngineShare {
    fn new(source: Box<dyn EngineSource>) -> Arc<EngineShare> {
        Arc::new(EngineShare {
            state: Mutex::new(State {
                source,
                seq: 0,
                last: None,
                collected: false,
            }),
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
    /// The number of the last collection this reader took.
    seen: u64,
    /// The last read found the share held by another thread: the next one does not wait for it.
    was_busy: bool,
}

impl EngineReader {
    /// A reader of the process's share, which is opened when no reader holds it yet. An error when PDH does not
    /// accept the counter.
    pub fn shared() -> Result<EngineReader, perfy_win::Error> {
        let mut shared = SHARED.lock().unwrap_or_else(|p| p.into_inner());
        let share = match shared.upgrade() {
            Some(share) => share,
            None => {
                let share = EngineShare::new(Box::new(PdhEngines::open()?));
                *shared = Arc::downgrade(&share);
                share
            }
        };
        Ok(EngineReader::of(share))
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
            seen: 0,
            was_busy: false,
        }
    }

    /// The engine instances for this reader's tick: another reader's collection of the same tick, or a new one.
    pub fn read(&mut self) -> Read {
        self.read_at(Instant::now())
    }

    fn read_at(&mut self, now: Instant) -> Read {
        let Some(mut state) = self.share.lock(!self.was_busy) else {
            self.was_busy = true;
            return Read::Busy;
        };
        self.was_busy = false;
        if state.seq != self.seen
            && let Some((at, read)) = &state.last
            && now.saturating_duration_since(*at) <= REUSE
        {
            self.seen = state.seq;
            return read.clone();
        }
        let read = state.collect();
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

        fn read(&mut self) -> Result<Vec<pdh::Sample>, perfy_win::Error> {
            if self.step() == Step::FailRead {
                return Err(perfy_win::Error::Timeout { api: "read" });
            }
            // The number of the collection, so that a test tells collections apart.
            Ok(vec![pdh::Sample {
                instance: String::from("pid_1_luid_0x00000000_0x00000001_phys_0_eng_0_engtype_3D"),
                value: self.collections.load(Ordering::SeqCst) as f64,
                status: 0,
            }])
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

    #[test]
    fn os_two_shared_readers_take_one_collection_of_the_counter() {
        // Valid on any Windows 11 PC: the object exists without a GPU too (no instance then).
        let Ok(mut a) = EngineReader::shared() else {
            return;
        };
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
        let Ok(a) = EngineReader::shared() else {
            return;
        };
        let first = Arc::downgrade(&a.share);
        drop(a);
        assert!(first.upgrade().is_none(), "closed");
        let mut again = EngineReader::shared().expect("opened again");
        assert_eq!(again.read(), Read::Baseline, "a new query");
    }

    #[test]
    fn os_a_private_reader_shares_with_nobody() {
        let Ok(mut a) = EngineReader::private() else {
            return;
        };
        let mut b = EngineReader::private().expect("a second query");
        assert!(!Arc::ptr_eq(&a.share, &b.share));
        assert_eq!((a.read(), b.read()), (Read::Baseline, Read::Baseline));
    }
}
