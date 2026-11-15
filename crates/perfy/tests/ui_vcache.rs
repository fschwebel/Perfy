//! VCACHE-EVERYWHERE: the 3D V-Cache CCD is marked wherever the window names a CCD, in dark and light themes. The
//! mark follows the inventory's L3 facts (`cpu.pkg0.ccdC.l3_bytes`): the CCD with the strictly largest L3 reads
//! "CCD 0 (V-Cache)"; with symmetric sizes, one CCD or no facts, no CCD is marked. The pages with a CCD name are Now
//! (summary tile, CCD table, entity names, per-core table, heat-strip hover), History (legend, heat-strip hover) and
//! Components (live values, L3 facts); Compare, Timeline, Sessions, About and Explain name no CCD.
//!
//! The data is a CPU of 2 CCDs of 8 cores with 2 SMT siblings each (CPU 2k and 2k + 1 on core k, CCD = core / 8),
//! constant over the last 100 s of the committed trace.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::source::trace::TraceSource;
use perfy_model::identity::EntityKey;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};

const MIB: u64 = 1024 * 1024;

/// L3 sizes per CCD, and the CCD the facts mark.
struct Facts {
    name: &'static str,
    l3: &'static [(u16, u64)],
    vcache: Option<u16>,
}

const CASES: [Facts; 5] = [
    Facts {
        name: "CCD 0 96 MiB, CCD 1 32 MiB",
        l3: &[(0, 96 * MIB), (1, 32 * MIB)],
        vcache: Some(0),
    },
    Facts {
        name: "CCD 0 32 MiB, CCD 1 96 MiB",
        l3: &[(0, 32 * MIB), (1, 96 * MIB)],
        vcache: Some(1),
    },
    Facts {
        name: "symmetric",
        l3: &[(0, 32 * MIB), (1, 32 * MIB)],
        vcache: None,
    },
    Facts {
        name: "one size missing",
        l3: &[(0, 96 * MIB)],
        vcache: None,
    },
    Facts {
        name: "no facts",
        l3: &[],
        vcache: None,
    },
];

impl Facts {
    /// The name of CCD `ccd` that the window must use under these facts.
    fn label(&self, ccd: u16) -> String {
        if self.vcache == Some(ccd) {
            format!("CCD {ccd} (V-Cache)")
        } else {
            format!("CCD {ccd}")
        }
    }
}

/// The CPU series of the test machine, constant over the last 100 s of the committed trace, with the inventory's L3
/// facts.
fn source(facts: &Facts) -> TraceSource {
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new(
        "ui_vcache",
        "test topology of 32 logical processors",
        start,
        100,
    )
    .expect("scenario");
    b.group(group, 1_000_000).expect("group");
    let mut add = |metric: &str, entity: EntityKey, v: f64| {
        let source = perfy_model::metrics::rows(metric)
            .next()
            .expect("catalogued")
            .source;
        b.series(
            group,
            perfy_model::metrics::desc(metric, entity, source).expect("catalogued"),
            Signal::constant(v),
        )
        .expect("series");
    };
    for lp in 0..32u16 {
        let core = lp / 2;
        add(
            "cpu.busy",
            EntityKey::cpu_logical(0, core / 8, core, lp),
            0.01 + 0.03 * f64::from(lp),
        );
        add(
            "cpu.parked",
            EntityKey::cpu_logical(0, core / 8, core, lp),
            0.0,
        );
    }
    for core in 0..16u16 {
        add(
            "cpu.freq.effective",
            EntityKey::cpu_core(0, core / 8, core),
            5.0e9,
        );
    }
    for ccd in 0..2u16 {
        add(
            "cpu.busy",
            EntityKey::cpu_ccd(0, ccd),
            0.41 - 0.07 * f64::from(ccd),
        );
        add(
            "cpu.temp.ccd",
            EntityKey::cpu_ccd(0, ccd),
            60.0 + f64::from(ccd),
        );
    }
    add("cpu.busy", EntityKey::cpu_package(0), 0.38);
    add("cpu.thread.max_busy", EntityKey::system(), 0.62);
    let trace = b.build().expect("trace");
    let items = facts
        .l3
        .iter()
        .map(|(ccd, bytes)| InventoryItem {
            key: InventoryKey::new(&format!("cpu.pkg0.ccd{ccd}.l3_bytes")).expect("key"),
            value: bytes.to_string(),
        })
        .collect();
    TraceSource::new(trace).with_inventory(InventorySnapshot {
        taken_at: last_tick(&common::trace()),
        items,
    })
}

fn harness_on(facts: &Facts, look: Look, page: &str) -> Harness<'static, App> {
    let mut h = source_harness(source(facts), look);
    if page != "Now" {
        open(&mut h, page);
    }
    h.run();
    // DEC-212: Components' rows are closed until clicked; the tests read their facts and values.
    if page == "Components" {
        open_component_rows(&mut h);
    }
    h
}

/// No node of the page names the V-Cache die when the facts do not single one out.
fn assert_mark_only_where_expected(h: &Harness<'static, App>, facts: &Facts, what: &str) {
    let marked = h.query_all_by_label_contains("(V-Cache)").count();
    if facts.vcache.is_none() {
        assert_eq!(marked, 0, "{what}, {}: a mark without facts", facts.name);
    } else {
        assert!(marked > 0, "{what}, {}: no mark", facts.name);
    }
    let other = 1 - facts.vcache.unwrap_or(1);
    assert!(
        h.query_all_by_label_contains(&format!("CCD {other} (V-Cache)"))
            .next()
            .is_none(),
        "{what}, {}: the other CCD is marked",
        facts.name
    );
}

/// Now: the CCD table's names, the entity names of its values and the summary tile's CCD load.
#[test]
fn now_marks_the_v_cache_ccd_in_the_ccd_table_names_and_summary_in_both_themes() {
    for look in [DARK, LIGHT] {
        for facts in &CASES {
            let h = harness_on(facts, look, "Now");
            let what = "Now";
            for ccd in 0..2u16 {
                let label = facts.label(ccd);
                assert!(
                    h.query_by_label(&label).is_some(),
                    "{what}, {}: no CCD table row {label:?}",
                    facts.name
                );
                assert!(
                    has_value(&h, &format!("CPU {label}: Temperature")),
                    "{what}, {}: no value named for {label:?}",
                    facts.name
                );
            }
            let summary = h
                .get_by_label("Summary: CPU: CCD load")
                .value()
                .expect("the CCD load")
                // The group texts do not break inside (LC-09): a no-break space for each space.
                .replace('\u{a0}', " ");
            assert!(
                summary.starts_with(&format!("{} ", facts.label(0)))
                    && summary.contains(&format!(", {} ", facts.label(1))),
                "{what}, {}: summary {summary:?}",
                facts.name
            );
            assert_mark_only_where_expected(&h, facts, what);
        }
    }
}

/// Now: the heat-strip cell hover names its CCD with the mark.
#[test]
fn now_marks_the_v_cache_ccd_in_the_heat_strip_hover_in_both_themes() {
    for look in [DARK, LIGHT] {
        for facts in &CASES {
            let mut h = harness_on(facts, look, "Now");
            // CPU 11 is core 5 of CCD 0, CPU 27 core 13 of CCD 1.
            for (lp, core, ccd) in [(11u16, 5u16, 0u16), (27, 13, 1)] {
                h.get_by_label(&format!("CPU {lp}: load")).hover();
                h.run_steps(60);
                let text = format!("CPU {lp} ({} core {core}, SMT 1): ", facts.label(ccd));
                assert!(
                    h.query_all_by_label_contains(&text).next().is_some(),
                    "{}: no hover text starting {text:?}",
                    facts.name
                );
            }
        }
    }
}

/// Now: the expanded per-core table names the CCD of each core.
#[test]
fn now_marks_the_v_cache_ccd_in_the_per_core_table_in_both_themes() {
    for look in [DARK, LIGHT] {
        for facts in &CASES {
            let mut h = harness_on(facts, look, "Now");
            h.get_by_label("Per-core details (16 cores, 32 logical processors)")
                .click();
            h.run();
            // The CCD table row and the 8 cores of the CCD.
            for ccd in 0..2u16 {
                let label = facts.label(ccd);
                let n = h.query_all_by_label(&label).count();
                assert!(n >= 9, "{}: {n} names {label:?}", facts.name);
            }
            assert_mark_only_where_expected(&h, facts, "Now per-core");
        }
    }
}

/// The screen position of logical processor row `row` (strip order) of the History heat strip.
fn history_strip_row(h: &Harness<'static, App>, row: usize) -> egui::Pos2 {
    let strip = h.get_by_label("Measurements CPU load: heat strip").rect();
    // Rows of 4 points, a 1-point separator after the 16 rows of CCD 0.
    let y = strip.top() + 4.0 * row as f32 + if row >= 16 { 1.0 } else { 0.0 } + 2.0;
    egui::pos2(strip.center().x, y)
}

/// History: the CPU chart's legend rows and its heat-strip hover.
#[test]
fn history_marks_the_v_cache_ccd_in_the_legend_and_the_strip_hover_in_both_themes() {
    for look in [DARK, LIGHT] {
        for facts in &CASES {
            let mut h = harness_on(facts, look, "Measurements");
            h.run();
            let rows: Vec<String> = h
                .query_all_by_role(egui::accesskit::Role::CheckBox)
                .filter_map(|n| n.accesskit_node().label())
                .filter(|l| l.starts_with("Show "))
                .collect();
            for ccd in 0..2u16 {
                let row = format!("Show {}: Load", facts.label(ccd));
                assert!(
                    rows.contains(&row),
                    "{}: {row:?} not in {rows:?}",
                    facts.name
                );
            }
            for (lp, core, ccd, strip_row) in [(11u16, 5u16, 0u16, 11usize), (27, 13, 1, 27)] {
                let p = history_strip_row(&h, strip_row);
                h.event(egui::Event::PointerMoved(p));
                h.run_steps(60);
                let text = format!("CPU {lp} ({} core {core}, SMT 1): ", facts.label(ccd));
                assert!(
                    h.query_all_by_label_contains(&text).next().is_some(),
                    "{}: no strip hover text starting {text:?}",
                    facts.name
                );
            }
        }
    }
}

/// History: a chart of CCD temperatures names its lines with the mark, as the Now values do.
#[test]
fn history_marks_the_v_cache_ccd_in_the_entity_names_of_a_series_in_both_themes() {
    for look in [DARK, LIGHT] {
        for facts in &CASES {
            let h = harness_on(facts, look, "Measurements");
            for ccd in 0..2u16 {
                let name = format!("CPU {}: Temperature", facts.label(ccd));
                assert!(
                    h.query_all_by_label_contains(&name).next().is_some(),
                    "{}: no {name:?} on Measurements",
                    facts.name
                );
            }
        }
    }
}

/// Components: the live values of the CPU card and the L3 facts.
#[test]
fn components_marks_the_v_cache_ccd_in_values_and_l3_facts_in_both_themes() {
    for look in [DARK, LIGHT] {
        for facts in &CASES {
            let mut h = harness_on(facts, look, "Components");
            tall(&mut h);
            for ccd in 0..2u16 {
                let label = facts.label(ccd);
                assert!(
                    has_value(&h, &format!("CPU {label}: Temperature")),
                    "{}: no live value named for {label:?}",
                    facts.name
                );
            }
            for &(ccd, _) in facts.l3 {
                let fact = format!("L3 cache, {}", facts.label(ccd));
                assert!(has_value(&h, &fact), "{}: no fact {fact:?}", facts.name);
            }
            assert_mark_only_where_expected(&h, facts, "Components");
        }
    }
}
