//! The Hardware support card of Sensors & coverage and its line on Now (ui.md §3.8.1, DEC-151), through AccessKit
//! in both themes: this machine (every component Supported, no Now line), an Intel machine without PawnIO (Partial
//! with its reasons), a machine without a discrete GPU (an absent device is not a limitation), no status, a window
//! without a service and absurd facts (the page still draws), the link from Now to the card and the dismissal.

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::pages::support::{
    DISCONNECTED, DISMISS, INVITATION, INVITATION_NAME, NOTICE, OPEN_FOLDER, REPORT_STATUS,
    SAVE_REPORT, SHOW, SUMMARY, TITLE, device_name, line_name, state_name,
};
use perfy::ui::source::trace::TraceSource;
use perfy::ui::support::{Component, KRAKEN, NO_KRAKEN, PAWNIO_MISSING};
use perfy::ui::tone::Tone;
use perfy_model::identity::SourceName;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_wire::ui::{InventoryItem, InventoryKey, InventorySnapshot, SourceEntry, StatusReply};

fn inventory(items: &[(&str, &str)]) -> InventorySnapshot {
    InventorySnapshot {
        taken_at: last_tick(&fixture_trace()),
        items: items
            .iter()
            .filter_map(|(k, v)| {
                Some(InventoryItem {
                    key: InventoryKey::new(k).ok()?,
                    value: (*v).to_owned(),
                })
            })
            .collect(),
    }
}

/// This machine's facts (Ryzen 9 9950X3D, RX 9070 and the integrated GPU, DDR5, MSI MS-7E49 board).
const THIS_MACHINE: [(&str, &str); 20] = [
    ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ("cpu.vendor", "AuthenticAMD"),
    ("cpu.family", "0x1A"),
    ("cpu.model", "0x44"),
    ("gpu.0.device", "1002:7550"),
    ("gpu.0.name", "AMD Radeon RX 9070"),
    ("gpu.0.kind", "discrete"),
    ("gpu.1.device", "1002:13C0"),
    ("gpu.1.name", "AMD Radeon(TM) Graphics"),
    ("gpu.1.kind", "integrated"),
    ("memory.count", "2"),
    ("memory.0.type", "DDR5"),
    ("memory.1.type", "DDR5"),
    ("board.manufacturer", "Micro-Star International Co., Ltd."),
    ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
    ("disk.count", "2"),
    ("disk.0.model", "WD_BLACK SN850X 4000GB"),
    ("disk.1.model", "WDC WD60EZAZ-00SF3B0"),
    ("net.0.alias", "Wi-Fi"),
    ("net.1.alias", "Ethernet"),
];

/// An i9-13900K with an RTX 4090 whose driver lacks NVML, DDR5, an ASUS board, the broker installed without
/// PawnIO, no PresentMon and no Kraken.
const INTEL: [(&str, &str); 11] = [
    ("cpu.name", "13th Gen Intel(R) Core(TM) i9-13900K"),
    ("cpu.vendor", "GenuineIntel"),
    ("cpu.family", "0x6"),
    ("cpu.model", "0xB7"),
    ("gpu.0.device", "10DE:2684"),
    ("gpu.0.name", "NVIDIA GeForce RTX 4090"),
    ("gpu.0.kind", "discrete"),
    ("memory.count", "2"),
    ("memory.0.type", "DDR5"),
    ("board.manufacturer", "ASUSTeK COMPUTER INC."),
    ("board.product", "ROG STRIX Z790-E GAMING WIFI"),
];

/// A Ryzen 7 9700X with the 2-CU integrated graphics only and no Kraken.
const NO_DISCRETE_GPU: [(&str, &str); 11] = [
    ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ("cpu.vendor", "AuthenticAMD"),
    ("cpu.family", "0x1A"),
    ("cpu.model", "0x44"),
    ("gpu.0.device", "1002:13C0"),
    ("gpu.0.name", "AMD Radeon(TM) Graphics"),
    ("gpu.0.kind", "integrated"),
    ("memory.count", "2"),
    ("memory.0.type", "DDR5"),
    ("board.manufacturer", "Micro-Star International Co., Ltd."),
    ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
];

fn entry(source: &str, status: SourceStatus) -> SourceEntry {
    SourceEntry {
        source: SourceName::new(source).expect("name"),
        status,
    }
}

fn unavailable(reason: ReasonCode) -> SourceStatus {
    SourceStatus::Unavailable {
        reason,
        detail: String::new(),
    }
}

/// The status of `source` (every source of its trace Ok) with `changes` replacing or adding entries.
fn status_with(source: &mut TraceSource, changes: &[(&str, SourceStatus)]) -> StatusReply {
    use perfy::ui::source::DataSource;
    source.connect().expect("connects");
    let mut status = source.status().expect("a status");
    source.disconnect();
    for (name, st) in changes {
        status.sources.retain(|e| e.source.as_str() != *name);
        status.sources.push(entry(name, st.clone()));
    }
    status
}

/// This machine: the fixture's series and sources, with this machine's inventory.
fn this_machine() -> TraceSource {
    fixture_source().with_inventory(inventory(&THIS_MACHINE))
}

/// The Intel machine on the recorded trace (no vendor overlay).
fn intel() -> TraceSource {
    let mut source = trace_source();
    let status = status_with(
        &mut source,
        &[
            ("pawnio", unavailable(ReasonCode::NotPresent)),
            ("rmsdk", unavailable(ReasonCode::NotPresent)),
            ("presentmon", unavailable(ReasonCode::NotPresent)),
            ("kraken", unavailable(ReasonCode::NotPresent)),
            ("nvml", unavailable(ReasonCode::VendorRuntimeMissing)),
        ],
    );
    source.with_status(status).with_inventory(inventory(&INTEL))
}

fn no_discrete_gpu() -> TraceSource {
    let mut source = fixture_source();
    let status = status_with(
        &mut source,
        &[("kraken", unavailable(ReasonCode::NotPresent))],
    );
    source
        .with_status(status)
        .with_inventory(inventory(&NO_DISCRETE_GPU))
}

fn on_sensors(
    source: TraceSource,
    look: Look,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = source_harness(source, look);
    open(&mut h, "Sensors & coverage");
    tall(&mut h);
    h
}

/// The texts of a component's lines, in order.
fn lines(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, c: Component) -> Vec<String> {
    (0..32)
        .map(|i| line_name(c, i))
        .take_while(|name| has_value(h, name))
        .map(|name| value_of(h, &name))
        .collect()
}

#[test]
fn this_machine_is_supported_everywhere_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = on_sensors(this_machine(), look);
        assert!(h.query_by_label(TITLE).is_some());
        assert_eq!(value_of(&h, SUMMARY), "8 of 8 components supported");
        let v = visuals(&h);
        for c in Component::ALL {
            assert_eq!(value_of(&h, &state_name(c)), "Supported", "{c:?}");
        }
        assert_eq!(
            dot_before(&h, &state_name(Component::Cpu)),
            Some(Tone::Good.colour_in(&v))
        );
        assert_eq!(
            value_of(&h, &device_name(Component::Cpu)),
            "AMD Ryzen 9 9950X3D 16-Core Processor"
        );
        assert_eq!(
            value_of(&h, &device_name(Component::Gpu)),
            "AMD Radeon RX 9070"
        );
        assert_eq!(value_of(&h, &device_name(Component::Cooler)), KRAKEN);
        // LC-18: the adapters by their names, as the other rows name their devices.
        assert_eq!(
            value_of(&h, &device_name(Component::Network)),
            "Wi-Fi, Ethernet"
        );
        assert!(lines(&h, Component::Cpu).is_empty());
        // The invitation names the project page in words and the button that saves the redacted report.
        let invitation = value_of(&h, INVITATION_NAME);
        assert_eq!(invitation, INVITATION);
        assert!(invitation.contains("GitHub project page") && !invitation.contains("http"));
        assert!(
            invitation.contains("redacted") && invitation.contains("Read it before you send it")
        );
        assert!(
            h.query_by_role_and_label(egui::accesskit::Role::Button, SAVE_REPORT)
                .is_some()
        );
        // Nothing to report: Now has no line.
        let h = source_harness(this_machine(), look);
        assert!(!has_value(&h, NOTICE));
    }
}

/// LD-09: the Network row names the adapters the service reads now (connected) and counts the others the inventory
/// lists (present but not connected); it listed every alias ("Wi-Fi 3, Wi-Fi 2, Wi-Fi 4, Wi-Fi, Ethernet"). In
/// both themes.
#[test]
fn the_network_row_names_the_connected_adapters_in_both_themes() {
    let trace = fixture_trace();
    let read = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.entity.kind() == "net")
        .expect("an adapter in the fixture")
        .desc
        .key
        .entity
        .as_str()
        .to_owned();
    let mut facts: Vec<(&str, &str)> = THIS_MACHINE
        .iter()
        .copied()
        .filter(|(k, _)| !k.starts_with("net."))
        .collect();
    facts.extend([
        ("net.count", "3"),
        ("net.0.entity", "net/{00000000-0000-0000-0000-0000000000a1}"),
        ("net.0.alias", "Wi-Fi 3"),
        ("net.1.entity", read.as_str()),
        ("net.1.alias", "Ethernet"),
        ("net.2.entity", "net/{00000000-0000-0000-0000-0000000000a2}"),
        ("net.2.alias", "Wi-Fi 2"),
    ]);
    for look in [DARK, LIGHT] {
        let h = on_sensors(fixture_source().with_inventory(inventory(&facts)), look);
        assert_eq!(
            value_of(&h, &device_name(Component::Network)),
            "Ethernet and 2 adapters not connected"
        );
    }
}

#[test]
fn an_intel_machine_without_pawnio_is_partial_with_its_reasons_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = on_sensors(intel(), look);
        let v = visuals(&h);
        for (c, state) in [
            (Component::Cpu, "Partial"),
            (Component::Gpu, "Partial"),
            (Component::Memory, "Partial"),
            (Component::Board, "Partial"),
            (Component::Cooler, "None"),
            (Component::Frames, "Partial"),
        ] {
            assert_eq!(value_of(&h, &state_name(c)), state, "{c:?}");
        }
        assert_eq!(
            dot_before(&h, &state_name(Component::Cpu)),
            Some(Tone::Attention.colour_in(&v))
        );
        assert_eq!(dot_before(&h, &state_name(Component::Cooler)), None);
        let cpu = lines(&h, Component::Cpu);
        assert!(
            cpu.contains(&format!(
                "Temperatures, throttle reasons and power limits: not read. {PAWNIO_MISSING}"
            )),
            "{cpu:?}"
        );
        assert!(
            cpu.iter()
                .any(|l| l.contains("not checked at the vendor page")),
            "{cpu:?}"
        );
        assert!(
            lines(&h, Component::Gpu)
                .iter()
                .any(|l| l.contains("NVIDIA graphics driver's NVML library is not installed"))
        );
        assert!(
            lines(&h, Component::Memory)
                .iter()
                .any(|l| l.contains("AMD chipsets only"))
        );
        assert!(
            lines(&h, Component::Frames)
                .iter()
                .any(|l| l.contains("Frame timing feature of the Perfy installer"))
        );
        assert_eq!(lines(&h, Component::Cooler), [NO_KRAKEN]);
        assert_eq!(
            text_colour(&h, &line_name(Component::Cooler, 0)),
            v.weak_text_color()
        );
        assert!(
            value_of(&h, SUMMARY)
                .contains("partial: CPU, GPU, Memory, Board sensors, Frame timing")
        );
    }
}

#[test]
fn an_absent_device_is_not_a_limitation_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = on_sensors(no_discrete_gpu(), look);
        assert_eq!(value_of(&h, &state_name(Component::Gpu)), "Supported");
        assert_eq!(
            value_of(&h, &device_name(Component::Gpu)),
            "AMD Radeon(TM) Graphics"
        );
        assert_eq!(value_of(&h, &state_name(Component::Cooler)), "None");
        assert!(!value_of(&h, SUMMARY).contains("partial"));
        let h = source_harness(no_discrete_gpu(), look);
        assert!(!has_value(&h, NOTICE));
    }
}

#[test]
fn the_now_line_names_the_limits_and_opens_the_card_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(intel(), look);
        let notice = value_of(&h, NOTICE);
        assert!(
            notice.starts_with(
                "Hardware support: CPU partial, GPU partial, Memory partial, Board sensors partial, Frame \
                 timing partial."
            ),
            "{notice}"
        );
        assert_eq!(
            dot_before(&h, NOTICE),
            Some(Tone::Attention.colour_in(&visuals(&h)))
        );
        h.get_by_label(SHOW).click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::Sensors);
        assert_eq!(value_of(&h, &state_name(Component::Cpu)), "Partial");
    }
}

#[test]
fn a_dismissed_now_line_stays_hidden_until_a_new_limitation_appears() {
    let dir = TempDir::new("support-dismiss");
    let path = dir.0.join("ui.toml");
    let run = |source: TraceSource| {
        let mut h = harness(app(
            Box::new(perfy::ui::source::session::InlineFeed::new(source)),
            DARK,
            Some(perfy::ui::prefs::PrefsStore::at(&path)),
            None,
        ));
        h.run();
        h
    };
    let mut h = run(intel());
    assert!(has_value(&h, NOTICE));
    h.get_by_label(DISMISS).click();
    h.run();
    assert!(!has_value(&h, NOTICE));
    drop(h);
    // A new window over the same preferences: still dismissed.
    let h = run(intel());
    assert!(!has_value(&h, NOTICE));
    drop(h);
    // One limitation fewer keeps it hidden: a board whose sensors Perfy reads.
    let mut source = trace_source();
    let status = status_with(
        &mut source,
        &[
            ("pawnio", unavailable(ReasonCode::NotPresent)),
            ("presentmon", SourceStatus::Ok),
            ("kraken", unavailable(ReasonCode::NotPresent)),
            ("nvml", unavailable(ReasonCode::VendorRuntimeMissing)),
        ],
    );
    let h = run(source.with_status(status).with_inventory(inventory(&INTEL)));
    assert!(!has_value(&h, NOTICE));
    drop(h);
    // A limitation that was not dismissed brings it back: the Wi-Fi library refused.
    let mut source = trace_source();
    let status = status_with(
        &mut source,
        &[
            ("pawnio", unavailable(ReasonCode::NotPresent)),
            ("presentmon", unavailable(ReasonCode::NotPresent)),
            ("kraken", unavailable(ReasonCode::NotPresent)),
            ("nvml", unavailable(ReasonCode::VendorRuntimeMissing)),
            ("wlan", unavailable(ReasonCode::SignatureInvalid)),
        ],
    );
    let h = run(source.with_status(status).with_inventory(inventory(&INTEL)));
    assert!(has_value(&h, NOTICE));
}

/// AGENTS.md §15: the card draws with an empty status, without an inventory and with absurd facts and statuses;
/// the rest of the page draws too.
#[test]
fn the_card_draws_whatever_it_gets() {
    // An empty status and no inventory: the components that need facts are Not checked.
    let empty = StatusReply {
        state: perfy_wire::ui::ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: Vec::new(),
    };
    let h = on_sensors(fixture_source().with_status(empty), LIGHT);
    for c in [
        Component::Cpu,
        Component::Gpu,
        Component::Memory,
        Component::Board,
    ] {
        assert_eq!(value_of(&h, &state_name(c)), "Not checked", "{c:?}");
    }
    assert!(has_value(&h, INVITATION_NAME));
    // Absurd facts and statuses, seeded.
    perfy_testkit::check("ui-support-absurd", 12, |rng, _| {
        let keys = [
            "cpu.name",
            "cpu.vendor",
            "cpu.family",
            "cpu.model",
            "gpu.0.device",
            "gpu.0.name",
            "gpu.0.kind",
            "gpu.4294967295.device",
            "memory.count",
            "memory.0.type",
            "board.product",
            "disk.0.model",
            "emi.unknown_channels",
        ];
        let items: Vec<(String, String)> = keys
            .iter()
            .map(|k| ((*k).to_owned(), hostile::text(rng)))
            .collect();
        let refs: Vec<(&str, &str)> = items
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let source = TraceSource::new(fixture_trace())
            .with_status(hostile::status(rng))
            .with_inventory(inventory(&refs));
        let h = on_sensors(source, DARK);
        for c in Component::ALL {
            if !has_value(&h, &state_name(c)) {
                return Err(format!("{c:?} has no state"));
            }
        }
        if !has_value(&h, "Sources summary") {
            return Err("the Sources card is gone".to_owned());
        }
        Ok(())
    });
}

/// Without a service (a console pipe nobody serves): the card says so, every component is Not checked, and Now has
/// no line.
#[test]
fn a_window_without_a_service_draws_the_card_not_checked() {
    let connected = on_sensors(this_machine(), DARK);
    assert!(connected.query_by_label(DISCONNECTED).is_none());
    let endpoint = perfy::ui::source::pipe::Endpoint::console(&perfy_ipc::name::test_name())
        .expect("valid name");
    let mut h = source_harness(perfy::ui::source::pipe::PipeSource::new(endpoint), DARK);
    open(&mut h, "Sensors & coverage");
    assert!(h.query_by_label(DISCONNECTED).is_some());
    for c in Component::ALL {
        assert_eq!(value_of(&h, &state_name(c)), "Not checked", "{c:?}");
    }
    open(&mut h, "Now");
    assert!(!has_value(&h, NOTICE));
}

/// Sensors & coverage over `source` with recorded local actions (`local`: nothing is written or started).
fn on_sensors_with(
    source: TraceSource,
    local: perfy::ui::local::FixedLocal,
    look: Look,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let feed = Box::new(perfy::ui::source::session::InlineFeed::new(source));
    let mut h = harness(app_with_local(feed, look, Box::new(local)));
    h.run();
    open(&mut h, "Sensors & coverage");
    tall(&mut h);
    h
}

/// Clicks the "Save the report" button and lets the advice answer.
fn save_the_report(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    h.get_by_role_and_label(egui::accesskit::Role::Button, SAVE_REPORT)
        .click();
    for _ in 0..4 {
        h.run();
    }
}

/// HW-REPORT-BUTTON (user pick 2026-10-15): the card saves the redacted report itself. The command it showed,
/// `"C:\Program Files\Perfy\perfy.exe" report --out perfy-report.md`, failed in PowerShell (a quoted path needs `&`
/// there) and Perfy is not on PATH: the command and its "Copy the command" button are gone, "Save the report"
/// writes the report `perfy report` writes (redacted, from the service's advice and status) as a new file named
/// after the local time, the card names it in the Documents folder, and "Open the folder" shows it in Explorer. In
/// both themes.
#[test]
fn save_the_report_writes_the_redacted_report_and_shows_its_folder_in_both_themes() {
    for look in [DARK, LIGHT] {
        let local = perfy::ui::local::FixedLocal::default();
        let (saves, shown) = (local.saves(), local.shown());
        let source = this_machine().with_advice(docs::advice());
        let mut h = on_sensors_with(source, local, look);
        let texts: Vec<String> = h
            .query_all_by_label_contains("")
            .flat_map(|n| [n.accesskit_node().label(), n.value()])
            .flatten()
            .collect();
        assert!(
            texts
                .iter()
                .all(|t| !t.contains("report --out") && t != "Copy the command"),
            "{texts:?}"
        );
        assert!(!has_value(&h, REPORT_STATUS));
        save_the_report(&mut h);
        let saved = saves.lock().unwrap().clone();
        assert_eq!(saved.len(), 1);
        let (base, text) = &saved[0];
        assert!(base.starts_with("perfy-report-20"), "{base}");
        assert!(text.starts_with("# Perfy report\n"), "{text}");
        assert!(text.contains("- Redaction: on ("), "{text}");
        assert_eq!(
            value_of(&h, REPORT_STATUS),
            format!("Saved to Documents\\{base}.md")
        );
        h.get_by_role_and_label(egui::accesskit::Role::Button, OPEN_FOLDER)
            .click();
        h.run();
        assert_eq!(
            shown.lock().unwrap().clone(),
            [format!("D:\\Reports\\{base}.md")]
        );
    }
}

/// HW-REPORT-BUTTON: a report that cannot be built or written says why in words, with the attention dot, and
/// nothing is written: the service gives no advice, or the folder refuses the file. In both themes.
#[test]
fn a_report_that_is_not_saved_says_why_in_both_themes() {
    for look in [DARK, LIGHT] {
        let local = perfy::ui::local::FixedLocal::default();
        let saves = local.saves();
        let mut h = on_sensors_with(this_machine(), local, look);
        save_the_report(&mut h);
        let why = value_of(&h, REPORT_STATUS);
        assert!(
            why.starts_with("Not saved: the service gave no advice: "),
            "{why}"
        );
        assert_eq!(
            dot_before(&h, REPORT_STATUS),
            Some(Tone::Attention.colour_in(&visuals(&h)))
        );
        assert!(saves.lock().unwrap().is_empty());
        let mut local = perfy::ui::local::FixedLocal::default();
        local.save = Err("access is denied".to_owned());
        let source = this_machine().with_advice(docs::advice());
        let mut h = on_sensors_with(source, local, look);
        save_the_report(&mut h);
        assert_eq!(value_of(&h, REPORT_STATUS), "Not saved: access is denied");
        assert!(h.query_by_label(OPEN_FOLDER).is_none());
    }
}
