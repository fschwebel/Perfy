//! Unit tests of the lanes item (item 298): the shares of its legend, the parts of the range it does not show, the
//! zoom to a session, what the lanes are built from and the migration of a stored Overview.

use super::*;
use crate::ui::pages::timeline::cache::Answered;
use perfy_wire::timeline::{LabelState, Name, TimelinePer, TimelineRun};

/// A second `s` after a fixed instant.
fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(1_790_000_000 + s)
}

/// A reply of `runs` (seconds, state, limiter, workload), one after the other from [`at`]`(0)`.
fn reply_of(runs: &[(u32, LabelState, Option<&str>, Option<u8>)]) -> TimelineReply {
    let mut clock = 0i64;
    let runs = runs
        .iter()
        .map(|(seconds, state, limiter, workload)| {
            let run = TimelineRun {
                from: at(clock),
                to: at(clock + i64::from(*seconds)),
                seconds: *seconds,
                state: *state,
                limiter: limiter.map(|l| Name::cut(l).expect("a name")),
                also_on: Vec::new(),
                workload: *workload,
                confidence: Some(0.8),
                reason: None,
                tags: Vec::new(),
            };
            clock += i64::from(*seconds);
            run
        })
        .collect();
    TimelineReply {
        from: at(0),
        to: at(clock.max(1)),
        per: TimelinePer::Second,
        workload: None,
        runs,
        runs_left_out: 0,
        episodes: Vec::new(),
        episodes_left_out: 0,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    }
}

fn visuals() -> egui::Visuals {
    crate::ui::visuals(egui::Theme::Dark)
}

fn grey() -> Fill {
    Fill::Solid(egui::Color32::GRAY)
}

/// BC-135: the whole percentages add up to 100 whatever the weights (some of them absurd), and to 0 without a
/// positive weight.
#[test]
fn the_percentages_add_up_to_100() {
    assert_eq!(percents(&[1.0, 1.0, 1.0]), [34, 33, 33]);
    assert_eq!(percents(&[60.0, 30.0, 10.0]), [60, 30, 10]);
    assert_eq!(percents(&[]), Vec::<u32>::new());
    assert_eq!(percents(&[0.0, -3.0, f64::NAN]), [0, 0, 0]);
    assert_eq!(percents(&[f64::INFINITY, 1.0]), [0, 100]);
    perfy_testkit::check("lanes-percents", 2000, |rng, _| {
        let n = 1 + rng.below(12) as usize;
        let weights: Vec<f64> = (0..n)
            .map(|_| {
                if rng.chance(0.1) {
                    0.0
                } else {
                    rng.unit_f64() * 10f64.powi(rng.below(9) as i32)
                }
            })
            .collect();
        let p = percents(&weights);
        let sum: u32 = p.iter().sum();
        let positive = weights.iter().any(|w| *w > 0.0);
        if p.len() != n || sum != if positive { 100 } else { 0 } {
            let list = |v: Vec<String>| v.join(", ");
            return Err(format!(
                "[{}] gave [{}]",
                list(weights.iter().map(f64::to_string).collect()),
                list(p.iter().map(u32::to_string).collect())
            ));
        }
        Ok(())
    });
}

/// SD8, BC-135: the legend lists every share while there are at most six, the largest first, idle seconds left out,
/// each limiter by its resource's name; past six, the five largest and "Other (n)" for the rest; the shares add up to
/// 100 in both cases.
#[test]
fn the_legend_lists_every_share_or_an_other_share() {
    use LabelState::{Idle, Limited, Unconstrained};
    let few = reply_of(&[
        (600, Idle, None, None),
        (60, Limited, Some("CPU_ALL"), Some(2)),
        (30, Limited, Some("CPU_1T"), Some(2)),
        (10, Unconstrained, None, Some(2)),
    ]);
    let devices = Arc::new(DeviceNames::default());
    let built = build(&Answered::from(few.clone()), &devices, &visuals());
    let (rows, total) = shares(&few, &built, (at(0), at(700)), grey());
    let names: Vec<(&str, u32)> = rows.iter().map(|r| (r.name.as_str(), r.percent)).collect();
    assert_eq!(
        names,
        [
            ("CPU (all cores)", 60),
            ("CPU (single thread)", 30),
            ("Not limited", 10)
        ]
    );
    assert_eq!(total, 100.0);
    let many = reply_of(&[
        (40, Limited, Some("CPU_ALL"), None),
        (20, Limited, Some("CPU_1T"), None),
        (10, Limited, Some("MEM"), None),
        (10, Limited, Some("COMMIT"), None),
        (8, Limited, Some("DISK"), None),
        (6, Limited, Some("NET"), None),
        (4, Limited, Some("MEMBW"), None),
        (2, Unconstrained, None, None),
    ]);
    let built = build(&Answered::from(many.clone()), &devices, &visuals());
    let (rows, _) = shares(&many, &built, (at(0), at(100)), grey());
    assert_eq!(rows.len(), MAX_SHARES);
    let last = rows.last().expect("rows");
    assert_eq!(
        (last.name.as_str(), last.percent, last.fill),
        ("Other (3)", 12, grey())
    );
    assert_eq!(rows.iter().map(|r| r.percent).sum::<u32>(), 100);
}

/// SD8: the shares count the runs inside the range shown, a run across its edge for its part inside it.
#[test]
fn the_shares_count_the_range_shown() {
    use LabelState::Limited;
    let reply = reply_of(&[
        (100, Limited, Some("CPU_ALL"), None),
        (100, Limited, Some("GPU"), None),
    ]);
    let built = build(&Answered::from(reply.clone()), &Arc::default(), &visuals());
    let (rows, total) = shares(&reply, &built, (at(50), at(200)), grey());
    assert_eq!(total, 150.0);
    let names: Vec<(&str, u32)> = rows.iter().map(|r| (r.name.as_str(), r.percent)).collect();
    assert_eq!(names, [("GPU", 67), ("CPU (all cores)", 33)]);
    let (none, total) = shares(&reply, &built, (at(500), at(600)), grey());
    assert!(none.is_empty() && total == 0.0);
}

/// The lanes are those of Bottlenecks with Details off, named as the time column measures them ([`NAMES`]); touching
/// runs of one fill and text are one segment; a limited run takes its resource family's colour (DEC-130, SD8).
#[test]
fn the_lanes_are_workload_limited_by_and_not_recorded() {
    use LabelState::{Limited, Unconstrained};
    let reply = reply_of(&[
        (10, Limited, Some("GPU"), Some(2)),
        (10, Limited, Some("GPU"), Some(2)),
        (10, Unconstrained, None, Some(2)),
    ]);
    let v = visuals();
    let built = build(&Answered::from(reply.clone()), &Arc::default(), &v);
    let names: Vec<&str> = built.lanes.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, NAMES);
    let limiter = &built.lanes[1];
    assert_eq!(limiter.segments.len(), 2, "{:?}", limiter.segments);
    assert_eq!(
        (limiter.segments[0].from, limiter.segments[0].to),
        (at(0).micros(), at(20).micros())
    );
    let gpu = crate::ui::palette::Family::Gpu.colour(false, v.dark_mode);
    assert_eq!(limiter.segments[0].fill, Fill::Solid(gpu));
    assert_eq!(built.lanes[0].segments.len(), 1, "one workload");
}

/// The request of `range`, clipped or not, not in flight, asked again every minute while following live data.
fn asked(range: (Timestamp, Timestamp), clipped: bool) -> Asked {
    Asked {
        range,
        clipped,
        in_flight: false,
        every: 60_000_000,
    }
}

/// The hover text of `u` at `t`.
fn text(u: &Uncovered, t: Timestamp) -> Option<String> {
    u.text_at(t.micros(), &FormatProfile::day_first())
}

/// SD9: past 31 days the part before the last 31 days is hatched; the end of a range that follows live data after the
/// latest answer is pending, and so is the rest of the range an answer for another range does not cover; nothing
/// else; absurd ranges never panic.
#[test]
fn the_parts_not_shown_are_beyond_31_days_or_pending() {
    let day = 86_400i64;
    let range = (at(0), at(40 * day));
    let covered = (at(9 * day), at(40 * day));
    let u = Uncovered::of(range, &asked(covered, true), covered, false);
    assert_eq!(u.beyond, Some((at(0).micros(), at(9 * day).micros())));
    assert_eq!(u.pending, [None, None]);
    assert_eq!(text(&u, at(day)).as_deref(), Some(BEYOND_TEXT));
    // Following live data: the range asked again 30 s before the end of the range shown, in flight.
    let old = (at(9 * day - 60), at(40 * day - 60));
    let new = Asked {
        in_flight: true,
        ..asked((at(9 * day - 30), at(40 * day - 30)), true)
    };
    let live = Uncovered::of(range, &new, old, true);
    assert_eq!(
        live.pending,
        [
            None,
            Some((at(40 * day - 60).micros(), at(40 * day).micros()))
        ]
    );
    assert_eq!(
        text(&live, at(40 * day - 10)).as_deref(),
        Some(PENDING_TEXT)
    );
    assert_eq!(text(&live, at(20 * day)), None);
    // An answer for another range: its part of the range asked is shown.
    let short = (at(0), at(3_600));
    let short = Uncovered::of(short, &asked(short, false), (at(600), at(4_200)), false);
    assert_eq!(short.beyond, None);
    assert_eq!(
        short.pending,
        [Some((at(0).micros(), at(600).micros())), None]
    );
    assert_eq!(text(&short, at(300)).as_deref(), Some(PENDING_TEXT));
    for (a, b) in [(i64::MIN, i64::MAX), (i64::MAX, i64::MIN), (0, 0)] {
        let r = (Timestamp::from_micros(a), Timestamp::from_micros(b));
        for (clipped, follow) in [(true, true), (false, false)] {
            let u = Uncovered::of(r, &asked(r, clipped), r, follow);
            let _ = text(&u, r.0);
            let u = Uncovered::of(r, &asked((r.1, r.0), clipped), (r.1, r.0), follow);
            let _ = text(&u, r.1);
        }
    }
}

/// INT-4 of the review of the integration of items 297 to 302 (BC-2925): while the range follows live data, the end
/// after the range asked waits for no answer between two requests: it says that it is not asked yet and how often the
/// lanes are updated; while a request is in flight, and for any part before the range asked (until the charts answer a
/// new range), that the service's answer is awaited; a range that does not follow says that too. Before, every
/// pending part said "Waiting for the service's answer".
#[test]
fn the_end_not_asked_yet_says_how_often_the_lanes_are_updated() {
    let hour = (at(0), at(3_600));
    // Asked and answered 5 minutes ago.
    let request = asked((at(-300), at(3_300)), false);
    let u = Uncovered::of(hour, &request, request.range, true);
    assert_eq!(
        u.pending,
        [None, Some((at(3_300).micros(), at(3_600).micros()))]
    );
    let not_asked = format!("{NOT_ASKED_TEXT} 1\u{a0}min\u{a0}00\u{a0}s");
    assert_eq!(text(&u, at(3_500)), Some(not_asked));
    assert_eq!(text(&u, at(3_000)), None);
    let in_flight = Asked {
        in_flight: true,
        ..request
    };
    let waiting = Uncovered::of(hour, &in_flight, request.range, true);
    assert_eq!(text(&waiting, at(3_500)).as_deref(), Some(PENDING_TEXT));
    let fixed = Uncovered::of(hour, &request, request.range, false);
    assert_eq!(text(&fixed, at(3_500)).as_deref(), Some(PENDING_TEXT));
    // The hour the charts still show before the 15 minutes asked: waiting for the charts' answer.
    let quarter = asked((at(2_700), at(3_600)), false);
    let shorter = Uncovered::of(hour, &quarter, quarter.range, true);
    assert_eq!(text(&shorter, at(1_800)).as_deref(), Some(PENDING_TEXT));
    // An interval of 6 min at 6 h, of 10 min at 24 h, as the duration writes them.
    let six = Asked {
        every: 360_000_000,
        ..request
    };
    let u = Uncovered::of(hour, &six, request.range, true);
    assert_eq!(
        text(&u, at(3_500)),
        Some(format!("{NOT_ASKED_TEXT} 6\u{a0}min\u{a0}00\u{a0}s"))
    );
}

/// BC-2925: past 31 days, a range whose end is not on a whole minute is asked to the next minute, and the service
/// takes its 31 days back from there: the seconds between the last 31 days of the range and the start asked are
/// hatched with the earlier part, not left as time without a run ("not recorded"). The answer covers the rest.
#[test]
fn the_part_before_the_start_asked_is_hatched() {
    let day = 86_400i64;
    let range = (at(0), at(40 * day + 25));
    let request = asked((at(9 * day + 60), at(40 * day + 60)), true);
    let u = Uncovered::of(range, &request, request.range, false);
    assert_eq!(u.beyond, Some((at(0).micros(), request.range.0.micros())));
    assert_eq!(text(&u, at(9 * day + 40)).as_deref(), Some(BEYOND_TEXT));
    assert_eq!(u.pending, [None, None]);
    assert_eq!(text(&u, request.range.0), None);
}

/// INT-2 of the review of the integration of items 297 to 302 (BC-2993): the range the charts show starts before the
/// start asked for a few frames after a change that moves the shared start later (an hour shown, 15 minutes asked):
/// that part is pending, not hatched, unless the shared range is clipped; with the answer of the new request too.
#[test]
fn a_part_the_request_does_not_ask_is_pending_unless_the_range_is_clipped() {
    let hour = (at(0), at(3_600));
    let quarter = (at(2_700), at(3_600));
    let u = Uncovered::of(hour, &asked(quarter, false), hour, false);
    assert_eq!(u.beyond, None);
    assert_eq!(
        u.pending,
        [Some((at(0).micros(), at(2_700).micros())), None]
    );
    assert_eq!(text(&u, at(1_800)).as_deref(), Some(PENDING_TEXT));
    assert_eq!(text(&u, at(3_000)), None);
    let answered = Uncovered::of(hour, &asked(quarter, false), quarter, false);
    assert_eq!(answered, u);
    // Clipped: the part before the start asked is hatched, whatever the range shown.
    let clipped = Uncovered::of(hour, &asked(quarter, true), quarter, false);
    assert_eq!(clipped.beyond, Some((at(0).micros(), at(2_700).micros())));
    assert_eq!(clipped.pending, [None, None]);
    assert_eq!(text(&clipped, at(1_800)).as_deref(), Some(BEYOND_TEXT));
    // The charts still show an hour that ends after the 15 minutes asked: the end is pending too.
    let later = (at(600), at(4_200));
    let u = Uncovered::of(later, &asked(quarter, false), quarter, false);
    assert_eq!(
        u.pending,
        [
            Some((at(600).micros(), at(2_700).micros())),
            Some((at(3_600).micros(), at(4_200).micros()))
        ]
    );
    // An answer that does not meet the range asked shows nothing of it.
    let apart = Uncovered::of(hour, &asked(quarter, false), (at(-900), at(0)), false);
    assert_eq!(
        apart.pending,
        [Some((at(0).micros(), at(3_600).micros())), None]
    );
}

/// UIR-46: a click on a session zooms to it with a tenth of its length either side, not after the clock; a session of
/// no length is one second long; absurd times never panic.
#[test]
fn a_session_zooms_with_a_ten_percent_margin() {
    let session = |start: i64, end: i64| SessionLine {
        start: at(start),
        end: at(end),
        workload: 2,
        seconds: 0,
        limiters: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
    };
    assert_eq!(
        session_zoom(&session(1_000, 2_000), at(10_000)),
        Some((at(900), at(2_100)))
    );
    assert_eq!(
        session_zoom(&session(1_000, 2_000), at(2_050)),
        Some((at(900), at(2_050)))
    );
    assert_eq!(
        session_zoom(&session(1_000, 1_000), at(10_000)).map(|(a, b)| b.micros_since(a)),
        Some(1_200_000)
    );
    assert_eq!(session_zoom(&session(1_000, 2_000), at(0)), None);
    let odd = SessionLine {
        start: Timestamp::from_micros(i64::MIN),
        end: Timestamp::from_micros(i64::MAX),
        ..session(0, 0)
    };
    let _ = session_zoom(&odd, Timestamp::from_micros(i64::MAX));
}

/// A segment `[from, to)` of fill `n` (a grey of that level) without text.
fn seg(from: i64, to: i64, n: u8) -> lanes::Segment {
    lanes::Segment {
        from,
        to,
        fill: Fill::Solid(egui::Color32::from_gray(n)),
        text: None,
    }
}

/// The spans and fill levels of `segments`.
fn spans(segments: &[lanes::Segment]) -> Vec<(i64, i64, u8)> {
    segments
        .iter()
        .map(|s| match s.fill {
            Fill::Solid(c) | Fill::Hatched(c) => (s.from, s.to, c.r()),
        })
        .collect()
}

/// Item 298: a segment keeps the whole columns it covers; a column where segments or a segment and the time without
/// one meet takes the fill that covers most of it, or none when the time without a segment covers more; a segment of
/// rank 1 takes any column it touches, the one covering most of it among those of rank 1; touching columns of one fill
/// are one segment. Columns of 100 µs from the epoch.
#[test]
fn a_lane_draws_one_fill_per_column() {
    // Whole columns stay as they are.
    assert_eq!(
        spans(&by_column(&[seg(200, 500, 1)], &[], 100)),
        [(200, 500, 1)]
    );
    // An edge inside a column: the fill covers half of column 1 (it takes it) and a fifth of column 5 (left empty).
    assert_eq!(
        spans(&by_column(&[seg(150, 520, 1)], &[], 100)),
        [(100, 500, 1)]
    );
    // Two fills in column 0: the one covering most of it; a fill over a tenth of column 1: none.
    let three = [seg(0, 30, 1), seg(30, 90, 2), seg(100, 110, 3)];
    assert_eq!(spans(&by_column(&three, &[], 100)), [(0, 100, 2)]);
    // Of rank 1, the shorter fill of column 0 and the tenth of column 1 take their columns.
    assert_eq!(
        spans(&by_column(&three, &[1, 0, 1], 100)),
        [(0, 100, 1), (100, 200, 3)]
    );
    // Two fills of rank 1 in a column: the one covering most of it.
    assert_eq!(spans(&by_column(&three, &[1, 1, 0], 100)), [(0, 100, 2)]);
    // Before the epoch too: column -1 is [-100, 0).
    assert_eq!(
        spans(&by_column(&[seg(-90, -10, 4)], &[], 100)),
        [(-100, 0, 4)]
    );
    // Thousands of short runs of alternating fills: at most one segment per column (20 480 µs in 1 366 columns),
    // whatever their ranks.
    let many: Vec<lanes::Segment> = (0..4_096)
        .map(|i| seg(i * 5, i * 5 + 5, (i % 3) as u8))
        .collect();
    let ranks: Vec<u8> = (0..4_096).map(|i| u8::from(i % 7 == 0)).collect();
    for ranks in [&[][..], &ranks[..]] {
        let shown = by_column(&many, ranks, 15);
        assert!(!shown.is_empty() && shown.len() <= 1_366, "{}", shown.len());
    }
    // A column of no width is one µs wide: every segment as it is.
    assert_eq!(by_column(&many, &[], 0).len(), many.len());
    assert!(by_column(&[], &[], 100).is_empty());
}

/// F7 of the review of item 298 (BC-175): a column takes a gap of the Not recorded lane, or a limited run of the
/// Limited by lane, that touches it, before a fill that covers more of it or the time without a run: a one-second GPU
/// limit among idle seconds and a 2-s gap stay visible in columns of 100 s, as Bottlenecks draws every run at least a
/// point wide. A column of idle and not limited seconds still takes the fill that covers most of it.
#[test]
fn a_short_limited_run_or_gap_keeps_its_column() {
    use LabelState::{Idle, Limited, Unconstrained};
    let run = |from: i64, to: i64, state: LabelState, limiter: Option<&str>| TimelineRun {
        from: at(from),
        to: at(to),
        seconds: u32::try_from(to - from).expect("in order"),
        state,
        limiter: limiter.map(|l| Name::cut(l).expect("a name")),
        also_on: Vec::new(),
        workload: None,
        confidence: Some(0.8),
        reason: None,
        tags: Vec::new(),
    };
    // Columns of 100 s from the epoch: at(0) starts one. Column 0: 99 s idle and 1 s limited by the GPU; column 2: 98
    // s idle around a gap of 2 s; column 3: 60 s not limited and 40 s idle.
    let reply = TimelineReply {
        runs: vec![
            run(0, 99, Idle, None),
            run(99, 100, Limited, Some("GPU")),
            run(100, 250, Idle, None),
            run(252, 300, Idle, None),
            run(300, 360, Unconstrained, None),
            run(360, 400, Idle, None),
        ],
        ..reply_of(&[(400, Idle, None, None)])
    };
    let v = visuals();
    let built = build(&Answered::from(reply.clone()), &Arc::default(), &v);
    let lanes = in_columns(&built.lanes, &built.ranks, 100_000_000);
    let fill_over = |lane: usize, (a, b): (i64, i64)| {
        lanes[lane]
            .segments
            .iter()
            .find(|s| s.from <= at(a).micros() && s.to >= at(b).micros())
            .map(|s| s.fill)
    };
    let gpu = Fill::Solid(crate::ui::palette::Family::Gpu.colour(false, v.dark_mode));
    assert_eq!(fill_over(1, (0, 100)), Some(gpu), "{:?}", lanes[1].segments);
    let gap = fill_over(2, (200, 300));
    assert!(gap.is_some(), "{:?}", lanes[2].segments);
    assert_eq!(
        fill_over(1, (300, 400)),
        Some(timeline::limiter_fill(State::Unconstrained, None, &v))
    );
    for lane in &lanes {
        assert!(lane.segments.len() <= 4, "{:?}", lane.segments);
    }
}

/// Item 298, AGENTS.md section 15: whatever the segments (out of order, overlapping, empty, at the limits of time),
/// their ranks (missing or not) and the width, the columns never panic; from ordered segments without overlap they
/// are ordered, without overlap, at most one per column.
#[test]
fn the_columns_of_a_lane_are_ordered_and_bounded() {
    perfy_testkit::check("lanes-columns", 2_000, |rng, _| {
        let width = 1 + rng.range_i64(0, 20_000);
        let mut at = rng.range_i64(-1_000_000, 1_000_000);
        let first = at.div_euclid(width);
        let mut segments = Vec::new();
        let mut ranks = Vec::new();
        for _ in 0..rng.below(300) {
            at += rng.range_i64(0, 50_000);
            let len = rng.range_i64(1, 80_000);
            segments.push(seg(at, at + len, rng.below(4) as u8));
            ranks.push(u8::from(rng.chance(0.3)));
            at += len;
        }
        ranks.truncate(rng.below(ranks.len() as u64 + 1) as usize);
        let columns = at.div_euclid(width) - first + 1;
        let shown = by_column(&segments, &ranks, width);
        if shown.len() as i64 > columns {
            return Err(format!("{} segments for {columns} columns", shown.len()));
        }
        let mut end = i64::MIN;
        for s in &shown {
            if s.from < end || s.to <= s.from {
                return Err(format!("[{}, {}) after {end}", s.from, s.to));
            }
            end = s.to;
        }
        Ok(())
    });
    let odd = [
        seg(i64::MAX - 5, i64::MAX, 1),
        seg(i64::MIN, i64::MIN + 5, 2),
        seg(10, 5, 3),
        seg(0, i64::MAX, 4),
        seg(i64::MIN, i64::MAX, 5),
    ];
    for width in [i64::MIN, -1, 0, 1, 2, 1_300, i64::MAX] {
        for ranks in [&[][..], &[1, 0, 1, 1, 0, 1, 1][..]] {
            let _ = by_column(&odd, ranks, width);
        }
    }
}

/// Item 298: the column of a point of the plot is the page range over the plot's whole points, at least 1 µs; a
/// width that is not finite or under a point gives one column.
#[test]
fn a_column_is_one_point_of_the_plot() {
    let range = (Timestamp::from_micros(0), Timestamp::from_micros(1_300_000));
    assert_eq!(column_width(range, 1_300.6), 1_000);
    assert_eq!(column_width(range, f32::NAN), 1_300_000);
    assert_eq!(column_width(range, 0.5), 1_300_000);
    assert_eq!(column_width(range, f32::MAX), 1);
    assert_eq!(column_width((range.1, range.0), 100.0), 1);
}

/// A model of the CPU package's Load and Tctl, from the catalogue's first source of each.
fn model() -> Model {
    use crate::ui::model::{Domain, SeriesInfo};
    use perfy_model::identity::{EntityKey, SeriesId};
    let mut model = Model::default();
    for (id, metric) in [(1u32, "cpu.busy"), (2, "cpu.tctl")] {
        let source = perfy_model::metrics::rows(metric)
            .next()
            .expect("catalogued")
            .source;
        model.series.insert(
            SeriesId(id),
            SeriesInfo {
                id: SeriesId(id),
                desc: perfy_model::metrics::desc(metric, EntityKey::cpu_package(0), source)
                    .expect("catalogued"),
                domain: Domain::Cpu,
                metric_label: metric.to_owned(),
                entity_label: "CPU package 0".to_owned(),
            },
        );
    }
    model
}

/// Item 298: a list stored before the lanes item that equals the Overview without it gets the item once at its top;
/// another list stays, and so does the list once the offer is spent (the user removed the item).
#[test]
fn a_stored_former_overview_gets_the_lanes_once() {
    let model = model();
    let former: Vec<Chart> = views::charts(&model, 0)
        .into_iter()
        .filter(|c| !c.is_lanes())
        .collect();
    assert!(!former.is_empty());
    let mut h = HistoryState::default();
    h.restore_charts(former.clone());
    h.offer_lanes();
    h.settle_lanes(&model, false);
    assert!(h.charts.first().is_some_and(Chart::is_lanes));
    assert_eq!(h.charts.len(), former.len() + 1);
    h.charts.remove(0);
    h.settle_lanes(&model, true);
    assert!(!h.charts.iter().any(Chart::is_lanes), "once");
    // Another list: it stays, and the offer lapses once the model can judge.
    let mut other = HistoryState::default();
    other.restore_charts(former.iter().rev().cloned().collect());
    other.offer_lanes();
    other.settle_lanes(&model, false);
    assert!(other.context.offered, "waits while the model cannot judge");
    other.settle_lanes(&model, true);
    assert!(!other.context.offered);
    assert!(!other.charts.iter().any(Chart::is_lanes));
}

/// Item 298 (DEC-214 step 10): Measurements over the committed trace with `reply` as every Timeline answer.
fn page_with(reply: TimelineReply) -> egui_kittest::Harness<'static, App> {
    const TRACE: &[u8] =
        include_bytes!("../../../../../../tests/fixtures/traces/e2e-native-20261004.ptrace");
    let trace = perfy_replay::trace::Trace::read(TRACE).expect("the trace reads");
    let end = trace.frames.last().expect("frames").tick;
    let source = crate::ui::source::trace::TraceSource::new(trace).with_timeline(reply);
    let mut app = App::new(crate::ui::app::AppConfig {
        feed: Box::new(crate::ui::source::session::InlineFeed::new(source)),
        clock: Arc::new(perfy_model::time::ManualClock::new(end)),
        zone: crate::ui::tz::TimeZone::by_windows_name("W. Europe Standard Time"),
        prefs_store: None,
        prefs: crate::ui::prefs::Prefs::default(),
        local: Box::new(crate::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    app.page = crate::ui::app::Page::History;
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1280.0, 900.0))
        .with_pixels_per_point(1.0)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
    h.run();
    h
}

/// The lanes the page keeps now.
fn kept_lanes(h: &egui_kittest::Harness<'static, App>) -> Arc<Built> {
    h.state()
        .history
        .context
        .built
        .kept()
        .expect("built by a pass")
}

/// Item 298 (DEC-214 step 10), item 317: the lanes are built once per answer, not at every frame, and their columns
/// are kept while the answer and the column width stay; a pass that finds the same answer in the cache does not read
/// it again. "Refresh" asks the service again: its answer, equal or not, is another one, read and built once.
#[test]
fn the_lanes_are_built_once_per_answer() {
    use LabelState::{Limited, Unconstrained};
    let mut h = page_with(reply_of(&[
        (10, Limited, Some("GPU"), Some(2)),
        (5, Unconstrained, None, None),
    ]));
    let columns = |h: &egui_kittest::Harness<'static, App>| {
        h.state()
            .history
            .context
            .drawn
            .as_ref()
            .map(|(_, _, l)| Arc::clone(l))
    };
    let (lanes, before) = (kept_lanes(&h), columns(&h).expect("drawn"));
    let revision = h.state().history.timeline_revision();
    h.run_steps(20);
    assert_eq!(h.state().history.timeline_revision(), revision, "read once");
    assert!(Arc::ptr_eq(&lanes, &kept_lanes(&h)), "once per answer");
    assert!(Arc::ptr_eq(&before, &columns(&h).expect("drawn")), "kept");
    h.state_mut().timelines.refresh();
    // A pass asks again, a later one reads the answer.
    h.run_steps(4);
    let again = h.state().history.timeline_revision();
    assert_ne!(again, revision, "the answer of the refresh is read");
    let rebuilt = kept_lanes(&h);
    assert!(!Arc::ptr_eq(&lanes, &rebuilt), "built for it");
    h.run_steps(10);
    assert_eq!(h.state().history.timeline_revision(), again);
    assert!(Arc::ptr_eq(&rebuilt, &kept_lanes(&h)), "and kept");
}

/// Draws the page after a change of `what`, then checks that the lanes it keeps equal lanes built now from the answer
/// it holds, the model's device names and the theme's visuals, and that the change changed them (so that a key that
/// missed it would have shown the lanes of before); returns the lanes built now.
fn check_lanes(h: &mut egui_kittest::Harness<'static, App>, what: &str, before: &Built) -> Built {
    h.run();
    let visuals = h.ctx.global_style().visuals.clone();
    let app = h.state();
    let (_, reply) = app.history.timeline_runs().expect("an answer");
    let fresh = build(reply, &app.model.device_names(), &visuals);
    assert_eq!(*kept_lanes(h), fresh, "{what}");
    assert_ne!(&fresh, before, "{what} changes the lanes");
    fresh
}

/// BC-2976, item 317: the lanes the page keeps equal lanes built from their inputs after a change of each input of
/// their key: another answer held, the theme, the weak text and text colours within the theme (which the look sets
/// at its install, once the embedded fonts are in effect, `App::draw`), and the inventory, which names the GPU a run
/// is limited by.
#[test]
fn the_kept_lanes_follow_each_of_their_inputs() {
    use LabelState::{Limited, Unconstrained};
    // The last run stays unconstrained, a fill that follows the text colour.
    let gpu = reply_of(&[
        (10, Limited, Some("GPU 1002:7550"), Some(2)),
        (5, Unconstrained, None, None),
        (5, Unconstrained, None, None),
    ]);
    let mut h = page_with(gpu.clone());
    let first = kept_lanes(&h);
    // Another answer, held as one read from the cache.
    let mut other = gpu;
    other.runs[1].state = LabelState::Capped;
    let range = (other.from, other.to);
    h.state_mut()
        .history
        .hold_timeline_answer(range, Ok(Arc::new(other.into())));
    let mut before = check_lanes(&mut h, "another answer", &first);
    let app = h.state_mut();
    let prefs = crate::ui::prefs::Prefs {
        theme: egui::ThemePreference::Light,
        ..app.prefs
    };
    app.set_prefs(prefs);
    before = check_lanes(&mut h, "the theme", &before);
    // Each text colour alone, the theme's dark or light mode unchanged: the app installs the look again only when
    // the look changes, so the visuals set here stay.
    let theme = h.ctx.theme();
    let mut visuals = h.ctx.global_style().visuals.clone();
    visuals.weak_text_color = Some(egui::Color32::from_rgb(0x2a, 0x6f, 0x4b));
    h.ctx.set_visuals_of(theme, visuals.clone());
    before = check_lanes(&mut h, "the weak text colour", &before);
    visuals.widgets.noninteractive.fg_stroke.color = egui::Color32::from_rgb(0x6f, 0x2a, 0x4b);
    h.ctx.set_visuals_of(theme, visuals);
    before = check_lanes(&mut h, "the text colour", &before);
    let items = [
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.kind", "discrete"),
    ];
    h.state_mut()
        .model
        .apply(crate::ui::source::Event::Inventory(Some(
            perfy_wire::ui::InventorySnapshot {
                taken_at: at(0),
                items: items
                    .iter()
                    .map(|(k, v)| perfy_wire::ui::InventoryItem {
                        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                        value: (*v).to_owned(),
                    })
                    .collect(),
            },
        )));
    check_lanes(&mut h, "the inventory", &before);
}

/// Item 298 (BC-2976): in a debug build, kept lanes that differ from the lanes their key's inputs give, as after a
/// key that misses an input, fail at their next use (`Kept::get`).
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "BC-2976")]
fn kept_lanes_that_differ_from_fresh_ones_fail_in_a_debug_build() {
    use LabelState::{Limited, Unconstrained};
    let mut h = page_with(reply_of(&[(10, Limited, Some("GPU"), Some(2))]));
    let app = h.state_mut();
    let v = visuals();
    let key = BuiltKey {
        answer: app.history.timeline_revision(),
        devices: app.model.device_names_key(),
        visuals: v.clone(),
    };
    let stale = build(
        &reply_of(&[(5, Unconstrained, None, None)]).into(),
        &Arc::default(),
        &v,
    );
    app.history.context.built = Kept::default();
    let _ = app.history.context.built.get(key, || Arc::new(stale));
    let _ = kept(app, &v);
}
