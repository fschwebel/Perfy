//! The "AI inference" card of Now (docs/design/ai-inference.md section 5, AI.4) over synthetic series: the live label
//! says local AI, `gpu.proc.*` gives the placement, `label.tags` the phase and the hidden slow-downs, in dark and
//! light themes. The card is hidden for any other workload, and draws whatever the series hold.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use egui_kittest::kittest::Queryable;
use perfy::ui::source::trace::TraceSource;
use perfy_analyze::label::{Tag, Tags};
use perfy_model::frame::{Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_replay::trace::{Trace, TraceSeries};
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};

/// The workload code of local AI (analytics.md section 4).
const AI: f64 = 4.0;
const GIB: u64 = 1_073_741_824;
const PID: u64 = 4242;

/// What the synthetic session holds.
struct Session {
    workload: f64,
    tags: Vec<Tag>,
    mem_bw_on: bool,
    /// The inference process's local and non-local GPU memory.
    first: (f64, f64),
    /// The other holder of GPU memory: pid and local bytes.
    second: Option<(f64, f64)>,
}

impl Session {
    fn ai(tags: &[Tag], first: (u64, u64)) -> Session {
        Session {
            workload: AI,
            tags: tags.to_vec(),
            mem_bw_on: false,
            first: (first.0 as f64, first.1 as f64),
            second: None,
        }
    }
}

/// The fixture trace with `s` overlaid: the label's workload and tags, the MEM_BW role and the two largest GPU
/// memory holders on the fixture's ADLX GPU, and process 4242 named `ollama.exe` among the process rows.
fn trace(s: &Session) -> Trace {
    let mut trace = fixture_trace();
    let state = trace
        .header
        .series
        .iter()
        .find(|x| x.desc.key.metric.as_str() == "label.state")
        .expect("the fixture has the label");
    let group = state.group;
    let gpu = trace
        .header
        .series
        .iter()
        .find(|x| x.desc.key.metric.as_str() == "gpu.vram.used")
        .expect("the fixture has a GPU")
        .desc
        .key
        .entity
        .clone();
    let mut next = trace
        .header
        .series
        .iter()
        .map(|x| x.id.0)
        .max()
        .unwrap_or(0);
    let mut added: Vec<(SeriesId, f64)> = Vec::new();
    let mut add = |trace: &mut Trace, metric: &str, entity: EntityKey, value: f64| {
        let source = perfy_model::metrics::rows(metric)
            .next()
            .expect("catalogued")
            .source;
        next += 1;
        trace.header.series.push(TraceSeries {
            id: SeriesId(next),
            group,
            desc: perfy_model::metrics::desc(metric, entity, source).expect("catalogued"),
        });
        added.push((SeriesId(next), value));
    };
    let bits = s.tags.iter().fold(Tags::EMPTY, |mut t, tag| {
        t.insert(*tag);
        t
    });
    add(
        &mut trace,
        "label.workload",
        EntityKey::system(),
        s.workload,
    );
    add(
        &mut trace,
        "label.tags",
        EntityKey::system(),
        bits.bits() as f64,
    );
    add(
        &mut trace,
        "label.role.mem_bw",
        EntityKey::memory(),
        if s.mem_bw_on { 1.0 } else { 0.0 },
    );
    add(&mut trace, "gpu.proc.first.pid", gpu.clone(), PID as f64);
    add(&mut trace, "gpu.proc.first.local", gpu.clone(), s.first.0);
    add(
        &mut trace,
        "gpu.proc.first.non_local",
        gpu.clone(),
        s.first.1,
    );
    if let Some((pid, local)) = s.second {
        add(&mut trace, "gpu.proc.second.pid", gpu.clone(), pid);
        add(&mut trace, "gpu.proc.second.local", gpu.clone(), local);
        add(&mut trace, "gpu.proc.second.non_local", gpu, 0.0);
    }
    for f in trace.frames.iter_mut().filter(|f| f.group == group) {
        for (id, v) in &added {
            f.samples.push((
                *id,
                Sample {
                    value: Some(*v),
                    flags: SampleFlags::NONE,
                },
            ));
        }
    }
    let last = trace.processes.last_mut().expect("process rows");
    let rows = &mut last.data.rows;
    rows[0].pid = PID;
    rows[0].image = "ollama.exe".into();
    if let Some((pid, _)) = s.second {
        rows[1].pid = pid as u64;
        rows[1].image = "chrome.exe".into();
    }
    trace
}

fn inventory() -> InventorySnapshot {
    InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items: vec![InventoryItem {
            key: InventoryKey::new("memory.0.configured_speed").expect("key"),
            value: "4800 MT/s".to_owned(),
        }],
    }
}

/// An inventory of `items` (key, value), taken at the trace's last tick.
fn inventory_of(items: &[(&str, &str)]) -> InventorySnapshot {
    InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items: items
            .iter()
            .map(|(k, v)| InventoryItem {
                key: InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
    }
}

/// Item 387 (BC-3110): the card's system memory bandwidth uses the channels the modules use, as the advice reads them,
/// and says "two channels assumed" only when the inventory does not tell; it assumed two channels without saying so.
#[test]
fn the_ceiling_names_the_channels_its_bandwidth_assumes() {
    let mut s = Session::ai(&[Tag::Offload, Tag::Generate], (15 * GIB, 6 * GIB));
    s.mem_bw_on = true;
    for (items, channels) in [
        (
            vec![
                ("memory.0.configured_speed", "4800 MT/s"),
                ("memory.0.bank", "P0 CHANNEL A"),
                ("memory.1.configured_speed", "4800 MT/s"),
                ("memory.1.bank", "P0 CHANNEL B"),
            ],
            ", two channels).",
        ),
        (
            vec![
                ("memory.0.configured_speed", "4800 MT/s"),
                ("memory.0.locator", "DIMM 0"),
                ("memory.1.configured_speed", "4800 MT/s"),
                ("memory.1.locator", "DIMM 1"),
            ],
            ", two channels assumed).",
        ),
    ] {
        let mut h = source_harness(
            TraceSource::new(trace(&s)).with_inventory(inventory_of(&items)),
            DARK,
        );
        tall(&mut h);
        let ceiling = value_of(&h, "AI token ceiling");
        assert!(ceiling.contains(channels), "{channels} in {ceiling}");
    }
}

fn harness(s: &Session, look: Look) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = source_harness(TraceSource::new(trace(s)).with_inventory(inventory()), look);
    tall(&mut h);
    h
}

#[test]
fn the_card_is_hidden_unless_the_workload_is_local_ai() {
    for look in [DARK, LIGHT] {
        let mut s = Session::ai(&[], (GIB, 0));
        s.workload = 2.0;
        let h = harness(&s, look);
        assert!(!has_value(&h, "AI process"));
        assert!(h.query_by_label("AI inference").is_none());
        let h = harness(&Session::ai(&[], (GIB, 0)), look);
        assert!(h.query_by_label("AI inference").is_some());
    }
}

/// A model that does not fit in VRAM: the placement says how much is in system memory, the limiter is the offload
/// with a warning dot, the ceiling is given with its inputs and the free fixes are listed.
#[test]
fn an_offloaded_model_shows_its_placement_a_warning_and_the_ceiling() {
    for look in [DARK, LIGHT] {
        let mut s = Session::ai(&[Tag::Offload, Tag::Generate], (15 * GIB, 6 * GIB));
        s.mem_bw_on = true;
        let h = harness(&s, look);
        let p = profile(look);
        let q = |metric: &str, b: u64| p.quantity(perfy_model::units::Unit::Byte, metric, b as f64);
        assert_eq!(
            value_of(&h, "AI process"),
            format!("ollama.exe (PID {PID}), the process holding the most GPU memory")
        );
        assert_eq!(
            value_of(&h, "AI placement"),
            format!(
                "{} in VRAM, {} in system memory",
                q("gpu.proc.first.local", 15 * GIB),
                q("gpu.proc.first.non_local", 6 * GIB)
            )
        );
        assert_eq!(value_of(&h, "AI phase"), "Token generation");
        assert_eq!(
            value_of(&h, "AI limiter"),
            "Limited by: part of the model is in system memory"
        );
        let v = visuals(&h);
        assert_eq!(
            dot_before(&h, "AI limiter"),
            Some(perfy::ui::widgets::warn_colour_in(&v)),
            "an offload is a warning"
        );
        let ceiling = value_of(&h, "AI token ceiling");
        // Item 387 (BC-3113): the advice's wording: "about", plain words, the whole model as the second figure, and
        // why the real rates are higher; never "at most" for a figure below the real limit. One module is one channel
        // (BC-3110).
        assert!(
            ceiling.starts_with("About ")
                && ceiling.contains(" tokens per second as the model is placed now (")
                && ceiling
                    .contains(", one channel). With the whole model in graphics memory, about 28.")
                && ceiling.ends_with("so the real rates are somewhat higher.")
                && !ceiling.contains("at most"),
            "{ceiling}"
        );
        // H2-17: the same sizes as the placement line, in the same units and number style, and no jargon.
        for size in [
            q("gpu.proc.first.local", 15 * GIB),
            q("gpu.proc.first.non_local", 6 * GIB),
        ] {
            assert!(ceiling.contains(&size), "{size} in {ceiling}");
        }
        for jargon in [
            " GB in",
            "KV cache",
            "lower bound",
            "tokens/s",
            "VRAM",
            "estimate",
            "=",
        ] {
            assert!(!ceiling.contains(jargon), "{jargon} in {ceiling}");
        }
        assert!(value_of(&h, "AI note: offload").contains("a smaller quantisation"));
    }
}

/// A model that fits and generates from VRAM: bandwidth-bound by nature, so neutral, with no note.
#[test]
fn generation_from_vram_is_neutral_and_has_no_note() {
    for look in [DARK, LIGHT] {
        let h = harness(
            &Session::ai(&[Tag::Generate, Tag::VramBw], (12 * GIB, 0)),
            look,
        );
        assert_eq!(
            value_of(&h, "AI limiter"),
            "Limited by: VRAM bandwidth (normal for token generation)"
        );
        assert_eq!(dot_before(&h, "AI limiter"), None, "neutral");
        assert!(h.query_all_by_label_contains("AI note:").next().is_none());
        assert!(h.query_by_label("No hidden slow-down found.").is_some());
        assert_eq!(value_of(&h, "AI phase"), "Token generation");
    }
}

#[test]
fn the_phase_between_replies_and_the_prompt_phase_are_named() {
    for look in [DARK, LIGHT] {
        let h = harness(&Session::ai(&[], (12 * GIB, 0)), look);
        assert_eq!(value_of(&h, "AI phase"), "Between replies");
        assert_eq!(value_of(&h, "AI limiter"), "Limited by: the runtime waits");
        let h = harness(&Session::ai(&[Tag::Prefill], (12 * GIB, 0)), look);
        assert_eq!(value_of(&h, "AI phase"), "Prompt processing");
    }
}

/// `wrong_gpu` and `vram_taken` are warnings with an action; the holder of the VRAM is named by its image.
#[test]
fn a_wrong_gpu_and_a_taken_vram_are_warnings_with_their_actions() {
    for look in [DARK, LIGHT] {
        let mut s = Session::ai(
            &[Tag::WrongGpu, Tag::VramTaken, Tag::KvGrowth, Tag::CpuSplit],
            (3 * GIB, GIB),
        );
        s.second = Some((777.0, (3 * GIB) as f64));
        let h = harness(&s, look);
        let p = profile(look);
        assert_eq!(
            value_of(&h, "AI limiter"),
            "Limited by: runs on the integrated GPU"
        );
        assert!(value_of(&h, "AI note: wrong_gpu").contains("select the discrete GPU"));
        let taken = value_of(&h, "AI note: vram_taken");
        assert!(
            taken.contains(&format!(
                "chrome.exe holds {}",
                p.quantity(
                    perfy_model::units::Unit::Byte,
                    "gpu.proc.second.local",
                    (3 * GIB) as f64
                )
            )),
            "{taken}"
        );
        assert!(value_of(&h, "AI note: kv_growth").contains("shorter context"));
        assert!(value_of(&h, "AI note: cpu_split").contains("fewer CPU threads"));
        let v = visuals(&h);
        let warn = Some(perfy::ui::widgets::warn_colour_in(&v));
        assert_eq!(dot_before(&h, "AI note: wrong_gpu"), warn);
        assert_eq!(dot_before(&h, "AI note: vram_taken"), warn);
        assert_eq!(dot_before(&h, "AI note: kv_growth"), None, "a hint");
        assert_eq!(dot_before(&h, "AI note: cpu_split"), None, "a hint");
    }
}

/// Fault tests: an unknown process, absurd sizes and tags beyond the known codes are drawn, never a crash; the other
/// cards keep drawing.
#[test]
fn absurd_values_are_drawn_without_failing_the_other_cards() {
    for look in [DARK, LIGHT] {
        let mut s = Session::ai(&[Tag::Offload], (0, 0));
        s.first = (1.0e30, 1.0e30);
        let h = harness(&s, look);
        assert!(has_value(&h, "AI placement"));
        assert!(has_value(&h, "AI limiter"));
        assert!(
            h.query_all_by_label("CPU").next().is_some(),
            "the other cards draw"
        );
        let mut s = Session::ai(&[], (GIB, 0));
        s.first = (f64::NAN, -5.0);
        let h = harness(&s, look);
        assert!(
            has_value(&h, "AI placement"),
            "NaN and negative sizes read as zero"
        );
    }
}

/// LE-14, item 434: a process id is a name, not an amount: the GPU's largest memory user, whose name the window could
/// not read, reads "process 4242", not "process 4 242" (the frame target already read without grouping). In both
/// themes.
#[test]
fn process_ids_are_not_digit_grouped_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = harness(&Session::ai(&[], (GIB, 0)), look);
        let pid = h
            .query_all_by_label_contains("Largest GPU memory user")
            .find_map(|n| {
                (egui_kittest::kittest::NodeT::accesskit_node(&n).role()
                    == egui::accesskit::Role::Unknown)
                    .then(|| n.value())
                    .flatten()
            })
            .expect("the largest GPU memory user");
        assert_eq!(pid, format!("process {PID}"));
    }
}

/// Bug class BC-2853 (LV-09), item 434: a process id has no minimum or maximum ("2892 | 2892 | 38128" read as a range
/// of process ids), and a row of names or IDs has no 15-minute cells at all (they were dashes). In both themes.
#[test]
fn process_ids_have_no_minimum_or_maximum_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = harness(&Session::ai(&[], (GIB, 0)), look);
        let cells: Vec<(String, String)> = h
            .query_all_by_label_contains("Largest GPU memory user: ")
            .filter_map(|n| {
                let label = egui_kittest::kittest::NodeT::accesskit_node(&n).label()?;
                Some((label, n.value()?))
            })
            .collect();
        assert!(cells.is_empty(), "{cells:?}");
        // The amounts of the same user keep their range.
        assert!(
            h.query_all_by_label_contains("Largest user's VRAM: Min")
                .next()
                .is_some()
        );
    }
}
