//! Ticks blob: the timestamps of one sample group over one sealed block, shared by every chunk of the
//! group's series for that block (sample `i` of a chunk belongs to tick `i`).
//!
//! Envelope kind [`BlobKind::Ticks`], format version [`VERSION`], codec byte = the value codec chosen by
//! [`for64::encode`] over the tick microseconds (UTC). Payload: tick count `n` (varint, at most
//! [`MAX_CHUNK_SAMPLES`]) | the `n` ticks encoded with the codec. Regular ticks become FOR64 with
//! delta-of-delta residuals of zero: about 2 bytes per frame of 128 ticks, 249 bytes for a 4 h block at
//! 1 Hz. Jittered ticks pack the jitter. Ticks must be strictly increasing; the decoder checks it, caps the
//! count before allocating and rejects trailing bytes.

use crate::bytes::{DecodeError, Reader, Writer, varint_len};
use crate::capped::capped;
use crate::envelope::{self, BlobKind, EnvelopeError};
use crate::for64::{self, Codec};
use crate::validity::MAX_CHUNK_SAMPLES;
use perfy_model::time::Timestamp;
use rusqlite::types::ValueRef;
use std::fmt;

/// Format version written by [`encode_ticks`] and accepted by [`decode_ticks`].
pub const VERSION: u8 = 0;

/// An upper bound of the bytes of a ticks blob (item 518, BC-3327): for [`MAX_CHUNK_SAMPLES`] ticks, the most
/// [`encode_ticks`] encodes, the envelope, the tick count and the ticks at their widest ([`for64::max_len`]: 64-bit
/// residuals in every frame). Strictly increasing ticks cannot have such residuals in every frame: their gaps sum to
/// less than 2^64, which keeps the residuals of their 8 192 frames to about 53 bits each (zigzag included), about
/// 7 MB. 8 478 744 bytes. Every read of `raw_ticks` refuses a longer blob unread ([`ticks_data!`]).
pub const MAX_BLOB: usize =
    envelope::OVERHEAD + varint_len(MAX_CHUNK_SAMPLES as u64) + for64::max_len(MAX_CHUNK_SAMPLES);

// `ticks_data!` states the cap as a number: a change of the limits fails the build until it is updated.
const _: () = assert!(MAX_BLOB == 8_478_744);

/// Why a ticks blob longer than [`MAX_BLOB`] is refused.
pub const TOO_LONG: DecodeError = DecodeError::TooLarge {
    what: "ticks blob size in bytes",
    max: MAX_BLOB as u64,
};

/// Why a ticks value that is no blob is refused (NULL included: the column is NOT NULL).
const NO_BLOB: &str = "ticks row value that is no blob";

/// The value of a `raw_ticks` row's `data` column `$col` that every read selects in its place (item 518,
/// [`crate::capped::capped_blob!`] with the cap [`MAX_BLOB`] written as a number): the blob when it has at most that
/// many bytes, else -1, unread. [`stored`] reads what it selects.
macro_rules! ticks_data {
    ($col:literal) => {
        crate::capped::capped_blob!($col, "8478744")
    };
}
pub(crate) use ticks_data;

/// The blob of a ticks row as [`ticks_data!`] selects it; a blob longer than [`MAX_BLOB`] (selected as -1) and a
/// value that is no blob are refused with their reason.
pub(crate) fn stored(value: ValueRef<'_>) -> Result<&[u8], DecodeError> {
    capped(value, TOO_LONG, NO_BLOB)?.ok_or(DecodeError::Invalid(NO_BLOB))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicksError {
    /// More ticks than a block may hold.
    TooManyTicks(usize),
    /// The ticks are not strictly increasing.
    NotIncreasing,
    Envelope(EnvelopeError),
    UnknownCodec(u8),
    Decode(DecodeError),
}

impl fmt::Display for TicksError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TicksError::TooManyTicks(n) => {
                write!(f, "{n} ticks exceed the block limit of {MAX_CHUNK_SAMPLES}")
            }
            TicksError::NotIncreasing => f.write_str("ticks are not strictly increasing"),
            TicksError::Envelope(e) => write!(f, "ticks envelope: {e}"),
            TicksError::UnknownCodec(c) => write!(f, "unknown ticks codec {c}"),
            TicksError::Decode(e) => write!(f, "ticks payload: {e}"),
        }
    }
}

impl std::error::Error for TicksError {}

impl From<EnvelopeError> for TicksError {
    fn from(e: EnvelopeError) -> Self {
        TicksError::Envelope(e)
    }
}

impl From<DecodeError> for TicksError {
    fn from(e: DecodeError) -> Self {
        TicksError::Decode(e)
    }
}

fn strictly_increasing(ticks: &[Timestamp]) -> bool {
    ticks.windows(2).all(|w| w[0] < w[1])
}

/// Encodes the ticks of one block as a ticks blob.
pub fn encode_ticks(ticks: &[Timestamp]) -> Result<Vec<u8>, TicksError> {
    if ticks.len() > MAX_CHUNK_SAMPLES {
        return Err(TicksError::TooManyTicks(ticks.len()));
    }
    if !strictly_increasing(ticks) {
        return Err(TicksError::NotIncreasing);
    }
    let micros: Vec<i64> = ticks.iter().map(|t| t.micros()).collect();
    let (codec, encoded) = for64::encode(&micros);
    let mut w = Writer::new();
    w.varint(ticks.len() as u64);
    w.bytes(&encoded);
    Ok(envelope::seal(
        BlobKind::Ticks,
        VERSION,
        codec as u8,
        &w.into_vec(),
    ))
}

/// Verifies and decodes a ticks blob.
pub fn decode_ticks(blob: &[u8]) -> Result<Vec<Timestamp>, TicksError> {
    let opened = envelope::open(blob, BlobKind::Ticks, &[VERSION])?;
    let codec = Codec::from_byte(opened.codec).ok_or(TicksError::UnknownCodec(opened.codec))?;
    let mut r = Reader::new(opened.payload);
    let n = r.count("block ticks", MAX_CHUNK_SAMPLES as u64)?;
    let micros = for64::decode(codec, n, &mut r)?;
    r.finish()?;
    if micros.len() != n {
        return Err(DecodeError::Invalid("tick count differs from the payload").into());
    }
    let ticks: Vec<Timestamp> = micros.into_iter().map(Timestamp::from_micros).collect();
    if !strictly_increasing(&ticks) {
        return Err(TicksError::NotIncreasing);
    }
    Ok(ticks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::check;
    use std::path::Path;

    fn ticks(micros: &[i64]) -> Vec<Timestamp> {
        micros.iter().copied().map(Timestamp::from_micros).collect()
    }

    #[test]
    fn ticks_round_trip() {
        check("ticks-round-trip", 20_000, |rng, _| {
            let n = rng.below(500) as usize;
            let period = [1_000_000, 100_000, 2_000_000, 1][rng.below(4) as usize];
            let mut t = rng.range_i64(-4_000_000_000_000_000, 4_000_000_000_000_000);
            let jitter = [0, period / 20][rng.below(2) as usize];
            let ticks: Vec<Timestamp> = (0..n)
                .map(|_| {
                    t += period + rng.range_i64(0, jitter);
                    if rng.chance(0.02) {
                        t += period * rng.range_i64(1, 10_000);
                    }
                    Timestamp::from_micros(t)
                })
                .collect();
            let blob = encode_ticks(&ticks).map_err(|e| e.to_string())?;
            let back = decode_ticks(&blob).map_err(|e| e.to_string())?;
            if back == ticks {
                Ok(())
            } else {
                Err(format!("{n} ticks differ after a round trip"))
            }
        });
    }

    /// Item 518: a ticks blob of [`MAX_CHUNK_SAMPLES`] ticks, the most a blob holds, whose gaps vary at random up to
    /// 2^43 µs (44-bit residuals in every frame, about 5.8 MB), fits under [`MAX_BLOB`]. It is a large blob, not the
    /// largest: the cap assumes 64-bit residuals in every frame, where strictly increasing ticks allow about 53 bits.
    #[test]
    fn a_ticks_blob_of_the_most_ticks_fits_under_the_cap() {
        let mut rng = perfy_testkit::Rng::new(518);
        let mut t = i64::MIN;
        let ticks: Vec<Timestamp> = (0..MAX_CHUNK_SAMPLES)
            .map(|_| {
                t += rng.range_i64(1, 1 << 43);
                Timestamp::from_micros(t)
            })
            .collect();
        let len = encode_ticks(&ticks).expect("encode").len();
        assert!(len <= MAX_BLOB && len * 100 > MAX_BLOB * 65, "{len} bytes");
    }

    #[test]
    fn a_regular_block_is_small() {
        let base = 1_728_000_000_000_000i64;
        let block: Vec<i64> = (0..14_400).map(|i| base + i * 1_000_000).collect();
        let blob = encode_ticks(&ticks(&block)).expect("encode");
        // 113 FOR64 frames of zero residuals: about 2 bytes per frame of 128 ticks.
        assert!(blob.len() < 300, "{} bytes", blob.len());
    }

    #[test]
    fn unordered_ticks_are_refused() {
        assert_eq!(
            encode_ticks(&ticks(&[5, 5])),
            Err(TicksError::NotIncreasing)
        );
        assert_eq!(
            encode_ticks(&ticks(&[5, 4])),
            Err(TicksError::NotIncreasing)
        );
        // A well-formed payload whose ticks decrease (CONST: twice 7) is refused by the decoder.
        let blob = envelope::seal(BlobKind::Ticks, VERSION, Codec::Const as u8, &[2, 14]);
        assert_eq!(decode_ticks(&blob), Err(TicksError::NotIncreasing));
    }

    #[test]
    fn layout_is_stable() {
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/ticks-v0.hex");
        let sample = ticks(&[1_000_000, 2_000_000, 3_000_000, 4_000_100, 5_000_000]);
        let blob = encode_ticks(&sample).expect("encode");
        perfy_testkit::golden::assert_bytes(&golden, &blob);
        assert_eq!(decode_ticks(&blob).expect("decode"), sample);
    }

    #[test]
    fn corruption_and_wrong_kinds_are_errors() {
        let blob = encode_ticks(&ticks(&[10, 20, 35])).expect("encode");
        for i in 0..blob.len() * 8 {
            let mut bad = blob.clone();
            bad[i / 8] ^= 1 << (i % 8);
            assert_eq!(
                decode_ticks(&bad),
                Err(TicksError::Envelope(EnvelopeError::ChecksumMismatch)),
                "bit {i}"
            );
        }
        for len in 0..blob.len() {
            // Under the envelope's header and checksum the blob is too short; above it the checksum fails.
            let refusal = if len < envelope::OVERHEAD {
                EnvelopeError::TooShort
            } else {
                EnvelopeError::ChecksumMismatch
            };
            assert_eq!(
                decode_ticks(&blob[..len]),
                Err(TicksError::Envelope(refusal)),
                "length {len}"
            );
        }
        let chunk = crate::chunk::encode_chunk(&[]).expect("chunk");
        assert!(matches!(
            decode_ticks(&chunk),
            Err(TicksError::Envelope(EnvelopeError::WrongKind { .. }))
        ));
    }

    #[test]
    fn arbitrary_payloads_never_panic() {
        check("ticks-arbitrary-payload", 100_000, |rng, _| {
            let codec = rng.below(5) as u8;
            let len = rng.below(40) as usize;
            let mut payload = rng.bytes(len);
            if let Some(first) = payload.first_mut() {
                *first %= 64;
            }
            let _ = decode_ticks(&envelope::seal(BlobKind::Ticks, VERSION, codec, &payload));
            Ok(())
        });
    }
}
