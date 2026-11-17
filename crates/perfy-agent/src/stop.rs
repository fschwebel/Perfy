//! The stop request of an agent process (item 255, P-F03, BC-2975): a flag for the loops that look at it between
//! steps, and a [`StopEvent`] that ends the waits at once (the session window's message loop, a delay, the wait for
//! the worker's exit), so that no thread wakes every 50 to 100 ms to look at the flag.
//!
//! [`Stop::request`] sets the flag before it raises the event, so a thread that the event wakes sees the flag, and a
//! request made before a thread starts to wait ends that wait at once (the event stays raised). Should a wait on the
//! event fail, the thread falls back to looking at the flag every [`FALLBACK`].

use perfy_win::pipe::StopEvent;
use std::os::windows::io::BorrowedHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How often a thread whose wait on the event failed looks at the flag instead (the polling period before item 255).
pub const FALLBACK: Duration = Duration::from_millis(100);

/// The stop request of a process.
#[derive(Debug)]
pub struct Stop {
    flag: AtomicBool,
    event: StopEvent,
}

impl Stop {
    pub fn new() -> Result<Stop, perfy_win::Error> {
        Ok(Stop {
            flag: AtomicBool::new(false),
            event: StopEvent::new()?,
        })
    }

    /// Requests the stop: every wait on it ends, the ones in progress and the later ones.
    pub fn request(&self) {
        self.flag.store(true, Ordering::SeqCst);
        // A failed raise leaves the waits to their fallback (FALLBACK) and their time-outs.
        let _ = self.event.set();
    }

    pub fn is_set(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// The event, for a wait that also waits for something else (the session window's messages).
    pub fn event(&self) -> &StopEvent {
        &self.event
    }

    /// Waits `delay` unless the stop is requested first (at once when it was before); returns whether it was.
    pub fn sleep(&self, delay: Duration) -> bool {
        let start = Instant::now();
        loop {
            if self.is_set() {
                return true;
            }
            let left = delay.saturating_sub(start.elapsed());
            // The event's wait counts whole milliseconds: less than one is the end of the delay.
            if left < Duration::from_millis(1) {
                return false;
            }
            if self.event.wait(left).is_err() {
                std::thread::sleep(left.min(FALLBACK));
            }
        }
    }

    /// Waits until `object` is signalled (the worker process ended) or the stop is requested. A failed wait waits
    /// [`FALLBACK`] instead, so that the caller, which looks at both again, polls as before item 255.
    pub fn wait_for(&self, object: BorrowedHandle<'_>) {
        if self.is_set() {
            return;
        }
        if self.event.wait_for(object, None).is_err() {
            std::thread::sleep(FALLBACK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsHandle;
    use std::sync::Arc;
    use std::sync::mpsc;

    /// A bound far above what a loaded test machine needs and far below the waits the tests end early.
    const SOON: Duration = Duration::from_secs(20);

    #[test]
    fn a_delay_ends_on_its_time_out_or_on_a_stop_requested_before_or_during_it() {
        let stop = Arc::new(Stop::new().unwrap());
        assert!(!stop.sleep(Duration::from_millis(20)), "the time-out");
        let (tx, rx) = mpsc::channel();
        {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let _ = tx.send(stop.sleep(Duration::from_secs(3600)));
            });
        }
        stop.request();
        assert_eq!(rx.recv_timeout(SOON), Ok(true), "the stop during the delay");
        let before = Instant::now();
        assert!(stop.sleep(Duration::from_secs(3600)), "the stop before it");
        assert!(before.elapsed() < SOON);
    }

    /// Item 255: the supervisor's wait for its worker, here on a real thread handle: it lasts while the thread
    /// runs, ends on the stop, and ends on the thread's end.
    #[test]
    fn a_wait_for_a_thread_ends_on_its_end_or_on_the_stop() {
        let (release, released) = mpsc::channel::<()>();
        let worker = Arc::new(std::thread::spawn(move || {
            let _ = released.recv();
        }));
        let stop = Arc::new(Stop::new().unwrap());
        let (tx, rx) = mpsc::channel();
        {
            let (stop, worker) = (Arc::clone(&stop), Arc::clone(&worker));
            std::thread::spawn(move || {
                stop.wait_for(worker.as_handle());
                let _ = tx.send(());
            });
        }
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "it waits while the thread runs"
        );
        stop.request();
        assert_eq!(rx.recv_timeout(SOON), Ok(()), "the stop ends it");
        drop(release);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            Stop::new().unwrap().wait_for(worker.as_handle());
            let _ = tx.send(());
        });
        assert_eq!(rx.recv_timeout(SOON), Ok(()), "the thread's end ends it");
    }
}
