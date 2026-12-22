//! Blob envelope shared by every stored blob.
//!
//! Layout (little-endian):
//! `magic "PF" (2) | kind (1) | format version (1) | codec (1) | payload (n) | CRC-32C of all previous bytes (4)`.
//! The payload length is implied by the blob length (blobs are stored as SQLite BLOB values). Decoding
//! checks the magic, the kind, the version and the checksum, so a bit flip or a truncation is reported
//! as an error and never causes a panic.

use crate::crc32c::crc32c;
use std::fmt;

const MAGIC: [u8; 2] = *b"PF";
const HEADER_LEN: usize = 5;
const CRC_LEN: usize = 4;
/// The bytes an envelope adds to its payload: the header and the checksum (the caps of the blob sizes, BC-3327).
pub const OVERHEAD: usize = HEADER_LEN + CRC_LEN;

/// What a blob contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BlobKind {
    Stage = 1,
    Chunk = 2,
    Ticks = 3,
    Rollup = 4,
    Processes = 5,
}

impl BlobKind {
    fn from_byte(b: u8) -> Option<BlobKind> {
        [
            BlobKind::Stage,
            BlobKind::Chunk,
            BlobKind::Ticks,
            BlobKind::Rollup,
            BlobKind::Processes,
        ]
        .into_iter()
        .find(|k| *k as u8 == b)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvelopeError {
    TooShort,
    BadMagic,
    UnknownKind(u8),
    WrongKind { expected: BlobKind, found: BlobKind },
    UnsupportedVersion(u8),
    ChecksumMismatch,
}

impl fmt::Display for EnvelopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EnvelopeError::TooShort => f.write_str("blob shorter than its envelope"),
            EnvelopeError::BadMagic => f.write_str("not a Perfy blob"),
            EnvelopeError::UnknownKind(k) => write!(f, "unknown blob kind {k}"),
            EnvelopeError::WrongKind { expected, found } => {
                write!(f, "expected a {expected:?} blob, found {found:?}")
            }
            EnvelopeError::UnsupportedVersion(v) => write!(f, "unsupported format version {v}"),
            EnvelopeError::ChecksumMismatch => f.write_str("checksum mismatch (corrupt blob)"),
        }
    }
}

impl std::error::Error for EnvelopeError {}

/// Wraps `payload` in an envelope.
pub fn seal(kind: BlobKind, version: u8, codec: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len() + CRC_LEN);
    out.extend_from_slice(&MAGIC);
    out.push(kind as u8);
    out.push(version);
    out.push(codec);
    out.extend_from_slice(payload);
    let crc = crc32c(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

/// A verified envelope: header fields and the payload slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened<'a> {
    pub kind: BlobKind,
    pub version: u8,
    pub codec: u8,
    pub payload: &'a [u8],
}

/// Verifies and opens a blob of the expected kind whose version is in `supported`.
pub fn open<'a>(
    blob: &'a [u8],
    expected: BlobKind,
    supported: &[u8],
) -> Result<Opened<'a>, EnvelopeError> {
    if blob.len() < HEADER_LEN + CRC_LEN {
        return Err(EnvelopeError::TooShort);
    }
    let (body, crc_bytes) = blob.split_at(blob.len() - CRC_LEN);
    let stored = u32::from_le_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
    if crc32c(body) != stored {
        return Err(EnvelopeError::ChecksumMismatch);
    }
    if body[..2] != MAGIC {
        return Err(EnvelopeError::BadMagic);
    }
    let kind = BlobKind::from_byte(body[2]).ok_or(EnvelopeError::UnknownKind(body[2]))?;
    if kind != expected {
        return Err(EnvelopeError::WrongKind {
            expected,
            found: kind,
        });
    }
    let version = body[3];
    if !supported.contains(&version) {
        return Err(EnvelopeError::UnsupportedVersion(version));
    }
    Ok(Opened {
        kind,
        version,
        codec: body[4],
        payload: &body[HEADER_LEN..],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::check;

    #[test]
    fn seal_then_open_round_trips() {
        let blob = seal(BlobKind::Chunk, 0, 3, b"payload");
        let opened = open(&blob, BlobKind::Chunk, &[0]).expect("valid");
        assert_eq!(opened.payload, b"payload");
        assert_eq!((opened.version, opened.codec), (0, 3));
    }

    #[test]
    fn layout_is_stable() {
        let blob = seal(BlobKind::Ticks, 0, 1, &[0xAB]);
        let golden =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/envelope-v0.hex");
        perfy_testkit::golden::assert_bytes(&golden, &blob);
    }

    #[test]
    fn header_errors_are_reported() {
        let blob = seal(BlobKind::Chunk, 7, 0, b"x");
        assert_eq!(
            open(&blob, BlobKind::Ticks, &[7]),
            Err(EnvelopeError::WrongKind {
                expected: BlobKind::Ticks,
                found: BlobKind::Chunk
            })
        );
        assert_eq!(
            open(&blob, BlobKind::Chunk, &[0]),
            Err(EnvelopeError::UnsupportedVersion(7))
        );
        assert_eq!(
            open(b"PF", BlobKind::Chunk, &[0]),
            Err(EnvelopeError::TooShort)
        );
    }

    #[test]
    fn every_single_bit_flip_and_truncation_is_detected() {
        let blob = seal(BlobKind::Stage, 0, 0, b"some stage payload bytes");
        for byte in 0..blob.len() {
            for bit in 0..8 {
                let mut bad = blob.clone();
                bad[byte] ^= 1 << bit;
                assert_eq!(
                    open(&bad, BlobKind::Stage, &[0]),
                    Err(EnvelopeError::ChecksumMismatch),
                    "flip {byte}:{bit}"
                );
            }
        }
        for len in 0..blob.len() {
            // Under the header and the checksum the blob is too short; above them the checksum fails.
            let refusal = if len < OVERHEAD {
                EnvelopeError::TooShort
            } else {
                EnvelopeError::ChecksumMismatch
            };
            assert_eq!(
                open(&blob[..len], BlobKind::Stage, &[0]),
                Err(refusal),
                "truncated to {len}"
            );
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        check("envelope-arbitrary-bytes", 50_000, |rng, _| {
            let len = rng.below(64) as usize;
            let bytes = rng.bytes(len);
            let _ = open(&bytes, BlobKind::Chunk, &[0, 1]);
            Ok(())
        });
    }
}
