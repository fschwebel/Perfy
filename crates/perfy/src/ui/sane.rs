//! What the window lets in from the pipe (AGENTS.md section 15, BC-761): every time of an answer or a push is
//! brought within [`LIMIT_US`] of the epoch before any page sees it. The wire carries any `i64` as a time, and a page
//! that adds a second, a day or a range length to it (or subtracts two of them) would overflow, which is a panic in
//! release builds. Within the limit (about 36 000 years) the arithmetic of the pages cannot overflow, and no honest
//! time is changed.

use crate::ui::source::{Event, TopProcesses};
use perfy_model::time::Timestamp;
use perfy_wire::advice::{AdviceReply, CompareReply};
use perfy_wire::sessions::SessionsReply;
use perfy_wire::settings::{Recording, SettingsReply};
use perfy_wire::timeline::{ExplainReply, TimelineReply};
use perfy_wire::ui::{Gap, SeriesData};

/// The largest magnitude of a time the window works with, in µs since 1970.
pub const LIMIT_US: i64 = 1 << 60;

/// `t` within the limit.
pub fn time(t: Timestamp) -> Timestamp {
    Timestamp::from_micros(t.micros().clamp(-LIMIT_US, LIMIT_US))
}

/// `x` rounded up to a multiple of `n`: `x` itself on a multiple, else the next one. `None` when `n` is 0 or less, or
/// when no multiple of `n` at or after `x` fits in an `i64` (BC-3573: a sum with a saturating add gave the largest
/// multiple below `x` there, a value under its input).
pub fn round_up(x: i64, n: i64) -> Option<i64> {
    if n <= 0 {
        return None;
    }
    // `rem_euclid` lies in [0, n), so `n - offset` lies in (0, n].
    match x.rem_euclid(n) {
        0 => Some(x),
        offset => x.checked_add(n - offset),
    }
}

fn gap(g: &mut Gap) {
    g.from = time(g.from);
    g.to = time(g.to);
}

fn series(data: &mut SeriesData) {
    for envelope in &mut data.series {
        envelope.gaps.iter_mut().for_each(gap);
    }
}

fn advice(r: &mut AdviceReply) {
    r.at = time(r.at);
    r.from = time(r.from);
    r.to = time(r.to);
    r.inventory_at = r.inventory_at.map(time);
    r.events.iter_mut().for_each(|e| e.at = time(e.at));
}

fn compare(r: &mut CompareReply) {
    for side in [&mut r.a, &mut r.b] {
        side.from = time(side.from);
        side.to = time(side.to);
    }
}

fn timeline(r: &mut TimelineReply) {
    r.from = time(r.from);
    r.to = time(r.to);
    for run in &mut r.runs {
        run.from = time(run.from);
        run.to = time(run.to);
    }
    for e in &mut r.episodes {
        e.start = time(e.start);
        e.end = time(e.end);
    }
    for s in &mut r.sessions {
        s.start = time(s.start);
        s.end = time(s.end);
    }
    r.events.iter_mut().for_each(|e| e.at = time(e.at));
}

fn sessions(r: &mut SessionsReply) {
    r.from = time(r.from);
    r.to = time(r.to);
    for s in &mut r.sessions {
        s.start = time(s.start);
        s.end = time(s.end);
    }
    r.events.iter_mut().for_each(|e| e.at = time(e.at));
}

fn explain(r: &mut ExplainReply) {
    r.at = time(r.at);
    r.from = time(r.from);
}

fn processes(p: &mut TopProcesses) {
    p.section.tick = time(p.section.tick);
}

fn settings(s: &mut SettingsReply) {
    if let Some(p) = s.pending.as_mut() {
        p.not_before = time(p.not_before);
        p.at = time(p.at);
        for t in [
            &mut p.raw_before,
            &mut p.minute_before,
            &mut p.history_before,
        ] {
            *t = t.map(time);
        }
    }
    if let Recording::Stopped { since } = &mut s.recording {
        *since = time(*since);
    }
}

/// `event` with every time within the limit.
pub fn event(mut event: Event) -> Event {
    match &mut event {
        Event::Diagnostics(d) => d.last_stage_commit = d.last_stage_commit.map(time),
        Event::Inventory(Some(i)) => i.taken_at = time(i.taken_at),
        Event::Frame(f) => f.tick = time(f.tick),
        Event::Series { result: Ok(d), .. } => series(d),
        Event::SeriesMeans {
            result: Ok((d, _)), ..
        } => series(d),
        Event::Processes(Ok(Some(p))) => processes(p),
        Event::Advice { result: Ok(r), .. } => advice(r),
        Event::Compare { result: Ok(r), .. } => compare(r),
        Event::Timeline { result: Ok(r), .. } => {
            timeline(&mut r.reply);
            // Item 531: the not-read spans move as the reply's times do; the cache makes them safe to draw.
            for s in &mut r.not_read {
                s.from = time(s.from);
                s.to = time(s.to);
            }
        }
        Event::Explain { result: Ok(r), .. } => explain(r),
        Event::Sessions { result: Ok(r), .. } => sessions(r),
        Event::SessionDetail { result: Ok(r), .. } => timeline(r),
        Event::Settings(Ok(s)) | Event::SettingsChanged { result: Ok(s), .. } => settings(s),
        Event::Records { result: Ok(r), .. } => {
            // Both times move the same way, so a record stays at or after its change.
            for g in &mut r.groups {
                g.since = g.since.map(time);
                if let Some(record) = &mut g.record {
                    record.at = time(record.at);
                }
            }
        }
        _ => {}
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::frame::{GroupFrame, GroupId};

    #[test]
    fn times_beyond_the_limit_are_brought_back_and_honest_ones_are_kept() {
        for us in [i64::MIN, i64::MAX, LIMIT_US + 1, -LIMIT_US - 1] {
            assert_eq!(time(Timestamp::from_micros(us)).micros().abs(), LIMIT_US);
        }
        for us in [0, -1, 1_791_072_000_000_000, LIMIT_US] {
            assert_eq!(time(Timestamp::from_micros(us)).micros(), us);
        }
    }

    #[test]
    fn a_pushed_frame_keeps_its_samples_and_gets_a_sane_tick() {
        let frame = GroupFrame {
            group: GroupId(1),
            tick: Timestamp::from_micros(i64::MIN),
            samples: Vec::new(),
        };
        let Event::Frame(f) = event(Event::Frame(frame)) else {
            panic!("a frame stays a frame");
        };
        assert_eq!(f.tick.micros(), -LIMIT_US);
        assert_eq!(f.group, GroupId(1));
    }

    /// BC-3573: a round-up gives a multiple at or after its input, or `None`, never a value below the input.
    #[test]
    fn a_round_up_is_at_or_after_its_input_or_none() {
        assert_eq!(round_up(0, 5), Some(0));
        assert_eq!(round_up(10, 5), Some(10));
        assert_eq!(round_up(11, 5), Some(15));
        assert_eq!(round_up(-11, 5), Some(-10));
        assert_eq!(round_up(7, 0), None);
        assert_eq!(round_up(7, -3), None);
        let n = 1_000_000;
        let below = i64::MAX - i64::MAX % n;
        assert_eq!(round_up(below, n), Some(below));
        for x in [below + 1, i64::MAX - 1, i64::MAX] {
            assert_eq!(round_up(x, n), None, "{x}");
        }
        assert_eq!(round_up(i64::MIN, n), Some(i64::MIN - i64::MIN % n));
    }
}
