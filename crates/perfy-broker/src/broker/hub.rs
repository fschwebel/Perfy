//! The broker's fan-out: the supervisors publish the status of each source, the samples of the Ryzen Master
//! helper and the board samples of the PawnIO helper; each authenticated collector connection subscribes and receives the current statuses first, then
//! everything published after. Subscribers are bounded: a connection that does not keep up loses its
//! subscription (it is closed and the collector reconnects), so a slow reader can never make the broker grow.
//!
//! The supervisors read the hub's [`Audience`] (RS-3, DEC-185): with no subscriber for
//! [`super::supervisor::Timings::idle_after`] they stop their helpers. A [`Subscription`] leaves the audience when
//! it is dropped, without waiting for the next publication (an idle hub publishes nothing).

use perfy_wire::broker::{BoardSample, RmSample, Source, Status};
use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// Items queued per subscriber before it is dropped (about a minute of samples).
pub const SUBSCRIBER_QUEUE: usize = 64;

/// One published item.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Status(Source, Status),
    /// A sample with the QPC time the helper read it.
    Sample(u64, RmSample),
    /// A PawnIO board sample with the QPC time the helper read it.
    Board(u64, Box<BoardSample>),
}

/// One subscriber: its queue, and the token its [`Subscription`] holds (dead once the subscription is dropped).
struct Subscriber {
    tx: SyncSender<Item>,
    alive: Weak<()>,
}

#[derive(Default)]
struct State {
    statuses: BTreeMap<u8, (Source, Status)>,
    subscribers: Vec<Subscriber>,
    /// Subscriptions made since the hub was created (wrapping).
    subscriptions: u64,
}

/// The hub's subscribers as the supervisors see them (RS-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Audience {
    /// Subscriptions currently held.
    pub attached: usize,
    /// Subscriptions made since the hub was created (wrapping): a change shows a subscriber that came, even one
    /// that left before the supervisor looked.
    pub subscriptions: u64,
}

/// A subscription: the receiving end of the queue, and the token that keeps it in the [`Audience`] until it is
/// dropped. Dereferences to the queue's receiver.
pub struct Subscription {
    rx: Receiver<Item>,
    _alive: Arc<()>,
}

impl std::ops::Deref for Subscription {
    type Target = Receiver<Item>;
    fn deref(&self) -> &Receiver<Item> {
        &self.rx
    }
}

/// The fan-out shared by the supervisors and the pipe connections.
#[derive(Default)]
pub struct Hub {
    state: Mutex<State>,
}

fn key(source: Source) -> u8 {
    source.code()
}

impl Hub {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends `item` to every subscriber; a full or closed subscriber is dropped.
    fn send(state: &mut State, item: &Item) {
        state
            .subscribers
            .retain(|s| match s.tx.try_send(item.clone()) {
                Ok(()) => true,
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
            });
    }

    /// Records and publishes a status (only when it changed).
    pub fn status(&self, source: Source, status: Status) {
        let mut state = self.lock();
        if state.statuses.get(&key(source)).map(|(_, s)| s) == Some(&status) {
            return;
        }
        state.statuses.insert(key(source), (source, status.clone()));
        Self::send(&mut state, &Item::Status(source, status));
    }

    /// Publishes a sample of the Ryzen Master helper.
    pub fn sample(&self, qpc: u64, sample: RmSample) {
        let mut state = self.lock();
        Self::send(&mut state, &Item::Sample(qpc, sample));
    }

    /// Publishes a board sample of the PawnIO helper.
    pub fn board(&self, qpc: u64, sample: Box<BoardSample>) {
        let mut state = self.lock();
        Self::send(&mut state, &Item::Board(qpc, sample));
    }

    /// The current status of `source` (the tests' view; the console host and the connections take every status
    /// from a subscription, BC-293).
    #[cfg(test)]
    pub fn current(&self, source: Source) -> Option<Status> {
        self.lock()
            .statuses
            .get(&key(source))
            .map(|(_, s)| s.clone())
    }

    /// Subscribes: the current statuses, then every item published from now on.
    pub fn subscribe(&self) -> (Vec<Item>, Subscription) {
        let (tx, rx) = sync_channel(SUBSCRIBER_QUEUE);
        let alive = Arc::new(());
        let mut state = self.lock();
        let now = state
            .statuses
            .values()
            .map(|(source, s)| Item::Status(*source, s.clone()))
            .collect();
        state.subscribers.push(Subscriber {
            tx,
            alive: Arc::downgrade(&alive),
        });
        state.subscriptions = state.subscriptions.wrapping_add(1);
        (now, Subscription { rx, _alive: alive })
    }

    /// The subscribers now (RS-3); a subscription that was dropped is removed first.
    pub fn audience(&self) -> Audience {
        let mut state = self.lock();
        state.subscribers.retain(|s| s.alive.strong_count() > 0);
        Audience {
            attached: state.subscribers.len(),
            subscriptions: state.subscriptions,
        }
    }

    /// Subscribers currently attached.
    #[cfg(test)]
    pub fn subscribers(&self) -> usize {
        self.lock().subscribers.len()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use perfy_model::status::ReasonCode;
    use perfy_wire::broker::{RmField, State as SourceState};

    fn running() -> Status {
        Status::new(SourceState::Running, None, 0, "")
    }

    #[test]
    fn subscribers_get_the_current_statuses_then_what_follows() {
        let hub = Hub::default();
        hub.status(Source::Rmsdk, running());
        let (now, rx) = hub.subscribe();
        assert_eq!(now, [Item::Status(Source::Rmsdk, running())]);
        hub.status(Source::Rmsdk, running());
        let sample = RmSample::from_raw(4, &[60.0; RmField::COUNT]);
        hub.sample(9, sample.clone());
        assert_eq!(
            rx.try_recv().unwrap(),
            Item::Sample(9, sample),
            "an unchanged status is not sent again"
        );
        let down = Status::new(
            SourceState::Unavailable,
            Some(ReasonCode::CrashLoop),
            5,
            "x",
        );
        hub.status(Source::Rmsdk, down.clone());
        assert_eq!(
            rx.try_recv().unwrap(),
            Item::Status(Source::Rmsdk, down.clone())
        );
        assert_eq!(hub.current(Source::Rmsdk), Some(down));
    }

    /// PawnIO statuses and board samples go through the same fan-out, keyed by source.
    #[test]
    fn pawnio_statuses_and_board_samples_are_published() {
        use perfy_wire::broker::BoardGroup;
        let hub = Hub::default();
        hub.status(Source::Rmsdk, running());
        hub.status(Source::Pawnio, running());
        let (now, rx) = hub.subscribe();
        assert_eq!(now.len(), 2, "one current status per source");
        let b = Box::new(BoardSample::new(BoardGroup::CpuTemperature, &[Some(50.0)]));
        hub.board(5, b.clone());
        assert_eq!(rx.try_recv().unwrap(), Item::Board(5, b));
        assert_eq!(hub.current(Source::Pawnio), Some(running()));
    }

    /// A subscriber that does not read is dropped once its queue is full; a closed one is dropped at the next
    /// publication; the others keep receiving.
    #[test]
    fn subscribers_that_are_slow_or_closed_are_dropped() {
        let hub = Hub::default();
        let (_, slow) = hub.subscribe();
        let (_, closed) = hub.subscribe();
        let (_, live) = hub.subscribe();
        drop(closed);
        let sample = RmSample::from_raw(4, &[60.0; RmField::COUNT]);
        for i in 0..=SUBSCRIBER_QUEUE as u64 {
            hub.sample(i, sample.clone());
            while live.try_recv().is_ok() {}
        }
        assert_eq!(hub.subscribers(), 1);
        assert_eq!(slow.iter().count(), SUBSCRIBER_QUEUE, "then disconnected");
    }

    /// RS-3: a dropped subscription leaves the audience at once, with nothing published (an idle broker publishes
    /// nothing, so a subscriber removed only at the next publication would keep its helpers running for ever).
    #[test]
    fn a_dropped_subscription_leaves_the_audience_without_a_publication() {
        let hub = Hub::default();
        let (_, kept) = hub.subscribe();
        let (_, gone) = hub.subscribe();
        drop(gone);
        assert_eq!(
            hub.audience(),
            Audience {
                attached: 1,
                subscriptions: 2
            }
        );
        drop(kept);
        assert_eq!(hub.audience().attached, 0);
    }

    /// RS-3: a subscriber that came and left between two looks still changes the subscription count.
    #[test]
    fn a_subscriber_that_came_and_left_is_counted() {
        let hub = Hub::default();
        let before = hub.audience();
        drop(hub.subscribe());
        let after = hub.audience();
        assert_eq!(
            (after.attached, after.subscriptions),
            (0, before.subscriptions + 1)
        );
    }
}
