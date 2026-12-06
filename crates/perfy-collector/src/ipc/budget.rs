//! The request budget of one UI-pipe caller SID, shared by its connections and kept across reconnects (T3-F02,
//! R2-F01, TM-27): connection threads run above normal so that
//! the window's requests are answered under full CPU load (LOAD-TIMEOUT, BC-641), but the requests they answer
//! inline (`Status`, `Processes`, `Subscribe`, errors, ...) cost the service more than they cost the client.
//! A token bucket of [`RATE`] requests per second, up to [`BURST`] at once, bounds that above-normal work: a
//! request within the budget is served above normal; one beyond it is served at normal priority, as a
//! client's own threads run, until the bucket refills. Nothing is refused, so a client that only exceeds the
//! budget for a moment (a page opening) sees no error.
//!
//! The window sends about 3 requests a second (`Status`, `Processes`, the page's query) and a few dozen when a
//! page opens; the accept thread and `Hello` are outside the budget.

use std::time::Instant;

/// Requests per second served above normal, sustained.
pub const RATE: u32 = 20;
/// Requests served above normal at once, from a full bucket.
pub const BURST: u32 = 60;

/// The priority a request is served at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    AboveNormal,
    Normal,
}

/// A token bucket in micro-tokens (one request = 1,000,000), refilled from the elapsed time.
pub struct Budget {
    tokens: u64,
    at: Instant,
}

const ONE: u64 = 1_000_000;

impl Budget {
    pub fn new(now: Instant) -> Budget {
        Budget {
            tokens: u64::from(BURST) * ONE,
            at: now,
        }
    }

    /// Whether the bucket holds [`BURST`] tokens again at `now`.
    pub fn full_at(&self, now: Instant) -> bool {
        self.tokens_at(now) >= u64::from(BURST) * ONE
    }

    fn tokens_at(&self, now: Instant) -> u64 {
        let elapsed = now.saturating_duration_since(self.at);
        // RATE tokens a second = RATE micro-tokens a microsecond.
        let refill = u64::try_from(elapsed.as_micros())
            .unwrap_or(u64::MAX)
            .saturating_mul(u64::from(RATE));
        self.tokens
            .saturating_add(refill)
            .min(u64::from(BURST) * ONE)
    }

    /// Takes one request's token at `now`; [`Priority::Normal`] when the bucket is empty.
    pub fn take(&mut self, now: Instant) -> Priority {
        self.take_above(now, 0)
    }

    /// Takes one token for a subscription's pushes at `now` while the bucket holds more than [`PUSH_RESERVE`];
    /// [`Priority::Normal`] otherwise, without taking one, so that the caller's requests keep the reserve.
    pub fn take_for_pushes(&mut self, now: Instant) -> Priority {
        self.take_above(now, PUSH_RESERVE)
    }

    /// Takes one token at `now` when more than `reserve` tokens remain.
    fn take_above(&mut self, now: Instant, reserve: u32) -> Priority {
        self.tokens = self.tokens_at(now);
        self.at = self.at.max(now);
        let wanted = u64::from(reserve).saturating_add(1).saturating_mul(ONE);
        if self.tokens >= wanted {
            self.tokens -= ONE;
            Priority::AboveNormal
        } else {
            Priority::Normal
        }
    }
}

/// Tokens a subscription's pushes leave in the bucket for the caller's requests (R476b2, review of R476-B4): the
/// window subscribes, then refreshes on the same connection, and a replay of the full ring (about 9 000 frames, 140
/// tokens) took the whole burst, so the window's start refresh ran at normal priority, the LOAD-TIMEOUT case under
/// load. One second of [`RATE`] covers the window's requests at a page opening with the refill.
pub const PUSH_RESERVE: u32 = RATE;

/// The time an empty bucket needs for one request.
#[cfg(test)]
pub const REFILL_ONE: std::time::Duration = std::time::Duration::from_micros(ONE / RATE as u64);

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_burst_is_served_above_normal_then_the_rest_at_normal() {
        let t = Instant::now();
        let mut b = Budget::new(t);
        let levels: Vec<Priority> = (0..BURST + 5).map(|_| b.take(t)).collect();
        assert_eq!(
            (
                levels
                    .iter()
                    .filter(|l| **l == Priority::AboveNormal)
                    .count(),
                levels.last().copied()
            ),
            (BURST as usize, Some(Priority::Normal))
        );
    }

    /// R476b2: pushes beyond the bucket run at normal priority and leave `PUSH_RESERVE` tokens, so the requests that
    /// follow a full replay are served above normal.
    #[test]
    fn pushes_leave_the_reserve_to_requests() {
        let t = Instant::now();
        let mut b = Budget::new(t);
        let pushes = (0..200)
            .filter(|_| b.take_for_pushes(t) == Priority::AboveNormal)
            .count();
        let requests = (0..BURST)
            .filter(|_| b.take(t) == Priority::AboveNormal)
            .count();
        assert_eq!(
            (pushes, requests),
            ((BURST - PUSH_RESERVE) as usize, PUSH_RESERVE as usize)
        );
    }

    #[test]
    fn the_bucket_refills_at_the_rate() {
        let t = Instant::now();
        let mut b = Budget::new(t);
        for _ in 0..BURST {
            b.take(t);
        }
        assert_eq!(
            [
                b.take(t + REFILL_ONE / 2),
                b.take(t + REFILL_ONE),
                b.take(t + REFILL_ONE)
            ],
            [Priority::Normal, Priority::AboveNormal, Priority::Normal]
        );
    }

    #[test]
    fn a_client_within_the_rate_is_always_served_above_normal() {
        let t = Instant::now();
        let mut b = Budget::new(t);
        // 10 minutes at the rate, every request spaced by one refill.
        let all = (1..=RATE * 600).all(|i| b.take(t + REFILL_ONE * i) == Priority::AboveNormal);
        assert!(all);
    }

    #[test]
    fn a_bucket_is_full_again_after_burst_over_rate_seconds() {
        let t = Instant::now();
        let mut b = Budget::new(t);
        b.take(t);
        assert_eq!(
            [b.full_at(t + REFILL_ONE / 2), b.full_at(t + REFILL_ONE)],
            [false, true]
        );
    }

    #[test]
    fn a_clock_going_backwards_refills_nothing() {
        let t = Instant::now() + Duration::from_secs(60);
        let mut b = Budget::new(t);
        for _ in 0..BURST {
            b.take(t);
        }
        assert_eq!(b.take(t - Duration::from_secs(30)), Priority::Normal);
    }
}
