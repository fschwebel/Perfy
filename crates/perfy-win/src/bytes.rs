//! Bounded reads from byte buffers filled by the OS or by firmware.
//!
//! Every reader returns `None` instead of panicking when the requested range does not fit, so that a
//! short, truncated or hostile buffer can never cause an out-of-bounds access. [`AlignedBuf`] is the
//! 8-byte aligned output buffer handed to APIs that write structures containing 64-bit fields.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

/// `len` bytes starting at `off`, if they are all inside `b`.
pub fn slice_at(b: &[u8], off: usize, len: usize) -> Option<&[u8]> {
    b.get(off..off.checked_add(len)?)
}

fn array_at<const N: usize>(b: &[u8], off: usize) -> Option<[u8; N]> {
    slice_at(b, off, N)?.try_into().ok()
}

pub fn u8_at(b: &[u8], off: usize) -> Option<u8> {
    b.get(off).copied()
}

pub fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    array_at(b, off).map(u16::from_le_bytes)
}

pub fn i16_at(b: &[u8], off: usize) -> Option<i16> {
    array_at(b, off).map(i16::from_le_bytes)
}

pub fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    array_at(b, off).map(u32::from_le_bytes)
}

pub fn i32_at(b: &[u8], off: usize) -> Option<i32> {
    array_at(b, off).map(i32::from_le_bytes)
}

pub fn u64_at(b: &[u8], off: usize) -> Option<u64> {
    array_at(b, off).map(u64::from_le_bytes)
}

pub fn i64_at(b: &[u8], off: usize) -> Option<i64> {
    array_at(b, off).map(i64::from_le_bytes)
}

pub fn f64_at(b: &[u8], off: usize) -> Option<f64> {
    array_at(b, off).map(f64::from_le_bytes)
}

/// Unsigned little-endian integer of `len` bytes (1 to 8), for example a 48-bit SMART raw value.
pub fn uint_le(b: &[u8], off: usize, len: usize) -> Option<u64> {
    if len == 0 || len > 8 {
        return None;
    }
    let mut out = [0u8; 8];
    out.get_mut(..len)?.copy_from_slice(slice_at(b, off, len)?);
    Some(u64::from_le_bytes(out))
}

/// UTF-16LE text of exactly `len_bytes` bytes at `off` (odd lengths and unpaired surrogates are
/// rejected or replaced: the result is lossy, never a panic).
pub fn utf16_at(b: &[u8], off: usize, len_bytes: usize) -> Option<String> {
    let raw = slice_at(b, off, len_bytes)?;
    if !len_bytes.is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// NUL-terminated UTF-16LE text at `off`, reading at most `max_units` code units and never past the
/// end of `b`. A missing terminator inside the bound yields the text up to the bound.
pub fn utf16z_at(b: &[u8], off: usize, max_units: usize) -> Option<String> {
    let tail = b.get(off..)?;
    let units: Vec<u16> = tail
        .as_chunks::<2>()
        .0
        .iter()
        .take(max_units)
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// NUL-terminated ASCII or UTF-8 text at `off` (at most `max` bytes); invalid UTF-8 is replaced.
pub fn cstr_at(b: &[u8], off: usize, max: usize) -> Option<String> {
    let tail = b.get(off..)?;
    let end = tail
        .iter()
        .take(max)
        .position(|&c| c == 0)
        .unwrap_or(tail.len().min(max));
    Some(String::from_utf8_lossy(tail.get(..end)?).into_owned())
}

/// Offset inside a buffer of a pointer the OS wrote into that same buffer (`base` is the address of
/// the buffer's first byte). `None` when the pointer is null or `len` bytes from it do not fit.
pub fn ptr_to_offset(ptr: u64, base: usize, buf_len: usize, len: usize) -> Option<usize> {
    if ptr == 0 {
        return None;
    }
    let off = usize::try_from(ptr).ok()?.checked_sub(base)?;
    (off.checked_add(len)? <= buf_len).then_some(off)
}

/// UTF-16 code units up to the first NUL (or all of them).
pub fn wide_until_nul(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(units.get(..end).unwrap_or(units))
}

/// `s` as NUL-terminated UTF-16, for `PCWSTR` arguments.
pub fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Splits a `REG_MULTI_SZ`-style list (strings separated by NUL, ended by an empty string) into its
/// non-empty entries, without their terminators.
pub fn split_multi_sz(units: &[u16]) -> Vec<Vec<u16>> {
    units
        .split(|&u| u == 0)
        .take_while(|s| !s.is_empty())
        .map(<[u16]>::to_vec)
        .collect()
}

/// A GUID as one 128-bit value, in the order of its text form (`from_u128` inverse).
pub fn guid_to_u128(g: &windows_sys::core::GUID) -> u128 {
    (u128::from(g.data1) << 96)
        | (u128::from(g.data2) << 80)
        | (u128::from(g.data3) << 64)
        | u128::from(u64::from_be_bytes(g.data4))
}

/// An 8-byte aligned, zero-initialised output buffer with a separate "bytes written" length.
pub struct AlignedBuf {
    words: Vec<u64>,
    len: usize,
}

impl AlignedBuf {
    /// A buffer of at least `bytes` bytes (rounded up to a multiple of 8).
    pub fn zeroed(bytes: usize) -> Self {
        let words = bytes.div_ceil(8);
        Self {
            words: vec![0; words],
            len: 0,
        }
    }

    /// Capacity in bytes.
    pub fn capacity(&self) -> usize {
        self.words.len().saturating_mul(8)
    }

    /// Capacity in bytes as the `u32` most APIs take (saturated).
    pub fn capacity_u32(&self) -> u32 {
        u32::try_from(self.capacity()).unwrap_or(u32::MAX)
    }

    pub fn as_mut_ptr(&mut self) -> *mut core::ffi::c_void {
        self.words.as_mut_ptr().cast()
    }

    /// Address of the first byte, used to turn pointers written into the buffer into offsets.
    pub fn base(&self) -> usize {
        self.words.as_ptr().addr()
    }

    /// Records how many bytes the API wrote (clamped to the capacity).
    pub fn set_len(&mut self, len: usize) {
        self.len = len.min(self.capacity());
    }

    /// The bytes written so far.
    pub fn bytes(&self) -> &[u8] {
        let len = self.len.min(self.capacity());
        // SAFETY: the pointer comes from a live `Vec<u64>` of `capacity()` bytes, `len` is clamped to
        // that capacity, every byte is initialised (the vector was zero-filled), `u8` has no alignment
        // or validity requirement, and the returned slice borrows `self`, so the vector outlives it.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast::<u8>(), len) }
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    #[test]
    fn integer_reads_are_little_endian_and_bounded() {
        let b = [1u8, 2, 3, 4, 5, 6, 7, 8, 9];
        assert_eq!(u16_at(&b, 0), Some(0x0201));
        assert_eq!(u32_at(&b, 1), Some(0x0504_0302));
        assert_eq!(u64_at(&b, 1), Some(0x0908_0706_0504_0302));
        assert_eq!(u64_at(&b, 2), None);
        assert_eq!(u32_at(&b, usize::MAX), None);
        assert_eq!(uint_le(&b, 0, 6), Some(0x0605_0403_0201));
        assert_eq!(uint_le(&b, 0, 9), None);
    }

    #[test]
    fn utf16_readers_stop_at_nul_and_at_the_end() {
        let mut b = Vec::new();
        for u in "AB".encode_utf16().chain([0, 0x43]) {
            b.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(utf16z_at(&b, 0, 64).as_deref(), Some("AB"));
        assert_eq!(utf16z_at(&b, 6, 64).as_deref(), Some("C"));
        assert_eq!(utf16_at(&b, 0, 4).as_deref(), Some("AB"));
        assert_eq!(utf16_at(&b, 0, 3), None);
        assert_eq!(utf16_at(&b, 4, 8), None);
    }

    #[test]
    fn pointers_outside_the_buffer_have_no_offset() {
        assert_eq!(ptr_to_offset(0x1010, 0x1000, 64, 8), Some(0x10));
        assert_eq!(ptr_to_offset(0x1040, 0x1000, 64, 1), None);
        assert_eq!(ptr_to_offset(0x0FFF, 0x1000, 64, 1), None);
        assert_eq!(ptr_to_offset(0, 0, 64, 1), None);
    }

    #[test]
    fn multi_sz_lists_split_into_entries() {
        let units: Vec<u16> = "a\0bc\0\0junk".encode_utf16().collect();
        let parts = split_multi_sz(&units);
        assert_eq!(parts.len(), 2);
        assert_eq!(String::from_utf16_lossy(&parts[1]), "bc");
        assert!(split_multi_sz(&[0, 0]).is_empty());
    }

    #[test]
    fn aligned_buffer_is_aligned_and_clamps_its_length() {
        let mut buf = AlignedBuf::zeroed(13);
        assert_eq!(buf.capacity(), 16);
        assert_eq!(buf.base() % 8, 0);
        buf.set_len(100);
        assert_eq!(buf.bytes().len(), 16);
        buf.set_len(3);
        assert_eq!(buf.bytes(), &[0, 0, 0]);
    }

    #[test]
    fn guid_round_trips_through_u128() {
        let v = 0x45bd8344_7ed6_49cf_a440_c276c933b053_u128;
        assert_eq!(guid_to_u128(&windows_sys::core::GUID::from_u128(v)), v);
    }

    #[test]
    fn cstr_reads_up_to_nul() {
        assert_eq!(cstr_at(b"abc\0def", 0, 64).as_deref(), Some("abc"));
        assert_eq!(cstr_at(b"abc", 1, 64).as_deref(), Some("bc"));
        assert_eq!(cstr_at(b"abc", 4, 64), None);
    }
}
