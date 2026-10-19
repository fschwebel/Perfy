//! A column of the open block held packed in memory (V5, docs/dev/overhead.md): one series' samples since
//! the block's first tick, appended one by one and read back in order.
//!
//! A sample as `Vec<ChunkSample>` costs 24 bytes; a 4 h block of a few hundred 1 Hz series held that way
//! took about 100 MB (more with the spare capacity of growing vectors). Packed, a sample costs one byte when
//! its value repeats or moves by at most 7 LSBs, two bytes up to about 1,000 LSBs, and at most 11 bytes.
//!
//! Encoding, per sample, in order: an unset sample (invalid, no flags) is the byte 0. Any other sample is a
//! LEB128 varint `h` with bit 0 = valid, bit 1 = flags follow, bit 2 = escape, and, without escape, bits 3
//! and up = the zigzag of the value minus the previous valid value of the column (wrapping; the first
//! delta is from 0). With escape, a second varint holds that zigzag (its top 3 bits do not fit in `h`).
//! Then, if bit 1 is set, the flag byte. Every [`MARK_EVERY`] samples a mark keeps the byte offset and the
//! delta base, so that a read from sample `i` decodes at most [`MARK_EVERY`] - 1 samples before it; one more
//! mark ([`PackedColumn::mark_tail`]) is kept at the start of the part not yet staged.
//!
//! Sharing (V5.10): the bytes of each full interval of [`MARK_EVERY`] samples are frozen into an `Arc<[u8]>`
//! once the next sample arrives, so a clone of a column copies only the open interval (at most
//! [`MARK_EVERY`] samples) and shares the rest, and a version of the readers' shared copy of the open block
//! costs the open intervals, not the block.
//!
//! This form lives only in memory: stage rows, sealed chunks and every other stored format are unchanged.
//! The column never holds input from outside the process, so decoding needs no error path; it still never
//! panics (truncated bytes read as unset samples).

use crate::bytes::{unzigzag, zigzag};
use crate::chunk::ChunkSample;
use perfy_model::frame::SampleFlags;
use std::sync::Arc;

/// Samples between two marks.
pub const MARK_EVERY: usize = 1024;

const UNSET: ChunkSample = ChunkSample {
    value: None,
    flags: SampleFlags::NONE,
};

const VALID: u64 = 1;
const FLAGS: u64 = 2;
const ESCAPE: u64 = 4;
/// The largest zigzag delta stored in the header itself.
const INLINE_MAX: u64 = u64::MAX >> 3;

/// Where decoding can start: the sample index, its interval and byte offset in it, and the delta base
/// before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Mark {
    index: usize,
    chunk: usize,
    offset: usize,
    base: i64,
}

/// The samples of one series in the open block, packed (see the module documentation). Two columns are
/// equal when they hold the same samples (the bytes of a sample sequence do not depend on how the column
/// was built; the marks are left out).
#[derive(Debug, Clone, Default)]
pub struct PackedColumn {
    /// The bytes of the full intervals: `frozen[k]` holds samples `k * MARK_EVERY` to
    /// `(k + 1) * MARK_EVERY - 1`, shared with the column's clones.
    frozen: Vec<Arc<[u8]>>,
    /// The bytes of the last interval (interval `frozen.len()`, at most [`MARK_EVERY`] samples).
    bytes: Vec<u8>,
    len: usize,
    /// The previous valid value: the delta base of the next sample.
    base: i64,
    /// The delta base at the start of each interval (`bases[k]`: before sample `k * MARK_EVERY`).
    bases: Vec<i64>,
    /// The mark at the first sample not yet staged.
    tail: Mark,
    /// The first and the last sample that is valid or flagged.
    first_set: Option<usize>,
    last_set: Option<usize>,
}

impl PartialEq for PackedColumn {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.all_bytes().eq(other.all_bytes())
    }
}

impl Eq for PackedColumn {}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Reads a varint at `*pos`; past the end it reads 0 (never happens for bytes this module wrote).
fn get_varint(bytes: &[u8], pos: &mut usize) -> u64 {
    let mut v = 0u64;
    let mut shift = 0u32;
    while let Some(&b) = bytes.get(*pos) {
        *pos += 1;
        if shift < 64 {
            v |= u64::from(b & 0x7f) << shift;
        }
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    v
}

impl PackedColumn {
    pub fn new() -> PackedColumn {
        PackedColumn::default()
    }

    /// A column of `n` unset samples (a series that appears after the block's first tick).
    pub fn unset(n: usize) -> PackedColumn {
        let mut c = PackedColumn::new();
        c.extend_unset(n);
        c
    }

    /// A column holding `samples`.
    pub fn from_samples(samples: &[ChunkSample]) -> PackedColumn {
        let mut c = PackedColumn::new();
        c.extend(samples.iter().copied());
        c
    }

    /// Number of samples.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether any sample is valid or flagged.
    pub fn any_set(&self) -> bool {
        self.last_set.is_some()
    }

    /// Bytes held on the heap (capacity, not length), the frozen intervals included.
    pub fn heap_bytes(&self) -> usize {
        self.frozen.capacity() * std::mem::size_of::<Arc<[u8]>>()
            + self.shared_bytes()
            + self.bytes.capacity()
            + self.bases.capacity() * std::mem::size_of::<i64>()
    }

    /// The part of [`PackedColumn::heap_bytes`] that the column's clones share (the frozen intervals and
    /// their reference counts).
    pub fn shared_bytes(&self) -> usize {
        self.frozen
            .iter()
            .map(|c| c.len() + 2 * std::mem::size_of::<usize>())
            .sum()
    }

    /// Every byte of the column, in order.
    fn all_bytes(&self) -> impl Iterator<Item = &u8> {
        self.frozen
            .iter()
            .flat_map(|c| c.iter())
            .chain(self.bytes.iter())
    }

    /// Appends one sample.
    pub fn push(&mut self, s: ChunkSample) {
        if self.len.is_multiple_of(MARK_EVERY) {
            if self.len > 0 {
                // The previous interval is full: freeze it, so that clones share it.
                let next = Vec::with_capacity(self.bytes.len());
                let full = std::mem::replace(&mut self.bytes, next);
                self.frozen.push(Arc::from(full));
            }
            self.bases.push(self.base);
        }
        if s != UNSET {
            self.first_set.get_or_insert(self.len);
            self.last_set = Some(self.len);
            let has_flags = s.flags != SampleFlags::NONE;
            let mut h = if has_flags { FLAGS } else { 0 };
            let mut escaped = None;
            if let Some(v) = s.value {
                h |= VALID;
                let zz = zigzag(v.wrapping_sub(self.base));
                self.base = v;
                if zz <= INLINE_MAX {
                    h |= zz << 3;
                } else {
                    h |= ESCAPE;
                    escaped = Some(zz);
                }
            }
            put_varint(&mut self.bytes, h);
            if let Some(zz) = escaped {
                put_varint(&mut self.bytes, zz);
            }
            if has_flags {
                self.bytes.push(s.flags.bits());
            }
        } else {
            self.bytes.push(0);
        }
        self.len += 1;
    }

    /// Appends `n` unset samples.
    pub fn extend_unset(&mut self, n: usize) {
        for _ in 0..n {
            self.push(UNSET);
        }
    }

    pub fn extend(&mut self, samples: impl IntoIterator<Item = ChunkSample>) {
        for s in samples {
            self.push(s);
        }
    }

    /// Remembers the end of the column as the start of the part not yet staged, so that reading it does
    /// not decode from the previous mark.
    pub fn mark_tail(&mut self) {
        self.tail = Mark {
            index: self.len,
            chunk: self.frozen.len(),
            offset: self.bytes.len(),
            base: self.base,
        };
    }

    /// The samples from index `from` on.
    pub fn iter_from(&self, from: usize) -> Iter<'_> {
        let from = from.min(self.len);
        // The tail mark and the start of each interval are valid starts.
        let k = (from / MARK_EVERY).min(self.bases.len().saturating_sub(1));
        let regular = Mark {
            index: k * MARK_EVERY,
            chunk: k,
            offset: 0,
            base: self.bases.get(k).copied().unwrap_or_default(),
        };
        let mark = if self.tail.index <= from && self.tail.index > regular.index {
            self.tail
        } else {
            regular
        };
        let mut it = Iter {
            frozen: &self.frozen,
            open: &self.bytes,
            chunk: mark.chunk,
            pos: mark.offset,
            base: mark.base,
            left: self.len - mark.index,
        };
        for _ in mark.index..from {
            it.next();
        }
        it
    }

    pub fn iter(&self) -> Iter<'_> {
        self.iter_from(0)
    }

    /// The sample at `i`.
    pub fn get(&self, i: usize) -> Option<ChunkSample> {
        if i >= self.len {
            return None;
        }
        self.iter_from(i).next()
    }

    /// The samples of `[from, to)` (clamped to the column).
    pub fn range_vec(&self, from: usize, to: usize) -> Vec<ChunkSample> {
        let to = to.min(self.len);
        let from = from.min(to);
        let mut out = Vec::with_capacity(to - from);
        out.extend(self.iter_from(from).take(to - from));
        out
    }

    pub fn to_vec(&self) -> Vec<ChunkSample> {
        self.range_vec(0, self.len)
    }

    /// The last sample that is valid or flagged, with its index.
    pub fn last_set(&self) -> Option<(usize, ChunkSample)> {
        let i = self.last_set?;
        Some((i, self.get(i)?))
    }

    /// The first and the last index below `n` of a sample that is valid or flagged.
    pub fn set_bounds(&self, n: usize) -> Option<(usize, usize)> {
        let first = self.first_set.filter(|f| *f < n)?;
        match self.last_set {
            Some(last) if last < n => Some((first, last)),
            _ => {
                let last = self
                    .iter_from(first)
                    .take(n.min(self.len) - first)
                    .enumerate()
                    .filter(|(_, s)| *s != UNSET)
                    .last()
                    .map(|(k, _)| first + k)?;
                Some((first, last))
            }
        }
    }

    /// The column without its first `n` samples, re-packed at its exact size (the memory of the samples
    /// removed is released).
    pub fn without_front(&self, n: usize) -> PackedColumn {
        let mut rest = PackedColumn::new();
        let n = n.min(self.len);
        let tail = self.tail.index.checked_sub(n);
        for (k, s) in self.iter_from(n).enumerate() {
            if tail == Some(k) {
                rest.mark_tail();
            }
            rest.push(s);
        }
        if tail == Some(rest.len) {
            rest.mark_tail();
        }
        rest.bytes.shrink_to_fit();
        rest.frozen.shrink_to_fit();
        rest.bases.shrink_to_fit();
        rest
    }
}

/// The samples of a column in order.
#[derive(Debug, Clone)]
pub struct Iter<'a> {
    frozen: &'a [Arc<[u8]>],
    open: &'a [u8],
    /// The interval being read (`frozen.len()`: the open one).
    chunk: usize,
    pos: usize,
    base: i64,
    left: usize,
}

impl Iterator for Iter<'_> {
    type Item = ChunkSample;

    fn next(&mut self) -> Option<ChunkSample> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        let mut bytes = self.frozen.get(self.chunk).map_or(self.open, |c| &c[..]);
        if self.pos >= bytes.len() && self.chunk < self.frozen.len() {
            // An interval ends on a sample boundary and holds at least one byte per sample.
            self.chunk += 1;
            self.pos = 0;
            bytes = self.frozen.get(self.chunk).map_or(self.open, |c| &c[..]);
        }
        let h = get_varint(bytes, &mut self.pos);
        if h == 0 {
            return Some(UNSET);
        }
        let value = if h & VALID != 0 {
            let zz = if h & ESCAPE != 0 {
                get_varint(bytes, &mut self.pos)
            } else {
                h >> 3
            };
            self.base = self.base.wrapping_add(unzigzag(zz));
            Some(self.base)
        } else {
            None
        };
        let flags = if h & FLAGS != 0 {
            let b = bytes.get(self.pos).copied().unwrap_or(0);
            self.pos += 1;
            SampleFlags::from_bits(b).unwrap_or(SampleFlags::NONE)
        } else {
            SampleFlags::NONE
        };
        Some(ChunkSample { value, flags })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for Iter<'_> {}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::check;

    fn sample(value: Option<i64>, flags: u8) -> ChunkSample {
        ChunkSample {
            value,
            flags: SampleFlags::from_bits(flags).expect("flags"),
        }
    }

    fn random_samples(rng: &mut perfy_testkit::Rng, n: usize) -> Vec<ChunkSample> {
        let mut v = rng.range_i64(-1_000, 1_000);
        (0..n)
            .map(|_| match rng.below(10) {
                0 => UNSET,
                1 => sample(None, 1 << rng.below(6)),
                2 => sample(Some(rng.range_i64(i64::MIN, i64::MAX)), 0),
                3 => sample(Some(v), 4),
                _ => {
                    v = v.wrapping_add(rng.range_i64(-2_000, 2_000));
                    sample(Some(v), 0)
                }
            })
            .collect()
    }

    #[test]
    fn every_sample_round_trips_from_any_index() {
        check("packed-column", 64, |rng, _case| {
            let n = rng.below(3_000) as usize;
            let samples = random_samples(rng, n);
            let mut c = PackedColumn::from_samples(&samples[..n / 2]);
            c.mark_tail();
            c.extend(samples[n / 2..].iter().copied());
            if c.to_vec() != samples || c.len() != n {
                return Err("the column differs from its samples".into());
            }
            for _ in 0..8 {
                let from = rng.below(n as u64 + 1) as usize;
                let to = rng.below(n as u64 + 1) as usize;
                let want = samples.get(from..to.max(from)).unwrap_or_default();
                if c.range_vec(from, to) != want {
                    return Err(format!("range {from}..{to} differs"));
                }
                if c.get(from) != samples.get(from).copied() {
                    return Err(format!("sample {from} differs"));
                }
                let rest = c.without_front(from);
                if rest.to_vec() != samples[from..] {
                    return Err(format!("the column without its first {from} differs"));
                }
                // CR-R5-F03: the tail mark moves with the cut (after a seal it is where `pending()` starts),
                // and reads from it and after it decode from that mark.
                let tail = (n / 2).saturating_sub(from);
                if rest.tail.index != tail {
                    return Err(format!("the tail mark after a cut at {from} differs"));
                }
                for k in [tail, tail + 1, tail + rng.below(2_000) as usize] {
                    let k = k.min(rest.len());
                    if rest.range_vec(k, rest.len()) != samples[from + k..] {
                        return Err(format!("the cut at {from} read from {k} differs"));
                    }
                }
                if rest != PackedColumn::from_samples(&samples[from..]) && from >= n / 2 {
                    return Err("a re-packed column differs from a fresh one".into());
                }
                let set = |k: &usize| samples[*k] != UNSET;
                let first = (0..from).find(set);
                let last = (0..from).rev().find(set);
                if c.set_bounds(from) != first.zip(last) {
                    return Err(format!("bounds below {from} differ"));
                }
            }
            let last = samples.iter().rposition(|s| *s != UNSET);
            if c.last_set() != last.map(|i| (i, samples[i])) || c.any_set() != last.is_some() {
                return Err("the last set sample differs".into());
            }
            Ok(())
        });
    }

    #[test]
    fn steady_and_small_moves_take_one_byte_per_sample() {
        let mut c = PackedColumn::new();
        let mut v = 4_000;
        for k in 0..10_000 {
            v += [0, 7, -7, 3][k % 4];
            c.push(sample(Some(v), 0));
        }
        c.extend_unset(1_000);
        // The first value (4,000 from 0) takes 3 bytes, every other sample one; each interval of 1,024
        // samples adds 40 bytes (its delta base, its pointer and its reference counts).
        assert_eq!(c.all_bytes().count(), 11_002);
        assert!(
            c.heap_bytes() < 11 * 1_024 + 16 * 1_024,
            "{}",
            c.heap_bytes()
        );
    }

    /// V5.10: a clone shares the full intervals and copies only the open one; appending to either side
    /// leaves the other unchanged, and a tail mark on an interval boundary reads across it.
    #[test]
    fn a_clone_shares_its_full_intervals() {
        check("packed-column-clone", 16, |rng, _case| {
            let n = MARK_EVERY * (1 + rng.below(4) as usize) + rng.below(3) as usize;
            let samples = random_samples(rng, n + MARK_EVERY);
            let mut c = PackedColumn::from_samples(&samples[..n]);
            c.mark_tail();
            let copy = c.clone();
            if copy.heap_bytes() - copy.shared_bytes() > 12 * MARK_EVERY + 256 {
                return Err(format!(
                    "a clone of {n} samples copies {} bytes",
                    copy.heap_bytes() - copy.shared_bytes()
                ));
            }
            if !c
                .frozen
                .iter()
                .zip(&copy.frozen)
                .all(|(a, b)| Arc::ptr_eq(a, b))
            {
                return Err("the frozen intervals are not shared".into());
            }
            c.extend(samples[n..].iter().copied());
            if copy.to_vec() != samples[..n] || c.to_vec() != samples {
                return Err("appending to the original changed the clone".into());
            }
            for from in [n.saturating_sub(1), n, n + 1, n + MARK_EVERY / 2] {
                if c.range_vec(from, c.len()) != samples[from..] {
                    return Err(format!("a read from {from} across the tail mark differs"));
                }
            }
            Ok(())
        });
    }

    #[test]
    fn extreme_values_and_flags_round_trip() {
        let samples = [
            sample(Some(i64::MIN), 0),
            sample(Some(i64::MAX), 63),
            sample(Some(0), 0),
            sample(None, 32),
            UNSET,
            sample(Some(i64::MIN), 2),
        ];
        let c = PackedColumn::from_samples(&samples);
        assert_eq!(c.to_vec(), samples);
        assert_eq!(PackedColumn::unset(3).to_vec(), [UNSET; 3]);
        assert_eq!(PackedColumn::unset(3).set_bounds(3), None);
    }
}
