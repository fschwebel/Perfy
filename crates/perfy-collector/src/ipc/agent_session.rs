//! One agent connection (ipc.md §7), after its `Hello` was read by [`super::session::serve`].
//!
//! 1. The `Hello` must carry the agent protocol version and this build's id. The agent's identity is its pipe
//!    client's session id and token user SID (checked impersonation, read by the caller), never message fields;
//!    its image path (NtQuerySystemInformation class 88) is logged as a diagnostic only.
//! 2. One agent per session: while one is registered, another one of the same session is refused with
//!    `QuotaExceeded` before the `HelloAck`.
//! 3. After `HelloAck` the collector sends `Configure`, and again whenever the hub's settings change.
//! 4. Every frame is charged to a byte budget of [`super::AgentLimits::bytes_per_s`] (burst of one second); an
//!    agent above it gets `QuotaExceeded` and the connection closes. An undecodable message gets `Malformed`, a
//!    message the hub refuses (a second `Hello`, a sample time that goes back, a metric twice in one message)
//!    gets `BadRequest`; both close the connection. No message for [`super::AgentLimits::silence_timeout`]
//!    closes it too.
//! 5. Stop: the session sends `Shutdown{Stop}` (the agent reconnects later) within [`super::STOP_WRITE`] and ends.
//! 6. Recording stopped from Settings (#88, DEC-184, [`AgentHub::recording_stopped`]): a `Hello` is answered with
//!    `Shutdown{RecordingStopped}` in place of the `HelloAck` (before the agent is registered), and a connected
//!    agent is sent `Shutdown{RecordingStopped}` at once; the agent then exits.
//! 7. Waits (item 255, BC-2975): between two turns the thread waits for a frame of the agent, the stop event or its
//!    wake-up event, which the hub raises after a change of the settings or of the recording switch
//!    ([`AgentHub::watch`]); the thread reads both after every wake-up and before every wait. Its only deadline is
//!    the silence time-out. Without a wake-up event (its creation failed) it reads with the [`POLL`] deadline as
//!    before item 255.

use super::session::Out;
use super::{Context, STOP_WRITE};
use crate::agent_hub::{AgentHub, Identity, Refused};
use perfy_ipc::conn::{Awaited, ConnError};
use perfy_win::pipe::WakeEvent;
use perfy_wire::agent::{
    AgentMessage, CollectorMessage, Configure, MAX_COLLECTOR_PAYLOAD, PROTO_VERSION, ShutdownReason,
};
use perfy_wire::frame::PREFIX_LEN;
use perfy_wire::ui::{ClientKind, ErrorCode, Hello, HelloAck};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest wait of a session without a wake-up event.
const POLL: Duration = Duration::from_millis(50);

/// A byte budget refilled at a fixed rate up to one second's worth.
pub(super) struct Budget {
    rate: f64,
    tokens: f64,
    at: Instant,
}

impl Budget {
    pub(super) fn new(bytes_per_s: u32) -> Budget {
        Budget {
            rate: f64::from(bytes_per_s),
            tokens: f64::from(bytes_per_s),
            at: Instant::now(),
        }
    }

    /// Takes `bytes` at `now`; false when the budget does not hold them.
    pub(super) fn take(&mut self, bytes: usize, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        self.at = now;
        self.tokens = (self.tokens + elapsed * self.rate).min(self.rate);
        let cost = bytes as f64;
        if cost > self.tokens {
            return false;
        }
        self.tokens -= cost;
        true
    }
}

fn send(out: &mut Out<'_>, message: &CollectorMessage) -> Result<(), ()> {
    let payload = message.to_payload().map_err(|_| ())?;
    let timeout = if out.c.stopping() {
        out.timeout.min(STOP_WRITE)
    } else {
        out.timeout
    };
    out.c
        .conn
        .write_payload(&payload, MAX_COLLECTOR_PAYLOAD, timeout)
        .map_err(|_| ())
}

/// Removes the agent from the hub when the session ends, whatever the way.
struct Registered<'a> {
    hub: &'a AgentHub,
    id: u64,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.hub.unregister(self.id);
    }
}

/// Serves the agent connection whose `Hello` (`req_id`, `hello`) and caller SID were read.
pub fn serve(
    out: &mut Out<'_>,
    ctx: &Arc<Context>,
    hub: &AgentHub,
    sid: &str,
    req_id: u64,
    hello: &Hello,
) {
    let build = perfy_ipc::client::build_id();
    let pipe = out.c.conn.pipe();
    let (Ok(session), Ok(pid)) = (pipe.client_session_id(), pipe.client_process_id()) else {
        return;
    };
    if let Err(code) = hello.check(PROTO_VERSION, &build, &[ClientKind::Agent]) {
        // An agent of another release (M8.18: protocol 2 carries the foreground's PID and CreateTime): refused
        // with a reply the agent logs, and logged here.
        let detail = format!(
            "agent protocol {} (build {}) refused: this collector speaks agent protocol {PROTO_VERSION}, build {}; \
             install the agent of the same release",
            hello.proto_version,
            hello.build_id.as_str(),
            build.as_str()
        );
        ctx.log.warn(
            "agent",
            &format!("an agent of session {session} (PID {pid}) was refused: {detail}"),
        );
        let _ = out.error(Some(req_id), code, &detail);
        return;
    }
    // #88 (DEC-184): while recording is stopped the agent is told so in place of the `HelloAck`; it exits before
    // starting its sources (no vendor library is loaded), and the next start connects again.
    if hub.recording_stopped() {
        ctx.log.info(
            "agent",
            &format!(
                "the agent of session {session} (PID {pid}) was sent away: recording is stopped in Settings"
            ),
        );
        let _ = send(
            out,
            &CollectorMessage::Shutdown(ShutdownReason::RecordingStopped),
        );
        return;
    }
    let image = perfy_win::nt::process_image_name(u64::from(pid))
        .unwrap_or_else(|e| format!("unknown ({e})"));
    let identity = Identity {
        session,
        sid: sid.to_owned(),
        pid,
    };
    let id = match hub.register(identity) {
        Ok(id) => id,
        Err(Refused::SessionTaken) => {
            ctx.log.warn(
                "agent",
                &format!("an agent of session {session} (PID {pid}) was refused: one is connected"),
            );
            let _ = out.error(
                Some(req_id),
                ErrorCode::QuotaExceeded,
                "an agent of this session is connected",
            );
            return;
        }
    };
    let _registered = Registered { hub, id };
    ctx.log.info(
        "agent",
        &format!("agent connected: session {session}, PID {pid}, image {image}"),
    );
    out.timeout = ctx.agent_limits.write_timeout;
    let ack = CollectorMessage::HelloAck {
        req_id,
        ack: HelloAck {
            proto_version: PROTO_VERSION,
            build_id: build,
        },
    };
    let mut sent = hub.configure();
    if send(out, &ack).is_err() || send(out, &CollectorMessage::Configure(sent)).is_err() {
        return;
    }
    let why = run(out, ctx, hub, id, &mut sent);
    let c = hub.counters_of(id).unwrap_or_default();
    ctx.log.info(
        "agent",
        &format!(
            "agent of session {session} (PID {pid}) disconnected: {why}; values rejected {}, dropped by \
             the rate limit {}, unknown GPUs {}, game listings of another process {}",
            c.rejected, c.rate_dropped, c.unknown_gpus, c.stale_listings
        ),
    );
}

fn run(
    out: &mut Out<'_>,
    ctx: &Arc<Context>,
    hub: &AgentHub,
    id: u64,
    sent: &mut Configure,
) -> String {
    let limits = ctx.agent_limits;
    let mut budget = Budget::new(limits.bytes_per_s);
    let mut last_message = Instant::now();
    // Item 255: raised by the hub after a change of the settings or the recording switch, registered before the loop
    // reads them; `None` (creation failed): the waits keep the POLL deadline of before.
    let wake = WakeEvent::new().ok().map(Arc::new);
    let _watch = wake.as_ref().map(|w| hub.watch(Arc::clone(w)));
    let stop = out.c.stop_event();
    loop {
        ctx.session_turns
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if out.c.stopping() {
            let _ = send(out, &CollectorMessage::Shutdown(ShutdownReason::Stop));
            return "the collector stops".to_owned();
        }
        if hub.recording_stopped() {
            let _ = send(
                out,
                &CollectorMessage::Shutdown(ShutdownReason::RecordingStopped),
            );
            return "recording was stopped in Settings".to_owned();
        }
        let current = hub.configure();
        if current != *sent {
            if send(out, &CollectorMessage::Configure(current)).is_err() {
                return "the agent did not read its settings".to_owned();
            }
            *sent = current;
        }
        let silence = last_message.checked_add(limits.silence_timeout);
        let deadline = match (&wake, silence) {
            (Some(_), silence) => silence,
            (None, silence) => {
                let poll = Instant::now().checked_add(POLL);
                silence.into_iter().chain(poll).min()
            }
        };
        match out
            .c
            .conn
            .read_frame_or_wake(deadline, &stop, wake.as_deref())
        {
            Ok(Awaited::Frame(payload)) => {
                let now = Instant::now();
                last_message = now;
                if !budget.take(payload.len().saturating_add(PREFIX_LEN), now) {
                    let detail = format!("more than {} bytes per second", limits.bytes_per_s);
                    let _ = out.error(None, ErrorCode::QuotaExceeded, &detail);
                    return detail;
                }
                let message = match AgentMessage::from_payload(&payload) {
                    Ok(m) => m,
                    Err(e) => {
                        let detail = format!("bad agent message: {e}");
                        let _ = out.error(None, ErrorCode::Malformed, &detail);
                        return detail;
                    }
                };
                if let Err(why) = hub.apply(id, message) {
                    let _ = out.error(None, ErrorCode::BadRequest, &why);
                    return why;
                }
            }
            Ok(Awaited::TimedOut) => {
                if last_message.elapsed() >= limits.silence_timeout {
                    let _ = out.error(None, ErrorCode::Timeout, "no message for too long");
                    return "silent for too long".to_owned();
                }
            }
            // The next turn reads the stop flag, the switch and the settings.
            Ok(Awaited::Woken | Awaited::Stopped) => {}
            Ok(Awaited::Closed) => return "closed by the agent".to_owned(),
            Err(ConnError::BadPrefix(e)) => {
                let detail = format!("bad frame: {e}");
                let _ = out.error(None, ErrorCode::Malformed, &detail);
                return detail;
            }
            Err(e) => return format!("pipe error: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_holds_one_second_and_refills_at_its_rate() {
        let start = Instant::now();
        let mut b = Budget::new(1000);
        b.at = start;
        assert!(b.take(600, start));
        assert!(b.take(400, start));
        assert!(!b.take(1, start), "a second's worth is spent");
        assert!(b.take(500, start + Duration::from_millis(500)));
        assert!(!b.take(10, start + Duration::from_millis(500)));
        // A long pause refills to one second's worth only.
        assert!(!b.take(1001, start + Duration::from_secs(60)));
        assert!(b.take(1000, start + Duration::from_secs(60)));
    }
}
