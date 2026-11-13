//! Item 241 on fakes of Perfy's OS boundary ([`ZoneOs`]): a PC without a zone, one zone, zones that appear and
//! disappear, a zone without a temperature, items PDH marks invalid, garbage values and names, duplicates, more zones
//! than read, and a collection that fails. The runtime battery (`runtime_fault_tests.rs`) runs this provider next to
//! a healthy one for panics, garbage, flapping and hangs.

#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_model::time::{QpcInstant, Timestamp};
use std::sync::{Arc, Mutex};

/// `PDH_CSTATUS_VALID_DATA`.
const VALID: u32 = 0;
/// `PDH_CSTATUS_INVALID_DATA`.
const INVALID: u32 = 0xC000_0BBA;

type Script = Arc<Mutex<Result<Vec<pdh::Sample>, perfy_win::Error>>>;

struct FakeOs(Script);

impl ZoneOs for FakeOs {
    fn read(&mut self) -> Result<Vec<pdh::Sample>, perfy_win::Error> {
        self.0.lock().unwrap().clone()
    }
}

fn item(instance: &str, tenths_kelvin: f64, status: u32) -> pdh::Sample {
    pdh::Sample {
        instance: instance.to_owned(),
        value: tenths_kelvin,
        status,
    }
}

fn provider(read: Result<Vec<pdh::Sample>, perfy_win::Error>) -> (ThermalZoneProvider, Script) {
    let script = Arc::new(Mutex::new(read));
    (
        ThermalZoneProvider::with_os(Box::new(FakeOs(script.clone()))),
        script,
    )
}

fn ctx() -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(5),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

type Entry = (String, Option<f64>, SampleFlags);

/// One tick as the runtime runs it: the error, or the entries by entity key; the provider describes itself again
/// first when it asked to.
fn tick(p: &mut ThermalZoneProvider) -> Result<Vec<Entry>, ProviderError> {
    let mut out = FrameWriter::new();
    let result = p.sample(&ctx(), &mut out);
    let _ = p.description_changed();
    let keys: Vec<String> = p
        .describe()
        .iter()
        .map(|d| d.key.entity.as_str().to_owned())
        .collect();
    result.map(|()| {
        out.entries()
            .iter()
            .map(|&(i, v, f)| (keys[i].clone(), v.map(|v| (v * 10.0).round() / 10.0), f))
            .collect()
    })
}

const THM0: &str = "chip/acpitz:\\_tz.thm0";

#[test]
fn a_pc_without_a_zone_reports_the_source_absent_and_describes_nothing() {
    let (mut p, _) = provider(Ok(Vec::new()));
    for _ in 0..3 {
        assert!(matches!(
            tick(&mut p),
            Err(ProviderError::Absent {
                reason: ReasonCode::NotPresent,
                ..
            })
        ));
        assert!(p.describe().is_empty());
    }
}

#[test]
fn a_zone_is_described_then_read_in_degrees_celsius() {
    let (mut p, script) = provider(Ok(vec![item("\\_TZ.THM0", 3542.0, VALID)]));
    assert_eq!(tick(&mut p).unwrap(), Vec::<Entry>::new());
    let d = p.describe();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].key.metric.as_str(), "board.temp.zone");
    assert_eq!(d[0].key.entity.as_str(), THM0);
    assert_eq!(d[0].unit, Unit::Celsius);
    assert_eq!(
        tick(&mut p).unwrap(),
        [(THM0.to_owned(), Some(81.1), SampleFlags::NONE)]
    );
    *script.lock().unwrap() = Ok(vec![item("\\_TZ.THM0", 3282.0, VALID)]);
    assert_eq!(
        tick(&mut p).unwrap(),
        [(THM0.to_owned(), Some(55.1), SampleFlags::NONE)]
    );
}

#[test]
fn zones_that_appear_or_disappear_are_described_again() {
    let (mut p, script) = provider(Ok(vec![item("\\_TZ.THM0", 3000.0, VALID)]));
    tick(&mut p).unwrap();
    *script.lock().unwrap() = Ok(vec![
        item("\\_TZ.THM0", 3000.0, VALID),
        item("\\_TZ.TZ01", 3100.0, VALID),
    ]);
    assert_eq!(tick(&mut p).unwrap(), Vec::<Entry>::new());
    assert_eq!(p.describe().len(), 2);
    assert_eq!(tick(&mut p).unwrap().len(), 2);
    *script.lock().unwrap() = Ok(Vec::new());
    assert!(tick(&mut p).is_err());
    assert!(p.describe().is_empty());
}

#[test]
fn a_zone_without_a_temperature_is_absent_without_a_flag_and_an_invalid_item_is_a_source_error() {
    let (mut p, _) = provider(Ok(vec![
        item("\\_TZ.A", 0.0, VALID),
        item("\\_TZ.B", -5.0, VALID),
        item("\\_TZ.C", 3000.0, INVALID),
        item("\\_TZ.D", 3010.0, VALID),
    ]));
    tick(&mut p).unwrap();
    let flags: Vec<(Option<f64>, SampleFlags)> = tick(&mut p)
        .unwrap()
        .into_iter()
        .map(|(_, v, f)| (v, f))
        .collect();
    assert_eq!(
        flags,
        [
            (None, SampleFlags::NONE),
            (None, SampleFlags::NONE),
            (None, SampleFlags::SOURCE_ERROR),
            (Some(27.9), SampleFlags::NONE),
        ]
    );
}

#[test]
fn garbage_values_never_fail_the_source() {
    let (mut p, _) = provider(Ok(vec![
        item("\\_TZ.A", f64::NAN, VALID),
        item("\\_TZ.B", f64::INFINITY, VALID),
        item("\\_TZ.C", f64::NEG_INFINITY, VALID),
        item("\\_TZ.D", f64::MAX, VALID),
    ]));
    tick(&mut p).unwrap();
    let entries = tick(&mut p).unwrap();
    assert_eq!(entries.len(), 4);
    for (_, v, f) in &entries[..3] {
        assert_eq!((*v, *f), (None, SampleFlags::IMPLAUSIBLE), "{entries:?}");
    }
    // Finite but absurd: written as read, for the catalogue's range to flag.
    assert!(entries[3].1.is_some_and(f64::is_finite), "{entries:?}");
}

#[test]
fn bad_and_duplicate_names_are_left_out_and_the_zone_count_is_capped() {
    let mut items = vec![
        item("", 3000.0, VALID),
        item("_Total", 3000.0, VALID),
        item("\\_TZ.\u{7}", 3000.0, VALID),
        item(&"x".repeat(600), 3000.0, VALID),
        item("\\_TZ.THM0", 3000.0, VALID),
        item("\\_tz.thm0", 3500.0, VALID),
    ];
    let found = zones(&items);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.as_str(), THM0);
    assert_eq!(found[0].1, Reading::Celsius(3000.0 / 10.0 - 273.15));
    items.extend((0..100).map(|i| item(&format!("\\_TZ.Z{i:03}"), 3000.0, VALID)));
    assert_eq!(zones(&items).len(), MAX_ZONES);
}

/// Review L1: above [`MAX_ZONES`], the zones kept are the first keys in key order, whatever PDH's order.
#[test]
fn the_zones_kept_above_the_cap_do_not_depend_on_pdh_order() {
    let items: Vec<pdh::Sample> = (0..40)
        .map(|i| item(&format!("\\_TZ.Z{i:02}"), 3000.0, VALID))
        .collect();
    let mut reversed = items.clone();
    reversed.reverse();
    let (a, b) = (zones(&items), zones(&reversed));
    assert_eq!(a.len(), MAX_ZONES);
    assert_eq!(a, b);
    assert_eq!(a[0].0.as_str(), "chip/acpitz:\\_tz.z00");
}

/// Review L6: a refused read makes the source Unavailable, not a Transient error at every tick.
#[test]
fn a_refused_read_makes_the_source_unavailable() {
    let (mut p, _) = provider(Err(perfy_win::Error::win32("PdhCollectQueryData", 5)));
    assert!(matches!(
        tick(&mut p),
        Err(ProviderError::Unavailable {
            reason: ReasonCode::NeedsElevation,
            ..
        })
    ));
}

#[test]
fn zones_are_in_key_order_whatever_the_order_pdh_gives() {
    let a = zones(&[
        item("\\_TZ.TZ01", 3000.0, VALID),
        item("\\_TZ.THM0", 3000.0, VALID),
    ]);
    let b = zones(&[
        item("\\_TZ.THM0", 3000.0, VALID),
        item("\\_TZ.TZ01", 3000.0, VALID),
    ]);
    assert_eq!(a, b);
}

#[test]
fn a_collection_that_fails_is_transient_and_keeps_the_described_zones() {
    let (mut p, script) = provider(Ok(vec![item("\\_TZ.THM0", 3000.0, VALID)]));
    tick(&mut p).unwrap();
    *script.lock().unwrap() = Err(perfy_win::Error::pdh("PdhCollectQueryData", 0xC000_0BBC));
    assert!(matches!(tick(&mut p), Err(ProviderError::Transient(_))));
    assert_eq!(p.describe().len(), 1);
    *script.lock().unwrap() = Ok(vec![item("\\_TZ.THM0", 3000.0, VALID)]);
    assert_eq!(tick(&mut p).unwrap().len(), 1);
}

/// On this PC: the counter is added and read; a PC without a zone (the development PC) reports the source absent,
/// one with zones describes them. Never an error.
#[test]
fn os_the_thermal_zone_counter_is_read_on_this_pc() {
    let mut p = match factory() {
        Ok(p) => p,
        Err(e) => panic!("factory: {e}"),
    };
    let mut out = FrameWriter::new();
    match p.sample(&ctx(), &mut out) {
        Ok(()) => assert!(p.description_changed()),
        Err(ProviderError::Absent {
            reason: ReasonCode::NotPresent,
            ..
        }) => assert!(p.describe().is_empty()),
        Err(e) => panic!("{e}"),
    }
}
