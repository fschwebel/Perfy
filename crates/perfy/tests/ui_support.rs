//! Hardware support (ui.md §3.8.1, DEC-151) on the rows of Components (DEC-212) and its line on Now, through
//! AccessKit in both themes: this machine (every component Supported, no Now line), an Intel machine without PawnIO
//! (Partial with its reasons), a machine without a discrete GPU (an absent device is not a limitation), no status, a
//! window without a service and absurd facts (the page still draws), the link from Now to the rows and the
//! dismissal. The support lines are read in the open rows' What Perfy reads.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::pages::components::SUMMARY;
use perfy::ui::pages::support::{
    COPY_REPORT, COPY_STATUS, DISCONNECTED, DISMISS, FORM_OPENED, FORM_STATUS, FORM_URL,
    INVITATION, INVITATION_NAME, NOTICE, OPEN_FOLDER, OPEN_FORM, REPORT_STATUS, SAVE_REPORT, SHOW,
    TITLE, copied, device_name, form_not_opened, line_name, state_name, too_long,
};
use perfy::ui::source::trace::TraceSource;
use perfy::ui::support::{Component, KRAKEN, NO_BATTERY, NO_KRAKEN};

/// The CPU line of an Intel CPU while the IntelMSR module is not pinned (item 221).
const INTEL_MSR_NOT_LOADED: &str = "Temperatures, throttle reasons and power limits: not read. This \
     version of Perfy does not load PawnIO's IntelMSR module yet.";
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

/// The reference desktop's facts (Ryzen 9 9950X3D, RX 9070 and the integrated GPU, DDR5, MSI MS-7E49 board).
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
    ("disk.1.model", "WDC WD80EAAZ-00BXBB0"),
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

/// This machine: the fixture's series and sources, with this machine's inventory; a desktop, so the battery
/// source reports no battery, as the service does.
fn this_machine() -> TraceSource {
    let mut source = fixture_source();
    let status = status_with(
        &mut source,
        &[("battery", unavailable(ReasonCode::NotPresent))],
    );
    source
        .with_status(status)
        .with_inventory(inventory(&THIS_MACHINE))
}

/// The battery series of a laptop on battery (52.3 Wh left, 23.4 W discharge), on the fixture's package-load group.
fn with_battery(mut trace: perfy_replay::trace::Trace) -> perfy_replay::trace::Trace {
    use perfy_model::frame::{Sample, SampleFlags};
    use perfy_model::identity::{EntityKey, SeriesId};
    let group = trace
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == "cpu.busy")
        .expect("the package load")
        .group;
    let mut next = trace
        .header
        .series
        .iter()
        .map(|s| s.id.0)
        .max()
        .unwrap_or(0);
    let mut added = Vec::new();
    for (metric, value) in [
        ("power.ac", 0.0),
        ("battery.charge", 0.8),
        ("battery.energy", 188_280.0),
        ("battery.rate", -23.4),
        ("battery.capacity.full", 235_800.0),
        ("battery.capacity.design", 259_200.0),
        ("battery.cycles", 120.0),
    ] {
        next += 1;
        trace.header.series.push(perfy_replay::trace::TraceSeries {
            id: SeriesId(next),
            group,
            desc: perfy_model::metrics::desc(metric, EntityKey::system(), "battery")
                .expect("catalogued"),
        });
        added.push((SeriesId(next), value));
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
    trace
}

/// A laptop: this machine's parts with a battery (LAP-06).
fn laptop() -> TraceSource {
    let mut facts = THIS_MACHINE.to_vec();
    facts.extend([
        ("battery.count", "1"),
        ("battery.0.name", "DELL 7FMXV9A"),
        ("battery.0.maker", "SMP"),
        ("battery.0.kind", "system"),
        ("battery.0.chemistry", "LiP"),
        ("battery.0.units", "mWh"),
        ("battery.0.design", "72.0 Wh"),
    ]);
    TraceSource::new(with_battery(fixture_trace())).with_inventory(inventory(&facts))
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
            ("battery", unavailable(ReasonCode::NotPresent)),
        ],
    );
    source.with_status(status).with_inventory(inventory(&INTEL))
}

fn no_discrete_gpu() -> TraceSource {
    let mut source = fixture_source();
    let status = status_with(
        &mut source,
        &[
            ("kraken", unavailable(ReasonCode::NotPresent)),
            ("battery", unavailable(ReasonCode::NotPresent)),
        ],
    );
    source
        .with_status(status)
        .with_inventory(inventory(&NO_DISCRETE_GPU))
}

/// The rented cloud machine of the T4 session (Windows Server 2025, a Xeon Platinum 8259CL, a Tesla T4, no
/// battery).
const CLOUD_T4: [(&str, &str); 11] = [
    ("cpu.name", "Intel(R) Xeon(R) Platinum 8259CL CPU @ 2.50GHz"),
    ("cpu.vendor", "GenuineIntel"),
    ("cpu.family", "0x6"),
    ("cpu.model", "0x55"),
    ("gpu.0.device", "10DE:1EB8"),
    ("gpu.0.name", "Tesla T4"),
    ("gpu.0.kind", "discrete"),
    ("memory.count", "1"),
    ("memory.0.type", "DDR4"),
    ("board.manufacturer", "Amazon EC2"),
    ("board.product", "g4dn.xlarge"),
];

/// The T4 session's service: installed with the Core feature only (no Hardware broker, so no `pawnio` or `rmsdk`
/// entry, as `broker_client::service_providers` leaves them out; no Frame timing), and no agent in the session
/// (the built-in Administrator's elevated session, which the agent refuses), so the agent's sources report
/// `NoAgentInSession` and `nvml` is not listed.
fn cloud_t4() -> TraceSource {
    let mut source = trace_source();
    let no_agent = || unavailable(ReasonCode::NoAgentInSession);
    let mut status = status_with(
        &mut source,
        &[
            ("agent", no_agent()),
            ("adlx", no_agent()),
            ("adl", no_agent()),
            ("kraken", no_agent()),
            (
                "presentmon",
                SourceStatus::Unavailable {
                    reason: ReasonCode::NotPresent,
                    detail: "PresentMon is not installed".to_owned(),
                },
            ),
            ("battery", unavailable(ReasonCode::NotPresent)),
            ("wlan", unavailable(ReasonCode::NotPresent)),
        ],
    );
    status.no_agent_in_session = true;
    status
        .sources
        .retain(|e| !["nvml", "pawnio", "rmsdk"].contains(&e.source.as_str()));
    source
        .with_status(status)
        .with_inventory(inventory(&CLOUD_T4))
}

/// T4-UI: without an agent in the session the NVIDIA GPU's vendor readings are not read now, for that reason, as
/// the Cooler's; the GPU row said "Supported" with the good dot and "not known. This version of the service does
/// not report NVIDIA GPU (NVML)". In both themes.
#[test]
fn an_nvidia_gpu_without_an_agent_is_not_checked_and_says_why_in_both_themes() {
    const NO_AGENT: &str = "The Perfy agent is not running in this session.";
    for look in [DARK, LIGHT] {
        let h = on_components(cloud_t4(), look);
        assert_eq!(value_of(&h, &device_name(Component::Gpu)), "Tesla T4");
        assert_eq!(value_of(&h, &state_name(Component::Gpu)), "Not checked");
        assert_eq!(
            lines(&h, Component::Gpu),
            [format!(
                "Load, temperature, clocks, power, fan, VRAM and PCIe traffic: not read now. {NO_AGENT}"
            )]
        );
        assert_eq!(
            lines(&h, Component::Cooler),
            [format!(
                "Coolant temperature, pump and fan: not read now. {NO_AGENT}"
            )]
        );
        assert!(
            value_of(&h, SUMMARY).contains("not checked now: GPU, Cooling"),
            "{}",
            value_of(&h, SUMMARY)
        );
    }
}

/// T4-UI: a service installed without the hardware sensors service lists no `pawnio` or `rmsdk` entry; the CPU and
/// Board sensors rows said "not known. This version of the service does not report Board sensors (PawnIO)". They
/// now say that the feature is not installed, a limitation as when the broker is installed and stopped, and no
/// line blames the service's version. In both themes.
#[test]
fn without_the_hardware_broker_the_rows_say_it_is_not_installed_in_both_themes() {
    // Item 211: the setup's names; item 619 (R-B-05): the route of every account, About's Change components.
    // Review of item 619 (BC-3835): PawnIO first, since the setup configures the service for PawnIO only when it is
    // there; the readings or the line's reason then.
    const NOT_INSTALLED: &str = "Perfy's hardware sensors service is not installed; Perfy reads this through it \
         and PawnIO. Install PawnIO first if it is not installed. Then, to add the service, press Change components \
         on About, under Installation; Windows will ask for an administrator's approval. In Perfy's setup, tick \
         Hardware sensors service and press Change components. The setup will restart Perfy's service, and these \
         readings will then appear on their own, or this line will say why they cannot be read.";
    for look in [DARK, LIGHT] {
        let h = on_components(cloud_t4(), look);
        let cpu = lines(&h, Component::Cpu);
        // Item 221: an Intel CPU (this Xeon) is not read through the service yet, so its line says so instead.
        assert!(cpu.iter().any(|l| l == INTEL_MSR_NOT_LOADED), "{cpu:?}");
        assert_eq!(
            lines(&h, Component::Board),
            [format!(
                "Temperatures, voltages and fans: not read. {NOT_INSTALLED}"
            )]
        );
        for c in [Component::Cpu, Component::Board] {
            assert_eq!(value_of(&h, &state_name(c)), "Partial", "{c:?}");
        }
        for c in Component::ALL {
            for line in lines(&h, c) {
                assert!(!line.contains("version of the service"), "{c:?}: {line}");
            }
        }
    }
}

/// Item 647 (BC-3900): right after the service starts, its pipe answers before its runtime publishes the status of
/// its sources, with the state Starting and no source. The CPU and Board rows read that status as the hardware
/// sensors service not installed, with a remedy that needs an administrator. A status that lists no source, in the
/// Starting or the Running state, is now not known yet on every row, as before the first status. In both themes.
#[test]
fn a_status_sent_while_the_service_starts_is_not_known_yet_on_every_row_in_both_themes() {
    use perfy::ui::support::NO_STATUS;
    use perfy_wire::ui::ServiceState;
    let empty = |state| StatusReply {
        state,
        config_error: false,
        no_agent_in_session: false,
        sources: Vec::new(),
    };
    for status in [empty(ServiceState::Starting), empty(ServiceState::Running)] {
        for look in [DARK, LIGHT] {
            let h = on_components(this_machine().with_status(status.clone()), look);
            let rows: Vec<(String, Vec<String>)> = [Component::Cpu, Component::Board]
                .into_iter()
                .map(|c| (value_of(&h, &state_name(c)), lines(&h, c)))
                .collect();
            let expected = ("Not checked".to_owned(), vec![NO_STATUS.to_owned()]);
            assert_eq!(
                rows,
                [expected.clone(), expected],
                "{:?} with {} sources",
                status.state,
                status.sources.len()
            );
        }
    }
}

/// Item 647 review: a status in the Starting state that lists sources is read entry by entry, as Now, About and the
/// reports read it; only the placeholder's empty list is not known yet. In both themes.
#[test]
fn a_starting_status_that_lists_sources_is_read_entry_by_entry_in_both_themes() {
    use perfy::ui::support::NO_STATUS;
    use perfy_wire::ui::ServiceState;
    let mut listed = this_machine();
    let mut status = status_with(&mut listed, &[]);
    status.state = ServiceState::Starting;
    for look in [DARK, LIGHT] {
        let h = on_components(this_machine().with_status(status.clone()), look);
        let pending: Vec<Component> = Component::ALL
            .into_iter()
            .filter(|c| lines(&h, *c).iter().any(|l| l == NO_STATUS))
            .collect();
        assert_eq!(pending, Vec::<Component>::new());
    }
}

/// Item 619 (R-B-05): the lines of an optional part that is not installed (the hardware sensors service on Board
/// sensors, Frame timing's PresentMon) said "Modify for Perfy in Settings > Apps adds it.", a page that disables
/// Change components for a standard account (DEC-194 item 10). They now give About's Change components, and each
/// wraps within the window at its default and its smallest width. In both themes.
#[test]
fn the_lines_of_a_part_not_installed_send_the_reader_to_change_components_on_about() {
    use perfy::ui::support::OPEN_SETUP;
    for look in [DARK, LIGHT] {
        for width in [SIZE[0], 640.0] {
            let mut h = on_components(cloud_t4(), look);
            h.set_size(egui::vec2(width, 8000.0));
            h.run();
            for c in [Component::Board, Component::Frames] {
                let lines = lines(&h, c);
                let i = lines
                    .iter()
                    .position(|l| l.contains("is not installed"))
                    .unwrap_or_else(|| panic!("{c:?}: {lines:?}"));
                let line = &lines[i];
                assert!(
                    line.contains(OPEN_SETUP) && !line.contains("Settings > Apps"),
                    "{c:?}: {line}"
                );
                let rect = h.get_by_label(&line_name(c, i)).rect();
                assert!(rect.right() <= width, "{c:?} at {width}: {rect:?}");
            }
        }
    }
}

/// T4-UI (same class): the Sources table's line of PresentMon not installed said "The device or data source is not
/// present on this computer. Detail: PresentMon is not installed". In both themes.
#[test]
fn the_sources_table_says_that_frame_timing_is_not_installed_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = on_about(cloud_t4(), look);
        assert_eq!(
            value_of(&h, "presentmon reason"),
            "PresentMon, the Frame timing component of Perfy's setup, is not installed. Technical detail: PresentMon is \
             not installed"
        );
    }
}

/// CPU-SUPPORT (2026-11-09): the T4 session's Xeon Platinum 8259CL is in the CPU facts table, and its facts line says
/// where its figures come from (a custom part Intel's pages do not list); it said "Model: not in Perfy's table of CPU
/// facts". In both themes.
#[test]
fn the_cloud_xeon_is_in_the_cpu_facts_table_and_says_where_its_figures_come_from_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = on_components(cloud_t4(), look);
        let cpu = lines(&h, Component::Cpu);
        assert!(
            cpu.contains(
                &"Product facts (cores, TjMax, power figures): a custom part that Intel's product pages do not \
                  list; the TDP is from listings that cite no source, one of which says 165 W."
                    .to_owned()
            ),
            "{cpu:?}"
        );
        assert!(
            !cpu.iter().any(|l| l.contains("not in Perfy's table")),
            "{cpu:?}"
        );
    }
}

/// Components over `source` with every row open.
fn on_components(
    source: TraceSource,
    look: Look,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = source_harness(source, look);
    open_components(&mut h);
    h
}

/// About over `source` (the Sources table).
fn on_about(
    source: TraceSource,
    look: Look,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = source_harness(source, look);
    open(&mut h, "About");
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
        let h = on_components(this_machine(), look);
        assert!(h.query_by_label(TITLE).is_some());
        assert_eq!(
            value_of(&h, SUMMARY),
            "8 components \u{b7} Perfy reads 8 fully"
        );
        for c in Component::ALL {
            // A desktop has no battery (LAP-06): no row, no chip.
            if c == Component::Battery {
                assert!(!has_value(&h, &state_name(c)), "{c:?}");
            } else {
                assert_eq!(value_of(&h, &state_name(c)), "Supported", "{c:?}");
            }
        }
        assert!(h.query_by_label("Component: Battery").is_none());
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
        // The invitation names the project page and its form in words, both buttons, what the report holds and what
        // it leaves out (DEC-248, HRS-1): one step, then the lists.
        let invitation = value_of(&h, INVITATION_NAME);
        assert_eq!(invitation, INVITATION);
        assert!(invitation.contains("GitHub project page") && !invitation.contains("http"));
        assert!(invitation.contains("\"Hardware support\" form"));
        assert!(
            invitation.contains(&format!("\"{COPY_REPORT}\""))
                && invitation.contains(&format!("\"{OPEN_FORM}\""))
                && invitation.contains(&format!("\"{SAVE_REPORT}\""))
        );
        // Copy, open the form, paste: in that order.
        let at = |s: &str| invitation.find(s).unwrap();
        assert!(
            at(COPY_REPORT) < at(OPEN_FORM) && at(OPEN_FORM) < at("paste"),
            "{invitation}"
        );
        // 2026-11-25: the report is redacted and too long to read through before each issue, so the invitation does
        // not ask for it.
        assert!(
            !invitation.contains("read it before")
                && invitation.contains("the sensors' readings of the last 10 minutes")
                && invitation.contains("no program names and no record of what you did")
                && invitation.contains("network adapter names")
        );
        for button in [SAVE_REPORT, COPY_REPORT, OPEN_FORM] {
            assert!(
                h.query_by_role_and_label(egui::accesskit::Role::Button, button)
                    .is_some(),
                "{button}"
            );
        }
        assert!(!has_value(&h, COPY_STATUS) && !has_value(&h, FORM_STATUS));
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
        let h = on_components(fixture_source().with_inventory(inventory(&facts)), look);
        assert_eq!(
            value_of(&h, &device_name(Component::Network)),
            "Ethernet and 2 adapters not connected"
        );
    }
}

#[test]
fn an_intel_machine_without_pawnio_is_partial_with_its_reasons_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = on_components(intel(), look);
        let v = visuals(&h);
        for c in [
            Component::Cpu,
            Component::Gpu,
            Component::Memory,
            Component::Board,
            Component::Frames,
        ] {
            assert_eq!(value_of(&h, &state_name(c)), "Partial", "{c:?}");
        }
        // No NZXT Kraken: no chip (None is not a limitation).
        assert!(!has_value(&h, &state_name(Component::Cooler)));
        let cpu = lines(&h, Component::Cpu);
        // Item 221: not "install PawnIO": this version reads nothing of an Intel CPU through it yet.
        assert!(cpu.iter().any(|l| l == INTEL_MSR_NOT_LOADED), "{cpu:?}");
        assert!(
            cpu.iter()
                .any(|l| l.contains("not checked at the vendor page")),
            "{cpu:?}"
        );
        assert!(lines(&h, Component::Gpu).iter().any(|l| {
            l.contains("The NVIDIA graphics driver needs a Microsoft Visual C++ runtime file")
        }));
        assert!(
            lines(&h, Component::Memory)
                .iter()
                .any(|l| l.contains("AMD chipsets only"))
        );
        assert!(
            lines(&h, Component::Frames)
                .iter()
                .any(|l| l.contains("Frame timing component of Perfy's setup"))
        );
        // No cooler and no fan read: no Cooling row (its None line stays in the hardware report).
        assert!(h.query_by_label("Component: Cooling").is_none());
        assert!(lines(&h, Component::Cooler).is_empty());
        assert!(h.query_by_label(NO_KRAKEN).is_none());
        assert_eq!(
            text_colour(&h, &line_name(Component::Cpu, 0)),
            v.text_color(),
            "a limitation is in the text colour"
        );
        assert!(
            value_of(&h, SUMMARY).contains(
                "BIOS and board partial \u{b7} CPU partial \u{b7} Memory partial \u{b7} GPU partial \u{b7} \
                 Frame timing partial"
            ),
            "{}",
            value_of(&h, SUMMARY)
        );
    }
}

/// LAP-06 (LAP-T11): a desktop's Battery row is None with its note in the weak colour; a laptop's is Partial,
/// names its battery and says that the readings are unchecked, in both themes and in a narrow window, and Now names
/// it in its support line.
#[test]
fn the_battery_row_is_none_on_a_desktop_and_partial_on_a_laptop_in_both_themes() {
    for look in [DARK, LIGHT] {
        // A desktop has no Battery row (DEC-212: None is no row and no chip); the hardware report keeps the line.
        let h = on_components(this_machine(), look);
        assert!(!has_value(&h, &state_name(Component::Battery)));
        assert!(h.query_by_label("Component: Battery").is_none());
        assert!(h.query_by_label(NO_BATTERY).is_none());
        for width in [SIZE[0], 640.0] {
            let mut h = on_components(laptop(), look);
            h.set_size(egui::vec2(width, 8000.0));
            h.run();
            assert_eq!(value_of(&h, &state_name(Component::Battery)), "Partial");
            assert_eq!(
                value_of(&h, &device_name(Component::Battery)),
                "DELL 7FMXV9A (SMP)"
            );
            assert_eq!(
                lines(&h, Component::Battery),
                ["Battery readings: not checked on a laptop yet; values may be wrong."]
            );
            let name = line_name(Component::Battery, 0);
            let rect = h.get_by_label(&name).rect();
            assert!(rect.right() <= width, "{width}: the line fits: {rect:?}");
        }
        let h = source_harness(laptop(), look);
        assert!(value_of(&h, NOTICE).contains("Battery partial"));
    }
}

#[test]
fn an_absent_device_is_not_a_limitation_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = on_components(no_discrete_gpu(), look);
        assert_eq!(value_of(&h, &state_name(Component::Gpu)), "Supported");
        assert_eq!(
            value_of(&h, &device_name(Component::Gpu)),
            "AMD Radeon(TM) Graphics"
        );
        assert!(!has_value(&h, &state_name(Component::Cooler)));
        assert!(!value_of(&h, SUMMARY).contains("partial"));
        let h = source_harness(no_discrete_gpu(), look);
        assert!(!has_value(&h, NOTICE));
    }
}

/// The agent's merged GPU status of a frozen ADLX sample and of a timestamp the driver does not keep, as the agent
/// writes them (`perfy_agent::gpus::merge_status`, `perfy_agent::gpu::stamp_status`; item 309).
const FROZEN: &str = "adlx: Hung: the ADLX sample of GPU 0 is frozen: neither its timestamp nor its values changed \
                      for 3 reads in a row; its values are not sent";
const UNDATED: &str = "adlx: NotSupported: the driver does not advance the ADLX timestamp of GPU 0 while its values \
                       change; its values are sent without that check until the session reopens";

/// This machine with the agent's GPU status Degraded `reason` with `detail`, which the collector gives to each of
/// the agent's GPU sources; with `one_amd_gpu`, its inventory without the integrated GPU.
fn degraded_gpu(reason: ReasonCode, detail: &str, one_amd_gpu: bool) -> TraceSource {
    let mut source = fixture_source();
    let st = SourceStatus::Degraded {
        reason,
        detail: detail.to_owned(),
    };
    let status = status_with(
        &mut source,
        &[
            ("battery", unavailable(ReasonCode::NotPresent)),
            ("adlx", st.clone()),
            ("adl", st.clone()),
            ("nvml", st),
        ],
    );
    let items: Vec<(&str, &str)> = THIS_MACHINE
        .iter()
        .copied()
        .filter(|(k, _)| !one_amd_gpu || !k.starts_with("gpu.1."))
        .collect();
    source.with_status(status).with_inventory(inventory(&items))
}

/// Item 309 (BC-2751, BC-390, BC-3041; each GPU source's own state, decided 2026-11-18; review M1, M2 and minor 3):
/// a frozen ADLX sample (Degraded `Hung`, the ADLX values withheld) marks the ADLX source alone, Degraded, with what
/// happens: the driver repeats the sample and Perfy waits for new values, never "It stopped responding; Perfy
/// retries it." (nothing restarts), the reason's code name or the agent's "GPU 0" (a position in ADLX's list). ADL,
/// whose values still come, and NVML show Ok and name the state as ADLX's; ADL's memory controller load has no
/// support line. The GPU is named when the inventory lists one AMD GPU; with two, "one GPU", and the support line
/// says "partly read now". In both themes.
#[test]
fn a_frozen_gpu_sample_marks_the_adlx_source_alone_in_both_themes() {
    const NAMED: &str =
        "The driver repeats the same sample of AMD Radeon RX 9070; Perfy waits for new values.";
    const ONE: &str = "The driver repeats the same sample of one GPU; Perfy waits for new values.";
    for look in [DARK, LIGHT] {
        let h = on_components(degraded_gpu(ReasonCode::Hung, FROZEN, true), look);
        let v = visuals(&h);
        assert_eq!(value_of(&h, "GPU: adlx status"), "Degraded");
        assert_eq!(value_of(&h, "GPU: adlx reason"), NAMED);
        assert_eq!(value_of(&h, "GPU: adl status"), "Ok");
        assert_eq!(
            dot_before(&h, "GPU: adl status"),
            Some(Tone::Good.colour_in(&v))
        );
        assert_eq!(
            value_of(&h, "GPU: adl reason"),
            format!("AMD GPU (ADLX): {NAMED}")
        );
        let lines = lines(&h, Component::Gpu);
        assert!(
            lines.contains(
                &"Temperatures, clocks, power, fan and VRAM: not read now. The driver repeats the same GPU \
                  sample; Perfy waits for new values."
                    .to_owned()
            ),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.starts_with("Memory controller load")),
            "{lines:?}"
        );
        for text in lines.iter().chain([&value_of(&h, "GPU: adlx reason")]) {
            for wrong in ["retries", "Hung", "GPU 0"] {
                assert!(!text.contains(wrong), "{text}");
            }
        }
        let h = on_about(degraded_gpu(ReasonCode::Hung, FROZEN, true), look);
        assert_eq!(value_of(&h, "adlx status"), "Degraded");
        assert_eq!(value_of(&h, "adlx reason"), NAMED);
        assert_eq!(value_of(&h, "nvml status"), "Ok");
        assert_eq!(
            value_of(&h, "nvml reason"),
            format!("AMD GPU (ADLX): {NAMED}")
        );
        let h = on_components(degraded_gpu(ReasonCode::Hung, FROZEN, false), look);
        assert_eq!(value_of(&h, "GPU: adlx reason"), ONE);
        let two = self::lines(&h, Component::Gpu);
        assert!(
            two.contains(&format!(
                "Temperatures, clocks, power, fan and VRAM: partly read now. {ONE}"
            )),
            "{two:?}"
        );
    }
}

/// The counts of "x of y sources Ok" in About's summary.
fn ok_of(h: &egui_kittest::Harness<'static, perfy::ui::app::App>) -> (u32, u32) {
    let summary = value_of(h, "Sources summary");
    let (ok, rest) = summary.split_once(" of ").expect("x of y");
    let total = rest.split_whitespace().next().expect("y");
    (ok.parse().expect("x"), total.parse().expect("y"))
}

/// Item 309 (BC-2751, BC-390; decided 2026-11-18; review M1): a timestamp the driver does not keep (Degraded
/// `NotSupported` in the agent's status, the values still sent) shows Ok on every GPU source, with the note that the
/// driver gives no sample time and that Perfy shows the values without checking their age, never "does not support
/// this measurement"; the GPU stays Supported, the ADLX line is a note and ADL has none; About counts the sources
/// as Ok. In both themes.
#[test]
fn a_gpu_without_a_sample_time_is_ok_with_a_note_in_both_themes() {
    const NOTE: &str = "The driver gives no sample time for AMD Radeon RX 9070; Perfy shows its values without \
                        checking their age.";
    for look in [DARK, LIGHT] {
        let h = on_components(degraded_gpu(ReasonCode::NotSupported, UNDATED, true), look);
        let v = visuals(&h);
        for id in ["adlx", "adl"] {
            assert_eq!(value_of(&h, &format!("GPU: {id} status")), "Ok", "{id}");
            assert_eq!(
                dot_before(&h, &format!("GPU: {id} status")),
                Some(Tone::Good.colour_in(&v)),
                "{id}"
            );
        }
        assert_eq!(value_of(&h, "GPU: adlx reason"), NOTE);
        assert_eq!(
            value_of(&h, "GPU: adl reason"),
            format!("AMD GPU (ADLX): {NOTE}")
        );
        assert_eq!(value_of(&h, &state_name(Component::Gpu)), "Supported");
        let lines = lines(&h, Component::Gpu);
        assert!(
            lines.contains(
                &"Temperatures, clocks, power, fan and VRAM: read. The driver gives no sample time; Perfy shows \
                  the GPU's values without checking their age."
                    .to_owned()
            ),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.starts_with("Memory controller load")),
            "{lines:?}"
        );
        for text in lines.iter().chain([&value_of(&h, "GPU: adl reason")]) {
            for wrong in ["does not support", "NotSupported", "GPU 0"] {
                assert!(!text.contains(wrong), "{text}");
            }
        }
        let h = on_about(degraded_gpu(ReasonCode::NotSupported, UNDATED, true), look);
        assert_eq!(value_of(&h, "adlx status"), "Ok");
        assert_eq!(value_of(&h, "adlx reason"), NOTE);
        let (ok, total) = ok_of(&h);
        assert_eq!(ok, total, "{}", value_of(&h, "Sources summary"));
    }
}

/// Decided 2026-11-18 (item 309): a detail of another form than the agent's merged one cannot be split, and the GPU
/// sources keep the status as received, as before. In both themes.
#[test]
fn a_gpu_status_of_another_form_is_shown_as_received_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = on_about(
            degraded_gpu(ReasonCode::Hung, "the agent's status of another form", true),
            look,
        );
        for id in ["adlx", "adl", "nvml"] {
            assert_eq!(value_of(&h, &format!("{id} status")), "Degraded", "{id}");
        }
        assert_eq!(
            value_of(&h, "adlx reason"),
            "It stopped responding; Perfy retries it. Technical detail: the agent's status of another form"
        );
    }
}

/// Item 339: a GPU vendor the agent switched off keeps a part of its own in the agent's merged GPU status
/// ("adlx: DisabledByConfig: ", Degraded only to carry it beside the running NVIDIA source; before, the off vendor had
/// no part and showed Ok). Its sources read "Off" on Now, About and Components, in the weak tone, with the window's
/// words for a source turned off in the configuration, and the Hardware support card says it is off, not a limitation
/// ("not read"); the NVIDIA source, which runs, stays Ok: an off vendor does not count in another's state. With a
/// frozen ADLX sample beside an NVIDIA source switched off, NVML reads Off and ADLX Degraded. In both themes.
#[test]
fn a_gpu_vendor_switched_off_reads_off_in_both_themes() {
    const OFF: &str = "adlx: DisabledByConfig: ";
    let config =
        perfy::ui::source_names::source_reason_sentence("adlx", ReasonCode::DisabledByConfig);
    assert!(
        config.contains(r#"C:\ProgramData\Perfy\config.toml sets adlx to "off""#),
        "{config}"
    );
    let config = config.as_str();
    let amd_off = || degraded_gpu(ReasonCode::DisabledByConfig, OFF, true);
    for look in [DARK, LIGHT] {
        // Now: the state of each ADLX value names its source off.
        let mut h = source_harness(amd_off(), look);
        tall(&mut h);
        let states: Vec<String> = h
            .query_all_by_label_contains(" status")
            .filter_map(|n| n.value())
            .filter(|v| v.contains("source AMD GPU (ADLX)"))
            .collect();
        assert!(!states.is_empty(), "Now shows ADLX values");
        for state in &states {
            assert!(state.ends_with("source AMD GPU (ADLX) Off"), "{state}");
        }
        let h = on_about(amd_off(), look);
        let v = visuals(&h);
        for id in ["adlx", "adl"] {
            assert_eq!(value_of(&h, &format!("{id} status")), "Off", "{id}");
            assert_eq!(value_of(&h, &format!("{id} reason")), config, "{id}");
            assert_eq!(
                dot_before(&h, &format!("{id} status")),
                Some(Tone::Weak.colour_in(&v)),
                "{id}"
            );
        }
        assert_eq!(value_of(&h, "nvml status"), "Ok");
        let h = on_components(amd_off(), look);
        for id in ["adlx", "adl"] {
            assert_eq!(value_of(&h, &format!("GPU: {id} status")), "Off", "{id}");
        }
        let lines = lines(&h, Component::Gpu);
        assert!(
            lines.contains(&format!(
                "Temperatures, clocks, power, fan and VRAM: off. {config}"
            )),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|l| l.contains("not read.")), "{lines:?}");
        let both = format!("{FROZEN}; nvml: DisabledByConfig: ");
        let h = on_about(degraded_gpu(ReasonCode::Hung, &both, true), look);
        assert_eq!(value_of(&h, "nvml status"), "Off");
        assert!(value_of(&h, "nvml reason").starts_with(config));
        assert_eq!(value_of(&h, "adlx status"), "Degraded");
        assert_eq!(value_of(&h, "adl status"), "Ok");
    }
}

/// Item 623 (A-10, R-B-06): each component Now's Hardware support notice names is the title of a row Components draws
/// (the notice said "Board sensors partial" beside the row "BIOS and board").
#[test]
fn each_component_the_now_line_names_is_a_components_row_title_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(intel(), look);
        let notice = value_of(&h, NOTICE);
        let named = notice
            .strip_prefix("Hardware support: ")
            .and_then(|t| t.split_once(". "))
            .map(|(list, _)| list.to_owned())
            .unwrap_or_else(|| panic!("{notice}"));
        let names: Vec<&str> = named
            .split(", ")
            .map(|part| {
                part.strip_suffix(" partial")
                    .or_else(|| part.strip_suffix(" not supported"))
                    .unwrap_or_else(|| panic!("{part} in {notice}"))
            })
            .collect();
        assert!(names.contains(&"BIOS and board"), "{notice}");
        h.get_by_label(SHOW).click();
        h.run();
        assert_eq!(h.state().page, perfy::ui::app::Page::Components);
        tall(&mut h);
        for name in names {
            assert!(
                h.query_all_by_role_and_label(egui::accesskit::Role::Label, name)
                    .next()
                    .is_some(),
                "Components draws no row titled {name}"
            );
        }
    }
}

#[test]
fn the_now_line_names_the_limits_and_opens_the_card_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(intel(), look);
        let notice = value_of(&h, NOTICE);
        assert!(
            notice.starts_with(
                "Hardware support: CPU partial, GPU partial, Memory partial, BIOS and board partial, Frame \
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
        // DEC-212: Components, with the limited components' rows open.
        assert_eq!(h.state().page, perfy::ui::app::Page::Components);
        assert_eq!(value_of(&h, &state_name(Component::Cpu)), "Partial");
        assert!(
            lines(&h, Component::Cpu)
                .iter()
                .any(|l| l == INTEL_MSR_NOT_LOADED)
        );
        assert!(!lines(&h, Component::Frames).is_empty());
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
            ("battery", unavailable(ReasonCode::NotPresent)),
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
    let h = on_components(fixture_source().with_status(empty.clone()), LIGHT);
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
        let status = hostile::status(rng);
        let source = || {
            TraceSource::new(fixture_trace())
                .with_status(status.clone())
                .with_inventory(inventory(&refs))
        };
        let mut h = on_components(source(), DARK);
        if !has_value(&h, SUMMARY) {
            return Err("the summary is gone".to_owned());
        }
        for c in Component::ALL {
            let title = perfy::ui::pages::components::section_of(c).map_or("", |s| s.title);
            let row = h.query_by_label(&format!("Component: {title}")).is_some();
            if row && c != Component::Cooler && !has_value(&h, &state_name(c)) {
                return Err(format!("{c:?} has a row without a chip"));
            }
        }
        // HR-2: the copied report of absurd facts is bounded (a report over the limit is not copied) and holds no raw
        // control or bidirectional character.
        let text = copies_of_the_report(&mut h)
            .into_iter()
            .next()
            .unwrap_or_default();
        if text.len() > 64 * 1024 {
            return Err(format!("{} bytes copied", text.len()));
        }
        let unsafe_char = |c: char| {
            (c.is_control() && c != '\n')
                || ('\u{202a}'..='\u{202e}').contains(&c)
                || ('\u{2066}'..='\u{2069}').contains(&c)
        };
        if text.chars().any(unsafe_char) {
            return Err(format!("raw control or bidi character in {text:?}"));
        }
        if !has_value(&h, SUMMARY) {
            return Err("the summary is gone after the copy".to_owned());
        }
        let h = on_about(source(), DARK);
        if !has_value(&h, "Sources summary") {
            return Err("the Sources card is gone".to_owned());
        }
        Ok(())
    });
}

/// Clicks "Copy the report" and returns the texts that frame put on the clipboard (kittest cannot read the system
/// clipboard: the frame's copy command is the text egui hands to it).
fn copies_of_the_report(
    h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>,
) -> Vec<String> {
    h.get_by_role_and_label(egui::accesskit::Role::Button, COPY_REPORT)
        .scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, COPY_REPORT)
        .click();
    h.step();
    let copies: Vec<String> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    h.run();
    copies
}

/// [`copies_of_the_report`] when exactly one text was copied.
fn copy_the_report(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) -> String {
    let copies = copies_of_the_report(h);
    assert_eq!(copies.len(), 1, "{copies:?}");
    copies.into_iter().next().unwrap_or_default()
}

/// What `perfy report --hardware` writes for the answers the window holds in `h`, at the window's clock, with the
/// local checks `local` gives: built here from the model's public answers and the CLI's own renderer.
fn cli_hardware_report(
    h: &egui_kittest::Harness<'static, perfy::ui::app::App>,
    local: &perfy::ui::local::LocalFacts,
) -> String {
    let model = &h.state().model;
    let series: Vec<&perfy_model::identity::SeriesDesc> =
        model.series.values().map(|i| &i.desc).collect();
    let redactor = perfy::cli::redact::Redactor::from_env();
    let readings = perfy::ui::report_save::window_readings(model);
    perfy::cli::hwreport::render(&perfy::cli::hwreport::HardwareInput {
        agent_session: model.agent_session,
        status: model
            .status
            .as_ref()
            .ok_or_else(|| perfy::ui::report_save::NO_ANSWER.to_owned()),
        diagnostics: model
            .diagnostics
            .as_ref()
            .ok_or_else(|| perfy::ui::report_save::NO_ANSWER.to_owned()),
        series: Ok(series),
        inventory: model
            .inventory
            .as_ref()
            .map(Option::as_ref)
            .ok_or_else(|| perfy::ui::report_save::NO_ANSWER.to_owned()),
        runtimes: Some(&local.runtimes),
        nvml: Some(&local.nvml),
        windows: perfy::cli::hwreport::windows_version(),
        connected: model.is_connected(),
        generated: last_tick(&fixture_trace()),
        version: &perfy_model::build::version_text(),
        redactor: Some(&redactor),
        extras: perfy::cli::hwreport::Extras {
            readings: readings.as_ref().map(Vec::as_slice).map_err(Clone::clone),
            files: local.hw.files.as_ref(),
            chips: local.hw.chips.as_ref(),
        },
    })
}
/// DEC-248 (HRS-1): "Copy the report" puts the whole hardware report on the clipboard: the text `perfy report
/// --hardware` writes for the same answers (the same renderer, redaction on), whose first line is the report's
/// title, with the adapters' aliases as `<interface-alias>`; the line under the button says what was copied. In both
/// themes.
#[test]
fn copy_the_report_copies_what_the_command_writes_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = on_components(this_machine(), look);
        let text = copy_the_report(&mut h);
        assert!(text.starts_with("# Perfy hardware report\n"), "{text}");
        assert!(text.contains(r"\<interface-alias\>"), "{text}");
        // The aliases "Wi-Fi" and "Ethernet" are gone; "Wi-Fi signal" is the name of what the service reads.
        assert!(
            !text.contains("Wi-Fi, Ethernet") && !text.contains("Ethernet"),
            "{text}"
        );
        let facts = perfy::ui::local::FixedLocal::default().facts;
        assert_eq!(text, cli_hardware_report(&h, &facts));
        assert_eq!(
            value_of(&h, COPY_STATUS),
            copied(text.chars().count()),
            "{text}"
        );
    }
}

/// Item 576: a window in another session copies the report worded for that session, as the command does there
/// (the text of the same renderer, with the window's session pair).
#[test]
fn copy_the_report_in_another_session_says_which_agent_counts() {
    use perfy::ui::agent_session::{AgentSession, OTHER_NO_AGENT_BANNER};
    let local = perfy::ui::local::FixedLocal::default().in_session(AgentSession::Other);
    let facts = local.facts.clone();
    let mut h = on_components_with(cloud_t4(), local, DARK);
    let text = copy_the_report(&mut h);
    assert!(
        text.contains(&format!("\n- {OTHER_NO_AGENT_BANNER}\n")),
        "{text}"
    );
    assert_eq!(text, cli_hardware_report(&h, &facts));
}

/// DEC-248: what "Copy the report" copies for a PC whose advice, inventory and processes name programs, paths and
/// WSL distributions holds none of those names, and is the text the command renders for the same answers. In both
/// themes.
#[test]
fn copy_the_report_copies_no_program_name() {
    for look in [DARK, LIGHT] {
        let mut h = on_components(naming_programs(), look);
        let text = copy_the_report(&mut h);
        for name in PROGRAM_NAMES {
            assert!(
                !text.contains(name),
                "{name} is in the copied report: {text}"
            );
        }
        let facts = perfy::ui::local::FixedLocal::default().facts;
        assert_eq!(text, cli_hardware_report(&h, &facts));
        // The inventory's non-hardware families are counted, by family name.
        assert!(text.contains("Left out, not hardware: "), "{text}");
    }
}

/// DEC-248: the hardware report rendered from a PC whose advice names programs (`perfy-test-game.exe`, `game.exe`,
/// `model-runner.exe`), whose inventory has `path.*` and `wsl.*` facts and a profile folder, and whose service holds
/// process rows: no program name, no path, no WSL name and no advice text; the families are counted, by name.
#[test]
fn the_rendered_hardware_report_holds_no_program_name_path_or_advice_text() {
    let h = on_components(naming_programs(), DARK);
    let text = cli_hardware_report(&h, &perfy::ui::local::FixedLocal::default().facts);
    for name in PROGRAM_NAMES {
        assert!(!text.contains(name), "{name} is in the report: {text}");
    }
    for advice in [
        "Update the BIOS",
        "16 h of gaming",
        "61 % of its GPU time",
        "Confidence",
        "Declined",
        "To act on",
    ] {
        assert!(
            !text.contains(advice),
            "{advice:?} is in the report: {text}"
        );
    }
    assert!(!text.contains("C:\\"), "a path is in the report: {text}");
    assert!(
        text.contains("Left out, not hardware: path (2), wsl (1)"),
        "{text}"
    );
}

/// DEC-248: a report over 60,000 characters is not copied: the line says how long it is, that an issue's text is
/// too short for it, and to attach the saved file. The clipboard is left as it was.
#[test]
fn a_report_too_long_for_an_issue_is_not_copied() {
    let mut facts = THIS_MACHINE.to_vec();
    // 40 facts of the listed family `emi`, each of 2,000 characters (a fact is cut at 2,048), that no row shows.
    let models: Vec<(String, String)> = (0..40)
        .map(|i| {
            (
                format!("emi.perfy_test_{i}"),
                format!("{}{i}", "MMMMMMMM ".repeat(220)),
            )
        })
        .collect();
    facts.extend(models.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let mut h = on_components(this_machine().with_inventory(inventory(&facts)), DARK);
    tall(&mut h);
    let copies = copies_of_the_report(&mut h);
    assert!(copies.is_empty(), "{} characters copied", copies[0].len());
    let line = value_of(&h, COPY_STATUS);
    let chars: usize = line
        .split_whitespace()
        .find_map(|w| w.parse().ok())
        .expect("the length");
    assert!(chars > 60_000, "{line}");
    assert_eq!(line, too_long(chars));
    assert!(line.contains("too long for an issue"), "{line}");
    assert!(
        line.ends_with("Save the report and attach the file."),
        "{line}"
    );
}

/// DEC-248: without a service the copied report says what the card says: the "Not connected" line, and that the
/// service's answers were not read.
#[test]
fn the_copied_report_says_what_the_card_says_without_a_service() {
    let endpoint = perfy::ui::source::pipe::Endpoint::console(&perfy_ipc::name::test_name())
        .expect("valid name");
    let mut h = source_harness(perfy::ui::source::pipe::PipeSource::new(endpoint), DARK);
    open(&mut h, "Components");
    tall(&mut h);
    let text = copy_the_report(&mut h);
    assert!(text.starts_with("# Perfy hardware report\n"), "{text}");
    assert!(
        text.contains(&format!(
            "- {}",
            perfy::ui::pages::support::DISCONNECTED_NO_STATUS
        )),
        "{text}"
    );
    assert!(
        text.contains("Not assessed: the service's status was not read"),
        "{text}"
    );
}

/// Without a service (a console pipe nobody serves): the card says so, every component is Not checked, and Now has
/// no line. Bug class BC-2855 (LV-13): with no status ever received, the card does not say its states come from
/// the last status the service sent; a window that lost a service whose status it holds keeps that sentence. In
/// both themes.
#[test]
fn a_window_without_a_service_draws_the_card_not_checked() {
    use perfy::ui::pages::support::DISCONNECTED_NO_STATUS;
    for look in [DARK, LIGHT] {
        let mut lost = on_components(this_machine(), look);
        assert!(lost.query_by_label(DISCONNECTED).is_none());
        lost.state_mut().model.connection = perfy::ui::model::Connection::Disconnected {
            error: perfy::ui::source::SourceError::new(
                perfy::ui::source::ErrorKind::Closed,
                "the pipe closed",
            ),
            retry_at: perfy_model::time::Timestamp::from_micros(0),
        };
        lost.run();
        assert!(lost.query_by_label(DISCONNECTED).is_some(), "{look:?}");
        assert!(lost.query_by_label(DISCONNECTED_NO_STATUS).is_none());
    }
    let endpoint = perfy::ui::source::pipe::Endpoint::console(&perfy_ipc::name::test_name())
        .expect("valid name");
    let mut h = source_harness(perfy::ui::source::pipe::PipeSource::new(endpoint), DARK);
    open(&mut h, "Components");
    assert!(h.query_by_label(DISCONNECTED_NO_STATUS).is_some());
    assert!(h.query_by_label(DISCONNECTED).is_none());
    // The battery, which a desktop does not have, has no row until it is checked.
    for c in Component::ALL
        .into_iter()
        .filter(|c| *c != Component::Battery)
    {
        assert_eq!(value_of(&h, &state_name(c)), "Not checked", "{c:?}");
    }
    open(&mut h, "Now");
    assert!(!has_value(&h, NOTICE));
}

/// Components over `source` with recorded local actions (`local`: nothing is written or started).
fn on_components_with(
    source: TraceSource,
    local: perfy::ui::local::FixedLocal,
    look: Look,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let feed = Box::new(perfy::ui::source::session::InlineFeed::new(source));
    let mut h = harness(app_with_local(feed, look, Box::new(local)));
    h.run();
    open(&mut h, "Components");
    tall(&mut h);
    h
}

/// Clicks the "Save the report" button and waits (at most 20 s) for the worker that builds the report to be done and
/// the file to be written, or the refusal to be said.
fn save_the_report(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    h.get_by_role_and_label(egui::accesskit::Role::Button, SAVE_REPORT)
        .click();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        h.run();
        let done = has_value(h, REPORT_STATUS)
            && value_of(h, REPORT_STATUS) != perfy::ui::report_save::WRITING;
        if done || std::time::Instant::now() > deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// HW-REPORT-BUTTON (decided 2026-10-15), DEC-248: the card saves the redacted hardware report itself. The command it
/// showed, `"C:\Program Files\Perfy\perfy.exe" report --out perfy-report.md`, failed in PowerShell (a quoted path
/// needs `&` there) and Perfy is not on PATH: the command and its "Copy the command" button are gone, "Save the
/// report" writes the report `perfy report --hardware` writes for the window's answers (redacted, built off the UI
/// thread, no advice asked) as a new file named after the local time, the card names it in the Documents folder, and
/// "Open the folder" shows it in Explorer. In both themes.
#[test]
fn save_the_report_writes_the_redacted_report_and_shows_its_folder_in_both_themes() {
    for look in [DARK, LIGHT] {
        let local = perfy::ui::local::FixedLocal::default();
        let (saves, shown) = (local.saves(), local.shown());
        let facts = local.facts.clone();
        let mut h = on_components_with(this_machine(), local, look);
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
        // `perfy-hardware-report-<local date>-<hhmmss>`: the trace's end, 2026-10-04 in Berlin time.
        assert!(
            base.starts_with("perfy-hardware-report-2026-10-04-"),
            "{base}"
        );
        assert_eq!(base.len(), "perfy-hardware-report-2026-10-04-120000".len());
        assert!(text.starts_with("# Perfy hardware report\n"), "{text}");
        assert!(text.contains("- Redaction: on ("), "{text}");
        assert_eq!(*text, cli_hardware_report(&h, &facts));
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

/// HW-REPORT-BUTTON: a report that cannot be written says why in words, with the attention dot, and nothing is
/// written (the folder refuses the file). Item 451 (review 447, A-04): without a connection the report is saved
/// as "Copy the report" gives it, saying it is not connected (Save refused it). In both themes.
#[test]
fn a_report_that_is_not_saved_says_why_in_both_themes() {
    for look in [DARK, LIGHT] {
        let local = perfy::ui::local::FixedLocal::default();
        let saves = local.saves();
        let mut h = on_components_with(this_machine(), local, look);
        h.state_mut().model.connection = perfy::ui::model::Connection::Disconnected {
            error: perfy::ui::source::SourceError::new(
                perfy::ui::source::ErrorKind::Closed,
                "the pipe closed",
            ),
            retry_at: perfy_model::time::Timestamp::from_micros(0),
        };
        h.run();
        save_the_report(&mut h);
        let saved = saves.lock().unwrap().clone();
        assert_eq!(saved.len(), 1, "saved without a connection");
        assert!(saved[0].1.contains("- Not connected: "), "{}", saved[0].1);
        assert!(
            value_of(&h, REPORT_STATUS).starts_with("Saved to Documents\\"),
            "{}",
            value_of(&h, REPORT_STATUS)
        );
        let mut local = perfy::ui::local::FixedLocal::default();
        local.save = Err("access is denied".to_owned());
        let mut h = on_components_with(this_machine(), local, look);
        save_the_report(&mut h);
        assert_eq!(value_of(&h, REPORT_STATUS), "Not saved: access is denied");
        assert_eq!(
            dot_before(&h, REPORT_STATUS),
            Some(Tone::Attention.colour_in(&visuals(&h)))
        );
        assert!(h.query_by_label(OPEN_FOLDER).is_none());
    }
}

/// Clicks "Open the issue form" on Components over this machine with `local` and returns the addresses it was asked
/// to open.
fn open_the_form(
    local: perfy::ui::local::FixedLocal,
    look: Look,
) -> (
    egui_kittest::Harness<'static, perfy::ui::app::App>,
    Vec<String>,
) {
    let opened = local.opened();
    let mut h = on_components_with(this_machine(), local, look);
    h.get_by_role_and_label(egui::accesskit::Role::Button, OPEN_FORM)
        .scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, OPEN_FORM)
        .click();
    h.run();
    let asked = opened.lock().unwrap().clone();
    (h, asked)
}

/// Item 439: "Open the issue form" asks Windows (through the injected opener) to open the one address of the
/// "Hardware support" form, once per click, and the line under it says so; nothing is opened before the click. The
/// address is the form that `.github/ISSUE_TEMPLATE/hardware-support.yml` defines. In both themes.
#[test]
fn open_the_issue_form_asks_for_the_one_address_in_both_themes() {
    for look in [DARK, LIGHT] {
        let local = perfy::ui::local::FixedLocal::default();
        let opened = local.opened();
        let h = on_components_with(this_machine(), local, look);
        assert!(opened.lock().unwrap().is_empty());
        assert!(!has_value(&h, FORM_STATUS));
        drop(h);
        let (h, asked) = open_the_form(perfy::ui::local::FixedLocal::default(), look);
        assert_eq!(asked, [FORM_URL.to_owned()]);
        assert_eq!(value_of(&h, FORM_STATUS), FORM_OPENED);
        assert_eq!(FORM_OPENED, "Opened the issue form in your browser.");
        assert_eq!(dot_before(&h, FORM_STATUS), None);
    }
    assert!(FORM_URL.starts_with("https://github.com/"));
    assert!(FORM_URL.ends_with("/Perfy/issues/new?template=hardware-support.yml"));
    assert!(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.github/ISSUE_TEMPLATE/hardware-support.yml")
            .is_file(),
        "the form the address names"
    );
}

/// Item 439: when Windows does not open the address, the line says why in words with the attention dot, and where
/// the form is by hand; the other buttons of the card keep working (the report is still copied).
#[test]
fn an_issue_form_that_is_not_opened_says_why_and_the_rest_works_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut local = perfy::ui::local::FixedLocal::default();
        local.open = Err("no application is associated with this address.".to_owned());
        let (mut h, asked) = open_the_form(local, look);
        assert_eq!(asked, [FORM_URL.to_owned()]);
        let shown = value_of(&h, FORM_STATUS);
        assert_eq!(
            shown,
            form_not_opened("no application is associated with this address.")
        );
        assert!(
            shown.starts_with(
                "The issue form was not opened: no application is associated with this address. On Perfy's"
            ) && shown.contains("\"Hardware support\""),
            "{shown}"
        );
        assert_eq!(
            dot_before(&h, FORM_STATUS),
            Some(Tone::Attention.colour_in(&visuals(&h)))
        );
        assert_eq!(copies_of_the_report(&mut h).len(), 1);
    }
}

/// DEC-212: only a limitation draws attention: the chips of Partial and Not supported are in the warning tone, the
/// others neutral, and None (no such device) has no chip.
#[test]
fn only_a_limitation_has_a_warning_chip() {
    use perfy::ui::kit::Tone as Chip;
    use perfy::ui::pages::components::chip;
    use perfy::ui::support::State;
    assert_eq!(chip(State::Partial), Some(("Partial", Chip::Warn)));
    assert_eq!(
        chip(State::NotSupported),
        Some(("Not supported", Chip::Warn))
    );
    for state in [State::Supported, State::Off, State::NotChecked] {
        assert_eq!(
            chip(state),
            Some((state.word(), Chip::Neutral)),
            "{state:?}"
        );
    }
    assert_eq!(chip(State::Absent), None);
}

// --- The rows of Components (DEC-212) ---------------------------------------------------------------------------

/// Whether the row `title` of Components is open, from its button's expanded state.
fn row_open(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, title: &str) -> Option<bool> {
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        &perfy::ui::pages::components::button_name(title),
    )
    .accesskit_node()
    .data()
    .is_expanded()
}

/// The top of the node named `name`.
fn top_of(h: &egui_kittest::Harness<'static, perfy::ui::app::App>, name: &str) -> f32 {
    h.get_by_role_and_label(egui::accesskit::Role::Unknown, name)
        .rect()
        .top()
}

/// DEC-212: Components lists one row per component, closed: its device, its key live values and its support chip;
/// no section of an open row is drawn. In both themes.
#[test]
fn components_rows_are_closed_with_their_device_values_and_chip_in_both_themes() {
    use perfy::ui::pages::components::values_name;
    for look in [DARK, LIGHT] {
        let mut h = source_harness(this_machine(), look);
        open(&mut h, "Components");
        tall(&mut h);
        let rows = component_rows(&h);
        assert_eq!(
            rows,
            [
                "Component: BIOS and board",
                "Component: CPU",
                "Component: Memory",
                "Component: GPU",
                "Component: Frame timing",
                "Component: Storage",
                "Component: Network",
                "Component: Cooling",
            ]
        );
        for row in &rows {
            let title = row.trim_start_matches("Component: ");
            assert_eq!(row_open(&h, title), Some(false), "{title}");
            assert!(!has_value(&h, &format!("{title}: Details")), "{title}");
        }
        assert_eq!(value_of(&h, &state_name(Component::Cpu)), "Supported");
        assert_eq!(
            value_of(&h, &device_name(Component::Cpu)),
            "AMD Ryzen 9 9950X3D 16-Core Processor"
        );
        let cpu = value_of(&h, &values_name("CPU"));
        assert!(cpu.starts_with("Load ") && cpu.contains("Tctl "), "{cpu}");
        let memory = value_of(&h, &values_name("Memory"));
        assert!(
            memory.starts_with("Used ") && memory.contains(" / "),
            "{memory}"
        );
        assert!(value_of(&h, &values_name("GPU")).starts_with("Load "));
        assert!(value_of(&h, &values_name("Network")).starts_with("Received "));
        // A component without live values has no values line; this machine's inventory has no display or OS facts,
        // so those rows are not drawn.
        assert!(!has_value(&h, &values_name("OS")));
        // Nothing is limited: no reason under any row.
        assert!(
            h.query_all_by_label_contains(" limitation")
                .next()
                .is_none(),
            "no limitation line"
        );
    }
}

/// DEC-212: a component with a limitation shows its first limitation line under its row, in the text colour; the
/// rows without one show none. In both themes.
#[test]
fn a_limited_row_shows_its_one_line_reason_in_both_themes() {
    use perfy::ui::pages::components::limitation_name;
    for look in [DARK, LIGHT] {
        let mut h = source_harness(intel(), look);
        open(&mut h, "Components");
        tall(&mut h);
        let first =
            perfy::ui::support::assess(&perfy::ui::support::Input::from_model(&h.state().model))
                .row(Component::Cpu)
                .and_then(|r| r.lines.iter().find(|l| l.kind.is_limit()))
                .map(|l| l.text.clone())
                .expect("a limitation of the CPU");
        assert_eq!(value_of(&h, &limitation_name("CPU")), first);
        assert_eq!(
            text_colour(&h, &limitation_name("CPU")),
            visuals(&h).text_color()
        );
        for title in ["BIOS and board", "Memory", "GPU", "Frame timing"] {
            assert!(has_value(&h, &limitation_name(title)), "{title}");
        }
        for title in ["Storage", "Network", "Display", "OS"] {
            assert!(!has_value(&h, &limitation_name(title)), "{title}");
        }
    }
}

/// Item 623 (R-B-15): a closed Not checked row says why in one weak line, whole at the usual width and inside the page
/// at the narrowest one: a component of which Windows' counters read a part says "Partly read now", one without a
/// reading "Not read now". Opened, the row leaves the reason to its line under What Perfy reads. In both themes.
#[test]
fn a_not_checked_row_says_why_until_it_is_open_in_both_themes() {
    use perfy::ui::pages::components::{button_name, limitation_name, why_name};
    const NO_AGENT: &str = "the Perfy agent is not running in this session.";
    for look in [DARK, LIGHT] {
        for width in [SIZE[0], perfy::ui::MIN_WINDOW_SIZE[0]] {
            let mut h = source_harness(cloud_t4(), look);
            open(&mut h, "Components");
            h.set_size(egui::vec2(width, 8000.0));
            h.run();
            for (c, text) in [
                (Component::Gpu, format!("Partly read now: {NO_AGENT}")),
                (Component::Cooler, format!("Not read now: {NO_AGENT}")),
            ] {
                let name = why_name(c.title());
                assert_eq!(value_of(&h, &state_name(c)), "Not checked");
                assert_eq!(value_of(&h, &name), text, "{width}");
                assert_eq!(text_colour(&h, &name), visuals(&h).weak_text_color());
                assert!(!has_value(&h, &limitation_name(c.title())), "{c:?}");
                assert!(drawn_whole(&h, &name), "{c:?} at {width}");
                let rect = h.get_by_label(&name).rect();
                assert!(rect.right() <= width, "{c:?} at {width}: {rect:?}");
                h.get_by_role_and_label(egui::accesskit::Role::Button, &button_name(c.title()))
                    .click();
                h.run();
                assert!(!has_value(&h, &name), "{c:?}: said twice");
                assert!(
                    lines(&h, c).iter().any(|l| l.ends_with(&NO_AGENT[4..])),
                    "{c:?}: {:?}",
                    lines(&h, c)
                );
            }
        }
    }
}

/// Whether a value text is a current one: a figure without an age ("Load 71.9 %", not "–" or "71.9 %, 21 s old").
fn is_current(value: &str) -> bool {
    value.contains(|c: char| c.is_ascii_digit()) && !value.contains(" old")
}

/// Review of item 623: "Partly read now" and "Not read now" follow the values a row shows, closed or open, not the state
/// of its sources. Every row that can be Not checked is drawn twice with the same status: with the values of the sources
/// that still give them, where the line says "Partly", and with none for a minute, where it says "Not" although Windows'
/// counters are Ok or PawnIO is Degraded. In both themes.
#[test]
fn a_not_checked_row_is_partly_read_only_beside_a_current_value_in_both_themes() {
    use perfy::ui::model::Domain;
    use perfy::ui::pages::components::{values_name, why_name};
    let degraded = SourceStatus::Degraded {
        reason: ReasonCode::Contended,
        detail: String::new(),
    };
    let changes = [
        ("adlx", unavailable(ReasonCode::NoAgentInSession)),
        ("adl", unavailable(ReasonCode::NoAgentInSession)),
        ("kraken", unavailable(ReasonCode::NoAgentInSession)),
        ("rmsdk", unavailable(ReasonCode::Transient)),
        ("nvme", unavailable(ReasonCode::Hung)),
        ("wlan", unavailable(ReasonCode::Hung)),
        ("battery", unavailable(ReasonCode::NotPresent)),
        ("pawnio", degraded),
    ];
    // An unavailable source gave no value since the window connected.
    let given = |trace| {
        ["adlx", "adl", "kraken", "rmsdk", "nvme", "wlan"]
            .into_iter()
            .fold(trace, |t, source| silenced_source(t, source, 86_400))
    };
    let machine = |trace| {
        let mut source = TraceSource::new(trace);
        let status = status_with(&mut source, &changes);
        source
            .with_status(status)
            .with_inventory(inventory(&THIS_MACHINE))
    };
    for look in [DARK, LIGHT] {
        for (trace, head) in [
            (given(fixture_trace()), "Partly read now: "),
            (silenced(fixture_trace(), |_| true, 60), "Not read now: "),
        ] {
            let mut h = source_harness(machine(trace), look);
            open(&mut h, "Components");
            tall(&mut h);
            let rows = [
                ("CPU", Domain::Cpu),
                ("GPU", Domain::Gpu),
                ("Memory", Domain::Memory),
                ("BIOS and board", Domain::Board),
                ("Storage", Domain::Disk),
                ("Network", Domain::Network),
                ("Cooling", Domain::Cooling),
            ];
            let closed = rows.map(|(title, _)| {
                (
                    value_of(&h, &values_name(title)),
                    value_of(&h, &why_name(title)),
                )
            });
            open_component_rows(&mut h);
            for ((title, domain), (values, why)) in rows.into_iter().zip(closed) {
                // The live values of the open row, by their names (the name itself is a label that reads as it is).
                let names: Vec<String> = h
                    .state()
                    .model
                    .series
                    .values()
                    .filter(|s| s.domain == domain)
                    .map(|s| s.caption())
                    .collect();
                let shown = values.split(" \u{b7} ").any(is_current)
                    || names.iter().any(|name| {
                        h.query_all_by_label(name).any(|n| {
                            n.accesskit_node()
                                .value()
                                .is_some_and(|v| v != *name && is_current(&v))
                        })
                    });
                assert_eq!(shown, head.starts_with("Partly"), "{title}: {values}");
                assert!(why.starts_with(head), "{title}: {why} beside {values}");
            }
            // The open row's line of the Degraded source says the same.
            let board = lines(&h, Component::Board);
            let read = head.trim_end_matches(": ").to_lowercase();
            assert!(
                board
                    .iter()
                    .any(|l| l.starts_with(&format!("Temperatures, voltages and fans: {read}. "))),
                "{board:?}"
            );
        }
    }
}

/// Item 623 (R-B-15): the reason in another session than the console's is one short sentence, its steps staying on the
/// open row; a longer one than the row is cut with an ellipsis inside the narrowest window, whole in its value. In
/// both themes.
#[test]
fn a_not_checked_row_in_another_session_names_that_sessions_cause_in_both_themes() {
    use perfy::ui::agent_session::AgentSession;
    use perfy::ui::pages::components::why_name;
    for look in [DARK, LIGHT] {
        let mut h = source_harness(cloud_t4(), look);
        h.state_mut().model.agent_session = AgentSession::Other;
        open(&mut h, "Components");
        h.set_size(egui::vec2(perfy::ui::MIN_WINDOW_SIZE[0], 8000.0));
        h.run();
        let name = why_name("Cooling");
        assert_eq!(
            value_of(&h, &name),
            "Not read now: no Perfy agent is running in the session shown on the computer's own screen, and an \
             agent started from this session is not counted."
        );
        let rect = h.get_by_label(&name).rect();
        assert!(
            !drawn_whole(&h, &name) && rect.right() <= perfy::ui::MIN_WINDOW_SIZE[0],
            "{rect:?}"
        );
    }
}

/// Item 623 (R-B-15) with item 647: before the service's status, whether a status without sources came or the window
/// has no service, a closed row says that it waits for the status, in the words of its open line. In both themes.
#[test]
fn a_closed_row_waits_for_the_services_status_in_both_themes() {
    use perfy::ui::pages::components::why_name;
    use perfy::ui::support::NO_STATUS;
    let starting = StatusReply {
        state: perfy_wire::ui::ServiceState::Starting,
        config_error: false,
        no_agent_in_session: false,
        sources: Vec::new(),
    };
    for look in [DARK, LIGHT] {
        let endpoint = perfy::ui::source::pipe::Endpoint::console(&perfy_ipc::name::test_name())
            .expect("valid name");
        for mut h in [
            source_harness(this_machine().with_status(starting.clone()), look),
            source_harness(perfy::ui::source::pipe::PipeSource::new(endpoint), look),
        ] {
            open(&mut h, "Components");
            tall(&mut h);
            for c in [Component::Cpu, Component::Gpu, Component::Network] {
                assert_eq!(value_of(&h, &why_name(c.title())), NO_STATUS, "{c:?}");
            }
        }
    }
}

/// DEC-212: an open row shows Details, Live values and What Perfy reads, in this order, the last with its sources
/// and their status; the other rows stay closed. In both themes.
#[test]
fn an_open_row_shows_its_three_sections_in_order_in_both_themes() {
    use perfy::ui::pages::components::status_name;
    for look in [DARK, LIGHT] {
        let mut h = source_harness(this_machine(), look);
        open(&mut h, "Components");
        tall(&mut h);
        h.get_by_label("Component: CPU").click();
        h.run();
        assert_eq!(row_open(&h, "CPU"), Some(true));
        assert_eq!(row_open(&h, "Memory"), Some(false));
        let (details, live, reads) = (
            top_of(&h, "CPU: Details"),
            top_of(&h, "CPU: Live values"),
            top_of(&h, "CPU: What Perfy reads"),
        );
        assert!(details < live && live < reads, "{details} {live} {reads}");
        let button = h
            .get_by_role_and_label(egui::accesskit::Role::Button, "Component: CPU")
            .rect()
            .top();
        assert!(button < details);
        assert!(reads < top_of(&h, &device_name(Component::Memory)));
        assert_eq!(value_of(&h, &status_name(Component::Cpu, "pdh-cpu")), "Ok");
        assert_eq!(value_of(&h, "CPU"), "AMD Ryzen 9 9950X3D 16-Core Processor");
        assert!(!has_value(&h, "Memory: Details"));
        h.get_by_label("Component: CPU").click();
        h.run();
        assert_eq!(row_open(&h, "CPU"), Some(false));
        assert!(!has_value(&h, "CPU: Details"));
    }
}

/// DEC-212: the open rows are kept in ui.toml (`[sections] component_<key>`): a new window over the same preferences
/// opens them again; a closed row is kept closed.
#[test]
fn the_open_rows_are_kept_in_ui_toml() {
    let dir = TempDir::new("components-open");
    let path = dir.0.join("ui.toml");
    let run = || {
        let mut h = harness(app(
            Box::new(perfy::ui::source::session::InlineFeed::new(this_machine())),
            DARK,
            Some(perfy::ui::prefs::PrefsStore::at(&path)),
            None,
        ));
        h.run();
        open(&mut h, "Components");
        tall(&mut h);
        h
    };
    let mut h = run();
    h.get_by_label("Component: CPU").click();
    h.run();
    h.get_by_label("Component: Storage").click();
    h.run();
    drop(h);
    let stored = std::fs::read_to_string(&path).expect("ui.toml written");
    assert!(stored.contains("component_cpu = true"), "{stored}");
    assert!(stored.contains("component_storage = true"), "{stored}");
    let mut h = run();
    assert_eq!(row_open(&h, "CPU"), Some(true));
    assert_eq!(row_open(&h, "Storage"), Some(true));
    assert_eq!(row_open(&h, "Memory"), Some(false));
    h.get_by_label("Component: Storage").click();
    h.run();
    drop(h);
    let h = run();
    assert_eq!(row_open(&h, "Storage"), Some(false));
    assert_eq!(row_open(&h, "CPU"), Some(true));
}

/// DEC-212: a ui.toml written while Sensors & coverage was a page (`page = "sensors"`) opens Components, without a
/// preferences note.
#[test]
fn a_stored_sensors_page_opens_components() {
    let dir = TempDir::new("components-retired-key");
    let path = dir.0.join("ui.toml");
    std::fs::write(&path, "[view]\npage = \"sensors\"\n").expect("write ui.toml");
    let mut h = harness(app(
        Box::new(perfy::ui::source::session::InlineFeed::new(this_machine())),
        LIGHT,
        Some(perfy::ui::prefs::PrefsStore::at(&path)),
        None,
    ));
    h.run();
    assert_eq!(h.state().page, perfy::ui::app::Page::Components);
    assert!(has_value(&h, SUMMARY));
    assert!(!has_value(&h, "Preferences note"));
}

/// DEC-212, AGENTS.md section 15: Components draws with every row open whatever the status says: sources of unknown
/// names, every reason, absurd values; each open row keeps its three sections. The page's fault is read after its
/// first draw and after each row's press (BC-3430): read once after all the presses, a fault that one press raised
/// could be gone, forgotten at the page's next draw without a panic (a later press on the notice's "Try again now").
#[test]
fn every_open_row_draws_with_unknown_sources_and_absurd_values() {
    perfy_testkit::check("ui-components-rows-hostile", 8, |rng, _| {
        let mut status = hostile::status(rng);
        status.sources.push(SourceEntry {
            source: SourceName::new("zz-unknown").expect("name"),
            status: SourceStatus::Degraded {
                reason: ReasonCode::Transient,
                detail: hostile::text(rng),
            },
        });
        let mut trace = fixture_trace();
        for frame in &mut trace.frames {
            for (_, sample) in &mut frame.samples {
                sample.value = sample.value.map(|v| v * 1.0e300);
            }
        }
        let source = TraceSource::new(trace)
            .with_status(status)
            .with_inventory(inventory(&THIS_MACHINE));
        let mut h = source_harness(source, DARK);
        open(&mut h, "Components");
        tall(&mut h);
        let rows = component_rows(&h);
        // None: the page as first drawn; then each row as pressed.
        for pressed in std::iter::once(None).chain(rows.iter().map(Some)) {
            if let Some(row) = pressed {
                h.get_by_role_and_label(egui::accesskit::Role::Button, row)
                    .click();
                h.run();
            }
            if let Some(fault) = h.state().page_fault(perfy::ui::app::Page::Components) {
                let at = pressed.map_or("its first draw", String::as_str);
                return Err(format!("the page failed at {at}: {}", fault.message));
            }
        }
        for row in component_rows(&h) {
            let title = row.trim_start_matches("Component: ");
            for part in ["Details", "Live values", "What Perfy reads"] {
                if !has_value(&h, &format!("{title}: {part}")) {
                    return Err(format!("{title} has no {part}"));
                }
            }
        }
        Ok(())
    });
}

/// The names the privacy tests look for in what leaves the PC from the card: programs the PC runs (the advice
/// reply's, the fixture trace's), and values of inventory families the hardware report counts and does not list.
const PROGRAM_NAMES: [&str; 6] = [
    "perfy-test-game.exe",
    "game.exe",
    "model-runner.exe",
    "perfy-test-tools",
    "perfy-test-distro",
    "perfy-test-profile",
];

/// This machine with an advice reply that names programs (`perfy-test-game.exe` in an item, `game.exe` and
/// `model-runner.exe` in the fixture's) and an inventory with `path.*` and `wsl.*` facts.
fn naming_programs() -> TraceSource {
    let mut advice = docs::advice();
    if let Some(first) = advice.day0.first_mut() {
        first.summary = perfy_wire::advice::Line(
            "perfy-test-game.exe spent 61 % of its GPU time waiting, 16 h of gaming".to_owned(),
        );
    }
    let mut facts = THIS_MACHINE.to_vec();
    facts.extend([
        ("path.000.dir", "C:\\perfy-test-tools\\bin"),
        ("path.001.dir", "C:\\Users\\perfy-test-profile\\tools"),
        ("wsl.config", "perfy-test-distro"),
    ]);
    this_machine()
        .with_inventory(inventory(&facts))
        .with_advice(advice)
}

/// DEC-248 (HRS-1): "Save the report" writes the hardware report, never the advice report. The advice report names
/// the PC's programs (games and tools), and its redaction does not cover them. The file holds none of the
/// fixture's names, and is named `perfy-hardware-report-<local date>-<hhmmss>`. In both themes.
#[test]
fn save_the_report_writes_the_hardware_report_with_no_program_name() {
    for look in [DARK, LIGHT] {
        let local = perfy::ui::local::FixedLocal::default();
        let saves = local.saves();
        let mut h = on_components_with(naming_programs(), local, look);
        save_the_report(&mut h);
        let saved = saves.lock().unwrap().clone();
        assert_eq!(saved.len(), 1, "{:?}", value_of(&h, REPORT_STATUS));
        let (base, text) = &saved[0];
        for name in PROGRAM_NAMES {
            assert!(
                !text.contains(name),
                "{name} is in the saved report: {text}"
            );
        }
        assert!(text.starts_with("# Perfy hardware report\n"), "{text}");
        assert!(text.contains("- Redaction: on ("), "{text}");
        assert!(base.starts_with("perfy-hardware-report-20"), "{base}");
    }
}

/// DEC-248: the issue form the card's invitation names: it is called "Hardware support", opens by saying that a report
/// is the only way Perfy supports more hardware because it has no telemetry, asks for the pasted report in a required
/// textarea and for nothing else that is required (its "I read the report" box was removed on 2026-11-25: the form
/// asks the reader to read the report in its text); the buttons it tells to press are the card's.
#[test]
fn the_hardware_support_issue_form_says_why_and_asks_only_for_the_report() {
    let form = include_str!("../../../.github/ISSUE_TEMPLATE/hardware-support.yml");
    assert!(form.starts_with("name: Hardware support\n"), "{form}");
    assert!(INVITATION.contains("\"Hardware support\" form"));
    let blocks: Vec<&str> = form.split("- type: ").collect();
    let intro = blocks
        .iter()
        .find(|b| b.starts_with("markdown"))
        .expect("an opening text");
    assert!(
        intro.contains("the only way Perfy can support more hardware")
            && intro.contains("Perfy has no telemetry"),
        "{intro}"
    );
    let report = blocks
        .iter()
        .find(|b| b.starts_with("textarea") && b.contains("id: report"))
        .expect("a textarea for the report");
    assert!(report.contains("required: true"), "{report}");
    assert!(
        !blocks.iter().any(|b| b.starts_with("checkboxes")),
        "{form}"
    );
    assert_eq!(form.matches("required: true").count(), 1, "{form}");
    for button in [COPY_REPORT, SAVE_REPORT] {
        assert!(form.contains(&format!("\"{button}\"")), "{button}");
    }
    assert!(form.contains("no program names and no record of what you did"));
}
