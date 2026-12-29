//! Interrupting the store reads of one job (T3-F01, SG2 B1-F05): the collector's query pool runs each pipe
//! request inside a [`scope`], and when the caller has been answered `Timeout` it calls
//! [`Interrupt::interrupt`], which stops the SQLite statement each view of the job is running.
//!
//! Every [`crate::view::StoreView`] opened on the thread while a scope is active registers its connection's
//! interrupt handle with the scope's [`Interrupt`]; a view opened after the interrupt is refused
//! ([`crate::view::ViewError::Interrupted`]). SQLite drops an interrupt that arrives while no statement of the
//! connection runs, so a caller that interrupts repeats it until the job ends (the pool does, for a bounded
//! time); the long readers' loops in Rust code between statements call [`check`] at the head of each day,
//! series and block (R2-F03), so an interrupt that SQLite dropped still ends the job at its next iteration.
//! One iteration (one block decode, one day's rollup computation) is not interrupted.
//!
//! Outside a scope (the console host's `query` commands, the writer) nothing is registered and [`interrupted`]
//! is false.

use rusqlite::InterruptHandle;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The interrupt of one job; shared by the thread that runs the job and the one that gives up waiting.
#[derive(Default)]
pub struct Interrupt {
    flag: AtomicBool,
    handles: Mutex<Vec<InterruptHandle>>,
}

impl Interrupt {
    pub fn new() -> Arc<Interrupt> {
        Arc::new(Interrupt::default())
    }

    /// Marks the job interrupted and interrupts the statement each of its views is running. Idempotent;
    /// call it again while the job is still running, since an interrupt between two statements is lost.
    pub fn interrupt(&self) {
        self.flag.store(true, Ordering::SeqCst);
        for h in self
            .handles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            h.interrupt();
        }
    }

    pub fn is_interrupted(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Registers a connection of the job; refused once the job is interrupted.
    fn register(&self, handle: InterruptHandle) -> bool {
        let mut handles = self.handles.lock().unwrap_or_else(PoisonError::into_inner);
        // Checked under the lock, so a concurrent `interrupt` either sees this handle or set the flag first.
        if self.is_interrupted() {
            return false;
        }
        handles.push(handle);
        true
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Interrupt>>> = const { RefCell::new(None) };
}

/// Runs `f` with `interrupt` as the current thread's job interrupt; the previous one is restored afterwards,
/// also when `f` panics.
pub fn scope<T>(interrupt: &Arc<Interrupt>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<Interrupt>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            CURRENT.with(|c| *c.borrow_mut() = previous);
        }
    }
    let previous = CURRENT.with(|c| c.borrow_mut().replace(Arc::clone(interrupt)));
    let _restore = Restore(previous);
    f()
}

/// True when the current thread runs a job whose caller gave up.
pub fn interrupted() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|i| i.is_interrupted()))
}

/// `Err(SQLITE_INTERRUPT)` when the current thread runs a job whose caller gave up ([`interrupted`]): the same
/// error an interrupted statement returns, so every reader's `?` path already ends the job on it.
pub fn check() -> rusqlite::Result<()> {
    if interrupted() || armed_check_fails() {
        return Err(interrupt_error());
    }
    Ok(())
}

fn interrupt_error() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
        Some("interrupted between statements".to_owned()),
    )
}

#[cfg(test)]
thread_local! {
    /// Test seam ([`fail_checks_after`]): how many more calls of [`check`] on this thread pass.
    static PASSING_CHECKS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Test seam: [`check`] on this thread passes `n` more times, then fails as in an interrupted job, until it is
/// given `None`; a test interrupts a read at each of its checks in turn this way (item 506).
#[cfg(test)]
pub(crate) fn fail_checks_after(n: Option<u64>) {
    PASSING_CHECKS.with(|c| c.set(n));
}

#[cfg(test)]
fn armed_check_fails() -> bool {
    PASSING_CHECKS.with(|c| match c.get() {
        None => false,
        Some(0) => true,
        Some(n) => {
            c.set(Some(n - 1));
            false
        }
    })
}

#[cfg(not(test))]
#[inline(always)]
fn armed_check_fails() -> bool {
    false
}

/// Runs `f`, whose statements on `conn` fail with the interrupt error once `limit` passed or `stopping` is set (asked
/// every 20 ms): what a long write of the writer holds of its thread. Rust code between the statements is not
/// interrupted: a loop of `f` calls the check it is given, which fails the same way.
pub(crate) fn limited<T>(
    conn: &rusqlite::Connection,
    limit: std::time::Duration,
    stopping: &AtomicBool,
    f: impl FnOnce(&dyn Fn() -> rusqlite::Result<()>) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let handle = conn.get_interrupt_handle();
    let started = std::time::Instant::now();
    let over = || stopping.load(Ordering::SeqCst) || started.elapsed() >= limit;
    let (ended, running) = channel::<()>();
    std::thread::scope(|s| {
        let watch = std::thread::Builder::new()
            .name("perfy-writer-limit".to_owned())
            .spawn_scoped(s, || {
                let (running, handle) = (running, handle);
                let step = std::time::Duration::from_millis(20);
                // Again and again: SQLite drops an interrupt that comes between two statements.
                while running.recv_timeout(step) == Err(RecvTimeoutError::Timeout) {
                    if over() {
                        handle.interrupt();
                    }
                }
            });
        if let Err(e) = watch {
            return Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOMEM),
                Some(format!("no thread for the time limit: {e}")),
            ));
        }
        let out = f(&|| {
            if over() {
                Err(interrupt_error())
            } else {
                Ok(())
            }
        });
        drop(ended);
        out
    })
}

/// Whether `e` is the error of an interrupted statement or of [`check`].
pub fn is_interrupt(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted)
}

/// Registers a connection with the current scope's interrupt, if any. `false`: the job is interrupted, do
/// not use the connection.
pub(crate) fn register(conn: &rusqlite::Connection) -> bool {
    CURRENT.with(|c| match c.borrow().as_ref() {
        Some(i) => i.register(conn.get_interrupt_handle()),
        None => true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_a_scope_nothing_is_interrupted() {
        assert!(!interrupted());
    }

    #[test]
    fn a_scope_sees_its_interrupt_and_is_restored_after_a_panic() {
        let i = Interrupt::new();
        i.interrupt();
        let r = std::panic::catch_unwind(|| {
            scope(&i, || {
                assert!(interrupted());
                panic!("job fails");
            })
        });
        assert!(r.is_err());
        assert!(!interrupted(), "the scope leaked past its job");
    }

    #[test]
    fn check_returns_the_interrupt_error_only_inside_an_interrupted_scope() {
        let i = Interrupt::new();
        let before = scope(&i, check).is_ok();
        i.interrupt();
        let inside = scope(&i, check).err().is_some_and(|e| is_interrupt(&e));
        assert_eq!([before, inside, check().is_ok()], [true, true, true]);
    }

    /// The interrupted job's thread: `f` runs inside a scope whose caller already gave up.
    fn interrupted_job<T>(f: impl FnOnce() -> T) -> T {
        let i = Interrupt::new();
        i.interrupt();
        scope(&i, f)
    }

    /// R2-F03 (BC-792): a series read in a job whose caller gave up ends with the interrupt error, also when no
    /// statement was running when the interrupt came (SQLite drops such an interrupt).
    #[test]
    fn an_interrupted_series_read_ends_with_the_interrupt_error() {
        use crate::testutil::{BASE, DAY, fixture, no_flush, ts};
        let dir = perfy_testkit::TestDir::new("interrupt-series");
        let (w, series) = fixture(dir.path(), crate::writer::StagePolicy::default());
        no_flush(&w);
        let s = series[&perfy_model::frame::GroupId(1)][0];
        let read = interrupted_job(|| {
            crate::reader::read_series(w.connection(), Some(w.block()), s, ts(BASE), ts(BASE + DAY))
        });
        assert!(
            matches!(read, Err(crate::reader::ReadError::Sqlite(ref e)) if is_interrupt(e)),
            "{read:?}"
        );
    }

    /// R2-F03 (BC-792): a 31-day label rollup read stops at the head of its next day.
    #[test]
    fn an_interrupted_label_rollup_read_ends_with_the_interrupt_error() {
        use crate::testutil::{BASE, DAY, fixture, no_flush, ts};
        let dir = perfy_testkit::TestDir::new("interrupt-labels");
        let (w, _) = fixture(dir.path(), crate::writer::StagePolicy::default());
        no_flush(&w);
        let read = interrupted_job(|| {
            crate::label_rollup::load(
                w.connection(),
                Some(w.block()),
                crate::rollup::Level::L1,
                ts(BASE),
                ts(BASE + 31 * DAY),
            )
        });
        assert!(
            matches!(read, Err(crate::jobs::JobError::Sqlite(ref e)) if is_interrupt(e)),
            "{read:?}"
        );
    }

    /// R2-F03 (BC-792): a process read stops before its next sealed block.
    #[test]
    fn an_interrupted_process_read_ends_with_the_interrupt_error() {
        use crate::testutil::{BASE, DAY, fixture, no_flush, ts};
        let dir = perfy_testkit::TestDir::new("interrupt-procs");
        let (w, _) = fixture(dir.path(), crate::writer::StagePolicy::default());
        no_flush(&w);
        let read = interrupted_job(|| {
            crate::proc_query::read_procs(w.connection(), Some(w.block()), ts(BASE), ts(BASE + DAY))
        });
        assert!(
            read.as_ref().err().is_some_and(is_interrupt),
            "{:?}",
            read.map(|r| r.ticks.len())
        );
    }
}
