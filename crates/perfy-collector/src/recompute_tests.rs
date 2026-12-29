//! Offline = online (analytics.md §14, M6b): every fixture trace F1-F15 goes through the online path (frames
//! and process sections into the frame sink's online classifier, records through the writer thread into the
//! store); the offline recompute from the store gives the stored record of every second and the stored
//! episodes exactly. The test also reports how close the stored labels come to the offline classifier on the
//! original fixture inputs, which carry signals the store does not keep yet (analytics.md §3.1).
//!
//! The fixtures written for the classifier changes after M6b.1-M6b.9 go the same way, each with a check that
//! its stored labels show the rule it was written for: F10d (DEC-150, CAPPED_SPIN), the COOLING-REF runs (DEC-152,
//! `clock_deficit` against the run's reference clock, stored as `label.clock.reference`), the AI fixtures
//! (DEC-135), a 15 fps game (GAME-LOWFPS, DEC-140), the RENDER fixtures (DEC-172) and the CPU support fixtures F16-F21 with the CS-F01 and
//! N3C-F06 regressions on the 7950X and i9-13900K layouts (`synth::Machine`, tag codes 38-43). Every fixture whose
//! labels store a reference clock is also recomputed with the stored reference clocks ignored, as the relabel does
//! (DEC-153), which must give the same records.

use super::*;
use crate::analytics::episode_row;
use crate::analytics::tests::{Harness, T0, quantized, stored_labels};
use perfy_analyze::inventory::Inventory;
use perfy_analyze::label::{LabelReason, State, Tag};
use perfy_analyze::pipeline::classify;
use perfy_analyze::record::StoredLabel;
use perfy_analyze::synth::Machine;
use perfy_analyze::workload::Workload;

#[path = "../../perfy-analyze/tests/common/mod.rs"]
#[allow(dead_code, unused_imports, clippy::all)]
mod fixture_common;

use fixture_common::{ai, cpu, render, traces};

/// A fixture trace moved to the harness's day (fixtures start at second 0).
fn shifted(inputs: &[SecondInput]) -> Vec<SecondInput> {
    inputs
        .iter()
        .map(|i| {
            let mut i = i.clone();
            i.t = Timestamp::from_micros(i.t.micros() + T0 * 1_000_000);
            i
        })
        .collect()
}

/// (state, dominant kind, workload) of a second, the verdict compared with the original fixture.
type Verdict = (
    State,
    Option<perfy_analyze::score::ResourceKind>,
    Option<perfy_analyze::workload::Workload>,
);

/// Fixtures whose signals all have a catalogued series or a stored process field (per-process GPU use and the
/// foreground since M8.13): the stored labels are the original ones. The others rely on Game Mode, PresentMon
/// frame timing (CPU and GPU busy per frame), per-process GPU memory, ADLX board power or the learned frequency
/// reference, which the store does not hold yet.
const REPRESENTABLE: [&str; 15] = [
    "F1",
    "F2",
    "F4c",
    "F4d",
    "F5",
    "F5b",
    "F6",
    "F7",
    "F7 without SDK",
    "F8",
    "F12",
    "F13",
    "F13b",
    "F14",
    "F15",
];

/// The stored input of `[from, to)` read as the relabel reads it: the stored reference clocks ignored, so that a
/// CPU_ALL run's reference is rebuilt from its own first seconds (DEC-153).
fn read_without_references(view: &StoreView, from: Timestamp, to: Timestamp) -> Stored {
    let (mut stream, facts) =
        InputStream::open(view, from, to, to, References::Ignore).expect("stream");
    let inputs = stream.next(view, to).expect("inputs");
    let labelled = stream.labelled(view, from, to).expect("labelled");
    Stored {
        layout: stream.layout,
        facts: facts.facts,
        snapshots: facts.snapshots,
        inputs,
        cfg: ClassifierConfig::default(),
        labelled,
        not_read: stream.not_read,
        left_out: stream.left_out.unwrap_or_default(),
        facts_left_out: facts.left_out,
        references_unread: stream.references_unread,
        series_unread: stream.series_unread,
        unplaced: stream.unplaced,
        read_without: Vec::new(),
        facts_moved: false,
    }
}

/// A recomputed second's label with the engine's resource binding at that second.
type BoundLabel = (
    perfy_analyze::pipeline::TickLabel,
    Vec<(perfy_analyze::score::ResourceId, EntityKey)>,
);

/// The labels of every second with the engine's resource binding at each, and the episodes of the range (those
/// still open at its end included, as when the collector stops), from one pass of the label engine.
fn labels_and_episodes(
    offline: &Stored,
) -> (Vec<BoundLabel>, Vec<perfy_analyze::pipeline::Episode>) {
    let mut engine = offline.engine();
    let mut labels = Vec::with_capacity(offline.inputs.len());
    let mut episodes = Vec::new();
    let mut settled = Vec::new();
    for i in &offline.inputs {
        engine.push(i.clone(), &mut settled);
        for s in settled.drain(..) {
            labels.push((s.label, engine.labels_bound().to_vec()));
        }
        episodes.extend(engine.take_episodes());
    }
    // The collector's stop settles the last seconds with the samples that exist.
    episodes.extend(engine.finish(&mut settled));
    for s in settled.drain(..) {
        labels.push((s.label, engine.labels_bound().to_vec()));
    }
    (labels, episodes)
}

/// The episodes of a recompute and of the store, sorted and rounded as the store keeps them.
fn same_episodes(
    name: &str,
    offline: &Stored,
    episodes: &[perfy_analyze::pipeline::Episode],
    stored: &[perfy_store::labels::EpisodeRow],
) {
    let mut recomputed: Vec<_> = episodes
        .iter()
        .filter_map(|e| episode_row(e, &offline.layout))
        .collect();
    recomputed.sort_by_key(|e| (e.start, e.resource, e.entity.clone()));
    let mut stored_sorted = stored.to_vec();
    stored_sorted.sort_by_key(|e| (e.start, e.resource, e.entity.clone()));
    let rounded = |rows: &[perfy_store::labels::EpisodeRow]| -> Vec<_> {
        rows.iter()
            .map(|e| {
                (
                    e.resource,
                    e.entity.clone(),
                    e.start,
                    e.end,
                    e.tags,
                    (e.confidence * 1e6).round() as i64,
                    e.workload,
                    e.top
                        .iter()
                        .map(|(i, s)| (i.clone(), (s * 1e4).round() as i64))
                        .collect::<Vec<_>>(),
                )
            })
            .collect()
    };
    assert_eq!(
        rounded(&recomputed),
        rounded(&stored_sorted),
        "{name}: episodes"
    );
}

/// One fixture through the online path and back.
struct Replayed {
    /// The fixture moved to the harness's day.
    inputs: Vec<SecondInput>,
    /// The records the online classifier stored.
    stored: Vec<StoredLabel>,
    /// The offline recompute's labels (stored reference clocks read).
    offline: Vec<BoundLabel>,
    episodes: usize,
}

/// Feeds `original` through the online path on `machine` (with its inventory snapshot stored before the start)
/// and asserts that the offline recompute gives the stored record of every second and the stored episodes,
/// with the stored reference clocks read (Explain, `query explain`) and, where a second stored one, ignored (the
/// relabel; without a stored reference clock both reads give the same inputs).
fn online_then_offline(
    name: &str,
    harness: &str,
    machine: Machine,
    original: &[SecondInput],
) -> Replayed {
    let inputs = shifted(original);
    let mut h = Harness::on(harness, true, machine);
    for i in &inputs {
        h.feed(i);
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let from = Timestamp::from_secs(T0);
    let to = Timestamp::from_micros(inputs.last().expect("seconds").t.micros() + 1_000_000);
    let stored = stored_labels(&view, from, to);
    assert_eq!(stored.len(), inputs.len(), "{name}: one record per second");
    let stored_episodes = view.episodes(from, to).expect("episodes").rows;
    let mut offline_labels = Vec::new();
    let mut modes = vec![(
        "stored references",
        read(&view, from, to).expect("recompute"),
    )];
    if stored.iter().any(|s| s.reference_mhz.is_some()) {
        modes.push((
            "rebuilt references",
            read_without_references(&view, from, to),
        ));
    }
    for (mode, offline) in modes {
        let (labels, episodes) = labels_and_episodes(&offline);
        assert_eq!(labels.len(), stored.len(), "{name}: one input per second");
        for ((label, bound), s) in labels.iter().zip(&stored) {
            assert_eq!(
                &quantized(label, bound),
                s,
                "{name}, {mode}: second {} differs offline",
                label.t.micros() / 1_000_000 - T0
            );
        }
        same_episodes(
            &format!("{name}, {mode}"),
            &offline,
            &episodes,
            &stored_episodes,
        );
        if offline_labels.is_empty() {
            offline_labels = labels;
        }
    }
    Replayed {
        inputs,
        stored,
        offline: offline_labels,
        episodes: stored_episodes.len(),
    }
}

#[test]
fn the_offline_recompute_equals_the_online_records_on_fixtures_f1_to_f15() {
    let mut report = Vec::new();
    for (n, (name, original)) in traces::all().into_iter().enumerate() {
        let r = online_then_offline(
            name,
            &format!("offline-online-{n}"),
            Machine::reference(),
            &original,
        );
        // X3D-PLACEMENT: the stored labels take the V-Cache CCD from the inventory's L3 facts and CCD1's parked
        // flags from the stored series.
        let x3d = r.stored.iter().any(|s| s.tags.contains(Tag::X3dMisplaced));
        match name {
            "F4c" => assert!(x3d, "F4c: the unparked CCD1 ran the game"),
            "F4d" => assert!(!x3d, "F4d: CCD1 parked, the game placed"),
            _ => {}
        }

        // How close the stored labels come to the classifier on the original inputs.
        let (reference, _) = classify(
            &original,
            &Inventory::reference_machine(),
            &perfy_analyze::ClassifierConfig::default(),
        );
        let verdict = |l: &perfy_analyze::pipeline::TickLabel| -> Verdict {
            (l.state, l.dominant.map(|d| d.kind), l.workload)
        };
        let pairs: Vec<(Verdict, Verdict)> = r
            .offline
            .iter()
            .zip(&reference)
            .map(|((online, _), offline)| (verdict(online), verdict(offline)))
            .collect();
        let limiter = pairs
            .iter()
            .filter(|(a, b)| (a.0, a.1) == (b.0, b.1))
            .count();
        let workload = pairs.iter().filter(|(a, b)| a.2 == b.2).count();
        let pct = |n: usize| 100.0 * n as f64 / pairs.len() as f64;
        report.push(format!(
            "{name:<15} {:>5} s {:>2} episode(s) | state and dominant {:>5.1} % | workload {:>5.1} %",
            r.inputs.len(),
            r.episodes,
            pct(limiter),
            pct(workload),
        ));
        if REPRESENTABLE.contains(&name) {
            assert_eq!(
                (limiter, workload),
                (pairs.len(), pairs.len()),
                "{name}: the stored data carries this fixture's signals"
            );
        }
    }
    println!("{}", report.join("\n"));
}

/// What the stored labels of a later fixture must show: the rule it was written for, read back from the store.
type Shows = fn(&[StoredLabel]) -> bool;

fn any_tag(labels: &[StoredLabel], tag: Tag) -> bool {
    labels.iter().any(|l| l.tags.contains(tag))
}

fn no_tag(labels: &[StoredLabel], tag: Tag) -> bool {
    !any_tag(labels, tag)
}

/// The last stored second's workload is GAME.
fn ends_in_game(labels: &[StoredLabel]) -> bool {
    labels
        .last()
        .is_some_and(|l| l.workload == Some(Workload::Game))
}

/// Runs each fixture with [`online_then_offline`] and checks what its stored labels show.
fn later(prefix: &str, fixtures: Vec<(&str, Machine, Vec<SecondInput>, &str, Shows)>) {
    for (n, (name, machine, inputs, rule, shows)) in fixtures.into_iter().enumerate() {
        let r = online_then_offline(name, &format!("{prefix}-{n}"), machine, &inputs);
        assert!(shows(&r.stored), "{name}: the stored labels show {rule}");
    }
}

/// DEC-150 and DEC-152 on the reference machine: the spin-waiting limiter of F10d, the cooling runs with their
/// reference clock, and GAME-LOWFPS (DEC-140).
#[test]
fn the_offline_recompute_equals_the_online_records_on_the_limiter_and_cooling_fixtures() {
    let weak = traces::cooling(|t| Some(if t < 15 { 5400.0 } else { 4800.0 }));
    let hot_start = traces::cooling(|t| Some(if t < 15 { 4900.0 } else { 4700.0 }));
    let low_fps: Vec<SecondInput> = (0..30)
        .map(|t| {
            let mut i = traces::presenting_second(t, 66.7, 60.0, 0.5);
            i.session.game_mode = Some(false);
            if let Some(f) = i.frames.as_mut() {
                f.present_mode = Some(traces::HARDWARE_INDEPENDENT_FLIP);
            }
            i
        })
        .collect();
    later(
        "offline-online-later",
        vec![
            (
                "F10d",
                Machine::reference(),
                traces::f10d(),
                "CAPPED_SPIN",
                |l| {
                    l.iter().any(|l| {
                        l.state == Some(State::Capped) && l.reason == Some(LabelReason::CappedSpin)
                    })
                },
            ),
            (
                "cooling, weak cooler",
                Machine::reference(),
                weak,
                "clock_deficit with a stored reference clock",
                |l| {
                    l.iter().any(|l| {
                        l.tags.contains(Tag::ClockDeficit)
                            && l.tags.contains(Tag::ThermalLimit)
                            && l.reference_mhz.is_some()
                    })
                },
            ),
            (
                "cooling, well cooled",
                Machine::reference(),
                traces::cooling(|_| Some(5400.0)),
                "thermal_limit without clock_deficit",
                |l| any_tag(l, Tag::ThermalLimit) && no_tag(l, Tag::ClockDeficit),
            ),
            (
                "cooling, hot start",
                Machine::reference(),
                hot_start,
                "thermal_limit without clock_deficit",
                |l| any_tag(l, Tag::ThermalLimit) && no_tag(l, Tag::ClockDeficit),
            ),
            (
                "GAME-LOWFPS 15 fps in flip mode",
                Machine::reference(),
                low_fps,
                "GAME",
                ends_in_game,
            ),
        ],
    );
}

/// DEC-135: the AI fixtures (ai-inference.md §4), each with the AI workload at some second.
#[test]
fn the_offline_recompute_equals_the_online_records_on_the_ai_fixtures() {
    later(
        "offline-online-ai",
        ai::all()
            .into_iter()
            .map(
                |(name, inputs)| -> (&str, Machine, Vec<SecondInput>, &str, Shows) {
                    (name, Machine::reference(), inputs, "the AI workload", |l| {
                        l.iter().any(|l| l.workload == Some(Workload::Ai))
                    })
                },
            )
            .collect(),
    );
}

/// Seconds of RENDER carrying `tag`, read back from the store.
fn render_with(labels: &[StoredLabel], tag: Tag) -> bool {
    labels
        .iter()
        .any(|l| l.workload == Some(Workload::Render) && l.tags.contains(tag))
}

/// RENDER (DEC-172) on the reference machine: a CPU render with its saves, a GPU render and a hardware export, each
/// with its route's tag through the store; modelling in the same program is never RENDER.
#[test]
fn the_offline_recompute_equals_the_online_records_on_the_render_fixtures() {
    let m = Machine::reference;
    later(
        "offline-online-render",
        vec![
            (
                "cpu render",
                m(),
                render::cpu_render(),
                "RENDER with render_cpu",
                |l| render_with(l, Tag::RenderCpu),
            ),
            (
                "gpu render",
                m(),
                render::gpu_render(),
                "RENDER with render_gpu",
                |l| render_with(l, Tag::RenderGpu),
            ),
            (
                "hardware export",
                m(),
                render::hardware_export(),
                "RENDER with render_hwenc",
                |l| render_with(l, Tag::RenderHwenc),
            ),
            ("modelling", m(), render::modelling(), "no RENDER", |l| {
                l.iter().all(|l| l.workload != Some(Workload::Render))
            }),
        ],
    );
}

/// The CPU support fixtures (cpu-support.md §8.3) on their layouts: tag codes 38-43 through the store.
#[test]
fn the_offline_recompute_equals_the_online_records_on_the_cpu_support_fixtures() {
    let intel = Machine::i9_13900k;
    later(
        "offline-online-cpu",
        vec![
            ("F16", intel(), cpu::f16(), "ecore_misplaced", |l| {
                any_tag(l, Tag::EcoreMisplaced) && no_tag(l, Tag::X3dMisplaced)
            }),
            (
                "F17",
                intel(),
                cpu::f17(),
                "GAME without ecore_misplaced",
                |l| ends_in_game(l) && no_tag(l, Tag::EcoreMisplaced),
            ),
            ("F18", intel(), cpu::f18(), "pl1_limit", |l| {
                any_tag(l, Tag::Pl1Limit) && no_tag(l, Tag::Pl2Limit)
            }),
            ("F19", intel(), cpu::f19(), "probable_power_limit", |l| {
                any_tag(l, Tag::ProbablePowerLimit)
            }),
            (
                "F19 TVB step",
                intel(),
                cpu::f19_tvb(),
                "no power tag",
                |l| no_tag(l, Tag::ProbablePowerLimit),
            ),
            ("CS-F01", intel(), cpu::cs_f01(), "no power tag", |l| {
                [
                    Tag::ProbablePowerLimit,
                    Tag::PptLimit,
                    Tag::Pl1Limit,
                    Tag::Pl2Limit,
                ]
                .into_iter()
                .all(|t| no_tag(l, t))
            }),
            (
                "F20",
                Machine::ryzen_7950x(),
                cpu::f20(),
                "ccd_split_game",
                |l| any_tag(l, Tag::CcdSplitGame) && no_tag(l, Tag::X3dMisplaced),
            ),
            (
                "F21",
                intel(),
                cpu::f21(),
                "prochot without thermal_limit",
                |l| any_tag(l, Tag::Prochot) && no_tag(l, Tag::ThermalLimit),
            ),
            (
                "N3C-F06",
                intel(),
                cpu::n3c_f06(),
                "pl1_limit, then probable_power_limit once the broker's reads stop",
                |l| any_tag(l, Tag::Pl1Limit) && any_tag(l, Tag::ProbablePowerLimit),
            ),
        ],
    );
}

/// The replay path (`--source replay:` at maximum speed through the console host) runs the online classifier
/// too: replayed fixture traces give one record per second, and the offline recompute equals them.
#[test]
fn replayed_fixtures_give_the_records_the_offline_recompute_gives() {
    use crate::analytics::tests::{replay, write_trace};
    for (name, original) in traces::all()
        .into_iter()
        .filter(|(n, _)| ["F1", "F2", "F6", "F14"].contains(n))
    {
        let inputs = shifted(&original);
        let dir = perfy_testkit::TestDir::new(&format!("replay-offline-{name}"));
        let trace = write_trace(&dir, &inputs);
        let db = replay(&dir, &trace);
        let view = StoreView::open(&db).expect("view");
        let from = Timestamp::from_secs(T0);
        let to = Timestamp::from_micros(inputs.last().expect("seconds").t.micros() + 1_000_000);
        let stored = stored_labels(&view, from, to);
        assert_eq!(
            stored.len(),
            inputs.len(),
            "{name}: one record per replayed second"
        );
        let labels = read(&view, from, to).expect("recompute").labels();
        for ((label, bound), s) in labels.iter().zip(&stored) {
            assert_eq!(
                &quantized(label, bound),
                s,
                "{name}: replayed second differs offline"
            );
        }
    }
}

/// 322 (review L3, BC-3024): a second the online queue dropped (stored, never classified) is a gap for Explain's
/// recompute as for the relabel and the online classifier: the seconds around it are explained with the labels
/// stored for them. Busy from second 9 and second 10 dropped: online, second 9 was settled at the gap with 7 to 9
/// (UNCONSTRAINED); stepping 10 would put 10 and 11 in its window (LIMITED).
#[test]
fn explain_treats_a_dropped_second_as_a_gap() {
    let mut h = Harness::new("recompute-dropped", true);
    for t in 0..20 {
        let i = crate::analytics::tests::second(t, 9);
        if t == 10 {
            h.feed_unclassified(&i);
        } else {
            h.feed(&i);
        }
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let from = Timestamp::from_secs(T0);
    let stored = stored_labels(&view, from, Timestamp::from_secs(T0 + 20));
    let data = read(&view, from, Timestamp::from_secs(T0 + 20)).expect("read");
    for s in stored
        .iter()
        .filter(|s| (7..13).contains(&(s.t.micros_since(from) / 1_000_000)))
    {
        let e = data.explain_kept(s.t).expect("explained");
        assert_eq!(
            (Some(e.label.state), e.label.dominant.map(|d| d.kind)),
            (s.state, s.dominant().map(|d| d.kind)),
            "second {}",
            s.t.micros_since(from) / 1_000_000
        );
    }
}

/// Item 528 (528-correctness-2, BC-3403): a stored `label.version` block that does not decode steps the seconds its
/// ticks row lists, those the online classifier settled, as labelled ones; a second the online queue dropped has no
/// tick there and stays a gap. The fixture of [`explain_treats_a_dropped_second_as_a_gap`], sealed, its block's version
/// chunk undecodable: seconds 7 to 12 are explained with their stored labels. Stepping every second of the block's
/// span stepped the dropped second 10, and second 9 read LIMITED where it was stored UNCONSTRAINED.
#[test]
fn explain_treats_a_dropped_second_in_an_undecodable_version_block_as_a_gap() {
    use crate::relabel::tests::{spoil_chunks, writer};
    let mut h = Harness::new("recompute-dropped-version-unread", true);
    for t in 0..20 {
        let i = crate::analytics::tests::second(t, 9);
        if t == 10 {
            h.feed_unclassified(&i);
        } else {
            h.feed(&i);
        }
    }
    h.stop();
    let db = h.dir.join("perfy.db");
    writer(&db)
        .seal_due(Timestamp::from_secs(T0 + 86_400 + 3600))
        .expect("seal");
    let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + 20));
    let stored: Vec<StoredLabel> = stored_labels(&StoreView::open(&db).expect("view"), from, to)
        .into_iter()
        .filter(|s| (7..13).contains(&(s.t.micros_since(from) / 1_000_000)))
        .collect();
    assert_eq!(spoil_chunks(&db, "label.version", from), 1);
    let view = StoreView::open(&db).expect("view");
    let data = read(&view, from, to).expect("read");
    let explained: Vec<_> = stored
        .iter()
        .map(|s| {
            data.explain_kept(s.t)
                .map(|e| (Some(e.label.state), e.label.dominant.map(|d| d.kind)))
        })
        .collect();
    let expected: Vec<_> = stored
        .iter()
        .map(|s| Some((s.state, s.dominant().map(|d| d.kind))))
        .collect();
    assert_eq!(
        (stored.len(), explained),
        (5, expected),
        "seconds 7 to 12 but the dropped 10"
    );
}

/// Item 528 (528-tests-2, BC-3404): a `label.confidence` block that does not decode leaves out exactly the seconds
/// whose thinning it leaves unknown: off the IDLE grid, without stored process rows, and IDLE by their stored state.
/// Idle seconds around ten busy seconds without a process section (no rows either, a busy state): the busy seconds off
/// the grid are read. Without the IDLE condition they were left out too.
#[test]
fn a_confidence_block_that_does_not_decode_leaves_out_only_the_idle_seconds_without_rows() {
    use crate::relabel::tests::{spoil_chunks, writer};
    let mut h = Harness::new("recompute-confidence-unread", true);
    for t in 0..120 {
        let busy = (60..70).contains(&t);
        let mut i = crate::analytics::tests::second(t, if busy { 0 } else { i64::MAX });
        if busy {
            i.processes = None;
        }
        h.feed(&i);
    }
    h.stop();
    let db = h.dir.join("perfy.db");
    writer(&db)
        .seal_due(Timestamp::from_secs(T0 + 86_400 + 3600))
        .expect("seal");
    let (from, to) = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + 120));
    // From the intact store: the seconds off the grid without rows, by whether their stored state is IDLE.
    let (idle, busy): (Vec<StoredLabel>, Vec<StoredLabel>) = {
        let view = StoreView::open(&db).expect("view");
        let rows = proc_seconds(&view, from, to).expect("rows");
        stored_labels(&view, from, to)
            .into_iter()
            .filter(|s| off_grid(s.t.micros()) && !rows.contains_key(&s.t.micros()))
            .partition(|s| s.state == Some(State::Idle))
    };
    let ticks = |labels: &[StoredLabel]| -> std::collections::BTreeSet<i64> {
        labels.iter().map(|s| s.t.micros()).collect()
    };
    assert_eq!(spoil_chunks(&db, "label.confidence", from), 1);
    let view = StoreView::open(&db).expect("view");
    let data = read(&view, from, to).expect("read");
    let left_out: std::collections::BTreeSet<i64> = data.left_out.iter().copied().collect();
    assert_eq!(
        (left_out, busy.is_empty()),
        (ticks(&idle), false),
        "the busy seconds without rows: {:?}",
        ticks(&busy)
    );
}

/// A recomputed range of 20 stored seconds whose facts are those of the reference machine, with a snapshot of
/// different facts taken in it: what [`Stored::explain`] moves into its engine (item 562).
fn data_with_facts(name: &str) -> Stored {
    let mut h = Harness::new(name, true);
    for t in 0..20 {
        h.feed(&crate::analytics::tests::second(t, 9));
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let from = Timestamp::from_secs(T0);
    let mut data = read(&view, from, Timestamp::from_secs(T0 + 20)).expect("read");
    data.facts = MachineFacts::from_items(&perfy_analyze::synth::reference_facts());
    data.snapshots = vec![(
        Timestamp::from_secs(T0 + 5),
        MachineFacts {
            gpus: Vec::new(),
            ..data.facts.clone()
        },
    )];
    data
}

/// Item 562 (BC-3476): Explain moves the machine facts into its engine instead of cloning them, and explains as it did
/// with the copy: the same trace for a second before the snapshot's facts apply and for one after.
#[test]
fn explain_gives_the_same_trace_with_the_facts_moved_as_with_a_copy() {
    let seconds = [Timestamp::from_secs(T0 + 3), Timestamp::from_secs(T0 + 12)];
    let kept = data_with_facts("recompute-explain-moves-facts-same");
    let kept: Vec<_> = seconds.iter().map(|t| kept.explain_kept(*t)).collect();
    let moved: Vec<_> = seconds
        .iter()
        .map(|t| data_with_facts("recompute-explain-moves-facts-same").explain(*t))
        .collect();
    assert_eq!((moved.iter().all(Option::is_some), moved), (true, kept));
}

/// Item 562 (BC-3476): the facts of an explained `Stored` are moved out, so a second explanation is refused instead of
/// replayed from no facts, and the lookups that the caller reads afterwards still answer.
#[test]
fn a_stored_range_explains_once_and_keeps_its_other_fields() {
    let mut data = data_with_facts("recompute-explain-moves-facts-once");
    let at = Timestamp::from_secs(T0 + 12);
    let first = data.explain(at).is_some();
    let (facts, snapshots) = (data.facts.clone(), data.snapshots.len());
    assert_eq!(
        (first, facts, snapshots, data.explain(at), data.inputs.len()),
        (true, MachineFacts::default(), 0, None, 20)
    );
}

/// 322 (review M1, BC-3024): a short LV-03 stall has inputs and no stored label; Explain steps it as the online
/// classifier did (its state carried across, LV-SR-03) instead of reading a gap.
#[test]
fn explain_carries_the_state_across_a_short_stall() {
    let mut h = Harness::new("recompute-stall", true);
    for i in &crate::analytics::tests::short_stall_run() {
        h.feed(i);
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let from = Timestamp::from_secs(T0);
    let stored = stored_labels(&view, from, Timestamp::from_secs(T0 + 40));
    let data = read(&view, from, Timestamp::from_secs(T0 + 40)).expect("read");
    for s in stored
        .iter()
        .filter(|s| (12..30).contains(&(s.t.micros_since(from) / 1_000_000)))
    {
        let e = data.explain_kept(s.t).expect("explained");
        assert_eq!(
            (Some(e.label.state), e.label.dominant.map(|d| d.kind)),
            (s.state, s.dominant().map(|d| d.kind)),
            "second {}",
            s.t.micros_since(from) / 1_000_000
        );
    }
}

/// 513-robustness-2: over a process block that is not read, the stream feeds the slow samples up to each second it
/// leaves out, so that it holds no more than one slice of them (the bound of the module doc): F10d with a 10 s
/// `cpu.pl1.limit` series, the 04:00 process block undecodable, read in 300 s slices. Before the fix every slow
/// sample since 04:00 stayed in `InputStream::slow` until the next second read.
#[test]
fn the_slow_samples_held_over_a_block_that_is_not_read_stay_within_a_slice() {
    use crate::relabel::tests::{corrupt_proc_block, f10d, live_with};
    use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
    const SLOW: GroupId = GroupId(3);
    const SLICE_S: i64 = 300;
    let inputs = f10d(4 * 3600 - 1500);
    let (first, last) = (inputs[0].t, inputs[inputs.len() - 1].t);
    let h = live_with("recompute-slow-unread", &inputs, false, |w, _| {
        w.register_group(SLOW, "10s", 10_000_000).expect("group");
        let desc = perfy_model::metrics::desc("cpu.pl1.limit", EntityKey::cpu_package(0), "pawnio")
            .expect("desc");
        let id = w.register_series(&desc, SLOW, first).expect("series");
        let mut t = first;
        while t <= last {
            let sample = Sample {
                value: Some(125.0),
                flags: SampleFlags::NONE,
            };
            let frame = GroupFrame {
                group: SLOW,
                tick: t,
                samples: vec![(id, sample)],
            };
            assert!(w.accept(&frame).expect("frame"));
            t = Timestamp::from_micros(t.micros() + 10_000_000);
        }
    });
    let db = h.dir.join("perfy.db");
    corrupt_proc_block(&db, ANALYSED_GROUP, Timestamp::from_secs(T0 + 4 * 3600));
    let view = StoreView::open(&db).expect("view");
    let to = Timestamp::from_micros(last.micros() + 1_000_000);
    let (mut stream, _) =
        InputStream::open(&view, first, to, to, References::Ignore).expect("stream");
    let mut held = 0usize;
    let mut from = first;
    while from < to {
        let next = Timestamp::from_micros(from.micros() + SLICE_S * 1_000_000).min(to);
        stream.next(&view, next).expect("inputs");
        held = held.max(
            stream
                .slow
                .values()
                .map(|s| s.values.len() + s.unread.len())
                .sum(),
        );
        from = next;
    }
    let left_out: u64 = stream.not_read.iter().map(|n| n.seconds).sum();
    assert_eq!(
        (
            left_out,
            held <= usize::try_from(SLICE_S / 10).expect("small")
        ),
        (1397, true),
        "{held} slow values held at most"
    );
}

/// Item 528 (BC-977): the stream leaves out the seconds of each stored block of the analysed group in which the samples
/// of series the mapper reads do not decode, one entry per block. F10d across 04:00, read in 300 s slices: the 00:00
/// block's `frame.time.p50` chunk and every `cpu.busy` chunk of the 04:00 block undecodable. The 00:00 block's 1500 s
/// name `frame.time.p50` alone; the 04:00 block's 1397 s name the first `cpu.busy` series and count the others; no
/// second is read.
#[test]
fn the_seconds_of_a_block_whose_samples_do_not_decode_are_left_out_once_per_block() {
    use crate::relabel::tests::{ACROSS_04, f10d, f10d_live, spoil_chunks};
    let dir = perfy_testkit::TestDir::new("recompute-chunks-unread");
    let db = f10d_live(&dir, false);
    let (b0, b4) = (
        Timestamp::from_secs(T0),
        Timestamp::from_secs(T0 + 4 * 3600),
    );
    assert_eq!(spoil_chunks(&db, "frame.time.p50", b0), 1);
    let busy = spoil_chunks(&db, "cpu.busy", b4);
    assert!(busy > 1, "{busy} cpu.busy chunks");
    let inputs = f10d(ACROSS_04);
    let (first, last) = (inputs[0].t, inputs[inputs.len() - 1].t);
    let to = Timestamp::from_micros(last.micros() + 1_000_000);
    let view = StoreView::open(&db).expect("view");
    let (mut stream, _) =
        InputStream::open(&view, first, to, to, References::Ignore).expect("stream");
    let mut read = 0usize;
    let mut from = first;
    while from < to {
        let next = Timestamp::from_micros(from.micros() + 300 * 1_000_000).min(to);
        read += stream.next(&view, next).expect("inputs").len();
        from = next;
    }
    let entries: Vec<(Timestamp, String, usize, u64)> = stream
        .not_read
        .iter()
        .map(|n| match &n.cause {
            Cause::Samples { metric, more, .. } => (n.block, metric.clone(), *more, n.seconds),
            other => (n.block, format!("{other:?}"), 0, n.seconds),
        })
        .collect();
    assert_eq!(
        (read, entries),
        (
            0,
            vec![
                (b0, "frame.time.p50".to_owned(), 0, 1500),
                (b4, "cpu.busy".to_owned(), busy - 1, 1397)
            ]
        )
    );
}

/// 571-tests-1: the grid of a slower group's block whose ticks are unknown starts at the first multiple of the period
/// at or after the range's start and ends before its end, empty for an empty range or a period of 0 or less, and
/// never before the range at the ends of the time scale (rounded up through a saturating sum, a start within a
/// period of `i64::MAX` gave a tick before it).
#[test]
fn the_tick_grid_of_a_block_lies_within_its_range() {
    const MAX: i64 = i64::MAX;
    let cases = [
        grid_ticks(10, 0, 30),
        grid_ticks(10, 5, 35),
        grid_ticks(10, 0, 31),
        grid_ticks(10, -25, 0),
        grid_ticks(10, 30, 30),
        grid_ticks(10, 40, 30),
        grid_ticks(0, 0, 30),
        grid_ticks(-10, 0, 30),
        grid_ticks(10, MAX - 5, MAX),
        grid_ticks(10, i64::MIN, i64::MIN + 20),
    ];
    assert_eq!(
        cases,
        [
            vec![0, 10, 20],
            vec![10, 20, 30],
            vec![0, 10, 20, 30],
            vec![-20, -10],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![i64::MIN + 8, i64::MIN + 18],
        ]
    );
}

/// The live store of the compile scenario moved 120 s back, across midnight (from 23:58:00 to 00:01:59), with a 10 s
/// `cpu.ppt.limit` series of the Ryzen Master SDK (its 1 s series left out), whose block of the day before, up to
/// midnight, does not decode, and is then moved to quarantine when `moved`; returns its harness (the store is its
/// `perfy.db`) and the scenario's first second and end.
fn slow_across_midnight(name: &str, moved: bool) -> (Harness, Timestamp, Timestamp) {
    use crate::relabel::tests::{compile_with_dpc, move_spoiled, slow_live_of, spoil_chunks};
    let inputs: Vec<SecondInput> = compile_with_dpc()
        .into_iter()
        .map(|mut i| {
            i.t = Timestamp::from_micros(i.t.micros() - 120 * 1_000_000);
            i
        })
        .collect();
    let (first, last) = (inputs[0].t, inputs[inputs.len() - 1].t);
    let h = slow_live_of(
        name,
        &["rmsdk"],
        ("cpu.ppt.limit", "rmsdk", EntityKey::cpu_package(0)),
        142.0,
        &inputs,
    );
    let db = h.dir.join("perfy.db");
    let day_before = Timestamp::from_secs(T0 - 86_400);
    assert_eq!(spoil_chunks(&db, "cpu.ppt.limit", day_before), 1);
    if moved {
        assert_eq!(move_spoiled(&db, day_before), 1);
    }
    (h, first, Timestamp::from_micros(last.micros() + 1_000_000))
}

/// The records of the seconds an [`InputStream`] over `[from, to)` of `db` left out, read in slices of `slice_s`
/// seconds from `from`.
fn left_out_in_slices(
    db: &std::path::Path,
    from: Timestamp,
    to: Timestamp,
    slice_s: i64,
) -> Vec<NotRead> {
    let view = StoreView::open(db).expect("view");
    let (mut stream, _) =
        InputStream::open(&view, from, to, to, References::Ignore).expect("stream");
    let mut at = from;
    while at < to {
        let next = Timestamp::from_micros(at.micros() + slice_s * 1_000_000).min(to);
        stream.next(&view, next).expect("inputs");
        at = next;
    }
    stream.not_read
}

/// Item 571 (571-tests-1, BC-3454): the seconds that use the samples of a slower group's block that does not decode are
/// the same whether the stream reads its range whole or in slices whose boundaries fall between a sample's tick and the
/// seconds that use it. The 10 s series' day block up to midnight does not decode: its last sample, of 23:59:50, is
/// used up to 00:00:09, after which the sample of midnight, which decodes, is the newest; the 120 s from 23:58:10 to
/// 00:00:09 are left out. Read in 25 s slices, a slice starts at 00:00:05, after the block's end: the stream keeps the
/// block until three periods after its end, so 00:00:05 to 00:00:09 are left out as in the whole read; dropped at its
/// end, they were read without the series.
#[test]
fn the_seconds_that_use_an_undecodable_slow_block_are_the_same_read_whole_or_in_slices() {
    let (h, first, to) = slow_across_midnight("recompute-slow-slices", false);
    let db = h.dir.join("perfy.db");
    let whole = left_out_in_slices(&db, first, to, 3600);
    let sliced = left_out_in_slices(&db, first, to, 25);
    let spans: Vec<(Timestamp, Timestamp, u64)> =
        whole.iter().map(|n| (n.first, n.last, n.seconds)).collect();
    assert_eq!(
        (&sliced, spans),
        (
            &whole,
            vec![(
                Timestamp::from_secs(T0 - 110),
                Timestamp::from_secs(T0 + 9),
                120
            )]
        )
    );
}

/// Item 571 (571-tests-1, BC-3454): a stream's first slice reads the slower groups' rows moved to quarantine over the
/// three periods before it, whose samples its seconds use, as it reads their stored rows. The store of
/// [`the_seconds_that_use_an_undecodable_slow_block_are_the_same_read_whole_or_in_slices`] read from 00:00:05, after
/// the end of the block that does not decode, in place and moved: both leave out 00:00:05 to 00:00:09, which use its
/// last sample. Without the look-back the moved block, which ends before the range, was not read, and those seconds
/// were read without the series.
#[test]
fn a_streams_first_slice_reads_a_moved_slow_block_that_ends_before_it() {
    let from = Timestamp::from_secs(T0 + 5);
    let left_out = |name: &str, moved: bool| {
        let (h, _, to) = slow_across_midnight(name, moved);
        left_out_in_slices(&h.dir.join("perfy.db"), from, to, 3600)
            .iter()
            .map(|n| (n.first, n.last, n.seconds))
            .collect::<Vec<_>>()
    };
    let expected = vec![(from, Timestamp::from_secs(T0 + 9), 5)];
    assert_eq!(
        (
            left_out("recompute-slow-look-back-in-place", false),
            left_out("recompute-slow-look-back-moved", true)
        ),
        (expected.clone(), expected)
    );
}

/// A raw row of [`moved_rows`]: its group, its series' metric (`None`: a ticks row), and its block's start and end (µs
/// after T0).
type MovedRow = (GroupId, Option<&'static str>, i64, i64);

/// The live store of the compile scenario (240 s from T0) with a 10 s `cpu.ppt.limit` series of the Ryzen Master SDK
/// (its 1 s series left out), and `rows` in quarantine, as a damaged or tampered file can hold them. Gives the seconds
/// that one slice over the whole store leaves out (first, last, how many) and the blocks of slower groups the stream
/// then holds.
fn left_out_beside(name: &str, rows: &[MovedRow]) -> (Vec<(i64, i64, u64)>, usize) {
    use crate::relabel::tests::slow_live;
    let h = slow_live(
        name,
        &["rmsdk"],
        ("cpu.ppt.limit", "rmsdk", EntityKey::cpu_package(0)),
        142.0,
    );
    let db = h.dir.join("perfy.db");
    let from = Timestamp::from_secs(T0);
    let to = Timestamp::from_secs(T0 + 240);
    let id = |metric: &str| {
        let view = StoreView::open(&db).expect("view");
        let entries = view.series().expect("catalogue");
        entries
            .iter()
            .find(|e| e.metric == metric)
            .map(|e| i64::from(e.id.0))
            .expect("series")
    };
    let metrics: BTreeSet<&str> = rows.iter().filter_map(|r| r.1).collect();
    let ids: BTreeMap<&str, i64> = metrics.into_iter().map(|m| (m, id(m))).collect();
    let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    for (k, (group, metric, start, end)) in rows.iter().enumerate() {
        conn.execute(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
             VALUES (?1, ?2, ?3, 'spoiled', x'', ?4, ?5, ?6)",
            (
                from.micros() + start,
                if metric.is_some() { "raw_chunk" } else { "raw_ticks" },
                k as i64,
                i64::from(group.0),
                metric.and_then(|m| ids.get(m)),
                from.micros() + end,
            ),
        )
        .expect("insert");
    }
    conn.execute_batch("COMMIT").expect("commit");
    drop(conn);
    let view = StoreView::open(&db).expect("view");
    let (mut stream, _) =
        InputStream::open(&view, from, to, to, References::Ignore).expect("stream");
    stream.next(&view, to).expect("inputs");
    let after = |t: Timestamp| t.micros() / 1_000_000 - T0;
    (
        stream
            .not_read
            .iter()
            .map(|n| (after(n.first), after(n.last), n.seconds))
            .collect(),
        stream.slow_unread.len(),
    )
}

const S: i64 = 1_000_000;
const DAY: i64 = 86_400 * S;

/// Security review recompute-4: two moved rows of one block start with different ends, the series' chunk (its stored end
/// damaged, 100 s after the start) and the group's ticks row (the whole day). Every sample of the day is unread, and the
/// seconds that use one keep their labels: 230, as with the ticks row alone. The stream held the first row's block only,
/// so from the sample of 100 s on it found no block for the sample, and the seconds were relabelled without the series.
#[test]
fn two_moved_rows_of_one_start_and_different_ends_leave_out_the_longer_block() {
    use crate::relabel::tests::SLOW_GROUP;
    let ticks = (SLOW_GROUP, None, 0, DAY);
    let chunk = (SLOW_GROUP, Some("cpu.ppt.limit"), 0, 100 * S);
    let alone = left_out_beside("recompute-slow-one-end", &[ticks]).0;
    let both = left_out_beside("recompute-slow-two-ends", &[chunk, ticks]).0;
    let seconds = |runs: &[(i64, i64, u64)]| {
        (
            runs.first().map(|r| r.0),
            runs.last().map(|r| r.1),
            runs.iter().map(|r| r.2).sum::<u64>(),
        )
    };
    assert_eq!(
        (seconds(&alone), seconds(&both)),
        ((Some(10), Some(239), 230), (Some(10), Some(239), 230))
    );
}

/// Security review recompute-1: as many moved ticks rows of the slower group as one read takes (8,192), each a block of
/// its own that starts 1 µs after the one before, which only a damaged or tampered file holds. The stream held one entry
/// per row and slow series, checked against every other, and searched them at every second. The rows past the bound of
/// blocks are one block over the range read: every second is left out, and one block is held.
#[test]
fn moved_slow_rows_past_the_bound_of_blocks_are_one_block() {
    use crate::relabel::tests::SLOW_GROUP;
    let n = i64::try_from(MAX_QUARANTINED_READ).expect("bound");
    let rows: Vec<MovedRow> = (0..n).map(|k| (SLOW_GROUP, None, k, DAY)).collect();
    assert_eq!(
        left_out_beside("recompute-slow-many-moved", &rows),
        (vec![(0, 239, 240)], 1)
    );
}

/// The same for the analysed group: 8,192 moved chunks of `cpu.busy`, each a block of its own. Each second was looked up
/// among them, and noted for the source of each.
#[test]
fn moved_rows_of_the_analysed_group_past_the_bound_of_blocks_are_one_block() {
    let n = i64::try_from(MAX_QUARANTINED_READ).expect("bound");
    let rows: Vec<MovedRow> = (0..n)
        .map(|k| (ANALYSED_GROUP, Some("cpu.busy"), k, 4 * 3600 * S - k))
        .collect();
    assert_eq!(
        left_out_beside("recompute-many-moved", &rows).0,
        [(0, 239, 240)]
    );
}

/// Measures one slice of 1,800 s (a relabel slice) of an ordinary store, and of a store with 8,192 moved ticks rows of
/// a slower group that holds 1,000 series the mapper reads, the crafted case of security review recompute-1.
#[test]
fn slow_bench_a_slice_with_moved_rows_of_a_slower_group() {
    use crate::relabel::tests::{f10d, live};
    let h = live("bench-recompute-slice", &f10d(0), false);
    let db = h.dir.join("perfy.db");
    let inputs = f10d(0);
    let from = inputs[0].t;
    let to = Timestamp::from_micros(from.micros() + 1_800 * S);
    let bench = |what: &str| {
        let view = StoreView::open(&db).expect("view");
        let mut took: Vec<f64> = (0..15)
            .map(|_| {
                let (mut stream, _) =
                    InputStream::open(&view, from, to, to, References::Ignore).expect("stream");
                let started = std::time::Instant::now();
                let inputs = stream.next(&view, to).expect("inputs");
                std::hint::black_box(inputs);
                started.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        took.sort_by(f64::total_cmp);
        println!(
            "BENCH a slice of 1,800 s, {what}: median {:.1} ms, best {:.1} ms (15 runs)",
            took[7], took[0]
        );
    };
    bench("nothing moved");
    let group = GroupId(4);
    {
        let mut w = crate::relabel::tests::writer(&db);
        w.register_group(group, "30s", 30 * S).expect("group");
        for k in 0..1_000 {
            let entity = EntityKey::disk(&format!("model {k}"), "S1").expect("entity");
            let desc = perfy_model::metrics::desc("disk.temp", entity, "nvme").expect("desc");
            w.register_series(&desc, group, from).expect("series");
        }
    }
    let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
    conn.execute(
        "WITH RECURSIVE n(k) AS (SELECT 0 UNION ALL SELECT k + 1 FROM n WHERE k < 8191) \
         INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
         SELECT ?1 + k, 'raw_ticks', k, 'spoiled', x'', ?2, NULL, ?3 FROM n",
        (from.micros(), i64::from(group.0), T0 * S + DAY),
    )
    .expect("insert");
    drop(conn);
    bench("8,192 moved ticks rows of a group of 1,000 series");
}
