//! Bounded byte reader and writer with LEB128 varints and zigzag mapping.
//!
//! Decoding never panics and never allocates more than the caller-provided caps allow: every read is
//! bounds-checked, varints must be canonical (no overlong forms, no overflow), and counts are checked
//! against a maximum before any allocation.

use std::fmt;

/// Maps signed to unsigned so that small magnitudes stay small: 0, -1, 1, -2, ... → 0, 1, 2, 3, ...
pub const fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

/// Inverse of [`zigzag`].
pub const fn unzigzag(u: u64) -> i64 {
    ((u >> 1) as i64) ^ -((u & 1) as i64)
}

/// The bytes of `v` as a varint ([`Writer::varint`]): the caps of a blob's size are computed from it.
pub const fn varint_len(mut v: u64) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    Truncated,
    OverlongVarint,
    VarintOverflow,
    TrailingBytes,
    TooLarge { what: &'static str, max: u64 },
    Invalid(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Truncated => f.write_str("truncated data"),
            DecodeError::OverlongVarint => f.write_str("overlong varint"),
            DecodeError::VarintOverflow => f.write_str("varint overflows 64 bits"),
            DecodeError::TrailingBytes => f.write_str("unexpected trailing bytes"),
            DecodeError::TooLarge { what, max } => write!(f, "{what} exceeds the limit of {max}"),
            DecodeError::Invalid(what) => write!(f, "invalid data: {what}"),
        }
    }
}

impl std::error::Error for DecodeError {}

pub type Result<T> = std::result::Result<T, DecodeError>;

/// Growable output buffer.
#[derive(Debug, Default, Clone)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn bytes(&mut self, v: &[u8]) {
        self.buf.extend_from_slice(v);
    }

    /// Unsigned LEB128 (canonical: shortest form).
    pub fn varint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.buf.push((v as u8) | 0x80);
            v >>= 7;
        }
        self.buf.push(v as u8);
    }

    pub fn zigzag(&mut self, v: i64) {
        self.varint(zigzag(v));
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }
}

/// Bounds-checked reader over a byte slice.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    pub fn u8(&mut self) -> Result<u8> {
        let b = *self.data.get(self.pos).ok_or(DecodeError::Truncated)?;
        self.pos += 1;
        Ok(b)
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(DecodeError::Truncated)?;
        let s = self.data.get(self.pos..end).ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(s)
    }

    /// Canonical unsigned LEB128.
    pub fn varint(&mut self) -> Result<u64> {
        let mut value: u64 = 0;
        for i in 0..10u32 {
            let b = self.u8()?;
            let payload = u64::from(b & 0x7f);
            if i == 9 && payload > 1 {
                return Err(DecodeError::VarintOverflow);
            }
            value |= payload << (7 * i);
            if b & 0x80 == 0 {
                if b == 0 && i > 0 {
                    return Err(DecodeError::OverlongVarint);
                }
                return Ok(value);
            }
        }
        Err(DecodeError::VarintOverflow)
    }

    pub fn zigzag(&mut self) -> Result<i64> {
        self.varint().map(unzigzag)
    }

    /// A count that must not exceed `max` (checked before any allocation).
    pub fn count(&mut self, what: &'static str, max: u64) -> Result<usize> {
        let n = self.varint()?;
        if n > max {
            return Err(DecodeError::TooLarge { what, max });
        }
        usize::try_from(n).map_err(|_| DecodeError::TooLarge { what, max })
    }

    /// Succeeds only if every byte was consumed.
    pub fn finish(&self) -> Result<()> {
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(DecodeError::TrailingBytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::check;

    #[test]
    fn zigzag_maps_small_magnitudes_to_small_codes() {
        assert_eq!([0, -1, 1, -2, 2].map(zigzag), [0, 1, 2, 3, 4]);
        assert_eq!(zigzag(i64::MIN), u64::MAX);
        assert_eq!(zigzag(i64::MAX), u64::MAX - 1);
        for v in [0, 1, -1, i64::MIN, i64::MAX, 12345, -98765] {
            assert_eq!(unzigzag(zigzag(v)), v);
        }
    }

    #[test]
    fn varints_round_trip_and_are_canonical() {
        check("varint-round-trip", 50_000, |rng, _| {
            let v = rng.edgy_i64();
            let mut w = Writer::new();
            w.zigzag(v);
            w.varint(v as u64);
            let bytes = w.into_vec();
            let mut r = Reader::new(&bytes);
            let a = r.zigzag().map_err(|e| e.to_string())?;
            let b = r.varint().map_err(|e| e.to_string())?;
            r.finish().map_err(|e| e.to_string())?;
            if a == v && b == v as u64 {
                Ok(())
            } else {
                Err(format!("{v}: got {a} and {b}"))
            }
        });
    }

    #[test]
    fn known_encodings() {
        let enc = |v: u64| {
            let mut w = Writer::new();
            w.varint(v);
            w.into_vec()
        };
        assert_eq!(enc(0), [0x00]);
        assert_eq!(enc(127), [0x7f]);
        assert_eq!(enc(128), [0x80, 0x01]);
        assert_eq!(enc(300), [0xac, 0x02]);
        assert_eq!(enc(u64::MAX).len(), 10);
    }

    #[test]
    fn malformed_varints_are_rejected() {
        let read = |b: &[u8]| Reader::new(b).varint();
        assert_eq!(read(&[]), Err(DecodeError::Truncated));
        assert_eq!(read(&[0x80]), Err(DecodeError::Truncated));
        assert_eq!(read(&[0x80, 0x00]), Err(DecodeError::OverlongVarint));
        assert_eq!(read(&[0xff, 0x80, 0x00]), Err(DecodeError::OverlongVarint));
        let mut too_big = vec![0xff; 9];
        too_big.push(0x02);
        assert_eq!(read(&too_big), Err(DecodeError::VarintOverflow));
        let mut max = vec![0xff; 9];
        max.push(0x01);
        assert_eq!(read(&max), Ok(u64::MAX));
    }

    #[test]
    fn counts_are_capped_before_allocation_and_trailing_bytes_detected() {
        let mut w = Writer::new();
        w.varint(1_000_001);
        let b = w.into_vec();
        assert!(matches!(
            Reader::new(&b).count("values", 1_000_000),
            Err(DecodeError::TooLarge { .. })
        ));
        let mut r = Reader::new(&[1, 2]);
        r.u8().expect("one byte");
        assert_eq!(r.finish(), Err(DecodeError::TrailingBytes));
        assert_eq!(Reader::new(&[1, 2]).bytes(3), Err(DecodeError::Truncated));
    }

    #[test]
    fn accepted_varints_re_encode_to_the_same_bytes() {
        check("varint-canonical", 50_000, |rng, _| {
            let len = 1 + rng.below(10) as usize;
            let bytes = rng.bytes(len);
            let mut r = Reader::new(&bytes);
            if let Ok(v) = r.varint() {
                let consumed = bytes.len() - r.remaining();
                let mut w = Writer::new();
                w.varint(v);
                if w.into_vec() != bytes[..consumed] {
                    return Err(format!("non-canonical form accepted: {bytes:02x?}"));
                }
            }
            Ok(())
        });
    }
}
