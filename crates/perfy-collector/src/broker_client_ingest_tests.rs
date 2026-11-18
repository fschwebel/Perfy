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
