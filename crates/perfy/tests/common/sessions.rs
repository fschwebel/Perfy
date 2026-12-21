//! Sessions and Timeline replies as the collector sends them, for the page tests of Sessions & events and the width
//! sweep (`ui_widths`, which draws Sessions & events and Bottlenecks with their content, item 526): a game session
//! limited by the CPU, a short build, events of two kinds, and the runs, episodes and sessions of the same span.

#![allow(dead_code)]

use perfy_model::time::Timestamp;
use perfy_wire::advice::{EventKind, EventLine, Line, Share};
use perfy_wire::sessions::{Peak, SessionSummary, SessionsReply, StateSeconds};
use perfy_wire::timeline::{
    EpisodeLine, LabelState, Name, NameSeconds, SessionLine, TimelinePer, TimelineReply,
    TimelineRun,
};

/// The start of the game session, in seconds.
pub const T0: i64 = 1_791_000_000;

/// `s` seconds after [`T0`].
pub fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

pub fn name(n: &str) -> Name {
    Name::cut(n).expect("name")
}

/// An hour of gaming limited by all the CPU's cores, then capped.
pub fn game() -> SessionSummary {
    SessionSummary {
        start: at(0),
        end: at(3_600),
        workload: 2,
        seconds: 3_600,
        states: vec![
            StateSeconds {
                state: LabelState::Limited,
                seconds: 2_700,
            },
            StateSeconds {
                state: LabelState::Capped,
                seconds: 900,
            },
        ],
        limiters: vec![NameSeconds {
            name: name("CPU_ALL"),
            seconds: 2_700,
        }],
        peaks: vec![Peak {
            name: name("CPU_ALL"),
            score: 0.97,
        }],
        top: vec![Share {
            name: Line("game.exe".to_owned()),
            share: 0.5,
        }],
        fps_p50: Some(144.0),
        fps_p1: Some(62.0),
    }
}

/// Two minutes of compiling, two hours after the game.
pub fn build() -> SessionSummary {
    SessionSummary {
        start: at(7_200),
        end: at(7_320),
        workload: 3,
        seconds: 120,
        states: Vec::new(),
        limiters: Vec::new(),
        peaks: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
    }
}

/// The game and the build, with a note and a sleep among the events.
pub fn reply() -> SessionsReply {
    SessionsReply {
        from: at(-86_400),
        to: at(86_400),
        workload: None,
        sessions: vec![game(), build()],
        sessions_left_out: 0,
        events: vec![
            EventLine {
                at: at(600),
                kind: EventKind::Annotation,
                text: Line("note: new cooler \u{202e}fitted".to_owned()),
            },
            EventLine {
                at: at(5_000),
                kind: EventKind::Sleep,
                text: Line("the PC went to sleep".to_owned()),
            },
        ],
        events_left_out: 0,
        notes: Vec::new(),
    }
}

/// The game's hour with one CPU episode and two more left out.
pub fn episodes() -> TimelineReply {
    TimelineReply {
        from: at(0),
        to: at(3_600),
        per: TimelinePer::Minute,
        workload: Some(2),
        runs: Vec::new(),
        runs_left_out: 0,
        episodes: vec![EpisodeLine {
            start: at(60),
            end: at(600),
            resource: name("CPU_ALL"),
            sustained: true,
            confidence: 0.8,
            workload: Some(2),
            tags: vec![name("thermal_limit")],
            top: Vec::new(),
        }],
        episodes_left_out: 2,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    }
}

/// A run of `seconds` from `from` (seconds after [`T0`]).
fn run(
    from: i64,
    seconds: u32,
    state: LabelState,
    limiter: Option<&str>,
    workload: Option<u8>,
) -> TimelineRun {
    TimelineRun {
        from: at(from),
        to: at(from + i64::from(seconds)),
        seconds,
        state,
        limiter: limiter.map(name),
        also_on: Vec::new(),
        workload,
        confidence: Some(0.8),
        reason: None,
        tags: Vec::new(),
    }
}

/// The span of [`reply`]'s sessions on Bottlenecks: the game limited by the CPU and then capped, an idle stretch, and
/// the build limited by the CPU; their episodes, their sessions and the events of the span.
pub fn timeline() -> TimelineReply {
    let mut limited = run(60, 2_640, LabelState::Limited, Some("CPU_ALL"), Some(2));
    limited.also_on = vec![name("GPU_3D")];
    limited.tags = vec![name("thermal_limit")];
    let mut capped = run(2_700, 900, LabelState::Capped, None, Some(2));
    capped.reason = Some(name("CAPPED_VSYNC"));
    let episode = |start: i64, end: i64, workload: u8, top: &str| EpisodeLine {
        start: at(start),
        end: at(end),
        resource: name("CPU_ALL"),
        sustained: true,
        confidence: 0.8,
        workload: Some(workload),
        tags: vec![name("thermal_limit")],
        top: vec![Share {
            name: Line(top.to_owned()),
            share: 0.6,
        }],
    };
    let session = |s: &SessionSummary| SessionLine {
        start: s.start,
        end: s.end,
        workload: s.workload,
        seconds: s.seconds,
        limiters: s.limiters.clone(),
        top: s.top.clone(),
        fps_p50: s.fps_p50,
        fps_p1: s.fps_p1,
    };
    TimelineReply {
        from: at(0),
        to: at(7_320),
        per: TimelinePer::Minute,
        workload: None,
        runs: vec![
            run(0, 60, LabelState::Idle, None, None),
            limited,
            capped,
            run(3_600, 3_600, LabelState::Idle, None, None),
            run(7_200, 120, LabelState::Limited, Some("CPU_ALL"), Some(3)),
        ],
        runs_left_out: 0,
        episodes: vec![
            episode(60, 600, 2, "game.exe"),
            episode(7_200, 7_320, 3, "cl.exe"),
        ],
        episodes_left_out: 0,
        sessions: vec![session(&game()), session(&build())],
        sessions_left_out: 0,
        events: reply().events,
        notes: Vec::new(),
    }
}
