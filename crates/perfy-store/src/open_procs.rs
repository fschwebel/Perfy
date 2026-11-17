//! The process ticks of one group in the open block, packed in memory (V5, docs/dev/overhead.md).
//!
//! As `ProcTick` values, a row costs about 104 bytes, and a 4 h block of ticks with up to 24 rows each took
//! up to 36 MB. Staged ticks are therefore packed in segments of [`SEGMENT_TICKS`] ticks, with the process
//! section codec of the stage blob at its current version ([`crate::procs`]: every field of a row, `in_run`
//! included; about 10-15 bytes per row); the ticks not yet staged (at most one stage interval) stay unpacked. A tick the stage codec cannot carry back (more than
//! `MAX_ROWS` rows, which the writer never attaches) stays unpacked as well.
//!
//! This form lives only in memory: stage rows and process blocks are unchanged. Readers decode one segment at
//! a time ([`OpenProcs::for_each`]) or the ticks of a range ([`OpenProcs::range`]).
//!
//! Packed segments are immutable and held through an `Arc` (V5.10), so a clone of the ticks (a version of the
//! readers' shared open block) copies the unpacked tail and shares the segments.
//!
//! A packed segment that fails to decode is an error for every walk (CR-R5-F01, BC-152), never an empty
//! segment: the seal then fails and keeps the stage rows, instead of committing a block without those ticks.

use crate::bytes::{DecodeError, Reader, Writer};
use crate::procs::{
    ProcBlockError, ProcTick, ProcTicks, STAGE_RENDER_VERSION, decode_stage_ticks,
    encode_stage_ticks,
};
use perfy_model::process::MAX_ROWS;
use perfy_model::time::Timestamp;
use std::sync::Arc;

/// Ticks per packed segment (about a minute of a 1 s group).
pub const SEGMENT_TICKS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Packed {
        first: Timestamp,
        last: Timestamp,
        ticks: usize,
        /// Process rows of the ticks (a tick without rows counts as one), kept so that counting needs no decode.
        rows: usize,
        bytes: Vec<u8>,
    },
    Raw(Vec<ProcTick>),
}

/// The rows of `ticks` as the writer's bounds count them: a tick without rows counts as one.
fn row_count(ticks: &[ProcTick]) -> usize {
    ticks.iter().map(|t| t.rows.len().max(1)).sum()
}

impl Segment {
    fn pack(ticks: Vec<ProcTick>) -> Segment {
        let (Some(first), Some(last)) = (ticks.first(), ticks.last()) else {
            return Segment::Raw(ticks);
        };
        if ticks.iter().any(|t| t.rows.len() > MAX_ROWS) {
            return Segment::Raw(ticks);
        }
        let mut w = Writer::new();
        encode_stage_ticks(&ticks, &mut w);
        let mut bytes = w.into_vec();
        bytes.shrink_to_fit();
        Segment::Packed {
            first: first.tick,
            last: last.tick,
            ticks: ticks.len(),
            rows: row_count(&ticks),
            bytes,
        }
    }

    fn rows(&self) -> usize {
        match self {
            Segment::Packed { rows, .. } => *rows,
            Segment::Raw(t) => row_count(t),
        }
    }

    fn ticks(&self) -> usize {
        match self {
            Segment::Packed { ticks, .. } => *ticks,
            Segment::Raw(t) => t.len(),
        }
    }

    fn bounds(&self) -> Option<(Timestamp, Timestamp)> {
        match self {
            Segment::Packed { first, last, .. } => Some((*first, *last)),
            Segment::Raw(t) => Some((t.first()?.tick, t.last()?.tick)),
        }
    }

    /// The ticks of the segment. A packed segment must decode to exactly its ticks with every byte used;
    /// anything else is an error (the round-trip tests rule it out for what [`Segment::pack`] writes, so it
    /// means that the stage process codec changed without `pack`).
    fn unpack(&self) -> Result<Vec<ProcTick>, DecodeError> {
        match self {
            Segment::Packed { ticks, bytes, .. } => {
                let mut budget = ticks.saturating_mul(MAX_ROWS);
                let mut r = Reader::new(bytes);
                let decoded =
                    decode_stage_ticks(&mut r, *ticks, &mut budget, STAGE_RENDER_VERSION)?;
                r.finish()?;
                if decoded.len() != *ticks {
                    return Err(DecodeError::Invalid("packed process segment: tick count"));
                }
                Ok(decoded)
            }
            Segment::Raw(t) => Ok(t.clone()),
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Segment::Packed { bytes, .. } => bytes.capacity(),
            Segment::Raw(t) => vec_heap_bytes(t),
        }
    }
}

/// The heap bytes of a vector of ticks: its capacity and the capacity of each tick's rows.
fn vec_heap_bytes(ticks: &Vec<ProcTick>) -> usize {
    ticks.capacity() * std::mem::size_of::<ProcTick>()
        + ticks
            .iter()
            .map(|t| t.rows.capacity() * std::mem::size_of::<crate::procs::ProcRow>())
            .sum::<usize>()
}

/// The ticks of an [`OpenProcs`] in a time range.
#[derive(Debug, Clone, Copy)]
pub struct ProcRange<'a> {
    procs: &'a OpenProcs,
    from: Timestamp,
    to: Timestamp,
}

impl ProcTicks for ProcRange<'_> {
    fn visit(&self, f: &mut dyn FnMut(&ProcTick)) -> Result<(), ProcBlockError> {
        Ok(self.procs.for_each_in(self.from, self.to, f)?)
    }
}

/// The process ticks of one group, in tick order: packed segments, then the unpacked tail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenProcs {
    segments: Vec<Arc<Segment>>,
    /// Ticks held in `segments`.
    packed: usize,
    tail: Vec<ProcTick>,
    /// Ticks staged, counted from the first one held.
    staged: usize,
}

impl OpenProcs {
    pub fn new() -> OpenProcs {
        OpenProcs::default()
    }

    /// Number of ticks.
    pub fn len(&self) -> usize {
        self.packed + self.tail.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn first_tick(&self) -> Option<Timestamp> {
        match self.segments.first() {
            Some(s) => s.bounds().map(|(first, _)| first),
            None => self.tail.first().map(|t| t.tick),
        }
    }

    pub fn last_tick(&self) -> Option<Timestamp> {
        match self.tail.last() {
            Some(t) => Some(t.tick),
            None => self.segments.last()?.bounds().map(|(_, last)| last),
        }
    }

    /// Appends a tick (the caller checks that it comes after the last one).
    pub fn push(&mut self, tick: ProcTick) {
        self.tail.push(tick);
    }

    /// Appends ticks that count as staged (restored from stage rows).
    pub fn restore(&mut self, ticks: &[ProcTick]) {
        self.tail.extend_from_slice(ticks);
        self.mark_staged();
    }

    /// The ticks not yet staged.
    pub fn pending(&self) -> &[ProcTick] {
        self.tail
            .get(self.staged.saturating_sub(self.packed)..)
            .unwrap_or_default()
    }

    /// Process rows (a tick without rows counts as one) of the ticks after `since` or not yet staged; a packed
    /// segment that ends after `since` counts whole (at most [`SEGMENT_TICKS`] ticks more), so no segment is
    /// decoded.
    pub fn rows_since(&self, since: Timestamp) -> usize {
        let packed: usize = self
            .segments
            .iter()
            .filter(|s| s.bounds().is_some_and(|(_, last)| last > since))
            .map(|s| s.rows())
            .sum();
        let pending = self.staged.saturating_sub(self.packed);
        let tail: usize = self
            .tail
            .iter()
            .enumerate()
            .filter(|(i, t)| *i >= pending || t.tick > since)
            .map(|(_, t)| t.rows.len().max(1))
            .sum();
        packed.saturating_add(tail)
    }

    /// Marks every tick as staged and packs the full segments of the tail.
    pub fn mark_staged(&mut self) {
        self.staged = self.len();
        while self.tail.len() >= SEGMENT_TICKS {
            let rest = self.tail.split_off(SEGMENT_TICKS);
            let segment = Segment::pack(std::mem::replace(&mut self.tail, rest));
            self.packed += segment.ticks();
            self.segments.push(Arc::new(segment));
        }
    }

    /// Calls `f` with the ticks in order, one segment decoded at a time; stops at a segment that does not
    /// decode.
    pub fn for_each(&self, mut f: impl FnMut(&ProcTick)) -> Result<(), DecodeError> {
        for s in &self.segments {
            match &**s {
                Segment::Raw(t) => t.iter().for_each(&mut f),
                packed => packed.unpack()?.iter().for_each(&mut f),
            }
        }
        self.tail.iter().for_each(f);
        Ok(())
    }

    /// Calls `f` with the ticks in `[from, to)`, one overlapping segment decoded at a time; stops at a
    /// segment that does not decode.
    pub fn for_each_in(
        &self,
        from: Timestamp,
        to: Timestamp,
        mut f: impl FnMut(&ProcTick),
    ) -> Result<(), DecodeError> {
        let mut inside = |t: &ProcTick| {
            if t.tick >= from && t.tick < to {
                f(t);
            }
        };
        for s in &self.segments {
            if s.bounds()
                .is_some_and(|(first, last)| last >= from && first < to)
            {
                match &**s {
                    Segment::Raw(t) => t.iter().for_each(&mut inside),
                    packed => packed.unpack()?.iter().for_each(&mut inside),
                }
            }
        }
        self.tail.iter().for_each(inside);
        Ok(())
    }

    /// The ticks in `[from, to)` as [`ProcTicks`], walked without unpacking them all at once.
    pub fn between(&self, from: Timestamp, to: Timestamp) -> ProcRange<'_> {
        ProcRange {
            procs: self,
            from,
            to,
        }
    }

    /// The ticks in `[from, to)`.
    pub fn range(&self, from: Timestamp, to: Timestamp) -> Result<Vec<ProcTick>, DecodeError> {
        let mut out = Vec::new();
        let inside = |t: &ProcTick| t.tick >= from && t.tick < to;
        for s in &self.segments {
            if s.bounds()
                .is_some_and(|(first, last)| last >= from && first < to)
            {
                out.extend(s.unpack()?.into_iter().filter(inside));
            }
        }
        out.extend(self.tail.iter().filter(|t| inside(t)).cloned());
        Ok(out)
    }

    /// Every tick.
    pub fn to_vec(&self) -> Result<Vec<ProcTick>, DecodeError> {
        let mut out = Vec::with_capacity(self.len());
        self.for_each(|t| out.push(t.clone()))?;
        Ok(out)
    }

    /// Removes the ticks at or before `last` and releases their memory; returns how many were removed. A
    /// straddling segment that does not decode is kept whole, so that the next walk over it fails as well.
    pub fn remove_through(&mut self, last: Timestamp) -> usize {
        let before = self.len();
        let whole = self
            .segments
            .iter()
            .take_while(|s| s.bounds().is_none_or(|(_, l)| l <= last))
            .count();
        self.segments.drain(..whole);
        if let Some(straddling) = self.segments.first()
            && straddling.bounds().is_some_and(|(first, _)| first <= last)
            && let Ok(ticks) = straddling.unpack()
        {
            let rest: Vec<ProcTick> = ticks.into_iter().filter(|t| t.tick > last).collect();
            self.segments[0] = Arc::new(Segment::pack(rest));
        }
        self.segments.retain(|s| s.ticks() > 0);
        self.segments.shrink_to_fit();
        self.packed = self.segments.iter().map(|s| s.ticks()).sum();
        if self.segments.is_empty() {
            let gone = self.tail.partition_point(|t| t.tick <= last);
            self.tail.drain(..gone);
            self.tail.shrink_to_fit();
        }
        let removed = before - self.len();
        self.staged = self.staged.saturating_sub(removed);
        removed
    }

    /// Bytes held on the heap (capacities), the shared segments included.
    pub fn heap_bytes(&self) -> usize {
        self.segments.capacity() * std::mem::size_of::<Arc<Segment>>()
            + self.shared_bytes()
            + vec_heap_bytes(&self.tail)
    }

    /// The part of [`OpenProcs::heap_bytes`] that clones share (the segments).
    pub fn shared_bytes(&self) -> usize {
        self.segments
            .iter()
            .map(|s| {
                std::mem::size_of::<Segment>() + 2 * std::mem::size_of::<usize>() + s.heap_bytes()
            })
            .sum()
    }

    /// Test seam (CR-R5-F01): drops the last byte of the first packed segment, so that it no longer decodes;
    /// `false` if no segment is packed.
    #[cfg(test)]
    pub(crate) fn corrupt_first_segment(&mut self) -> bool {
        let bytes = self
            .segments
            .iter_mut()
            .find_map(|s| match Arc::make_mut(s) {
                Segment::Packed { bytes, .. } => Some(bytes),
                Segment::Raw(_) => None,
            });
        bytes.is_some_and(|b| b.pop().is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::tests::random_ticks;
    use perfy_testkit::check;

    #[test]
    fn packed_ticks_read_back_exactly() {
        check("open-procs", 48, |rng, _case| {
            let n = rng.below(400) as usize;
            let ticks = random_ticks(rng, n);
            let mut p = OpenProcs::new();
            let mut staged = 0;
            for t in &ticks {
                p.push(t.clone());
                if rng.chance(0.2) {
                    if p.pending().len() != p.len() - staged {
                        return Err("pending differs from the ticks not staged".into());
                    }
                    p.mark_staged();
                    staged = p.len();
                }
            }
            if p.to_vec().expect("decode") != ticks || p.len() != ticks.len() {
                return Err("the ticks differ".into());
            }
            if p.pending() != &ticks[staged..] {
                return Err("pending differs".into());
            }
            let mut seen = Vec::new();
            p.for_each(|t| seen.push(t.clone())).expect("decode");
            if seen != ticks {
                return Err("for_each differs".into());
            }
            if let (Some(a), Some(b)) = (ticks.first(), ticks.last()) {
                let from = Timestamp::from_micros(rng.range_i64(a.tick.micros(), b.tick.micros()));
                let to = Timestamp::from_micros(rng.range_i64(from.micros(), b.tick.micros() + 1));
                let want: Vec<ProcTick> = ticks
                    .iter()
                    .filter(|t| t.tick >= from && t.tick < to)
                    .cloned()
                    .collect();
                if p.range(from, to).expect("decode") != want {
                    return Err("range differs".into());
                }
                if p.first_tick() != Some(a.tick) || p.last_tick() != Some(b.tick) {
                    return Err("bounds differ".into());
                }
                let cut = Timestamp::from_micros(rng.range_i64(a.tick.micros(), b.tick.micros()));
                let removed = p.remove_through(cut);
                let rest: Vec<ProcTick> = ticks.iter().filter(|t| t.tick > cut).cloned().collect();
                if p.to_vec().expect("decode") != rest || removed != ticks.len() - rest.len() {
                    return Err("removal differs".into());
                }
                let still_pending = ticks.len().saturating_sub(staged).min(rest.len());
                if p.pending() != &rest[rest.len() - still_pending..] {
                    return Err("pending after removal differs".into());
                }
            }
            Ok(())
        });
    }

    /// BC-790: `rows_since` counts the rows of every tick after the time or not staged, and at most the rest of
    /// the one packed segment that straddles the time besides, without a decode.
    #[test]
    fn rows_since_counts_the_ticks_after_a_time_or_not_staged() {
        check("open-procs-rows-since", 48, |rng, _case| {
            let n = 1 + rng.below(400) as usize;
            let ticks = random_ticks(rng, n);
            let mut p = OpenProcs::new();
            let mut staged = 0;
            for (i, t) in ticks.iter().enumerate() {
                p.push(t.clone());
                if rng.chance(0.1) {
                    p.mark_staged();
                    staged = i + 1;
                }
            }
            let (first, last) = (ticks[0].tick.micros(), ticks[n - 1].tick.micros());
            let since = Timestamp::from_micros(rng.range_i64(first - 1, last + 1));
            let rows = |t: &ProcTick| t.rows.len().max(1);
            let exact: usize = ticks
                .iter()
                .enumerate()
                .filter(|(i, t)| *i >= staged || t.tick > since)
                .map(|(_, t)| rows(t))
                .sum();
            let slack: usize = ticks
                .iter()
                .take(staged)
                .filter(|t| t.tick <= since)
                .rev()
                .take(SEGMENT_TICKS - 1)
                .map(rows)
                .sum();
            let got = p.rows_since(since);
            if got < exact || got > exact + slack {
                return Err(format!("{got} rows, {exact} exact, {slack} slack"));
            }
            Ok(())
        });
    }

    /// CR-R5-F03: a tick with more than `MAX_ROWS` rows (the writer never attaches one) keeps its segment
    /// unpacked; it reads back, by range too, and a removal through it re-packs what is left.
    #[test]
    fn a_tick_above_max_rows_stays_unpacked_and_reads_back() {
        let mut rng = perfy_testkit::Rng::new(21);
        let mut ticks = random_ticks(&mut rng, 3 * SEGMENT_TICKS);
        let big = SEGMENT_TICKS + 5;
        ticks[big].foreground = None;
        ticks[big].rows = (1..=MAX_ROWS as i64 + 1)
            .map(|instance| crate::procs::ProcRow {
                instance,
                cpu_time: Some(instance),
                working_set: 2 * instance,
                private_bytes: 3 * instance,
                io_read: None,
                io_write: Some(0),
                gpu: None,
                in_run: instance % 2 == 0,
                run_render: false,
            })
            .collect();
        let mut p = OpenProcs::new();
        for t in &ticks {
            p.push(t.clone());
        }
        p.mark_staged();
        let raw: Vec<bool> = p
            .segments
            .iter()
            .map(|s| matches!(&**s, Segment::Raw(_)))
            .collect();
        assert_eq!(raw, [false, true, false]);
        assert_eq!(p.to_vec().expect("decode"), ticks);
        let next = ticks[big + 1].tick;
        assert_eq!(
            p.range(ticks[big].tick, next).expect("decode"),
            [ticks[big].clone()]
        );
        assert_eq!(p.remove_through(ticks[big].tick), big + 1);
        assert_eq!(p.to_vec().expect("decode"), ticks[big + 1..]);
        assert!(
            p.segments
                .iter()
                .all(|s| matches!(&**s, Segment::Packed { .. })),
            "what is left is packed"
        );
    }

    /// CR-R5-F01 (BC-152): a packed segment that no longer decodes fails every walk over it, and a removal
    /// that would cut it keeps it whole; a walk that misses it still reads.
    #[test]
    fn a_segment_that_does_not_decode_fails_every_walk() {
        let mut rng = perfy_testkit::Rng::new(3);
        let ticks = random_ticks(&mut rng, 2 * SEGMENT_TICKS + 5);
        let mut p = OpenProcs::new();
        for t in &ticks {
            p.push(t.clone());
        }
        p.mark_staged();
        assert!(p.corrupt_first_segment());
        let first = ticks[0].tick;
        let end = Timestamp::from_micros(ticks[ticks.len() - 1].tick.micros() + 1);
        assert!(p.to_vec().is_err());
        assert!(p.for_each(|_| {}).is_err());
        assert!(p.range(first, end).is_err());
        assert!(matches!(
            crate::procs::encode_proc_block_from(&p.between(first, end)),
            Err(ProcBlockError::Decode(_))
        ));
        let later = ticks[SEGMENT_TICKS].tick;
        assert_eq!(
            p.range(later, end).expect("the second segment"),
            ticks[SEGMENT_TICKS..]
        );
        let len = p.len();
        assert_eq!(p.remove_through(ticks[10].tick), 0);
        assert_eq!(p.len(), len);
        assert!(p.to_vec().is_err(), "the corrupt segment is kept");
    }

    /// V5: an hour of ticks with 24 rows each (a stable set of processes: CPU time up to 20 ms per second,
    /// working set and private bytes up to 4 GiB, I/O up to 1 MiB per second) holds at most 16 bytes per row
    /// once staged (104 as `ProcRow`), and removing the ticks releases the memory.
    #[test]
    fn staged_ticks_cost_a_fraction_of_their_rows() {
        use crate::procs::{ProcOther, ProcRow};
        let mut rng = perfy_testkit::Rng::new(9);
        let sizes: Vec<(i64, i64)> = (0..24)
            .map(|_| (rng.range_i64(1, 4_096), rng.range_i64(1, 4_096)))
            .collect();
        let mut p = OpenProcs::new();
        let mut t = 1_000_000_000_000;
        for k in 0..3_600 {
            t += 1_000_000;
            let rows = sizes
                .iter()
                .enumerate()
                .map(|(i, (ws, pb))| ProcRow {
                    instance: 100 + i as i64,
                    cpu_time: Some(rng.range_i64(0, 200_000)),
                    working_set: *ws,
                    private_bytes: *pb,
                    io_read: Some(rng.range_i64(0, 1_024)),
                    io_write: Some(rng.range_i64(0, 1_024)),
                    gpu: None,
                    in_run: i % 6 == 0,
                    run_render: false,
                })
                .collect();
            p.push(ProcTick {
                tick: Timestamp::from_micros(t),
                other: ProcOther::default(),
                rows,
                foreground: None,
            });
            if k % 5 == 4 {
                p.mark_staged();
            }
        }
        let rows = 3_600 * 24;
        assert!(
            p.heap_bytes() <= 16 * rows,
            "{} bytes for {rows} rows",
            p.heap_bytes()
        );
        // V5.10: a clone shares the packed segments and copies the unpacked tail (fewer than 64 ticks).
        let copy = p.clone();
        assert_eq!(copy, p);
        assert!(
            copy.heap_bytes() - copy.shared_bytes() < 64 * 24 * 128,
            "a clone copies {} bytes",
            copy.heap_bytes() - copy.shared_bytes()
        );
        p.remove_through(Timestamp::from_micros(t - 10_000_000));
        assert_eq!(copy.len(), 3_600, "a removal leaves the clone whole");
        assert_eq!(p.len(), 10);
        // What is left: at most 10 ticks of 24 rows, unpacked.
        assert!(
            p.heap_bytes() < 10 * 24 * 128,
            "{} bytes left",
            p.heap_bytes()
        );
    }
}
