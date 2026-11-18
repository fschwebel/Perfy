//! DEC-218 (item 307, BC-3040): no part of a machine identifier is shown by the window: no interface GUID (not even
//! its first 8 hex digits), disk serial number or GPU instance id, and no entity key, in any node's name, value or
//! accessible description on any page, nor in the hover texts of the lanes that name these devices. In both themes,
//! over a fixture of two network adapters (one without an alias), two drives of one model with their serial numbers
//! and a GPU, whose identifiers reach every page: the catalogue, the inventory, the Timeline's codes, the sessions'
//! limiters and the change events.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::{App, Page};
use perfy::ui::source::trace::TraceSource;
use perfy_model::identity::EntityKey;
use perfy_model::time::Timestamp;
use perfy_replay::scenario::{ScenarioBuilder, Signal};
use perfy_wire::advice::{EventKind, EventLine, Line};
use perfy_wire::sessions::{Peak, SessionSummary, SessionsReply, StateSeconds};
use perfy_wire::timeline::{
    EpisodeLine, LabelState, Name, NameSeconds, SessionLine, TimelinePer, TimelineReply,
    TimelineRun,
};
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot};

/// The adapter named "Wi-Fi" in the inventory (synthetic GUID).
const WIFI: &str = "{65616a6e-1d2c-4b3a-9f8e-7d6c5b4a3921}";
/// The adapter without an alias (synthetic GUID).
const UNNAMED: &str = "{9b8c7d6e-5f4a-4321-8abc-def012345678}";
/// The model of both drives.
const DRIVE: &str = "Fixture SSD 2TB";
/// The drives' serial numbers (synthetic).
const SERIALS: [&str; 2] = ["S3R1AL-AAAA-0001", "S3R1AL-BBBB-0002"];
/// The GPU's PnP instance id; its instance part `6&2B7A1C9D&0&00000019` is the machine's (synthetic).
const GPU_ID: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_0E321002&REV_C0\6&2B7A1C9D&0&00000019";

/// What no text of the window may hold, in lower case: every group of both GUIDs, the serials, the GPU's instance
/// part, the digits of the adapters of the classifier's trace that no catalogue holds, and the forms of an entity key.
const FORBIDDEN: [&str; 18] = [
    "c0ffee00",
    "deadbeef",
    "65616a6e",
    "1d2c",
    "4b3a",
    "9f8e",
    "7d6c5b4a3921",
    "9b8c7d6e",
    "5f4a",
    "8abc",
    "def012345678",
    "s3r1al",
    "2b7a1c9d",
    "00000019",
    "subsys",
    "net/",
    "disk/",
    "gpu/",
];

fn adapter(guid: &str) -> EntityKey {
    EntityKey::net(guid).expect("an interface key")
}

fn drive(n: usize) -> EntityKey {
    EntityKey::disk(DRIVE, SERIALS[n]).expect("a disk key")
}

fn gpu() -> EntityKey {
    EntityKey::gpu(GPU_ID).expect("a GPU key")
}

/// The end of the committed trace, where every harness's clock stands.
fn end() -> Timestamp {
    trace().frames.last().expect("frames").tick
}

/// The first second of the fixture: 100 s before the end, on a whole second.
fn start_s() -> i64 {
    end().micros() / 1_000_000 - 100
}

fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(start_s() + s)
}

/// 100 s of the CPU, memory, the GPU, both drives (the unnamed adapter's catalogue entry first) and both adapters.
fn identifiers_trace() -> perfy_replay::trace::Trace {
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new(
        "ui_identifiers",
        "devices told apart only by identifiers",
        Timestamp::from_micros(start_s() * 1_000_000),
        100,
    )
    .expect("scenario");
    b.group(group, 1_000_000).expect("group");
    let mut series: Vec<(&str, EntityKey, &str, Signal)> = vec![
        (
            "cpu.busy",
            EntityKey::cpu_package(0),
            "pdh-cpu",
            Signal::constant(0.4),
        ),
        (
            "mem.used",
            EntityKey::memory(),
            "pdh-mem",
            Signal::constant(8.0e9),
        ),
        ("gpu.util.3d", gpu(), "pdh", Signal::constant(0.9)),
        ("gpu.vram.dedicated", gpu(), "pdh", Signal::constant(4.0e9)),
    ];
    for n in 0..2 {
        let rate = 1.0e6 * (n as f64 + 1.0);
        series.push(("disk.read.bytes", drive(n), "pdh", Signal::constant(rate)));
        series.push(("disk.write.bytes", drive(n), "pdh", Signal::constant(rate)));
        series.push(("disk.busy", drive(n), "pdh", Signal::constant(0.2)));
    }
    for guid in [UNNAMED, WIFI] {
        series.push(("net.rx", adapter(guid), "iphlp", Signal::constant(2.0e6)));
        series.push(("net.tx", adapter(guid), "iphlp", Signal::constant(1.0e5)));
    }
    // Review m6: the classifier's record of every second, so that the live limiter line, the score lanes and the
    // Explain panel name these devices: a gaming second limited by the adapter without an alias (LIMITED 2, GAME 2,
    // DOMINANT_MAX 1); roles 0 off, 1 on, 3 limiter.
    for (metric, value) in [
        ("label.state", 2.0),
        ("label.workload", 2.0),
        ("label.reason", 1.0),
        ("label.confidence", 0.8),
        ("label.tags", 0.0),
    ] {
        series.push((
            metric,
            EntityKey::system(),
            "analytics",
            Signal::constant(value),
        ));
    }
    let scored: [(&str, &str, EntityKey, f64, f64); 9] = [
        (
            "label.score.cpu_all",
            "label.role.cpu_all",
            EntityKey::cpu_package(0),
            0.3,
            0.0,
        ),
        (
            "label.score.cpu_1t",
            "label.role.cpu_1t",
            EntityKey::cpu_package(0),
            0.2,
            0.0,
        ),
        (
            "label.score.mem",
            "label.role.mem",
            EntityKey::memory(),
            0.2,
            0.0,
        ),
        ("label.score.gpu", "label.role.gpu", gpu(), 0.5, 1.0),
        ("label.score.vram", "label.role.vram", gpu(), 0.4, 0.0),
        ("label.score.disk", "label.role.disk", drive(0), 0.45, 1.0),
        ("label.score.disk", "label.role.disk", drive(1), 0.42, 0.0),
        (
            "label.score.net",
            "label.role.net",
            adapter(UNNAMED),
            0.97,
            3.0,
        ),
        ("label.score.net", "label.role.net", adapter(WIFI), 0.6, 1.0),
    ];
    for (score_metric, role_metric, entity, score, role) in scored {
        series.push((
            score_metric,
            entity.clone(),
            "analytics",
            Signal::constant(score),
        ));
        series.push((role_metric, entity, "analytics", Signal::constant(role)));
    }
    for (metric, entity, source, signal) in series {
        b.series(
            group,
            perfy_model::metrics::desc(metric, entity, source).expect("catalogued"),
            signal,
        )
        .expect("series");
    }
    b.build().expect("trace")
}

fn item(key: &str, value: &str) -> InventoryItem {
    InventoryItem {
        key: InventoryKey::new(key).expect("key"),
        value: value.to_owned(),
    }
}

/// The inventory: the GPU, both drives of one model on C: and D:, the Wi-Fi adapter and the one without an alias.
fn inventory() -> InventorySnapshot {
    let wifi = format!("net/{WIFI}");
    let unnamed = format!("net/{UNNAMED}");
    InventorySnapshot {
        taken_at: end(),
        items: [
            ("gpu.count", "1"),
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
            ("gpu.0.kind", "discrete"),
            ("disk.count", "2"),
            ("disk.0.model", DRIVE),
            ("disk.0.class", "nvme"),
            ("disk.0.volumes", "C:"),
            ("disk.0.system", "yes"),
            ("disk.1.model", DRIVE),
            ("disk.1.class", "nvme"),
            ("disk.1.volumes", "D:"),
            ("net.count", "2"),
            ("net.0.entity", wifi.as_str()),
            ("net.0.alias", "Wi-Fi"),
            ("net.1.entity", unnamed.as_str()),
        ]
        .iter()
        .map(|(k, v)| item(k, v))
        .collect(),
    }
}

/// A code as the collector writes it for an adapter: `NET {65616a6e...}`.
fn net_code(guid: &str) -> String {
    format!("NET {}...}}", &guid[..9])
}

fn name(text: &str) -> Name {
    Name::cut(text).expect("a name")
}

/// The change events of an adapter replaced at an index: its alias and its interface GUID.
fn churn(t: Timestamp) -> Vec<EventLine> {
    [
        format!("net.1.entity: net/{WIFI} -> net/{UNNAMED}"),
        "net.1.alias: Wi-Fi -> (absent)".to_owned(),
    ]
    .into_iter()
    .map(|text| EventLine {
        at: t,
        kind: EventKind::Change,
        text: Line(text),
    })
    .collect()
}

fn run(from: i64, to: i64, limiter: &str, also_on: &[&str]) -> TimelineRun {
    TimelineRun {
        from: at(from),
        to: at(to),
        seconds: u32::try_from(to - from).expect("short"),
        state: LabelState::Limited,
        limiter: Some(name(limiter)),
        also_on: also_on.iter().map(|c| name(c)).collect(),
        workload: Some(2),
        confidence: Some(0.8),
        reason: Some(name("DOMINANT_MAX")),
        tags: Vec::new(),
    }
}

/// The Timeline over the fixture's 100 s: each device limits in turn while the others are on, an episode and a
/// session limited by the unnamed adapter, and the adapter's change.
fn timeline() -> TimelineReply {
    let (wifi, unnamed) = (net_code(WIFI), net_code(UNNAMED));
    let disk = format!("DISK {DRIVE}");
    let gpu = "GPU 1002:7550";
    TimelineReply {
        from: at(0),
        to: at(100),
        per: TimelinePer::Second,
        workload: None,
        runs: vec![
            run(0, 25, &unnamed, &[&wifi, &disk, gpu]),
            run(25, 50, &wifi, &[&unnamed]),
            run(50, 75, &disk, &[&wifi, &unnamed]),
            run(75, 100, gpu, &[&wifi, &unnamed, &disk]),
        ],
        runs_left_out: 0,
        episodes: vec![EpisodeLine {
            start: at(0),
            end: at(25),
            resource: name(&unnamed),
            sustained: false,
            confidence: 0.8,
            workload: Some(2),
            tags: Vec::new(),
            top: Vec::new(),
        }],
        episodes_left_out: 0,
        sessions: vec![SessionLine {
            start: at(0),
            end: at(100),
            workload: 2,
            seconds: 100,
            limiters: vec![
                NameSeconds {
                    name: name(&unnamed),
                    seconds: 25,
                },
                NameSeconds {
                    name: name(&wifi),
                    seconds: 25,
                },
            ],
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
        }],
        sessions_left_out: 0,
        events: churn(at(60)),
        notes: Vec::new(),
    }
}

/// Sessions & events: one gaming session limited by both adapters, and the adapter's change.
fn sessions() -> SessionsReply {
    let (wifi, unnamed) = (net_code(WIFI), net_code(UNNAMED));
    SessionsReply {
        from: at(-86_400),
        to: at(100),
        workload: None,
        sessions: vec![SessionSummary {
            start: at(0),
            end: at(100),
            workload: 2,
            seconds: 100,
            states: vec![StateSeconds {
                state: LabelState::Limited,
                seconds: 100,
            }],
            limiters: vec![
                NameSeconds {
                    name: name(&unnamed),
                    seconds: 50,
                },
                NameSeconds {
                    name: name(&wifi),
                    seconds: 50,
                },
            ],
            peaks: vec![
                Peak {
                    name: name(&unnamed),
                    score: 0.97,
                },
                Peak {
                    name: name(&format!("DISK {DRIVE}")),
                    score: 0.6,
                },
            ],
            top: Vec::new(),
            fps_p50: None,
            fps_p1: None,
        }],
        sessions_left_out: 0,
        events: churn(at(60)),
        events_left_out: 0,
        notes: Vec::new(),
    }
}

/// The classifier's trace of an explained second, as the collector writes it: its header names each adapter by the
/// first 8 hex digits of its GUID, two of them adapters no catalogue holds (one braced without its "...").
fn explain_lines() -> Vec<Line> {
    let short = |guid: &str| format!("{}...}}", &guid[..9]);
    [
        "explain (recomputed from the stored data; 300 s of warm-up)".to_owned(),
        format!(
            "resources: GPU 0 = AMD Radeon RX 9070, Disk 0 = {DRIVE}, Disk 1 = {DRIVE}, Network 0 = {}, Network 1 = \
             {}, Network 2 = {{c0ffee00...}}, Network 3 = {{deadbeef}}",
            short(UNNAMED),
            short(WIFI)
        ),
        "state LIMITED, dominant NET, reason DOMINANT_MAX, confidence 0.80 (High), workload GAME".to_owned(),
        "  Network 0: raw 0.970, S~ 0.970, ON (up 89, down 0), coverage 0.92, onsets 1".to_owned(),
    ]
    .into_iter()
    .map(Line)
    .collect()
}

/// The fixture's source: the trace, the inventory, the Timeline, the sessions, the classifier's trace, and Advice and
/// Compare with the adapter's change in their events.
fn source() -> TraceSource {
    let mut advice = docs::advice();
    advice
        .events
        .extend(churn(Timestamp::from_secs(docs::AT - 2 * 86_400 + 7200)));
    TraceSource::new(identifiers_trace())
        .with_inventory(inventory())
        .with_timeline(timeline())
        .with_sessions(sessions())
        .with_explain(explain_lines())
        .with_advice(advice)
        .with_comparison(docs::comparison())
}

/// Every name, value and description of the tree under `node`.
fn texts_of(node: &egui_kittest::kittest::AccessKitNode<'_>, out: &mut Vec<String>) {
    out.extend(node.label());
    out.extend(node.value());
    out.extend(node.description());
    for c in node.children() {
        texts_of(&c, out);
    }
}

fn window_texts(h: &Harness<'static, App>) -> Vec<String> {
    let mut out = Vec::new();
    texts_of(&h.root().accesskit_node(), &mut out);
    out
}

/// The texts of `where_` that hold a part of an identifier.
fn leaks(where_: &str, texts: &[String]) -> Vec<String> {
    texts
        .iter()
        .filter(|t| {
            let lower = t.to_ascii_lowercase();
            FORBIDDEN.iter().any(|f| lower.contains(f))
        })
        .map(|t| format!("{where_}: {t}"))
        .collect()
}

/// The lane names of Bottlenecks (labels left of the plot), in page order.
fn lane_names(h: &Harness<'static, App>) -> Vec<(String, egui::Rect)> {
    let plot = h.get_by_label("Bottlenecks lanes").rect();
    let mut names: Vec<(String, egui::Rect)> = h
        .query_all_by_role(egui::accesskit::Role::Label)
        .filter(|n| n.rect().right() <= plot.left() + 0.5 && n.rect().top() >= plot.top() - 1.0)
        .filter_map(|n| Some((n.value()?, n.rect())))
        .collect();
    names.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
    names
}

/// Opens `page` and does what a user does to see all of it; the texts seen, by where they were seen.
fn visit(h: &mut Harness<'static, App>, page: Page) -> Vec<(String, Vec<String>)> {
    let title = page.title();
    open(h, title);
    h.run();
    let mut seen = Vec::new();
    match page {
        Page::Now => open_idle(h),
        Page::History => {
            h.get_by_label("Add series").click();
            h.run();
        }
        Page::Timeline => {
            h.get_by_label("Details: off").click();
            h.run();
            h.run_steps(3);
            // The hover text of each device's lane.
            for (lane, rect) in lane_names(h) {
                if !["Network", "Disk", "GPU"]
                    .iter()
                    .any(|w| lane.starts_with(w))
                {
                    continue;
                }
                h.query_all_by_value(&lane)
                    .find(|n| n.rect() == rect)
                    .expect("the lane's name")
                    .hover();
                h.run_steps(40);
                seen.push((format!("{title}, hovering lane {lane}"), window_texts(h)));
            }
            // Review m6: a second explained, with its saturation rows, the fold of the resources not saturated and
            // the classifier's trace open.
            h.get_by_label("Bottlenecks lanes").click();
            h.run();
            h.run_steps(5);
            let not_saturated = format!("{} (", perfy::ui::pages::timeline::scores::NOT_SATURATED);
            for fold in [
                not_saturated.as_str(),
                perfy::ui::pages::timeline::TRACE_FOLD,
            ] {
                let header = |h: &Harness<'static, App>| {
                    h.query_all_by(move |n| n.label().is_some_and(|l| l.starts_with(fold)))
                        .next()
                        .is_some()
                };
                if !header(h) {
                    continue;
                }
                if let Some(node) = h
                    .query_all_by(move |n| n.label().is_some_and(|l| l.starts_with(fold)))
                    .next()
                {
                    node.scroll_to_me();
                }
                h.run();
                if let Some(node) = h
                    .query_all_by(move |n| n.label().is_some_and(|l| l.starts_with(fold)))
                    .next()
                {
                    node.click();
                }
                h.run();
            }
            h.run_steps(3);
        }
        Page::Sessions => {
            let heading = h
                .query_all_by(|n| n.label().is_some_and(|l| l.contains(" \u{b7} ")))
                .find_map(|n| n.accesskit_node().label());
            if let Some(heading) = heading {
                h.get_by_label(&heading).click();
                h.run();
            }
        }
        Page::Compare => {
            h.get_by_label(perfy::ui::pages::compare::SHOW_MINOR)
                .click();
            h.run();
        }
        Page::Components => {
            tall(h);
            open_component_rows(h);
        }
        _ => {}
    }
    open_minor_folds(h);
    h.run();
    seen.push((title.to_owned(), window_texts(h)));
    seen
}

/// Opens every "Minor changes (n)" fold of the page, where the adapter's change rows are.
fn open_minor_folds(h: &mut Harness<'static, App>) {
    let count = h.query_all_by_label_contains("Minor changes (").count();
    for i in 0..count {
        let scrolled = match h.query_all_by_label_contains("Minor changes (").nth(i) {
            Some(fold) => {
                fold.scroll_to_me();
                true
            }
            None => false,
        };
        if !scrolled {
            break;
        }
        h.run();
        let clicked = match h.query_all_by_label_contains("Minor changes (").nth(i) {
            Some(fold) => {
                fold.click();
                true
            }
            None => false,
        };
        if clicked {
            h.run();
        }
    }
}

/// DEC-218 (item 307, BC-3040): every page, its opened rows, folds and picker, and the hover texts of the device
/// lanes, holds no part of an interface GUID, a disk serial number, a GPU instance id or an entity key. On
/// Components an adapter's raw inventory line read "net.0.entity = net/{65616a6e…}" in its accessible description
/// and hover text, and on Bottlenecks a network lane's hover text read "Network Wi-Fi (NET {65616a6e...}): ...". In
/// both themes.
#[test]
fn no_page_shows_a_part_of_a_machine_identifier_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut found = Vec::new();
        let mut read = 0;
        for (where_, texts) in every_page(look) {
            read += texts.len();
            found.extend(leaks(&where_, &texts));
        }
        assert!(read > 500, "the pages were read: {read} texts");
        assert!(found.is_empty(), "{look:?}: {found:#?}");
    }
}

/// The fixture's harness in `look`.
fn fixture_harness(look: Look) -> Harness<'static, App> {
    let mut h = harness(app(
        Box::new(perfy::ui::source::session::InlineFeed::new(source())),
        look,
        None,
        None,
    ));
    h.run();
    h
}

/// The texts of every page ([`visit`]), by where they were seen.
fn every_page(look: Look) -> Vec<(String, Vec<String>)> {
    let mut h = fixture_harness(look);
    // Measurements last: its series picker, a window left open, would take the side bar's next click.
    Page::ALL
        .into_iter()
        .filter(|p| *p != Page::History)
        .chain([Page::History])
        .flat_map(|page| visit(&mut h, page))
        .collect()
}

/// BC-3041 (item 307): the devices told apart only by their identifiers read apart without them, by the numbers
/// every page gives them. The two drives of one model are "Fixture SSD 2TB #1" and "#2" on Now, Components and
/// Measurements, without letters (the inventory, which holds no serial number, cannot say which drive holds C:);
/// they were one name twice, and the merged code of both read "Disk C: Fixture SSD 2TB (NVMe)". The adapter without
/// an alias is "Network adapter 1", its place among the catalogue's adapters, on Components' details and live values,
/// on the lanes and in Sessions & events; Components' details numbered it 2, by the inventory's order, beside its
/// live values numbered 1, and the lanes and sessions read "Network". In both themes.
#[test]
fn devices_told_apart_by_identifiers_only_read_apart_in_both_themes() {
    for look in [DARK, LIGHT] {
        let pages = every_page(look);
        let all: Vec<&String> = pages.iter().flat_map(|(_, t)| t).collect();
        let drives = |n: &str| {
            all.iter()
                .any(|t| t.starts_with(&format!("{DRIVE} #{n} (NVMe): Read")))
        };
        assert!(
            drives("1") && drives("2"),
            "{look:?}: both drives by number"
        );
        for t in &all {
            assert!(
                !t.contains(&format!("C: {DRIVE}")) && !t.contains(&format!("D: {DRIVE}")),
                "{look:?}: letters of one of two drives of a model: {t}"
            );
        }
        let texts_of_page = |prefix: &str| -> Vec<&String> {
            pages
                .iter()
                .filter(|(w, _)| w.starts_with(prefix))
                .flat_map(|(_, t)| t)
                .collect()
        };
        let now = texts_of_page("Now");
        for n in ["1", "2"] {
            assert!(
                now.iter()
                    .any(|t| t.as_str() == format!("{DRIVE} #{n} (NVMe)")),
                "{look:?}: Now's drive {n}"
            );
        }
        let lanes = texts_of_page("Bottlenecks");
        assert!(lanes.iter().any(|t| t.as_str() == "Network adapter 1"));
        assert!(lanes.iter().any(|t| t.as_str() == "Network Wi-Fi"));
        assert!(
            lanes
                .iter()
                .any(|t| t.contains("Limited by Network adapter 1")),
            "{look:?}: the visible period names the unnamed adapter"
        );
        // Review m6: the live limiter line, the Explain panel (its rows and the classifier's trace) and the score
        // lanes name the adapters as every other place does.
        assert!(
            all.iter()
                .any(|t| t.contains("Limited by: Network adapter 1 ")),
            "{look:?}: the live limiter line"
        );
        assert!(
            lanes.iter().any(|t| t.contains(
                "Network 0 = Network adapter 1, Network 1 = Wi-Fi, Network 2 = (unknown adapter), Network 3 = \
                 (unknown adapter)"
            )),
            "{look:?}: the classifier's trace: {lanes:#?}"
        );
        assert!(
            lanes
                .iter()
                .any(|t| t.as_str() == "Explain score Network adapter 1"),
            "{look:?}: the Explain rows"
        );
        assert!(
            lanes
                .iter()
                .any(|t| t.starts_with("Network adapter 1: saturation score")),
            "{look:?}: the score lanes"
        );
        let sessions = texts_of_page("Sessions");
        assert!(
            sessions
                .iter()
                .any(|t| t.starts_with("Limited by: Network adapter 1 ")
                    && t.contains("Network Wi-Fi")),
            "{look:?}: {sessions:#?}"
        );
        // Review m2: a change names the inventory slot of its key (net.1), not the catalogue's "Network adapter 2"
        // (the Wi-Fi adapter here); it read "Network adapter 2: alias Wi-Fi -> not recorded; identifier changed".
        assert!(
            sessions.iter().any(|t| t.contains(
                "Change: Network adapter in inventory slot 2: alias Wi-Fi -> not recorded; identifier changed"
            )),
            "{look:?}: {sessions:#?}"
        );
        for (where_, texts) in &pages {
            for t in texts {
                assert!(
                    !t.contains("Change: Network adapter 2"),
                    "{look:?}, {where_}: {t}"
                );
            }
        }
        let mut h = fixture_harness(look);
        open(&mut h, "Components");
        tall(&mut h);
        open_component_rows(&mut h);
        assert_eq!(value_of(&h, "Network adapter 2"), "Wi-Fi");
        // Review m1: the Storage details list "Disk 1" (C:) and "Disk 2" (D:) by the inventory; which of the
        // numbered drives is which is said not to be known.
        assert_eq!(
            value_of(&h, perfy::ui::pages::components::UNMATCHED_NAME),
            format!(
                "Which of {DRIVE} #1 and #2 holds which drive letters is not known: the inventory reads no serial \
                 number."
            )
        );
        let description = |name: &str| {
            h.get_by_role_and_label(egui::accesskit::Role::Unknown, name)
                .accesskit_node()
                .description()
                .unwrap_or_default()
        };
        // The adapter without an alias (net.1 in the inventory) is the catalogue's first, as its live values say.
        assert!(description("Network adapter 1").starts_with("net.1.entity = "));
        for live in ["Network adapter 1: Received", "Wi-Fi: Received"] {
            assert!(h.query_all_by_label(live).next().is_some(), "{live}");
        }
    }
}

/// The fixture reaches the pages: the devices are listed where the test reads (a test that reads nothing passes).
#[test]
fn the_fixture_devices_reach_the_pages() {
    let mut h = fixture_harness(DARK);
    open(&mut h, "Components");
    tall(&mut h);
    open_component_rows(&mut h);
    assert!(has_value(&h, "Network adapter 1") && has_value(&h, "Network adapter 2"));
    assert!(has_value(&h, "Disk 1") && has_value(&h, "Disk 2"));
    let description = h
        .get_by_role_and_label(egui::accesskit::Role::Unknown, "Network adapter 2")
        .accesskit_node()
        .description()
        .unwrap_or_default();
    assert!(description.contains(".entity = "), "{description}");
    open(&mut h, "Bottlenecks");
    h.get_by_label("Details: off").click();
    h.run();
    h.run_steps(3);
    let lanes: Vec<String> = lane_names(&h).into_iter().map(|(n, _)| n).collect();
    assert!(
        lanes.iter().filter(|n| n.starts_with("Network")).count() >= 2,
        "{lanes:?}"
    );
}
