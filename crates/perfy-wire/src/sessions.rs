//! The Sessions message of the UI pipe (protocol 4, SESSIONS-PAGE; docs/design/ipc.md §6.3, §6.4, ui.md §3.4):
//! the workload sessions of a range with their summaries, and the events of the range. The episodes of one
//! session come from a `Timeline` per minute over the session's span (protocol 3), so there is no separate
//! `Episodes` or `Events` request.
//!
//! Bounded documents ranked by importance under their caps (BC-820): over [`MAX_SESSIONS`] the longest sessions
//! are kept, over [`MAX_SESSION_EVENTS`] the setting and device changes and the store's own events first, then the
//! annotations, the runs and marks, sleep and wake, and the newest minor changes; both lists are sent in time order
//! with the count of the entries left out. Names are at most [`crate::timeline::MAX_NAME`] bytes; image names and
//! event texts are external text: clients escape them before display (`perfy_model::sanitize`).

use crate::advice::{EventLine, Line, Share};
use crate::codec::{DecodeError, EncodeError, Reader, Wire, Writer, decode_list, encode_list};
use crate::timeline::{
    LabelState, MAX_SESSION_LIMITERS, MAX_TOP, Name, NameSeconds, fraction_ok, workload_ok,
};
use perfy_model::time::Timestamp;

/// Sessions of a Sessions reply at most.
pub const MAX_SESSIONS: usize = 1024;
/// Events of a Sessions reply at most.
pub const MAX_SESSION_EVENTS: usize = 512;
/// State totals of a session at most (one per state).
pub const MAX_SESSION_STATES: usize = 4;
/// Peaks of a session at most.
pub const MAX_PEAKS: usize = 8;
/// Notes of a Sessions reply at most.
pub const MAX_SESSIONS_NOTES: usize = 8;

/// `Sessions{from, to, workload}`: the sessions overlapping `[from, to)` and the events of the range, optionally
/// of one workload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionsRequest {
    pub from: Timestamp,
    pub to: Timestamp,
    pub workload: Option<u8>,
}

fn request_valid(r: &SessionsRequest) -> Result<(), &'static str> {
    if r.from >= r.to {
        return Err("a sessions range does not end after it starts");
    }
    if r.workload.is_some_and(|w| !workload_ok(w)) {
        return Err("unknown workload code");
    }
    Ok(())
}

impl Wire for SessionsRequest {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        request_valid(self).map_err(EncodeError::Invalid)?;
        self.from.encode(w)?;
        self.to.encode(w)?;
        self.workload.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let req = SessionsRequest {
            from: Timestamp::decode(r)?,
            to: Timestamp::decode(r)?,
            workload: Option::<u8>::decode(r)?,
        };
        request_valid(&req).map_err(DecodeError::Invalid)?;
        Ok(req)
    }
}

/// The seconds a session spent in one classifier state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateSeconds {
    pub state: LabelState,
    pub seconds: u32,
}

impl Wire for StateSeconds {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.state.encode(w)?;
        self.seconds.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(StateSeconds {
            state: LabelState::decode(r)?,
            seconds: u32::decode(r)?,
        })
    }
}

/// The highest pressure score (S̃, 0-1) of a resource in a session.
#[derive(Debug, Clone, PartialEq)]
pub struct Peak {
    pub name: Name,
    pub score: f32,
}

impl Wire for Peak {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !fraction_ok(self.score) {
            return Err(EncodeError::Invalid("a peak lies outside 0-1"));
        }
        self.name.encode(w)?;
        self.score.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let p = Peak {
            name: Name::decode(r)?,
            score: f32::decode(r)?,
        };
        if !fraction_ok(p.score) {
            return Err(DecodeError::Invalid("a peak lies outside 0-1"));
        }
        Ok(p)
    }
}

/// A workload session (analytics.md §11.2) and its summary.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSummary {
    pub start: Timestamp,
    /// Exclusive.
    pub end: Timestamp,
    pub workload: u8,
    /// Seconds labelled with the workload.
    pub seconds: u32,
    /// Seconds per state, each state once.
    pub states: Vec<StateSeconds>,
    /// The limiters with the most seconds, most first.
    pub limiters: Vec<NameSeconds>,
    /// The resources with the highest peak score, highest first.
    pub peaks: Vec<Peak>,
    /// The images with the largest shares of the session's CPU time (0-1).
    pub top: Vec<Share>,
    pub fps_p50: Option<f32>,
    pub fps_p1: Option<f32>,
}

fn summary_valid(s: &SessionSummary) -> Result<(), &'static str> {
    if s.start > s.end {
        return Err("a session ends before it starts");
    }
    if !workload_ok(s.workload) {
        return Err("unknown workload code");
    }
    let mut seen = [false; 5];
    for st in &s.states {
        let slot = seen
            .get_mut(usize::from(st.state.code()))
            .ok_or("unknown state")?;
        if *slot {
            return Err("a state is listed twice");
        }
        *slot = true;
    }
    if [s.fps_p50, s.fps_p1].iter().flatten().any(|f| *f < 0.0) {
        return Err("a frame rate is negative");
    }
    Ok(())
}

impl Wire for SessionSummary {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        summary_valid(self).map_err(EncodeError::Invalid)?;
        self.start.encode(w)?;
        self.end.encode(w)?;
        self.workload.encode(w)?;
        self.seconds.encode(w)?;
        encode_list(w, &self.states, "session states", MAX_SESSION_STATES)?;
        encode_list(w, &self.limiters, "session limiters", MAX_SESSION_LIMITERS)?;
        encode_list(w, &self.peaks, "session peaks", MAX_PEAKS)?;
        encode_list(w, &self.top, "top images", MAX_TOP)?;
        self.fps_p50.encode(w)?;
        self.fps_p1.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let s = SessionSummary {
            start: Timestamp::decode(r)?,
            end: Timestamp::decode(r)?,
            workload: u8::decode(r)?,
            seconds: u32::decode(r)?,
            states: decode_list(r, "session states", MAX_SESSION_STATES)?,
            limiters: decode_list(r, "session limiters", MAX_SESSION_LIMITERS)?,
            peaks: decode_list(r, "session peaks", MAX_PEAKS)?,
            top: decode_list(r, "top images", MAX_TOP)?,
            fps_p50: Option::<f32>::decode(r)?,
            fps_p1: Option::<f32>::decode(r)?,
        };
        summary_valid(&s).map_err(DecodeError::Invalid)?;
        Ok(s)
    }
}

/// The reply to `Sessions`: the sessions overlapping the range by start (the longest [`MAX_SESSIONS`];
/// `sessions_left_out` counts the shorter ones left out), the events of the range in time order (the most
/// important [`MAX_SESSION_EVENTS`]; `events_left_out` counts the rest) and notes (stored rows that could not be
/// read).
#[derive(Debug, Clone, PartialEq)]
pub struct SessionsReply {
    pub from: Timestamp,
    pub to: Timestamp,
    pub workload: Option<u8>,
    pub sessions: Vec<SessionSummary>,
    pub sessions_left_out: u32,
    pub events: Vec<EventLine>,
    pub events_left_out: u32,
    pub notes: Vec<Line>,
}

fn reply_valid(t: &SessionsReply) -> Result<(), &'static str> {
    if t.from >= t.to {
        return Err("a sessions range does not end after it starts");
    }
    if t.workload.is_some_and(|w| !workload_ok(w)) {
        return Err("unknown workload code");
    }
    if t.workload
        .is_some_and(|w| t.sessions.iter().any(|s| s.workload != w))
    {
        return Err("a session of another workload");
    }
    if !t.sessions.is_sorted_by(|a, b| a.start <= b.start) {
        return Err("sessions are out of order");
    }
    if !t.events.is_sorted_by(|a, b| a.at <= b.at) {
        return Err("events are out of order");
    }
    Ok(())
}

impl Wire for SessionsReply {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        reply_valid(self).map_err(EncodeError::Invalid)?;
        self.from.encode(w)?;
        self.to.encode(w)?;
        self.workload.encode(w)?;
        encode_list(w, &self.sessions, "sessions", MAX_SESSIONS)?;
        self.sessions_left_out.encode(w)?;
        encode_list(w, &self.events, "events", MAX_SESSION_EVENTS)?;
        self.events_left_out.encode(w)?;
        encode_list(w, &self.notes, "notes", MAX_SESSIONS_NOTES)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let t = SessionsReply {
            from: Timestamp::decode(r)?,
            to: Timestamp::decode(r)?,
            workload: Option::<u8>::decode(r)?,
            sessions: decode_list(r, "sessions", MAX_SESSIONS)?,
            sessions_left_out: u32::decode(r)?,
            events: decode_list(r, "events", MAX_SESSION_EVENTS)?,
            events_left_out: u32::decode(r)?,
            notes: decode_list(r, "notes", MAX_SESSIONS_NOTES)?,
        };
        reply_valid(&t).map_err(DecodeError::Invalid)?;
        Ok(t)
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use crate::advice::EventKind;
    use crate::codec::{from_bytes, to_bytes};

    fn t(s: i64) -> Timestamp {
        Timestamp::from_secs(1_790_000_000 + s)
    }

    fn session(start: i64, end: i64) -> SessionSummary {
        SessionSummary {
            start: t(start),
            end: t(end),
            workload: 2,
            seconds: u32::try_from(end - start).expect("short"),
            states: vec![StateSeconds {
                state: LabelState::Limited,
                seconds: 10,
            }],
            limiters: Vec::new(),
            peaks: vec![Peak {
                name: Name::cut("GPU 1002:7550").expect("name"),
                score: 0.97,
            }],
            top: Vec::new(),
            fps_p50: Some(140.0),
            fps_p1: Some(61.5),
        }
    }

    fn reply(sessions: Vec<SessionSummary>) -> SessionsReply {
        SessionsReply {
            from: t(0),
            to: t(86_400),
            workload: None,
            sessions,
            sessions_left_out: 0,
            events: Vec::new(),
            events_left_out: 0,
            notes: Vec::new(),
        }
    }

    #[test]
    fn sessions_are_sent_by_start_and_events_by_time() {
        let ok = reply(vec![session(0, 10), session(5, 20)]);
        assert_eq!(
            from_bytes::<SessionsReply>(&to_bytes(&ok).expect("encodes")),
            Ok(ok)
        );
        assert!(to_bytes(&reply(vec![session(5, 20), session(0, 10)])).is_err());
        let mut events = reply(Vec::new());
        let line = |s: i64| EventLine {
            at: t(s),
            kind: EventKind::Sleep,
            text: Line("sleep".to_owned()),
        };
        events.events = vec![line(9), line(3)];
        assert!(to_bytes(&events).is_err());
    }

    #[test]
    fn summary_values_outside_their_ranges_are_refused() {
        let mut twice = session(0, 10);
        twice.states.push(twice.states[0]);
        let mut peak = session(0, 10);
        peak.peaks[0].score = 1.01;
        let mut fps = session(0, 10);
        fps.fps_p1 = Some(-1.0);
        let mut workload = session(0, 10);
        workload.workload = 0;
        let mut backwards = session(0, 10);
        backwards.end = t(-1);
        for (s, rule) in [
            (twice, "a state is listed twice"),
            (peak, "a peak lies outside 0-1"),
            (fps, "a frame rate is negative"),
            (workload, "unknown workload code"),
            (backwards, "a session ends before it starts"),
        ] {
            assert_eq!(to_bytes(&s), Err(EncodeError::Invalid(rule)), "{s:?}");
        }
    }

    #[test]
    fn a_filtered_reply_holds_only_sessions_of_its_workload() {
        let mut r = reply(vec![session(0, 10)]);
        r.workload = Some(3);
        assert!(to_bytes(&r).is_err());
        r.workload = Some(2);
        assert!(to_bytes(&r).is_ok());
    }

    #[test]
    fn requests_need_a_forward_range_and_a_known_workload() {
        let ok = SessionsRequest {
            from: t(0),
            to: t(1),
            workload: Some(8),
        };
        assert_eq!(
            from_bytes::<SessionsRequest>(&to_bytes(&ok).expect("encodes")),
            Ok(ok)
        );
        assert!(to_bytes(&SessionsRequest { to: t(0), ..ok }).is_err());
        assert!(
            to_bytes(&SessionsRequest {
                workload: Some(9),
                ..ok
            })
            .is_err()
        );
    }
}
