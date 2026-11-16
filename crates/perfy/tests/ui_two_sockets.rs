//! TWO-SOCKET (#182, DEC-190): a machine with two processor packages, through AccessKit queries in dark and light
//! themes. The CPU load the window shows as a headline (Now's CPU card, the CPU tile) is the whole machine's, the mean
//! of every logical processor (one processor at 100 % and the other at 0 % reads 50 %); under it, one line per
//! processor ("Processor 1", "Processor 2"). Cores are numbered across the machine as the collector numbers them
//! (cores 0-3 on processor 1, 4-7 on processor 2) and each carries its processor's mark ("Core 4 (P2)"), and so do
//! the groups ("All cores (P1)"); Components counts the cores and logical processors of both processors. A processor
//! without data, or with absurd values, leaves the rest of the card drawn.
//!
//! The fixture is two Intel processors of 4 cores with 2 threads each, one group of all cores each, as the collector
//! writes them (cpu-support.md §5.1: groups numbered within their package, cores and logical processors across the
//! machine). A machine with one processor is covered by `ui_now_cpu` and `ui_cpu_families`, unchanged.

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
use perfy_model::units::Unit;
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};

const PACKAGES: u16 = 2;
const CORES_PER_PACKAGE: u16 = 4;
const THREADS: u16 = 2;

/// The load of every logical processor of each package: package 0 at 100 %, package 1 at 0 %.
const LOADS: [f64; 2] = [1.0, 0.0];

/// The inventory facts of the two processors as the collector writes them (cpu-support.md §5.2).
fn facts() -> Vec<(String, String)> {
    let mut items = vec![
        ("cpu.vendor".to_owned(), "GenuineIntel".to_owned()),
        (
            "cpu.name".to_owned(),
            "Intel(R) Xeon(R) Platinum 8259CL CPU @ 2.50GHz".to_owned(),
        ),
        ("cpu.smt".to_owned(), "yes".to_owned()),
        ("cpu.hybrid".to_owned(), "no".to_owned()),
    ];
    for p in 0..PACKAGES {
        let key = |field: &str| format!("cpu.pkg{p}.ccd0.{field}");
        items.push((key("kind"), "cores".to_owned()));
        items.push((key("cores"), CORES_PER_PACKAGE.to_string()));
        items.push((key("lps"), (CORES_PER_PACKAGE * THREADS).to_string()));
        items.push((key("l3_bytes"), (36 * 1024 * 1024u64).to_string()));
    }
    items
}

/// What the second processor's load series carry.
#[derive(Debug, Clone, Copy)]
enum Second {
    /// Its load, [`LOADS`].
    Normal,
    /// Every sample of its load series without a value.
    NoData,
    /// Every sample of its load series at this (absurd) value.
    Value(f64),
    /// Its load, and every sample of its package power without a value (#185).
    NoPower,
}

/// The package power of each package, W (#185).
const POWER: [f64; 2] = [60.0, 40.0];

/// The series of the machine, constant over the last 100 s of the committed trace: each logical processor at its
/// package's load (the second processor's as `second` says), each package's own Load and its temperature against
/// TjMax.
fn source(second: Second) -> TraceSource {
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b =
        ScenarioBuilder::new("ui_two_sockets", "two processors", start, 100).expect("scenario");
    b.group(group, 1_000_000).expect("group");
    let mut add = |metric: &str, entity: EntityKey, v: f64| {
        let source = perfy_model::metrics::rows(metric)
            .next()
            .unwrap_or_else(|| panic!("{metric} is catalogued"))
            .source;
        b.series(
            group,
            perfy_model::metrics::desc(metric, entity, source).expect("catalogued"),
            Signal::constant(v),
        )
        .expect("series");
    };
    for p in 0..PACKAGES {
        let load = LOADS[usize::from(p)];
        for k in 0..CORES_PER_PACKAGE {
            let core = p * CORES_PER_PACKAGE + k;
            add("cpu.freq.effective", EntityKey::cpu_core(p, 0, core), 3.1e9);
            for t in 0..THREADS {
                let key = EntityKey::cpu_logical(p, 0, core, core * THREADS + t);
                add("cpu.busy", key.clone(), load);
                add("cpu.parked", key, 0.0);
            }
        }
        add("cpu.busy", EntityKey::cpu_ccd(p, 0), load);
        add("cpu.busy", EntityKey::cpu_package(p), load);
        add(
            "cpu.temp.package",
            EntityKey::cpu_package(p),
            60.0 + f64::from(p),
        );
        add("cpu.temp.limit", EntityKey::cpu_package(p), 100.0);
        add(
            "cpu.power.package",
            EntityKey::cpu_package(p),
            POWER[usize::from(p)],
        );
    }
    add("cpu.thread.max_busy", EntityKey::system(), 0.9);
    let mut trace = b.build().expect("trace");
    // The scenario takes finite values only: the second processor's samples are rewritten afterwards.
    let rewrite = match second {
        Second::Normal => None,
        Second::NoData => Some(("cpu.busy", None)),
        Second::Value(v) => Some(("cpu.busy", Some(v))),
        Second::NoPower => Some(("cpu.power.package", None)),
    };
    if let Some((metric, value)) = rewrite {
        let ids: Vec<_> = trace
            .header
            .series
            .iter()
            .filter(|s| {
                s.desc.key.metric.as_str() == metric
                    && s.desc.key.entity.as_str().starts_with("cpu/pkg1")
            })
            .map(|s| s.id)
            .collect();
        for frame in &mut trace.frames {
            for (id, sample) in &mut frame.samples {
                if ids.contains(id) {
                    sample.value = value;
                }
            }
        }
    }
    let items = facts()
        .into_iter()
        .map(|(key, value)| InventoryItem {
            key: InventoryKey::new(&key).expect("key"),
            value,
        })
        .collect();
    TraceSource::new(trace).with_inventory(InventorySnapshot {
        taken_at: last_tick(&common::trace()),
        items,
    })
}

fn harness_on(second: Second, look: Look, page: &str) -> Harness<'static, App> {
    let mut h = source_harness(source(second), look);
    if page != "Now" {
        open(&mut h, page);
    }
    // DEC-177 (2): the tiles take two rows; the cards below them are read on a tall page.
    tall(&mut h);
    // DEC-212: Components' rows are closed until clicked; the tests read their facts and values.
    if page == "Components" {
        open_component_rows(&mut h);
    }
    h
}

/// A load as the window writes it.
fn load(look: Look, v: f64) -> String {
    profile(look).quantity(Unit::Ratio, "cpu.busy", v)
}

/// DEC-190: Now's headline Load is the machine's, the mean of every logical processor: 100 % and 0 % read 50 %.
#[test]
fn now_headline_is_the_whole_machines_load_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = harness_on(Second::Normal, look, "Now");
        assert_eq!(value_of(&h, "CPU: Load"), load(look, 0.5));
    }
}

/// DEC-190: under the headline, one line per processor with its own load, so that the imbalance stays visible.
#[test]
fn now_lists_one_line_per_processor_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = harness_on(Second::Normal, look, "Now");
        let lines = [
            value_of(&h, "Processor 1: Load"),
            value_of(&h, "Processor 2: Load"),
        ];
        assert_eq!(lines, [load(look, 1.0), load(look, 0.0)]);
    }
}

/// DEC-190: the CPU tile's headline is the machine's load too.
#[test]
fn the_cpu_tile_shows_the_whole_machines_load_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = harness_on(Second::Normal, look, "Now");
        assert_eq!(value_of(&h, "Summary: CPU"), load(look, 0.5));
    }
}

/// DEC-190: the group table names each processor's group with its mark; "All cores" twice was ambiguous.
#[test]
fn the_group_table_marks_each_processors_group_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = harness_on(Second::Normal, look, "Now");
        let rows = [
            value_of(&h, "CPU All cores (P1): Load"),
            value_of(&h, "CPU All cores (P2): Load"),
        ];
        assert_eq!(rows, [load(look, 1.0), load(look, 0.0)]);
    }
}

/// DEC-190: the per-core table numbers the cores across the machine, each with its processor's mark.
#[test]
fn the_per_core_table_numbers_cores_across_the_machine_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = harness_on(Second::Normal, look, "Now");
        h.get_by_label("Per-core details (8 cores, 16 logical processors)")
            .click();
        h.run();
        let mut names: Vec<String> = h
            .query_all_by_label_contains("Core ")
            .filter(|n| n.accesskit_node().label().is_none())
            .filter_map(|n| n.value())
            .filter(|l| l.starts_with("Core ") && !l.contains(':'))
            .collect();
        names.sort();
        names.dedup();
        let want: Vec<String> = (0..8)
            .map(|c| format!("Core {c} (P{})", c / 4 + 1))
            .collect();
        assert_eq!(names, want);
    }
}

/// DEC-190: the heat strip's hover names the processor once, before the core.
#[test]
fn the_heat_strip_hover_names_the_processor_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = harness_on(Second::Normal, look, "Now");
        h.get_by_label("CPU 9: load").hover();
        h.run_steps(60);
        assert!(
            h.query_all_by_label_contains("CPU 9 (P2 core 4, thread 1): ")
                .next()
                .is_some()
        );
    }
}

/// DEC-190: each processor's package temperature has its row in the package block, marked; the second processor's
/// was under "Other values" only.
#[test]
fn each_processors_temperature_has_its_row_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = harness_on(Second::Normal, look, "Now");
        let labels = ["Package temperature (P1)", "Package temperature (P2)"]
            .map(|l| h.query_all_by_label(l).next().is_some());
        assert_eq!(labels, [true, true]);
    }
}

/// DEC-190: Components counts the cores and logical processors of both processors ("Cores = 4" read processor 1's).
#[test]
fn components_counts_every_processors_cores_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = harness_on(Second::Normal, look, "Components");
        let counts = [value_of(&h, "Cores"), value_of(&h, "Logical processors")];
        assert_eq!(counts, ["8", "16"]);
    }
}

/// DEC-190: each processor's own facts name it ("Cores, processor 2").
#[test]
fn components_names_each_processors_facts_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = harness_on(Second::Normal, look, "Components");
        assert_eq!(value_of(&h, "Cores, processor 2"), "4");
    }
}

/// DEC-190: Measurements draws one line per processor, named after it, and no repeated "All cores" line.
#[test]
fn measurements_names_each_processors_line_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = harness_on(Second::Normal, look, "Measurements");
        h.run();
        let rows: Vec<String> = h
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .filter_map(|n| n.accesskit_node().label())
            .filter(|l| l.starts_with("Show ") && l.ends_with(": Load"))
            .collect();
        assert_eq!(rows, ["Show Processor 1: Load", "Show Processor 2: Load"]);
    }
}

/// AGENTS.md §15: a processor without data, or whose values are absurd (not a number, infinite), reads a dash on
/// its line, and the machine's Load is the other processor's.
#[test]
fn a_processor_without_data_reads_a_dash_in_both_themes() {
    for look in [DARK, LIGHT] {
        for second in [
            Second::NoData,
            Second::Value(f64::NAN),
            Second::Value(f64::INFINITY),
            Second::Value(f64::NEG_INFINITY),
        ] {
            let h = harness_on(second, look, "Now");
            let shown = [value_of(&h, "Processor 2: Load"), value_of(&h, "CPU: Load")];
            assert_eq!(
                shown,
                ["\u{2013}".to_owned(), load(look, 1.0)],
                "{second:?}"
            );
        }
    }
}

/// The Power (estimated) tile of Now over the fixture, with an 80 PLUS Titanium 1000 W supply set (#185).
fn power_harness(second: Second, look: Look) -> Harness<'static, App> {
    use perfy::ui::prefs::{PowerSetting, PsuChoice};
    use perfy_model::power::{Certification, Tier};
    let mut h = harness_on(second, look, "Now");
    h.state_mut().set_power_setting(PowerSetting {
        psu: PsuChoice::Certified {
            certification: Certification::Plus80(Tier::Titanium),
            rated_w: 1000,
        },
        ..PowerSetting::default()
    });
    for _ in 0..3 {
        h.run();
    }
    h
}

/// The tile of the Power (estimated) summary.
const POWER_TILE: &str = "Summary: Power (estimated)";

/// #185 (BC-2927): the estimate's CPU power is the sum of both processors' package power (60 W and 40 W), not the
/// first processor's alone.
#[test]
fn the_power_estimate_adds_every_processors_cpu_power_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = power_harness(Second::Normal, look);
        let p = profile(look);
        assert_eq!(
            [
                value_of(&h, &format!("{POWER_TILE}: CPU")),
                has_value(&h, &format!("{POWER_TILE}: Left out")).to_string()
            ],
            [
                format!("CPU {}", perfy::ui::power::watts(&p, POWER[0] + POWER[1])),
                "false".to_owned()
            ]
        );
    }
}

/// #185, AGENTS.md §15: a processor without a package power value is left out of the estimate, which says so in
/// the words of a missing input; the other processor's power is still estimated.
#[test]
fn a_processor_without_power_is_left_out_and_named_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = power_harness(Second::NoPower, look);
        let p = profile(look);
        assert_eq!(
            [
                value_of(&h, &format!("{POWER_TILE}: CPU")),
                value_of(&h, &format!("{POWER_TILE}: Left out"))
            ],
            [
                format!("CPU {}", perfy::ui::power::watts(&p, POWER[0])),
                "The CPU power of processor 2 has no value; the estimate leaves it out".to_owned()
            ]
        );
    }
}

/// A feed over the fixture that records the series of the navigator's queries (UIR-27, item 295: column means of
/// [`NAV_PX`] or [`FIT_PX`] columns).
struct NavigatorFeed {
    inner: perfy::ui::source::session::InlineFeed<TraceSource>,
    asked: std::sync::Arc<std::sync::Mutex<Vec<Vec<perfy_model::identity::SeriesId>>>>,
}

impl perfy::ui::source::session::Feed for NavigatorFeed {
    fn send(&mut self, command: perfy::ui::source::Command) {
        use perfy::ui::pages::history::{FIT_PX, NAV_PX};
        if let perfy::ui::source::Command::QueryMeans { query, .. } = &command
            && (query.px <= NAV_PX + 1 || query.px == FIT_PX)
        {
            self.asked.lock().expect("lock").push(query.ids.clone());
        }
        self.inner.send(command);
    }

    fn poll(&mut self) -> Vec<perfy::ui::source::Event> {
        self.inner.poll()
    }
}

/// #186 (BC-2927, DEC-190): the Measurements navigator draws the whole machine's Load, so it reads the Load of both
/// processors (each package's `cpu.busy`), not the first processor's alone.
#[test]
fn the_navigator_reads_every_processors_load_in_both_themes() {
    for look in [DARK, LIGHT] {
        let asked = std::sync::Arc::default();
        let feed = NavigatorFeed {
            inner: perfy::ui::source::session::InlineFeed::new(source(Second::Normal)),
            asked: std::sync::Arc::clone(&asked),
        };
        let mut h = harness(app(Box::new(feed), look, None, None));
        h.run();
        open(&mut h, "Measurements");
        for _ in 0..3 {
            h.run();
        }
        let loads: Vec<_> = (0..PACKAGES)
            .map(|p| {
                let entity = EntityKey::cpu_package(p).to_string();
                h.state()
                    .model
                    .series_of("cpu.busy")
                    .find(|s| s.desc.key.entity.as_str() == entity)
                    .expect("the package's Load")
                    .id
            })
            .collect();
        let asked = asked.lock().expect("lock").clone();
        assert!(!asked.is_empty(), "the navigator asked");
        assert!(asked.iter().all(|ids| *ids == loads), "{asked:?} {loads:?}");
    }
}
