// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

//! The advice policies of DEC-203 (early signals), DEC-204 (designed behaviour) and DEC-205 (recurrence), rule by
//! rule: each change has its false-positive case and its positive case.

use super::*;
use perfy_model::inventory::Item as InvItem;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn day(n: i64) -> Date {
    Date::of(Timestamp::from_secs(NOW - n * DAY))
}

fn gpu() -> ResourceRef {
    ResourceRef::new(ResourceKind::Gpu, "1002:7550")
}

/// A day of `w` with `seconds`, all LIMITED, confidence 0.8.
fn agg(w: Workload, n: i64, seconds: u64) -> DayAggregate {
    DayAggregate {
        workload: w,
        day: day(n),
        seconds,
        confidence_sum: 0.8 * seconds as f64,
        confidence_n: seconds,
        states: vec![(State::Limited, seconds)],
        dominant: Vec::new(),
        on: Vec::new(),
        tags: Vec::new(),
    }
}

fn session(w: Workload, n: i64, seconds: u32) -> SessionSummary {
    let start = Timestamp::from_secs(NOW - n * DAY);
    SessionSummary {
        workload: w,
        start,
        end: Timestamp::from_secs(NOW - n * DAY + i64::from(seconds)),
        seconds,
        limiters: Vec::new(),
        peaks: vec![(gpu(), 0.9)],
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
    }
}

fn telemetry(days: Vec<DayAggregate>, sessions: Vec<SessionSummary>) -> WorkloadTelemetry {
    WorkloadTelemetry {
        days,
        sessions,
        versions: vec![1],
        ..WorkloadTelemetry::empty(
            Timestamp::from_secs(NOW - 30 * DAY),
            Timestamp::from_secs(NOW),
        )
    }
}

fn inventory(items: &[(&str, &str)]) -> Snapshot {
    let items = items
        .iter()
        .map(|(k, v)| InvItem::new(k, v).unwrap())
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).unwrap()
}

fn run_with(t: &WorkloadTelemetry, inv: Option<&Snapshot>) -> WorkloadAdvice {
    evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0: None,
        inventory: inv,
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    })
}

fn run(t: &WorkloadTelemetry) -> WorkloadAdvice {
    run_with(t, None)
}

fn find(a: &WorkloadAdvice, rule: RuleKey) -> Option<&TelemetryItem> {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
        .find(|i| i.rule == rule)
}

/// GAME on the days `days` (days ago), 3600 s each with one session, the GPU dominant in `gpu_share` of each.
fn games_on(days: &[i64], gpu_share: f64) -> WorkloadTelemetry {
    let mut out = Vec::new();
    let mut sessions = Vec::new();
    for &d in days {
        let mut a = agg(Workload::Game, d, 3600);
        a.dominant.push((gpu(), (3600.0 * gpu_share) as u64));
        out.push(a);
        sessions.push(session(Workload::Game, d, 3600));
    }
    telemetry(out, sessions)
}

// --- DEC-203: early signals ---------------------------------------------------------------------------------

/// AR-03: an early signal was scored with the raw label confidence (0.622 above an advised item); it is scored with
/// the Low class, so the same finding scores less below the minimum than with it.
#[test]
fn an_early_signal_is_scored_as_a_low_item() {
    let early = run(&games_on(&[0, 1], 0.8));
    let advised = run(&games_on(&[0, 1, 2], 0.8));
    let e = find(&early, RuleKey::GameGpu).expect("early signal");
    let m = find(&advised, RuleKey::GameGpu).expect("advised item");
    assert_eq!((e.phase, m.phase), (Phase::EarlySignal, Phase::Advised));
    // share 0.8, severity 0.9 (the sessions' peak), confidence 0.8 capped at 0.49, free (cost 0).
    assert!(
        (e.score - 0.8 * 0.9 * LOW_SCORE_CAP).abs() < 1e-9,
        "{}",
        e.score
    );
    assert!((m.score - 0.8 * 0.9 * 0.8).abs() < 1e-9, "{}", m.score);
}

/// AR-03: every early signal states the dates of its data.
#[test]
fn an_early_signal_states_the_dates_of_its_data() {
    let a = run(&games_on(&[0, 1], 0.8));
    let e = find(&a, RuleKey::GameGpu).expect("early signal");
    let note = e
        .notes
        .iter()
        .find(|n| n.starts_with("Early signal from"))
        .expect("early-signal note");
    assert!(
        note.contains(&format!("{} to {}", day(1), day(0))),
        "{note}"
    );
    assert!(
        note.contains("evidence minimum (≥ 3 sessions and ≥ 3 h"),
        "{note}"
    );
    assert_eq!(a.wording_problems(), Vec::<String>::new());
}

/// AR-03: AI items on the development PC rested on 48 min 26 days old. A workload whose last session ended more than
/// 14 days ago gives information only, with the date it was last seen.
#[test]
fn a_workload_last_seen_over_two_weeks_ago_gives_information_only() {
    let a = run(&games_on(&[15, 16, 17], 0.8));
    let i = find(&a, RuleKey::GameGpu).expect("item");
    assert_eq!(
        (
            i.phase,
            i.confidence,
            i.purchase.is_none(),
            i.actions.is_empty()
        ),
        (Phase::Ok, ConfidenceClass::Low, true, true),
        "{i:?}"
    );
    assert!(
        i.notes
            .iter()
            .any(|n| n.starts_with(&format!("Last seen on {}", day(15)))),
        "{:?}",
        i.notes
    );
    assert!(!i.summary.contains("too little data"), "{}", i.summary);
    // 14 days ago is still recent.
    let recent = run(&games_on(&[14, 15, 16], 0.8));
    let r = find(&recent, RuleKey::GameGpu).expect("item");
    assert_eq!(r.phase, Phase::Advised, "{r:?}");
}

/// AR-03: one early-signal policy: an information item stays information with weaker evidence (confidence Low),
/// never an early signal, which would make it more prominent.
#[test]
fn an_information_item_never_becomes_an_early_signal() {
    let mut t = games_on(&[0, 1], 0.6);
    for d in &mut t.days {
        d.tags.push((Tag::Power, 2000));
    }
    let inv = inventory(&[
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.kind", "discrete"),
    ]);
    let a = run_with(&t, Some(&inv));
    let i = find(&a, RuleKey::GameGpuPower).expect("information item");
    assert_eq!(
        (i.phase, i.confidence),
        (Phase::Ok, ConfidenceClass::Low),
        "{i:?}"
    );
}
