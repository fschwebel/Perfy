// Test fixtures use small constants, far from overflow, and index lists whose length they assert.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::words;
use crate::advice::{CpuTelemetry, Inputs, PlatformFacts, evaluate_with};
use perfy_model::inventory::{Item as InvItem, Snapshot};

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;

fn snap(pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot")
}

fn reading(value: f64) -> Option<PowerReading> {
    Some(PowerReading {
        at: Timestamp::from_secs(NOW - 60),
        value,
    })
}

/// The power readings: Energy saver, the effective mode code and the power source (`None`: no battery series).
fn power(saver: f64, mode: f64, ac: Option<f64>) -> Telemetry {
    Telemetry {
        power_state: Some(PowerState {
            saver: reading(saver),
            mode: reading(mode),
            ac: ac.and_then(reading),
            battery: ac.is_some(),
        }),
        ..Telemetry::default()
    }
}

fn desktop(plan: &str) -> Snapshot {
    snap(&[("power.plan", plan), ("system.chassis", "desktop")])
}

fn eval(inv: &Snapshot, t: &Telemetry) -> Item {
    d18(Inv(Some(inv)), t, &[])
}

fn plain(item: &Item) {
    for t in item.user_texts() {
        assert_eq!(words::problems(t), Vec::<String>::new(), "{t}");
    }
}

#[test]
fn nothing_recorded_gives_insufficient_evidence() {
    let item = eval(&snap(&[]), &Telemetry::default());
    assert_eq!(item.state, State::InsufficientEvidence);
    assert_eq!(
        item.missing,
        [
            "inventory power.plan",
            "telemetry power.effective_mode and power.saver of the last 24 h"
        ]
    );
}

#[test]
fn balanced_settings_need_nothing() {
    let item = eval(&desktop("Balanced"), &power(0.0, 2.0, None));
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.summary,
        "The Balanced plan is active, the power mode is Balanced and Energy saver is off: nothing to change."
    );
    assert_eq!(item.confidence, Some(ConfidenceClass::High));
    plain(&item);
}

/// G-07: Energy saver on a PC without a battery is advised (Info) with its step and Microsoft's reason; followed, the
/// item passes.
#[test]
fn energy_saver_on_a_desktop_is_advised_and_clears_once_off() {
    let item = eval(&desktop("Balanced"), &power(1.0, 0.0, None));
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Info)
    );
    assert_eq!(
        item.summary,
        "Energy saver is on: Microsoft describes it as balancing performance against energy use, and while it is on \
         Windows lowers the screen brightness by 30 % and does not let the power mode be changed."
    );
    assert_eq!(item.actions, [SAVER_STEP]);
    plain(&item);
    let after = eval(&desktop("Balanced"), &power(0.0, 2.0, None));
    assert_eq!(after.state, State::Ok);
}

/// The Best power efficiency mode while plugged in, and the Power saver plan, are advised with D13's step texts; with
/// the Power saver plan the mode is not offered, so only the plan's step is given.
#[test]
fn the_efficiency_mode_and_the_power_saver_plan_are_advised_on_any_pc() {
    let laptop = snap(&[("power.plan", "Balanced"), ("system.chassis", "laptop")]);
    let item = eval(&laptop, &power(0.0, 1.0, Some(1.0)));
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Info)
    );
    assert!(
        item.summary.starts_with(
            "The power mode is Best power efficiency while the laptop is plugged in: Microsoft describes this mode"
        ),
        "{}",
        item.summary
    );
    assert_eq!(item.actions, [POWER_MODE_STEP]);
    plain(&item);
    let saver_plan = eval(&desktop("Power saver"), &power(0.0, 1.0, None));
    assert_eq!(saver_plan.actions, [BALANCED_PLAN_STEP]);
    assert!(
        saver_plan
            .summary
            .starts_with("The Power saver plan is active: Windows describes this plan"),
        "{}",
        saver_plan.summary
    );
    plain(&saver_plan);
}

/// On battery the settings save the battery as designed (information, as D13 says for a laptop); a laptop whose power
/// source was not read gives insufficient evidence and names it.
#[test]
fn on_battery_the_settings_are_information_and_an_unknown_source_is_named() {
    let laptop = snap(&[("power.plan", "Power saver"), ("system.chassis", "laptop")]);
    let item = eval(&laptop, &power(1.0, 0.0, Some(0.0)));
    assert_eq!(item.state, State::Ok);
    assert!(item.actions.is_empty());
    assert_eq!(
        item.summary,
        "At the latest reading this laptop ran on battery, where these settings save the battery as designed: the \
         Power saver plan is active and Energy saver is on. Nothing to change on battery."
    );
    plain(&item);
    let unknown = eval(&laptop, &power(1.0, 0.0, None));
    assert_eq!(unknown.state, State::InsufficientEvidence);
    assert!(
        unknown
            .missing
            .contains(&"telemetry power.ac (whether the laptop was plugged in)".to_owned()),
        "{:?}",
        unknown.missing
    );
}

/// One item, no step repeated: where D13 (or D5) gives the plan step, D18 names the finding and the item that gives
/// its step; with no step of its own it is information, so that it is not counted twice.
#[test]
fn a_step_another_item_gives_is_not_repeated() {
    let mut d13 = Item::new(RuleId::D13, Check::DayZero, State::Advised, "");
    d13.actions.push(BALANCED_PLAN_STEP.to_owned());
    let t = power(0.0, 2.0, None);
    let item = d18(Inv(Some(&desktop("Power saver"))), &t, &[d13.clone()]);
    assert_eq!(item.state, State::Ok);
    assert!(item.actions.is_empty());
    assert_eq!(
        item.notes,
        ["Hybrid processor setup gives the step for the power plan."]
    );
    // With Energy saver on as well, its own step stays.
    let both = d18(
        Inv(Some(&desktop("Power saver"))),
        &power(1.0, 0.0, None),
        &[d13],
    );
    assert_eq!(both.state, State::Advised);
    assert_eq!(both.actions, [SAVER_STEP]);
    // D13 shown as information (no game ran) gives no step: D18 gives it.
    let info = Item::new(RuleId::D13, Check::DayZero, State::Ok, "");
    let own = d18(Inv(Some(&desktop("Power saver"))), &t, &[info]);
    assert_eq!(own.actions, [BALANCED_PLAN_STEP]);
}

/// Through `evaluate`, on a hybrid PC with the Power saver plan, the plan's step appears once among every item.
#[test]
fn on_a_hybrid_pc_the_plan_step_is_given_once() {
    let inv = snap(&[
        ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.hybrid", "yes"),
        ("game_mode", "on"),
        ("power.plan", "Power saver"),
        ("system.chassis", "desktop"),
    ]);
    let advice = evaluate_with(
        &Inputs {
            now: Timestamp::from_secs(NOW),
            inventory: Some(&inv),
            changes: &[],
            telemetry: &power(0.0, 1.0, None),
            facts: &PlatformFacts::none(),
        },
        &CpuTelemetry::default(),
    );
    let steps: usize = advice
        .items()
        .iter()
        .flat_map(|i| i.actions.iter())
        .filter(|a| a.starts_with("Select the Balanced power plan"))
        .count();
    assert_eq!(steps, 1);
    let d18 = advice.item(RuleId::D18, Check::DayZero).expect("D18");
    assert_eq!(d18.state, State::Ok);
    assert!(
        d18.summary
            .ends_with(". Confidence high: the plan is read from Windows' settings, and the power mode and Energy \
                       saver from Windows' power readings."),
        "{}",
        d18.summary
    );
}

/// AGENTS.md §15: values no power reading has (NaN, infinities, a flag of 0.5, a mode code of 7 or 2.5) count as not
/// recorded; nothing fires from them.
#[test]
fn absurd_readings_count_as_not_recorded() {
    for v in [f64::NAN, f64::INFINITY, -1.0, 0.5, 7.0, 2.5, 1e300] {
        let item = eval(&snap(&[]), &power(v, v, Some(v)));
        assert_eq!(item.state, State::InsufficientEvidence, "{v}");
        let laptop = snap(&[("power.plan", "Balanced"), ("system.chassis", "laptop")]);
        let item = eval(&laptop, &power(1.0, 1.0, Some(v)));
        assert!(!item.state.fires(), "{v}: {}", item.summary);
    }
}
