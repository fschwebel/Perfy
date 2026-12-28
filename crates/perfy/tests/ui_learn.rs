//! Know your PC (docs/design/ui.md section 3.10): the lessons each fixture machine sees and their filled text
//! (golden), the page in both themes, its lists, a lesson with its "More detail", sources and Advice link, the
//! session-only "Show all topics", no connection, absurd facts, narrow windows, the page fault notice, and the
//! "Why?" links from Advice and from the Hardware support card. Data-driven over `learn::lessons::ALL`, so the
//! lessons added later are covered.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

#[allow(dead_code)]
#[path = "../examples/gallery/machine.rs"]
mod machine;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::{App, AppConfig, Page};
use perfy::ui::format::{FormatProfile, NumberStyle};
use perfy::ui::learn::{self, Machine, Shown};
use perfy::ui::pages::learn as page;
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy_model::time::{ManualClock, Timestamp};
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};
use std::collections::BTreeMap;
use std::sync::Arc;

// --- Fixture machines -----------------------------------------------------------------------------------------

/// The CPU group facts of `groups` (kind, cores, logical processors per core, L3 MiB), as the collector writes them
/// (cpu-support.md section 5.2).
fn cpu(vendor: &str, name: &str, groups: &[(&str, u32, u32, u64)]) -> Vec<(String, String)> {
    let mut out = vec![
        ("cpu.vendor".to_owned(), vendor.to_owned()),
        ("cpu.name".to_owned(), name.to_owned()),
    ];
    let hybrid = groups.iter().any(|g| g.0 == "e_cluster");
    let smt = groups.iter().any(|g| g.2 > 1);
    out.push((
        "cpu.hybrid".to_owned(),
        if hybrid { "yes" } else { "no" }.to_owned(),
    ));
    out.push((
        "cpu.smt".to_owned(),
        if smt { "yes" } else { "no" }.to_owned(),
    ));
    for (i, (kind, cores, per_core, l3)) in groups.iter().enumerate() {
        let k = |f: &str| format!("cpu.pkg0.ccd{i}.{f}");
        out.push((k("kind"), (*kind).to_owned()));
        out.push((k("cores"), cores.to_string()));
        out.push((k("lps"), (cores * per_core).to_string()));
        out.push((k("l3_bytes"), (l3 << 20).to_string()));
    }
    out
}

fn with(mut base: Vec<(String, String)>, more: &[(&str, &str)]) -> Vec<(String, String)> {
    base.extend(more.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    base
}

/// The fixture machines: this machine (tests/ui_components.rs, ui::support's THIS_MACHINE_FACTS), the Intel
/// hybrids (tests/ui_cpu_families.rs), the Intel PC without the broker and the APU without a discrete GPU
/// (tests/ui_support.rs), two more V-Cache layouts, an Intel laptop with a battery, Modern Standby and two GPUs, and
/// the gallery machine (examples/gallery/machine.rs). A `source.<name>` item is not a fact: it lists a source that
/// delivers (Ok) in the machine's status.
fn machines() -> Vec<(&'static str, Vec<(String, String)>)> {
    let gallery: Vec<(String, String)> = machine::inventory()
        .items
        .into_iter()
        .map(|i| (i.key.as_str().to_owned(), i.value))
        .collect();
    vec![
        (
            "Ryzen 9 9950X3D with a Radeon RX 9070 (reference desktop)",
            with(
                cpu(
                    "AuthenticAMD",
                    "AMD Ryzen 9 9950X3D 16-Core Processor",
                    &[("ccd", 8, 2, 96), ("ccd", 8, 2, 32)],
                ),
                &[
                    ("gpu.0.device", "1002:7550"),
                    ("gpu.0.name", "AMD Radeon RX 9070"),
                    ("gpu.0.kind", "discrete"),
                    ("gpu.1.device", "1002:13C0"),
                    ("gpu.1.name", "AMD Radeon(TM) Graphics"),
                    ("gpu.1.kind", "integrated"),
                    ("memory.count", "2"),
                    ("memory.0.size", "32 GiB"),
                    ("memory.1.size", "32 GiB"),
                    ("memory.0.speed", "6000 MT/s"),
                    ("memory.0.configured_speed", "6000 MT/s"),
                    ("disk.count", "2"),
                    ("disk.0.model", "WD_BLACK SN850X 4000GB"),
                    ("disk.0.class", "nvme"),
                    ("disk.1.model", "WDC WD80EAAZ-00BXBB0"),
                    ("disk.1.class", "hdd"),
                    ("x3d.driver", "1.0.0.12"),
                    ("x3d.driver_state", "running"),
                    ("power.plan", "Balanced"),
                    ("system.chassis", "desktop"),
                    ("system.lid", "no"),
                    ("sleep.modern_standby", "no"),
                    ("battery.count", "0"),
                    // The sources of ui::support's THIS_MACHINE_SOURCES, and wave 2's power source.
                    ("source.pdh-cpu", ""),
                    ("source.pdh-mem", ""),
                    ("source.emi", ""),
                    ("source.nt-proc", ""),
                    ("source.pdh", ""),
                    ("source.d3dkmt", ""),
                    ("source.nvme", ""),
                    ("source.ata", ""),
                    ("source.volume", ""),
                    ("source.iphlp", ""),
                    ("source.collector", ""),
                    ("source.agent", ""),
                    ("source.kraken", ""),
                    ("source.adlx", ""),
                    ("source.adl", ""),
                    ("source.rmsdk", ""),
                    ("source.pawnio", ""),
                    ("source.presentmon", ""),
                    ("source.power", ""),
                ],
            ),
        ),
        (
            "Core i9-13900K with a GeForce RTX 4090, no broker",
            with(
                cpu(
                    "GenuineIntel",
                    "13th Gen Intel(R) Core(TM) i9-13900K",
                    &[
                        ("p_cores", 8, 2, 36),
                        ("e_cluster", 4, 1, 36),
                        ("e_cluster", 4, 1, 36),
                        ("e_cluster", 4, 1, 36),
                        ("e_cluster", 4, 1, 36),
                    ],
                ),
                &[
                    ("gpu.0.device", "10DE:2684"),
                    ("gpu.0.name", "NVIDIA GeForce RTX 4090"),
                    ("gpu.0.kind", "discrete"),
                    ("gpu.1.device", "8086:A780"),
                    ("gpu.1.name", "Intel(R) UHD Graphics 770"),
                    ("gpu.1.kind", "integrated"),
                    ("memory.count", "2"),
                    ("memory.0.type", "DDR5"),
                    ("disk.0.model", "Samsung SSD 990 PRO 2TB"),
                ],
            ),
        ),
        (
            "Core Ultra 9 285K",
            cpu(
                "GenuineIntel",
                "Intel(R) Core(TM) Ultra 9 285K",
                &[
                    ("p_cores", 8, 1, 36),
                    ("e_cluster", 4, 1, 36),
                    ("e_cluster", 4, 1, 36),
                    ("e_cluster", 4, 1, 36),
                    ("e_cluster", 4, 1, 36),
                ],
            ),
        ),
        (
            "Ryzen 5 8600G without a discrete GPU",
            with(
                cpu(
                    "AuthenticAMD",
                    "AMD Ryzen 5 8600G w/ Radeon 760M Graphics",
                    &[("cores", 6, 2, 16)],
                ),
                &[
                    ("gpu.0.device", "1002:15BF"),
                    ("gpu.0.name", "AMD Radeon 760M Graphics"),
                    ("gpu.0.kind", "integrated"),
                    ("gpu.1.device", "1414:008C"),
                    ("gpu.1.name", "Microsoft Basic Render Driver"),
                ],
            ),
        ),
        (
            "Ryzen 7 9800X3D",
            cpu(
                "AuthenticAMD",
                "AMD Ryzen 7 9800X3D 8-Core Processor",
                &[("cores", 8, 2, 96)],
            ),
        ),
        (
            "Ryzen 9 9950X3D2",
            cpu(
                "AuthenticAMD",
                "AMD Ryzen 9 9950X3D2",
                &[("ccd", 8, 2, 96), ("ccd", 8, 2, 96)],
            ),
        ),
        (
            "Core i7-1360P laptop with an RTX 4060 Laptop GPU",
            with(
                cpu(
                    "GenuineIntel",
                    "13th Gen Intel(R) Core(TM) i7-1360P",
                    &[
                        ("p_cores", 4, 2, 18),
                        ("e_cluster", 4, 1, 18),
                        ("e_cluster", 4, 1, 18),
                    ],
                ),
                &[
                    ("gpu.0.device", "8086:A7A0"),
                    ("gpu.0.name", "Intel(R) Iris(R) Xe Graphics"),
                    ("gpu.0.kind", "integrated"),
                    ("gpu.1.device", "10DE:28A0"),
                    ("gpu.1.name", "NVIDIA GeForce RTX 4060 Laptop GPU"),
                    ("gpu.1.kind", "discrete"),
                    ("gpu.count", "2"),
                    ("memory.count", "2"),
                    ("memory.0.type", "DDR5"),
                    ("memory.0.size", "8 GiB"),
                    ("memory.1.size", "8 GiB"),
                    ("memory.0.configured_speed", "5200 MT/s"),
                    ("disk.count", "1"),
                    ("disk.0.model", "Laptop NVMe SSD 1TB"),
                    ("disk.0.class", "nvme"),
                    ("disk.0.system", "yes"),
                    ("display.count", "1"),
                    ("display.0.edid", "1.4"),
                    ("display.0.refresh_rates", "60.00, 144.00 Hz"),
                    ("display.0.vrr", "48-144 Hz"),
                    ("power.plan", "Balanced"),
                    ("system.chassis", "notebook"),
                    ("system.lid", "yes"),
                    ("sleep.modern_standby", "yes"),
                    ("battery.count", "1"),
                    ("battery.0.name", "Laptop battery"),
                    ("battery.0.maker", "Battery maker"),
                    ("battery.0.chemistry", "LION"),
                    ("battery.0.kind", "system"),
                    ("battery.0.units", "mWh"),
                    ("battery.0.design", "70.0 Wh"),
                    ("source.pdh-cpu", ""),
                    ("source.pdh-mem", ""),
                    ("source.emi", ""),
                    ("source.nt-proc", ""),
                    ("source.pdh", ""),
                    ("source.d3dkmt", ""),
                    ("source.nvme", ""),
                    ("source.volume", ""),
                    ("source.iphlp", ""),
                    ("source.wlan", ""),
                    ("source.collector", ""),
                    ("source.agent", ""),
                    ("source.nvml", ""),
                    ("source.presentmon", ""),
                    ("source.power", ""),
                    ("source.battery", ""),
                ],
            ),
        ),
        ("Gallery machine", gallery),
    ]
}

fn profile() -> FormatProfile {
    FormatProfile::with_style(NumberStyle::Point, zone())
}

/// The lessons a machine sees, each with its text as shown ("More detail" after a line of its own).
fn machine_text(name: &str, facts: &[(String, String)]) -> String {
    let map: BTreeMap<String, String> = facts
        .iter()
        .filter(|(k, _)| !k.starts_with("source."))
        .cloned()
        .collect();
    let sources: BTreeMap<String, perfy_model::status::SourceStatus> = facts
        .iter()
        .filter_map(|(k, _)| k.strip_prefix("source."))
        .map(|s| (s.to_owned(), perfy_model::status::SourceStatus::Ok))
        .collect();
    let m = Machine {
        facts: Some(&map),
        sources: (!sources.is_empty()).then_some(&sources),
    };
    let c = learn::catalogue();
    let mut out = format!("== {name}\n");
    let visible = c.visible(&m);
    for l in &visible {
        out.push_str(&format!("- {} {}\n", l.id, l.title));
    }
    for l in &visible {
        out.push_str(&format!("\n{} {}\n", l.id, l.title));
        let r = learn::render(l, &m, &profile(), false);
        let line = |s: &Shown| match s {
            Shown::Heading(t) => format!("## {t}\n"),
            Shown::Paragraph(t) => format!("{t}\n"),
            Shown::Item(t) => format!("  - {t}\n"),
        };
        r.essentials.iter().for_each(|s| out.push_str(&line(s)));
        if !r.more.is_empty() {
            out.push_str("[More detail]\n");
            r.more.iter().for_each(|s| out.push_str(&line(s)));
        }
    }
    out.replace('\u{a0}', " ")
}

/// The lessons each fixture machine sees and their filled text (`PERFY_BLESS=1` rewrites
/// tests/golden/learn-machines.txt). Every shown text passes the lesson wording checks; a drive model is the
/// device's own name (it may hold an underscore, `WD_BLACK`), not the lesson's wording, so it is left out of them.
#[test]
fn each_fixture_machine_sees_its_lessons_with_its_values() {
    let c = learn::catalogue();
    assert!(c.errors.is_empty(), "{:?}", c.errors);
    let mut all = String::new();
    for (name, facts) in machines() {
        let text = machine_text(name, &facts);
        let models: Vec<&str> = facts
            .iter()
            .filter(|(k, _)| k.starts_with("disk.") && k.ends_with(".model"))
            .map(|(_, v)| v.as_str())
            .collect();
        for line in text.lines() {
            let words = models
                .iter()
                .fold(line.to_owned(), |l, model| l.replace(model, "Model"));
            let problems = learn::lessons::problems(words.trim_start_matches(['-', '#', ' ']));
            assert!(problems.is_empty(), "{name}: {line}: {problems:?}");
        }
        all.push_str(&text);
        all.push('\n');
    }
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/learn-machines.txt");
    perfy_testkit::golden::assert_text(&path, &all);
}

/// The V-Cache lesson shows on the AMD parts with a large L3 only, in the variant of their layout.
#[test]
fn the_v_cache_lesson_follows_the_layout() {
    let shows = |name: &str| {
        let (_, facts) = machines()
            .into_iter()
            .find(|(n, _)| n.starts_with(name))
            .expect(name);
        machine_text(name, &facts)
    };
    let x3d = shows("Ryzen 9 9950X3D with");
    assert!(
        x3d.contains("CCD 0 has 96 MiB of L3 with the extra layer"),
        "{x3d}"
    );
    assert!(x3d.contains("CCD 1 has 32 MiB"), "{x3d}");
    let single = shows("Ryzen 7 9800X3D");
    assert!(single.contains("Your processor has one CCD"), "{single}");
    assert!(!single.contains("CCD 0 has"), "{single}");
    let both = shows("Ryzen 9 9950X3D2");
    assert!(
        both.contains("Every CCD of your processor carries the extra layer"),
        "{both}"
    );
    for name in ["Core i9-13900K", "Core Ultra", "Ryzen 5 8600G"] {
        assert!(!shows(name).contains("V-Cache"), "{name}");
    }
}

// --- The page -------------------------------------------------------------------------------------------------

/// The gallery machine with the advice fixture and `advice` changes, `look`, `width` points wide. The source replays
/// the 15 minutes the window keeps of each series (item 510: the same rings, latest values and periods as the whole
/// hour, `ui_widths` `the_windows_over_the_hour_hold_the_live_data_of_its_whole_replay`).
fn gallery_harness(
    look: Look,
    width: f32,
    advice: impl FnOnce(&mut perfy_wire::advice::AdviceReply),
    inventory: Option<InventorySnapshot>,
) -> Harness<'static, App> {
    let mut reply = common::docs::advice();
    advice(&mut reply);
    let source = TraceSource::new(machine::live_hour())
        .with_live_span()
        .with_inventory(inventory.unwrap_or_else(machine::inventory))
        .with_advice(reply);
    let app = App::new(AppConfig {
        feed: Box::new(InlineFeed::new(source)),
        clock: Arc::new(ManualClock::new(Timestamp::from_secs(machine::END_S))),
        zone: perfy::ui::tz::TimeZone::utc(),
        prefs_store: None,
        prefs: perfy::ui::prefs::Prefs {
            theme: look.theme,
            number_style: look.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(width, 900.0))
        .with_pixels_per_point(1.0)
        .with_os(egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(16)
        .build_ui_state(|ui, app: &mut App| app.ui(ui), app);
    h.run_steps(20);
    h
}

fn on_learn(h: &mut Harness<'static, App>) {
    open(h, page::TITLE);
    h.run();
}

/// Clicks the first link named `title` (a lesson is listed in "For your PC" and in "All topics").
fn click_lesson(h: &mut Harness<'static, App>, title: &str) {
    h.query_all_by_label(title)
        .next()
        .unwrap_or_else(|| panic!("{title} is listed"))
        .click();
    h.run();
}

/// Opens the lesson's "More detail" when it has one.
fn open_more(h: &mut Harness<'static, App>) {
    if let Some(more) = h.query_all_by_label(page::MORE).next() {
        more.click();
    } else {
        return;
    }
    h.run();
}

fn titles_listed(h: &Harness<'static, App>) -> Vec<String> {
    let c = learn::catalogue();
    c.lessons
        .iter()
        .filter(|l| h.query_all_by_label(&l.title).next().is_some())
        .map(|l| l.id.clone())
        .collect()
}

fn no_fault(h: &Harness<'static, App>) {
    assert!(
        h.state().page_fault(Page::Learn).is_none(),
        "{:?}",
        h.state().page_fault(Page::Learn)
    );
    assert!(!has_value(h, perfy::ui::guard::NOTICE));
}

#[test]
fn the_page_lists_the_lessons_of_this_pc_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = gallery_harness(look, 1280.0, |_| {}, None);
        on_learn(&mut h);
        tall(&mut h);
        no_fault(&h);
        assert_eq!(value_of(&h, page::INTRO_NAME), page::INTRO);
        assert!(!has_value(&h, page::STATUS_NAME), "the inventory is there");
        for heading in [
            page::FOR_YOU,
            page::ALL_TOPICS,
            "Reading Perfy",
            "Processor",
        ] {
            assert!(h.query_all_by_label(heading).next().is_some(), "{heading}");
        }
        let c = learn::catalogue();
        let inputs = page::Inputs::of(h.state());
        let m = inputs.machine();
        assert!(inputs.sources.is_some(), "the status is there");
        let expected: Vec<String> = c.visible(&m).iter().map(|l| l.id.clone()).collect();
        assert_eq!(titles_listed(&h), expected);
    }
}

#[test]
fn a_lesson_shows_its_essentials_more_detail_sources_and_advice_link() {
    for look in [DARK, LIGHT] {
        let mut h = gallery_harness(look, 1280.0, |_| {}, None);
        on_learn(&mut h);
        let c = learn::catalogue();
        let vcache = c.get("1.3").expect("the V-Cache lesson");
        click_lesson(&mut h, &vcache.title);
        no_fault(&h);
        assert_eq!(value_of(&h, page::LESSON_NAME), vcache.title);
        assert!(value_of(&h, "Lesson paragraph 1").starts_with("An AMD processor with 3D V-Cache"));
        assert!(
            !has_value(&h, "More detail paragraph 1"),
            "More detail is collapsed"
        );
        h.get_by_label(page::MORE).click();
        h.run();
        assert!(has_value(&h, "More detail paragraph 1"));
        assert!(value_of(&h, page::SOURCES_NAME).starts_with("Based on "));
        // The link follows the lesson's text, below the fold of the harness's window once More detail is open.
        h.get_by_label(page::ADVICE_LINK).scroll_to_me();
        h.run_steps(3);
        h.get_by_label(page::ADVICE_LINK).click();
        h.run();
        assert_eq!(h.state().page, Page::Advice);
        // Back on the page, the lesson is still open; "Back to the topics" shows the lists.
        on_learn(&mut h);
        assert!(has_value(&h, page::LESSON_NAME));
        // The page kept its place at the link; "Back to the topics" is at the top.
        h.get_by_label(page::BACK).scroll_to_me();
        h.run_steps(3);
        h.get_by_label(page::BACK).click();
        h.run();
        assert!(!has_value(&h, page::LESSON_NAME));
        assert!(h.query_all_by_label(page::FOR_YOU).next().is_some());
    }
}

/// Every lesson opens and draws on the gallery machine, in its own form or in the general form behind "Show all
/// topics".
#[test]
fn every_lesson_opens_without_a_fault() {
    let mut h = gallery_harness(DARK, 1280.0, |_| {}, None);
    on_learn(&mut h);
    for l in &learn::catalogue().lessons {
        h.state_mut().open_lesson(&l.id);
        h.run();
        no_fault(&h);
        assert_eq!(value_of(&h, page::LESSON_NAME), l.title, "{}", l.id);
        open_more(&mut h);
        no_fault(&h);
    }
}

/// An Intel PC sees fewer topics: the others are behind the session-only "Show all topics", marked, and open in their
/// general form; the switch is not stored.
#[test]
fn show_all_topics_adds_the_other_hardware_for_this_session() {
    let intel = machines()
        .into_iter()
        .find(|(n, _)| n.starts_with("Core i9"))
        .expect("intel")
        .1;
    let snapshot = InventorySnapshot {
        taken_at: Timestamp::from_secs(machine::END_S - 3600),
        items: intel
            .iter()
            .map(|(k, v)| InventoryItem {
                key: InventoryKey::new(k).expect("key"),
                value: v.clone(),
            })
            .collect(),
    };
    for look in [DARK, LIGHT] {
        let mut h = gallery_harness(look, 1280.0, |_| {}, Some(snapshot.clone()));
        on_learn(&mut h);
        let vcache = learn::catalogue().get("1.3").expect("1.3").title.clone();
        assert!(h.query_all_by_label(&vcache).next().is_none());
        assert!(value_of(&h, page::OTHER_NAME).ends_with("for other hardware"));
        h.get_by_label(page::SHOW_ALL).click();
        h.run();
        assert!(h.query_all_by_label(page::OTHER_HARDWARE).next().is_some());
        click_lesson(&mut h, &vcache);
        no_fault(&h);
        assert_eq!(value_of(&h, page::SCOPE_NAME), page::SCOPE_OTHER_HARDWARE);
        // Nothing of this PC: the sources line names no fact of it, and there is no link to its Advice.
        assert!(!value_of(&h, page::SOURCES_NAME).contains("this PC"));
        assert!(h.query_by_label(page::ADVICE_LINK).is_none());
        // The general form has no value of this PC: no CCD numbers.
        assert!(!value_of(&h, "Lesson paragraph 1").contains("CCD 0"));
    }
}

/// No connection: the lessons that need no fact show, with the one line that says why the rest does not.
#[test]
fn without_a_connection_the_general_lessons_show_in_both_themes() {
    for look in [DARK, LIGHT] {
        let endpoint = perfy::ui::source::pipe::Endpoint::console(&perfy_ipc::name::test_name())
            .expect("valid name");
        let mut h = source_harness(perfy::ui::source::pipe::PipeSource::new(endpoint), look);
        on_learn(&mut h);
        tall(&mut h);
        no_fault(&h);
        assert!(
            value_of(&h, page::STATUS_NAME)
                .starts_with("Not connected: Know your PC needs the service")
        );
        let general: Vec<String> = learn::catalogue()
            .lessons
            .iter()
            .filter(|l| l.applies.is_always())
            .map(|l| l.id.clone())
            .collect();
        assert_eq!(titles_listed(&h), general);
        for l in learn::catalogue()
            .lessons
            .iter()
            .filter(|l| l.applies.is_always())
        {
            h.state_mut().open_lesson(&l.id);
            h.run();
            open_more(&mut h);
            no_fault(&h);
            // DEC-157: without an inventory a lesson shows its general form; no text of an [if] branch about
            // this PC shows.
            let specific = branch_texts(l);
            let shown: Vec<String> = h
                .query_all_by_role(egui::accesskit::Role::Unknown)
                .filter(|n| {
                    n.accesskit_node()
                        .label()
                        .is_some_and(|x| x.starts_with("Lesson ") || x.starts_with("More detail "))
                })
                .filter_map(|n| n.value())
                .collect();
            for s in &shown {
                let bare = s.trim_start_matches("\u{2022} ");
                assert!(!specific.iter().any(|t| t == bare), "{}: {s}", l.id);
            }
        }
    }
}

/// The texts of the first and `[else]` branches of a lesson's conditional blocks that no `[general]` branch or
/// text outside a block repeats.
fn branch_texts(l: &learn::Lesson) -> Vec<String> {
    use learn::Block;
    fn walk(blocks: &[Block], inside: bool, specific: &mut Vec<String>, other: &mut Vec<String>) {
        for b in blocks {
            match b {
                Block::Heading(t) | Block::Paragraph(t) | Block::Item(t) => {
                    let text = t.with_slots_as("");
                    if inside {
                        specific.push(text);
                    } else {
                        other.push(text);
                    }
                }
                Block::If {
                    then,
                    otherwise,
                    general,
                    ..
                } => {
                    walk(then, true, specific, other);
                    walk(otherwise, true, specific, other);
                    for g in general.as_deref().unwrap_or(&[]) {
                        if let Block::Heading(t) | Block::Paragraph(t) | Block::Item(t) = g {
                            other.push(t.with_slots_as(""));
                        }
                    }
                }
            }
        }
    }
    let (mut specific, mut other) = (Vec::new(), Vec::new());
    walk(&l.essentials, false, &mut specific, &mut other);
    walk(&l.more, false, &mut specific, &mut other);
    specific.retain(|t| !other.contains(t));
    specific
}

/// Absurd facts (hostile texts under the keys the lessons read, absurd numbers) never fail the page, in both themes,
/// with every lesson open and "Show all topics" on.
#[test]
fn absurd_facts_never_fail_the_page() {
    let keys = [
        "cpu.vendor",
        "cpu.name",
        "cpu.smt",
        "cpu.hybrid",
        "cpu.pkg0.ccd0.kind",
        "cpu.pkg0.ccd0.cores",
        "cpu.pkg0.ccd0.lps",
        "cpu.pkg0.ccd0.l3_bytes",
        "cpu.pkg0.ccd1.l3_bytes",
        "gpu.0.name",
        "gpu.0.kind",
        "gpu.0.device",
        "display.0.refresh_rates",
        "memory.0.size",
    ];
    let mut rng = perfy_testkit::Rng::new(7);
    for (round, look) in [DARK, LIGHT, DARK, LIGHT].into_iter().enumerate() {
        let items = keys
            .iter()
            .map(|k| {
                let value = match (round, *k) {
                    (0, "cpu.vendor") => "AuthenticAMD".to_owned(),
                    (_, k) if k.ends_with("bytes") || k.ends_with("cores") => {
                        format!("{}", common::hostile::value(&mut rng))
                    }
                    _ => common::hostile::text(&mut rng),
                };
                InventoryItem {
                    key: InventoryKey::new(k).expect("key"),
                    value,
                }
            })
            .collect();
        let snapshot = InventorySnapshot {
            taken_at: Timestamp::from_secs(machine::END_S - 60),
            items,
        };
        let mut h = gallery_harness(look, 1280.0, |_| {}, Some(snapshot));
        on_learn(&mut h);
        no_fault(&h);
        h.state_mut().set_learn_show_all(true);
        h.run();
        for l in &learn::catalogue().lessons {
            h.state_mut().open_lesson(&l.id);
            h.run();
            open_more(&mut h);
            no_fault(&h);
        }
    }
}

/// The rects of a lesson's paragraphs, items and headings, essentials and More detail.
fn lesson_text_rects(h: &Harness<'static, App>) -> Vec<(String, egui::Rect)> {
    h.query_all_by_role(egui::accesskit::Role::Unknown)
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            (label.starts_with("Lesson ") || label.starts_with("More detail "))
                .then(|| (label, n.rect()))
        })
        .collect()
}

/// A lesson reads as running text: at 1920 points its column stops at the reading width, and at 640 points it
/// shrinks with the window, nothing past its right edge.
#[test]
fn the_lesson_text_keeps_a_reading_width() {
    for (width, look) in [(1920.0, DARK), (640.0, LIGHT)] {
        let mut h = gallery_harness(look, width, |_| {}, None);
        on_learn(&mut h);
        for id in ["0.1", "1.3", "2.2"] {
            h.state_mut().open_lesson(id);
            h.run();
            open_more(&mut h);
            h.run_steps(3);
            let rects = lesson_text_rects(&h);
            assert!(rects.len() > 3, "{id} at {width}: {rects:?}");
            let left = rects
                .iter()
                .map(|(_, r)| r.left())
                .fold(f32::INFINITY, f32::min);
            for (name, r) in &rects {
                assert!(
                    r.right() - left <= page::READING_WIDTH + 1.0,
                    "{id} at {width}: {name} {r:?}"
                );
                assert!(r.right() <= width, "{id} at {width}: {name} {r:?}");
            }
            if width > 1000.0 {
                let widest = rects
                    .iter()
                    .map(|(_, r)| r.right() - left)
                    .fold(0.0, f32::max);
                assert!(widest > page::READING_WIDTH - 60.0, "{id}: {widest}");
            }
        }
    }
}

/// The page and every lesson fit narrow windows (BC-305): no overlap and nothing past the window.
#[test]
fn the_page_fits_narrow_windows() {
    let mut found = Vec::new();
    for width in [640.0, 700.0, 900.0] {
        let mut h = gallery_harness(DARK, width, |_| {}, None);
        on_learn(&mut h);
        h.run_steps(3);
        found.extend(
            common::layout::faults(&h)
                .into_iter()
                .map(|f| format!("lists at {width}: {f}")),
        );
        for l in &learn::catalogue().lessons {
            h.state_mut().open_lesson(&l.id);
            h.run();
            open_more(&mut h);
            h.run_steps(3);
            found.extend(
                common::layout::faults(&h)
                    .into_iter()
                    .map(|f| format!("{} at {width}: {f}", l.id)),
            );
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

fn learn_panics(ui: &mut egui::Ui, app: &mut App, p: Page) {
    if p == Page::Learn {
        panic!("Know your PC broke");
    }
    perfy::ui::pages::show_page(ui, app, p);
}

/// A page failure shows the short notice, and the other pages keep working.
#[test]
fn a_failing_page_shows_the_notice_and_the_others_keep_working() {
    let mut app = app(Box::new(InlineFeed::new(trace_source())), DARK, None, None);
    app.set_page_drawer(learn_panics);
    let mut h = harness(app);
    h.run();
    open(&mut h, page::TITLE);
    let notice = value_of(&h, perfy::ui::guard::NOTICE);
    assert!(
        notice.contains("Know your PC could not be drawn"),
        "{notice}"
    );
    open(&mut h, "Now");
    assert!(!has_value(&h, perfy::ui::guard::NOTICE));
}

/// The page's text with lesson 1.3 open and its "More detail" shown, on the gallery machine, as "name: value"
/// lines (`PERFY_BLESS=1` rewrites tests/golden/learn-page.txt).
#[test]
fn the_lesson_page_text_matches_its_golden() {
    let mut h = gallery_harness(LIGHT, 1280.0, |_| {}, None);
    on_learn(&mut h);
    h.state_mut().open_lesson("1.3");
    h.run();
    h.get_by_label(page::MORE).click();
    h.run();
    let lines: Vec<String> = h
        .query_all_by_role(egui::accesskit::Role::Unknown)
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            if [
                "Connection",
                perfy::ui::app::NOW_LIMITER_LINE,
                perfy::ui::app::LIMITER_LINE,
                "Time offset",
            ]
            .contains(&label.as_str())
            {
                return None;
            }
            Some(format!("{label}: {}", n.value()?))
        })
        .collect();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/learn-page.txt");
    perfy_testkit::golden::assert_text(&path, &(lines.join("\n") + "\n"));
}

// --- Why? links -----------------------------------------------------------------------------------------------

/// An Advice item to act on whose rule a lesson links has "Why?", which opens that lesson; an item no lesson links
/// has none.
#[test]
fn why_on_an_advice_item_opens_its_lesson_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = gallery_harness(
            look,
            1280.0,
            |reply| {
                let mut item = reply.cross.first().cloned().expect("a cross item");
                item.id = perfy_wire::advice::Line("GAME.cpu1t".to_owned());
                item.title = perfy_wire::advice::Line("Main thread limits the game".to_owned());
                item.state = perfy_wire::advice::ItemState::Advised;
                reply.cross.push(item);
            },
            None,
        );
        open(&mut h, "Advice");
        h.run_steps(5);
        tall(&mut h);
        // DEC-210: "Why?" is in the open part of a row.
        for title in ["PATH folder permissions", "Main thread limits the game"] {
            h.get_by_role_and_label(egui::accesskit::Role::Button, title)
                .click();
            h.run();
        }
        assert!(by_author_id(&h, "D8 why").is_none(), "no lesson links D8");
        by_author_id(&h, "GAME.cpu1t why")
            .expect("a Why button")
            .click();
        h.run();
        assert_eq!(h.state().page, Page::Learn);
        let lesson = learn::catalogue().get("1.1").expect("1.1");
        assert_eq!(value_of(&h, page::LESSON_NAME), lesson.title);
        // The lesson behind an Advice item to act on comes first in "For your PC", marked.
        h.get_by_label(page::BACK).click();
        h.run();
        assert!(h.query_all_by_label(page::FROM_ADVICE).next().is_some());
    }
}

/// A component with a limitation has "Why?" in its row's What Perfy reads (DEC-212), which opens the lesson naming
/// that component.
#[test]
fn why_on_a_hardware_support_row_opens_its_lesson() {
    use perfy::ui::support::Component;
    let mut h = gallery_harness(DARK, 1280.0, |_| {}, None);
    open_components(&mut h);
    let rows: Vec<Component> = Component::ALL
        .into_iter()
        .filter(|c| h.query_by_label(&format!("{} why", c.title())).is_some())
        .collect();
    assert!(!rows.is_empty(), "the gallery machine has a limited row");
    let c = rows[0];
    h.get_by_label(&format!("{} why", c.title())).click();
    h.run();
    assert_eq!(h.state().page, Page::Learn);
    let expected = learn::catalogue()
        .lessons
        .iter()
        .find(|l| l.support.iter().any(|k| k == c.key()))
        .expect("a lesson for the row");
    assert_eq!(value_of(&h, page::LESSON_NAME), expected.title);
}

/// The fixture machine whose agent's GPU sources (`adlx`, `adl`, `nvml`) are all listed with `status`, as the
/// collector gives the agent's one merged GPU status to each, on Know your PC in `look`.
fn with_gpu_status(status: perfy_model::status::SourceStatus, look: Look) -> Harness<'static, App> {
    use perfy::ui::source::DataSource;
    let mut source = fixture_source();
    source.connect().expect("connects");
    let mut reply = source.status().expect("a status");
    reply
        .sources
        .retain(|e| !["adlx", "adl", "nvml"].contains(&e.source.as_str()));
    for id in ["adlx", "adl", "nvml"] {
        reply.sources.push(perfy_wire::ui::SourceEntry {
            source: perfy_model::identity::SourceName::new(id).expect("name"),
            status: status.clone(),
        });
    }
    let mut h = source_harness(source.with_status(reply), look);
    on_learn(&mut h);
    h
}

/// Item 338: a condition on one of the agent's GPU sources reads that source's own state, as Now, About and
/// Components show it, not the agent's merged GPU status: an NVIDIA source refused beside a running AMD one makes the
/// merged status Degraded for all three, and `source(nvml) unavailable` held false (Degraded counts as delivering).
/// With a frozen ADLX sample, `adl` (whose values the agent still sends) and `nvml` stay Ok. In both themes.
#[test]
fn a_gpu_source_condition_follows_that_vendors_own_state_in_both_themes() {
    use perfy::ui::learn::Truth;
    use perfy::ui::learn::cond::Cond;
    use perfy_model::status::{ReasonCode, SourceStatus};
    let truth = |h: &Harness<'static, App>, text: &str| {
        let inputs = page::Inputs::of(h.state());
        Cond::parse(text).expect("parses").eval(&inputs.machine())
    };
    for look in [DARK, LIGHT] {
        let refused = SourceStatus::Degraded {
            reason: ReasonCode::SignatureInvalid,
            detail: "nvml: SignatureInvalid: signer".to_owned(),
        };
        let h = with_gpu_status(refused, look);
        no_fault(&h);
        assert_eq!(truth(&h, "source(nvml) unavailable"), Truth::True);
        assert_eq!(truth(&h, "source(nvml) ok"), Truth::False);
        assert_eq!(truth(&h, "source(adlx) ok"), Truth::True);
        assert_eq!(truth(&h, "source(adl) ok"), Truth::True);
        let frozen = SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: "adlx: Hung: the ADLX sample of GPU 0 is frozen: neither its timestamp nor its values \
                     changed for 3 reads in a row; its values are not sent"
                .to_owned(),
        };
        let h = with_gpu_status(frozen, look);
        no_fault(&h);
        for (text, expected) in [
            ("source(adlx) ok", Truth::True),
            ("source(adl) ok", Truth::True),
            ("source(nvml) ok", Truth::True),
            ("source(nvml) unavailable", Truth::False),
        ] {
            assert_eq!(truth(&h, text), expected, "{text}");
        }
    }
}

// --- The redesigned page (DEC-174) ----------------------------------------------------------------------------

/// The height of the short window of the scroll test: a lesson is taller than it.
const SHORT: f32 = 420.0;

/// Whether the node named `name` lies within a window [`SHORT`] points high.
fn in_view(h: &Harness<'static, App>, name: &str) -> bool {
    h.query_all_by_label(name).next().is_some_and(|n| {
        let r = n.rect();
        r.min.y >= 0.0 && r.max.y <= SHORT
    })
}

/// Bug class BC-373: a lesson opened from the bottom of "All topics" starts at its top, its "Back to the topics" in
/// view, and the lists start at their top again after "Back to the topics". In a short window, so that the lesson
/// is taller than the view and a kept scroll offset would not be clamped away.
#[test]
fn a_lesson_opened_from_the_bottom_of_the_lists_starts_at_its_top() {
    let mut h = gallery_harness(DARK, 1280.0, |_| {}, None);
    h.set_size(egui::vec2(1280.0, SHORT));
    on_learn(&mut h);
    let last = learn::catalogue()
        .visible(&page::Inputs::of(h.state()).machine())
        .last()
        .map(|l| l.title.clone())
        .expect("a lesson");
    h.query_all_by_label(&last)
        .last()
        .expect("listed")
        .scroll_to_me();
    h.run_steps(3);
    assert!(
        !in_view(&h, page::INTRO_NAME),
        "scrolled down to the last topic"
    );
    h.query_all_by_label(&last).last().expect("listed").click();
    // The page reaches its top within a few frames: the scroll area settles on the new content.
    h.run_steps(6);
    assert_eq!(value_of(&h, page::LESSON_NAME), last);
    assert!(in_view(&h, page::BACK), "the lesson starts at its top");
    h.get_by_label(page::BACK).click();
    h.run_steps(6);
    assert!(
        in_view(&h, page::INTRO_NAME),
        "the lists start at their top"
    );
}

/// "Next topic" and "Previous topic" follow the order of "All topics" and name their topic on hover; the first
/// topic has no "Previous topic".
#[test]
fn next_and_previous_follow_the_order_of_all_topics() {
    let mut h = gallery_harness(LIGHT, 1280.0, |_| {}, None);
    on_learn(&mut h);
    let order: Vec<(String, String)> = learn::catalogue()
        .visible(&page::Inputs::of(h.state()).machine())
        .iter()
        .map(|l| (l.id.clone(), l.title.clone()))
        .collect();
    let (first, second) = (&order[0].1, &order[1].1);
    h.state_mut().open_lesson(&order[0].0);
    h.run_steps(3);
    assert_eq!(&value_of(&h, page::LESSON_NAME), first);
    assert!(
        h.query_by_label(page::PREVIOUS).is_none(),
        "the first topic"
    );
    h.get_by_label(page::NEXT).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(page::NEXT).click();
    h.run_steps(3);
    assert_eq!(&value_of(&h, page::LESSON_NAME), second);
    h.get_by_label(page::PREVIOUS).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(page::PREVIOUS).click();
    h.run_steps(3);
    assert_eq!(&value_of(&h, page::LESSON_NAME), first);
}

/// The paragraphs that quote this PC's values are gathered under "On your PC" in a lesson about this PC, and a
/// lesson in its general form has no such block.
#[test]
fn on_your_pc_gathers_this_pcs_values_and_only_in_its_own_form() {
    let mut h = gallery_harness(DARK, 1280.0, |_| {}, None);
    on_learn(&mut h);
    h.state_mut().open_lesson("1.3");
    h.run_steps(3);
    assert!(
        h.query_by_label(page::ON_YOUR_PC).is_some(),
        "the V-Cache lesson"
    );
    assert!(value_of(&h, "Lesson paragraph 2").contains("2 CCDs"));
    h.state_mut().set_learn_show_all(true);
    h.state_mut().open_lesson("1.4");
    h.run_steps(3);
    assert_eq!(value_of(&h, page::SCOPE_NAME), page::SCOPE_OTHER_HARDWARE);
    assert!(
        h.query_by_label(page::ON_YOUR_PC).is_none(),
        "the general form"
    );
}

/// Each module card of "All topics" carries its summary, named after the module.
#[test]
fn each_module_card_has_its_summary() {
    let mut h = gallery_harness(DARK, 1280.0, |_| {}, None);
    on_learn(&mut h);
    tall(&mut h);
    let modules: std::collections::BTreeSet<u8> = learn::catalogue()
        .visible(&page::Inputs::of(h.state()).machine())
        .iter()
        .map(|l| l.module)
        .collect();
    assert!(modules.len() >= 5, "{modules:?}");
    for m in modules {
        let title = learn::lessons::module_title(m);
        assert_eq!(
            value_of(&h, &page::summary_name(title)),
            page::module_card(m).1,
            "{title}"
        );
    }
}

/// `Line::pieces` splits a filled line into words and values in order, and never panics on ranges that do not fit
/// the text (they are dropped).
#[test]
fn a_line_splits_into_words_and_values() {
    let line = learn::Line {
        text: "It has 8 cores and 16 threads.".to_owned(),
        values: vec![7..8, 19..21],
    };
    assert_eq!(
        line.pieces(),
        [
            ("It has ", false),
            ("8", true),
            (" cores and ", false),
            ("16", true),
            (" threads.", false)
        ]
    );
    let text = "\u{e9}t\u{e9}";
    // Built by a function: the cases are deliberately odd (cut characters, past the end, reversed, out of order).
    let r = |start: usize, end: usize| std::ops::Range { start, end };
    for values in [
        vec![r(1, 3)],
        vec![r(0, 2), r(9, 12)],
        vec![r(2, 1)],
        vec![r(3, 5), r(0, 2)],
    ] {
        let odd = learn::Line {
            text: text.to_owned(),
            values: values.clone(),
        };
        assert_eq!(odd.pieces(), [(text, false)], "{values:?}");
    }
}
