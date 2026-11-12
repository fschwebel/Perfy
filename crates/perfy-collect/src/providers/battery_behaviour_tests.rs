//! Item 225: the driver behaviours of [`super::fixtures`] (a Li-ion laptop, refused strings, a refused
//! `BatteryInformation` with each refusal code, every "unknown" sentinel, two batteries, a UPS beside a peripheral
//! battery, a swapped and a removed battery, an interface that cannot be opened) through the real decoders and reads,
//! the provider and the inventory facts. Each test checks one behaviour; the golden file keeps the whole output of
//! every behaviour, and the campaign gives random replies.

#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::fixtures::{self, Behaviour, Slot};
use super::*;
use crate::inventory::Facts;
use crate::inventory::battery::{battery_items, read_slots};
use perfy_model::inventory::Snapshot;
use perfy_model::time::{QpcInstant, Timestamp};

/// The power manager and the battery class of one behaviour.
struct FixtureOs(Behaviour);

impl BatteryOs for FixtureOs {
    fn status(&mut self) -> Result<SystemStatus, Error> {
        Ok(self.0.status)
    }

    fn state(&mut self) -> Result<BatteryState, Error> {
        self.0.composite()
    }

    fn statics(&mut self) -> Result<Vec<Result<Option<Info>, Error>>, Error> {
        Ok(read_infos(&self.0.slots, Slot::open))
    }
}

fn ctx() -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(5),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

/// What the provider wrote at one tick: the error, or (metric, value, flags) of each entry.
type Tick = Result<Vec<(String, Option<f64>, SampleFlags)>, ProviderError>;

fn tick(p: &mut BatteryProvider) -> Tick {
    let mut out = FrameWriter::new();
    let result = p.sample(&ctx(), &mut out);
    let names: Vec<String> = p
        .describe()
        .iter()
        .map(|d| d.key.metric.as_str().to_owned())
        .collect();
    p.description_changed();
    result.map(|()| {
        out.entries()
            .iter()
            .map(|(i, v, f)| (names[*i].clone(), *v, *f))
            .collect()
    })
}

/// The provider on `b` after two ticks (the first one describes a battery seen for the first time).
fn sampled(b: Behaviour) -> (BatteryProvider, Tick) {
    let mut p = BatteryProvider::with_os(Box::new(FixtureOs(b)));
    let _ = tick(&mut p);
    let second = tick(&mut p);
    (p, second)
}

fn value(t: &Tick, metric: &str) -> Option<(Option<f64>, SampleFlags)> {
    t.as_ref()
        .ok()?
        .iter()
        .find(|(m, _, _)| m == metric)
        .map(|(_, v, f)| (*v, *f))
}

fn metrics(t: &Tick) -> Vec<String> {
    t.as_ref()
        .map(|e| e.iter().map(|(m, _, _)| m.clone()).collect())
        .unwrap_or_default()
}

/// The inventory's battery facts of `b`: its interfaces read as `read_batteries` reads them, and the presence the
/// power manager reports.
fn facts(b: &Behaviour) -> Snapshot {
    let present = present(Some(&b.status), b.composite().ok().as_ref());
    let mut f = Facts::default();
    battery_items(&mut f, &Ok(read_slots(&b.slots, Slot::open)), present);
    f.into_snapshot(Timestamp::from_secs(0))
}

fn approx(v: Option<(Option<f64>, SampleFlags)>, expected: f64) -> bool {
    matches!(v, Some((Some(x), SampleFlags::NONE)) if (x - expected).abs() < 1e-6)
}

/// A Li-ion laptop gives every series, from the power manager and from its driver.
#[test]
fn a_li_ion_laptop_gives_every_series() {
    let (_, t) = sampled(fixtures::li_ion_laptop());
    let expected = [
        ("battery.charge", 0.8),
        ("battery.energy", 40_248.0 * 3.6),
        ("battery.rate", -12.5),
        ("battery.capacity.full", 50_310.0 * 3.6),
        ("battery.capacity.design", 57_000.0 * 3.6),
        ("battery.cycles", 412.0),
    ];
    for (metric, v) in expected {
        assert!(approx(value(&t, metric), v), "{metric}: {t:?}");
    }
}

/// Item 225 (BC-2940): a driver that refuses `BatteryInformation`, with any refusal code, costs only that
/// battery's capacities and cycles: the battery is listed with its names and the kind `unreported`, the source keeps
/// the power manager's series, and no read error is reported.
#[test]
fn a_refused_information_query_costs_only_the_capacities() {
    for code in fixtures::REFUSALS {
        let b = fixtures::information_refused(code);
        let s = facts(&b);
        assert_eq!(
            (
                s.get("battery.count"),
                s.get("battery.0.kind"),
                s.get("battery.0.name"),
                s.get("battery.error"),
                s.get("battery.source"),
            ),
            (
                Some("1"),
                Some("unreported"),
                Some("Fixture 3-cell"),
                None,
                Some("power manager"),
            ),
            "{code}"
        );
        assert!(
            s.get("battery.0.refused")
                .is_some_and(|r| r.contains(&format!("{code:08X}"))),
            "{code}: {:?}",
            s.get("battery.0.refused")
        );
        let (p, t) = sampled(fixtures::information_refused(code));
        assert_eq!(
            metrics(&t),
            [
                "power.ac",
                "battery.charge",
                "battery.energy",
                "battery.rate"
            ],
            "{code}"
        );
        assert_eq!(
            p.statics().map(|s| (s.unreported, s.errors)),
            Some((1, 0)),
            "{code}: the read is accepted, not retried every minute"
        );
    }
}

/// Refused strings cost only the names: the information, the count and the series stay.
#[test]
fn refused_names_cost_only_the_names() {
    let s = facts(&fixtures::names_refused());
    assert_eq!(
        (
            s.get("battery.count"),
            s.get("battery.0.name"),
            s.get("battery.0.maker"),
            s.get("battery.0.design"),
            s.get("battery.error"),
        ),
        (Some("1"), None, None, Some("57.0 Wh"), None)
    );
}

/// Every documented "unknown" is not available, never a value: no energy, rate, charge, capacity or cycles.
#[test]
fn unknown_sentinels_are_not_values() {
    let (_, t) = sampled(fixtures::unknown_sentinels());
    let none = Some((None, SampleFlags::NONE));
    assert_eq!(
        [
            "battery.charge",
            "battery.energy",
            "battery.rate",
            "battery.capacity.full",
            "battery.capacity.design",
            "battery.cycles",
        ]
        .map(|m| value(&t, m)),
        [none; 6]
    );
    let s = facts(&fixtures::unknown_sentinels());
    assert_eq!(
        (s.get("battery.0.design"), s.get("battery.0.maker")),
        (None, None)
    );
}

/// Two system batteries: one fact row each, the capacities summed, no single cycle count.
#[test]
fn two_batteries_give_a_row_each_and_summed_capacities() {
    let s = facts(&fixtures::two_batteries());
    assert_eq!(
        [
            s.get("battery.count"),
            s.get("battery.0.design"),
            s.get("battery.1.design"),
            s.get("battery.1.name"),
        ],
        [
            Some("2"),
            Some("24.1 Wh"),
            Some("72.0 Wh"),
            Some("Fixture removable")
        ]
    );
    let (_, t) = sampled(fixtures::two_batteries());
    assert!(approx(
        value(&t, "battery.capacity.full"),
        (21_300.0 + 63_800.0) * 3.6
    ));
    assert!(!metrics(&t).contains(&"battery.cycles".to_owned()));
    assert!(approx(value(&t, "battery.rate"), 30.0));
}

/// A UPS is labelled `ups`; a peripheral's HID battery (no `BATTERY_SYSTEM_BATTERY`) is neither counted nor listed.
#[test]
fn a_ups_is_labelled_and_a_peripheral_battery_skipped() {
    let s = facts(&fixtures::ups_desktop());
    assert_eq!(
        (
            s.get("battery.count"),
            s.get("battery.0.kind"),
            s.get("battery.1.kind"),
        ),
        (Some("1"), Some("ups"), None)
    );
    assert!(s.items().iter().all(|i| !i.value.contains("mouse")));
}

/// A battery swapped after the open is read through its new tag on a second open.
#[test]
fn a_swapped_battery_is_read_through_its_new_tag() {
    let b = fixtures::swapped_battery();
    let s = facts(&b);
    assert_eq!(
        (s.get("battery.0.design"), b.slots[0].opens()),
        (Some("45.0 Wh"), 2)
    );
}

/// A battery removed after the open leaves an empty slot: a count of 0, no error, and the source absent.
#[test]
fn a_removed_battery_leaves_an_empty_slot() {
    let s = facts(&fixtures::removed_battery());
    assert_eq!(
        (
            s.get("battery.count"),
            s.get("battery.error"),
            s.get("battery.source")
        ),
        (Some("0"), None, None)
    );
    let (_, t) = sampled(fixtures::removed_battery());
    assert!(matches!(
        t,
        Err(ProviderError::Absent {
            reason: ReasonCode::NotPresent,
            ..
        })
    ));
}

/// An interface that cannot be opened: the power manager's series stay, and the facts say that only the power
/// manager answers, with the error.
#[test]
fn an_interface_that_cannot_be_opened_falls_back_to_the_power_manager() {
    let s = facts(&fixtures::open_refused());
    assert_eq!(
        (
            s.get("battery.count"),
            s.get("battery.source"),
            s.get("battery.error").is_some()
        ),
        (None, Some("power manager"), true)
    );
    let (_, t) = sampled(fixtures::open_refused());
    assert!(approx(value(&t, "battery.charge"), 0.8));
}

/// The provider's series and the inventory's battery facts of every behaviour (golden).
#[test]
fn every_behaviour_matches_its_golden() {
    let mut text = String::new();
    for (b, again) in fixtures::all().into_iter().zip(fixtures::all()) {
        text.push_str(&format!("## {}\n", b.name));
        let s = facts(&again);
        for i in s.items() {
            text.push_str(&format!("fact {} = {}\n", i.key, i.value));
        }
        let (p, t) = sampled(b);
        match t {
            Err(e) => text.push_str(&format!("series: {e}\n")),
            Ok(entries) => {
                for (m, v, f) in entries {
                    match v {
                        Some(v) => text.push_str(&format!("series {m} = {v}\n")),
                        None => text.push_str(&format!("series {m} = none, {f:?}\n")),
                    }
                }
            }
        }
        text.push_str(&format!("statics {:?}\n\n", p.statics()));
    }
    let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/battery-behaviours.txt");
    perfy_testkit::golden::assert_text(&golden, &text);
}

/// A random reply for one query: valid bytes, bytes of a random length, or a random error code.
fn reply(rng: &mut perfy_testkit::rng::Rng, valid: Vec<u8>) -> fixtures::Reply {
    match rng.below(4) {
        0 => Ok(valid),
        1 => {
            let n = rng.below(300) as usize;
            Ok(rng.bytes(n))
        }
        2 => Err(fixtures::REFUSALS[rng.below(5) as usize]),
        _ => Err(rng.below(2_000) as u32),
    }
}

/// AGENTS.md section 15: any driver replies (tags, errors, sizes and bytes, a composite state of random bytes) never
/// panic the reads, the provider or the facts, and while the power manager answers the provider never reports a read
/// error of the battery driver as its own: it samples or reports the battery absent.
#[test]
fn random_driver_replies_never_fail_the_source() {
    perfy_testkit::prop::check("battery-behaviours-random", 3_000, |rng, _| {
        let slots = (0..rng.below(4))
            .map(|_| {
                let tags: Vec<Result<u32, u32>> = (0..1 + rng.below(3))
                    .map(|_| {
                        if rng.chance(0.7) {
                            Ok(rng.below(4) as u32)
                        } else {
                            Err([
                                fixtures::NO_SUCH_DEVICE,
                                fixtures::ACCESS_DENIED,
                                fixtures::FILE_NOT_FOUND,
                                fixtures::INVALID_FUNCTION,
                            ][rng.below(4) as usize])
                        }
                    })
                    .collect();
                let caps = [
                    0,
                    fixtures::SYSTEM_BATTERY,
                    fixtures::SYSTEM_BATTERY | fixtures::IS_SHORT_TERM,
                ][rng.below(3) as usize];
                let valid = fixtures::information(caps, b"LION", 50_000, 45_000, 7);
                Slot::new(
                    &tags,
                    reply(rng, valid),
                    reply(rng, fixtures::wide("n")),
                    reply(rng, fixtures::wide("m")),
                )
            })
            .collect();
        let state = if rng.chance(0.5) {
            fixtures::state([false, true, false, true], 50_000, 40_000, 9_000, 3_600)
        } else {
            rng.bytes(fixtures::state([false; 4], 0, 0, 0, 0).len())
        };
        let b = Behaviour {
            name: "random",
            status: perfy_win::power::SystemStatus {
                ac_line: 0,
                battery_flag: 1,
                life_percent: 50,
                saver: 0,
            },
            state,
            slots,
        };
        let _ = facts(&b);
        let (_, t) = sampled(b);
        match t {
            Ok(_) | Err(ProviderError::Absent { .. }) => Ok(()),
            Err(e) => Err(format!("{e}")),
        }
    });
}
