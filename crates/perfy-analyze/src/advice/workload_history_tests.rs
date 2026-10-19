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
    let vram = trend(&days, Workload::Game, RuleKey::GameVram).expect("trend");
    assert!(
        vram.contains("graphics memory full 0 %")
            && vram.contains("10 %")
            && vram.ends_with("rising."),
        "{vram}"
    );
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
    let p = data_period(&days, Workload::Game, usize::MAX, u64::MAX).expect("period");
    assert!(p.value.contains("sessions"), "{}", p.value);
}

#[test]
fn the_data_period_names_hours_sessions_days_and_the_first_and_last_day() {
    let p = data_period(&six_days(0, 0), Workload::Game, 4, 43_200).expect("period");
    assert_eq!(
        p.value,
        format!(
            "12 h of gaming in 4 sessions on 6 days, {} to {}",
            day(6),
            day(1)
        )
    );
    assert!(data_period(&six_days(0, 0), Workload::Build, 0, 0).is_none());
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
    assert_eq!(
        e.value,
        "peak dedicated VRAM by main process: big.exe 14.0 GiB in 3 sessions; small.exe 6.0 GiB in 1 session"
    );
    assert!(vram_peaks(&history, Workload::Build).is_none());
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
            "Trend of the GPU's idle share of each frame while the frame rate was capped: 25 % from {} to {}, 50 % \
             from {} to {} (daily medians): rising.",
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
