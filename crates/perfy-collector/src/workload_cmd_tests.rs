//! The telemetry advice on a replayed week (advisor.md §9, testing.md M7): fixture seconds of the reference
//! machine spread over 8 UTC days are written as a trace, replayed by the console host at maximum speed (the
//! online classifier stores the labels, episodes and sessions), the daily job rolls the label rollups up under
//! an injected "now", and the summary built from the store feeds the telemetry rules.
//!
//! Workloads come from the fixtures the stored data can represent (analytics.md §14): F2 builds (BUILD,
//! CPU_ALL), F14 CPU inference (AI, MEM_BW rule ii), F5b commit-only pressure (OTHER, COMMIT) and the F6 SMR
//! copy (DISK on the HDD, `smr_cliff`). The replayed week has no GAME or VR second: the GAME tests below build
//! their own stores, and the GAME and VR rules are tested on constructed summaries in `perfy-analyze`.

use super::*;
// The direct writers commit without a flush: the tests check what the store holds, not its durability (BC-3334).
use crate::analytics::tests::{T0, no_flush, replay, write_trace};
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

/// The week: two F2 builds a day on days 0-4 (10 builds, each cut to 295 s of compiling: two a day stay under the
/// 10 min of a recurring day, with the labels of DEC-224 that follow the load from its first second), 120 s of F14 inference on days 1, 3 and 5 (three
/// AI sessions, below the AI minimum of 1 h), 120 s of F5b commit pressure on days 0, 2, 4 and 6, and the F6
/// SMR copy on day 7.
fn week() -> Vec<SecondInput> {
    let f2 = traces::f2();
    let idle = f2.first().expect("F2").clone();
    let f2: Vec<SecondInput> = f2
        .iter()
        .map(|i| {
            let t = i.t.micros() / 1_000_000;
            let mut out = if (325..330).contains(&t) {
                idle.clone()
            } else {
                i.clone()
            };
            out.t = i.t;
            out
        })
        .collect();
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
        no_flush(&w);
        let snapshot = Snapshot::new(Timestamp::from_secs(T0 - 1), synth::reference_facts())
            .expect("snapshot");
        w.record_inventory(&snapshot).expect("inventory");
    }
    let trace = write_trace(dir, &week());
    let replayed = replay(dir, &trace);
    assert_eq!(replayed, db);
    let conn = open(&db, Access::ReadWrite).expect("open");
    let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
    no_flush(&w);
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
    let stored = crate::timeline::stored(&view, Timestamp::from_secs(T0), now())
        .expect("labels")
        .labels;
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
    // 248 (DEC-205): 49 min of builds over 5 days hold under 10 min of all-core time a day: not recurring yet.
    assert_eq!(cpu.phase, Phase::EarlySignal);
    assert!(
        cpu.notes.iter().any(|n| n.starts_with("Not advised yet")),
        "{:?}",
        cpu.notes
    );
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
        no_flush(&w);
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
        no_flush(&w);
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

/// N4-COL-08 (BC-2683): two AI runtimes hold GPU memory at once, ollama.exe with 1 GB local and 8 GB non-local (the
/// largest holder by total, ranked first) and llama-server.exe with 6 GB local: the session's AI process is the one
/// with the most local memory, llama-server.exe with its 6 GB (it was ollama.exe with 1 GB).
#[test]
fn the_ai_process_of_a_session_is_the_holder_with_the_most_local_memory() {
    let dir = TestDir::new("workload-ai-two-models");
    let view = replayed(&dir, &two_models());
    let now = Timestamp::from_secs(T0 + 3 * 3600);
    let (t, notes) =
        telemetry_read(&view, now, &crate::advice_cmd::StressHours::default()).expect("telemetry");
    assert_eq!(
        t.sessions
            .iter()
            .filter(|s| s.workload == Workload::Ai)
            .count(),
        1,
        "{:?}",
        t.sessions
    );
    let close = |bytes: u64| (bytes as f64 - 6.0e9).abs() <= 6.0 * (1u64 << 20) as f64;
    assert!(
        matches!(notes.ai_processes.as_slice(), [p] if p.image == "llama-server.exe" && close(p.local_bytes)),
        "{:?}",
        notes.ai_processes
    );
}

/// 90 s of AI inference by two runtimes on the dGPU: ollama.exe with 1 GB local and 8 GB non-local (a model
/// offloaded to shared memory) and llama-server.exe with 6 GB local; then ten idle minutes.
fn two_models() -> Vec<SecondInput> {
    use fixture_common::{add, base, on_dgpu, threaded};
    use perfy_analyze::signals::ProcessGpu;
    const GB: u64 = 1_000_000_000;
    let session: Vec<SecondInput> = (0..90)
        .map(|t| {
            let mut i = base(t);
            i.cpu.busy = Some(0.3);
            i.cpu.busy_core = Some(0.4);
            let offloaded = on_dgpu(
                threaded(1000, "ollama.exe", 1.0, 1.0, 1),
                ProcessGpu {
                    util_compute: 0.6,
                    local_bytes: GB,
                    nonlocal_bytes: 8 * GB,
                    ..ProcessGpu::default()
                },
            );
            let resident = on_dgpu(
                threaded(2000, "llama-server.exe", 1.0, 1.0, 1),
                ProcessGpu {
                    util_compute: 0.6,
                    local_bytes: 6 * GB,
                    ..ProcessGpu::default()
                },
            );
            add(&mut i, [offloaded, resident]);
            if let Some(g) = i.gpus.first_mut() {
                g.local_bytes = Some(16 * GB);
            }
            i
        })
        .collect();
    let mut out = at(&session, 3600);
    out.extend(hold(&base(0), 3600 + 90, 600));
    out
}

/// 90 s of AI inference by ollama.exe, which holds 2 GB of the dGPU's 16 GB, while Defender (MsMpEng.exe) uses more
/// CPU, then ten idle minutes.
fn defender_and_model() -> Vec<SecondInput> {
    use fixture_common::{add, base, on_dgpu, process, threaded};
    use perfy_analyze::signals::ProcessGpu;
    const GB: u64 = 1_000_000_000;
    let session: Vec<SecondInput> = (0..90)
        .map(|t| {
            let mut i = base(t);
            i.cpu.busy = Some(0.3);
            i.cpu.busy_core = Some(0.4);
            let ollama = on_dgpu(
                threaded(1000, "ollama.exe", 1.0, 1.0, 1),
                ProcessGpu {
                    util_compute: 0.6,
                    local_bytes: 2 * GB,
                    ..ProcessGpu::default()
                },
            );
            add(&mut i, [process(3000, "MsMpEng.exe", 6.0), ollama]);
            if let Some(g) = i.gpus.first_mut() {
                g.local_bytes = Some(16 * GB);
            }
            i
        })
        .collect();
    let mut out = at(&session, 3600);
    out.extend(hold(&base(0), 3600 + 90, 600));
    out
}

/// Regression (LE-08, BC-2683): an AI session whose busiest CPU process is Defender: the placement read names
/// ollama.exe as its AI process with its own 2 GB, and the VRAM history files the session under it, not under
/// MsMpEng.exe with the adapter's 16 GB (the history read named Defender, xtask and test binaries as holding 14 GiB).
#[test]
fn the_ai_vram_history_names_the_inference_process_and_its_own_memory() {
    let dir = TestDir::new("workload-ai-vram-process");
    let view = replayed(&dir, &defender_and_model());
    let now = Timestamp::from_secs(T0 + 3 * 3600);
    let (t, notes) =
        telemetry_read(&view, now, &crate::advice_cmd::StressHours::default()).expect("telemetry");
    let ai: Vec<&SessionSummary> = t
        .sessions
        .iter()
        .filter(|s| s.workload == Workload::Ai)
        .collect();
    assert_eq!(ai.len(), 1, "{:?}", t.sessions);
    let busiest = ai.first().and_then(|s| {
        s.top
            .iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(image, _)| image.as_str())
    });
    assert_eq!(
        busiest,
        Some("MsMpEng.exe"),
        "the premise: Defender is busier"
    );
    let close = |bytes: u64| (bytes as f64 - 2.0e9).abs() <= 2.0 * (1u64 << 20) as f64;
    assert!(
        matches!(notes.ai_processes.as_slice(), [p] if p.image == "ollama.exe" && close(p.local_bytes)),
        "{:?}",
        notes.ai_processes
    );
    let entries = view.series().expect("catalogue");
    let inventory = view.latest_inventory().expect("inventory");
    let peaks = crate::advice_cmd::vram_peaks(
        &view,
        &entries,
        inventory.as_ref(),
        &t.sessions,
        &notes.ai_processes,
    )
    .expect("peaks")
    .peaks;
    assert!(
        matches!(peaks.as_slice(), [p] if p.workload == Workload::Ai && p.image == "ollama.exe"
            && close(p.peak_bytes) && p.sessions == 1),
        "{peaks:?}"
    );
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
    // Item 408: the telemetry carries the scan of the GAME seconds; one game, so its median is the window's. The
    // replayed trace has no agent refresh series and no battery: no rate, no power source.
    let g = &t.game_seconds;
    assert!(
        matches!(g.game_headroom.as_slice(), [one] if (one.median - h).abs() < 1e-9),
        "{:?}",
        g.game_headroom
    );
    assert_eq!(g.capped_power, None);
    assert!(
        g.sessions
            .iter()
            .all(|s| s.refresh_hz.is_none() && s.power.is_none())
    );
}

/// The headroom of a window as it was read before item 254: each of the three series over the whole window at
/// once, kept by tick. The reference of the day-by-day read.
fn headroom_of_the_whole_window(
    view: &StoreView,
    entries: &[SeriesEntry],
    from: Timestamp,
    to: Timestamp,
) -> Headroom {
    let sys = EntityKey::system();
    let (Some(h), Some(s), Some(w)) = (
        find(entries, "label.headroom", sys.as_str()),
        find(entries, "label.state", sys.as_str()),
        find(entries, "label.workload", sys.as_str()),
    ) else {
        return (Vec::new(), Vec::new());
    };
    let h = values(view, h, from, to).expect("headroom").0;
    let (s, w) = (
        values(view, s, from, to).expect("state").0,
        values(view, w, from, to).expect("workload").0,
    );
    let capped = f64::from(State::Capped.code());
    let mut by: BTreeMap<u8, Vec<f64>> = BTreeMap::new();
    let mut by_day: BTreeMap<(u8, Date), Vec<f64>> = BTreeMap::new();
    for (t, v) in h {
        if s.get(&t) == Some(&capped)
            && let Some(code) = w
                .get(&t)
                .filter(|c| c.fract() == 0.0 && (0.0..=255.0).contains(*c))
            && v.is_finite()
        {
            let code = *code as u8;
            by.entry(code).or_default().push(v);
            by_day
                .entry((code, Date::of(Timestamp::from_micros(t))))
                .or_default()
                .push(v);
        }
    }
    let overall = by
        .into_iter()
        .filter_map(|(code, v)| Some((Workload::from_code(code)?, upper_median(v)?)))
        .collect();
    let days = by_day
        .into_iter()
        .filter_map(|((code, day), v)| {
            let seconds = u64::try_from(v.len()).unwrap_or(u64::MAX);
            Some(HeadroomDay {
                workload: Workload::from_code(code)?,
                day,
                median: upper_median(v)?,
                seconds,
            })
        })
        .collect();
    (overall, days)
}

/// Item 254 (P-F01): the headroom read one UTC day at a time gives the figures of the read of the whole window, on
/// 6 seeded stores of three days of labels every 30 s: capped runs that cross a midnight, other states, seconds
/// without a state, a workload or a headroom sample, workload values that are no code (a fraction, a code no
/// workload has), and windows that start and end inside a day, on a midnight, before the data and after it.
#[test]
fn the_headroom_read_day_by_day_equals_the_read_of_the_window() {
    use perfy_collect::groups::LABEL_GROUP;
    use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
    use perfy_model::metrics;
    const STEP: i64 = 30;
    let mut capped_seconds = 0usize;
    perfy_testkit::check("headroom-day-by-day", 6, |rng, case| {
        let dir = TestDir::new(&format!("workload-headroom-day-by-day-{case}"));
        let db = dir.join("perfy.db");
        // Few stage commits: the test is about the reads.
        let policy = StagePolicy {
            interval_us: 6 * 3_600_000_000,
            max_pending_samples: 1 << 18,
            ..StagePolicy::default()
        };
        let mut w = Writer::new(open(&db, Access::ReadWrite).expect("open"), policy);
        no_flush(&w);
        let since = Timestamp::from_secs(T0);
        w.register_group(LABEL_GROUP.id, LABEL_GROUP.name, LABEL_GROUP.period_us)
            .expect("group");
        let ids: Vec<_> = ["label.headroom", "label.state", "label.workload"]
            .iter()
            .map(|m| {
                let d = metrics::desc(m, EntityKey::system(), "analytics").expect("series");
                w.register_series(&d, LABEL_GROUP.id, since)
                    .expect("register")
            })
            .collect();
        let (headroom_id, state_id, workload_id) = (ids[0], ids[1], ids[2]);
        let codes = [
            f64::from(Workload::Game.code()),
            f64::from(Workload::Ai.code()),
            f64::from(Workload::Build.code()),
            // No workload has this code, and a fraction is no code.
            250.0,
            1.5,
        ];
        // A run of one state lasts 1 to 40 samples, so that some capped runs cross a midnight.
        let (mut left, mut capped, mut code) = (0u64, false, codes[0]);
        for k in 0..(3 * DAY / STEP) {
            if left == 0 {
                left = 1 + rng.below(40);
                capped = rng.chance(0.6);
                code = codes[usize::try_from(rng.below(5)).unwrap_or(0)];
            }
            left -= 1;
            let state_code = if capped {
                State::Capped.code()
            } else {
                State::Limited.code()
            };
            let value = |v: f64, present: bool| Sample {
                value: present.then_some(v),
                flags: SampleFlags::NONE,
            };
            let mut samples = vec![
                (headroom_id, value(rng.unit_f64(), rng.chance(0.9))),
                (state_id, value(f64::from(state_code), rng.chance(0.95))),
                (workload_id, value(code, rng.chance(0.95))),
            ];
            samples.sort_by_key(|(id, _)| *id);
            w.accept(&GroupFrame {
                group: LABEL_GROUP.id,
                tick: Timestamp::from_secs(T0 + k * STEP),
                samples,
            })
            .map_err(|e| e.to_string())?;
        }
        w.stage().map_err(|e| e.to_string())?;
        drop(w);
        let view = StoreView::open(&db).map_err(|e| e.to_string())?;
        let entries = view.series().map_err(|e| e.to_string())?;
        // The whole data, windows inside it, one over a midnight, one that ends on a midnight, one after the data.
        let windows = [
            (T0 - DAY, T0 + 4 * DAY),
            (
                T0 + rng.range_i64(1, DAY),
                T0 + 2 * DAY + rng.range_i64(1, DAY),
            ),
            (T0 + DAY - 600, T0 + DAY + 600),
            (T0 + rng.range_i64(1, DAY), T0 + 2 * DAY),
            (T0 + 5 * DAY, T0 + 6 * DAY),
        ];
        for (from, to) in windows {
            let (from, to) = (Timestamp::from_secs(from), Timestamp::from_secs(to));
            let whole = headroom_of_the_whole_window(&view, &entries, from, to);
            let by_day = headroom(&view, &entries, from, to)?;
            if whole != by_day {
                return Err(format!(
                    "{from:?}..{to:?}: day by day {by_day:?}, the whole window {whole:?}"
                ));
            }
            capped_seconds += whole
                .1
                .iter()
                .map(|d| usize::try_from(d.seconds).unwrap_or(0))
                .sum::<usize>();
        }
        Ok(())
    });
    // BC-3412: one replayed store holds fewer.
    if perfy_testkit::prop::whole_campaigns() {
        assert!(
            capped_seconds > 10_000,
            "the stores hold capped seconds: {capped_seconds}"
        );
    }
}

/// Item 504 (review 504-correctness-1): values counted by value give the upper median of the values sorted, to the
/// bit: repeated values (stored to 0.001), negatives, zeros of both signs, infinities, NaNs, one value and none.
#[test]
fn values_counted_by_value_give_the_upper_median_of_the_values() {
    perfy_testkit::check("value-counts-upper-median", 1000, |rng, _| {
        let n = rng.below(40) as usize;
        let values: Vec<f64> = (0..n)
            .map(|_| match rng.below(10) {
                0 => -0.0,
                1 => 0.0,
                2 => -(rng.range_i64(0, 2000) as f64) / 1000.0,
                3 => [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -f64::NAN][rng.below(4) as usize],
                4 => f64::from_bits(rng.next_u64()),
                _ => rng.range_i64(0, 1000) as f64 / 1000.0,
            })
            .collect();
        let mut counts = ValueCounts::default();
        for v in &values {
            counts.push(*v);
        }
        let (got, want) = (counts.upper_median(), upper_median(values.clone()));
        if got.map(f64::to_bits) == want.map(f64::to_bits) {
            Ok(())
        } else {
            Err(format!("{values:?}: {got:?} against {want:?}"))
        }
    });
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
        no_flush(&w);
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

/// The X.memory item of `days` days of F5 memory pressure (700 s a day, commit 93 % of 88 GiB) on a
/// machine whose inventory has `memory` items. D-11: a RAM purchase needs 6 days, 3 after the free steps were first
/// advised on the third.
fn memory_advice(
    dir: &TestDir,
    memory: &[(&str, &str)],
    days: i64,
) -> (WorkloadTelemetry, TelemetryItemView) {
    let f5 = traces::f5();
    let view = replayed_with(dir, &daily(&f5[0], days, 700, "blender.exe"), memory);
    let now = Timestamp::from_secs(T0 + days * DAY + 12 * 3600);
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

/// H1-01 (BC-991): the RAM purchase follows the stored daily peaks and the inventory: 2 x 32 GB DDR5 under pressure
/// on 6 days get the RAM step, 2 x 64 GB get no purchase (3 days, the peak fits), and DDR4 gets a DDR4 kit. REL-F06
/// (BC-3151): without a kit size, since the peak is the commit (81.8 GiB, above the 61.8 GiB in use), which overstates
/// the need (it gave "a 2 x 48 GB DDR5 kit (96 GB)" and "a 4 x 32 GB DDR4 kit (128 GB)").
#[test]
fn the_ram_purchase_follows_the_stored_peaks_and_the_installed_memory() {
    let dir = TestDir::new("workload-ram-ddr5");
    let (t, m) = memory_advice(&dir, &TWO_32_DDR5, 6);
    let peaks = t.memory_need.expect("daily peaks");
    assert_eq!(peaks.n, 6, "{peaks:?}");
    let gib = (1u64 << 30) as f64;
    assert!(
        (peaks.typical() as f64 / gib - 81.84).abs() < 0.1,
        "commit 93 % of the 88 GiB limit, above the 61.8 GiB in use: {peaks:?}"
    );
    let text = m.purchase.expect("a purchase");
    assert!(
        text.starts_with(
            "more RAM: a DDR5 kit of matching modules with more than the installed 64.0 GiB DDR5 in 2 modules"
        ),
        "{text}"
    );

    let dir = TestDir::new("workload-ram-128");
    let two_64: Vec<(&str, &str)> = TWO_32_DDR5
        .iter()
        .map(|&(k, v)| (k, if v == "32 GiB" { "64 GiB" } else { v }))
        .collect();
    let (_, m) = memory_advice(&dir, &two_64, 3);
    assert_eq!(m.purchase, None);
    assert!(
        m.notes
            .iter()
            .any(|n| n.starts_with("No RAM purchase: memory use peaked at")),
        "{:?}",
        m.notes
    );

    let dir = TestDir::new("workload-ram-ddr4");
    let ddr4: Vec<(&str, &str)> = TWO_32_DDR5
        .iter()
        .map(|&(k, v)| (k, if v == "DDR5" { "DDR4" } else { v }))
        .collect();
    let (_, m) = memory_advice(&dir, &ddr4, 6);
    let text = m.purchase.expect("a purchase");
    assert!(
        text.starts_with("more RAM: a DDR4 kit of matching modules"),
        "{text}"
    );
}

/// What a reply over the cap of Inputs lines says of the day H1-01 left out ([`reply_with_a_day_left_out`]).
#[derive(Debug, PartialEq)]
struct DayLeftOut {
    /// Whether the evaluation's Inputs paragraph names the day, and whether the reply's Inputs lines still do.
    in_paragraph: bool,
    in_reply_inputs: bool,
    /// X.memory's evidence line that names it, as the reply carries it.
    in_item: Option<String>,
}

/// Items 611 and 559: `days` days of memory pressure (700 s a day from 10:00 UTC, commit 93 % of 88 GiB), each after
/// `idle.0` minutes from 09:00 (`idle.1` on the third day) with one idle base second each, on 2 x 32 GiB of DDR5, with
/// the third day's `mem.commit` chunk (the 4 h block from 08:00, whose extent runs to the day's end, or the day's block
/// once compacted) moved to quarantine, evaluated the day after the last; the reply's Inputs lines take the notes of an
/// events read over both of its caps with refused rows (two of them read back, so kept), which passes their cap of 16.
/// Returns what the reply says of the day, and the day.
fn reply_with_a_day_left_out(name: &str, days: i64, idle: (i64, i64)) -> (DayLeftOut, Date) {
    let dir = TestDir::new(name);
    let f5 = traces::f5();
    let base = fixture_common::base(0);
    let idle_minutes = |d: i64| if d == 2 { idle.1 } else { idle.0 };
    // One second a minute is a minute of memory data for the day-length rule, at a sixtieth of the replay's frames.
    let mut inputs: Vec<SecondInput> = (0..days)
        .flat_map(|d| (0..idle_minutes(d)).map(move |m| (d, m)))
        .flat_map(|(d, m)| hold(&base, d * DAY + 9 * 3600 + m * 60, 1))
        .collect();
    inputs.extend(daily(&f5[0], days, 700, "blender.exe"));
    inputs.sort_by_key(|i| i.t);
    drop(replayed_with(&dir, &inputs, &TWO_32_DDR5));
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    let day = T0 + 2 * DAY;
    // The 4 h block of the day's data, or the day's block when the daily job compacted the day.
    let block = [day + 8 * 3600, day]
        .into_iter()
        .map(Timestamp::from_secs)
        .find(|b| crate::relabel::tests::spoil_chunks(&db, "mem.commit", *b) == 1)
        .expect("the third day's mem.commit chunk");
    {
        let view = StoreView::open(&db).expect("view");
        let entries = view.series().expect("catalogue");
        let e = find(&entries, "mem.commit", "mem").expect("mem.commit");
        let row = view
            .read_series(e.id, block, Timestamp::from_secs(day + DAY))
            .expect("read")
            .corrupt
            .into_iter()
            .find(|c| c.ts == block)
            .expect("the spoiled chunk");
        let conn = open(&db, Access::ReadWrite).expect("open");
        perfy_store::quarantine::move_row(&conn, &row)
            .expect("move")
            .expect("moved");
    }
    let view = StoreView::open(&db).expect("view");
    let now = Timestamp::from_secs(T0 + days * DAY + 12 * 3600);
    let e = crate::advice_cmd::evaluate(&view, now).expect("advice");
    let x = e
        .workload
        .cross
        .iter()
        .find(|i| i.rule.id() == "X.memory")
        .expect("X.memory");
    let item = crate::ipc::advice_wire::telemetry_item(x);
    let inputs = crate::ipc::advice_wire::inputs_lines(
        &e.inputs,
        vec![
            crate::ipc::sessions_wire::events_note(5),
            perfy_wire::advice::refused_events_note(2, None),
            perfy_wire::advice::capped_events_note(12),
        ],
    );
    let date = Date::of(Timestamp::from_secs(day));
    let named = format!("1 day left out ({date})");
    (
        DayLeftOut {
            in_paragraph: e.inputs.contains(&named),
            in_reply_inputs: inputs.iter().any(|l| l.as_str().contains(&named)),
            in_item: item
                .evidence
                .iter()
                .map(|l| l.value.as_str())
                .find(|l| l.contains(&named))
                .map(str::to_owned),
        },
        date,
    )
}

/// Items 611 and 559 (BC-3494, BC-820): X.memory states the day left out of its daily peaks in its own evidence, so
/// that a reply whose Inputs lines pass the cap of 16 still says that the typical peak may be too low. Four days,
/// each with 50 idle minutes before 700 s of memory pressure (over 60 minutes of memory data), the third day's
/// `mem.commit` chunk moved to quarantine: the other three days size the peak; the reply cuts the Inputs line of
/// samples not read, which names the day, and X.memory's evidence names it next to the peak. Before, only that
/// Inputs line named it, and the reply showed the peak of the other days with no word of the day left out.
#[test]
fn x_memory_states_the_day_left_out_of_a_sized_peak_when_the_reply_cuts_its_inputs_line() {
    let (read, date) = reply_with_a_day_left_out("workload-ram-left-out-sized", 4, (50, 50));
    assert_eq!(
        read,
        DayLeftOut {
            in_paragraph: true,
            in_reply_inputs: false,
            in_item: Some(format!(
                "daily peaks of memory use: 1 day left out ({date}) because its memory data could not be read, so the \
                 typical daily peak may be too low"
            )),
        }
    );
}

/// Items 611 and 559: with the only day long enough to give a peak left out, no peak is known; the reply cuts the
/// Inputs line that says so, and X.memory's evidence names the day with the missing peaks. Six days of 700 s of memory
/// pressure (12 minutes of memory data each), the third day also with 50 idle minutes before them and its chunk moved:
/// the block's ticks give 62 minutes not read, so that day counts as a day of 60 minutes or more and the shorter days
/// are left out (review 611-correctness-1). Item 585 cut the moved chunk's span to its block's ticks: without the idle
/// minutes the day counts 12 minutes, as short as the others, which then size the peak
/// (`a_short_day_left_out_of_the_memory_need_leaves_the_other_short_days_their_peaks`); before item 585 the span ran
/// over the block's extent to the day's end (960 minutes) whatever its ticks, and this test needed no idle minutes.
#[test]
fn x_memory_states_the_day_left_out_of_a_peak_not_known_when_the_reply_cuts_its_inputs_line() {
    let (read, date) = reply_with_a_day_left_out("workload-ram-left-out-unsized", 6, (0, 50));
    assert_eq!(
        read,
        DayLeftOut {
            in_paragraph: true,
            in_reply_inputs: false,
            in_item: Some(format!(
                "daily peaks of memory use: 1 day left out ({date}) because its memory data could not be read, so the \
                 typical daily peak is not known"
            )),
        }
    );
}

/// Review 611-correctness-1 (BC-820): X.memory's caveats of its typical daily peak (a day left out, minutes whose
/// process rows did not read) come early in its evidence, so that the wire's cap of 16 evidence lines, which keeps the
/// first 15 of a longer list, keeps them. Memory short in all 8 workloads, on 3 days with 10 min or more, 900 s of it
/// not checked for a stress tool (which decide the verdict, so the item names them), a sized need with one day left
/// out and 12 minutes unread: 18 lines or more. Before, the day's line came after the peak line, 16th of 17, and the
/// wire replaced it with "... and 2 more".
#[test]
fn x_memory_keeps_the_caveats_of_its_peak_when_the_wire_cuts_its_evidence() {
    use perfy_analyze::advice::workload_rules::{WorkloadInputs, evaluate};
    let now = T0 + 8 * DAY;
    let day = |n: i64| Date::of(Timestamp::from_secs(now - (n + 1) * DAY));
    let mem = ResourceRef::new(ResourceKind::Mem, "");
    let agg = |w: Workload, n: i64, on: u64| DayAggregate {
        workload: w,
        day: day(n),
        seconds: 3600,
        confidence_sum: 0.8 * 3600.0,
        confidence_n: 3600,
        states: vec![(State::Limited, 3600)],
        dominant: Vec::new(),
        on: vec![(mem.clone(), on)],
        tags: Vec::new(),
        overlaps: None,
    };
    let mut days: Vec<DayAggregate> = (0..3).map(|n| agg(Workload::Ai, n, 900)).collect();
    for w in [
        Workload::Vr,
        Workload::Game,
        Workload::Build,
        Workload::Render,
        Workload::Vm,
        Workload::Media,
        Workload::Other,
    ] {
        days.push(agg(w, 0, 60));
    }
    // Without the 900 s not checked, the first day keeps 7 × 60 s, under 10 min: 2 days, so they decide the verdict.
    let not_checked = CrossDay {
        workload: Workload::Ai,
        day: day(0),
        stress_seconds: 0,
        stress_mem_on: 0,
        stress_commit_on: 0,
        stress_cpu_on: 0,
        stress_thermal: 0,
        stress_deficit: 0,
        thermal_read: 0,
        thermal_deficit: 0,
        stress_power: [0; 4],
        power_read: 0,
        power_unread: 0,
        thermal_power_unread: 0,
        probable_read: 0,
        probable_temp: 0,
        unchecked: Unchecked {
            mem_on: 900,
            mem_hours: 1 << 10,
            ..Unchecked::default()
        },
    };
    let gib = 1u64 << 30;
    let t = WorkloadTelemetry {
        days,
        versions: vec![1],
        cross_days: vec![not_checked],
        memory_need: Peaks::of(&[
            (Timestamp::from_secs(now - DAY), 70 * gib),
            (Timestamp::from_secs(now - 2 * DAY), 60 * gib),
        ]),
        memory_need_days_left_out: vec![day(4)],
        memory_need_minutes_unread: 12,
        ..WorkloadTelemetry::empty(
            Timestamp::from_secs(now - 7 * DAY),
            Timestamp::from_secs(now),
        )
    };
    let facts = perfy_analyze::advice::PlatformFacts::builtin();
    let a = evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(now),
        telemetry: &t,
        day0: None,
        inventory: None,
        facts: &facts,
        history: None,
        power_limits: None,
    });
    let x = a
        .cross
        .iter()
        .find(|i| i.rule.id() == "X.memory")
        .expect("X.memory");
    let wire = crate::ipc::advice_wire::telemetry_item(x);
    let kept: Vec<&str> = wire.evidence.iter().map(|l| l.value.as_str()).collect();
    let day_line = format!(
        "daily peaks of memory use: 1 day left out ({}) because its memory data could not be read, so the typical \
         daily peak may be too low",
        day(4)
    );
    let minutes_line = "daily peaks of memory use: 12 of the days' highest minutes left out because their process \
                        rows could not be read to tell whether a stress tool ran, so the typical daily peak may be \
                        too low";
    assert_eq!(
        (
            x.evidence.len() > perfy_wire::advice::MAX_EVIDENCE,
            kept.contains(&day_line.as_str()),
            kept.contains(&minutes_line),
        ),
        (true, true, true),
        "{kept:#?}"
    );
}

/// Item 611 (review 611-robustness-1, BC-820): X.memory states in its own evidence the minutes that H1-01's peak walk
/// skipped because their process rows did not read, as it states the days left out: the Inputs line that names them
/// is an optional line, which the reply's cap of Inputs lines cuts first. Four days of 50 idle minutes and 700 s of
/// memory pressure; the process rows of the third day's block from 08:00 do not read (an injected fault), so none of
/// that day's minutes is a peak candidate and the other days size the peak. Before, only that Inputs line named them.
#[test]
fn x_memory_states_the_peak_minutes_whose_process_rows_did_not_read() {
    let dir = TestDir::new("workload-ram-minutes-unread");
    let f5 = traces::f5();
    let base = fixture_common::base(0);
    let mut inputs: Vec<SecondInput> = (0..4)
        .flat_map(|d| (0..50).map(move |m| (d, m)))
        .flat_map(|(d, m)| hold(&base, d * DAY + 9 * 3600 + m * 60, 1))
        .collect();
    inputs.extend(daily(&f5[0], 4, 700, "blender.exe"));
    inputs.sort_by_key(|i| i.t);
    let view = replayed_with(&dir, &inputs, &TWO_32_DDR5);
    let now = Timestamp::from_secs(T0 + 4 * DAY + 12 * 3600);
    let hour = (T0 + 2 * DAY + 10 * 3600).div_euclid(3600);
    let e = crate::advice_cmd::evaluate_bounded(
        &view,
        now,
        None,
        &crate::advice_cmd::StressHours::default().failing_at(hour),
    )
    .expect("advice");
    let x = e
        .workload
        .cross
        .iter()
        .find(|i| i.rule.id() == "X.memory")
        .expect("X.memory");
    let wire = crate::ipc::advice_wire::telemetry_item(x);
    let line = wire
        .evidence
        .iter()
        .map(|l| l.value.as_str())
        .find(|l| l.contains("of the days' highest minutes left out"));
    assert_eq!(
        line.map(|l| l.ends_with(
            " left out because their process rows could not be read to tell whether a stress tool ran, so the \
             typical daily peak may be too low"
        )),
        Some(true),
        "{:#?}",
        wire.evidence
    );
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

/// The "now" of the stores of [`heavy_store`], in seconds since 1970.
const HEAVY_NOW: i64 = T0 + 30 * DAY;

/// [`heavy_store`] of a week of pressure without game hours or old sessions (`heavy_store(_, 0, 0, 7)`), copied into
/// `dir` from its template (BC-3333: built once per build of the test binary, [`perfy_testkit::template`], its log
/// folded first); its tests run in the nextest test group `heavy-week`.
fn heavy_week(dir: &TestDir) -> (StoreView, Timestamp) {
    perfy_testkit::template::copy_into("heavy-week", &["heavy-week"], dir.path(), |into| {
        let built = TestDir::new("heavy-week");
        drop(heavy_store(&built, 0, 0, 7));
        crate::relabel::tests::copy_folded(
            &built.join("data").join(crate::datadir::DB_FILE),
            &into.join(crate::datadir::DB_FILE),
        );
    });
    (
        StoreView::open(&dir.join(crate::datadir::DB_FILE)).expect("view"),
        Timestamp::from_secs(HEAVY_NOW),
    )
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
    let now = HEAVY_NOW;
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data directory");
    let conn = open(&db, Access::ReadWrite).expect("open");
    let policy = StagePolicy {
        interval_us: 600_000_000,
        max_pending_samples: 1 << 18,
        ..StagePolicy::default()
    };
    let mut w = Writer::new(conn, policy);
    no_flush(&w);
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
        run_render: false,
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
        game: None,
        fps_capped: None,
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
            game: s.game,
            fps_capped: None,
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

/// Item 597 (BC-911): over `labels::MAX_ROWS` sessions and episodes in the window, the Advice's Inputs lines say how
/// many older rows the store did not read.
#[test]
fn the_inputs_lines_name_the_session_and_episode_rows_left_out() {
    let n = perfy_store::labels::MAX_ROWS + 1;
    let dir = crate::timeline::tests::many_label_rows("workload-row-cap", n);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let now = Timestamp::from_secs(T0 + i64::try_from(n).expect("fits") * 60);
    let (_, notes) =
        telemetry_read(&view, now, &crate::advice_cmd::StressHours::default()).expect("telemetry");
    let text = notes_lines(&notes);
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("  stored rows:"))
        .collect();
    // One line for both tables (review 597-robustness-1).
    assert_eq!(
        lines,
        [
            "  stored rows: workload sessions: the newest 10000 of the window read, 1 older left out; limiter \
             episodes: the newest 10000 of the window read, 1 older left out",
        ]
    );
}

/// Item 597, review 597-tests-4: the session and episode rows of the window that do not decode reach the Inputs line
/// from the telemetry's reads, named apart from those the cap left out.
#[test]
fn the_inputs_lines_name_the_session_and_episode_rows_that_did_not_decode() {
    let dir = crate::timeline::tests::one_session_and_episode_not_decoding("workload-rows-corrupt");
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let (_, notes) = telemetry_read(
        &view,
        Timestamp::from_secs(T0 + 180),
        &crate::advice_cmd::StressHours::default(),
    )
    .expect("telemetry");
    assert_eq!(
        notes_lines(&notes),
        "  stored rows: workload sessions: 1 stored row that did not decode left out; limiter episodes: 1 stored \
         row that did not decode left out\n"
    );
}

/// Item 597: the older rows and those that did not decode of one table share its part of the line.
#[test]
fn the_inputs_line_names_the_older_rows_and_those_that_did_not_decode_together() {
    let text = notes_lines(&ReadNotes {
        sessions_left: crate::timeline::RowsLeftOut {
            older: 12,
            corrupt: 2,
        },
        ..ReadNotes::default()
    });
    assert_eq!(
        text,
        "  stored rows: workload sessions: the newest 10000 of the window read, 12 older left out, 2 stored rows that \
         did not decode left out\n"
    );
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
            not_read: UnreadSeconds {
                seconds: 3600,
                cause: Some(
                    "gpu.proc.first.local: the block of 2026-10-04T00:00:00Z does not decode (bad checksum)"
                        .to_owned(),
                ),
            },
        },
        game_vram_error: Some("read: database is locked".to_owned()),
        minutes: MinutesRead {
            hours: 48,
            not_checked: 1,
            unreadable: 0,
            error: None,
            days_not_checked: 7,
            ..MinutesRead::default()
        },
        memory_need_error: None,
        scan: ScanRead {
            hours: 168,
            read: 48,
            unreadable: 1,
            error: Some("labels: disk I/O error".to_owned()),
            clock_error: Some(
                "clocks: cpu.tctl: the block of 2026-10-04T00:00:00Z does not decode (bad checksum)"
                    .to_owned(),
            ),
            clocks_left: 2,
            limits_left: 1,
            power_held: 0,
            not_checked: 0,
            power_bound: 0,
        },
        cool: CoolRead {
            error: Some("clocks: disk I/O error".to_owned()),
            ..CoolRead::default()
        },
        ai_processes: Vec::new(),
        ai_not_read: UnreadSeconds {
            seconds: 7200,
            cause: Some(
                "gpu.proc.first.local: the block of 2026-10-04T00:00:00Z does not decode (bad checksum)"
                    .to_owned(),
            ),
        },
        ai_offload_not_read: UnreadSeconds {
            seconds: 1800,
            cause: Some(
                "label.tags: the block of 2026-10-04T00:00:00Z does not decode (bad checksum)".to_owned(),
            ),
        },
        game_seconds_error: Some("labels: disk I/O error".to_owned()),
        game_displays: DisplaysRead {
            error: Some("inventory: disk I/O error".to_owned()),
            skipped: 2,
            skipped_reason: Some("invalid data: inventory snapshot version".to_owned()),
            cut_before: Some(Timestamp::from_secs(1_790_000_000)),
            days_left_out: 2,
            left_out_cause: Some(
                "label.workload: the block of 2026-10-04T00:00:00Z does not decode and was moved to quarantine \
                 (bad checksum)"
                    .to_owned(),
            ),
        },
        ai_vram_not_read: UnreadSeconds {
            seconds: 600,
            cause: Some(
                "gpu.vram.dedicated: the block of 2026-10-04T00:00:00Z does not decode (bad checksum)"
                    .to_owned(),
            ),
        },
        nvme_temp_not_read: UnreadSeconds {
            seconds: 300,
            cause: Some(
                "disk.temp: the block of 2026-10-04T00:00:00Z does not decode (bad checksum)".to_owned(),
            ),
        },
        nvme_throttle_not_read: UnreadSeconds {
            seconds: 900,
            cause: Some(
                "disk.throttle.time: the block of 2026-10-04T00:00:00Z does not decode (bad checksum)"
                    .to_owned(),
            ),
        },
        // Item 597: their lines are checked by `the_inputs_lines_name_the_session_and_episode_rows_left_out`.
        sessions_left: Default::default(),
        episodes_left: Default::default(),
    };
    let text = notes_lines(&notes);
    // Item 530 (BC-977): the seconds the H1-03 peaks and the NVMe reads left out, as parts of the one Inputs line of
    // samples not read (review 530-tests-5), not lines of their own.
    assert_eq!(
        not_read_parts(&notes),
        [
            "dedicated GPU memory during the AI sessions: 600 s (gpu.vram.dedicated: the block of \
             2026-10-04T00:00:00Z does not decode (bad checksum))",
            "temperature of the NVMe drives in their thermal episodes: 300 s (disk.temp: the block of \
             2026-10-04T00:00:00Z does not decode (bad checksum))",
            "thermal-management time of the NVMe drives: 900 s of their thermal episodes, those episodes counted by \
             their length (disk.throttle.time: the block of 2026-10-04T00:00:00Z does not decode (bad checksum))",
        ]
    );
    assert!(
        !text.contains("dedicated GPU memory") && !text.contains("NVMe"),
        "{text}"
    );
    assert!(not_read_parts(&ReadNotes::default()).is_empty());
    // Item 514 (BC-977): the seconds the slice readers left out, a block of a series they read not decoding; and what
    // the clock read errors left out (BC-132: "the item gives no clocks" was true only when every block failed).
    for line in [
        "GPU memory of the games' main processes: 3600 s of their sessions not read, left out \
         (gpu.proc.first.local: the block of 2026-10-04T00:00:00Z does not decode (bad checksum))\n",
        "GPU memory of the AI processes: 7200 s of the AI sessions not read, left out (gpu.proc.first.local: the \
         block of 2026-10-04T00:00:00Z does not decode (bad checksum))\n",
        "GPU memory of the AI processes while offloaded: 1800 s of the AI sessions whose tags were not read, left out \
         (label.tags: the block of 2026-10-04T00:00:00Z does not decode (bad checksum))\n",
        "CPU clocks at the thermal limit: read error (clocks: cpu.tctl: the block of 2026-10-04T00:00:00Z does not \
         decode (bad checksum)); the clocks of 2 scanned 4 h blocks left out; the temperature limits of 1 scanned \
         4 h block left out\n",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    // R483-F3: why the monitors of the games' displays are not known.
    for line in [
        "monitors of the games' displays (inventory history): read error (inventory: disk I/O error); no display's \
         EDID facts are read for the games",
        "monitors of the games' displays: more than 1000 inventory snapshots in the window, the newest read; the \
         displays of the GAME seconds before 2026-09-21T14:13:20Z are not identified",
        // Item 519 (BC-3329): with why the newest of them was refused.
        "monitors of the games' displays: 2 inventory snapshots that did not decode left out (the newest: invalid \
         data: inventory snapshot version)",
        // Item 529 (review 529-robustness-1): the days a block whose samples are unknown left out of the GAME seconds.
        "GAME seconds (refresh rate Windows ran, power source, headroom per game): 2 days left out, a block of their \
         labels or readings did not read (label.workload: the block of 2026-10-04T00:00:00Z does not decode and was \
         moved to quarantine (bad checksum))",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    assert!(
        text.contains("cool-start clock of the CPU: read error (clocks: disk I/O error)"),
        "{text}"
    );
    assert!(
        text.contains(
            "GAME seconds (refresh rate Windows ran, power source, headroom per game): read error (labels: disk I/O \
             error)"
        ),
        "{text}"
    );
    assert_eq!(cool_line(&notes.cool), "", "the error line names it");
    // Item 514 (BC-977, BC-2509): the runs left out because a stored block around their start does not decode.
    let cool = CoolRead {
        since: Some(Timestamp::from_secs(1_790_000_000)),
        runs: 7,
        read: 4,
        cool: 2,
        not_read: 3,
        not_read_cause: Some(
            "cpu.tctl: the block of 2026-10-04T00:00:00Z does not decode (bad checksum)".to_owned(),
        ),
        ..CoolRead::default()
    };
    assert_eq!(
        cool_line(&cool),
        "  cool-start clock of the CPU: first 10 s of 4 of 7 all-core runs since 2026-09-21 (at most 100), 2 \
         started at least 15 °C below the temperature limit: none (fewer than 5); 3 runs not read, left out \
         (cpu.tctl: the block of 2026-10-04T00:00:00Z does not decode (bad checksum))\n"
    );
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
        text.contains(
            "daily memory peaks: the peaks of 7 days not checked for a stress tool, so the RAM need is not sized \
             (process rows read for 48 h, at most 48)"
        ),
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
    let (view, now) = heavy_week(&dir);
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
            clocks_left: 0,
            limits_left: 0,
            power_held: 0,
            power_bound: 0,
            not_checked: 0,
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
            days_not_checked: 0,
            ..MinutesRead::default()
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
    // BOUND-FOLLOW: the evaluation's readers of process rows share one bound of block reads.
    let shared = crate::advice_cmd::StressHours::default();
    telemetry_read(&view, now, &shared).expect("telemetry");
    assert!(
        shared.blocks() <= crate::advice_cmd::STRESS_BLOCKS_MAX,
        "{} block reads",
        shared.blocks()
    );
}

/// BOUND-FOLLOW (next step 45): once the evaluation's bound of block reads is spent, the cross scan leaves the
/// hours it could not read out as "not checked" (their estimate comes from the rollups) instead of reading more.
#[test]
fn the_cross_scan_stops_at_the_evaluations_bound_of_block_reads() {
    let dir = TestDir::new("workload-cross-scan-budget");
    let (view, now) = heavy_week(&dir);
    let shared = crate::advice_cmd::StressHours::with_budget(2);
    let (_, notes) = telemetry_read(&view, now, &shared).expect("telemetry");
    assert_eq!(shared.blocks(), 2);
    assert_eq!(
        (notes.scan.read, notes.scan.not_checked),
        (8, MAX_SCAN_HOURS - 8),
        "two 4 h blocks read: {:?}",
        notes.scan
    );
    // The scan's own line counts only the hours beyond its bound of 48; the 40 of the evaluation's bound are named
    // once, by the evaluation's line.
    let text = notes_lines(&notes);
    assert!(
        text.contains(
            "120 of 168 hours with memory pressure or a thermal or power limit not checked"
        ),
        "{text}"
    );
    assert!(
        crate::advice_cmd::stress_bound_line(&shared).contains("2 four-hour blocks read"),
        "{}",
        crate::advice_cmd::stress_bound_line(&shared)
    );
}

/// N4-COL-01 (BC-975, BC-2686): the readers without a fallback read their process rows first, D4 then H1-01, so that
/// the readers after them cannot spend their share of the evaluation's bound of block reads. On 14 days of pressure
/// (each day's peak in its first block): with 7 blocks, D4 reads its 7 days' peaks and keeps the verdict of an
/// unbounded read, where H1-01 (oldest day first) or the cross scan (the earliest 48 hours) would spend the 7 on the
/// days before D4's window; with 24, H1-01 still sizes the need after D4's 17 reads, where the cross scan would take
/// the 7 left. With no block read at all, D4 says that it does not know, never that the pressure does not recur.
#[test]
fn d4_and_the_memory_need_keep_their_reads_when_the_cross_scan_could_spend_the_bound() {
    use perfy_analyze::advice::{Check, RuleId, State as Verdict};
    let dir = TestDir::new("workload-advice-d4-first");
    let (view, now) = heavy_store(&dir, 0, 0, 14);
    let evaluate = |budget: usize| {
        let shared = crate::advice_cmd::StressHours::with_budget(budget);
        let e = crate::advice_cmd::evaluate_bounded(&view, now, None, &shared).expect("advice");
        let item = e.day0.item(RuleId::D4, Check::DayZero).expect("D4").clone();
        (item.state, item.summary, e.inputs)
    };
    let unbounded = evaluate(usize::MAX);
    assert_ne!(
        unbounded.0,
        Verdict::InsufficientEvidence,
        "{}",
        unbounded.1
    );
    let d4_first = evaluate(7);
    assert_eq!((&d4_first.0, &d4_first.1), (&unbounded.0, &unbounded.1));
    let need = "so the RAM need is not sized";
    assert!(!unbounded.2.contains(need), "{}", unbounded.2);
    assert!(
        d4_first.2.contains(need),
        "D4 took the 7 reads: {}",
        d4_first.2
    );
    let need_next = evaluate(24).2;
    assert!(!need_next.contains(need), "{need_next}");
    let starved = evaluate(0);
    assert_eq!(starved.0, Verdict::InsufficientEvidence, "{}", starved.1);
    assert!(
        starved
            .1
            .contains("were not checked for a running stress test"),
        "{}",
        starved.1
    );
}

/// Item 611 (review 611-correctness-1): a day left out counts for the day-length rule. Two days of memory data, the
/// first with 2 h (a full day, at least `DAY_MIN_MINUTES` minutes), the second with 5 minutes after a boot: intact, the
/// short day is left out and the full day gives the one peak. With the full day's `mem.commit` block spoiled, that day
/// is left out and the short day is still not a day of the peaks, so no need is sized and the line says so; before
/// the review fix the 5 minutes sized the need. The rule counts minutes that hold data, so the 2 h hold a tick every
/// 30 s: 240 replayed ticks instead of 7 200, which took 10 s (item 601).
#[test]
fn a_full_day_left_out_of_the_memory_need_still_leaves_out_the_short_days() {
    let base = fixture_common::base(0);
    let mut inputs: Vec<SecondInput> = hold(&base, 10 * 3600, 2 * 3600)
        .into_iter()
        .step_by(30)
        .collect();
    inputs.extend(hold(&base, DAY + 10 * 3600, 300));
    let dir = TestDir::new("workload-memory-need-short-day");
    let view = replayed(&dir, &inputs);
    let now = Timestamp::from_secs(T0 + DAY + 12 * 3600);
    let entries = view.series().expect("catalogue");
    let from = Timestamp::from_micros(now.micros() - WORKLOAD_DAYS * DAY_US);
    let need = |view: &StoreView| {
        let shared = crate::advice_cmd::StressHours::default();
        memory_need(view, &entries, from, now, &shared).expect("read")
    };
    let (intact, _) = need(&view);
    assert_eq!(intact.map(|p| p.n), Some(1), "the full day's peak only");
    drop(view);
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    let spoiled: usize = (0..6)
        .map(|b| {
            crate::relabel::tests::spoil_chunks(
                &db,
                "mem.commit",
                Timestamp::from_secs(T0 + b * 4 * 3600),
            )
        })
        .sum();
    assert!(spoiled > 0, "the first day's mem.commit chunks");
    let view = StoreView::open(&db).expect("view");
    let (peaks, read) = need(&view);
    let text = not_read_parts(&ReadNotes {
        minutes: read.clone(),
        ..ReadNotes::default()
    })
    .join("\n");
    assert_eq!(
        (
            peaks.map(|p| p.n),
            read.days_left_out,
            text.contains("1 day left out") && text.contains("so the RAM need is not sized"),
        ),
        (None, vec![Date::of(Timestamp::from_secs(T0))], true),
        "{text}"
    );
}

/// Items 611 and 585: a day left out counts for the day-length rule by the minutes its block held ticks, not by the
/// block's extent. Two days of memory data, the first with 10 minutes, the second with 5 minutes after a boot: intact,
/// neither has 60 minutes and both give a peak. With the first day's `mem.commit` block spoiled, that day is left out;
/// its span covers the block's 600 ticks, the last holding the query's gap join of 60 s (659 s, 10 minutes not read),
/// so it is no day of 60 minutes or more, and the short day still gives the peak, the need sized from the other days.
/// Before item 585 the span ran over the block's extent, from 08:00 to the day's end (960 minutes), so the day counted
/// as one of 60 minutes or more and no need was sized.
#[test]
fn a_short_day_left_out_of_the_memory_need_leaves_the_other_short_days_their_peaks() {
    let base = fixture_common::base(0);
    let mut inputs = hold(&base, 10 * 3600, 600);
    inputs.extend(hold(&base, DAY + 10 * 3600, 300));
    let dir = TestDir::new("workload-memory-need-short-day-left-out");
    let view = replayed(&dir, &inputs);
    let now = Timestamp::from_secs(T0 + DAY + 12 * 3600);
    let entries = view.series().expect("catalogue");
    let from = Timestamp::from_micros(now.micros() - WORKLOAD_DAYS * DAY_US);
    let need = |view: &StoreView| {
        let shared = crate::advice_cmd::StressHours::default();
        memory_need(view, &entries, from, now, &shared).expect("read")
    };
    let (intact, _) = need(&view);
    assert_eq!(intact.map(|p| p.n), Some(2), "both short days give a peak");
    drop(view);
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    let spoiled: usize = (0..6)
        .map(|b| {
            crate::relabel::tests::spoil_chunks(
                &db,
                "mem.commit",
                Timestamp::from_secs(T0 + b * 4 * 3600),
            )
        })
        .sum();
    assert!(spoiled > 0, "the first day's mem.commit chunks");
    let view = StoreView::open(&db).expect("view");
    let (peaks, read) = need(&view);
    assert_eq!(
        (
            peaks.map(|p| p.n),
            read.days_left_out,
            read.left_out_need,
            read.not_read.seconds,
        ),
        (
            Some(1),
            vec![Date::of(Timestamp::from_secs(T0))],
            LeftOutNeed::Sized,
            659,
        )
    );
}

/// Item 611 (review 611-tests-1): the part of the samples not read names at most three of the days left out of a need
/// sized from the other days, then counts the others, and says the peak may have fallen on those days.
#[test]
fn the_part_of_a_need_sized_without_five_days_names_three_and_counts_the_others() {
    let day = |n: i64| Date::of(Timestamp::from_secs(T0 + n * 86_400));
    let mut minutes = MinutesRead {
        days_left_out: (0..5).map(day).collect(),
        left_out_need: LeftOutNeed::Sized,
        ..MinutesRead::default()
    };
    minutes.not_read.add(
        5 * 86_400,
        Some("mem.commit: the block of ... was moved to quarantine"),
    );
    let parts = not_read_parts(&ReadNotes {
        minutes,
        ..ReadNotes::default()
    });
    assert_eq!(
        parts,
        [format!(
            "daily memory peaks over the last 30 days: 432000 s, 5 days left out ({}, {}, {} and 2 more), so the RAM \
             need is sized from the other days and may be too low if the peak fell on those days (mem.commit: the \
             block of ... was moved to quarantine)",
            day(0),
            day(1),
            day(2)
        )]
    );
}

/// N4-COL-01 (BC-2686): a peak minute that the bound of block reads leaves unchecked gives no memory need at all (the
/// purchase is not sized), never the peaks of the days that were checked; the Inputs line says so.
#[test]
fn a_memory_peak_not_checked_for_a_stress_tool_leaves_the_need_unsized() {
    let dir = TestDir::new("workload-memory-need-bound");
    let (view, now) = heavy_store(&dir, 0, 0, 2);
    let entries = view.series().expect("catalogue");
    let from = Timestamp::from_micros(now.micros() - WORKLOAD_DAYS * DAY_US);
    let need = |budget: usize| {
        let shared = crate::advice_cmd::StressHours::with_budget(budget);
        memory_need(&view, &entries, from, now, &shared).expect("read")
    };
    let (all, _) = need(usize::MAX);
    assert_eq!(all.map(|p| p.n), Some(2));
    let (peaks, read) = need(1);
    assert!(peaks.is_none(), "{peaks:?}");
    assert_eq!(read.days_not_checked, 1, "{read:?}");
    let text = notes_lines(&ReadNotes {
        minutes: read,
        ..ReadNotes::default()
    });
    assert!(
        text.contains(
            "the peaks of 1 day not checked for a stress tool, so the RAM need is not sized"
        ),
        "{text}"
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
        overlaps_counted: true,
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
        overlaps_counted: true,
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
        no_flush(&w);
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
        overlaps_counted: true,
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

/// Item 463: an hour whose only stress-relevant seconds are `clock_deficit` (a stress tool without the processor's
/// temperature has no `thermal_limit` second) ranks before the power-limited hours, so it is read.
#[test]
fn a_clock_deficit_hour_is_read_before_the_power_limited_hours() {
    let bucket = |index: usize, tag: Tag, seconds: u32| LabelBucket {
        index,
        seconds: 60,
        tags: vec![(tag as u8, seconds)],
        ..LabelBucket::default()
    };
    let mut rollups: Vec<LabelRollup> = (0..3)
        .map(|d| LabelRollup {
            level: Level::L1,
            day: Timestamp::from_secs(T0 + d * DAY),
            resources: Vec::new(),
            buckets: (0..20).map(|h| bucket(h * 60, Tag::Pl1Limit, 60)).collect(),
            overlaps_counted: true,
        })
        .collect();
    rollups[2]
        .buckets
        .push(bucket(22 * 60, Tag::ClockDeficit, 10));
    let deficit_hour = (T0 + 2 * DAY + 22 * 3600) * 1_000_000;
    let (hours, all) = scan_hours(&rollups);
    assert_eq!((all, hours.first().copied()), (61, Some(deficit_hour)));
    // Review R472: the `clock_deficit` seconds rank after MEM ON, COMMIT ON and `thermal_limit`, so 60 hours of
    // builds whose clock falls do not push a short thermal hour (a stress tool's, 10 s) out of the scan.
    let mut builds: Vec<LabelRollup> = (0..3)
        .map(|d| LabelRollup {
            level: Level::L1,
            day: Timestamp::from_secs(T0 + d * DAY),
            resources: Vec::new(),
            buckets: (0..20)
                .map(|h| bucket(h * 60, Tag::ClockDeficit, 60))
                .collect(),
            overlaps_counted: true,
        })
        .collect();
    builds[2]
        .buckets
        .push(bucket(22 * 60, Tag::ThermalLimit, 10));
    let (hours, _) = scan_hours(&builds);
    assert_eq!(hours.first().copied(), Some(deficit_hour));
}

/// Item 463 (review 447, B2-03): three days of a stress tool (prime95.exe) whose clock falls 12 % without the
/// processor's temperature: the scan counts its seconds with `clock_deficit` as the stress tool's, which the day's
/// tag then loses (before, it counted none).
#[test]
fn the_clock_deficit_of_a_stress_tool_is_counted_as_its_own() {
    let inputs: Vec<SecondInput> = (0..3)
        .flat_map(|d| {
            let start = d * DAY + 10 * 3600;
            run_under(&plateau_run(start, false), start, (960, "prime95.exe"))
        })
        .collect();
    let dir = TestDir::new("workload-cross-stress-deficit");
    let (t, _) = cross_items(&dir, &inputs, 3);
    let deficit: u64 = t.cross_days.iter().map(|c| c.stress_deficit).sum();
    assert!(deficit >= 3 * 600, "{:?}", t.cross_days);
}

/// The seconds of `run` from `start` (seconds since `T0`), with the process `image` (8 GiB) running as `pid` (one
/// PID per image: the store keeps the image of an instance's first rows).
fn run_under(run: &[SecondInput], start: i64, (pid, image): (u32, &str)) -> Vec<SecondInput> {
    run.iter()
        .enumerate()
        .map(|(k, s)| {
            let mut i = s.clone();
            let mut p = fixture_common::process(pid, image, 2.0);
            p.private_bytes = 8 << 30;
            fixture_common::add(&mut i, [p]);
            i.t = Timestamp::from_secs(T0 + start + k as i64);
            i
        })
        .collect()
}

/// F5's memory pressure (commit at 93 % of its limit) with blender.exe, not a stress tool, holding 8 GiB.
fn pressure_under_blender() -> SecondInput {
    let mut pressure = traces::f5()[0].clone();
    let mut p = fixture_common::process(951, "blender.exe", 2.0);
    p.private_bytes = 8 << 30;
    fixture_common::add(&mut pressure, [p]);
    pressure
}

/// A weakly cooled all-core run: 95 °C from its 15th second, the clock 11 % below its first seconds.
fn weak_run(n: i64) -> Vec<SecondInput> {
    traces::cooling_run(n, |t| Some(if t < 15 { 5400.0 } else { 4800.0 }))
}

/// The store of the delta review F probe P1d (N4-DSR-F-01) with the given durations, in seconds: a machine at its
/// commit limit in every 4 h block of the last week (`block` s of F5 at 01, 05, 09, 13, 17 and 21 h under
/// blender.exe), its daily memory peak at 02:00 on days 0 to 5 (`peak` s), and on days 3 to 5 a weakly cooled
/// all-core run of `occt` s at 10:00 under OCCT.exe. Replayed one UTC day per run into one data folder (one replay of
/// the long sparse trace lost its middle days in the review's harness). Returns the view and "now".
fn p1d_store(dir: &TestDir, (peak, occt, block): (i64, i64, i64)) -> (StoreView, Timestamp) {
    let pressure = pressure_under_blender();
    let weak = weak_run(occt);
    let db = dir.join("data").join(crate::datadir::DB_FILE);
    std::fs::create_dir_all(dir.join("data")).expect("data directory");
    {
        let conn = open(&db, Access::ReadWrite).expect("open");
        let mut w = Writer::resume(conn, StagePolicy::default()).expect("writer");
        no_flush(&w);
        let snapshot = Snapshot::new(Timestamp::from_secs(T0 - 1), synth::reference_facts())
            .expect("snapshot");
        w.record_inventory(&snapshot).expect("inventory");
    }
    for d in 0..13i64 {
        let mut inputs = Vec::new();
        if d <= 5 {
            inputs.extend(hold(&pressure, d * DAY + 2 * 3600, peak));
        }
        if (3..=5).contains(&d) {
            inputs.extend(run_under(&weak, d * DAY + 10 * 3600, (950, "OCCT.exe")));
        }
        for h in [1i64, 5, 9, 13, 17, 21] {
            let at = d * DAY + h * 3600;
            if (5 * DAY + 12 * 3600..12 * DAY + 12 * 3600).contains(&at) {
                inputs.extend(hold(&pressure, at, block));
            }
        }
        inputs.sort_by_key(|i| i.t);
        if inputs.is_empty() {
            continue;
        }
        let trace = write_trace(dir, &inputs);
        assert_eq!(replay(dir, &trace), db);
        std::fs::remove_file(&trace).expect("trace removed");
    }
    (
        StoreView::open(&db).expect("view"),
        Timestamp::from_secs(T0 + 12 * DAY + 12 * 3600),
    )
}

/// The P1d checks: unbounded, the OCCT seconds are left out and there is no X.cooling, as before the fix; with the
/// default bound of 48 block reads, D4 (42 blocks) and H1-01 (6) spend it and the cross scan is refused the three
/// OCCT hours, whose seconds count as the rollups give them: X.cooling holds only on hours not checked for a stress
/// tool, so it is an early signal that names them, with no purchase (before the fix: a cooler at confidence High).
fn p1d_checks(view: &StoreView, now: Timestamp) {
    let cooling = |budget: usize| {
        let shared = crate::advice_cmd::StressHours::with_budget(budget);
        let e = crate::advice_cmd::evaluate_bounded(view, now, None, &shared).expect("advice");
        let item = e
            .workload
            .cross
            .iter()
            .find(|i| i.rule.id() == "X.cooling")
            .cloned();
        (item, shared.refused())
    };
    let (unbounded, refused) = cooling(usize::MAX);
    assert_eq!(refused, 0);
    assert!(unbounded.is_none(), "{unbounded:?}");
    let (bounded, refused) = cooling(crate::advice_cmd::STRESS_BLOCKS_MAX);
    assert_eq!(refused, 3, "the three OCCT hours");
    let item = bounded.expect("X.cooling from the seconds not checked");
    // 247 (DEC-204): the replay's processor boosts to its temperature limit by design and its loss is under 15 %, so
    // the item is information; it stays at confidence Low without a purchase.
    assert_eq!(
        (&item.purchase, item.confidence, item.phase),
        (&None, perfy_analyze::label::ConfidenceClass::Low, Phase::Ok),
        "{item:?}"
    );
    assert!(
        item.evidence.iter().any(|e| e
            .value
            .ends_with("in 3 hours not checked for a stress tool")),
        "{:?}",
        item.evidence
    );
    assert!(
        item.summary.contains("not checked for a stress tool"),
        "{}",
        item.summary
    );
    // The shipped entry (StressHours::default()) gives the same.
    let e = crate::advice_cmd::evaluate(view, now).expect("advice");
    assert!(
        e.workload
            .cross
            .iter()
            .filter(|i| i.rule.id() == "X.cooling")
            .all(|i| i.purchase.is_none()),
        "{:?}",
        e.workload.cross
    );
}

/// N4-DSR-F-01 (BC-2730): the P1d store with shorter runs ([`p1d_store`]: 120 s peaks, OCCT runs of 700 s, 30 s per
/// block), so that it fits the default tier; the bound, the blocks read and the hours refused are those of P1d.
#[test]
fn a_stress_test_in_hours_the_bound_refused_gives_no_cooling_purchase() {
    let dir = TestDir::new("workload-cross-refused-stress");
    let (view, now) = p1d_store(&dir, (120, 700, 30));
    p1d_checks(&view, now);
}

/// N4-DSR-F-01 (BC-2730): the review's P1d store as it was measured (700 s peaks, OCCT runs of 1800 s, 120 s per
/// block). It took 44 s alone in a debug build, near the default tier's 60 s warning with other tests beside it, so
/// it runs in the slow tier.
#[test]
fn slow_the_review_p1d_store_gives_no_cooling_purchase_from_a_stress_test() {
    let dir = TestDir::new("workload-cross-refused-stress-p1d");
    let (view, now) = p1d_store(&dir, (700, 1800, 120));
    p1d_checks(&view, now);
}

/// N4-DSR-F-01 (BC-2730): a bound that refuses only hours without lost-clock seconds leaves X.cooling's verdict as
/// an unbounded read gives it. Three days of a weakly cooled all-core run under blender.exe at 10:00 (700 s), with
/// memory pressure at 02:00 (700 s, the daily memory peak) and at 18:00 (300 s). With 6 block reads, H1-01 reads the
/// 02:00 blocks and the scan the 10:00 ones; the three 18:00 hours, MEM ON only, are refused.
#[test]
fn hours_refused_without_lost_clock_seconds_keep_the_cooling_verdict() {
    use perfy_analyze::advice::workload_rules::{WorkloadInputs, evaluate};
    let pressure = pressure_under_blender();
    let weak = weak_run(700);
    let mut inputs = Vec::new();
    for d in 0..3i64 {
        inputs.extend(hold(&pressure, d * DAY + 2 * 3600, 700));
        inputs.extend(run_under(&weak, d * DAY + 10 * 3600, (952, "blender.exe")));
        inputs.extend(hold(&pressure, d * DAY + 18 * 3600, 300));
    }
    inputs.sort_by_key(|i| i.t);
    let dir = TestDir::new("workload-cross-refused-no-lost-clock");
    let view = replayed(&dir, &inputs);
    let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
    let inventory = view.latest_inventory().expect("inventory");
    let facts = perfy_analyze::advice::PlatformFacts::builtin();
    let advice = |budget: usize| {
        let shared = crate::advice_cmd::StressHours::with_budget(budget);
        let (t, _) = telemetry_read(&view, now, &shared).expect("telemetry");
        let a = evaluate(&WorkloadInputs {
            now,
            telemetry: &t,
            day0: None,
            inventory: inventory.as_ref(),
            facts: &facts,
            history: None,
            power_limits: None,
        });
        let unchecked: Vec<(u64, u32)> = t
            .cross_days
            .iter()
            .map(|c| (c.unchecked.mem_on, c.unchecked.thermal_hours))
            .collect();
        (a, shared.refused(), unchecked)
    };
    let verdict = |a: &perfy_analyze::advice::workload_rules::WorkloadAdvice, id: &str| {
        a.cross
            .iter()
            .find(|i| i.rule.id() == id)
            .map(|i| (i.phase, i.confidence, i.purchase.clone()))
    };
    let (all, refused, _) = advice(usize::MAX);
    assert_eq!(refused, 0);
    let cooling = verdict(&all, "X.cooling");
    // 247 (DEC-204): information on this processor, which boosts to its limit by design; the verdict is compared.
    assert!(
        cooling.is_some(),
        "a cooling item from the read seconds: {cooling:?}"
    );
    let (bounded, refused, unchecked) = advice(6);
    assert_eq!(refused, 3, "the 18:00 hours");
    assert!(
        unchecked.iter().any(|(mem, _)| *mem > 0) && unchecked.iter().all(|(_, hours)| *hours == 0),
        "MEM ON seconds, no lost clock, in the hours not checked: {unchecked:?}"
    );
    assert_eq!(verdict(&bounded, "X.cooling"), cooling);
    assert_eq!(verdict(&bounded, "X.memory"), verdict(&all, "X.memory"));
}

/// N4-F01R-01 (BC-2730, security review probe Q1): the `thermal_limit` seconds of an hour not read count as lost
/// clock speed only up to the clock-deficit seconds of their own minute buckets, never up to the day's, which hold
/// the read hours' deficit seconds already counted from their labels. Three BUILD days of 3300 s with all cores busy:
/// 10:00, read, 600 s at the limit with lost clock speed (its labels); 14:00, not read, 600 s at the limit without
/// lost clock speed; 18:00, 2100 s cool. 600 s of 3300 s (18 %) is below X.cooling's 20 %: no item. Before the fix
/// the 14:00 seconds counted as lost clock speed up to the 10:00 deficit: Advised, High, a cooler.
#[test]
fn hours_not_read_count_lost_clock_only_up_to_their_own_clock_deficit() {
    use perfy_analyze::advice::workload_rules::{WorkloadInputs, WorkloadTelemetry, evaluate};
    use perfy_store::label_rollup::Combo;
    let bucket = |index: usize, thermal: u32, deficit: u32| LabelBucket {
        index,
        seconds: 60,
        confidence_n: 60,
        confidence_sum: 48_000,
        versions: vec![1],
        combos: vec![(
            Combo {
                state: State::Limited.code(),
                dominant: None,
                workload: Some(Workload::Build.code()),
            },
            60,
        )],
        on: vec![(0, 60)],
        tags: [(Tag::ThermalLimit, thermal), (Tag::ClockDeficit, deficit)]
            .into_iter()
            .filter(|(_, n)| *n > 0)
            .map(|(t, n)| (t as u8, n))
            .collect(),
        overlaps: Vec::new(),
    };
    let mut rollups = Vec::new();
    let mut rows = BTreeMap::new();
    let mut read_hours = BTreeSet::new();
    for d in 0..3i64 {
        let start = T0 + d * DAY;
        let mut buckets: Vec<LabelBucket> = (600..610).map(|m| bucket(m, 60, 60)).collect();
        buckets.extend((840..850).map(|m| bucket(m, 60, 0)));
        buckets.extend((1080..1115).map(|m| bucket(m, 0, 0)));
        rollups.push(LabelRollup {
            level: Level::L1,
            day: Timestamp::from_secs(start),
            resources: vec![("cpu_all".to_owned(), String::new())],
            buckets,
            overlaps_counted: true,
        });
        // The read hour, as `CrossCount::hour` counts its labels.
        read_hours.insert((start + 10 * 3600) / 3600);
        let day = Date::of(Timestamp::from_secs(start));
        rows.insert(
            (day, Workload::Build.code()),
            CrossDay {
                thermal_read: 600,
                thermal_deficit: 600,
                ..cross_day(Workload::Build, day)
            },
        );
    }
    unread_buckets(&rollups, &read_hours, &mut rows);
    let names = Names {
        disks: MachineFacts::default(),
        nvme_entities: BTreeSet::new(),
        wifi_entities: BTreeSet::new(),
    };
    let (mut days_out, mut versions) = (Vec::new(), BTreeSet::new());
    days(&names, &rollups, &mut days_out, &mut versions);
    let now = Timestamp::from_secs(T0 + 3 * DAY);
    let t = WorkloadTelemetry {
        days: days_out,
        versions: versions.into_iter().collect(),
        cross_days: rows.into_values().collect(),
        ..WorkloadTelemetry::empty(Timestamp::from_secs(T0 - DAY), now)
    };
    let a = evaluate(&WorkloadInputs {
        now,
        telemetry: &t,
        day0: None,
        inventory: None,
        facts: &perfy_analyze::advice::PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    });
    let cooling = a
        .cross
        .iter()
        .find(|i| i.rule.id() == "X.cooling")
        .map(|i| (i.phase, i.confidence, i.purchase.clone()));
    assert_eq!(cooling, None, "{:?}", t.cross_days);
}

/// N4-DSR-F-01 (BC-2730): the cross scan reads its hours in rank order, the most MEM ON, COMMIT ON and
/// `thermal_limit` seconds first, so that a short bound refuses the least relevant hours: 100 s of a weakly cooled
/// run at 10:00 on days 0 and 1 under blender.exe, and 700 s of it under OCCT.exe at 10:00 on day 2. With one block
/// read, the scan reads day 2's hour and finds the stress tool; in block order it read day 0's.
#[test]
fn the_cross_scan_reads_its_highest_ranked_hours_first() {
    let weak = weak_run(700);
    let short: Vec<SecondInput> = weak.iter().take(100).cloned().collect();
    let mut inputs = run_under(&short, 10 * 3600, (952, "blender.exe"));
    inputs.extend(run_under(&short, DAY + 10 * 3600, (952, "blender.exe")));
    inputs.extend(run_under(&weak, 2 * DAY + 10 * 3600, (950, "OCCT.exe")));
    let dir = TestDir::new("workload-cross-scan-rank");
    let view = replayed(&dir, &inputs);
    let now = Timestamp::from_secs(T0 + 3 * DAY + 12 * 3600);
    let from = Timestamp::from_micros(now.micros() - WORKLOAD_DAYS * DAY_US);
    let rollups = view
        .label_rollups(Level::L1, from, now)
        .expect("label rollups");
    let (cross, tools, read, _) = cross_scan(
        &view,
        &view.series().expect("catalogue"),
        &rollups.days,
        &crate::advice_cmd::StressHours::with_budget(1),
        (None, false),
    )
    .expect("scan");
    assert_eq!(
        (read.hours, read.read, read.not_checked),
        (3, 1, 2),
        "{read:?}"
    );
    assert_eq!(tools, ["OCCT.exe"]);
    let stress: u64 = cross.iter().map(|c| c.stress_seconds).sum();
    assert!(stress >= 600, "{cross:?}");
}

/// D-17: a bucket's overlaps are shared among its workloads as its tags are (VR 40 and GAME 20 of its 60 active
/// seconds), and the day of a rollup stored before the overlaps has none (not measured), never zero.
#[test]
fn the_overlaps_are_shared_as_the_tags_and_missing_before_they_were_counted() {
    use perfy_analyze::advice::workload_rules::Overlaps;
    use perfy_store::label_rollup::Combo;
    let combo = |w: Workload, n: u32| {
        (
            Combo {
                state: State::Limited.code(),
                dominant: None,
                workload: Some(w.code()),
            },
            n,
        )
    };
    let bucket = LabelBucket {
        index: 600,
        seconds: 60,
        combos: vec![combo(Workload::Vr, 40), combo(Workload::Game, 20)],
        tags: vec![(Tag::AirLink as u8, 30), (Tag::EcoreMisplaced as u8, 12)],
        overlaps: vec![(AIR_LINK_NET_ON.code, 24), (ECORE_CPU_DOMINANT.code, 9)],
        ..LabelBucket::default()
    };
    let names = Names {
        disks: MachineFacts::default(),
        nvme_entities: BTreeSet::new(),
        wifi_entities: BTreeSet::new(),
    };
    let of = |counted: bool| {
        let rollup = LabelRollup {
            level: Level::L1,
            day: Timestamp::from_secs(T0),
            resources: Vec::new(),
            buckets: vec![bucket.clone()],
            overlaps_counted: counted,
        };
        let (mut out, mut versions) = (Vec::new(), BTreeSet::new());
        days(&names, &[rollup], &mut out, &mut versions);
        out.sort_by_key(|d| d.workload.code());
        out.into_iter()
            .map(|d| (d.workload, d.tags, d.overlaps))
            .collect::<Vec<_>>()
    };
    let mut expected = vec![
        (
            Workload::Vr,
            vec![(Tag::AirLink, 20), (Tag::EcoreMisplaced, 8)],
            Some(Overlaps {
                air_link_net: 16,
                ecore_cpu: 6,
            }),
        ),
        (
            Workload::Game,
            vec![(Tag::AirLink, 10), (Tag::EcoreMisplaced, 4)],
            Some(Overlaps {
                air_link_net: 8,
                ecore_cpu: 3,
            }),
        ),
    ];
    expected.sort_by_key(|r| r.0.code());
    assert_eq!(of(true), expected);
    for row in &mut expected {
        row.2 = None;
    }
    assert_eq!(of(false), expected);
}

/// N4-DSR-F-01 (BC-2730): an hour not read is named for X.cooling when it holds lost-clock seconds, the seconds that
/// `cross_days` counts for the hours not read (N4-F01R-01: per bucket the smaller of its `thermal_limit` and
/// `clock_deficit` seconds): 30 s at the limit with 20 s of clock deficit in the bucket of 10:00 mark that hour and
/// pass 20 s not checked, so that an item that counts them names their hour (never "0 hours"); 30 s at the limit
/// without a clock deficit at 12:00 pass and mark nothing; MEM ON seconds mark their hour for X.memory.
#[test]
fn the_hours_not_read_are_named_by_their_thermal_and_memory_seconds() {
    use perfy_store::label_rollup::Combo;
    let bucket = |index: usize, tags: Vec<(u8, u32)>, on: Vec<(usize, u32)>| LabelBucket {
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
        on,
        ..LabelBucket::default()
    };
    let rollup = LabelRollup {
        level: Level::L1,
        day: Timestamp::from_secs(T0),
        resources: vec![("mem".to_owned(), "mem".to_owned())],
        buckets: vec![
            bucket(
                600,
                vec![(Tag::ThermalLimit as u8, 30), (Tag::ClockDeficit as u8, 20)],
                Vec::new(),
            ),
            bucket(12 * 60, vec![(Tag::ThermalLimit as u8, 30)], Vec::new()),
            bucket(14 * 60, Vec::new(), vec![(0, 40)]),
        ],
        overlaps_counted: true,
    };
    let mut out = BTreeMap::new();
    unread_buckets(std::slice::from_ref(&rollup), &BTreeSet::new(), &mut out);
    let rows: Vec<(u32, u64, u32, u64)> = out
        .values()
        .map(|c| {
            (
                c.unchecked.thermal_hours,
                c.unchecked.lost_clock,
                c.unchecked.mem_hours,
                c.unchecked.mem_on,
            )
        })
        .collect();
    assert_eq!(rows, [(1 << 10, 20, 1 << 14, 40)]);
}

/// #184, #193 (BC-2927): the cross scan reads the clock, load and temperature series of every processor package (a
/// canonical package number only: `cpu/pkg01` is no package), as the classifier does.
#[test]
fn the_clock_series_of_every_package_are_read() {
    let entry = |id: u32, metric: &str, entity: &str| SeriesEntry {
        id: perfy_model::identity::SeriesId(id),
        metric: metric.to_owned(),
        entity: entity.to_owned(),
        source: "pdh-cpu".to_owned(),
        unit: 0,
        kind: 0,
        scale: 1.0,
        counter_bits: None,
        group: perfy_model::frame::GroupId(1),
        first_ts: None,
        last_ts: None,
    };
    let entries = [
        entry(1, "cpu.freq.actual", "cpu/pkg0"),
        entry(2, "cpu.freq.actual", "cpu/pkg1"),
        entry(3, "cpu.temp.package", "cpu/pkg1"),
        entry(4, "cpu.temp.limit", "cpu/pkg1"),
        entry(5, "cpu.freq.actual", "cpu/pkg0/ccd0"),
        entry(6, "cpu.freq.actual", "cpu/pkgx"),
        entry(7, "cpu.busy", "cpu/pkg65535"),
        entry(8, "cpu.freq.actual", "cpu/pkg01"),
        entry(9, "cpu.busy", "cpu/pkg+1"),
    ];
    let ids = |list: &[&SeriesEntry]| list.iter().map(|e| e.id.0).collect::<Vec<_>>();
    let numbered =
        |list: &[(u16, &SeriesEntry)]| list.iter().map(|(p, e)| (*p, e.id.0)).collect::<Vec<_>>();
    let s = ClockSeries::of(&entries);
    assert_eq!(
        (
            numbered(&s.freq),
            numbered(&s.busy),
            ids(&s.temp),
            ids(&s.limit)
        ),
        (vec![(0, 1), (1, 2)], vec![(65535, 7)], vec![3], vec![4])
    );
}

/// #193: the clock of a second is the busiest package's, as the classifier reads it (`signals::busiest_clock`): a
/// nearly idle package's low clock is no clock deficit of an all-core run. Failed before the fix: the lowest clock,
/// the idle package's 1 200 MHz.
#[test]
fn the_clock_of_a_second_is_the_busiest_packages() {
    let of = |readings: &[(u16, Option<f64>, Option<f64>)]| {
        clock_of(
            &readings
                .iter()
                .map(|(p, load, clock)| (*p, (*load, *clock)))
                .collect(),
        )
    };
    assert_eq!(
        [
            of(&[(0, Some(1.0), Some(4000.0)), (1, Some(0.02), Some(1200.0))]),
            of(&[(0, Some(0.02), Some(1200.0)), (1, Some(1.0), Some(4000.0))]),
            of(&[(0, Some(1.0), None), (1, Some(0.02), Some(1200.0))]),
            of(&[(0, None, Some(3000.0)), (1, None, Some(3500.0))]),
            of(&[(0, None, Some(3000.0))]),
            of(&[]),
        ],
        [
            Some(4000.0),
            Some(4000.0),
            Some(1200.0),
            Some(3000.0),
            Some(3000.0),
            None
        ]
    );
}

/// 247 (AR-05): the driver's board power limit counts as read only with a sample in the window; an old series or a
/// series never committed leaves GAME.gpupower on the card model's typical limit.
#[test]
fn the_gpu_power_limit_is_read_only_with_a_sample_in_the_window() {
    let entry = |metric: &str, last: Option<i64>| SeriesEntry {
        id: perfy_model::identity::SeriesId(1),
        metric: metric.to_owned(),
        entity: "gpu/1002:7550/0".to_owned(),
        source: "adlx".to_owned(),
        unit: 0,
        kind: 0,
        scale: 1.0,
        counter_bits: None,
        group: perfy_model::frame::GroupId(1),
        first_ts: None,
        last_ts: last.map(Timestamp::from_secs),
    };
    let from = Timestamp::from_secs(1_000);
    assert!(gpu_power_limit_read(
        &[entry("gpu.power.limit", Some(1_000))],
        from
    ));
    assert!(!gpu_power_limit_read(
        &[entry("gpu.power.limit", Some(999))],
        from
    ));
    assert!(!gpu_power_limit_read(
        &[entry("gpu.power.limit", None)],
        from
    ));
    assert!(!gpu_power_limit_read(
        &[entry("gpu.power.board", Some(2_000))],
        from
    ));
    // Review L1: a limit read on another GPU does not stand for the card whose board power was read.
    let on = |metric: &str, entity: &str| SeriesEntry {
        entity: entity.to_owned(),
        ..entry(metric, Some(2_000))
    };
    assert!(!gpu_power_limit_read(
        &[
            on("gpu.power.limit", "gpu/1002:13c0/1"),
            on("gpu.power.board", "gpu/1002:7550/0"),
        ],
        from
    ));
    assert!(gpu_power_limit_read(
        &[
            on("gpu.power.limit", "gpu/1002:7550/0"),
            on("gpu.power.board", "gpu/1002:7550/0"),
        ],
        from
    ));
    // Item 411 (G-04): an NVIDIA card's clock-event reasons state its power cap; before, its board power without a
    // limit series left GAME.gpupower on a model's typical limit the card has none of.
    assert!(gpu_power_limit_read(
        &[
            on("gpu.clock.reasons", "gpu/10de:2684/0"),
            on("gpu.power.board", "gpu/10de:2684/0"),
        ],
        from
    ));
    assert!(!gpu_power_limit_read(
        &[
            on("gpu.clock.reasons", "gpu/10de:2684/0"),
            on("gpu.power.board", "gpu/1002:7550/0"),
        ],
        from
    ));
}

/// Item 411 (G-04): the processor's temperature counts as read with a sample in the window of a series the
/// `thermal_limit` tag reads; the package power alone (RAPL, read on every PC) is not one.
#[test]
fn the_processors_temperature_is_read_only_with_a_sample_of_a_series_the_tag_reads() {
    let entry = |metric: &str, last: Option<i64>| SeriesEntry {
        id: perfy_model::identity::SeriesId(1),
        metric: metric.to_owned(),
        entity: "cpu/pkg0".to_owned(),
        source: "pawnio".to_owned(),
        unit: 0,
        kind: 0,
        scale: 1.0,
        counter_bits: None,
        group: perfy_model::frame::GroupId(1),
        first_ts: None,
        last_ts: last.map(Timestamp::from_secs),
    };
    let from = Timestamp::from_secs(1_000);
    for metric in ["cpu.tctl", "cpu.temp.package", "cpu.throttle"] {
        assert!(
            cpu_temperature_read(&[entry(metric, Some(1_000))], from),
            "{metric}"
        );
        assert!(
            !cpu_temperature_read(&[entry(metric, Some(999))], from),
            "{metric}"
        );
        assert!(
            !cpu_temperature_read(&[entry(metric, None)], from),
            "{metric}"
        );
    }
    assert!(!cpu_temperature_read(
        &[entry("cpu.power.package", Some(2_000))],
        from
    ));
    assert!(!cpu_temperature_read(&[], from));
}

/// BC-2952 (item 302): a limiter disk takes its medium from the inventory class of its model, which `disk.N.model`
/// writes with the double space of the drive's ids that its entity key collapses; compared whole, the hard disk had
/// no medium.
#[test]
fn a_limiter_disk_takes_its_medium_whatever_the_whitespace_runs_of_its_model() {
    let names = Names {
        disks: MachineFacts {
            disks: vec![perfy_analyze::mapper::DiskFact {
                model: "Fixture  Archive HDD".to_owned(),
                class: DiskClass::Hdd,
            }],
            ..MachineFacts::default()
        },
        nvme_entities: BTreeSet::new(),
        wifi_entities: BTreeSet::new(),
    };
    let key = EntityKey::disk("Fixture  Archive HDD", "SN-PLACEHOLDER").expect("key");
    let r = names.resource(ResourceKind::Disk, key.as_str());
    assert_eq!(r.name, "Fixture Archive HDD");
    assert_eq!(r.media, Some(Media::Hdd));
}

/// A GAME session of `image` over `[from, to)` (seconds since `T0`), for [`game_seconds`].
fn game_session(image: &str, from: i64, to: i64) -> SessionSummary {
    SessionSummary {
        workload: Workload::Game,
        start: Timestamp::from_secs(T0 + from),
        end: Timestamp::from_secs(T0 + to - 1),
        seconds: u32::try_from(to - from).unwrap_or(0),
        limiters: Vec::new(),
        peaks: Vec::new(),
        means: Vec::new(),
        top: Vec::new(),
        fps_p50: None,
        fps_p1: None,
        game: Some(image.to_owned()),
        fps_capped: None,
    }
}

/// One second of the store written by [`game_seconds_store`]: (workload code, state, headroom, tags, refresh rate).
type GameSecond = (f64, State, Option<f64>, u64, Option<f64>);

/// Item 408: a store of one day with the label series, `session.display.refresh` (1 s) and `power.ac` (5 s, source
/// `battery`) as the providers write them: `second(t)` gives each second of `[0, 6000)` since `T0`, `power(t)` each
/// 5 s sample of `[900, 4000)`. `with_agent` and `with_battery` leave the series out. Item 466: with the agent, also
/// `session.display.index` (1 s), [`game_seconds_display`]. Item 483: the inventory snapshots `snapshots`, each its
/// time in seconds since `T0` and its items.
fn game_seconds_store(
    dir: &TestDir,
    second: impl Fn(i64) -> GameSecond,
    power: impl Fn(i64) -> f64,
    with_agent: bool,
    with_battery: bool,
    snapshots: &[(i64, Vec<(String, String)>)],
) -> StoreView {
    use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
    use perfy_model::metrics;
    let db = dir.join("perfy.db");
    let policy = StagePolicy {
        interval_us: 6 * 3_600_000_000,
        max_pending_samples: 1 << 18,
        ..StagePolicy::default()
    };
    let mut w = Writer::new(open(&db, Access::ReadWrite).expect("open"), policy);
    no_flush(&w);
    let since = Timestamp::from_secs(T0);
    let (g1, g2) = (GroupId(1), GroupId(2));
    w.register_group(g1, "fast", 1_000_000).expect("group");
    w.register_group(g2, "slow", 5_000_000).expect("group");
    let mut reg = |metric: &str, source: &str, g: GroupId| {
        let d = metrics::desc(metric, EntityKey::system(), source).expect("series");
        w.register_series(&d, g, since).expect("register")
    };
    let labels: Vec<_> = [
        "label.workload",
        "label.state",
        "label.headroom",
        "label.tags",
    ]
    .iter()
    .map(|m| reg(m, "analytics", g1))
    .collect();
    let refresh = with_agent.then(|| reg("session.display.refresh", "agent", g1));
    let index = with_agent.then(|| reg("session.display.index", "agent", g1));
    let ac = with_battery.then(|| reg("power.ac", "battery", g2));
    let value = |v: Option<f64>| Sample {
        value: v,
        flags: if v.is_some() {
            SampleFlags::NONE
        } else {
            SampleFlags::STALE
        },
    };
    for t in 0..6000 {
        let (workload, state, headroom, tags, hz) = second(t);
        let mut samples = vec![
            (labels[0], value(Some(workload))),
            (labels[1], value(Some(f64::from(state.code())))),
            (labels[2], value(headroom)),
            (labels[3], value(Some(tags as f64))),
        ];
        if let Some(id) = refresh {
            samples.push((id, value(hz)));
        }
        if let Some(id) = index {
            samples.push((id, value(game_seconds_display(t))));
        }
        samples.sort_by_key(|(id, _)| *id);
        w.accept(&GroupFrame {
            group: g1,
            tick: Timestamp::from_secs(T0 + t),
            samples,
        })
        .expect("accept");
        if let Some(id) = ac
            && (900..4000).contains(&t)
            && t % 5 == 0
        {
            w.accept(&GroupFrame {
                group: g2,
                tick: Timestamp::from_secs(T0 + t),
                samples: vec![(id, value(Some(power(t))))],
            })
            .expect("accept");
        }
    }
    for (at, items) in snapshots {
        let items: Vec<perfy_model::inventory::Item> = items
            .iter()
            .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
            .collect();
        let at = *at;
        w.record_inventory(
            &perfy_model::inventory::Snapshot::new(Timestamp::from_secs(T0 + at), items)
                .expect("snapshot"),
        )
        .expect("inventory");
    }
    w.stage().expect("stage");
    drop(w);
    StoreView::open(&db).expect("view")
}

/// Item 483: an inventory snapshot's displays: `display.count` and each display's monitor (`None`: no EDID).
fn displays_of(monitors: &[Option<&str>]) -> Vec<(String, String)> {
    let mut items = vec![("display.count".to_owned(), monitors.len().to_string())];
    for (n, m) in monitors.iter().enumerate() {
        items.push(match m {
            Some(m) => (format!("display.{n}.monitor"), (*m).to_owned()),
            None => (format!("display.{n}.edid"), "absent".to_owned()),
        });
    }
    items
}

/// Item 483's monitors: the primary display's at first, and the other one.
const MONITOR_A: &str = "AAA 0001";
const MONITOR_B: &str = "BBB 0002";

/// Item 408's fixture: a.exe on battery at 60 Hz over [1000, 1600) (CAPPED, H 0.2, the GPU at its power limit); b.exe
/// on mains power at 144 Hz over [3000, 3600) (CAPPED with H 0.5 for its first 300 s, LIMITED after, its threads on the
/// E-cores for its first 100 s; one second of refresh 0 Hz, one without a value; `power.ac` 2, no reading, from 3500);
/// CAPPED GAME seconds with H 0.9 at 120 Hz over [5000, 5060) outside every session, without a power sample.
fn game_seconds_fixture(t: i64) -> GameSecond {
    let game = f64::from(Workload::Game.code());
    let other = f64::from(Workload::Other.code());
    let ecore = 1u64 << (Tag::EcoreMisplaced as u8);
    let power = 1u64 << (Tag::Power as u8);
    match t {
        1000..1600 => (game, State::Capped, Some(0.2), power, Some(60.0)),
        3000..3600 => {
            let hz = match t {
                3100 => Some(0.0),
                3101 => None,
                _ => Some(144.0),
            };
            let tags = if t < 3100 { ecore } else { 0 };
            if t < 3300 {
                (game, State::Capped, Some(0.5), tags, hz)
            } else {
                (game, State::Limited, Some(0.7), tags, hz)
            }
        }
        5000..5060 => (game, State::Capped, Some(0.9), 0, Some(120.0)),
        _ => (other, State::Limited, None, 0, None),
    }
}

/// Item 466's fixture: a.exe shown on `display.1` in 400 of its 600 s and on `display.0` in the other 200; b.exe on
/// `display.1` over [3000, 3250) and on `display.0` over [3250, 3600), with four garbage values among its `display.1`
/// seconds (16, 255 and a negative: no display of the list; one second without a value); the seconds outside every
/// session on `display.1`.
fn game_seconds_display(t: i64) -> Option<f64> {
    match t {
        1000..1400 => Some(1.0),
        1400..1600 => Some(0.0),
        3000 => Some(16.0),
        3001 => Some(255.0),
        3002 => Some(-1.0),
        3003 => None,
        3004..3250 => Some(1.0),
        3250..3600 => Some(0.0),
        5000..5060 => Some(1.0),
        _ => None,
    }
}

/// Item 466: the stored display index is a whole index of the list, 0 to 15; item 483: the monitor of most of a
/// session's seconds wins, an identified one on a tie with unidentified seconds, the one met first on a tie of two.
#[test]
fn a_sessions_display_is_the_valid_index_of_most_of_its_seconds() {
    for (v, index) in [
        (0.0, Some(0)),
        (1.0, Some(1)),
        (15.0, Some(15)),
        (16.0, None),
        (255.0, None),
        (-1.0, None),
        (0.5, None),
        (f64::NAN, None),
        (f64::INFINITY, None),
    ] {
        assert_eq!(display_index(v), index, "{v}");
    }
    assert_eq!(most_seconds(&BTreeMap::new()), None);
    assert_eq!(
        most_seconds(&BTreeMap::from([(Some(0), 200), (Some(1), 400)])),
        Some(Some(1))
    );
    assert_eq!(
        most_seconds(&BTreeMap::from([(Some(2), 300), (Some(1), 300)])),
        Some(Some(1))
    );
    assert_eq!(
        most_seconds(&BTreeMap::from([(None, 300), (Some(1), 300)])),
        Some(Some(1))
    );
    assert_eq!(
        most_seconds(&BTreeMap::from([(None, 301), (Some(1), 300)])),
        Some(None),
        "mostly unidentified"
    );
}

/// Item 483: a snapshot's monitors are its listed displays' `display.<n>.monitor`, below `display.count` and at most
/// 16; a display without one (no EDID) has none, and without a valid count nothing is listed.
#[test]
fn a_snapshots_monitors_are_those_of_its_listed_displays() {
    let snapshot = |items: Vec<(String, String)>| {
        perfy_model::inventory::Snapshot::new(
            Timestamp::from_secs(T0),
            items
                .iter()
                .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
                .collect(),
        )
        .expect("snapshot")
    };
    assert_eq!(
        snapshot_monitors(&snapshot(displays_of(&[
            Some(MONITOR_A),
            None,
            Some(MONITOR_B)
        ]))),
        [Some(MONITOR_A.to_owned()), None, Some(MONITOR_B.to_owned())]
    );
    let mut beyond = displays_of(&[Some(MONITOR_A)]);
    beyond.push(("display.1.monitor".to_owned(), MONITOR_B.to_owned()));
    assert_eq!(
        snapshot_monitors(&snapshot(beyond)),
        [Some(MONITOR_A.to_owned())],
        "a display beyond the count"
    );
    for count in ["", "-1", "two", "99999999999999999999999"] {
        let s = snapshot(vec![
            ("display.count".to_owned(), count.to_owned()),
            ("display.0.monitor".to_owned(), MONITOR_A.to_owned()),
        ]);
        assert!(snapshot_monitors(&s).is_empty(), "{count:?}");
    }
    let many = snapshot(vec![("display.count".to_owned(), "40".to_owned())]);
    assert_eq!(snapshot_monitors(&many).len(), 16);
}

/// Item 483: a second's display index is resolved in the snapshot in effect at that second (the last one taken at or
/// before it): none before the first snapshot read, none at an index beyond its list or without a monitor. R483-F3: a
/// row that did not decode leaves the other snapshots in use and is counted; a read cut at its row limit (the newest
/// rows kept, no snapshot before them) says from when its seconds are identified.
#[test]
fn a_seconds_index_names_the_monitor_of_the_snapshot_in_effect() {
    let monitors = |m: &[Option<&str>]| -> Vec<Option<String>> {
        m.iter().map(|m| m.map(str::to_owned)).collect()
    };
    let read = |truncated: bool, skipped| perfy_store::inventory::HistoryRead {
        before: (!truncated).then(|| (100, monitors(&[Some(MONITOR_A), Some(MONITOR_B)]))),
        within: vec![(200, monitors(&[Some(MONITOR_B), None]))],
        truncated,
        skipped,
        reason: (skipped > 0).then_some(perfy_store::bytes::DecodeError::Truncated),
    };
    let end = Timestamp::from_micros(1_000);
    let l = ListedMonitors::new(read(false, 0), end);
    assert_eq!(l.read, DisplaysRead::default());
    let name = |id: Option<usize>| id.and_then(|i| l.names.get(i)).map(String::as_str);
    let mut c = 0;
    assert_eq!(name(l.at(&mut c, 50, 0)), None, "before any snapshot");
    assert_eq!(name(l.at(&mut c, 100, 0)), Some(MONITOR_A));
    assert_eq!(name(l.at(&mut c, 150, 1)), Some(MONITOR_B));
    assert_eq!(name(l.at(&mut c, 150, 2)), None, "beyond the list");
    assert_eq!(
        name(l.at(&mut c, 200, 0)),
        Some(MONITOR_B),
        "after the change"
    );
    assert_eq!(name(l.at(&mut c, 250, 1)), None, "no EDID");
    assert_eq!(l.names.len(), 2, "each monitor named once");
    let t = ListedMonitors::new(read(true, 0), end);
    assert_eq!(
        t.read.cut_before,
        Some(Timestamp::from_micros(200)),
        "the oldest row read"
    );
    let mut c = 0;
    assert_eq!(t.at(&mut c, 150, 0), None, "before the rows read");
    assert!(t.at(&mut c, 250, 0).is_some(), "the newest rows are read");
    let s = ListedMonitors::new(read(false, 1), end);
    assert_eq!(
        (s.read.skipped, s.read.skipped_reason.as_deref()),
        (1, Some("truncated data"))
    );
    let mut c = 0;
    assert!(
        s.at(&mut c, 150, 0).is_some(),
        "a row that did not decode leaves the others in use"
    );
    let none = ListedMonitors::new(
        perfy_store::inventory::HistoryRead {
            before: None,
            within: Vec::new(),
            truncated: true,
            skipped: 1000,
            reason: Some(perfy_store::bytes::DecodeError::Truncated),
        },
        end,
    );
    assert_eq!(none.read.cut_before, Some(end), "nothing decoded");
    let unread = ListedMonitors::unread("disk I/O error".to_owned());
    let mut c = 0;
    assert_eq!(unread.at(&mut c, 150, 0), None);
    assert_eq!(unread.read.error.as_deref(), Some("disk I/O error"));
}

/// R483-F2: many snapshots of many distinct monitors are indexed once each, by a map (a list scan cost up to about
/// 10^8 comparisons): 1000 snapshots of 16 displays, every monitor distinct, give 16 000 names, each resolved at its
/// snapshot.
#[test]
fn many_distinct_monitors_are_each_named_once() {
    let within: Vec<(i64, Vec<Option<String>>)> = (0..1000_i64)
        .map(|s| {
            (
                s * 10,
                (0..16).map(|d| Some(format!("M{s:04} {d:04X}"))).collect(),
            )
        })
        .collect();
    let l = ListedMonitors::new(
        perfy_store::inventory::HistoryRead {
            before: None,
            within,
            truncated: false,
            skipped: 0,
            reason: None,
        },
        Timestamp::from_micros(100_000),
    );
    assert_eq!(l.names.len(), 16_000);
    let mut c = 0;
    let at = l.at(&mut c, 9_995, 15).and_then(|i| l.names.get(i));
    assert_eq!(at.map(String::as_str), Some("M0999 000F"));
}

/// Item 483 (R466-F1): the display list changes between and during the sessions: at first `[A, B]`, from 2000 s
/// `[B, A]` (another primary display), from 3200 s `[B]` (A disconnected). a.exe, mostly at index 1 under the first
/// list, ran on B; b.exe ran at index 1 under `[B, A]` (A, 196 s), at index 1 beyond `[B]` (not identified, 50 s) and at
/// index 0 under `[B]` (B, 350 s): B. Read in today's list `[B]` (the pre-483 reading), a.exe's index 1 named no
/// monitor.
#[test]
fn a_sessions_display_is_the_monitor_at_its_index_when_it_ran() {
    let dir = TestDir::new("workload-game-seconds-monitors");
    let snapshots = [
        (-100, displays_of(&[Some(MONITOR_A), Some(MONITOR_B)])),
        (2000, displays_of(&[Some(MONITOR_B), Some(MONITOR_A)])),
        (3200, displays_of(&[Some(MONITOR_B)])),
    ];
    let view = game_seconds_store(
        &dir,
        game_seconds_fixture,
        game_seconds_power,
        true,
        false,
        &snapshots,
    );
    let entries = view.series().expect("catalogue");
    let sessions = [
        game_session("a.exe", 1000, 1600),
        game_session("b.exe", 3000, 3600),
    ];
    let days = BTreeSet::from([Date::of(Timestamp::from_secs(T0))]);
    let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + DAY));
    let (g, _) = game_seconds(&view, &entries, &sessions, &days, from, to).expect("scan");
    let shown: Vec<Option<ShownOn>> = g.sessions.iter().map(|s| s.display.clone()).collect();
    let b = Some(ShownOn::Monitor(MONITOR_B.to_owned()));
    assert_eq!(shown, [b.clone(), b]);
}

/// Item 483: without a snapshot in effect at its seconds, a session's display is not identified; a later snapshot
/// names the monitor of the seconds after it (b.exe: 246 s not identified, 350 s on B).
#[test]
fn a_display_no_snapshot_names_is_unidentified() {
    let dir = TestDir::new("workload-game-seconds-unidentified");
    let view = game_seconds_store(
        &dir,
        game_seconds_fixture,
        game_seconds_power,
        true,
        false,
        &[(3200, displays_of(&[Some(MONITOR_B)]))],
    );
    let entries = view.series().expect("catalogue");
    let sessions = [
        game_session("a.exe", 1000, 1600),
        game_session("b.exe", 3000, 3600),
    ];
    let days = BTreeSet::from([Date::of(Timestamp::from_secs(T0))]);
    let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + DAY));
    let (g, _) = game_seconds(&view, &entries, &sessions, &days, from, to).expect("scan");
    let shown: Vec<Option<ShownOn>> = g.sessions.iter().map(|s| s.display.clone()).collect();
    assert_eq!(
        shown,
        [
            Some(ShownOn::Unidentified),
            Some(ShownOn::Monitor(MONITOR_B.to_owned()))
        ]
    );
}

/// R483-F3: an inventory row of the window that does not decode is left out and counted for the Inputs paragraph, with
/// its reason (item 519); the snapshots that decode still identify the sessions' monitors (a.exe on B, b.exe on A under
/// the list `[A, B]`). Before, one such row made every session's display unidentified.
#[test]
fn a_snapshot_that_does_not_decode_leaves_the_others_in_use() {
    let dir = TestDir::new("workload-game-seconds-bad-row");
    game_seconds_store(
        &dir,
        game_seconds_fixture,
        game_seconds_power,
        true,
        false,
        &[(-100, displays_of(&[Some(MONITOR_A), Some(MONITOR_B)]))],
    );
    let db = dir.join("perfy.db");
    let conn = open(&db, Access::ReadWrite).expect("open");
    conn.execute(
        "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
        (
            Timestamp::from_secs(T0 + 2000).micros(),
            [0xFF_u8, 0x01].as_slice(),
        ),
    )
    .expect("row");
    drop(conn);
    let view = StoreView::open(&db).expect("view");
    let entries = view.series().expect("catalogue");
    let sessions = [
        game_session("a.exe", 1000, 1600),
        game_session("b.exe", 3000, 3600),
    ];
    let days = BTreeSet::from([Date::of(Timestamp::from_secs(T0))]);
    let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + DAY));
    let (g, read) = game_seconds(&view, &entries, &sessions, &days, from, to).expect("scan");
    let shown: Vec<Option<ShownOn>> = g.sessions.iter().map(|s| s.display.clone()).collect();
    assert_eq!(
        shown,
        [
            Some(ShownOn::Monitor(MONITOR_B.to_owned())),
            Some(ShownOn::Monitor(MONITOR_A.to_owned()))
        ]
    );
    assert_eq!(
        read,
        DisplaysRead {
            skipped: 1,
            // Item 519 (BC-3329): with why it was refused.
            skipped_reason: Some("invalid data: inventory snapshot version".to_owned()),
            ..DisplaysRead::default()
        }
    );
}

fn game_seconds_power(t: i64) -> f64 {
    match t {
        ..2000 => 0.0,
        3500.. => 2.0,
        _ => 1.0,
    }
}

/// Item 408 (RD-08, G-08, BC-3155): the scan of the GAME seconds gives each session's running refresh rate (a value
/// outside the plausible range and a STALE second left out) and the power source of its seconds, the power source of
/// the CAPPED, `ecore_misplaced` and GPU `power` seconds (a `power.ac` value other than 0 or 1, or a sample more than
/// 10 s old, is no reading), and the median headroom of each game's CAPPED seconds (seconds outside every session in
/// the group without a game).
#[test]
fn the_game_seconds_give_each_sessions_rate_and_power_source() {
    let dir = TestDir::new("workload-game-seconds");
    let view = game_seconds_store(
        &dir,
        game_seconds_fixture,
        game_seconds_power,
        true,
        true,
        &[(-100, displays_of(&[Some(MONITOR_A), Some(MONITOR_B)]))],
    );
    let entries = view.series().expect("catalogue");
    let sessions = [
        game_session("a.exe", 1000, 1600),
        game_session("b.exe", 3000, 3600),
    ];
    let days = BTreeSet::from([Date::of(Timestamp::from_secs(T0))]);
    let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + DAY));
    let (g, _) = game_seconds(&view, &entries, &sessions, &days, from, to).expect("scan");
    assert_eq!(
        g.sessions,
        [
            SessionReadings {
                start: Timestamp::from_secs(T0 + 1000),
                refresh_hz: Some(60.0),
                power: Some(PowerSplit {
                    mains: 0,
                    battery: 600
                }),
                display: Some(ShownOn::Monitor(MONITOR_B.to_owned())),
            },
            SessionReadings {
                start: Timestamp::from_secs(T0 + 3000),
                refresh_hz: Some(144.0),
                power: Some(PowerSplit {
                    mains: 500,
                    battery: 0
                }),
                display: Some(ShownOn::Monitor(MONITOR_A.to_owned())),
            },
        ]
    );
    assert_eq!(
        g.capped_power,
        Some(PowerSplit {
            mains: 300,
            battery: 600
        })
    );
    assert_eq!(
        g.ecore_power,
        Some(PowerSplit {
            mains: 100,
            battery: 0
        })
    );
    assert_eq!(
        g.gpu_limit_power,
        Some(PowerSplit {
            mains: 0,
            battery: 600
        })
    );
    let heads: Vec<(Option<&str>, f64, u64)> = g
        .game_headroom
        .iter()
        .map(|h| (h.game.as_deref(), h.median, h.seconds))
        .collect();
    assert_eq!(
        heads,
        [
            (None, 0.9, 60),
            (Some("a.exe"), 0.2, 600),
            (Some("b.exe"), 0.5, 300)
        ]
    );
    // A day without GAME seconds in its rollups is not read.
    let (none, _) =
        game_seconds(&view, &entries, &sessions, &BTreeSet::new(), from, to).expect("scan");
    assert_eq!(none, GameSeconds::default());
}

/// AGENTS.md section 15: without an agent (no `session.display.refresh`) and without a battery (no `power.ac`, a
/// desktop) the scan gives no rate and no power source, and still the headroom of each game; garbage tags (none of
/// the two bits) count nothing.
#[test]
fn without_the_agent_or_a_battery_the_game_seconds_read_no_rate_and_no_power() {
    let dir = TestDir::new("workload-game-seconds-desktop");
    let view = game_seconds_store(
        &dir,
        game_seconds_fixture,
        game_seconds_power,
        false,
        false,
        &[],
    );
    let entries = view.series().expect("catalogue");
    let sessions = [
        game_session("a.exe", 1000, 1600),
        game_session("b.exe", 3000, 3600),
    ];
    let days = BTreeSet::from([Date::of(Timestamp::from_secs(T0))]);
    let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + DAY));
    let (g, _) = game_seconds(&view, &entries, &sessions, &days, from, to).expect("scan");
    assert!(g.sessions.is_empty(), "{:?}", g.sessions);
    assert_eq!(
        (g.capped_power, g.ecore_power, g.gpu_limit_power),
        (None, None, None)
    );
    assert_eq!(g.game_headroom.len(), 3, "{:?}", g.game_headroom);
}

/// Item 447: the NVMe throttling item's peak temperature reads the newest `nvme_thermal` episodes; the bound kept the
/// 32 oldest of the window, so a recent hotter peak was never read.
#[test]
fn the_nvme_peak_reads_the_newest_thermal_episodes() {
    use perfy_analyze::advice::workload_rules::ResourceRef;
    use perfy_analyze::score::ResourceKind;
    let episode = |start: i64, tag: Tag| EpisodeSummary {
        resource: ResourceRef {
            kind: ResourceKind::Disk,
            name: "Drive (NVMe)".to_owned(),
            media: Some(Media::Nvme),
        },
        start: Timestamp::from_secs(start),
        end: Timestamp::from_secs(start + 60),
        sustained: true,
        tags: {
            let mut t = Tags::default();
            t.insert(tag);
            t
        },
        workload: None,
        top: Vec::new(),
    };
    let mut episodes: Vec<EpisodeSummary> = (0..40)
        .map(|i| episode(T0 + i * 3600, Tag::NvmeThermal))
        .collect();
    episodes.push(episode(T0 + 50 * 3600, Tag::Thermal));
    let chosen: Vec<i64> = newest_nvme_thermal(&episodes)
        .iter()
        .map(|e| e.start.micros() / 1_000_000)
        .collect();
    assert_eq!(chosen.len(), NVME_TEMP_EPISODES);
    assert_eq!(chosen.first(), Some(&(T0 + 39 * 3600)), "the newest first");
    assert_eq!(chosen.last(), Some(&(T0 + 8 * 3600)), "the 32nd newest");
}

/// Item 454: the thermal-management seconds of an episode add up the counter's deltas; a value that is not a finite
/// non-negative number counts as 0 (external input).
#[test]
fn the_throttle_seconds_of_an_episode_add_up_its_deltas() {
    assert_eq!(throttle_seconds([1.0, 0.0, 2.6, 0.4]), 4);
    assert_eq!(throttle_seconds([f64::NAN, -3.0, f64::INFINITY, 2.0]), 2);
    assert_eq!(throttle_seconds(std::iter::empty()), 0);
    assert_eq!(throttle_seconds([f64::MAX, f64::MAX]), u64::MAX);
}

/// Item 454 (review R472, finding 3): an episode's window ends before the next episode of its drive starts, so the
/// deltas between two close episodes count once, and its count is capped by the time that passed.
#[test]
fn an_episodes_throttle_window_stops_at_the_next_one_and_bounds_its_count() {
    use perfy_analyze::advice::workload_rules::ResourceRef;
    use perfy_analyze::score::ResourceKind;
    let episode = |start: i64, name: &str| EpisodeSummary {
        resource: ResourceRef {
            kind: ResourceKind::Disk,
            name: name.to_owned(),
            media: Some(Media::Nvme),
        },
        start: Timestamp::from_secs(start),
        end: Timestamp::from_secs(start + 60),
        sustained: true,
        tags: Tags::default(),
        workload: None,
        top: Vec::new(),
    };
    let first = episode(T0, "Drive A");
    let close = episode(T0 + 70, "Drive A");
    let other = episode(T0 + 65, "Drive B");
    let thermal = [&close, &other, &first];
    let s = 1_000_000;
    // Its own end plus the 30 s tail would reach T0 + 90 s: it stops before the next episode of Drive A.
    assert_eq!(
        throttle_window(&first, &thermal),
        (T0 * s, (T0 + 70) * s - 1)
    );
    // The last one keeps its tail; another drive's episode does not cut a window.
    assert_eq!(
        throttle_window(&close, &thermal),
        ((T0 + 70) * s, (T0 + 160) * s)
    );
    assert_eq!(
        throttle_window(&other, &thermal),
        ((T0 + 65) * s, (T0 + 155) * s)
    );
    // At most the window's length and the 30 s the first read may cover before it.
    assert_eq!(throttle_bound(T0 * s, (T0 + 90) * s), 120);
    assert_eq!(throttle_bound(5, 1), 30);
}

/// The hours [`left_out_hours`] is given: `scanned` hours of a series the scan reads, then `others` hours of a role
/// series it does not read, one hour apart from `first` (h), each with a cause naming its hour.
fn left_hours(first: i64, scanned: i64, others: i64) -> BTreeMap<i64, LeftOutHour> {
    (0..scanned + others)
        .map(|k| {
            let hour = (first + k) * HOUR_US;
            (
                hour,
                LeftOutHour {
                    cause: format!("hour {}", first + k),
                    scanned: k < scanned,
                },
            )
        })
        .collect()
}

/// Item 529 (review 529-robustness-2, BC-975): the hours the label rollups left out are read only within the scan's
/// bound of [`MAX_SCAN_HOURS`] hours in all, the newest first: with 40 ranked hours, 8 of 60 hours of a series the scan
/// does not read are read, and the other 52 are unknown without a read, as the 2 hours of a series it reads. With the
/// bound spent by the ranked hours, none is read. Before, every such hour was read, up to the 720 hours of the window.
#[test]
fn the_hours_left_out_of_the_rollups_are_read_within_the_scans_bound() {
    let ranked = |n: i64| -> (Vec<i64>, BTreeSet<i64>) {
        let hours: Vec<i64> = (0..n).map(|h| h * HOUR_US).collect();
        let set = hours.iter().copied().collect();
        (hours, set)
    };
    let (some, some_set) = ranked(40);
    let (full, full_set) = ranked(48);
    let newest: Vec<i64> = (0..8).map(|k| (1000 + 61 - k) * HOUR_US).collect();
    assert_eq!(
        (
            left_out_hours(left_hours(1000, 2, 60), &some, &some_set),
            left_out_hours(left_hours(1000, 2, 60), &full, &full_set)
        ),
        (
            (newest, 54, Some("hour 1000".to_owned()), 62),
            (Vec::new(), 62, Some("hour 1000".to_owned()), 62)
        )
    );
}

/// Item 529 (review 529-correctness-2): an hour the label rollups left out that the scan already counted (ranked beyond
/// its bound of [`MAX_SCAN_HOURS`], so not among the hours it reads) is not counted a second time, nor read: its
/// rollups hold seconds beyond the block, and the scan counts it as an hour beyond its bound. Before, the check ran
/// against the hours read only, and such an hour was added to the total again.
#[test]
fn an_hour_left_out_that_the_scan_ranked_beyond_its_bound_is_counted_once() {
    let hours: Vec<i64> = (0..48).map(|h| h * HOUR_US).collect();
    let ranked: BTreeSet<i64> = (0..50).map(|h| h * HOUR_US).collect();
    assert_eq!(
        left_out_hours(left_hours(48, 0, 3), &hours, &ranked),
        (Vec::new(), 1, Some("hour 50".to_owned()), 1)
    );
}

/// Item 559 (finding inputs-2, BC-3821): the read errors that the Inputs lines of `ReadNotes` name are escaped, so that
/// a line break in one (an SQLite message can quote the store's schema) starts no line of its own. Four errors that
/// each hold a line break and a copy of the platform facts line give four lines, none of them that line. Before, each
/// error gave two lines, one of them a copy of the platform facts line, which the reply's cap keeps in place.
#[test]
fn read_errors_with_line_breaks_stay_in_their_inputs_line() {
    let e = Some(format!(
        "disk I/O error\n{}",
        crate::advice_cmd::PLATFORM_FACTS_LINE
    ));
    let notes = ReadNotes {
        game_vram_error: e.clone(),
        memory_need_error: e.clone(),
        game_seconds_error: e.clone(),
        cool: CoolRead {
            error: e,
            ..CoolRead::default()
        },
        ..ReadNotes::default()
    };
    let text = notes_lines(&notes);
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    assert_eq!(
        (
            lines.len(),
            lines
                .iter()
                .filter(|l| **l == crate::advice_cmd::PLATFORM_FACTS_LINE)
                .count()
        ),
        (4, 0),
        "{lines:#?}"
    );
}
