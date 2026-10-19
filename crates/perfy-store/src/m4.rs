//! M4 envelopes (Jugel et al., PVLDB 7(10), 2014): per pixel column of a time range, the first, minimum,
//! maximum and last value. A line chart drawn from these four values per column is pixel-exact and never
//! hides a spike (storage.md §11).
//!
//! The range `[from, to)` is split into `px` columns of equal width; an item at `ts` belongs to column
//! `floor((ts - from) * px / (to - from))`, computed exactly in 128-bit integers. Items are fed in
//! increasing time order; a raw sample is an item whose four values are equal, a rollup bucket an item
//! with its minimum, maximum and mean (first and last). Columns without a value are left out (sparse
//! output), so the result never has more than `px` columns.
//!
//! Each column also carries the mean of its samples (UIR-D16 option (i), wire v3): a raw sample weighs one, a
//! rollup bucket its sample count, and the mean is clamped to the column's `[min, max]` (it lies there exactly;
//! the clamp absorbs f64 rounding and keeps an overflowing sum finite). Its count of samples (wire v6) is the sum of
//! the same weights.

use perfy_model::time::Timestamp;
use std::fmt;

/// The widest request (pixel columns), as on the wire (ipc.md §6.3).
pub const MAX_PX: u32 = 8192;

/// One pixel column with at least one value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    /// Column index, `0..px`.
    pub index: u32,
    pub first: f64,
    pub min: f64,
    pub max: f64,
    pub last: f64,
    /// The mean of the column's samples, within `[min, max]`.
    pub mean: f64,
    /// The number of samples the column holds: one per raw sample, a rollup bucket's sample count (at least one per
    /// item; saturated). With the series' sampling period it gives the time the column's data covers, which a
    /// partly filled rollup bucket does not show as a gap (POWER-COVERAGE).
    pub count: u64,
}

/// One input of an envelope: a raw sample or a rollup bucket starting at `ts`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Item {
    pub ts: Timestamp,
    pub first: f64,
    pub min: f64,
    pub max: f64,
    pub last: f64,
    /// The mean of the item's samples.
    pub mean: f64,
    /// The number of samples the item stands for (1 for a raw sample; 0 counts as 1).
    pub weight: u64,
}

impl Item {
    /// A raw sample.
    pub fn point(ts: Timestamp, value: f64) -> Item {
        Item {
            ts,
            first: value,
            min: value,
            max: value,
            last: value,
            mean: value,
            weight: 1,
        }
    }

    /// A rollup bucket of `count` samples; its first and last value are its mean.
    pub fn bucket(ts: Timestamp, min: f64, max: f64, mean: f64, count: u64) -> Item {
        Item {
            ts,
            first: mean,
            min,
            max,
            last: mean,
            mean,
            weight: count,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum M4Error {
    /// `px` is 0 or above [`MAX_PX`].
    BadWidth(u32),
    /// `from` is not before `to`.
    EmptyRange,
    /// An item is earlier than the previous one.
    Unordered,
}

impl fmt::Display for M4Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            M4Error::BadWidth(px) => write!(f, "pixel width {px} is not in 1..={MAX_PX}"),
            M4Error::EmptyRange => f.write_str("the range is empty"),
            M4Error::Unordered => f.write_str("items are not in time order"),
        }
    }
}

impl std::error::Error for M4Error {}

/// Builds the envelope of one range from items in time order.
#[derive(Debug, Clone)]
pub struct M4Builder {
    from: i64,
    span: i128,
    px: u32,
    last_ts: Option<Timestamp>,
    columns: Vec<Column>,
    /// The weighted sum and the weight of the last column's samples.
    sum: f64,
    weight: f64,
}

impl M4Builder {
    pub fn new(from: Timestamp, to: Timestamp, px: u32) -> Result<M4Builder, M4Error> {
        if px == 0 || px > MAX_PX {
            return Err(M4Error::BadWidth(px));
        }
        if from >= to {
            return Err(M4Error::EmptyRange);
        }
        Ok(M4Builder {
            from: from.micros(),
            span: i128::from(to.micros()) - i128::from(from.micros()),
            px,
            last_ts: None,
            columns: Vec::new(),
            sum: 0.0,
            weight: 0.0,
        })
    }

    /// The column of `ts`, or `None` outside the range.
    pub fn column_of(&self, ts: Timestamp) -> Option<u32> {
        let offset = i128::from(ts.micros()) - i128::from(self.from);
        if offset < 0 || offset >= self.span {
            return None;
        }
        u32::try_from(offset * i128::from(self.px) / self.span).ok()
    }

    /// Adds an item; items outside the range are ignored, NaN values are skipped.
    pub fn push(&mut self, item: Item) -> Result<(), M4Error> {
        if self.last_ts.is_some_and(|t| item.ts < t) {
            return Err(M4Error::Unordered);
        }
        self.last_ts = Some(item.ts);
        let Some(index) = self.column_of(item.ts) else {
            return Ok(());
        };
        if [item.first, item.min, item.max, item.last, item.mean]
            .iter()
            .any(|v| v.is_nan())
        {
            return Ok(());
        }
        let count = item.weight.max(1);
        let weight = count as f64;
        match self.columns.last_mut() {
            Some(c) if c.index == index => {
                c.min = c.min.min(item.min);
                c.max = c.max.max(item.max);
                c.last = item.last;
                self.sum += item.mean * weight;
                self.weight += weight;
                c.mean = column_mean(self.sum, self.weight, c.min, c.max);
                c.count = c.count.saturating_add(count);
            }
            _ => {
                self.sum = item.mean * weight;
                self.weight = weight;
                self.columns.push(Column {
                    index,
                    first: item.first,
                    min: item.min,
                    max: item.max,
                    last: item.last,
                    mean: column_mean(self.sum, self.weight, item.min, item.max),
                    count,
                });
            }
        }
        Ok(())
    }

    pub fn finish(self) -> Vec<Column> {
        self.columns
    }
}

/// The mean of a column from its weighted sum and weight, clamped to `[min, max]` (a sum of huge values may
/// overflow to an infinity, and infinities of both signs give NaN: the clamp and the fallback keep the mean
/// finite and within the column).
fn column_mean(sum: f64, weight: f64, min: f64, max: f64) -> f64 {
    let mean = sum / weight;
    if mean.is_nan() {
        min
    } else {
        mean.clamp(min, max)
    }
}

/// The envelope of `items` (in time order) over `[from, to)` in `px` columns.
pub fn m4(
    from: Timestamp,
    to: Timestamp,
    px: u32,
    items: impl IntoIterator<Item = Item>,
) -> Result<Vec<Column>, M4Error> {
    let mut builder = M4Builder::new(from, to, px)?;
    for item in items {
        builder.push(item)?;
    }
    Ok(builder.finish())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use perfy_testkit::{Rng, check};

    fn ts(us: i64) -> Timestamp {
        Timestamp::from_micros(us)
    }

    /// The naive envelope: for each column, scan every item and test the column bounds
    /// `c * span <= (ts - from) * px < (c + 1) * span`.
    pub(crate) fn naive(from: i64, to: i64, px: u32, items: &[Item]) -> Vec<Column> {
        let span = i128::from(to) - i128::from(from);
        let mut out = Vec::new();
        for c in 0..px {
            let inside: Vec<&Item> = items
                .iter()
                .filter(|i| {
                    let scaled = (i128::from(i.ts.micros()) - i128::from(from)) * i128::from(px);
                    scaled >= i128::from(c) * span && scaled < (i128::from(c) + 1) * span
                })
                .collect();
            let (Some(first), Some(last)) = (inside.first(), inside.last()) else {
                continue;
            };
            let min = inside.iter().map(|i| i.min).fold(f64::INFINITY, f64::min);
            let max = inside
                .iter()
                .map(|i| i.max)
                .fold(f64::NEG_INFINITY, f64::max);
            let (mut sum, mut weight, mut count) = (0.0, 0.0, 0u64);
            for i in &inside {
                let w = i.weight.max(1) as f64;
                sum += i.mean * w;
                weight += w;
                count = count.saturating_add(i.weight.max(1));
            }
            out.push(Column {
                index: c,
                first: first.first,
                min,
                max,
                last: last.last,
                mean: column_mean(sum, weight, min, max),
                count,
            });
        }
        out
    }

    /// Random points in time order, with bursts, gaps and repeated timestamps.
    fn random_items(rng: &mut Rng, from: i64, to: i64) -> Vec<Item> {
        let n = rng.below(400) as usize;
        let mut t = from - rng.range_i64(0, 50);
        let mut v = rng.range_i64(-1000, 1000) as f64;
        let mut items = Vec::with_capacity(n);
        for _ in 0..n {
            t += match rng.below(10) {
                0 => 0,
                1 => rng.range_i64(1, (to - from).max(2)),
                _ => rng.range_i64(1, ((to - from) / 100).max(2)),
            };
            v += if rng.chance(0.03) {
                rng.range_i64(-1_000_000, 1_000_000) as f64
            } else {
                rng.range_i64(-5, 5) as f64
            };
            items.push(Item::point(ts(t), v));
        }
        items
    }

    #[test]
    fn envelopes_equal_the_naive_oracle_and_keep_their_properties() {
        check("m4-oracle", 1_000, |rng, _| {
            let from = rng.range_i64(-1_000_000, 1_000_000);
            let to = from + rng.range_i64(1, 10_000_000);
            let px = [1, 2, 3, 7, 100, 1920, MAX_PX][rng.below(7) as usize];
            let items = random_items(rng, from, to);
            let columns =
                m4(ts(from), ts(to), px, items.iter().copied()).map_err(|e| e.to_string())?;
            let expected = naive(from, to, px, &items);
            if columns != expected {
                return Err(format!(
                    "px {px} over [{from}, {to}): differs from the oracle"
                ));
            }
            if columns.len() > px as usize {
                return Err("more columns than pixels".to_owned());
            }
            if columns.windows(2).any(|w| w[0].index >= w[1].index)
                || columns.iter().any(|c| c.index >= px)
            {
                return Err("column indices not increasing within 0..px".to_owned());
            }
            for c in &columns {
                if !(c.min <= c.first && c.first <= c.max && c.min <= c.last && c.last <= c.max) {
                    return Err(format!(
                        "column {}: min <= first, last <= max violated",
                        c.index
                    ));
                }
                if !(c.min <= c.mean && c.mean <= c.max) {
                    return Err(format!("column {}: min <= mean <= max violated", c.index));
                }
            }
            let inside: Vec<f64> = items
                .iter()
                .filter(|i| i.ts.micros() >= from && i.ts.micros() < to)
                .map(|i| i.min)
                .collect();
            let global_min = inside.iter().copied().fold(f64::INFINITY, f64::min);
            let global_max = inside.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let kept_min = columns.iter().map(|c| c.min).fold(f64::INFINITY, f64::min);
            let kept_max = columns
                .iter()
                .map(|c| c.max)
                .fold(f64::NEG_INFINITY, f64::max);
            if (global_min, global_max) != (kept_min, kept_max) {
                return Err("global extremes not kept".to_owned());
            }
            Ok(())
        });
    }

    #[test]
    fn one_column_per_item_when_items_are_sparse() {
        let items: Vec<Item> = (0..4).map(|i| Item::point(ts(i * 10), i as f64)).collect();
        let columns = m4(ts(0), ts(40), 4, items).expect("m4");
        assert_eq!(columns.len(), 4);
        assert_eq!(
            columns[2],
            Column {
                index: 2,
                first: 2.0,
                min: 2.0,
                max: 2.0,
                last: 2.0,
                mean: 2.0,
                count: 1,
            }
        );
    }

    /// UIR-D16 (i): a column's mean weighs each raw sample once and each rollup bucket by its sample count.
    #[test]
    fn the_column_mean_weighs_samples_and_buckets_by_their_counts() {
        let raw = [1.0, 2.0, 6.0].map(|v| Item::point(ts(0), v));
        let columns = m4(ts(0), ts(10), 1, raw).expect("m4");
        assert_eq!(columns[0].mean, 3.0);
        assert_eq!(columns[0].last, 6.0, "the last value is not the mean");
        // 3 samples of mean 10 and 1 sample of 2: (30 + 2) / 4 = 8, not the mean of the two buckets (6).
        let buckets = [
            Item::bucket(ts(0), 9.0, 11.0, 10.0, 3),
            Item::bucket(ts(1), 2.0, 2.0, 2.0, 1),
        ];
        let columns = m4(ts(0), ts(10), 1, buckets).expect("m4");
        assert_eq!(columns[0].mean, 8.0);
        assert_eq!((columns[0].min, columns[0].max), (2.0, 11.0));
    }

    /// POWER-COVERAGE: a column counts its samples, one per raw sample and a rollup bucket's count, so that a partly
    /// filled bucket covers only the time of its samples.
    #[test]
    fn a_column_counts_its_samples() {
        let raw = [1.0, 2.0, 6.0].map(|v| Item::point(ts(0), v));
        assert_eq!(m4(ts(0), ts(10), 1, raw).expect("m4")[0].count, 3);
        let buckets = [
            Item::bucket(ts(0), 9.0, 11.0, 10.0, 3),
            Item::bucket(ts(5), 2.0, 2.0, 2.0, 40),
            Item::bucket(ts(6), 2.0, 2.0, 2.0, 0),
        ];
        let columns = m4(ts(0), ts(10), 2, buckets).expect("m4");
        assert_eq!(
            columns.iter().map(|c| c.count).collect::<Vec<_>>(),
            [3, 41],
            "a bucket of count 0 counts as one, as in the mean"
        );
        let full = [u64::MAX, 5].map(|n| Item::bucket(ts(0), 1.0, 1.0, 1.0, n));
        assert_eq!(m4(ts(0), ts(10), 1, full).expect("m4")[0].count, u64::MAX);
    }

    #[test]
    fn the_column_mean_stays_finite_and_within_its_extremes() {
        let huge = [f64::MAX; 3].map(|v| Item::point(ts(0), v));
        let columns = m4(ts(0), ts(10), 1, huge).expect("m4");
        assert_eq!(columns[0].mean, f64::MAX, "an overflowing sum is clamped");
        let mixed = [f64::MAX, -f64::MAX, f64::MAX, -f64::MAX].map(|v| Item::point(ts(0), v));
        let columns = m4(ts(0), ts(10), 1, mixed).expect("m4");
        assert!(columns[0].mean.is_finite());
        let same = m4(ts(0), ts(10), 1, [Item::point(ts(0), 0.1); 7]).expect("m4");
        assert_eq!(
            same[0].mean, 0.1,
            "the clamp keeps a rounded mean within the extremes"
        );
    }

    #[test]
    fn a_spike_survives_any_width() {
        let mut items: Vec<Item> = (0..10_000).map(|i| Item::point(ts(i), 1.0)).collect();
        items[7_777] = Item::point(ts(7_777), 1e9);
        for px in [1, 3, 640, MAX_PX] {
            let columns = m4(ts(0), ts(10_000), px, items.iter().copied()).expect("m4");
            assert!(columns.iter().any(|c| c.max == 1e9), "px {px}");
        }
    }

    #[test]
    fn bad_requests_are_refused() {
        assert_eq!(m4(ts(0), ts(1), 0, []).err(), Some(M4Error::BadWidth(0)));
        assert_eq!(
            m4(ts(0), ts(1), MAX_PX + 1, []).err(),
            Some(M4Error::BadWidth(MAX_PX + 1))
        );
        assert_eq!(m4(ts(1), ts(1), 1, []).err(), Some(M4Error::EmptyRange));
        let unordered = [Item::point(ts(5), 0.0), Item::point(ts(4), 0.0)];
        assert_eq!(
            m4(ts(0), ts(10), 1, unordered).err(),
            Some(M4Error::Unordered)
        );
    }

    #[test]
    fn extreme_ranges_do_not_overflow() {
        let columns = m4(
            ts(i64::MIN),
            ts(i64::MAX),
            MAX_PX,
            [
                Item::point(ts(i64::MIN), 1.0),
                Item::point(ts(0), 2.0),
                Item::point(ts(i64::MAX - 1), 3.0),
            ],
        )
        .expect("m4");
        assert_eq!(
            columns.iter().map(|c| c.index).collect::<Vec<_>>(),
            [0, MAX_PX / 2, MAX_PX - 1]
        );
    }
}
