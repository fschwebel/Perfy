//! Bounded primitives of the wire codec: a writer, a bounds-checked reader, canonical LEB128 varints,
//! the [`Wire`] trait and the `wire_struct!` macro that derives it for plain structs.
//!
//! Decoding never panics and never allocates more than the caps allow: every read is bounds-checked,
//! varints must be in their shortest form, booleans and option markers must be 0 or 1, floats must be
//! finite, and list counts are checked against their cap and against the remaining input before any
//! allocation. Encoders apply the same caps, so every encoded value decodes again (docs/design/ipc.md §2).

use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use std::fmt;

/// Why bytes were refused by a decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The input ended inside a value.
    Truncated,
    /// A varint used more bytes than its shortest form.
    OverlongVarint,
    /// A varint does not fit in 64 bits.
    VarintOverflow,
    /// Bytes remain after the last field of a message or frame.
    TrailingBytes,
    /// A count, length or integer exceeds its cap.
    TooLarge { what: &'static str, max: u64 },
    /// A tag, code or marker byte has no meaning in this protocol version.
    UnknownTag { what: &'static str, tag: u64 },
    /// A value breaks a rule of its type (non-finite float, unsorted ids, invalid name, ...).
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
            DecodeError::UnknownTag { what, tag } => write!(f, "unknown {what} {tag}"),
            DecodeError::Invalid(what) => write!(f, "invalid data: {what}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Why a value could not be encoded: it breaks a cap or a rule that its decoder enforces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    TooLarge { what: &'static str, max: u64 },
    Invalid(&'static str),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::TooLarge { what, max } => write!(f, "{what} exceeds the limit of {max}"),
            EncodeError::Invalid(what) => write!(f, "cannot encode: {what}"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// Lists are preallocated for at most this many elements; beyond it they grow as elements are actually
/// decoded, so memory stays proportional to the input consumed.
const PREALLOC_MAX: usize = 256;

/// Growable output buffer.
#[derive(Debug, Default, Clone)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    /// A writer whose buffer holds `capacity` bytes before it grows (item 539: a message whose length is known
    /// is encoded without the buffer doubling, which held up to twice its size).
    pub fn with_capacity(capacity: usize) -> Writer {
        Writer {
            buf: Vec::with_capacity(capacity),
        }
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

    /// Unsigned LEB128 in its shortest form.
    pub fn varint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.buf.push(low7(v) | 0x80);
            v = v.wrapping_shr(7);
        }
        self.buf.push(low7(v));
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }
}

/// The bytes [`Writer::varint`] writes for `v`: 1 to 10.
pub const fn varint_len(v: u64) -> usize {
    // 64 bits less the leading zeros, in groups of 7, and at least one byte for 0.
    let bits = 64usize.saturating_sub(v.leading_zeros() as usize);
    if bits == 0 { 1 } else { bits.div_ceil(7) }
}

/// The low 7 bits of `v`.
fn low7(v: u64) -> u8 {
    (v & 0x7f) as u8
}

/// Bit positions of the ten 7-bit groups of a 64-bit LEB128 varint.
const VARINT_SHIFTS: [u32; 10] = [0, 7, 14, 21, 28, 35, 42, 49, 56, 63];

/// Bounds-checked reader over a byte slice.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { rest: data }
    }

    /// Bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.rest.len()
    }

    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        let (&b, rest) = self.rest.split_first().ok_or(DecodeError::Truncated)?;
        self.rest = rest;
        Ok(b)
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let (head, rest) = self
            .rest
            .split_at_checked(n)
            .ok_or(DecodeError::Truncated)?;
        self.rest = rest;
        Ok(head)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let head = self.bytes(N)?;
        <[u8; N]>::try_from(head).map_err(|_| DecodeError::Truncated)
    }

    /// Unsigned LEB128; overlong forms and values above `u64::MAX` are refused.
    pub fn varint(&mut self) -> Result<u64, DecodeError> {
        let mut value: u64 = 0;
        for (i, shift) in VARINT_SHIFTS.into_iter().enumerate() {
            let b = self.u8()?;
            let payload = u64::from(b & 0x7f);
            if i == 9 && payload > 1 {
                return Err(DecodeError::VarintOverflow);
            }
            value |= payload.wrapping_shl(shift);
            if b & 0x80 == 0 {
                if b == 0 && i > 0 {
                    return Err(DecodeError::OverlongVarint);
                }
                return Ok(value);
            }
        }
        Err(DecodeError::VarintOverflow)
    }

    /// A list or text length: at most `max`, and at most the remaining input (every list element and
    /// every text byte takes at least one byte), checked before anything is allocated.
    pub fn count(&mut self, what: &'static str, max: usize) -> Result<usize, DecodeError> {
        let n = self.varint()?;
        let too_large = DecodeError::TooLarge {
            what,
            max: max as u64,
        };
        let n = usize::try_from(n).map_err(|_| too_large.clone())?;
        if n > max {
            return Err(too_large);
        }
        if n > self.remaining() {
            return Err(DecodeError::Truncated);
        }
        Ok(n)
    }

    /// Succeeds only if every byte was consumed.
    pub fn finish(&self) -> Result<(), DecodeError> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::TrailingBytes)
        }
    }
}

/// A type with one canonical wire encoding.
pub trait Wire: Sized {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError>;
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

/// Maps signed to unsigned so that small magnitudes stay small: 0, -1, 1, -2, ... → 0, 1, 2, 3, ...
pub const fn zigzag(v: i64) -> u64 {
    (v.wrapping_shl(1) ^ v.wrapping_shr(63)) as u64
}

/// Inverse of [`zigzag`].
pub const fn unzigzag(u: u64) -> i64 {
    (u.wrapping_shr(1) as i64) ^ (u & 1).wrapping_neg() as i64
}

impl Wire for u8 {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        w.u8(*self);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.u8()
    }
}

impl Wire for bool {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        w.u8(u8::from(*self));
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(DecodeError::UnknownTag {
                what: "boolean",
                tag: u64::from(other),
            }),
        }
    }
}

macro_rules! wire_unsigned {
    ($($ty:ty),*) => {$(
        impl Wire for $ty {
            fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
                w.varint(u64::from(*self));
                Ok(())
            }

            fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                <$ty>::try_from(r.varint()?).map_err(|_| DecodeError::TooLarge {
                    what: stringify!($ty),
                    max: u64::from(<$ty>::MAX),
                })
            }
        }
    )*};
}

wire_unsigned!(u16, u32, u64);

impl Wire for i64 {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        w.varint(zigzag(*self));
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.varint().map(unzigzag)
    }
}

/// Floats are IEEE 754 little-endian; NaN and infinities are refused in both directions.
macro_rules! wire_float {
    ($($ty:ty),*) => {$(
        impl Wire for $ty {
            fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
                if !self.is_finite() {
                    return Err(EncodeError::Invalid("non-finite float"));
                }
                w.bytes(&self.to_le_bytes());
                Ok(())
            }

            fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                let v = <$ty>::from_le_bytes(r.array()?);
                if v.is_finite() {
                    Ok(v)
                } else {
                    Err(DecodeError::Invalid("non-finite float"))
                }
            }
        }
    )*};
}

wire_float!(f32, f64);

/// An option is a marker byte (0 absent, 1 present) followed by the value when present.
impl<T: Wire> Wire for Option<T> {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            None => {
                w.u8(0);
                Ok(())
            }
            Some(v) => {
                w.u8(1);
                v.encode(w)
            }
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            0 => Ok(None),
            1 => T::decode(r).map(Some),
            other => Err(DecodeError::UnknownTag {
                what: "option marker",
                tag: u64::from(other),
            }),
        }
    }
}

/// A box is its value (large replies are boxed in the message enums).
impl<T: Wire> Wire for Box<T> {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        T::encode(self, w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        T::decode(r).map(Box::new)
    }
}

impl Wire for Timestamp {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.micros().encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        i64::decode(r).map(Timestamp::from_micros)
    }
}

impl Wire for SeriesId {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.0.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        u32::decode(r).map(SeriesId)
    }
}

impl Wire for GroupId {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.0.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        u16::decode(r).map(GroupId)
    }
}

/// Encodes a list as a varint count followed by the elements; refuses more than `max` elements.
pub fn encode_list<T: Wire>(
    w: &mut Writer,
    items: &[T],
    what: &'static str,
    max: usize,
) -> Result<(), EncodeError> {
    if items.len() > max {
        return Err(EncodeError::TooLarge {
            what,
            max: max as u64,
        });
    }
    w.varint(items.len() as u64);
    for item in items {
        item.encode(w)?;
    }
    Ok(())
}

/// Decodes a list written by [`encode_list`]; the count is checked before allocation.
pub fn decode_list<T: Wire>(
    r: &mut Reader<'_>,
    what: &'static str,
    max: usize,
) -> Result<Vec<T>, DecodeError> {
    let n = r.count(what, max)?;
    let mut out = Vec::with_capacity(n.min(PREALLOC_MAX));
    for _ in 0..n {
        out.push(T::decode(r)?);
    }
    Ok(out)
}

/// Encodes UTF-8 text as a varint byte length followed by the bytes; refuses more than `max` bytes.
pub fn encode_text(
    w: &mut Writer,
    text: &str,
    what: &'static str,
    max: usize,
) -> Result<(), EncodeError> {
    if text.len() > max {
        return Err(EncodeError::TooLarge {
            what,
            max: max as u64,
        });
    }
    w.varint(text.len() as u64);
    w.bytes(text.as_bytes());
    Ok(())
}

/// Decodes text written by [`encode_text`]; refuses invalid UTF-8.
pub fn decode_text(
    r: &mut Reader<'_>,
    what: &'static str,
    max: usize,
) -> Result<String, DecodeError> {
    let n = r.count(what, max)?;
    let bytes = r.bytes(n)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| DecodeError::Invalid("text is not UTF-8"))
}

/// Implements [`Wire`] for a struct whose fields are encoded one after the other, in the listed order.
///
/// Each field names its codec: `plain` (the field type implements [`Wire`]), `(list "what", MAX)` for a
/// `Vec` of [`Wire`] elements, or `(text "what", MAX)` for a `String` of at most `MAX` UTF-8 bytes.
macro_rules! wire_struct {
    ($ty:ident { $($field:ident : $codec:tt),+ $(,)? }) => {
        impl $crate::codec::Wire for $ty {
            fn encode(
                &self,
                w: &mut $crate::codec::Writer,
            ) -> Result<(), $crate::codec::EncodeError> {
                $( $crate::codec::wire_field!(encode w, &self.$field, $codec); )+
                Ok(())
            }

            fn decode(
                r: &mut $crate::codec::Reader<'_>,
            ) -> Result<Self, $crate::codec::DecodeError> {
                Ok($ty { $( $field: $crate::codec::wire_field!(decode r, $codec), )+ })
            }
        }
    };
}

/// One field of `wire_struct!`.
macro_rules! wire_field {
    (encode $w:ident, $v:expr, plain) => {
        $crate::codec::Wire::encode($v, $w)?
    };
    (encode $w:ident, $v:expr, (list $what:literal, $max:expr)) => {
        $crate::codec::encode_list($w, $v, $what, $max)?
    };
    (encode $w:ident, $v:expr, (text $what:literal, $max:expr)) => {
        $crate::codec::encode_text($w, $v, $what, $max)?
    };
    (decode $r:ident, plain) => {
        $crate::codec::Wire::decode($r)?
    };
    (decode $r:ident, (list $what:literal, $max:expr)) => {
        $crate::codec::decode_list($r, $what, $max)?
    };
    (decode $r:ident, (text $what:literal, $max:expr)) => {
        $crate::codec::decode_text($r, $what, $max)?
    };
}

/// Declares a field-less enum with stable numeric codes and implements [`Wire`] for it: the code is
/// written with the codec of the representation type (`u8` as one byte, `u16` as a varint), and an
/// unknown code is refused.
macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $ty:ident : $repr:ident, $what:literal {
            $( $(#[$vmeta:meta])* $variant:ident = $code:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr($repr)]
        $vis enum $ty {
            $( $(#[$vmeta])* $variant = $code ),+
        }

        impl $ty {
            /// Every variant, in code order.
            pub const ALL: &'static [$ty] = &[$($ty::$variant),+];

            /// Stable numeric code (append-only).
            pub const fn code(self) -> $repr {
                self as $repr
            }

            pub const fn from_code(code: $repr) -> Option<$ty> {
                match code {
                    $( $code => Some($ty::$variant), )+
                    _ => None,
                }
            }
        }

        impl $crate::codec::Wire for $ty {
            fn encode(
                &self,
                w: &mut $crate::codec::Writer,
            ) -> Result<(), $crate::codec::EncodeError> {
                $crate::codec::Wire::encode(&self.code(), w)
            }

            fn decode(
                r: &mut $crate::codec::Reader<'_>,
            ) -> Result<Self, $crate::codec::DecodeError> {
                let code = <$repr as $crate::codec::Wire>::decode(r)?;
                $ty::from_code(code).ok_or($crate::codec::DecodeError::UnknownTag {
                    what: $what,
                    tag: u64::from(code),
                })
            }
        }
    };
}

pub(crate) use {wire_enum, wire_field, wire_struct};

/// Encodes one value into a fresh buffer.
pub fn to_bytes<T: Wire>(value: &T) -> Result<Vec<u8>, EncodeError> {
    let mut w = Writer::new();
    value.encode(&mut w)?;
    Ok(w.into_vec())
}

/// Decodes exactly one value from `bytes`; trailing bytes are refused.
pub fn from_bytes<T: Wire>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut r = Reader::new(bytes);
    let value = T::decode(&mut r)?;
    r.finish()?;
    Ok(value)
}
