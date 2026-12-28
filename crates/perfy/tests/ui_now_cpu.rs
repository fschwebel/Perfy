//! Behaviour tests of the Now CPU card (UIR-10, ui-review-2026-10-06.md §3.1 and §4.1) through AccessKit, in dark
//! and light themes: the package block with Load as the headline and Utility secondary, the CCD table against the
//! aggregates of `cpu_view`, the 32-cell heat strip, the collapsed per-core, scheduler and remaining-value sections,
//! the "Busiest CPU" and "Busiest thread" terms, and the card height before expansion.
//!
//! The data is the recorded E2E trace with the vendor-source fixture (`common::fixture_trace`) plus a 2 CCD x 8 core
//! x 2 SMT topology with constant values, the class of the gallery machine.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::cpu_view;
use perfy::ui::source::trace::TraceSource;
use perfy_model::frame::{Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_replay::trace::{Trace, TraceSeries};
use perfy_testkit::check;
use perfy_testkit::rng::Rng;

const CCDS: u16 = 2;
const CORES_PER_CCD: u16 = 8;
const SMT: u16 = 2;
const LPS: usize = (CCDS * CORES_PER_CCD * SMT) as usize;
const CORES: usize = (CCDS * CORES_PER_CCD) as usize;

/// The constant values of the added CPU series.
#[derive(Debug, Clone)]
struct Machine {
    /// `cpu.busy` per logical processor (ratio), by Windows number.
    load: Vec<f64>,
    /// `cpu.parked` per logical processor.
    parked: Vec<bool>,
    /// `cpu.freq.effective` per core (Hz).
    clock: Vec<f64>,
    /// `cpu.power.core` per core (W).
    power: Vec<f64>,
    /// `cpu.busy` of CCD 0 as the collector writes it (CCD 1 has none: the card uses the mean of its logical
    /// processors).
    ccd0_load: f64,
}

impl Machine {
    /// The gallery's load pattern: the game's threads on CCD 0, CCD 1 light; CPU 30 parked.
    fn gallery() -> Machine {
        let load: Vec<f64> = (0..LPS)
            .map(|lp| {
                let (core, t) = (lp / 2, (lp % 2) as f64);
                match core {
                    0 => 0.88 - 0.4 * t,
                    1 | 2 => 0.62 - 0.25 * t,
                    3..8 => 0.34 - 0.012 * (lp % 16) as f64,
                    _ => 0.09 + 0.004 * (lp % 16) as f64,
                }
            })
            .collect();
        Machine {
            load,
            parked: (0..LPS).map(|lp| lp == 30).collect(),
            clock: (0..CORES)
                .map(|c| {
                    if c < 8 {
                        5.55e9 - 2e7 * c as f64
                    } else {
                        5.1e9
                    }
                })
                .collect(),
            power: (0..CORES)
                .map(|c| if c < 8 { 7.8 - 0.5 * c as f64 } else { 1.6 })
                .collect(),
            ccd0_load: 0.35,
        }
    }

    fn random(rng: &mut Rng) -> Machine {
        Machine {
            load: (0..LPS)
                .map(|_| (rng.below(1001) as f64) / 1000.0)
                .collect(),
            parked: (0..LPS).map(|_| rng.chance(0.2)).collect(),
            clock: (0..CORES)
                .map(|_| 4e8 + rng.below(5_600) as f64 * 1e6)
                .collect(),
            power: (0..CORES).map(|_| rng.below(400) as f64 / 10.0).collect(),
            ccd0_load: rng.below(1001) as f64 / 1000.0,
        }
    }
}

/// `trace` with the CPU series of `m` added to the group of its package load, each sample constant.
fn with_cpu(mut trace: Trace, m: &Machine) -> Trace {
    let pkg = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "cpu.busy")
        .expect("the trace has the package load");
    let group = pkg.group;
    let mut next = trace
        .header
        .series
        .iter()
        .map(|s| s.id.0)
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
    for ccd in 0..CCDS {
        for k in 0..CORES_PER_CCD {
            let core = ccd * CORES_PER_CCD + k;
            let c = usize::from(core);
            let core_key = EntityKey::cpu_core(0, ccd, core);
            add(
                &mut trace,
                "cpu.freq.effective",
                core_key.clone(),
                m.clock[c],
            );
            add(&mut trace, "cpu.power.core", core_key, m.power[c]);
            for t in 0..SMT {
                let lp = core * SMT + t;
                let key = EntityKey::cpu_logical(0, ccd, core, lp);
                let l = usize::from(lp);
                add(&mut trace, "cpu.busy", key.clone(), m.load[l]);
                add(
                    &mut trace,
                    "cpu.parked",
                    key,
                    if m.parked[l] { 1.0 } else { 0.0 },
                );
            }
        }
    }
    add(
        &mut trace,
        "cpu.busy",
        EntityKey::cpu_ccd(0, 0),
        m.ccd0_load,
    );
    add(&mut trace, "cpu.utility", EntityKey::cpu_ccd(0, 0), 0.52);
    add(&mut trace, "cpu.utility", EntityKey::cpu_package(0), 0.41);
    add(
        &mut trace,
        "cpu.privileged",
        EntityKey::cpu_package(0),
        0.03,
    );
    add(&mut trace, "cpu.dpc", EntityKey::cpu_ccd(0, 1), 0.001);
    add(&mut trace, "cpu.thread.max_busy", EntityKey::system(), 0.97);
    add(&mut trace, "cpu.queue.ready", EntityKey::system(), 3.0);
    add(
        &mut trace,
        "cpu.freq.actual",
        EntityKey::cpu_package(0),
        5.35e9,
    );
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
    trace
}

fn machine_harness(m: &Machine, look: Look) -> Harness<'static, App> {
    source_harness(TraceSource::new(with_cpu(fixture_trace(), m)), look)
}

/// The latest value of `metric` on `entity` in the app's model.
fn model_value(h: &Harness<'static, App>, metric: &str, entity: &str) -> Option<f64> {
    let model = &h.state().model;
    model
        .series
        .values()
        .find(|s| s.metric() == metric && s.desc.key.entity.as_str() == entity)
        .and_then(|s| model.last_value(s.id))
}

/// The CPU card's rectangle: from its title to the lowest node of its column above the next card. The GPU card
/// stands beside it when both fit their columns, else under it (BC-305).
fn cpu_card_rect(h: &Harness<'static, App>) -> egui::Rect {
    let below_strip = h
        .query_all_by_label_contains("Summary: ")
        .map(|n| n.rect().bottom())
        .fold(f32::NEG_INFINITY, f32::max);
    let title = h
        .query_all_by_label("CPU")
        .map(|n| n.rect())
        .filter(|r| r.top() > below_strip)
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("the CPU card");
    let gpu = h
        .query_all_by_label("GPU")
        .map(|n| n.rect())
        .filter(|r| r.top() > below_strip)
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("the GPU card");
    let beside = (gpu.top() - title.top()).abs() < 1.0;
    let right = if beside {
        gpu.left()
    } else {
        h.ctx.viewport_rect().right()
    };
    let next_row = h
        .query_all_by_label("Memory")
        .map(|n| n.rect().top())
        .chain((!beside).then_some(gpu.top()))
        .filter(|t| *t > title.top())
        .fold(f32::INFINITY, f32::min);
    let bottom = h
        .query_all_by_label_contains("")
        .map(|n| n.rect())
        .filter(|r| {
            r.left() >= title.left() - 1.0
                && r.left() < right
                && r.top() >= title.top()
                && r.top() < next_row
        })
        .map(|r| r.bottom())
        .fold(title.bottom(), f32::max);
    egui::Rect::from_min_max(title.min, egui::pos2(right, bottom))
}

/// The named values (role Unknown) inside the CPU card, without the heat strip's cells.
fn card_values(h: &Harness<'static, App>) -> Vec<(String, egui::Rect)> {
    let card = cpu_card_rect(h);
    h.query_all_by_role(egui::accesskit::Role::Unknown)
        .filter_map(|n| n.accesskit_node().label().map(|l| (l, n.rect())))
        .filter(|(l, r)| card.contains(r.center()) && !l.ends_with(": load"))
        .collect()
}

/// Bug class BC-2001: the package limit rows (PPT, TDC, EDC and their limits, 101.2 W of 200.0 W) are not cut: each
/// value's text fits its cell (the bleed included) uncut, in both themes. Sized for "99.9 W" they read "101.2 ..." once
/// the window drew with Inter (DEC-174).
#[test]
fn the_package_limit_values_fit_their_cells() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        let font = egui::TextStyle::Body.resolve(&h.ctx.style_of(h.ctx.theme()));
        let mut checked = 0;
        for node in h.query_all_by_role(egui::accesskit::Role::Unknown) {
            let Some(label) = node.accesskit_node().label() else {
                continue;
            };
            if !["PPT", "TDC", "EDC"].iter().any(|m| label.contains(m)) {
                continue;
            }
            let Some(text) = node.value() else {
                continue;
            };
            let width = h.ctx.fonts_mut(|f| {
                f.layout_no_wrap(text.clone(), font.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            });
            // The node is the text as laid out in its cell, the bleed included: a cut text is narrower than itself.
            let room = node.rect().width();
            assert!(
                width <= room + 0.5,
                "{label}: {text:?} needs {width}, has {room}"
            );
            checked += 1;
        }
        assert!(checked >= 3, "the limit rows are drawn: {checked}");
    }
}

#[test]
fn the_card_keeps_within_its_height_bound_before_expansion() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        let height = cpu_card_rect(&h).height();
        println!("CPU card height before expansion: {height} points");
        // UIR-10's 320 points at egui's sizes; at DEC-174's, 320 x 14 / 12.5 for the text and 8 more for the
        // card's 14-point margins (10 before).
        assert!(height <= 366.0, "CPU card height {height}");
    }
}

/// UIR-10 "at most 12 CPU value nodes before expansion": the package block and the CCD table take at most 12 lines;
/// no per-core or per-logical-processor value is shown outside the heat strip.
#[test]
fn before_expansion_the_card_shows_at_most_12_lines_of_values() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        let values = card_values(&h);
        let mut tops: Vec<i32> = values.iter().map(|(_, r)| r.top().round() as i32).collect();
        tops.sort_unstable();
        tops.dedup_by(|a, b| (*a - *b).abs() <= 3);
        assert!(tops.len() <= 12, "{} lines: {values:?}", tops.len());
        assert!(
            values.iter().all(|(l, _)| !l.starts_with("Core ")
                && !l.starts_with("CPU core ")
                && !l.starts_with("CPU CCD 0 core")),
            "{values:?}"
        );
        assert_eq!(h.query_all_by_label_contains(": load").count(), LPS);
    }
}

/// LUI-18: the package power of the energy meter (EMI) is not beside the SDK's PPT any more, which is the package
/// power of the always-visible part; it is under "Other values", labelled as the energy meter's, with a hover
/// text that says how the two differ, in both themes.
#[test]
fn the_package_power_says_it_comes_from_the_energy_meter() {
    use perfy::ui::pages::now::PACKAGE_POWER;
    let label = format!("CPU package 0: {PACKAGE_POWER}");
    for look in [DARK, LIGHT] {
        let mut h = machine_harness(&Machine::gallery(), look);
        assert!(has_value(&h, "CPU package 0: PPT"));
        assert!(!has_value(&h, "CPU package 0: Package power"));
        h.get_by_label("Scheduler and counters").scroll_to_me();
        h.run();
        h.get_by_label("Scheduler and counters").click();
        h.run();
        assert!(has_value(&h, "CPU package 0: Package power"));
        assert!(h.query_by_label(&label).is_some());
        h.get_by_label("CPU package 0: Package power")
            .scroll_to_me();
        h.run();
        h.get_by_label("CPU package 0: Package power").hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains("PPT is the SMU's own package power")
                .count()
                > 0,
            "no hover text"
        );
    }
}

#[test]
fn load_is_the_headline_and_utility_the_secondary_value() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        let p = profile(look);
        let ratio = |v: f64| p.quantity(perfy_model::units::Unit::Ratio, "cpu.busy", v);
        let load = model_value(&h, "cpu.busy", "cpu/pkg0").expect("package load");
        assert_eq!(value_of(&h, "CPU package 0: Load"), ratio(load));
        assert_eq!(value_of(&h, "CPU package 0: Utility"), ratio(0.41));
        // LUI-49: no "(i)" marker; the explanation is the label's hover text, as for the other labels.
        assert!(h.query_by_label("Utility").is_some());
        assert!(h.query_all_by_label_contains("(i)").next().is_none());
        // Load comes first in the card, Utility after it on the same line.
        let (l, u) = (
            h.get_by_label("CPU package 0: Load").rect(),
            h.get_by_label("CPU package 0: Utility").rect(),
        );
        assert!((l.top() - u.top()).abs() < 1.0 && l.left() < u.left());
        assert!(
            cpu_view::UTILITY_TOOLTIP.contains("Task Manager shows Utility"),
            "the hover text"
        );
    }
}

#[test]
fn max_cpu_and_busiest_thread_name_different_quantities() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        let p = profile(look);
        let ratio = |v: f64| p.quantity(perfy_model::units::Unit::Ratio, "cpu.busy", v);
        assert_eq!(
            value_of(&h, &format!("System: {}", cpu_view::BUSIEST_THREAD)),
            ratio(0.97)
        );
        assert!(h.query_by_label(cpu_view::BUSIEST_THREAD).is_some());
        // "Busiest CPU" is a column of the CCD table only.
        let max_cpu: Vec<String> = card_values(&h)
            .into_iter()
            .map(|(l, _)| l)
            .filter(|l| l.contains(cpu_view::MAX_CPU))
            .collect();
        assert_eq!(
            max_cpu,
            ["CPU CCD 0: Busiest CPU", "CPU CCD 1: Busiest CPU"]
        );
        assert!(h.query_by_label_contains("Max thread").is_none());
    }
}

#[test]
fn tctl_reads_against_the_htc_limit_with_its_headroom() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        let p = profile(look);
        let c = |v: f64| p.quantity(perfy_model::units::Unit::Celsius, "cpu.tctl", v);
        let tctl = h
            .state()
            .model
            .series
            .values()
            .find(|s| s.metric() == "cpu.tctl" && s.desc.key.source.as_str() == "rmsdk")
            .and_then(|s| h.state().model.last_value(s.id))
            .expect("Tctl");
        // UIR-21: one Tctl line, from the SDK (the preferred source); PawnIO's is in its hover text. UIR-22: one
        // node reads Tctl against the HTC limit with the headroom; the share follows the bar.
        assert_eq!(
            value_of(&h, "CPU package 0: Tctl"),
            format!("{} of {} ({} headroom)", c(tctl), c(95.0), c(95.0 - tctl))
        );
        assert_eq!(
            value_of(&h, "CPU package 0: Tctl: share"),
            format!("{}\u{a0}%", p.number(tctl / 95.0 * 100.0, 0))
        );
        assert!(!has_value(&h, "CPU package 0: HTC limit"));
        assert!(
            h.query_by_label_contains("Tctl, Board sensors (PawnIO)")
                .is_none()
        );
        assert!(
            h.query_by_label_contains("Tctl, Ryzen Master SDK")
                .is_none()
        );
    }
}

/// The text of a ratio, a clock pair, a temperature and a power, as the card writes them.
fn expected_row(h: &Harness<'static, App>, look: Look, ccd: u16) -> Vec<(String, String)> {
    use perfy_model::units::Unit;
    let p = profile(look);
    let ratio = |v: f64| p.quantity(Unit::Ratio, "cpu.busy", v);
    let dash = |v: Option<String>| v.unwrap_or_else(|| "\u{2013}".to_owned());
    let cores: Vec<u16> = (0..CORES_PER_CCD)
        .map(|k| ccd * CORES_PER_CCD + k)
        .collect();
    let lps: Vec<(u16, u16)> = cores
        .iter()
        .flat_map(|&c| (0..SMT).map(move |t| (c, c * SMT + t)))
        .collect();
    let lp_key = |c: u16, lp: u16| format!("cpu/pkg0/ccd{ccd}/core{c}/lp{lp}");
    let core_key = |c: u16| format!("cpu/pkg0/ccd{ccd}/core{c}");
    let loads: Vec<(u16, f64)> = lps
        .iter()
        .filter_map(|&(c, lp)| model_value(h, "cpu.busy", &lp_key(c, lp)).map(|v| (lp, v)))
        .collect();
    let load = model_value(h, "cpu.busy", &format!("cpu/pkg0/ccd{ccd}"))
        .or_else(|| cpu_view::mean(loads.iter().map(|(_, v)| *v)));
    let clocks = cores
        .iter()
        .filter_map(|&c| model_value(h, "cpu.freq.effective", &core_key(c)));
    let clock = cpu_view::mean_max(clocks).map(|c| perfy::ui::pages::now::clock_text(&p, c));
    let power = cpu_view::sum(
        cores
            .iter()
            .filter_map(|&c| model_value(h, "cpu.power.core", &core_key(c))),
    );
    let temp = model_value(h, "cpu.temp.ccd", &format!("cpu/pkg0/ccd{ccd}"));
    let (parked, flags) = cpu_view::parked(
        lps.iter()
            .filter_map(|&(c, lp)| model_value(h, "cpu.parked", &lp_key(c, lp))),
    );
    let e = format!("CPU CCD {ccd}");
    vec![
        (format!("{e}: Load"), dash(load.map(ratio))),
        (
            format!("{e}: Busiest CPU"),
            dash(cpu_view::busiest(loads.iter().copied()).map(|(_, v)| ratio(v))),
        ),
        (format!("{e}: Effective clock, mean / maximum"), dash(clock)),
        (
            format!("{e}: Temperature"),
            dash(temp.map(|t| p.quantity(Unit::Celsius, "cpu.temp.ccd", t))),
        ),
        (
            format!("{e}: Cores power"),
            dash(power.map(|w| p.quantity(Unit::Watt, "cpu.power.cores", w))),
        ),
        (format!("{e}: Parked"), format!("{parked}/{flags}")),
    ]
}

/// The CCD table shows the collector's CCD load (CCD 0) or the mean of the logical processors (CCD 1), the busiest
/// logical processor, the effective clock mean and maximum, the temperature, the sum of the cores' power and the
/// parked count, for random machines.
#[test]
fn ccd_table_values_equal_the_computed_means_and_maxima() {
    check("now-cpu-ccd-table", 6, |rng, case| {
        let m = Machine::random(rng);
        let look = if case % 2 == 0 { DARK } else { LIGHT };
        let h = machine_harness(&m, look);
        for ccd in 0..CCDS {
            for (name, expected) in expected_row(&h, look, ccd) {
                let shown = value_of(&h, &name);
                if shown != expected {
                    return Err(format!("{name}: {shown}, expected {expected}"));
                }
            }
        }
        // The CCD 1 load is the mean of its logical processors, not the package or CCD 0 value.
        let mean: f64 = m.load[16..].iter().sum::<f64>() / 16.0;
        let shown = value_of(&h, "CPU CCD 1: Load");
        let expected = profile(look).quantity(perfy_model::units::Unit::Ratio, "cpu.busy", mean);
        if shown == expected {
            Ok(())
        } else {
            Err(format!("CCD 1 load {shown}, expected {expected}"))
        }
    });
}

#[test]
fn a_parked_logical_processor_reports_parked() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        assert_eq!(
            h.get_by_label("CPU 30: load").value().as_deref(),
            Some("parked")
        );
        let busy = h.get_by_label("CPU 0: load").value().expect("value");
        assert_eq!(busy, format!("{}\u{a0}%", profile(look).number(88.0, 0)));
        assert_eq!(value_of(&h, "CPU CCD 1: Parked"), "1/16");
    }
}

#[test]
fn the_cell_hover_names_position_load_clock_and_parking() {
    let h = machine_harness(&Machine::gallery(), LIGHT);
    let mut h = h;
    h.get_by_label("CPU 11: load").hover();
    h.run_steps(60);
    let load = 0.34 - 0.012 * 11.0;
    let text = format!(
        "CPU 11 (CCD 0 core 5, SMT 1): {}\u{a0}%, effective clock 5.45\u{a0}GHz, not parked",
        profile(LIGHT).number(load * 100.0, 0)
    );
    assert!(h.query_by_label(&text).is_some(), "no hover text {text:?}");
}

#[test]
fn expanding_the_details_shows_16_core_rows() {
    for look in [DARK, LIGHT] {
        let mut h = machine_harness(&Machine::gallery(), look);
        let heading = "Per-core details (16 cores, 32 logical processors)";
        assert!(h.query_by_label_contains("Core 5: ").is_none());
        h.get_by_label(heading).click();
        h.run();
        let rows = h
            .query_all_by_label_contains(": Effective clock")
            .filter(|n| {
                n.accesskit_node()
                    .label()
                    .is_some_and(|l| l.starts_with("Core ") && l.ends_with(": Effective clock"))
            });
        assert_eq!(rows.count(), CORES);
        let p = profile(look);
        let load = 0.34 - 0.012 * 11.0;
        assert_eq!(
            value_of(&h, "Core 5: CPU 11"),
            p.quantity(perfy_model::units::Unit::Ratio, "cpu.busy", load)
        );
        assert_eq!(
            value_of(&h, "Core 5: Power"),
            p.quantity(perfy_model::units::Unit::Watt, "cpu.power.core", 7.8 - 2.5)
        );
        // UIR-D6: MHz in the per-core table only.
        let clock = value_of(&h, "Core 5: Effective clock");
        assert_eq!(clock, p.mhz(5.45e9));
        assert!(clock.ends_with("\u{a0}MHz"), "{clock}");
    }
}

#[test]
fn scheduler_counters_and_other_values_wait_behind_their_header() {
    for look in [DARK, LIGHT] {
        let mut h = machine_harness(&Machine::gallery(), look);
        assert!(!has_value(&h, "CPU package 0: Privileged time"));
        assert!(!has_value(&h, "CPU package 0: Clock"));
        assert!(h.query_by_label("Other values").is_none());
        h.get_by_label("Scheduler and counters").click();
        h.run();
        assert!(h.query_by_label("Other values").is_some());
        let p = profile(look);
        let ratio = |v: f64| p.quantity(perfy_model::units::Unit::Ratio, "cpu.busy", v);
        assert_eq!(value_of(&h, "CPU package 0: Privileged time"), ratio(0.03));
        assert_eq!(value_of(&h, "CPU CCD 1: DPC time"), ratio(0.001));
        assert_eq!(value_of(&h, "System: Ready threads"), "3");
        assert_eq!(
            value_of(&h, "CPU package 0: Clock"),
            p.quantity(perfy_model::units::Unit::Hertz, "cpu.freq.actual", 5.35e9)
        );
    }
}

/// Without a topology (the recorded trace lists the package only) the card shows no CCD table, strip or details.
#[test]
fn a_package_only_trace_shows_the_package_block_only() {
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source(), look);
        assert!(has_value(&h, "CPU package 0: Load"));
        assert!(h.query_by_label_contains(": load").is_none());
        assert!(h.query_by_label_contains("Per-core details").is_none());
        // The CCD temperatures of the fixture make a CCD table without loads.
        assert_eq!(value_of(&h, "CPU CCD 0: Busiest CPU"), "\u{2013}");
    }
}

/// UIR-19: informational text on the CPU card is body size (no egui small style).
#[test]
fn the_cpu_card_uses_no_small_text() {
    let text = include_str!("../src/ui/pages/now/cpu_card.rs");
    let needle = [".sm", "all()"].concat();
    assert!(!text.contains(&needle));
}

/// UIR-07 in the CCD table: when the loads of CCD 1 stop 20 s before the end, its load and Busiest CPU give their age
/// in the weak colour; its other values, and CCD 0, stay current.
#[test]
fn stale_inputs_age_only_the_values_they_feed() {
    let mut trace = with_cpu(fixture_trace(), &Machine::gallery());
    let cut = last_tick(&trace)
        .checked_add_micros(-20_000_000)
        .expect("in range");
    let stopped: Vec<SeriesId> = trace
        .header
        .series
        .iter()
        .filter(|s| {
            s.desc.key.metric.as_str() == "cpu.busy"
                && s.desc.key.entity.as_str().starts_with("cpu/pkg0/ccd1/")
        })
        .map(|s| s.id)
        .collect();
    assert_eq!(stopped.len(), 16);
    for f in trace.frames.iter_mut().filter(|f| f.tick > cut) {
        f.samples.retain(|(id, _)| !stopped.contains(id));
    }
    for look in [DARK, LIGHT] {
        let h = source_harness(TraceSource::new(trace.clone()), look);
        for name in ["CPU CCD 1: Load", "CPU CCD 1: Busiest CPU"] {
            let v = value_of(&h, name);
            assert!(v.ends_with(" old"), "{name}: {v}");
        }
        for name in [
            "CPU CCD 1: Effective clock, mean / maximum",
            "CPU CCD 1: Temperature",
            "CPU CCD 1: Parked",
            "CPU CCD 0: Load",
            "CPU CCD 0: Busiest CPU",
        ] {
            let v = value_of(&h, name);
            assert!(!v.ends_with(" old"), "{name}: {v}");
        }
    }
}

/// `trace` with every sample of the series of `metric` on the entities `on` flagged ESTIMATED.
fn flag_estimated(mut trace: Trace, metric: &str, on: &[EntityKey]) -> Trace {
    let ids: Vec<SeriesId> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.metric.as_str() == metric && on.contains(&s.desc.key.entity))
        .map(|s| s.id)
        .collect();
    assert_eq!(ids.len(), on.len(), "{metric}");
    for f in &mut trace.frames {
        for (id, sample) in &mut f.samples {
            if ids.contains(id) {
                sample.flags = SampleFlags::ESTIMATED;
            }
        }
    }
    trace
}

/// Item 346 (BC-3075): a maximum is drawn weak for an estimated input only when it is that input's reading. With
/// CCD 1's cores estimated, the package's "5.55 GHz max" (Core 0, measured) on the card and on the CPU tile is
/// drawn as current, and its hover text names the estimated cores; so is CCD 0's Busiest CPU (CPU 0, measured)
/// while its other logical processors are estimated. With Core 0 and CPU 0 estimated, the three are weak. In both
/// themes.
#[test]
fn a_maximum_is_weak_only_when_its_own_input_is_estimated() {
    use perfy::ui::tone::Tone;
    const CLOCK: &str = "CPU package 0: Max effective clock";
    const BUSIEST: &str = "CPU CCD 0: Busiest CPU";
    let gallery = || with_cpu(fixture_trace(), &Machine::gallery());
    let ccd1_cores: Vec<EntityKey> = (8..16).map(|c| EntityKey::cpu_core(0, 1, c)).collect();
    let ccd0_others: Vec<EntityKey> = (1..16)
        .map(|lp| EntityKey::cpu_logical(0, 0, lp / 2, lp))
        .collect();
    let others = flag_estimated(
        flag_estimated(gallery(), "cpu.freq.effective", &ccd1_cores),
        "cpu.busy",
        &ccd0_others,
    );
    let own = flag_estimated(
        flag_estimated(
            gallery(),
            "cpu.freq.effective",
            &[EntityKey::cpu_core(0, 0, 0)],
        ),
        "cpu.busy",
        &[EntityKey::cpu_logical(0, 0, 0, 0)],
    );
    // The words of the clock's source, as the window says them after "estimated".
    let source = perfy_model::metrics::rows("cpu.freq.effective")
        .next()
        .expect("catalogued")
        .source;
    let how =
        perfy::ui::model::estimated_text(source == perfy::ui::model::ESTIMATED_PROCESSORS_SOURCE);
    let how = how.strip_prefix("estimated: ").expect("the flag's words");
    for look in [DARK, LIGHT] {
        for (trace, weak) in [(&others, false), (&own, true)] {
            let mut h = source_harness(TraceSource::new(trace.clone()), look);
            let weak_colour = Tone::Weak.colour_in(&visuals(&h));
            for name in [CLOCK, BUSIEST] {
                assert_eq!(text_colour(&h, name) == weak_colour, weak, "{name}");
            }
            assert_eq!(
                value_of(&h, CLOCK),
                format!("{} max", perfy::ui::pages::now::ghz(&profile(look), 5.55e9))
            );
            let tiles = perfy::ui::pages::now::tiles(&h.state().model, &profile(look));
            let tile_clock = tiles
                .iter()
                .flat_map(|(_, t)| &t.secondary)
                .find(|s| s.name == "Max effective clock")
                .expect("the CPU tile's clock");
            assert_eq!(tile_clock.weak, weak, "{}", tile_clock.text);
            h.get_by_label(CLOCK).hover();
            h.run_steps(60);
            let names: Vec<String> = if weak {
                vec![cpu_view::core_label(0)]
            } else {
                (8..16).map(cpu_view::core_label).collect()
            };
            let line = format!(
                "The maximum is Core 0's reading. Estimated {how}: {}.",
                names.join(", ")
            );
            assert!(
                h.query_by_label_contains(&line).is_some(),
                "no hover text {line:?}"
            );
        }
    }
}

/// §3.1 (BC-165): each CCD row's swatch has the role colour of its History line (`cpu_view::role_colour`: CCD 0
/// role colour 1, CCD 1 role colour 2), in both themes.
#[test]
fn the_ccd_swatches_take_the_history_role_colours_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        let shapes = h.output().shapes.clone();
        for ccd in 0..CCDS {
            let label = h
                .get_all_by_label(&format!("CCD {ccd}"))
                .map(|n| n.rect())
                .find(|r| r.width() > 0.0)
                .expect("a CCD row");
            let swatch = shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Rect(r)
                        if r.rect.size() == egui::vec2(10.0, 10.0)
                            && r.rect.right() <= label.left()
                            && label.y_range().contains(r.rect.center().y) =>
                    {
                        Some(r.fill)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no swatch left of CCD {ccd}"));
            let expected =
                cpu_view::role_colour(cpu_view::CpuRole::Ccd(ccd), &h.ctx.global_style().visuals);
            assert_eq!(swatch, expected, "CCD {ccd}");
            assert_eq!(
                swatch,
                perfy::ui::palette::categorical(usize::from(ccd), &h.ctx.global_style().visuals)
            );
        }
    }
}

/// The labels of the page that a screen reader reads as a blank: Label nodes without text.
fn empty_labels(h: &Harness<'static, App>) -> usize {
    h.query_all_by_role(egui::accesskit::Role::Label)
        .filter(|n| {
            n.value().unwrap_or_default().trim().is_empty()
                && n.accesskit_node()
                    .label()
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
        })
        .count()
}

/// BC-176: the scheduler table's corner and its missing cells, the per-core table's missing siblings and the heat
/// strip's caption were empty labels; with every section expanded, the card has none, in both themes.
#[test]
fn the_expanded_card_has_no_empty_label_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = machine_harness(&Machine::gallery(), look);
        // The scheduler section first: once the per-core table is open, it lies below the window.
        h.get_by_label("Scheduler and counters").click();
        h.run();
        assert!(h.query_by_label("Other values").is_some());
        h.get_by_label("Per-core details (16 cores, 32 logical processors)")
            .click();
        h.run();
        assert!(h.query_all_by_label_contains("Core 5: ").next().is_some());
        assert_eq!(empty_labels(&h), 0);
    }
}

/// UIR-26: the CCD table gives each CCD's highest Load over 15 minutes (its own series on CCD 0, the mean of its
/// logical processors on CCD 1) and the per-core table each core's effective-clock range in MHz; the constant
/// machine makes the minimum equal the maximum and the current value.
#[test]
fn the_ccd_and_per_core_tables_show_the_15_minute_range() {
    for look in [DARK, LIGHT] {
        let mut h = machine_harness(&Machine::gallery(), look);
        let p = profile(look);
        for ccd in 0..CCDS {
            let load = value_of(&h, &format!("CPU CCD {ccd}: Load"));
            assert_eq!(
                value_of(&h, &format!("CPU CCD {ccd}: Load: Max (15 min)")),
                load,
                "CCD {ccd}"
            );
        }
        h.get_by_label("Per-core details (16 cores, 32 logical processors)")
            .click();
        h.run();
        for column in ["Min (15 min)", "Max (15 min)"] {
            assert_eq!(
                value_of(&h, &format!("Core 5: Effective clock: {column}")),
                p.mhz(5.45e9)
            );
        }
    }
}

/// The CCD table, with its 15-minute columns, stays inside the CPU card at the harness width (1280 points).
#[test]
fn the_ccd_table_fits_its_card() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        let card = cpu_card_rect(&h);
        for node in h.query_all_by_label_contains("CPU CCD ") {
            let rect = node.rect();
            let label = node.accesskit_node().label().unwrap_or_default();
            assert!(
                rect.right() <= card.right(),
                "{label} ends at {} beyond the card's {}",
                rect.right(),
                card.right()
            );
        }
        // BC-305: with this data the cards do not fit two columns at 1 280 points; before the fix they shared a
        // row anyway and the page ran 40 points past the window.
        assert_eq!(common::layout::faults(&h), Vec::<String>::new());
    }
}

/// BC-600 (CPU-CORE-WIDTH): the CPU card keeps its shape while its live values change. All cores at 9.9 % and then
/// one at 10.0 % (one more digit) give the same card: the same table rectangles, the same column positions.
#[test]
fn the_cpu_tables_keep_their_shape_when_a_load_gains_a_digit() {
    for look in [DARK, LIGHT] {
        let low = Machine {
            load: vec![0.099; LPS],
            ..Machine::gallery()
        };
        let mut high = low.clone();
        high.load[0] = 1.0;
        high.ccd0_load = 1.0;
        let shapes: Vec<Vec<common::shape::Shape>> = [&low, &high]
            .into_iter()
            .map(|m| {
                let mut h = machine_harness(m, look);
                h.get_by_label("Scheduler and counters").click();
                h.run();
                h.get_by_label("Per-core details (16 cores, 32 logical processors)")
                    .click();
                h.run();
                common::shape::snapshot(&h)
            })
            .collect();
        assert!(shapes[0].len() > 100, "{} nodes", shapes[0].len());
        assert_eq!(
            common::shape::differences(&shapes[0], &shapes[1]),
            Vec::<String>::new()
        );
    }
}

/// BC-600: NaN, infinities, negative and huge values (in the CPU card's value columns) take the width of the
/// ordinary ones: the card has the shape of the one over the gallery machine.
#[test]
fn extreme_cpu_values_keep_the_shape_of_the_tables() {
    for look in [DARK, LIGHT] {
        let base = Machine::gallery();
        let mut wild = base.clone();
        let odd = [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -42.0,
            1e300,
            -1e300,
            1e15,
        ];
        for (i, v) in wild.load.iter_mut().enumerate() {
            *v = odd[i % odd.len()];
        }
        for (i, v) in wild.clock.iter_mut().enumerate() {
            *v = odd[(i + 3) % odd.len()];
        }
        for (i, v) in wild.power.iter_mut().enumerate() {
            *v = odd[(i + 5) % odd.len()];
        }
        wild.ccd0_load = 1e3;
        let shapes: Vec<Vec<common::shape::Shape>> = [&base, &wild]
            .into_iter()
            .map(|m| {
                let mut h = machine_harness(m, look);
                h.get_by_label("Scheduler and counters").click();
                h.run();
                h.get_by_label("Per-core details (16 cores, 32 logical processors)")
                    .click();
                h.run();
                common::shape::snapshot(&h)
            })
            .collect();
        assert_eq!(
            common::shape::differences(&shapes[0], &shapes[1]),
            Vec::<String>::new()
        );
    }
}

/// CPU-UI-1 (DEC-134): the headings of the CCD and per-core tables' live columns end at the right edge of their
/// values, in both themes.
#[test]
fn the_cpu_tables_headings_are_right_aligned_over_their_values() {
    for look in [DARK, LIGHT] {
        let mut h = machine_harness(&Machine::gallery(), look);
        let ccd = [
            ("Load", "CPU CCD 0: Load"),
            ("Max", "CPU CCD 0: Load: Max (15 min)"),
            ("Eff. clock", "CPU CCD 0: Effective clock, mean / maximum"),
            ("Temp", "CPU CCD 0: Temperature"),
        ];
        for (head, value) in ccd {
            let gap = heading_gap(&h, head, value);
            assert!(gap < 1.0, "{head} over {value}: {gap} points");
        }
        h.get_by_label("Per-core details (16 cores, 32 logical processors)")
            .click();
        h.run();
        let core = [
            ("Eff. clock", "Core 5: Effective clock"),
            ("Min", "Core 5: Effective clock: Min (15 min)"),
            ("Max", "Core 5: Effective clock: Max (15 min)"),
            ("Power", "Core 5: Power"),
        ];
        for (head, value) in core {
            let gap = heading_gap(&h, head, value);
            assert!(gap < 1.0, "{head} over {value}: {gap} points");
        }
    }
}

/// CPU-UI-1 rest (DEC-134): the "CPU a" and "CPU b" headings of the per-core table, and the Package and CCD headings
/// of the scheduler table, end at the right edge of their values, in both themes and for the widest names.
#[test]
fn the_logical_processor_and_scheduler_headings_are_right_aligned_over_their_values() {
    for look in [DARK, LIGHT] {
        let mut h = machine_harness(&Machine::gallery(), look);
        h.get_by_label("Scheduler and counters").click();
        h.run();
        // The gallery machine has scheduler counters for the package only.
        let gap = heading_gap(&h, "Package", "CPU package 0: Privileged time");
        assert!(gap < 1.0, "Package over its values: {gap} points");
        h.get_by_label("Per-core details (16 cores, 32 logical processors)")
            .click();
        h.run();
        for (head, value) in [
            ("CPU a", "Core 5: CPU 10"),
            ("CPU b", "Core 5: CPU 11"),
            ("CPU a", "Core 15: CPU 30"),
            ("CPU b", "Core 15: CPU 31"),
        ] {
            let gap = heading_gap(&h, head, value);
            assert!(gap < 1.0, "{head} over {value}: {gap} points");
        }
    }
}

/// LC-14: the CCD table's 15-minute maximum names its window ("Max" over "15 min") and the busiest logical processor
/// reads "Busiest CPU" ("Busiest" over "CPU"); "Max" beside "Max CPU" named no window and read as one thing twice.
/// Both headings end at the edge of their values, in both themes. LD-03: the window names the span it holds, "1 min"
/// for the fixture's 89 seconds (the whole minutes covered, at least one).
#[test]
fn the_ccd_table_names_its_window_and_the_busiest_cpu_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = machine_harness(&Machine::gallery(), look);
        let span = perfy::ui::pages::now::ring_span_heading(&h.state().model);
        assert_eq!(span, "1\u{a0}min");
        for (head, value) in [
            ("Max", "CPU CCD 0: Load: Max (15 min)"),
            (span.as_str(), "CPU CCD 0: Load: Max (15 min)"),
            ("Busiest", "CPU CCD 0: Busiest CPU"),
            ("CPU", "CPU CCD 0: Busiest CPU"),
        ] {
            let gap = heading_gap(&h, head, value);
            assert!(gap < 1.0, "{head} over {value}: {gap} points");
        }
        assert!(h.query_all_by_label("Max CPU").next().is_none());
    }
}
