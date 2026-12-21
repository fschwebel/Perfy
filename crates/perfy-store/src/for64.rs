//! Value codecs for chunks of quantized i64 values: EMPTY, CONST, RLE and FOR64.
//!
//! FOR64 ("frame of reference, 64-bit"): the chunk is differenced once or twice (whichever encodes
//! smaller), the residuals are divided by their greatest common divisor, zigzag-mapped, and split into
//! frames of 128 values; each frame stores its minimum (base) and the bit width of `value - base`, then
//! the values bit-packed LSB-first. All arithmetic wraps, so every i64 sequence round-trips exactly.
//! [`encode`] picks the smallest applicable codec. Decoding is bounds-checked and never panics.

use crate::bytes::{DecodeError, Reader, Result, Writer, unzigzag, zigzag};

pub const FRAME: usize = 128;

/// Codec byte stored in the chunk envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    /// No values (every sample invalid).
    Empty = 0,
    Const = 1,
    Rle = 2,
    For64 = 3,
}

impl Codec {
    pub fn from_byte(b: u8) -> Option<Codec> {
        [Codec::Empty, Codec::Const, Codec::Rle, Codec::For64]
            .into_iter()
            .find(|c| *c as u8 == b)
    }
}

/// The most bytes [`encode`] writes for `n` values (item 518: the caps of the stored blob sizes). No value: EMPTY,
/// nothing. One value: CONST, one zigzag varint (10 bytes at most). More: CONST, or the smaller of RLE and FOR64, so
/// at most the first-order FOR64 encoding: the order byte, the first value (10 bytes), the common divisor (at most
/// [`MAX_GCD`], 9 bytes), then per frame of up to [`FRAME`] residuals the base (10 bytes), the width byte and the
/// packed residuals (8 bytes each at width 64).
pub const fn max_len(n: usize) -> usize {
    match n {
        0 => 0,
        1 => 10,
        _ => {
            1 + 10 + crate::bytes::varint_len(MAX_GCD) + 11 * (n - 1).div_ceil(FRAME) + 8 * (n - 1)
        }
    }
}

/// Encodes `values` with the smallest applicable codec.
pub fn encode(values: &[i64]) -> (Codec, Vec<u8>) {
    if values.is_empty() {
        return (Codec::Empty, Vec::new());
    }
    if values.iter().all(|&v| v == values[0]) {
        let mut w = Writer::new();
        w.zigzag(values[0]);
        return (Codec::Const, w.into_vec());
    }
    let rle = encode_rle(values);
    let for64 = encode_for64(values);
    if rle.len() <= for64.len() {
        (Codec::Rle, rle)
    } else {
        (Codec::For64, for64)
    }
}

/// Decodes exactly `n` values encoded with `codec` (the reader may hold more data after them).
pub fn decode(codec: Codec, n: usize, r: &mut Reader) -> Result<Vec<i64>> {
    match codec {
        Codec::Empty => {
            if n == 0 {
                Ok(Vec::new())
            } else {
                Err(DecodeError::Invalid("empty codec with values"))
            }
        }
        Codec::Const => {
            if n == 0 {
                return Err(DecodeError::Invalid("constant codec without values"));
            }
            let v = r.zigzag()?;
            Ok(vec![v; n])
        }
        Codec::Rle => decode_rle(n, r),
        Codec::For64 => decode_for64(n, r),
    }
}

fn encode_rle(values: &[i64]) -> Vec<u8> {
    let mut runs: Vec<(i64, u64)> = Vec::new();
    for &v in values {
        match runs.last_mut() {
            Some((last, len)) if *last == v => *len += 1,
            _ => runs.push((v, 1)),
        }
    }
    let mut w = Writer::new();
    w.varint(runs.len() as u64);
    for (v, len) in runs {
        w.zigzag(v);
        w.varint(len);
    }
    w.into_vec()
}

fn decode_rle(n: usize, r: &mut Reader) -> Result<Vec<i64>> {
    let count = r.count("rle runs", n as u64)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..count {
        let v = r.zigzag()?;
        let len = r.count("rle run length", n as u64)?;
        if len == 0 || out.len() + len > n {
            return Err(DecodeError::Invalid(
                "rle runs do not match the value count",
            ));
        }
        out.resize(out.len() + len, v);
    }
    if out.len() != n {
        return Err(DecodeError::Invalid(
            "rle runs do not match the value count",
        ));
    }
    Ok(out)
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Residuals of `values` for differencing order 1 or 2 (wrapping).
fn residuals(values: &[i64], order: u8) -> Vec<i64> {
    let d1: Vec<i64> = values.windows(2).map(|w| w[1].wrapping_sub(w[0])).collect();
    if order == 1 {
        d1
    } else {
        d1.windows(2).map(|w| w[1].wrapping_sub(w[0])).collect()
    }
}

/// Largest divisor usable for factoring (keeps the division exact and representable).
const MAX_GCD: u64 = 1 << 62;

fn encode_for64_order(values: &[i64], order: u8) -> Vec<u8> {
    let res = residuals(values, order);
    let mut g = res.iter().fold(0u64, |acc, &x| gcd(acc, x.unsigned_abs()));
    if g == 0 || g > MAX_GCD {
        g = 1;
    }
    let mut w = Writer::new();
    w.u8(order);
    w.zigzag(values[0]);
    if order == 2 {
        w.zigzag(values[1].wrapping_sub(values[0]));
    }
    w.varint(g);
    // Most series have no common divisor, and a division per residual costs more than the rest of a frame: the
    // residuals are divided only when there is one (P-F19 of the 0.2.4 audit).
    let zz: Vec<u64> = if g == 1 {
        res.iter().map(|&x| zigzag(x)).collect()
    } else {
        let g = g as i64;
        res.iter().map(|&x| zigzag(x / g)).collect()
    };
    for frame in zz.chunks(FRAME) {
        let base = frame.iter().copied().min().unwrap_or(0);
        let max_off = frame.iter().map(|&v| v - base).max().unwrap_or(0);
        let width = (64 - max_off.leading_zeros()) as u8;
        w.varint(base);
        w.u8(width);
        pack(frame.iter().map(|&v| v - base), width, &mut w);
    }
    w.into_vec()
}

fn encode_for64(values: &[i64]) -> Vec<u8> {
    let first = encode_for64_order(values, 1);
    if values.len() < 3 {
        return first;
    }
    let second = encode_for64_order(values, 2);
    if second.len() < first.len() {
        second
    } else {
        first
    }
}

pub(crate) fn pack(values: impl Iterator<Item = u64>, width: u8, w: &mut Writer) {
    if width == 0 {
        return;
    }
    let mut acc: u128 = 0;
    let mut bits: u32 = 0;
    for v in values {
        acc |= u128::from(v) << bits;
        bits += u32::from(width);
        while bits >= 8 {
            w.u8(acc as u8);
            acc >>= 8;
            bits -= 8;
        }
    }
    if bits > 0 {
        w.u8(acc as u8);
    }
}

pub(crate) fn unpack(r: &mut Reader, count: usize, width: u8) -> Result<Vec<u64>> {
    if width > 64 {
        return Err(DecodeError::Invalid("bit width above 64"));
    }
    if width == 0 {
        return Ok(vec![0; count]);
    }
    let total_bits = count * usize::from(width);
    let bytes = r.bytes(total_bits.div_ceil(8))?;
    let mask: u128 = (1u128 << width) - 1;
    let mut out = Vec::with_capacity(count);
    let mut acc: u128 = 0;
    let mut bits: u32 = 0;
    let mut next = 0usize;
    for _ in 0..count {
        while bits < u32::from(width) {
            acc |= u128::from(bytes[next]) << bits;
            next += 1;
            bits += 8;
        }
        out.push((acc & mask) as u64);
        acc >>= width;
        bits -= u32::from(width);
    }
    if acc != 0 {
        return Err(DecodeError::Invalid("non-zero padding bits"));
    }
    Ok(out)
}

fn decode_for64(n: usize, r: &mut Reader) -> Result<Vec<i64>> {
    if n < 2 {
        return Err(DecodeError::Invalid(
            "frame-of-reference codec needs at least two values",
        ));
    }
    let order = r.u8()?;
    if order != 1 && order != 2 {
        return Err(DecodeError::Invalid("unknown differencing order"));
    }
    if order == 2 && n < 3 {
        return Err(DecodeError::Invalid(
            "second-order differencing needs three values",
        ));
    }
    let first = r.zigzag()?;
    let first_delta = if order == 2 { Some(r.zigzag()?) } else { None };
    let g = r.varint()?;
    if g == 0 || g > MAX_GCD {
        return Err(DecodeError::Invalid("invalid common divisor"));
    }
    let count = n - usize::from(order);
    let mut res = Vec::with_capacity(count);
    let mut left = count;
    while left > 0 {
        let len = left.min(FRAME);
        let base = r.varint()?;
        let width = r.u8()?;
        for off in unpack(r, len, width)? {
            let zz = base
                .checked_add(off)
                .ok_or(DecodeError::Invalid("frame value overflows"))?;
            res.push(unzigzag(zz).wrapping_mul(g as i64));
        }
        left -= len;
    }
    let mut out = Vec::with_capacity(n);
    out.push(first);
    match first_delta {
        None => {
            for d in res {
                let last = *out.last().unwrap_or(&first);
                out.push(last.wrapping_add(d));
            }
        }
        Some(d0) => {
            let mut delta = d0;
            out.push(first.wrapping_add(delta));
            for dd in res {
                delta = delta.wrapping_add(dd);
                let last = *out.last().unwrap_or(&first);
                out.push(last.wrapping_add(delta));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use perfy_testkit::{Rng, check};

    /// Sequences shaped like real series.
    pub fn shaped(rng: &mut Rng, n: usize) -> Vec<i64> {
        let start = rng.edgy_i64();
        match rng.below(7) {
            0 => vec![start; n],
            1 => {
                let step = rng.range_i64(0, 5000);
                (0..n)
                    .map(|i| start.wrapping_add(step.wrapping_mul(i as i64)))
                    .collect()
            }
            2 => {
                let mut v = start;
                (0..n)
                    .map(|_| {
                        v = v.wrapping_add(rng.range_i64(-3, 3));
                        v
                    })
                    .collect()
            }
            3 => (0..n)
                .map(|_| {
                    if rng.chance(0.9) {
                        0
                    } else {
                        rng.range_i64(0, 1 << 30)
                    }
                })
                .collect(),
            4 => (0..n).map(|_| rng.range_i64(0, 1000) * 4096).collect(),
            5 => (0..n).map(|_| rng.edgy_i64()).collect(),
            _ => (0..n).map(|_| rng.next_u64() as i64).collect(),
        }
    }

    fn round_trip(values: &[i64]) -> std::result::Result<(), String> {
        let (codec, bytes) = encode(values);
        let mut r = Reader::new(&bytes);
        let back = decode(codec, values.len(), &mut r).map_err(|e| format!("{codec:?}: {e}"))?;
        r.finish().map_err(|e| format!("{codec:?}: {e}"))?;
        if back == values {
            Ok(())
        } else {
            Err(format!(
                "{codec:?} round trip differs for {} values",
                values.len()
            ))
        }
    }

    /// Item 518: [`max_len`] bounds what [`encode`] writes for `n` values, whatever their shape (random 64-bit values
    /// included, which fill FOR64's widest frames); the caps of the stored blob sizes are computed from it.
    #[test]
    fn max_len_bounds_every_encoding() {
        check("for64-max-len", 20_000, |rng, _| {
            let n = rng.below(1_000) as usize;
            let values = shaped(rng, n);
            let len = encode(&values).1.len();
            if len <= max_len(n) {
                Ok(())
            } else {
                Err(format!("{n} values took {len} bytes, above {}", max_len(n)))
            }
        });
    }

    #[test]
    fn shaped_sequences_round_trip() {
        check("for64-round-trip", 20_000, |rng, _| {
            let n = rng.below(600) as usize;
            round_trip(&shaped(rng, n))
        });
    }

    #[test]
    fn edge_values_round_trip() {
        for values in [
            vec![i64::MIN, i64::MAX],
            vec![i64::MAX, i64::MIN, i64::MAX, i64::MIN],
            vec![0, i64::MIN, 0, i64::MAX, -1],
            vec![1, 2],
            vec![5, 5, 6],
            (0..1000).map(|i| i * i).collect(),
        ] {
            round_trip(&values).expect("round trip");
        }
    }

    #[test]
    fn compression_matches_the_targets_for_typical_shapes() {
        // A constant 4-hour chunk is a few bytes.
        let (codec, bytes) = encode(&[42; 14_400]);
        assert_eq!(codec, Codec::Const);
        assert!(bytes.len() <= 2);
        // A counter with a constant increment collapses under second-order differencing.
        let counter: Vec<i64> = (0..14_400).map(|i| 1_000_000 + 4096 * i).collect();
        let (_, bytes) = encode(&counter);
        assert!(bytes.len() < 300, "{}", bytes.len());
        // A slow random walk (±3 LSB) stays well under 1 byte per value.
        let mut rng = Rng::new(1);
        let mut v = 0i64;
        let walk: Vec<i64> = (0..14_400)
            .map(|_| {
                v += rng.range_i64(-3, 3);
                v
            })
            .collect();
        let (codec, bytes) = encode(&walk);
        assert_eq!(codec, Codec::For64);
        assert!(
            (bytes.len() as f64) / 14_400.0 < 0.5,
            "{} bytes",
            bytes.len()
        );
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        check("for64-arbitrary-bytes", 100_000, |rng, _| {
            let n = rng.below(300) as usize;
            let len = rng.below(48) as usize;
            let bytes = rng.bytes(len);
            for codec in [Codec::Empty, Codec::Const, Codec::Rle, Codec::For64] {
                let _ = decode(codec, n, &mut Reader::new(&bytes));
            }
            Ok(())
        });
    }
}
