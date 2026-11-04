//! The query pool (sensors.md §14, storage.md §11): a few threads at above-normal priority that run store
//! reads for the pipe connections, with a bounded queue and a timeout per request.
//!
//! Above normal, not below (STRESS-Q, BC-641): under a stress test that keeps a normal-priority thread ready
//! on every logical CPU, a below-normal thread runs only through the scheduler's starvation boost, and every
//! query timed out while collection went on. The threads wait for work most of the time, and at most
//! [`THREADS`] of them run.
//!
//! A request that does not finish in time is answered with `Error{Timeout}`, and its store reads are
//! interrupted (T3-F01, SG2 B1-F05): each job runs in a [`perfy_store::interrupt::scope`], every view it opens
//! registers its SQLite connection there, and the caller that timed out interrupts them, repeated for at most
//! [`INTERRUPT_REPEAT`] until the job ends. Above-normal work for a request is therefore bounded by its
//! timeout plus that time, plus the Rust work between two statements of the job (decoding the rows already
//! read). A job that needs a read longer than its time-out hands it to a thread of its own instead of running it in
//! another interrupt scope (the `Diagnostics` totals scan, `handlers::StoredTotals`, N4-F01-05), so that no read
//! outlives this bound on a query thread. The pool's bounded queue refuses new work while
//! every thread is busy. A job whose caller has already been answered `Timeout` when a thread takes it is
//! dropped without running, so that a burst of timeouts does not leave the threads working for nobody while
//! new requests wait behind them (BC-641).
//!
//! A job that panics is answered with [`PoolError::Panicked`] and its thread takes the next job (BC-66): a
//! request that reaches a panic cannot empty the pool.
//!
//! Stopping ([`QueryPool::stop_within`]) discards the queued jobs (their callers get [`PoolError::Gone`]) and
//! waits a bounded time for the running ones (BC-67).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use perfy_store::interrupt::Interrupt;

/// Threads of the pool.
pub const THREADS: usize = 4;
/// Requests waiting for a thread.
pub const QUEUE: usize = 16;

type Job = Box<dyn FnOnce() + Send>;

/// Why a request got no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolError {
    /// Every thread is busy and the queue is full.
    Busy,
    /// No result within the timeout.
    Timeout,
    /// The pool is stopping.
    Gone,
    /// The job panicked; its thread is kept.
    Panicked,
}

/// How long dropping a pool that was not stopped waits for its running jobs.
const DROP_WAIT: Duration = Duration::from_secs(2);

pub struct QueryPool {
    sender: Mutex<Option<SyncSender<Job>>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// Set by `stop`: queued jobs are dropped instead of run.
    stopping: Arc<AtomicBool>,
}

impl QueryPool {
    pub fn start(
        threads: usize,
        queue: usize,
        log: Arc<perfy_model::log::Logger>,
    ) -> std::io::Result<QueryPool> {
        let (sender, receiver) = mpsc::sync_channel::<Job>(queue);
        let receiver = Arc::new(Mutex::new(receiver));
        let stopping = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::new();
        for i in 0..threads.max(1) {
            let receiver: Arc<Mutex<Receiver<Job>>> = Arc::clone(&receiver);
            let stopping = Arc::clone(&stopping);
            let log = Arc::clone(&log);
            handles.push(
                std::thread::Builder::new()
                    .name(format!("perfy-query-{i}"))
                    .spawn(move || {
                        if let Err(e) = perfy_win::sched::above_normal_priority() {
                            log.warn("ipc", &format!("query thread priority unchanged: {e}"));
                        }
                        loop {
                            let job = {
                                let r = receiver.lock().unwrap_or_else(PoisonError::into_inner);
                                r.recv()
                            };
                            match job {
                                // A job queued before the stop is dropped: its caller gets `Gone`.
                                Ok(_) if stopping.load(Ordering::SeqCst) => {}
                                // The job catches its own panic (see `run`); this one is a guard for the
                                // thread in case a future job does not.
                                Ok(job) => {
                                    let _ =
                                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                                }
                                Err(_) => return,
                            }
                        }
                    })?,
            );
        }
        Ok(QueryPool {
            sender: Mutex::new(Some(sender)),
            threads: Mutex::new(handles),
            stopping,
        })
    }

    /// Runs `f` on a pool thread and waits up to `timeout` for its result.
    pub fn run<T: Send + 'static>(
        &self,
        timeout: Duration,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, PoolError> {
        let (tx, rx) = mpsc::sync_channel(1);
        // One deadline for the job and its caller (T3-F03): past it the caller is answered `Timeout`, and a
        // job not taken yet is dropped unrun (`f` and what it holds, such as a caller's job slot, are released
        // then).
        let answered = Instant::now().checked_add(timeout);
        // The store views the job opens register with it, so that a time-out stops their reads (T3-F01).
        let interrupt = Interrupt::new();
        let job_interrupt = Arc::clone(&interrupt);
        let started = Arc::new(AtomicBool::new(false));
        let job_started = Arc::clone(&started);
        let job: Job = Box::new(move || {
            if answered.is_some_and(|at| Instant::now() >= at) {
                return;
            }
            job_started.store(true, Ordering::SeqCst);
            // The job owns everything it touches (moved in), and its result is dropped on a panic, so no
            // broken state is observed after the unwind.
            let _ = tx.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || perfy_store::interrupt::scope(&job_interrupt, f),
            )));
        });
        {
            let sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(sender) = sender.as_ref() else {
                return Err(PoolError::Gone);
            };
            match sender.try_send(job) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => return Err(PoolError::Busy),
                Err(TrySendError::Disconnected(_)) => return Err(PoolError::Gone),
            }
        }
        let wait = answered.map_or(timeout, |at| at.saturating_duration_since(Instant::now()));
        match rx.recv_timeout(wait) {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(_)) => Err(PoolError::Panicked),
            Err(RecvTimeoutError::Timeout) => {
                stop_job(&interrupt, &started, &rx);
                Err(PoolError::Timeout)
            }
            // The job was dropped unrun: by the stop, or at its deadline, a moment before this wait ended.
            Err(RecvTimeoutError::Disconnected) if self.stopping.load(Ordering::SeqCst) => {
                Err(PoolError::Gone)
            }
            Err(RecvTimeoutError::Disconnected) => Err(PoolError::Timeout),
        }
    }
}

/// How long a caller that timed out keeps interrupting its running job: SQLite drops an interrupt that comes
/// between two statements, so it is repeated until the job ends, for at most this time.
pub const INTERRUPT_REPEAT: Duration = Duration::from_millis(250);

/// Interrupts a timed-out job's store reads, repeated every 2 ms until the job ends or for
/// [`INTERRUPT_REPEAT`]; a job that has not started yet is dropped unrun by its thread.
fn stop_job<T>(interrupt: &Interrupt, started: &AtomicBool, rx: &Receiver<T>) {
    if !started.load(Ordering::SeqCst) {
        // Its thread drops it at take (past `answered`), and a view it would open is refused.
        interrupt.interrupt();
        return;
    }
    let until = Instant::now().checked_add(INTERRUPT_REPEAT);
    loop {
        interrupt.interrupt();
        match rx.recv_timeout(Duration::from_millis(2)) {
            Err(RecvTimeoutError::Timeout) if until.is_some_and(|u| Instant::now() < u) => {}
            _ => return,
        }
    }
}

impl QueryPool {
    /// Refuses new work, drops the queued jobs and waits at most `wait` for the threads to finish their
    /// current job; a thread still running a job then is left to end on its own. Returns the threads left
    /// running.
    pub fn stop_within(&self, wait: Duration) -> usize {
        self.shutdown(Instant::now().checked_add(wait))
    }

    fn shutdown(&self, deadline: Option<Instant>) -> usize {
        self.stopping.store(true, Ordering::SeqCst);
        self.sender
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let threads =
            std::mem::take(&mut *self.threads.lock().unwrap_or_else(PoisonError::into_inner));
        if let Some(deadline) = deadline {
            while threads.iter().any(|t| !t.is_finished()) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let mut left = 0;
        for t in threads {
            if deadline.is_none() || t.is_finished() {
                let _ = t.join();
            } else {
                left += 1;
            }
        }
        left
    }
}

impl Drop for QueryPool {
    fn drop(&mut self) {
        self.shutdown(Instant::now().checked_add(DROP_WAIT));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BC-66: a panicking job is answered with `Panicked` and its thread stays: with one thread, five panics in
    /// a row are followed by a normal result.
    #[test]
    fn a_panicking_job_keeps_its_thread() {
        let pool = QueryPool::start(1, 1, crate::logging::null()).expect("pool");
        for i in 0..5 {
            assert_eq!(
                pool.run(Duration::from_secs(5), move || -> i32 {
                    panic!("job {i} fails");
                }),
                Err(PoolError::Panicked)
            );
        }
        assert_eq!(pool.run(Duration::from_secs(5), || 41 + 1), Ok(42));
        assert_eq!(pool.stop_within(Duration::from_secs(5)), 0);
    }

    /// BC-67: a bounded stop does not wait for a long job, and the queued jobs are dropped, not run.
    #[test]
    fn a_bounded_stop_leaves_a_long_job_and_drops_the_queue() {
        let pool = Arc::new(QueryPool::start(1, 4, crate::logging::null()).expect("pool"));
        let ran = Arc::new(AtomicBool::new(false));
        // BC-2891: the stop follows the start of the long job, not a fixed sleep (a job not yet started when the
        // stop came made the stop return 0), and its bound is checked at 2 s, below the about 2.8 s the job still
        // runs then (it was 1 s).
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let long = {
            let pool = Arc::clone(&pool);
            std::thread::spawn(move || {
                pool.run(Duration::from_secs(10), move || {
                    let _ = started_tx.send(());
                    std::thread::sleep(Duration::from_secs(3));
                })
            })
        };
        started_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the long job started");
        let queued = {
            let (pool, ran) = (Arc::clone(&pool), Arc::clone(&ran));
            std::thread::spawn(move || {
                pool.run(Duration::from_secs(10), move || {
                    ran.store(true, Ordering::SeqCst)
                })
            })
        };
        std::thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        assert_eq!(pool.stop_within(Duration::from_millis(300)), 1);
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        assert_eq!(long.join().expect("long"), Ok(()));
        assert_eq!(queued.join().expect("queued"), Err(PoolError::Gone));
        assert!(
            !ran.load(Ordering::SeqCst),
            "a queued job ran after the stop"
        );
    }

    /// STRESS-Q (BC-641): the queries run above normal priority, ahead of a stress test's normal-priority
    /// threads; below normal, every query timed out under full load.
    #[test]
    fn os_queries_run_above_normal_priority() {
        let pool = QueryPool::start(2, 2, crate::logging::null()).expect("pool");
        for _ in 0..4 {
            assert_eq!(
                pool.run(Duration::from_secs(30), || {
                    perfy_win::sched::current_thread_priority().ok()
                }),
                Ok(Some(perfy_win::sched::ThreadPriority::AboveNormal))
            );
        }
        assert_eq!(pool.stop_within(Duration::from_secs(5)), 0);
    }

    /// BC-641: a job whose caller was answered `Timeout` before a thread was free is dropped unrun, and what
    /// it holds is released; the next request is served as soon as the busy thread is free.
    #[test]
    fn a_job_whose_caller_timed_out_in_the_queue_does_not_run() {
        let pool = QueryPool::start(1, 4, crate::logging::null()).expect("pool");
        let (release, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        assert_eq!(
            pool.run(Duration::from_millis(50), move || {
                let _ = wait.lock().map(|w| w.recv());
            }),
            Err(PoolError::Timeout)
        );
        let ran = Arc::new(AtomicBool::new(false));
        let held = Arc::new(());
        let stale = {
            let (ran, held) = (Arc::clone(&ran), Arc::clone(&held));
            pool.run(Duration::from_millis(50), move || {
                let _held = held;
                ran.store(true, Ordering::SeqCst);
            })
        };
        assert_eq!(stale, Err(PoolError::Timeout));
        release.send(()).expect("release");
        assert_eq!(pool.run(Duration::from_secs(30), || 41 + 1), Ok(42));
        assert_eq!(
            (ran.load(Ordering::SeqCst), Arc::strong_count(&held)),
            (false, 1),
            "the stale job ran or still holds its captures"
        );
        assert_eq!(pool.stop_within(Duration::from_secs(5)), 0);
    }

    /// T3-F01: a job that is running when its caller times out is interrupted: here a job that would work for
    /// 30 s unless interrupted ends within a second of the `Timeout` answer, and its thread serves the next.
    #[test]
    fn a_running_job_whose_caller_timed_out_is_interrupted() {
        let pool = QueryPool::start(1, 1, crate::logging::null()).expect("pool");
        let (ended_tx, ended_rx) = mpsc::channel::<bool>();
        let answer = pool.run(Duration::from_millis(100), move || {
            let until = Instant::now() + Duration::from_secs(30);
            while !perfy_store::interrupt::interrupted() && Instant::now() < until {
                std::hint::spin_loop();
            }
            let _ = ended_tx.send(perfy_store::interrupt::interrupted());
        });
        assert_eq!(answer, Err(PoolError::Timeout));
        assert_eq!(ended_rx.recv_timeout(Duration::from_secs(1)), Ok(true));
        assert_eq!(pool.run(Duration::from_secs(30), || 41 + 1), Ok(42));
        assert_eq!(pool.stop_within(Duration::from_secs(5)), 0);
    }

    /// T3-F03: a job dropped unrun at its deadline is answered `Timeout`, never `Gone` ("the server is
    /// stopping") while the pool runs: with a zero timeout every job is dropped at take, as close to the
    /// caller's own deadline as it gets.
    #[test]
    fn a_job_dropped_at_its_deadline_is_answered_timeout_not_gone() {
        let pool = QueryPool::start(2, QUEUE, crate::logging::null()).expect("pool");
        // A full queue (`Busy`) is a correct answer too: the callers do not wait for their dropped jobs.
        let gone = (0..2000)
            .filter(|_| pool.run(Duration::ZERO, || ()) == Err(PoolError::Gone))
            .count();
        assert_eq!(gone, 0, "answered Gone while the pool runs");
        assert_eq!(pool.stop_within(Duration::from_secs(5)), 0);
    }

    #[test]
    fn results_timeouts_and_a_full_queue() {
        let pool = QueryPool::start(1, 1, crate::logging::null()).expect("pool");
        assert_eq!(pool.run(Duration::from_secs(5), || 41 + 1), Ok(42));
        let (release, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let blocked = pool.run(Duration::from_millis(50), move || {
            let _ = wait.lock().map(|w| w.recv());
        });
        assert_eq!(blocked, Err(PoolError::Timeout));
        assert_eq!(
            pool.run(Duration::from_millis(10), || ()),
            Err(PoolError::Timeout),
            "queued"
        );
        assert_eq!(
            pool.run(Duration::from_millis(10), || ()),
            Err(PoolError::Busy)
        );
        release.send(()).expect("release");
        assert_eq!(pool.stop_within(Duration::from_secs(5)), 0);
        assert_eq!(
            pool.run(Duration::from_millis(10), || ()),
            Err(PoolError::Gone)
        );
    }
}
