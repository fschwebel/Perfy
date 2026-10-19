//! Frames over a pipe (ipc.md §2.1): a `u32` little-endian length prefix and the payload. The length is
//! checked against the direction's cap as soon as the prefix arrives, before the payload is received or
//! allocated; reads and writes have deadlines.

use perfy_win::pipe::{Pipe, ReadOutcome};
use perfy_wire::codec::DecodeError;
use perfy_wire::frame::{self, PREFIX_LEN};
use std::time::{Duration, Instant};

/// What [`FrameConn::read_frame`] gave.
#[derive(Debug, PartialEq, Eq)]
pub enum Incoming {
    /// One complete payload (prefix removed).
    Frame(Vec<u8>),
    /// No complete frame before the deadline; bytes received so far are kept.
    TimedOut,
    /// The other end closed the pipe.
    Closed,
}

/// A failure of a framed connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnError {
    Os(perfy_win::Error),
    /// The prefix announced more than the cap, or an empty payload.
    BadPrefix(DecodeError),
    /// A write did not finish in time.
    WriteTimeout,
}

impl std::fmt::Display for ConnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnError::Os(e) => write!(f, "{e}"),
            ConnError::BadPrefix(e) => write!(f, "frame refused: {e}"),
            ConnError::WriteTimeout => f.write_str("the peer did not read in time"),
        }
    }
}

impl std::error::Error for ConnError {}

impl From<perfy_win::Error> for ConnError {
    fn from(e: perfy_win::Error) -> Self {
        if e == (perfy_win::Error::Timeout { api: "WriteFile" }) {
            ConnError::WriteTimeout
        } else {
            ConnError::Os(e)
        }
    }
}

/// A pipe carrying frames.
pub struct FrameConn {
    pipe: Pipe,
    buf: Vec<u8>,
    max_in: usize,
}

impl FrameConn {
    /// `max_in`: the payload cap of incoming frames (64 KiB on a server, 16 MiB on a client).
    pub fn new(pipe: Pipe, max_in: usize) -> FrameConn {
        FrameConn {
            pipe,
            buf: Vec::new(),
            max_in,
        }
    }

    pub fn pipe(&self) -> &Pipe {
        &self.pipe
    }

    /// Takes one complete frame from the buffer, checking the prefix first.
    fn take(&mut self) -> Result<Option<Vec<u8>>, ConnError> {
        let Some(prefix) = self.buf.first_chunk::<PREFIX_LEN>() else {
            return Ok(None);
        };
        let len = frame::payload_len(*prefix, self.max_in).map_err(ConnError::BadPrefix)?;
        let end = PREFIX_LEN.saturating_add(len);
        let Some(payload) = self.buf.get(PREFIX_LEN..end) else {
            return Ok(None);
        };
        let payload = payload.to_vec();
        self.buf.drain(..end);
        Ok(Some(payload))
    }

    /// Reads until one frame is complete, the deadline passes or the pipe closes.
    pub fn read_frame(&mut self, deadline: Instant) -> Result<Incoming, ConnError> {
        loop {
            if let Some(payload) = self.take()? {
                return Ok(Incoming::Frame(payload));
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            match self.pipe.read(wait)? {
                ReadOutcome::Data(d) => self.buf.extend_from_slice(d),
                ReadOutcome::TimedOut => return Ok(Incoming::TimedOut),
                ReadOutcome::Closed => return Ok(Incoming::Closed),
            }
        }
    }

    /// Writes one frame holding `payload` (cap `max_out`) within `timeout`.
    pub fn write_payload(
        &mut self,
        payload: &[u8],
        max_out: usize,
        timeout: Duration,
    ) -> Result<(), ConnError> {
        let bytes = frame::frame(payload, max_out).map_err(|_| {
            ConnError::BadPrefix(DecodeError::TooLarge {
                what: "frame payload",
                max: max_out as u64,
            })
        })?;
        self.write_raw(&bytes, timeout)
    }

    /// Writes bytes as they are (tests use it for malformed and oversize frames).
    pub fn write_raw(&mut self, bytes: &[u8], timeout: Duration) -> Result<(), ConnError> {
        Ok(self.pipe.write_all(bytes, timeout)?)
    }
}
