//! Column codecs of the process blob, format version 3 (PROC-CODEC, storage-format.md §5): the codecs of
//! [`crate::for64`] (EMPTY 0, CONST 1, RLE 2, FOR64 3) and two more for the long instance-major columns of
//! version 3, where the values of many processes follow each other and one busy process would widen a whole
//! FOR64 frame:
//!
//! - PFOR (4), patched frame of reference: an order byte, then the residuals (order 0: the values; order 1:
//!   the first value, then the wrapping differences, so as many residuals as values) zigzag-mapped in frames of
//!   [`FRAME`]: the frame minimum (varint), a bit width (0-63), the exception count (varint, at most the frame
//!   length), the low `width` bits of every `residual - minimum` packed LSB-first, then per exception its
//!   position (varint: the first is the position in the frame, each next one the gap to the previous one minus
//!   one) and its high part `(residual - minimum) >> width` (varint, not 0). Each frame uses the width that
//!   needs the fewest bytes.
//! - SPARSE (5): an order byte (as PFOR), the validity mask ([`crate::validity`]) of the residuals that are
//!   not 0, then those residuals as a column of codec 0 to 4.
//!
//! [`encode`] tries every codec and keeps the smallest (the lowest codec byte on a tie). Decoding is
//! bounds-checked and never panics; all arithmetic wraps, so every i64 sequence round-trips exactly.

use crate::bytes::{DecodeError, Reader, Result, Writer, unzigzag, zigzag};
use crate::for64::{self, Codec};
use crate::validity::{decode_validity, encode_validity};

/// Values per PFOR frame.
pub const FRAME: usize = 128;
pub const PFOR: u8 = 4;
pub const SPARSE: u8 = 5;

/// Encodes `values` as a codec byte and its bytes, with the smallest codec of the six.
pub fn put(w: &mut Writer, values: &[i64]) {
    let (codec, bytes) = encode(values, true);
    w.u8(codec);
    w.bytes(&bytes);
}

/// Decodes exactly `n` values written by [`put`].
pub fn get(r: &mut Reader, n: usize) -> Result<Vec<i64>> {
    get_inner(r, n, true)
}

fn get_inner(r: &mut Reader, n: usize, sparse: bool) -> Result<Vec<i64>> {
    let byte = r.u8()?;
    let values = match byte {
        PFOR => decode_pfor(n, r)?,
        SPARSE if sparse => decode_sparse(n, r)?,
        _ => {
            let codec =
                Codec::from_byte(byte).ok_or(DecodeError::Invalid("unknown column codec"))?;
            for64::decode(codec, n, r)?
        }
    };
    if values.len() != n {
        return Err(DecodeError::Invalid("column length"));
    }
    Ok(values)
}

/// The smallest encoding of `values`: (codec byte, bytes). `sparse`: SPARSE is a candidate.
pub fn encode(values: &[i64], sparse: bool) -> (u8, Vec<u8>) {
    let (codec, bytes) = for64::encode(values);
    let mut best = (codec as u8, bytes);
    if values.len() < 2 || codec == Codec::Const {
        return best;
    }
    for order in [0, 1] {
        let res = residuals(values, order);
        let pfor = encode_pfor(&res, order);
        if pfor.len() < best.1.len() {
            best = (PFOR, pfor);
        }
        if sparse {
            let s = encode_sparse(&res, order);
            if s.len() < best.1.len() {
                best = (SPARSE, s);
            }
        }
    }
    best
}

/// Order 0: the values; order 1: the first value, then the wrapping differences.
fn residuals(values: &[i64], order: u8) -> Vec<i64> {
    if order == 0 {
        return values.to_vec();
    }
    let mut previous = 0i64;
    values
        .iter()
        .map(|&v| {
            let d = v.wrapping_sub(previous);
            previous = v;
            d
        })
        .collect()
}

/// The inverse of [`residuals`].
fn integrate(res: Vec<i64>, order: u8) -> Vec<i64> {
    if order == 0 {
        return res;
    }
    let mut acc = 0i64;
    res.into_iter()
        .map(|d| {
            acc = acc.wrapping_add(d);
            acc
        })
        .collect()
}

fn read_order(r: &mut Reader) -> Result<u8> {
    match r.u8()? {
        o @ (0 | 1) => Ok(o),
        _ => Err(DecodeError::Invalid("unknown differencing order")),
    }
}

fn varint_len(mut v: u64) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

/// The width (0-63) that needs the fewest bytes for one frame (`offsets` are `zigzag - minimum`), the
/// smallest on a tie: packed bits plus, per offset wider than the width, one position byte (a position in a
/// frame of 128 is one varint byte) and the varint of its high part, from the histogram of bit lengths.
fn best_width(offsets: &[u64]) -> u32 {
    let mut lengths = [0usize; 65];
    for &o in offsets {
        lengths[(64 - o.leading_zeros()) as usize] += 1;
    }
    let full = lengths.iter().rposition(|&n| n > 0).unwrap_or(0).min(63);
    let mut best = (usize::MAX, 0u32);
    for width in 0..=full {
        let mut exceptions = 0usize;
        let mut cost = (offsets.len() * width).div_ceil(8);
        for (bits, &n) in lengths.iter().enumerate().skip(width + 1) {
            exceptions += n;
            cost += n * (1 + (bits - width).div_ceil(7));
        }
        cost += varint_len(exceptions as u64);
        if cost < best.0 {
            best = (cost, width as u32);
        }
    }
    best.1
}

fn encode_pfor(res: &[i64], order: u8) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(order);
    for frame in res.chunks(FRAME) {
        let z: Vec<u64> = frame.iter().map(|&v| zigzag(v)).collect();
        let base = z.iter().copied().min().unwrap_or(0);
        let offsets: Vec<u64> = z.iter().map(|&v| v - base).collect();
        // Width 64 would need no exception; 63 with exceptions covers every offset as well.
        let width = best_width(&offsets);
        let mask = if width == 0 {
            0
        } else {
            u64::MAX >> (64 - width)
        };
        w.varint(base);
        w.u8(width as u8);
        let exceptions: Vec<(usize, u64)> = offsets
            .iter()
            .enumerate()
            .filter_map(|(i, &o)| (o >> width != 0).then_some((i, o >> width)))
            .collect();
        w.varint(exceptions.len() as u64);
        for64::pack(offsets.iter().map(|&o| o & mask), width as u8, &mut w);
        let mut next = 0usize;
        for (i, high) in exceptions {
            w.varint((i - next) as u64);
            w.varint(high);
            next = i + 1;
        }
    }
    w.into_vec()
}

fn decode_pfor(n: usize, r: &mut Reader) -> Result<Vec<i64>> {
    if n == 0 {
        return Err(DecodeError::Invalid("patched frame codec without values"));
    }
    let order = read_order(r)?;
    let mut res = Vec::with_capacity(n);
    let mut left = n;
    while left > 0 {
        let len = left.min(FRAME);
        let base = r.varint()?;
        let width = r.u8()?;
        if width > 63 {
            return Err(DecodeError::Invalid("patched frame width above 63"));
        }
        let exceptions = r.count("frame exceptions", len as u64)?;
        let mut offsets = for64::unpack(r, len, width)?;
        let mut next = 0usize;
        for _ in 0..exceptions {
            let gap = r.count("exception position", FRAME as u64)?;
            let at = next
                .checked_add(gap)
                .filter(|&i| i < len)
                .ok_or(DecodeError::Invalid("exception position out of the frame"))?;
            let high = r.varint()?;
            if high == 0 || u32::from(width) + (64 - high.leading_zeros()) > 64 {
                return Err(DecodeError::Invalid("exception high part"));
            }
            // `at < len == offsets.len()`; the high part fits above the low `width` bits (checked above).
            if let Some(o) = offsets.get_mut(at) {
                *o |= high << width;
            }
            next = at + 1;
        }
        for o in offsets {
            let z = base
                .checked_add(o)
                .ok_or(DecodeError::Invalid("frame value overflows"))?;
            res.push(unzigzag(z));
        }
        left -= len;
    }
    Ok(integrate(res, order))
}

fn encode_sparse(res: &[i64], order: u8) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(order);
    let mask: Vec<bool> = res.iter().map(|&v| v != 0).collect();
    encode_validity(&mask, &mut w);
    let present: Vec<i64> = res.iter().copied().filter(|&v| v != 0).collect();
    let (codec, bytes) = encode(&present, false);
    w.u8(codec);
    w.bytes(&bytes);
    w.into_vec()
}

fn decode_sparse(n: usize, r: &mut Reader) -> Result<Vec<i64>> {
    if n == 0 {
        return Err(DecodeError::Invalid("sparse codec without values"));
    }
    let order = read_order(r)?;
    let mask = decode_validity(n, r)?;
    let present = get_inner(r, mask.iter().filter(|v| **v).count(), false)?;
    if present.contains(&0) {
        return Err(DecodeError::Invalid("a zero among the sparse values"));
    }
    let mut present = present.into_iter();
    let res: Vec<i64> = mask
        .into_iter()
        .map(|nonzero| {
            if nonzero {
                present.next().unwrap_or(0)
            } else {
                0
            }
        })
        .collect();
    Ok(integrate(res, order))
}

#[cfg(test)]
#[path = "pcol_tests.rs"]
mod tests;
