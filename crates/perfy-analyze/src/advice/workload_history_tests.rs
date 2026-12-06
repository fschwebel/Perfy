// Test fixtures use small constants, far from overflow.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use perfy_model::time::Timestamp;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn day(n: i64) -> Date {
    Date::of(Timestamp::from_secs(NOW - n * DAY))
}

fn gpu() -> ResourceRef {
    ResourceRef::new(ResourceKind::Gpu, "1002:7550")
}

/// `n` days ago: `seconds` of GAME, `gpu_seconds` of them with the GPU dominant.
fn game(n: i64, seconds: u64, gpu_seconds: u64) -> DayAggregate {
    DayAggregate {
        workload: Workload::Game,
        day: day(n),
        seconds,
        confidence_sum: 0.0,
        confidence_n: 0,
        states: vec![(State::Limited, seconds)],
        dominant: vec![(gpu(), gpu_seconds)],
        on: Vec::new(),
        tags: Vec::new(),
        overlaps: None,
    }
}

/// Six days of two hours; the GPU dominates `early` of the first three and `late` of the last three.
fn six_days(early: u64, late: u64) -> Vec<DayAggregate> {
    (0..6)
        .map(|i| game(6 - i, 7_200, if i < 3 { early } else { late }))
        .collect()
}

#[test]
fn a_share_that_grows_between_the_halves_is_rising_with_both_periods_named() {
    let t = trend(&six_days(1_440, 3_600), Workload::Game, RuleKey::GameGpu).expect("a trend");
    assert_eq!(
        t,
        format!(
            "Trend: GPU limit 20 % of gaming time from {} to {}, 50 % from {} to {}: rising.",
            day(6),
            day(4),
            day(3),
            day(1)
        )
    );
}

/// T4-50 (BC-3119): a share below 10 % was a whole percent ("2 %"); advisor.md §12.7 rule a gives it one decimal.
/// Seen failing before the fix: "GPU limit 2 % of gaming time".
#[test]
fn a_share_below_ten_percent_has_one_decimal() {
    let t = trend(&six_days(144, 180), Workload::Game, RuleKey::GameGpu).expect("a trend");
    assert!(
        t.starts_with("Trend: GPU limit 2.0 % of gaming time from ") && t.contains(", 2.5 % from "),
        "{t}"
    );
}

/// T4-50: AI.membw's trend counts what its share counts, the larger of MEM_BW ON and the offload tag per day, under
/// the item's own name. Seen failing before the fix: "memory bandwidth limit 5 % of local AI use time" for both
/// halves, steady, while the item's offload share doubled.
#[test]
fn the_ai_memory_trend_counts_the_offload_as_the_item_does() {
    let ai = |n: i64, offload: u64| DayAggregate {
        workload: Workload::Ai,
        day: day(n),
        seconds: 7_200,
        confidence_sum: 0.0,
        confidence_n: 0,
        states: vec![(State::Limited, 7_200)],
        dominant: Vec::new(),
        on: vec![(ResourceRef::new(ResourceKind::MemBw, ""), 360)],
        tags: vec![(Tag::Offload, offload)],
        overlaps: None,
    };
    let days: Vec<DayAggregate> = (0..6)
        .map(|i| ai(6 - i, if i < 3 { 1_440 } else { 3_600 }))
        .collect();
    let t = trend(&days, Workload::Ai, RuleKey::AiMemBw).expect("a trend");
    assert!(
        t.starts_with("Trend: part of the model in system memory 20 % of local AI use time from ")
            && t.contains(", 50 % from ")
            && t.ends_with("rising."),
        "{t}"
    );
}

#[test]
fn a_share_that_shrinks_is_falling_and_a_small_change_is_steady() {
    let falling = trend(&six_days(3_600, 720), Workload::Game, RuleKey::GameGpu).expect("trend");
    assert!(falling.ends_with("falling."), "{falling}");
    let steady = trend(&six_days(1_440, 1_800), Workload::Game, RuleKey::GameGpu).expect("trend");
    assert!(steady.ends_with("steady."), "{steady}");
}

#[test]
fn no_trend_is_told_from_too_few_days_or_a_thin_half() {
    let three: Vec<DayAggregate> = six_days(0, 3_600).into_iter().take(3).collect();
    assert_eq!(trend(&three, Workload::Game, RuleKey::GameGpu), None);
    // Four days, but the first half holds 20 min only.
    let thin = vec![
        game(4, 600, 0),
        game(3, 600, 0),
        game(2, 7_200, 3_600),
        game(1, 7_200, 3_600),
    ];
    assert_eq!(trend(&thin, Workload::Game, RuleKey::GameGpu), None);
    // Another workload's days do not count.
    assert_eq!(
        trend(&six_days(0, 3_600), Workload::Build, RuleKey::BuildCpu),
        None
    );
}

#[test]
fn a_rule_that_is_not_a_share_of_the_seconds_has_no_trend() {
    assert_eq!(
        trend(&six_days(0, 3_600), Workload::Game, RuleKey::CrossMemory),
        None
    );
}

#[test]
fn the_condition_follows_the_rule_state_tag_and_resource() {
    let mut days = six_days(0, 0);
    for (i, d) in days.iter_mut().enumerate() {
        let late = i >= 3;
        d.states = vec![(State::Capped, if late { 7_200 } else { 0 })];
        d.tags = vec![(Tag::VsyncQuantised, if late { 0 } else { 3_600 })];
        d.on = vec![(
            ResourceRef::new(ResourceKind::Vram, "1002:7550"),
            if late { 720 } else { 0 },
        )];
    }
    let capped = trend(&days, Workload::Game, RuleKey::GameDisplay).expect("trend");
    assert!(
        capped.contains("capped frame rate 0 %")
            && capped.contains("100 %")
            && capped.ends_with("rising.")
    );
    let vsync = trend(&days, Workload::Game, RuleKey::GameVsync).expect("trend");
    assert!(
        vsync.contains("frames held to the refresh 50 %") && vsync.ends_with("falling."),
        "{vsync}"
    );
    // T3-16 (item 387, BC-3100): without `vram_full` seconds the VRAM share is named as the summary names it.
    let vram = trend(&days, Workload::Game, RuleKey::GameVram).expect("trend");
    assert!(
        vram.contains("graphics memory under pressure 0 %")
            && vram.contains("10 %")
            && vram.ends_with("rising."),
        "{vram}"
    );
    if let Some(d) = days.last_mut() {
        d.tags.push((Tag::VramFull, 60));
    }
    let vram = trend(&days, Workload::Game, RuleKey::GameVram).expect("trend");
    assert!(vram.contains("graphics memory full 0 %"), "{vram}");
}

#[test]
fn absurd_aggregates_never_panic_or_give_a_share_above_100_percent() {
    let mut days = six_days(0, 0);
    for d in &mut days {
        d.seconds = u64::MAX;
        d.dominant = vec![(gpu(), u64::MAX), (gpu(), u64::MAX)];
    }
    let t = trend(&days, Workload::Game, RuleKey::GameGpu).expect("trend");
    assert!(t.contains("100 %") && t.ends_with("steady."), "{t}");
    // Sessions with absurd times (the whole range of a timestamp, an end before the start) are counted on at most a
    // month of days each.
    let mut huge = session(Workload::Game, 0, 0, 1);
    huge.start = Timestamp::from_micros(i64::MIN);
    huge.end = Timestamp::from_micros(i64::MAX);
    let mut reversed = session(Workload::Game, 1, 0, 1);
    reversed.end = Timestamp::from_micros(reversed.start.micros() - 1);
    let p = data_period(&days, Workload::Game, &[&huge, &reversed], u64::MAX).expect("period");
    assert!(p.value.contains("2 sessions on 32 days"), "{}", p.value);
}

/// A session of `w` `n` days ago, starting `hour` hours after the fixture's noon, `seconds` long.
fn session(w: Workload, n: i64, hour: i64, seconds: i64) -> SessionSummary {
    let start = Timestamp::from_secs(NOW - n * DAY + hour * 3600);
    SessionSummary {
        workload: w,
        start,
        end: Timestamp::from_secs(start.micros() / 1_000_000 + seconds),
        seconds: u32::try_from(seconds).unwrap_or(u32::MAX),
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
    }
}

#[test]
fn the_data_period_names_hours_sessions_days_and_the_first_and_last_day() {
    let sessions: Vec<SessionSummary> = [6, 4, 3, 1]
        .iter()
        .map(|n| session(Workload::Game, *n, 1, 10_800))
        .collect();
    let refs: Vec<&SessionSummary> = sessions.iter().collect();
    let p = data_period(&six_days(0, 0), Workload::Game, &refs, 43_200).expect("period");
    assert_eq!(
        p.value,
        format!(
            "12 h of gaming in 4 sessions on 4 days, {} to {}",
            day(6),
            day(1)
        )
    );
    assert!(data_period(&six_days(0, 0), Workload::Build, &[], 0).is_none());
}

/// LE-27 (BC-2641): 14 local AI sessions on one day, and AI-labelled seconds on seven other
/// days without a session; the period counts the days of the sessions, not every day with a labelled second.
#[test]
fn the_data_period_counts_the_days_of_the_sessions() {
    let ai_day = |n: i64, seconds: u64| DayAggregate {
        workload: Workload::Ai,
        ..game(n, seconds, 0)
    };
    let mut days: Vec<DayAggregate> = (1..8).map(|n| ai_day(n, 2)).collect();
    days.push(ai_day(15, 2_806));
    let sessions: Vec<SessionSummary> = (0..14)
        .map(|k| session(Workload::Ai, 15, k % 10, 200))
        .collect();
    let refs: Vec<&SessionSummary> = sessions.iter().collect();
    let p = data_period(&days, Workload::Ai, &refs, 2_820).expect("period");
    assert_eq!(
        p.value,
        format!(
            "47 min of local AI use in 14 sessions on 1 day, {}",
            day(15)
        )
    );
    // A session over midnight counts both days.
    let late = session(Workload::Ai, 3, 11, 7_200);
    let p = data_period(&days, Workload::Ai, &[&late], 7_200).expect("period");
    assert_eq!(
        p.value,
        format!(
            "2.0 h of local AI use in 1 session on 2 days, {} to {}",
            day(3),
            day(2)
        )
    );
    // Without a stored session, the labelled days.
    let p = data_period(&days, Workload::Ai, &[], 2_820).expect("period");
    assert!(p.value.contains("in 0 sessions on 8 days"), "{}", p.value);
}

/// The cross-workload data period names a single day once, as the workload items do (LE-27).
#[test]
fn the_cross_workload_period_of_one_day_names_the_day_once() {
    let mut items = vec![TelemetryItem {
        rule: RuleKey::CrossNvme,
        workload: None,
        phase: crate::advice::workload_rules::Phase::Advised,
        share: 0.5,
        score: 0.5,
        confidence: crate::label::ConfidenceClass::Medium,
        summary: String::new(),
        evidence: Vec::new(),
        missing: Vec::new(),
        actions: Vec::new(),
        purchase: None,
        ceiling: None,
        sources: Vec::new(),
        after: Vec::new(),
        notes: Vec::new(),
        title: None,
    }];
    annotate_cross(&mut items, &[game(2, 7_200, 0)]);
    let period = items[0].evidence.last().expect("the data period");
    assert_eq!(period.value, format!("2.0 h of use on 1 day, {}", day(2)));
}

fn peak(workload: Workload, image: &str, gib: u64, sessions: u32) -> VramPeak {
    VramPeak {
        workload,
        image: image.to_owned(),
        peak_bytes: gib << 30,
        sessions,
    }
}

#[test]
fn vram_peaks_list_the_highest_main_processes_of_the_workload_first() {
    let history = StoredHistory {
        vram_peaks: vec![
            peak(Workload::Game, "small.exe", 6, 1),
            peak(Workload::Ai, "ollama.exe", 22, 5),
            peak(Workload::Game, "big.exe", 14, 3),
            peak(Workload::Game, "zero.exe", 0, 1),
        ],
        x3d: None,
        game_listed: None,
    };
    let e = vram_peaks(&history, Workload::Game).expect("a line");
    // LE-08: the card's peak with every program's memory, by the sessions' game (GAME-TARGET, 274), never that
    // program's own.
    assert_eq!(
        e.value,
        "peak dedicated VRAM of the graphics card (all programs) during the sessions, by their game: \
         big.exe 14.0 GiB in 3 sessions; small.exe 6.0 GiB in 1 session"
    );
    assert!(vram_peaks(&history, Workload::Build).is_none());
}

#[test]
fn an_ai_line_gives_the_inference_process_own_memory() {
    let history = StoredHistory {
        vram_peaks: vec![
            peak(Workload::Ai, "ollama.exe", 22, 5),
            peak(Workload::Game, "big.exe", 14, 3),
        ],
        x3d: None,
        game_listed: None,
    };
    let e = vram_peaks(&history, Workload::Ai).expect("a line");
    // LE-08: the collector files an AI session under its inference process with that process's own local memory,
    // so the line never calls it the card's memory of every program.
    assert_eq!(
        e.value,
        "peak dedicated VRAM of the AI process during the sessions (its own memory): ollama.exe 22.0 GiB in 5 sessions"
    );
    assert_eq!(
        e.source,
        crate::advice::Source::Telemetry("gpu.proc.first.local".to_owned())
    );
}

/// The VRAM line and the data period forms (one day, a range, no stored session) pass the wording check
/// (advisor.md §12.7); the VRAM line is evidence that `user_texts` does not cover.
#[test]
fn the_history_texts_pass_the_wording_check() {
    let history = StoredHistory {
        vram_peaks: vec![
            peak(Workload::Ai, "llama-server.exe", 14, 2),
            peak(Workload::Game, "game.exe", 10, 3),
        ],
        x3d: None,
        game_listed: None,
    };
    let one = session(Workload::Ai, 2, 0, 600);
    let late = session(Workload::Ai, 3, 11, 7_200);
    let days = six_days(0, 0);
    let texts = [
        vram_peaks(&history, Workload::Ai).expect("a line").value,
        // N4-DSR-G-01: the GAME text is a separate text since LE-08 and needs its own check.
        vram_peaks(&history, Workload::Game).expect("a line").value,
        data_period(&days, Workload::Ai, &[&one], 600)
            .expect("one day")
            .value,
        data_period(&days, Workload::Ai, &[&late], 7_200)
            .expect("a range")
            .value,
        data_period(&days, Workload::Game, &[], 43_200)
            .expect("labelled days")
            .value,
    ];
    let problems: Vec<(String, Vec<String>)> = texts
        .iter()
        .map(|t| (t.clone(), crate::advice::words::problems(t)))
        .filter(|(_, p)| !p.is_empty())
        .collect();
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn vram_peaks_are_bounded_and_their_names_sanitised() {
    let mut vram_peaks_in = Vec::new();
    for i in 0..8u64 {
        vram_peaks_in.push(peak(Workload::Game, &format!("g{i}.exe"), 1 + i, 1));
    }
    vram_peaks_in.push(peak(Workload::Ai, "evil\u{202e}\nname.exe", 30, 1));
    let history = StoredHistory {
        vram_peaks: vram_peaks_in,
        x3d: None,
        game_listed: None,
    };
    let game = vram_peaks(&history, Workload::Game).expect("a line").value;
    assert_eq!(game.matches(" GiB in ").count(), VRAM_IMAGES_SHOWN);
    assert!(game.ends_with("; 3 more"), "{game}");
    let ai = vram_peaks(&history, Workload::Ai).expect("a line").value;
    assert!(!ai.contains('\n') && !ai.contains('\u{202e}'), "{ai:?}");
}

fn h_day(n: i64, median: f64, seconds: u64) -> HeadroomDay {
    HeadroomDay {
        workload: Workload::Game,
        day: day(n),
        median,
        seconds,
    }
}

#[test]
fn a_headroom_that_grows_between_the_halves_is_rising_with_both_periods_named() {
    let days = [
        h_day(4, 0.2, 3_600),
        h_day(3, 0.25, 3_600),
        h_day(2, 0.4, 3_600),
        h_day(1, 0.5, 3_600),
    ];
    let t = headroom_trend(&days, Workload::Game).expect("a trend");
    assert_eq!(
        t,
        format!(
            "Trend of how much of each frame the busier of the graphics card and the processor was idle while the \
             frame rate was capped: 25 % from {} to {}, 50 % from {} to {} (daily medians): rising.",
            day(4),
            day(3),
            day(2),
            day(1)
        )
    );
}

#[test]
fn a_small_headroom_change_is_steady() {
    let days = [
        h_day(4, 0.3, 3_600),
        h_day(3, 0.3, 3_600),
        h_day(2, 0.35, 3_600),
        h_day(1, 0.35, 3_600),
    ];
    let t = headroom_trend(&days, Workload::Game).expect("a trend");
    assert!(t.ends_with("steady."), "{t}");
}

#[test]
fn a_headroom_trend_needs_four_days_and_an_hour_in_each_half() {
    let three = [
        h_day(3, 0.2, 7_200),
        h_day(2, 0.4, 7_200),
        h_day(1, 0.6, 7_200),
    ];
    assert_eq!(headroom_trend(&three, Workload::Game), None);
    let thin = [
        h_day(4, 0.2, 100),
        h_day(3, 0.2, 100),
        h_day(2, 0.6, 7_200),
        h_day(1, 0.6, 7_200),
    ];
    assert_eq!(headroom_trend(&thin, Workload::Game), None);
}

#[test]
fn non_finite_and_other_workload_headroom_days_are_left_out() {
    let mut days = vec![
        h_day(4, f64::NAN, 3_600),
        h_day(3, 0.2, 3_600),
        h_day(2, 0.6, 3_600),
    ];
    days.push(HeadroomDay {
        workload: Workload::Vr,
        ..h_day(1, 0.6, 3_600)
    });
    assert_eq!(headroom_trend(&days, Workload::Game), None);
}

/// Six days of two hours of `w`, each set by `set` (the day, whether it is in the later half).
fn six_days_of(w: Workload, set: impl Fn(&mut DayAggregate, bool)) -> Vec<DayAggregate> {
    (0..6)
        .map(|i| {
            let mut d = DayAggregate {
                workload: w,
                dominant: Vec::new(),
                ..game(6 - i, 7_200, 0)
            };
            set(&mut d, i >= 3);
            d
        })
        .collect()
}

/// The VR encoder, AI and RENDER rules have the trend of their own condition.
#[test]
fn the_vr_ai_and_render_rules_trend_their_own_condition() {
    let held = |late: bool| if late { 3_600 } else { 0 };
    let encoder = six_days_of(Workload::Vr, |d, late| {
        d.tags = vec![(Tag::EncoderBound, held(late))]
    });
    let vram = |w| {
        six_days_of(w, |d, late| {
            d.on = vec![(
                ResourceRef::new(ResourceKind::Vram, "1002:7550"),
                held(late),
            )];
        })
    };
    let dominant = |k| {
        six_days_of(Workload::Render, move |d, late| {
            d.dominant = vec![(ResourceRef::new(k, "x"), held(late))];
        })
    };
    for (days, w, rule, name) in [
        (
            encoder,
            Workload::Vr,
            RuleKey::VrEncoder,
            "video encoder limit 0 %",
        ),
        (
            vram(Workload::Ai),
            Workload::Ai,
            RuleKey::AiVram,
            "graphics memory under pressure 0 %",
        ),
        (
            dominant(ResourceKind::CpuAll),
            Workload::Render,
            RuleKey::RenderCpu,
            "all-core limit 0 %",
        ),
        (
            dominant(ResourceKind::Gpu),
            Workload::Render,
            RuleKey::RenderGpu,
            "GPU limit 0 %",
        ),
        (
            vram(Workload::Render),
            Workload::Render,
            RuleKey::RenderVram,
            "graphics memory under pressure 0 %",
        ),
    ] {
        let t = trend(&days, w, rule).unwrap_or_default();
        assert!(t.contains(name) && t.ends_with("rising."), "{rule:?}: {t}");
    }
}

/// The hard-disk condition counts a hard disk only; a day without seconds of the workload is no day of the trend;
/// halves of exactly one hour are enough.
#[test]
fn the_trend_counts_hard_disks_days_with_seconds_and_halves_of_an_hour() {
    let nvme = six_days_of(Workload::Game, |d, late| {
        d.dominant = vec![(
            ResourceRef::disk("nvme", Some(Media::Nvme)),
            if late { 3_600 } else { 0 },
        )];
    });
    let t = trend(&nvme, Workload::Game, RuleKey::GameDisk).unwrap_or_default();
    assert!(
        t.contains("hard disk limit 0 %") && t.ends_with("steady."),
        "{t}"
    );
    let mut with_empty = six_days(1_440, 3_600);
    with_empty.insert(0, game(9, 0, 0));
    assert_eq!(
        trend(&with_empty, Workload::Game, RuleKey::GameGpu),
        trend(&six_days(1_440, 3_600), Workload::Game, RuleKey::GameGpu)
    );
    let hour: Vec<DayAggregate> = (0..4).map(|i| game(4 - i, 1_800, 900)).collect();
    assert!(trend(&hour, Workload::Game, RuleKey::GameGpu).is_some());
}

/// Four days of the headroom, two a half, the halves holding `early` and `late` seconds (split over their two days).
fn headroom_halves(early: u64, late: u64) -> Vec<HeadroomDay> {
    vec![
        h_day(4, 0.2, early / 2),
        h_day(3, 0.2, early - early / 2),
        h_day(2, 0.6, late / 2),
        h_day(1, 0.6, late - late / 2),
    ]
}

/// A half of exactly one hour is enough for the headroom trend, a second less is not, on either side; a day without
/// seconds is no day of it.
#[test]
fn the_headroom_trend_needs_an_hour_in_each_half_and_days_with_seconds() {
    let t = headroom_trend(&headroom_halves(3_600, 3_600), Workload::Game);
    assert!(t.as_ref().is_some_and(|t| t.ends_with("rising.")), "{t:?}");
    assert_eq!(
        headroom_trend(&headroom_halves(3_599, 3_600), Workload::Game),
        None
    );
    assert_eq!(
        headroom_trend(&headroom_halves(3_600, 3_599), Workload::Game),
        None
    );
    let mut empty_day = vec![
        h_day(4, 0.2, 7_200),
        h_day(3, 0.4, 7_200),
        h_day(2, 0.6, 7_200),
    ];
    empty_day.push(h_day(1, 0.6, 0));
    assert_eq!(headroom_trend(&empty_day, Workload::Game), None);
}

/// A day without seconds is no day of the data period.
#[test]
fn the_data_period_of_a_cross_item_counts_days_with_seconds() {
    let mut items = vec![TelemetryItem {
        rule: RuleKey::CrossNvme,
        workload: None,
        phase: crate::advice::workload_rules::Phase::Advised,
        share: 0.5,
        score: 0.5,
        confidence: crate::label::ConfidenceClass::Medium,
        summary: String::new(),
        evidence: Vec::new(),
        missing: Vec::new(),
        actions: Vec::new(),
        purchase: None,
        ceiling: None,
        sources: Vec::new(),
        after: Vec::new(),
        notes: Vec::new(),
        title: None,
    }];
    annotate_cross(&mut items, &[game(3, 7_200, 0), game(2, 0, 0)]);
    let period = items[0].evidence.last().expect("the data period");
    assert_eq!(period.value, format!("2.0 h of use on 1 day, {}", day(3)));
}
