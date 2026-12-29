//! The stored episodes and sessions that a relabel leaves in the store beside its own rows (security review
//! recompute-2, BC-3700).
//!
//! A second whose stored input does not decode keeps its label (`recompute::NotRead`), and so does the row that starts
//! at it: no plan relabels that second, so none deletes the row. When the row runs on past the seconds left out, into
//! seconds that decode, the replay starts there with nothing open, and its own episode or session of the same key begins
//! at a relabelled second: the rewrite stored it too, and the store held those seconds in two rows for good, counted
//! twice by each reader that adds rows up.
//!
//! The replay's rows are therefore cut to the time that no such row of their key covers: a session is ended where the
//! stored one ends (or, for one that starts within a hole of the replay's session, where it starts), so that the part
//! after it is summed up on its own; an episode, which holds no counts, is split. The seconds a stored row covers are
//! relabelled while that row keeps what the older classifier said of them.

use perfy_model::time::Timestamp;
use perfy_store::relabel::RowSpan;
use std::collections::HashMap;

/// The stored rows that stay, by table (true: sessions) and key, as the disjoint times (µs, `[start, end)`) that the
/// rows of the key cover, in order.
///
/// BOUND: at most one time per row of the read ([`perfy_store::relabel::ROW_SPANS_MAX`] of each table, 16 bytes each),
/// besides the rows of the read not looked at yet (32 bytes each).
#[derive(Debug)]
pub(crate) struct StayingRows {
    /// The rows of the replay's range whose start the replay has not passed yet, by start.
    ahead: std::iter::Peekable<std::vec::IntoIter<RowSpan>>,
    by_key: HashMap<(bool, u64), Vec<(i64, i64)>>,
}

impl StayingRows {
    /// Over the stored rows of the replay's range.
    pub(crate) fn new(mut rows: Vec<RowSpan>) -> StayingRows {
        rows.sort_unstable_by_key(|r| (r.start, r.end));
        StayingRows {
            ahead: rows.into_iter().peekable(),
            by_key: HashMap::new(),
        }
    }

    /// Takes the rows that start before `to`, up to which the replay's input was read: those whose start `left_out`
    /// says was left out stay.
    pub(crate) fn read_until(&mut self, to: Timestamp, left_out: impl Fn(Timestamp) -> bool) {
        while let Some(r) = self.ahead.next_if(|r| r.start < to) {
            if !left_out(r.start) {
                continue;
            }
            let (start, end) = (r.start.micros(), r.end.micros());
            let covered = self.by_key.entry((r.session, r.key)).or_default();
            match covered.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ if start < end => covered.push((start, end)),
                _ => {}
            }
        }
    }

    fn of(&self, session: bool, key: u64) -> &[(i64, i64)] {
        self.by_key.get(&(session, key)).map_or(&[], Vec::as_slice)
    }

    /// Whether no row read so far stays: the replay asks nothing more of an ordinary store.
    pub(crate) fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// Whether the replay's session of `key` open since `since` ends before its next second `t`: a stored one of its
    /// key that stays covers `since` and ends at or before `t`, or starts after `since` and at or before `t`.
    pub(crate) fn ends_session(&self, key: u64, since: Timestamp, t: Timestamp) -> bool {
        let (since, t) = (since.micros(), t.micros());
        let covered = self.of(true, key);
        // The first time that ends after the session's start.
        let i = covered.partition_point(|(_, end)| *end <= since);
        covered.get(i).is_some_and(|(start, end)| {
            if *start <= since {
                *end <= t
            } else {
                *start <= t
            }
        })
    }

    /// The parts of `[start, end)` that no row of `key` that stays covers, in order.
    pub(crate) fn uncovered(
        &self,
        session: bool,
        key: u64,
        (start, end): (Timestamp, Timestamp),
    ) -> Vec<(Timestamp, Timestamp)> {
        let covered = self.of(session, key);
        let mut from = start.micros();
        let end = end.micros();
        let mut out = Vec::new();
        for (a, b) in covered
            .iter()
            .skip(covered.partition_point(|(_, b)| *b <= from))
            .take_while(|(a, _)| *a < end)
        {
            if from < *a {
                out.push((Timestamp::from_micros(from), Timestamp::from_micros(*a)));
            }
            from = from.max(*b);
        }
        if from < end {
            out.push((Timestamp::from_micros(from), Timestamp::from_micros(end)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: i64) -> Timestamp {
        Timestamp::from_secs(s)
    }

    fn row(session: bool, key: u64, start: i64, end: i64) -> RowSpan {
        RowSpan {
            session,
            key,
            start: at(start),
            end: at(end),
        }
    }

    /// Of the rows given, those that start at a second left out stay, those that overlap as one time.
    fn staying() -> StayingRows {
        let mut s = StayingRows::new(vec![
            row(true, 1, 20, 40),
            row(true, 1, 0, 30),
            row(true, 1, 60, 70),
            row(true, 2, 25, 90),
            row(false, 1, 5, 9),
            row(true, 1, 200, 300),
        ]);
        s.read_until(at(100), |t| t != at(25));
        s
    }

    /// A session ends at the end of the stored one that covers its start, or at the start of one that begins after it;
    /// not for a row of another key, for one that starts at a second that was read, or for one ahead of the read.
    #[test]
    fn a_session_ends_where_a_staying_one_of_its_key_does() {
        let s = staying();
        assert_eq!(
            [
                s.ends_session(1, at(35), at(39)),
                s.ends_session(1, at(35), at(40)),
                s.ends_session(1, at(45), at(59)),
                s.ends_session(1, at(45), at(61)),
                s.ends_session(2, at(30), at(95)),
                s.ends_session(1, at(150), at(250)),
            ],
            [false, true, false, true, false, false]
        );
    }

    #[test]
    fn the_uncovered_parts_leave_out_the_staying_rows_of_the_key() {
        let s = staying();
        let parts = |session, key, start, end| -> Vec<(i64, i64)> {
            s.uncovered(session, key, (at(start), at(end)))
                .into_iter()
                .map(|(a, b)| (a.micros() / 1_000_000, b.micros() / 1_000_000))
                .collect()
        };
        assert_eq!(
            (
                parts(true, 1, 10, 100),
                parts(true, 1, 0, 40),
                parts(true, 2, 25, 90),
                parts(false, 1, 0, 12)
            ),
            (
                vec![(40, 60), (70, 100)],
                Vec::new(),
                vec![(25, 90)],
                vec![(0, 5), (9, 12)]
            )
        );
    }
}
