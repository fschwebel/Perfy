//! CPU-SUPPORT track D (cpu-support.md §5.3, §5.4, §8.3): the window names the core groups, cores and logical
//! processors of each CPU family by the inventory's facts (`cpu.vendor`, `cpu.pkgP.ccdC.kind`, `.l3_bytes`), in dark
//! and light themes, through AccessKit queries. The fixtures are the seven CPUs of §8.1 (groups and numbering as the
//! collector writes them: groups and core ranks by lowest logical processor) plus the two V-Cache variants of §5.4.
//! No Intel page says "CCD" or "SMT"; the V-Cache mark follows the L3 facts on AMD only; every page draws with the
//! facts missing or absurd.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::cpu_view::{CpuRole, role_colour};
use perfy::ui::source::trace::TraceSource;
use perfy_model::identity::EntityKey;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};
use std::collections::BTreeSet;

const MIB: u64 = 1024 * 1024;

/// One core group: its kind fact, its L3 in MiB and its cores, each a list of logical-processor numbers.
struct Group {
    kind: &'static str,
    l3_mib: u64,
    cores: Vec<Vec<u16>>,
}

/// One CPU of the fixtures.
struct Cpu {
    name: &'static str,
    vendor: &'static str,
    groups: Vec<Group>,
    /// The group labels the window must show, by group number.
    labels: Vec<&'static str>,
    /// A logical processor and the start of its heat-strip hover text.
    hover: (u16, &'static str),
}

impl Cpu {
    fn intel(&self) -> bool {
        self.vendor == "GenuineIntel"
    }

    /// Core ranks (by lowest logical processor) of the groups in group order: `(group, core, lps)`.
    fn cores(&self) -> Vec<(u16, u16, Vec<u16>)> {
        let mut all: Vec<(u16, Vec<u16>)> = self
            .groups
            .iter()
            .enumerate()
            .flat_map(|(g, group)| group.cores.iter().map(move |lps| (g as u16, lps.clone())))
            .collect();
        all.sort_by_key(|(_, lps)| lps.iter().copied().min());
        all.into_iter()
            .zip(0u16..)
            .map(|((g, lps), core)| (g, core, lps))
            .collect()
    }
}

fn cores_of(first_lp: u16, cores: u16, threads: u16) -> Vec<Vec<u16>> {
    (0..cores)
        .map(|c| (0..threads).map(|t| first_lp + c * threads + t).collect())
        .collect()
}

fn i9_13900k() -> Cpu {
    let mut groups = vec![Group {
        kind: "p_cores",
        l3_mib: 36,
        cores: cores_of(0, 8, 2),
    }];
    for cluster in 0..4u16 {
        groups.push(Group {
            kind: "e_cluster",
            l3_mib: 36,
            cores: cores_of(16 + cluster * 4, 4, 1),
        });
    }
    Cpu {
        name: "i9-13900K",
        vendor: "GenuineIntel",
        groups,
        labels: vec![
            "P-cores",
            "E-cores 1",
            "E-cores 2",
            "E-cores 3",
            "E-cores 4",
        ],
        hover: (20, "CPU 20 (E-core 12, cluster 2): "),
    }
}

fn i5_12400() -> Cpu {
    Cpu {
        name: "i5-12400",
        vendor: "GenuineIntel",
        groups: vec![Group {
            kind: "cores",
            l3_mib: 18,
            cores: cores_of(0, 6, 2),
        }],
        labels: vec!["All cores"],
        hover: (5, "CPU 5 (core 2, thread 1): "),
    }
}

/// Core Ultra 9 285K: 8 P-cores without threads and 4 clusters of 4 E-cores, interleaved in the numbering
/// (P0 P1 E-cluster P2 P3 E-cluster ...).
fn core_ultra_285k() -> Cpu {
    let mut p = Vec::new();
    let mut groups = vec![Group {
        kind: "p_cores",
        l3_mib: 36,
        cores: Vec::new(),
    }];
    let mut lp = 0u16;
    for pair in 0..4u16 {
        p.push(vec![lp]);
        p.push(vec![lp + 1]);
        lp += 2;
        groups.push(Group {
            kind: "e_cluster",
            l3_mib: 36,
            cores: cores_of(lp, 4, 1),
        });
        lp += 4;
        let _ = pair;
    }
    groups[0].cores = p;
    Cpu {
        name: "Core Ultra 9 285K",
        vendor: "GenuineIntel",
        groups,
        labels: vec![
            "P-cores",
            "E-cores 1",
            "E-cores 2",
            "E-cores 3",
            "E-cores 4",
        ],
        // Cluster 1 starts at CPU 2; its first core ranks after P-cores 0 and 1.
        hover: (3, "CPU 3 (E-core 3, cluster 1): "),
    }
}

/// Core i5-1235U: 2 P-cores with 2 threads each and 2 clusters of 4 E-cores; the group "P-cores" is 30 points of
/// cells under a name about 44 points wide (BC-3249).
fn i5_1235u() -> Cpu {
    Cpu {
        name: "i5-1235U",
        vendor: "GenuineIntel",
        groups: vec![
            Group {
                kind: "p_cores",
                l3_mib: 12,
                cores: cores_of(0, 2, 2),
            },
            Group {
                kind: "e_cluster",
                l3_mib: 12,
                cores: cores_of(4, 4, 1),
            },
            Group {
                kind: "e_cluster",
                l3_mib: 12,
                cores: cores_of(8, 4, 1),
            },
        ],
        labels: vec!["P-cores", "E-cores 1", "E-cores 2"],
        hover: (5, "CPU 5 (E-core 3, cluster 1): "),
    }
}

/// Ryzen 5 8500G: 2 full cores and 4 compact cores, 2 threads each, in two efficiency classes; "Core group 0" is
/// about 75 points wide over 30 points of cells (BC-3249).
fn ryzen_8500g() -> Cpu {
    Cpu {
        name: "Ryzen 5 8500G",
        vendor: "AuthenticAMD",
        groups: vec![
            Group {
                kind: "p_cores",
                l3_mib: 16,
                cores: cores_of(0, 2, 2),
            },
            Group {
                kind: "e_cluster",
                l3_mib: 16,
                cores: cores_of(4, 4, 2),
            },
        ],
        labels: vec!["Core group 0", "Core group 1"],
        hover: (5, "CPU 5 (Core group 1 core 2, SMT 1): "),
    }
}

fn amd(
    name: &'static str,
    kind: &'static str,
    l3: &[u64],
    cores_per_group: u16,
    labels: Vec<&'static str>,
    hover: (u16, &'static str),
) -> Cpu {
    Cpu {
        name,
        vendor: "AuthenticAMD",
        groups: l3
            .iter()
            .enumerate()
            .map(|(g, l3_mib)| Group {
                kind,
                l3_mib: *l3_mib,
                cores: cores_of(g as u16 * cores_per_group * 2, cores_per_group, 2),
            })
            .collect(),
        labels,
        hover,
    }
}

fn fixtures() -> Vec<Cpu> {
    vec![
        i9_13900k(),
        i5_12400(),
        core_ultra_285k(),
        i5_1235u(),
        ryzen_8500g(),
        amd(
            "Ryzen 7 7700X",
            "cores",
            &[32],
            8,
            vec!["All cores"],
            (11, "CPU 11 (core 5, SMT 1): "),
        ),
        amd(
            "Ryzen 9 7950X",
            "ccd",
            &[32, 32],
            8,
            vec!["CCD 0", "CCD 1"],
            (27, "CPU 27 (CCD 1 core 13, SMT 1): "),
        ),
        amd(
            "Ryzen 7 9800X3D",
            "cores",
            &[96],
            8,
            vec!["All cores (V-Cache, 96 MiB L3)"],
            (11, "CPU 11 (core 5, SMT 1): "),
        ),
        amd(
            "Ryzen 5 8600G",
            "cores",
            &[16],
            6,
            vec!["All cores"],
            (7, "CPU 7 (core 3, SMT 1): "),
        ),
        amd(
            "Ryzen 9 9950X3D",
            "ccd",
            &[96, 32],
            8,
            vec!["CCD 0 (V-Cache)", "CCD 1"],
            (11, "CPU 11 (CCD 0 (V-Cache) core 5, SMT 1): "),
        ),
        amd(
            "Ryzen 9 9950X3D2",
            "ccd",
            &[96, 96],
            8,
            vec!["CCD 0 (V-Cache)", "CCD 1 (V-Cache)"],
            (27, "CPU 27 (CCD 1 (V-Cache) core 13, SMT 1): "),
        ),
    ]
}

/// The inventory facts of `cpu` as the collector writes them (cpu-support.md §5.2).
fn facts(cpu: &Cpu) -> Vec<(String, String)> {
    let mut items = vec![("cpu.vendor".to_owned(), cpu.vendor.to_owned())];
    for (g, group) in cpu.groups.iter().enumerate() {
        let key = |field: &str| format!("cpu.pkg0.ccd{g}.{field}");
        items.push((key("kind"), group.kind.to_owned()));
        items.push((key("l3_bytes"), (group.l3_mib * MIB).to_string()));
        items.push((key("cores"), group.cores.len().to_string()));
        items.push((
            key("lps"),
            group.cores.iter().map(Vec::len).sum::<usize>().to_string(),
        ));
    }
    items.push(("cpu.smt".to_owned(), "yes".to_owned()));
    items
}

/// The series of `cpu`, constant over the last 100 s of the committed trace, with the inventory `items`.
fn source(cpu: &Cpu, items: Vec<(String, String)>) -> TraceSource {
    use perfy_replay::scenario::{ScenarioBuilder, Signal};
    let end = trace().frames.last().expect("frames").tick;
    let start = Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b =
        ScenarioBuilder::new("ui_cpu_families", "test CPU family", start, 100).expect("scenario");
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
    for (g, core, lps) in cpu.cores() {
        add("cpu.freq.effective", EntityKey::cpu_core(0, g, core), 4.5e9);
        for lp in lps {
            let key = EntityKey::cpu_logical(0, g, core, lp);
            add("cpu.busy", key.clone(), 0.01 + 0.02 * f64::from(lp % 40));
            add("cpu.parked", key, 0.0);
        }
        if cpu.intel() {
            add(
                "cpu.temp.core",
                EntityKey::cpu_core(0, g, core),
                50.0 + f64::from(core),
            );
        }
    }
    for g in 0..cpu.groups.len() as u16 {
        add(
            "cpu.busy",
            EntityKey::cpu_ccd(0, g),
            0.3 + 0.01 * f64::from(g),
        );
        if !cpu.intel() && cpu.groups.len() > 1 {
            add(
                "cpu.temp.ccd",
                EntityKey::cpu_ccd(0, g),
                60.0 + f64::from(g),
            );
        }
    }
    add("cpu.busy", EntityKey::cpu_package(0), 0.35);
    add("cpu.thread.max_busy", EntityKey::system(), 0.62);
    if cpu.intel() {
        add("cpu.temp.package", EntityKey::cpu_package(0), 62.0);
        add("cpu.temp.limit", EntityKey::cpu_package(0), 100.0);
        add("cpu.throttle", EntityKey::cpu_package(0), 40.0);
    }
    let trace = b.build().expect("trace");
    let items = items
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

fn harness_on(
    cpu: &Cpu,
    items: Vec<(String, String)>,
    look: Look,
    page: &str,
) -> Harness<'static, App> {
    let mut h = source_harness(source(cpu, items), look);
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

/// The labels (and values) of the page's nodes containing `word`.
fn nodes_with(h: &Harness<'static, App>, word: &str) -> Vec<String> {
    h.query_all_by_label_contains(word)
        .filter_map(|n| n.accesskit_node().label())
        .collect()
}

/// Now: the group table names every group as §5.3 says and names its values after it.
#[test]
fn now_names_the_core_groups_of_each_family_in_both_themes() {
    for look in [DARK, LIGHT] {
        for cpu in fixtures() {
            let h = harness_on(&cpu, facts(&cpu), look, "Now");
            for label in &cpu.labels {
                assert!(
                    h.query_all_by_label(label).next().is_some(),
                    "{}: no group named {label:?}",
                    cpu.name
                );
                assert!(
                    has_value(&h, &format!("CPU {label}: Load")),
                    "{}: no value named for {label:?}",
                    cpu.name
                );
            }
            let marked = nodes_with(&h, "(V-Cache").len();
            let expected = cpu.labels.iter().filter(|l| l.contains("(V-Cache")).count();
            assert!(
                (marked > 0) == (expected > 0),
                "{}: V-Cache marks {marked}, labels expect {expected}",
                cpu.name
            );
        }
    }
}

/// Now: no Intel page says "CCD" or "SMT"; no AMD part with one group says "CCD" either.
#[test]
fn now_history_and_components_never_say_ccd_or_smt_on_intel() {
    for cpu in fixtures() {
        for page in ["Now", "Measurements", "Components"] {
            let mut h = harness_on(&cpu, facts(&cpu), DARK, page);
            if page == "Components" {
                tall(&mut h);
            }
            if cpu.intel() {
                for word in ["CCD", "SMT"] {
                    assert_eq!(
                        nodes_with(&h, word),
                        Vec::<String>::new(),
                        "{}: {page} says {word}",
                        cpu.name
                    );
                }
            } else if cpu.groups.len() == 1 {
                assert_eq!(
                    nodes_with(&h, "CCD"),
                    Vec::<String>::new(),
                    "{}: {page} names a CCD of a one-group CPU",
                    cpu.name
                );
            }
        }
    }
}

/// Now: the heat-strip hover of one logical processor reads as §5.3 (and §5.4 for the V-Cache die).
#[test]
fn the_heat_strip_hover_names_the_position_by_family() {
    for look in [DARK, LIGHT] {
        for cpu in fixtures() {
            let mut h = harness_on(&cpu, facts(&cpu), look, "Now");
            let (lp, text) = cpu.hover;
            h.get_by_label(&format!("CPU {lp}: load")).hover();
            h.run_steps(60);
            assert!(
                h.query_all_by_label_contains(text).next().is_some(),
                "{}: no hover text starting {text:?}",
                cpu.name
            );
        }
    }
}

/// Now: the per-core table names the cores (P-core 3, E-core 12, Core 5), and has no group column with one group.
#[test]
fn the_per_core_table_names_cores_and_groups_by_family() {
    let cpu = i9_13900k();
    let mut h = harness_on(&cpu, facts(&cpu), DARK, "Now");
    // DEC-177 (2): the larger tiles take two rows here; the cards below them are read on a tall page.
    tall(&mut h);
    h.get_by_label("Per-core details (24 cores, 32 logical processors)")
        .click();
    h.run();
    assert!(h.query_all_by_label("P-core 3").next().is_some());
    assert!(h.query_all_by_label("E-core 12").next().is_some());
    assert!(h.query_all_by_label("E-cores 4").next().is_some());
    assert!(h.query_all_by_label("Group").next().is_some());
    assert!(h.query_all_by_label("CCD").next().is_none());

    let cpu = amd("Ryzen 7 7700X", "cores", &[32], 8, vec![], (0, ""));
    let mut h = harness_on(&cpu, facts(&cpu), DARK, "Now");
    h.get_by_label("Per-core details (8 cores, 16 logical processors)")
        .click();
    h.run();
    assert!(h.query_all_by_label("Core 5").next().is_some());
    assert!(
        h.query_all_by_label("All cores").count() == 1,
        "the table repeats the only group's name"
    );
}

/// Now, Intel: the package block shows the package temperature against TjMax, and Other values the throttle
/// reasons in words.
#[test]
fn the_package_block_shows_intel_temperatures_and_throttle_reasons() {
    let cpu = i9_13900k();
    let mut h = harness_on(&cpu, facts(&cpu), DARK, "Now");
    // DEC-177 (2): the larger tiles take two rows here; the cards below them are read on a tall page.
    tall(&mut h);
    let temp = value_of(&h, "CPU package 0: Package temperature");
    assert!(
        temp.contains(" of ") && temp.contains("headroom"),
        "package temperature {temp:?}"
    );
    h.get_by_label("Scheduler and counters").click();
    h.run();
    assert_eq!(
        value_of(&h, "CPU package 0: Throttle reasons"),
        "PL1, current limit"
    );
    // Intel has no per-group core power channel: the group's cell reads a dash.
    assert_eq!(value_of(&h, "CPU P-cores: Cores power"), "\u{2013}");
    // The group's temperature is its hottest core's.
    assert!(has_value(&h, "CPU E-cores 4: Temperature"));
}

/// History: the CPU chart's legend rows and strip hover name the groups; one group adds no line to the package's.
#[test]
fn history_names_the_groups_in_the_legend_and_the_strip_hover() {
    for cpu in fixtures() {
        let mut h = harness_on(&cpu, facts(&cpu), DARK, "Measurements");
        h.run();
        let rows: Vec<String> = h
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .filter_map(|n| n.accesskit_node().label())
            .filter(|l| l.starts_with("Show "))
            .collect();
        for label in &cpu.labels {
            let row = format!("Show {label}: Load");
            if cpu.groups.len() == 1 {
                assert!(
                    !rows.contains(&row),
                    "{}: {row:?} repeats the package line",
                    cpu.name
                );
            } else {
                assert!(rows.contains(&row), "{}: {row:?} not in {rows:?}", cpu.name);
            }
        }
    }
}

/// Components: the live values and the group facts of the CPU card carry the names.
#[test]
fn components_names_the_groups_and_their_facts() {
    let cpu = i9_13900k();
    let mut h = harness_on(&cpu, facts(&cpu), LIGHT, "Components");
    tall(&mut h);
    for label in &cpu.labels {
        assert!(
            has_value(&h, &format!("CPU {label}: Load"))
                || h.query_all_by_label_contains(label).next().is_some(),
            "no {label:?} on Components"
        );
    }
    let cpu = amd("Ryzen 7 9800X3D", "cores", &[96], 8, vec![], (0, ""));
    let mut h = harness_on(&cpu, facts(&cpu), LIGHT, "Components");
    tall(&mut h);
    assert!(
        has_value(&h, "L3 cache (V-Cache)"),
        "the one group's L3 fact"
    );
}

/// The inventory rows of the CPU facts read in words.
#[test]
fn the_inventory_names_the_group_facts() {
    let cpu = i9_13900k();
    let mut h = harness_on(&cpu, facts(&cpu), DARK, "Components");
    tall(&mut h);
    for name in [
        "L3 cache, P-cores",
        "L3 cache, E-cores 4",
        "Core group kind, E-cores 1",
        "Hyper-Threading",
    ] {
        assert!(has_value(&h, name), "no inventory row {name:?}");
    }
    assert_eq!(value_of(&h, "Core group kind, E-cores 1"), "E-core cluster");
    assert!(
        nodes_with(&h, "CCD").is_empty(),
        "{:?}",
        nodes_with(&h, "CCD")
    );
}

/// Up to five group colours per package, distinct in both themes (cpu-support.md §5.3).
#[test]
fn five_groups_have_five_distinct_colours() {
    for visuals in [egui::Visuals::dark(), egui::Visuals::light()] {
        let colours: BTreeSet<[u8; 4]> = (0..5u16)
            .map(|g| role_colour(CpuRole::Ccd(g), &visuals).to_array())
            .collect();
        assert_eq!(colours.len(), 5);
    }
}

/// The facts missing or absurd: every page draws, and the labels fall back to today's.
#[test]
fn every_page_draws_with_the_facts_missing_or_absurd() {
    let cpu = i9_13900k();
    let absurd: Vec<Vec<(String, String)>> = vec![
        Vec::new(),
        vec![("cpu.vendor".into(), "GenuineIntel".into())],
        vec![
            ("cpu.vendor".into(), "\u{0}\u{202e}<script>".into()),
            ("cpu.pkg0.ccd0.kind".into(), "quantum".into()),
            ("cpu.pkg0.ccd1.kind".into(), String::new()),
            ("cpu.pkg0.ccd2.kind".into(), "e_cluster".into()),
            ("cpu.pkg0.ccd0.l3_bytes".into(), "-1".into()),
            (
                "cpu.pkg0.ccd1.l3_bytes".into(),
                "18446744073709551615".into(),
            ),
            ("cpu.pkg0.ccd9999.kind".into(), "p_cores".into()),
            ("cpu.pkg65535.ccd65535.l3_bytes".into(), "NaN".into()),
            ("cpu.pkg0.ccd0.cores".into(), "many".into()),
        ],
        // The kind of an AMD part on Intel facts, and a vendor that contradicts the kinds.
        vec![
            ("cpu.vendor".into(), "GenuineIntel".into()),
            ("cpu.pkg0.ccd0.kind".into(), "ccd".into()),
            ("cpu.pkg0.ccd1.kind".into(), "ccd".into()),
        ],
        vec![
            ("cpu.vendor".into(), "AuthenticAMD".into()),
            ("cpu.pkg0.ccd0.kind".into(), "p_cores".into()),
            ("cpu.pkg0.ccd4.kind".into(), "e_cluster".into()),
        ],
    ];
    for items in absurd {
        let mut h = harness_on(&cpu, items.clone(), DARK, "Now");
        assert!(has_value(&h, "CPU package 0: Load"), "{items:?}");
        h.get_by_label("Per-core details (24 cores, 32 logical processors)")
            .click();
        h.run();
        // R477-F8: every page draws, none falls back to its failure notice; Components with its rows open.
        for page in perfy::ui::app::Page::ALL {
            let mut failed = draw_page(&mut h, page, SIZE[0]);
            if page == perfy::ui::app::Page::Components {
                open_component_rows(&mut h);
                failed.extend(draw_page(&mut h, page, SIZE[0]));
            }
            assert!(failed.is_empty(), "{items:?}: {failed:?}");
        }
    }
    // Without any fact, the labels read as before the facts existed.
    let h = harness_on(&cpu, Vec::new(), DARK, "Now");
    assert!(h.query_all_by_label("CCD 0").next().is_some());
    assert!(h.query_all_by_label("CCD 4").next().is_some());
}

/// The CCD hover and table texts keep their wording on a machine with CCDs.
#[test]
fn ccd_machines_keep_the_ccd_words() {
    let cpu = amd("Ryzen 9 7950X", "ccd", &[32, 32], 8, vec![], (0, ""));
    let h = harness_on(&cpu, facts(&cpu), DARK, "Now");
    assert!(
        h.query_all_by_label("CCD").next().is_some(),
        "the table heading"
    );
    assert!(
        !nodes_with(&h, "SMT").is_empty() || h.query_all_by_label("CPU 11: load").next().is_some()
    );
}

/// The BC-305 faults of Now for each fixture at `widths`, in `look`.
fn now_faults(look: Look, widths: &[f32]) -> Vec<String> {
    let mut found = Vec::new();
    for cpu in fixtures() {
        let mut h = harness_on(&cpu, facts(&cpu), look, "Now");
        for &w in widths {
            h.set_size(egui::vec2(w, 900.0));
            h.run();
            found.extend(
                common::layout::faults(&h)
                    .into_iter()
                    .map(|f| format!("{} at {w}: {f}", cpu.name)),
            );
        }
    }
    found
}

/// The window's minimum width (640 points), the narrow sweep's first width, and two wider windows.
const CPU_CARD_WIDTHS: [f32; 4] = [640.0, 680.0, 900.0, 1280.0];

/// PG-08, BC-305: Now fits the window for every CPU of the fixtures from the window's minimum width. Before, the
/// heat strip's five groups of the i9-13900K and the Core Ultra 9 285K (430 points in one row) ran past a 640-point
/// window, and so did the Ryzen 7 9800X3D's group table with its group named "All cores (V-Cache, 96 MiB L3)".
#[test]
fn now_fits_narrow_windows_with_every_cpu_in_the_dark_theme() {
    let found = now_faults(DARK, &CPU_CARD_WIDTHS);
    assert!(
        found.is_empty(),
        "{} faults:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// [`now_fits_narrow_windows_with_every_cpu_in_the_dark_theme`] in the light theme.
#[test]
fn now_fits_narrow_windows_with_every_cpu_in_the_light_theme() {
    let found = now_faults(LIGHT, &CPU_CARD_WIDTHS);
    assert!(
        found.is_empty(),
        "{} faults:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// `items` as an inventory snapshot of the committed trace's last tick.
fn snapshot(items: Vec<(String, String)>) -> InventorySnapshot {
    InventorySnapshot {
        taken_at: last_tick(&common::trace()),
        items: items
            .into_iter()
            .map(|(key, value)| InventoryItem {
                key: InventoryKey::new(&key).expect("key"),
                value,
            })
            .collect(),
    }
}

/// CP2-11 G2, G3 (H2-16): on Intel, Now names no AMD-only source as missing: no line for the Ryzen Master SDK, which
/// is AMD's ("Tctl, PPT, TDC, EDC, the HTC limit and voltages", without Tctl while PawnIO gives it), and no "DIMM
/// temperatures" line (Perfy reads them through AMD chipsets only so far); the AMD fixtures keep both lines, in both
/// themes. Before, the Intel fixtures showed both lines.
#[test]
fn now_names_no_amd_only_source_as_missing_on_intel_in_both_themes() {
    for look in [DARK, LIGHT] {
        for cpu in fixtures() {
            let h = harness_on(&cpu, facts(&cpu), look, "Now");
            let rmsdk = [false, true]
                .map(|elsewhere| {
                    h.query_all_by_label(perfy::ui::source_names::rmsdk_reads(elsewhere))
                        .count()
                })
                .iter()
                .sum::<usize>();
            let lines = [rmsdk, h.query_all_by_label("DIMM temperatures").count()];
            let want = if cpu.intel() { [0, 0] } else { [1, 1] };
            assert_eq!(lines, want, "{}", cpu.name);
        }
    }
}

/// CP2-11: on Intel, the CPU card's PawnIO line names what PawnIO brings there (package and core temperatures,
/// throttle reasons and power limits), in both themes; it named the temperatures only.
#[test]
fn the_pawnio_line_names_the_intel_readings_in_both_themes() {
    let cpu = i9_13900k();
    for look in [DARK, LIGHT] {
        let mut h = source_harness(
            common::trace_source().with_inventory(snapshot(facts(&cpu))),
            look,
        );
        h.run();
        assert!(
            h.query_all_by_label(
                "Package and core temperatures, throttle reasons and power limits"
            )
            .next()
            .is_some()
        );
    }
}

/// CP2-11 G5 (UIR-22): Measurements' CPU temperatures chart draws Intel's package temperature with its limit
/// (TjMax), as it draws Tctl with the HTC limit, in both themes; the limit was not on the chart.
#[test]
fn the_package_temperature_is_charted_with_its_limit_in_both_themes() {
    let cpu = i9_13900k();
    for look in [DARK, LIGHT] {
        let h = harness_on(&cpu, facts(&cpu), look, "Measurements");
        let p = profile(look);
        let limit = p.quantity(perfy_model::units::Unit::Celsius, "cpu.temp.limit", 100.0);
        assert_eq!(
            (
                value_of(&h, "Measurements CPU package 0: Temperature limit min"),
                value_of(&h, "Measurements CPU package 0: Temperature limit max"),
            ),
            (limit.clone(), limit)
        );
    }
}

/// CP2-08A: on a listed Intel model whose IntelMSR readings come without the power limits and core voltages, the
/// Hardware support card names each missing part in its own line, in both themes. Before, it named none.
#[test]
fn the_support_card_names_each_intel_part_not_read_in_both_themes() {
    use perfy::ui::pages::support::line_name;
    use perfy::ui::support::Component;
    let cpu = i9_13900k();
    let mut items = facts(&cpu);
    items.push(("cpu.family".to_owned(), "0x6".to_owned()));
    items.push(("cpu.model".to_owned(), "0xB7".to_owned()));
    for look in [DARK, LIGHT] {
        let mut h = harness_on(&cpu, items.clone(), look, "Components");
        h.set_size(egui::vec2(1280.0, 4000.0));
        h.run();
        let lines: Vec<String> = (0..32)
            .map(|i| line_name(Component::Cpu, i))
            .take_while(|name| h.query_by_label(name).is_some())
            .map(|name| value_of(&h, &name))
            .collect();
        for part in ["Power limits", "Core voltages"] {
            let want = format!(
                "{part}: not read. PawnIO's IntelMSR module returned none of their registers on this CPU."
            );
            assert!(lines.contains(&want), "{part}: {lines:?}");
        }
        assert!(
            !lines
                .iter()
                .any(|l| l.starts_with("Package and core temperatures")),
            "{lines:?}"
        );
    }
}
