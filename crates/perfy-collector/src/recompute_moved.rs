//! The stored blocks that the recompute could not read, within bounds whatever the store holds (security review
//! recompute-1, item 615): the raw rows moved to quarantine that one read met ([`MovedRows`]), and the blocks of the
//! slower groups that the slices to come can still use ([`SlowBlocks`]).
//!
//! The quarantine has no unique key, so a damaged or tampered file can hold any number of rows over one second, each a
//! block of its own. The recompute checked each second and each series against every one of them: with 8,192 rows of a
//! ticks row and 1,000 series of the group, 8 million entries searched one after the other, in a plan that reads no
//! interrupt meanwhile. A block is now held once, by the series or the group whose samples it leaves unknown, and at
//! most [`MAX_MOVED_BLOCKS`] of them: past that, the whole range read is one unknown block, never a part of it read
//! as good.

use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_store::quarantine::{QuarantinedBlock, QuarantinedRaw};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// The most distinct blocks of one series, or of one group's ticks rows, that a read of the recompute holds. A read
/// covers at most a slice of the relabel's replay (30 min) or Explain's range (380 s), with three periods before it for
/// a slower group (at most 1 h): two blocks of 4 h or of a day, and a third once a day was compacted after a move.
pub(crate) const MAX_MOVED_BLOCKS: usize = 64;

/// Whose samples a moved row held: a series (a chunk), or every series of its group (a ticks row).
type Owner = (GroupId, Option<SeriesId>);

/// The raw rows moved to quarantine that one read of the recompute met, each block of a series or of a group's ticks
/// once, at most [`MAX_MOVED_BLOCKS`] of each.
#[derive(Debug, Default)]
pub(crate) struct MovedRows {
    /// In the order read (by start).
    rows: Vec<QuarantinedRaw>,
    /// The indexes in `rows` of each owner's, in order.
    of: HashMap<Owner, Vec<usize>>,
}

impl MovedRows {
    /// Those of `rows`, a read of `[from, to)` in order of start. An owner with more blocks than the bound gets one
    /// over the whole range.
    pub(crate) fn new(rows: Vec<QuarantinedRaw>, (from, to): (Timestamp, Timestamp)) -> MovedRows {
        let mut seen: HashSet<(Owner, i64, i64)> = HashSet::new();
        let mut count: HashMap<Owner, usize> = HashMap::new();
        let mut kept: Vec<QuarantinedRaw> = Vec::new();
        for q in rows {
            let owner = (q.group, q.series);
            if seen.insert((owner, q.block.ts.micros(), q.block.end.micros())) {
                *count.entry(owner).or_default() += 1;
                kept.push(q);
            }
        }
        let over = |owner: &Owner| count.get(owner).is_some_and(|n| *n > MAX_MOVED_BLOCKS);
        let mut whole: Vec<Owner> = count.keys().copied().filter(|o| over(o)).collect();
        if !whole.is_empty() {
            whole.sort_unstable();
            kept.retain(|q| !over(&(q.group, q.series)));
            kept.extend(whole.into_iter().map(|(group, series)| QuarantinedRaw {
                group,
                series,
                block: QuarantinedBlock {
                    ts: from,
                    end: to,
                    reason: format!(
                        "one of more than {MAX_MOVED_BLOCKS} blocks of the range moved to quarantine"
                    ),
                    chunk: series.is_some(),
                },
            }));
        }
        let mut of: HashMap<Owner, Vec<usize>> = HashMap::new();
        for (i, q) in kept.iter().enumerate() {
            of.entry((q.group, q.series)).or_default().push(i);
        }
        MovedRows { rows: kept, of }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Every row, in the order read.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &QuarantinedRaw> {
        self.rows.iter()
    }

    fn owned(&self, owner: Owner) -> &[usize] {
        self.of.get(&owner).map_or(&[], Vec::as_slice)
    }

    /// The rows that held samples of `series` of `group`: its chunks and the group's ticks rows, in the order read.
    /// At most twice the bound.
    pub(crate) fn of_series(&self, group: GroupId, series: SeriesId) -> Vec<&QuarantinedRaw> {
        let mut found: Vec<usize> =
            [self.owned((group, Some(series))), self.owned((group, None))].concat();
        found.sort_unstable();
        found.into_iter().filter_map(|i| self.rows.get(i)).collect()
    }

    /// Whether a ticks row of `group` whose block meets `[start, end)` was moved.
    pub(crate) fn ticks_moved(&self, group: GroupId, start: Timestamp, end: Timestamp) -> bool {
        self.owned((group, None))
            .iter()
            .filter_map(|i| self.rows.get(*i))
            .any(|q| q.block.ts < end && q.block.end > start)
    }
}

/// A block whose samples could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlowUnread {
    pub start: Timestamp,
    pub end: Timestamp,
    pub reason: Arc<str>,
}

/// Blocks by start and end, each with its reason and the time (µs) up to which its last sample is used.
#[derive(Debug, Default)]
struct Blocks(BTreeMap<(i64, i64), (Arc<str>, i64)>);

/// The most blocks of one series, or of one group's ticks rows, held from one slice to the next.
const MAX_SLOW_BLOCKS: usize = 4 * MAX_MOVED_BLOCKS;

impl Blocks {
    /// Adds a block; past [`MAX_SLOW_BLOCKS`], all of them become one block over them all.
    fn add(&mut self, u: SlowUnread, used_until: i64) {
        let key = (u.start.micros(), u.end.micros());
        self.0.entry(key).or_insert((u.reason, used_until));
        if self.0.len() <= MAX_SLOW_BLOCKS {
            return;
        }
        let (mut start, mut end, mut until) = (i64::MAX, i64::MIN, i64::MIN);
        for ((s, e), (_, u)) in &self.0 {
            (start, end, until) = (start.min(*s), end.max(*e), until.max(*u));
        }
        let reason = format!("one of more than {MAX_SLOW_BLOCKS} blocks that do not decode");
        self.0.clear();
        self.0.insert((start, end), (reason.into(), until));
    }

    /// The block that holds the sample of tick `tick`: the first by start.
    fn holding(&self, tick: Timestamp) -> Option<SlowUnread> {
        let t = tick.micros();
        self.0
            .range(..=(t, i64::MAX))
            .find(|((_, end), _)| *end > t)
            .map(|((start, end), (reason, _))| SlowUnread {
                start: Timestamp::from_micros(*start),
                end: Timestamp::from_micros(*end),
                reason: Arc::clone(reason),
            })
    }
}

/// Item 571 (BC-3454): the blocks of the slower groups whose samples could not be read and whose samples the slices to
/// come can still use (a sample is used up to three periods after its tick): a chunk's block by its series, a ticks
/// row's by its group, once for all its series.
#[derive(Debug, Default)]
pub(crate) struct SlowBlocks {
    series: HashMap<SeriesId, Blocks>,
    groups: HashMap<GroupId, Blocks>,
}

impl SlowBlocks {
    /// Drops the blocks whose samples no second from `from` on can use.
    pub(crate) fn drop_before(&mut self, from: Timestamp) {
        let from = from.micros();
        let used = |b: &mut Blocks| {
            b.0.retain(|_, (_, until)| *until > from);
            !b.0.is_empty()
        };
        self.series.retain(|_, b| used(b));
        self.groups.retain(|_, b| used(b));
    }

    /// Adds a block of `series` of `group`, of `period` (µs): of the series alone (`chunk`), or of the group's ticks
    /// row, that is of all its series.
    pub(crate) fn add(
        &mut self,
        (group, series, period): (GroupId, SeriesId, i64),
        chunk: bool,
        block: SlowUnread,
    ) {
        let until = block.end.micros().saturating_add(period.saturating_mul(3));
        let blocks = if chunk {
            self.series.entry(series).or_default()
        } else {
            self.groups.entry(group).or_default()
        };
        blocks.add(block, until);
    }

    /// The block that holds the sample of `series` of `group` at `tick`: the first by start, of the series' and the
    /// group's.
    pub(crate) fn holding(
        &self,
        (group, series): (GroupId, SeriesId),
        tick: Timestamp,
    ) -> Option<SlowUnread> {
        let of_series = self.series.get(&series).and_then(|b| b.holding(tick));
        let of_group = self.groups.get(&group).and_then(|b| b.holding(tick));
        match (of_series, of_group) {
            (Some(a), Some(b)) if (b.start, b.end) < (a.start, a.end) => Some(b),
            (a, b) => a.or(b),
        }
    }

    /// The blocks held (tests).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.series
            .values()
            .chain(self.groups.values())
            .map(|b| b.0.len())
            .sum()
    }
}

/// `spans` (µs, `[start, end)`) in order, those that overlap or touch joined.
pub(crate) fn union(mut spans: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    spans.retain(|(a, b)| a < b);
    spans.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::with_capacity(spans.len());
    for (a, b) in spans {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: GroupId = GroupId(2);
    const S: SeriesId = SeriesId(7);

    fn ts(us: i64) -> Timestamp {
        Timestamp::from_micros(us)
    }

    fn row(series: Option<SeriesId>, start: i64, end: i64) -> QuarantinedRaw {
        QuarantinedRaw {
            group: G,
            series,
            block: QuarantinedBlock {
                ts: ts(start),
                end: ts(end),
                reason: "test".to_owned(),
                chunk: series.is_some(),
            },
        }
    }

    fn spans(rows: &[&QuarantinedRaw]) -> Vec<(i64, i64)> {
        rows.iter()
            .map(|q| (q.block.ts.micros(), q.block.end.micros()))
            .collect()
    }

    /// Copies of one block count once, a series gets its chunks and its group's ticks rows in the order read, and an
    /// owner past the bound has one block over the range read; the other owners keep theirs.
    #[test]
    fn moved_rows_are_held_once_and_up_to_their_bound() {
        let few = MovedRows::new(
            vec![
                row(Some(S), 0, 40),
                row(None, 10, 50),
                row(Some(S), 0, 40),
                row(Some(SeriesId(8)), 20, 60),
                row(Some(S), 30, 70),
            ],
            (ts(5), ts(100)),
        );
        let n = i64::try_from(MAX_MOVED_BLOCKS).expect("bound");
        let mut many: Vec<QuarantinedRaw> = (0..=n).map(|k| row(None, k, 1000)).collect();
        many.push(row(Some(S), 0, 40));
        let many = MovedRows::new(many, (ts(5), ts(100)));
        assert_eq!(
            (
                spans(&few.of_series(G, S)),
                few.ticks_moved(G, ts(45), ts(46)),
                few.ticks_moved(G, ts(50), ts(60)),
                spans(&many.of_series(G, S)),
                many.iter().count()
            ),
            (
                vec![(0, 40), (10, 50), (30, 70)],
                true,
                false,
                vec![(0, 40), (5, 100)],
                2
            )
        );
    }

    /// Two blocks of one start and different ends are both held (recompute-4: the second was dropped, and the ticks
    /// past the first one's end had no block); a ticks row's block is held once for the series of its group; blocks
    /// past the bound become one over them all; a block leaves three periods after its end.
    #[test]
    fn unread_slow_blocks_are_held_by_start_and_end_up_to_their_bound() {
        let block = |start: i64, end: i64| SlowUnread {
            start: ts(start),
            end: ts(end),
            reason: "test".into(),
        };
        let mut b = SlowBlocks::default();
        b.add((G, S, 10), true, block(0, 50));
        b.add((G, S, 10), true, block(0, 100));
        for series in 0..1000 {
            b.add((G, SeriesId(series), 10), false, block(200, 300));
        }
        let end_at =
            |b: &SlowBlocks, s: SeriesId, t: i64| b.holding((G, s), ts(t)).map(|u| u.end.micros());
        let found = (
            b.len(),
            end_at(&b, S, 20),
            end_at(&b, S, 70),
            end_at(&b, SeriesId(999), 70),
            end_at(&b, SeriesId(999), 250),
        );
        b.drop_before(ts(130));
        let later = (b.len(), end_at(&b, S, 70));
        let n = i64::try_from(MAX_SLOW_BLOCKS).expect("bound");
        for k in 0..=n {
            b.add((G, S, 10), true, block(1_000 + 2 * k, 1_001 + 2 * k));
        }
        assert_eq!(
            (found, later, b.len(), end_at(&b, S, 1_001)),
            (
                (3, Some(50), Some(100), None, Some(300)),
                (1, None),
                2,
                Some(1_001 + 2 * n)
            )
        );
    }

    #[test]
    fn a_union_joins_the_spans_that_touch() {
        assert_eq!(
            union(vec![(5, 7), (0, 2), (2, 3), (6, 9), (4, 4)]),
            [(0, 3), (5, 9)]
        );
    }
}
