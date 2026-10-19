//! The telemetry advice on a replayed week (advisor.md §9, testing.md M7): fixture seconds of the reference
//! machine spread over 8 UTC days are written as a trace, replayed by the console host at maximum speed (the
//! online classifier stores the labels, episodes and sessions), the daily job rolls the label rollups up under
//! an injected "now", and the summary built from the store feeds the telemetry rules.
//!
//! Workloads come from the fixtures the stored data can represent (analytics.md §14): F2 builds (BUILD,
//! CPU_ALL), F14 CPU inference (AI, MEM_BW rule ii), F5b commit-only pressure (OTHER, COMMIT) and the F6 SMR
//! copy (DISK on the HDD, `smr_cliff`). GAME and VR need agent and PresentMon inputs that the store does not
//! hold yet, so their rules are tested on constructed summaries in `perfy-analyze`.

use super::*;
use crate::analytics::tests::{T0, replay, write_trace};
use perfy_analyze::SecondInput;
use perfy_analyze::advice::workload_rules::Phase;
use perfy_analyze::synth;
use perfy_model::inventory::Snapshot;
use perfy_store::db::{Access, open};
use perfy_store::jobs::JobPolicy;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;

#[path = "../../perfy-analyze/tests/common/mod.rs"]
#[allow(dead_code, unused_imports, clippy::all)]
mod fixture_common;

use fixture_common::traces;

const DAY: i64 = 86_400;
/// Days of the replayed trace.
const DAYS: i64 = 8;

/// `n` seconds of `template` (its first second, repeated) from `start` (seconds since `T0`).
fn hold(template: &SecondInput, start: i64, n: i64) -> Vec<SecondInput> {
    (0..n)
        .map(|t| {
            let mut i = template.clone();
            i.t = Timestamp::from_secs(T0 + start + t);
            i
        })
        .collect()
}

/// A fixture moved to `start` (seconds since `T0`).
fn at(inputs: &[SecondInput], start: i64) -> Vec<SecondInput> {
    inputs
        .iter()
        .map(|i| {
            let mut i = i.clone();
            i.t = Timestamp::from_micros(i.t.micros() + (T0 + start) * 1_000_000);
            i
        })
        .collect()
}

/// The week: two F2 builds a day on days 0-4 (10 builds), 120 s of F14 inference on days 1, 3 and 5 (three
/// AI sessions, below the AI minimum of 1 h), 120 s of F5b commit pressure on days 0, 2, 4 and 6, and the F6
/// SMR copy on day 7.
fn week() -> Vec<SecondInput> {
    let f2 = traces::f2();
    let f14 = traces::f14();
    let f5b = traces::f5b();
    let mut out = Vec::new();
    for d in 0..DAYS {
        let day = d * DAY;
        if d < 5 {
            out.extend(at(&f2, day + 10 * 3600));
            out.extend(at(&f2, day + 12 * 3600));
        }
        if d % 2 == 1 && d < 6 {
            out.extend(hold(&f14[0], day + 14 * 3600, 120));
        }
        if d % 2 == 0 && d < 7 {
            out.extend(hold(&f5b[0], day + 16 * 3600, 120));
        }
        if d == 7 {
            out.extend(at(&traces::f6(), day + 18 * 3600));
        }
    }
    out
}

/// The end of the window: the day after the trace, 12:00 UTC.
fn now() -> Timestamp {
    Timestamp::from_secs(T0 + DAYS * DAY + 12 * 3600)
}

/// Replays the week into a data directory that holds the reference machine's inventory, then runs the daily
/// job as of [`now`]; returns the database path.
fn replayed_week(dir: &TestDir) -> std::path::PathBuf {
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data directory");
    {
        let conn = open(&db, Access::ReadWrite).expect("open");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
        let snapshot = Snapshot::new(Timestamp::from_secs(T0 - 1), synth::reference_facts())
            .expect("snapshot");
        w.record_inventory(&snapshot).expect("inventory");
    }
    let trace = write_trace(dir, &week());
    let replayed = replay(dir, &trace);
    assert_eq!(replayed, db);
    let conn = open(&db, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
    let report = w
        .run_daily(now(), &JobPolicy::default())
        .expect("daily job");
    assert!(
        !report.labels.days.is_empty(),
        "the daily job rolled up label days: {:?}",
        report.labels.days
    );
    db
}

#[test]
fn a_replayed_week_gives_build_advice_ai_early_signals_and_cross_workload_items() {
    let dir = TestDir::new("workload-advice-week");
    let db = replayed_week(&dir);
    let view = StoreView::open(&db).expect("view");
    let t = telemetry(&view, now()).expect("telemetry");

    // The rollup path agrees with the per-second records: seconds and dominant seconds per day and workload.
    let stored = crate::timeline::stored(&view, Timestamp::from_secs(T0), now()).expect("labels");
    let mut expected: BTreeMap<(Date, u8), (u64, u64)> = BTreeMap::new();
    for l in &stored {
        let (Some(w), Some(s)) = (l.workload, l.state) else {
            continue;
        };
        if s == State::Idle {
            continue;
        }
        let e = expected.entry((Date::of(l.t), w.code())).or_default();
        e.0 += 1;
        e.1 += u64::from(l.dominant().is_some());
    }
    let actual: BTreeMap<(Date, u8), (u64, u64)> = t
        .days
        .iter()
        .map(|d| {
            (
                (d.day, d.workload.code()),
                (d.seconds, d.dominant.iter().map(|(_, n)| *n).sum()),
            )
        })
        .collect();
    assert_eq!(actual, expected);

    let build = t
        .sessions
        .iter()
        .filter(|s| s.workload == Workload::Build)
        .count();
    let ai = t
        .sessions
        .iter()
        .filter(|s| s.workload == Workload::Ai)
        .count();
    assert_eq!(
        (build, ai),
        (10, 3),
        "one session per build and per inference run"
    );
    let days: BTreeSet<Date> = t.days.iter().map(|d| d.day).collect();
    assert_eq!(days.len(), DAYS as usize, "labels on every day of the week");

    let e = crate::advice_cmd::evaluate(&view, now()).expect("advice");
    let section = |w: Workload| {
        e.workload
            .sections
            .iter()
            .find(|s| s.workload == w)
            .unwrap_or_else(|| panic!("{w:?} section"))
    };
    let b = section(Workload::Build);
    assert!(b.minimum_met, "10 builds meet the BUILD minimum");
    let cpu = b
        .items
        .iter()
        .find(|i| i.rule.id() == "BUILD.cpu")
        .expect("BUILD.cpu");
    assert_eq!(cpu.phase, Phase::Advised);
    let a = section(Workload::Ai);
    assert!(!a.minimum_met, "6 minutes of AI are below its 1 h minimum");
    assert!(a.items.iter().any(|i| i.rule.id() == "AI.membw"
        && i.phase == Phase::EarlySignal
        && i.purchase.is_none()));
    let cross: Vec<&str> = e.workload.cross.iter().map(|i| i.rule.id()).collect();
    assert!(cross.contains(&"X.commit"), "{cross:?}");
    // H1-20: the one F6 write cliff is not a pattern (two episodes at least).
    assert!(!cross.contains(&"X.hdd"), "{cross:?}");
    // The writing rules of advisor.md §12.7 on the advice of replayed, collected data (H1-13, H1-14).
    assert_eq!(e.workload.wording_problems(), Vec::<String>::new());
    let text = format!("{}\n{}", e.inputs, e.workload.render());
    perfy_testkit::golden::assert_text(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden/advice-replayed-week.txt"),
        &text,
    );
}

/// AI.5: the AI model's placement from the stored per-process series. Two replies of the 1.3 × VRAM offload
/// fixture (15.6 GB in VRAM, 0 to 5.5 GB in system memory over its first 20 s, `offload` from its first
/// second), each closed by ten idle minutes: the peak is 15.6 + 5.5 GB, and the medians over the offload
/// seconds are 15.6 GB and 5.5 GB (to the stored 1 MiB).
#[test]
fn the_ai_placement_comes_from_the_stored_per_process_series() {
    let dir = TestDir::new("workload-ai-placement");
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data directory");
    {
        let conn = open(&db, Access::ReadWrite).expect("open");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
        let snapshot = Snapshot::new(Timestamp::from_secs(T0 - 1), synth::reference_facts())
            .expect("snapshot");
        w.record_inventory(&snapshot).expect("inventory");
    }
    let offload = fixture_common::ai::offload_1_3x();
    let idle = fixture_common::base(0);
    let mut inputs = Vec::new();
    for start in [3600, 7200] {
        inputs.extend(at(&offload, start));
        inputs.extend(hold(&idle, start + 90, 600));
    }
    let trace = write_trace(&dir, &inputs);
    assert_eq!(replay(&dir, &trace), db);
    let view = StoreView::open(&db).expect("view");
    let t = telemetry(&view, Timestamp::from_secs(T0 + 3 * 3600)).expect("telemetry");
    assert_eq!(
        t.sessions
            .iter()
            .filter(|s| s.workload == Workload::Ai)
            .count(),
        2
    );
    let p = t.ai_placement.expect("placement");
    let mib = 1u64 << 20;
    let near = |a: u64, b: f64| (a as f64 - b).abs() <= 2.0 * mib as f64;
    assert!(near(p.peak_bytes, 21.1e9), "{p:?}");
    let (v, r) = p.offload.expect("offload seconds");
    assert!(near(v, 15.6e9) && near(r, 5.5e9), "{p:?}");
}

/// The replayed store of `inputs` (seconds since `T0`) with the reference machine's inventory.
fn replayed(dir: &TestDir, inputs: &[SecondInput]) -> StoreView {
    replayed_with(dir, inputs, &[])
}

/// [`replayed`] with `extra` inventory items besides the reference machine's.
fn replayed_with(dir: &TestDir, inputs: &[SecondInput], extra: &[(&str, &str)]) -> StoreView {
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data directory");
    {
        let conn = open(&db, Access::ReadWrite).expect("open");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
        let mut facts = synth::reference_facts();
        facts.extend(
            extra
                .iter()
                .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item")),
        );
        let snapshot = Snapshot::new(Timestamp::from_secs(T0 - 1), facts).expect("snapshot");
        w.record_inventory(&snapshot).expect("inventory");
    }
    let trace = write_trace(dir, inputs);
    assert_eq!(replay(dir, &trace), db);
    StoreView::open(&db).expect("view")
}

/// 90 s of AI inference while a paused game holds 14 GB of VRAM, then ten idle minutes. `model` is the AI
/// process's VRAM (`None`: CPU inference, no GPU memory).
fn game_and_model(model: Option<u64>) -> Vec<SecondInput> {
    use fixture_common::{add, base, on_dgpu, threaded};
    use perfy_analyze::signals::ProcessGpu;
    const GB: u64 = 1_000_000_000;
    let session: Vec<SecondInput> = (0..90)
        .map(|t| {
            let mut i = base(t);
            i.cpu.busy = Some(0.15);
            i.cpu.busy_core = Some(0.3);
            let ollama = threaded(1000, "ollama.exe", 4.0, 1.0, 4);
            let ollama = match model {
                Some(bytes) => on_dgpu(
                    ollama,
                    ProcessGpu {
                        util_compute: 0.3,
                        local_bytes: bytes,
                        ..ProcessGpu::default()
                    },
                ),
                None => ollama,
            };
            add(
                &mut i,
                [
                    on_dgpu(
                        threaded(2000, "game.exe", 0.3, 0.2, 0),
                        ProcessGpu {
                            util_3d: 0.05,
                            local_bytes: 14 * GB,
                            ..ProcessGpu::default()
                        },
                    ),
                    ollama,
                ],
            );
            if let Some(g) = i.gpus.first_mut() {
                g.local_bytes = Some(14 * GB + model.unwrap_or(0));
            }
            i
        })
        .collect();
    let mut out = at(&session, 3600);
    out.extend(hold(&base(0), 3600 + 90, 600));
    out
}

/// R24-F03 (BC-470): a game holding more VRAM than the AI process during an AI session is not the AI process's
/// placement: the peak is the model's 2 GB, and without GPU memory of the AI process there is no placement (the
/// advice keeps the adapter-level peak).
#[test]
fn a_game_holding_more_vram_is_not_the_ai_placement() {
    let dir = TestDir::new("workload-ai-placement-game");
    let view = replayed(&dir, &game_and_model(Some(2_000_000_000)));
    let t = telemetry(&view, Timestamp::from_secs(T0 + 3 * 3600)).expect("telemetry");
    assert!(
        t.sessions.iter().any(|s| s.workload == Workload::Ai),
        "an AI session"
    );
    let p = t.ai_placement.expect("placement");
    assert!(
        (p.peak_bytes as f64 - 2.0e9).abs() <= 2.0 * (1u64 << 20) as f64,
        "{p:?}"
    );
    assert!(
        t.ai_vram_peak_bytes.is_some_and(|b| b >= 15_000_000_000),
        "the adapter-level peak stays available: {:?}",
        t.ai_vram_peak_bytes
    );

    let dir = TestDir::new("workload-ai-placement-cpu");
    let view = replayed(&dir, &game_and_model(None));
    let t = telemetry(&view, Timestamp::from_secs(T0 + 3 * 3600)).expect("telemetry");
    assert!(t.sessions.iter().any(|s| s.workload == Workload::Ai));
    assert_eq!(t.ai_placement, None);
}

/// D25 (DEC-135): the headroom is also summarised per UTC day, from the same CAPPED seconds as the window's
/// median: two days of the F10 capped game give two days, each with its seconds.
#[test]
fn the_headroom_is_summarised_per_day_from_the_capped_seconds() {
    let dir = TestDir::new("workload-headroom-days");
    let f10 = traces::f10();
    let mut inputs = at(&f10, 10 * 3600);
    inputs.extend(at(&f10, DAY + 10 * 3600));
    let view = replayed(&dir, &inputs);
    let t = telemetry(&view, Timestamp::from_secs(T0 + 2 * DAY)).expect("telemetry");
    let (_, h) = t
        .headroom
        .iter()
        .find(|(w, _)| *w == Workload::Game)
        .copied()
        .expect("a GAME headroom");
    let days: Vec<(Date, u64)> = t
        .headroom_days
        .iter()
        .filter(|d| d.workload == Workload::Game)
        .map(|d| (d.day, d.seconds))
        .collect();
    assert_eq!(days.len(), 2, "{:?}", t.headroom_days);
    assert_eq!(
        days.first().map(|d| d.0),
        Some(Date::of(Timestamp::from_secs(T0 + 10 * 3600)))
    );
    assert!(days.iter().all(|(_, s)| *s > 0 && *s <= 120), "{days:?}");
    assert!(
        t.headroom_days.iter().all(|d| (d.median - h).abs() < 1e-9),
        "same trace, same median: {:?}",
        t.headroom_days
    );
}

/// `n` seconds of `template` on each of `days` days from 10:00 UTC, with the process `image` added.
fn daily(template: &SecondInput, days: i64, n: i64, image: &str) -> Vec<SecondInput> {
    let mut t = template.clone();
    let mut p = fixture_common::process(950, image, 2.0);
    p.private_bytes = 8 << 30;
    fixture_common::add(&mut t, [p]);
    (0..days)
        .flat_map(|d| hold(&t, d * DAY + 10 * 3600, n))
        .collect()
}

/// The cross items of the store of `inputs`, evaluated the day after the last one.
fn cross_items(
    dir: &TestDir,
    inputs: &[SecondInput],
    days: i64,
) -> (WorkloadTelemetry, Vec<String>) {
    let view = replayed(dir, inputs);
    let now = Timestamp::from_secs(T0 + days * DAY + 12 * 3600);
    let t = telemetry(&view, now).expect("telemetry");
    let e = crate::advice_cmd::evaluate(&view, now).expect("advice");
    let ids = e
        .workload
        .cross
        .iter()
        .map(|i| i.rule.id().to_owned())
        .collect();
    (t, ids)
}

/// H1-04 (BC-990): three days of memory pressure, 700 s each, are X.memory; the same seconds with a memory stress
/// test running are left out, and the tool is named.
#[test]
fn memory_pressure_under_a_stress_tool_is_not_a_memory_item() {
    let f5 = traces::f5();
    let dir = TestDir::new("workload-cross-mem-normal");
    let (_, ids) = cross_items(&dir, &daily(&f5[0], 3, 700, "blender.exe"), 3);
    assert!(ids.contains(&"X.memory".to_owned()), "{ids:?}");

    let dir = TestDir::new("workload-cross-mem-stress");
    let (t, ids) = cross_items(&dir, &daily(&f5[0], 3, 700, "TestMem5.exe"), 3);
    assert!(!ids.contains(&"X.memory".to_owned()), "{ids:?}");
    let stress: u64 = t.cross_days.iter().map(|c| c.stress_seconds).sum();
    let mem: u64 = t.cross_days.iter().map(|c| c.stress_mem_on).sum();
    assert_eq!(stress, 3 * 700, "{:?}", t.cross_days);
    assert!(mem > 0, "{:?}", t.cross_days);
    assert_eq!(t.stress_tools, ["TestMem5.exe"]);
}

/// ADVICE-PARTS (BC-1111): the scan reads the labels once for the scanned hours of a 4 h block and counts only
/// those hours: memory pressure under a stress tool at 08:00 and 11:00, and a build under another stress tool at
/// 09:30 (no pressure, not a scanned hour, inside the same read), count the 1200 s of the two scanned hours only.
#[test]
fn the_cross_scan_counts_only_the_scanned_hours_of_a_block() {
    let with = |template: &SecondInput, image: &str| {
        let mut t = template.clone();
        let mut p = fixture_common::process(950, image, 2.0);
        p.private_bytes = 8 << 30;
        fixture_common::add(&mut t, [p]);
        t
    };
    let pressure = with(&traces::f5()[0], "TestMem5.exe");
    let build: Vec<SecondInput> = traces::f2().iter().map(|s| with(s, "OCCT.exe")).collect();
    let mut inputs = hold(&pressure, 8 * 3600, 600);
    inputs.extend(at(&build, 9 * 3600 + 1800));
    inputs.extend(hold(&pressure, 11 * 3600, 600));
    let dir = TestDir::new("workload-cross-scan-block");
    let view = replayed(&dir, &inputs);
    let now = Timestamp::from_secs(T0 + DAY + 12 * 3600);
    let (t, notes) =
        telemetry_read(&view, now, &crate::advice_cmd::StressHours::default()).expect("telemetry");
    assert_eq!(
        (notes.scan.hours, notes.scan.read),
        (2, 2),
        "{:?}",
        notes.scan
    );
    let stress: u64 = t.cross_days.iter().map(|c| c.stress_seconds).sum();
    assert_eq!(stress, 2 * 600, "{:?}", t.cross_days);
    assert_eq!(t.stress_tools, ["TestMem5.exe"]);
}

/// `days` days of the all-core run `run` (its seconds from 10:00 UTC), with `image` running.
fn daily_runs(run: &[SecondInput], days: i64, image: &str) -> Vec<SecondInput> {
    let mut out = Vec::new();
    for d in 0..days {
        for (k, s) in run.iter().enumerate() {
            let mut i = s.clone();
            let mut p = fixture_common::process(950, image, 2.0);
            p.private_bytes = 8 << 30;
            fixture_common::add(&mut i, [p]);
            i.t = Timestamp::from_secs(T0 + d * DAY + 10 * 3600 + k as i64);
            out.push(i);
        }
    }
    out
}

/// COOLING-REF (DEC-152): three days of a weakly cooled CPU, 700 s a day at 95 °C with the clock 11 % below its first
/// seconds, give X.cooling with the measured clocks; the same runs with the clock kept are not X.cooling, and a run
/// that starts hot (its first seconds already slow) is not either: the documented limitation of the per-episode
/// reference.
#[test]
fn a_weakly_cooled_cpu_losing_its_clock_is_a_cooling_item_with_the_clocks() {
    let weak = traces::cooling_run(700, |t| Some(if t < 15 { 5400.0 } else { 4800.0 }));
    let dir = TestDir::new("workload-cross-cool-weak");
    let view = replayed(&dir, &daily_runs(&weak, 3, "blender.exe"));
    let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
    let t = telemetry(&view, now).expect("telemetry");
    let c = t.cooling.expect("clocks read");
    assert_eq!(
        (c.clock_mhz, c.reference_mhz, c.temp_c),
        (4800.0, 5400.0, Some(95.0))
    );
    assert!(c.seconds >= 3 * 600, "{c:?}");
    let e = crate::advice_cmd::evaluate(&view, now).expect("advice");
    let item = e
        .workload
        .cross
        .iter()
        .find(|i| i.rule.id() == "X.cooling")
        .expect("X.cooling");
    assert!(
        item.summary.contains(
            "At the limit it held 95 °C at 4.8 GHz, against 5.4 GHz in the first seconds"
        ),
        "{}",
        item.summary
    );

    for (name, clock) in [("kept", 5400.0), ("starts-hot", 4700.0)] {
        let run = traces::cooling_run(700, |t| {
            Some(if t < 15 && name == "starts-hot" {
                4900.0
            } else {
                clock
            })
        });
        let dir = TestDir::new(&format!("workload-cross-cool-{name}"));
        let (t, ids) = cross_items(&dir, &daily_runs(&run, 3, "blender.exe"), 3);
        assert!(!ids.contains(&"X.cooling".to_owned()), "{name}: {ids:?}");
        assert_eq!(t.cooling, None, "{name}");
    }
}

/// N3C-F15 (BC-1500): a 30 min run from 07:40 UTC with the clock 11 % below its first seconds. Its 08:00 hour belongs
/// to the 4 h block from 08:00, whose rebuilt references started 15 min before it, after the run's first seconds:
/// that hour gave no clocks. The reference stored with the labels gives every second of the run its clocks.
#[test]
fn a_run_that_began_before_a_block_keeps_its_reference_in_the_cross_scan() {
    let weak = traces::cooling_run(1800, |t| Some(if t < 15 { 5400.0 } else { 4800.0 }));
    let inputs: Vec<SecondInput> = weak
        .iter()
        .enumerate()
        .map(|(k, s)| {
            let mut i = s.clone();
            let mut p = fixture_common::process(950, "blender.exe", 2.0);
            p.private_bytes = 8 << 30;
            fixture_common::add(&mut i, [p]);
            i.t = Timestamp::from_secs(T0 + 7 * 3600 + 2400 + k as i64);
            i
        })
        .collect();
    let dir = TestDir::new("workload-cross-cool-long-run");
    let view = replayed(&dir, &inputs);
    let t = telemetry(&view, Timestamp::from_secs(T0 + DAY + 12 * 3600)).expect("telemetry");
    let c = t.cooling.expect("clocks read");
    assert_eq!((c.clock_mhz, c.reference_mhz), (4800.0, 5400.0));
    assert!(c.seconds >= 1750, "both hours of the run: {c:?}");
}

/// N3C-F01: the scan's reference of a labelled second is the stored one from the series' first value on, and the
/// one rebuilt from the stored CPU_ALL score before it (labels of older builds).
#[test]
fn the_scan_takes_the_stored_reference_and_rebuilds_it_only_for_older_labels() {
    let label = |s: i64, reference: Option<f64>| record::StoredLabel {
        t: Timestamp::from_secs(s),
        state: Some(State::Limited),
        workload: Some(Workload::Build),
        reason: None,
        confidence: Some(0.9),
        headroom: None,
        tags: Tags::EMPTY,
        version: Some(record::CLASSIFIER_VERSION),
        resources: vec![record::StoredResource {
            kind: ResourceKind::CpuAll,
            entity: EntityKey::cpu_package(0),
            score: Some(0.95),
            role: Some(record::Role::Dominant),
        }],
        reference_mhz: reference,
    };
    let labels: Vec<record::StoredLabel> = (0..30)
        .map(|s| label(s, (s >= 20).then_some(5000.0)))
        .collect();
    let clocks: Clocks = (0..30).map(|s| (s, (Some(5400.0), None))).collect();
    let rebuilt = episode_references(&labels, &clocks, None);
    assert_eq!(rebuilt.get(&15), Some(&5400.0), "older labels: rebuilt");
    let stored = episode_references(&labels, &clocks, Some(20_000_000));
    assert_eq!(
        (stored.get(&15), stored.get(&25)),
        (Some(&5400.0), Some(&5000.0)),
        "rebuilt before the series, stored from it on"
    );
}

/// [`replayed`] with a second inventory snapshot at `change_at` (seconds since `T0`) whose BIOS version differs: an
/// inventory change event of `bios.version` at that time.
fn replayed_with_bios_change(dir: &TestDir, inputs: &[SecondInput], change_at: i64) -> StoreView {
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data directory");
    {
        let conn = open(&db, Access::ReadWrite).expect("open");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
        for (at, bios) in [(T0 - 1, "1.10"), (T0 + change_at, "1.20")] {
            let mut facts = synth::reference_facts();
            facts.push(perfy_model::inventory::Item::new("bios.version", bios).expect("item"));
            let snapshot = Snapshot::new(Timestamp::from_secs(at), facts).expect("snapshot");
            w.record_inventory(&snapshot).expect("inventory");
        }
    }
    let trace = write_trace(dir, inputs);
    assert_eq!(replay(dir, &trace), db);
    StoreView::open(&db).expect("view")
}

/// A run of `n` all-core seconds at `start` (seconds since `T0`) with Tctl `tctl(t)` and the clock `mhz(t)`.
fn all_core_run(
    start: i64,
    n: i64,
    tctl: impl Fn(i64) -> f64,
    mhz: impl Fn(i64) -> f64,
) -> Vec<SecondInput> {
    (0..n)
        .map(|t| {
            let mut i = traces::all_core_second(t, true);
            if let Some(sdk) = i.cpu.sdk.as_mut() {
                sdk.ppt_w = Some(170.0);
                sdk.tctl_c = Some(tctl(t));
            }
            i.cpu.package_power_w = Some(165.0);
            i.cpu.freq_mhz = Some(mhz(t));
            let mut p = fixture_common::process(950, "blender.exe", 2.0);
            p.private_bytes = 8 << 30;
            fixture_common::add(&mut i, [p]);
            i.t = Timestamp::from_secs(T0 + start + t);
            i
        })
        .collect()
}

/// `cool` cool starts on day 0 (Tctl 60 °C at the start, 5.4 GHz), then three days of runs that start hot (Tctl 95 °C
/// from their first second) at 4.8 GHz: their own first seconds are as slow as the rest.
fn cool_starts_then_hot_runs(cool: i64) -> Vec<SecondInput> {
    let mut out = Vec::new();
    for k in 0..cool {
        out.extend(all_core_run(
            2 * 3600 + k * 600,
            90,
            |t| 60.0 + f64::from(u8::try_from(t.min(30)).unwrap_or(30)),
            |_| 5400.0,
        ));
    }
    for d in 0..3 {
        out.extend(all_core_run(d * DAY + 10 * 3600, 700, |_| 95.0, |_| 4800.0));
    }
    out
}

/// DEC-152: the learned cool-start clock lifts the reference of runs that start hot: their own first seconds show no
/// loss, the cool starts' 5.4 GHz does, and X.cooling states both clocks.
#[test]
fn the_cool_start_clock_lifts_the_reference_of_runs_that_start_hot() {
    let dir = TestDir::new("workload-cool-start-lift");
    let view = replayed(&dir, &cool_starts_then_hot_runs(5));
    let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
    let (t, notes) =
        telemetry_read(&view, now, &crate::advice_cmd::StressHours::default()).expect("telemetry");
    assert_eq!(
        (notes.cool.cool, notes.cool.learned),
        (5, Some(5400.0)),
        "{:?}",
        notes.cool
    );
    let c = t.cooling.expect("clocks");
    assert_eq!(c.learned.map(|l| (l.mhz, l.starts)), Some((5400.0, 5)));
    assert_eq!((c.clock_mhz, c.reference_mhz), (4800.0, 4800.0));
    let e = crate::advice_cmd::evaluate(&view, now).expect("advice");
    let item = e
        .workload
        .cross
        .iter()
        .find(|i| i.rule.id() == "X.cooling")
        .expect("X.cooling");
    assert!(
        item.summary.contains(
            "From a cool start it reaches about 5.4 GHz (the 90th percentile of 5 all-core runs"
        ) && item.summary.contains("; held at 95 °C, it ran at 4.8 GHz."),
        "{}",
        item.summary
    );
    assert!(
        e.inputs
            .contains("5 started at least 15 °C below the temperature limit: 5.4 GHz"),
        "{}",
        e.inputs
    );
}

/// `inputs` with the Ryzen Master SDK's PPT at 199.5 of 200 W (`ppt_limit`) in the seconds `at_ppt` selects (seconds
/// since `T0`).
fn with_ppt_held(inputs: Vec<SecondInput>, at_ppt: impl Fn(i64) -> bool) -> Vec<SecondInput> {
    inputs
        .into_iter()
        .map(|mut i| {
            let since = i.t.micros().div_euclid(1_000_000) - T0;
            if at_ppt(since)
                && let Some(sdk) = i.cpu.sdk.as_mut()
            {
                sdk.ppt_w = Some(199.5);
            }
            i
        })
        .collect()
}

/// N3C-F03: the weakly cooled runs of the cooling test with PPT held (199.5 of 200 W) in their hot seconds: the power
/// limit, not the cooler, set the clock, so they are not X.cooling, and the Inputs paragraph says so; the same for
/// runs that start hot at PPT against the learned cool-start clock of a lighter load (5.4 GHz).
#[test]
fn seconds_at_a_measured_power_limit_are_not_a_cooling_deficit() {
    let weak = traces::cooling_run(700, |t| Some(if t < 15 { 5400.0 } else { 4800.0 }));
    let inputs = with_ppt_held(daily_runs(&weak, 3, "blender.exe"), |s| {
        s.rem_euclid(DAY) >= 10 * 3600 + 15
    });
    let dir = TestDir::new("workload-cross-cool-ppt");
    let view = replayed(&dir, &inputs);
    let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
    let (t, notes) =
        telemetry_read(&view, now, &crate::advice_cmd::StressHours::default()).expect("telemetry");
    assert!(notes.scan.power_held >= 3 * 600, "{:?}", notes.scan);
    assert_eq!(t.cooling, None);
    let e = crate::advice_cmd::evaluate(&view, now).expect("advice");
    let ids: Vec<&str> = e.workload.cross.iter().map(|i| i.rule.id()).collect();
    assert!(!ids.contains(&"X.cooling"), "{ids:?}");
    assert!(
        e.inputs.contains(
            "at a measured power or current limit (PPT, TDC, EDC, PL1, PL2 or current) left out"
        ),
        "{}",
        e.inputs
    );

    let hot_at_ppt = with_ppt_held(cool_starts_then_hot_runs(5), |s| {
        s.rem_euclid(DAY) >= 10 * 3600
    });
    let dir = TestDir::new("workload-cool-start-ppt");
    let (t, ids) = cross_items(&dir, &hot_at_ppt, 3);
    assert!(!ids.contains(&"X.cooling".to_owned()), "{ids:?}");
    assert_eq!(t.cooling, None);
}

/// DEC-152: fewer than 5 cool starts give no learned clock, so runs that start hot keep their own reference.
#[test]
fn fewer_than_five_cool_starts_give_no_cool_start_clock() {
    let dir = TestDir::new("workload-cool-start-few");
    let (t, ids) = cross_items(&dir, &cool_starts_then_hot_runs(4), 3);
    assert!(!ids.contains(&"X.cooling".to_owned()), "{ids:?}");
    assert_eq!(t.cooling, None);
}

/// DEC-152: a BIOS change restarts the cool-start window: the cool starts before it do not count.
#[test]
fn a_bios_change_restarts_the_cool_start_window() {
    let dir = TestDir::new("workload-cool-start-bios");
    let view = replayed_with_bios_change(&dir, &cool_starts_then_hot_runs(5), 8 * 3600);
    let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
    let (t, notes) =
        telemetry_read(&view, now, &crate::advice_cmd::StressHours::default()).expect("telemetry");
    assert!(notes.cool.after_change, "{:?}", notes.cool);
    assert_eq!(
        (notes.cool.cool, notes.cool.learned),
        (0, None),
        "{:?}",
        notes.cool
    );
    assert_eq!(t.cooling, None);
    assert!(
        cool_line(&notes.cool).contains("since the CPU or BIOS change of"),
        "{}",
        cool_line(&notes.cool)
    );
}

/// N3C-F04 (BC-1501): a stored limit outside 50-150 °C is no limit. A 200 °C limit made a start at 90 °C a cool
/// start; now the facts TjMax decides, and a 0 °C limit gives way to it as well.
#[test]
fn an_implausible_limit_makes_no_cool_start() {
    let start = |temp: f64, limit: f64| RunStart {
        clock_mhz: Some(5400.0),
        temp_c: Some(temp),
        limit_c: Some(limit),
    };
    let under_200: Vec<RunStart> = (0..6).map(|_| start(90.0, 200.0)).collect();
    assert_eq!(
        learned_clock(&under_200, Some(95.0)),
        (None, 0),
        "90 °C is not a cool start against TjMax 95 °C"
    );
    assert_eq!(
        learned_clock(&under_200, Some(0.0)),
        (None, 0),
        "no plausible limit"
    );
    let under_0: Vec<RunStart> = (0..6).map(|_| start(60.0, 0.0)).collect();
    assert_eq!(
        learned_clock(&under_0, Some(95.0)),
        (Some(5400.0), 6),
        "TjMax stands in for a 0 °C limit"
    );
}

/// DEC-152: the learned clock is the 90th percentile of the cool starts' clocks; hot starts, starts without a
/// temperature or a limit, and absurd clocks do not count; fewer than 5 give none.
#[test]
fn the_learned_clock_ignores_hot_starts_and_absurd_clocks() {
    let cool = |mhz: f64| RunStart {
        clock_mhz: Some(mhz),
        temp_c: Some(60.0),
        limit_c: Some(95.0),
    };
    let mut starts: Vec<RunStart> = [5000.0, 5100.0, 5200.0, 5300.0, 5400.0, 5500.0]
        .into_iter()
        .map(cool)
        .collect();
    assert_eq!(learned_clock(&starts, None), (Some(5500.0), 6));
    starts.extend([
        cool(f64::NAN),
        cool(-1.0),
        cool(1e9),
        RunStart {
            temp_c: Some(85.0),
            ..cool(6000.0)
        },
        RunStart {
            temp_c: None,
            ..cool(6000.0)
        },
        RunStart {
            limit_c: None,
            ..cool(6000.0)
        },
    ]);
    assert_eq!(
        learned_clock(&starts, None),
        (Some(5500.0), 6),
        "only the six cool and sane ones"
    );
    assert_eq!(
        learned_clock(&starts, Some(95.0)).1,
        7,
        "the facts TjMax stands in for a missing limit"
    );
    assert_eq!(learned_clock(&starts[..4], None), (None, 4));
    assert!(is_cpu_or_bios_change("bios.version") && is_cpu_or_bios_change("cpu.microcode"));
    assert!(!is_cpu_or_bios_change("gpu.0.driver") && !is_cpu_or_bios_change("cpu.pkg0.ccd0.kind"));
}

/// H1-04 (BC-990): three days of all-core load with Tctl at its limit (F8, 700 s a day) gave X.cooling, although
/// boosting to the limit is designed behaviour: the clock stays at the clock of each run's first seconds (no clock
/// deficit, COOLING-REF), so they are not X.cooling, and under a CPU stress test the seconds are left out as well.
#[test]
fn the_thermal_limit_alone_or_under_a_stress_test_is_not_a_cooling_item() {
    let f8 = traces::f8();
    let hot = &f8[20];
    let dir = TestDir::new("workload-cross-cool-boost");
    let (t, ids) = cross_items(&dir, &daily(hot, 3, 700, "blender.exe"), 3);
    let read: u64 = t.cross_days.iter().map(|c| c.thermal_read).sum();
    let deficit: u64 = t.cross_days.iter().map(|c| c.thermal_deficit).sum();
    assert!(read >= 3 * 600 && deficit == 0, "{:?}", t.cross_days);
    assert!(!ids.contains(&"X.cooling".to_owned()), "{ids:?}");

    let dir = TestDir::new("workload-cross-cool-stress");
    let (t, ids) = cross_items(&dir, &daily(hot, 3, 700, "OCCT.exe"), 3);
    let stress: u64 = t.cross_days.iter().map(|c| c.stress_thermal).sum();
    assert_eq!(stress, read, "{:?}", t.cross_days);
    assert!(!ids.contains(&"X.cooling".to_owned()), "{ids:?}");
    assert_eq!(t.stress_tools, ["OCCT.exe"]);
}

/// The X.memory item of three days of F5 memory pressure (700 s a day, commit 93 % of 88 GiB) on a
/// machine whose inventory has `memory` items.
fn memory_advice(dir: &TestDir, memory: &[(&str, &str)]) -> (WorkloadTelemetry, TelemetryItemView) {
    let f5 = traces::f5();
    let view = replayed_with(dir, &daily(&f5[0], 3, 700, "blender.exe"), memory);
    let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
    let t = telemetry(&view, now).expect("telemetry");
    let e = crate::advice_cmd::evaluate(&view, now).expect("advice");
    let m = e
        .workload
        .cross
        .iter()
        .find(|i| i.rule.id() == "X.memory")
        .expect("X.memory");
    (
        t,
        TelemetryItemView {
            purchase: m.purchase.as_ref().map(|p| p.text.clone()),
            notes: m.notes.clone(),
        },
    )
}

/// What the RAM tests read of an item.
struct TelemetryItemView {
    purchase: Option<String>,
    notes: Vec<String>,
}

const TWO_32_DDR5: [(&str, &str); 6] = [
    ("memory.slots", "4"),
    ("memory.count", "2"),
    ("memory.0.type", "DDR5"),
    ("memory.0.size", "32 GiB"),
    ("memory.1.type", "DDR5"),
    ("memory.1.size", "32 GiB"),
];

/// H1-01 (BC-991): the RAM purchase is sized from the stored daily peaks and the inventory: 2 x 32 GB DDR5 under
/// pressure get a 2 x 48 GB DDR5 kit, 2 x 64 GB get no purchase, and DDR4 gets a DDR4 kit.
#[test]
fn the_ram_purchase_follows_the_stored_peaks_and_the_installed_memory() {
    let dir = TestDir::new("workload-ram-ddr5");
    let (t, m) = memory_advice(&dir, &TWO_32_DDR5);
    let peaks = t.memory_need.expect("daily peaks");
    assert_eq!(peaks.n, 3, "{peaks:?}");
    let gib = (1u64 << 30) as f64;
    assert!(
        (peaks.typical() as f64 / gib - 81.84).abs() < 0.1,
        "commit 93 % of the 88 GiB limit, above the 61.8 GiB in use: {peaks:?}"
    );
    let text = m.purchase.expect("a purchase");
    assert!(
        text.starts_with(
            "a 2 × 48 GB DDR5 kit (96 GB) replacing the installed 64.0 GiB DDR5 in 2 modules"
        ),
        "{text}"
    );

    let dir = TestDir::new("workload-ram-128");
    let two_64: Vec<(&str, &str)> = TWO_32_DDR5
        .iter()
        .map(|&(k, v)| (k, if v == "32 GiB" { "64 GiB" } else { v }))
        .collect();
    let (_, m) = memory_advice(&dir, &two_64);
    assert_eq!(m.purchase, None);
    assert!(
        m.notes
            .iter()
            .any(|n| n.starts_with("No RAM purchase: the need of")),
        "{:?}",
        m.notes
    );

    let dir = TestDir::new("workload-ram-ddr4");
    let ddr4: Vec<(&str, &str)> = TWO_32_DDR5
        .iter()
        .map(|&(k, v)| (k, if v == "DDR5" { "DDR4" } else { v }))
        .collect();
    let (_, m) = memory_advice(&dir, &ddr4);
    let text = m.purchase.expect("a purchase");
    assert!(text.starts_with("a 4 × 32 GB DDR4 kit (128 GB)"), "{text}");
}

/// H1-01 with H1-04: a day whose highest minute had a stress tool running takes its next minute without one.
#[test]
fn the_daily_memory_peak_skips_stress_tool_minutes() {
    let f5 = traces::f5();
    let base = fixture_common::base(0);
    // The base seconds have no process of pid 950, which the stress tool takes (one instance per pid and start).
    let mut inputs: Vec<SecondInput> = (0..2)
        .flat_map(|d| hold(&base, d * DAY + 10 * 3600, 1800))
        .collect();
    // On each day, the last 5 minutes are memory pressure under TestMem5.
    for d in 0..2 {
        inputs.extend(
            daily(&f5[0], 1, 300, "TestMem5.exe")
                .into_iter()
                .map(|mut i| {
                    i.t = Timestamp::from_micros(i.t.micros() + (d * DAY + 1800) * 1_000_000);
                    i
                }),
        );
    }
    inputs.sort_by_key(|i| i.t);
    let dir = TestDir::new("workload-ram-stress");
    let view = replayed(&dir, &inputs);
    let t = telemetry(&view, Timestamp::from_secs(T0 + 2 * DAY + 12 * 3600)).expect("telemetry");
    let peaks = t.memory_need.expect("daily peaks");
    let gib = (1u64 << 30) as f64;
    assert!(
        (peaks.highest as f64 / gib - 59.84).abs() < 0.1,
        "the TestMem5 minutes (81.8 GiB of commit) are skipped: {peaks:?}"
    );
}

/// H1-02 (BC-950): the GAME.vram size reads the game's own GPU memory per session: three F9 spill sessions (the
/// game holds 95 % of the 16 GiB card and up to 2.6 GiB of system memory through the GPU) give three session peaks
/// of game.exe, and the item cites the typical one.
#[test]
fn the_game_vram_peaks_come_from_the_main_process_per_session() {
    let f9 = traces::f9();
    let idle = fixture_common::base(0);
    let mut inputs = Vec::new();
    for d in 0..3 {
        inputs.extend(at(&f9, d * DAY + 10 * 3600));
        inputs.extend(hold(&idle, d * DAY + 10 * 3600 + 180, 600));
    }
    let dir = TestDir::new("workload-game-vram");
    let view = replayed_with(&dir, &inputs, &[("gpu.0.vram", "16 GiB")]);
    let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
    let t = telemetry(&view, now).expect("telemetry");
    let g = t
        .game_vram
        .iter()
        .find(|g| g.image.eq_ignore_ascii_case("game.exe"))
        .unwrap_or_else(|| panic!("game.exe: {:?}", t.game_vram));
    assert_eq!(g.peaks.n, 3, "{g:?}");
    let expected = 0.95 * fixture_common::DGPU_BYTES as f64 + 2.6 * (1u64 << 30) as f64;
    assert!(
        (g.peaks.typical() as f64 - expected).abs() < 64.0 * (1u64 << 20) as f64,
        "{g:?}"
    );
    let e = crate::advice_cmd::evaluate(&view, now).expect("advice");
    let game = e
        .workload
        .sections
        .iter()
        .find(|s| s.workload == Workload::Game)
        .expect("GAME section");
    let i = game
        .items
        .iter()
        .find(|i| i.rule.id() == "GAME.vram")
        .expect("GAME.vram");
    assert!(
        i.evidence
            .iter()
            .any(|e| e.value.starts_with("game.exe: GPU memory")),
        "{:?}",
        i.evidence
    );
}

/// H1-03 (BC-950): the AI placement keeps one peak per session: a 1.3 x VRAM model tried once (21.1 GB) and two
/// sessions of a 12.2 GB model in VRAM give a typical session of 12.2 GB, and the one-off stays the highest.
#[test]
fn the_ai_placement_keeps_a_peak_per_session() {
    let idle = fixture_common::base(0);
    let mut inputs = Vec::new();
    for (start, model) in [
        (3600, fixture_common::ai::offload_1_3x()),
        (7200, fixture_common::ai::in_vram_generating()),
        (10_800, fixture_common::ai::in_vram_generating()),
    ] {
        inputs.extend(at(&model, start));
        inputs.extend(hold(&idle, start + 90, 600));
    }
    let dir = TestDir::new("workload-ai-sessions");
    let view = replayed(&dir, &inputs);
    let t = telemetry(&view, Timestamp::from_secs(T0 + 4 * 3600)).expect("telemetry");
    let p = t.ai_placement.expect("placement");
    let s = p.sessions.expect("per-session peaks");
    let mib = (1u64 << 20) as f64;
    assert_eq!(s.n, 3, "{s:?}");
    assert!((s.highest as f64 - 21.1e9).abs() <= 2.0 * mib, "{s:?}");
    assert!((s.typical() as f64 - 12.2e9).abs() <= 2.0 * mib, "{s:?}");
    assert_eq!(s.highest_at, Timestamp::from_secs(T0 + 3600));
    let adapter = t.ai_vram_sessions.expect("adapter peaks");
    assert_eq!(adapter.n, 3, "{adapter:?}");
}

/// Other processes of each second of [`heavy_store`] besides the game and the browser.
const HEAVY_PROCS: u64 = 24;
const GIB_U: u64 = 1 << 30;

/// BOUND (BC-975): a heavy user's store, written directly (no replay, so that weeks of data take seconds):
/// `game_hours` one-hour GAME sessions ending at the returned "now", with `game.exe` holding the most GPU memory
/// (`gpu.proc.first.*`, 10 GiB plus up to 599 MiB, highest in the last minute of each session) and a browser the
/// second most (1 GiB), and process rows at 1 Hz (the game, the browser and [`HEAVY_PROCS`] others); `old_sessions`
/// older one-hour GAME sessions of the window without data; and `pressure_days` days of commit at 95 % of its
/// 64 GiB limit, with labels LIMITED and COMMIT ON (GAME during the game hours, OTHER before), every 5 s.
pub(super) fn heavy_store(
    dir: &TestDir,
    game_hours: i64,
    old_sessions: i64,
    pressure_days: i64,
) -> (StoreView, Timestamp) {
    heavy_store_of(
        dir,
        ("game.exe", Workload::Game),
        game_hours,
        old_sessions,
        pressure_days,
    )
}

/// [`heavy_store`] with another main process and session workload (`("ollama.exe", Workload::Ai)`).
pub(super) fn heavy_store_of(
    dir: &TestDir,
    main: (&str, Workload),
    game_hours: i64,
    old_sessions: i64,
    pressure_days: i64,
) -> (StoreView, Timestamp) {
    heavy_store_holding(dir, main, GIB_U, game_hours, old_sessions, pressure_days)
}

/// [`heavy_store_of`] with the browser holding `browser_bytes` of GPU memory instead of 1 GiB.
fn heavy_store_holding(
    dir: &TestDir,
    (main, workload): (&str, Workload),
    browser_bytes: u64,
    game_hours: i64,
    old_sessions: i64,
    pressure_days: i64,
) -> (StoreView, Timestamp) {
    use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
    use perfy_model::metrics;
    use perfy_model::process::{Activity, OtherBucket, ProcessRow, ProcessSection, ProcessTick};
    use perfy_store::labels::SessionRow;
    let h = 3600i64;
    let now = T0 + 30 * DAY;
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data directory");
    let conn = open(&db, Access::ReadWrite).expect("open");
    let policy = StagePolicy {
        interval_us: 600_000_000,
        max_pending_samples: 1 << 18,
        ..StagePolicy::default()
    };
    let mut w = Writer::new(conn, policy);
    let snapshot = Snapshot::new(
        Timestamp::from_secs(now - 31 * DAY),
        synth::reference_facts(),
    )
    .expect("snapshot");
    w.record_inventory(&snapshot).expect("inventory");
    let (g1, g2) = (crate::analytics::ANALYSED_GROUP, GroupId(2));
    w.register_group(g1, "fast", 1_000_000).expect("group");
    w.register_group(g2, "slow", 5_000_000).expect("group");
    let first = Timestamp::from_secs(now - 31 * DAY);
    let mut reg = |metric: &str, entity: EntityKey, source: &str, g: GroupId| {
        let d = metrics::desc(metric, entity, source).expect("series");
        w.register_series(&d, g, first).expect("register")
    };
    let gpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_1&REV_C0\4&1&0&0").expect("gpu");
    let holders: Vec<_> = [
        "gpu.proc.first.pid",
        "gpu.proc.first.local",
        "gpu.proc.first.non_local",
        "gpu.proc.second.pid",
        "gpu.proc.second.local",
        "gpu.proc.second.non_local",
    ]
    .iter()
    .map(|m| reg(m, gpu.clone(), "pdh", g1))
    .collect();
    let mem: Vec<_> = [
        "mem.commit",
        "mem.commit.limit",
        "mem.total",
        "mem.available",
    ]
    .iter()
    .map(|m| reg(m, EntityKey::memory(), "pdh-mem", g2))
    .collect();
    let sys = EntityKey::system;
    let labels = [
        reg("label.state", sys(), "analytics", g2),
        reg("label.workload", sys(), "analytics", g2),
        reg("label.confidence", sys(), "analytics", g2),
        reg("label.tags", sys(), "analytics", g2),
        reg("label.version", sys(), "analytics", g2),
        reg("label.role.commit", EntityKey::memory(), "analytics", g2),
    ];
    let sample = |v: f64| Sample {
        value: Some(v),
        flags: SampleFlags::NONE,
    };
    let images: Vec<std::sync::Arc<str>> = (0..HEAVY_PROCS)
        .map(|k| std::sync::Arc::from(format!("svc{k}.exe").as_str()))
        .chain([
            std::sync::Arc::from(main),
            std::sync::Arc::from("browser.exe"),
        ])
        .collect();
    let row = |pid: u64, image: &std::sync::Arc<str>, private: u64| ProcessRow {
        pid,
        create_time: pid as i64,
        parent_pid: 4,
        image: image.clone(),
        cpu_time: Some(156_250),
        working_set: private,
        private_bytes: private,
        io_read_bytes: Some(0),
        io_write_bytes: None,
        threads: 4,
        max_thread_busy: None,
        busiest_thread_id: None,
        saturated_threads: 0,
        gpu: None,
        session: None,
        in_run: false,
    };
    let game_from = now - game_hours * h;
    let pressure_from = now - pressure_days * DAY;
    let mib = (1u64 << 20) as f64;
    let mut t = pressure_from.min(game_from);
    while t < now {
        if t >= game_from {
            // 0 to 599 MiB above 10 GiB, the highest in the last minute of each hour.
            let extra = (t - game_from).rem_euclid(h) / 6;
            let values = [
                2000.0,
                10.0 * GIB_U as f64 + extra as f64 * mib,
                0.0,
                3000.0,
                browser_bytes as f64,
                0.0,
            ];
            let mut rows: Vec<ProcessRow> = images
                .iter()
                .take(HEAVY_PROCS as usize)
                .zip(100u64..)
                .map(|(image, pid)| row(pid, image, 64 << 20))
                .collect();
            rows.extend(
                images
                    .iter()
                    .skip(HEAVY_PROCS as usize)
                    .zip([(2000u64, 6 * GIB_U), (3000, 2 * GIB_U)])
                    .map(|(image, (pid, private))| row(pid, image, private)),
            );
            let section = ProcessSection {
                group: g1,
                tick: Timestamp::from_secs(t),
                activity: Activity::Unknown,
                data: ProcessTick {
                    rows,
                    other: OtherBucket::default(),
                    foreground: Some((2000, 2000)),
                },
            };
            w.accept_with_processes(
                &GroupFrame {
                    group: g1,
                    tick: Timestamp::from_secs(t),
                    samples: holders
                        .iter()
                        .zip(values)
                        .map(|(id, v)| (*id, sample(v)))
                        .collect(),
                },
                Some(&section),
            )
            .expect("accept");
        }
        if t >= pressure_from && (t - pressure_from).rem_euclid(5) == 0 {
            let limit = 64.0 * GIB_U as f64;
            let label = if t >= game_from {
                workload
            } else {
                Workload::Other
            };
            let mut samples: Vec<_> = mem
                .iter()
                .zip([0.95 * limit, limit, 32.0 * GIB_U as f64, 2.0 * GIB_U as f64])
                .map(|(id, v)| (*id, sample(v)))
                .collect();
            samples.extend(
                labels
                    .iter()
                    .zip([
                        f64::from(State::Limited.code()),
                        f64::from(label.code()),
                        0.8,
                        0.0,
                        1.0,
                        1.0,
                    ])
                    .map(|(id, v)| (*id, sample(v))),
            );
            w.accept(&GroupFrame {
                group: g2,
                tick: Timestamp::from_secs(t),
                samples,
            })
            .expect("accept");
        }
        t += 1;
    }
    w.stage().expect("stage");
    let session = |start: i64| SessionRow {
        workload: workload.code(),
        start: Timestamp::from_secs(start),
        end: Timestamp::from_secs(start + h),
        seconds: 3600,
        version: 1,
        states: vec![(State::Limited.code(), 3600)],
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: vec![(main.to_owned(), 0.8), ("browser.exe".to_owned(), 0.1)],
        fps_p50: None,
        fps_p1: None,
    };
    for k in 0..game_hours {
        assert!(w.record_session(session(game_from + k * h)), "session");
    }
    for k in 0..old_sessions {
        assert!(
            w.record_session(session(now - 29 * DAY + k * 3 * h)),
            "session"
        );
    }
    w.stage().expect("stage");
    // As on an installed service: the daily job has rolled up the labels of the completed days.
    w.run_daily(Timestamp::from_secs(now), &JobPolicy::default())
        .expect("daily job");
    drop(w);
    (
        StoreView::open(&db).expect("view"),
        Timestamp::from_secs(now),
    )
}

/// The GAME sessions of `view` over the telemetry window as of `now`, as the telemetry summary reads them.
fn game_sessions(view: &StoreView, now: Timestamp) -> Vec<SessionSummary> {
    let from = Timestamp::from_micros(now.micros() - WORKLOAD_DAYS * DAY_US);
    view.sessions(from, now)
        .expect("sessions")
        .rows
        .into_iter()
        .map(|s| SessionSummary {
            workload: Workload::Game,
            start: s.start,
            end: s.end,
            seconds: s.seconds,
            limiters: Vec::new(),
            peaks: Vec::new(),
            means: Vec::new(),
            top: s.top,
            fps_p50: None,
            fps_p1: None,
        })
        .collect()
}

/// What a bound of the heavy-gamer reads measures (BC-1050).
#[derive(Debug, Clone, Copy)]
enum Bound {
    /// The CPU time of the thread doing the read (single-threaded), which waiting for a processor does not add to.
    Cpu(std::time::Duration),
    /// The wall time.
    Wall(std::time::Duration),
}

/// The bound in the default tier: the 5 s query time-out, on the CPU time of the read. The tier runs one test per
/// logical CPU next to other builds, so a 2 s wall bound flaked there (2.25 s measured, BC-1050), and the 5 s wall
/// bound reached 3.9 s beside a `cargo build -j32` (FLAKY-LOAD); the slow tier, which runs each of these tests
/// alone (`.config/nextest.toml`), keeps the 2 s wall bound ([`SLOW_TIER_BOUND`]).
const DEFAULT_TIER_BOUND: Bound = Bound::Cpu(std::time::Duration::from_secs(5));
/// The bound of the same asserts in the slow tier: well below the 5 s query time-out in a debug build.
const SLOW_TIER_BOUND: Bound = Bound::Wall(std::time::Duration::from_secs(2));

/// Runs `read` on this thread and checks its wall or CPU time against `bound`.
fn bounded<T>(what: &str, bound: Bound, read: impl FnOnce() -> T) -> T {
    let cpu = || perfy_win::sched::thread_cpu_time_us().expect("thread CPU time");
    let cpu0 = cpu();
    let started = std::time::Instant::now();
    let out = read();
    let wall = started.elapsed();
    let used = std::time::Duration::from_micros(cpu().saturating_sub(cpu0));
    eprintln!("{what}: {wall:?} ({used:?} of CPU)");
    match bound {
        Bound::Cpu(b) => assert!(used < b, "the {what} took {used:?} of CPU"),
        Bound::Wall(b) => assert!(wall < b, "the {what} took {wall:?}"),
    }
    out
}

/// BOUND (BC-975): a heavy gamer's GPU memory read (200 one-hour GAME sessions, the last 22 h with holder series and
/// process rows of 26 processes each second) reads only the most recent 20 h of GAME seconds, one hour at a time,
/// finds the game's peak of each of those sessions, and stays below the 5 s query time-out in a debug build.
#[test]
fn the_game_vram_read_of_a_heavy_gamer_is_capped_and_bounded_in_time() {
    game_vram_read_of_a_heavy_gamer(DEFAULT_TIER_BOUND);
}

/// The same read stays under 2 s when it runs alone (slow tier, BC-1050).
#[test]
fn slow_the_game_vram_read_of_a_heavy_gamer_stays_under_2_s() {
    game_vram_read_of_a_heavy_gamer(SLOW_TIER_BOUND);
}

fn game_vram_read_of_a_heavy_gamer(bound: Bound) {
    let dir = TestDir::new("workload-game-vram-heavy");
    let built = std::time::Instant::now();
    let (view, now) = heavy_store(&dir, 22, 178, 0);
    eprintln!("store written in {:?}", built.elapsed());
    let entries = view.series().expect("catalogue");
    let sessions = game_sessions(&view, now);
    assert_eq!(sessions.len(), 200, "sessions");
    let (games, holders, read) = bounded("GAME VRAM read", bound, || {
        game_vram(&view, &entries, &sessions).expect("read")
    });
    assert_eq!(
        read,
        GameVramRead {
            sessions: 20,
            ..GameVramRead::default()
        },
        "the most recent 20 h only"
    );
    let [g] = games.as_slice() else {
        panic!("one game: {games:?}");
    };
    assert_eq!((g.image.as_str(), g.peaks.n), ("game.exe", 20), "{g:?}");
    assert_eq!(g.peaks.highest, 10 * GIB_U + 599 * (1 << 20), "{g:?}");
    // H1-10: the browser holds 1 GiB, below the 2 GiB of a background holder.
    assert_eq!(holders, Some(Vec::new()));
}

/// H1-10 (BC-1014): a browser holding 3 GiB of GPU memory during three GAME sessions is the background holder the
/// GAME.vram step names, with its peak and its sessions; the game itself is not one.
#[test]
fn a_program_holding_gpu_memory_while_gaming_is_a_background_holder() {
    let dir = TestDir::new("workload-game-vram-holder");
    let (view, now) = heavy_store_holding(&dir, ("game.exe", Workload::Game), 3 * GIB_U, 3, 0, 0);
    let entries = view.series().expect("catalogue");
    let sessions = game_sessions(&view, now);
    let (_, holders, _) = game_vram(&view, &entries, &sessions).expect("read");
    assert_eq!(
        holders,
        Some(vec![VramHolder {
            image: "browser.exe".to_owned(),
            peak_bytes: 3 * GIB_U,
            sessions: 3,
        }])
    );
}

/// BOUND (BC-975, next step 45): a heavy local-AI user's placement read (200 one-hour AI sessions, the last 22 h with
/// holder series and process rows of 26 processes each second, `ollama.exe` holding the most GPU memory) reads only
/// the most recent 20 h of AI seconds, one hour at a time, keeps the model's peak of each of those sessions, and stays
/// far below the 5 s query time-out in a debug build.
#[test]
fn the_ai_placement_read_of_a_heavy_user_is_capped_and_bounded_in_time() {
    let dir = TestDir::new("workload-ai-placement-heavy");
    let built = std::time::Instant::now();
    let (view, now) = heavy_store_of(&dir, ("ollama.exe", Workload::Ai), 22, 178, 0);
    let built = built.elapsed();
    let entries = view.series().expect("catalogue");
    let sessions: Vec<SessionSummary> = game_sessions(&view, now)
        .into_iter()
        .map(|s| SessionSummary {
            workload: Workload::Ai,
            ..s
        })
        .collect();
    assert_eq!(sessions.len(), 200, "sessions");
    eprintln!("store written in {built:?}");
    // The default tier bounds it by the query time-out (5 s) rather than its typical 2 s, which the parallel gate's
    // load exceeds (BC-1050), and on its CPU time (FLAKY-LOAD).
    let p = bounded("AI placement read", DEFAULT_TIER_BOUND, || {
        ai_placement(&view, &entries, &sessions)
            .expect("read")
            .expect("placement")
    });
    let peaks = p.sessions.expect("per-session peaks");
    assert_eq!(peaks.n, 20, "the most recent 20 h only: {peaks:?}");
    assert_eq!(p.peak_bytes, 10 * GIB_U + 599 * (1 << 20), "{p:?}");
    let interrupt = perfy_store::interrupt::Interrupt::new();
    interrupt.interrupt();
    let read =
        perfy_store::interrupt::scope(&interrupt, || ai_placement(&view, &entries, &sessions));
    assert!(read.is_err(), "an interrupted read ends it: {read:?}");
}

/// BOUND (BC-975, BC-977): the Inputs lines name what the optional reads could not read, and nothing when they read.
#[test]
fn the_inputs_lines_name_the_read_errors_of_the_optional_reads() {
    assert_eq!(notes_lines(&ReadNotes::default()), "");
    let notes = ReadNotes {
        game_vram: GameVramRead {
            sessions: 3,
            unreadable: 2,
            error: Some("process instances: disk I/O error".to_owned()),
        },
        game_vram_error: Some("read: database is locked".to_owned()),
        minutes: MinutesRead {
            hours: 48,
            not_checked: 7,
            unreadable: 0,
            error: None,
        },
        memory_need_error: None,
        scan: ScanRead {
            hours: 168,
            read: 48,
            unreadable: 1,
            error: Some("labels: disk I/O error".to_owned()),
            clock_error: None,
            power_held: 0,
            power_bound: 0,
        },
        cool: CoolRead {
            error: Some("clocks: disk I/O error".to_owned()),
            ..CoolRead::default()
        },
    };
    let text = notes_lines(&notes);
    assert!(
        text.contains("cool-start clock of the CPU: read error (clocks: disk I/O error)"),
        "{text}"
    );
    assert_eq!(cool_line(&notes.cool), "", "the error line names it");
    assert!(
        text.contains("read error (read: database is locked)"),
        "{text}"
    );
    assert!(
        text.contains(
            "2 peak seconds whose process did not read (process instances: disk I/O error)"
        ),
        "{text}"
    );
    assert!(
        text.contains("7 peak-candidate minutes not checked for a stress tool (process rows read for 48 h, at most 48)"),
        "{text}"
    );
    assert!(
        text.contains(
            "120 of 168 hours with memory pressure or a thermal or power limit not checked (at most 48 h read"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "1 h left out, their labels or process rows did not read (labels: disk I/O error)"
        ),
        "{text}"
    );
}

/// BOUND (BC-975): on a machine under constant commit pressure (7 days of COMMIT ON), H1-04's scan reads 48 of the
/// 168 hours with pressure and says so; an interrupted job ends it with an error instead of reading as "no data".
#[test]
fn the_cross_scan_of_a_week_of_pressure_reads_at_most_the_bound_of_hours() {
    let dir = TestDir::new("workload-cross-scan-week");
    let (view, now) = heavy_store(&dir, 0, 0, 7);
    let shared = crate::advice_cmd::StressHours::default();
    let (_, notes) = telemetry_read(&view, now, &shared).expect("telemetry");
    assert_eq!(
        notes.scan,
        ScanRead {
            hours: 7 * 24,
            read: MAX_SCAN_HOURS,
            unreadable: 0,
            error: None,
            clock_error: None,
            power_held: 0,
            power_bound: 0,
        }
    );
    let from = Timestamp::from_micros(now.micros() - WORKLOAD_DAYS * DAY_US);
    let rollups = view
        .label_rollups(Level::L1, from, now)
        .expect("label rollups");
    let interrupt = perfy_store::interrupt::Interrupt::new();
    interrupt.interrupt();
    let scan = perfy_store::interrupt::scope(&interrupt, || {
        cross_scan(
            &view,
            &view.series().expect("catalogue"),
            &rollups.days,
            &crate::advice_cmd::StressHours::default(),
            (None, false),
        )
    });
    assert!(scan.is_err(), "{scan:?}");
}

/// BOUND (BC-975): the stress-minute check of the memory need reads at most 48 hours of process rows; a minute of
/// another hour is "not checked" and counted, and an hour already read is answered again.
#[test]
fn the_stress_minute_check_reads_at_most_the_bound_of_hours() {
    let dir = TestDir::new("workload-stress-minutes");
    let db = dir.join("perfy.db");
    drop(open(&db, Access::ReadWrite).expect("open"));
    let view = StoreView::open(&db).expect("view");
    let shared = crate::advice_cmd::StressHours::default();
    let mut stress = StressMinutes {
        view: &view,
        shared: &shared,
        hours: BTreeMap::new(),
        read: MinutesRead::default(),
    };
    let hour = |n: i64| 1_791_000_000_000_000 + n * HOUR_US;
    let max = crate::advice_cmd::STRESS_HOURS_MAX as i64;
    for n in 0..max {
        assert_eq!(stress.at(hour(n)), Ok(MinuteStress::None), "hour {n}");
    }
    assert_eq!(stress.at(hour(0) + 60_000_000), Ok(MinuteStress::None));
    assert_eq!(stress.at(hour(max)), Ok(MinuteStress::NotChecked));
    assert_eq!(
        stress.read,
        MinutesRead {
            hours: crate::advice_cmd::STRESS_HOURS_MAX,
            not_checked: 1,
            unreadable: 0,
            error: None,
        }
    );
}

/// BOUND (BC-975): the whole Advice evaluation of a heavy gamer on a machine under constant memory pressure (200
/// GAME sessions, the last 22 h with GPU memory holders and process rows of 26 processes each second; 7 days of
/// commit at 95 % of its limit with COMMIT ON labels) finishes below the 5 s query time-out in a debug build, and
/// its Inputs paragraph names what the bounds left out.
#[test]
fn the_advice_of_a_heavy_gamer_under_constant_memory_pressure_is_bounded_in_time() {
    advice_of_a_heavy_gamer_under_memory_pressure(DEFAULT_TIER_BOUND);
}

/// The same evaluation finishes in under 2 s when it runs alone (slow tier, BC-1050).
#[test]
fn slow_the_advice_of_a_heavy_gamer_under_constant_memory_pressure_stays_under_2_s() {
    advice_of_a_heavy_gamer_under_memory_pressure(SLOW_TIER_BOUND);
}

fn advice_of_a_heavy_gamer_under_memory_pressure(bound: Bound) {
    let dir = TestDir::new("workload-advice-heavy");
    let built = std::time::Instant::now();
    let (view, now) = heavy_store(&dir, 22, 178, 7);
    eprintln!("store written in {:?}", built.elapsed());
    let e = bounded("Advice evaluation", bound, || {
        crate::advice_cmd::evaluate(&view, now).expect("advice")
    });
    eprintln!("{}", e.inputs);
    assert!(
        e.inputs.contains(
            "120 of 168 hours with memory pressure or a thermal or power limit not checked"
        ),
        "{}",
        e.inputs
    );
}

/// One stored label of a BUILD second at `s` (seconds since `T0`) with `tags`.
fn build_label(s: i64, tags: &[Tag]) -> record::StoredLabel {
    let mut t = Tags::EMPTY;
    for x in tags {
        t.insert(*x);
    }
    record::StoredLabel {
        t: Timestamp::from_secs(T0 + s),
        state: Some(State::Limited),
        workload: Some(Workload::Build),
        reason: None,
        confidence: Some(0.9),
        headroom: None,
        tags: t,
        version: Some(1),
        resources: Vec::new(),
        reference_mhz: None,
    }
}

/// N3A-F01 (BC-1600): in the scanned hours a second at PL1 and PL2 counts once: 450 s at both and 100 s at PL1 alone
/// are 550 s at a power limit, not 1000 s.
#[test]
fn a_second_at_pl1_and_pl2_counts_once_in_the_scan() {
    let mut labels: Vec<record::StoredLabel> = (0..450)
        .map(|s| build_label(10 * 3600 + s, &[Tag::Pl1Limit, Tag::Pl2Limit]))
        .collect();
    labels.extend((450..550).map(|s| build_label(10 * 3600 + s, &[Tag::Pl1Limit])));
    labels.extend((550..600).map(|s| build_label(10 * 3600 + s, &[])));
    let mut count = CrossCount::default();
    count.hour(&labels, &crate::advice_cmd::HourRows::default());
    let power: u64 = count.out.values().map(|c| c.power_read).sum();
    assert_eq!(power, 550);
}

/// N3A-F01 (BC-1600): an hour the scan did not read counts the power-limit seconds of its minute buckets once per
/// second at most: 40 s at PL1 and PL2 in one minute are 40 s, 10 s at PPT in the next add 10 s; a read hour adds
/// nothing.
#[test]
fn the_power_limit_seconds_of_an_unread_hour_count_once() {
    use perfy_store::label_rollup::Combo;
    let bucket = |index: usize, tags: Vec<(u8, u32)>| LabelBucket {
        index,
        seconds: 60,
        combos: vec![(
            Combo {
                state: State::Limited.code(),
                dominant: None,
                workload: Some(Workload::Build.code()),
            },
            60,
        )],
        tags,
        ..LabelBucket::default()
    };
    let rollup = LabelRollup {
        level: Level::L1,
        day: Timestamp::from_secs(T0),
        resources: Vec::new(),
        buckets: vec![
            bucket(
                600,
                vec![(Tag::Pl1Limit as u8, 40), (Tag::Pl2Limit as u8, 40)],
            ),
            bucket(601, vec![(Tag::PptLimit as u8, 10)]),
        ],
    };
    let mut out = BTreeMap::new();
    unread_buckets(std::slice::from_ref(&rollup), &BTreeSet::new(), &mut out);
    let rows: Vec<(Workload, u64, u64)> = out
        .values()
        .map(|c| (c.workload, c.power_unread, c.power_read))
        .collect();
    assert_eq!(rows, [(Workload::Build, 50, 0)]);
    let hour = (T0 + 10 * 3600) * 1_000_000 / HOUR_US;
    let mut out = BTreeMap::new();
    unread_buckets(
        std::slice::from_ref(&rollup),
        &BTreeSet::from([hour]),
        &mut out,
    );
    assert!(out.is_empty(), "{out:?}");
}

/// N3A-F07 (BC-1600): in an hour the scan did not read, the lost-clock seconds a measured limit may explain are taken
/// per minute and once: 40 s at the thermal limit with lost clock speed and 20 s at PPT and EDC (the same seconds)
/// take 20 s off, not 40; 60 s at PPT in a minute without the thermal limit take nothing off. The total is named in
/// the Inputs paragraph.
#[test]
fn the_cooling_bound_of_an_unread_hour_takes_a_limit_off_once_within_the_thermal_seconds() {
    use perfy_store::label_rollup::Combo;
    let bucket = |index: usize, tags: Vec<(u8, u32)>| LabelBucket {
        index,
        seconds: 60,
        combos: vec![(
            Combo {
                state: State::Limited.code(),
                dominant: None,
                workload: Some(Workload::Build.code()),
            },
            60,
        )],
        tags,
        ..LabelBucket::default()
    };
    let hot = bucket(
        600,
        vec![
            (Tag::ThermalLimit as u8, 40),
            (Tag::ClockDeficit as u8, 40),
            (Tag::PptLimit as u8, 20),
            (Tag::EdcLimit as u8, 20),
        ],
    );
    assert_eq!(bucket_thermal_power(&hot), 20);
    let rollup = LabelRollup {
        level: Level::L1,
        day: Timestamp::from_secs(T0),
        resources: Vec::new(),
        buckets: vec![hot, bucket(601, vec![(Tag::PptLimit as u8, 60)])],
    };
    let mut out = BTreeMap::new();
    let total = unread_buckets(std::slice::from_ref(&rollup), &BTreeSet::new(), &mut out);
    let rows: Vec<(u64, u64)> = out
        .values()
        .map(|c| (c.thermal_power_unread, c.power_unread))
        .collect();
    assert_eq!((total, rows), (20, vec![(20, 80)]));
    let text = notes_lines(&ReadNotes {
        scan: ScanRead {
            power_bound: total,
            ..ScanRead::default()
        },
        ..ReadNotes::default()
    });
    assert!(
        text.contains("thermal limit: up to 20 s of the hours not read estimated at a measured power or current limit"),
        "{text}"
    );
}

/// 700 all-core seconds from `start` (seconds since `T0`) with `image` running, the Ryzen Master SDK's PPT at `ppt` of
/// 200 W and Tctl at 80 °C (below the limit: no thermal limit).
fn ppt_run(start: i64, image: &str, ppt: f64) -> Vec<SecondInput> {
    (0..700)
        .map(|t| {
            let mut i = traces::all_core_second(t, true);
            if let Some(sdk) = i.cpu.sdk.as_mut() {
                sdk.ppt_w = Some(ppt);
                sdk.tctl_c = Some(80.0);
            }
            i.cpu.freq_mhz = Some(5400.0);
            let mut p = fixture_common::process(950, image, 2.0);
            p.private_bytes = 8 << 30;
            fixture_common::add(&mut i, [p]);
            i.t = Timestamp::from_secs(T0 + start + t);
            i
        })
        .collect()
}

/// N3A-F02 (BC-990): three days of a CPU stress test (prime95.exe) at the PPT allowance, 700 s a day, next to 700 s of
/// builds below it: the stress seconds leave X.power's share and day test as they leave its denominator, so no
/// X.power (it read "In 100 % of the ... at its power allowance (PPT)" with the stress tool named as left out). The
/// same runs without the stress tool are X.power.
#[test]
fn power_limit_seconds_under_a_stress_tool_are_not_a_power_item() {
    let week = |tool: &str| {
        let mut inputs = Vec::new();
        for d in 0..3 {
            inputs.extend(ppt_run(d * DAY + 10 * 3600, tool, 199.5));
            inputs.extend(ppt_run(d * DAY + 14 * 3600, "blender.exe", 150.0));
        }
        inputs
    };
    let dir = TestDir::new("workload-cross-power-stress");
    let (t, ids) = cross_items(&dir, &week("prime95.exe"), 3);
    assert!(!ids.contains(&"X.power".to_owned()), "{ids:?}");
    let ppt = POWER_TAGS
        .iter()
        .position(|t| *t == Tag::PptLimit)
        .unwrap_or(0);
    let stress_ppt: u64 = t
        .cross_days
        .iter()
        .filter_map(|c| c.stress_power.get(ppt))
        .sum();
    let read: u64 = t.cross_days.iter().map(|c| c.power_read).sum();
    assert!(stress_ppt >= 3 * 600 && read == 0, "{:?}", t.cross_days);
    assert_eq!(t.stress_tools, ["prime95.exe"]);

    let dir = TestDir::new("workload-cross-power-normal");
    let (_, ids) = cross_items(&dir, &week("blender.exe"), 3);
    assert!(ids.contains(&"X.power".to_owned()), "{ids:?}");
}

/// 700 all-core seconds from `start` (seconds since `T0`) at a steady 196 W whose clock drops from 5.2 to 4.6 GHz
/// after 20 s (the plateau rule's inferred limit, F19), with the SDK's Tctl at 80 °C when `tctl` and no SDK otherwise;
/// the SDK gives no PPT value or limit either way.
fn plateau_run(start: i64, tctl: bool) -> Vec<SecondInput> {
    (0..700)
        .map(|t| {
            let mut i = traces::all_core_second(t, tctl);
            if let Some(sdk) = i.cpu.sdk.as_mut() {
                sdk.ppt_w = None;
                sdk.ppt_limit_w = None;
                sdk.tctl_c = Some(80.0);
            }
            i.cpu.freq_mhz = Some(if t < 20 { 5200.0 } else { 4600.0 });
            let mut p = fixture_common::process(950, "blender.exe", 2.0);
            p.private_bytes = 8 << 30;
            fixture_common::add(&mut i, [p]);
            i.t = Timestamp::from_secs(T0 + start + t);
            i
        })
        .collect()
}

/// N3A-F03 (BC-1610): three days of the plateau rule's inferred limit without the Ryzen Master SDK (no temperature
/// read): X.power says a power or temperature limit probably held the clock, at low confidence, never that the
/// temperature stayed below its limit; the same runs with Tctl read say a power limit.
#[test]
fn an_inferred_limit_without_a_temperature_reading_names_power_or_temperature() {
    let days = |tctl: bool| -> Vec<SecondInput> {
        (0..3)
            .flat_map(|d| plateau_run(d * DAY + 10 * 3600, tctl))
            .collect()
    };
    let summary = |name: &str, tctl: bool| {
        let dir = TestDir::new(name);
        let view = replayed(&dir, &days(tctl));
        let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
        let t = telemetry(&view, now).expect("telemetry");
        let read: u64 = t.cross_days.iter().map(|c| c.probable_read).sum();
        let temp: u64 = t.cross_days.iter().map(|c| c.probable_temp).sum();
        let e = crate::advice_cmd::evaluate(&view, now).expect("advice");
        let item = e
            .workload
            .cross
            .iter()
            .find(|i| i.rule.id() == "X.power")
            .expect("X.power")
            .clone();
        (read, temp, item)
    };
    let (read, temp, item) = summary("workload-cross-power-no-temp", false);
    assert!(read >= 3 * 600 && temp == 0, "{read} {temp}");
    assert!(
        item.summary
            .contains("a power or temperature limit probably held the all-core clock")
            && !item.summary.contains("temperature stayed below"),
        "{}",
        item.summary
    );
    assert_eq!(item.confidence, perfy_analyze::label::ConfidenceClass::Low);

    let (read, temp, item) = summary("workload-cross-power-temp", true);
    assert!(read >= 3 * 600 && temp == read, "{read} {temp}");
    assert!(
        item.summary
            .contains("the processor probably held a power limit"),
        "{}",
        item.summary
    );
}

/// N3V-F05 (BC-1610): Tctl read without a limit to compare it with (PawnIO's Tctl without the Ryzen Master SDK's
/// cHTC, a processor outside the CPU facts table): the plateau rule takes the temperature for one below the limit,
/// so the scan does not count it as read, and X.power says a power or temperature limit, at low confidence (it said
/// that a power limit held while the temperature stayed below its limit).
#[test]
fn a_temperature_without_its_limit_names_power_or_temperature() {
    let inputs: Vec<SecondInput> = (0..3)
        .flat_map(|d| plateau_run(d * DAY + 10 * 3600, true))
        .map(|mut i| {
            if let Some(sdk) = i.cpu.sdk.as_mut() {
                sdk.chtc_limit_c = None;
            }
            i
        })
        .collect();
    let dir = TestDir::new("workload-cross-power-no-limit");
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data directory");
    {
        let conn = open(&db, Access::ReadWrite).expect("open");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
        let facts: Vec<perfy_model::inventory::Item> = synth::reference_facts()
            .into_iter()
            .map(|i| match i.key.as_str() {
                "cpu.name" => perfy_model::inventory::Item::new(
                    "cpu.name",
                    "AMD Ryzen 5 Fixture 6-Core Processor",
                )
                .expect("item"),
                _ => i,
            })
            .collect();
        let snapshot = Snapshot::new(Timestamp::from_secs(T0 - 1), facts).expect("snapshot");
        w.record_inventory(&snapshot).expect("inventory");
    }
    let trace = write_trace(&dir, &inputs);
    assert_eq!(replay(&dir, &trace), db);
    let view = StoreView::open(&db).expect("view");
    let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
    let t = telemetry(&view, now).expect("telemetry");
    let read: u64 = t.cross_days.iter().map(|c| c.probable_read).sum();
    let temp: u64 = t.cross_days.iter().map(|c| c.probable_temp).sum();
    assert!(read >= 3 * 600 && temp == 0, "{read} {temp}");
    let e = crate::advice_cmd::evaluate(&view, now).expect("advice");
    let item = e
        .workload
        .cross
        .iter()
        .find(|i| i.rule.id() == "X.power")
        .expect("X.power");
    assert!(
        item.summary
            .contains("a power or temperature limit probably held the all-core clock")
            && !item.summary.contains("temperature stayed below"),
        "{}",
        item.summary
    );
    assert_eq!(item.confidence, perfy_analyze::label::ConfidenceClass::Low);
}

/// N3V-F04: the scan ranks hours by their MEM ON, COMMIT ON and `thermal_limit` seconds before their power-limit
/// seconds: 60 hours of a power-limited build (60 s at PL1 each) do not push a short thermal hour (a stress tool's,
/// 10 s) out of the 48 hours read; with one summed weight it ranked last and was not read.
#[test]
fn power_limited_hours_do_not_push_a_thermal_hour_out_of_the_scan() {
    let bucket = |index: usize, tag: Tag, seconds: u32| LabelBucket {
        index,
        seconds: 60,
        tags: vec![(tag as u8, seconds)],
        ..LabelBucket::default()
    };
    let day = |d: i64, buckets: Vec<LabelBucket>| LabelRollup {
        level: Level::L1,
        day: Timestamp::from_secs(T0 + d * DAY),
        resources: Vec::new(),
        buckets,
    };
    let mut rollups: Vec<LabelRollup> = (0..3)
        .map(|d| {
            day(
                d,
                (0..20).map(|h| bucket(h * 60, Tag::Pl1Limit, 60)).collect(),
            )
        })
        .collect();
    rollups[2]
        .buckets
        .push(bucket(22 * 60, Tag::ThermalLimit, 10));
    let thermal_hour = (T0 + 2 * DAY + 22 * 3600) * 1_000_000;
    let (hours, all) = scan_hours(&rollups);
    assert_eq!(
        (all, hours.len(), hours.first().copied()),
        (61, MAX_SCAN_HOURS, Some(thermal_hour))
    );
}
