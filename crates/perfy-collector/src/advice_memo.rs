//! The Advice worker's memo of sealed process blocks (item 503, F3 of
//! `docs/design/review-notes/performance-hunt-2026-12-20.md`).
//!
//! An evaluation reads the process rows of up to [`crate::advice_cmd::STRESS_BLOCKS_MAX`] four-hour blocks through
//! [`crate::advice_cmd::StressHours`] and computes from each, per UTC hour, the stress-tool seconds ([`HourRows`])
//! and D4's commit holders ([`HourHolders`], DEC-206). Most of these blocks are sealed, and the next evaluation read
//! them again. The memo keeps, for each block that an evaluation read whole (no error, no interruption, every stored
//! block of the range decoded), those per-hour results with what they were computed from ([`BlockKey`]):
//!
//! - the identity of the analysed group's stored blocks of the range ([`ProcBlockId`]: row id, start, counts and
//!   blob length, read without the blob);
//! - D4's wanted seconds of the block ([`crate::advice_cmd::SecondSet::members_in`]).
//!
//! A later evaluation uses the kept results of a block instead of reading it only when the block lies before the
//! analysed group's sealed-until mark in its snapshot, and its stored identity and its wanted seconds are those
//! kept: a read would then give the same results, since `advice_cmd::stress_hours` depends only on the analysed
//! group's rows of the block, on their instances (whose image and PID never change, and which retention keeps while
//! a stored block names them) and on the wanted seconds. A sealed block is never rewritten with other values
//! (`perfy_store::proc_query::sealed_blocks`, storage.md §7). A kept block counts as a block read toward the
//! evaluation's bound ([`crate::advice_cmd::STRESS_BLOCKS_MAX`]), so an evaluation refuses the same hours and writes
//! the same Inputs text as one without the memo (tests in `advice_memo_tests.rs`).
//!
//! Exception: a kept block whose stored bytes are damaged in place, its row id, start, counts and length unchanged
//! (the identity reads only the record, not the blob's pages), keeps its key, so the memo answers it as it read it,
//! where a read now finds it undecodable or unreadable. That lasts until retention deletes the block, the cut of old
//! blocks or the byte bound drops it, or the service restarts with an empty memo (test
//! `a_kept_block_damaged_in_place_is_answered_as_it_was_read`).
//!
//! Bound: [`MEMO_BYTES_MAX`] bytes counted on the heap (the blocks are kept in boxed slices, so the count is that of
//! their allocations and of their entries in the map, the map's spare node room and the allocator's own overhead
//! aside); beyond it the oldest blocks go first. Each evaluation first drops the blocks older than any evaluation
//! reads, counted from the earlier of its time and the service's clock ([`StressMemo::forget_before`],
//! [`first_hour_read`], `advice_cmd::evaluate_kept`).

use crate::advice_cmd::{HourHolders, HourRows, STRESS_BLOCK_HOURS};
use perfy_analyze::advice::inputs::CommitHolder;
use perfy_model::time::Timestamp;
use perfy_store::proc_query::ProcBlockId;
use std::collections::{BTreeMap, HashMap};
use std::mem::{size_of, size_of_val};
use std::sync::{Mutex, MutexGuard};

/// Heap bytes the memo keeps at most [P]. A block took about 1.2 KiB on the 14-day measure store (34 KiB for its 28
/// blocks, docs/dev/overhead.md §8.6). The largest, by [`Kept::bytes`] with 64-byte image names (test
/// `the_largest_blocks_count_the_bytes_the_bound_states`):
///
/// - one stress tool in every second, every second wanted: 347,776 bytes (24 per second), so 48 such blocks take
///   16,693,248 bytes and fit;
/// - the tool in all but 22 seconds an hour, whose holders are D4's 64 images an hour: 388,672 bytes, so 43 of them
///   (D4's 7 days span at most 43 blocks) take 16,712,896 bytes, and any further block makes the memo drop its
///   oldest;
/// - another tool image in every second (a stress tool started under a new name each second): 1,497,896 bytes, about
///   11 blocks within the bound.
pub const MEMO_BYTES_MAX: usize = 16 << 20;

const HOUR_US: i64 = 3_600_000_000;
const DAY_US: i64 = 24 * HOUR_US;

/// The first UTC hour whose process rows an evaluation as of `now` may read: the start of the UTC day
/// [`crate::workload_cmd::WORKLOAD_DAYS`] days before `now` (H1-01 and the cross scan read whole UTC days of the
/// telemetry window; D4's 7 days lie within it), one more day before as a margin.
pub(crate) fn first_hour_read(now: Timestamp) -> i64 {
    let back = crate::workload_cmd::WORKLOAD_DAYS
        .saturating_add(1)
        .saturating_mul(DAY_US);
    now.micros()
        .saturating_sub(back)
        .div_euclid(DAY_US)
        .saturating_mul(24)
}

/// What the results of one block were computed from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BlockKey {
    /// The analysed group's stored blocks of the range, in block order.
    pub rows: Vec<ProcBlockId>,
    /// D4's wanted seconds of the block: bit `k % 64` of word `k / 64` is the block's second `k`; no trailing zero
    /// word, so that two keys with the same seconds are equal.
    pub wanted: Vec<u64>,
}

/// A stress-tool second of a kept hour: the second (since 1970), the index of its image and its private bytes.
type ToolSecond = (i64, u32, u64);
/// A kept holder image: its key (the lower-case name), its name and its summed share.
type HolderImage = (Box<str>, Box<str>, f64);

/// One kept block, in boxed slices whose heap bytes are counted exactly.
struct Kept {
    rows: Box<[ProcBlockId]>,
    wanted: Box<[u64]>,
    /// The images of the block's stress-tool seconds, each once.
    images: Box<[Box<str>]>,
    /// Per hour of the block: its stress-tool seconds, by second.
    tools: Box<[Box<[ToolSecond]>]>,
    /// Per hour of the block: D4's holders, their seconds and their images by key.
    holders: Box<[(u64, Box<[HolderImage]>)]>,
}

impl Kept {
    /// The compact form of one block's results; `None` when an index does not fit (never with real data).
    fn of(key: BlockKey, hours: &[HourRows], holders: &[HourHolders]) -> Option<Kept> {
        let mut images: Vec<Box<str>> = Vec::new();
        // Each image's slot, found once per second in a map (a block may name a new image each second).
        let mut slots: HashMap<&str, u32> = HashMap::new();
        let mut tools: Vec<Box<[ToolSecond]>> = Vec::with_capacity(hours.len());
        for hour in hours {
            let mut seconds: Vec<ToolSecond> = Vec::with_capacity(hour.len());
            for (second, holder) in hour {
                let slot = match slots.get(holder.image.as_str()) {
                    Some(slot) => *slot,
                    None => {
                        let slot = u32::try_from(images.len()).ok()?;
                        images.push(holder.image.as_str().into());
                        slots.insert(holder.image.as_str(), slot);
                        slot
                    }
                };
                seconds.push((*second, slot, holder.bytes));
            }
            seconds.sort_unstable_by_key(|s| s.0);
            tools.push(seconds.into_boxed_slice());
        }
        let holders = holders
            .iter()
            .map(|h| {
                let images: Vec<HolderImage> = h
                    .images
                    .iter()
                    .map(|(key, (name, share))| (key.as_str().into(), name.as_str().into(), *share))
                    .collect();
                (h.seconds, images.into_boxed_slice())
            })
            .collect();
        Some(Kept {
            rows: key.rows.into_boxed_slice(),
            wanted: key.wanted.into_boxed_slice(),
            images: images.into_boxed_slice(),
            tools: tools.into_boxed_slice(),
            holders,
        })
    }

    /// The results as a read gives them; `None` when an image index is out of range (never: [`Kept::of`] wrote it).
    fn results(&self) -> Option<(Vec<HourRows>, Vec<HourHolders>)> {
        let mut hours = Vec::with_capacity(self.tools.len());
        for seconds in &self.tools {
            let mut rows = HourRows::with_capacity(seconds.len());
            for &(second, index, bytes) in seconds.iter() {
                let image = self.images.get(usize::try_from(index).ok()?)?;
                rows.insert(
                    second,
                    CommitHolder {
                        image: image.to_string(),
                        bytes,
                    },
                );
            }
            hours.push(rows);
        }
        let holders = self
            .holders
            .iter()
            .map(|(seconds, images)| HourHolders {
                seconds: *seconds,
                images: images
                    .iter()
                    .map(|(key, name, share)| (key.to_string(), (name.to_string(), *share)))
                    .collect(),
            })
            .collect();
        Some((hours, holders))
    }

    fn same_key(&self, key: &BlockKey) -> bool {
        *self.rows == *key.rows && *self.wanted == *key.wanted
    }

    /// The heap bytes of the block and the size of its entry in the memo's map.
    fn bytes(&self) -> usize {
        let text = |s: &str| s.len();
        let sum = |a: usize, b: usize| a.saturating_add(b);
        [
            size_of::<(i64, (Kept, usize))>(),
            size_of_val(&*self.rows),
            size_of_val(&*self.wanted),
            size_of_val(&*self.images),
            self.images.iter().map(|s| text(s)).fold(0, sum),
            size_of_val(&*self.tools),
            self.tools.iter().map(|t| size_of_val(&**t)).fold(0, sum),
            size_of_val(&*self.holders),
            self.holders
                .iter()
                .map(|(_, images)| {
                    images
                        .iter()
                        .map(|(key, name, _)| text(key).saturating_add(text(name)))
                        .fold(size_of_val(&**images), sum)
                })
                .fold(0, sum),
        ]
        .into_iter()
        .fold(0, sum)
    }
}

#[derive(Default)]
struct MemoState {
    /// By the block's first UTC hour.
    blocks: BTreeMap<i64, (Kept, usize)>,
    /// The bytes counted of `blocks`.
    bytes: usize,
}

impl MemoState {
    fn remove(&mut self, first: i64) {
        if let Some((_, bytes)) = self.blocks.remove(&first) {
            self.bytes = self.bytes.saturating_sub(bytes);
        }
    }
}

/// The memo of sealed process blocks that the Advice worker keeps across its evaluations (one evaluation at a time
/// borrows it; see the module documentation).
pub struct StressMemo {
    state: Mutex<MemoState>,
    bound: usize,
    /// Lookups that found no block kept for their key: blocks the evaluations read from the store.
    #[cfg(test)]
    misses: std::sync::atomic::AtomicUsize,
}

impl Default for StressMemo {
    fn default() -> Self {
        StressMemo::with_bound(MEMO_BYTES_MAX)
    }
}

impl StressMemo {
    /// A memo that keeps at most `bound` bytes counted on the heap.
    pub(crate) fn with_bound(bound: usize) -> StressMemo {
        StressMemo {
            state: Mutex::default(),
            bound,
            #[cfg(test)]
            misses: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// The state; after a panic while it was held, emptied (its blocks are read again).
    fn state(&self) -> MutexGuard<'_, MemoState> {
        match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => {
                let mut state = poisoned.into_inner();
                *state = MemoState::default();
                self.state.clear_poison();
                state
            }
        }
    }

    /// The kept results of the block that starts at the UTC hour `first`, when they were computed from `key`.
    pub(crate) fn get(
        &self,
        first: i64,
        key: &BlockKey,
    ) -> Option<(Vec<HourRows>, Vec<HourHolders>)> {
        let found = self
            .state()
            .blocks
            .get(&first)
            .filter(|(kept, _)| kept.same_key(key))
            .and_then(|(kept, _)| kept.results());
        #[cfg(test)]
        if found.is_none() {
            self.misses
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        found
    }

    /// Keeps the results of one whole read of the block that starts at the UTC hour `first`, in place of what was
    /// kept for it, then drops the oldest blocks while the memo holds more than its bound.
    pub(crate) fn keep(
        &self,
        first: i64,
        key: BlockKey,
        hours: &[HourRows],
        holders: &[HourHolders],
    ) {
        let kept = Kept::of(key, hours, holders);
        let mut state = self.state();
        state.remove(first);
        let Some(kept) = kept else {
            return;
        };
        let bytes = kept.bytes();
        if bytes > self.bound {
            return;
        }
        state.blocks.insert(first, (kept, bytes));
        state.bytes = state.bytes.saturating_add(bytes);
        while state.bytes > self.bound {
            let Some((&oldest, _)) = state.blocks.first_key_value() else {
                break;
            };
            state.remove(oldest);
        }
    }

    /// Drops the blocks whose hours all lie before the UTC hour `hour`.
    pub(crate) fn forget_before(&self, hour: i64) {
        let mut state = self.state();
        let old: Vec<i64> = state
            .blocks
            .keys()
            .take_while(|first| first.saturating_add(STRESS_BLOCK_HOURS) <= hour)
            .copied()
            .collect();
        for first in old {
            state.remove(first);
        }
    }

    /// The bytes counted of the blocks kept.
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.state().bytes
    }

    /// The first UTC hours of the blocks kept.
    #[cfg(test)]
    pub(crate) fn blocks(&self) -> Vec<i64> {
        self.state().blocks.keys().copied().collect()
    }

    /// Lookups so far that found no block kept for their key (the blocks then read from the store).
    #[cfg(test)]
    pub(crate) fn misses(&self) -> usize {
        self.misses.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::{Rng, check};

    /// The per-hour results of one block.
    type Results = (Vec<HourRows>, Vec<HourHolders>);

    fn id(id: i64) -> ProcBlockId {
        ProcBlockId {
            id,
            block_start: id * 4 * HOUR_US,
            tick_count: 14_400,
            row_count: 100_000,
            bytes: 300_000,
        }
    }

    fn key(rows: &[i64], wanted: &[u64]) -> BlockKey {
        BlockKey {
            rows: rows.iter().map(|r| id(*r)).collect(),
            wanted: wanted.to_vec(),
        }
    }

    /// Random results of one block: per hour, stress-tool seconds of a few images and holders with shares.
    fn results(rng: &mut Rng, first: i64) -> Results {
        let images = ["prime95.exe", "OCCT.exe", "y-cruncher.exe", "Prime95.exe"];
        let hours = (0..STRESS_BLOCK_HOURS)
            .map(|h| {
                let start = (first + h) * 3600;
                (0..rng.range_i64(0, 40))
                    .map(|_| {
                        let image = images[rng.range_i64(0, 3) as usize];
                        (
                            start + rng.range_i64(0, 3599),
                            CommitHolder {
                                image: image.to_owned(),
                                bytes: rng.range_i64(0, 1 << 40) as u64,
                            },
                        )
                    })
                    .collect()
            })
            .collect();
        let holders = (0..STRESS_BLOCK_HOURS)
            .map(|_| HourHolders {
                seconds: rng.range_i64(0, 3600) as u64,
                images: (0..rng.range_i64(0, 70))
                    .map(|k| {
                        (
                            format!("svc{k}.exe"),
                            (format!("Svc{k}.exe"), rng.unit_f64() * 100.0),
                        )
                    })
                    .collect(),
            })
            .collect();
        (hours, holders)
    }

    /// Item 503: what the memo gives back for a block equals what it kept, for random stress-tool seconds and
    /// holders.
    #[test]
    fn a_kept_block_gives_back_the_results_it_kept() {
        check("advice-memo-round-trip", 64, |rng, _| {
            let memo = StressMemo::default();
            let (hours, holders) = results(rng, 1000);
            memo.keep(1000, key(&[7], &[5]), &hours, &holders);
            match memo.get(1000, &key(&[7], &[5])) {
                Some(got) if got == (hours.clone(), holders.clone()) => Ok(()),
                other => Err(format!("{other:?} against {hours:?} {holders:?}")),
            }
        });
    }

    /// Item 503: a block is given back only for the stored rows and the wanted seconds it was kept for.
    #[test]
    fn a_kept_block_is_given_back_only_for_the_same_rows_and_wanted_seconds() {
        let memo = StressMemo::default();
        let (hours, holders) = results(&mut Rng::new(1), 1000);
        memo.keep(1000, key(&[7], &[5]), &hours, &holders);
        let misses = [
            (1004, key(&[7], &[5])),
            (1000, key(&[8], &[5])),
            (1000, key(&[], &[5])),
            (1000, key(&[7, 8], &[5])),
            (1000, key(&[7], &[])),
            (1000, key(&[7], &[5, 1])),
        ];
        let given: Vec<bool> = misses
            .iter()
            .map(|(first, k)| memo.get(*first, k).is_some())
            .collect();
        assert_eq!(given, [false; 6]);
    }

    /// Item 503: the memo counts at most its bound of bytes; beyond it the oldest blocks go first, and a block
    /// larger than the bound is not kept.
    #[test]
    fn the_memo_keeps_at_most_its_bound_of_bytes_dropping_the_oldest_blocks() {
        let mut rng = Rng::new(2);
        let blocks: Vec<(i64, Results)> = (0..12)
            .map(|k| (1000 + 4 * k, results(&mut rng, 1000 + 4 * k)))
            .collect();
        let sizes: Vec<usize> = blocks
            .iter()
            .map(|(first, (h, k))| {
                let one = StressMemo::default();
                one.keep(*first, key(&[1], &[]), h, k);
                one.bytes()
            })
            .collect();
        // Room for about five blocks.
        let bound = sizes.iter().take(5).sum::<usize>();
        let memo = StressMemo::with_bound(bound);
        for (first, (h, k)) in &blocks {
            memo.keep(*first, key(&[1], &[]), h, k);
        }
        let kept = memo.blocks();
        let counted: usize = blocks
            .iter()
            .zip(&sizes)
            .filter(|((first, _), _)| kept.contains(first))
            .map(|(_, s)| *s)
            .sum();
        let newest: Vec<i64> = blocks
            .iter()
            .map(|(first, _)| *first)
            .skip(blocks.len() - kept.len())
            .collect();
        assert_eq!(
            (memo.bytes() <= bound, memo.bytes(), kept.clone()),
            (true, counted, newest),
            "sizes {sizes:?}, bound {bound}"
        );
        let tiny = StressMemo::with_bound(sizes[0] - 1);
        tiny.keep(blocks[0].0, key(&[1], &[]), &blocks[0].1.0, &blocks[0].1.1);
        assert_eq!(
            (tiny.blocks(), tiny.bytes()),
            (vec![], 0),
            "larger than the bound"
        );
    }

    /// Item 503: the byte count of a block grows with what it keeps: 24 bytes per stress-tool second, the names of
    /// its images and holders, and the wanted seconds.
    #[test]
    fn the_byte_count_follows_what_a_block_keeps() {
        let hour = |n: i64| -> HourRows {
            (0..n)
                .map(|s| {
                    (
                        s,
                        CommitHolder {
                            image: "prime95.exe".to_owned(),
                            bytes: 1,
                        },
                    )
                })
                .collect()
        };
        let bytes = |n: i64, wanted: &[u64]| {
            let memo = StressMemo::default();
            let hours = vec![hour(n), HourRows::new(), HourRows::new(), HourRows::new()];
            let holders = vec![HourHolders::default(); 4];
            memo.keep(1000, key(&[1], wanted), &hours, &holders);
            memo.bytes()
        };
        let empty = bytes(0, &[]);
        assert_eq!(
            (
                bytes(3600, &[]) - empty,
                bytes(0, &[1; 225]) - empty,
                bytes(1, &[]) - empty
            ),
            (3600 * 24 + "prime95.exe".len() + 16, 225 * 8, 24 + 11 + 16)
        );
    }

    /// The bytes counted for one block of `seconds` stress-tool seconds an hour, the second `t` naming `image(t)`,
    /// with `holders` images of 64-byte names in each hour's holders and `wanted` words of wanted seconds.
    fn block_bytes(
        seconds: i64,
        image: impl Fn(i64) -> String,
        holders: usize,
        wanted: usize,
    ) -> usize {
        let hours: Vec<HourRows> = (0..STRESS_BLOCK_HOURS)
            .map(|h| {
                (0..seconds)
                    .map(|s| {
                        let t = h * 3600 + s;
                        (
                            t,
                            CommitHolder {
                                image: image(t),
                                bytes: 1,
                            },
                        )
                    })
                    .collect()
            })
            .collect();
        let holders: Vec<HourHolders> = (0..STRESS_BLOCK_HOURS)
            .map(|_| HourHolders {
                seconds: 22,
                images: (0..holders)
                    .map(|k| {
                        let name = format!("{k:0>60}.exe");
                        (name.clone(), (name, 1.0))
                    })
                    .collect(),
            })
            .collect();
        let memo = StressMemo::default();
        memo.keep(1000, key(&[1], &vec![u64::MAX; wanted]), &hours, &holders);
        memo.bytes()
    }

    /// Item 503: the largest blocks count the bytes that [`MEMO_BYTES_MAX`] states (64-byte image names): one stress
    /// tool in every second with every second wanted; the tool in all but 22 seconds an hour, whose holders are 64
    /// images an hour; another tool image in every second.
    #[test]
    fn the_largest_blocks_count_the_bytes_the_bound_states() {
        let tool = |_: i64| format!("{}.exe", "x".repeat(60));
        let renamed = |t: i64| format!("{t:0>60}.exe");
        assert_eq!(
            (
                block_bytes(3600, tool, 0, 225),
                block_bytes(3578, tool, 64, 225),
                block_bytes(3600, renamed, 0, 0)
            ),
            (347_776, 388_672, 1_497_896)
        );
    }

    /// Item 503: each evaluation drops the blocks older than any evaluation reads: those whose hours all lie before
    /// the UTC day 31 days before its time.
    #[test]
    fn blocks_older_than_any_evaluation_reads_are_dropped() {
        let memo = StressMemo::default();
        let now = Timestamp::from_secs(1_791_936_000 + 13 * 3600);
        let first = first_hour_read(now);
        assert_eq!(
            first,
            (1_791_936_000 - 31 * 86_400) / 3600,
            "the day's start"
        );
        let (h, k) = results(&mut Rng::new(3), first);
        for block in [first - 8, first - 4, first - 3, first, first + 400] {
            memo.keep(block, key(&[1], &[]), &h, &k);
        }
        memo.forget_before(first);
        assert_eq!(memo.blocks(), [first - 3, first, first + 400]);
    }
}
