//! Workload sessions (analytics.md §11.2, M6b): runs of seconds of one workload, with a summary stored when the
//! session ends.
//!
//! Boundary rules (fixed at M6b, provisional [P], calibrated at M10):
//! - every workload except OTHER makes sessions; a session holds the ACTIVE seconds labelled with its workload;
//! - a gap (IDLE seconds, seconds of another workload, seconds without a label) of at most
//!   [`MERGE_GAP_SECONDS`] continues the session; a longer one ends it at its last second (end exclusive);
//! - a session with fewer than [`MIN_SECONDS`] seconds of its workload is not stored;
//! - an open session ends when the collector stops (or the trace ends), like an open episode.
//!
//! Summary: seconds of the workload, seconds per state, seconds per dominant resource (limiter shares), the
//! highest S̃ of each resource, the mean S̃ of each resource over its ON seconds with their count (DEC-99 item
//! 5: the telemetry rules' severity), the images with at least 5 % of the session's CPU time (top 8), and for GAME the
//! median and 1st percentile of the per-second frame rate.

use crate::label::State;
use crate::pipeline::{EPISODE_SHARE_MIN, TOP_PROCESSES, TickLabel};
use crate::score::ResourceId;
use crate::signals::SecondInput;
use crate::workload::Workload;
use perfy_model::time::Timestamp;
use std::collections::BTreeMap;

/// Gaps up to this long continue a session [P].
pub const MERGE_GAP_SECONDS: i64 = 60;
/// Shorter sessions are not stored [P].
pub const MIN_SECONDS: u32 = 60;

const SECOND_US: i64 = 1_000_000;

/// A finished session and its summary.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub workload: Workload,
    pub start: Timestamp,
    /// Exclusive: the tick after the last second of the workload.
    pub end: Timestamp,
    /// Seconds labelled with the workload.
    pub seconds: u32,
    /// Seconds per state (LIMITED, UNCONSTRAINED, CAPPED) among them.
    pub states: Vec<(State, u32)>,
    /// Seconds per dominant resource (the limiter shares are these over `seconds`).
    pub limiters: Vec<(ResourceId, u32)>,
    /// Highest S̃ of each resource during the session.
    pub peaks: Vec<(ResourceId, f64)>,
    /// Mean S̃ of each resource over the session's seconds in which it was ON, and the number of those seconds
    /// (resources that were never ON with a known S̃ are left out).
    pub means: Vec<(ResourceId, f64, u32)>,
    /// Image names with their share of the session's CPU time, highest first.
    pub top: Vec<(String, f64)>,
    /// GAME: median and 1st percentile of the per-second frame rate.
    pub fps_p50: Option<f64>,
    pub fps_p1: Option<f64>,
}

impl Session {
    pub fn duration_seconds(&self) -> i64 {
        self.end.micros_since(self.start) / SECOND_US
    }
}

#[derive(Debug, Clone)]
struct Open {
    workload: Workload,
    start: i64,
    last: i64,
    seconds: u32,
    states: BTreeMap<u8, u32>,
    limiters: BTreeMap<ResourceId, u32>,
    peaks: BTreeMap<ResourceId, f64>,
    /// Sum of S̃ and count over the ON seconds, per resource.
    on_scores: BTreeMap<ResourceId, (f64, u32)>,
    cpu_by_image: BTreeMap<String, (String, f64)>,
    cpu_total: f64,
    fps: Vec<f64>,
}

/// Builds sessions from the labelled seconds, in tick order.
#[derive(Debug, Clone, Default)]
pub struct SessionTracker {
    open: Option<Open>,
}

impl SessionTracker {
    pub fn new() -> SessionTracker {
        SessionTracker::default()
    }

    /// One labelled second with its input; returns the session it ended, if one was long enough.
    pub fn observe(&mut self, input: &SecondInput, label: &TickLabel) -> Option<Session> {
        let t = label.t.micros();
        let workload = label.workload.filter(|w| *w != Workload::Other);
        let mut ended = None;
        if let Some(open) = &self.open {
            let gap_too_long = (t - open.last) / SECOND_US - 1 > MERGE_GAP_SECONDS;
            // Another workload ends the session at once: sessions never overlap.
            let switched = workload.is_some_and(|w| w != open.workload);
            if gap_too_long || switched {
                ended = self.close();
            }
        }
        let Some(w) = workload else {
            return ended;
        };
        let open = self.open.get_or_insert_with(|| Open {
            workload: w,
            start: t,
            last: t,
            seconds: 0,
            states: BTreeMap::new(),
            limiters: BTreeMap::new(),
            peaks: BTreeMap::new(),
            on_scores: BTreeMap::new(),
            cpu_by_image: BTreeMap::new(),
            cpu_total: 0.0,
            fps: Vec::new(),
        });
        open.last = t;
        open.seconds += 1;
        *open.states.entry(label.state.code()).or_default() += 1;
        if let Some(d) = label.dominant {
            *open.limiters.entry(d).or_default() += 1;
        }
        for (r, s) in &label.smoothed {
            let p = open.peaks.entry(*r).or_insert(*s);
            *p = p.max(*s);
            if label.is_on(*r) && s.is_finite() {
                let m = open.on_scores.entry(*r).or_insert((0.0, 0));
                m.0 += s.clamp(0.0, 1.0);
                m.1 += 1;
            }
        }
        if let Some(procs) = &input.processes {
            for p in procs
                .iter()
                .filter(|p| p.key.pid != 0 && p.cpu.is_finite() && p.cpu > 0.0)
            {
                open.cpu_by_image
                    .entry(p.image.to_ascii_lowercase())
                    .or_insert_with(|| (p.image.clone(), 0.0))
                    .1 += p.cpu;
                open.cpu_total += p.cpu;
            }
            open.cpu_total += input.other_cpu();
        }
        if w == Workload::Game
            && let Some(fps) = input.frames.and_then(|f| f.fps).filter(|f| f.is_finite())
        {
            open.fps.push(fps);
        }
        ended
    }

    fn close(&mut self) -> Option<Session> {
        let o = self.open.take()?;
        if o.seconds < MIN_SECONDS {
            return None;
        }
        let states = [State::Limited, State::Unconstrained, State::Capped]
            .into_iter()
            .filter_map(|s| o.states.get(&s.code()).map(|n| (s, *n)))
            .collect();
        let mut top: Vec<(String, f64)> = if o.cpu_total > 0.0 {
            o.cpu_by_image
                .into_values()
                .map(|(img, v)| (img, v / o.cpu_total))
                .filter(|(_, s)| *s >= EPISODE_SHARE_MIN)
                .collect()
        } else {
            Vec::new()
        };
        top.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top.truncate(TOP_PROCESSES);
        let mut fps = o.fps;
        fps.sort_by(f64::total_cmp);
        let rank = |q: f64| -> Option<f64> {
            if fps.is_empty() {
                return None;
            }
            let i = ((q * fps.len() as f64).ceil() as usize).clamp(1, fps.len()) - 1;
            fps.get(i).copied()
        };
        Some(Session {
            workload: o.workload,
            start: Timestamp::from_micros(o.start),
            end: Timestamp::from_micros(o.last + SECOND_US),
            seconds: o.seconds,
            states,
            limiters: o.limiters.into_iter().collect(),
            peaks: o.peaks.into_iter().collect(),
            means: o
                .on_scores
                .into_iter()
                .filter(|(_, (_, n))| *n > 0)
                .map(|(r, (sum, n))| (r, (sum / f64::from(n)).clamp(0.0, 1.0), n))
                .collect(),
            top,
            fps_p50: rank(0.5),
            fps_p1: rank(0.01),
        })
    }

    /// The start of the open session, if one is open (long enough to be stored or not). The relabel's replay goes
    /// on until the session of its block has ended (analytics.md §11.3).
    pub fn open_since(&self) -> Option<Timestamp> {
        self.open.as_ref().map(|o| Timestamp::from_micros(o.start))
    }

    /// Ends the open session (the collector stops, or the trace ends).
    pub fn finish(&mut self) -> Option<Session> {
        self.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::label::Tags;
    use crate::signals::{FrameSignals, ProcessKey, ProcessSample};

    fn label(t: i64, w: Option<Workload>, dominant: Option<ResourceId>) -> TickLabel {
        TickLabel {
            t: Timestamp::from_secs(t),
            state: match (w, dominant) {
                (None, _) => State::Idle,
                (_, Some(_)) => State::Limited,
                _ => State::Unconstrained,
            },
            dominant,
            on: dominant.into_iter().collect(),
            smoothed: vec![(
                ResourceId::CPU_ALL,
                if dominant.is_some() { 0.9 } else { 0.1 },
            )],
            tags: Tags::EMPTY,
            confidence: 0.8,
            reason: None,
            workload: w,
            headroom: None,
            marks: Vec::new(),
            top: Vec::new(),
            reference_mhz: None,
        }
    }

    fn input(t: i64, image: &str, fps: Option<f64>) -> SecondInput {
        let mut i = SecondInput::empty(Timestamp::from_secs(t));
        i.processes = Some(vec![ProcessSample {
            key: ProcessKey {
                pid: 10,
                create_time: 1,
            },
            image: image.into(),
            cpu: 4.0,
            ..ProcessSample::default()
        }]);
        i.frames = fps.map(|f| FrameSignals {
            process: ProcessKey::default(),
            fps: Some(f),
            frame_ms: Some(1000.0 / f),
            frame_p99_ms: None,
            cpu_busy_ms: None,
            gpu_busy_ms: None,
            cpu_wait_ms: None,
            sync_interval: None,
            present_mode: None,
            dropped: None,
        });
        i
    }

    fn run(seconds: &[(i64, Option<Workload>)]) -> Vec<Session> {
        let mut tr = SessionTracker::new();
        let mut out = Vec::new();
        for &(t, w) in seconds {
            let dominant = (w == Some(Workload::Build)).then_some(ResourceId::CPU_ALL);
            out.extend(tr.observe(&input(t, "cl.exe", Some(60.0)), &label(t, w, dominant)));
        }
        out.extend(tr.finish());
        out
    }

    #[test]
    fn a_short_idle_gap_continues_the_session_and_a_long_one_ends_it() {
        let mut s: Vec<(i64, Option<Workload>)> =
            (0..100).map(|t| (t, Some(Workload::Build))).collect();
        s.extend((100..150).map(|t| (t, None)));
        s.extend((150..250).map(|t| (t, Some(Workload::Build))));
        s.extend((250..400).map(|t| (t, None)));
        s.extend((400..470).map(|t| (t, Some(Workload::Build))));
        let sessions = run(&s);
        let bounds: Vec<(i64, i64, u32)> = sessions
            .iter()
            .map(|x| {
                (
                    x.start.micros() / SECOND_US,
                    x.end.micros() / SECOND_US,
                    x.seconds,
                )
            })
            .collect();
        assert_eq!(bounds, [(0, 250, 200), (400, 470, 70)]);
        let first = &sessions[0];
        assert_eq!(first.limiters, [(ResourceId::CPU_ALL, 200)]);
        assert_eq!(first.peaks, [(ResourceId::CPU_ALL, 0.9)]);
        let (r, mean, n) = first.means[0];
        assert_eq!((r, n), (ResourceId::CPU_ALL, 200), "the ON seconds only");
        assert!((mean - 0.9).abs() < 1e-9, "{mean}");
        assert_eq!(first.top, [("cl.exe".to_owned(), 1.0)]);
        assert_eq!(first.fps_p50, None, "frame rates are kept for games only");
    }

    /// DEC-99 item 5: the mean S̃ over ON seconds, unlike the peak, follows how hard the resource limited.
    #[test]
    fn the_mean_score_counts_the_on_seconds_only() {
        let mut tr = SessionTracker::new();
        for t in 0..120 {
            let mut l = label(t, Some(Workload::Build), Some(ResourceId::CPU_ALL));
            // ON for the first 40 s at 0.7 and one second at 1.0; OFF afterwards at 0.2.
            let (on, s) = match t {
                0..40 => (true, 0.7),
                40 => (true, 1.0),
                _ => (false, 0.2),
            };
            l.on = if on {
                vec![ResourceId::CPU_ALL]
            } else {
                Vec::new()
            };
            l.smoothed = vec![(ResourceId::CPU_ALL, s)];
            assert!(tr.observe(&input(t, "cl.exe", None), &l).is_none());
        }
        let s = tr.finish().expect("a session");
        assert_eq!(s.peaks, [(ResourceId::CPU_ALL, 1.0)]);
        let (r, mean, n) = s.means[0];
        assert_eq!((r, n), (ResourceId::CPU_ALL, 41));
        assert!((mean - (40.0 * 0.7 + 1.0) / 41.0).abs() < 1e-12, "{mean}");
    }

    #[test]
    fn short_sessions_are_not_stored_and_other_never_makes_one() {
        let mut s: Vec<(i64, Option<Workload>)> =
            (0..30).map(|t| (t, Some(Workload::Build))).collect();
        s.extend((30..300).map(|t| (t, Some(Workload::Other))));
        assert!(run(&s).is_empty());
    }

    #[test]
    fn another_workload_ends_the_session_at_once() {
        let mut s: Vec<(i64, Option<Workload>)> =
            (0..90).map(|t| (t, Some(Workload::Build))).collect();
        s.extend((90..200).map(|t| (t, Some(Workload::Game))));
        let sessions = run(&s);
        let w: Vec<(Workload, i64, i64)> = sessions
            .iter()
            .map(|x| {
                (
                    x.workload,
                    x.start.micros() / SECOND_US,
                    x.end.micros() / SECOND_US,
                )
            })
            .collect();
        assert_eq!(w, [(Workload::Build, 0, 90), (Workload::Game, 90, 200)]);
        assert_eq!(sessions[1].fps_p50, Some(60.0));
        assert_eq!(sessions[1].fps_p1, Some(60.0));
    }
}
