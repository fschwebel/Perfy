//! Item 309 (INGEST-AUDIT): what the `pawnio` provider stores as readings, on a connection state the tests drive
//! directly (no pipe): which inputs become series, how often a reading is written, and which fan speeds wait for
//! the next cycle. Every tick is at a chosen QPC time, so the tests are deterministic.

use super::*;
use perfy_model::time::Timestamp;
use perfy_wire::broker::{BoardGroup, BoardSample};

/// QPC ticks per second of the test clock.
const FREQ: u64 = 10_000_000;

/// The QPC time `ms` milliseconds into a test (the clock starts at 1 000 s, so no age computation wraps).
fn qpc(ms: u64) -> u64 {
    (1_000_000 + ms) * (FREQ / 1000)
}

fn ctx(ms: u64) -> TickCtx {
    TickCtx {
        tick: Timestamp::from_micros(i64::try_from(ms * 1000).unwrap()),
        qpc: QpcInstant(qpc(ms)),
        qpc_frequency: FREQ,
    }
}

/// One written entry: the series (`<metric> <entity>`), the value and the flags.
type Entry = (String, Option<f64>, SampleFlags);

/// A `pawnio` provider over a connection that is up with the helper running.
struct Fixture {
    shared: Arc<Mutex<Shared>>,
    provider: PawnioProvider,
}

impl Fixture {
    fn new() -> Fixture {
        let shared = Arc::new(Mutex::new(Shared::new()));
        {
            let mut s = lock(&shared);
            s.link = Link::Up;
            s.pawnio_status = Some(Status::new(State::Running, None, 0, ""));
        }
        let provider = PawnioProvider::new(Arc::clone(&shared), CoreEntities::default());
        Fixture { shared, provider }
    }

    /// The helper's sample of `group` read at `ms`, with `values` by input.
    fn read(&self, ms: u64, group: BoardGroup, values: &[Option<f32>]) {
        lock(&self.shared).board(qpc(ms), BoardSample::new(group, values));
    }

    /// A record of the connection, taken as the read loop takes it.
    fn event(&self, event: Event) {
        lock(&self.shared).take(event);
    }

    /// A PawnIO status record.
    fn pawnio(&self, state: State, reason: Option<ReasonCode>, detail: &str) {
        self.event(Event::PawnioStatus(Status::new(state, reason, 0, detail)));
    }

    /// A cycle of `group` the helper skipped at `ms` (another tool held the bus mutex for the whole wait).
    fn busy(&self, ms: u64, group: BoardGroup) {
        lock(&self.shared).board(qpc(ms), BoardSample::contended(group));
    }

    /// The described series, `<metric> <entity>`, in order.
    fn series(&self) -> Vec<String> {
        self.provider
            .describe()
            .iter()
            .map(|d| format!("{} {}", d.key.metric.as_str(), d.key.entity))
            .collect()
    }

    /// One tick at `ms`, as the runtime runs it: the description is taken again when it changed, then the
    /// provider samples; the entries it wrote.
    fn tick(&mut self, ms: u64) -> Vec<Entry> {
        self.provider.description_changed();
        let mut out = FrameWriter::new();
        self.provider.sample(&ctx(ms), &mut out).unwrap();
        let names = self.series();
        out.entries()
            .iter()
            .map(|&(i, v, f)| (names[i].clone(), v, f))
            .collect()
    }
}

/// The entries of `series` among `entries`.
fn of<'a>(entries: &'a [Entry], series: &str) -> Vec<&'a Entry> {
    entries.iter().filter(|e| e.0 == series).collect()
}

/// ING-01, ING-03 (BC-08): a Super I/O temperature or voltage input without a name in the profile, and a fan
/// header, becomes a series only once it reads a value other than 0. The 13 unconnected inputs of the
/// development board (temp4 to temp15, vin13) and its three empty headers (fan0, fan2, fan6) read 0 for a whole
/// run and get none; a named input reading 0, an unnamed input with a value, a header that turns and the duties
/// (the controller's output, a reading also on an empty header) get theirs; an absent input never does. The CPU
/// group of the same stream keeps its series and values.
#[test]
fn an_unnamed_input_or_a_fan_header_that_reads_only_0_gets_no_series() {
    let mut f = Fixture::new();
    let mut temps = vec![Some(0.0f32); 16];
    temps[0] = Some(45.0);
    temps[1] = Some(0.0);
    temps[3] = None;
    temps[5] = Some(31.5);
    let mut volts = vec![None; 16];
    volts[0] = Some(12.096f32);
    volts[5] = Some(0.354);
    volts[13] = Some(0.0);
    let fans = [
        Some(0.0f32),
        Some(1377.0),
        Some(0.0),
        Some(1583.0),
        None,
        None,
        Some(0.0),
    ];
    let duties = [Some(0.34f32), Some(0.35)];
    let mut written = Vec::new();
    for cycle in 0..5u64 {
        let at = cycle * 2000;
        f.read(at, BoardGroup::SuperIoTemperature, &temps);
        f.read(at, BoardGroup::SuperIoVoltage, &volts);
        f.read(at, BoardGroup::SuperIoFanSpeed, &fans);
        f.read(at, BoardGroup::SuperIoFanDuty, &duties);
        f.read(at, BoardGroup::CpuTemperature, &[Some(48.5)]);
        written.extend(f.tick(at + 100));
        f.read(at + 1000, BoardGroup::CpuTemperature, &[Some(49.0)]);
        written.extend(f.tick(at + 1100));
    }
    assert_eq!(
        f.series(),
        [
            "board.temp chip/nct6687d-r.temp0",
            "board.temp chip/nct6687d-r.temp1",
            "board.temp chip/nct6687d-r.temp2",
            "board.temp chip/nct6687d-r.temp5",
            "board.voltage chip/nct6687d-r.vin0",
            "board.voltage chip/nct6687d-r.vin5",
            "board.fan.speed chip/nct6687d-r.fan1",
            "board.fan.speed chip/nct6687d-r.fan3",
            "board.fan.duty chip/nct6687d-r.fan0",
            "board.fan.duty chip/nct6687d-r.fan1",
            "cpu.tctl cpu/pkg0",
        ],
        "temp1 and temp2 are named (System, VRM MOS), so their 0 is a reading"
    );
    assert!(
        written.iter().all(|e| e.1.is_some()),
        "no series without a value: {written:?}"
    );
    let tctl: Vec<Option<f64>> = of(&written, "cpu.tctl cpu/pkg0")
        .iter()
        .map(|e| e.1)
        .collect();
    assert!(
        tctl.contains(&Some(48.5)) && tctl.contains(&Some(49.0)),
        "{tctl:?}"
    );
}

/// ING-03: a header becomes a series at its first speed other than 0 (a case fan in zero-rpm mode at start gets its
/// series when it first spins), and from then on 0 rpm is a reading (a fan that stops or fails), not an absence.
#[test]
fn a_fan_header_that_turned_keeps_its_series_and_its_0_rpm_is_written() {
    let mut f = Fixture::new();
    let fan = "board.fan.speed chip/nct6687d-r.fan2";
    let mut written = Vec::new();
    for (cycle, rpm) in [0.0f32, 0.0, 812.0, 805.0, 0.0, 0.0, 0.0]
        .into_iter()
        .enumerate()
    {
        let at = u64::try_from(cycle).unwrap() * 2000;
        f.read(at, BoardGroup::SuperIoFanSpeed, &[None, None, Some(rpm)]);
        let entries = f.tick(at + 100);
        if cycle < 2 {
            assert!(f.series().is_empty(), "cycle {cycle}: {:?}", f.series());
        }
        written.extend(entries);
        written.extend(f.tick(at + 1100));
    }
    assert_eq!(f.series(), [fan]);
    let values: Vec<Option<f64>> = of(&written, fan).iter().map(|e| e.1).collect();
    assert!(values.contains(&Some(812.0)), "{values:?}");
    assert_eq!(
        values.last(),
        Some(&Some(0.0)),
        "the stopped fan reads 0 rpm: {values:?}"
    );
}

/// The value and flags of `series` at each tick (each tick one list: empty when nothing was written).
fn per_tick(entries: &[Vec<Entry>], series: &str) -> Vec<Vec<(Option<f64>, SampleFlags)>> {
    entries
        .iter()
        .map(|tick| of(tick, series).iter().map(|e| (e.1, e.2)).collect())
        .collect()
}

const TEMP0: &str = "board.temp chip/nct6687d-r.temp0";
const TCTL: &str = "cpu.tctl cpu/pkg0";
const DIMM: &str = "mem.dimm.temp chip/spd5118-51";

fn value(v: f64) -> Vec<(Option<f64>, SampleFlags)> {
    vec![(Some(v), SampleFlags::NONE)]
}

fn flagged(flags: SampleFlags) -> Vec<(Option<f64>, SampleFlags)> {
    vec![(None, flags)]
}

/// ING-12 (DEC-223): the Super I/O group is read every 2 s and the provider ticks every second; each reading is
/// written once, at the first tick that finds it, and the tick between two readings has no sample of the series
/// (before, the reading was written again there as a new reading, so each one was stored twice). A reading whose
/// value equals the previous one is still a reading: what counts is the sample's QPC time, not its value.
#[test]
fn each_super_io_reading_is_written_once_and_the_tick_between_has_no_sample() {
    let mut f = Fixture::new();
    let mut ticks = Vec::new();
    for (cycle, celsius) in [41.0f32, 41.5, 41.5].into_iter().enumerate() {
        let at = u64::try_from(cycle).unwrap() * 2000;
        f.read(at, BoardGroup::SuperIoTemperature, &[Some(celsius)]);
        ticks.push(f.tick(at + 100));
        ticks.push(f.tick(at + 1100));
    }
    assert_eq!(
        per_tick(&ticks, TEMP0),
        [
            value(41.0),
            vec![],
            value(41.5),
            vec![],
            value(41.5),
            vec![]
        ]
    );
}

/// ING-12: a DIMM reading (5 s cycle) is written once, not five times.
#[test]
fn a_dimm_reading_is_written_once_per_cycle() {
    let mut f = Fixture::new();
    let mut ticks = Vec::new();
    for (cycle, celsius) in [36.25f32, 36.5].into_iter().enumerate() {
        let at = u64::try_from(cycle).unwrap() * 5000;
        f.read(at, BoardGroup::DimmTemperature, &[None, Some(celsius)]);
        for second in 0..5 {
            ticks.push(f.tick(at + second * 1000 + 100));
        }
    }
    assert_eq!(
        per_tick(&ticks, DIMM),
        [
            value(36.25),
            vec![],
            vec![],
            vec![],
            vec![],
            value(36.5),
            vec![],
            vec![],
            vec![],
            vec![]
        ]
    );
}

/// ING-12 (DEC-223): after the helper stops sending a group, its last reading is carried one period of the group's
/// cycle and 0.5 s (no sample at those ticks), then its series are STALE: from 2.1 s for the 1 s CPU group, from
/// 3.1 s for the 2 s Super I/O group, from 6.1 s for the 5 s DIMM group (before: 2.5 periods of repeated values,
/// up to 4 s and 12 s). A group that keeps coming keeps its values meanwhile.
#[test]
fn after_the_helper_stops_a_group_its_reading_is_carried_one_period_then_stale() {
    let mut f = Fixture::new();
    f.read(0, BoardGroup::SuperIoTemperature, &[Some(40.0)]);
    f.read(0, BoardGroup::DimmTemperature, &[None, Some(36.0)]);
    let mut ticks = Vec::new();
    for second in 0..7u64 {
        let at = second * 1000;
        // The CPU group keeps coming until 3 s, then stops too.
        if second < 4 {
            let celsius = 48.0 + f32::from(u8::try_from(second).unwrap());
            f.read(at, BoardGroup::CpuTemperature, &[Some(celsius)]);
        }
        ticks.push(f.tick(at + 100));
    }
    let stale = flagged(SampleFlags::STALE);
    assert_eq!(
        per_tick(&ticks, TEMP0),
        [
            value(40.0),
            vec![],
            vec![],
            stale.clone(),
            stale.clone(),
            stale.clone(),
            stale.clone()
        ]
    );
    assert_eq!(
        per_tick(&ticks, DIMM),
        [
            value(36.0),
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            stale.clone()
        ]
    );
    assert_eq!(
        per_tick(&ticks, TCTL),
        [
            value(48.0),
            value(49.0),
            value(50.0),
            value(51.0),
            vec![],
            stale.clone(),
            stale
        ],
        "the CPU group kept its values while the others stopped, then stopped itself after 3 s"
    );
}

/// ING-12 with LUI-04 (DEC-223): a contended cycle after a measurement writes nothing (the window keeps showing the
/// measurement; before, it was written again flagged ESTIMATED), a second contended cycle in a row is SOURCE_ERROR
/// written once, and the next measurement is written. The Super I/O group of the same stream keeps its readings.
#[test]
fn a_contended_cycle_writes_nothing_and_a_second_one_is_a_source_error_once() {
    let mut f = Fixture::new();
    let mut ticks = Vec::new();
    f.read(0, BoardGroup::CpuTemperature, &[Some(48.5)]);
    for second in 0..6u64 {
        let at = second * 1000;
        if second == 1 || second == 2 {
            f.busy(at, BoardGroup::CpuTemperature);
        }
        if second == 5 {
            f.read(at, BoardGroup::CpuTemperature, &[Some(49.5)]);
        }
        if second % 2 == 0 {
            let celsius = 40.0 + f32::from(u8::try_from(second).unwrap());
            f.read(at, BoardGroup::SuperIoTemperature, &[Some(celsius)]);
        }
        ticks.push(f.tick(at + 100));
    }
    assert_eq!(
        per_tick(&ticks, TCTL),
        [
            value(48.5),
            vec![],
            flagged(SampleFlags::SOURCE_ERROR),
            vec![],
            flagged(SampleFlags::STALE),
            value(49.5)
        ]
    );
    assert_eq!(
        per_tick(&ticks, TEMP0),
        [
            value(40.0),
            vec![],
            value(42.0),
            vec![],
            value(44.0),
            vec![]
        ]
    );
}

/// ING-12: a sample the helper sends again with the same QPC time (the same reading) writes nothing.
#[test]
fn a_sample_sent_again_with_the_same_qpc_writes_nothing() {
    let mut f = Fixture::new();
    f.read(0, BoardGroup::CpuTemperature, &[Some(48.5)]);
    let first = f.tick(100);
    f.read(0, BoardGroup::CpuTemperature, &[Some(48.5)]);
    let again = f.tick(600);
    assert_eq!(
        (per_tick(&[first], TCTL), per_tick(&[again], TCTL)),
        (vec![value(48.5)], vec![vec![]])
    );
}

/// ING-12 fault cases: an input a later sample does not carry is SOURCE_ERROR once for that sample; a garbage
/// value is written once as decoded (the assembler flags it IMPLAUSIBLE, DEC-125); the input next to it keeps its
/// readings.
#[test]
fn an_absent_input_is_a_source_error_once_and_a_garbage_value_is_written_once() {
    let mut f = Fixture::new();
    let system = "board.temp chip/nct6687d-r.temp1";
    let mut ticks = Vec::new();
    f.read(
        0,
        BoardGroup::SuperIoTemperature,
        &[Some(40.0), Some(1.0e30)],
    );
    ticks.push(f.tick(100));
    ticks.push(f.tick(1100));
    f.read(2000, BoardGroup::SuperIoTemperature, &[Some(40.5), None]);
    ticks.push(f.tick(2100));
    ticks.push(f.tick(3100));
    assert_eq!(
        per_tick(&ticks, system),
        [
            value(f64::from(1.0e30f32)),
            vec![],
            flagged(SampleFlags::SOURCE_ERROR),
            vec![]
        ]
    );
    assert_eq!(
        per_tick(&ticks, TEMP0),
        [value(40.0), vec![], value(40.5), vec![]]
    );
}

const PUMP: &str = "board.fan.speed chip/nct6687d-r.fan1";

/// What a series had written at a tick: the value and the flags.
type Written = (Option<f64>, SampleFlags);

/// The PUMP_SYS1 header (fan1) read every 2 s with `rpm` (one cycle each, `None`: the input is absent in that
/// cycle), and the CPU group every second; per cycle, what the pump's series had written at the cycle's first tick
/// (`None`: nothing, not even STALE), and the Tctl values of every tick. The cycle's second tick must write nothing.
fn pump_cycles(rpm: &[Option<f32>]) -> (Vec<Option<Written>>, Vec<Option<f64>>) {
    let mut f = Fixture::new();
    let (mut pump, mut tctl) = (Vec::new(), Vec::new());
    for (cycle, &speed) in rpm.iter().enumerate() {
        let at = u64::try_from(cycle).unwrap() * 2000;
        f.read(at, BoardGroup::SuperIoFanSpeed, &[None, speed]);
        for (half, second) in [at, at + 1000].into_iter().enumerate() {
            f.read(second, BoardGroup::CpuTemperature, &[Some(48.0)]);
            let entries = f.tick(second + 100);
            let written: Vec<Written> = of(&entries, PUMP).iter().map(|e| (e.1, e.2)).collect();
            assert!(written.len() <= 1, "cycle {cycle}: {written:?}");
            if half == 0 {
                pump.push(written.first().copied());
            } else {
                assert!(
                    written.is_empty(),
                    "cycle {cycle}: written at its second tick {written:?}"
                );
            }
            tctl.extend(of(&entries, TCTL).iter().map(|e| e.1));
        }
    }
    (pump, tctl)
}

fn rpm(v: f64) -> Option<Written> {
    Some((Some(v), SampleFlags::NONE))
}

/// SOURCE_ERROR written for the cycle.
const FAULT: Option<Written> = Some((None, SampleFlags::SOURCE_ERROR));
/// Nothing written for the cycle: a step pending its confirmation, carried as the last confirmed reading.
const PENDING: Option<Written> = None;

/// ING-02 (BC-2909): the EC's tach glitch on PUMP_SYS1 between two steady readings, 1377, 1829, 1377 rpm
/// (2026-11-08T00:00:14Z, while the Kraken reported 1350 to 1380 rpm for the same pump), is never written, and
/// nothing else is written for its cycle: no SOURCE_ERROR and no STALE, so the window keeps showing 1377 rpm (DEC-223;
/// at first the cycle was SOURCE_ERROR, "source error" for 2 s about 2,700 times a day on the development PC). The
/// reading after it is written. The CPU group keeps its readings meanwhile.
#[test]
fn a_tach_glitch_between_two_steady_readings_is_never_written() {
    let (pump, tctl) = pump_cycles(&[Some(1377.0), Some(1829.0), Some(1377.0)]);
    assert_eq!(pump, [rpm(1377.0), PENDING, rpm(1377.0)]);
    assert_eq!(tctl, [Some(48.0); 6], "the CPU group kept every reading");
}

/// ING-02: the miscounts of the audit's evidence at about 4/3 and 1.82 times the true speed (up) and 5/6 and 6/7
/// of it (down) are never written; a 25 % bound alone let the downward ones through.
#[test]
fn the_tach_miscounts_of_the_audit_are_refused_up_and_down() {
    for (steady, glitch) in [
        (1377.0, 1846.0),
        (1560.0, 2259.0),
        (1560.0, 2843.0),
        (1377.0, 1141.0),
        (1379.0, 1185.0),
    ] {
        let (pump, _) = pump_cycles(&[Some(steady), Some(glitch), Some(steady)]);
        assert_eq!(
            pump,
            [rpm(f64::from(steady)), PENDING, rpm(f64::from(steady))],
            "{steady} {glitch}"
        );
    }
}

/// ING-02: the real steps of the pump's curve on the development board (+13 % and -11.5 %) are written at once;
/// a larger real step is written one cycle late, once the next reading confirms it (within 10 %), and a ramp
/// continues from there; a fan that stops is written at its second reading of 0 rpm and one that starts again
/// at its confirmation. The pending cycles write nothing.
#[test]
fn real_speed_changes_are_written_at_once_or_one_cycle_late() {
    let (pump, _) = pump_cycles(&[Some(1380.0), Some(1560.0), Some(1380.0)]);
    assert_eq!(pump, [rpm(1380.0), rpm(1560.0), rpm(1380.0)]);
    let (pump, _) = pump_cycles(&[
        Some(800.0),
        Some(1200.0),
        Some(1210.0),
        Some(1300.0),
        Some(0.0),
        Some(0.0),
        Some(650.0),
        Some(660.0),
    ]);
    assert_eq!(
        pump,
        [
            rpm(800.0),
            PENDING,
            rpm(1210.0),
            rpm(1300.0),
            PENDING,
            rpm(0.0),
            PENDING,
            rpm(660.0)
        ]
    );
}

/// ING-02 (DEC-223): a header whose readings keep disagreeing with each other is SOURCE_ERROR at its third pending
/// cycle in a row (6 s without a confirmed reading, past the 5 s the window shows a 2 s series as current), and
/// again at every third one after it (security review of item 309, L2: it wrote nothing more after its first fault),
/// until a reading is written. The second sequence is the PUMP_SYS1 header at 2026-11-12T01:30:20Z: a pair of
/// miscounts (1829, 1832) confirmed each other, the true speed then waited three cycles behind a 5/6 and a 22/23
/// miscount. On 2026-11-12 and 2026-11-16 the header had 5 such runs of three and none longer.
#[test]
fn a_header_that_keeps_disagreeing_is_a_source_error_at_every_third_pending_cycle() {
    let (pump, tctl) = pump_cycles(&[
        Some(1377.0),
        Some(1829.0),
        Some(1141.0),
        Some(2259.0),
        Some(1000.0),
        Some(2500.0),
        Some(900.0),
        Some(1380.0),
        Some(2259.0),
        Some(1380.0),
    ]);
    assert_eq!(
        pump,
        [
            rpm(1377.0),
            PENDING,
            PENDING,
            FAULT,
            PENDING,
            PENDING,
            FAULT,
            rpm(1380.0),
            PENDING,
            rpm(1380.0)
        ],
        "the count starts again after a written reading"
    );
    assert_eq!(tctl, [Some(48.0); 20], "the CPU group kept every reading");
    let (pump, _) = pump_cycles(&[
        Some(1377.0),
        Some(1829.0),
        Some(1832.0),
        Some(1377.0),
        Some(1185.0),
        Some(1318.0),
        Some(1379.0),
    ]);
    assert_eq!(
        pump,
        [
            rpm(1377.0),
            PENDING,
            rpm(1832.0),
            PENDING,
            PENDING,
            FAULT,
            rpm(1379.0)
        ]
    );
}

/// ING-02 fault cases: an absent input is SOURCE_ERROR without moving the check (a step after it still waits); a
/// garbage speed (65 535 rpm, all ones) alone is never written, and the same value twice in a row is written as
/// decoded (the assembler flags it IMPLAUSIBLE, DEC-125).
#[test]
fn an_absent_or_garbage_fan_speed_does_not_open_the_check() {
    let (pump, _) = pump_cycles(&[Some(1377.0), None, Some(1829.0), Some(1377.0)]);
    assert_eq!(pump, [rpm(1377.0), FAULT, PENDING, rpm(1377.0)]);
    let (pump, _) = pump_cycles(&[
        Some(1377.0),
        Some(65_535.0),
        Some(1377.0),
        Some(65_535.0),
        Some(65_535.0),
    ]);
    assert_eq!(
        pump,
        [rpm(1377.0), PENDING, rpm(1377.0), PENDING, rpm(65_535.0)]
    );
}

/// ING-02 with ING-12: while a step is pending the header's group keeps coming, so the last confirmed reading is
/// carried through the pending cycle and nothing goes STALE; when the helper stops after a pending reading, the
/// series is STALE once the carry of that last sample ends, as for any reading.
#[test]
fn a_pending_step_is_carried_and_a_stop_after_it_is_stale() {
    let mut f = Fixture::new();
    let mut ticks = Vec::new();
    f.read(0, BoardGroup::SuperIoFanSpeed, &[None, Some(1377.0)]);
    ticks.push(f.tick(100));
    f.read(2000, BoardGroup::SuperIoFanSpeed, &[None, Some(1829.0)]);
    for second in [2, 3, 4, 5] {
        ticks.push(f.tick(second * 1000 + 100));
    }
    assert_eq!(
        per_tick(&ticks, PUMP),
        [
            vec![(Some(1377.0), SampleFlags::NONE)],
            vec![],
            vec![],
            vec![],
            vec![(None, SampleFlags::STALE)]
        ]
    );
}

/// Security review of item 309 (L2, N3): the fan check starts again from nothing when its group goes STALE (the
/// helper stopped sending it), when a new run of the helper starts (its `Starting` status, here between two ticks)
/// and with a new connection, so a reading from before never holds the next readings pending: 1829 after 1377 and a
/// STALE group, 2400 after 1829 and a helper restart, 1377 after 2400 and a new connection are each written at once.
/// Before, each waited for a confirmation against a reading from before the gap.
#[test]
fn the_fan_check_starts_again_after_a_stale_group_a_helper_restart_or_a_new_connection() {
    let mut f = Fixture::new();
    let mut ticks = Vec::new();
    f.read(0, BoardGroup::SuperIoFanSpeed, &[None, Some(1377.0)]);
    ticks.push(f.tick(100));
    ticks.push(f.tick(3100));
    f.read(4000, BoardGroup::SuperIoFanSpeed, &[None, Some(1829.0)]);
    ticks.push(f.tick(4100));
    f.pawnio(
        State::Unavailable,
        Some(ReasonCode::Transient),
        "the helper exited with code 0x1",
    );
    f.pawnio(State::Starting, None, "detecting the devices");
    f.pawnio(State::Running, None, "");
    f.read(6000, BoardGroup::SuperIoFanSpeed, &[None, Some(2400.0)]);
    ticks.push(f.tick(6100));
    lock(&f.shared).clear("the broker pipe closed".to_owned());
    f.event(Event::Acked);
    f.pawnio(State::Running, None, "");
    f.read(8000, BoardGroup::SuperIoFanSpeed, &[None, Some(1377.0)]);
    ticks.push(f.tick(8100));
    assert_eq!(
        per_tick(&ticks, PUMP),
        [
            vec![(Some(1377.0), SampleFlags::NONE)],
            vec![(None, SampleFlags::STALE)],
            vec![(Some(1829.0), SampleFlags::NONE)],
            vec![(Some(2400.0), SampleFlags::NONE)],
            vec![(Some(1377.0), SampleFlags::NONE)]
        ]
    );
}

/// Security review of item 309 (N3): a failed cycle of any bus (a DIMM's SMBus read included) makes the helper's
/// status `Unavailable{Transient}` while its run goes on; it no longer starts the fan check again, so a tach glitch
/// (1829 between two 1377) just after it waits for a confirmation and is never written. Before, every non-Running
/// status reset the check and the glitch was stored.
#[test]
fn a_failed_cycle_of_another_bus_keeps_the_fan_check() {
    let mut f = Fixture::new();
    let mut ticks = Vec::new();
    f.read(0, BoardGroup::SuperIoFanSpeed, &[None, Some(1377.0)]);
    ticks.push(f.tick(100));
    f.pawnio(
        State::Unavailable,
        Some(ReasonCode::Transient),
        "SMBus read of the module at 0x51 failed",
    );
    assert!(
        f.provider
            .sample(&ctx(1100), &mut FrameWriter::new())
            .is_err()
    );
    f.pawnio(State::Running, None, "");
    f.read(2000, BoardGroup::SuperIoFanSpeed, &[None, Some(1829.0)]);
    ticks.push(f.tick(2100));
    f.read(4000, BoardGroup::SuperIoFanSpeed, &[None, Some(1377.0)]);
    ticks.push(f.tick(4100));
    assert_eq!(
        per_tick(&ticks, PUMP),
        [
            vec![(Some(1377.0), SampleFlags::NONE)],
            vec![],
            vec![(Some(1377.0), SampleFlags::NONE)]
        ]
    );
}
