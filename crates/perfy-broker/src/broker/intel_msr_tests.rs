//! The IntelMSR lane against a fake IntelMSR module (cpu-support.md §8.2): the fake answers `ioctl_read_msr` per
//! (logical processor of the calling thread, MSR) from a register fixture of `tests/fixtures/intel-msr/` and records
//! the logical processor of each call; the fake pinning moves that "calling thread". Nothing opens a device.

use super::*;
use crate::broker::pawnio_calls::{Bus, SmnRegister};
use crate::broker::pawnio_helper::Budget;
use perfy_model::board::intel_msr::throttle;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

/// A register fixture: the CPU and the value (or failure) of each MSR, per package or per core rank.
#[derive(Debug, Clone)]
struct Fixture {
    family: u32,
    model: u32,
    features: ThermalFeatures,
    /// Logical processors per core (2 with Hyper-Threading).
    threads: u8,
    cores: usize,
    package: BTreeMap<u32, Option<u64>>,
    /// Per-core values: `None` key is every core, `Some(rank)` one core (it wins).
    core: BTreeMap<(Option<usize>, u32), Option<u64>>,
}

fn number(s: &str) -> u64 {
    let s = s.replace('_', "");
    let s = s.strip_prefix("0x").unwrap_or(&s).to_owned();
    u64::from_str_radix(&s, 16).unwrap_or_else(|e| panic!("{s}: {e}"))
}

/// Parses a fixture: `family`, `model`, `features` (`dts`, `pln`, `ptm`), `threads`, `cores`, then
/// `pkg <msr> <value|fail>` and `core <*|rank> <msr> <value|fail>`; `#` starts a comment.
fn fixture(text: &str) -> Fixture {
    let mut f = Fixture {
        family: 6,
        model: 0xB7,
        features: ThermalFeatures::from_eax(0x51),
        threads: 2,
        cores: 8,
        package: BTreeMap::new(),
        core: BTreeMap::new(),
    };
    let value = |v: &str| (v != "fail").then(|| number(v));
    for line in text.lines() {
        let line = line.split('#').next().unwrap().trim();
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [] => {}
            ["family", v] => f.family = u32::try_from(number(v)).unwrap(),
            ["model", v] => f.model = u32::try_from(number(v)).unwrap(),
            ["threads", v] => f.threads = v.parse().unwrap(),
            ["cores", v] => f.cores = v.parse().unwrap(),
            ["features", rest @ ..] => {
                f.features = ThermalFeatures {
                    dts: rest.contains(&"dts"),
                    pln: rest.contains(&"pln"),
                    ptm: rest.contains(&"ptm"),
                }
            }
            ["pkg", m, v] => {
                f.package
                    .insert(u32::try_from(number(m)).unwrap(), value(v));
            }
            ["core", which, m, v] => {
                let rank = (*which != "*").then(|| which.parse().unwrap());
                f.core
                    .insert((rank, u32::try_from(number(m)).unwrap()), value(v));
            }
            other => panic!("fixture line {other:?}"),
        }
    }
    f
}

fn scenario(name: &str) -> Fixture {
    let text = match name {
        "idle" => include_str!("../../tests/fixtures/intel-msr/idle.txt"),
        "thermal-throttle" => include_str!("../../tests/fixtures/intel-msr/thermal-throttle.txt"),
        "pl1-sustained" => include_str!("../../tests/fixtures/intel-msr/pl1-sustained.txt"),
        "pl2-burst" => include_str!("../../tests/fixtures/intel-msr/pl2-burst.txt"),
        "prochot-vrm" => include_str!("../../tests/fixtures/intel-msr/prochot-vrm.txt"),
        "unlimited-board" => include_str!("../../tests/fixtures/intel-msr/unlimited-board.txt"),
        "no-64f" => include_str!("../../tests/fixtures/intel-msr/no-64f.txt"),
        "invalid-reading" => include_str!("../../tests/fixtures/intel-msr/invalid-reading.txt"),
        "all-ones" => include_str!("../../tests/fixtures/intel-msr/all-ones.txt"),
        "arrow-lake-tjmax-105" => {
            include_str!("../../tests/fixtures/intel-msr/arrow-lake-tjmax-105.txt")
        }
        "core-count-30" => include_str!("../../tests/fixtures/intel-msr/core-count-30.txt"),
        other => panic!("no scenario {other}"),
    };
    fixture(text)
}

impl Fixture {
    /// The first logical processor of core `rank` (P-cores first, as Windows numbers them *(likely)*).
    fn lp(&self, rank: usize) -> Lp {
        let n = rank * usize::from(self.threads);
        Lp {
            group: u16::try_from(n / 64).unwrap(),
            number: u8::try_from(n % 64).unwrap(),
        }
    }

    fn rank_of(&self, lp: Lp) -> Option<usize> {
        (0..self.cores).find(|&r| self.lp(r) == lp)
    }

    fn config(&self) -> IntelConfig {
        IntelConfig {
            family: self.family,
            model: self.model,
            features: self.features,
            cores: (0..self.cores).map(|r| self.lp(r)).collect(),
        }
    }
}

/// The fake IntelMSR module: one call at a time on the "calling thread" whose processor is `current`.
struct FakeMsr {
    fixture: Fixture,
    current: Rc<Cell<Option<Lp>>>,
    /// Every call with the processor it ran on.
    calls: Vec<(Call, Option<Lp>)>,
    /// Virtual time, advanced by slow reads.
    time: Rc<Cell<Duration>>,
    /// Core ranks whose reads take 3 ms each (6 ms per core: over [`SLOW_READ`]).
    slow: Vec<usize>,
    /// Every read fails (a module that refuses everything).
    fail_all: bool,
    /// Transient failures: (core rank or `None` for a package MSR, MSR, failures left).
    flaky: Vec<(Option<usize>, IntelMsr, u32)>,
}

impl FakeMsr {
    fn new(fixture: Fixture, current: Rc<Cell<Option<Lp>>>) -> FakeMsr {
        FakeMsr {
            fixture,
            current,
            calls: Vec::new(),
            time: Rc::new(Cell::new(Duration::ZERO)),
            slow: Vec::new(),
            fail_all: false,
            flaky: Vec::new(),
        }
    }

    fn reads_of(&self, m: IntelMsr) -> usize {
        self.calls
            .iter()
            .filter(|(c, _)| *c == Call::ReadMsr(m))
            .count()
    }
}

impl Exec for FakeMsr {
    fn call(&mut self, call: Call) -> Result<[u64; 3], CallError> {
        let lp = self.current.get();
        self.calls.push((call, lp));
        let Call::ReadMsr(m) = call else {
            panic!("{call:?} reached the IntelMSR fake");
        };
        let fail = || CallError {
            code: 0x8007_001F,
            detail: format!("{m:?}: simulated general-protection fault"),
            fatal: false,
        };
        if self.fail_all {
            return Err(fail());
        }
        let per_core = matches!(m, IntelMsr::ThermStatus | IntelMsr::PerfStatus);
        let at = per_core.then(|| lp.and_then(|lp| self.fixture.rank_of(lp)));
        if let Some(f) = self
            .flaky
            .iter_mut()
            .find(|(r, x, left)| *x == m && *left > 0 && at.is_none_or(|a| a == *r))
        {
            f.2 -= 1;
            return Err(CallError {
                code: 0x8000_000A,
                detail: format!("{m:?}: simulated transient error"),
                fatal: false,
            });
        }
        let address = m.address();
        let value = if per_core {
            let rank = lp.and_then(|lp| self.fixture.rank_of(lp));
            let rank =
                rank.unwrap_or_else(|| panic!("{m:?} on {lp:?}, not a core's first processor"));
            if self.slow.contains(&rank) {
                self.time.set(self.time.get() + Duration::from_millis(3));
            }
            self.fixture
                .core
                .get(&(Some(rank), address))
                .or_else(|| self.fixture.core.get(&(None, address)))
                .copied()
                .unwrap_or(Some(0))
        } else {
            self.fixture
                .package
                .get(&address)
                .copied()
                .unwrap_or(Some(0))
        };
        value.map(|v| [v, 0, 0]).ok_or_else(fail)
    }
}

/// The fake pinning: moves the fake module's calling thread; can refuse a pin or move the thread during a read.
struct FakePinning {
    current: Rc<Cell<Option<Lp>>>,
    pins: Rc<RefCell<Vec<Lp>>>,
    restores: Rc<Cell<u32>>,
    refuse: Vec<Lp>,
    /// Processors whose thread moves away after the first check (the second `current` differs).
    migrate: Vec<Lp>,
    checks: u32,
    /// Restores left to refuse (the thread stays on its last processor).
    fail_restores: u32,
}

impl Pinning for FakePinning {
    fn pin(&mut self, lp: Lp) -> Result<(), String> {
        self.pins.borrow_mut().push(lp);
        self.checks = 0;
        if self.refuse.contains(&lp) {
            return Err("simulated refusal".to_owned());
        }
        self.current.set(Some(lp));
        Ok(())
    }

    fn current(&mut self) -> Option<Lp> {
        self.checks += 1;
        let now = self.current.get();
        if self.checks >= 2 && now.is_some_and(|lp| self.migrate.contains(&lp)) {
            let away = Lp {
                group: 7,
                number: 63,
            };
            self.current.set(Some(away));
            return Some(away);
        }
        now
    }

    fn restore(&mut self) -> Result<(), String> {
        self.restores.set(self.restores.get() + 1);
        if self.fail_restores > 0 {
            self.fail_restores -= 1;
            return Err("SetThreadGroupAffinity failed: simulated refusal".to_owned());
        }
        self.current.set(None);
        Ok(())
    }
}

/// One lane over a fixture, with handles on the fake's records.
struct Rig {
    exec: FakeMsr,
    pinning: FakePinning,
    cpu: IntelCpu,
    budget: Budget,
    start: Instant,
    pins: Rc<RefCell<Vec<Lp>>>,
    restores: Rc<Cell<u32>>,
}

fn rig(f: Fixture) -> Rig {
    let current = Rc::new(Cell::new(None));
    let pins = Rc::new(RefCell::new(Vec::new()));
    let restores = Rc::new(Cell::new(0));
    let cpu = IntelCpu::new(&f.config());
    Rig {
        exec: FakeMsr::new(f, Rc::clone(&current)),
        pinning: FakePinning {
            current,
            pins: Rc::clone(&pins),
            restores: Rc::clone(&restores),
            refuse: Vec::new(),
            migrate: Vec::new(),
            checks: 0,
            fail_restores: 0,
        },
        cpu,
        budget: Budget::for_tests(),
        start: Instant::now(),
        pins,
        restores,
    }
}

impl Rig {
    /// One cycle at `at` seconds of virtual time.
    fn cycle(&mut self, at: f64) -> Result<Vec<BoardSample>, CallError> {
        let base = self.start + Duration::from_secs_f64(at);
        let time = Rc::clone(&self.exec.time);
        time.set(Duration::ZERO);
        let now = move || base + time.get();
        let mut s = Session::for_tests(&mut self.exec, None, &mut self.budget, base);
        read_cycle(&mut s, &mut self.pinning, &mut self.cpu, &now)
    }
}

fn group(samples: &[BoardSample], g: BoardGroup) -> Option<&BoardSample> {
    samples.iter().find(|s| s.group == g)
}

/// The package values: temperature, limit, mask, PL1, PL2, Tau.
fn package(samples: &[BoardSample]) -> [Option<f32>; 6] {
    let p = group(samples, BoardGroup::IntelPackage).unwrap();
    std::array::from_fn(|i| p.get(i))
}

fn mask(bits: u32) -> Option<f32> {
    #[allow(clippy::cast_precision_loss)]
    Some(bits as f32)
}

/// §8.2 `idle`: 0x19C readout 60 at TjMax 100 is 40 °C on every core; the package at 40 °C, no throttle bit; PL1
/// 125 W, PL2 253 W, Tau 28 s; VID 1.125 V.
#[test]
fn the_idle_scenario_gives_the_series_of_section_4_3() {
    let mut r = rig(scenario("idle"));
    let s = r.cycle(0.0).unwrap();
    assert_eq!(
        package(&s),
        [
            Some(40.0),
            Some(100.0),
            mask(0),
            Some(125.0),
            Some(253.0),
            Some(28.0)
        ]
    );
    let temps = group(&s, BoardGroup::IntelCoreTemperature).unwrap();
    assert!((0..8).all(|i| temps.get(i) == Some(40.0)), "{temps:?}");
    assert_eq!(temps.get(8), None);
    let vid = group(&s, BoardGroup::IntelCoreVoltage).unwrap();
    assert!((0..8).all(|i| vid.get(i) == Some(1.125)), "{vid:?}");
}

/// The throttle scenarios set the bits of the §4.3 table, and the readout gives the temperature.
#[test]
fn each_throttle_scenario_sets_its_bits() {
    use throttle::*;
    for (name, temp, bits) in [
        ("thermal-throttle", Some(100.0), THERMAL),
        ("pl1-sustained", Some(70.0), PL1 | POWER),
        ("pl2-burst", Some(75.0), PL2 | POWER),
        ("prochot-vrm", Some(65.0), PROCHOT),
    ] {
        let s = rig(scenario(name)).cycle(0.0).unwrap();
        let p = package(&s);
        assert_eq!((p[0], p[2]), (temp, mask(bits)), "{name}");
    }
}

/// `unlimited-board`: PL1 = PL2 = 4095.875 W, kept as read (the board sets no effective limit).
#[test]
fn an_unlimited_board_reports_the_fifteen_bit_maximum() {
    let s = rig(scenario("unlimited-board")).cycle(0.0).unwrap();
    let p = package(&s);
    assert_eq!((p[3], p[4]), (Some(4095.875), Some(4095.875)));
}

/// Item 309, ING-09: the slow MSRs' values are those of their last slow cycle. 0x610 failing after a good read
/// sends no PL1, PL2 or Tau until it reads again; 0x606 failing clears the limits too (they need its units); 0x1A2
/// held back after three failures sends no temperature limit and no package temperature while it is held back.
/// The package status, the mask and the cores keep sampling. Failed before: the earlier values were sent every
/// second (up to an hour while held back).
#[test]
fn a_slow_msr_whose_read_fails_or_is_held_back_sends_no_earlier_value() {
    let mut r = rig(scenario("idle"));
    let limits = |s: &[BoardSample]| {
        let p = package(s);
        (p[3], p[4], p[5])
    };
    assert_eq!(
        limits(&r.cycle(0.0).unwrap()),
        (Some(125.0), Some(253.0), Some(28.0))
    );
    r.exec.flaky.push((None, IntelMsr::PkgPowerLimit, 1));
    for at in 10..20 {
        let s = r.cycle(f64::from(at)).unwrap();
        assert_eq!(
            limits(&s),
            (None, None, None),
            "0x610 failed at 10 s; at {at} s"
        );
        assert_eq!(
            (package(&s)[0], package(&s)[1]),
            (Some(40.0), Some(100.0)),
            "at {at} s"
        );
        assert!(
            group(&s, BoardGroup::IntelCoreTemperature)
                .unwrap()
                .get(0)
                .is_some()
        );
    }
    assert_eq!(
        limits(&r.cycle(20.0).unwrap()),
        (Some(125.0), Some(253.0), Some(28.0)),
        "read again"
    );
    r.exec.flaky.push((None, IntelMsr::RaplPowerUnit, 1));
    assert_eq!(
        limits(&r.cycle(30.0).unwrap()),
        (None, None, None),
        "0x606 failed"
    );
    assert_eq!(
        limits(&r.cycle(40.0).unwrap()),
        (Some(125.0), Some(253.0), Some(28.0))
    );
    // 0x1A2 fails at 50, 60 and 70 s, the third failure holds it back for 60 s (until 130 s).
    r.exec.flaky.push((None, IntelMsr::TemperatureTarget, 3));
    for at in [50, 60, 70, 80, 90, 100, 110, 120, 125] {
        let s = r.cycle(f64::from(at)).unwrap();
        let p = package(&s);
        assert_eq!((p[0], p[1]), (None, None), "no TjMax read at {at} s");
        assert_eq!(p[2], mask(0), "the mask still samples at {at} s");
    }
    let p = package(&r.cycle(130.0).unwrap());
    assert_eq!(
        (p[0], p[1]),
        (Some(40.0), Some(100.0)),
        "read again after the hold-back"
    );
}

/// `no-64f` (N3B-F06): the limit-reasons read fails; after three failed reads in a row the MSR is held back for
/// 60 s, then read once again (and held back again when it still fails). The status bits still give the mask
/// and nothing else is lost (failure per MSR, AGENTS.md §15); the devices line names the MSR.
#[test]
fn a_failing_msr_is_held_back_after_three_failures_and_read_again_a_minute_later() {
    let mut r = rig(scenario("no-64f"));
    let mut sent = Vec::new();
    for at in 0..62 {
        sent.push(r.cycle(f64::from(at)).unwrap());
        let expected = if at < 2 { at + 1 } else { 3 };
        assert_eq!(
            r.exec.reads_of(IntelMsr::PerfLimitReasons),
            usize::try_from(expected).unwrap(),
            "at {at} s"
        );
    }
    for s in &sent {
        assert_eq!(package(s)[2], mask(throttle::POWER), "the 0x1B1 power bit");
        assert_eq!(package(s)[0], Some(70.0));
        assert!(
            group(s, BoardGroup::IntelCoreTemperature)
                .unwrap()
                .get(7)
                .is_some()
        );
    }
    // Held back from the third failure (2 s) until 62 s.
    r.cycle(62.0).unwrap();
    assert_eq!(r.exec.reads_of(IntelMsr::PerfLimitReasons), 4, "read again");
    r.cycle(63.0).unwrap();
    assert_eq!(
        r.exec.reads_of(IntelMsr::PerfLimitReasons),
        4,
        "held back again"
    );
    assert_eq!(r.cpu.failed_msrs(), [IntelMsr::PerfLimitReasons]);
    let f = &r.cpu.failing[&(IntelMsr::PerfLimitReasons, None)];
    assert_eq!(f.failures, 4);
    assert!(f.error.contains("general-protection"), "{}", f.error);
    let mut lane = IntelLane::new(
        Box::new(ThreadPinning::new(Win32Affinity)),
        scenario("no-64f").config(),
        true,
    );
    lane.detect();
    if let Device::Present(cpu) = &mut lane.device {
        *cpu = r.cpu.clone();
    }
    // N3F-F01: on the devices line itself, bit 6 of the mask.
    assert_eq!(lane.evidence(), " msr=8!40");
}

/// N3F-F01: the mask of the devices line has one bit per MSR, in the order of
/// `perfy_model::board::intel_msr::ADDRESSES` (bit 0 is 0x198, bit 6 is 0x64F), for a package MSR and for a per-core
/// MSR that failed on any core; nothing failing gives no mask.
#[test]
fn the_devices_line_mask_names_each_failed_msr_by_its_bit() {
    let mut cpu = IntelCpu::new(&scenario("idle").config());
    assert_eq!(cpu.problems(), 0);
    let now = Instant::now();
    for (i, address) in msr::ADDRESSES.into_iter().enumerate() {
        let m = IntelMsr::ALL
            .into_iter()
            .find(|m| m.address() == address)
            .unwrap();
        cpu.failing.clear();
        cpu.failed(m, 5, "refused".to_owned(), now);
        assert_eq!(cpu.problems(), 1 << i, "{address:#x}");
    }
    for m in IntelMsr::ALL {
        cpu.failed(m, 3, "refused".to_owned(), now);
    }
    assert_eq!(cpu.problems(), 0x7F);
}

/// N3B-F06: a transient error on one core's 0x19C leaves only that core's temperature out of that cycle; the other
/// cores keep the MSR, the same core reads it again the next second, and a package MSR that fails once is read
/// again the next second too.
#[test]
fn a_transient_failure_on_one_core_leaves_the_other_cores_and_recovers() {
    let mut r = rig(scenario("idle"));
    r.exec.flaky = vec![
        (Some(3), IntelMsr::ThermStatus, 1),
        (None, IntelMsr::PackageThermStatus, 1),
    ];
    let first = r.cycle(0.0).unwrap();
    let temps = group(&first, BoardGroup::IntelCoreTemperature).unwrap();
    for rank in 0..8 {
        assert_eq!(temps.get(rank).is_some(), rank != 3, "core {rank}");
    }
    assert_eq!(
        group(&first, BoardGroup::IntelCoreVoltage).unwrap().get(3),
        Some(1.125),
        "0x198 of the same core is read"
    );
    assert_eq!(package(&first)[0], None, "0x1B1 failed once");
    assert_eq!(
        r.cpu.failed_msrs(),
        [IntelMsr::ThermStatus, IntelMsr::PackageThermStatus]
    );
    let second = r.cycle(1.0).unwrap();
    let temps = group(&second, BoardGroup::IntelCoreTemperature).unwrap();
    assert!(
        (0..8).all(|rank| temps.get(rank) == Some(40.0)),
        "{temps:?}"
    );
    assert_eq!(package(&second)[0], Some(40.0));
    assert!(r.cpu.failing.is_empty(), "{:?}", r.cpu.failing);
    assert_eq!(r.exec.reads_of(IntelMsr::ThermStatus), 16);
}

/// N3B-F06: a per-core MSR that keeps failing on one core is held back on that core only.
#[test]
fn a_per_core_msr_failing_on_one_core_is_held_back_on_that_core_only() {
    let mut r = rig(scenario("idle"));
    r.exec.flaky = vec![(Some(5), IntelMsr::PerfStatus, u32::MAX)];
    for at in 0..10 {
        let s = r.cycle(f64::from(at)).unwrap();
        let vid = group(&s, BoardGroup::IntelCoreVoltage).unwrap();
        for rank in 0..8 {
            assert_eq!(vid.get(rank).is_some(), rank != 5, "core {rank} at {at} s");
        }
    }
    let reads_on_5 = r
        .exec
        .calls
        .iter()
        .filter(|(c, lp)| {
            *c == Call::ReadMsr(IntelMsr::PerfStatus) && *lp == Some(r.exec.fixture.lp(5))
        })
        .count();
    assert_eq!(reads_on_5, 3, "held back after three failures");
    assert_eq!(r.exec.reads_of(IntelMsr::PerfStatus), 10 * 7 + 3);
    assert_eq!(r.cpu.failing.len(), 1);
    assert!(r.cpu.failing.contains_key(&(IntelMsr::PerfStatus, Some(5))));
}

/// One cycle a second from `from` to `to` (excluded): the seconds at which `m` was read on `on` (any processor
/// when `None`), and its reads on every processor.
fn read_times(r: &mut Rig, m: IntelMsr, on: Option<Lp>, from: u32, to: u32) -> (Vec<u32>, usize) {
    let (mut times, mut all) = (Vec::new(), 0);
    for at in from..to {
        let first = r.exec.calls.len();
        r.cycle(f64::from(at)).unwrap();
        let reads: Vec<Option<Lp>> = r.exec.calls[first..]
            .iter()
            .filter(|(c, _)| *c == Call::ReadMsr(m))
            .map(|(_, lp)| *lp)
            .collect();
        all += reads.len();
        if reads.iter().any(|lp| on.is_none_or(|on| *lp == Some(on))) {
            times.push(at);
        }
    }
    (times, all)
}

/// N3F-F02 (BC-91): an MSR that keeps failing is read less and less often: three reads in a row, then after 60 s,
/// and each failed retry doubles the hold-back, up to an hour. 0x64F on a model without it is read 8 times in the
/// first hour and 9 times in two, while the package status is read every second.
#[test]
fn a_refusing_msr_is_read_eight_times_in_its_first_hour() {
    let mut r = rig(scenario("no-64f"));
    let (first, _) = read_times(&mut r, IntelMsr::PerfLimitReasons, None, 0, 3600);
    assert_eq!(first, [0, 1, 2, 62, 182, 422, 902, 1862]);
    let (second, _) = read_times(&mut r, IntelMsr::PerfLimitReasons, None, 3600, 7200);
    assert_eq!(second, [3782], "then one read an hour");
    assert_eq!(r.exec.reads_of(IntelMsr::PackageThermStatus), 7200);
    assert_eq!(
        r.cpu.failing[&(IntelMsr::PerfLimitReasons, None)].failures,
        9
    );
}

/// N3F-F02: the same schedule for a per-core MSR that keeps failing on one core; every other core reads it every
/// second.
#[test]
fn a_per_core_msr_failing_on_one_core_backs_off_on_that_core_only() {
    let mut r = rig(scenario("idle"));
    r.exec.flaky = vec![(Some(5), IntelMsr::PerfStatus, u32::MAX)];
    let core5 = r.exec.fixture.lp(5);
    let (on5, all) = read_times(&mut r, IntelMsr::PerfStatus, Some(core5), 0, 3600);
    assert_eq!(on5, [0, 1, 2, 62, 182, 422, 902, 1862]);
    assert_eq!(all, 7 * 3600 + 8, "the seven other cores every second");
}

/// N3F-F02: a read that succeeds after a hold-back clears it, so the next failures again get three reads in a row
/// and the first hold-back of 60 s, not the doubled one.
#[test]
fn a_read_that_succeeds_resets_the_hold_back() {
    let mut r = rig(scenario("idle"));
    r.exec.flaky = vec![(None, IntelMsr::PerfLimitReasons, 4)];
    let (times, _) = read_times(&mut r, IntelMsr::PerfLimitReasons, None, 0, 200);
    assert_eq!(
        times[..5],
        [0, 1, 2, 62, 182],
        "the fourth failure doubled the hold-back"
    );
    assert_eq!(
        times.len(),
        5 + (199 - 182),
        "read every second once it answers"
    );
    assert!(r.cpu.failing.is_empty());
    r.exec.flaky = vec![(None, IntelMsr::PerfLimitReasons, u32::MAX)];
    let (times, _) = read_times(&mut r, IntelMsr::PerfLimitReasons, None, 200, 400);
    assert_eq!(times, [200, 201, 202, 262, 382]);
}

/// N3F-F02: the hold-backs double from 60 s and stop at an hour, whatever the count.
#[test]
fn hold_backs_double_up_to_an_hour() {
    let secs: Vec<u64> = (0..9).map(|n| hold_back(n).as_secs()).collect();
    assert_eq!(secs, [60, 120, 240, 480, 960, 1920, 3600, 3600, 3600]);
    assert_eq!(hold_back(u8::MAX), FAIL_RETRY_MAX);
}

/// `invalid-reading`: bit 31 clear on core 2 gives no temperature for that core only; its throttle bits and VID
/// still count.
#[test]
fn an_invalid_readout_leaves_only_that_core_out() {
    let s = rig(scenario("invalid-reading")).cycle(0.0).unwrap();
    let temps = group(&s, BoardGroup::IntelCoreTemperature).unwrap();
    assert_eq!(
        (temps.get(1), temps.get(2), temps.get(3)),
        (Some(40.0), None, Some(40.0))
    );
    assert_eq!(package(&s)[2], mask(throttle::THERMAL), "core 2's bit 0");
}

/// `all-ones`: every register reads all ones: no value at all, no panic, and the helper keeps reading.
#[test]
fn all_ones_registers_give_no_value() {
    let mut r = rig(scenario("all-ones"));
    for at in [0.0, 1.0] {
        let s = r.cycle(at).unwrap();
        assert_eq!(package(&s), [None; 6]);
        for g in [
            BoardGroup::IntelCoreTemperature,
            BoardGroup::IntelCoreVoltage,
        ] {
            assert!(group(&s, g).unwrap().values.iter().all(Option::is_none));
        }
    }
}

/// `arrow-lake-tjmax-105`: model C6h, no Hyper-Threading, TjMax 105 °C: readout 60 is 45 °C.
#[test]
fn arrow_lake_counts_from_tjmax_105() {
    let mut r = rig(scenario("arrow-lake-tjmax-105"));
    let s = r.cycle(0.0).unwrap();
    assert_eq!(package(&s)[1], Some(105.0));
    let temps = group(&s, BoardGroup::IntelCoreTemperature).unwrap();
    assert!((0..24).all(|i| temps.get(i) == Some(45.0)), "{temps:?}");
    assert_eq!(
        r.pins.borrow()[1],
        Lp {
            group: 0,
            number: 1
        },
        "one processor per core"
    );
}

/// `core-count-30`: 24 cores fit the record; the six beyond are never pinned or read, and the devices line says
/// so.
#[test]
fn cores_beyond_the_record_are_not_read() {
    let f = scenario("core-count-30");
    let beyond: Vec<Lp> = (24..30).map(|r| f.lp(r)).collect();
    let mut r = rig(f);
    let s = r.cycle(0.0).unwrap();
    assert_eq!(r.cpu.cores.len(), 24);
    assert_eq!(r.cpu.beyond, 6);
    assert!(r.pins.borrow().iter().all(|lp| !beyond.contains(lp)));
    let temps = group(&s, BoardGroup::IntelCoreTemperature).unwrap();
    assert!((0..24).all(|i| temps.get(i).is_some()));
    let mut lane = IntelLane::new(
        Box::new(ThreadPinning::new(Win32Affinity)),
        scenario("core-count-30").config(),
        true,
    );
    lane.detect();
    assert_eq!(lane.evidence(), " msr=24+6");
}

/// Every per-core read ran on its core's first logical processor, each core once per cycle in rank order, and
/// the affinity was restored once per cycle.
#[test]
fn per_core_reads_run_pinned_to_their_core() {
    let f = scenario("idle");
    let mut r = rig(f.clone());
    r.cycle(0.0).unwrap();
    r.cycle(1.0).unwrap();
    for (call, lp) in &r.exec.calls {
        if let Call::ReadMsr(IntelMsr::ThermStatus | IntelMsr::PerfStatus) = call {
            assert!(
                lp.and_then(|lp| f.rank_of(lp)).is_some(),
                "{call:?} on {lp:?}"
            );
        }
    }
    let ranks: Vec<usize> = r
        .exec
        .calls
        .iter()
        .filter(|(c, _)| *c == Call::ReadMsr(IntelMsr::ThermStatus))
        .map(|(_, lp)| f.rank_of(lp.unwrap()).unwrap())
        .collect();
    assert_eq!(
        ranks,
        [(0..8).collect::<Vec<_>>(), (0..8).collect()].concat()
    );
    assert_eq!(r.restores.get(), 2);
    assert_eq!(r.cpu.discarded, 0);
}

/// A read during which the thread left its processor is discarded (that core only), and so is a core whose pin
/// was refused; both are counted.
#[test]
fn a_read_off_its_processor_is_discarded() {
    let f = scenario("idle");
    let mut r = rig(f.clone());
    r.pinning.migrate = vec![f.lp(2)];
    r.pinning.refuse = vec![f.lp(5)];
    let s = r.cycle(0.0).unwrap();
    let temps = group(&s, BoardGroup::IntelCoreTemperature).unwrap();
    let vid = group(&s, BoardGroup::IntelCoreVoltage).unwrap();
    for rank in 0..8 {
        let expected = ![2, 5].contains(&rank);
        assert_eq!(temps.get(rank).is_some(), expected, "core {rank}");
        assert_eq!(vid.get(rank).is_some(), expected, "core {rank}");
    }
    assert_eq!(r.cpu.discarded, 2);
    assert_eq!(r.restores.get(), 1);
}

/// A core whose reads exceed 5 ms in two cycles in a row is skipped for 60 s, then read again.
#[test]
fn a_slow_core_is_skipped_for_a_minute() {
    let mut r = rig(scenario("idle"));
    r.exec.slow = vec![3];
    let reads_of_3 = |r: &Rig| {
        r.exec
            .calls
            .iter()
            .filter(|(c, lp)| {
                *c == Call::ReadMsr(IntelMsr::ThermStatus) && *lp == Some(r.exec.fixture.lp(3))
            })
            .count()
    };
    r.cycle(0.0).unwrap();
    r.cycle(1.0).unwrap();
    assert_eq!(reads_of_3(&r), 2);
    // On hold from the second slow cycle (1 s) for 60 s.
    for at in 2..61 {
        let s = r.cycle(f64::from(at)).unwrap();
        let temps = group(&s, BoardGroup::IntelCoreTemperature).unwrap();
        assert_eq!(temps.get(3), None, "skipped at {at} s");
        assert_eq!(temps.get(4), Some(40.0));
    }
    assert_eq!(reads_of_3(&r), 2);
    r.cycle(61.0).unwrap();
    assert_eq!(reads_of_3(&r), 3, "read again after 60 s");
    assert_eq!(r.cpu.held_back, 1);
}

/// The target, unit and power-limit MSRs are read every 10 s; the package and cores every second.
#[test]
fn the_slow_msrs_are_read_every_ten_seconds() {
    let mut r = rig(scenario("idle"));
    for at in 0..25 {
        let s = r.cycle(f64::from(at)).unwrap();
        assert_eq!(package(&s)[3], Some(125.0), "PL1 sent every second");
    }
    assert_eq!(r.exec.reads_of(IntelMsr::TemperatureTarget), 3);
    assert_eq!(r.exec.reads_of(IntelMsr::PkgPowerLimit), 3);
    assert_eq!(r.exec.reads_of(IntelMsr::PackageThermStatus), 25);
    assert_eq!(r.exec.reads_of(IntelMsr::ThermStatus), 25 * 8);
}

/// N3B-F04 (BC-2652): a model outside the list gets the architectural thermal MSRs only (0x19C, 0x1B1), not 0x198,
/// whose VID field is model-specific: without 0x1A2 no temperature is computed, the throttle bits still are, and no
/// core-voltage group is sent.
#[test]
fn an_unlisted_model_reads_the_architectural_thermal_msrs_only() {
    let mut f = scenario("thermal-throttle");
    f.model = 0xAA;
    let mut r = rig(f);
    let s = r.cycle(0.0).unwrap();
    let read: std::collections::BTreeSet<IntelMsr> = r
        .exec
        .calls
        .iter()
        .filter_map(|(c, _)| match c {
            Call::ReadMsr(m) => Some(*m),
            _ => None,
        })
        .collect();
    assert_eq!(
        read.into_iter().collect::<Vec<_>>(),
        [IntelMsr::ThermStatus, IntelMsr::PackageThermStatus]
    );
    assert!(group(&s, BoardGroup::IntelCoreVoltage).is_none());
    let p = package(&s);
    assert_eq!((p[0], p[1], p[2]), (None, None, mask(throttle::THERMAL)));
    assert!(!r.cpu.listed);
}

/// CPUID gates: without the digital thermal sensor no 0x19C read and no core temperature group; without package
/// thermal management no 0x1B1; without power limit notification the power-limitation bits are not used.
#[test]
fn cpuid_bits_gate_the_thermal_msrs() {
    let mut f = scenario("pl1-sustained");
    f.features = ThermalFeatures {
        dts: false,
        pln: false,
        ptm: true,
    };
    let mut r = rig(f);
    let s = r.cycle(0.0).unwrap();
    assert_eq!(r.exec.reads_of(IntelMsr::ThermStatus), 0);
    assert!(group(&s, BoardGroup::IntelCoreTemperature).is_none());
    assert_eq!(
        package(&s)[2],
        mask(throttle::PL1),
        "0x64F only: no power bit without PLN"
    );
    let mut f = scenario("idle");
    f.features.ptm = false;
    let mut r = rig(f);
    let s = r.cycle(0.0).unwrap();
    assert_eq!(r.exec.reads_of(IntelMsr::PackageThermStatus), 0);
    assert_eq!(package(&s)[0], None);
    assert_eq!(
        ThermalFeatures::from_eax(0x51),
        ThermalFeatures {
            dts: true,
            pln: true,
            ptm: true
        }
    );
}

/// A fatal error (a call the session refuses) ends the cycle, and the affinity is still restored.
#[test]
fn a_fatal_error_still_restores_the_affinity() {
    let mut r = rig(scenario("idle"));
    let base = r.start;
    // A session of the PCI bus refuses MSR reads (fatal), as a session without a bus refuses SMN reads.
    let mut s = Session::for_tests(&mut r.exec, Some(Bus::Pci), &mut r.budget, base);
    let e = read_cycle(&mut s, &mut r.pinning, &mut r.cpu, &|| base).unwrap_err();
    assert!(e.fatal, "{e:?}");
    assert_eq!(r.restores.get(), 1);
    assert!(r.exec.calls.is_empty());
    let mut s = Session::for_tests(&mut r.exec, None, &mut r.budget, base);
    let e = s
        .sequence(1, |s| s.call(Call::ReadSmn(SmnRegister::Tctl)))
        .unwrap_err();
    assert!(e.fatal && r.exec.calls.is_empty(), "{e:?}");
}

/// N3B-F02 (a), BC-2651: a restore that fails keeps the cycle's samples, each read on its own processor, counts the
/// failure (bit 7 of the devices line's mask) and is tried again after the next cycle.
#[test]
fn a_failed_restore_keeps_the_samples_and_is_counted() {
    let mut r = rig(scenario("idle"));
    r.pinning.fail_restores = 1;
    let s = r.cycle(0.0).unwrap();
    let temps = group(&s, BoardGroup::IntelCoreTemperature).unwrap();
    assert!((0..8).all(|i| temps.get(i) == Some(40.0)), "{temps:?}");
    assert_eq!(package(&s)[0], Some(40.0));
    assert_eq!(
        (r.cpu.restore_failures, r.restores.get()),
        (1, 1),
        "counted"
    );
    assert_eq!(r.cpu.problems(), RESTORE_FAILED);
    r.cycle(1.0).unwrap();
    assert_eq!(
        (r.cpu.restore_failures, r.restores.get()),
        (1, 2),
        "restored again"
    );
}

/// The thread-affinity calls of a fake thread: its affinity (set by a pin or a restore), each restore's affinity,
/// and how many sets to refuse.
#[derive(Debug)]
struct FakeOs {
    affinity: Affinity,
    sets: Vec<Affinity>,
    refuse_sets: u32,
}

impl FakeOs {
    /// A thread that may run on the 16 first processors of group 0.
    fn new() -> FakeOs {
        FakeOs {
            affinity: DEFAULT_AFFINITY,
            sets: Vec::new(),
            refuse_sets: 0,
        }
    }
}

const DEFAULT_AFFINITY: Affinity = Affinity {
    group: 0,
    mask: 0xFFFF,
};

fn one(number: u8) -> Affinity {
    Affinity {
        group: 0,
        mask: 1 << number,
    }
}

fn lp(number: u8) -> Lp {
    Lp { group: 0, number }
}

impl AffinityOs for FakeOs {
    fn pin(&mut self, lp: Lp) -> Result<Affinity, String> {
        let previous = self.affinity;
        self.affinity = one(lp.number);
        Ok(previous)
    }
    fn set(&mut self, to: Affinity) -> Result<(), String> {
        self.sets.push(to);
        if self.refuse_sets > 0 {
            self.refuse_sets -= 1;
            return Err("simulated refusal".to_owned());
        }
        self.affinity = to;
        Ok(())
    }
    fn current(&mut self) -> Option<Lp> {
        let number = u8::try_from(self.affinity.mask.trailing_zeros()).ok()?;
        (self.affinity.mask.count_ones() == 1).then_some(lp(number))
    }
}

/// N3B-F02: after two pins, a restore sets the affinity the thread had before the first one.
#[test]
fn a_restore_sets_the_affinity_from_before_the_first_pin() {
    let mut p = ThreadPinning::new(FakeOs::new());
    p.pin(lp(0)).unwrap();
    p.pin(lp(2)).unwrap();
    assert_eq!(p.current(), Some(lp(2)));
    p.restore().unwrap();
    assert_eq!(
        (p.os.affinity, p.os.sets.as_slice()),
        (DEFAULT_AFFINITY, &[DEFAULT_AFFINITY][..])
    );
}

/// N3B-F02 (c), BC-2651 (the regression of the review): after a failed restore, the next cycle's first pin does not
/// replace the original with the one-processor affinity the thread was left with, and the next restore sets the
/// original. The old pinning took the saved affinity out before the restore, so this restore set processor 4.
#[test]
fn a_failed_restore_keeps_the_original_for_the_next_one() {
    let mut p = ThreadPinning::new(FakeOs::new());
    p.os.refuse_sets = 1;
    p.pin(lp(4)).unwrap();
    assert!(p.restore().is_err());
    assert_eq!(p.os.affinity, one(4), "still pinned");
    p.pin(lp(0)).unwrap();
    p.pin(lp(2)).unwrap();
    p.restore().unwrap();
    assert_eq!(p.os.affinity, DEFAULT_AFFINITY);
    assert_eq!(p.os.sets, [DEFAULT_AFFINITY, DEFAULT_AFFINITY]);
}

/// Without a pin since the last restore that succeeded, a restore makes no call.
#[test]
fn a_restore_without_a_pin_calls_nothing() {
    let mut p = ThreadPinning::new(FakeOs::new());
    p.restore().unwrap();
    assert!(p.os.sets.is_empty());
    p.pin(lp(1)).unwrap();
    p.restore().unwrap();
    p.restore().unwrap();
    assert_eq!(p.os.sets, [DEFAULT_AFFINITY]);
}

/// N3B-F02 on this PC (default tier, any Windows 11 PC): the production pinning sets back the thread's affinity from
/// before its first pin after each of two cycles, the first pinned to the processor the thread runs on, the second
/// to another processor of its affinity when it has one. Only this test thread is pinned.
#[test]
fn os_thread_pinning_restores_the_original_affinity_after_two_cycles() {
    let before = perfy_win::affinity::thread_affinity().unwrap();
    let mut p = ThreadPinning::new(Win32Affinity);
    let here = p.current().unwrap();
    p.pin(here).unwrap();
    assert_eq!(p.current(), Some(here));
    p.restore().unwrap();
    assert_eq!(perfy_win::affinity::thread_affinity().unwrap(), before);
    let other = (0..64u8)
        .map(|number| Lp {
            group: before.group,
            number,
        })
        .find(|lp| lp.number != here.number && before.mask & (1u64 << lp.number) != 0)
        .unwrap_or(here);
    p.pin(here).unwrap();
    p.pin(other).unwrap();
    p.restore().unwrap();
    assert_eq!(perfy_win::affinity::thread_affinity().unwrap(), before);
}

/// A module that refuses every read: each MSR (on each core) is held back after three failed reads in a row,
/// cycles then make no call (no pin either) until the minute is over, and every cycle still sends the package
/// group (all absent).
#[test]
fn a_module_that_refuses_everything_stops_calling_and_keeps_sending() {
    let mut r = rig(scenario("idle"));
    r.exec.fail_all = true;
    let mut sent = vec![
        r.cycle(0.0).unwrap(),
        r.cycle(1.0).unwrap(),
        r.cycle(2.0).unwrap(),
    ];
    let calls = r.exec.calls.len();
    let pins = r.pins.borrow().len();
    // Three reads of each package MSR read every second (two) and of each per-core MSR on each of the 8 cores;
    // the three slow MSRs once (at 0 s).
    assert_eq!(calls, 3 * (2 + 2 * 8) + 3, "{calls}");
    sent.push(r.cycle(10.0).unwrap());
    sent.push(r.cycle(30.0).unwrap());
    sent.push(r.cycle(50.0).unwrap());
    // Only the slow MSRs, at 10 s and 30 s (their second and third failures); at 50 s they are held back too.
    assert_eq!(r.exec.calls.len(), calls + 6);
    assert_eq!(r.pins.borrow().len(), pins, "no core is pinned");
    for s in &sent {
        assert_eq!(package(s), [None; 6]);
    }
    assert_eq!(r.cpu.failed_msrs().len(), 7);
}

/// Random register values (garbage) never panic and give finite values (DEC-125: kept as read, flagged by the
/// collector).
#[test]
fn garbage_registers_never_panic() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for case in 0..200 {
        let mut f = scenario("idle");
        for v in f.package.values_mut().chain(f.core.values_mut()) {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *v = Some(seed);
        }
        let s = rig(f).cycle(0.0).unwrap();
        for b in &s {
            assert!(
                b.values.iter().flatten().all(|v| v.is_finite()),
                "case {case}"
            );
        }
    }
}

/// The lane without the module (IntelMSR has no pin) makes no call and says `msr=none`; detection resets the
/// session state.
#[test]
fn without_the_module_the_lane_is_absent() {
    let mut lane = IntelLane::new(
        Box::new(ThreadPinning::new(Win32Affinity)),
        scenario("idle").config(),
        false,
    );
    assert_eq!(lane.evidence(), " msr=?");
    lane.detect();
    assert!(matches!(&lane.device, Device::Absent(why) if why.starts_with("NotPinned")));
    assert_eq!(lane.evidence(), " msr=none");
    let mut lane = IntelLane::new(
        Box::new(ThreadPinning::new(Win32Affinity)),
        scenario("idle").config(),
        true,
    );
    lane.detect();
    assert_eq!(lane.evidence(), " msr=8");
}

/// The window names the Intel models read in part from `perfy_model::board::intel_msr::LISTED_MODELS` (ui.md
/// §3.8.1): the broker's list is the same, model by model.
#[test]
fn the_window_names_the_models_the_broker_reads_in_full() {
    for family in [0x5, 0x6, 0xF, 0x13, 0x19] {
        for model in 0..=0xFF {
            assert_eq!(
                model_listed(family, model),
                perfy_model::board::intel_msr::model_listed(family, model),
                "family {family:#x}, model {model:#x}"
            );
        }
    }
}

/// The model list of §4.2 and the MSR sets: an unlisted model reads 0x19C and 0x1B1 behind their CPUID bits and
/// nothing else (N3B-F04: no 0x198).
#[test]
fn the_model_list_chooses_the_msrs() {
    for model in [0x97, 0x9A, 0xB7, 0xBA, 0xBF, 0xC5, 0xC6] {
        assert!(model_listed(6, model), "{model:#x}");
    }
    assert!(!model_listed(6, 0xAA) && !model_listed(0x19, 0x97));
    let all = ThermalFeatures::from_eax(0x51);
    assert_eq!(msrs_for(true, all).len(), 7);
    assert_eq!(
        msrs_for(false, all),
        [IntelMsr::ThermStatus, IntelMsr::PackageThermStatus]
    );
    assert!(msrs_for(false, ThermalFeatures::default()).is_empty());
    assert!(msrs_for(true, ThermalFeatures::default()).contains(&IntelMsr::PerfStatus));
}

/// N3B-F04 (BC-2652): a model outside the list whose CPUID leaf 6 reports neither thermal sensor has no MSR to read:
/// the lane is absent with that reason (`msr=none`), so it never pins the thread nor sends a package group without
/// values.
#[test]
fn a_model_without_an_msr_to_read_has_no_lane_device() {
    let mut config = scenario("idle").config();
    config.model = 0xAA;
    config.features = ThermalFeatures::default();
    let mut lane = IntelLane::new(Box::new(ThreadPinning::new(Win32Affinity)), config, true);
    lane.detect();
    assert!(
        matches!(&lane.device, Device::Absent(why) if why.starts_with("no MSR to read")),
        "{:?}",
        lane.device
    );
    assert_eq!(lane.evidence(), " msr=none");
}
