//! The history and recording settings of [`super::trace::TraceSource`] (#87, #88): a small model of the collector's
//! settings requests (protocol 7) for the kittest behaviour tests and the screenshots. A shortening keeps the longer
//! choice for a 12 h grace and names what its nightly run deletes (RS-1); a lengthening or Undo within the grace
//! ends it; a stop stores when it began. Every answer goes through the wire as the pipe client receives it: the
//! reply or refusal is encoded as a `ServerMessage`, optionally altered by the test (an unknown choice code, a
//! truncated message), and decoded with the client's decoder, so that the window sees what a real answer gives.
//!
//! Over a protocol before 7 nothing is sent and the requests answer `Unsupported` with the older-service sentence,
//! as [`super::pipe::PipeSource`] does.

use super::{ErrorKind, SourceError, older_service};
use perfy_ipc::client::ClientError;
use perfy_model::retention::Choice;
use perfy_model::time::Timestamp;
use perfy_wire::settings::{PendingChange, Recording, SettingsReply};
use perfy_wire::ui::{ErrorCode, ErrorReply, HelloAck, Reply, Request, ServerMessage};
use std::sync::{Arc, Mutex};

/// The grace of a shortening (RS-1).
pub const GRACE_US: i64 = 12 * 3_600_000_000;

const DAY_US: i64 = 86_400_000_000;

/// An alteration of the encoded answer (the test's hostile service).
pub type Tamper = fn(&mut Vec<u8>);

/// What the settings requests of a trace answer.
#[derive(Debug, Clone, Default)]
pub struct ServedSettings {
    /// The state served; `None`: the trace has no settings (`Unsupported`, as for any request a trace lacks).
    state: Option<SettingsReply>,
    /// The refusal every settings request gets instead (a protocol 7 service before the settings step answers
    /// `Unavailable`).
    refusal: Option<(ErrorCode, String)>,
    tamper: Option<Tamper>,
    /// The settings requests that reached the service, in order (shared with the test).
    sent: Arc<Mutex<Vec<Request>>>,
}

impl ServedSettings {
    pub fn served(state: SettingsReply) -> ServedSettings {
        ServedSettings {
            state: Some(state),
            ..ServedSettings::default()
        }
    }

    pub fn set_refusal(&mut self, code: ErrorCode, detail: &str) {
        self.refusal = Some((code, detail.to_owned()));
    }

    pub fn set_tamper(&mut self, tamper: Tamper) {
        self.tamper = Some(tamper);
    }

    /// The requests that reached the service, shared with the clones of this value.
    pub fn sent(&self) -> Arc<Mutex<Vec<Request>>> {
        Arc::clone(&self.sent)
    }

    /// The answer to `request` (one of the three settings requests) at `now` over a connection acknowledged with
    /// `ack`.
    pub fn answer(
        &mut self,
        ack: &HelloAck,
        request: Request,
        now: Timestamp,
    ) -> Result<SettingsReply, SourceError> {
        if let Some(sentence) = older_service(ack, 7, "the history and recording settings") {
            return Err(SourceError::new(ErrorKind::Unsupported, &sentence));
        }
        let Some(state) = self.state.as_mut() else {
            return Err(SourceError::new(
                ErrorKind::Unsupported,
                "a recorded trace has no history or recording settings",
            ));
        };
        self.sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        let req_id = 1;
        let message = match &self.refusal {
            Some((code, detail)) => ServerMessage::Error(ErrorReply {
                req_id: Some(req_id),
                code: *code,
                detail: detail.clone(),
            }),
            None => {
                match request {
                    Request::SetRetention { choice } => retain(state, choice, now),
                    Request::SetRecording { on } => record(state, on, now),
                    _ => {}
                }
                ServerMessage::Reply {
                    req_id,
                    reply: Reply::Settings(Box::new(state.clone())),
                }
            }
        };
        let mut payload = message
            .to_payload()
            .map_err(|e| SourceError::new(ErrorKind::Server, &format!("not encodable: {e}")))?;
        if let Some(tamper) = self.tamper {
            tamper(&mut payload);
        }
        match ServerMessage::from_payload(&payload) {
            Ok(ServerMessage::Reply {
                reply: Reply::Settings(s),
                ..
            }) => Ok(*s),
            Ok(ServerMessage::Error(e)) => Err(ClientError::Server(e).into()),
            Ok(_) => Err(ClientError::Unexpected("not a settings reply".to_owned()).into()),
            Err(e) => Err(ClientError::Decode(e).into()),
        }
    }
}

/// The UTC midnight at or after `t`.
fn next_midnight(t: Timestamp) -> Timestamp {
    let us = t.micros();
    let floor = us.div_euclid(DAY_US).saturating_mul(DAY_US);
    Timestamp::from_micros(if floor == us {
        us
    } else {
        floor.saturating_add(DAY_US)
    })
}

/// `SetRetention`: a shortening keeps the choice with the longest tiers since the last run for the grace; a
/// choice at least as long as that ends the grace (Undo).
fn retain(state: &mut SettingsReply, choice: Choice, now: Timestamp) {
    let kept = state.pending.map_or(state.choice, |p| p.kept);
    state.choice = choice;
    state.pending = (choice.code() < kept.code()).then(|| {
        let not_before = Timestamp::from_micros(now.micros().saturating_add(GRACE_US));
        let at = next_midnight(not_before);
        let (old, new) = (kept.tiers(), choice.tiers());
        let before = |new: Option<i64>, old: Option<i64>| {
            perfy_model::retention::shortened(new, old).map(|days| {
                Timestamp::from_micros(at.micros().saturating_sub(days.saturating_mul(DAY_US)))
            })
        };
        PendingChange {
            kept,
            not_before,
            at,
            raw_before: before(new.raw_days, old.raw_days),
            minute_before: before(new.minute_days, old.minute_days),
            history_before: before(new.rest_days, old.rest_days),
        }
    });
}

/// `SetRecording`: a stop keeps the time it began; a start ends it.
fn record(state: &mut SettingsReply, on: bool, now: Timestamp) {
    state.recording = match (on, state.recording) {
        (true, _) => Recording::On,
        (false, Recording::Stopped { since }) => Recording::Stopped { since },
        (false, Recording::On) => Recording::Stopped { since: now },
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::settings::MeasuredProfile;

    fn ack(proto: u32) -> HelloAck {
        HelloAck {
            proto_version: proto,
            build_id: perfy_ipc::client::build_id(),
        }
    }

    fn state() -> SettingsReply {
        SettingsReply {
            choice: Choice::KeepSummaries,
            pending: None,
            recording: Recording::On,
            error: None,
            profile: MeasuredProfile::default(),
        }
    }

    const NOW: Timestamp = Timestamp::from_micros(1_790_000_000_000_000);

    #[test]
    fn a_shortening_is_pending_and_undo_ends_it() {
        let mut s = ServedSettings::served(state());
        let v7 = ack(7);
        let r = s
            .answer(
                &v7,
                Request::SetRetention {
                    choice: Choice::OneWeek,
                },
                NOW,
            )
            .expect("served");
        let p = r.pending.expect("pending");
        assert_eq!((r.choice, p.kept), (Choice::OneWeek, Choice::KeepSummaries));
        assert!(p.not_before.micros() - NOW.micros() == GRACE_US && p.not_before <= p.at);
        assert!(p.raw_before.is_some() && p.minute_before.is_some() && p.history_before.is_some());
        let r = s
            .answer(
                &v7,
                Request::SetRetention {
                    choice: Choice::KeepSummaries,
                },
                NOW,
            )
            .expect("served");
        assert_eq!((r.choice, r.pending), (Choice::KeepSummaries, None));
        assert_eq!(s.sent().lock().expect("log").len(), 2);
    }

    #[test]
    fn an_older_protocol_sends_nothing() {
        let mut s = ServedSettings::served(state());
        let e = s
            .answer(&ack(6), Request::Settings, NOW)
            .expect_err("older");
        assert_eq!(e.kind, ErrorKind::Unsupported);
        assert!(s.sent().lock().expect("log").is_empty());
    }

    #[test]
    fn a_refusal_goes_through_the_clients_conversion() {
        let mut s = ServedSettings::served(state());
        s.set_refusal(
            ErrorCode::Unavailable,
            "this service does not serve the settings yet",
        );
        let e = s
            .answer(&ack(7), Request::Settings, NOW)
            .expect_err("refused");
        assert!(e.not_served(), "{e:?}");
    }
}
