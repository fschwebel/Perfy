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
//! median and 1st percentile of the per-second frame rate and the game: the image of the process the GAME label named
//! in most of the session's seconds (GAME-TARGET, 274: [`crate::workload::WorkloadTagger::game_target`]), `None` when
//! no second named one (Game Mode alone). The busiest program by CPU time is not the game: a compiler running beside
//! a game can lead the session's CPU time. D-15: for GAME also the median frame rate over the session's CAPPED
//! seconds with a frame rate, with their number ([`CappedFps`]): the frame rate a frame cap or vsync held, which the
//! whole session's median mixes with its uncapped time.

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
/// GAME: distinct images counted as the game of one session at most; a later new image is not counted (the
/// foreground comes from the per-user agent, so the count is bounded whatever it reports).
pub const MAX_GAME_IMAGES: usize = 64;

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
    /// GAME: the image of the process the GAME label named in most of the session's seconds (ties: the first by
    /// lower-case image); `None` when no second named one, and for the other workloads.
    pub game: Option<String>,
    /// GAME (D-15): the frame rate of the session's CAPPED seconds; `None` for the other workloads (and, in the
    /// stored sessions, for those summarised before it: not measured).
    pub fps_capped: Option<CappedFps>,
}

/// The frame rate of a GAME session's CAPPED seconds (D-15).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CappedFps {
    /// CAPPED seconds with a frame rate.
    pub seconds: u32,
    /// Their median frame rate (nearest rank, as `Session::fps_p50`); `None` when `seconds` is 0.
    pub p50: Option<f64>,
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
    /// GAME (D-15): the frame rates of the CAPPED seconds.
    fps_capped: Vec<f64>,
    /// GAME: seconds per image the label named, by lower-case image (the image as first seen, and the seconds).
    games: BTreeMap<String, (String, u32)>,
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
            fps_capped: Vec::new(),
            games: BTreeMap::new(),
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
            if label.state == State::Capped {
                open.fps_capped.push(fps);
            }
        }
        if w == Workload::Game
            && let Some(p) = label.game.and_then(|k| input.process(k))
            && !p.image.is_empty()
        {
            let key = p.image.to_ascii_lowercase();
            if let Some((_, n)) = open.games.get_mut(&key) {
                *n = n.saturating_add(1);
            } else if open.games.len() < MAX_GAME_IMAGES {
                open.games.insert(key, (p.image.clone(), 1));
            }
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
        let rank = |fps: &[f64], q: f64| -> Option<f64> {
            if fps.is_empty() {
                return None;
            }
            let i = ((q * fps.len() as f64).ceil() as usize).clamp(1, fps.len()) - 1;
            fps.get(i).copied()
        };
        let mut capped = o.fps_capped;
        capped.sort_by(f64::total_cmp);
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
            fps_p50: rank(&fps, 0.5),
            fps_p1: rank(&fps, 0.01),
            // D-15: every GAME session carries the figure, 0 seconds included, so "none capped" is told apart from a
            // session summarised before it.
            fps_capped: (o.workload == Workload::Game).then(|| CappedFps {
                seconds: u32::try_from(capped.len()).unwrap_or(u32::MAX),
                p50: rank(&capped, 0.5),
            }),
            // The most seconds; on a tie the first by lower-case image (the map's order), the same in every run.
            game: o
                .games
                .into_values()
                .fold(None, |best: Option<(String, u32)>, (image, n)| match best {
                    Some(b) if b.1 >= n => Some(b),
                    _ => Some((image, n)),
                })
                .map(|(image, _)| image),
        })
    }

    /// The start of the open session, if one is open (long enough to be stored or not). The relabel's replay goes
    /// on until the session of its block has ended (analytics.md §11.3).
    pub fn open_since(&self) -> Option<Timestamp> {
        self.open.as_ref().map(|o| Timestamp::from_micros(o.start))
    }

    /// The workload of the open session, if one is open.
    pub fn open_workload(&self) -> Option<Workload> {
        self.open.as_ref().map(|o| o.workload)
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
            game: None,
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

    /// Up to 60 idle seconds continue the session, 61 end it; each kept second counts in its state.
    #[test]
    fn an_idle_gap_of_up_to_60_seconds_continues_the_session() {
        let with_gap = |idle: i64| {
            let mut s: Vec<(i64, Option<Workload>)> =
                (0..70).map(|t| (t, Some(Workload::Build))).collect();
            s.extend((70..70 + idle).map(|t| (t, None)));
            s.extend((70 + idle..200).map(|t| (t, Some(Workload::Build))));
            run(&s)
        };
        let one = with_gap(60);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].states, [(State::Limited, 140)]);
        assert_eq!(with_gap(61).len(), 2);
    }

    /// A session of exactly 60 seconds is stored.
    #[test]
    fn a_session_of_60_seconds_is_stored() {
        let s = |n: i64| {
            run(&(0..n)
                .map(|t| (t, Some(Workload::Build)))
                .collect::<Vec<_>>())
        };
        assert_eq!(s(60).len(), 1);
        assert!(s(59).is_empty());
    }

    /// The top programs share the CPU time of every process, the unlisted ones included, but never the idle
    /// process (pid 0).
    #[test]
    fn the_top_programs_share_the_cpu_of_all_processes_but_the_idle_one() {
        let mut tr = SessionTracker::new();
        for t in 0..60 {
            let mut i = input(t, "cl.exe", None);
            if let Some(p) = i.processes.as_mut() {
                p.push(ProcessSample {
                    image: "Idle".into(),
                    cpu: 20.0,
                    ..ProcessSample::default()
                });
            }
            i.other = Some(crate::signals::OtherProcesses {
                cpu: 1.0,
                ..crate::signals::OtherProcesses::default()
            });
            let l = label(t, Some(Workload::Build), Some(ResourceId::CPU_ALL));
            assert!(tr.observe(&i, &l).is_none());
        }
        let s = tr.finish().expect("a session");
        assert_eq!(s.top, [("cl.exe".to_owned(), 0.8)], "4 of 5 CPUs");
    }

    /// Nearest rank over the game's seconds: of 1 to 100 fps the median is 50 and the 1st percentile 1.
    #[test]
    fn the_frame_rate_percentiles_are_nearest_ranks() {
        let mut tr = SessionTracker::new();
        for t in 0..100 {
            let fps = f64::from(u8::try_from(100 - t).unwrap_or(0));
            let l = label(t, Some(Workload::Game), None);
            assert!(tr.observe(&input(t, "game.exe", Some(fps)), &l).is_none());
        }
        let s = tr.finish().expect("a session");
        assert_eq!((s.fps_p50, s.fps_p1), (Some(50.0), Some(1.0)));
    }

    /// The relabel replays until the session of its block has ended (analytics.md §11.3).
    #[test]
    fn the_open_session_gives_its_start() {
        let mut tr = SessionTracker::new();
        assert_eq!(tr.open_since(), None);
        for t in 5..10 {
            let l = label(t, Some(Workload::Build), None);
            assert!(tr.observe(&input(t, "cl.exe", None), &l).is_none());
        }
        assert_eq!(tr.open_since(), Some(Timestamp::from_secs(5)));
        assert_eq!(tr.finish(), None, "5 seconds are not stored");
        assert_eq!(tr.open_since(), None);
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
        assert_eq!(
            sessions[0].fps_capped, None,
            "frame rates are kept for games only"
        );
        assert_eq!(
            sessions[1].fps_capped,
            Some(CappedFps {
                seconds: 0,
                p50: None
            }),
            "a game without CAPPED seconds counts none: measured, not missing"
        );
    }

    /// D-15: the capped frame rate is the median over the CAPPED seconds only, not over the whole session.
    #[test]
    fn the_capped_frame_rate_is_the_median_of_the_capped_seconds() {
        let mut tr = SessionTracker::new();
        for t in 0..120 {
            let mut l = label(t, Some(Workload::Game), None);
            // 40 seconds held at 60 fps by a cap, then 80 seconds at 100 fps without one.
            let fps = if t < 40 {
                l.state = State::Capped;
                60.0
            } else {
                100.0
            };
            assert!(tr.observe(&input(t, "game.exe", Some(fps)), &l).is_none());
        }
        // A CAPPED second without a frame rate is not counted.
        let mut l = label(120, Some(Workload::Game), None);
        l.state = State::Capped;
        assert!(tr.observe(&input(120, "game.exe", None), &l).is_none());
        let s = tr.finish().expect("a session");
        assert_eq!(s.fps_p50, Some(100.0), "the whole session's median");
        assert_eq!(
            s.fps_capped,
            Some(CappedFps {
                seconds: 40,
                p50: Some(60.0)
            })
        );
    }
}

#[cfg(test)]
mod game_tests {
    use super::*;
    use crate::label::Tags;
    use crate::signals::{ProcessKey, ProcessSample};

    fn key(pid: u32) -> ProcessKey {
        ProcessKey {
            pid,
            create_time: 1,
        }
    }

    /// A second with the game, a compiler that uses more CPU time, and a launcher.
    fn input(t: i64) -> SecondInput {
        let mut i = SecondInput::empty(Timestamp::from_secs(t));
        let p = |pid: u32, image: &str, cpu: f64| ProcessSample {
            key: key(pid),
            image: image.into(),
            cpu,
            ..ProcessSample::default()
        };
        i.processes = Some(vec![
            p(10, "game.exe", 1.0),
            p(11, "rustc.exe", 6.0),
            p(12, "Launcher.exe", 0.2),
        ]);
        i
    }

    fn label(t: i64, w: Workload, game: Option<u32>) -> TickLabel {
        TickLabel {
            workload: Some(w),
            state: State::Unconstrained,
            confidence: 0.8,
            tags: Tags::EMPTY,
            game: game.map(key),
            ..TickLabel::unlabelled(Timestamp::from_secs(t))
        }
    }

    /// `targets[i]` is the process the GAME label of second `i` named.
    fn session(w: Workload, targets: &[Option<u32>]) -> Session {
        let mut tr = SessionTracker::new();
        for (t, target) in (0i64..).zip(targets) {
            assert!(tr.observe(&input(t), &label(t, w, *target)).is_none());
        }
        tr.finish().expect("a session")
    }

    /// GAME-TARGET (274): the game is the process the label named most often, not the busiest program.
    #[test]
    fn the_game_is_the_target_named_most_often_not_the_busiest_program() {
        let mut targets = vec![Some(10); 70];
        targets.extend([Some(12); 30]);
        targets.extend([None; 20]);
        // A target without a sample in its second is not counted.
        targets.extend([Some(99); 40]);
        let s = session(Workload::Game, &targets);
        assert_eq!(
            s.top.first().map(|(i, _)| i.as_str()),
            Some("rustc.exe"),
            "the compiler leads the CPU time"
        );
        assert_eq!(s.game.as_deref(), Some("game.exe"));
    }

    /// GAME-TARGET (274): seconds of Game Mode alone name no process, so the session has no game.
    #[test]
    fn a_session_of_game_mode_alone_has_no_game() {
        assert_eq!(session(Workload::Game, &[None; 90]).game, None);
    }

    /// A foreground that changes every second (the agent is untrusted) keeps the count bounded; the images counted
    /// before the bound keep their seconds.
    #[test]
    fn the_images_counted_for_the_game_are_bounded() {
        let mut tr = SessionTracker::new();
        for t in 0..300i64 {
            let mut i = input(t);
            let pid = if t < 30 {
                10
            } else {
                1000 + u32::try_from(t).unwrap_or(0)
            };
            if let Some(p) = i.processes.as_mut().filter(|_| t >= 30) {
                p.push(ProcessSample {
                    key: key(pid),
                    image: format!("p{t}.exe"),
                    ..ProcessSample::default()
                });
            }
            assert!(
                tr.observe(&i, &label(t, Workload::Game, Some(pid)))
                    .is_none()
            );
        }
        assert_eq!(
            tr.open.as_ref().map(|o| o.games.len()),
            Some(MAX_GAME_IMAGES)
        );
        assert_eq!(
            tr.finish().and_then(|s| s.game).as_deref(),
            Some("game.exe")
        );
    }

    /// The image named most often wins also when it comes later by name.
    #[test]
    fn the_game_named_most_often_wins_wherever_it_sorts() {
        let mut targets = vec![Some(12); 70];
        targets.extend([Some(10); 30]);
        assert_eq!(
            session(Workload::Game, &targets).game.as_deref(),
            Some("Launcher.exe")
        );
    }

    /// Equal counts give the first image by lower-case name, in every run; other workloads keep no game.
    #[test]
    fn a_tie_gives_the_first_image_by_name_and_other_workloads_have_none() {
        let mut targets = vec![Some(12); 45];
        targets.extend([Some(10); 45]);
        assert_eq!(
            session(Workload::Game, &targets).game.as_deref(),
            Some("game.exe")
        );
        assert_eq!(session(Workload::Build, &targets).game, None);
    }
}
