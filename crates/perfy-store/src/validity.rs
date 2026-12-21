//! Validity masks and flag exceptions for a chunk of `n` samples.
//!
//! Validity is encoded as ALL, NONE, RUNS (alternating valid/invalid run lengths, starting with a valid
//! run that may be empty) or BITMAP, whichever is smallest. Flags are stored only for the samples that
//! have any (exceptions): a count, then (index gap, flag byte) pairs with strictly increasing indices.

use crate::bytes::{DecodeError, Reader, Result, Writer};
use perfy_model::frame::SampleFlags;

/// Upper bound on samples per chunk: 1,048,576. Every series is sampled at 1 Hz or slower, so a day chunk
/// holds at most 86,400 samples; the bound still covers a day at 10 Hz (864,000) and limits what a
/// corrupt or hostile count can make a decoder allocate (about 35 MiB for one chunk).
pub const MAX_CHUNK_SAMPLES: usize = 1 << 20;

const ALL: u8 = 0;
const NONE: u8 = 1;
const RUNS: u8 = 2;
const BITMAP: u8 = 3;

fn runs(valid: &[bool]) -> Vec<u64> {
    let mut out = Vec::new();
    let mut current = true;
    let mut len = 0u64;
    for &v in valid {
        if v == current {
            len += 1;
        } else {
            out.push(len);
            current = v;
            len = 1;
        }
    }
    out.push(len);
    out
}

fn varint_len(mut v: u64) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

/// The most bytes [`encode_validity`] writes for `n` samples (item 518): ALL and NONE take one byte, RUNS is written
/// only when it is no longer than the bitmap, and BITMAP takes one byte and ⌈n / 8⌉.
pub const fn max_validity_len(n: usize) -> usize {
    1 + n.div_ceil(8)
}

/// The most bytes [`encode_flags`] writes for `n` samples (item 518): the exception count, then per exception its
/// index gap and its flag byte. An exception after a gap of `g` samples takes at most `2 (g + 1)` bytes and covers
/// `g + 1` samples, so the exceptions take at most two bytes per sample (every sample flagged).
pub const fn max_flags_len(n: usize) -> usize {
    crate::bytes::varint_len(n as u64) + 2 * n
}

/// Appends the validity of `valid` (its length is stored elsewhere, in the chunk header).
pub fn encode_validity(valid: &[bool], w: &mut Writer) {
    if valid.iter().all(|&v| v) {
        w.u8(ALL);
        return;
    }
    if valid.iter().all(|&v| !v) {
        w.u8(NONE);
        return;
    }
    let r = runs(valid);
    let runs_len = varint_len(r.len() as u64) + r.iter().map(|&x| varint_len(x)).sum::<usize>();
    let bitmap_len = valid.len().div_ceil(8);
    if runs_len <= bitmap_len {
        w.u8(RUNS);
        w.varint(r.len() as u64);
        for x in r {
            w.varint(x);
        }
    } else {
        w.u8(BITMAP);
        let mut bytes = vec![0u8; bitmap_len];
        for (i, &v) in valid.iter().enumerate() {
            if v {
                bytes[i / 8] |= 1 << (i % 8);
            }
        }
        w.bytes(&bytes);
    }
}

/// Reads the validity of `n` samples.
pub fn decode_validity(n: usize, r: &mut Reader) -> Result<Vec<bool>> {
    if n > MAX_CHUNK_SAMPLES {
        return Err(DecodeError::TooLarge {
            what: "chunk samples",
            max: MAX_CHUNK_SAMPLES as u64,
        });
    }
    match r.u8()? {
        ALL => Ok(vec![true; n]),
        NONE => Ok(vec![false; n]),
        RUNS => {
            let count = r.count("validity runs", n as u64 + 1)?;
            let mut out = Vec::with_capacity(n);
            let mut current = true;
            for _ in 0..count {
                let len = r.count("validity run length", n as u64)?;
                if out.len() + len > n {
                    return Err(DecodeError::Invalid(
                        "validity runs exceed the sample count",
                    ));
                }
                out.resize(out.len() + len, current);
                current = !current;
            }
            if out.len() != n {
                return Err(DecodeError::Invalid(
                    "validity runs do not cover every sample",
                ));
            }
            Ok(out)
        }
        BITMAP => {
            let bytes = r.bytes(n.div_ceil(8))?;
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                out.push(bytes[i / 8] & (1 << (i % 8)) != 0);
            }
            if !n.is_multiple_of(8) {
                let last = bytes[n / 8];
                if last >> (n % 8) != 0 {
                    return Err(DecodeError::Invalid("non-zero bitmap padding"));
                }
            }
            Ok(out)
        }
        _ => Err(DecodeError::Invalid("unknown validity encoding")),
    }
}

/// Appends the flag exceptions of `flags`.
pub fn encode_flags(flags: &[SampleFlags], w: &mut Writer) {
    let exceptions: Vec<(usize, SampleFlags)> = flags
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, f)| !f.is_empty())
        .collect();
    w.varint(exceptions.len() as u64);
    let mut next = 0usize;
    for (i, f) in exceptions {
        w.varint((i - next) as u64);
        w.u8(f.bits());
        next = i + 1;
    }
}

/// Reads the flag exceptions of `n` samples.
pub fn decode_flags(n: usize, r: &mut Reader) -> Result<Vec<SampleFlags>> {
    if n > MAX_CHUNK_SAMPLES {
        return Err(DecodeError::TooLarge {
            what: "chunk samples",
            max: MAX_CHUNK_SAMPLES as u64,
        });
    }
    let count = r.count("flag exceptions", n as u64)?;
    let mut out = vec![SampleFlags::NONE; n];
    let mut next = 0usize;
    for _ in 0..count {
        let gap = r.count("flag index gap", n as u64)?;
        let index = next + gap;
        if index >= n {
            return Err(DecodeError::Invalid("flag index beyond the sample count"));
        }
        let flags =
            SampleFlags::from_bits(r.u8()?).ok_or(DecodeError::Invalid("unknown flag bits"))?;
        if flags.is_empty() {
            return Err(DecodeError::Invalid("empty flag exception"));
        }
        out[index] = flags;
        next = index + 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::{Rng, check};

    fn random_mask(rng: &mut Rng, n: usize) -> Vec<bool> {
        let style = rng.below(4);
        let p = rng.unit_f64();
        let mut v = true;
        (0..n)
            .map(|_| match style {
                0 => true,
                1 => rng.chance(p),
                _ => {
                    if rng.chance(0.02) {
                        v = !v;
                    }
                    v
                }
            })
            .collect()
    }

    #[test]
    fn validity_round_trips() {
        check("validity-round-trip", 20_000, |rng, _| {
            let n = rng.below(300) as usize;
            let mask = random_mask(rng, n);
            let mut w = Writer::new();
            encode_validity(&mask, &mut w);
            let bytes = w.into_vec();
            let mut r = Reader::new(&bytes);
            let back = decode_validity(n, &mut r).map_err(|e| e.to_string())?;
            r.finish().map_err(|e| e.to_string())?;
            if back == mask {
                Ok(())
            } else {
                Err(format!("mask of {n} differs"))
            }
        });
    }

    /// Item 518: the validity and the flag exceptions of `n` samples take at most [`max_validity_len`] and
    /// [`max_flags_len`] bytes, whatever the mask and the flags (every sample flagged included).
    #[test]
    fn the_validity_and_the_flags_fit_their_bounds() {
        check("validity-max-len", 20_000, |rng, _| {
            let n = rng.below(1_000) as usize;
            let mask = random_mask(rng, n);
            let share = [0.0, 0.1, 1.0][rng.below(3) as usize];
            let flags: Vec<SampleFlags> = (0..n)
                .map(|_| {
                    if rng.chance(share) {
                        SampleFlags::from_bits(1 + rng.below(127) as u8)
                            .unwrap_or(SampleFlags::STALE)
                    } else {
                        SampleFlags::NONE
                    }
                })
                .collect();
            let (mut v, mut f) = (Writer::new(), Writer::new());
            encode_validity(&mask, &mut v);
            encode_flags(&flags, &mut f);
            if v.len() <= max_validity_len(n) && f.len() <= max_flags_len(n) {
                Ok(())
            } else {
                Err(format!(
                    "{n} samples: validity {}, flags {}",
                    v.len(),
                    f.len()
                ))
            }
        });
    }

    #[test]
    fn common_masks_are_one_byte() {
        let mut w = Writer::new();
        encode_validity(&[true; 14_400], &mut w);
        assert_eq!(w.into_vec(), [ALL]);
        let mut w = Writer::new();
        encode_validity(&[false; 10], &mut w);
        assert_eq!(w.into_vec(), [NONE]);
    }

    #[test]
    fn flags_round_trip() {
        check("flags-round-trip", 20_000, |rng, _| {
            let n = rng.below(300) as usize;
            let flags: Vec<SampleFlags> = (0..n)
                .map(|_| {
                    // Any combination of the flags this build knows, not none (BC-3428).
                    if rng.chance(0.1) {
                        SampleFlags::from_bits(rng.next_u64() as u8 & SampleFlags::ALL.bits())
                            .filter(|f| !f.is_empty())
                            .unwrap_or(SampleFlags::RESET)
                    } else {
                        SampleFlags::NONE
                    }
                })
                .collect();
            let mut w = Writer::new();
            encode_flags(&flags, &mut w);
            let bytes = w.into_vec();
            let mut r = Reader::new(&bytes);
            let back = decode_flags(n, &mut r).map_err(|e| e.to_string())?;
            r.finish().map_err(|e| e.to_string())?;
            if back == flags {
                Ok(())
            } else {
                Err("flags differ".into())
            }
        });
    }

    #[test]
    fn malformed_inputs_are_errors() {
        // Bitmap with a padding bit set (n = 3, byte 0b1000_0001).
        assert!(decode_validity(3, &mut Reader::new(&[BITMAP, 0b1000_0001])).is_err());
        // Runs that cover too few samples.
        assert!(decode_validity(5, &mut Reader::new(&[RUNS, 1, 3])).is_err());
        // Flag index beyond n, unknown bits, empty exception.
        assert!(decode_flags(2, &mut Reader::new(&[1, 2, 1])).is_err());
        assert!(decode_flags(2, &mut Reader::new(&[1, 0, 0x80])).is_err());
        assert!(decode_flags(2, &mut Reader::new(&[1, 0, 0])).is_err());
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        check("validity-arbitrary-bytes", 50_000, |rng, _| {
            let n = rng.below(64) as usize;
            let len = rng.below(16) as usize;
            let bytes = rng.bytes(len);
            let _ = decode_validity(n, &mut Reader::new(&bytes));
            let _ = decode_flags(n, &mut Reader::new(&bytes));
            Ok(())
        });
    }
}
