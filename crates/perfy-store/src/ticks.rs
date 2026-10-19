//! Ticks blob: the timestamps of one sample group over one sealed block, shared by every chunk of the
//! group's series for that block (sample `i` of a chunk belongs to tick `i`).
//!
//! Envelope kind [`BlobKind::Ticks`], format version [`VERSION`], codec byte = the value codec chosen by
//! [`for64::encode`] over the tick microseconds (UTC). Payload: tick count `n` (varint, at most
//! [`MAX_CHUNK_SAMPLES`]) | the `n` ticks encoded with the codec. Regular ticks become FOR64 with
//! delta-of-delta residuals of zero: about 2 bytes per frame of 128 ticks, 249 bytes for a 4 h block at
//! 1 Hz. Jittered ticks pack the jitter. Ticks must be strictly increasing; the decoder checks it, caps the
//! count before allocating and rejects trailing bytes.

use crate::bytes::{DecodeError, Reader, Writer};
use crate::envelope::{self, BlobKind, EnvelopeError};
use crate::for64::{self, Codec};
use crate::validity::MAX_CHUNK_SAMPLES;
use perfy_model::time::Timestamp;
use std::fmt;

/// Format version written by [`encode_ticks`] and accepted by [`decode_ticks`].
pub const VERSION: u8 = 0;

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
            assert!(decode_ticks(&bad).is_err(), "bit {i}");
        }
        for len in 0..blob.len() {
            assert!(decode_ticks(&blob[..len]).is_err(), "length {len}");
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
