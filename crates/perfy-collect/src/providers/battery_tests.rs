//! LAP-04 on fakes of Perfy's OS boundary ([`BatteryOs`]): a desktop, laptops discharging, charging and full on AC,
//! a battery that appears and disappears, two batteries, a UPS, relative units, every sentinel, garbage values, a
//! composite state or power status that fails, a static read that is refused, and the reopen after a tag error.
//! The runtime battery (`runtime_fault_tests.rs`) runs this provider next to a healthy one for panics and hangs.

#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_model::time::{QpcInstant, Timestamp};
use std::cell::Cell;
use std::sync::{Arc, Mutex};

/// `BATTERY_INFORMATION` capability bits (poclass.h, as windows-sys 0.61.2 declares them).
const SYSTEM_BATTERY: u32 = 0x8000_0000;
const CAPACITY_RELATIVE: u32 = 0x4000_0000;
const IS_SHORT_TERM: u32 = 0x2000_0000;
/// `BATTERY_UNKNOWN_RATE`.
const UNKNOWN_RATE: u32 = 0x8000_0000;

/// A scripted power manager and battery class, shared with the test so that it can change between ticks.
#[derive(Debug)]
struct Fake {
    status: Result<SystemStatus, Error>,
    state: Result<BatteryState, Error>,
    statics: Result<Vec<Result<Option<Info>, Error>>, Error>,
    static_reads: u32,
}

type Shared = Arc<Mutex<Fake>>;

struct FakeOs(Shared);

impl BatteryOs for FakeOs {
    fn status(&mut self) -> Result<SystemStatus, Error> {
        self.0.lock().unwrap().status.clone()
    }

    fn state(&mut self) -> Result<BatteryState, Error> {
        self.0.lock().unwrap().state.clone()
    }

    fn statics(&mut self) -> Result<Vec<Result<Option<Info>, Error>>, Error> {
        let mut f = self.0.lock().unwrap();
        f.static_reads += 1;
        f.statics.clone()
    }
}

fn status(ac_line: u8, battery_flag: u8, life_percent: u8) -> SystemStatus {
    SystemStatus {
        ac_line,
        battery_flag,
        life_percent,
        saver: 0,
    }
}

fn state(
    ac: bool,
    present: bool,
    charging: bool,
    discharging: bool,
    remaining: u32,
    rate: u32,
) -> BatteryState {
    BatteryState {
        ac_on_line: ac,
        present,
        charging,
        discharging,
        max_capacity: 50_000,
        remaining,
        rate,
        estimated_time: u32::MAX,
    }
}

fn info(capabilities: u32, designed: u32, full: u32, cycles: u32) -> Info {
    Info {
        capabilities,
        technology: 1,
        chemistry: *b"LION",
        designed,
        full,
        cycles,
    }
}

/// This desktop (laptop.md section 3): AC line 1, battery flag 128, 255 %; no battery present; no interface.
fn desktop() -> Shared {
    Arc::new(Mutex::new(Fake {
        status: Ok(status(1, 128, 255)),
        state: Ok(state(true, false, false, false, 0, 0)),
        statics: Ok(Vec::new()),
        static_reads: 0,
    }))
}

/// A laptop discharging at 12.5 W with 40 000 mWh left (80 %), one system battery of 56 Wh design, 50 Wh full,
/// 312 cycles.
fn laptop() -> Shared {
    Arc::new(Mutex::new(Fake {
        status: Ok(status(0, 1, 80)),
        state: Ok(state(false, true, false, true, 40_000, 12_500)),
        statics: Ok(vec![Ok(Some(info(SYSTEM_BATTERY, 56_000, 50_000, 312)))]),
        static_reads: 0,
    }))
}

fn provider(f: &Shared) -> BatteryProvider {
    BatteryProvider::with_os(Box::new(FakeOs(Arc::clone(f))))
}

fn ctx() -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(5),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

/// One tick: the error, or the entries by metric name (the described series), after letting the provider
/// describe itself again when it asks to (as the runtime does before the next tick).
fn tick(p: &mut BatteryProvider) -> Result<Vec<(String, Option<f64>, SampleFlags)>, ProviderError> {
    let mut out = FrameWriter::new();
    let result = p.sample(&ctx(), &mut out);
    let names: Vec<String> = p
        .describe()
        .iter()
        .map(|d| d.key.metric.as_str().to_owned())
        .collect();
    let entries = out
        .entries()
        .iter()
        .map(|(i, v, f)| (names[*i].clone(), *v, *f))
        .collect();
    p.description_changed();
    result.map(|()| entries)
}

/// Ticks until the description settles (a battery seen for the first time is described before the next tick).
fn settled(p: &mut BatteryProvider) -> Vec<(String, Option<f64>, SampleFlags)> {
    let first = tick(p).unwrap();
    if p.describe().is_empty() || !first.is_empty() {
        return first;
    }
    tick(p).unwrap()
}

fn value(
    entries: &[(String, Option<f64>, SampleFlags)],
    metric: &str,
) -> Option<(Option<f64>, SampleFlags)> {
    entries
        .iter()
        .find(|(m, _, _)| m == metric)
        .map(|(_, v, f)| (*v, *f))
}

fn approx(v: Option<(Option<f64>, SampleFlags)>, expected: f64) -> bool {
    matches!(v, Some((Some(x), SampleFlags::NONE)) if (x - expected).abs() < 1e-9)
}

#[test]
fn the_battery_cadence_is_the_one_the_window_waits_for() {
    assert_eq!(
        perfy_model::metrics::slow_period_us(SOURCE),
        Some(PERIOD_US)
    );
    let p = provider(&desktop());
    assert_eq!(
        p.cadence(),
        Cadence {
            period_us: PERIOD_US,
            lane: Lane::Slow
        }
    );
}

/// This desktop: no series, the source absent (`NotPresent`) at every tick, and no battery query.
#[test]
fn a_desktop_describes_nothing_and_reports_no_battery() {
    let f = desktop();
    let mut p = provider(&f);
    for _ in 0..3 {
        match tick(&mut p) {
            Err(ProviderError::Absent { reason, .. }) => assert_eq!(reason, ReasonCode::NotPresent),
            other => panic!("{other:?}"),
        }
    }
    assert!(p.describe().is_empty());
    assert_eq!(
        f.lock().unwrap().static_reads,
        0,
        "no battery IOCTL on a desktop"
    );
}

/// A laptop on battery: every series is described and written in SI units, the rate signed by the flags.
#[test]
fn a_discharging_laptop_writes_every_series() {
    let mut p = provider(&laptop());
    let e = settled(&mut p);
    assert_eq!(
        e.iter().map(|(m, _, _)| m.as_str()).collect::<Vec<_>>(),
        [
            "power.ac",
            "battery.charge",
            "battery.energy",
            "battery.rate",
            "battery.capacity.full",
            "battery.capacity.design",
            "battery.cycles"
        ]
    );
    assert!(approx(value(&e, "power.ac"), 0.0));
    assert!(approx(value(&e, "battery.charge"), 0.8));
    assert!(approx(value(&e, "battery.energy"), 144_000.0), "40 000 mWh");
    assert!(approx(value(&e, "battery.rate"), -12.5));
    assert!(approx(value(&e, "battery.capacity.full"), 180_000.0));
    assert!(approx(value(&e, "battery.capacity.design"), 201_600.0));
    assert!(approx(value(&e, "battery.cycles"), 312.0));
    for d in p.describe() {
        perfy_model::metrics::check(&d).unwrap();
        assert_eq!(d.key.entity, EntityKey::system());
    }
}

/// N4-W2C-06 regression test: a series whose catalogue description is missing (here `battery.energy`) is left out of
/// the description and of the values alike, so each later value stays in its own series: the series `describe()`
/// names `battery.rate` holds the rate (-12.5 W), not the energy (144 000 J), and the cycle count keeps its series.
#[test]
fn a_series_without_a_description_moves_no_value_into_the_next_series() {
    fn without_energy(metric: &str) -> Option<SeriesDesc> {
        if metric == "battery.energy" {
            None
        } else {
            catalogue(metric)
        }
    }
    let mut p = BatteryProvider::with_catalogue(Box::new(FakeOs(laptop())), without_energy);
    let e = settled(&mut p);
    assert_eq!(
        (
            e.iter().map(|(m, _, _)| m.as_str()).collect::<Vec<_>>(),
            approx(value(&e, "battery.rate"), -12.5),
            approx(value(&e, "battery.cycles"), 312.0)
        ),
        (
            vec![
                "power.ac",
                "battery.charge",
                "battery.rate",
                "battery.capacity.full",
                "battery.capacity.design",
                "battery.cycles"
            ],
            true,
            true
        )
    );
}

/// Charging on AC gives a positive rate; full on AC (neither flag) gives the rate as read (0).
#[test]
fn charging_and_full_on_ac_sign_the_rate_by_the_flags() {
    let f = laptop();
    let mut p = provider(&f);
    {
        let mut g = f.lock().unwrap();
        g.status = Ok(status(1, 8, 60));
        g.state = Ok(state(true, true, true, false, 30_000, 20_000));
    }
    let e = settled(&mut p);
    assert!(approx(value(&e, "power.ac"), 1.0));
    assert!(approx(value(&e, "battery.rate"), 20.0));
    {
        let mut g = f.lock().unwrap();
        g.status = Ok(status(1, 1, 100));
        g.state = Ok(state(true, true, false, false, 50_000, 0));
    }
    let e = tick(&mut p).unwrap();
    assert!(approx(value(&e, "battery.rate"), 0.0));
    assert!(approx(value(&e, "battery.charge"), 1.0));
}

/// A battery that appears is described before the next tick and its static information is read then; one that is
/// removed leaves no series and the source absent; it can come back.
#[test]
fn a_battery_that_appears_and_disappears_changes_the_description() {
    let f = desktop();
    let mut p = provider(&f);
    assert!(tick(&mut p).is_err());
    let l = laptop();
    {
        let laptop = l.lock().unwrap();
        let mut g = f.lock().unwrap();
        g.status = laptop.status.clone();
        g.state = laptop.state.clone();
        g.statics = laptop.statics.clone();
    }
    assert_eq!(
        tick(&mut p).unwrap(),
        Vec::new(),
        "the tick that sees it writes nothing"
    );
    assert_eq!(p.describe().len(), 7);
    assert_eq!(f.lock().unwrap().static_reads, 1);
    assert!(approx(value(&tick(&mut p).unwrap(), "battery.charge"), 0.8));
    {
        let mut g = f.lock().unwrap();
        g.status = Ok(status(1, 128, 255));
        g.state = Ok(state(true, false, false, false, 0, 0));
    }
    assert!(matches!(
        tick(&mut p),
        Err(ProviderError::Absent {
            reason: ReasonCode::NotPresent,
            ..
        })
    ));
    assert!(p.describe().is_empty());
    {
        let laptop = l.lock().unwrap();
        let mut g = f.lock().unwrap();
        g.status = laptop.status.clone();
        g.state = laptop.state.clone();
    }
    let e = settled(&mut p);
    assert!(approx(value(&e, "battery.cycles"), 312.0));
    assert_eq!(
        f.lock().unwrap().static_reads,
        2,
        "read again when it came back"
    );
}

/// Two system batteries: the capacities are their sums and no cycle count is described.
#[test]
fn two_batteries_sum_their_capacities_and_have_no_cycle_count() {
    let f = laptop();
    f.lock().unwrap().statics = Ok(vec![
        Ok(Some(info(SYSTEM_BATTERY, 40_000, 35_000, 100))),
        Ok(None),
        Ok(Some(info(SYSTEM_BATTERY, 24_000, 23_000, 50))),
    ]);
    let mut p = provider(&f);
    let e = settled(&mut p);
    assert!(approx(value(&e, "battery.capacity.design"), 64_000.0 * 3.6));
    assert!(approx(value(&e, "battery.capacity.full"), 58_000.0 * 3.6));
    assert_eq!(value(&e, "battery.cycles"), None);
    assert_eq!(p.statics().unwrap().system, 2);
}

/// A UPS (short-term) gives the same series; a battery that is not a system battery is not counted.
#[test]
fn a_ups_is_a_system_battery_of_its_own_kind() {
    let f = laptop();
    f.lock().unwrap().statics = Ok(vec![
        Ok(Some(info(
            SYSTEM_BATTERY | IS_SHORT_TERM,
            90_000,
            90_000,
            0,
        ))),
        Ok(Some(info(0, 1_000, 1_000, 3))),
    ]);
    let mut p = provider(&f);
    let e = settled(&mut p);
    let s = p.statics().copied().unwrap();
    assert!(s.ups && s.system == 1);
    assert!(approx(value(&e, "battery.capacity.design"), 324_000.0));
    assert_eq!(
        value(&e, "battery.cycles"),
        Some((None, SampleFlags::NONE)),
        "0 cycles: not reported"
    );
}

/// Relative units: no energy, rate or capacity series; the AC line and the charge stay.
#[test]
fn relative_units_describe_no_energy_rate_or_capacity() {
    let f = laptop();
    f.lock().unwrap().statics = Ok(vec![Ok(Some(info(
        SYSTEM_BATTERY | CAPACITY_RELATIVE,
        100,
        97,
        12,
    )))]);
    let mut p = provider(&f);
    let e = settled(&mut p);
    assert_eq!(
        e.iter().map(|(m, _, _)| m.as_str()).collect::<Vec<_>>(),
        ["power.ac", "battery.charge"]
    );
}

/// The sentinels are absent without a flag; a remaining energy of 0 while a battery is present is 0 J
/// (N4-WIN-07: a drained battery), and a cycle count of 0 is not reported.
#[test]
fn sentinels_are_absent_without_a_flag_and_a_drained_battery_is_0_j() {
    let f = laptop();
    {
        let mut g = f.lock().unwrap();
        g.status = Ok(status(255, 1, 255));
        g.state = Ok(BatteryState {
            ac_on_line: true,
            ..state(true, true, false, false, u32::MAX, UNKNOWN_RATE)
        });
        g.statics = Ok(vec![Ok(Some(info(SYSTEM_BATTERY, u32::MAX, 0, 0)))]);
    }
    let mut p = provider(&f);
    let e = settled(&mut p);
    for metric in [
        "battery.charge",
        "battery.energy",
        "battery.rate",
        "battery.capacity.full",
        "battery.capacity.design",
        "battery.cycles",
    ] {
        assert_eq!(
            value(&e, metric),
            Some((None, SampleFlags::NONE)),
            "{metric}"
        );
    }
    assert!(
        approx(value(&e, "power.ac"), 1.0),
        "an AC line of 255 falls back to the composite state"
    );
    f.lock().unwrap().state = Ok(state(false, true, false, true, 0, 9_000));
    let e = tick(&mut p).unwrap();
    assert!(
        approx(value(&e, "battery.energy"), 0.0),
        "a drained battery"
    );
}

/// Garbage is written as read, so the catalogue's ranges flag it at the runtime: 180 %, a rate of +-(2^31 - 1) mW,
/// a full-charge capacity three times the design.
#[test]
fn garbage_values_are_written_as_read_for_the_ranges() {
    let f = laptop();
    {
        let mut g = f.lock().unwrap();
        g.status = Ok(status(0, 1, 180));
        g.state = Ok(state(false, true, false, true, 40_000, i32::MAX as u32));
        g.statics = Ok(vec![Ok(Some(info(SYSTEM_BATTERY, 50_000, 150_000, 3)))]);
    }
    let mut p = provider(&f);
    let e = settled(&mut p);
    assert!(approx(value(&e, "battery.charge"), 1.8));
    assert!(approx(value(&e, "battery.rate"), -2_147_483.647));
    assert!(approx(value(&e, "battery.capacity.full"), 540_000.0));
    let charge = perfy_model::metrics::plausible_range("battery.charge").unwrap();
    let rate = perfy_model::metrics::plausible_range("battery.rate").unwrap();
    assert!(!charge.contains(1.8) && !rate.contains(-2_147_483.647));
    f.lock().unwrap().state = Ok(state(true, true, true, false, 40_000, i32::MIN as u32 + 1));
    assert!(approx(
        value(&tick(&mut p).unwrap(), "battery.rate"),
        2_147_483.647
    ));
}

/// N4-WIN-06: a composite state that fails (its decoder refuses a BOOLEAN byte other than 0 or 1) leaves the energy
/// and the rate as source errors and keeps the AC line and the charge; a power status that fails keeps the
/// composite's values; both failing make the tick transient.
#[test]
fn one_failing_read_leaves_the_other_reads_values() {
    let f = laptop();
    let mut p = provider(&f);
    settled(&mut p);
    f.lock().unwrap().state = Err(Error::Malformed {
        api: "CallNtPowerInformation(SystemBatteryState)",
        what: "a BOOLEAN byte other than 0 or 1",
    });
    let e = tick(&mut p).unwrap();
    assert!(approx(value(&e, "power.ac"), 0.0));
    assert!(approx(value(&e, "battery.charge"), 0.8));
    assert_eq!(
        value(&e, "battery.energy"),
        Some((None, SampleFlags::SOURCE_ERROR))
    );
    assert_eq!(
        value(&e, "battery.rate"),
        Some((None, SampleFlags::SOURCE_ERROR))
    );
    assert!(
        approx(value(&e, "battery.cycles"), 312.0),
        "the static values stay"
    );
    {
        let mut g = f.lock().unwrap();
        g.state = laptop().lock().unwrap().state.clone();
        g.status = Err(Error::win32("GetSystemPowerStatus", 31));
    }
    let e = tick(&mut p).unwrap();
    assert!(
        approx(value(&e, "power.ac"), 0.0),
        "from the composite state"
    );
    assert_eq!(
        value(&e, "battery.charge"),
        Some((None, SampleFlags::SOURCE_ERROR))
    );
    assert!(approx(value(&e, "battery.energy"), 144_000.0));
    f.lock().unwrap().state = Err(Error::win32("CallNtPowerInformation", 87));
    assert!(matches!(tick(&mut p), Err(ProviderError::Transient(_))));
    assert_eq!(p.describe().len(), 7, "the description is kept");
}

/// The static information that cannot be read (the interface open refused for the service account, laptop.md R1)
/// keeps the power manager's values in their documented units and describes no capacity; it is tried again a
/// minute later, not at every tick, and read once it can be.
#[test]
fn a_refused_static_read_is_retried_a_minute_later() {
    let f = laptop();
    f.lock().unwrap().statics = Ok(vec![Err(Error::win32("CreateFileW", 5))]);
    let mut p = provider(&f);
    let e = settled(&mut p);
    assert_eq!(
        e.iter().map(|(m, _, _)| m.as_str()).collect::<Vec<_>>(),
        [
            "power.ac",
            "battery.charge",
            "battery.energy",
            "battery.rate"
        ]
    );
    for _ in 0..STATIC_RETRY_TICKS - 2 {
        tick(&mut p).unwrap();
    }
    assert_eq!(f.lock().unwrap().static_reads, 1);
    f.lock().unwrap().statics = laptop().lock().unwrap().statics.clone();
    tick(&mut p).unwrap();
    assert_eq!(f.lock().unwrap().static_reads, 2, "retried after a minute");
    assert!(approx(
        value(&tick(&mut p).unwrap(), "battery.cycles"),
        312.0
    ));
}

/// W2CR-F05 regression test: a listing of more interfaces than are read gives one error more after the slots read
/// ([`read_listed`]), so its static read is not accepted: the provider describes no capacity summed over part of
/// the batteries. A listing of exactly [`MAX_BATTERIES`] has no such error.
#[test]
fn a_truncated_interface_listing_is_an_incomplete_static_read() {
    let system = || Ok(Some(info(SYSTEM_BATTERY, 50_000, 45_000, 0)));
    let over = |_| {
        Err(Error::Unsupported {
            api: "battery interfaces",
            what: "a listing longer than the interfaces read",
        })
    };
    let exact = read_listed(&[(); MAX_BATTERIES], |_| system(), over);
    let longer = read_listed(&[(); MAX_BATTERIES + 1], |_| system(), over);
    assert_eq!((exact.len(), statics(&exact).errors), (MAX_BATTERIES, 0));
    assert_eq!(
        (
            longer.len(),
            statics(&longer).errors,
            statics(&longer).system
        ),
        (MAX_BATTERIES + 1, 1, MAX_BATTERIES)
    );
    let f = laptop();
    f.lock().unwrap().statics = Ok(longer);
    let mut p = provider(&f);
    let e = settled(&mut p);
    assert_eq!(
        e.iter().map(|(m, _, _)| m.as_str()).collect::<Vec<_>>(),
        [
            "power.ac",
            "battery.charge",
            "battery.energy",
            "battery.rate"
        ]
    );
    assert!(p.statics().is_none());
}

/// The static information is read again every 10 minutes, after a resume and a device change, and when the
/// composite capacity changes (another battery); not at the other ticks.
#[test]
fn the_static_read_follows_resume_device_change_the_battery_set_and_the_period() {
    let f = laptop();
    let mut p = provider(&f);
    settled(&mut p);
    let reads = || f.lock().unwrap().static_reads;
    assert_eq!(reads(), 1);
    for _ in 0..10 {
        tick(&mut p).unwrap();
    }
    assert_eq!(reads(), 1);
    p.on_event(&RuntimeEvent::Resume);
    tick(&mut p).unwrap();
    assert_eq!(reads(), 2, "after a resume");
    p.on_event(&RuntimeEvent::DeviceChange);
    tick(&mut p).unwrap();
    assert_eq!(reads(), 3, "after a device change");
    if let Ok(s) = &mut f.lock().unwrap().state {
        s.max_capacity = 74_000;
    }
    tick(&mut p).unwrap();
    assert_eq!(reads(), 4, "after the battery set changed");
    for _ in 0..STATIC_TICKS - 1 {
        tick(&mut p).unwrap();
    }
    assert_eq!(reads(), 4);
    tick(&mut p).unwrap();
    assert_eq!(reads(), 5, "10 minutes later");
}

/// One open battery of the reopen test: its information fails while its tag is stale.
struct Slot<'a> {
    stale: bool,
    queries: &'a Cell<u32>,
}

impl Slot<'_> {
    fn information(&self) -> Result<Info, Error> {
        self.queries.set(self.queries.get() + 1);
        if self.stale {
            Err(Error::win32("IOCTL_BATTERY_QUERY_INFORMATION", 433))
        } else {
            Ok(info(SYSTEM_BATTERY, 56_000, 50_000, 312))
        }
    }
}

/// N4-WIN-09: a query that fails after the open (a battery swapped since the open: its tag is stale) is tried once
/// on a new open, which reads the new tag; a second failure is the interface's error; an empty slot is no battery.
#[test]
fn a_query_that_fails_after_the_open_is_tried_once_on_a_new_open() {
    let (opens, queries) = (Cell::new(0u32), Cell::new(0u32));
    let read = read_reopening(
        || {
            opens.set(opens.get() + 1);
            Ok(Some(Slot {
                stale: opens.get() == 1,
                queries: &queries,
            }))
        },
        Slot::information,
    );
    assert_eq!(read.unwrap().map(|i| i.cycles), Some(312));
    assert_eq!((opens.get(), queries.get()), (2, 2));
    let (opens, queries) = (Cell::new(0u32), Cell::new(0u32));
    let read = read_reopening(
        || {
            opens.set(opens.get() + 1);
            Ok(Some(Slot {
                stale: true,
                queries: &queries,
            }))
        },
        Slot::information,
    );
    assert!(read.is_err());
    assert_eq!((opens.get(), queries.get()), (2, 2), "one retry only");
    let empty = read_reopening(|| Ok(None::<Slot<'_>>), Slot::information);
    assert_eq!(empty, Ok(None));
    let refused = read_reopening(
        || Err::<Option<Slot<'_>>, _>(Error::win32("CreateFileW", 5)),
        Slot::information,
    );
    assert!(refused.is_err());
}

/// Valid on any Windows 11 PC: the factory never fails, and the provider samples without panicking; on this desktop
/// (no battery) it describes nothing and reports `NotPresent`.
#[test]
fn os_the_battery_source_samples_on_this_pc() {
    let mut p = factory().unwrap();
    let mut out = FrameWriter::new();
    let first = p.sample(&ctx(), &mut out);
    if matches!(
        first,
        Err(ProviderError::Absent {
            reason: ReasonCode::NotPresent,
            ..
        })
    ) {
        assert!(p.describe().is_empty());
    }
}

/// This desktop has no system battery (machine profile `[power]`): the source is absent with NotPresent.
#[test]
fn hw_this_desktop_has_no_battery_source() {
    let mut p = factory().unwrap();
    let mut out = FrameWriter::new();
    for _ in 0..2 {
        assert!(matches!(
            p.sample(&ctx(), &mut out),
            Err(ProviderError::Absent {
                reason: ReasonCode::NotPresent,
                ..
            })
        ));
    }
    assert!(p.describe().is_empty());
}
