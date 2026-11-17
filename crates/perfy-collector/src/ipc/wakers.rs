//! The wake-up events of the connection threads that wait for something to push (item 255, BC-2975): the live
//! ring's subscribers and the agent sessions.
//!
//! A connection thread registers its [`WakeEvent`] ([`Wakers::watch`]) before it reads the state it pushes from;
//! whoever changes that state (a frame entered the ring, the agents' settings or the recording switch changed)
//! raises every registered event after the change ([`Wakers::wake_all`]). The thread reads the state after every
//! wake-up and before every wait, so a change made after its last read ends its next wait, and no wake-up is lost.

use perfy_win::pipe::WakeEvent;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The registered wake-up events.
#[derive(Debug, Default)]
pub struct Wakers {
    list: Mutex<List>,
}

#[derive(Debug, Default)]
struct List {
    next_id: u64,
    events: Vec<(u64, Arc<WakeEvent>)>,
}

/// One registration; dropping it removes the event.
#[derive(Debug)]
pub struct Watch<'a> {
    wakers: &'a Wakers,
    id: u64,
}

impl Wakers {
    fn lock(&self) -> MutexGuard<'_, List> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers `wake` until the returned [`Watch`] is dropped.
    pub fn watch(&self, wake: Arc<WakeEvent>) -> Watch<'_> {
        let mut list = self.lock();
        let id = list.next_id;
        list.next_id = list.next_id.wrapping_add(1);
        list.events.push((id, wake));
        Watch { wakers: self, id }
    }

    /// Raises every registered event; called after the change the threads read. A raise that fails (not expected on
    /// an event this process owns) leaves that thread to its next wake-up, request or deadline.
    pub fn wake_all(&self) {
        for (_, wake) in &self.lock().events {
            let _ = wake.wake();
        }
    }

    /// Registered events (tests).
    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.lock().events.len()
    }
}

impl Drop for Watch<'_> {
    fn drop(&mut self) {
        let id = self.id;
        self.wakers.lock().events.retain(|(i, _)| *i != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_win::pipe::{ReadOutcome, StopEvent};
    use std::time::Duration;

    #[test]
    fn a_watch_registers_until_it_is_dropped() {
        let wakers = Wakers::default();
        let a = wakers.watch(Arc::new(WakeEvent::new().expect("event")));
        let b = wakers.watch(Arc::new(WakeEvent::new().expect("event")));
        assert_eq!(wakers.count(), 2);
        drop(a);
        assert_eq!(wakers.count(), 1);
        drop(b);
        assert_eq!(wakers.count(), 0);
        wakers.wake_all();
    }

    /// A wake-up raised for every watcher ends a pipe read that waits for it, also when raised before the wait.
    #[test]
    fn os_wake_all_ends_the_wait_of_a_watcher() {
        let name = perfy_ipc::name::test_name();
        let me = perfy_win::token::process_user_sid().expect("sid");
        let sddl = perfy_ipc::sddl::console_host(&me).expect("sddl");
        let mut sd = perfy_win::sddl::SecurityDescriptor::from_sddl(&sddl).expect("sd");
        let options = perfy_win::pipe::ServerOptions {
            first_instance: true,
            max_instances: 2,
            out_buffer: 4096,
            in_buffer: 4096,
        };
        let mut server =
            perfy_win::pipe::Pipe::create_server(&name, Some(&mut sd), &options).expect("server");
        let accepted = std::thread::spawn(move || {
            assert!(server.connect(&|| false).expect("connect"));
            server
        });
        let _client =
            perfy_win::pipe::Pipe::open_client(&name, Duration::from_secs(5)).expect("client");
        let mut server = accepted.join().expect("accepted");
        let wakers = Wakers::default();
        let wake = Arc::new(WakeEvent::new().expect("event"));
        let _watch = wakers.watch(Arc::clone(&wake));
        wakers.wake_all();
        let stop = StopEvent::new().expect("stop");
        let got = server
            .read_or_wake(Some(Duration::from_secs(20)), &stop, Some(&wake))
            .expect("wait");
        assert_eq!(got, perfy_win::pipe::ReadWait::Woken);
        let got = server
            .read_or_wake(Some(Duration::from_millis(20)), &stop, Some(&wake))
            .expect("wait");
        assert_eq!(got, perfy_win::pipe::ReadWait::Read(ReadOutcome::TimedOut));
    }
}
