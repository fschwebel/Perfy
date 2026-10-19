//! Framing: a `u32` little-endian payload length followed by the payload (docs/design/ipc.md §2.1).
//!
//! The length counts payload bytes only (not the 4-byte prefix). An empty payload is refused, and so
//! is any length above the cap of the direction, before the payload is read or allocated.

use crate::codec::{DecodeError, EncodeError};
use std::io::{self, Read, Write};

/// Size of the length prefix in bytes.
pub const PREFIX_LEN: usize = 4;

/// Largest payload of a client-to-server frame (requests): 64 KiB.
pub const MAX_REQUEST_PAYLOAD: usize = 64 * 1024;

/// Largest payload of a server-to-client frame (replies, pushes, errors): 16 MiB.
pub const MAX_RESPONSE_PAYLOAD: usize = 16 * 1024 * 1024;

/// Reads the payload length from a frame prefix, refusing an empty payload or one above `max`.
pub fn payload_len(prefix: [u8; PREFIX_LEN], max: usize) -> Result<usize, DecodeError> {
    let len = u32::from_le_bytes(prefix);
    let too_large = DecodeError::TooLarge {
        what: "frame payload",
        max: max as u64,
    };
    let len = usize::try_from(len).map_err(|_| too_large.clone())?;
    if len == 0 {
        return Err(DecodeError::Invalid("empty frame"));
    }
    if len > max {
        return Err(too_large);
    }
    Ok(len)
}

/// Checks a payload against the frame rules and returns its prefix.
pub fn prefix_for(payload: &[u8], max: usize) -> Result<[u8; PREFIX_LEN], EncodeError> {
    if payload.is_empty() {
        return Err(EncodeError::Invalid("empty frame"));
    }
    let too_large = EncodeError::TooLarge {
        what: "frame payload",
        max: max as u64,
    };
    if payload.len() > max {
        return Err(too_large);
    }
    let len = u32::try_from(payload.len()).map_err(|_| too_large)?;
    Ok(len.to_le_bytes())
}

/// Builds a complete frame (prefix and payload).
pub fn frame(payload: &[u8], max: usize) -> Result<Vec<u8>, EncodeError> {
    let prefix = prefix_for(payload, max)?;
    let mut out = Vec::with_capacity(PREFIX_LEN.saturating_add(payload.len()));
    out.extend_from_slice(&prefix);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Returns the payload of a buffer that holds exactly one frame; a short or longer buffer is refused.
pub fn unframe(bytes: &[u8], max: usize) -> Result<&[u8], DecodeError> {
    let (prefix, payload) = bytes
        .split_first_chunk::<PREFIX_LEN>()
        .ok_or(DecodeError::Truncated)?;
    let len = payload_len(*prefix, max)?;
    match payload.len().cmp(&len) {
        std::cmp::Ordering::Less => Err(DecodeError::Truncated),
        std::cmp::Ordering::Greater => Err(DecodeError::TrailingBytes),
        std::cmp::Ordering::Equal => Ok(payload),
    }
}

/// Reads one frame from a byte stream. The length is checked against `max` before the payload buffer
/// is allocated; a malformed prefix gives `ErrorKind::InvalidData`.
pub fn read_frame<R: Read>(reader: &mut R, max: usize) -> io::Result<Vec<u8>> {
    let mut prefix = [0u8; PREFIX_LEN];
    reader.read_exact(&mut prefix)?;
    let len =
        payload_len(prefix, max).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(payload)
}

/// Writes one frame to a byte stream with a single `write_all`.
pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8], max: usize) -> io::Result<()> {
    let bytes = frame(payload, max).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    writer.write_all(&bytes)
}
