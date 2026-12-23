//! CPU-TELEMETRY (next step 60) over fixture stores written through the store's own writer: the integrated GPU's
//! 3D use in the seconds labelled in use (D12) and the broker's Intel power limits and throttle seconds (D14), and
//! the day-0 items they give through `advice_cmd::evaluate`.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use perfy_analyze::advice::{Check, Item, RuleId, State as Verdict};
use perfy_collect::groups::LABEL_GROUP;
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::inventory::Item as InvItem;
use perfy_model::metrics;
use perfy_store::db::{Access, open};
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;

/// 2026-10-01T00:00:00Z, a UTC midnight.
const DAY0: i64 = 1_790_812_800;
const DAY_S: i64 = 86_400;
const H: i64 = 3_600;
/// The evaluation time: day 6 at noon (the window starts on day -1 at noon).
const NOW: i64 = DAY0 + 6 * DAY_S + 12 * H;
const DISCRETE: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_1&REV_C0\4&1&0&0";
const INTEGRATED: &str = r"PCI\VEN_1002&DEV_13C0&SUBSYS_1&REV_C1\4&2&0&0";
const FAST: GroupId = GroupId(1);
/// The battery source's group: one sample every 5 s, as `perfy_model::metrics::slow_period_us` gives it.
const BATTERY: GroupId = GroupId(5);

/// A Ryzen with integrated graphics reserving 2 GiB next to a discrete card, or an Intel i9-13900K without them.
fn inventory(intel: bool) -> Vec<(&'static str, &'static str)> {
    if intel {
        return vec![
            ("cpu.vendor", "GenuineIntel"),
            ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
            ("gpu.0.kind", "discrete"),
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.vram", "16 GiB"),
        ];
    }
    vec![
        ("cpu.vendor", "AuthenticAMD"),
        ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.vram", "16 GiB"),
        ("gpu.1.kind", "integrated"),
        ("gpu.1.device", "1002:13C0"),
        ("gpu.1.vram", "2 GiB"),
        ("memory.0.size", "32 GiB"),
        ("memory.1.size", "32 GiB"),
    ]
}

/// A store over the window: the label state and both GPUs' 3D use each second of `runs`, and the broker's
/// Intel package series each second of `broker`.
struct Fixture {
    w: Writer,
    state: SeriesId,
    igpu: SeriesId,
    dgpu: SeriesId,
    /// PL1, PL2, Tau and the throttle mask.
    intel: [SeriesId; 4],
    /// 249: the integrated GPU's video codec engine, and the power source (`power.ac`).
    ivideo: SeriesId,
    ac: SeriesId,
}

impl Fixture {
    fn new(dir: &TestDir, intel: bool) -> Fixture {
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        crate::analytics::tests::no_flush(&w);
        let items: Vec<InvItem> = inventory(intel)
            .iter()
            .map(|(k, v)| InvItem::new(k, v).expect("item"))
            .collect();
        let since = Timestamp::from_secs(DAY0 - DAY_S);
        w.record_inventory(&Snapshot::new(since, items).expect("snapshot"))
            .expect("inventory");
        w.register_group(FAST, "1s", 1_000_000).expect("group");
        w.register_group(BATTERY, "5s", 5_000_000)
            .expect("battery group");
        let gl = LABEL_GROUP.id;
        w.register_group(gl, LABEL_GROUP.name, LABEL_GROUP.period_us)
            .expect("label group");
        let mut reg = |metric: &str, entity: EntityKey, source: &str, g: GroupId| {
            let d = metrics::desc(metric, entity, source).expect("desc");
            w.register_series(&d, g, since).expect("series")
        };
        let gpu = |id: &str| EntityKey::gpu(id).expect("gpu");
        let state = reg("label.state", EntityKey::system(), "analytics", gl);
        let igpu = reg("gpu.util.3d", gpu(INTEGRATED), "pdh", FAST);
        let dgpu = reg("gpu.util.3d", gpu(DISCRETE), "pdh", FAST);
        let package = EntityKey::cpu_package(0);
        let intel = [
            "cpu.pl1.limit",
            "cpu.pl2.limit",
            "cpu.pl1.time",
            "cpu.throttle",
        ]
        .map(|m| reg(m, package.clone(), "pawnio", FAST));
        let ivideo = reg("gpu.util.video_codec", gpu(INTEGRATED), "pdh", FAST);
        let ac = reg("power.ac", EntityKey::system(), "battery", BATTERY);
        Fixture {
            w,
            state,
            igpu,
            dgpu,
            intel,
            ivideo,
            ac,
        }
    }

    /// 249: `seconds` seconds from `start` labelled `state`, the integrated GPU's 3D engine idle and its video codec
    /// engine at `video` (a recording or a transcode on the integrated graphics).
    fn encode(mut self, start: i64, seconds: i64, state: State, video: f64) -> Self {
        for t in start..start + seconds {
            self.put(LABEL_GROUP.id, t, &[(self.state, f64::from(state.code()))]);
            self.put(
                FAST,
                t,
                &[(self.igpu, 0.0), (self.ivideo, video), (self.dgpu, 0.6)],
            );
        }
        self
    }

    /// 249: `seconds` seconds from `start` with `power.ac` at `ac` (1 on AC power, 0 on battery), one sample
    /// every 5 s as the battery source writes it (item 447: the fixture wrote one a second, which hid BC-3255).
    fn power_source(mut self, start: i64, seconds: i64, ac: f64) -> Self {
        for t in (start..start + seconds).step_by(5) {
            let id = self.ac;
            self.put(BATTERY, t, &[(id, ac)]);
        }
        self
    }

    fn put(&mut self, group: GroupId, t: i64, values: &[(SeriesId, f64)]) {
        self.w
            .accept(&GroupFrame {
                group,
                tick: Timestamp::from_secs(t),
                samples: values
                    .iter()
                    .map(|&(id, v)| {
                        (
                            id,
                            Sample {
                                value: Some(v),
                                flags: SampleFlags::NONE,
                            },
                        )
                    })
                    .collect(),
            })
            .expect("accept");
    }

    /// `seconds` seconds from `start` labelled `state`, the integrated GPU at `igpu` and the discrete one at 60 %.
    fn run(mut self, start: i64, seconds: i64, state: State, igpu: f64) -> Self {
        for t in start..start + seconds {
            self.put(LABEL_GROUP.id, t, &[(self.state, f64::from(state.code()))]);
            self.put(FAST, t, &[(self.igpu, igpu), (self.dgpu, 0.6)]);
        }
        self
    }

    /// `seconds` seconds from `start` of the broker's PL1, PL2, Tau and throttle mask.
    fn broker(mut self, start: i64, seconds: i64, values: [f64; 4]) -> Self {
        for t in start..start + seconds {
            let samples: Vec<(SeriesId, f64)> = self.intel.iter().copied().zip(values).collect();
            self.put(FAST, t, &samples);
        }
        self
    }

    fn view(mut self, dir: &TestDir) -> StoreView {
        self.w.stage().expect("stage");
        drop(self.w);
        StoreView::open(&dir.join("perfy.db")).expect("view")
    }
}

fn now() -> Timestamp {
    Timestamp::from_secs(NOW)
}

fn item(view: &StoreView, rule: RuleId) -> Item {
    let e = crate::advice_cmd::evaluate(view, now()).expect("evaluate");
    e.day0.item(rule, Check::DayZero).expect("item").clone()
}

/// D12: only the seconds labelled in use count; an idle hour of heavy integrated-GPU use (a screen saver on the
/// board's output, say) does not, nor a second outside the 7 days. 2 h in use at 0.2 % is advice, with the figures.
#[test]
fn the_integrated_gpu_use_counts_only_the_seconds_in_use() {
    let dir = TestDir::new("advice-cpu-igpu-unused");
    let view = Fixture::new(&dir, false)
        .run(NOW - 8 * DAY_S, H, State::Limited, 0.9)
        .run(DAY0 + 2 * DAY_S + 20 * H, H, State::Limited, 0.002)
        .run(DAY0 + 2 * DAY_S + 21 * H, H, State::Idle, 0.9)
        .run(DAY0 + 4 * DAY_S + 20 * H, H, State::Unconstrained, 0.002)
        .view(&dir);
    let entries = view.series().expect("catalogue");
    let inventory = view.latest_inventory().expect("inventory");
    let used = igpu_use(&view, &entries, inventory.as_ref(), now())
        .expect("read")
        .0;
    assert_eq!(used.len(), 1, "{used:?}");
    let u = &used[0];
    assert_eq!(u.gpu, "1");
    assert_eq!(u.active_seconds, 2 * 3600);
    assert!((u.mean_3d - 0.002).abs() < 1e-9, "{}", u.mean_3d);
    assert_eq!(u.from, Timestamp::from_secs(DAY0 + 2 * DAY_S + 20 * H));
    assert_eq!(u.to, Timestamp::from_secs(DAY0 + 4 * DAY_S + 21 * H - 1));
    let d12 = item(&view, RuleId::D12);
    assert_eq!(d12.state, Verdict::Advised, "{}", d12.summary);
    assert!(d12.summary.contains("reserve 2.0 GiB"), "{}", d12.summary);
    assert!(
        d12.summary.contains("2.0 h of active time"),
        "{}",
        d12.summary
    );
}

/// 249 (AR-09): integrated graphics that encode video while their 3D engine idles are in use: the video codec engine
/// is read with the 3D one, its busy seconds make days of use, and D12 gives no advice to turn them off.
#[test]
fn an_integrated_gpu_busy_encoding_is_in_use() {
    let dir = TestDir::new("advice-cpu-igpu-encoding");
    let view = Fixture::new(&dir, false)
        .encode(DAY0 + 2 * DAY_S + 20 * H, H, State::Limited, 0.4)
        .encode(DAY0 + 4 * DAY_S + 20 * H, H, State::Limited, 0.4)
        .view(&dir);
    let entries = view.series().expect("catalogue");
    let inventory = view.latest_inventory().expect("inventory");
    let used = igpu_use(&view, &entries, inventory.as_ref(), now())
        .expect("read")
        .0;
    let u = used.first().expect("the integrated GPU");
    assert_eq!(u.active_seconds, 2 * 3600);
    assert!(u.mean_3d.abs() < 1e-9, "{}", u.mean_3d);
    assert!(
        u.mean_video.is_some_and(|v| (v - 0.4).abs() < 1e-9),
        "{:?}",
        u.mean_video
    );
    assert_eq!(u.mean_compute, None, "no compute series");
    assert_eq!(u.busy_days, 2);
    let d12 = item(&view, RuleId::D12);
    assert_eq!(d12.state, Verdict::Ok, "{}", d12.summary);
}

/// 249 (AR-06): `power.ac` gives D13 the seconds on AC power and on battery; none without the series.
#[test]
fn the_power_source_counts_seconds_on_ac_and_on_battery() {
    let dir = TestDir::new("advice-cpu-ac");
    let view = Fixture::new(&dir, false)
        .power_source(DAY0 + DAY_S, 600, 0.0)
        .power_source(DAY0 + 2 * DAY_S, 300, 1.0)
        .view(&dir);
    let entries = view.series().expect("catalogue");
    let ac = ac_power(&view, &entries, now()).expect("read").0;
    assert_eq!(
        ac,
        Some(AcPower {
            on_ac_seconds: 300,
            on_battery_seconds: 600
        })
    );
    let dir = TestDir::new("advice-cpu-no-ac");
    let view = Fixture::new(&dir, false).view(&dir);
    let entries = view.series().expect("catalogue");
    assert_eq!(ac_power(&view, &entries, now()).expect("read").0, None);
}

/// D12: integrated graphics busy while in use are in use (Ok); without the labels their use while in use is not
/// known (insufficient evidence, as before CPU-TELEMETRY).
#[test]
fn a_busy_integrated_gpu_is_in_use_and_without_labels_its_use_is_unknown() {
    let dir = TestDir::new("advice-cpu-igpu-used");
    let view = Fixture::new(&dir, false)
        .run(DAY0 + 3 * DAY_S, 2 * H, State::Capped, 0.25)
        .view(&dir);
    assert_eq!(item(&view, RuleId::D12).state, Verdict::Ok);
    let dir = TestDir::new("advice-cpu-igpu-no-labels");
    let mut f = Fixture::new(&dir, false);
    for t in DAY0..DAY0 + H {
        let (igpu, dgpu) = (f.igpu, f.dgpu);
        f.put(FAST, t, &[(igpu, 0.0), (dgpu, 0.6)]);
    }
    let view = f.view(&dir);
    let entries = view.series().expect("catalogue");
    let inventory = view.latest_inventory().expect("inventory");
    assert!(
        igpu_use(&view, &entries, inventory.as_ref(), now())
            .expect("read")
            .0
            .is_empty()
    );
    let d12 = item(&view, RuleId::D12);
    assert_eq!(d12.state, Verdict::InsufficientEvidence, "{}", d12.summary);
    assert!(d12.summary.contains("not recorded yet"), "{}", d12.summary);
}

/// D14 (N3B-F09): the latest PL1, PL2 and Tau of the window; only exact integer masks below 2^24 count as throttle
/// seconds (the store keeps `cpu.throttle` in whole units, so a stored value is an integer; a negative or too large
/// one is no mask). An unlimited board gets the D14 item.
#[test]
fn the_broker_power_limits_are_the_latest_and_only_masks_count() {
    let dir = TestDir::new("advice-cpu-d14");
    let view = Fixture::new(&dir, true)
        .broker(DAY0 + DAY_S, 600, [125.0, 253.0, 28.0, 0.0])
        .broker(DAY0 + 3 * DAY_S, 100, [4095.875, 4095.875, 56.0, 9.0])
        .broker(DAY0 + 3 * DAY_S + 100, 10, [4095.875, 4095.875, 56.0, -1.0])
        .broker(
            DAY0 + 3 * DAY_S + 110,
            20,
            [4095.875, 4095.875, 56.0, 16_777_216.0],
        )
        .view(&dir);
    let entries = view.series().expect("catalogue");
    let p = power_limits(&view, &entries, now())
        .expect("read")
        .0
        .expect("summary");
    assert_eq!(p.throttle_seconds, 700);
    assert_eq!(
        (p.pl1_w, p.pl2_w, p.tau_s),
        (Some(4095.875), Some(4095.875), Some(56.0))
    );
    assert_eq!(p.from, Timestamp::from_secs(DAY0 + DAY_S));
    assert_eq!(p.to, Timestamp::from_secs(DAY0 + 3 * DAY_S + 129));
    let d14 = item(&view, RuleId::D14);
    assert!(
        matches!(d14.state, Verdict::Advised | Verdict::Alert),
        "{:?}: {}",
        d14.state,
        d14.summary
    );
    assert!(d14.summary.contains("4095"), "{}", d14.summary);
}

/// N3F-F05 (CP2-10): the Inputs line counts the seconds with the package registers read, a mask of 0 (no throttle
/// reason) included, as D14's evidence does; it no longer calls them "seconds with throttle reasons".
#[test]
fn the_inputs_line_counts_the_seconds_with_the_package_registers_read() {
    let dir = TestDir::new("advice-cpu-d14-inputs");
    let view = Fixture::new(&dir, true)
        .broker(DAY0 + DAY_S, 600, [125.0, 253.0, 28.0, 0.0])
        .view(&dir);
    let e = crate::advice_cmd::evaluate(&view, now()).expect("advice");
    assert!(
        e.inputs
            .contains("(hardware sensors service): 600 s with the package registers read"),
        "{}",
        e.inputs
    );
    assert!(!e.inputs.contains("throttle reasons"), "{}", e.inputs);
}

/// Without broker series D14 has no summary (not applicable, CS-D7), and without an integrated GPU D12 gets no use.
#[test]
fn without_the_series_nothing_is_passed() {
    let dir = TestDir::new("advice-cpu-none");
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    let mut w = Writer::new(conn, StagePolicy::default());
    crate::analytics::tests::no_flush(&w);
    w.register_group(FAST, "1s", 1_000_000).expect("group");
    w.stage().expect("stage");
    drop(w);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let entries = view.series().expect("catalogue");
    let t = cpu_telemetry(&view, &entries, None, now())
        .expect("read")
        .telemetry;
    assert_eq!(t, CpuTelemetry::default());
}

/// Review 558-correctness-1 (BC-3549): the readers of the CPU telemetry are optional each on its own. With the
/// integrated GPU's read failing, D14's limits are still read and D14 says what it says on the store intact; with the
/// limits' read failing, D12 says what it says intact. On a PC that stores no limit (no broker series), a failing
/// integrated GPU read passes D12's entry only, so D14 stays not applicable. Before, the first error failed the three
/// readers and the entries of both rules were passed.
#[test]
fn one_cpu_reader_that_fails_leaves_the_others_what_they_read() {
    let dir = TestDir::new("advice-cpu-one-fails");
    let view = Fixture::new(&dir, true)
        .broker(NOW - 600, 600, [125.0, 253.0, 56.0, 0.0])
        .view(&dir);
    let failing = |read: &'static str, rule: RuleId| {
        crate::advice_cmd::FAILING_READS.set(vec![read]);
        let i = item(&view, rule);
        crate::advice_cmd::FAILING_READS.set(Vec::new());
        i
    };
    let d14 = item(&view, RuleId::D14);
    assert_eq!(failing("igpu_use", RuleId::D14), d14);
    let d12 = item(&view, RuleId::D12);
    assert_eq!(failing("power_limits", RuleId::D12), d12);
    let entries: Vec<SeriesEntry> = view
        .series()
        .expect("catalogue")
        .into_iter()
        .filter(|e| e.source != "pawnio")
        .collect();
    crate::advice_cmd::FAILING_READS.set(vec!["igpu_use"]);
    let read = cpu_telemetry(&view, &entries, None, now()).expect("read");
    crate::advice_cmd::FAILING_READS.set(Vec::new());
    assert_eq!(
        (
            read.errors.igpu.as_deref(),
            read.errors.limits.as_deref(),
            read.telemetry.power_limits
        ),
        (Some("igpu_use: injected read error"), None, None)
    );
    let metrics: Vec<String> = crate::advice_cmd::read_errors(crate::advice_cmd::ReadErrors {
        igpu: read.errors.igpu.as_ref(),
        limits: read.errors.limits.as_ref(),
        ..crate::advice_cmd::ReadErrors::default()
    })
    .into_iter()
    .map(|n| n.metric)
    .collect();
    assert_eq!(metrics, ["gpu.util.3d"]);
}
