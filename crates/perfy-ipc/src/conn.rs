//! Frames over a pipe (ipc.md §2.1): a `u32` little-endian length prefix and the payload. The length is
//! checked against the direction's cap as soon as the prefix arrives, before the payload is received or
//! allocated; reads and writes have deadlines.

use perfy_win::pipe::{Pipe, ReadOutcome, ReadWait, StopEvent, WakeEvent};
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

/// What [`FrameConn::read_frame_or_wake`] gave. Bytes of a frame received in part are kept in every case but
/// `Frame` and `Closed`.
#[derive(Debug, PartialEq, Eq)]
pub enum Awaited {
    /// One complete payload (prefix removed).
    Frame(Vec<u8>),
    /// No complete frame before the deadline.
    TimedOut,
    /// The other end closed the pipe.
    Closed,
    /// The stop was raised.
    Stopped,
    /// The wake-up was raised.
    Woken,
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

    /// [`FrameConn::read_frame`] that also ends on `stop` and on `wake` (item 255): reads until one frame is
    /// complete, the deadline passes (`None`: no deadline), the pipe closes, the stop is raised or the wake-up is
    /// raised. A frame already complete in the buffer is returned without waiting; the bytes of a frame received in
    /// part are kept for the next call whatever ended this one, and the pipe read left pending is continued by it
    /// ([`Pipe::read_or_wake`]). Without `wake` it ends on the frame, the deadline, the close or the stop.
    pub fn read_frame_or_wake(
        &mut self,
        deadline: Option<Instant>,
        stop: &StopEvent,
        wake: Option<&WakeEvent>,
    ) -> Result<Awaited, ConnError> {
        loop {
            if let Some(payload) = self.take()? {
                return Ok(Awaited::Frame(payload));
            }
            let timeout = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            match self.pipe.read_or_wake(timeout, stop, wake)? {
                ReadWait::Read(ReadOutcome::Data(d)) => self.buf.extend_from_slice(d),
                ReadWait::Read(ReadOutcome::TimedOut) => return Ok(Awaited::TimedOut),
                ReadWait::Read(ReadOutcome::Closed) => return Ok(Awaited::Closed),
                ReadWait::Stopped => return Ok(Awaited::Stopped),
                ReadWait::Woken => return Ok(Awaited::Woken),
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
        Ok(self.pipe.write_owned(bytes, timeout)?)
    }

    /// Writes one complete frame (prefix and payload, cap `max_out`) within `timeout`, handing its buffer to the pipe
    /// without a copy (item 539: `ServerMessage::to_frame`). A buffer that is not exactly one frame is refused
    /// before anything is written.
    pub fn write_frame(
        &mut self,
        bytes: Vec<u8>,
        max_out: usize,
        timeout: Duration,
    ) -> Result<(), ConnError> {
        frame::unframe(&bytes, max_out).map_err(ConnError::BadPrefix)?;
        Ok(self.pipe.write_owned(bytes, timeout)?)
    }

    /// Writes bytes as they are (tests use it for malformed and oversize frames).
    pub fn write_raw(&mut self, bytes: &[u8], timeout: Duration) -> Result<(), ConnError> {
        Ok(self.pipe.write_all(bytes, timeout)?)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use perfy_win::pipe::ServerOptions;
    use perfy_win::sddl::SecurityDescriptor;
    use perfy_wire::frame::MAX_REQUEST_PAYLOAD;

    /// A bound far above what a loaded test machine needs; a wait only an event or data can end ends within it.
    const SOON: Duration = Duration::from_secs(20);

    /// A connected pair of framed connections: the server instance and the client.
    fn pair() -> (FrameConn, FrameConn) {
        let name = crate::name::test_name();
        let me = perfy_win::token::process_user_sid().unwrap();
        let mut sd =
            SecurityDescriptor::from_sddl(&crate::sddl::console_host(&me).unwrap()).unwrap();
        let options = ServerOptions {
            first_instance: true,
            max_instances: 2,
            out_buffer: 4096,
            in_buffer: 4096,
        };
        let mut server = Pipe::create_server(&name, Some(&mut sd), &options).unwrap();
        let accepted = std::thread::spawn(move || {
            assert!(server.connect(&|| false).unwrap());
            server
        });
        let client = Pipe::open_client(&name, Duration::from_secs(5)).unwrap();
        (
            FrameConn::new(accepted.join().unwrap(), MAX_REQUEST_PAYLOAD),
            FrameConn::new(client, MAX_REQUEST_PAYLOAD),
        )
    }

    fn soon() -> Option<Instant> {
        Some(Instant::now() + SOON)
    }

    fn after_ms(ms: u64) -> Option<Instant> {
        Some(Instant::now() + Duration::from_millis(ms))
    }

    /// Item 255: a wake-up that ends the wait while a frame has arrived in part keeps its bytes; the rest completes
    /// it, once.
    #[test]
    fn os_a_partly_read_frame_is_kept_across_a_wake_up() {
        let (mut srv, mut client) = pair();
        let (stop, wake) = (StopEvent::new().unwrap(), WakeEvent::new().unwrap());
        let bytes = frame::frame(b"hello world", MAX_REQUEST_PAYLOAD).unwrap();
        let (head, tail) = bytes.split_at(PREFIX_LEN + 2);
        client.write_raw(head, Duration::from_secs(5)).unwrap();
        assert_eq!(
            srv.read_frame_or_wake(after_ms(50), &stop, Some(&wake))
                .unwrap(),
            Awaited::TimedOut
        );
        wake.wake().unwrap();
        assert_eq!(
            srv.read_frame_or_wake(None, &stop, Some(&wake)).unwrap(),
            Awaited::Woken
        );
        client.write_raw(tail, Duration::from_secs(5)).unwrap();
        assert_eq!(
            srv.read_frame_or_wake(soon(), &stop, Some(&wake)).unwrap(),
            Awaited::Frame(b"hello world".to_vec())
        );
        assert_eq!(
            srv.read_frame_or_wake(after_ms(20), &stop, Some(&wake))
                .unwrap(),
            Awaited::TimedOut,
            "nothing read twice"
        );
    }

    /// Item 255: a frame that arrived wins over a wake-up raised with it; the wake-up ends the next wait, the stop
    /// ends a wait without a deadline at once, and a closed pipe is reported.
    #[test]
    fn os_a_frame_wins_over_a_wake_up_and_the_stop_ends_a_wait_without_a_deadline() {
        let (mut srv, mut client) = pair();
        let (stop, wake) = (StopEvent::new().unwrap(), WakeEvent::new().unwrap());
        client
            .write_payload(b"req", MAX_REQUEST_PAYLOAD, Duration::from_secs(5))
            .unwrap();
        wake.wake().unwrap();
        assert_eq!(
            srv.read_frame_or_wake(soon(), &stop, Some(&wake)).unwrap(),
            Awaited::Frame(b"req".to_vec())
        );
        assert_eq!(
            srv.read_frame_or_wake(soon(), &stop, Some(&wake)).unwrap(),
            Awaited::Woken
        );
        stop.set().unwrap();
        assert_eq!(
            srv.read_frame_or_wake(None, &stop, Some(&wake)).unwrap(),
            Awaited::Stopped
        );
        drop(client);
        assert_eq!(
            srv.read_frame_or_wake(soon(), &StopEvent::new().unwrap(), None)
                .unwrap(),
            Awaited::Closed
        );
    }

    /// An oversize prefix is refused as soon as it arrives, as by `read_frame`.
    #[test]
    fn os_an_oversize_prefix_is_refused_by_a_read_that_waits_for_a_wake_up() {
        let (mut srv, mut client) = pair();
        let (stop, wake) = (StopEvent::new().unwrap(), WakeEvent::new().unwrap());
        let too_big = u32::try_from(MAX_REQUEST_PAYLOAD + 1)
            .unwrap()
            .to_le_bytes();
        client.write_raw(&too_big, Duration::from_secs(5)).unwrap();
        assert!(matches!(
            srv.read_frame_or_wake(soon(), &stop, Some(&wake)),
            Err(ConnError::BadPrefix(_))
        ));
    }

    /// Item 539: a complete frame handed over arrives as its payload.
    #[test]
    fn os_a_handed_over_frame_arrives_as_its_payload() {
        let (mut srv, mut client) = pair();
        let bytes = frame::frame(b"reply", MAX_REQUEST_PAYLOAD).unwrap();
        srv.write_frame(bytes, MAX_REQUEST_PAYLOAD, Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            client.read_frame(Instant::now() + SOON).unwrap(),
            Incoming::Frame(b"reply".to_vec())
        );
    }

    /// Item 539: a buffer that is not exactly one frame within the cap is refused before anything is written: the
    /// frame after it arrives alone.
    #[test]
    fn os_a_handed_over_buffer_that_is_not_one_frame_is_refused_unwritten() {
        let (mut srv, mut client) = pair();
        let mut longer = frame::frame(b"reply", MAX_REQUEST_PAYLOAD).unwrap();
        longer.push(0);
        let too_big = [
            &u32::try_from(MAX_REQUEST_PAYLOAD + 1)
                .unwrap()
                .to_le_bytes()[..],
            &[1u8; 8],
        ]
        .concat();
        let refused = [longer, too_big, Vec::new()].map(|b| {
            matches!(
                srv.write_frame(b, MAX_REQUEST_PAYLOAD, Duration::from_secs(5)),
                Err(ConnError::BadPrefix(_))
            )
        });
        srv.write_payload(b"next", MAX_REQUEST_PAYLOAD, Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            (refused, client.read_frame(Instant::now() + SOON).unwrap()),
            ([true; 3], Incoming::Frame(b"next".to_vec()))
        );
    }
}
