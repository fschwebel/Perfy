//! Chunk blob: the samples of one series over one chunk interval (sealed 4 h chunks, day chunks after
//! compaction).
//!
//! Envelope kind [`BlobKind::Chunk`], format version [`VERSION`], codec byte = the value codec chosen by
//! [`for64::encode`]. Payload: sample count `n` (varint, at most [`MAX_CHUNK_SAMPLES`]) | validity of the
//! `n` samples | the valid values in order, encoded with the codec | flag exceptions. Timestamps are not
//! stored here: they come from the group's ticks blob. Decoding verifies the envelope first, caps every
//! count before allocating and rejects trailing bytes. Decoding is permissive about equivalent encodings
//! (for example RUNS where BITMAP would be smaller, a non-minimal FOR64 base or width): no part of the
//! design compares re-encoded bytes, and the golden tests pin the encoder's own output.

use crate::bytes::{DecodeError, Reader, Writer, varint_len};
use crate::capped::capped;
use crate::envelope::{self, BlobKind, EnvelopeError};
use crate::for64::{self, Codec};
use crate::validity::{
    MAX_CHUNK_SAMPLES, decode_flags, decode_validity, encode_flags, encode_validity, max_flags_len,
    max_validity_len,
};
use perfy_model::frame::SampleFlags;
use rusqlite::types::ValueRef;
use std::fmt;

/// Format version written by [`encode_chunk`] and accepted by [`decode_chunk`].
pub const VERSION: u8 = 0;

/// An upper bound of the bytes of a chunk blob (item 518, BC-3327): each part at its most for
/// [`MAX_CHUNK_SAMPLES`] samples, the most [`encode_chunk`] encodes: the envelope, the sample count, the validity
/// ([`max_validity_len`], a bitmap), the values ([`for64::max_len`], every sample valid) and the flag exceptions
/// ([`max_flags_len`], every sample flagged). The parts are not all at their most at once (every sample valid takes a
/// one-byte validity): the largest chunk takes more than 98 % of it. 10 706 972 bytes. Every read of `raw_chunk`
/// refuses a longer blob unread ([`chunk_data!`]).
pub const MAX_BLOB: usize = envelope::OVERHEAD
    + varint_len(MAX_CHUNK_SAMPLES as u64)
    + max_validity_len(MAX_CHUNK_SAMPLES)
    + for64::max_len(MAX_CHUNK_SAMPLES)
    + max_flags_len(MAX_CHUNK_SAMPLES);

// `chunk_data!` states the cap as a number: a change of the limits fails the build until it is updated.
const _: () = assert!(MAX_BLOB == 10_706_972);

/// Why a chunk blob longer than [`MAX_BLOB`] is refused.
pub const TOO_LONG: DecodeError = DecodeError::TooLarge {
    what: "chunk blob size in bytes",
    max: MAX_BLOB as u64,
};

/// Why a chunk value that is no blob is refused (NULL included: the column is NOT NULL).
const NO_BLOB: &str = "chunk row value that is no blob";

/// The value of a `raw_chunk` row's `data` column `$col` that every read selects in its place (item 518,
/// [`crate::capped::capped_blob!`] with the cap [`MAX_BLOB`] written as a number): the blob when it has at most that
/// many bytes, else -1, unread. [`stored`] reads what it selects.
macro_rules! chunk_data {
    ($col:literal) => {
        crate::capped::capped_blob!($col, "10706972")
    };
}
pub(crate) use chunk_data;

/// The blob of a chunk row as [`chunk_data!`] selects it; a blob longer than [`MAX_BLOB`] (selected as -1) and a
/// value that is no blob are refused with their reason.
pub(crate) fn stored(value: ValueRef<'_>) -> Result<&[u8], DecodeError> {
    capped(value, TOO_LONG, NO_BLOB)?.ok_or(DecodeError::Invalid(NO_BLOB))
}

/// One stored sample: its quantized value (`None` when the sample is invalid) and its flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkSample {
    pub value: Option<i64>,
    pub flags: SampleFlags,
}

impl ChunkSample {
    /// The value rollups and queries may use: none for an IMPLAUSIBLE sample (DEC-125).
    pub fn usable(&self) -> Option<i64> {
        self.value.filter(|_| self.flags.is_usable())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkError {
    /// The writer passed more samples than a chunk may hold.
    TooManySamples(usize),
    Envelope(EnvelopeError),
    UnknownCodec(u8),
    Decode(DecodeError),
}

impl fmt::Display for ChunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChunkError::TooManySamples(n) => write!(
                f,
                "{n} samples exceed the chunk limit of {MAX_CHUNK_SAMPLES}"
            ),
            ChunkError::Envelope(e) => write!(f, "chunk envelope: {e}"),
            ChunkError::UnknownCodec(c) => write!(f, "unknown chunk codec {c}"),
            ChunkError::Decode(e) => write!(f, "chunk payload: {e}"),
        }
    }
}

impl std::error::Error for ChunkError {}

impl From<EnvelopeError> for ChunkError {
    fn from(e: EnvelopeError) -> Self {
        ChunkError::Envelope(e)
    }
}

impl From<DecodeError> for ChunkError {
    fn from(e: DecodeError) -> Self {
        ChunkError::Decode(e)
    }
}

/// Encodes `samples` as a sealed chunk blob.
pub fn encode_chunk(samples: &[ChunkSample]) -> Result<Vec<u8>, ChunkError> {
    if samples.len() > MAX_CHUNK_SAMPLES {
        return Err(ChunkError::TooManySamples(samples.len()));
    }
    let valid: Vec<bool> = samples.iter().map(|s| s.value.is_some()).collect();
    let values: Vec<i64> = samples.iter().filter_map(|s| s.value).collect();
    let flags: Vec<SampleFlags> = samples.iter().map(|s| s.flags).collect();
    let (codec, encoded) = for64::encode(&values);
    let mut w = Writer::new();
    w.varint(samples.len() as u64);
    encode_validity(&valid, &mut w);
    w.bytes(&encoded);
    encode_flags(&flags, &mut w);
    Ok(envelope::seal(
        BlobKind::Chunk,
        VERSION,
        codec as u8,
        &w.into_vec(),
    ))
}

/// Verifies and decodes a chunk blob.
pub fn decode_chunk(blob: &[u8]) -> Result<Vec<ChunkSample>, ChunkError> {
    let opened = envelope::open(blob, BlobKind::Chunk, &[VERSION])?;
    let codec = Codec::from_byte(opened.codec).ok_or(ChunkError::UnknownCodec(opened.codec))?;
    let mut r = Reader::new(opened.payload);
    let n = r.count("chunk samples", MAX_CHUNK_SAMPLES as u64)?;
    let valid = decode_validity(n, &mut r)?;
    let valid_count = valid.iter().filter(|&&v| v).count();
    let values = for64::decode(codec, valid_count, &mut r)?;
    if values.len() != valid_count {
        return Err(DecodeError::Invalid("value count differs from the validity mask").into());
    }
    let flags = decode_flags(n, &mut r)?;
    r.finish()?;
    let mut values = values.into_iter();
    Ok(valid
        .into_iter()
        .zip(flags)
        .map(|(is_valid, flags)| ChunkSample {
            value: if is_valid { values.next() } else { None },
            flags,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::for64::tests::shaped;
    use perfy_testkit::{Rng, check};
    use std::path::{Path, PathBuf};

    fn random_samples(rng: &mut Rng) -> Vec<ChunkSample> {
        let n = rng.below(600) as usize;
        let values = shaped(rng, n);
        let invalid_share = [0.0, 0.0, 0.05, 0.5, 1.0][rng.below(5) as usize];
        let flag_share = [0.0, 0.01, 0.3][rng.below(3) as usize];
        values
            .into_iter()
            .map(|v| ChunkSample {
                value: (!rng.chance(invalid_share)).then_some(v),
                // Any combination of the flags this build knows, not none (BC-3428).
                flags: if rng.chance(flag_share) {
                    SampleFlags::from_bits(rng.next_u64() as u8 & SampleFlags::ALL.bits())
                        .filter(|f| !f.is_empty())
                        .unwrap_or(SampleFlags::STALE)
                } else {
                    SampleFlags::NONE
                },
            })
            .collect()
    }

    #[test]
    fn chunks_round_trip() {
        check("chunk-round-trip", 20_000, |rng, _| {
            let samples = random_samples(rng);
            let blob = encode_chunk(&samples).map_err(|e| e.to_string())?;
            let back = decode_chunk(&blob).map_err(|e| e.to_string())?;
            if back == samples {
                Ok(())
            } else {
                Err(format!(
                    "{} samples differ after a round trip",
                    samples.len()
                ))
            }
        });
    }

    fn sample(value: Option<i64>) -> ChunkSample {
        ChunkSample {
            value,
            flags: SampleFlags::NONE,
        }
    }

    /// Item 518: the largest chunk the encoder writes fits under [`MAX_BLOB`]: [`MAX_CHUNK_SAMPLES`] samples, the most
    /// a chunk holds, every one valid with a random 64-bit value (FOR64's widest frames) and flagged (two bytes of
    /// flag exceptions per sample); it takes more than 98 % of the cap.
    #[test]
    fn the_largest_chunk_fits_under_the_cap() {
        let mut rng = Rng::new(518);
        let largest: Vec<ChunkSample> = (0..MAX_CHUNK_SAMPLES)
            .map(|_| ChunkSample {
                value: Some(rng.next_u64() as i64),
                flags: SampleFlags::from_bits(1 + rng.below(127) as u8)
                    .unwrap_or(SampleFlags::STALE),
            })
            .collect();
        let len = encode_chunk(&largest).expect("encode").len();
        assert!(len <= MAX_BLOB && len * 100 > MAX_BLOB * 98, "{len} bytes");
    }

    fn golden(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(name)
    }

    /// One fixed chunk per value codec; the layout must never change for format version 0.
    #[test]
    fn layout_is_stable_for_every_codec() {
        let stale = ChunkSample {
            value: None,
            flags: SampleFlags::STALE,
        };
        let cases: [(&str, Codec, Vec<ChunkSample>); 4] = [
            (
                "chunk-v0-empty.hex",
                Codec::Empty,
                vec![stale, stale, stale],
            ),
            (
                "chunk-v0-const.hex",
                Codec::Const,
                vec![sample(Some(42)), sample(None), sample(Some(42))],
            ),
            (
                "chunk-v0-rle.hex",
                Codec::Rle,
                [7, 7, 7, 7, -3, -3, -3, -3]
                    .map(|v| sample(Some(v)))
                    .to_vec(),
            ),
            (
                "chunk-v0-for64.hex",
                Codec::For64,
                [100, 103, 101, 110, 98, 105]
                    .map(|v| sample(Some(v)))
                    .into_iter()
                    .chain([ChunkSample {
                        value: Some(104),
                        flags: SampleFlags::RESET,
                    }])
                    .collect(),
            ),
        ];
        for (file, codec, samples) in cases {
            let blob = encode_chunk(&samples).expect("encode");
            assert_eq!(blob[4], codec as u8, "{file} must exercise {codec:?}");
            perfy_testkit::golden::assert_bytes(&golden(file), &blob);
            assert_eq!(decode_chunk(&blob).expect("decode"), samples, "{file}");
        }
    }

    fn sealed(codec: u8, payload: &[u8]) -> Vec<u8> {
        envelope::seal(BlobKind::Chunk, VERSION, codec, payload)
    }

    #[test]
    fn inconsistent_payloads_are_errors() {
        // A constant codec for a chunk whose samples are all invalid (n = 2, validity NONE, value 0).
        assert!(decode_chunk(&sealed(Codec::Const as u8, &[2, 1, 0, 0])).is_err());
        // An empty codec although one sample is valid (n = 1, validity ALL, no flags).
        assert!(decode_chunk(&sealed(Codec::Empty as u8, &[1, 0, 0])).is_err());
        // A sample count above the chunk limit is refused before any allocation.
        let mut w = Writer::new();
        w.varint(MAX_CHUNK_SAMPLES as u64 + 1);
        assert_eq!(
            decode_chunk(&sealed(Codec::Empty as u8, &w.into_vec())),
            Err(ChunkError::Decode(DecodeError::TooLarge {
                what: "chunk samples",
                max: MAX_CHUNK_SAMPLES as u64
            }))
        );
        // Trailing bytes after the flag exceptions.
        assert!(decode_chunk(&sealed(Codec::Empty as u8, &[0, 0, 0, 9])).is_err());
        // An unknown codec byte and a wrong blob kind.
        assert_eq!(
            decode_chunk(&sealed(9, &[0, 0, 0])),
            Err(ChunkError::UnknownCodec(9))
        );
        let ticks = envelope::seal(BlobKind::Ticks, VERSION, 0, &[0, 0, 0]);
        assert!(matches!(
            decode_chunk(&ticks),
            Err(ChunkError::Envelope(EnvelopeError::WrongKind { .. }))
        ));
    }

    /// Payloads behind a valid envelope reach the payload decoder; none may panic.
    #[test]
    fn arbitrary_payloads_never_panic() {
        check("chunk-arbitrary-payload", 100_000, |rng, _| {
            let codec = rng.below(5) as u8;
            let len = rng.below(40) as usize;
            let mut payload = rng.bytes(len);
            if let Some(first) = payload.first_mut() {
                *first %= 64;
            }
            let _ = decode_chunk(&sealed(codec, &payload));
            Ok(())
        });
    }
}
